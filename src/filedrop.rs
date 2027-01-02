//! Dropping files on the dock (OLE drag & drop target).
//!
//! * on an app icon: open the files with that app ("Mở bằng Zalo")
//! * on File Explorer: open the folder of the file
//! * (held over a running app for a moment, its window comes to the front: `spring.rs`, which
//!   also works when Glasspier runs as administrator and gets no OLE drag events)
//! * .exe / .lnk dropped between icons: pin them there
//!
//! The dock decides what a drop means (`dock::file_drag_over`); this module talks OLE:
//! it reads the file list (CF_HDROP), draws the drag image with a description through
//! `IDropTargetHelper`, and performs "open with" launches.

use crate::i18n::tr;
use std::cell::RefCell;
use std::sync::OnceLock;

use windows::core::{implement, Interface, Ref, Result, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{WM_COPYDATA, WM_DROPFILES};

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

/// Accept files dropped on the dock window `hwnd`.
///
/// Normally through OLE (`IDropTarget`), which also tells the drag source what a drop would
/// do while it is over the dock. When Glasspier runs as administrator Windows (UIPI) blocks OLE
/// drag events from normal apps, and a registered OLE target also stops Windows from falling
/// back to the classic `WM_DROPFILES` drop; so in that mode the window accepts `WM_DROPFILES`
/// instead (and lets normal apps send it), handled by `handle_dropfiles`.
pub fn register(hwnd: HWND) {
    if crate::elevation::is_elevated() {
        // WM_DROPFILES, WM_COPYDATA and WM_COPYGLOBALDATA carry the classic drop
        crate::elevation::allow_messages(hwnd, &[WM_DROPFILES, WM_COPYDATA, 0x0049]);
        unsafe { DragAcceptFiles(hwnd, true) };
        return;
    }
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
        DragAcceptFiles(hwnd, false);
    }
}

/// Files of a classic drop (`WM_DROPFILES`).
fn files_of_hdrop(hdrop: HDROP) -> Vec<String> {
    unsafe {
        let n = DragQueryFileW(hdrop, u32::MAX, None);
        (0..n)
            .map(|i| {
                let len = DragQueryFileW(hdrop, i, None);
                let mut buf = vec![0u16; len as usize + 1];
                DragQueryFileW(hdrop, i, Some(&mut buf));
                util::from_wide(&buf)
            })
            .collect()
    }
}

/// `WM_DROPFILES` on dock `hwnd` (the elevated mode of `register`): act like an OLE drop there.
pub fn handle_dropfiles(hwnd: HWND, hdrop: HDROP) {
    let files = files_of_hdrop(hdrop);
    let mut pt = POINT::default();
    unsafe {
        let _ = DragQueryPoint(hdrop, &mut pt);
        DragFinish(hdrop);
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
    }
    if files.is_empty() {
        return;
    }
    // what the drop means there (also where a program would be pinned), then do it
    let _ = crate::dock::file_drag_over(hwnd, pt.x, pt.y, &files);
    crate::dock::file_drop(hwnd, pt.x, pt.y, files);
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
    unsafe {
        let Ok(mut medium) = data.GetData(&fmt) else { return vec![] };
        let out = files_of_hdrop(HDROP(medium.u.hGlobal.0));
        ReleaseStgMedium(&mut medium);
        out
    }
}

/// Text under the drag image ("Mở bằng Zalo"), shown by the drag source's image manager.
fn set_description(data: &IDataObject, hint: &Hint) {
    let (kind, msg, insert) = match hint {
        Hint::None => (DROPIMAGE_INVALID, String::new(), String::new()),
        Hint::OpenWith(app) => (DROPIMAGE_COPY, tr("Mở bằng %1").to_string(), app.clone()),
        Hint::OpenLocation => (DROPIMAGE_LINK, tr("Mở trong %1").to_string(), "File Explorer".to_string()),
        Hint::Pin => (DROPIMAGE_LINK, tr("Ghim vào %1").to_string(), "Dock".to_string()),
        Hint::Trash => (DROPIMAGE_MOVE, tr("Chuyển vào %1").to_string(), tr("Thùng rác").to_string()),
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
        crate::dock::file_drop(self.hwnd, pt.x, pt.y, files);
        Ok(())
    }
}

