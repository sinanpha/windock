//! Small Win32 helpers shared by all modules.

use std::collections::HashSet;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_APP_REFRESH: u32 = WM_APP + 1; // dock: re-enumerate windows
pub const WM_APP_TRAY: u32 = WM_APP + 2; // menubar: tray icons changed
pub const WM_APP_APPBAR: u32 = WM_APP + 3; // appbar callback
pub const WM_APP_FOREGROUND: u32 = WM_APP + 4; // foreground window / title changed
pub const WM_APP_REDRAW: u32 = WM_APP + 5; // dock: repaint only
pub const WM_APP_SETTINGS: u32 = WM_APP + 6; // dock: open the settings window (from `windock --settings`)
pub const WM_APP_RELOAD: u32 = WM_APP + 7; // dock / menubar: config changed, re-read it
pub const WM_APP_HOST_TRAY: u32 = WM_APP + 8; // host: standby Explorer tray icon callback
pub const WM_APP_SYSINFO: u32 = WM_APP + 9; // menubar: audio/network status changed asynchronously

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

/// One of WinDock's bars (a dock or a menu bar, on any monitor).
pub fn is_own_window(h: HWND) -> bool {
    h == hwnd_of(&DOCK_HWND) || h == hwnd_of(&MENUBAR_HWND) || {
        let c = class_name(h);
        c == "WinDock.Dock" || c == "WinDock.MenuBar"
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

/// All monitors, the primary one first.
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
    let mut v: Vec<Monitor> = handles.into_iter().filter_map(monitor_of).collect();
    v.sort_by_key(|m| (!m.primary, m.rect.left, m.rect.top));
    v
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

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Press the keys in order, then release them in reverse order (e.g. Win+A).
pub fn send_keys(vks: &[VIRTUAL_KEY]) {
    let mut inputs: Vec<INPUT> = vks.iter().map(|&v| key_input(v, false)).collect();
    inputs.extend(vks.iter().rev().map(|&v| key_input(v, true)));
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

// Windows of apps running as administrator (e.g. PowerToys) refuse ShowWindow / SetWindowPos
// from a normal process (UIPI), but accept WM_SYSCOMMAND like the taskbar sends.
fn syscommand(h: HWND, cmd: u32) {
    unsafe {
        let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
    }
}

pub fn restore_window(h: HWND) {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
            if IsIconic(h).as_bool() {
                syscommand(h, SC_RESTORE);
            }
        }
    }
}

pub fn minimize_window(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, SW_MINIMIZE);
        if !IsIconic(h).as_bool() {
            syscommand(h, SC_MINIMIZE);
        }
    }
}

pub fn maximize_window(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, SW_MAXIMIZE);
        if !IsZoomed(h).as_bool() {
            syscommand(h, SC_MAXIMIZE);
        }
    }
}

pub fn unmaximize_window(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, SW_RESTORE);
        if IsZoomed(h).as_bool() {
            syscommand(h, SC_RESTORE);
        }
    }
}

