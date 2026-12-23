//! Searching the text of every note (ctrl+t): plain text, smart case like vim's `/`, one hit
//! per matching line. A search runs in steps of bounded work, so typing stays quick in a big
//! vault: the app takes a step after each key and on every frame until it is done.

use std::cell::Cell;
use std::rc::Rc;

use crate::editor::text_width;
use crate::vault::Vault;

/// Hits kept at most: a search that finds more stops there and says "1000+".
pub const MAX_HITS: usize = 1000;
/// Bytes of text a step reads (and then on to the end of the line it is in).
pub const STEP: usize = 1 << 20;
/// Characters of a hit's line kept before and after its first match, to show it.
const BEFORE: usize = 120;
const AFTER: usize = 300;

thread_local! {
    /// Bytes of note text searched: tests check that a step reads what it should.
    pub static READ: Cell<usize> = const { Cell::new(0) };
}

/// A matching line, and enough of it to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub note: String,
    /// 0-based
    pub line: usize,
    /// where the first match on the line starts (a byte offset in it)
    pub col: usize,
    pub snippet: Snippet,
}

/// Part of a line around its first match: the matches in it (byte ranges, the first one first),
/// and whether the line goes on before or after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub text: String,
    pub marks: Vec<(usize, usize)>,
    pub cut_left: bool,
    pub cut_right: bool,
}

/// What a search goes through, gathered once for every query typed: the notes in order (the
/// open note first, then as the file browser lists them), and the open note's text as it is in
/// the editor.
#[derive(Clone, Debug)]
pub struct Notes {
    order: Rc<[String]>,
    own: Option<Rc<(String, String)>>,
}

impl Notes {
    pub fn new(vault: &Vault, own: Option<(&str, String)>) -> Notes {
        let own_id = own.as_ref().map(|(id, _)| *id);
        let mut order: Vec<&String> = vault.notes.keys().filter(|k| Some(k.as_str()) != own_id).collect();
        order.sort_by_cached_key(|k| tree_key(k));
        let order: Vec<String> = own_id.map(str::to_string).into_iter().chain(order.into_iter().cloned()).collect();
        Notes { order: order.into(), own: own.map(|(id, text)| Rc::new((id.to_string(), text))) }
    }
}

/// A search in progress (or done): its query and the hits so far.
#[derive(Debug)]
pub struct Search {
    pub query: String,
    needle: String,
    exact: bool,
    notes_in: Notes,
    /// where the search is: the note (in `order`), the byte in its text, and the line it is on
    next: usize,
    pos: usize,
    line: usize,
    pub hits: Vec<Hit>,
    /// notes with a hit
    pub notes: usize,
    /// cells of the widest note id with a hit, and the highest line number of a hit (0-based)
    pub widest: usize,
    pub last_line: usize,
    pub done: bool,
    /// stopped at MAX_HITS with more to find
    pub capped: bool,
}

/// Whether `query` matches case exactly: when it has a capital letter (vim's smartcase).
pub fn exact_case(query: &str) -> bool {
    query.chars().any(char::is_uppercase)
}

impl Search {
    /// A search for `query` in `notes`. Nothing is read until `step`.
    pub fn new(query: &str, notes: &Notes) -> Search {
        let exact = exact_case(query);
        Search {
            query: query.to_string(),
            needle: if exact { query.to_string() } else { query.to_lowercase() },
            exact,
            notes_in: notes.clone(),
            next: 0,
            pos: 0,
            line: 0,
            hits: vec![],
            notes: 0,
            widest: 0,
            last_line: 0,
            done: query.is_empty(),
            capped: false,
        }
    }

    /// Search on for about `budget` bytes of text (always to the end of a line). Returns whether
    /// anything was found.
    pub fn step(&mut self, vault: &Vault, budget: usize) -> bool {
        let before = self.hits.len();
        let mut left = budget;
        let (order, own) = (self.notes_in.order.clone(), self.notes_in.own.clone());
        while !self.done && left > 0 {
            let Some(id) = order.get(self.next) else {
                self.done = true;
                break;
            };
            let text = match &own {
                Some(own) if &own.0 == id => own.1.as_str(),
                _ => match vault.notes.get(id) {
                    Some(note) => note.text.as_str(),
                    None => "",
                },
            };
            if text.is_empty() || self.pos > text.len() {
                (self.next, self.pos, self.line) = (self.next + 1, 0, 0);
                continue;
            }
            // whole lines, about `left` bytes of them
            let from = self.pos;
            let end = from.saturating_add(left).min(text.len());
            let end = text.as_bytes()[end..].iter().position(|&b| b == b'\n').map_or(text.len(), |i| end + i);
            READ.set(READ.get() + end - from);
            left = left.saturating_sub(end - from + 1);
            let full = self.search_lines(id, &text[from..end]);
            if full {
                self.done = true;
                self.capped = true;
                break;
            }
            self.pos = end + 1;
            if self.pos > text.len() {
                (self.next, self.pos, self.line) = (self.next + 1, 0, 0);
            }
        }
        self.hits.len() > before
    }

