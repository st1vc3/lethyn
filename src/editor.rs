//! Text editing core: a line buffer with cursor, selection, undo/redo and soft-wrap layout.
//!
//! Positions are (line, column) with the column a byte offset into the line, always on a
//! character boundary. Layout helpers measure terminal cells (wide CJK/emoji take two, tabs
//! take TAB). Nothing here touches the terminal.

use std::sync::LazyLock;

use regex::Regex;
use unicode_width::UnicodeWidthChar;

use crate::clock;

pub const TAB: usize = 4;
pub type Pos = (usize, usize);

static LIST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*)([-*+]|\d+[.)])(\s+)(\[[ xX]\]\s+)?").unwrap());

pub fn char_width(ch: char) -> usize {
    if ch == '\t' {
        return TAB;
    }
    let o = ch as u32;
    if o < 32 || (0x7F..0xA0).contains(&o) {
        return 1; // rendered as a replacement glyph
    }
    if matches!(o, 0x200B | 0x200C | 0x200D | 0xFE0F) {
        return 0;
    }
    ch.width().unwrap_or(1)
}

/// Cell widths as the terminal lays text out. kitty, Ghostty and WezTerm size a whole character
/// cluster: an emoji sequence takes two cells however many characters it is made of (❤️ is ❤
/// plus U+FE0F, 👍🏽 a hand plus a skin tone, 👩‍💻 two emoji joined by U+200D, 🇯🇵 two letters).
/// Feed the characters of a text in order.
#[derive(Default)]
pub struct Widths {
    /// cells of the cluster so far (0: none open)
    cluster: usize,
    after_joiner: bool,
    after_flag_letter: bool,
}

impl Widths {
    /// The cells `ch` adds, and whether it joins the cluster before it (a line never breaks there).
    pub fn next(&mut self, ch: char) -> (usize, bool) {
        let o = ch as u32;
        let flag_letter = (0x1F1E6..=0x1F1FF).contains(&o);
        let joins = self.cluster > 0
            && (self.after_joiner
                || matches!(o, 0x200D | 0xFE0F | 0x20E3 | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F)
                || (flag_letter && self.after_flag_letter)
                || (ch != '\t' && char_width(ch) == 0));
        self.after_joiner = o == 0x200D;
        if joins {
            self.after_flag_letter = false;
            // U+FE0F (emoji style), a keycap and a flag's second letter make it two cells wide
            let w = if matches!(o, 0xFE0F | 0x20E3) || flag_letter { 2 } else { self.cluster };
            let add = w.saturating_sub(self.cluster);
            self.cluster = self.cluster.max(w);
            return (add, true);
        }
        self.after_flag_letter = flag_letter;
        self.cluster = char_width(ch);
        (self.cluster, false)
    }
}

pub fn text_width(s: &str) -> usize {
    if s.is_ascii() && !s.contains('\t') {
        return s.len();
    }
    let mut widths = Widths::default();
    s.chars().map(|c| widths.next(c).0).sum()
}

/// Byte offset of the character before `i`.
pub fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}

/// Byte offset of the character after `i`.
pub fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

/// Start offsets of the visual rows of `line` soft-wrapped at `width` cells.
/// Breaks after spaces when possible; spaces that overflow hang off the row's end.
pub fn wrap(line: &str, width: usize) -> Vec<usize> {
    let width = width.max(2);
    if line.len() <= width && line.is_ascii() && !line.contains('\t') {
        return vec![0];
    }
    let mut starts = vec![0];
    let (mut row_start, mut col, mut brk) = (0usize, 0usize, None::<usize>);
    let mut widths = Widths::default();
    let mut cluster = 0; // where the character cluster being read starts
    for (i, ch) in line.char_indices() {
        let (w, joins) = widths.next(ch);
        if !joins {
            cluster = i;
        }
        // a cluster that widens (❤ then U+FE0F) at the row's end moves to the next row whole
        if col + w > width && cluster > row_start && ch != ' ' {
            let cut = match brk {
                Some(b) if b > row_start => b,
                _ => cluster,
            };
            starts.push(cut);
            row_start = cut;
            brk = None;
            col = text_width(&line[cut..i]);
        }
        col += w;
        if ch == ' ' {
            brk = Some(i + 1);
        }
    }
    starts
}

