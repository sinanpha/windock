//! An app's jump list, as the Windows taskbar shows it in the app's right-click menu: the
//! categories the app published (Chrome's "Most visited", Teams' "Up next", Office's "Recent"),
//! the known Recent / Frequent lists it asked for, and its Tasks. An app that never published
//! a jump list gets the default one: its recent documents.
//!
//! The shell keys jump lists by AppUserModelID. Apps that set no explicit one get an ID the
//! shell derives itself; the shell's application resolver (what Explorer uses, undocumented)
//! returns it for a window or a shortcut. The published list is read through the shell's
//! internal destination list (also what Explorer uses, undocumented). Document icons come
//! from the file type (no disk access), so the menu opens fast even when the files are on a
//! slow or missing drive.

use crate::i18n::{tr, trf};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use tiny_skia::Pixmap;
use windows::core::{w, Interface, GUID, HRESULT, HSTRING, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, INVALID_FILE_ATTRIBUTES};
use windows::Win32::System::SystemServices::SFGAO_FOLDER;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IDataObject, CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::Common::IObjectArray;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    ApplicationActivationManager, ApplicationDestinations, ApplicationDocumentLists, AssocQueryStringW, BHID_DataObject,
    IApplicationActivationManager, IApplicationDestinations, IApplicationDocumentLists, IAssocHandler, IContextMenu,
    IExtractIconW, IObjectWithAppUserModelID, IShellItem, IShellItem2, IShellLinkW, SHAssocEnumHandlers, AO_NONE,
    ASSOCF_NONE, ASSOCSTR_EXECUTABLE, ASSOC_FILTER_RECOMMENDED,
    SHCreateItemFromParsingName, SHGetFileInfoW, SHGetImageList, SHLoadIndirectString, ADLT_FREQUENT, ADLT_RECENT,
    CMF_DEFAULTONLY, CMINVOKECOMMANDINFO, GIL_FORSHELL, GIL_NOTFILENAME, SHFILEINFOW, SHGFI_SYSICONINDEX,
    SHGFI_USEFILEATTRIBUTES, SHIL_EXTRALARGE, SHIL_LARGE, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyIcon, DestroyMenu, GetMenuDefaultItem, LoadImageW, PrivateExtractIconsW, GMDI_GOINTOPOPUPS,
    AllowSetForegroundWindow, MessageBoxW, ASFW_ANY, HICON, IDYES, IMAGE_ICON, LR_LOADFROMFILE, MB_ICONWARNING,
    MB_SETFOREGROUND, MB_YESNO, SW_SHOWNORMAL,
};

/// Most documents shown over all categories (Tasks not counted), like the taskbar's default.
const MAX_DOCS: usize = 10;

/// One entry of a category.
pub enum Item {
    Separator,
    Entry { name: String, icon: Option<Rc<Pixmap>>, target: Target },
}

/// What an entry opens: a document / folder / URL, or one of the app's shortcuts.
pub enum Target {
    Item(IShellItem, Source),
    Link(IShellLinkW),
}

/// Which list a document is on, for removing it.
#[derive(Clone, Copy)]
pub enum Source {
    /// The shell's automatic Recent / Frequent list.
    Automatic,
    /// A category the app published.
    Published,
}

/// The app whose jump list it is.
pub struct App<'a> {
    pub id: &'a str,
    /// Its executable, when known.
    pub exe: &'a str,
}

/// A titled group of entries.
pub struct Section {
    pub title: String,
    pub items: Vec<Item>,
}

const CLSID_APP_RESOLVER: GUID = GUID::from_u128(0x660b90c8_73a9_4b58_8cae_355b7f55341b);
const IID_APP_RESOLVER8: GUID = GUID::from_u128(0xde25675a_72de_44b4_9373_05170450c140);
// IApplicationResolver8 slots after IUnknown (3).
const SLOT_FOR_SHORTCUT: usize = 3; // GetAppIDForShortcut(IShellItem*, LPWSTR*)
const SLOT_FOR_WINDOW: usize = 5; // GetAppIDForWindow(HWND, LPWSTR*, BOOL*, BOOL*, BOOL*)

const CLSID_DESTINATION_LIST: GUID = GUID::from_u128(0x77f10cf0_3db5_4966_b520_b7c54fd35ed6);
/// IInternalCustomDestinationList (Windows 10 / 11).
const IID_INTERNAL_CDL: GUID = GUID::from_u128(0x507101cd_f6ad_46c8_8e20_eeb9e6bac47f);
const SLOT_SET_APP_ID: usize = 4; // SetApplicationID(LPCWSTR)
const SLOT_CATEGORY_COUNT: usize = 6; // GetCategoryCount(UINT*)
const SLOT_CATEGORY: usize = 7; // GetCategory(UINT, flags, APPDESTCATEGORY*)
const SLOT_ENUM_DESTINATIONS: usize = 9; // EnumerateCategoryDestinations(UINT, REFIID, void**)
const SLOT_REMOVE_DESTINATION: usize = 10; // RemoveDestination(IUnknown*)

