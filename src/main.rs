//! WinDock — a macOS-style Dock (bottom) and Menu Bar (top) for Windows 11, in pure Rust.
//!
//! * Dock: pinned apps (imported from the taskbar) + running apps, magnification on hover,
//!   running indicators, bounce on launch, right-click menus, pin/unpin.
//! * Menu bar: Windows logo, active app name + window title, the notification-area (tray)
//!   icons, volume / network / battery, date & time.
//! * The native taskbar is hidden while WinDock runs and restored on exit.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_icon;
mod apps;
mod attention;
mod browsers;
mod config;
mod elevation;
mod filedrop;
mod dock;
mod gfx;
mod icons;
mod menubar;
mod preview;
mod settings;
mod sysinfo;
mod taskbar;
mod tooltip;
mod trash;
mod tray;
mod util;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::System::Console::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();
static CLEANED: AtomicBool = AtomicBool::new(false);
static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);
static RESTART: AtomicBool = AtomicBool::new(false);
static REOPEN_SETTINGS: AtomicBool = AtomicBool::new(false);

pub fn taskbar_created_msg() -> u32 {
    *TASKBAR_CREATED.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

/// Undo every system change we made. Safe to call more than once.
pub fn cleanup() {
    if CLEANED.swap(true, Ordering::SeqCst) {
        return;
    }
    tray::stop();
    menubar::destroy();
    dock::destroy();
    taskbar::restore();
}

pub fn quit() {
    unsafe { PostQuitMessage(0) };
}

pub fn restart() {
    RESTART.store(true, Ordering::SeqCst);
    REOPEN_SETTINGS.store(settings::is_open(), Ordering::SeqCst);
    quit();
}

/// WinDock's own menu items (ids 10..20), shared by the dock background and the menu bar.
pub fn append_app_menu(menu: HMENU) {
    use windows::core::HSTRING;
    unsafe {
        let add = |id: usize, text: &str| {
            let _ = AppendMenuW(menu, MF_STRING, id, &HSTRING::from(text));
        };
        add(13, "Task Manager");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(14, "Cài đặt WinDock…");
        add(11, "Khởi động lại WinDock");
        if !elevation::is_elevated() {
            add(15, "Chạy lại với quyền quản trị");
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(12, "Thoát WinDock");
    }
}

pub fn run_app_menu(cmd: usize) {
    match cmd {
        10 => util::launch("notepad.exe", Some(&format!("\"{}\"", config::path().display()))),
        11 => restart(),
        12 => quit(),
        13 => util::open_task_manager(),
        14 => settings::open(),
        15 => {
            if elevation::relaunch_elevated() {
                quit();
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn console_handler(_ctrl: u32) -> BOOL {
    // Runs on another thread: restore the taskbar right away, then let the loop exit.
    taskbar::restore();
    let _ = PostThreadMessageW(MAIN_THREAD.load(Ordering::SeqCst), WM_QUIT, WPARAM(0), LPARAM(0));
    BOOL(1)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--restore-taskbar") {
        taskbar::force_restore();
        return;
    }
    if args.iter().any(|a| a == "--quit") {
        // ask a running instance to exit cleanly (restores the taskbar)
        unsafe {
            if let Ok(h) = FindWindowW(w!("WinDock.Dock"), None) {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        return;
    }
    let keep_taskbar = args.iter().any(|a| a == "--keep-taskbar");
    let restarting = args.iter().any(|a| a == "--restart");

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // OLE (not just COM): the dock is a drag & drop target for files
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        MAIN_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);

        // single instance (a copy running as administrator denies us access to its mutex)
        let mutex = CreateMutexW(None, true, w!("Local\\WinDock.SingleInstance")).ok();
        let err = GetLastError();
        if err == ERROR_ALREADY_EXISTS || err == ERROR_ACCESS_DENIED {
            let acquired = restarting
                && mutex.map(|m| {
                    let r = WaitForSingleObject(m, 10_000);
                    r == WAIT_OBJECT_0 || r == WAIT_ABANDONED
                }) == Some(true);
            if !acquired {
                // Started again while running: show the settings window of the running copy.
                if let Ok(h) = FindWindowW(w!("WinDock.Dock"), None) {
                    let _ = PostMessageW(Some(h), util::WM_APP_SETTINGS, WPARAM(0), LPARAM(0));
                }
                return;
            }
        }

        let mut cfg = config::load();
        if keep_taskbar {
            cfg.hide_taskbar = false;
        }
        taskbar_created_msg();

        // Never leave the user without a taskbar, even if we panic.
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            taskbar::restore();
            default_hook(info);
        }));
        let _ = SetConsoleCtrlHandler(Some(console_handler), true);

        gfx::fonts();
        if cfg.hide_taskbar {
            taskbar::hide();
        }
        // App bars must be registered before our tray window starts intercepting
        // Shell_TrayWnd messages (they are forwarded afterwards anyway).
        menubar::create(&cfg);
        dock::create(&cfg);
        if cfg.tray_host {
            tray::start(&cfg.tray_hidden);
        }
        if args.iter().any(|a| a == "--settings") {
            settings::open();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        cleanup();
        if let Some(m) = mutex {
            let _ = ReleaseMutex(m);
        }
        if RESTART.load(Ordering::SeqCst) {
            if let Ok(exe) = std::env::current_exe() {
                let mut cmd = std::process::Command::new(exe);
                cmd.arg("--restart");
                if REOPEN_SETTINGS.load(Ordering::SeqCst) {
                    cmd.arg("--settings");
                }
                let _ = cmd.spawn();
            }
        }
    }
}
