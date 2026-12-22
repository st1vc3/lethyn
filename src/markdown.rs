//! Markdown syntax highlighting for the editor: one line at a time, into styled spans.
//!
//! Block state that spans lines (fenced code, front matter, tables) comes from `Blocks`, so a
//! visible line can be highlighted without looking at the rest of the document.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;

use crate::editor::{Changed, Widths, text_width};
use crate::vault::{link_name, unquote};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlockState {
    Plain,
    Code,
    FrontMatter,
    /// a row of a table: a header, its `|---|` line, and the rows under them
    Table,
}

/// What a span of a line is, for styling.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Text,
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
    HeadingMark,
    Bullet,
    Task,
    TaskDone,
    Done,
    Quote,
    QuoteMark,
    Link,
    Unresolved,
    LinkMark,
    /// the `#` of a link to a heading: `[[Note#Heading]]`, `[[#Heading]]`
    LinkHash,
    Url,
    Bare,
    Bold,
    BoldItalic,
    Italic,
    MdMark,
    Strike,
    Mark,
    Tag,
    Code,
    CodeBlock,
    Fence,
    FrontMatter,
    Hr,
    /// a footnote reference, `[^1]`
    Footnote,
    /// the label that starts a footnote, `[^1]: `
    FootnoteDef,
    /// a table's pipes, the space around its cells, and its `|---|` line
    TableMark,
    TableHead,
}

/// start, end (byte offsets), kind
pub type Span = (usize, usize, Kind);

static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(#{1,6})(\s+)").unwrap());
/// A quote's markers: `>`, `>>` or `> >` (nested), and the space after them.
static QUOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*>(?:\s*>)*\s?)").unwrap());
static LIST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*)([-*+]|\d+[.)])(\s+)(\[([ xX])\](\s|$))?").unwrap());

/// The label that starts a footnote: `[^1]: `.
static FOOTNOTE_DEF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[\^([^\]\s]+)\]:[ \t]?").unwrap());

/// How a footnote's label shows: a number as superscript (¹²), anything else in brackets.
fn footnote_label(id: &str) -> String {
    const SUP: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    if id.bytes().all(|b| b.is_ascii_digit()) {
        id.bytes().map(|b| SUP[(b - b'0') as usize]).collect()
    } else {
        format!("[{id}]")
    }
}

/// The footnote under byte column `col`: its id, and whether this is where it is written out
/// (`[^1]: ...`) rather than a reference to it.
pub fn footnote_at(line: &str, col: usize) -> Option<(String, bool)> {
    if let Some(c) = FOOTNOTE_DEF.captures(line)
        && col <= c.get(0).unwrap().end()
    {
        return Some((c[1].to_string(), true));
    }
    let mut search = scan_start(line, col);
    while search <= line.len() {
        let Ok(Some(m)) = INLINE.captures_from_pos(line, search) else { break };
        let whole = m.get(0).unwrap();
        if whole.start() > col {
            break;
        }
        if col <= whole.end()
            && let Some(id) = m.name("fnid")
        {
            return Some((id.as_str().to_string(), false));
        }
        search = whole.end().max(whole.start() + 1);
    }
    None
}

/// Where footnote `id` is written out (`def`: its `[^id]: ` line), or first referred to.
pub fn find_footnote(lines: &[String], id: &str, def: bool) -> Option<(usize, usize)> {
    let reference = format!("[^{id}]");
    lines.iter().enumerate().find_map(|(i, line)| {
        let is_def = FOOTNOTE_DEF.captures(line).is_some_and(|c| &c[1] == id);
        match (def, is_def) {
            (true, true) => Some((i, FOOTNOTE_DEF.find(line).unwrap().end())),
            (false, false) => line.find(&reference).map(|c| (i, c)),
            _ => None,
        }
    })
}

static DELIMITER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$").unwrap());

/// A table's `|---|:--:|` line.
fn is_delimiter(line: &str) -> bool {
    line.contains('|') && DELIMITER.is_match(line)
}

/// The cells of a table row: each one's content, without the space around it. A pipe that is
/// escaped or in a code span is text; the pipes at the start and end are optional.
pub fn row_cells(line: &str) -> Vec<(usize, usize)> {
    let pipes = |code: bool| {
        let (b, mut out, mut i, mut open) = (line.as_bytes(), vec![], 0, 0);
        while i < b.len() {
            match b[i] {
                b'\\' => i += 1,
                b'`' if code => {
                    let run = b[i..].iter().take_while(|&&c| c == b'`').count();
                    open = if open == 0 {
                        run
                    } else if open == run {
                        0
                    } else {
                        open
                    };
                    i += run - 1;
                }
                b'|' if open == 0 => out.push(i),
                _ => {}
            }
            i += 1;
        }
        (out, open == 0)
    };
    // an unclosed backtick is text, as in CommonMark
    let pipes = match pipes(true) {
        (p, true) => p,
        _ => pipes(false).0,
    };
    let (lead, trail) = (line.trim_start().starts_with('|'), line.trim_end().ends_with('|'));
    let mut bounds = vec![];
    let mut prev = if lead { pipes[0] + 1 } else { 0 };
    for &p in &pipes[lead as usize..] {
        bounds.push((prev, p));
        prev = p + 1;
    }
    if !trail || pipes.len() <= lead as usize {
        bounds.push((prev, line.len()));
    }
    bounds
        .into_iter()
        .map(|(a, b)| {
            let cell = &line[a..b];
            let start = a + (cell.len() - cell.trim_start().len());
            (start, (a + cell.trim_end().len()).max(start))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A table's columns: their widths as rendered (in cells) and alignments.
#[derive(Debug, PartialEq, Eq)]
pub struct Table {
    pub widths: Vec<usize>,
    pub aligns: Vec<Align>,
}

/// A line of a table: the table, and which row it is (0: the header, 1: the `|---|` line).
#[derive(Clone, Debug)]
pub struct TableRow {
    pub table: Rc<Table>,
    pub row: usize,
}

/// The table of lines `rows` (a header, its `|---|` line, and the rows under them).
fn table(rows: &[String]) -> Rc<Table> {
    let delim = &rows[1];
    let aligns: Vec<Align> = row_cells(delim)
        .into_iter()
        .map(|(a, b)| match (delim[a..b].starts_with(':'), delim[a..b].ends_with(':')) {
            (true, true) => Align::Center,
            (false, true) => Align::Right,
            _ => Align::Left,
        })
        .collect();
    let mut widths = vec![1; aligns.len()];
    for line in rows.iter().enumerate().filter(|&(r, _)| r != 1).map(|(_, l)| l) {
        for (k, cell) in row_cells(line).into_iter().enumerate() {
            let w = text_width(
                &View::cell(line, cell, &inline(&line[..cell.1], cell.0, Kind::Text, &mut |_| true), false).text,
            );
            match widths.get_mut(k) {
                Some(have) => *have = (*have).max(w),
                None => widths.push(w.max(1)),
            }
        }
    }
    Rc::new(Table { widths, aligns })
}

/// Column widths that fit in `room` cells with the ` │ ` between them: the widest columns give
/// up cells first, down to a width they share (at least 1), so narrow columns stay whole.
pub fn fit_columns(widths: &[usize], room: usize) -> Vec<usize> {
    let avail = room.saturating_sub(3 * widths.len().saturating_sub(1));
    let used = |cap: usize| widths.iter().map(|&w| w.min(cap)).sum::<usize>();
    if used(usize::MAX) <= avail {
        return widths.to_vec();
    }
    // the widest cap that fits (binary search: a cell can be very long)
    let (mut lo, mut hi) = (1, widths.iter().copied().max().unwrap_or(1));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if used(mid) <= avail { lo = mid } else { hi = mid - 1 }
    }
    // cells the cap leaves over go to the capped columns, left to right
    let mut spare = avail.saturating_sub(used(lo));
    widths
        .iter()
        .map(|&w| {
            if w > lo && spare > 0 {
                spare -= 1;
                lo + 1
            } else {
                w.min(lo)
            }
        })
        .collect()
}

/// A horizontal rule: three or more of the same `-`, `*` or `_`, maybe spaced out.
fn is_rule(line: &str) -> bool {
    let t = line.trim();
    let Some(c) = t.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else { return false };
    t.chars().all(|ch| ch == c || ch.is_whitespace()) && t.chars().filter(|&ch| ch == c).count() >= 3
}
static INLINE: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(concat!(
        r"(?P<esc>\\[!-/:-@\[-`{-~])",
        r"|(?P<code>(?<!`)(?P<tick>`+)(?!`).+?(?<!`)(?P=tick)(?!`))",
        r"|(?P<wiki>!?\[\[(?P<target>[^\[\]|#^]*)(?P<rest>[^\[\]]*)\]\])",
        r"|(?P<footnote>\[\^(?P<fnid>[^\]\s]+)\])",
        r"|(?P<mdlink>!?\[(?P<mdtext>[^\]]*)\]\((?P<url>[^)\s]*)\))",
        r"|(?P<bare>https?://[^\s<>()\[\]]+)",
        r"|(?P<bolditalic>(?P<bim>\*\*\*|___)(?=\S).+?(?<=\S)(?P=bim))",
        r"|(?P<bold>(?P<bm>\*\*|__)(?=\S).+?(?<=\S)(?P=bm))",
        r"|(?P<italic>(?<![\w*])(?P<im>[*_])(?=[^\s*_]).+?(?<=[^\s*_])(?P=im)(?![\w*]))",
        r"|(?P<strike>~~(?=\S).+?(?<=\S)~~)",
        r"|(?P<mark>==(?=[^\s=]).+?(?<=[^\s=])==)", // not a run of = (a setext heading's underline)
        r#"|(?P<tag>(?<![\w&#/])#[^\s#.,;:!?"'()\[\]{}]*[A-Za-z_\-/][^\s#.,;:!?"'()\[\]{}]*)"#,
    ))
    .unwrap()
});

