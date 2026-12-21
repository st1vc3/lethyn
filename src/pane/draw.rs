//! Drawing the editor pane: header, soft-wrapped Markdown text, selection and status bar.

use std::collections::HashMap;

use crate::clock;
use crate::editor::{Pos, text_width, wrap};
use crate::markdown::{BlockState, Kind, highlight, line_states};
use crate::plural;
use crate::screen::{Style, Surface};
use crate::theme::Theme;
use crate::vault::Vault;
use crate::vim::{self, Mode};

use super::EditorPane;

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

impl EditorPane {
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
        let (id, version, mut words) = self.words.get();
        if (id, version) != (self.doc_id, self.doc.version) {
            words = self.doc.lines.iter().map(|l| l.split_whitespace().count()).sum();
            self.words.set((self.doc_id, self.doc.version, words));
        }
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
}
