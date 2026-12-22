//! Text editing core: a line buffer with cursor, selection, undo/redo and soft-wrap layout.
//!
//! Positions are (line, column) with the column a byte offset into the line, always on a
//! character boundary. Cursor motions and deletions step over whole character clusters (an
//! emoji sequence, a flag, a letter with its accents), as `Widths` defines them. Layout helpers
//! measure terminal cells (wide CJK/emoji take two, tabs take TAB). Nothing here touches the
//! terminal.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use unicode_general_category::{GeneralCategory, get_general_category};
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
    match get_general_category(ch) {
        // other invisible format characters (bidi controls, U+FEFF, soft hyphen) are drawn as
        // a replacement glyph: sent raw, a bidi control reorders what the terminal shows
        GeneralCategory::Format => 1,
        GeneralCategory::NonspacingMark | GeneralCategory::EnclosingMark => 0,
        // Hangul vowels and finals join the syllable before
        _ if (0x1160..=0x11FF).contains(&o) || (0xD7B0..=0xD7FF).contains(&o) => 0,
        // wide (East Asian Wide or Fullwidth) or one cell, like the Python version
        _ => {
            if ch.width().unwrap_or(1) >= 2 {
                2
            } else {
                1
            }
        }
    }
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

/// Whether `ch` starts a character cluster whatever comes before it (unless that is U+200D).
fn starts_cluster(ch: char) -> bool {
    let o = ch as u32;
    !matches!(o, 0x200D | 0xFE0F | 0x20E3 | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F | 0x1F1E6..=0x1F1FF)
        && (ch == '\t' || char_width(ch) > 0)
}

/// Byte offset of the character cluster before `i` (the start of the one holding s[i - 1]).
pub fn prev_cluster(s: &str, i: usize) -> usize {
    // back to a character that starts a cluster for sure, then forward like `Widths`
    let mut from = 0;
    let mut chars = s[..i].char_indices().rev().peekable();
    while let Some((j, ch)) = chars.next() {
        if starts_cluster(ch) && chars.peek().is_none_or(|&(_, before)| before != '\u{200D}') {
            from = j;
            break;
        }
    }
    let mut widths = Widths::default();
    let mut start = from;
    for (j, ch) in s[from..i].char_indices() {
        if !widths.next(ch).1 {
            start = from + j;
        }
    }
    start
}

/// Byte offset of the character cluster after the one at `i`.
pub fn next_cluster(s: &str, i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    let from = prev_cluster(s, next_boundary(s, i));
    let mut widths = Widths::default();
    for (j, ch) in s[from..].char_indices() {
        if !widths.next(ch).1 && j > 0 {
            return from + j;
        }
    }
    s.len()
}

