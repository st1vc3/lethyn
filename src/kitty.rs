//! Terminal plumbing: raw mode, pixel-precise mouse input, and the Kitty graphics protocol.
//!
//! Frames are sent as raw RGBA. Two transports:
//!   * shm    - POSIX shared memory (t=s). Near zero-copy, local terminals only. Preferred.
//!   * direct - zlib-compressed, base64 inline (t=d, o=z). Works over SSH, but much slower.
//!
//! Frames are double-buffered across two image ids inside a synchronized-update block, so
//! replacing an image never flickers.

use std::io::Write as _;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use regex::bytes::Regex;
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::termios::{OptionalActions, Termios};

pub fn apc(keys: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = b"\x1b_G".to_vec();
    out.extend_from_slice(keys.as_bytes());
    if !payload.is_empty() {
        out.push(b';');
        out.extend_from_slice(payload);
    }
    out.extend_from_slice(b"\x1b\\");
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TermSize {
    pub cols: u16,
    pub rows: u16,
    /// pixels
    pub width: u16,
    pub height: u16,
}

impl TermSize {
    pub fn cell_w(&self) -> f64 {
        self.width as f64 / self.cols.max(1) as f64
    }

    pub fn cell_h(&self) -> f64 {
        self.height as f64 / self.rows.max(1) as f64
    }
}

// any-motion, SGR, SGR-pixels
const MOUSE_ON: &[u8] = b"\x1b[?1003h\x1b[?1006h\x1b[?1016h";
const MOUSE_OFF: &[u8] = b"\x1b[?1016l\x1b[?1006l\x1b[?1003l";
// alt screen, hide cursor, no autowrap, bracketed paste, kitty keyboard "disambiguate" and
// "report event types" (flags 1 + 2: key repeat and release, so a held Esc can be told apart)
const ENTER: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[?2004h\x1b[>3u\x1b[2J";
const LEAVE: &[u8] = b"\x1b[<u\x1b[?2004l\x1b[?7h\x1b[0 q\x1b[?25h\x1b[?1049l";

/// The controlling terminal in raw mode; restored on drop.
pub struct Terminal {
    saved: Option<Termios>,
}

fn stdin() -> BorrowedFd<'static> {
    rustix::stdio::stdin()
}

fn stdout() -> BorrowedFd<'static> {
    rustix::stdio::stdout()
}

impl Terminal {
    pub fn enter() -> std::io::Result<Terminal> {
        let saved = rustix::termios::tcgetattr(stdin())?;
        let mut raw = saved.clone();
        raw.make_raw();
        rustix::termios::tcsetattr(stdin(), OptionalActions::Now, &raw)?;
        let term = Terminal { saved: Some(saved) };
        term.write(ENTER);
        Ok(term)
    }

    pub fn mouse(&self, on: bool) {
        self.write(if on { MOUSE_ON } else { MOUSE_OFF });
    }

    pub fn write(&self, data: &[u8]) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(data);
        let _ = out.flush();
    }

    /// Wait up to `timeout` seconds for input on the terminal or one of `extra` fds.
    /// Returns the terminal bytes read and whether any extra fd is readable.
    pub fn read(&self, timeout: Option<f64>, extra: &[BorrowedFd<'_>]) -> (Vec<u8>, bool) {
        let input = stdin();
        let mut fds = vec![PollFd::new(&input, PollFlags::IN)];
        fds.extend(extra.iter().map(|fd| PollFd::new(fd, PollFlags::IN)));
        let ts = timeout.map(|t| {
            let t = t.max(0.0);
            Timespec { tv_sec: t.trunc() as _, tv_nsec: (t.fract() * 1e9) as _ }
        });
        if rustix::event::poll(&mut fds, ts.as_ref()).is_err() {
            return (vec![], false); // EINTR (a signal): the caller loops
        }
        let ready = |f: &PollFd| f.revents().intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR);
        let mut data = vec![];
        if ready(&fds[0]) {
            let mut buf = vec![0u8; 1 << 16];
            if let Ok(n) = rustix::io::read(stdin(), &mut buf) {
                buf.truncate(n);
                data = buf;
            }
        }
        let signalled = fds[1..].iter().any(ready);
        (data, signalled)
    }

    pub fn size(&self) -> TermSize {
        let ws = rustix::termios::tcgetwinsize(stdout()).or_else(|_| rustix::termios::tcgetwinsize(stdin()));
        let ws = ws.unwrap_or(rustix::termios::Winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 });
        TermSize { cols: ws.ws_col, rows: ws.ws_row, width: ws.ws_xpixel, height: ws.ws_ypixel }
    }

    /// Send `request` followed by a Primary Device Attributes query and collect replies
    /// until the DA answer arrives (every terminal answers DA, so this never hangs).
    pub fn query(&self, request: &[u8], timeout: f64) -> Vec<u8> {
        static DA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[\?[\d;]*c").unwrap());
        let mut req = request.to_vec();
        req.extend_from_slice(b"\x1b[c");
        self.write(&req);
        let mut out = vec![];
        while !DA.is_match(&out) {
            let (data, _) = self.read(Some(timeout), &[]);
            if data.is_empty() {
                break;
            }
            out.extend(data);
        }
        out
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let mut out = apc("a=d,d=A,q=2", b"");
        out.extend_from_slice(MOUSE_OFF);
        out.extend_from_slice(LEAVE);
        self.write(&out);
        if let Some(saved) = self.saved.take() {
            let _ = rustix::termios::tcsetattr(stdin(), OptionalActions::Drain, &saved);
        }
    }
}

// --- shared memory -------------------------------------------------------------------------

/// A named POSIX shared memory object holding `data`. Returns its name ("/lethyn-...").
/// The caller (or the terminal, per the protocol) unlinks it.
pub fn shm_put(data: &[u8]) -> std::io::Result<String> {
    use rustix::shm::{Mode, OFlags};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let pid = std::process::id();
    let (name, fd): (String, OwnedFd) = loop {
        let name = format!("/lethyn-{pid}-{}", COUNTER.fetch_add(1, Ordering::Relaxed));
        match rustix::shm::open(name.as_str(), OFlags::CREATE | OFlags::EXCL | OFlags::RDWR, Mode::RUSR | Mode::WUSR) {
            Ok(fd) => break (name, fd),
            Err(rustix::io::Errno::EXIST) => continue, // left over from a crashed run
            Err(e) => return Err(e.into()),
        }
    };
    let write = || -> std::io::Result<()> {
        rustix::fs::ftruncate(&fd, data.len() as u64)?;
        if data.is_empty() {
            return Ok(());
        }
        use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
        // SAFETY: a fresh mapping of a file we just sized; only this function touches it.
        unsafe {
            let ptr = mmap(
                std::ptr::null_mut(),
                data.len(),
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::SHARED,
                fd.as_fd(),
                0,
            )?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
            munmap(ptr, data.len())?;
        }
        Ok(())
    };
    if let Err(e) = write() {
        let _ = rustix::shm::unlink(name.as_str());
        return Err(e);
    }
    Ok(name)
}

#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub graphics: bool,
    pub shm: bool,
    /// from CSI 14 t, if TIOCGWINSZ lacks pixels
    pub pixel_size: Option<(u16, u16)>,
    /// SGR-Pixels (mode 1016) reported as supported via DECRQM
    pub pixel_mouse: bool,
    /// the terminal reports key repeat and release (kitty keyboard protocol flag 2)
    pub key_events: bool,
}

