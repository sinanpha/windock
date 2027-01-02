//! System-tray host.
//!
//! `Shell_NotifyIcon` finds the tray with `FindWindow("Shell_TrayWnd")` and sends it a
//! WM_COPYDATA. We create our own (hidden, top-most) `Shell_TrayWnd` so that we are found
//! first, record every icon, and forward each message to Explorer's real tray so nothing
//! breaks. A `TaskbarCreated` broadcast makes running apps re-register their icons.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};

use tiny_skia::Pixmap;
use windows::core::{w, GUID};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::icons;
use crate::util;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x1;
const NIF_ICON: u32 = 0x2;
const NIF_TIP: u32 = 0x4;
const NIF_STATE: u32 = 0x8;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x1;
const NIN_SELECT: u32 = WM_USER;
const TRAY_SIGNATURE: i32 = 0x34753423;
const T_PRUNE: usize = 1;
const T_FIRST: usize = 2;
const T_REBROADCAST: usize = 3;
const T_WATCH: usize = 4;
const T_LEAVE: usize = 5;
/// Cap stored tray icon bitmaps to 40x40 (crisp for 16px logical tray icons up to 250% DPI),
/// avoiding oversized 128/256px tray bitmaps in RAM and expensive per-frame bicubic scaling.
const MAX_TRAY_ICON_PX: u32 = 40;

/// When the apps were last asked for their icons (`GetTickCount64`).
static ASKED_AT: AtomicU64 = AtomicU64::new(0);

/// Ask every app to (re-)add its notification icons. Our own bars get the message too
/// (synchronously, same thread) and must not treat it as an Explorer restart.
fn broadcast_taskbar_created(msg: u32) {
    unsafe {
        ASKED_AT.store(GetTickCount64(), Ordering::Relaxed);
        let _ = SendNotifyMessageW(HWND_BROADCAST, msg, WPARAM(0), util::SELF_BROADCAST_MARK);
    }
}

