//! The editor pane: header, soft-wrapped Markdown text, status bar, and overlays
//! (quick switcher, [[link]] autocomplete, help). Draws into a cell Surface.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::clock;
use crate::editor::{Document, EditKind, Pos, col_at_x, prev_boundary, row_of, text_width, wrap};
use crate::kitty::{Event, Mouse};
use crate::markdown::{BlockState, Kind, highlight, line_states, link_at};
use crate::plural;
use crate::screen::{Style, Surface};
use crate::theme::Theme;
use crate::vault::Vault;
use crate::vim::{self, Mode, Vim};

/// Markdown span styles (see markdown::highlight) for a theme.
fn styles(t: &Theme) -> HashMap<Kind, Style> {
    let s = Style::new(t.foreground, t.base());
    let code_bg = t.bg(t.code_background);
    HashMap::from([
        (Kind::Text, s),
        (Kind::H1, s.fg(t.heading_1).bold(true)),
        (Kind::H2, s.fg(t.heading_2).bold(true)),
        (Kind::H3, s.fg(t.heading_3).bold(true)),
        (Kind::H4, s.fg(t.heading_4).bold(true)),
        (Kind::H5, s.fg(t.heading_5).bold(true)),
        (Kind::H6, s.fg(t.heading_6).bold(true)),
        (Kind::HeadingMark, s.fg(t.faint)),
        (Kind::Bullet, s.fg(t.accent)),
        (Kind::Task, s.fg(t.muted)),
        (Kind::TaskDone, s.fg(t.accent)),
        (Kind::Done, s.fg(t.muted).strike(true)),
        (Kind::Quote, s.fg(t.quote).italic(true)),
        (Kind::QuoteMark, s.fg(t.accent)),
        (Kind::Link, s.fg(t.link).underline(true)),
        (Kind::Unresolved, s.fg(t.link_unresolved).underline(true)),
        (Kind::LinkMark, s.fg(t.faint)),
        (Kind::Url, s.fg(t.muted).underline(true)),
        (Kind::Bare, s.fg(t.link).underline(true)),
        (Kind::Bold, s.bold(true).fg(t.bold)),
        (Kind::Italic, s.italic(true)),
        (Kind::MdMark, s.fg(t.faint)),
        (Kind::Strike, s.fg(t.muted).strike(true)),
        (Kind::Mark, s.fg(t.highlight).bg(t.highlight_background)),
        (Kind::Tag, s.fg(t.tag).bg(t.bg(t.tag_background))),
        (Kind::Code, s.fg(t.code).bg(code_bg)),
        (Kind::CodeBlock, s.fg(t.code_block).bg(code_bg)),
        (Kind::Fence, s.fg(t.muted).bg(code_bg)),
        (Kind::FrontMatter, s.fg(t.muted)),
        (Kind::Hr, s.fg(t.faint)),
    ])
}

const SCROLLOFF: usize = 2;

/// The keys of a focus mode, longest first: the status bar shows the longest that fits.
fn mode_hints(mode: &str) -> &'static [&'static str] {
    match mode {
        "graph" => &[
            "f fit · l labels · c colours · r reheat · p picture · g gif · esc back",
            "f fit · l labels · c colours · r reheat · esc back",
            "f fit · l labels · esc back",
            "esc back",
        ],
        "files" => &["↑↓ move · enter open · ←→ fold · esc back", "enter open · esc back", "esc back"],
        _ => &[],
    }
}

/// What a switcher choice asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Open(String),
    Create(String),
}

/// What a click or key in the pane asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Back,
    Forward,
    Follow,
    Choose(Choice),
}

#[derive(Default)]
pub struct Switcher {
    pub query: String,
    pub sel: usize,
    /// note ids, "" = create
    pub items: Vec<String>,
    /// opened as "new note": creating is the default action
    pub create_first: bool,
    /// x, y, w, first item row
    pub rect: (i32, i32, i32, i32),
}

pub struct Completion {
    /// where the query starts (just after "[[")
    pub start: Pos,
    pub query: String,
    pub items: Vec<String>,
    pub sel: usize,
    /// x, y, w of the popup
    pub rows: (i32, i32, i32),
}

/// What a prompt asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptKind {
    /// a new note in this folder ("" = the vault's top level)
    NewNote(String),
    /// a new folder in this folder
    NewFolder(String),
    Rename {
        folder: bool,
        key: String,
    },
    /// move to the vault's .trash folder (asks y/n)
    Trash {
        folder: bool,
        key: String,
    },
}

/// A one-line question in a box: a name to type, or a yes/no.
pub struct Prompt {
    pub kind: PromptKind,
    pub title: String,
    pub input: String,
    pub error: String,
}

impl Prompt {
    pub fn confirm(&self) -> bool {
        matches!(self.kind, PromptKind::Trash { .. })
    }
}

/// What a key in the editor asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    Copied(Copied),
    Vim(vim::Action),
}

/// What a copy key did, so the app can tell the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copied {
    Selection,
    Line,
}

pub struct EditorPane {
    theme: Arc<Theme>,
    styles: HashMap<Kind, Style>,
    /// of the text column
    pub max_width: usize,
    pub note: Option<String>,
    pub doc: Document,
    pub saved_text: String,
    /// first visible (line, wrapped row)
    pub top: (usize, usize),
    /// scroll to keep the cursor visible on the next draw
    pub follow: bool,
    pub focused: bool,
    /// which pane has the keyboard (for the status bar)
    pub mode: String,
    /// seconds into a GIF recording
    pub recording: Option<f64>,
    pub switcher: Option<Switcher>,
    pub completion: Option<Completion>,
    /// completion closed with esc at this start
    dismissed: Option<Pos>,
    /// vim-style modal editing, when enabled in the settings
    pub vim: Option<Vim>,
    pub prompt: Option<Prompt>,
    pub message: String,
    pub message_t: f64,
    pub backlinks: usize,
    pub can_back: bool,
    pub can_forward: bool,
    pub hover_link: Option<String>,
    pub x0: i32,
    pub w: i32,
    pub h: i32,
    /// screen text row -> (line, start, end)
    rows: Vec<(usize, usize, usize)>,
    pub cursor_xy: Option<(i32, i32)>,
    /// per-line block state cache: (document id, version, states)
    states: (u64, u64, Vec<BlockState>),
    doc_id: u64,
    pub dragging: bool,
    last_click: (f64, Pos),
    pub clipboard: String,
}

static LIST_ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*([-*+]|\d+[.)])\s").unwrap());
static LAST_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\S*\s*$").unwrap());

const NO_CLICK: (f64, Pos) = (0.0, (usize::MAX, usize::MAX));

impl EditorPane {
    pub fn new(theme: Arc<Theme>, max_width: usize, vim: bool) -> EditorPane {
        EditorPane {
            styles: styles(&theme),
            theme,
            max_width,
            note: None,
            doc: Document::default(),
            saved_text: String::new(),
            top: (0, 0),
            follow: true,
            focused: true,
            mode: "editor".into(),
            recording: None,
            switcher: None,
            completion: None,
            dismissed: None,
            vim: vim.then(Vim::default),
            prompt: None,
            message: String::new(),
            message_t: 0.0,
            backlinks: 0,
            can_back: false,
            can_forward: false,
            hover_link: None,
            x0: 0,
            w: 0,
            h: 0,
            rows: vec![],
            cursor_xy: None,
            states: (u64::MAX, 0, vec![]),
            doc_id: 0,
            dragging: false,
            last_click: NO_CLICK,
            clipboard: String::new(),
        }
    }

    // --- document ----------------------------------------------------------------------
    pub fn load(&mut self, note: &str, text: &str) {
        self.note = Some(note.into());
        self.doc = Document::new(text);
        self.doc_id += 1;
        self.saved_text = text.into();
        (self.top, self.follow) = ((0, 0), true);
        (self.completion, self.dismissed) = (None, None);
        if text.starts_with("# ") {
            // land below the title, like a fresh Obsidian tab
            self.doc.move_to((2.min(self.doc.lines.len() - 1), 0), false);
            self.doc.end(false, 1 << 30);
        }
        if let Some(v) = self.vim.as_mut() {
            v.mode = Mode::Normal;
            v.cmdline = None;
            v.settle(&mut self.doc);
        }
    }

    /// Vim's normal, visual or command-line mode (not inserting text).
    pub fn vim_command_mode(&self) -> bool {
        self.vim.as_ref().is_some_and(|v| v.mode != Mode::Insert || v.cmdline.is_some())
    }

    /// The terminal cursor shape: a block in vim's normal mode, a blinking bar when typing.
    pub fn cursor_shape(&self) -> u8 {
        if self.vim.as_ref().is_some_and(|v| v.mode != Mode::Insert && v.cmdline.is_none()) { 2 } else { 5 }
    }

