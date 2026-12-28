//! Turning shell items / HICONs into tiny-skia pixmaps.

use tiny_skia::{IntSize, Pixmap};
use windows::core::HSTRING;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe fn fetch_factory_image(f: &IShellItemImageFactory, size: i32) -> Option<Pixmap> {
    let hbm = f
        .GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
        .ok()?;
    let r = read_bitmap(hbm).and_then(|(buf, w, h)| to_pixmap(buf, w, h));
    let _ = DeleteObject(hbm.into());
    r
}

/// Fetch both resting (`small_px`) and magnified (`large_px`) dock icon pixmaps using a single
/// `IShellItemImageFactory`, avoiding duplicate 256x256 extractions at >=125% DPI and downscaling
/// oversized shell bitmaps once at load time.
pub fn shell_icon_pair(path: &str, small_px: i32, large_px: i32) -> (Option<Pixmap>, Option<Pixmap>) {
    let small_px = small_px.max(1);
    let large_px = large_px.max(small_px);
    if let Some((file, index)) = icon_resource(path).filter(|(f, _)| std::path::Path::new(f).is_file()) {
        return resource_icon_pair(file, index, small_px, large_px);
    }
    unsafe {
        let Ok(f) = SHCreateItemFromParsingName::<_, _, IShellItemImageFactory>(&HSTRING::from(path), None) else {
            return (None, None);
        };
        if (large_px - small_px).abs() <= 1 {
            let pm = fetch_factory_image(&f, small_px).map(|p| crate::gfx::downscale_pixmap(p, small_px as u32));
            return (pm, None);
        }
        // At 100% DPI (small <= 48), fetch small separately so dedicated pixel-hinted <=48px icons are preserved.
        if small_px <= 48 && large_px > 48 {
            let s = fetch_factory_image(&f, small_px).map(|p| crate::gfx::downscale_pixmap(p, small_px as u32));
            let l = fetch_factory_image(&f, large_px).map(|p| crate::gfx::downscale_pixmap(p, large_px as u32));
            return (s, l);
        }
        // At >=125% DPI (or both <=48), Shell returns the same bucket for both sizes: fetch once and derive both.
        let Some(raw) = fetch_factory_image(&f, large_px) else {
            return (None, None);
        };
        let l = crate::gfx::downscale_pixmap(raw, large_px as u32);
        let s = crate::gfx::downscale_pixmap(l.clone(), small_px as u32);
        (Some(s), Some(l))
    }
}

/// An icon given as "file,index" (a negative index is a resource ID).
pub fn icon_resource(s: &str) -> Option<(&str, i32)> {
    let (file, index) = s.rsplit_once(',')?;
    Some((file.trim().trim_matches('"'), index.trim().parse().ok()?))
}

/// An icon out of a file that holds several, at both sizes (`None` for the large one if the same).
fn resource_icon_pair(file: &str, index: i32, small_px: i32, large_px: i32) -> (Option<Pixmap>, Option<Pixmap>) {
    let get = |px: i32| unsafe {
        let mut icon = HICON::default();
        let r = SHDefExtractIconW(&HSTRING::from(file), index, 0, Some(&mut icon), None, px as u32);
        if r != S_OK || icon.is_invalid() {
            return None; // (S_FALSE: no such icon)
        }
        let pm = hicon_to_pixmap(icon).map(|p| crate::gfx::downscale_pixmap(p, px as u32));
        let _ = DestroyIcon(icon);
        pm
    };
    (get(small_px), ((large_px - small_px).abs() > 1).then(|| get(large_px)).flatten())
}

pub fn shell_display_name(path: &str) -> Option<String> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = crate::util::take_pwstr(p);
        (!s.is_empty()).then_some(s)
    }
}