/// NOTIFYICONDATAW as marshalled by shell32 (handles are always 32-bit).
#[repr(C)]
#[derive(Clone, Copy)]
struct NotifyIconData32 {
    cb_size: u32,
    hwnd: u32,
    uid: u32,
    flags: u32,
    callback: u32,
    hicon: u32,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: GUID,
    balloon_icon: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ShellTrayData {
    signature: i32,
    message: u32,
    nid: NotifyIconData32,
}

pub struct TrayIcon {
    pub hwnd: u32,
    pub uid: u32,
    pub guid: Option<GUID>,
    pub callback: u32,
    pub version: u32,
    pub tip: String,
    pub hidden: bool,
    pub icon: Option<Rc<Pixmap>>,
    /// The HICON `icon` was read from (see `icon_needs_reading`).
    pub hicon: u32,
    pub exe: String,
    /// The program's own name (its file description), for when the icon has no tooltip.
    pub name: String,
    /// Deleted just after the apps were asked for their icons: most add it again right away (see
    /// `NIM_DELETE` in `handle`), so it keeps its place until `T_LEAVE`.
    leaving: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TrayKey {
    pub hwnd: u32,
    pub uid: u32,
    pub guid: Option<GUID>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayPlacement {
    Show,
    Overflow,
    Hidden,
}

pub fn classify_exe(exe: &str, hidden: &[String], overflow: &[String]) -> TrayPlacement {
    if hidden.iter().any(|h| h.eq_ignore_ascii_case(exe)) {
        TrayPlacement::Hidden
    } else if overflow.iter().any(|o| o.eq_ignore_ascii_case(exe)) {
        TrayPlacement::Overflow
    } else {
        TrayPlacement::Show
    }
}

thread_local! {
    static ICONS: RefCell<Vec<TrayIcon>> = const { RefCell::new(Vec::new()) };
    static HIDDEN_EXES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static OVERFLOW_EXES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// The user's left-to-right order of tray icons (lowercase exe names, see `Config::tray_order`).
    static ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Sort key placing icons in the user's order: programs not in it yet (new ones) come first, on
/// the left, keeping their arrival order; a program's icons stay together.
fn order_rank(exe: &str, order: &[String]) -> (bool, usize) {
    match order.iter().position(|o| o.eq_ignore_ascii_case(exe)) {
        Some(p) => (true, p),
        None => (false, 0),
    }
}

/// The new saved order after dragging the icon at `from` of the shown icons (`exes`, left to
/// right) into the gap before `gap` (`exes.len()` = after the last). Programs in the saved order
/// that are not shown now keep their place at the end.
fn reordered(exes: &[String], from: usize, gap: usize, saved: &[String]) -> Vec<String> {
    let Some(moved) = exes.get(from).map(|e| e.to_lowercase()) else { return saved.to_vec() };
    let mut out: Vec<String> = Vec::new();
    let mut insert_at = None;
    for (i, e) in exes.iter().enumerate() {
        if i == gap {
            insert_at = Some(out.len());
        }
        let e = e.to_lowercase();
        if e.is_empty() || e == moved || out.contains(&e) {
            continue;
        }
        out.push(e);
    }
    let at = insert_at.unwrap_or(out.len()).min(out.len());
    out.insert(at, moved);
    for s in saved {
        let s = s.to_lowercase();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Put the icon `key` dragged out of the overflow drawer onto the Menu Bar, into the gap before
/// `gap` of the bar's icons `keys` (left to right, those that did not fit included), and save it.
pub fn place_on_bar(keys: &[TrayKey], key: TrayKey, gap: usize) {
    let Some(exe) = exe_for_key(key).filter(|e| !e.is_empty()) else { return };
    let mut exes: Vec<String> = keys.iter().map(|k| exe_for_key(*k).unwrap_or_default()).collect();
    let from = match keys.iter().position(|k| *k == key) {
        Some(i) => i,
        None => {
            exes.push(exe.clone());
            exes.len() - 1
        }
    };
    let cfg = crate::config::update(|c| {
        c.tray_order = reordered(&exes, from, gap, &c.tray_order);
        c.tray_overflow.retain(|o| !o.eq_ignore_ascii_case(&exe));
    });
    ORDER.with(|o| *o.borrow_mut() = cfg.tray_order.iter().map(|s| s.to_lowercase()).collect());
    set_filters(&cfg.tray_hidden, &cfg.tray_overflow);
    crate::settings::refresh_lists();
}

/// Use this left-to-right order for the tray icons (`Config::tray_order`).
pub fn set_order(order: &[String]) {
    ORDER.with(|o| *o.borrow_mut() = order.iter().map(|s| s.to_lowercase()).collect());
    crate::menubar::request_tray_refresh();
}

#[cfg(test)]
pub(crate) fn order() -> Vec<String> {
    ORDER.with(|o| o.borrow().clone())
}

/// Move the icon at `from` of the shown icons `keys` (left to right) into the gap before `gap`,
/// and save the new order.
pub fn reorder(keys: &[TrayKey], from: usize, gap: usize) {
    if gap == from || gap == from + 1 {
        return;
    }
    let exes: Vec<String> = keys.iter().map(|k| exe_for_key(*k).unwrap_or_default()).collect();
    if exes.get(from).is_none_or(|e| e.is_empty()) {
        return;
    }
    let cfg = crate::config::update(|c| c.tray_order = reordered(&exes, from, gap, &c.tray_order));
    set_order(&cfg.tray_order);
    crate::settings::refresh_lists();
}

static FAKE_TRAY: AtomicIsize = AtomicIsize::new(0);
/// `TaskbarCreated` broadcasts still to send from `T_REBROADCAST`.
static REBROADCASTS_LEFT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Apps find "the taskbar" with FindWindow(Shell_TrayWnd): be the first one, above Explorer's,
/// or their tray icons, badges and progress go to Explorer instead.
/// Returns whether Explorer's was first (and so had to be passed).
fn take_first_place(hwnd: HWND) -> bool {
    unsafe {
        if FindWindowW(w!("Shell_TrayWnd"), None).ok() != Some(hwnd) {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            return true;
        }
        false
    }
}

/// Explorer's taskbar was found before ours at some point since the last check: an app that
/// started then (Explorer's taskbar comes first for a second or more, e.g. while the Start menu
/// opens) gave its tray icon to Explorer, so it is missing here.
static PASSED_BY_EXPLORER: AtomicBool = AtomicBool::new(false);

/// Our own bars' app-bar call has Explorer's taskbar first right now (`with_explorer_first`).
static LENT: AtomicBool = AtomicBool::new(false);

/// How soon to look again which taskbar comes first. (A look takes a few microseconds.)
fn watch_ms(passed: bool) -> u32 {
    if passed {
        100
    } else {
        250
    }
}

/// Whether to ask every app to add its tray icons again: once we are first again after
/// Explorer's taskbar was, and not within a second of asking (`since_ms`), as Explorer's can come
/// first several times in a row. Returns the new "passed" state as well.
fn re_add_icons_now(was_passed: bool, passed_now: bool, since_ms: u64) -> (bool, bool) {
    // wait until we are first again, or the app would give it to Explorer again
    let wait = passed_now || (was_passed && since_ms < 1000);
    (was_passed && !wait, wait)
}

/// Take first place back if Explorer's taskbar has it, and once it is ours again ask the apps for
/// the icons they gave to Explorer meanwhile. (Tray thread)
fn keep_first_place(hwnd: HWND) {
    if LENT.load(Ordering::Acquire) {
        return;
    }
    let now = unsafe { GetTickCount64() };
    let passed_now = take_first_place(hwnd);
    let since = now.saturating_sub(ASKED_AT.load(Ordering::Relaxed));
    // (taken, not read and written back: another thread may set it meanwhile)
    let (re_add, passed) = re_add_icons_now(PASSED_BY_EXPLORER.swap(false, Ordering::Relaxed), passed_now, since);
    if passed {
        PASSED_BY_EXPLORER.store(true, Ordering::Relaxed);
    }
    if re_add {
        broadcast_taskbar_created(crate::taskbar_created_msg());
    }
}

/// Explorer is not just starting: then its taskbar is left first for a moment, as our bars register
/// with it (see the TaskbarCreated case of `tray_proc`), and the apps are asked again anyway.
fn explorer_settled() -> bool {
    REBROADCASTS_LEFT.load(Ordering::Relaxed) == 0
        && explorer_tray().is_none_or(|h| h.0 as isize == LAST_EXPLORER_TRAY.load(Ordering::Relaxed))
}

/// A window is gone: so are its tray icons, which an app that is ended or crashes does not remove
/// itself. (UI thread)
pub fn window_gone(h: HWND) {
    let removed = ICONS.with(|c| {
        let Ok(mut v) = c.try_borrow_mut() else { return false };
        let before = v.len();
        v.retain(|t| t.hwnd != h.0 as usize as u32 || unsafe { IsWindow(Some(h)).as_bool() });
        before != v.len()
    });
    if removed {
        crate::menubar::request_tray_refresh();
    }
}

/// Windows told about an Explorer restart by our tray: the bars, which must reserve their
/// space again (as administrator they can miss Explorer's own TaskbarCreated).
fn relays_explorer_restart(class: &str) -> bool {
    matches!(class, "WinDock.Dock" | "WinDock.MenuBar")
}

/// Explorer's taskbar window last seen by the tray thread (0 = none yet).
static LAST_EXPLORER_TRAY: AtomicIsize = AtomicIsize::new(0);

/// Explorer restarted: its taskbar is a new window. Explorer's own TaskbarCreated cannot be
/// relied on: it does not reach Glasspier's windows while our tray comes first.
fn explorer_restarted(last: isize, now: isize) -> bool {
    last != 0 && now != 0 && now != last
}

fn relay_explorer_restart(msg: u32) {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == std::process::id() && relays_explorer_restart(&util::class_name(h)) {
            let _ = PostMessageW(Some(h), lp.0 as u32, WPARAM(0), LPARAM(0));
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(msg as isize));
    }
}

/// Whether our bars' own app-bar call should go straight to Explorer's taskbar: forwarded
/// through our tray, Explorer answers but does not update the work area, so maximized windows
/// would cover the bars. Not while Explorer hangs (moving its window would wait for it).
fn lend_first_place(ours_first: bool, explorer_answers: bool) -> bool {
    ours_first && explorer_answers
}

/// Run one of Glasspier's own `SHAppBarMessage` calls with Explorer's taskbar found first, then
/// take first place back at once (a few milliseconds).
pub fn with_explorer_first<R>(call: impl FnOnce() -> R) -> R {
    let ours = fake_tray();
    let explorer = if ours.is_invalid() { None } else { explorer_tray() };
    let lend = match explorer {
        Some(e) => {
            let first = unsafe { FindWindowW(w!("Shell_TrayWnd"), None).ok() };
            lend_first_place(first == Some(ours), util::answers(e))
        }
        None => false,
    };
    if lend {
        LENT.store(true, Ordering::Release);
        if let Some(e) = explorer {
            unsafe {
                let _ = SetWindowPos(e, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
    let r = call();
    if lend {
        take_back_first_place(ours);
    }
    r
}

/// An app may have given its icon to Explorer meanwhile, above all when all of them are just being
/// asked for theirs (at the start the bars register at the same time; Windows Security, which
/// answers first and only once, was missing until the next time): have them asked again.
fn take_back_first_place(ours: HWND) {
    take_first_place(ours);
    PASSED_BY_EXPLORER.store(true, Ordering::Relaxed);
    LENT.store(false, Ordering::Release);
}

fn fake_tray() -> HWND {
    HWND(FAKE_TRAY.load(Ordering::Relaxed) as *mut _)
}

/// Explorer's real taskbar (the first Shell_TrayWnd that is not ours).
/// Show the desktop, or bring the windows back if it is shown: the taskbar's own "Show desktop"
/// (Win+D) command, sent to Explorer's taskbar; synthetic Win+D when there is none.
pub fn toggle_desktop() {
    const SHOW_DESKTOP_TOGGLE: usize = 407;
    // The window in front before the click: the Dock itself never should be, but some input
    // tools activate it; then the last window in front other than Glasspier's bars counts.
    let mut fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || util::is_own_window(fg) {
        fg = HWND(LAST_OUTSIDE_FG.load(Ordering::Relaxed) as *mut _);
    }
    let alive = !fg.is_invalid() && unsafe { IsWindow(Some(fg)).as_bool() };
    let on_desktop = !alive || is_desktop_class(&util::class_name(fg));
    let prev = HWND(DESKTOP_PREV.swap(0, Ordering::Relaxed) as *mut _);
    stop_refocus();
    if !prev.is_invalid() && on_desktop {
        // Bringing the windows back: once Explorer has put them all back, give the one that was
        // in front its focus again (Explorer leaves it on the desktop after our click).
        DESKTOP_FOCUS.store(prev.0 as isize, Ordering::Relaxed);
        REFOCUS_TICKS.store(0, Ordering::Relaxed);
        REFOCUS_MINIMIZED.store(u32::MAX, Ordering::Relaxed);
        let id = unsafe { SetTimer(None, 0, REFOCUS_POLL_MS, Some(refocus_after_desktop)) };
        REFOCUS_TIMER.store(id as isize, Ordering::Relaxed);
    } else if !on_desktop {
        DESKTOP_PREV.store(fg.0 as isize, Ordering::Relaxed);
    }
    match explorer_tray() {
        Some(h) => unsafe {
            let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(SHOW_DESKTOP_TOGGLE), LPARAM(0));
        },
        None => {
            util::send_keys(&[
                windows::Win32::UI::Input::KeyboardAndMouse::VK_LWIN,
                windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(0x44),
            ]);
        }
    }
}

/// The window in front when the Dock showed the desktop, to focus again when it brings the
/// windows back; and that window while its focus is pending.
static DESKTOP_PREV: AtomicIsize = AtomicIsize::new(0);
static DESKTOP_FOCUS: AtomicIsize = AtomicIsize::new(0);
/// The last foreground window that is not one of Glasspier's bars.
static LAST_OUTSIDE_FG: AtomicIsize = AtomicIsize::new(0);

/// Called on every foreground change.
pub fn note_foreground(h: HWND) {
    if !h.is_invalid() && !util::is_own_window(h) {
        LAST_OUTSIDE_FG.store(h.0 as isize, Ordering::Relaxed);
    }
}

/// Windows that are in front while the desktop is shown.
fn is_desktop_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "XamlExplorerHostIslandWindow")
}

/// How often, and how many times at most, the focus waits for Explorer to put the windows back.
const REFOCUS_POLL_MS: u32 = 100;
const REFOCUS_MAX_TICKS: u32 = 25;
static REFOCUS_TIMER: AtomicIsize = AtomicIsize::new(0);
static REFOCUS_TICKS: AtomicU32 = AtomicU32::new(0);
/// Minimized windows at the last poll (`u32::MAX` before the first).
static REFOCUS_MINIMIZED: AtomicU32 = AtomicU32::new(u32::MAX);

fn stop_refocus() {
    let id = REFOCUS_TIMER.swap(0, Ordering::Relaxed);
    if id != 0 {
        unsafe {
            let _ = KillTimer(None, id as usize);
        }
    }
    DESKTOP_FOCUS.store(0, Ordering::Relaxed);
}

/// Minimized app windows (visible, titled, not tool windows).
fn minimized_app_windows() -> u32 {
    unsafe extern "system" fn count(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let n = &mut *(lp.0 as *mut u32);
        if IsWindowVisible(h).as_bool()
            && IsIconic(h).as_bool()
            && GetWindowTextLengthW(h) > 0
            && GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
        {
            *n += 1;
        }
        TRUE
    }
    let mut n = 0u32;
    unsafe {
        let _ = EnumWindows(Some(count), LPARAM(&mut n as *mut u32 as isize));
    }
    n
}

/// Focus the window again only once Explorer is done: it is back and no other window came back
/// over the last poll. Activating a window while Explorer is still restoring the others stops
/// it, leaving them minimized.
fn refocus_ready(still_minimized: bool, minimized_now: u32, minimized_before: u32) -> bool {
    !still_minimized && minimized_now == minimized_before
}

unsafe extern "system" fn refocus_after_desktop(_: HWND, _: u32, _: usize, _: u32) {
    let h = HWND(DESKTOP_FOCUS.load(Ordering::Relaxed) as *mut _);
    if h.is_invalid() || !IsWindow(Some(h)).as_bool() {
        stop_refocus();
        return;
    }
    let ticks = REFOCUS_TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    let now = minimized_app_windows();
    let before = REFOCUS_MINIMIZED.swap(now, Ordering::Relaxed);
    if !refocus_ready(IsIconic(h).as_bool(), now, before) {
        if ticks >= REFOCUS_MAX_TICKS {
            stop_refocus(); // Explorer did not bring it back: leave the focus alone
        }
        return;
    }
    stop_refocus();
    // only when nothing else took the focus meanwhile (the user clicked a window, say)
    let fg = GetForegroundWindow();
    if fg.is_invalid() || util::is_own_window(fg) || is_desktop_class(&util::class_name(fg)) {
        util::focus_window(h);
    }
}

pub fn explorer_tray() -> Option<HWND> {
    let own = std::process::id();
    let mut after: Option<HWND> = None;
    unsafe {
        loop {
            let h = FindWindowExW(None, after, w!("Shell_TrayWnd"), None).ok()?;
            if h.is_invalid() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != own {
                return Some(h);
            }
            after = Some(h);
        }
    }
}

fn find_index(v: &[TrayIcon], nid: &NotifyIconData32) -> Option<usize> {
    if nid.flags & NIF_GUID != 0 && nid.guid != GUID::zeroed() {
        if let Some(i) = v.iter().position(|t| t.guid == Some(nid.guid)) {
            return Some(i);
        }
    }
    v.iter().position(|t| t.hwnd == nid.hwnd && t.uid == nid.uid)
}

fn dump_dir() -> Option<&'static str> {
    static DIR: OnceLock<Option<String>> = OnceLock::new();
    DIR.get_or_init(|| std::env::var("GLASSPIER_DUMP").ok()).as_deref()
}

fn is_hidden_exe(exe: &str) -> bool {
    if exe.is_empty() {
        return false;
    }
    HIDDEN_EXES.with(|h| h.borrow().iter().any(|x| x.eq_ignore_ascii_case(exe)))
}

fn normalize_tray_pixmap(pm: Pixmap) -> Pixmap {
    if pm.width() > MAX_TRAY_ICON_PX || pm.height() > MAX_TRAY_ICON_PX {
        crate::gfx::downscale_pixmap(pm, MAX_TRAY_ICON_PX)
    } else {
        pm
    }
}

/// An HICON's pixels never change once it exists, and a destroyed one's handle value is not
/// handed out again, so an icon only needs reading when the app sends a different handle.
fn icon_needs_reading(known: u32, new: u32, has_icon: bool) -> bool {
    new != known || !has_icon
}

fn pixmap_pixels_equal(a: Option<&Pixmap>, b: Option<&Pixmap>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.width() == y.width() && x.height() == y.height() && x.data() == y.data(),
        _ => false,
    }
}

/// Remove the icons that were deleted and not added again. Returns whether there were any.
fn drop_leaving() -> bool {
    ICONS.with(|c| {
        let Ok(mut v) = c.try_borrow_mut() else { return false };
        let before = v.len();
        v.retain(|t| !t.leaving);
        before != v.len()
    })
}

/// Whether the apps were asked for their icons just now, so that one deleted is likely to come back.
fn asked_just_now() -> bool {
    unsafe { GetTickCount64() }.saturating_sub(ASKED_AT.load(Ordering::Relaxed)) < 3000
}

/// Apply one icon call to the list; `asked`: the apps were asked for their icons just now. Returns
/// whether what is shown changed.
fn handle(msg: u32, nid: &NotifyIconData32, asked: bool) -> bool {
    ICONS.with(|cell| {
        let Ok(mut v) = cell.try_borrow_mut() else { return false };
        match msg {
            NIM_ADD | NIM_MODIFY => {
                let mut visual_changed = false;
                let idx = match find_index(&v, nid) {
                    Some(i) if v[i].leaving && msg == NIM_MODIFY => return false,
                    Some(i) => i,
                    None if msg == NIM_ADD => {
                        let mut pid = 0u32;
                        unsafe {
                            GetWindowThreadProcessId(HWND(nid.hwnd as usize as *mut _), Some(&mut pid));
                        }
                        let (exe, name) = program_of(pid);
                        v.push(TrayIcon {
                            hwnd: nid.hwnd,
                            uid: nid.uid,
                            guid: None,
                            callback: 0,
                            version: 0,
                            tip: String::new(),
                            hidden: false,
                            icon: None,
                            hicon: 0,
                            exe,
                            name,
                            leaving: false,
                        });
                        visual_changed = true;
                        v.len() - 1
                    }
                    None => return false,
                };
                let t = &mut v[idx];
                if std::mem::take(&mut t.leaving) {
                    t.version = 0; // (a new icon: the app sets it next)
                }
                if nid.flags & NIF_GUID != 0 && nid.guid != GUID::zeroed() {
                    t.guid = Some(nid.guid);
                }
                if nid.hwnd != 0 {
                    if t.hwnd != nid.hwnd || t.exe.is_empty() {
                        let mut pid = 0u32;
                        unsafe {
                            GetWindowThreadProcessId(HWND(nid.hwnd as usize as *mut _), Some(&mut pid));
                        }
                        let (exe, name) = program_of(pid);
                        if !exe.is_empty() {
                            (t.exe, t.name) = (exe, name);
                        }
                    }
                    t.hwnd = nid.hwnd;
                }
                if t.uid != nid.uid {
                    t.uid = nid.uid;
                    visual_changed = true;
                }
                if msg == NIM_ADD && t.hidden {
                    t.hidden = false;
                    visual_changed = true;
                }
                if nid.flags & NIF_MESSAGE != 0 {
                    t.callback = nid.callback;
                }
                let hidden_by_user = is_hidden_exe(&t.exe);
                if nid.flags & NIF_ICON != 0 {
                    // For user-hidden tray apps, keep their first icon so Settings can display it,
                    // but skip repeated HICON GDI extraction on subsequent modify ticks.
                    if (!hidden_by_user || t.icon.is_none()) && icon_needs_reading(t.hicon, nid.hicon, t.icon.is_some()) {
                        t.hicon = nid.hicon;
                        let next = if nid.hicon != 0 {
                            icons::hicon_to_pixmap(HICON(nid.hicon as usize as *mut _)).map(normalize_tray_pixmap)
                        } else {
                            None
                        };
                        if !pixmap_pixels_equal(t.icon.as_deref(), next.as_ref()) {
                            t.icon = next.map(Rc::new);
                            if !hidden_by_user {
                                visual_changed = true;
                            }
                        }
                    }
                }
                if nid.flags & NIF_TIP != 0 {
                    t.tip = util::from_wide(&nid.tip);
                }
                if nid.flags & NIF_STATE != 0 && nid.state_mask & NIS_HIDDEN != 0 {
                    let next_hidden = nid.state & NIS_HIDDEN != 0;
                    if t.hidden != next_hidden {
                        t.hidden = next_hidden;
                        if !hidden_by_user {
                            visual_changed = true;
                        }
                    }
                }
                visual_changed && !hidden_by_user
            }
            NIM_DELETE => {
                if let Some(i) = find_index(&v, nid) {
                    // Chromium apps (Chrome, Slack, Claude…) answer the question for their icons
                    // with a delete and an add: taking the icon away meanwhile made the others
                    // jump, and the Settings page scroll back as its list got shorter.
                    if asked {
                        v[i].leaving = true;
                        return false;
                    }
                    let removed = v.remove(i);
                    !is_hidden_exe(&removed.exe) && !removed.hidden
                } else {
                    false
                }
            }
            NIM_SETVERSION => {
                if let Some(i) = find_index(&v, nid) {
                    v[i].version = nid.version;
                }
                false
            }
            _ => false,
        }
    })
}

fn util_exe_name(pid: u32) -> String {
    exe_name_of(&crate::apps::exe_for_pid(pid))
}

fn exe_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// (exe file name, lowercase; the program's own name) for the process behind an icon.
fn program_of(pid: u32) -> (String, String) {
    let path = crate::apps::exe_for_pid(pid);
    let stem = || std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = if path.is_empty() { String::new() } else { crate::apps::file_description(&path).unwrap_or_else(stem) };
    (exe_name_of(&path), name)
}

/// What an icon is called: its tooltip, or its program's name when it has none.
fn label<'a>(tip: &'a str, name: &'a str) -> &'a str {
    if tip.trim().is_empty() { name } else { tip }
}

fn debug_log(dir: &str, d: &ShellTrayData) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{dir}/tray.log")) {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(HWND(d.nid.hwnd as usize as *mut _), Some(&mut pid)) };
        let _ = writeln!(
            f,
            "sig={:x} msg={} hwnd={:x} uid={} flags={:x} hicon={:x} ver={} pid={} exe={} tip={:?}",
            d.signature, d.message, d.nid.hwnd, d.nid.uid, d.nid.flags, d.nid.hicon, d.nid.version, pid,
            util_exe_name(pid), util::from_wide(&d.nid.tip)
        );
    }
}

/// Sync forwarding timeout for non-icon `WM_COPYDATA` (AppBar / tray rect queries).
/// Healthy Explorer replies in <2ms; capping at 250ms prevents 3-second cross-process
/// deadlocks (`App -> Glasspier -> Explorer -> App`, e.g. Microsoft Edge closing).
const SYNC_FORWARD_TIMEOUT_MS: u32 = 250;

/// `Shell_NotifyIcon` (`dwData == 1`) is already processed by Glasspier; forwarding it
/// asynchronously to Explorer's hidden tray eliminates synchronous 3-way deadlocks while
/// keeping Explorer's tray in sync.
fn should_forward_copydata_async(dw_data: usize) -> bool {
    dw_data == 1
}

struct CopyDataJob {
    target: isize,
    sender: usize,
    dw_data: usize,
    payload: Vec<u8>,
}

fn forward_copydata_async(real: HWND, wp: WPARAM, cds: &COPYDATASTRUCT) {
    static TX: OnceLock<mpsc::Sender<CopyDataJob>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<CopyDataJob>();
        std::thread::spawn(move || unsafe {
            while let Ok(job) = rx.recv() {
                let target = HWND(job.target as *mut _);
                if !IsWindow(Some(target)).as_bool() {
                    continue;
                }
                let copy = COPYDATASTRUCT {
                    dwData: job.dw_data,
                    cbData: job.payload.len() as u32,
                    lpData: if job.payload.is_empty() {
                        std::ptr::null_mut()
                    } else {
                        job.payload.as_ptr() as *mut _
                    },
                };
                let mut res: usize = 0;
                let _ = SendMessageTimeoutW(
                    target,
                    WM_COPYDATA,
                    WPARAM(job.sender),
                    LPARAM(&copy as *const _ as isize),
                    SMTO_ABORTIFHUNG,
                    500,
                    Some(&mut res),
                );
            }
        });
        tx
    });
    let payload = if !cds.lpData.is_null() && cds.cbData > 0 {
        unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize).to_vec() }
    } else {
        Vec::new()
    };
    let _ = tx.send(CopyDataJob {
        target: real.0 as isize,
        sender: wp.0,
        dw_data: cds.dwData,
        payload,
    });
}

