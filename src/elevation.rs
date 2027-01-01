//! Running Glasspier as administrator, and starting Glasspier with Windows.
//!
//! Apps that run as administrator (PowerToys, …) only re-register their tray icons with a
//! tray that is elevated too: Windows (UIPI) drops the `TaskbarCreated` broadcast a normal
//! process sends them. So Glasspier can optionally run elevated. In that mode it must:
//! * let normal apps reach its windows (`ChangeWindowMessageFilterEx`), and
//! * start apps through Explorer so they do not inherit the administrator token.

use std::sync::mpsc;
use std::sync::OnceLock;

use windows::core::{Interface, BSTR, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::wide;

pub fn is_elevated() -> bool {
    static E: OnceLock<bool> = OnceLock::new();
    *E.get_or_init(|| unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut el = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut el as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && el.TokenIsElevated != 0
    })
}

/// Let processes with a lower integrity level send these messages to `hwnd`.
pub fn allow_messages(hwnd: HWND, msgs: &[u32]) {
    if !is_elevated() {
        return;
    }
    for &m in msgs {
        unsafe {
            let _ = ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, None);
        }
    }
}

// ---------------------------------------------------------------- unelevated launch

fn variant_bstr(s: &str) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        (*v.Anonymous.Anonymous).vt = VT_BSTR;
        (*v.Anonymous.Anonymous).Anonymous.bstrVal = std::mem::ManuallyDrop::new(BSTR::from(s));
    }
    v
}

fn variant_i4(i: i32) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        (*v.Anonymous.Anonymous).vt = VT_I4;
        (*v.Anonymous.Anonymous).Anonymous.lVal = i;
    }
    v
}

/// Default `ShowCmd` when launching an app/shortcut: `SW_SHOWDEFAULT` lets shortcuts
/// (`Run: Maximized`) and apps' own saved window placement take effect instead of forcing normal.
pub fn launch_show_cmd() -> SHOW_WINDOW_CMD {
    SW_SHOWDEFAULT
}

/// Omitting `vShow` (`VT_EMPTY`) in `IShellDispatch2::ShellExecute` tells Explorer to honor
/// `.lnk` shortcut `WindowStyle` and the application's own saved window placement.
fn shell_execute_show_variant() -> VARIANT {
    VARIANT::default()
}

unsafe fn acquire_shell_dispatch() -> windows::core::Result<IShellDispatch2> {
    let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
    let loc = variant_i4(0); // CSIDL_DESKTOP
    let root = VARIANT::default();
    let mut hwnd = 0i32;
    let disp = windows.FindWindowSW(&loc, &root, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
    let sp: IServiceProvider = disp.cast()?;
    let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser)?;
    let view = browser.QueryActiveShellView()?;
    let bg: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
    let folder: IShellFolderViewDual = bg.cast()?;
    folder.Application()?.cast()
}

unsafe fn exec_with_shell(shell: &IShellDispatch2, verb: &str, path: &str, args: Option<&str>) -> windows::core::Result<()> {
    let _ = AllowSetForegroundWindow(ASFW_ANY);
    let mut vargs = variant_bstr(args.unwrap_or(""));
    let mut vdir = variant_bstr("");
    let mut vverb = variant_bstr(verb);
    let vshow = shell_execute_show_variant();
    let r = shell.ShellExecute(&BSTR::from(path), &vargs, &vdir, &vverb, &vshow);
    let _ = VariantClear(&mut vargs);
    let _ = VariantClear(&mut vdir);
    let _ = VariantClear(&mut vverb);
    r
}

/// ShellExecute performed by Explorer (Raymond Chen's "desktop automation" technique):
/// the new process gets Explorer's normal token instead of ours. Call on an STA thread.
#[cfg(test)]
pub fn shell_execute_as_user(verb: &str, path: &str, args: Option<&str>) -> bool {
    unsafe {
        acquire_shell_dispatch()
            .and_then(|shell| exec_with_shell(&shell, verb, path, args))
            .is_ok()
    }
}

enum LaunchJob {
    WarmUp,
    Exec {
        verb: String,
        path: String,
        args: Option<String>,
    },
}