/// The fence that opens or closes a code block on `line`, if any.
fn fence(line: &str) -> Option<&'static str> {
    let t = line.trim_start();
    ["```", "~~~"].into_iter().find(|f| t.starts_with(f))
}

/// What a line's block state is before tables are found: the state, and the fence that closes
/// the code block it is in.
type Entering = (BlockState, &'static str);

/// The block state each line is in (and starts in, for fences) and the table it belongs to, kept
/// up to date edit by edit: an edit looks again at the lines from it on, only until their states
/// are the ones they had before it.
pub struct Blocks {
    /// the state each line, and the end, starts in (before tables)
    entering: Vec<Entering>,
    pub states: Vec<BlockState>,
    pub tables: Vec<Option<TableRow>>,
}

impl Blocks {
    pub fn new(lines: &[String]) -> Blocks {
        let mut b = Blocks { entering: vec![(BlockState::Plain, "")], states: vec![], tables: vec![] };
        b.update(lines, Changed { lo: 0, hi: lines.len(), delta: lines.len() as isize });
        b
    }

    /// Catch up with `lines` after `changed` (lines lo..hi replaced old lines lo..hi - delta).
    pub fn update(&mut self, lines: &[String], changed: Changed) {
        let Changed { mut lo, hi, delta } = changed;
        let (n, old_n) = (lines.len(), self.states.len());
        if old_n as isize + delta != n as isize || lo > hi || hi > n {
            *self = Blocks::new(lines);
            return;
        }
        // front matter needs a line after the first `---`
        if (n > 1) != (old_n > 1) {
            lo = 0;
        }
        let old = |i: usize| (i as isize - delta) as usize;
        // pass 1, code blocks and front matter: until a line past the edit starts in the state
        // it did before
        let (mut states, mut entering) = (vec![], vec![]);
        let (mut e, mut end) = (self.entering[lo], lo);
        while end < n && !(end >= hi && self.entering[old(end)] == e) {
            let state;
            (state, e) = block_step(end == 0 && n > 1, &lines[end], e);
            states.push(state);
            entering.push(e);
            end += 1;
        }
        let end_old = old(end);
        self.entering.splice(lo + 1..end_old + 1, entering);
        self.states.splice(lo..end_old, states);
        self.tables.splice(lo..end_old, std::iter::repeat_n(None, end - lo));
        // pass 2, tables: from the one the line before the edit is in (or that line, which may
        // head one now) until the scan comes to a line past pass 1 where it also came before
        let mut i = lo.checked_sub(1).map_or(0, |k| k - self.tables[k].as_ref().map_or(0, |t| t.row));
        let plain = |states: &[BlockState], j: usize| matches!(states[j], BlockState::Plain | BlockState::Table);
        while i < n && (i < end || self.tables[i].as_ref().is_some_and(|t| t.row > 0)) {
            if i + 1 < n
                && plain(&self.states, i)
                && plain(&self.states, i + 1)
                && lines[i].contains('|')
                && is_delimiter(&lines[i + 1])
                && row_cells(&lines[i]).len() == row_cells(&lines[i + 1]).len()
            {
                let mut j = i;
                while j < n
                    && plain(&self.states, j)
                    && (j < i + 2 || (lines[j].contains('|') && !lines[j].trim().is_empty()))
                {
                    j += 1;
                }
                let t = table(&lines[i..j]);
                for k in i..j {
                    self.states[k] = BlockState::Table;
                    self.tables[k] = Some(TableRow { table: t.clone(), row: k - i });
                }
                i = j;
            } else {
                if self.states[i] == BlockState::Table {
                    self.states[i] = BlockState::Plain;
                }
                self.tables[i] = None;
                i += 1;
            }
        }
    }
}

/// Line `line`'s block state (before tables) when it starts in `entering`, and the state the
/// next line starts in. `first` is the first line of a note of more than one.
fn block_step(first: bool, line: &str, (state, closing): Entering) -> (BlockState, Entering) {
    use BlockState::*;
    if first && line.trim() == "---" {
        return (FrontMatter, (FrontMatter, ""));
    }
    if state == FrontMatter {
        let end = matches!(line.trim(), "---" | "...");
        return (FrontMatter, if end { (Plain, "") } else { (FrontMatter, "") });
    }
    let f = fence(line);
    if state == Code {
        return (Code, if f == Some(closing) { (Plain, "") } else { (Code, closing) });
    }
    match f {
        Some(f) => (Code, (Code, f)),
        None => (Plain, (Plain, "")),
    }
}

/// The block state each line is in (and starts in, for fences).
#[cfg(test)]
pub fn line_states(lines: &[String]) -> Vec<BlockState> {
    Blocks::new(lines).states
}

/// Styled spans covering `line`. `resolved(target)` says whether a wikilink target exists.
pub fn highlight(line: &str, state: BlockState, resolved: &mut dyn FnMut(&str) -> bool) -> Vec<Span> {
    match state {
        BlockState::FrontMatter => return vec![(0, line.len(), Kind::FrontMatter)],
        BlockState::Code => {
            let kind = if fence(line).is_some() { Kind::Fence } else { Kind::CodeBlock };
            return vec![(0, line.len(), kind)];
        }
        BlockState::Table if is_delimiter(line) => return vec![(0, line.len(), Kind::TableMark)],
        BlockState::Table => {
            let mut spans = vec![];
            let mut pos = 0;
            for (a, b) in row_cells(line) {
                if a > pos {
                    spans.push((pos, a, Kind::TableMark));
                }
                spans.extend(inline(&line[..b], a, Kind::Text, resolved));
                pos = b.max(pos);
            }
            if pos < line.len() {
                spans.push((pos, line.len(), Kind::TableMark));
            }
            return spans;
        }
        BlockState::Plain => {}
    }
    match block_head(line) {
        Ok((mut spans, pos, base)) => {
            scan_inline(line, pos, base, resolved, &mut spans, None, None);
            spans
        }
        Err(spans) => spans,
    }
}

/// The start of a plain line: its spans (heading marks, a bullet, a task box...), where its
/// inline Markdown starts and how its text looks. Err: the spans of the whole line (a rule).
fn block_head(line: &str) -> Result<(Vec<Span>, usize, Kind), Vec<Span>> {
    if is_rule(line) {
        return Err(vec![(0, line.len(), Kind::Hr)]);
    }
    let mut spans = Vec::new();
    let (mut base, mut pos) = (Kind::Text, 0);
    if let Some(m) = FOOTNOTE_DEF.find(line) {
        spans.push((0, m.end(), Kind::FootnoteDef));
        pos = m.end();
    } else if let Some(m) = HEADING.captures(line) {
        base = [Kind::H1, Kind::H2, Kind::H3, Kind::H4, Kind::H5, Kind::H6][m[1].len() - 1];
        let end = m.get(0).unwrap().end();
        spans.push((0, end, Kind::HeadingMark));
        pos = end;
    } else if let Some(m) = QUOTE.captures(line) {
        let end = m.get(0).unwrap().end();
        spans.push((0, end, Kind::QuoteMark));
        (base, pos) = (Kind::Quote, end);
    }
    if base == Kind::Text
        && let Some(m) = LIST.captures(line)
    {
        let (marker, gap) = (m.get(2).unwrap(), m.get(3).unwrap());
        spans.extend([(0, marker.start(), Kind::Text), (marker.start(), gap.end(), Kind::Bullet)]);
        pos = gap.end();
        if let Some(task) = m.get(4) {
            let done = matches!(&m[5], "x" | "X");
            spans.push((task.start(), task.start() + 3, if done { Kind::TaskDone } else { Kind::Task }));
            spans.push((task.start() + 3, task.end(), Kind::Text));
            pos = task.end();
            if done {
                base = Kind::Done;
            }
        }
    }
    Ok((spans, pos, base))
}

fn inline(line: &str, pos: usize, base: Kind, resolved: &mut dyn FnMut(&str) -> bool) -> Vec<Span> {
    let mut spans = Vec::new();
    scan_inline(line, pos, base, resolved, &mut spans, None, None);
    spans
}

/// What scanning a line's inline Markdown found besides its spans, so that after an edit the
/// line is scanned again only around the edit (see `rescan`).
#[derive(Default)]
struct Scan {
    /// where the scan stood: where it started, and after each match (offset, spans so far)
    resumes: Vec<(usize, usize)>,
    /// the places where a match was tried and failed after reading far on, in order
    fragile: Vec<Fragile>,
}

/// A place where no inline Markdown matched after reading far on (an opening `**` with no
/// closing one, say). An edit before `reach` may make it match, or one that brings or takes one
/// of `markers` anywhere: it read on to the end of the line looking for a closing one. The markers
/// also cover what would make it stop reading sooner, so the record stays what scanning the line
/// again would find.
#[derive(Clone, Copy, Debug)]
struct Fragile {
    at: usize,
    reach: usize,
    markers: u8,
}

const BACKTICK: u8 = 1;
const STAR: u8 = 2;
const UNDERSCORE: u8 = 4;
const TILDE: u8 = 8;
const EQUALS: u8 = 16;
const CLOSE_BRACKET: u8 = 32;
const CLOSE_PAREN: u8 = 64;
const SPACE_OR_OPEN_BRACKET: u8 = 128;

/// The markers among `text`'s characters.
fn markers(text: &str) -> u8 {
    text.chars().fold(0, |m, ch| {
        m | match ch {
            '`' => BACKTICK,
            '*' => STAR,
            '_' => UNDERSCORE,
            '~' => TILDE,
            '=' => EQUALS,
            ']' => CLOSE_BRACKET,
            ')' => CLOSE_PAREN,
            c if c == '[' || c.is_whitespace() => SPACE_OR_OPEN_BRACKET,
            _ => 0,
        }
    })
}

/// How far on a failed match at `x` read, when that is far: unless one of the inline kinds that
/// reads on to its closing marker (or bracket) starts there, a failed match reads a few
/// characters at most (`https://`, `\`, an opening marker and the character after it).
fn far_reach(line: &str, x: usize) -> Option<Fragile> {
    let b = line.as_bytes();
    let at = |i: usize| b.get(i).copied().unwrap_or(0);
    let next = |i: usize| line.get(i..).and_then(|s| s.chars().next());
    let not_space = |i: usize| next(i).is_some_and(|c| !c.is_whitespace());
    let (mut reach, mut markers) = (x, 0);
    // it read up to `end` (exclusive), or from `from` on to the end of the line, finding none of
    // `eol` there
    let mut read_to = |end: Option<usize>, from: usize, eol: u8| match end {
        Some(e) => reach = reach.max(e),
        None => (reach, markers) = (reach.max(from), markers | eol),
    };
    match at(x) {
        b'`' if x == 0 || at(x - 1) != b'`' => read_to(None, x, BACKTICK),
        c @ (b'*' | b'_') => {
            // `***`, `**` and `*` open when a non-space follows (bold then sees the third `*`)
            let bold = at(x + 1) == c && not_space(x + 2);
            let before = line[..x].chars().next_back();
            let italic = !before.is_some_and(|ch| ch == '*' || is_word_char(ch))
                && next(x + 1).is_some_and(|ch| !ch.is_whitespace() && ch != '*' && ch != '_');
            if bold || italic {
                read_to(None, x, if c == b'*' { STAR } else { UNDERSCORE });
            }
        }
        b'~' if at(x + 1) == b'~' && not_space(x + 2) => read_to(None, x, TILDE),
        b'=' if at(x + 1) == b'=' && next(x + 2).is_some_and(|ch| !ch.is_whitespace() && ch != '=') => {
            read_to(None, x, EQUALS)
        }
        b'[' | b'!' => {
            let y = if at(x) == b'!' { x + 1 } else { x };
            if at(y) != b'[' {
                return None;
            }
            if at(y + 1) == b'[' {
                // [[target|rest]]: up to the first bracket after the opening ones
                let end = line[y + 2..].find(['[', ']']).map(|i| y + 2 + i + 2);
                read_to(end, y + 2, CLOSE_BRACKET | SPACE_OR_OPEN_BRACKET);
            } else if at(y + 1) == b'^' && x == y {
                // [^id]: up to the first ] or space
                let end = line[y + 2..].find(|c: char| c == ']' || c.is_whitespace()).map(|i| y + 2 + i + 1);
                read_to(end, y + 2, CLOSE_BRACKET | SPACE_OR_OPEN_BRACKET);
            }
            // [text](url): up to the first ], then the url up to the first ) or space
            match line[y + 1..].find(']').map(|i| y + 1 + i) {
                None => read_to(None, y + 1, CLOSE_BRACKET),
                Some(j) if at(j + 1) == b'(' => {
                    let end = line[j + 2..].find(|c: char| c == ')' || c.is_whitespace()).map(|i| j + 2 + i + 1);
                    read_to(end, j + 2, CLOSE_PAREN | SPACE_OR_OPEN_BRACKET);
                }
                Some(j) => read_to(Some(j + 2), 0, 0),
            }
        }
        b'#' => {
            // a tag reads its run of name characters, looking for a letter
            let end = line[x + 1..].find(|c: char| c.is_whitespace() || "#.,;:!?\"'()[]{}".contains(c));
            read_to(Some(end.map_or(usize::MAX, |i| x + 1 + i + 1)), 0, 0);
        }
        _ => {}
    }
    (markers != 0 || reach > x + 16).then_some(Fragile { at: x, reach, markers })
}

/// Characters `\w` matches in the inline pattern (not all of them: one it leaves out only makes
/// `far_reach` more careful).
fn is_word_char(ch: char) -> bool {
    ch.is_alphabetic() || ch.is_ascii_digit() || ch == '_'
}

/// Scan the inline Markdown of `line` from `pos` on (where a scan stands: the start, or the end
/// of a match) into `spans`. With `rec`, note what a later `rescan` needs. With `old` (the line's
/// scan before an edit, its spans, where its unchanged end starts and how far it moved), stop as
/// soon as the scan stands after the edit where it stood before it, and take the rest from there.
fn scan_inline(
    line: &str,
    mut pos: usize,
    base: Kind,
    resolved: &mut dyn FnMut(&str) -> bool,
    spans: &mut Vec<Span>,
    mut rec: Option<&mut Scan>,
    old: Option<(&Scan, &[Span], usize, isize)>,
) {
    let mut search = pos;
    let note_gap = |rec: &mut Option<&mut Scan>, a: usize, b: usize| {
        if let Some(r) = rec {
            let gap = &line.as_bytes()[a..b];
            for (i, c) in gap.iter().enumerate() {
                if matches!(c, b'`' | b'*' | b'_' | b'~' | b'=' | b'[' | b'!' | b'#')
                    && let Some(f) = far_reach(line, a + i)
                {
                    r.fragile.push(f);
                }
            }
        }
    };
    while search <= line.len() {
        let found = INLINE.captures_from_pos(line, search);
        crate::editor::read(
            found.as_ref().ok().and_then(Option::as_ref).map_or(line.len(), |m| m.get(0).unwrap().end()) - search,
        );
        let Ok(Some(m)) = found else { break };
        let whole = m.get(0).unwrap();
        let (s, e) = (whole.start(), whole.end());
        note_gap(&mut rec, pos, s);
        if s > pos {
            spans.push((pos, s, base));
        }
        if let Some(target) = m.name("target") {
            let opener = if line[s..].starts_with('!') { 3 } else { 2 };
            let t = link_name(target.as_str());
            let style = if t.is_empty() || resolved(t) { Kind::Link } else { Kind::Unresolved };
            spans.push((s, s + opener, Kind::LinkMark));
            let rest = m.name("rest").unwrap().as_str();
            let hash = s + opener + target.as_str().len();
            if let Some(bar) = rest.find('|') {
                let bar = hash + bar;
                spans.extend([(s + opener, bar + 1, Kind::LinkMark), (bar + 1, e - 2, style)]);
            } else if rest.starts_with('#') {
                spans.extend([(s + opener, hash, style), (hash, hash + 1, Kind::LinkHash), (hash + 1, e - 2, style)]);
            } else {
                spans.push((s + opener, e - 2, style));
            }
            spans.push((e - 2, e, Kind::LinkMark));
        } else if let Some(text) = m.name("mdtext") {
            let url = m.name("url").unwrap();
            spans.extend([
                (s, text.start(), Kind::LinkMark),
                (text.start(), text.end(), Kind::Link),
                (text.end(), url.start(), Kind::LinkMark),
                (url.start(), url.end(), Kind::Url),
                (url.end(), e, Kind::LinkMark),
            ]);
        } else if m.name("footnote").is_some() {
            spans.push((s, e, Kind::Footnote));
        } else if m.name("esc").is_some() {
            spans.extend([(s, s + 1, Kind::MdMark), (s + 1, e, base)]); // the character as itself
        } else if let Some((kind, n)) = [
            ("bolditalic", Kind::BoldItalic, 3),
            ("bold", Kind::Bold, 2),
            ("italic", Kind::Italic, 1),
            ("strike", Kind::Strike, 2),
            ("mark", Kind::Mark, 2),
        ]
        .into_iter()
        .find_map(|(name, kind, n)| m.name(name).map(|_| (kind, n)))
        {
            // `***` tried first and found no closing `***` before this `**` matched
            if let Some(r) = rec.as_deref_mut()
                && kind == Kind::Bold
                && line.as_bytes().get(s + 2) == line.as_bytes().get(s)
            {
                r.fragile.push(Fragile { at: s, reach: s, markers: markers(&line[s..s + 1]) });
            }
            // the inside is Markdown too: `**bold _italic_**`, `~~[[link]]~~`
            spans.push((s, s + n, Kind::MdMark));
            spans.extend(inline(&line[..e - n], s + n, nested(base, kind), resolved));
            spans.push((e - n, e, Kind::MdMark));
        } else {
            let kind = if m.name("code").is_some() {
                Kind::Code
            } else if m.name("bare").is_some() {
                Kind::Bare
            } else {
                Kind::Tag
            };
            spans.push((s, e, kind));
        }
        pos = e;
        search = if e > s { e } else { e + line[e..].chars().next().map_or(1, char::len_utf8) };
        let Some(r) = rec.as_deref_mut() else { continue };
        r.resumes.push((pos, spans.len()));
        // the scan only looks one character back: past the edit, it goes on as it did before
        if let Some((was, was_spans, same, delta)) = old
            && pos >= same + 4
            && let Ok(k) = was.resumes.binary_search_by_key(&((pos as isize - delta) as usize), |r| r.0)
        {
            let shift = |at: usize| (at as isize + delta) as usize;
            let (from, to) = (was.resumes[k].1, spans.len());
            spans.extend(was_spans[from..].iter().map(|&(a, b, kind)| (shift(a), shift(b), kind)));
            r.resumes.extend(was.resumes[k + 1..].iter().map(|&(at, n)| (shift(at), n - from + to)));
            let left = was.fragile.partition_point(|f| f.at < was.resumes[k].0);
            r.fragile.extend(was.fragile[left..].iter().map(|f| Fragile {
                at: shift(f.at),
                reach: if f.reach == usize::MAX { f.reach } else { shift(f.reach) },
                markers: f.markers,
            }));
            return;
        }
    }
    note_gap(&mut rec, pos, line.len());
    if pos < line.len() {
        spans.push((pos, line.len(), base));
    }
}

/// Plain lines this long (in bytes) or longer are highlighted through `HIGHLIGHTED`.
const LONG_LINE: usize = 2048;

/// A long plain line as last highlighted: its next version (after an edit) is scanned again only
/// around the edit, so typing in a line of a megabyte costs what typing in a short one does.
struct Highlighted {
    line: String,
    /// spans before the inline Markdown, where it starts and how its text looks (see `block_head`)
    head: (usize, usize, Kind),
    spans: Vec<Span>,
    scan: Scan,
    /// the wikilink targets in it, and whether each resolved when it was highlighted
    links: HashMap<String, bool>,
    /// its source view and its rendered view, once made
    views: [Option<Rc<View>>; 2],
    /// whether a scan from the start of the line stands where its inline Markdown starts too
    /// (no match runs across the heading marks or bullet), once known
    from_start: Option<bool>,
}

thread_local! {
    /// The long lines highlighted most recently, the latest first.
    static HIGHLIGHTED: RefCell<VecDeque<Highlighted>> = const { RefCell::new(VecDeque::new()) };
}

/// How many bytes of lines `HIGHLIGHTED` keeps at most (and always the latest one).
const HIGHLIGHTED_BYTES: usize = 8 << 20;

impl Highlighted {
    /// `line` highlighted from scratch; None for a rule.
    fn new(line: &str, resolved: &mut dyn FnMut(&str) -> bool) -> Option<Highlighted> {
        let (mut spans, pos, base) = block_head(line).ok()?;
        let head = (spans.len(), pos, base);
        let mut scan = Scan { resumes: vec![(pos, spans.len())], fragile: vec![] };
        let mut links = HashMap::new();
        let mut noting = |t: &str| *links.entry(t.to_string()).or_insert_with(|| resolved(t));
        scan_inline(line, pos, base, &mut noting, &mut spans, Some(&mut scan), None);
        Some(Highlighted { line: line.to_string(), head, spans, scan, links, views: [None, None], from_start: None })
    }

    /// `line`, a version of this one that shares its first `same.0` and last `same.1` bytes,
    /// highlighted: the scan starts again where it could have read the edit, and stops where it
    /// goes on as before.
    fn edited(&self, line: &str, (head, tail): (usize, usize), resolved: &mut dyn FnMut(&str) -> bool) -> Highlighted {
        let old = &self.line;
        let (same, delta) = (line.len() - tail, line.len() as isize - old.len() as isize);
        // a failed match reads a few characters on, or far: then the edit may have to bring a
        // closing marker that it did not find
        let near = |s: &str, i: usize| floor_char(s, i.min(s.len()));
        let window = markers(&old[near(old, head.saturating_sub(16))..near(old, old.len() - tail + 16)])
            | markers(&line[near(line, head.saturating_sub(16))..near(line, same + 16)]);
        let mut from = line[..head].char_indices().rev().nth(15).map_or(0, |(i, _)| i);
        let affected = |f: &&Fragile| head < f.reach || f.markers & window != 0;
        if let Some(f) = self.scan.fragile.iter().take_while(|f| f.at < from).find(affected) {
            from = f.at;
        }
        let k = self.scan.resumes.partition_point(|r| r.0 <= from).max(1) - 1;
        let (at, n) = self.scan.resumes[k];
        let mut spans = self.spans[..n].to_vec();
        let fragile = self.scan.fragile[..self.scan.fragile.partition_point(|f| f.at < at)].to_vec();
        let mut scan = Scan { resumes: self.scan.resumes[..=k].to_vec(), fragile };
        let mut links = self.links.clone();
        let mut noting = |t: &str| *links.entry(t.to_string()).or_insert_with(|| resolved(t));
        let base = self.head.2;
        scan_inline(
            line,
            at,
            base,
            &mut noting,
            &mut spans,
            Some(&mut scan),
            Some((&self.scan, &self.spans, same, delta)),
        );
        Highlighted {
            line: line.to_string(),
            head: self.head,
            spans,
            scan,
            links,
            views: [None, None],
            from_start: None,
        }
    }

    /// Whether every link in it still resolves as it did.
    fn current(&self, resolved: &mut dyn FnMut(&str) -> bool) -> bool {
        self.links.iter().all(|(t, &was)| resolved(t) == was)
    }
}

/// The largest character boundary of `s` at or before `i`.
fn floor_char(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Line `line` as it is shown: its source (`rendered` false), or rendered; `cells` (when given)
/// is how much of a rendered line is needed, in cells, the rest is left out. A long plain line is
/// kept and only what an edit changed is done again.
pub fn line_view(
    line: &str,
    state: BlockState,
    rendered: bool,
    table: Option<&TableRow>,
    room: usize,
    cells: Option<usize>,
    resolved: &mut dyn FnMut(&str) -> bool,
) -> Rc<View> {
    let make = |spans: &[Span]| match (rendered, cells) {
        (false, _) => View::source(line, spans),
        (true, Some(cells)) if table.is_none() => View::rendered_until(line, state, spans, cells),
        _ => View::rendered(line, state, spans, table, room),
    };
    if state != BlockState::Plain || line.len() < LONG_LINE {
        return Rc::new(make(&highlight(line, state, resolved)));
    }
    HIGHLIGHTED.with_borrow_mut(|cache| {
        let Some(h) = highlighted(cache, line, Some(resolved)) else {
            return Rc::new(make(&highlight(line, state, resolved)));
        };
        if cells.is_some() && rendered {
            return Rc::new(make(&h.spans));
        }
        let spans = &h.spans;
        h.views[rendered as usize].get_or_insert_with(|| Rc::new(make(spans))).clone()
    })
}

/// The kept highlighting of long plain line `line`, made now if there is none: from the kept
/// line it is an edit of, if any. With no `resolved`, links resolve as they did in that line
/// (where the matches are does not depend on it). None for a rule.
fn highlighted<'a>(
    cache: &'a mut VecDeque<Highlighted>,
    line: &str,
    mut resolved: Option<&mut dyn FnMut(&str) -> bool>,
) -> Option<&'a mut Highlighted> {
    let mut current = |h: &Highlighted| resolved.as_deref_mut().is_none_or(|r| h.current(r));
    if let Some(i) = cache.iter().position(|h| h.line == line && current(h)) {
        return cache.get_mut(i);
    }
    let (head_spans, pos, base) = block_head(line).ok()?;
    let head = (head_spans.len(), pos, base);
    let alike = (cache.iter().enumerate())
        .filter(|(_, h)| h.head == head && h.spans[..h.head.0] == head_spans[..] && current(h))
        .map(|(i, h)| (i, crate::editor::common_ends(&h.line, line)))
        .filter(|&(_, (start, end))| start + end >= line.len() / 2)
        .max_by_key(|&(_, (start, end))| start + end);
    let new = match (alike, resolved) {
        (Some((i, same)), Some(r)) => cache[i].edited(line, same, r),
        (Some((i, same)), None) => {
            let links = cache[i].links.clone();
            cache[i].edited(line, same, &mut |t| links.get(t).copied().unwrap_or(true))
        }
        (None, Some(r)) => Highlighted::new(line, r)?,
        (None, None) => Highlighted::new(line, &mut |_| true)?,
    };
    cache.push_front(new);
    let mut bytes = 0;
    let keep = cache.iter().take_while(|h| {
        bytes += h.line.len();
        bytes <= HIGHLIGHTED_BYTES
    });
    let keep = keep.count().max(1);
    cache.truncate(keep);
    cache.front_mut()
}

