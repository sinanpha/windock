//! "End task" from the Dock: stop an app's processes without asking it first, as the Windows
//! taskbar does, but also when the app has no window left (closed to the tray, or running
//! in the background).
//!
//! Which processes are the app's:
//! - the processes behind its windows (for a UWP frame, the app inside it, not the frame host);
//! - every process running its executable, or, for a packaged app, any executable of its
//!   package. Executables under the Windows folder (cmd, PowerShell, Notepad…) are matched by
//!   their windows only: their windowless instances are other programs' helpers. So are ones
//!   the app only borrows (pythonw.exe running a script, a browser showing the app's window).
//!
//! An installed web app (Chrome / Edge PWA) runs inside the browser's own process: ending
//! that would close the whole browser, so its windows are closed instead.

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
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

/// Processes Glasspier never stops: the shell and the frame hosts that serve every app.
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
    let borrowed = |p: &str| borrowed_exe(p, app.aumid);
    if app.windows.iter().any(|&h| borrowed(&apps::window_meta(h).exe)) && shares_process(app.windows) {
        return Plan::Close(app.windows.to_vec()); // ending the process would take the others along
    }
    let own = std::process::id();
    let system = std::env::var("SystemRoot").map(|s| format!("{}\\", s.to_ascii_lowercase())).unwrap_or_default();
    let in_system = |p: &str| !system.is_empty() && p.starts_with(&system);
    let exe = app.exe.to_ascii_lowercase();
    let root = package_root(&exe, app.aumid);
    let session = session_of(own);
    let mut pids: Vec<u32> = vec![];
    let mut push = |pid: u32, path: &str| {
        let name = path.rsplit('\\').next().unwrap_or("").to_ascii_lowercase();
        // Only the user's own processes: never a service an app installs (session 0).
        if pid > 4
            && pid != own
            && !SHELL.contains(&name.as_str())
            && !pids.contains(&pid)
            && session.is_some()
            && session_of(pid) == session
        {
            pids.push(pid);
        }
    };
    // Executables whose every instance is the app's: its own, and the ones behind its windows
    // (an app that updated itself into a new folder runs from there, not from the pinned path).
    let mut exes: Vec<String> = vec![];
    if !exe.is_empty() && !in_system(&exe) && !borrowed(&exe) {
        exes.push(exe.clone());
    }
    // The processes behind its windows, as the taskbar's End task stops.
    for &h in app.windows {
        let pid = window_pid(h);
        let path = apps::exe_for_pid(pid).to_ascii_lowercase();
        push(pid, &path);
        let name = path.rsplit('\\').next().unwrap_or("");
        if !path.is_empty() && !in_system(&path) && !borrowed(&path) && !SHELL.contains(&name) && !exes.contains(&path) {
            exes.push(path);
        }
    }
    let belongs = |p: &str| exes.iter().any(|e| e == p) || root.as_deref().is_some_and(|r| p.starts_with(r));
    // Its other processes, also windowless ones. Executable names to look for first: opening a
    // process to read its path costs far more than comparing names.
    let mut names: Vec<String> = exes.iter().map(|e| e.rsplit('\\').next().unwrap_or("").to_string()).collect();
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
            let path = apps::exe_for_pid(pid).to_ascii_lowercase();
            if !path.is_empty() && !in_system(&path) && belongs(&path) {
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

/// Does the app only borrow this executable? Its other instances are then other apps: scripts
/// of the same pythonw.exe, or the user's browser when the app shows itself in a browser window.
fn borrowed_exe(exe: &str, aumid: Option<&str>) -> bool {
    apps::is_host_exe(exe)
        || crate::browsers::Kind::from_exe(exe).zip(aumid).is_some_and(|(kind, id)| {
            crate::browsers::profile_key_from_aumid(kind.base_aumid(), id).is_none()
        })
}

/// Do the processes behind these windows also show windows of other apps?
fn shares_process(windows: &[HWND]) -> bool {
    let pids: Vec<u32> = windows.iter().map(|&h| window_pid(h)).collect();
    apps::list_windows().iter().any(|h| !windows.contains(h) && pids.contains(&window_pid(*h)))
}

/// Install folder of a packaged app (lower case, with a trailing backslash): from its
/// executable when that lies in WindowsApps (no lookup), else asked of the shell. An update
/// installs into a new versioned folder, so a remembered path whose folder is gone is not used.
fn package_root(exe: &str, aumid: Option<&str>) -> Option<String> {
    if let Some(i) = exe.find(r"\windowsapps\") {
        let start = i + r"\windowsapps\".len();
        if let Some(end) = exe[start..].find('\\') {
            let root = &exe[..start + end + 1];
            if std::path::Path::new(root).is_dir() {
                return Some(root.to_string());
            }
        }
    }
    aumid
        .filter(|a| a.contains('!'))
        .and_then(crate::jumplist::package_path)
        .map(|p| format!("{}\\", p.trim_end_matches('\\').to_ascii_lowercase()))
}

fn session_of(pid: u32) -> Option<u32> {
    let mut s = 0u32;
    unsafe { ProcessIdToSessionId(pid, &mut s) }.ok().map(|_| s)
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

/// Every running process: id and executable file name. (Takes about 10 ms with a few hundred
/// processes, so the Dock runs it off its window thread.)
pub fn processes() -> Vec<(u32, String)> {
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
    use super::*;

    #[test]
    fn ending_an_app_in_a_browser_window_or_a_script_spares_the_others() {
        let chrome = r"c:\program files\google\chrome\application\chrome.exe";
        assert!(borrowed_exe(chrome, Some("Coverslip.App")));
        assert!(!borrowed_exe(chrome, Some("Chrome")));
        assert!(!borrowed_exe(chrome, Some("Chrome.UserData.Profile8")));
        assert!(!borrowed_exe(chrome, None));
        assert!(borrowed_exe(r"c:\python\pythonw.exe", None));
        assert!(!borrowed_exe(r"c:\slack\slack.exe", None));
    }

    #[test]
    fn installed_web_apps_are_recognised_by_their_id_or_shortcut() {
        assert!(is_web_app(Some("Chrome._crx_agimnkijcamfeangaknmldooml"), None));
        assert!(is_web_app(None, Some("--profile-directory=Default --app-id=nlalbmkafgmoifbeooblidblkmlhhpnc")));
        assert!(!is_web_app(Some("Chrome"), Some("--profile-directory=Default")));
        assert!(!is_web_app(Some("MSTeams_8wekyb3d8bbwe!MSTeams"), None));
        assert!(!is_web_app(None, None));
    }
}
