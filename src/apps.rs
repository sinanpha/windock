//! Discovering top-level app windows, pinned shortcuts and their identities (AUMID / exe).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;
use windows::core::{Interface, BOOL, GUID, HSTRING, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::browsers;
use crate::icons;
use crate::util::{class_name, from_wide, take_pwstr, window_text};

const PKEY_AUMID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

pub const EXPLORER_AUMID: &str = "Microsoft.Windows.Explorer";

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct WinMeta {
    pub pid: u32,
    pub exe: String,
    pub aumid: Option<String>,
    pub class: String,
    /// What the window says about its app (see [`Relaunch`]).
    pub relaunch: Option<Relaunch>,
    /// Set for programs that run others' apps (see [`is_host_exe`]).
    pub hosted: Option<Hosted>,
}

/// The name, icon and command a window gives for its AppUserModelID, for the taskbar to use
/// when no Start menu shortcut has that ID.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Relaunch {
    pub command: String,
    pub name: String,
    /// "file,index".
    pub icon: Option<String>,
}

/// The app run by a program like pythonw.exe, whose own name and icon say nothing about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hosted {
    /// Command line of the process: tells the apps run by the same program apart.
    pub command: String,
    /// Title of the window when it was first seen.
    pub title: String,
}

/// Icon rendered at the resting size and at the fully magnified size.
/// Shares one `Rc<Pixmap>` when resting and magnified sizes match (`magnification == 1.0`).
pub struct IconSet {
    pub small: Rc<Pixmap>,
    pub large: Rc<Pixmap>,
}

impl IconSet {
    pub fn single(p: Pixmap) -> Rc<Self> {
        let p = Rc::new(p);
        Rc::new(Self { small: Rc::clone(&p), large: p })
    }

    pub fn pair(small: Option<Pixmap>, large: Option<Pixmap>) -> Option<Rc<Self>> {
        match (small, large) {
            (Some(s), Some(l)) => Some(Rc::new(Self { small: Rc::new(s), large: Rc::new(l) })),
            (Some(s), None) => Some(Self::single(s)),
            (None, Some(l)) => Some(Self::single(l)),
            (None, None) => None,
        }
    }

    pub fn best_for(&self, px: f32) -> &Pixmap {
        if px <= self.small.width() as f32 + 0.5 {
            &self.small
        } else {
            &self.large
        }
    }
}

/// Process-wide HWND metadata cache shared between the UI thread and background helpers
/// (e.g. `watch_and_focus_launched`), avoiding redundant `SHGetPropertyStoreForWindow` + `OpenProcess` calls.
static META: OnceLock<Mutex<HashMap<isize, CachedMeta>>> = OnceLock::new();

struct CachedMeta {
    meta: WinMeta,
    /// The window's icon handle when last asked for, and when that was (hosted apps only).
    icon: Option<(isize, Instant)>,
    /// When the window was first seen, and when its AppUserModelID was last read.
    first: Instant,
    read: Instant,
}

fn meta_cache() -> &'static Mutex<HashMap<isize, CachedMeta>> {
    META.get_or_init(|| Mutex::new(HashMap::new()))
}

thread_local! {
    static NAMES: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
    static SHELL_NAMES: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
    static ICONS: RefCell<HashMap<String, Rc<IconSet>>> = RefCell::new(HashMap::new());
    /// Icons being extracted on the icon thread, with when they were asked for.
    static ICONS_PENDING: RefCell<HashMap<String, std::time::Instant>> = RefCell::new(HashMap::new());
    /// Sources the shell had no icon for: not asked again until the cache is cleared.
    static ICONS_FAILED: RefCell<std::collections::HashSet<String>> = RefCell::new(std::collections::HashSet::new());
}

fn cached_shell_display_name(path: &str) -> Option<String> {
    if let Some(hit) = SHELL_NAMES.with(|c| c.borrow().get(path).cloned()) {
        return hit;
    }
    let val = icons::shell_display_name(path);
    SHELL_NAMES.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= 128 {
            map.clear();
        }
        map.insert(path.to_string(), val.clone());
    });
    val
}

/// Drop cached dock icon pixmaps (called when dock icon size / magnification / DPI changes).
pub fn clear_icon_cache() {
    ICONS.with(|c| {
        let mut map = c.borrow_mut();
        map.clear();
        map.shrink_to_fit();
    });
    ICONS_PENDING.with(|p| p.borrow_mut().clear());
    ICONS_FAILED.with(|f| f.borrow_mut().clear());
}

// ---------------------------------------------------------------- windows

pub(crate) fn is_allowed_own_class(class: &str) -> bool {
    class == "WinDock.Settings"
}

fn is_app_window(h: HWND, own_pid: u32) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            return false;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let app_window = ex & WS_EX_APPWINDOW.0 != 0;
        if let Ok(owner) = GetWindow(h, GW_OWNER) {
            if !owner.is_invalid() && !app_window {
                return false;
            }
        }
        if ex & WS_EX_TOOLWINDOW.0 != 0 && !app_window {
            return false;
        }
        if ex & WS_EX_NOACTIVATE.0 != 0 && !app_window {
            return false;
        }
        // Check cheap local window text length before making a cross-process DWM RPC.
        if GetWindowTextLengthW(h) == 0 {
            return false;
        }
        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
        if cloaked != 0 {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let cls = class_name(h);
        if pid == own_pid && !is_allowed_own_class(&cls) {
            return false;
        }
        !matches!(
            cls.as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW" | "Windows.UI.Core.CoreWindow"
                | "XamlExplorerHostIslandWindow" | "TopLevelWindowForOverflowXamlIsland"
        )
    }
}

/// All app windows, front-most first.
pub fn list_windows() -> Vec<HWND> {
    struct Ctx {
        own: u32,
        v: Vec<HWND>,
    }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let ctx = &mut *(lp.0 as *mut Ctx);
        if is_app_window(h, ctx.own) {
            ctx.v.push(h);
        }
        BOOL(1)
    }
    let mut ctx = Ctx { own: std::process::id(), v: vec![] };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    // forget metadata of windows that are gone
    if let Ok(mut m) = meta_cache().lock() {
        m.retain(|k, _| unsafe { IsWindow(Some(HWND(*k as *mut _))).as_bool() });
    }
    ctx.v
}