const CAT_CUSTOM: i32 = 0;
const CAT_KNOWN: i32 = 1;
const CAT_TASKS: i32 = 2;
const KDC_FREQUENT: usize = 1;
const KDC_RECENT: usize = 2;

/// APPDESTCATEGORY.
#[repr(C)]
struct Category {
    kind: i32,
    /// Custom: the name (LPWSTR, CoTaskMem). Known: the KDC_* value.
    data: usize,
    count: i32,
    reserved: [i32; 10],
}

const PKEY_TITLE: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9), pid: 2 };
const PKEY_IS_SEPARATOR: PROPERTYKEY = appusermodel(6);
/// Packaged apps' entries: the app to activate, its arguments, and the logo (an ms-appx URI).
const PKEY_APP_ID: PROPERTYKEY = appusermodel(5);
const PKEY_ACTIVATION_ARGS: PROPERTYKEY = appusermodel(20);
const PKEY_LOGO_URI: PROPERTYKEY = appusermodel(29);
const PKEY_PACKAGE_PATH: PROPERTYKEY = appusermodel(15);

const fn appusermodel(pid: u32) -> PROPERTYKEY {
    PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid }
}

type Raw = *mut core::ffi::c_void;
type ForShortcutFn = unsafe extern "system" fn(Raw, Raw, *mut PWSTR) -> HRESULT;
type ForWindowFn = unsafe extern "system" fn(Raw, HWND, *mut PWSTR, *mut i32, *mut i32, *mut i32) -> HRESULT;
type SetAppIdFn = unsafe extern "system" fn(Raw, PCWSTR) -> HRESULT;
type CountFn = unsafe extern "system" fn(Raw, *mut u32) -> HRESULT;
type CategoryFn = unsafe extern "system" fn(Raw, u32, u32, *mut Category) -> HRESULT;
type EnumFn = unsafe extern "system" fn(Raw, u32, *const GUID, *mut Raw) -> HRESULT;
type RemoveFn = unsafe extern "system" fn(Raw, Raw) -> HRESULT;

unsafe fn slot<F: Copy>(this: Raw, index: usize) -> F {
    let vtable = *(this as *const *const usize);
    std::mem::transmute_copy(&*vtable.add(index))
}

unsafe fn query(obj: &windows::core::IUnknown, iid: &GUID) -> Option<windows::core::IUnknown> {
    let mut raw = std::ptr::null_mut();
    obj.query(iid, &mut raw).ok().ok()?;
    Some(windows::core::IUnknown::from_raw(raw))
}

unsafe fn take_pwstr(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s.filter(|s| !s.is_empty())
}

/// "@file,-id" / "@{package?ms-resource://…}" names, resolved; others as they are. Only those
/// two forms: entry titles also come from web pages (Chrome's "Most visited"), and a title
/// like "@name" must stay text rather than make the shell look for a module.
pub fn indirect(s: String) -> String {
    let resource = s.starts_with("@{")
        || (s.starts_with('@')
            && s.rsplit_once(",-").is_some_and(|(file, id)| {
                let file = file.to_ascii_lowercase();
                !id.is_empty()
                    && id.bytes().all(|b| b.is_ascii_digit())
                    && [".dll", ".exe", ".mui"].iter().any(|e| file.ends_with(e))
            }));
    if !resource {
        return s;
    }
    let mut buf = [0u16; 512];
    match unsafe { SHLoadIndirectString(&HSTRING::from(s.as_str()), &mut buf, None) } {
        Ok(()) => {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..n])
        }
        Err(_) => s,
    }
}

