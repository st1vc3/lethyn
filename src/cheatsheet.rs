//! The cheatsheet: every key, as a floating panel over the whole window. It shows while Esc is
//! held (or after F1) and is drawn as an image above the text, so the app stays visible, dimmed,
//! behind it.

use tiny_skia::{Color, FillRule, Pixmap, Stroke, Transform};

use crate::render::{Renderer, color, paint, rgb_f, rounded_rect, straight_rgba};
use crate::theme::{Rgb, Theme};

#[derive(Clone, Copy)]
pub struct Section {
    pub title: &'static str,
    pub rows: &'static [(&'static str, &'static str)],
}

const NAVIGATE: Section = Section {
    title: "Move around",
    rows: &[
        ("ctrl+p", "open or create a note"),
        ("ctrl+t", "search the text of every note"),
        ("ctrl+g", "graph (esc returns)"),
        ("ctrl+e", "file browser (esc returns)"),
        ("ctrl+enter", "follow the link under the cursor"),
        ("ctrl+alt+← →", "back / forward"),
        ("hold esc", "this sheet · F1 keeps it open"),
    ],
};

/// With vim on, the app's shortcuts are on cmd and ctrl belongs to vim.
const NAVIGATE_VIM: Section = Section {
    title: "Move around",
    rows: &[
        ("cmd+p", "open or create a note"),
        ("ctrl+t", "search the text of every note"),
        ("cmd+g", "graph (esc returns)"),
        ("cmd+e", "file browser (esc returns)"),
        ("gf  enter", "follow the link under the cursor"),
        ("cmd+[  cmd+]", "back / forward"),
        ("hold esc", "this sheet · F1 keeps it open"),
    ],
};

const FILES_VIM: Section = Section {
    title: "Notes and folders",
    rows: &[
        ("cmd+shift+n", "new note"),
        ("F2  :rename", "rename this note"),
        ("F4", "save this note as UTF-8"),
        ("a", "files: new note in the folder"),
        ("A", "files: new folder"),
        ("r", "files: rename note or folder"),
        ("d", "files: move to .trash"),
    ],
};

const EDITING_VIM: Section = Section {
    title: "Insert mode",
    rows: &[
        ("[[", "link to a note"),
        ("ctrl+f", "find in this note"),
        ("ctrl+z  ctrl+shift+z", "undo / redo"),
        ("ctrl+x  c  v", "cut / copy / paste"),
        ("tab  shift+tab", "indent / outdent"),
        ("F3  :view", "view: raw · live · side by side"),
        ("cmd+s  :w", "save (notes also autosave)"),
        ("ctrl+q  :q", "quit"),
    ],
};

const FILES: Section = Section {
    title: "Notes and folders",
    rows: &[
        ("ctrl+n", "new note"),
        ("F2", "rename this note"),
        ("F4", "save this note as UTF-8"),
        ("a", "files: new note in the folder"),
        ("A", "files: new folder"),
        ("r", "files: rename note or folder"),
        ("d", "files: move to .trash"),
    ],
};

const EDITING: Section = Section {
    title: "Editing",
    rows: &[
        ("[[", "link to a note"),
        ("ctrl+f", "find in this note"),
        ("ctrl+z  ctrl+shift+z", "undo / redo"),
        ("ctrl+x  c  v", "cut / copy / paste"),
        ("ctrl+a", "select all"),
        ("tab  shift+tab", "indent / outdent"),
        ("F3  ctrl+r", "view: raw · live · side by side"),
        ("ctrl+s", "save (notes also autosave)"),
    ],
};

const GRAPH: Section = Section {
    title: "Graph",
    rows: &[
        ("click  drag  scroll", "open · move · zoom"),
        ("f  l  c  r  a", "fit · labels · colours · reheat · grow"),
        ("+  -  arrows", "zoom · pan"),
        ("F5  F6", "picture / GIF recording"),
        ("drag a divider", "resize the panes"),
        ("ctrl+q", "quit"),
    ],
};

const VIM: Section = Section {
    title: "Vim (normal mode)",
    rows: &[
        ("i a o  I A O  R", "insert · type over · esc back to normal"),
        ("h j k l  w b e", "move"),
        ("0 ^ $  gg G", "line start / end · first / last line"),
        ("d c y + motion", "delete · change · yank (dw ciw y$)"),
        ("dd yy p P x", "line · put · delete a character"),
        ("u  ctrl+r  .", "undo / redo · repeat"),
        ("v  V", "visual · visual line"),
        ("/ ?  n N  * #", "search · the word under the cursor"),
        ("ma  'a  `a", "mark · back to its line / place"),
        ("qa q  @a  @@", "record a macro · play it · again"),
        ("gf  ctrl+o ctrl+i", "follow link · back / forward"),
        ("ctrl+w h j k l", "switch panes"),
        ("ctrl+e ctrl+y  ctrl+d ctrl+u", "scroll · half a page"),
        (":w :q :e :rename", "save · quit · open · rename"),
    ],
};