pub fn exe_for_pid(pid: u32) -> String {
    let mut s = String::new();
    unsafe {
        if let Ok(hp) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            if QueryFullProcessImageNameW(hp, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
                s = String::from_utf16_lossy(&buf[..len as usize]);
            }
            let _ = CloseHandle(hp);
        }
    }
    s
}

pub(crate) unsafe fn read_string_prop(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    let mut pv = store.GetValue(key).ok()?;
    let r = PropVariantToStringAlloc(&pv).ok().map(|p| take_pwstr(p));
    let _ = PropVariantClear(&mut pv);
    r.filter(|s| !s.is_empty())
}

/// The AppUserModelID a window carries, and what it says about that app.
fn window_identity(h: HWND) -> (Option<String>, Option<Relaunch>) {
    unsafe {
        let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(h) else { return (None, None) };
        let get = |pid| read_string_prop(&store, &PROPERTYKEY { pid, ..PKEY_AUMID });
        let Some(aumid) = get(PKEY_AUMID.pid) else { return (None, None) };
        // RelaunchCommand, RelaunchIconResource, RelaunchDisplayNameResource: the first and the
        // last only count together
        let relaunch = get(2).zip(get(4)).map(|(command, name)| Relaunch {
            command: expand_env(&command),
            name: crate::jumplist::indirect(name),
            icon: get(3).map(|i| expand_env(&i)),
        });
        (Some(aumid), relaunch)
    }
}

/// "%SystemRoot%\\…" with the variables filled in.
fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let mut buf = [0u16; 2048];
    let n = unsafe { windows::Win32::System::Environment::ExpandEnvironmentStringsW(&HSTRING::from(s), Some(&mut buf)) };
    if n == 0 || n as usize > buf.len() {
        return s.to_string();
    }
    from_wide(&buf)
}

/// AppUserModelID of a packaged (MSIX / Store) app's process, e.g. "Claude_pzs8sxrjxfjjc!Claude".
/// Pinning that instead of the exe keeps working after the app updates (the exe path
/// contains the version number).
fn package_aumid(pid: u32) -> Option<String> {
    use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let r = GetApplicationUserModelId(hp, &mut len, Some(PWSTR(buf.as_mut_ptr())));
        let _ = CloseHandle(hp);
        (r == ERROR_SUCCESS).then(|| from_wide(&buf)).filter(|s| !s.is_empty())
    }
}

pub fn window_meta(h: HWND) -> WinMeta {
    let key = h.0 as isize;
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
    }
    if let Ok(mut c) = meta_cache().lock() {
        if let Some(CachedMeta { meta: m, .. }) = c.get(&key) {
            if m.pid != pid {
                c.remove(&key); // Windows gave the handle of a closed window to another app's
            } else if m.aumid.is_some() || m.class != "ApplicationFrameWindow" {
                // (UWP frames sometimes publish their AUMID late: retry until we have one)
                return m.clone();
            }
        }
    }
    let class = class_name(h);
    let exe = exe_for_pid(pid);
    let (aumid, relaunch) = window_identity(h);
    let mut aumid = aumid.or_else(|| package_aumid(pid));
    // File Explorer windows publish no AppUserModelID, but its pinned shortcut has this one.
    if aumid.is_none()
        && class == "CabinetWClass"
        && exe_basename(&exe).is_some_and(|f| f.eq_ignore_ascii_case("explorer.exe"))
    {
        aumid = Some(EXPLORER_AUMID.into());
    }
    let hosted = is_host_exe(&exe).then(|| Hosted { command: command_line(pid), title: window_text(h) });
    let m = WinMeta { pid, exe, aumid, class, relaunch, hosted };
    if let Ok(mut c) = meta_cache().lock() {
        let now = Instant::now();
        let (first, icon) = c.get(&key).map_or((now, None), |e| (e.first, e.icon));
        c.insert(key, CachedMeta { meta: m.clone(), icon, first, read: now });
    }
    m
}

/// How long a new window is watched for a changed AppUserModelID. Apps that borrow a browser's
/// window (`chrome --app=…`) put their own on it only after it is shown.
const AUMID_WATCH: Duration = Duration::from_secs(10);

/// The same for an app known only by its window's title and icon: scripts and Java programs may
/// show a window long before they are ready and set those.
const HOSTED_WATCH: Duration = Duration::from_secs(60);

/// How often the icon of such a window is asked for: the app has to answer.
const ICON_EVERY: Duration = Duration::from_secs(1);

impl CachedMeta {
    /// Does the app go by its window's title and icon?
    fn by_window(&self) -> bool {
        self.meta.aumid.is_none() && self.meta.hosted.is_some()
    }
    fn recheck_in(&self, now: Instant) -> Option<Duration> {
        let watch = if self.by_window() { HOSTED_WATCH } else { AUMID_WATCH };
        aumid_recheck_in(self.first, self.read, now, watch)
    }
}

/// How long until a window's AppUserModelID should be read again; `None` once it is final.
/// Final means read at least once after `watch`, so a check that comes late still counts.
fn aumid_recheck_in(first: Instant, read: Instant, now: Instant, watch: Duration) -> Option<Duration> {
    let age = read.saturating_duration_since(first);
    if age >= watch {
        return None;
    }
    let every = Duration::from_millis(if age < Duration::from_secs(3) { 250 } else { 1000 });
    Some(every.saturating_sub(now.saturating_duration_since(read)))
}

