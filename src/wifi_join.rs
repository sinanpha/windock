//! Joining a Wi-Fi network from the panel, with a typed password when Windows does not have one.
//! A new network is tried with a temporary profile and only saved once it worked, so a mistyped
//! password leaves nothing behind.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{GUID, HSTRING, PCWSTR, PWSTR};
use windows::Win32::NetworkManagement::WiFi::*;

use crate::controls::Wlan;

const PATIENCE: Duration = Duration::from_secs(15);

/// What a network wants to know from someone who joins it.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Key {
    /// Nothing; the name is what Windows calls its way of authentication.
    None(&'static str, &'static str),
    /// A password: authentication and encryption.
    Password(&'static str, &'static str),
    /// A user name, a certificate, WEP…: Windows' own list asks for it.
    #[default]
    Other,
}

impl Key {
    /// What people call it.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::Password("WPAPSK", _) => Some("WPA"),
            Self::Password("WPA2PSK", _) => Some("WPA2"),
            Self::Password(..) => Some("WPA3"),
            _ => None,
        }
    }

    pub fn of(auth: DOT11_AUTH_ALGORITHM, cipher: DOT11_CIPHER_ALGORITHM) -> Self {
        let kind = if cipher == DOT11_CIPHER_ALGO_TKIP { "TKIP" } else { "AES" };
        match auth {
            DOT11_AUTH_ALGO_80211_OPEN if cipher == DOT11_CIPHER_ALGO_NONE => Self::None("open", "none"),
            DOT11_AUTH_ALGO_OWE => Self::None("OWE", "AES"),
            DOT11_AUTH_ALGO_WPA_PSK => Self::Password("WPAPSK", kind),
            DOT11_AUTH_ALGO_RSNA_PSK => Self::Password("WPA2PSK", kind),
            DOT11_AUTH_ALGO_WPA3_SAE => Self::Password("WPA3SAE", "AES"),
            _ => Self::Other,
        }
    }
}