/// The jump list AppID of an app: its explicit AppUserModelID, else what the shell derives for
/// its window or its pinned shortcut.
pub fn app_id(aumid: Option<&str>, window: Option<HWND>, shortcut: Option<&str>) -> Option<String> {
    if let Some(a) = aumid.filter(|a| !a.is_empty()) {
        return Some(a.to_string());
    }
    unsafe {
        let resolver: windows::core::IUnknown = CoCreateInstance(&CLSID_APP_RESOLVER, None, CLSCTX_INPROC_SERVER).ok()?;
        let r = query(&resolver, &IID_APP_RESOLVER8)?;
        if let Some(h) = window {
            let mut id = PWSTR::null();
            let (mut a, mut b, mut c) = (0, 0, 0);
            if slot::<ForWindowFn>(r.as_raw(), SLOT_FOR_WINDOW)(r.as_raw(), h, &mut id, &mut a, &mut b, &mut c).is_ok() {
                if let Some(s) = take_pwstr(id) {
                    return Some(s);
                }
            }
        }
        let lnk = shortcut.filter(|p| p.to_ascii_lowercase().ends_with(".lnk"))?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(lnk), None).ok()?;
        let mut id = PWSTR::null();
        slot::<ForShortcutFn>(r.as_raw(), SLOT_FOR_SHORTCUT)(r.as_raw(), item.as_raw(), &mut id).ok().ok()?;
        take_pwstr(id)
    }
}

/// The app's jump list, in the taskbar's order: its categories as published, then its Tasks.
/// `px` is the icon size of a menu row.
pub fn load(app_id: &str, px: f32) -> Vec<Section> {
    let mut sections = vec![];
    unsafe {
        let id = HSTRING::from(app_id);
        let mut budget = MAX_DOCS;
        let published = CoCreateInstance::<_, windows::core::IUnknown>(&CLSID_DESTINATION_LIST, None, CLSCTX_INPROC_SERVER)
            .ok()
            .and_then(|u| query(&u, &IID_INTERNAL_CDL))
            .filter(|l| slot::<SetAppIdFn>(l.as_raw(), SLOT_SET_APP_ID)(l.as_raw(), PCWSTR(id.as_ptr())).is_ok());
        let mut count = 0u32;
        if let Some(l) = &published {
            let _ = slot::<CountFn>(l.as_raw(), SLOT_CATEGORY_COUNT)(l.as_raw(), &mut count);
        }
        let Some(list) = published.filter(|_| count > 0) else {
            // No published list: the default one, the app's recent documents.
            let items = known(&id, KDC_RECENT, &mut budget, px);
            if !items.is_empty() {
                sections.push(Section { title: tr("Gần đây").into(), items });
            }
            return sections;
        };
        let l = list.as_raw();
        let mut tasks = vec![];
        for i in 0..count {
            let mut cat: Category = std::mem::zeroed();
            if slot::<CategoryFn>(l, SLOT_CATEGORY)(l, i, 1, &mut cat).is_err() {
                continue;
            }
            match cat.kind {
                CAT_CUSTOM => {
                    let title = take_pwstr(PWSTR(cat.data as *mut u16)).map(indirect).unwrap_or_default();
                    let items = destinations(l, i, &mut budget, px);
                    if !items.is_empty() {
                        sections.push(Section { title, items });
                    }
                }
                CAT_KNOWN if cat.data == KDC_RECENT || cat.data == KDC_FREQUENT => {
                    let items = known(&id, cat.data, &mut budget, px);
                    if !items.is_empty() {
                        let title = if cat.data == KDC_RECENT { tr("Gần đây") } else { tr("Thường dùng") };
                        sections.push(Section { title: title.into(), items });
                    }
                }
                CAT_TASKS => {
                    let mut unlimited = usize::MAX;
                    tasks = destinations(l, i, &mut unlimited, px);
                }
                _ => {}
            }
        }
        // Separators only between entries.
        while matches!(tasks.last(), Some(Item::Separator)) {
            tasks.pop();
        }
        while matches!(tasks.first(), Some(Item::Separator)) {
            tasks.remove(0);
        }
        if !tasks.is_empty() {
            sections.push(Section { title: tr("Tác vụ").into(), items: tasks });
        }
    }
    sections
}

/// Entries of a published category (custom or Tasks), at most `budget` (decremented).
unsafe fn destinations(list: Raw, index: u32, budget: &mut usize, px: f32) -> Vec<Item> {
    let mut raw = std::ptr::null_mut();
    if slot::<EnumFn>(list, SLOT_ENUM_DESTINATIONS)(list, index, &IObjectArray::IID, &mut raw).is_err() || raw.is_null() {
        return vec![];
    }
    let arr = IObjectArray::from_raw(raw);
    let n = arr.GetCount().unwrap_or(0);
    let mut out = vec![];
    for j in 0..n {
        if *budget == 0 {
            break;
        }
        let Ok(obj) = arr.GetAt::<windows::core::IUnknown>(j) else { continue };
        let item = if let Ok(link) = obj.cast::<IShellLinkW>() {
            link_item(link, px)
        } else if let Ok(si) = obj.cast::<IShellItem>() {
            shell_item(si, Source::Published, px)
        } else {
            None
        };
        if let Some(item) = item {
            if matches!(item, Item::Entry { .. }) {
                *budget -= 1;
            }
            out.push(item);
        }
    }
    out
}