/// Index of the visual row (from `wrap`) that holds column `c`.
pub fn row_of(starts: &[usize], c: usize) -> usize {
    starts.partition_point(|&s| s <= c) - 1
}

/// The column within line[start..end] closest to visual offset x.
pub fn col_at_x(line: &str, start: usize, end: usize, x: i64) -> usize {
    let mut acc = 0.0;
    let mut widths = Widths::default();
    for (i, ch) in line[start..end].char_indices() {
        let (w, joins) = widths.next(ch);
        let w = w as f64;
        if joins {
            acc += w; // never inside a cluster
            continue;
        }
        if acc + w / 2.0 > x as f64 {
            return start + i;
        }
        acc += w;
    }
    end
}

pub fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditKind {
    Type,
    Space,
    Back,
    Del,
    Other,
}

#[derive(Clone)]
struct Snapshot {
    lines: Vec<String>,
    cur: Pos,
    anchor: Option<Pos>,
}

pub struct Document {
    pub lines: Vec<String>,
    pub cur: Pos,
    /// selection start; None when nothing is selected
    pub anchor: Option<Pos>,
    /// visual column kept across vertical moves
    pub goal_x: Option<usize>,
    pub version: u64,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// (kind, time, cursor) of the open undo group
    group: Option<(EditKind, f64, Pos)>,
}

impl Default for Document {
    fn default() -> Self {
        Document::new("")
    }
}

impl Document {
    pub fn new(text: &str) -> Document {
        Document {
            lines: text.split('\n').map(String::from).collect(),
            cur: (0, 0),
            anchor: None,
            goal_x: None,
            version: 0,
            undo: vec![],
            redo: vec![],
            group: None,
        }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// Replace everything (e.g. reloaded from disk) as one undoable step.
    pub fn set_text(&mut self, text: &str) {
        self.checkpoint(EditKind::Other);
        self.lines = text.split('\n').map(String::from).collect();
        self.cur = self.clamp(self.cur);
        self.anchor = None;
        self.changed();
    }

    // --- positions -------------------------------------------------------------------------
    fn clamp(&self, p: Pos) -> Pos {
        let r = p.0.min(self.lines.len() - 1);
        let line = &self.lines[r];
        let mut c = p.1.min(line.len());
        while !line.is_char_boundary(c) {
            c -= 1;
        }
        (r, c)
    }

    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        if a == self.cur {
            return None;
        }
        Some(if a < self.cur { (a, self.cur) } else { (self.cur, a) })
    }

    pub fn get_text(&self, a: Pos, b: Pos) -> String {
        if a.0 == b.0 {
            return self.lines[a.0][a.1..b.1].to_string();
        }
        let mut parts = vec![&self.lines[a.0][a.1..]];
        parts.extend(self.lines[a.0 + 1..b.0].iter().map(String::as_str));
        parts.push(&self.lines[b.0][..b.1]);
        parts.join("\n")
    }

    pub fn selected_text(&self) -> String {
        self.selection().map(|(a, b)| self.get_text(a, b)).unwrap_or_default()
    }

    pub fn move_to(&mut self, p: Pos, select: bool) {
        self.move_to_keep(p, select, false);
    }

    pub fn move_to_keep(&mut self, p: Pos, select: bool, keep_goal: bool) {
        if select {
            if self.anchor.is_none() {
                self.anchor = Some(self.cur);
            }
        } else {
            self.anchor = None;
        }
        self.cur = self.clamp(p);
        if !keep_goal {
            self.goal_x = None;
        }
        self.group = None;
    }

    // --- editing primitives ----------------------------------------------------------------
    fn changed(&mut self) {
        self.version += 1;
        self.goal_x = None;
    }

