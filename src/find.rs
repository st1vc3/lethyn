//! Finding text in a note, for vim's `/` `?` `n` `N` `*` `#` and the ctrl+f find bar: the same
//! matches, found the same way, wherever they are shown.
//!
//! Matches are found as vim finds them: within a line, each one after the end of the one before
//! (so "aa" is found twice in "aaaa", at 0 and 2). Case is folded one character to one character
//! (vim's simple folding: "K", the Kelvin sign, matches "k"; "İ" matches only itself).
//!
//! The work per keystroke has a limit: a note's matches are counted up to `MAX`, and the search
//! for the next one, or the matches of the rows on screen, read only what they need.

use crate::editor::{Pos, read};

/// Matches counted (and kept) at most: past it, the count says "1000+".
pub const MAX: usize = 1000;

/// Bytes of a line searched at a time: a search that finds what it wants early reads no further.
const PIECE: usize = 16 * 1024;

/// A match: its line, and where it starts and ends in it (bytes).
pub type Span = (usize, usize, usize);

/// What is searched for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub pat: String,
    /// typed by the user (not `*` `#`): a capital makes case matter, as with vim's smartcase
    pub smart: bool,
    /// only whole words (vim's `\<word\>`, for `*` and `#`)
    pub whole: bool,
    /// case matters
    exact: bool,
    /// the pattern, folded unless case matters
    needle: String,
}

/// A character as a search that ignores case sees it: its lower case, when that is one character.
fn fold_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

impl Query {
    /// None for an empty pattern.
    pub fn new(pat: &str, smart: bool, whole: bool) -> Option<Query> {
        if pat.is_empty() {
            return None;
        }
        let exact = smart && pat.chars().any(char::is_uppercase);
        let needle = if exact { pat.to_string() } else { pat.chars().map(fold_char).collect() };
        Some(Query { pat: pat.to_string(), smart, whole, exact, needle })
    }

    /// Whether every match of `self` is where `before` matched too (it searches for more of the
    /// same), so only the lines `before` matched in need to be read again.
    fn narrows(&self, before: &Query) -> bool {
        !self.whole && !before.whole && self.smart == before.smart && self.pat.starts_with(&before.pat)
    }

    /// The matches in `line` that start before `to`, found from `from` on (vim finds them from
    /// the start of the line): `f` gets each one's start and end, and stops it by returning
    /// false. The line is read a piece at a time, only as far as it takes.
    pub fn each(&self, line: &str, from: usize, to: usize, f: &mut dyn FnMut(usize, usize) -> bool) {
        let to = to.min(line.len());
        let longest = 4 * self.needle.chars().count(); // bytes a match can take in the line
        let ceil = |mut i: usize| {
            while !line.is_char_boundary(i) {
                i += 1;
            }
            i
        };
        let mut pos = from;
        while pos < to {
            // the matches that start in [pos, stop), from the text up to `end`
            let stop = ceil((pos + PIECE).min(to));
            let end = ceil((stop + longest).min(line.len()));
            let part = &line[pos..end];
            read(part.len());
            let (hay, at) = self.fold(part);
            let src = |i: usize| pos + at.as_ref().map_or(i, |at| at[i]);
            let (mut i, mut next) = (0, stop);
            while let Some(k) = hay[i..].find(&self.needle) {
                let (a, b) = (i + k, i + k + self.needle.len());
                let (sa, sb) = (src(a), src(b));
                if sa >= stop {
                    break;
                }
                if self.whole && !crate::vim::whole_word(line, sa, sb - sa) {
                    // not a whole word here: the next one may start inside it
                    i = a + hay[a..].chars().next().map_or(1, char::len_utf8);
                    continue;
                }
                if !f(sa, sb) {
                    return;
                }
                (i, next) = (b, sb.max(stop));
            }
            pos = next;
        }
    }

