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

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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
/// Undocumented Windows 11 File Explorer `WM_COMMAND` sent to `ShellTabWindowClass` to open a new tab.
const CMD_NEW_TAB: usize = 0xA21B;

static WORKER_TID: AtomicU32 = AtomicU32::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
static MERGE_ON_START: AtomicBool = AtomicBool::new(false);
static SUPPRESSOR: OnceLock<Mutex<RecentSuppressor>> = OnceLock::new();

fn suppressor() -> &'static Mutex<RecentSuppressor> {
    SUPPRESSOR.get_or_init(|| Mutex::new(RecentSuppressor::default()))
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
/// is dragging a tab out of Explorer (left mouse button pressed), or the candidate already
/// holds multiple tabs.
fn should_bypass_merge(shift_held: bool, lbutton_held: bool, secondary_tab_count: usize) -> bool {
    shift_held || lbutton_held || secondary_tab_count > 1
}

/// Choose the primary `CabinetWClass` window to absorb tabs into.
/// `candidates` is ordered topmost-first in Z-order as `(hwnd, is_minimized)`.
fn pick_primary_window(candidates: &[(isize, bool)], exclude: isize) -> Option<isize> {
    candidates
        .iter()
        .copied()
        .find(|&(h, iconic)| h != 0 && h != exclude && !iconic)
        .or_else(|| candidates.iter().copied().find(|&(h, _)| h != 0 && h != exclude))
        .map(|(h, _)| h)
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
    let tid = WORKER_TID.load(Ordering::SeqCst);
    if tid != 0 {
        if merge_existing {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_MERGE_ALL, WPARAM(0), LPARAM(0));
            }
        }
        return;
    }
    MERGE_ON_START.store(merge_existing, Ordering::SeqCst);
    std::thread::spawn(worker_main);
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

fn worker_main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let tid = GetCurrentThreadId();
        // Ensure the thread message queue exists before publishing tid.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        WORKER_TID.store(tid, Ordering::SeqCst);

        if !ENABLED.load(Ordering::SeqCst) {
            WORKER_TID.store(0, Ordering::SeqCst);
            CoUninitialize();
            return;
        }

        let hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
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
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        if !hook.is_invalid() {
            let _ = UnhookWinEvent(hook);
        }
        WORKER_TID.compare_exchange(tid, 0, Ordering::SeqCst, Ordering::SeqCst).ok();
        CoUninitialize();
    }
}

