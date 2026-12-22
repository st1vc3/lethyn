//! ctrl+t: the popup that searches the text of every note, the switcher's sibling. A query line,
//! and a row for each matching line: its note, its line number and its text around the match.

use crate::editor::{Pos, text_width};
use crate::grep::{MAX_HITS, Notes, STEP, Search, Snippet};
use crate::kitty::Event;
use crate::markdown::fit_width;
use crate::plural;
use crate::screen::{Style, Surface};
use crate::vault::Vault;

use super::EditorPane;
use super::draw::{fit_end, fit_input, tail_start};
use super::popups::LAST_WORD;

/// Rows of hits shown at most.
const ROWS: i32 = 16;
/// Cells of a hit's text at least: beside its note and line number, else the notes go on rows of
/// their own above their hits (narrow) ...
const MIN_TEXT: usize = 20;
/// ... and there, the line numbers go too when the text would get fewer cells than this.
const MIN_NARROW_TEXT: usize = 12;

/// A row of the list: a hit, or (in a narrow popup) the note of the hit below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Note(usize),
    Hit(usize),
}

/// How the list is laid out in `inner` cells, for notes up to `widest` cells and line numbers
/// up to `digits`: (narrow, the note column's width, the line numbers' width (0: none)).
pub fn columns(inner: usize, widest: usize, digits: usize) -> (bool, usize, usize) {
    let label = widest.min(inner / 3);
    if inner >= label + 2 + digits + 2 + MIN_TEXT {
        (false, label, digits)
    } else if inner >= digits + 2 + MIN_NARROW_TEXT {
        (true, 0, digits)
    } else {
        (true, 0, 0)
    }
}

/// The rows from hit `top` on, `n` at most. Narrow, each note's hits come under a row with its
/// name, and the first row is always one (the note of the hits shown first); a note's row never
/// comes last, with none of its hits under it.
pub fn rows_from(hits: &[crate::grep::Hit], top: usize, n: usize, narrow: bool) -> Vec<Row> {
    let mut rows = vec![];
    let mut i = top;
    while rows.len() < n && i < hits.len() {
        if narrow && n > 1 && (rows.is_empty() || hits[i].note != hits[i - 1].note) {
            if rows.len() + 1 == n {
                break;
            }
            rows.push(Row::Note(i));
        }
        rows.push(Row::Hit(i));
        i += 1;
    }
    rows
}

pub struct Grep {
    notes: Notes,
    pub search: Search,
    pub sel: usize,
    /// the first hit shown
    top: usize,
    /// the query is the last one, selected: typing replaces it
    pub replace: bool,
    /// x, y, w, first hit row
    pub rect: (i32, i32, i32, i32),
    /// the rows as they were drawn, top to bottom
    shown: Vec<Row>,
}

/// A hit picked: open its note at the match, and search on there with `n`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub note: String,
    pub pos: Pos,
    pub query: String,
}

/// A note id in `room` cells, as folder and name: the folder goes first ("…/" where it was),
/// then the name its middle (notes named alike often differ at the end: "Week 12", "Week 13").
pub fn fit_label(nid: &str, room: usize) -> (String, String) {
    let Some((folder, name)) = nid.rsplit_once('/') else { return (String::new(), fit_name(nid, room)) };
    if text_width(nid) <= room {
        return (format!("{folder}/"), name.to_string());
    }
    if text_width(name) + 2 <= room {
        return ("…/".into(), name.to_string());
    }
    (String::new(), fit_name(name, room))
}

/// A name in `room` cells: when it is longer, its start and end with "…" between them (or, in
/// very little room, its start and "…").
fn fit_name(name: &str, room: usize) -> String {
    if text_width(name) <= room || room < 6 {
        return fit_end(name, room);
    }
    let tail = (room - 1) / 2;
    let head = &name[..fit_width(name, room - 1 - tail)];
    format!("{}…{}", head.trim_end_matches(' '), &name[tail_start(name, tail)..])
}

