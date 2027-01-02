//! User configuration stored in %APPDATA%\Glasspier\config.toml

use crate::i18n::{tr, trf};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Ẩn taskbar gốc của Windows khi Glasspier chạy (được khôi phục khi thoát).
    pub hide_taskbar: bool,
    /// Đưa các icon khay hệ thống (system tray) lên menu bar trên cùng.
    pub tray_host: bool,
    /// Kích thước icon dock (px logic, chưa nhân DPI).
    pub icon_size: f32,
    /// Tỉ lệ vẽ icon bên trong mỗi ô dock (0.65 - 1.00, giữ nguyên kích thước thanh Dock).
    pub icon_scale: f32,
    /// Thùng rác ở cuối dock.
    pub trash_button: bool,
    /// Nút Màn hình nền ở cuối dock (trước Thùng rác): bấm để hiện desktop, bấm lại để khôi phục.
    pub desktop_button: bool,
    /// Nút Start (logo Windows) ở đầu dock.
    pub start_button: bool,
    /// Khoảng cách giữa các icon dock (px logic).
    pub icon_gap: f32,
    /// Hệ số phóng to khi rê chuột (1.0 = tắt).
    pub magnification: f32,
    /// Giữ chỗ trên màn hình cho dock & menu bar để cửa sổ phóng to không đè lên.
    pub reserve_space: bool,
    /// Giữ File Explorer chỉ 1 cửa sổ duy nhất: tự động gộp cửa sổ mới mở thành tab mới.
    pub explorer_single_window: bool,
    /// Hiện dock và menu bar trên mọi màn hình (không chỉ màn hình chính).
    pub all_monitors: bool,
    /// Với nhiều màn hình: dock nào cũng hiện app của mọi màn hình (mặc định: chỉ app có cửa sổ trên màn hình đó).
    pub dock_all_windows: bool,
    /// Hiện các app đang chạy nhưng không được ghim.
    pub show_running: bool,
    /// Rê chuột lên icon để xem trước các cửa sổ của app.
    pub window_previews: bool,
    /// Độ đậm nền dock (0-255).
    pub dock_opacity: u8,
    /// Chiều cao menu bar (px logic).
    pub menubar_height: f32,
    /// Độ đậm nền menu bar (0-255).
    pub menubar_opacity: u8,
    /// Bấm nút trạng thái, Wi-Fi, pin, đồng hồ thì mở bảng kiểu macOS thay cho bảng của Windows.
    pub mac_panels: bool,
    /// Các nút tròn trong bảng điều khiển kiểu macOS, theo thứ tự.
    pub panel_tiles: Vec<String>,
    /// Ngôn ngữ giao diện: "en" (mặc định), "vi", "zh", "ko", hoặc "auto" (theo Windows).
    pub language: String,
    /// Định dạng ngày (GetDateFormatEx), ví dụ "ddd d MMM".
    pub date_format: String,
    /// Định dạng giờ (GetTimeFormatEx); để trống = theo hệ thống.
    pub time_format: String,
    /// Ẩn icon khay của các tiến trình này (tên exe, ví dụ "onedrive.exe").
    pub tray_hidden: Vec<String>,
    /// Đưa icon khay của các tiến trình này vào ngăn thu gọn (⌄) trên Menu bar.
    pub tray_overflow: Vec<String>,
    /// Kích thước icon khay trên Menu bar (px logic, chưa nhân DPI).
    pub tray_icon_size: f32,
    /// Thứ tự icon khay trên Menu bar, từ trái sang phải (tên exe; kéo icon để đổi).
    pub tray_order: Vec<String>,
    /// Danh sách app ghim trên dock: đường dẫn .lnk / .exe / shell:AppsFolder\<AUMID>.
    pub pinned: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            hide_taskbar: true,
            tray_host: true,
            icon_size: 48.0,
            icon_scale: 0.84,
            trash_button: true,
            desktop_button: true,
            start_button: true,
            icon_gap: 12.0,
            magnification: 1.75,
            reserve_space: true,
            explorer_single_window: false,
            all_monitors: true,
            dock_all_windows: false,
            show_running: true,
            window_previews: true,
            dock_opacity: 175,
            menubar_height: 28.0,
            menubar_opacity: 185,
            mac_panels: true,
            panel_tiles: ["dark", "night", "airplane", "captions", "access", "studio"].map(String::from).to_vec(),
            language: "en".into(),
            date_format: "ddd d MMM".into(),
            time_format: String::new(),
            tray_hidden: vec![],
            tray_overflow: vec![],
            tray_icon_size: 14.0,
            tray_order: vec![],
            pinned: vec![],
        }
    }
}