/// An app's `Shell_NotifyIcon` call on its way to the UI thread.
struct IconCall {
    id: usize,
    data: ShellTrayData,
    /// `data`'s icon is a copy made here, as the app may have destroyed its own since.
    own_icon: bool,
}

impl Drop for IconCall {
    fn drop(&mut self) {
        if self.own_icon {
            let _ = unsafe { DestroyIcon(HICON(self.data.nid.hicon as usize as *mut _)) };
        }
    }
}

/// The calls the UI thread has not applied yet, in the order they were made. Windows drops a sent
/// message whose sender stops waiting for it, so the message only says that there is something here.
struct IconCalls {
    last_id: usize,
    waiting: VecDeque<IconCall>,
    /// The applied calls, not answered yet, that changed an icon this tray does not know. (Apps
    /// call at the same time, so several are applied before the first is answered.)
    unknown: Vec<usize>,
}

static CALLS: Mutex<IconCalls> = Mutex::new(IconCalls { last_id: 0, waiting: VecDeque::new(), unknown: Vec::new() });

fn calls() -> std::sync::MutexGuard<'static, IconCalls> {
    CALLS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Core: apply the waiting icon calls; returns 1 when the one with the id in wParam changes an icon
/// this tray does not know.
const WM_TRAY_NIM: u32 = WM_APP + 40;
/// The UI thread's message-only window that owns the icon list (`ICONS`).
static CORE: AtomicIsize = AtomicIsize::new(0);

