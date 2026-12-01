//! Rendering helpers: fonts, text, shapes and a per-pixel-alpha layered window surface.

use std::sync::OnceLock;

use ab_glyph::{point, Font, FontArc, PxScale, ScaleFont};
use tiny_skia::{
    FillRule, FilterQuality, Paint, Path, PathBuilder, Pixmap, PixmapMut, PixmapPaint, PixmapRef,
    Rect, Stroke, Transform,
};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// ---------------------------------------------------------------- fonts

pub struct Fonts {
    pub regular: FontArc,
    pub bold: FontArc,
    pub icons: Option<FontArc>,
}

static FONTS: OnceLock<Fonts> = OnceLock::new();

pub fn fonts() -> &'static Fonts {
    FONTS.get_or_init(|| {
        let regular = load_font(&["segoeui.ttf", "arial.ttf", "tahoma.ttf"]).expect("không tìm thấy font hệ thống");
        let bold = load_font(&["seguisb.ttf", "segoeuib.ttf"]).unwrap_or_else(|| regular.clone());
        let icons = load_font(&["SegoeIcons.ttf", "segmdl2.ttf"]);
        Fonts { regular, bold, icons }
    })
}

fn load_font(names: &[&str]) -> Option<FontArc> {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    for n in names {
        if let Ok(bytes) = std::fs::read(format!("{windir}\\Fonts\\{n}")) {
            if let Ok(f) = FontArc::try_from_vec(bytes) {
                return Some(f);
            }
        }
    }
    None
}

pub type Rgba = [u8; 4];

/// Common mutable rendering surface implemented by both heap `Pixmap` and single-buffer DIB `PixmapMut`.
pub trait DrawTarget {
    fn as_pixmap_mut(&mut self) -> PixmapMut<'_>;
}

impl DrawTarget for Pixmap {
    #[inline]
    fn as_pixmap_mut(&mut self) -> PixmapMut<'_> {
        self.as_mut()
    }
}

impl DrawTarget for PixmapMut<'_> {
    #[inline]
    fn as_pixmap_mut(&mut self) -> PixmapMut<'_> {
        let (w, h) = (self.width(), self.height());
        PixmapMut::from_bytes(self.data_mut(), w, h).expect("valid PixmapMut dimensions")
    }
}

pub fn text_width(font: &FontArc, size: f32, text: &str) -> f32 {
    let sf = font.as_scaled(PxScale::from(size));
    let mut w = 0.0;
    let mut prev = None;
    for c in text.chars() {
        let id = sf.glyph_id(c);
        if let Some(p) = prev {
            w += sf.kern(p, id);
        }
        w += sf.h_advance(id);
        prev = Some(id);
    }
    w
}

