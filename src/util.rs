//! Small Win32 helpers shared by all modules.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_APP_REFRESH: u32 = WM_APP + 1; // dock: re-enumerate windows
pub const WM_APP_TRAY: u32 = WM_APP + 2; // menubar: tray icons changed
pub const WM_APP_APPBAR: u32 = WM_APP + 3; // appbar callback
pub const WM_APP_FOREGROUND: u32 = WM_APP + 4; // foreground window / title changed
pub const WM_APP_REDRAW: u32 = WM_APP + 5; // dock: repaint only
pub const WM_APP_SETTINGS: u32 = WM_APP + 6; // dock: open the settings window (from `glasspier --settings`)
pub const WM_APP_RELOAD: u32 = WM_APP + 7; // dock / menubar: config changed, re-read it
pub const WM_APP_HOST_TRAY: u32 = WM_APP + 8; // host: standby Explorer tray icon callback
pub const WM_APP_SYSINFO: u32 = WM_APP + 9; // menubar: audio/network status changed asynchronously
pub const WM_APP_TITLE: u32 = WM_APP + 10; // menubar: active window title text changed (no fullscreen scan)
pub const WM_APP_ICONS: u32 = WM_APP + 11; // dock: app icons finished on the icon thread
pub const WM_APP_APPBAR_RETRY: u32 = WM_APP + 12; // dock / menubar: Explorer was busy, reserve the space again later

/// What to ask `SetTimer` for to get 64 frames a second. Windows looks at its timers every 15.6 ms
/// only: one of 16 ms misses every second look and gives 40 uneven frames, one of 33 ms gives 21.
pub const FRAME_MS: u32 = 10;

pub static DOCK_HWND: AtomicIsize = AtomicIsize::new(0);
pub static MENUBAR_HWND: AtomicIsize = AtomicIsize::new(0);
pub static HOST_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn hwnd_of(a: &AtomicIsize) -> HWND {
    HWND(a.load(Ordering::Relaxed) as *mut _)
}

pub fn post(a: &AtomicIsize, msg: u32) {
    let h = hwnd_of(a);
    if !h.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// One of Glasspier's bars (a dock or a menu bar, on any monitor).
pub fn is_own_window(h: HWND) -> bool {
    h == hwnd_of(&DOCK_HWND) || h == hwnd_of(&MENUBAR_HWND) || {
        let c = class_name(h);
        c == "WinDock.Dock" || c == "WinDock.MenuBar" || c == "WinDock.Panel"
    }
}

// ---------------------------------------------------------------- monitors

#[derive(Clone, Debug)]
pub struct Monitor {
    pub handle: HMONITOR,
    pub rect: RECT,
    pub scale: f32,
    pub primary: bool,
    /// e.g. "\\.\DISPLAY2": stable across display changes, unlike the handle.
    pub device: String,
}

fn monitor_of(hm: HMONITOR) -> Option<Monitor> {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(hm, &mut mi.monitorInfo as *mut MONITORINFO).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        Some(Monitor {
            handle: hm,
            rect: mi.monitorInfo.rcMonitor,
            scale: dx as f32 / 96.0,
            primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            device: from_wide(&mi.szDevice),
        })
    }
}

/// While no display is on (standby, a remote session disconnected) Windows stands in a monitor
/// named "WinDisc", 1024x768, that nobody sees.
fn is_stand_in_monitor(device: &str) -> bool {
    device.eq_ignore_ascii_case("WinDisc")
}

/// All monitors, the primary one first; none while every display is off.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(hm: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> windows::core::BOOL {
        let v = &mut *(lp.0 as *mut Vec<HMONITOR>);
        v.push(hm);
        windows::core::BOOL(1)
    }
    let mut handles: Vec<HMONITOR> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut handles as *mut _ as isize));
    }
    let mut v: Vec<Monitor> =
        handles.into_iter().filter_map(monitor_of).filter(|m| !is_stand_in_monitor(&m.device)).collect();
    v.sort_by_key(|m| (!m.primary, m.rect.left, m.rect.top));
    v
}

/// False once the monitor behind a handle is gone (or got a new handle).
pub fn monitor_exists(hm: HMONITOR) -> bool {
    monitor_of(hm).is_some()
}

/// Rectangle and DPI scale of a monitor.
pub fn monitor_rect(hm: HMONITOR) -> (RECT, f32) {
    monitor_of(hm).map(|m| (m.rect, m.scale)).unwrap_or_else(primary_monitor)
}

/// Monitor containing a screen point (nearest if none).
pub fn monitor_at(p: POINT) -> (RECT, f32) {
    unsafe { monitor_rect(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST)) }
}

pub fn monitor_of_window(h: HWND) -> HMONITOR {
    unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// Take ownership of a CoTaskMem-allocated string.
pub unsafe fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

pub fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(PCWSTR::null()).map(|m| m.into()).unwrap_or_default() }
}

/// Primary monitor rectangle (physical px) and its DPI scale factor.
pub fn primary_monitor() -> (RECT, f32) {
    unsafe {
        let hm = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hm, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, dx as f32 / 96.0)
    }
}

pub fn window_text(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn is_extended_vk(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_LWIN | VK_RWIN | VK_APPS | VK_RMENU | VK_RCONTROL
            | VK_INSERT | VK_DELETE | VK_HOME | VK_END | VK_PRIOR | VK_NEXT
            | VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN | VK_SNAPSHOT | VK_DIVIDE
    )
}

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 };
    let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    if is_extended_vk(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Press the keys in order, then release them in reverse order (e.g. Win+A).
/// Returns the number of events inserted into the input stream (0 if blocked by UIPI).
pub fn send_keys(vks: &[VIRTUAL_KEY]) -> u32 {
    let mut inputs: Vec<INPUT> = vks.iter().map(|&v| key_input(v, false)).collect();
    inputs.extend(vks.iter().rev().map(|&v| key_input(v, true)));
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) }
}

const CORE_WINDOW_CLASS_W: &[u16] = &[
    b'W' as u16, b'i' as u16, b'n' as u16, b'd' as u16, b'o' as u16, b'w' as u16, b's' as u16,
    b'.' as u16, b'U' as u16, b'I' as u16, b'.' as u16, b'C' as u16, b'o' as u16, b'r' as u16,
    b'e' as u16, b'.' as u16, b'C' as u16, b'o' as u16, b'r' as u16, b'e' as u16, b'W' as u16,
    b'i' as u16, b'n' as u16, b'd' as u16, b'o' as u16, b'w' as u16,
];

fn is_class_utf16(h: HWND, want: &[u16]) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
    n == want.len() && &buf[..n] == want
}

fn is_start_host_exe(exe_path: &str) -> bool {
    let base = exe_file_name(exe_path);
    base.eq_ignore_ascii_case("StartMenuExperienceHost.exe")
        || base.eq_ignore_ascii_case("SearchHost.exe")
}

/// True when `h` is the visible, uncloaked Windows 11 Start / Search surface.
unsafe fn is_visible_start_surface(h: HWND) -> bool {
    if h.is_invalid() || !IsWindowVisible(h).as_bool() {
        return false;
    }
    let mut cloaked: u32 = 0;
    if windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
        h,
        windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        4,
    )
    .is_err()
        || cloaked != 0
    {
        return false;
    }
    let mut r = RECT::default();
    if GetWindowRect(h, &mut r).is_err() || r.right - r.left < 150 || r.bottom - r.top < 150 {
        return false;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, Some(&mut pid));
    if pid == 0 {
        return false;
    }
    is_start_host_exe(&crate::apps::exe_for_pid(pid))
}

/// Fast check for whether the Windows 11 Start / Search flyout is currently open on screen.
pub fn is_start_menu_open() -> bool {
    unsafe {
        if is_visible_start_surface(GetForegroundWindow()) {
            return true;
        }
        let mut after: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, after, w!("Windows.UI.Core.CoreWindow"), None) {
            if h.is_invalid() {
                break;
            }
            if is_visible_start_surface(h) {
                return true;
            }
            after = Some(h);
        }
        false
    }
}

static START_WAS_OPEN: AtomicBool = AtomicBool::new(false);
static START_LAST_CLOSED: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static START_ACTION_BUSY: AtomicBool = AtomicBool::new(false);
static START_ACTION_GEN: AtomicU64 = AtomicU64::new(0);

fn start_last_closed() -> &'static Mutex<Option<Instant>> {
    START_LAST_CLOSED.get_or_init(|| Mutex::new(None))
}

