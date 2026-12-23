//! Export the graph view: a PNG of the current frame, or a GIF recording of the animation.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use crate::clock;
use crate::config::home;
use crate::theme::Rgb;

pub fn export_dir(preferred: Option<&Path>) -> PathBuf {
    if let Some(p) = preferred {
        return crate::config::expand_user(p);
    }
    let pictures = home().join("Pictures");
    if pictures.is_dir() { pictures } else { home() }
}

/// A fresh `graph-YYYYMMDD-HHMMSS<suffix>` path in `folder` that doesn't exist yet.
pub fn stamp_path(folder: &Path, suffix: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let base = jiff::ZonedDateTime::now().strftime("graph-%Y%m%d-%H%M%S").to_string();
    let mut path = folder.join(format!("{base}{suffix}"));
    let mut n = 1;
    while path.exists() {
        path = folder.join(format!("{base}-{n}{suffix}"));
        n += 1;
    }
    Ok(path)
}

/// An RGB picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<u8>,
}

/// An opaque picture of a straight-alpha RGBA graph frame: a transparent one goes onto `back`.
pub fn flatten(rgba: &[u8], w: usize, h: usize, back: Rgb) -> Image {
    let rgb = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let a = p[3] as u32;
            let mix = move |c: u8, b: u8| ((c as u32 * a + b as u32 * (255 - a) + 127) / 255) as u8;
            [mix(p[0], back[0]), mix(p[1], back[1]), mix(p[2], back[2])]
        })
        .collect();
    Image { w, h, rgb }
}