/// A hit's text in `room` cells, as runs of text and whether each is a match: from the line's
/// start when the first match fits after it, else from a little before the match, with "…"
/// where the line goes on.
pub fn fit_snippet(sn: &Snippet, room: usize) -> Vec<(String, bool)> {
    let text = sn.text.replace('\t', " ");
    let (m0, m1) = sn.marks[0];
    // indentation is left out (up to the match)
    let skip = if sn.cut_left { 0 } else { (text.len() - text.trim_start_matches(' ').len()).min(m0) };
    let pre = &text[skip..m0];
    let start = if !sn.cut_left && text_width(pre) + text_width(&text[m0..m1]) < room {
        skip
    } else {
        // a few cells before the match (more when the line ends soon after it), from a word's
        // start when one is in them
        let after = if sn.cut_right { usize::MAX } else { text_width(&text[m0..]) };
        let lead = (room / 4).min(16).max(room.saturating_sub(after)).saturating_sub(1);
        let cut = tail_start(pre, lead);
        let tail = &pre[cut..];
        let mid_word = if cut == 0 { sn.cut_left } else { !pre[..cut].ends_with(' ') };
        let from = m0 - tail.len() + if mid_word { tail.find(' ').map_or(0, |i| i + 1) } else { 0 };
        m0 - text[from..m0].trim_start_matches(' ').len() // ("… word", not "…  word")
    };
    let left = sn.cut_left || start > skip;
    let avail = room.saturating_sub(left as usize);
    let mut end = text.len();
    let right = sn.cut_right || text_width(&text[start..]) > avail;
    if right {
        end = start + fit_width(&text[start..], avail.saturating_sub(1));
        end = (start + text[start..end].trim_end_matches(' ').len()).max(m1.min(end)); // "word…", not "word …"
    }
    let mut out = vec![];
    if left {
        out.push(("…".to_string(), false));
    }
    let mut at = start;
    for &(a, b) in &sn.marks {
        let (a, b) = (a.max(start).min(end), b.min(end));
        if a >= b || b <= at {
            continue;
        }
        if a > at {
            out.push((text[at..a].to_string(), false));
        }
        out.push((text[a.max(at)..b].to_string(), true));
        at = b;
    }
    if at < end {
        out.push((text[at..end].to_string(), false));
    }
    if right {
        out.push(("…".to_string(), false));
    }
    out
}

impl EditorPane {
    /// The open note, as it is in the editor.
    fn own_text(&self) -> Option<(&str, String)> {
        self.note.as_deref().map(|n| (n, self.doc.text()))
    }

    /// ctrl+t: the search opens with the last query, selected, and its hits.
    pub fn open_grep(&mut self, vault: &Vault) {
        let (query, sel) = self.grep_last.clone();
        let notes = Notes::new(vault, self.own_text());
        let mut search = Search::new(&query, &notes);
        search.step(vault, STEP);
        let replace = !query.is_empty();
        (self.picker, self.switcher, self.completion) = (None, None, None);
        self.grep = Some(Grep { notes, search, sel, top: 0, replace, rect: (0, 0, 0, 0), shown: vec![] });
    }

    pub fn close_grep(&mut self) {
        if let Some(g) = self.grep.take() {
            self.grep_last = (g.search.query, g.sel);
        }
    }

    /// Search again: the query changed (from the first hit), or the notes did (`vault_changed`:
    /// on the same row).
    pub(super) fn restart_grep(&mut self, vault: &Vault, vault_changed: bool) {
        if self.grep.is_none() {
            return;
        }
        let notes = vault_changed.then(|| Notes::new(vault, self.own_text()));
        let g = self.grep.as_mut().unwrap();
        if let Some(notes) = notes {
            g.notes = notes;
        } else {
            (g.sel, g.top) = (0, 0);
        }
        g.search = Search::new(&g.search.query, &g.notes);
        g.search.step(vault, STEP);
    }

