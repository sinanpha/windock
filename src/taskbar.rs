//! Hiding / restoring the native Windows taskbar.
//!
//! The taskbar is switched to auto-hide (so it stops reserving screen space) and its
//! windows are hidden. The original auto-hide state is written to disk first, so that
//! even after a crash `glasspier --restore-taskbar` can put everything back.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ORIGINAL: AtomicIsize = AtomicIsize::new(-1);
/// Taskbar edge on which the shell refused auto-hide (Windows offers it only at the bottom);
/// -1 = none. Asking again there would only make the shell notify every app bar, which ask again.
static AUTOHIDE_REFUSED_EDGE: AtomicI32 = AtomicI32::new(-1);

fn state_file() -> std::path::PathBuf {
    crate::config::dir().join("taskbar_state.txt")
}

/// All of Explorer's taskbar windows (main + secondary monitors).
/// Window classes of Explorer's taskbars (main and other monitors').
pub fn is_taskbar_class(class: &str) -> bool {
    matches!(class, "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// Hide an Explorer taskbar that has just been shown, right away (auto-hide is checked by
/// `enforce` on its timer: a synchronous round trip through an Explorer that may be busy).
pub fn hide_shown(h: HWND) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid != std::process::id() && IsWindowVisible(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_HIDE);
        }
    }
}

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
    crate::util::shappbar(ABM_GETSTATE, &mut abd) as isize
}

fn set_state(state: isize) {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: taskbars().first().copied().unwrap_or_default(),
        lParam: LPARAM(state),
        ..Default::default()
    };
    crate::util::shappbar(ABM_SETSTATE, &mut abd);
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
    ACTIVE.store(true, Ordering::Relaxed);
    // Before auto-hide is turned on: Explorer slides taskbars it still shows away, which keeps it
    // busy for seconds, and a hide asked for by then waits its turn.
    keep_hidden(Duration::from_millis(300), Duration::from_millis(40));
    if original & ABS_AUTOHIDE as isize == 0 {
        set_state(original | ABS_AUTOHIDE as isize);
    }
    // Explorer now shows the other monitors' taskbars again, while this thread is busy making the
    // bars and cannot hear of it: they stayed in full view until the first check by `enforce`.
    std::thread::spawn(|| keep_hidden(START_WATCH, START_WATCH));
}

/// How long after the start the taskbars are watched closely.
const START_WATCH: Duration = Duration::from_secs(6);

/// Hide the taskbars whenever they show, for `max` or until they stayed hidden for `settled`.
fn keep_hidden(max: Duration, settled: Duration) {
    let start = Instant::now();
    let mut hidden_since = start;
    // when each taskbar was last asked to hide: a busy Explorer is not flooded with requests
    let mut asked: Vec<(isize, Instant)> = vec![];
    while ACTIVE.load(Ordering::Relaxed) && start.elapsed() < max && hidden_since.elapsed() < settled {
        for h in taskbars() {
            let key = h.0 as isize;
            if !unsafe { IsWindowVisible(h) }.as_bool() {
                asked.retain(|a| a.0 != key);
                continue;
            }
            hidden_since = Instant::now();
            if asked.iter().any(|a| a.0 == key && a.1.elapsed() < Duration::from_millis(50)) {
                continue;
            }
            asked.retain(|a| a.0 != key);
            asked.push((key, Instant::now()));
            let _ = unsafe { ShowWindowAsync(h, SW_HIDE) };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
/// Called periodically: Explorer sometimes re-shows the taskbar.
pub fn enforce() {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let mut reshown = false;
    for h in taskbars() {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                // asynchronously: a hung Explorer must not freeze Glasspier (checked again soon)
                let _ = ShowWindowAsync(h, SW_HIDE);
                reshown = true;
            }
        }
    }
    if reshown {
        // Explorer shows the taskbar again after its settings change (e.g. a new position),
        // which also turns auto-hide off: a hidden taskbar would keep reserving its strip.
        crate::shellq::autohide();
    }
}

/// Whether Glasspier is hiding the native taskbar.
pub fn is_hidden() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Rectangles of Explorer's taskbar windows (hidden ones keep their position).
pub fn rects() -> Vec<RECT> {
    taskbars()
        .into_iter()
        .filter_map(|h| {
            let mut r = RECT::default();
            unsafe { GetWindowRect(h, &mut r) }.ok().map(|_| r)
        })
        .collect()
}

/// Thickness of a native taskbar (from `rects`) docked along the top edge of `mon`, 0 when
/// there is none. It keeps reserving that strip even while hidden, because Windows offers
/// auto-hide only for a taskbar at the bottom.
pub fn top_strip(rects: &[RECT], mon: RECT) -> i32 {
    let mut best = 0;
    for &r in rects {
        let spans = r.left <= mon.left + 1 && r.right >= mon.right - 1;
        let thick = r.bottom - mon.top;
        if spans && r.top <= mon.top && thick > 0 && thick < (mon.bottom - mon.top) / 3 {
            best = best.max(thick);
        }
    }
    best
}

/// An app bar moved or the taskbar state changed: Windows turns auto-hide off when the
/// taskbar is moved to another edge in Settings, after which the hidden taskbar reserves
/// its strip again and pushes the Menu Bar's reserved area below it. Coalesced, since every
/// Glasspier bar gets the same notification.
pub fn recheck() {
    use std::sync::Mutex;
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            return;
        }
        *last = Some(Instant::now());
    }
    crate::shellq::autohide();
}