/// Have the UI thread (`core`) apply one icon call, waiting for it at most `wait_ms`. True when it
/// changes an icon this tray does not know.
fn give_to_core(core: HWND, data: ShellTrayData, wait_ms: u32) -> bool {
    if core.is_invalid() {
        return false;
    }
    let id = {
        let mut c = calls();
        c.last_id += 1;
        let id = c.last_id;
        c.waiting.push_back(IconCall { id, data, own_icon: false });
        id
    };
    let mut res: usize = 0;
    if unsafe { SendMessageTimeoutW(core, WM_TRAY_NIM, WPARAM(id), LPARAM(0), SMTO_NORMAL, wait_ms, Some(&mut res)) }.0 != 0 {
        return res != 0;
    }
    // The UI is busy: the call waits for it, with an icon that lasts.
    let mut c = calls();
    c.unknown.retain(|&u| u != id); // (applied just now)
    if let Some(call) = c.waiting.iter_mut().find(|c| c.id == id) {
        let nid = &mut call.data.nid;
        if nid.flags & NIF_ICON != 0 && nid.hicon != 0 {
            let copy = unsafe { CopyIcon(HICON(nid.hicon as usize as *mut _)) };
            nid.hicon = copy.as_ref().map_or(0, |i| i.0 as usize as u32);
            call.own_icon = copy.is_ok();
        }
    }
    drop(c);
    unsafe {
        let _ = PostMessageW(Some(core), WM_TRAY_NIM, WPARAM(0), LPARAM(0));
    }
    false
}

/// On the UI thread: apply one icon call. True when it changes an icon this tray does not know.
fn apply_icon_call(data: &ShellTrayData) -> bool {
    if let Some(dir) = dump_dir() {
        debug_log(dir, data);
    }
    if data.signature != TRAY_SIGNATURE {
        return false;
    }
    let unknown_modify = data.message == NIM_MODIFY
        && ICONS.with(|c| c.try_borrow().map(|v| find_index(&v, &data.nid).is_none_or(|i| v[i].leaving)).unwrap_or(false));
    let asked = asked_just_now();
    if handle(data.message, &data.nid, asked) {
        crate::menubar::request_tray_refresh();
    }
    let core = HWND(CORE.load(Ordering::Relaxed) as *mut _);
    if asked && data.message == NIM_DELETE && !core.is_invalid() {
        unsafe { SetTimer(Some(core), T_LEAVE, 500, None) };
    }
    unknown_modify
}

fn forward_timeout_ms(own_call: bool) -> u32 {
    if own_call {
        3000
    } else {
        SYNC_FORWARD_TIMEOUT_MS
    }
}

