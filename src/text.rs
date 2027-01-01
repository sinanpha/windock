//! Native Windows 11 DirectWrite + Direct2D software text rasterizer.
//!
//! Uses `Segoe UI Variable Text`, `Segoe UI Variable Display`, and `Segoe Fluent Icons` via
//! Windows' shared DirectWrite font cache (zero private heap TTF copies, native subpixel
//! hinting, Vietnamese diacritics, and automatic fallback) and caches tight 1-byte/px alpha
//! masks for fast premultiplied `SRC_OVER` compositing onto any `tiny_skia` / DIB surface.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows_numerics::Vector2;
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_LINE_METRICS, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};

use crate::gfx::{DrawTarget, Rgba};

const MAX_FORMATS: usize = 64;
const MAX_RUN_CACHE: usize = 384;
const MAX_GLYPH_CACHE: usize = 192;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FontFace {
    Regular,
    SemiBold,
    #[allow(dead_code)] // kept for large display titles; the Task Manager layout uses SemiBold
    Display,
    Icons,
}

struct ScratchDib {
    memdc: HDC,
    hbm: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl ScratchDib {
    fn new(w: i32, h: i32) -> Option<Self> {
        let (w, h) = (w.max(16), h.max(16));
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
            Some(Self { memdc, hbm, old, bits: bits as *mut u8, w, h })
        }
    }

    fn ensure(&mut self, w: i32, h: i32) -> bool {
        if self.w >= w && self.h >= h {
            return true;
        }
        let nw = ((w.max(self.w).max(16)) as u32).next_power_of_two().min(4096) as i32;
        let nh = ((h.max(self.h).max(16)) as u32).next_power_of_two().min(512) as i32;
        if let Some(next) = Self::new(nw.max(w), nh.max(h)) {
            *self = next;
            true
        } else {
            false
        }
    }

    #[inline]
    fn bytes(&self) -> &[u8] {
        let n = (self.w * self.h * 4) as usize;
        unsafe { std::slice::from_raw_parts(self.bits, n) }
    }
}

impl Drop for ScratchDib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.memdc, self.old);
            let _ = DeleteObject(self.hbm.into());
            let _ = DeleteDC(self.memdc);
        }
    }
}

struct CachedRun {
    /// Tight cropped bounding box offset relative to `(x.round(), baseline.round())`.
    off_x: i32,
    off_y: i32,
    w: i32,
    h: i32,
    advance: f32,
    alpha: Vec<u8>,
}

struct CachedGlyph {
    w: i32,
    h: i32,
    alpha: Vec<u8>,
}

struct Engine {
    dwrite: IDWriteFactory,
    _d2d: ID2D1Factory,
    rt: ID2D1DCRenderTarget,
    white: ID2D1SolidColorBrush,
    family_text: HSTRING,
    family_display: HSTRING,
    family_icons: Option<HSTRING>,
    scratch: Option<ScratchDib>,
    formats: HashMap<(FontFace, u32), IDWriteTextFormat>,
    runs: HashMap<(FontFace, u32, String), Rc<CachedRun>>,
    glyphs: HashMap<(u32, char), Rc<CachedGlyph>>,
}

/// How many texts and glyphs this thread had Windows draw.
#[cfg(test)]
pub fn drawn() -> usize {
    DRAWN.with(|n| n.get())
}

