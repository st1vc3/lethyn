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

/// The layout at text size `px`: columns of sections, and the panel size.
struct Layout {
    /// the sections on the sheet (in a window too small for every key, the first rows of them)
    secs: Vec<Section>,
    /// some keys are left out: a note says so
    more: bool,
    px: f64,
    /// per column: the width of its key caps (descriptions start after it)
    key_ws: Vec<f64>,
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

fn section_h(descs: &[Vec<String>], px: f64) -> f64 {
    let wrapped: usize = descs.iter().map(|d| d.len().saturating_sub(1)).sum();
    line_h(px) * (descs.len() as f64 + 1.0) + wrap_h(px) * wrapped as f64 + px * SECTION_GAP
}

/// Greedy word wrap to `width` pixels (a word wider than that gets a line of its own).
fn wrap_words(r: &mut Renderer, text: &str, px: f64, width: f64) -> Vec<String> {
    let mut lines: Vec<String> = vec![];
    for word in text.split(' ') {
        match lines.last_mut() {
            Some(line) if r.plain_width(&format!("{line} {word}"), px) <= width => {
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
/// the descriptions wrapped.
fn layout(r: &mut Renderer, secs: &[&Section], px: f64, max_w: f64, max_h: f64) -> Layout {
    let cap = px * 0.55; // padding inside a key cap
    let key_w = secs.iter().flat_map(|s| s.rows).map(|(k, _)| r.plain_width(k, px)).fold(0.0, f64::max) + 2.0 * cap;
    let desc_w = secs.iter().flat_map(|s| s.rows).map(|(_, d)| r.plain_width(d, px)).fold(0.0, f64::max);
    let title_w = secs.iter().map(|s| r.plain_width(s.title, px)).fold(0.0, f64::max);
    let natural = (key_w + px * 1.1 + desc_w).max(title_w);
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
        let l = arrange(r, secs, px, n, col_w, key_w, gutter, pad);
        // too narrow for a few words next to a column's keys: more columns won't help
        if n > fit && l.key_ws.iter().fold(f64::INFINITY, |a, &b| a.min(b)) > col_w - px * 1.1 - px * 7.0 {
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
    best.unwrap_or_else(|| arrange(r, secs, px, fit, natural.min(share(fit)), key_w, gutter, pad))
}

/// Sections in `n` columns of width `col_w`.
#[allow(clippy::too_many_arguments)]
fn arrange(
    r: &mut Renderer,
    secs: &[&Section],
    px: f64,
    n: usize,
    col_w: f64,
    key_w: f64,
    gutter: f64,
    pad: f64,
) -> Layout {
    let wrap = |r: &mut Renderer, s: &Section, key_w: f64| -> Vec<Vec<String>> {
        s.rows.iter().map(|(_, d)| wrap_words(r, d, px, col_w - key_w - px * 1.1)).collect()
    };
    let mut descs: Vec<Vec<Vec<String>>> = secs.iter().map(|s| wrap(r, s, key_w)).collect();
    // Fill columns in order, starting the next one when this one would pass an even share.
    let mut heights: Vec<f64> = descs.iter().map(|d| section_h(d, px)).collect();
    let target = heights.iter().sum::<f64>() / n as f64;
    let mut columns: Vec<Vec<usize>> = vec![vec![]];
    let mut col_h = 0.0;
    for (i, &h) in heights.iter().enumerate() {
        let left = secs.len() - i;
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
    // Each column's keys only need room for its own key caps: rewrap with the space that frees
    // (descriptions only get shorter, so the columns still fit).
    let cap = px * 0.55;
    let mut key_ws = vec![];
    for column in &columns {
        let kw = column.iter().flat_map(|&i| secs[i].rows).map(|(k, _)| r.plain_width(k, px)).fold(0.0, f64::max);
        key_ws.push(kw + 2.0 * cap);
        for &i in column {
            descs[i] = wrap(r, secs[i], kw + 2.0 * cap);
            heights[i] = section_h(&descs[i], px);
        }
    }
    // the gap after a column's last section is not part of the panel
    let tallest =
        columns.iter().map(|c| c.iter().map(|&i| heights[i]).sum::<f64>()).fold(0.0, f64::max) - SECTION_GAP * px;
    let header = pad + TITLE * px + px * 1.2;
    let cols = columns.len() as f64;
    // at least as wide as the title and the hint beside it
    let hint_w = HINTS.iter().map(|h| r.plain_width(h, px)).fold(0.0, f64::max);
    let head_w = r.plain_width("Keys", half(px * TITLE)) + px * 2.0 + hint_w;
    let w = (cols * col_w + (cols - 1.0) * gutter).max(head_w) + 2.0 * pad;
    let h = header + tallest + pad * 0.8;
    let secs = secs.iter().map(|&&s| s).collect();
    Layout { secs, more: false, px, key_ws, col_w, gutter, pad, header, columns, descs, w, h }
}

/// The layout for a `w` x `h` window: full-size text if it fits, else smaller (down to 7 px),
/// and in a window too small for that, as many keys as fit and a note that there are more.
fn fit(r: &mut Renderer, secs: &[&Section], w: f64, h: f64, dpr: f64) -> Layout {
    let fits = |l: &Layout| l.w <= w * 0.96 && l.h <= h * 0.94;
    let mut px = half(13.0 * dpr).max(MIN_PX);
    let mut l = layout(r, secs, px, w * 0.94, h * 0.94);
    while !fits(&l) && px > MIN_PX {
        px -= 0.5; // a small window: smaller text rather than a cut-off sheet
        l = layout(r, secs, px, w * 0.94, h * 0.94);
    }
    if fits(&l) {
        return l;
    }
    // The keys that fit: the first rows in order, or the first rows of each of the first sections
    // (which fills the columns of a wide, low window), whichever shows the most.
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
    let mut best: Option<Layout> = None;
    for part in parts {
        let n = rows(&part);
        if n >= total || best.as_ref().is_some_and(|b| n <= rows(&b.secs)) {
            continue;
        }
        let mut l = layout(r, &part.iter().collect::<Vec<_>>(), px, w * 0.94, h * 0.94 - line_h(px));
        l.more = true;
        l.h += line_h(px);
        l.w = l.w.max(r.plain_width(MORE, px) + 2.0 * l.pad);
        if fits(&l) || (best.is_none() && n == 1) {
            best = Some(l);
        }
    }
    best.expect("one row is always laid out")
}

/// The cheatsheet over a `w` x `h` pixel window, as straight-alpha RGBA.
#[allow(clippy::too_many_arguments)]
pub fn render(r: &mut Renderer, t: &Theme, w: u32, h: u32, dpr: f64, vim: bool, held: bool) -> Vec<u8> {
    let (w, h) = (w.max(1), h.max(1));
    let Some(mut pm) = Pixmap::new(w, h) else { return vec![] };
    let (wf, hf) = (w as f64, h as f64);
    // The app behind, dimmed: what a terminal can do instead of a frosted blur of its text.
    pm.fill(rgba([8, 8, 10], 0.62));

    let l = fit(r, &sections(vim), wf, hf, dpr);
    let (x0, y0) = (((wf - l.w) / 2.0).max(0.0), ((hf - l.h) / 2.0).max(0.0));
    let radius = (12.0 * dpr) as f32;
    if let Some(shadow) = rounded_rect(x0 as f32, (y0 + 6.0 * dpr) as f32, l.w as f32, l.h as f32, radius) {
        Renderer::glow(&mut pm, &shadow, None, rgba([0, 0, 0], 0.55), 18.0 * dpr);
    }
    if let Some(panel) = rounded_rect(x0 as f32, y0 as f32, l.w as f32, l.h as f32, radius) {
        pm.fill_path(&panel, &paint(rgba(t.panel, 1.0)), FillRule::Winding, Transform::identity(), None);
        let edge = Stroke { width: dpr as f32, ..Stroke::default() };
        pm.stroke_path(&panel, &paint(rgba(t.divider, 0.9)), &edge, Transform::identity(), None);
    }

    // Header: title, and how to close.
    let title_px = half(l.px * TITLE); // on the half pixel, as measured
    let baseline = y0 + l.pad + l.px * TITLE * 0.8;
    r.draw_text(&mut pm, "Keys", x0 + l.pad, baseline, title_px, rgba(t.accent, 1.0));
    let hint = HINTS[usize::from(!held)];
    let hint_w = r.text_width(hint, l.px);
    r.draw_text(&mut pm, hint, x0 + l.w - l.pad - hint_w, baseline, l.px, rgba(t.muted, 1.0));

    let cap = l.px * 0.55;
    for (c, column) in l.columns.iter().enumerate() {
        let cx = x0 + l.pad + c as f64 * (l.col_w + l.gutter);
        let mut y = y0 + l.header;
        for &i in column {
            let s = &l.secs[i];
            r.draw_text(&mut pm, s.title, cx, y + l.px, l.px, rgba(t.accent, 1.0));
            y += line_h(l.px);
            for ((key, _), desc) in s.rows.iter().zip(&l.descs[i]) {
                let kw = r.text_width(key, l.px) + 2.0 * cap;
                let cap_h = l.px * 1.45;
                let top = y + (line_h(l.px) - cap_h) / 2.0;
                if let Some(keycap) = rounded_rect(cx as f32, top as f32, kw as f32, cap_h as f32, (4.0 * dpr) as f32) {
                    pm.fill_path(
                        &keycap,
                        &paint(rgba(t.panel_highlight, 0.6)),
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
                let text_y = top + cap_h / 2.0 + l.px * 0.36;
                r.draw_text(&mut pm, key, cx + cap, text_y, l.px, rgba(t.foreground, 1.0));
                for (k, line) in desc.iter().enumerate() {
                    let ly = text_y + k as f64 * wrap_h(l.px);
                    r.draw_text(&mut pm, line, cx + l.key_ws[c] + l.px * 1.1, ly, l.px, rgba(t.foreground, 0.72));
                }
                y += line_h(l.px) + desc.len().saturating_sub(1) as f64 * wrap_h(l.px);
            }
            y += l.px * SECTION_GAP;
        }
    }
    if l.more {
        let baseline = y0 + l.h - l.pad * 0.8 - (line_h(l.px) - l.px) / 2.0;
        r.draw_text(&mut pm, MORE, x0 + l.pad, baseline, l.px, rgba(t.muted, 1.0));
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
        for (w, h, vim) in
            [(1600, 1000, true), (900, 1400, false), (500, 400, true), (500, 400, false), (380, 620, true)]
        {
            let secs = sections(vim);
            let l = fit(&mut r, &secs, w as f64, h as f64, 1.0);
            assert!(l.w <= w as f64 && l.h <= h as f64, "{w}x{h}: panel {}x{}", l.w, l.h);
            let placed: usize = l.columns.iter().map(Vec::len).sum();
            assert_eq!((placed, l.more), (secs.len(), false)); // every section is on the sheet
        }
    }

    #[test]
    fn a_window_too_small_for_every_key_shows_the_first_ones_and_says_so() {
        let t = Theme::default();
        let mut r = Renderer::new(Arc::new(t.clone()));
        // cells of 10 x 20 pixels: 30 x 10, 20 x 30, 80 x 6, 12 x 4, 4 x 2 cells
        for (w, h) in [(300, 200), (150, 600), (800, 120), (120, 80), (40, 40)] {
            for vim in [false, true] {
                let l = fit(&mut r, &sections(vim), w as f64, h as f64, 1.0);
                let tiny = w < 150 || h < 100;
                assert!(tiny || (l.w <= w as f64 && l.h <= h as f64), "{w}x{h}: panel {}x{}", l.w, l.h);
                assert!(l.more && l.px == MIN_PX, "{w}x{h}: {} px", l.px);
                // the first rows of sections, in order
                let all = sections(vim);
                for (i, s) in l.secs.iter().enumerate() {
                    assert!(s.title == all[i].title && all[i].rows.starts_with(s.rows), "{w}x{h}");
                }
                let shown: usize = l.secs.iter().map(|s| s.rows.len()).sum();
                assert!(0 < shown && shown < all.iter().map(|s| s.rows.len()).sum(), "{w}x{h}");
                let rgba = render(&mut r, &t, w, h, 1.0, vim, true);
                assert_eq!(rgba.len(), (w * h * 4) as usize);
            }
        }
        // text sizes are on the half pixel, as measured and drawn
        let l = fit(&mut r, &sections(false), 600.0, 360.0, 1.0);
        assert_eq!((l.px * 2.0).fract(), 0.0);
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
        let l = fit(&mut r, &sections(false), 500.0, 400.0, 1.0);
        assert!(l.columns.len() > 1 && l.px > MIN_PX, "{} {:?}", l.px, l.columns); // readable, in columns
        assert!(l.descs.iter().flatten().any(|d| d.len() > 1)); // by wrapping some descriptions
        let big = fit(&mut r, &sections(false), 1600.0, 1000.0, 1.0);
        assert!(big.descs.iter().flatten().all(|d| d.len() == 1)); // a large window doesn't wrap
    }

    #[test]
    fn the_sheet_is_measured_as_in_the_python_version() {
        // The exact layout depends on the system font (the two versions were compared on many
        // sizes with the same font); what makes them agree must hold with any font: text sizes
        // on the half pixel, no kerning, and a space between fallback glyphs in the main font.
        let mut r = Renderer::new(Arc::new(Theme::default()));
        let l = fit(&mut r, &sections(false), 600.0, 360.0, 1.0); // 60 x 18 cells of 10 x 20 pixels
        assert_eq!(((l.px * 2.0).fract(), &l.columns), (0.0, &vec![vec![0, 1], vec![2, 3]]));
        let mut w = |s: &str| r.plain_width(s, 7.0);
        let whole = w("ctrl+alt+← →");
        assert!((whole - (w("ctrl+alt+←") + w(" ") + w("→"))).abs() < 0.01, "{whole}");
    }
}
