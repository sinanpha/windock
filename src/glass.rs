//! Glass tiles after macOS: what is behind a panel, blurred, under a thin bright edge.
//!
//! The screen is copied once, right before the panel shows, at a fraction of its size: the blur
//! leaves nothing finer anyway, and it keeps the copy and the blur below a few milliseconds.

use tiny_skia::*;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::*;

use crate::gfx::{self, Rgba};

/// One pixel of the blurred copy stands for this many points.
const CELL: f32 = 4.0;
const BLUR: usize = 6;
/// Laid over the blur, so white text can be read over a white window too.
const SHADE: [f32; 3] = [34.0, 35.0, 42.0];
const SHADE_AMOUNT: f32 = 0.70;
const VIVID: f32 = 1.5;

pub struct Backdrop {
    small: Pixmap,
    /// Where its corner is on the screen, and how many pixels one of its own stands for.
    at: (i32, i32),
    cell: f32,
}

impl Backdrop {
    /// Copy `w` x `h` pixels of the screen from (`x`, `y`).
    pub fn capture(x: i32, y: i32, w: i32, h: i32, scale: f32) -> Option<Self> {
        let cell = CELL * scale;
        let (sw, sh) = ((w as f32 / cell).ceil() as i32, (h as f32 / cell).ceil() as i32);
        let mut bytes = vec![0u8; (sw.max(1) * sh.max(1) * 4) as usize];
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, sw, sh);
            let old = SelectObject(dc, bmp.into());
            SetStretchBltMode(dc, HALFTONE);
            let _ = SetBrushOrgEx(dc, 0, 0, Some(&mut POINT::default()));
            let (from_w, from_h) = ((sw as f32 * cell) as i32, (sh as f32 * cell) as i32);
            let ok = StretchBlt(dc, 0, 0, sw, sh, Some(screen), x, y, from_w, from_h, SRCCOPY).as_bool();
            SelectObject(dc, old);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: sw,
                    biHeight: -sh,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let lines = GetDIBits(dc, bmp, 0, sh as u32, Some(bytes.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            if !ok || lines == 0 {
                return None;
            }
        }
        bytes.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
        Self::from_rgb(bytes, sw as usize, sh as usize, (x, y), cell)
    }

    #[cfg(test)]
    pub fn for_test(rgb: Vec<u8>, w: usize, h: usize, cell: f32) -> Self {
        Self::from_rgb(rgb, w, h, (0, 0), cell).unwrap()
    }

    fn from_rgb(mut px: Vec<u8>, w: usize, h: usize, at: (i32, i32), cell: f32) -> Option<Self> {
        for _ in 0..3 {
            blur_lines(&mut px, w, h, 4, w * 4);
            blur_lines(&mut px, h, w, w * 4, 4);
        }
        for p in px.as_chunks_mut::<4>().0 {
            let grey = 0.3 * p[0] as f32 + 0.59 * p[1] as f32 + 0.11 * p[2] as f32;
            for (c, shade) in p.iter_mut().zip(SHADE) {
                let vivid = (grey + (*c as f32 - grey) * VIVID).clamp(0.0, 255.0);
                *c = (vivid * (1.0 - SHADE_AMOUNT) + shade * SHADE_AMOUNT) as u8;
            }
            p[3] = 255;
        }
        let small = Pixmap::from_vec(px, IntSize::from_wh(w as u32, h as u32)?)?;
        Some(Self { small, at, cell })
    }

    /// Glass at `r` of a picture whose corner is at `origin` on the screen.
    pub fn sheet(&self, pm: &mut PixmapMut, origin: (i32, i32), r: Rect, radius: f32, s: f32) {
        for i in 1..=5 {
            let d = i as f32 * 1.6 * s;
            let p = gfx::rounded_rect(r.x() - d, r.y() - d + 2.0 * s, r.width() + d * 2.0, r.height() + d * 2.0, radius + d);
            // (only around the tile: it is glass, its own shadow does not show through it)
            if let (Some(p), Some(hole)) = (p, gfx::rounded_rect(r.x(), r.y(), r.width(), r.height(), radius)) {
                let mut pb = PathBuilder::new();
                pb.push_path(&p);
                pb.push_path(&hole);
                if let Some(ring) = pb.finish() {
                    fill(pm, &ring, &solid([0, 0, 0, 5]), FillRule::EvenOdd);
                }
            }
        }
        let Some(path) = gfx::rounded_rect(r.x(), r.y(), r.width(), r.height(), radius) else { return };
        let to_tile = Transform::from_scale(self.cell, self.cell)
            .post_translate((self.at.0 - origin.0) as f32, (self.at.1 - origin.1) as f32);
        let glass = Paint { shader: Pattern::new(self.small.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, to_tile), anti_alias: true, ..Default::default() };
        fill(pm, &path, &glass, FillRule::Winding);
        // light from the top left
        fill(pm, &path, &gradient(r, 18, 5, 12), FillRule::Winding);
        let line = (0.5 * s).max(1.0);
        if let Some(edge) = gfx::rounded_rect(r.x() + line / 2.0, r.y() + line / 2.0, r.width() - line, r.height() - line, radius - line / 2.0) {
            let stroke = Stroke { width: line, ..Default::default() };
            pm.stroke_path(&edge, &gradient(r, 130, 44, 96), &stroke, Transform::identity(), None);
        }
    }
}