fn launcher_tx() -> &'static mpsc::Sender<LaunchJob> {
    static TX: OnceLock<mpsc::Sender<LaunchJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<LaunchJob>();
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let mut cached: Option<IShellDispatch2> = None;
            while let Ok(job) = rx.recv() {
                match job {
                    LaunchJob::WarmUp => {
                        if cached.is_none() {
                            cached = acquire_shell_dispatch().ok();
                        }
                    }
                    LaunchJob::Exec { verb, path, args } => {
                        let mut ok = false;
                        if let Some(shell) = cached.as_ref() {
                            ok = exec_with_shell(shell, &verb, &path, args.as_deref()).is_ok();
                        }
                        if !ok {
                            // First launch or Explorer restarted: refresh cached IShellDispatch2 once.
                            cached = acquire_shell_dispatch().ok();
                            if let Some(shell) = cached.as_ref() {
                                ok = exec_with_shell(shell, &verb, &path, args.as_deref()).is_ok();
                            }
                        }
                        if !ok {
                            let p = wide(&path);
                            let a = args.as_deref().map(wide);
                            let v = wide(&verb);
                            let _ = AllowSetForegroundWindow(ASFW_ANY);
                            ShellExecuteW(
                                None,
                                PCWSTR(v.as_ptr()),
                                PCWSTR(p.as_ptr()),
                                a.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null()),
                                PCWSTR::null(),
                                launch_show_cmd(),
                            );
                        }
                    }
                }
            }
            drop(cached);
            CoUninitialize();
        });
        tx
    })
}

/// Pre-warm the persistent STA launcher thread and cache `IShellDispatch2` so the very first
/// click on a Dock icon dispatches immediately without 8 cold COM round-trips. Used elevated for
/// every launch, unelevated for `shell:AppsFolder` items (see `util::launch_verb`).
pub fn warm_up_launcher() {
    let _ = launcher_tx().send(LaunchJob::WarmUp);
}

/// Dispatch an unelevated `ShellExecute` on the warm persistent STA launcher thread.
pub fn shell_execute_as_user_async(verb: String, path: String, args: Option<String>) {
    let _ = launcher_tx().send(LaunchJob::Exec { verb, path, args });
}

/// CLI flags forwarded when Glasspier restarts or relaunches elevated.
pub fn build_relaunch_args(standby: bool, settings: bool, keep_taskbar: bool) -> Vec<String> {
    let mut args = vec!["--restart".to_string()];
    if standby {
        args.push("--standby".to_string());
    }
    if settings {
        args.push("--settings".to_string());
    }
    if keep_taskbar {
        args.push("--keep-taskbar".to_string());
    }
    args
}

/// Restart Glasspier as administrator (asks for UAC consent), preserving runtime flags.
pub fn relaunch_elevated_with(standby: bool, settings: bool, keep_taskbar: bool) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = wide(&exe.to_string_lossy());
    let args = wide(&build_relaunch_args(standby, settings, keep_taskbar).join(" "));
    let r = unsafe {
        ShellExecuteW(None, windows::core::w!("runas"), PCWSTR(exe.as_ptr()), PCWSTR(args.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL)
    };
    r.0 as isize > 32
}

/// Restart Glasspier as administrator (asks for UAC consent). Returns false if refused.
pub fn relaunch_elevated() -> bool {
    relaunch_elevated_with(!crate::host::is_active(), crate::settings::is_open(), crate::host::keep_taskbar())
}

// ---------------------------------------------------------------- start with Windows

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Autostart {
    Off,
    /// HKCU\…\Run entry: starts as a normal user.
    Normal,
    /// Scheduled task at logon with highest privileges: starts elevated without a UAC prompt.
    Admin,
}

const RUN_KEY: PCWSTR = windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const APPROVED_KEY: PCWSTR = windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const VALUE: PCWSTR = windows::core::w!("Glasspier");
const TASK: &str = "Glasspier";
/// The task of WinDock, as Glasspier was called until 0.1.7.
const OLD_TASK: &str = "WinDock";

fn exe_path() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

fn run_key_set() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE, RRF_RT_REG_SZ, None, None, None).is_ok() }
}

fn task_exists(name: &str) -> bool {
    std::process::Command::new("schtasks.exe")
        .args(["/Query", "/TN", name])
        .creation_flags_no_window()
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Fast, non-blocking initial autostart estimate (registry only; avoids spawning `schtasks.exe` on the UI thread).
pub fn autostart_fast() -> Autostart {
    if run_key_set() {
        Autostart::Normal
    } else {
        Autostart::Off
    }
}

pub fn autostart() -> Autostart {
    if task_exists(TASK) || task_exists(OLD_TASK) {
        Autostart::Admin
    } else if run_key_set() {
        Autostart::Normal
    } else {
        Autostart::Off
    }
}

fn set_run_key(on: bool) {
    unsafe {
        if on {
            let v = wide(&format!("\"{}\"", exe_path()));
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                VALUE,
                REG_SZ.0,
                Some(v.as_ptr() as *const _),
                (v.len() * 2) as u32,
            );
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE);
        }
    }
}

