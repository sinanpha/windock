//! Spring-loading, like the Windows taskbar: hold a drag (a file, an image, text…) over the
//! dock icon of a running app for a moment and its window comes to the front, so the drag
//! can be dropped straight into it.
//!
//! Driven by polled cursor and mouse-button state rather than OLE drag events: when Glasspier
//! runs as administrator, Windows (UIPI) never delivers drag events from normal apps such as
//! File Explorer, Chrome or Outlook to it, but the cursor and the button state are still
//! visible to it.

/// How long the drag must rest over one icon.
pub const SPRING_MS: u64 = 450;
/// How long it must rest over one window thumbnail of an app with several windows.
pub const PICK_MS: u64 = 300;

/// Waits for a drag to rest on one target (`T`: an icon index, a window…).
#[derive(Debug)]
pub struct Spring<T = usize> {
    delay: u64,
    target: Option<T>,
    since: u64,
    sprung: bool,
}

/// Milliseconds on a monotonic clock, for `Spring::poll`.
pub fn now_ms() -> u64 {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

impl<T> Default for Spring<T> {
    fn default() -> Self {
        Self::new(SPRING_MS)
    }
}

impl<T> Spring<T> {
    pub fn new(delay: u64) -> Self {
        Self { delay, target: None, since: 0, sprung: false }
    }
}

impl<T: Copy + PartialEq> Spring<T> {
    /// One poll at time `now` (ms). `dragging`: a mouse button is held down for a drag that
    /// did not start on the dock itself. `over`: the target under the cursor.
    /// Returns the target to bring up (once per target per rest).
    pub fn poll(&mut self, now: u64, dragging: bool, over: Option<T>) -> Option<T> {
        let over = if dragging { over } else { None };
        if over != self.target {
            self.target = over;
            self.since = now;
            self.sprung = false;
        }
        match self.target {
            Some(t) if !self.sprung && now.saturating_sub(self.since) >= self.delay => {
                self.sprung = true;
                Some(t)
            }
            _ => None,
        }
    }
}

/// Tells a real drag & drop from a merely held mouse button (selecting text, scrolling, drawing,
/// a right-button hold). During an OLE drag the source captures the mouse with a hidden window
/// (`CLIPBRDWNDCLASS`, see `util::drag_capture`); any other held button is captured by a visible
/// window or by nothing.
/// The drag stays a drag until every button is up: once a window is raised for it, the
/// foreground thread no longer holds the capture.
#[derive(Debug, Default)]
pub struct DragWatch {
    drag: bool,
}

impl DragWatch {
    pub fn update(&mut self, button_down: bool, hidden_capture: bool) -> bool {
        if !button_down {
            self.drag = false;
        } else if hidden_capture {
            self.drag = true;
        }
        self.drag
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raises_once_after_resting_on_an_icon() {
        let mut s = Spring::default();
        assert_eq!(s.poll(0, true, Some(3)), None);
        assert_eq!(s.poll(SPRING_MS - 1, true, Some(3)), None);
        assert_eq!(s.poll(SPRING_MS, true, Some(3)), Some(3));
        assert_eq!(s.poll(SPRING_MS + 500, true, Some(3)), None, "only once");
    }

    #[test]
    fn a_drag_does_not_wait_long() {
        // (each wait is up to a poll of 100 + 50 ms longer)
        assert!(SPRING_MS <= 450, "until the app's window, or its windows' previews, come up");
        assert!(SPRING_MS + PICK_MS <= 750, "until the window picked among several comes up");
        // but passing over the icons on the way to another raises nothing
        assert!(SPRING_MS >= 400 && PICK_MS >= 250);
    }

    #[test]
    fn moving_to_another_icon_restarts_the_wait() {
        let mut s = Spring::default();
        s.poll(0, true, Some(1));
        assert_eq!(s.poll(800, true, Some(2)), None);
        assert_eq!(s.poll(1000, true, Some(2)), None);
        assert_eq!(s.poll(800 + SPRING_MS, true, Some(2)), Some(2));
    }

    #[test]
    fn leaving_and_coming_back_raises_again() {
        let mut s = Spring::default();
        s.poll(0, true, Some(1));
        assert_eq!(s.poll(SPRING_MS, true, Some(1)), Some(1));
        s.poll(1000, true, None);
        s.poll(1100, true, Some(1));
        assert_eq!(s.poll(1100 + SPRING_MS, true, Some(1)), Some(1));
    }

    #[test]
    fn no_drag_no_raise_and_release_resets() {
        let mut s = Spring::default();
        s.poll(0, false, Some(1));
        assert_eq!(s.poll(SPRING_MS * 2, false, Some(1)), None, "plain hover never raises");
        s.poll(5000, true, Some(1));
        s.poll(5500, false, Some(1));
        assert_eq!(s.poll(5600, true, Some(1)), None, "a new drag starts a new wait");
        assert_eq!(s.poll(5600 + SPRING_MS, true, Some(1)), Some(1));
    }

    #[test]
    fn a_window_thumbnail_rests_for_a_shorter_time_and_is_tracked_by_window() {
        let (a, b) = (11_isize, 22_isize);
        let mut s = Spring::new(PICK_MS);
        assert_eq!(s.poll(0, true, Some(a)), None);
        assert_eq!(s.poll(PICK_MS - 1, true, Some(a)), None);
        assert_eq!(s.poll(PICK_MS, true, Some(a)), Some(a));
        assert_eq!(s.poll(PICK_MS + 50, true, Some(b)), None);
        assert_eq!(s.poll(2 * PICK_MS + 50, true, Some(b)), Some(b));
        assert!(PICK_MS < SPRING_MS);
    }

    #[test]
    fn a_held_button_without_a_drag_never_counts() {
        // selecting text, scrolling, drawing or a right-button hold: the mouse is captured by
        // a visible window (or nothing), never by OLE's hidden drag window
        let mut w = DragWatch::default();
        assert!(!w.update(true, false));
        assert!(!w.update(true, false));
        assert!(!w.update(false, false));
    }

    #[test]
    fn a_drag_counts_from_its_hidden_capture_until_every_button_is_released() {
        let mut w = DragWatch::default();
        assert!(!w.update(true, false), "pressed, not dragging yet");
        assert!(w.update(true, true), "OLE drag started");
        // once a window was raised the foreground thread no longer holds the capture
        assert!(w.update(true, false), "still the same drag");
        assert!(!w.update(false, false), "dropped");
        assert!(!w.update(true, false), "a new press starts undecided");
    }
}
