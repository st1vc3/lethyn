//! tiny-skia renderer: draws a Frame of graph primitives into an RGBA buffer, ready for Kitty.
//!
//! tiny-skia has no text and no blur, so this file adds both: glyph outlines from the system
//! fonts (shaped with rustybuzz, with fallback fonts for scripts the main font lacks, and colour
//! bitmaps from the system's emoji font), and a box-blurred mask for glows.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, StrokeDash,
    Transform,
};

use crate::raster::Coverage;
use crate::theme::{Rgb, Theme};

/// Colours are 0..255 floats: r, g, b, a.
pub type Rgba = [f64; 4];

/// Everything to draw, in screen pixels.
#[derive(Default)]
pub struct Frame {
    pub nodes_xy: Vec<[f64; 2]>,
    pub nodes_r: Vec<f64>,
    pub nodes_rgba: Vec<Rgba>,
    /// node draw order
    pub order: Vec<usize>,
    /// static edges: segment (x0, y0, x1, y1), rgba, width; batched by paint
    pub edges: Vec<([f64; 4], Rgba, f64)>,
    /// animated edges: x0, y0, x1, y1, rgba, width, glow 0..1
    pub strokes: Vec<([f64; 4], Rgba, f64, f64)>,
    /// x, y, r, rgba, glow
    pub dots: Vec<(f64, f64, f64, Rgba, f64)>,
    /// x, y, r, stroke width, rgba, dash
    pub rings: Vec<(f64, f64, f64, f64, Rgba, f64)>,
    /// text, centre x, baseline y, px, rgba
    pub labels: Vec<(String, f64, f64, f64, Rgba)>,
    pub title: String,
    pub title_rgb: Rgb,
    pub hud_left: String,
    pub hud_right: String,
}

pub fn rgb_f(c: Rgb) -> [f64; 3] {
    [c[0] as f64, c[1] as f64, c[2] as f64]
}

pub(crate) fn color(rgba: Rgba, alpha: Option<f64>) -> Color {
    let a = alpha.unwrap_or(rgba[3] / 255.0);
    let c = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    Color::from_rgba8(c(rgba[0]), c(rgba[1]), c(rgba[2]), (a * 255.0).round().clamp(0.0, 255.0) as u8)
}

pub(crate) fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

fn circle(x: f64, y: f64, r: f64) -> Option<Path> {
    PathBuilder::from_circle(x as f32, y as f32, r as f32)
}

fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(x0 as f32, y0 as f32);
    pb.line_to(x1 as f32, y1 as f32);
    pb.finish()
}

// --- fonts -----------------------------------------------------------------------------------

struct Face {
    face: rustybuzz::Face<'static>,
    upem: f32,
}

/// The UI font and fallbacks for characters it lacks, loaded once per process.
struct Fonts {
    faces: Vec<Face>,
    /// the colour emoji font, last in `faces`
    emoji: Option<usize>,
}

const FAMILIES: &[&str] = &["Inter", "Helvetica Neue", "Arial", "DejaVu Sans", "Noto Sans"];
const FALLBACKS: &[&str] = &[
    "Hiragino Sans",
    "PingFang SC",
    "Apple SD Gothic Neo",
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Noto Sans CJK KR",
    "Arial Unicode MS",
    "Apple Symbols",
    "Noto Sans Symbols",
    "Noto Sans Symbols2",
    "DejaVu Sans",
];
const EMOJI: &[&str] = &["Apple Color Emoji", "Noto Color Emoji"];

fn load_face(db: &mut fontdb::Database, family: &str) -> Option<Face> {
    let id = db.query(&fontdb::Query { families: &[fontdb::Family::Name(family)], ..Default::default() })?;
    // Font files are mapped, not read: the emoji font alone is ~200 MB, and only the glyphs drawn
    // are ever paged in. Safety: system font files are not modified while we run.
    let (data, index) = unsafe { db.make_shared_face_data(id) }?;
    // Fonts live for the whole process; leaking keeps the shaping faces borrow-free.
    let data: &'static [u8] = (*Box::leak(Box::new(data))).as_ref().as_ref();
    let face = rustybuzz::Face::from_slice(data, index)?;
    let upem = face.units_per_em() as f32;
    Some(Face { face, upem })
}

