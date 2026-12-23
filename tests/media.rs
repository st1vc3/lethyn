//! The README's screenshots and recordings (docs/media), made from the real app in the fake kitty
//! of the end-to-end tests and drawn the way kitty draws them: Menlo, true colour, kitty's own
//! box-drawing lines and cell widths, and the graph and cheatsheet images where the app places
//! them. Needs macOS (its Menlo, Apple Color Emoji and CJK fonts).
//!
//! ```sh
//! cargo test --release --test media -- --ignored --test-threads 1
//! ```

mod harness;
#[allow(dead_code)]
#[path = "../src/width.rs"]
mod width;
#[path = "../src/width_table.rs"]
mod width_table;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use harfrust::font::Font;
use harfrust::font::glyph::bitmap::Pixels;
use harfrust::font::glyph::outline::{self, DrawMemory, DrawOptions};
use harfrust::{Buffer, GlyphId, ShapeOptions, ShaperFont};
use harness::{FakeKitty, Image, Options};
use tiny_skia::{
    Color, FillRule, FilterQuality, IntSize, Paint, Path as SkPath, PathBuilder, Pixmap, PixmapPaint, Rect, Transform,
};
use width::Widths;

/// Text size in device pixels: Menlo 13 on a 2x display, as kitty draws it on a Mac.
const FONT_PX: f32 = 26.0;
/// Space around the cells, as kitty's window padding (device pixels).
const PAD: u32 = 24;
const BACKGROUND: [u8; 3] = [30, 30, 30];
const FOREGROUND: [u8; 3] = [221, 221, 221];
const CURSOR: [u8; 3] = [204, 204, 204];

fn media_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/media")
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Style {
    fg: Option<[u8; 3]>,
    bg: Option<[u8; 3]>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    inverse: bool,
}

/// One cell: the character cluster that starts in it (empty: blank), how many cells it covers
/// (0 for the second cell of a wide one) and its style.
#[derive(Clone, PartialEq)]
struct Cell {
    text: String,
    width: u8,
    style: Style,
}

impl Default for Cell {
    fn default() -> Cell {
        Cell { text: String::new(), width: 1, style: Style::default() }
    }
}

#[derive(Clone, PartialEq)]
struct View {
    cells: Vec<Cell>,
    cursor: (usize, usize),
    cursor_shown: bool,
    shape: u8,
}

/// What a terminal shows of lethyn's output. lethyn draws with a small set of sequences (cursor
/// moves, SGR, a few modes); anything else stops the tool, so the media never quietly show
/// something kitty would draw differently.
struct Screen {
    cols: usize,
    rows: usize,
    now: View,
    /// what kitty keeps on screen while a synchronized update is open
    frozen: Option<View>,
    style: Style,
    widths: Widths,
    /// the cell the last character went to, which a joining character extends
    last: Option<usize>,
    pending: Vec<u8>,
    fed: usize,
}

impl Screen {
    fn new(cols: usize, rows: usize) -> Screen {
        Screen {
            cols,
            rows,
            now: View { cells: vec![Cell::default(); cols * rows], cursor: (0, 0), cursor_shown: true, shape: 1 },
            frozen: None,
            style: Style::default(),
            widths: Widths::default(),
            last: None,
            pending: vec![],
            fed: 0,
        }
    }

    fn view(&self) -> &View {
        self.frozen.as_ref().unwrap_or(&self.now)
    }

    /// Take in what the app wrote since the last call.
    fn feed(&mut self, raw: &[u8]) {
        let new = &raw[self.fed..];
        self.fed = raw.len();
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(new);
        let mut i = 0;
        while i < buf.len() {
            match self.step(&buf[i..]) {
                Some(n) => i += n,
                None => break,
            }
        }
        self.pending = buf[i..].to_vec();
    }

    /// Handle what starts `b`; the bytes taken, or None when it is cut off.
    fn step(&mut self, b: &[u8]) -> Option<usize> {
        match b[0] {
            0x1b => self.escape(b),
            b'\r' => {
                self.now.cursor.0 = 0;
                self.break_cluster();
                Some(1)
            }
            b'\n' => {
                self.now.cursor.1 = (self.now.cursor.1 + 1).min(self.rows - 1);
                self.break_cluster();
                Some(1)
            }
            0x07 => Some(1),
            0x08 => {
                self.now.cursor.0 = self.now.cursor.0.saturating_sub(1);
                self.break_cluster();
                Some(1)
            }
            c if c < 0x20 => panic!("unhandled control byte {c:#x}"),
            _ => {
                let len = match b[0] {
                    0..0x80 => 1,
                    0xc0..0xe0 => 2,
                    0xe0..0xf0 => 3,
                    _ => 4,
                };
                if b.len() < len {
                    return None;
                }
                let ch = std::str::from_utf8(&b[..len]).expect("UTF-8").chars().next().unwrap();
                self.print(ch);
                Some(len)
            }
        }
    }