unsafe extern "system" fn core_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("traycore", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    match msg {
        WM_TRAY_NIM => {
            loop {
                let next = calls().waiting.pop_front(); // (not locked while it is applied)
                let Some(call) = next else { break };
                if apply_icon_call(&call.data) {
                    let mut c = calls();
                    if c.unknown.len() >= 64 {
                        c.unknown.remove(0); // (nobody waited for the answer)
                    }
                    c.unknown.push(call.id);
                }
            }
            // (a call can be applied before its own message comes)
            let mut c = calls();
            let unknown = c.unknown.iter().position(|&u| u == wp.0);
            LRESULT(unknown.map(|i| c.unknown.swap_remove(i)).is_some() as isize)
        }
        WM_TIMER if wp.0 == T_LEAVE => {
            let _ = KillTimer(Some(hwnd), T_LEAVE);
            if drop_leaving() {
                crate::menubar::request_tray_refresh();
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_PRUNE => {
            // drop icons of dead windows (`window_gone` was not told of)
            let removed = ICONS.with(|c| {
                let Ok(mut v) = c.try_borrow_mut() else { return false };
                let before = v.len();
                v.retain(|t| IsWindow(Some(HWND(t.hwnd as usize as *mut _))).as_bool());
                before != v.len()
            });
            if removed {
                crate::menubar::request_tray_refresh();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Our `Shell_TrayWnd`, on its own thread ("tray"): apps' `Shell_NotifyIcon` and
/// `SHAppBarMessage` calls arrive here, and app-bar calls wait for Explorer's answer on this
/// thread instead of stalling the Dock and Menu Bar.
unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let sub = match msg {
        WM_TIMER => wp.0,
        WM_COPYDATA if lp.0 != 0 => (*(lp.0 as *const COPYDATASTRUCT)).dwData,
        _ => 0,
    };
    let _prof = crate::prof::Scope::new("tray", msg, sub);
    match msg {
        WM_COPYDATA => {
            // Any process can send this to the (topmost) Shell_TrayWnd: never trust lParam.
            if lp.0 == 0 {
                return LRESULT(0);
            }
            let cds = &*(lp.0 as *const COPYDATASTRUCT);
            // Changing an icon this tray has never been given fails, as it does with Explorer's: the
            // app then adds it again. Apps that missed this tray (they re-added their icons while
            // Explorer's restarted taskbar was found first) would otherwise never show here.
            let mut unknown_modify = false;
            if cds.dwData == 1 && !cds.lpData.is_null() && cds.cbData as usize >= 8 {
                // copy what we got into a zeroed full-size struct
                let mut data: ShellTrayData = std::mem::zeroed();
                let n = (cds.cbData as usize).min(std::mem::size_of::<ShellTrayData>());
                std::ptr::copy_nonoverlapping(cds.lpData as *const u8, &mut data as *mut _ as *mut u8, n);
                // the icon list lives on the UI thread: a short synchronous call there
                unknown_modify = give_to_core(HWND(CORE.load(Ordering::Relaxed) as *mut _), data, 2000);
            }
            // Always let Explorer see the message too, without blocking the caller on Shell_NotifyIcon.
            if let Some(real) = explorer_tray() {
                if should_forward_copydata_async(cds.dwData) {
                    forward_copydata_async(real, wp, cds);
                    return LRESULT(!unknown_modify as isize);
                }
                let mut res: usize = 0;
                // Our own bars' app-bar calls can wait for a busy, just restarted Explorer:
                // dropping one leaves a bar's screen space unreserved.
                let timeout = forward_timeout_ms(util::OWN_APPBAR_CALLS.load(Ordering::Relaxed) > 0);
                let ok = SendMessageTimeoutW(
                    real,
                    WM_COPYDATA,
                    wp,
                    lp,
                    SMTO_ABORTIFHUNG,
                    timeout,
                    Some(&mut res),
                );
                if ok.0 != 0 {
                    return LRESULT(res as isize);
                }
            }
            LRESULT(if cds.dwData == 1 { !unknown_modify as isize } else { 0 })
        }
        WM_TIMER if wp.0 == T_REBROADCAST => {
            let _ = KillTimer(Some(hwnd), T_REBROADCAST);
            take_first_place(hwnd);
            broadcast_taskbar_created(crate::taskbar_created_msg());
            let left = REBROADCASTS_LEFT.load(Ordering::Relaxed).saturating_sub(1);
            REBROADCASTS_LEFT.store(left, Ordering::Relaxed);
            if left > 0 {
                SetTimer(Some(hwnd), T_REBROADCAST, 4000, None);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_FIRST => {
            if let Some(now) = explorer_tray().map(|h| h.0 as isize) {
                if explorer_restarted(LAST_EXPLORER_TRAY.swap(now, Ordering::Relaxed), now) {
                    relay_explorer_restart(crate::taskbar_created_msg());
                }
            }
            keep_first_place(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_WATCH => {
            if explorer_settled() {
                keep_first_place(hwnd);
            }
            SetTimer(Some(hwnd), T_WATCH, watch_ms(PASSED_BY_EXPLORER.load(Ordering::Relaxed)), None);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_SYSCOMMAND | WM_COMMAND | WM_HOTKEY => {
            // Forward SC_TASKLIST (Start menu) and shell hotkeys/commands to Explorer's real taskbar
            // so Glasspier's top-stacked Shell_TrayWnd never swallows Win-key or shell routing.
            if let Some(real) = explorer_tray() {
                let _ = PostMessageW(Some(real), msg, wp, lp);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ if msg == crate::taskbar_created_msg() && msg != 0 && !util::is_own_taskbar_created(lp) => {
            // Explorer restarted. Its new taskbar is found before ours, so the apps re-adding their
            // icons for it right now send them to Explorer: take first place again a little later
            // and ask them once more, twice, as Explorer's start keeps the machine busy for a few
            // seconds. Not right away: our bars are registering their app bars with the new
            // Explorer now, and while we come first those calls go through this tray's forwarding.
            REBROADCASTS_LEFT.store(2, Ordering::Relaxed);
            SetTimer(Some(hwnd), T_REBROADCAST, 1500, None);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- taskband (ITaskbarList)

/// Messages ITaskbarList sends to the "taskband" window (offsets from WM_USER).
const TB_PROGRESS_VALUE: u32 = WM_USER + 64; // lParam: 0..=65534
const TB_PROGRESS_STATE: u32 = WM_USER + 65; // lParam: TBPF_*
const TB_OVERLAY_ICON: u32 = WM_USER + 79;
const TB_FIRST: u32 = WM_USER;
const TB_LAST: u32 = WM_USER + 127;

static TASKBAND: AtomicIsize = AtomicIsize::new(0);

/// Explorer's own taskband window (the target before we took over), if any.
fn explorer_taskband() -> Option<HWND> {
    let real = explorer_tray()?;
    let h = unsafe { GetPropW(real, w!("TaskbandHWND")) };
    let h = HWND(h.0);
    let ours = TASKBAND.load(Ordering::Relaxed);
    (!h.is_invalid() && h.0 as isize != ours).then_some(h)
}

unsafe extern "system" fn taskband_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("taskband", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    if (TB_FIRST..=TB_LAST).contains(&msg) {
        if let Some(dir) = dump_dir() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{dir}/tray.log")) {
                let mut pid = 0u32;
                GetWindowThreadProcessId(HWND(wp.0 as *mut _), Some(&mut pid));
                let _ = writeln!(f, "taskband WM_USER+{} hwnd={:x} lparam={:x} exe={}", msg - WM_USER, wp.0, lp.0, util_exe_name(pid));
            }
        }
        let target = HWND(wp.0 as *mut _);
        match msg {
            TB_OVERLAY_ICON => {
                // Copy the icon now: the app may destroy it as soon as the call returns.
                let icon = if lp.0 != 0 { icons::hicon_to_pixmap(HICON(lp.0 as *mut _)) } else { None };
                if crate::attention::set_overlay(target, icon) {
                    crate::dock::request_redraw();
                }
            }
            TB_PROGRESS_VALUE => {
                if crate::attention::set_progress_value(target, lp.0 as u32) {
                    crate::dock::request_redraw();
                }
            }
            TB_PROGRESS_STATE => {
                if crate::attention::set_progress_state(target, lp.0 as u32) {
                    crate::dock::request_redraw();
                }
            }
            _ => {}
        }
        // Keep Explorer's hidden taskbar in sync, so it is right again when Glasspier exits.
        if let Some(real) = explorer_taskband() {
            if msg == TB_PROGRESS_VALUE || msg == TB_PROGRESS_STATE {
                let _ = PostMessageW(Some(real), msg, wp, lp);
                return LRESULT(0);
            }
            let mut res: usize = 0;
            if SendMessageTimeoutW(real, msg, wp, lp, SMTO_ABORTIFHUNG, 150, Some(&mut res)).0 != 0 {
                return LRESULT(res as isize);
            }
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn start_taskband(tray: HWND) {
    unsafe {
        util::register_class(w!("WinDock.Taskband"), Some(taskband_proc));
        let Ok(h) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("WinDock.Taskband"),
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(util::hinstance()),
            None,
        ) else {
            return;
        };
        TASKBAND.store(h.0 as isize, Ordering::Relaxed);
        let msgs: Vec<u32> = (TB_FIRST..=TB_LAST).collect();
        crate::elevation::allow_messages(h, &msgs);
        let _ = SetPropW(tray, w!("TaskbandHWND"), Some(HANDLE(h.0)));
    }
}

/// Ask a window to re-send its taskbar state (overlay badge…) as it does when its
/// taskbar button is created, so that Glasspier learns badges set before it started.
pub fn request_button_state(h: HWND) {
    if TASKBAND.load(Ordering::Relaxed) == 0 {
        return;
    }
    static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let m = *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) });
    unsafe {
        let _ = SendNotifyMessageW(h, m, WPARAM(0), LPARAM(0));
    }
}

pub fn start(hidden_exes: &[String], overflow_exes: &[String]) {
    HIDDEN_EXES.with(|h| *h.borrow_mut() = hidden_exes.iter().map(|s| s.to_lowercase()).collect());
    OVERFLOW_EXES.with(|o| *o.borrow_mut() = overflow_exes.iter().map(|s| s.to_lowercase()).collect());
    unsafe {
        util::register_class(w!("WinDock.TrayCore"), Some(core_proc));
        if let Ok(core) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("WinDock.TrayCore"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(util::hinstance()),
            None,
        ) {
            CORE.store(core.0 as isize, Ordering::Relaxed);
            SetTimer(Some(core), T_PRUNE, 5000, None);
        }
    }
    let (tx, rx) = mpsc::channel::<isize>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    if std::thread::Builder::new().name("tray".into()).spawn(move || run_tray_thread(tx, go_rx)).is_err() {
        return;
    }
    // (the tray thread does not call into this thread before it has sent its window)
    let Ok(h) = rx.recv_timeout(std::time::Duration::from_secs(3)) else { return };
    if h != 0 {
        start_taskband(HWND(h as *mut _));
    }
    let _ = go_tx.send(());
}

fn run_tray_thread(tx: mpsc::Sender<isize>, go: mpsc::Receiver<()>) {
    unsafe {
        util::register_class(w!("Shell_TrayWnd"), Some(tray_proc));
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("Shell_TrayWnd"),
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(util::hinstance()),
            None,
        ) else {
            let _ = tx.send(0);
            return;
        };
        FAKE_TRAY.store(hwnd.0 as isize, Ordering::Relaxed);
        // When Glasspier runs as administrator, normal apps must still be able to reach us.
        crate::elevation::allow_messages(hwnd, &[WM_COPYDATA, WM_SYSCOMMAND, WM_COMMAND, WM_HOTKEY, crate::taskbar_created_msg()]);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        SetTimer(Some(hwnd), T_FIRST, 2000, None);
        SetTimer(Some(hwnd), T_WATCH, watch_ms(false), None);
        let _ = tx.send(hwnd.0 as isize);
        // the UI thread sets up the taskband first
        let _ = go.recv_timeout(std::time::Duration::from_secs(3));
        // Ask every running app to (re-)add its notification icons.
        broadcast_taskbar_created(crate::taskbar_created_msg());
        // once more a bit later, for apps that were busy the first time
        REBROADCASTS_LEFT.store(1, Ordering::Relaxed);
        SetTimer(Some(hwnd), T_REBROADCAST, 3000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn clear_icons() {
    ICONS.with(|c| {
        if let Ok(mut v) = c.try_borrow_mut() {
            v.clear();
        }
    });
}

pub fn stop() {
    let h = fake_tray();
    clear_icons();
    if !h.is_invalid() {
        unsafe {
            let _ = RemovePropW(h, w!("TaskbandHWND"));
            let tb = TASKBAND.swap(0, Ordering::Relaxed);
            if tb != 0 {
                let _ = DestroyWindow(HWND(tb as *mut _));
            }
            // closed on its own thread; icon calls it forwards here meanwhile still get answers
            let _ = SendMessageTimeoutW(h, WM_CLOSE, WPARAM(0), LPARAM(0), SMTO_NORMAL, 2000, None);
        }
        FAKE_TRAY.store(0, Ordering::Relaxed);
        let core = CORE.swap(0, Ordering::Relaxed);
        if core != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(core as *mut _));
            }
        }
        calls().waiting.clear();
        // Make apps re-register with Explorer in case it missed anything.
        broadcast_taskbar_created(crate::taskbar_created_msg());
    }
}

/// Change which programs' icons are hidden or placed in the overflow drawer, and repaint the menu bar.
pub fn set_filters(hidden_exes: &[String], overflow_exes: &[String]) {
    HIDDEN_EXES.with(|h| *h.borrow_mut() = hidden_exes.iter().map(|s| s.to_lowercase()).collect());
    OVERFLOW_EXES.with(|o| *o.borrow_mut() = overflow_exes.iter().map(|s| s.to_lowercase()).collect());
    crate::menubar::request_tray_refresh();
}

/// Move a tray icon's exe between the main Menu Bar and the overflow drawer (`⌄`), persisting to `config.toml`.
pub fn toggle_overflow_for_key(key: TrayKey) {
    let Some(exe) = exe_for_key(key) else { return };
    if exe.is_empty() {
        return;
    }
    let cfg = crate::config::update(|c| {
        c.tray_hidden.retain(|h| !h.eq_ignore_ascii_case(&exe));
        if let Some(i) = c.tray_overflow.iter().position(|o| o.eq_ignore_ascii_case(&exe)) {
            c.tray_overflow.remove(i);
        } else {
            c.tray_overflow.push(exe);
        }
    });
    set_filters(&cfg.tray_hidden, &cfg.tray_overflow);
    crate::settings::refresh_lists();
}

pub fn exe_for_key(key: TrayKey) -> Option<String> {
    ICONS.with(|c| {
        c.try_borrow()
            .ok()?
            .iter()
            .find(|t| TrayKey { hwnd: t.hwnd, uid: t.uid, guid: t.guid } == key)
            .map(|t| t.exe.clone())
    })
}

pub fn is_running() -> bool {
    !fake_tray().is_invalid()
}

/// One entry per program that has a tray icon (for the settings window): (exe, tooltip, icon).
pub fn programs() -> Vec<(String, String, Option<Rc<Pixmap>>)> {
    ICONS.with(|c| {
        let Ok(v) = c.try_borrow() else { return vec![] };
        let mut out: Vec<(String, String, Option<Rc<Pixmap>>)> = vec![];
        for t in v.iter().filter(|t| !t.exe.is_empty() && t.icon.is_some()) {
            let tip = t.tip.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            match out.iter_mut().find(|(e, _, _)| *e == t.exe) {
                // another icon of the same program may say more than the first one did
                Some(o) if !tip.is_empty() && o.1 == t.name => o.1 = tip.to_string(),
                Some(_) => {}
                None => out.push((t.exe.clone(), label(tip, &t.name).to_string(), t.icon.clone())),
            }
        }
        out
    })
}

fn filtered_icons(want: TrayPlacement) -> Vec<(TrayKey, Option<Rc<Pixmap>>, String)> {
    if !is_running() {
        return vec![];
    }
    let hidden = HIDDEN_EXES.with(|h| h.borrow().clone());
    let overflow = OVERFLOW_EXES.with(|o| o.borrow().clone());
    ICONS.with(|c| {
        c.try_borrow()
            .map(|v| {
                let mut shown: Vec<&TrayIcon> = v
                    .iter()
                    .filter(|t| {
                        !t.hidden
                            && t.icon.is_some()
                            && classify_exe(&t.exe, &hidden, &overflow) == want
                    })
                    .collect();
                ORDER.with(|o| {
                    let order = o.borrow();
                    if !order.is_empty() {
                        shown.sort_by_key(|t| order_rank(&t.exe, &order));
                    }
                });
                shown
                    .into_iter()
                    .map(|t| (TrayKey { hwnd: t.hwnd, uid: t.uid, guid: t.guid }, t.icon.clone(), t.tip.clone()))
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Snapshot of the icons shown directly on the Menu Bar: (key, icon, tooltip).
pub fn visible() -> Vec<(TrayKey, Option<Rc<Pixmap>>, String)> {
    filtered_icons(TrayPlacement::Show)
}

/// Snapshot of the icons placed in the collapsible overflow shelf (`⌄`): (key, icon, tooltip).
pub fn overflow() -> Vec<(TrayKey, Option<Rc<Pixmap>>, String)> {
    filtered_icons(TrayPlacement::Overflow)
}

/// Count of overflow tray icons without allocating or cloning pixmap/tooltip vectors.
pub fn overflow_count() -> usize {
    if !is_running() {
        return 0;
    }
    HIDDEN_EXES.with(|h| {
        let hidden = h.borrow();
        OVERFLOW_EXES.with(|o| {
            let overflow = o.borrow();
            ICONS.with(|c| {
                c.try_borrow()
                    .map(|v| {
                        v.iter()
                            .filter(|t| {
                                !t.hidden
                                    && t.icon.is_some()
                                    && classify_exe(&t.exe, &hidden, &overflow) == TrayPlacement::Overflow
                            })
                            .count()
                    })
                    .unwrap_or(0)
            })
        })
    })
}

/// Latest tooltip text for a tray icon, or its program's name when it has none (queried lazily on
/// hover so `NIF_TIP` ticks never force bar repaints).
pub fn tip_for(key: TrayKey) -> String {
    ICONS.with(|c| {
        c.try_borrow()
            .ok()
            .and_then(|v| {
                v.iter()
                    .find(|t| TrayKey { hwnd: t.hwnd, uid: t.uid, guid: t.guid } == key)
                    .map(|t| label(&t.tip, &t.name).to_string())
            })
            .unwrap_or_default()
    })
}

#[derive(Clone, Copy)]
pub enum Click {
    Left,
    Right,
    Double,
}

fn makelong(lo: u32, hi: u32) -> usize {
    ((lo & 0xFFFF) | ((hi & 0xFFFF) << 16)) as usize
}

fn click_messages(kind: Click, version: u32) -> &'static [u32] {
    match (kind, version >= 3) {
        (Click::Left, false) => &[WM_LBUTTONDOWN, WM_LBUTTONUP],
        (Click::Left, true) => &[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
        (Click::Double, _) => &[WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        (Click::Right, false) => &[WM_RBUTTONDOWN, WM_RBUTTONUP],
        (Click::Right, true) => &[WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU],
    }
}

fn click_params(version: u32, uid: u32, msg: u32, anchor: POINT) -> (usize, isize) {
    if version >= 4 {
        (makelong(anchor.x as u32, anchor.y as u32), makelong(msg, uid) as isize)
    } else {
        (uid as usize, msg as isize)
    }
}

/// Deliver a mouse click to the app that owns the icon, the same way Explorer does.
pub fn click(key: TrayKey, kind: Click, anchor: POINT) {
    let found = ICONS.with(|c| {
        c.borrow().iter().find(|t| TrayKey { hwnd: t.hwnd, uid: t.uid, guid: t.guid } == key).map(|t| (t.hwnd, t.uid, t.callback, t.version))
    });
    let Some((hwnd, uid, callback, version)) = found else { return };
    let h = HWND(hwnd as usize as *mut _);
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        for &m in click_messages(kind, version) {
            let (wp, lp) = click_params(version, uid, m, anchor);
            let _ = SendNotifyMessageW(h, callback, WPARAM(wp), LPARAM(lp));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn icons_given_to_explorer_while_it_was_lent_first_place_are_asked_for_again() {
        // (no window of ours: only the bookkeeping)
        LENT.store(true, Ordering::Release);
        PASSED_BY_EXPLORER.store(false, Ordering::Relaxed);
        take_back_first_place(HWND::default());
        assert!(!LENT.load(Ordering::Acquire));
        // as after Explorer came first by itself: asked once we are first, a second after the last time
        let passed = PASSED_BY_EXPLORER.swap(false, Ordering::Relaxed);
        assert_eq!(re_add_icons_now(passed, false, 300), (false, true));
        assert_eq!(re_add_icons_now(passed, false, 1200), (true, false));
    }

    #[test]
    fn an_icon_handle_already_read_is_not_read_again() {
        // apps resend the same icon several times a second (e.g. to update the tooltip);
        // an HICON never changes, so only a new handle needs its pixels read
        assert!(super::icon_needs_reading(0, 5, false), "first icon");
        assert!(!super::icon_needs_reading(5, 5, true), "same handle again");
        assert!(super::icon_needs_reading(5, 6, true), "new handle");
        assert!(super::icon_needs_reading(5, 5, false), "reading it failed last time");
    }

    #[test]
    fn tray_icons_are_asked_for_again_once_we_are_first_after_explorer_was() {
        // Explorer's taskbar first now: don't ask yet (the icons would go to Explorer again)
        assert_eq!(re_add_icons_now(false, true, 5000), (false, true));
        assert_eq!(re_add_icons_now(true, true, 5000), (false, true));
        // first again after Explorer was: ask once
        assert_eq!(re_add_icons_now(true, false, 5000), (true, false));
        // always first: never ask
        assert_eq!(re_add_icons_now(false, false, 5000), (false, false));
        // asked a moment ago (Explorer's keeps coming first): a little later, not never
        assert_eq!(re_add_icons_now(true, false, 300), (false, true));
    }

    #[test]
    fn an_app_opened_while_explorers_taskbar_was_first_shows_its_icon_soon() {
        // Explorer's taskbar comes first right after a look, the app adds its icon at once: the
        // time until the apps are asked for their icons again.
        let (mut t, mut passed, mut first) = (0, false, true);
        loop {
            t += watch_ms(passed);
            let (ask, now) = re_add_icons_now(passed, first, 60_000);
            (passed, first) = (now, false); // (the look put ours first again)
            if ask {
                break;
            }
        }
        assert!(t <= 400, "{t} ms");
    }

    #[test]
    fn an_ended_apps_icon_goes_as_soon_as_its_window_does() {
        let window = || unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap()
        };
        let destroyed = |h: HWND| unsafe {
            crate::dock::win_event(Default::default(), EVENT_OBJECT_DESTROY, h, OBJID_WINDOW.0, 0, 0, 0)
        };
        let (ended, other) = (window(), window());
        for h in [ended, other] {
            let mut nid: NotifyIconData32 = unsafe { std::mem::zeroed() };
            (nid.hwnd, nid.uid) = (h.0 as usize as u32, 1);
            handle(NIM_ADD, &nid, false);
        }
        let shown = || ICONS.with(|c| c.borrow().iter().map(|t| t.hwnd).collect::<Vec<_>>());
        destroyed(ended); // still there: not its end
        assert_eq!(shown().len(), 2);
        unsafe { DestroyWindow(ended).unwrap() };
        destroyed(ended);
        assert_eq!(shown(), [other.0 as usize as u32]);
        unsafe { DestroyWindow(other).unwrap() };
        clear_icons();
    }

    #[test]
    fn dragging_a_tray_icon_saves_the_shown_order_with_it_moved() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let shown = v(&["a.exe", "B.exe", "c.exe", "d.exe"]);
        // a to the gap before d
        assert_eq!(super::reordered(&shown, 0, 3, &[]), v(&["b.exe", "c.exe", "a.exe", "d.exe"]));
        // d to the far left, c past the end
        assert_eq!(super::reordered(&shown, 3, 0, &[]), v(&["d.exe", "a.exe", "b.exe", "c.exe"]));
        assert_eq!(super::reordered(&shown, 2, 4, &[]), v(&["a.exe", "b.exe", "d.exe", "c.exe"]));
        // programs saved but not shown now stay in the list; one program's icons move together
        let two = v(&["a.exe", "x.exe", "x.exe", "b.exe"]);
        assert_eq!(super::reordered(&two, 3, 0, &v(&["gone.exe", "a.exe"])), v(&["b.exe", "a.exe", "x.exe", "gone.exe"]));
    }

    #[test]
    fn an_icon_dragged_in_from_the_drawer_lands_in_the_gap() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // shown a b c, the drawer's z appended last and dropped before b
        let exes = v(&["a.exe", "b.exe", "c.exe", "z.exe"]);
        assert_eq!(super::reordered(&exes, 3, 1, &[]), v(&["a.exe", "z.exe", "b.exe", "c.exe"]));
        assert_eq!(super::reordered(&exes, 3, 3, &[]), v(&["a.exe", "b.exe", "c.exe", "z.exe"]));
    }

    #[test]
    fn the_focus_waits_until_explorer_has_put_every_window_back() {
        use super::refocus_ready;
        assert!(!refocus_ready(true, 3, 3), "the window is not back yet");
        assert!(!refocus_ready(false, 5, u32::MAX), "first poll: nothing to compare with");
        assert!(!refocus_ready(false, 4, 6), "windows are still coming back");
        assert!(refocus_ready(false, 4, 4));
    }

    #[test]
    fn the_desktop_and_taskbars_count_as_showing_the_desktop() {
        for c in ["Progman", "WorkerW", "Shell_TrayWnd", "XamlExplorerHostIslandWindow"] {
            assert!(super::is_desktop_class(c), "{c}");
        }
        assert!(!super::is_desktop_class("Chrome_WidgetWin_1"));
        assert!(!super::is_desktop_class("CabinetWClass"));
    }

    #[test]
    fn programs_not_in_the_tray_order_come_first_and_keep_their_place() {
        let order = vec!["b.exe".to_string(), "a.exe".to_string()];
        let mut exes = vec!["a.exe", "new2.exe", "B.EXE", "new1.exe", "a.exe"];
        exes.sort_by_key(|e| super::order_rank(e, &order));
        assert_eq!(exes, ["new2.exe", "new1.exe", "B.EXE", "a.exe", "a.exe"]);
    }

    use super::*;

    #[test]
    fn an_icon_taken_away_and_given_again_when_asked_for_keeps_its_place() {
        let call = |msg, uid, asked| handle(msg, &icon_call(msg, uid, HICON::default()).nid, asked);
        let shown = || ICONS.with(|c| c.borrow().iter().map(|t| t.uid).collect::<Vec<_>>());
        for uid in [1, 2, 3] {
            call(NIM_ADD, uid, false);
        }
        // Chromium apps answer the question for their icons with a delete and an add
        assert!(!call(NIM_DELETE, 1, true), "nothing to redraw");
        assert_eq!(shown(), [1, 2, 3]);
        assert!(apply_icon_call(&icon_call(NIM_MODIFY, 1, HICON::default())), "changing it fails until it is added");
        assert!(!call(NIM_ADD, 1, true), "nothing to redraw");
        assert!(!apply_icon_call(&icon_call(NIM_MODIFY, 1, HICON::default())));
        // one that is not given again goes
        call(NIM_DELETE, 2, true);
        assert!(drop_leaving());
        assert_eq!(shown(), [1, 3]);
        assert!(!drop_leaving());
        // and at any other time it goes at once
        assert!(call(NIM_DELETE, 3, false));
        assert_eq!(shown(), [1]);
        clear_icons();
    }

    #[test]
    fn an_icon_without_a_tooltip_is_named_by_its_program() {
        // (Windows Security's icon, for one, often comes with no tooltip at first)
        let ours = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap()
        };
        let icon = unsafe { CopyIcon(LoadIconW(None, IDI_WARNING).unwrap()).unwrap() };
        let mut call = icon_call(NIM_ADD, 41, icon);
        call.nid.hwnd = ours.0 as usize as u32;
        handle(NIM_ADD, &call.nid, false);
        unsafe {
            let _ = DestroyIcon(icon);
            let _ = DestroyWindow(ours);
        }
        let exe = util_exe_name(std::process::id());
        let listed = programs().into_iter().find(|(e, _, _)| *e == exe).map(|(_, name, _)| name);
        let key = TrayKey { hwnd: call.nid.hwnd, uid: 41, guid: None };
        let hover = tip_for(key);
        clear_icons();
        assert_eq!(listed.as_deref(), Some("Glasspier"), "the program's own name, not {exe}");
        assert_eq!(hover, "Glasspier");
    }

    #[test]
    fn clear_icons_drops_cached_entries() {
        ICONS.with(|c| {
            c.borrow_mut().push(TrayIcon {
                hwnd: 1,
                uid: 1,
                guid: None,
                callback: 0,
                version: 0,
                tip: "stale".into(),
                hidden: false,
                icon: None,
                hicon: 0,
                exe: "stale.exe".into(),
                name: "Stale".into(),
                leaving: false,
            });
        });
        clear_icons();
        assert_eq!(ICONS.with(|c| c.borrow().len()), 0);
    }

    #[test]
    fn double_click_messages_send_dblclk_and_up_without_extra_select() {
        assert_eq!(click_messages(Click::Double, 0), &[WM_LBUTTONDBLCLK, WM_LBUTTONUP]);
        assert_eq!(click_messages(Click::Double, 4), &[WM_LBUTTONDBLCLK, WM_LBUTTONUP]);
        assert_eq!(click_messages(Click::Left, 0), &[WM_LBUTTONDOWN, WM_LBUTTONUP]);
        assert_eq!(click_messages(Click::Left, 3), &[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT]);
        assert_eq!(click_messages(Click::Right, 4), &[WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU]);
    }

    #[test]
    fn click_params_encode_legacy_and_v4_formats() {
        let pt = POINT { x: 1200, y: 28 };
        assert_eq!(click_params(0, 7, WM_LBUTTONDBLCLK, pt), (7, WM_LBUTTONDBLCLK as isize));
        assert_eq!(
            click_params(4, 7, WM_LBUTTONDBLCLK, pt),
            (makelong(1200, 28), makelong(WM_LBUTTONDBLCLK, 7) as isize)
        );
    }

    #[test]
    fn a_new_explorer_taskbar_window_means_explorer_restarted() {
        assert!(explorer_restarted(0x10, 0x20));
        assert!(!explorer_restarted(0x10, 0x10), "same taskbar");
        assert!(!explorer_restarted(0, 0x20), "first sighting at start");
        assert!(!explorer_restarted(0x10, 0), "Explorer gone, not back yet");
    }

    #[test]
    fn an_explorer_restart_is_passed_on_to_the_dock_and_menu_bars() {
        // an elevated Glasspier's bars can miss Explorer's own TaskbarCreated
        assert!(relays_explorer_restart("WinDock.Dock"));
        assert!(relays_explorer_restart("WinDock.MenuBar"));
        assert!(!relays_explorer_restart("WinDock.Preview"));
        assert!(!relays_explorer_restart("Shell_TrayWnd"));
    }

    #[test]
    fn our_bars_reach_explorers_taskbar_directly_only_while_it_answers() {
        // forwarded through our tray, Explorer answers but leaves the work area as it was
        assert!(lend_first_place(true, true));
        assert!(!lend_first_place(false, true), "Explorer's is first already");
        assert!(!lend_first_place(true, false), "a hung Explorer would block the bars");
    }

    #[test]
    fn our_own_app_bar_calls_wait_longer_for_explorer_than_other_apps() {
        // an app's call is capped so App -> Glasspier -> Explorer -> App never deadlocks for long;
        // our bars' own calls can wait for a busy, just restarted Explorer
        assert_eq!(forward_timeout_ms(false), SYNC_FORWARD_TIMEOUT_MS);
        assert_eq!(forward_timeout_ms(true), 3000);
    }

    #[test]
    fn copydata_forwarding_is_async_for_notify_icon_and_bounded_otherwise() {
        assert!(should_forward_copydata_async(1));
        assert!(!should_forward_copydata_async(0));
        assert!(!should_forward_copydata_async(3));
        assert!(SYNC_FORWARD_TIMEOUT_MS <= 300);
    }

    #[test]
    fn classify_exe_separates_show_overflow_and_hidden_case_insensitively() {
        let hidden = vec!["OneDrive.exe".to_string()];
        let overflow = vec!["googledrivefs.exe".to_string(), "onedrive.exe".to_string()];
        assert_eq!(classify_exe("zalo.exe", &hidden, &overflow), TrayPlacement::Show);
        assert_eq!(classify_exe("GoogleDriveFS.exe", &hidden, &overflow), TrayPlacement::Overflow);
        // Hidden takes priority over overflow
        assert_eq!(classify_exe("onedrive.exe", &hidden, &overflow), TrayPlacement::Hidden);
    }

    #[test]
    fn tray_pixmap_dedupe_and_downscale_cap_oversized_icons() {
        let mut a = Pixmap::new(32, 32).unwrap();
        let mut b = Pixmap::new(32, 32).unwrap();
        a.data_mut()[0..4].copy_from_slice(&[10, 20, 30, 255]);
        b.data_mut()[0..4].copy_from_slice(&[10, 20, 30, 255]);
        assert!(pixmap_pixels_equal(None, None));
        assert!(pixmap_pixels_equal(Some(&a), Some(&b)));
        assert!(!pixmap_pixels_equal(Some(&a), None));

        b.data_mut()[0] = 99;
        assert!(!pixmap_pixels_equal(Some(&a), Some(&b)));

        let small = normalize_tray_pixmap(a);
        assert_eq!((small.width(), small.height()), (32, 32));

        let big = Pixmap::new(128, 128).unwrap();
        let shrunk = normalize_tray_pixmap(big);
        assert_eq!((shrunk.width(), shrunk.height()), (MAX_TRAY_ICON_PX, MAX_TRAY_ICON_PX));
    }

    fn icon_call(message: u32, uid: u32, hicon: HICON) -> ShellTrayData {
        let mut d: ShellTrayData = unsafe { std::mem::zeroed() };
        (d.signature, d.message) = (TRAY_SIGNATURE, message);
        (d.nid.hwnd, d.nid.uid, d.nid.flags, d.nid.hicon) = (0x7fff_fff0, uid, NIF_ICON, hicon.0 as usize as u32);
        d
    }

    /// (the calls wait in one list: one such test at a time)
    static ONE_UI: Mutex<()> = Mutex::new(());

    /// A UI thread that is busy until it is told (`send`), then free for 400 ms; it ends with the
    /// icons it knows.
    fn busy_ui() -> (HWND, mpsc::Sender<()>, std::thread::JoinHandle<Vec<(u32, bool)>>) {
        use std::time::{Duration, Instant};
        let (tx, rx) = mpsc::channel::<isize>();
        let (free_tx, free) = mpsc::channel::<()>();
        let ui = std::thread::spawn(move || unsafe {
            util::register_class(w!("WinDock.TrayCoreTest"), Some(core_proc));
            let class = w!("WinDock.TrayCoreTest");
            let core = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap();
            tx.send(core.0 as isize).unwrap();
            free.recv().unwrap(); // busy until then
            let (start, mut msg) = (Instant::now(), MSG::default());
            while start.elapsed() < Duration::from_millis(400) {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let icons: Vec<(u32, bool)> = ICONS.with(|c| c.borrow().iter().map(|t| (t.uid, t.icon.is_some())).collect());
            let _ = DestroyWindow(core);
            icons
        });
        (HWND(rx.recv().unwrap() as *mut _), free_tx, ui)
    }

    #[test]
    fn every_app_that_changes_an_unknown_icon_is_told_so_when_several_do_at_once() {
        let _one = ONE_UI.lock().unwrap_or_else(|e| e.into_inner());
        let (core, free, ui) = busy_ui();
        // as at the start, when all apps are asked for their icons while the bars are being made
        let at = core.0 as isize;
        let apps: Vec<_> = [11, 12, 13]
            .map(|uid| std::thread::spawn(move || give_to_core(HWND(at as *mut _), icon_call(NIM_MODIFY, uid, HICON::default()), 2000)))
            .into();
        while calls().waiting.len() < 3 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        free.send(()).unwrap();
        // (an app told that its icon is known does not add it, and it is missing)
        let unknown: Vec<bool> = apps.into_iter().map(|a| a.join().unwrap()).collect();
        assert_eq!(unknown, [true, true, true]);
        ui.join().unwrap();
    }

    #[test]
    fn icon_calls_made_while_the_ui_is_busy_are_applied_when_it_is_free() {
        let _one = ONE_UI.lock().unwrap_or_else(|e| e.into_inner());
        let (core, free_tx, ui) = busy_ui();
        let call = icon_call;
        // the app may destroy its icon as soon as its call returns
        let icon = unsafe { CopyIcon(LoadIconW(None, IDI_WARNING).unwrap()).unwrap() };
        assert!(!give_to_core(core, call(NIM_ADD, 1, icon), 50));
        unsafe { DestroyIcon(icon).unwrap() };
        for (message, uid) in [(NIM_ADD, 2), (NIM_ADD, 3), (NIM_DELETE, 2)] {
            assert!(!give_to_core(core, call(message, uid, HICON::default()), 50));
        }
        free_tx.send(()).unwrap();
        // once it is free it answers as ever
        assert!(give_to_core(core, call(NIM_MODIFY, 9, HICON::default()), 2000), "an icon never added");
        assert!(!give_to_core(core, call(NIM_MODIFY, 3, HICON::default()), 2000));
        assert_eq!(ui.join().unwrap(), [(1, true), (3, false)]);
    }
}
