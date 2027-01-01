//! Chromium-based browsers (Chrome, Edge, Brave): one dock icon per profile, like the
//! Windows taskbar does.
//!
//! Each profile window carries its own AppUserModelID: the default profile uses the
//! browser's base id ("Chrome"), the others "<base>.UserData.<ProfileDirWithoutSpaces>"
//! (e.g. "Chrome.UserData.Profile8"). Profile names and avatars live in "User Data".

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Deserialize;
use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Chrome,
    Edge,
    Brave,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// Folder name inside "User Data", e.g. "Default" or "Profile 8".
    pub dir: String,
    /// Name the user gave the profile, e.g. "Nam".
    pub name: String,
}

#[derive(Clone)]
struct CachedProfiles {
    modified: Option<SystemTime>,
    len: u64,
    profiles: Vec<Profile>,
}

static PROFILE_CACHE: Mutex<[Option<CachedProfiles>; 3]> = Mutex::new([None, None, None]);

impl Kind {
    fn cache_slot(self) -> usize {
        match self {
            Kind::Chrome => 0,
            Kind::Edge => 1,
            Kind::Brave => 2,
        }
    }

    pub fn from_exe(exe: &str) -> Option<Kind> {
        let f = Path::new(exe).file_name()?.to_string_lossy().to_lowercase();
        match f.as_str() {
            "chrome.exe" => Some(Kind::Chrome),
            "msedge.exe" => Some(Kind::Edge),
            "brave.exe" => Some(Kind::Brave),
            _ => None,
        }
    }

    pub fn base_aumid(self) -> &'static str {
        match self {
            Kind::Chrome => "Chrome",
            Kind::Edge => "MSEdge",
            Kind::Brave => "Brave",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Chrome => "Chrome",
            Kind::Edge => "Edge",
            Kind::Brave => "Brave",
        }
    }

    fn user_data(self) -> PathBuf {
        let base = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default());
        match self {
            Kind::Chrome => base.join(r"Google\Chrome\User Data"),
            Kind::Edge => base.join(r"Microsoft\Edge\User Data"),
            Kind::Brave => base.join(r"BraveSoftware\Brave-Browser\User Data"),
        }
    }

    fn icon_file(self) -> &'static str {
        match self {
            Kind::Chrome => "Google Profile.ico",
            Kind::Edge => "Edge Profile.ico",
            Kind::Brave => "Brave Profile.ico",
        }
    }

    /// All profiles, in the order the browser shows them (cached by `Local State` mtime + length).
    pub fn profiles(self) -> Vec<Profile> {
        let path = self.user_data().join("Local State");
        let slot = self.cache_slot();
        let meta = std::fs::metadata(&path).ok();
        let sig = meta.as_ref().map(|m| (m.modified().ok(), m.len()));
        if let Ok(cache) = PROFILE_CACHE.lock() {
            if let Some(entry) = &cache[slot] {
                if let Some((modified, len)) = sig {
                    if entry.modified == modified && entry.len == len {
                        return entry.profiles.clone();
                    }
                }
            }
        }
        let Some((modified, len)) = sig else {
            if let Ok(mut cache) = PROFILE_CACHE.lock() {
                cache[slot] = None;
            }
            return vec![];
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            // Browser may transiently lock Local State while saving; keep last known profiles.
            if let Ok(cache) = PROFILE_CACHE.lock() {
                if let Some(entry) = &cache[slot] {
                    return entry.profiles.clone();
                }
            }
            return vec![];
        };
        let profiles = parse_profiles(&text);
        if let Ok(mut cache) = PROFILE_CACHE.lock() {
            cache[slot] = Some(CachedProfiles { modified, len, profiles: profiles.clone() });
        }
        profiles
    }

    pub fn profile_aumid(self, dir: &str) -> String {
        profile_aumid(self.base_aumid(), dir)
    }

    /// The avatar-badged browser icon the browser writes for each profile.
    pub fn profile_icon(self, dir: &str) -> Option<String> {
        let p = self.user_data().join(dir).join(self.icon_file());
        p.exists().then(|| p.to_string_lossy().into_owned())
    }

    pub fn display_name(self, p: &Profile) -> String {
        format!("{} - {}", p.name, self.label())
    }

    pub fn launch_args(dir: &str) -> String {
        format!("--profile-directory=\"{dir}\"")
    }
}

/// "Default" -> base id; "Profile 8" -> "<base>.UserData.Profile8".
pub fn profile_aumid(base: &str, dir: &str) -> String {
    if dir.eq_ignore_ascii_case("Default") {
        base.to_string()
    } else {
        format!("{base}.UserData.{}", dir.replace(' ', ""))
    }
}

/// Inverse of [`profile_aumid`]: the profile folder name with spaces removed.
/// Returns None for ids that are not profile windows (e.g. installed web apps "Chrome._crx_…").
pub fn profile_key_from_aumid(base: &str, aumid: &str) -> Option<String> {
    if aumid.eq_ignore_ascii_case(base) {
        return Some("Default".into());
    }
    let prefix = format!("{base}.UserData.");
    // (`split_at_checked`: another app's id may have an accented letter at that place)
    let (head, dir) = aumid.split_at_checked(prefix.len())?;
    (!dir.is_empty() && head.eq_ignore_ascii_case(&prefix)).then(|| dir.to_string())
}