/// Truncate `text` with an ellipsis so it fits in `max_w` pixels (O(log N) binary search).
pub fn fit_text(font: &FontArc, size: f32, text: &str, max_w: f32) -> String {
    if max_w <= 0.0 {
        return String::new();
    }
    if text_width(font, size, text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    let mut best = String::new();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand = chars[..mid].iter().collect::<String>().trim_end().to_string() + "…";
        if text_width(font, size, &cand) <= max_w {
            best = cand;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    best
}

#[inline]
fn text_gamma(cov: f32) -> f32 {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    let lut = LUT.get_or_init(|| {
        let mut t = [0.0f32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            *slot = (i as f32 / 255.0).powf(0.85);
        }
        t
    });
    let idx = (cov.clamp(0.0, 1.0) * 255.0 + 0.5) as usize;
    lut[idx.min(255)]
}

#[inline]
fn blend_px(data: &mut [u8], idx: usize, c: Rgba, cov: f32) {
    let a = (c[3] as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    data[idx] = (c[0] as f32 * a + data[idx] as f32 * inv).min(255.0) as u8;
    data[idx + 1] = (c[1] as f32 * a + data[idx + 1] as f32 * inv).min(255.0) as u8;
    data[idx + 2] = (c[2] as f32 * a + data[idx + 2] as f32 * inv).min(255.0) as u8;
    data[idx + 3] = (255.0 * a + data[idx + 3] as f32 * inv).min(255.0) as u8;
}

/// Draw text with its baseline at `baseline`. Returns the x after the last glyph.
pub fn draw_text<T: DrawTarget + ?Sized>(pm: &mut T, font: &FontArc, size: f32, x: f32, baseline: f32, text: &str, color: Rgba) -> f32 {
    let mut pm = pm.as_pixmap_mut();
    let scale = PxScale::from(size);
    let sf = font.as_scaled(scale);
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    let mut caret = x;
    let mut prev = None;
    for c in text.chars() {
        let id = sf.glyph_id(c);
        if let Some(p) = prev {
            caret += sf.kern(p, id);
        }
        let glyph = id.with_scale_and_position(scale, point(caret.round(), baseline.round()));
        caret += sf.h_advance(id);
        prev = Some(id);
        if let Some(og) = font.outline_glyph(glyph) {
            let b = og.px_bounds();
            og.draw(|gx, gy, cov| {
                let px = b.min.x as i32 + gx as i32;
                let py = b.min.y as i32 + gy as i32;
                if px >= 0 && py >= 0 && px < w && py < h {
                    // slight gamma boost makes text look less thin on dark backgrounds
                    blend_px(data, ((py * w + px) * 4) as usize, color, text_gamma(cov));
                }
            });
        }
    }
    caret
}

/// Draw a single glyph (e.g. from the icon font) centred on (cx, cy).
pub fn draw_glyph_centered<T: DrawTarget + ?Sized>(pm: &mut T, font: &FontArc, size: f32, ch: char, cx: f32, cy: f32, color: Rgba) {
    let mut pm = pm.as_pixmap_mut();
    let scale = PxScale::from(size);
    let id = font.glyph_id(ch);
    let glyph = id.with_scale_and_position(scale, point(0.0, 0.0));
    let Some(og) = font.outline_glyph(glyph) else { return };
    let b = og.px_bounds();
    let ox = (cx - (b.min.x + b.max.x) / 2.0).round() as i32;
    let oy = (cy - (b.min.y + b.max.y) / 2.0).round() as i32;
    let base_x = b.min.x as i32 + ox;
    let base_y = b.min.y as i32 + oy;
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    og.draw(|gx, gy, cov| {
        let px = base_x + gx as i32;
        let py = base_y + gy as i32;
        if px >= 0 && py >= 0 && px < w && py < h {
            blend_px(data, ((py * w + px) * 4) as usize, color, cov);
        }
    });
}

// ---------------------------------------------------------------- shapes

pub fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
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

fn paint(c: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p.anti_alias = true;
    p
}

pub fn fill_path<T: DrawTarget + ?Sized>(pm: &mut T, path: &Path, c: Rgba) {
    pm.as_pixmap_mut().fill_path(path, &paint(c), FillRule::Winding, Transform::identity(), None);
}

pub fn stroke_path<T: DrawTarget + ?Sized>(pm: &mut T, path: &Path, c: Rgba, width: f32) {
    let s = Stroke { width, ..Default::default() };
    pm.as_pixmap_mut().stroke_path(path, &paint(c), &s, Transform::identity(), None);
}

pub fn fill_rect<T: DrawTarget + ?Sized>(pm: &mut T, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
    if let Some(r) = Rect::from_xywh(x, y, w.max(0.0), h.max(0.0)) {
        let mut p = paint(c);
        p.anti_alias = false;
        pm.as_pixmap_mut().fill_rect(r, &p, Transform::identity(), None);
    }
}

pub fn fill_rrect<T: DrawTarget + ?Sized>(pm: &mut T, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
    if let Some(p) = rounded_rect(x, y, w, h, r) {
        fill_path(pm, &p, c);
    }
}

pub fn fill_circle<T: DrawTarget + ?Sized>(pm: &mut T, cx: f32, cy: f32, r: f32, c: Rgba) {
    if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
        fill_path(pm, &p, c);
    }
}

pub fn draw_image<T: DrawTarget + ?Sized>(pm: &mut T, img: &Pixmap, x: f32, y: f32, size: f32, opacity: f32) {
    let w = img.width().max(1) as f32;
    let s = size / w;
    let exact_1to1 = (size - w).abs() <= 0.25
        && (x - x.round()).abs() < 0.01
        && (y - y.round()).abs() < 0.01;
    let quality = if exact_1to1 {
        FilterQuality::Nearest
    } else if s >= 0.5 {
        FilterQuality::Bilinear
    } else {
        FilterQuality::Bicubic
    };
    let t = Transform::from_row(s, 0.0, 0.0, s, x, y);
    let pp = PixmapPaint { opacity, quality, ..Default::default() };
    pm.as_pixmap_mut().draw_pixmap(0, 0, img.as_ref(), &pp, t, None);
}

/// High-quality downscale for oversized icon bitmaps (runs once at icon load time so per-frame
/// rendering can blit 1:1 or gently bilinear-scale instead of 4x4 bicubic from 256px).
pub fn downscale_pixmap(img: Pixmap, target_px: u32) -> Pixmap {
    let target = target_px.max(1);
    let w = img.width();
    let h = img.height();
    if w <= target && h <= target {
        return img;
    }
    // Two-step halving avoids aliasing when shrinking by more than 2x (e.g. 256 -> 40).
    let mut cur = img;
    while cur.width() > target * 2 && cur.height() > target * 2 {
        let nw = (cur.width() / 2).max(target);
        let nh = (cur.height() / 2).max(target);
        let Some(mut step) = Pixmap::new(nw, nh) else { break };
        let sx = nw as f32 / cur.width() as f32;
        let sy = nh as f32 / cur.height() as f32;
        let pp = PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() };
        step.draw_pixmap(0, 0, cur.as_ref(), &pp, Transform::from_scale(sx, sy), None);
        cur = step;
    }
    let scale = (target as f32 / cur.width().max(1) as f32).min(target as f32 / cur.height().max(1) as f32);
    let nw = ((cur.width() as f32 * scale).round() as u32).max(1);
    let nh = ((cur.height() as f32 * scale).round() as u32).max(1);
    let Some(mut out) = Pixmap::new(nw, nh) else { return cur };
    let sx = nw as f32 / cur.width().max(1) as f32;
    let sy = nh as f32 / cur.height().max(1) as f32;
    let pp = PixmapPaint { quality: FilterQuality::Bicubic, ..Default::default() };
    out.draw_pixmap(0, 0, cur.as_ref(), &pp, Transform::from_scale(sx, sy), None);
    out
}

// ---------------------------------------------------------------- layered window surface

/// Convert premultiplied RGBA pixels to BGRA in place (direct GDI DIB upload without a second buffer).
fn swap_rgba_bgra_inplace(bytes: &mut [u8]) {
    for px in bytes.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
}

pub struct Surface {
    memdc: HDC,
    hbm: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    pub w: i32,
    pub h: i32,
}

impl Surface {
    pub fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let screen = GetDC(None);
            let memdc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(Some(memdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(memdc);
                return None;
            };
            let old = SelectObject(memdc, hbm.into());
            Some(Surface { memdc, hbm, old, bits: bits as *mut u8, w, h })
        }
    }

    #[inline]
    fn bytes_mut(&mut self) -> &mut [u8] {
        let n = (self.w * self.h * 4) as usize;
        unsafe { std::slice::from_raw_parts_mut(self.bits, n) }
    }

    /// Clear the DIB and borrow it directly as a `tiny-skia` `PixmapMut` (zero duplicate heap buffer).
    fn begin_pixmap(&mut self) -> Option<PixmapMut<'_>> {
        let (w, h) = (self.w as u32, self.h as u32);
        let bytes = self.bytes_mut();
        bytes.fill(0);
        PixmapMut::from_bytes(bytes, w, h)
    }

    /// Swap the rendered RGBA DIB to BGRA in place and push it to the layered window.
    fn present_inplace(&mut self, hwnd: HWND, x: i32, y: i32, dump_dir: Option<&str>) {
        let (w, h) = (self.w, self.h);
        if let Some(dir) = dump_dir {
            let bytes = self.bytes_mut();
            if let Some(pr) = PixmapRef::from_bytes(bytes, w as u32, h as u32) {
                let name = crate::util::class_name(hwnd).replace('.', "_");
                let _ = pr.to_owned().save_png(format!("{dir}/{name}@{x},{y}.png"));
            }
        }
        swap_rgba_bgra_inplace(self.bytes_mut());
        unsafe {
            let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
            let pt = POINT { x, y };
            let sz = SIZE { cx: w, cy: h };
            let src_pt = POINT { x: 0, y: 0 };
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pt as *const POINT),
                Some(&sz as *const SIZE),
                Some(self.memdc),
                Some(&src_pt as *const POINT),
                COLORREF(0),
                Some(&blend as *const BLENDFUNCTION),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.memdc, self.old);
            let _ = DeleteObject(self.hbm.into());
            let _ = DeleteDC(self.memdc);
        }
    }
}