/// Read the AppUserModelID of new windows again where it is due, and the title and icon of those
/// whose app goes by them. True when one changed. The process is not read: that stays the same.
pub fn recheck_new_windows(now: Instant) -> bool {
    // (window, its title is needed, its icon is needed)
    let due: Vec<(isize, bool, bool)> = match meta_cache().lock() {
        Ok(c) => c
            .iter()
            .filter(|(_, e)| e.recheck_in(now) == Some(Duration::ZERO))
            .map(|(k, e)| {
                let since = e.icon.map_or(e.first, |i| i.1);
                (*k, e.by_window(), e.by_window() && now.saturating_duration_since(since) >= ICON_EVERY)
            })
            .collect(),
        Err(_) => return false,
    };
    let mut changed = false;
    for (key, by_title, by_icon) in due {
        // (not under the lock: other threads use the cache)
        let h = HWND(key as *mut _);
        let (fresh, relaunch) = window_identity(h);
        let title = if by_title { window_text(h) } else { String::new() };
        let icon = if by_icon { icons::window_icon_handle(h) } else { None };
        let Ok(mut c) = meta_cache().lock() else { return changed };
        let Some(e) = c.get_mut(&key) else { continue };
        e.read = now;
        // no ID on the window itself: keep the one of its package, or File Explorer's
        if fresh.is_some() && (&fresh, &relaunch) != (&e.meta.aumid, &e.meta.relaunch) {
            (e.meta.aumid, e.meta.relaunch) = (fresh, relaunch);
            NAMES.with(|n| n.borrow_mut().remove(&app_key(&e.meta)));
            changed = true;
        }
        if !e.by_window() {
            continue;
        }
        let app = app_key(&e.meta);
        let old = e.meta.hosted.as_ref().map(|r| r.title.clone()).unwrap_or_default();
        if !title.is_empty() && title != old {
            // only the window the app got its name from renames it
            let named_it = old.is_empty() || NAMES.with(|n| n.borrow().get(&app) == Some(&old));
            if let Some(r) = &mut e.meta.hosted {
                r.title = title.clone();
            }
            if named_it {
                NAMES.with(|n| n.borrow_mut().insert(app.clone(), title));
                bump_identity_rev(&app);
                changed = true;
            }
        }
        if let Some(i) = icon {
            // (the first time too: it may have changed since the Dock took it)
            if e.icon.map(|x| x.0) != Some(i) {
                bump_identity_rev(&app);
                changed = true;
            }
            e.icon = Some((i, now));
        }
    }
    changed
}

/// How long until a new window's AppUserModelID is due to be read again; `None` when all are final.
pub fn next_recheck(now: Instant) -> Option<Duration> {
    let c = meta_cache().lock().ok()?;
    c.values().filter_map(|e| e.recheck_in(now)).min()
}

/// Programs that run apps of others (scripts, jars, consoles).
pub fn is_host_exe(exe: &str) -> bool {
    const HOSTS: [&str; 13] = [
        "python", "pythonw", "py", "pyw", "java", "javaw", "mmc", "mshta", "wscript", "autohotkey", "autohotkeyu", "electron",
        "dotnet",
    ];
    // "python3.14.exe", "AutoHotkey64.exe": without the version
    let name = exe_stem(exe).to_lowercase();
    HOSTS.contains(&name.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '_')))
}

/// Command line of a process; empty when it can't be read.
fn command_line(pid: u32) -> String {
    #[link(name = "ntdll", kind = "raw-dylib")]
    extern "system" {
        fn NtQueryInformationProcess(process: HANDLE, class: i32, info: *mut u64, len: u32, needed: *mut u32) -> i32;
    }
    const PROCESS_COMMAND_LINE_INFORMATION: i32 = 60;
    unsafe {
        let Ok(hp) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        // a UNICODE_STRING (length and capacity in bytes, padding, pointer) followed by its text;
        // u64s keep it aligned, and 64 KB is as long as a command line gets
        let mut buf = vec![0u64; (16 + 65536) / 8];
        let mut needed = 0u32;
        let r = NtQueryInformationProcess(
            hp,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr(),
            (buf.len() * 8) as u32,
            &mut needed,
        );
        let _ = CloseHandle(hp);
        if r < 0 {
            return String::new();
        }
        let chars = ((buf[0] & 0xFFFF) / 2) as usize;
        let text = buf.as_ptr().cast::<u16>().add(8); // right after the 16-byte header
        String::from_utf16_lossy(std::slice::from_raw_parts(text, chars.min(32768)))
    }
}

/// A command line's program and arguments. Like Windows, an unquoted path may contain spaces:
/// the shortest beginning that `is_file` is the program.
fn split_command(cmd: &str, is_file: impl Fn(&str) -> bool) -> Option<Launch> {
    let cmd = cmd.trim();
    let (path, args) = if let Some(rest) = cmd.strip_prefix('"') {
        rest.split_once('"')?
    } else if is_file(cmd) {
        (cmd, "")
    } else {
        let mut spaces = cmd.match_indices(' ').map(|(i, _)| i);
        let first = spaces.clone().next().unwrap_or(cmd.len());
        cmd.split_at(spaces.find(|&i| is_file(&cmd[..i])).unwrap_or(first))
    };
    let args = args.trim();
    (!path.is_empty()).then(|| Launch { path: path.into(), args: (!args.is_empty()).then(|| args.into()) })
}

/// What the window says about its app, where that decides its name and icon: not for a browser's
/// own windows, nor when the Start menu knows the AppUserModelID.
pub fn relaunch_of(meta: &WinMeta) -> Option<&Relaunch> {
    let r = meta.relaunch.as_ref()?;
    let known = browser_profile(meta).is_some()
        || meta.aumid.as_ref().is_some_and(|a| cached_shell_display_name(&format!("shell:AppsFolder\\{a}")).is_some());
    (!known).then_some(r)
}

pub fn title(h: HWND) -> String {
    window_text(h)
}

// ---------------------------------------------------------------- names