pub fn sections(vim: bool) -> Vec<&'static Section> {
    if vim {
        vec![&NAVIGATE_VIM, &FILES_VIM, &EDITING_VIM, &GRAPH, &VIM]
    } else {
        vec![&NAVIGATE, &FILES, &EDITING, &GRAPH]
    }
}

fn rgba(c: Rgb, a: f64) -> Color {
    let [r, g, b] = rgb_f(c);
    color([r, g, b, 255.0 * a], None)
}

/// Text widths, as the layout needs them: the renderer's, or in tests those of a made-up font.
pub trait Measure {
    fn width(&mut self, text: &str, px: f64) -> f64;
}

impl Measure for Renderer {
    fn width(&mut self, text: &str, px: f64) -> f64 {
        self.plain_width(text, px)
    }
}

/// The layout at text size `px`: columns of sections, and the panel size.
struct Layout {
    /// the sections on the sheet (in a window too small for every key, the first rows of them)
    secs: Vec<Section>,
    /// the header: the title, and beside it how to close the sheet (left out when it is too wide)
    title: bool,
    hint: bool,
    /// the note that some keys are left out, in lines (none when every key is on the sheet)
    note: Vec<String>,
    /// some text is wider than its column: the layout does not fit
    overflow: bool,
    px: f64,
    /// per column: the width of its key caps (descriptions start after it)
    key_ws: Vec<f64>,
    /// each description is under its keys rather than beside them
    stacked: bool,
    col_w: f64,
    gutter: f64,
    pad: f64,
    header: f64,
    columns: Vec<Vec<usize>>,
    /// per section, per row: the description's lines (more than one when it had to wrap)
    descs: Vec<Vec<Vec<String>>>,
    w: f64,
    h: f64,
}

/// The title's size and the space after a section, in units of the text size.
const TITLE: f64 = 1.45;
const SECTION_GAP: f64 = 1.4;
/// The space between a key cap and the description beside it, in units of the text size.
const BESIDE: f64 = 1.1;
/// The least room for a description beside its keys when it has to wrap there, in units of the
/// text size (some 16 characters, three words a line). With less, descriptions go under their
/// keys.
const MIN_BESIDE: f64 = 8.0;
/// The extra space between rows with their descriptions under their keys, likewise.
const STACKED_GAP: f64 = 0.4;

/// The smallest text size before keys are left out.
const MIN_PX: f64 = 7.0;
const HINTS: [&str; 2] = ["release Esc to close", "press any key to close"];
const MORE: &str = "more keys in a bigger window";

/// A text size on the half pixel, the steps text is measured and drawn in.
fn half(px: f64) -> f64 {
    (px * 2.0 + 0.5).floor() / 2.0
}

/// The first `n` rows of `secs`, in their sections.
fn first_rows(secs: &[&Section], mut n: usize) -> Vec<Section> {
    let mut out = vec![];
    for s in secs {
        let k = n.min(s.rows.len());
        if k > 0 {
            out.push(Section { title: s.title, rows: &s.rows[..k] });
        }
        n -= k;
    }
    out
}

fn line_h(px: f64) -> f64 {
    px * 1.8
}

/// The extra height of each wrapped line of a description.
fn wrap_h(px: f64) -> f64 {
    px * 1.3
}

/// A section's height, with its descriptions beside or under (`stacked`) their keys.
fn section_h(descs: &[Vec<String>], px: f64, stacked: bool) -> f64 {
    let below: usize = descs.iter().map(|d| below(d, stacked)).sum();
    let gaps = if stacked { px * STACKED_GAP * descs.len() as f64 } else { 0.0 };
    line_h(px) * (descs.len() as f64 + 1.0) + wrap_h(px) * below as f64 + px * SECTION_GAP + gaps
}

/// The lines of a row's description below the line of its keys.
fn below(desc: &[String], stacked: bool) -> usize {
    if stacked { desc.len() } else { desc.len().saturating_sub(1) }
}

/// The height of a row: its keys, and the lines of its description below them. Rows of keys
/// with their descriptions under them are a little further apart, so that each reads as one.
fn row_h(desc: &[String], px: f64, stacked: bool) -> f64 {
    line_h(px) + below(desc, stacked) as f64 * wrap_h(px) + if stacked { px * STACKED_GAP } else { 0.0 }
}

