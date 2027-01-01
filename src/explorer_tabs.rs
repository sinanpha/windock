//! Single-window tabbed File Explorer mode (browser-like behavior for Windows 11).
//!
//! When enabled, Glasspier watches for newly shown `CabinetWClass` windows on a dedicated STA
//! worker thread using `SetWinEventHook` (zero DLL injection into `explorer.exe`). Whenever
//! a second File Explorer window opens, Glasspier reads its folder PIDL (and optional `/select`
//! item) through COM `IShellWindows`, opens a new tab in the primary File Explorer window via
//! `WM_COMMAND 0xA21B` (with `Ctrl+T` fallback), navigates that new tab to the exact PIDL via
//! `IShellBrowser::BrowseObject`, and closes the redundant window.
//!
//! Holding `Shift` or dragging a tab out (`VK_LBUTTON` pressed) bypasses merging so users can
//! still detach a window intentionally when needed.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::{InitVariantFromBuffer, VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util;

const WM_MERGE_WINDOW: u32 = WM_APP + 50;
const WM_MERGE_ALL: u32 = WM_APP + 51;
const WM_SYNC_TABS: u32 = WM_APP + 52;
const WM_FG_CHANGED: u32 = WM_APP + 53;
/// Undocumented Windows 11 File Explorer `WM_COMMAND` sent to `ShellTabWindowClass` to open a new tab.
const CMD_NEW_TAB: usize = 0xA21B;
const TAB_LOSS_WINDOW: Duration = Duration::from_millis(1600);

const WORKER_STOPPED: u8 = 0;
const WORKER_STARTING: u8 = 1;
const WORKER_RUNNING: u8 = 2;

static WORKER_STATE: AtomicU8 = AtomicU8::new(WORKER_STOPPED);
static WORKER_TID: AtomicU32 = AtomicU32::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
static MERGE_ON_START: AtomicBool = AtomicBool::new(false);
static SYNC_PENDING: AtomicBool = AtomicBool::new(false);
static FG_IS_CABINET: AtomicBool = AtomicBool::new(false);
/// Until when Glasspier leaves File Explorer's windows alone (no COM calls into them): a window a
/// tab was just dragged out into is still being built, and calls into it only slow it down.
static QUIET_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

fn keep_quiet_for(d: Duration) {
    if let Ok(mut q) = QUIET_UNTIL.lock() {
        *q = Some(Instant::now() + d);
    }
    // Catch up on the tab lists once the quiet time is over.
    let tid = WORKER_TID.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        std::thread::sleep(d + Duration::from_millis(20));
        if tid != 0 {
            post_sync_tabs(tid);
        }
    });
}

fn is_quiet() -> bool {
    QUIET_UNTIL.lock().ok().and_then(|q| *q).is_some_and(|t| Instant::now() < t)
}

/// When Glasspier itself last opened something (an app, a file, a folder).
static OWN_LAUNCH: Mutex<Option<Instant>> = Mutex::new(None);

/// Glasspier is about to open something. Its Dock and menu bar never take the foreground, so a
/// File Explorer window that was in front stays in front, and the window a folder opens in must
/// not be taken for a tab dragged out of it.
pub fn note_own_launch() {
    if let Ok(mut t) = OWN_LAUNCH.lock() {
        *t = Some(Instant::now());
    }
}

fn launched_by_glasspier_recently() -> bool {
    OWN_LAUNCH
        .lock()
        .ok()
        .and_then(|t| *t)
        .is_some_and(|t| t.elapsed() <= Duration::from_secs(4))
}
static SHELL_PID: AtomicU32 = AtomicU32::new(0);
static CABINET_PID: AtomicU32 = AtomicU32::new(0);
static SUPPRESSOR: OnceLock<Mutex<RecentSuppressor>> = OnceLock::new();
static DETACHED: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
static TRACKER: OnceLock<Mutex<TabTracker>> = OnceLock::new();

const CABINET_CLASS_W: &[u16] = &[
    b'C' as u16, b'a' as u16, b'b' as u16, b'i' as u16, b'n' as u16, b'e' as u16, b't' as u16,
    b'W' as u16, b'C' as u16, b'l' as u16, b'a' as u16, b's' as u16, b's' as u16,
];
const SHELL_TAB_CLASS_W: &[u16] = &[
    b'S' as u16, b'h' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'T' as u16, b'a' as u16,
    b'b' as u16, b'W' as u16, b'i' as u16, b'n' as u16, b'd' as u16, b'o' as u16, b'w' as u16,
    b'C' as u16, b'l' as u16, b'a' as u16, b's' as u16, b's' as u16,
];
const XAML_ISLAND_WINUI3_W: &[u16] = &[
    b'M' as u16, b'i' as u16, b'c' as u16, b'r' as u16, b'o' as u16, b's' as u16, b'o' as u16,
    b'f' as u16, b't' as u16, b'.' as u16, b'U' as u16, b'I' as u16, b'.' as u16, b'C' as u16,
    b'o' as u16, b'n' as u16, b't' as u16, b'e' as u16, b'n' as u16, b't' as u16, b'.' as u16,
    b'D' as u16, b'e' as u16, b's' as u16, b'k' as u16, b't' as u16, b'o' as u16, b'p' as u16,
    b'C' as u16, b'h' as u16, b'i' as u16, b'l' as u16, b'd' as u16, b'S' as u16, b'i' as u16,
    b't' as u16, b'e' as u16, b'B' as u16, b'r' as u16, b'i' as u16, b'd' as u16, b'g' as u16,
    b'e' as u16,
];
const XAML_ISLAND_UWP_W: &[u16] = &[
    b'W' as u16, b'i' as u16, b'n' as u16, b'd' as u16, b'o' as u16, b'w' as u16, b's' as u16,
    b'.' as u16, b'U' as u16, b'I' as u16, b'.' as u16, b'C' as u16, b'o' as u16, b'm' as u16,
    b'p' as u16, b'o' as u16, b's' as u16, b'i' as u16, b't' as u16, b'i' as u16, b'o' as u16,
    b'n' as u16, b'.' as u16, b'D' as u16, b'e' as u16, b's' as u16, b'k' as u16, b't' as u16,
    b'o' as u16, b'p' as u16, b'W' as u16, b'i' as u16, b'n' as u16, b'd' as u16, b'o' as u16,
    b'w' as u16, b'C' as u16, b'o' as u16, b'n' as u16, b't' as u16, b'e' as u16, b'n' as u16,
    b't' as u16, b'B' as u16, b'r' as u16, b'i' as u16, b'd' as u16, b'g' as u16, b'e' as u16,
];

/// Zero-allocation stack UTF-16 class name check for high-frequency WinEvent/Enum callbacks.
fn is_class_w(h: HWND, want: &[u16]) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
    n == want.len() && &buf[..n] == want
}

/// The File Explorer window `h` belongs to (itself, its root, or its root owner), else `h`.
fn explorer_window_of(h: HWND) -> HWND {
    unsafe {
        for top in [GetAncestor(h, GA_ROOT), GetAncestor(h, GA_ROOTOWNER)] {
            if !top.is_invalid() && is_class_w(top, CABINET_CLASS_W) {
                return top;
            }
        }
    }
    h
}

fn post_sync_tabs(tid: u32) {
    if !SYNC_PENDING.swap(true, Ordering::AcqRel)
        && unsafe { PostThreadMessageW(tid, WM_SYNC_TABS, WPARAM(0), LPARAM(0)) }.is_err()
    {
        // The worker is gone: nobody would clear the flag, and tabs would never sync again.
        SYNC_PENDING.store(false, Ordering::Release);
    }
}

fn is_tracked_explorer_pid(pid: u32, shell_pid: u32, cabinet_pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if shell_pid == 0 && cabinet_pid == 0 {
        return true;
    }
    pid == shell_pid || pid == cabinet_pid
}

/// Only wake the Explorer STA worker on `EVENT_SYSTEM_FOREGROUND` when entering or leaving a
/// `CabinetWClass` window (skipping all non-Explorer -> non-Explorer app switches).
fn should_forward_fg_to_explorer_worker(is_cabinet: bool, was_cabinet: bool) -> bool {
    is_cabinet || was_cabinet
}

/// Processes whose title changes the worker watches: Explorer's (the shell's and, with folders
/// in a separate process, that one), not every app on the system. 0 = all, until Explorer is known.
fn name_hook_pids(shell_pid: u32, cabinet_pid: u32) -> Vec<u32> {
    match (shell_pid, cabinet_pid) {
        (0, 0) => vec![0],
        (a, b) if a == b || b == 0 => vec![a],
        (0, b) => vec![b],
        (a, b) => vec![a, b],
    }
}

thread_local! {
    /// Title-change hooks of the worker thread, one per watched process.
    static NAME_HOOKS: std::cell::RefCell<Vec<(u32, HWINEVENTHOOK)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// (Re)hook title changes for the current Explorer processes (worker thread only).
fn sync_name_hooks() {
    let want = name_hook_pids(SHELL_PID.load(Ordering::Relaxed), CABINET_PID.load(Ordering::Relaxed));
    NAME_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        hooks.retain(|&(pid, h)| {
            let keep = want.contains(&pid);
            if !keep {
                unsafe {
                    let _ = UnhookWinEvent(h);
                }
            }
            keep
        });
        for pid in want {
            if hooks.iter().any(|&(p, _)| p == pid) {
                continue;
            }
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let h = unsafe { SetWinEventHook(EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE, None, Some(win_event_cb), pid, 0, flags) };
            if !h.is_invalid() {
                hooks.push((pid, h));
            }
        }
    });
}

fn unhook_names() {
    NAME_HOOKS.with(|hooks| {
        for (_, h) in hooks.borrow_mut().drain(..) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
    });
}

fn refresh_shell_pid() -> u32 {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(shell, Some(&mut pid));
        if pid != 0 {
            SHELL_PID.store(pid, Ordering::Relaxed);
        }
        pid
    }
}

fn suppressor() -> &'static Mutex<RecentSuppressor> {
    SUPPRESSOR.get_or_init(|| Mutex::new(RecentSuppressor::default()))
}

fn detached() -> &'static Mutex<HashSet<isize>> {
    DETACHED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn tracker() -> &'static Mutex<TabTracker> {
    TRACKER.get_or_init(|| Mutex::new(TabTracker::default()))
}

/// Tracks each open `CabinetWClass` window's `ShellTabWindowClass` children so Glasspier can
/// distinguish tearing a tab out into a new browser-like window from opening a new folder.
#[derive(Default)]
struct TabTracker {
    cabinets: HashMap<isize, Vec<isize>>,
    recent_loss: HashMap<isize, Instant>,
    last_fg_cabinet: Option<isize>,
    /// When each File Explorer window was last in front: new folders open in the latest one.
    activated: HashMap<isize, Instant>,
}

impl TabTracker {
    /// Update tab lists and tab-loss timestamps ONLY for already-known cabinets (never silently
    /// admitting newly spawned cabinets before `merge_window` has inspected them).
    fn sync(&mut self, cur: &HashMap<isize, Vec<isize>>, now: Instant) {
        self.recent_loss.retain(|k, t| cur.contains_key(k) && now.saturating_duration_since(*t) <= TAB_LOSS_WINDOW);
        self.cabinets.retain(|k, _| cur.contains_key(k));
        self.activated.retain(|k, _| cur.contains_key(k));
        for (&cab, prev_tabs) in &mut self.cabinets {
            if let Some(now_tabs) = cur.get(&cab) {
                if now_tabs.len() < prev_tabs.len() {
                    self.recent_loss.insert(cab, now);
                }
                *prev_tabs = now_tabs.clone();
            }
        }
    }

    /// Explicitly mark a kept cabinet (only window / detached / torn-out) as known and sync existing ones.
    fn admit(&mut self, cab: isize, cur: &HashMap<isize, Vec<isize>>, now: Instant) {
        self.sync(cur, now);
        if let Some(tabs) = cur.get(&cab) {
            self.cabinets.insert(cab, tabs.clone());
        } else {
            self.cabinets.entry(cab).or_default();
        }
    }

    fn on_foreground(&mut self, fg_cabinet: Option<isize>, cur: &HashMap<isize, Vec<isize>>, now: Instant) {
        if let Some(cab) = fg_cabinet {
            self.admit(cab, cur, now);
            self.activated.insert(cab, now);
        } else {
            self.sync(cur, now);
            // Focus left File Explorer (e.g. user clicked Desktop to open a folder): clear prior tab-close history.
            self.recent_loss.clear();
        }
        self.last_fg_cabinet = fg_cabinet;
    }

    fn is_known(&self, cab: isize) -> bool {
        self.cabinets.contains_key(&cab)
    }

    /// Returns the source `CabinetWClass` HWND if `secondary` was created by tearing a tab out of it.
    fn detect_tear_out_source(&mut self, cur: &HashMap<isize, Vec<isize>>, secondary: isize, now: Instant) -> Option<isize> {
        let sec_tabs = cur.get(&secondary).map(Vec::as_slice).unwrap_or(&[]);
        // 1. Exact ShellTabWindowClass HWND was re-parented from another cabinet into `secondary`.
        for (&cab, prev_tabs) in &self.cabinets {
            if cab != secondary && sec_tabs.iter().any(|t| prev_tabs.contains(t)) {
                return Some(cab);
            }
        }
        // 2. Another cabinet just lost a tab right as `secondary` appeared.
        for (&cab, prev_tabs) in &self.cabinets {
            if cab == secondary {
                continue;
            }
            if let Some(now_tabs) = cur.get(&cab) {
                if now_tabs.len() < prev_tabs.len()
                    && (self.last_fg_cabinet.is_none() || self.last_fg_cabinet == Some(cab))
                {
                    return Some(cab);
                }
            }
        }
        // 3. Another cabinet recorded a tab loss within TAB_LOSS_WINDOW right before `secondary` showed.
        for (&cab, &lost_at) in &self.recent_loss {
            if cab != secondary
                && cur.contains_key(&cab)
                && now.saturating_duration_since(lost_at) <= TAB_LOSS_WINDOW
                && (self.last_fg_cabinet.is_none() || self.last_fg_cabinet == Some(cab))
            {
                return Some(cab);
            }
        }
        None
    }

    fn reset(&mut self, cur: &HashMap<isize, Vec<isize>>) {
        self.cabinets = cur.clone();
        self.recent_loss.clear();
    }
}

