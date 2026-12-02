//! WinDock's application icon artwork (Windows 11 Fluent icon style), drawn with tiny-skia.
//!
//! Shared by the app (`app_icon.rs`: title bar, tray, Start Menu shortcut) and by `build.rs`
//! (the exe's `.ico` resource) so every place shows the exact same icon. This file must only
//! depend on `tiny_skia`: `build.rs` includes it with `#[path]`.

#![allow(dead_code)] // build.rs uses a different subset than the app

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point, Shader, SpreadMode, Transform,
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

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.5523 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn solid(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

fn vertical(y0: f32, y1: f32, stops: Vec<GradientStop>) -> Paint<'static> {
    let mut p = Paint::default();
    p.anti_alias = true;
    p.shader = LinearGradient::new(Point::from_xy(0.0, y0), Point::from_xy(0.0, y1), stops, SpreadMode::Pad, Transform::identity())
        .unwrap_or(Shader::SolidColor(Color::BLACK));
    p
}

fn fill(pm: &mut Pixmap, path: &Option<Path>, paint: &Paint) {
    if let Some(p) = path {
        pm.fill_path(p, paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn tile_rect(size: u32) -> (f32, f32) {
    let s = size.max(1) as f32;
    let inset = (s * 0.06).max(1.0);
    (inset, s - 2.0 * inset)
}

/// The dock pill `(x, y, w, h)`: 68% of the tile wide, 18% tall, 15% above the tile bottom.
pub fn dock_rect(size: u32) -> (f32, f32, f32, f32) {
    let (inset, t) = tile_rect(size);
    let (w, h) = (t * 0.68, t * 0.18);
    (inset + (t - w) / 2.0, inset + t - t * 0.15 - h, w, h)
}

/// Render the WinDock icon at `size` × `size` px (premultiplied RGBA).
///
/// Deliberately minimal (Windows 11 Fluent style): a calm blue tile with a soft top-to-bottom
/// gradient, a faint menu-bar line along the top and one solid white dock pill holding four
/// blue app tiles. At small sizes only the pill is drawn so it stays crisp.
pub fn render(size: u32) -> Pixmap {
    let n = size.max(1);
    let mut pm = Pixmap::new(n, n).expect("icon size > 0");
    let (inset, t) = tile_rect(n);
    let tile = rrect(inset, inset, t, t, t * 0.22);
    fill(
        &mut pm,
        &tile,
        &vertical(
            inset,
            inset + t,
            vec![GradientStop::new(0.0, rgba(0x4D, 0x8E, 0xF7, 255)), GradientStop::new(1.0, rgba(0x2F, 0x5B, 0xDB, 255))],
        ),
    );

    if !is_small(n) {
        let (w, h) = (t * 0.68, (t * 0.05).max(1.5));
        fill(&mut pm, &rrect(inset + (t - w) / 2.0, inset + t * 0.15, w, h, h / 2.0), &solid(rgba(255, 255, 255, 110)));
    }
    let (dx, dy, dw, dh) = dock_rect(n);
    fill(&mut pm, &rrect(dx, dy, dw, dh, dh * 0.45), &solid(rgba(255, 255, 255, 255)));
    if !is_small(n) {
        let d = dh * 0.5;
        let gap = (dw - 4.0 * d) / 5.0;
        let y = dy + (dh - d) / 2.0;
        for i in 0..4 {
            let x = dx + gap + i as f32 * (d + gap);
            fill(&mut pm, &rrect(x, y, d, d, d * 0.3), &solid(rgba(0x3A, 0x6C, 0xE8, 255)));
        }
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

    fn near_white(pm: &Pixmap, x: f32, y: f32) -> bool {
        let p = pm.pixel(x as u32, y as u32).unwrap();
        p.alpha() == 255 && p.red() >= 235 && p.green() >= 235 && p.blue() >= 235
    }

    #[test]
    fn dock_is_a_solid_white_pill_with_blue_app_tiles_at_normal_sizes() {
        for &sz in &RESOURCE_SIZES {
            let pm = render(sz);
            let (dx, dy, dw, dh) = dock_rect(sz);
            let cy = dy + dh / 2.0;
            if is_small(sz) {
                assert!(near_white(&pm, dx + dw / 2.0, cy), "plain white pill at {sz}");
            } else {
                assert!(near_white(&pm, dx + dh * 0.3, cy), "white pill end at {sz}");
                let blue = (dx as u32..(dx + dw) as u32).any(|x| {
                    let p = pm.pixel(x, cy as u32).unwrap();
                    p.blue() as i32 > p.red() as i32 + 40
                });
                assert!(blue, "blue app tiles inside the pill at {sz}");
            }
        }
    }

    #[test]
    fn small_sizes_use_simplified_variant() {
        assert!(is_small(16) && is_small(24) && !is_small(32));
    }
}
