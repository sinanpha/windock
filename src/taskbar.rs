//! Hiding / restoring the native Windows taskbar.
//!
//! The taskbar is switched to auto-hide (so it stops reserving screen space) and its
//! windows are hidden. The original auto-hide state is written to disk first, so that
//! even after a crash `windock --restore-taskbar` can put everything back.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ORIGINAL: AtomicIsize = AtomicIsize::new(-1);

fn state_file() -> std::path::PathBuf {
    crate::config::dir().join("taskbar_state.txt")
}

/// All of Explorer's taskbar windows (main + secondary monitors).
fn taskbars() -> Vec<HWND> {
    let own = std::process::id();
    let mut v = vec![];
    for cls in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut after: Option<HWND> = None;
        unsafe {
            while let Ok(h) = FindWindowExW(None, after, cls, None) {
                if h.is_invalid() {
                    break;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid != own {
                    v.push(h);
                }
                after = Some(h);
            }
        }
    }
    v
}

fn get_state() -> isize {
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, ..Default::default() };
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) as isize }
}

fn set_state(state: isize) {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: taskbars().first().copied().unwrap_or_default(),
        lParam: LPARAM(state),
        ..Default::default()
    };
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut abd);
    }
}

pub fn hide() {
    // If a previous run crashed, the file still holds the user's real setting.
    let original = std::fs::read_to_string(state_file())
        .ok()
        .and_then(|s| s.trim().parse::<isize>().ok())
        .unwrap_or_else(get_state);
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(state_file(), original.to_string());
    ORIGINAL.store(original, Ordering::Relaxed);
    if original & ABS_AUTOHIDE as isize == 0 {
        set_state(original | ABS_AUTOHIDE as isize);
    }
    ACTIVE.store(true, Ordering::Relaxed);
    enforce();
}

/// Called periodically: Explorer sometimes re-shows the taskbar.
pub fn enforce() {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    for h in taskbars() {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}

pub fn restore() {
    if !ACTIVE.swap(false, Ordering::Relaxed) {
        return;
    }
    let original = ORIGINAL.load(Ordering::Relaxed);
    show_all(original.max(0));
}

fn show_all(state: isize) {
    for h in taskbars() {
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNA);
        }
    }
    set_state(state);
    let _ = std::fs::remove_file(state_file());
}

/// `windock --restore-taskbar`: recovery after a crash.
pub fn force_restore() {
    let original = std::fs::read_to_string(state_file())
        .ok()
        .and_then(|s| s.trim().parse::<isize>().ok())
        .unwrap_or(ABS_ALWAYSONTOP as isize);
    show_all(original);
}
