//! The app: graph (Kitty graphics) over a file browser on the left, Markdown editor on the right.
//!
//! Typing a [[link]] in the editor updates the vault's link graph live, and the graph view
//! animates the change. Clicking a node opens the note; the open note and the link under the
//! cursor are highlighted in the graph.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::clock;
use crate::config::{Config, tilde};
use crate::export::{Recorder, export_dir, flatten, save_png, stamp_path};
use crate::files::FileTree;
use crate::graph::{GraphView, is_unresolved};
use crate::kitty::{Event, KittyCanvas, Mouse, osc52_copy};
use crate::pane::{Action, Choice, Copied, EditorPane};
use crate::screen::{Style, Surface};
use crate::theme::Theme;
use crate::vault::{UNRESOLVED, Vault};

/// s after the last keystroke before links are re-read
pub const LINK_SYNC_DELAY: f64 = 0.25;
pub const RESCAN_EVERY: f64 = 2.0;
const MIN_GRAPH_COLS: i32 = 16;
const MIN_EDITOR_COLS: i32 = 30;
const MIN_GRAPH_ROWS: i32 = 4;
const MIN_FILES_ROWS: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Editor,
    Graph,
    Files,
}

impl Focus {
    fn name(self) -> &'static str {
        match self {
            Focus::Editor => "editor",
            Focus::Graph => "graph",
            Focus::Files => "files",
        }
    }
}

/// The part of the window under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    /// the vertical divider
    Cols,
    /// the divider between graph and files
    Rows,
    Graph,
    Files,
    Editor,
}

