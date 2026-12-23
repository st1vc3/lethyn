//! A fake Kitty terminal for end-to-end tests.
//!
//! Runs the real `lethyn` binary (main loop, terminal setup, input parsing, rendering) in a
//! pseudo-terminal, answers its capability queries the way kitty does, receives its graphics
//! (shared memory or the inline fallback), and keeps an emulated screen (vt100) of the text it
//! draws. Tests drive it with real key and mouse byte sequences, resize it, and read the screen
//! back. No window, no focus stealing.

#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use regex::bytes::Regex;

static APC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s-u)\x1b_G([^;\x1b]*)(?:;([^\x1b]*))?\x1b\\").unwrap());

/// The bytes kitty sends for a key (legacy encoding where kitty uses it, CSI u otherwise).
pub fn encode_key(name: &str) -> Vec<u8> {
    if name.chars().count() == 1 {
        return name.as_bytes().to_vec();
    }
    let parts: Vec<&str> = name.split('+').collect();
    let (mods, key) = if name.ends_with("++") || name == "+" {
        (&parts[..parts.len() - 2], "+")
    } else {
        (&parts[..parts.len() - 1], parts[parts.len() - 1])
    };
    let m = 1 + mods
        .iter()
        .map(|m| match *m {
            "shift" => 1,
            "alt" => 2,
            "ctrl" => 4,
            "super" => 8,
            other => panic!("unknown modifier {other:?}"),
        })
        .sum::<u32>();
    let letter = match key {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    };
    if let Some(l) = letter {
        return if m > 1 { format!("\x1b[1;{m}{l}") } else { format!("\x1b[{l}") }.into_bytes();
    }
    let tilde = match key {
        "delete" => Some(3),
        "pageup" => Some(5),
        "pagedown" => Some(6),
        "f3" => Some(13), // kitty's keyboard protocol has no other form of F3
        "f5" => Some(15),
        "f6" => Some(17),
        _ => None,
    };
    if let Some(t) = tilde {
        return if m > 1 { format!("\x1b[{t};{m}~") } else { format!("\x1b[{t}~") }.into_bytes();
    }
    if key == "f1" {
        return b"\x1bOP".to_vec();
    }
    if key == "f2" {
        return b"\x1bOQ".to_vec();
    }
    if key == "f4" {
        return b"\x1bOS".to_vec();
    }
    if m == 1 {
        match key {
            "enter" => return b"\r".to_vec(),
            "tab" => return b"\t".to_vec(),
            "backspace" => return b"\x7f".to_vec(),
            _ => {}
        }
    }
    if name == "shift+tab" {
        return b"\x1b[Z".to_vec();
    }
    let cp = match key {
        "enter" => 13,
        "tab" => 9,
        "backspace" => 127,
        "esc" => 27,
        "space" => 32,
        k if k.chars().count() == 1 => k.chars().next().unwrap() as u32,
        k => panic!("unknown key {k:?}"),
    };
    if m > 1 { format!("\x1b[{cp};{m}u") } else { format!("\x1b[{cp}u") }.into_bytes()
}

/// The release of a key whose press `encode_key` gives, as kitty sends it with key event
/// reporting on (flag 2). Keys sent as plain text or legacy bytes have no release.
pub fn encode_release(press: &[u8]) -> Option<Vec<u8>> {
    let s = std::str::from_utf8(press).ok()?.strip_prefix("\x1b[")?;
    let (body, fin) = s.split_at(s.len() - 1);
    if !matches!(fin, "u" | "~" | "A" | "B" | "C" | "D" | "H" | "F") {
        return None;
    }
    let body = if body.is_empty() { "1" } else { body };
    let with_mods = if body.contains(';') { format!("{body}:3") } else { format!("{body};1:3") };
    Some(format!("\x1b[{with_mods}{fin}").into_bytes())
}

/// The latest graph frame: its placement keys and straight-alpha RGBA pixels.
#[derive(Clone)]
pub struct Image {
    pub keys: HashMap<String, String>,
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn px(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.w + x) * 4;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }

    pub fn pixels(&self) -> impl Iterator<Item = (usize, usize, [u8; 4])> + '_ {
        self.rgba.as_chunks::<4>().0.iter().enumerate().map(|(i, p)| (i % self.w, i / self.w, *p))
    }
}