fn roaming(name: &str) -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join(name)
}

/// The folder of the settings. WinDock's while they could not be copied to ours (see
/// `take_over_from_windock`): the user then still has them, and the next start tries again.
pub fn dir() -> PathBuf {
    if cfg!(test) {
        // (one for each test, never the user's)
        if let Some(dir) = std::env::var_os("GLASSPIER_TEST_DIR") {
            return dir.into(); // (see `util::tests::alone`)
        }
        return std::env::temp_dir().join(format!("glasspier-test-{}-{:?}", std::process::id(), std::thread::current().id()));
    }
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let (old, new) = (roaming("WinDock"), roaming("Glasspier"));
        if old.exists() && !new.exists() { old } else { new }
    })
    .clone()
}

/// Before anything asks for `dir`. Returns what the journal should say, if anything.
pub fn take_over_from_windock() -> Option<String> {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    match crate::moved::settings(&roaming("WinDock"), &roaming("Glasspier"), &exe) {
        Ok(true) => Some("settings of WinDock taken over".into()),
        Ok(false) => None,
        Err(e) => Some(format!("settings of WinDock not copied: {}", e.kind())),
    }
}

pub fn path() -> PathBuf {
    dir().join("config.toml")
}

/// What this run knows besides the file.
struct Known {
    /// The settings as last read or written. They stay in use while the file cannot be read.
    last: Option<Config>,
    /// What the user changed since and could not be written yet: the settings before and after it.
    unsaved: Option<(Config, Config)>,
    /// `config.toml` exists but could not be read or parsed: saving is then refused, so a typo or a
    /// file locked by antivirus / OneDrive never gets overwritten with the defaults (that used to
    /// wipe the user's pinned apps).
    broken: bool,
    /// Glasspier started without the file, with the defaults.
    blind: bool,
}

impl Known {
    const NOTHING: Known = Known { last: None, unsaved: None, broken: false, blind: false };

    /// The file cannot be read now: what to go on with.
    fn without_file(&mut self) -> Config {
        self.broken = true;
        self.blind |= self.last.is_none();
        crate::host::try_settings_again();
        match (&self.unsaved, &self.last) {
            (Some((_, after)), _) => after.clone(),
            (None, Some(c)) => c.clone(),
            (None, None) => Config::default(),
        }
    }
}

fn known() -> std::sync::MutexGuard<'static, Known> {
    use std::sync::Mutex;
    #[cfg(not(test))]
    let known = {
        static KNOWN: Mutex<Known> = Mutex::new(Known::NOTHING);
        &KNOWN
    };
    #[cfg(test)] // (each has its own file)
    let known = {
        thread_local!(static KNOWN: &'static Mutex<Known> = Box::leak(Box::new(Mutex::new(Known::NOTHING))));
        KNOWN.with(|k| *k)
    };
    known.lock().unwrap_or_else(|e| e.into_inner())
}

