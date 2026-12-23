//! The overlays on the editor: the quick switcher, [[link]] completion, the one-line prompts
//! (new note, rename, trash) and the view picker.

use std::sync::LazyLock;

use regex::Regex;

use crate::config::ViewMode;
use crate::editor::{EditKind, Pos, text_width};
use crate::kitty::Event;
use crate::screen::{Style, Surface};
use crate::vault::Vault;

use super::EditorPane;
use super::draw::{fit_end, fit_input, fit_message};

/// A box over the text is this wide at least, in a pane that has the room.
const BOX_MIN_W: i32 = 24;

/// The last word and the spaces after it, for alt+backspace in a one-line input.
pub(super) static LAST_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\S*\s*$").unwrap());

/// What a switcher choice asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Open(String),
    Create(String),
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
    /// a file was written: enter opens it, any other key closes the box
    Saved(std::path::PathBuf),
    /// save a note as UTF-8 instead of the encoding its file is in (asks y/n); `why` says which
    /// encoding that is, or what it lacks
    Utf8 {
        key: String,
        why: String,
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
        matches!(self.kind, PromptKind::Trash { .. } | PromptKind::Utf8 { .. })
    }

    /// A yes/no prompt's answers, and what to know before giving one.
    fn choices(&self) -> (String, String) {
        match &self.kind {
            PromptKind::Utf8 { why, .. } => ("y save it as UTF-8 · n keep it".into(), why.clone()),
            _ => ("y move it · n keep it".into(), "links to it will show as unresolved".into()),
        }
    }

    /// Only says something (the input is the message), and takes no typing.
    pub fn notice(&self) -> bool {
        matches!(self.kind, PromptKind::Saved(_))
    }
}

impl EditorPane {
    /// The `[[link]]` the cursor is in, between its `[[` and `]]` on the same line: where its
    /// name starts and where the `]]` is.
    pub(super) fn open_link(&self) -> Option<(usize, usize)> {
        let (r, c) = self.doc.cur;
        let line = &self.doc.lines[r];
        let start = line[..c].rfind("[[")? + 2;
        let end = c + line[c..].find("]]")?;
        (!line[start..end].contains(['[', ']'])).then_some((start, end))
    }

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