pub fn is_topmost(h: HWND) -> bool {
    unsafe { (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0 }
}

pub fn set_topmost(h: HWND, topmost: bool) {
    unsafe {
        let after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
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

/// Bring a window to the front, restoring it if minimized.
pub fn focus_window(h: HWND) {
    unsafe {
        restore_window(h);
        let ok = SetForegroundWindow(h).as_bool();
        let fg = GetForegroundWindow();
        let already_active = fg == h || GetAncestor(fg, GA_ROOTOWNER) == h;
        if !ok || !already_active {
            // Classic workaround for the foreground lock: a synthetic ALT tap.
            let inputs = [key_input(VK_MENU, false), key_input(VK_MENU, true)];
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(h);
        }
    }
}

/// Write `text` to `path` atomically via a sibling temp file + `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`
/// so interrupted writes cannot truncate `config.toml` or `window_state.toml`.
pub fn atomic_write(path: &std::path::Path, text: &str) {
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() {
        let src = wide(&tmp.to_string_lossy());
        let dst = wide(&path.to_string_lossy());
        let ok = unsafe {
            MoveFileExW(PCWSTR(src.as_ptr()), PCWSTR(dst.as_ptr()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
                .is_ok()
        };
        if ok {
            return;
        }
        let _ = std::fs::remove_file(&tmp);
    }
    let _ = std::fs::write(path, text);
}

static LAUNCH_FOCUS_GEN: AtomicU64 = AtomicU64::new(0);

/// Advance the dock interaction generation so any older pending launch watcher yields
/// foreground priority to the most recently clicked / launched app.
pub fn bump_launch_focus_gen() -> u64 {
    LAUNCH_FOCUS_GEN.fetch_add(1, Ordering::AcqRel) + 1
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

        while Instant::now() < deadline {
            if LAUNCH_FOCUS_GEN.load(Ordering::Acquire) != my_gen {
                return;
            }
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
            let sleep_ms = if elapsed < Duration::from_secs(1) {
                45
            } else if elapsed < Duration::from_millis(2500) {
                100
            } else {
                200
            };
            std::thread::sleep(Duration::from_millis(sleep_ms));
        }
    });
}

pub fn launch(path: &str, args: Option<&str>) {
    launch_verb("open", path, args);
}

/// ShellExecute on a background thread ("open", "runas", …).
pub fn launch_verb(verb: &str, path: &str, args: Option<&str>) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let path = path.to_string();
    let args = args.map(|s| s.to_string());
    let verb = verb.to_string();
    // Running as administrator: dispatch on the warm persistent STA thread with cached IShellDispatch2
    // so Explorer starts the app with normal user rights without cold COM setup latency.
    if verb != "runas" && crate::elevation::is_elevated() {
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

/// Is the foreground window a full-screen app (video, game, presentation) on the primary monitor?
/// Is an app full screen on this monitor (video, game, presentation), or is the session
/// locked? Looks at the top-most app window on the monitor, not just the foreground one:
/// a video can stay full screen on one monitor while you work on another.
pub fn foreground_is_fullscreen(mon: &RECT) -> bool {
    static DUMP_ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *DUMP_ON.get_or_init(|| std::env::var_os("WINDOCK_DUMP").is_some()) {
        return false; // debug runs render even on the lock screen
    }
    unsafe {
        use windows::Win32::UI::Shell::*;
        // locked / screen saver / user switching: get out of the way
        if let Ok(QUNS_NOT_PRESENT) = SHQueryUserNotificationState() {
            return true;
        }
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
    let covers = r.left <= mon.left && r.top <= mon.top && r.right >= mon.right && r.bottom >= mon.bottom;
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
    let cls = class_name(h);
    if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "IslandWindow")
        || cls.starts_with("WinDock.")
    {
        return None;
    }
    Some(covers)
}

// ---------------------------------------------------------------- app bars

thread_local! {
    /// Last position each of our app bars reserved.
    static APPBAR_POS: std::cell::RefCell<std::collections::HashMap<isize, (i32, i32, i32, i32)>> = Default::default();
}

/// True while WinDock itself broadcasts TaskbarCreated (our own bars must ignore it).
pub static SELF_BROADCAST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn appbar_register(hwnd: HWND) {
    APPBAR_POS.with(|m| m.borrow_mut().remove(&(hwnd.0 as isize)));
    use windows::Win32::UI::Shell::*;
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: WM_APP_APPBAR,
        ..Default::default()
    };
    unsafe {
        SHAppBarMessage(ABM_NEW, &mut abd);
    }
}

/// Reserve `thickness` px on the given edge (ABE_TOP / ABE_BOTTOM) of the monitor.
pub fn appbar_set_pos(hwnd: HWND, edge: u32, mon: RECT, thickness: i32) {
    use windows::Win32::UI::Shell::*;
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uEdge: edge,
        rc: mon,
        ..Default::default()
    };
    unsafe {
        if edge == ABE_TOP {
            abd.rc.bottom = abd.rc.top + thickness;
        } else {
            abd.rc.top = abd.rc.bottom - thickness;
        }
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        if edge == ABE_TOP {
            abd.rc.bottom = abd.rc.top + thickness;
        } else {
            abd.rc.top = abd.rc.bottom - thickness;
        }
        // Setting the same position again would make the shell notify every other app bar
        // (ours included), which then re-sets theirs: skip it.
        let same = APPBAR_POS.with(|m| m.borrow().get(&(hwnd.0 as isize)) == Some(&(abd.rc.left, abd.rc.top, abd.rc.right, abd.rc.bottom)));
        if same {
            return;
        }
        SHAppBarMessage(ABM_SETPOS, &mut abd);
        APPBAR_POS.with(|m| m.borrow_mut().insert(hwnd.0 as isize, (abd.rc.left, abd.rc.top, abd.rc.right, abd.rc.bottom)));
    }
}

pub fn appbar_remove(hwnd: HWND) {
    use windows::Win32::UI::Shell::*;
    APPBAR_POS.with(|m| m.borrow_mut().remove(&(hwnd.0 as isize)));
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() };
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut abd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