fn ensure_autohide() {
    let state = get_state();
    if state & ABS_AUTOHIDE as isize != 0 {
        AUTOHIDE_REFUSED_EDGE.store(-1, Ordering::Relaxed);
        return;
    }
    let edge = taskbar_edge();
    if edge == AUTOHIDE_REFUSED_EDGE.load(Ordering::Relaxed) {
        return;
    }
    set_state(state | ABS_AUTOHIDE as isize);
    if get_state() & ABS_AUTOHIDE as isize == 0 {
        AUTOHIDE_REFUSED_EDGE.store(edge, Ordering::Relaxed);
    }
}

fn taskbar_edge() -> i32 {
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, ..Default::default() };
    crate::util::shappbar(ABM_GETTASKBARPOS, &mut abd);
    abd.uEdge as i32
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
        // a hung Explorer shows them once it answers: quitting and the uninstaller do not wait for it
        let _ = unsafe { if crate::util::answers(h) { ShowWindow(h, SW_SHOWNA) } else { ShowWindowAsync(h, SW_SHOWNA) } };
    }
    crate::shellq::restore_taskbar(state);
}

/// The last part of `show_all`, on the shell thread (`shellq`): give the taskbar the user's setting
/// back, once Explorer answers. Not if it is being hidden again meanwhile.
pub fn restore_state_now(state: isize) {
    let hidden_again = || ACTIVE.load(Ordering::Relaxed);
    while !hidden_again() && taskbars().first().is_some_and(|&h| !crate::util::answers(h)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    if hidden_again() {
        return;
    }
    set_state(state);
    // Keep the saved original while Explorer is not there (restarting / crashed): the restore
    // did not reach it, and deleting the file would make the next run record auto-hide as the
    // user's own setting.
    if !taskbars().is_empty() && !hidden_again() {
        let _ = std::fs::remove_file(state_file());
    }
}

/// After Explorer (re)starts — also at logon when Glasspier was faster than Explorer — the new
/// taskbar has neither auto-hide nor our hiding: apply both again.
pub fn reapply() {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    crate::shellq::autohide();
    enforce();
}

/// Turn the taskbar's auto-hide on (again), on the shell thread (`shellq`): a synchronous
/// round trip through Explorer, slow while it starts.
pub fn autohide_now() {
    if ACTIVE.load(Ordering::Relaxed) {
        ensure_autohide();
    }
}

/// `glasspier --restore-taskbar`: recovery after a crash.
pub fn force_restore() {
    let original = std::fs::read_to_string(state_file())
        .ok()
        .and_then(|s| s.trim().parse::<isize>().ok())
        .unwrap_or(ABS_ALWAYSONTOP as isize);
    show_all(original);
}

/// `glasspier --quit`, once nothing of Glasspier runs: undo what one that was ended or crashed left.
/// `hide` notes the user's setting in a file and `restore` takes it away: without it nothing is
/// touched.
pub fn restore_after_crash() {
    after_crash(force_restore)
}

fn after_crash(restore: impl FnOnce()) {
    if state_file().exists() {
        restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_a_crash_left_hidden_is_brought_back() {
        let restored = || {
            let mut n = 0;
            after_crash(|| n += 1);
            n == 1
        };
        let file = crate::config::tests::SettingsFile::new("");
        assert!(!restored(), "a clean end, or the user keeps the taskbar: their setting is not touched");
        std::fs::write(state_file(), "1").unwrap();
        assert!(restored(), "ended by the Task Manager, say");
        drop(file);
        assert!(!restored(), "never started");
    }

    /// Explorer, for a test that is `alone`: a process with two hidden taskbars that answers nobody for the
    /// first `hangs` ms.
    struct Explorer(std::process::Child);

    impl Explorer {
        fn new(hangs: u32) -> Self {
            let e = Explorer(run_test("explorer_stands_here", "GLASSPIER_TEST_HANGS", &hangs.to_string()));
            wait_for("the taskbars", || taskbars().len() == 2);
            e
        }
        fn shows_the_taskbars(&self) -> bool {
            taskbars().iter().all(|&h| unsafe { IsWindowVisible(h) }.as_bool())
        }
        /// The state it was last told (`set_state`).
        fn state(&self) -> Option<isize> {
            let told = taskbars().iter().map(|&h| unsafe { GetPropW(h, w!("State")) }.0 as isize).max()?;
            (told > 0).then_some(told - 1)
        }
    }

    impl Drop for Explorer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn run_test(name: &str, var: &str, value: &str) -> std::process::Child {
        let name = format!("taskbar::tests::{name}");
        std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", &name, "--nocapture"]).env(var, value).spawn().unwrap()
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "waited in vain for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    unsafe extern "system" fn explorer_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg != WM_COPYDATA {
            return DefWindowProcW(h, msg, wp, lp);
        }
        // what SHAppBarMessage sends: an APPBARDATA (its lParam at 32), then the message
        let data = (*(lp.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT)).lpData as *const u8;
        let (state, msg) = ((data.add(32) as *const i64).read_unaligned(), (data.add(40) as *const u32).read_unaligned());
        match msg {
            ABM_SETSTATE => LRESULT(SetPropW(h, w!("State"), Some(HANDLE((state + 1) as *mut _))).is_ok() as isize),
            ABM_GETSTATE => LRESULT((GetPropW(h, w!("State")).0 as isize - 1).max(0)),
            _ => LRESULT(1),
        }
    }

    /// Not a test by itself, see `Explorer`.
    #[test]
    fn explorer_stands_here() {
        let Some(hangs) = std::env::var("GLASSPIER_TEST_HANGS").ok().and_then(|s| s.parse().ok()) else { return };
        assert!(taskbars().is_empty(), "the user's desktop");
        unsafe {
            for class in [w!("Shell_SecondaryTrayWnd"), w!("Shell_TrayWnd")] {
                crate::util::register_class(class, Some(explorer_proc));
                CreateWindowExW(WS_EX_TOOLWINDOW, class, w!(""), WS_POPUP, 0, 0, 50, 50, None, None, Some(crate::util::hinstance()), None).unwrap();
            }
            std::thread::sleep(Duration::from_millis(hangs));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    }

    /// As after `hide`, for a user whose own setting is 2.
    fn hidden() -> crate::config::tests::SettingsFile {
        let file = crate::config::tests::SettingsFile::new("");
        std::fs::write(state_file(), "2").unwrap();
        ORIGINAL.store(2, Ordering::Relaxed);
        ACTIVE.store(true, Ordering::Relaxed);
        file
    }

    #[test]
    fn the_taskbar_is_back_when_quitting_is_done() {
        if !crate::util::tests::alone("taskbar::tests::the_taskbar_is_back_when_quitting_is_done") {
            return;
        }
        let (explorer, _file) = (Explorer::new(0), hidden());
        restore();
        assert!(explorer.shows_the_taskbars());
        assert_eq!((explorer.state(), state_file().exists()), (Some(2), false));
    }

    #[test]
    fn quitting_does_not_wait_for_an_explorer_that_hangs() {
        if !crate::util::tests::alone("taskbar::tests::quitting_does_not_wait_for_an_explorer_that_hangs") {
            return;
        }
        let (explorer, _file) = (Explorer::new(8000), hidden());
        let start = Instant::now();
        for bar in 1..=4 {
            crate::shellq::remove(HWND(bar as *mut _)); // (two monitors' bars go first)
        }
        restore();
        let took = start.elapsed();
        assert!(took < Duration::from_secs(5), "{took:?}");
        assert!(!explorer.shows_the_taskbars() && state_file().exists(), "it still hangs");
        wait_for("the taskbars to show", || explorer.shows_the_taskbars());
        wait_for("the user's setting", || explorer.state() == Some(2) && !state_file().exists());
    }

    #[test]
    fn a_taskbar_hidden_again_while_explorer_hangs_stays_so() {
        if !crate::util::tests::alone("taskbar::tests::a_taskbar_hidden_again_while_explorer_hangs_stays_so") {
            return;
        }
        let (explorer, _file) = (Explorer::new(5000), hidden());
        restore();
        hide();
        crate::shellq::flush();
        assert_eq!((explorer.state(), std::fs::read_to_string(state_file()).unwrap().as_str()), (Some(3), "2"));
        wait_for("the taskbars to go", || taskbars().iter().all(|&h| !unsafe { IsWindowVisible(h) }.as_bool()));
    }

    /// Not a test by itself: `--quit` after a crash.
    #[test]
    fn the_uninstaller_quits_here() {
        if std::env::var_os("GLASSPIER_TEST_QUITS").is_some() {
            restore_after_crash();
        }
    }

    #[test]
    fn the_uninstaller_does_not_wait_for_an_explorer_that_hangs() {
        if !crate::util::tests::alone("taskbar::tests::the_uninstaller_does_not_wait_for_an_explorer_that_hangs") {
            return;
        }
        let (explorer, _file) = (Explorer::new(8000), hidden());
        ACTIVE.store(false, Ordering::Relaxed); // (it ran in another process)
        let start = Instant::now();
        assert!(run_test("the_uninstaller_quits_here", "GLASSPIER_TEST_QUITS", "1").wait().unwrap().success());
        let took = start.elapsed();
        assert!(took < Duration::from_secs(5), "{took:?}");
        wait_for("the taskbars to show", || explorer.shows_the_taskbars());
        assert_eq!(std::fs::read_to_string(state_file()).unwrap(), "2", "kept for the next try");
        restore_after_crash();
        assert_eq!((explorer.state(), state_file().exists()), (Some(2), false));
    }

    fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    #[test]
    fn explorers_taskbars_are_told_apart_by_class() {
        assert!(is_taskbar_class("Shell_TrayWnd"));
        assert!(is_taskbar_class("Shell_SecondaryTrayWnd"));
        assert!(!is_taskbar_class("WinDock.Dock"));
        assert!(!is_taskbar_class("Shell_TrayWndX"));
    }

    #[test]
    fn top_strip_finds_a_taskbar_on_the_top_edge_of_its_monitor() {
        let mon = rc(0, 0, 2880, 1800);
        assert_eq!(top_strip(&[rc(0, 0, 2880, 96)], mon), 96);
        // Bottom taskbar (auto-hidden: pushed partly off screen), or one on another monitor.
        assert_eq!(top_strip(&[rc(0, 1798, 2880, 1894), rc(2880, 0, 4560, 60)], mon), 0);
        // A left/right taskbar spans the height, not the width.
        assert_eq!(top_strip(&[rc(0, 0, 96, 1800)], mon), 0);
        assert_eq!(top_strip(&[], mon), 0);
    }
}