    /// Start a new undo step unless this edit continues the current one (typing a word).
    fn checkpoint(&mut self, kind: EditKind) {
        let now = clock::now();
        let continues = matches!(self.group, Some((k, t, cur))
            if k == kind && kind != EditKind::Other && now - t <= 1.0 && cur == self.cur);
        if !continues {
            self.undo.push(Snapshot { lines: self.lines.clone(), cur: self.cur, anchor: self.anchor });
            if self.undo.len() > 500 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.group = None;
    }

    fn end_group(&mut self, kind: EditKind) {
        self.group = if kind != EditKind::Other { Some((kind, clock::now(), self.cur)) } else { None };
    }

    /// Replace the range [a, b) with `text` and put the cursor after it.
    pub fn replace(&mut self, a: Pos, b: Pos, text: &str, kind: EditKind) {
        self.checkpoint(kind);
        let (a, b) = (self.clamp(a), self.clamp(b));
        let head = self.lines[a.0][..a.1].to_string();
        let tail = self.lines[b.0][b.1..].to_string();
        let mut new: Vec<String> = text.split('\n').map(String::from).collect();
        let last = new.len() - 1;
        let end = (a.0 + last, if last == 0 { head.len() } else { 0 } + new[last].len());
        new[0].insert_str(0, &head);
        new[last].push_str(&tail);
        self.lines.splice(a.0..=b.0, new);
        self.cur = end;
        self.anchor = None;
        self.changed();
        self.end_group(kind);
    }

    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let sel = self.selection();
        let kind = if sel.is_some() || text.chars().count() != 1 {
            EditKind::Other
        } else if text == " " {
            EditKind::Space
        } else {
            EditKind::Type
        };
        let (a, b) = sel.unwrap_or((self.cur, self.cur));
        self.replace(a, b, &text, kind);
    }

    /// Insert a typed character, auto-closing `[[` into `[[]]` like Obsidian.
    pub fn type_char(&mut self, ch: char) {
        let (r, c) = self.cur;
        let line = &self.lines[r];
        if ch == '['
            && self.selection().is_none()
            && c > 0
            && line.as_bytes()[c - 1] == b'['
            && !line[c..].starts_with(']')
        {
            self.replace(self.cur, self.cur, "[]]", EditKind::Other);
            self.cur = (r, c + 1);
            return;
        }
        if ch == ']' && self.selection().is_none() && line[c..].starts_with(']') && line[..c].contains("[[") {
            self.move_to((r, c + 1), false); // type over the auto-inserted bracket
            return;
        }
        self.insert(ch.encode_utf8(&mut [0; 4]));
    }

    /// Enter: continue Markdown lists, or end the list on an empty item.
    pub fn newline(&mut self) {
        let (r, c) = self.cur;
        let line = self.lines[r].clone();
        if let Some(m) = LIST.captures(&line)
            && self.selection().is_none()
            && c >= m.get(0).unwrap().end()
        {
            let end = m.get(0).unwrap().end();
            if line[end..].trim().is_empty() {
                self.replace((r, 0), (r, line.len()), "", EditKind::Other);
                return;
            }
            let mut marker = m[2].to_string();
            if marker.starts_with(|ch: char| ch.is_ascii_digit())
                && let Ok(n) = marker[..marker.len() - 1].parse::<u64>()
            {
                marker = format!("{}{}", n + 1, &marker[marker.len() - 1..]);
            }
            let task = if m.get(4).is_some() { "[ ] " } else { "" };
            self.insert(&format!("\n{}{marker}{}{task}", &m[1], &m[3]));
            return;
        }
        let before = &line[..c];
        let indent = &before[..before.len() - before.trim_start().len()];
        self.insert(&format!("\n{indent}"));
    }

    pub fn backspace(&mut self, word: bool) {
        if let Some((a, b)) = self.selection() {
            self.replace(a, b, "", EditKind::Other);
            return;
        }
        let (r, c) = self.cur;
        if c >= 2 && self.lines[r].get(c - 2..c + 2) == Some("[[]]") {
            self.replace((r, c - 2), (r, c + 2), "", EditKind::Other);
            return;
        }
        let start = if word { self.word_left(self.cur) } else { self.prev(self.cur) };
        if start != self.cur {
            self.replace(start, self.cur, "", if word { EditKind::Other } else { EditKind::Back });
        }
    }

    pub fn delete(&mut self, word: bool) {
        if let Some((a, b)) = self.selection() {
            self.replace(a, b, "", EditKind::Other);
            return;
        }
        let end = if word { self.word_right(self.cur) } else { self.next(self.cur) };
        if end != self.cur {
            self.replace(self.cur, end, "", if word { EditKind::Other } else { EditKind::Del });
        }
    }