/// Resample along one axis with a triangle filter widened by the scale (Pillow's BILINEAR),
/// so downscaling averages instead of skipping pixels.
fn resample_axis(src: &[u8], (w, h): (usize, usize), out_len: usize, horizontal: bool) -> Vec<u8> {
    let in_len = if horizontal { w } else { h };
    let scale = in_len as f64 / out_len as f64;
    let support = scale.max(1.0);
    let (ow, oh) = if horizontal { (out_len, h) } else { (w, out_len) };
    let mut out = vec![0u8; ow * oh * 3];
    for o in 0..out_len {
        let center = (o as f64 + 0.5) * scale;
        let lo = ((center - support).floor().max(0.0)) as usize;
        let hi = ((center + support).ceil() as usize).min(in_len);
        let weights: Vec<(usize, f64)> = (lo..hi)
            .map(|i| (i, (1.0 - ((i as f64 + 0.5 - center) / support).abs()).max(0.0)))
            .filter(|(_, wt)| *wt > 0.0)
            .collect();
        let total: f64 = weights.iter().map(|(_, wt)| wt).sum();
        let lines = if horizontal { h } else { w };
        for l in 0..lines {
            let mut acc = [0.0f64; 3];
            for &(i, wt) in &weights {
                let p = if horizontal { (l * w + i) * 3 } else { (i * w + l) * 3 };
                for c in 0..3 {
                    acc[c] += src[p + c] as f64 * wt;
                }
            }
            let q = if horizontal { (l * ow + o) * 3 } else { (o * ow + l) * 3 };
            for c in 0..3 {
                out[q + c] = (acc[c] / total).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

pub fn resize(img: &Image, w: usize, h: usize) -> Image {
    if (w, h) == (img.w, img.h) {
        return img.clone();
    }
    let tmp = resample_axis(&img.rgb, (img.w, img.h), w, true);
    Image { w, h, rgb: resample_axis(&tmp, (w, img.h), h, false) }
}

pub fn save_png(img: &Image, path: &Path) -> std::io::Result<()> {
    write_png(path, img.w, img.h, png::ColorType::Rgb, &img.rgb)
}

pub fn write_png(path: &Path, w: usize, h: usize, color: png::ColorType, data: &[u8]) -> std::io::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, w as u32, h as u32);
    enc.set_color(color);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    writer.write_image_data(data).map_err(std::io::Error::other)?;
    writer.finish().map_err(std::io::Error::other)
}

/// Collects graph frames (throttled and downscaled) and encodes them to a GIF.
pub struct Recorder {
    pub start: f64,
    /// frames kept per second
    pub fps: u32,
    /// recordings are downscaled to keep files shareable
    pub max_width: usize,
    /// recording stops (and saves) on its own after this
    pub max_seconds: f64,
    pub frames: Vec<Image>,
    pub times: Vec<f64>,
}

impl Recorder {
    pub fn new(now: f64, fps: u32, max_width: usize, max_seconds: f64) -> Recorder {
        Recorder { start: now, fps, max_width, max_seconds, frames: vec![], times: vec![] }
    }

    pub fn elapsed(&self) -> f64 {
        clock::now() - self.start
    }

    pub fn full(&self) -> bool {
        self.elapsed() >= self.max_seconds
    }

    pub fn add(&mut self, frame: Image, now: f64) {
        if self.times.last().is_some_and(|&t| now - t < 1.0 / self.fps as f64 - 1e-3) {
            return;
        }
        let mut img = frame;
        if img.w > self.max_width {
            let h = ((img.h as f64 * self.max_width as f64 / img.w as f64).round() as usize).max(1);
            img = resize(&img, self.max_width, h);
        }
        if let Some(first) = self.frames.first()
            && (img.w, img.h) != (first.w, first.h)
        {
            img = resize(&img, first.w, first.h); // pane resized mid-recording
        }
        self.frames.push(img);
        self.times.push(now);
    }

    /// Per-frame display time in ms (frames only arrive while something moves).
    pub fn durations(&self, end: f64) -> Vec<u32> {
        let last = *self.times.last().unwrap_or(&end);
        let mut ends: Vec<f64> = self.times[1.min(self.times.len())..].to_vec();
        ends.push(end.max(last + 1.0 / self.fps as f64));
        self.times.iter().zip(ends).map(|(a, b)| (((b - a) * 1000.0).round() as u32).max(20)).collect()
    }

    pub fn save(&self, path: &Path, end: f64) -> std::io::Result<()> {
        if self.frames.is_empty() {
            return Err(std::io::Error::other("nothing was recorded"));
        }
        let durations = self.durations(end);
        // Like Pillow: a frame identical to the previous one only lengthens it, and each frame
        // stores just the rectangle that changed (the previous frame stays underneath).
        let mut parts: Vec<(Rect, u32)> = vec![];
        let mut sources: Vec<usize> = vec![];
        for (i, f) in self.frames.iter().enumerate() {
            let rect = if i == 0 { Some(Rect { x: 0, y: 0, w: f.w, h: f.h }) } else { changed(&self.frames[i - 1], f) };
            match rect {
                Some(r) => {
                    parts.push((r, durations[i]));
                    sources.push(i);
                }
                None => parts.last_mut().unwrap().1 += durations[i],
            }
        }
        // Quantising is the slow part; frames are independent, so spread them over the cores.
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let chunk = sources.len().div_ceil(threads).max(1);
        let encoded: Vec<gif::Frame<'static>> = std::thread::scope(|s| {
            let jobs: Vec<_> = sources
                .chunks(chunk)
                .zip(parts.chunks(chunk))
                .map(|(idx, rects)| {
                    s.spawn(move || {
                        idx.iter()
                            .zip(rects)
                            .map(|(&i, &(r, ms))| {
                                let crop = r.crop(&self.frames[i]);
                                let mut f = gif::Frame::from_rgb_speed(r.w as u16, r.h as u16, &crop, 10);
                                (f.left, f.top) = (r.x as u16, r.y as u16);
                                f.delay = ((ms as f64 / 10.0).round() as u16).max(2);
                                f.dispose = gif::DisposalMethod::Keep;
                                f
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            jobs.into_iter().flat_map(|j| j.join().expect("GIF worker panicked")).collect()
        });
        let first = &self.frames[0];
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = gif::Encoder::new(file, first.w as u16, first.h as u16, &[]).map_err(std::io::Error::other)?;
        enc.set_repeat(gif::Repeat::Infinite).map_err(std::io::Error::other)?;
        for f in &encoded {
            enc.write_frame(f).map_err(std::io::Error::other)?;
        }
        Ok(())
    }

    /// Encode on a background thread so the UI keeps running; the result goes to `done`.
    pub fn save_async(self, path: PathBuf, end: f64, done: Sender<Result<PathBuf, String>>) {
        std::thread::spawn(move || {
            let result = self.save(&path, end).map(|_| path).map_err(|e| e.to_string());
            let _ = done.send(result);
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Rect {
    fn crop(&self, img: &Image) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h * 3);
        for y in self.y..self.y + self.h {
            let start = (y * img.w + self.x) * 3;
            out.extend_from_slice(&img.rgb[start..start + self.w * 3]);
        }
        out
    }
}

/// The bounding box of the pixels that differ between two same-sized frames.
fn changed(a: &Image, b: &Image) -> Option<Rect> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..b.h {
        let row = y * b.w * 3..(y + 1) * b.w * 3;
        let (ra, rb) = (&a.rgb[row.clone()], &b.rgb[row]);
        if ra == rb {
            continue;
        }
        let first = (0..b.w).find(|&x| ra[x * 3..x * 3 + 3] != rb[x * 3..x * 3 + 3]).unwrap();
        let last = (0..b.w).rev().find(|&x| ra[x * 3..x * 3 + 3] != rb[x * 3..x * 3 + 3]).unwrap();
        (x0, x1, y0, y1) = (x0.min(first), x1.max(last), y0.min(y), y);
    }
    (x0 != usize::MAX).then(|| Rect { x: x0, y: y0, w: x1 - x0 + 1, h: y1 - y0 + 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, v: u8) -> Image {
        Image { w, h, rgb: vec![v; w * h * 3] }
    }

    fn gif_frames(path: &Path) -> (usize, (u16, u16), bool) {
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut d = opts.read_info(std::fs::File::open(path).unwrap()).unwrap();
        let size = (d.width(), d.height());
        let mut n = 0;
        while d.read_next_frame().unwrap().is_some() {
            n += 1;
        }
        let looped = matches!(d.repeat(), gif::Repeat::Infinite);
        (n, size, looped)
    }

    #[test]
    fn recorder_throttles_and_times_frames() {
        let d = tempfile::tempdir().unwrap();
        let mut rec = Recorder::new(0.0, 30, 960, 60.0);
        for (i, t) in [0.0, 0.01, 0.05, 0.5].into_iter().enumerate() {
            rec.add(frame(40, 30, i as u8 * 60), t); // 0.01 is dropped (over 30 fps)
        }
        assert_eq!(rec.frames.len(), 3);
        assert_eq!(rec.durations(1.0), [50, 450, 500]);
        let out = d.path().join("a.gif");
        rec.save(&out, 1.0).unwrap();
        assert_eq!(gif_frames(&out), (3, (40, 30), true));
    }

    #[test]
    fn identical_frames_merge_and_changes_are_cropped() {
        let d = tempfile::tempdir().unwrap();
        let mut rec = Recorder::new(0.0, 30, 960, 60.0);
        let a = frame(20, 10, 0);
        let mut b = a.clone();
        b.rgb[(5 * 20 + 7) * 3] = 255;
        for (img, t) in [(a.clone(), 0.0), (a.clone(), 0.1), (b.clone(), 0.2)] {
            rec.add(img, t);
        }
        assert_eq!(changed(&a, &b), Some(Rect { x: 7, y: 5, w: 1, h: 1 }));
        let out = d.path().join("m.gif");
        rec.save(&out, 1.0).unwrap();
        assert_eq!(gif_frames(&out).0, 2);
    }

    #[test]
    fn recorder_downscales_wide_frames() {
        let mut rec = Recorder::new(0.0, 30, 960, 60.0);
        rec.add(frame(1920, 1000, 128), 0.0);
        assert_eq!((rec.frames[0].w, rec.frames[0].h), (960, 500));
        assert!(rec.frames[0].rgb.iter().all(|&v| v == 128)); // averaging keeps flat colour
    }

    #[test]
    fn stamp_path_never_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let a = stamp_path(d.path(), ".png").unwrap();
        let named = regex::Regex::new(r"^graph-\d{8}-\d{6}\.png$").unwrap();
        assert!(named.is_match(&a.file_name().unwrap().to_string_lossy()), "{a:?}");
        std::fs::write(&a, b"").unwrap();
        assert_ne!(stamp_path(d.path(), ".png").unwrap(), a);
    }

    #[test]
    fn transparent_frames_flatten_onto_the_background() {
        let img = flatten(&[255, 0, 0, 255, 0, 0, 0, 0, 255, 255, 255, 128], 3, 1, [30, 30, 30]);
        assert_eq!(img.rgb, [255, 0, 0, 30, 30, 30, 143, 143, 143]);
    }
}