/// The shell's automatic Recent / Frequent list of the app.
unsafe fn known(id: &HSTRING, kdc: usize, budget: &mut usize, px: f32) -> Vec<Item> {
    let Ok(lists) = CoCreateInstance::<_, IApplicationDocumentLists>(&ApplicationDocumentLists, None, CLSCTX_INPROC_SERVER)
    else {
        return vec![];
    };
    if *budget == 0 || lists.SetAppID(id).is_err() {
        return vec![];
    }
    let kind = if kdc == KDC_RECENT { ADLT_RECENT } else { ADLT_FREQUENT };
    let Ok(arr) = lists.GetList::<IObjectArray>(kind, *budget as u32) else { return vec![] };
    let mut out = vec![];
    for j in 0..arr.GetCount().unwrap_or(0) {
        if *budget == 0 {
            break;
        }
        if let Some(item) = arr.GetAt::<IShellItem>(j).ok().and_then(|si| shell_item(si, Source::Automatic, px)) {
            *budget -= 1;
            out.push(item);
        }
    }
    out
}

unsafe fn shell_item(si: IShellItem, source: Source, px: f32) -> Option<Item> {
    let path = si.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok().and_then(|p| take_pwstr(p))?;
    let name = si.GetDisplayName(SIGDN_NORMALDISPLAY).ok().and_then(|p| take_pwstr(p)).unwrap_or_else(|| {
        path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string()
    });
    // The item's ID list carries its folder flag: no disk access.
    let folder = si.GetAttributes(SFGAO_FOLDER).is_ok_and(|a| a.contains(SFGAO_FOLDER));
    let icon = if folder { type_icon_of(".folder", px) } else { type_icon(&path, px) };
    Some(Item::Entry { name, icon, target: Target::Item(si, source) })
}

unsafe fn link_item(link: IShellLinkW, px: f32) -> Option<Item> {
    let store: Option<IPropertyStore> = link.cast().ok();
    if let Some(s) = &store {
        if let Ok(v) = s.GetValue(&PKEY_IS_SEPARATOR) {
            if bool::try_from(&v).unwrap_or(false) {
                return Some(Item::Separator);
            }
        }
    }
    let name = store.as_ref().and_then(|s| crate::apps::read_string_prop(s, &PKEY_TITLE)).map(indirect).or_else(|| {
        let mut buf = [0u16; 260];
        link.GetDescription(&mut buf).ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        Some(indirect(String::from_utf16_lossy(&buf[..n]))).filter(|s| !s.is_empty())
    })?;
    // Packaged apps name their entries' logos by URI; the shell's own extraction gives a
    // generic document icon for them.
    let logo = store.as_ref().and_then(|s| {
        let uri = crate::apps::read_string_prop(s, &PKEY_LOGO_URI)?;
        let app = crate::apps::read_string_prop(s, &PKEY_APP_ID)?;
        package_logo(&app, &uri, px)
    });
    let icon = logo
        .or_else(|| stored_icon(&link, px))
        .or_else(|| link.cast::<IExtractIconW>().ok().and_then(|x| link_icon(&x, px)));
    Some(Item::Entry { name, icon, target: Target::Link(link) })
}

type IconCache = HashMap<(String, u32), Option<Rc<Pixmap>>>;

thread_local! {
    static ICONS: RefCell<IconCache> = RefCell::new(HashMap::new());
    static PACKAGE_PATHS: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
}

/// Install folder of a packaged app (what ms-appx:/// refers to), from its AppUserModelID.
pub(crate) fn package_path(app: &str) -> Option<String> {
    // An update installs the package in a new versioned folder: look again when the old one
    // is gone.
    if let Some(v) = PACKAGE_PATHS.with(|c| c.borrow().get(app).cloned()) {
        if v.as_deref().is_none_or(|p| std::path::Path::new(p).is_dir()) {
            return v;
        }
    }
    let path = unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem2>(&HSTRING::from(format!("shell:AppsFolder\\{app}")), None)
            .ok()
            .and_then(|item| item.GetString(&PKEY_PACKAGE_PATH).ok())
            .and_then(|p| take_pwstr(p))
    };
    PACKAGE_PATHS.with(|c| c.borrow_mut().insert(app.to_string(), path.clone()));
    path
}