    /// Search on for a while, if the search isn't done. Returns whether it still isn't.
    pub fn grep_step(&mut self, vault: &Vault) -> bool {
        let Some(g) = self.grep.as_mut().filter(|g| !g.search.done) else { return false };
        g.search.step(vault, STEP);
        !g.search.done
    }

    /// The popup's x and width, and its list's layout (see `columns`).
    fn grep_geometry(&self) -> (i32, i32, (bool, usize, usize)) {
        let w = (self.w - 4).min(100);
        let sr = self.grep.as_ref().map(|g| &g.search);
        let (widest, last) = sr.map_or((0, 0), |s| (s.widest, s.last_line));
        (w, (self.w - w).div_euclid(2), columns((w - 6).max(0) as usize, widest, (last + 1).to_string().len()))
    }

    /// Rows in the list: as many as there are (with the notes' rows, narrow), up to a limit.
    fn grep_rows(&self) -> usize {
        let Some(g) = self.grep.as_ref() else { return 0 };
        let (_, _, (narrow, _, _)) = self.grep_geometry();
        let rows = g.search.hits.len() + if narrow { g.search.notes } else { 0 };
        rows.min(ROWS.min(self.h - 8).max(1) as usize)
    }

    /// The hit on row `sel`, once the search has got that far.
    fn grep_pick(&mut self, vault: &Vault) -> Option<Found> {
        let g = self.grep.as_mut()?;
        while !g.search.done && g.search.hits.len() <= g.sel {
            g.search.step(vault, STEP);
        }
        let hit = g.search.hits.get(g.sel.min(g.search.hits.len().saturating_sub(1)))?;
        let found = Found { note: hit.note.clone(), pos: (hit.line, hit.col), query: g.search.query.clone() };
        self.close_grep();
        Some(found)
    }

    /// Keys while the search is open.
    pub fn grep_key(&mut self, vault: &Vault, ev: &Event) -> Option<Found> {
        let page = self.grep_rows().max(1);
        let g = self.grep.as_mut()?;
        let n = g.search.hits.len();
        let key = match ev {
            Event::Paste(text) => {
                let text = text.replace('\n', " ");
                g.search.query = if g.replace { text } else { format!("{}{text}", g.search.query) };
                g.replace = false;
                self.restart_grep(vault, false);
                return None;
            }
            Event::Key(k) => k.as_str(),
            _ => return None,
        };
        let mut query = g.search.query.clone();
        match key {
            "esc" => {
                self.close_grep();
                return None;
            }
            "enter" => return self.grep_pick(vault),
            "up" | "ctrl+p" | "shift+tab" | "ctrl+k" => g.sel = (g.sel.min(n.max(1) - 1) + n.max(1) - 1) % n.max(1),
            "down" | "ctrl+n" | "tab" | "ctrl+j" => g.sel = (g.sel + 1) % n.max(1),
            "pageup" => g.sel = g.sel.min(n.saturating_sub(1)).saturating_sub(page),
            "pagedown" => g.sel = (g.sel + page).min(n.saturating_sub(1)),
            "right" | "end" => g.replace = false,
            "backspace" if g.replace => query.clear(),
            "backspace" => _ = query.pop(),
            "alt+backspace" | "ctrl+w" | "ctrl+backspace" if g.replace => query.clear(),
            "alt+backspace" | "ctrl+w" | "ctrl+backspace" => query = LAST_WORD.replace(&query, "").into_owned(),
            "ctrl+u" | "super+backspace" => query.clear(),
            k if k.chars().count() == 1 => {
                query = if g.replace { k.to_string() } else { format!("{query}{k}") };
            }
            _ => {}
        }
        if query != g.search.query || (g.replace && query.is_empty()) {
            g.search.query = query;
            g.replace = false;
            self.restart_grep(vault, false);
        }
        None
    }