/// Lightweight hook notification from `dock::win_event` whenever foreground or CoreWindow cloak
/// state changes, so a Start-button click can tell if Windows' own click-outside hook just
/// dismissed Start milliseconds before `WM_LBUTTONDOWN` reached our bar.
pub fn observe_start_window_event(hwnd: HWND, foreground: bool, closing: bool) {
    unsafe {
        if foreground {
            // Fast stack class check skips DWM RPC + OpenProcess on 99% of app focus switches.
            let open = !hwnd.is_invalid()
                && is_class_utf16(hwnd, CORE_WINDOW_CLASS_W)
                && is_visible_start_surface(hwnd);
            let prev = START_WAS_OPEN.swap(open, Ordering::AcqRel);
            if prev && !open {
                if let Ok(mut g) = start_last_closed().lock() {
                    *g = Some(Instant::now());
                }
            }
            return;
        }
        if closing && is_class_utf16(hwnd, CORE_WINDOW_CLASS_W) {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 && is_start_host_exe(&crate::apps::exe_for_pid(pid)) {
                START_WAS_OPEN.store(false, Ordering::Release);
                if let Ok(mut g) = start_last_closed().lock() {
                    *g = Some(Instant::now());
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StartClickIntent {
    Open,
    Close,
}

/// Decide whether a Start button press should open or close Start:
/// if Start is open right now, or closed within the last 80ms (i.e. Windows' own outside-click
/// hook dismissed Start on this very mouse-down before our `WM_LBUTTONDOWN` ran), treat the click
/// as closing Start so `WM_LBUTTONUP` never accidentally re-opens it.
fn decide_start_click_action(open_now: bool, ms_since_closed: Option<u128>) -> StartClickIntent {
    if open_now || ms_since_closed.is_some_and(|ms| ms <= 80) {
        StartClickIntent::Close
    } else {
        StartClickIntent::Open
    }
}

/// Capture whether clicking Start at `WM_LBUTTONDOWN` is meant to open or close the Start menu.
pub fn capture_start_click_intent() -> StartClickIntent {
    let open_now = is_start_menu_open();
    let ms_since_closed = start_last_closed()
        .lock()
        .ok()
        .and_then(|g| g.map(|t| t.elapsed().as_millis()));
    decide_start_click_action(open_now, ms_since_closed)
}

pub const MOUSE_BUTTONS: [VIRTUAL_KEY; 3] = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON];

/// `GetAsyncKeyState` of these keys taken together: negative while one is down, its lowest bit set
/// when one was pressed since the last look (so a look also forgets what was pressed before it).
pub fn key_state(keys: &[VIRTUAL_KEY]) -> i16 {
    keys.iter().fold(0, |s, k| s | unsafe { GetAsyncKeyState(k.0 as i32) })
}

/// Whether a key looked at now and then was pressed since the last look (`was_down` then), also
/// when it is up again already: a quick tap on a key or the touchpad is shorter than the 50 ms
/// between two looks.
pub fn newly_pressed(state: i16, was_down: &mut bool) -> bool {
    let down = state < 0;
    let was = std::mem::replace(was_down, down);
    !was && state != 0
}

fn is_vk_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

/// The window with which OLE follows a drag & drop, while one is under way in any app. (There are
/// a few of these message-only windows, one per app that dragged something: looking at them all
/// takes some 30 microseconds.)
fn drag_tracker() -> Option<HWND> {
    let mut after: Option<HWND> = None;
    loop {
        let h = unsafe { FindWindowExW(Some(HWND_MESSAGE), after, w!("CLIPBRDWNDCLASS"), None) }.ok().filter(|h| !h.is_invalid())?;
        let mut gti = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let tid = unsafe { GetWindowThreadProcessId(h, None) };
        if tid != 0 && unsafe { GetGUIThreadInfo(tid, &mut gti) }.is_ok() && gti.hwndCapture == h {
            return Some(h);
        }
        after = Some(h);
    }
}

/// A drag (a file, an image, text…) is under way rather than a selection or a window move: OLE's
/// tracker has the mouse, or the app in front holds it with some other hidden window. The app
/// dragged from need not be in front: pressing on a file in a File Explorer window behind others
/// leaves it there.
pub fn drag_capture() -> bool {
    if drag_tracker().is_some() {
        return true;
    }
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        let mut gti = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(tid, &mut gti).is_ok() && !gti.hwndCapture.is_invalid() && !IsWindowVisible(gti.hwndCapture).as_bool()
    }
}

/// The window of `wins` that is highest in `z_order` (top to bottom), else the first of `wins`.
pub fn frontmost(z_order: impl IntoIterator<Item = HWND>, wins: &[HWND]) -> Option<HWND> {
    z_order.into_iter().find(|h| wins.contains(h)).or_else(|| wins.first().copied())
}

/// Top-level windows from the top of the z-order down.
pub fn z_order() -> impl Iterator<Item = HWND> {
    let first = unsafe { GetTopWindow(None) }.ok();
    std::iter::successors(first, |&h| unsafe { GetWindow(h, GW_HWNDNEXT) }.ok())
}

pub fn any_mouse_button_down() -> bool {
    is_vk_down(VK_LBUTTON) || is_vk_down(VK_RBUTTON) || is_vk_down(VK_MBUTTON)
}

fn wait_for_mouse_release(max_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(max_ms);
    while is_vk_down(VK_LBUTTON) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_start_state(want_open: bool, max_ms: u64, my_gen: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(max_ms);
    while Instant::now() < deadline {
        if START_ACTION_GEN.load(Ordering::Acquire) != my_gen {
            return true; // superseded by a newer Start click
        }
        if is_start_menu_open() == want_open {
            return true;
        }
        if want_open && any_mouse_button_down() {
            return true; // user clicked somewhere else: stop retrying
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    is_start_menu_open() == want_open
}

fn release_stuck_win_keys() {
    let mut ups: Vec<INPUT> = Vec::new();
    for vk in [VK_LWIN, VK_RWIN] {
        if is_vk_down(vk) {
            ups.push(key_input(vk, true));
        }
    }
    if !ups.is_empty() {
        unsafe {
            SendInput(&ups, std::mem::size_of::<INPUT>() as i32);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Execute a captured Start-button click (`Open` or `Close`) reliably on Windows 11:
/// - Serialized so rapid clicks never interleave `SendInput` events.
/// - On `Close`: lets Windows' own mouse-down dismiss finish first so slow clicks never re-open Start.
/// - On `Open`: sends an atomic `VK_LWIN` down+up pair, verifies `StartMenuExperienceHost` actually
///   uncloaked, and automatically falls back to kernel `Ctrl+Esc` and Explorer `SC_TASKLIST` if a
///   launching/focused app (e.g. Firefox right after Start -> Firefox) swallowed `VK_LWIN`.
pub fn execute_start_click(intent: StartClickIntent) {
    let my_gen = START_ACTION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if START_ACTION_BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        struct BusyGuard;
        impl Drop for BusyGuard {
            fn drop(&mut self) {
                START_ACTION_BUSY.store(false, Ordering::Release);
            }
        }
        let _guard = BusyGuard;

        wait_for_mouse_release(120);
        if intent == StartClickIntent::Close {
            std::thread::sleep(Duration::from_millis(50));
            if !is_start_menu_open() {
                return;
            }
            let _ = send_keys(&[VK_LWIN]);
            if wait_for_start_state(false, 180, my_gen) {
                return;
            }
            if is_start_menu_open() {
                let _ = send_keys(&[VK_ESCAPE]);
            }
            return;
        }

        std::thread::sleep(Duration::from_millis(10));
        if is_start_menu_open() {
            return;
        }
        release_stuck_win_keys();
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }

        // Attempt 1: single atomic VK_LWIN down+up (cannot be split by foreground transitions).
        let sent_win = send_keys(&[VK_LWIN]);
        if sent_win > 0 && wait_for_start_state(true, 260, my_gen) {
            return;
        }

        // Attempt 2: kernel Ctrl+Esc hotkey (bypasses apps that drop standalone VK_LWIN key-up).
        if START_ACTION_GEN.load(Ordering::Acquire) != my_gen || any_mouse_button_down() || is_start_menu_open() {
            return;
        }
        let sent_ctrl_esc = send_keys(&[VK_CONTROL, VK_ESCAPE]);
        if sent_ctrl_esc > 0 && wait_for_start_state(true, 260, my_gen) {
            return;
        }

        // Attempt 3: direct SC_TASKLIST to Explorer's real Shell_TrayWnd (bypasses SendInput UIPI).
        if START_ACTION_GEN.load(Ordering::Acquire) != my_gen || any_mouse_button_down() || is_start_menu_open() {
            return;
        }
        if let Some(real) = crate::tray::explorer_tray() {
            unsafe {
                let _ = PostMessageW(Some(real), WM_SYSCOMMAND, WPARAM(SC_TASKLIST as usize), LPARAM(0));
            }
            let _ = wait_for_start_state(true, 180, my_gen);
        }
    });
}

/// What of Windows' own is open and has the focus: it closes by itself only when that goes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Flyout {
    /// Start or Search.
    Start,
    QuickSettings,
    Notifications,
}

/// What a click on one of our bars is on, as far as that opens or closes a flyout itself.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ClickOn {
    StartButton,
    /// The clock or a status icon: they open and close Notifications and Quick Settings.
    PanelButton,
    Other,
}

/// Whether a click on one of our bars has to wait until what is open is closed.
fn click_waits_for(open: Option<Flyout>, on: ClickOn, put_off_before: bool) -> bool {
    !put_off_before
        && match open {
            None => false,
            Some(Flyout::Start) => on != ClickOn::StartButton,
            Some(Flyout::QuickSettings | Flyout::Notifications) => on == ClickOn::Other,
        }
}

/// The keys that close a flyout, each with how many ms it may take, tried one after the other.
fn closing_keys(open: Flyout) -> &'static [(&'static [VIRTUAL_KEY], u64)] {
    match open {
        // (Start gives up the focus some 15 ms after Win, Search, which Win turns into Start,
        // 200 ms after Escape)
        Flyout::Start => &[(&[VK_LWIN], 150), (&[VK_ESCAPE], 400)],
        // Both take some 190 ms. Escape only goes back from a list in Quick Settings (Wi-Fi…);
        // Win+N would open Notifications if it is a single notification that has the focus.
        Flyout::QuickSettings => &[(&[VK_LWIN, VIRTUAL_KEY(0x41)], 400), (&[VK_ESCAPE], 400)],
        Flyout::Notifications => &[(&[VK_ESCAPE], 400)],
    }
}

/// Close what is open. `press` sends keys, `gone_within` waits that many ms for it to give up the
/// focus.
fn close_flyout_by(open: Flyout, mut press: impl FnMut(&[VIRTUAL_KEY]), mut gone_within: impl FnMut(u64) -> bool) -> bool {
    closing_keys(open).iter().any(|(keys, ms)| {
        press(keys);
        gone_within(*ms)
    })
}

/// The flyout that is open and has the focus (not so while it fades away).
fn flyout_in_front() -> Option<Flyout> {
    let fg = unsafe { GetForegroundWindow() };
    if !fg.is_invalid() && is_class_utf16(fg, CORE_WINDOW_CLASS_W) && unsafe { is_visible_start_surface(fg) } {
        return Some(Flyout::Start);
    }
    match crate::shellview::front_view()? {
        crate::shellview::CONTROL_CENTER => Some(Flyout::QuickSettings),
        _ => Some(Flyout::Notifications),
    }
}

/// To be asked first when a mouse button is let go on one of our bars. The bars never take the
/// focus, so a click on them leaves Start, Quick Settings or Notifications open, on top of the
/// window, preview or menu the click brings up. None: it is being closed and the message comes
/// again right after. Otherwise the click goes on; true when something was closed for it.
pub fn click_after_flyout(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, on: ClickOn) -> Option<bool> {
    thread_local! {
        static PUT_OFF: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    }
    let bar = hwnd.0 as isize;
    let again = PUT_OFF.with(|p| p.get() == bar && p.replace(0) == bar);
    let open = if again { None } else { flyout_in_front() };
    let Some(open) = open.filter(|_| click_waits_for(open, on, again)) else { return Some(again) };
    PUT_OFF.with(|p| p.set(bar));
    let (wp, lp) = (wp.0, lp.0);
    std::thread::spawn(move || {
        close_flyout_by(
            open,
            |keys| {
                send_keys(keys);
            },
            |ms| {
                let until = Instant::now() + Duration::from_millis(ms);
                // (nothing is in front for a moment before the app that was gets the focus back)
                while flyout_in_front().is_some() || unsafe { GetForegroundWindow() }.is_invalid() {
                    if Instant::now() >= until {
                        return false;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                true
            },
        );
        unsafe {
            let _ = PostMessageW(Some(HWND(bar as *mut _)), msg, WPARAM(wp), LPARAM(lp));
        }
    });
    None
}

// Windows of apps running as administrator (e.g. PowerToys) refuse ShowWindow / SetWindowPos
// from a normal process (UIPI), but accept WM_SYSCOMMAND like the taskbar sends.
fn syscommand(h: HWND, cmd: u32) {
    unsafe {
        let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
    }
}

/// How long Glasspier waits for another app to answer before treating it as busy.
const ANSWER_MS: u32 = 150;

/// Does the window's app answer within [`ANSWER_MS`]? Every synchronous call into another
/// app's window (ShowWindow, SetWindowPos, BringWindowToTop…) waits until that app handles
/// it: a hung or busy app would freeze Glasspier's UI thread with it. Those calls go
/// asynchronously (or are skipped) when it doesn't answer.
pub fn answers(h: HWND) -> bool {
    unsafe {
        if h.is_invalid() || IsHungAppWindow(h).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == std::process::id() {
            return true;
        }
        // SMTO_BLOCK: handle no other message meanwhile (no re-entering our own handlers)
        let ok = SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_BLOCK | SMTO_ABORTIFHUNG, ANSWER_MS, None).0 != 0;
        // an app running as administrator refuses our messages (UIPI) but is not busy
        ok || GetLastError() == ERROR_ACCESS_DENIED
    }
}

/// Show / minimize / maximize another app's window: synchronously when it answers (then
/// WM_SYSCOMMAND when it refuses, as admin apps do), else asynchronously.
fn show_cmd(h: HWND, cmd: SHOW_WINDOW_CMD, done: impl Fn() -> bool, fallback: u32) {
    unsafe {
        if !answers(h) {
            let _ = ShowWindowAsync(h, cmd);
            return;
        }
        let _ = ShowWindow(h, cmd);
        if !done() {
            syscommand(h, fallback);
        }
    }
}

pub fn restore_window(h: HWND) {
    unsafe {
        if IsIconic(h).as_bool() {
            show_cmd(h, SW_RESTORE, || !IsIconic(h).as_bool(), SC_RESTORE);
        }
    }
}

pub fn minimize_window(h: HWND) {
    show_cmd(h, SW_MINIMIZE, || unsafe { IsIconic(h).as_bool() }, SC_MINIMIZE);
}

pub fn maximize_window(h: HWND) {
    show_cmd(h, SW_MAXIMIZE, || unsafe { IsZoomed(h).as_bool() }, SC_MAXIMIZE);
}

pub fn unmaximize_window(h: HWND) {
    show_cmd(h, SW_RESTORE, || unsafe { !IsZoomed(h).as_bool() }, SC_RESTORE);
}

pub fn is_topmost(h: HWND) -> bool {
    unsafe { (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0 }
}

pub fn set_topmost(h: HWND, topmost: bool) {
    unsafe {
        let after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let wait = if answers(h) { SWP_NOACTIVATE } else { SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS };
        let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | wait);
    }
}

pub fn close_window(h: HWND) {
    unsafe {
        // Windows 11 multi-tab File Explorer only closes one tab on WM_CLOSE;
        // SC_CLOSE closes the entire CabinetWClass window cleanly.
        if class_name(h) == "CabinetWClass" {
            syscommand(h, SC_CLOSE);
            return;
        }
        if PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).is_err() {
            syscommand(h, SC_CLOSE);
        }
    }
}

/// True when `h` (or a window it owns) is currently the foreground window.
fn is_foreground_of(h: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        fg == h || GetAncestor(fg, GA_ROOTOWNER) == h || GetAncestor(h, GA_ROOTOWNER) == GetAncestor(fg, GA_ROOTOWNER)
    }
}

/// A window command run on the "window-ops" thread (see `window_op_async`).
pub enum WindowOp {
    Focus(isize),
    Minimize(isize),
}

/// Run a focus / minimize off the UI thread: both wait for the target app to answer (restore,
/// activate, repaint: tens of ms for a busy app), which would stall the Dock's click and
/// animation. One thread, so commands keep their order. Foreground rights belong to the process
/// that got the click, so the worker may bring windows forward too.
pub fn window_op_async(op: WindowOp) {
    static TX: OnceLock<Option<std::sync::mpsc::Sender<WindowOp>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<WindowOp>();
        std::thread::Builder::new()
            .name("window-ops".into())
            .spawn(move || {
                while let Ok(op) = rx.recv() {
                    match op {
                        WindowOp::Focus(h) => focus_window(HWND(h as *mut _)),
                        WindowOp::Minimize(h) => minimize_window(HWND(h as *mut _)),
                    }
                }
            })
            .ok()
            .map(|_| tx)
    });
    match tx {
        Some(tx) => {
            let _ = tx.send(op);
        }
        None => match op {
            WindowOp::Focus(h) => focus_window(HWND(h as *mut _)),
            WindowOp::Minimize(h) => minimize_window(HWND(h as *mut _)),
        },
    }
}