/// The start of the character cluster holding `i` (`i` itself at a cluster boundary).
pub fn cluster_start(s: &str, i: usize) -> usize {
    if i >= s.len() { s.len() } else { prev_cluster(s, next_boundary(s, i)) }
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
    let mut after_space = false;
    for (i, ch) in line.char_indices() {
        let (w, joins) = widths.next(ch);
        if !joins {
            if after_space {
                brk = Some(i); // a row may start at the cluster after a space
            }
            cluster = i;
            after_space = ch == ' ';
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
    }
    starts
}

/// Index of the visual row (from `wrap`) that holds column `c`.
pub fn row_of(starts: &[usize], c: usize) -> usize {
    starts.partition_point(|&s| s <= c) - 1
}

/// The column within line[start..end] closest to visual offset x: always the start of a
/// character cluster (`end` only when it is one).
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
    cluster_start(line, end).max(start)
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

/// One undo (or redo) step: what lines `at..at + len` of the text were before it, and where the
/// cursor was. Keeping only the lines a step changed makes undo cost what the edit costs, not the
/// size of the note.
struct Step {
    at: usize,
    lines: Vec<String>,
    /// how many lines the step's lines are in the text now (None: the step changed nothing yet)
    len: Option<usize>,
    cur: Pos,
    anchor: Option<Pos>,
}

/// The most undo steps kept.
const UNDO_STEPS: usize = 500;

pub struct Document {
    pub lines: Vec<String>,
    pub cur: Pos,
    /// selection start; None when nothing is selected
    pub anchor: Option<Pos>,
    /// visual column kept across vertical moves
    pub goal_x: Option<usize>,
    pub version: u64,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// (kind, time, cursor) of the open undo group
    group: Option<(EditKind, f64, Pos)>,
    /// an explicit group (`begin_group`) is open; true once its undo step exists
    session: Option<bool>,
    /// `hold` is on: the open group stays open whatever ends it (a vim macro undoes as one step)
    pub held: bool,
    /// vim's marks (`ma`, and `'` for where the last jump came from): they stay with their line as
    /// edits add or remove lines above it, and go when it is deleted
    pub marks: HashMap<char, Pos>,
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
            session: None,
            held: false,
            marks: HashMap::new(),
        }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// Replace everything (e.g. reloaded from disk) as one undoable step.
    pub fn set_text(&mut self, text: &str) {
        // the reload is a step of its own, also inside a group
        let session = self.session.take();
        self.checkpoint(EditKind::Other);
        self.session = session.map(|_| false);
        let mut new: Vec<String> = text.split('\n').map(String::from).collect();
        // only the lines that differ go into the undo step
        let head = self.lines.iter().zip(&new).take_while(|(x, y)| x == y).count();
        let room = self.lines.len().min(new.len()) - head;
        let tail = self.lines.iter().rev().zip(new.iter().rev()).take_while(|(x, y)| x == y).count().min(room);
        let middle: Vec<String> = new.drain(head..new.len() - tail).collect();
        self.splice(head, self.lines.len() - tail, middle);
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

    /// Start a new undo step unless this edit continues the current one (typing a word, or
    /// anything inside `begin_group`).
    fn checkpoint(&mut self, kind: EditKind) {
        let now = clock::now();
        let continues = self.session == Some(true)
            || matches!(self.group, Some((k, t, cur))
                if k == kind && kind != EditKind::Other && now - t <= 1.0 && cur == self.cur);
        if !continues {
            self.undo.push(Step { at: 0, lines: vec![], len: None, cur: self.cur, anchor: self.anchor });
            if self.undo.len() > UNDO_STEPS {
                self.undo.remove(0);
            }
        }
        if self.session.is_some() {
            self.session = Some(true);
        }
        self.redo.clear();
        self.group = None;
    }

    /// Replace lines `a..b` with `new`, remembering the old ones in the open undo step.
    fn splice(&mut self, a: usize, b: usize, new: Vec<String>) {
        let step = self.undo.last_mut().expect("an edit opens an undo step first");
        match step.len {
            None => {
                (step.at, step.len) = (a, Some(b - a));
                step.lines = self.lines[a..b].to_vec();
            }
            Some(len) => {
                // grow the step's range to cover a..b: lines outside it are as they were before
                let (lo, hi) = (a.min(step.at), b.max(step.at + len));
                let after = self.lines[step.at + len..hi].iter().cloned();
                step.lines.splice(0..0, self.lines[lo..step.at].iter().cloned());
                step.lines.extend(after);
                (step.at, step.len) = (lo, Some(hi - lo));
            }
        }
        step.len = step.len.map(|len| len - (b - a) + new.len());
        self.follow_marks(a, b, &new);
        self.lines.splice(a..b, new);
    }

    /// Lines `a..b` become `new`: move the marks below, and those on the lines that changed. Lines
    /// the same at both ends of the range keep their marks; of the lines between, a mark goes to
    /// the new line in the same place (or the last one, as when J joins its line), and goes away
    /// when no line is left there (`dd`).
    fn follow_marks(&mut self, a: usize, b: usize, new: &[String]) {
        if self.marks.is_empty() {
            return;
        }
        let old = &self.lines[a..b];
        let head = old.iter().zip(new).take_while(|(x, y)| x == y).count();
        let room = old.len().min(new.len()) - head;
        let tail = old.iter().rev().zip(new.iter().rev()).take_while(|(x, y)| x == y).count().min(room);
        let changed = new.len() - head - tail;
        self.marks.retain(|_, p| {
            if p.0 >= b - tail {
                p.0 = p.0 + new.len() - (b - a);
            } else if p.0 >= a + head {
                if changed == 0 {
                    return false;
                }
                p.0 = a + head + (p.0 - a - head).min(changed - 1);
            }
            true
        });
    }

    fn extend_group(&mut self, kind: EditKind) {
        self.group = if kind != EditKind::Other { Some((kind, clock::now(), self.cur)) } else { None };
    }

    /// Edits from now until `end_group` undo as one step (vim's insert session, with the change
    /// that started it).
    pub fn begin_group(&mut self) {
        self.session.get_or_insert(false);
    }

    pub fn end_group(&mut self) {
        if !self.held {
            self.session = None;
        }
        self.group = None;
    }

    /// From now until `hold(false)`, edits undo as one step: groups that begin and end inside
    /// don't end it (a vim macro, with the insert sessions it plays). After it, `end_group` ends
    /// the step (unless typing goes on).
    pub fn hold(&mut self, on: bool) {
        if on {
            self.begin_group();
        }
        self.held = on;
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
        self.splice(a.0, b.0 + 1, new);
        self.cur = end;
        self.anchor = None;
        self.changed();
        self.extend_group(kind);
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

    /// Tab / shift+tab on the cursor's line or the selected lines (not one the selection only
    /// touches at its start). Indenting leaves empty lines alone; when nothing changes, there is
    /// no undo step.
    pub fn indent(&mut self, outdent: bool) {
        let (a, b) = self.selection().unwrap_or((self.cur, self.cur));
        let last = if b.0 > a.0 && b.1 == 0 { b.0 - 1 } else { b.0 };
        let shifts: Vec<isize> = self.lines[a.0..=last]
            .iter()
            .map(|line| {
                if outdent {
                    let n = if line.starts_with('\t') {
                        1
                    } else {
                        TAB.min(line.len() - line.trim_start_matches(' ').len())
                    };
                    -(n as isize)
                } else {
                    isize::from(!line.is_empty())
                }
            })
            .collect();
        if shifts.iter().all(|&n| n == 0) {
            return;
        }
        self.checkpoint(EditKind::Other);
        let new = (a.0..=last)
            .zip(&shifts)
            .map(|(r, &n)| {
                let line = &self.lines[r];
                if n < 0 { line[n.unsigned_abs()..].to_string() } else { "\t".repeat(n as usize) + line }
            })
            .collect();
        self.splice(a.0, last + 1, new);
        let moved = |p: Pos| match p.0.checked_sub(a.0).and_then(|i| shifts.get(i)) {
            Some(&n) => (p.0, (p.1 as isize + n).max(0) as usize),
            None => p,
        };
        (self.cur, self.anchor) = (moved(self.cur), self.anchor.map(moved));
        self.changed();
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        let back = self.restore(s);
        self.redo.push(back);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        let back = self.restore(s);
        self.undo.push(back);
        true
    }

    /// Put back what a step remembers; returns the step that goes the other way.
    fn restore(&mut self, s: Step) -> Step {
        let (at, len) = (s.at, s.len.map(|_| s.lines.len()));
        self.follow_marks(at, at + s.len.unwrap_or(0), &s.lines);
        let lines = self.lines.splice(at..at + s.len.unwrap_or(0), s.lines).collect();
        let back = Step { at, len, lines, cur: self.cur, anchor: self.anchor };
        (self.cur, self.anchor) = (s.cur, s.anchor);
        self.group = None;
        if self.session.is_some() {
            self.session = Some(false); // typing on starts a new step
        }
        self.changed();
        back
    }

    // --- motions ---------------------------------------------------------------------------
    fn prev(&self, (r, c): Pos) -> Pos {
        if c > 0 {
            return (r, prev_cluster(&self.lines[r], c));
        }
        if r > 0 { (r - 1, self.lines[r - 1].len()) } else { (r, c) }
    }

    fn next(&self, (r, c): Pos) -> Pos {
        if c < self.lines[r].len() {
            return (r, next_cluster(&self.lines[r], c));
        }
        if r + 1 < self.lines.len() { (r + 1, 0) } else { (r, c) }
    }

    fn word_left(&self, (r, mut c): Pos) -> Pos {
        if c == 0 {
            return if r > 0 { (r - 1, self.lines[r - 1].len()) } else { (r, c) };
        }
        let line = &self.lines[r];
        let before = |c: usize| is_word(line[prev_cluster(line, c)..].chars().next().unwrap());
        while c > 0 && !before(c) {
            c = prev_cluster(line, c);
        }
        while c > 0 && before(c) {
            c = prev_cluster(line, c);
        }
        (r, c)
    }

    fn word_right(&self, (r, mut c): Pos) -> Pos {
        let line = &self.lines[r];
        if c == line.len() {
            return if r + 1 < self.lines.len() { (r + 1, 0) } else { (r, c) };
        }
        let at = |c: usize| is_word(line[c..].chars().next().unwrap());
        while c < line.len() && !at(c) {
            c = next_cluster(line, c);
        }
        while c < line.len() && at(c) {
            c = next_cluster(line, c);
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
        let end = if k + 1 < starts.len() { prev_cluster(line, starts[k + 1]) } else { line.len() };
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
        let mut target = if k + 1 < starts.len() { prev_cluster(line, starts[k + 1]) } else { line.len() };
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
        let (mut a, mut b) = (cluster_start(line, c), cluster_start(line, c));
        while a > 0 && is_word(line[prev_cluster(line, a)..].chars().next().unwrap()) {
            a = prev_cluster(line, a);
        }
        while b < line.len() && is_word(line[b..].chars().next().unwrap()) {
            b = next_cluster(line, b);
        }
        if a == b && b < line.len() {
            b = next_cluster(line, b);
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

    /// The lines all undo steps hold.
    fn undo_lines(d: &Document) -> usize {
        d.undo.iter().map(|s| s.lines.len()).sum()
    }

    #[test]
    fn undo_keeps_only_the_lines_an_edit_changed() {
        let big: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let mut d = doc(&big, (10_000, 0));
        for w in 0..150 {
            d.insert(&format!("w{w} "));
        }
        d.newline();
        d.indent(false);
        assert!(undo_lines(&d) <= 160, "{} lines kept", undo_lines(&d));
        let edited = d.text();
        let changed = format!("{edited}one more line");
        d.set_text(&changed); // a reload: only what differs
        assert!(d.undo.last().unwrap().lines.len() <= 2);
        while d.undo() {}
        assert_eq!(d.text(), big);
        while d.redo() {}
        assert_eq!(d.text(), changed);
        d.undo();
        assert_eq!(d.text(), edited);
    }

    #[test]
    fn undo_and_redo_restore_every_state_of_random_edits() {
        let mut seed = 7u64;
        let mut rand = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n.max(1)
        };
        let words = ["a", " ", "\n", "xy\nz", "", "\t- b", "é👩\u{200d}💻"];
        let mut d = doc("one\ntwo\nthree", (0, 0));
        let mut states = vec![(d.text(), d.cur)];
        for _ in 0..400 {
            let r = rand(d.lines.len());
            let c = rand(d.lines[r].len() + 1);
            d.move_to((r, c), false);
            let r2 = rand(d.lines.len());
            d.move_to((r2, rand(d.lines[r2].len() + 1)), rand(3) == 0);
            let before = (d.text(), d.undo.len());
            match rand(6) {
                0 | 1 => d.insert(words[rand(words.len())]),
                2 => d.backspace(rand(2) == 0),
                3 => d.delete(rand(2) == 0),
                4 => d.indent(rand(2) == 0),
                _ => d.set_text(&format!("{}\nend", d.lines[..rand(d.lines.len()) + 1].join("\n"))),
            }
            if d.undo.len() > before.1 {
                states.push((d.text(), d.cur));
            } else {
                assert_eq!(d.text(), before.0, "an edit without an undo step changed nothing");
            }
        }
        let fin = d.text();
        for (text, _) in states.iter().rev().skip(1) {
            assert!(d.undo());
            assert_eq!(&d.text(), text);
        }
        assert!(!d.undo());
        while d.redo() {}
        assert_eq!(d.text(), fin);
    }

    #[test]
    fn begin_group_makes_one_undo_step_until_end_group() {
        let mut d = doc("one two", (0, 4));
        d.begin_group();
        d.replace((0, 4), (0, 7), "", EditKind::Other); // vim's cw
        "XY Z".chars().for_each(|c| d.type_char(c));
        d.newline();
        d.type_char('W');
        d.end_group();
        assert_eq!(d.text(), "one XY Z\nW");
        d.type_char('!');
        d.undo();
        assert_eq!(d.text(), "one XY Z\nW");
        d.undo();
        assert_eq!(d.text(), "one two");
        d.redo();
        assert_eq!(d.text(), "one XY Z\nW");
        // a reload inside a group is a step of its own
        d.begin_group();
        d.type_char('a');
        d.set_text("reloaded");
        d.type_char('b');
        d.end_group();
        d.undo();
        assert_eq!(d.text(), "reloaded");
        d.undo();
        d.undo();
        assert_eq!(d.text(), "one XY Z\nW");
        // an undo inside a group: what is typed after it is a new step
        d.begin_group();
        d.type_char('a');
        d.undo();
        d.type_char('b');
        d.type_char('c');
        d.end_group();
        d.undo();
        assert_eq!(d.text(), "one XY Z\nW");
    }

    #[test]
    fn indent_takes_the_lines_a_selection_covers_and_skips_empty_ones() {
        // a selection ending at the start of a line leaves that line alone
        let mut d = doc("- a\n- b\n- c", (0, 0));
        d.move_to((1, 0), true);
        d.indent(false);
        assert_eq!(d.text(), "\t- a\n- b\n- c");
        assert_eq!((d.anchor, d.cur), (Some((0, 1)), (1, 0)));
        let mut d = doc("- a\n\n  \nb", (0, 0));
        d.select_all();
        d.indent(false);
        assert_eq!(d.text(), "\t- a\n\n\t  \n\tb");
        // nothing to outdent: no undo step, so ctrl+z undoes the edit before
        let mut d = doc("x\nplain", (0, 0));
        d.type_char('Z');
        d.move_to((1, 2), false);
        d.indent(true);
        assert_eq!(d.text(), "Zx\nplain");
        d.undo();
        assert_eq!(d.text(), "x\nplain");
    }

    #[test]
    fn character_clusters_move_and_delete_as_one() {
        let zwj = "👩\u{200d}💻";
        let mut d = doc(&format!("a{zwj}b🇯🇵c"), (0, 0));
        d.right(false, false);
        d.right(false, false);
        d.type_char('X');
        assert_eq!(d.text(), format!("a{zwj}Xb🇯🇵c"));
        d.doc_end(false);
        d.left(false, false);
        d.backspace(false);
        assert_eq!(d.text(), format!("a{zwj}Xbc"));
        d.left(false, false);
        d.delete(false);
        assert_eq!(d.text(), format!("a{zwj}Xc"));
        let mut d = doc("e\u{301}x", (0, 0));
        d.right(false, false);
        d.type_char('Z');
        assert_eq!(d.text(), "e\u{301}Zx");
        // word moves and double-click take a letter with its accent
        let mut d = doc("caf\u{65}\u{301} au", (0, 0));
        d.right(false, true);
        assert_eq!(d.cur, (0, 6));
        d.left(false, true);
        assert_eq!(d.cur, (0, 0));
        d.select_word((0, 3));
        assert_eq!(d.selected_text(), "cafe\u{301}");
        // keycaps, skin tones, tag flags
        for cluster in
            ["1\u{fe0f}\u{20e3}", "👍🏽", "🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}", "❤\u{fe0f}"]
        {
            let text = format!("<{cluster}>");
            assert_eq!(next_cluster(&text, 1), 1 + cluster.len(), "{cluster:?}");
            assert_eq!(prev_cluster(&text, 1 + cluster.len()), 1, "{cluster:?}");
        }
        // a run of flag letters pairs up from its start
        let flags = "🇯🇵🇫🇷🇩";
        assert_eq!(prev_cluster(flags, flags.len()), 16);
        assert_eq!(prev_cluster(flags, 16), 8);
        assert_eq!(cluster_start(flags, 12), 8);
    }

    #[test]
    fn end_and_vertical_moves_land_on_whole_clusters_of_wrapped_rows() {
        for unit in ["🇯🇵", "e\u{301}", "👩\u{200d}💻"] {
            let line = unit.repeat(60);
            let mut d = doc(&format!("{}\n{line}", "x".repeat(60)), (1, 0));
            d.end(false, 20);
            assert_eq!(cluster_start(&line, d.cur.1), d.cur.1, "End on {unit:?}");
            assert!(d.cur.1 < line.len());
            d.move_to((0, 59), false);
            d.vertical(1, 20, false); // from the end of "x" * 60's last row onto the first wrapped row
            assert_eq!(d.cur.0, 1);
            assert_eq!(cluster_start(&line, d.cur.1), d.cur.1, "down onto {unit:?}");
            let mid = prev_boundary(&line, line.len()); // inside the last cluster
            assert_eq!(col_at_x(&line, 0, mid, 1000), line.len() - unit.len());
        }
    }

    #[test]
    fn format_characters_take_a_cell_and_stand_alone() {
        for ch in [
            '\u{202e}',
            '\u{202c}',
            '\u{200e}',
            '\u{200f}',
            '\u{2060}',
            '\u{feff}',
            '\u{ad}',
            '\u{61c}',
            '\u{180e}',
            '\u{2066}',
            '\u{e0001}',
        ] {
            assert_eq!(char_width(ch), 1, "{ch:?}");
            assert_eq!(text_width(&format!("a{ch}b")), 3, "{ch:?}");
            assert_eq!(next_cluster(&format!("a{ch}b"), 0), 1, "{ch:?}");
        }
        for ch in ['\u{fe0e}', '\u{301}', '\u{1160}', '\u{d7b0}', '\u{20e3}', '\u{200d}'] {
            assert_eq!(char_width(ch), 0, "{ch:?}");
        }
    }

    #[test]
    fn wrap_never_breaks_between_a_space_and_its_combining_mark() {
        let line = "aaaa \u{301}bbbb";
        let starts = wrap(line, 5);
        assert!(starts.iter().all(|&s| cluster_start(line, s) == s), "{starts:?}");
    }
}
