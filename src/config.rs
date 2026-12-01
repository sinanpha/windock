//! User configuration stored in %APPDATA%\WinDock\config.toml

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Ẩn taskbar gốc của Windows khi WinDock chạy (được khôi phục khi thoát).
    pub hide_taskbar: bool,
    /// Đưa các icon khay hệ thống (system tray) lên menu bar trên cùng.
    pub tray_host: bool,
    /// Kích thước icon dock (px logic, chưa nhân DPI).
    pub icon_size: f32,
    /// Tỉ lệ vẽ icon bên trong mỗi ô dock (0.65 - 1.00, giữ nguyên kích thước thanh Dock).
    pub icon_scale: f32,
    /// Thùng rác ở cuối dock.
    pub trash_button: bool,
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
    /// Định dạng ngày (GetDateFormatEx), ví dụ "ddd d MMM".
    pub date_format: String,
    /// Định dạng giờ (GetTimeFormatEx); để trống = theo hệ thống.
    pub time_format: String,
    /// Ẩn icon khay của các tiến trình này (tên exe, ví dụ "onedrive.exe").
    pub tray_hidden: Vec<String>,
    /// Đưa icon khay của các tiến trình này vào ngăn thu gọn (⌄) trên Menu bar.
    pub tray_overflow: Vec<String>,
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
            date_format: "ddd d MMM".into(),
            time_format: String::new(),
            tray_hidden: vec![],
            tray_overflow: vec![],
            pinned: vec![],
        }
    }
}

pub fn dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("WinDock")
}

pub fn path() -> PathBuf {
    dir().join("config.toml")
}

pub fn load() -> Config {
    let p = path();
    if let Ok(s) = std::fs::read_to_string(&p) {
        match toml::from_str::<Config>(&s) {
            Ok(c) => return c,
            Err(e) => eprintln!("config.toml lỗi, dùng mặc định: {e}"),
        }
        return Config::default();
    }
    let mut c = Config::default();
    c.pinned = default_pins();
    save(&c);
    c
}

pub fn save(c: &Config) {
    let _ = std::fs::create_dir_all(dir());
    if let Ok(s) = toml::to_string_pretty(c) {
        crate::util::atomic_write(&path(), &s);
    }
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