static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn load() -> Config {
    let p = path();
    let mut k = known();
    let mut c = match read_with_retry(&p) {
        Ok(bytes) => match parse(&bytes) {
            Ok(c) => c,
            Err(e) => {
                if !k.broken {
                    let _ = std::fs::copy(&p, dir().join("config.toml.bad"));
                }
                warn_once(&trf(
                    "File cấu hình có lỗi nên Glasspier tạm thời không dùng nó và sẽ không ghi đè file cho tới khi bạn sửa nó.\n\n{}\n\nLỗi: {}",
                    &[&p.display(), &e],
                ));
                return k.without_file();
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // First run: start from the apps pinned to the Windows taskbar.
            let mut c = Config::default();
            c.pinned = default_pins();
            write(&c);
            c
        }
        Err(e) => {
            // (held for a moment while Glasspier runs: nothing is lost, and it is tried again)
            if k.last.is_none() {
                warn_once(&trf(
                    "Không đọc được file cấu hình nên Glasspier tạm dùng cài đặt mặc định và sẽ không ghi đè file.\n\n{}\n\nLỗi: {}",
                    &[&p.display(), &e],
                ));
            }
            return k.without_file();
        }
    };
    k.broken = false;
    if let Some((before, after)) = k.unsaved.take() {
        let read = c.clone();
        c.take_changes(&before, &after);
        if !write(&c) {
            k.unsaved = Some((read, c.clone()));
        }
    }
    k.last = Some(c.clone());
    c
}

/// Read the file again after it could not be read or written. True: there is more to wait for.
pub fn try_again() -> bool {
    load();
    let k = known();
    k.broken || k.unsaved.is_some()
}

/// Whether Glasspier started with the defaults because the file could not be read.
pub fn started_without() -> bool {
    known().blind
}

/// A last try for what could not be written, before Glasspier ends.
pub fn flush() {
    if known().unsaved.is_some() {
        load();
    }
}

/// Antivirus and sync clients briefly lock files: retry a sharing violation a few times.
fn read_with_retry(p: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let mut last = None;
    for _ in 0..5 {
        match std::fs::read(p) {
            Ok(b) => return Ok(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(e),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("read failed")))
}

/// Parse the file's bytes, tolerating a UTF-8 BOM (Notepad) and stray non-UTF-8 bytes.
fn parse(bytes: &[u8]) -> Result<Config, toml::de::Error> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let text = String::from_utf8_lossy(bytes);
    // `write` has always put the pins last: without them the file is empty or its end is missing
    // (power lost, disk full), which is valid TOML too and would pass for the defaults.
    if !toml::from_str::<toml::Table>(&text)?.contains_key("pinned") {
        return Err(serde::de::Error::custom(tr("File trống hoặc bị mất phần cuối (không có mục pinned). Xóa file để bắt đầu lại từ đầu.")));
    }
    toml::from_str::<Config>(&text)
}

/// Tell the user once per run, without blocking the caller (config loads on the UI thread).
fn warn_once(msg: &str) {
    if cfg!(test) || WARNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let text: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    std::thread::spawn(move || unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND};
        MessageBoxW(None, windows::core::PCWSTR(text.as_ptr()), windows::core::w!("Glasspier"), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND);
    });
}

fn write(c: &Config) -> bool {
    let _ = std::fs::create_dir_all(dir());
    toml::to_string_pretty(c).is_ok_and(|s| crate::util::atomic_write(&path(), &s))
}

/// Load from disk, change one thing, save: each writer touches only its own field, so writers
/// holding older copies (Dock, Settings, tray) no longer revert each other's changes. Returns the
/// settings after it. What cannot be written now is, once the file can be read again.
pub fn update(f: impl FnOnce(&mut Config)) -> Config {
    let before = load();
    let mut after = before.clone();
    f(&mut after);
    let mut k = known();
    if !k.broken && write(&after) {
        k.unsaved = None;
        k.last = Some(after.clone());
    } else {
        let before = k.unsaved.take().map_or(before, |u| u.0);
        k.unsaved = Some((before, after.clone()));
        crate::host::try_settings_again();
    }
    after
}

impl Config {
    /// Take over what changed from `before` to `after`, and nothing else: those may be copies from
    /// before the file changed, or the defaults of a file that could not be read.
    pub fn take_changes(&mut self, before: &Config, after: &Config) {
        let table = |c: &Config| toml::Table::try_from(c).unwrap_or_default();
        let (mut own, before, after) = (table(self), table(before), table(after));
        let list = |v: Option<&toml::Value>| -> Option<Vec<String>> { v?.clone().try_into().ok() };
        for (name, new) in after {
            let old = before.get(&name);
            if old == Some(&new) {
                continue;
            }
            let new = match (list(old), list(Some(&new)), list(own.get(&name))) {
                (Some(old), Some(new), Some(now)) => toml::Value::from(merged(&old, &new, &now)),
                _ => new,
            };
            own.insert(name, new);
        }
        if let Ok(c) = own.try_into() {
            *self = c;
        }
    }
}