    /// The wheel moves through the hits.
    pub fn grep_wheel(&mut self, wheel: i32) {
        let Some(g) = self.grep.as_mut() else { return };
        let last = g.search.hits.len().saturating_sub(1) as isize;
        g.sel = (g.sel as isize - 3 * wheel as isize).clamp(0, last) as usize;
    }

    /// A click on a hit opens it; anywhere outside the popup closes it.
    pub fn grep_click(&mut self, vault: &Vault, col: i32, row: i32) -> Option<Found> {
        let n = self.grep_rows() as i32;
        let g = self.grep.as_mut()?;
        let (x, y, w, first) = g.rect;
        if (x..x + w).contains(&col)
            && let Some(&(Row::Note(i) | Row::Hit(i))) = usize::try_from(row - first).ok().and_then(|r| g.shown.get(r))
        {
            g.sel = i; // (a note's row opens its first hit)
            return self.grep_pick(vault);
        }
        let rows = if g.search.query.is_empty() { 0 } else { n.max(1) };
        if !((x..x + w).contains(&col) && (y..first + rows + 1).contains(&row)) {
            self.close_grep();
        }
        None
    }

    /// What the search found, for the query line: in full, or shorter.
    fn grep_summary(s: &Search) -> [String; 2] {
        if s.query.is_empty() || (s.done && s.hits.is_empty()) {
            return [String::new(), String::new()];
        }
        let lines = if s.capped { format!("{MAX_HITS}+ lines") } else { plural(s.hits.len(), "line") };
        if s.capped {
            return [lines.clone(), lines];
        }
        if s.hits.is_empty() {
            return ["searching…".into(), "searching…".into()];
        }
        let more = if s.done { "" } else { "…" };
        [format!("{lines} in {}{more}", plural(s.notes, "note")), format!("{lines}{more}")]
    }

