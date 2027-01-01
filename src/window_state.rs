//! Remembers each Dock app's last maximized state (`IsZoomed` / `WPF_RESTORETOMAXIMIZED`).
//!
//! Some multi-process/multi-profile apps (notably Chromium when another profile window is
//! minimized) ignore their own saved `maximized = true` preference on relaunch and open in
//! a tiled normal window. Recording per-entry maximized state on steady refreshes lets
//! Glasspier restore maximized windows reliably while respecting when a user intentionally
//! un-maximizes a window.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    maximized: HashMap<String, bool>,
    #[serde(default)]
    settings_bounds: Option<[i32; 4]>,
}

struct Store {
    maximized: HashMap<String, bool>,
    settings_bounds: Option<[i32; 4]>,
    /// Suppress recording for an entry briefly after launching so a window that starts
    /// non-maximized doesn't overwrite `true` before we restore it.
    launch_grace: HashMap<String, Instant>,
    path: Option<PathBuf>,
}

/// Without apps known by their command line: every other document or port would add a line, and
/// Glasspier never starts them by that key.
fn without_command_keys(mut maximized: HashMap<String, bool>) -> HashMap<String, bool> {
    maximized.retain(|k, _| !crate::apps::is_command_key(k));
    maximized
}

impl Store {
    #[cfg(test)]
    fn in_memory() -> Self {
        Self {
            maximized: HashMap::new(),
            settings_bounds: None,
            launch_grace: HashMap::new(),
            path: None,
        }
    }

    fn load_disk() -> Self {
        let path = crate::config::dir().join("window_state.toml");
        let persisted = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| toml::from_str::<Persisted>(&s).ok())
            .unwrap_or_default();
        Self {
            maximized: without_command_keys(persisted.maximized),
            settings_bounds: persisted.settings_bounds,
            launch_grace: HashMap::new(),
            path: Some(path),
        }
    }

    fn was_maximized(&self, key: &str) -> bool {
        self.maximized.get(key).copied().unwrap_or(false)
    }

    fn begin_launch(&mut self, key: &str, now: Instant, grace: Duration) {
        self.launch_grace.retain(|_, &mut exp| exp > now);
        self.launch_grace.insert(key.to_string(), now + grace);
    }

    fn end_launch(&mut self, key: &str) {
        self.launch_grace.remove(key);
    }

    /// Update the remembered maximized state for `key`. Returns `true` if persisted state changed.
    fn observe(&mut self, key: &str, is_maximized: bool, now: Instant) -> bool {
        if crate::apps::is_command_key(key) || self.launch_grace.get(key).is_some_and(|&exp| exp > now) {
            return false;
        }
        if self.maximized.get(key).copied() == Some(is_maximized) {
            return false;
        }
        self.maximized.insert(key.to_string(), is_maximized);
        true
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let data = Persisted {
            maximized: self.maximized.clone(),
            settings_bounds: self.settings_bounds,
        };
        if let Ok(text) = toml::to_string_pretty(&data) {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            crate::util::atomic_write(path, &text);
        }
    }
}

pub fn settings_bounds() -> Option<[i32; 4]> {
    store().lock().ok().and_then(|s| s.settings_bounds)
}

pub fn save_settings_bounds(bounds: [i32; 4]) {
    if let Ok(mut s) = store().lock() {
        if s.settings_bounds != Some(bounds) {
            s.settings_bounds = Some(bounds);
            s.save();
        }
    }
}

/// Restore saved Settings `[x, y, w, h]` if its center lies inside any connected monitor,
/// clamping size cleanly and falling back to centered defaults on `work` if off-screen.
pub fn clamp_window_bounds(
    saved: Option<[i32; 4]>,
    monitors: &[RECT],
    work: RECT,
    default_w: i32,
    default_h: i32,
    min_w: i32,
    min_h: i32,
) -> (i32, i32, i32, i32) {
    let fallback = (
        work.left + (work.right - work.left - default_w) / 2,
        work.top + (work.bottom - work.top - default_h) / 2,
        default_w,
        default_h,
    );
    let Some([sx, sy, sw, sh]) = saved else {
        return fallback;
    };
    if sw < min_w || sh < min_h {
        return fallback;
    }
    let cx = sx + sw / 2;
    let cy = sy + sh / 2;
    let Some(&mon) = monitors.iter().find(|m| cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom) else {
        return fallback;
    };
    let mw = (mon.right - mon.left).max(min_w);
    let mh = (mon.bottom - mon.top).max(min_h);
    let w = sw.clamp(min_w, mw);
    let h = sh.clamp(min_h, mh);
    let x = sx.clamp(mon.left, (mon.right - w).max(mon.left));
    let y = sy.clamp(mon.top, (mon.bottom - h).max(mon.top));
    (x, y, w, h)
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn store() -> &'static Mutex<Store> {
    STORE.get_or_init(|| Mutex::new(Store::load_disk()))
}

