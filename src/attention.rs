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

/// Returns true when the overlay actually changed (added, replaced, or removed).
pub fn set_overlay(h: HWND, icon: Option<Pixmap>) -> bool {
    OVERLAYS.with(|o| {
        let mut o = o.borrow_mut();
        match icon {
            Some(p) => {
                // Apps such as Teams re-set the same badge often: no redraw for an identical one.
                let same = o.get(&key(h)).is_some_and(|old| old.data() == p.data() && old.width() == p.width());
                o.insert(key(h), Rc::new(p));
                !same
            }
            None => o.remove(&key(h)).is_some(),
        }
    })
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

/// Minimum progress delta (1%) that warrants a Dock repaint during high-frequency copy/download bursts.
const PROGRESS_REDRAW_EPS: f32 = 0.01;

pub fn set_progress_state(h: HWND, state: u32) -> bool {
    PROGRESS.with(|p| {
        let mut p = p.borrow_mut();
        if state == TBPF_NOPROGRESS {
            p.remove(&key(h)).is_some()
        } else if let Some(e) = p.get_mut(&key(h)) {
            if e.state == state {
                false
            } else {
                e.state = state;
                true
            }
        } else {
            p.insert(key(h), Progress { state, value: 0.0 });
            true
        }
    })
}

pub fn set_progress_value(h: HWND, raw: u32) -> bool {
    let val = (raw as f32 / PROGRESS_MAX).clamp(0.0, 1.0);
    PROGRESS.with(|p| {
        let mut p = p.borrow_mut();
        match p.get_mut(&key(h)) {
            Some(e) => {
                let mut changed = false;
                // like the taskbar: a value turns "no progress" / "indeterminate" into a normal bar
                if e.state == TBPF_NOPROGRESS || e.state == TBPF_INDETERMINATE {
                    e.state = TBPF_NORMAL;
                    changed = true;
                }
                let boundary = (val == 0.0 || val == 1.0) && (val - e.value).abs() > f32::EPSILON;
                if boundary || (val - e.value).abs() >= PROGRESS_REDRAW_EPS {
                    e.value = val;
                    changed = true;
                }
                changed
            }
            None => {
                p.insert(key(h), Progress { state: TBPF_NORMAL, value: val });
                true
            }
        }
    })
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

    #[test]
    fn progress_quantizes_tiny_deltas_and_deduplicates_state() {
        assert!(set_progress_state(h(3), TBPF_NORMAL));
        assert!(!set_progress_state(h(3), TBPF_NORMAL));
        assert!(set_progress_value(h(3), 10_000)); // ~15.26%
        // Tiny sub-1% step should not trigger a full dock redraw
        assert!(!set_progress_value(h(3), 10_100));
        // >=1% step should trigger redraw
        assert!(set_progress_value(h(3), 11_000));
        // Boundary 100% always triggers redraw
        assert!(set_progress_value(h(3), 65_534));
        assert!(!set_progress_value(h(3), 65_534));
        assert!(set_progress_state(h(3), TBPF_NOPROGRESS));
        assert!(!set_progress_state(h(3), TBPF_NOPROGRESS));
    }
}
