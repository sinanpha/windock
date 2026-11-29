//! The WinDock desktop application window ("WinDock").
//!
//! A pure-Rust `tiny-skia` 2-column Fluent-dark application window with a fixed left
//! sidebar (brand header, live Active/Standby status, 5 tabs, utility footer) and a
//! scrollable right content pane. Settings save immediately to `config.toml` and apply
//! live whenever WinDock is active (or persist safely for next activation while in Standby).

use std::cell::RefCell;
use std::rc::Rc;

use tiny_skia::Pixmap;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL,
    VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_NEXT, VK_PRIOR, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app_icon;
use crate::apps;
use crate::config::{self, Config};
use crate::elevation::{self, Autostart};
use crate::gfx::{self, Rgba};
use crate::host;
use crate::util::{self, DOCK_HWND, MENUBAR_HWND, WM_APP_REFRESH, WM_APP_RELOAD};

const T_APPLY: usize = 1;

// Fluent Dark palette
const SIDEBAR_BG: Rgba = [24, 24, 28, 255];
const CANVAS_BG: Rgba = [32, 32, 36, 255];
const CARD_BG: Rgba = [42, 42, 48, 255];
const CARD_BORDER: Rgba = [255, 255, 255, 18];
const DIVIDER: Rgba = [255, 255, 255, 14];
const TEXT: Rgba = [255, 255, 255, 255];
const DIM: Rgba = [255, 255, 255, 150];
const MUTED: Rgba = [255, 255, 255, 105];
const ACCENT: Rgba = [76, 194, 255, 255];
const GREEN: Rgba = [48, 209, 88, 255];
const CONTROL: Rgba = [255, 255, 255, 20];
const CONTROL_HOVER: Rgba = [255, 255, 255, 34];
const DANGER_HOVER: Rgba = [196, 43, 28, 210];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Overview,
    Dock,
    MenuBar,
    Pins,
    Displays,
}

impl Tab {
    const ALL: [Tab; 5] = [Tab::Overview, Tab::Dock, Tab::MenuBar, Tab::Pins, Tab::Displays];

    fn from_index(i: usize) -> Option<Tab> {
        Self::ALL.get(i).copied()
    }

    fn title(self) -> &'static str {
        match self {
            Tab::Overview => "Tổng quan",
            Tab::Dock => "Dock",
            Tab::MenuBar => "Menu bar",
            Tab::Pins => "App đã ghim",
            Tab::Displays => "Màn hình",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Tab::Overview => "Bật tắt WinDock, khởi động cùng Windows và tích hợp hệ thống",
            Tab::Dock => "Kích thước, hiệu ứng phóng to, nút Start, thùng rác và xem trước cửa sổ",
            Tab::MenuBar => "Thanh trên cùng, định dạng ngày giờ và quản lý icon khay hệ thống",
            Tab::Pins => "Sắp xếp nhanh các ứng dụng đã ghim (cũng có thể kéo thả trực tiếp trên Dock)",
            Tab::Displays => "Trạng thái màn hình đang kết nối và cách hiển thị trên nhiều màn hình",
        }
    }

    fn glyph(self) -> char {
        match self {
            Tab::Overview => '\u{E80F}',
            Tab::Dock => '\u{E737}',
            Tab::MenuBar => '\u{E700}',
            Tab::Pins => '\u{E718}',
            Tab::Displays => '\u{E7F4}',
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Field {
    IconSize,
    IconGap,
    Magnification,
    DockOpacity,
    ShowRunning,
    Previews,
    MenubarHeight,
    MenubarOpacity,
    TrayHost,
    DateFormat,
    TimeFormat,
    HideTaskbar,
    ReserveSpace,
    AllMonitors,
    DockAllWindows,
    Magnify,
    StartButton,
    TrashButton,
}

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    Section(String),
    Info(String),
    HeroMaster,
    AutostartSeg,
    Toggle(Field),
    StartMenuToggle,
    Slider(Field),
    Choice(Field),
    Elevation,
    Tray(usize),
    Pin(usize),
    MonitorInfo(usize),
    QuickActions,
}

struct Row {
    kind: Kind,
    label: String,
    sub: String,
    y: f32,
    h: f32,
}

#[derive(Clone, Debug, PartialEq)]
enum Act {
    SelectTab(Tab),
    MasterToggle,
    SetAutostart(Autostart),
    ToggleStartMenu,
    Toggle(Field),
    Slider(Field),
    Choice(Field),
    RunElevated,
    TrayToggle(String),
    PinMove(usize, i32),
    PinOpenLocation(usize),
    PinRemove(usize),
    OpenConfig,
    Restart,
    QuitApp,
}

/// Clickable hit target.
struct Hot {
    rect: (f32, f32, f32, f32),
    act: Act,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HoverTarget {
    Sidebar(usize),
    Content(usize),
}

struct Settings {
    hwnd: HWND,
    cfg: Config,
    tab: Tab,
    autostart: Autostart,
    start_menu_shortcut: bool,
    scale: f32,
    w: i32,
    h: i32,
    scroll: f32,
    content_h: f32,
    rows: Vec<Row>,
    sidebar_hots: Vec<Hot>,
    content_hots: Vec<Hot>,
    hover: Option<HoverTarget>,
    tracking: bool,
    slider: Option<Field>,
    pending_apply: bool,
    pm: Option<Pixmap>,
    brand_icon: Pixmap,
    hicon_big: Option<HICON>,
    hicon_small: Option<HICON>,
    tray: Vec<(String, String, Option<Rc<Pixmap>>)>,
    pins: Vec<(String, String, Option<String>, Option<Rc<apps::IconSet>>)>,
    monitors: Vec<util::Monitor>,
}

thread_local! {
    static S: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Settings) -> R) -> Option<R> {
    S.with(|s| s.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

/// Live taskbar/tray/bar updates should only run when WinDock itself is active.
/// In Standby, edits still persist to `config.toml` and take effect when WinDock is re-enabled.
fn should_run_live_side_effects(active: bool) -> bool {
    active
}

fn finish_slider_drag(slider: &mut Option<Field>, pending_apply: &mut bool) -> bool {
    let was_dragging = slider.take().is_some();
    if was_dragging {
        *pending_apply = false;
    }
    was_dragging
}

/// Geometry of the 2-column layout in physical px: `(sidebar_w, content_x, content_w)`.
fn pane_geometry(win_w: f32, scale: f32) -> (f32, f32, f32) {
    let sidebar_w = (216.0 * scale).round();
    let pad = (24.0 * scale).round();
    let content_x = sidebar_w + pad;
    let content_w = (win_w - sidebar_w - 2.0 * pad).max(200.0 * scale);
    (sidebar_w, content_x, content_w)
}

// ---------------------------------------------------------------- public

/// Re-read config, active status, tray programs, pins, and monitors (when the window is open).
pub fn refresh_lists() {
    with(|s| {
        if s.slider.is_none() {
            s.cfg = config::load();
            s.autostart = elevation::autostart();
            s.start_menu_shortcut = app_icon::start_menu_shortcut_exists();
            s.load_lists();
            s.build();
            s.render();
        }
    });
}

/// Open the WinDock app window (or bring it to the front).
pub fn open() {
    if let Some(h) = with(|s| s.hwnd) {
        refresh_lists();
        util::focus_window(h);
        return;
    }
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: util::hinstance(),
            lpszClassName: w!("WinDock.Settings"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let (mon, scale) = util::primary_monitor();
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        if work.right <= work.left {
            work = mon;
        }
        let cw = ((880.0 * scale) as i32).min(work.right - work.left - (48.0 * scale) as i32);
        let ch = ((650.0 * scale) as i32).min(work.bottom - work.top - (60.0 * scale) as i32);
        let style = WS_OVERLAPPEDWINDOW;
        let mut r = RECT { left: 0, top: 0, right: cw, bottom: ch };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), (96.0 * scale) as u32);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let x = work.left + (work.right - work.left - ww) / 2;
        let y = work.top + (work.bottom - work.top - wh) / 2;
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("WinDock.Settings"),
            w!("WinDock"),
            style,
            x,
            y,
            ww,
            wh,
            None,
            None,
            Some(util::hinstance()),
            None,
        ) else {
            return;
        };
        gfx::style_app_window(hwnd, [SIDEBAR_BG[0], SIDEBAR_BG[1], SIDEBAR_BG[2]]);
        let hicon_big = app_icon::create_hicon((32.0 * scale).round() as u32);
        let hicon_small = app_icon::create_hicon((16.0 * scale).round() as u32);
        if let Some(ic) = hicon_big {
            SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(ic.0 as isize)));
        }
        if let Some(ic) = hicon_small {
            SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(ic.0 as isize)));
        }
        let mut cr = RECT::default();
        let (actual_w, actual_h) = if GetClientRect(hwnd, &mut cr).is_ok() && cr.right > 0 && cr.bottom > 0 {
            (cr.right, cr.bottom)
        } else {
            (cw, ch)
        };
        let mut s = Settings {
            hwnd,
            cfg: config::load(),
            tab: Tab::Overview,
            autostart: elevation::autostart(),
            start_menu_shortcut: app_icon::start_menu_shortcut_exists(),
            scale,
            w: actual_w,
            h: actual_h,
            scroll: 0.0,
            content_h: 0.0,
            rows: vec![],
            sidebar_hots: vec![],
            content_hots: vec![],
            hover: None,
            tracking: false,
            slider: None,
            pending_apply: false,
            pm: None,
            brand_icon: app_icon::render_pixmap((36.0 * scale).round() as u32),
            hicon_big,
            hicon_small,
            tray: vec![],
            pins: vec![],
            monitors: vec![],
        };
        s.load_lists();
        s.build();
        s.render();
        S.with(|c| *c.borrow_mut() = Some(s));
        let _ = ShowWindow(hwnd, SW_SHOW);
        util::focus_window(hwnd);
        util::post(&DOCK_HWND, WM_APP_REFRESH);
    }
}

