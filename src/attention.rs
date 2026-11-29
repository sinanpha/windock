//! "New message" signals from apps, per window:
//! * overlay icons (`ITaskbarList3::SetOverlayIcon`): the unread-count badge Zalo, Telegram,
//!   Teams… put on their taskbar button. Windows delivers them to the window named by the
//!   `TaskbandHWND` property of the first `Shell_TrayWnd` — ours (see tray.rs).
//! * flashing (`FlashWindowEx`): reported through the shell hook as HSHELL_FLASH.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use tiny_skia::Pixmap;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::IsWindow;

thread_local! {
    static OVERLAYS: RefCell<HashMap<isize, Rc<Pixmap>>> = RefCell::new(HashMap::new());
    static FLASHING: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
}

fn key(h: HWND) -> isize {
    h.0 as isize
}

pub fn set_overlay(h: HWND, icon: Option<Pixmap>) {
    OVERLAYS.with(|o| {
        let mut o = o.borrow_mut();
        match icon {
            Some(p) => {
                o.insert(key(h), Rc::new(p));
            }
            None => {
                o.remove(&key(h));
            }
        }
    });
}

/// The badge to show for an app: the overlay of the first of its windows that has one.
pub fn overlay_for(windows: &[HWND]) -> Option<Rc<Pixmap>> {
    OVERLAYS.with(|o| {
        let o = o.borrow();
        windows.iter().find_map(|h| o.get(&key(*h)).cloned())
    })
}

/// Returns true when the window was not flashing before.
pub fn flash(h: HWND) -> bool {
    FLASHING.with(|f| f.borrow_mut().insert(key(h)))
}

/// Returns true when the window was flashing.
pub fn clear_flash(h: HWND) -> bool {
    FLASHING.with(|f| f.borrow_mut().remove(&key(h)))
}

pub fn is_flashing(windows: &[HWND]) -> bool {
    FLASHING.with(|f| {
        let f = f.borrow();
        windows.iter().any(|h| f.contains(&key(*h)))
    })
}

/// Forget windows that no longer exist.
pub fn prune() {
    let alive = |k: &isize| unsafe { IsWindow(Some(HWND(*k as *mut _))).as_bool() };
    OVERLAYS.with(|o| o.borrow_mut().retain(|k, _| alive(k)));
    FLASHING.with(|f| f.borrow_mut().retain(|k| alive(k)));
    prune_progress();
}

// ---------------------------------------------------------------- progress (ITaskbarList3)

/// TBPF_* states as sent to the taskband.
pub const TBPF_NOPROGRESS: u32 = 0;
pub const TBPF_INDETERMINATE: u32 = 1;
pub const TBPF_NORMAL: u32 = 2;
pub const TBPF_ERROR: u32 = 4;
pub const TBPF_PAUSED: u32 = 8;
/// Progress values arrive scaled to 0..=65534.
const PROGRESS_MAX: f32 = 65534.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub state: u32,
    /// 0.0 ..= 1.0
    pub value: f32,
}

thread_local! {
    static PROGRESS: RefCell<HashMap<isize, Progress>> = RefCell::new(HashMap::new());
}

pub fn set_progress_state(h: HWND, state: u32) {
    PROGRESS.with(|p| {
        let mut p = p.borrow_mut();
        if state == TBPF_NOPROGRESS {
            p.remove(&key(h));
        } else {
            p.entry(key(h)).or_insert(Progress { state, value: 0.0 }).state = state;
        }
    });
}

pub fn set_progress_value(h: HWND, raw: u32) {
    PROGRESS.with(|p| {
        let mut p = p.borrow_mut();
        let e = p.entry(key(h)).or_insert(Progress { state: TBPF_NORMAL, value: 0.0 });
        e.value = (raw as f32 / PROGRESS_MAX).clamp(0.0, 1.0);
        // like the taskbar: a value turns "no progress" / "indeterminate" into a normal bar
        if e.state == TBPF_NOPROGRESS || e.state == TBPF_INDETERMINATE {
            e.state = TBPF_NORMAL;
        }
    });
}

/// Progress of an app: that of the first of its windows that reports one.
pub fn progress_for(windows: &[HWND]) -> Option<Progress> {
    PROGRESS.with(|p| {
        let p = p.borrow();
        windows.iter().find_map(|h| p.get(&key(*h)).copied())
    })
}

pub fn prune_progress() {
    let alive = |k: &isize| unsafe { IsWindow(Some(HWND(*k as *mut _))).as_bool() };
    PROGRESS.with(|p| p.borrow_mut().retain(|k, _| alive(k)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(n: isize) -> HWND {
        HWND(n as *mut _)
    }

    #[test]
    fn progress_scale_and_states() {
        set_progress_state(h(1), TBPF_NORMAL);
        set_progress_value(h(1), 0x4ccc); // 30 of 100
        let p = progress_for(&[h(9), h(1)]).unwrap();
        assert_eq!(p.state, TBPF_NORMAL);
        assert!((p.value - 0.3).abs() < 0.001);
        set_progress_value(h(1), 0xfffe);
        assert_eq!(progress_for(&[h(1)]).unwrap().value, 1.0);
        set_progress_state(h(1), TBPF_PAUSED);
        assert_eq!(progress_for(&[h(1)]).unwrap().state, TBPF_PAUSED);
        set_progress_state(h(1), TBPF_NOPROGRESS);
        assert_eq!(progress_for(&[h(1)]), None);
    }

    #[test]
    fn value_turns_indeterminate_into_normal() {
        set_progress_state(h(2), TBPF_INDETERMINATE);
        set_progress_value(h(2), 100);
        assert_eq!(progress_for(&[h(2)]).unwrap().state, TBPF_NORMAL);
    }
}