/// A packaged app's logo file. `uri` is in its package (ms-appx:///dir/name.ext, which may
/// exist only in resource-qualified variants: name.scale-200.ext, name.targetsize-32.ext, …)
/// or in its data folder (ms-appdata:///local/name.ext, also roaming / temp).
fn package_logo(app: &str, uri: &str, px: f32) -> Option<Rc<Pixmap>> {
    let size = px.round().clamp(16.0, 256.0) as u32;
    let (root, rel) = if let Some(rel) = uri.strip_prefix("ms-appx:///") {
        (package_path(app)?, rel)
    } else {
        let rest = uri.strip_prefix("ms-appdata:///")?;
        let (folder, rel) = rest.split_once('/')?;
        let state = match folder.to_ascii_lowercase().as_str() {
            "local" => "LocalState",
            "roaming" => "RoamingState",
            "temp" => "TempState",
            _ => return None,
        };
        let family = app.split_once('!')?.0;
        let base = std::env::var("LOCALAPPDATA").ok()?;
        (format!(r"{base}\Packages\{family}\{state}"), rel)
    };
    let rel = rel.replace('/', "\\");
    cached((format!("{root}\\{rel}"), size), || {
        let file = std::path::Path::new(&root).join(&rel);
        let chosen = if file.is_file() { file } else { qualified_variant(&file, size)? };
        load_image_file(&chosen, size)
    })
}

fn qualified_variant(file: &std::path::Path, size: u32) -> Option<std::path::PathBuf> {
    let stem = file.file_stem()?.to_str()?.to_ascii_lowercase();
    let ext = file.extension()?.to_str()?.to_ascii_lowercase();
    let mut best: Option<(i64, std::path::PathBuf)> = None;
    for entry in std::fs::read_dir(file.parent()?).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let Some(quals) = name.strip_prefix(&format!("{stem}.")).and_then(|r| r.strip_suffix(&format!(".{ext}"))) else {
            continue;
        };
        let score = qualifier_score(quals, size);
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, entry.path()));
        }
    }
    best.map(|(_, p)| p)
}

/// Preference of a resource-qualified variant for an icon of `size` px: the smallest target
/// size that is not smaller, else the largest; among scales, the largest; dark/contrast
/// variants last.
fn qualifier_score(quals: &str, size: u32) -> i64 {
    let mut score = 0i64;
    for q in quals.split('_') {
        if let Some(n) = q.strip_prefix("targetsize-").and_then(|n| n.parse::<i64>().ok()) {
            score += if n >= size as i64 { 10_000 - n } else { n };
        } else if let Some(n) = q.strip_prefix("scale-").and_then(|n| n.parse::<i64>().ok()) {
            score += n;
        } else if q.starts_with("contrast-") || q.starts_with("altform-") {
            score -= 20_000;
        }
    }
    score
}

fn load_image_file(path: &std::path::Path, size: u32) -> Option<Pixmap> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if ext == "png" {
        // Logos may be far larger than a menu row: keep only what is drawn.
        return Pixmap::load_png(path).ok().map(|pm| crate::gfx::downscale_pixmap(pm, size));
    }
    unsafe {
        let h = LoadImageW(None, &HSTRING::from(path.as_os_str()), IMAGE_ICON, size as i32, size as i32, LR_LOADFROMFILE).ok()?;
        let hicon = HICON(h.0);
        let pm = crate::icons::hicon_to_pixmap(hicon);
        let _ = DestroyIcon(hicon);
        pm
    }
}

fn cached(key: (String, u32), make: impl FnOnce() -> Option<Pixmap>) -> Option<Rc<Pixmap>> {
    if let Some(v) = ICONS.with(|c| c.borrow().get(&key).cloned()) {
        return v;
    }
    let icon = make().map(Rc::new);
    ICONS.with(|c| {
        let mut m = c.borrow_mut();
        if m.len() > 96 {
            m.clear();
        }
        m.insert(key, icon.clone());
    });
    icon
}

/// The icon file a shortcut names itself (Chrome's site icons, an exe's resource): read from
/// the shortcut's own data, then cached, so reopening the menu touches no file.
unsafe fn stored_icon(link: &IShellLinkW, px: f32) -> Option<Rc<Pixmap>> {
    let mut loc = [0u16; 260];
    let mut index = 0i32;
    link.GetIconLocation(&mut loc, &mut index).ok()?;
    let n = loc.iter().position(|&c| c == 0).unwrap_or(0);
    let key = String::from_utf16_lossy(&loc[..n]);
    // Locations with %variables% are left to the shell's own extraction.
    if n == 0 || key.contains('%') {
        return None;
    }
    let file = loc;
    let size = px.round().clamp(16.0, 256.0) as u32;
    cached((format!("{key},{index}"), size), || {
        let mut icons = [HICON::default()];
        if PrivateExtractIconsW(&file, index, size as i32, size as i32, Some(&mut icons), None, 0) != 1 || icons[0].is_invalid()
        {
            return None;
        }
        let pm = crate::icons::hicon_to_pixmap(icons[0]);
        let _ = DestroyIcon(icons[0]);
        pm.map(|pm| crate::gfx::downscale_pixmap(pm, size))
    })
}

