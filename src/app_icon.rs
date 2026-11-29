//! WinDock's own application icon (tiny-skia vector render + Win32 HICON)
//! and Start Menu shortcut management.

use std::path::PathBuf;

use tiny_skia::{Color, Pixmap};
use windows::core::{Interface, HSTRING};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx;

/// Render the WinDock application icon into a premultiplied RGBA pixmap.
pub fn render_pixmap(size: u32) -> Pixmap {
    let sz = size.max(1);
    let mut pm = Pixmap::new(sz, sz).expect("valid pixmap size");
    pm.fill(Color::TRANSPARENT);
    let s = sz as f32;

    // Rounded-square dark slate/indigo base
    let pad = (s * 0.05).max(0.5);
    let body = s - 2.0 * pad;
    let rad = body * 0.24;
    if let Some(p) = gfx::rounded_rect(pad, pad, body, body, rad) {
        gfx::fill_path(&mut pm, &p, [26, 31, 48, 255]);
        gfx::stroke_path(&mut pm, &p, [120, 185, 255, 72], (s * 0.03).max(1.0));
    }

    // Subtle top highlight / menu bar accent
    let mb_x = pad + body * 0.14;
    let mb_y = pad + body * 0.15;
    let mb_w = body * 0.72;
    let mb_h = (body * 0.09).max(1.5);
    gfx::fill_rrect(&mut pm, mb_x, mb_y, mb_w, mb_h, mb_h / 2.0, [255, 255, 255, 165]);

    // Soft glass desktop window hint in center
    let wx = pad + body * 0.18;
    let wy = pad + body * 0.31;
    let ww = body * 0.64;
    let wh = body * 0.24;
    gfx::fill_rrect(&mut pm, wx, wy, ww, wh, (body * 0.06).max(1.0), [76, 194, 255, 38]);

    // Bottom frosted dock pill
    let dx = pad + body * 0.10;
    let dw = body * 0.80;
    let dh = (body * 0.29).max(4.0);
    let dy = pad + body - dh - body * 0.11;
    if let Some(p) = gfx::rounded_rect(dx, dy, dw, dh, dh * 0.38) {
        gfx::fill_path(&mut pm, &p, [255, 255, 255, 42]);
        gfx::stroke_path(&mut pm, &p, [255, 255, 255, 85], (s * 0.022).max(0.75));
    }

    // Three colorful app tiles sitting inside the dock pill
    let tile_colors = [[76, 194, 255, 255], [48, 209, 88, 255], [255, 159, 10, 255]];
    let tw = (dw * 0.22).max(2.0);
    let th = (dh * 0.64).max(2.0);
    let gap = dw * 0.075;
    let total_w = 3.0 * tw + 2.0 * gap;
    let start_x = dx + (dw - total_w) / 2.0;
    let ty = dy + (dh - th) / 2.0;
    for (i, col) in tile_colors.into_iter().enumerate() {
        let tx = start_x + i as f32 * (tw + gap);
        gfx::fill_rrect(&mut pm, tx, ty, tw, th, (tw * 0.28).max(0.8), col);
    }

    pm
}

fn zero_mask_bytes(size: u32) -> Vec<u8> {
    let stride = ((size + 15) / 16) * 2;
    vec![0u8; (stride * size) as usize]
}

/// Create a Win32 HICON from WinDock's vector icon. Caller owns and should DestroyIcon when done.
pub fn create_hicon(size: u32) -> Option<HICON> {
    let sz = size.clamp(16, 256) as i32;
    let pm = render_pixmap(sz as u32);
    unsafe {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sz,
            biHeight: -sz,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let screen = GetDC(None);
        let hbm_color = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        ReleaseDC(None, screen);
        if bits.is_null() {
            let _ = DeleteObject(hbm_color.into());
            return None;
        }
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (sz * sz * 4) as usize);
        for (d, s) in dst.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
            let a = s[3] as u32;
            if a == 0 {
                d.copy_from_slice(&[0, 0, 0, 0]);
            } else if a == 255 {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            } else {
                // Un-premultiply RGBA -> straight BGRA for Win32 32-bit icons
                d[0] = ((s[2] as u32 * 255) / a).min(255) as u8;
                d[1] = ((s[1] as u32 * 255) / a).min(255) as u8;
                d[2] = ((s[0] as u32 * 255) / a).min(255) as u8;
                d[3] = a as u8;
            }
        }
        let mask = zero_mask_bytes(sz as u32);
        let hbm_mask = CreateBitmap(sz, sz, 1, 1, Some(mask.as_ptr() as *const _));
        if hbm_mask.is_invalid() {
            let _ = DeleteObject(hbm_color.into());
            return None;
        }
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(hbm_color.into());
        let _ = DeleteObject(hbm_mask.into());
        icon
    }
}

/// Path to WinDock's Start Menu shortcut (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\WinDock.lnk`).
pub fn start_menu_shortcut_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\WinDock.lnk")
}

pub fn start_menu_shortcut_exists() -> bool {
    start_menu_shortcut_path().exists()
}

/// Create or remove WinDock's Start Menu shortcut so it can be launched from Windows Search / Start.
pub fn set_start_menu_shortcut(enable: bool) -> bool {
    let path = start_menu_shortcut_path();
    if !enable {
        if !path.exists() {
            return true;
        }
        return std::fs::remove_file(&path).is_ok();
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe_str = exe.to_string_lossy().into_owned();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    unsafe {
        let create = || -> windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(&exe_str))?;
            link.SetArguments(&HSTRING::from("--settings"))?;
            link.SetDescription(&HSTRING::from("WinDock — Dock & Menu Bar"))?;
            let _ = link.SetIconLocation(&HSTRING::from(&exe_str), 0);
            let pf: IPersistFile = link.cast()?;
            pf.Save(&HSTRING::from(path.as_os_str()), true)?;
            Ok(())
        };
        create().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_non_empty_icon_at_standard_sizes() {
        for sz in [16u32, 32, 64] {
            let pm = render_pixmap(sz);
            assert_eq!(pm.width(), sz);
            assert_eq!(pm.height(), sz);
            let opaque = pm.data().chunks_exact(4).filter(|p| p[3] > 200).count();
            assert!(opaque > (sz * sz / 3) as usize, "size {sz} had too few opaque pixels: {opaque}");
        }
    }

    #[test]
    fn start_menu_path_points_to_windock_lnk() {
        let p = start_menu_shortcut_path();
        assert_eq!(p.file_name().and_then(|s| s.to_str()), Some("WinDock.lnk"));
        assert!(p.to_string_lossy().to_lowercase().contains("start menu\\programs"));
    }

    #[test]
    fn monochrome_mask_is_word_aligned_and_zeroed() {
        let m16 = zero_mask_bytes(16);
        assert_eq!(m16.len(), 2 * 16);
        assert!(m16.iter().all(|&b| b == 0));
        let m24 = zero_mask_bytes(24);
        assert_eq!(m24.len(), 4 * 24);
        assert!(m24.iter().all(|&b| b == 0));
    }
}
