//! The editor pane: the note being edited, its scrolling, and the keys and mouse that edit it.
//! Drawing is in draw.rs, the switcher, link completion and prompts in popups.rs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::clock;
use crate::config::ViewMode;
use crate::editor::{Document, EditKind, Pos, col_at_x, prev_boundary, row_of, text_width, wrap, wrap_until};
use crate::kitty::{Event, Mouse};
use crate::markdown::{BlockState, Blocks, Kind, TableRow, View, heading_text, line_view, link_at};
use crate::screen::Style;
use crate::theme::Theme;
use crate::vault::Vault;
use crate::vim::{self, Mode, Vim};

mod draw;
mod find_bar;
mod grep;
mod popups;

use draw::styles;
pub use grep::{Found, Grep};
pub use popups::{Choice, Completion, Prompt, PromptKind, Switcher};

const SCROLLOFF: usize = 2;

/// What a click or key in the pane asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Back,
    Forward,
    Follow,
    Choose(Choice),
    /// a view picked from the F3 picker
    View(ViewMode),
    /// a hit picked in the ctrl+t search
    Found(Found),
}

/// What a key in the editor asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    Copied(Copied),
    Vim(vim::Action),
}

/// A text row on screen: a wrapped row [a, b) of line `li` as it was drawn.
struct Row {
    li: usize,
    a: usize,
    b: usize,
    view: Rc<View>,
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
    /// ctrl+t: the search in every note's text, while open
    pub grep: Option<Grep>,
    /// its query and highlighted row when it was closed, for the next time it opens
    grep_last: (String, usize),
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
    /// the text rows on screen, top to bottom
    rows: Vec<Row>,
    /// side by side: where the rendered side is (x, width), while it shows
    pub preview: Option<(i32, i32)>,
    /// its text rows on screen, and the column its text starts at (in its own surface)
    preview_rows: Vec<Row>,
    preview_x: i32,
    /// F3's view picker, while open: the highlighted view, and where its first item was drawn (x, y, w)
    pub picker: Option<usize>,
    picker_rect: (i32, i32, i32),
    pub cursor_xy: Option<(i32, i32)>,
    /// how Markdown is shown
    pub view: ViewMode,
    /// per-line block states and tables: (document id, splices caught up with, blocks)
    states: RefCell<(u64, u64, Blocks)>,
    /// word counts: (document id, splices caught up with, words per line, words); a big note is
    /// not recounted every frame, only the lines edited
    words: RefCell<(u64, u64, Vec<usize>, usize)>,
    doc_id: u64,
    pub dragging: bool,
    /// time, cell and position of the last click, for double clicks
    last_click: (f64, (i32, i32), Pos),
    pub clipboard: String,
    /// vim's marks of the notes opened before, for when they open again
    marks: HashMap<String, HashMap<char, Pos>>,
    /// the find bar (ctrl+f), while it is open
    pub find: Option<find_bar::Find>,
    /// the find bar's last search, without vim (with vim, it is vim's)
    last_find: String,
    /// a search being typed after vim's `/` or `?`
    typing: Option<find_bar::Typing>,
    /// the matches of the last query looked for: (query, (document id, version), matches)
    found: RefCell<Option<find_bar::Found>>,
}

static LIST_ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*([-*+]|\d+[.)])\s").unwrap());

const NO_CLICK: (f64, (i32, i32), Pos) = (0.0, (-1, -1), (0, 0));

