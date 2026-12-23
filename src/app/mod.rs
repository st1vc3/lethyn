//! The app: graph (Kitty graphics) over a file browser on the left, Markdown editor on the right.
//!
//! Typing a [[link]] in the editor updates the vault's link graph live, and the graph view
//! animates the change. Clicking a node opens the note; the open note and the link under the
//! cursor are highlighted in the graph.
//!
//! This file holds the state, the notes and the timers; input.rs the keys and mouse,
//! notes_ops.rs creating, renaming and trashing notes and folders.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use indexmap::IndexMap;

use crate::clock;
use crate::config::{Config, ViewMode, tilde};
use crate::export::{Recorder, export_dir, flatten, save_png, stamp_path};
use crate::files::FileTree;
use crate::graph::GraphView;
use crate::graph::is_unresolved;
use crate::kitty::KittyCanvas;
use crate::markdown::{find_footnote, footnote_at, heading_link_at};
use crate::pane::{EditorPane, PromptKind};
use crate::screen::{Style, Surface};
use crate::theme::Theme;
use crate::vault::{Edges, Encoding, UNRESOLVED, Vault, note_name, unencodable};

mod input;
mod notes_ops;
#[cfg(test)]
mod stress;

use input::REPEAT_GAP;
pub use input::{HOLD, Region, Sheet};

/// s after the last keystroke before links are re-read
pub const LINK_SYNC_DELAY: f64 = 0.25;
pub const RESCAN_EVERY: f64 = 2.0;
/// After a failed save, try again this much later (the edits stay in the editor meanwhile).
const SAVE_RETRY: f64 = 2.0;
/// A recording goes on this long after the layout settles, so its last easing is in the GIF.
const SETTLE_TAIL: f64 = 0.6;

/// The graph growing again, like Obsidian's time-lapse: notes appear oldest first, each linking
/// up as the notes it links to are there, while the layout keeps arranging itself.
struct Timelapse {
    t0: f64,
    /// seconds until every note is in
    duration: f64,
    /// real notes, in the order they appear
    order: Vec<String>,
    shown: usize,
}
const MIN_GRAPH_COLS: i32 = 16;
const MIN_EDITOR_COLS: i32 = 30;
const MIN_GRAPH_ROWS: i32 = 4;
const MIN_FILES_ROWS: i32 = 4;
/// Narrower than this, the editor has the window and the graph and files are a drawer over it.
const NARROW_COLS: i32 = MIN_GRAPH_COLS + 1 + MIN_EDITOR_COLS;
/// Side by side keeps the graph and files from this many columns on.
const SPLIT_WIDE_COLS: i32 = 180;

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
    /// the same side by side, where two text columns need the room
    side_split: f64,
    /// graph's share of the left column's height
    vsplit: f64,
    pub cols: i32,
    pub rows: i32,
    pub graph_cols: i32,
    pub graph_rows: i32,
    /// where the left column (graph above files) is, and whether it shows: in a narrow window it
    /// is a drawer over the editor (or, side by side, over the rendered side) while the graph or
    /// files have focus
    pub left_x: i32,
    pub left_on: bool,
    /// the left column's height (a narrow window's drawer leaves the status bar)
    pub left_h: i32,
    /// the left column opens over the editor rather than beside it
    pub drawer: bool,
    /// a divider being dragged
    pub dragging: Option<Region>,
    pub pointer: &'static str,
    pub clipboard_out: Vec<u8>,
    pub now: f64,
    /// while recording: when the layout settled, if it has
    rec_settled: Option<f64>,
    timelapse: Option<Timelapse>,
    pub sync_due: Option<f64>,
    pub save_due: Option<f64>,
    pub scan_due: f64,
    seen_version: Option<u64>,
    pub sheet: Sheet,
    /// the terminal reports key release (Esc can be held); otherwise repeats are watched
    pub key_events: bool,
    /// when Esc went down, while it is held and not yet acted on
    esc_down: Option<f64>,
    /// without release events: the last Esc and how many came in a quick run
    last_esc: f64,
    esc_run: u32,
    /// vim's ctrl+w was pressed outside the editor; the next key picks a pane
    pane_prefix: bool,
    /// keys a vim macro (`@a`) has yet to play, as if typed
    macro_keys: VecDeque<String>,
    /// draws the cheatsheet (fonts and glyphs cached between showings)
    sheet_renderer: crate::render::Renderer,
}