fn task_xml() -> String {
    let user = std::env::var("USERDOMAIN").map(|d| format!("{d}\\")).unwrap_or_default()
        + &std::env::var("USERNAME").unwrap_or_default();
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Glasspier (Dock + Menu Bar)</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command></Exec></Actions>
</Task>"#,
        user = esc(&user),
        exe = esc(&exe_path())
    )
}

/// Run schtasks with the given arguments, elevated (UAC prompt) when we are not already.
fn schtasks(args: &str) -> bool {
    if is_elevated() {
        return std::process::Command::new("schtasks.exe")
            .raw_args(args)
            .creation_flags_no_window()
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    }
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: windows::core::w!("runas"),
            lpFile: windows::core::w!("schtasks.exe"),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        let a = HSTRING::from(args);
        info.lpParameters = PCWSTR(a.as_ptr());
        if ShellExecuteExW(&mut info).is_err() || info.hProcess.is_invalid() {
            return false;
        }
        WaitForSingleObject(info.hProcess, 30_000);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        code == 0
    }
}

/// Put the task that starts us as administrator in place (UAC prompt when we are not already).
fn create_task() -> bool {
    let path = crate::config::dir().join("glasspier-task.xml");
    let _ = std::fs::create_dir_all(crate::config::dir());
    // schtasks wants UTF-16 for an XML that declares encoding="UTF-16"
    let mut bytes = vec![0xFF, 0xFE];
    for u in task_xml().encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    if std::fs::write(&path, bytes).is_err() {
        return false;
    }
    let ok = schtasks(&format!("/Create /TN {TASK} /XML \"{}\" /F", path.display()));
    let _ = std::fs::remove_file(&path);
    ok
}

fn delete_task(name: &str) -> bool {
    schtasks(&format!("/Delete /TN {name} /F"))
}

/// The task of WinDock becomes ours. Slow (it runs `schtasks`). True if ours is there.
pub fn take_over_task() -> bool {
    crate::moved::task(task_exists(OLD_TASK), task_exists(TASK), is_elevated(), create_task, || delete_task(OLD_TASK))
}

/// Start with Windows as WinDock did.
pub fn take_over_from_windock() {
    crate::moved::run_value(RUN_KEY, APPROVED_KEY, &exe_path());
    if is_elevated() {
        std::thread::spawn(take_over_task);
    }
}

/// Change how Glasspier starts with Windows. Returns false if the change failed or was refused.
pub fn set_autostart(mode: Autostart) -> bool {
    let current = autostart();
    if current == mode && (mode != Autostart::Admin || task_exists(TASK)) {
        return true;
    }
    match mode {
        Autostart::Off | Autostart::Normal => {
            if ![TASK, OLD_TASK].into_iter().filter(|t| task_exists(t)).all(delete_task) {
                return false;
            }
            set_run_key(mode == Autostart::Normal);
            true
        }
        Autostart::Admin => {
            let ok = create_task();
            if ok {
                set_run_key(false);
                take_over_task();
            }
            ok
        }
    }
}

// ---------------------------------------------------------------- helpers

trait CommandExt {
    fn creation_flags_no_window(&mut self) -> &mut Self;
    fn raw_args(&mut self, s: &str) -> &mut Self;
}

impl CommandExt for std::process::Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt as _;
        self.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
    }
    fn raw_args(&mut self, s: &str) -> &mut Self {
        use std::os::windows::process::CommandExt as _;
        self.raw_arg(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_args_forward_standby_settings_and_keep_taskbar() {
        assert_eq!(build_relaunch_args(false, false, false), vec!["--restart"]);
        assert_eq!(
            build_relaunch_args(true, true, true),
            vec!["--restart", "--standby", "--settings", "--keep-taskbar"]
        );
    }

    #[test]
    fn app_launch_preserves_shortcut_and_app_default_window_state() {
        assert_eq!(launch_show_cmd(), SW_SHOWDEFAULT);
        let v = shell_execute_show_variant();
        let vt = unsafe { (*v.Anonymous.Anonymous).vt };
        assert_eq!(vt, VT_EMPTY);
    }

    /// Manual check (opens Notepad through Explorer): cargo test -- --ignored launches_through_explorer
    #[test]
    #[ignore]
    fn launches_through_explorer() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        assert!(super::shell_execute_as_user("open", "notepad.exe", None));
    }
}
