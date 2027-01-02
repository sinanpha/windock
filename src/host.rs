//! Persistent hidden controller window (`WinDock.Host`) owning Active/Standby
//! lifecycle, IPC routing (`--settings`, `--quit`), session shutdown, and
//! Glasspier's standby tray icon on Explorer's native taskbar.

use crate::i18n::tr;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app_icon;
use crate::config;
use crate::dock;
use crate::elevation;
use crate::explorer_tabs;
use crate::menubar;
use crate::preview;
use crate::settings;
use crate::taskbar;
use crate::tooltip;
use crate::tray;
use crate::util::{self, HOST_HWND, WM_APP_HOST_TRAY, WM_APP_SETTINGS};

const STANDBY_TRAY_UID: u32 = 1;
/// Monitors came, went or changed: look again once things settle.
const T_DISPLAY: usize = 1;
const DISPLAY_SETTLE_MS: u32 = 1000;
/// Every display is off (standby, lid closed): keep the bars and look again this much later.
const DISPLAY_OFF_MS: u32 = 5000;
/// `config.toml` could not be read or written: try again.
const T_SETTINGS: usize = 2;
const SETTINGS_AGAIN_MS: u32 = 10_000;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static KEEP_TASKBAR: AtomicBool = AtomicBool::new(false);
static TRAY_SHOWN: AtomicBool = AtomicBool::new(false);

thread_local! {
    static TRAY_HICON: Cell<isize> = const { Cell::new(0) };
}

fn next_transition(current: bool, enable: bool) -> Option<bool> {
    (current != enable).then_some(enable)
}

/// For pictures of it running.
#[cfg(test)]
pub fn pretend_active() {
    ACTIVE.store(true, Ordering::SeqCst);
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

pub fn keep_taskbar() -> bool {
    KEEP_TASKBAR.load(Ordering::SeqCst)
}

fn destroy_tray_hicon() {
    let old = TRAY_HICON.with(|c| c.replace(0));
    if old != 0 {
        unsafe {
            let _ = DestroyIcon(HICON(old as *mut _));
        }
    }
}

fn standby_nid(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: STANDBY_TRAY_UID,
        ..Default::default()
    };
    let tip = tr("Glasspier (Đang tạm tắt — bấm để mở)");
    for (i, u) in tip.encode_utf16().take(nid.szTip.len() - 1).enumerate() {
        nid.szTip[i] = u;
    }
    nid
}

