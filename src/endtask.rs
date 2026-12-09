//! "End task" from the Dock: stop an app's processes without asking it first, as the Windows
//! taskbar does, but also when the app has no window left (closed to the tray, or running
//! in the background).
//!
//! Which processes are the app's:
//! - the processes behind its windows (for a UWP frame, the app inside it, not the frame host);
//! - every process running its executable, or, for a packaged app, any executable of its
//!   package. Executables under the Windows folder (cmd, PowerShell, Notepad…) are matched by
//!   their windows only: their windowless instances are other programs' helpers.
//!
//! An installed web app (Chrome / Edge PWA) runs inside the browser's own process: ending
//! that would close the whole browser, so its windows are closed instead.

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE};

use crate::apps;

/// The Dock entry "End task" acts on.
pub struct App<'a> {
    pub windows: &'a [HWND],
    /// Its executable, when known.
    pub exe: &'a str,
    pub aumid: Option<&'a str>,
    /// Arguments of the shortcut that starts it.
    pub args: Option<&'a str>,
}

pub enum Plan {
    /// Nothing of the app is running.
    Nothing,
    Terminate(Vec<u32>),
    /// A web app: close its windows.
    Close(Vec<HWND>),
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        match self {
            Plan::Nothing => true,
            Plan::Terminate(p) => p.is_empty(),
            Plan::Close(w) => w.is_empty(),
        }
    }
}

/// Processes WinDock never stops: the shell and the frame hosts that serve every app.
const SHELL: [&str; 6] = [
    "explorer.exe",
    "applicationframehost.exe",
    "shellhost.exe",
    "shellexperiencehost.exe",
    "chrome_proxy.exe",
    "msedge_proxy.exe",
];

/// What "End task" would do now. `running` is the process list when the caller already has
/// one (it is listed when needed otherwise).
pub fn plan(app: &App, running: Option<&[(u32, String)]>) -> Plan {
    if is_web_app(app.aumid, app.args) {
        return if app.windows.is_empty() { Plan::Nothing } else { Plan::Close(app.windows.to_vec()) };
    }
    let own = std::process::id();
    let exe = app.exe.to_ascii_lowercase();
    let root = app
        .aumid
        .filter(|a| a.contains('!'))
        .and_then(crate::jumplist::package_path)
        .map(|p| format!("{}\\", p.trim_end_matches('\\').to_ascii_lowercase()));
    let belongs = |path: &str| -> bool {
        let p = path.to_ascii_lowercase();
        (!exe.is_empty() && p == exe) || root.as_deref().is_some_and(|r| p.starts_with(r))
    };
    let mut pids: Vec<u32> = vec![];
    let mut push = |pid: u32, path: &str| {
        let name = path.rsplit('\\').next().unwrap_or("").to_ascii_lowercase();
        if pid > 4 && pid != own && !SHELL.contains(&name.as_str()) && !pids.contains(&pid) {
            pids.push(pid);
        }
    };
    // The processes behind its windows. One that runs another program (a launcher, a host)
    // counts only when the entry knows nothing better to go by.
    for &h in app.windows {
        let pid = window_pid(h);
        let path = apps::exe_for_pid(pid);
        if (exe.is_empty() && root.is_none()) || belongs(&path) {
            push(pid, &path);
        }
    }
    // Its other processes, also windowless ones.
    let system = std::env::var("SystemRoot").map(|s| format!("{}\\", s.to_ascii_lowercase())).unwrap_or_default();
    let in_system = |p: &str| !system.is_empty() && p.starts_with(&system);
    // Executable names to look for: opening a process to read its path costs far more than
    // comparing names, so only processes with one of these names are opened.
    let mut names: Vec<String> = vec![];
    if !exe.is_empty() && !in_system(&exe) {
        names.push(exe.rsplit('\\').next().unwrap_or("").to_string());
    }
    if let Some(r) = &root {
        names.extend(package_exes(r));
    }
    if !names.is_empty() {
        let listed;
        let running = match running {
            Some(r) => r,
            None => {
                listed = processes();
                &listed
            }
        };
        for (pid, name) in running.iter().map(|(p, n)| (*p, n)) {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                continue;
            }
            let path = apps::exe_for_pid(pid);
            if !path.is_empty() && !in_system(&path.to_ascii_lowercase()) && belongs(&path) {
                push(pid, &path);
            }
        }
    }
    if pids.is_empty() {
        Plan::Nothing
    } else {
        Plan::Terminate(pids)
    }
}