    /// `part` as the search sees it (folded unless case matters), and where each of its bytes
    /// is in `part` (None: in the same place).
    fn fold<'a>(&self, part: &'a str) -> (std::borrow::Cow<'a, str>, Option<Vec<usize>>) {
        if self.exact {
            return (part.into(), None);
        }
        if part.is_ascii() {
            return (part.to_ascii_lowercase().into(), None);
        }
        let (mut hay, mut at, mut same) = (String::with_capacity(part.len()), vec![], true);
        for (i, c) in part.char_indices() {
            let f = fold_char(c);
            same &= f.len_utf8() == c.len_utf8();
            hay.push(f);
            at.extend(std::iter::repeat_n(i, f.len_utf8()));
        }
        at.push(part.len());
        (hay.into(), (!same).then_some(at))
    }

    /// Every match in `line`, from its start.
    #[cfg(test)]
    pub fn in_line(&self, line: &str) -> Vec<(usize, usize)> {
        let mut out = vec![];
        self.each(line, 0, line.len(), &mut |a, b| {
            out.push((a, b));
            true
        });
        out
    }
}

/// The matches of a query in a note, in order, as many as `MAX`.
#[derive(Debug, Default)]
pub struct Matches {
    pub spans: Vec<Span>,
    /// there are more after the last one
    pub more: bool,
    /// the lines with a match (with `more`, up to the last one)
    lines: Vec<usize>,
}

impl Matches {
    /// The matches of `q` in `lines`. `before`, the matches of the query typed before it, if
    /// there are any: when `q` narrows that one, only its lines are read again.
    pub fn new(lines: &[String], q: &Query, before: Option<(&Query, &Matches)>) -> Matches {
        let mut m = Matches::default();
        let narrow = before.filter(|(bq, bm)| q.narrows(bq) && !bm.more).map(|(_, bm)| bm.lines.as_slice());
        let all: Vec<usize>;
        let rows = match narrow {
            Some(rows) => rows,
            None => {
                all = (0..lines.len()).collect();
                &all
            }
        };
        for &r in rows {
            let mut found = false;
            q.each(&lines[r], 0, lines[r].len(), &mut |a, b| {
                if m.spans.len() == MAX {
                    m.more = true;
                    return false;
                }
                m.spans.push((r, a, b));
                found = true;
                true
            });
            if found {
                m.lines.push(r);
            }
            if m.more {
                break;
            }
        }
        m
    }

    /// Where the matches counted end: those that start here or after it were not looked for.
    fn cover(&self, lines: usize) -> Pos {
        match self.spans.last() {
            Some(&(r, a, _)) if self.more => (r, a + 1),
            _ => (lines, 0),
        }
    }

    /// Which match `s` is, from 1, if it is one of those counted.
    pub fn index(&self, s: Span) -> Option<usize> {
        self.spans.binary_search_by(|&(r, a, _)| (r, a).cmp(&(s.0, s.1))).ok().map(|i| i + 1)
    }

    /// The counted matches in line `r` that reach into [a, b).
    pub fn in_range(&self, r: usize, a: usize, b: usize) -> &[Span] {
        let lo = self.spans.partition_point(|&(sr, _, sb)| (sr, sb) <= (r, a));
        let hi = self.spans.partition_point(|&(sr, sa, _)| (sr, sa) < (r, b));
        &self.spans[lo..hi.max(lo)]
    }

    /// Whether line `r` was looked at in full.
    pub fn covers(&self, r: usize) -> bool {
        !self.more || self.spans.last().is_some_and(|&(last, _, _)| r < last)
    }
}

/// Finds matches in a note, from the counted ones where it can.
pub struct Finder<'a> {
    pub lines: &'a [String],
    pub q: &'a Query,
    pub matches: Option<&'a Matches>,
}