pub fn file_description(path: &str) -> Option<String> {
    unsafe {
        let hp = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&hp, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&hp, None, size, data.as_mut_ptr() as *mut _).ok()?;
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let mut subs = vec![];
        if VerQueryValueW(data.as_ptr() as *const _, windows::core::w!("\\VarFileInfo\\Translation"), &mut p, &mut len)
            .as_bool()
            && len >= 4
        {
            let lang = *(p as *const u16);
            let cp = *(p as *const u16).add(1);
            subs.push(format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", lang, cp));
        }
        subs.push("\\StringFileInfo\\040904b0\\FileDescription".into());
        subs.push("\\StringFileInfo\\040904e4\\FileDescription".into());
        for s in subs {
            if VerQueryValueW(data.as_ptr() as *const _, &HSTRING::from(s), &mut p, &mut len).as_bool() && len > 1 {
                let sl = std::slice::from_raw_parts(p as *const u16, len as usize);
                let v = from_wide(sl).trim().to_string();
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
        None
    }
}

fn exe_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// The browser profile a window belongs to, when the browser has more than one profile
/// (with a single profile Chrome behaves like any other app).
pub fn browser_profile(meta: &WinMeta) -> Option<(browsers::Kind, browsers::Profile)> {
    browser_profile_of(&meta.exe, meta.aumid.as_deref())
}

pub fn browser_profile_of(exe: &str, aumid: Option<&str>) -> Option<(browsers::Kind, browsers::Profile)> {
    let kind = browsers::Kind::from_exe(exe)?;
    let aumid = aumid?;
    let dir_key = browsers::profile_key_from_aumid(kind.base_aumid(), aumid)?;
    let profiles = kind.profiles();
    if profiles.len() < 2 {
        return None;
    }
    let profile = profiles.into_iter().find(|p| p.dir.replace(' ', "").eq_ignore_ascii_case(&dir_key))?;
    Some((kind, profile))
}

/// Human name for an app identified by a window.
pub fn app_name(meta: &WinMeta) -> String {
    let key = app_key(meta);
    if let Some(n) = NAMES.with(|c| c.borrow().get(&key).cloned()) {
        return n;
    }
    let mut name = None;
    if meta.pid == std::process::id() {
        name = Some("Glasspier".to_string());
    }
    if let (None, Some((kind, p))) = (&name, browser_profile(meta)) {
        name = Some(kind.display_name(&p));
    }
    if let (None, Some(a)) = (&name, &meta.aumid) {
        name = cached_shell_display_name(&format!("shell:AppsFolder\\{a}"));
        // a raw AUMID echoed back is not a useful name
        if name.as_deref() == Some(a.as_str()) {
            name = None;
        }
    }
    if name.is_none() {
        name = relaunch_of(meta).map(|r| r.name.clone());
    }
    if let (None, Some(h)) = (&name, &meta.hosted) {
        name = (!h.title.is_empty()).then(|| h.title.clone());
    }
    if name.is_none() && !meta.exe.is_empty() {
        name = file_description(&meta.exe);
    }
    let name = name.unwrap_or_else(|| exe_stem(&meta.exe));
    NAMES.with(|c| c.borrow_mut().insert(key, name.clone()));
    name
}

/// Grouping key for an app: its AUMID when it has one, otherwise the exe path. Apps run by the
/// same program are told apart by their command lines (hashed: keys are written to disk, and a
/// command line may hold a password).
pub fn app_key(meta: &WinMeta) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    match (&meta.aumid, &meta.hosted) {
        (Some(a), _) => a.to_lowercase(),
        (None, Some(h)) if !h.command.is_empty() => {
            let mut hash = DefaultHasher::new();
            h.command.to_lowercase().hash(&mut hash);
            format!("{}{COMMAND_KEY}{:016x}", meta.exe.to_lowercase(), hash.finish())
        }
        _ => meta.exe.to_lowercase(),
    }
}

/// Is this the key of an app told apart by its command line only (see [`app_key`])?
pub fn is_command_key(key: &str) -> bool {
    key.contains(COMMAND_KEY)
}

/// Between the program and the hash of its command line in a key: no path can have it.
const COMMAND_KEY: char = '|';

thread_local! {
    static IDENTITY_REV: RefCell<HashMap<String, u32>> = RefCell::new(HashMap::new());
}

fn bump_identity_rev(key: &str) {
    IDENTITY_REV.with(|r| *r.borrow_mut().entry(key.to_string()).or_default() += 1);
}

/// Goes up when the name or the icon of the app with this key changed, though its key did not.
pub fn identity_rev(key: &str) -> u32 {
    IDENTITY_REV.with(|r| r.borrow().get(key).copied().unwrap_or(0))
}

/// How to start an app: a path for ShellExecute plus optional arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub path: String,
    pub args: Option<String>,
}

impl Launch {
    pub fn path(p: &str) -> Self {
        Launch { path: p.to_string(), args: None }
    }
}

/// Best way to start (another window of) an unpinned app.
pub fn launch_for(meta: &WinMeta) -> Option<Launch> {
    if meta.pid == std::process::id() && !meta.exe.is_empty() {
        return Some(Launch { path: meta.exe.clone(), args: Some("--settings".into()) });
    }
    if let Some((_, p)) = browser_profile(meta) {
        return Some(Launch { path: meta.exe.clone(), args: Some(browsers::Kind::launch_args(&p.dir)) });
    }
    if let Some(a) = &meta.aumid {
        let p = format!("shell:AppsFolder\\{a}");
        if cached_shell_display_name(&p).is_some() {
            return Some(Launch::path(&p));
        }
    }
    if let Some(l) = relaunch_of(meta).and_then(|r| split_command(&r.command, |p| std::path::Path::new(p).is_file())) {
        return Some(l);
    }
    // the bare program that runs the app is not the app (and its command line may need a folder
    // to start in, which nothing tells)
    (!meta.exe.is_empty() && meta.hosted.is_none()).then(|| Launch::path(&meta.exe))
}

/// Best icon source for an unpinned app (a path the shell can render).
pub fn icon_source(meta: &WinMeta, launch: Option<&Launch>) -> Option<String> {
    if let Some((kind, p)) = browser_profile(meta) {
        if let Some(ico) = kind.profile_icon(&p.dir) {
            return Some(ico);
        }
    }
    if let Some(icon) = relaunch_of(meta).and_then(|r| r.icon.clone()) {
        return Some(icon);
    }
    launch.map(|l| l.path.clone())
}

// ---------------------------------------------------------------- icons

fn icon_key(source: &str, small_px: i32, large_px: i32) -> (String, i32, i32) {
    let small_px = small_px.max(1);
    let large_px = large_px.max(small_px);
    let key = if (small_px - large_px).abs() <= 1 {
        format!("{source}|{small_px}")
    } else {
        format!("{source}|{small_px}|{large_px}")
    };
    (key, small_px, large_px)
}