/// Icon of a shortcut, as the shell draws it (also packaged apps' task glyphs).
unsafe fn link_icon(x: &IExtractIconW, px: f32) -> Option<Rc<Pixmap>> {
    let size = px.round().clamp(16.0, 256.0) as u32;
    let mut loc = [0u16; 260];
    let (mut index, mut flags) = (0i32, 0u32);
    x.GetIconLocation(GIL_FORSHELL, &mut loc, &mut index, &mut flags).ok()?;
    let n = loc.iter().position(|&c| c == 0).unwrap_or(0);
    let file = String::from_utf16_lossy(&loc[..n]);
    let extract = || {
        let mut large = HICON::default();
        let mut hicon = None;
        if x.Extract(PCWSTR(loc.as_ptr()), index as u32, Some(&mut large), None, size | (16 << 16)).is_ok()
            && !large.is_invalid()
        {
            hicon = Some(large);
        } else if flags & GIL_NOTFILENAME == 0 && !file.is_empty() {
            // S_FALSE: the location is a file the caller extracts from.
            let mut name = [0u16; 260];
            name[..n].copy_from_slice(&loc[..n]);
            let mut icons = [HICON::default()];
            if PrivateExtractIconsW(&name, index, size as i32, size as i32, Some(&mut icons), None, 0) == 1
                && !icons[0].is_invalid()
            {
                hicon = Some(icons[0]);
            }
        }
        let h = hicon?;
        let pm = crate::icons::hicon_to_pixmap(h);
        let _ = DestroyIcon(h);
        pm.map(|pm| crate::gfx::downscale_pixmap(pm, size))
    };
    if flags & GIL_NOTFILENAME != 0 || file.is_empty() {
        // Not a file location ("*" for packaged apps): nothing to key a cache on.
        return extract().map(Rc::new);
    }
    cached((format!("{file},{index}"), size), extract)
}

/// Icon of a document's file type, sized for a menu row of `px` pixels.
pub fn type_icon(path: &str, px: f32) -> Option<Rc<Pixmap>> {
    let ext = match path.rsplit_once('.') {
        Some((stem, e)) if !e.contains(['\\', '/', ':', '?']) && !stem.is_empty() => format!(".{}", e.to_ascii_lowercase()),
        _ => String::from("file"),
    };
    type_icon_of(&ext, px)
}

fn type_icon_of(ext: &str, px: f32) -> Option<Rc<Pixmap>> {
    let large = px > 32.0;
    cached((format!("type:{ext}"), large as u32), || unsafe { extract_type_icon(ext, large) })
}

unsafe fn extract_type_icon(ext: &str, large: bool) -> Option<Pixmap> {
    let mut info = SHFILEINFOW::default();
    let (name, attrs) = match ext {
        ".folder" => ("folder", FILE_ATTRIBUTE_DIRECTORY),
        e => (e, FILE_ATTRIBUTE_NORMAL),
    };
    let ok = SHGetFileInfoW(
        &HSTRING::from(name),
        attrs,
        Some(&mut info),
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES,
    );
    if ok == 0 {
        return None;
    }
    let list: IImageList = SHGetImageList(if large { SHIL_EXTRALARGE } else { SHIL_LARGE } as i32).ok()?;
    let hicon = list.GetIcon(info.iIcon, ILD_TRANSPARENT.0).ok()?;
    let pm = crate::icons::hicon_to_pixmap(hicon);
    let _ = DestroyIcon(hicon);
    pm
}