    fn break_cluster(&mut self) {
        self.widths = Widths::default();
        self.last = None;
    }

    fn print(&mut self, ch: char) {
        let (add, joins) = self.widths.next(ch);
        let (x, y) = self.now.cursor;
        if joins && let Some(i) = self.last {
            self.now.cells[i].text.push(ch);
            for k in 0..add {
                if x + k < self.cols {
                    self.now.cells[y * self.cols + x + k] = Cell { text: String::new(), width: 0, style: self.style };
                }
            }
            self.now.cells[i].width += add as u8;
            self.now.cursor.0 = (x + add).min(self.cols);
            return;
        }
        if add == 0 || x >= self.cols {
            return;
        }
        let i = y * self.cols + x;
        self.now.cells[i] = Cell { text: ch.to_string(), width: add as u8, style: self.style };
        for k in 1..add {
            if x + k < self.cols {
                self.now.cells[i + k] = Cell { text: String::new(), width: 0, style: self.style };
            }
        }
        self.last = Some(i);
        self.now.cursor.0 = (x + add).min(self.cols);
    }

    fn escape(&mut self, b: &[u8]) -> Option<usize> {
        let kind = *b.get(1)?;
        match kind {
            b'[' => self.csi(b),
            b'_' | b']' | b'P' => {
                let end = (2..b.len()).find(|&i| b[i] == 0x07 || (b[i] == 0x1b && b.get(i + 1) == Some(&b'\\')))?;
                Some(if b[end] == 0x07 { end + 1 } else { end + 2 })
            }
            b'=' | b'>' => Some(2),
            _ => panic!("unhandled escape ESC {:?}", kind as char),
        }
    }

    fn csi(&mut self, b: &[u8]) -> Option<usize> {
        let end = (2..b.len()).find(|&i| (0x40..=0x7e).contains(&b[i]))?;
        let body = std::str::from_utf8(&b[2..end]).unwrap();
        let fin = b[end] as char;
        let private = body.starts_with(['?', '>', '<', '=']);
        let params: Vec<usize> = body
            .trim_start_matches(['?', '>', '<', '='])
            .trim_end_matches(['$', ' '])
            .split(';')
            .map(|p| p.parse().unwrap_or(0))
            .collect();
        let p = |i: usize, default: usize| params.get(i).copied().filter(|&v| v != 0).unwrap_or(default);
        self.break_cluster();
        match (fin, private) {
            ('H', false) => self.now.cursor = ((p(1, 1) - 1).min(self.cols - 1), (p(0, 1) - 1).min(self.rows - 1)),
            ('m', false) => self.sgr(body),
            ('K', false) => {
                let (x, y) = self.now.cursor;
                let from = if params[0] == 0 { x } else { 0 };
                let to = if params[0] == 1 { x + 1 } else { self.cols };
                for c in from..to.min(self.cols) {
                    self.now.cells[y * self.cols + c] = Cell { style: self.erase_style(), ..Cell::default() };
                }
            }
            ('J', false) => {
                if params[0] == 2 || params[0] == 3 {
                    let blank = Cell { style: self.erase_style(), ..Cell::default() };
                    self.now.cells.fill(blank);
                } else {
                    panic!("unhandled erase ESC[{body}J");
                }
            }
            ('q', false) if body.ends_with(' ') => self.now.shape = p(0, 1) as u8,
            ('h' | 'l', true) if body.starts_with('?') => {
                let on = fin == 'h';
                for &mode in &params {
                    match mode {
                        25 => self.now.cursor_shown = on,
                        2026 if on => self.frozen = Some(self.now.clone()),
                        2026 => self.frozen = None,
                        1049 => self.now.cells.fill(Cell::default()),
                        _ => {}
                    }
                }
            }
            ('u' | 'c' | 'p' | 't', _) => {}
            _ => panic!("unhandled sequence ESC[{body}{fin}"),
        }
        Some(end + 1)
    }

    fn erase_style(&self) -> Style {
        Style { bg: self.style.bg, ..Style::default() }
    }