fn cache_icon(key: String, set: Rc<IconSet>) {
    ICONS.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= 96 {
            map.clear();
        }
        map.insert(key, set);
    });
}

pub fn icon_for(source: &str, small_px: i32, large_px: i32) -> Option<Rc<IconSet>> {
    let (key, small_px, large_px) = icon_key(source, small_px, large_px);
    if let Some(v) = ICONS.with(|c| c.borrow().get(&key).cloned()) {
        return Some(v);
    }
    let (s, l) = icons::shell_icon_pair(source, small_px, large_px);
    let set = IconSet::pair(s, l)?;
    cache_icon(key, set.clone());
    Some(set)
}

pub enum IconLookup {
    Ready(Rc<IconSet>),
    /// Being extracted on the icon thread: `WM_APP_ICONS` reaches the Dock when it is done.
    Pending,
    /// No icon from this source (or it took too long): try the next one.
    Missing,
}

/// After this long a pending icon counts as missing, so the app shows with a fallback.
const ICON_PENDING_MAX: std::time::Duration = std::time::Duration::from_millis(1500);

/// Like `icon_for`, but a cache miss is extracted on the icon thread instead of the UI thread
/// (the shell takes ~50 ms per new app, longer for packaged apps).
pub fn icon_for_async(source: &str, small_px: i32, large_px: i32) -> IconLookup {
    let (key, small_px, large_px) = icon_key(source, small_px, large_px);
    if let Some(v) = ICONS.with(|c| c.borrow().get(&key).cloned()) {
        return IconLookup::Ready(v);
    }
    if ICONS_FAILED.with(|f| f.borrow().contains(&key)) {
        return IconLookup::Missing;
    }
    if let Some(t) = ICONS_PENDING.with(|p| p.borrow().get(&key).copied()) {
        return if t.elapsed() < ICON_PENDING_MAX { IconLookup::Pending } else { IconLookup::Missing };
    }
    if icon_thread().send(IconJob { key: key.clone(), source: source.to_string(), small_px, large_px }).is_err() {
        return IconLookup::Missing;
    }
    ICONS_PENDING.with(|p| p.borrow_mut().insert(key, std::time::Instant::now()));
    IconLookup::Pending
}

/// UI thread: move icons finished on the icon thread into the cache. True if any arrived.
pub fn take_finished_icons() -> bool {
    let done = std::mem::take(&mut *ICONS_DONE.lock().unwrap_or_else(|e| e.into_inner()));
    let any = !done.is_empty();
    for (key, small, large) in done {
        ICONS_PENDING.with(|p| p.borrow_mut().remove(&key));
        match IconSet::pair(small, large) {
            Some(set) => cache_icon(key, set),
            None => {
                ICONS_FAILED.with(|f| f.borrow_mut().insert(key));
            }
        }
    }
    any
}

/// A new hub Dock `hub`: tell it about icons whose message went to a Dock that is gone. The icon
/// thread only announces the first icon of a batch, so without this no icon would arrive again.
pub fn announce_finished_icons(hub: HWND) {
    let waiting = !ICONS_DONE.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
    if waiting {
        unsafe {
            let _ = PostMessageW(Some(hub), crate::util::WM_APP_ICONS, WPARAM(0), LPARAM(0));
        }
    }
}

struct IconJob {
    key: String,
    source: String,
    small_px: i32,
    large_px: i32,
}

type FinishedIcon = (String, Option<Pixmap>, Option<Pixmap>);
static ICONS_DONE: Mutex<Vec<FinishedIcon>> = Mutex::new(Vec::new());

/// One background thread (its own COM apartment) that extracts shell icons in order.
fn icon_thread() -> &'static std::sync::mpsc::Sender<IconJob> {
    static TX: OnceLock<std::sync::mpsc::Sender<IconJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<IconJob>();
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            while let Ok(job) = rx.recv() {
                let (s, l) = icons::shell_icon_pair(&job.source, job.small_px, job.large_px);
                let first = {
                    let mut done = ICONS_DONE.lock().unwrap_or_else(|e| e.into_inner());
                    done.push((job.key, s, l));
                    done.len() == 1
                };
                if first {
                    crate::util::post(&crate::util::DOCK_HWND, crate::util::WM_APP_ICONS);
                }
            }
        });
        tx
    })
}

pub fn icon_for_window(h: HWND) -> Option<Rc<IconSet>> {
    icons::window_icon(h).map(IconSet::single)
}

// ---------------------------------------------------------------- pins

#[derive(Clone, Debug)]
pub struct Pin {
    pub path: String,
    /// Precomputed `"pin:<lowercase path>"` grouping key to avoid per-refresh formatting.
    pub key: String,
    pub name: String,
    pub aumid: Option<String>,
    pub target: Option<String>,
    /// Arguments of a shortcut.
    pub args: Option<String>,
}

/// Target, arguments and AppUserModelID of a shortcut.
fn read_lnk(path: &str) -> (Option<String>, Option<String>, Option<String>) {
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return (None, None, lnk_aumid(path));
        };
        let Ok(pf) = link.cast::<IPersistFile>() else {
            return (None, None, lnk_aumid(path));
        };
        if pf.Load(&HSTRING::from(path), STGM_READ).is_err() {
            return (None, None, lnk_aumid(path));
        }
        let mut buf = [0u16; 1024];
        let target = link
            .GetPath(&mut buf, std::ptr::null_mut(), 0)
            .ok()
            .map(|_| from_wide(&buf))
            .filter(|s| !s.is_empty());
        // (Explorer fills in variables when it starts the shortcut)
        let args = link.GetArguments(&mut buf).ok().map(|_| expand_env(&from_wide(&buf))).filter(|s| !s.trim().is_empty());
        let aumid = link
            .cast::<IPropertyStore>()
            .ok()
            .and_then(|store| read_string_prop(&store, &PKEY_AUMID))
            .or_else(|| lnk_aumid(path));
        (target, args, aumid)
    }
}

