//! Renders the Glasspier icon at every resource size, plus a preview sheet on dark and light
//! backgrounds, into `target/icon_preview/`.
//!   cargo run --example icon_preview
#[path = "../src/icon_art.rs"]
mod icon_art;

use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};

fn main() {
    let dir = std::path::Path::new("target/icon_preview");
    std::fs::create_dir_all(dir).expect("create target/icon_preview");
    for &sz in &icon_art::RESOURCE_SIZES {
        icon_art::render(sz).save_png(dir.join(format!("icon_{sz}.png"))).expect("save png");
    }
    // Sheet: the 256px icon, then 48/32/24/20/16 at actual size, on dark (top) and light (bottom).
    let (w, h) = (256 + 24 + 48 + 32 + 24 + 20 + 16 + 6 * 24 + 24, 2 * (256 + 48));
    let mut sheet = Pixmap::new(w as u32, h as u32).expect("sheet");
    for (row, bg) in [(0, Color::from_rgba8(32, 32, 32, 255)), (1, Color::from_rgba8(243, 243, 243, 255))] {
        let y0 = row * (256 + 48);
        let rect = tiny_skia::Rect::from_xywh(0.0, y0 as f32, w as f32, (256 + 48) as f32).unwrap();
        let mut p = tiny_skia::Paint::default();
        p.set_color(bg);
        sheet.fill_rect(rect, &p, Transform::identity(), None);
        let mut x = 24;
        for &sz in &[256u32, 48, 32, 24, 20, 16] {
            let icon = icon_art::render(sz);
            let y = y0 + 24 + (256 - sz as i32) / 2;
            sheet.draw_pixmap(x, y, icon.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            x += sz as i32 + 24;
        }
    }
    sheet.save_png(dir.join("sheet.png")).expect("save sheet");
    println!("wrote {}", dir.display());
}