/// The list `now` with what was added, taken away or moved from `before` to `after`.
pub fn merged(before: &[String], after: &[String], now: &[String]) -> Vec<String> {
    let at = |l: &[String], s: &str| l.iter().position(|x| x.eq_ignore_ascii_case(s));
    let has = |l: &[String], s: &str| at(l, s).is_some();
    let mut out: Vec<String> = now.iter().filter(|s| has(after, s) || !has(before, s)).cloned().collect();
    // moved: those in `after` trade places among themselves
    let was: Vec<usize> = after.iter().filter_map(|s| at(before, s)).collect();
    if !was.is_sorted() || after.iter().any(|s| has(now, s) && !has(before, s)) {
        let places: Vec<usize> = (0..out.len()).filter(|&i| has(after, &out[i])).collect();
        let mut order: Vec<String> = places.iter().map(|&i| out[i].clone()).collect();
        order.sort_by_key(|s| at(after, s));
        for (i, s) in places.into_iter().zip(order) {
            out[i] = s;
        }
    }
    // added: next to the one it follows, else before the one it precedes
    for (i, s) in after.iter().enumerate().filter(|(_, s)| !has(before, s)) {
        if has(&out, s) {
            continue;
        }
        let behind = after[..i].iter().rev().find_map(|x| at(&out, x)).map(|p| p + 1);
        let place = behind.or_else(|| after[i + 1..].iter().find_map(|x| at(&out, x))).unwrap_or(out.len());
        out.insert(place, s.clone());
    }
    out
}

