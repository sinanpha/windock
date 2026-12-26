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

fn window_aumid(h: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        read_string_prop(&store, &PKEY_AUMID)
    }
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
    if let Ok(c) = meta_cache().lock() {
        if let Some(CachedMeta { meta: m, .. }) = c.get(&key) {
            // UWP frames sometimes publish their AUMID late: retry until we have one.
            if m.aumid.is_some() || m.class != "ApplicationFrameWindow" {
                return m.clone();
            }
        }
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
    }
    let class = class_name(h);
    let exe = exe_for_pid(pid);
    let mut aumid = window_aumid(h).or_else(|| package_aumid(pid));
    // File Explorer windows publish no AppUserModelID, but its pinned shortcut has this one.
    if aumid.is_none()
        && class == "CabinetWClass"
        && exe_basename(&exe).is_some_and(|f| f.eq_ignore_ascii_case("explorer.exe"))
    {
        aumid = Some(EXPLORER_AUMID.into());
    }
    let m = WinMeta { pid, exe, aumid, class };
    if let Ok(mut c) = meta_cache().lock() {
        let now = Instant::now();
        let first = c.get(&key).map_or(now, |e| e.first);
        c.insert(key, CachedMeta { meta: m.clone(), first, read: now });
    }
    m
}

/// How long a new window is watched for a changed AppUserModelID. Apps that borrow a browser's
/// window (`chrome --app=…`) put their own on it only after it is shown.
const AUMID_WATCH: Duration = Duration::from_secs(10);

/// How long until a window's AppUserModelID should be read again; `None` once it is final.
/// Final means read at least once after [`AUMID_WATCH`], so a check that comes late still counts.
fn aumid_recheck_in(first: Instant, read: Instant, now: Instant) -> Option<Duration> {
    let age = read.saturating_duration_since(first);
    if age >= AUMID_WATCH {
        return None;
    }
    let every = Duration::from_millis(if age < Duration::from_secs(3) { 250 } else { 1000 });
    Some(every.saturating_sub(now.saturating_duration_since(read)))
}

/// Read the AppUserModelID of new windows again where it is due. True when one changed.
/// Only the ID is read, not the process: that stays the same.
pub fn recheck_new_windows(now: Instant) -> bool {
    let due: Vec<isize> = match meta_cache().lock() {
        Ok(c) => c
            .iter()
            .filter(|(_, e)| aumid_recheck_in(e.first, e.read, now) == Some(Duration::ZERO))
            .map(|(k, _)| *k)
            .collect(),
        Err(_) => return false,
    };
    let mut changed = false;
    for key in due {
        let fresh = window_aumid(HWND(key as *mut _)); // (not under the lock: other threads use the cache)
        let Ok(mut c) = meta_cache().lock() else { return changed };
        let Some(e) = c.get_mut(&key) else { continue };
        e.read = now;
        // no ID on the window itself: keep the one of its package, or File Explorer's
        if fresh.is_some() && fresh != e.meta.aumid {
            e.meta.aumid = fresh;
            changed = true;
        }
    }
    changed
}

/// How long until a new window's AppUserModelID is due to be read again; `None` when all are final.
pub fn next_recheck(now: Instant) -> Option<Duration> {
    let c = meta_cache().lock().ok()?;
    c.values().filter_map(|e| aumid_recheck_in(e.first, e.read, now)).min()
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
        name = Some("WinDock".to_string());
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
    if name.is_none() && !meta.exe.is_empty() {
        name = file_description(&meta.exe);
    }
    let name = name.unwrap_or_else(|| exe_stem(&meta.exe));
    NAMES.with(|c| c.borrow_mut().insert(key, name.clone()));
    name
}

/// Grouping key for an app: its AUMID when it has one, otherwise the exe path.
pub fn app_key(meta: &WinMeta) -> String {
    match &meta.aumid {
        Some(a) => a.to_lowercase(),
        None => meta.exe.to_lowercase(),
    }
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
    (!meta.exe.is_empty()).then(|| Launch::path(&meta.exe))
}

