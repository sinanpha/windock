//! Dropping files on the dock (OLE drag & drop target).
//!
//! * on an app icon: open the files with that app ("Mở bằng Zalo")
//! * on File Explorer: open the folder of the file
//! * (held over a running app for a moment, its window comes to the front: `spring.rs`, which
//!   also works when WinDock runs as administrator and gets no OLE drag events)
//! * .exe / .lnk dropped between icons: pin them there
//!
//! The dock decides what a drop means (`dock::file_drag_over`); this module talks OLE:
//! it reads the file list (CF_HDROP), draws the drag image with a description through
//! `IDropTargetHelper`, and performs "open with" launches.

use std::cell::RefCell;
use std::sync::OnceLock;

use windows::core::{implement, Interface, Ref, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;

use crate::apps::Launch;
use crate::util;

/// What dropping at the current position would do (decided by the dock).
#[derive(Clone, Debug, PartialEq)]
pub enum Hint {
    None,
    /// "Mở bằng <app>"
    OpenWith(String),
    /// "Mở trong File Explorer"
    OpenLocation,
    /// "Ghim vào Dock"
    Pin,
    /// "Chuyển vào Thùng rác"
    Trash,
}

#[implement(IDropTarget)]
struct DockDrop {
    hwnd: HWND,
    helper: Option<IDropTargetHelper>,
    data: RefCell<Option<IDataObject>>,
    files: RefCell<Vec<String>>,
    last_hint: RefCell<Option<Hint>>,
}

pub fn register(hwnd: HWND) {
    unsafe {
        let helper: Option<IDropTargetHelper> = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok();
        let target: IDropTarget = DockDrop {
            hwnd,
            helper,
            data: RefCell::new(None),
            files: RefCell::new(vec![]),
            last_hint: RefCell::new(None),
        }
        .into();
        let _ = RegisterDragDrop(hwnd, &target);
    }
}

pub fn unregister(hwnd: HWND) {
    unsafe {
        let _ = RevokeDragDrop(hwnd);
    }
}

/// Paths of the files in a drag (CF_HDROP), empty if it carries no files.
fn files_of(data: &IDataObject) -> Vec<String> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut out = vec![];
    unsafe {
        let Ok(mut medium) = data.GetData(&fmt) else { return out };
        let hdrop = HDROP(medium.u.hGlobal.0);
        let n = DragQueryFileW(hdrop, u32::MAX, None);
        for i in 0..n {
            let len = DragQueryFileW(hdrop, i, None);
            let mut buf = vec![0u16; len as usize + 1];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            out.push(util::from_wide(&buf));
        }
        ReleaseStgMedium(&mut medium);
    }
    out
}

/// Text under the drag image ("Mở bằng Zalo"), shown by the drag source's image manager.
fn set_description(data: &IDataObject, hint: &Hint) {
    let (kind, msg, insert) = match hint {
        Hint::None => (DROPIMAGE_INVALID, String::new(), String::new()),
        Hint::OpenWith(app) => (DROPIMAGE_COPY, "Mở bằng %1".to_string(), app.clone()),
        Hint::OpenLocation => (DROPIMAGE_LINK, "Mở trong %1".to_string(), "File Explorer".to_string()),
        Hint::Pin => (DROPIMAGE_LINK, "Ghim vào %1".to_string(), "Dock".to_string()),
        Hint::Trash => (DROPIMAGE_MOVE, "Chuyển vào %1".to_string(), "Thùng rác".to_string()),
    };
    unsafe {
        // DROPDESCRIPTION is a packed struct: fill plain arrays, then build it in one go
        let fill = |s: &str| {
            let mut a = [0u16; 260];
            for (i, u) in s.encode_utf16().take(259).enumerate() {
                a[i] = u;
            }
            a
        };
        let d = DROPDESCRIPTION { r#type: kind, szMessage: fill(&msg), szInsert: fill(&insert) };
        let Ok(hg) = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of::<DROPDESCRIPTION>()) else { return };
        let p = GlobalLock(hg) as *mut DROPDESCRIPTION;
        if p.is_null() {
            let _ = GlobalFree(Some(hg));
            return;
        }
        std::ptr::write_unaligned(p, d);
        let _ = GlobalUnlock(hg);
        static CF_DROP_DESC: OnceLock<u16> = OnceLock::new();
        let cf = *CF_DROP_DESC.get_or_init(|| RegisterClipboardFormatW(windows::core::w!("DropDescription")) as u16);
        let fmt = FORMATETC {
            cfFormat: cf,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let mut medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, ..Default::default() };
        medium.u.hGlobal = hg;
        // fRelease = true: the data object owns the memory now (or frees it on failure)
        if data.SetData(&fmt, &medium, true).is_err() {
            let _ = GlobalFree(Some(hg));
        }
    }
}

