//! Keys and the mouse: the app's command table, focus and pane switching, the hold-Esc
//! cheatsheet, and routing everything else to the graph, the file tree or the editor.

use crate::clock;
use crate::config::ViewMode;
use crate::graph::is_unresolved;
use crate::kitty::{Event, Mouse, osc52_copy};
use crate::pane::{Action, Choice, Copied, Found, Out, PromptKind};
use crate::vault::note_name;
use crate::vim;

use super::{App, Focus};

/// s: holding Esc this long shows the cheatsheet
pub const HOLD: f64 = 0.4;

/// s: without key release events, a held Esc shows up as repeats at least this close together
pub(super) const REPEAT_GAP: f64 = 0.15;

/// The cheatsheet: hidden, shown while Esc is held, or open until a key (F1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    Closed,
    Held,
    Open,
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
    /// the rendered side, next to the raw text
    Preview,
}

/// The app's own shortcuts (the editor's keys are the pane's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Open,
    /// search the text of every note
    Grep,
    NewNote,
    Keys,
    Rename,
    Graph,
    Files,
    Picture,
    Record,
    Save,
    Back,
    Forward,
    Follow,
    View,
    Utf8,
    Find,
}

/// The app shortcut for `key`. With vim on they use cmd, like a Mac app, and every ctrl key
/// belongs to vim (ctrl+o jumps back, ctrl+e scrolls, ctrl+w switches panes...), but two keys
/// lethyn's vim has no use for are app keys either way: ctrl+f finds in the note (there is no
/// vim page down) and ctrl+t searches every note (vim would pop the tag stack). kitty keeps
/// cmd+n, cmd+w, cmd+t, cmd+q and cmd+enter for itself, so new note is cmd+shift+n.
fn command(key: &str, vim: bool) -> Option<Command> {
    use Command::*;
    let both = match key {
        "f1" => Some(Keys),
        "f2" => Some(Rename),
        "f3" => Some(View),
        "f4" => Some(Utf8),
        "f5" => Some(Picture),
        "f6" => Some(Record),
        "f12" | "alt+enter" => Some(Follow),
        "ctrl+f" => Some(Find),
        "ctrl+t" => Some(Grep),
        _ => None,
    };
    both.or(if vim {
        match key {
            "super+p" | "super+o" => Some(Open),
            "shift+super+n" => Some(NewNote),
            "super+/" => Some(Keys), // shift+cmd+/ is kitty's own
            "super+g" => Some(Graph),
            "super+e" => Some(Files),
            "super+s" => Some(Save),
            "super+[" => Some(Back),
            "super+]" => Some(Forward),
            _ => None,
        }
    } else {
        match key {
            "ctrl+p" | "ctrl+o" => Some(Open),
            "ctrl+n" => Some(NewNote),
            "ctrl+/" | "ctrl+?" => Some(Keys),
            "ctrl+g" => Some(Graph),
            "ctrl+e" | "ctrl+shift+e" => Some(Files),
            "ctrl+s" => Some(Save),
            "ctrl+alt+left" | "ctrl+-" => Some(Back),
            "ctrl+alt+right" | "ctrl+shift+-" | "ctrl+_" => Some(Forward),
            "ctrl+enter" | "ctrl+]" => Some(Follow),
            "ctrl+r" => Some(View),
            _ => None,
        }
    })
}

impl App {
    /// A key, repeat, release or paste from the terminal. Returns false to quit.
    ///
    /// Esc is held back until it is released: a tap does what Esc does, holding it shows the
    /// cheatsheet until it is let go. Another key while Esc is down counts the Esc as a tap.
    pub fn on_event(&mut self, ev: &Event) -> bool {
        let now = clock::now();
        match ev {
            Event::Release(k) if k == "esc" => {
                if self.esc_down.take().is_some() {
                    if self.sheet == Sheet::Held {
                        self.sheet = Sheet::Closed;
                    } else {
                        return self.on_key(&Event::Key("esc".into()));
                    }
                }
                true
            }
            Event::Release(_) => true,
            Event::Repeat(k) if k == "esc" => true,
            Event::Repeat(k) => self.on_event(&Event::Key(k.clone())),
            Event::Key(k) if k == "esc" => {
                if self.sheet == Sheet::Open {
                    self.sheet = Sheet::Closed;
                    return true;
                }
                if self.key_events {
                    self.esc_down = Some(now);
                    return true;
                }
                // No release events: a held Esc arrives as a quick run of Escs.
                self.esc_run = if now - self.last_esc < REPEAT_GAP { self.esc_run + 1 } else { 1 };
                self.last_esc = now;
                if self.esc_run >= 3 {
                    self.sheet = Sheet::Held;
                    return true;
                }
                if self.sheet == Sheet::Held {
                    return true;
                }
                self.on_key(ev)
            }
            _ => {
                if self.esc_down.take().is_some() && self.sheet != Sheet::Held {
                    self.on_key(&Event::Key("esc".into())); // Esc tapped, then this key before Esc came up
                }
                if self.sheet != Sheet::Closed {
                    self.sheet = Sheet::Closed; // any key closes the sheet
                    return true;
                }
                self.on_key(ev)
            }
        }
    }

