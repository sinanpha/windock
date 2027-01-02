//! Glasspier — a macOS-style Dock (bottom) and Menu Bar (top) for Windows 11, in pure Rust.
//!
//! * Dock: pinned apps (imported from the taskbar) + running apps, magnification on hover,
//!   running indicators, bounce on launch, right-click menus, pin/unpin.
//! * Menu bar: Windows logo, active app name + window title, the notification-area (tray)
//!   icons, battery / Wi-Fi / controls, date & time.
//! * The native taskbar is hidden while Glasspier is active and restored on standby or exit.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_icon;
mod apps;
mod attention;
mod browsers;
mod config;
mod controls;
mod dock;
mod elevation;
mod endtask;
mod explorer_tabs;
mod filedrop;
mod gfx;
mod glass;
mod glide;
mod host;
mod i18n;
mod icon_art;
mod icons;
mod menu;
mod menubar;
mod moved;
mod notices;
mod panel;
mod panel_ui;
mod preview;
mod prof;
mod search;
mod settings;
mod settings_frame;
mod shellq;
mod spring;
mod jumplist;
mod log;
mod shellview;
#[cfg(test)]
mod shots;
mod status_icons;
mod sysinfo;
mod taskbar;
mod text;
mod theme;
mod tooltip;
mod trash;
mod tray;
mod tray_overflow;
mod util;
mod bluetooth;
mod wifi_join;
mod window_state;

use crate::i18n::tr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::System::Console::*;
use windows::Win32::System::Recovery::RESTART_NO_REBOOT;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();
static CLEANED: AtomicBool = AtomicBool::new(false);
static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);
static RESTART: AtomicBool = AtomicBool::new(false);
static REOPEN_SETTINGS: AtomicBool = AtomicBool::new(false);
static RESTART_STANDBY: AtomicBool = AtomicBool::new(false);