// ---------------------------------------------------------------- opening files with an app

fn quote_all(files: &[String]) -> String {
    files.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(" ")
}

/// The files as a shell item array (what the activation manager takes), `None` if empty or
/// a path cannot be parsed.
fn shell_items(files: &[String]) -> Option<IShellItemArray> {
    if files.is_empty() {
        return None;
    }
    unsafe {
        let mut pidls: Vec<*mut Common::ITEMIDLIST> = vec![];
        for f in files {
            let mut p = std::ptr::null_mut();
            if SHParseDisplayName(&HSTRING::from(f.as_str()), None, &mut p, 0, None).is_ok() && !p.is_null() {
                pidls.push(p);
            }
        }
        let items = if pidls.len() == files.len() {
            let refs: Vec<*const Common::ITEMIDLIST> = pidls.iter().map(|&p| p as *const _).collect();
            SHCreateShellItemArrayFromIDLists(&refs).ok()
        } else {
            None
        };
        for p in pidls {
            ILFree(Some(p as *const _));
        }
        items
    }
}

/// Packaged apps (shell:AppsFolder\<AUMID>): store apps take the files through the
/// activation manager; packaged desktop apps (Notepad, the new Outlook…) do not support that
/// contract, so they get them the way Explorer's "Open with" does (`open_with_handler`).
fn activate_for_files(aumid: &str, files: &[String]) -> bool {
    let Some(items) = shell_items(files) else { return false };
    let activated = unsafe {
        CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
            .and_then(|mgr| mgr.ActivateForFile(&HSTRING::from(aumid), &items, windows::core::w!("open")))
            .is_ok()
    };
    activated || open_with_handler(aumid, files, &items)
}

/// An "Open with" handler (its executable path, as `IAssocHandler::GetName` gives it) belongs
/// to the package of `aumid`: the path has the package's install folder,
/// `<name>_<version>_<arch>__<publisher id>`, for the family `<name>_<publisher id>`.
fn handler_is_package(handler_path: &str, aumid: &str) -> bool {
    let Some((family, _app)) = aumid.split_once('!') else { return false };
    let Some((name, publisher)) = family.rsplit_once('_') else { return false };
    let (prefix, suffix) = (format!("{name}_").to_lowercase(), format!("_{publisher}").to_lowercase());
    handler_path.split('\\').any(|seg| {
        let seg = seg.to_lowercase();
        seg.starts_with(&prefix) && seg.ends_with(&suffix)
    })
}

/// Open `files` with the packaged app `aumid` through its "Open with" handler for their type.
fn open_with_handler(aumid: &str, files: &[String], items: &IShellItemArray) -> bool {
    let Some(ext) = files.first().and_then(|f| std::path::Path::new(f).extension()).map(|e| format!(".{}", e.to_string_lossy())) else {
        return false;
    };
    unsafe {
        let Ok(handlers) = SHAssocEnumHandlers(&HSTRING::from(ext), ASSOC_FILTER_NONE) else { return false };
        loop {
            let mut h: [Option<IAssocHandler>; 1] = [None];
            let mut n = 0u32;
            if handlers.Next(&mut h, Some(&mut n)).is_err() || n == 0 {
                return false;
            }
            let Some(h) = h[0].take() else { return false };
            let name = h.GetName().ok().map(|p| util::take_pwstr(p)).unwrap_or_default();
            if handler_is_package(&name, aumid) {
                let Ok(data) = items.BindToHandler::<_, IDataObject>(None, &BHID_DataObject) else { return false };
                return h.Invoke(&data).is_ok();
            }
        }
    }
}

const ACTIVATE_FLAG: &str = "--activate-for-files";

/// Command line for `glasspier.exe` to open `files` with packaged app `aumid` and exit.
fn activate_args(aumid: &str, files: &[String]) -> String {
    format!("{ACTIVATE_FLAG} \"{aumid}\" {}", quote_all(files))
}

/// `(aumid, files)` when this process was started with `activate_args`.
pub fn parse_activate_args(args: &[String]) -> Option<(String, Vec<String>)> {
    let at = args.iter().position(|a| a == ACTIVATE_FLAG)?;
    let aumid = args.get(at + 1)?.clone();
    let files: Vec<String> = args[at + 2..].to_vec();
    (!files.is_empty()).then_some((aumid, files))
}