fn mark_detached(hwnd: isize) {
    if let Ok(mut d) = detached().lock() {
        d.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
        d.insert(hwnd);
    }
}

fn is_detached(hwnd: isize) -> bool {
    detached().lock().map(|d| d.contains(&hwnd)).unwrap_or(false)
}

fn clear_detached() {
    if let Ok(mut d) = detached().lock() {
        d.clear();
    }
}

/// Tracks HWNDs that were just merged or restored so duplicate `EVENT_OBJECT_SHOW`
/// notifications cannot spawn duplicate tabs or bounce a restored primary window back.
#[derive(Default)]
struct RecentSuppressor {
    until: HashMap<isize, Instant>,
}

impl RecentSuppressor {
    fn suppress(&mut self, hwnd: isize, now: Instant, ttl: Duration) {
        self.until.retain(|_, &mut exp| exp > now);
        self.until.insert(hwnd, now + ttl);
    }

    fn is_suppressed(&mut self, hwnd: isize, now: Instant) -> bool {
        self.until.retain(|_, &mut exp| exp > now);
        self.until.get(&hwnd).is_some_and(|&exp| exp > now)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MergePlan {
    FocusExisting,
    OpenNewTab,
}

/// Skip auto-merging when the user explicitly wants a separate window (holding Shift),
/// is genuinely dragging a torn-off tab window, or the candidate already holds multiple tabs.
fn should_bypass_merge(shift_held: bool, dragging_tab_out: bool, secondary_tab_count: usize) -> bool {
    shift_held || dragging_tab_out || secondary_tab_count > 1
}

/// Detect whether a window was actively moved by the user (tab tear-out drag) rather than
/// spawned stationary by a normal double-click on a Desktop folder or shortcut.
fn window_moved_significantly(start: RECT, now: RECT) -> bool {
    (now.left - start.left).abs() > 20 || (now.top - start.top).abs() > 20
}

/// Detect genuine tab tear-out dragging: requires BOTH the window and the mouse cursor to move
/// significantly (eliminating false positives when Windows 11 repositions/cascades a newly
/// spawned window while `VK_LBUTTON` is briefly still held after a fast Desktop double-click).
fn is_genuine_tear_drag_motion(win_start: RECT, win_now: RECT, cur_start: POINT, cur_now: POINT) -> bool {
    let cursor_moved = (cur_now.x - cur_start.x).abs() > 20 || (cur_now.y - cur_start.y).abs() > 20;
    cursor_moved && window_moved_significantly(win_start, win_now)
}

/// The File Explorer window a new folder opens in: the one used most recently, else the
/// frontmost one that is not minimized, else the frontmost. `candidates` are in Z-order as
/// `(hwnd, minimized, tab count)`; `activated` says when each window was last in front.
fn pick_primary_window(candidates: &[(isize, bool, usize)], exclude: isize, activated: &HashMap<isize, Instant>) -> Option<isize> {
    candidates
        .iter()
        .enumerate()
        .filter(|&(_, &(h, _, _))| h != 0 && h != exclude)
        .max_by_key(|&(idx, &(h, iconic, _))| (activated.get(&h).copied(), !iconic, usize::MAX - idx))
        .map(|(_, &(h, _, _))| h)
}

fn decide_merge_plan(active_tab_matches_source: bool) -> MergePlan {
    if active_tab_matches_source {
        MergePlan::FocusExisting
    } else {
        MergePlan::OpenNewTab
    }
}

/// Turn single-window File Explorer tab merging ON or OFF at runtime.
/// When `merge_existing` is true and turning ON, existing extra Explorer windows are merged too.
pub fn set_enabled(on: bool, merge_existing: bool) {
    if !on {
        stop();
        return;
    }
    ENABLED.store(true, Ordering::SeqCst);
    if merge_existing {
        MERGE_ON_START.store(true, Ordering::SeqCst);
    }
    if WORKER_STATE.compare_exchange(WORKER_STOPPED, WORKER_STARTING, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        let _ = std::thread::Builder::new().name("explorer-tabs".into()).spawn(worker_main);
        return;
    }
    let tid = WORKER_TID.load(Ordering::SeqCst);
    if tid != 0 && merge_existing {
        MERGE_ON_START.store(false, Ordering::SeqCst);
        unsafe {
            let _ = PostThreadMessageW(tid, WM_MERGE_ALL, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn stop() {
    ENABLED.store(false, Ordering::SeqCst);
    let tid = WORKER_TID.swap(0, Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        // Give the worker a brief moment to restore any neutralized IShellWindows tab entries
        // before process shutdown.
        let deadline = Instant::now() + Duration::from_millis(400);
        while WORKER_STATE.load(Ordering::SeqCst) != WORKER_STOPPED && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

/// Trigger a one-shot merge of any extra open File Explorer windows.
/// Uses the active worker thread when enabled, or spawns a short-lived STA thread when disabled.
pub fn merge_once_async() {
    let tid = WORKER_TID.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_MERGE_ALL, WPARAM(0), LPARAM(0));
        }
        return;
    }
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = merge_all_existing(None);
        CoUninitialize();
    });
}

// ---------------------------------------------------------------- STA worker thread

fn snapshot_cabinet_tabs() -> HashMap<isize, Vec<isize>> {
    enum_cabinets_with_tabs()
        .into_iter()
        .map(|(h, _, tabs)| (h, tabs))
        .collect()
}

fn worker_main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let tid = GetCurrentThreadId();
        // Ensure the thread message queue exists before publishing tid.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        // A sync the previous worker was asked for but did not get to is not coming any more.
        SYNC_PENDING.store(false, Ordering::SeqCst);
        WORKER_TID.store(tid, Ordering::SeqCst);
        WORKER_STATE.store(WORKER_RUNNING, Ordering::SeqCst);

        if !ENABLED.load(Ordering::SeqCst) {
            WORKER_TID.compare_exchange(tid, 0, Ordering::SeqCst, Ordering::SeqCst).ok();
            WORKER_STATE.store(WORKER_STOPPED, Ordering::SeqCst);
            CoUninitialize();
            return;
        }

        // Seed initial shell PID, tab snapshot, and IShellWindows inactive-tab neutralizer.
        refresh_shell_pid();
        let initial_snap = snapshot_cabinet_tabs();
        if let Ok(mut tr) = tracker().lock() {
            tr.reset(&initial_snap);
            let fg = GetForegroundWindow();
            tr.last_fg_cabinet = (!fg.is_invalid() && is_class_w(fg, CABINET_CLASS_W)).then_some(fg.0 as isize);
            if let Some(cab) = tr.last_fg_cabinet {
                tr.activated.insert(cab, Instant::now());
            }
            FG_IS_CABINET.store(tr.last_fg_cabinet.is_some(), Ordering::Release);
        }
        let mut neutralizer = ShellWindowsNeutralizer::default();
        neutralizer.sync(&initial_snap, true);

        let hook_show = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            None,
            Some(win_event_cb),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let hook_fg = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(win_event_cb),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        // folder windows open before Glasspier started: their process, for the title hook
        let cab = FindWindowW(windows::core::w!("CabinetWClass"), PCWSTR::null()).unwrap_or_default();
        if !cab.is_invalid() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(cab, Some(&mut pid));
            CABINET_PID.store(pid, Ordering::Relaxed);
        }
        sync_name_hooks();

        if MERGE_ON_START.swap(false, Ordering::SeqCst) {
            let _ = PostThreadMessageW(tid, WM_MERGE_ALL, WPARAM(0), LPARAM(0));
        }

        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !ENABLED.load(Ordering::SeqCst) {
                break;
            }
            let _prof = crate::prof::Scope::new("xtabs", msg.message, 0);
            match msg.message {
                WM_MERGE_WINDOW => {
                    let h = HWND(msg.wParam.0 as *mut _);
                    let sw = neutralizer.shell_windows();
                    if let Some(post_snap) = merge_window(h, false, sw.as_ref()) {
                        neutralizer.sync_soon(&post_snap);
                    }
                }
                WM_MERGE_ALL => {
                    let sw = neutralizer.shell_windows();
                    if let Some(post_snap) = merge_all_existing(sw.as_ref()) {
                        neutralizer.sync_soon(&post_snap);
                    }
                }
                WM_SYNC_TABS => {
                    SYNC_PENDING.store(false, Ordering::Release);
                    let snap = snapshot_cabinet_tabs();
                    if let Ok(mut tr) = tracker().lock() {
                        tr.sync(&snap, Instant::now());
                    }
                    neutralizer.sync_soon(&snap);
                }
                WM_FG_CHANGED => {
                    let h = HWND(msg.wParam.0 as *mut _);
                    let is_cab = !h.is_invalid() && is_class_w(h, CABINET_CLASS_W);
                    if !is_cab {
                        // Avoid full EnumWindows on every non-Explorer Alt+Tab; only sync when leaving Explorer.
                        let leaving_explorer = tracker()
                            .lock()
                            .map(|tr| tr.last_fg_cabinet.is_some())
                            .unwrap_or(false);
                        if leaving_explorer {
                            let snap = snapshot_cabinet_tabs();
                            if let Ok(mut tr) = tracker().lock() {
                                tr.on_foreground(None, &snap, Instant::now());
                            }
                            // Ensure any newly-inactive tabs are neutralized right as focus leaves Explorer
                            // (zero COM calls if all inactive tabs are already neutralized).
                            neutralizer.sync_soon(&snap);
                        }
                        continue;
                    }
                    let snap = snapshot_cabinet_tabs();
                    let should_merge_new = if let Ok(mut tr) = tracker().lock() {
                        if tr.is_known(h.0 as isize) {
                            tr.on_foreground(Some(h.0 as isize), &snap, Instant::now());
                            false
                        } else {
                            // Brand-new CabinetWClass became foreground before/instead of SHOW.
                            true
                        }
                    } else {
                        false
                    };
                    if should_merge_new {
                        let sw = neutralizer.shell_windows();
                        if let Some(post_snap) = merge_window(h, false, sw.as_ref()) {
                            neutralizer.sync_soon(&post_snap);
                        }
                    } else {
                        neutralizer.sync_soon(&snap);
                    }
                }
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        neutralizer.restore_all();

        if !hook_show.is_invalid() {
            let _ = UnhookWinEvent(hook_show);
        }
        if !hook_fg.is_invalid() {
            let _ = UnhookWinEvent(hook_fg);
        }
        unhook_names();
        WORKER_TID.compare_exchange(tid, 0, Ordering::SeqCst, Ordering::SeqCst).ok();
        FG_IS_CABINET.store(false, Ordering::Release);
        WORKER_STATE.store(WORKER_STOPPED, Ordering::SeqCst);
        // If re-enabled while shutting down, spin up the replacement worker cleanly.
        if ENABLED.load(Ordering::SeqCst)
            && WORKER_STATE.compare_exchange(WORKER_STOPPED, WORKER_STARTING, Ordering::SeqCst, Ordering::SeqCst).is_ok()
        {
            let _ = std::thread::Builder::new().name("explorer-tabs".into()).spawn(worker_main);
        }
        CoUninitialize();
    }
}

unsafe extern "system" fn win_event_cb(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.is_invalid() {
        return;
    }
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let tid = WORKER_TID.load(Ordering::Relaxed);
    if tid == 0 {
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        // Explorer hands the foreground to windows inside or owned by its window (the XAML input
        // site of the tab row, a tab being dragged): those still mean File Explorer is in use.
        let hwnd = explorer_window_of(hwnd);
        let is_cab = is_class_w(hwnd, CABINET_CLASS_W);
        let was_cab = FG_IS_CABINET.load(Ordering::Acquire);
        if should_forward_fg_to_explorer_worker(is_cab, was_cab) {
            FG_IS_CABINET.store(is_cab, Ordering::Release);
            let _ = PostThreadMessageW(tid, WM_FG_CHANGED, WPARAM(hwnd.0 as usize), LPARAM(0));
        }
        return;
    }
    if event == EVENT_OBJECT_NAMECHANGE {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let shell_pid = SHELL_PID.load(Ordering::Relaxed);
        let cab_pid = CABINET_PID.load(Ordering::Relaxed);
        if !is_tracked_explorer_pid(pid, shell_pid, cab_pid) {
            return;
        }
        if is_class_w(hwnd, CABINET_CLASS_W) {
            // Explorer updates the top-level window title whenever tabs are added/removed/torn out.
            post_sync_tabs(tid);
        }
        return;
    }
    if event == EVENT_OBJECT_SHOW {
        if is_class_w(hwnd, CABINET_CLASS_W) {
            refresh_shell_pid();
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 {
                CABINET_PID.store(pid, Ordering::Relaxed);
            }
            sync_name_hooks(); // Explorer may have restarted
            let _ = PostThreadMessageW(tid, WM_MERGE_WINDOW, WPARAM(hwnd.0 as usize), LPARAM(0));
        } else if is_class_w(hwnd, SHELL_TAB_CLASS_W) {
            post_sync_tabs(tid);
        }
    }
}

// ---------------------------------------------------------------- Win32 + COM tab merging

struct OwnedPidl(*mut ITEMIDLIST);

impl Drop for OwnedPidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 as *const _));
            }
        }
    }
}

struct CapturedLocation {
    folder: OwnedPidl,
    selected: Option<OwnedPidl>,
}

fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