/// Opens an entry, as clicking it in the taskbar's jump list does.
pub fn open(target: &Target, hwnd: HWND, app: &App) {
    unsafe {
        match target {
            Target::Item(si, source) => open_document(si, *source, hwnd, app),
            Target::Link(link) => {
                // A shortcut to a program: started through Glasspier's launcher (off this thread,
                // and with the user's normal rights when Glasspier runs as administrator).
                let mut path = [0u16; 260];
                let mut args = [0u16; 1024];
                let _ = link.GetPath(&mut path, std::ptr::null_mut(), 0);
                let _ = link.GetArguments(&mut args);
                let path = String::from_utf16_lossy(&path[..path.iter().position(|&c| c == 0).unwrap_or(0)]);
                let args = String::from_utf16_lossy(&args[..args.iter().position(|&c| c == 0).unwrap_or(0)]);
                let exists = !path.is_empty() && {
                    let a = GetFileAttributesW(&HSTRING::from(path.as_str()));
                    a != INVALID_FILE_ATTRIBUTES && a & FILE_ATTRIBUTE_DIRECTORY.0 == 0
                };
                let store: Option<IPropertyStore> = link.cast().ok();
                let app = store.as_ref().and_then(|s| crate::apps::read_string_prop(s, &PKEY_APP_ID));
                if exists {
                    crate::util::launch(&path, Some(&args).filter(|a| !a.is_empty()).map(|a| a.as_str()));
                } else if let Some(app) = app {
                    // A packaged app's entry: activate the app with the entry's arguments.
                    let args = store.as_ref().and_then(|s| crate::apps::read_string_prop(s, &PKEY_ACTIVATION_ARGS));
                    activate(&app, args.as_deref().unwrap_or(""));
                } else {
                    invoke_default(link, hwnd);
                }
            }
        }
    }
}

/// A document opens with the app whose list it is on (a PDF in Chrome's list opens in Chrome,
/// not in the default PDF viewer); a document that is gone can be removed from the list.
unsafe fn open_document(si: &IShellItem, source: Source, hwnd: HWND, app: &App) {
    let Some(path) = si.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok().and_then(|p| take_pwstr(p)) else { return };
    if is_local_path(&path) && GetFileAttributesW(&HSTRING::from(path.as_str())) == INVALID_FILE_ATTRIBUTES {
        let name = si.GetDisplayName(SIGDN_NORMALDISPLAY).ok().and_then(|p| take_pwstr(p)).unwrap_or_else(|| path.clone());
        let text = HSTRING::from(trf(
            "Không tìm thấy “{}”.\n\nMục này có thể đã bị đổi tên, di chuyển hoặc xoá. Gỡ nó khỏi danh sách?",
            &[&name],
        ));
        if MessageBoxW(Some(hwnd), &text, w!("Glasspier"), MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND) == IDYES {
            remove(si, source, app.id);
        }
        return;
    }
    let folder = si.GetAttributes(SFGAO_FOLDER).is_ok_and(|a| a.contains(SFGAO_FOLDER));
    let ext = std::path::Path::new(&path).extension().and_then(|e| e.to_str()).map(|e| format!(".{e}"));
    let handler = if folder || !(path.starts_with(r"\\") || path.get(1..3) == Some(r":\")) {
        None
    } else {
        ext.as_deref().and_then(|e| app_handler(e, app))
    };
    let Some((handler, exe)) = handler else {
        crate::util::launch(&path, None);
        return;
    };
    if ext.as_deref().and_then(default_exe).is_some_and(|d| d.eq_ignore_ascii_case(&exe)) {
        // The app is the default for this type anyway: the usual (asynchronous) open.
        crate::util::launch(&path, None);
    } else if crate::elevation::is_elevated() {
        // Invoking the handler here would start the app as administrator too.
        if exe.to_ascii_lowercase().contains(r"\windowsapps\") {
            crate::util::launch(&path, None);
        } else {
            crate::util::launch(&exe, Some(&format!("\"{path}\"")));
        }
    } else if let Ok(data) = si.BindToHandler::<_, IDataObject>(None, &BHID_DataObject) {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if handler.Invoke(&data).is_err() {
            crate::util::launch(&path, None);
        }
    } else {
        crate::util::launch(&path, None);
    }
}

/// A path on a local drive: checking whether it still exists is quick (a network drive may
/// keep the menu waiting).
fn is_local_path(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || &b[1..3] != b":\\" {
        return false;
    }
    let root = HSTRING::from(&path[..3]);
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    matches!(unsafe { GetDriveTypeW(&root) }, DRIVE_REMOVABLE | DRIVE_FIXED)
}

/// The app's registered "Open with" handler for a file type, with its executable.
unsafe fn app_handler(ext: &str, app: &App) -> Option<(IAssocHandler, String)> {
    let handlers = SHAssocEnumHandlers(&HSTRING::from(ext), ASSOC_FILTER_RECOMMENDED).ok()?;
    loop {
        let mut one = [None];
        let mut n = 0;
        if handlers.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
            return None;
        }
        let h = one[0].take()?;
        let exe = h.GetName().ok().and_then(|p| take_pwstr(p)).unwrap_or_default();
        let same_exe = !app.exe.is_empty() && exe.eq_ignore_ascii_case(app.exe);
        let same_id = !app.id.is_empty()
            && h.cast::<IObjectWithAppUserModelID>()
                .ok()
                .and_then(|o| o.GetAppID().ok())
                .and_then(|p| take_pwstr(p))
                .is_some_and(|id| id.eq_ignore_ascii_case(app.id));
        if same_exe || same_id {
            return Some((h, exe));
        }
    }
}

