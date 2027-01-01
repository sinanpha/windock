//! Glasspier's application icon artwork, in the look of its control panel, drawn with tiny-skia.
//!
//! Shared by the app (`app_icon.rs`: title bar, tray, Start Menu shortcut) and by `build.rs`
//! (the exe's `.ico` resource) so every place shows the exact same icon. This file must only
//! depend on `tiny_skia`: `build.rs` includes it with `#[path]`.

#![allow(dead_code)] // build.rs uses a different subset than the app

use tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder, Pattern, Pixmap,
    PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, Transform,
};

/// Sizes embedded in the exe's icon resource.
pub const RESOURCE_SIZES: [u32; 6] = [16, 20, 24, 32, 48, 256];

/// Small sizes use a simplified drawing so they stay crisp.
pub fn is_small(size: u32) -> bool {
    size <= 24
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

fn white(a: f32) -> Color {
    Color::from_rgba(1.0, 1.0, 1.0, a).unwrap_or(Color::WHITE)
}

fn linear(from: (f32, f32), to: (f32, f32), stops: &[(f32, Color)]) -> Paint<'static> {
    let stops: Vec<_> = stops.iter().map(|s| GradientStop::new(s.0, s.1)).collect();
    let shader = LinearGradient::new(Point::from_xy(from.0, from.1), Point::from_xy(to.0, to.1), stops, SpreadMode::Pad, Transform::identity());
    Paint { shader: shader.unwrap_or(Shader::SolidColor(Color::BLACK)), anti_alias: true, ..Default::default() }
}

fn down(y0: f32, y1: f32, stops: &[(f32, Color)]) -> Paint<'static> {
    linear((0.0, y0), (0.0, y1), stops)
}

fn solid(c: Color) -> Paint<'static> {
    Paint { shader: Shader::SolidColor(c), anti_alias: true, ..Default::default() }
}

/// What `of` shows, at the same place.
fn through(of: &Pixmap) -> Paint<'_> {
    Paint { shader: Pattern::new(of.as_ref(), SpreadMode::Pad, FilterQuality::Nearest, 1.0, Transform::identity()), anti_alias: true, ..Default::default() }
}

fn line(width: f32) -> Stroke {
    Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() }
}

/// Inset and side of the icon's tile (small ones take every pixel, for sharp edges). Everything
/// on it is drawn in hundredths of its side.
fn tile_rect(size: u32) -> (f32, f32) {
    let s = size.max(1) as f32;
    let inset = if is_small(size) { 0.0 } else { s * 0.06 };
    (inset, s - 2.0 * inset)
}

/// The tile's outline, with the continuous corners macOS gives its icons.
fn tile_path() -> Option<Path> {
    // from the straight edge, around one corner, to the next edge, in corner radiuses
    const CORNER: [(f32, f32); 11] = [
        (1.52866, 0.0), (1.08849, 0.0), (0.86841, 0.0), (0.66993, 0.06549), (0.63149, 0.07491), (0.37282, 0.16906),
        (0.16906, 0.37282), (0.07491, 0.63149), (0.0, 0.86841), (0.0, 1.08849), (0.0, 1.52866),
    ];
    const R: f32 = 22.5;
    let mut pb = PathBuilder::new();
    for corner in 0..4 {
        // top right, bottom right, bottom left, top left: every other one runs the other way
        let at = |i: usize| {
            let (u, v) = CORNER[if corner % 2 == 0 { i } else { 10 - i }];
            let (u, v) = (u * R, v * R);
            (if corner < 2 { 100.0 - u } else { u }, if corner == 1 || corner == 2 { 100.0 - v } else { v })
        };
        let curve = |pb: &mut PathBuilder, i: usize| {
            let (a, b, c) = (at(i), at(i + 1), at(i + 2));
            pb.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
        };
        let (x, y) = at(0);
        if corner == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
        curve(&mut pb, 1);
        if corner % 2 == 0 {
            pb.line_to(at(4).0, at(4).1);
            curve(&mut pb, 5);
        } else {
            curve(&mut pb, 4);
            pb.line_to(at(7).0, at(7).1);
        }
        curve(&mut pb, 8);
    }
    pb.close();
    pb.finish()
}

