//! Rendering helpers: fonts, text, shapes and a per-pixel-alpha layered window surface.

use std::sync::OnceLock;

use tiny_skia::{
    FillRule, FilterQuality, Paint, Path, PathBuilder, Pixmap, PixmapMut, PixmapPaint, PixmapRef,
    Rect, Stroke, Transform,
};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub use crate::text::FontFace;

// ---------------------------------------------------------------- fonts

pub struct Fonts {
    pub regular: FontFace,
    pub bold: FontFace,
    pub icons: Option<FontFace>,
}

static FONTS: OnceLock<Fonts> = OnceLock::new();

pub fn fonts() -> &'static Fonts {
    FONTS.get_or_init(|| Fonts {
        regular: FontFace::Regular,
        bold: FontFace::SemiBold,
        icons: crate::text::has_icons_font().then_some(FontFace::Icons),
    })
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

pub fn text_width(font: &FontFace, size: f32, text: &str) -> f32 {
    crate::text::text_width(*font, size, text)
}

/// Truncate `text` with an ellipsis so it fits in `max_w` pixels (O(log N) binary search).
pub fn fit_text(font: &FontFace, size: f32, text: &str, max_w: f32) -> String {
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

/// Draw text with its baseline at `baseline`. Returns the x after the last glyph.
pub fn draw_text<T: DrawTarget + ?Sized>(
    pm: &mut T,
    font: &FontFace,
    size: f32,
    x: f32,
    baseline: f32,
    text: &str,
    color: Rgba,
) -> f32 {
    crate::text::draw_text(pm, *font, size, x, baseline, text, color)
}

/// Draw a single glyph (e.g. from the icon font) centred on (cx, cy).
pub fn draw_glyph_centered<T: DrawTarget + ?Sized>(
    pm: &mut T,
    _font: &FontFace,
    size: f32,
    ch: char,
    cx: f32,
    cy: f32,
    color: Rgba,
) {
    crate::text::draw_glyph_centered(pm, size, ch, cx, cy, color)
}

// ---------------------------------------------------------------- shapes

pub fn rounded_rect_corners(x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) -> Option<Path> {
    let max_r = (w / 2.0).min(h / 2.0).max(0.0);
    let (tl, tr, br, bl) = (tl.clamp(0.0, max_r), tr.clamp(0.0, max_r), br.clamp(0.0, max_r), bl.clamp(0.0, max_r));
    let k = 0.5523;
    let mut pb = PathBuilder::new();
    pb.move_to(x + tl, y);
    pb.line_to(x + w - tr, y);
    if tr > 0.0 {
        pb.cubic_to(x + w - tr + k * tr, y, x + w, y + tr - k * tr, x + w, y + tr);
    }
    pb.line_to(x + w, y + h - br);
    if br > 0.0 {
        pb.cubic_to(x + w, y + h - br + k * br, x + w - br + k * br, y + h, x + w - br, y + h);
    }
    pb.line_to(x + bl, y + h);
    if bl > 0.0 {
        pb.cubic_to(x + bl - k * bl, y + h, x, y + h - bl + k * bl, x, y + h - bl);
    }
    pb.line_to(x, y + tl);
    if tl > 0.0 {
        pb.cubic_to(x, y + tl - k * tl, x + tl - k * tl, y, x + tl, y);
    }
    pb.close();
    pb.finish()
}

pub fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    rounded_rect_corners(x, y, w, h, r, r, r, r)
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

/// Set every pixel of the integer rect `[x0, x1) × [y0, y1)` to `c` (no blending, clipped).
/// Much faster than `fill_rect` for large areas, e.g. clearing a window to its background.
pub fn fill_rect_replace(pm: &mut Pixmap, x0: i32, y0: i32, x1: i32, y1: i32, c: Rgba) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let (x0, x1, y0, y1) = (x0.clamp(0, w), x1.clamp(0, w), y0.clamp(0, h), y1.clamp(0, h));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let px = tiny_skia::ColorU8::from_rgba(c[0], c[1], c[2], c[3]).premultiply();
    let pixels = pm.pixels_mut();
    for y in y0..y1 {
        let row = (y * w) as usize;
        pixels[row + x0 as usize..row + x1 as usize].fill(px);
    }
}

