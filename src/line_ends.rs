//! Line endings, kept line by line. The editor works on text whose lines end in \n; a note's file
//! may end them in \n (Unix), \r\n (Windows) or \r (classic Mac), even mixed in one file. Each
//! line's ending is remembered when the file is read, and a save carries the endings across the
//! edit: a line the user didn't touch keeps its own, an edited line the one it had, and a new
//! line the file's most common ending. So a note saved without changes is the same file, byte for
//! byte, and an edit to one line changes only that line's bytes.
//!
//! Every \r is a line ending, alone or before \n, as it always was when lethyn read a file (and
//! as the editor takes a pasted one): a file with lines that end in \r is a classic Mac file.

/// How one line ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ending {
    #[default]
    Lf,
    CrLf,
    Cr,
}

impl Ending {
    pub fn as_str(self) -> &'static str {
        match self {
            Ending::Lf => "\n",
            Ending::CrLf => "\r\n",
            Ending::Cr => "\r",
        }
    }
}

/// The endings of a text's lines: one for each \n in it, in order. The last line has none to
/// keep: the file ends there, after a line break or without one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineEnds {
    pub each: Vec<Ending>,
    /// the file's most common ending (the first one in it, when two are as common; \n when it has
    /// none): what a new line ends in
    pub usual: Ending,
}

/// Above this many inserted and deleted lines between two versions, lines are paired by place
/// instead of by a diff (which costs time with the square of it).
const DIFF_MAX: usize = 200;

impl LineEnds {
    /// `text` with \n line ends, and how its lines ended.
    pub fn split(text: &str) -> (String, LineEnds) {
        if !text.contains('\r') {
            let each = vec![Ending::Lf; text.bytes().filter(|&b| b == b'\n').count()];
            return (text.to_string(), LineEnds { each, usual: Ending::Lf });
        }
        let bytes = text.as_bytes();
        let (mut out, mut each) = (String::with_capacity(text.len()), vec![]);
        let (mut start, mut i) = (0, 0);
        while i < bytes.len() {
            let ending = match bytes[i] {
                b'\n' => Ending::Lf,
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => Ending::CrLf,
                b'\r' => Ending::Cr,
                _ => {
                    i += 1;
                    continue;
                }
            };
            out.push_str(&text[start..i]);
            out.push('\n');
            each.push(ending);
            i += ending.as_str().len();
            start = i;
        }
        out.push_str(&text[start..]);
        let usual = most_common(&each);
        (out, LineEnds { each, usual })
    }

    /// How line `i` ends (the usual ending for a line it doesn't know).
    fn of(&self, i: usize) -> Ending {
        self.each.get(i).copied().unwrap_or(self.usual)
    }

    /// `text` (\n line ends) with these endings.
    pub fn join<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        if self.usual == Ending::Lf && self.each.iter().all(|&e| e == Ending::Lf) {
            return text.into();
        }
        let mut out = String::with_capacity(text.len() + self.each.len());
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                out.push_str(self.of(i - 1).as_str());
            }
            out.push_str(line);
        }
        out.into()
    }

    /// The endings of `new`, the text `old` (which these are the endings of) after an edit. A line
    /// the edit left alone keeps its ending, wherever it moved; an edited line keeps the one it
    /// had; a new line gets the usual one. Lines are matched by a diff: the longest run of lines
    /// the two have in common, in order.
    pub fn carried(&self, old: &str, new: &str) -> LineEnds {
        if old == new {
            return self.clone();
        }
        let count = new.bytes().filter(|&b| b == b'\n').count();
        if self.each.iter().all(|&e| e == self.usual) {
            return LineEnds { each: vec![self.usual; count], usual: self.usual };
        }
        let a: Vec<&str> = old.split('\n').collect();
        let b: Vec<&str> = new.split('\n').collect();
        // the ending old line `i` had: the last line had none, so it gets the usual one
        let ending = |i: usize| if i + 1 < a.len() { self.of(i) } else { self.usual };
        let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let room = a.len().min(b.len()) - head;
        let tail = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count().min(room);
        let (a_end, b_end) = (a.len() - tail, b.len() - tail);
        // the old line each new line takes its ending from
        let mut from: Vec<Option<usize>> = (0..head).map(Some).collect();
        let mut same = common_lines(&a[head..a_end], &b[head..b_end]).unwrap_or_default();
        same.push((a_end - head, b_end - head)); // (the end of the middle)
        let (mut i, mut j) = (head, head);
        for (x, y) in same {
            let (x, y) = (head + x, head + y);
            // a changed stretch: its lines pair up with the old ones in its place, in order
            from.extend((j..y).map(|k| (i + k - j < x).then_some(i + k - j)));
            if x < a_end {
                from.push(Some(x));
            }
            (i, j) = (x + 1, y + 1);
        }
        from.extend((a_end..a.len()).map(Some));
        let each = from[..count].iter().map(|f| f.map_or(self.usual, ending)).collect();
        LineEnds { each, usual: self.usual }
    }
}