/// Single-buffer layered-window DIB surface resized on demand: renders directly into the GDI DIB
/// via `PixmapMut`, cutting surface RAM in half and eliminating a full-frame heap-to-DIB memcpy.
#[derive(Default)]
pub struct Canvas {
    surface: Option<Surface>,
}

impl Canvas {
    pub fn begin(&mut self, w: i32, h: i32) -> Option<PixmapMut<'_>> {
        let (w, h) = (w.max(1), h.max(1));
        let ok = self.surface.as_ref().map(|s| s.w == w && s.h == h).unwrap_or(false);
        if !ok {
            self.surface = Surface::new(w, h);
        }
        self.surface.as_mut()?.begin_pixmap()
    }

    pub fn present(&mut self, hwnd: HWND, x: i32, y: i32) {
        static DUMP_DIR: OnceLock<Option<String>> = OnceLock::new();
        if let Some(s) = self.surface.as_mut() {
            let dump = DUMP_DIR.get_or_init(|| std::env::var("WINDOCK_DUMP").ok()).as_deref();
            s.present_inplace(hwnd, x, y, dump);
        }
    }

    /// Release the GDI DIB surface (e.g. when a transient popup hides).
    pub fn release(&mut self) {
        self.surface = None;
    }
}

// ---------------------------------------------------------------- normal (non-layered) windows