/// Where scanning `line` for the inline Markdown that holds byte column `col` can start: the
/// start, or for a long line, the end of a match before `col`.
fn scan_start(line: &str, col: usize) -> usize {
    if line.len() < LONG_LINE {
        return 0;
    }
    HIGHLIGHTED.with_borrow_mut(|cache| {
        // which links resolve makes no difference to where matches end
        let Some(h) = highlighted(cache, line, None) else { return 0 };
        let pos = h.head.1;
        let agrees = *h.from_start.get_or_insert_with(|| {
            let mut search = 0;
            while let Ok(Some(m)) = INLINE.find_from_pos(line, search)
                && m.start() < pos
            {
                search = m.end();
            }
            search <= pos
        });
        let k = h.scan.resumes.partition_point(|r| r.0 < col);
        if agrees && k > 0 { h.scan.resumes[k - 1].0 } else { 0 }
    })
}

/// The style of emphasis `kind` inside text styled `outer`: bold in italic (or the other way
/// round) is both; inside a strikethrough or a highlight, that look stays.
fn nested(outer: Kind, kind: Kind) -> Kind {
    use Kind::*;
    match (outer, kind) {
        (Strike | Mark, Bold | Italic | BoldItalic) => outer,
        (Bold, Italic) | (Italic, Bold) | (BoldItalic, Bold | Italic) | (Bold | Italic, BoldItalic) => BoldItalic,
        _ => kind,
    }
}