/// The most common ending, the first one in `each` when two are as common, \n when it is empty.
fn most_common(each: &[Ending]) -> Ending {
    let kinds = [Ending::Lf, Ending::CrLf, Ending::Cr];
    let count = |e: Ending| each.iter().filter(|&&x| x == e).count();
    let first = |e: Ending| each.iter().position(|&x| x == e).unwrap_or(usize::MAX);
    kinds
        .into_iter()
        .max_by_key(|&e| (count(e), std::cmp::Reverse(first(e))))
        .filter(|_| !each.is_empty())
        .unwrap_or_default()
}

/// The lines `a` and `b` have in common, as (index in a, index in b) pairs in order: a shortest
/// edit script (Myers' diff). None when more than DIFF_MAX lines are inserted and deleted.
fn common_lines(a: &[&str], b: &[&str]) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let most = (a.len() + b.len()).min(DIFF_MAX) as isize;
    let off = most + 1;
    // v[k + off]: the furthest x reached on diagonal k = x - y
    let mut v = vec![0isize; 2 * off as usize + 1];
    let mut trace: Vec<Vec<isize>> = vec![];
    for d in 0..=most {
        trace.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let down = k == -d || (k != d && v[(k - 1 + off) as usize] < v[(k + 1 + off) as usize]);
            let mut x = if down { v[(k + 1 + off) as usize] } else { v[(k - 1 + off) as usize] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                (x, y) = (x + 1, y + 1);
            }
            v[(k + off) as usize] = x;
            if x >= n && y >= m {
                return Some(backtrack(&trace, n, m, off));
            }
        }
    }
    None
}

