//! The Recycle Bin at the end of the dock.
//!
//! Uses event-driven `SHChangeNotifyRegister` (ShellLevel only, narrowed to Recycle Bin
//! create/delete/rename events with 1.5s debounce) and an O(1) `IShellFolder::EnumObjects` +
//! `IEnumIDList::Next(1)` probe instead of `SHQueryRecycleBinW` (which scans every deleted
//! file across all drives to compute total byte size and burns ~400ms CPU per call).

use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps::IconSet;
use crate::icons;
use crate::util;

/// Shell parsing name of the Recycle Bin.
const BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";
const WM_TRASH_NOTIFY: u32 = WM_APP + 60;
const WM_TRASH_TRIGGER: u32 = WM_APP + 61;
const T_DEBOUNCE: usize = 1;
const T_FALLBACK: usize = 2;

/// Last known state: 0 = not checked yet, 1 = empty, 2 = has items.
static STATE: AtomicU8 = AtomicU8::new(0);
static WATCH_HWND: AtomicIsize = AtomicIsize::new(0);

fn refresh_state() {
    let new = if is_full() { 2 } else { 1 };
    if STATE.swap(new, Ordering::Relaxed) != new {
        util::post(&util::DOCK_HWND, util::WM_APP_REFRESH);
    }
}

unsafe extern "system" fn watch_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRASH_NOTIFY => {
            let lock = SHChangeNotification_Lock(HANDLE(wp.0 as *mut _), lp.0 as u32, None, None);
            if !lock.is_invalid() {
                let _ = SHChangeNotification_Unlock(lock);
            }
            let _ = SetTimer(Some(hwnd), T_DEBOUNCE, 1500, None);
            LRESULT(0)
        }
        WM_TRASH_TRIGGER => {
            let _ = SetTimer(Some(hwnd), T_DEBOUNCE, 200, None);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_DEBOUNCE => {
            let _ = KillTimer(Some(hwnd), T_DEBOUNCE);
            refresh_state();
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_FALLBACK => {
            refresh_state();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Start an event-driven Recycle Bin watcher on a background STA thread (zero idle polling).
pub fn start_watch() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            refresh_state();

            util::register_class(w!("WinDock.TrashWatch"), Some(watch_proc));
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("WinDock.TrashWatch"),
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
            ) else {
                CoUninitialize();
                return;
            };
            WATCH_HWND.store(hwnd.0 as isize, Ordering::Release);

            let mut reg_id = 0u32;
            if let Ok(pidl) = SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, 0, None) {
                let entry = SHChangeNotifyEntry {
                    pidl,
                    fRecursive: windows::core::BOOL(0),
                };
                let events = SHCNE_CREATE.0
                    | SHCNE_DELETE.0
                    | SHCNE_MKDIR.0
                    | SHCNE_RMDIR.0
                    | SHCNE_RENAMEITEM.0
                    | SHCNE_RENAMEFOLDER.0
                    | SHCNE_UPDATEDIR.0
                    | SHCNE_UPDATEITEM.0;
                reg_id = SHChangeNotifyRegister(
                    hwnd,
                    SHCNRF_ShellLevel | SHCNRF_NewDelivery,
                    events as i32,
                    WM_TRASH_NOTIFY,
                    1,
                    &entry,
                );
                CoTaskMemFree(Some(pidl as *const _));
            }
            if reg_id == 0 {
                let _ = SetTimer(Some(hwnd), T_FALLBACK, 60_000, None);
            }

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if reg_id != 0 {
                let _ = SHChangeNotifyDeregister(reg_id);
            }
            let _ = DestroyWindow(hwnd);
            CoUninitialize();
        });
    });
}

/// Ask the watcher to re-check the Recycle Bin (e.g. after emptying or recycling from Glasspier).
pub fn trigger_check() {
    let h = HWND(WATCH_HWND.load(Ordering::Acquire) as *mut _);
    if !h.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_TRASH_TRIGGER, WPARAM(0), LPARAM(0));
        }
    }
}

/// Whether the bin has items, as last seen by the watcher (None before its first look).
pub fn cached_full() -> Option<bool> {
    match STATE.load(Ordering::Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// O(1) Recycle Bin emptiness check: binds to `FOLDERID_RecycleBinFolder` and asks
/// `IEnumIDList::Next(1)` whether at least one item exists, avoiding `SHQueryRecycleBinW`'s
/// full scan across every deleted file on every drive.
pub fn is_full() -> bool {
    unsafe {
        let Ok(pidl) = SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, 0, None) else {
            return false;
        };
        let result = (|| -> Option<bool> {
            let desktop: IShellFolder = SHGetDesktopFolder().ok()?;
            let bin: IShellFolder = desktop.BindToObject(pidl, None).ok()?;
            let mut enum_obj: Option<IEnumIDList> = None;
            let hr = bin.EnumObjects(
                HWND::default(),
                (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32,
                &mut enum_obj,
            );
            if hr.is_err() {
                return None;
            }
            let enum_ids = enum_obj?;
            let mut item: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
            let mut fetched = 0u32;
            let has_one = enum_ids.Next(&mut item, Some(&mut fetched)).is_ok() && fetched > 0;
            if !item[0].is_null() {
                CoTaskMemFree(Some(item[0] as *const _));
            }
            Some(has_one)
        })();
        CoTaskMemFree(Some(pidl as *const _));
        result.unwrap_or(false)
    }
}

/// The bin's icon as the shell draws it right now (empty or full). Not cached: it changes.
pub fn icon(small: i32, large: i32) -> Option<Rc<IconSet>> {
    let (s, l) = icons::shell_icon_pair(BIN, small, large);
    IconSet::pair(s, l)
}

pub fn open() {
    util::launch("shell:RecycleBinFolder", None);
}

/// Empty the bin on a background STA thread so emptying large bins never blocks the UI thread.
pub fn empty(_owner: HWND) {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SHEmptyRecycleBinW(None, windows::core::PCWSTR::null(), 0);
        trigger_check();
        util::post(&util::DOCK_HWND, util::WM_APP_REFRESH);
        CoUninitialize();
    });
}

/// Move files to the Recycle Bin (they can be restored from there), on a background thread
/// because the shell may show progress or questions.
pub fn recycle(files: Vec<String>) {
    if files.is_empty() {
        return;
    }
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // double-NUL-terminated list of paths
        let mut from: Vec<u16> = vec![];
        for f in &files {
            from.extend(f.encode_utf16());
            from.push(0);
        }
        from.push(0);
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: windows::core::PCWSTR(from.as_ptr()),
            fFlags: FOF_ALLOWUNDO.0 as u16,
            ..Default::default()
        };
        let _ = SHFileOperationW(&mut op);
        trigger_check();
        util::post(&util::DOCK_HWND, util::WM_APP_REFRESH);
        CoUninitialize();
    });
}

#[cfg(test)]
mod tests {
    /// Manual timing check: cargo test -- --ignored trash_timing --nocapture
    #[test]
    #[ignore]
    fn trash_timing() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        for _ in 0..2 {
            let t = std::time::Instant::now();
            let full = super::is_full();
            let a = t.elapsed();
            let icon = super::icon(96, 96).is_some();
            println!("is_full={full} in {a:?}; icon={icon} in {:?}", t.elapsed() - a);
        }
    }
}
