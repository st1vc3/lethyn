//! Fast rasterizers for what the graph has thousands of: thin anti-aliased line segments (the
//! static edges) and small discs (the nodes).
//!
//! tiny-skia strokes a path by filling its outline, which costs a scanline the width of the
//! image per row the path touches; with thousands of edges that dominated the frame. Here each
//! segment computes its own coverage analytically, only over the pixels near it. Segments of one
//! paint merge into a coverage buffer by maximum (so crossings don't double up, like a single
//! path), and the buffer is painted once.

use tiny_skia::{Color, Pixmap};

/// Coverage for one paint, the size of the frame. Reused between batches and frames.
#[derive(Default)]
pub struct Coverage {
    w: usize,
    h: usize,
    data: Vec<u8>,
    /// the rectangle touched since the last paint: x0, y0, x1, y1 (exclusive)
    dirty: Option<(usize, usize, usize, usize)>,
}

/// The x range where `a * x + b` lies in [lo, hi] (all x when `a` is 0 and it holds).
fn solve(a: f64, b: f64, lo: f64, hi: f64) -> Option<(f64, f64)> {
    if a.abs() < 1e-12 {
        return (lo <= b && b <= hi).then_some((f64::NEG_INFINITY, f64::INFINITY));
    }
    let (p, q) = ((lo - b) / a, (hi - b) / a);
    Some((p.min(q), p.max(q)))
}

impl Coverage {
    /// Size for a frame (keeps the allocation when the size is unchanged).
    pub fn reset(&mut self, w: usize, h: usize) {
        if (self.w, self.h) != (w, h) {
            (self.w, self.h) = (w, h);
            self.data = vec![0; w * h];
            self.dirty = None;
        }
    }

    /// Add a segment `width` pixels wide with butt ends.
    pub fn segment(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = dx.hypot(dy);
        if !len.is_finite() || len < 1e-9 || width <= 0.0 {
            return;
        }
        let (ux, uy) = (dx / len, dy / len);
        let hw = width / 2.0;
        // Pixels within half a pixel of the band can be partly covered.
        let reach = hw + 0.5;
        let ymin = (y0.min(y1) - reach - 1.0).floor().max(0.0) as usize;
        let ymax = ((y0.max(y1) + reach + 1.0).ceil().max(0.0) as usize).min(self.h);
        let xlo = (x0.min(x1) - reach - 1.0).floor().max(0.0);
        let xhi = ((x0.max(x1) + reach + 1.0).ceil()).min(self.w as f64);
        if ymin >= ymax || xlo >= xhi {
            return;
        }
        let (mut dx0, mut dy0, mut dx1, mut dy1) = (usize::MAX, usize::MAX, 0, 0);
        for y in ymin..ymax {
            let py = y as f64 + 0.5 - y0;
            // Distance across the line: -uy * px + ux * py; along it: ux * px + uy * py.
            let Some((a0, a1)) = solve(-uy, ux * py, -reach, reach) else { continue };
            let Some((b0, b1)) = solve(ux, uy * py, -0.5, len + 0.5) else { continue };
            let from = (a0.max(b0) + x0 - 0.5).floor().max(xlo);
            let to = ((a1.min(b1) + x0 + 0.5).ceil()).min(xhi);
            if from >= to {
                continue;
            }
            let (from, to) = (from as usize, to as usize);
            let row = &mut self.data[y * self.w..(y + 1) * self.w];
            let mut touched = false;
            for (x, cell) in row.iter_mut().enumerate().take(to).skip(from) {
                let px = x as f64 + 0.5 - x0;
                let across = (-uy * px + ux * py).abs();
                let along = ux * px + uy * py;
                let side = (hw + 0.5 - across).clamp(0.0, 1.0);
                let ends = (along + 0.5).clamp(0.0, 1.0) * (len - along + 0.5).clamp(0.0, 1.0);
                let c = (side * ends * 255.0 + 0.5) as u8;
                if c > *cell {
                    *cell = c;
                }
                touched |= c > 0;
            }
            if touched {
                (dx0, dx1, dy0, dy1) = (dx0.min(from), dx1.max(to), dy0.min(y), dy1.max(y + 1));
            }
        }
        if dy1 > 0 {
            self.dirty = Some(match self.dirty {
                Some((a, b, c, d)) => (a.min(dx0), b.min(dy0), c.max(dx1), d.max(dy1)),
                None => (dx0, dy0, dx1, dy1),
            });
        }
    }

    /// Paint the coverage in `color` (source-over), then clear it for the next batch.
    pub fn paint(&mut self, pm: &mut Pixmap, color: Color) {
        let Some((x0, y0, x1, y1)) = self.dirty.take() else { return };
        let src = color.premultiply().to_color_u8();
        let (sr, sg, sb, sa) = (src.red() as u32, src.green() as u32, src.blue() as u32, src.alpha() as u32);
        let pw = pm.width() as usize;
        let data = pm.data_mut();
        for y in y0..y1 {
            let cov = &mut self.data[y * self.w + x0..y * self.w + x1];
            let row = &mut data[(y * pw + x0) * 4..(y * pw + x1) * 4];
            for (m, px) in cov.iter_mut().zip(row.as_chunks_mut::<4>().0) {
                let k = *m as u32;
                if k == 0 {
                    continue;
                }
                *m = 0;
                let a = sa * k / 255;
                let inv = 255 - a;
                px[0] = (sr * k / 255 + px[0] as u32 * inv / 255) as u8;
                px[1] = (sg * k / 255 + px[1] as u32 * inv / 255) as u8;
                px[2] = (sb * k / 255 + px[2] as u32 * inv / 255) as u8;
                px[3] = (a + px[3] as u32 * inv / 255) as u8;
            }
        }
    }
}