pub fn taskbar_created_msg() -> u32 {
    *TASKBAR_CREATED.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

/// Undo every system change we made. Safe to call more than once.
pub fn cleanup() {
    if CLEANED.swap(true, Ordering::SeqCst) {
        return;
    }
    host::shutdown();
}

/// End Glasspier; `why` goes into the journal.
pub fn quit(why: &str) {
    log::write(&format!("quit: {why}"));
    unsafe { PostQuitMessage(0) };
}

/// Windows is signing out, or closes Glasspier to update or replace a file. In the second case
/// nobody ends the process for us: without quitting it stayed on with no bars, and no other
/// copy could start.
pub fn end_session() {
    quit("Windows ends the session or closes the app");
    cleanup();
}

pub fn restart() {
    RESTART.store(true, Ordering::SeqCst);
    REOPEN_SETTINGS.store(settings::is_open(), Ordering::SeqCst);
    RESTART_STANDBY.store(!host::is_active(), Ordering::SeqCst);
    quit("restart");
}

/// Glasspier's own menu items (ids 10..20), shared by the dock background and the menu bar.
pub fn app_menu_items() -> Vec<menu::Entry> {
    let mut items = vec![
        menu::Entry::item(13, tr("Task Manager"), Some('\u{E9D9}')),
        menu::Entry::Separator,
        menu::Entry::item(14, tr("Mở Glasspier…"), Some('\u{E713}')),
        menu::Entry::item(16, tr("Tạm tắt về Taskbar Windows"), Some('\u{E769}')),
        menu::Entry::item(11, tr("Khởi động lại Glasspier"), Some('\u{E72C}')),
    ];
    if !elevation::is_elevated() {
        items.push(menu::Entry::item(15, tr("Chạy lại với quyền quản trị"), Some('\u{EA18}')));
    }
    items.push(menu::Entry::Separator);
    items.push(menu::Entry::danger_item(12, tr("Thoát hoàn toàn"), Some('\u{E7E8}')));
    items
}

pub fn run_app_menu(cmd: usize) {
    match cmd {
        10 => util::launch("notepad.exe", Some(&format!("\"{}\"", config::path().display()))),
        11 => restart(),
        12 => quit("menu"),
        13 => util::open_task_manager(),
        14 => settings::open(),
        15 => {
            if elevation::relaunch_elevated() {
                quit("starting again as administrator");
            }
        }
        16 => host::set_active(false),
        _ => {}
    }
}

fn find_running_host() -> Option<HWND> {
    unsafe {
        FindWindowW(w!("WinDock.Host"), None)
            .ok()
            .filter(|h| !h.is_invalid())
            .or_else(|| FindWindowW(w!("WinDock.Dock"), None).ok().filter(|h| !h.is_invalid()))
    }
}

/// `--quit`: ask the copy that runs to exit cleanly (it restores the taskbar) and wait briefly for
/// its exit. `clean_up` once none runs, also when none did: it may have been ended or crashed.
fn quit_running(host: Option<HWND>, patience: std::time::Duration, clean_up: impl FnOnce()) {
    if let Some(h) = host {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            let deadline = std::time::Instant::now() + patience;
            while IsWindow(Some(h)).as_bool() {
                if std::time::Instant::now() >= deadline {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
        }
    }
    clean_up();
}

/// Everything of Glasspier is gone, but an Explorer that hangs has not taken everything back yet (the
/// bars' space, the taskbar's own setting): give it a little longer. Not once another copy starts.
fn wait_for_explorer() {
    let start = std::time::Instant::now();
    while !shellq::finish(std::time::Duration::from_millis(100)) && start.elapsed().as_secs() < 10 && find_running_host().is_none() {}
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
        wait_for_explorer();
        return;
    }
    if let Some((aumid, files)) = filedrop::parse_activate_args(&args) {
        // helper started by an elevated Glasspier: open dropped files with a packaged app
        let ok = filedrop::run_activate(&aumid, &files);
        std::process::exit(if ok { 0 } else { 1 });
    }
    if let Some(i) = args.iter().position(|a| a == "--start-up") {
        // the installer, once the files are there
        elevation::start_up_as_installed(&args[i + 1..]);
        return;
    }
    if args.iter().any(|a| a == "--quit") {
        quit_running(find_running_host(), std::time::Duration::from_secs(3), taskbar::restore_after_crash);
        return;
    }
    let keep_taskbar = args.iter().any(|a| a == "--keep-taskbar");
    let restarting = args.iter().any(|a| a == "--restart");
    let start_standby = args.iter().any(|a| a == "--standby");

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // OLE (not just COM): the dock is a drag & drop target for files
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        MAIN_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);

        // single instance (a copy running as administrator denies us access to its mutex)
        // (its name is from before 0.2.0, see `moved`: an older version counts too)
        let mutex = CreateMutexW(None, true, w!("Local\\WinDock.SingleInstance")).ok();
        let err = GetLastError();
        if err == ERROR_ALREADY_EXISTS || err == ERROR_ACCESS_DENIED {
            let acquired = restarting
                && mutex.map(|m| {
                    let r = WaitForSingleObject(m, 10_000);
                    r == WAIT_OBJECT_0 || r == WAIT_ABANDONED
                }) == Some(true);
            if !acquired {
                // Started again while running: show the Glasspier window of the running copy.
                if let Some(h) = find_running_host().filter(|_| !restarting) {
                    let _ = PostMessageW(Some(h), util::WM_APP_SETTINGS, WPARAM(0), LPARAM(0));
                }
                return;
            }
        }

        // (now that the other version, if one was running, is gone)
        let taken_over = config::take_over_from_windock();
        elevation::take_over_from_windock();
        app_icon::take_over_from_windock();

        taskbar_created_msg();
        if let Some(t) = taken_over {
            log::write(&t);
        }
        log::write(&format!(
            "start {}{} {}",
            env!("CARGO_PKG_VERSION"),
            if elevation::is_elevated() { " (administrator)" } else { "" },
            args[1..].join(" ")
        ));
        // Should Glasspier ever crash or hang, Windows starts it again (once it ran for a minute).
        let _ = windows::Win32::System::Recovery::RegisterApplicationRestart(w!("--restart"), RESTART_NO_REBOOT);

        // Never leave the user without a taskbar, even if we panic.
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
            log::write(&format!("panic at {at}"));
            // A panic on a worker thread (Explorer tabs, launcher) leaves the app running: then
            // restoring would show the native taskbar next to the Dock until a restart.
            if GetCurrentThreadId() == MAIN_THREAD.load(Ordering::SeqCst) {
                taskbar::restore();
            }
            default_hook(info);
        }));
        let _ = SetConsoleCtrlHandler(Some(console_handler), true);

        gfx::fonts();
        i18n::init(&config::load().language);
        host::init(keep_taskbar, start_standby);
        if args.iter().any(|a| a == "--settings") {
            settings::open();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        cleanup();
        // COM objects held in thread-locals must go now, not inside ExitProcess.
        sysinfo::shutdown();
        text::shutdown();
        if let Some(m) = mutex {
            let _ = ReleaseMutex(m);
        }
        if RESTART.load(Ordering::SeqCst) {
            if let Ok(exe) = std::env::current_exe() {
                let mut cmd = std::process::Command::new(exe);
                let flags = elevation::build_relaunch_args(
                    RESTART_STANDBY.load(Ordering::SeqCst),
                    REOPEN_SETTINGS.load(Ordering::SeqCst),
                    host::keep_taskbar(),
                );
                cmd.args(&flags);
                if let Err(e) = cmd.spawn() {
                    log::write(&format!("could not start again: {e}"));
                }
            }
        } else {
            wait_for_explorer();
        }
        // Everything is released: end here instead of unloading the DLLs, where a shell DLL
        // (windowsudk.shellcommon) now and then crashes releasing a thread-pool timer, which
        // left a crash report and dump behind a clean quit.
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A message-only window on a thread of its own, which handles its messages or not.
    fn host(answers: bool) -> HWND {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap();
            tx.send(h.0 as isize).unwrap();
            let mut msg = MSG::default();
            while answers && IsWindow(Some(h)).as_bool() && GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_secs(1));
        });
        HWND(rx.recv().unwrap() as *mut _)
    }

    #[test]
    fn quitting_cleans_up_once_no_copy_runs() {
        let cleans_up = |host, ms| {
            let mut done = false;
            quit_running(host, Duration::from_millis(ms), || done = true);
            done
        };
        assert!(cleans_up(None, 0), "it was ended or crashed before");
        assert!(cleans_up(Some(host(true)), 5000), "it quits");
        assert!(!cleans_up(Some(host(false)), 100), "it still runs: it would hide the taskbar again");
    }
}