struct State {
    parser: vt100::Parser,
    raw: Vec<u8>,
    image: Option<Image>,
    /// the graph's latest frame is placed and not taken down since
    graph_shown: bool,
    /// the cheatsheet image (id 7803), while it is shown
    overlay: Option<Image>,
    key_events: bool,
    frames: usize,
    transports: BTreeSet<&'static str>,
    last_output: Instant,
    pending: Vec<u8>,
    chunks: Vec<u8>,
    chunk_keys: HashMap<String, String>,
    shm_ok: bool,
    pixel_mouse: bool,
    rows: u16,
    cols: u16,
    cw: u16,
    ch: u16,
    reply: File,
}

pub struct Options {
    pub cols: u16,
    pub rows: u16,
    pub cell: (u16, u16),
    pub shm: bool,
    pub pixel_mouse: bool,
    /// report key repeat and release (kitty keyboard protocol flag 2), as kitty does
    pub key_events: bool,
    pub env: Vec<(String, String)>,
    /// more command line arguments for the app
    pub args: Vec<String>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            cols: 120,
            rows: 40,
            cell: (10, 20),
            shm: true,
            pixel_mouse: true,
            key_events: true,
            env: vec![],
            args: vec![],
        }
    }
}

pub struct FakeKitty {
    state: Arc<Mutex<State>>,
    master: File,
    child: Child,
    pub cols: u16,
    pub rows: u16,
    cw: u16,
    ch: u16,
    pixel_mouse: bool,
    expect_exit: bool,
}

fn winsize(rows: u16, cols: u16, cw: u16, ch: u16) -> rustix::termios::Winsize {
    rustix::termios::Winsize { ws_row: rows, ws_col: cols, ws_xpixel: cols * cw, ws_ypixel: rows * ch }
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap()
}

/// Read a shared memory object the way kitty does: map it, copy, unlink.
fn shm_read(name: &str, len: usize) -> Vec<u8> {
    use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
    let fd = rustix::shm::open(name, rustix::shm::OFlags::RDONLY, rustix::shm::Mode::empty()).expect("shm open");
    let mut out = vec![0u8; len];
    // SAFETY: a read-only mapping of an object the app sized to `len`, copied out at once.
    unsafe {
        let p = mmap(std::ptr::null_mut(), len, ProtFlags::READ, MapFlags::SHARED, &fd, 0).expect("mmap");
        std::ptr::copy_nonoverlapping(p.cast::<u8>(), out.as_mut_ptr(), len);
        munmap(p, len).expect("munmap");
    }
    let _ = rustix::shm::unlink(name);
    out
}

impl State {
    fn process(&mut self, data: &[u8]) {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(data);
        // Hold back an unfinished graphics command until the rest arrives.
        if let Some(start) = buf.windows(2).rposition(|w| w == b"\x1b_")
            && !buf[start..].windows(2).any(|w| w == b"\x1b\\")
        {
            self.pending = buf.split_off(start);
        }
        let mut pos = 0;
        let matches: Vec<(usize, usize, String, Vec<u8>)> = APC
            .captures_iter(&buf)
            .map(|c| {
                let m = c.get(0).unwrap();
                let keys = String::from_utf8_lossy(&c[1]).into_owned();
                (m.start(), m.end(), keys, c.get(2).map_or(vec![], |p| p.as_bytes().to_vec()))
            })
            .collect();
        for (start, end, keys, payload) in matches {
            self.text(&buf[pos..start]);
            self.graphics(&keys, &payload);
            pos = end;
        }
        self.text(&buf[pos..]);
    }

    fn send(&mut self, data: &[u8]) {
        let _ = self.reply.write_all(data);
    }

    fn text(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let has = |needle: &[u8]| data.windows(needle.len()).any(|w| w == needle);
        if has(b"\x1b[14t") {
            let reply = format!("\x1b[4;{};{}t", self.rows * self.ch, self.cols * self.cw);
            self.send(reply.as_bytes());
        }
        if has(b"\x1b[?1016$p") {
            let reply = format!("\x1b[?1016;{}$y", if self.pixel_mouse { 1 } else { 0 });
            self.send(reply.as_bytes());
        }
        if has(b"\x1b[?u") && self.key_events {
            self.send(b"\x1b[?3u"); // kitty keyboard flags: disambiguate + report event types
        }
        if has(b"\x1b[c") {
            self.send(b"\x1b[?62;22c"); // primary device attributes ends every query
        }
        self.parser.process(data);
    }