    /// Returns the cursor cell, at the end of the query.
    pub(super) fn draw_grep(&mut self, s: &mut Surface) -> (i32, i32) {
        let (w, x, (narrow, label_w, digits)) = self.grep_geometry();
        let y = 2;
        let n = self.grep_rows() as i32;
        let t = self.theme.clone();
        let g = self.grep.as_mut().unwrap();
        let sr = &g.search;
        let message = if sr.query.is_empty() {
            None
        } else if sr.hits.is_empty() {
            Some(if sr.done { "No matches" } else { "Searching…" })
        } else {
            None
        };
        let rows = if message.is_some() { 1 } else { n };
        for i in 0..rows + 3 {
            s.fill(x, y + i, w, Style::new(t.foreground, t.panel), ' ');
        }
        let panel = Style::new(t.foreground, t.panel);
        let cx = s.put(x + 2, y + 1, "› ", panel.fg(t.accent).bold(true), None);
        let right = x + w - 2;
        let end = if sr.query.is_empty() {
            s.put(cx, y + 1, "Search the text of every note…", panel.fg(t.faint), Some(right));
            cx
        } else {
            // the summary on the right, in full or shorter, when it fits beside the query
            let qw = text_width(&sr.query) as i32;
            let summary = Self::grep_summary(sr).into_iter().find(|m| cx + qw + 3 + text_width(m) as i32 <= right); // (and the cursor)
            let qright = match &summary {
                Some(m) if !m.is_empty() => {
                    let mx = right - text_width(m) as i32;
                    s.put(mx, y + 1, m, panel.fg(t.muted), Some(right));
                    mx - 2
                }
                _ => right,
            };
            let query = fit_input(&sr.query, (qright - 1 - cx).max(1) as usize); // its end, where the typing is
            let st = if g.replace { panel.bg(t.selection.unwrap_or(t.panel_highlight)) } else { panel };
            s.put(cx, y + 1, &query, st, Some(qright))
        };
        if let Some(m) = message {
            s.put(x + 3, y + 2, m, panel.fg(t.faint), Some(right));
        }
        g.rect = (x, y, w, y + 2);
        let hits = &sr.hits;
        let n = n as usize;
        // the first hit shown: the highlighted one in view, and the last one as low as it goes
        g.sel = g.sel.min(hits.len().saturating_sub(1));
        g.top = g.top.min(g.sel);
        while !hits.is_empty() && !rows_from(hits, g.top, n, narrow).contains(&Row::Hit(g.sel)) {
            g.top += 1;
        }
        let last = Row::Hit(hits.len().saturating_sub(1));
        while g.top > 0
            && rows_from(hits, g.top, n, narrow).contains(&last)
            && rows_from(hits, g.top - 1, n, narrow).contains(&last)
        {
            g.top -= 1;
        }
        g.shown = rows_from(hits, g.top, n, narrow);
        // columns: note (wide), line number, text
        let inner = (w - 6).max(0) as usize;
        let num_x = x + 3 + if narrow { 0 } else { label_w as i32 + 2 };
        let text_x = num_x + if digits > 0 { digits as i32 + 2 } else { 0 };
        let text_room = (x + w - 3 - text_x).max(0) as usize;
        let clip = Some(x + w - 3); // (a popup too narrow for all of it shows what fits)
        for (row, &r) in g.shown.iter().enumerate() {
            let yy = y + 2 + row as i32;
            let (Row::Note(idx) | Row::Hit(idx)) = r;
            let hit = &hits[idx];
            let hi = r == Row::Hit(g.sel);
            let st = Style::new(t.foreground, if hi { t.panel_highlight } else { t.panel });
            s.fill(x + 1, yy, w - 2, st, ' ');
            if r == Row::Note(idx) {
                let (folder, name) = fit_label(&hit.note, inner);
                let nx = s.put(x + 3, yy, &folder, st.fg(t.muted), clip);
                s.put(nx, yy, &name, st.fg(t.accent).bold(true), clip);
                continue;
            }
            if !narrow && (row == 0 || hits[idx - 1].note != hit.note) && label_w > 0 {
                let (folder, name) = fit_label(&hit.note, label_w);
                let nx = s.put(x + 3, yy, &folder, st.fg(t.muted), clip);
                s.put(nx, yy, &name, st, clip);
            }
            if digits > 0 {
                let num = (hit.line + 1).to_string();
                s.put(num_x + (digits - num.len()) as i32, yy, &num, st.fg(t.muted), clip);
            }
            if text_room == 0 {
                continue;
            }
            let mut tx = text_x;
            for (part, mark) in fit_snippet(&hit.snippet, text_room) {
                let style = if mark { Style::new(t.highlight, t.highlight_background) } else { st };
                tx = s.put(tx, yy, &part, style, clip);
            }
        }
        (end.min(right), y + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snip(text: &str, marks: &[(usize, usize)], cut_left: bool, cut_right: bool) -> Snippet {
        Snippet { text: text.into(), marks: marks.to_vec(), cut_left, cut_right }
    }

    fn shown(parts: &[(String, bool)]) -> String {
        parts.iter().map(|(p, m)| if *m { format!("[{p}]") } else { p.clone() }).collect()
    }

    #[test]
    fn a_snippet_shows_its_match_with_some_text_before_it() {
        let s = snip("  - see the apple tree and the apple pie", &[(12, 17), (31, 36)], false, false);
        assert_eq!(shown(&fit_snippet(&s, 60)), "- see the [apple] tree and the [apple] pie");
        assert_eq!(shown(&fit_snippet(&s, 20)), "- see the [apple] tre…");
        assert_eq!(shown(&fit_snippet(&s, 30)), "- see the [apple] tree and the…");
        assert_eq!(shown(&fit_snippet(&s, 12)), "…[apple] tree…");
        assert_eq!(shown(&fit_snippet(&s, 8)), "…[apple]…");
        // more of the line before the match when it ends soon after it
        let s = snip("line 17 apple", &[(8, 13)], false, false);
        assert_eq!(shown(&fit_snippet(&s, 9)), "…17 [apple]");
        assert_eq!(shown(&fit_snippet(&s, 11)), "…17 [apple]");
        assert_eq!(shown(&fit_snippet(&s, 8)), "…[apple]");
        let s = snip("lorem  ipsum   apple and more", &[(15, 20)], true, true);
        assert_eq!(shown(&fit_snippet(&s, 12)), "…[apple] and…");
        let s = snip("one two three four apple.", &[(19, 24)], true, false);
        assert_eq!(shown(&fit_snippet(&s, 20)), "…three four [apple].");
        let s = snip("abc apple", &[(4, 9)], true, true);
        assert_eq!(shown(&fit_snippet(&s, 40)), "…[apple]…"); // "abc" may be the end of a word
        // indentation that is part of the match stays
        let s = snip("    code", &[(0, 6)], false, false);
        assert_eq!(shown(&fit_snippet(&s, 40)), "[    co]de");
        // wide characters are never split
        let s = snip("日本語のテキスト apple", &[(25, 30)], false, false);
        assert_eq!(shown(&fit_snippet(&s, 14)), "…[apple]");
        assert_eq!(text_width(&shown(&fit_snippet(&s, 25)).replace(['[', ']'], "")), 22);
    }

    #[test]
    fn a_narrow_list_puts_the_notes_on_rows_of_their_own() {
        // wide: the note column, the line numbers and at least MIN_TEXT cells of text
        assert_eq!(columns(94, 20, 2), (false, 20, 2));
        assert_eq!(columns(9 + 2 + 2 + 2 + MIN_TEXT, 9, 2), (false, 9, 2));
        // narrow: the notes go above their hits, then the line numbers go too
        assert_eq!(columns(9 + 2 + 2 + 2 + MIN_TEXT - 1, 9, 2), (true, 0, 2));
        assert_eq!(columns(2 + 2 + MIN_NARROW_TEXT, 30, 2), (true, 0, 2));
        assert_eq!(columns(2 + 2 + MIN_NARROW_TEXT - 1, 30, 2), (true, 0, 0));
        let hit = |note: &str| crate::grep::Hit {
            note: note.into(),
            line: 0,
            col: 0,
            snippet: Snippet { text: String::new(), marks: vec![], cut_left: false, cut_right: false },
        };
        let hits = [hit("a"), hit("a"), hit("b"), hit("c")];
        use Row::{Hit as H, Note as N};
        assert_eq!(rows_from(&hits, 0, 9, false), [H(0), H(1), H(2), H(3)]);
        assert_eq!(rows_from(&hits, 0, 9, true), [N(0), H(0), H(1), N(2), H(2), N(3), H(3)]);
        // the first row names the note of the hits under it, even in the middle of a note's hits
        assert_eq!(rows_from(&hits, 1, 3, true), [N(1), H(1)]);
        assert_eq!(rows_from(&hits, 1, 4, true), [N(1), H(1), N(2), H(2)]);
        // and a note's row never comes last, alone
        assert_eq!(rows_from(&hits, 0, 4, true), [N(0), H(0), H(1)]);
        assert_eq!(rows_from(&hits, 0, 1, true), [H(0)]);
    }

    #[test]
    fn a_label_keeps_the_name_and_cuts_the_folder_first() {
        let l = |nid: &str, room| {
            let (f, n) = fit_label(nid, room);
            format!("{f}|{n}")
        };
        assert_eq!(l("Notes/Idea", 20), "Notes/|Idea");
        assert_eq!(l("Notes/Idea", 9), "…/|Idea");
        assert_eq!(l("Notes/Idea", 6), "…/|Idea");
        assert_eq!(l("Notes/Idea", 5), "|Idea");
        assert_eq!(l("Notes/Long name", 6), "|Lon…me");
        assert_eq!(l("Notes/Long name", 5), "|Long…");
        assert_eq!(l("Numbered 21", 7), "|Num… 21");
        assert_eq!(l("A note with a long name", 13), "|A note…g name");
        assert_eq!(l("Home", 3), "|Ho…");
    }
}