fn fonts() -> &'static Fonts {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let mut faces: Vec<Face> = FAMILIES.iter().find_map(|f| load_face(&mut db, f)).into_iter().collect();
        if faces.is_empty() {
            // Any sans-serif the system has.
            let id = db.query(&fontdb::Query { families: &[fontdb::Family::SansSerif], ..Default::default() });
            let name = id.and_then(|id| db.face(id)).and_then(|f| f.families.first().map(|(n, _)| n.clone()));
            faces.extend(name.and_then(|n| load_face(&mut db, &n)));
        }
        faces.extend(FALLBACKS.iter().filter_map(|f| load_face(&mut db, f)));
        let emoji = EMOJI.iter().find_map(|f| load_face(&mut db, f)).map(|f| {
            faces.push(f);
            faces.len() - 1
        });
        Fonts { faces, emoji }
    })
}

/// Characters shown as emoji by default (Unicode's Emoji_Presentation), or any character asked to
/// be one with U+FE0F. Text-style symbols (→, ★, ☺) stay with the text fonts.
fn emoji_presentation(c: char, next: Option<char>) -> bool {
    if next == Some('\u{FE0F}') {
        return true;
    }
    matches!(c as u32,
        0x1F004 | 0x1F0CF | 0x1F18E | 0x1F191..=0x1F19A | 0x1F1E6..=0x1F1FF | 0x1F201 | 0x1F21A | 0x1F22F
        | 0x1F232..=0x1F236 | 0x1F238..=0x1F23A | 0x1F250..=0x1F251 | 0x1F300..=0x1F320 | 0x1F32D..=0x1F335
        | 0x1F337..=0x1F37C | 0x1F37E..=0x1F393 | 0x1F3A0..=0x1F3CA | 0x1F3CF..=0x1F3D3 | 0x1F3E0..=0x1F3F0
        | 0x1F3F4 | 0x1F3F8..=0x1F43E | 0x1F440 | 0x1F442..=0x1F4FC | 0x1F4FF..=0x1F53D | 0x1F54B..=0x1F54E
        | 0x1F550..=0x1F567 | 0x1F57A | 0x1F595..=0x1F596 | 0x1F5A4 | 0x1F5FB..=0x1F64F | 0x1F680..=0x1F6C5
        | 0x1F6CC | 0x1F6D0..=0x1F6D2 | 0x1F6D5..=0x1F6D7 | 0x1F6DC..=0x1F6DF | 0x1F6EB..=0x1F6EC
        | 0x1F6F4..=0x1F6FC | 0x1F7E0..=0x1F7EB | 0x1F7F0 | 0x1F90C..=0x1F93A | 0x1F93C..=0x1F945
        | 0x1F947..=0x1F9FF | 0x1FA70..=0x1FAFF
        | 0x231A..=0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD..=0x25FE | 0x2614..=0x2615
        | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA..=0x26AB | 0x26BD..=0x26BE | 0x26C4..=0x26C5
        | 0x26CE | 0x26D4 | 0x26EA | 0x26F2..=0x26F3 | 0x26F5 | 0x26FA | 0x26FD | 0x2705 | 0x270A..=0x270B
        | 0x2728 | 0x274C | 0x274E | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27B0 | 0x27BF
        | 0x2B1B..=0x2B1C | 0x2B50 | 0x2B55)
}

/// Characters that belong to the emoji before them: joiner, variation selector, skin tones,
/// keycap, flag tags.
fn emoji_continues(c: char) -> bool {
    matches!(c as u32, 0x200D | 0xFE0F | 0x20E3 | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F)
}

/// Start loading the fonts in the background (a system font scan takes a moment).
pub fn preload_fonts() {
    std::thread::spawn(|| {
        fonts();
    });
}

/// A shaped string, in em units: (face, glyph, x, y) per glyph and the total advance.
struct Layout {
    glyphs: Vec<(usize, u16, f32, f32)>,
    advance: f32,
}

fn shape(text: &str) -> Layout {
    shape_with(text, &[], true)
}