    /// Run the search to its end.
    #[cfg(test)]
    pub fn finish(&mut self, vault: &Vault) {
        while !self.done {
            self.step(vault, STEP);
        }
    }

    /// Search the lines of `chunk` (whole lines, the first one being line `self.line`); counts
    /// the lines. Returns true when MAX_HITS were found and there is another.
    fn search_lines(&mut self, id: &str, chunk: &str) -> bool {
        let needle = self.needle.clone();
        // Ignoring case, the chunk is searched lowercased when that keeps its characters where
        // they are (else line by line: a line that lowercasing changes is searched as it is).
        let folded = if self.exact {
            None
        } else if chunk.is_ascii() {
            Some(chunk.to_ascii_lowercase())
        } else {
            Some(chunk.to_lowercase()).filter(|low| aligned(chunk, low))
        };
        let per_line = !self.exact && folded.is_none();
        let hay = folded.as_deref().unwrap_or(chunk);
        let mut at = 0; // where the next line starts in the chunk
        let mut counted = 0; // newlines counted up to here
        let mut line = self.line;
        while at <= chunk.len() {
            // the next line with a match
            let (ls, le, matches) = if per_line {
                let le = chunk[at..].find('\n').map_or(chunk.len(), |i| at + i);
                let found = line_matches(&chunk[at..le], &needle);
                if found.is_empty() {
                    at = le + 1;
                    continue;
                }
                (at, le, found.into_iter().map(|(a, b)| (a + at, b + at)).collect::<Vec<_>>())
            } else {
                let Some(i) = hay[at..].find(&needle).map(|i| at + i) else { break };
                let ls = chunk[..i].rfind('\n').map_or(0, |j| j + 1).max(at);
                let le = chunk[i..].find('\n').map_or(chunk.len(), |j| i + j);
                let found = all_matches(&hay[ls..le], &needle);
                (ls, le, found.into_iter().map(|(a, b)| (a + ls, b + ls)).collect())
            };
            line += chunk.as_bytes()[counted..ls].iter().filter(|&&b| b == b'\n').count();
            counted = ls;
            if self.hits.len() == MAX_HITS {
                return true;
            }
            self.add(id, line, &chunk[ls..le], matches.iter().map(|&(a, b)| (a - ls, b - ls)).collect());
            at = le + 1;
        }
        self.line = line + chunk.as_bytes()[counted.min(chunk.len())..].iter().filter(|&&b| b == b'\n').count() + 1;
        false
    }

    fn add(&mut self, id: &str, line: usize, text: &str, marks: Vec<(usize, usize)>) {
        let m0 = marks[0].0;
        let ws = text[..m0].char_indices().rev().take(BEFORE).last().map_or(m0, |(i, _)| i);
        let we = text[m0..].char_indices().nth(AFTER).map_or(text.len(), |(i, _)| m0 + i);
        let marks = marks.into_iter().filter(|&(a, _)| a < we).map(|(a, b)| (a - ws, b.min(we) - ws)).collect();
        let snippet = Snippet { text: text[ws..we].to_string(), marks, cut_left: ws > 0, cut_right: we < text.len() };
        if self.hits.last().is_none_or(|h| h.note != id) {
            self.notes += 1;
            self.widest = self.widest.max(text_width(id));
        }
        self.last_line = self.last_line.max(line);
        self.hits.push(Hit { note: id.to_string(), line, col: m0, snippet });
    }
}

/// Where a note is in the file browser: in each folder its folders first, then its notes, by
/// name ignoring case.
fn tree_key(nid: &str) -> Vec<(bool, String, String)> {
    let parts: Vec<&str> = nid.split('/').collect();
    let last = parts.len() - 1;
    parts.iter().enumerate().map(|(i, p)| (i == last, p.to_lowercase(), p.to_string())).collect()
}