/// The longest start of `text` (a byte offset) that fits in `width` cells, never splitting a
/// character cluster.
pub fn fit_width(text: &str, width: usize) -> usize {
    let (mut widths, mut col, mut cluster) = (Widths::default(), 0, 0);
    for (i, ch) in text.char_indices() {
        let (w, joins) = widths.next(ch);
        if !joins {
            cluster = i;
        }
        if col + w > width {
            return cluster;
        }
        col += w;
    }
    text.len()
}

/// The link target under byte column `col` (inclusive of the brackets), if any.
pub fn link_at(line: &str, col: usize) -> Option<String> {
    let mut search = scan_start(line, col);
    while search <= line.len() {
        let Ok(Some(m)) = INLINE.captures_from_pos(line, search) else { break };
        let whole = m.get(0).unwrap();
        if whole.start() > col {
            break;
        }
        if whole.start() <= col && col <= whole.end() {
            if let Some(t) = m.name("target")
                && !link_name(t.as_str()).is_empty()
            {
                return Some(link_name(t.as_str()).to_string());
            }
            if let Some(url) = m.name("url")
                && url.as_str().ends_with(".md")
                && !url.as_str().contains("://")
            {
                let path = unquote(url.as_str());
                return Some(path[..path.len() - 3].to_string());
            }
        }
        search = whole.end().max(whole.start() + 1);
    }
    None
}