    /// The vault changed: drop popup and switcher entries, and vim's marks, of notes that are gone,
    /// and search the notes again.
    pub fn forget_missing(&mut self, vault: &Vault) {
        self.marks.retain(|note, _| vault.notes.contains_key(note));
        if let Some(v) = self.vim.as_mut() {
            v.forget(|note| vault.notes.contains_key(note));
        }
        if let Some(comp) = self.completion.as_mut() {
            comp.items.retain(|i| i.is_empty() || vault.notes.contains_key(i));
            if comp.items.is_empty() {
                comp.items.push(String::new());
            }
            comp.sel = comp.sel.min(comp.items.len() - 1);
        }
        self.restart_grep(vault, true);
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

    /// A box that tells something: `message` under `title`.
    pub fn open_notice(&mut self, kind: PromptKind, title: &str, message: &str) {
        self.open_prompt(kind, title, message);
    }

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
        if p.notice() {
            if key == "enter" {
                return Some((p.kind.clone(), String::new()));
            }
            self.prompt = None;
            return None;
        }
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

    // --- the view picker (F3) ----------------------------------------------------------------
    /// F3: pick how Markdown shows, starting on the view after this one (so F3 enter switches).
    pub fn open_picker(&mut self) {
        let next = ViewMode::ALL.iter().position(|&m| m == self.view.next()).unwrap_or(0);
        (self.picker, self.switcher, self.completion) = (Some(next), None, None);
    }

    /// A key while the picker is open. Returns the view picked, if one was.
    pub fn picker_key(&mut self, ev: &Event) -> Option<ViewMode> {
        let (Event::Key(key), Some(sel)) = (ev, self.picker) else { return None };
        let n = ViewMode::ALL.len();
        let pick = match key.as_str() {
            "enter" | " " => Some(sel),
            "esc" => {
                self.picker = None;
                None
            }
            "down" | "tab" | "j" | "f3" | "ctrl+r" => {
                self.picker = Some((sel + 1) % n);
                None
            }
            "up" | "shift+tab" | "k" => {
                self.picker = Some((sel + n - 1) % n);
                None
            }
            k => k.parse::<usize>().ok().filter(|d| (1..=n).contains(d)).map(|d| d - 1),
        };
        pick.map(|i| {
            self.picker = None;
            ViewMode::ALL[i]
        })
    }

    /// A click while the picker is open: on a view picks it, anywhere else closes the picker.
    pub fn picker_click(&mut self, col: i32, row: i32) -> Option<ViewMode> {
        let (x, y, w) = self.picker_rect;
        let i = row - y;
        if (x..x + w).contains(&col) && (0..ViewMode::ALL.len() as i32).contains(&i) {
            self.picker = None;
            return Some(ViewMode::ALL[i as usize]);
        }
        self.picker = None;
        None
    }

    pub(super) fn draw_picker(&mut self, s: &mut Surface) {
        let Some(sel) = self.picker else { return };
        let t = self.theme.clone();
        let w = self.box_w(44);
        let (x, y) = ((self.w - w).div_euclid(2), 2);
        let right = Some(x + w - 2);
        self.draw_box(s, x, y, w, ViewMode::ALL.len() as i32 + 3);
        let end = s.put(x + 2, y + 1, "View", Style::new(t.accent, t.panel).bold(true), right);
        let hint = "1 2 3 · enter";
        let hx = x + w - 2 - text_width(hint) as i32;
        if hx >= end + 2 {
            s.put(hx, y + 1, hint, Style::new(t.faint, t.panel), right);
        }
        for (i, &m) in ViewMode::ALL.iter().enumerate() {
            let yy = y + 2 + i as i32;
            let st = Style::new(t.foreground, if i == sel { t.panel_highlight } else { t.panel });
            s.fill(x + 1, yy, w - 2, st, ' ');
            s.put(x + 2, yy, &(i + 1).to_string(), st.fg(t.muted), right);
            let end = s.put(x + 4, yy, m.title(), st, right);
            let ax = (x + 18).max(end + 1);
            if ax + text_width(m.about()) as i32 <= x + w - 4 {
                s.put(ax, yy, m.about(), st.fg(t.muted), None); // whole, or not in a narrow box
            }
            if m == self.view {
                s.put(x + w - 3, yy, "✓", st.fg(t.accent), right);
            }
        }
        self.picker_rect = (x, y + 2, w);
    }

    /// A box's width: up to `max` columns with room around it, but in a narrow pane at least
    /// BOX_MIN_W columns, or the whole pane.
    pub(super) fn box_w(&self, max: i32) -> i32 {
        (self.w - 4).min(max).max(self.w.min(BOX_MIN_W))
    }

    fn draw_box(&self, s: &mut Surface, x: i32, y: i32, w: i32, h: i32) {
        for i in 0..h {
            s.fill(x, y + i, w, Style::new(self.theme.foreground, self.theme.panel), ' ');
        }
    }

    pub(super) fn draw_switcher(&mut self, s: &mut Surface) -> (i32, i32) {
        let w = self.box_w(72);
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
            // a long query shows its end, where the typing is
            let query = fit_input(&sw.query, (x + w - 3 - cx).max(1) as usize);
            s.put(cx, y + 1, &query, Style::new(t.foreground, t.panel), Some(x + w - 2))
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
                let label = format!("+ Create “{}”", sw.query.trim());
                // the key for it on the right, like a folder, when the label fits beside it
                let hint = "shift+enter";
                let hx = x + w - 3 - text_width(hint) as i32;
                let with_hint = !sw.create_first && x + 3 + text_width(&label) as i32 + 2 <= hx;
                let right = if with_hint { hx - 2 } else { x + w - 3 };
                s.put(x + 3, yy, &fit_message(&label, (right - x - 3).max(0) as usize), st.fg(t.link), None);
                if with_hint {
                    s.put(hx, yy, hint, st.fg(t.muted), None);
                }
                continue;
            }
            let (folder, name) = nid.rsplit_once('/').unwrap_or(("", nid));
            let nx = s.put(x + 3, yy, &fit_end(name, (w - 6).max(0) as usize), st, None);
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

    pub(super) fn draw_completion(&mut self, s: &mut Surface, vault: &Vault) {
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
                s.put(
                    x + 1,
                    yy,
                    &fit_message(&text, (w - 2).max(0) as usize),
                    st.fg(if hi { t.link } else { t.muted }),
                    None,
                );
            } else {
                s.put(x + 1, yy, &fit_end(vault.notes[nid].name(), (w - 2).max(0) as usize), st, None);
            }
        }
    }

    /// Returns the cursor cell, where the box takes typing.
    pub(super) fn draw_prompt(&mut self, s: &mut Surface) -> Option<(i32, i32)> {
        let t = self.theme.clone();
        let p = self.prompt.as_ref().unwrap();
        let w = self.box_w(64);
        let (x, y) = ((self.w - w).div_euclid(2), 2);
        self.draw_box(s, x, y, w, 5);
        let right = x + w - 2;
        let title = fit_message(&p.title, (right - x - 2).max(0) as usize); // the name's middle goes first
        s.put(x + 2, y + 1, &title, Style::new(t.accent, t.panel).bold(true), None);
        if p.notice() {
            s.put_fit(x + 2, y + 2, &p.input, Style::new(t.foreground, t.panel), right);
            let (msg, color) = if p.error.is_empty() {
                ("enter: open it · esc: close", t.muted)
            } else {
                (p.error.as_str(), t.recording)
            };
            s.put(x + 2, y + 3, &fit_message(msg, (right - x - 2).max(0) as usize), Style::new(color, t.panel), None);
            return None;
        }
        let (choices, about) = p.choices();
        let cursor = if p.confirm() {
            s.put(x + 2, y + 2, &choices, Style::new(t.foreground, t.panel), Some(right))
        } else {
            let cx = s.put(x + 2, y + 2, "› ", Style::new(t.accent, t.panel).bold(true), None);
            let input = fit_input(&p.input, (right - 1 - cx).max(1) as usize); // its end, where the typing is
            s.put(cx, y + 2, &input, Style::new(t.foreground, t.panel), Some(right))
        };
        let (msg, color) = if p.error.is_empty() {
            (if p.confirm() { about.as_str() } else { "enter: ok · esc: cancel" }, t.muted)
        } else {
            (p.error.as_str(), t.recording)
        };
        s.put(x + 2, y + 3, &fit_message(msg, (right - x - 2).max(0) as usize), Style::new(color, t.panel), None);
        Some((cursor.min(right), y + 2))
    }
}
