//! Cell surface for the text side of the UI: styled cells, drawn into rows, sent as row diffs.

use std::collections::HashMap;
use std::fmt::Write;

use crate::editor::{Widths, glyph};
use crate::theme::Rgb;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Style {
    pub fn new(fg: impl Into<Option<Rgb>>, bg: impl Into<Option<Rgb>>) -> Style {
        Style { fg: fg.into(), bg: bg.into(), ..Style::default() }
    }

    pub fn fg(self, fg: impl Into<Option<Rgb>>) -> Style {
        Style { fg: fg.into(), ..self }
    }

    pub fn bg(self, bg: impl Into<Option<Rgb>>) -> Style {
        Style { bg: bg.into(), ..self }
    }

    pub fn bold(self, on: bool) -> Style {
        Style { bold: on, ..self }
    }

    pub fn italic(self, on: bool) -> Style {
        Style { italic: on, ..self }
    }

    pub fn underline(self, on: bool) -> Style {
        Style { underline: on, ..self }
    }

    pub fn strike(self, on: bool) -> Style {
        Style { strike: on, ..self }
    }
}

pub fn sgr(s: &Style, out: &mut String) {
    out.push_str("\x1b[0");
    for (on, code) in [(s.bold, ";1"), (s.italic, ";3"), (s.underline, ";4"), (s.strike, ";9")] {
        if on {
            out.push_str(code);
        }
    }
    if let Some([r, g, b]) = s.fg {
        let _ = write!(out, ";38;2;{r};{g};{b}");
    }
    if let Some([r, g, b]) = s.bg {
        let _ = write!(out, ";48;2;{r};{g};{b}");
    }
    out.push('m');
}

/// Second half of a double-width character.
pub const WIDE_TAIL: char = '\0';

pub type Cell = (char, Style);

/// A rectangle of cells at screen offset (x0, y0).
pub struct Surface {
    pub x0: i32,
    pub y0: i32,
    pub w: i32,
    pub h: i32,
    pub rows: Vec<Vec<Cell>>,
    /// (row, column) -> the rest of a character cluster drawn in that cell: an emoji's U+FE0F,
    /// skin tone, or the emoji joined to it. Empty for plain text.
    tails: HashMap<(usize, usize), String>,
}

impl Surface {
    pub fn new(x0: i32, y0: i32, width: i32, height: i32, fill: Style) -> Surface {
        let (w, h) = (width.max(0), height.max(0));
        Surface { x0, y0, w, h, rows: vec![vec![(' ', fill); w as usize]; h as usize], tails: HashMap::new() }
    }

    /// Draw text at (x, y) without going past column `clip` (default: right edge).
    /// Returns the column after the last cell drawn.
    pub fn put(&mut self, mut x: i32, y: i32, text: &str, style: Style, clip: Option<i32>) -> i32 {
        if !(0..self.h).contains(&y) {
            return x;
        }
        let right = clip.map_or(self.w, |c| c.min(self.w));
        let (row, tails) = (&mut self.rows[y as usize], &mut self.tails);
        let mut widths = Widths::default();
        let mut base: Option<usize> = None; // the cell of the cluster being drawn
        for mut ch in text.chars() {
            let (w, joins) = widths.next(ch);
            let w = w as i32;
            if joins {
                // the rest of a cluster goes with its first character, which it may widen to two cells
                let Some(bx) = base else { continue };
                if w > 0 {
                    if x + w > right {
                        base = None; // no room for the emoji form: the text form stays
                        continue;
                    }
                    break_wide(row, tails, y as usize, bx + 1, 1);
                    row[bx + 1] = (WIDE_TAIL, row[bx].1);
                    x += w;
                }
                tails.entry((y as usize, bx)).or_default().push(ch);
                continue;
            }
            base = None;
            if w == 0 {
                continue;
            }
            if ch == '\t' {
                for _ in 0..w {
                    if 0 <= x && x < right {
                        row[x as usize] = (' ', style);
                    }
                    x += 1;
                }
                continue;
            }
            if x + w > right {
                break;
            }
            ch = glyph(ch); // e.g. no-break space, control characters
            if x >= 0 {
                break_wide(row, tails, y as usize, x as usize, w as usize);
                tails.remove(&(y as usize, x as usize));
                row[x as usize] = (ch, style);
                if w == 2 {
                    row[x as usize + 1] = (WIDE_TAIL, style);
                }
                base = Some(x as usize);
            }
            x += w;
        }
        x
    }