pub fn is_open() -> bool {
    with(|s| s.hwnd).is_some()
}

// ---------------------------------------------------------------- model

fn date_options() -> Vec<(&'static str, &'static str)> {
    vec![
        ("ddd d MMM", ""),
        ("dddd, d MMMM", ""),
        ("dd/MM", ""),
        ("dd/MM/yyyy", ""),
        ("", "Theo Windows"),
    ]
}

fn time_options() -> Vec<(&'static str, &'static str)> {
    vec![("", "Theo Windows"), ("HH:mm", ""), ("h:mm tt", ""), ("HH:mm:ss", "")]
}

fn sample(fmt: &str, time: bool) -> String {
    let mut buf = [0u16; 80];
    let f = util::wide(fmt);
    let p = if fmt.is_empty() { PCWSTR::null() } else { PCWSTR(f.as_ptr()) };
    unsafe {
        if time {
            GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, p, Some(&mut buf));
        } else {
            let flags = if fmt.is_empty() { DATE_SHORTDATE } else { ENUM_DATE_FORMATS_FLAGS(0) };
            GetDateFormatEx(PCWSTR::null(), flags, None, p, Some(&mut buf), PCWSTR::null());
        }
    }
    util::from_wide(&buf)
}

fn option_label(fmt: &str, fixed: &str, time: bool) -> String {
    if fixed.is_empty() {
        sample(fmt, time)
    } else {
        format!("{fixed} ({})", sample(fmt, time))
    }
}

fn autostart_desc(a: Autostart) -> &'static str {
    match a {
        Autostart::Off => "Không tự chạy khi mở máy",
        Autostart::Normal => "Tự chạy khi đăng nhập Windows (quyền người dùng thường)",
        Autostart::Admin => "Tự chạy quyền quản trị qua Task Scheduler, không hiện hộp thoại UAC",
    }
}