/// The note (empty: this one) and heading of a `[[Note#Heading]]` or `[[#Heading]]` link under
/// byte column `col`.
pub fn heading_link_at(line: &str, col: usize) -> Option<(String, String)> {
    let mut search = scan_start(line, col);
    while search <= line.len() {
        let Ok(Some(m)) = INLINE.captures_from_pos(line, search) else { break };
        let whole = m.get(0).unwrap();
        if whole.start() > col {
            break;
        }
        if col <= whole.end()
            && let (Some(target), Some(rest)) = (m.name("target"), m.name("rest"))
        {
            let rest = rest.as_str().split('|').next().unwrap_or("");
            let heading = rest.strip_prefix('#').map(str::trim).filter(|h| !h.is_empty())?;
            return Some((link_name(target.as_str()).to_string(), heading.to_string()));
        }
        search = whole.end().max(whole.start() + 1);
    }
    None
}

/// The text of a heading line (`## Text` -> `Text`), if it is one.
pub fn heading_text(line: &str) -> Option<&str> {
    HEADING.find(line).map(|m| line[m.end()..].trim())
}

/// A run of a line as it is shown: the source range `src` stands for `View::text[at..]` up to
/// the next piece. A verbatim piece shows its source as it is; others replace or hide it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub at: usize,
    pub src: (usize, usize),
    pub kind: Kind,
    pub verbatim: bool,
}

/// A line as the editor shows it: its source, or with live preview its Markdown rendered, like
/// Obsidian: markers hidden (`**`, `[[ ]]`, `# `, a link's url) and some drawn as what they mean
/// (bullets, task boxes, quote bars). Offsets map both ways, so the cursor, selection and mouse
/// still work in the source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub text: String,
    pub pieces: Vec<Piece>,
}

impl View {
    /// The source as it is, styled by `spans`.
    pub fn source(line: &str, spans: &[Span]) -> View {
        let mut v = View::default();
        for &(s, e, kind) in spans.iter().filter(|(s, e, _)| s < e) {
            v.show(line, (s, e), kind);
        }
        v
    }

    /// Live preview of a line that the cursor is not on. A table's line needs its `table`, and
    /// the `room` it has (in cells) to fit in.
    pub fn rendered(line: &str, state: BlockState, spans: &[Span], table: Option<&TableRow>, room: usize) -> View {
        if let (BlockState::Table, Some(t)) = (state, table) {
            return View::table_row(line, spans, t, room);
        }
        let mut v = View::default();
        v.render(line, state, spans, usize::MAX);
        v
    }

    /// The start of a line's live preview, up to where it takes `cells` cells or more (all of it
    /// when it is shorter): enough for its first rows, without rendering a long line whole.
    pub fn rendered_until(line: &str, state: BlockState, spans: &[Span], cells: usize) -> View {
        let mut v = View::default();
        v.render(line, state, spans, cells);
        v
    }

    /// A table row drawn in its columns: cells padded to their width and alignment, split by
    /// `│`; the `|---|` line as a rule. A table wider than `room` keeps its grid: its widest
    /// columns get narrower and the cells that no longer fit end in "…".
    fn table_row(line: &str, spans: &[Span], t: &TableRow, room: usize) -> View {
        let mut v = View::default();
        let (widths, aligns) = (&fit_columns(&t.table.widths, room), &t.table.aligns);
        if t.row == 1 {
            let rule: Vec<String> = widths.iter().map(|&w| "─".repeat(w)).collect();
            v.replace((0, line.len()), Kind::TableMark, &rule.join("─┼─"));
            return v;
        }
        let cells = row_cells(line);
        let (mut pos, mut gap) = (0, String::new());
        for (k, &(a, b)) in cells.iter().enumerate() {
            let mut cell = View::cell(line, (a, b), spans, t.row == 0);
            let w = widths.get(k).copied().unwrap_or(0);
            if text_width(&cell.text) > w {
                cell.truncate(w, b);
            }
            let pad = w.saturating_sub(text_width(&cell.text));
            let (left, right) = match aligns.get(k).copied().unwrap_or(Align::Left) {
                Align::Left => (0, pad),
                Align::Right => (pad, 0),
                Align::Center => (pad / 2, pad - pad / 2),
            };
            let sep = if k == 0 { "" } else { " │ " };
            v.replace((pos, a), Kind::TableMark, &format!("{gap}{sep}{}", " ".repeat(left)));
            v.append(cell);
            (pos, gap) = (b.max(pos), " ".repeat(right));
        }
        // the cells a short row leaves out, empty
        for &w in widths.iter().skip(cells.len()) {
            gap = format!("{gap} │ {}", " ".repeat(w));
        }
        v.replace((pos, line.len()), Kind::TableMark, &gap);
        v
    }

    /// One table cell, rendered (in bold for the header).
    fn cell(line: &str, (a, b): (usize, usize), spans: &[Span], header: bool) -> View {
        let inside: Vec<Span> = spans
            .iter()
            .filter(|&&(s, e, _)| s < b && e > a)
            .map(|&(s, e, k)| (s.max(a), e.min(b), if header && k == Kind::Text { Kind::TableHead } else { k }))
            .collect();
        let mut v = View::default();
        v.render(line, BlockState::Plain, &inside, usize::MAX);
        v
    }

