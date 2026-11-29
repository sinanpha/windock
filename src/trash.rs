//! The Recycle Bin at the end of the dock.

use std::rc::Rc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::*;

use crate::apps::IconSet;
use crate::icons;
use crate::util;

/// Shell parsing name of the Recycle Bin.
const BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

/// Last known state: 0 = not checked yet, 1 = empty, 2 = has items.
static STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Asking the shell takes about half a second (it looks at every drive), so a background
/// thread does it every few seconds and the dock only reads the result.
pub fn start_watch() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| loop {
            let new = if is_full() { 2 } else { 1 };
            if STATE.swap(new, std::sync::atomic::Ordering::Relaxed) != new {
                util::post(&util::DOCK_HWND, util::WM_APP_REFRESH);
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
        });
    });
}

/// Whether the bin has items, as last seen by the watcher (None before its first look).
pub fn cached_full() -> Option<bool> {
    match STATE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// Does the Recycle Bin hold anything (on any drive)?
pub fn is_full() -> bool {
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info).is_ok() && info.i64NumItems > 0 }
}

/// The bin's icon as the shell draws it right now (empty or full). Not cached: it changes.
pub fn icon(small: i32, large: i32) -> Option<Rc<IconSet>> {
    let s = icons::shell_image(BIN, small);
    let l = icons::shell_image(BIN, large);
    match (s, l) {
        (Some(s), Some(l)) => Some(Rc::new(IconSet { small: s, large: l })),
        (Some(s), None) => Some(Rc::new(IconSet { small: s.clone(), large: s })),
        (None, Some(l)) => Some(Rc::new(IconSet { small: l.clone(), large: l })),
        _ => None,
    }
}

pub fn open() {
    util::launch("shell:RecycleBinFolder", None);
}

/// Empty the bin; Windows asks for confirmation first.
pub fn empty(owner: HWND) {
    unsafe {
        let _ = SHEmptyRecycleBinW(Some(owner), PCWSTR::null(), 0);
    }
}

/// Move files to the Recycle Bin (they can be restored from there), on a background thread
/// because the shell may show progress or questions.
pub fn recycle(files: Vec<String>) {
    if files.is_empty() {
        return;
    }
    std::thread::spawn(move || unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        // double-NUL-terminated list of paths
        let mut from: Vec<u16> = vec![];
        for f in &files {
            from.extend(f.encode_utf16());
            from.push(0);
        }
        from.push(0);
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: PCWSTR(from.as_ptr()),
            fFlags: FOF_ALLOWUNDO.0 as u16,
            ..Default::default()
        };
        let _ = SHFileOperationW(&mut op);
        util::post(&util::DOCK_HWND, util::WM_APP_REFRESH);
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
