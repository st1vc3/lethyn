//! How many terminal cells text takes, as kitty, Ghostty and WezTerm lay it out (from the generated
//! width_table.rs). Kept apart from the editor so the README media tool draws text the same way.

use std::sync::LazyLock;

use crate::width_table::RANGES;

pub const TAB: usize = 4;

/// The kind of every code point (see width_table.rs), expanded from its ranges on first use: one
/// lookup per character, as `char_width` is on every path that lays text out.
static KINDS: LazyLock<Box<[u8]>> = LazyLock::new(|| {
    let mut kinds = vec![0; 0x110000].into_boxed_slice();
    for (i, &(first, kind)) in RANGES.iter().enumerate() {
        let end = RANGES.get(i + 1).map_or(0x110000, |r| r.0);
        kinds[first as usize..end as usize].fill(kind);
    }
    kinds
});

/// The cells `ch` takes on its own (a cluster may take fewer: see `Widths`).
pub fn char_width(ch: char) -> usize {
    match ch {
        ' '..='~' => 1,
        '\t' => TAB,
        _ => (KINDS[ch as usize] & 3) as usize,
    }
}

/// What the terminal is sent for `ch`: U+FFFD for a control or invisible format character (sent
/// raw, a bidi control reorders what the terminal shows), a space for other blank ones (e.g.
/// no-break space), else `ch` itself.
pub fn glyph(ch: char) -> char {
    match KINDS[ch as usize] >> 2 {
        0 => ch,
        1 => '\u{FFFD}',
        _ => ' ',
    }
}

/// Cell widths as the terminal lays text out. kitty, Ghostty and WezTerm size a whole character
/// cluster: an emoji sequence takes two cells however many characters it is made of (❤️ is ❤
/// plus U+FE0F, 👍🏽 a hand plus a skin tone, 👩‍💻 two emoji joined by U+200D, 🇯🇵 two letters).
/// Feed the characters of a text in order.
#[derive(Clone, Copy, Default)]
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