pub fn run(plan: Plan) {
    match plan {
        Plan::Nothing => {}
        Plan::Terminate(pids) => {
            for pid in pids {
                unsafe {
                    if let Ok(p) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                        let _ = TerminateProcess(p, 1);
                        let _ = CloseHandle(p);
                    }
                }
            }
        }
        Plan::Close(windows) => {
            for h in windows {
                unsafe {
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

/// An installed web app: Chrome / Edge give it an AppUserModelID with its "_crx_" extension
/// id, and its shortcut starts the browser with --app-id.
fn is_web_app(aumid: Option<&str>, args: Option<&str>) -> bool {
    aumid.is_some_and(|a| a.contains("_crx_")) || args.is_some_and(|a| a.contains("--app-id="))
}

/// The process of a window; for a UWP frame, the app inside it.
fn window_pid(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        let core = if apps::window_meta(h).class == "ApplicationFrameWindow" {
            FindWindowExW(Some(h), None, w!("Windows.UI.Core.CoreWindow"), None).ok()
        } else {
            None
        };
        GetWindowThreadProcessId(core.unwrap_or(h), Some(&mut pid));
    }
    pid
}

thread_local! {
    static PACKAGE_EXES: std::cell::RefCell<std::collections::HashMap<String, Vec<String>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// File names of the executables a package installs (a few folders deep), looked up once per
/// package folder: an update installs into a new folder.
fn package_exes(root: &str) -> Vec<String> {
    if let Some(v) = PACKAGE_EXES.with(|c| c.borrow().get(root).cloned()) {
        return v;
    }
    fn walk(dir: &std::path::Path, depth: u32, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if t.is_dir() && depth > 0 {
                walk(&e.path(), depth - 1, out);
            } else if t.is_file() && name.ends_with(".exe") && !out.contains(&name) {
                out.push(name);
            }
        }
    }
    let mut v = vec![];
    walk(std::path::Path::new(root), 3, &mut v);
    PACKAGE_EXES.with(|c| c.borrow_mut().insert(root.to_string(), v.clone()));
    v
}

/// SYSTEM_PROCESS_INFORMATION, up to the process id.
#[repr(C)]
struct ProcessInfo {
    next: u32,
    threads: u32,
    _times: [i64; 6],
    name_len: u16,
    name_max: u16,
    name: *const u16,
    _base_priority: i32,
    pid: usize,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut core::ffi::c_void, len: u32, ret: *mut u32) -> i32;
}

/// Every running process: id and executable file name. One system call (the Toolhelp
/// snapshot takes several times as long with a few hundred processes).
pub fn processes() -> Vec<(u32, String)> {
    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    let mut buf: Vec<u64> = vec![0; 64 * 1024];
    loop {
        let mut needed = 0u32;
        let bytes = (buf.len() * 8) as u32;
        let status = unsafe { NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, buf.as_mut_ptr().cast(), bytes, &mut needed) };
        if status == STATUS_INFO_LENGTH_MISMATCH && buf.len() < 8 * 1024 * 1024 {
            buf = vec![0; (needed as usize).max(bytes as usize * 2) / 8 + 4096];
            continue;
        }
        if status < 0 {
            return toolhelp_processes();
        }
        break;
    }
    let mut out = vec![];
    let base = buf.as_ptr() as *const u8;
    let mut off = 0usize;
    unsafe {
        loop {
            let p = &*(base.add(off) as *const ProcessInfo);
            if !p.name.is_null() && p.name_len > 0 {
                let name = std::slice::from_raw_parts(p.name, p.name_len as usize / 2);
                out.push((p.pid as u32, String::from_utf16_lossy(name)));
            }
            if p.next == 0 {
                break;
            }
            off += p.next as usize;
        }
    }
    out
}

fn toolhelp_processes() -> Vec<(u32, String)> {
    let mut out = vec![];
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::is_web_app;

    #[test]
    fn installed_web_apps_are_recognised_by_their_id_or_shortcut() {
        assert!(is_web_app(Some("Chrome._crx_agimnkijcamfeangaknmldooml"), None));
        assert!(is_web_app(None, Some("--profile-directory=Default --app-id=nlalbmkafgmoifbeooblidblkmlhhpnc")));
        assert!(!is_web_app(Some("Chrome"), Some("--profile-directory=Default")));
        assert!(!is_web_app(Some("MSTeams_8wekyb3d8bbwe!MSTeams"), None));
        assert!(!is_web_app(None, None));
    }
}