impl EditorPane {
    pub fn new(theme: Arc<Theme>, max_width: usize, vim: bool, view: ViewMode) -> EditorPane {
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
            grep: None,
            grep_last: (String::new(), 0),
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
            preview: None,
            preview_rows: vec![],
            preview_x: 0,
            picker: None,
            picker_rect: (0, 0, 0),
            cursor_xy: None,
            view,
            states: RefCell::new((u64::MAX, 0, Blocks::new(&[]))),
            words: RefCell::new((u64::MAX, 0, vec![], 0)),
            doc_id: 0,
            dragging: false,
            last_click: NO_CLICK,
            clipboard: String::new(),
            marks: HashMap::new(),
            find: None,
            last_find: String::new(),
            typing: None,
            found: RefCell::new(None),
        }
    }

    // --- document ----------------------------------------------------------------------
    pub fn load(&mut self, note: &str, text: &str) {
        if let Some(old) = self.note.replace(note.into()) {
            self.marks.insert(old, std::mem::take(&mut self.doc.marks));
        }
        self.doc = Document::new(text);
        self.doc.marks = self.marks.remove(note).unwrap_or_default(); // (clamped to the text when used)
        self.doc_id += 1;
        self.saved_text = text.into();
        (self.top, self.follow) = ((0, 0), true);
        (self.completion, self.dismissed) = (None, None);
        (self.find, self.typing) = (None, None);
        if text.starts_with("# ") {
            // land below the title, like a fresh Obsidian tab
            self.doc.move_to((2.min(self.doc.lines.len() - 1), 0), false);
            self.doc.end(false, 1 << 30);
        }
        if let Some(v) = self.vim.as_mut() {
            v.reset();
            v.enter_note(&mut self.doc, note);
            v.settle(&mut self.doc);
        }
    }

    /// A note was renamed (or moved): its vim marks go with it.
    pub fn renamed(&mut self, old: &str, new: &str) {
        if let Some(marks) = self.marks.remove(old) {
            self.marks.insert(new.to_string(), marks);
        }
        if let Some(v) = self.vim.as_mut() {
            v.renamed(old, new);
        }
    }

    /// Vim's `'A`: the note mark A is in was opened; go to the mark.
    pub fn go_to_mark(&mut self, vault: &Vault, mark: char, line: bool) {
        for k in [if line { "'" } else { "`" }, &mark.to_string()] {
            self.vim_key(vault, k);
        }
    }

    /// Vim's normal, visual or command-line mode (not inserting text).
    pub fn vim_command_mode(&self) -> bool {
        self.vim.as_ref().is_some_and(|v| v.mode != Mode::Insert || v.cmdline.is_some())
    }

    /// The terminal cursor shape: a block in vim's normal mode, a blinking bar when typing, a
    /// blinking underline when typing over text (vim's replace mode).
    pub fn cursor_shape(&self) -> u8 {
        match self.vim.as_ref() {
            _ if self.find.is_some() => 5,
            Some(v) if v.cmdline.is_some() => 5,
            Some(v) if v.mode == Mode::Replace => 3,
            Some(v) if v.mode != Mode::Insert => 2,
            _ => 5,
        }
    }

    /// Put the cursor at `p` and scroll it into view.
    pub fn go_to(&mut self, p: Pos) {
        self.doc.move_to(p, false);
        if let Some(v) = self.vim.as_mut() {
            v.settle(&mut self.doc);
        }
        self.follow = true;
    }

    /// A hit of the ctrl+t search was opened: the cursor goes to it, with the line in the middle
    /// of the pane. In vim, `''` goes back, and `n` goes on to the next match.
    pub fn land(&mut self, p: Pos, query: &str) {
        if let Some(v) = self.vim.as_mut() {
            self.doc.marks.insert('\'', self.doc.cur);
            v.set_search(query);
        }
        self.go_to(p);
        self.scroll_cursor('z');
    }

    /// Put the cursor on the heading with this text (ignoring case), at the top of the pane.
    /// Returns false when the note has no such heading.
    pub fn jump_to_heading(&mut self, heading: &str) -> bool {
        let want = heading.trim().to_lowercase();
        let found = (0..self.doc.lines.len()).find(|&i| {
            self.state(i) == BlockState::Plain
                && heading_text(&self.doc.lines[i]).is_some_and(|h| h.to_lowercase() == want)
        });
        let Some(r) = found else { return false };
        self.doc.move_to((r, self.doc.lines[r].len()), false);
        if let Some(v) = self.vim.as_mut() {
            v.settle(&mut self.doc);
        }
        self.scroll_cursor('t');
        true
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

    /// A box is open over the text: the switcher, the text search, a question, the views.
    pub fn popup_open(&self) -> bool {
        self.prompt.is_some() || self.switcher.is_some() || self.picker.is_some() || self.grep.is_some()
    }

    pub fn dirty(&self) -> bool {
        !self.doc.text_is(&self.saved_text)
    }

    /// Show Markdown another way (F3 goes to the next view).
    pub fn set_view(&mut self, view: ViewMode) {
        self.view = view;
        self.follow = true;
        self.flash(&format!("View: {} · F3 to change", view.label()));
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
        // at least 8 cells, but never wider than the pane
        (self.w - 6).clamp(8, self.max_width.max(8) as i32).min(self.w.max(1)) as usize
    }

    pub fn text_x(&self) -> i32 {
        (self.w - self.text_w() as i32).div_euclid(2)
    }

    pub fn text_rows(&self) -> usize {
        (self.h - 3).max(1) as usize // header, spacer, status
    }

    /// How many words the note has.
    fn word_count(&self) -> usize {
        let count = |l: &String| l.split_whitespace().count();
        let mut w = self.words.borrow_mut();
        let (id, splices, per_line, total) = &mut *w;
        if (*id, *splices) != (self.doc_id, self.doc.splices) {
            match self.doc.changed_since(*splices).filter(|_| *id == self.doc_id) {
                Some(c) => {
                    let old_hi = (c.hi as isize - c.delta) as usize;
                    let new: Vec<usize> = self.doc.lines[c.lo..c.hi].iter().map(count).collect();
                    *total = *total + new.iter().sum::<usize>() - per_line[c.lo..old_hi].iter().sum::<usize>();
                    per_line.splice(c.lo..old_hi, new);
                }
                None => {
                    *per_line = self.doc.lines.iter().map(count).collect();
                    *total = per_line.iter().sum();
                }
            }
            (*id, *splices) = (self.doc_id, self.doc.splices);
        }
        *total
    }

    /// The block states (code, front matter, tables...) and tables of the lines, up to date.
    fn blocks(&self) -> std::cell::RefMut<'_, Blocks> {
        let mut b = self.states.borrow_mut();
        // Keyed by the document too: every newly opened note starts again at no splices.
        let (id, splices, blocks) = &mut *b;
        if (*id, *splices) != (self.doc_id, self.doc.splices) {
            match self.doc.changed_since(*splices).filter(|_| *id == self.doc_id) {
                Some(c) => blocks.update(&self.doc.lines, c),
                None => *blocks = Blocks::new(&self.doc.lines),
            }
            (*id, *splices) = (self.doc_id, self.doc.splices);
        }
        std::cell::RefMut::map(b, |b| &mut b.2)
    }

    /// The block state (code, front matter, table...) of line `li`.
    fn state(&self, li: usize) -> BlockState {
        self.blocks().states[li]
    }

    /// The table line `li` is in, if any.
    fn table(&self, li: usize) -> Option<TableRow> {
        self.blocks().tables[li].clone()
    }

    /// Whether line `li` shows its source: always in the raw view, in live preview only the
    /// line being edited, or the whole table it is in (so its columns don't jump while typing).
    fn revealed(&self, li: usize) -> bool {
        let cur = self.doc.cur.0;
        let same_table = || match (self.table(li), self.table(cur)) {
            (Some(a), Some(b)) => Rc::ptr_eq(&a.table, &b.table),
            _ => false,
        };
        self.view != ViewMode::Live || (self.focused && (li == cur || same_table()))
    }

    /// Line `li` as it is shown: in the text, or on the rendered side (`rendered`) where every
    /// line is rendered. `resolved(target)` says whether a link target exists.
    /// `cells` (when given) is how much of a rendered line is needed: the rest is left out.
    fn view_with(
        &self,
        li: usize,
        rendered: bool,
        room: usize,
        cells: Option<usize>,
        resolved: &mut dyn FnMut(&str) -> bool,
    ) -> Rc<View> {
        let (line, state) = (&self.doc.lines[li], self.state(li));
        let rendered = rendered || !self.revealed(li);
        line_view(line, state, rendered, self.table(li).as_ref(), room, cells.filter(|_| rendered), resolved)
    }

    /// Line `li` as it is shown, for layout.
    fn view(&self, li: usize) -> Rc<View> {
        self.view_with(li, false, self.text_w(), None, &mut |_| true)
    }

    fn rows_of(&self, li: usize) -> usize {
        // a line's source needs no highlighting to be laid out
        if self.revealed(li) {
            return wrap(&self.doc.lines[li], self.text_w()).len();
        }
        wrap(&self.view(li).text, self.text_w()).len()
    }

    /// The first rows of line `li` as shown: until `enough(starts)` (all if it never is), and
    /// whether they are all. A long line is wrapped only as far as it is looked at.
    fn rows_until(&self, li: usize, enough: &dyn Fn(&[usize]) -> bool) -> (Vec<usize>, bool) {
        if self.revealed(li) {
            return wrap_until(&self.doc.lines[li], self.text_w(), enough);
        }
        wrap_until(&self.view(li).text, self.text_w(), enough)
    }

    /// Whether line `li` has a row `k`.
    fn has_row(&self, li: usize, k: usize) -> bool {
        self.rows_until(li, &|s| s.len() > k).0.len() > k
    }

    fn advance(&self, at: (usize, usize), n: isize) -> (usize, usize) {
        self.advance_by(at, n).0
    }

    /// The row `n` rows down (up when negative) from `(li, sub)`, and how many it went.
    fn advance_by(&self, (mut li, mut sub): (usize, usize), n: isize) -> ((usize, usize), isize) {
        let lines = self.doc.lines.len();
        // A position from before the text changed (e.g. reloaded shorter) starts at its line's top.
        if li >= lines {
            (li, sub) = (lines - 1, 0);
        }
        if !self.has_row(li, sub) {
            sub = 0;
        }
        let mut went = 0;
        // going down asks for the rows of a line only as far as it goes
        let ahead = |li: usize, k: usize| self.rows_until(li, &|s| s.len() > k + n.unsigned_abs());
        let (mut starts, mut done) = ahead(li, sub + 1);
        while went < n {
            if sub + 1 >= starts.len() && !done {
                (starts, done) = ahead(li, sub + 1);
            }
            if sub + 1 < starts.len() {
                sub += 1;
            } else if li + 1 < lines {
                (li, sub) = (li + 1, 0);
                (starts, done) = ahead(li, 1);
            } else {
                break;
            }
            went += 1;
        }
        while went > n {
            if sub > 0 {
                sub -= 1;
            } else if li > 0 {
                li -= 1;
                sub = self.rows_of(li) - 1;
            } else {
                break;
            }
            went -= 1;
        }
        ((li, sub), went)
    }

    fn cursor_vrow(&self) -> (usize, usize) {
        self.vrow_of(self.doc.cur)
    }

    /// The wrapped row a place in the text is on: (line, row in it).
    fn vrow_of(&self, (r, c): Pos) -> (usize, usize) {
        let view = self.view(r);
        let c = view.to_text(c);
        let (starts, _) = wrap_until(&view.text, self.text_w(), &|s| s.last().is_some_and(|&l| l > c));
        (r, row_of(&starts, c))
    }

    /// Scroll to keep `p` in view, `SCROLLOFF` rows from the edges.
    fn scroll_to(&mut self, p: Pos) {
        let h = self.text_rows();
        let margin = SCROLLOFF.min((h - 1) / 2);
        let cur = self.vrow_of(p);
        self.top = self.top.min(self.advance(cur, -(margin as isize)));
        self.top = self.top.max(self.advance(cur, -((h - 1 - margin) as isize)));
        self.clamp_top();
    }

    fn clamp_top(&mut self) {
        let r = self.doc.lines.len() - 1;
        let third = (self.text_rows() / 3) as isize;
        // the end shows a third of the way down at most; going down from the top tells (and
        // wraps a long line only as far as the screen shows it)
        if self.top.0 > r || self.advance_by(self.top, third).1 < third {
            let last = (r, self.rows_of(r) - 1);
            self.top = self.top.min(self.advance(last, -third));
        }
        if self.top.0 >= self.doc.lines.len() || !self.has_row(self.top.0, self.top.1) {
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
        self.pos_in(&self.rows, self.text_x(), col, row)
    }

    /// Document position under a cell of text drawn as `rows` from column `tx`.
    fn pos_in(&self, rows: &[Row], tx: i32, col: i32, row: i32) -> Pos {
        if rows.is_empty() {
            return self.doc.cur;
        }
        if row < 2 {
            let first = &rows[0];
            let line = &self.doc.lines[first.li.min(self.doc.lines.len() - 1)];
            return if self.top != (0, 0) { (first.li, first.view.to_source(first.a, line.len())) } else { (0, 0) };
        }
        let Some((row, at)) = hit(rows, tx, col, row) else {
            let r = self.doc.lines.len() - 1;
            return (r, self.doc.lines[r].len());
        };
        let line = &self.doc.lines[row.li.min(self.doc.lines.len() - 1)];
        (row.li, row.view.to_source(at, line.len()))
    }

    /// Tick or untick the task box at `p` (its `[`), leaving the cursor where it is.
    fn toggle_task(&mut self, (r, c): Pos) {
        let done = matches!(self.doc.lines[r].as_bytes().get(c + 1), Some(b'x' | b'X'));
        let (cur, anchor) = (self.doc.cur, self.doc.anchor);
        self.doc.replace((r, c + 1), (r, c + 2), if done { " " } else { "x" }, EditKind::Other);
        (self.doc.cur, self.doc.anchor) = (cur, anchor);
    }

    // --- input ---------------------------------------------------------------------------

    /// Editing keys. Returns what the app should do: copy to the clipboard, or a vim command.
    pub fn on_key(&mut self, vault: &Vault, ev: &Event) -> Vec<Out> {
        self.follow = true;
        self.last_click = NO_CLICK; // a key between two clicks: not a double-click
        let key = match ev {
            Event::Paste(text) if self.vim.as_ref().is_some_and(|v| v.mode == Mode::Replace) => {
                self.vim.as_mut().unwrap().paste(&mut self.doc, text);
                return vec![];
            }
            Event::Paste(text) => {
                // a link's name is one line: lines pasted into one keep the link whole
                let text = if self.open_link().is_some() && text.contains(['\n', '\r']) {
                    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
                } else {
                    text.clone()
                };
                self.doc.insert(&text);
                self.update_completion(vault);
                return vec![];
            }
            Event::Key(k) => k.as_str(),
            _ => return vec![],
        };
        if self.vim.as_ref().is_some_and(|v| v.mode == Mode::Replace && v.cmdline.is_none()) {
            // vim's replace mode: the keys that move the cursor in insert mode move it here too
            let from = self.doc.cur;
            if self.move_key(key, false) {
                self.vim.as_mut().unwrap().replace_moved(&mut self.doc, from);
                return vec![];
            }
        }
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
        if self.doc.selection().is_none()
            && let Some((_, end)) = self.open_link()
        {
            match key {
                // a name has no brackets: `[[` in a link would only nest it
                "[" => return vec![],
                // the link is done (nothing to complete, or an alias or heading closed the popup): step out
                "enter" => {
                    self.doc.move_to((self.doc.cur.0, end + 2), false);
                    self.update_completion(vault);
                    return vec![];
                }
                _ => {}
            }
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
            _ => {
                if !self.move_key(&base, sel) {
                    self.follow = false;
                }
            }
        }
        self.update_completion(vault);
        result
    }

    /// A key that moves the cursor (`select`: and selects, with shift). Returns false for any
    /// other key.
    fn move_key(&mut self, key: &str, select: bool) -> bool {
        let tw = self.text_w();
        let doc = &mut self.doc;
        match key {
            "left" | "ctrl+left" | "alt+left" | "alt+b" => doc.left(select, key != "left"),
            "right" | "ctrl+right" | "alt+right" | "alt+f" => doc.right(select, key != "right"),
            "up" => doc.vertical(-1, tw, select),
            "down" => doc.vertical(1, tw, select),
            "home" | "super+left" => doc.home(select, tw),
            "end" | "super+right" => doc.end(select, tw),
            "ctrl+home" | "super+up" => doc.doc_start(select),
            "ctrl+end" | "super+down" => doc.doc_end(select),
            "pageup" | "pagedown" => {
                let step = self.text_rows() as isize - 2;
                let step = if key == "pageup" { -step } else { step };
                self.doc.vertical(step, tw, select);
                self.top = self.advance(self.top, step);
            }
            _ => return false,
        }
        true
    }

    /// A key in vim's normal, visual or command-line mode.
    fn vim_key(&mut self, vault: &Vault, key: &str) -> Vec<Out> {
        if matches!(key, "ctrl+e" | "ctrl+y") && self.vim.as_ref().is_some_and(|v| v.cmdline.is_none()) {
            self.scroll(if key == "ctrl+e" { 1 } else { -1 }); // the view moves, the cursor stays
            return vec![];
        }
        let page = self.text_rows();
        let wrap = self.text_w();
        let v = self.vim.as_mut().unwrap();
        v.wrap = wrap;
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
        self.after_vim_key(key);
        out
    }

    /// Mouse inside the pane (col/row relative to it).
    pub fn on_mouse(&mut self, vault: &Vault, m: Mouse, col: i32, row: i32) -> Option<Action> {
        if m.wheel != 0 && self.grep.is_some() {
            self.grep_wheel(m.wheel as i32);
            return None;
        }
        if m.wheel != 0 {
            self.last_click = NO_CLICK; // other text is under the mouse now
            self.scroll(-3 * m.wheel as isize);
            return None;
        }
        if self.picker.is_some() {
            if m.press && !m.motion && m.button == 0 {
                return self.picker_click(col, row).map(Action::View);
            }
            return None;
        }
        if self.switcher.is_some() {
            if m.press && !m.motion && m.button == 0 {
                return self.switcher_click(vault, col, row).map(Action::Choose);
            }
            return None;
        }
        if self.grep.is_some() {
            if m.press && !m.motion && m.button == 0 {
                return self.grep_click(vault, col, row).map(Action::Found);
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
            if !m.shift
                && let Some(task) = task_at(&self.rows, self.text_x(), col, row)
            {
                self.toggle_task(task);
                return None;
            }
            // By cell: the first click shows the line's source, which moves the text under the mouse.
            if now - self.last_click.0 < 0.35 && self.last_click.1 == (col, row) {
                self.doc.select_word(self.last_click.2);
                self.last_click = NO_CLICK;
            } else {
                self.doc.move_to(p, m.shift);
                self.last_click = (now, (col, row), p);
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
        on_text(&self.rows, self.text_x(), col, row)
    }

    /// The mouse on the rendered side, next to the raw text (col/row relative to it): the wheel
    /// scrolls both, a click puts the raw cursor there, ctrl+click follows a link, and a click on
    /// a task box ticks it.
    pub fn on_preview_mouse(&mut self, vault: &Vault, m: Mouse, col: i32, row: i32) -> Option<Action> {
        if m.wheel != 0 && self.grep.is_some() {
            self.grep_wheel(m.wheel as i32);
            return None;
        }
        if m.wheel != 0 {
            self.scroll(-3 * m.wheel as isize);
            return None;
        }
        if self.picker.is_some() && m.press && !m.motion {
            self.picker = None; // a click elsewhere closes it
        }
        if self.grep.is_some() && m.press && !m.motion {
            self.close_grep(); // a click elsewhere closes it
            return None;
        }
        if self.switcher.is_some() || self.prompt.is_some() || self.picker.is_some() {
            return None;
        }
        let tx = self.preview_x;
        if m.motion {
            self.hover_link = None;
            if on_text(&self.preview_rows, tx, col, row) {
                let (r, c) = self.pos_in(&self.preview_rows, tx, col, row);
                self.hover_link = link_at(&self.doc.lines[r], c);
            }
            return None;
        }
        if !(m.press && m.button == 0) {
            return None;
        }
        if !m.shift
            && let Some(task) = task_at(&self.preview_rows, tx, col, row)
        {
            self.toggle_task(task);
            return None;
        }
        let p = self.pos_in(&self.preview_rows, tx, col, row);
        self.doc.move_to(p, m.shift);
        self.follow = true;
        if let Some(v) = self.vim.as_mut() {
            v.settle(&mut self.doc);
        }
        self.update_completion(vault);
        (m.ctrl || m.alt).then_some(Action::Follow)
    }

    /// Whether a window cell is on a task box of the rendered side.
    pub fn over_task(&self, col: i32, row: i32) -> bool {
        self.preview.is_some_and(|(x, _)| task_at(&self.preview_rows, self.preview_x, col - x, row).is_some())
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

/// The drawn row under a cell of text drawn as `rows` from column `tx`, and the offset in its
/// text closest to the cell.
fn hit(rows: &[Row], tx: i32, col: i32, row: i32) -> Option<(&Row, usize)> {
    let row = rows.get(usize::try_from(row - 2).ok()?)?;
    let text = &row.view.text;
    let end = if row.b == text.len() { row.b } else { prev_boundary(text, row.b).max(row.a) };
    Some((row, col_at_x(text, row.a, end, (col - tx) as i64)))
}

/// The task box `[ ]` under a cell, where rendered text draws it as a box.
fn task_at(rows: &[Row], tx: i32, col: i32, row: i32) -> Option<Pos> {
    let (row, at) = hit(rows, tx, col, row)?;
    let p = row.view.piece_at(at)?;
    let x = tx + text_width(&row.view.text[row.a..p.at.max(row.a)]) as i32;
    let boxed = matches!(p.kind, Kind::Task | Kind::TaskDone) && !p.verbatim && (x..x + 2).contains(&col);
    boxed.then_some((row.li, p.src.0))
}

/// Whether a cell is on the text of a drawn row.
fn on_text(rows: &[Row], tx: i32, col: i32, row: i32) -> bool {
    let Some(r) = usize::try_from(row - 2).ok().and_then(|i| rows.get(i)) else { return false };
    tx <= col && col < tx + text_width(&r.view.text[r.a..r.b]) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Surface;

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
        let mut p = EditorPane::new(Arc::new(Theme::default()), 92, false, ViewMode::Raw);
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
    fn live_preview_renders_all_but_the_cursor_line() {
        let (_d, v) = vault();
        let mut p = pane(&v, "**a** [[Home]]\n**b** [[Home]]", (0, 0));
        p.view = ViewMode::Live;
        let s = draw(&mut p, &v);
        assert!(s.row_text(2).contains("**a** [[Home]]") && s.row_text(3).contains("b Home"));
        assert_eq!(p.pos_at(p.text_x() + 2, 3), (1, 8)); // the rendered link's H, in the source
        p.focused = false; // the graph or the files have the keyboard
        let s = draw(&mut p, &v);
        assert!(s.row_text(2).contains("a Home"));
    }

    #[test]
    fn jump_to_heading_puts_it_at_the_top() {
        let (_d, v) = vault();
        let lines = "line\n".repeat(40);
        let text = format!("[[#Far away]]\n{lines}## Far Away\n{lines}```\n## Far away\n```");
        let mut p = pane(&v, &text, (0, 3));
        assert!(p.jump_to_heading("far away"));
        assert_eq!((p.doc.cur, p.top), ((41, 11), (41, 0)));
        assert!(!p.jump_to_heading("Nowhere"));
    }

    #[test]
    fn live_preview_shows_a_table_as_typed_while_the_cursor_is_in_it() {
        let (_d, v) = vault();
        let mut p = pane(&v, "x\n| a | b |\n|---|--:|\n| **c** | 1 |", (0, 0));
        p.view = ViewMode::Live;
        let s = draw(&mut p, &v);
        assert_eq!([s.row_text(3).trim(), s.row_text(4).trim(), s.row_text(5).trim()], ["a │ b", "──┼──", "c │ 1"]);
        p.doc.move_to((3, 0), false); // on one row: the whole table shows its source
        let s = draw(&mut p, &v);
        assert_eq!([s.row_text(3).trim(), s.row_text(5).trim()], ["| a | b |", "| **c** | 1 |"]);
    }

    #[test]
    fn live_preview_lays_out_the_text_as_shown() {
        let (_d, v) = vault();
        let mut p = pane_sized(&v, "x\n[[Home|abcdefghij]]", (0, 0), 20, 10);
        p.view = ViewMode::Live;
        assert_eq!(p.text_w(), 14);
        assert_eq!(p.rows_of(1), 1); // "abcdefghij"
        p.doc.move_to((1, 0), false);
        assert_eq!(p.rows_of(1), 2); // its 19-character source
    }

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

    #[test]
    fn enter_in_a_link_steps_out_of_it_instead_of_splitting_it() {
        let (_d, v) = vault();
        for (typing, file) in [("[[Crim|al", "[[Crim|al]]"), ("[[Crimson Garden#", "[[Crimson Garden#]]")] {
            let mut p = pane(&v, "", (0, 0));
            typed(&mut p, &v, typing);
            assert!(p.completion.is_none(), "{typing}");
            keys(&mut p, &v, &["enter"]);
            assert_eq!((p.doc.text().as_str(), p.doc.cur), (file, (0, file.len())), "{typing}");
            keys(&mut p, &v, &["enter"]); // out of the link, enter is a new line again
            assert_eq!(p.doc.lines.len(), 2);
        }
        // the popup takes enter while it has something to take
        let mut p = pane(&v, "", (0, 0));
        typed(&mut p, &v, "[[crim");
        keys(&mut p, &v, &["enter"]);
        assert_eq!(p.doc.text(), "[[Crimson Garden]]");
    }

    #[test]
    fn a_link_does_not_nest_or_take_a_new_line() {
        let (_d, v) = vault();
        let mut p = pane(&v, "", (0, 0));
        typed(&mut p, &v, "[[[[");
        assert_eq!(p.doc.text(), "[[]]");
        assert_eq!(p.completion.as_ref().unwrap().start, (0, 2));
        p.on_key(&v, &Event::Paste("one\n  two \r\n\nthree\n".into()));
        assert_eq!((p.doc.text().as_str(), p.doc.cur), ("[[one two three]]", (0, 15)));
        // outside a link, a paste keeps its lines and brackets work as ever
        let mut p = pane(&v, "", (0, 0));
        p.on_key(&v, &Event::Paste("a\nb [".into()));
        typed(&mut p, &v, "[");
        assert_eq!(p.doc.text(), "a\nb [[]]");
        p.on_key(&v, &Event::Paste("x\ny".into()));
        assert_eq!(p.doc.text(), "a\nb [[x y]]");
    }

    #[test]
    fn a_long_message_keeps_the_name_it_is_about() {
        use super::draw::{fit_input, fit_message};
        let msg = "Changed on disk: that version is “Home (conflict 2026-12-22 110013)” · your edits stay";
        assert_eq!(fit_message(msg, 100), msg);
        assert_eq!(
            fit_message(msg, 80),
            "Changed on disk: that version is “Home (conflic…12-22 110013)” · your edits stay"
        );
        assert_eq!(fit_message(msg, 58), "Changed on disk: that version is “Home (confl…-22 110013)”");
        assert_eq!(fit_message(msg, 40), "Changed on disk: that version is “Home…");
        assert_eq!(fit_message("Saved /a/long/path/to/a/file.png", 12), "Saved /a/lo…");
        // the end cut after a whole word, where that keeps most of the room
        assert_eq!(fit_message("“Home” is UTF-8 already", 18), "“Home” is UTF-8…");
        assert_eq!(fit_message("hold Esc for all keys", 17), "hold Esc for all…");
        assert_eq!(fit_message("hold Esc for all keys", 18), "hold Esc for all…");
        assert_eq!(fit_message("Created “日本語のとても長い名前のノート”", 30), "Created “日本語のと…のノート”");
        assert_eq!(fit_input("a long query", 20), "a long query");
        assert_eq!(fit_input("a long query", 8), "…g query");
        assert_eq!(fit_input("日本語のノート", 6), "…ート");

        // in a 60-column pane, the status bar shows it whole but for the name's middle
        let (_d, v) = vault();
        let mut p = pane_sized(&v, "", (0, 0), 60, 20);
        p.flash(msg);
        let status = draw(&mut p, &v).row_text(19);
        assert_eq!(status.trim_end(), " Changed on disk: that version is “Home (confl…-22 110013)”", "{status}");
        (p.mode, p.message_t) = ("graph".into(), clock::now());
        let status = draw(&mut p, &v).row_text(19);
        assert!(
            status.contains(" GRAPH  Changed on disk: that version is “Home") && status.contains("110013)”"),
            "{status}"
        );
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

    /// Typing in a very long line reads it again only around the edit, in every view: a key
    /// costs the same in a line of a megabyte as in one of a few kilobytes.
    #[test]
    fn typing_in_a_long_line_reads_only_around_the_edit() {
        let (_d, v) = vault();
        let words = "lorem ipsum dolor sit amet, a [[Link]] with **bold** and `code` and *it* plus 日本語 text. ";
        let line = words.repeat(300_000 / words.len());
        for view in ViewMode::ALL {
            for at in [0, line.len() / 2, line.len()] {
                let mut p = pane_sized(&v, &format!("# Long\n\n{line}\n\n{line}"), (2, at), 80, 24);
                p.set_view(view);
                crate::editor::READ.set(0);
                for _ in 0..10 {
                    typed(&mut p, &v, "Q");
                    draw(&mut p, &v);
                }
                let read = crate::editor::READ.get();
                assert!(read < 10 * 20_000, "{view:?} at {at}: read {read} bytes for 10 keys");
                let s = draw(&mut p, &v);
                assert!((0..24).any(|y| s.row_text(y).contains("QQQQQQQQQQ")), "{view:?} at {at}");
            }
        }
    }

    #[test]
    fn status_bar_word_count_follows_edits_and_notes() {
        let (_d, v) = vault();
        let mut p = pane(&v, "one two", (0, 7));
        p.message.clear();
        assert!(draw(&mut p, &v).row_text(19).contains("2 words"));
        typed(&mut p, &v, " three");
        p.message.clear();
        assert!(draw(&mut p, &v).row_text(19).contains("3 words"));
        p.load("Other", "solo");
        p.message.clear();
        assert!(draw(&mut p, &v).row_text(19).contains("1 word "));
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
        let mut p = EditorPane::new(Arc::new(Theme::default()), 92, true, ViewMode::Raw);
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
        keys(&mut p, &v, &["esc", "q", "a", "R"]);
        let status = draw(&mut p, &v).row_text(19);
        assert!(status.contains(" REPLACE  recording @a "), "{status:?}");
        assert_eq!(p.cursor_shape(), 3); // underline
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
        let mut p = EditorPane::new(Arc::new(Theme::default()), 92, false, ViewMode::Raw);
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
        let mut p = EditorPane::new(Arc::new(t), 92, false, ViewMode::Raw);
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

    fn find_keys(p: &mut EditorPane, v: &Vault, ks: &[&str]) {
        for k in ks {
            p.find_key(&key(k));
            draw(p, v);
        }
    }

    #[test]
    fn find_bar_keys() {
        let (_d, v) = vault();
        let mut p = pane(&v, "foo one\nbar Foo\nlast foo", (1, 0));
        p.open_find(&v);
        assert!(draw(&mut p, &v).row_text(19).contains(" FIND "));
        find_keys(&mut p, &v, &["f", "o", "o"]);
        assert_eq!(p.doc.cur, (1, 4)); // the next match from where the find began
        find_keys(&mut p, &v, &["down", "down"]);
        let s = draw(&mut p, &v);
        assert_eq!(p.doc.cur, (0, 0));
        assert!(s.row_text(19).contains("1 of 3 · from the top"), "{}", s.row_text(19));
        find_keys(&mut p, &v, &["up"]);
        assert!(draw(&mut p, &v).row_text(19).contains("3 of 3 · from the bottom"));
        find_keys(&mut p, &v, &["shift+enter"]); // the one before, and close
        assert_eq!((p.doc.cur, p.find.is_none()), ((1, 4), true));
        // again, with the last search selected: typing replaces it, backspace clears it
        p.open_find(&v);
        assert_eq!((p.find.as_ref().unwrap().query.as_str(), p.doc.cur), ("foo", (2, 5)));
        find_keys(&mut p, &v, &["b"]);
        assert_eq!((p.find.as_ref().unwrap().query.as_str(), p.doc.cur), ("b", (1, 0)));
        find_keys(&mut p, &v, &["esc"]); // back where it began
        assert_eq!((p.doc.cur, p.find.is_none()), ((1, 4), true));
        p.open_find(&v);
        find_keys(&mut p, &v, &["backspace"]);
        assert_eq!(p.find.as_ref().unwrap().query, "");
        find_keys(&mut p, &v, &["ctrl+f"]); // empty: the last search again
        assert_eq!(p.find.as_ref().unwrap().query, "foo");
        find_keys(&mut p, &v, &["z", "enter"]); // nothing found: the cursor stays
        assert_eq!((p.doc.cur, p.message.as_str()), ((1, 4), "Not found: z"));
        // a selection comes back with esc
        p.doc.move_to((0, 0), false);
        p.doc.move_to((0, 3), true);
        p.open_find(&v);
        find_keys(&mut p, &v, &["o", "n", "e", "esc"]);
        assert_eq!(p.doc.selection(), Some(((0, 0), (0, 3))));
        // a paste takes the place of the last search, its first line
        p.open_find(&v);
        p.find_key(&Event::Paste("bar\r\nmore".into()));
        assert_eq!((p.find.as_ref().unwrap().query.as_str(), p.doc.cur), ("bar", (1, 0)));
    }

    /// The note can change on disk while a search is being typed: what it found was in the old text.
    #[test]
    fn a_search_open_while_the_text_changes_on_disk() {
        let (_d, v) = vault();
        let mut p = pane(&v, "日本 foo", (0, 0));
        p.doc.move_to((0, 0), false);
        p.doc.move_to((0, 3), true);
        p.open_find(&v);
        find_keys(&mut p, &v, &["f", "o", "o"]);
        p.replace_text("日日日日");
        draw(&mut p, &v);
        find_keys(&mut p, &v, &["esc"]);
        assert_eq!((p.doc.cur, p.doc.anchor), ((0, 3), Some((0, 0))));
        let mut p = vim_pane("日本 foo");
        for k in ["/", "f", "o", "o"] {
            p.on_key(&v, &key(k));
        }
        draw(&mut p, &v);
        p.replace_text("日日日日");
        assert!(draw(&mut p, &v).row_text(19).contains("No match"));
    }

    #[test]
    fn vim_slash_shows_where_it_goes_and_esc_scrolls_back() {
        let (_d, v) = vault();
        let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let mut p = vim_pane(&text);
        draw(&mut p, &v);
        for k in ["/", "1", "5", "0"] {
            p.on_key(&v, &key(k));
        }
        let s = draw(&mut p, &v);
        assert_eq!(p.doc.cur, (0, 0)); // the cursor waits for enter
        assert!(p.top.0 > 100 && (2..19).any(|y| s.row_text(y).contains("line 150")));
        assert!(s.row_text(19).contains("1 of 1"));
        p.on_key(&v, &key("esc"));
        draw(&mut p, &v);
        assert_eq!((p.top, p.doc.cur), ((0, 0), (0, 0)));
        for k in ["/", "1", "5", "0", "enter"] {
            p.on_key(&v, &key(k));
        }
        let s = draw(&mut p, &v);
        assert_eq!(p.doc.cur, (150, 5));
        assert!(s.row_text(19).contains("/150 1 of 1"), "{}", s.row_text(19));
        p.on_key(&v, &key("x")); // an edit puts the matches out
        assert!(!draw(&mut p, &v).row_text(19).contains("/150"));
    }

    /// The find bar's work for a key has a limit: matches are counted up to find::MAX, a longer
    /// query reads only the lines the one before it was found in, and the rows on screen are
    /// looked at for theirs, not the whole line they are in.
    #[test]
    fn finding_reads_only_so_much_for_a_key() {
        let (_d, v) = vault();
        let text: String = (0..100_000).map(|i| format!("line {i} has some words\n")).collect();
        let mut p = pane_sized(&v, &text, (50_000, 0), 80, 24);
        p.open_find(&v);
        for c in "line 99999".chars() {
            crate::editor::READ.set(0);
            find_keys(&mut p, &v, &[&c.to_string()]);
            let read = crate::editor::READ.get();
            assert!(read < text.len() + 50_000, "{c:?}: read {read} bytes");
        }
        assert!(draw(&mut p, &v).row_text(23).contains("1 of 1") && p.doc.cur == (99_999, 0));
        crate::editor::READ.set(0);
        find_keys(&mut p, &v, &[" ", "h"]); // only the line found is read again
        let read = crate::editor::READ.get();
        assert!(read < 20_000, "read {read}");
        assert_eq!(p.doc.cur, (99_999, 0));

        let line = "the quick brown fox jumps. ".repeat(40_000); // a megabyte
        let mut p = pane_sized(&v, &format!("# Long\n\n{line}\n\nend fox"), (2, line.len() / 2), 80, 24);
        p.open_find(&v);
        for c in ["f", "o", "x"] {
            crate::editor::READ.set(0);
            find_keys(&mut p, &v, &[c]);
            let read = crate::editor::READ.get();
            assert!(read < line.len() / 2 + 100_000, "{c:?}: read {read} bytes");
        }
        let s = draw(&mut p, &v);
        assert!(s.row_text(23).contains("1000+ matches"), "{}", s.row_text(23));
        let t = Theme::default();
        let lit = (2..23).filter(|&y| s.rows[y as usize].iter().any(|c| c.1.bg == t.search_match)).count();
        assert!(lit > 15, "matches on {lit} rows");
        crate::editor::READ.set(0);
        draw(&mut p, &v); // drawing reads what shows
        assert!(crate::editor::READ.get() < 50_000, "{}", crate::editor::READ.get());
    }
}