/// Copy `src` into `dst` with its top-left corner at `(x, y)`, replacing pixels (clipped).
/// A plain row copy: `draw_pixmap` runs the full raster pipeline for the same result.
pub fn copy_pixmap(dst: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    let (dw, dh) = (dst.width() as i32, dst.height() as i32);
    let (sw, sh) = (src.width() as i32, src.height() as i32);
    let (cx0, cy0) = (x.max(0), y.max(0));
    let (cx1, cy1) = ((x + sw).min(dw), (y + sh).min(dh));
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    let n = (cx1 - cx0) as usize;
    let sp = src.pixels();
    let dp = dst.pixels_mut();
    for dy in cy0..cy1 {
        let s0 = ((dy - y) * sw + (cx0 - x)) as usize;
        let d0 = (dy * dw + cx0) as usize;
        dp[d0..d0 + n].copy_from_slice(&sp[s0..s0 + n]);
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

/// The middle of an encoded picture (JPEG, PNG…) as a square of `px` pixels.
pub fn decode_square(bytes: &[u8], px: u32) -> Option<Pixmap> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let frame = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        let k = px as f32 / w.min(h).max(1) as f32;
        let (sw, sh) = (((w as f32 * k).round() as u32).max(px), ((h as f32 * k).round() as u32).max(px));
        let small = wic.CreateBitmapScaler().ok()?;
        small.Initialize(&frame, sw, sh, WICBitmapInterpolationModeFant).ok()?;
        let rgba = wic.CreateFormatConverter().ok()?;
        rgba.Initialize(&small, &GUID_WICPixelFormat32bppPRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut out = Pixmap::new(px, px)?;
        let part = WICRect { X: ((sw - px) / 2) as i32, Y: ((sh - px) / 2) as i32, Width: px as i32, Height: px as i32 };
        rgba.CopyPixels(&part, px * 4, out.data_mut()).ok()?;
        Some(out)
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

    /// Redraw only the columns `c0..c1` of an already presented frame and push just them to the
    /// layered window: they are cleared, drawn by `draw` (which must stay inside them) and sent
    /// as the dirty rectangle. The rest of the frame (already BGRA) is left as it is.
    fn patch_columns(&mut self, hwnd: HWND, x: i32, y: i32, c0: i32, c1: i32, draw: impl FnOnce(&mut PixmapMut<'_>)) -> bool {
        let (w, h) = (self.w, self.h);
        let (c0, c1) = (c0.clamp(0, w), c1.clamp(0, w));
        if c0 >= c1 {
            return false;
        }
        let stride = w as usize * 4;
        let span = c0 as usize * 4..c1 as usize * 4;
        {
            let bytes = self.bytes_mut();
            for row in bytes.chunks_exact_mut(stride) {
                row[span.clone()].fill(0);
            }
            let Some(mut pm) = PixmapMut::from_bytes(bytes, w as u32, h as u32) else { return false };
            draw(&mut pm);
            for row in bytes.chunks_exact_mut(stride) {
                swap_rgba_bgra_inplace(&mut row[span.clone()]);
            }
        }
        unsafe {
            let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
            let pt = POINT { x, y };
            let sz = SIZE { cx: w, cy: h };
            let src_pt = POINT { x: 0, y: 0 };
            let dirty = RECT { left: c0, top: 0, right: c1, bottom: h };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: HDC::default(),
                pptDst: &pt,
                psize: &sz,
                hdcSrc: self.memdc,
                pptSrc: &src_pt,
                crKey: COLORREF(0),
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: &dirty,
            };
            UpdateLayeredWindowIndirect(hwnd, &info).as_bool()
        }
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
    /// What was presented last.
    #[cfg(test)]
    pub fn picture(&mut self) -> Pixmap {
        let s = self.surface.as_mut().unwrap();
        let (w, h) = (s.w as u32, s.h as u32);
        let mut bytes = s.bytes_mut().to_vec();
        swap_rgba_bgra_inplace(&mut bytes);
        Pixmap::from_vec(bytes, tiny_skia::IntSize::from_wh(w, h).unwrap()).unwrap()
    }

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

    /// Redraw only columns `c0..c1` of the last presented `w` x `h` frame (see
    /// [`Surface::patch_columns`]). False when there is no such frame: render it all instead.
    pub fn patch_columns(&mut self, hwnd: HWND, x: i32, y: i32, size: (i32, i32), cols: (i32, i32), draw: impl FnOnce(&mut PixmapMut<'_>)) -> bool {
        match self.surface.as_mut() {
            Some(s) if (s.w, s.h) == size => s.patch_columns(hwnd, x, y, cols.0, cols.1, draw),
            _ => false,
        }
    }

    /// Show the last presented frame again, this opaque (0..=255).
    pub fn fade(&self, hwnd: HWND, alpha: u8) {
        if let Some(s) = &self.surface {
            let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: 1 };
            let (sz, src) = (SIZE { cx: s.w, cy: s.h }, POINT::default());
            unsafe {
                let _ = UpdateLayeredWindow(hwnd, None, None, Some(&sz), Some(s.memdc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
            }
        }
    }

    /// Release the GDI DIB surface (e.g. when a transient popup hides).
    pub fn release(&mut self) {
        self.surface = None;
    }
}

// ---------------------------------------------------------------- normal (non-layered) windows

thread_local! {
    static BLIT_SURFACE: std::cell::RefCell<Option<Surface>> = const { std::cell::RefCell::new(None) };
}

/// Drop reusable staging DIBs after transient windows (Settings, Preview, Menu) close
/// so peak window sizes (up to 33 MB on 4K) are not permanently retained in RAM.
pub fn release_blit_scratch() {
    BLIT_SURFACE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    crate::text::release_scratch();
}

fn blit_inner(hdc: HDC, pm: &Pixmap, preserve_alpha: bool) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    if w <= 0 || h <= 0 {
        return;
    }
    BLIT_SURFACE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let needs_new = slot.as_ref().map(|s| s.w != w || s.h != h).unwrap_or(true);
        if needs_new {
            *slot = Surface::new(w, h);
        }
        let Some(surf) = slot.as_mut() else { return };
        let dst_bytes = surf.bytes_mut();
        if preserve_alpha {
            for (dst, src) in dst_bytes.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = src[3];
            }
        } else {
            for (dst, src) in dst_bytes.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
        }
        unsafe {
            let _ = BitBlt(hdc, 0, 0, w, h, Some(surf.memdc), 0, 0, SRCCOPY);
        }
    });
}

/// Paint an opaque pixmap onto a window DC (used in WM_PAINT of normal windows).
#[allow(dead_code)]
pub fn blit(hdc: HDC, pm: &Pixmap) {
    blit_inner(hdc, pm, false);
}

/// Paint a premultiplied-alpha pixmap onto a DWM-extended window DC via `BitBlt` from a 32-bit
/// DIBSection so all 4 channels (B, G, R, A) pass cleanly to Windows 11 Mica / Acrylic DWM compositing.
pub fn blit_alpha(hdc: HDC, pm: &Pixmap) {
    blit_inner(hdc, pm, true);
}

/// WinDock's accent: a deep, saturated blue (in the spirit of macOS dark-mode system blue)
/// used for fills such as switches, selections and check marks. Fixed, so the app keeps
/// one refined look instead of the washed-out pastel Windows derives for dark mode.
pub const ACCENT: Rgba = [10, 132, 255, 255];
/// The same blue lifted a little for text and glyphs on dark surfaces (links, icons).
pub const ACCENT_TEXT: Rgba = [77, 163, 255, 255];

pub fn accent() -> Rgba {
    ACCENT
}

fn enable_dwm_backdrop(hwnd: HWND, backdrop: windows::Win32::Graphics::Dwm::DWM_SYSTEMBACKDROP_TYPE) -> bool {
    use windows::Win32::Graphics::Dwm::*;
    use windows::Win32::UI::Controls::MARGINS;
    unsafe {
        let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        if DwmExtendFrameIntoClientArea(hwnd, &margins).is_err() {
            return false;
        }
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const _,
            std::mem::size_of_val(&backdrop) as u32,
        )
        .is_ok()
    }
}