/// Fill an anti-aliased disc (source-over), its edge coverage from the distance to the centre.
pub fn disc(pm: &mut Pixmap, cx: f64, cy: f64, r: f64, color: Color) {
    if !(cx.is_finite() && cy.is_finite() && r > 0.0) {
        return;
    }
    let (w, h) = (pm.width() as f64, pm.height() as f64);
    let (x0, x1) = ((cx - r - 1.0).floor().max(0.0), (cx + r + 1.0).ceil().min(w));
    let (y0, y1) = ((cy - r - 1.0).floor().max(0.0), (cy + r + 1.0).ceil().min(h));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let src = color.premultiply().to_color_u8();
    let (sr, sg, sb, sa) = (src.red() as u32, src.green() as u32, src.blue() as u32, src.alpha() as u32);
    let pw = pm.width() as usize;
    let data = pm.data_mut();
    for y in y0 as usize..y1 as usize {
        let dy = y as f64 + 0.5 - cy;
        for x in x0 as usize..x1 as usize {
            let dx = x as f64 + 0.5 - cx;
            // Coverage falls off over the pixel on the rim; tiny discs keep their area.
            let k = ((r + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0).min(r * r * std::f64::consts::PI) * 255.0
                + 0.5) as u32;
            if k == 0 {
                continue;
            }
            let px = &mut data[(y * pw + x) * 4..][..4];
            let a = sa * k / 255;
            let inv = 255 - a;
            px[0] = (sr * k / 255 + px[0] as u32 * inv / 255) as u8;
            px[1] = (sg * k / 255 + px[1] as u32 * inv / 255) as u8;
            px[2] = (sb * k / 255 + px[2] as u32 * inv / 255) as u8;
            px[3] = (a + px[3] as u32 * inv / 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cov(w: usize, h: usize) -> Coverage {
        let mut c = Coverage::default();
        c.reset(w, h);
        c
    }

    #[test]
    fn horizontal_line_covers_its_rows_fully_and_nothing_else() {
        let mut c = cov(20, 10);
        c.segment(2.0, 5.0, 18.0, 5.0, 2.0); // rows 4 and 5, columns 2..18
        for y in 0..10 {
            for x in 0..20 {
                let v = c.data[y * 20 + x];
                let inside = (4..6).contains(&y) && (2..18).contains(&x);
                assert_eq!(v, if inside { 255 } else { 0 }, "({x}, {y})");
            }
        }
    }

    #[test]
    fn diagonal_line_has_soft_edges_and_the_right_area() {
        let mut c = cov(40, 40);
        c.segment(5.0, 5.0, 35.0, 35.0, 1.5);
        let total: f64 = c.data.iter().map(|&v| v as f64 / 255.0).sum();
        let expected = 30.0 * 2f64.sqrt() * 1.5;
        assert!((total / expected - 1.0).abs() < 0.05, "{total} vs {expected}");
        assert!(c.data.iter().any(|&v| v > 0 && v < 255)); // anti-aliased
    }

    #[test]
    fn discs_have_the_right_area_and_soft_rims() {
        let mut pm = Pixmap::new(40, 40).unwrap();
        disc(&mut pm, 20.0, 20.0, 8.0, Color::from_rgba8(255, 255, 255, 255));
        let total: f64 = pm.data().chunks(4).map(|p| p[3] as f64 / 255.0).sum();
        let expected = std::f64::consts::PI * 64.0;
        assert!((total / expected - 1.0).abs() < 0.03, "{total} vs {expected}");
        assert_eq!(pm.data()[(20 * 40 + 20) * 4 + 3], 255);
        assert!(pm.data().chunks(4).any(|p| p[3] > 0 && p[3] < 255));
        disc(&mut pm, -50.0, f64::NAN, 3.0, Color::WHITE); // off-screen and invalid: nothing
    }

    #[test]
    fn crossings_take_the_maximum_and_offscreen_segments_are_skipped() {
        let mut c = cov(20, 20);
        c.segment(0.0, 10.0, 20.0, 10.0, 2.0);
        c.segment(10.0, 0.0, 10.0, 20.0, 2.0);
        assert_eq!(c.data[9 * 20 + 9], 255);
        c.segment(-100.0, -50.0, -10.0, -5.0, 3.0);
        c.segment(f64::NAN, 0.0, 5.0, 5.0, 1.0);
        let mut pm = Pixmap::new(20, 20).unwrap();
        c.paint(&mut pm, Color::from_rgba8(255, 0, 0, 255));
        assert!(c.data.iter().all(|&v| v == 0)); // cleared for the next batch
        assert_eq!(pm.data()[(9 * 20 + 9) * 4], 255);
        assert_eq!(pm.data()[(2 * 20 + 2) * 4], 0);
    }
}
