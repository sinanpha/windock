//! Remembers each Dock app's last maximized state (`IsZoomed` / `WPF_RESTORETOMAXIMIZED`).
//!
//! Some multi-process/multi-profile apps (notably Chromium when another profile window is
//! minimized) ignore their own saved `maximized = true` preference on relaunch and open in
//! a tiled normal window. Recording per-entry maximized state on steady refreshes lets
//! WinDock restore maximized windows reliably while respecting when a user intentionally
//! un-maximizes a window.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    maximized: HashMap<String, bool>,
}

struct Store {
    maximized: HashMap<String, bool>,
    /// Suppress recording for an entry briefly after launching so a window that starts
    /// non-maximized doesn't overwrite `true` before we restore it.
    launch_grace: HashMap<String, Instant>,
    path: Option<PathBuf>,
}

impl Store {
    #[cfg(test)]
    fn in_memory() -> Self {
        Self {
            maximized: HashMap::new(),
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
            maximized: persisted.maximized,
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
        if self.launch_grace.get(key).is_some_and(|&exp| exp > now) {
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
        };
        if let Ok(text) = toml::to_string_pretty(&data) {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, text);
        }
    }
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
        s.begin_launch(key, Instant::now(), Duration::from_millis(3000));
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
}
