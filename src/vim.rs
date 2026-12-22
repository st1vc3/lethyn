//! Vim-style modal editing for the editor pane (opt-in with `editor: vim: true`).
//!
//! Normal, insert, visual and visual-line modes; counts, operators (d c y > <) with motions
//! and text objects, registers, search, and a few `:` commands. Insert mode is the pane's
//! ordinary editing; everything else is handled here, on the pane's Document.

use crate::editor::{Document, EditKind, Pos, col_at_x, next_boundary, prev_boundary, text_width};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
        }
    }
}

/// What a vim key asks the rest of the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Save,
    Quit,
    SaveQuit,
    /// `:e name`: open or create a note
    Open(String),
    /// `:rename name`
    Rename(String),
    /// `:view [name]`: show Markdown another way (the next view, or the one named)
    View(String),
    /// `gf`: follow the link under the cursor
    Follow,
    /// `ctrl+o` / `ctrl+i`
    Back,
    Forward,
    /// `ctrl+w` + h j k l
    Pane(char),
    /// text went to the register (and the system clipboard)
    Yanked,
    /// `zz` `zt` `zb`: scroll the cursor line to the middle, top or bottom
    Scroll(char),
    Message(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class(c: char, big: bool) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// The document as one character sequence ('\n' between lines), with each character's position.
struct Flat {
    chars: Vec<char>,
    pos: Vec<Pos>,
}

impl Flat {
    fn new(doc: &Document) -> Flat {
        let (mut chars, mut pos) = (vec![], vec![]);
        for (r, line) in doc.lines.iter().enumerate() {
            for (c, ch) in line.char_indices() {
                chars.push(ch);
                pos.push((r, c));
            }
            if r + 1 < doc.lines.len() {
                chars.push('\n');
                pos.push((r, line.len()));
            }
        }
        let last = doc.lines.len() - 1;
        pos.push((last, doc.lines[last].len())); // end sentinel
        Flat { chars, pos }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn index(&self, p: Pos) -> usize {
        self.pos.partition_point(|&q| q < p)
    }

    fn cls(&self, i: usize, big: bool) -> Class {
        class(self.chars[i], big)
    }

    fn empty_line_at(&self, i: usize) -> bool {
        self.chars[i] == '\n' && (i == 0 || self.chars[i - 1] == '\n')
    }
}

fn word_forward(f: &Flat, mut i: usize, big: bool) -> usize {
    let n = f.len();
    if i >= n {
        return n;
    }
    let c0 = f.cls(i, big);
    if c0 != Class::Space {
        while i < n && f.cls(i, big) == c0 {
            i += 1;
        }
    }
    while i < n && f.cls(i, big) == Class::Space {
        if f.chars[i] == '\n' && i + 1 < n && f.chars[i + 1] == '\n' {
            return i + 1; // an empty line counts as a word
        }
        i += 1;
    }
    i
}

fn word_end(f: &Flat, i: usize, big: bool) -> usize {
    let n = f.len();
    let mut j = i + 1;
    while j < n && f.cls(j, big) == Class::Space {
        j += 1;
    }
    if j >= n {
        return n.saturating_sub(1).max(i);
    }
    let c = f.cls(j, big);
    while j + 1 < n && f.cls(j + 1, big) == c {
        j += 1;
    }
    j
}

fn word_back(f: &Flat, i: usize, big: bool) -> usize {
    if i == 0 {
        return 0;
    }
    let mut j = i - 1;
    while j > 0 && f.cls(j, big) == Class::Space {
        if f.empty_line_at(j) {
            return j;
        }
        j -= 1;
    }
    let c = f.cls(j, big);
    while j > 0 && f.cls(j - 1, big) == c {
        j -= 1;
    }
    j
}

/// A motion's reach: exclusive or inclusive of the end character, or whole lines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reach {
    Exclusive,
    Inclusive,
    Lines,
}

pub struct Vim {
    pub mode: Mode,
    keys: Vec<String>,
    /// ":" "/" or "?" and what was typed after it
    pub cmdline: Option<String>,
    search: Option<(String, bool)>,
    find: Option<(char, char)>,
    /// the unnamed register: text, and whether it holds whole lines
    pub register: (String, bool),
    /// the command in progress was given a count (`1G` is line 1, `G` the last line)
    counted: bool,
}

impl Default for Vim {
    fn default() -> Vim {
        Vim {
            mode: Mode::Normal,
            keys: vec![],
            cmdline: None,
            search: None,
            find: None,
            register: (String::new(), false),
            counted: false,
        }
    }
}

fn line_len(doc: &Document, r: usize) -> usize {
    doc.lines[r].len()
}

/// The last character of a line (normal mode can't sit past it).
fn last_char(doc: &Document, r: usize) -> usize {
    prev_boundary(&doc.lines[r], line_len(doc, r))
}

fn first_non_blank(doc: &Document, r: usize) -> usize {
    let line = &doc.lines[r];
    line.len() - line.trim_start().len()
}

fn clamp_normal(doc: &Document, (r, c): Pos) -> Pos {
    (r, c.min(last_char(doc, r)))
}

/// Pending keys typed so far in normal or visual mode.
pub fn pending(v: &Vim) -> String {
    v.keys.concat()
}

impl Vim {
    /// Insert mode: what is typed until Esc (and the change that started it) undoes as one step.
    pub fn enter_insert(&mut self, doc: &mut Document) {
        self.mode = Mode::Insert;
        doc.anchor = None;
        doc.begin_group();
    }

    /// Esc in insert mode: back to normal, the cursor onto the last character typed.
    pub fn leave_insert(&mut self, doc: &mut Document) {
        self.mode = Mode::Normal;
        doc.end_group();
        let (r, c) = doc.cur;
        doc.move_to((r, if c > 0 { prev_boundary(&doc.lines[r], c) } else { 0 }), false);
    }

    /// Keep the cursor on a character after a mouse click in normal mode.
    pub fn settle(&mut self, doc: &mut Document) {
        if matches!(self.mode, Mode::Visual | Mode::VisualLine) && doc.anchor.is_none() {
            self.mode = Mode::Normal; // a plain click ends visual mode
        }
        if self.mode == Mode::Normal && doc.selection().is_some() {
            self.mode = Mode::Visual; // a mouse drag selected text
            let c = doc.cur;
            doc.cur = (c.0, prev_boundary(&doc.lines[c.0], c.1));
        }
        if self.mode == Mode::Normal {
            doc.cur = clamp_normal(doc, doc.cur);
        }
    }

    /// The selected range for drawing: visual mode includes the character under the cursor.
    pub fn selection(&self, doc: &Document) -> Option<(Pos, Pos)> {
        let a = doc.anchor?;
        let (lo, hi) = if a <= doc.cur { (a, doc.cur) } else { (doc.cur, a) };
        match self.mode {
            Mode::Visual => Some((lo, (hi.0, next_boundary(&doc.lines[hi.0], hi.1)))),
            Mode::VisualLine => Some(((lo.0, 0), (hi.0, line_len(doc, hi.0)))),
            _ => doc.selection(),
        }
    }

    /// Handle a key in normal, visual or command-line mode. `page` is the editor height in rows.
    pub fn key(&mut self, doc: &mut Document, key: &str, page: usize) -> Vec<Action> {
        if self.cmdline.is_some() {
            return self.cmdline_key(doc, key);
        }
        if key == "esc" {
            self.keys.clear();
            if self.mode != Mode::Normal {
                self.mode = Mode::Normal;
                doc.anchor = None;
                doc.cur = clamp_normal(doc, doc.cur);
            }
            return vec![];
        }
        self.keys.push(key.to_string());
        match self.run(doc, page) {
            Some(actions) => {
                self.keys.clear();
                if self.mode == Mode::Normal {
                    doc.cur = clamp_normal(doc, doc.cur);
                }
                actions
            }
            None => vec![], // waiting for more keys
        }
    }

    fn cmdline_key(&mut self, doc: &mut Document, key: &str) -> Vec<Action> {
        let line = self.cmdline.as_mut().unwrap();
        match key {
            "esc" => self.cmdline = None,
            "backspace" => {
                line.pop();
                if line.is_empty() {
                    self.cmdline = None;
                }
            }
            "enter" => {
                let line = self.cmdline.take().unwrap();
                let (kind, text) = line.split_at(1);
                return match kind {
                    ":" => command(doc, text.trim()),
                    _ => {
                        if !text.is_empty() {
                            self.search = Some((text.to_string(), kind == "?"));
                        }
                        self.search_next(doc, false, 1)
                    }
                };
            }
            k if k.chars().count() == 1 => line.push_str(k),
            " " => line.push(' '),
            _ => {}
        }
        vec![]
    }

    fn search_next(&mut self, doc: &mut Document, reverse: bool, count: usize) -> Vec<Action> {
        let Some((pat, back)) = self.search.clone() else {
            return vec![Action::Message("No previous search".into())];
        };
        let backward = back != reverse;
        let smart = |s: &str| if pat.chars().any(char::is_uppercase) { s.to_string() } else { s.to_lowercase() };
        let needle = smart(&pat);
        let text = doc.text();
        let hay = smart(&text);
        // Byte offsets in `hay` match `text` only when lowercasing kept lengths; fall back to text.
        let hay = if hay.len() == text.len() { hay } else { text.clone() };
        let starts: Vec<usize> = hay.match_indices(&needle).map(|(i, _)| i).collect();
        if starts.is_empty() {
            return vec![Action::Message(format!("Not found: {pat}"))];
        }
        let line_starts: Vec<usize> =
            doc.lines.iter().scan(0, |acc, l| Some(std::mem::replace(acc, *acc + l.len() + 1))).collect();
        let at = line_starts[doc.cur.0] + doc.cur.1;
        let mut target = at;
        for _ in 0..count {
            target = if backward {
                *starts.iter().rev().find(|&&s| s < target).unwrap_or(starts.last().unwrap())
            } else {
                *starts.iter().find(|&&s| s > target).unwrap_or(&starts[0])
            };
        }
        let r = line_starts.partition_point(|&s| s <= target) - 1;
        doc.move_to((r, target - line_starts[r]), self.mode != Mode::Normal);
        vec![]
    }

    /// Interpret the pending keys. None: incomplete, wait for more.
    fn run(&mut self, doc: &mut Document, page: usize) -> Option<Vec<Action>> {
        let keys = self.keys.clone();
        let mut i = 0;
        let mut count = 0usize;
        while i < keys.len()
            && keys[i].len() == 1
            && keys[i].as_bytes()[0].is_ascii_digit()
            && !(count == 0 && keys[i] == "0")
        {
            count = count * 10 + (keys[i].as_bytes()[0] - b'0') as usize;
            i += 1;
        }
        let k = keys.get(i)?;
        self.counted = count > 0;
        let visual = matches!(self.mode, Mode::Visual | Mode::VisualLine);
        let n = count.max(1);
        let rest = &keys[i + 1..];

        // Operators: d c y > <, followed by a motion, a text object, or themselves (whole lines).
        if matches!(k.as_str(), "d" | "c" | "y" | ">" | "<") {
            if visual {
                return Some(self.operate_visual(doc, k));
            }
            let mut j = 0;
            let mut count2 = 0usize;
            while j < rest.len()
                && rest[j].len() == 1
                && rest[j].as_bytes()[0].is_ascii_digit()
                && !(count2 == 0 && rest[j] == "0")
            {
                count2 = count2 * 10 + (rest[j].as_bytes()[0] - b'0') as usize;
                j += 1;
            }
            let total = count.max(1) * count2.max(1);
            self.counted = count > 0 || count2 > 0;
            let m = rest.get(j)?;
            if m == k {
                let r = doc.cur.0;
                let end = (r + total - 1).min(doc.lines.len() - 1);
                return Some(self.operate(doc, k, (r, 0), (end, 0), Reach::Lines));
            }
            if (m == "i" || m == "a") && rest.len() > j + 1 {
                let Some((a, b)) = text_object(doc, m == "a", &rest[j + 1]) else { return Some(vec![]) };
                return Some(self.operate(doc, k, a, b, Reach::Exclusive));
            }
            if m == "i" || m == "a" {
                return None;
            }
            // cw / cW act like ce / cE, as in vim
            let motion = match (k.as_str(), m.as_str()) {
                ("c", "w") => "e",
                ("c", "W") => "E",
                (_, other) => other,
            };
            let mut motion_keys = vec![motion.to_string()];
            motion_keys.extend(rest[j + 1..].iter().cloned());
            return match self.motion(doc, &motion_keys, total, page, true) {
                Motion::Pending => None,
                Motion::Invalid => Some(vec![]),
                Motion::To(p, reach) => {
                    let mut reach = reach;
                    let mut end = p;
                    // dw on the last word of a line stops at the line's end
                    if motion == "w" && end.0 > doc.cur.0 && reach == Reach::Exclusive {
                        end = (doc.cur.0, line_len(doc, doc.cur.0));
                        if end <= doc.cur {
                            reach = Reach::Inclusive;
                        }
                    }
                    Some(self.operate(doc, k, doc.cur, end, reach))
                }
            };
        }

        if visual && (k == "i" || k == "a") {
            let obj = rest.first()?;
            if let Some((a, b)) = text_object(doc, k == "a", obj) {
                doc.anchor = Some(a);
                doc.cur = (b.0, prev_boundary(&doc.lines[b.0], b.1));
            }
            return Some(vec![]);
        }

        let mut out = vec![];
        let (r, c) = doc.cur;
        match k.as_str() {
            "o" if visual => {
                let a = doc.anchor.unwrap_or(doc.cur);
                (doc.anchor, doc.cur) = (Some(doc.cur), a);
            }
            "i" => self.enter_insert(doc),
            "a" => {
                self.enter_insert(doc);
                doc.move_to((r, next_boundary(&doc.lines[r], c)), false);
            }
            "I" => {
                self.enter_insert(doc);
                doc.move_to((r, first_non_blank(doc, r)), false);
            }
            "A" => {
                self.enter_insert(doc);
                doc.move_to((r, line_len(doc, r)), false);
            }
            "o" | "O" => {
                let indent = doc.lines[r][..first_non_blank(doc, r)].to_string();
                self.enter_insert(doc);
                if k == "o" {
                    let end = (r, line_len(doc, r));
                    doc.replace(end, end, &format!("\n{indent}"), EditKind::Other);
                } else {
                    doc.replace((r, 0), (r, 0), &format!("{indent}\n"), EditKind::Other);
                    doc.move_to((r, indent.len()), false);
                }
            }
            "v" | "V" => {
                let mode = if k == "v" { Mode::Visual } else { Mode::VisualLine };
                if self.mode == mode {
                    self.mode = Mode::Normal;
                    doc.anchor = None;
                } else {
                    if !visual {
                        doc.anchor = Some(doc.cur);
                    }
                    self.mode = mode;
                }
            }
            "x" | "X" if visual => out = self.operate_visual(doc, "d"),
            "J" if visual => {
                let (a, b) = self.selection(doc).unwrap_or((doc.cur, doc.cur));
                join(doc, a.0, (b.0 - a.0).max(1));
                self.mode = Mode::Normal;
                doc.anchor = None;
            }
            "~" if visual => {
                let (a, b) = self.selection(doc).unwrap_or((doc.cur, doc.cur));
                toggle_case(doc, a, b);
                self.mode = Mode::Normal;
                doc.anchor = None;
            }
            "x" => {
                let end = (0..n).fold(c, |e, _| if e < line_len(doc, r) { next_boundary(&doc.lines[r], e) } else { e });
                if end > c {
                    self.register = (doc.lines[r][c..end].to_string(), false);
                    doc.replace((r, c), (r, end), "", EditKind::Other);
                }
            }
            "X" => {
                let start = (0..n).fold(c, |s, _| prev_boundary(&doc.lines[r], s));
                if start < c {
                    self.register = (doc.lines[r][start..c].to_string(), false);
                    doc.replace((r, start), (r, c), "", EditKind::Other);
                }
            }
            "D" => out = self.operate(doc, "d", doc.cur, (r, line_len(doc, r)), Reach::Exclusive),
            "C" => out = self.operate(doc, "c", doc.cur, (r, line_len(doc, r)), Reach::Exclusive),
            "s" => {
                let end = (0..n).fold(c, |e, _| next_boundary(&doc.lines[r], e));
                out = self.operate(doc, "c", doc.cur, (r, end), Reach::Exclusive);
            }
            "S" => out = self.operate(doc, "c", (r, 0), ((r + n - 1).min(doc.lines.len() - 1), 0), Reach::Lines),
            "Y" => out = self.operate(doc, "y", (r, 0), ((r + n - 1).min(doc.lines.len() - 1), 0), Reach::Lines),
            "p" | "P" => self.put(doc, k == "p", n),
            "u" => {
                for _ in 0..n {
                    if !doc.undo() {
                        out.push(Action::Message("Already at oldest change".into()));
                        break;
                    }
                }
            }
            "ctrl+r" => {
                for _ in 0..n {
                    if !doc.redo() {
                        out.push(Action::Message("Already at newest change".into()));
                        break;
                    }
                }
            }
            "r" => {
                let ch = rest.first()?;
                if ch.chars().count() == 1 || ch == "space" {
                    let ch = if ch == "space" { " " } else { ch.as_str() };
                    let mut end = c;
                    for _ in 0..n {
                        end = next_boundary(&doc.lines[r], end);
                    }
                    if end > c && doc.lines[r][c..end].chars().count() == n {
                        doc.replace((r, c), (r, end), &ch.repeat(n), EditKind::Other);
                        doc.move_to((r, prev_boundary(&doc.lines[r], c + ch.len() * n)), false);
                    }
                }
            }
            "J" => join(doc, r, n.max(2) - 1),
            "~" => {
                let end = (0..n).fold(c, |e, _| next_boundary(&doc.lines[r], e));
                toggle_case(doc, (r, c), (r, end));
                doc.move_to((r, end), false);
            }
            ":" | "/" | "?" => self.cmdline = Some(k.clone()),
            "n" | "N" => out = self.search_next(doc, k == "N", n),
            "g" if rest.first().is_some_and(|s| s == "f") => out.push(Action::Follow),
            "enter" if crate::markdown::link_at(&doc.lines[r], c).is_some() => out.push(Action::Follow),
            "ctrl+o" => out.push(Action::Back),
            "ctrl+i" => out.push(Action::Forward),
            "ctrl+w" => {
                let dir = rest.first()?;
                match dir.as_str() {
                    "h" | "j" | "k" | "l" | "w" => out.push(Action::Pane(dir.chars().next().unwrap())),
                    _ => {}
                }
            }
            "z" => {
                let how = rest.first()?;
                let kind = match how.as_str() {
                    "z" => 'z',
                    "t" | "enter" => 't',
                    "b" | "-" => 'b',
                    _ => return Some(vec![]),
                };
                out.push(Action::Scroll(kind));
            }
            _ => {
                let mut motion_keys = vec![k.clone()];
                motion_keys.extend(rest.iter().cloned());
                match self.motion(doc, &motion_keys, n, page, false) {
                    Motion::Pending => return None,
                    Motion::Invalid => {}
                    Motion::To(p, reach) => {
                        let keep_goal =
                            matches!(k.as_str(), "j" | "k" | "down" | "up" | "ctrl+n" | "ctrl+p" | "ctrl+d" | "ctrl+u");
                        let p = if reach == Reach::Lines && !keep_goal { (p.0, first_non_blank(doc, p.0)) } else { p };
                        doc.move_to_keep(p, visual, keep_goal);
                    }
                }
            }
        }
        Some(out)
    }

    /// Where a motion lands. `operator`: an operator is waiting for this motion.
    fn motion(&mut self, doc: &mut Document, keys: &[String], n: usize, page: usize, operator: bool) -> Motion {
        let Some(k) = keys.first() else { return Motion::Pending };
        let (r, c) = doc.cur;
        let last = doc.lines.len() - 1;
        let f = || Flat::new(doc);
        let at = |f: &Flat, i: usize| f.pos[i.min(f.len())];
        let step = |p: Pos, fwd: bool| {
            if fwd { (p.0, next_boundary(&doc.lines[p.0], p.1)) } else { (p.0, prev_boundary(&doc.lines[p.0], p.1)) }
        };
        let to = |p: Pos, reach| Motion::To(p, reach);
        match k.as_str() {
            "h" | "left" | "backspace" => to((0..n).fold((r, c), |p, _| step(p, false)), Reach::Exclusive),
            "l" | "right" | "space" | " " => {
                let limit = if operator { line_len(doc, r) } else { last_char(doc, r) };
                let mut p = (r, c);
                for _ in 0..n {
                    let q = step(p, true);
                    if q.1 > limit {
                        break;
                    }
                    p = q;
                }
                to(p, Reach::Exclusive)
            }
            "j" | "k" | "down" | "up" | "ctrl+n" | "ctrl+p" | "ctrl+d" | "ctrl+u" => {
                let down = matches!(k.as_str(), "j" | "down" | "ctrl+n" | "ctrl+d");
                let lines = if matches!(k.as_str(), "ctrl+d" | "ctrl+u") { (page / 2).max(1) } else { n };
                let target = if down { (r + lines).min(last) } else { r.saturating_sub(lines) };
                if target == r && !operator {
                    return Motion::Invalid;
                }
                let goal = *doc.goal_x.get_or_insert_with(|| text_width(&doc.lines[r][..c]));
                let line = &doc.lines[target];
                to((target, col_at_x(line, 0, line.len(), goal as i64)), Reach::Lines)
            }
            "w" | "W" => {
                let f = f();
                to(at(&f, (0..n).fold(f.index((r, c)), |i, _| word_forward(&f, i, k == "W"))), Reach::Exclusive)
            }
            "e" | "E" => {
                let f = f();
                to(at(&f, (0..n).fold(f.index((r, c)), |i, _| word_end(&f, i, k == "E"))), Reach::Inclusive)
            }
            "b" | "B" => {
                let f = f();
                to(at(&f, (0..n).fold(f.index((r, c)), |i, _| word_back(&f, i, k == "B"))), Reach::Exclusive)
            }
            "0" | "home" => to((r, 0), Reach::Exclusive),
            "^" => to((r, first_non_blank(doc, r)), Reach::Exclusive),
            "$" | "end" => {
                let t = (r + n - 1).min(last);
                to(
                    (t, if operator { line_len(doc, t) } else { last_char(doc, t) }),
                    if operator { Reach::Exclusive } else { Reach::Inclusive },
                )
            }
            "G" => to(((if self.counted { n } else { last + 1 }).clamp(1, last + 1) - 1, 0), Reach::Lines),
            "g" => match keys.get(1).map(String::as_str) {
                None => Motion::Pending,
                Some("g") => to(((n.max(1)).min(last + 1) - 1, 0), Reach::Lines),
                Some("e") => {
                    let f = f();
                    let mut i = f.index((r, c));
                    for _ in 0..n {
                        i = word_back(&f, i, false);
                    }
                    to(at(&f, i), Reach::Inclusive)
                }
                _ => Motion::Invalid,
            },
            "}" | "{" => {
                let fwd = k == "}";
                let mut t = r;
                for _ in 0..n {
                    // skip blank lines, then the paragraph, landing on the next blank line
                    let blank = |i: usize| doc.lines[i].trim().is_empty();
                    if fwd {
                        while t < last && blank(t) {
                            t += 1;
                        }
                        while t < last && !blank(t) {
                            t += 1;
                        }
                    } else {
                        while t > 0 && blank(t) {
                            t -= 1;
                        }
                        while t > 0 && !blank(t) {
                            t -= 1;
                        }
                    }
                }
                let col = if fwd && t == last && !doc.lines[t].trim().is_empty() { line_len(doc, t) } else { 0 };
                to((t, col), Reach::Exclusive)
            }
            "f" | "t" | "F" | "T" => {
                let Some(ch) = keys.get(1) else { return Motion::Pending };
                let ch = if ch == "space" { ' ' } else { ch.chars().next().unwrap_or(' ') };
                self.find = Some((k.chars().next().unwrap(), ch));
                find_in_line(doc, k.chars().next().unwrap(), ch, n)
            }
            ";" | "," => match self.find {
                None => Motion::Invalid,
                Some((kind, ch)) => {
                    let kind = if k == "," {
                        match kind {
                            'f' => 'F',
                            'F' => 'f',
                            't' => 'T',
                            _ => 't',
                        }
                    } else {
                        kind
                    };
                    find_in_line(doc, kind, ch, n)
                }
            },
            "n" | "N" => {
                let before = doc.cur;
                self.search_next(doc, k == "N", n);
                let p = doc.cur;
                doc.cur = before;
                to(p, Reach::Exclusive)
            }
            _ => Motion::Invalid,
        }
    }

    /// Apply operator `op` from `a` to `b` (either order).
    fn operate(&mut self, doc: &mut Document, op: &str, a: Pos, b: Pos, reach: Reach) -> Vec<Action> {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if reach == Reach::Lines {
            let (r0, r1) = (lo.0, hi.0);
            let text: String = doc.lines[r0..=r1].iter().map(|l| format!("{l}\n")).collect();
            match op {
                "y" => {
                    self.register = (text, true);
                    doc.move_to((r0, doc.cur.1.min(last_char(doc, r0))), false);
                    return vec![Action::Yanked];
                }
                ">" | "<" => {
                    let (cur, anchor) = (doc.cur, doc.anchor);
                    doc.anchor = Some((r0, 0));
                    doc.cur = (r1, line_len(doc, r1));
                    doc.indent(op == "<");
                    doc.anchor = anchor.filter(|_| false);
                    doc.move_to((cur.0, first_non_blank(doc, cur.0)), false);
                    return vec![];
                }
                "c" => {
                    self.register = (text, true);
                    let indent = doc.lines[r0][..first_non_blank(doc, r0)].to_string();
                    doc.begin_group();
                    doc.replace((r0, 0), (r1, line_len(doc, r1)), &indent, EditKind::Other);
                    self.enter_insert(doc);
                    return vec![Action::Yanked];
                }
                _ => {
                    self.register = (text, true);
                    let last = doc.lines.len() - 1;
                    if r1 < last {
                        doc.replace((r0, 0), (r1 + 1, 0), "", EditKind::Other);
                    } else if r0 > 0 {
                        doc.replace((r0 - 1, line_len(doc, r0 - 1)), (r1, line_len(doc, r1)), "", EditKind::Other);
                    } else {
                        doc.replace((r0, 0), (r1, line_len(doc, r1)), "", EditKind::Other);
                    }
                    let r = r0.min(doc.lines.len() - 1);
                    doc.move_to((r, first_non_blank(doc, r)), false);
                    return vec![Action::Yanked];
                }
            }
        }
        let hi = if reach == Reach::Inclusive && hi.1 < line_len(doc, hi.0) {
            (hi.0, next_boundary(&doc.lines[hi.0], hi.1))
        } else {
            hi
        };
        if lo == hi && op != "c" {
            return vec![];
        }
        let text = doc.get_text(lo, hi);
        match op {
            "y" => {
                self.register = (text, false);
                doc.move_to(lo, false);
                vec![Action::Yanked]
            }
            ">" | "<" => self.operate(doc, op, lo, hi, Reach::Lines),
            "c" => {
                self.register = (text, false);
                doc.begin_group();
                doc.replace(lo, hi, "", EditKind::Other);
                self.enter_insert(doc);
                vec![Action::Yanked]
            }
            _ => {
                self.register = (text, false);
                doc.replace(lo, hi, "", EditKind::Other);
                vec![Action::Yanked]
            }
        }
    }

    fn operate_visual(&mut self, doc: &mut Document, op: &str) -> Vec<Action> {
        let line_mode = self.mode == Mode::VisualLine;
        let anchor = doc.anchor.unwrap_or(doc.cur);
        let cur = doc.cur;
        self.mode = Mode::Normal;
        doc.anchor = None;
        if line_mode {
            self.operate(doc, op, anchor, cur, Reach::Lines)
        } else {
            self.operate(doc, op, anchor, cur, Reach::Inclusive)
        }
    }

    fn put(&mut self, doc: &mut Document, after: bool, n: usize) {
        let (text, lines) = self.register.clone();
        if text.is_empty() {
            return;
        }
        let (r, c) = doc.cur;
        if lines {
            let body = text.repeat(n);
            if after {
                let end = (r, line_len(doc, r));
                doc.replace(end, end, &format!("\n{}", body.trim_end_matches('\n')), EditKind::Other);
                doc.move_to((r + 1, first_non_blank(doc, r + 1)), false);
            } else {
                doc.replace((r, 0), (r, 0), &body, EditKind::Other);
                doc.move_to((r, first_non_blank(doc, r)), false);
            }
        } else {
            let at = if after && !doc.lines[r].is_empty() { (r, next_boundary(&doc.lines[r], c)) } else { (r, c) };
            doc.replace(at, at, &text.repeat(n), EditKind::Other);
            let end = doc.cur;
            doc.move_to((end.0, prev_boundary(&doc.lines[end.0], end.1)), false);
        }
    }
}

enum Motion {
    Pending,
    Invalid,
    To(Pos, Reach),
}

fn find_in_line(doc: &Document, kind: char, ch: char, n: usize) -> Motion {
    let (r, c) = doc.cur;
    let line = &doc.lines[r];
    let mut hits = 0;
    if kind == 'f' || kind == 't' {
        let start = next_boundary(line, c);
        for (i, x) in line[start..].char_indices() {
            if x == ch {
                hits += 1;
                if hits == n {
                    let p = start + i;
                    let p = if kind == 't' { prev_boundary(line, p) } else { p };
                    return Motion::To((r, p), Reach::Inclusive);
                }
            }
        }
    } else {
        for (i, x) in line[..c].char_indices().rev() {
            if x == ch {
                hits += 1;
                if hits == n {
                    let p = if kind == 'T' { next_boundary(line, i) } else { i };
                    return Motion::To((r, p), Reach::Exclusive);
                }
            }
        }
    }
    Motion::Invalid
}

/// The range of a text object (`around`: include surroundings) at the cursor.
fn text_object(doc: &Document, around: bool, obj: &str) -> Option<(Pos, Pos)> {
    let (r, c) = doc.cur;
    let line = &doc.lines[r];
    match obj {
        "w" | "W" => {
            let big = obj == "W";
            let f = Flat::new(doc);
            let i = f.index((r, c));
            if i >= f.len() {
                return None;
            }
            let cls = f.cls(i, big);
            let (mut a, mut b) = (i, i);
            while a > 0 && f.cls(a - 1, big) == cls && f.chars[a - 1] != '\n' {
                a -= 1;
            }
            while b < f.len() && f.cls(b, big) == cls && f.chars[b] != '\n' {
                b += 1;
            }
            if around {
                let b0 = b;
                while b < f.len() && f.chars[b] != '\n' && f.cls(b, big) == Class::Space {
                    b += 1;
                }
                if b == b0 {
                    while a > 0 && f.chars[a - 1] != '\n' && f.cls(a - 1, big) == Class::Space {
                        a -= 1;
                    }
                }
            }
            Some((f.pos[a], f.pos[b]))
        }
        "\"" | "'" | "`" => {
            let q = obj.chars().next()?;
            // up to and including the character under the cursor
            let c = c.min(line.len());
            let upto = line[c..].chars().next().map_or(line.len(), |ch| c + ch.len_utf8());
            let before = line[..upto].rfind(q)?;
            let after = line[before + 1..].find(q).map(|i| before + 1 + i)?;
            if around { Some(((r, before), (r, after + 1))) } else { Some(((r, before + 1), (r, after))) }
        }
        "(" | ")" | "b" | "[" | "]" | "{" | "}" | "B" | "<" | ">" => {
            let (open, close) = match obj {
                "(" | ")" | "b" => ('(', ')'),
                "[" | "]" => ('[', ']'),
                "<" | ">" => ('<', '>'),
                _ => ('{', '}'),
            };
            let f = Flat::new(doc);
            if f.len() == 0 {
                return None;
            }
            let i = f.index((r, c));
            let mut depth = 0;
            let mut a = None;
            let mut k = i.min(f.len().saturating_sub(1)) + 1;
            while k > 0 {
                k -= 1;
                let ch = f.chars[k];
                if ch == close && k != i {
                    depth += 1;
                } else if ch == open {
                    if depth == 0 {
                        a = Some(k);
                        break;
                    }
                    depth -= 1;
                }
            }
            let a = a?;
            let mut depth = 0;
            let mut b = None;
            for (k, &ch) in f.chars.iter().enumerate().skip(a + 1) {
                if ch == open {
                    depth += 1;
                } else if ch == close {
                    if depth == 0 {
                        b = Some(k);
                        break;
                    }
                    depth -= 1;
                }
            }
            let b = b?;
            if around { Some((f.pos[a], f.pos[b + 1])) } else { Some((f.pos[a + 1], f.pos[b])) }
        }
        _ => None,
    }
}

/// Join `n` lines below `r` onto it, with single spaces (vim's J).
fn join(doc: &mut Document, r: usize, n: usize) {
    for _ in 0..n {
        if r + 1 >= doc.lines.len() {
            break;
        }
        let end = line_len(doc, r);
        let next = &doc.lines[r + 1];
        let skip = next.len() - next.trim_start().len();
        let sep = if doc.lines[r].ends_with(' ') || next.trim().is_empty() || end == 0 { "" } else { " " };
        doc.replace((r, end), (r + 1, skip), sep, EditKind::Other);
        doc.move_to((r, end), false);
    }
}

fn toggle_case(doc: &mut Document, a: Pos, b: Pos) {
    let text = doc.get_text(a, b);
    let flipped: String = text
        .chars()
        .map(|ch| if ch.is_lowercase() { ch.to_uppercase().collect::<String>() } else { ch.to_lowercase().collect() })
        .collect();
    if flipped != text {
        doc.replace(a, b, &flipped, EditKind::Other);
    }
    doc.move_to(a, false);
}

/// A `:` command.
fn command(doc: &mut Document, cmd: &str) -> Vec<Action> {
    let (name, arg) = cmd.split_once(' ').map_or((cmd, ""), |(n, a)| (n, a.trim()));
    match name {
        "" => vec![],
        "w" | "write" => vec![Action::Save],
        "q" | "q!" | "quit" | "qa" | "qa!" => vec![Action::Quit],
        "wq" | "x" | "xit" | "wqa" => vec![Action::SaveQuit],
        "e" | "edit" | "o" | "open" if !arg.is_empty() => vec![Action::Open(arg.into())],
        "rename" | "ren" | "mv" if !arg.is_empty() => vec![Action::Rename(arg.into())],
        "view" => vec![Action::View(arg.into())],
        "noh" | "nohlsearch" => vec![],
        n if n.chars().all(|c| c.is_ascii_digit()) => {
            let r = n.parse::<usize>().unwrap_or(1).clamp(1, doc.lines.len()) - 1;
            doc.move_to((r, first_non_blank(doc, r)), false);
            vec![]
        }
        _ => vec![Action::Message(format!("Not a command: {cmd}"))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(text: &str, cur: Pos) -> (Vim, Document) {
        let mut d = Document::new(text);
        d.move_to(cur, false);
        (Vim::default(), d)
    }

    fn keys(v: &mut Vim, d: &mut Document, ks: &str) -> Vec<Action> {
        // space-separated tokens; a token like <ctrl+r> stands for a named key
        let mut out = vec![];
        for k in ks.split(' ').filter(|k| !k.is_empty()) {
            let k = if k.len() > 2 && k.starts_with('<') { &k[1..k.len() - 1] } else { k };
            if v.mode == Mode::Insert {
                if k == "esc" {
                    v.leave_insert(d);
                } else {
                    d.insert(k);
                }
                continue;
            }
            out.extend(v.key(d, k, 20));
        }
        out
    }

    #[test]
    fn motions() {
        let (mut v, mut d) = setup("foo bar.baz  qux\nsecond line\n\nlast", (0, 0));
        keys(&mut v, &mut d, "w");
        assert_eq!(d.cur, (0, 4));
        keys(&mut v, &mut d, "w");
        assert_eq!(d.cur, (0, 7)); // punctuation is its own word
        keys(&mut v, &mut d, "W");
        assert_eq!(d.cur, (0, 13));
        keys(&mut v, &mut d, "e");
        assert_eq!(d.cur, (0, 15));
        keys(&mut v, &mut d, "b b");
        assert_eq!(d.cur, (0, 8));
        keys(&mut v, &mut d, "$");
        assert_eq!(d.cur, (0, 15)); // on the last character, not past it
        keys(&mut v, &mut d, "0 j");
        assert_eq!(d.cur, (1, 0));
        keys(&mut v, &mut d, "G");
        assert_eq!(d.cur, (3, 0));
        keys(&mut v, &mut d, "g g");
        assert_eq!(d.cur, (0, 0));
        keys(&mut v, &mut d, "2 j");
        assert_eq!(d.cur, (2, 0));
        keys(&mut v, &mut d, "}");
        assert_eq!(d.cur, (3, 3)); // the last line: onto its last character
        keys(&mut v, &mut d, "g g f z");
        assert_eq!(d.cur, (0, 10));
        keys(&mut v, &mut d, "0 t .");
        assert_eq!(d.cur, (0, 6));
        keys(&mut v, &mut d, "3 G");
        assert_eq!(d.cur, (2, 0));
        keys(&mut v, &mut d, "1 G");
        assert_eq!(d.cur, (0, 0)); // a count of 1 is line 1, not "no count"
    }

    #[test]
    fn operators_with_motions_and_counts() {
        let (mut v, mut d) = setup("one two three four", (0, 0));
        keys(&mut v, &mut d, "d w");
        assert_eq!(d.text(), "two three four");
        keys(&mut v, &mut d, "2 d w");
        assert_eq!(d.text(), "four");
        let (mut v, mut d) = setup("one two three", (0, 4));
        keys(&mut v, &mut d, "c w T W O esc");
        assert_eq!(d.text(), "one TWO three");
        assert_eq!(v.mode, Mode::Normal);
        let (mut v, mut d) = setup("keep this", (0, 5));
        keys(&mut v, &mut d, "d $");
        assert_eq!(d.text(), "keep ");
        keys(&mut v, &mut d, "u");
        assert_eq!(d.text(), "keep this");
        let (mut v, mut d) = setup("last word\nnext", (0, 5));
        keys(&mut v, &mut d, "d w");
        assert_eq!(d.text(), "last \nnext"); // dw stops at the end of the line
    }

    #[test]
    fn lines_yank_put_and_registers() {
        let (mut v, mut d) = setup("a\nb\nc", (0, 0));
        keys(&mut v, &mut d, "y y j p");
        assert_eq!(d.text(), "a\nb\na\nc");
        assert_eq!(d.cur, (2, 0));
        keys(&mut v, &mut d, "2 d d");
        assert_eq!(d.text(), "a\nb");
        keys(&mut v, &mut d, "g g P");
        assert_eq!(d.text(), "a\nc\na\nb");
        let (mut v, mut d) = setup("abc", (0, 0));
        keys(&mut v, &mut d, "x p");
        assert_eq!(d.text(), "bac");
        let (mut v, mut d) = setup("last", (0, 1));
        keys(&mut v, &mut d, "d d");
        assert_eq!(d.text(), "");
    }

    #[test]
    fn insert_commands() {
        let (mut v, mut d) = setup("  item", (0, 3));
        keys(&mut v, &mut d, "o x esc");
        assert_eq!(d.text(), "  item\n  x");
        keys(&mut v, &mut d, "O y esc");
        assert_eq!(d.text(), "  item\n  y\n  x");
        keys(&mut v, &mut d, "A ! esc I > esc");
        assert_eq!(d.text(), "  item\n  >y!\n  x");
        let (mut v, mut d) = setup("ac", (0, 0));
        keys(&mut v, &mut d, "a b esc");
        assert_eq!((d.text().as_str(), d.cur), ("abc", (0, 1)));
    }

    #[test]
    fn an_insert_session_undoes_as_one_step_with_its_change() {
        // a multi-character token is an edit of its own outside a session
        let (mut v, mut d) = setup("one two", (0, 4));
        keys(&mut v, &mut d, "i X <ab> Y esc u");
        assert_eq!(d.text(), "one two");
        let (mut v, mut d) = setup("one two", (0, 4));
        keys(&mut v, &mut d, "c w Q <ab> esc u");
        assert_eq!(d.text(), "one two");
        keys(&mut v, &mut d, "<ctrl+r>");
        assert_eq!(d.text(), "one Qab");
        let (mut v, mut d) = setup("a\nb", (0, 0));
        keys(&mut v, &mut d, "c c x esc o y esc u");
        assert_eq!(d.text(), "x\nb");
        keys(&mut v, &mut d, "u");
        assert_eq!(d.text(), "a\nb");
    }

    #[test]
    fn text_objects() {
        let (mut v, mut d) = setup("say \"hello there\" now (a (b) c)", (0, 7));
        keys(&mut v, &mut d, "c i \" x esc");
        assert_eq!(d.text(), "say \"x\" now (a (b) c)");
        keys(&mut v, &mut d, "f a d i (");
        assert_eq!(d.text(), "say \"x\" now ()");
        let (mut v, mut d) = setup("one two three", (0, 5));
        keys(&mut v, &mut d, "d a w");
        assert_eq!(d.text(), "one three");
        keys(&mut v, &mut d, "y i w");
        assert_eq!(v.register, ("three".into(), false));
    }

    #[test]
    fn text_objects_on_empty_and_multibyte_text() {
        for (text, cur) in [("", (0, 0)), ("é", (0, 0)), ("a\"é\"b", (0, 2)), ("日(本)", (0, 3))] {
            for ks in ["d i \"", "d a '", "c i (", "y a b", "d i {", "v i ["] {
                let (mut v, mut d) = setup(text, cur);
                keys(&mut v, &mut d, ks);
                let (r, c) = d.cur;
                assert!(r < d.lines.len() && d.lines[r].is_char_boundary(c), "{text:?} {ks}");
            }
        }
        let (mut v, mut d) = setup("a\"é\"b", (0, 2));
        keys(&mut v, &mut d, "d i \"");
        assert_eq!(d.text(), "a\"\"b");
    }

    #[test]
    fn visual_modes() {
        let (mut v, mut d) = setup("hello world", (0, 0));
        keys(&mut v, &mut d, "v e");
        assert_eq!(v.selection(&d), Some(((0, 0), (0, 5)))); // includes the cursor's character
        keys(&mut v, &mut d, "d");
        assert_eq!(d.text(), " world");
        assert_eq!(v.mode, Mode::Normal);
        let (mut v, mut d) = setup("a\nb\nc", (0, 0));
        keys(&mut v, &mut d, "V j y");
        assert_eq!(v.register, ("a\nb\n".into(), true));
        keys(&mut v, &mut d, "V >");
        assert_eq!(d.lines[0], "\ta");
    }

    #[test]
    fn search_and_commands() {
        let (mut v, mut d) = setup("Alpha beta\nalpha gamma\nALPHA", (0, 0));
        v.key(&mut d, "/", 20);
        for k in ["a", "l", "p", "h", "a", "enter"] {
            v.key(&mut d, k, 20);
        }
        assert_eq!(d.cur, (1, 0)); // smart case: lowercase matches any case
        keys(&mut v, &mut d, "n");
        assert_eq!(d.cur, (2, 0));
        keys(&mut v, &mut d, "n");
        assert_eq!(d.cur, (0, 0)); // wraps around
        keys(&mut v, &mut d, "N");
        assert_eq!(d.cur, (2, 0));
        v.key(&mut d, ":", 20);
        for k in ["w", "enter"] {
            assert!(v.key(&mut d, k, 20).is_empty() || k == "enter");
        }
        let mut run = |cmd: &str| {
            v.key(&mut d, ":", 20);
            for ch in cmd.chars() {
                v.key(&mut d, &ch.to_string(), 20);
            }
            v.key(&mut d, "enter", 20)
        };
        assert_eq!(run("wq"), [Action::SaveQuit]);
        assert_eq!(run("e Fresh note"), [Action::Open("Fresh note".into())]);
        assert_eq!(run("rename New"), [Action::Rename("New".into())]);
        assert_eq!(run("view"), [Action::View(String::new())]);
        assert_eq!(run("view live"), [Action::View("live".into())]);
        assert!(matches!(run("bogus")[0], Action::Message(_)));
    }

    #[test]
    fn other_normal_keys() {
        let (mut v, mut d) = setup("ab\n  cd", (0, 0));
        keys(&mut v, &mut d, "J");
        assert_eq!(d.text(), "ab cd");
        keys(&mut v, &mut d, "0 r x");
        assert_eq!((d.text().as_str(), d.cur), ("xb cd", (0, 0))); // r leaves the cursor on the character
        keys(&mut v, &mut d, "~");
        assert_eq!((d.text().as_str(), d.cur), ("Xb cd", (0, 1)));
        assert_eq!(keys(&mut v, &mut d, "<ctrl+w> h"), [Action::Pane('h')]);
        assert_eq!(keys(&mut v, &mut d, "g f"), [Action::Follow]);
        assert_eq!(keys(&mut v, &mut d, "z z"), [Action::Scroll('z')]);
        keys(&mut v, &mut d, "D");
        assert_eq!(d.text(), "X");
        keys(&mut v, &mut d, "u");
        assert_eq!(d.text(), "Xb cd");
        keys(&mut v, &mut d, "<ctrl+r>");
        assert_eq!(d.text(), "X");
    }
}