/// `shape` with OpenType `features` set; with `join_spaces` a space goes with the run before it.
fn shape_with(text: &str, features: &[rustybuzz::Feature], join_spaces: bool) -> Layout {
    let faces = &fonts().faces;
    let mut glyphs = vec![];
    let mut x = 0.0f32;
    if faces.is_empty() {
        return Layout { glyphs, advance: 0.0 };
    }
    let emoji = fonts().emoji;
    // Runs of characters that the same face covers: the emoji font for emoji, else the first
    // face that has the glyph.
    let face_for = |c: char, next: Option<char>| {
        if let Some(e) = emoji.filter(|&e| emoji_presentation(c, next) && faces[e].face.glyph_index(c).is_some()) {
            return e;
        }
        faces.iter().position(|f| f.face.glyph_index(c).is_some() || c.is_whitespace() || c.is_control()).unwrap_or(0)
    };
    let mut runs: Vec<(usize, String)> = vec![];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let f = face_for(c, chars.peek().copied());
        match runs.last_mut() {
            // Spaces join the run before them, except an emoji's: the emoji font's space is wide.
            Some((g, s))
                if *g == f
                    || (join_spaces && c.is_whitespace() && Some(*g) != emoji)
                    || (Some(*g) == emoji && emoji_continues(c)) =>
            {
                s.push(c)
            }
            _ => runs.push((f, c.to_string())),
        }
    }
    for (fi, run) in runs {
        let face = &faces[fi];
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(&run);
        let out = rustybuzz::shape(&face.face, features, buf);
        for (info, pos) in out.glyph_infos().iter().zip(out.glyph_positions()) {
            let (gx, gy) = (x + pos.x_offset as f32 / face.upem, pos.y_offset as f32 / face.upem);
            glyphs.push((fi, info.glyph_id as u16, gx, gy));
            x += pos.x_advance as f32 / face.upem;
        }
    }
    Layout { glyphs, advance: x }
}

struct PathSink(PathBuilder);

impl rustybuzz::ttf_parser::OutlineBuilder for PathSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

// --- blur ------------------------------------------------------------------------------------

/// Three box blurs approximate a Gaussian of this sigma (in place, on an alpha mask).
fn blur(mask: &mut [u8], w: usize, h: usize, sigma: f64) {
    let ideal = (12.0 * sigma * sigma / 3.0 + 1.0).sqrt();
    let mut wl = ideal.floor() as usize;
    if wl.is_multiple_of(2) {
        wl -= 1;
    }
    let wu = wl + 2;
    let m =
        ((12.0 * sigma * sigma - 3.0 * (wl * wl) as f64 - 12.0 * wl as f64 - 9.0) / (-4.0 * wl as f64 - 4.0)).round();
    let mut tmp = vec![0u8; mask.len()];
    for pass in 0..3 {
        let r = (if (pass as f64) < m { wl } else { wu } - 1) / 2;
        box_pass(mask, &mut tmp, w, h, r, true);
        box_pass(&tmp, mask, w, h, r, false);
    }
}

/// Blur every channel of a premultiplied RGBA image (premultiplied stays consistent).
fn blur_rgba(data: &mut [u8], w: usize, h: usize, sigma: f64) {
    let mut plane = vec![0u8; w * h];
    for ch in 0..4 {
        for (p, px) in plane.iter_mut().zip(data.as_chunks::<4>().0) {
            *p = px[ch];
        }
        blur(&mut plane, w, h, sigma);
        for (p, px) in plane.iter().zip(data.as_chunks_mut::<4>().0) {
            px[ch] = *p;
        }
    }
}

/// A rectangle with rounded corners.
pub fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = r * 0.447_715; // cubic approximation of a quarter circle (1 - 0.552)
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + k, x + k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Straight (not premultiplied) RGBA of a pixmap, as Kitty expects.
pub fn straight_rgba(pm: &Pixmap) -> Vec<u8> {
    pm.pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
    let (lines, len, stride, step) = if horizontal { (h, w, w, 1) } else { (w, h, 1, w) };
    let div = (2 * r + 1) as u32;
    for l in 0..lines {
        let base = l * stride;
        let at = |i: isize| if i < 0 || i >= len as isize { 0 } else { src[base + i as usize * step] as u32 };
        let mut sum: u32 = (-(r as isize)..=r as isize).map(at).sum();
        for i in 0..len {
            dst[base + i * step] = ((sum + div / 2) / div) as u8;
            sum += at(i as isize + r as isize + 1);
            sum -= at(i as isize - r as isize);
        }
    }
}