#[cfg(test)]
thread_local! {
    static DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

fn family_exists(dwrite: &IDWriteFactory, name: PCWSTR) -> bool {
    unsafe {
        let mut coll = None;
        if dwrite.GetSystemFontCollection(&mut coll, false).is_err() {
            return false;
        }
        let Some(coll) = coll else { return false };
        let mut idx = 0u32;
        let mut exists = windows::core::BOOL(0);
        coll.FindFamilyName(name, &mut idx, &mut exists).is_ok() && exists.as_bool()
    }
}

fn pick_family(dwrite: &IDWriteFactory, candidates: &[PCWSTR], fallback: &str) -> HSTRING {
    for &c in candidates {
        if family_exists(dwrite, c) {
            return HSTRING::from(unsafe { c.to_string().unwrap_or_else(|_| fallback.to_string()) });
        }
    }
    HSTRING::from(fallback)
}

fn create_engine() -> Option<Engine> {
    unsafe {
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = d2d.CreateDCRenderTarget(&props).ok()?;
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let white = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, None).ok()?;

        let family_text = pick_family(&dwrite, &[w!("Segoe UI Variable Text"), w!("Segoe UI")], "Segoe UI");
        let family_display = pick_family(
            &dwrite,
            &[w!("Segoe UI Variable Display"), w!("Segoe UI Variable Text"), w!("Segoe UI")],
            "Segoe UI",
        );
        let family_icons = if family_exists(&dwrite, w!("Segoe Fluent Icons")) {
            Some(HSTRING::from("Segoe Fluent Icons"))
        } else if family_exists(&dwrite, w!("Segoe MDL2 Assets")) {
            Some(HSTRING::from("Segoe MDL2 Assets"))
        } else {
            None
        };

        Some(Engine {
            dwrite,
            _d2d: d2d,
            rt,
            white,
            family_text,
            family_display,
            family_icons,
            scratch: None,
            formats: HashMap::new(),
            runs: HashMap::new(),
            glyphs: HashMap::new(),
        })
    }
}

fn with_engine<R>(f: impl FnOnce(&mut Engine) -> R) -> Option<R> {
    ENGINE.with(|cell| {
        let mut g = cell.borrow_mut();
        if g.is_none() {
            *g = create_engine();
        }
        g.as_mut().map(f)
    })
}

/// Quantize font size to 0.25 px so cache keys stay compact without visible precision loss.
#[inline]
fn size_key(size: f32) -> u32 {
    (size.clamp(1.0, 256.0) * 4.0).round() as u32
}

