//! Vim-style modal editing for the editor pane (opt-in with `editor: vim: true`).
//!
//! Normal, insert, replace, visual and visual-line modes; counts, operators (d c y > < gu gU g~)
//! with motions and text objects, registers, marks, macros, `.` repeat, search, and a few `:`
//! commands. Insert mode is the pane's ordinary editing; everything else is handled here, on the
//! pane's Document.

use std::collections::HashMap;

use crate::editor::{Document, EditKind, Pos, cluster_start, col_at_x, next_cluster, prev_cluster, text_width};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Replace,
    Visual,
    VisualLine,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Replace => "REPLACE",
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
    /// `:set fileencoding=utf-8`: write the note in this encoding
    Encoding(String),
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
    /// `@a`: these keys, as if typed (a macro)
    Play(Vec<String>),
    Message(String),
}

/// Counts saturate here, as in vim.
const COUNT_MAX: usize = 999_999_999;
/// A put that would insert more text than this is refused.
const PUT_MAX: usize = 10_000_000;
/// A macro played with a count that makes more keys than this is refused (the app also stops a
/// macro that calls itself here).
pub const MACRO_MAX: usize = 100_000;

const OPERATORS: [&str; 14] = ["d", "c", "y", ">", "<", "gu", "gU", "g~", "=", "!", "g?", "gq", "gw", "zf"];
const CASE_OPS: [&str; 3] = ["gu", "gU", "g~"];
const UNSUPPORTED_OPS: [&str; 6] = ["=", "!", "g?", "gq", "gw", "zf"];
const REPEATABLE: [&str; 22] =
    ["d", "c", "x", "X", "D", "C", "s", "S", "p", "P", "r", "R", "J", "~", ">", "<", "i", "a", "I", "A", "o", "O"];
const VISUAL_REPEATABLE: [&str; 18] =
    ["d", "c", "x", "X", "D", "C", "s", "S", "R", "p", "P", "r", "J", "~", "u", "U", ">", "<"];
/// Vim commands lethyn doesn't have; they do nothing.
const UNSUPPORTED: [&str; 11] = ["&", "(", ")", "\\", "|", "K", "H", "L", "M", "Q", "U"];
/// ... and those of them that take one more key.
const TAKES_ARG: [&str; 2] = ["[", "]"];
/// Motions that jump: the cursor's place before one is the `''` mark.
const JUMPS: [&str; 10] = ["G", "%", "{", "}", "n", "N", "*", "#", "'", "`"];

const SPACE: u32 = 0;
const WORD: u32 = 1;
const PUNCT: u32 = 2;
const EMOJI: u32 = 3;
/// Scripts that vim keeps apart from other word characters, so `w` stops between 日本語 and abc:
/// (first, last, class) with the class named after the block's first code point, as in vim.
const SCRIPTS: [(u32, u32, u32); 6] = [
    (0x3040, 0x309f, 0x3040),
    (0x30a0, 0x30ff, 0x30a0),
    (0x3300, 0x9fff, 0x4e00),
    (0xac00, 0xd7a3, 0xac00),
    (0xf900, 0xfaff, 0x4e00),
    (0x20000, 0x3ffff, 0x4e00),
];

fn class(c: char, big: bool) -> u32 {
    if c.is_whitespace() {
        return SPACE;
    }
    if big {
        return WORD;
    }
    let o = c as u32;
    if o >= 0x3000 {
        if (0x1f000..=0x1faff).contains(&o) {
            return EMOJI;
        }
        if let Some(&(_, _, cls)) = SCRIPTS.iter().find(|(lo, hi, _)| (*lo..=*hi).contains(&o)) {
            return cls;
        }
    }
    if c.is_alphanumeric() || c == '_' { WORD } else { PUNCT }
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

    fn cls(&self, i: usize, big: bool) -> u32 {
        self.chars.get(i).map_or(SPACE, |&c| class(c, big))
    }

    fn empty_line_at(&self, i: usize) -> bool {
        self.chars.get(i) == Some(&'\n') && (i == 0 || self.chars[i - 1] == '\n')
    }
}

fn word_forward(f: &Flat, mut i: usize, big: bool) -> usize {
    let n = f.len();
    if i >= n {
        return n;
    }
    let c0 = f.cls(i, big);
    if c0 != SPACE {
        while i < n && f.cls(i, big) == c0 {
            i += 1;
        }
    }
    while i < n && f.cls(i, big) == SPACE {
        if f.chars[i] == '\n' && i + 1 < n && f.chars[i + 1] == '\n' {
            return i + 1; // an empty line counts as a word
        }
        i += 1;
    }
    i
}

/// `e`. With `stop` (cw on a word), the end of the word under the cursor may be where it is.
fn word_end(f: &Flat, i: usize, big: bool, stop: bool) -> usize {
    let n = f.len();
    if stop && i + 1 < n && f.cls(i, big) != SPACE && f.cls(i + 1, big) != f.cls(i, big) {
        return i;
    }
    let mut j = i + 1;
    while j < n && f.cls(j, big) == SPACE {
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
    while j > 0 && f.cls(j, big) == SPACE {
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

/// `ge`: back to the end of the previous word (None at the start of the text).
fn word_end_back(f: &Flat, mut i: usize, big: bool) -> Option<usize> {
    if i == 0 {
        return None;
    }
    let start = f.cls(i, big);
    i -= 1;
    if start != SPACE {
        while f.cls(i, big) == start {
            if i == 0 {
                return Some(0);
            }
            i -= 1;
        }
    }
    while f.cls(i, big) == SPACE && !f.empty_line_at(i) {
        if i == 0 {
            return Some(0);
        }
        i -= 1;
    }
    Some(i)
}

/// Apply a word motion `n` times, stopping early once it no longer moves.
fn steps(step: impl Fn(usize) -> usize, mut i: usize, n: usize) -> usize {
    for _ in 0..n {
        let j = step(i);
        if j == i {
            break;
        }
        i = j;
    }
    i
}

/// The byte offset `n` characters after `c` (or the end of the line).
fn chars_fwd(s: &str, c: usize, n: usize) -> usize {
    let mut at = c;
    for _ in 0..n {
        if at >= s.len() {
            break; // a huge count stops at the end of the line
        }
        at = next_cluster(s, at);
    }
    at
}

/// The byte offset `n` characters (whole clusters: an emoji, a letter with its accents)
/// before `c` (or 0).
fn chars_back(s: &str, c: usize, n: usize) -> usize {
    let mut at = c;
    for _ in 0..n {
        if at == 0 {
            break;
        }
        at = prev_cluster(s, at);
    }
    at
}

/// A motion's reach: exclusive or inclusive of the end character, or whole lines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reach {
    Exclusive,
    Inclusive,
    Lines,
}

/// The last change, for `.`: its register, count (0: none), keys and the text typed after it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    reg: Option<char>,
    count: usize,
    keys: Vec<String>,
    text: Option<String>,
}

/// The last search, for `n` and `N`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Search {
    pat: String,
    back: bool,
    /// only whole words (`*` and `#` on a word: vim's \<word\>)
    whole: bool,
    /// typed after `/` or `?`: smart case (else, from `*` `#` `g*` `g#`, case never matters)
    typed: bool,
}

/// An `R` session: what each typed character took the place of (None: it was added), the text
/// typed, and the count to type it again on Esc.
#[derive(Default)]
struct Replaced {
    old: Vec<Option<String>>,
    typed: String,
    count: usize,
}

#[derive(Default)]
pub struct Vim {
    pub mode: Mode,
    keys: Vec<String>,
    /// ":" "/" or "?" and what was typed after it
    pub cmdline: Option<String>,
    search: Option<Search>,
    find: Option<(char, char)>,
    /// the unnamed register: text, and whether it holds whole lines
    pub register: (String, bool),
    /// a-z, 0 (the last yank), 1-9 and - (deletes)
    registers: HashMap<char, (String, bool)>,
    /// what `.` repeats
    last_change: Option<Change>,
    /// `q{a-z}`: the macro being recorded, and the keys typed so far
    recording: Option<(char, Vec<String>)>,
    /// a-z: the keys of each macro
    macros: HashMap<char, Vec<String>>,
    /// what `@@` plays
    last_macro: Option<char>,
    /// the last key failed (a motion that can't move, a search not found...): a macro stops there
    failed: bool,
    /// why a motion failed, to show
    warning: Option<String>,
    /// the `R` session in progress
    replaced: Option<Replaced>,
    /// the register named for the command in progress (`"a`)
    reg: Option<char>,
    /// the command in progress was given a count (`1G` is line 1, `G` the last line)
    counted: bool,
    /// the command just run: register, count, keys
    parsed: Option<(Option<char>, usize, Vec<String>)>,
    /// an operator waiting for its `/` or `?` pattern
    op_search: Option<Vec<String>>,
    /// a change waiting for the text typed in insert mode
    change: Option<Change>,
    /// the text and cursor offset when that insert began
    insert_from: Option<(String, usize)>,
    replaying: bool,
}

fn line_len(doc: &Document, r: usize) -> usize {
    doc.lines[r].len()
}

/// The last character of a line (normal mode can't sit past it).
fn last_char(doc: &Document, r: usize) -> usize {
    prev_cluster(&doc.lines[r], line_len(doc, r))
}

fn first_non_blank(doc: &Document, r: usize) -> usize {
    let line = &doc.lines[r];
    line.len() - line.trim_start().len()
}

fn clamp_normal(doc: &Document, (r, c): Pos) -> Pos {
    (r, c.min(last_char(doc, r)))
}

/// A position as a byte offset into doc.text().
fn offset(doc: &Document, (r, c): Pos) -> usize {
    doc.lines[..r].iter().map(|l| l.len() + 1).sum::<usize>() + c
}

/// A count at keys[i..] (0 when there is none) and the index after it.
fn digits(keys: &[String], mut i: usize) -> (usize, usize) {
    let mut count = 0usize;
    while i < keys.len()
        && keys[i].len() == 1
        && keys[i].as_bytes()[0].is_ascii_digit()
        && !(count == 0 && keys[i] == "0")
    {
        count = (count * 10 + (keys[i].as_bytes()[0] - b'0') as usize).min(COUNT_MAX);
        i += 1;
    }
    (count, i)
}

fn register_name(key: &str) -> Option<char> {
    let mut chars = key.chars();
    let c = chars.next()?;
    (chars.next().is_none() && (c.is_ascii_alphanumeric() || "\"-_+*".contains(c))).then_some(c)
}

/// A letter naming a macro or a mark.
fn letter(key: &str) -> Option<char> {
    let mut chars = key.chars();
    chars.next().filter(|c| c.is_ascii_alphabetic() && chars.next().is_none())
}

fn unsupported(k: &str) -> Action {
    Action::Message(format!("{k} not supported"))
}

/// `n` then the key `k`, as keys (nothing for 0).
fn times(n: usize, k: &str) -> Vec<String> {
    if n == 0 { vec![] } else { n.to_string().chars().map(String::from).chain([k.to_string()]).collect() }
}

/// Pending keys typed so far in normal or visual mode.
pub fn pending(v: &Vim) -> String {
    v.keys.concat()
}

/// The macro being recorded (for the status bar: "recording @a").
pub fn recording(v: &Vim) -> Option<char> {
    v.recording.as_ref().map(|r| r.0)
}