    pub fn indent(&mut self, outdent: bool) {
        let (a, b) = self.selection().unwrap_or((self.cur, self.cur));
        self.checkpoint(EditKind::Other);
        for r in a.0..=b.0 {
            let line = &self.lines[r];
            let shift = if outdent {
                let n =
                    if line.starts_with('\t') { 1 } else { TAB.min(line.len() - line.trim_start_matches(' ').len()) };
                self.lines[r] = line[n..].to_string();
                -(n as isize)
            } else {
                self.lines[r] = format!("\t{line}");
                1
            };
            let moved = |p: Pos| (r, (p.1 as isize + shift).max(0) as usize);
            if self.cur.0 == r {
                self.cur = moved(self.cur);
            }
            if let Some(anchor) = self.anchor
                && anchor.0 == r
            {
                self.anchor = Some(moved(anchor));
            }
        }
        self.changed();
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(Snapshot { lines: self.lines.clone(), cur: self.cur, anchor: self.anchor });
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(Snapshot { lines: self.lines.clone(), cur: self.cur, anchor: self.anchor });
        self.restore(s);
        true
    }

    fn restore(&mut self, s: Snapshot) {
        (self.lines, self.cur, self.anchor) = (s.lines, s.cur, s.anchor);
        self.group = None;
        self.changed();
    }

    // --- motions ---------------------------------------------------------------------------
    fn prev(&self, (r, c): Pos) -> Pos {
        if c > 0 {
            return (r, prev_boundary(&self.lines[r], c));
        }
        if r > 0 { (r - 1, self.lines[r - 1].len()) } else { (r, c) }
    }

    fn next(&self, (r, c): Pos) -> Pos {
        if c < self.lines[r].len() {
            return (r, next_boundary(&self.lines[r], c));
        }
        if r + 1 < self.lines.len() { (r + 1, 0) } else { (r, c) }
    }

    fn word_left(&self, (r, mut c): Pos) -> Pos {
        if c == 0 {
            return if r > 0 { (r - 1, self.lines[r - 1].len()) } else { (r, c) };
        }
        let line = &self.lines[r];
        let before = |c: usize| line[..c].chars().next_back().unwrap();
        while c > 0 && !is_word(before(c)) {
            c = prev_boundary(line, c);
        }
        while c > 0 && is_word(before(c)) {
            c = prev_boundary(line, c);
        }
        (r, c)
    }

    fn word_right(&self, (r, mut c): Pos) -> Pos {
        let line = &self.lines[r];
        if c == line.len() {
            return if r + 1 < self.lines.len() { (r + 1, 0) } else { (r, c) };
        }
        let at = |c: usize| line[c..].chars().next().unwrap();
        while c < line.len() && !is_word(at(c)) {
            c = next_boundary(line, c);
        }
        while c < line.len() && is_word(at(c)) {
            c = next_boundary(line, c);
        }
        (r, c)
    }

    pub fn left(&mut self, select: bool, word: bool) {
        if !select && let Some((a, _)) = self.selection() {
            return self.move_to(a, false);
        }
        let p = if word { self.word_left(self.cur) } else { self.prev(self.cur) };
        self.move_to(p, select);
    }

    pub fn right(&mut self, select: bool, word: bool) {
        if !select && let Some((_, b)) = self.selection() {
            return self.move_to(b, false);
        }
        let p = if word { self.word_right(self.cur) } else { self.next(self.cur) };
        self.move_to(p, select);
    }