/// An I/O error's message without Rust's " (os error N)" suffix.
fn strerror(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

/// File name first, then a shortened folder: the name is what people look for.
pub fn short(path: &Path) -> String {
    let mut folder = tilde(path.parent().unwrap_or(Path::new("")));
    if folder.chars().count() > 28 {
        let parts: Vec<&str> = folder.split('/').collect();
        folder = format!("…/{}", parts[parts.len().saturating_sub(2)..].join("/"));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{name} in {folder}")
}

pub struct App {
    pub vault: Vault,
    pub config: Config,
    theme: Arc<Theme>,
    pub export_dir: PathBuf,
    pub recorder: Option<Recorder>,
    /// GIFs being written in the background
    pub encoding: usize,
    exported_tx: Sender<Result<PathBuf, String>>,
    exported_rx: Receiver<Result<PathBuf, String>>,
    pub graph: GraphView,
    pub pane: EditorPane,
    pub files: FileTree,
    pub focus: Focus,
    history: Vec<String>,
    hist_i: usize,
    /// left column's share of the width
    split: f64,
    /// graph's share of the left column's height
    vsplit: f64,
    pub cols: i32,
    pub rows: i32,
    pub graph_cols: i32,
    pub graph_rows: i32,
    /// a divider being dragged
    pub dragging: Option<Region>,
    pub pointer: &'static str,
    pub clipboard_out: Vec<u8>,
    pub now: f64,
    pub sync_due: Option<f64>,
    pub save_due: Option<f64>,
    pub scan_due: f64,
    seen_version: Option<u64>,
}

impl App {
    pub fn new(mut vault: Vault, start: Option<&str>, export_to: Option<&Path>, cfg: Config) -> App {
        let theme = Arc::new(cfg.theme.clone());
        let now = clock::now();
        let mut graph = GraphView::new(1, 1, 1.0, theme.clone());
        (graph.show_labels, graph.color_groups) = (cfg.labels, cfg.color_folders);
        if vault.notes.is_empty() {
            let _ = vault.save("Welcome", "# Welcome\n\nStart writing. Type [[ to link to another note.\n");
        }
        let (exported_tx, exported_rx) = channel();
        let mut app = App {
            export_dir: export_dir(export_to.or(cfg.export_dir.as_deref())),
            pane: EditorPane::new(theme.clone(), cfg.max_width),
            files: FileTree::default(),
            theme,
            config: cfg,
            vault,
            recorder: None,
            encoding: 0,
            exported_tx,
            exported_rx,
            graph,
            focus: Focus::Editor,
            history: vec![],
            hist_i: 0,
            split: 0.5,
            vsplit: 0.55,
            cols: 0,
            rows: 0,
            graph_cols: 0,
            graph_rows: 0,
            dragging: None,
            pointer: "",
            clipboard_out: vec![],
            now,
            sync_due: None,
            save_due: None,
            scan_due: now + RESCAN_EVERY,
            seen_version: None,
        };
        app.resync(None);
        let start = match start {
            Some(s) if app.vault.notes.contains_key(s) => Some(s.to_string()),
            Some(s) => app.vault.resolve(s),
            None => None,
        };
        let start = start.or_else(|| {
            let mut best: Option<(&String, f64)> = None;
            for (id, n) in &app.vault.notes {
                if best.is_none_or(|(_, m)| n.mtime > m) {
                    best = Some((id, n.mtime));
                }
            }
            best.map(|(id, _)| id.clone())
        });
        if let Some(start) = start {
            app.open(&start, true);
        }
        app.pane.flash("F1 shows all keys · ctrl+p opens notes · [[ links them");
        app
    }

    // --- layout --------------------------------------------------------------------------
    pub fn layout(&mut self, cols: i32, rows: i32) {
        (self.cols, self.rows) = (cols, rows);
        let g = (cols as f64 * self.split).round_ties_even() as i32; // Python's round()
        let g = g.min(cols - 1 - MIN_EDITOR_COLS).max(MIN_GRAPH_COLS);
        self.graph_cols = g.min(cols - 2).max(1);
        let r = (rows as f64 * self.vsplit).round_ties_even() as i32;
        self.graph_rows = r.max(MIN_GRAPH_ROWS).min(rows - MIN_FILES_ROWS).max(1);
        self.pane.resize(self.graph_cols + 1, cols - self.graph_cols - 1, rows);
    }

    // --- notes ---------------------------------------------------------------------------
    /// The vault's notes or links changed: update the graph (animated) and the file tree.
    pub fn resync(&mut self, origin: Option<&str>) {
        let (nodes, edges) = self.vault.graph();
        self.graph.sync(&nodes, &edges, origin);
        self.files.refresh(&self.vault);
    }

    pub fn open(&mut self, nid: &str, record: bool) {
        if self.pane.note.as_deref() == Some(nid) {
            return;
        }
        self.save();
        let Some(note) = self.vault.notes.get(nid) else { return };
        let text = note.text.clone();
        self.pane.load(nid, &text);
        self.seen_version = Some(self.pane.doc.version);
        self.graph.set_active(Some(nid));
        if record {
            self.history.truncate(if self.history.is_empty() { 0 } else { self.hist_i + 1 });
            self.history.push(nid.into());
            self.hist_i = self.history.len() - 1;
        }
        self.refresh_meta();
    }

    pub fn go(&mut self, step: isize) {
        let mut i = self.hist_i as isize + step;
        let valid = |i: isize, h: &Vec<String>| i >= 0 && (i as usize) < h.len();
        while valid(i, &self.history) && !self.vault.notes.contains_key(&self.history[i as usize]) {
            i += step;
        }
        if valid(i, &self.history) {
            self.hist_i = i as usize;
            let nid = self.history[self.hist_i].clone();
            self.open(&nid, false);
        }
    }

    pub fn follow(&mut self, target: Option<String>) {
        let Some(target) = target else {
            self.pane.flash("No link under the cursor");
            return;
        };
        let nid = match self.vault.resolve(&target) {
            Some(nid) => nid,
            None => {
                self.sync_links(); // make sure the graph knows the link before the note appears
                match self.vault.create(&target, "") {
                    Ok(nid) => {
                        let origin = self.pane.note.clone();
                        self.resync(origin.as_deref());
                        self.pane.flash(&format!("Created “{nid}”"));
                        nid
                    }
                    Err(e) => return self.pane.flash(&format!("Could not create the note: {}", strerror(&e))),
                }
            }
        };
        self.open(&nid, true);
    }

    pub fn create(&mut self, name: &str) {
        match self.vault.create(name, "") {
            Ok(nid) => {
                let origin = self.pane.note.clone();
                self.resync(origin.as_deref());
                self.open(&nid, true);
                self.pane.flash(&format!("Created “{nid}”"));
            }
            Err(e) => self.pane.flash(&format!("Could not create the note: {}", strerror(&e))),
        }
    }

    pub fn save(&mut self) {
        let Some(note) = self.pane.note.clone() else { return };
        if !self.pane.dirty() {
            return;
        }
        let text = self.pane.doc.text();
        if let Err(e) = self.vault.save(&note, &text) {
            self.pane.flash(&format!("Could not save: {}", strerror(&e)));
            return;
        }
        self.pane.saved_text = text;
        self.save_due = None;
        self.sync_links();
    }

    /// Push the editor's text into the vault model and animate any link changes.
    pub fn sync_links(&mut self) {
        self.sync_due = None;
        let Some(note) = self.pane.note.clone() else { return };
        if self.vault.set_text(&note, &self.pane.text_for_links()) {
            self.resync(Some(&note));
            self.refresh_meta();
        }
    }

    pub fn rescan(&mut self) {
        self.scan_due = self.now + RESCAN_EVERY;
        let changed = self.vault.scan();
        if changed.is_empty() {
            return;
        }
        let note = self.pane.note.clone();
        if let Some(note) = note.as_ref().filter(|n| changed.contains(*n))
            && let Some(disk) = self.vault.notes.get(note).map(|n| n.text.clone())
        {
            if !self.pane.dirty() && disk != self.pane.doc.text() {
                self.pane.doc.set_text(&disk);
                self.pane.saved_text = disk;
                self.seen_version = Some(self.pane.doc.version);
                self.pane.flash("Reloaded: changed on disk");
            } else if self.pane.dirty() {
                self.vault.set_text(note, &self.pane.text_for_links());
                self.pane.flash("Changed on disk; keeping your edits");
            }
        }
        self.resync(note.as_deref());
        self.refresh_meta();
    }

    fn refresh_meta(&mut self) {
        let note = self.pane.note.clone();
        self.pane.backlinks = note.as_ref().map_or(0, |n| self.vault.backlinks(n).len());
        self.pane.can_back = self.hist_i > 0;
        self.pane.can_forward = self.hist_i + 1 < self.history.len();
        let mut linked = HashSet::new();
        if let Some(n) = note.as_ref().and_then(|n| self.vault.notes.get(n)) {
            linked.extend(n.links.iter().filter_map(|t| self.vault.resolve(t)));
            linked.extend(self.vault.backlinks(&n.id));
        }
        self.files.set_active(&self.vault, note.as_deref(), linked);
    }

    pub fn peek_key(&self) -> Option<String> {
        if let Some(h) = &self.files.hover {
            return Some(h.clone());
        }
        let p = &self.pane;
        let target = p
            .hover_link
            .clone()
            .or_else(|| if p.focused && p.doc.selection().is_none() { p.link_under_cursor() } else { None })?;
        Some(self.vault.resolve(&target).unwrap_or_else(|| format!("{UNRESOLVED}{}", target.to_lowercase())))
    }

    // --- export --------------------------------------------------------------------------
    pub fn export_picture(&mut self) -> Option<PathBuf> {
        let focused = std::mem::replace(&mut self.graph.focused, false); // no focus styling in the picture
        let (w, h) = (self.graph.w as usize, self.graph.h as usize);
        let img = flatten(self.graph.render(), w, h, self.theme.background);
        self.graph.focused = focused;
        let result = stamp_path(&self.export_dir, ".png").and_then(|path| save_png(&img, &path).map(|_| path));
        match result {
            Ok(path) => {
                self.pane.flash(&format!("Saved {}", short(&path)));
                Some(path)
            }
            Err(e) => {
                self.pane.flash(&format!("Could not save picture: {}", strerror(&e)));
                None
            }
        }
    }

    pub fn toggle_recording(&mut self) {
        let Some(rec) = self.recorder.take() else {
            let c = &self.config;
            self.recorder = Some(Recorder::new(clock::now(), c.gif_fps, c.gif_max_width as usize, c.gif_max_seconds));
            self.graph.wake = true;
            self.pane.flash("Recording the graph… F6 to stop");
            return;
        };
        if rec.frames.is_empty() {
            self.pane.flash("Nothing recorded");
            return;
        }
        match stamp_path(&self.export_dir, ".gif") {
            Ok(path) => {
                self.encoding += 1;
                self.pane.flash(&format!("Encoding GIF ({} frames)…", rec.frames.len()));
                rec.save_async(path, clock::now(), self.exported_tx.clone());
            }
            Err(e) => self.pane.flash(&format!("Could not save GIF: {}", strerror(&e))),
        }
    }

    /// Render the graph and return the escape sequences that show it (recording the frame).
    pub fn graph_frame(&mut self, canvas: &mut KittyCanvas) -> Vec<u8> {
        let (w, h) = (self.graph.w, self.graph.h);
        let rgba = self.graph.render();
        let out = canvas.frame(rgba, w, h, 0, 0, self.graph_cols as u16, self.graph_rows as u16);
        if let Some(rec) = &mut self.recorder {
            rec.add(flatten(rgba, w as usize, h as usize, self.theme.background), clock::now());
        }
        if self.recorder.as_ref().is_some_and(Recorder::full) {
            self.toggle_recording();
        }
        out
    }

    fn collect_exports(&mut self) {
        while let Ok(result) = self.exported_rx.try_recv() {
            self.encoding -= 1;
            match result {
                Ok(path) => self.pane.flash(&format!("Saved {}", short(&path))),
                Err(e) => self.pane.flash(&format!("Could not save GIF: {e}")),
            }
        }
    }

    // --- input ---------------------------------------------------------------------------
    /// Returns false to quit.
    pub fn on_key(&mut self, ev: &Event) -> bool {
        let key = match ev {
            Event::Key(k) => k.as_str(),
            _ => "",
        };
        if key == "ctrl+q" {
            return false;
        }
        if self.pane.switcher.is_some() {
            match self.pane.switcher_key(&self.vault, ev) {
                Some(Choice::Open(nid)) => self.open(&nid, true),
                Some(Choice::Create(name)) => self.create(&name),
                None => {}
            }
            return true;
        }
        if self.pane.help {
            self.pane.help = false; // any key just closes the help
            return true;
        }
        match key {
            "ctrl+p" | "ctrl+o" | "ctrl+n" => {
                self.set_focus(Focus::Editor);
                self.pane.open_switcher(&self.vault, key == "ctrl+n");
            }
            "f1" | "ctrl+/" | "ctrl+?" => self.pane.help = true,
            "ctrl+g" => self.set_focus(if self.focus == Focus::Graph { Focus::Editor } else { Focus::Graph }),
            "ctrl+e" | "ctrl+shift+e" => {
                self.set_focus(if self.focus == Focus::Files { Focus::Editor } else { Focus::Files })
            }
            "f5" => {
                self.export_picture();
            }
            "f6" => self.toggle_recording(),
            "ctrl+s" => {
                self.save();
                self.pane.flash("Saved");
            }
            "ctrl+alt+left" | "ctrl+-" => self.go(-1),
            "ctrl+alt+right" | "ctrl+shift+-" | "ctrl+_" => self.go(1),
            _ if self.focus == Focus::Graph => self.graph_key(ev),
            _ if self.focus == Focus::Files => self.files_key(ev),
            "ctrl+enter" | "ctrl+]" | "alt+enter" | "f12" => {
                let target = self.pane.link_under_cursor();
                self.follow(target);
            }
            _ => {
                if let Some(copied) = self.pane.on_key(&self.vault, ev) {
                    self.clipboard_out.extend(osc52_copy(&self.pane.clipboard));
                    // ctrl+c quits in most terminal apps; say what happened instead
                    self.pane.flash(match copied {
                        Copied::Selection => "Copied",
                        Copied::Line => "Copied the line · ctrl+q quits",
                    });
                }
            }
        }
        true
    }

    fn graph_key(&mut self, ev: &Event) {
        let Event::Key(key) = ev else { return };
        match key.as_str() {
            "esc" | "tab" | "i" => self.set_focus(Focus::Editor),
            "enter" if self.graph.hover.is_some() => {
                let nid = self.graph.keys[self.graph.hover.unwrap()].clone();
                self.open(&nid, true);
            }
            "p" => {
                self.export_picture();
            }
            "g" => self.toggle_recording(),
            k => {
                self.graph.on_key(k);
            }
        }
    }

    fn files_key(&mut self, ev: &Event) {
        let Event::Key(key) = ev else { return };
        if key == "esc" || key == "tab" {
            return self.set_focus(Focus::Editor);
        }
        if let Some(nid) = self.files.on_key(&self.vault, key) {
            self.open(&nid, true);
            if key == "enter" {
                self.set_focus(Focus::Editor);
            }
        }
    }

    pub fn set_focus(&mut self, focus: Focus) {
        self.focus = focus;
        self.pane.focused = focus == Focus::Editor;
        self.pane.mode = focus.name().into();
        self.graph.focused = focus == Focus::Graph;
        self.files.focused = focus == Focus::Files;
        self.pane.update_completion(&self.vault);
    }

    pub fn region(&self, col: i32, row: i32) -> Region {
        if col == self.graph_cols {
            Region::Cols
        } else if col > self.graph_cols {
            Region::Editor
        } else if row < self.graph_rows {
            Region::Graph
        } else if row == self.graph_rows {
            Region::Rows
        } else {
            Region::Files
        }
    }

    /// col/row: cell under the pointer; gx/gy: pointer in graph render pixels.
    pub fn on_mouse(&mut self, m: Mouse, col: i32, row: i32, gx: i32, gy: i32) {
        if m.leave {
            // The pointer left the window: nothing is under it any more (a drag keeps going).
            if self.dragging.is_none() && self.graph.drag.is_none() && !self.pane.dragging {
                self.graph.hover = None;
                self.files.hover = None;
                self.pane.hover_link = None;
            }
            return;
        }
        let click = m.press && !m.motion && m.button == 0 && m.wheel == 0;
        if m.press && !m.motion && (m.button == 8 || m.button == 9) {
            // mouse back / forward buttons
            return self.go(if m.button == 8 { -1 } else { 1 });
        }
        if let Some(divider) = self.dragging {
            if m.motion && divider == Region::Cols {
                self.split = (col as f64 + 0.5) / self.cols.max(1) as f64;
            } else if m.motion {
                self.vsplit = (row as f64 + 0.5) / self.rows.max(1) as f64;
            } else if !m.press {
                self.dragging = None;
            }
            return self.layout(self.cols, self.rows);
        }
        let mut region = if self.graph.drag.is_some() { Region::Graph } else { self.region(col, row) };
        if self.pane.dragging {
            region = Region::Editor;
        }
        if region != Region::Graph {
            self.graph.hover = None;
        }
        if region != Region::Files {
            self.files.hover = None;
        }
        if region != Region::Editor {
            self.pane.hover_link = None;
        }

        match region {
            Region::Cols | Region::Rows => {
                if click {
                    self.dragging = Some(region);
                }
            }
            Region::Graph => {
                let (_, clicked) = self.graph.on_mouse(Mouse { x: gx, y: gy, ..m });
                if let Some(clicked) = clicked {
                    if is_unresolved(&clicked) {
                        let name = self.graph.names[self.graph.index[&clicked]].clone();
                        self.follow(Some(name));
                    } else {
                        self.open(&clicked, true);
                    }
                    self.set_focus(Focus::Editor);
                }
            }
            Region::Files => {
                if let Some(nid) = self.files.on_mouse(&self.vault, m, row - self.graph_rows) {
                    self.open(&nid, true);
                    self.set_focus(Focus::Editor);
                }
            }
            Region::Editor => {
                if click && self.focus != Focus::Editor {
                    self.set_focus(Focus::Editor);
                }
                match self.pane.on_mouse(&self.vault, m, col - self.pane.x0, row) {
                    Some(Action::Back) => self.go(-1),
                    Some(Action::Forward) => self.go(1),
                    Some(Action::Follow) => {
                        let target = self.pane.link_under_cursor();
                        self.follow(target);
                    }
                    Some(Action::Choose(Choice::Open(nid))) => self.open(&nid, true),
                    Some(Action::Choose(Choice::Create(name))) => self.create(&name),
                    None => {}
                }
            }
        }
    }

    pub fn pointer_shape(&self, col: i32, row: i32) -> &'static str {
        match self.dragging.unwrap_or_else(|| self.region(col, row)) {
            Region::Cols => "ew-resize",
            Region::Rows => "ns-resize",
            Region::Graph => {
                if self.graph.hover.is_some() && self.graph.drag.is_none() {
                    "pointer"
                } else {
                    "default"
                }
            }
            Region::Files => {
                let i = self.files.top as i32 + row - self.graph_rows - 1;
                if i >= 0 && (i as usize) < self.files.rows.len() { "pointer" } else { "default" }
            }
            Region::Editor => {
                let p = &self.pane;
                if p.hover_link.is_some() || (row == 0 && matches!(col - p.x0, 2 | 3)) {
                    "pointer"
                } else if (2..self.rows - 1).contains(&row) && p.switcher.is_none() {
                    "text"
                } else {
                    "default"
                }
            }
        }
    }

    // --- per-frame -----------------------------------------------------------------------
    /// Timers: live link sync, autosave, disk rescans.
    pub fn tick(&mut self) {
        self.now = clock::now();
        let now = self.now;
        self.collect_exports();
        self.pane.recording = self.recorder.as_ref().map(Recorder::elapsed);
        if Some(self.pane.doc.version) != self.seen_version {
            self.seen_version = Some(self.pane.doc.version);
            self.sync_due = Some(now + LINK_SYNC_DELAY);
            self.save_due = Some(now + self.config.autosave);
        }
        if self.sync_due.is_some_and(|t| now >= t) {
            self.sync_links();
        }
        if self.save_due.is_some_and(|t| now >= t) {
            self.save();
        }
        if now >= self.scan_due {
            self.rescan();
        }
        let peek = self.peek_key();
        self.graph.set_peek(peek);
    }

    /// Seconds until the next timer is due.
    pub fn next_timer(&self) -> f64 {
        let mut due: Vec<f64> = [self.sync_due, self.save_due, Some(self.scan_due)].into_iter().flatten().collect();
        if !self.pane.message.is_empty() {
            due.push(self.pane.message_t + 4.05);
        }
        if self.encoding > 0 || self.recorder.is_some() {
            due.push(self.now + 0.25); // REC timer, encoder results
        }
        let next = due.into_iter().filter(|&t| t > self.now).fold(f64::INFINITY, f64::min);
        let next = if next.is_finite() { next } else { self.now + RESCAN_EVERY };
        next - clock::now()
    }

    pub fn draw_text(&mut self) -> (Vec<Surface>, Option<(i32, i32)>) {
        let t = self.theme.clone();
        let blank = Style::new(t.foreground, t.base());
        let mut divider = Surface::new(self.graph_cols, 0, 1, self.rows, blank);
        let line = Style::new(if self.dragging == Some(Region::Cols) { t.accent } else { t.divider }, t.base());
        for y in 0..self.rows {
            divider.put(0, y, if y == self.graph_rows { "┤" } else { "│" }, line, None);
        }
        let mut files = Surface::new(0, self.graph_rows, self.graph_cols, self.rows - self.graph_rows, blank);
        self.files.draw(&mut files, &self.vault, &t, self.dragging == Some(Region::Rows));
        let mut pane = Surface::new(self.pane.x0, 0, self.pane.w, self.rows, blank);
        let cur = self.pane.draw(&mut pane, &self.vault).map(|(x, y)| (x + self.pane.x0, y));
        (vec![divider, files, pane], cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_app(dir: &Path, files: &[(&str, &str)]) -> App {
        for (name, text) in files {
            let p = dir.join(format!("{name}.md"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let mut app = App::new(Vault::new(dir), Some("Home"), None, Config::default());
        app.layout(140, 40);
        app
    }

    fn key(app: &mut App, k: &str) {
        app.on_key(&Event::Key(k.into()));
    }

    fn keys(app: &mut App, ks: &[&str]) {
        for k in ks {
            key(app, k);
        }
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            key(app, &c.to_string());
        }
    }

    /// Run the debounced link sync and autosave now.
    fn flush(app: &mut App) {
        app.tick();
        (app.sync_due, app.save_due) = (Some(0.0), Some(0.0));
        app.tick();
    }

    fn mouse(button: u8, press: bool, motion: bool) -> Mouse {
        Mouse::new(0, 0, button, press, motion, 0)
    }

    #[test]
    fn typing_a_link_with_autocomplete_updates_graph_and_disk() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "# Home\n"), ("Movies/Crimson Garden", "")]);
        key(&mut app, "ctrl+end");
        typed(&mut app, "See [[crim");
        assert_eq!(app.pane.completion.as_ref().unwrap().items[0], "Movies/Crimson Garden");
        flush(&mut app);
        assert!(app.graph.edges.is_empty()); // the link being typed is not in the graph yet
        key(&mut app, "enter");
        assert_eq!(app.pane.doc.lines.last().unwrap(), "See [[Crimson Garden]]");
        flush(&mut app);
        assert!(app.graph.edges.contains_key(&("Home".to_string(), "Movies/Crimson Garden".to_string())));
        assert!(std::fs::read_to_string(d.path().join("Home.md")).unwrap().ends_with("See [[Crimson Garden]]"));
    }

    #[test]
    fn following_an_unresolved_link_creates_the_note_and_morphs_the_node() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.pane.doc.insert("[[Fresh idea]]");
        flush(&mut app);
        let ghost = "?fresh idea";
        let i = app.graph.index[ghost];
        app.pane.doc.move_to((0, 4), false);
        key(&mut app, "ctrl+enter");
        assert_eq!(app.pane.note.as_deref(), Some("Fresh idea"));
        assert!(d.path().join("Fresh idea.md").exists());
        assert!(app.graph.index["Fresh idea"] == i && !app.graph.index.contains_key(ghost));
        key(&mut app, "ctrl+alt+left");
        assert_eq!(app.pane.note.as_deref(), Some("Home"));
        key(&mut app, "ctrl+alt+right");
        assert_eq!(app.pane.note.as_deref(), Some("Fresh idea"));
    }

    #[test]
    fn switcher_opens_and_creates() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", ""), ("Books/Dune", "")]);
        key(&mut app, "ctrl+p");
        typed(&mut app, "dune");
        key(&mut app, "enter");
        assert_eq!(app.pane.note.as_deref(), Some("Books/Dune"));
        key(&mut app, "ctrl+p");
        typed(&mut app, "Brand new");
        keys(&mut app, &["up", "enter"]); // "Create" is the last row
        assert_eq!(app.pane.note.as_deref(), Some("Brand new"));
        assert!(d.path().join("Brand new.md").exists());
    }

    #[test]
    fn external_edit_reloads_clean_buffer_and_keeps_dirty_one() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "one")]);
        std::fs::write(d.path().join("Home.md"), "two [[x]]").unwrap();
        app.rescan();
        assert_eq!(app.pane.doc.text(), "two [[x]]");
        assert!(app.graph.index.contains_key("?x"));
        app.pane.doc.insert("mine ");
        let f = std::fs::File::options().write(true).open(d.path().join("Home.md")).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1)).unwrap();
        app.rescan();
        assert!(app.pane.doc.text().starts_with("mine "));
    }

    #[test]
    fn text_pane_draws_without_errors_at_odd_sizes() {
        let d = tempfile::tempdir().unwrap();
        let text = format!("# Home\n\n{}", "日本語 wide text and [[links]] ".repeat(20));
        let mut app = make_app(d.path(), &[("Home", &text)]);
        for (cols, rows) in [(140, 40), (50, 10), (48, 5), (300, 80), (20, 3), (1, 1)] {
            app.layout(cols, rows);
            key(&mut app, "ctrl+p");
            app.draw_text();
            key(&mut app, "esc");
            key(&mut app, "f1");
            app.draw_text();
            key(&mut app, "esc");
            key(&mut app, "ctrl+end");
            typed(&mut app, "[[");
            app.draw_text();
        }
    }

    #[test]
    fn autocomplete_never_silently_links_a_different_note() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", ""), ("Genres/Domestic suspense", ""), ("Books/Dune Messiah", "")]);
        typed(&mut app, "[[Dune");
        key(&mut app, "enter");
        assert_eq!(app.pane.doc.lines.last().unwrap(), "[[Dune Messiah]]"); // real substring match: taken
        key(&mut app, "enter");
        typed(&mut app, "[[Hyperion");
        key(&mut app, "enter");
        assert_eq!(app.pane.doc.lines.last().unwrap(), "[[Hyperion]]"); // no real match: "+ new note"
    }

    #[test]
    fn opening_a_longer_note_after_a_short_one() {
        // Regression: the per-line highlight cache was keyed only by document version, which
        // restarts at 0 for every opened note, so the second note was drawn with the first's cache.
        let d = tempfile::tempdir().unwrap();
        let long: Vec<String> = (0..50).map(|i| format!("line {i}")).collect();
        let mut app = make_app(d.path(), &[("Home", "short"), ("Long", &long.join("\n"))]);
        app.draw_text();
        app.open("Long", true);
        app.draw_text();
    }

    #[test]
    fn usability_details() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "[[Other]]")]);
        keys(&mut app, &["f1", "a"]); // closes help without typing
        assert!(!app.pane.help && !app.pane.doc.text().contains('a'));
        key(&mut app, "ctrl+c");
        assert!(app.pane.message.contains("ctrl+q"));
        keys(&mut app, &["ctrl+n", "H", "o", "m", "e", "enter"]); // create is the default even if names are close
        assert_eq!(app.pane.note.as_deref(), Some("Home")); // exact name exists: opening it, not a duplicate
        keys(&mut app, &["ctrl+n", "H", "o", "m", "enter"]);
        assert_eq!(app.pane.note.as_deref(), Some("Hom"));
        app.on_mouse(mouse(8, true, false), 90, 5, 0, 0);
        assert_eq!(app.pane.note.as_deref(), Some("Home"));
        key(&mut app, "ctrl+shift+-");
        assert_eq!(app.pane.note.as_deref(), Some("Hom"));
    }

    #[test]
    fn app_routes_files_clicks_and_keys() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", ""), ("Notes/Idea", "")]);
        app.layout(120, 40);
        app.draw_text();
        let i = app.files.rows.iter().position(|r| r.key == "Notes").unwrap() as i32;
        let row = app.graph_rows + 1 + i - app.files.top as i32;
        app.on_mouse(mouse(0, true, false), 3, row, 0, 0);
        app.on_mouse(mouse(0, false, false), 3, row, 0, 0);
        assert!(app.files.expanded.contains("Notes"));
        app.on_mouse(mouse(3, true, true), 5, row + 1, 0, 0);
        assert_eq!(app.files.hover.as_deref(), Some("Notes/Idea"));
        assert_eq!(app.peek_key().as_deref(), Some("Notes/Idea"));
        key(&mut app, "ctrl+e");
        assert!(app.focus == Focus::Files && !app.pane.focused);
        app.files.sel = app.files.rows.iter().position(|r| r.key == "Notes/Idea").unwrap();
        key(&mut app, "enter");
        assert_eq!(app.pane.note.as_deref(), Some("Notes/Idea"));
        assert_eq!(app.focus, Focus::Editor);
    }

    #[test]
    fn leaving_the_window_clears_every_hover() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "[[Other]]"), ("Notes/Idea", "")]);
        app.layout(120, 40);
        app.draw_text();
        app.graph.hover = Some(0);
        app.files.hover = Some("Notes/Idea".into());
        app.pane.hover_link = Some("Other".into());
        app.on_mouse(Mouse { leave: true, ..mouse(3, true, true) }, 10, 10, 50, 50);
        assert!(app.graph.hover.is_none() && app.files.hover.is_none() && app.pane.hover_link.is_none());
        assert_eq!(app.pane.note.as_deref(), Some("Home")); // and nothing was clicked or dragged
    }

    #[test]
    fn dividers_resize_both_ways() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.layout(120, 40);
        let (gc, gr) = (app.graph_cols, app.graph_rows);
        app.on_mouse(mouse(0, true, false), gc, 5, 0, 0);
        app.on_mouse(mouse(0, true, true), 30, 5, 0, 0);
        app.on_mouse(mouse(0, false, false), 30, 5, 0, 0);
        assert_eq!(app.graph_cols, 30);
        app.on_mouse(mouse(0, true, false), 3, gr, 0, 0);
        app.on_mouse(mouse(0, true, true), 3, 10, 0, 0);
        app.on_mouse(mouse(0, false, false), 3, 10, 0, 0);
        assert_eq!(app.graph_rows, 10);
        app.layout(60, 8); // tiny terminal still leaves room for both
        assert!(app.graph_rows >= 1 && app.rows - app.graph_rows >= 4);
    }

    #[test]
    fn app_picture_and_gif_export() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("v")).unwrap();
        std::fs::write(d.path().join("v/Home.md"), "[[Other]]").unwrap();
        let out = d.path().join("out");
        let mut app = App::new(Vault::new(&d.path().join("v")), Some("Home"), Some(&out), Config::default());
        app.layout(120, 40);
        app.graph.resize(300, 200, 1.0);
        key(&mut app, "f5");
        let pngs: Vec<_> = std::fs::read_dir(&out).unwrap().flatten().collect();
        assert_eq!(pngs.len(), 1);
        let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(pngs[0].path()).unwrap()));
        let info = dec.read_info().unwrap();
        assert_eq!((info.info().width, info.info().height), (300, 200));
        key(&mut app, "f6");
        assert!(app.recorder.is_some());
        for _ in 0..5 {
            app.graph.update(1.0 / 30.0);
            app.graph_frame(&mut KittyCanvas::new(crate::kitty::Transport::Direct));
            std::thread::sleep(std::time::Duration::from_millis(35));
        }
        keys(&mut app, &["ctrl+g", "g"]); // same toggle from graph focus
        let deadline = clock::now() + 10.0;
        while app.encoding > 0 && clock::now() < deadline {
            app.tick();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let gif = std::fs::read_dir(&out).unwrap().flatten().find(|e| e.path().extension().unwrap() == "gif").unwrap();
        assert!(app.pane.message.starts_with(&format!("Saved {}", gif.file_name().to_string_lossy())));
    }

    #[test]
    fn app_uses_editor_graph_and_export_settings() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.md"), "x ".repeat(300)).unwrap();
        let out = d.path().join("out");
        let cfg = Config {
            max_width: 40,
            autosave: 0.2,
            labels: false,
            color_folders: false,
            export_dir: Some(out.clone()),
            gif_fps: 10,
            gif_max_width: 100,
            gif_max_seconds: 5.0,
            ..Config::default()
        };
        let mut app = App::new(Vault::new(d.path()), Some("a"), None, cfg);
        app.layout(200, 40);
        assert_eq!((app.pane.text_w(), &app.export_dir), (40, &out));
        assert!(!app.graph.show_labels && !app.graph.color_groups);
        key(&mut app, "x");
        app.tick();
        assert!((app.save_due.unwrap() - app.now - 0.2).abs() < 1e-9);
        app.toggle_recording();
        let rec = app.recorder.as_mut().unwrap();
        assert_eq!((rec.fps, rec.max_width, rec.max_seconds), (10, 100, 5.0));
        rec.add(crate::export::Image { w: 300, h: 50, rgb: vec![255; 300 * 50 * 3] }, clock::now());
        assert_eq!(rec.frames[0].w, 100);
    }
}