fn effect_for(hint: &Hint) -> DROPEFFECT {
    match hint {
        Hint::None => DROPEFFECT_NONE,
        Hint::OpenWith(_) => DROPEFFECT_COPY,
        Hint::OpenLocation | Hint::Pin => DROPEFFECT_LINK,
        Hint::Trash => DROPEFFECT_MOVE,
    }
}

impl DockDrop_Impl {
    fn over(&self, pt: &POINTL) -> DROPEFFECT {
        let hint = {
            let files = self.files.borrow();
            crate::dock::file_drag_over(self.hwnd, pt.x, pt.y, &files)
        };
        let changed = self.last_hint.borrow().as_ref() != Some(&hint);
        if changed {
            if let Some(data) = self.data.borrow().as_ref() {
                set_description(data, &hint);
            }
            *self.last_hint.borrow_mut() = Some(hint.clone());
        }
        effect_for(&hint)
    }
}

impl IDropTarget_Impl for DockDrop_Impl {
    fn DragEnter(&self, pdataobj: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, pdweffect: *mut DROPEFFECT) -> Result<()> {
        let data = pdataobj.ok()?.clone();
        *self.files.borrow_mut() = files_of(&data);
        *self.data.borrow_mut() = Some(data.clone());
        *self.last_hint.borrow_mut() = None;
        let eff = self.over(pt);
        unsafe {
            *pdweffect = eff;
            if let Some(h) = &self.helper {
                let _ = h.DragEnter(self.hwnd, &data, &POINT { x: pt.x, y: pt.y }, eff);
            }
        }
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, pdweffect: *mut DROPEFFECT) -> Result<()> {
        let eff = self.over(pt);
        unsafe {
            *pdweffect = eff;
            if let Some(h) = &self.helper {
                let _ = h.DragOver(&POINT { x: pt.x, y: pt.y }, eff);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        *self.last_hint.borrow_mut() = None;
        if let Some(data) = self.data.borrow_mut().take() {
            set_description(&data, &Hint::None);
        }
        self.files.borrow_mut().clear();
        crate::dock::file_drag_leave(self.hwnd);
        if let Some(h) = &self.helper {
            unsafe {
                let _ = h.DragLeave();
            }
        }
        Ok(())
    }

    fn Drop(&self, pdataobj: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, pdweffect: *mut DROPEFFECT) -> Result<()> {
        let data = pdataobj.ok()?.clone();
        let files = files_of(&data);
        let hint = crate::dock::file_drag_over(self.hwnd, pt.x, pt.y, &files);
        // to the bin: we move the files ourselves, so the source must not do anything more
        let eff = if hint == Hint::Trash { DROPEFFECT_NONE } else { effect_for(&hint) };
        unsafe {
            *pdweffect = eff;
            if let Some(h) = &self.helper {
                let _ = h.Drop(&data, &POINT { x: pt.x, y: pt.y }, eff);
            }
        }
        *self.last_hint.borrow_mut() = None;
        self.data.borrow_mut().take();
        self.files.borrow_mut().clear();
        crate::dock::file_drop(self.hwnd, pt.x, pt.y, files, &data);
        Ok(())
    }
}

// ---------------------------------------------------------------- opening files with an app

fn quote_all(files: &[String]) -> String {
    files.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(" ")
}

/// Packaged / Store apps (shell:AppsFolder\<AUMID>) are opened through the activation manager.
fn activate_for_files(aumid: &str, data: &IDataObject) -> bool {
    unsafe {
        let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
        else {
            return false;
        };
        let Ok(items) = SHCreateShellItemArrayFromDataObject::<_, IShellItemArray>(data) else { return false };
        mgr.ActivateForFile(&HSTRING::from(aumid), &items, PCWSTR::null()).is_ok()
    }
}

/// Target, arguments and AppUserModelID of a shortcut.
fn read_shortcut(path: &str) -> Option<(String, String, Option<String>)> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Load(&HSTRING::from(path), STGM_READ).ok()?;
        let mut target = [0u16; 1024];
        let _ = link.GetPath(&mut target, std::ptr::null_mut(), 0);
        let mut args = [0u16; 2048];
        let _ = link.GetArguments(&mut args);
        let aumid = crate::apps::shortcut_aumid(path);
        Some((util::from_wide(&target), util::from_wide(&args), aumid))
    }
}