    /// zz zt zb: put the cursor line in the middle, at the top or at the bottom.
    fn scroll_cursor(&mut self, kind: char) {
        let rows = self.text_rows() as isize;
        let back = match kind {
            't' => 0,
            'b' => rows - 1,
            _ => rows / 2,
        };
        self.top = self.advance(self.cursor_vrow(), -back);
        self.clamp_top();
        self.follow = false;
    }

    /// The note's text changed on disk (or its links were rewritten): take the new text as the
    /// saved state, as one undoable step. The link popup belonged to the old text.
    pub fn replace_text(&mut self, text: &str) {
        self.doc.set_text(text);
        self.saved_text = text.to_string();
        (self.completion, self.dismissed) = (None, None);
        if let Some(v) = self.vim.as_mut() {
            v.settle(&mut self.doc);
        }
    }

    pub fn dirty(&self) -> bool {
        self.doc.text() != self.saved_text
    }

    pub fn flash(&mut self, msg: &str) {
        self.message = msg.into();
        self.message_t = clock::now();
    }

    pub fn link_under_cursor(&self) -> Option<String> {
        let (r, c) = self.doc.cur;
        link_at(&self.doc.lines[r], c)
    }

    /// The document as the graph should see it: the [[link]] being typed is left out, so
    /// half-typed names don't spawn nodes.
    pub fn text_for_links(&self) -> String {
        let Some(comp) = &self.completion else { return self.doc.text() };
        let (r, c) = comp.start;
        // The popup belongs to the line it was opened on; anything else is not a link being typed.
        let valid = self
            .doc
            .lines
            .get(r)
            .is_some_and(|l| c >= 2 && c <= l.len() && l.is_char_boundary(c) && l[..c].ends_with("[["));
        if !valid {
            return self.doc.text();
        }
        let mut lines = self.doc.lines.clone();
        let line = &lines[r];
        let rest = match line[c..].find("]]") {
            Some(end) => &line[c + end + 2..],
            None => &line[self.doc.cur.1.max(c)..],
        };
        lines[r] = format!("{}{rest}", &line[..c - 2]);
        lines.join("\n")
    }

    // --- geometry ------------------------------------------------------------------------
    pub fn resize(&mut self, x0: i32, width: i32, height: i32) {
        if (x0, width, height) != (self.x0, self.w, self.h) {
            (self.x0, self.w, self.h) = (x0, width, height);
            self.follow = true;
        }
    }

    pub fn text_w(&self) -> usize {
        (self.w - 6).clamp(8, self.max_width.max(8) as i32) as usize
    }

    pub fn text_x(&self) -> i32 {
        (self.w - self.text_w() as i32).div_euclid(2)
    }

    pub fn text_rows(&self) -> usize {
        (self.h - 3).max(1) as usize // header, spacer, status
    }

    fn rows_of(&self, li: usize) -> usize {
        wrap(&self.doc.lines[li], self.text_w()).len()
    }

    fn advance(&self, (mut li, mut sub): (usize, usize), mut n: isize) -> (usize, usize) {
        let lines = self.doc.lines.len();
        // A position from before the text changed (e.g. reloaded shorter) starts at its line's top.
        if li >= lines {
            (li, sub) = (lines - 1, 0);
        } else if sub >= self.rows_of(li) {
            sub = 0;
        }
        while n > 0 {
            if sub + 1 < self.rows_of(li) {
                sub += 1;
            } else if li + 1 < lines {
                (li, sub) = (li + 1, 0);
            } else {
                break;
            }
            n -= 1;
        }
        while n < 0 {
            if sub > 0 {
                sub -= 1;
            } else if li > 0 {
                li -= 1;
                sub = self.rows_of(li) - 1;
            } else {
                break;
            }
            n += 1;
        }
        (li, sub)
    }

    fn cursor_vrow(&self) -> (usize, usize) {
        let (r, c) = self.doc.cur;
        (r, row_of(&wrap(&self.doc.lines[r], self.text_w()), c))
    }

    fn scroll_to_cursor(&mut self) {
        let h = self.text_rows();
        let margin = SCROLLOFF.min((h - 1) / 2);
        let cur = self.cursor_vrow();
        self.top = self.top.min(self.advance(cur, -(margin as isize)));
        self.top = self.top.max(self.advance(cur, -((h - 1 - margin) as isize)));
        self.clamp_top();
    }

    fn clamp_top(&mut self) {
        let r = self.doc.lines.len() - 1;
        let last = (r, self.rows_of(r) - 1);
        self.top = self.top.min(self.advance(last, -((self.text_rows() / 3) as isize)));
        if self.top.0 >= self.doc.lines.len() || self.top.1 >= self.rows_of(self.top.0) {
            self.top = (self.top.0.min(r), 0);
        }
    }

    pub fn scroll(&mut self, rows: isize) {
        self.top = self.advance(self.top, rows);
        self.clamp_top();
        self.follow = false;
    }

    /// Document position under a pane cell.
    pub fn pos_at(&self, col: i32, row: i32) -> Pos {
        if self.rows.is_empty() {
            return self.doc.cur;
        }
        let i = row - 2;
        if i < 0 {
            let (li, start, _) = self.rows[0];
            return if self.top != (0, 0) { (li, start) } else { (0, 0) };
        }
        let Some(&(li, start, end)) = self.rows.get(i as usize) else {
            let r = self.doc.lines.len() - 1;
            return (r, self.doc.lines[r].len());
        };
        let line = &self.doc.lines[li];
        let end = if end == line.len() { end } else { prev_boundary(line, end).max(start) };
        (li, col_at_x(line, start, end, (col - self.text_x()) as i64))
    }

    // --- completion ----------------------------------------------------------------------
    /// Open the [[link]] popup while the cursor sits right after an unclosed `[[`.
    pub fn update_completion(&mut self, vault: &Vault) {
        let (r, c) = self.doc.cur;
        let line = &self.doc.lines[r];
        let Some(i) = line[..c].rfind("[[") else {
            self.completion = None;
            return;
        };
        let start = (r, i + 2);
        let query = line[i + 2..c].to_string();
        if self.doc.selection().is_some()
            || query.contains("]]")
            || query.contains('|')
            || query.contains('#')
            || Some(start) == self.dismissed
            || !self.focused
            || self.vim_command_mode()
        {
            self.completion = None;
            return;
        }
        if self.completion.as_ref().is_some_and(|comp| comp.start == start && comp.query == query) {
            return;
        }
        let mut items = vault.search(&query, 8);
        let q = query.trim().to_lowercase();
        if !q.is_empty() && !items.iter().any(|i| vault.notes[i].name().to_lowercase() == q) {
            items.push(String::new()); // "+ new note": linking to a note that doesn't exist yet is normal
        }
        // Enter takes the top match only if it really contains what was typed.
        let good = q.is_empty()
            || items.first().is_some_and(|i| !i.is_empty() && vault.notes[i].name().to_lowercase().contains(&q));
        let sel = if good { 0 } else { items.len().saturating_sub(1) };
        self.completion = Some(Completion { start, query, items, sel, rows: (0, 0, 0) });
    }

    /// The vault changed: drop popup and switcher entries for notes that are gone.
    pub fn forget_missing(&mut self, vault: &Vault) {
        if let Some(comp) = self.completion.as_mut() {
            comp.items.retain(|i| i.is_empty() || vault.notes.contains_key(i));
            if comp.items.is_empty() {
                comp.items.push(String::new());
            }
            comp.sel = comp.sel.min(comp.items.len() - 1);
        }
        if let Some(sw) = self.switcher.as_ref() {
            // keep the highlight on the same note, so a background rescan doesn't move it
            let picked = sw.items.get(sw.sel).cloned();
            self.refresh_switcher(vault);
            let sw = self.switcher.as_mut().expect("checked above");
            if let Some(i) = picked.and_then(|p| sw.items.iter().position(|i| *i == p)) {
                sw.sel = i;
            }
        }
    }

    pub fn accept_completion(&mut self, vault: &Vault) {
        let Some(comp) = self.completion.take() else { return };
        let (r, c) = self.doc.cur;
        let line = &self.doc.lines[r];
        let name = match comp.items.get(comp.sel).filter(|n| !n.is_empty()) {
            None => comp.query.trim().to_string(),
            Some(nid) => {
                let Some(note) = vault.notes.get(nid) else { return };
                let name = note.name().to_string();
                if vault.resolve(&name).as_ref() != Some(nid) { nid.clone() } else { name } // ambiguous: by path
            }
        };
        let end = if line[c..].starts_with("]]") { c + 2 } else { c };
        self.doc.replace(comp.start, (r, end), &format!("{name}]]"), EditKind::Other);
    }