/// Windows 11 Fluent 2 look for an app window: dark mode, rounded corners, and native Mica Alt
/// (matching Task Manager) with seamless titlebar integration. Returns `true` when Mica is active;
/// falls back to opaque `fallback_caption_rgb` on older Windows builds.
pub fn style_app_window_mica(hwnd: HWND, fallback_caption_rgb: [u8; 3]) -> bool {
    use windows::Win32::Graphics::Dwm::*;
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const _, 4);
        if enable_dwm_backdrop(hwnd, DWMSBT_TABBEDWINDOW) || enable_dwm_backdrop(hwnd, DWMSBT_MAINWINDOW) {
            return true;
        }
        let [r, g, b] = fallback_caption_rgb;
        let c: u32 = r as u32 | (g as u32) << 8 | (b as u32) << 16;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &c as *const _ as *const _, 4);
        false
    }
}

/// Windows 11 Fluent 2 look for a transient popup: dark mode, rounded corners, subtle border,
/// and native DWM Acrylic (`DWMSBT_TRANSIENTWINDOW`). Returns `true` when Acrylic is active.
pub fn style_popup_acrylic(hwnd: HWND, border: Option<[u8; 3]>) -> bool {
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
        enable_dwm_backdrop(hwnd, DWMSBT_TRANSIENTWINDOW)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_rect_replace_writes_premultiplied_pixels_and_clips() {
        let mut pm = Pixmap::new(4, 3).unwrap();
        fill_rect_replace(&mut pm, 0, 0, 4, 3, [9, 9, 9, 255]);
        // Half-transparent white, partly outside the pixmap: replaces, does not blend.
        fill_rect_replace(&mut pm, 2, -5, 10, 2, [255, 255, 255, 128]);
        let px = |x: u32, y: u32| pm.pixel(x, y).unwrap();
        assert_eq!((px(1, 0).red(), px(1, 0).alpha()), (9, 255));
        assert_eq!((px(2, 0).red(), px(2, 0).alpha()), (128, 128));
        assert_eq!((px(3, 1).red(), px(3, 1).alpha()), (128, 128));
        assert_eq!(px(3, 2).alpha(), 255);
    }

    #[test]
    fn copy_pixmap_copies_rows_at_offset_and_clips() {
        let mut src = Pixmap::new(3, 2).unwrap();
        fill_rect_replace(&mut src, 0, 0, 3, 2, [200, 0, 0, 255]);
        let mut dst = Pixmap::new(4, 4).unwrap();
        copy_pixmap(&mut dst, &src, 2, 3); // only (2..4, 3) is inside
        assert_eq!(dst.pixel(2, 3).unwrap().red(), 200);
        assert_eq!(dst.pixel(3, 3).unwrap().red(), 200);
        assert_eq!(dst.pixel(1, 3).unwrap().alpha(), 0);
        assert_eq!(dst.pixel(2, 2).unwrap().alpha(), 0);
        copy_pixmap(&mut dst, &src, -2, -1); // (0, 0) gets src (2, 1)
        assert_eq!(dst.pixel(0, 0).unwrap().red(), 200);
        assert_eq!(dst.pixel(1, 0).unwrap().alpha(), 0);
    }

    #[test]
    fn directwrite_measures_and_rasterizes_vietnamese_text() {
        let f = &fonts().regular;
        let w = text_width(f, 14.0, "Bỏ khỏi Dock");
        assert!(w > 40.0, "expected positive width, got {w}");
        let mut pm = Pixmap::new(200, 40).unwrap();
        let end_x = draw_text(&mut pm, f, 14.0, 4.0, 24.0, "Bỏ khỏi Dock", [255, 255, 255, 255]);
        assert!(end_x > 44.0);
        let non_zero = pm.data().chunks_exact(4).filter(|px| px[3] > 0).count();
        assert!(non_zero > 50, "expected rasterized text pixels, got {non_zero}");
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

/// Debug aid: when `WINDOCK_DUMP=<dir>` is set, save `pm` composited over `bg` as `<dir>/<name>.png`
/// (used for normal windows and popups, which `Canvas::present` does not cover).
pub fn dump_png(name: &str, pm: &Pixmap, bg: Rgba) {
    static DIR: OnceLock<Option<String>> = OnceLock::new();
    let Some(dir) = DIR.get_or_init(|| std::env::var("WINDOCK_DUMP").ok()).as_deref() else { return };
    let Some(mut out) = Pixmap::new(pm.width(), pm.height()) else { return };
    out.fill(tiny_skia::Color::from_rgba8(bg[0], bg[1], bg[2], 255));
    out.draw_pixmap(0, 0, pm.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
    let _ = out.save_png(format!("{dir}/{name}.png"));
}