/// Top-level `CabinetWClass` windows in Z-order: `(hwnd, is_minimized, tab_child_hwnds)`.
fn enum_cabinets_with_tabs() -> Vec<(isize, bool, Vec<isize>)> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let out = &mut *(lp.0 as *mut Vec<(isize, bool, Vec<isize>)>);
        if IsWindowVisible(h).as_bool() && is_class_w(h, CABINET_CLASS_W) {
            let tabs: Vec<isize> = shell_tab_children(h).into_iter().map(|t| t.0 as isize).collect();
            out.push((h.0 as isize, IsIconic(h).as_bool(), tabs));
        }
        windows::core::BOOL(1)
    }
    let mut out: Vec<(isize, bool, Vec<isize>)> = vec![];
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Distinguish an active tab tear-out drag from a normal double-click on a Desktop folder
/// or shortcut (where `VK_LBUTTON` is still briefly held down when `CabinetWClass` appears).
///
/// Only runs when File Explorer itself was the foreground window right before `secondary`
/// appeared (`fg_was_cabinet`), and requires BOTH the window and the mouse cursor to move
/// significantly so Windows cascade/DPI repositioning during creation never false-positives.
fn wait_is_tab_tear_drag(secondary: HWND, fg_was_cabinet: bool) -> bool {
    if !fg_was_cabinet || !is_key_down(VK_LBUTTON) {
        return false;
    }
    let mut win_start = RECT::default();
    let has_rect = unsafe { GetWindowRect(secondary, &mut win_start).is_ok() };
    let mut cur_start = POINT::default();
    let has_cursor = unsafe { GetCursorPos(&mut cur_start).is_ok() };
    let deadline = Instant::now() + Duration::from_millis(380);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        if has_rect && has_cursor {
            let mut win_now = RECT::default();
            let mut cur_now = POINT::default();
            if unsafe { GetWindowRect(secondary, &mut win_now).is_ok() && GetCursorPos(&mut cur_now).is_ok() }
                && is_genuine_tear_drag_motion(win_start, win_now, cur_start, cur_now)
            {
                return true;
            }
        }
        if !is_key_down(VK_LBUTTON) {
            // Left button released without dragging the window: normal click/double-click.
            return false;
        }
    }
    // Left button stayed held for >380ms while leaving Explorer: treat as intentional tear-out drag.
    true
}

/// All `ShellTabWindowClass` child HWNDs belonging to a `CabinetWClass` window (Z-order: active tab first).
fn shell_tab_children(cabinet: HWND) -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let out = &mut *(lp.0 as *mut Vec<HWND>);
        if is_class_w(h, SHELL_TAB_CLASS_W) {
            out.push(h);
        }
        windows::core::BOOL(1)
    }
    let mut out: Vec<HWND> = vec![];
    unsafe {
        let _ = EnumChildWindows(Some(cabinet), Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// First `ShellTabWindowClass` child in Z-order (stops enumeration immediately with zero allocations).
fn first_shell_tab_child(cabinet: HWND) -> Option<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        if is_class_w(h, SHELL_TAB_CLASS_W) {
            *(lp.0 as *mut isize) = h.0 as isize;
            return windows::core::BOOL(0);
        }
        windows::core::BOOL(1)
    }
    let mut found: isize = 0;
    unsafe {
        let _ = EnumChildWindows(Some(cabinet), Some(cb), LPARAM(&mut found as *mut _ as isize));
    }
    (found != 0).then(|| HWND(found as *mut _))
}

/// Active `ShellTabWindowClass` child of a `CabinetWClass` window.
/// On Windows 11 all tabs retain `WS_VISIBLE`, and Explorer keeps the active tab first in child Z-order.
fn active_tab_child(cabinet: HWND) -> Option<HWND> {
    first_shell_tab_child(cabinet)
}

fn open_shell_windows() -> Option<IShellWindows> {
    unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok() }
}

// ---------------------------------------------------------------- IShellWindows inactive-tab neutralizer
//
// Windows 11 File Explorer registers every tab (`ShellTabWindowClass`) in `IShellWindows` with
// `SWC_BROWSER` and its folder PIDL. When any source (Desktop double-click, shortcut, Chrome
// "Show in folder", VS Code, Zalo, Run, etc.) re-opens a folder already open in an *inactive*
// tab, `shell32` calls `IShellWindows::FindWindowSW`, hits that inactive tab, restores the
// `CabinetWClass` frame, and fails to switch WinUI 3's `TabView` — never spawning a second
// window for Glasspier to intercept.
//
// Replacing only *inactive* tabs' `IShellWindows` lookup PIDL with a synthetic non-colliding
// sentinel via `IShellWindows::OnNavigate` keeps `IShellWindows::Item`, `IShellBrowser`, and
// Explorer's UI completely intact while preventing `FindWindowSW` from swallowing re-opens.
// Active tabs (and all tabs on `stop()`) keep/restore their exact real PIDL.

const SENTINEL_PATH_W: &[u16] = &[
    b'C' as u16, b':' as u16, b'\\' as u16, b'_' as u16, b'_' as u16, b'w' as u16, b'i' as u16,
    b'n' as u16, b'd' as u16, b'o' as u16, b'c' as u16, b'k' as u16, b'_' as u16, b'i' as u16,
    b'n' as u16, b'a' as u16, b'c' as u16, b't' as u16, b'i' as u16, b'v' as u16, b'e' as u16,
    b'_' as u16, b't' as u16, b'a' as u16, b'b' as u16, b'_' as u16, b's' as u16, b'e' as u16,
    b'n' as u16, b't' as u16, b'i' as u16, b'n' as u16, b'e' as u16, b'l' as u16, b'_' as u16,
    b'_' as u16, 0,
];

/// Order candidate `IShellWindows` cookies to probe:
/// 1. Newly allocated range `[last_max, new_max)` descending (catches newly opened tabs in 1-2 probes)
/// 2. Boot-time range `[1, min(64, new_max))` ascending (identifies Desktop + early tabs quickly)
/// 3. Remaining historical range `[64, min(last_max, new_max))` descending
fn build_cookie_probe_order(last_max: i32, new_max: i32, skip: &HashSet<i32>, limit: usize) -> Vec<i32> {
    if new_max <= 1 || limit == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |c: i32| -> bool {
        if c >= 1 && c < new_max && out.len() < limit && !skip.contains(&c) && seen.insert(c) {
            out.push(c);
        }
        out.len() >= limit
    };
    let fresh_lo = last_max.max(1);
    for c in (fresh_lo..new_max).rev() {
        if push(c) {
            return out;
        }
    }
    let early_hi = new_max.min(64);
    for c in 1..early_hi {
        if push(c) {
            return out;
        }
    }
    let mid_hi = last_max.min(new_max);
    for c in (64..mid_hi).rev() {
        if push(c) {
            return out;
        }
    }
    out
}

fn pidl_to_variant(pidl: *const ITEMIDLIST) -> Option<VARIANT> {
    if pidl.is_null() {
        return None;
    }
    unsafe {
        let sz = ILGetSize(Some(pidl));
        if sz == 0 {
            return None;
        }
        InitVariantFromBuffer(pidl as *const _, sz).ok()
    }
}

fn sentinel_pidl_variant() -> Option<VARIANT> {
    unsafe {
        let pidl = SHSimpleIDListFromPath(PCWSTR(SENTINEL_PATH_W.as_ptr()));
        if pidl.is_null() {
            return None;
        }
        let owned = OwnedPidl(pidl);
        pidl_to_variant(owned.0 as *const _)
    }
}

fn desktop_pidl_variant() -> Option<VARIANT> {
    unsafe {
        let pidl = SHGetKnownFolderIDList(&FOLDERID_Desktop, KF_FLAG_DEFAULT.0 as u32, None).ok()?;
        if pidl.is_null() {
            return None;
        }
        let owned = OwnedPidl(pidl);
        pidl_to_variant(owned.0 as *const _)
    }
}

fn find_sw_browser_hwnd(sw: &IShellWindows, loc: &VARIANT) -> isize {
    let empty = VARIANT::default();
    let mut hwnd = 0i32;
    unsafe {
        // Passing options = 0 avoids cross-process IDispatch proxy marshaling when only HWND is needed.
        let _ = sw.FindWindowSW(loc, &empty, SWC_BROWSER, &mut hwnd, ShellWindowFindWindowOptions(0));
    }
    hwnd as isize
}

fn find_sw_desktop_hwnd(sw: &IShellWindows) -> isize {
    let empty = VARIANT::default();
    let mut hwnd = 0i32;
    unsafe {
        let _ = sw.FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut hwnd, ShellWindowFindWindowOptions(0));
    }
    hwnd as isize
}

fn probe_max_cookie(sw: &IShellWindows, sentinel: &VARIANT) -> Option<i32> {
    let empty = VARIANT::default();
    unsafe {
        let tid = GetCurrentThreadId() as i32;
        let cookie = sw.RegisterPending(tid, sentinel, &empty, SWC_3RDPARTY).ok()?;
        let _ = sw.Revoke(cookie);
        Some(cookie)
    }
}

struct SwTabSnap {
    tab_hwnd: isize,
    browser: IShellBrowser,
    /// The tab's folder, asked of Explorer only for the tabs a sync has to look at (several
    /// cross-process calls per tab: most syncs touch one or two tabs of many).
    pidl_var: std::cell::OnceCell<Option<VARIANT>>,
}

impl SwTabSnap {
    fn pidl(&self) -> Option<&VARIANT> {
        self.pidl_var
            .get_or_init(|| capture_browser_folder(&self.browser).and_then(|f| pidl_to_variant(f.0 as *const _)))
            .as_ref()
    }
}

#[derive(Default)]
struct ShellWindowsNeutralizer {
    shell_pid: u32,
    sw: Option<IShellWindows>,
    sentinel: Option<VARIANT>,
    desktop_var: Option<VARIANT>,
    tab_to_cookie: HashMap<isize, i32>,
    cookie_to_tab: HashMap<i32, isize>,
    neutralized: HashSet<isize>,
    desktop_cookie: Option<i32>,
    last_max_cookie: i32,
    /// Every Explorer tab's browser (hidden windows' tabs too), from the last look at the whole
    /// list of windows. That look costs several calls into each tab's window, which on a tab
    /// switch is busy drawing the tab switched to: it is taken again only for a tab not seen yet.
    browsers: HashMap<isize, IShellBrowser>,
    /// The last look at the list found only File Explorer windows in it.
    all_explorer_only: bool,
    /// The folder each neutralized tab showed when it was neutralized: a tab cannot be navigated
    /// while it is not the one shown, so this is still its folder when it is shown again.
    parked: HashMap<isize, VARIANT>,
}

impl ShellWindowsNeutralizer {
    fn reset_cookies(&mut self) {
        self.sw = None;
        self.tab_to_cookie.clear();
        self.cookie_to_tab.clear();
        self.neutralized.clear();
        self.desktop_cookie = None;
        self.last_max_cookie = 0;
        self.browsers.clear();
        self.parked.clear();
    }

    /// Look at the whole list of windows: every Explorer tab's browser, and whether anything but
    /// File Explorer is in it.
    fn list_browsers(&mut self, sw: &IShellWindows) {
        let mut browsers = HashMap::new();
        let mut all_explorer_only = true;
        unsafe {
            let count = sw.Count().unwrap_or(0);
            for i in 0..count {
                let mut v = VARIANT::default();
                (*v.Anonymous.Anonymous).vt = VT_I4;
                (*v.Anonymous.Anonymous).Anonymous.lVal = i;
                let Ok(disp) = sw.Item(&v) else { continue };
                let Ok(sp) = disp.cast::<IServiceProvider>() else {
                    all_explorer_only = false;
                    continue;
                };
                let Ok(browser) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else {
                    all_explorer_only = false;
                    continue;
                };
                let Ok(bhwnd) = browser.GetWindow() else {
                    all_explorer_only = false;
                    continue;
                };
                let root = GetAncestor(bhwnd, GA_ROOT);
                let is_explorer = is_class_w(bhwnd, CABINET_CLASS_W)
                    || (!root.is_invalid() && is_class_w(root, CABINET_CLASS_W));
                if !is_explorer {
                    all_explorer_only = false;
                    continue;
                }
                if is_class_w(bhwnd, SHELL_TAB_CLASS_W) {
                    browsers.entry(bhwnd.0 as isize).or_insert(browser);
                }
            }
        }
        self.browsers = browsers;
        self.all_explorer_only = all_explorer_only;
    }

    /// The cached browsers, each with its folder still to be asked for.
    fn tab_snaps(&self) -> (Vec<SwTabSnap>, HashMap<isize, usize>) {
        let tabs: Vec<SwTabSnap> = self
            .browsers
            .iter()
            .map(|(&tab_hwnd, browser)| SwTabSnap { tab_hwnd, browser: browser.clone(), pidl_var: std::cell::OnceCell::new() })
            .collect();
        let idx = tabs.iter().enumerate().map(|(i, t)| (t.tab_hwnd, i)).collect();
        (tabs, idx)
    }

    /// Return a cached `IShellWindows` proxy for this STA worker thread (re-opening lazily if
    /// `explorer.exe` restarted or the proxy became disconnected).
    fn shell_windows(&mut self) -> Option<IShellWindows> {
        if let Some(existing) = &self.sw {
            if unsafe { existing.Count().is_ok() } {
                return Some(existing.clone());
            }
            self.sw = None;
        }
        let fresh = open_shell_windows()?;
        self.sw = Some(fresh.clone());
        Some(fresh)
    }

    fn ensure_sentinel(&mut self) -> Option<&VARIANT> {
        if self.sentinel.is_none() {
            self.sentinel = sentinel_pidl_variant();
        }
        self.sentinel.as_ref()
    }

    fn ensure_desktop_var(&mut self) -> Option<&VARIANT> {
        if self.desktop_var.is_none() {
            self.desktop_var = desktop_pidl_variant();
        }
        self.desktop_var.as_ref()
    }

    /// `sync`, unless File Explorer is to be left alone for now (it is caught up on afterwards).
    fn sync_soon(&mut self, snap: &HashMap<isize, Vec<isize>>) {
        if !is_quiet() {
            self.sync(snap, false);
        }
    }

