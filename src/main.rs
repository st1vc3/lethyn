//! lethyn: a Markdown vault editor for the terminal with a live, animated link graph.

mod app;
mod cheatsheet;
mod clock;
mod config;
mod editor;
mod export;
mod files;
mod find;
mod graph;
mod grep;
mod kitty;
mod line_ends;
mod markdown;
mod mock;
mod pane;
mod physics;
mod pyrandom;
mod raster;
mod render;
mod screen;
mod theme;
mod vault;
mod vim;
mod width;
mod width_table;

use std::io::{IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use clap::{Parser, ValueEnum};

use crate::app::{App, Sheet};
use crate::config::{Config, ConfigError, tilde};
use crate::export::{Recorder, flatten, write_png};
use crate::graph::GraphView;
use crate::kitty::{Capabilities, Event, KittyCanvas, Mouse, TermSize, Terminal, Transport, parse_input, probe};
use crate::screen::ScreenDiff;
use crate::vault::{Vault, write_demo_vault, write_test_note};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum TransportArg {
    Auto,
    Shm,
    Direct,
}

#[derive(Parser, Debug)]
#[command(name = "lethyn", version, about = "Markdown vault editor with a live, animated link graph (Kitty graphics).")]
struct Args {
    /// folder of Markdown notes (default: a generated demo vault)
    vault: Option<PathBuf>,
    /// note to open first (default: most recently edited)
    #[arg(long, value_name = "NOTE")]
    open: Option<String>,
    /// demo vault: add N random notes (stress test)
    #[arg(long, default_value_t = 0, value_name = "N")]
    demo_extra: usize,
    /// settings file (default: $LETHYN_CONFIG, else $XDG_CONFIG_HOME/lethyn/lethyn.yml, with
    /// ~/.config for an unset XDG_CONFIG_HOME)
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    /// write a settings file listing every option at its default, then exit
    #[arg(long)]
    init_config: bool,
    /// graph frame rate (default: 60)
    #[arg(long)]
    fps: Option<f64>,
    #[arg(long, value_enum, default_value_t = TransportArg::Auto)]
    transport: TransportArg,
    /// graph render resolution (default: 1 shm, 0.5 direct)
    #[arg(long, default_value_t = 0.0)]
    scale: f64,
    /// graph UI scale; default guesses from cell height
    #[arg(long, default_value_t = 0.0)]
    dpr: f64,
    /// where F5/F6 save pictures and GIFs (default: ~/Pictures)
    #[arg(long, value_name = "DIR")]
    export_dir: Option<PathBuf>,
    /// let the terminal background show through (overrides the settings file)
    #[arg(long, overrides_with = "no_transparent")]
    transparent: bool,
    /// paint the window background (overrides the settings file)
    #[arg(long, overrides_with = "transparent")]
    no_transparent: bool,
    /// render the graph headlessly to .png (settled) or .gif (unfolding)
    #[arg(long, value_name = "FILE")]
    snapshot: Option<PathBuf>,
    /// length of a --snapshot .gif
    #[arg(long, default_value_t = 4.0)]
    seconds: f64,
    /// snapshot size WxH
    #[arg(long, default_value = "2400x1500")]
    size: String,
    /// snapshot simulation ticks
    #[arg(long, default_value_t = 300)]
    ticks: usize,
    /// snapshot: don't colour by folder
    #[arg(long)]
    no_groups: bool,
}

/// A message for the user, printed instead of a backtrace.
struct Fail(String);

impl<E: std::fmt::Display> From<E> for Fail {
    fn from(e: E) -> Fail {
        Fail(e.to_string())
    }
}

/// "1 note", "3 notes": a count with its noun.
pub fn plural(n: usize, noun: &str) -> String {
    if n == 1 { format!("1 {noun}") } else { format!("{n} {noun}s") }
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail(msg)) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}