#[derive(Debug, PartialEq)]
enum OpenCmd {
    /// Packaged app: activate it for the files.
    Activate(String),
    /// Run `exe` with these arguments (the app's own, then the quoted files).
    Exec(String, String),
}

/// How to open `files` with the app that `launch` starts.
fn open_command(launch: &Launch, files: &[String]) -> Option<OpenCmd> {
    if files.is_empty() {
        return None;
    }
    let lower = launch.path.to_lowercase();
    if lower.starts_with("shell:appsfolder\\") {
        return Some(OpenCmd::Activate(launch.path[17..].to_string()));
    }
    let (exe, mut args) = if lower.ends_with(".lnk") {
        match read_shortcut(&launch.path)? {
            (t, a, _) if !t.is_empty() => (t, a),
            (_, _, Some(aumid)) => return Some(OpenCmd::Activate(aumid)),
            _ => return None,
        }
    } else {
        (launch.path.clone(), launch.args.clone().unwrap_or_default())
    };
    if !args.is_empty() {
        args.push(' ');
    }
    args.push_str(&quote_all(files));
    Some(OpenCmd::Exec(exe, args))
}

/// Open `files` with the app started by `launch`. Returns false if it does not know how.
pub fn open_with(launch: &Launch, files: &[String], data: &IDataObject) -> bool {
    match open_command(launch, files) {
        Some(OpenCmd::Activate(aumid)) => activate_for_files(&aumid, data),
        Some(OpenCmd::Exec(exe, args)) => {
            util::launch(&exe, Some(&args));
            true
        }
        None => false,
    }
}

/// Open the folder of the dropped item in File Explorer.
pub fn open_location(files: &[String]) {
    let Some(f) = files.first() else { return };
    if std::path::Path::new(f).is_dir() {
        util::launch("explorer.exe", Some(&format!("\"{f}\"")));
    } else {
        util::open_file_location(f);
    }
}

/// Files that can be pinned to the dock (programs and shortcuts).
pub fn pinnable(files: &[String]) -> bool {
    !files.is_empty()
        && files.iter().all(|f| {
            let l = f.to_lowercase();
            l.ends_with(".exe") || l.ends_with(".lnk") || l.ends_with(".url") || l.ends_with(".appref-ms")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<String> {
        vec![r"C:\a b\report.pdf".into(), r"D:\x.txt".into()]
    }

    #[test]
    fn exe_gets_quoted_files() {
        let cmd = open_command(&Launch::path(r"C:\Code\Code.exe"), &files());
        assert_eq!(cmd, Some(OpenCmd::Exec(r"C:\Code\Code.exe".into(), r#""C:\a b\report.pdf" "D:\x.txt""#.into())));
    }

    #[test]
    fn browser_profile_keeps_its_arguments() {
        let l = Launch { path: "chrome.exe".into(), args: Some(r#"--profile-directory="Profile 8""#.into()) };
        let cmd = open_command(&l, &files()[1..]);
        assert_eq!(cmd, Some(OpenCmd::Exec("chrome.exe".into(), r#"--profile-directory="Profile 8" "D:\x.txt""#.into())));
    }

    #[test]
    fn store_app_is_activated() {
        let cmd = open_command(&Launch::path(r"shell:AppsFolder\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"), &files());
        assert_eq!(cmd, Some(OpenCmd::Activate("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into())));
    }

    #[test]
    fn nothing_to_open() {
        assert_eq!(open_command(&Launch::path("x.exe"), &[]), None);
    }

    #[test]
    fn only_programs_are_pinnable() {
        assert!(pinnable(&[r"C:\x\App.EXE".into(), r"C:\y\z.lnk".into()]));
        assert!(!pinnable(&[r"C:\x\App.exe".into(), r"C:\notes.txt".into()]));
        assert!(!pinnable(&[]));
    }

    /// Reads a real shortcut of this machine (skipped when it is not there).
    #[test]
    #[ignore]
    fn chrome_profile_shortcut_on_this_pc() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let p = std::env::var("APPDATA").unwrap() + r"\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\Nam - Chrome.lnk";
        let cmd = open_command(&Launch::path(&p), &files()[1..]);
        println!("{cmd:?}");
        assert!(matches!(cmd, Some(OpenCmd::Exec(exe, args)) if exe.ends_with("chrome.exe") && args.contains("--profile-directory=Default") && args.ends_with(r#""D:\x.txt""#)));
    }
}