    // --- drawing -------------------------------------------------------------------------
    /// Draw into `s` (the pane's own surface). Returns the cursor cell, if visible.
    pub fn draw(&mut self, s: &mut Surface, vault: &Vault) -> Option<(i32, i32)> {
        if self.follow {
            self.scroll_to_cursor();
            self.follow = false;
        }
        self.cursor_xy = None;
        self.draw_header(s);
        self.draw_text(s, vault);
        let cmdline_cursor = self.draw_status(s, vault);
        if self.completion.is_some() {
            self.draw_completion(s, vault);
        }
        if self.switcher.is_some() {
            return Some(self.draw_switcher(s));
        }
        if self.prompt.is_some() {
            return Some(self.draw_prompt(s));
        }
        if !self.focused {
            return None;
        }
        cmdline_cursor.or(self.cursor_xy)
    }

    fn draw_header(&self, s: &mut Surface) {
        let t = &self.theme;
        let back = Style::new(if self.can_back { t.muted } else { t.faint }, t.base());
        let fwd = Style::new(if self.can_forward { t.muted } else { t.faint }, t.base());
        let x = s.put(2, 0, "‹", back, None) + 1;
        let mut x = s.put(x, 0, "›", fwd, None) + 2;
        let Some(note) = &self.note else { return };
        let (folder, name) = note.rsplit_once('/').unwrap_or(("", note));
        let right = Some(self.w - 2);
        if !folder.is_empty() {
            x = s.put(x, 0, &format!("{} / ", folder.replace('/', " / ")), Style::new(t.muted, t.base()), right);
        }
        x = s.put(x, 0, name, Style::new(t.foreground, t.base()).bold(true), right);
        if self.dirty() {
            s.put(x + 1, 0, "●", Style::new(t.accent, t.base()), right);
        }
    }

