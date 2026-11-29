//! Turning shell items / HICONs into tiny-skia pixmaps.

use tiny_skia::{IntSize, Pixmap};
use windows::core::HSTRING;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Render the icon of any shell path (exe, lnk, `shell:AppsFolder\<AUMID>`) at `size` px.
pub fn shell_image(path: &str, size: i32) -> Option<Pixmap> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let hbm = f
            .GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
            .ok()?;
        let r = read_bitmap(hbm).and_then(|(buf, w, h)| to_pixmap(buf, w, h));
        let _ = DeleteObject(hbm.into());
        r
    }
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
    unsafe {
        let mut res: usize = 0;
        let _ = SendMessageTimeoutW(h, WM_GETICON, WPARAM(ICON_BIG as usize), LPARAM(0), SMTO_ABORTIFHUNG, 100, Some(&mut res));
        if res == 0 {
            res = GetClassLongPtrW(h, GCLP_HICON);
        }
        if res == 0 {
            return None;
        }
        hicon_to_pixmap(HICON(res as *mut _))
    }
}