/// Executable of the default app for a file type.
fn default_exe(ext: &str) -> Option<String> {
    let mut buf = [0u16; 520];
    let mut len = buf.len() as u32;
    unsafe {
        AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, &HSTRING::from(ext), w!("open"), Some(PWSTR(buf.as_mut_ptr())), &mut len)
            .ok()
            .ok()?;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&buf[..n])).filter(|s| !s.is_empty())
}

/// Removes a document from the app's list, as "Remove from this list" on the taskbar does.
/// For a published category the shell also tells the app, the next time it updates its list.
unsafe fn remove(si: &IShellItem, source: Source, app_id: &str) {
    if app_id.is_empty() {
        return;
    }
    let id = HSTRING::from(app_id);
    match source {
        Source::Automatic => {
            if let Ok(d) = CoCreateInstance::<_, IApplicationDestinations>(&ApplicationDestinations, None, CLSCTX_INPROC_SERVER) {
                if d.SetAppID(&id).is_ok() {
                    let _ = d.RemoveDestination(si);
                }
            }
        }
        Source::Published => {
            let list = CoCreateInstance::<_, windows::core::IUnknown>(&CLSID_DESTINATION_LIST, None, CLSCTX_INPROC_SERVER)
                .ok()
                .and_then(|u| query(&u, &IID_INTERNAL_CDL));
            if let Some(l) = list {
                let p = l.as_raw();
                if slot::<SetAppIdFn>(p, SLOT_SET_APP_ID)(p, PCWSTR(id.as_ptr())).is_ok() {
                    let _ = slot::<RemoveFn>(p, SLOT_REMOVE_DESTINATION)(p, si.as_raw());
                }
            }
        }
    }
}

unsafe fn activate(app: &str, args: &str) {
    crate::explorer_tabs::note_own_launch();
    let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
        windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
    );
    // Packaged apps cannot be activated from an elevated process: Explorer starts it then.
    let activated = !crate::elevation::is_elevated()
        && CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
            .is_ok_and(|mgr| mgr.ActivateApplication(&HSTRING::from(app), &HSTRING::from(args), AO_NONE).is_ok());
    if !activated {
        crate::util::launch(&format!(r"shell:AppsFolder\{app}"), Some(args).filter(|a| !a.is_empty()));
    }
}

unsafe fn invoke_default(link: &IShellLinkW, hwnd: HWND) {
    crate::explorer_tabs::note_own_launch();
    let Ok(cm) = link.cast::<IContextMenu>() else { return };
    let Ok(menu) = CreatePopupMenu() else { return };
    if cm.QueryContextMenu(menu, 0, 1, 0x7fff, CMF_DEFAULTONLY).is_ok() {
        let def = GetMenuDefaultItem(menu, 0, GMDI_GOINTOPOPUPS);
        let id = if def == u32::MAX { 1 } else { def };
        let info = CMINVOKECOMMANDINFO {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd,
            lpVerb: PCSTR((id - 1) as usize as *const u8),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
            windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
        );
        let _ = cm.InvokeCommand(&info);
    }
    let _ = DestroyMenu(menu);
}


#[cfg(test)]
mod tests {
    use super::{indirect, qualifier_score};

    #[test]
    fn only_resource_references_are_resolved_as_indirect_strings() {
        // Plain titles (e.g. web page titles) come back untouched without asking the shell.
        for t in ["@someone on X", "@home,-1", "Tasks", r"@C:\x\notes.txt,-5"] {
            assert_eq!(indirect(t.to_string()), t);
        }
        let shell32 = indirect(r"@%SystemRoot%\system32\shell32.dll,-21769".to_string());
        assert!(!shell32.starts_with('@'), "{shell32}");
    }

    #[test]
    fn qualified_logo_prefers_the_fitting_target_size_then_the_largest_scale() {
        let size = 24;
        assert!(qualifier_score("targetsize-24", size) > qualifier_score("targetsize-32", size));
        assert!(qualifier_score("targetsize-32", size) > qualifier_score("targetsize-16", size));
        assert!(qualifier_score("scale-200", size) > qualifier_score("scale-100", size));
        assert!(qualifier_score("scale-100", size) > qualifier_score("scale-200_contrast-black", size));
    }
}