/// Read a bitmap as top-down BGRA.
unsafe fn read_bitmap(hbm: HBITMAP) -> Option<(Vec<u8>, i32, i32)> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbm.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 || w > 1024 || h > 1024 {
        return None;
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
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let hdc = GetDC(None);
    let lines = GetDIBits(hdc, hbm, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
    ReleaseDC(None, hdc);
    (lines > 0).then_some((buf, w, h))
}

/// BGRA (straight or premultiplied) -> RGBA premultiplied pixmap.
fn to_pixmap(mut buf: Vec<u8>, w: i32, h: i32) -> Option<Pixmap> {
    let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
    if !has_alpha {
        for p in buf.chunks_exact_mut(4) {
            p[3] = 255;
        }
    }
    let premul = buf.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
    for p in buf.chunks_exact_mut(4) {
        let (b, g, r, a) = (p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32);
        let (r, g, b) = if premul { (r, g, b) } else { (r * a / 255, g * a / 255, b * a / 255) };
        p[0] = r.min(a) as u8;
        p[1] = g.min(a) as u8;
        p[2] = b.min(a) as u8;
        p[3] = a as u8;
    }
    Pixmap::from_vec(buf, IntSize::from_wh(w as u32, h as u32)?)
}

pub fn hicon_to_pixmap(hicon: HICON) -> Option<Pixmap> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(hicon, &mut ii).ok()?;
        let mut result = None;
        if !ii.hbmColor.is_invalid() {
            if let Some((mut buf, w, h)) = read_bitmap(ii.hbmColor) {
                let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
                if !has_alpha {
                    // Old-style icon: derive alpha from the AND mask.
                    if let Some((mask, mw, mh)) = read_bitmap(ii.hbmMask) {
                        if mw == w && mh >= h {
                            for (i, p) in buf.chunks_exact_mut(4).enumerate() {
                                let transparent = mask[i * 4] != 0;
                                if transparent {
                                    p.copy_from_slice(&[0, 0, 0, 0]);
                                } else {
                                    p[3] = 255;
                                }
                            }
                        }
                    }
                }
                result = to_pixmap(buf, w, h);
            }
        }
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(ii.hbmColor.into());
        }
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(ii.hbmMask.into());
        }
        result
    }
}

/// Icon a window advertises itself (fallback when the shell has nothing better).
pub fn window_icon(h: HWND) -> Option<Pixmap> {
    let icon = window_icon_or_class(h, 40).0;
    if icon == 0 {
        return None;
    }
    hicon_to_pixmap(HICON(icon as *mut _))
}

/// Handle of a window's icon (0: it has none), to tell when it sets another; `None` when its app
/// is too busy to say.
pub fn window_icon_handle(h: HWND) -> Option<isize> {
    let (icon, answered) = window_icon_or_class(h, 15);
    answered.then_some(icon as isize)
}

/// The icon the window gives, else its class's; and whether its app answered.
fn window_icon_or_class(h: HWND, wait_ms: u32) -> (usize, bool) {
    unsafe {
        let mut res: usize = 0;
        let mut answered = !IsHungAppWindow(h).as_bool();
        for kind in [ICON_BIG, ICON_SMALL2] {
            if answered && res == 0 {
                let r = SendMessageTimeoutW(h, WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, wait_ms, Some(&mut res));
                answered = r.0 != 0;
            }
        }
        if res == 0 {
            res = GetClassLongPtrW(h, GCLP_HICON);
        }
        if res == 0 {
            res = GetClassLongPtrW(h, GCLP_HICONSM);
        }
        (res, answered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_can_be_given_as_a_file_and_an_index() {
        assert_eq!(icon_resource(r"C:\a b.dll,-12"), Some((r"C:\a b.dll", -12)));
        assert_eq!(icon_resource(r"C:\a,b.ico,0"), Some((r"C:\a,b.ico", 0)));
        assert_eq!(icon_resource(r"C:\a,b.ico"), None);
        assert_eq!(icon_resource("shell:AppsFolder\\x"), None);
        let exe = format!(r"{}\System32\charmap.exe,0", std::env::var("SystemRoot").unwrap());
        let (small, large) = shell_icon_pair(&exe, 48, 96);
        assert_eq!(small.map(|p| p.width()), Some(48));
        assert_eq!(large.map(|p| p.width()), Some(96));
        assert!(shell_icon_pair(r"C:\no such file.ico,0", 48, 96).0.is_none());
    }
}