unsafe extern "system" fn win_event_cb(
    _hook: HWINEVENTHOOK,
    _event: u32,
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
    if util::class_name(hwnd) == "CabinetWClass" {
        let tid = WORKER_TID.load(Ordering::Relaxed);
        if tid != 0 {
            let _ = PostThreadMessageW(tid, WM_MERGE_WINDOW, WPARAM(hwnd.0 as usize), LPARAM(0));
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

/// Top-level `CabinetWClass` windows in Z-order: `(hwnd, is_minimized)`.
fn enum_cabinets() -> Vec<(isize, bool)> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let out = &mut *(lp.0 as *mut Vec<(isize, bool)>);
        if IsWindowVisible(h).as_bool() && util::class_name(h) == "CabinetWClass" {
            out.push((h.0 as isize, IsIconic(h).as_bool()));
        }
        windows::core::BOOL(1)
    }
    let mut out: Vec<(isize, bool)> = vec![];
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// All `ShellTabWindowClass` child HWNDs belonging to a `CabinetWClass` window.
fn shell_tab_children(cabinet: HWND) -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let out = &mut *(lp.0 as *mut Vec<HWND>);
        if util::class_name(h) == "ShellTabWindowClass" {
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

/// Find the `IShellBrowser` for a given `CabinetWClass` window, optionally matching a specific
/// `ShellTabWindowClass` child HWND.
fn find_shell_browser(cabinet: HWND, tab_hwnd: Option<HWND>) -> Option<IShellBrowser> {
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;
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
    loop {
        if unsafe { !IsWindow(Some(cabinet)).as_bool() } {
            return None;
        }
        if let Some(browser) = find_shell_browser(cabinet, None) {
            if let Some(loc) = capture_browser_location(&browser) {
                return Some(loc);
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
    loop {
        if let Some(b) = find_shell_browser(primary, Some(tab_hwnd)) {
            // Ensure its active shell view is ready before calling BrowseObject.
            if unsafe { b.QueryActiveShellView().is_ok() } {
                return Some(b);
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

fn open_location_in_primary(primary: HWND, src: &CapturedLocation) -> bool {
    // Check if the primary window's active tab is already showing this exact folder.
    let active_matches = find_shell_browser(primary, active_tab_child(primary))
        .and_then(|b| capture_browser_location(&b))
        .map(|cur| unsafe { ILIsEqual(cur.folder.0 as *const _, src.folder.0 as *const _).as_bool() })
        .unwrap_or(false);

    match decide_merge_plan(active_matches) {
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
                    s.suppress(primary.0 as isize, Instant::now(), Duration::from_secs(2));
                }
                util::restore_window(primary);
                std::thread::sleep(Duration::from_millis(90));
            }
            let before = shell_tab_children(primary);
            let mut new_tab = None;

            if let Some(tab_host) = active_tab_child(primary) {
                unsafe {
                    let _ = PostMessageW(Some(tab_host), WM_COMMAND, WPARAM(CMD_NEW_TAB), LPARAM(0));
                }
                new_tab = wait_for_new_tab_child(primary, &before, Duration::from_millis(350));
            }

            // Fallback: focus primary and send Ctrl+T if undocumented 0xA21B did not spawn a tab.
            if new_tab.is_none() {
                util::focus_window(primary);
                std::thread::sleep(Duration::from_millis(50));
                util::send_keys(&[VK_CONTROL, VIRTUAL_KEY(0x54)]); // Ctrl+T
                new_tab = wait_for_new_tab_child(primary, &before, Duration::from_millis(700));
            }

            let Some(tab_hwnd) = new_tab else {
                return false; // Keep secondary open rather than losing the user's folder.
            };

            let Some(browser) = wait_for_tab_browser(primary, tab_hwnd, Duration::from_millis(900)) else {
                return false;
            };

            let nav_ok = unsafe { browser.BrowseObject(src.folder.0 as *const _, SBSP_SAMEBROWSER | SBSP_ABSOLUTE).is_ok() };
            if !nav_ok {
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
        return wait_for_location(cabinet, Duration::from_millis(1200)).map(|loc| vec![loc]);
    }
    let mut locs = Vec::with_capacity(tabs.len());
    for tab in tabs {
        let browser = find_shell_browser(cabinet, Some(tab))?;
        let loc = capture_browser_location(&browser)?;
        locs.push(loc);
    }
    Some(locs)
}

fn merge_all_existing() {
    let cabs = enum_cabinets();
    if cabs.len() <= 1 {
        return;
    }
    // Prefer the window that already has the most tabs (tie-broken by topmost non-minimized Z-order).
    let primary_raw = cabs
        .iter()
        .enumerate()
        .max_by_key(|&(idx, &(h, iconic))| {
            let tabs = shell_tab_children(HWND(h as *mut _)).len();
            (tabs, !iconic, usize::MAX - idx)
        })
        .map(|(_, &(h, _))| h);
    let Some(primary_raw) = primary_raw else { return };
    let primary = HWND(primary_raw as *mut _);

    if let Ok(mut s) = suppressor().lock() {
        s.suppress(primary_raw, Instant::now(), Duration::from_secs(3));
    }

    let mut merged_any = false;
    for (h, _) in cabs {
        if h == primary_raw {
            continue;
        }
        let secondary = HWND(h as *mut _);
        if let Ok(mut s) = suppressor().lock() {
            s.suppress(h, Instant::now(), Duration::from_secs(3));
        }
        let Some(locs) = capture_all_tab_locations(secondary) else {
            continue;
        };
        let mut all_ok = true;
        for loc in &locs {
            if !open_location_in_primary(primary, loc) {
                all_ok = false;
                break;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        if all_ok {
            unsafe {
                let _ = PostMessageW(Some(secondary), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            merged_any = true;
            std::thread::sleep(Duration::from_millis(120));
        }
    }
    if merged_any {
        util::focus_window(primary);
    }
}

fn merge_window(secondary: HWND, ignore_bypass: bool) {
    if secondary.is_invalid() || unsafe { !IsWindow(Some(secondary)).as_bool() } {
        return;
    }
    if util::class_name(secondary) != "CabinetWClass" {
        return;
    }
    let sec_raw = secondary.0 as isize;
    if !ignore_bypass {
        let now = Instant::now();
        if let Ok(mut s) = suppressor().lock() {
            if s.is_suppressed(sec_raw, now) {
                return;
            }
        }
        let tabs = shell_tab_children(secondary).len();
        if should_bypass_merge(is_key_down(VK_SHIFT), is_key_down(VK_LBUTTON), tabs) {
            return;
        }
    }

    let cabs = enum_cabinets();
    let Some(primary_raw) = pick_primary_window(&cabs, sec_raw) else {
        return; // This is the only File Explorer window.
    };
    let primary = HWND(primary_raw as *mut _);

    // Wait for the newly spawned Explorer window to register its PIDL in IShellWindows.
    let Some(src) = wait_for_location(secondary, Duration::from_millis(1200)) else {
        return;
    };

    // Re-check bypass after waiting in case the window already has multiple tabs (session restore / drag).
    if !ignore_bypass && shell_tab_children(secondary).len() > 1 {
        return;
    }

    if let Ok(mut s) = suppressor().lock() {
        let now = Instant::now();
        s.suppress(sec_raw, now, Duration::from_secs(3));
        s.suppress(primary_raw, now, Duration::from_secs(2));
    }

    if open_location_in_primary(primary, &src) {
        unsafe {
            let _ = PostMessageW(Some(secondary), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        util::focus_window(primary);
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
    fn pick_primary_prefers_topmost_non_minimized_and_excludes_secondary() {
        assert_eq!(pick_primary_window(&[(10, false)], 10), None);
        assert_eq!(pick_primary_window(&[(10, false), (20, true), (30, false)], 10), Some(30));
        assert_eq!(pick_primary_window(&[(10, false), (20, true), (30, true)], 10), Some(20));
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
}