/// Import the apps currently pinned to the Windows taskbar.
fn default_pins() -> Vec<String> {
    let base = std::env::var("APPDATA").unwrap_or_default();
    let dir = PathBuf::from(base).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().map(|x| x.eq_ignore_ascii_case("lnk")).unwrap_or(false))
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| {
        let l = p.to_lowercase();
        // File Explorer first, like Finder on macOS
        (!l.ends_with("file explorer.lnk"), l)
    });
    v
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const THREE_PINS: &str = "icon_size = 64.0\nlanguage = \"vi\"\npinned = ['C:\\a.exe', 'C:\\b.exe', 'C:\\c.exe']\n";

    /// The settings file of this test (see `dir`), gone at its end.
    pub(crate) struct SettingsFile;

    impl SettingsFile {
        pub(crate) fn new(text: &str) -> Self {
            std::fs::create_dir_all(dir()).unwrap();
            let f = SettingsFile;
            f.write(text);
            f
        }
        pub(crate) fn write(&self, text: &str) {
            std::fs::write(path(), text).unwrap();
        }
        /// Nobody else can open it until this is dropped.
        pub(crate) fn lock(&self) -> std::fs::File {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(0).open(path()).unwrap()
        }
    }

    impl Drop for SettingsFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(dir());
        }
    }

    #[test]
    fn what_is_changed_while_the_file_is_held_is_saved_later() {
        let file = SettingsFile::new(THREE_PINS);
        load();
        let lock = file.lock();
        assert_eq!((load().icon_size, load().pinned.len()), (64.0, 3), "a reload goes on with what was read before");
        update(|c| c.menubar_height = 30.0);
        update(|c| c.pinned.swap(0, 2));
        assert_eq!(load().menubar_height, 30.0, "and with what was changed since");
        assert!(try_again(), "still held");
        drop(lock);
        file.write(&THREE_PINS.replace("vi", "ko")); // (by the user, say)
        assert!(!try_again());
        let c = parse(&std::fs::read(path()).unwrap()).unwrap();
        assert_eq!((c.menubar_height, c.icon_size, c.language.as_str()), (30.0, 64.0, "ko"));
        assert_eq!(c.pinned, [r"C:\c.exe", r"C:\b.exe", r"C:\a.exe"]);
        assert!(!started_without());
    }

    #[test]
    fn what_is_changed_while_the_file_can_only_be_read_is_saved_later() {
        use std::os::windows::fs::OpenOptionsExt;
        let _file = SettingsFile::new(THREE_PINS);
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(path()).unwrap();
        update(|c| c.icon_size = 32.0);
        assert!(try_again());
        assert_eq!(load().icon_size, 32.0);
        drop(lock);
        assert!(!try_again());
        let c = parse(&std::fs::read(path()).unwrap()).unwrap();
        assert_eq!((c.icon_size, c.language.as_str(), c.pinned.len()), (32.0, "vi", 3));
    }

    #[test]
    fn a_start_without_the_file_is_known_and_overwrites_nothing() {
        let file = SettingsFile::new("icon_size = ");
        assert_eq!(load().icon_size, Config::default().icon_size);
        update(|c| c.trash_button = false);
        assert!(try_again() && started_without());
        assert_eq!(std::fs::read_to_string(path()).unwrap(), "icon_size = ");
        file.write(THREE_PINS);
        flush();
        let c = parse(&std::fs::read(path()).unwrap()).unwrap();
        assert_eq!((c.trash_button, c.icon_size, c.pinned.len()), (false, 64.0, 3));
    }

    #[test]
    fn an_empty_or_cut_off_file_loses_no_settings() {
        let whole = toml::to_string_pretty(&parse(THREE_PINS.as_bytes()).unwrap()).unwrap();
        let before_pins = &whole[..whole.find("pinned = ").unwrap()];
        for cut in ["", "\u{feff}", "\r\n", "\0\0\0\0", "hide_taskbar = true\nicon_size = 6", before_pins, &whole[..whole.len() - 4]] {
            let file = SettingsFile::new(THREE_PINS);
            load();
            file.write(cut);
            let c = load();
            assert_eq!((c.icon_size, c.language.as_str(), c.pinned.len()), (64.0, "vi", 3), "{cut:?}: what was read before stays");
            update(|c| c.trash_button = false);
            assert_eq!(std::fs::read_to_string(path()).unwrap(), cut, "{cut:?}: not replaced by the defaults");
            file.write(THREE_PINS); // (brought back by the user, say)
            assert!(!try_again());
            assert_eq!((load().trash_button, load().pinned.len()), (false, 3), "{cut:?}");
        }
    }

    #[test]
    fn a_start_with_an_empty_file_is_known_and_overwrites_nothing() {
        let _file = SettingsFile::new("");
        load();
        update(|c| c.trash_button = false);
        assert!(try_again() && started_without());
        assert_eq!(std::fs::read(path()).unwrap(), b"");
    }

    #[test]
    fn the_first_run_makes_a_file_that_is_whole() {
        let file = SettingsFile::new("");
        std::fs::remove_file(path()).unwrap();
        load();
        assert!(!try_again() && !started_without());
        update(|c| c.pinned.clear());
        let text = std::fs::read_to_string(path()).unwrap();
        // (`parse` takes a file without it for one that was cut off)
        assert!(text.ends_with("\npinned = []\n"), "the pins come last: {text}");
        update(|c| c.icon_size = 32.0);
        assert_eq!((load().icon_size, try_again()), (32.0, false));
        drop(file);
    }

    #[test]
    fn changes_of_a_list_are_made_to_the_list_as_it_is_now() {
        let l = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let m = |before, after, now| merged(&l(before), &l(after), &l(now)).join(" ");
        // nobody else changed it
        for after in ["a b c", "c a b", "a c", "n a b c", "a n b c", "c n", ""] {
            assert_eq!(m("a b c", after, "a b c"), after);
        }
        // from the empty list of a file that could not be read
        assert_eq!(m("", "n", "a b c"), "a b c n");
        assert_eq!(m("", "B", "a b c"), "a b c");
        // another order was chosen, of some that are there
        assert_eq!(m("", "c a", "x a b c"), "x c b a");
        // changed elsewhere meanwhile: both changes stay
        assert_eq!(m("a b c", "a n b c", "c b a"), "c b a n");
        assert_eq!(m("a b c", "a c", "b d a c"), "d a c");
        assert_eq!(m("a b c", "b a c", "a c"), "a c", "one taken away elsewhere does not come back");
    }

    #[test]
    fn the_macos_panels_are_on_unless_they_were_switched_off() {
        assert!(toml::from_str::<Config>("").unwrap().mac_panels);
        assert!(!toml::from_str::<Config>("mac_panels = false").unwrap().mac_panels);
    }
}