/// The G whose bar is a pier: a ring open to the right, a deck out over the water and a post under
/// it, `zoom` times as large. `less` is how much thinner its lines are (for what is inside its edge).
/// `k` is how large it is drawn, in px a unit.
fn g_path(zoom: f32, less: f32, k: f32) -> Option<Path> {
    const MIDDLE: (f32, f32) = (47.0, 50.0);
    const RADIUS: f32 = 24.0;
    // from the upper right, over the left, to where the ring ends inside the post (degrees, clockwise from the right)
    const FROM: f32 = -42.0;
    const TO: f32 = -326.0;
    const PARTS: usize = 8;
    let step = (TO - FROM).to_radians() / PARTS as f32;
    let bend = 4.0 / 3.0 * (step / 4.0).tan() * RADIUS;
    let on = |i: usize| {
        let (sin, cos) = (FROM.to_radians() + step * i as f32).sin_cos();
        ((MIDDLE.0 + RADIUS * cos, MIDDLE.1 + RADIUS * sin), (-sin * bend, cos * bend))
    };
    let mut ring = PathBuilder::new();
    ring.move_to(on(0).0.0, on(0).0.1);
    for i in 0..PARTS {
        let ((p, d), (q, e)) = (on(i), on(i + 1));
        ring.cubic_to(p.0 + d.0, p.1 + d.1, q.0 - e.0, q.1 - e.1, q.0, q.1);
    }
    let straight = |from: (f32, f32), to: (f32, f32)| {
        let mut pb = PathBuilder::new();
        pb.move_to(from.0, from.1);
        pb.line_to(to.0, to.1);
        pb.finish()
    };
    let lines = [(ring.finish(), 12.0), (straight((54.0, 50.0), (79.0, 50.0)), 12.0), (straight((68.0, 52.0), (68.0, 76.0)), 10.0)];
    let mut all = PathBuilder::new();
    for (path, width) in lines {
        all.push_path(&path?.stroke(&line(width - less), k)?);
    }
    all.finish()?.transform(Transform::from_row(zoom, 0.0, 0.0, zoom, 50.0 * (1.0 - zoom), 50.0 * (1.0 - zoom)))
}