/// AppUserModelID stored in a shortcut (.lnk).
pub fn shortcut_aumid(path: &str) -> Option<String> {
    lnk_aumid(path)
}

fn lnk_aumid(path: &str) -> Option<String> {
    unsafe {
        let store: IPropertyStore =
            SHGetPropertyStoreFromParsingName(&HSTRING::from(path), None, GPS_DEFAULT).ok()?;
        read_string_prop(&store, &PKEY_AUMID)
    }
}

fn exe_basename(path: &str) -> Option<&str> {
    let f = path.rsplit(['\\', '/']).next()?;
    (!f.is_empty()).then_some(f)
}

pub fn resolve_pin(path: &str) -> Pin {
    let lower = path.to_lowercase();
    let key = format!("pin:{lower}");
    if lower.starts_with("shell:appsfolder\\") {
        let aumid = path[17..].to_string();
        let name = cached_shell_display_name(path).unwrap_or_else(|| aumid.clone());
        Pin { path: path.into(), key, name, aumid: Some(aumid), target: None, args: None }
    } else if lower.ends_with(".lnk") {
        let (target, args, aumid) = read_lnk(path);
        Pin { path: path.into(), key, name: exe_stem(path), aumid, target, args }
    } else {
        let name = file_description(path).unwrap_or_else(|| exe_stem(path));
        Pin { path: path.into(), key, name, aumid: None, target: Some(path.into()), args: None }
    }
}