    fn graphics(&mut self, keys_s: &str, payload: &[u8]) {
        let keys: HashMap<String, String> = keys_s
            .split(',')
            .filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
            .collect();
        let get = |k: &str| keys.get(k).map(String::as_str);
        let name = || String::from_utf8(B64.decode(payload).unwrap()).unwrap();
        if get("a") == Some("d") {
            if get("i") == Some("7803") {
                self.overlay = None;
            }
            if get("i").is_some()
                && self.image.as_ref().is_some_and(|im| im.keys.get("i").map(String::as_str) == get("i"))
            {
                self.graph_shown = false; // the graph's latest frame was taken down
            }
            if get("d") == Some("A") {
                self.graph_shown = false;
            }
            return;
        }
        if get("a") == Some("q") {
            let ok = get("t") != Some("s") || self.shm_ok;
            if get("t") == Some("s") {
                let _ = rustix::shm::unlink(name().as_str());
            }
            let reply = format!("\x1b_Gi={};{}\x1b\\", keys["i"], if ok { "OK" } else { "ENOTSUP" });
            self.send(reply.as_bytes());
            return;
        }
        if get("a") == Some("T") && get("t") == Some("s") {
            let (w, h): (usize, usize) = (keys["s"].parse().unwrap(), keys["v"].parse().unwrap());
            let rgba = shm_read(&name(), w * h * 4);
            self.image(keys, w, h, rgba, "shm");
        } else if get("a") == Some("T") || (!self.chunks.is_empty() && keys.contains_key("m")) {
            if get("a") == Some("T") {
                self.chunks.clear();
                self.chunk_keys = keys.clone();
            }
            self.chunks.extend_from_slice(payload);
            if get("m") == Some("0") {
                let k = std::mem::take(&mut self.chunk_keys);
                let compressed = B64.decode(std::mem::take(&mut self.chunks)).unwrap();
                let mut raw = vec![];
                flate2::read::ZlibDecoder::new(&compressed[..]).read_to_end(&mut raw).unwrap();
                let (w, h) = (k["s"].parse().unwrap(), k["v"].parse().unwrap());
                assert_eq!(raw.len(), w * h * 4);
                self.image(k, w, h, raw, "direct");
            }
        }
    }

    fn image(&mut self, keys: HashMap<String, String>, w: usize, h: usize, rgba: Vec<u8>, transport: &'static str) {
        if keys.get("i").map(String::as_str) == Some("7803") {
            self.overlay = Some(Image { keys, w, h, rgba });
            return;
        }
        self.image = Some(Image { keys, w, h, rgba }); // keep only the latest frame
        self.graph_shown = true;
        self.frames += 1;
        self.transports.insert(transport);
    }
}