/// Paint `c` through an alpha mask (`w` x `h`, row-major) placed at (`x0`, `y0`).
fn blend_mask(pm: &mut Pixmap, mask: &[u8], w: usize, h: usize, x0: i32, y0: i32, c: Color) {
    let src = c.premultiply().to_color_u8();
    let (sr, sg, sb, sa) = (src.red() as u32, src.green() as u32, src.blue() as u32, src.alpha() as u32);
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let (cx0, cy0) = (x0.max(0), y0.max(0));
    let (cx1, cy1) = ((x0 + w as i32).min(pw), (y0 + h as i32).min(ph));
    let data = pm.data_mut();
    for y in cy0..cy1 {
        let mrow = &mask[(y - y0) as usize * w..][..w];
        for x in cx0..cx1 {
            let m = mrow[(x - x0) as usize] as u32;
            if m == 0 {
                continue;
            }
            let px = &mut data[(y * pw + x) as usize * 4..][..4];
            let a = sa * m / 255;
            let inv = 255 - a;
            px[0] = (sr * m / 255 + px[0] as u32 * inv / 255) as u8;
            px[1] = (sg * m / 255 + px[1] as u32 * inv / 255) as u8;
            px[2] = (sb * m / 255 + px[2] as u32 * inv / 255) as u8;
            px[3] = (a + px[3] as u32 * inv / 255) as u8;
        }
    }
}

/// A PNG (an emoji bitmap) as a premultiplied pixmap.
fn decode_png(data: &[u8]) -> Option<Pixmap> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => buf[..info.buffer_size()].chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => {
            buf[..info.buffer_size()].chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        png::ColorType::Grayscale => buf[..info.buffer_size()].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None, // expanded above
    };
    let mut pm = Pixmap::new(info.width, info.height)?;
    for (dst, src) in pm.pixels_mut().iter_mut().zip(rgba.chunks(4)) {
        *dst = tiny_skia::ColorU8::from_rgba(src[0], src[1], src[2], src[3]).premultiply();
    }
    Some(pm)
}

/// A rasterised glyph: coverage, and where its top-left sits relative to the pen position.
struct GlyphMask {
    mask: Mask,
    left: i32,
    top: i32,
}

/// A colour (emoji) glyph scaled to a text size: premultiplied pixels, and where its top-left
/// sits relative to the pen position.
struct ColorGlyph {
    pixmap: Pixmap,
    left: i32,
    top: i32,
}

/// Glyph masks are cached per size and horizontal subpixel position (quarters of a pixel).
const SUBPIXELS: f64 = 4.0;

// --- renderer --------------------------------------------------------------------------------

pub struct Renderer {
    theme: Arc<Theme>,
    pixmap: Option<Pixmap>,
    /// straight-alpha copy, for transparent frames
    out: Vec<u8>,
    layouts: HashMap<String, Layout>,
    /// widths without kerning, by text
    plain_widths: HashMap<String, f32>,
    /// glyph outlines in font units
    outlines: HashMap<(usize, u16), Option<Path>>,
    /// (face, glyph, size in quarter pixels, subpixel offset) -> mask
    masks: HashMap<(usize, u16, u32, u8), Option<GlyphMask>>,
    /// (glyph, size in quarter pixels) -> emoji bitmap
    color_glyphs: HashMap<(u16, u32), Option<ColorGlyph>>,
    /// blur the whole frame by this sigma (0: sharp), e.g. behind the cheatsheet
    pub blur: f64,
    /// where the static edges of one paint are drawn before they are painted
    coverage: Coverage,
}

impl Renderer {
    pub fn new(theme: Arc<Theme>) -> Renderer {
        Renderer {
            theme,
            pixmap: None,
            out: vec![],
            layouts: HashMap::new(),
            plain_widths: HashMap::new(),
            outlines: HashMap::new(),
            masks: HashMap::new(),
            color_glyphs: HashMap::new(),
            blur: 0.0,
            coverage: Coverage::default(),
        }
    }

    #[cfg(test)]
    pub fn set_theme(&mut self, theme: Arc<Theme>) {
        self.theme = theme;
    }

    fn layout(&mut self, text: &str) -> &Layout {
        if self.layouts.len() > 20000 {
            self.layouts.clear();
        }
        self.layouts.entry(text.to_string()).or_insert_with(|| shape(text))
    }

    pub fn text_width(&mut self, text: &str, px: f64) -> f64 {
        self.layout(text).advance as f64 * px
    }

