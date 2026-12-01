//! Single-window tabbed File Explorer mode (browser-like behavior for Windows 11).
//!
//! When enabled, WinDock watches for newly shown `CabinetWClass` windows on a dedicated STA
//! worker thread using `SetWinEventHook` (zero DLL injection into `explorer.exe`). Whenever
//! a second File Explorer window opens, WinDock reads its folder PIDL (and optional `/select`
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

use windows::core::Interface;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_SHIFT};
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

/// Zero-allocation stack UTF-16 class name check for high-frequency WinEvent/Enum callbacks.
fn is_class_w(h: HWND, want: &[u16]) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
    n == want.len() && &buf[..n] == want
}

fn post_sync_tabs(tid: u32) {
    if !SYNC_PENDING.swap(true, Ordering::AcqRel) {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_SYNC_TABS, WPARAM(0), LPARAM(0));
        }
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

/// Tracks each open `CabinetWClass` window's `ShellTabWindowClass` children so WinDock can
/// distinguish tearing a tab out into a new browser-like window from opening a new folder.
#[derive(Default)]
struct TabTracker {
    cabinets: HashMap<isize, Vec<isize>>,
    recent_loss: HashMap<isize, Instant>,
    last_fg_cabinet: Option<isize>,
}

impl TabTracker {
    /// Update tab lists and tab-loss timestamps ONLY for already-known cabinets (never silently
    /// admitting newly spawned cabinets before `merge_window` has inspected them).
    fn sync(&mut self, cur: &HashMap<isize, Vec<isize>>, now: Instant) {
        self.recent_loss.retain(|k, t| cur.contains_key(k) && now.saturating_duration_since(*t) <= TAB_LOSS_WINDOW);
        self.cabinets.retain(|k, _| cur.contains_key(k));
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

/// Choose the primary `CabinetWClass` window to absorb tabs into.
/// `candidates` is ordered topmost-first in Z-order as `(hwnd, is_minimized, tab_count)`.
/// Prefers the window with the most tabs, then non-minimized, then topmost in Z-order.
fn pick_primary_window(candidates: &[(isize, bool, usize)], exclude: isize) -> Option<isize> {
    candidates
        .iter()
        .enumerate()
        .filter(|&(_, &(h, _, _))| h != 0 && h != exclude)
        .max_by_key(|&(idx, &(_, iconic, tabs))| (tabs, !iconic, usize::MAX - idx))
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
        std::thread::spawn(worker_main);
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
        merge_all_existing();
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
        WORKER_TID.store(tid, Ordering::SeqCst);
        WORKER_STATE.store(WORKER_RUNNING, Ordering::SeqCst);

        if !ENABLED.load(Ordering::SeqCst) {
            WORKER_TID.compare_exchange(tid, 0, Ordering::SeqCst, Ordering::SeqCst).ok();
            WORKER_STATE.store(WORKER_STOPPED, Ordering::SeqCst);
            CoUninitialize();
            return;
        }

        // Seed initial shell PID and snapshot of existing File Explorer windows and their tabs.
        refresh_shell_pid();
        if let Ok(mut tr) = tracker().lock() {
            tr.reset(&snapshot_cabinet_tabs());
            let fg = GetForegroundWindow();
            tr.last_fg_cabinet = (!fg.is_invalid() && is_class_w(fg, CABINET_CLASS_W)).then_some(fg.0 as isize);
            FG_IS_CABINET.store(tr.last_fg_cabinet.is_some(), Ordering::Release);
        }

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
        let hook_name = SetWinEventHook(
            EVENT_OBJECT_NAMECHANGE,
            EVENT_OBJECT_NAMECHANGE,
            None,
            Some(win_event_cb),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        if MERGE_ON_START.swap(false, Ordering::SeqCst) {
            let _ = PostThreadMessageW(tid, WM_MERGE_ALL, WPARAM(0), LPARAM(0));
        }

        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !ENABLED.load(Ordering::SeqCst) {
                break;
            }
            match msg.message {
                WM_MERGE_WINDOW => {
                    let h = HWND(msg.wParam.0 as *mut _);
                    merge_window(h, false);
                }
                WM_MERGE_ALL => {
                    merge_all_existing();
                }
                WM_SYNC_TABS => {
                    SYNC_PENDING.store(false, Ordering::Release);
                    let snap = snapshot_cabinet_tabs();
                    if let Ok(mut tr) = tracker().lock() {
                        tr.sync(&snap, Instant::now());
                    }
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
                        merge_window(h, false);
                    }
                }
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        if !hook_show.is_invalid() {
            let _ = UnhookWinEvent(hook_show);
        }
        if !hook_fg.is_invalid() {
            let _ = UnhookWinEvent(hook_fg);
        }
        if !hook_name.is_invalid() {
            let _ = UnhookWinEvent(hook_name);
        }
        WORKER_TID.compare_exchange(tid, 0, Ordering::SeqCst, Ordering::SeqCst).ok();
        FG_IS_CABINET.store(false, Ordering::Release);
        WORKER_STATE.store(WORKER_STOPPED, Ordering::SeqCst);
        // If re-enabled while shutting down, spin up the replacement worker cleanly.
        if ENABLED.load(Ordering::SeqCst)
            && WORKER_STATE.compare_exchange(WORKER_STOPPED, WORKER_STARTING, Ordering::SeqCst, Ordering::SeqCst).is_ok()
        {
            std::thread::spawn(worker_main);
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

/// Top-level `CabinetWClass` windows in Z-order: `(hwnd, is_minimized, tab_count)`.
fn enum_cabinets() -> Vec<(isize, bool, usize)> {
    enum_cabinets_with_tabs()
        .into_iter()
        .map(|(h, iconic, tabs)| (h, iconic, tabs.len()))
        .collect()
}

/// Distinguish an active tab tear-out drag from a normal double-click on a Desktop folder
/// or shortcut (where `VK_LBUTTON` is still briefly held down when `CabinetWClass` appears).
fn wait_is_tab_tear_drag(secondary: HWND) -> bool {
    if !is_key_down(VK_LBUTTON) {
        return false;
    }
    let mut start = RECT::default();
    let has_rect = unsafe { GetWindowRect(secondary, &mut start).is_ok() };
    let deadline = Instant::now() + Duration::from_millis(380);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        if has_rect {
            let mut cur = RECT::default();
            if unsafe { GetWindowRect(secondary, &mut cur).is_ok() } && window_moved_significantly(start, cur) {
                return true;
            }
        }
        if !is_key_down(VK_LBUTTON) {
            // Left button released without dragging the window: normal double-click!
            return false;
        }
    }
    // Left button stayed held for >380ms: treat as intentional tab tear-out drag.
    true
}

/// All `ShellTabWindowClass` child HWNDs belonging to a `CabinetWClass` window.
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

fn active_tab_child(cabinet: HWND) -> Option<HWND> {
    let tabs = shell_tab_children(cabinet);
    tabs.iter()
        .copied()
        .find(|&h| unsafe { IsWindowVisible(h).as_bool() })
        .or_else(|| tabs.first().copied())
}

fn open_shell_windows() -> Option<IShellWindows> {
    unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok() }
}

/// Find the `IShellBrowser` for a given `CabinetWClass` window inside an existing `IShellWindows`.
fn find_shell_browser_in(windows: &IShellWindows, cabinet: HWND, tab_hwnd: Option<HWND>) -> Option<IShellBrowser> {
    unsafe {
        let count = windows.Count().ok()?;
        let mut fallback: Option<IShellBrowser> = None;
        for i in 0..count {
            let mut v = windows::Win32::System::Variant::VARIANT::default();
            (*v.Anonymous.Anonymous).vt = windows::Win32::System::Variant::VT_I4;
            (*v.Anonymous.Anonymous).Anonymous.lVal = i;
            let Ok(disp) = windows.Item(&v) else { continue };
            let Ok(sp) = disp.cast::<IServiceProvider>() else { continue };
            let Ok(browser) = sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else { continue };
            let Ok(bhwnd) = browser.GetWindow() else { continue };
            let root = GetAncestor(bhwnd, GA_ROOT);
            let belongs = bhwnd == cabinet || root == cabinet;
            if !belongs {
                continue;
            }
            if let Some(want) = tab_hwnd {
                let view_matches = browser
                    .QueryActiveShellView()
                    .ok()
                    .and_then(|v| v.GetWindow().ok())
                    .is_some_and(|vh| vh == want || IsChild(want, vh).as_bool());
                if bhwnd == want || view_matches {
                    return Some(browser);
                }
            } else {
                let view_visible = browser
                    .QueryActiveShellView()
                    .ok()
                    .and_then(|v| v.GetWindow().ok())
                    .is_some_and(|vh| IsWindowVisible(vh).as_bool());
                if view_visible || IsWindowVisible(bhwnd).as_bool() {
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

/// Find the `IShellBrowser` for a given `CabinetWClass` window, optionally matching a specific
/// `ShellTabWindowClass` child HWND.
fn find_shell_browser(cabinet: HWND, tab_hwnd: Option<HWND>) -> Option<IShellBrowser> {
    let windows = open_shell_windows()?;
    find_shell_browser_in(&windows, cabinet, tab_hwnd)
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

fn wait_for_location(cabinet: HWND, timeout: Duration) -> Option<CapturedLocation> {
    let deadline = Instant::now() + timeout;
    let mut shell_windows = open_shell_windows();
    loop {
        if unsafe { !IsWindow(Some(cabinet)).as_bool() } {
            return None;
        }
        if shell_windows.is_none() {
            shell_windows = open_shell_windows();
        }
        if let Some(sw) = &shell_windows {
            if let Some(browser) = find_shell_browser_in(sw, cabinet, None) {
                if let Some(loc) = capture_browser_location(&browser) {
                    return Some(loc);
                }
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(40));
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
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn wait_for_tab_browser(primary: HWND, tab_hwnd: HWND, timeout: Duration) -> Option<IShellBrowser> {
    let deadline = Instant::now() + timeout;
    let mut shell_windows = open_shell_windows();
    loop {
        if shell_windows.is_none() {
            shell_windows = open_shell_windows();
        }
        if let Some(sw) = &shell_windows {
            if let Some(b) = find_shell_browser_in(sw, primary, Some(tab_hwnd)) {
                // Ensure its active shell view is ready before calling BrowseObject.
                if unsafe { b.QueryActiveShellView().is_ok() } {
                    return Some(b);
                }
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(30));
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

fn primary_has_folder(primary: HWND, target: &OwnedPidl, check_all_tabs: bool) -> bool {
    let Some(sw) = open_shell_windows() else { return false };
    if !check_all_tabs {
        return find_shell_browser_in(&sw, primary, active_tab_child(primary))
            .and_then(|b| capture_browser_location(&b))
            .map(|cur| unsafe { ILIsEqual(cur.folder.0 as *const _, target.0 as *const _).as_bool() })
            .unwrap_or(false);
    }
    for tab in shell_tab_children(primary) {
        if let Some(cur) = find_shell_browser_in(&sw, primary, Some(tab)).and_then(|b| capture_browser_location(&b)) {
            if unsafe { ILIsEqual(cur.folder.0 as *const _, target.0 as *const _).as_bool() } {
                return true;
            }
        }
    }
    false
}

fn open_location_in_primary(primary: HWND, src: &CapturedLocation, dedupe_all_tabs: bool) -> bool {
    let matches_existing = primary_has_folder(primary, &src.folder, dedupe_all_tabs);

    match decide_merge_plan(matches_existing) {
        MergePlan::FocusExisting => {
            if let Some(sel) = &src.selected {
                if let Some(b) = find_shell_browser(primary, active_tab_child(primary)) {
                    select_item_in_browser(&b, sel);
                }
            }
            true
        }
        MergePlan::OpenNewTab => {
            let was_iconic = unsafe { IsIconic(primary).as_bool() };
            if was_iconic {
                if let Ok(mut s) = suppressor().lock() {
                    s.suppress(primary.0 as isize, Instant::now(), Duration::from_secs(3));
                }
                util::restore_window(primary);
                std::thread::sleep(Duration::from_millis(120));
            }
            let before = shell_tab_children(primary);
            let mut new_tab = None;

            // 1. Direct WM_COMMAND 0xA21B to active ShellTabWindowClass (works even in background).
            if let Some(tab_host) = active_tab_child(primary) {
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
                std::thread::sleep(Duration::from_millis(60));
                util::send_keys(&[VK_CONTROL, VIRTUAL_KEY(0x54)]); // Ctrl+T
                new_tab = wait_for_new_tab_child(primary, &before, Duration::from_millis(800));
            }

            let Some(tab_hwnd) = new_tab else {
                return false; // Keep secondary open rather than losing the user's folder.
            };

            let Some(browser) = wait_for_tab_browser(primary, tab_hwnd, Duration::from_millis(1800)) else {
                unsafe {
                    let _ = PostMessageW(Some(tab_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return false;
            };

            let mut nav_ok = unsafe { browser.BrowseObject(src.folder.0 as *const _, SBSP_SAMEBROWSER | SBSP_ABSOLUTE).is_ok() };
            if !nav_ok {
                std::thread::sleep(Duration::from_millis(150));
                nav_ok = unsafe { browser.BrowseObject(src.folder.0 as *const _, SBSP_SAMEBROWSER | SBSP_ABSOLUTE).is_ok() };
            }
            if !nav_ok {
                unsafe {
                    let _ = PostMessageW(Some(tab_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return false;
            }

            if let Some(sel) = &src.selected {
                std::thread::sleep(Duration::from_millis(160));
                select_item_in_browser(&browser, sel);
            }
            true
        }
    }
}

fn capture_all_tab_locations(cabinet: HWND) -> Option<Vec<CapturedLocation>> {
    let tabs = shell_tab_children(cabinet);
    if tabs.len() <= 1 {
        return wait_for_location(cabinet, Duration::from_millis(2500)).map(|loc| vec![loc]);
    }
    let sw = open_shell_windows()?;
    let mut locs = Vec::with_capacity(tabs.len());
    for tab in tabs {
        let browser = find_shell_browser_in(&sw, cabinet, Some(tab))?;
        let loc = capture_browser_location(&browser)?;
        locs.push(loc);
    }
    Some(locs)
}

fn merge_all_existing() {
    clear_detached();
    let cabs = enum_cabinets();
    if cabs.len() <= 1 {
        return;
    }
    let Some(primary_raw) = pick_primary_window(&cabs, 0) else { return };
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
        let Some(locs) = capture_all_tab_locations(secondary) else {
            continue;
        };
        let mut all_ok = true;
        for loc in &locs {
            if !open_location_in_primary(primary, loc, true) {
                all_ok = false;
                break;
            }
            std::thread::sleep(Duration::from_millis(90));
        }
        if all_ok {
            close_cabinet_completely(secondary);
            merged_any = true;
            std::thread::sleep(Duration::from_millis(120));
        }
    }
    if merged_any {
        util::focus_window(primary);
    }
    if let Ok(mut tr) = tracker().lock() {
        tr.reset(&snapshot_cabinet_tabs());
    }
}

fn check_and_mark_tear_out(sec_raw: isize) -> bool {
    let snap = snapshot_cabinet_tabs();
    let now = Instant::now();
    let source = tracker()
        .lock()
        .ok()
        .and_then(|mut tr| tr.detect_tear_out_source(&snap, sec_raw, now));
    if let Some(src_cab) = source {
        mark_detached(sec_raw);
        mark_detached(src_cab);
        if let Ok(mut tr) = tracker().lock() {
            tr.admit(sec_raw, &snap, now);
            tr.recent_loss.remove(&src_cab);
        }
        return true;
    }
    false
}

fn merge_window(secondary: HWND, ignore_bypass: bool) {
    if secondary.is_invalid() || unsafe { !IsWindow(Some(secondary)).as_bool() } {
        return;
    }
    if !is_class_w(secondary, CABINET_CLASS_W) {
        return;
    }
    let sec_raw = secondary.0 as isize;
    if !ignore_bypass {
        if is_detached(sec_raw) {
            return;
        }
        if tracker().lock().map(|tr| tr.is_known(sec_raw)).unwrap_or(false) {
            return;
        }
        let now = Instant::now();
        if let Ok(mut s) = suppressor().lock() {
            if s.is_suppressed(sec_raw, now) {
                return;
            }
        }
        let tabs = shell_tab_children(secondary).len();
        if tabs > 1 {
            mark_detached(sec_raw);
            if let Ok(mut tr) = tracker().lock() {
                tr.admit(sec_raw, &snapshot_cabinet_tabs(), now);
            }
            return;
        }
        if is_key_down(VK_SHIFT) {
            mark_detached(sec_raw);
            if let Ok(mut tr) = tracker().lock() {
                tr.admit(sec_raw, &snapshot_cabinet_tabs(), now);
            }
            return;
        }
        if check_and_mark_tear_out(sec_raw) {
            return;
        }
        let dragging = wait_is_tab_tear_drag(secondary);
        if should_bypass_merge(false, dragging, tabs) {
            if dragging {
                mark_detached(sec_raw);
                if let Ok(mut tr) = tracker().lock() {
                    tr.admit(sec_raw, &snapshot_cabinet_tabs(), Instant::now());
                }
            }
            return;
        }
    }

    let cabs = enum_cabinets();
    let Some(primary_raw) = pick_primary_window(&cabs, sec_raw) else {
        // This is the only File Explorer window: remember it so later tab tear-outs can compare against it.
        if let Ok(mut tr) = tracker().lock() {
            let now = Instant::now();
            tr.admit(sec_raw, &snapshot_cabinet_tabs(), now);
            tr.last_fg_cabinet = Some(sec_raw);
            FG_IS_CABINET.store(true, Ordering::Release);
        }
        return;
    };
    let primary = HWND(primary_raw as *mut _);

    // Wait for the newly spawned Explorer window to register its PIDL in IShellWindows.
    let Some(src) = wait_for_location(secondary, Duration::from_millis(2500)) else {
        return;
    };

    // Re-check tear-out AFTER waiting in case Explorer created `secondary` right before
    // removing the torn-off tab from its source window.
    if !ignore_bypass {
        if shell_tab_children(secondary).len() > 1 {
            mark_detached(sec_raw);
            if let Ok(mut tr) = tracker().lock() {
                tr.admit(sec_raw, &snapshot_cabinet_tabs(), Instant::now());
            }
            return;
        }
        if check_and_mark_tear_out(sec_raw) {
            return;
        }
    }

    if let Ok(mut s) = suppressor().lock() {
        let now = Instant::now();
        s.suppress(sec_raw, now, Duration::from_secs(3));
        s.suppress(primary_raw, now, Duration::from_secs(3));
    }

    if open_location_in_primary(primary, &src, false) {
        close_cabinet_completely(secondary);
        util::focus_window(primary);
    }
    if let Ok(mut tr) = tracker().lock() {
        let now = Instant::now();
        tr.admit(primary_raw, &snapshot_cabinet_tabs(), now);
        tr.recent_loss.clear();
        tr.last_fg_cabinet = Some(primary_raw);
        FG_IS_CABINET.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn pick_primary_prefers_most_tabs_then_non_minimized_then_topmost() {
        assert_eq!(pick_primary_window(&[(10, false, 1)], 10), None);
        assert_eq!(pick_primary_window(&[(10, false, 1), (20, true, 1), (30, false, 1)], 10), Some(30));
        assert_eq!(pick_primary_window(&[(10, false, 1), (20, true, 1), (30, true, 1)], 10), Some(20));
        // Multi-tab primary wins even if minimized behind a 1-tab window
        assert_eq!(pick_primary_window(&[(10, false, 1), (20, false, 1), (30, true, 3)], 10), Some(30));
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
}