/// Bring a window to the front, restoring it if minimized.
/// Never injects keystrokes (a synthetic ALT tap makes Office show KeyTips / opens classic menu bars).
pub fn focus_window(h: HWND) {
    unsafe {
        restore_window(h);
        // 1. Plain SetForegroundWindow: succeeds whenever Glasspier received the last input (dock/preview click).
        if SetForegroundWindow(h).as_bool() || is_foreground_of(h) {
            return;
        }
        // 2. Share input state with the current foreground thread (no synthetic input at all).
        //    Not with a busy app: sharing input with a hung thread stalls ours, and
        //    BringWindowToTop waits for the window's app.
        let fg = GetForegroundWindow();
        let my_tid = GetCurrentThreadId();
        let fg_tid = if fg.is_invalid() || !answers(fg) { 0 } else { GetWindowThreadProcessId(fg, None) };
        let attached = fg_tid != 0 && fg_tid != my_tid && AttachThreadInput(my_tid, fg_tid, true).as_bool();
        if answers(h) {
            let _ = BringWindowToTop(h);
        }
        let _ = SetForegroundWindow(h);
        if attached {
            let _ = AttachThreadInput(my_tid, fg_tid, false);
        }
        if is_foreground_of(h) {
            return;
        }
        // 3. Last resort: a zero-distance mouse move (cursor is over Glasspier's own dock/preview after a click),
        //    which refreshes "last input" ownership without any visible effect or keystroke reaching other apps.
        let mv = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 },
            },
        };
        SendInput(&[mv], std::mem::size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(h);
    }
}