    fn sgr(&mut self, body: &str) {
        let v: Vec<u16> = body.split(';').map(|p| p.parse().unwrap_or(0)).collect();
        let mut i = 0;
        while i < v.len() {
            match v[i] {
                0 => self.style = Style::default(),
                1 => self.style.bold = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.inverse = true,
                9 => self.style.strike = true,
                22 => self.style.bold = false,
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                29 => self.style.strike = false,
                39 => self.style.fg = None,
                49 => self.style.bg = None,
                38 | 48 if v.get(i + 1) == Some(&2) && i + 4 < v.len() => {
                    let rgb = Some([v[i + 2] as u8, v[i + 3] as u8, v[i + 4] as u8]);
                    if v[i] == 38 {
                        self.style.fg = rgb;
                    } else {
                        self.style.bg = rgb;
                    }
                    i += 4;
                }
                n => panic!("unhandled SGR {n} in ESC[{body}m"),
            }
            i += 1;
        }
    }
}

struct Face {
    font: Font,
    upem: f32,
}

impl Face {
    fn load(db: &fontdb::Database, family: &str, bold: bool, italic: bool) -> Option<Face> {
        let query = fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            weight: if bold { fontdb::Weight::BOLD } else { fontdb::Weight::NORMAL },
            style: if italic { fontdb::Style::Italic } else { fontdb::Style::Normal },
            ..Default::default()
        };
        let id = db.query(&query)?;
        let (data, index) = db.with_face_data(id, |data, index| (data.to_vec(), index))?;
        let font = Font::new(data, index)?;
        Some(Face { upem: font.units_per_em() as f32, font })
    }

    fn glyph(&self, c: char) -> Option<GlyphId> {
        self.font.charmap().map_unicode(c)
    }
}

/// Menlo in its four styles, then fonts for what it lacks, then colour emoji (as kitty falls back).
struct Fonts {
    faces: Vec<Face>,
    emoji: usize,
}

const FALLBACKS: &[&str] =
    &["Hiragino Sans", "PingFang SC", "Apple SD Gothic Neo", "Apple Symbols", "STIX Two Math", "Arial Unicode MS"];

impl Fonts {
    fn load() -> Fonts {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let mut faces = vec![];
        for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
            faces.push(Face::load(&db, "Menlo", bold, italic).expect("Menlo (macOS)"));
        }
        faces.extend(FALLBACKS.iter().filter_map(|f| Face::load(&db, f, false, false)));
        faces.push(Face::load(&db, "Apple Color Emoji", false, false).expect("Apple Color Emoji"));
        let emoji = faces.len() - 1;
        Fonts { faces, emoji }
    }
}

struct PathSink(PathBuilder);

impl outline::PathSink for PathSink {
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

/// Glyphs of one cluster in one face: (glyph, x offset, y offset) in font units.
type Run = (usize, Vec<(u32, f32, f32)>);

/// Draws a Screen the way kitty would, at twice the size it is saved at.
struct Painter {
    fonts: Fonts,
    cw: u32,
    ch: u32,
    baseline: f32,
    runs: HashMap<(String, u8), Run>,
    outlines: HashMap<(usize, u32), Option<SkPath>>,
    emoji: HashMap<u32, Option<Pixmap>>,
}

impl Painter {
    fn new() -> Painter {
        let fonts = Fonts::load();
        let menlo = &fonts.faces[0];
        let s = FONT_PX / menlo.upem;
        let zero = menlo.glyph('0').unwrap();
        let advance = menlo.font.glyph_metrics().h_advance(zero) * s;
        let line = menlo.font.metrics().hhea_line.expect("hhea");
        let (ascent, descent) = (line.ascender.to_f32() * s, -line.descender.to_f32() * s);
        let ch = (ascent + descent).ceil() as u32;
        let baseline = ((ch as f32 - (ascent + descent)) / 2.0 + ascent).round();
        Painter {
            cw: advance.round() as u32,
            ch,
            baseline,
            fonts,
            runs: HashMap::new(),
            outlines: HashMap::new(),
            emoji: HashMap::new(),
        }
    }

    fn cell(&self) -> (u16, u16) {
        (self.cw as u16, self.ch as u16)
    }