    /// Like `put`, but text that doesn't fit before column `right` ends in "…" instead of
    /// being cut mid-word.
    pub fn put_fit(&mut self, x: i32, y: i32, text: &str, style: Style, right: i32) -> i32 {
        if x + crate::editor::text_width(text) as i32 <= right {
            return self.put(x, y, text, style, Some(right));
        }
        let mut end = self.put(x, y, text, style, Some(right - 1));
        // "word…", not "word …"
        while end > x.max(0) && (0..self.h).contains(&y) && self.rows[y as usize][(end - 1) as usize].0 == ' ' {
            end -= 1;
        }
        self.put(end, y, "…", style, Some(right))
    }

    pub fn fill(&mut self, x: i32, y: i32, width: i32, style: Style, ch: char) {
        if !(0..self.h).contains(&y) {
            return;
        }
        let (lo, hi) = (x.max(0), (x + width).min(self.w));
        let (row, tails) = (&mut self.rows[y as usize], &mut self.tails);
        if lo < hi {
            break_wide(row, tails, y as usize, lo as usize, 1);
            break_wide(row, tails, y as usize, (hi - 1) as usize, 1);
        }
        for i in lo..hi {
            row[i as usize] = (ch, style);
        }
        if !tails.is_empty() {
            tails.retain(|&(ty, tx), _| ty != y as usize || !(lo as usize..hi as usize).contains(&tx));
        }
    }

    /// Change the colours of existing cells (e.g. the match a search is on).
    pub fn restyle(&mut self, x: i32, y: i32, width: i32, fg: Rgb, bg: Rgb) {
        if !(0..self.h).contains(&y) {
            return;
        }
        let row = &mut self.rows[y as usize];
        for i in x.max(0)..(x + width).min(self.w) {
            (row[i as usize].1.fg, row[i as usize].1.bg) = (Some(fg), Some(bg));
        }
    }

    /// Change the background of existing cells (e.g. selection).
    pub fn restyle_bg(&mut self, x: i32, y: i32, width: i32, bg: Option<Rgb>) {
        if !(0..self.h).contains(&y) {
            return;
        }
        let row = &mut self.rows[y as usize];
        for i in x.max(0)..(x + width).min(self.w) {
            row[i as usize].1.bg = bg;
        }
    }

    /// The rows from `y` down, as a surface of their own where they are on the screen (what
    /// shows of a pane that something is drawn over).
    pub fn rows_from(mut self, y: i32) -> Surface {
        let y = y.clamp(0, self.h);
        let rows = self.rows.split_off(y as usize);
        let tails = self.tails.into_iter().filter(|((r, _), _)| *r >= y as usize);
        let tails = tails.map(|((r, c), t)| ((r - y as usize, c), t)).collect();
        Surface { x0: self.x0, y0: self.y0 + y, w: self.w, h: self.h - y, rows, tails }
    }

    pub fn encode_row(&self, y: usize) -> String {
        let mut out = String::new();
        let mut cur: Option<Style> = None;
        for (x, &(ch, st)) in self.rows[y].iter().enumerate() {
            if ch == WIDE_TAIL {
                continue;
            }
            if cur != Some(st) {
                sgr(&st, &mut out);
                cur = Some(st);
            }
            out.push(ch);
            if let Some(tail) = self.tails.get(&(y, x)) {
                out.push_str(tail);
            }
        }
        out
    }