impl Engine {
    fn format_for(&mut self, face: FontFace, size: f32) -> Option<IDWriteTextFormat> {
        let sk = size_key(size);
        if let Some(fmt) = self.formats.get(&(face, sk)) {
            return Some(fmt.clone());
        }
        let (family, weight): (&HSTRING, DWRITE_FONT_WEIGHT) = match face {
            FontFace::Regular => (&self.family_text, DWRITE_FONT_WEIGHT_REGULAR),
            FontFace::SemiBold => (&self.family_text, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            FontFace::Display => (&self.family_display, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            FontFace::Icons => (self.family_icons.as_ref()?, DWRITE_FONT_WEIGHT_REGULAR),
        };
        let actual_size = sk as f32 / 4.0;
        let fmt = unsafe {
            let f = self
                .dwrite
                .CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    actual_size,
                    w!(""),
                )
                .ok()?;
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            f
        };
        if self.formats.len() >= MAX_FORMATS {
            self.formats.clear();
        }
        self.formats.insert((face, sk), fmt.clone());
        Some(fmt)
    }

    fn layout_for(&mut self, face: FontFace, size: f32, text: &str) -> Option<(IDWriteTextLayout, f32, f32, f32)> {
        let fmt = self.format_for(face, size)?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let layout = self.dwrite.CreateTextLayout(&wide, &fmt, 100_000.0, 100_000.0).ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).ok()?;
            let mut lm = [DWRITE_LINE_METRICS::default(); 1];
            let mut count = 0u32;
            let baseline = if layout.GetLineMetrics(Some(&mut lm), &mut count).is_ok() && count > 0 {
                lm[0].baseline
            } else {
                size * 0.8
            };
            Some((layout, m.widthIncludingTrailingWhitespace, m.height, baseline))
        }
    }

    fn rasterize_tight(&mut self, layout: &IDWriteTextLayout, w_est: f32, h_est: f32, pad: i32) -> Option<(i32, i32, i32, i32, Vec<u8>)> {
        #[cfg(test)]
        DRAWN.with(|n| n.set(n.get() + 1));
        let bw = (w_est.ceil() as i32 + pad * 2).clamp(1, 4096);
        let bh = (h_est.ceil() as i32 + pad * 2).clamp(1, 512);
        if self.scratch.is_none() {
            self.scratch = ScratchDib::new(bw.max(256), bh.max(64));
        }
        let scratch = self.scratch.as_mut()?;
        if !scratch.ensure(bw, bh) {
            return None;
        }
        let rc = RECT { left: 0, top: 0, right: bw, bottom: bh };
        unsafe {
            self.rt.BindDC(scratch.memdc, &rc).ok()?;
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            self.rt.DrawTextLayout(
                Vector2 { X: pad as f32, Y: pad as f32 },
                layout,
                &self.white,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            self.rt.EndDraw(None, None).ok()?;
        }

        let stride = scratch.w as usize * 4;
        let bytes = scratch.bytes();
        let (mut min_x, mut min_y) = (bw, bh);
        let (mut max_x, mut max_y) = (-1i32, -1i32);
        for y in 0..bh {
            let row = y as usize * stride;
            for x in 0..bw {
                if bytes[row + x as usize * 4 + 3] != 0 {
                    if x < min_x { min_x = x; }
                    if x > max_x { max_x = x; }
                    if y < min_y { min_y = y; }
                    if y > max_y { max_y = y; }
                }
            }
        }
        if max_x < min_x || max_y < min_y {
            return Some((0, 0, 0, 0, Vec::new()));
        }
        let tw = max_x - min_x + 1;
        let th = max_y - min_y + 1;
        let mut alpha = vec![0u8; (tw * th) as usize];
        for y in 0..th {
            let src_row = (min_y + y) as usize * stride + min_x as usize * 4;
            let dst_row = (y * tw) as usize;
            for x in 0..tw as usize {
                alpha[dst_row + x] = bytes[src_row + x * 4 + 3];
            }
        }
        Some((min_x - pad, min_y - pad, tw, th, alpha))
    }

    fn measure(&mut self, face: FontFace, size: f32, text: &str) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let sk = size_key(size);
        if let Some(hit) = self.runs.get(&(face, sk, text.to_string())) {
            return hit.advance;
        }
        self.layout_for(face, size, text).map(|(_, w, _, _)| w).unwrap_or(0.0)
    }

    fn get_or_raster_run(&mut self, face: FontFace, size: f32, text: &str) -> Option<Rc<CachedRun>> {
        if text.is_empty() {
            return None;
        }
        let sk = size_key(size);
        let key = (face, sk, text.to_string());
        if let Some(hit) = self.runs.get(&key) {
            return Some(Rc::clone(hit));
        }
        let (layout, adv, h, baseline) = self.layout_for(face, size, text)?;
        let pad = (size * 0.25).ceil().clamp(3.0, 16.0) as i32;
        let (dx, dy, tw, th, alpha) = self.rasterize_tight(&layout, adv, h, pad)?;
        let run = Rc::new(CachedRun {
            off_x: dx,
            off_y: dy - baseline.round() as i32,
            w: tw,
            h: th,
            advance: adv,
            alpha,
        });
        if self.runs.len() >= MAX_RUN_CACHE {
            self.runs.clear();
        }
        self.runs.insert(key, Rc::clone(&run));
        Some(run)
    }

    fn get_or_raster_glyph(&mut self, size: f32, ch: char) -> Option<Rc<CachedGlyph>> {
        let sk = size_key(size);
        if let Some(hit) = self.glyphs.get(&(sk, ch)) {
            return Some(Rc::clone(hit));
        }
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let (layout, adv, h, _) = self.layout_for(FontFace::Icons, size, s)?;
        let pad = (size * 0.35).ceil().clamp(4.0, 16.0) as i32;
        let (_, _, tw, th, alpha) = self.rasterize_tight(&layout, adv.max(size), h.max(size), pad)?;
        let g = Rc::new(CachedGlyph { w: tw, h: th, alpha });
        if self.glyphs.len() >= MAX_GLYPH_CACHE {
            self.glyphs.clear();
        }
        self.glyphs.insert((sk, ch), Rc::clone(&g));
        Some(g)
    }
}