    /// The face and glyphs for a cluster in a style (0 regular, 1 bold, 2 italic, 3 both).
    fn run(&mut self, text: &str, style: u8) -> Run {
        if let Some(r) = self.runs.get(&(text.to_string(), style)) {
            return r.clone();
        }
        let first = text.chars().next().unwrap();
        let fonts = &self.fonts;
        let emojiish = text.chars().count() > 1
            && text
                .chars()
                .any(|c| matches!(c as u32, 0xFE0F | 0x200D | 0x20E3 | 0x1F3FB..=0x1F3FF | 0x1F1E6..=0x1F1FF));
        let wide = width::char_width(first) == 2;
        let face = if (emojiish || wide) && fonts.faces[fonts.emoji].glyph(first).is_some() {
            fonts.emoji
        } else if fonts.faces[style as usize].glyph(first).is_some() {
            style as usize
        } else {
            (4..fonts.faces.len()).find(|&f| fonts.faces[f].glyph(first).is_some()).unwrap_or(0)
        };
        let f = &fonts.faces[face];
        let mut buf = Buffer::new();
        buf.push_str(text);
        buf.guess_segment_properties();
        harfrust::shape(&ShaperFont::new(&f.font), &mut buf, ShapeOptions::new()).expect("shape");
        let mut x = 0.0;
        let mut glyphs = vec![];
        for (info, pos) in buf.glyph_infos().iter().zip(buf.glyph_positions()) {
            glyphs.push((info.glyph_id, x + pos.x_offset as f32, pos.y_offset as f32));
            x += pos.x_advance as f32;
        }
        let run = (face, glyphs);
        self.runs.insert((text.to_string(), style), run.clone());
        run
    }

    fn outline(&mut self, face: usize, gid: u32) -> Option<SkPath> {
        let fonts = &self.fonts;
        self.outlines
            .entry((face, gid))
            .or_insert_with(|| {
                let mut sink = PathSink(PathBuilder::new());
                let glyph = fonts.faces[face].font.outline_glyphs().get(GlyphId::new(gid))?;
                glyph.draw(&DrawOptions::new(), DrawMemory::Scratch, &mut sink).ok()?;
                sink.0.finish()
            })
            .clone()
    }

    /// A colour emoji as kitty fits it: into the two cells, keeping its shape.
    fn emoji_image(&mut self, gid: u32) -> Option<Pixmap> {
        let face = &self.fonts.faces[self.fonts.emoji];
        let (cw, ch) = (self.cw, self.ch);
        self.emoji
            .entry(gid)
            .or_insert_with(|| {
                let img = face.font.bitmap_strikes().select_bitmap(GlyphId::new(gid), Some(160.0))?;
                let Pixels::Png(data) = img.pixels() else { return None };
                let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
                decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
                let mut reader = decoder.read_info().ok()?;
                let mut buf = vec![0; reader.output_buffer_size()?];
                let info = reader.next_frame(&mut buf).ok()?;
                let rgba = premultiplied(buf[..info.buffer_size()].to_vec());
                let src = Pixmap::from_vec(rgba, IntSize::from_wh(info.width, info.height)?)?;
                let (bw, bh) = (2 * cw, ch);
                let s = (bw as f32 / src.width() as f32).min(bh as f32 / src.height() as f32);
                let mut out = Pixmap::new(bw, bh)?;
                let (w, h) = (src.width() as f32 * s, src.height() as f32 * s);
                let t = Transform::from_row(s, 0.0, 0.0, s, (bw as f32 - w) / 2.0, (bh as f32 - h) / 2.0);
                let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
                out.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
                Some(out)
            })
            .clone()
    }