thread_local! {
    static BGRA_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Drop the reusable BGRA staging buffer after transient windows (Settings, Preview, Menu) close
/// so peak window sizes (up to 33 MB on 4K) are not permanently retained in RAM.
pub fn release_blit_scratch() {
    BGRA_SCRATCH.with(|cell| {
        let mut bgra = cell.borrow_mut();
        *bgra = Vec::new();
    });
}

/// Paint an opaque pixmap onto a window DC (used in WM_PAINT of normal windows).
pub fn blit(hdc: HDC, pm: &Pixmap) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let len = (w * h * 4) as usize;
    BGRA_SCRATCH.with(|cell| {
        let mut bgra = cell.borrow_mut();
        bgra.resize(len, 0);
        for (dst, src) in bgra.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        unsafe {
            SetDIBitsToDevice(hdc, 0, 0, w as u32, h as u32, 0, 0, 0, h as u32, bgra.as_ptr() as *const _, &bmi, DIB_RGB_COLORS);
        }
        // Release excess capacity if the window shrank significantly (e.g. un-maximizing Settings).
        let cap_floor = len.max(512 * 1024);
        if bgra.capacity() > cap_floor * 2 {
            bgra.shrink_to(cap_floor);
        }
    });
}

/// Lift a Windows colorization RGB into a legible dark-mode Fluent accent (similar to
/// WinUI 3 `SystemAccentColorLight2`), falling back to Windows 11 default blue `#60CDFF`.
pub fn dark_mode_accent(rgb: [u8; 3]) -> Rgba {
    const FALLBACK: Rgba = [96, 205, 255, 255];
    let [r, g, b] = rgb;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    if max_c < 24 || (max_c - min_c) < 12 {
        return FALLBACK;
    }
    // Perceived luminance; if already bright enough on #2B2B2B keep close, else lift toward white.
    let lum = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
    let target = 178.0f32;
    if lum >= target {
        return [r, g, b, 255];
    }
    let blend = ((target - lum) / (255.0 - lum)).clamp(0.0, 0.58);
    let lift = |c: u8| (c as f32 + (255.0 - c as f32) * blend).round().clamp(0.0, 255.0) as u8;
    [lift(r), lift(g), lift(b), 255]
}

