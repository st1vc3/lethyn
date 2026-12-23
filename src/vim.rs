//! Vim-style modal editing for the editor pane (opt-in with `editor: vim: true`).
//!
//! Normal, insert, replace, visual and visual-line modes; counts, operators (d c y > < gu gU g~)
//! with motions and text objects, registers, marks, macros, `.` repeat, search, and a few `:`
//! commands. Insert mode is the pane's ordinary editing; everything else is handled here, on the
//! pane's Document.

use std::collections::HashMap;

use crate::editor::{Document, EditKind, Pos, Undone, cluster_start, col_at_x, next_cluster, prev_cluster, text_width};
use crate::find;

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
    /// `'A` `` `A ``: open the note mark A is in and go to the mark (`line`: to its line)
    GoMark {
        note: String,
        mark: char,
        line: bool,
    },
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
/// Marks of places in the text that vim keeps itself: the last change, the start and end of the
/// last change or yank, of the last visual selection, and where insert mode was left.
const SPECIAL_MARKS: &str = ".[]<>^";
/// A mark's column meaning the end of its line (vim's MAXCOL): whole lines yanked or shifted.
const LINE_END: usize = usize::MAX;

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
/// `iw` `aw` (`around`) in visual mode on a selection: where it goes from the cursor at `i`, one
/// object further (`back`: before it): the next run of word characters or of white space, and with
/// `aw` both. As in vim, white space at the end of a line leads into the next line's first
/// character, and going back, a run stops at the start of its line.
fn extend_word(f: &Flat, i: usize, back: bool, around: bool, big: bool) -> Option<usize> {
    let n = f.len();
    let white = |i: usize| f.cls(i, big) == SPACE;
    let run_end = |mut i: usize| {
        while i + 1 < n && f.cls(i + 1, big) == f.cls(i, big) {
            i += 1;
        }
        i
    };
    let run_start = |mut i: usize| {
        while i > 0 && f.pos[i].1 > 0 && f.cls(i - 1, big) == f.cls(i, big) {
            i -= 1;
        }
        i
    };
    let next_word = |mut i: usize| {
        while i < n && white(i) {
            i += 1;
        }
        i
    };
    // the end of white space: before the next word, or on it when it starts a line
    let white_end = |i: usize| match next_word(i) {
        j if j >= n => n - 1,
        j if f.pos[j].1 == 0 => j,
        j => j - 1,
    };
    if back {
        let i = i.checked_sub(1)?;
        let s = run_start(i);
        Some(if around && s > 0 && (white(i) || white(s - 1)) { run_start(s - 1) } else { s })
    } else {
        let i = i + 1;
        if i >= n {
            return None;
        }
        Some(match (around, white(i)) {
            (false, true) => white_end(i),
            (false, false) => run_end(i),
            (true, true) => run_end(next_word(i).min(n - 1)),
            (true, false) => {
                let e = run_end(i);
                if e + 1 < n && white(e + 1) { white_end(e + 1) } else { e }
            }
        })
    }
}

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
    /// the cursor moved (an arrow key, a click): what is typed next is a new change, as in vim
    moved: bool,
}