/// Write `text` to `path` atomically via a sibling temp file + `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`
/// so interrupted writes cannot truncate `config.toml` or `window_state.toml`. True if it was written.
/// When the temp file cannot be (disk full…), `path` is left alone: writing to it would empty it first.
pub fn atomic_write(path: &std::path::Path, text: &str) -> bool {
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    // (on the disk before it takes the file's place, or a power cut could leave an empty file there)
    let write = |p: &std::path::Path| {
        let mut f = std::fs::File::create(p)?;
        std::io::Write::write_all(&mut f, text.as_bytes())?;
        f.sync_all()
    };
    let ready = write(&tmp).is_ok();
    if ready {
        let src = wide(&tmp.to_string_lossy());
        let dst = wide(&path.to_string_lossy());
        let ok = unsafe {
            MoveFileExW(PCWSTR(src.as_ptr()), PCWSTR(dst.as_ptr()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
                .is_ok()
        };
        if ok {
            return true;
        }
    }
    let _ = std::fs::remove_file(&tmp);
    ready && write(path).is_ok()
}

static LAUNCH_FOCUS_GEN: AtomicU64 = AtomicU64::new(0);
static WIN_ACTIVITY: OnceLock<(Mutex<u64>, Condvar)> = OnceLock::new();

fn win_activity() -> &'static (Mutex<u64>, Condvar) {
    WIN_ACTIVITY.get_or_init(|| (Mutex::new(0), Condvar::new()))
}

/// Signal any active `watch_and_focus_launched` watcher that a top-level window appeared or focused,
/// avoiding tight 45ms `EnumWindows` + DWM polling loops while an app is cold-starting.
pub fn notify_window_activity() {
    let (lock, cv) = win_activity();
    if let Ok(mut seq) = lock.lock() {
        *seq = seq.wrapping_add(1);
        cv.notify_all();
    }
}

/// Advance the dock interaction generation so any older pending launch watcher yields
/// foreground priority to the most recently clicked / launched app.
pub fn bump_launch_focus_gen() -> u64 {
    let g = LAUNCH_FOCUS_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    notify_window_activity();
    g
}

fn last_input_tick() -> u32 {
    let mut li = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe {
        if GetLastInputInfo(&mut li).as_bool() {
            li.dwTime
        } else {
            0
        }
    }
}

/// Pure decision rule for promoting a newly launched app window to the top of the Z-order:
/// - Cancel if a newer Dock action superseded this launch (`my_gen != current_gen`).
/// - Skip if the new window is already foreground.
/// - Cancel if the user actively switched input to another window after clicking the Dock.
fn should_promote_launch(
    my_gen: u64,
    current_gen: u64,
    input_before: u32,
    input_now: u32,
    fg_matches_new: bool,
    fg_changed_to_other: bool,
) -> bool {
    if my_gen != current_gen || fg_matches_new {
        return false;
    }
    if fg_changed_to_other && input_now.wrapping_sub(input_before) > 250 {
        return false;
    }
    true
}

fn exe_file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Watch briefly for the top-level window of an app just launched from the Dock:
/// 1) restore maximized state if the user last had this app maximized (fixes Chromium
///    multi-profile ignoring `maximized=true` when another profile window is minimized), and
/// 2) promote it to the foreground if Windows' foreground lock placed it behind another app.
pub fn watch_and_focus_launched(
    my_gen: u64,
    entry_key: String,
    expected_exe: String,
    expected_aumid: String,
    existing: Vec<isize>,
    fg_before: isize,
    restore_maximized: bool,
) {
    let input_before = last_input_tick();
    std::thread::spawn(move || {
        struct GraceGuard(String);
        impl Drop for GraceGuard {
            fn drop(&mut self) {
                crate::window_state::end_launch(&self.0);
            }
        }
        struct ComGuard(bool);
        impl Drop for ComGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        windows::Win32::System::Com::CoUninitialize();
                    }
                }
            }
        }
        let _grace = GraceGuard(entry_key);
        let com_ok = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
            .is_ok()
        };
        let _com = ComGuard(com_ok);

        let existing_set: HashSet<isize> = existing.into_iter().collect();
        let want_exe = exe_file_name(&expected_exe).to_lowercase();
        let want_aumid = expected_aumid.to_lowercase();
        let has_hint = !want_exe.is_empty() || !want_aumid.is_empty();
        let start = Instant::now();
        let deadline = start + Duration::from_millis(5500);
        let min_scan_gap = Duration::from_millis(80);
        let mut last_scan: Option<Instant> = None;
        let mut last_seq = win_activity().0.lock().map(|g| *g).unwrap_or(0);

        while Instant::now() < deadline {
            if LAUNCH_FOCUS_GEN.load(Ordering::Acquire) != my_gen {
                return;
            }
            // Wait for WinEvent activity (or a relaxed 250ms fallback) instead of busy-polling
            // EnumWindows + DwmGetWindowAttribute while heavy apps like Firefox cold-start.
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait_dur = remaining.min(Duration::from_millis(250));
            let (lock, cv) = win_activity();
            if let Ok(mut guard) = lock.lock() {
                if *guard == last_seq {
                    if let Ok((g, _)) = cv.wait_timeout(guard, wait_dur) {
                        guard = g;
                    } else {
                        break;
                    }
                }
                last_seq = *guard;
            }
            // Throttle scan bursts during heavy WinEvent storms (<=12.5 Hz max instead of 50-100 Hz).
            if let Some(prev) = last_scan {
                let since = prev.elapsed();
                if since < min_scan_gap {
                    std::thread::sleep((min_scan_gap - since).min(deadline.saturating_duration_since(Instant::now())));
                }
            }
            if LAUNCH_FOCUS_GEN.load(Ordering::Acquire) != my_gen {
                return;
            }
            last_scan = Some(Instant::now());
            let elapsed = start.elapsed();
            let allow_any_new = !has_hint || elapsed >= Duration::from_millis(1200);
            let mut found: Option<(HWND, bool)> = None;
            for h in crate::apps::list_windows() {
                let raw = h.0 as isize;
                if existing_set.contains(&raw) || is_own_window(h) {
                    continue;
                }
                if has_hint {
                    let meta = crate::apps::window_meta(h);
                    let exe_ok = !want_exe.is_empty() && exe_file_name(&meta.exe).eq_ignore_ascii_case(&want_exe);
                    let aumid_ok = !want_aumid.is_empty()
                        && meta.aumid.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(&want_aumid));
                    if exe_ok || aumid_ok {
                        found = Some((h, true));
                        break;
                    }
                }
                if allow_any_new && found.is_none() {
                    found = Some((h, !has_hint));
                }
            }

            if let Some((target, exact_match)) = found {
                for attempt in 0..2 {
                    if attempt == 1 {
                        std::thread::sleep(Duration::from_millis(160));
                    }
                    let cur_gen = LAUNCH_FOCUS_GEN.load(Ordering::Acquire);
                    if cur_gen != my_gen || unsafe { !IsWindow(Some(target)).as_bool() } {
                        return;
                    }
                    // Never force-maximize an unrelated fallback window when hints did not match.
                    if exact_match
                        && restore_maximized
                        && crate::window_state::has_maximize_box(target)
                        && unsafe { !IsZoomed(target).as_bool() }
                    {
                        unsafe {
                            let _ = ShowWindow(target, SW_MAXIMIZE);
                        }
                    }
                    let (fg_matches, fg_changed_to_other) = unsafe {
                        let fg = GetForegroundWindow();
                        let fg_root = GetAncestor(fg, GA_ROOTOWNER);
                        let matches = fg == target || fg_root == target;
                        let fg_raw = fg.0 as isize;
                        let other = !matches && fg_raw != 0 && fg_raw != fg_before;
                        (matches, other)
                    };
                    if should_promote_launch(my_gen, cur_gen, input_before, last_input_tick(), fg_matches, fg_changed_to_other) {
                        focus_window(target);
                    }
                }
                return;
            }
        }
    });
}

pub fn launch(path: &str, args: Option<&str>) {
    launch_verb("open", path, args);
}

/// ShellExecute on a background thread ("open", "runas", …).
pub fn launch_verb(verb: &str, path: &str, args: Option<&str>) {
    crate::explorer_tabs::note_own_launch();
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let path = path.to_string();
    let args = args.map(|s| s.to_string());
    let verb = verb.to_string();
    // Running as administrator, or opening a shell:AppsFolder item: dispatch on the warm persistent
    // STA thread with cached IShellDispatch2, so Explorer starts the app (with normal user rights,
    // without cold COM setup latency, and without the leak of `opens_via_explorer`).
    if verb != "runas" && (crate::elevation::is_elevated() || opens_via_explorer(&verb, &path, args.as_deref())) {
        crate::elevation::shell_execute_as_user_async(verb, path, args);
        return;
    }
    std::thread::spawn(move || unsafe {
        use windows::Win32::System::Com::*;
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let p = wide(&path);
        let a = args.as_deref().map(wide);
        let v = wide(&verb);
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            PCWSTR(v.as_ptr()),
            PCWSTR(p.as_ptr()),
            a.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null()),
            PCWSTR::null(),
            crate::elevation::launch_show_cmd(),
        );
        if com_ok {
            CoUninitialize();
        }
    });
}