    fn draw_text(&mut self, s: &mut Surface, vault: &Vault) {
        let (tw, tx) = (self.text_w(), self.text_x());
        // Keyed by the document too: every newly opened note starts again at version 0.
        if (self.states.0, self.states.1) != (self.doc_id, self.doc.version) {
            self.states = (self.doc_id, self.doc.version, line_states(&self.doc.lines));
        }
        let mut resolved: HashMap<String, bool> = HashMap::new();
        let mut is_resolved = |t: &str| *resolved.entry(t.to_string()).or_insert_with(|| vault.resolve(t).is_some());
        let sel = match &self.vim {
            Some(v) => v.selection(&self.doc),
            None => self.doc.selection(),
        };
        let (cur_r, cur_c) = self.doc.cur;
        self.rows.clear();
        let (mut row, (mut li, mut sub)) = (2, self.top);
        let bottom = self.h - 1;
        while row < bottom && li < self.doc.lines.len() {
            let line = &self.doc.lines[li];
            let state = self.states.2[li];
            let starts = wrap(line, tw);
            let spans = highlight(line, state, &mut is_resolved);
            for k in sub..starts.len() {
                if row >= bottom {
                    break;
                }
                let a = starts[k];
                let b = starts.get(k + 1).copied().unwrap_or(line.len());
                let last_row = k == starts.len() - 1;
                if state == BlockState::Code {
                    s.fill(tx - 1, row, tw as i32 + 2, self.styles[&Kind::CodeBlock], ' ');
                }
                let mut x = tx;
                for &(s0, s1, kind) in &spans {
                    let (lo, hi) = (s0.max(a), s1.min(b));
                    if lo < hi {
                        x = s.put(x, row, &line[lo..hi], self.styles[&kind], Some(tx + tw as i32 + 1));
                    }
                }
                if let Some(sel) = sel {
                    self.draw_selection(s, row, li, a, b, last_row, sel);
                }
                if li == cur_r && a <= cur_c && (cur_c < b || last_row) {
                    self.cursor_xy = Some((tx + text_width(&line[a..cur_c]) as i32, row));
                }
                self.rows.push((li, a, b));
                row += 1;
            }
            (li, sub) = (li + 1, 0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_selection(
        &self,
        s: &mut Surface,
        row: i32,
        li: usize,
        a: usize,
        b: usize,
        last_row: bool,
        ((r0, c0), (r1, c1)): (Pos, Pos),
    ) {
        if !(r0..=r1).contains(&li) {
            return;
        }
        let line = &self.doc.lines[li];
        let lo = if li == r0 { a.max(c0) } else { a };
        let hi = if li == r1 { b.min(c1) } else { b };
        let x0 = self.text_x() + text_width(&line[a..lo.min(b).max(a)]) as i32;
        let mut w = if hi > lo { text_width(&line[lo..hi]) as i32 } else { 0 };
        if last_row && li < r1 {
            w += 1; // the line break is selected too
        }
        s.restyle_bg(x0, row, w, self.theme.bg(self.theme.selection));
    }

    /// The status bar. Returns the cursor cell while a vim command line is being typed.
    fn draw_status(&self, s: &mut Surface, vault: &Vault) -> Option<(i32, i32)> {
        let t = &self.theme;
        let y = self.h - 1;
        let status = Style::new(t.muted, t.bg(t.status_bar));
        s.fill(0, y, self.w, status, ' ');
        let mut x = 1;
        if let Some(rec) = self.recording {
            let badge = Style::new(t.badge, t.recording).bold(true);
            x = s.put(x, y, &format!(" ● REC {rec:4.1}s "), badge, None) + 1;
        }
        let recent = clock::now() - self.message_t < 4.0 && !self.message.is_empty();
        let hints = mode_hints(&self.mode);
        if !hints.is_empty() {
            // The pane with the keyboard always shows; a message goes beside it.
            let x =
                s.put(x, y, &format!(" {} ", self.mode.to_uppercase()), Style::new(t.badge, t.accent).bold(true), None);
            let room = self.w - x - 2;
            if recent {
                s.put_fit(x + 1, y, &self.message, status.fg(t.foreground), self.w - 1);
            } else if let Some(hint) = hints.iter().find(|h| text_width(h) as i32 <= room) {
                s.put(x + 1, y, hint, status, None);
            }
            return None;
        }
        if let Some(v) = &self.vim {
            let bg = match v.mode {
                Mode::Insert => t.link,
                Mode::Visual | Mode::VisualLine => t.highlight_background,
                Mode::Normal => t.accent,
            };
            let fg = if matches!(v.mode, Mode::Visual | Mode::VisualLine) { t.highlight } else { t.badge };
            x = s.put(x, y, &format!(" {} ", v.mode.label()), Style::new(fg, bg).bold(true), None) + 1;
            if let Some(line) = &v.cmdline {
                let end = s.put(x, y, line, status.fg(t.foreground), Some(self.w - 1));
                return Some((end, y));
            }
            let pending = vim::pending(v);
            if !pending.is_empty() {
                x = s.put(x, y, &pending, status.fg(t.foreground), None) + 1;
            }
        }
        let (r, c) = self.doc.cur;
        let words: usize = self.doc.lines.iter().map(|l| l.split_whitespace().count()).sum();
        let links = self.note.as_ref().and_then(|n| vault.notes.get(n)).map_or(0, |n| n.links.len());
        let col = self.doc.lines[r][..c].chars().count();
        let mut parts = vec![
            plural(self.backlinks, "backlink"),
            plural(links, "link"),
            plural(words, "word"),
            format!("Ln {}, Col {}", r + 1, col + 1),
        ];
        let follow = if self.vim.is_some() { "gf open link" } else { "ctrl+enter open link" };
        let link_hints = [format!("{follow} · hold esc: keys"), follow.to_string(), "F1 keys".to_string()];
        let hints: Vec<&str> = if recent {
            vec![&self.message]
        } else if self.focused && self.link_under_cursor().is_some() {
            link_hints.iter().map(String::as_str).collect()
        } else if self.vim.is_some() {
            // with vim, the app's shortcuts are on cmd and ctrl is vim's
            vec!["cmd+p open · cmd+g graph · cmd+e files · hold esc: keys", "cmd+p open · hold esc: keys", "F1 keys"]
        } else {
            vec![
                "ctrl+p open · ctrl+g graph · ctrl+e files · hold esc: keys",
                "ctrl+p open · hold esc: keys",
                "F1 keys",
            ]
        };
        let shortest = text_width(hints.last().unwrap()) as i32;
        // The shortest hint always fits (counters make room for it); then the longest that fits.
        while !parts.is_empty() && text_width(&parts.join(" · ")) as i32 + 3 + shortest > self.w - x {
            parts.remove(0);
        }
        let right = if parts.is_empty() { String::new() } else { format!("{} ", parts.join(" · ")) };
        let rx = self.w - text_width(&right) as i32;
        s.put(rx, y, &right, status, None);
        let hint = hints.iter().find(|h| (text_width(h) as i32) <= rx - x - 2).unwrap_or(hints.last().unwrap());
        let style = if recent { status.fg(t.foreground) } else { status };
        s.put(x, y, hint, style, Some(if right.is_empty() { self.w } else { rx - 1 }));
        None
    }

    fn draw_box(&self, s: &mut Surface, x: i32, y: i32, w: i32, h: i32) {
        for i in 0..h {
            s.fill(x, y + i, w, Style::new(self.theme.foreground, self.theme.panel), ' ');
        }
    }

    fn draw_switcher(&mut self, s: &mut Surface) -> (i32, i32) {
        let w = (self.w - 4).min(72);
        let x = (self.w - w).div_euclid(2);
        let y = 2;
        let n = self.switcher_rows() as i32;
        let t = self.theme.clone();
        self.draw_box(s, x, y, w, n + 3);
        let sw = self.switcher.as_mut().unwrap();
        let cx = s.put(x + 2, y + 1, "› ", Style::new(t.accent, t.panel).bold(true), None);
        let end = if sw.query.is_empty() {
            let hint = if sw.create_first { "New note name…" } else { "Find or create a note…" };
            s.put(cx, y + 1, hint, Style::new(t.faint, t.panel), Some(x + w - 2));
            cx
        } else {
            s.put(cx, y + 1, &sw.query, Style::new(t.foreground, t.panel), Some(x + w - 2))
        };
        sw.rect = (x, y, w, y + 2);
        let first = (sw.sel as i32 - n + 1).max(0) as usize;
        for (row, idx) in (first..first + n as usize).enumerate() {
            let yy = y + 2 + row as i32;
            let nid = &sw.items[idx];
            let hi = idx == sw.sel;
            let st = Style::new(t.foreground, if hi { t.panel_highlight } else { t.panel });
            s.fill(x + 1, yy, w - 2, st, ' ');
            if nid.is_empty() {
                s.put(x + 3, yy, &format!("+ Create “{}”", sw.query.trim()), st.fg(t.link), Some(x + w - 2));
                if !sw.create_first {
                    s.put(x + w - 15, yy, "shift+enter", st.fg(t.muted), Some(x + w - 2));
                }
                continue;
            }
            let (folder, name) = nid.rsplit_once('/').unwrap_or(("", nid));
            let nx = s.put(x + 3, yy, name, st, Some(x + w - 3));
            let fx = x + w - 3 - text_width(folder) as i32;
            if !folder.is_empty() && fx >= nx + 2 {
                s.put(fx, yy, folder, st.fg(t.muted), None);
            }
        }
        if sw.items.is_empty() {
            s.put(x + 3, y + 2, "No notes", Style::new(t.faint, t.panel), None);
        }
        (end.min(x + w - 2), y + 1)
    }

    fn draw_completion(&mut self, s: &mut Surface, vault: &Vault) {
        let Some((cx, cy)) = self.cursor_xy else { return };
        let t = self.theme.clone();
        let (w_pane, h_pane) = (self.w, self.h);
        let Some(comp) = self.completion.as_mut() else { return };
        let new_label = format!("+ new note “{}”", comp.query.trim());
        let label = |i: &String| if i.is_empty() { new_label.clone() } else { vault.notes[i].name().to_string() };
        let widest = comp.items.iter().map(|i| text_width(&label(i)) as i32 + 4).max().unwrap_or(0);
        let w = (w_pane - 2).min(48).min(widest.max(28));
        let items: Vec<String> = if comp.items.is_empty() { vec![String::new()] } else { comp.items.clone() };
        let n = items.len() as i32;
        let y = if cy + 1 + n < h_pane - 1 { cy + 1 } else { cy - n };
        let x = (cx - text_width(&comp.query) as i32 - 2).max(1).min(w_pane - w - 1);
        comp.rows = (x, y, w);
        for (i, nid) in items.iter().enumerate() {
            let hi = i == comp.sel && !comp.items.is_empty();
            let st = Style::new(t.foreground, if hi { t.panel_highlight } else { t.panel });
            let yy = y + i as i32;
            s.fill(x, yy, w, st, ' ');
            if nid.is_empty() {
                let text =
                    if comp.query.trim().is_empty() { "type to search notes".to_string() } else { new_label.clone() };
                s.put(x + 1, yy, &text, st.fg(if hi { t.link } else { t.muted }), Some(x + w - 1));
            } else {
                s.put(x + 1, yy, vault.notes[nid].name(), st, Some(x + w - 1));
            }
        }
    }

    fn draw_prompt(&mut self, s: &mut Surface) -> (i32, i32) {
        let t = self.theme.clone();
        let p = self.prompt.as_ref().unwrap();
        let w = (self.w - 4).min(64);
        let (x, y) = ((self.w - w).div_euclid(2), 2);
        self.draw_box(s, x, y, w, 5);
        let right = x + w - 2;
        s.put_fit(x + 2, y + 1, &p.title, Style::new(t.accent, t.panel).bold(true), right);
        let cursor = if p.confirm() {
            s.put(x + 2, y + 2, "y move it · n keep it", Style::new(t.foreground, t.panel), Some(right))
        } else {
            let cx = s.put(x + 2, y + 2, "› ", Style::new(t.accent, t.panel).bold(true), None);
            s.put(cx, y + 2, &p.input, Style::new(t.foreground, t.panel), Some(right))
        };
        let (msg, color) = if p.error.is_empty() {
            (if p.confirm() { "links to it will show as unresolved" } else { "enter: ok · esc: cancel" }, t.muted)
        } else {
            (p.error.as_str(), t.recording)
        };
        s.put_fit(x + 2, y + 3, msg, Style::new(color, t.panel), right);
        (cursor.min(right), y + 2)
    }

    // --- input ---------------------------------------------------------------------------
    pub fn open_prompt(&mut self, kind: PromptKind, title: &str, input: &str) {
        self.prompt = Some(Prompt { kind, title: title.into(), input: input.into(), error: String::new() });
    }

    /// Keys while a prompt is open. Returns the answer when it is given; the prompt stays
    /// open until the app closes it (it may show an error instead).
    pub fn prompt_key(&mut self, ev: &Event) -> Option<(PromptKind, String)> {
        let p = self.prompt.as_mut()?;
        let key = match ev {
            Event::Paste(text) => {
                if !p.confirm() {
                    p.input.push_str(&text.replace('\n', " "));
                    p.error.clear();
                }
                return None;
            }
            Event::Key(k) => k.as_str(),
            _ => return None,
        };
        if p.confirm() {
            return match key {
                "y" | "Y" | "enter" => Some((p.kind.clone(), String::new())),
                "n" | "N" | "esc" => {
                    self.prompt = None;
                    None
                }
                _ => None,
            };
        }
        match key {
            "esc" => self.prompt = None,
            "enter" => return Some((p.kind.clone(), p.input.trim().to_string())),
            "backspace" => {
                p.input.pop();
            }
            "alt+backspace" | "ctrl+w" | "ctrl+backspace" => p.input = LAST_WORD.replace(&p.input, "").into_owned(),
            "ctrl+u" | "super+backspace" => p.input.clear(),
            k if k.chars().count() == 1 => p.input.push_str(k),
            _ => return None,
        }
        if let Some(p) = self.prompt.as_mut() {
            p.error.clear();
        }
        None
    }

    pub fn open_switcher(&mut self, vault: &Vault, create: bool) {
        self.switcher = Some(Switcher { create_first: create, ..Switcher::default() });
        self.refresh_switcher(vault);
    }

    fn refresh_switcher(&mut self, vault: &Vault) {
        let sw = self.switcher.as_mut().unwrap();
        sw.items = vault.search(&sw.query, 200);
        let q = sw.query.trim().to_lowercase();
        if !q.is_empty() && !sw.items.iter().any(|i| vault.notes[i].name().to_lowercase() == q || i.to_lowercase() == q)
        {
            if sw.create_first {
                sw.items.insert(0, String::new());
            } else {
                sw.items.push(String::new());
            }
        }
        sw.sel = 0;
    }

    /// Keys while the switcher is open.
    pub fn switcher_key(&mut self, vault: &Vault, ev: &Event) -> Option<Choice> {
        let sw = self.switcher.as_mut()?;
        let key = match ev {
            Event::Paste(text) => {
                sw.query.push_str(&text.replace('\n', " "));
                self.refresh_switcher(vault);
                return None;
            }
            Event::Key(k) => k.as_str(),
            _ => return None,
        };
        let n = sw.items.len().max(1);
        match key {
            "esc" => {
                self.switcher = None;
                return None;
            }
            "enter" => {
                let sw = self.switcher.take().unwrap();
                let nid = sw.items.get(sw.sel)?;
                return Some(if nid.is_empty() {
                    Choice::Create(sw.query.trim().into())
                } else {
                    Choice::Open(nid.clone())
                });
            }
            "shift+enter" => {
                // create even when a note with a similar name exists
                let sw = self.switcher.take().unwrap();
                let q = sw.query.trim();
                return (!q.is_empty()).then(|| Choice::Create(q.into()));
            }
            "up" | "ctrl+p" | "shift+tab" | "ctrl+k" => {
                sw.sel = (sw.sel + n - 1) % n;
                return None;
            }
            "down" | "ctrl+n" | "tab" | "ctrl+j" => {
                sw.sel = (sw.sel + 1) % n;
                return None;
            }
            "backspace" => {
                sw.query.pop();
            }
            "alt+backspace" | "ctrl+w" | "ctrl+backspace" => {
                sw.query = LAST_WORD.replace(&sw.query, "").into_owned();
            }
            "ctrl+u" | "super+backspace" => sw.query.clear(),
            k if k.chars().count() == 1 => sw.query.push_str(k),
            _ => return None,
        }
        self.refresh_switcher(vault);
        None
    }

    fn switcher_rows(&self) -> usize {
        let items = self.switcher.as_ref().map_or(0, |s| s.items.len());
        items.min(12).min((self.h - 8).max(1) as usize)
    }

    pub fn switcher_click(&mut self, vault: &Vault, col: i32, row: i32) -> Option<Choice> {
        let n = self.switcher_rows() as i32;
        let sw = self.switcher.as_mut()?;
        let (x, y, w, first) = sw.rect;
        let top = (sw.sel as i32 - n + 1).max(0);
        if (x..x + w).contains(&col) && (first..first + n).contains(&row) {
            sw.sel = (top + row - first) as usize;
            return self.switcher_key(vault, &Event::Key("enter".into()));
        }
        if !((x..x + w).contains(&col) && (y..first + n + 1).contains(&row)) {
            self.switcher = None;
        }
        None
    }

    /// Editing keys. Returns what the app should do: copy to the clipboard, or a vim command.
    pub fn on_key(&mut self, vault: &Vault, ev: &Event) -> Vec<Out> {
        let tw = self.text_w();
        self.follow = true;
        self.last_click = NO_CLICK; // a key between two clicks: not a double-click
        let key = match ev {
            Event::Paste(text) => {
                self.doc.insert(text);
                self.update_completion(vault);
                return vec![];
            }
            Event::Key(k) => k.as_str(),
            _ => return vec![],
        };
        if self.vim_command_mode() {
            return self.vim_key(vault, key);
        }
        if let Some(comp) = self.completion.as_mut() {
            let n = comp.items.len();
            if n > 0 && matches!(key, "up" | "down" | "ctrl+p" | "ctrl+n") {
                comp.sel = if matches!(key, "up" | "ctrl+p") { (comp.sel + n - 1) % n } else { (comp.sel + 1) % n };
                return vec![];
            }
            if matches!(key, "enter" | "tab") && (n > 0 || !comp.query.trim().is_empty()) {
                self.accept_completion(vault);
                return vec![];
            }
            if key == "esc" {
                self.dismissed = Some(comp.start);
                self.completion = None;
                if self.vim.is_none() {
                    return vec![];
                }
            }
        }
        if key == "esc"
            && let Some(v) = self.vim.as_mut()
        {
            v.leave_insert(&mut self.doc); // insert -> normal
            self.completion = None;
            return vec![];
        }

        let sel = key.starts_with("shift+") || key.starts_with("ctrl+shift+") || key.starts_with("alt+shift+");
        let base = if key == "shift+tab" { key.to_string() } else { key.replace("shift+", "") };
        let doc = &mut self.doc;
        let mut result = vec![];
        match key {
            k if k.chars().count() == 1 => doc.type_char(k.chars().next().unwrap()),
            "enter" => doc.newline(),
            "tab" => {
                let line = &doc.lines[doc.cur.0];
                let multiline = doc.selection().is_some_and(|(a, b)| a.0 != b.0);
                if multiline || LIST_ITEM.is_match(line) {
                    doc.indent(false);
                } else {
                    doc.insert("\t");
                }
            }
            "shift+tab" => doc.indent(true),
            "backspace" => doc.backspace(false),
            "ctrl+backspace" | "alt+backspace" | "ctrl+w" | "ctrl+h" => doc.backspace(true),
            "super+backspace" => {
                let (r, c) = doc.cur;
                doc.replace((r, 0), (r, c), "", EditKind::Other);
            }
            "delete" => doc.delete(false),
            "ctrl+delete" | "alt+delete" | "alt+d" => doc.delete(true),
            "ctrl+a" => doc.select_all(),
            "ctrl+z" => {
                if !doc.undo() {
                    self.flash("Nothing to undo");
                }
            }
            "ctrl+shift+z" | "ctrl+y" => {
                if !doc.redo() {
                    self.flash("Nothing to redo");
                }
            }
            "ctrl+c" | "ctrl+x" => {
                let had_selection = doc.selection().is_some();
                let mut text = doc.selected_text();
                if !had_selection {
                    let r = doc.cur.0;
                    text = format!("{}\n", doc.lines[r]); // no selection: whole line, like most editors
                    if key == "ctrl+x" {
                        let end = if r + 1 < doc.lines.len() { (r + 1, 0) } else { (r, doc.lines[r].len()) };
                        doc.replace((r, 0), end, "", EditKind::Other);
                    }
                } else if key == "ctrl+x" {
                    let (a, b) = doc.selection().unwrap();
                    doc.replace(a, b, "", EditKind::Other);
                }
                self.clipboard = text;
                result.push(Out::Copied(if had_selection || key == "ctrl+x" {
                    Copied::Selection
                } else {
                    Copied::Line
                }));
            }
            "ctrl+v" => {
                if !self.clipboard.is_empty() {
                    doc.insert(&self.clipboard);
                }
            }
            "esc" => doc.anchor = None,
            _ => match base.as_str() {
                "left" | "ctrl+left" | "alt+left" | "alt+b" => doc.left(sel, base != "left"),
                "right" | "ctrl+right" | "alt+right" | "alt+f" => doc.right(sel, base != "right"),
                "up" => doc.vertical(-1, tw, sel),
                "down" => doc.vertical(1, tw, sel),
                "home" | "super+left" => doc.home(sel, tw),
                "end" | "super+right" => doc.end(sel, tw),
                "ctrl+home" | "super+up" => doc.doc_start(sel),
                "ctrl+end" | "super+down" => doc.doc_end(sel),
                "pageup" | "pagedown" => {
                    let step = self.text_rows() as isize - 2;
                    let step = if base == "pageup" { -step } else { step };
                    self.doc.vertical(step, tw, sel);
                    self.top = self.advance(self.top, step);
                }
                _ => self.follow = false,
            },
        }
        self.update_completion(vault);
        result
    }

    /// A key in vim's normal, visual or command-line mode.
    fn vim_key(&mut self, vault: &Vault, key: &str) -> Vec<Out> {
        if matches!(key, "ctrl+e" | "ctrl+y") && self.vim.as_ref().is_some_and(|v| v.cmdline.is_none()) {
            self.scroll(if key == "ctrl+e" { 1 } else { -1 }); // the view moves, the cursor stays
            return vec![];
        }
        let page = self.text_rows();
        let v = self.vim.as_mut().unwrap();
        let actions = v.key(&mut self.doc, key, page);
        let register = v.register.0.clone();
        let inserting = v.mode == Mode::Insert;
        self.completion = None;
        let mut out = vec![];
        for a in actions {
            match a {
                vim::Action::Yanked => {
                    self.clipboard = register.clone();
                    out.push(Out::Vim(vim::Action::Yanked));
                }
                vim::Action::Message(m) => self.flash(&m),
                vim::Action::Scroll(kind) => self.scroll_cursor(kind),
                other => out.push(Out::Vim(other)),
            }
        }
        if inserting {
            self.update_completion(vault);
        }
        out
    }

    /// Mouse inside the pane (col/row relative to it).
    pub fn on_mouse(&mut self, vault: &Vault, m: Mouse, col: i32, row: i32) -> Option<Action> {
        if m.wheel != 0 {
            self.scroll(-3 * m.wheel as isize);
            return None;
        }
        if self.switcher.is_some() {
            if m.press && !m.motion && m.button == 0 {
                return self.switcher_click(vault, col, row).map(Action::Choose);
            }
            return None;
        }
        if self.prompt.is_some() {
            return None;
        }
        if m.motion && !self.dragging {
            self.hover_link = None;
            if (2..self.h - 1).contains(&row) && self.on_text(col, row) {
                let (r, c) = self.pos_at(col, row);
                self.hover_link = link_at(&self.doc.lines[r], c);
            }
            return None;
        }
        if m.press && !m.motion && m.button == 0 {
            if row == 0 && (col == 2 || col == 3) {
                return Some(if col == 2 { Action::Back } else { Action::Forward });
            }
            if self.completion.is_some() && self.click_completion(vault, col, row) {
                return None;
            }
            let p = self.pos_at(col, row);
            let now = clock::now();
            if m.ctrl || m.alt {
                self.doc.move_to(p, false);
                return Some(Action::Follow);
            }
            if now - self.last_click.0 < 0.35 && self.last_click.1 == p {
                self.doc.select_word(p);
                self.last_click = NO_CLICK;
            } else {
                self.doc.move_to(p, m.shift);
                self.last_click = (now, p);
                self.dragging = true;
            }
            if let Some(v) = self.vim.as_mut() {
                v.settle(&mut self.doc);
            }
            self.update_completion(vault);
            return None;
        }
        if m.motion && self.dragging {
            if row < 2 {
                self.scroll(-1);
            } else if row >= self.h - 1 {
                self.scroll(1);
            }
            let p = self.pos_at(col, row);
            self.doc.move_to(p, true);
            return None;
        }
        if !m.press {
            self.dragging = false;
            if let Some(v) = self.vim.as_mut() {
                v.settle(&mut self.doc);
            }
            self.update_completion(vault);
        }
        None
    }

    fn on_text(&self, col: i32, row: i32) -> bool {
        let Some(&(li, a, b)) = usize::try_from(row - 2).ok().and_then(|i| self.rows.get(i)) else { return false };
        let x = self.text_x();
        x <= col && col < x + text_width(&self.doc.lines[li][a..b]) as i32
    }

    fn click_completion(&mut self, vault: &Vault, col: i32, row: i32) -> bool {
        let Some(comp) = self.completion.as_mut() else { return false };
        let (x, y, w) = comp.rows;
        if !comp.items.is_empty() && (x..x + w).contains(&col) && (y..y + comp.items.len() as i32).contains(&row) {
            comp.sel = (row - y) as usize;
            self.accept_completion(vault);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (tempfile::TempDir, Vault) {
        let d = tempfile::tempdir().unwrap();
        for name in ["Home", "Books/Dune", "Notes/Dune", "Crimson Garden"] {
            let p = d.path().join(format!("{name}.md"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        let v = Vault::new(d.path());
        (d, v)
    }

    fn pane_sized(v: &Vault, text: &str, cur: Pos, w: i32, h: i32) -> EditorPane {
        let mut p = EditorPane::new(Arc::new(Theme::default()), 92, false);
        p.load("Home", text);
        p.resize(0, w, h);
        p.doc.move_to(cur, false);
        draw(&mut p, v);
        p
    }

    fn pane(v: &Vault, text: &str, cur: Pos) -> EditorPane {
        pane_sized(v, text, cur, 60, 20)
    }

    fn draw(p: &mut EditorPane, v: &Vault) -> Surface {
        let mut s = Surface::new(0, 0, p.w, p.h, Style::default());
        p.draw(&mut s, v);
        s
    }

    fn key(k: &str) -> Event {
        Event::Key(k.into())
    }

    fn keys(p: &mut EditorPane, v: &Vault, ks: &[&str]) {
        for k in ks {
            p.on_key(v, &key(k));
        }
    }

    fn typed(p: &mut EditorPane, v: &Vault, text: &str) {
        for c in text.chars() {
            p.on_key(v, &key(&c.to_string()));
        }
    }

    fn click(p: &mut EditorPane, v: &Vault, col: i32, row: i32, m: Mouse) -> Option<Action> {
        let r = p.on_mouse(v, Mouse { press: true, ..m }, col, row);
        p.on_mouse(v, Mouse::new(0, 0, 0, false, false, 0), col, row);
        r
    }

    fn plain() -> Mouse {
        Mouse::new(0, 0, 0, true, false, 0)
    }

    // --- keys --------------------------------------------------------------------------

    #[test]
    fn editing_keys() {
        let (_d, v) = vault();
        for (k, text, cur, expect_text, expect_cur) in [
            ("delete", "abc", (0, 1), "ac", (0, 1)),
            ("delete", "ab\ncd", (0, 2), "abcd", (0, 2)),
            ("ctrl+delete", "foo bar", (0, 0), " bar", (0, 0)),
            ("alt+d", "foo bar", (0, 3), "foo", (0, 3)),
            ("ctrl+backspace", "foo bar", (0, 7), "foo ", (0, 4)),
            ("alt+backspace", "foo bar", (0, 7), "foo ", (0, 4)),
            ("ctrl+w", "foo bar", (0, 7), "foo ", (0, 4)),
            ("super+backspace", "foo bar", (0, 5), "ar", (0, 0)),
            ("backspace", "ab\ncd", (1, 0), "abcd", (0, 2)),
            ("tab", "plain", (0, 5), "plain\t", (0, 6)),
            ("tab", "- item", (0, 6), "\t- item", (0, 7)),
            ("shift+tab", "\t- item", (0, 7), "- item", (0, 6)),
            ("enter", "  indented", (0, 10), "  indented\n  ", (1, 2)),
        ] {
            let mut p = pane(&v, text, cur);
            p.on_key(&v, &key(k));
            assert_eq!((p.doc.text().as_str(), p.doc.cur), (expect_text, expect_cur), "{k} on {text:?}");
        }
    }

    #[test]
    fn motion_keys() {
        let (_d, v) = vault();
        for (k, cur, expect) in [
            ("home", (0, 6), (0, 2)), // smart home: first non-blank
            ("end", (0, 0), (0, 9)),
            ("ctrl+home", (1, 3), (0, 0)),
            ("ctrl+end", (0, 0), (1, 4)),
            ("super+left", (0, 6), (0, 2)),
            ("super+right", (0, 0), (0, 9)),
            ("super+up", (1, 3), (0, 0)),
            ("super+down", (0, 0), (1, 4)),
            ("alt+left", (0, 9), (0, 6)),
            ("alt+right", (0, 2), (0, 5)),
            ("alt+b", (0, 9), (0, 6)),
            ("alt+f", (0, 2), (0, 5)),
            ("ctrl+left", (0, 9), (0, 6)),
            ("down", (0, 3), (1, 3)),
            ("up", (1, 3), (0, 3)),
        ] {
            let mut p = pane(&v, "  foo bar\nbaz!", cur);
            p.on_key(&v, &key(k));
            assert_eq!(p.doc.cur, expect, "{k}");
        }
    }

    #[test]
    fn home_toggles_between_indent_and_column_zero() {
        let (_d, v) = vault();
        let mut p = pane(&v, "  foo", (0, 4));
        keys(&mut p, &v, &["home"]);
        assert_eq!(p.doc.cur, (0, 2));
        keys(&mut p, &v, &["home"]);
        assert_eq!(p.doc.cur, (0, 0));
    }

    #[test]
    fn shift_selection_then_typing_replaces() {
        let (_d, v) = vault();
        let mut p = pane(&v, "hello world", (0, 0));
        keys(&mut p, &v, &["ctrl+shift+right", "shift+right"]);
        assert_eq!(p.doc.selected_text(), "hello ");
        typed(&mut p, &v, "bye ");
        assert_eq!(p.doc.text(), "bye world");
        keys(&mut p, &v, &["shift+end", "esc"]);
        assert!(p.doc.selection().is_none());
    }

    #[test]
    fn page_keys_move_by_a_screen() {
        let (_d, v) = vault();
        let text: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
        let mut p = pane(&v, &text.join("\n"), (0, 0));
        keys(&mut p, &v, &["pagedown"]);
        assert_eq!(p.doc.cur.0, p.text_rows() - 2);
        draw(&mut p, &v);
        assert!(p.top.0 > 0);
        keys(&mut p, &v, &["pageup"]);
        assert_eq!(p.doc.cur.0, 0);
    }

    #[test]
    fn cut_copy_paste_and_line_mode() {
        let (_d, v) = vault();
        let mut p = pane(&v, "one\ntwo", (0, 0));
        keys(&mut p, &v, &["shift+end"]);
        assert_eq!(p.on_key(&v, &key("ctrl+c")), [Out::Copied(Copied::Selection)]);
        assert_eq!(p.clipboard, "one");
        assert_eq!(p.on_key(&v, &key("ctrl+x")), [Out::Copied(Copied::Selection)]);
        assert_eq!(p.doc.text(), "\ntwo");
        keys(&mut p, &v, &["ctrl+v"]);
        assert_eq!(p.doc.text(), "one\ntwo");
        p.doc.move_to((1, 1), false);
        assert_eq!(p.on_key(&v, &key("ctrl+c")), [Out::Copied(Copied::Line)]);
        assert_eq!(p.clipboard, "two\n");
        assert_eq!(p.on_key(&v, &key("ctrl+x")), [Out::Copied(Copied::Selection)]);
        assert_eq!(p.doc.text(), "one\n");
    }

    #[test]
    fn undo_redo_and_nothing_to_undo_message() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        keys(&mut p, &v, &["ctrl+z"]);
        assert_eq!(p.message, "Nothing to undo");
        typed(&mut p, &v, "abc");
        keys(&mut p, &v, &["ctrl+z"]);
        assert_eq!(p.doc.text(), "");
        keys(&mut p, &v, &["ctrl+shift+z"]);
        assert_eq!(p.doc.text(), "abc");
        keys(&mut p, &v, &["ctrl+y"]);
        assert_eq!(p.message, "Nothing to redo");
    }

    #[test]
    fn paste_event_inserts_multiline_text() {
        let (_d, v) = vault();
        let mut p = pane(&v, "ab", (0, 1));
        p.on_key(&v, &Event::Paste("1\n2".into()));
        assert_eq!(p.doc.text(), "a1\n2b");
    }

    #[test]
    fn unknown_keys_do_nothing() {
        let (_d, v) = vault();
        let mut p = pane(&v, "ab", (0, 1));
        p.on_key(&v, &key("f9"));
        assert!(p.doc.text() == "ab" && !p.follow);
    }

    // --- completion --------------------------------------------------------------------

    #[test]
    fn completion_navigation_and_ambiguous_names_link_by_path() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        typed(&mut p, &v, "[[dune");
        assert_eq!(p.completion.as_ref().unwrap().items[..2], ["Books/Dune", "Notes/Dune"]);
        keys(&mut p, &v, &["down", "enter"]);
        assert_eq!(p.doc.text(), "[[Notes/Dune]]"); // two notes named Dune: the path disambiguates
    }

    #[test]
    fn completion_escape_dismisses_until_a_new_link() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        typed(&mut p, &v, "[[cri");
        keys(&mut p, &v, &["esc"]);
        assert!(p.completion.is_none());
        typed(&mut p, &v, "m");
        assert!(p.completion.is_none()); // same link: stays dismissed
        keys(&mut p, &v, &["end", " "]);
        typed(&mut p, &v, "[[cri");
        assert!(p.completion.is_some());
    }

    #[test]
    fn completion_hidden_for_aliases_headings_and_selection() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        typed(&mut p, &v, "[[Crimson Garden|");
        assert!(p.completion.is_none());
        keys(&mut p, &v, &["ctrl+a"]);
        assert!(p.completion.is_none());
    }

    #[test]
    fn completion_click_accepts() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        typed(&mut p, &v, "[[crim");
        draw(&mut p, &v);
        let (x, y, _) = p.completion.as_ref().unwrap().rows;
        click(&mut p, &v, x + 2, y, plain());
        assert_eq!(p.doc.text(), "[[Crimson Garden]]");
    }

    #[test]
    fn completion_popup_flips_above_near_the_bottom() {
        let (_d, v) = vault();
        let mut p = pane(&v, &"\n".repeat(30), (30, 0));
        typed(&mut p, &v, "[[d");
        draw(&mut p, &v);
        let (_, y, _) = p.completion.as_ref().unwrap().rows;
        assert!(y < p.cursor_xy.unwrap().1);
    }

    #[test]
    fn text_for_links_leaves_out_the_link_being_typed() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        typed(&mut p, &v, "a [[Cri");
        assert_eq!(p.text_for_links(), "a ");
    }

    // --- switcher ----------------------------------------------------------------------

    fn sw_keys(p: &mut EditorPane, v: &Vault, ks: &[&str]) {
        for k in ks {
            p.switcher_key(v, &key(k));
        }
    }

    #[test]
    fn switcher_editing_and_navigation() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        p.open_switcher(&v, false);
        sw_keys(&mut p, &v, &["c", "r", "i", "m", "backspace"]);
        assert_eq!(p.switcher.as_ref().unwrap().query, "cri");
        sw_keys(&mut p, &v, &["alt+backspace"]);
        assert_eq!(p.switcher.as_ref().unwrap().query, "");
        p.switcher_key(&v, &Event::Paste("du\nne".into()));
        assert_eq!(p.switcher.as_ref().unwrap().query, "du ne");
        sw_keys(&mut p, &v, &["ctrl+u"]);
        assert_eq!(p.switcher.as_ref().unwrap().query, "");
        let n = p.switcher.as_ref().unwrap().items.len();
        sw_keys(&mut p, &v, &["tab", "down", "shift+tab"]);
        assert_eq!(p.switcher.as_ref().unwrap().sel, 1);
        sw_keys(&mut p, &v, &["up", "up"]);
        assert_eq!(p.switcher.as_ref().unwrap().sel, n - 1); // wraps around
        assert_eq!(p.switcher_key(&v, &key("esc")), None);
        assert!(p.switcher.is_none());
    }

    #[test]
    fn switcher_shift_enter_and_create_mode() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        p.open_switcher(&v, false);
        sw_keys(&mut p, &v, &["D", "u", "n", "e"]);
        assert_eq!(p.switcher_key(&v, &key("shift+enter")), Some(Choice::Create("Dune".into())));
        p.open_switcher(&v, true);
        sw_keys(&mut p, &v, &["D", "u", "n"]);
        assert_eq!(p.switcher.as_ref().unwrap().items[0], "");
        assert_eq!(p.switcher_key(&v, &key("enter")), Some(Choice::Create("Dun".into())));
    }