fn pin_subtitle(path: &str, target: Option<&str>) -> String {
    let lower = path.to_lowercase();
    if lower.starts_with("shell:appsfolder\\") {
        return "Ứng dụng Microsoft Store".into();
    }
    if let Some(t) = target {
        if let Some(fname) = std::path::Path::new(t).file_name() {
            return fname.to_string_lossy().into_owned();
        }
    }
    std::path::Path::new(path)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

impl Settings {
    fn load_lists(&mut self) {
        self.tray = crate::tray::programs();
        self.monitors = util::monitors();
        let small = (24.0 * self.scale).round() as i32;
        self.pins = self
            .cfg
            .pinned
            .iter()
            .map(|p| {
                let pin = apps::resolve_pin(p);
                let loc = pin
                    .target
                    .clone()
                    .filter(|t| !t.is_empty())
                    .or_else(|| (!p.to_lowercase().starts_with("shell:")).then(|| p.clone()));
                (p.clone(), pin.name, loc, apps::icon_for(p, small, small))
            })
            .collect();
    }

    fn value(&self, f: Field) -> f32 {
        let c = &self.cfg;
        match f {
            Field::IconSize => c.icon_size,
            Field::IconGap => c.icon_gap,
            Field::Magnification => c.magnification,
            Field::DockOpacity => c.dock_opacity as f32,
            Field::MenubarHeight => c.menubar_height,
            Field::MenubarOpacity => c.menubar_opacity as f32,
            _ => 0.0,
        }
    }

    fn range(f: Field) -> (f32, f32, f32) {
        match f {
            Field::IconSize => (24.0, 96.0, 2.0),
            Field::IconGap => (0.0, 32.0, 1.0),
            Field::Magnification => (1.1, 2.5, 0.05),
            Field::DockOpacity | Field::MenubarOpacity => (0.0, 255.0, 1.0),
            Field::MenubarHeight => (22.0, 40.0, 1.0),
            _ => (0.0, 1.0, 1.0),
        }
    }

    fn value_text(&self, f: Field) -> String {
        let v = self.value(f);
        match f {
            Field::IconSize | Field::MenubarHeight | Field::IconGap => format!("{} px", v.round()),
            Field::Magnification if v <= 1.001 => "Tắt".into(),
            Field::Magnification => format!("{:.0}%", v * 100.0),
            Field::DockOpacity | Field::MenubarOpacity => format!("{:.0}%", v / 255.0 * 100.0),
            _ => String::new(),
        }
    }

    fn set_value(&mut self, f: Field, v: f32) {
        let (lo, hi, step) = Self::range(f);
        let v = ((v.clamp(lo, hi) - lo) / step).round() * step + lo;
        let c = &mut self.cfg;
        match f {
            Field::IconSize => c.icon_size = v,
            Field::IconGap => c.icon_gap = v,
            Field::Magnification => c.magnification = (v * 100.0).round() / 100.0,
            Field::DockOpacity => c.dock_opacity = v as u8,
            Field::MenubarHeight => c.menubar_height = v,
            Field::MenubarOpacity => c.menubar_opacity = v as u8,
            _ => {}
        }
    }

    fn toggle_value(&self, f: Field) -> bool {
        let c = &self.cfg;
        match f {
            Field::ShowRunning => c.show_running,
            Field::Previews => c.window_previews,
            Field::TrayHost => c.tray_host,
            Field::HideTaskbar => c.hide_taskbar,
            Field::ReserveSpace => c.reserve_space,
            Field::Magnify => c.magnification > 1.001,
            Field::StartButton => c.start_button,
            Field::TrashButton => c.trash_button,
            Field::AllMonitors => c.all_monitors,
            Field::DockAllWindows => c.dock_all_windows,
            _ => false,
        }
    }

    fn choice_text(&self, f: Field) -> String {
        match f {
            Field::DateFormat => {
                let opts = date_options();
                let fixed = opts.iter().find(|(v, _)| *v == self.cfg.date_format).map(|(_, l)| *l).unwrap_or("");
                option_label(&self.cfg.date_format, fixed, false)
            }
            Field::TimeFormat => {
                let opts = time_options();
                let fixed = opts.iter().find(|(v, _)| *v == self.cfg.time_format).map(|(_, l)| *l).unwrap_or("");
                option_label(&self.cfg.time_format, fixed, true)
            }
            _ => String::new(),
        }
    }

    fn select_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.scroll = 0.0;
            self.hover = None;
            self.load_lists();
            self.build();
            self.render();
        }
    }

    /// Lay out rows for the active tab (content coordinates, starting below the tab header).
    fn build(&mut self) {
        let s = self.scale;
        let active = host::is_active();
        struct Lay {
            rows: Vec<Row>,
            y: f32,
            s: f32,
        }
        impl Lay {
            fn push(&mut self, kind: Kind, label: &str, sub: &str, h: f32) {
                self.rows.push(Row { kind, label: label.into(), sub: sub.into(), y: self.y, h: h * self.s });
                self.y += h * self.s;
            }
            fn gap(&mut self, h: f32) {
                self.y += h * self.s;
            }
        }
        let mut lay = Lay { rows: vec![], y: 84.0 * s, s };

        match self.tab {
            Tab::Overview => {
                lay.push(Kind::HeroMaster, "Chế độ WinDock", "", 76.0);
                lay.gap(10.0);

                lay.push(Kind::Section("Khởi động".into()), "", "", 28.0);
                lay.push(Kind::AutostartSeg, "Khởi động cùng Windows", autostart_desc(self.autostart), 68.0);
                lay.gap(10.0);

                lay.push(Kind::Section("Tích hợp Windows".into()), "", "", 28.0);
                lay.push(Kind::Elevation, "Quyền quản trị", "", 58.0);
                let tb_sub = if active {
                    "Taskbar gốc trở lại ngay khi tạm tắt hoặc thoát WinDock"
                } else {
                    "Áp dụng khi bật WinDock (taskbar gốc đang hiển thị)"
                };
                let sp_sub = if active {
                    "Cửa sổ phóng to không che mất Dock và Menu bar"
                } else {
                    "Áp dụng khi bật WinDock"
                };
                lay.push(Kind::Toggle(Field::HideTaskbar), "Ẩn taskbar gốc của Windows", tb_sub, 56.0);
                lay.push(Kind::Toggle(Field::ReserveSpace), "Giữ chỗ trên màn hình", sp_sub, 56.0);
                lay.push(
                    Kind::StartMenuToggle,
                    "Lối tắt trong Start Menu",
                    "Tạo mục WinDock trong Start Menu để tìm và mở nhanh bất cứ lúc nào",
                    56.0,
                );
                lay.gap(6.0);
                lay.push(Kind::QuickActions, "", "", 48.0);
            }
            Tab::Dock => {
                lay.push(Kind::Section("Kích thước & Giao diện".into()), "", "", 32.0);
                lay.push(Kind::Slider(Field::IconSize), "Cỡ icon", "Kích thước mặc định của mỗi biểu tượng trên Dock", 62.0);
                lay.push(Kind::Slider(Field::IconGap), "Khoảng cách giữa các icon", "", 58.0);
                lay.push(Kind::Slider(Field::DockOpacity), "Độ đậm nền dock", "", 58.0);
                lay.gap(12.0);

                lay.push(Kind::Section("Thành phần".into()), "", "", 32.0);
                lay.push(Kind::Toggle(Field::StartButton), "Nút Start", "Logo Windows ở đầu dock: bấm mở Start, chuột phải mở menu Win+X", 62.0);
                lay.push(Kind::Toggle(Field::TrashButton), "Thùng rác", "Ở cuối dock: bấm để mở, thả file lên để chuyển vào thùng rác", 62.0);
                lay.push(Kind::Toggle(Field::ShowRunning), "Hiện app đang chạy", "Hiển thị thêm những ứng dụng đang mở nhưng chưa ghim", 62.0);
                lay.gap(12.0);

                lay.push(Kind::Section("Hiệu ứng & Xem trước".into()), "", "", 32.0);
                lay.push(Kind::Toggle(Field::Magnify), "Phóng to khi rê chuột", "Tắt để chỉ làm sáng ô icon như taskbar Windows 11", 62.0);
                if self.cfg.magnification > 1.001 {
                    lay.push(Kind::Slider(Field::Magnification), "Mức phóng to", "", 58.0);
                }
                lay.push(Kind::Toggle(Field::Previews), "Xem trước cửa sổ", "Rê chuột lên icon để xem ảnh trực tiếp các cửa sổ đang mở", 62.0);
            }
            Tab::MenuBar => {
                lay.push(Kind::Section("Giao diện & Đồng hồ".into()), "", "", 32.0);
                lay.push(Kind::Slider(Field::MenubarHeight), "Chiều cao thanh", "", 58.0);
                lay.push(Kind::Slider(Field::MenubarOpacity), "Độ đậm nền", "", 58.0);
                lay.push(Kind::Choice(Field::DateFormat), "Định dạng ngày", "", 60.0);
                lay.push(Kind::Choice(Field::TimeFormat), "Định dạng giờ", "", 60.0);
                lay.gap(12.0);

                lay.push(Kind::Section("Khay hệ thống".into()), "", "", 32.0);
                lay.push(Kind::Toggle(Field::TrayHost), "Hiện icon khay hệ thống", "Đưa các icon khay (Zalo, Unikey, Drive…) lên Menu bar", 62.0);
                if !active {
                    lay.push(
                        Kind::Info("WinDock đang tạm tắt — danh sách icon khay sẽ tự cập nhật khi bạn bật lại WinDock.".into()),
                        "",
                        "",
                        50.0,
                    );
                } else if !self.cfg.tray_host {
                    lay.push(Kind::Info("Bật mục trên để chọn hiện hoặc ẩn từng icon khay.".into()), "", "", 48.0);
                } else if self.tray.is_empty() {
                    lay.push(Kind::Info("Chưa ghi nhận icon khay nào trên Menu bar.".into()), "", "", 48.0);
                } else {
                    for i in 0..self.tray.len() {
                        let (exe, tip, _) = &self.tray[i];
                        lay.push(Kind::Tray(i), if tip.is_empty() { exe } else { tip }, exe, 54.0);
                    }
                }
            }
            Tab::Pins => {
                lay.push(Kind::Section(format!("Ứng dụng đã ghim ({})", self.pins.len())), "", "", 32.0);
                if self.pins.is_empty() {
                    lay.push(
                        Kind::Info("Chưa có app nào được ghim — chuột phải vào icon trên Dock rồi chọn \"Giữ trong Dock\".".into()),
                        "",
                        "",
                        56.0,
                    );
                } else {
                    for i in 0..self.pins.len() {
                        let (path, name, loc, _) = &self.pins[i];
                        let sub = pin_subtitle(path, loc.as_deref());
                        lay.push(Kind::Pin(i), name, &sub, 56.0);
                    }
                }
            }
            Tab::Displays => {
                lay.push(Kind::Section(format!("Màn hình đang kết nối ({})", self.monitors.len())), "", "", 32.0);
                for i in 0..self.monitors.len() {
                    let m = &self.monitors[i];
                    let title = if m.primary {
                        format!("Màn hình {} (Chính)", i + 1)
                    } else {
                        format!("Màn hình {}", i + 1)
                    };
                    let sub = format!(
                        "{} × {} px  ·  Tỉ lệ {:.0}%  ·  {}",
                        m.rect.right - m.rect.left,
                        m.rect.bottom - m.rect.top,
                        m.scale * 100.0,
                        m.device
                    );
                    lay.push(Kind::MonitorInfo(i), &title, &sub, 58.0);
                }
                lay.gap(12.0);

                lay.push(Kind::Section("Tuỳ chọn đa màn hình".into()), "", "", 32.0);
                lay.push(
                    Kind::Toggle(Field::AllMonitors),
                    "Dock và Menu bar trên mọi màn hình",
                    "Tắt để chỉ hiển thị ở màn hình chính (đổi mục này sẽ tự khởi động lại WinDock)",
                    64.0,
                );
                lay.push(
                    Kind::Toggle(Field::DockAllWindows),
                    "Mỗi dock hiện app của mọi màn hình",
                    "Tắt để mỗi dock chỉ hiện ứng dụng đang mở trên màn hình tương ứng",
                    64.0,
                );
                if self.monitors.len() <= 1 {
                    lay.push(
                        Kind::Info("Hiện chỉ phát hiện 1 màn hình — cài đặt sẽ tự áp dụng ngay khi bạn cắm thêm màn hình phụ.".into()),
                        "",
                        "",
                        50.0,
                    );
                }
            }
        }

        self.content_h = lay.y + 20.0 * s;
        self.rows = lay.rows;
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_h - self.h as f32).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
    }

    // ------------------------------------------------------------ painting

    fn render(&mut self) {
        let (w, h) = (self.w.max(1), self.h.max(1));
        if self.pm.as_ref().map(|p| p.width() as i32 != w || p.height() as i32 != h).unwrap_or(true) {
            self.pm = Pixmap::new(w as u32, h as u32);
        }
        let Some(mut pm) = self.pm.take() else { return };
        let s = self.scale;
        let fonts = gfx::fonts();
        let (sb_w, cx, cw) = pane_geometry(w as f32, s);
        let active = host::is_active();
        let elevated = elevation::is_elevated();

        // 1) Content canvas background
        gfx::fill_rect(&mut pm, 0.0, 0.0, w as f32, h as f32, CANVAS_BG);

        // 2) Scrollable content rows
        let mut content_hots: Vec<Hot> = vec![];
        let off = -self.scroll;
        let fs = (13.5 * s).round();
        let fs_sub = (11.5 * s).round();
        let fs_sec = (12.5 * s).round();
        let n = self.rows.len();

        // Tab title header (scrolls cleanly with content)
        let hy = 22.0 * s + off;
        let title_fs = (21.0 * s).round();
        gfx::draw_text(&mut pm, &fonts.bold, title_fs, cx, hy + title_fs, self.tab.title(), TEXT);
        let sub_t = gfx::fit_text(&fonts.regular, fs_sub, self.tab.subtitle(), cw);
        gfx::draw_text(&mut pm, &fonts.regular, fs_sub, cx, hy + title_fs + 20.0 * s, &sub_t, DIM);

        let hovered_content = match self.hover {
            Some(HoverTarget::Content(i)) => Some(i),
            _ => None,
        };

        for ri in 0..n {
            let (kind, label, sub, y0, rh) = {
                let r = &self.rows[ri];
                (r.kind.clone(), r.label.clone(), r.sub.clone(), r.y, r.h)
            };
            let y = y0 + off;
            let in_card = !matches!(kind, Kind::Section(_) | Kind::QuickActions | Kind::HeroMaster);

            if in_card {
                let is_group_item = |k: &Kind| !matches!(k, Kind::Section(_) | Kind::QuickActions | Kind::HeroMaster);
                let first = ri == 0 || !is_group_item(&self.rows[ri - 1].kind) || (y0 - (self.rows[ri - 1].y + self.rows[ri - 1].h)).abs() > 2.0 * s;
                let last = ri + 1 >= n || !is_group_item(&self.rows[ri + 1].kind) || (self.rows[ri + 1].y - (y0 + rh)).abs() > 2.0 * s;
                let r = 8.0 * s;
                let top = if first { y } else { y - r };
                let bot = if last { y + rh } else { y + rh + r };
                if let Some(p) = gfx::rounded_rect(cx, top, cw, bot - top, r) {
                    gfx::fill_path(&mut pm, &p, CARD_BG);
                }
                if !first {
                    gfx::fill_rect(&mut pm, cx + 16.0 * s, y, cw - 32.0 * s, 1.0, DIVIDER);
                }
                if last {
                    // Subtle outer outline around the whole card group
                    let mut gi = ri;
                    while gi > 0
                        && is_group_item(&self.rows[gi - 1].kind)
                        && (self.rows[gi].y - (self.rows[gi - 1].y + self.rows[gi - 1].h)).abs() <= 2.0 * s
                    {
                        gi -= 1;
                    }
                    let gy = self.rows[gi].y + off;
                    let gh = (y0 + rh) - self.rows[gi].y;
                    if let Some(p) = gfx::rounded_rect(cx + 0.5, gy + 0.5, cw - 1.0, gh - 1.0, r) {
                        gfx::stroke_path(&mut pm, &p, CARD_BORDER, 1.0);
                    }
                }
            }

            let text_x = cx + 18.0 * s;
            let mid = y + rh / 2.0;
            let right = cx + cw - 18.0 * s;

            let draw_label = |pm: &mut Pixmap, x: f32, max_w: f32| {
                if sub.is_empty() {
                    let t = gfx::fit_text(&fonts.regular, fs, &label, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs, x, mid + fs * 0.35, &t, TEXT);
                } else {
                    let t = gfx::fit_text(&fonts.regular, fs, &label, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs, x, mid - 3.0 * s, &t, TEXT);
                    let t = gfx::fit_text(&fonts.regular, fs_sub, &sub, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs_sub, x, mid + fs_sub + 2.0 * s, &t, DIM);
                }
            };

            match kind {
                Kind::Section(title) => {
                    gfx::draw_text(&mut pm, &fonts.bold, fs_sec, cx + 2.0 * s, y + rh - 9.0 * s, &title, DIM);
                }
                Kind::Info(msg) => {
                    let t = gfx::fit_text(&fonts.regular, fs_sub, &msg, cw - 36.0 * s);
                    gfx::draw_text(&mut pm, &fonts.regular, fs_sub, text_x, mid + fs_sub * 0.35, &t, MUTED);
                }
                Kind::HeroMaster => {
                    let hi_idx = content_hots.len();
                    let hovered = hovered_content == Some(hi_idx);
                    let bg = if active {
                        if hovered { [44, 52, 52, 255] } else { [39, 47, 48, 255] }
                    } else if hovered {
                        [48, 48, 55, 255]
                    } else {
                        CARD_BG
                    };
                    let border = if active { [48, 209, 88, 90] } else { CARD_BORDER };
                    if let Some(p) = gfx::rounded_rect(cx + 0.5, y + 0.5, cw - 1.0, rh - 1.0, 10.0 * s) {
                        gfx::fill_path(&mut pm, &p, bg);
                        gfx::stroke_path(&mut pm, &p, border, 1.0);
                    }
                    // Status dot + title
                    let dot_col = if active { GREEN } else { [142, 142, 147, 255] };
                    gfx::fill_circle(&mut pm, text_x + 5.0 * s, mid - 9.0 * s, 4.5 * s, dot_col);
                    let title_f = (15.5 * s).round();
                    gfx::draw_text(&mut pm, &fonts.bold, title_f, text_x + 18.0 * s, mid - 3.5 * s, &label, TEXT);
                    let hsub = if active {
                        "Dock và Menu bar đang bật — Tắt để quay về taskbar Explorer mặc định"
                    } else {
                        "Đang dùng taskbar Windows mặc định — Bật để hiển thị lại WinDock"
                    };
                    let t = gfx::fit_text(&fonts.regular, fs_sub, hsub, cw - 165.0 * s);
                    gfx::draw_text(&mut pm, &fonts.regular, fs_sub, text_x, mid + fs_sub + 5.0 * s, &t, DIM);

                    // Prominent pill toggle
                    draw_switch(&mut pm, right - 46.0 * s, mid, 46.0 * s, 24.0 * s, s, active, if active { GREEN } else { ACCENT });
                    let st_lbl = if active { "Đang bật" } else { "Đang tắt" };
                    let lw = gfx::text_width(&fonts.bold, fs_sub, st_lbl);
                    gfx::draw_text(
                        &mut pm,
                        &fonts.bold,
                        fs_sub,
                        right - 56.0 * s - lw,
                        mid + fs_sub * 0.35,
                        st_lbl,
                        if active { GREEN } else { DIM },
                    );
                    content_hots.push(Hot { rect: (cx, y0, cw, rh), act: Act::MasterToggle });
                }
                Kind::AutostartSeg => {
                    let seg_w = (264.0 * s).min(cw * 0.48);
                    draw_label(&mut pm, text_x, cw - seg_w - 48.0 * s);
                    let sx = right - seg_w;
                    let sh = 34.0 * s;
                    let sy = mid - sh / 2.0;
                    gfx::fill_rrect(&mut pm, sx, sy, seg_w, sh, 7.0 * s, SIDEBAR_BG);
                    if let Some(p) = gfx::rounded_rect(sx + 0.5, sy + 0.5, seg_w - 1.0, sh - 1.0, 7.0 * s) {
                        gfx::stroke_path(&mut pm, &p, CARD_BORDER, 1.0);
                    }
                    let opts = [
                        (Autostart::Off, "Tắt"),
                        (Autostart::Normal, "Thường"),
                        (Autostart::Admin, "Quản trị"),
                    ];
                    let pad = 3.0 * s;
                    let bw = (seg_w - 2.0 * pad) / 3.0;
                    let bh = sh - 2.0 * pad;
                    for (k, (mode, txt)) in opts.into_iter().enumerate() {
                        let bx = sx + pad + k as f32 * bw;
                        let by = sy + pad;
                        let hi_idx = content_hots.len();
                        let selected = self.autostart == mode;
                        let hovered = hovered_content == Some(hi_idx);
                        if selected {
                            gfx::fill_rrect(&mut pm, bx, by, bw, bh, 5.0 * s, ACCENT);
                        } else if hovered {
                            gfx::fill_rrect(&mut pm, bx, by, bw, bh, 5.0 * s, CONTROL);
                        }
                        let font = if selected { &fonts.bold } else { &fonts.regular };
                        let col = if selected { [14, 18, 24, 255] } else { TEXT };
                        let tw = gfx::text_width(font, fs_sub, txt);
                        gfx::draw_text(&mut pm, font, fs_sub, bx + (bw - tw) / 2.0, by + bh / 2.0 + fs_sub * 0.35, txt, col);
                        content_hots.push(Hot { rect: (bx, by - off, bw, bh), act: Act::SetAutostart(mode) });
                    }
                }
                Kind::Toggle(f) => {
                    let hi_idx = content_hots.len();
                    if hovered_content == Some(hi_idx) {
                        gfx::fill_rect(&mut pm, cx + 1.0, y + 1.0, cw - 2.0, rh - 2.0, [255, 255, 255, 9]);
                    }
                    draw_label(&mut pm, text_x, cw - 124.0 * s);
                    let on = self.toggle_value(f);
                    draw_switch(&mut pm, right - 40.0 * s, mid, 40.0 * s, 20.0 * s, s, on, ACCENT);
                    let lbl = if on { "Bật" } else { "Tắt" };
                    let lw = gfx::text_width(&fonts.regular, fs_sub, lbl);
                    gfx::draw_text(&mut pm, &fonts.regular, fs_sub, right - 52.0 * s - lw, mid + fs_sub * 0.35, lbl, DIM);
                    content_hots.push(Hot { rect: (cx, y0, cw, rh), act: Act::Toggle(f) });
                }
                Kind::StartMenuToggle => {
                    let hi_idx = content_hots.len();
                    if hovered_content == Some(hi_idx) {
                        gfx::fill_rect(&mut pm, cx + 1.0, y + 1.0, cw - 2.0, rh - 2.0, [255, 255, 255, 9]);
                    }
                    draw_label(&mut pm, text_x, cw - 124.0 * s);
                    let on = self.start_menu_shortcut;
                    draw_switch(&mut pm, right - 40.0 * s, mid, 40.0 * s, 20.0 * s, s, on, ACCENT);
                    let lbl = if on { "Đã tạo" } else { "Chưa có" };
                    let lw = gfx::text_width(&fonts.regular, fs_sub, lbl);
                    gfx::draw_text(&mut pm, &fonts.regular, fs_sub, right - 52.0 * s - lw, mid + fs_sub * 0.35, lbl, DIM);
                    content_hots.push(Hot { rect: (cx, y0, cw, rh), act: Act::ToggleStartMenu });
                }
                Kind::Slider(f) => {
                    let track_w = (200.0 * s).min(cw * 0.36);
                    draw_label(&mut pm, text_x, cw - track_w - 110.0 * s);
                    let (lo, hi, _) = Self::range(f);
                    let v = self.value(f);
                    let tx = right - track_w;
                    let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                    let hi_idx = content_hots.len();
                    let active_knob = self.slider == Some(f) || hovered_content == Some(hi_idx);
                    gfx::fill_rrect(&mut pm, tx, mid - 2.0 * s, track_w, 4.0 * s, 2.0 * s, [255, 255, 255, 55]);
                    gfx::fill_rrect(&mut pm, tx, mid - 2.0 * s, track_w * t, 4.0 * s, 2.0 * s, ACCENT);
                    let kx = tx + track_w * t;
                    gfx::fill_circle(&mut pm, kx, mid, if active_knob { 10.5 * s } else { 9.5 * s }, [66, 66, 74, 255]);
                    gfx::fill_circle(&mut pm, kx, mid, if active_knob { 6.5 * s } else { 5.5 * s }, ACCENT);
                    let vt = self.value_text(f);
                    let vw = gfx::text_width(&fonts.regular, fs_sub, &vt);
                    gfx::draw_text(&mut pm, &fonts.regular, fs_sub, tx - 16.0 * s - vw, mid + fs_sub * 0.35, &vt, DIM);
                    content_hots.push(Hot { rect: (tx - 12.0 * s, y0, track_w + 24.0 * s, rh), act: Act::Slider(f) });
                }
                Kind::Choice(f) => {
                    let txt = self.choice_text(f);
                    let bw = (gfx::text_width(&fonts.regular, fs_sub, &txt) + 44.0 * s).max(165.0 * s).min(cw * 0.50);
                    draw_label(&mut pm, text_x, cw - bw - 48.0 * s);
                    let (bx, bh) = (right - bw, 32.0 * s);
                    let by = mid - bh / 2.0;
                    let hi_idx = content_hots.len();
                    let bg = if hovered_content == Some(hi_idx) { CONTROL_HOVER } else { CONTROL };
                    gfx::fill_rrect(&mut pm, bx, by, bw, bh, 6.0 * s, bg);
                    let t = gfx::fit_text(&fonts.regular, fs_sub, &txt, bw - 34.0 * s);
                    gfx::draw_text(&mut pm, &fonts.regular, fs_sub, bx + 12.0 * s, mid + fs_sub * 0.35, &t, TEXT);
                    if let Some(icons) = &fonts.icons {
                        gfx::draw_glyph_centered(&mut pm, icons, (10.0 * s).round(), '\u{E70D}', bx + bw - 14.0 * s, mid, DIM);
                    }
                    content_hots.push(Hot { rect: (bx, by - off, bw, bh), act: Act::Choice(f) });
                }
                Kind::Elevation => {
                    let esub = if elevated {
                        "Đang chạy quyền quản trị — nhận đủ icon khay của app quyền admin (PowerToys…)"
                    } else {
                        "Cần để nhận icon khay của app quyền admin như PowerToys"
                    };
                    let btn_txt = "Chạy lại với quyền quản trị";
                    let bw = if elevated { 0.0 } else { gfx::text_width(&fonts.regular, fs_sub, btn_txt) + 26.0 * s };
                    let tmax = cw - 36.0 * s - if elevated { 76.0 * s } else { bw + 20.0 * s };
                    let t = gfx::fit_text(&fonts.regular, fs, &label, tmax);
                    gfx::draw_text(&mut pm, &fonts.regular, fs, text_x, mid - 3.0 * s, &t, TEXT);
                    let t = gfx::fit_text(&fonts.regular, fs_sub, esub, tmax);
                    gfx::draw_text(&mut pm, &fonts.regular, fs_sub, text_x, mid + fs_sub + 2.0 * s, &t, DIM);
                    if elevated {
                        let pill_w = 72.0 * s;
                        let pill_h = 24.0 * s;
                        gfx::fill_rrect(&mut pm, right - pill_w, mid - pill_h / 2.0, pill_w, pill_h, pill_h / 2.0, [48, 209, 88, 30]);
                        let tw = gfx::text_width(&fonts.bold, fs_sub, "Admin");
                        gfx::draw_text(&mut pm, &fonts.bold, fs_sub, right - pill_w + (pill_w - tw) / 2.0, mid + fs_sub * 0.35, "Admin", GREEN);
                    } else {
                        let (bx, bh) = (right - bw, 32.0 * s);
                        let by = mid - bh / 2.0;
                        let hi_idx = content_hots.len();
                        let bg = if hovered_content == Some(hi_idx) { CONTROL_HOVER } else { CONTROL };
                        gfx::fill_rrect(&mut pm, bx, by, bw, bh, 6.0 * s, bg);
                        gfx::draw_text(&mut pm, &fonts.regular, fs_sub, bx + 13.0 * s, mid + fs_sub * 0.35, btn_txt, TEXT);
                        content_hots.push(Hot { rect: (bx, by - off, bw, bh), act: Act::RunElevated });
                    }
                }
                Kind::Tray(i) => {
                    let hi_idx = content_hots.len();
                    if hovered_content == Some(hi_idx) {
                        gfx::fill_rect(&mut pm, cx + 1.0, y + 1.0, cw - 2.0, rh - 2.0, [255, 255, 255, 9]);
                    }
                    let (exe, _, icon) = &self.tray[i];
                    let isz = (20.0 * s).round();
                    if let Some(img) = icon {
                        gfx::draw_image(&mut pm, img, text_x, mid - isz / 2.0, isz, 1.0);
                    }
                    draw_label(&mut pm, text_x + isz + 12.0 * s, cw - 130.0 * s);
                    let on = !self.cfg.tray_hidden.iter().any(|h| h.eq_ignore_ascii_case(exe));
                    draw_switch(&mut pm, right - 40.0 * s, mid, 40.0 * s, 20.0 * s, s, on, ACCENT);
                    content_hots.push(Hot { rect: (cx, y0, cw, rh), act: Act::TrayToggle(exe.clone()) });
                }
                Kind::Pin(i) => {
                    let isz = (24.0 * s).round();
                    if let Some(set) = &self.pins[i].3 {
                        gfx::draw_image(&mut pm, set.best_for(isz), text_x, mid - isz / 2.0, isz, 1.0);
                    }
                    let has_loc = self.pins[i].2.is_some();
                    let bs = 30.0 * s;
                    let gap = 6.0 * s;
                    let btn_count = if has_loc { 4 } else { 3 };
                    draw_label(&mut pm, text_x + isz + 14.0 * s, cw - isz - 48.0 * s - btn_count as f32 * (bs + gap));

                    let mut btns: Vec<(char, Act, bool, bool)> = vec![
                        ('\u{E70E}', Act::PinMove(i, -1), i == 0, false),
                        ('\u{E70D}', Act::PinMove(i, 1), i + 1 == self.pins.len(), false),
                    ];
                    if has_loc {
                        btns.push(('\u{E8DA}', Act::PinOpenLocation(i), false, false));
                    }
                    btns.push(('\u{E711}', Act::PinRemove(i), false, true));

                    let total_b = btns.len();
                    for (k, (g, act, disabled, danger)) in btns.into_iter().enumerate() {
                        let bx = right - bs * (total_b - k) as f32 - gap * (total_b - 1 - k) as f32;
                        let by = mid - bs / 2.0;
                        let hi_idx = content_hots.len();
                        let hovered = !disabled && hovered_content == Some(hi_idx);
                        let bg = if disabled {
                            [255, 255, 255, 10]
                        } else if hovered && danger {
                            DANGER_HOVER
                        } else if hovered {
                            CONTROL_HOVER
                        } else {
                            CONTROL
                        };
                        gfx::fill_rrect(&mut pm, bx, by, bs, bs, 6.0 * s, bg);
                        let col = if disabled { [255, 255, 255, 55] } else { TEXT };
                        if let Some(icons) = &fonts.icons {
                            gfx::draw_glyph_centered(&mut pm, icons, (11.5 * s).round(), g, bx + bs / 2.0, mid, col);
                        }
                        if !disabled {
                            content_hots.push(Hot { rect: (bx, by - off, bs, bs), act });
                        }
                    }
                }
                Kind::MonitorInfo(_) => {
                    if let Some(icons) = &fonts.icons {
                        gfx::draw_glyph_centered(&mut pm, icons, (18.0 * s).round(), '\u{E7F4}', text_x + 10.0 * s, mid, ACCENT);
                    }
                    draw_label(&mut pm, text_x + 32.0 * s, cw - 60.0 * s);
                }
                Kind::QuickActions => {
                    let mut bx = cx;
                    for (txt, act) in [("Khởi động lại WinDock", Act::Restart), ("Mở file cấu hình", Act::OpenConfig)] {
                        let bw = gfx::text_width(&fonts.regular, fs_sub, txt) + 28.0 * s;
                        let (by, bh) = (y + 10.0 * s, 34.0 * s);
                        let hi_idx = content_hots.len();
                        let bg = if hovered_content == Some(hi_idx) { CONTROL_HOVER } else { CONTROL };
                        gfx::fill_rrect(&mut pm, bx, by, bw, bh, 6.0 * s, bg);
                        gfx::draw_text(&mut pm, &fonts.regular, fs_sub, bx + 14.0 * s, by + bh / 2.0 + fs_sub * 0.35, txt, TEXT);
                        content_hots.push(Hot { rect: (bx, by - off, bw, bh), act });
                        bx += bw + 10.0 * s;
                    }
                }
            }
        }

        // Scrollbar on content pane right edge
        if self.content_h > h as f32 {
            let frac = h as f32 / self.content_h;
            let bar_h = (h as f32 * frac).max(32.0 * s);
            let bar_y = (self.scroll / (self.content_h - h as f32)) * (h as f32 - bar_h);
            gfx::fill_rrect(&mut pm, w as f32 - 6.0 * s, bar_y, 3.0 * s, bar_h, 1.5 * s, [255, 255, 255, 72]);
        }

        // 3) Fixed Left Sidebar (drawn after content so it forms a clean visual boundary)
        gfx::fill_rect(&mut pm, 0.0, 0.0, sb_w, h as f32, SIDEBAR_BG);
        gfx::fill_rect(&mut pm, sb_w - 1.0, 0.0, 1.0, h as f32, DIVIDER);

        let mut sidebar_hots: Vec<Hot> = vec![];
        let hovered_sidebar = match self.hover {
            Some(HoverTarget::Sidebar(i)) => Some(i),
            _ => None,
        };

        // Brand Header
        let pad_x = 16.0 * s;
        let isz = (34.0 * s).round();
        gfx::draw_image(&mut pm, &self.brand_icon, pad_x, 18.0 * s, isz, 1.0);
        let brand_fs = (16.0 * s).round();
        gfx::draw_text(&mut pm, &fonts.bold, brand_fs, pad_x + isz + 10.0 * s, 34.0 * s, "WinDock", TEXT);
        gfx::draw_text(&mut pm, &fonts.regular, (11.0 * s).round(), pad_x + isz + 10.0 * s, 49.0 * s, "v0.1.0", MUTED);

        // Live Status Pill (+ Admin chip)
        let pill_y = 64.0 * s;
        let pill_h = 24.0 * s;
        let (pill_bg, dot_col, st_txt, st_col) = if active {
            ([48, 209, 88, 28], GREEN, "Đang hoạt động", GREEN)
        } else {
            ([255, 255, 255, 16], [142, 142, 147, 255], "Đang tạm tắt", DIM)
        };
        let st_fs = (11.0 * s).round();
        let pill_w = gfx::text_width(&fonts.bold, st_fs, st_txt) + 26.0 * s;
        gfx::fill_rrect(&mut pm, pad_x, pill_y, pill_w, pill_h, pill_h / 2.0, pill_bg);
        gfx::fill_circle(&mut pm, pad_x + 10.0 * s, pill_y + pill_h / 2.0, 3.2 * s, dot_col);
        gfx::draw_text(&mut pm, &fonts.bold, st_fs, pad_x + 18.0 * s, pill_y + pill_h / 2.0 + st_fs * 0.35, st_txt, st_col);

        if elevated {
            let ax = pad_x + pill_w + 6.0 * s;
            let aw = (sb_w - ax - 12.0 * s).min(48.0 * s);
            if aw > 36.0 * s {
                gfx::fill_rrect(&mut pm, ax, pill_y, aw, pill_h, pill_h / 2.0, [76, 194, 255, 28]);
                let aw_t = gfx::text_width(&fonts.bold, st_fs, "Admin");
                gfx::draw_text(&mut pm, &fonts.bold, st_fs, ax + (aw - aw_t) / 2.0, pill_y + pill_h / 2.0 + st_fs * 0.35, "Admin", ACCENT);
            }
        }

        // Navigation Tabs
        let mut ty = 104.0 * s;
        let tab_h = 38.0 * s;
        let tab_w = sb_w - 20.0 * s;
        for tab in Tab::ALL {
            let hi_idx = sidebar_hots.len();
            let selected = self.tab == tab;
            let hovered = hovered_sidebar == Some(hi_idx);
            if selected {
                gfx::fill_rrect(&mut pm, 10.0 * s, ty, tab_w, tab_h, 7.0 * s, [255, 255, 255, 22]);
                gfx::fill_rrect(&mut pm, 10.0 * s, ty + 9.0 * s, 3.0 * s, tab_h - 18.0 * s, 1.5 * s, ACCENT);
            } else if hovered {
                gfx::fill_rrect(&mut pm, 10.0 * s, ty, tab_w, tab_h, 7.0 * s, [255, 255, 255, 12]);
            }
            let ic_col = if selected { ACCENT } else { DIM };
            if let Some(icons) = &fonts.icons {
                gfx::draw_glyph_centered(&mut pm, icons, (14.5 * s).round(), tab.glyph(), 30.0 * s, ty + tab_h / 2.0, ic_col);
            }
            let font = if selected { &fonts.bold } else { &fonts.regular };
            let tcol = if selected { TEXT } else { [255, 255, 255, 200] };
            gfx::draw_text(&mut pm, font, fs, 48.0 * s, ty + tab_h / 2.0 + fs * 0.35, tab.title(), tcol);

            // Subtle count badge for Pins and Displays
            let badge_count = match tab {
                Tab::Pins if !self.pins.is_empty() => Some(self.pins.len()),
                Tab::Displays if !self.monitors.is_empty() => Some(self.monitors.len()),
                _ => None,
            };
            if let Some(cnt) = badge_count {
                let ctxt = cnt.to_string();
                let bw = (gfx::text_width(&fonts.regular, st_fs, &ctxt) + 12.0 * s).max(22.0 * s);
                let bh = 18.0 * s;
                let bx = 10.0 * s + tab_w - bw - 8.0 * s;
                let by = ty + (tab_h - bh) / 2.0;
                gfx::fill_rrect(&mut pm, bx, by, bw, bh, bh / 2.0, [255, 255, 255, 18]);
                let tw = gfx::text_width(&fonts.regular, st_fs, &ctxt);
                gfx::draw_text(&mut pm, &fonts.regular, st_fs, bx + (bw - tw) / 2.0, by + bh / 2.0 + st_fs * 0.35, &ctxt, DIM);
            }

            sidebar_hots.push(Hot { rect: (10.0 * s, ty, tab_w, tab_h), act: Act::SelectTab(tab) });
            ty += tab_h + 5.0 * s;
        }

        // Sidebar Footer Utilities
        let foot_h = 34.0 * s;
        let quit_y = h as f32 - 14.0 * s - foot_h;
        let cfg_y = quit_y - foot_h - 4.0 * s;
        gfx::fill_rect(&mut pm, 14.0 * s, cfg_y - 10.0 * s, sb_w - 28.0 * s, 1.0, DIVIDER);

        for (y_pos, glyph, txt, act, danger) in [
            (cfg_y, '\u{E8A5}', "Mở file cấu hình", Act::OpenConfig, false),
            (quit_y, '\u{E7E8}', "Thoát hoàn toàn", Act::QuitApp, true),
        ] {
            let hi_idx = sidebar_hots.len();
            let hovered = hovered_sidebar == Some(hi_idx);
            if hovered {
                let bg = if danger { DANGER_HOVER } else { [255, 255, 255, 16] };
                gfx::fill_rrect(&mut pm, 10.0 * s, y_pos, tab_w, foot_h, 6.0 * s, bg);
            }
            let col = if hovered && danger { TEXT } else if danger { [255, 120, 110, 220] } else { DIM };
            if let Some(icons) = &fonts.icons {
                gfx::draw_glyph_centered(&mut pm, icons, (13.0 * s).round(), glyph, 28.0 * s, y_pos + foot_h / 2.0, col);
            }
            gfx::draw_text(&mut pm, &fonts.regular, fs_sub, 44.0 * s, y_pos + foot_h / 2.0 + fs_sub * 0.35, txt, col);
            sidebar_hots.push(Hot { rect: (10.0 * s, y_pos, tab_w, foot_h), act });
        }

        self.sidebar_hots = sidebar_hots;
        self.content_hots = content_hots;
        self.pm = Some(pm);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<HoverTarget> {
        let (sb_w, _, _) = pane_geometry(self.w as f32, self.scale);
        if x < sb_w {
            return self
                .sidebar_hots
                .iter()
                .position(|h| x >= h.rect.0 && x < h.rect.0 + h.rect.2 && y >= h.rect.1 && y < h.rect.1 + h.rect.3)
                .map(HoverTarget::Sidebar);
        }
        let cy = y + self.scroll;
        self.content_hots
            .iter()
            .position(|h| x >= h.rect.0 && x < h.rect.0 + h.rect.2 && cy >= h.rect.1 && cy < h.rect.1 + h.rect.3)
            .map(HoverTarget::Content)
    }

    fn act_for(&self, target: HoverTarget) -> Option<Act> {
        match target {
            HoverTarget::Sidebar(i) => self.sidebar_hots.get(i).map(|h| h.act.clone()),
            HoverTarget::Content(i) => self.content_hots.get(i).map(|h| h.act.clone()),
        }
    }

    // ------------------------------------------------------------ applying

    /// Save `config.toml` and notify Dock/Menu bar when WinDock is active.
    fn apply(&mut self) {
        let disk = config::load();
        let mut cfg = self.cfg.clone();
        cfg.pinned = disk.pinned.clone();
        let old = disk;
        config::save(&cfg);
        self.cfg = cfg;
        if !should_run_live_side_effects(host::is_active()) {
            return;
        }
        if old.tray_host != self.cfg.tray_host {
            if self.cfg.tray_host {
                crate::tray::start(&self.cfg.tray_hidden);
            } else {
                crate::tray::stop();
            }
        }
        if old.tray_hidden != self.cfg.tray_hidden {
            crate::tray::set_hidden(&self.cfg.tray_hidden);
        }
        if old.hide_taskbar != self.cfg.hide_taskbar {
            if self.cfg.hide_taskbar && !host::keep_taskbar() {
                crate::taskbar::hide();
            } else {
                crate::taskbar::restore();
            }
        }
        util::post(&DOCK_HWND, WM_APP_RELOAD);
        util::post(&MENUBAR_HWND, WM_APP_RELOAD);
    }

    fn slider_to(&mut self, f: Field, x: f32) {
        let Some(h) = self.content_hots.iter().find(|h| matches!(h.act, Act::Slider(g) if g == f)) else { return };
        let pad = 12.0 * self.scale;
        let (tx, tw) = (h.rect.0 + pad, h.rect.2 - 2.0 * pad);
        let (lo, hi, _) = Self::range(f);
        let t = ((x - tx) / tw).clamp(0.0, 1.0);
        self.set_value(f, lo + t * (hi - lo));
        self.render();
        if !self.pending_apply {
            self.pending_apply = true;
            unsafe {
                SetTimer(Some(self.hwnd), T_APPLY, 120, None);
            }
        }
    }
}