/// Whether `low` (the lowercase of `text`) has each character where `text` has it.
fn aligned(text: &str, low: &str) -> bool {
    text.len() == low.len() && text.chars().zip(low.chars()).all(|(a, b)| a.len_utf8() == b.len_utf8())
}

/// Where `needle` is in `hay`, not overlapping (as vim's `n` goes on after a match).
fn all_matches(hay: &str, needle: &str) -> Vec<(usize, usize)> {
    hay.match_indices(needle).map(|(i, m)| (i, i + m.len())).collect()
}

/// The matches of a lowercase `needle` in a line, ignoring case: in its lowercase when that
/// has as many characters, else in the line as it is. Byte ranges in `line`.
fn line_matches(line: &str, needle: &str) -> Vec<(usize, usize)> {
    let low = line.to_lowercase();
    if aligned(line, &low) {
        return all_matches(&low, needle);
    }
    if low.chars().count() != line.chars().count() {
        return all_matches(line, needle);
    }
    // the same characters, of other lengths: from character counts back to bytes in `line`
    let starts: Vec<usize> = line.char_indices().map(|(i, _)| i).chain([line.len()]).collect();
    let chars_before = |i: usize| low[..i].chars().count();
    all_matches(&low, needle).into_iter().map(|(a, b)| (starts[chars_before(a)], starts[chars_before(b)])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(files: &[(&str, &str)]) -> (tempfile::TempDir, Vault) {
        let d = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let p = d.path().join(format!("{name}.md"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let v = Vault::new(d.path());
        (d, v)
    }

    fn found(s: &Search) -> Vec<(String, usize, usize, String)> {
        s.hits.iter().map(|h| (h.note.clone(), h.line, h.col, h.snippet.text.clone())).collect()
    }

    fn search(v: &Vault, q: &str, own: Option<(&str, &str)>) -> Search {
        let mut s = Search::new(q, &Notes::new(v, own.map(|(n, t)| (n, t.to_string()))));
        s.finish(v);
        s
    }

    #[test]
    fn finds_lines_in_every_note_the_open_one_first_then_as_the_file_browser_lists_them() {
        let (_d, v) = vault(&[
            ("b", "one apple\ntwo\nthree apple apple"),
            ("A", "apple pie"),
            ("Notes/c", "no\n\napple"),
            ("open", "saved apple"),
        ]);
        let s = search(&v, "apple", Some(("open", "x\nedited apple")));
        let got: Vec<(&str, usize, usize)> = s.hits.iter().map(|h| (h.note.as_str(), h.line, h.col)).collect();
        assert_eq!(got, [("open", 1, 7), ("Notes/c", 2, 0), ("A", 0, 0), ("b", 0, 4), ("b", 2, 6)]);
        assert_eq!((s.notes, s.done, s.capped), (4, true, false));
        assert_eq!(s.hits[4].snippet.marks, [(6, 11), (12, 17)]);
        assert_eq!(s.widest, 7);
        assert_eq!(s.last_line, 2);
    }

    #[test]
    fn notes_go_in_the_file_browser_order() {
        let mut ids = ["b", "a/x", "a/sub/y", "A2", "z/q", "a/Sub2/w"];
        ids.sort_by_cached_key(|k| tree_key(k));
        assert_eq!(ids, ["a/sub/y", "a/Sub2/w", "a/x", "z/q", "A2", "b"]);
    }

    #[test]
    fn smart_case_like_vim() {
        let (_d, v) = vault(&[("n", "Apple\napple\nAPPLE")]);
        assert_eq!(search(&v, "apple", None).hits.len(), 3);
        assert_eq!(search(&v, "Apple", None).hits.iter().map(|h| h.line).collect::<Vec<_>>(), [0]);
        assert_eq!(search(&v, "PPL", None).hits.iter().map(|h| h.line).collect::<Vec<_>>(), [2]);
        // plain text, not a pattern
        let (_d, v) = vault(&[("n", "a.b\naxb\n(x)*")]);
        assert_eq!(search(&v, "a.b", None).hits.len(), 1);
        assert_eq!(search(&v, "(x)*", None).hits.len(), 1);
        assert!(search(&v, "", None).hits.is_empty());
    }

    #[test]
    fn non_ascii_lines_ignore_case_and_keep_their_offsets() {
        let (_d, v) = vault(&[("n", "Straße ÉTÉ été\nİstanbul été\nKelvin \u{212a}m\nȺb été")]);
        let s = search(&v, "été", None);
        let got: Vec<_> = s.hits.iter().map(|h| (h.line, h.col, h.snippet.marks.clone())).collect();
        // İ lowercases to two characters: that line is searched as it is (as vim does)
        assert_eq!(got, [(0, 8, vec![(8, 13), (14, 19)]), (1, 10, vec![(10, 15)]), (3, 4, vec![(4, 9)])]);
        assert_eq!(s.hits[0].snippet.text, "Straße ÉTÉ été");
        assert_eq!(search(&v, "km", None).hits.iter().map(|h| (h.line, h.col)).collect::<Vec<_>>(), [(2, 7)]);
        assert_eq!(search(&v, "ⱥb", None).hits.iter().map(|h| (h.line, h.col)).collect::<Vec<_>>(), [(3, 0)]);
    }

    #[test]
    fn stops_after_max_hits() {
        let text = "x\n".repeat(MAX_HITS + 5);
        let (_d, v) = vault(&[("a", &text), ("b", "x")]);
        let s = search(&v, "x", None);
        assert_eq!((s.hits.len(), s.notes, s.capped), (MAX_HITS, 1, true));
        let text = "x\n".repeat(MAX_HITS);
        let (_d, v) = vault(&[("a", &text)]);
        let s = search(&v, "x", None);
        assert_eq!((s.hits.len(), s.capped), (MAX_HITS, false));
    }

    #[test]
    fn a_long_line_keeps_only_some_text_around_its_first_match() {
        let line = format!("{}needle{}", "é".repeat(5000), "b needle ".repeat(5000));
        let (_d, v) = vault(&[("n", &format!("top\n{line}"))]);
        let s = search(&v, "needle", None);
        let h = &s.hits[0];
        assert_eq!((h.line, h.col), (1, 10_000));
        let sn = &h.snippet;
        assert!(sn.cut_left && sn.cut_right);
        assert_eq!(sn.text.chars().count(), BEFORE + AFTER);
        assert_eq!(sn.text.find("needle"), Some(BEFORE * 2));
        assert_eq!(sn.marks[0], (BEFORE * 2, BEFORE * 2 + 6));
        assert_eq!(sn.marks.len(), 1 + (AFTER - 6) / 9 + 1); // the last one cut at the end
        assert!(sn.marks.iter().all(|&(a, b)| a < b && b <= sn.text.len()));
    }

    /// A step reads about STEP bytes (on to the end of a line), so a key costs the same in a
    /// vault of any size; the search goes on step by step and finds the same as in one go.
    #[test]
    fn steps_read_a_bounded_amount_and_find_the_same() {
        let words = "lorem ipsum dolor sit amet ";
        let long = words.repeat(1_000_000 / words.len());
        let mut files: Vec<(String, String)> = (0..3000)
            .map(|i| (format!("f{}/n{i}", i % 7), format!("# n{i}\n{}\nend {i}\n", words.repeat(20))))
            .collect();
        files.push(("big".into(), format!("start\n{long}\n{long}\nfind me\n")));
        let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let (_d, v) = vault(&refs);
        let mut whole = Search::new("find me", &Notes::new(&v, None));
        whole.step(&v, usize::MAX);
        assert!(whole.done && whole.hits.len() == 1);
        let mut s = Search::new("find me", &Notes::new(&v, None));
        let mut steps = 0;
        while !s.done {
            READ.set(0);
            s.step(&v, STEP);
            assert!(READ.get() <= STEP + long.len() + 1, "a step read {} bytes", READ.get());
            steps += 1;
        }
        assert!(steps >= 3, "{steps} steps");
        assert_eq!(found(&s), found(&whole));
        assert_eq!(s.hits[0].line, 3);
    }

    #[test]
    fn line_numbers_carry_on_across_steps() {
        let text: String = (0..500).map(|i| format!("line {i}\n")).collect();
        let (_d, v) = vault(&[("n", &text)]);
        let mut s = Search::new("line 4", &Notes::new(&v, None));
        while !s.done {
            s.step(&v, 7);
        }
        let lines: Vec<usize> = s.hits.iter().map(|h| h.line).collect();
        assert_eq!(lines, [4].into_iter().chain(40..50).chain(400..500).collect::<Vec<_>>());
        assert!(s.hits.iter().all(|h| h.snippet.text == format!("line {}", h.line)));
    }
}