/// Have `draw` make a new picture in `n` bands at once, one thread each: it gets a band and how many
/// pixels that one is down from the top.
pub fn in_bands(w: u32, h: u32, n: usize, draw: impl Fn(&mut PixmapMut, i32) + Sync) -> Option<Pixmap> {
    // Right where a curve is cut off it comes out a little wrong: that happens outside of what is kept.
    const MORE: u32 = 16;
    let mut pm = Pixmap::new(w, h)?;
    let rows = h.div_ceil(n.max(1) as u32);
    let row = w as usize * 4;
    std::thread::scope(|s| {
        for (i, part) in pm.data_mut().chunks_mut(rows as usize * row).enumerate() {
            let draw = &draw;
            s.spawn(move || {
                let from = i as u32 * rows;
                let above = from.min(MORE);
                let high = above + (part.len() / row) as u32 + MORE;
                if let Some(mut band) = Pixmap::new(w, high) {
                    draw(&mut band.as_mut(), (from - above) as i32);
                    let skip = above as usize * row;
                    part.copy_from_slice(&band.data()[skip..skip + part.len()]);
                }
            });
        }
    });
    Some(pm)
}

/// A tile on a sheet of glass: lighter than it, with a thin edge.
pub fn tile(pm: &mut PixmapMut, r: Rect, radius: f32, s: f32) {
    let line = (0.5 * s).max(1.0);
    if let Some(path) = gfx::rounded_rect(r.x(), r.y(), r.width(), r.height(), radius) {
        fill(pm, &path, &gradient(r, 38, 28, 34), FillRule::Winding);
    }
    if let Some(edge) = gfx::rounded_rect(r.x() + line / 2.0, r.y() + line / 2.0, r.width() - line, r.height() - line, radius - line / 2.0) {
        let stroke = Stroke { width: line, ..Default::default() };
        pm.stroke_path(&edge, &gradient(r, 58, 16, 36), &stroke, Transform::identity(), None);
    }
}

fn fill(pm: &mut PixmapMut, path: &Path, paint: &Paint, rule: FillRule) {
    pm.fill_path(path, paint, rule, Transform::identity(), None);
}

fn solid(c: Rgba) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Default::default() };
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p
}

/// White from the top left to the bottom right corner, this opaque at its start, middle and end.
fn gradient(r: Rect, a: u8, b: u8, c: u8) -> Paint<'static> {
    let stop = |at, alpha| GradientStop::new(at, Color::from_rgba8(255, 255, 255, alpha));
    let (from, to) = (Point::from_xy(r.left(), r.top()), Point::from_xy(r.right(), r.bottom()));
    let shader = LinearGradient::new(from, to, vec![stop(0.0, a), stop(0.5, b), stop(1.0, c)], SpreadMode::Pad, Transform::identity());
    Paint { shader: shader.unwrap_or(Shader::SolidColor(Color::from_rgba8(255, 255, 255, b))), anti_alias: true, ..Default::default() }
}