/// Blur as a gaussian of `sigma` px would (three box passes each way).
fn blur(pm: &mut Pixmap, sigma: f32) {
    let r = (((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0).round() as i32;
    if r < 1 {
        return;
    }
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    for (len, rows, step, next) in [(w, h, 4, w * 4), (h, w, w * 4, 4)] {
        let mut line = vec![0i32; len as usize];
        for row in 0..rows {
            for channel in 0..4 {
                let at = |i: i32| (row * next + i * step + channel) as usize;
                for _ in 0..3 {
                    line.iter_mut().enumerate().for_each(|(i, v)| *v = data[at(i as i32)] as i32);
                    let px = |i: i32| line[i.clamp(0, len - 1) as usize];
                    let mut sum: i32 = (-r..=r).map(px).sum();
                    for i in 0..len {
                        data[at(i)] = ((sum + r) / (2 * r + 1)) as u8;
                        sum += px(i + r + 1) - px(i - r);
                    }
                }
            }
        }
    }
}

/// The wallpaper: folds of light under an evening sky, each with a shade behind it.
fn wallpaper(n: u32, k: f32, at: Transform) -> Pixmap {
    let mut pm = Pixmap::new(n, n).expect("icon size > 0");
    let whole = Rect::from_xywh(-10.0, -10.0, 120.0, 120.0).expect("a rectangle");
    pm.fill_rect(whole, &down(0.0, 100.0, &[(0.0, rgba(10, 21, 80, 255)), (1.0, rgba(42, 79, 216, 255))]), at, None);
    let middle = Point::from_xy(74.0, 32.0);
    let stops = vec![GradientStop::new(0.0, rgba(138, 107, 255, 190)), GradientStop::new(1.0, rgba(138, 107, 255, 0))];
    if let Some(shader) = RadialGradient::new(middle, middle, 68.0, stops, SpreadMode::Pad, Transform::identity()) {
        pm.fill_rect(whole, &Paint { shader, ..Default::default() }, at, None);
    }

    // where a fold's edge begins, its two bends (two controls and an end, a control and an end), its light and its shade
    type Fold = ((f32, f32), [(f32, f32); 3], [(f32, f32); 2], [u8; 3], [u8; 3]);
    let folds: [Fold; 4] = [
        ((-8.0, 46.0), [(14.0, 24.0), (46.0, 24.0), (70.0, 34.0)], [(96.0, 38.0), (108.0, 30.0)], [79, 151, 255], [31, 53, 180]),
        ((-8.0, 72.0), [(18.0, 66.0), (40.0, 40.0), (66.0, 42.0)], [(98.0, 54.0), (108.0, 50.0)], [176, 123, 255], [75, 42, 158]),
        ((-8.0, 92.0), [(24.0, 92.0), (50.0, 64.0), (76.0, 64.0)], [(100.0, 70.0), (108.0, 68.0)], [255, 143, 176], [168, 53, 127]),
        ((-8.0, 108.0), [(30.0, 108.0), (60.0, 86.0), (84.0, 86.0)], [(102.0, 88.0), (108.0, 88.0)], [255, 201, 138], [242, 120, 138]),
    ];
    for (from, [a, b, c], [d, e], light, dark) in folds {
        let mut pb = PathBuilder::new();
        pb.move_to(from.0, from.1);
        pb.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
        pb.cubic_to(2.0 * c.0 - b.0, 2.0 * c.1 - b.1, d.0, d.1, e.0, e.1);
        let edge = pb.clone().finish();
        pb.line_to(108.0, 112.0);
        pb.line_to(-8.0, 112.0);
        pb.close();
        let (Some(edge), Some(fold)) = (edge, pb.finish()) else { continue };
        let mut shade = Pixmap::new(n, n).expect("icon size > 0");
        shade.fill_path(&fold, &solid(rgba(5, 10, 48, 128)), FillRule::Winding, at.pre_translate(0.0, -2.5), None);
        blur(&mut shade, 4.0 * k);
        pm.draw_pixmap(0, 0, shade.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        let (top, [r, g, b], [u, v, w]) = (fold.bounds().top(), light, dark);
        pm.fill_path(&fold, &down(top, 112.0, &[(0.0, rgba(r, g, b, 255)), (1.0, rgba(u, v, w, 255))]), FillRule::Winding, at, None);
        let rim = linear((-8.0, 0.0), (108.0, 0.0), &[(0.0, white(0.1)), (0.5, white(0.75)), (1.0, white(0.25))]);
        pm.stroke_path(&edge, &rim, &line(0.7), at, None);
    }
    pm
}

/// Render the Glasspier icon at `size` × `size` px (premultiplied RGBA).
///
/// In the look of a macOS icon and of Glasspier's panels: a G of glass over the wallpaper of Glasspier's
/// pictures, which shows through it blurred and lit. The smaller the icon the whiter the glass (and
/// the larger the G at the smallest sizes), to keep it readable.
pub fn render(size: u32) -> Pixmap {
    let n = size.max(1);
    let (inset, t) = tile_rect(n);
    let k = t / 100.0;
    let at = Transform::from_row(k, 0.0, 0.0, k, inset, inset);
    let mut icon = wallpaper(n, k, at);

    let zoom = if is_small(n) { 1.14 } else { 1.0 };
    let (upper, lower) = match n {
        0..=24 => (1.0, 0.94),
        25..=47 => (0.92, 0.78),
        48..=95 => (0.84, 0.66),
        _ => (0.7, 0.5),
    };
    let mut glass = icon.clone();
    blur(&mut glass, 3.2 * k);
    let whole = Rect::from_xywh(0.0, 0.0, 100.0, 100.0).expect("a rectangle");
    glass.fill_rect(whole, &down(26.0, 76.0, &[(0.0, white(upper)), (1.0, white(lower))]), at, None);
    let mut lit = glass.clone();
    lit.fill_rect(whole, &down(26.0, 76.0, &[(0.0, white(1.0)), (0.5, white(0.4)), (1.0, white(0.8))]), at, None);

    if let (Some(outer), Some(inner)) = (g_path(zoom, 0.0, k), g_path(zoom, 1.6, k)) {
        let mut shade = Pixmap::new(n, n).expect("icon size > 0");
        shade.fill_path(&outer, &solid(rgba(7, 11, 44, 107)), FillRule::Winding, at.pre_translate(0.0, 2.6), None);
        blur(&mut shade, 2.6 * k);
        icon.draw_pixmap(0, 0, shade.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        // the lit glass shows as a line of light along the edge of the G
        for (from, shape) in [(&lit, outer), (&glass, inner)] {
            if let Some(shape) = shape.transform(at) {
                icon.fill_path(&shape, &through(from), FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    let mut pm = Pixmap::new(n, n).expect("icon size > 0");
    if let Some(tile) = tile_path() {
        if let Some(shape) = tile.clone().transform(at) {
            pm.fill_path(&shape, &through(&icon), FillRule::Winding, Transform::identity(), None);
        }
        let rim = (0.9f32).max(0.7 / k);
        let side = 1.0 - rim / 100.0;
        let light = down(0.0, 100.0, &[(0.0, white(0.6)), (0.45, white(0.12)), (1.0, white(0.19))]);
        pm.stroke_path(&tile, &light, &line(rim), at.pre_translate(rim / 2.0, rim / 2.0).pre_scale(side, side), None);
    }
    pm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_resource_size_renders_a_solid_centered_tile() {
        for &sz in &RESOURCE_SIZES {
            let pm = render(sz);
            assert_eq!((pm.width(), pm.height()), (sz, sz));
            assert_eq!(pm.pixel(0, 0).unwrap().alpha(), 0, "corner must be transparent at {sz}");
            assert_eq!(pm.pixel(sz / 2, sz / 3).unwrap().alpha(), 255, "tile must be opaque at {sz}");
        }
    }

    /// How light the icon is at a place of its tile (0 to 100 each way).
    fn light(pm: &Pixmap, x: f32, y: f32) -> i32 {
        let (inset, t) = tile_rect(pm.width());
        let p = pm.pixel((inset + x * t / 100.0) as u32, (inset + y * t / 100.0) as u32).unwrap();
        (p.red() as i32 * 3 + p.green() as i32 * 6 + p.blue() as i32) / 10
    }

    #[test]
    fn the_g_and_its_pier_stand_out_from_the_wallpaper_at_every_size() {
        for size in [16, 20, 24, 28, 32, 40, 48, 68, 256] {
            let pm = render(size);
            // (the ring's left, top and foot, the pier's deck and its post, each with a gap beside it)
            for ((x, y), (u, v)) in [
                ((23.0, 50.0), (8.0, 62.0)),
                ((47.0, 26.0), (47.0, 11.0)),
                ((47.0, 74.0), (47.0, 61.5)),
                ((62.0, 50.0), (55.0, 61.5)),
                ((76.0, 50.0), (88.0, 60.0)),
                ((68.0, 74.0), (80.0, 80.0)),
            ] {
                let (g, behind) = (light(&pm, x, y), light(&pm, u, v));
                assert!(g > behind + 30, "{g} on {behind} at {x},{y}, size {size}");
            }
        }
    }

    #[test]
    fn the_wallpaper_goes_from_a_dark_sky_to_warm_folds() {
        for size in [16, 24, 32, 48, 256] {
            let pm = render(size);
            let (inset, t) = tile_rect(size);
            let at = |x: f32, y: f32| pm.pixel((inset + x * t / 100.0) as u32, (inset + y * t / 100.0) as u32).unwrap();
            assert!(at(30.0, 12.0).blue() > at(30.0, 12.0).red(), "a blue sky at {size}");
            assert!(at(80.0, 92.0).red() > at(80.0, 92.0).blue(), "a warm foreground at {size}");
        }
    }

    #[test]
    fn small_sizes_use_simplified_variant() {
        assert!(is_small(16) && is_small(24) && !is_small(32));
    }
}