    /// A key or paste from the user. With vim, a key goes into the macro being recorded, and a
    /// macro it plays (`@a`) runs here, its keys taking the same way as typed ones. Returns false
    /// to quit.
    pub fn on_key(&mut self, ev: &Event) -> bool {
        let go_on = self.key_and_macro(ev);
        self.relayout(); // a box opened or closed: a narrow window's drawer makes way for it
        go_on
    }

    fn key_and_macro(&mut self, ev: &Event) -> bool {
        if let (Event::Key(k), Some(v)) = (ev, self.pane.vim.as_mut()) {
            v.typed(k);
        }
        if !self.key(ev) {
            return false;
        }
        if let Some(v) = self.pane.vim.as_mut() {
            v.take_failed();
        }
        // A macro that plays one plays it in its place (vim's typeahead); one that never fails
        // and plays itself stops after MACRO_MAX keys.
        // The whole macro undoes as one step.
        if self.macro_keys.is_empty() {
            return true;
        }
        self.pane.doc.hold(true);
        let mut played = 0;
        while let Some(k) = self.macro_keys.pop_front() {
            played += 1;
            if played > vim::MACRO_MAX {
                self.macro_keys.clear();
                self.pane.flash("Macro stopped: too many keys");
                break;
            }
            if !self.key(&Event::Key(k)) {
                return false;
            }
            if self.pane.vim.as_mut().is_some_and(|v| v.take_failed()) {
                self.macro_keys.clear(); // a key failed: the macro stops, as in vim
            }
        }
        self.pane.doc.hold(false);
        if !self.pane.vim.as_ref().is_some_and(|v| matches!(v.mode, vim::Mode::Insert | vim::Mode::Replace)) {
            self.pane.doc.end_group();
        }
        true
    }

    fn key(&mut self, ev: &Event) -> bool {
        let key = match ev {
            Event::Key(k) => k.as_str(),
            _ => "",
        };
        if key == "ctrl+q" {
            return false;
        }
        if self.pane.prompt.as_ref().is_some_and(|p| p.notice()) && !matches!(key, "enter" | "esc") {
            self.pane.prompt = None; // a notice: any other key closes it, and does what it does
        }
        if self.pane.prompt.is_some() {
            if let Some((kind, input)) = self.pane.prompt_key(ev) {
                self.answer(kind, &input);
            }
            return true;
        }
        if self.pane.picker.is_some() {
            if let Some(view) = self.pane.picker_key(ev) {
                self.set_view(view);
            }
            return true;
        }
        if self.pane.find.is_some() {
            self.pane.find_key(ev);
            return true;
        }
        if self.pane.switcher.is_some() {
            match self.pane.switcher_key(&self.vault, ev) {
                Some(Choice::Open(nid)) => self.open(&nid, true),
                Some(Choice::Create(name)) => self.create(&name),
                None => {}
            }
            return true;
        }
        if self.pane.grep.is_some() {
            if let Some(found) = self.pane.grep_key(&self.vault, ev) {
                self.go_to_found(found);
            }
            return true;
        }
        if self.pane_prefix {
            self.pane_prefix = false;
            if let Some(c) = key.chars().next().filter(|_| key.len() == 1) {
                self.switch_pane(c);
            }
            return true;
        }
        let cmd = command(key, self.pane.vim.is_some());
        match cmd {
            Some(Command::Open | Command::NewNote) => {
                self.set_focus(Focus::Editor);
                self.pane.open_switcher(&self.vault, cmd == Some(Command::NewNote));
                return true;
            }
            Some(Command::Grep) => {
                self.set_focus(Focus::Editor);
                self.pane.open_grep(&self.vault);
                return true;
            }
            Some(Command::Keys) => {
                self.sheet = Sheet::Open;
                return true;
            }
            Some(Command::Rename) => {
                if let Some(note) = self.pane.note.clone() {
                    let title = format!("Rename “{}”", note_name(&note));
                    let kind = PromptKind::Rename { folder: false, key: note.clone() };
                    self.pane.open_prompt(kind, &title, note_name(&note));
                }
                return true;
            }
            Some(Command::Graph) => {
                self.set_focus(if self.focus == Focus::Graph { Focus::Editor } else { Focus::Graph });
                return true;
            }
            Some(Command::Files) => {
                self.set_focus(if self.focus == Focus::Files { Focus::Editor } else { Focus::Files });
                return true;
            }
            Some(Command::Picture) => {
                self.export_picture();
                return true;
            }
            Some(Command::Record) => {
                self.toggle_recording();
                return true;
            }
            Some(Command::View) => {
                self.set_focus(Focus::Editor);
                self.pane.open_picker();
                return true;
            }
            Some(Command::Save) => {
                self.save_now();
                return true;
            }
            Some(Command::Utf8) => {
                self.ask_utf8("");
                return true;
            }
            Some(Command::Find) => {
                self.set_focus(Focus::Editor);
                self.pane.open_find(&self.vault);
                return true;
            }
            Some(Command::Back) => {
                self.go(-1);
                return true;
            }
            Some(Command::Forward) => {
                self.go(1);
                return true;
            }
            Some(Command::Follow) | None => {}
        }
        match key {
            _ if self.focus == Focus::Graph => self.graph_key(ev),
            _ if self.focus == Focus::Files => self.files_key(ev),
            _ if cmd == Some(Command::Follow) => self.follow_at_cursor(),
            _ => {
                for out in self.pane.on_key(&self.vault, ev) {
                    match out {
                        Out::Copied(copied) => {
                            self.clipboard_out.extend(osc52_copy(&self.pane.clipboard));
                            // ctrl+c quits in most terminal apps; say what happened instead
                            self.pane.flash(match copied {
                                Copied::Selection => "Copied",
                                Copied::Line => "Copied the line · ctrl+q quits",
                            });
                        }
                        Out::Vim(action) => {
                            if !self.vim_action(action) {
                                return false;
                            }
                        }
                    }
                }
            }
        }
        true
    }