fn add_standby_tray() {
    let hwnd = util::hwnd_of(&HOST_HWND);
    if hwnd.is_invalid() {
        return;
    }
    destroy_tray_hicon();
    let hicon = app_icon::create_hicon(32).unwrap_or_default();
    if !hicon.is_invalid() {
        TRAY_HICON.with(|c| c.set(hicon.0 as isize));
    }
    let mut nid = standby_nid(hwnd);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_APP_HOST_TRAY;
    nid.hIcon = hicon;
    unsafe {
        if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
    TRAY_SHOWN.store(true, Ordering::SeqCst);
}

fn remove_standby_tray() {
    if TRAY_SHOWN.swap(false, Ordering::SeqCst) {
        let hwnd = util::hwnd_of(&HOST_HWND);
        if !hwnd.is_invalid() {
            let nid = standby_nid(hwnd);
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
    }
    destroy_tray_hicon();
}

fn start_bars() {
    let mut cfg = config::load();
    if keep_taskbar() {
        cfg.hide_taskbar = false;
    }
    if cfg.hide_taskbar {
        taskbar::hide();
    }
    // App bars must be registered before our tray window starts intercepting
    // Shell_TrayWnd messages (they are forwarded afterwards anyway).
    menubar::create(&cfg);
    dock::create(&cfg);
    if cfg.tray_host {
        tray::set_order(&cfg.tray_order);
        tray::start(&cfg.tray_hidden, &cfg.tray_overflow);
    }
    explorer_tabs::set_enabled(cfg.explorer_single_window, false); // only new windows: never regroup what the user already arranged
    elevation::warm_up_launcher();
    ACTIVE.store(true, Ordering::SeqCst);
}

fn stop_bars() {
    ACTIVE.store(false, Ordering::SeqCst);
    explorer_tabs::stop();
    preview::hide();
    crate::tray_overflow::hide();
    crate::panel::hide();
    tooltip::hide();
    tray::stop();
    menubar::destroy();
    dock::destroy();
    taskbar::restore();
}

/// Give every monitor its bars soon (monitors or the settings about them changed).
pub fn request_monitor_sync() {
    let hwnd = util::hwnd_of(&HOST_HWND);
    if !hwnd.is_invalid() {
        unsafe { SetTimer(Some(hwnd), T_DISPLAY, 1, None) };
    }
}

/// Read or write the settings again soon (see `config::try_again`).
pub fn try_settings_again() {
    let hwnd = util::hwnd_of(&HOST_HWND);
    if !hwnd.is_invalid() {
        unsafe { SetTimer(Some(hwnd), T_SETTINGS, SETTINGS_AGAIN_MS, None) };
    }
}

fn sync_monitors(hwnd: HWND) {
    if !is_active() {
        return; // the bars are made for the monitors of the moment when Glasspier is on again
    }
    if crate::menu::dismiss() {
        // the menu belongs to a bar that may go: let its own message loop end first
        unsafe { SetTimer(Some(hwnd), T_DISPLAY, 50, None) };
        return;
    }
    let cfg = config::load();
    let mons = dock::bar_monitors(&cfg);
    if mons.is_empty() {
        unsafe { SetTimer(Some(hwnd), T_DISPLAY, DISPLAY_OFF_MS, None) };
        return;
    }
    let (have, want) = (dock::monitor_devices().len(), mons.len());
    if have != want {
        crate::log::write(&format!("monitors: {have} -> {want}"));
    }
    preview::hide();
    crate::tray_overflow::hide();
    crate::panel::hide();
    tooltip::hide();
    menubar::sync_monitors(&cfg, &mons);
    dock::sync_monitors(&cfg, &mons);
}

/// Create the persistent hidden `WinDock.Host` controller window and start either
/// Active (default) or Standby (when restarted from inside Standby).
pub fn init(keep_tb: bool, start_standby: bool) {
    KEEP_TASKBAR.store(keep_tb, Ordering::SeqCst);
    util::register_class(w!("WinDock.Host"), Some(host_wndproc));
    unsafe {
        if let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("WinDock.Host"),
            w!("Glasspier Host"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(util::hinstance()),
            None,
        ) {
            HOST_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            elevation::allow_messages(
                hwnd,
                &[WM_CLOSE, WM_APP_SETTINGS, WM_APP_HOST_TRAY, crate::taskbar_created_msg()],
            );
            if config::started_without() {
                try_settings_again(); // (they were read before this window was there)
            }
        }
    }
    if start_standby {
        ACTIVE.store(false, Ordering::SeqCst);
        add_standby_tray();
    } else {
        start_bars();
    }
}

/// Switch live between Active (Glasspier Dock + Menu Bar) and Standby (native Explorer taskbar).
pub fn set_active(enable: bool) {
    let Some(next) = next_transition(is_active(), enable) else {
        return;
    };
    if next {
        remove_standby_tray();
        start_bars();
    } else {
        stop_bars();
        add_standby_tray();
    }
    settings::refresh_lists();
}

/// Undo all Glasspier system changes and destroy the host window on final process exit.
pub fn shutdown() {
    settings::close();
    config::flush();
    remove_standby_tray();
    stop_bars();
    let hwnd = HWND(HOST_HWND.swap(0, Ordering::SeqCst) as *mut _);
    if !hwnd.is_invalid() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn standby_menu(hwnd: HWND) {
    let p = util::cursor_pos();
    let (_, scale) = util::monitor_at(p);
    let items = vec![
        crate::menu::Entry::item(1, tr("Mở Glasspier"), Some('\u{E713}')),
        crate::menu::Entry::item(2, tr("Bật lại Glasspier"), Some('\u{E768}')),
        crate::menu::Entry::Separator,
        crate::menu::Entry::danger_item(3, tr("Thoát hoàn toàn"), Some('\u{E7E8}')),
    ];
    let anchor = crate::menu::Anchor::AboveCursor { x: p.x, y: p.y - (8.0 * scale).round() as i32 };
    match crate::menu::show(hwnd, anchor, &items) {
        1 => settings::open(),
        2 => set_active(true),
        3 => crate::quit("menu"),
        _ => {}
    }
}

unsafe extern "system" fn host_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("host", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    match msg {
        WM_APP_SETTINGS => {
            settings::open();
            LRESULT(0)
        }
        WM_APP_HOST_TRAY => {
            match (lp.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => settings::open(),
                WM_RBUTTONUP | WM_CONTEXTMENU => standby_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0 {
                crate::end_session();
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            SetTimer(Some(hwnd), T_DISPLAY, DISPLAY_SETTLE_MS, None);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_DISPLAY => {
            let _ = KillTimer(Some(hwnd), T_DISPLAY);
            sync_monitors(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_SETTINGS => {
            if !config::try_again() {
                let _ = KillTimer(Some(hwnd), T_SETTINGS);
                if config::started_without() {
                    crate::log::write("the settings can be read now");
                    crate::restart(); // everything was set up with the defaults
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            crate::quit("asked to close");
            LRESULT(0)
        }
        _ => {
            if msg == crate::taskbar_created_msg() && msg != 0 {
                if !util::is_own_taskbar_created(lp) && !is_active() {
                    add_standby_tray();
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_is_noop_when_state_matches() {
        assert_eq!(next_transition(true, true), None);
        assert_eq!(next_transition(false, false), None);
        assert_eq!(next_transition(true, false), Some(false));
        assert_eq!(next_transition(false, true), Some(true));
    }
}