    #[test]
    fn switcher_mouse() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        p.open_switcher(&v, false);
        sw_keys(&mut p, &v, &["d", "u", "n", "e"]);
        draw(&mut p, &v);
        let (x, _, _, first) = p.switcher.as_ref().unwrap().rect;
        assert_eq!(
            click(&mut p, &v, x + 3, first + 1, plain()),
            Some(Action::Choose(Choice::Open("Notes/Dune".into())))
        );
        p.open_switcher(&v, false);
        draw(&mut p, &v);
        let h = p.h;
        click(&mut p, &v, 0, h - 2, plain()); // outside the box closes it
        assert!(p.switcher.is_none());
    }

    // --- mouse -------------------------------------------------------------------------

    #[test]
    fn wheel_scrolls_without_moving_the_cursor() {
        let (_d, v) = vault();
        let text: Vec<String> = (0..100).map(|i| format!("l{i}")).collect();
        let mut p = pane(&v, &text.join("\n"), (0, 0));
        p.on_mouse(&v, Mouse::new(0, 0, 0, true, false, -1), 5, 5);
        draw(&mut p, &v);
        assert_eq!((p.top, p.doc.cur), ((3, 0), (0, 0)));
        p.on_mouse(&v, Mouse::new(0, 0, 0, true, false, 1), 5, 5);
        assert_eq!(p.top, (0, 0));
    }

    #[test]
    fn drag_past_the_edges_scrolls_and_extends_selection() {
        let (_d, v) = vault();
        let text: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
        let mut p = pane_sized(&v, &text.join("\n"), (0, 0), 60, 12);
        let tx = p.text_x();
        p.on_mouse(&v, plain(), tx, 2);
        for _ in 0..5 {
            let h = p.h;
            p.on_mouse(&v, Mouse::new(0, 0, 0, true, true, 0), tx + 3, h - 1);
            draw(&mut p, &v);
        }
        let h = p.h;
        p.on_mouse(&v, Mouse::new(0, 0, 0, false, false, 0), tx + 3, h - 1);
        assert!(p.top.0 > 0 && p.doc.selection().is_some());
        assert!(p.doc.cur.0 > p.text_rows());
    }

    #[test]
    fn shift_click_extends_and_header_arrows() {
        let (_d, v) = vault();
        let mut p = pane(&v, "hello world", (0, 0));
        let tx = p.text_x();
        click(&mut p, &v, tx + 5, 2, Mouse { shift: true, ..plain() });
        assert_eq!(p.doc.selected_text(), "hello");
        assert_eq!(click(&mut p, &v, 2, 0, plain()), Some(Action::Back));
        assert_eq!(click(&mut p, &v, 3, 0, plain()), Some(Action::Forward));
    }

    #[test]
    fn hover_and_ctrl_click_on_links() {
        let (_d, v) = vault();
        let mut p = pane(&v, "see [[Crimson Garden]] here", (0, 0));
        let x = p.text_x() + 8;
        p.on_mouse(&v, Mouse::new(0, 0, 3, true, true, 0), x, 2);
        assert_eq!(p.hover_link.as_deref(), Some("Crimson Garden"));
        let far = p.text_x() + 40;
        p.on_mouse(&v, Mouse::new(0, 0, 3, true, true, 0), far, 2);
        assert_eq!(p.hover_link, None);
        assert_eq!(click(&mut p, &v, x, 2, Mouse { ctrl: true, ..plain() }), Some(Action::Follow));
        assert_eq!(p.link_under_cursor().as_deref(), Some("Crimson Garden"));
    }

    #[test]
    fn click_below_the_text_goes_to_the_end() {
        let (_d, v) = vault();
        let mut p = pane(&v, "a\nb", (0, 0));
        let (tx, h) = (p.text_x(), p.h);
        click(&mut p, &v, tx, h - 3, plain());
        assert_eq!(p.doc.cur, (1, 1));
    }

    #[test]
    fn status_bar_keeps_the_help_hint_in_narrow_panes() {
        let (_d, v) = vault();
        let mut p = pane_sized(&v, "some words here", (0, 0), 32, 20);
        p.message.clear();
        let s = draw(&mut p, &v);
        assert!(s.row_text(19).contains("F1 keys"));
        let mut p = pane_sized(&v, "[[Crimson Garden]]", (0, 4), 90, 20);
        p.message.clear();
        let s = draw(&mut p, &v);
        assert!(s.row_text(19).contains("ctrl+enter"));
    }

    #[test]
    fn status_bar_modes_and_recording() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        (p.mode, p.recording) = ("graph".into(), Some(2.5));
        p.message.clear();
        let status = draw(&mut p, &v).row_text(19);
        assert!(status.contains("REC  2.5s") && status.contains("GRAPH"), "{status}");
        p.mode = "files".into();
        assert!(draw(&mut p, &v).row_text(19).contains("FILES"));
    }

    #[test]
    fn mode_hints_shrink_to_whole_phrases() {
        let (_d, v) = vault();
        for w in [100, 60, 40, 24] {
            let mut p = pane_sized(&v, "", (0, 0), w, 20);
            (p.mode, p.message) = ("graph".into(), String::new());
            let status = draw(&mut p, &v).row_text(19);
            let hint = status.split(" GRAPH ").nth(1).unwrap().trim();
            assert!(hint.ends_with("esc back"), "cut mid-phrase at width {w}: {status:?}");
        }
    }

    #[test]
    fn prompts_take_a_name_or_a_yes() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        p.open_prompt(PromptKind::NewFolder(String::new()), "New folder", "");
        for k in ["A", "b", "backspace", "c"] {
            assert_eq!(p.prompt_key(&key(k)), None);
        }
        p.prompt.as_mut().unwrap().error = "taken".into();
        p.prompt_key(&key("d"));
        assert!(p.prompt.as_ref().unwrap().error.is_empty()); // typing clears the error
        assert_eq!(p.prompt_key(&key("enter")), Some((PromptKind::NewFolder(String::new()), "Acd".into())));
        assert!(p.prompt.is_some()); // the app closes it once the folder exists
        let s = draw(&mut p, &v);
        assert!((0..20).any(|y| s.row_text(y).contains("› Acd")));
        p.prompt_key(&key("esc"));
        assert!(p.prompt.is_none());
        p.open_prompt(PromptKind::Trash { folder: false, key: "Home".into() }, "Move?", "");
        assert_eq!(p.prompt_key(&key("x")), None);
        assert_eq!(
            p.prompt_key(&key("y")),
            Some((PromptKind::Trash { folder: false, key: "Home".into() }, String::new()))
        );
    }

    fn vim_pane(text: &str) -> EditorPane {
        let mut p = EditorPane::new(Arc::new(Theme::default()), 92, true);
        p.load("Home", text);
        p.resize(0, 60, 20);
        p.message.clear();
        p
    }

    #[test]
    fn vim_modes_show_in_the_status_bar_and_cursor() {
        let (_d, v) = vault();
        let mut p = vim_pane("hello");
        assert!(draw(&mut p, &v).row_text(19).contains(" NORMAL "));
        assert_eq!(p.cursor_shape(), 2); // block
        keys(&mut p, &v, &["i"]);
        assert!(draw(&mut p, &v).row_text(19).contains(" INSERT "));
        assert_eq!(p.cursor_shape(), 5); // bar
        keys(&mut p, &v, &["esc", "v", "l"]);
        assert!(draw(&mut p, &v).row_text(19).contains(" VISUAL "));
        let s = draw(&mut p, &v);
        let tx = p.text_x() as usize;
        let sel = s.rows[2][tx..tx + 3].iter().filter(|(_, st)| st.bg == Theme::default().selection).count();
        assert_eq!(sel, 2); // visual mode covers the character under the cursor too
        keys(&mut p, &v, &["esc", ":", "w"]);
        let s = draw(&mut p, &v);
        let status = s.row_text(19);
        assert!(status.contains(" NORMAL ") && status.trim_end().ends_with(":w"), "{status:?}");
        assert_eq!(p.draw(&mut Surface::new(0, 0, 60, 20, Style::default()), &v).map(|c| c.1), Some(19));
    }

    #[test]
    fn vim_normal_mode_types_nothing_and_autocomplete_waits_for_insert() {
        let (_d, v) = vault();
        let mut p = vim_pane("");
        typed(&mut p, &v, "[["); // normal mode: commands, not text
        assert!(p.doc.text().is_empty() && p.completion.is_none());
        keys(&mut p, &v, &["i"]);
        typed(&mut p, &v, "[[cri");
        assert!(p.completion.is_some());
        keys(&mut p, &v, &["esc"]);
        assert!(p.completion.is_none() && p.vim.as_ref().unwrap().mode == Mode::Normal);
        assert_eq!(p.doc.text(), "[[cri]]");
    }

    #[test]
    fn the_focused_pane_shows_even_with_a_message() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        p.mode = "files".into();
        p.flash("Saved");
        let status = draw(&mut p, &v).row_text(19);
        assert!(status.contains(" FILES ") && status.contains("Saved"), "{status:?}");
    }

    #[test]
    fn header_shows_folder_and_unsaved_dot() {
        let (_d, v) = vault();
        let mut p = EditorPane::new(Arc::new(Theme::default()), 92, false);
        p.load("Books/Dune", "x");
        p.resize(0, 60, 10);
        p.doc.insert("y");
        assert!(draw(&mut p, &v).row_text(0).contains("Books / Dune ●"));
    }

    #[test]
    fn code_blocks_selection_and_wrapping_render() {
        let (_d, v) = vault();
        let text = format!("```\ncode\n```\n{}", "word ".repeat(40));
        let mut p = pane_sized(&v, &text, (0, 0), 40, 20);
        p.doc.move_to((1, 0), false);
        p.doc.move_to((3, 10), true);
        let s = draw(&mut p, &v);
        assert_eq!(s.row_text(3).trim(), "code");
        assert!((0..20).filter(|&y| s.row_text(y).contains("word")).count() > 1); // soft-wrapped
        let selected: Vec<_> = s.rows[3].iter().filter(|(ch, _)| *ch == 'c').map(|(_, st)| st.bg).collect();
        assert!(!selected.is_empty() && selected[0] != s.rows[3][0].1.bg);
    }

    #[test]
    fn transparent_cells_leave_the_background_to_the_terminal() {
        let (_d, v) = vault();
        let t = Theme { transparent: true, status_bar: None, ..Theme::default() };
        let mut p = EditorPane::new(Arc::new(t), 92, false);
        p.load("Home", "# Home\n\n`code` and [[x]]\n");
        p.resize(0, 50, 10);
        let s = draw(&mut p, &v);
        let bgs: Vec<_> = s.rows.iter().flatten().map(|(_, st)| st.bg).collect();
        assert!(bgs.contains(&None) && !bgs.contains(&Some(Theme::default().background)));
        assert_eq!(s.rows[9][0].1.bg, None); // status bar: "none" = the window background
        let y = (0..10).find(|&y| s.row_text(y).contains("and [[x]]")).unwrap();
        let code = s.rows[y].iter().find(|(ch, _)| *ch == 'c').unwrap().1;
        assert_eq!(code.bg, Theme::default().code_background); // highlights keep their colour
    }

    #[test]
    fn multibyte_text_keeps_cursor_and_columns_right() {
        let (_d, v) = vault();
        let mut p = pane(&v, "日本語 é", (0, 0));
        keys(&mut p, &v, &["end"]);
        let s = draw(&mut p, &v);
        assert!(s.row_text(19).contains("Col 6"));
        assert_eq!(p.cursor_xy, Some((p.text_x() + 8, 2)));
    }
}