/// Opening a `shell:AppsFolder\<app>` item in our own process leaves ~14 registry-key handles of
/// the item's verb menu open in the shell's code, on every launch, whatever thread or flags are
/// used: Glasspier grew by hundreds of handles and megabytes over a day of Dock clicks. Explorer
/// opens such items for us instead (~40 ms, no CPU or handles of ours). Plain programs and files
/// leak nothing and still open in-process.
fn opens_via_explorer(verb: &str, path: &str, args: Option<&str>) -> bool {
    const PREFIX: &str = "shell:appsfolder\\";
    verb.eq_ignore_ascii_case("open")
        && args.is_none()
        && path.len() > PREFIX.len()
        && path.is_char_boundary(PREFIX.len())
        && path[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
}

/// Open File Explorer with `path` selected.
pub fn open_file_location(path: &str) {
    launch("explorer.exe", Some(&format!("/select,\"{path}\"")));
}

pub fn open_task_manager() {
    launch("taskmgr.exe", None);
}

pub fn register_class(name: PCWSTR, proc_: WNDPROC) {
    register_class_styled(name, proc_, WNDCLASS_STYLES(0));
}

pub fn register_class_styled(name: PCWSTR, proc_: WNDPROC, style: WNDCLASS_STYLES) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style,
            lpfnWndProc: proc_,
            hInstance: hinstance(),
            lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

#[inline]
pub fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    let x = (lp.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

pub fn cursor_pos() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

const FULLSCREEN_CACHE_MS: u128 = 80;

thread_local! {
    /// Short-lived per-monitor fullscreen cache shared by Dock and Menu Bar on the UI thread
    /// so back-to-back `WM_APP_FOREGROUND` + `WM_APP_REFRESH` events run `EnumWindows` once instead of 3-4x.
    static FS_CACHE: std::cell::RefCell<Vec<(RECT, bool, Instant)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// `shellq::presence_gen` when `FS_CACHE` was filled.
    static FS_CACHE_GEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn fullscreen_cache_lookup(entries: &[(RECT, bool, Instant)], mon: RECT, now: Instant) -> Option<bool> {
    entries
        .iter()
        .find(|(r, _, _)| *r == mon)
        .and_then(|(_, val, at)| (now.saturating_duration_since(*at).as_millis() <= FULLSCREEN_CACHE_MS).then_some(*val))
}

/// Is an app full screen on this monitor (video, game, presentation), or is the session
/// locked? Looks at the top-most app window on the monitor, not just the foreground one:
/// a video can stay full screen on one monitor while you work on another.
pub fn foreground_is_fullscreen(mon: &RECT) -> bool {
    static DUMP_ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *DUMP_ON.get_or_init(|| std::env::var_os("GLASSPIER_DUMP").is_some()) {
        return false; // debug runs render even on the lock screen
    }
    let now = Instant::now();
    // the user's presence changed since: what was cached is stale
    let gen = crate::shellq::presence_gen();
    if FS_CACHE_GEN.with(|g| g.replace(gen)) != gen {
        FS_CACHE.with(|c| c.borrow_mut().clear());
    }
    if let Some(hit) = FS_CACHE.with(|c| fullscreen_cache_lookup(&c.borrow(), *mon, now)) {
        return hit;
    }
    let result = unsafe {
        // locked / screen saver / user switching: get out of the way
        if !crate::shellq::user_present() {
            true
        } else {
            struct Ctx {
                mon: RECT,
                result: Option<bool>,
            }
            unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
                let ctx = &mut *(lp.0 as *mut Ctx);
                match fullscreen_candidate(h, &ctx.mon) {
                    Some(covers) => {
                        ctx.result = Some(covers);
                        windows::core::BOOL(0) // stop: this is the top window on the monitor
                    }
                    None => windows::core::BOOL(1),
                }
            }
            let mut ctx = Ctx { mon: *mon, result: None };
            let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
            ctx.result.unwrap_or(false)
        }
    };
    FS_CACHE.with(|c| {
        let mut v = c.borrow_mut();
        if let Some(slot) = v.iter_mut().find(|(r, _, _)| *r == *mon) {
            slot.1 = result;
            slot.2 = now;
        } else {
            if v.len() >= 8 {
                v.clear();
            }
            v.push((*mon, result, now));
        }
    });
    result
}

// ---------------------------------------------------------------- oversized windows

thread_local! {
    /// App windows already checked by [`fit_new_window`].
    static FIT_SEEN: std::cell::RefCell<std::collections::HashSet<isize>> = Default::default();
    /// Oversized windows whose app was busy when checked: when it first was, and last checked.
    static FIT_BUSY: std::cell::RefCell<std::collections::HashMap<isize, (Instant, Instant)>> = Default::default();
}

/// How long an oversized window of a busy app keeps being checked (once a second). Once
/// Windows flags the app as hung (after 5 s) a check costs nothing (no waiting for it).
const FIT_BUSY_FOR: std::time::Duration = std::time::Duration::from_secs(20);
const FIT_BUSY_EVERY: std::time::Duration = std::time::Duration::from_millis(900);

/// Whether a busy app's window was checked less than [`FIT_BUSY_EVERY`] ago: the Dock
/// refreshes often, and each check of a busy app waits up to [`ANSWER_MS`] for it.
fn fit_checked_recently(key: isize) -> bool {
    FIT_BUSY.with(|b| b.borrow().get(&key).is_some_and(|&(_, last)| last.elapsed() < FIT_BUSY_EVERY))
}

thread_local! {
    /// Windows just restored from minimized, to check once their restore animation is over.
    static FIT_RESTORED: std::cell::RefCell<Vec<isize>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Windows found mid-animation (not at their own size), and since when.
    static FIT_ANIM: std::cell::RefCell<std::collections::HashMap<isize, Instant>> = Default::default();
}

/// How long a window not at its own size is taken to be animating before it is checked anyway.
const FIT_ANIM_WAIT: Duration = Duration::from_secs(2);

/// A window was destroyed: forget it, as Windows reuses window handles for new windows
/// (a new window with a remembered handle would never be checked).
pub fn fit_forget(h: HWND) {
    let key = h.0 as isize;
    FIT_SEEN.with(|s| s.borrow_mut().remove(&key));
    FIT_BUSY.with(|b| b.borrow_mut().remove(&key));
    FIT_ANIM.with(|t| t.borrow_mut().remove(&key));
}

/// A window was restored from minimized: check it with [`fit_new_window`] once Windows has
/// finished restoring it (its rect is mid-animation, and tiny, when the event arrives).
pub fn fit_restored_window(h: HWND) {
    let key = h.0 as isize;
    if FIT_SEEN.with(|s| s.borrow().contains(&key)) {
        return; // already checked when it was first shown
    }
    let first = FIT_RESTORED.with(|v| {
        let mut v = v.borrow_mut();
        if !v.contains(&key) {
            v.push(key);
        }
        v.len() == 1
    });
    if !first {
        return; // the timer is already set
    }
    unsafe extern "system" fn tick(_: HWND, _: u32, id: usize, _: u32) {
        let _ = KillTimer(None, id);
        for k in FIT_RESTORED.with(|v| std::mem::take(&mut *v.borrow_mut())) {
            fit_new_window(HWND(k as *mut _));
        }
    }
    unsafe {
        SetTimer(None, 0, 400, Some(tick));
    }
}

/// Check a busy app's oversized window again in a second, for up to [`FIT_BUSY_FOR`].
fn fit_later(h: HWND) {
    let key = h.0 as isize;
    let now = Instant::now();
    let again = FIT_BUSY.with(|b| {
        let mut b = b.borrow_mut();
        let e = b.entry(key).or_insert((now, now));
        e.1 = now;
        now.duration_since(e.0) < FIT_BUSY_FOR
    });
    if !again {
        FIT_BUSY.with(|b| b.borrow_mut().remove(&key));
        return;
    }
    FIT_SEEN.with(|s| s.borrow_mut().remove(&key));
    unsafe extern "system" fn tick(_: HWND, _: u32, id: usize, _: u32) {
        let _ = KillTimer(None, id);
        let keys: Vec<isize> = FIT_BUSY.with(|b| b.borrow().keys().copied().collect());
        for k in keys {
            let h = HWND(k as *mut _);
            if !IsWindow(Some(h)).as_bool() {
                FIT_BUSY.with(|b| b.borrow_mut().remove(&k));
                continue;
            }
            fit_new_window(h);
        }
    }
    unsafe {
        SetTimer(None, 0, 1000, Some(tick));
    }
}

/// Is a window that is no longer minimized back at its own place? Until its app has handled
/// the restore (seconds, for one that slept for an hour), Windows still reports the place and
/// the tiny size of minimized windows, for the window or only for its visible frame.
fn in_place(window: &RECT, frame: &RECT) -> bool {
    // minimized windows are kept at (-32000, -32000), far from any monitor
    [window, frame].iter().all(|r| r.left > -30000 || r.top > -30000)
}

/// The window's rect and its visible frame (the rect without its invisible resize borders).
unsafe fn window_and_frame(h: HWND) -> Option<(RECT, RECT)> {
    let mut r = RECT::default();
    GetWindowRect(h, &mut r).ok()?;
    let mut frame = r;
    visible_frame(h, &mut frame);
    Some((r, frame))
}

/// Where to put a window's visible frame so it fits the screen space left by the bars, or
/// `None` when it already does (or is only placed low: the user may have put it there).
/// A window larger than that space, or with its title bar under the menu bar, would leave
/// part of itself (title bar, bottom) under the bars where it can't be reached.
fn fitted_frame(frame: &RECT, work: &RECT) -> Option<RECT> {
    const SLACK: i32 = 2;
    let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);
    let (ww, wh) = (work.right - work.left, work.bottom - work.top);
    let too_big = w > ww + SLACK || h > wh + SLACK;
    let title_hidden = frame.top < work.top - SLACK;
    if !too_big && !title_hidden {
        return None;
    }
    let (w, h) = (w.min(ww), h.min(wh));
    let left = frame.left.clamp(work.left, work.right - w);
    let top = frame.top.clamp(work.top, work.bottom - h);
    Some(RECT { left, top, right: left + w, bottom: top + h })
}

/// The first time an app window is seen (shown, not minimized or maximized), move and
/// shrink it into the screen space left by the bars if it doesn't fit there, as macOS
/// does for new windows. Apps that open at the whole screen's size (their default size at
/// a high display scale) would otherwise sit under the Dock and the menu bar.
pub fn fit_new_window(h: HWND) {
    if h.is_invalid() {
        return;
    }
    let key = h.0 as isize;
    if FIT_SEEN.with(|s| s.borrow().contains(&key)) || fit_checked_recently(key) {
        return;
    }
    unsafe {
        let shown = IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && !is_cloaked(h);
        if !shown || !window_and_frame(h).is_some_and(|(r, frame)| in_place(&r, &frame)) {
            // check again once it is shown, with the whole wait for its animation
            FIT_ANIM.with(|t| t.borrow_mut().remove(&key));
            return;
        }
        // Mid restore / minimize animation the rect is not the window's own size: wait.
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let mut now = RECT::default();
        if !IsZoomed(h).as_bool() && GetWindowPlacement(h, &mut wp).is_ok() && GetWindowRect(h, &mut now).is_ok() {
            let n = wp.rcNormalPosition;
            let off = ((now.right - now.left) - (n.right - n.left)).abs().max(((now.bottom - now.top) - (n.bottom - n.top)).abs());
            // (a snapped window keeps a different size for good: check it after a while)
            if off > 4 {
                let since = FIT_ANIM.with(|t| *t.borrow_mut().entry(key).or_insert_with(Instant::now));
                if since.elapsed() < FIT_ANIM_WAIT {
                    fit_restored_window(h);
                    return;
                }
            }
            FIT_ANIM.with(|t| t.borrow_mut().remove(&key));
        }
        FIT_SEEN.with(|s| {
            let mut s = s.borrow_mut();
            if s.len() > 1024 {
                s.retain(|&k| IsWindow(Some(HWND(k as *mut _))).as_bool());
            }
            s.insert(key);
        });
        if IsZoomed(h).as_bool() || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return;
        }
        let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        // only ordinary resizable windows with a title bar: not dialogs, popups, games
        if style & WS_CAPTION.0 != WS_CAPTION.0 || style & WS_THICKFRAME.0 == 0 {
            return;
        }
        if ex & (WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0) != 0 {
            return;
        }
        let Some((mut r, mut frame)) = window_and_frame(h) else { return };
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return;
        }
        let Some(f) = fitted_frame(&frame, &mi.rcWork) else { return };
        // a busy app would block Glasspier in SetWindowPos (it waits for the app's answer)
        if !answers(h) {
            fit_later(h);
            return;
        }
        FIT_BUSY.with(|b| b.borrow_mut().remove(&key));
        // the app may have moved, restored or minimized its window before it answered
        if IsIconic(h).as_bool() || window_and_frame(h) != Some((r, frame)) {
            FIT_SEEN.with(|s| s.borrow_mut().remove(&key));
            fit_restored_window(h);
            return;
        }
        // Place the window so its visible frame lands on `f`. The invisible borders may only
        // be reported right once the window is on screen, so check and correct once.
        for _ in 0..2 {
            let (dl, dt, dr, db) = (frame.left - r.left, frame.top - r.top, r.right - frame.right, r.bottom - frame.bottom);
            let _ = SetWindowPos(
                h,
                None,
                f.left - dl,
                f.top - dt,
                (f.right - f.left) + dl + dr,
                (f.bottom - f.top) + dt + db,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            // minimized before the app got to it: its own size did not change, so check it
            // again when it is restored
            if IsIconic(h).as_bool() {
                FIT_SEEN.with(|s| s.borrow_mut().remove(&key));
                return;
            }
            if GetWindowRect(h, &mut r).is_err() || !visible_frame(h, &mut frame) || frame == f {
                break;
            }
        }
    }
}