impl FakeKitty {
    pub fn start(bin: &Path, args: &[String], o: Options) -> FakeKitty {
        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
        // macOS' /dev/ptmx transiently refuses (ENXIO) while other tests' ptys are torn down.
        let mut attempts = 0;
        let master = loop {
            match openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY) {
                Ok(fd) => break fd,
                Err(_) if attempts < 100 => {
                    attempts += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("openpt: {e}"),
            }
        };
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let slave_name = ptsname(&master, Vec::new()).unwrap();
        let slave = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(rustix::fs::OFlags::NOCTTY.bits() as i32)
            .open(slave_name.to_str().unwrap())
            .unwrap();
        // macOS only accepts a window size once the slave side is open.
        rustix::termios::tcsetwinsize(&master, winsize(o.rows, o.cols, o.cell.0, o.cell.1)).unwrap();
        let mut cmd = Command::new(bin);
        cmd.args(args)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave))
            .env("TERM", "xterm-kitty")
            .envs(o.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        // The app gets the pty as its controlling terminal, so resizes deliver SIGWINCH.
        // SAFETY: only async-signal-safe syscalls between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                rustix::process::setsid()?;
                rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
                Ok(())
            });
        }
        let child = cmd.spawn().expect("spawn lethyn");
        let master = File::from(master);
        let state = Arc::new(Mutex::new(State {
            parser: vt100::Parser::new(nz(o.rows), nz(o.cols), 0),
            raw: vec![],
            image: None,
            graph_shown: false,
            overlay: None,
            key_events: o.key_events,
            frames: 0,
            transports: BTreeSet::new(),
            last_output: Instant::now(),
            pending: vec![],
            chunks: vec![],
            chunk_keys: HashMap::new(),
            shm_ok: o.shm,
            pixel_mouse: o.pixel_mouse,
            rows: o.rows,
            cols: o.cols,
            cw: o.cell.0,
            ch: o.cell.1,
            reply: master.try_clone().unwrap(),
        }));
        let (reader_state, mut reader) = (state.clone(), master.try_clone().unwrap());
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 1 << 16];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break, // EIO once the app has exited
                    Ok(n) => n,
                };
                let mut s = reader_state.lock().unwrap();
                s.raw.extend_from_slice(&buf[..n]);
                s.last_output = Instant::now();
                s.process(&buf[..n]);
            }
        });
        FakeKitty {
            state,
            master,
            child,
            cols: o.cols,
            rows: o.rows,
            cw: o.cell.0,
            ch: o.cell.1,
            pixel_mouse: o.pixel_mouse,
            expect_exit: false,
        }
    }

    // --- driving -------------------------------------------------------------------------
    pub fn send(&mut self, data: &[u8]) {
        self.master.write_all(data).unwrap();
    }

    /// Tap keys: press, and (with key event reporting) release.
    pub fn key(&mut self, names: &[&str]) {
        let events = self.state.lock().unwrap().key_events;
        for n in names {
            let press = encode_key(n);
            self.send(&press);
            if events && let Some(release) = encode_release(&press) {
                self.send(&release);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Press a key without letting go (with key event reporting; see `key_up`).
    pub fn key_down(&mut self, name: &str) {
        self.send(&encode_key(name));
    }

    pub fn key_up(&mut self, name: &str) {
        let release = encode_release(&encode_key(name)).expect("a key with a release event");
        self.send(&release);
    }

    pub fn overlay(&self) -> Option<Image> {
        self.state.lock().unwrap().overlay.clone()
    }

    pub fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            self.send(ch.to_string().as_bytes());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn paste(&mut self, text: &str) {
        let mut data = b"\x1b[200~".to_vec();
        data.extend_from_slice(text.as_bytes());
        data.extend_from_slice(b"\x1b[201~");
        self.send(&data);
    }

    fn xy(&self, col: f64, row: f64) -> (i64, i64) {
        if self.pixel_mouse {
            let (cw, ch) = (self.cw as f64, self.ch as f64);
            ((col * cw + cw / 2.0).round() as i64 + 1, (row * ch + ch / 2.0).round() as i64 + 1)
        } else {
            (col as i64 + 1, row as i64 + 1)
        }
    }

    /// action: click | press | release | move | drag | wheelup | wheeldown
    pub fn mouse(&mut self, col: f64, row: f64, action: &str) {
        self.mouse_with(col, row, action, false, false, None);
    }

    pub fn mouse_with(&mut self, col: f64, row: f64, action: &str, ctrl: bool, shift: bool, px: Option<(i64, i64)>) {
        let (x, y) = px.map_or_else(|| self.xy(col, row), |(x, y)| (x + 1, y + 1));
        let mods = if shift { 4 } else { 0 } + if ctrl { 16 } else { 0 };
        let seq: Vec<(u32, char)> = match action {
            "press" => vec![(mods, 'M')],
            "release" => vec![(mods, 'm')],
            "click" => vec![(mods, 'M'), (mods, 'm')],
            "move" => vec![(35 | mods, 'M')],
            "drag" => vec![(32 | mods, 'M')],
            "wheelup" => vec![(64 | mods, 'M')],
            "wheeldown" => vec![(65 | mods, 'M')],
            other => panic!("unknown mouse action {other:?}"),
        };
        for (b, fin) in seq {
            self.send(format!("\x1b[<{b};{x};{y}{fin}").as_bytes());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        {
            let mut s = self.state.lock().unwrap();
            (s.cols, s.rows) = (cols, rows);
            s.parser.set_size(nz(rows), nz(cols));
        }
        (self.cols, self.rows) = (cols, rows);
        // The kernel sends SIGWINCH to the app.
        rustix::termios::tcsetwinsize(self.master.as_fd(), winsize(rows, cols, self.cw, self.ch)).unwrap();
    }

    // --- reading -------------------------------------------------------------------------
    /// The screen as text, one string per row (wide characters take one char, like pyte).
    pub fn lines(&self) -> Vec<String> {
        let s = self.state.lock().unwrap();
        let screen = s.parser.screen();
        (0..s.rows)
            .map(|r| {
                (0..s.cols)
                    .filter_map(|c| screen.cell(r, c))
                    .filter(|cell| !cell.is_wide_continuation())
                    .map(|cell| if cell.contents().is_empty() { " ".to_string() } else { cell.contents().to_string() })
                    .collect()
            })
            .collect()
    }

    pub fn text(&self) -> String {
        self.lines().join("\n")
    }

    pub fn line(&self, row: usize) -> String {
        self.lines().swap_remove(row)
    }

    pub fn status(&self) -> String {
        self.lines().pop().unwrap()
    }

    /// A cell's character ("" for the second half of a wide one) and background colour
    /// (None: the terminal's default).
    pub fn cell(&self, col: u16, row: u16) -> (String, Option<[u8; 3]>) {
        let s = self.state.lock().unwrap();
        let cell = s.parser.screen().cell(row, col).expect("cell on screen");
        let text = if cell.is_wide_continuation() {
            String::new()
        } else if cell.contents().is_empty() {
            " ".into()
        } else {
            cell.contents().into()
        };
        let bg = match cell.bgcolor() {
            vt100::Color::Rgb(r, g, b) => Some([r, g, b]),
            vt100::Color::Default => None,
            vt100::Color::Idx(i) => panic!("indexed colour {i} where truecolor was expected"),
        };
        (text, bg)
    }

    pub fn underlined(&self, col: u16, row: u16) -> bool {
        self.state.lock().unwrap().parser.screen().cell(row, col).expect("cell on screen").underline()
    }

    pub fn image(&self) -> Image {
        self.state.lock().unwrap().image.clone().expect("no graph frame yet")
    }

    pub fn has_image(&self) -> bool {
        self.state.lock().unwrap().image.is_some()
    }

    /// Whether the graph is on the screen: its latest frame placed and not taken down since.
    pub fn graph_shown(&self) -> bool {
        self.state.lock().unwrap().graph_shown
    }

    pub fn frames(&self) -> usize {
        self.state.lock().unwrap().frames
    }

    pub fn transports(&self) -> Vec<&'static str> {
        self.state.lock().unwrap().transports.iter().copied().collect()
    }

    pub fn raw(&self) -> Vec<u8> {
        self.state.lock().unwrap().raw.clone()
    }

    pub fn wait_for(&mut self, what: &str, timeout: f64, mut check: impl FnMut(&FakeKitty) -> bool) {
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        while Instant::now() < deadline {
            if check(self) {
                return;
            }
            if !self.expect_exit && self.child.try_wait().unwrap().is_some() {
                panic!("app exited while waiting for {what}\n{}", self.text());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {what}\n--- screen ---\n{}", self.text());
    }

    pub fn wait_text(&mut self, needle: &str, timeout: f64) {
        let n = needle.to_string();
        self.wait_for(&format!("{needle:?}"), timeout, move |k| k.text().contains(&n));
    }

    /// Wait until the app stops drawing (animations finished).
    pub fn settle(&mut self, quiet: f64) {
        let q = Duration::from_secs_f64(quiet);
        self.wait_for("the app to go idle", 15.0, move |k| k.state.lock().unwrap().last_output.elapsed() > q);
    }

    fn wait_exit(&mut self, timeout: f64) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    /// Memory the app holds (resident set size), in MB.
    pub fn rss_mb(&self) -> f64 {
        let out = Command::new("ps").args(["-o", "rss=", "-p", &self.child.id().to_string()]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap_or(0.0) / 1024.0
    }

    /// CPU time the app has used so far, in seconds.
    pub fn cpu_seconds(&self) -> f64 {
        let out = Command::new("ps").args(["-o", "time=", "-p", &self.child.id().to_string()]).output().unwrap();
        // [[hh:]mm:]ss.cc
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .split(':')
            .fold(0.0, |acc, p| acc * 60.0 + p.parse::<f64>().unwrap_or(0.0))
    }

    /// Quit with ctrl+q; returns the exit code.
    pub fn quit(&mut self) -> i32 {
        self.expect_exit = true;
        self.key(&["ctrl+q"]);
        let status = self.wait_exit(5.0).expect("app did not quit");
        // Let the reader thread take the last bytes the app wrote.
        std::thread::sleep(Duration::from_millis(100));
        status.code().unwrap_or(-1)
    }
}

impl Drop for FakeKitty {
    /// Quit the way a user would (ctrl+q saves and restores the terminal); kill if stuck.
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            self.expect_exit = true;
            for k in ["esc", "esc", "ctrl+q"] {
                let _ = self.master.write_all(&encode_key(k));
                std::thread::sleep(Duration::from_millis(20));
            }
            if self.wait_exit(5.0).is_none() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}