    fn render(&mut self, s: &Screen, graph: Option<&Image>, overlay: Option<&Image>) -> Pixmap {
        let (cw, ch) = (self.cw, self.ch);
        let view = s.view().clone();
        let mut pm = Pixmap::new(s.cols as u32 * cw + 2 * PAD, s.rows as u32 * ch + 2 * PAD).unwrap();
        pm.fill(color(BACKGROUND));
        let colors = |st: &Style| {
            let (fg, bg) = (st.fg.unwrap_or(FOREGROUND), st.bg.unwrap_or(BACKGROUND));
            if st.inverse { (bg, fg) } else { (fg, bg) }
        };
        for y in 0..s.rows {
            for x in 0..s.cols {
                let c = &view.cells[y * s.cols + x];
                let (_, bg) = colors(&c.style);
                if view.cursor_shown && view.shape <= 2 && view.cursor == (x, y) {
                    fill(&mut pm, cell_rect(x, y, c.width.max(1) as usize, cw, ch), CURSOR);
                } else if bg != BACKGROUND {
                    fill(&mut pm, cell_rect(x, y, 1, cw, ch), bg);
                }
            }
        }
        for y in 0..s.rows {
            for x in 0..s.cols {
                let c = &view.cells[y * s.cols + x];
                if c.width == 0 || c.text.is_empty() {
                    continue;
                }
                let block = view.cursor_shown && view.shape <= 2 && view.cursor == (x, y);
                let (fg, bg) = colors(&c.style);
                self.draw_cell(&mut pm, x, y, c, if block { bg } else { fg });
            }
        }
        if let Some(img) = graph {
            self.place(&mut pm, img);
        }
        if view.cursor_shown {
            let (x, y) = view.cursor;
            let r = cell_rect(x, y, 1, cw, ch);
            let thick = 3.0;
            match view.shape {
                0..=2 => {}
                3 | 4 => fill(&mut pm, Rect::from_xywh(r.x(), r.bottom() - thick, r.width(), thick).unwrap(), CURSOR),
                _ => fill(&mut pm, Rect::from_xywh(r.x(), r.y(), thick, r.height()).unwrap(), CURSOR),
            }
        }
        if let Some(img) = overlay {
            self.place(&mut pm, img);
        }
        pm
    }

    fn draw_cell(&mut self, pm: &mut Pixmap, x: usize, y: usize, c: &Cell, fg: [u8; 3]) {
        let (cw, ch) = (self.cw as f32, self.ch as f32);
        let (left, top) = (PAD as f32 + x as f32 * cw, PAD as f32 + y as f32 * ch);
        let first = c.text.chars().next().unwrap();
        if c.text.chars().count() == 1 && box_drawing(pm, first, left, top, cw, ch, fg) {
            return self.decorate(pm, x, y, c, fg);
        }
        let style = c.style.bold as u8 + 2 * c.style.italic as u8;
        let (face, glyphs) = self.run(&c.text, style);
        if face == self.fonts.emoji {
            if let Some(img) = glyphs.first().and_then(|g| self.emoji_image(g.0)) {
                pm.draw_pixmap(
                    left as i32,
                    top as i32,
                    img.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            }
            return;
        }
        let upem = self.fonts.faces[face].upem;
        let s = FONT_PX / upem;
        let width = c.width as f32 * cw;
        let advance: f32 = glyphs.last().map_or(0.0, |g| g.1) * s;
        let shift = if face >= 4 {
            ((width - advance - self.fonts.faces[face].font.glyph_metrics().h_advance(GlyphId::new(glyphs[0].0)) * s)
                / 2.0)
                .max(0.0)
        } else {
            0.0
        };
        let paint = paint(fg);
        for (gid, gx, gy) in glyphs {
            if let Some(path) = self.outline(face, gid) {
                let t = Transform::from_row(s, 0.0, 0.0, -s, left + shift + gx * s, top + self.baseline - gy * s);
                pm.fill_path(&path, &paint, FillRule::Winding, t, None);
            }
        }
        self.decorate(pm, x, y, c, fg);
    }

    fn decorate(&self, pm: &mut Pixmap, x: usize, y: usize, c: &Cell, fg: [u8; 3]) {
        let (cw, ch) = (self.cw as f32, self.ch as f32);
        let (left, top) = (PAD as f32 + x as f32 * cw, PAD as f32 + y as f32 * ch);
        let w = c.width.max(1) as f32 * cw;
        let thick = (FONT_PX / 13.0).round();
        if c.style.underline {
            let yy = (top + self.baseline + FONT_PX * 0.12).round();
            fill(pm, Rect::from_xywh(left, yy, w, thick).unwrap(), fg);
        }
        if c.style.strike {
            let yy = (top + self.baseline - FONT_PX * 0.3).round();
            fill(pm, Rect::from_xywh(left, yy, w, thick).unwrap(), fg);
        }
    }

    /// An image the app placed, scaled to the cells it asked for.
    fn place(&self, pm: &mut Pixmap, img: &Image) {
        let cols: f32 = img.keys.get("c").and_then(|v| v.parse().ok()).unwrap_or(img.w as f32 / self.cw as f32);
        let rows: f32 = img.keys.get("r").and_then(|v| v.parse().ok()).unwrap_or(img.h as f32 / self.ch as f32);
        let rgba = premultiplied(img.rgba.clone());
        let src = Pixmap::from_vec(rgba, IntSize::from_wh(img.w as u32, img.h as u32).unwrap()).unwrap();
        let (sx, sy) = (cols * self.cw as f32 / img.w as f32, rows * self.ch as f32 / img.h as f32);
        let (x, y) = (PAD as f32 + img.at.1 as f32 * self.cw as f32, PAD as f32 + img.at.0 as f32 * self.ch as f32);
        let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
        pm.draw_pixmap(0, 0, src.as_ref(), &paint, Transform::from_row(sx, 0.0, 0.0, sy, x, y), None);
    }
}

/// Straight alpha (as PNGs and kitty images carry it) to the premultiplied alpha tiny-skia draws.
fn premultiplied(mut rgba: Vec<u8>) -> Vec<u8> {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3] as u16;
        for c in &mut p[..3] {
            *c = (*c as u16 * a / 255) as u8;
        }
    }
    rgba
}