pub fn probe(term: &Terminal) -> Capabilities {
    let shm = shm_put(&[0, 0, 0]).ok();
    let mut req = apc("i=31,s=1,v=1,a=q,t=d,f=24", B64.encode([0u8, 0, 0]).as_bytes());
    if let Some(name) = &shm {
        req.extend(apc("i=32,s=1,v=1,a=q,t=s,f=24,S=3", B64.encode(name).as_bytes()));
    }
    req.extend_from_slice(b"\x1b[14t\x1b[?1016$p\x1b[?u");
    let reply = term.query(&req, 1.0);
    if let Some(name) = &shm {
        let _ = rustix::shm::unlink(name.as_str()); // normally the terminal already did, as the protocol says
    }
    static STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b_Gi=(\d+)[^;]*;([^\x1b]*)\x1b\\").unwrap());
    static PIXELS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[4;(\d+);(\d+)t").unwrap());
    static PIXEL_MOUSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[\?1016;[123]\$y").unwrap());
    static KEY_FLAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[\?(\d+)u").unwrap());
    let ok = |id: &[u8]| STATUS.captures_iter(&reply).any(|c| &c[1] == id && &c[2] == b"OK");
    let num = |b: &[u8]| std::str::from_utf8(b).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    Capabilities {
        graphics: ok(b"31"),
        shm: ok(b"32"),
        pixel_size: PIXELS.captures(&reply).map(|c| (num(&c[2]), num(&c[1]))),
        pixel_mouse: PIXEL_MOUSE.is_match(&reply),
        key_events: KEY_FLAGS.captures(&reply).is_some_and(|c| num(&c[1]) & 2 != 0),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Transport {
    Shm,
    Direct,
}

/// Shows RGBA frames as a Kitty image placed at a cell rectangle. Callers wrap the bytes
/// of a frame (plus anything else drawn with it) in a synchronized update.
pub struct KittyCanvas {
    pub transport: Transport,
    slot: usize,
}

const IDS: [u32; 2] = [7801, 7802];
/// The cheatsheet, above the text and the graph.
const OVERLAY_ID: u32 = 7803;

impl KittyCanvas {
    pub fn new(transport: Transport) -> KittyCanvas {
        KittyCanvas { transport, slot: 0 }
    }

    /// The escape sequences that show `rgba` (w x h, straight alpha) at a cell rectangle.
    #[allow(clippy::too_many_arguments)]
    pub fn frame(&mut self, rgba: &[u8], w: u32, h: u32, col: u16, row: u16, cols: u16, rows: u16) -> Vec<u8> {
        let (new, old) = (IDS[self.slot], IDS[1 - self.slot]);
        self.slot ^= 1;
        let keys = format!("a=T,f=32,s={w},v={h},i={new},p=1,c={cols},r={rows},C=1,q=2");
        let mut out = format!("\x1b[{};{}H", row + 1, col + 1).into_bytes();
        out.extend(self.transmit(&keys, rgba));
        out.extend(apc(&format!("a=d,d=I,i={old},q=2"), b""));
        out
    }

    /// Show `rgba` over the whole window, above text and graph (z=1), replacing any earlier one.
    pub fn overlay(&mut self, rgba: &[u8], w: u32, h: u32, cols: u16, rows: u16) -> Vec<u8> {
        let keys = format!("a=T,f=32,s={w},v={h},i={OVERLAY_ID},p=1,c={cols},r={rows},z=1,C=1,q=2");
        let mut out = b"\x1b[1;1H".to_vec();
        out.extend(self.transmit(&keys, rgba));
        out
    }

    /// Take the graph off the screen.
    pub fn clear(&self) -> Vec<u8> {
        IDS.iter().flat_map(|id| apc(&format!("a=d,d=I,i={id},q=2"), b"")).collect()
    }

    pub fn remove_overlay(&self) -> Vec<u8> {
        apc(&format!("a=d,d=I,i={OVERLAY_ID},q=2"), b"")
    }

    /// The image data for a transmit-and-place command with `keys`.
    fn transmit(&self, keys: &str, rgba: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        let shm = if self.transport == Transport::Shm { shm_put(rgba).ok() } else { None };
        if let Some(name) = shm {
            out.extend(apc(&format!("{keys},t=s,S={}", rgba.len()), B64.encode(name).as_bytes()));
        } else {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(1));
            let _ = z.write_all(rgba);
            let data = B64.encode(z.finish().unwrap_or_default());
            let chunks: Vec<&[u8]> = if data.is_empty() { vec![b""] } else { data.as_bytes().chunks(4096).collect() };
            for (k, chunk) in chunks.iter().enumerate() {
                let more = (k + 1 < chunks.len()) as u8;
                let head = if k == 0 { format!("{keys},t=d,o=z,m={more}") } else { format!("m={more},q=2") };
                out.extend(apc(&head, chunk));
            }
        }
        out
    }
}

// --- input ---------------------------------------------------------------------------------
// Keys are strings: a single character for text ("a", "é"), otherwise a name with modifier
// prefixes in the order ctrl+alt+shift+super, e.g. "enter", "ctrl+s", "alt+shift+left".

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mouse {
    pub x: i32,
    pub y: i32,
    /// 0 left, 1 middle, 2 right, 3 none, 8 back, 9 forward
    pub button: u8,
    /// false for release
    pub press: bool,
    pub motion: bool,
    /// +1 up, -1 down, 0 none
    pub wheel: i8,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    /// the pointer left the window (kitty reports this in SGR-pixel mode)
    pub leave: bool,
}

/// Bits of the SGR mouse button code (as kitty's mouse.c encodes them).
const CB_MOTION: i64 = 1 << 5;
const CB_SCROLL: i64 = 1 << 6;
const CB_EXTRA_BUTTON: i64 = 1 << 7;
const CB_LEAVE: i64 = 1 << 8;

impl Mouse {
    #[cfg(test)]
    pub fn new(x: i32, y: i32, button: u8, press: bool, motion: bool, wheel: i8) -> Mouse {
        Mouse { x, y, button, press, motion, wheel, ..Mouse::default() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// a key press
    Key(String),
    /// a key held down (terminals with key event reporting only)
    Repeat(String),
    /// a key let go (terminals with key event reporting only; not for plain text keys)
    Release(String),
    Mouse(Mouse),
    Paste(String),
}

pub const PASTE_START: &[u8] = b"\x1b[200~";
pub const PASTE_END: &[u8] = b"\x1b[201~";

static MOUSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A\x1b\[<(\d+);(-?\d+);(-?\d+)([Mm])").unwrap());
static CSI_SEQ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A\x1b\[([<=>?]?)([\d;:]*)([ -/]*)([@-~])").unwrap());
static SS3: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A\x1bO([A-Z])").unwrap());
// APC/DCS/OSC replies
static STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s-u)\A\x1b[_P\]X^].*?(?:\x1b\\|\x07)").unwrap());
static PARTIAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s-u)\A\x1b(\[[<=>?]?[\d;:]*[ -/]*|O|[_P\]X^].*)?\z").unwrap());

fn letter_key(c: u8) -> Option<&'static str> {
    Some(match c {
        b'A' => "up",
        b'B' => "down",
        b'C' => "right",
        b'D' => "left",
        b'H' => "home",
        b'F' => "end",
        b'P' => "f1",
        b'Q' => "f2",
        b'R' => "f3",
        b'S' => "f4",
        b'Z' => "shift+tab",
        _ => return None,
    })
}

fn tilde_key(n: u32) -> Option<&'static str> {
    Some(match n {
        1 | 7 => "home",
        4 | 8 => "end",
        2 => "insert",
        3 => "delete",
        5 => "pageup",
        6 => "pagedown",
        // kitty's keyboard protocol sends F3 only like this (CSI R is a cursor position report)
        11 => "f1",
        12 => "f2",
        13 => "f3",
        14 => "f4",
        15 => "f5",
        17 => "f6",
        18 => "f7",
        19 => "f8",
        20 => "f9",
        21 => "f10",
        23 => "f11",
        24 => "f12",
        _ => return None,
    })
}

fn codepoint_name(cp: u32) -> Option<&'static str> {
    Some(match cp {
        13 | 57414 => "enter",
        9 => "tab",
        127 | 8 => "backspace",
        27 => "esc",
        32 => "space",
        57399 => "0",
        _ => return None,
    })
}

fn ctrl_byte(b: u8) -> String {
    match b {
        0x0D | 0x0A => "enter".into(),
        0x09 => "tab".into(),
        0x7F => "backspace".into(),
        0x08 => "ctrl+backspace".into(),
        0x00 => "ctrl+space".into(),
        0x1C => "ctrl+\\".into(),
        0x1D => "ctrl+]".into(),
        0x1E => "ctrl+^".into(),
        0x1F => "ctrl+/".into(),
        _ => format!("ctrl+{}", (b + 96) as char),
    }
}

fn mods(n: u32) -> String {
    let n = n.saturating_sub(1);
    [(4, "ctrl+"), (2, "alt+"), (1, "shift+"), (8, "super+")]
        .iter()
        .filter(|(bit, _)| n & bit != 0)
        .map(|(_, p)| *p)
        .collect()
}

fn codepoint_key(cp: u32, m: u32) -> String {
    let prefix = mods(m);
    if cp == 32 && (prefix.is_empty() || prefix == "shift+") {
        return " ".into();
    }
    let name: String = match codepoint_name(cp) {
        Some(n) => n.into(),
        None if cp > 32 => match char::from_u32(cp) {
            Some(c) => c.to_string(),
            None => return String::new(),
        },
        None => return String::new(),
    };
    if (prefix.is_empty() || prefix == "shift+") && name.chars().count() == 1 {
        return if prefix.is_empty() { name } else { name.to_uppercase() }; // plain text
    }
    prefix + &name
}

/// A CSI key sequence as an event (empty key: not a key). The kitty keyboard protocol puts the
/// event type after the modifiers: `CSI 27;1:3u` is Esc released, `:2` a repeat.
fn csi_key(c: &regex::bytes::Captures) -> Event {
    if !c[1].is_empty() {
        return Event::Key(String::new()); // replies to our queries (DA, DECRQM, kitty keyboard flags)
    }
    let params = String::from_utf8_lossy(&c[2]);
    let sub =
        |i: usize, j: usize| params.split(';').nth(i).and_then(|p| p.split(':').nth(j)).and_then(|v| v.parse().ok());
    let nums: Vec<u32> = if params.is_empty() {
        vec![]
    } else {
        params.split(';').map(|p| p.split(':').next().unwrap().parse().unwrap_or(1)).collect()
    };
    let name = csi_key_name(&nums, c[4][0]);
    match sub(1, 1) {
        Some(2) => Event::Repeat(name),
        Some(3) => Event::Release(name),
        _ => Event::Key(name),
    }
}

fn csi_key_name(nums: &[u32], fin: u8) -> String {
    let m = nums.get(1).copied().unwrap_or(1);
    match fin {
        b'u' if !nums.is_empty() => codepoint_key(nums[0], m),
        b'~' if !nums.is_empty() => tilde_key(nums[0]).map_or(String::new(), |n| mods(m) + n),
        f => match letter_key(f) {
            Some(name) if name.contains('+') => name.into(),
            Some(name) => mods(m) + name,
            None => String::new(),
        },
    }
}

fn utf8_len(b: u8) -> usize {
    match b {
        0x00..=0x7F => 1,
        _ if b >> 5 == 0b110 => 2,
        _ if b >> 4 == 0b1110 => 3,
        _ if b >> 3 == 0b11110 => 4,
        _ => 1,
    }
}

/// Split raw input into keys, mouse events and pastes; returns unconsumed trailing bytes.
pub fn parse_input(buf: &[u8]) -> (Vec<Event>, Vec<u8>) {
    let mut events = vec![];
    let (mut i, n) = (0, buf.len());
    while i < n {
        let b = buf[i];
        let rest = &buf[i..];
        if b == 0x1B {
            if rest.starts_with(PASTE_START) {
                let Some(end) = rest.windows(PASTE_END.len()).position(|w| w == PASTE_END) else {
                    break; // wait for the rest of the paste
                };
                let text = String::from_utf8_lossy(&rest[PASTE_START.len()..end]);
                events.push(Event::Paste(text.replace("\r\n", "\n").replace('\r', "\n")));
                i += end + PASTE_END.len();
            } else if let Some(m) = MOUSE.captures(rest) {
                let num = |k: usize| String::from_utf8_lossy(&m[k]).parse::<i64>().unwrap_or(0);
                let (cb, x, y) = (num(1), num(2) - 1, num(3) - 1);
                i += m[0].len();
                let wheel = if cb & CB_SCROLL != 0 {
                    match cb & 3 {
                        0 => 1,
                        1 => -1,
                        _ => continue, // horizontal scroll
                    }
                } else {
                    0
                };
                let leave = cb & CB_LEAVE != 0;
                let button = match () {
                    _ if leave => 3,                                // not a button
                    _ if cb & CB_EXTRA_BUTTON != 0 => (cb & 3) + 8, // 8/9 = back/forward
                    _ => cb & 3,
                };
                events.push(Event::Mouse(Mouse {
                    x: x as i32,
                    y: y as i32,
                    button: button as u8,
                    press: &m[4] == b"M",
                    motion: cb & CB_MOTION != 0,
                    leave,
                    wheel,
                    shift: cb & 4 != 0,
                    alt: cb & 8 != 0,
                    ctrl: cb & 16 != 0,
                }));
            } else if let Some(m) = CSI_SEQ.captures(rest) {
                events.push(csi_key(&m));
                i += m[0].len();
            } else if let Some(m) = SS3.captures(rest) {
                events.push(Event::Key(letter_key(m[1][0]).unwrap_or("").into()));
                i += m[0].len();
            } else if let Some(m) = STRING.find(rest) {
                i += m.end();
            } else if rest.len() > 1 && PARTIAL.is_match(rest) {
                break; // incomplete escape sequence; wait for more bytes
            } else if rest.len() > 1 && rest[1] != 0x1B {
                // ESC + key = alt+key (legacy encoding)
                let len = utf8_len(rest[1]);
                if 1 + len > rest.len() {
                    break; // alt + an incomplete UTF-8 character
                }
                let (keys, _) = parse_input(&rest[1..1 + len]);
                let key = match keys.first() {
                    Some(Event::Key(k)) => k.clone(),
                    _ => String::new(),
                };
                events.push(Event::Key(if key.is_empty() {
                    "esc".into()
                } else if key.contains('+') {
                    format!("alt+{key}")
                } else {
                    format!("alt+{}", key.to_lowercase())
                }));
                i += 1 + len;
            } else {
                events.push(Event::Key("esc".into()));
                i += 1;
            }
        } else if b < 0x20 || b == 0x7F {
            events.push(Event::Key(ctrl_byte(b)));
            i += 1;
        } else {
            let size = utf8_len(b);
            if i + size > n {
                break; // incomplete UTF-8 character
            }
            events.push(Event::Key(String::from_utf8_lossy(&buf[i..i + size]).into_owned()));
            i += size;
        }
    }
    events.retain(|e| !matches!(e, Event::Key(k) | Event::Repeat(k) | Event::Release(k) if k.is_empty()));
    (events, buf[i..].to_vec())
}

/// Put text on the system clipboard (kitty allows writes by default).
pub fn osc52_copy(text: &str) -> Vec<u8> {
    let mut out = b"\x1b]52;c;".to_vec();
    out.extend(B64.encode(text).as_bytes());
    out.extend_from_slice(b"\x1b\\");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(data: &[u8]) -> Vec<Event> {
        let (events, rest) = parse_input(data);
        assert!(rest.is_empty(), "left over: {rest:?}");
        events
    }

    fn k(names: &[&str]) -> Vec<Event> {
        names.iter().map(|n| Event::Key(n.to_string())).collect()
    }

    #[test]
    fn text_and_utf8() {
        assert_eq!(keys("aé日".as_bytes()), k(&["a", "é", "日"]));
        assert_eq!(parse_input(&"é".as_bytes()[..1]), (vec![], "é".as_bytes()[..1].to_vec()));
    }

    #[test]
    fn legacy_and_kitty_keys_with_modifiers() {
        assert_eq!(keys(b"\x13\x7f\r\t"), k(&["ctrl+s", "backspace", "enter", "tab"]));
        assert_eq!(
            keys(b"\x1b[115;5u\x1b[13;5u\x1b[122;6u\x1b[27u"),
            k(&["ctrl+s", "ctrl+enter", "ctrl+shift+z", "esc"])
        );
        assert_eq!(
            keys(b"\x1b[1;5C\x1b[1;2A\x1b[1;7D\x1b[3~\x1b[5;5~\x1b[Z"),
            k(&["ctrl+right", "shift+up", "ctrl+alt+left", "delete", "ctrl+pageup", "shift+tab"])
        );
        assert_eq!(keys(b"\x1bOP\x1b[13~\x1b[1;2R\x1b[15~"), k(&["f1", "f3", "shift+f3", "f5"]));
        assert_eq!(keys(b"\x1b[97;2u\x1b[32;2u"), k(&["A", " "]));
        assert_eq!(keys(b"\x1bb\x1b\x7f"), k(&["alt+b", "alt+backspace"]));
        assert_eq!(keys("\x1bé".as_bytes()), k(&["alt+é"]));
    }

    #[test]
    fn key_repeat_and_release_events() {
        assert_eq!(
            keys(b"\x1b[27u\x1b[27;1:2u\x1b[27;1:3u\x1b[115;5:3u\x1b[1;1:2A\x1b[1;5:1C"),
            vec![
                Event::Key("esc".into()),
                Event::Repeat("esc".into()),
                Event::Release("esc".into()),
                Event::Release("ctrl+s".into()),
                Event::Repeat("up".into()),
                Event::Key("ctrl+right".into()),
            ]
        );
    }

    #[test]
    fn replies_are_swallowed() {
        assert_eq!(keys(b"\x1b_Gi=31;OK\x1b\\\x1b[?1016;1$y\x1b[?62;c\x1b[?1u"), vec![]);
    }

    #[test]
    fn mouse_and_horizontal_wheel() {
        let m = keys(b"\x1b[<16;10;20M");
        assert_eq!(m, vec![Event::Mouse(Mouse { ctrl: true, ..Mouse::new(9, 19, 0, true, false, 0) })]);
        let w = keys(b"\x1b[<65;1;1M");
        assert!(matches!(w[0], Event::Mouse(Mouse { wheel: -1, .. })));
        assert_eq!(keys(b"\x1b[<66;1;1M\x1b[<67;1;1M"), vec![]);
        // kitty's "pointer left the window" (LEAVE | MOTION): not a left-button drag
        let leave = keys(b"\x1b[<288;344;715M");
        assert!(matches!(leave[0], Event::Mouse(Mouse { leave: true, button: 3, motion: true, .. })));
        let back = keys(b"\x1b[<128;5;5M");
        assert!(matches!(back[0], Event::Mouse(Mouse { button: 8, leave: false, .. })));
    }

    #[test]
    fn bracketed_paste_waits_for_the_end() {
        let (events, rest) = parse_input(b"\x1b[200~hello\r\nwor");
        assert!(events.is_empty() && rest.starts_with(b"\x1b[200~"));
        let mut more = rest.clone();
        more.extend_from_slice(b"ld\x1b[201~");
        assert_eq!(keys(&more), vec![Event::Paste("hello\nworld".into())]);
    }

    #[test]
    fn incomplete_escape_waits() {
        assert_eq!(parse_input(b"\x1b[1;5"), (vec![], b"\x1b[1;5".to_vec()));
        assert_eq!(parse_input(b"\x1b"), (k(&["esc"]), vec![]));
    }

    #[test]
    fn shared_memory_round_trip() {
        let name = shm_put(b"abc").unwrap();
        let fd = rustix::shm::open(name.as_str(), rustix::shm::OFlags::RDONLY, rustix::shm::Mode::empty()).unwrap();
        let mut buf = [0u8; 3];
        // macOS can't read() shm objects; map it like the terminal does.
        unsafe {
            use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
            let p = mmap(std::ptr::null_mut(), 3, ProtFlags::READ, MapFlags::SHARED, &fd, 0).unwrap();
            std::ptr::copy_nonoverlapping(p.cast::<u8>(), buf.as_mut_ptr(), 3);
            munmap(p, 3).unwrap();
        }
        rustix::shm::unlink(name.as_str()).unwrap();
        assert_eq!(&buf, b"abc");
    }
}