/// Greedy word wrap to `width` pixels (a word wider than that gets a line of its own).
fn wrap_words(r: &mut dyn Measure, text: &str, px: f64, width: f64) -> Vec<String> {
    let mut lines: Vec<String> = vec![];
    for word in text.split(' ') {
        match lines.last_mut() {
            Some(line) if r.width(&format!("{line} {word}"), px) <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

/// The layout that fits `max_w` x `max_h`, if any at this text size (else the shortest one).
/// As many columns as fit at full width; when that is too tall, more and narrower columns with
/// the descriptions wrapped. `hint`: the header has how to close the sheet beside the title.
/// `stacked`: the descriptions under their keys, or beside them; None: as reads best.
fn layout(
    r: &mut dyn Measure,
    secs: &[&Section],
    px: f64,
    (max_w, max_h): (f64, f64),
    hint: bool,
    stacked: Option<bool>,
) -> Layout {
    let cap = px * 0.55; // padding inside a key cap
    let key_w = secs.iter().flat_map(|s| s.rows).map(|(k, _)| r.width(k, px)).fold(0.0, f64::max) + 2.0 * cap;
    let desc_w = secs.iter().flat_map(|s| s.rows).map(|(_, d)| r.width(d, px)).fold(0.0, f64::max);
    let title_w = secs.iter().map(|s| r.width(s.title, px)).fold(0.0, f64::max);
    let natural = (key_w + px * BESIDE + desc_w).max(title_w);
    let (gutter, pad) = (px * 2.6, px * 2.0);
    let most = secs.len().min(3);
    let fit = (((max_w - 2.0 * pad + gutter) / (natural + gutter)).floor() as usize).clamp(1, most);
    let mut best: Option<Layout> = None;
    let share = |n: usize| (max_w - 2.0 * pad - (n - 1) as f64 * gutter) / n as f64;
    for n in fit..=most {
        // one column narrower than its natural width wraps its descriptions
        let col_w = if n == fit { natural.min(share(n)) } else { share(n) };
        if col_w < title_w {
            break;
        }
        let l = arrange(r, secs, px, n, col_w, key_w, (gutter, pad), hint, stacked);
        // too narrow for a few words next to a column's keys: more columns won't help
        if n > fit && l.key_ws.iter().fold(f64::INFINITY, |a, &b| a.min(b)) > col_w - px * BESIDE - px * 7.0 {
            break;
        }
        let fits = l.h <= max_h;
        if best.as_ref().is_none_or(|b| l.h < b.h) {
            best = Some(l);
        }
        if fits {
            break;
        }
    }
    best.unwrap_or_else(|| arrange(r, secs, px, fit, natural.min(share(fit)), key_w, (gutter, pad), hint, stacked))
}

/// Sections in `n` columns of width `col_w`, with the descriptions under their keys (`stacked`)
/// or beside them; None: beside them, unless a description would wrap there into fewer than
/// MIN_BESIDE text sizes (a few words a line).
#[allow(clippy::too_many_arguments)]
fn arrange(
    r: &mut dyn Measure,
    secs: &[&Section],
    px: f64,
    n: usize,
    col_w: f64,
    key_w: f64,
    (gutter, pad): (f64, f64),
    hint: bool,
    stacked: Option<bool>,
) -> Layout {
    let cap = px * 0.55;
    let wrap = |r: &mut dyn Measure, s: &Section, width: f64| -> Vec<Vec<String>> {
        s.rows.iter().map(|(_, d)| wrap_words(r, d, px, width)).collect()
    };
    let mut descs: Vec<Vec<Vec<String>>> = secs.iter().map(|s| wrap(r, s, col_w - key_w - px * BESIDE)).collect();
    let mut columns = fill(&descs.iter().map(|d| section_h(d, px, false)).collect::<Vec<_>>(), n);
    // Each column's keys only need room for its own key caps: rewrap with the space that frees
    // (descriptions only get shorter, so the columns still fit).
    let key_widths = |r: &mut dyn Measure, columns: &[Vec<usize>]| -> Vec<f64> {
        let cap_w =
            |r: &mut dyn Measure, i: usize| secs[i].rows.iter().map(|(k, _)| r.width(k, px)).fold(0.0, f64::max);
        columns.iter().map(|c| c.iter().map(|&i| cap_w(r, i)).fold(0.0, f64::max) + 2.0 * cap).collect()
    };
    let mut key_ws = key_widths(r, &columns);
    let mut cramped = false;
    for (column, &kw) in columns.iter().zip(&key_ws) {
        for &i in column {
            descs[i] = wrap(r, secs[i], col_w - kw - px * BESIDE);
            cramped |= col_w - kw - px * BESIDE < px * MIN_BESIDE && descs[i].iter().any(|d| d.len() > 1);
        }
    }
    // under their keys, every description in the column's full width
    let stacked = stacked.unwrap_or(cramped);
    if stacked {
        descs = secs.iter().map(|s| wrap(r, s, col_w - cap)).collect();
        columns = fill(&descs.iter().map(|d| section_h(d, px, true)).collect::<Vec<_>>(), n);
        key_ws = key_widths(r, &columns);
    }
    let heights: Vec<f64> = descs.iter().map(|d| section_h(d, px, stacked)).collect();
    // the gap after a column's last section (and row) is not part of the panel
    let last_gap = SECTION_GAP * px + if stacked { STACKED_GAP * px } else { 0.0 };
    let tallest = columns.iter().map(|c| c.iter().map(|&i| heights[i]).sum::<f64>()).fold(0.0, f64::max) - last_gap;
    let header = pad + TITLE * px + px * 1.2;
    let cols = columns.len() as f64;
    // at least as wide as the title and the hint beside it
    let hint_w = if hint { px * 2.0 + HINTS.iter().map(|h| r.width(h, px)).fold(0.0, f64::max) } else { 0.0 };
    let head_w = r.width("Keys", half(px * TITLE)) + hint_w;
    let w = (cols * col_w + (cols - 1.0) * gutter).max(head_w) + 2.0 * pad;
    let h = header + tallest + pad * 0.8;
    // a word too long for its line, or a title or key cap wider than its column
    let mut overflow = false;
    for (column, &kw) in columns.iter().zip(&key_ws) {
        for &i in column {
            let widest = descs[i].iter().flatten().map(|line| r.width(line, px)).fold(0.0, f64::max);
            let desc_x = if stacked { cap } else { kw + px * BESIDE };
            overflow |= r.width(secs[i].title, px) > col_w || kw > col_w || desc_x + widest > col_w;
        }
    }
    let secs = secs.iter().map(|&&s| s).collect();
    let note = vec![];
    Layout {
        secs,
        title: true,
        hint,
        note,
        overflow,
        px,
        key_ws,
        stacked,
        col_w,
        gutter,
        pad,
        header,
        columns,
        descs,
        w,
        h,
    }
}

/// Sections of heights `heights` in `n` columns, in order: the next column starts when this one
/// would pass an even share.
fn fill(heights: &[f64], n: usize) -> Vec<Vec<usize>> {
    let target = heights.iter().sum::<f64>() / n as f64;
    let mut columns: Vec<Vec<usize>> = vec![vec![]];
    let mut col_h = 0.0;
    for (i, &h) in heights.iter().enumerate() {
        let left = heights.len() - i;
        if !columns.last().unwrap().is_empty()
            && columns.len() < n
            && (col_h + h > target * 1.1 || left < n - columns.len() + 1)
        {
            columns.push(vec![]);
            col_h = 0.0;
        }
        columns.last_mut().unwrap().push(i);
        col_h += h;
    }
    columns
}

/// The layout for a `w` x `h` window: full-size text if it fits, else smaller (down to 7 px),
/// and in a window too small for that, as many keys as fit and a note that there are more. When
/// not one fits, the note alone; when not even that does, None: the window only dims.
///
/// Descriptions go beside or under their keys as reads best at the text size (see `arrange`),
/// and under them also when that shows more keys (never beside them in a few words a line):
/// every key in smaller text before any is left out.
fn fit(r: &mut dyn Measure, secs: &[&Section], w: f64, h: f64, dpr: f64) -> Option<Layout> {
    let fits = |l: &Layout| l.w <= w * 0.96 && l.h <= h * 0.94 && !l.overflow;
    // a small window: smaller text rather than a cut-off sheet
    let sizes: Vec<f64> =
        std::iter::successors(Some(half(13.0 * dpr).max(MIN_PX)), |&px| (px > MIN_PX).then_some(px - 0.5)).collect();
    for stacked in [None, Some(true)] {
        for &px in &sizes {
            let l = layout(r, secs, px, (w * 0.94, h * 0.94), true, stacked);
            if fits(&l) {
                return Some(l);
            }
        }
    }
    let px = MIN_PX;
    // the note, in as many lines as the window's width takes
    let pad = px * 2.0;
    let room = w * 0.96 - 2.0 * pad;
    let note = wrap_words(r, MORE, px, room);
    let note_w = note.iter().map(|line| r.width(line, px)).fold(0.0, f64::max);
    let note_h = line_h(px) + (note.len() - 1) as f64 * wrap_h(px); // its lines as close as a description's
    // The keys that fit: the first rows in order, or the first rows of each of the first sections
    // (which fills the columns of a wide, low window), whichever shows the most. Without the hint
    // beside the title when that is what makes the sheet too wide.
    let total: usize = secs.iter().map(|s| s.rows.len()).sum();
    let longest = secs.iter().map(|s| s.rows.len()).max().unwrap_or(0);
    let mut parts: Vec<Vec<Section>> = (1..total).rev().map(|n| first_rows(secs, n)).collect();
    for m in 1..=secs.len() {
        for k in 1..=longest {
            parts.push(
                secs[..m].iter().map(|s| Section { title: s.title, rows: &s.rows[..k.min(s.rows.len())] }).collect(),
            );
        }
    }
    let rows = |part: &[Section]| part.iter().map(|s| s.rows.len()).sum::<usize>();
    for hint in [true, false] {
        let mut best: Option<Layout> = None;
        for part in &parts {
            let n = rows(part);
            if n >= total || best.as_ref().is_some_and(|b| n <= rows(&b.secs)) {
                continue;
            }
            for stacked in [None, Some(true)] {
                let mut l =
                    layout(r, &part.iter().collect::<Vec<_>>(), px, (w * 0.94, h * 0.94 - note_h), hint, stacked);
                l.overflow |= note_w > room;
                l.w = l.w.max(note_w + 2.0 * l.pad);
                l.h += note_h;
                l.note.clone_from(&note);
                if fits(&l) {
                    best = Some(l);
                    break;
                }
            }
        }
        if best.is_some() {
            return best;
        }
    }
    // no key fits: the note alone
    let l = Layout {
        secs: vec![],
        title: false,
        hint: false,
        note,
        overflow: note_w > room,
        px,
        key_ws: vec![],
        stacked: false,
        col_w: 0.0,
        gutter: 0.0,
        pad,
        header: pad,
        columns: vec![],
        descs: vec![],
        w: note_w + 2.0 * pad,
        h: pad + note_h + pad * 0.8,
    };
    fits(&l).then_some(l)
}

/// What the panel shows, in the colours of the theme.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ink {
    Title,
    Muted,
    Key,
    Desc,
}

/// Something drawn on the panel: text on a baseline, or a key cap.
#[derive(Debug)]
enum Mark<'a> {
    Text { text: &'a str, x: f64, y: f64, px: f64, ink: Ink },
    Cap { x: f64, y: f64, w: f64, h: f64 },
}

/// Where the panel of layout `l` goes in a `w` x `h` window (x, y), and what is drawn on it.
fn marks<'a>(r: &mut Renderer, l: &'a Layout, w: f64, h: f64, held: bool) -> ((f64, f64), Vec<Mark<'a>>) {
    let (x0, y0) = (((w - l.w) / 2.0).max(0.0), ((h - l.h) / 2.0).max(0.0));
    let mut out = vec![];
    // Header: title, and how to close.
    let baseline = y0 + l.pad + l.px * TITLE * 0.8;
    if l.title {
        // on the half pixel, as measured
        out.push(Mark::Text { text: "Keys", x: x0 + l.pad, y: baseline, px: half(l.px * TITLE), ink: Ink::Title });
    }
    if l.hint {
        let hint = HINTS[usize::from(!held)];
        let x = x0 + l.w - l.pad - r.text_width(hint, l.px);
        out.push(Mark::Text { text: hint, x, y: baseline, px: l.px, ink: Ink::Muted });
    }
    let cap = l.px * 0.55;
    for (c, column) in l.columns.iter().enumerate() {
        let cx = x0 + l.pad + c as f64 * (l.col_w + l.gutter);
        let mut y = y0 + l.header;
        for &i in column {
            let s = &l.secs[i];
            out.push(Mark::Text { text: s.title, x: cx, y: y + l.px, px: l.px, ink: Ink::Title });
            y += line_h(l.px);
            for ((key, _), desc) in s.rows.iter().zip(&l.descs[i]) {
                let cap_h = l.px * 1.45;
                let top = y + (line_h(l.px) - cap_h) / 2.0;
                out.push(Mark::Cap { x: cx, y: top, w: r.text_width(key, l.px) + 2.0 * cap, h: cap_h });
                let text_y = top + cap_h / 2.0 + l.px * 0.36;
                out.push(Mark::Text { text: key, x: cx + cap, y: text_y, px: l.px, ink: Ink::Key });
                // beside the keys, or under them in line with the key's text
                let (x, first) = if l.stacked { (cx + cap, 1.0) } else { (cx + l.key_ws[c] + l.px * BESIDE, 0.0) };
                for (k, line) in desc.iter().enumerate() {
                    let y = text_y + (first + k as f64) * wrap_h(l.px);
                    out.push(Mark::Text { text: line, x, y, px: l.px, ink: Ink::Desc });
                }
                y += row_h(desc, l.px, l.stacked);
            }
            y += l.px * SECTION_GAP;
        }
    }
    // the note that there are more keys, at the bottom
    for (k, line) in l.note.iter().enumerate() {
        let above = (l.note.len() - 1 - k) as f64 * wrap_h(l.px);
        let y = y0 + l.h - l.pad * 0.8 - (line_h(l.px) - l.px) / 2.0 - above;
        out.push(Mark::Text { text: line, x: x0 + l.pad, y, px: l.px, ink: Ink::Muted });
    }
    ((x0, y0), out)
}

/// The cheatsheet over a `w` x `h` pixel window, as straight-alpha RGBA.
#[allow(clippy::too_many_arguments)]
pub fn render(r: &mut Renderer, t: &Theme, w: u32, h: u32, dpr: f64, vim: bool, held: bool) -> Vec<u8> {
    let (w, h) = (w.max(1), h.max(1));
    let Some(mut pm) = Pixmap::new(w, h) else { return vec![] };
    let (wf, hf) = (w as f64, h as f64);
    // The app behind, dimmed: what a terminal can do instead of a frosted blur of its text.
    pm.fill(rgba([8, 8, 10], 0.62));
    let Some(l) = fit(r, &sections(vim), wf, hf, dpr) else { return straight_rgba(&pm) };
    let ((x0, y0), marks) = marks(r, &l, wf, hf, held);
    let radius = (12.0 * dpr).min(l.w / 2.0).min(l.h / 2.0) as f32;
    if let Some(shadow) = rounded_rect(x0 as f32, (y0 + 6.0 * dpr) as f32, l.w as f32, l.h as f32, radius) {
        Renderer::glow(&mut pm, &shadow, None, rgba([0, 0, 0], 0.55), 18.0 * dpr);
    }
    if let Some(panel) = rounded_rect(x0 as f32, y0 as f32, l.w as f32, l.h as f32, radius) {
        pm.fill_path(&panel, &paint(rgba(t.panel, 1.0)), FillRule::Winding, Transform::identity(), None);
        let edge = Stroke { width: dpr as f32, ..Stroke::default() };
        pm.stroke_path(&panel, &paint(rgba(t.divider, 0.9)), &edge, Transform::identity(), None);
    }
    for mark in marks {
        match mark {
            Mark::Cap { x, y, w, h } => {
                if let Some(keycap) = rounded_rect(x as f32, y as f32, w as f32, h as f32, (4.0 * dpr) as f32) {
                    let fill = paint(rgba(t.panel_highlight, 0.6));
                    pm.fill_path(&keycap, &fill, FillRule::Winding, Transform::identity(), None);
                }
            }
            Mark::Text { text, x, y, px, ink } => {
                let ink = match ink {
                    Ink::Title => rgba(t.accent, 1.0),
                    Ink::Muted => rgba(t.muted, 1.0),
                    Ink::Key => rgba(t.foreground, 1.0),
                    Ink::Desc => rgba(t.foreground, 0.72),
                };
                r.draw_text(&mut pm, text, x, y, px, ink);
            }
        }
    }
    straight_rgba(&pm)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn sheet_fits_wide_and_narrow_windows() {
        let t = Theme::default();
        let mut r = Renderer::new(Arc::new(t.clone()));
        // (w, h, vim, roomy): in a roomy window every key fits with any font; in a tight one that
        // depends on the font (Linux draws wider glyphs than macOS), so either every key fits or
        // the sheet says that some were left out
        for (w, h, vim, roomy) in [
            (1600, 1000, true, true),
            (900, 1400, false, true),
            (500, 400, false, true),
            (500, 400, true, false),
            (380, 620, true, false),
        ] {
            let secs = sections(vim);
            let l = fit(&mut r, &secs, w as f64, h as f64, 1.0).unwrap();
            assert!(l.w <= w as f64 && l.h <= h as f64, "{w}x{h}: panel {}x{}", l.w, l.h);
            let placed: usize = l.columns.iter().map(Vec::len).sum();
            assert_eq!((placed, l.hint), (secs.len(), true), "{w}x{h}"); // every section is on the sheet
            let all = l.secs.iter().map(|s| s.rows.len()).sum::<usize>() == secs.iter().map(|s| s.rows.len()).sum();
            assert!(all == l.note.is_empty() && (all || !roomy), "{w}x{h} {vim}: {:?}", l.note);
        }
    }

    #[test]
    fn a_window_too_small_for_every_key_shows_the_first_ones_and_says_so() {
        let t = Theme::default();
        let mut r = Renderer::new(Arc::new(t.clone()));
        // cells of 10 x 20 pixels: 30 x 10, 15 x 30, 80 x 6 cells
        for (w, h) in [(300, 200), (150, 600), (800, 120)] {
            for vim in [false, true] {
                let l = fit(&mut r, &sections(vim), w as f64, h as f64, 1.0).unwrap();
                assert!(l.w <= w as f64 && l.h <= h as f64, "{w}x{h}: panel {}x{}", l.w, l.h);
                assert!(!l.note.is_empty() && l.px == MIN_PX, "{w}x{h}: {} px", l.px);
                // the first rows of sections, in order
                let all = sections(vim);
                for (i, s) in l.secs.iter().enumerate() {
                    assert!(s.title == all[i].title && all[i].rows.starts_with(s.rows), "{w}x{h}");
                }
                let shown: usize = l.secs.iter().map(|s| s.rows.len()).sum();
                assert!(0 < shown && shown < all.iter().map(|s| s.rows.len()).sum(), "{w}x{h}");
            }
        }
        // text sizes are on the half pixel, as measured and drawn
        let l = fit(&mut r, &sections(false), 600.0, 360.0, 1.0).unwrap();
        assert_eq!((l.px * 2.0).fract(), 0.0);
    }

    /// Every window, down to a cell: the panel stays inside it, and everything on the panel inside
    /// the panel (no text cut off at an edge). Smaller, it shows fewer keys, then only the note
    /// that there are more, then nothing (the window only dims).
    #[test]
    fn the_sheet_never_leaves_the_window_at_any_size() {
        let t = Theme::default();
        let mut r = Renderer::new(Arc::new(t.clone()));
        let (mut kinds, mut checked) = (std::collections::BTreeSet::new(), 0);
        for (dpr, cw, ch) in [(1.0, 10, 20), (2.0, 16, 34)] {
            for cols in 1..=24 {
                for rows in 1..=8 {
                    let vim = (cols + rows) % 2 == 0;
                    let (w, h) = ((cols * cw) as f64, (rows * ch) as f64);
                    let Some(l) = fit(&mut r, &sections(vim), w, h, dpr) else {
                        kinds.insert("nothing");
                        continue;
                    };
                    kinds.insert(if l.secs.is_empty() { "note" } else { "keys" });
                    let ((x0, y0), marks) = marks(&mut r, &l, w, h, true);
                    let at = format!("{cols}x{rows} cells at {dpr}x, vim {vim}");
                    assert!(x0 >= 0.0 && y0 >= 0.0 && x0 + l.w <= w && y0 + l.h <= h, "{at}: panel");
                    let mut title_end = 0.0;
                    for m in &marks {
                        let (x, y, right, bottom) = match *m {
                            Mark::Text { text, x, y, px, .. } => {
                                let right = x + r.text_width(text, px);
                                if text == "Keys" {
                                    title_end = right;
                                }
                                if HINTS.contains(&text) {
                                    assert!(x > title_end, "{at}: the hint runs into the title");
                                }
                                (x, y - px, right, y + px * 0.3)
                            }
                            Mark::Cap { x, y, w, h } => (x, y, x + w, y + h),
                        };
                        let inside = x >= x0 && y >= y0 && right <= x0 + l.w && bottom <= y0 + l.h;
                        assert!(inside, "{at}: {m:?} leaves the panel {x0} {y0} {} {}", l.w, l.h);
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked > 0 && kinds.len() == 3, "{kinds:?}");
        // where nothing fits, the window only dims
        let rgba = render(&mut r, &t, 10, 20, 1.0, false, true);
        assert!(rgba.chunks(4).all(|p| p == &rgba[..4]));
    }

    /// Text that is n characters wide is 0.6 n times its size: a font that is the same everywhere,
    /// so that both versions lay the sheet out alike to the last pixel.
    struct Mono;

    impl Measure for Mono {
        fn width(&mut self, text: &str, px: f64) -> f64 {
            text.chars().count() as f64 * px * 0.6
        }
    }

    /// The layout as a line of text, to compare with the Python version's.
    fn summary(l: Option<Layout>) -> String {
        let Some(l) = l else { return "nothing".into() };
        let rows: Vec<String> = l.secs.iter().map(|s| s.rows.len().to_string()).collect();
        let wrapped: usize = l.descs.iter().flatten().map(|d| d.len() - 1).sum();
        let keys =
            if rows.is_empty() { "no keys".to_string() } else { format!("rows {} in {:?}", rows.join(" "), l.columns) };
        format!(
            "{} px, {}{}{keys}, {} wrapped, {}note {:?}, {:.2} x {:.2}",
            l.px,
            if l.title { "title, " } else { "" },
            if l.hint { "hint, " } else { "" },
            wrapped,
            if l.stacked { "stacked, " } else { "" },
            l.note,
            l.w,
            l.h
        )
    }

    /// The Python version's tests check their layouts against the same table. After a change to
    /// the layout, LETHYN_WRITE_LAYOUTS=1 rewrites it: copy it to the Python version's tests.
    #[test]
    fn the_sheet_is_laid_out_as_in_the_python_version() {
        let expected = include_str!("../tests/cheatsheet_layouts.txt");
        let mut got = String::new();
        for (w, h, dpr, vim) in LAYOUT_CASES {
            let l = fit(&mut Mono, &sections(vim), w, h, dpr);
            got += &format!("{w}x{h} {dpr} {vim}: {}\n", summary(l));
        }
        if std::env::var_os("LETHYN_WRITE_LAYOUTS").is_some() {
            std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cheatsheet_layouts.txt"), &got).unwrap();
        }
        assert_eq!(got, expected);
    }

    /// Window sizes (pixels), device pixel ratio and vim mode the two versions are compared at.
    const LAYOUT_CASES: [(f64, f64, f64, bool); 26] = [
        (1600.0, 1000.0, 1.0, false),
        (1600.0, 1000.0, 1.0, true),
        (3200.0, 2000.0, 2.0, true),
        (900.0, 1400.0, 1.0, false),
        (500.0, 400.0, 1.0, true),
        (600.0, 360.0, 1.0, false),
        (300.0, 200.0, 1.0, false),
        (150.0, 600.0, 1.0, true),
        (800.0, 120.0, 1.0, false),
        (200.0, 120.0, 1.0, false),
        (160.0, 100.0, 1.0, true),
        (140.0, 100.0, 1.0, false),
        (120.0, 80.0, 1.0, false),
        (100.0, 80.0, 1.0, true),
        (80.0, 60.0, 1.0, false),
        (60.0, 40.0, 1.0, false),
        (20.0, 20.0, 1.0, false),
        (10.0, 20.0, 1.0, true),
        // narrow and tall: 12 x 30, 16 x 36, 20 x 40 and 30 x 60 cells of 10 x 20 pixels, and of 20 x 40
        (120.0, 600.0, 1.0, false),
        (120.0, 600.0, 1.0, true),
        (160.0, 720.0, 1.0, false),
        (200.0, 800.0, 1.0, true),
        (300.0, 1200.0, 1.0, false),
        (240.0, 1200.0, 2.0, false),
        (400.0, 1600.0, 2.0, true),
        (600.0, 2400.0, 2.0, true),
    ];

    /// In a narrow window, descriptions that would wrap into a few words a line beside their keys
    /// go under them instead: in line with the key's text, below its cap, and the next key after
    /// them.
    #[test]
    fn a_narrow_window_puts_descriptions_under_their_keys() {
        let mut r = Renderer::new(Arc::new(Theme::default()));
        // 12 x 30, 16 x 30 and 20 x 40 cells of 10 x 20 pixels, and of 20 x 40
        let (one, two) = (20.0 / 17.0, 40.0 / 17.0);
        let windows = [(120.0, 600.0, one), (160.0, 600.0, one), (200.0, 800.0, one), (240.0, 1200.0, two)];
        for (w, h, dpr) in windows.into_iter().chain([(320.0, 1200.0, two), (400.0, 1600.0, two)]) {
            for vim in [false, true] {
                let l = fit(&mut r, &sections(vim), w, h, dpr).unwrap();
                let at = format!("{w}x{h} at {dpr}, vim {vim}");
                // 12 x 30 cells leave room beside the keys for a word or two, with any font
                assert!(l.stacked || w > 120.0, "{at}");
                if !l.stacked {
                    for (column, &kw) in l.columns.iter().zip(&l.key_ws) {
                        let room = l.col_w - kw - l.px * BESIDE;
                        let wraps = column.iter().any(|&i| l.descs[i].iter().any(|d| d.len() > 1));
                        assert!(!wraps || room >= l.px * MIN_BESIDE, "{at}: {} px of room", room / l.px);
                    }
                    continue;
                }
                let (_, marks) = marks(&mut r, &l, w, h, true);
                let (mut cap, mut last) = (None, f64::NEG_INFINITY);
                for m in &marks {
                    match *m {
                        Mark::Cap { x, y, h, .. } => {
                            assert!(y > last + l.px * 0.3, "{at}: {m:?} runs into the description above");
                            cap = Some((x, y + h));
                        }
                        Mark::Text { x, y, px, ink: Ink::Desc, .. } => {
                            let (cap_x, cap_bottom) = cap.unwrap();
                            assert!((x - (cap_x + px * 0.55)).abs() < 1e-9, "{at}: {m:?} is not in line with its key");
                            assert!(y - px * 0.75 > cap_bottom && y > last, "{at}: {m:?} is not under its key");
                            last = y;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    #[test]
    fn sheet_dims_the_window_and_draws_an_opaque_panel() {
        let t = Theme::default();
        let mut r = Renderer::new(Arc::new(t.clone()));
        let rgba = render(&mut r, &t, 1200, 800, 1.0, false, true);
        assert_eq!(rgba.len(), 1200 * 800 * 4);
        let px = |x: usize, y: usize| &rgba[(y * 1200 + x) * 4..][..4];
        assert!(px(2, 2)[3] > 100 && px(2, 2)[3] < 255); // the corner: a translucent scrim
        assert_eq!(px(600, 400)[3], 255); // the centre: the panel
    }

    #[test]
    fn vim_keys_only_with_vim_and_then_the_app_is_on_cmd() {
        let keys = |vim| sections(vim).iter().flat_map(|s| s.rows.iter().map(|r| r.0)).collect::<Vec<_>>().join(" ");
        assert!(!sections(false).iter().any(|s| s.title.starts_with("Vim")));
        assert!(sections(true).iter().any(|s| s.title.starts_with("Vim")));
        assert!(keys(false).contains("ctrl+p") && !keys(false).contains("cmd+"));
        assert!(keys(true).contains("cmd+p") && !keys(true).contains("ctrl+p") && !keys(true).contains("ctrl+g"));
    }

    #[test]
    fn a_small_window_wraps_descriptions_before_shrinking_the_text() {
        let mut r = Renderer::new(Arc::new(Theme::default()));
        let l = fit(&mut r, &sections(false), 500.0, 400.0, 1.0).unwrap();
        assert!(l.columns.len() > 1 && l.px > MIN_PX, "{} {:?}", l.px, l.columns); // readable, in columns
        assert!(l.descs.iter().flatten().any(|d| d.len() > 1)); // by wrapping some descriptions
        let big = fit(&mut r, &sections(false), 1600.0, 1000.0, 1.0).unwrap();
        assert!(big.descs.iter().flatten().all(|d| d.len() == 1)); // a large window doesn't wrap
    }

    #[test]
    fn the_sheet_is_measured_as_in_the_python_version() {
        // The exact layout depends on the system font (the two versions were compared on many
        // sizes with the same font); what makes them agree must hold with any font: text sizes
        // on the half pixel, no kerning, and a space between fallback glyphs in the main font.
        let mut r = Renderer::new(Arc::new(Theme::default()));
        let l = fit(&mut r, &sections(false), 600.0, 360.0, 1.0).unwrap(); // 60 x 18 cells of 10 x 20 pixels
        assert_eq!(((l.px * 2.0).fract(), &l.columns), (0.0, &vec![vec![0, 1], vec![2, 3]]));
        let mut w = |s: &str| r.plain_width(s, 7.0);
        let whole = w("ctrl+alt+← →");
        assert!((whole - (w("ctrl+alt+←") + w(" ") + w("→"))).abs() < 0.01, "{whole}");
    }
}
