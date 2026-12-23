//! Drawing the editor pane: header, soft-wrapped Markdown text, selection and status bar.

use std::collections::HashMap;

use crate::clock;
use crate::editor::{Pos, Widths, text_width, wrap_until};
use crate::markdown::{BlockState, Kind, View, fit_width};
use crate::plural;
use crate::screen::{Style, Surface};
use crate::theme::Theme;
use crate::vault::Vault;
use crate::vim::{self, Mode};

use super::{EditorPane, Row};

/// Markdown span styles (see markdown::highlight) for a theme.
pub(super) fn styles(t: &Theme) -> HashMap<Kind, Style> {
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
        (Kind::LinkHash, s.fg(t.link).underline(true)),
        (Kind::Url, s.fg(t.muted).underline(true)),
        (Kind::Bare, s.fg(t.link).underline(true)),
        (Kind::Bold, s.bold(true).fg(t.bold)),
        (Kind::BoldItalic, s.bold(true).italic(true).fg(t.bold)),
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
        (Kind::Footnote, s.fg(t.link)),
        (Kind::FootnoteDef, s.fg(t.muted)),
        (Kind::TableMark, s.fg(t.faint)),
        (Kind::TableHead, s.bold(true)),
    ])
}

/// A message cut to `room` cells so that it still reads: a “name” in it loses its middle first
/// (keeping at least 12 cells of it), then the clauses after its " · " go, last first, and only
/// then is the end cut off, after a whole word where that keeps most of it.
pub fn fit_message(msg: &str, room: usize) -> String {
    let mut msg = msg;
    loop {
        if text_width(msg) <= room {
            return msg.to_string();
        }
        if let Some(fitted) = elide_name(msg, room) {
            return fitted;
        }
        let name_end = msg.find('”').unwrap_or(0);
        match msg[name_end..].rfind(" · ") {
            Some(i) => msg = &msg[..name_end + i],
            None => break,
        }
    }
    // after the last whole word, when that keeps two thirds of the room (a long path is cut)
    let cut = fit_width(msg, room.saturating_sub(1));
    let word_end = if msg[cut..].starts_with(' ') { Some(cut) } else { msg[..cut].rfind(' ') };
    match word_end {
        Some(i) if text_width(msg[..i].trim_end()) * 3 >= room.saturating_sub(1) * 2 => {
            format!("{}…", msg[..i].trim_end())
        }
        _ => fit_end(msg, room),
    }
}

/// `text` in `room` cells: when it is longer, its start and "…".
pub fn fit_end(text: &str, room: usize) -> String {
    if text_width(text) <= room {
        return text.to_string();
    }
    format!("{}…", text[..fit_width(text, room.saturating_sub(1))].trim_end())
}

/// `msg` with the middle of its “name” replaced by "…" to fit `room` cells, if 12 or more cells
/// of the name are left.
fn elide_name(msg: &str, room: usize) -> Option<String> {
    let open = msg.find('“')? + '“'.len_utf8();
    let close = open + msg[open..].find('”')?;
    let name = &msg[open..close];
    let keep = room.checked_sub(text_width(msg) - text_width(name) + 1).filter(|&k| k >= 12)?;
    let head = &name[..fit_width(name, keep - keep / 2)];
    let tail = &name[tail_start(name, keep / 2)..];
    Some(format!("{}{head}…{tail}{}", &msg[..open], &msg[close..]))
}

/// Where the shortest end of `text` that is `width` cells or less starts (a character cluster
/// is never split).
pub(super) fn tail_start(text: &str, width: usize) -> usize {
    let (mut widths, mut col, mut starts) = (Widths::default(), 0, vec![]);
    for (i, ch) in text.char_indices() {
        let (w, joins) = widths.next(ch);
        if !joins {
            starts.push((i, col));
        }
        col += w;
    }
    starts.into_iter().find(|&(_, before)| col - before <= width).map_or(text.len(), |(i, _)| i)
}