/// Best icon source for an unpinned app (a path the shell can render).
pub fn icon_source(meta: &WinMeta, launch: Option<&Launch>) -> Option<String> {
    if let Some((kind, p)) = browser_profile(meta) {
        if let Some(ico) = kind.profile_icon(&p.dir) {
            return Some(ico);
        }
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
}

fn lnk_target_and_aumid(path: &str) -> (Option<String>, Option<String>) {
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return (None, lnk_aumid(path));
        };
        let Ok(pf) = link.cast::<IPersistFile>() else {
            return (None, lnk_aumid(path));
        };
        if pf.Load(&HSTRING::from(path), STGM_READ).is_err() {
            return (None, lnk_aumid(path));
        }
        let mut buf = [0u16; 1024];
        let target = link
            .GetPath(&mut buf, std::ptr::null_mut(), 0)
            .ok()
            .map(|_| from_wide(&buf))
            .filter(|s| !s.is_empty());
        let aumid = link
            .cast::<IPropertyStore>()
            .ok()
            .and_then(|store| read_string_prop(&store, &PKEY_AUMID))
            .or_else(|| lnk_aumid(path));
        (target, aumid)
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
        Pin { path: path.into(), key, name, aumid: Some(aumid), target: None }
    } else if lower.ends_with(".lnk") {
        let (target, aumid) = lnk_target_and_aumid(path);
        Pin { path: path.into(), key, name: exe_stem(path), aumid, target }
    } else {
        let name = file_description(path).unwrap_or_else(|| exe_stem(path));
        Pin { path: path.into(), key, name, aumid: None, target: Some(path.into()) }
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
    pub fn matches_exe(&self, meta: &WinMeta) -> bool {
        !self.aumid_conflict(meta)
            && matches!(&self.target, Some(t) if !meta.exe.is_empty() && t.eq_ignore_ascii_case(&meta.exe))
    }
    /// Same executable file name (e.g. a launcher stub vs. a versioned app folder), zero-allocation.
    pub fn matches_exe_name(&self, meta: &WinMeta) -> bool {
        if self.aumid_conflict(meta) || meta.exe.is_empty() {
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
        WinMeta { pid: 1, exe: exe.into(), aumid: aumid.map(str::to_string), class: String::new() }
    }

    fn pin(target: &str, aumid: Option<&str>) -> Pin {
        Pin {
            path: "x.lnk".into(),
            key: "pin:x.lnk".into(),
            name: "x".into(),
            aumid: aumid.map(str::to_string),
            target: Some(target.into()),
        }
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
        assert_eq!(aumid_recheck_in(t0, t0, t0), Some(MS(250)));
        assert_eq!(aumid_recheck_in(t0, t0, t0 + MS(100)), Some(MS(150)));
        assert_eq!(aumid_recheck_in(t0, t0, t0 + MS(400)), Some(Duration::ZERO), "overdue: now");
        let read = t0 + MS(4000);
        assert_eq!(aumid_recheck_in(t0, read, read), Some(MS(1000)));
    }

    #[test]
    fn an_aumid_is_final_once_read_after_the_watch() {
        let t0 = Instant::now();
        // nobody looked for a while: one more read is due, however late
        let late = t0 + AUMID_WATCH * 3;
        assert_eq!(aumid_recheck_in(t0, t0 + MS(9000), late), Some(Duration::ZERO));
        assert_eq!(aumid_recheck_in(t0, late, late + MS(5000)), None);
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
            unsafe {
                let store: IPropertyStore = SHGetPropertyStoreForWindow(self.0).unwrap();
                store.SetValue(&PKEY_AUMID, &PROPVARIANT::from(id)).unwrap();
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

        // after the last read the value is final, and nothing is left to wait for
        assert!(!recheck_new_windows(t0 + AUMID_WATCH * 2));
        assert_eq!(next_recheck(t0 + AUMID_WATCH * 2), None);
        w.set_aumid("Too.Late");
        assert!(!recheck_new_windows(t0 + AUMID_WATCH * 3));
        assert_eq!(id(&w).as_deref(), Some("Some.App"));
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