    /// Carry out what a vim key asked for. Returns false to quit.
    fn vim_action(&mut self, action: vim::Action) -> bool {
        match action {
            vim::Action::Save => self.save_now(),
            // vim's way to change the encoding a file is written in (and here, write it)
            vim::Action::Encoding(name) if matches!(name.to_lowercase().as_str(), "utf-8" | "utf8") => {
                match self.save_as_utf8() {
                    Ok(msg) => self.pane.flash(&msg),
                    Err(e) => self.save_failed(&e),
                }
            }
            vim::Action::Encoding(name) => {
                self.pane.flash(&format!("Can't save as {name}: a note stays in its encoding, or becomes UTF-8"))
            }
            vim::Action::Quit | vim::Action::SaveQuit => return false, // quitting always saves
            vim::Action::Open(name) => match self.vault.resolve(&name) {
                Some(nid) => self.open(&nid, true),
                None => self.create(&name),
            },
            vim::Action::Rename(name) => {
                if let Some(note) = self.pane.note.clone() {
                    self.answer(PromptKind::Rename { folder: false, key: note }, &name);
                    if let Some(p) = self.pane.prompt.take() {
                        self.pane.flash(&p.error); // :rename has no box to show an error in
                    }
                }
            }
            vim::Action::Follow => self.follow_at_cursor(),
            vim::Action::GoMark { note, mark, line } => {
                self.open(&note, true);
                if self.pane.note.as_deref() == Some(note.as_str()) {
                    self.pane.go_to_mark(&self.vault, mark, line);
                } else {
                    self.pane.flash("Mark not set"); // its note is gone
                    if let Some(v) = self.pane.vim.as_mut() {
                        v.lost_mark(mark);
                    }
                }
            }
            vim::Action::Back => self.go(-1),
            vim::Action::Forward => self.go(1),
            vim::Action::Pane(c) => self.switch_pane(c),
            vim::Action::Yanked => self.clipboard_out.extend(osc52_copy(&self.pane.clipboard)),
            vim::Action::View(name) if name.is_empty() => self.pane.open_picker(),
            vim::Action::View(name) => match ViewMode::from_name(&name) {
                Some(view) => self.set_view(view),
                None => self.pane.flash(&format!("No view “{name}”: {}", ViewMode::names())),
            },
            vim::Action::Play(keys) => {
                for k in keys.into_iter().rev() {
                    self.macro_keys.push_front(k);
                }
            }
            vim::Action::Scroll(_) | vim::Action::Message(_) => {}
        }
        true
    }

    /// Open the note of a ctrl+t hit, through the history (back returns), at the match.
    fn go_to_found(&mut self, found: Found) {
        self.open(&found.note, true);
        if self.pane.note.as_deref() == Some(found.note.as_str()) {
            self.pane.land(found.pos, &found.query);
        }
    }