fn color(c: [u8; 3]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], 255)
}

fn paint(c: [u8; 3]) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(color(c));
    p.anti_alias = true;
    p
}

fn fill(pm: &mut Pixmap, r: Rect, c: [u8; 3]) {
    let mut p = paint(c);
    p.anti_alias = false;
    pm.fill_rect(r, &p, Transform::identity(), None);
}

fn cell_rect(x: usize, y: usize, w: usize, cw: u32, ch: u32) -> Rect {
    Rect::from_xywh((PAD + x as u32 * cw) as f32, (PAD + y as u32 * ch) as f32, (w as u32 * cw) as f32, ch as f32)
        .unwrap()
}

/// kitty draws box-drawing and block characters itself, so lines meet across cells: the light
/// lines and corners, and the block elements, drawn here the same way. False for anything else.
fn box_drawing(pm: &mut Pixmap, c: char, x: f32, y: f32, w: f32, h: f32, fg: [u8; 3]) -> bool {
    let t = (FONT_PX / 13.0).round().max(1.0);
    let (cx, cy) = ((x + w / 2.0 - t / 2.0).round(), (y + h / 2.0 - t / 2.0).round());
    let arms = match c {
        '─' => (false, false, true, true),
        '│' => (true, true, false, false),
        '┌' | '╭' => (false, true, false, true),
        '┐' | '╮' => (false, true, true, false),
        '└' | '╰' => (true, false, false, true),
        '┘' | '╯' => (true, false, true, false),
        '├' => (true, true, false, true),
        '┤' => (true, true, true, false),
        '┬' => (false, true, true, true),
        '┴' => (true, false, true, true),
        '┼' => (true, true, true, true),
        _ => {
            let r = match c {
                '█' => (0.0, 0.0, 1.0, 1.0),
                '▀' => (0.0, 0.0, 1.0, 0.5),
                '▄' => (0.0, 0.5, 1.0, 0.5),
                '▌' => (0.0, 0.0, 0.5, 1.0),
                '▐' => (0.5, 0.0, 0.5, 1.0),
                '▏' => (0.0, 0.0, 0.125, 1.0),
                '▕' => (0.875, 0.0, 0.125, 1.0),
                '▁' => (0.0, 0.875, 1.0, 0.125),
                '▔' => (0.0, 0.0, 1.0, 0.125),
                _ => return false,
            };
            fill(pm, Rect::from_xywh(x + r.0 * w, y + r.1 * h, r.2 * w, r.3 * h).unwrap(), fg);
            return true;
        }
    };
    let (up, down, left, right) = arms;
    if up {
        fill(pm, Rect::from_ltrb(cx, y, cx + t, cy + t).unwrap(), fg);
    }
    if down {
        fill(pm, Rect::from_ltrb(cx, cy, cx + t, y + h).unwrap(), fg);
    }
    if left {
        fill(pm, Rect::from_ltrb(x, cy, cx + t, cy + t).unwrap(), fg);
    }
    if right {
        fill(pm, Rect::from_ltrb(cx, cy, x + w, cy + t).unwrap(), fg);
    }
    true
}

/// Half the size, each pixel the mean of four: the saved image, sharp at the README's width.
fn halve(pm: &Pixmap) -> Pixmap {
    let (w, h) = (pm.width() / 2, pm.height() / 2);
    let src = pm.data();
    let mut out = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            for k in 0..4 {
                let at = |dx: usize, dy: usize| src[((2 * y + dy) * pm.width() as usize + 2 * x + dx) * 4 + k] as u32;
                out[(y * w as usize + x) * 4 + k] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
            }
        }
    }
    Pixmap::from_vec(out, IntSize::from_wh(w, h).unwrap()).unwrap()
}