impl Pin {
    pub fn matches_aumid(&self, meta: &WinMeta) -> bool {
        matches!((&self.aumid, &meta.aumid), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
    }
    /// Both sides declare an AppUserModelID and they differ: the window belongs to another
    /// "app" of the same exe (another Chrome profile, an installed web app…), so the exe
    /// must not be used to match it.
    fn aumid_conflict(&self, meta: &WinMeta) -> bool {
        matches!((&self.aumid, &meta.aumid), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
    }
    /// The shortcut runs another script than the one behind the window, by the same program.
    fn other_script(&self, meta: &WinMeta) -> bool {
        match (&self.args, &meta.hosted) {
            (Some(a), Some(h)) => !h.command.is_empty() && !h.command.to_lowercase().contains(&a.trim().to_lowercase()),
            _ => false,
        }
    }
    pub fn matches_exe(&self, meta: &WinMeta) -> bool {
        !self.aumid_conflict(meta)
            && !self.other_script(meta)
            && matches!(&self.target, Some(t) if !meta.exe.is_empty() && t.eq_ignore_ascii_case(&meta.exe))
    }
    /// Same executable file name (e.g. a launcher stub vs. a versioned app folder), zero-allocation.
    pub fn matches_exe_name(&self, meta: &WinMeta) -> bool {
        if self.aumid_conflict(meta) || self.other_script(meta) || meta.exe.is_empty() {
            return false;
        }
        match (&self.target, exe_basename(&meta.exe)) {
            (Some(t), Some(b)) => {
                exe_basename(t).is_some_and(|a| {
                    a.eq_ignore_ascii_case(b)
                        && !a.eq_ignore_ascii_case("explorer.exe")
                        && !a.eq_ignore_ascii_case("applicationframehost.exe")
                })
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_finished_while_the_hub_dock_changed_are_announced_to_the_new_one() {
        unsafe {
            let hub = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .unwrap();
            let msg = crate::util::WM_APP_ICONS;
            let announced = || PeekMessageW(&mut MSG::default(), Some(hub), msg, msg, PM_REMOVE).as_bool();
            announce_finished_icons(hub);
            assert!(!announced(), "nothing is waiting");
            // extracted, but its message went to the Dock that is gone
            ICONS_DONE.lock().unwrap().push(("test:undelivered".into(), None, None));
            announce_finished_icons(hub);
            assert!(announced(), "the new hub must hear about it");
            assert!(take_finished_icons());
            let _ = DestroyWindow(hub);
        }
    }

    fn meta(exe: &str, aumid: Option<&str>) -> WinMeta {
        WinMeta { pid: 1, exe: exe.into(), aumid: aumid.map(str::to_string), class: String::new(), relaunch: None, hosted: None }
    }

    fn pin(target: &str, aumid: Option<&str>) -> Pin {
        Pin {
            path: "x.lnk".into(),
            key: "pin:x.lnk".into(),
            name: "x".into(),
            aumid: aumid.map(str::to_string),
            target: Some(target.into()),
            args: None,
        }
    }

    const PYW: &str = r"C:\Python\pythonw.exe";

    fn hosted(command: &str) -> WinMeta {
        let h = Hosted { command: command.into(), title: "My tool".into() };
        WinMeta { hosted: Some(h), ..meta(PYW, None) }
    }

    #[test]
    fn programs_that_run_others_apps_are_known_in_every_version() {
        for exe in [PYW, r"C:\x\python3.14.exe", r"C:\j\JavaW.exe", r"C:\Windows\System32\mmc.exe", r"C:\a\AutoHotkey64.exe"] {
            assert!(is_host_exe(exe), "{exe}");
        }
        for exe in [CHROME, r"C:\x\pythonista.exe", r"C:\x\slack.exe", ""] {
            assert!(!is_host_exe(exe), "{exe}");
        }
    }

    #[test]
    fn apps_run_by_the_same_program_are_told_apart() {
        let (a, b) = (hosted(r"pythonw.exe C:\a.pyw --key s3cret"), hosted(r"pythonw.exe C:\b.pyw"));
        assert_ne!(app_key(&a), app_key(&b));
        assert_eq!(app_key(&a), app_key(&a.clone()));
        assert!(!app_key(&a).contains("s3cret"), "keys are written to disk");
        assert_eq!(app_key(&hosted("")), PYW.to_lowercase(), "unknown command line");
    }

    #[test]
    fn a_hosted_app_goes_by_its_window_not_by_the_program_that_runs_it() {
        let m = hosted(r"pythonw.exe C:\only-in-this-test.pyw");
        assert_eq!(app_name(&m), "My tool");
        assert_eq!(launch_for(&m), None, "starting the bare program would open nothing");
    }

    #[test]
    fn a_pinned_script_takes_only_its_own_windows() {
        let p = Pin { args: Some(r#""C:\a.pyw""#.into()), ..pin(PYW, None) };
        assert!(p.matches_exe(&hosted(r#""C:\Python\pythonw.exe" "c:\A.pyw""#)));
        assert!(!p.matches_exe(&hosted(r#""C:\Python\pythonw.exe" "C:\b.pyw""#)));
        assert!(!p.matches_exe_name(&hosted(r#""C:\Python\pythonw.exe" "C:\b.pyw""#)));
        assert!(p.matches_exe(&hosted("")), "unknown command line: as before");
        assert!(pin(PYW, None).matches_exe(&hosted("pythonw.exe x.pyw")), "the program itself is pinned");
    }

    #[test]
    fn a_command_is_split_into_program_and_arguments() {
        let split = |c: &str| {
            let files = [r"C:\Program Files\App\app.exe", r"C:\app.exe"];
            split_command(c, |p| files.contains(&p)).map(|l| (l.path, l.args))
        };
        let app = r"C:\Program Files\App\app.exe".to_string();
        assert_eq!(split(r#""C:\Program Files\App\app.exe" --x "a b""#), Some((app.clone(), Some(r#"--x "a b""#.into()))));
        assert_eq!(split(r"C:\Program Files\App\app.exe --x"), Some((app.clone(), Some("--x".into()))));
        assert_eq!(split(r"C:\Program Files\App\app.exe"), Some((app, None)));
        assert_eq!(split("app --x"), Some(("app".into(), Some("--x".into()))), "found through the PATH");
        assert_eq!(split("  "), None);
    }

    #[test]
    fn a_window_without_a_shortcut_goes_by_what_it_says_about_its_app() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let r = Relaunch { command: r#""C:\x\go.exe" run"#.into(), name: "Go App".into(), icon: Some(r"C:\x\go.ico,0".into()) };
        let m = WinMeta { relaunch: Some(r.clone()), ..meta(CHROME, Some("GlasspierTest.NoShortcut")) };
        assert_eq!(app_name(&m), "Go App");
        let l = launch_for(&m).unwrap();
        assert_eq!((l.path.as_str(), l.args.as_deref()), (r"C:\x\go.exe", Some("run")));
        assert_eq!(icon_source(&m, Some(&l)).as_deref(), Some(r"C:\x\go.ico,0"));
        // an installed app's own entry comes first
        let known = WinMeta { relaunch: Some(r), ..meta(CHROME, Some(EXPLORER_AUMID)) };
        assert_eq!(launch_for(&known), Some(Launch::path(&format!("shell:AppsFolder\\{EXPLORER_AUMID}"))));
    }

    #[test]
    fn the_command_line_of_a_process_can_be_read() {
        let own = command_line(std::process::id());
        assert!(own.to_lowercase().contains("glasspier"), "{own:?}");
        assert_eq!(command_line(u32::MAX), "");
    }

    #[test]
    fn a_reused_window_handle_is_looked_at_again() {
        let w = TestWindow::new();
        let mut old = window_meta(w.0);
        let right = old.exe.clone();
        (old.pid, old.exe) = (4, "gone.exe".into());
        let now = Instant::now();
        meta_cache().lock().unwrap().insert(w.0 .0 as isize, CachedMeta { meta: old, icon: None, first: now, read: now });
        assert_eq!(window_meta(w.0).exe, right);
    }

    const CHROME: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";

    #[test]
    fn other_profile_is_not_swallowed_by_exe() {
        let nam = pin(CHROME, Some("Chrome"));
        assert!(nam.matches_aumid(&meta(CHROME, Some("Chrome"))));
        let alpha = meta(CHROME, Some("Chrome.UserData.Profile8"));
        assert!(!nam.matches_aumid(&alpha));
        assert!(!nam.matches_exe(&alpha));
        assert!(!nam.matches_exe_name(&alpha));
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn a_new_windows_aumid_is_read_again_often_at_first_then_once_a_second() {
        let t0 = Instant::now();
        assert_eq!(aumid_recheck_in(t0, t0, t0, AUMID_WATCH), Some(MS(250)));
        assert_eq!(aumid_recheck_in(t0, t0, t0 + MS(100), AUMID_WATCH), Some(MS(150)));
        assert_eq!(aumid_recheck_in(t0, t0, t0 + MS(400), AUMID_WATCH), Some(Duration::ZERO), "overdue: now");
        let read = t0 + MS(4000);
        assert_eq!(aumid_recheck_in(t0, read, read, AUMID_WATCH), Some(MS(1000)));
    }

    #[test]
    fn an_aumid_is_final_once_read_after_the_watch() {
        let t0 = Instant::now();
        // nobody looked for a while: one more read is due, however late
        let late = t0 + AUMID_WATCH * 3;
        assert_eq!(aumid_recheck_in(t0, t0 + MS(9000), late, AUMID_WATCH), Some(Duration::ZERO));
        assert_eq!(aumid_recheck_in(t0, late, late + MS(5000), AUMID_WATCH), None);
    }

    /// A window that is never shown; destroyed on drop.
    struct TestWindow(HWND);
    impl TestWindow {
        fn new() -> Self {
            let s = windows::core::w!("STATIC");
            Self(unsafe {
                CreateWindowExW(WINDOW_EX_STYLE(0), s, None, WS_POPUP, 0, 0, 0, 0, None, None, None, None).unwrap()
            })
        }
        fn set_aumid(&self, id: &str) {
            self.set(PKEY_AUMID.pid, id);
        }
        fn set(&self, pid: u32, v: &str) {
            unsafe {
                let store: IPropertyStore = SHGetPropertyStoreForWindow(self.0).unwrap();
                store.SetValue(&PROPERTYKEY { pid, ..PKEY_AUMID }, &PROPVARIANT::from(v)).unwrap();
            }
        }
    }
    impl Drop for TestWindow {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    // One test, as the checks share the process-wide cache.
    #[test]
    fn a_window_that_gets_its_own_aumid_after_it_is_shown_is_recognized() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let id = |w: &TestWindow| window_meta(w.0).aumid;
        let w = TestWindow::new();
        w.set_aumid("Chrome.127.0.0.1_/.appwindow.Default");
        assert_eq!(id(&w).as_deref(), Some("Chrome.127.0.0.1_/.appwindow.Default"));
        let t0 = Instant::now();
        assert!(next_recheck(t0).is_some(), "a new window is watched");
        assert!(!recheck_new_windows(t0 + MS(400)), "nothing changed yet");

        w.set_aumid("Some.App");
        assert!(!recheck_new_windows(t0 + MS(410)), "just read: not again so soon");
        assert!(recheck_new_windows(t0 + MS(900)));
        assert_eq!(id(&w).as_deref(), Some("Some.App"));
        assert!(!recheck_new_windows(t0 + MS(1400)), "a change is reported once");

        // the name and icon the window gives may come later still (command, icon, name)
        w.set(2, "some.exe");
        w.set(3, "some.ico,0");
        assert!(!recheck_new_windows(t0 + MS(1900)), "not without a name");
        w.set(4, "Some App");
        assert!(recheck_new_windows(t0 + MS(2400)));
        let r = window_meta(w.0).relaunch.unwrap();
        assert_eq!((r.command.as_str(), r.name.as_str(), r.icon.as_deref()), ("some.exe", "Some App", Some("some.ico,0")));

        // after the last read the value is final, and nothing is left to wait for
        assert!(!recheck_new_windows(t0 + AUMID_WATCH * 2));
        assert_eq!(next_recheck(t0 + AUMID_WATCH * 2), None);
        w.set_aumid("Too.Late");
        assert!(!recheck_new_windows(t0 + AUMID_WATCH * 3));
        assert_eq!(id(&w).as_deref(), Some("Some.App"));
        drop(w);

        // an app run by pythonw.exe that sets its title and icon after it is shown
        let w = TestWindow::new();
        let title = |t: &str| unsafe { SetWindowTextW(w.0, &HSTRING::from(t)).unwrap() };
        title("Loading...");
        let run = Hosted { command: "pythonw.exe late-title-test.pyw".into(), title: "Loading...".into() };
        let m = WinMeta { pid: std::process::id(), exe: PYW.into(), hosted: Some(run), ..window_meta(w.0) };
        let key = app_key(&m);
        NAMES.with(|n| n.borrow_mut().insert(key.clone(), "Loading...".into()));
        let t0 = Instant::now();
        meta_cache().lock().unwrap().insert(w.0 .0 as isize, CachedMeta { meta: m, icon: None, first: t0, read: t0 });
        recheck_new_windows(t0 + MS(1100)); // (the icon is looked at for the first time)
        let rev = identity_rev(&key);
        assert!(!recheck_new_windows(t0 + MS(1400)), "nothing changed");
        title("My tool");
        assert!(recheck_new_windows(t0 + MS(1700)));
        assert_eq!(app_name(&window_meta(w.0)), "My tool");
        assert_ne!(identity_rev(&key), rev, "the Dock has to take the new name");
        let rev = identity_rev(&key);
        unsafe {
            let icon = LoadIconW(None, IDI_WARNING).unwrap();
            SendMessageW(w.0, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(icon.0 as isize)));
        }
        assert!(recheck_new_windows(t0 + MS(3000)));
        assert_ne!(identity_rev(&key), rev, "the Dock has to take the new icon");
        assert!(!recheck_new_windows(t0 + MS(4500)), "reported once");
        // such apps can take long to start
        title("My tool, ready");
        assert!(recheck_new_windows(t0 + AUMID_WATCH * 3));
        // a second window does not rename the app
        NAMES.with(|n| n.borrow_mut().insert(key.clone(), "Main window".into()));
        title("Another title");
        assert!(!recheck_new_windows(t0 + AUMID_WATCH * 4));
        assert_eq!(app_name(&window_meta(w.0)), "Main window");
        recheck_new_windows(t0 + AUMID_WATCH * 30);
        assert_eq!(next_recheck(t0 + AUMID_WATCH * 30), None, "not watched for ever");
    }

    #[test]
    fn a_script_pinned_with_a_variable_in_its_arguments_takes_its_window() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let file = std::env::temp_dir().join(format!("glasspier-test-{}.lnk", std::process::id()));
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(PYW)).unwrap();
            link.SetArguments(&HSTRING::from(r#""%SystemRoot%\my tool.pyw" -x"#)).unwrap();
            link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(file.as_os_str()), true).unwrap();
        }
        let p = resolve_pin(&file.to_string_lossy());
        std::fs::remove_file(&file).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        // Explorer fills the variable in when it starts the shortcut
        assert!(p.matches_exe(&hosted(&format!(r#""{PYW}" "{root}\my tool.pyw" -x"#))));
        assert!(!p.matches_exe(&hosted(&format!(r#""{PYW}" "{root}\other.pyw" -x"#))));
    }

    #[test]
    fn keys_made_of_a_command_line_are_told_from_others() {
        assert!(is_command_key(&app_key(&hosted("pythonw.exe a.pyw"))));
        for m in [hosted(""), meta(CHROME, None), meta(CHROME, Some("Chrome.UserData.Profile8"))] {
            assert!(!is_command_key(&app_key(&m)));
        }
        assert!(!is_command_key("pin:c:\\a.lnk"));
    }

    #[test]
    fn exe_still_matches_when_window_has_no_aumid() {
        let code = pin(r"C:\Code\Code.exe", Some("Microsoft.VisualStudioCode"));
        assert!(code.matches_exe(&meta(r"c:\code\code.exe", None)));
    }

    #[test]
    fn only_settings_window_is_allowed_as_own_app_window() {
        assert!(is_allowed_own_class("WinDock.Settings"));
        for hidden in [
            "WinDock.Dock",
            "WinDock.MenuBar",
            "WinDock.Host",
            "WinDock.Preview",
            "WinDock.Tooltip",
            "WinDock.Taskband",
            "Shell_TrayWnd",
        ] {
            assert!(!is_allowed_own_class(hidden), "{hidden} must not appear on Dock");
        }
    }
}
