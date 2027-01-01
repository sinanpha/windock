//! User configuration stored in %APPDATA%\Glasspier\config.toml

use crate::i18n::trf;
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

/// Set while `config.toml` exists but could not be read or parsed: saving is then refused, so
/// a typo or a file locked by antivirus / OneDrive never gets overwritten with the defaults
/// (that used to wipe the user's pinned apps).
static BROKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn load() -> Config {
    use std::sync::atomic::Ordering;
    let p = path();
    match read_with_retry(&p) {
        Ok(bytes) => match parse(&bytes) {
            Ok(c) => {
                BROKEN.store(false, Ordering::SeqCst);
                c
            }
            Err(e) => {
                BROKEN.store(true, Ordering::SeqCst);
                let _ = std::fs::copy(&p, dir().join("config.toml.bad"));
                warn_once(&trf(
                    "File cấu hình có lỗi nên Glasspier tạm dùng cài đặt mặc định và sẽ không ghi đè file cho tới khi bạn sửa nó.\n\n{}\n\nLỗi: {}",
                    &[&p.display(), &e],
                ));
                Config::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // First run: start from the apps pinned to the Windows taskbar.
            BROKEN.store(false, Ordering::SeqCst);
            let mut c = Config::default();
            c.pinned = default_pins();
            save(&c);
            c
        }
        Err(e) => {
            BROKEN.store(true, Ordering::SeqCst);
            warn_once(&trf(
                "Không đọc được file cấu hình nên Glasspier tạm dùng cài đặt mặc định và sẽ không ghi đè file.\n\n{}\n\nLỗi: {}",
                &[&p.display(), &e],
            ));
            Config::default()
        }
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
    toml::from_str::<Config>(&String::from_utf8_lossy(bytes))
}

/// Tell the user once per run, without blocking the caller (config loads on the UI thread).
fn warn_once(msg: &str) {
    if WARNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let text: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    std::thread::spawn(move || unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND};
        MessageBoxW(None, windows::core::PCWSTR(text.as_ptr()), windows::core::w!("Glasspier"), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND);
    });
}

pub fn save(c: &Config) {
    if BROKEN.load(std::sync::atomic::Ordering::SeqCst) {
        return; // never replace a file we could not read (see BROKEN)
    }
    let _ = std::fs::create_dir_all(dir());
    if let Ok(s) = toml::to_string_pretty(c) {
        crate::util::atomic_write(&path(), &s);
    }
}

/// Load from disk, change one thing, save: each writer touches only its own field, so writers
/// holding older copies (Dock, Settings, tray) no longer revert each other's changes.
pub fn update(f: impl FnOnce(&mut Config)) {
    let mut c = load();
    f(&mut c);
    save(&c);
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
mod tests {
    use super::*;

    #[test]
    fn the_macos_panels_are_on_unless_they_were_switched_off() {
        assert!(toml::from_str::<Config>("").unwrap().mac_panels);
        assert!(!toml::from_str::<Config>("mac_panels = false").unwrap().mac_panels);
    }
}