    /// Move by `rows` visual (wrapped) rows, keeping the visual column.
    pub fn vertical(&mut self, rows: isize, width: usize, select: bool) {
        let (mut r, c) = self.cur;
        let mut starts = wrap(&self.lines[r], width);
        let mut k = row_of(&starts, c);
        let goal = *self.goal_x.get_or_insert_with(|| text_width(&self.lines[r][starts[k]..c]));
        let down = rows > 0;
        for _ in 0..rows.unsigned_abs() {
            if down && k + 1 < starts.len() {
                k += 1;
            } else if !down && k > 0 {
                k -= 1;
            } else if !down && r > 0 {
                r -= 1;
                starts = wrap(&self.lines[r], width);
                k = starts.len() - 1;
            } else if down && r + 1 < self.lines.len() {
                r += 1;
                k = 0;
                starts = wrap(&self.lines[r], width);
            } else {
                // Past the first/last row: go to the very start/end, like most editors.
                let p = if down { (r, self.lines[r].len()) } else { (r, 0) };
                return self.move_to(p, select);
            }
        }
        let line = &self.lines[r];
        let end = if k + 1 < starts.len() { prev_boundary(line, starts[k + 1]) } else { line.len() };
        let col = col_at_x(line, starts[k], end.max(starts[k]), goal as i64);
        self.move_to_keep((r, col), select, true);
    }

    /// Start of the visual row; pressed again, toggles to the first non-blank character.
    pub fn home(&mut self, select: bool, width: usize) {
        let (r, c) = self.cur;
        let line = &self.lines[r];
        let starts = wrap(line, width);
        let k = row_of(&starts, c);
        let indent = line.len() - line.trim_start().len();
        let target = if k == 0 { if c != indent { indent } else { 0 } } else { starts[k] };
        self.move_to((r, target), select);
    }

    pub fn end(&mut self, select: bool, width: usize) {
        let (r, c) = self.cur;
        let line = &self.lines[r];
        let starts = wrap(line, width);
        let k = row_of(&starts, c);
        let mut target = if k + 1 < starts.len() { prev_boundary(line, starts[k + 1]) } else { line.len() };
        if target == c && k + 1 < starts.len() {
            target = line.len();
        }
        self.move_to((r, target), select);
    }

    pub fn doc_start(&mut self, select: bool) {
        self.move_to((0, 0), select);
    }

    pub fn doc_end(&mut self, select: bool) {
        let r = self.lines.len() - 1;
        self.move_to((r, self.lines[r].len()), select);
    }

    pub fn select_all(&mut self) {
        self.anchor = Some((0, 0));
        let r = self.lines.len() - 1;
        self.cur = (r, self.lines[r].len());
    }

    pub fn select_word(&mut self, p: Pos) {
        let (r, c) = self.clamp(p);
        let line = &self.lines[r];
        let (mut a, mut b) = (c, c);
        while a > 0 && is_word(line[..a].chars().next_back().unwrap()) {
            a = prev_boundary(line, a);
        }
        while b < line.len() && is_word(line[b..].chars().next().unwrap()) {
            b = next_boundary(line, b);
        }
        if a == b && b < line.len() {
            b = next_boundary(line, b);
        }
        self.anchor = Some((r, a));
        self.cur = (r, b);
        self.group = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str, cur: Pos) -> Document {
        let mut d = Document::new(text);
        d.move_to(cur, false);
        d
    }

    #[test]
    fn insert_and_undo_groups_typing() {
        let mut d = doc("", (0, 0));
        "hello you".chars().for_each(|c| d.type_char(c));
        assert_eq!(d.text(), "hello you");
        d.undo();
        assert_eq!(d.text(), "hello ");
        d.undo();
        assert_eq!(d.text(), "hello");
        d.undo();
        assert_eq!(d.text(), "");
        d.redo();
        assert_eq!(d.text(), "hello");
    }

    #[test]
    fn newline_continues_lists_and_ends_on_empty_item() {
        let mut d = doc("- one", (0, 5));
        d.newline();
        assert_eq!(d.lines, ["- one", "- "]);
        d.newline();
        assert_eq!(d.lines, ["- one", ""]);
        let mut d = doc("3. three", (0, 8));
        d.newline();
        assert_eq!(d.lines[1], "4. ");
        let mut d = doc("  - [x] done", (0, 12));
        d.newline();
        assert_eq!(d.lines[1], "  - [ ] ");
    }

    #[test]
    fn double_bracket_autocloses_and_backspace_removes_pair() {
        let mut d = doc("", (0, 0));
        d.type_char('[');
        d.type_char('[');
        assert_eq!((d.text().as_str(), d.cur), ("[[]]", (0, 2)));
        d.backspace(false);
        assert_eq!(d.text(), "");
    }