    fn sync(&mut self, snap: &HashMap<isize, Vec<isize>>, force: bool) {
        let cur_shell_pid = refresh_shell_pid();
        if cur_shell_pid != 0 && self.shell_pid != 0 && cur_shell_pid != self.shell_pid {
            self.reset_cookies();
        }
        if cur_shell_pid != 0 {
            self.shell_pid = cur_shell_pid;
        }

        let mut active_tabs = HashSet::with_capacity(snap.len());
        let mut inactive_tabs = HashSet::new();
        for tabs in snap.values() {
            if let Some(&first) = tabs.first() {
                active_tabs.insert(first);
            }
            if tabs.len() > 1 {
                for &t in &tabs[1..] {
                    inactive_tabs.insert(t);
                }
            }
        }

        // Prune closed tabs so stale HWNDs/cookies are never touched.
        self.tab_to_cookie.retain(|&tab, &mut cookie| {
            let alive = active_tabs.contains(&tab) || inactive_tabs.contains(&tab);
            if !alive {
                self.cookie_to_tab.remove(&cookie);
                self.neutralized.remove(&tab);
            }
            alive
        });
        self.neutralized.retain(|t| active_tabs.contains(t) || inactive_tabs.contains(t));
        self.parked.retain(|t, _| self.neutralized.contains(t));
        self.browsers.retain(|&t, _| unsafe { IsWindow(Some(HWND(t as *mut _))).as_bool() });

        // Delta-only fast path: an inactive tab cannot be navigated by the user while inactive,
        // so if no active tab needs restoration and every inactive tab is already neutralized,
        // skip all COM calls completely (0.00 ms CPU).
        let needs_restore = active_tabs.iter().any(|t| self.neutralized.contains(t));
        let needs_neutralize = inactive_tabs.iter().any(|t| !self.neutralized.contains(t));
        if !force && !needs_restore && !needs_neutralize {
            return;
        }
        if inactive_tabs.is_empty() && !needs_restore {
            return;
        }

        let _prof = crate::prof::Scope::new("xt_neutral", force as u32, needs_restore as usize);
        let Some(sw) = self.shell_windows() else { return };
        if self.ensure_sentinel().is_none() {
            return;
        }
        let sentinel = self.sentinel.as_ref().unwrap().clone();

        // A tab not seen before means looking at the whole list again; switching between known
        // tabs asks Explorer only for the folder of the tab that was just left.
        let mut listed = false;
        if force || active_tabs.iter().chain(&inactive_tabs).any(|t| !self.browsers.contains_key(t)) {
            self.list_browsers(&sw);
            listed = true;
        }
        let (mut sw_tabs, tab_idx_by_hwnd) = self.tab_snaps();
        let mut lost_browser = false;

        // 1. Restore any newly active (or now single-tab) tab back to its exact live PIDL.
        for &tab_hwnd in &active_tabs {
            if self.neutralized.remove(&tab_hwnd) {
                let Some(&cookie) = self.tab_to_cookie.get(&tab_hwnd) else { continue };
                let parked = self.parked.remove(&tab_hwnd);
                let pidl = parked.as_ref().or_else(|| tab_idx_by_hwnd.get(&tab_hwnd).and_then(|&idx| sw_tabs[idx].pidl()));
                match pidl {
                    Some(pidl) => unsafe {
                        let _ = sw.OnNavigate(cookie, pidl);
                    },
                    None => lost_browser = true,
                }
            }
        }

        // 2. Neutralize inactive tabs whose cookies are known, and collect unmapped vulnerable ones.
        let mut unmapped_vulnerable: HashSet<isize> = HashSet::new();
        for &tab_hwnd in &inactive_tabs {
            if !force && self.neutralized.contains(&tab_hwnd) {
                continue;
            }
            let Some(pidl) = tab_idx_by_hwnd.get(&tab_hwnd).and_then(|&idx| sw_tabs[idx].pidl()) else {
                lost_browser = true;
                continue;
            };
            let hits_self = find_sw_browser_hwnd(&sw, pidl) == tab_hwnd;
            if let Some(&cookie) = self.tab_to_cookie.get(&tab_hwnd) {
                if hits_self {
                    unsafe {
                        if sw.OnNavigate(cookie, &sentinel).is_ok() {
                            self.neutralized.insert(tab_hwnd);
                            self.parked.insert(tab_hwnd, pidl.clone());
                        }
                    }
                } else {
                    self.neutralized.insert(tab_hwnd);
                    self.parked.insert(tab_hwnd, pidl.clone());
                }
            } else if hits_self {
                unmapped_vulnerable.insert(tab_hwnd);
            }
        }

        // A cached browser that no longer answers (its tab was rebuilt): look at the list next time.
        if lost_browser && !listed {
            self.browsers.clear();
        }

        // 3. Discover cookies for any unmapped vulnerable inactive tabs (safe, Desktop-guarded).
        // Probing cookies needs every tab of the list as it is now, hidden windows' included.
        if !unmapped_vulnerable.is_empty() && !listed {
            self.list_browsers(&sw);
            sw_tabs = self.tab_snaps().0;
        }
        if !unmapped_vulnerable.is_empty() && self.all_explorer_only {
            let desktop_var = self.ensure_desktop_var().cloned();
            if let (Some(desktop_var), Some(max_cookie)) = (desktop_var, probe_max_cookie(&sw, &sentinel)) {
                if max_cookie < self.last_max_cookie {
                    self.tab_to_cookie.clear();
                    self.cookie_to_tab.clear();
                    self.neutralized.clear();
                    self.parked.clear();
                    self.desktop_cookie = None;
                    self.last_max_cookie = 0;
                }
                let mut skip: HashSet<i32> = self.cookie_to_tab.keys().copied().collect();
                if let Some(dc) = self.desktop_cookie {
                    skip.insert(dc);
                }
                // Precompute currently-hitting unmapped tabs ONCE instead of inside every candidate iteration.
                let mut unmapped_hits: Vec<usize> = sw_tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| {
                        !self.tab_to_cookie.contains_key(&t.tab_hwnd)
                            && t.pidl().is_some_and(|p| find_sw_browser_hwnd(&sw, p) == t.tab_hwnd)
                    })
                    .map(|(idx, _)| idx)
                    .collect();

                let candidates = build_cookie_probe_order(self.last_max_cookie, max_cookie, &skip, 2048);
                for c in candidates {
                    if unmapped_vulnerable.is_empty() || unmapped_hits.is_empty() {
                        break;
                    }
                    let check_desk = self.desktop_cookie.is_none();
                    let desk_before = if check_desk { find_sw_desktop_hwnd(&sw) } else { 0 };

                    if unsafe { sw.OnNavigate(c, &sentinel).is_err() } {
                        continue;
                    }

                    // Guard 1: never leave SWC_DESKTOP modified.
                    if check_desk && desk_before != 0 && find_sw_desktop_hwnd(&sw) == 0 {
                        unsafe {
                            let _ = sw.OnNavigate(c, &desktop_var);
                        }
                        self.desktop_cookie = Some(c);
                        continue;
                    }

                    // Guard 2: identify which unmapped Explorer tab stopped matching FindWindowSW.
                    let mut matched_pos = None;
                    for (pos, &idx) in unmapped_hits.iter().enumerate() {
                        let t = &sw_tabs[idx];
                        let Some(pidl) = t.pidl() else { continue };
                        if find_sw_browser_hwnd(&sw, pidl) != t.tab_hwnd {
                            self.tab_to_cookie.insert(t.tab_hwnd, c);
                            self.cookie_to_tab.insert(c, t.tab_hwnd);
                            if inactive_tabs.contains(&t.tab_hwnd) {
                                self.neutralized.insert(t.tab_hwnd);
                                self.parked.insert(t.tab_hwnd, pidl.clone());
                                unmapped_vulnerable.remove(&t.tab_hwnd);
                            } else {
                                // Active tab: immediately restore its exact real PIDL!
                                unsafe {
                                    let _ = sw.OnNavigate(c, pidl);
                                }
                            }
                            matched_pos = Some(pos);
                            break;
                        }
                    }
                    if let Some(pos) = matched_pos {
                        unmapped_hits.swap_remove(pos);
                    }
                }
                self.last_max_cookie = max_cookie;
            }
        }
    }

    fn restore_all(&mut self) {
        if self.neutralized.is_empty() {
            return;
        }
        let Some(sw) = self.shell_windows() else {
            self.neutralized.clear();
            return;
        };
        let to_restore: Vec<isize> = self.neutralized.drain().collect();
        for tab_raw in to_restore {
            let Some(&cookie) = self.tab_to_cookie.get(&tab_raw) else { continue };
            let tab_hwnd = HWND(tab_raw as *mut _);
            unsafe {
                if !IsWindow(Some(tab_hwnd)).as_bool() {
                    continue;
                }
                if let Some(pidl) = self.parked.remove(&tab_raw) {
                    let _ = sw.OnNavigate(cookie, &pidl);
                    continue;
                }
                let root = GetAncestor(tab_hwnd, GA_ROOT);
                if root.is_invalid() {
                    continue;
                }
                if let Some(folder) = find_shell_browser_in(&sw, root, Some(tab_hwnd))
                    .and_then(|b| capture_browser_folder(&b))
                {
                    if let Some(pidl_var) = pidl_to_variant(folder.0 as *const _) {
                        let _ = sw.OnNavigate(cookie, &pidl_var);
                    }
                }
            }
        }
    }
}

/// Looks, from a wait loop, for a browser that Explorer may not have registered yet. A poll costs
/// Explorer one call until the number of registered windows changes; then only the entries added
/// since are looked at (Explorer adds new ones at the end), and the whole list every 400 ms in case
/// it was reordered. Each entry looked at is several calls into Explorer, which is busy loading
/// the very window being waited for. Once found, the browser is kept: the caller asks it again
/// directly until it is ready.
struct BrowserPoll {
    cabinet: HWND,
    tab: Option<HWND>,
    /// Entries registered before the window or tab looked for existed.
    known: i32,
    count: Option<i32>,
    full_scan: Option<Instant>,
    browser: Option<IShellBrowser>,
}

impl BrowserPoll {
    /// `known`: how many entries were registered before the window or tab looked for was created
    /// (0 when not known).
    fn new(cabinet: HWND, tab: Option<HWND>, known: i32) -> Self {
        // With `known` entries already ruled out, start as if the whole list had just been looked at.
        let full_scan = (known > 0).then(Instant::now);
        BrowserPoll { cabinet, tab, known, count: None, full_scan, browser: None }
    }

    /// The browser, once found; `None` until then.
    fn poll(&mut self, windows: &IShellWindows) -> Option<IShellBrowser> {
        if self.browser.is_some() {
            return self.browser.clone();
        }
        let count = unsafe { windows.Count().ok() };
        let full = count.is_none() || self.full_scan.is_none_or(|t| t.elapsed() >= Duration::from_millis(400));
        let from = if full {
            self.full_scan = Some(Instant::now());
            Some(0)
        } else if count != self.count {
            // One entry before may have closed meanwhile, moving the new one down a place.
            Some((self.known - 1).max(0))
        } else {
            None
        };
        self.count = count;
        if let Some(from) = from {
            self.browser = find_shell_browser_from(windows, self.cabinet, self.tab, from);
            if self.browser.is_none() {
                // None of the entries there now is it: next time, look only past them.
                self.known = count.unwrap_or(0);
            }
        }
        self.browser.clone()
    }
}

/// Find the `IShellBrowser` for a given `CabinetWClass` window inside an existing `IShellWindows`.
fn find_shell_browser_in(windows: &IShellWindows, cabinet: HWND, tab_hwnd: Option<HWND>) -> Option<IShellBrowser> {
    find_shell_browser_from(windows, cabinet, tab_hwnd, 0)
}

/// `from`: the first entry that can be the one looked for.
fn find_shell_browser_from(windows: &IShellWindows, cabinet: HWND, tab_hwnd: Option<HWND>, from: i32) -> Option<IShellBrowser> {
    unsafe {
        let count = windows.Count().ok()?;
        let mut fallback: Option<IShellBrowser> = None;
        // Newest first: the window or tab being looked for is usually the one that just opened,
        // and Explorer adds those at the end.
        for i in (from.min(count)..count).rev() {
            let mut v = VARIANT::default();
            (*v.Anonymous.Anonymous).vt = VT_I4;
            (*v.Anonymous.Anonymous).Anonymous.lVal = i;
            let Ok(disp) = windows.Item(&v) else { continue };
            let Ok(sp) = disp.cast::<IServiceProvider>() else { continue };
            let Ok(browser) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else { continue };
            let Ok(bhwnd) = browser.GetWindow() else { continue };
            if let Some(want) = tab_hwnd {
                if bhwnd == want {
                    return Some(browser);
                }
                // On Windows 11 every tab's IShellBrowser::GetWindow() is its own ShellTabWindowClass;
                // skip QueryActiveShellView COM calls for non-matching tabs.
                if is_class_w(bhwnd, SHELL_TAB_CLASS_W) {
                    continue;
                }
                let root = GetAncestor(bhwnd, GA_ROOT);
                if bhwnd != cabinet && root != cabinet {
                    continue;
                }
                let view_matches = browser
                    .QueryActiveShellView()
                    .ok()
                    .and_then(|v| v.GetWindow().ok())
                    .is_some_and(|vh| vh == want || IsChild(want, vh).as_bool());
                if view_matches {
                    return Some(browser);
                }
            } else {
                let root = GetAncestor(bhwnd, GA_ROOT);
                if bhwnd != cabinet && root != cabinet {
                    continue;
                }
                if IsWindowVisible(bhwnd).as_bool() {
                    return Some(browser);
                }
                let view_visible = browser
                    .QueryActiveShellView()
                    .ok()
                    .and_then(|v| v.GetWindow().ok())
                    .is_some_and(|vh| IsWindowVisible(vh).as_bool());
                if view_visible {
                    return Some(browser);
                }
                if fallback.is_none() {
                    fallback = Some(browser);
                }
            }
        }
        fallback
    }
}

/// Lightweight folder PIDL capture (skips selection COM queries when only folder identity is needed).
fn capture_browser_folder(browser: &IShellBrowser) -> Option<OwnedPidl> {
    unsafe {
        let view: IShellView = browser.QueryActiveShellView().ok()?;
        let fview: IFolderView = view.cast().ok()?;
        let pf: IPersistFolder2 = fview.GetFolder().ok()?;
        let pidl = pf.GetCurFolder().ok()?;
        (!pidl.is_null()).then_some(OwnedPidl(pidl))
    }
}

fn capture_browser_location(browser: &IShellBrowser) -> Option<CapturedLocation> {
    unsafe {
        let view: IShellView = browser.QueryActiveShellView().ok()?;
        let fview: IFolderView = view.cast().ok()?;
        let pf: IPersistFolder2 = fview.GetFolder().ok()?;
        let pidl = pf.GetCurFolder().ok()?;
        if pidl.is_null() {
            return None;
        }
        let selected = (|| -> Option<OwnedPidl> {
            let count = fview.ItemCount(SVGIO_SELECTION).ok()?;
            if count != 1 {
                return None;
            }
            let idx = fview.GetFocusedItem().ok()?;
            let item = fview.Item(idx).ok()?;
            (!item.is_null()).then_some(OwnedPidl(item))
        })();
        Some(CapturedLocation { folder: OwnedPidl(pidl), selected })
    }
}