/// Box blur along lines of `len` pixels that are `step` bytes apart; the `count` lines start
/// `next` bytes apart. The ends are repeated outwards.
fn blur_lines(px: &mut [u8], len: usize, count: usize, step: usize, next: usize) {
    if len == 0 {
        return;
    }
    let mut line = vec![0u32; len];
    let n = (BLUR * 2 + 1) as u32;
    for l in 0..count {
        for c in 0..3 {
            let at = |i: usize| l * next + i * step + c;
            for (i, v) in line.iter_mut().enumerate() {
                *v = px[at(i)] as u32;
            }
            let get = |i: isize| line[i.clamp(0, len as isize - 1) as usize];
            let mut sum: u32 = (-(BLUR as isize)..=BLUR as isize).map(get).sum();
            for i in 0..len {
                px[at(i)] = ((sum + n / 2) / n) as u8;
                sum = sum + get(i as isize + BLUR as isize + 1) - get(i as isize - BLUR as isize);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backdrop(w: usize, h: usize, color: impl Fn(usize, usize) -> [u8; 3]) -> Backdrop {
        let px = (0..w * h).flat_map(|i| { let c = color(i % w, i / w); [c[0], c[1], c[2], 0] }).collect();
        Backdrop::from_rgb(px, w, h, (0, 0), 4.0).unwrap()
    }

    #[test]
    fn drawn_in_bands_it_looks_the_same() {
        let b = backdrop(60, 80, |x, y| [(x * 4) as u8, (y * 3) as u8, 120]);
        let draw = |pm: &mut PixmapMut, down: i32| {
            let r = Rect::from_xywh(10.0, 10.0 - down as f32, 200.0, 280.0).unwrap();
            b.sheet(pm, (0, down), r, 38.0, 2.0);
            tile(pm, Rect::from_xywh(30.0, 41.0 - down as f32, 90.0, 130.0).unwrap(), 28.0, 2.0);
        };
        let mut whole = Pixmap::new(220, 301).unwrap();
        draw(&mut whole.as_mut(), 0);
        for n in [1, 2, 4, 7] {
            let parts = in_bands(220, 301, n, draw).unwrap();
            let off: Vec<u8> = whole.data().iter().zip(parts.data()).map(|(a, b)| a.abs_diff(*b)).filter(|d| *d > 1).collect();
            // (single pixels on a curve may be smoothed a little differently)
            let off = whole.data().iter().zip(parts.data()).filter(|(a, b)| a.abs_diff(**b) > 4).count();
            assert!(off < 40, "{n} bands: {off} differ");
        }
    }

    /// By hand: how long the copy of the screen takes.
    #[test]
    #[ignore]
    fn capture_time() {
        for _ in 0..4 {
            let t = std::time::Instant::now();
            assert!(Backdrop::capture(100, 50, 720, 1744, 2.0).is_some());
            let whole = t.elapsed();
            let t = std::time::Instant::now();
            let _ = Backdrop::from_rgb(vec![90; 90 * 218 * 4], 90, 218, (0, 0), 8.0);
            println!("capture {whole:?}, of which blur {:?}", t.elapsed());
        }
    }

    #[test]
    fn an_even_background_stays_even() {
        let b = backdrop(20, 12, |_, _| [90, 90, 90]);
        let first = b.small.pixels()[0];
        assert!(b.small.pixels().iter().all(|p| *p == first));
        assert_eq!(first.alpha(), 255);
    }

    #[test]
    fn an_edge_becomes_a_soft_slope() {
        let b = backdrop(40, 6, |x, _| if x < 20 { [0; 3] } else { [240; 3] });
        let row: Vec<u8> = (0..40).map(|x| b.small.pixel(x, 3).unwrap().red()).collect();
        assert!(row.windows(2).all(|p| p[0] <= p[1] && p[1] - p[0] < 25), "{row:?}");
        assert!(row[39] - row[0] > 40, "{row:?}");
    }

    #[test]
    fn white_text_can_be_read_over_a_white_window() {
        let b = backdrop(30, 30, |_, _| [255; 3]);
        let mut pm = Pixmap::new(100, 100).unwrap();
        b.sheet(&mut pm.as_mut(), (0, 0), Rect::from_xywh(20.0, 20.0, 60.0, 60.0).unwrap(), 20.0, 1.0);
        let sheet = pm.pixel(50, 50).unwrap().red();
        tile(&mut pm.as_mut(), Rect::from_xywh(30.0, 30.0, 40.0, 40.0).unwrap(), 10.0, 1.0);
        let p = pm.pixel(50, 50).unwrap();
        assert!(p.red() < 165 && p.alpha() == 255, "{p:?}");
        assert!(p.red() > sheet + 8, "the tile stands out from the sheet: {p:?} {sheet}");
        // outside there is at most a faint shadow, and nothing in the far corner
        assert_eq!(pm.pixel(0, 0).unwrap().alpha(), 0);
        assert!(pm.pixel(50, 16).unwrap().alpha() < 60);
    }

    #[test]
    fn what_is_behind_does_not_distract() {
        // half black, half white behind it: only a hint of it is left
        let b = backdrop(60, 30, |x, _| if x < 30 { [0; 3] } else { [255; 3] });
        let p = |x| b.small.pixel(x, 15).unwrap().red() as i32;
        assert!((12..=80).contains(&(p(59) - p(0))), "{} {}", p(0), p(59));
        // and a bright thing of 32 points is no patch any more, but a faint glow
        let b = backdrop(60, 30, |x, _| if (26..34).contains(&x) { [255; 3] } else { [0; 3] });
        let p = |x| b.small.pixel(x, 15).unwrap().red() as i32;
        assert!(p(30) - p(2) <= 38, "{} {}", p(2), p(30));
        // no milk over it: black behind stays dark
        let mut pm = Pixmap::new(100, 100).unwrap();
        backdrop(30, 30, |_, _| [0; 3]).sheet(&mut pm.as_mut(), (0, 0), Rect::from_xywh(0.0, 0.0, 100.0, 100.0).unwrap(), 20.0, 1.0);
        assert!(pm.pixel(50, 50).unwrap().red() < 34);
    }

    #[test]
    fn a_tile_shows_what_is_behind_its_own_place() {
        // left half red, right half blue; the panel's corner is 40 px into the copy
        let b = backdrop(60, 30, |x, _| if x < 30 { [230, 20, 20] } else { [20, 20, 230] });
        let mut pm = Pixmap::new(200, 100).unwrap();
        b.sheet(&mut pm.as_mut(), (40, 0), Rect::from_xywh(10.0, 20.0, 180.0, 60.0).unwrap(), 20.0, 1.0);
        let (l, r) = (pm.pixel(30, 50).unwrap(), pm.pixel(170, 50).unwrap());
        assert!(l.red() > l.blue() + 20 && r.blue() > r.red() + 20, "{l:?} {r:?}");
    }
}