    /// Cut to `width` cells: what no longer fits, up to source offset `end`, shows as "…".
    fn truncate(&mut self, width: usize, end: usize) {
        let cut = fit_width(&self.text, width.saturating_sub(1));
        let Some(i) = (0..self.pieces.len()).find(|&i| self.pieces[i].at <= cut && cut < self.end(i)) else { return };
        let p = self.pieces[i];
        let (keep, src) = if p.verbatim && cut > p.at { (i + 1, p.src.0 + cut - p.at) } else { (i, p.src.0) };
        self.pieces.truncate(keep);
        if let Some(last) = self.pieces.last_mut().filter(|_| keep > i) {
            last.src.1 = src;
        }
        self.text.truncate(cut);
        self.replace((src, end), p.kind, "…");
    }

    /// `other` (pieces of the same line) after these.
    fn append(&mut self, other: View) {
        let at = self.text.len();
        self.pieces.extend(other.pieces.into_iter().map(|p| Piece { at: p.at + at, ..p }));
        self.text.push_str(&other.text);
    }

    /// Markdown rendered: markers hidden, some drawn as what they mean. Stops once the text is
    /// `cells` cells wide.
    fn render(&mut self, line: &str, state: BlockState, spans: &[Span], cells: usize) {
        // a task box comes right after the bullet, among the first spans
        let task = spans.iter().take(4).any(|&(_, _, k)| matches!(k, Kind::Task | Kind::TaskDone));
        let v = self;
        let (mut widths, mut width, mut measured) = (Widths::default(), 0, 0);
        for &(s, e, kind) in spans.iter().filter(|(s, e, _)| s < e) {
            if cells != usize::MAX {
                width += v.text[measured..].chars().map(|ch| widths.next(ch).0).sum::<usize>();
                measured = v.text.len();
                if width >= cells {
                    break;
                }
            }
            let text = &line[s..e];
            match kind {
                Kind::HeadingMark | Kind::MdMark | Kind::LinkMark | Kind::Url => v.replace((s, e), kind, ""),
                Kind::Bullet if task => v.replace((s, e), kind, ""),
                Kind::Bullet if matches!(text.as_bytes()[0], b'-' | b'*' | b'+') => {
                    v.replace((s, s + 1), kind, "•");
                    v.show(line, (s + 1, e), kind);
                }
                Kind::Task => v.replace((s, e), kind, "☐"),
                Kind::TaskDone => v.replace((s, e), kind, "☑"),
                Kind::QuoteMark => v.replace((s, e), kind, &text.replace('>', "│")),
                Kind::Code => v.inner(line, (s, e), text.bytes().take_while(|&b| b == b'`').count(), kind),
                // [[#Heading]] shows the heading, [[Note#Heading]] as "Note > Heading", like Obsidian
                Kind::LinkHash => v.replace((s, e), kind, if line[..s].ends_with("[[") { "" } else { " > " }),
                Kind::Fence if state == BlockState::Code => {
                    let fence = fence(text).map_or(0, |f| text.len() - text.trim_start().len() + f.len());
                    v.replace((s, s + fence), kind, "");
                    v.show(line, (s + fence, e), kind);
                }
                Kind::Hr => v.replace((s, e), kind, "─"),
                Kind::Footnote => v.replace((s, e), kind, &footnote_label(&text[2..text.len() - 1])),
                Kind::FootnoteDef => {
                    let id = &text[2..text.find(']').unwrap()];
                    v.replace((s, e), kind, &format!("{} ", footnote_label(id)));
                }
                _ => v.show(line, (s, e), kind),
            }
        }
    }

    fn show(&mut self, line: &str, src: (usize, usize), kind: Kind) {
        if src.0 < src.1 {
            self.pieces.push(Piece { at: self.text.len(), src, kind, verbatim: true });
            self.text.push_str(&line[src.0..src.1]);
        }
    }

    fn replace(&mut self, src: (usize, usize), kind: Kind, text: &str) {
        self.pieces.push(Piece { at: self.text.len(), src, kind, verbatim: false });
        self.text.push_str(text);
    }

    /// `src` without its `n`-byte markers on both sides.
    fn inner(&mut self, line: &str, (s, e): (usize, usize), n: usize, kind: Kind) {
        self.replace((s, s + n), Kind::MdMark, "");
        self.show(line, (s + n, e - n), kind);
        self.replace((e - n, e), Kind::MdMark, "");
    }

    /// The end of piece `i` in the text.
    fn end(&self, i: usize) -> usize {
        self.pieces.get(i + 1).map_or(self.text.len(), |p| p.at)
    }

    /// The first piece that ends after text offset `at` (pieces.len() when none does). Pieces are
    /// in order, so this is a binary search: a long line has thousands.
    fn piece_after(&self, at: usize) -> usize {
        let i = self.pieces.get(1..).map_or(0, |rest| rest.partition_point(|p| p.at <= at));
        if i + 1 == self.pieces.len() && at >= self.text.len() { self.pieces.len() } else { i }
    }

    /// The pieces shown in text offsets [a, b), each with the part of it in there.
    pub fn pieces_in(&self, a: usize, b: usize) -> impl Iterator<Item = (usize, usize, &Piece)> {
        (self.piece_after(a)..self.pieces.len())
            .map(move |i| (self.pieces[i].at.max(a), self.end(i).min(b), &self.pieces[i]))
            .take_while(move |&(lo, _, _)| lo < b)
            .filter(|&(lo, hi, _)| lo < hi)
    }

    /// The source offset shown at text offset `at`: inside a replaced piece, its start.
    pub fn to_source(&self, at: usize, line_len: usize) -> usize {
        match self.pieces.get(self.piece_after(at)) {
            Some(p) if p.verbatim => p.src.0 + (at - p.at),
            Some(p) => p.src.0,
            None => line_len,
        }
    }

    /// Where source offset `src` shows in the text: inside a hidden or replaced piece, at its start.
    pub fn to_text(&self, src: usize) -> usize {
        match self.pieces.get(self.pieces.partition_point(|p| p.src.1 <= src)) {
            Some(p) if p.verbatim && src >= p.src.0 => p.at + (src - p.src.0),
            Some(p) => p.at,
            None => self.text.len(),
        }
    }