impl Finder<'_> {
    fn end(&self) -> Pos {
        (self.lines.len(), 0)
    }

    /// The first match that starts in [lo, hi).
    fn first_in(&self, lo: Pos, hi: Pos) -> Option<Span> {
        let cover = self.matches.map_or((0, 0), |m| m.cover(self.lines.len()));
        if let Some(m) = self.matches {
            let i = m.spans.partition_point(|&(r, a, _)| (r, a) < lo);
            if let Some(&s) = m.spans.get(i).filter(|&&(r, a, _)| (r, a) < hi.min(cover)) {
                return Some(s);
            }
        }
        let lo = lo.max(cover);
        if lo >= hi {
            return None;
        }
        for r in lo.0..self.lines.len().min(hi.0 + 1) {
            let to = if r == hi.0 { hi.1 } else { self.lines[r].len() + 1 };
            let mut got = None;
            self.q.each(&self.lines[r], 0, to, &mut |a, b| {
                if (r, a) >= lo {
                    got = Some((r, a, b));
                    return false;
                }
                true
            });
            if got.is_some() {
                return got;
            }
        }
        None
    }

    /// The last match that starts in [lo, hi).
    fn last_in(&self, lo: Pos, hi: Pos) -> Option<Span> {
        let cover = self.matches.map_or((0, 0), |m| m.cover(self.lines.len()));
        if hi > cover {
            for r in (lo.max(cover).0..self.lines.len().min(hi.0 + 1)).rev() {
                let to = if r == hi.0 { hi.1 } else { self.lines[r].len() + 1 };
                let mut got = None;
                self.q.each(&self.lines[r], 0, to, &mut |a, b| {
                    if (r, a) >= lo.max(cover) {
                        got = Some((r, a, b));
                    }
                    true
                });
                if got.is_some() {
                    return got;
                }
            }
        }
        let m = self.matches?;
        let i = m.spans.partition_point(|&(r, a, _)| (r, a) < hi.min(cover));
        m.spans[..i].last().copied().filter(|&(r, a, _)| (r, a) >= lo)
    }

    /// The match that starts at `p`, if one does.
    pub fn at(&self, p: Pos) -> Option<Span> {
        self.first_in(p, (p.0, p.1 + 1))
    }

    /// The match after `from` (`back`: before it), going on from the other end of the note when
    /// there is none: the match, and whether it went round.
    pub fn next(&self, from: Pos, back: bool) -> Option<(Span, bool)> {
        let after = (from.0, from.1 + 1);
        if back {
            self.last_in((0, 0), from).map(|s| (s, false)).or_else(|| self.last_in(from, self.end()).map(|s| (s, true)))
        } else {
            self.first_in(after, self.end())
                .map(|s| (s, false))
                .or_else(|| self.first_in((0, 0), after).map(|s| (s, true)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(String::from).collect()
    }

    fn q(pat: &str) -> Query {
        Query::new(pat, true, false).unwrap()
    }

    #[test]
    fn matches_follow_one_another_and_fold_case_as_vim_does() {
        assert_eq!(q("aa").in_line("aaaa"), [(0, 2), (2, 4)]);
        assert_eq!(q("ab").in_line("xAbab"), [(1, 3), (3, 5)]);
        assert_eq!(q("Ab").in_line("xAbab"), [(1, 3)]); // a capital: case matters
        assert_eq!(Query::new("Ab", false, false).unwrap().in_line("xAbab"), [(1, 3), (3, 5)]); // not typed (`*`)
        assert_eq!(q("k").in_line("a\u{212a}b"), [(1, 4)]); // the Kelvin sign folds to k
        assert_eq!(q("i").in_line("İi"), [(2, 3)]); // "İ" folds to two characters: itself
        assert_eq!(q("é").in_line("ÉtÉ"), [(0, 2), (3, 5)]);
        assert_eq!(Query::new("ab", false, true).unwrap().in_line("abab ab xab ab"), [(5, 7), (12, 14)]);
        assert_eq!(q("σ").in_line("ΑΣ σ"), [(2, 4), (5, 7)]); // one character at a time: no final sigma
        assert!(Query::new("", true, false).is_none());
    }

    #[test]
    fn pieces_of_a_long_line_find_what_the_whole_line_has() {
        let line = format!("{}aa", "xaa É ".repeat(9000));
        let mut want: Vec<(usize, usize)> = (1..line.len() - 2).step_by(7).map(|i| (i, i + 2)).collect();
        want.push((line.len() - 2, line.len()));
        assert_eq!(q("aa").in_line(&line), want);
        assert_eq!(q("é").in_line(&line).len(), 9000);
    }

    #[test]
    fn next_goes_round_the_note() {
        let l = lines("one foo\ntwo\nfoo three foo");
        let query = q("foo");
        for m in [None, Some(Matches::new(&l, &query, None))] {
            let f = Finder { lines: &l, q: &query, matches: m.as_ref() };
            assert_eq!(f.next((0, 0), false), Some(((0, 4, 7), false)));
            assert_eq!(f.next((0, 4), false), Some(((2, 0, 3), false)));
            assert_eq!(f.next((2, 10), false), Some(((0, 4, 7), true)));
            assert_eq!(f.next((2, 10), true), Some(((2, 0, 3), false)));
            assert_eq!(f.next((0, 4), true), Some(((2, 10, 13), true)));
            assert_eq!(f.next((1, 1), true), Some(((0, 4, 7), false)));
        }
        let one = lines("x foo y");
        let f = Finder { lines: &one, q: &query, matches: None };
        assert_eq!(f.next((0, 2), false), Some(((0, 2, 5), true))); // the only one: round to itself
        assert_eq!(f.next((0, 2), true), Some(((0, 2, 5), true)));
        assert_eq!(Finder { lines: &one, q: &q("zz"), matches: None }.next((0, 0), false), None);
    }

    #[test]
    fn counting_stops_at_max_and_finding_goes_on_past_it() {
        let mut text = "a ".repeat(MAX + 5);
        text.push_str("\nend a");
        let l = lines(&text);
        let query = q("a");
        let m = Matches::new(&l, &query, None);
        assert!(m.more && m.spans.len() == MAX);
        assert_eq!(m.index((0, 2 * (MAX - 1), 0)), Some(MAX));
        let f = Finder { lines: &l, q: &query, matches: Some(&m) };
        let past = (0, 2 * (MAX - 1));
        assert_eq!(f.next(past, false), Some(((0, 2 * MAX, 2 * MAX + 1), false)));
        assert_eq!(f.next((1, 0), true), Some(((0, 2 * (MAX + 4), 2 * (MAX + 4) + 1), false)));
        assert_eq!(f.next((1, 4), false), Some(((0, 0, 1), true)));
        assert_eq!(f.next((0, 0), true), Some(((1, 4, 5), true)));
        assert!(!m.covers(0) && !m.covers(1));
    }

    #[test]
    fn a_longer_query_reads_only_the_lines_that_matched() {
        let l: Vec<String> = (0..1000).map(|i| format!("line {i}")).collect();
        let (a, b) = (q("line 99"), q("line 999"));
        let ma = Matches::new(&l, &a, None);
        assert_eq!(ma.spans.len(), 11);
        crate::editor::READ.set(0);
        let mb = Matches::new(&l, &b, Some((&a, &ma)));
        assert_eq!(mb.spans, [(999, 0, 8)]);
        assert!(crate::editor::READ.get() < 200, "{}", crate::editor::READ.get());
        // a different query reads everything again
        let mc = Matches::new(&l, &q("ine 999"), Some((&a, &ma)));
        assert_eq!(mc.spans, [(999, 1, 8)]);
    }

    #[test]
    fn in_range_is_what_reaches_into_a_row() {
        let l = lines("aaaa xaa");
        let m = Matches::new(&l, &q("aa"), None);
        assert_eq!(m.in_range(0, 1, 3), [(0, 0, 2), (0, 2, 4)]);
        assert_eq!(m.in_range(0, 4, 6), []);
        assert_eq!(m.in_range(0, 6, 8), [(0, 6, 8)]);
    }
}