/// On another virtual desktop, or a suspended Store app: not on screen.
unsafe fn is_cloaked(h: HWND) -> bool {
    let mut cloaked: u32 = 0;
    windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
        h,
        windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        4,
    )
    .is_ok()
        && cloaked != 0
}

/// The window's visible frame (its rect without the invisible resize borders).
unsafe fn visible_frame(h: HWND, frame: &mut RECT) -> bool {
    windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
        h,
        windows::Win32::Graphics::Dwm::DWMWA_EXTENDED_FRAME_BOUNDS,
        frame as *mut RECT as *mut _,
        std::mem::size_of::<RECT>() as u32,
    )
    .is_ok()
}

fn rect_covers(r: &RECT, mon: &RECT) -> bool {
    r.left <= mon.left && r.top <= mon.top && r.right >= mon.right && r.bottom >= mon.bottom
}

/// Whether windows of this class say nothing about full screen: the desktop, the taskbars and ours.
fn not_an_app_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "IslandWindow") || class.starts_with("WinDock.")
}

/// For windows in z-order: None = ignore this window (invisible, ours, a small overlay…),
/// Some(covers) = the first real window on the monitor, and whether it covers it all.
unsafe fn fullscreen_candidate(h: HWND, mon: &RECT) -> Option<bool> {
    if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
        return None;
    }
    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
    if ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) != 0 {
        return None;
    }
    // Cheap local geometry filter before cross-process DWM and class-name queries.
    let mut r = RECT::default();
    GetWindowRect(h, &mut r).ok()?;
    let intersects = r.left < mon.right && r.right > mon.left && r.top < mon.bottom && r.bottom > mon.top;
    if !intersects || r.right - r.left < 2 || r.bottom - r.top < 2 {
        return None;
    }
    let mut covers = rect_covers(&r, mon);
    if covers {
        // A window as big as the screen with its title bar showing (an app that opens at
        // the screen's size) is not full screen: only its content covering the screen is.
        let mut c = RECT::default();
        let mut origin = POINT::default();
        if GetClientRect(h, &mut c).is_ok() && ClientToScreen(h, &mut origin).as_bool() {
            let client = RECT { left: origin.x, top: origin.y, right: origin.x + c.right, bottom: origin.y + c.bottom };
            covers = rect_covers(&client, mon);
        }
    }
    // A maximized window takes the whole screen until the bars have their space and its app has made
    // room for them. (Full screen has no title bar.)
    if covers && crate::shellq::making_room() && IsZoomed(h).as_bool() && GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0 {
        covers = false;
    }
    // small always-on-top overlays (widgets, mini players) don't decide anything
    if !covers && ex & WS_EX_TOPMOST.0 != 0 {
        return None;
    }
    let mut cloaked: u32 = 0;
    let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
        h,
        windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        4,
    );
    if cloaked != 0 {
        return None;
    }
    if not_an_app_class(&class_name(h)) {
        return None;
    }
    Some(covers)
}

// ---------------------------------------------------------------- app bars

/// lParam of Glasspier's own TaskbarCreated broadcast (Explorer's is 0; apps only look at the
/// message). A flag set around the broadcast would not do: our tray broadcasts from its own
/// thread, and the bars on the UI thread get the message only after it returns.
pub const SELF_BROADCAST_MARK: LPARAM = LPARAM(0x5744_4B21); // "WDK!"

/// TaskbarCreated from Glasspier itself (tray start), not an Explorer restart.
pub fn is_own_taskbar_created(lp: LPARAM) -> bool {
    lp == SELF_BROADCAST_MARK
}

/// Timer the Dock and the menu bar get when Explorer was too busy to reserve their space:
/// they register and reserve again when it fires.
pub const T_APPBAR_RETRY: usize = 0x5A11;

/// Glasspier's own `SHAppBarMessage` calls in flight: our tray (on its own thread) gives them
/// more time to reach a busy Explorer than other apps' calls.
pub static OWN_APPBAR_CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn shappbar(msg: u32, abd: &mut windows::Win32::UI::Shell::APPBARDATA) -> usize {
    OWN_APPBAR_CALLS.fetch_add(1, Ordering::SeqCst);
    let r = crate::tray::with_explorer_first(|| unsafe { windows::Win32::UI::Shell::SHAppBarMessage(msg, abd) });
    OWN_APPBAR_CALLS.fetch_sub(1, Ordering::SeqCst);
    r
}