fn wait_for_location(cabinet: HWND, timeout: Duration, cached_sw: Option<&IShellWindows>) -> Option<CapturedLocation> {
    let deadline = Instant::now() + timeout;
    let mut owned_sw: Option<IShellWindows> = None;
    let mut finder = BrowserPoll::new(cabinet, None, 0);
    loop {
        if unsafe { !IsWindow(Some(cabinet)).as_bool() } {
            return None;
        }
        let sw_ref = match cached_sw {
            Some(sw) => Some(sw),
            None => {
                if owned_sw.is_none() {
                    owned_sw = open_shell_windows();
                }
                owned_sw.as_ref()
            }
        };
        if let Some(sw) = sw_ref {
            if let Some(browser) = finder.poll(sw) {
                if let Some(loc) = capture_browser_location(&browser) {
                    return Some(loc);
                }
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn wait_for_new_tab_child(primary: HWND, before: &[HWND], timeout: Duration) -> Option<HWND> {
    let deadline = Instant::now() + timeout;
    loop {
        for h in shell_tab_children(primary) {
            if !before.contains(&h) {
                return Some(h);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// `known`: how many windows were registered before the tab was opened (0 when not known).
fn wait_for_tab_browser(
    primary: HWND,
    tab_hwnd: HWND,
    known: i32,
    timeout: Duration,
    cached_sw: Option<&IShellWindows>,
) -> Option<IShellBrowser> {
    let deadline = Instant::now() + timeout;
    let mut owned_sw: Option<IShellWindows> = None;
    let mut finder = BrowserPoll::new(primary, Some(tab_hwnd), known);
    loop {
        let sw_ref = match cached_sw {
            Some(sw) => Some(sw),
            None => {
                if owned_sw.is_none() {
                    owned_sw = open_shell_windows();
                }
                owned_sw.as_ref()
            }
        };
        if let Some(sw) = sw_ref {
            if let Some(b) = finder.poll(sw) {
                // Ensure its active shell view is ready before calling BrowseObject.
                if unsafe { b.QueryActiveShellView().is_ok() } {
                    return Some(b);
                }
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn select_item_in_browser(browser: &IShellBrowser, item: &OwnedPidl) {
    unsafe {
        if let Ok(view) = browser.QueryActiveShellView() {
            let _ = view.SelectItem(item.0 as *const _, (SVSI_SELECT.0 | SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0) as u32);
        }
    }
}

fn close_cabinet_completely(cabinet: HWND) {
    unsafe {
        let tabs = shell_tab_children(cabinet);
        if tabs.len() > 1 {
            // On Windows 11 26H2, WM_CLOSE on a multi-tab CabinetWClass only closes 1 tab.
            // SC_CLOSE closes the whole window; if any tabs survive, close each tab child cleanly.
            let _ = PostMessageW(Some(cabinet), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(40));
                if !IsWindow(Some(cabinet)).as_bool() {
                    return;
                }
            }
            for tab in shell_tab_children(cabinet) {
                let _ = PostMessageW(Some(tab), WM_CLOSE, WPARAM(0), LPARAM(0));
                std::thread::sleep(Duration::from_millis(40));
            }
        } else {
            let _ = PostMessageW(Some(cabinet), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

struct TabMatch {
    tab_hwnd: HWND,
    index: usize,
    name: String,
}

fn pidl_name(pidl: &OwnedPidl, sigdn: SIGDN) -> String {
    unsafe {
        SHGetNameFromIDList(pidl.0 as *const _, sigdn)
            .ok()
            .map(|p| util::take_pwstr(p))
            .unwrap_or_default()
    }
}

fn pidl_display_name(pidl: &OwnedPidl) -> String {
    pidl_name(pidl, SIGDN_NORMALDISPLAY)
}

/// Normalize a Windows filesystem path for cross-namespace folder equality
/// (e.g. Desktop virtual PIDL vs OneDrive/This PC filesystem PIDL pointing to the same folder).
fn normalize_fs_path(raw: &str) -> String {
    let mut s = raw.trim().replace('/', "\\");
    if let Some(stripped) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{stripped}");
    } else if let Some(stripped) = s.strip_prefix(r"\\?\") {
        s = stripped.to_string();
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_lowercase()
}

/// Extract the normalized final path segment (folder leaf name) from an already-normalized path.
fn normalized_leaf(norm_path: &str) -> &str {
    norm_path.rsplit('\\').next().unwrap_or(norm_path)
}

/// True when two filesystem paths point to the same folder. Only hits disk `canonicalize()`
/// when both paths share the same leaf name (e.g. `Desktop\so giá` vs `OneDrive\Desktop\so giá`),
/// avoiding 2*N synchronous NTFS syscalls for obviously distinct sibling tabs.
fn fs_paths_equivalent(raw_a: &str, norm_a: &str, raw_b: &str, norm_b: &str) -> bool {
    if norm_a.is_empty() || norm_b.is_empty() {
        return false;
    }
    if norm_a == norm_b {
        return true;
    }
    if normalized_leaf(norm_a) == normalized_leaf(norm_b) {
        if let (Ok(ca), Ok(cb)) = (std::fs::canonicalize(raw_a), std::fs::canonicalize(raw_b)) {
            return normalize_fs_path(&ca.to_string_lossy()) == normalize_fs_path(&cb.to_string_lossy());
        }
    }
    false
}

#[cfg(test)]
fn same_folder_keys(
    fs_a: Option<&str>,
    fs_b: Option<&str>,
    parse_a: Option<&str>,
    parse_b: Option<&str>,
) -> bool {
    if let (Some(a), Some(b)) = (fs_a, fs_b) {
        let na = normalize_fs_path(a);
        let nb = normalize_fs_path(b);
        if fs_paths_equivalent(a, &na, b, &nb) {
            return true;
        }
    }
    if let (Some(a), Some(b)) = (parse_a, parse_b) {
        let na = normalize_fs_path(a);
        let nb = normalize_fs_path(b);
        if !na.is_empty() && na == nb {
            return true;
        }
    }
    false
}

/// Precomputed identity strings for a target folder PIDL so matching against N open tabs
/// avoids calling `SHGetNameFromIDList` and `canonicalize` on `target` N times.
struct TargetFolderKey<'a> {
    pidl: &'a OwnedPidl,
    fs_raw: String,
    fs_norm: String,
    parse_norm: String,
}

impl<'a> TargetFolderKey<'a> {
    fn new(pidl: &'a OwnedPidl) -> Self {
        let fs_raw = pidl_name(pidl, SIGDN_FILESYSPATH);
        let fs_norm = if fs_raw.is_empty() { String::new() } else { normalize_fs_path(&fs_raw) };
        let parse_raw = pidl_name(pidl, SIGDN_DESKTOPABSOLUTEPARSING);
        let parse_norm = if parse_raw.is_empty() { String::new() } else { normalize_fs_path(&parse_raw) };
        Self { pidl, fs_raw, fs_norm, parse_norm }
    }

    fn matches(&self, other: &OwnedPidl) -> bool {
        if unsafe { ILIsEqual(self.pidl.0 as *const _, other.0 as *const _).as_bool() } {
            return true;
        }
        if !self.fs_norm.is_empty() {
            let other_fs = pidl_name(other, SIGDN_FILESYSPATH);
            if !other_fs.is_empty() {
                let other_norm = normalize_fs_path(&other_fs);
                if fs_paths_equivalent(&self.fs_raw, &self.fs_norm, &other_fs, &other_norm) {
                    return true;
                }
            }
        }
        if !self.parse_norm.is_empty() {
            let other_parse = pidl_name(other, SIGDN_DESKTOPABSOLUTEPARSING);
            if !other_parse.is_empty() && self.parse_norm == normalize_fs_path(&other_parse) {
                return true;
            }
        }
        false
    }
}

/// Order UIA `TabItem` indices most likely to match a target Explorer tab:
/// 1. Exact case-insensitive name match (preferring `want_index` first when tied)
/// 2. Prefix match (covers Windows builds that append extra text to tab headers)
/// 3. Positional `want_index` fallback
fn pick_uia_tab_candidates(uia_names: &[String], want_name: &str, want_index: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut push = |i: usize| {
        if i < uia_names.len() && !out.contains(&i) {
            out.push(i);
        }
    };
    let want = want_name.trim();
    if !want.is_empty() {
        let want_l = want.to_lowercase();
        if want_index < uia_names.len() && uia_names[want_index].trim().to_lowercase() == want_l {
            push(want_index);
        }
        for (i, n) in uia_names.iter().enumerate() {
            if n.trim().to_lowercase() == want_l {
                push(i);
            }
        }
        for (i, n) in uia_names.iter().enumerate() {
            let nl = n.trim().to_lowercase();
            if !nl.is_empty() && (nl.starts_with(&want_l) || want_l.starts_with(&nl)) {
                push(i);
            }
        }
    }
    push(want_index);
    out
}

/// On Windows 11, inactive `ShellTabWindowClass` children retain `WS_VISIBLE`, so
/// `IsWindowVisible(tab_hwnd)` is true for every tab. Explorer designates the active tab
/// by placing its `ShellTabWindowClass` first in child Z-order (`EnumChildWindows`).
#[cfg(test)]
fn is_tab_hwnd_active_in_zorder(zorder_tabs: &[isize], target: isize) -> bool {
    zorder_tabs.first().copied() == Some(target)
}

/// Zero-allocation active tab check (stops child enumeration on the first `ShellTabWindowClass`).
fn is_tab_active(primary: HWND, tab_hwnd: HWND) -> bool {
    first_shell_tab_child(primary) == Some(tab_hwnd)
}

fn wait_for_tab_active(primary: HWND, tab_hwnd: HWND, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if is_tab_active(primary, tab_hwnd) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn xaml_island_children(cabinet: HWND) -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let out = &mut *(lp.0 as *mut Vec<HWND>);
        if is_class_w(h, XAML_ISLAND_WINUI3_W) || is_class_w(h, XAML_ISLAND_UWP_W) {
            out.push(h);
        }
        windows::core::BOOL(1)
    }
    let mut out = Vec::with_capacity(2);
    unsafe {
        let _ = EnumChildWindows(Some(cabinet), Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

fn try_select_tab_in_root(
    uia: &IUIAutomation,
    cond: &IUIAutomationCondition,
    cache_req: Option<&IUIAutomationCacheRequest>,
    primary: HWND,
    root_hwnd: HWND,
    tab_hwnd: HWND,
    want_index: usize,
    want_name: &str,
) -> bool {
    unsafe {
        let Ok(root) = uia.ElementFromHandle(root_hwnd) else { return false };
        let arr = match cache_req {
            Some(req) => root.FindAllBuildCache(TreeScope_Descendants, cond, req),
            None => root.FindAll(TreeScope_Descendants, cond),
        };
        let Ok(arr) = arr else { return false };
        let count = arr.Length().unwrap_or(0).max(0) as usize;
        if count == 0 {
            return false;
        }
        let mut elems = Vec::with_capacity(count);
        let mut names = Vec::with_capacity(count);
        let mut offscreen = Vec::with_capacity(count);
        for i in 0..count {
            if let Ok(el) = arr.GetElement(i as i32) {
                let name = if cache_req.is_some() {
                    el.CachedName().map(|b| b.to_string()).unwrap_or_default()
                } else {
                    el.CurrentName().map(|b| b.to_string()).unwrap_or_default()
                };
                let is_off = if cache_req.is_some() {
                    el.CachedIsOffscreen().is_ok_and(|b| b.as_bool())
                } else {
                    true
                };
                elems.push(el);
                names.push(name);
                offscreen.push(is_off);
            }
        }
        for idx in pick_uia_tab_candidates(&names, want_name, want_index) {
            if let Ok(pat) = elems[idx].GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                // Skip a tab that is already selected when our target HWND is still inactive
                // (e.g. two tabs share a folder name and the wrong one is currently active).
                if pat.CurrentIsSelected().is_ok_and(|b| b.as_bool()) && !is_tab_active(primary, tab_hwnd) {
                    continue;
                }
                // Only scroll into view when the tab header is actually offscreen in a crowded strip.
                if offscreen[idx] {
                    if let Ok(scroll) = elems[idx].GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId) {
                        let _ = scroll.ScrollIntoView();
                    }
                }
                if pat.Select().is_ok() && wait_for_tab_active(primary, tab_hwnd, Duration::from_millis(320)) {
                    return true;
                }
            }
        }
        false
    }
}

fn try_activate_tab_via_uia_mta(primary: HWND, tab_hwnd: HWND, want_index: usize, want_name: &str) -> bool {
    unsafe {
        let uia: IUIAutomation = match CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
        {
            Ok(u) => u,
            Err(_) => return false,
        };
        let mut v = VARIANT::default();
        (*v.Anonymous.Anonymous).vt = VT_I4;
        (*v.Anonymous.Anonymous).Anonymous.lVal = UIA_TabItemControlTypeId.0;
        let Ok(cond) = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &v) else { return false };

        // Fetch tab names + offscreen state in a single cross-process UIA roundtrip.
        let cache_req = uia.CreateCacheRequest().ok().inspect(|req| {
            let _ = req.AddProperty(UIA_NamePropertyId);
            let _ = req.AddProperty(UIA_IsOffscreenPropertyId);
        });

        // Fast path: scope UIA strictly to Explorer's XAML header island so we skip scanning
        // hundreds of file list items inside every open ShellTabWindowClass pane.
        for island in xaml_island_children(primary) {
            if try_select_tab_in_root(&uia, &cond, cache_req.as_ref(), primary, island, tab_hwnd, want_index, want_name) {
                return true;
            }
        }
        try_select_tab_in_root(&uia, &cond, cache_req.as_ref(), primary, primary, tab_hwnd, want_index, want_name)
    }
}

/// Run cross-process UI Automation on a dedicated MTA thread (as recommended by Microsoft)
/// so STA worker calls never hit re-entrancy or `RPC_E_CANTCALLOUT_ININPUTSYNCCALL`.
fn try_activate_tab_via_uia(primary: HWND, matched: &TabMatch) -> bool {
    let primary_raw = primary.0 as isize;
    let tab_raw = matched.tab_hwnd.0 as isize;
    let want_index = matched.index;
    let want_name = matched.name.clone();
    std::thread::spawn(move || unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let ok = try_activate_tab_via_uia_mta(
            HWND(primary_raw as *mut _),
            HWND(tab_raw as *mut _),
            want_index,
            &want_name,
        );
        if hr.is_ok() {
            CoUninitialize();
        }
        ok
    })
    .join()
    .unwrap_or(false)
}

/// Switch `primary` File Explorer window to the exact existing `ShellTabWindowClass` tab.
fn activate_existing_tab(primary: HWND, matched: &TabMatch, closing_secondary: Option<HWND>) -> bool {
    if is_tab_active(primary, matched.tab_hwnd) {
        return true;
    }
    // Restore minimized primary first so Explorer's WinUI 3 TabView is realized for UIA & input.
    let was_iconic = unsafe { IsIconic(primary).as_bool() };
    if was_iconic {
        if let Ok(mut s) = suppressor().lock() {
            s.suppress(primary.0 as isize, Instant::now(), Duration::from_secs(3));
        }
        util::restore_window(primary);
        std::thread::sleep(Duration::from_millis(50));
    }
    let uia_attempts = if was_iconic { 5 } else { 2 };
    for attempt in 0..uia_attempts {
        if try_activate_tab_via_uia(primary, matched) {
            return true;
        }
        if is_tab_active(primary, matched.tab_hwnd) {
            return true;
        }
        if attempt + 1 < uia_attempts {
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    // Fallback: wait briefly for any closing secondary to vanish before focusing primary for Ctrl+Tab.
    if let Some(sec) = closing_secondary {
        wait_for_window_closed(sec, Duration::from_millis(140));
    }
    let max_steps = shell_tab_children(primary).len().clamp(1, 24);
    util::focus_window(primary);
    std::thread::sleep(Duration::from_millis(50));
    for _ in 0..max_steps {
        if is_tab_active(primary, matched.tab_hwnd) {
            return true;
        }
        util::send_keys(&[VK_CONTROL, VK_TAB]);
        if wait_for_tab_active(primary, matched.tab_hwnd, Duration::from_millis(140)) {
            return true;
        }
    }
    is_tab_active(primary, matched.tab_hwnd)
}

/// Collect `(tab_hwnd, visual_index, browser)` for every tab belonging to `primary` in
/// `IShellWindows` iteration order (which matches WinUI 3 `TabListView` left-to-right order).
fn enum_primary_tab_browsers(sw: &IShellWindows, primary: HWND) -> Vec<(HWND, usize, IShellBrowser)> {
    let mut z_tabs_lazy: Option<Vec<HWND>> = None;
    let mut out = Vec::new();
    let mut visual_idx = 0usize;
    unsafe {
        let count = sw.Count().unwrap_or(0);
        for i in 0..count {
            let mut v = VARIANT::default();
            (*v.Anonymous.Anonymous).vt = VT_I4;
            (*v.Anonymous.Anonymous).Anonymous.lVal = i;
            let Ok(disp) = sw.Item(&v) else { continue };
            let Ok(sp) = disp.cast::<IServiceProvider>() else { continue };
            let Ok(browser) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else { continue };
            let Ok(bhwnd) = browser.GetWindow() else { continue };
            let root = GetAncestor(bhwnd, GA_ROOT);
            if bhwnd != primary && root != primary {
                continue;
            }
            let tab_hwnd = if is_class_w(bhwnd, SHELL_TAB_CLASS_W) {
                bhwnd
            } else {
                let z_tabs = z_tabs_lazy.get_or_insert_with(|| shell_tab_children(primary));
                let view_hwnd = browser.QueryActiveShellView().ok().and_then(|sv| sv.GetWindow().ok());
                match view_hwnd.and_then(|vh| {
                    z_tabs
                        .iter()
                        .copied()
                        .find(|&t| vh == t || IsChild(t, vh).as_bool())
                }) {
                    Some(t) => t,
                    None => continue,
                }
            };
            out.push((tab_hwnd, visual_idx, browser));
            visual_idx += 1;
        }
    }
    out
}

/// The tabs of the main window and the folder each one shows (asked of Explorer only for a tab
/// whose title could be the folder looked for).
struct PrimaryTabs {
    active: Option<HWND>,
    entries: Vec<(HWND, usize, IShellBrowser, std::cell::OnceCell<Option<OwnedPidl>>)>,
}

fn read_primary_tabs(primary: HWND, cached_sw: Option<&IShellWindows>) -> Option<PrimaryTabs> {
    let owned_sw;
    let sw = match cached_sw {
        Some(sw) => sw,
        None => {
            owned_sw = open_shell_windows()?;
            &owned_sw
        }
    };
    let entries = enum_primary_tab_browsers(sw, primary)
        .into_iter()
        .map(|(tab, idx, browser)| (tab, idx, browser, std::cell::OnceCell::new()))
        .collect();
    Some(PrimaryTabs { active: active_tab_child(primary), entries })
}

fn find_matching_tab(tabs: &PrimaryTabs, target: &OwnedPidl, check_all_tabs: bool) -> Option<(TabMatch, IShellBrowser)> {
    let display_name = pidl_display_name(target);
    let key = TargetFolderKey::new(target);
    let make_match = |tab: HWND, index: usize| -> TabMatch {
        let name = if display_name.is_empty() { util::window_text(tab) } else { display_name.clone() };
        TabMatch { tab_hwnd: tab, index, name }
    };
    // A tab is titled with its folder's name: only a tab with that title (or none yet) can show
    // the folder, so only those are asked for their folder.
    let could_be = |tab: HWND| {
        display_name.is_empty() || {
            let title = util::window_text(tab);
            title.is_empty() || title.eq_ignore_ascii_case(&display_name)
        }
    };
    let matches = |e: &(HWND, usize, IShellBrowser, std::cell::OnceCell<Option<OwnedPidl>>)| {
        could_be(e.0) && e.3.get_or_init(|| capture_browser_folder(&e.2)).as_ref().is_some_and(|f| key.matches(f))
    };
    // The active tab first, then (when asked) every other tab.
    let active = tabs.entries.iter().find(|e| Some(e.0) == tabs.active);
    let others = tabs.entries.iter().filter(|e| check_all_tabs && Some(e.0) != tabs.active);
    active
        .into_iter()
        .chain(others)
        .find(|e| unsafe { IsWindow(Some(e.0)).as_bool() } && matches(e))
        .map(|e| (make_match(e.0, e.1), e.2.clone()))
}

fn wait_for_window_closed(cabinet: HWND, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if unsafe { !IsWindow(Some(cabinet)).as_bool() } {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Open an empty tab (Explorer's start page) at the end of `primary`'s tab row.
fn open_blank_tab(primary: HWND) -> Option<HWND> {
    let was_iconic = unsafe { IsIconic(primary).as_bool() };
    if was_iconic {
        if let Ok(mut s) = suppressor().lock() {
            s.suppress(primary.0 as isize, Instant::now(), Duration::from_secs(3));
        }
        util::restore_window(primary);
        std::thread::sleep(Duration::from_millis(80));
    }
    let before = shell_tab_children(primary);
    let mut new_tab = None;

    // 1. Direct WM_COMMAND 0xA21B to active ShellTabWindowClass (works even in background).
    if let Some(tab_host) = before.first().copied() {
        unsafe {
            let _ = PostMessageW(Some(tab_host), WM_COMMAND, WPARAM(CMD_NEW_TAB), LPARAM(0));
        }
        new_tab = wait_for_new_tab_child(primary, &before, Duration::from_millis(450));
    }

    // 2. Direct WM_COMMAND 0xA21B to top-level CabinetWClass (also works in background on Win11 26H2).
    if new_tab.is_none() {
        unsafe {
            let _ = PostMessageW(Some(primary), WM_COMMAND, WPARAM(CMD_NEW_TAB), LPARAM(0));
        }
        new_tab = wait_for_new_tab_child(primary, &before, Duration::from_millis(450));
    }

    // 3. Fallback: focus primary and send Ctrl+T.
    if new_tab.is_none() {
        util::focus_window(primary);
        std::thread::sleep(Duration::from_millis(50));
        util::send_keys(&[VK_CONTROL, VIRTUAL_KEY(0x54)]); // Ctrl+T
        new_tab = wait_for_new_tab_child(primary, &before, Duration::from_millis(800));
    }
    new_tab
}

/// `known_tabs`: `primary`'s tabs read beforehand, else they are read here.
fn open_location_in_primary(
    primary: HWND,
    src: &CapturedLocation,
    dedupe_all_tabs: bool,
    secondary_to_close_on_focus: Option<HWND>,
    known_tabs: Option<&PrimaryTabs>,
    cached_sw: Option<&IShellWindows>,
) -> bool {
    let read_now;
    let tabs = match known_tabs {
        Some(t) => Some(t),
        None => {
            read_now = read_primary_tabs(primary, cached_sw);
            read_now.as_ref()
        }
    };
    let matched = tabs.and_then(|t| find_matching_tab(t, &src.folder, dedupe_all_tabs));

    match decide_merge_plan(matched.is_some()) {
        MergePlan::FocusExisting => {
            // Fire WM_CLOSE asynchronously immediately so secondary begins vanishing in parallel
            // with UIA tab activation (saves 40-180ms vs blocking before UIA).
            if let Some(sec) = secondary_to_close_on_focus {
                close_cabinet_completely(sec);
            }
            if let Some((m, browser)) = matched {
                let _ = activate_existing_tab(primary, &m, secondary_to_close_on_focus);
                if let Some(sel) = &src.selected {
                    select_item_in_browser(&browser, sel);
                }
            }
            true
        }
        MergePlan::OpenNewTab => {
            // Windows registered before the new tab: none of them is it.
            let known = cached_sw.and_then(|sw| unsafe { sw.Count().ok() }).unwrap_or(0);
            let new_tab = open_blank_tab(primary);
            let Some(tab_hwnd) = new_tab else {
                return false; // Keep secondary open rather than losing the user's folder.
            };

            let Some(browser) = wait_for_tab_browser(primary, tab_hwnd, known, Duration::from_millis(1800), cached_sw) else {
                unsafe {
                    let _ = PostMessageW(Some(tab_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return false;
            };

            let mut nav_ok = unsafe { browser.BrowseObject(src.folder.0 as *const _, SBSP_SAMEBROWSER | SBSP_ABSOLUTE).is_ok() };
            // A tab that has only just finished loading can refuse the first navigation.
            let retry_until = Instant::now() + Duration::from_millis(300);
            while !nav_ok && Instant::now() < retry_until {
                std::thread::sleep(Duration::from_millis(15));
                nav_ok = unsafe { browser.BrowseObject(src.folder.0 as *const _, SBSP_SAMEBROWSER | SBSP_ABSOLUTE).is_ok() };
            }
            if !nav_ok {
                unsafe {
                    let _ = PostMessageW(Some(tab_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return false;
            }

            if let Some(sel) = &src.selected {
                std::thread::sleep(Duration::from_millis(120));
                select_item_in_browser(&browser, sel);
            }
            true
        }
    }
}

fn capture_all_tab_locations(cabinet: HWND, cached_sw: Option<&IShellWindows>) -> Option<Vec<CapturedLocation>> {
    let tabs = shell_tab_children(cabinet);
    if tabs.len() <= 1 {
        return wait_for_location(cabinet, Duration::from_millis(2500), cached_sw).map(|loc| vec![loc]);
    }
    let owned_sw;
    let sw = match cached_sw {
        Some(sw) => sw,
        None => {
            owned_sw = open_shell_windows()?;
            &owned_sw
        }
    };
    let mut locs = Vec::with_capacity(tabs.len());
    for tab in tabs {
        let browser = find_shell_browser_in(sw, cabinet, Some(tab))?;
        let loc = capture_browser_location(&browser)?;
        locs.push(loc);
    }
    Some(locs)
}

fn merge_all_existing(cached_sw: Option<&IShellWindows>) -> Option<HashMap<isize, Vec<isize>>> {
    clear_detached();
    let cabs_full = enum_cabinets_with_tabs();
    if cabs_full.len() <= 1 {
        return None;
    }
    let cabs: Vec<(isize, bool, usize)> = cabs_full.iter().map(|(h, iconic, t)| (*h, *iconic, t.len())).collect();
    let activated = tracker().lock().map(|tr| tr.activated.clone()).unwrap_or_default();
    let Some(primary_raw) = pick_primary_window(&cabs, 0, &activated) else { return None };
    let primary = HWND(primary_raw as *mut _);

    if let Ok(mut s) = suppressor().lock() {
        s.suppress(primary_raw, Instant::now(), Duration::from_secs(5));
    }

    let mut merged_any = false;
    for (h, _, _) in cabs {
        if h == primary_raw {
            continue;
        }
        let secondary = HWND(h as *mut _);
        if let Ok(mut s) = suppressor().lock() {
            s.suppress(h, Instant::now(), Duration::from_secs(5));
        }
        let Some(locs) = capture_all_tab_locations(secondary, cached_sw) else {
            continue;
        };
        let mut all_ok = true;
        for loc in &locs {
            if !open_location_in_primary(primary, loc, true, None, None, cached_sw) {
                all_ok = false;
                break;
            }
            std::thread::sleep(Duration::from_millis(45));
        }
        if all_ok {
            close_cabinet_completely(secondary);
            merged_any = true;
            std::thread::sleep(Duration::from_millis(70));
        }
    }
    if merged_any {
        util::focus_window(primary);
    }
    let post_snap = snapshot_cabinet_tabs();
    if let Ok(mut tr) = tracker().lock() {
        tr.reset(&post_snap);
    }
    Some(post_snap)
}

fn check_and_mark_tear_out_in(sec_raw: isize, snap: &HashMap<isize, Vec<isize>>) -> bool {
    let now = Instant::now();
    let source = tracker()
        .lock()
        .ok()
        .and_then(|mut tr| tr.detect_tear_out_source(snap, sec_raw, now));
    if let Some(src_cab) = source {
        mark_detached(sec_raw);
        mark_detached(src_cab);
        if let Ok(mut tr) = tracker().lock() {
            tr.admit(sec_raw, snap, now);
            tr.recent_loss.remove(&src_cab);
        }
        return true;
    }
    false
}

/// A new File Explorer window on its way into a tab. It is moved off screen the moment it comes
/// up, while Explorer loads its folder: neither an empty window region (Explorer's backdrop and
/// XAML content still draw) nor WS_EX_LAYERED (Explorer clears it) nor DWM cloaking (refused for
/// other processes) keeps it from flashing. Dropped before `done`, it shows the window again
/// where it was.
struct Handoff {
    secondary: HWND,
    /// Where the window was before it was moved off screen.
    home: Option<RECT>,
    /// The main window's tabs, read while Explorer loads the new window's folder.
    tabs: Option<PrimaryTabs>,
}

const OFF_SCREEN: i32 = -32000;

impl Handoff {
    /// `hide`: move the window off screen now. Not for a window that may be a tab dragged out
    /// of the window in use: Explorer shows that one under the mouse and removes the tab from its
    /// old window about 0.25 s later, and hiding it until then would make it blink.
    fn begin(primary: HWND, secondary: HWND, cached_sw: Option<&IShellWindows>, hide: bool) -> Self {
        let mut handoff = Handoff { secondary, home: None, tabs: None };
        if hide {
            handoff.move_off_screen();
            // Read while Explorer loads the new window's folder. (A window that may be a dragged-out
            // tab is left alone: its old window is busy giving the tab up, and is read later.)
            handoff.tabs = read_primary_tabs(primary, cached_sw);
        }
        handoff
    }

    fn move_off_screen(&mut self) {
        if self.home.is_some() {
            return;
        }
        self.home = unsafe {
            let mut r = RECT::default();
            (GetWindowRect(self.secondary, &mut r).is_ok()
                && SetWindowPos(
                    self.secondary,
                    None,
                    OFF_SCREEN,
                    OFF_SCREEN,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
                .is_ok())
            .then_some(r)
        };
    }

    /// The folder is captured: hide the window and put it back in place (still hidden), so that
    /// Explorer remembers its real position when it closes.
    fn park(&mut self) {
        if let Some(r) = self.home {
            unsafe {
                let _ = SetWindowPos(
                    self.secondary,
                    None,
                    r.left,
                    r.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW,
                );
            }
        }
    }

    /// The folder moved into a tab and the window was asked to close.
    fn done(mut self) {
        wait_for_window_closed(self.secondary, Duration::from_millis(800));
        if unsafe { !IsWindow(Some(self.secondary)).as_bool() } {
            self.home = None;
        }
    }
}

impl Handoff {
    /// The window stays a window of its own: show it again where it was, and bring it to the
    /// front when `focus` (a tab dragged out stays behind its window, as Explorer leaves it).
    fn show_again(mut self, focus: bool) {
        let Some(r) = self.home.take() else { return };
        unsafe {
            if IsWindow(Some(self.secondary)).as_bool() {
                show_window_back(self.secondary, r);
                if focus {
                    util::focus_window(self.secondary);
                }
            }
        }
    }
}

/// Show a window that was moved off screen. It goes back to `home` only while it is still off
/// screen: Explorer may have placed it since (a dragged-out tab ends up under the mouse), and that
/// place is the right one.
fn show_window_back(h: HWND, home: RECT) {
    unsafe {
        let mut now = RECT::default();
        let off_screen = GetWindowRect(h, &mut now).is_ok() && now.left <= OFF_SCREEN / 2;
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let flags = if off_screen { flags } else { flags | SWP_NOMOVE };
        let _ = SetWindowPos(h, None, home.left, home.top, 0, 0, flags);
    }
}

impl Drop for Handoff {
    fn drop(&mut self) {
        if let Some(r) = self.home.take() {
            unsafe {
                if IsWindow(Some(self.secondary)).as_bool() {
                    show_window_back(self.secondary, r);
                }
            }
        }
    }
}

/// Watches the window a tab may have been dragged out of, from a thread of its own (the worker can
/// sit in a COM call to a busy Explorer for a while), and puts the new window back on screen the
/// moment Explorer removes that tab.
struct TearOutWatch {
    stop: std::sync::Arc<AtomicBool>,
    torn: std::sync::Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TearOutWatch {
    fn start(secondary: HWND, home: RECT, source: HWND, tabs_before: usize) -> Self {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let torn = std::sync::Arc::new(AtomicBool::new(false));
        let (stop2, torn2) = (stop.clone(), torn.clone());
        let (sec, src) = (secondary.0 as isize, source.0 as isize);
        let thread = std::thread::spawn(move || {
            let (sec, src) = (HWND(sec as *mut _), HWND(src as *mut _));
            let deadline = Instant::now() + Duration::from_millis(2600);
            while !stop2.load(Ordering::Acquire) && Instant::now() < deadline {
                if shell_tab_children(src).len() < tabs_before {
                    torn2.store(true, Ordering::Release);
                    show_window_back(sec, home);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        TearOutWatch { stop, torn, thread: Some(thread) }
    }

    fn torn(&self) -> bool {
        self.torn.load(Ordering::Acquire)
    }

    /// Stop watching; true when the tab did leave its window.
    fn finish(mut self) -> bool {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.torn()
    }
}

/// What came of waiting on a new File Explorer window.
enum NewWindow {
    /// The folder it opened, to move into a tab.
    Folder(CapturedLocation),
    /// It is a tab dragged out of `source`: Explorer removed that tab from it.
    TornOut,
    /// It closed, or never registered a folder in time.
    Nothing,
}

/// Wait for `secondary` to register its folder, watching `source` (the File Explorer window in
/// use before it, with its tab count then) for the tab Explorer removes when one is dragged out.
/// A dragged-out tab shows a folder `source` still has open until Explorer removes it about
/// 0.2 s later, so a folder `source` already shows is held back that long before it counts.
fn wait_for_new_window(
    secondary: HWND,
    source: Option<(HWND, usize)>,
    watch: Option<&TearOutWatch>,
    source_is_primary: Option<HWND>,
    cached_sw: Option<&IShellWindows>,
) -> NewWindow {
    let deadline = Instant::now() + Duration::from_millis(2500);
    // A dragged-out tab leaves its window within about 0.25 s: until then only watch the tab
    // count, without calling into the new window while Explorer builds it.
    let quiet_until = source.map(|_| Instant::now() + Duration::from_millis(300));
    let mut owned_sw: Option<IShellWindows> = None;
    let mut found: Option<(CapturedLocation, Instant)> = None;
    let mut source_tabs: Option<Option<PrimaryTabs>> = None;
    let mut finder = BrowserPoll::new(secondary, None, 0);
    loop {
        let quiet = quiet_until.is_some_and(|t| Instant::now() < t);
        if unsafe { !IsWindow(Some(secondary)).as_bool() } {
            return NewWindow::Nothing;
        }
        if watch.is_some_and(TearOutWatch::torn) {
            return NewWindow::TornOut;
        }
        if let Some((src, tabs_before)) = source {
            if shell_tab_children(src).len() < tabs_before {
                return NewWindow::TornOut;
            }
        }
        if found.is_none() && !quiet {
            let sw = match cached_sw {
                Some(sw) => Some(sw),
                None => {
                    if owned_sw.is_none() {
                        owned_sw = open_shell_windows();
                    }
                    owned_sw.as_ref()
                }
            };
            if let Some(loc) = sw.and_then(|sw| finder.poll(sw)).and_then(|b| capture_browser_location(&b)) {
                found = Some((loc, Instant::now()));
            }
        }
        if let Some((loc, at)) = &found {
            let open_in_source = source_is_primary.is_some_and(|p| {
                source_tabs
                    .get_or_insert_with(|| read_primary_tabs(p, cached_sw))
                    .as_ref()
                    .is_some_and(|t| find_matching_tab(t, &loc.folder, true).is_some())
            });
            if !open_in_source || at.elapsed() >= Duration::from_millis(500) {
                return NewWindow::Folder(found.take().unwrap().0);
            }
        }
        if Instant::now() >= deadline {
            return match found {
                Some((loc, _)) => NewWindow::Folder(loc),
                None => NewWindow::Nothing,
            };
        }
        std::thread::sleep(Duration::from_millis(if quiet { 5 } else { 15 }));
    }
}

fn merge_window(
    secondary: HWND,
    ignore_bypass: bool,
    cached_sw: Option<&IShellWindows>,
) -> Option<HashMap<isize, Vec<isize>>> {
    if secondary.is_invalid() || unsafe { !IsWindow(Some(secondary)).as_bool() } {
        return None;
    }
    if !is_class_w(secondary, CABINET_CLASS_W) {
        return None;
    }
    let sec_raw = secondary.0 as isize;
    let mut initial_cabs: Option<Vec<(isize, bool, Vec<isize>)>> = None;

    if !ignore_bypass {
        if is_detached(sec_raw) {
            return None;
        }
        if tracker().lock().map(|tr| tr.is_known(sec_raw)).unwrap_or(false) {
            return None;
        }
        let now = Instant::now();
        if let Ok(mut s) = suppressor().lock() {
            if s.is_suppressed(sec_raw, now) {
                return None;
            }
        }
        let tabs = shell_tab_children(secondary).len();
        if tabs > 1 {
            mark_detached(sec_raw);
            let snap = snapshot_cabinet_tabs();
            if let Ok(mut tr) = tracker().lock() {
                tr.admit(sec_raw, &snap, now);
            }
            return Some(snap);
        }
        if is_key_down(VK_SHIFT) {
            mark_detached(sec_raw);
            let snap = snapshot_cabinet_tabs();
            if let Ok(mut tr) = tracker().lock() {
                tr.admit(sec_raw, &snap, now);
            }
            return Some(snap);
        }
        // Single EnumWindows pass reused for tear-out detection and primary window selection.
        let cabs_full = enum_cabinets_with_tabs();
        let snap: HashMap<isize, Vec<isize>> = cabs_full.iter().map(|(h, _, t)| (*h, t.clone())).collect();
        if check_and_mark_tear_out_in(sec_raw, &snap) {
            return Some(snap);
        }
        let fg_was_cabinet = tracker()
            .lock()
            .map(|tr| tr.last_fg_cabinet.is_some())
            .unwrap_or(false);
        let dragging = wait_is_tab_tear_drag(secondary, fg_was_cabinet);
        if should_bypass_merge(false, dragging, tabs) {
            if dragging {
                mark_detached(sec_raw);
                let post_drag = snapshot_cabinet_tabs();
                if let Ok(mut tr) = tracker().lock() {
                    tr.admit(sec_raw, &post_drag, Instant::now());
                }
                return Some(post_drag);
            }
            return None;
        }
        initial_cabs = Some(cabs_full);
    }

    let cabs_full = initial_cabs.unwrap_or_else(enum_cabinets_with_tabs);
    let cabs: Vec<(isize, bool, usize)> = cabs_full.iter().map(|(h, iconic, t)| (*h, *iconic, t.len())).collect();
    let activated = tracker().lock().map(|tr| tr.activated.clone()).unwrap_or_default();
    let Some(primary_raw) = pick_primary_window(&cabs, sec_raw, &activated) else {
        // This is the only File Explorer window: remember it so later tab tear-outs can compare against it.
        let snap: HashMap<isize, Vec<isize>> = cabs_full.into_iter().map(|(h, _, t)| (h, t)).collect();
        if let Ok(mut tr) = tracker().lock() {
            let now = Instant::now();
            tr.admit(sec_raw, &snap, now);
            tr.last_fg_cabinet = Some(sec_raw);
            FG_IS_CABINET.store(true, Ordering::Release);
        }
        return Some(snap);
    };
    let primary = HWND(primary_raw as *mut _);

    // The File Explorer window in use before this one appeared: the one a tab leaves when it is
    // dragged out (its tab count from before, as the tracker last saw it).
    let source = (!ignore_bypass && !launched_by_glasspier_recently())
        .then(|| tracker().lock().ok().and_then(|tr| {
            let src = tr.last_fg_cabinet.filter(|&c| c != sec_raw)?;
            let before = tr.cabinets.get(&src).map_or(0, Vec::len);
            Some((src, before))
        }))
        .flatten()
        .filter(|&(src, _)| unsafe { IsWindow(Some(HWND(src as *mut _))).as_bool() })
        .map(|(src, before)| (HWND(src as *mut _), before, shell_tab_children(HWND(src as *mut _)).len()));
    let keep_as_torn_out = || {
        keep_quiet_for(Duration::from_millis(700));
        mark_detached(sec_raw);
        let snap = snapshot_cabinet_tabs();
        if let Ok(mut tr) = tracker().lock() {
            tr.admit(sec_raw, &snap, Instant::now());
        }
        Some(snap)
    };
    if source.is_some_and(|(_, before, now)| now < before) {
        // Explorer can remove the dragged tab before it even shows the window it became.
        return keep_as_torn_out();
    }
    let source = source.map(|(src, before, now)| (src, before.max(now)));

    if let Ok(mut s) = suppressor().lock() {
        let now = Instant::now();
        s.suppress(sec_raw, now, Duration::from_secs(4));
        s.suppress(primary_raw, now, Duration::from_secs(4));
    }
    let prof_begin = crate::prof::Scope::new("xt_begin", 0, 0);
    let mut handoff = Handoff::begin(primary, secondary, cached_sw, source.is_none());
    drop(prof_begin);
    let source_is_primary = source.filter(|&(src, _)| src == primary).map(|_| primary);
    let watch = source.zip(handoff.home).map(|((src, before), home)| TearOutWatch::start(secondary, home, src, before));
    let prof_wait = crate::prof::Scope::new("xt_wait", 0, 0);
    let waited = wait_for_new_window(secondary, source, watch.as_ref(), source_is_primary, cached_sw);
    let waited = if watch.is_some_and(TearOutWatch::finish) { NewWindow::TornOut } else { waited };
    drop(prof_wait);
    let src = match waited {
        NewWindow::Folder(loc) => loc,
        NewWindow::TornOut => {
            handoff.show_again(false);
            return keep_as_torn_out();
        }
        NewWindow::Nothing => {
            // No location to move (a special folder, or Explorer was slow): leave this window as it
            // is, and remember it so each later activation does not wait 2.5 s for it again.
            handoff.show_again(true);
            let snap = snapshot_cabinet_tabs();
            if let Ok(mut tr) = tracker().lock() {
                tr.admit(sec_raw, &snap, Instant::now());
            }
            return Some(snap);
        }
    };

    // Re-check tear-out AFTER waiting in case Explorer created `secondary` right before
    // removing the torn-off tab from its source window.
    if !ignore_bypass {
        let post_wait_snap = snapshot_cabinet_tabs();
        if post_wait_snap.get(&sec_raw).is_some_and(|t| t.len() > 1) {
            handoff.show_again(false);
            let post_wait_snap = snapshot_cabinet_tabs();
            mark_detached(sec_raw);
            if let Ok(mut tr) = tracker().lock() {
                tr.admit(sec_raw, &post_wait_snap, Instant::now());
            }
            return Some(post_wait_snap);
        }
        if check_and_mark_tear_out_in(sec_raw, &post_wait_snap) {
            handoff.show_again(false);
            return Some(snapshot_cabinet_tabs());
        }
    }

    // Not a dragged-out tab after all: take the window off the screen now.
    handoff.move_off_screen();
    handoff.park();
    let prof_open = crate::prof::Scope::new("xt_open", 0, 0);
    let merged = open_location_in_primary(primary, &src, true, Some(secondary), handoff.tabs.as_ref(), cached_sw);
    drop(prof_open);
    let _prof_rest = crate::prof::Scope::new("xt_close", 0, 0);
    if merged {
        if unsafe { IsWindow(Some(secondary)).as_bool() } {
            close_cabinet_completely(secondary);
        }
        util::focus_window(primary);
        handoff.done();
    } else {
        handoff.show_again(true);
    }
    let post_snap = snapshot_cabinet_tabs();
    if let Ok(mut tr) = tracker().lock() {
        let now = Instant::now();
        if !merged {
            // Keep the window the merge could not move instead of retrying it forever.
            tr.admit(sec_raw, &post_snap, now);
        }
        tr.admit(primary_raw, &post_snap, now);
        tr.recent_loss.clear();
        tr.last_fg_cabinet = Some(primary_raw);
        tr.activated.insert(primary_raw, now);
        FG_IS_CABINET.store(true, Ordering::Release);
    }
    Some(post_snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_sync_that_cannot_be_sent_does_not_block_the_next_ones() {
        // the worker thread is gone (merging was turned off): nobody would clear the flag
        post_sync_tabs(0);
        assert!(!SYNC_PENDING.load(Ordering::Acquire));
    }

    #[test]
    fn tab_title_changes_are_watched_in_explorer_only() {
        assert_eq!(name_hook_pids(10, 10), vec![10], "folders in the shell's process");
        assert_eq!(name_hook_pids(10, 20), vec![10, 20], "folders in a separate process");
        assert_eq!(name_hook_pids(10, 0), vec![10]);
        // Explorer not found yet: watch everything, as before, until it shows up
        assert_eq!(name_hook_pids(0, 0), vec![0]);
    }

    #[test]
    fn bypass_allows_shift_drag_and_multi_tab_windows() {
        assert!(!should_bypass_merge(false, false, 0));
        assert!(!should_bypass_merge(false, false, 1));
        assert!(should_bypass_merge(true, false, 1));
        assert!(should_bypass_merge(false, true, 1));
        assert!(should_bypass_merge(false, false, 2));
    }

    #[test]
    fn window_move_distinguishes_double_click_from_tab_tear_drag() {
        let start = RECT { left: 200, top: 150, right: 1000, bottom: 750 };
        let jitter = RECT { left: 205, top: 158, right: 1005, bottom: 758 };
        let dragged = RECT { left: 260, top: 150, right: 1060, bottom: 750 };
        assert!(!window_moved_significantly(start, start));
        assert!(!window_moved_significantly(start, jitter));
        assert!(window_moved_significantly(start, dragged));
    }

    #[test]
    fn pick_primary_prefers_last_used_then_non_minimized_then_topmost() {
        let none = HashMap::new();
        assert_eq!(pick_primary_window(&[(10, false, 1)], 10, &none), None);
        // Nothing used yet: the frontmost window that is not minimized, whatever its tab count.
        assert_eq!(pick_primary_window(&[(10, false, 1), (20, true, 5), (30, false, 1)], 10, &none), Some(30));
        assert_eq!(pick_primary_window(&[(10, false, 1), (20, true, 1), (30, true, 1)], 10, &none), Some(20));
        // The window used last wins over a frontmost or bigger one, even when minimized.
        let t0 = Instant::now();
        let used = HashMap::from([(20, t0), (30, t0 + Duration::from_secs(1))]);
        assert_eq!(pick_primary_window(&[(20, false, 9), (40, false, 1), (30, true, 1)], 0, &used), Some(30));
        // The new window itself is never the target, even if it was in front.
        assert_eq!(pick_primary_window(&[(20, false, 1), (30, false, 1)], 30, &used), Some(20));
    }

    #[test]
    fn merge_plan_avoids_duplicate_when_active_tab_matches() {
        assert_eq!(decide_merge_plan(true), MergePlan::FocusExisting);
        assert_eq!(decide_merge_plan(false), MergePlan::OpenNewTab);
    }

    #[test]
    fn suppressor_blocks_duplicate_events_until_ttl_expires() {
        let mut s = RecentSuppressor::default();
        let t0 = Instant::now();
        assert!(!s.is_suppressed(42, t0));
        s.suppress(42, t0, Duration::from_secs(2));
        assert!(s.is_suppressed(42, t0 + Duration::from_millis(500)));
        assert!(!s.is_suppressed(99, t0 + Duration::from_millis(500)));
        assert!(!s.is_suppressed(42, t0 + Duration::from_secs(3)));
    }

    #[test]
    fn tab_tracker_detects_tear_out_by_reparent_drop_or_recent_loss() {
        let t0 = Instant::now();
        let mut tr = TabTracker::default();
        let initial = HashMap::from([(100, vec![1, 2])]);
        tr.on_foreground(Some(100), &initial, t0);

        // Case 1: Explorer re-parents tab 2 into new window 200 while 100 drops to [1]
        let reparented = HashMap::from([(100, vec![1]), (200, vec![2])]);
        assert_eq!(tr.detect_tear_out_source(&reparented, 200, t0 + Duration::from_millis(80)), Some(100));

        // Case 2: Explorer destroys tab 2 and spawns new tab 99 in window 200
        let new_tab = HashMap::from([(100, vec![1]), (200, vec![99])]);
        assert_eq!(tr.detect_tear_out_source(&new_tab, 200, t0 + Duration::from_millis(80)), Some(100));

        // Case 3: Explorer updated window 100 first (sync recorded recent_loss), then window 200 appears 60ms later
        let after_drop = HashMap::from([(100, vec![1])]);
        tr.sync(&after_drop, t0 + Duration::from_millis(50));
        let then_show = HashMap::from([(100, vec![1]), (200, vec![99])]);
        assert_eq!(tr.detect_tear_out_source(&then_show, 200, t0 + Duration::from_millis(120)), Some(100));
    }

    #[test]
    fn tab_tracker_does_not_confuse_desktop_open_or_win_e_with_tear_out() {
        let t0 = Instant::now();
        let mut tr = TabTracker::default();
        let initial = HashMap::from([(100, vec![1, 2])]);
        tr.on_foreground(Some(100), &initial, t0);

        // Win+E while Explorer 100 is foreground (100 still has 2 tabs) -> NOT a tear-out
        let win_e = HashMap::from([(100, vec![1, 2]), (200, vec![99])]);
        assert_eq!(tr.detect_tear_out_source(&win_e, 200, t0 + Duration::from_millis(80)), None);

        // Close a tab (Ctrl+W -> 100 drops to 1 tab), then click Desktop -> clears recent_loss
        tr.sync(&HashMap::from([(100, vec![1])]), t0 + Duration::from_millis(100));
        tr.on_foreground(None, &HashMap::from([(100, vec![1])]), t0 + Duration::from_millis(200));
        let desktop_open = HashMap::from([(100, vec![1]), (300, vec![88])]);
        assert_eq!(tr.detect_tear_out_source(&desktop_open, 300, t0 + Duration::from_millis(300)), None);
    }

    #[test]
    fn tab_tracker_sync_does_not_admit_unmerged_new_cabinet() {
        let t0 = Instant::now();
        let mut tr = TabTracker::default();
        tr.reset(&HashMap::from([(100, vec![1])]));
        assert!(tr.is_known(100));

        // A brand-new Explorer window 200 appears while a sync runs before merge_window(200)
        let snap = HashMap::from([(100, vec![1, 2]), (200, vec![3])]);
        tr.sync(&snap, t0 + Duration::from_millis(50));
        assert!(tr.is_known(100));
        assert!(!tr.is_known(200), "sync must not silently mark unmerged cabinet 200 as known");

        // Explicitly admitting a kept window marks it known
        tr.admit(200, &snap, t0 + Duration::from_millis(60));
        assert!(tr.is_known(200));
    }

    #[test]
    fn explorer_pid_filter_skips_unrelated_processes() {
        assert!(!is_tracked_explorer_pid(0, 1234, 0));
        // Before any shell/cabinet PID is discovered, allow fallback inspection
        assert!(is_tracked_explorer_pid(9999, 0, 0));
        // Once shell PID is known, only shell or cabinet PIDs pass
        assert!(is_tracked_explorer_pid(1234, 1234, 0));
        assert!(!is_tracked_explorer_pid(5678, 1234, 0));
        // Separate folder process setting: cabinet PID also passes
        assert!(is_tracked_explorer_pid(5678, 1234, 5678));
    }

    #[test]
    fn explorer_fg_filter_skips_non_explorer_to_non_explorer_switches() {
        assert!(!should_forward_fg_to_explorer_worker(false, false));
        assert!(should_forward_fg_to_explorer_worker(true, false));
        assert!(should_forward_fg_to_explorer_worker(false, true));
        assert!(should_forward_fg_to_explorer_worker(true, true));
    }

    #[test]
    fn uia_tab_candidates_prioritize_exact_name_then_prefix_then_index() {
        let tabs = vec![
            "Hồ sơ máy 3600A".to_string(),
            "19. Healthsky".to_string(),
            "so giá".to_string(),
        ];
        // Exact name match wins even if index differs from ShellTabWindowClass order
        assert_eq!(pick_uia_tab_candidates(&tabs, "19. Healthsky", 2), vec![1, 2]);
        // Duplicate folder names: preferred index comes first, then remaining matches
        let dupes = vec!["docs".to_string(), "so giá".to_string(), "Docs".to_string()];
        assert_eq!(pick_uia_tab_candidates(&dupes, "docs", 2), vec![2, 0]);
        // Suffix variant still matches via prefix
        let suffixed = vec!["19. Healthsky - File Explorer".to_string(), "so giá".to_string()];
        assert_eq!(pick_uia_tab_candidates(&suffixed, "19. Healthsky", 1), vec![0, 1]);
    }

    #[test]
    fn folder_path_normalization_matches_cross_namespace_and_casing() {
        assert_eq!(
            normalize_fs_path(r"\\?\C:\Users\N5\OneDrive\Desktop\so giá\"),
            normalize_fs_path(r"c:/users/n5/onedrive/desktop/so giá")
        );
        assert_eq!(normalize_fs_path(r"C:\"), r"c:\");
        assert!(same_folder_keys(
            Some(r"C:\Users\N5\OneDrive\Desktop\so giá"),
            Some(r"c:\users\n5\onedrive\desktop\so giá\"),
            Some(r"Desktop\so giá"),
            Some(r"::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\Desktop\so giá"),
        ));
        assert!(!same_folder_keys(
            Some(r"C:\Users\N5\OneDrive\Desktop\so giá"),
            Some(r"C:\Users\N5\OneDrive\Desktop\pap"),
            None,
            None,
        ));
        // Virtual non-filesystem folders match via parsing name
        assert!(same_folder_keys(
            None,
            None,
            Some("::{645FF040-5081-101B-9F08-00AA002F954E}"),
            Some("::{645ff040-5081-101b-9f08-00aa002f954e}"),
        ));
    }

    #[test]
    fn active_tab_detection_uses_topmost_zorder_tab_not_ws_visible() {
        assert!(is_tab_hwnd_active_in_zorder(&[300, 100, 200], 300));
        assert!(!is_tab_hwnd_active_in_zorder(&[300, 100, 200], 100));
        assert!(!is_tab_hwnd_active_in_zorder(&[], 100));
    }

    #[test]
    fn tear_drag_motion_requires_both_window_and_cursor_movement() {
        let w0 = RECT { left: 100, top: 100, right: 900, bottom: 700 };
        let w_moved = RECT { left: 260, top: 200, right: 1060, bottom: 800 };
        let c0 = POINT { x: 400, y: 300 };
        let c_still = POINT { x: 405, y: 302 };
        let c_moved = POINT { x: 560, y: 400 };
        // Windows 11 cascading a newly opened window while cursor sits on Desktop icon -> NOT a drag
        assert!(!is_genuine_tear_drag_motion(w0, w_moved, c0, c_still));
        // Cursor moved slightly without window moving -> NOT a drag
        assert!(!is_genuine_tear_drag_motion(w0, w0, c0, c_moved));
        // Both window and cursor moved together -> genuine tear-out drag
        assert!(is_genuine_tear_drag_motion(w0, w_moved, c0, c_moved));
    }

    #[test]
    fn cookie_probe_order_prioritizes_new_cookies_then_early_then_history() {
        let skip = HashSet::from([1, 80]);
        // Initial scan (last_max = 0, new_max = 10): descending 9..2, skipping 1
        assert_eq!(build_cookie_probe_order(0, 10, &skip, 100), vec![9, 8, 7, 6, 5, 4, 3, 2]);
        // Incremental scan after new tabs opened (last_max = 80, new_max = 83):
        // 1. Fresh range descending: 82, 81 (80 skipped)
        // 2. Early boot range: 2..64 (1 skipped)
        // 3. Historical range descending: 79..64
        let order = build_cookie_probe_order(80, 83, &skip, 10);
        assert_eq!(order, vec![82, 81, 2, 3, 4, 5, 6, 7, 8, 9]);
        // Empty / invalid bounds
        assert!(build_cookie_probe_order(0, 1, &skip, 100).is_empty());
        assert!(build_cookie_probe_order(0, 50, &skip, 0).is_empty());
    }

    #[test]
    fn normalized_leaf_extracts_final_folder_segment() {
        assert_eq!(normalized_leaf(r"c:\users\n5\onedrive\desktop\so giá"), "so giá");
        assert_eq!(normalized_leaf(r"d:\code\xtender"), "xtender");
        assert_eq!(normalized_leaf("single"), "single");
    }
}