/// The common lines along the path the diff found, walking back from the end.
fn backtrack(trace: &[Vec<isize>], n: isize, m: isize, off: isize) -> Vec<(usize, usize)> {
    let (mut x, mut y) = (n, m);
    let mut out = vec![];
    for (d, v) in trace.iter().enumerate().rev() {
        let (d, k) = (d as isize, x - y);
        let down = k == -d || (k != d && v[(k - 1 + off) as usize] < v[(k + 1 + off) as usize]);
        let prev_k = if down { k + 1 } else { k - 1 };
        let prev_x = v[(prev_k + off) as usize];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            (x, y) = (x - 1, y - 1);
            out.push((x as usize, y as usize));
        }
        (x, y) = (prev_x, prev_y);
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Ending::*;

    fn ends(each: &[Ending], usual: Ending) -> LineEnds {
        LineEnds { each: each.to_vec(), usual }
    }

    #[test]
    fn every_ending_is_read_and_written_back() {
        let file = "a\r\nb\nc\rd\r\re\n\r\nlast";
        let (text, e) = LineEnds::split(file);
        assert_eq!(text, "a\nb\nc\nd\n\ne\n\nlast");
        assert_eq!(e, ends(&[CrLf, Lf, Cr, Cr, Cr, Lf, CrLf], Cr)); // \r is the most common
        assert_eq!(e.join(&text), file);
        assert_eq!(LineEnds::split("x\r\n").1, ends(&[CrLf], CrLf));
        assert_eq!(LineEnds::split("no end").1, ends(&[], Lf));
        assert_eq!(LineEnds::split("a\nb\r\nc\r\nd\n").1.usual, Lf); // as common: the first one
    }

    #[test]
    fn any_mix_of_endings_splits_and_joins_back_exactly() {
        let mut seed = 0x853c_49e6_748f_ea9b_u64;
        let pieces = ["\r", "\n", "\r\n", "a", "é", "😀", " ", "\r\r", "\n\r"];
        for n in 0..2000 {
            let file: String = (0..n % 40)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    pieces[(seed >> 33) as usize % pieces.len()]
                })
                .collect();
            let (text, e) = LineEnds::split(&file);
            assert!(!text.contains('\r'));
            assert_eq!(e.each.len(), text.matches('\n').count());
            assert_eq!(e.join(&text), file, "{file:?}");
            assert_eq!(e.carried(&text, &text), e, "{file:?}");
        }
    }

    #[test]
    fn an_edit_keeps_the_endings_of_the_lines_it_did_not_touch() {
        let (old, e) = LineEnds::split("one\r\ntwo\nthree\rfour\r\nfive");
        // an edited line keeps its ending; a new one gets the usual (\r\n)
        let new = "one\nTWO\nthree\nfour\nfive";
        assert_eq!(e.join(new), "one\r\nTWO\nthree\rfour\r\nfive");
        let changed = e.carried(&old, "zero\none\ntwo\nthree!\nfour\nfive\nsix");
        assert_eq!(
            changed.join("zero\none\ntwo\nthree!\nfour\nfive\nsix"),
            "zero\r\none\r\ntwo\nthree!\rfour\r\nfive\r\nsix"
        );
        // a deleted line takes its ending along
        let fewer = e.carried(&old, "one\nthree\nfour\nfive");
        assert_eq!(fewer.join("one\nthree\nfour\nfive"), "one\r\nthree\rfour\r\nfive");
        // lines moved around keep theirs (a diff finds them)
        let moved = "four\none\ntwo\nthree\nfive";
        assert_eq!(e.carried(&old, moved).join(moved), "four\r\none\r\ntwo\nthree\rfive");
    }

    #[test]
    fn a_last_line_without_an_ending_stays_without_one() {
        let (old, e) = LineEnds::split("a\rb");
        assert_eq!(e.carried(&old, "a\nb!").join("a\nb!"), "a\rb!");
        // a line typed after it: it gets the usual ending, the new last line none
        assert_eq!(e.carried(&old, "a\nb\nc").join("a\nb\nc"), "a\rb\rc");
        let (old, e) = LineEnds::split("a\nb\r\n");
        assert_eq!(e.carried(&old, "a\nb\nc").join("a\nb\nc"), "a\nb\r\nc");
    }

    #[test]
    fn a_big_rewrite_still_keeps_every_line_s_ending() {
        let name =
            |i: usize, new: bool| if new && (100..900).contains(&i) { format!("new {i}") } else { format!("line {i}") };
        let with_ends =
            |new: bool| -> String { (0..1000).map(|i| format!("{}{}", name(i, new), ["\n", "\r\n"][i % 2])).collect() };
        let (old, e) = LineEnds::split(&with_ends(false));
        let new = LineEnds::split(&with_ends(true)).0;
        // more lines changed than the diff looks through: the changed lines pair up by place
        let (a, b): (Vec<&str>, Vec<&str>) = (old.split('\n').collect(), new.split('\n').collect());
        assert!(common_lines(&a[100..900], &b[100..900]).is_none());
        assert_eq!(e.carried(&old, &new).join(&new), with_ends(true));
    }
}