/// The app running in the fake kitty, with the screen it draws.
struct Session {
    dir: tempfile::TempDir,
    k: FakeKitty,
    screen: Screen,
    painter: Painter,
}

impl Session {
    /// The demo vault with `note` open, at `cols` x `rows`, default settings plus `config`.
    fn start(cols: u16, rows: u16, config: &str, note: &str) -> Session {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir_all(home.join("config/lethyn")).unwrap();
        let config = config.replace("{home}", &home.to_string_lossy());
        std::fs::write(home.join("config/lethyn/lethyn.yml"), config).unwrap();
        let painter = Painter::new();
        let env = |k: &str, v: &str| (k.to_string(), home.join(v).to_string_lossy().into_owned());
        let o = Options {
            cols,
            rows,
            cell: painter.cell(),
            env: vec![
                env("HOME", ""),
                env("XDG_CONFIG_HOME", "config"),
                env("XDG_CACHE_HOME", "cache"),
                env("XDG_STATE_HOME", "state"),
            ],
            ..Options::default()
        };
        let args: Vec<String> = ["--open", note].map(String::from).into();
        let mut k = FakeKitty::start(Path::new(env!("CARGO_BIN_EXE_lethyn")), &args, o);
        let title = note.rsplit('/').next().unwrap().to_string();
        k.wait_for("the note", 15.0, move |k| k.line(0).contains(&title));
        k.settle(1.0);
        Session { dir, k, screen: Screen::new(cols as usize, rows as usize), painter }
    }

    /// Put the showcase note's line `text` at the top of the editor (vim: its number, G, zt).
    fn scroll_to(&mut self, text: &str) {
        let note = std::fs::read_to_string(self.dir.path().join("cache/lethyn/demo-vault/test.md")).unwrap();
        let line = note.lines().position(|l| l == text).expect("the line") + 1;
        let keys: Vec<String> =
            line.to_string().chars().map(String::from).chain(["G", "z", "t"].map(String::from)).collect();
        self.k.key(&keys.iter().map(String::as_str).collect::<Vec<_>>());
        self.k.settle(0.6);
    }

    fn frame(&mut self) -> Pixmap {
        self.screen.feed(&self.k.raw());
        let graph = self.k.graph_shown().then(|| self.k.image());
        let overlay = self.k.overlay();
        halve(&self.painter.render(&self.screen, graph.as_ref(), overlay.as_ref()))
    }

    /// Wait until nothing in `dir` grows any more (an export finished writing).
    fn settle_files(&mut self, dir: &Path) {
        let size =
            || std::fs::read_dir(dir).unwrap().flatten().map(|e| e.metadata().map_or(0, |m| m.len())).sum::<u64>();
        let mut last = size();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = size();
            if now == last {
                return;
            }
            last = now;
        }
    }

    fn shot(&mut self, name: &str) {
        self.k.settle(0.6);
        let pm = self.frame();
        pm.save_png(media_dir().join(name)).unwrap();
    }
}

/// Frames as they were shown, each with the time it appeared.
#[derive(Default)]
struct Recording {
    frames: Vec<(Pixmap, Instant)>,
}

/// About 15 frames a second: smooth enough for typing and the graph, small enough to load fast.
const TICK: Duration = Duration::from_millis(66);