impl App {
    pub fn new(mut vault: Vault, start: Option<&str>, export_to: Option<&Path>, cfg: Config) -> App {
        let theme = Arc::new(cfg.theme.clone());
        let sheet_renderer = crate::render::Renderer::new(theme.clone());
        let now = clock::now();
        let mut graph = GraphView::new(1, 1, 1.0, theme.clone());
        (graph.show_labels, graph.color_groups, graph.dot_size) = (cfg.labels, cfg.color_folders, cfg.dot_size);
        if vault.notes.is_empty() {
            let _ = vault.save("Welcome", "# Welcome\n\nStart writing. Type [[ to link to another note.\n");
        }
        let (exported_tx, exported_rx) = channel();
        let mut app = App {
            export_dir: export_dir(export_to.or(cfg.export_dir.as_deref())),
            pane: EditorPane::new(theme.clone(), cfg.max_width, cfg.vim, cfg.view),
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
            side_split: 0.28,
            vsplit: 0.55,
            cols: 0,
            rows: 0,
            graph_cols: 0,
            graph_rows: 0,
            left_x: 0,
            left_on: true,
            left_h: 0,
            drawer: false,
            dragging: None,
            pointer: "",
            clipboard_out: vec![],
            now,
            rec_settled: None,
            timelapse: None,
            sync_due: None,
            save_due: None,
            scan_due: now + RESCAN_EVERY,
            seen_version: None,
            sheet: Sheet::Closed,
            key_events: false,
            esc_down: None,
            last_esc: -1.0,
            esc_run: 0,
            pane_prefix: false,
            macro_keys: VecDeque::new(),
            sheet_renderer,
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
                if best.is_none_or(|(_, m)| n.stamp.mtime > m) {
                    best = Some((id, n.stamp.mtime));
                }
            }
            best.map(|(id, _)| id.clone())
        });
        if let Some(start) = start {
            app.open(&start, true);
        }
        if app.opened_as().is_none() {
            app.pane.flash(if app.pane.vim.is_some() {
                "hold Esc for all keys · cmd+p opens notes · ctrl+t searches them · i to type"
            } else {
                "hold Esc for all keys · ctrl+p opens notes · ctrl+t searches them · [[ links them"
            });
        } // else that notice says more
        app
    }

    // --- layout --------------------------------------------------------------------------
    pub fn layout(&mut self, cols: i32, rows: i32) {
        (self.cols, self.rows) = (cols, rows);
        let split = self.pane.view == ViewMode::Split;
        let narrow = cols < NARROW_COLS;
        // A narrow window keeps its status bar below the drawer: it says which pane has the keys.
        self.left_h = if narrow { (rows - 1).max(1) } else { rows };
        let r = (self.left_h as f64 * self.vsplit).round_ties_even() as i32;
        self.graph_rows = r.max(MIN_GRAPH_ROWS).min(self.left_h - MIN_FILES_ROWS).max(1);
        if narrow || (split && cols < SPLIT_WIDE_COLS) {
            // The graph and files open as a drawer while one of them has the keys: over the whole
            // window when it is narrow, over the rendered side when raw and rendered share it.
            let raw = ((cols - 1) / 2).max(1);
            let right = (raw + 1, (cols - raw - 1).max(1));
            // A box (the switcher, a search, a question) wants the editor in view, and room: when
            // the raw side is too narrow for it, the editor has the window while it is open.
            let boxed = self.pane.popup_open() && (narrow || raw < MIN_EDITOR_COLS);
            let drawer = matches!(self.focus, Focus::Graph | Focus::Files) && !boxed;
            (self.left_x, self.graph_cols) = if narrow { (0, cols) } else { right };
            (self.left_on, self.drawer) = (drawer, true);
            if !split || boxed || (narrow && drawer) {
                self.pane.resize(0, cols, rows);
                self.pane.preview = None;
            } else {
                self.pane.resize(0, raw, rows);
                self.pane.preview = (!drawer).then_some(right);
            }
            return;
        }
        let share = if split { self.side_split } else { self.split };
        let g = (cols as f64 * share).round_ties_even() as i32; // half to even
        let g = g.min(cols - 1 - MIN_EDITOR_COLS).max(MIN_GRAPH_COLS);
        self.graph_cols = g.min(cols - 2).max(1);
        (self.left_x, self.left_on, self.drawer) = (0, true, false);
        let (x, w) = (self.graph_cols + 1, cols - self.graph_cols - 1);
        if split {
            let raw = (w - 1) / 2;
            self.pane.resize(x, raw, rows);
            self.pane.preview = Some((x + raw + 1, w - raw - 1));
        } else {
            self.pane.resize(x, w, rows);
            self.pane.preview = None;
        }
    }

    /// Lay the window out again for what changed in it (the pane with the keys, a box opened).
    pub fn relayout(&mut self) {
        if self.cols > 0 {
            self.layout(self.cols, self.rows);
        }
    }

    // --- notes ---------------------------------------------------------------------------
    /// The vault's notes or links changed: update the graph (animated) and the file tree.
    pub fn resync(&mut self, origin: Option<&str>) {
        if self.timelapse.is_none() {
            let (nodes, edges) = self.vault.graph();
            self.graph.sync(&nodes, &edges, origin);
        } // else the time-lapse shows the vault as it is, note by note
        self.files.refresh(&self.vault);
        self.pane.forget_missing(&self.vault);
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
        if let Some(msg) = self.opened_as() {
            self.pane.flash(&msg);
        }
    }

    /// "Opened as ..." when the open note's file is not UTF-8 (it is saved back the same way),
    /// and how to make it UTF-8.
    fn opened_as(&self) -> Option<String> {
        let encoding = self.vault.notes.get(self.pane.note.as_deref()?)?.format.encoding;
        (encoding != Encoding::Utf8).then(|| format!("Opened as {} · F4 saves it as UTF-8", encoding.name()))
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

    /// Follow the link under the cursor. A link to a heading jumps to it, in this note or in the
    /// one it names (opened, or created, first).
    pub fn follow_at_cursor(&mut self) {
        let (r, c) = self.pane.doc.cur;
        // a footnote: from where it is referred to, to where it is written out, and back
        if let Some((id, def)) = footnote_at(&self.pane.doc.lines[r], c) {
            match find_footnote(&self.pane.doc.lines, &id, !def) {
                Some(p) => self.pane.go_to(p),
                None if def => self.pane.flash(&format!("Nothing refers to footnote {id}")),
                None => self.pane.flash(&format!("Footnote {id} is not written out")),
            }
            return;
        }
        if let Some((note, heading)) = heading_link_at(&self.pane.doc.lines[r], c) {
            if !note.is_empty() {
                self.follow(Some(note));
            }
            if !self.pane.jump_to_heading(&heading) {
                self.pane.flash(&format!("No heading “{heading}”"));
            }
            return;
        }
        let target = self.pane.link_under_cursor();
        self.follow(target);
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

    /// Save the open note if it has edits (autosave, and before anything that works on the files).
    /// When it can't be, the edits stay in the editor, the status bar says why, and it is tried
    /// again a little later.
    pub fn save(&mut self) {
        if let Err(e) = self.try_save() {
            self.save_failed(&e);
        }
    }

    /// Say why the note could not be saved: first what matters, and what to do about it.
    fn save_failed(&mut self, e: &std::io::Error) {
        let msg = match unencodable(e) {
            // the way out before the line it is on: what comes last goes first in a narrow window
            Some(why) => format!(
                "{} has no {} · F4 saves it as UTF-8 · line {} · your edits are kept",
                why.encoding.name(),
                why.shown,
                why.line
            ),
            None => format!("Could not save: {} · your edits are kept, retrying", strerror(e)),
        };
        self.pane.flash(&msg);
    }

    /// Save because the user asked to (ctrl+s, :w). A note its encoding can't hold any more asks
    /// to be saved as UTF-8 instead.
    pub fn save_now(&mut self) {
        match self.try_save() {
            Ok(()) => self.pane.flash("Saved"),
            Err(e) => match unencodable(&e) {
                Some(why) => {
                    let why = why.to_string();
                    self.ask_utf8(&why);
                }
                None => self.save_failed(&e),
            },
        }
    }

    fn try_save(&mut self) -> std::io::Result<()> {
        let Some(note) = self.pane.note.clone() else { return Ok(()) };
        if !self.pane.dirty() {
            return Ok(());
        }
        let text = self.pane.doc.text();
        let saved = self.vault.save(&note, &text);
        self.report_conflicts();
        if let Err(e) = saved {
            self.save_due = Some(self.now + SAVE_RETRY);
            return Err(e);
        }
        self.pane.saved_text = text;
        self.save_due = None;
        self.sync_links();
        Ok(())
    }

    /// Ask whether to save the open note as UTF-8 (F4, or a save its encoding refused: `why`),
    /// saying what its encoding lacks, if anything.
    pub fn ask_utf8(&mut self, why: &str) {
        let Some(note) = self.pane.note.clone() else { return };
        let encoding = self.vault.notes.get(&note).map_or(Encoding::Utf8, |n| n.format.encoding);
        if encoding == Encoding::Utf8 {
            return self.pane.flash(&format!("“{}” is UTF-8 already", note_name(&note)));
        }
        let title = format!("Save “{}” as UTF-8?", note_name(&note));
        let why = if !why.is_empty() {
            why.to_string()
        } else {
            match self.vault.notes[&note].format.encode(&self.pane.doc.text()) {
                Err(e) if unencodable(&e).is_some() => strerror(&e),
                _ => format!("It is {} now", encoding.name()),
            }
        };
        let kind = PromptKind::Utf8 { key: note, why };
        self.pane.open_prompt(kind, &title, "");
    }

    /// Save the open note as UTF-8 (with its edits), whatever encoding its file was in.
    pub fn save_as_utf8(&mut self) -> std::io::Result<String> {
        let note = self.pane.note.clone().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        let text = self.pane.doc.text();
        let saved = self.vault.save_as_utf8(&note, &text);
        self.report_conflicts();
        saved?;
        self.pane.saved_text = text;
        self.save_due = None;
        self.sync_links();
        Ok(format!("Saved “{}” as UTF-8", note_name(&note)))
    }

    /// Tell the user about copies kept of notes that changed on disk under their edits.
    fn report_conflicts(&mut self) {
        let Some(copy) = self.vault.conflicts.pop() else { return };
        self.vault.conflicts.clear();
        self.vault.scan();
        self.resync(self.pane.note.clone().as_deref());
        self.pane.flash(&format!("Changed on disk: that version is “{}”", note_name(&copy)));
    }

    /// The last chance before exiting: save, and if that fails, put the text where the user can
    /// find it. Returns what to tell them, if anything.
    pub fn save_or_rescue(&mut self) -> Option<String> {
        self.save();
        let note = self.pane.note.clone().filter(|_| self.pane.dirty())?;
        let text = self.pane.doc.text();
        let why = match self.vault.save(&note, &text) {
            Ok(()) => return None,
            Err(e) => strerror(&e),
        };
        let dir = crate::config::xdg_dir("XDG_STATE_HOME", ".local/state").join("unsaved");
        let file =
            format!("{} {}.md", note.replace('/', " - "), jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H%M%S"));
        let path = dir.join(file);
        let mut text = text;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &text)) {
            Ok(()) => Some(format!("could not save “{note}” ({why}). Your text is in {}", path.display())),
            Err(e) => Some(format!(
                "could not save “{note}” ({why}), nor keep a copy ({}). Your text:\n\n{text}",
                strerror(&e)
            )),
        }
    }

    /// Push the editor's text into the vault model and animate any link changes.
    pub fn sync_links(&mut self) {
        self.sync_due = None;
        let Some(note) = self.pane.note.clone() else { return };
        if self.vault.set_links(&note, &self.pane.text_for_links()) {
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
                self.pane.replace_text(&disk);
                self.seen_version = Some(self.pane.doc.version);
                self.pane.flash("Reloaded: changed on disk");
            } else if self.pane.dirty() {
                self.vault.set_links(note, &self.pane.text_for_links());
                match self.vault.keep_conflict(note) {
                    Ok(copy) => {
                        self.vault.conflicts.clear();
                        self.vault.scan();
                        self.pane.flash(&format!(
                            "Changed on disk: that version is “{}” · your edits stay",
                            note_name(&copy)
                        ));
                    }
                    Err(_) => self.pane.flash("Changed on disk; keeping your edits"),
                }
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
            if !self.left_on {
                self.pane.flash(if self.pane.vim.is_some() {
                    "The graph is folded away: cmd+g shows it, then F6 records it"
                } else {
                    "The graph is folded away: ctrl+g shows it, then F6 records it"
                });
                return;
            }
            let c = &self.config;
            self.recorder = Some(Recorder::new(clock::now(), c.gif_fps, c.gif_max_width as usize, c.gif_max_seconds));
            // The graph grows again, and the recording ends once it has settled.
            self.start_timelapse();
            self.rec_settled = None;
            self.pane.flash("Recording the graph growing… F6 stops now");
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

    /// Grow the graph again from nothing, note by note (F6, and a in the graph).
    pub fn start_timelapse(&mut self) {
        let order = self.vault.oldest_first();
        if order.is_empty() {
            return;
        }
        let duration = (order.len() as f64 * 0.05).clamp(3.0, 10.0);
        self.graph.restart();
        (self.graph.auto_fit, self.graph.calm) = (true, true);
        self.timelapse = Some(Timelapse { t0: clock::now(), duration, order, shown: 0 });
        self.step_timelapse(clock::now());
    }

    /// Show the notes the time-lapse is up to, and their links among each other.
    fn step_timelapse(&mut self, now: f64) {
        let Some(tl) = self.timelapse.as_mut() else { return };
        let (nodes, edges) = self.vault.graph();
        // notes made or deleted meanwhile join at the end, or drop out
        tl.order.retain(|k| nodes.contains_key(k));
        let missing: Vec<String> = self.vault.notes.keys().filter(|k| !tl.order.contains(k)).cloned().collect();
        tl.order.extend(missing);
        let n = tl.order.len();
        if n == 0 {
            // every note went meanwhile
            (self.timelapse, self.graph.calm) = (None, false);
            self.graph.sync(&nodes, &edges, None);
            return;
        }
        let due = (((now - tl.t0) / tl.duration * n as f64).ceil() as usize).clamp(1, n);
        if due <= tl.shown && tl.shown < n {
            return;
        }
        tl.shown = due;
        let done = tl.shown >= n;
        // in the time-lapse's order, each note with the unresolved links it is the first to make
        let mut sub_nodes: IndexMap<String, String> = IndexMap::new();
        for note in &tl.order[..tl.shown] {
            sub_nodes.insert(note.clone(), nodes[note].clone());
            let from = edges.range((note.clone(), String::new())..).take_while(|(s, _)| s == note);
            for (_, d) in from.filter(|(_, d)| is_unresolved(d)) {
                sub_nodes.entry(d.clone()).or_insert_with(|| nodes[d].clone());
            }
        }
        let sub_edges: Edges =
            edges.iter().filter(|(s, d)| sub_nodes.contains_key(s) && sub_nodes.contains_key(d)).cloned().collect();
        let newest = tl.order[tl.shown - 1].clone();
        self.graph.sync(&sub_nodes, &sub_edges, Some(&newest));
        if done {
            self.timelapse = None;
            self.graph.calm = false;
        }
    }

    /// The cheatsheet as an image the size of the window (`w` x `h` pixels).
    pub fn sheet_image(&mut self, w: u32, h: u32, dpr: f64) -> Vec<u8> {
        let vim = self.pane.vim.is_some();
        crate::cheatsheet::render(&mut self.sheet_renderer, &self.theme, w, h, dpr, vim, self.sheet == Sheet::Held)
    }

    /// Render the graph and return the escape sequences that show it (recording the frame).
    pub fn graph_frame(&mut self, canvas: &mut KittyCanvas) -> Vec<u8> {
        let (w, h) = (self.graph.w, self.graph.h);
        let rgba = self.graph.render();
        let out = canvas.frame(rgba, w, h, self.left_x as u16, 0, self.graph_cols as u16, self.graph_rows as u16);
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
                Ok(path) => {
                    if !self.pane.popup_open() {
                        self.pane.open_notice(PromptKind::Saved(path.clone()), "GIF saved", &short(&path));
                    } else {
                        self.pane.flash(&format!("Saved {}", short(&path)));
                    }
                }
                Err(e) => self.pane.flash(&format!("Could not save GIF: {e}")),
            }
        }
    }

    // --- per-frame -----------------------------------------------------------------------
    /// Timers: live link sync, autosave, disk rescans.
    pub fn tick(&mut self) {
        self.now = clock::now();
        let now = self.now;
        if let Some(t) = self.esc_down
            && now - t >= HOLD
            && self.sheet == Sheet::Closed
        {
            self.sheet = Sheet::Held;
        }
        if !self.key_events && self.sheet == Sheet::Held && now - self.last_esc > REPEAT_GAP * 2.0 {
            self.sheet = Sheet::Closed; // the Esc repeats stopped: it was let go
        }
        self.collect_exports();
        self.step_timelapse(now);
        if self.recorder.is_some() {
            if self.graph.sim.active() || self.timelapse.is_some() || !self.left_on {
                self.rec_settled = None;
            } else if now - *self.rec_settled.get_or_insert(now) >= SETTLE_TAIL {
                self.toggle_recording(); // the animation is over
            }
        }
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
        self.pane.grep_step(&self.vault); // a search in a big vault goes on a step a frame
        self.relayout(); // a notice may have opened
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
        if self.timelapse.is_some() {
            due.push(self.now + 1.0 / 60.0); // the next note
        }
        if let Some(t) = self.esc_down {
            due.push(t + HOLD);
        }
        if self.pane.grep.as_ref().is_some_and(|g| !g.search.done) {
            due.push(self.now + 0.001); // the search goes on
        }
        if !self.key_events && self.sheet == Sheet::Held {
            due.push(self.last_esc + REPEAT_GAP * 2.0 + 0.01);
        }
        let next = due.into_iter().filter(|&t| t > self.now).fold(f64::INFINITY, f64::min);
        let next = if next.is_finite() { next } else { self.now + RESCAN_EVERY };
        next - clock::now()
    }

    pub fn draw_text(&mut self) -> (Vec<Surface>, Option<(i32, i32)>) {
        let t = self.theme.clone();
        let blank = Style::new(t.foreground, t.base());
        let line = Style::new(t.divider, t.base());
        let mut out = vec![];
        if self.left_on && !self.drawer {
            let mut divider = Surface::new(self.graph_cols, 0, 1, self.rows, blank);
            let line = if self.dragging == Some(Region::Cols) { line.fg(t.accent) } else { line };
            for y in 0..self.rows {
                divider.put(0, y, if y == self.graph_rows { "┤" } else { "│" }, line, None);
            }
            out.push(divider);
        }
        if self.pane.view == ViewMode::Split && self.pane.x0 + self.pane.w < self.cols {
            // between raw and rendered, or the drawer over the rendered side
            let mut divider = Surface::new(self.pane.x0 + self.pane.w, 0, 1, self.rows, blank);
            let drawer = self.left_on && self.drawer;
            for y in 0..self.rows - 1 {
                divider.put(0, y, if drawer && y == self.graph_rows { "├" } else { "│" }, line, None);
            }
            // the status bar runs on under the rendered side
            divider.put(0, self.rows - 1, "│", line.bg(t.bg(t.status_bar)), None);
            out.push(divider);
        }
        if self.left_on {
            let h = self.left_h - self.graph_rows;
            let mut files = Surface::new(self.left_x, self.graph_rows, self.graph_cols, h, blank);
            self.files.draw(&mut files, &self.vault, &t, self.dragging == Some(Region::Rows));
            out.push(files);
        }
        if let Some((x, w)) = self.pane.preview {
            let mut preview = Surface::new(x, 0, w, self.rows, blank);
            self.pane.draw_preview(&mut preview, &self.vault);
            out.push(preview);
        }
        let mut pane = Surface::new(self.pane.x0, 0, self.pane.w, self.rows, blank);
        let mut cur = self.pane.draw(&mut pane, &self.vault).map(|(x, y)| (x + self.pane.x0, y));
        if self.left_on && self.drawer && self.left_x == self.pane.x0 {
            // the drawer is over the editor: its status bar shows below
            out.push(pane.rows_from(self.left_h));
            cur = cur.filter(|&(_, y)| y >= self.left_h);
        } else {
            out.push(pane);
        }
        (out, cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kitty::{Event, Mouse};

    /// The settings of a test of the plain editor (vim mode is the default).
    fn plain() -> Config {
        Config { vim: false, ..Config::default() }
    }

    fn make_app(dir: &Path, files: &[(&str, &str)]) -> App {
        for (name, text) in files {
            let p = dir.join(format!("{name}.md"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let mut app = App::new(Vault::new(dir), Some("Home"), None, plain());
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

    fn ev(app: &mut App, k: &str) -> bool {
        app.on_event(&Event::Key(k.into()))
    }

    fn release(app: &mut App, k: &str) {
        app.on_event(&Event::Release(k.into()));
    }

    #[test]
    fn holding_esc_shows_the_sheet_until_it_is_let_go() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.key_events = true;
        app.set_focus(Focus::Graph);
        ev(&mut app, "esc");
        app.tick();
        assert_eq!(app.sheet, Sheet::Closed); // not yet held long enough
        app.esc_down = Some(clock::now() - HOLD - 0.01);
        app.tick();
        assert_eq!(app.sheet, Sheet::Held);
        app.on_event(&Event::Repeat("esc".into())); // the key repeating changes nothing
        assert_eq!(app.sheet, Sheet::Held);
        release(&mut app, "esc");
        assert_eq!(app.sheet, Sheet::Closed);
        assert_eq!(app.focus, Focus::Graph); // a hold is not a tap: Esc did nothing else
        ev(&mut app, "esc");
        release(&mut app, "esc"); // a tap
        assert_eq!((app.sheet, app.focus), (Sheet::Closed, Focus::Editor));
    }

    #[test]
    fn a_key_while_esc_is_down_counts_esc_as_a_tap() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.key_events = true;
        app.set_focus(Focus::Files);
        ev(&mut app, "esc");
        ev(&mut app, "x"); // pressed before Esc came up
        release(&mut app, "esc");
        assert_eq!(app.focus, Focus::Editor);
        assert_eq!(app.pane.doc.text(), "x");
    }

    #[test]
    fn without_release_events_a_run_of_escs_is_a_hold() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.set_focus(Focus::Graph);
        ev(&mut app, "esc"); // the first one acts at once
        assert_eq!(app.focus, Focus::Editor);
        ev(&mut app, "esc");
        ev(&mut app, "esc"); // key repeat: held
        assert_eq!(app.sheet, Sheet::Held);
        app.tick();
        assert_eq!(app.sheet, Sheet::Held);
        app.last_esc -= 1.0; // the repeats stopped
        app.tick();
        assert_eq!(app.sheet, Sheet::Closed);
    }

    fn answer(app: &mut App, text: &str) {
        for c in text.chars() {
            ev(app, &c.to_string());
        }
        ev(app, "enter");
    }

    fn select(app: &mut App, folder: bool, key: &str) {
        app.files.sel = app.files.rows.iter().position(|r| r.folder == folder && r.key == key).unwrap();
    }

    #[test]
    fn new_folder_new_note_rename_and_trash_from_the_file_browser() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "See [[Idea]]"), ("Notes/Idea", "# Idea")]);
        ev(&mut app, "ctrl+e");
        select(&mut app, true, "Notes");
        ev(&mut app, "A");
        assert!(app.pane.prompt.as_ref().unwrap().title.contains("New folder in “Notes”"));
        answer(&mut app, "Drafts");
        assert!(d.path().join("Notes/Drafts").is_dir());
        assert!(app.files.rows.iter().any(|r| r.folder && r.key == "Notes/Drafts")); // shown while empty
        ev(&mut app, "a"); // the new folder is selected: the note goes in it
        answer(&mut app, "First");
        assert_eq!(app.pane.note.as_deref(), Some("Notes/Drafts/First"));
        assert_eq!(app.focus, Focus::Editor);

        ev(&mut app, "ctrl+e");
        select(&mut app, false, "Notes/Idea");
        ev(&mut app, "r");
        assert_eq!(app.pane.prompt.as_ref().unwrap().input, "Idea");
        ev(&mut app, "ctrl+u");
        answer(&mut app, "First"); // Notes/Drafts/First exists too, but Notes/First is free
        assert!(app.pane.prompt.is_none(), "{:?}", app.pane.prompt.as_ref().map(|p| &p.error));
        // Two notes are named First; the shorter path wins, as in Obsidian, so [[First]] is this one.
        assert_eq!(std::fs::read_to_string(d.path().join("Home.md")).unwrap(), "See [[First]]");
        assert!(app.pane.message.contains("links updated in 1 note"));

        select(&mut app, true, "Notes");
        ev(&mut app, "r");
        ev(&mut app, "ctrl+u");
        answer(&mut app, "Ideas");
        assert!(d.path().join("Ideas/First.md").exists() && d.path().join("Ideas/Drafts/First.md").exists());
        assert_eq!(app.vault.resolve("First").as_deref(), Some("Ideas/First")); // the link still finds it
        assert!(app.files.expanded.contains("Ideas"));

        select(&mut app, false, "Ideas/First");
        ev(&mut app, "d");
        ev(&mut app, "n"); // keep it
        assert!(app.pane.prompt.is_none() && d.path().join("Ideas/First.md").exists());
        ev(&mut app, "d");
        ev(&mut app, "y");
        assert!(d.path().join(".trash/First.md").exists());
        assert!(!app.vault.notes.contains_key("Ideas/First"));
    }

    #[test]
    fn a_name_that_is_taken_keeps_the_prompt_open_with_the_reason() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", ""), ("Other", "")]);
        ev(&mut app, "f2");
        ev(&mut app, "ctrl+u");
        answer(&mut app, "other");
        let p = app.pane.prompt.as_ref().expect("still open");
        assert!(p.error.contains("already exists"), "{}", p.error);
        ev(&mut app, "esc");
        assert!(app.pane.prompt.is_none());
        assert!(d.path().join("Home.md").exists());
    }

    #[test]
    fn f2_renames_the_open_note_and_its_node_stays() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "[[Other]]"), ("Other", "back to [[Home]]")]);
        let i = app.graph.index["Home"];
        ev(&mut app, "f2");
        ev(&mut app, "ctrl+u");
        answer(&mut app, "Start");
        assert_eq!(app.pane.note.as_deref(), Some("Start"));
        assert_eq!(app.vault.notes["Other"].text, "back to [[Start]]");
        assert_eq!(app.graph.index["Start"], i); // same node, no fade out and in
        assert!(app.graph.dying.is_empty());
    }

    #[test]
    fn vim_mode_commands_reach_the_app() {
        let d = tempfile::tempdir().unwrap();
        for (name, text) in [("Home", "see [[Other]]"), ("Other", "")] {
            std::fs::write(d.path().join(format!("{name}.md")), text).unwrap();
        }
        let cfg = Config { vim: true, ..Config::default() };
        let mut app = App::new(Vault::new(d.path()), Some("Home"), None, cfg);
        app.layout(140, 40);
        for k in ["A", "!", "esc", ":", "w", "enter"] {
            ev(&mut app, k);
        }
        assert_eq!(std::fs::read_to_string(d.path().join("Home.md")).unwrap(), "see [[Other]]!");
        for k in ["0", "f", "O", "g", "f"] {
            ev(&mut app, k);
        }
        assert_eq!(app.pane.note.as_deref(), Some("Other"));
        ev(&mut app, "ctrl+o");
        assert_eq!(app.pane.note.as_deref(), Some("Home"));
        for k in ["ctrl+w", "h"] {
            ev(&mut app, k);
        }
        assert_eq!(app.focus, Focus::Files);
        for k in ["ctrl+w", "k"] {
            ev(&mut app, k);
        }
        assert_eq!(app.focus, Focus::Graph);
        for k in ["ctrl+w", "l"] {
            ev(&mut app, k);
        }
        assert_eq!(app.focus, Focus::Editor);
        for k in [":", "e", " ", "N", "e", "w", "enter"] {
            ev(&mut app, k);
        }
        assert_eq!(app.pane.note.as_deref(), Some("New"));
        for k in [":", "q", "enter"] {
            assert_eq!(ev(&mut app, k), k != "enter");
        }
    }

    #[test]
    fn vim_macros_play_keys_the_way_typed_ones_go_and_marks_stay_with_their_note() {
        let d = tempfile::tempdir().unwrap();
        for (name, text) in [("Home", "one\ntwo\nthree"), ("Other", "a\nb\nc")] {
            std::fs::write(d.path().join(format!("{name}.md")), text).unwrap();
        }
        let cfg = Config { vim: true, ..Config::default() };
        let mut app = App::new(Vault::new(d.path()), Some("Home"), None, cfg);
        app.layout(140, 40);
        let keys = |app: &mut App, ks: &str| ks.split(' ').for_each(|k| _ = app.on_key(&Event::Key(k.into())));
        // typing in insert mode (Enter continues the line's indent) is in the macro too
        keys(&mut app, "g g q a A ! enter - esc j q @ a");
        assert_eq!(app.pane.doc.text(), "one!\n-\ntwo!\n-\nthree");
        keys(&mut app, "u"); // the macro undoes as one step
        assert_eq!(app.pane.doc.text(), "one!\n-\ntwo\nthree");
        // a macro that plays itself and never fails stops after MACRO_MAX keys
        keys(&mut app, "g g q b j k @ b q @ b");
        assert!(app.pane.message.starts_with("Macro stopped"), "{}", app.pane.message);
        // a jump to another note keeps each note's marks
        keys(&mut app, "G m a : e space O t h e r enter j m a");
        assert_eq!(app.pane.note.as_deref(), Some("Other"));
        keys(&mut app, "ctrl+o ' a");
        assert_eq!((app.pane.note.as_deref(), app.pane.doc.cur.0), (Some("Home"), 3));
        keys(&mut app, "ctrl+i g g ' a");
        assert_eq!((app.pane.note.as_deref(), app.pane.doc.cur.0), (Some("Other"), 1));
    }

    #[test]
    fn ctrl_f_finds_in_both_modes_and_in_macros() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Home.md"), "a foo\nb foo\nc foo").unwrap();
        let keys = |app: &mut App, ks: &str| ks.split(' ').for_each(|k| _ = app.on_key(&Event::Key(k.into())));
        let mut app = App::new(Vault::new(d.path()), Some("Home"), None, Config { vim: true, ..Config::default() });
        app.layout(140, 40);
        // from the graph too; ctrl+t is not taken
        keys(&mut app, "super+g ctrl+f f o o enter");
        assert_eq!((app.focus, app.pane.doc.cur), (Focus::Editor, (0, 2)));
        keys(&mut app, "n");
        assert_eq!(app.pane.doc.cur, (1, 2));
        keys(&mut app, "g g q a ctrl+f f o o enter x q @ a");
        assert_eq!(app.pane.doc.text(), "a oo\nb oo\nc foo");
        keys(&mut app, "q b ctrl+f f o o enter x q");
        assert_eq!(app.pane.doc.text(), "a oo\nb oo\nc oo");
        keys(&mut app, "g g @ b"); // nothing found: the macro stops there
        assert_eq!((app.pane.doc.text().as_str(), app.pane.message.as_str()), ("a oo\nb oo\nc oo", "Not found: foo"));
        keys(&mut app, ": 3 enter ctrl+t");
        assert_eq!((app.pane.doc.cur.0, app.pane.find.is_none()), (2, true));

        let mut app = App::new(Vault::new(d.path()), Some("Home"), None, plain());
        app.layout(140, 40);
        keys(&mut app, "ctrl+home ctrl+f o o enter");
        assert_eq!(app.pane.doc.cur, (0, 3));
        keys(&mut app, "ctrl+f enter"); // the last search again
        assert_eq!(app.pane.doc.cur, (1, 3));
        keys(&mut app, "ctrl+f o");
        assert!(app.pane.find.is_some());
        app.on_mouse(mouse(0, true, false), 130, 3, 0, 0); // a click closes the bar
        assert!(app.pane.find.is_none());
    }

    #[test]
    fn with_vim_the_app_keys_are_on_cmd_and_ctrl_is_vims() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Home.md"), "one\ntwo\nthree").unwrap();
        std::fs::write(d.path().join("Other.md"), "").unwrap();
        let cfg = Config { vim: true, ..Config::default() };
        let mut app = App::new(Vault::new(d.path()), Some("Home"), None, cfg);
        app.layout(140, 40);
        ev(&mut app, "G");
        ev(&mut app, "ctrl+p"); // vim: up a line, not the switcher
        assert!(app.pane.switcher.is_none());
        assert_eq!(app.pane.doc.cur.0, 1);
        ev(&mut app, "ctrl+g"); // vim's, not the graph
        assert_eq!(app.focus, Focus::Editor);
        ev(&mut app, "super+g");
        assert_eq!(app.focus, Focus::Graph);
        ev(&mut app, "super+e");
        assert_eq!(app.focus, Focus::Files);
        ev(&mut app, "super+e");
        assert_eq!(app.focus, Focus::Editor);
        ev(&mut app, "super+p");
        assert!(app.pane.switcher.is_some());
        for k in ["O", "t", "h", "enter"] {
            ev(&mut app, k);
        }
        assert_eq!(app.pane.note.as_deref(), Some("Other"));
        ev(&mut app, "ctrl+o"); // vim's jump back
        assert_eq!(app.pane.note.as_deref(), Some("Home"));
        ev(&mut app, "super+]");
        assert_eq!(app.pane.note.as_deref(), Some("Other"));
        ev(&mut app, "super+[");
        assert_eq!(app.pane.note.as_deref(), Some("Home"));
        for k in ["A", "!", "esc", "super+s"] {
            ev(&mut app, k);
        }
        assert_eq!(std::fs::read_to_string(d.path().join("Home.md")).unwrap(), "one!\ntwo\nthree"); // reopened: cursor on line 1
        ev(&mut app, "shift+super+n");
        assert!(app.pane.switcher.as_ref().is_some_and(|s| s.create_first));
    }

    #[test]
    fn without_vim_cmd_keys_do_nothing_and_ctrl_works() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        ev(&mut app, "super+g");
        assert_eq!(app.focus, Focus::Editor);
        assert!(app.pane.doc.text().is_empty()); // and typed nothing
        ev(&mut app, "ctrl+g");
        assert_eq!(app.focus, Focus::Graph);
    }

    #[test]
    fn a_failed_save_is_retried_later_not_every_frame() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            return eprintln!("skipped: root can write to a read-only folder");
        }
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "text")]);
        let mode = |m| std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o555);
        typed(&mut app, "x");
        app.save();
        assert!(app.pane.message.contains("Could not save") && app.pane.dirty());
        assert!(app.save_due.is_some_and(|t| t >= app.now + 1.0));
        key(&mut app, "ctrl+s"); // says why, not "Saved"
        assert!(app.pane.message.starts_with("Could not save"), "{}", app.pane.message);
        mode(0o755);
        assert_eq!(app.save_or_rescue(), None); // writable again: saved, nothing to rescue
        assert!(!app.pane.dirty());
    }

    #[test]
    fn a_note_changed_on_disk_while_the_link_popup_is_open() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "first line\nsecond line"), ("Other", "")]);
        key(&mut app, "ctrl+end");
        typed(&mut app, " [[Oth");
        assert!(app.pane.completion.is_some());
        flush(&mut app); // autosaved: the buffer is clean, the popup still open
        std::fs::write(d.path().join("Home.md"), "x").unwrap(); // shorter than where the popup started
        app.rescan();
        assert_eq!(app.pane.doc.text(), "x");
        assert!(app.pane.completion.is_none()); // the popup belonged to the old text
        flush(&mut app); // used to slice the new text at the old position
        typed(&mut app, "y");
    }

    #[test]
    fn usability_details() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "[[Other]]")]);
        app.on_event(&Event::Key("f1".into()));
        assert_eq!(app.sheet, Sheet::Open);
        app.on_event(&Event::Key("a".into())); // closes the sheet without typing
        assert!(app.sheet == Sheet::Closed && !app.pane.doc.text().contains('a'));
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
    fn side_by_side_layout() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.set_view(ViewMode::Split);
        app.layout(120, 40); // narrow: raw | rendered, the left column folded away
        assert_eq!((app.pane.x0, app.pane.w, app.pane.preview, app.left_on), (0, 59, Some((60, 60)), false));
        assert_eq!(app.region(80, 10), Region::Preview);
        app.set_focus(Focus::Graph); // the drawer, over the rendered side
        assert_eq!((app.left_on, app.left_x, app.graph_cols, app.pane.preview), (true, 60, 60, None));
        assert_eq!((app.region(80, 5), app.region(10, 5)), (Region::Graph, Region::Editor));
        app.set_focus(Focus::Editor);
        assert!(!app.left_on && app.pane.preview.is_some());

        app.layout(200, 40); // wide: the graph and files stay, in a narrower column
        assert_eq!((app.left_x, app.graph_cols, app.left_on), (0, 56, true));
        assert_eq!((app.pane.x0, app.pane.w, app.pane.preview), (57, 71, Some((129, 71))));
        assert_eq!(app.region(56, 5), Region::Cols);
        app.set_view(ViewMode::Raw);
        assert_eq!((app.graph_cols, app.pane.w, app.pane.preview), (100, 99, None));
    }

    /// Where each surface `draw_text` makes is: (x, y, w, h).
    fn surfaces(app: &mut App) -> Vec<(i32, i32, i32, i32)> {
        app.draw_text().0.iter().map(|s| (s.x0, s.y0, s.w, s.h)).collect()
    }

    #[test]
    fn a_narrow_window_gives_the_editor_the_width_and_the_graph_and_files_a_drawer() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "[[Other]]"), ("Other", "")]);
        app.layout(46, 12); // too narrow for 16 columns beside 30
        assert_eq!((app.pane.x0, app.pane.w, app.left_on, app.drawer), (0, 46, false, true));
        assert_eq!((app.region(3, 3), app.region(16, 3)), (Region::Editor, Region::Editor));
        assert_eq!(surfaces(&mut app), [(0, 0, 46, 12)]);
        // the graph and files open over the editor, all but its status bar
        key(&mut app, "ctrl+e");
        assert_eq!((app.left_on, app.left_x, app.graph_cols, app.left_h, app.pane.w), (true, 0, 46, 11, 46));
        let gr = app.graph_rows;
        assert_eq!(gr, 6);
        assert_eq!(
            (app.region(3, 2), app.region(45, gr), app.region(45, 9)),
            (Region::Graph, Region::Rows, Region::Files)
        );
        assert_eq!(app.region(3, 11), Region::Editor);
        let (out, cur) = app.draw_text();
        let at: Vec<_> = out.iter().map(|s| (s.x0, s.y0, s.w, s.h)).collect();
        assert_eq!(at, [(0, gr, 46, 11 - gr), (0, 11, 46, 1)]); // no divider; the status bar
        assert!(out[1].row_text(0).contains(" FILES "), "{}", out[1].row_text(0));
        assert_eq!(cur, None);
        // esc closes it, ctrl+g opens it on the graph, ctrl+g again closes it
        key(&mut app, "esc");
        assert!(!app.left_on && app.focus == Focus::Editor);
        key(&mut app, "ctrl+g");
        assert!(app.left_on && app.focus == Focus::Graph);
        key(&mut app, "ctrl+g");
        assert!(!app.left_on);
        // a box (here a rename from the files) is over the editor, the drawer out of its way
        key(&mut app, "ctrl+e");
        key(&mut app, "r");
        assert!(app.pane.prompt.is_some() && app.focus == Focus::Files && !app.left_on);
        assert_eq!(surfaces(&mut app), [(0, 0, 46, 12)]);
        key(&mut app, "esc");
        assert!(app.pane.prompt.is_none() && app.left_on);
        // a click on a note opens it, and the editor has the window again
        let row = app.graph_rows + 1 + app.files.rows.iter().position(|r| r.key == "Other").unwrap() as i32;
        app.on_mouse(mouse(0, true, false), 5, row, 0, 0);
        app.on_mouse(mouse(0, false, false), 5, row, 0, 0);
        assert_eq!(app.pane.note.as_deref(), Some("Other"));
        assert!(!app.left_on && app.focus == Focus::Editor);
        // one column more: beside each other again
        app.layout(47, 12);
        assert_eq!((app.left_on, app.drawer, app.graph_cols, app.left_h), (true, false, 16, 12));
        assert_eq!((app.pane.x0, app.pane.w), (17, 30));
    }

    #[test]
    fn the_drawer_divider_resizes_within_the_drawer() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.layout(40, 21);
        key(&mut app, "ctrl+e");
        let gr = app.graph_rows;
        assert_eq!(gr, 11); // of the 20 rows above the status bar
        app.on_mouse(mouse(0, true, false), 3, gr, 0, 0);
        app.on_mouse(mouse(0, true, true), 3, 6, 0, 0);
        app.on_mouse(mouse(0, false, false), 3, 6, 0, 0);
        assert_eq!(app.graph_rows, 6);
        app.on_mouse(mouse(0, true, true), 39, 5, 0, 0); // no column divider to drag
        assert_eq!((app.graph_cols, app.dragging), (40, None));
    }

    #[test]
    fn side_by_side_in_a_narrow_window() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.set_view(ViewMode::Split);
        app.layout(40, 12);
        assert_eq!((app.pane.x0, app.pane.w, app.pane.preview, app.left_on), (0, 19, Some((20, 20)), false));
        assert_eq!(surfaces(&mut app), [(19, 0, 1, 12), (20, 0, 20, 12), (0, 0, 19, 12)]);
        // the drawer is over both sides; the status bar below it runs the window's width
        key(&mut app, "ctrl+e");
        assert_eq!((app.left_x, app.graph_cols, app.left_h), (0, 40, 11));
        assert_eq!((app.pane.x0, app.pane.w, app.pane.preview), (0, 40, None));
        assert_eq!(surfaces(&mut app), [(0, app.graph_rows, 40, 11 - app.graph_rows), (0, 11, 40, 1)]);
        key(&mut app, "esc");
        assert_eq!((app.pane.w, app.pane.preview), (19, Some((20, 20))));
        // a box has the window's width while it is open
        key(&mut app, "ctrl+p");
        assert_eq!((app.pane.w, app.pane.preview), (40, None));
        key(&mut app, "esc");
        assert_eq!((app.pane.w, app.pane.preview), (19, Some((20, 20))));
        // wider, the raw side is still too narrow for a box, the drawer is over the rendered side
        app.layout(56, 14);
        key(&mut app, "ctrl+e");
        assert_eq!((app.left_x, app.graph_cols, app.left_h, app.pane.w), (28, 28, 14, 27));
        key(&mut app, "r");
        assert_eq!((app.left_on, app.pane.w, app.pane.preview), (false, 56, None));
        key(&mut app, "esc");
        assert_eq!((app.left_on, app.pane.w, app.pane.preview), (true, 27, None));
        // and with room for a box on the raw side, the drawer stays beside it
        app.layout(61, 14);
        key(&mut app, "r");
        assert_eq!((app.left_on, app.pane.w), (true, 30));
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
        let mut app = App::new(Vault::new(&d.path().join("v")), Some("Home"), Some(&out), plain());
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
        let notice = app.pane.prompt.as_ref().expect("the GIF saved box");
        assert_eq!(notice.kind, PromptKind::Saved(gif.path()));
        assert!(notice.input.starts_with(&*gif.file_name().to_string_lossy()));
    }

    #[test]
    fn a_recording_grows_the_graph_again_and_ends_once_it_settles() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("v")).unwrap();
        std::fs::write(d.path().join("v/Home.md"), "[[A]] [[Missing]]").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20)); // some file systems keep coarse times
        std::fs::write(d.path().join("v/A.md"), "[[Home]]").unwrap();
        let out = d.path().join("out");
        let mut app = App::new(Vault::new(&d.path().join("v")), Some("Home"), Some(&out), plain());
        app.layout(120, 40);
        app.graph.resize(300, 200, 1.0);
        while app.graph.sim.active() {
            app.graph.update(1.0 / 60.0);
        }
        key(&mut app, "f6");
        // the graph starts again from the oldest note, without ripples or glow
        assert!(app.recorder.is_some() && app.timelapse.is_some() && app.graph.calm);
        assert_eq!(app.graph.keys, ["Home", "?missing"]); // the oldest note, and its unresolved link
        let mut canvas = KittyCanvas::new(crate::kitty::Transport::Direct);
        let (mut most, mut settled_at) = (0, None);
        // Frames are few and steps don't wait: how fast the machine is mustn't matter.
        let deadline = clock::now() + 60.0;
        for step in 0.. {
            if app.recorder.is_none() || clock::now() > deadline {
                break;
            }
            app.graph.update(1.0 / 60.0);
            if step % 10 == 0 {
                app.graph_frame(&mut canvas);
            }
            app.tick();
            most = most.max(app.graph.n());
            if app.timelapse.is_none() && !app.graph.sim.active() {
                settled_at.get_or_insert(clock::now());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // every note and the unresolved link came in, and it ran on a beat after settling
        assert_eq!((most, app.graph.n(), app.graph.calm), (3, 3, false));
        assert!(clock::now() - settled_at.unwrap() >= SETTLE_TAIL - 0.05);
        assert!(app.recorder.is_none());
        let deadline = clock::now() + 10.0;
        while app.pane.prompt.is_none() && clock::now() < deadline {
            app.tick();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(app.pane.prompt.as_ref().unwrap().title, "GIF saved");
        key(&mut app, "q"); // any key but enter closes the box, and does what it does
        assert!(app.pane.prompt.is_none() && app.pane.doc.text().contains('q'));
    }

    #[test]
    fn the_time_lapse_shows_notes_oldest_first_and_keeps_up_with_edits() {
        let d = tempfile::tempdir().unwrap();
        for name in ["B", "C", "A"] {
            std::fs::write(d.path().join(format!("{name}.md")), "").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut app = App::new(Vault::new(d.path()), Some("A"), None, plain());
        app.layout(120, 40);
        assert_eq!(app.vault.oldest_first(), ["B", "C", "A"]);
        keys(&mut app, &["ctrl+g", "a"]); // Obsidian's "animate"
        assert_eq!(app.graph.keys, ["B"]);
        app.vault.save("D", "[[B]]").unwrap();
        app.resync(None); // a new note waits its turn
        assert_eq!(app.graph.n(), 1);
        let t0 = app.timelapse.as_ref().unwrap().t0;
        app.step_timelapse(t0 + 60.0);
        assert!(app.timelapse.is_none() && !app.graph.calm);
        assert_eq!(app.graph.keys, ["B", "C", "A", "D"]);
        assert_eq!(app.graph.edges.len(), 1);

        // every note gone while it plays: it just ends
        keys(&mut app, &["a"]);
        for name in ["A", "B", "C", "D"] {
            std::fs::remove_file(d.path().join(format!("{name}.md"))).unwrap();
        }
        app.vault.scan();
        app.step_timelapse(clock::now());
        assert!(app.timelapse.is_none() && !app.graph.calm);
    }

    #[test]
    fn f6_asks_for_the_graph_when_it_is_folded_away() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "")]);
        app.set_view(ViewMode::Split);
        app.layout(120, 40);
        key(&mut app, "f6");
        assert!(app.recorder.is_none() && app.pane.message.contains("ctrl+g"));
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
            dot_size: 2.0,
            export_dir: Some(out.clone()),
            gif_fps: 10,
            gif_max_width: 100,
            gif_max_seconds: 5.0,
            ..plain()
        };
        let mut app = App::new(Vault::new(d.path()), Some("a"), None, cfg);
        app.layout(200, 40);
        assert_eq!((app.pane.text_w(), &app.export_dir), (40, &out));
        assert!(!app.graph.show_labels && !app.graph.color_groups && app.graph.dot_size == 2.0);
        key(&mut app, "x");
        app.tick();
        assert!((app.save_due.unwrap() - app.now - 0.2).abs() < 1e-9);
        app.toggle_recording();
        let rec = app.recorder.as_mut().unwrap();
        assert_eq!((rec.fps, rec.max_width, rec.max_seconds), (10, 100, 5.0));
        rec.add(crate::export::Image { w: 300, h: 50, rgb: vec![255; 300 * 50 * 3] }, clock::now());
        assert_eq!(rec.frames[0].w, 100);
    }

    #[test]
    fn opening_a_note_that_is_not_utf8_says_how_it_was_read() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Old.md"), b"caf\xe9").unwrap();
        let mut app = make_app(d.path(), &[("Home", "x")]);
        assert!(app.pane.message.starts_with("hold Esc"));
        app.open("Old", true);
        assert_eq!(app.pane.message, "Opened as Windows-1252 · F4 saves it as UTF-8");
        app.pane.message.clear();
        app.open("Home", true);
        assert_eq!(app.pane.message, "");
        let app = App::new(Vault::new(d.path()), Some("Old"), None, plain());
        assert_eq!(app.pane.message, "Opened as Windows-1252 · F4 saves it as UTF-8"); // in place of the startup hint
    }

    #[test]
    fn a_note_its_encoding_cannot_hold_is_saved_as_utf8_only_when_the_user_says_so() {
        let d = tempfile::tempdir().unwrap();
        let old = d.path().join("Old.md");
        std::fs::write(&old, b"caf\xe9\r\nmac\r").unwrap();
        let mut app = make_app(d.path(), &[("Home", "x")]);
        app.open("Old", true);
        typed(&mut app, "😀");
        app.save();
        let msg = "Windows-1252 has no “😀” · F4 saves it as UTF-8 · line 1 · your edits are kept";
        assert_eq!(app.pane.message, msg);
        // a save asked for asks; n leaves everything as it was
        key(&mut app, "ctrl+s");
        let prompt = app.pane.prompt.as_ref().expect("the question");
        assert_eq!(prompt.title, "Save “Old” as UTF-8?");
        assert_eq!(
            prompt.kind,
            PromptKind::Utf8 { key: "Old".into(), why: "Windows-1252 has no “😀” (line 1)".into() }
        );
        key(&mut app, "n");
        assert!(app.pane.prompt.is_none() && app.pane.dirty());
        assert_eq!(std::fs::read(&old).unwrap(), b"caf\xe9\r\nmac\r");
        // F4 asks the same; y writes UTF-8, keeping the line endings
        key(&mut app, "f4");
        key(&mut app, "y");
        assert!(app.pane.prompt.is_none() && !app.pane.dirty());
        assert_eq!(app.pane.message, "Saved “Old” as UTF-8");
        assert_eq!(std::fs::read(&old).unwrap(), "😀café\r\nmac\r".as_bytes());
        assert_eq!(app.vault.notes["Old"].format.encoding, Encoding::Utf8);
        key(&mut app, "f4");
        assert_eq!(app.pane.message, "“Old” is UTF-8 already");
        assert!(app.pane.prompt.is_none());
    }

    #[test]
    fn vim_set_fileencoding_converts_to_utf8_and_nothing_else() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Home.md"), b"caf\xe9\n").unwrap();
        let cfg = Config { vim: true, ..Config::default() };
        let mut app = App::new(Vault::new(d.path()), Some("Home"), None, cfg);
        app.layout(140, 40);
        let command = |app: &mut App, text: &str| {
            for k in [":"].into_iter().chain(text.split("").filter(|c| !c.is_empty())).chain(["enter"]) {
                ev(app, if k == " " { "space" } else { k });
            }
        };
        command(&mut app, "set fenc=latin1");
        assert!(app.pane.message.starts_with("Can't save as latin1"), "{}", app.pane.message);
        assert_eq!(std::fs::read(d.path().join("Home.md")).unwrap(), b"caf\xe9\n");
        command(&mut app, "set fileencoding=utf-8");
        assert_eq!(app.pane.message, "Saved “Home” as UTF-8");
        assert_eq!(std::fs::read(d.path().join("Home.md")).unwrap(), "café\n".as_bytes());
    }

    fn vim_app(files: &[(&str, &str)]) -> (App, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(d.path().join(format!("{name}.md")), text).unwrap();
        }
        let cfg = Config { vim: true, ..Config::default() };
        let mut app = App::new(Vault::new(d.path()), Some("Home"), None, cfg);
        app.layout(140, 40);
        (app, d)
    }

    #[test]
    fn vim_replace_mode_moves_with_the_arrows_like_nvim() {
        // a move starts a new change: backspace can't go back past it, a count is dropped, and `.`
        // repeats what was typed after it (as an insert); checked against nvim
        let cases = [
            ("abc def ghi\nxyz uvw", "w R X Y left Z esc 0 ` [ x", "abc Xf ghi\nxyz uvw", (0, 5)),
            ("abc def ghi\nxyz uvw", "w R X Y left esc 0 ` ] x", "abc XY ghi\nxyz uvw", (0, 6)),
            ("abc def ghi\nxyz uvw", "w R X Y right Z W esc j 0 .", "abc XYfZWhi\nZWxyz uvw", (1, 1)),
            ("abc def ghi\nxyz uvw", "w R X Y left Z esc u u ctrl+r", "abc XYf ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w 3 R X Y left Z esc", "abc XZf ghi\nxyz uvw", (0, 5)),
            ("abc def ghi\nxyz uvw", "w R X Y left backspace backspace Z esc", "abcZXYf ghi\nxyz uvw", (0, 3)),
            ("abc def ghi\nxyz uvw", "w R X Y end Z esc u", "abc XYf ghi\nxyz uvw", (0, 10)),
            ("abc def ghi\nxyz uvw", "w R X Y home Z esc", "Zbc XYf ghi\nxyz uvw", (0, 0)),
            ("abc def ghi\nxyz uvw", "w R X Y down Z esc", "abc XYf ghi\nxyz uvZ", (1, 6)),
            ("abc def ghi\nxyz uvw", "j R X Y up Z esc u", "abc def ghi\nXYz uvw", (0, 2)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc", "aXZdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "l R X Y left left Z esc", "aZYdef ghi\nxyz", (0, 1)),
            ("abcdef ghi\nxyz", "l R X Y left backspace esc", "aXYdef ghi\nxyz", (0, 0)),
            ("abcdef ghi\nxyz", "l R X Y left backspace backspace esc", "aXYdef ghi\nxyz", (0, 0)),
            ("abcdef ghi\nxyz", "l R X Y right backspace esc", "aXYdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "l R X Y right Z backspace backspace backspace esc", "aXYdef ghi\nxyz", (0, 1)),
            ("abcdef ghi\nxyz", "l R X Y left Z backspace backspace esc", "aXYdef ghi\nxyz", (0, 0)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc u", "aXYdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc u u", "abcdef ghi\nxyz", (0, 1)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc u u ctrl+r", "aXYdef ghi\nxyz", (0, 1)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc u u ctrl+r ctrl+r", "aXZdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc j 0 .", "aXZdef ghi\nZxyz", (1, 0)),
            ("abcdef ghi\nxyz", "l R X Y right Z W esc j 0 .", "aXYdZW ghi\nZWxyz", (1, 1)),
            ("abcdef ghi\nxyz", "l 3 R X Y left Z esc", "aXZdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "l 3 R X Y esc", "aXYXYXYghi\nxyz", (0, 6)),
            ("abcdef ghi\nxyz", "l R X Y home Z esc", "ZXYdef ghi\nxyz", (0, 0)),
            ("abcdef ghi\nxyz", "l R X Y end Z esc", "aXYdef ghiZ\nxyz", (0, 10)),
            ("abcdef ghi\nxyz", "l R X Y end Z esc u", "aXYdef ghi\nxyz", (0, 9)),
            ("abcdef ghi\nxyz", "l R X Y down Z esc", "aXYdef ghi\nxyzZ", (1, 3)),
            ("abcdef ghi\nxyz", "l R X Y down Z esc u", "aXYdef ghi\nxyz", (1, 2)),
            ("abcdef ghi\nxyz", "$ R X Y ctrl+left Z esc", "abcdef ZhXY\nxyz", (0, 7)),
            ("abcdef ghi\nxyz", "l R X Y left right Z backspace backspace backspace esc", "aXYdef ghi\nxyz", (0, 0)),
            ("abcdef ghi\nxyz", "l R X Y left esc", "aXYdef ghi\nxyz", (0, 1)),
            ("abcdef ghi\nxyz", "l R X Y left esc u", "abcdef ghi\nxyz", (0, 1)),
            ("abcdef ghi\nxyz", "l R left esc", "abcdef ghi\nxyz", (0, 0)),
            ("abcdef ghi\nxyz", "l R right esc", "abcdef ghi\nxyz", (0, 1)),
            ("abcdef ghi\nxyz", "l R X enter Y left Z esc", "aX\nZdef ghi\nxyz", (1, 0)),
            ("abcdef ghi\nxyz", "l R X enter Y left backspace backspace esc", "aX\nYdef ghi\nxyz", (0, 0)),
            (
                "abcdef ghi\nxyz",
                "l R X Y right right backspace backspace backspace backspace esc",
                "aXYdef ghi\nxyz",
                (0, 0),
            ),
            ("abcdef ghi\nxyz", "j l R X Y up Z esc", "abcZef ghi\nxXY", (0, 3)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc ` [", "aXZdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc ` ]", "aXZdef ghi\nxyz", (0, 3)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc ` ^", "aXZdef ghi\nxyz", (0, 3)),
            ("abcdef ghi\nxyz", "l R X Y left Z esc ` .", "aXZdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "l R X Y left esc ` [", "aXYdef ghi\nxyz", (0, 1)),
            ("abcdef ghi\nxyz", "l R X Y left esc ` ]", "aXYdef ghi\nxyz", (0, 3)),
            ("abcdef ghi\nxyz", "l R X Y left esc ` ^", "aXYdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "l R X Y left esc .", "aXYdef ghi\nxyz", (0, 2)),
            ("abcdef ghi\nxyz", "$ R X Y Z esc u", "abcdef ghi\nxyz", (0, 9)),
            ("abcdef ghi\nxyz", "$ R X Y Z left left backspace backspace backspace esc", "abcdef ghXYZ\nxyz", (0, 6)),
        ];
        for (text, ks, want, cur) in cases {
            let (mut app, _d) = vim_app(&[("Home", text)]);
            for k in ks.split(' ') {
                ev(&mut app, if k == "space" { " " } else { k });
            }
            let doc = &app.pane.doc;
            let at = (doc.cur.0, doc.lines[doc.cur.0][..doc.cur.1].chars().count());
            assert_eq!((doc.text().as_str(), at), (want, cur), "{text:?} {ks}");
        }
    }

    #[test]
    fn vim_marks_a_to_z_open_their_note_and_go_with_it() {
        let (mut app, d) = vim_app(&[("Home", "one two\nthree"), ("Other", "x")]);
        for k in ["w", "m", "A", ":", "e", " ", "O", "t", "h", "e", "r", "enter", "`", "A"] {
            ev(&mut app, k);
        }
        assert_eq!((app.pane.note.as_deref(), app.pane.doc.cur), (Some("Home"), (0, 4)));
        for k in [":", "r", "e", "n", "a", "m", "e", " ", "S", "t", "a", "r", "t", "enter", "ctrl+o"] {
            ev(&mut app, k);
        }
        assert_eq!(app.pane.note.as_deref(), Some("Other"));
        for k in ["'", "A"] {
            ev(&mut app, k);
        }
        assert_eq!((app.pane.note.as_deref(), app.pane.doc.cur), (Some("Start"), (0, 0)));
        ev(&mut app, "ctrl+o");
        std::fs::remove_file(d.path().join("Start.md")).unwrap();
        app.vault.notes.shift_remove("Start");
        app.pane.forget_missing(&app.vault);
        for k in ["'", "A"] {
            ev(&mut app, k);
        }
        assert_eq!(app.pane.note.as_deref(), Some("Other"));
        assert_eq!(app.pane.message, "Mark not set");
    }

    // --- ctrl+t: the text of every note -------------------------------------------------------
    fn grep_rows(app: &App) -> Vec<(String, usize)> {
        app.pane.grep.as_ref().unwrap().search.hits.iter().map(|h| (h.note.clone(), h.line + 1)).collect()
    }

    fn screen(app: &mut App) -> String {
        let (surfaces, _) = app.draw_text();
        let pane = surfaces.last().unwrap();
        (0..app.rows as usize).map(|y| pane.row_text(y)).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn ctrl_t_finds_a_line_in_any_note_and_opens_it_at_the_match() {
        let d = tempfile::tempdir().unwrap();
        let files = [
            ("Home", "# Home\n\nAn apple a day.\n"),
            ("Notes/Fruit", "# Fruit\n\npears\n  green Apples and red apples\n"),
            ("Other", "no match here\n"),
        ];
        let mut app = make_app(d.path(), &files);
        key(&mut app, "ctrl+end");
        typed(&mut app, "unsaved apple"); // the open note is searched as it is in the editor
        key(&mut app, "ctrl+t");
        typed(&mut app, "apple");
        assert_eq!(grep_rows(&app), [("Home".into(), 3), ("Home".into(), 4), ("Notes/Fruit".into(), 4)]);
        let text = screen(&mut app);
        assert!(text.contains("› apple") && text.contains("3 lines in 2 notes"), "{text}");
        assert!(text.contains("Notes/Fruit  4  green Apples and red apples"), "{text}");
        keys(&mut app, &["down", "down", "enter"]);
        assert!(app.pane.grep.is_none());
        assert_eq!(app.pane.note.as_deref(), Some("Notes/Fruit"));
        assert_eq!(app.pane.doc.cur, (3, 8));
        key(&mut app, "ctrl+alt+left"); // back, through the history
        assert_eq!(app.pane.note.as_deref(), Some("Home"));
        // smart case, and the last query comes back selected: typing replaces it
        key(&mut app, "ctrl+t");
        assert_eq!(app.pane.grep.as_ref().unwrap().search.query, "apple");
        assert_eq!(app.pane.grep.as_ref().unwrap().sel, 2);
        typed(&mut app, "Apple");
        assert_eq!(grep_rows(&app), [("Notes/Fruit".into(), 4)]);
        key(&mut app, "backspace");
        assert_eq!(app.pane.grep.as_ref().unwrap().search.query, "Appl");
        key(&mut app, "esc");
        assert!(app.pane.grep.is_none());
        assert_eq!(app.pane.note.as_deref(), Some("Home"));
        key(&mut app, "ctrl+t");
        keys(&mut app, &["backspace", "z", "z", "z"]);
        assert!(screen(&mut app).contains("No matches"));
        key(&mut app, "enter"); // nothing to open: it stays open
        assert!(app.pane.grep.is_some());
    }

    #[test]
    fn ctrl_t_in_vim_mode_sets_the_search_for_n_and_marks_where_it_came_from() {
        let (mut app, _d) = vim_app(&[("Home", "one\ntwo apple\nthree\nfour apple\nfive apple"), ("Other", "x")]);
        assert_eq!(app.pane.doc.cur, (0, 0));
        ev(&mut app, "ctrl+t"); // ctrl, not cmd: vim has no use for ctrl+t
        assert!(app.pane.grep.is_some());
        for k in ["a", "p", "p", "l", "e", "down", "enter"] {
            ev(&mut app, k);
        }
        assert_eq!(app.pane.doc.cur, (3, 5));
        ev(&mut app, "n");
        assert_eq!(app.pane.doc.cur, (4, 5));
        ev(&mut app, "N");
        assert_eq!(app.pane.doc.cur, (3, 5));
        for k in ["`", "`"] {
            ev(&mut app, k);
        }
        assert_eq!(app.pane.doc.cur, (4, 5)); // `` swaps with the place before the last jump
        ev(&mut app, "super+t"); // (kitty's: not the search)
        assert!(app.pane.grep.is_none());
    }

    #[test]
    fn ctrl_t_mouse_clicks_a_hit_and_the_wheel_moves_through_them() {
        let d = tempfile::tempdir().unwrap();
        let text: String = (1..=40).map(|i| format!("apple {i}\n")).collect();
        let mut app = make_app(d.path(), &[("Home", "# Home\n"), ("Fruit", &text)]);
        key(&mut app, "ctrl+t");
        typed(&mut app, "apple");
        screen(&mut app);
        let (x, _, _, first) = app.pane.grep.as_ref().unwrap().rect;
        let wheel = |w: i8| Mouse { wheel: w, ..mouse(0, true, false) };
        let col = app.pane.x0 + x + 5;
        app.on_mouse(wheel(-1), col, first, 0, 0);
        app.on_mouse(wheel(-1), col, first, 0, 0);
        assert_eq!(app.pane.grep.as_ref().unwrap().sel, 6);
        app.on_mouse(wheel(1), col, first, 0, 0);
        assert_eq!(app.pane.grep.as_ref().unwrap().sel, 3);
        screen(&mut app);
        app.on_mouse(mouse(0, true, false), col, first + 2, 0, 0);
        assert_eq!(app.pane.note.as_deref(), Some("Fruit"));
        assert_eq!(app.pane.doc.cur, (2, 0));
        key(&mut app, "ctrl+t");
        app.on_mouse(mouse(0, true, false), col, app.rows - 2, 0, 0); // outside: closes it
        assert!(app.pane.grep.is_none());
        assert_eq!(app.pane.doc.cur, (2, 0));
    }

    /// In a big vault a key reads a bounded part of it (about grep::STEP bytes, on to a line's
    /// end); the frames after it read on until the search is done.
    #[test]
    fn ctrl_t_in_a_big_vault_searches_a_part_per_key_and_the_rest_frame_by_frame() {
        let d = tempfile::tempdir().unwrap();
        let words = "lorem ipsum dolor sit amet ";
        let long = words.repeat(1_000_000 / words.len());
        let mut files: Vec<(String, String)> =
            (0..2000).map(|i| (format!("f{}/n{i}", i % 9), format!("# n{i}\n{}\n", words.repeat(40)))).collect();
        files.push(("zz/big".into(), format!("{long}\n{long} needle\n")));
        files.push(("Home".into(), "# Home\n".into()));
        let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let mut app = make_app(d.path(), &refs);
        key(&mut app, "ctrl+t");
        for k in ["n", "e", "e", "d", "l", "e"] {
            crate::grep::READ.set(0);
            key(&mut app, k);
            let read = crate::grep::READ.get();
            assert!(read <= crate::grep::STEP + long.len() + 1, "a key read {read} bytes");
            if !app.pane.grep.as_ref().unwrap().search.done {
                assert!(app.next_timer() <= 0.01); // the next frame comes right away
            }
        }
        let mut frames = 0;
        while !app.pane.grep.as_ref().unwrap().search.done {
            crate::grep::READ.set(0);
            app.tick();
            assert!(crate::grep::READ.get() <= crate::grep::STEP + long.len() + 1);
            frames += 1;
        }
        assert!(frames >= 2, "{frames} frames");
        assert_eq!(grep_rows(&app), [("zz/big".into(), 2)]);
        let text = screen(&mut app);
        assert!(text.contains("zz/big  2  …sit amet lorem ipsum dolor sit amet  needle"), "{text}");
        key(&mut app, "enter");
        assert_eq!(app.pane.doc.cur, (1, long.len() + 1));
    }

    #[test]
    fn ctrl_t_searches_again_when_notes_change_on_disk() {
        let d = tempfile::tempdir().unwrap();
        let mut app = make_app(d.path(), &[("Home", "# Home\n"), ("A", "apple\n")]);
        key(&mut app, "ctrl+t");
        typed(&mut app, "apple");
        assert_eq!(grep_rows(&app).len(), 1);
        std::fs::write(d.path().join("B.md"), "x\napple\n").unwrap();
        std::fs::remove_file(d.path().join("A.md")).unwrap();
        app.rescan();
        assert_eq!(grep_rows(&app), [("B".into(), 2)]);
    }
}