/// A mark's place in the text as it is now: on its line, or the last one, on a whole character.
fn mark_pos(doc: &Document, (r, c): Pos) -> Pos {
    let r = r.min(doc.lines.len() - 1);
    let line = &doc.lines[r];
    let mut c = c.min(line.len());
    while !line.is_char_boundary(c) {
        c -= 1;
    }
    (r, cluster_start(line, c))
}

/// The word under or after the cursor on its line for `*` and `#`, as vim takes it: the first
/// word there, else the first run of other non-blank characters. Its text, where it starts, and
/// whether it is a word (searched as a whole word).
fn word_under(doc: &Document) -> Option<(String, Pos, bool)> {
    let (r, c) = doc.cur;
    let chars: Vec<(usize, char)> = doc.lines[r].char_indices().collect();
    let cls = |i: usize| class(chars[i].1, false);
    let at = chars.partition_point(|&(i, _)| i < c);
    let (i, whole) = match (at..chars.len()).find(|&i| !matches!(cls(i), SPACE | PUNCT)) {
        Some(i) => (i, true),
        None => ((at..chars.len()).find(|&i| cls(i) != SPACE)?, false),
    };
    let (mut a, mut b) = (i, i + 1);
    while a > 0 && cls(a - 1) == cls(i) {
        a -= 1;
    }
    while b < chars.len() && (if whole { cls(b) == cls(i) } else { cls(b) != SPACE }) {
        b += 1;
    }
    let end = chars.get(b).map_or(doc.lines[r].len(), |&(j, _)| j);
    Some((doc.lines[r][chars[a].0..end].to_string(), (r, chars[a].0), whole))
}

/// Whether text[i..i + len] is a whole word: the characters on either side of it are of
/// another kind than those at its ends (vim's \<word\>).
fn whole_word(text: &str, i: usize, len: usize) -> bool {
    let (Some(before), Some(word), Some(after)) = (text.get(..i), text.get(i..i + len), text.get(i + len..)) else {
        return false;
    };
    let cls = |c: Option<char>| c.map_or(SPACE, |c| class(c, false));
    cls(before.chars().next_back()) != cls(word.chars().next())
        && cls(after.chars().next()) != cls(word.chars().next_back())
}

/// Type `text` over the cursor's line, as `R` does: each character takes the place of one
/// (a whole cluster), a line break and anything past the end of the line are added.
fn overwrite(doc: &mut Document, text: &str) {
    let (r, c) = doc.cur;
    let line = doc.lines[r].clone();
    let mut parts = text.split('\n');
    let first = parts.next().unwrap_or_default();
    let mut rest = &line[chars_fwd(&line, c, first.chars().count())..];
    let mut new = first.to_string();
    for part in parts {
        new.push('\n');
        new.push_str(part);
        rest = &rest[chars_fwd(rest, 0, part.chars().count())..];
    }
    let keep = rest.len();
    let end = (r, line.len());
    doc.replace((r, c), end, &(new + rest), EditKind::Other);
    let (r, c) = doc.cur;
    doc.move_to((r, c - keep), false);
}

impl Vim {
    /// A key the user typed (not one a macro plays), in any mode: it goes into the macro being
    /// recorded.
    pub fn typed(&mut self, key: &str) {
        if let Some((_, keys)) = self.recording.as_mut() {
            keys.push(key.to_string());
        }
    }

    /// Whether a key failed since the last call (a macro stops at a failure, as in vim).
    pub fn take_failed(&mut self) -> bool {
        std::mem::take(&mut self.failed)
    }

    /// Back to normal mode with nothing pending (another note was opened).
    pub fn reset(&mut self) {
        self.mode = Mode::Normal;
        self.cmdline = None;
        self.keys.clear();
        (self.op_search, self.change, self.insert_from, self.replaced) = (None, None, None, None);
    }

    /// Text pasted in replace mode is typed over the line.
    pub fn paste(&mut self, doc: &mut Document, text: &str) {
        for ch in text.replace("\r\n", "\n").replace('\r', "\n").chars() {
            self.replace_char(doc, ch);
        }
    }