fn draw_switch(pm: &mut Pixmap, tx: f32, mid: f32, tw: f32, th: f32, s: f32, on: bool, accent: Rgba) {
    let ty = mid - th / 2.0;
    if on {
        gfx::fill_rrect(pm, tx, ty, tw, th, th / 2.0, accent);
        gfx::fill_circle(pm, tx + tw - th / 2.0, mid, (th * 0.31).max(5.5 * s), [14, 18, 24, 255]);
    } else {
        if let Some(p) = gfx::rounded_rect(tx + 0.5, ty + 0.5, tw - 1.0, th - 1.0, th / 2.0) {
            gfx::stroke_path(pm, &p, [255, 255, 255, 145], 1.1 * s);
        }
        gfx::fill_circle(pm, tx + th / 2.0, mid, (th * 0.27).max(4.5 * s), [255, 255, 255, 195]);
    }
}

/// Run an action outside the Settings borrow (safe for modal menus / dialogs / host switches).
fn run(act: Act, hwnd: HWND, x: f32) {
    match act {
        Act::SelectTab(tab) => {
            with(|s| s.select_tab(tab));
        }
        Act::MasterToggle => {
            host::set_active(!host::is_active());
        }
        Act::SetAutostart(want) => {
            let ok = elevation::set_autostart(want);
            let now = elevation::autostart();
            with(|s| {
                s.autostart = now;
                s.build();
                s.render();
            });
            if !ok {
                unsafe {
                    MessageBoxW(
                        Some(hwnd),
                        w!("Không đổi được cách khởi động (có thể bạn đã từ chối hộp thoại quyền quản trị)."),
                        w!("WinDock"),
                        MB_OK | MB_ICONWARNING,
                    );
                }
            }
        }
        Act::ToggleStartMenu => {
            let want = !app_icon::start_menu_shortcut_exists();
            let _ = app_icon::set_start_menu_shortcut(want);
            let now = app_icon::start_menu_shortcut_exists();
            with(|s| {
                s.start_menu_shortcut = now;
                s.render();
            });
        }
        Act::Toggle(f) => {
            with(|s| {
                let c = &mut s.cfg;
                match f {
                    Field::ShowRunning => c.show_running = !c.show_running,
                    Field::Previews => c.window_previews = !c.window_previews,
                    Field::TrayHost => c.tray_host = !c.tray_host,
                    Field::HideTaskbar => c.hide_taskbar = !c.hide_taskbar,
                    Field::ReserveSpace => c.reserve_space = !c.reserve_space,
                    Field::Magnify => c.magnification = if c.magnification > 1.001 { 1.0 } else { 1.75 },
                    Field::StartButton => c.start_button = !c.start_button,
                    Field::TrashButton => c.trash_button = !c.trash_button,
                    Field::AllMonitors => c.all_monitors = !c.all_monitors,
                    Field::DockAllWindows => c.dock_all_windows = !c.dock_all_windows,
                    _ => {}
                }
                s.apply();
                if f == Field::TrayHost {
                    s.tray = crate::tray::programs();
                }
                if f == Field::TrayHost || f == Field::Magnify {
                    s.build();
                }
                s.render();
            });
        }
        Act::Slider(f) => {
            with(|s| {
                s.slider = Some(f);
                s.slider_to(f, x);
            });
            unsafe {
                SetCapture(hwnd);
            }
        }
        Act::Choice(f) => choice_menu(f, hwnd),
        Act::RunElevated => {
            if elevation::relaunch_elevated() {
                crate::quit();
            }
        }
        Act::TrayToggle(exe) => {
            with(|s| {
                let hidden = &mut s.cfg.tray_hidden;
                if let Some(i) = hidden.iter().position(|h| h.eq_ignore_ascii_case(&exe)) {
                    hidden.remove(i);
                } else {
                    hidden.push(exe.clone());
                }
                s.apply();
                s.render();
            });
        }
        Act::PinMove(i, d) => {
            with(|s| {
                s.cfg = config::load();
                let j = i as i32 + d;
                if j >= 0 && (j as usize) < s.cfg.pinned.len() && i < s.cfg.pinned.len() {
                    s.cfg.pinned.swap(i, j as usize);
                    config::save(&s.cfg);
                    if should_run_live_side_effects(host::is_active()) {
                        util::post(&DOCK_HWND, WM_APP_RELOAD);
                    }
                }
                s.load_lists();
                s.build();
                s.render();
            });
        }
        Act::PinOpenLocation(i) => {
            if let Some(loc) = with(|s| s.pins.get(i).and_then(|p| p.2.clone())).flatten() {
                util::open_file_location(&loc);
            }
        }
        Act::PinRemove(i) => {
            with(|s| {
                s.cfg = config::load();
                if i < s.cfg.pinned.len() {
                    let p = s.cfg.pinned.remove(i);
                    crate::browsers::delete_own_shortcut(&p);
                    config::save(&s.cfg);
                    if should_run_live_side_effects(host::is_active()) {
                        util::post(&DOCK_HWND, WM_APP_RELOAD);
                    }
                }
                s.hover = None;
                s.load_lists();
                s.build();
                s.render();
            });
        }
        Act::OpenConfig => {
            let p = config::path();
            util::launch("notepad.exe", Some(&format!("\"{}\"", p.display())));
        }
        Act::Restart => crate::restart(),
        Act::QuitApp => crate::quit(),
    }
}