#[derive(Default)]
pub struct Vim {
    pub mode: Mode,
    /// how wide the editor's rows are (where lines wrap), for `gj` `gk`; 0 when unknown
    pub wrap: usize,
    keys: Vec<String>,
    /// ":" "/" or "?" and what was typed after it
    pub cmdline: Option<String>,
    search: Option<Search>,
    /// the matches of the last search show (vim's hlsearch) while the text is at this version:
    /// until an edit, Esc in normal mode, `:noh` or another note
    hl: Option<u64>,
    /// the last search went round the end of the note (true: forward, to the top) to get here
    pub wrapped: Option<(Pos, bool)>,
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
    /// where typing began in insert or replace mode (`'[` when it ends)
    insert_start: Option<Pos>,
    replaying: bool,
    /// the open note (its name), for the marks A-Z
    note: String,
    /// A-Z: the note each of these marks is in (the place is in that note's marks, so it follows
    /// the note's edits like the others)
    file_marks: HashMap<char, String>,
    /// per note: the mode of the last visual selection, and whether the cursor was at its start
    /// (`gv` selects it again)
    visuals: HashMap<String, (Mode, bool)>,
    /// the last `:` command, for `@:`
    last_cmd: Option<String>,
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

/// Where a visual selection that ends on `p` ends: after its character, or on the end of a line
/// (just past its last character, where `$` goes in visual mode), after the line break.
fn visual_end(doc: &Document, (r, c): Pos) -> Pos {
    if c >= line_len(doc, r) && r + 1 < doc.lines.len() { (r + 1, 0) } else { (r, next_cluster(&doc.lines[r], c)) }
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
pub(crate) fn whole_word(text: &str, i: usize, len: usize) -> bool {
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

    /// A search made elsewhere (ctrl+t's): `n` and `N` go on with it, as after a `/`.
    pub fn set_search(&mut self, pat: &str) {
        if !pat.is_empty() {
            self.search = Some(Search { pat: pat.to_string(), back: false, whole: false, typed: true });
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
        (self.hl, self.wrapped) = (None, None);
        self.keys.clear();
        (self.op_search, self.change, self.insert_from, self.replaced) = (None, None, None, None);
    }

    /// A note was opened, with the marks it had: the marks A-Z set in other notes since are not
    /// its any more. Like a file vim reads, its text was all changed (`'[` `']`) unless it was
    /// open before.
    pub fn enter_note(&mut self, doc: &mut Document, note: &str) {
        self.note = note.to_string();
        let mine = |c: &char| self.file_marks.get(c).is_some_and(|n| n == note);
        doc.marks.retain(|c, _| !c.is_ascii_uppercase() || mine(c));
        if !doc.marks.contains_key(&'[') {
            doc.marks.insert('[', (0, 0));
            doc.marks.insert(']', (doc.lines.len() - 1, 0));
        }
    }

    /// A note was renamed (or moved): its marks go with it.
    pub fn renamed(&mut self, old: &str, new: &str) {
        for note in self.file_marks.values_mut().filter(|n| *n == old) {
            *note = new.to_string();
        }
        if let Some(v) = self.visuals.remove(old) {
            self.visuals.insert(new.to_string(), v);
        }
        if self.note == old {
            self.note = new.to_string();
        }
    }

    /// Forget the marks in notes that are gone (deleted).
    pub fn forget(&mut self, exists: impl Fn(&str) -> bool) {
        self.file_marks.retain(|_, n| exists(n));
        self.visuals.retain(|n, _| exists(n));
    }

    /// Mark `mark` (A-Z) is gone: its note is gone or no longer has it.
    pub fn lost_mark(&mut self, mark: char) {
        self.file_marks.remove(&mark);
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
        if std::mem::take(&mut rep.moved) {
            // typing again after the cursor moved: a new change, which `.` repeats as an insert
            // (vim's "pretend we start an insert again")
            rep.typed.clear();
            self.insert_start = Some(doc.cur);
            if !self.replaying {
                self.change = Some(Change { reg: None, count: 0, keys: vec!["i".into()], text: None });
            }
        }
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

    /// The cursor moved in replace mode, from `from` (an arrow key, a click). As in vim, backspace
    /// can't put back what was replaced before, a count is dropped, and what is typed next is a
    /// change of its own: an undo step, and what `.` repeats.
    pub fn replace_moved(&mut self, doc: &mut Document, from: Pos) {
        let Some(rep) = self.replaced.as_mut() else { return };
        rep.old.clear();
        rep.count = 1;
        if !rep.moved {
            rep.moved = true;
            if let Some(change) = self.change.as_ref() {
                self.last_change = Some(Change { text: Some(rep.typed.clone()), ..change.clone() });
            }
            set_changed(doc, self.insert_start.unwrap_or(from), from);
            doc.end_group();
            doc.begin_group();
        }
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
        self.left_insert(doc, !rep.moved);
        out
    }

    /// Insert or replace mode ends: `'^` is where, `'[` `']` what was typed (unless the cursor
    /// moved since); the cursor goes back onto the last character typed.
    fn left_insert(&mut self, doc: &mut Document, typed: bool) {
        let (r, c) = doc.cur;
        doc.marks.insert('^', (r, c));
        if typed {
            set_changed(doc, self.insert_start.unwrap_or((r, c)), (r, c));
        }
        (self.insert_start, self.insert_from) = (None, None);
        self.mode = Mode::Normal;
        doc.end_group();
        doc.move_to((r, if c > 0 { prev_cluster(&doc.lines[r], c) } else { 0 }), false);
    }

    /// Insert mode: what is typed until Esc (and the change that started it) undoes as one step.
    pub fn enter_insert(&mut self, doc: &mut Document) {
        self.mode = Mode::Insert;
        self.insert_start = None; // (where the command that began it leaves the cursor)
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
        self.left_insert(doc, true);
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
        self.replace_moved(doc, doc.cur); // typing goes on somewhere else
    }

    /// Visual mode ends: its selection is what `'<` `'>` and `gv` remember.
    fn end_visual(&mut self, doc: &mut Document) {
        if let (Mode::Visual | Mode::VisualLine, Some(a)) = (self.mode, doc.anchor) {
            let c = doc.cur;
            doc.marks.insert('<', a.min(c));
            doc.marks.insert('>', a.max(c));
            self.visuals.insert(self.note.clone(), (self.mode, c < a));
        }
        self.mode = Mode::Normal;
        doc.anchor = None;
        let c = clamp_normal(doc, doc.cur);
        if c != doc.cur {
            // off the end of the line: the column it wants is where it is now
            doc.cur = c;
            doc.goal_x = None;
        }
    }

    /// `gv`: select the last visual selection again (in visual mode, the two swap).
    fn reselect(&mut self, doc: &mut Document) -> bool {
        let (Some(&lo), Some(&hi)) = (doc.marks.get(&'<'), doc.marks.get(&'>')) else { return false };
        let (mode, back) = self.visuals.get(&self.note).copied().unwrap_or((Mode::Visual, false));
        self.end_visual(doc);
        let (lo, hi) = (mark_pos(doc, lo), mark_pos(doc, hi));
        (doc.anchor, doc.cur) = if back { (Some(hi), lo) } else { (Some(lo), hi) };
        doc.goal_x = None;
        self.mode = mode;
        true
    }

    /// The selected range for drawing: visual mode includes the character under the cursor.
    pub fn selection(&self, doc: &Document) -> Option<(Pos, Pos)> {
        let a = doc.anchor?;
        let (lo, hi) = if a <= doc.cur { (a, doc.cur) } else { (doc.cur, a) };
        match self.mode {
            Mode::Visual => Some((lo, visual_end(doc, hi))),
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
            if self.mode == Mode::Normal && self.keys.is_empty() {
                self.hl = None; // the matches shown go away
            }
            self.keys.clear();
            if self.mode != Mode::Normal {
                self.end_visual(doc);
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
        if matches!(self.mode, Mode::Insert | Mode::Replace) && self.insert_start.is_none() {
            self.insert_start = Some(doc.cur); // typing begins here (`'[` when it ends)
        }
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
        } else if doc.goal_x == Some(usize::MAX) {
            // selected with `$`: to the end of the line again
            keys.extend(times(b.0 - a.0, "j"));
            keys.push("$".into());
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
                    return self.command(doc, text.trim());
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

    /// A `:` command (remembered for `@:`).
    fn command(&mut self, doc: &mut Document, cmd: &str) -> Vec<Action> {
        if !cmd.is_empty() {
            self.last_cmd = Some(cmd.to_string());
        }
        if matches!(cmd, "noh" | "nohlsearch") {
            self.hl = None;
            return vec![];
        }
        command(doc, cmd)
    }

    fn search_next(&mut self, doc: &mut Document, reverse: bool, count: usize) -> Vec<Action> {
        let Some(search) = self.search.clone() else {
            return vec![Action::Message("No previous search".into())];
        };
        let Some(q) = find::Query::new(&search.pat, search.typed, search.whole) else { return vec![] };
        let back = search.back != reverse;
        // past one round, the matches repeat: with a count, they are counted first
        let all = (count > 1).then(|| find::Matches::new(&doc.lines, &q, None));
        let steps = match &all {
            Some(m) if !m.more && !m.spans.is_empty() => (count - 1) % m.spans.len() + 1,
            _ => count.max(1),
        };
        let finder = find::Finder { lines: &doc.lines, q: &q, matches: all.as_ref() };
        let (mut at, mut round) = (doc.cur, false);
        for _ in 0..steps {
            let Some(((r, a, _), went_round)) = finder.next(at, back) else {
                return vec![Action::Message(format!("Not found: {}", search.pat))];
            };
            at = (r, a);
            round |= went_round;
        }
        doc.move_to(at, self.mode != Mode::Normal);
        self.hl = Some(doc.version);
        self.wrapped = round.then_some((at, !back));
        vec![]
    }

    /// The find bar's search was made at `from`: it is the last search now (`n` goes on with it,
    /// `back`: as `?` does), `''` goes back to `from`, and its matches show.
    pub fn searched(&mut self, doc: &mut Document, pat: &str, back: bool, from: Pos, found: bool) {
        self.search = Some(Search { pat: pat.to_string(), back, whole: false, typed: true });
        if found {
            doc.marks.insert('\'', from);
            self.hl = Some(doc.version);
        } else {
            self.failed = true; // as a search that finds nothing, it stops a macro
        }
    }

    /// The last search, as the find bar starts with it.
    pub fn last_search(&self) -> Option<&str> {
        self.search.as_ref().map(|s| s.pat.as_str())
    }

    /// The search whose matches show now (vim's hlsearch), if any, and whether it goes back.
    pub fn lit(&self, doc: &Document) -> Option<(find::Query, bool)> {
        let s = self.search.as_ref().filter(|_| self.hl == Some(doc.version))?;
        Some((find::Query::new(&s.pat, s.typed, s.whole)?, s.back))
    }

    /// The search being typed after `/` or `?`: its query, and whether it goes back.
    pub fn typing_search(&self) -> Option<(find::Query, bool)> {
        let line = self.cmdline.as_ref()?;
        let back = line.starts_with('?');
        if !back && !line.starts_with('/') {
            return None;
        }
        Some((find::Query::new(&line[1..], true, false)?, back))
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
                    self.end_visual(doc);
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
                // (as in vim, all but y end on the first non-blank: the operator starts at whichever
                // comes first, and undo brings the cursor back there)
                let end = (end, if op == "y" { LINE_END } else { first_non_blank(doc, end) });
                return Some(self.operate(doc, op, doc.cur, end, Reach::Lines));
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
                Motion::Invalid | Motion::Elsewhere(_) => {
                    self.failed = true;
                    Some(self.warning.take().map(Action::Message).into_iter().collect())
                }
                Motion::To(mut end, mut reach) => {
                    if reach == Reach::Lines && !matches!(m, "j" | "k" | "down" | "up" | "ctrl+n" | "ctrl+p") {
                        end.1 = first_non_blank(doc, end.0); // (where the motion goes: G, gg, +, ctrl+d...)
                    }
                    // dw on the last word of a line stops at the line's end
                    if (m == "w" || m == "W") && reach == Reach::Exclusive && end.0 > r {
                        end = (r, line_len(doc, r));
                        if end <= doc.cur {
                            reach = Reach::Inclusive;
                        }
                    }
                    let (lo, mut hi) = if doc.cur <= end { (doc.cur, end) } else { (end, doc.cur) };
                    if reach == Reach::Exclusive && hi.0 > lo.0 && hi.1 == 0 && !(m == "backspace" && lo.1 > 0) {
                        // vim's rule for an exclusive motion that ends at the start of a line (but not a
                        // backspace back onto the end of the line above, which takes its line break): it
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
            let anchor = doc.anchor.unwrap_or(doc.cur);
            if matches!(obj.as_str(), "w" | "W") && self.mode == Mode::Visual && anchor != doc.cur {
                // a selection already: one more word, or the white space after it, that way (as in vim)
                let f = Flat::new(doc);
                let back = doc.cur < anchor;
                match extend_word(&f, f.index(doc.cur), back, k == "a", obj == "W") {
                    Some(i) => doc.cur = f.pos[i.min(f.len() - 1)],
                    None => self.failed = true,
                }
                return Some(vec![]);
            }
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
                let name = match arg {
                    "@" => self.last_macro,
                    ":" => Some(':'),
                    _ => letter(arg).map(|c| c.to_ascii_lowercase()),
                };
                match name {
                    None if arg == "@" => out.push(Action::Message("No macro played yet".into())),
                    None => out.push(unsupported(&format!("@{arg}"))),
                    Some(':') => {
                        // the last command line again (lethyn's commands do the same however many
                        // times they run, so a count runs it once)
                        self.last_macro = Some(':');
                        match self.last_cmd.clone() {
                            Some(cmd) => out.extend(self.command(doc, &cmd)),
                            None => out.push(Action::Message("No previous command line".into())),
                        }
                    }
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
                "[" | "]" | "<" | ">" => _ = doc.marks.insert(arg.chars().next().unwrap(), doc.cur),
                _ => match letter(arg) {
                    Some(name) => {
                        doc.marks.insert(name, doc.cur);
                        if name.is_ascii_uppercase() {
                            self.file_marks.insert(name, self.note.clone());
                        }
                    }
                    None => out.push(unsupported(&format!("m{arg}"))),
                },
            },
            "R" if !visual => {
                self.mode = Mode::Replace;
                self.insert_start = None;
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
                self.end_visual(doc);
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
                let rows = (doc.anchor.unwrap_or(doc.cur).0, doc.cur.0);
                let start = self.visual_start(doc);
                self.end_visual(doc);
                doc.cur = start; // (where undo brings the cursor back)
                if k == "J" {
                    join(doc, rows.0.min(rows.1), rows.0.abs_diff(rows.1).max(1));
                } else {
                    change_case(doc, a, b, k);
                    doc.move_to(start, false);
                }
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
                self.insert_start = Some((doc.cur.0, 0)); // (the indent is part of what was typed)
            }
            "v" | "V" => {
                let mode = if k == "v" { Mode::Visual } else { Mode::VisualLine };
                if self.mode == mode {
                    self.end_visual(doc);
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
                    set_changed(doc, (r, c), (r, c));
                }
            }
            "X" => {
                let start = chars_back(&doc.lines[r], c, n);
                if start < c {
                    self.store(doc.lines[r][start..c].to_string(), false, false);
                    doc.cur = (r, start); // (as in vim, the change starts there: undo comes back there)
                    doc.replace((r, start), (r, c), "", EditKind::Other);
                    set_changed(doc, (r, start), (r, start));
                }
            }
            "D" => out = self.operate(doc, "d", doc.cur, (r, line_len(doc, r)), Reach::Exclusive),
            "C" => out = self.operate(doc, "c", doc.cur, (r, line_len(doc, r)), Reach::Exclusive),
            "s" => {
                let end = chars_fwd(&doc.lines[r], c, n);
                out = self.operate(doc, "c", doc.cur, (r, end), Reach::Exclusive);
            }
            "S" | "Y" => {
                let end = ((r + n - 1).min(doc.lines.len() - 1), LINE_END);
                out = self.operate(doc, if k == "S" { "c" } else { "y" }, doc.cur, end, Reach::Lines);
            }
            "p" | "P" => out = self.put(doc, k == "p", n),
            "u" | "ctrl+r" => {
                for _ in 0..n {
                    let Some(undone) = doc.undo_step(k == "ctrl+r") else {
                        let which = if k == "u" { "oldest" } else { "newest" };
                        out.push(Action::Message(format!("Already at {which} change")));
                        break;
                    };
                    after_undo(doc, undone);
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
                        set_changed(doc, (r, c), doc.cur);
                        doc.marks.insert('.', doc.cur);
                    }
                }
            }
            "J" => join(doc, r, n.max(2) - 1),
            "~" => {
                let end = chars_fwd(&doc.lines[r], c, n);
                if end > c {
                    change_case(doc, (r, c), (r, end), "~");
                    set_changed(doc, (r, c), (r, prev_cluster(&doc.lines[r], end)));
                }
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
            "g" if arg == "v" => {
                if !self.reselect(doc) {
                    self.failed = true;
                }
            }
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
                    Motion::Elsewhere(action) => out.push(action),
                    Motion::Invalid => {
                        self.failed = true;
                        out.extend(self.warning.take().map(Action::Message));
                    }
                    Motion::To(p, reach) => {
                        if JUMPS.contains(&k) || k == "g" && matches!(arg, "g" | "*" | "#") {
                            doc.marks.insert('\'', doc.cur); // `''` comes back here
                        }
                        // (ctrl+d and ctrl+u go to the first non-blank, as with vim's 'startofline')
                        let keep_goal = matches!(k, "j" | "k" | "down" | "up" | "ctrl+n" | "ctrl+p")
                            || k == "g" && matches!(arg, "j" | "k");
                        let p = if reach == Reach::Lines && !keep_goal { (p.0, first_non_blank(doc, p.0)) } else { p };
                        doc.move_to_keep(p, visual, keep_goal);
                        if matches!(k, "$" | "end") {
                            doc.goal_x = Some(usize::MAX); // the end of every line it moves to next
                        }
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
        let visual = matches!(self.mode, Mode::Visual | Mode::VisualLine);
        match k.as_str() {
            // (without an operator, h and l fail where they can't move: the column the cursor wants
            // stays)
            "h" | "left" if c == 0 && !operator => Motion::Invalid,
            "h" | "left" => to((r, chars_back(&doc.lines[r], c, n)), Reach::Exclusive),
            "l" | "right" => {
                // (in visual mode, or for an operator, up to just past the last character)
                let limit = if operator || visual { line_len(doc, r) } else { last_char(doc, r) };
                let p = chars_fwd(&doc.lines[r], c, n).min(limit);
                if p <= c && !operator { Motion::Invalid } else { to((r, p.max(c)), Reach::Exclusive) }
            }
            "backspace" => {
                // like h, on to the end of the line above (vim's 'whichwrap' "b")
                let (mut r, mut c) = (r, c);
                for _ in 0..n {
                    if c > 0 {
                        c = prev_cluster(&doc.lines[r], c);
                    } else if r > 0 {
                        r -= 1;
                        c = if operator || visual { line_len(doc, r) } else { last_char(doc, r) };
                    } else {
                        break;
                    }
                }
                if (r, c) == doc.cur && !operator { Motion::Invalid } else { to((r, c), Reach::Exclusive) }
            }
            "space" | " " => {
                // like l, on to the start of the line below (vim's 'whichwrap' "s")
                let (mut r, mut c) = (r, c);
                for _ in 0..n {
                    let limit = if operator || visual { line_len(doc, r) } else { last_char(doc, r) };
                    if c < limit {
                        c = next_cluster(&doc.lines[r], c).min(limit);
                    } else if r < last {
                        (r, c) = (r + 1, 0);
                    } else {
                        break;
                    }
                }
                if (r, c) == doc.cur && !operator { Motion::Invalid } else { to((r, c), Reach::Exclusive) }
            }
            "j" | "k" | "down" | "up" | "ctrl+n" | "ctrl+p" | "ctrl+d" | "ctrl+u" => {
                let down = matches!(k.as_str(), "j" | "down" | "ctrl+n" | "ctrl+d");
                let lines = if matches!(k.as_str(), "ctrl+d" | "ctrl+u") { (page / 2).max(1) } else { n };
                let target = if down { (r + lines).min(last) } else { r.saturating_sub(lines) };
                if target == r && !operator {
                    return Motion::Invalid;
                }
                // (the column it wants: after `$` the end of every line, which in visual mode is just
                // past its last character)
                let goal = *doc.goal_x.get_or_insert_with(|| text_width(&doc.lines[r][..c]));
                let line = &doc.lines[target];
                to((target, col_at_x(line, 0, line.len(), goal.min(i64::MAX as usize) as i64)), Reach::Lines)
            }
            "+" | "enter" | "-" | "_" => {
                if matches!(k.as_str(), "+" | "enter") && r == last || k == "-" && r == 0 {
                    return Motion::Invalid;
                }
                let target = match k.as_str() {
                    "+" | "enter" => r + n,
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
                    (t, if operator || visual { line_len(doc, t) } else { last_char(doc, t) }),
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
                Some(d @ ("j" | "k")) => {
                    // by rows on the screen, where a long line wraps
                    let rows = if d == "j" { n as isize } else { -(n as isize) };
                    let width = if self.wrap == 0 { usize::MAX } else { self.wrap }; // (0: unknown, no wrapping)
                    match doc.row_target(rows, width) {
                        (_, 0) => Motion::Invalid,
                        (p, _) => to(p, Reach::Exclusive),
                    }
                }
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
                let mark = match name.as_str() {
                    "'" | "`" => Some('\''),
                    n => n
                        .chars()
                        .next()
                        .filter(|c| n.len() == 1 && (c.is_ascii_alphabetic() || SPECIAL_MARKS.contains(*c))),
                };
                let Some(mark) = mark else {
                    self.warning = Some(format!("{k}{name} not supported"));
                    return Motion::Invalid;
                };
                if let Some(note) = self.file_marks.get(&mark).filter(|n| **n != self.note) {
                    if operator {
                        self.warning = Some(format!("Mark {mark} is in another note"));
                        return Motion::Invalid;
                    }
                    return Motion::Elsewhere(Action::GoMark { note: note.clone(), mark, line: k == "'" });
                }
                // (before any jump, `''` goes to the top, as in vim)
                let Some(&(r, c)) = doc.marks.get(&mark).or((mark == '\'').then_some(&(0, 0))) else {
                    self.warning = Some("Mark not set".into());
                    return Motion::Invalid;
                };
                if r > last {
                    self.warning = Some("Mark has invalid line number".into());
                    return Motion::Invalid;
                }
                // a selection of whole lines: from the start of its first line to the end of its last
                let lines = self.visuals.get(&self.note).is_some_and(|v| v.0 == Mode::VisualLine);
                let c = match mark {
                    '<' if lines => 0,
                    '>' if lines => LINE_END,
                    _ => c,
                };
                let p = mark_pos(doc, (r, c));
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
    /// Apply operator `op` from `a` to `b` (either order; with `Reach::Lines`, on their whole lines,
    /// the columns saying where the operator started, as in vim).
    fn operate(&mut self, doc: &mut Document, op: &str, a: Pos, b: Pos, reach: Reach) -> Vec<Action> {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        // vim starts an operator at the start of its text: undo brings the cursor back there
        doc.cur = lo;
        if reach == Reach::Lines {
            let (r0, r1) = (lo.0, hi.0);
            let text: String = doc.lines[r0..=r1].iter().map(|l| format!("{l}\n")).collect();
            match op {
                _ if CASE_OPS.contains(&op) => {
                    change_case(doc, (r0, 0), (r1, line_len(doc, r1)), op);
                    doc.move_to(lo, false); // (where the operator started, as in vim)
                    set_changed(doc, (r0, 0), (r1, LINE_END));
                    return vec![];
                }
                "y" => {
                    set_changed(doc, (r0, 0), (r1, LINE_END));
                    doc.move_to((r0, lo.1.min(last_char(doc, r0))), false);
                    return self.store(text, true, true);
                }
                ">" | "<" => {
                    doc.anchor = Some((r1, line_len(doc, r1)));
                    doc.indent(op == "<");
                    set_changed(doc, lo, (r1, LINE_END));
                    doc.move_to((r0, first_non_blank(doc, r0)), false); // onto the first shifted line
                    return vec![];
                }
                "c" => {
                    let indent = doc.lines[r0][..first_non_blank(doc, r0)].to_string();
                    doc.cur = (r0, 0);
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
                    // (the marks name the place of the deleted lines, even past the end)
                    set_changed(doc, lo, lo);
                    doc.marks.insert('.', (r0, 0));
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
            set_changed(doc, lo, before(doc, hi));
            return vec![];
        }
        let text = doc.get_text(lo, hi);
        match op {
            "y" => {
                set_changed(doc, lo, before(doc, hi));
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
                } else {
                    set_changed(doc, lo, lo);
                }
                self.store(text, false, false)
            }
        }
    }

    /// An operator on the visual selection (`lines`: on its whole lines, whatever the mode).
    fn operate_visual(&mut self, doc: &mut Document, op: &str, lines: Option<bool>) -> Vec<Action> {
        let lines = lines.unwrap_or(self.mode == Mode::VisualLine);
        let start = self.visual_start(doc);
        let end = doc.anchor.unwrap_or(doc.cur).max(doc.cur);
        self.end_visual(doc);
        if !lines && matches!(op, "d" | "c" | "y") && end.1 >= line_len(doc, end.0) {
            // to the end of a line (`v$`): its line break too
            return self.operate(doc, op, start, visual_end(doc, end), Reach::Exclusive);
        }
        self.operate(doc, op, start, end, if lines { Reach::Lines } else { Reach::Inclusive })
    }

    /// Where an operator on the visual selection starts: its first character, or with whole
    /// lines selected from below (`Vj`), the start of its first line (as vim does).
    fn visual_start(&self, doc: &Document) -> Pos {
        let a = doc.anchor.unwrap_or(doc.cur);
        if self.mode == Mode::VisualLine && a < doc.cur { (a.0, 0) } else { a.min(doc.cur) }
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
            let first = r + usize::from(after);
            if after {
                let end = (r, line_len(doc, r));
                doc.replace(end, end, &format!("\n{}", body.trim_end_matches('\n')), EditKind::Other);
            } else {
                doc.replace((r, 0), (r, 0), &body, EditKind::Other);
            }
            set_changed(doc, (first, 0), (first + body.matches('\n').count() - 1, LINE_END));
            doc.marks.insert('.', (first, 0));
            doc.move_to((first, first_non_blank(doc, first)), false);
        } else {
            let at = if after && !doc.lines[r].is_empty() { (r, next_cluster(&doc.lines[r], c)) } else { (r, c) };
            doc.replace(at, at, &text.repeat(n), EditKind::Other);
            let end = doc.cur;
            set_changed(doc, at, before(doc, end));
            // on the last character put, or with more than one line, on the first (as in vim)
            let p = if text.contains('\n') { at } else { (end.0, prev_cluster(&doc.lines[end.0], end.1)) };
            doc.move_to(p, false);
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
            self.end_visual(doc);
            return vec![];
        }
        if text.len().saturating_mul(n) > PUT_MAX {
            return vec![Action::Message("Too much text to put".into())];
        }
        let line_mode = self.mode == Mode::VisualLine;
        let (lo, hi) = self.selection(doc).unwrap_or((doc.cur, doc.cur));
        self.end_visual(doc);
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
        let end = before(doc, doc.cur);
        set_changed(doc, lo, end);
        if lines || line_mode {
            let r = lo.0 + usize::from(lines && !line_mode);
            doc.move_to((r, first_non_blank(doc, r)), false);
        } else if body.contains('\n') {
            doc.move_to(lo, false); // more than one line: on the first character put (as in vim)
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
    /// a mark in another note: open it there
    Elsewhere(Action),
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

/// The character before `p` (the last one of a range that ends at `p`).
fn before(doc: &Document, (r, c): Pos) -> Pos {
    if c > 0 { (r, prev_cluster(&doc.lines[r], c)) } else { (r.saturating_sub(1), line_len(doc, r.saturating_sub(1))) }
}

/// `'[` and `']`: where the last change or yank began and ended.
fn set_changed(doc: &mut Document, a: Pos, b: Pos) {
    doc.marks.insert('[', a);
    doc.marks.insert(']', b);
}

/// Join `n` lines below `r` onto it, with single spaces (vim's J).
fn join(doc: &mut Document, r: usize, n: usize) {
    let start = (r, line_len(doc, r));
    if r + 1 < doc.lines.len() {
        set_changed(doc, start, start);
    }
    doc.begin_group(); // one undo step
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
        doc.marks.insert(']', (r, line_len(doc, r)));
        doc.marks.insert('.', (r + 1, 0)); // (vim's: where the lines joined were deleted)
    }
    doc.end_group();
}

/// The cursor after an undo or redo, as vim puts it: where it was when the change was made, if
/// that is on the lines that changed or next to them; else on the first non-blank of the first of
/// them (or of that line, if it is gone). `'[` `']` and `'.` go to the lines that changed.
fn after_undo(doc: &mut Document, u: Undone) {
    let last = doc.lines.len() - 1;
    let near = (u.at.saturating_sub(1)..=u.at + u.lines).contains(&u.before.0);
    let p = if near && u.before.0 <= last {
        mark_pos(doc, u.before)
    } else {
        let r = if near { last } else { u.at.min(last) };
        (r, first_non_blank(doc, r))
    };
    doc.move_to(p, false);
    set_changed(doc, (u.at, 0), (u.at + u.lines.max(1) - 1, 0));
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

/// A `:` command (the Vim method `command` remembers it for `@:`).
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
        // space-separated tokens (insert mode types them, enter, space and backspace too); a token
        // like <ctrl+r> stands for a named key. As in the app, a key goes into the macro being
        // recorded, and a macro plays its keys in its place, as one undo step.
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
                    match k.as_str() {
                        "backspace" => d.backspace(false),
                        "enter" => d.insert("\n"),
                        "space" => d.insert(" "),
                        k => d.insert(k),
                    }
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
    fn a_search_lights_its_matches_until_an_edit_or_esc() {
        let lit = |v: &Vim, d: &Document| v.lit(d).map(|(q, back)| (q.pat, q.smart, q.whole, back));
        let (mut v, mut d) = setup("foo bar\nFoo foo", (0, 0));
        assert_eq!(lit(&v, &d), None);
        keys(&mut v, &mut d, "/ f o enter");
        assert_eq!(lit(&v, &d), Some(("fo".into(), true, false, false)));
        assert_eq!(v.wrapped, None);
        keys(&mut v, &mut d, "n n");
        assert_eq!((d.cur, v.wrapped), ((0, 0), Some(((0, 0), true)))); // round to the top
        keys(&mut v, &mut d, "N");
        assert_eq!((d.cur, v.wrapped), ((1, 4), Some(((1, 4), false))));
        keys(&mut v, &mut d, "esc");
        assert_eq!(lit(&v, &d), None);
        keys(&mut v, &mut d, "*");
        assert_eq!(lit(&v, &d), Some(("foo".into(), false, true, false)));
        keys(&mut v, &mut d, "d esc"); // Esc ending a command leaves them
        assert!(lit(&v, &d).is_some());
        keys(&mut v, &mut d, "x");
        assert_eq!(lit(&v, &d), None);
        keys(&mut v, &mut d, "? b enter");
        assert_eq!(lit(&v, &d), Some(("b".into(), true, false, true)));
        keys(&mut v, &mut d, ": n o h enter");
        assert_eq!(lit(&v, &d), None);
        // the find bar's search is vim's last search
        v.searched(&mut d, "Bar", false, (1, 0), true);
        assert_eq!((v.last_search(), d.marks.get(&'\'').copied()), (Some("Bar"), Some((1, 0))));
        assert!(lit(&v, &d).is_some() && !v.take_failed());
        v.searched(&mut d, "zz", false, (1, 0), false);
        assert!(v.take_failed()); // not found: a macro stops there
        v.reset();
        assert_eq!(lit(&v, &d), None);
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
        assert_eq!(keys(&mut v, &mut d, "m ."), [Action::Message("m. not supported".into())]);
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

    #[test]
    fn undo_and_redo_put_the_cursor_where_nvim_does() {
        // at the start of what changed, or where the cursor was when it changed if that is there;
        // checked against nvim
        check(&[
            ("abc def\nxyz", "w i X Y esc u", "abc def\nxyz", (0, 4)),
            ("abc def\nxyz", "w i X Y esc u ctrl+r", "abc XYdef\nxyz", (0, 4)),
            ("abc def\nxyz", "w a X Y esc u ctrl+r", "abc dXYef\nxyz", (0, 5)),
            ("abc def\nxyz", "w A X Y esc u ctrl+r", "abc defXY\nxyz", (0, 7)),
            ("abc def\nxyz", "w A X Y esc u", "abc def\nxyz", (0, 6)),
            ("abc def\nxyz", "w A X enter Y esc u ctrl+r", "abc defX\nY\nxyz", (0, 7)),
            ("abc def\nxyz", "w A X enter Y esc u", "abc def\nxyz", (0, 6)),
            ("abc def\nxyz", "w I X Y esc u ctrl+r", "XYabc def\nxyz", (0, 0)),
            ("abc def\nxyz", "w o X Y esc u ctrl+r", "abc def\nXY\nxyz", (0, 4)),
            ("abc def\nxyz", "w o X Y esc u", "abc def\nxyz", (0, 4)),
            ("abc def\nxyz", "j l O X Y esc u ctrl+r", "abc def\nXY\nxyz", (1, 1)),
            ("abc def\nxyz", "j l O X Y esc u", "abc def\nxyz", (1, 1)),
            ("abc def\nxyz", "w d d u ctrl+r", "xyz", (0, 0)),
            ("abc def\nxyz", "w d d u", "abc def\nxyz", (0, 0)),
            ("abc def\nxyz", "j l d d u ctrl+r", "abc def", (0, 0)),
            ("abc def\nxyz", "j l d d u", "abc def\nxyz", (1, 0)),
            ("a\nbcd\nefgh\nij", "j l l d d u ctrl+r", "a\nefgh\nij", (1, 0)),
            ("a\nbcd\nefgh\nij", "j l l 2 d d u ctrl+r", "a\nij", (1, 1)),
            ("a\nbcd\nefgh\nij", "j l l 2 d d u", "a\nbcd\nefgh\nij", (1, 2)),
            ("a\nbcd\nefgh\nij", "G l d d u ctrl+r", "a\nbcd\nefgh", (2, 0)),
            ("a\nbcd\nefgh\nij", "G l d d u", "a\nbcd\nefgh\nij", (3, 0)),
            ("abc def\nxyz", "w x u ctrl+r", "abc ef\nxyz", (0, 4)),
            ("abc def\nxyz", "w x u", "abc def\nxyz", (0, 4)),
            ("abc def\nxyz", "w 3 x u ctrl+r", "abc \nxyz", (0, 3)),
            ("abc def\nxyz", "w X u ctrl+r", "abcdef\nxyz", (0, 3)),
            ("abc def\nxyz", "w y w P u ctrl+r", "abc defdef\nxyz", (0, 4)),
            ("abc def\nxyz", "w y w p u ctrl+r", "abc ddefef\nxyz", (0, 4)),
            ("abc def\nxyz", "w y w p u", "abc def\nxyz", (0, 4)),
            ("abc def\nxyz", "w y y p u ctrl+r", "abc def\nabc def\nxyz", (0, 4)),
            ("abc def\nxyz", "w y y p u", "abc def\nxyz", (0, 4)),
            ("abc def\nxyz", "w y y P u ctrl+r", "abc def\nabc def\nxyz", (0, 4)),
            ("abc def\nxyz", "w y y P u", "abc def\nxyz", (0, 4)),
            ("abc def\nxyz", "j y y k p u ctrl+r", "abc def\nxyz\nxyz", (0, 0)),
            ("abc def\nxyz", "w J u ctrl+r", "abc def xyz", (0, 4)),
            ("abc def\nxyz", "w J u", "abc def\nxyz", (0, 4)),
            ("abc def\n  xyz\nlast", "w J u ctrl+r", "abc def xyz\nlast", (0, 4)),
            ("abc def\nxyz", "w > > u ctrl+r", "\tabc def\nxyz", (0, 0)),
            ("abc def\nxyz", "w > > u", "abc def\nxyz", (0, 0)),
            ("abc def\nxyz", "w > j u ctrl+r", "\tabc def\n\txyz", (0, 4)),
            ("abc def\nxyz", "j l > > u ctrl+r", "abc def\n\txyz", (1, 0)),
            ("\tabc def\nxyz", "w < < u ctrl+r", "abc def\nxyz", (0, 1)),
            ("\tabc def\nxyz", "w < < u", "\tabc def\nxyz", (0, 1)),
            ("abcdef\nxyz", "l R X Y esc u ctrl+r", "aXYdef\nxyz", (0, 1)),
            ("abcdef\nxyz", "l R X Y esc u", "abcdef\nxyz", (0, 1)),
            ("abcdef\nxyz", "l R X enter Y esc u ctrl+r", "aX\nYdef\nxyz", (0, 1)),
            ("abcdef\nxyz", "l R X enter Y esc u", "abcdef\nxyz", (0, 1)),
            ("abc def ghi\nxyz\nlast", "w d j u ctrl+r", "last", (0, 3)),
            ("abc def ghi\nxyz\nlast", "w d j u", "abc def ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w c w Q esc u ctrl+r", "abc Q ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w c w Q esc u", "abc def ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w c c Q esc u ctrl+r", "Q\nxyz\nlast", (0, 0)),
            ("abc def ghi\nxyz\nlast", "w c c Q esc u", "abc def ghi\nxyz\nlast", (0, 0)),
            ("abc def ghi\nxyz\nlast", "w D u ctrl+r", "abc \nxyz\nlast", (0, 3)),
            ("abc def ghi\nxyz\nlast", "w C Q esc u ctrl+r", "abc Q\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w r Q u ctrl+r", "abc Qef ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w ~ u ctrl+r", "abc Def ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w g U w u ctrl+r", "abc DEF ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w g U w u", "abc def ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w v j d u ctrl+r", "abc last", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w v j d u", "abc def ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "j V j d u ctrl+r", "abc def ghi", (0, 0)),
            ("abc def ghi\nxyz\nlast", "j V j d u", "abc def ghi\nxyz\nlast", (1, 0)),
            ("abc def ghi\nxyz\nlast", "w d w u ctrl+r", "abc ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w d w j u", "abc def ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w d w j u ctrl+r", "abc ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w d w j l u k ctrl+r", "abc ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "w x j x u u ctrl+r ctrl+r", "abc ef ghi\nxy\nlast", (1, 1)),
            ("abc def ghi\nxyz\nlast", "w x j x u u ctrl+r", "abc ef ghi\nxyz\nlast", (0, 4)),
            ("abc def ghi\nxyz\nlast", "G d d u ctrl+r", "abc def ghi\nxyz", (1, 0)),
            ("abc def ghi\nxyz\nlast", "G o n e w esc u ctrl+r", "abc def ghi\nxyz\nlast\nnew", (2, 0)),
            ("abc def ghi\nxyz\nlast", "G o n e w esc u", "abc def ghi\nxyz\nlast", (2, 0)),
            ("abc def ghi\n\txyz\nlast", "w j l d d k u", "abc def ghi\n\txyz\nlast", (1, 1)),
            ("abc def ghi\n\txyz\nlast", "j d d k $ u", "abc def ghi\n\txyz\nlast", (1, 0)),
            ("abc def ghi\n\txyz\nlast", "j d d k $ u ctrl+r", "abc def ghi\nlast", (1, 0)),
            ("abc def ghi\nxyz\nlast", "w i a b esc j i c d esc u ctrl+r", "abc abdef ghi\nxycdz\nlast", (1, 2)),
            ("abc def ghi\nxyz\nlast", "w q a x j q @ a u ctrl+r", "abc ef ghi\nxy\nlast", (1, 1)),
            ("abc def ghi\nxyz uvw", "ctrl+r", "abc def ghi\nxyz uvw", (0, 0)),
            ("abc def ghi\nxyz uvw", "w x 3 u", "abc def ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w x l x l x 2 u ctrl+r", "abc e ghi\nxyz uvw", (0, 5)),
            ("abc def ghi\nxyz uvw", "w d e u 2 ctrl+r", "abc  ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw\nlast", "j d d . u u ctrl+r", "abc def ghi\nlast", (1, 0)),
            ("abc def ghi\nxyz uvw\nlast", "j d d . u u ctrl+r ctrl+r", "abc def ghi", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w c i w N E W esc j . u ctrl+r", "abc NEW ghi\nxyz NEW\nlast", (1, 4)),
            ("abc def ghi\nxyz uvw\nlast", "w y y j p u", "abc def ghi\nxyz uvw\nlast", (1, 4)),
            ("abc def ghi\nxyz uvw\nlast", "j $ x k u", "abc def ghi\nxyz uvw\nlast", (1, 6)),
            ("abc def ghi\nxyz uvw\nlast", "j $ x k 0 u ctrl+r", "abc def ghi\nxyz uv\nlast", (1, 5)),
            ("abc def ghi\nxyz uvw\nlast", "j $ x k 0 u j j ctrl+r", "abc def ghi\nxyz uv\nlast", (1, 5)),
            ("abc def ghi\n  xyz uvw\nlast", "j c c Q esc u", "abc def ghi\n  xyz uvw\nlast", (1, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "j c c Q esc u ctrl+r", "abc def ghi\n  Q\nlast", (1, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "j l V j d u", "abc def ghi\n  xyz uvw\nlast", (1, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "j $ v k d u", "abc def ghi\n  xyz uvw\nlast", (0, 10)),
            ("abc def ghi\n  xyz uvw\nlast", "j $ v k d u ctrl+r", "abc def ghi\nlast", (0, 10)),
            ("abc def ghi\n  xyz uvw\nlast", "w d b u", "abc def ghi\n  xyz uvw\nlast", (0, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "G d k u", "abc def ghi\n  xyz uvw\nlast", (1, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "G l d k u ctrl+r", "abc def ghi", (0, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "w g U U u", "abc def ghi\n  xyz uvw\nlast", (0, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "w g U U u ctrl+r", "ABC DEF GHI\n  xyz uvw\nlast", (0, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "j l l y y G p u", "abc def ghi\n  xyz uvw\nlast", (2, 0)),
            (
                "abc def ghi\n  xyz uvw\nlast",
                "j l l y y G P u ctrl+r",
                "abc def ghi\n  xyz uvw\n  xyz uvw\nlast",
                (2, 0),
            ),
            ("abc def ghi\n  xyz uvw\nlast", "w 3 J u ctrl+r", "abc def ghi xyz uvw last", (0, 4)),
            ("abc def ghi\n  xyz uvw\nlast", "w ~ ~ ~ u", "abc DEf ghi\n  xyz uvw\nlast", (0, 6)),
            ("abc def ghi\n  xyz uvw\nlast", "w 3 ~ u ctrl+r", "abc DEF ghi\n  xyz uvw\nlast", (0, 4)),
            ("abc def ghi\n  xyz uvw\nlast", "w v e ~ u ctrl+r", "abc DEF ghi\n  xyz uvw\nlast", (0, 4)),
            ("abc def ghi\n  xyz uvw\nlast", "$ v j U u", "abc def ghi\n  xyz uvw\nlast", (0, 10)),
            ("abc def ghi\n  xyz uvw\nlast", "w d $ u ctrl+r", "abc \n  xyz uvw\nlast", (0, 3)),
            ("abc def ghi\n  xyz uvw\nlast", "w X u", "abc def ghi\n  xyz uvw\nlast", (0, 3)),
            ("abc def ghi\n  xyz uvw\nlast", "w 2 X u ctrl+r", "abdef ghi\n  xyz uvw\nlast", (0, 2)),
            ("abc def ghi\n  xyz uvw\nlast", "w s Q esc u ctrl+r", "abc Qef ghi\n  xyz uvw\nlast", (0, 4)),
            ("abc def ghi\n  xyz uvw\nlast", "j S Q esc u", "abc def ghi\n  xyz uvw\nlast", (1, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "j O Q esc u", "abc def ghi\n  xyz uvw\nlast", (1, 0)),
            ("abc def ghi\n  xyz uvw\nlast", "j l O Q esc u ctrl+r", "abc def ghi\n  Q\n  xyz uvw\nlast", (1, 1)),
            ("abc def ghi\n  xyz uvw\nlast", "w y w P u", "abc def ghi\n  xyz uvw\nlast", (0, 4)),
            ("abc def ghi\n  xyz uvw\nlast", "w y w j p u", "abc def ghi\n  xyz uvw\nlast", (1, 4)),
            ("abc def ghi\n  xyz uvw\nlast", "w y w j p u ctrl+r", "abc def ghi\n  xyzdef  uvw\nlast", (1, 4)),
        ]);
    }

    #[test]
    fn special_marks_gv_and_at_colon_match_nvim() {
        // `. `[ `] `< `> `^, gv, @: and @@ after it; checked against nvim
        check(&[
            ("a\nb\nc\nd\ne", ": 3 enter g g @ : x", "a\nb\n\nd\ne", (2, 0)),
            ("a\nb\nc\nd\ne", ": 3 enter g g @ : G @ @ x", "a\nb\n\nd\ne", (2, 0)),
            ("a\nb\nc\nd\ne", ": 3 enter g g 2 @ : x", "a\nb\n\nd\ne", (2, 0)),
            ("a\nb\nc\nd\ne", "@ : x", "\nb\nc\nd\ne", (0, 0)),
            ("a\nb\nc\nd\ne", "q a x q : 4 enter g g @ a @ : @ @ x", "\nb\nc\n\ne", (3, 0)),
            ("abc def ghi\nxyz uvw", "w v e esc 0 g v d", "abc  ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w v e o esc 0 g v d", "abc  ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w v e o esc 0 g v o d", "abc  ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "j V esc g g g v d", "abc def ghi", (0, 0)),
            ("abc def ghi\nxyz uvw", "w v l esc j b v g v d", "abc f ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w v l esc j b v g v g v d", "abc def ghi\nxyz vw", (1, 4)),
            ("abc def ghi\nxyz uvw", "g v x", "bc def ghi\nxyz uvw", (0, 0)),
            ("abc def ghi\nxyz uvw", "w v e y $ g v d", "abc  ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w v e y ` < x", "abc ef ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w v e y ` > x", "abc de ghi\nxyz uvw", (0, 6)),
            ("abc def ghi\nxyz uvw", "j l V y g g ` < x", "abc def ghi\nyz uvw", (1, 0)),
            ("abc def ghi\nxyz uvw", "j l V y g g ` > x", "abc def ghi\nxyz uv", (1, 5)),
            ("abc def ghi\nxyz uvw", "j l V y g g ' > x", "abc def ghi\nyz uvw", (1, 0)),
            ("abc def ghi\nxyz uvw", "w v e y ' > x", "bc def ghi\nxyz uvw", (0, 0)),
            ("abc def ghi\nxyz uvw", "w i X esc $ ` ^ x", "abc Xef ghi\nxyz uvw", (0, 5)),
            ("abc def ghi\nxyz uvw", "w i X esc $ ' ^ x", "bc Xdef ghi\nxyz uvw", (0, 0)),
            ("abc def ghi\nxyz uvw", "w y e $ ` [ x", "abc ef ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w y e 0 ` ] x", "abc de ghi\nxyz uvw", (0, 6)),
            ("abc def ghi\nxyz uvw", "w y y $ ` ] x", "abc def gh\nxyz uvw", (0, 9)),
            ("abc def ghi\nxyz uvw", "w x $ ` . x", "abc f ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w x j ` . x", "abc f ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "j x k ' . x", "abc def ghi\nz uvw", (1, 0)),
            ("abc def ghi\nxyz uvw", "w c w Q Q esc 0 ` [ x", "abc Q ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w c w Q Q esc 0 ` ] x", "abc QQghi\nxyz uvw", (0, 6)),
            ("abc def ghi\nxyz uvw", "w m [ $ ` [ x", "abc ef ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w m < l m > 0 g v d", "abc f ghi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "j d d ` [ x", "bc def ghi", (0, 0)),
            ("abc def ghi\nxyz uvw", "w d w $ ` [ x", "abc hi\nxyz uvw", (0, 4)),
            ("abc def ghi\nxyz uvw", "w R X Y esc 0 ` ] x", "abc XY ghi\nxyz uvw", (0, 6)),
            ("abc def ghi\nxyz uvw", "j y y k p ` ] x", "abc def ghi\nxyz uv\nxyz uvw", (1, 5)),
            ("abc def ghi\nxyz uvw", "w J ` [ x", "abc def ghixyz uvw", (0, 11)),
            ("abc def ghi\nxyz uvw", "w > > ` ] x", "\tabc def gh\nxyz uvw", (0, 10)),
            ("abc def ghi\nxyz uvw", "w 2 r Q 0 ` . x", "abc Qf ghi\nxyz uvw", (0, 5)),
            ("abc def ghi\nxyz uvw", "u", "abc def ghi\nxyz uvw", (0, 0)),
        ]);
    }

    #[test]
    fn marks_a_to_z_name_their_note() {
        let (mut v, mut d) = setup("one two\nthree", (0, 4));
        v.enter_note(&mut d, "Home");
        keys(&mut v, &mut d, "m A");
        let mut other = Document::new("x\ny");
        v.enter_note(&mut other, "Other");
        let go = Action::GoMark { note: "Home".into(), mark: 'A', line: false };
        assert_eq!(keys(&mut v, &mut other, "` A"), vec![go]);
        assert_eq!(keys(&mut v, &mut other, "d ' A"), vec![Action::Message("Mark A is in another note".into())]);
        assert_eq!(other.text(), "x\ny"); // (and the d didn't wait for more)
        v.renamed("Home", "Start");
        let go = Action::GoMark { note: "Start".into(), mark: 'A', line: true };
        assert_eq!(keys(&mut v, &mut other, "' A"), vec![go]);
        keys(&mut v, &mut other, "m A"); // set again here: Start loses it
        v.enter_note(&mut d, "Start");
        let go = Action::GoMark { note: "Other".into(), mark: 'A', line: true };
        assert_eq!(keys(&mut v, &mut d, "' A"), vec![go]);
        v.enter_note(&mut d, "Start");
        keys(&mut v, &mut d, "m B");
        v.enter_note(&mut other, "Other");
        v.forget(|n| n != "Start"); // deleted
        assert_eq!(keys(&mut v, &mut other, "' B"), vec![Action::Message("Mark not set".into())]);
        keys(&mut v, &mut other, "G d d"); // (`'[` is where the line was: past the end now)
        assert_eq!(keys(&mut v, &mut other, "' ["), vec![Action::Message("Mark has invalid line number".into())]);
    }

    #[test]
    fn end_of_line_and_visual_moves_match_nvim() {
        // `$` keeps to the ends of lines, visual mode reaches past the last character (and takes
        // the line break), space and backspace go on to the next / previous line, linewise
        // operators start on the first non-blank (vim's 'startofline'); checked against nvim
        check(&[
            ("abc def ghi\nxyz uvw\nlast", "w y w P u ` [", "abc def ghi\nxyz uvw\nlast", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w x u ` ]", "abc def ghi\nxyz uvw\nlast", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w i X esc u ` ]", "abc def ghi\nxyz uvw\nlast", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w r X u ` ]", "abc def ghi\nxyz uvw\nlast", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w ~ u ` ]", "abc def ghi\nxyz uvw\nlast", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w d w u ` ]", "abc def ghi\nxyz uvw\nlast", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w d w u ctrl+r ` ]", "abc ghi\nxyz uvw\nlast", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w c w Q esc u ` ]", "abc def ghi\nxyz uvw\nlast", (0, 0)),
            ("abc def ghi\nxyz uvw\nlast", "y y P u ` ]", "abc def ghi\nxyz uvw\nlast", (1, 0)),
            ("abc def ghi\nxyz uvw\nlast", "w J u ` ]", "abc def ghi\nxyz uvw\nlast", (1, 0)),
            ("abc\nxyz uvw\nlast", "$ v j d", "ablast", (0, 2)),
            ("abc\nxyz uvw\nlast", "j $ v k d", "abc\nlast", (0, 2)),
            ("abc\nxyz uvw\nlast", "j $ k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "$ j j x", "abc\nxyz uvw\nlas", (2, 2)),
            ("abc\nxyz uvw\nlast", "2 $ x", "abc\nxyz uv\nlast", (1, 5)),
            ("abc\nxyz uvw\nlast", "j $ v k k d", "abc\nlast", (0, 2)),
            ("abc\nxyz uvw\nlast", "v $ d", "xyz uvw\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "v $ y P", "abc\nabc\nxyz uvw\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "j l l l l v k d", "abcvw\nlast", (0, 3)),
            ("abc\nxyz uvw\nlast", "j l l l l v k l d", "abcvw\nlast", (0, 3)),
            ("abc\nxyz uvw\nlast", "v l l l l d", "xyz uvw\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "v l l l l l d", "xyz uvw\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "$ v j h d", "ab\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ v k h d", "ab\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ v k esc x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ v k o d", "abc\nlast", (0, 2)),
            ("abc\nxyz uvw\nlast", "j $ h k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ v k ~", "abc\nXYZ UVW\nlast", (0, 2)),
            ("abc\nxyz uvw\nlast", "j $ v k y P", "ab\nxyz uvwc\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ v k r Q", "abc\nQQQQQQQ\nlast", (0, 2)),
            ("abc\nxyz uvw\nlast", "j $ v k c Q esc", "abcQ\nlast", (0, 3)),
            ("abc\nxyz uvw\nlast", "j $ v k J", "abc xyz uvw\nlast", (0, 3)),
            ("abc\nxyz uvw\nlast", "j $ v k p", "abc\nlast", (0, 2)),
            ("abc\n\nlast", "v j d", "last", (0, 0)),
            ("abc\n\nlast", "l l v j d", "ablast", (0, 2)),
            ("abc\n\nlast", "$ v j j d", "ab", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ v k w d", "abc\n\nlast", (1, 0)),
            ("abc\nxyz uvw\nlast", "j $ v k e d", "abc\nxy\nlast", (1, 1)),
            ("abc\nxyz uvw\nlast", "j $ v k b d", "\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "j $ v k 0 d", "\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "j $ v k $ d", "abc\nlast", (0, 2)),
            ("abc\nxyz uvw\nlast", "j $ v k ^ d", "\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "j $ d k x", "ast", (0, 0)),
            ("abc\nxyz uvw\nlast", "j $ y y k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ i Q esc k x", "ab\nxyz uvQw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ a Q esc k x", "ab\nxyz uvwQ\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ x k x", "ab\nxyz uv\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ r Q k x", "ab\nxyz uvQ\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ ~ k x", "ab\nxyz uvW\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ u k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ f w k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ g g x", "bc\nxyz uvw\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "j $ G k x", "abc\nyz uvw\nlast", (1, 0)),
            ("abc\nxyz uvw\nlast", "j $ / l enter k x", "abc\nyz uvw\nlast", (1, 0)),
            ("abc\nxyz uvw\nlast", "j $ ctrl+d k x", "abc\nyz uvw\nlast", (1, 0)),
            ("abc\nxyz uvw\nlast", "j $ % k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ J k x", "ab\nxyz uvw last", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ p k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ m a g g ` a k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ V k esc x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ v esc k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ v k esc j x", "abc\nxy uvw\nlast", (1, 2)),
            ("abc\nxyz uvw\nlast", "j $ g j x", "abc\nxyz uvw\nlas", (2, 2)),
            ("abc\nxyz uvw\nlast", "j $ ctrl+n x", "abc\nxyz uvw\nlas", (2, 2)),
            ("abc\nxyz uvw\nlast", "j $ - x", "bc\nxyz uvw\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "j $ + x", "abc\nxyz uvw\nast", (2, 0)),
            ("abc\nxyz uvw\nlast", "j $ enter k x", "abc\nyz uvw\nlast", (1, 0)),
            ("abc\nxyz uvw\nlast", "$ j l k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "j $ d d k x", "bc\nlast", (0, 0)),
            ("abc\nxyz uvw\nlast", "j $ d j x", "bc", (0, 0)),
            ("abc\nxyz uvw\nlast", "j $ y j k x", "ab\nxyz uvw\nlast", (0, 1)),
            ("abc\nxyz uvw\nlast", "g g $ j u", "abc\nxyz uvw\nlast", (1, 6)),
            ("abc def\nxyz uvw\nlast", "l v j y G p", "abc def\nxyz uvw\nlbc def\nxyast", (2, 1)),
            ("abc def\nxyz uvw\nlast", "l v j y G P", "abc def\nxyz uvw\nbc def\nxylast", (2, 0)),
            ("abc def\nxyz uvw\nlast", "l v j y G 2 p", "abc def\nxyz uvw\nlbc def\nxybc def\nxyast", (2, 1)),
            ("abc def\nxyz uvw\nlast", "l v j y G $ p", "abc def\nxyz uvw\nlastbc def\nxy", (2, 4)),
            ("abc def\nxyz uvw\nlast", "l v j y G v l p", "abc def\nxyz uvw\nbc def\nxyst", (2, 0)),
            ("abc def\nxyz uvw\nlast", "l v j d p", "azbc def\nxy uvw\nlast", (0, 2)),
            ("abc def\nxyz uvw\nlast", "l v j d P", "abc def\nxyz uvw\nlast", (0, 1)),
            ("abc def\nxyz uvw\nlast", "l v j y G p ` ]", "abc def\nxyz uvw\nlbc def\nxyast", (3, 1)),
            ("abc def\nxyz uvw\nlast", "l v j y G p ` [", "abc def\nxyz uvw\nlbc def\nxyast", (2, 1)),
            ("abc def\nxyz uvw\nlast", "G y w P u ` ]", "abc def\nxyz uvw\nlast", (2, 0)),
            ("abc def\nxyz uvw\nlast", "G y w P u ' ]", "abc def\nxyz uvw\nlast", (2, 0)),
            ("abc def\nxyz uvw\nlast", "G y y P u ` ]", "abc def\nxyz uvw\nlast", (2, 0)),
            ("abc def\nxyz uvw\nlast", "y y j p u ` ]", "abc def\nxyz uvw\nlast", (2, 0)),
            ("abc def\nxyz uvw\nlast", "y w j p u ` [", "abc def\nxyz uvw\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "y w j p u ctrl+r ` [", "abc def\nxabc yz uvw\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "l v j y G p u ` ]", "abc def\nxyz uvw\nlast", (2, 0)),
            ("abc def\nxyz uvw\nlast", "y w j x u ` ]", "abc def\nxyz uvw\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "y w j i Q esc u ` ]", "abc def\nxyz uvw\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "y w j ~ u ` ]", "abc def\nxyz uvw\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "y w j r Q u ` ]", "abc def\nxyz uvw\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "j v $ esc ` >", "abc def\nxyz uvw\nlast", (1, 6)),
            ("abc def\nxyz uvw\nlast", "j v $ esc ' >", "abc def\nxyz uvw\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "j v $ esc g v d", "abc def\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "j v $ o esc x", "abc def\nyz uvw\nlast", (1, 0)),
            ("abc def\nxyz uvw\nlast", "v $ d j .", "xyz uvw\n", (1, 0)),
            ("abc def\nxyz uvw\nlast", "v l d j $ .", "c def\nxyz uvlast", (1, 6)),
            ("abc def\nxyz uvw\nlast", "v $ r Q", "QQQQQQQ\nxyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "v $ u", "abc def\nxyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "v $ c Q esc", "Qxyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "v $ J", "abc def xyz uvw\nlast", (0, 7)),
            ("abc def\nxyz uvw\nlast", "v $ j J", "abc def xyz uvw\nlast", (0, 7)),
            ("abc def\nxyz uvw\nlast", "v $ >", "\tabc def\nxyz uvw\nlast", (0, 1)),
            ("abc def\nxyz uvw\nlast", "v $ x", "xyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "j $ v $ $ d", "abc def\nxyz uvlast", (1, 6)),
            ("abc def\nxyz uvw\nlast", "v $ h d", "\nxyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "V $ j d", "last", (0, 0)),
            ("abc def\nxyz uvw\nlast", "V $ v d", "xyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "$ V k v d", "abc de\nxyz uvw\nlast", (0, 5)),
            ("abc def\nxyz uvw\nlast", "v $ V v d", "xyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "v $ o o d", "xyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "v $ y $ p", "abc defabc def\n\nxyz uvw\nlast", (0, 7)),
            ("abc def\nxyz uvw\nlast", "$ i Q esc j x", "abc deQf\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ a Q esc j x", "abc defQ\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ A Q esc j x", "abc defQ\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ x j x", "abc de\nxyz uw\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ y y j x", "abc def\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ u j x", "abc def\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "j $ u k x", "abc de\nxyz uvw\nlast", (0, 5)),
            ("abc def\nxyz uvw\nlast", "$ 2 j x", "abc def\nxyz uvw\nlas", (2, 2)),
            ("abc def\nxyz uvw\nlast", "$ G x", "abc def\nxyz uvw\nast", (2, 0)),
            ("abc def\nxyz uvw\nlast", "$ j 0 k x", "bc def\nxyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "$ m a j x", "abc def\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ d j", "last", (0, 0)),
            ("abc def\nxyz uvw\nlast", "$ y j j x", "abc def\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ q a q j x", "abc def\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ / x enter k x", "bc def\nxyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "$ : 2 enter k x", "bc def\nxyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "$ down x", "abc def\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "$ end j x", "abc def\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "end j x", "abc def\nxyz uv\nlast", (1, 5)),
            ("abc def\nxyz uvw\nlast", "j $ v k end d", "abc def\nlast", (0, 6)),
            ("abc def\nxyz uvw\nlast", "v end d", "xyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "v right right right right right right right right d", "xyz uvw\nlast", (0, 0)),
            ("abc def\nxyz uvw\nlast", "v space space space space space space space space d", "yz uvw\nlast", (0, 0)),
            ("abc def\nxy\nlast one\nz", "$ d $ j x", "abc de\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "$ y $ j x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "y $ j j x", "abc def\nxy\nast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "2 $ j x", "abc def\nxy\nlast on\nz", (2, 6)),
            ("abc def\nxy\nlast one\nz", "v 2 $ d", "last one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "v $ j d", "last one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "v $ j j d", "z", (0, 0)),
            ("abc def\nxy\nlast one\nz", "V $ j j v d", "z", (0, 0)),
            ("abc def\nxy\nlast one\nz", "$ V j j esc j x", "abc def\nxy\nlast one\n", (3, 0)),
            ("abc def\nxy\nlast one\nz", "$ v j j esc k x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "$ v j j o d", "abc dez", (0, 6)),
            ("abc def\nxy\nlast one\nz", "$ v j j o esc x", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "v $ y j p", "abc def\nxabc def\ny\nlast one\nz", (1, 1)),
            ("abc def\nxy\nlast one\nz", "v $ y j P", "abc def\nabc def\nxy\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ y G p", "abc def\nxy\nlast one\nzxy\n", (3, 1)),
            ("abc def\nxy\nlast one\nz", "v $ d .", "last one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "v j $ d .", "", (0, 0)),
            ("abc def\nxy\nlast one\nz", "v l l l l l l l d", "xy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "v 9 l d", "xy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "9 l x", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "9 space x", "abc def\nxy\nast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "8 space x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j 4 backspace x", "abcdef\nxy\nlast one\nz", (0, 3)),
            ("abc def\nxy\nlast one\nz", "j backspace x", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "j v backspace d", "abc defy\nlast one\nz", (0, 7)),
            ("abc def\nxy\nlast one\nz", "j d backspace", "abc defxy\nlast one\nz", (0, 7)),
            ("abc def\nxy\nlast one\nz", "j l d backspace", "abc def\ny\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j l d 2 backspace", "abc defy\nlast one\nz", (0, 7)),
            ("abc def\nxy\nlast one\nz", "$ d space", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "$ d 2 space", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "$ y 2 space P", "abc deff\nxy\nlast one\nz", (0, 6)),
            ("abc def\nxy\nlast one\nz", "j d enter", "abc def\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "enter x", "abc def\ny\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "2 enter x", "abc def\nxy\nast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "G enter x", "abc def\nxy\nlast one\n", (3, 0)),
            ("abc def\nxy\nlast one\nz", "l l l ctrl+d x", "abc def\nxy\nlast one\n", (3, 0)),
            ("abc def\nxy\nlast one\nz", "G l ctrl+u x", "bc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "G l ctrl+u u", "abc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "l l d ctrl+d u", "abc def\nxy\nlast one\nz", (0, 2)),
            ("abc def\nxy\nlast one\nz", "G d g g u", "abc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "l l l j j l d g g u", "abc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "l l l j j l y g g x", "bc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "l l l j j l > g g u", "abc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "l l l j j l d G u", "abc def\nxy\nlast one\nz", (2, 4)),
            ("abc def\nxy\nlast one\nz", "l l l d j u", "abc def\nxy\nlast one\nz", (0, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l d k u", "abc def\nxy\nlast one\nz", (1, 1)),
            ("abc def\nxy\nlast one\nz", "j j l l l 2 d d u", "abc def\nxy\nlast one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l c c Q esc u", "abc def\nxy\nlast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l g U U u", "abc def\nxy\nlast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l g U j u", "abc def\nxy\nlast one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l < < u", "abc def\nxy\nlast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l y y u", "abc def\nxy\nlast one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l 2 y y x", "abc def\nxy\nlas one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l y k x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l d + u", "abc def\nxy\nlast one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l d - u", "abc def\nxy\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l d ' ' u", "abc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l m a g g d ' a u", "abc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l m a g g d ` a u", "abc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l d } u", "abc def\nxy\nlast one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l J u", "abc def\nxy\nlast one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l J u ctrl+r", "abc def\nxy\nlast one z", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l d d j u ctrl+r", "abc def\nxy\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "j j l l l x j u", "abc def\nxy\nlast one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j l l l x j u ctrl+r", "abc def\nxy\nlas one\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "$ x j j u", "abc def\nxy\nlast one\nz", (0, 6)),
            ("abc def\nxy\nlast one\nz", "j j $ i Q esc G u", "abc def\nxy\nlast one\nz", (2, 7)),
            ("abc def\nxy\nlast one\nz", "j j $ i Q esc g g u", "abc def\nxy\nlast one\nz", (2, 7)),
            ("abc def\nxy\nlast one\nz", "j j $ i Q esc g g u ctrl+r", "abc def\nxy\nlast onQe\nz", (2, 7)),
            ("abc def\nxy\nlast one\nz", "G $ k k k x", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "G $ k k k j x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "$ j h k x", "bc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "$ j l k x", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "$ j 0 j x", "abc def\nxy\nast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "$ j ^ j x", "abc def\nxy\nast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "$ j w k x", "abc def\ny\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "$ j f y k x", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "$ j % k x", "abc de\nxy\nlast one\nz", (0, 5)),
            ("abc def\nxy\nlast one\nz", "$ / o enter j x", "abc def\nxy\nlast one\n", (3, 0)),
            ("abc def\nxy\nlast one\nz", "$ * j x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "$ m a j ` a j x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "$ j j v k k d", "abc def\nz", (0, 6)),
            ("abc def\nxy\nlast one\nz", "$ j j V k k d", "z", (0, 0)),
            ("abc def\nxy\nlast one\nz", "v j j $ y P", "abc def\nxy\nlast one\nabc def\nxy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "$ j j v ~ k x", "abc def\nx\nlast onE\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j $ v k ~", "abc def\nxy\nLAST ONE\nz", (1, 1)),
            ("abc def\nxy\nlast one\nz", "j j $ v k u", "abc def\nxy\nlast one\nz", (1, 1)),
            ("abc def\nxy\nlast one\nz", "j j $ v k J", "abc def\nxy last one\nz", (1, 2)),
            ("abc def\nxy\nlast one\nz", "j j $ v k >", "abc def\n\txy\n\tlast one\nz", (1, 1)),
            ("abc def\nxy\nlast one\nz", "j j $ v k r Q", "abc def\nxy\nQQQQQQQQ\nz", (1, 1)),
            ("abc def\nxy\nlast one\nz", "j j $ v k c Q esc", "abc def\nxyQ\nz", (1, 2)),
            ("abc def\nxy\nlast one\nz", "j j $ v k s Q esc", "abc def\nxyQ\nz", (1, 2)),
            ("abc def\nxy\nlast one\nz", "j j $ v k X", "abc def\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j $ v k Y P", "abc def\nxy\nlast one\nxy\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j $ v k D", "abc def\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j $ v k C Q esc", "abc def\nQ\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j $ v k g v d", "abc def\nxy\nz", (1, 1)),
            ("abc def\nxy\nlast one\nz", "j j $ v k esc g v d", "abc def\nxy\nz", (1, 1)),
            ("abc def\nxy\nlast one\nz", "j j $ v k y ` > x", "abc def\nxy\nlast on\nz", (2, 6)),
            ("abc def\nxy\nlast one\nz", "j j $ v k y ` < x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j $ v k y ' > x", "abc def\nxy\nast one\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "y y j j $ v k p", "abc def\nxy\nabc def\n\nz", (2, 0)),
            ("abc def\nxy\nlast one\nz", "y w j j $ v k p", "abc def\nxyabc \nz", (1, 5)),
            ("abc def\nxy\nlast one\nz", "j j $ v k i w d", "abc def\n\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j j $ v i w d", "abc def\nxy\nlast \nz", (2, 4)),
            ("abc def\nxy\nlast one\nz", "j j $ v a w d", "abc def\nxy\nlast\nz", (2, 3)),
            ("abc def\nxy\nlast one\nz", "j j v $ i w d", "abc def\nxy\n", (2, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ h h d", "abc def\ny\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ b d", "abc def\ny\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ w d", "abc def\nast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ e d", "abc def\n one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ space d", "abc def\nast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ backspace d", "abc def\n\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ l d", "abc def\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ ctrl+n d", "abc def\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ down d", "abc def\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ G d", "abc def\n", (1, 0)),
            ("abc def\nxy\nlast one\nz", "j v $ enter d", "abc def\nast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "G v $ d", "abc def\nxy\nlast one\n", (3, 0)),
            ("abc def\nxy\nlast one\nz", "G v $ y P", "abc def\nxy\nlast one\nzz", (3, 0)),
            ("abc def\nxy\nlast one\nz", "v $ v", "abc def\nxy\nlast one\nz", (0, 6)),
            ("abc def\nxy\nlast one\nz", "v $ V esc", "abc def\nxy\nlast one\nz", (0, 6)),
            ("abc def\nxy\nlast one\nz", "v $ esc", "abc def\nxy\nlast one\nz", (0, 6)),
            ("abc def\nxy\nlast one\nz", "v l esc g v $ d", "xy\nlast one\nz", (0, 0)),
            ("abc def\nxy\nlast one\nz", "v $ esc j x", "abc def\nx\nlast one\nz", (1, 0)),
            ("abc def\nxy\nlast one\nz", "v $ esc j g v d", "xy\nlast one\nz", (0, 0)),
            ("abc def\n\nlast one\nz", "j v d", "abc def\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v j d", "abc def\nast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v k d", "last one\nz", (0, 0)),
            ("abc def\n\nlast one\nz", "j v $ d", "abc def\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v $ y P", "abc def\n\n\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "v j d", "last one\nz", (0, 0)),
            ("abc def\n\nlast one\nz", "l v j y P", "abc def\n\nbc def\n\nlast one\nz", (0, 1)),
            ("abc def\n\nlast one\nz", "j v l d", "abc def\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j l x", "abc def\n\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v r Q", "abc def\n\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v ~", "abc def\n\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v c Q esc", "abc def\nQlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v J", "abc def\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j y l P", "abc def\n\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v y P", "abc def\n\n\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "j v p", "abc def\nlast one\nz", (1, 0)),
            ("abc def\n\nlast one\nz", "y w j v p", "abc def\nabc last one\nz", (1, 3)),
            ("abc def ghi\n\nxy, z\nend", "l v l i w d", "adef ghi\n\nxy, z\nend", (0, 1)),
            ("abc def ghi\n\nxy, z\nend", "l v l i w i w d", "a ghi\n\nxy, z\nend", (0, 1)),
            ("abc def ghi\n\nxy, z\nend", "l v l a w d", "a ghi\n\nxy, z\nend", (0, 1)),
            ("abc def ghi\n\nxy, z\nend", "l v l a w a w d", "a\n\nxy, z\nend", (0, 0)),
            ("abc def ghi\n\nxy, z\nend", "w l v l i w d", "abc dghi\n\nxy, z\nend", (0, 5)),
            ("abc def ghi\n\nxy, z\nend", "w l l v h i w d", "abc  ghi\n\nxy, z\nend", (0, 4)),
            ("abc def ghi\n\nxy, z\nend", "w l l v h i w i w d", "abc ghi\n\nxy, z\nend", (0, 3)),
            ("abc def ghi\n\nxy, z\nend", "w l l v h a w d", "abc ghi\n\nxy, z\nend", (0, 3)),
            ("abc def ghi\n\nxy, z\nend", "$ v h i w d", "abc def \n\nxy, z\nend", (0, 7)),
            ("abc def ghi\n\nxy, z\nend", "$ v h a w d", "abc def\n\nxy, z\nend", (0, 6)),
            ("abc def ghi\n\nxy, z\nend", "w e v h i w i w d", "abc ghi\n\nxy, z\nend", (0, 3)),
            ("abc def ghi\n\nxy, z\nend", "w w l v l i w d", "abc def gy, z\nend", (0, 9)),
            ("abc def ghi\n\nxy, z\nend", "w w l v l a w d", "abc def g, z\nend", (0, 9)),
            ("abc def ghi\n\nxy, z\nend", "w w l v l a w a w d", "abc def gz\nend", (0, 9)),
            ("abc def ghi\n\nxy, z\nend", "j j v l i w d", "abc def ghi\n\n z\nend", (2, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j v l i W d", "abc def ghi\n\n z\nend", (2, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j v l a W d", "abc def ghi\n\nz\nend", (2, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j l v h i w d", "abc def ghi\n, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j $ v h i w d", "abc def ghi\n\nxy\nend", (2, 1)),
            ("abc def ghi\n\nxy, z\nend", "j j $ v h a w d", "abc def ghi\n\nxy\nend", (2, 1)),
            ("abc def ghi\n\nxy, z\nend", "j j $ v h i W d", "abc def ghi\n\n\nend", (2, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j $ v h h h i w i w d", "abc def ghi\n\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "G v h i w d", "abc def ghi\n\nxy, z\n", (3, 0)),
            ("abc def ghi\n\nxy, z\nend", "G $ v h i w d", "abc def ghi\n\nxy, z\n", (3, 0)),
            ("abc def ghi\n\nxy, z\nend", "h x", "bc def ghi\n\nxy, z\nend", (0, 0)),
            ("abc def ghi\n\nxy, z\nend", "d h", "abc def ghi\n\nxy, z\nend", (0, 0)),
            ("abc def ghi\n\nxy, z\nend", "$ d l", "abc def gh\n\nxy, z\nend", (0, 9)),
            ("abc def ghi\n\nxy, z\nend", "j c l Q esc", "abc def ghi\nQ\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j s Q esc", "abc def ghi\nQ\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j d l", "abc def ghi\n\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j d h", "abc def ghi\n\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j x", "abc def ghi\n\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j X", "abc def ghi\n\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "5 h x", "bc def ghi\n\nxy, z\nend", (0, 0)),
            ("abc def ghi\n\nxy, z\nend", "l l 5 h x", "bc def ghi\n\nxy, z\nend", (0, 0)),
            ("abc def ghi\n\nxy, z\nend", "l l 5 l x", "abc defghi\n\nxy, z\nend", (0, 7)),
            ("abc def ghi\n\nxy, z\nend", "l l 5 0 l x", "abc def gh\n\nxy, z\nend", (0, 9)),
            ("abc def ghi\n\nxy, z\nend", "G $ d space", "abc def ghi\n\nxy, z\nen", (3, 1)),
            ("abc def ghi\n\nxy, z\nend", "G $ space x", "abc def ghi\n\nxy, z\nen", (3, 1)),
            ("abc def ghi\n\nxy, z\nend", "backspace x", "bc def ghi\n\nxy, z\nend", (0, 0)),
            ("abc def ghi\n\nxy, z\nend", "d backspace", "abc def ghi\n\nxy, z\nend", (0, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j d backspace", "abc def ghi\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j c backspace Q esc", "abc def ghi\nQ\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j y backspace P", "abc def ghi\n\n\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j 3 backspace x", "abc def gi\n\nxy, z\nend", (0, 9)),
            ("abc def ghi\n\nxy, z\nend", "j j d 3 backspace", "abc def ghxy, z\nend", (0, 10)),
            ("abc def ghi\n\nxy, z\nend", "j j g U j", "abc def ghi\n\nXY, Z\nEND", (2, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j l g U k", "abc def ghi\n\nXY, Z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j l g U U", "abc def ghi\n\nXY, Z\nend", (2, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j l g ~ j", "abc def ghi\n\nXY, Z\nEND", (2, 1)),
            ("abc def ghi\n\nxy, z\nend", "j j l l l g u u u", "abc def ghi\n\nxy, z\nend", (2, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j g j x", "abc def ghi\n\nxy, z\nnd", (3, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j $ g k x", "abc def ghi\n\nxy, z\nend", (1, 0)),
            ("abc def ghi\n\nxy, z\nend", "j j $ g k g j x", "abc def ghi\n\nxy, \nend", (2, 3)),
            ("abc def ghi\n\nxy, z\nend", "G g j x", "abc def ghi\n\nxy, z\nnd", (3, 0)),
            ("abc def ghi\n\nxy, z\nend", "d g j", "\nxy, z\nend", (0, 0)),
            ("abc def ghi\n\nxy, z\nend", "w d g j", "abc \n\nxy, z\nend", (0, 3)),
            ("abc def ghi\n\nxy, z\nend", "j j $ v g k d", "abc def ghi\n\nend", (1, 0)),
        ]);
    }

    #[test]
    fn gj_and_gk_move_by_rows_on_the_screen() {
        let (mut v, mut d) = setup("aaaa bbbb cccc\nnext", (0, 1));
        v.wrap = 5; // the rows: "aaaa " "bbbb " "cccc"
        for (ks, cur) in [
            ("g j", (0, 6)),
            ("2 g j", (1, 1)),
            ("g k", (0, 11)),
            ("$ g k", (0, 9)),     // after `$`, the end of each row
            ("g g 0 g k", (0, 0)), // (it can't go on: it fails)
            ("d g j", (0, 0)),     // with an operator, up to where it goes
        ] {
            keys(&mut v, &mut d, ks);
            assert_eq!(d.cur, cur, "{ks}");
        }
        assert_eq!(d.text(), "bbbb cccc\nnext");
        v.wrap = 0; // (not known: no wrapping)
        keys(&mut v, &mut d, "l g j");
        assert_eq!(d.cur, (1, 1));
    }
}