    /// The width of `text` from its characters' own advances, without kerning and with each space
    /// in the first font that has one: what the Python version measures, so that both lay out the
    /// cheatsheet alike (either moves a width by a fraction of a pixel, enough to wrap a
    /// description in one and not the other).
    pub fn plain_width(&mut self, text: &str, px: f64) -> f64 {
        if self.plain_widths.len() > 20000 {
            self.plain_widths.clear();
        }
        let no_kerning = [rustybuzz::Feature::new(rustybuzz::ttf_parser::Tag::from_bytes(b"kern"), 0, ..)];
        let w =
            *self.plain_widths.entry(text.to_string()).or_insert_with(|| shape_with(text, &no_kerning, false).advance);
        w as f64 * px
    }

    fn glyph_mask(&mut self, fi: usize, gid: u16, size_q: u32, sub: u8) -> Option<&GlyphMask> {
        if self.masks.len() > 8000 {
            self.masks.clear(); // sizes change while zooming; start over rather than grow forever
        }
        let outlines = &mut self.outlines;
        self.masks
            .entry((fi, gid, size_q, sub))
            .or_insert_with(|| {
                let face = &fonts().faces[fi];
                let path = outlines
                    .entry((fi, gid))
                    .or_insert_with(|| {
                        let mut sink = PathSink(PathBuilder::new());
                        face.face.outline_glyph(rustybuzz::ttf_parser::GlyphId(gid), &mut sink)?;
                        sink.0.finish()
                    })
                    .as_ref()?;
                let px = size_q as f64 / 4.0;
                let s = (px / face.upem as f64) as f32;
                let dx = (sub as f64 / SUBPIXELS) as f32;
                // Skia boosts the contrast of small text; a hairline outline gives glyphs the same weight.
                let embolden = (px * 0.015) as f32;
                let b = path.bounds();
                let pad = 1.0 + embolden;
                let left = (dx + b.left() * s - pad).floor() as i32;
                let top = (-b.bottom() * s - pad).floor() as i32;
                let right = (dx + b.right() * s + pad).ceil() as i32;
                let bottom = (-b.top() * s + pad).ceil() as i32;
                let mut mask = Mask::new((right - left).max(1) as u32, (bottom - top).max(1) as u32)?;
                let t = Transform::from_row(s, 0.0, 0.0, -s, dx - left as f32, -top as f32);
                mask.fill_path(path, FillRule::Winding, true, t);
                let outline = Stroke { width: embolden / s, ..Stroke::default() };
                if let Some(o) = path.stroke(&outline, 1.0) {
                    mask.fill_path(&o, FillRule::Winding, true, t);
                }
                Some(GlyphMask { mask, left, top })
            })
            .as_ref()
    }

    fn color_glyph(&mut self, fi: usize, gid: u16, size_q: u32) -> Option<&ColorGlyph> {
        if self.color_glyphs.len() > 2000 {
            self.color_glyphs.clear();
        }
        self.color_glyphs
            .entry((gid, size_q))
            .or_insert_with(|| {
                let px = size_q as f64 / 4.0;
                // The smallest strike at least this big (the largest when none is), scaled down.
                let ppem = (px.ceil() as u16).max(1);
                let img = fonts().faces[fi].face.glyph_raster_image(rustybuzz::ttf_parser::GlyphId(gid), ppem)?;
                if img.format != rustybuzz::ttf_parser::RasterImageFormat::PNG {
                    return None;
                }
                let src = decode_png(img.data)?;
                let s = px / img.pixels_per_em as f64;
                let left = (img.x as f64 * s).floor() as i32;
                let top = (-(img.y as f64 + img.height as f64) * s).floor() as i32;
                let w = ((img.width as f64 * s).ceil() as u32).max(1) + 1;
                let h = ((img.height as f64 * s).ceil() as u32).max(1) + 1;
                let mut pixmap = Pixmap::new(w, h)?;
                let sx = s * img.width as f64 / src.width() as f64;
                let sy = s * img.height as f64 / src.height() as f64;
                let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
                pixmap.draw_pixmap(0, 0, src.as_ref(), &paint, Transform::from_scale(sx as f32, sy as f32), None);
                Some(ColorGlyph { pixmap, left, top })
            })
            .as_ref()
    }