/// Read the active Windows 11 DWM accent color adapted for dark-mode surfaces.
pub fn windows_accent() -> Rgba {
    use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
    let mut color = 0u32;
    let mut opaque = windows::core::BOOL(0);
    unsafe {
        if DwmGetColorizationColor(&mut color, &mut opaque).is_ok() {
            let r = ((color >> 16) & 0xFF) as u8;
            let g = ((color >> 8) & 0xFF) as u8;
            let b = (color & 0xFF) as u8;
            return dark_mode_accent([r, g, b]);
        }
    }
    [96, 205, 255, 255]
}

/// Windows 11 look for a standalone app window: dark mode, rounded corners, custom caption color.
pub fn style_app_window(hwnd: HWND, caption_rgb: [u8; 3]) {
    use windows::Win32::Graphics::Dwm::*;
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const _, 4);
        let [r, g, b] = caption_rgb;
        let c: u32 = r as u32 | (g as u32) << 8 | (b as u32) << 16;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &c as *const _ as *const _, 4);
    }
}

/// Windows 11 look for a popup: dark mode, rounded corners, subtle border.
pub fn style_popup(hwnd: HWND, border: Option<[u8; 3]>) {
    use windows::Win32::Graphics::Dwm::*;
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const _, 4);
        if let Some([r, g, b]) = border {
            let c: u32 = r as u32 | (g as u32) << 8 | (b as u32) << 16;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &c as *const _ as *const _, 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_mode_accent_lifts_dark_colors_and_falls_back_for_neutral() {
        assert_eq!(dark_mode_accent([0, 0, 0]), [96, 205, 255, 255]);
        assert_eq!(dark_mode_accent([80, 80, 80]), [96, 205, 255, 255]);
        let lifted = dark_mode_accent([0, 120, 212]); // classic Windows blue
        assert!(lifted[2] > 212 && lifted[1] > 120);
        assert_eq!(lifted[3], 255);
    }

    #[test]
    fn text_gamma_lut_matches_powf_and_stays_in_unit_range() {
        assert_eq!(text_gamma(0.0), 0.0);
        assert_eq!(text_gamma(1.0), 1.0);
        let mid = text_gamma(0.5);
        assert!((mid - 0.5_f32.powf(0.85)).abs() < 0.01);
    }

    #[test]
    fn downscale_pixmap_shrinks_oversized_and_preserves_small() {
        let big = Pixmap::new(256, 256).unwrap();
        let shrunk = downscale_pixmap(big, 40);
        assert_eq!((shrunk.width(), shrunk.height()), (40, 40));

        let exact = Pixmap::new(48, 48).unwrap();
        let kept = downscale_pixmap(exact, 48);
        assert_eq!((kept.width(), kept.height()), (48, 48));
    }

    #[test]
    fn fit_text_binary_search_truncates_cleanly_within_max_width() {
        let f = &fonts().regular;
        let long = "Sales&Product Report_Q4.26_Hoài Nam - Microsoft Excel (Very Long Window Title)";
        let fitted = fit_text(f, 15.0, long, 120.0);
        assert!(fitted.ends_with('…'));
        assert!(text_width(f, 15.0, &fitted) <= 120.0);
        assert_eq!(fit_text(f, 15.0, "Short", 500.0), "Short");
    }

    #[test]
    fn swap_rgba_bgra_inplace_swaps_red_and_blue_preserving_green_and_alpha() {
        let mut buf = [10, 20, 30, 200, 255, 128, 0, 255];
        swap_rgba_bgra_inplace(&mut buf);
        assert_eq!(buf, [30, 20, 10, 200, 0, 128, 255, 255]);
    }
}
