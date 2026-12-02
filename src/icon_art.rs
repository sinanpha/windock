//! WinDock's application icon artwork (Windows 11 Fluent icon style), drawn with tiny-skia.
//!
//! Shared by the app (`app_icon.rs`: title bar, tray, Start Menu shortcut) and by `build.rs`
//! (the exe's `.ico` resource) so every place shows the exact same icon. This file must only
//! depend on `tiny_skia`: `build.rs` includes it with `#[path]`.

#![allow(dead_code)] // build.rs uses a different subset than the app

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point, Shader, SpreadMode,
    Stroke, Transform,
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

/// Render the WinDock icon at `size` × `size` px (premultiplied RGBA).
///
/// A blue→indigo "desktop" tile lit from the top, a thin menu-bar line along its top, and a
/// frosted glass dock at the bottom holding colorful app tiles (Windows 11 Fluent icon style).
pub fn render(size: u32) -> Pixmap {
    let n = size.max(1);
    let mut pm = Pixmap::new(n, n).expect("icon size > 0");
    let s = n as f32;
    let small = is_small(n);

    // Tile: 6% inset, 22% corner radius, vertical gradient #4F8CFF → #5B4FE8.
    let inset = (s * 0.06).max(1.0);
    let t = s - 2.0 * inset;
    let tile = rrect(inset, inset, t, t, t * 0.22);
    fill(
        &mut pm,
        &tile,
        &vertical(
            inset,
            inset + t,
            vec![GradientStop::new(0.0, rgba(0x4F, 0x8C, 0xFF, 255)), GradientStop::new(1.0, rgba(0x5B, 0x4F, 0xE8, 255))],
        ),
    );
    // Light from the top: a soft sheen over the upper part and a thin bright top edge.
    fill(
        &mut pm,
        &tile,
        &vertical(
            inset,
            inset + t * 0.55,
            vec![GradientStop::new(0.0, rgba(255, 255, 255, 46)), GradientStop::new(1.0, rgba(255, 255, 255, 0))],
        ),
    );
    if let Some(p) = &tile {
        let mut edge = vertical(
            inset,
            inset + t * 0.35,
            vec![GradientStop::new(0.0, rgba(255, 255, 255, 90)), GradientStop::new(1.0, rgba(255, 255, 255, 0))],
        );
        edge.anti_alias = true;
        let stroke = Stroke { width: (s / 64.0).max(1.0), ..Default::default() };
        pm.stroke_path(p, &edge, &stroke, Transform::identity(), None);
    }

    // Menu bar: thin bright line near the top (omitted at small sizes).
    if !small {
        let mw = t * 0.70;
        let mh = (t * 0.07).max(1.5);
        fill(&mut pm, &rrect(inset + (t - mw) / 2.0, inset + t * 0.14, mw, mh, mh / 2.0), &solid(rgba(255, 255, 255, 217)));
    }

    // Dock: frosted glass pill at the bottom, 80% wide, 30% tall.
    let dw = t * 0.80;
    let dh = t * 0.30;
    let dx = inset + (t - dw) / 2.0;
    let dy = inset + t - dh - t * 0.10;
    if !small {
        // soft contact shadow: a few widening, fading rounded rects below the pill
        for i in 1..=3 {
            let g = i as f32 * t * 0.012;
            fill(&mut pm, &rrect(dx - g, dy + g * 1.6, dw + 2.0 * g, dh, dh * 0.40 + g), &solid(rgba(20, 16, 70, 22)));
        }
    }
    let pill = rrect(dx, dy, dw, dh, dh * 0.40);
    fill(&mut pm, &pill, &solid(rgba(255, 255, 255, 56)));
    if let Some(p) = &pill {
        let rim = vertical(
            dy,
            dy + dh,
            vec![GradientStop::new(0.0, rgba(255, 255, 255, 115)), GradientStop::new(1.0, rgba(255, 255, 255, 20))],
        );
        let stroke = Stroke { width: (s / 64.0).max(0.75), ..Default::default() };
        pm.stroke_path(p, &rim, &stroke, Transform::identity(), None);
    }

    // App tiles inside the dock: four at normal sizes, three at small sizes.
    let colors: &[(u8, u8, u8)] = if small {
        &[(0x29, 0xB6, 0xF6), (0x66, 0xBB, 0x6A), (0xFF, 0xB3, 0x00)]
    } else {
        &[(0x29, 0xB6, 0xF6), (0x66, 0xBB, 0x6A), (0xFF, 0xB3, 0x00), (0xEF, 0x53, 0x50)]
    };
    let count = colors.len() as f32;
    let tile_w = dh * 0.58;
    let gap = (dw - count * tile_w) / (count + 1.0);
    let ty = dy + (dh - tile_w) / 2.0;
    for (i, &(r, g, b)) in colors.iter().enumerate() {
        let tx = dx + gap + i as f32 * (tile_w + gap);
        let app = rrect(tx, ty, tile_w, tile_w, tile_w * 0.28);
        fill(&mut pm, &app, &solid(rgba(r, g, b, 255)));
        if !small {
            // tiny top sheen on each app tile
            fill(
                &mut pm,
                &app,
                &vertical(
                    ty,
                    ty + tile_w,
                    vec![GradientStop::new(0.0, rgba(255, 255, 255, 60)), GradientStop::new(0.6, rgba(255, 255, 255, 0))],
                ),
            );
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

    #[test]
    fn small_sizes_use_simplified_variant() {
        assert!(is_small(16) && is_small(24) && !is_small(32));
    }
}