/// True if the window has a maximize button (`WS_MAXIMIZEBOX`) and is therefore safe to maximize.
pub fn has_maximize_box(h: HWND) -> bool {
    unsafe { (GetWindowLongW(h, GWL_STYLE) as u32 & WS_MAXIMIZEBOX.0) != 0 }
}

/// True if the window is currently maximized, or minimized from a maximized state
/// (`WPF_RESTORETOMAXIMIZED`).
pub fn is_window_maximized(h: HWND) -> bool {
    unsafe {
        if IsZoomed(h).as_bool() {
            return true;
        }
        if IsIconic(h).as_bool() {
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(h, &mut wp).is_ok() {
                return (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0;
            }
        }
        false
    }
}

pub fn was_maximized(key: &str) -> bool {
    store().lock().map(|s| s.was_maximized(key)).unwrap_or(false)
}

pub fn begin_launch(key: &str) {
    if let Ok(mut s) = store().lock() {
        s.begin_launch(key, Instant::now(), Duration::from_millis(6000));
    }
}

pub fn end_launch(key: &str) {
    if let Ok(mut s) = store().lock() {
        s.end_launch(key);
    }
}

/// Record the observed maximized state for all open resizable windows of Dock entries.
pub fn observe_entry(key: &str, windows: &[HWND]) {
    let Some(&h) = windows.iter().find(|&&w| has_maximize_box(w)) else {
        return;
    };
    let is_max = is_window_maximized(h);
    if let Ok(mut s) = store().lock() {
        if s.observe(key, is_max, Instant::now()) {
            s.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_maximized_and_respects_user_unmaximize() {
        let mut s = Store::in_memory();
        let t0 = Instant::now();
        assert!(!s.was_maximized("pin:xiom"));
        assert!(s.observe("pin:xiom", true, t0));
        assert!(s.was_maximized("pin:xiom"));
        // Redundant identical observation is a no-op (no unnecessary disk writes)
        assert!(!s.observe("pin:xiom", true, t0 + Duration::from_secs(1)));
        // User un-maximizes window -> remembered as false
        assert!(s.observe("pin:xiom", false, t0 + Duration::from_secs(2)));
        assert!(!s.was_maximized("pin:xiom"));
    }

    #[test]
    fn apps_known_by_their_command_line_leave_no_line_in_the_file() {
        // every other document or port would add one, and Glasspier never starts them by it
        let run = r"c:\python\pythonw.exe|0516404936cbfac4";
        let mut s = Store::in_memory();
        assert!(!s.observe(run, true, Instant::now()));
        assert!(s.maximized.is_empty());
        // and those of earlier versions go
        let old = HashMap::from([(run.to_string(), false), ("slack.exe".to_string(), true)]);
        assert_eq!(without_command_keys(old), HashMap::from([("slack.exe".to_string(), true)]));
    }

    #[test]
    fn launch_grace_prevents_unmaximized_startup_frame_from_clobbering_saved_state() {
        let mut s = Store::in_memory();
        let t0 = Instant::now();
        s.observe("pin:xiom", true, t0);
        s.begin_launch("pin:xiom", t0 + Duration::from_secs(1), Duration::from_secs(3));
        // Window briefly appears non-maximized during startup -> must NOT overwrite true!
        assert!(!s.observe("pin:xiom", false, t0 + Duration::from_secs(2)));
        assert!(s.was_maximized("pin:xiom"));
        // Once launch finishes or grace expires, user un-maximizing IS recorded
        s.end_launch("pin:xiom");
        assert!(s.observe("pin:xiom", false, t0 + Duration::from_secs(2)));
        assert!(!s.was_maximized("pin:xiom"));
    }

    #[test]
    fn clamp_window_bounds_restores_valid_bounds_and_falls_back_when_offscreen() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let work = RECT { left: 0, top: 28, right: 1920, bottom: 1020 };
        let ok = clamp_window_bounds(Some([120, 80, 1000, 720]), &[mon], work, 960, 680, 640, 480);
        assert_eq!(ok, (120, 80, 1000, 720));

        // Unplugged secondary monitor -> falls back centered on primary work area
        let offscreen = clamp_window_bounds(Some([2500, 100, 960, 680]), &[mon], work, 960, 680, 640, 480);
        assert_eq!(offscreen, (480, 184, 960, 680));

        // Too-small corrupt bounds -> falls back to default
        let tiny = clamp_window_bounds(Some([100, 100, 120, 90]), &[mon], work, 960, 680, 640, 480);
        assert_eq!(tiny, (480, 184, 960, 680));
    }
}