/// How long app bars wait after an `ABN_POSCHANGED` before checking their position again.
/// Every check (`ABM_QUERYPOS`) is a synchronous round trip through Explorer, and the shell sends these in bursts (all four Glasspier bars set their position at
/// start, and each change notifies the others): one check per burst instead of one per message.
pub const APPBAR_SETTLE_MS: u32 = 150;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[link(name = "user32")]
    extern "system" {
        fn CreateDesktopW(name: PCWSTR, device: *const u16, mode: *const u8, flags: u32, access: u32, security: *const u8) -> isize;
        fn SetThreadDesktop(desktop: isize) -> i32;
    }

    /// A desktop that is never shown and has no windows, and its name.
    fn empty_desktop() -> (isize, Vec<u16>) {
        const GENERIC_ALL: u32 = 0x1000_0000;
        let name = wide(&format!("GlasspierTest{}-{}", std::process::id(), unsafe { GetCurrentThreadId() }));
        let desktop = unsafe { CreateDesktopW(PCWSTR(name.as_ptr()), std::ptr::null(), std::ptr::null(), 0, GENERIC_ALL, std::ptr::null()) };
        assert!(desktop != 0);
        (desktop, name)
    }

    /// Run `f` on a desktop of its own that is never shown and has no windows: nothing it does to all
    /// windows, the taskbar or a running Glasspier reaches the user's.
    pub(crate) fn on_an_empty_desktop<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
        let run = move || unsafe {
            assert!(SetThreadDesktop(empty_desktop().0) != 0);
            assert!(crate::apps::list_windows().is_empty() && crate::tray::explorer_tray().is_none(), "the user's desktop");
            f()
        };
        std::thread::spawn(run).join().unwrap_or_else(|e| std::panic::resume_unwind(e))
    }

    #[test]
    fn a_file_whose_new_copy_cannot_be_written_stays_as_it_was() {
        let dir = std::env::temp_dir().join(format!("glasspier-test-write-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, gone) = (dir.join("config.toml"), dir.join("none").join("config.toml"));
        std::fs::write(&file, "old").unwrap();
        // (stands in for a full disk: a folder has the copy's name)
        let copy = file.with_extension(format!("tmp.{}", std::process::id()));
        std::fs::create_dir(&copy).unwrap();
        let refused = (atomic_write(&file, "new"), std::fs::read_to_string(&file).unwrap());
        std::fs::remove_dir(&copy).unwrap();
        let written = (atomic_write(&file, "new"), std::fs::read_to_string(&file).unwrap(), copy.exists());
        let nowhere = atomic_write(&gone, "new");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(refused, (false, "old".into()));
        assert_eq!(written, (true, "new".into(), false));
        assert!(!nowhere);
    }

    /// Whether this is the process of its own that the test `name` needs. If not, runs the test there: all
    /// its threads are then on a desktop that is never shown, where `on_an_empty_desktop` is for one
    /// thread only, and the settings are in one folder for all of them (and for what it starts).
    pub(crate) fn alone(name: &str) -> bool {
        use windows::Win32::System::Threading::*;
        if std::env::var("GLASSPIER_TEST_ALONE").is_ok_and(|n| n == name) {
            assert!(crate::apps::list_windows().is_empty() && crate::tray::explorer_tray().is_none(), "the user's desktop");
            return true;
        }
        let (_desktop, mut desktop) = empty_desktop();
        let mut line = wide(&format!("\"{}\" --exact {name} --nocapture", std::env::current_exe().unwrap().display()));
        let dir = std::env::temp_dir().join(format!("glasspier-test-{}-{}", std::process::id(), unsafe { GetCurrentThreadId() }));
        let ours = [("GLASSPIER_TEST_ALONE".into(), name.into()), ("GLASSPIER_TEST_DIR".into(), dir.into_os_string())];
        let env: String = std::env::vars_os().chain(ours).map(|(k, v)| format!("{}={}\0", k.to_string_lossy(), v.to_string_lossy())).collect();
        let env = wide(&env); // (ends with a second 0)
        let mut code = 1u32;
        unsafe {
            let start = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(desktop.as_mut_ptr()), ..Default::default() };
            let mut p = PROCESS_INFORMATION::default();
            CreateProcessW(None, Some(PWSTR(line.as_mut_ptr())), None, None, false, CREATE_UNICODE_ENVIRONMENT, Some(env.as_ptr() as *const _), None, &start, &mut p).unwrap();
            if WaitForSingleObject(p.hProcess, 120_000) != WAIT_OBJECT_0 {
                let _ = TerminateProcess(p.hProcess, 1);
            }
            let _ = GetExitCodeProcess(p.hProcess, &mut code);
            let _ = CloseHandle(p.hThread);
            let _ = CloseHandle(p.hProcess);
        }
        assert_eq!(code, 0, "{name} failed in its own process, which says why");
        false
    }

    #[test]
    fn glasspiers_own_windows_do_not_decide_about_full_screen() {
        // Settings over a video does not bring the bars back
        for class in ["WinDock.Settings", "WinDock.Dock", "WinDock.MenuBar", "Progman", "Shell_TrayWnd"] {
            assert!(not_an_app_class(class), "{class}");
        }
        assert!(!not_an_app_class("Chrome_WidgetWin_1"));
    }

    #[test]
    fn an_animation_gets_sixty_frames_a_second() {
        let frames = || unsafe {
            let id = SetTimer(None, 0, FRAME_MS, None);
            let (t, mut n, mut msg) = (Instant::now(), 0, MSG::default());
            while t.elapsed() < Duration::from_millis(500) {
                let _ = GetMessageW(&mut msg, None, WM_TIMER, WM_TIMER);
                n += i32::from(msg.wParam.0 == id);
            }
            let _ = KillTimer(None, id);
            n * 2
        };
        // (a busy PC may miss some)
        let best = (0..4).map(|_| frames()).max().unwrap();
        assert!(best >= 56, "{best} a second");
    }

    #[test]
    fn a_tap_shorter_than_the_time_between_two_looks_is_seen_once() {
        const DOWN: i16 = i16::MIN;
        let mut was = false;
        assert!(!newly_pressed(0, &mut was));
        // pressed and let go between two looks
        assert!(newly_pressed(1, &mut was));
        assert!(!newly_pressed(0, &mut was));
        // held over several looks: once
        assert!(newly_pressed(DOWN | 1, &mut was));
        assert!(!newly_pressed(DOWN | 1, &mut was));
        assert!(!newly_pressed(0, &mut was));
        // one already dealt with (its message came first) and let go since
        was = true;
        assert!(!newly_pressed(1, &mut was));
        assert!(newly_pressed(1, &mut was));
    }

    #[test]
    fn the_stand_in_for_switched_off_displays_gets_no_bars() {
        assert!(is_stand_in_monitor("WinDisc"));
        assert!(!is_stand_in_monitor(r"\\.\DISPLAY1"));
        assert!(!monitor_exists(HMONITOR::default()));
    }

    #[test]
    fn a_drag_is_noticed_also_from_an_app_that_is_not_in_front() {
        // A file dragged out of a File Explorer window behind others: pressing on the file does
        // not bring that window up. OLE's drag tracker has the mouse, in a thread that is not
        // the front window's.
        let class = w!("CLIPBRDWNDCLASS");
        register_class(class, Some(tracker_proc));
        unsafe extern "system" fn tracker_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            DefWindowProcW(h, m, w, l)
        }
        unsafe {
            let tracker = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinstance()), None).unwrap();
            assert_ne!(drag_tracker(), Some(tracker), "nothing dragged yet");
            SetCapture(tracker);
            assert_eq!(drag_tracker(), Some(tracker));
            assert!(drag_capture());
            let _ = ReleaseCapture();
            assert_ne!(drag_tracker(), Some(tracker), "dropped");
            let _ = DestroyWindow(tracker);
        }
    }

    #[test]
    fn our_own_taskbar_created_broadcast_is_told_from_explorers() {
        // Explorer sends it with lParam 0; ours carries a mark that reaches every thread
        assert!(is_own_taskbar_created(SELF_BROADCAST_MARK));
        assert!(!is_own_taskbar_created(LPARAM(0)));
    }

    #[test]
    fn apps_folder_items_are_opened_by_explorer() {
        assert!(opens_via_explorer("open", r"shell:AppsFolder\Microsoft.Windows.Explorer", None));
        assert!(opens_via_explorer("open", r"Shell:appsfolder\{6D809377-6AF0-444B-8957-A3773F02200E}\My App\app.exe", None));
        // everything else is launched in-process as before
        assert!(!opens_via_explorer("open", r"shell:AppsFolder\x", Some("--flag")));
        assert!(!opens_via_explorer("runas", r"shell:AppsFolder\x", None));
        assert!(!opens_via_explorer("open", r"C:\Program Files\App\app.exe", None));
        assert!(!opens_via_explorer("open", r"shell:AppsFolder\", None));
    }

    /// A window of an app that takes `busy` to answer when its window is restored: until then
    /// the window is no longer minimized but still where Windows keeps minimized ones.
    fn restoring_window(busy: Duration) -> (HWND, std::thread::JoinHandle<()>) {
        static BUSY_MS: AtomicU64 = AtomicU64::new(0);
        unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == WM_WINDOWPOSCHANGING {
                std::thread::sleep(Duration::from_millis(BUSY_MS.swap(0, Ordering::SeqCst)));
            }
            DefWindowProcW(h, m, w, l)
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let name = windows::core::w!("GlasspierTestRestoring");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: name, ..Default::default() });
            let style = WS_OVERLAPPEDWINDOW;
            let h = CreateWindowExW(Default::default(), name, name, style, 300, 250, 1000, 700, None, None, None, None).unwrap();
            let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            BUSY_MS.store(busy.as_millis() as u64, Ordering::SeqCst);
            tx.send(h.0 as isize).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
        (HWND(rx.recv().unwrap() as *mut _), thread)
    }

    #[test]
    fn a_window_a_slow_app_is_still_restoring_keeps_its_size() {
        let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }; // as Glasspier
        let (h, thread) = restoring_window(Duration::from_millis(140));
        let size = || {
            let mut r = RECT::default();
            unsafe { GetWindowRect(h, &mut r).unwrap() };
            (r.left, r.top, r.right - r.left, r.bottom - r.top)
        };
        let t = Instant::now();
        while unsafe { IsIconic(h).as_bool() } && t.elapsed() < Duration::from_secs(2) {
            std::thread::yield_now();
        }
        assert!(size().0 < -30000, "still being restored: {:?}", size());
        // found like this for longer than an animation takes
        FIT_ANIM.with(|a| a.borrow_mut().insert(h.0 as isize, Instant::now() - FIT_ANIM_WAIT * 2));
        fit_new_window(h);
        std::thread::sleep(Duration::from_millis(400));
        let after = size();
        fit_new_window(h);
        let checked = FIT_SEEN.with(|s| s.borrow().contains(&(h.0 as isize)));
        unsafe {
            let _ = PostThreadMessageW(GetWindowThreadProcessId(h, None), WM_QUIT, WPARAM(0), LPARAM(0));
        }
        thread.join().unwrap();
        assert_eq!(after, (300, 250, 1000, 700));
        assert!(checked, "checked once it is at its place");
    }

    #[test]
    fn a_window_minimized_while_it_is_fitted_is_checked_again() {
        static MINIMIZE: AtomicBool = AtomicBool::new(false);
        unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            // the first time it is asked to move
            if m == WM_WINDOWPOSCHANGING && MINIMIZE.swap(false, Ordering::SeqCst) {
                let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            }
            DefWindowProcW(h, m, w, l)
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let name = windows::core::w!("GlasspierTestMinimizing");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: name, ..Default::default() });
            let h = CreateWindowExW(Default::default(), name, name, WS_OVERLAPPEDWINDOW, 300, 0, 800, 600, None, None, None, None).unwrap();
            // its title above the screen: it needs fitting whether or not the bars reserve space
            let _ = SetWindowPos(h, None, 300, -60, 800, 600, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            tx.send(h.0 as isize).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
        let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }; // as Glasspier
        let h = HWND(rx.recv().unwrap() as *mut _);
        let seen = || FIT_SEEN.with(|s| s.borrow().contains(&(h.0 as isize)));
        // (at once: a Glasspier that is running looks at new windows too)
        MINIMIZE.store(true, Ordering::SeqCst);
        fit_new_window(h);
        let (minimized, counted) = (unsafe { IsIconic(h).as_bool() }, seen());
        unsafe {
            let _ = PostThreadMessageW(GetWindowThreadProcessId(h, None), WM_QUIT, WPARAM(0), LPARAM(0));
        }
        thread.join().unwrap();
        assert!(minimized, "minimized while it was being fitted");
        assert!(!counted, "it was not fitted: check it when it is restored");
    }

    #[test]
    fn a_window_is_at_its_place_once_both_its_rects_are() {
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        let (win, frame) = (r(300, 250, 1300, 950), r(311, 250, 1289, 939));
        let (win0, frame0) = (r(-32000, -32000, -31686, -31950), r(-31989, -32000, -31697, -31950));
        assert!(in_place(&win, &frame));
        assert!(!in_place(&win0, &frame0), "still among the minimized windows");
        assert!(!in_place(&win, &frame0), "the drawn frame comes later than the window");
        assert!(in_place(&r(-2880, -400, 0, 1300), &r(-2869, -400, -11, 1289)), "a monitor to the left");
    }

    #[test]
    fn windows_too_big_for_the_free_space_are_fitted_into_it() {
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        let work = r(0, 56, 2880, 1704);
        // an app opened at the whole screen's size: fills the free space instead
        assert_eq!(fitted_frame(&r(0, 0, 2880, 1800), &work), Some(work));
        // its title bar under the menu bar: moved down, size kept
        assert_eq!(fitted_frame(&r(100, 20, 1100, 820), &work), Some(r(100, 56, 1100, 856)));
        // taller than the free space: shrunk to it
        assert_eq!(fitted_frame(&r(200, 100, 1200, 1760), &work), Some(r(200, 56, 1200, 1704)));
        // fits, or only placed low by the user: left alone
        assert_eq!(fitted_frame(&r(100, 100, 1100, 900), &work), None);
        assert_eq!(fitted_frame(&r(100, 1200, 1100, 1780), &work), None);
    }

    #[test]
    fn a_window_as_big_as_the_screen_with_its_title_bar_showing_is_not_full_screen() {
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        let mon = r(0, 0, 2880, 1800);
        // an app opened at the screen's size: the window covers it, its content does not
        assert!(rect_covers(&r(0, 0, 2906, 1830), &mon));
        assert!(!rect_covers(&r(13, 58, 2893, 1817), &mon));
        // a video or game: its content covers the screen
        assert!(rect_covers(&r(0, 0, 2880, 1800), &mon));
        // a maximized window stays inside the space left for the bars
        assert!(!rect_covers(&r(0, 56, 2880, 1704), &mon));
    }

    #[test]
    fn the_frontmost_of_an_apps_windows_is_the_first_one_in_z_order() {
        let h = |n: isize| HWND(n as *mut _);
        let app = [h(7), h(3), h(5)];
        // desktop z-order, top to bottom: another app's window, then 5, then 7
        assert_eq!(frontmost(vec![h(1), h(5), h(9), h(7)], &app), Some(h(5)));
        // none found in z-order (closed meanwhile): the first known window
        assert_eq!(frontmost(vec![h(1), h(2)], &app), Some(h(7)));
        assert_eq!(frontmost(vec![h(1)], &[]), None);
    }

    #[test]
    fn promote_launch_respects_latest_launch_and_user_switch() {
        // Newly launched app appeared behind Telegram (fg unchanged): promote it!
        assert!(should_promote_launch(5, 5, 1000, 1050, false, false));
        // Already on top: no-op
        assert!(!should_promote_launch(5, 5, 1000, 1050, true, false));
        // Another app was launched/clicked later (gen advanced): yield to latest app!
        assert!(!should_promote_launch(5, 6, 1000, 1050, false, false));
        // User actively switched to another app while waiting: do not steal focus!
        assert!(!should_promote_launch(5, 5, 1000, 1600, false, true));
        // Foreground changed briefly within 250ms of the dock click (e.g. splash screen): still promote!
        assert!(should_promote_launch(5, 5, 1000, 1100, false, true));
    }

    #[test]
    fn exe_file_name_extracts_basename() {
        assert_eq!(exe_file_name(r"C:\Program Files\Mozilla Firefox\firefox.exe"), "firefox.exe");
        assert_eq!(exe_file_name("firefox.exe"), "firefox.exe");
    }

    #[test]
    fn extended_virtual_keys_include_windows_keys() {
        assert!(is_extended_vk(VK_LWIN));
        assert!(is_extended_vk(VK_RWIN));
        assert!(!is_extended_vk(VIRTUAL_KEY(0x41))); // 'A'
    }

    #[test]
    fn start_click_intent_closes_when_open_or_just_dismissed_by_mousedown() {
        assert_eq!(decide_start_click_action(true, None), StartClickIntent::Close);
        assert_eq!(decide_start_click_action(false, Some(25)), StartClickIntent::Close);
        assert_eq!(decide_start_click_action(false, Some(80)), StartClickIntent::Close);
        // After launching an app from Start (>=250ms before user can move to Dock), opens normally
        assert_eq!(decide_start_click_action(false, Some(250)), StartClickIntent::Open);
        assert_eq!(decide_start_click_action(false, None), StartClickIntent::Open);
    }

    #[test]
    fn a_click_on_a_bar_waits_until_what_is_open_is_closed() {
        use {ClickOn::*, Flyout::*};
        for open in [Start, QuickSettings, Notifications] {
            assert!(click_waits_for(Some(open), Other, false), "{open:?}");
            assert!(!click_waits_for(Some(open), StartButton, false), "{open:?}: the Start button closes or replaces it by itself");
            assert!(!click_waits_for(Some(open), Other, true), "{open:?}: put off once, never again: it did not close");
        }
        assert!(!click_waits_for(None, Other, false), "nothing is open");
        // closed first, the clock would open the notifications again instead of closing them
        assert!(!click_waits_for(Some(Notifications), PanelButton, false));
        assert!(!click_waits_for(Some(QuickSettings), PanelButton, false));
        assert!(click_waits_for(Some(Start), PanelButton, false));
    }

    #[test]
    fn what_is_open_is_closed_with_its_own_keys_and_then_no_more() {
        // `works`: the keys that close what is open
        let pressed = |open: Flyout, works: Option<&[VIRTUAL_KEY]>| {
            let sent = std::cell::RefCell::new(Vec::<Vec<VIRTUAL_KEY>>::new());
            let closed = close_flyout_by(open, |k| sent.borrow_mut().push(k.to_vec()), |_| works.is_some() && sent.borrow().last().map(|k| &k[..]) == works);
            (closed, sent.into_inner())
        };
        let (win, esc) = (vec![VK_LWIN], vec![VK_ESCAPE]);
        assert_eq!(pressed(Flyout::Start, Some(&win)), (true, vec![win.clone()]), "no Escape for the app that is in front by then");
        assert_eq!(pressed(Flyout::Start, Some(&esc)), (true, vec![win.clone(), esc.clone()]), "Win turns Search into Start");
        assert_eq!(pressed(Flyout::Start, None), (false, vec![win, esc.clone()]));
        // Win+A closes Quick Settings from its Wi-Fi list too, where Escape only goes back
        let win_a = vec![VK_LWIN, VIRTUAL_KEY(0x41)];
        assert_eq!(pressed(Flyout::QuickSettings, Some(&win_a)), (true, vec![win_a.clone()]));
        assert_eq!(pressed(Flyout::QuickSettings, None), (false, vec![win_a, esc.clone()]));
        // (never Win+N, which would open them when only a single notification has the focus)
        assert_eq!(pressed(Flyout::Notifications, None), (false, vec![esc]));
    }

    #[test]
    fn start_host_exe_matches_start_and_search_hosts() {
        assert!(is_start_host_exe(r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe"));
        assert!(is_start_host_exe(r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\SearchHost.exe"));
        assert!(!is_start_host_exe(r"C:\Program Files\Mozilla Firefox\firefox.exe"));
    }

    #[test]
    fn fullscreen_cache_hits_within_ttl_and_expires_after() {
        let mon = RECT { left: 0, top: 0, right: 2880, bottom: 1800 };
        let other = RECT { left: 2880, top: 0, right: 4800, bottom: 1080 };
        let t0 = Instant::now();
        let cache = vec![(mon, true, t0)];
        assert_eq!(fullscreen_cache_lookup(&cache, mon, t0 + Duration::from_millis(30)), Some(true));
        assert_eq!(fullscreen_cache_lookup(&cache, other, t0 + Duration::from_millis(30)), None);
        assert_eq!(fullscreen_cache_lookup(&cache, mon, t0 + Duration::from_millis(120)), None);
    }
}