/// The helper side of `activate_args`: open the files with the packaged app.
pub fn run_activate(aumid: &str, files: &[String]) -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    activate_for_files(aumid, files)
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
pub fn open_with(launch: &Launch, files: &[String]) -> bool {
    match open_command(launch, files) {
        // Windows refuses to activate packaged apps for an elevated caller: hand it to a
        // normal-rights Glasspier started through Explorer (see `parse_activate_args`)
        Some(OpenCmd::Activate(aumid)) if crate::elevation::is_elevated() => {
            let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            util::launch(&exe, Some(&activate_args(&aumid, files)));
            true
        }
        Some(OpenCmd::Activate(aumid)) => activate_for_files(&aumid, files),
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
    fn activation_handoff_arguments_round_trip() {
        let aumid = "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App";
        let line = activate_args(aumid, &files());
        assert_eq!(line, format!(r#"--activate-for-files "{aumid}" "C:\a b\report.pdf" "D:\x.txt""#));
        // what std::env::args() hands the helper process for that command line
        let argv: Vec<String> =
            ["glasspier.exe", "--activate-for-files", aumid, r"C:\a b\report.pdf", r"D:\x.txt"].iter().map(|s| s.to_string()).collect();
        assert_eq!(parse_activate_args(&argv), Some((aumid.to_string(), files())));
        assert_eq!(parse_activate_args(&["glasspier.exe".into(), "--settings".into()]), None);
        assert_eq!(parse_activate_args(&["glasspier.exe".into(), "--activate-for-files".into(), "X!App".into()]), None, "no files");
    }

    #[test]
    fn open_with_handler_is_matched_to_the_packaged_app() {
        let notepad = r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2609.11.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe";
        assert!(handler_is_package(notepad, "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"));
        assert!(!handler_is_package(notepad, "Microsoft.WindowsNotepadPlus_8wekyb3d8bbwe!App"), "other package, same prefix");
        assert!(!handler_is_package(notepad, "Microsoft.WindowsNotepad_abcdefghijklm!App"), "other publisher");
        assert!(!handler_is_package(r"C:\Program Files\Adobe\Photoshop.exe", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"));
        assert!(!handler_is_package(notepad, "no-family"));
    }

    #[test]
    fn store_app_is_activated() {
        let cmd = open_command(&Launch::path(r"shell:AppsFolder\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"), &files());
        assert_eq!(cmd, Some(OpenCmd::Activate("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into())));
    }

    /// By hand (takes some seconds): looking for a handler gives back the memory of the names it reads.
    #[test]
    #[ignore]
    fn looking_for_a_handler_keeps_no_memory() {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
        let private = || unsafe {
            let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
            let size = std::mem::size_of_val(&m) as u32;
            GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, size).unwrap();
            m.PrivateUsage as i64
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let file = std::env::temp_dir().join(format!("glasspier-handlers-{}.txt", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        let files = [file.to_string_lossy().into_owned()];
        let items = shell_items(&files).unwrap();
        // (no handler is of this app: all are looked at, none is started)
        let look = |times: i64| (0..times).for_each(|_| assert!(!open_with_handler("No.Such.App_0000000000000!App", &files, &items)));
        look(50);
        let (before, times) = (private(), 200);
        look(times);
        let kept = (private() - before) / times;
        std::fs::remove_file(&file).unwrap();
        println!("{kept} bytes a look");
        assert!(kept < 300, "{kept} bytes a look");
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

    #[test]
    fn shell_item_array_holds_every_dropped_file() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::temp_dir();
        let paths: Vec<String> = ["glasspier_items_a.txt", "glasspier_items_b.txt"]
            .iter()
            .map(|n| {
                let p = dir.join(n);
                std::fs::write(&p, "x").unwrap();
                p.to_string_lossy().into_owned()
            })
            .collect();
        let items = shell_items(&paths).expect("array for existing files");
        assert_eq!(unsafe { items.GetCount() }.unwrap(), 2);
        assert!(shell_items(&[]).is_none());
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