fn choice_menu(f: Field, hwnd: HWND) {
    let Some((cfg, anchor)) = with(|s| {
        let anchor = s
            .content_hots
            .iter()
            .find(|h| matches!(h.act, Act::Choice(g) if g == f))
            .map(|h| {
                let mut pt = POINT { x: h.rect.0.round() as i32, y: (h.rect.1 + h.rect.3 - s.scroll).round() as i32 };
                unsafe {
                    let _ = ClientToScreen(hwnd, &mut pt);
                }
                crate::menu::Anchor::BelowLeft { x: pt.x, top: pt.y + (4.0 * s.scale).round() as i32 }
            })
            .unwrap_or_else(|| {
                let p = util::cursor_pos();
                crate::menu::Anchor::BelowLeft { x: p.x, top: p.y }
            });
        (s.cfg.clone(), anchor)
    }) else {
        return;
    };
    let entries: Vec<crate::menu::Entry> = match f {
        Field::DateFormat => date_options()
            .iter()
            .enumerate()
            .map(|(i, (v, l))| crate::menu::Entry::checked_item(i + 1, option_label(v, l, false), *v == cfg.date_format))
            .collect(),
        Field::TimeFormat => time_options()
            .iter()
            .enumerate()
            .map(|(i, (v, l))| crate::menu::Entry::checked_item(i + 1, option_label(v, l, true), *v == cfg.time_format))
            .collect(),
        _ => return,
    };
    let cmd = crate::menu::show(hwnd, anchor, &entries);
    if cmd == 0 {
        return;
    }
    let i = cmd - 1;
    match f {
        Field::DateFormat => {
            with(|s| {
                s.cfg.date_format = date_options()[i].0.to_string();
                s.apply();
                s.render();
            });
        }
        Field::TimeFormat => {
            with(|s| {
                s.cfg.time_format = time_options()[i].0.to_string();
                s.apply();
                s.render();
            });
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- window procedure

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            S.with(|c| {
                if let Ok(g) = c.try_borrow() {
                    if let Some(pm) = g.as_ref().and_then(|s| s.pm.as_ref()) {
                        gfx::blit(hdc, pm);
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            let scale = with(|s| s.scale).unwrap_or_else(|| util::primary_monitor().1);
            let mut r = RECT { left: 0, top: 0, right: (720.0 * scale) as i32, bottom: (500.0 * scale) as i32 };
            let _ = AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), (96.0 * scale) as u32);
            let mmi = &mut *(lp.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = r.right - r.left;
            mmi.ptMinTrackSize.y = r.bottom - r.top;
            LRESULT(0)
        }
        WM_SIZE => {
            let (nw, nh) = util::lparam_xy(lp);
            if nw > 0 && nh > 0 {
                with(|s| {
                    if s.w != nw || s.h != nh {
                        s.w = nw;
                        s.h = nh;
                        s.build();
                        s.render();
                    }
                });
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wp.0 & 0xFFFF) as u32;
            let suggested = *(lp.0 as *const RECT);
            with(|s| {
                s.scale = (dpi as f32 / 96.0).max(1.0);
                s.brand_icon = app_icon::render_pixmap((36.0 * s.scale).round() as u32);
                s.load_lists();
                s.build();
            });
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            with(|s| s.render());
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_xy(lp);
            with(|s| {
                if !s.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    s.tracking = true;
                }
                if let Some(f) = s.slider {
                    s.slider_to(f, x as f32);
                    return;
                }
                let h = s.hit(x as f32, y as f32);
                if h != s.hover {
                    s.hover = h;
                    let cursor = if h.is_some() { IDC_HAND } else { IDC_ARROW };
                    SetCursor(LoadCursorW(None, cursor).ok());
                    s.render();
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|s| {
                s.tracking = false;
                if s.hover.take().is_some() {
                    s.render();
                }
            });
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hand = with(|s| s.hover.is_some()).unwrap_or(false);
            if (lp.0 & 0xFFFF) as u32 == HTCLIENT {
                SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = util::lparam_xy(lp);
            let act = with(|s| s.hit(x as f32, y as f32).and_then(|t| s.act_for(t))).flatten();
            if let Some(a) = act {
                run(a, hwnd, x as f32);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let done = with(|s| finish_slider_drag(&mut s.slider, &mut s.pending_apply)).unwrap_or(false);
            if done {
                let _ = ReleaseCapture();
                let _ = KillTimer(Some(hwnd), T_APPLY);
                with(|s| s.apply());
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let done = with(|s| finish_slider_drag(&mut s.slider, &mut s.pending_apply)).unwrap_or(false);
            if done {
                let _ = KillTimer(Some(hwnd), T_APPLY);
                with(|s| s.apply());
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_APPLY => {
            let _ = KillTimer(Some(hwnd), T_APPLY);
            with(|s| {
                s.pending_apply = false;
                s.apply();
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f32;
            with(|s| {
                s.scroll -= delta / 120.0 * 60.0 * s.scale;
                s.clamp_scroll();
                s.hover = None;
                s.render();
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wp.0 as u16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if vk == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if ctrl && (b'1' as u16..=b'5' as u16).contains(&vk) {
                if let Some(tab) = Tab::from_index((vk - b'1' as u16) as usize) {
                    with(|s| s.select_tab(tab));
                    return LRESULT(0);
                }
            }
            let scroll_delta = match vk {
                v if v == VK_DOWN.0 => Some(56.0),
                v if v == VK_UP.0 => Some(-56.0),
                v if v == VK_NEXT.0 => Some(280.0),
                v if v == VK_PRIOR.0 => Some(-280.0),
                v if v == VK_HOME.0 => Some(-100_000.0),
                v if v == VK_END.0 => Some(100_000.0),
                _ => None,
            };
            if let Some(d) = scroll_delta {
                with(|s| {
                    s.scroll += d * s.scale;
                    s.clamp_scroll();
                    s.render();
                });
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) != 0 {
                refresh_lists();
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), T_APPLY);
            S.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(mut s) = g.take() {
                        if s.pending_apply {
                            s.pending_apply = false;
                            s.apply();
                        }
                        if let Some(ic) = s.hicon_big {
                            let _ = DestroyIcon(ic);
                        }
                        if let Some(ic) = s.hicon_small {
                            let _ = DestroyIcon(ic);
                        }
                    }
                }
            });
            util::post(&DOCK_HWND, WM_APP_REFRESH);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_apply_never_triggers_live_shell_side_effects() {
        assert!(!should_run_live_side_effects(false));
        assert!(should_run_live_side_effects(true));
    }

    #[test]
    fn tab_navigation_wraps_and_maps_digits() {
        assert_eq!(Tab::from_index(0), Some(Tab::Overview));
        assert_eq!(Tab::from_index(4), Some(Tab::Displays));
        assert_eq!(Tab::from_index(5), None);
    }

    #[test]
    fn content_width_stays_safe_at_minimum_window_size() {
        let (sb_w, cx, cw) = pane_geometry(720.0, 1.0);
        assert!(sb_w >= 200.0 && sb_w <= 230.0);
        assert!(cx >= sb_w);
        assert!(cw >= 440.0);
    }

    #[test]
    fn capture_loss_clears_active_slider_and_requests_apply() {
        let mut slider = Some(Field::IconSize);
        let mut pending = true;
        assert!(finish_slider_drag(&mut slider, &mut pending));
        assert_eq!(slider, None);
        assert!(!pending);
        assert!(!finish_slider_drag(&mut slider, &mut pending));
    }
}