/// A password: not in logs, and wiped from memory when it is dropped.
#[derive(Clone, PartialEq, Default)]
pub struct Secret(String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("…")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn wipe(s: &mut String) {
    // (zeros are valid text)
    for b in unsafe { s.as_bytes_mut() } {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    s.clear();
}

impl Secret {
    const MOST: usize = 64;

    pub fn text(&self) -> &str {
        &self.0
    }

    /// False: Wi-Fi passwords do not have this character (or it is too long).
    pub fn push(&mut self, c: char) -> bool {
        let ok = matches!(c, ' '..='~') && self.0.len() < Self::MOST;
        if ok {
            // (a growing text would leave copies of itself behind)
            if self.0.capacity() < Self::MOST {
                self.0.reserve_exact(Self::MOST);
            }
            self.0.push(c);
        }
        ok
    }

    pub fn pop(&mut self) {
        self.0.pop();
    }

    pub fn clear(&mut self) {
        wipe(&mut self.0);
    }

    fn is_hex_key(&self) -> bool {
        self.0.len() == 64 && self.0.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// 8 to 63 characters, or the key itself as 64 hex digits.
    pub fn is_whole(&self) -> bool {
        (8..64).contains(&self.0.len()) || self.is_hex_key()
    }
}

/// A click on a network. `with` is only needed for one that Windows does not know.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Joining {
    pub ssid: String,
    /// What Windows calls a network it knows.
    pub profile: String,
    /// It does not tell its name to everyone.
    pub hidden: bool,
    pub with: Option<(Key, Secret)>,
    /// Which click it was, to tell what became of it.
    pub n: u32,
}

fn escaped(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// What Windows keeps about a network. None: the panel cannot join it.
fn profile(ssid: &str, key: Key, password: &Secret, hidden: bool) -> Option<Secret> {
    let (auth, cipher, shared) = match key {
        Key::None(auth, cipher) => (auth, cipher, String::new()),
        Key::Password(auth, cipher) if password.is_whole() => {
            let kind = if password.is_hex_key() { "networkKey" } else { "passPhrase" };
            let mut text = escaped(password.text());
            let shared = format!("<sharedKey><keyType>{kind}</keyType><protected>false</protected><keyMaterial>{text}</keyMaterial></sharedKey>");
            wipe(&mut text);
            (auth, cipher, shared)
        }
        _ => return None,
    };
    // the routers that offer WPA2 and WPA3 at once
    let both = if auth == "WPA3SAE" { r#"<transitionMode xmlns="http://www.microsoft.com/networking/WLAN/profile/v4">true</transitionMode>"# } else { "" };
    let hex: String = ssid.bytes().map(|b| format!("{b:02X}")).collect();
    let name = escaped(ssid);
    // (networks without a password are not joined unasked later)
    let mode = if matches!(key, Key::None(..)) { "manual" } else { "auto" };
    let quiet = if hidden { "<nonBroadcast>true</nonBroadcast>" } else { "" };
    let mut shared = shared;
    let xml = format!(
        r#"<?xml version="1.0"?><WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1"><name>{name}</name><SSIDConfig><SSID><hex>{hex}</hex><name>{name}</name></SSID>{quiet}</SSIDConfig><connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security><authEncryption><authentication>{auth}</authentication><encryption>{cipher}</encryption><useOneX>false</useOneX>{both}</authEncryption>{shared}</security></MSM></WLANProfile>"#
    );
    wipe(&mut shared);
    Some(Secret(xml))
}

const BY_ITSELF: [&str; 2] = ["<connectionMode>manual</connectionMode>", "<connectionMode>auto</connectionMode>"];

/// Whether Windows joins a network of this profile by itself.
fn is_auto(xml: &str) -> Option<bool> {
    [false, true].into_iter().find(|on| xml.contains(BY_ITSELF[*on as usize]))
}

fn with_auto(xml: &str, on: bool) -> Option<String> {
    let is = is_auto(xml)?;
    Some(xml.replacen(BY_ITSELF[is as usize], BY_ITSELF[on as usize], 1))
}

/// A saved profile (its password stays encrypted) and its flags.
fn saved(wlan: &Wlan, id: &GUID, name: &str) -> Option<(String, u32)> {
    let (mut text, mut flags) = (PWSTR::null(), 0);
    let e = unsafe { WlanGetProfile(wlan.0, id, &HSTRING::from(name), None, &mut text, Some(&mut flags), None) };
    if e != 0 || text.is_null() {
        return None;
    }
    let xml = unsafe { text.to_string() }.ok();
    unsafe { WlanFreeMemory(text.0 as *const _) };
    Some((xml?, flags))
}

/// Whether Windows joins this known network by itself. None: that is not ours to change.
pub fn auto(wlan: &Wlan, id: &GUID, name: &str) -> Option<bool> {
    let (xml, flags) = saved(wlan, id, name)?;
    if flags & WLAN_PROFILE_GROUP_POLICY != 0 { None } else { is_auto(&xml) }
}

pub fn set_auto(name: &str, on: bool) -> Option<()> {
    let wlan = Wlan::open()?;
    let id = wlan.adapter()?;
    let (xml, flags) = saved(&wlan, &id, name)?;
    let xml = HSTRING::from(with_auto(&xml, on)?);
    let mut why = 0;
    // (for everyone or only for this user, as it was)
    (unsafe { WlanSetProfile(wlan.0, &id, flags & WLAN_PROFILE_USER, &xml, PCWSTR::null(), true, None, &mut why) } == 0).then_some(())
}

/// Windows leaves the network too when it is the one in use.
pub fn forget(name: &str) -> Option<()> {
    let wlan = Wlan::open()?;
    let id = wlan.adapter()?;
    (unsafe { WlanDeleteProfile(wlan.0, &id, &HSTRING::from(name), None) } == 0).then_some(())
}

/// The last network Windows finished joining, and why it did not work (0: it did).
static END: Mutex<Option<(Vec<u8>, u32)>> = Mutex::new(None);

unsafe extern "system" fn told(data: *mut L2_NOTIFICATION_DATA, _: *mut core::ffi::c_void) {
    let Some(d) = data.as_ref() else { return };
    let ends = [wlan_notification_acm_connection_complete.0 as u32, wlan_notification_acm_connection_attempt_fail.0 as u32];
    let enough = d.dwDataSize as usize >= std::mem::offset_of!(WLAN_CONNECTION_NOTIFICATION_DATA, strProfileXml);
    if d.NotificationSource != WLAN_NOTIFICATION_SOURCE_ACM || !ends.contains(&d.NotificationCode) || !enough || d.pData.is_null() {
        return;
    }
    let c = d.pData as *const WLAN_CONNECTION_NOTIFICATION_DATA;
    let ssid = std::ptr::addr_of!((*c).dot11Ssid).read_unaligned();
    let why = std::ptr::addr_of!((*c).wlanReasonCode).read_unaligned();
    let failed = d.NotificationCode == ends[1];
    let len = (ssid.uSSIDLength as usize).min(ssid.ucSSID.len());
    if let Ok(mut end) = END.lock() {
        *end = Some((ssid.ucSSID[..len].to_vec(), if failed { why.max(1) } else { why }));
    }
}

/// One try to join a network. Windows is listened to until it is dropped.
pub struct Attempt {
    wlan: Wlan,
    id: GUID,
    ssid: String,
    /// To be saved once it worked.
    new: Option<Secret>,
    since: Instant,
    pub n: u32,
}

impl Attempt {
    pub fn start(j: Joining) -> Option<Self> {
        let wlan = Wlan::open()?;
        let id = wlan.adapter()?;
        let new = match &j.with {
            Some((key, password)) => Some(profile(&j.ssid, *key, password, j.hidden)?),
            None => None,
        };
        *END.lock().ok()? = None;
        unsafe { WlanRegisterNotification(wlan.0, WLAN_NOTIFICATION_SOURCE_ACM, false, Some(told), None, None, None) };
        let what = HSTRING::from(new.as_ref().map_or(j.profile.as_str(), |x| x.text()));
        let p = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: if new.is_some() { wlan_connection_mode_temporary_profile } else { wlan_connection_mode_profile },
            strProfile: PCWSTR(what.as_ptr()),
            dot11BssType: dot11_BSS_type_infrastructure,
            ..Default::default()
        };
        let ok = unsafe { WlanConnect(wlan.0, &id, &p, None) } == 0;
        ok.then(|| Self { wlan, id, ssid: j.ssid, new, since: Instant::now(), n: j.n })
    }

    /// Whether it worked, once that is known. Saves a new network that did.
    pub fn end(&self) -> Option<bool> {
        let end = END.lock().ok()?.take_if(|e| e.0 == self.ssid.as_bytes()).map(|e| e.1 == 0);
        if end == Some(true) {
            if let Some(xml) = &self.new {
                if !save(&self.wlan, &self.id, xml.text(), true) {
                    crate::log::write("panel: saving the network failed");
                }
            }
        }
        end.or((self.since.elapsed() > PATIENCE).then_some(false))
    }
}

/// For everyone on this PC like Windows does it, or for this user where that is not allowed.
fn save(wlan: &Wlan, id: &GUID, xml: &str, over: bool) -> bool {
    let xml = HSTRING::from(xml);
    let mut why = 0;
    [0, WLAN_PROFILE_USER].iter().any(|flags| unsafe { WlanSetProfile(wlan.0, id, *flags, &xml, PCWSTR::null(), over, None, &mut why) } == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(s: &str) -> Secret {
        let mut p = Secret::default();
        assert!(s.chars().all(|c| p.push(c)));
        p
    }

    #[test]
    fn a_password_has_at_least_8_plain_characters() {
        assert!(!secret("1234567").is_whole());
        assert!(secret("12345678").is_whole());
        assert!(secret(&"a".repeat(63)).is_whole());
        // 64 characters are the key itself
        assert!(secret(&"a".repeat(64)).is_whole());
        assert!(!secret(&"x".repeat(64)).is_whole());
        let mut p = secret(&"a".repeat(64));
        assert!(!p.push('a'));
        // what a Vietnamese input method makes of "uw"
        assert!(!Secret::default().push('ư'));
    }

    #[test]
    fn a_password_does_not_show_in_logs() {
        let j = Joining { ssid: "home".into(), with: Some((Key::Password("WPA2PSK", "AES"), secret("hunter2hunter2"))), n: 1, ..Default::default() };
        assert!(!format!("{j:?}").contains("hunter2"));
    }

    #[test]
    fn a_profile_carries_name_and_password_safely() {
        let p = profile("Tom & <Jerry>", Key::Password("WPA2PSK", "AES"), &secret("a<b>&\"c'd"), false).unwrap();
        let xml = p.text();
        assert!(xml.contains("<name>Tom &amp; &lt;Jerry&gt;</name>"));
        assert!(xml.contains("<keyMaterial>a&lt;b&gt;&amp;&quot;c&apos;d</keyMaterial>"));
        assert!(xml.contains("<hex>546F6D2026203C4A657272793E</hex>"));
        assert!(profile("x", Key::Password("WPA2PSK", "AES"), &secret("short"), false).is_none());
        assert!(profile("x", Key::Other, &secret("long enough"), false).is_none());
        assert!(!profile("x", Key::None("open", "none"), &Secret::default(), false).unwrap().text().contains("sharedKey"));
    }

    #[test]
    fn a_hidden_network_is_looked_for_by_name() {
        let key = Key::Password("WPA2PSK", "AES");
        let tag = "<nonBroadcast>true</nonBroadcast></SSIDConfig>";
        assert!(profile("x", key, &secret("12345678"), true).unwrap().text().contains(tag));
        assert!(!profile("x", key, &secret("12345678"), false).unwrap().text().contains("nonBroadcast"));
    }

    #[test]
    fn joining_by_itself_is_switched_in_the_profile() {
        let p = profile("x", Key::Password("WPA2PSK", "AES"), &secret("12345678"), false).unwrap();
        let (is, off) = (p.text(), with_auto(p.text(), false).unwrap());
        assert_eq!((is_auto(is), is_auto(&off)), (Some(true), Some(false)));
        assert_eq!(with_auto(&off, true).unwrap(), is);
        assert_eq!((is_auto("<a/>"), with_auto("<a/>", true)), (None, None));
    }

    #[test]
    fn only_networks_with_a_plain_password_are_asked_for_one() {
        let of = |a, c| Key::of(a, c);
        assert_eq!(of(DOT11_AUTH_ALGO_RSNA_PSK, DOT11_CIPHER_ALGO_CCMP), Key::Password("WPA2PSK", "AES"));
        assert_eq!(of(DOT11_AUTH_ALGO_WPA_PSK, DOT11_CIPHER_ALGO_TKIP), Key::Password("WPAPSK", "TKIP"));
        assert_eq!(of(DOT11_AUTH_ALGO_80211_OPEN, DOT11_CIPHER_ALGO_NONE), Key::None("open", "none"));
        assert_eq!(of(DOT11_AUTH_ALGO_80211_OPEN, DOT11_CIPHER_ALGO_WEP), Key::Other);
        assert_eq!(of(DOT11_AUTH_ALGO_RSNA, DOT11_CIPHER_ALGO_CCMP), Key::Other);
    }

    /// By hand: Windows takes the profiles this makes, for a network that does not exist. They are
    /// removed right away; nothing is joined.
    #[test]
    #[ignore]
    fn windows_takes_the_profiles() {
        let wlan = Wlan::open().unwrap();
        let id = wlan.adapter().unwrap();
        let name = "Glasspier test & 'none'";
        for key in [Key::Password("WPAPSK", "TKIP"), Key::Password("WPA2PSK", "AES"), Key::Password("WPA3SAE", "AES"), Key::None("open", "none"), Key::None("OWE", "AES")] {
            let p = profile(name, key, &secret("a<b>&\"c'd e"), false).unwrap();
            // (never over one that is there; not joined by itself, there is no such network)
            let saved = save(&wlan, &id, p.text(), false);
            let was = auto(&wlan, &id, name);
            let turned = was.map(|on| (set_auto(name, !on), auto(&wlan, &id, name) == Some(!on)));
            let gone = forget(name).is_some();
            println!("{key:?}: saved {saved}, by itself {was:?}, turned {turned:?}, removed {gone}");
            assert!(saved && gone && turned == Some((Some(()), true)));
            assert_eq!(auto(&wlan, &id, name), None, "nothing is left of it");
        }
    }
}