pub fn has_icons_font() -> bool {
    with_engine(|e| e.family_icons.is_some()).unwrap_or(false)
}

pub fn text_width(face: FontFace, size: f32, text: &str) -> f32 {
    with_engine(|e| e.measure(face, size, text)).unwrap_or(0.0)
}

#[inline]
fn blend_alpha_mask<T: DrawTarget + ?Sized>(
    pm: &mut T,
    dst_x: i32,
    dst_y: i32,
    w: i32,
    h: i32,
    alpha: &[u8],
    color: Rgba,
) {
    if w <= 0 || h <= 0 || color[3] == 0 {
        return;
    }
    let mut pm = pm.as_pixmap_mut();
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + w).min(pw);
    let y1 = (dst_y + h).min(ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let ca = color[3] as f32 / 255.0;
    let cr = color[0] as f32;
    let cg = color[1] as f32;
    let cb = color[2] as f32;
    for py in y0..y1 {
        let sy = (py - dst_y) * w;
        let dst_row = py * pw;
        for px in x0..x1 {
            let cov = alpha[(sy + (px - dst_x)) as usize];
            if cov == 0 {
                continue;
            }
            let a = ca * (cov as f32 / 255.0);
            let inv = 1.0 - a;
            let idx = ((dst_row + px) * 4) as usize;
            data[idx] = (cr * a + data[idx] as f32 * inv + 0.5).min(255.0) as u8;
            data[idx + 1] = (cg * a + data[idx + 1] as f32 * inv + 0.5).min(255.0) as u8;
            data[idx + 2] = (cb * a + data[idx + 2] as f32 * inv + 0.5).min(255.0) as u8;
            data[idx + 3] = (255.0 * a + data[idx + 3] as f32 * inv + 0.5).min(255.0) as u8;
        }
    }
}

/// Have these letters and icons drawn ahead, each on its own.
pub fn prepare(face: FontFace, size: f32, chars: &str) {
    with_engine(|e| {
        for c in chars.chars() {
            if face == FontFace::Icons {
                e.get_or_raster_glyph(size, c);
            } else {
                e.get_or_raster_run(face, size, c.encode_utf8(&mut [0; 4]));
            }
        }
    });
}

pub fn draw_text<T: DrawTarget + ?Sized>(
    pm: &mut T,
    face: FontFace,
    size: f32,
    x: f32,
    baseline: f32,
    text: &str,
    color: Rgba,
) -> f32 {
    let Some(run) = with_engine(|e| e.get_or_raster_run(face, size, text)).flatten() else {
        return x;
    };
    let dx = x.round() as i32 + run.off_x;
    let dy = baseline.round() as i32 + run.off_y;
    blend_alpha_mask(pm, dx, dy, run.w, run.h, &run.alpha, color);
    x + run.advance
}

pub fn draw_glyph_centered<T: DrawTarget + ?Sized>(
    pm: &mut T,
    size: f32,
    ch: char,
    cx: f32,
    cy: f32,
    color: Rgba,
) {
    let Some(g) = with_engine(|e| e.get_or_raster_glyph(size, ch)).flatten() else {
        return;
    };
    let dx = (cx - g.w as f32 / 2.0).round() as i32;
    let dy = (cy - g.h as f32 / 2.0).round() as i32;
    blend_alpha_mask(pm, dx, dy, g.w, g.h, &g.alpha, color);
}

/// Release temporary DirectWrite scratch DIB (called when transient windows close).
/// Release the DirectWrite / Direct2D objects before the process exits. Left to the
/// thread-local destructor they are released inside `ExitProcess`, after Direct3D has already
/// been torn down, and that crashed Glasspier on every quit (0xC000000D in ntdll).
pub fn shutdown() {
    ENGINE.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut() {
            g.take();
        }
    });
}

pub fn release_scratch() {
    ENGINE.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut() {
            if let Some(e) = g.as_mut() {
                e.scratch = None;
            }
        }
    });
}