    /// The characters of a row (wide tails left out), for tests and lookups.
    #[cfg(test)]
    pub fn row_text(&self, y: usize) -> String {
        let mut out = String::new();
        for (x, &(ch, _)) in self.rows[y].iter().enumerate() {
            if ch != WIDE_TAIL {
                out.push(ch);
                out.extend(self.tails.get(&(y, x)).map(String::as_str));
            }
        }
        out
    }
}

/// Overwriting half of a double-width character blanks its other half.
fn break_wide(row: &mut [Cell], tails: &mut HashMap<(usize, usize), String>, y: usize, x: usize, w: usize) {
    if x >= row.len() {
        return;
    }
    if row[x].0 == WIDE_TAIL && x > 0 {
        row[x - 1].0 = ' ';
        tails.remove(&(y, x - 1));
    }
    let end = x + w;
    if end < row.len() && row[end].0 == WIDE_TAIL {
        row[end].0 = ' ';
    }
}

/// Remembers what each row looked like and emits only rows that changed.
#[derive(Default)]
pub struct ScreenDiff {
    last: HashMap<(i32, i32, i32), String>,
}

impl ScreenDiff {
    pub fn invalidate(&mut self) {
        self.last.clear();
    }

    pub fn flush(&mut self, s: &Surface) -> Vec<u8> {
        let mut out = String::new();
        for y in 0..s.h {
            let key = (s.x0, s.y0 + y, s.w);
            let row = s.encode_row(y as usize);
            if self.last.get(&key) != Some(&row) {
                let _ = write!(out, "\x1b[{};{}H{row}", s.y0 + y + 1, s.x0 + 1);
                self.last.insert(key, row);
            }
        }
        if !out.is_empty() {
            out.push_str("\x1b[0m");
        }
        out.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Style = Style {
        fg: Some([200, 200, 200]),
        bg: Some([30, 30, 30]),
        bold: false,
        italic: false,
        underline: false,
        strike: false,
    };

    fn text(s: &Surface, y: usize) -> String {
        s.row_text(y)
    }

    #[test]
    fn rows_from_keeps_the_rows_where_they_are() {
        let mut s = Surface::new(3, 1, 4, 3, S);
        s.put(0, 0, "top", S, None);
        s.put(0, 2, "a👍🏽", S, None);
        let low = s.rows_from(2);
        assert_eq!((low.x0, low.y0, low.w, low.h), (3, 3, 4, 1));
        assert_eq!(text(&low, 0), "a👍🏽 ");
    }

    #[test]
    fn sgr_encodes_all_attributes() {
        let st = Style::new([1, 2, 3], [4, 5, 6]).bold(true).italic(true).underline(true).strike(true);
        let mut out = String::new();
        sgr(&st, &mut out);
        assert_eq!(out, "\x1b[0;1;3;4;9;38;2;1;2;3;48;2;4;5;6m");
        out.clear();
        sgr(&Style::default(), &mut out);
        assert_eq!(out, "\x1b[0m");
    }

    #[test]
    fn put_clips_and_returns_the_next_column() {
        let mut s = Surface::new(0, 0, 10, 2, S);
        assert_eq!(s.put(7, 0, "abcdef", S, None), 10);
        assert_eq!(text(&s, 0), "       abc");
        assert_eq!(s.put(0, 1, "abcdef", S, Some(3)), 3);
        assert_eq!(s.put(0, 5, "outside", S, None), 0); // off-surface rows are ignored
    }

    #[test]
    fn wide_characters_tabs_and_control_characters() {
        let mut s = Surface::new(0, 0, 10, 1, S);
        s.put(0, 0, "日\tx\x01 ", S, None);
        assert_eq!(text(&s, 0), "日    x\u{FFFD}  ");
        let mut s = Surface::new(0, 0, 3, 1, S);
        assert_eq!(s.put(0, 0, "a日", S, None), 3);
        assert_eq!(s.put(2, 0, "日", S, None), 2); // doesn't fit in the last cell: not drawn
    }

    #[test]
    fn emoji_sequences_are_one_cell_pair_sent_whole() {
        let mut s = Surface::new(0, 0, 10, 1, S);
        assert_eq!(s.put(0, 0, "❤\u{fe0f}👩\u{200d}💻x", S, None), 5);
        assert_eq!(text(&s, 0), "❤\u{fe0f}👩\u{200d}💻x     ");
        assert!(s.encode_row(0).contains("❤\u{fe0f}👩\u{200d}💻x"));
        // no room for the emoji form in the last cell: the text form is drawn
        let mut s = Surface::new(0, 0, 3, 1, S);
        assert_eq!(s.put(0, 0, "ab❤\u{fe0f}", S, None), 3);
        assert_eq!(text(&s, 0), "ab❤");
        // overwriting a cluster leaves nothing of it behind
        let mut s = Surface::new(0, 0, 4, 1, S);
        s.put(0, 0, "👍🏽", S, None);
        s.put(0, 0, "ok", S, None);
        assert_eq!(text(&s, 0), "ok  ");
        s.put(0, 0, "❤\u{fe0f}", S, None);
        s.fill(0, 0, 4, S, ' ');
        assert_eq!(s.encode_row(0).matches(' ').count(), 4);
    }

    #[test]
    fn overwriting_half_of_a_wide_character_blanks_the_other_half() {
        let mut s = Surface::new(0, 0, 6, 1, S);
        s.put(0, 0, "日本", S, None);
        s.put(1, 0, "x", S, None);
        assert_eq!(text(&s, 0), " x本  ");
        s.fill(2, 0, 1, S, '-');
        assert_eq!(text(&s, 0), " x-   ");
    }

    #[test]
    fn encode_row_only_switches_style_when_it_changes() {
        let mut s = Surface::new(0, 0, 4, 1, S);
        s.put(0, 0, "ab", S.bold(true), None);
        let row = s.encode_row(0);
        assert_eq!(row.matches("\x1b[").count(), 2);
        assert!(row.ends_with("  "));
    }

    #[test]
    fn put_fit_ends_long_text_with_an_ellipsis() {
        let mut s = Surface::new(0, 0, 10, 2, S);
        assert_eq!(s.put_fit(0, 0, "short", S, 10), 5);
        assert_eq!(s.put_fit(0, 1, "much too long", S, 10), 9);
        assert_eq!(text(&s, 1), "much too\u{2026} "); // no space before the ellipsis
        let mut s = Surface::new(0, 0, 6, 1, S);
        s.put_fit(0, 0, "日本語です", S, 6); // a wide character never straddles the ellipsis
        assert_eq!(text(&s, 0), "日本\u{2026} ");
    }

    #[test]
    fn restyle_keeps_characters() {
        let mut s = Surface::new(0, 0, 4, 1, S);
        s.put(0, 0, "abcd", S, None);
        s.restyle_bg(1, 0, 2, Some([9, 9, 9]));
        assert_eq!(text(&s, 0), "abcd");
        assert_eq!(s.rows[0][1].1.bg, Some([9, 9, 9]));
        assert_eq!(s.rows[0][3].1.bg, S.bg);
    }

    #[test]
    fn diff_sends_only_changed_rows_at_their_screen_position() {
        let mut d = ScreenDiff::default();
        let s = Surface::new(5, 2, 4, 3, S);
        let first = String::from_utf8(d.flush(&s)).unwrap();
        assert!(first.matches("\x1b[").count() >= 3 && first.contains("\x1b[3;6H"));
        assert!(d.flush(&s).is_empty()); // nothing changed
        let mut s2 = Surface::new(5, 2, 4, 3, S);
        s2.put(0, 1, "x", S, None);
        let out = String::from_utf8(d.flush(&s2)).unwrap();
        assert!(out.contains("\x1b[4;6H") && !out.contains("\x1b[3;6H"));
        d.invalidate();
        assert_eq!(String::from_utf8(d.flush(&s2)).unwrap().matches('H').count(), 3);
    }
}