    /// A key in replace mode (`R`): characters are typed over the line, backspace puts back what
    /// they replaced, Esc goes back to normal mode.
    fn replace_key(&mut self, doc: &mut Document, key: &str) -> Vec<Action> {
        match key {
            "esc" => return self.leave_replace(doc),
            "backspace" => self.replace_back(doc),
            "enter" => self.replace_char(doc, '\n'),
            "tab" => self.replace_char(doc, '\t'),
            "space" => self.replace_char(doc, ' '),
            k => {
                let mut chars = k.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    self.replace_char(doc, ch);
                }
            }
        }
        vec![]
    }

    fn replace_char(&mut self, doc: &mut Document, ch: char) {
        let Some(rep) = self.replaced.as_mut() else { return };
        let (r, c) = doc.cur;
        let line = &doc.lines[r];
        let old = (ch != '\n' && c < line.len()).then(|| line[c..next_cluster(line, c)].to_string());
        let end = c + old.as_ref().map_or(0, String::len);
        doc.replace((r, c), (r, end), ch.encode_utf8(&mut [0; 4]), EditKind::Other);
        rep.old.push(old);
        rep.typed.push(ch);
    }

    /// Backspace in replace mode: the last character typed goes, and what it replaced comes back.
    /// Before where typing began, it only moves back.
    fn replace_back(&mut self, doc: &mut Document) {
        let Some(rep) = self.replaced.as_mut() else { return };
        let (r, c) = doc.cur;
        let (Some(old), Some(ch)) = (rep.old.pop(), rep.typed.pop()) else {
            let back = if c > 0 { (r, prev_cluster(&doc.lines[r], c)) } else { (r.saturating_sub(1), usize::MAX) };
            doc.move_to(back, false);
            return;
        };
        let start = if ch == '\n' { (r - 1, line_len(doc, r - 1)) } else { (r, c - ch.len_utf8()) };
        doc.replace(start, (r, c), old.as_deref().unwrap_or(""), EditKind::Other);
        doc.move_to(start, false);
    }

    /// Esc in replace mode: the text typed again for a count, then back to normal mode like
    /// leaving insert mode.
    fn leave_replace(&mut self, doc: &mut Document) -> Vec<Action> {
        let rep = self.replaced.take().unwrap_or_default();
        let mut out = vec![];
        if rep.count > 1 && !rep.typed.is_empty() {
            if rep.typed.len().saturating_mul(rep.count - 1) > PUT_MAX {
                out.push(Action::Message("Too much text to put".into()));
            } else {
                overwrite(doc, &rep.typed.repeat(rep.count - 1));
            }
        }
        if let Some(change) = self.change.take() {
            self.last_change = Some(Change { text: Some(rep.typed), ..change });
        }
        self.mode = Mode::Normal;
        doc.end_group();
        let (r, c) = doc.cur;
        doc.move_to((r, prev_cluster(&doc.lines[r], c)), false);
        out
    }

    /// Insert mode: what is typed until Esc (and the change that started it) undoes as one step.
    pub fn enter_insert(&mut self, doc: &mut Document) {
        self.mode = Mode::Insert;
        doc.anchor = None;
        doc.begin_group();
    }

    /// Esc in insert mode: back to normal, the cursor onto the last character typed.
    pub fn leave_insert(&mut self, doc: &mut Document) {
        if let (Some(change), Some((before, start))) = (self.change.take(), self.insert_from.take()) {
            // `.` types the same text again, when the text was simply typed at one place
            let (after, end) = (doc.text(), offset(doc, doc.cur));
            let (a, b) = (after.as_bytes(), before.as_bytes());
            let typed = (start <= end
                && start <= b.len()
                && end <= a.len()
                && a.len() - end == b.len() - start
                && a[..start] == b[..start]
                && a[end..] == b[start..])
                .then(|| after.get(start..end))
                .flatten();
            self.last_change = typed.map(|t| Change { text: Some(t.to_string()), ..change });
        }
        self.insert_from = None;
        self.mode = Mode::Normal;
        doc.end_group();
        let (r, c) = doc.cur;
        doc.move_to((r, if c > 0 { prev_cluster(&doc.lines[r], c) } else { 0 }), false);
    }

    /// Keep the cursor on a character after a mouse click in normal mode.
    pub fn settle(&mut self, doc: &mut Document) {
        if matches!(self.mode, Mode::Visual | Mode::VisualLine) && doc.anchor.is_none() {
            self.mode = Mode::Normal; // a plain click ends visual mode
        }
        if self.mode == Mode::Normal && doc.selection().is_some() {
            self.mode = Mode::Visual; // a mouse drag selected text
            let c = doc.cur;
            doc.cur = (c.0, prev_cluster(&doc.lines[c.0], c.1));
        }
        if self.mode == Mode::Normal {
            doc.cur = clamp_normal(doc, doc.cur);
        }
        if let Some(rep) = self.replaced.as_mut() {
            // typing goes on somewhere else: backspace can't put back what was replaced before
            (rep.old, rep.typed) = (vec![], String::new());
        }
    }

    /// The selected range for drawing: visual mode includes the character under the cursor.
    pub fn selection(&self, doc: &Document) -> Option<(Pos, Pos)> {
        let a = doc.anchor?;
        let (lo, hi) = if a <= doc.cur { (a, doc.cur) } else { (doc.cur, a) };
        match self.mode {
            Mode::Visual => Some((lo, (hi.0, next_cluster(&doc.lines[hi.0], hi.1)))),
            Mode::VisualLine => Some(((lo.0, 0), (hi.0, line_len(doc, hi.0)))),
            _ => doc.selection(),
        }
    }

    /// Handle a key in normal, visual, replace or command-line mode. `page` is the editor height in
    /// rows.
    pub fn key(&mut self, doc: &mut Document, key: &str, page: usize) -> Vec<Action> {
        let out =
            if self.mode == Mode::Replace { self.replace_key(doc, key) } else { self.command_key(doc, key, page) };
        if out.iter().any(|a| matches!(a, Action::Message(_))) {
            self.failed = true;
        }
        out
    }

    fn command_key(&mut self, doc: &mut Document, key: &str, page: usize) -> Vec<Action> {
        if self.cmdline.is_some() {
            return self.cmdline_key(doc, key, page);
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
        self.finish(doc, page, None)
    }

    /// Run the pending keys and, when they make a whole command, remember it for `.`.
    fn finish(&mut self, doc: &mut Document, page: usize, search: Option<Vec<String>>) -> Vec<Action> {
        let (mode, version) = (self.mode, doc.version);
        let region = if matches!(mode, Mode::Visual | Mode::VisualLine) { self.region(doc) } else { vec![] };
        self.parsed = None;
        let Some(actions) = self.run(doc, page) else { return vec![] }; // waiting for more keys
        self.keys.clear();
        self.record(doc, mode, version, search, region);
        if self.mode == Mode::Normal {
            doc.cur = clamp_normal(doc, doc.cur);
        }
        actions
    }

    /// Keys that select as much text from the cursor as the visual selection does (for `.`).
    fn region(&self, doc: &Document) -> Vec<String> {
        let a = doc.anchor.unwrap_or(doc.cur);
        let (a, b) = if a <= doc.cur { (a, doc.cur) } else { (doc.cur, a) };
        let mut keys = vec![if self.mode == Mode::VisualLine { "V" } else { "v" }.to_string()];
        if self.mode == Mode::VisualLine {
            keys.extend(times(b.0 - a.0, "j"));
        } else if a.0 == b.0 {
            keys.extend(times(doc.lines[a.0][a.1..b.1].chars().count(), "l"));
        } else {
            keys.extend(times(b.0 - a.0, "j"));
            keys.push("0".into());
            keys.extend(times(doc.lines[b.0][..b.1].chars().count(), "l"));
        }
        keys
    }

    /// Remember a change for `.`: its keys, and later the text typed in insert mode after them.
    fn record(&mut self, doc: &Document, mode: Mode, version: u64, search: Option<Vec<String>>, region: Vec<String>) {
        let Some((reg, count, mut keys)) = self.parsed.take() else { return };
        let changed = doc.version != version || matches!(self.mode, Mode::Insert | Mode::Replace);
        if self.replaying || !changed {
            return;
        }
        if let Some(search) = search {
            keys.pop(); // `d/foo` ran as `dn`; repeat it as typed
            keys.extend(search);
        }
        let case = keys[0] == "g" && keys.get(1).is_some_and(|k| matches!(k.as_str(), "u" | "U" | "~"));
        let change = if mode != Mode::Normal {
            // a visual change: again on as much text, from the cursor
            if !(case || VISUAL_REPEATABLE.contains(&keys[0].as_str())) {
                self.last_change = None;
                return;
            }
            let mut all = region;
            if let Some(r) = reg {
                all.extend(["\"".to_string(), r.to_string()]);
            }
            all.extend(keys);
            Change { reg: None, count: 0, keys: all, text: None }
        } else if case || REPEATABLE.contains(&keys[0].as_str()) {
            Change { reg, count, keys, text: None }
        } else {
            return;
        };
        if self.mode == Mode::Insert {
            self.insert_from = Some((doc.text(), offset(doc, doc.cur)));
            self.change = Some(change);
        } else if self.mode == Mode::Replace {
            self.change = Some(change); // the text comes when replace mode ends
        } else {
            self.last_change = Some(change);
        }
    }

    fn cmdline_key(&mut self, doc: &mut Document, key: &str, page: usize) -> Vec<Action> {
        let line = self.cmdline.as_mut().unwrap();
        match key {
            "esc" => (self.cmdline, self.op_search) = (None, None),
            "backspace" => {
                line.pop();
                if line.is_empty() {
                    (self.cmdline, self.op_search) = (None, None);
                }
            }
            "enter" => {
                let line = self.cmdline.take().unwrap();
                let (kind, text) = line.split_at(1);
                let op = self.op_search.take();
                if kind == ":" {
                    return command(doc, text.trim());
                }
                if !text.is_empty() {
                    self.search = Some(Search { pat: text.to_string(), back: kind == "?", whole: false, typed: true });
                }
                let Some(op) = op else {
                    let from = doc.cur;
                    let out = self.search_next(doc, false, 1);
                    if out.is_empty() {
                        doc.marks.insert('\'', from);
                    }
                    return out;
                };
                // an operator with a search for its motion: `d/foo` is `dn` with foo
                self.keys = op;
                self.keys.push("n".into());
                let mut typed = vec![kind.to_string()];
                typed.extend(text.chars().map(String::from));
                typed.push("enter".into());
                return self.finish(doc, page, Some(typed));
            }
            k if k.chars().count() == 1 => line.push_str(k),
            "space" => line.push(' '),
            _ => {}
        }
        vec![]
    }

    fn search_next(&mut self, doc: &mut Document, reverse: bool, count: usize) -> Vec<Action> {
        let Some(Search { pat, back, whole, typed }) = self.search.clone() else {
            return vec![Action::Message("No previous search".into())];
        };
        let backward = back != reverse;
        let exact = typed && pat.chars().any(char::is_uppercase); // smart case
        let fold = |s: &str| if exact { s.to_string() } else { s.to_lowercase() };
        let needle = fold(&pat);
        let text = doc.text();
        let hay = fold(&text);
        // Byte offsets in `hay` match `text` only when lowercasing kept lengths; fall back to text.
        let hay = if hay.len() == text.len() { hay } else { text.clone() };
        let starts: Vec<usize> = hay
            .match_indices(&needle)
            .map(|(i, _)| i)
            .filter(|&i| !whole || whole_word(&text, i, needle.len()))
            .collect();
        if starts.is_empty() {
            return vec![Action::Message(format!("Not found: {pat}"))];
        }
        let line_starts: Vec<usize> =
            doc.lines.iter().scan(0, |acc, l| Some(std::mem::replace(acc, *acc + l.len() + 1))).collect();
        let at = line_starts[doc.cur.0] + doc.cur.1;
        let mut target = at;
        for _ in 0..(count.max(1) - 1) % starts.len() + 1 {
            // past one round, the matches repeat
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
        let (mut count, mut i) = digits(&keys, 0);
        let mut reg = None;
        if keys.get(i).is_some_and(|k| k == "\"") {
            // a register: "a "A (append) "0 "1 "- "_ (none) "+
            let name = keys.get(i + 1)?;
            let Some(name) = register_name(name) else {
                return Some(vec![Action::Message(format!("Not a register: {name}"))]);
            };
            reg = Some(name);
            let (count2, j) = digits(&keys, i + 2);
            if count > 0 || count2 > 0 {
                count = count.max(1).saturating_mul(count2.max(1)).min(COUNT_MAX);
            }
            i = j;
        }
        let k = keys.get(i)?.as_str();
        let mut rest = &keys[i + 1..];
        let visual = matches!(self.mode, Mode::Visual | Mode::VisualLine);
        let n = count.max(1);
        (self.reg, self.counted, self.parsed) = (reg, count > 0, Some((reg, count, keys[i..].to_vec())));

        // Operators (d c y > < gu gU g~), followed by a motion, a text object, or themselves (whole lines).
        let mut op = k.to_string();
        if let Some(second) = rest.first()
            && (k == "g" && OPERATORS.contains(&format!("g{second}").as_str()) || k == "z" && second == "f")
        {
            op.push_str(second);
            rest = &rest[1..];
        }
        if OPERATORS.contains(&op.as_str()) {
            let op = op.as_str();
            if visual {
                if UNSUPPORTED_OPS.contains(&op) {
                    self.mode = Mode::Normal;
                    doc.anchor = None;
                    return Some(vec![unsupported(op)]);
                }
                return Some(self.operate_visual(doc, op, None));
            }
            let (count2, j) = digits(rest, 0);
            let total = n.saturating_mul(count2.max(1)).min(COUNT_MAX);
            self.counted = count > 0 || count2 > 0;
            let mut core = keys[i..keys.len() - rest.len()].to_vec(); // the operator's own keys
            core.extend(rest[j..].iter().cloned());
            self.parsed = Some((reg, if self.counted { total } else { 0 }, core));
            let m = rest.get(j)?.as_str();
            let two = op.len() == 2;
            if two && m == "g" && rest.len() == j + 1 {
                return None; // gUgU or a g motion
            }
            if m == &op[op.len() - 1..] || two && rest.len() > j + 1 && m == &op[..1] && rest[j + 1] == op[1..] {
                if UNSUPPORTED_OPS.contains(&op) {
                    return Some(vec![unsupported(op)]);
                }
                let r = doc.cur.0;
                let end = (r + total - 1).min(doc.lines.len() - 1);
                return Some(self.operate(doc, op, (r, 0), (end, 0), Reach::Lines));
            }
            if m == "i" || m == "a" {
                let obj = rest.get(j + 1)?;
                // no such object here: the whole command does nothing
                let Some((a, b)) = text_object(doc, m == "a", obj) else { return Some(vec![]) };
                if UNSUPPORTED_OPS.contains(&op) {
                    return Some(vec![unsupported(op)]);
                }
                return Some(self.operate(doc, op, a, b, Reach::Exclusive));
            }
            if m == "/" || m == "?" {
                self.op_search = Some(keys[..keys.len() - rest.len() + j].to_vec());
                self.cmdline = Some(m.to_string());
                self.parsed = None;
                return Some(vec![]);
            }
            let (r, c) = doc.cur;
            let on_word = doc.lines[r][c..].chars().next().is_some_and(|ch| !ch.is_whitespace());
            let got = if op == "c" && (m == "w" || m == "W") && on_word {
                // cw on a word changes to its end, like ce (but stays on a word's last character)
                let (f, big) = (Flat::new(doc), m == "W");
                let first = word_end(&f, f.index((r, c)), big, true);
                let end = steps(|x| word_end(&f, x, big, false), first, total - 1);
                Motion::To(f.pos[end.min(f.len())], Reach::Inclusive)
            } else {
                let mut motion_keys = vec![m.to_string()];
                motion_keys.extend(rest[j + 1..].iter().cloned());
                self.motion(doc, &motion_keys, total, page, true)
            };
            return match got {
                Motion::Pending => None,
                Motion::Invalid => {
                    self.failed = true;
                    Some(self.warning.take().map(Action::Message).into_iter().collect())
                }
                Motion::To(mut end, mut reach) => {
                    // dw on the last word of a line stops at the line's end
                    if (m == "w" || m == "W") && reach == Reach::Exclusive && end.0 > r {
                        end = (r, line_len(doc, r));
                        if end <= doc.cur {
                            reach = Reach::Inclusive;
                        }
                    }
                    let (lo, mut hi) = if doc.cur <= end { (doc.cur, end) } else { (end, doc.cur) };
                    if reach == Reach::Exclusive && hi.0 > lo.0 && hi.1 == 0 {
                        // vim's rule for an exclusive motion that ends at the start of a line: it
                        // ends with the line before instead, and takes whole lines when it starts
                        // in the indent (`:h exclusive-linewise`)
                        hi = (hi.0 - 1, line_len(doc, hi.0 - 1));
                        reach = if lo.1 <= first_non_blank(doc, lo.0) { Reach::Lines } else { Reach::Inclusive };
                    }
                    if UNSUPPORTED_OPS.contains(&op) {
                        return Some(vec![unsupported(op)]);
                    }
                    Some(self.operate(doc, op, lo, hi, reach))
                }
            };
        }

        if visual && (k == "i" || k == "a") {
            let obj = rest.first()?;
            if let Some((a, b)) = text_object(doc, k == "a", obj) {
                doc.anchor = Some(a);
                doc.cur = (b.0, prev_cluster(&doc.lines[b.0], b.1));
            }
            return Some(vec![]);
        }

        if (matches!(k, "q" | "@" | "m" | "Z") || TAKES_ARG.contains(&k))
            && rest.is_empty()
            && !(k == "q" && self.recording.is_some())
        {
            return None;
        }
        let arg = rest.first().map_or("", String::as_str);
        let mut out = vec![];
        let (r, c) = doc.cur;
        match k {
            "o" if visual => {
                let a = doc.anchor.unwrap_or(doc.cur);
                (doc.anchor, doc.cur) = (Some(doc.cur), a);
            }
            "." if !visual => {
                self.keys.clear();
                out = self.repeat(doc, page, count);
                self.parsed = None;
            }
            "q" => {
                if let Some((name, mut keys)) = self.recording.take() {
                    if keys.last().is_some_and(|k| k == "q") {
                        keys.pop(); // the q that ended it
                    }
                    let name_lower = name.to_ascii_lowercase();
                    if name.is_ascii_uppercase() {
                        self.macros.entry(name_lower).or_default().extend(keys); // qA adds to a
                    } else {
                        self.macros.insert(name_lower, keys);
                    }
                } else if let Some(name) = letter(arg) {
                    self.recording = Some((name, vec![]));
                } else {
                    out.push(unsupported(&format!("q{arg}")));
                }
            }
            "@" => {
                let name = if arg == "@" { self.last_macro } else { letter(arg).map(|c| c.to_ascii_lowercase()) };
                match name {
                    None if arg == "@" => out.push(Action::Message("No macro played yet".into())),
                    None => out.push(unsupported(&format!("@{arg}"))),
                    Some(name) => {
                        self.last_macro = Some(name);
                        let keys = self.macros.get(&name).map_or(&[][..], Vec::as_slice);
                        if keys.len().saturating_mul(n) > MACRO_MAX {
                            out.push(Action::Message("Too many keys to play".into()));
                        } else if !keys.is_empty() {
                            out.push(Action::Play(keys.iter().cycle().take(keys.len() * n).cloned().collect()));
                        }
                    }
                }
            }
            "m" => match arg {
                "'" | "`" => _ = doc.marks.insert('\'', doc.cur),
                _ => match letter(arg).filter(char::is_ascii_lowercase) {
                    Some(name) => _ = doc.marks.insert(name, doc.cur),
                    None => out.push(unsupported(&format!("m{arg}"))),
                },
            },
            "R" if !visual => {
                self.mode = Mode::Replace;
                doc.anchor = None;
                doc.begin_group();
                self.replaced = Some(Replaced { count: n, ..Replaced::default() });
            }
            "Z" => match arg {
                "Z" => out.push(Action::SaveQuit),
                "Q" => out.push(Action::Quit),
                _ => {}
            },
            "p" | "P" if visual => out = self.put_visual(doc, k == "p", n),
            "r" if visual => {
                let ch = rest.first()?;
                let ch = if ch == "space" { " " } else { ch.as_str() };
                let (lo, hi) = self.selection(doc).unwrap_or((doc.cur, doc.cur));
                self.mode = Mode::Normal;
                doc.anchor = None;
                if ch.chars().count() == 1 {
                    let old = doc.get_text(lo, hi);
                    let new: String = old.chars().map(|x| if x == '\n' { "\n" } else { ch }).collect();
                    if new != old {
                        doc.replace(lo, hi, &new, EditKind::Other);
                    }
                }
                doc.move_to(lo, false);
            }
            "x" | "X" | "s" | "S" | "R" | "C" | "D" | "Y" if visual => {
                let op = match k {
                    "x" | "X" | "D" => "d",
                    "Y" => "y",
                    _ => "c",
                };
                out = self.operate_visual(doc, op, (k != "x" && k != "s").then_some(true));
            }
            "J" | "~" | "u" | "U" if visual => {
                let (a, b) = self.selection(doc).unwrap_or((doc.cur, doc.cur));
                let start = doc.anchor.unwrap_or(doc.cur).min(doc.cur);
                if k == "J" {
                    join(doc, a.0, (b.0 - a.0).max(1));
                } else {
                    change_case(doc, a, b, k);
                    doc.move_to(start, false);
                }
                self.mode = Mode::Normal;
                doc.anchor = None;
            }
            "i" => self.enter_insert(doc),
            "a" => {
                self.enter_insert(doc);
                doc.move_to((r, next_cluster(&doc.lines[r], c)), false);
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
            "x" => {
                let end = chars_fwd(&doc.lines[r], c, n);
                if end > c {
                    self.store(doc.lines[r][c..end].to_string(), false, false); // (only yanks and d go to the clipboard)
                    doc.replace((r, c), (r, end), "", EditKind::Other);
                }
            }
            "X" => {
                let start = chars_back(&doc.lines[r], c, n);
                if start < c {
                    self.store(doc.lines[r][start..c].to_string(), false, false);
                    doc.replace((r, start), (r, c), "", EditKind::Other);
                }
            }
            "D" => out = self.operate(doc, "d", doc.cur, (r, line_len(doc, r)), Reach::Exclusive),
            "C" => out = self.operate(doc, "c", doc.cur, (r, line_len(doc, r)), Reach::Exclusive),
            "s" => {
                let end = chars_fwd(&doc.lines[r], c, n);
                out = self.operate(doc, "c", doc.cur, (r, end), Reach::Exclusive);
            }
            "S" => out = self.operate(doc, "c", (r, 0), ((r + n - 1).min(doc.lines.len() - 1), 0), Reach::Lines),
            "Y" => out = self.operate(doc, "y", (r, 0), ((r + n - 1).min(doc.lines.len() - 1), 0), Reach::Lines),
            "p" | "P" => out = self.put(doc, k == "p", n),
            "u" | "ctrl+r" => {
                for _ in 0..n {
                    if !(if k == "u" { doc.undo() } else { doc.redo() }) {
                        let which = if k == "u" { "oldest" } else { "newest" };
                        out.push(Action::Message(format!("Already at {which} change")));
                        break;
                    }
                }
            }
            "r" => {
                let ch = rest.first()?;
                if ch.chars().count() == 1 || ch == "space" {
                    let ch = if ch == "space" { " " } else { ch.as_str() };
                    let end = chars_fwd(&doc.lines[r], c, n);
                    // only when there are `n` characters to replace, like vim
                    if chars_fwd(&doc.lines[r], c, n - 1) < end {
                        doc.replace((r, c), (r, end), &ch.repeat(n), EditKind::Other);
                        doc.move_to((r, prev_cluster(&doc.lines[r], c + ch.len() * n)), false);
                    }
                }
            }
            "J" => join(doc, r, n.max(2) - 1),
            "~" => {
                let end = chars_fwd(&doc.lines[r], c, n);
                change_case(doc, (r, c), (r, end), "~");
                doc.move_to((r, end), false);
            }
            ":" | "/" | "?" => self.cmdline = Some(k.to_string()),
            "n" | "N" => {
                let from = doc.cur;
                out = self.search_next(doc, k == "N", n);
                if out.is_empty() {
                    doc.marks.insert('\'', from);
                }
            }
            "g" if arg == "f" => out.push(Action::Follow),
            "enter" if crate::markdown::link_at(&doc.lines[r], c).is_some() => out.push(Action::Follow),
            "ctrl+o" => out.push(Action::Back),
            "ctrl+i" => out.push(Action::Forward),
            "ctrl+w" => {
                let dir = rest.first()?;
                if matches!(dir.as_str(), "h" | "j" | "k" | "l" | "w") {
                    out.push(Action::Pane(dir.chars().next().unwrap()));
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
            _ if TAKES_ARG.contains(&k) || UNSUPPORTED.contains(&k) || k == "." => out.push(unsupported(k)),
            _ => {
                let mut motion_keys = vec![k.to_string()];
                motion_keys.extend(rest.iter().cloned());
                match self.motion(doc, &motion_keys, n, page, false) {
                    Motion::Pending => return None,
                    Motion::Invalid => {
                        self.failed = true;
                        out.extend(self.warning.take().map(Action::Message));
                    }
                    Motion::To(p, reach) => {
                        if JUMPS.contains(&k) || k == "g" && matches!(arg, "g" | "*" | "#") {
                            doc.marks.insert('\'', doc.cur); // `''` comes back here
                        }
                        let keep_goal =
                            matches!(k, "j" | "k" | "down" | "up" | "ctrl+n" | "ctrl+p" | "ctrl+d" | "ctrl+u");
                        let p = if reach == Reach::Lines && !keep_goal { (p.0, first_non_blank(doc, p.0)) } else { p };
                        doc.move_to_keep(p, visual, keep_goal);
                    }
                }
            }
        }
        Some(out)
    }

    /// `.`: the last change again, with a new count if one is given.
    fn repeat(&mut self, doc: &mut Document, page: usize, count: usize) -> Vec<Action> {
        let Some(change) = self.last_change.clone() else { return vec![] };
        let n = if count > 0 { count } else { change.count };
        let mut keys = vec![];
        if let Some(r) = change.reg {
            keys.extend(["\"".to_string(), r.to_string()]);
        }
        if n > 0 {
            keys.extend(n.to_string().chars().map(String::from));
        }
        keys.extend(change.keys.iter().cloned());
        let mut out = vec![];
        self.replaying = true;
        for k in &keys {
            out.extend(self.key(doc, k, page));
        }
        if self.mode == Mode::Insert {
            if let Some(text) = change.text.as_deref().filter(|t| !t.is_empty()) {
                doc.insert(text);
            }
            self.leave_insert(doc);
        } else if self.mode == Mode::Replace {
            let text = change.text.clone().unwrap_or_default();
            overwrite(doc, &text);
            if let Some(rep) = self.replaced.as_mut() {
                rep.typed = text;
            }
            out.extend(self.leave_replace(doc));
        }
        self.replaying = false;
        self.keys.clear();
        self.last_change = Some(Change { count: n, ..change });
        out
    }

    /// Where a motion lands. `operator`: an operator is waiting for this motion.
    fn motion(&mut self, doc: &mut Document, keys: &[String], n: usize, page: usize, operator: bool) -> Motion {
        let Some(k) = keys.first() else { return Motion::Pending };
        let (r, c) = doc.cur;
        let last = doc.lines.len() - 1;
        let f = || Flat::new(doc);
        let at = |f: &Flat, i: usize| f.pos[i.min(f.len())];
        let to = |p: Pos, reach| Motion::To(p, reach);
        match k.as_str() {
            "h" | "left" | "backspace" => to((r, chars_back(&doc.lines[r], c, n)), Reach::Exclusive),
            "l" | "right" | "space" | " " => {
                let limit = if operator { line_len(doc, r) } else { last_char(doc, r) };
                to((r, chars_fwd(&doc.lines[r], c, n).min(limit).max(c)), Reach::Exclusive)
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
            "+" | "-" | "_" => {
                if k == "+" && r == last || k == "-" && r == 0 {
                    return Motion::Invalid;
                }
                let target = match k.as_str() {
                    "+" => r + n,
                    "-" => r.saturating_sub(n),
                    _ => r + n - 1,
                };
                to((target.min(last), 0), Reach::Lines)
            }
            "w" | "W" | "e" | "E" | "b" | "B" => {
                let (f, big) = (f(), k.chars().next().unwrap().is_uppercase());
                let i = f.index((r, c));
                let (i, reach) = match k.as_str() {
                    "w" | "W" => (steps(|i| word_forward(&f, i, big), i, n), Reach::Exclusive),
                    "e" | "E" => (steps(|i| word_end(&f, i, big, false), i, n), Reach::Inclusive),
                    _ => (steps(|i| word_back(&f, i, big), i, n), Reach::Exclusive),
                };
                to(at(&f, i), reach)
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
            "%" if self.counted => {
                // N%: N percent down the note
                if n > 100 {
                    return Motion::Invalid;
                }
                to((((n * (last + 1)).div_ceil(100)).clamp(1, last + 1) - 1, 0), Reach::Lines)
            }
            "%" => match_bracket(doc),
            "g" => match keys.get(1).map(String::as_str) {
                None => Motion::Pending,
                Some("g") => to(((n.max(1)).min(last + 1) - 1, 0), Reach::Lines),
                Some(e @ ("e" | "E")) => {
                    let (f, big) = (f(), e == "E");
                    let Some(i) = word_end_back(&f, f.index((r, c)), big) else { return Motion::Invalid };
                    to(at(&f, steps(|i| word_end_back(&f, i, big).unwrap_or(0), i, n - 1)), Reach::Inclusive)
                }
                Some(s @ ("*" | "#")) => self.star(doc, s == "#", false, n),
                Some("_") => {
                    let t = (r + n - 1).min(last);
                    let line = &doc.lines[t];
                    to((t, prev_cluster(line, line.trim_end().len())), Reach::Inclusive)
                }
                _ => Motion::Invalid,
            },
            "}" | "{" => {
                let fwd = k == "}";
                let blank = |i: usize| doc.lines[i].trim().is_empty();
                let mut t = r;
                for _ in 0..n {
                    // skip blank lines, then the paragraph, landing on the next blank line
                    let before = t;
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
                    if t == before {
                        break;
                    }
                }
                let col = if fwd && t == last && !blank(t) { line_len(doc, t) } else { 0 };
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
            "n" | "N" => self.search_motion(doc, k == "N", n),
            "*" | "#" => self.star(doc, k == "#", true, n),
            "'" | "`" => {
                let Some(name) = keys.get(1) else { return Motion::Pending };
                let mark = if name == "'" || name == "`" { Some('\'') } else { letter(name) };
                let Some(mark) = mark.filter(|&m| m == '\'' || m.is_ascii_lowercase()) else {
                    self.warning = Some(format!("{k}{name} not supported"));
                    return Motion::Invalid;
                };
                // (before any jump, `''` goes to the top, as in vim)
                let Some(&p) = doc.marks.get(&mark).or((mark == '\'').then_some(&(0, 0))) else {
                    self.warning = Some("Mark not set".into());
                    return Motion::Invalid;
                };
                let p = mark_pos(doc, p);
                if k == "'" { to((p.0, first_non_blank(doc, p.0)), Reach::Lines) } else { to(p, Reach::Exclusive) }
            }
            _ => Motion::Invalid,
        }
    }

    /// Where the search goes next, without going there.
    fn search_motion(&mut self, doc: &mut Document, reverse: bool, n: usize) -> Motion {
        let before = doc.cur;
        let missed = self.search_next(doc, reverse, n);
        let p = doc.cur;
        doc.cur = before;
        match missed.into_iter().next() {
            Some(Action::Message(m)) => {
                self.warning = Some(m);
                Motion::Invalid
            }
            _ => Motion::To(p, Reach::Exclusive),
        }
    }

    /// `*` `#` (`whole`: the whole word) and `g*` `g#`: search for the word under the cursor, as
    /// the last search, so `n` goes on with it. From the word's start, so it finds the next one.
    fn star(&mut self, doc: &mut Document, back: bool, whole: bool, n: usize) -> Motion {
        let Some((pat, start, word)) = word_under(doc) else {
            self.warning = Some("No word under the cursor".into());
            return Motion::Invalid;
        };
        self.search = Some(Search { pat, back, whole: whole && word, typed: false });
        let before = doc.cur;
        doc.cur = start;
        let got = self.search_motion(doc, false, n);
        doc.cur = before;
        got
    }

    /// Put yanked or deleted text in the register named for the command, or the unnamed one.
    fn store(&mut self, mut text: String, mut lines: bool, yank: bool) -> Vec<Action> {
        let regs = &mut self.registers;
        match self.reg {
            Some('_') => return vec![], // the black hole
            Some(name) if name.is_ascii_alphabetic() => {
                let lower = name.to_ascii_lowercase();
                if let Some((old, old_lines)) = regs.get(&lower).filter(|_| name.is_ascii_uppercase()) {
                    // "A appends to "a
                    let mut old = old.clone();
                    if lines && !old_lines {
                        old.push('\n');
                    } else if *old_lines && !lines {
                        text.push('\n');
                    }
                    lines |= *old_lines;
                    text = old + &text;
                }
                regs.insert(lower, (text.clone(), lines));
            }
            Some(name) if name.is_ascii_digit() => {
                regs.insert(name, (text.clone(), lines));
            }
            _ if yank => {
                regs.insert('0', (text.clone(), lines));
            }
            _ if lines || text.contains('\n') => {
                for d in (2..=9u8).rev() {
                    if let Some(prev) = regs.get(&((b'0' + d - 1) as char)).cloned() {
                        regs.insert((b'0' + d) as char, prev);
                    }
                }
                regs.insert('1', (text.clone(), lines));
            }
            _ => {
                regs.insert('-', (text.clone(), lines));
            }
        }
        self.register = (text, lines);
        vec![Action::Yanked]
    }

    /// The register named for the command (or the unnamed one), for a put.
    fn fetch(&self) -> (String, bool) {
        match self.reg {
            None | Some('"' | '+' | '*') => self.register.clone(),
            Some(name) => self.registers.get(&name.to_ascii_lowercase()).cloned().unwrap_or_default(),
        }
    }

    /// Apply operator `op` from `a` to `b` (either order).
    fn operate(&mut self, doc: &mut Document, op: &str, a: Pos, b: Pos, reach: Reach) -> Vec<Action> {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if reach == Reach::Lines {
            let (r0, r1) = (lo.0, hi.0);
            let text: String = doc.lines[r0..=r1].iter().map(|l| format!("{l}\n")).collect();
            match op {
                _ if CASE_OPS.contains(&op) => {
                    change_case(doc, (r0, 0), (r1, line_len(doc, r1)), op);
                    doc.move_to(lo, false);
                    return vec![];
                }
                "y" => {
                    doc.move_to((r0, doc.cur.1.min(last_char(doc, r0))), false);
                    return self.store(text, true, true);
                }
                ">" | "<" => {
                    doc.anchor = Some((r0, 0));
                    doc.cur = (r1, line_len(doc, r1));
                    doc.indent(op == "<");
                    doc.anchor = None;
                    doc.move_to((r0, first_non_blank(doc, r0)), false); // onto the first shifted line
                    return vec![];
                }
                "c" => {
                    let indent = doc.lines[r0][..first_non_blank(doc, r0)].to_string();
                    doc.begin_group();
                    doc.replace((r0, 0), (r1, line_len(doc, r1)), &indent, EditKind::Other);
                    self.enter_insert(doc);
                    return self.store(text, true, false);
                }
                _ => {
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
                    return self.store(text, true, false);
                }
            }
        }
        let hi = if reach == Reach::Inclusive && hi.1 < line_len(doc, hi.0) {
            (hi.0, next_cluster(&doc.lines[hi.0], hi.1))
        } else {
            hi
        };
        if lo == hi && op != "c" {
            return vec![];
        }
        if CASE_OPS.contains(&op) {
            change_case(doc, lo, hi, op);
            return vec![];
        }
        let text = doc.get_text(lo, hi);
        match op {
            "y" => {
                doc.move_to(lo, false);
                self.store(text, false, true)
            }
            ">" | "<" => self.operate(doc, op, lo, hi, Reach::Lines),
            _ => {
                if op == "c" {
                    doc.begin_group(); // the deletion undoes with what is typed after it
                }
                doc.replace(lo, hi, "", EditKind::Other);
                if op == "c" {
                    self.enter_insert(doc);
                }
                self.store(text, false, false)
            }
        }
    }

    /// An operator on the visual selection (`lines`: on its whole lines, whatever the mode).
    fn operate_visual(&mut self, doc: &mut Document, op: &str, lines: Option<bool>) -> Vec<Action> {
        let lines = lines.unwrap_or(self.mode == Mode::VisualLine);
        let anchor = doc.anchor.unwrap_or(doc.cur);
        let cur = doc.cur;
        self.mode = Mode::Normal;
        doc.anchor = None;
        self.operate(doc, op, anchor, cur, if lines { Reach::Lines } else { Reach::Inclusive })
    }

    fn put(&mut self, doc: &mut Document, after: bool, n: usize) -> Vec<Action> {
        let (text, lines) = self.fetch();
        if text.is_empty() {
            return vec![];
        }
        if text.len().saturating_mul(n) > PUT_MAX {
            return vec![Action::Message("Too much text to put".into())];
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
            let at = if after && !doc.lines[r].is_empty() { (r, next_cluster(&doc.lines[r], c)) } else { (r, c) };
            doc.replace(at, at, &text.repeat(n), EditKind::Other);
            let end = doc.cur;
            doc.move_to((end.0, prev_cluster(&doc.lines[end.0], end.1)), false);
        }
        vec![]
    }

    /// p / P in visual mode: the register replaces the selection. With p, the replaced text then
    /// goes to the unnamed register.
    fn put_visual(&mut self, doc: &mut Document, after: bool, n: usize) -> Vec<Action> {
        let (text, lines) = self.fetch();
        if text.is_empty() {
            // an empty register: p just deletes
            if after {
                return self.operate_visual(doc, "d", None);
            }
            self.mode = Mode::Normal;
            doc.anchor = None;
            return vec![];
        }
        if text.len().saturating_mul(n) > PUT_MAX {
            return vec![Action::Message("Too much text to put".into())];
        }
        let line_mode = self.mode == Mode::VisualLine;
        let (lo, hi) = self.selection(doc).unwrap_or((doc.cur, doc.cur));
        self.mode = Mode::Normal;
        doc.anchor = None;
        let mut old = doc.get_text(lo, hi);
        if line_mode {
            old.push('\n');
        }
        let mut body = text.repeat(n);
        if lines && line_mode {
            body.pop();
        } else if lines {
            body.insert(0, '\n');
        }
        doc.replace(lo, hi, &body, EditKind::Other);
        if lines || line_mode {
            let r = lo.0 + usize::from(lines && !line_mode);
            doc.move_to((r, first_non_blank(doc, r)), false);
        } else {
            let end = doc.cur;
            doc.move_to((end.0, prev_cluster(&doc.lines[end.0], end.1)), false);
        }
        if !after {
            return vec![];
        }
        self.reg = None;
        self.store(old, line_mode, false)
    }
}

enum Motion {
    Pending,
    Invalid,
    To(Pos, Reach),
}

/// `%`: from the first bracket at or after the cursor on its line to the one it pairs with.
fn match_bracket(doc: &Document) -> Motion {
    let (r, c) = doc.cur;
    let line = &doc.lines[r];
    let Some(k) = line[c..].find(['(', ')', '[', ']', '{', '}']).map(|i| c + i) else { return Motion::Invalid };
    let ch = line.as_bytes()[k] as char;
    let (other, fwd) = match ch {
        '(' => (')', true),
        '[' => (']', true),
        '{' => ('}', true),
        ')' => ('(', false),
        ']' => ('[', false),
        _ => ('{', false),
    };
    let f = Flat::new(doc);
    let i = f.index((r, k));
    let mut depth = 0;
    let mut check = |j: usize| {
        if f.chars[j] == ch {
            depth += 1;
        } else if f.chars[j] == other {
            if depth == 0 {
                return true;
            }
            depth -= 1;
        }
        false
    };
    let found = if fwd { (i + 1..f.len()).find(|&j| check(j)) } else { (0..i).rev().find(|&j| check(j)) };
    found.map_or(Motion::Invalid, |j| Motion::To(f.pos[j], Reach::Inclusive))
}

fn find_in_line(doc: &Document, kind: char, ch: char, n: usize) -> Motion {
    let (r, c) = doc.cur;
    let line = &doc.lines[r];
    let mut hits = 0;
    if kind == 'f' || kind == 't' {
        let start = next_cluster(line, c);
        for (i, x) in line[start..].char_indices() {
            if x == ch {
                hits += 1;
                if hits == n {
                    let p = start + i;
                    let p = if kind == 't' { prev_cluster(line, p) } else { p };
                    return Motion::To((r, p), Reach::Inclusive);
                }
            }
        }
    } else {
        for (i, x) in line[..c].char_indices().rev() {
            if x == ch {
                hits += 1;
                if hits == n {
                    let p = if kind == 'T' { next_cluster(line, i) } else { i };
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
            if line.is_empty() {
                // iw on an empty line is the empty text there
                return if around { None } else { Some(((r, 0), (r, 0))) };
            }
            let big = obj == "W";
            let f = Flat::new(doc);
            let i = f.index((r, c));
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
                while b < f.len() && f.chars[b] != '\n' && f.cls(b, big) == SPACE {
                    b += 1;
                }
                if b == b0 {
                    while a > 0 && f.chars[a - 1] != '\n' && f.cls(a - 1, big) == SPACE {
                        a -= 1;
                    }
                }
            }
            Some((f.pos[a], f.pos[b]))
        }
        "\"" | "'" | "`" => quoted(line, c, obj.as_bytes()[0], around).map(|(a, b)| ((r, a), (r, b))),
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

/// The byte columns of a quoted string on the line for i" / a" (and ' `), by vim's rules: on a
/// quote, the quotes pair up from the start of the line; elsewhere, the quotes around the cursor,
/// or the first quoted string after it. A backslash escapes a quote. `around` takes the quotes and
/// the white space after them (or else before them).
fn quoted(line: &str, c: usize, q: u8, around: bool) -> Option<(usize, usize)> {
    let s = line.as_bytes();
    let next_quote = |mut i: usize, escapes: bool| {
        while i < s.len() {
            if escapes && s[i] == b'\\' {
                i += 2;
                continue;
            }
            if s[i] == q {
                return Some(i);
            }
            i += 1;
        }
        None
    };
    let (mut start, end);
    if s.get(c) == Some(&q) {
        start = 0;
        loop {
            start = next_quote(start, false).filter(|&i| i <= c)?;
            let e = next_quote(start + 1, true)?;
            if c <= e {
                end = e;
                break;
            }
            start = e + 1;
        }
    } else {
        start = c;
        while start > 0 {
            // back to a quote that isn't escaped
            start -= 1;
            let escapes = s[..start].iter().rev().take_while(|&&b| b == b'\\').count();
            if escapes % 2 == 1 {
                start -= escapes;
            } else if s[start] == q {
                break;
            }
        }
        if s.get(start) != Some(&q) {
            start = next_quote(start, false)?; // none before the cursor: the first one after it
        }
        end = next_quote(start + 1, true)?;
    }
    if !around {
        return Some((start + 1, end));
    }
    let blank = |i: usize| s.get(i).is_some_and(|&b| b == b' ' || b == b'\t');
    let mut end = end + 1;
    if blank(end) {
        while blank(end) {
            end += 1;
        }
    } else {
        while start > 0 && blank(start - 1) {
            start -= 1;
        }
    }
    Some((start, end))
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

/// Toggle (~ g~), lower (u gu) or upper (U gU) the case of [a, b); the cursor to `a`.
fn change_case(doc: &mut Document, a: Pos, b: Pos, how: &str) {
    let text = doc.get_text(a, b);
    let new: String =
        if how.ends_with('U') {
            text.to_uppercase()
        } else if how.ends_with('u') {
            text.to_lowercase()
        } else {
            text.chars()
                .map(|ch| {
                    if ch.is_lowercase() { ch.to_uppercase().collect::<String>() } else { ch.to_lowercase().collect() }
                })
                .collect()
        };
    if new != text {
        doc.replace(a, b, &new, EditKind::Other);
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
        "set" | "se" if arg.starts_with("fileencoding=") || arg.starts_with("fenc=") => {
            vec![Action::Encoding(arg.split_once('=').map_or("", |(_, e)| e).into())]
        }
        "noh" | "nohlsearch" => vec![],
        n if n.chars().all(|c| c.is_ascii_digit()) => {
            doc.marks.insert('\'', doc.cur);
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
        // space-separated tokens; a token like <ctrl+r> stands for a named key. As in the app, a
        // key goes into the macro being recorded, and a macro plays its keys in its place, as one
        // undo step.
        let mut out = vec![];
        for k in ks.split(' ').filter(|k| !k.is_empty()) {
            let k = if k.len() > 2 && k.starts_with('<') { &k[1..k.len() - 1] } else { k };
            v.typed(k);
            let mut queue = std::collections::VecDeque::from([k.to_string()]);
            let mut played = false;
            while let Some(k) = queue.pop_front() {
                if played && !d.held {
                    d.hold(true);
                }
                let got = if v.mode != Mode::Insert {
                    v.key(d, &k, 20)
                } else if k == "esc" {
                    v.leave_insert(d);
                    vec![]
                } else {
                    d.insert(&k);
                    vec![]
                };
                for a in got {
                    match a {
                        Action::Play(keys) => keys.into_iter().rev().for_each(|k| queue.push_front(k)),
                        a => out.push(a),
                    }
                }
                if v.take_failed() && played {
                    queue.clear();
                }
                played = true;
            }
            if d.held {
                d.hold(false);
                if !matches!(v.mode, Mode::Insert | Mode::Replace) {
                    d.end_group();
                }
            }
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
    fn h_l_x_and_r_step_over_whole_characters() {
        let (mut v, mut d) = setup("a\u{1f469}\u{200d}\u{1f4bb}b\u{1f1ef}\u{1f1f5}e\u{301}", (0, 0));
        keys(&mut v, &mut d, "l x");
        assert_eq!(d.text(), "ab\u{1f1ef}\u{1f1f5}e\u{301}");
        keys(&mut v, &mut d, "l x");
        assert_eq!(d.text(), "abe\u{301}");
        keys(&mut v, &mut d, "$ r z");
        assert_eq!(d.text(), "abz");
        keys(&mut v, &mut d, "h X");
        assert_eq!(d.text(), "bz");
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

    /// (text, keys, text after, cursor after as (row, characters before it)) from the start of
    /// the text; checked against nvim.
    fn check(cases: &[(&str, &str, &str, (usize, usize))]) {
        for &(text, ks, want, cur) in cases {
            let (mut v, mut d) = setup(text, (0, 0));
            keys(&mut v, &mut d, ks);
            let at = (d.cur.0, d.lines[d.cur.0][..d.cur.1].chars().count());
            assert_eq!((d.text().as_str(), at, v.mode), (want, cur, Mode::Normal), "{text:?} {ks}");
        }
    }

    #[test]
    fn non_ascii_digits_are_not_counts() {
        let (mut v, mut d) = setup("abc", (0, 0));
        for k in ["²", "x", ":", "²", "enter"] {
            // ² is a key on some keyboards; it isn't a count or a line
            v.key(&mut d, k, 20);
        }
        assert_eq!((d.text().as_str(), d.cur), ("bc", (0, 0)));
    }

    #[test]
    fn huge_counts_are_instant_and_safe() {
        let many = ["9"; 23].join(" "); // past any machine integer
        for ks in [
            "x", "X", "~", "s X esc", "r x", "R x esc", "h", "l", "w", "e", "b", "g e", "}", "{", "j", "n", "p", "J",
            "u", ".", "d d", "> >", "y y",
        ] {
            let (mut v, mut d) = setup(&"abc def ghi\n\nfoo bar\n".repeat(50), (1, 0));
            v.search = Some(Search { pat: "foo".into(), back: false, whole: false, typed: true });
            v.register = ("ab".into(), false);
            let start = std::time::Instant::now();
            keys(&mut v, &mut d, &format!("{many} {ks}"));
            assert!(start.elapsed().as_secs_f64() < 0.5, "{ks}");
            assert!(v.mode == Mode::Normal && v.keys.is_empty(), "{ks}");
        }
        let ks = |k: &str| format!("{many} {k}");
        let (x, tilde, r, w, b) = (ks("x"), ks("~"), ks("r x"), ks("w x"), format!("$ {}", ks("b x")));
        check(&[
            ("abc", &x, "", (0, 0)),
            ("abc", &tilde, "ABC", (0, 2)),
            ("abc", &r, "abc", (0, 0)),
            ("abc def", &w, "abc de", (0, 5)),
            ("abc def", &b, "bc def", (0, 0)),
        ]);
        let (mut v, mut d) = setup("ab", (0, 0));
        keys(&mut v, &mut d, "y l");
        assert!(matches!(keys(&mut v, &mut d, &ks("p"))[0], Action::Message(_))); // far too much text: refused
        assert_eq!(d.text(), "ab");
    }

    #[test]
    fn cw_on_blanks_and_word_ends() {
        check(&[
            ("foo  bar", "w h c w X esc", "foo Xbar", (0, 4)),
            ("foo  bar", "l l l c w X esc", "fooXbar", (0, 3)),
            ("foo  bar", "l l l c W X esc", "fooXbar", (0, 3)),
            ("foo   \nbar", "l l l l c w X esc", "foo X\nbar", (0, 4)),
            ("abc  def ghi", "l l l c 2 w X esc", "abcXghi", (0, 3)),
            ("abc def", "l l c w X esc", "abX def", (0, 2)),
            ("abc def ghi", "l l c 2 w X esc", "abX ghi", (0, 2)),
            ("abc. def", "l l c w X esc", "abX. def", (0, 2)),
            ("a b c", "c 3 w X esc", "X", (0, 0)),
            ("abc def", "c w X esc", "X def", (0, 0)),
        ]);
    }

    #[test]
    fn registers_and_unsupported_keys_never_run_the_next_key() {
        check(&[
            ("abc", "\" a y y \" a p", "abc\nabc", (1, 0)),
            ("abc", "\" a y y j d d \" a p", "\nabc", (1, 0)),
            ("abc\ndef", "\" a y y j \" b y y \" a p \" b p", "abc\ndef\nabc\ndef", (3, 0)),
            ("abc def", "\" a y w w \" A y w $ \" a p", "abc defabc def", (0, 13)),
            ("abc def", "\" a y w \" A y y G \" a p", "abc def\nabc \nabc def", (1, 0)),
            ("abc def", "\" _ d w p", "def", (0, 0)),
            ("abc def", "d w \" _ x p", "eabc f", (0, 4)),
            ("abc def", "\" a d w \" \" p", "dabc ef", (0, 4)),
            ("abc def", "y w \" 0 p", "aabc bc def", (0, 4)),
            ("abc def", "2 \" a y w $ \" a p", "abc defabc def", (0, 13)),
            ("abc def", "\" a 2 y w $ \" a p", "abc defabc def", (0, 13)),
            ("abc def", "q a x q", "bc def", (0, 0)),
            ("abc def", "q a x q l", "bc def", (0, 1)),
            ("abc def", "@ a", "abc def", (0, 0)),
            ("abc def", "m a l", "abc def", (0, 1)),
            ("abc def", "Q x", "bc def", (0, 0)),
            ("abc def", "' a x", "bc def", (0, 0)),
            ("abc def", "= i w x", "bc def", (0, 0)),
            ("abc def", "z f i w x", "bc def", (0, 0)),
            ("abc def", "d i x x", "bc def", (0, 0)),
            ("abc def", "c i x X", "abc def", (0, 0)),
            ("abc def", "\" ? x", "bc def", (0, 0)),
        ]);
        let (mut v, mut d) = setup("abc", (0, 0));
        assert_eq!(keys(&mut v, &mut d, "K"), [Action::Message("K not supported".into())]);
        assert_eq!(keys(&mut v, &mut d, "Z Z"), [Action::SaveQuit]);
        assert_eq!(keys(&mut v, &mut d, "Z Q"), [Action::Quit]);
        for ks in ["g ? ? x", "Q x"] {
            // rot13 and ex mode aren't there: they do nothing, then x deletes
            let (mut v, mut d) = setup("abc def", (0, 0));
            assert!(matches!(keys(&mut v, &mut d, ks)[0], Action::Message(_)), "{ks}");
            assert_eq!(d.text(), "bc def", "{ks}");
        }
    }

    #[test]
    fn repeat_with_dot() {
        check(&[
            ("abc def", "d w .", "", (0, 0)),
            ("abc def", "x .", "c def", (0, 0)),
            ("abc def ghi", "x 3 .", "def ghi", (0, 0)),
            ("abc def ghi", "d w 2 .", "", (0, 0)),
            ("abc def ghi", "2 d w .", "", (0, 0)),
            ("abc def ghi", "c w X esc w .", "X X ghi", (0, 2)),
            ("abc def ghi", "i X esc w .", "Xabc Xdef ghi", (0, 5)),
            ("abc def ghi", "A X esc 0 .", "abc def ghiXX", (0, 12)),
            ("a\nb\nc\nd", "d d .", "c\nd", (0, 0)),
            ("abc def ghi", "d w u .", "def ghi", (0, 0)),
            ("abc", "~ .", "ABc", (0, 2)),
            ("abc", "r x l .", "xxc", (0, 1)),
            ("abc def", "o X esc .", "abc def\nX\nX", (2, 0)),
            ("abc def", "y w .", "abc def", (0, 0)),
            ("abc def", "d i w w .", " ", (0, 0)),
            ("abc def abc", "c / a b c enter X esc w .", "XXc", (0, 1)),
            ("abc def", "g U i w w .", "ABC DEF", (0, 4)),
            ("abc def", "\" a d w . \" a p", "def", (0, 2)),
            ("abc def", "v d .", "c def", (0, 0)),
            ("abc def ghi", "v l d .", "def ghi", (0, 0)),
            ("a\nb\nc\nd\ne", "V j d .", "e", (0, 0)),
            ("abc def ghi", "v e c X esc w .", "X X ghi", (0, 2)),
            ("abc def ghi", "v l r x w .", "xxc xxf ghi", (0, 4)),
            ("abcd\nefgh\nijkl\nmnop", "l v j d .", "akl\nmnop", (0, 1)),
            ("abc def", "v l \" a d . \" a p", "dc ef", (0, 2)),
            ("abc def ghi", "v l U w .", "ABc DEf ghi", (0, 4)),
        ]);
        let (mut v, mut d) = setup("abc def", (0, 0));
        keys(&mut v, &mut d, "c w X");
        d.move_to((0, 0), false);
        keys(&mut v, &mut d, "Y esc"); // the typed text isn't one run: . can't repeat it
        assert_eq!(d.text(), "YX def");
        assert_eq!(v.last_change, None);
    }

    #[test]
    fn ge_goes_back_to_word_ends() {
        check(&[
            ("hello world", "$ g e x", "hell world", (0, 4)),
            ("hello world", "$ 2 g e x", "ello world", (0, 0)),
            ("hello  world", "f w g e x", "hell  world", (0, 4)),
            ("hello world\nfoo", "j g e x", "hello worl\nfoo", (0, 9)),
            ("foo.bar", "$ g e x", "foobar", (0, 3)),
            ("foo bar", "$ g E x", "fo bar", (0, 2)),
            ("a.b c.d", "$ g E x", "a. c.d", (0, 2)),
            ("abc\n\ndef", "G g e x", "abc\n\ndef", (1, 0)),
            ("abc", "g e x", "bc", (0, 0)),
            ("hello world", "$ d g e", "hell", (0, 3)),
        ]);
    }

    #[test]
    fn quote_objects_follow_vims_rules() {
        check(&[
            ("say \"abc\" ok", "f c l c i \" X esc", "say \"X\" ok", (0, 5)),
            ("say \"abc\" ok", "c i \" X esc", "say \"X\" ok", (0, 5)),
            ("say \"abc\" ok", "f c l d a \"", "say ok", (0, 4)),
            ("say \"abc\" ok", "f \" d a \"", "say ok", (0, 4)),
            ("say \"abc\" ok", "f \" l d i \"", "say \"\" ok", (0, 5)),
            ("say \"abc\" \"def\" x", "f d d i \"", "say \"abc\" \"\" x", (0, 11)),
            ("say \"abc\" \"def\" x", "f d d a \"", "say \"abc\" x", (0, 10)),
            ("say \"abc\" \"def\" x", "2 f \" d i \"", "say \"\" \"def\" x", (0, 5)),
            ("say \"abc\" \"def\" x", "3 f \" d i \"", "say \"abc\" \"\" x", (0, 11)),
            ("say \"abc\" \"def\" x", "$ d i \"", "say \"abc\" \"def\" x", (0, 16)),
            ("say   \"abc\" ok", "f \" d a \"", "say   ok", (0, 6)),
            ("a \"b\" c \"d\"", "f c d i \"", "a \"b\"\"d\"", (0, 5)),
            ("x\"a\\\"b\"y", "f b d i \"", "x\"\"y", (0, 2)),
            ("x 'a' y", "d i '", "x '' y", (0, 3)),
            ("x `a` y", "d a `", "x y", (0, 2)),
            ("\"abc\"  ", "d a \"", "", (0, 0)),
            ("say \"abc", "f c d i \"", "say \"abc", (0, 7)),
            ("say \"abc", "f c c i \" X", "say \"ac", (0, 6)),
        ]);
    }

    #[test]
    fn visual_put_replace_and_case() {
        check(&[
            ("abc def ghi", "y i w w v i w p", "abc abc ghi", (0, 6)),
            ("abc def ghi", "y i w w v i w p $ p", "abc abc ghidef", (0, 13)),
            ("abc def ghi", "w v i w p", "abc  ghi", (0, 4)),
            ("abc\ndef", "v j p", "ef", (0, 0)),
            ("abc def\nxyz", "y y w v e p", "abc \nabc def\n\nxyz", (1, 0)),
            ("abc def\nxyz", "y i w j V p", "abc def\nabc", (1, 0)),
            ("abc def ghi", "y w w v e P $ p", "abc abc  ghiabc ", (0, 15)),
            ("abc def ghi", "y w w v e 2 p", "abc abc abc  ghi", (0, 11)),
            ("abc def", "y w \" a y w w v e \" a p $ p", "abc abc def", (0, 10)),
            ("a\nb\nc", "y y j V p", "a\na\nc", (1, 0)),
            ("a\nb\nc", "y y j V P G p", "a\na\nc\na", (3, 0)),
            ("abc def", "v e r x", "xxx def", (0, 0)),
            ("abc def", "w v e r x", "abc xxx", (0, 4)),
            ("abc\ndef", "v j r x", "xxx\nxef", (0, 0)),
            ("abc def\nghi", "w V j r x", "xxxxxxx\nxxx", (0, 0)),
            ("abc def", "v e U", "ABC def", (0, 0)),
            ("ABC def", "v e u", "abc def", (0, 0)),
            ("abc def", "w v b U", "ABC Def", (0, 0)),
            ("abc\ndef", "j l V k U", "ABC\nDEF", (0, 1)),
            ("abc def", "w v e ~", "abc DEF", (0, 4)),
            ("abc def", "g U w", "ABC def", (0, 0)),
            ("abc def", "l l g U w", "abC def", (0, 2)),
            ("abc def", "w g U b", "ABC def", (0, 0)),
            ("abc def", "g U i w", "ABC def", (0, 0)),
            ("abc def", "l l g U U", "ABC DEF", (0, 0)),
            ("abc def", "g U g U", "ABC DEF", (0, 0)),
            ("aBc def", "g ~ ~", "AbC DEF", (0, 0)),
            ("aBc def", "g ~ w", "AbC def", (0, 0)),
            ("ab cd\nef", "g U j", "AB CD\nEF", (0, 0)),
            ("abc def", "g u w", "abc def", (0, 0)),
        ]);
        let (mut v, mut d) = setup("abc\ndef\nghi", (0, 0));
        keys(&mut v, &mut d, "V j >");
        assert_eq!((d.text().as_str(), d.cur), ("\tabc\n\tdef\nghi", (0, 1))); // onto the first line (vim's 'startofline')
    }

    #[test]
    fn percent_jumps_to_the_matching_bracket() {
        check(&[
            ("(a(b)c)", "%", "(a(b)c)", (0, 6)),
            ("(a(b)c)", "l l %", "(a(b)c)", (0, 4)),
            ("(a(b)c)", "l %", "(a(b)c)", (0, 4)),
            ("(a(b)c)", "$ %", "(a(b)c)", (0, 0)),
            ("x (a) y", "%", "x (a) y", (0, 4)),
            ("x (a) y", "d %", " y", (0, 0)),
            ("x (a) y", "$ %", "x (a) y", (0, 6)),
            ("x [a\nb] y", "% x", "x [a\nb y", (1, 1)),
            ("abc", "%", "abc", (0, 0)),
            ("a(b", "%", "a(b", (0, 0)),
            ("(a [b] c)", "f [ d %", "(a  c)", (0, 3)),
            ("a\nb\nc\nd\ne\nf\ng\nh\ni\nj", "5 0 %", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj", (4, 0)),
        ]);
    }

    #[test]
    fn operator_with_a_search() {
        check(&[
            ("abc def", "d / d e f enter", "def", (0, 0)),
            ("abc def abc", "c / a b c enter X esc", "Xabc", (0, 0)),
            ("abc def ghi", "$ d ? d e f enter", "abc i", (0, 4)),
            ("abc", "d / z z enter", "abc", (0, 0)),
        ]);
    }

    #[test]
    fn words_split_at_script_changes_and_empty_objects() {
        check(&[
            ("日本語abc", "w x", "日本語bc", (0, 3)),
            ("abc日本語", "w x", "abc本語", (0, 3)),
            ("日本語abc def", "3 w x", "日本語abc de", (0, 8)),
            ("日本語abc", "e x", "日本abc", (0, 2)),
            ("日本語abc", "$ b x", "日本語bc", (0, 3)),
            ("カタカナ漢字", "w x", "カタカナ字", (0, 4)),
            ("한국어abc", "w x", "한국어bc", (0, 3)),
            ("日本語abc", "d i w", "abc", (0, 0)),
            ("", "c i w X esc", "X", (0, 0)),
            ("", "c a w X esc", "", (0, 0)),
            ("", "d i w", "", (0, 0)),
            ("a\n\nb", "j c i w X esc", "a\nX\nb", (1, 0)),
        ]);
    }

    #[test]
    fn star_and_hash_search_for_the_word_under_the_cursor() {
        check(&[
            ("foo bar foo baz foo", "* x", "foo bar oo baz foo", (0, 8)),
            ("foo bar foo baz foo", "2 * x", "foo bar foo baz oo", (0, 16)),
            ("foo bar foo baz foo", "$ # x", "foo bar oo baz foo", (0, 8)),
            ("foo bar foo baz foo", "* n x", "foo bar foo baz oo", (0, 16)),
            ("foo bar foo baz foo", "# N x", "oo bar foo baz foo", (0, 0)),
            ("foo foobar foo", "* x", "foo foobar oo", (0, 11)),
            ("Foo bar foo", "* x", "Foo bar oo", (0, 8)),
            ("x --> b --> b", "l l * x", "x --> b --> ", (0, 11)),
            ("x --\ny --", "l l * x", "x --\ny -", (1, 2)),
            ("   \nfoo", "* x", "  \nfoo", (0, 0)),
            ("foo bar\nfoo", "d *", "foo", (0, 0)),
            ("foo foobar foo", "g * x", "foo oobar foo", (0, 4)),
            ("日本語 abc 日本語", "* x", "日本語 abc 本語", (0, 8)),
            ("foo.bar foo", "l l l * x", "foo.ar foo", (0, 4)),
            ("foo bar foo", "* * x", "oo bar foo", (0, 0)),
            ("foo bar foo", "* # x", "oo bar foo", (0, 0)),
            ("ab foo\nfoo", "w # x", "ab foo\noo", (1, 0)),
            ("foo\nbar foo", "* ` ` x", "oo\nbar foo", (0, 0)),
            ("foo x foo", "3 * x", "foo x oo", (0, 6)),
            ("foo foo", "$ # # x", "foo oo", (0, 4)),
            ("FOO foo", "* x", "FOO oo", (0, 4)),
            ("FOO foo FOO", "* n x", "FOO foo OO", (0, 8)),
            ("foo_bar foo", "* x", "oo_bar foo", (0, 0)),
            ("foo bar foo", "$ d #", "o", (0, 0)),
            ("foo bar", "w * x", "foo ar", (0, 4)),
            ("foo\nbar", "j # x", "foo\nar", (1, 0)),
            ("aaaa", "/ a a enter x", "aaa", (0, 2)),
        ]);
        let (mut v, mut d) = setup("   \nfoo", (0, 0));
        assert_eq!(keys(&mut v, &mut d, "*"), [Action::Message("No word under the cursor".into())]);
        let (mut v, mut d) = setup("foo bar foo", (0, 0));
        keys(&mut v, &mut d, "* : 1 enter n"); // * is the last search
        assert_eq!(d.cur, (0, 8));
    }

    #[test]
    fn marks_jump_and_stay_with_their_lines() {
        check(&[
            ("a\nb\nc\nd", "m a G ' a x", "\nb\nc\nd", (0, 0)),
            ("abc def\nxyz", "w m a j ` a x", "abc ef\nxyz", (0, 4)),
            ("a\nb\nc\nd", "j m a G d ' a", "a", (0, 0)),
            ("abc def\nxyz", "w m a j $ d ` a", "abc z", (0, 4)),
            ("abc def\nxyz", "w m a 0 y ` a P", "abc abc def\nxyz", (0, 3)),
            ("a\nb\nc", "j j m a g g O X esc ' a x", "X\na\nb\n", (3, 0)),
            ("a\nb\nc", "j j m a g g d d ' a x", "b\n", (1, 0)),
            ("a\nb\nc", "j m a d d ' a x", "a\n", (1, 0)),
            ("a\nb\nc", "G ` ` x", "\nb\nc", (0, 0)),
            ("a\nb\nc", "G ' ' ' ' x", "a\nb\n", (2, 0)),
            ("a\nb\nc", "/ c enter ' ' x", "\nb\nc", (0, 0)),
            ("a\nb\nc", "j m a k J ' a x", " b\nc", (0, 0)),
            ("abc\ndef", "j m a k d ` a", "def", (0, 0)),
            ("abc\ndef", "l j m a k d ` a", "aef", (0, 1)),
            ("  abc\ndef", "j m a k $ d ` a", "  ab\ndef", (0, 3)),
            ("abc def", "w m a 0 v ` a d", "ef", (0, 0)),
            ("a\nb", "j ' ' x", "\nb", (0, 0)),
            ("  a\nb", "l l m a j ' a x", "  \nb", (0, 1)),
            ("a\nb\nc\nd", "j m a G V ' a d", "a", (0, 0)),
            ("a\nb\nc", "G m a g g y ' a p", "a\na\nb\nc\nb\nc", (1, 0)),
            ("abc\n  def", "j m a k d ' a", "", (0, 0)),
            ("abc\ndef\nghi", "j j m a g g c ' a X esc", "X", (0, 0)),
            ("Foo foo Foo", "/ F o o enter x", "Foo foo oo", (0, 8)),
            ("abcdef", "l l l m a 0 x x ` a x", "cde", (0, 2)),
            ("a\nb\nc", "j j m a k d d u ' a x", "a\nb\n", (2, 0)),
            ("abc def", "w m a b ` a x", "abc ef", (0, 4)),
            ("a\nb\nc", "m a j m b G ' a ' ' x", "a\nb\n", (2, 0)),
            ("abc", "m a l l ` a x", "bc", (0, 0)),
            ("abc", "m 1 x", "bc", (0, 0)),
            ("abc", "' 1 x", "bc", (0, 0)),
        ]);
        let (mut v, mut d) = setup("a\nb\nc", (0, 0));
        assert_eq!(keys(&mut v, &mut d, "' a"), [Action::Message("Mark not set".into())]);
        assert_eq!(keys(&mut v, &mut d, "m A"), [Action::Message("mA not supported".into())]);
        // a mark on a line that is no longer there (the text reloaded) goes to the last line
        keys(&mut v, &mut d, "G m a");
        d.set_text("one");
        keys(&mut v, &mut d, "` a");
        assert_eq!(d.cur, (0, 0));
    }

    #[test]
    fn macros_record_and_play_keys_in_every_mode() {
        check(&[
            ("a1\na2\na3", "q a 0 x j q 2 @ a", "1\n2\n3", (2, 0)),
            ("foo\nbar", "q a I - esc j q @ a", "-foo\n-bar", (1, 0)),
            ("a\nb\nc\nd", "q a x j q @ a @ @", "\n\n\nd", (3, 0)),
            ("a\nb\nc\nd\ne", "q a x j q 3 @ a", "\n\n\n\ne", (4, 0)),
            ("a\nb\nc\nd", "q a q q a x j @ a q @ a", "\n\n\n", (3, 0)),
            ("abcdef", "q a x q q A x q @ a", "ef", (0, 0)),
            ("foo\nbar\nfoo", "q a / f o o enter x q @ a @ a", "oo\nbar\noo", (0, 0)),
            ("a b c", "q a c w X esc w q @ a", "X X c", (0, 4)),
            ("x", "q a i q esc q @ a", "qqx", (0, 0)),
            ("abcd\nefgh", "q a R X Y esc j 0 q @ a", "XYcd\nXYgh", (1, 1)),
            ("a\nb", "q a x j q 5 @ a", "\n", (1, 0)),
            ("abc abc abc", "q a d w q @ a .", "", (0, 0)),
            ("a\nb\nc", "q a j q u @ a x", "a\nb\n", (2, 0)),
            ("a\nb\nc", "q a m b j q @ a ' b x", "a\n\nc", (1, 0)),
            ("abc", "q a x q @ A", "c", (0, 0)),
            ("abc def", "q a d w q @ a", "", (0, 0)),
            ("abcd", "q a x q q b @ a @ a q @ b", "", (0, 0)),
            ("ab", "@ @ x", "b", (0, 0)),
            ("abc", "q 1 x", "bc", (0, 0)),
        ]);
        let (mut v, mut d) = setup("abc", (0, 0));
        keys(&mut v, &mut d, "q a");
        assert_eq!(recording(&v), Some('a'));
        keys(&mut v, &mut d, "x q");
        assert_eq!((recording(&v), d.text().as_str()), (None, "bc"));
        assert_eq!(keys(&mut v, &mut d, "@ a @ @"), []);
        assert_eq!(d.text(), "");
        let (mut v, mut d) = setup("abc", (0, 0));
        assert_eq!(keys(&mut v, &mut d, "@ @"), [Action::Message("No macro played yet".into())]);
        // a count that makes too many keys is refused
        keys(&mut v, &mut d, "q a x x q");
        assert_eq!(keys(&mut v, &mut d, "5 0 0 0 1 @ a"), [Action::Message("Too many keys to play".into())]);
        // what a macro does undoes as one step
        let (mut v, mut d) = setup("a\nb\nc\nd\ne", (0, 0));
        keys(&mut v, &mut d, "q a d d q 2 @ a u");
        assert_eq!(d.text(), "b\nc\nd\ne");
    }

    #[test]
    fn replace_mode_types_over_the_text() {
        check(&[
            ("abcdef", "R X Y esc", "XYcdef", (0, 1)),
            ("abc", "l R X Y Z W esc", "aXYZW", (0, 4)),
            ("abcdef", "R X Y backspace esc", "Xbcdef", (0, 0)),
            ("abc", "l l R X Y backspace backspace backspace esc", "abc", (0, 0)),
            ("abcdef", "2 R X Y esc", "XYXYef", (0, 3)),
            ("abcdef", "R X esc l .", "XXcdef", (0, 1)),
            ("abc\ndef", "R X enter Y esc", "X\nYc\ndef", (1, 0)),
            ("abc", "R X enter backspace Y esc", "XYc", (0, 1)),
            ("abcdef", "R X Y Z esc u", "abcdef", (0, 0)),
            ("éàü", "R X esc", "Xàü", (0, 0)),
            ("ab\ncd", "R X Y Z esc j .", "XYZ\ncXYZ", (1, 3)),
            ("abcdefgh", "R X esc l 3 .", "XXXXefgh", (0, 3)),
            ("abc", "$ R X Y esc", "abXY", (0, 3)),
            ("a\tb", "R X Y Z esc", "XYZ", (0, 2)),
            ("abc", "R esc", "abc", (0, 0)),
            ("abc\ndef", "j R X Y backspace backspace backspace esc", "abc\ndef", (0, 2)),
            ("abcdef\nxyz", "2 R X enter Y esc", "X\nYX\nYef\nxyz", (2, 0)),
            ("abcdef\nxyz", "R X enter Y esc j 0 .", "X\nYcdef\nX\nYz", (3, 0)),
            ("abc", "l R esc", "abc", (0, 0)),
            ("abcd", "l l l R backspace X esc", "abXd", (0, 2)),
        ]);
        let (mut v, mut d) = setup("abcdef", (0, 0));
        keys(&mut v, &mut d, "R X Y");
        assert_eq!((v.mode, v.mode.label()), (Mode::Replace, "REPLACE"));
        keys(&mut v, &mut d, "esc u");
        assert_eq!((d.text().as_str(), d.cur), ("abcdef", (0, 0))); // the session undoes as one step
        // pasted text is typed over the line too
        let (mut v, mut d) = setup("abcdef", (0, 0));
        keys(&mut v, &mut d, "R");
        v.paste(&mut d, "XY\nZ");
        keys(&mut v, &mut d, "esc");
        assert_eq!((d.text().as_str(), d.cur), ("XY\nZdef", (1, 0)));
    }
}