    /// Draw `text` with its baseline starting at (x, y), `px` pixels high.
    pub(crate) fn draw_text(&mut self, pm: &mut Pixmap, text: &str, x: f64, y: f64, px: f64, c: Color) {
        let size_q = (px * 4.0).round().max(1.0) as u32;
        let glyphs = self.layout(text).glyphs.clone();
        for (fi, gid, gx, gy) in glyphs {
            // Subpixel positions along the baseline, whole pixels across it (like Skia).
            let pen = x + gx as f64 * px;
            let mut xi = pen.floor();
            let mut sub = ((pen - xi) * SUBPIXELS).round() as u8;
            if sub as f64 >= SUBPIXELS {
                (xi, sub) = (xi + 1.0, 0);
            }
            let yi = (y - gy as f64 * px).round() as i32;
            if Some(fi) == fonts().emoji
                && let Some(g) = self.color_glyph(fi, gid, size_q)
            {
                // Emoji keep their own colours; only the text's opacity applies (labels fade).
                let paint = PixmapPaint { opacity: c.alpha(), ..PixmapPaint::default() };
                pm.draw_pixmap(xi as i32 + g.left, yi + g.top, g.pixmap.as_ref(), &paint, Transform::identity(), None);
            } else if let Some(g) = self.glyph_mask(fi, gid, size_q, sub) {
                let (w, h) = (g.mask.width() as usize, g.mask.height() as usize);
                let (gx0, gy0) = (xi as i32 + g.left, yi + g.top);
                blend_mask(pm, g.mask.data(), w, h, gx0, gy0, c);
            }
        }
    }

