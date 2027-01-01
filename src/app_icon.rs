//! Glasspier's own application icon (tiny-skia vector render + Win32 HICON)
//! and Start Menu shortcut management.

use std::path::PathBuf;

use tiny_skia::Pixmap;
use windows::core::{Interface, HSTRING};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;


/// Render the Glasspier application icon into a premultiplied RGBA pixmap.
pub fn render_pixmap(size: u32) -> Pixmap {
    crate::icon_art::render(size.max(1))
}

fn zero_mask_bytes(size: u32) -> Vec<u8> {
    let stride = ((size + 15) / 16) * 2;
    vec![0u8; (stride * size) as usize]
}

/// Create a Win32 HICON from Glasspier's vector icon. Caller owns and should DestroyIcon when done.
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

/// Path to Glasspier's Start Menu shortcut (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Glasspier.lnk`).
pub fn start_menu_shortcut_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Glasspier.lnk")
}

pub fn start_menu_shortcut_exists() -> bool {
    start_menu_shortcut_path().exists()
}

/// Create or remove Glasspier's Start Menu shortcut so it can be launched from Windows Search / Start.
pub fn set_start_menu_shortcut(enable: bool) -> bool {
    let path = start_menu_shortcut_path();
    set_shortcut(&path, enable)
}

/// WinDock's shortcut becomes ours.
pub fn take_over_from_windock() {
    let new = start_menu_shortcut_path();
    crate::moved::shortcut(&new.with_file_name("WinDock.lnk"), &new, |p| set_shortcut(p, true));
}

fn set_shortcut(path: &std::path::Path, enable: bool) -> bool {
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
            link.SetDescription(&HSTRING::from("Glasspier — Dock & Menu Bar"))?;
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

    /// What Explorer (Properties > Details), the Task Manager and the installer's users read in the program.
    #[test]
    fn the_program_says_its_name_and_its_version() {
        use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
        let exe = std::env::current_exe().unwrap();
        assert_eq!(crate::apps::file_description(&exe.to_string_lossy()).as_deref(), Some("Glasspier"));
        unsafe {
            let path = HSTRING::from(exe.as_path());
            let mut data = vec![0u32; (GetFileVersionInfoSizeW(&path, None) as usize).div_ceil(4)];
            GetFileVersionInfoW(&path, None, data.len() as u32 * 4, data.as_mut_ptr() as *mut _).unwrap();
            let read = |what: &str| {
                let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
                assert!(VerQueryValueW(data.as_ptr() as *const _, &HSTRING::from(what), &mut p, &mut len).as_bool(), "no {what}");
                (p, len as usize)
            };
            let text = |name: &str| {
                let (p, len) = read(&format!("\\StringFileInfo\\040904b0\\{name}"));
                crate::util::from_wide(std::slice::from_raw_parts(p as *const u16, len))
            };
            assert_eq!(text("ProductName"), "Glasspier");
            assert_eq!(text("OriginalFilename"), "glasspier.exe");
            assert_eq!(text("FileVersion"), env!("CARGO_PKG_VERSION"));
            assert_eq!(text("ProductVersion"), env!("CARGO_PKG_VERSION"));
            assert!(text("LegalCopyright").contains("Glasspier contributors"));
            let v = *(read("\\").0 as *const VS_FIXEDFILEINFO);
            let numbers = [v.dwFileVersionMS >> 16, v.dwFileVersionMS & 0xffff, v.dwFileVersionLS >> 16].map(|n| n.to_string()).join(".");
            assert_eq!(numbers, env!("CARGO_PKG_VERSION"));
            assert_eq!((v.dwProductVersionMS, v.dwProductVersionLS), (v.dwFileVersionMS, v.dwFileVersionLS));
        }
    }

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
    fn start_menu_path_points_to_glasspier_lnk() {
        let p = start_menu_shortcut_path();
        assert_eq!(p.file_name().and_then(|s| s.to_str()), Some("Glasspier.lnk"));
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