/// What is being typed, in `room` cells: when it is longer, its end (where the typing is) with
/// "…" before it.
pub fn fit_input(text: &str, room: usize) -> String {
    if text_width(text) <= room {
        return text.to_string();
    }
    format!("…{}", &text[tail_start(text, room.saturating_sub(1))..])
}

/// The keys of a focus mode, longest first: the status bar shows the longest that fits.
fn mode_hints(mode: &str) -> &'static [&'static str] {
    match mode {
        "graph" => &[
            "f fit · l labels · c colours · r reheat · a grow · p picture · g gif · esc back",
            "f fit · l labels · c colours · r reheat · esc back",
            "f fit · l labels · esc back",
            "esc back",
        ],
        "files" => &["↑↓ move · enter open · ←→ fold · esc back", "enter open · esc back", "esc back"],
        _ => &[],
    }
}

impl EditorPane {
    /// Draw into `s` (the pane's own surface). Returns the cursor cell, if visible.
    pub fn draw(&mut self, s: &mut Surface, vault: &Vault) -> Option<(i32, i32)> {
        if self.follow {
            self.scroll_to(self.follow_target());
            self.follow = false;
        }
        self.cursor_xy = None;
        self.draw_header(s);
        self.draw_text(s, vault);
        // (in a pane too narrow for what the status bar starts with, the cursor stays in it)
        let cmdline_cursor = self.draw_status(s, vault).map(|(x, y)| (x.clamp(0, (self.w - 1).max(0)), y));
        if self.completion.is_some() {
            self.draw_completion(s, vault);
        }
        if self.picker.is_some() {
            self.draw_picker(s);
            return None;
        }
        if self.switcher.is_some() {
            return Some(self.draw_switcher(s));
        }
        if self.grep.is_some() {
            return Some(self.draw_grep(s));
        }
        if self.prompt.is_some() {
            return self.draw_prompt(s);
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
        let mut path = if folder.is_empty() { String::new() } else { format!("{} / ", folder.replace('/', " / ")) };
        let mut name = name.to_string();
        // in a narrow pane the folders go first ("… / "), then the name's end ("…"); the dot stays
        let room = (self.w - 2 - x - if self.dirty() { 2 } else { 0 }).max(0) as usize;
        if text_width(&path) + text_width(&name) > room {
            path = if !folder.is_empty() && text_width(&name) + 4 <= room { "… / ".into() } else { String::new() };
            name = if room > text_width(&path) { fit_end(&name, room - text_width(&path)) } else { String::new() };
        }
        x = s.put(x, 0, &path, Style::new(t.muted, t.base()), None);
        x = s.put(x, 0, &name, Style::new(t.foreground, t.base()).bold(true), None);
        if self.dirty() {
            s.put(x + 1, 0, "●", Style::new(t.accent, t.base()), Some(self.w - 1));
        }
    }

    fn draw_text(&mut self, s: &mut Surface, vault: &Vault) {
        let (rows, cursor) = self.draw_lines(s, vault, (self.text_x(), self.text_w()), self.top, false);
        (self.rows, self.cursor_xy) = (rows, cursor);
    }

    /// Side by side: every line rendered, from the raw side's first line, and the line being
    /// edited marked in the margin.
    pub fn draw_preview(&mut self, s: &mut Surface, vault: &Vault) {
        let Some((_, w)) = self.preview else { return };
        let t = self.theme.clone();
        let tw = (w - 6).clamp(8, self.max_width.max(8) as i32).min(w.max(1)) as usize;
        let tx = (w - tw as i32).div_euclid(2);
        let (rows, _) = self.draw_lines(s, vault, (tx, tw), (self.top.0, 0), true);
        let mark = Style::new(t.accent, t.base());
        for (y, row) in rows.iter().enumerate() {
            if row.li == self.doc.cur.0 {
                s.put(tx - 2, 2 + y as i32, "▎", mark, None);
            }
        }
        (self.preview_rows, self.preview_x) = (rows, tx);
        s.fill(0, self.h - 1, w, Style::new(t.muted, t.bg(t.status_bar)), ' ');
    }

    /// Lines from `top` down, wrapped at `tw` cells from column `tx`: as the text shows them, or
    /// all rendered. Returns the rows drawn and the cursor's cell, if it was drawn.
    fn draw_lines(
        &self,
        s: &mut Surface,
        vault: &Vault,
        (tx, tw): (i32, usize),
        top: (usize, usize),
        rendered: bool,
    ) -> (Vec<Row>, Option<(i32, i32)>) {
        let right = Some(tx + tw as i32 + 1);
        let mut resolved: HashMap<String, bool> = HashMap::new();
        let mut is_resolved = |t: &str| *resolved.entry(t.to_string()).or_insert_with(|| vault.resolve(t).is_some());
        let sel = match &self.vim {
            Some(v) => v.selection(&self.doc),
            None => self.doc.selection(),
        };
        let (cur_r, cur_c) = self.doc.cur;
        let lit = self.lit();
        let (mut rows, mut cursor) = (vec![], None);
        let (mut row, (mut li, mut sub)) = (2, top);
        let bottom = self.h - 1;
        while row < bottom && li < self.doc.lines.len() {
            let state = self.state(li);
            // the rendered side shows each line from its first row: a long one is rendered only
            // as far as the rows left take
            let cells = rendered.then(|| (bottom - row + 2) as usize * tw);
            let view = self.view_with(li, rendered, tw, cells, &mut is_resolved);
            let text = &view.text;
            // a long line is wrapped only as far as the rows left show it
            let need = sub + (bottom - row) as usize + 1;
            let (starts, all) = wrap_until(text, tw, &|s| s.len() > need);
            // rendered text draws a horizontal rule across the text column
            let rule = view.pieces.first().is_some_and(|p| p.kind == Kind::Hr && !p.verbatim);
            for k in sub..starts.len() {
                if row >= bottom {
                    break;
                }
                let a = starts[k];
                let b = starts.get(k + 1).copied().unwrap_or(text.len());
                let last_row = all && k == starts.len() - 1;
                if state == BlockState::Code {
                    s.fill(tx - 1, row, tw as i32 + 2, self.styles[&Kind::CodeBlock], ' ');
                }
                if rule {
                    s.fill(tx, row, tw as i32, self.styles[&Kind::Hr], '─');
                } else {
                    let mut x = tx;
                    for (lo, hi, p) in view.pieces_in(a, b) {
                        x = s.put(x, row, &text[lo..hi], self.styles[&p.kind], right);
                    }
                }
                if let Some(lit) = &lit {
                    self.draw_matches(s, (tx, row), li, &view, (a, b), lit);
                }
                if let Some(sel) = sel {
                    self.draw_selection(s, (tx, row), li, &view, (a, b), last_row, sel);
                }
                let cur = view.to_text(cur_c);
                if li == cur_r && a <= cur && (cur < b || last_row) {
                    cursor = Some((tx + text_width(&text[a..cur]) as i32, row));
                }
                rows.push(Row { li, a, b, view: view.clone() });
                row += 1;
            }
            (li, sub) = (li + 1, 0);
        }
        (rows, cursor)
    }

    /// The selection's part of a drawn row: [a, b) of line `li` as `view` shows it.
    #[allow(clippy::too_many_arguments)]
    fn draw_selection(
        &self,
        s: &mut Surface,
        (tx, row): (i32, i32),
        li: usize,
        view: &View,
        (a, b): (usize, usize),
        last_row: bool,
        ((r0, c0), (r1, c1)): (Pos, Pos),
    ) {
        if !(r0..=r1).contains(&li) {
            return;
        }
        let text = &view.text;
        let lo = if li == r0 { a.max(view.to_text(c0)) } else { a };
        let hi = if li == r1 { b.min(view.to_text(c1)) } else { b };
        let x0 = tx + text_width(&text[a..lo.min(b).max(a)]) as i32;
        let mut w = if hi > lo { text_width(&text[lo..hi]) as i32 } else { 0 };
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
        if self.find.is_some() {
            return Some(self.draw_find(s, x, y));
        }
        let recent = clock::now() - self.message_t < 4.0 && !self.message.is_empty();
        let hints = mode_hints(&self.mode);
        if !hints.is_empty() {
            // The pane with the keyboard always shows; a message goes beside it.
            let x =
                s.put(x, y, &format!(" {} ", self.mode.to_uppercase()), Style::new(t.badge, t.accent).bold(true), None);
            let room = self.w - x - 2;
            if recent {
                let msg = fit_message(&self.message, (self.w - 1 - (x + 1)).max(0) as usize);
                s.put(x + 1, y, &msg, status.fg(t.foreground), None);
            } else if let Some(hint) = hints.iter().find(|h| text_width(h) as i32 <= room) {
                s.put(x + 1, y, hint, status, None);
            }
            return None;
        }
        if let Some(v) = &self.vim {
            let bg = match v.mode {
                Mode::Insert => t.link,
                Mode::Replace => t.recording,
                Mode::Visual | Mode::VisualLine => t.highlight_background,
                Mode::Normal => t.accent,
            };
            let fg = if matches!(v.mode, Mode::Visual | Mode::VisualLine) { t.highlight } else { t.badge };
            x = s.put(x, y, &format!(" {} ", v.mode.label()), Style::new(fg, bg).bold(true), None) + 1;
            if let Some(name) = vim::recording(v) {
                x = s.put(x, y, &format!("recording @{name}"), status.fg(t.foreground), None) + 1;
            }
            let count = self.search_count();
            if let Some(line) = &v.cmdline {
                // a search being typed: how many matches it has, at the right (shorter, or not
                // at all, when the line would have too little room)
                let mut right = self.w - 1;
                if let Some((count, none)) = &count {
                    let want = (text_width(line) as i32).clamp(1, 8);
                    let short = count.split(" · ").next().unwrap_or_default();
                    let fits = |c: &&str| !c.is_empty() && self.w - 1 - text_width(c) as i32 - 2 - x >= want;
                    if let Some(count) = [count.as_str(), short].into_iter().find(fits) {
                        right -= text_width(count) as i32;
                        s.put(right, y, count, status.fg(if *none { t.recording } else { t.foreground }), None);
                        right -= 2;
                    }
                }
                let end =
                    s.put(x, y, &fit_input(line, (right - x).max(1) as usize), status.fg(t.foreground), Some(right));
                return Some((end, y));
            }
            if let Some((count, _)) = &count {
                // the last search's place in its matches, while the cursor is on one (shorter in
                // a narrow pane)
                let short = count.split(" · ").next().unwrap_or_default();
                if let Some(count) = [count.as_str(), short].into_iter().find(|c| x + (text_width(c) as i32) < self.w) {
                    x = s.put(x, y, count, status, None) + 2;
                }
            }
            let pending = vim::pending(v);
            if !pending.is_empty() {
                x = s.put(x, y, &pending, status.fg(t.foreground), None) + 1;
            }
        }
        let (r, c) = self.doc.cur;
        let words = self.word_count();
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
        let message = fit_message(&self.message, (self.w - 1 - x).max(0) as usize);
        let hints: Vec<&str> = if recent {
            vec![&message]
        } else if self.focused && self.link_under_cursor().is_some() {
            link_hints.iter().map(String::as_str).collect()
        } else if self.vim.is_some() {
            // with vim, the app's shortcuts are on cmd and ctrl is vim's
            vec![
                "cmd+p open · ctrl+t search · cmd+g graph · cmd+e files · hold esc: keys",
                "cmd+p open · ctrl+t search · hold esc: keys",
                "cmd+p open · hold esc: keys",
                "F1 keys",
            ]
        } else {
            vec![
                "ctrl+p open · ctrl+t search · ctrl+g graph · ctrl+e files · hold esc: keys",
                "ctrl+p open · ctrl+t search · hold esc: keys",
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
}