    /// A soft halo: `path` filled (or stroked) into a mask, blurred, then painted in `c`.
    pub(crate) fn glow(pm: &mut Pixmap, path: &Path, stroke: Option<&Stroke>, c: Color, sigma: f64) {
        let pad = (3.0 * sigma).ceil() as f32 + stroke.map_or(0.0, |s| s.width);
        let b = path.bounds();
        let x0 = ((b.left() - pad).floor() as i32).max(0);
        let y0 = ((b.top() - pad).floor() as i32).max(0);
        let x1 = ((b.right() + pad).ceil() as i32).min(pm.width() as i32);
        let y1 = ((b.bottom() + pad).ceil() as i32).min(pm.height() as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
        let Some(mut mask) = Mask::new(w, h) else { return };
        let shift = Transform::from_translate(-x0 as f32, -y0 as f32);
        match stroke {
            Some(s) => {
                if let Some(outline) = path.stroke(s, 1.0) {
                    mask.fill_path(&outline, FillRule::Winding, true, shift);
                }
            }
            None => mask.fill_path(path, FillRule::Winding, true, shift),
        }
        blur(mask.data_mut(), w as usize, h as usize, sigma);
        blend_mask(pm, mask.data(), w as usize, h as usize, x0, y0, c);
    }

    /// RGBA with straight (not premultiplied) alpha, as Kitty expects. Opaque unless the
    /// theme is transparent.
    pub fn render(&mut self, width: u32, height: u32, dpr: f64, f: &Frame) -> &[u8] {
        let (width, height) = (width.max(1), height.max(1));
        if self.pixmap.as_ref().is_none_or(|p| (p.width(), p.height()) != (width, height)) {
            self.pixmap = Pixmap::new(width, height);
        }
        let mut pm = self.pixmap.take().expect("non-zero size");
        let t = self.theme.clone();
        pm.fill(if t.transparent {
            Color::TRANSPARENT
        } else {
            color([t.background[0] as f64, t.background[1] as f64, t.background[2] as f64, 255.0], None)
        });
        self.draw(&mut pm, dpr, f, t.graph_hud);
        if self.blur > 0.0 {
            blur_rgba(pm.data_mut(), width as usize, height as usize, self.blur * dpr);
        }
        self.pixmap = Some(pm);
        let pm = self.pixmap.as_ref().unwrap();
        if !t.transparent {
            return pm.data(); // premultiplied == straight when everything is opaque
        }
        self.out.clear();
        for p in pm.pixels() {
            let c = p.demultiply();
            self.out.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
        &self.out
    }

    fn draw(&mut self, pm: &mut Pixmap, dpr: f64, f: &Frame, hud_rgb: Rgb) {
        let (width, height) = (pm.width() as f64, pm.height() as f64);

        // --- edges -------------------------------------------------------------------------
        if !f.edges.is_empty() {
            // One paint per (colour, width), drawn in order of alpha; see raster.rs.
            let mut batches: Vec<(Rgba, f64, Vec<[f64; 4]>)> = vec![];
            let mut index: HashMap<[u64; 5], usize> = HashMap::new();
            for (s, col, w) in &f.edges {
                let key = [col[0].to_bits(), col[1].to_bits(), col[2].to_bits(), col[3].to_bits(), w.to_bits()];
                let i = *index.entry(key).or_insert_with(|| {
                    batches.push((*col, *w, vec![]));
                    batches.len() - 1
                });
                batches[i].2.push(*s);
            }
            batches.sort_by(|a, b| a.0[3].total_cmp(&b.0[3]));
            self.coverage.reset(pm.width() as usize, pm.height() as usize);
            for (col, w, segments) in batches {
                for [x0, y0, x1, y1] in segments {
                    self.coverage.segment(x0, y0, x1, y1, w);
                }
                self.coverage.paint(pm, color(col, None));
            }
        }
        for ([x0, y0, x1, y1], col, w, glow) in &f.strokes {
            let Some(path) = line(*x0, *y0, *x1, *y1) else { continue };
            if *glow > 0.02 {
                let halo = Stroke { width: (w * 3.5) as f32, line_cap: LineCap::Round, ..Stroke::default() };
                Self::glow(pm, &path, Some(&halo), color(*col, Some(col[3] / 255.0 * 0.55 * glow)), 3.0 * dpr);
            }
            let stroke = Stroke { width: *w as f32, line_cap: LineCap::Round, ..Stroke::default() };
            pm.stroke_path(&path, &paint(color(*col, None)), &stroke, Transform::identity(), None);
        }

        // --- nodes -------------------------------------------------------------------------
        for &i in &f.order {
            let (r, rgba) = (f.nodes_r[i], f.nodes_rgba[i]);
            if r <= 0.05 || rgba[3] < 1.0 {
                continue;
            }
            crate::raster::disc(pm, f.nodes_xy[i][0], f.nodes_xy[i][1], r, color(rgba, None));
        }
        for &(x, y, r, col, glow) in &f.dots {
            if glow > 0.0
                && let Some(halo) = circle(x, y, r * 2.2)
            {
                Self::glow(pm, &halo, None, color(col, Some(col[3] / 255.0 * 0.7 * glow)), 4.0 * dpr);
            }
            if let Some(path) = circle(x, y, r) {
                pm.fill_path(&path, &paint(color(col, None)), FillRule::Winding, Transform::identity(), None);
            }
        }
        for &(x, y, r, w, col, dash) in &f.rings {
            if col[3] < 1.0 {
                continue;
            }
            let Some(path) = circle(x, y, r) else { continue };
            let mut stroke = Stroke { width: w as f32, ..Stroke::default() };
            if dash > 0.0 {
                stroke.dash = StrokeDash::new(vec![dash as f32, (dash * 0.8) as f32], 0.0);
            }
            pm.stroke_path(&path, &paint(color(col, None)), &stroke, Transform::identity(), None);
        }

        // --- labels ------------------------------------------------------------------------
        for (s, cx, y, px, col) in &f.labels {
            let w = self.text_width(s, *px);
            self.draw_text(pm, s, cx - w / 2.0, *y, *px, color(*col, None));
        }

        // --- HUD ---------------------------------------------------------------------------
        for (text, x, y, px, title) in self.hud_layout(f, width, height, dpr) {
            let c = rgb_f(if title { f.title_rgb } else { hud_rgb });
            self.draw_text(pm, text, x, y, px, color([c[0], c[1], c[2], 255.0], None));
        }
    }

    /// Where the title and HUD texts go: (text, left, baseline, size, is the title).
    pub fn hud_layout<'f>(
        &mut self,
        f: &'f Frame,
        width: f64,
        height: f64,
        dpr: f64,
    ) -> Vec<(&'f str, f64, f64, f64, bool)> {
        let (hud, title, pad) = (11.0 * dpr, 12.0 * dpr, 10.0 * dpr);
        let room = width - 2.0 * pad;
        // In a narrow graph a text shows in full, or its first part ("Home", "34 notes"), or not
        // at all: the focused note's on the right first, the counts in what is left of the row.
        let first = |s: &'f str| s.split(" · ").next().unwrap_or(s).trim_end();
        let mut pick = |s: &'f str, room: f64| {
            [s, first(s)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .map(|s| (s, self.text_width(s, hud)))
                .find(|&(_, w)| w <= room)
        };
        let right = pick(&f.hud_right, room);
        let left = pick(&f.hud_left, room - right.map_or(0.0, |(_, w)| w + pad));
        let mut out = vec![];
        if let Some((s, _)) = left {
            out.push((s, pad, height - pad, hud, false));
        }
        if let Some((s, w)) = right {
            out.push((s, width - pad - w, height - pad, hud, false));
        }
        let w = self.text_width(&f.title, title);
        if !f.title.is_empty() && w <= room {
            out.push((f.title.as_str(), (width - w) / 2.0, pad + title, title, true));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_spreads_and_keeps_total_roughly() {
        let (w, h) = (21, 21);
        let mut m = vec![0u8; w * h];
        for y in 8..13 {
            for x in 8..13 {
                m[y * w + x] = 255;
            }
        }
        let before: u32 = m.iter().map(|&v| v as u32).sum();
        blur(&mut m, w, h, 2.0);
        let after: u32 = m.iter().map(|&v| v as u32).sum();
        assert!(m[10 * w + 5] > 0 && m[10 * w + 10] < 255);
        assert!((after as f64 / before as f64 - 1.0).abs() < 0.1);
    }

    #[test]
    fn text_is_drawn_with_a_system_font() {
        let mut r = Renderer::new(Arc::new(Theme::default()));
        let f = Frame { hud_left: "12 notes".into(), title: "Graph view".into(), ..Frame::default() };
        let px = r.render(200, 60, 1.0, &f).to_vec();
        let bg = Theme::default().background;
        let lit = px.chunks(4).filter(|p| p[0] != bg[0]).count();
        assert!(lit > 50, "no text drawn ({lit} pixels)");
        assert!(r.text_width("Graph view", 12.0) > 40.0);
    }

    #[test]
    fn a_narrow_graph_shortens_its_texts_and_never_cuts_one() {
        let mut r = Renderer::new(Arc::new(Theme::default()));
        let f = Frame {
            title: "Graph view".into(),
            hud_left: "34 notes · 1 link".into(),
            hud_right: "Home  ·  1 link".into(),
            ..Frame::default()
        };
        let texts = |r: &mut Renderer, width: f64| {
            r.hud_layout(&f, width, 100.0, 1.0).into_iter().map(|(s, ..)| s.to_string()).collect::<Vec<_>>()
        };
        let w = |r: &mut Renderer, s: &str| r.text_width(s, 11.0);
        assert_eq!(texts(&mut r, 2000.0), ["34 notes · 1 link", "Home  ·  1 link", "Graph view"]);
        let width = 30.0 + w(&mut r, "Home  ·  1 link") + w(&mut r, "34 notes") + 1.0;
        assert_eq!(texts(&mut r, width), ["34 notes", "Home  ·  1 link", "Graph view"]);
        let width = 20.0 + w(&mut r, "Home") + 1.0;
        assert_eq!(texts(&mut r, width).first().map(String::as_str), Some("Home"));
        let width = 20.0 + w(&mut r, "Home") - 1.0;
        assert!(texts(&mut r, width).iter().all(|s| s == "34 notes"));
        assert!(texts(&mut r, 10.0).is_empty());
    }

    #[test]
    fn emoji_sequences_are_one_colour_glyph_and_symbols_stay_text() {
        let Some(e) = fonts().emoji else { return }; // no emoji font installed (e.g. a bare Linux machine)
        let faces = |text: &str| shape(text).glyphs.iter().map(|g| g.0).collect::<Vec<_>>();
        for seq in ["🚀", "👩\u{200d}💻", "🇯🇵", "👍🏽", "❤\u{fe0f}"] {
            assert_eq!(faces(seq), vec![e], "{seq:?}");
        }
        // text-style symbols, and the spaces around an emoji, stay with the text fonts
        assert!(faces("★ → ☺").iter().all(|&f| f != e));
        let rocket = faces("a 🚀 b");
        assert_eq!(rocket.iter().filter(|&&f| f == e).count(), 1, "{rocket:?}");
        let mut r = Renderer::new(Arc::new(Theme::default()));
        let one = r.text_width("🚀", 20.0);
        assert!((r.text_width("👩\u{200d}💻", 20.0) - one).abs() < 1.0);
        // drawn in its own colours, not the label colour (a grey)
        let f =
            Frame { labels: vec![("🚀".into(), 30.0, 40.0, 30.0, [160.0, 160.0, 160.0, 255.0])], ..Frame::default() };
        let px = r.render(60, 60, 1.0, &f).to_vec();
        let colourful = px.chunks(4).filter(|p| (p[0] as i32 - p[2] as i32).abs() > 60).count();
        assert!(colourful > 20, "{colourful} coloured pixels");
    }
}