/// The demo vault's folder. One with extra notes gets its own, so it never grows the plain one.
fn default_demo_dir(extra: usize) -> PathBuf {
    let cache = config::xdg_dir("XDG_CACHE_HOME", ".cache");
    match extra {
        0 => cache.join("demo-vault"),
        n => cache.join(format!("demo-vault-{n}")),
    }
}

fn run(args: Args) -> Result<(), Fail> {
    if args.init_config {
        let target = config::expand_user(&args.config.clone().unwrap_or_else(config::default_path));
        config::write_template(&target).map_err(|e| Fail(format!("lethyn: {e}")))?;
        println!("Wrote {}: every setting is listed there, commented out.", tilde(&target));
        return Ok(());
    }
    let mut cfg = config::load(args.config.as_deref()).map_err(|e: ConfigError| Fail(format!("lethyn: {e}")))?;
    if args.transparent || args.no_transparent {
        cfg.theme.transparent = args.transparent;
    }

    let root = match &args.vault {
        Some(v) => config::expand_user(v),
        None => {
            let root = default_demo_dir(args.demo_extra);
            if !root.exists() {
                write_demo_vault(&root, 7, args.demo_extra)?;
            } else {
                write_test_note(&root)?;
            }
            root
        }
    };
    if !root.is_dir() {
        return Err(Fail(format!("Not a folder: {}", root.display())));
    }
    let vault = Vault::new(&root);
    match &args.snapshot {
        Some(out) => snapshot(vault, &args, &cfg, out),
        None => interactive(vault, &args, cfg),
    }
}

fn measure(term: &Terminal, fallback: Option<(u16, u16)>) -> Result<TermSize, Fail> {
    let mut size = term.size();
    if (size.width == 0 || size.height == 0)
        && let Some((w, h)) = fallback
    {
        (size.width, size.height) = (w, h);
    }
    if size.width == 0 {
        return Err(Fail("Terminal does not report its pixel size; cannot size the graph.".into()));
    }
    Ok(size)
}

/// How often a running lethyn looks for changed settings or theme files, in seconds.
const WATCH_EVERY: f64 = 0.5;

/// The settings file and the theme file it names, as `load` would read them.
fn watched(args: &Args, cfg: &Config) -> Vec<PathBuf> {
    std::iter::once(config::settings_path(args.config.as_deref()).0).chain(cfg.theme_file.clone()).collect()
}

/// Looks at `files` every [`WATCH_EVERY`] on a thread of its own and writes a byte to `wake` when
/// one changes, so the main loop wakes only for a change and an idle lethyn stays idle. Send it
/// other files to watch them instead; it ends with the main loop.
fn watch_files(files: Vec<PathBuf>, mut wake: UnixStream) -> Sender<Vec<PathBuf>> {
    let (tx, rx) = channel();
    let watcher = move || {
        let mut watch = config::Watch::new(files);
        loop {
            match rx.recv_timeout(Duration::from_secs_f64(WATCH_EVERY)) {
                Ok(files) => watch = config::Watch::new(files),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if watch.changed() && wake.write_all(&[1]).is_err() {
                return;
            }
        }
    };
    let _ = std::thread::Builder::new().name("lethyn-watch".into()).spawn(watcher);
    tx
}

/// Reads the settings again and takes their colours; anything else waits for the next start.
/// A file that doesn't load leaves the colours as they are and says why. True when the colours
/// changed.
fn reload_colors(app: &mut App, args: &Args) -> bool {
    match config::load(args.config.as_deref()) {
        Ok(mut cfg) => {
            if args.transparent || args.no_transparent {
                cfg.theme.transparent = args.transparent;
            }
            app.config.theme_file = cfg.theme_file;
            app.set_theme(cfg.theme)
        }
        Err(e) => {
            let mut e = e.to_string();
            for file in watched(args, &app.config) {
                if let Some(name) = file.file_name() {
                    e = e.replace(&tilde(&file), &name.to_string_lossy());
                }
            }
            let e = e.replace(": invalid settings:\n  ", ": ").replace(": invalid theme:\n  ", ": ");
            app.pane.flash(&format!("Colours not changed: {}", e.replace("\n  ", " · ")));
            false
        }
    }
}

/// Set by SIGTERM / SIGHUP: save and leave cleanly.
static STOP: AtomicBool = AtomicBool::new(false);

fn interactive(vault: Vault, args: &Args, cfg: Config) -> Result<(), Fail> {
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err(Fail("Needs an interactive terminal (try --snapshot out.png for headless).".into()));
    }
    render::preload_fonts();
    let fps = args.fps.unwrap_or(cfg.fps);
    let mut app = App::new(vault, args.open.as_deref(), args.export_dir.as_deref(), cfg);
    let term = Terminal::enter()?;
    let caps = probe(&term);
    if !caps.graphics {
        drop(term);
        return Err(Fail(
            "This terminal does not speak the Kitty graphics protocol.\n\
             Run it in kitty, Ghostty or WezTerm (not inside tmux/screen)."
                .into(),
        ));
    }
    let transport = match args.transport {
        TransportArg::Shm => Transport::Shm,
        TransportArg::Direct => Transport::Direct,
        TransportArg::Auto if caps.shm => Transport::Shm,
        TransportArg::Auto => Transport::Direct,
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        main_loop(&mut app, &term, caps, transport, args, fps)
    }));
    let unsaved = app.save_or_rescue();
    term.write(b"\x1b]22;default\x1b\\");
    drop(term);
    match result {
        Err(panic) => {
            if let Some(msg) = unsaved {
                eprintln!("lethyn: {msg}");
            }
            std::panic::resume_unwind(panic)
        }
        Ok(r) => match unsaved {
            Some(msg) => r.and(Err(Fail(format!("lethyn: {msg}")))),
            None => r,
        },
    }
}