#[derive(Deserialize)]
struct LocalState {
    #[serde(default)]
    profile: LocalStateProfile,
}

#[derive(Default, Deserialize)]
struct LocalStateProfile {
    #[serde(default)]
    info_cache: HashMap<String, ProfileInfo>,
    #[serde(default)]
    profiles_order: Vec<String>,
}

#[derive(Deserialize)]
struct ProfileInfo {
    name: Option<String>,
}

fn parse_profiles(local_state: &str) -> Vec<Profile> {
    let Ok(v) = serde_json::from_str::<LocalState>(local_state) else { return vec![] };
    let LocalStateProfile { info_cache, profiles_order } = v.profile;
    let mut out: Vec<Profile> = info_cache
        .into_iter()
        .map(|(dir, info)| Profile {
            name: info.name.unwrap_or_else(|| dir.clone()),
            dir,
        })
        .collect();
    out.sort_by_key(|p| (profiles_order.iter().position(|d| d == &p.dir).unwrap_or(usize::MAX), p.dir.clone()));
    out
}

// ---------------------------------------------------------------- shortcuts

const PKEY_AUMID: windows::Win32::Foundation::PROPERTYKEY = windows::Win32::Foundation::PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

pub fn pins_dir() -> PathBuf {
    crate::config::dir().join("Pins")
}

fn safe_file_name(s: &str) -> String {
    s.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect()
}

/// Write `<name>.lnk` in Glasspier's Pins folder: `exe args`, with the given icon and
/// AppUserModelID (so the dock can match the profile's windows to it). Returns its path.
pub fn create_shortcut(name: &str, exe: &str, args: &str, icon: Option<&str>, aumid: &str) -> Option<String> {
    let dir = pins_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.lnk", safe_file_name(name)));
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.SetPath(&HSTRING::from(exe)).ok()?;
        link.SetArguments(&HSTRING::from(args)).ok()?;
        if let Some(dir) = Path::new(exe).parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()));
        }
        if let Some(i) = icon {
            let (file, index) = crate::icons::icon_resource(i).unwrap_or((i, 0));
            let _ = link.SetIconLocation(&HSTRING::from(file), index);
        }
        let _ = link.SetDescription(&HSTRING::from(name));
        let store: IPropertyStore = link.cast().ok()?;
        let s = SHStrDupW(&HSTRING::from(aumid)).ok()?;
        let mut pv = PROPVARIANT::default();
        (*pv.Anonymous.Anonymous).vt = VT_LPWSTR;
        (*pv.Anonymous.Anonymous).Anonymous.pwszVal = s;
        let r = store.SetValue(&PKEY_AUMID, &pv).and_then(|_| store.Commit());
        let _ = PropVariantClear(&mut pv);
        r.ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Save(&HSTRING::from(path.as_os_str()), true).ok()?;
    }
    Some(path.to_string_lossy().into_owned())
}

/// Remove a shortcut Glasspier created itself (never touches the user's own shortcuts).
pub fn delete_own_shortcut(path: &str) {
    let p = Path::new(path);
    if p.parent().map(|d| d == pins_dir()).unwrap_or(false) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_aumid_with_accented_letters_is_no_profile_and_no_crash() {
        // the prefix "Chrome.UserData." ends inside the three bytes of the last letter
        assert_eq!(profile_key_from_aumid("Chrome", "Chrome.UserDataả"), None);
        assert_eq!(profile_key_from_aumid("Chrome", "Trình duyệt của tôi"), None);
    }

    #[test]
    fn aumid_round_trip() {
        assert_eq!(profile_aumid("Chrome", "Default"), "Chrome");
        assert_eq!(profile_aumid("Chrome", "Profile 8"), "Chrome.UserData.Profile8");
        assert_eq!(profile_key_from_aumid("Chrome", "Chrome").as_deref(), Some("Default"));
        assert_eq!(profile_key_from_aumid("Chrome", "Chrome.UserData.Profile8").as_deref(), Some("Profile8"));
        assert_eq!(profile_key_from_aumid("Chrome", "Chrome._crx_agimnkijcamfeangaknmldooml"), None);
        assert_eq!(profile_key_from_aumid("Chrome", "MSEdge"), None);
    }

    #[test]
    fn parses_local_state() {
        let js = r#"{"variations_seed":"huge_ignored_blob","metrics":{"client_id":123},"profile":{"info_cache":{"Default":{"name":"Nam","extra":[1,2,3]},"Profile 8":{"name":"Alpha"},"Profile 9":{"name":"Xiom"}},
                     "profiles_order":["Profile 9","Default","Profile 8"]}}"#;
        let p = parse_profiles(js);
        let names: Vec<&str> = p.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Xiom", "Nam", "Alpha"]);
        assert_eq!(p[2].dir, "Profile 8");
    }

    #[test]
    fn detects_browser_exe() {
        assert_eq!(Kind::from_exe(r"C:\Program Files\Google\Chrome\Application\chrome.exe"), Some(Kind::Chrome));
        assert_eq!(Kind::from_exe(r"C:\x\chrome_proxy.exe"), None);
        assert_eq!(Kind::from_exe(r"C:\x\MSEDGE.EXE"), Some(Kind::Edge));
    }
}