    /// ctrl+w h j k l: the pane in that direction (files are left and below the graph).
    fn switch_pane(&mut self, dir: char) {
        let to = match (self.focus, dir) {
            (_, 'l') => Focus::Editor,
            (Focus::Editor, 'h') | (Focus::Graph, 'j') => Focus::Files,
            (Focus::Files, 'k') => Focus::Graph,
            (Focus::Editor, 'w') => Focus::Files,
            (Focus::Files, 'w') => Focus::Graph,
            (Focus::Graph, 'w') => Focus::Editor,
            (f, _) => f,
        };
        self.set_focus(to);
    }

    fn graph_key(&mut self, ev: &Event) {
        let Event::Key(key) = ev else { return };
        if key == "ctrl+w" && self.pane.vim.is_some() {
            self.pane_prefix = true;
            return;
        }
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
            "a" => self.start_timelapse(), // Obsidian's "animate": the graph grows again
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
        if key == "ctrl+w" && self.pane.vim.is_some() {
            self.pane_prefix = true;
            return;
        }
        if matches!(key.as_str(), "a" | "A" | "r" | "d" | "f2" | "delete") {
            let op = match key.as_str() {
                "f2" => 'r',
                "delete" => 'd',
                k => k.chars().next().unwrap(),
            };
            return self.ask(op);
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
        self.relayout(); // a narrow window opens the graph and files as a drawer
    }

    /// Show Markdown another way; side by side changes the layout.
    pub fn set_view(&mut self, view: ViewMode) {
        self.pane.set_view(view);
        self.layout(self.cols, self.rows);
    }

    pub fn region(&self, col: i32, row: i32) -> Region {
        if self.left_on && (self.left_x..self.left_x + self.graph_cols).contains(&col) && row < self.left_h {
            return if row < self.graph_rows {
                Region::Graph
            } else if row == self.graph_rows {
                Region::Rows
            } else {
                Region::Files
            };
        }
        if self.left_on && !self.drawer && col == self.graph_cols {
            return Region::Cols;
        }
        match self.pane.preview {
            Some((x, _)) if col >= x => Region::Preview,
            _ => Region::Editor,
        }
    }

    /// col/row: cell under the pointer; gx/gy: pointer in graph render pixels.
    pub fn on_mouse(&mut self, m: Mouse, col: i32, row: i32, gx: i32, gy: i32) {
        self.mouse(m, col, row, gx, gy);
        self.relayout();
    }

    fn mouse(&mut self, m: Mouse, col: i32, row: i32, gx: i32, gy: i32) {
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
        if self.sheet != Sheet::Closed {
            if m.press && !m.motion {
                self.sheet = Sheet::Closed; // a click closes the sheet, and does nothing else
            }
            return;
        }
        if m.press && !m.motion && m.wheel == 0 {
            self.pane.close_find(); // a click leaves the cursor where the find took it
        }
        if m.press && !m.motion && (m.button == 8 || m.button == 9) {
            // mouse back / forward buttons
            return self.go(if m.button == 8 { -1 } else { 1 });
        }
        if let Some(divider) = self.dragging {
            if m.motion && divider == Region::Cols {
                let share = (col as f64 + 0.5) / self.cols.max(1) as f64;
                if self.pane.view == ViewMode::Split {
                    self.side_split = share;
                } else {
                    self.split = share;
                }
            } else if m.motion {
                self.vsplit = (row as f64 + 0.5) / self.left_h.max(1) as f64;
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
        if !matches!(region, Region::Editor | Region::Preview) {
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
            Region::Editor | Region::Preview => {
                if click && self.focus != Focus::Editor {
                    self.set_focus(Focus::Editor);
                }
                let action = match (region, self.pane.preview) {
                    (Region::Preview, Some((x, _))) => self.pane.on_preview_mouse(&self.vault, m, col - x, row),
                    _ => self.pane.on_mouse(&self.vault, m, col - self.pane.x0, row),
                };
                match action {
                    Some(Action::Back) => self.go(-1),
                    Some(Action::Forward) => self.go(1),
                    Some(Action::Follow) => self.follow_at_cursor(),
                    Some(Action::Choose(Choice::Open(nid))) => self.open(&nid, true),
                    Some(Action::Choose(Choice::Create(name))) => self.create(&name),
                    Some(Action::View(view)) => self.set_view(view),
                    Some(Action::Found(found)) => self.go_to_found(found),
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
                } else if (2..self.rows - 1).contains(&row) && p.switcher.is_none() && p.grep.is_none() {
                    "text"
                } else {
                    "default"
                }
            }
            Region::Preview => {
                if self.pane.hover_link.is_some() || self.pane.over_task(col, row) {
                    "pointer"
                } else {
                    "default"
                }
            }
        }
    }
}