fn main_loop(
    app: &mut App,
    term: &Terminal,
    caps: Capabilities,
    transport: Transport,
    args: &Args,
    fps: f64,
) -> Result<(), Fail> {
    let render_scale = if args.scale > 0.0 {
        args.scale
    } else if transport == Transport::Shm {
        1.0
    } else {
        0.5
    };
    let mut canvas = KittyCanvas::new(transport);
    let mut diff = ScreenDiff::default();
    let mut size = measure(term, caps.pixel_size)?;

    let (mut sig_r, sig_w) = UnixStream::pair()?;
    sig_r.set_nonblocking(true)?;
    for sig in [signal_hook::consts::SIGWINCH, signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        signal_hook::low_level::pipe::register(sig, sig_w.try_clone()?)?;
    }
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        // SAFETY: the handler only stores to an atomic.
        unsafe { signal_hook::low_level::register(sig, || STOP.store(true, Ordering::Relaxed)) }?;
    }

    let input_log = std::env::var_os("LETHYN_INPUT_LOG");
    let relayout = |app: &mut App, size: &mut TermSize| -> Result<(), Fail> {
        *size = measure(term, caps.pixel_size)?;
        app.layout(size.cols as i32, size.rows as i32);
        let dpr = if args.dpr > 0.0 { args.dpr } else { (size.cell_h() / 17.0).clamp(1.0, 4.0) };
        let w = (app.graph_cols as f64 * size.cell_w() * render_scale).round() as u32;
        let h = (app.graph_rows as f64 * size.cell_h() * render_scale).round() as u32;
        app.graph.resize(w.max(1), h.max(1), dpr * render_scale);
        Ok(())
    };
    let cell_of = |m: &Mouse, size: &TermSize| -> (i32, i32, i32, i32) {
        if caps.pixel_mouse {
            let (col, row) = ((m.x as f64 / size.cell_w()) as i32, (m.y as f64 / size.cell_h()) as i32);
            (col, row, (m.x as f64 * render_scale).round() as i32, (m.y as f64 * render_scale).round() as i32)
        } else {
            let gx = ((m.x as f64 + 0.5) * size.cell_w() * render_scale).round() as i32;
            let gy = ((m.y as f64 + 0.5) * size.cell_h() * render_scale).round() as i32;
            (m.x, m.y, gx, gy)
        }
    };

    app.key_events = caps.key_events;
    relayout(app, &mut size)?;
    term.mouse(true);
    let mut cursor_shape = 5;
    term.write(b"\x1b[5 q");
    let mut overlay = false;
    let frame_dt = 1.0 / fps;
    let mut last_frame = clock::now() - frame_dt;
    let mut last_split = (app.graph_cols, app.graph_rows, app.left_x, app.left_on);
    let (mut moving, mut pending, mut full) = (true, Vec::new(), true);
    let mut pending_clear = false;
    let (mut changed_r, changed_w) = UnixStream::pair()?;
    changed_r.set_nonblocking(true)?;
    let watcher = watch_files(watched(args, &app.config), changed_w);
    loop {
        let mut wait = app.next_timer();
        if moving {
            wait = wait.min((last_frame + frame_dt - clock::now()).max(0.0));
        }
        let (data, signalled) = term.read(Some(wait.max(0.0)), &[sig_r.as_fd(), changed_r.as_fd()]);
        let stop = signalled && STOP.load(Ordering::Relaxed);
        if signalled && !stop {
            let mut buf = [0u8; 1024];
            let (mut resized, mut changed) = (false, false);
            while sig_r.read(&mut buf).is_ok_and(|n| n > 0) {
                resized = true;
            }
            while changed_r.read(&mut buf).is_ok_and(|n| n > 0) {
                changed = true;
            }
            if resized {
                relayout(app, &mut size)?;
                full = true;
            }
            if changed {
                let theme_file = app.config.theme_file.clone();
                full |= reload_colors(app, args);
                if app.config.theme_file != theme_file {
                    let _ = watcher.send(watched(args, &app.config));
                }
            }
        }
        if !data.is_empty() {
            if let Some(log) = &input_log
                && let Ok(mut f) = std::fs::File::options().create(true).append(true).open(log)
            {
                let _ = writeln!(f, "{:?}", String::from_utf8_lossy(&data));
            }
            pending.extend_from_slice(&data);
            let (events, rest) = parse_input(&pending);
            pending = rest;
            for ev in events {
                if let Event::Mouse(m) = ev {
                    let (col, row, gx, gy) = cell_of(&m, &size);
                    let gx = gx - (app.left_x as f64 * size.cell_w() * render_scale).round() as i32;
                    app.on_mouse(m, col, row, gx, gy);
                    let shape = app.pointer_shape(col, row);
                    if !m.leave && shape != app.pointer {
                        app.pointer = shape;
                        term.write(format!("\x1b]22;{shape}\x1b\\").as_bytes());
                    }
                } else if !app.on_event(&ev) {
                    return Ok(());
                }
            }
            moving = true;
        }
        if stop {
            return Ok(());
        }
        app.tick();
        if (app.graph_cols, app.graph_rows, app.left_x, app.left_on) != last_split {
            if !app.left_on {
                pending_clear = true;
            }
            last_split = (app.graph_cols, app.graph_rows, app.left_x, app.left_on);
            relayout(app, &mut size)?;
            full = true;
        }
        moving = app.left_on && (moving || app.graph.wake || app.files.animating());
        if !app.pane.message.is_empty() && clock::now() - app.pane.message_t > 4.0 {
            app.pane.message.clear();
        }

        let now = clock::now();
        let mut out = b"\x1b[?2026h".to_vec();
        if full {
            out.extend_from_slice(b"\x1b[2J");
            diff.invalidate();
        }
        let sheet = app.sheet != Sheet::Closed;
        let sheet_changed = sheet != overlay;
        if sheet_changed {
            app.graph.set_blur(if sheet { 4.0 } else { 0.0 });
        }
        if std::mem::take(&mut pending_clear) {
            out.extend(canvas.clear());
        }
        if app.left_on && (full || sheet_changed || (!sheet && moving && now - last_frame >= frame_dt)) {
            let dt = (now - last_frame).min(0.1);
            if !sheet {
                moving = app.graph.update(dt);
            }
            out.extend(app.graph_frame(&mut canvas));
            app.graph.fps = 1.0 / dt.max(1e-3);
            last_frame = now;
        }
        if sheet && (sheet_changed || full) {
            let dpr = if args.dpr > 0.0 { args.dpr } else { (size.cell_h() / 17.0).clamp(1.0, 4.0) };
            let (w, h) = (size.width as u32, size.height as u32);
            let image = app.sheet_image(w, h, dpr);
            out.extend(canvas.overlay(&image, w, h, size.cols, size.rows));
        } else if !sheet && overlay {
            out.extend(canvas.remove_overlay());
        }
        overlay = sheet;
        let (surfaces, cur) = app.draw_text();
        for s in &surfaces {
            out.extend(diff.flush(s));
        }
        match cur {
            Some((x, y)) if !sheet => out.extend(format!("\x1b[{};{}H\x1b[?25h", y + 1, x + 1).as_bytes()),
            _ => out.extend_from_slice(b"\x1b[?25l"),
        }
        if app.pane.cursor_shape() != cursor_shape {
            cursor_shape = app.pane.cursor_shape();
            out.extend(format!("\x1b[{cursor_shape} q").as_bytes());
        }
        out.append(&mut app.clipboard_out);
        out.extend_from_slice(b"\x1b[?2026l");
        term.write(&out);
        full = false;
    }
}