    #[test]
    fn typing_closing_bracket_skips_over_autoinserted_one() {
        let mut d = doc("", (0, 0));
        "[[Note]]".chars().for_each(|c| d.type_char(c));
        assert_eq!((d.text().as_str(), d.cur), ("[[Note]]", (0, 8)));
    }

    #[test]
    fn selection_replace_and_multiline_delete() {
        let mut d = doc("abc\ndef", (0, 1));
        d.move_to((1, 2), true);
        assert_eq!(d.selected_text(), "bc\nde");
        d.insert("X");
        assert_eq!(d.text(), "aXf");
    }

    #[test]
    fn word_motions() {
        let mut d = doc("foo bar_baz  qux", (0, 0));
        d.right(false, true);
        assert_eq!(d.cur, (0, 3));
        d.right(false, true);
        assert_eq!(d.cur, (0, 11));
        d.left(false, true);
        assert_eq!(d.cur, (0, 4));
        d.backspace(true);
        assert_eq!(d.text(), "bar_baz  qux");
    }

    #[test]
    fn emoji_sequences_take_the_cells_kitty_gives_them() {
        // measured with kitty's own wcswidth
        for (text, cells) in [
            ("❤", 1),
            ("❤\u{fe0f}", 2),
            ("👍", 2),
            ("👍🏽", 2),
            ("🇯🇵", 2),
            ("👩\u{200d}💻", 2),
            ("🏳\u{fe0f}\u{200d}🌈", 2),
            ("1\u{fe0f}\u{20e3}", 2),
            ("★", 1),
            ("e\u{301}", 1),
            ("a👩\u{200d}💻b❤\u{fe0f}", 6),
        ] {
            assert_eq!(text_width(text), cells, "{text:?}");
        }
        // a line never breaks inside one; one that widens at the row's end moves down whole
        assert_eq!(wrap("ab👩\u{200d}💻cd", 3), vec![0, 2, 14]); // "ab", "👩‍💻c", "d"
        assert_eq!(wrap("abc❤\u{fe0f}", 4), vec![0, 3]);
        assert_eq!(col_at_x("👍🏽x", 0, 9, 2), 8);
    }

    #[test]
    fn wrap_breaks_after_spaces_and_hangs_trailing_space() {
        assert_eq!(wrap("aaa bbb ccc", 8), [0, 8]);
        assert_eq!(wrap("abcdefghij", 4), [0, 4, 8]);
        assert_eq!(wrap("short", 80), [0]);
    }

    #[test]
    fn wide_characters_count_two_cells() {
        assert_eq!(text_width("日本"), 4);
        assert_eq!(wrap("日本語テキスト", 6), [0, 9, 18]); // byte offsets of 3-byte characters
    }

    #[test]
    fn vertical_moves_follow_wrapped_rows_and_keep_column() {
        let mut d = doc("aaaa bbbb cccc\nxy", (0, 1));
        d.vertical(1, 5, false); // rows: "aaaa ", "bbbb ", "cccc"
        assert_eq!(d.cur, (0, 6));
        d.vertical(1, 5, false);
        assert_eq!(d.cur, (0, 11));
        d.vertical(1, 5, false);
        assert_eq!(d.cur, (1, 1));
        d.vertical(-3, 5, false);
        assert_eq!(d.cur, (0, 1));
    }

    #[test]
    fn indent_and_outdent_list_items() {
        let mut d = doc("- a\n- b", (1, 3));
        d.indent(false);
        assert_eq!((d.lines[1].as_str(), d.cur), ("\t- b", (1, 4)));
        d.indent(true);
        assert_eq!((d.lines[1].as_str(), d.cur), ("- b", (1, 3)));
    }

    #[test]
    fn multibyte_motions_stay_on_char_boundaries() {
        let mut d = doc("é日x", (0, 0));
        d.right(false, false);
        assert_eq!(d.cur, (0, 2));
        d.right(false, false);
        assert_eq!(d.cur, (0, 5));
        d.backspace(false);
        assert_eq!(d.text(), "éx");
        d.select_word((0, 0));
        assert_eq!(d.selected_text(), "éx");
    }
}