impl Session {
    /// Record what the app shows for `ms` milliseconds.
    fn record(&mut self, rec: &mut Recording, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        loop {
            let t = Instant::now();
            let f = self.frame();
            rec.frames.push((f, t));
            let next = t + TICK;
            if next >= end {
                std::thread::sleep(end.saturating_duration_since(Instant::now()));
                break;
            }
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    }

    fn press(&mut self, rec: &mut Recording, key: &str, ms: u64) {
        self.k.key(&[key]);
        self.record(rec, ms);
    }

    /// Type `text` a character at a time, as a person would.
    fn type_slowly(&mut self, rec: &mut Recording, text: &str) {
        for c in text.chars() {
            self.k.send(c.to_string().as_bytes());
            self.record(rec, 90);
        }
    }
}

/// A looping GIF: each frame only where it changed, the last one held for `hold` ms.
fn write_gif(name: &str, rec: &Recording, hold: u64) {
    let mut shown: Vec<(&Pixmap, u64)> = vec![];
    for (i, (pm, t)) in rec.frames.iter().enumerate() {
        let until = rec.frames.get(i + 1).map_or(*t + Duration::from_millis(hold), |f| f.1);
        let ms = until.duration_since(*t).as_millis() as u64;
        match shown.last_mut() {
            Some((last, d)) if last.data() == pm.data() => *d += ms,
            _ => shown.push((pm, ms)),
        }
    }
    let (w, h) = (shown[0].0.width(), shown[0].0.height());
    let file = std::fs::File::create(media_dir().join(name)).unwrap();
    let mut enc = gif::Encoder::new(file, w as u16, h as u16, &[]).unwrap();
    enc.set_repeat(gif::Repeat::Infinite).unwrap();
    let mut prev: Option<&Pixmap> = None;
    let mut carry = 0u64;
    for (pm, ms) in shown {
        let (x0, y0, x1, y1) = match prev {
            None => (0, 0, w, h),
            Some(p) => match changed(p, pm) {
                Some(r) => r,
                None => {
                    carry += ms;
                    continue;
                }
            },
        };
        let (cw, chh) = (x1 - x0, y1 - y0);
        let mut crop = Vec::with_capacity((cw * chh * 4) as usize);
        for y in y0..y1 {
            let row = (y * w) as usize * 4;
            crop.extend_from_slice(&pm.data()[row + x0 as usize * 4..row + x1 as usize * 4]);
        }
        let mut f = gif::Frame::from_rgba_speed(cw as u16, chh as u16, &mut crop, 10);
        (f.left, f.top) = (x0 as u16, y0 as u16);
        f.dispose = gif::DisposalMethod::Keep;
        f.delay = (((ms + carry) as f64 / 10.0).round() as u16).max(2);
        carry = 0;
        enc.write_frame(&f).unwrap();
        prev = Some(pm);
    }
}

/// The box (left, top, right, bottom) around the pixels that differ, if any do.
fn changed(a: &Pixmap, b: &Pixmap) -> Option<(u32, u32, u32, u32)> {
    let w = a.width();
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (i, (p, q)) in a.pixels().iter().zip(b.pixels()).enumerate() {
        if p != q {
            let (x, y) = (i as u32 % w, i as u32 / w);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
    }
    (x1 > 0).then_some((x0, y0, x1, y1))
}

#[test]
#[ignore]
fn readme_media() {
    std::fs::create_dir_all(media_dir()).unwrap();

    let mut s = Session::start(160, 50, "editor:\n  view: live\n", "test");
    s.scroll_to("## Text");
    s.shot("live-preview.png");
    s.k.key_down("esc");
    s.k.wait_for("the cheatsheet", 10.0, |k| k.overlay().is_some());
    s.shot("cheatsheet.png");
    s.k.key_up("esc");
    drop(s);

    let mut s = Session::start(160, 50, "editor:\n  view: split\n", "test");
    s.scroll_to("## Tables");
    s.shot("side-by-side.png");
    drop(s);

    let mut s = Session::start(130, 40, "", "test");
    s.scroll_to("## Text");
    let mut rec = Recording::default();
    s.record(&mut rec, 1200);
    for _ in 0..3 {
        s.press(&mut rec, "f3", 900);
        s.press(&mut rec, "enter", 1800);
    }
    write_gif("views.gif", &rec, 600);
    drop(s);

    let mut s = Session::start(130, 40, "", "Movies/The Iron Hour");
    let mut rec = Recording::default();
    s.record(&mut rec, 1000);
    s.press(&mut rec, "G", 300);
    s.press(&mut rec, "i", 400);
    s.type_slowly(&mut rec, "- [[Clea I");
    s.record(&mut rec, 700);
    s.press(&mut rec, "enter", 700);
    s.press(&mut rec, "enter", 300);
    s.type_slowly(&mut rec, "[[Bru");
    s.record(&mut rec, 700);
    s.press(&mut rec, "enter", 700);
    s.press(&mut rec, "esc", 2500);
    write_gif("link.gif", &rec, 1500);
    drop(s);

    let config = "export:\n  folder: {home}/out\n  gif_max_width: 640\n  gif_fps: 20\n";
    let mut s = Session::start(130, 40, config, "test");
    s.k.key(&["f6"]);
    let out = s.dir.path().join("out");
    s.k.wait_for("the recording", 60.0, |_| {
        std::fs::read_dir(&out).is_ok_and(|d| d.flatten().any(|e| e.path().extension().is_some_and(|x| x == "gif")))
    });
    s.settle_files(&out);
    let gif = std::fs::read_dir(&out)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "gif"));
    std::fs::copy(gif.unwrap(), media_dir().join("time-lapse.gif")).unwrap();
}