/// Headless: settle the layout and write a PNG. Handy for tuning without a Kitty terminal.
fn snapshot(vault: Vault, args: &Args, cfg: &Config, out: &Path) -> Result<(), Fail> {
    let (w, h) = args
        .size
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
        .filter(|&(w, h)| w > 0 && h > 0)
        .ok_or_else(|| Fail(format!("--size: expected WxH, got {:?}", args.size)))?;
    let ext = out.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("png" | "gif")) {
        return Err(Fail(format!("--snapshot: expected a .png or .gif file, got {}", out.display())));
    }
    let theme = Arc::new(cfg.theme.clone());
    let mut view = GraphView::new(w, h, if args.dpr > 0.0 { args.dpr } else { 2.0 }, theme.clone());
    let (nodes, edges) = vault.graph();
    view.sync(&nodes, &edges, None);
    view.show_labels = cfg.labels;
    view.color_groups = cfg.color_folders && !args.no_groups;
    view.dot_size = cfg.dot_size;
    if ext.as_deref() == Some("gif") {
        let mut rec = Recorder::new(0.0, 30, 960, 60.0);
        let mut t = 0.0;
        for _ in 0..(args.seconds * 30.0).round() as usize {
            view.update(1.0 / 30.0);
            rec.add(flatten(view.render(), w as usize, h as usize, theme.background), t);
            t += 1.0 / 30.0;
        }
        rec.save(out, t)?;
        println!("{} frames -> {}", rec.frames.len(), out.display());
        return Ok(());
    }
    let t0 = clock::now();
    for _ in 0..args.ticks {
        view.update(1.0 / 60.0);
    }
    let t_sim = (clock::now() - t0) / args.ticks.max(1) as f64;
    (view.cam, view.zoom) = view.fit_target();
    if let Some(open) = &args.open {
        let key = vault.resolve(open).unwrap_or_else(|| open.clone());
        view.set_active(Some(&key));
    }
    for _ in 0..60 {
        view.render();
        view.update(1.0 / 60.0);
    }
    let t0 = clock::now();
    for _ in 0..9 {
        view.render();
    }
    let rgba = view.render().to_vec();
    let t_render = (clock::now() - t0) / 10.0;
    write_png(out, w as usize, h as usize, png::ColorType::Rgba, &rgba)?;
    println!(
        "{} nodes, {} edges | step+anim {:.2} ms | render {:.1} ms @ {w}x{h} -> {}",
        view.n(),
        view.edges.len(),
        t_sim * 1e3,
        t_render * 1e3,
        out.display()
    );
    Ok(())
}