    /// The piece shown at text offset `at`, if any.
    pub fn piece_at(&self, at: usize) -> Option<&Piece> {
        self.pieces.get(self.piece_after(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Random notes of fences, front matter and tables, edited (and undone) at random: block
    /// states caught up edit by edit are the ones found from scratch.
    #[test]
    fn blocks_caught_up_after_edits_are_found_from_scratch() {
        use crate::editor::{Document, EditKind};
        const LINES: &[&str] = &[
            "text",
            "```",
            "~~~",
            "  ```rust",
            "---",
            "...",
            "a | b",
            "--|--",
            "|-|",
            "c | d | e",
            "",
            "x|y",
            "| 1 |",
        ];
        let mut rng = crate::pyrandom::PyRandom::new(5);
        for _ in 0..200 {
            let n = rng.randint(0, 12);
            let text: Vec<&str> = (0..n).map(|_| *rng.choice(LINES)).collect();
            let mut doc = Document::new(&text.join("\n"));
            let (mut blocks, mut splices) = (Blocks::new(&doc.lines), doc.splices);
            for _ in 0..30 {
                match rng.randbelow(10) {
                    0 => _ = doc.undo(),
                    1 => _ = doc.redo(),
                    _ => {
                        let r = rng.randbelow(doc.lines.len());
                        let r2 = (r + rng.randint(0, 2)).min(doc.lines.len() - 1);
                        let k = rng.randint(0, 3);
                        let new: Vec<&str> = (0..k).map(|_| *rng.choice(LINES)).collect();
                        let end = (r2, doc.lines[r2].len());
                        doc.replace(
                            (r, 0),
                            if rng.randbelow(2) == 0 { (r, 0) } else { end },
                            &new.join("\n"),
                            EditKind::Other,
                        );
                    }
                }
                // a few edits at a time, as between two frames
                if rng.randbelow(3) == 0 {
                    continue;
                }
                blocks.update(&doc.lines, doc.changed_since(splices).unwrap());
                splices = doc.splices;
                let fresh = Blocks::new(&doc.lines);
                assert_eq!(blocks.states, fresh.states, "{:?}", doc.lines);
                assert_eq!(blocks.entering, fresh.entering, "{:?}", doc.lines);
                let rows = |b: &Blocks| {
                    b.tables.iter().map(|t| t.as_ref().map(|t| (t.row, t.table.clone()))).collect::<Vec<_>>()
                };
                assert_eq!(rows(&blocks), rows(&fresh), "{:?}", doc.lines);
            }
        }
    }

    /// Random lines of Markdown punctuation, edited at random: the highlighting of each edit,
    /// scanned again only around it, is what scanning the whole line finds.
    #[test]
    fn an_edited_line_highlights_as_if_scanned_whole() {
        const BITS: &[&str] = &[
            "a",
            "b",
            " ",
            "  ",
            "*",
            "**",
            "***",
            "_",
            "__",
            "`",
            "``",
            "~~",
            "==",
            "[",
            "]",
            "[[",
            "]]",
            "](",
            "(",
            ")",
            "!",
            "#",
            "#tag",
            "[^1]",
            "\\",
            "https://x.y",
            "|",
            "^",
            "日",
            "e\u{301}",
            "x_y",
            "2**3",
            "- ",
            "> ",
            "lorem ipsum dolor sit amet ",
            "consectetur adipiscing elit, sed do eiusmod tempor ",
        ];
        let mut rng = crate::pyrandom::PyRandom::new(7);
        let bits = |rng: &mut crate::pyrandom::PyRandom, most: usize| -> String {
            let n = rng.randint(0, most);
            (0..n).map(|_| *rng.choice(BITS)).collect()
        };
        let resolved = &mut |t: &str| t.len().is_multiple_of(2);
        for _ in 0..300 {
            let mut line = bits(&mut rng, 80);
            let Some(mut h) = Highlighted::new(&line, resolved) else { continue };
            for _ in 0..20 {
                let chars: Vec<usize> = line.char_indices().map(|(i, _)| i).chain([line.len()]).collect();
                let k = rng.randbelow(chars.len());
                let far = if rng.random() < 0.7 { 2 } else { chars.len() };
                let (i, j) = (chars[k], chars[(k + rng.randint(0, far)).min(chars.len() - 1)]);
                let new = format!("{}{}{}", &line[..i], bits(&mut rng, 3), &line[j..]);
                let fresh = Highlighted::new(&new, resolved);
                let ends = crate::editor::common_ends(&line, &new);
                let same_head =
                    fresh.as_ref().is_some_and(|f| f.head == h.head && f.spans[..f.head.0] == h.spans[..h.head.0]);
                line = new;
                let Some(fresh) = fresh else { break };
                if !same_head {
                    h = fresh;
                    continue;
                }
                let edited = h.edited(&line, ends, resolved);
                assert_eq!(edited.spans, fresh.spans, "{line:?}");
                assert_eq!(edited.scan.resumes, fresh.scan.resumes, "{line:?}");
                let at = |s: &Scan| s.fragile.iter().map(|f| (f.at, f.reach, f.markers)).collect::<Vec<_>>();
                assert_eq!(at(&edited.scan), at(&fresh.scan), "{line:?}");
                h = edited;
            }
        }
    }

    fn styles(line: &str, resolved: bool) -> Vec<(&str, Kind)> {
        highlight(line, BlockState::Plain, &mut |_| resolved)
            .into_iter()
            .filter(|(a, b, _)| a < b)
            .map(|(a, b, k)| (&line[a..b], k))
            .collect()
    }

    #[test]
    fn spans_cover_the_whole_line_in_order() {
        let line = "## Title with [[Link]] and **bold** `code` #tag";
        let spans = highlight(line, BlockState::Plain, &mut |_| true);
        assert_eq!(spans.iter().map(|&(a, b, _)| &line[a..b]).collect::<String>(), line);
    }

    #[test]
    fn spans_cover_every_kind_of_line() {
        for line in ["  - nested", "- [ ] task", "\t- [x] done", "1. one", "> quote", "# h", "---", "plain"] {
            let spans = highlight(line, BlockState::Plain, &mut |_| true);
            let mut at = 0;
            for &(a, b, _) in &spans {
                assert_eq!(a, at, "{line:?}: {spans:?}");
                at = b;
            }
            assert_eq!(at, line.len(), "{line:?}: {spans:?}");
        }
    }

    #[test]
    fn link_styles_follow_resolution() {
        assert!(styles("[[Gone]]", false).contains(&("Gone", Kind::Unresolved)));
        assert!(styles("[[Here]]", true).contains(&("Here", Kind::Link)));
        assert!(styles("[[target|shown]]", true).contains(&("shown", Kind::Link)));
    }

    #[test]
    fn inline_styles() {
        let s = styles("**b** _i_ ~~s~~ ==m== #tag https://x.y [t](u.md) `c`", true);
        for expected in [
            ("b", Kind::Bold),
            ("i", Kind::Italic),
            ("s", Kind::Strike),
            ("m", Kind::Mark),
            ("#tag", Kind::Tag),
            ("https://x.y", Kind::Bare),
            ("t", Kind::Link),
            ("u.md", Kind::Url),
            ("`c`", Kind::Code),
        ] {
            assert!(s.contains(&expected), "{expected:?} not in {s:?}");
        }
        assert!(!styles("a#b snake_case_name", true).iter().any(|(_, k)| matches!(k, Kind::Tag | Kind::Italic)));
    }

    #[test]
    fn block_states() {
        let lines: Vec<String> =
            ["---", "a: 1", "---", "text", "```py", "x = 1", "```", "after"].map(String::from).into();
        use BlockState::*;
        assert_eq!(line_states(&lines), [FrontMatter, FrontMatter, FrontMatter, Plain, Code, Code, Code, Plain]);
        assert_eq!(styles("- - -", true), [("- - -", Kind::Hr)]);
    }

    #[test]
    fn horizontal_rules() {
        for line in ["---", "***", "___", " - - - ", "*  *  *  *", "-\t-\t-"] {
            assert!(is_rule(line), "{line:?}");
        }
        for line in ["", "--", "-*-", "--- x", "- - a", "==="] {
            assert!(!is_rule(line), "{line:?}");
        }
        assert!(is_rule(&"- ".repeat(500_000))); // no backtracking blow-up on a huge line
    }

    #[test]
    fn task_and_list_markers() {
        assert_eq!(
            styles("- [x] done", true)[..4],
            [("- ", Kind::Bullet), ("[x]", Kind::TaskDone), (" ", Kind::Text), ("done", Kind::Done)]
        );
    }

    fn rendered(line: &str, state: BlockState) -> View {
        View::rendered(line, state, &highlight(line, state, &mut |_| true), None, 80)
    }

    #[test]
    fn live_preview_hides_markers_and_draws_blocks() {
        for (line, shown) in [
            ("## Title **b**", "Title b"),
            ("  * item", "  • item"),
            ("- [ ] open", "☐ open"),
            ("1. one", "1. one"),
            ("> q", "│ q"),
            (">> q", "││ q"),
            ("[[T|alias]] [[x]] ![[pic.png]]", "alias x pic.png"),
            ("[text](https://x.y) `c` ~~s~~ ==m== _i_", "text c s m i"),
            ("***", "─"),
            ("#tag and https://x.y stay", "#tag and https://x.y stay"),
            ("***both*** and ___both___", "both and both"),
            ("``a ` b`` and ```c```", "a ` b and c"),
            ("\\*not italic\\* \\[\\[not a link\\]\\] a\\\\b", "*not italic* [[not a link]] a\\b"),
            ("[[#Text]] and [[Notes#Links]] and [[Notes#Links|there]]", "Text and Notes > Links and there"),
        ] {
            assert_eq!(rendered(line, BlockState::Plain).text, shown, "{line:?}");
        }
        assert_eq!(rendered("```py", BlockState::Code).text, "py");
        assert_eq!(rendered("```", BlockState::Code).text, "");
        assert_eq!(rendered("a: **1**", BlockState::FrontMatter).text, "a: **1**");
    }

    #[test]
    fn live_preview_offsets_map_both_ways() {
        let line = "- [x] **Bold** [[T|alias]]";
        let v = rendered(line, BlockState::Plain);
        assert_eq!(v.text, "☑ Bold alias");
        let (bold, shown) = (line.find("Bold").unwrap(), v.text.find("Bold").unwrap());
        assert_eq!((v.to_text(bold), v.to_source(shown, line.len())), (shown, bold));
        assert_eq!(v.to_text(bold - 1), shown); // inside a hidden marker: where it would be
        assert_eq!(v.to_source(0, line.len()), 2); // the box stands for `[x]`
        assert_eq!(v.to_source(v.text.find("alias").unwrap(), line.len()), line.find("alias").unwrap());
        assert_eq!((v.to_text(line.len()), v.to_source(v.text.len(), line.len())), (v.text.len(), line.len()));
        let task = v.piece_at(0).unwrap();
        assert_eq!((task.kind, task.src), (Kind::TaskDone, (2, 5)));

        let src = View::source(line, &highlight(line, BlockState::Plain, &mut |_| true));
        assert_eq!(src.text, line);
        assert!((0..=line.len()).all(|i| src.to_text(i) == i && src.to_source(i, line.len()) == i));
    }

    #[test]
    fn escapes_bold_italic_and_long_code_spans() {
        assert_eq!(styles("***b***", true), [("***", Kind::MdMark), ("b", Kind::BoldItalic), ("***", Kind::MdMark)]);
        let escaped =
            [("\\", Kind::MdMark), ("*", Kind::Text), ("x", Kind::Text), ("\\", Kind::MdMark), ("*", Kind::Text)];
        assert_eq!(styles("\\*x\\*", true), escaped);
        assert_eq!(styles("``a`b``", true), [("``a`b``", Kind::Code)]);
        assert!(!styles("`` `", true).iter().any(|(_, k)| *k == Kind::Code));
        assert!(styles("[[Note#Head]]", true).contains(&("#", Kind::LinkHash)));
    }

    /// The lines of a note as rendered, tables laid out.
    fn rendered_note(text: &str) -> Vec<String> {
        rendered_in(text, 80)
    }

    /// The lines of a note as rendered in `room` cells.
    fn rendered_in(text: &str, room: usize) -> Vec<String> {
        let lines: Vec<String> = text.lines().map(String::from).collect();
        let Blocks { states, tables, .. } = Blocks::new(&lines);
        (0..lines.len())
            .map(|i| {
                let spans = highlight(&lines[i], states[i], &mut |_| true);
                View::rendered(&lines[i], states[i], &spans, tables[i].as_ref(), room).text
            })
            .collect()
    }

    #[test]
    fn tables_line_up_their_columns() {
        let text = "| Left | Centre | Right |\n|:-----|:------:|------:|\n| a | **b** | 1 |\n| [[Movies]] | `code` | 22 |\n| ☐ | 日本 |\nafter";
        assert_eq!(
            rendered_note(text),
            [
                "Left   │ Centre │ Right",
                "───────┼────────┼──────",
                "a      │   b    │     1",
                "Movies │  code  │    22",
                "☐      │  日本  │      ",
                "after",
            ]
        );
        // without the outer pipes, and with an escaped pipe and one in code
        let text = "a | b\n--|--\n\\| | `x|y`";
        assert_eq!(rendered_note(text), ["a │ b  ", "──┼────", "| │ x|y"]);
        // a link's alias in a table escapes its pipe
        assert_eq!(rendered_note("a | b\n--|--\n[[Movies\\|films]] | 1")[2], "films │ 1");
        assert_eq!(link_at("[[Movies\\|films]]", 3).as_deref(), Some("Movies"));
        let lines: Vec<String> = ["a | b", "--|--", "1 | 2", "", "no | table"].map(String::from).into();
        use BlockState::*;
        assert_eq!(line_states(&lines), [Table, Table, Table, Plain, Plain]);
        // a | in prose, or a delimiter with another number of cells, is no table
        let lines: Vec<String> = ["a | b", "---", "x | y", "--|--|--"].map(String::from).into();
        assert_eq!(line_states(&lines), [Plain, Plain, Plain, Plain]);
    }

    #[test]
    fn table_cells_map_to_the_source() {
        let text = "| Left | Right |\n|---|---:|\n| **bold** | 12 |";
        let lines: Vec<String> = text.lines().map(String::from).collect();
        let Blocks { states, tables, .. } = Blocks::new(&lines);
        let line = &lines[2];
        let v = View::rendered(line, states[2], &highlight(line, states[2], &mut |_| true), tables[2].as_ref(), 80);
        assert_eq!(v.text, "bold │    12");
        assert_eq!(v.to_source(v.text.find("old").unwrap(), line.len()), line.find("old").unwrap());
        assert_eq!(v.to_source(v.text.find("12").unwrap(), line.len()), line.find("12").unwrap());
        assert_eq!(highlight(line, states[2], &mut |_| true)[..2], [(0, 2, Kind::TableMark), (2, 4, Kind::MdMark)]);
    }

    #[test]
    fn a_table_wider_than_its_room_keeps_its_grid() {
        let text = "| Name | Qty | Note |\n|:--|--:|:-:|\n| 日本語 | 1 | wide cell content that is very long and cut |\n| ragged | 2 |\n| **bold header like** | 3 | [[Movies\\|films]] |";
        let rows = rendered_in(text, 30);
        assert_eq!(
            rows,
            [
                "Name        │ Qty │    Note   ",
                "────────────┼─────┼───────────",
                "日本語      │   1 │ wide cell…",
                "ragged      │   2 │           ",
                "bold heade… │   3 │   films   ",
            ]
        );
        assert!(rows.iter().all(|r| text_width(r) <= 30), "{rows:?}");
        // the cut cell maps back to its source: "…" stands for the rest of the cell
        let lines: Vec<String> = text.lines().map(String::from).collect();
        let Blocks { states, tables, .. } = Blocks::new(&lines);
        let line = &lines[2];
        let v = View::rendered(line, states[2], &highlight(line, states[2], &mut |_| true), tables[2].as_ref(), 30);
        let dots = v.text.find('…').unwrap();
        assert_eq!(v.to_source(dots, line.len()), line.find(" content").unwrap());
        assert_eq!(v.to_text(line.find("long").unwrap()), dots);
        assert_eq!(v.to_source(v.text.find("wide").unwrap(), line.len()), line.find("wide").unwrap());
        // that fits as it is is left as it is
        assert_eq!(rendered_in(text, 80)[0], "Name             │ Qty │                    Note                    ");
    }

    #[test]
    fn fitting_columns_narrows_the_widest_first() {
        assert_eq!(fit_columns(&[4, 3, 50], 80), [4, 3, 50]);
        assert_eq!(fit_columns(&[4, 3, 50], 30), [4, 3, 17]);
        assert_eq!(fit_columns(&[20, 3, 50], 30), [11, 3, 10]);
        assert_eq!(fit_columns(&[5, 5], 4), [1, 1]); // no room at all: one cell each
        assert_eq!(fit_columns(&[1_000_000, 2], 20), [15, 2]);
        assert_eq!(fit_width("ab日本", 3), 2);
        assert_eq!(fit_width("ab日本", 4), 5);
        assert_eq!(fit_width("a👍🏽b", 2), 1); // a cluster goes whole or not at all
        assert_eq!(fit_width("a👍🏽b", 3), 9);
    }

    #[test]
    fn nested_emphasis_quotes_and_setext_underlines() {
        for (line, shown) in [
            ("**bold _italic_**", "bold italic"),
            ("*it **bold** it*", "it bold it"),
            ("~~gone **bold** [[Link|x]]~~", "gone bold x"),
            ("==a `c` b==", "a c b"),
            ("> > nested", "│ │ nested"),
            (">  > >deep", "│  │ │deep"),
            ("> a > b", "│ a > b"),
            ("==============", "=============="),
            ("== x ==", "== x =="),
            ("a ==b== c", "a b c"),
        ] {
            assert_eq!(rendered(line, BlockState::Plain).text, shown, "{line:?}");
        }
        assert_eq!(
            styles("**bold _it_**", true),
            [
                ("**", Kind::MdMark),
                ("bold ", Kind::Bold),
                ("_", Kind::MdMark),
                ("it", Kind::BoldItalic),
                ("_", Kind::MdMark),
                ("**", Kind::MdMark)
            ]
        );
        assert!(styles("~~a *b*~~", true).contains(&("b", Kind::Strike)));
        assert_eq!(styles("> > q", true)[0], ("> > ", Kind::QuoteMark));
    }

    #[test]
    fn footnotes() {
        assert_eq!(styles("text[^1] more", true)[1], ("[^1]", Kind::Footnote));
        assert_eq!(styles("[^note]: what", true), [("[^note]: ", Kind::FootnoteDef), ("what", Kind::Text)]);
        assert_eq!(rendered("Text[^12] and[^n] [link](x)", BlockState::Plain).text, "Text¹² and[n] link");
        assert_eq!(rendered("[^1]: A footnote with **bold**.", BlockState::Plain).text, "¹ A footnote with bold.");
        assert_eq!(footnote_at("see[^1] and", 4), Some(("1".into(), false)));
        assert_eq!(footnote_at("[^1]: there", 2), Some(("1".into(), true)));
        assert_eq!(footnote_at("see[^1] and", 9), None);
        let lines: Vec<String> = ["a[^1]", "b", "[^1]: one", "[^2]: two"].map(String::from).into();
        assert_eq!(find_footnote(&lines, "1", true), Some((2, 6)));
        assert_eq!(find_footnote(&lines, "1", false), Some((0, 1)));
        assert_eq!((find_footnote(&lines, "2", false), find_footnote(&lines, "3", true)), (None, None));
    }

    #[test]
    fn heading_links() {
        let line = "see [[#Intro]], [[Notes#Links|there]] and [[Plain]]";
        assert_eq!(heading_link_at(line, 6), Some((String::new(), "Intro".into())));
        assert_eq!(heading_link_at(line, 20), Some(("Notes".into(), "Links".into())));
        assert_eq!(heading_link_at(line, 46), None);
        assert_eq!(heading_link_at("[[#]]", 2), None);
        assert_eq!((heading_text("## Two words "), heading_text("#tag")), (Some("Two words"), None));
    }

    #[test]
    fn link_at_finds_targets() {
        let line = "see [[Alpha#h|a]] and [[Beta]]";
        assert_eq!(link_at(line, 6).as_deref(), Some("Alpha"));
        assert_eq!(link_at(line, 4).as_deref(), Some("Alpha"));
        assert_eq!(link_at(line, 19), None);
        assert_eq!(link_at(line, 25).as_deref(), Some("Beta"));
        assert_eq!(link_at("[x](Sub/E%20F.md)", 1).as_deref(), Some("Sub/E F"));
    }
}
