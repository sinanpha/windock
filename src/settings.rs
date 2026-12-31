//! The WinDock desktop application window ("WinDock").
//!
//! A pure-Rust `tiny-skia` Windows 11 Settings (Fluent Design) application window:
//! - Unified Mica-dark `#202020` surface seamlessly shared across caption, NavigationView, and content.
//! - Live Windows system accent color (adapted for dark mode) with neutral monochrome cards/controls.
//! - `Tổng quan` uses the Windows 11 Settings Home 2-column Bento layout (hero preview strip +
//!   responsive 2-column cards); detail tabs use individual Windows 11 `SettingsCard` rows with
//!   leading Fluent icons.

use crate::i18n::{tr, trf};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use tiny_skia::Pixmap;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL,
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app_icon;
use crate::apps;
use crate::config::{self, Config};
use crate::elevation::{self, Autostart};
use crate::gfx::{self, Rgba};
use crate::host;
use crate::search::{self, EditKey};
use crate::settings_frame;
use crate::theme;
use crate::util::{self, DOCK_HWND, MENUBAR_HWND, WM_APP_REFRESH, WM_APP_RELOAD};

const T_APPLY: usize = 1;
// Task Manager page layout (logical px)
const HEADER_H: f32 = 56.0;
const CARD_H_DESC: f32 = 64.0;
const CARD_H_PLAIN: f32 = 48.0;
const CARD_GAP: f32 = 2.0;
const SECTION_TOP: f32 = 28.0;
const SECTION_BOTTOM: f32 = 8.0;
const TABLE_HEADER_H: f32 = 32.0;
const TABLE_ROW_H: f32 = 40.0;

/// Left edge of each table column: the first after a 16px inset, the second at 48% of
/// the width, a third (controls) at the last 220px.
fn table_columns(cx: f32, cw: f32, n: usize, s: f32) -> Vec<f32> {
    let mut v = vec![cx + (16.0 * s).round(), cx + (cw * 0.48).round()];
    if n > 2 {
        v.push(cx + cw - (232.0 * s).round());
    }
    v.truncate(n.max(1));
    v
}

/// Command-bar buttons on the right of a page header (only existing actions).
/// (The Overview's on/off switch lives in its hero card, so it is not repeated here.)
fn header_commands(tab: Tab, _active: bool) -> Vec<(char, &'static str, Act)> {
    match tab {
        Tab::Overview => vec![
            ('\u{E72C}', tr("Khởi động lại"), Act::Restart),
        ],
        _ => vec![],
    }
}

/// Hover delay before a compact NavigationView item shows its name.
const T_NAV_TIP: usize = 2;
/// Search box caret blink (only while the search box has focus).
const T_CARET: usize = 3;
const WM_SETTINGS_AUTOSTART: u32 = WM_APP + 40;

static AUTOSTART_QUERY_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn autostart_to_wparam(mode: Autostart) -> usize {
    match mode {
        Autostart::Off => 0,
        Autostart::Normal => 1,
        Autostart::Admin => 2,
    }
}

fn autostart_from_wparam(v: usize) -> Autostart {
    match v {
        1 => Autostart::Normal,
        2 => Autostart::Admin,
        _ => Autostart::Off,
    }
}

fn spawn_autostart_query(hwnd: HWND) {
    if AUTOSTART_QUERY_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let mode = elevation::autostart();
        AUTOSTART_QUERY_IN_FLIGHT.store(false, Ordering::Release);
        let h = HWND(raw as *mut _);
        unsafe {
            if IsWindow(Some(h)).as_bool() {
                let _ = PostMessageW(Some(h), WM_SETTINGS_AUTOSTART, WPARAM(autostart_to_wparam(mode)), LPARAM(0));
            }
        }
    });
}

// Authentic Windows 11 Dark (Fluent 2 / WinUI 3) translucent tokens over Mica Alt
const BASE_BG_FALLBACK: Rgba = [32, 32, 32, 255]; // Opaque fallback on older Windows without Mica
const LAYER_BG: Rgba = [58, 58, 58, 115]; // LayerOnMicaBaseAltFillColorDefault (#733A3A3A, Task Manager)
const LAYER_BG_FALLBACK: Rgba = [39, 39, 39, 255];
const LAYER_BORDER: Rgba = [255, 255, 255, 16];
const CARD_BG: Rgba = [255, 255, 255, 13]; // CardBackgroundFillColorDefault
const CARD_HOVER: Rgba = [255, 255, 255, 21]; // SubtleFillColorSecondary over card
const CARD_BORDER: Rgba = [255, 255, 255, 15]; // CardStrokeColorDefault
const DIVIDER: Rgba = [255, 255, 255, 16]; // DividerStrokeColorDefault
const CONTROL_BG: Rgba = [255, 255, 255, 15]; // ControlFillColorDefault
const CONTROL_HOVER: Rgba = [255, 255, 255, 23]; // ControlFillColorSecondary
const CONTROL_BORDER: Rgba = [255, 255, 255, 20]; // ControlStrokeColorDefault
const CONTROL_TOP_RIM: Rgba = [255, 255, 255, 30]; // ControlStrokeColorSecondary (top highlight)
const SEGMENT_WELL: Rgba = [0, 0, 0, 56]; // Subtle recessed well over Mica layer
const TEXT: Rgba = [255, 255, 255, 255];
const TEXT_SEC: Rgba = [255, 255, 255, 200]; // TextFillColorSecondary
const TEXT_MUTED: Rgba = [255, 255, 255, 148]; // TextFillColorTertiary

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
            Tab::Overview => tr("Tổng quan"),
            Tab::Dock => tr("Dock"),
            Tab::MenuBar => tr("Menu bar"),
            Tab::Pins => tr("App đã ghim"),
            Tab::Displays => tr("Màn hình"),
        }
    }

    #[allow(dead_code)] // indexed by search (Task 7)
    fn subtitle(self) -> &'static str {
        match self {
            Tab::Overview => tr("Trạng thái WinDock, khởi động cùng Windows và tích hợp hệ thống"),
            Tab::Dock => tr("Kích thước, hiệu ứng phóng to, nút Start, thùng rác và xem trước cửa sổ"),
            Tab::MenuBar => tr("Thanh trên cùng, định dạng ngày giờ và quản lý icon khay hệ thống"),
            Tab::Pins => tr("Sắp xếp ứng dụng đã ghim (cũng có thể kéo thả trực tiếp trên Dock)"),
            Tab::Displays => tr("Màn hình đang kết nối và cách hiển thị trên nhiều màn hình"),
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
    IconScale,
    IconGap,
    Magnification,
    DockOpacity,
    ShowRunning,
    Previews,
    MenubarHeight,
    MenubarOpacity,
    TrayIconSize,
    TrayHost,
    DateFormat,
    TimeFormat,
    HideTaskbar,
    ReserveSpace,
    ExplorerSingleWindow,
    AllMonitors,
    DockAllWindows,
    Magnify,
    StartButton,
    TrashButton,
    DesktopButton,
    MacPanels,
    Language,
}

impl Field {
    fn glyph(self) -> char {
        match self {
            Field::IconSize => '\u{E740}',
            Field::IconScale => '\u{E73F}',
            Field::IconGap => '\u{E8A9}',
            Field::Magnification | Field::Magnify => '\u{E8A3}',
            Field::DockOpacity | Field::MenubarOpacity => '\u{E790}',
            Field::ShowRunning => '\u{E737}',
            Field::Previews => '\u{E8B9}',
            Field::MenubarHeight => '\u{E740}',
            Field::TrayIconSize => '\u{E8B3}',
            Field::TrayHost => '\u{EA8F}',
            Field::DateFormat => '\u{E787}',
            Field::TimeFormat => '\u{E823}',
            Field::HideTaskbar => '\u{ED1A}',
            Field::ReserveSpace => '\u{E740}',
            Field::ExplorerSingleWindow => '\u{E8DA}',
            Field::AllMonitors => '\u{E7F4}',
            Field::DockAllWindows => '\u{E737}',
            Field::StartButton => '\u{E80F}',
            Field::TrashButton => '\u{E74D}',
            Field::DesktopButton => '\u{E7F4}',
            Field::MacPanels => '\u{E9E9}',
            Field::Language => '\u{E774}',
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    Section(String),
    /// Column titles of a Task Manager table.
    TableHeader(Vec<&'static str>),
    Info(String),
    Toggle(Field),
    Slider(Field),
    Choice(Field),
    Tray(usize),
    Pin(usize),
    MonitorInfo(usize),
}

struct Row {
    kind: Kind,
    icon: Option<char>,
    label: String,
    sub: String,
    y: f32,
    h: f32,
}

#[derive(Clone, Debug, PartialEq)]
enum Act {
    SelectTab(Tab),
    /// Hover-only target (a table row): highlights, does nothing on click.
    Noop,
    ToggleNav,
    MasterToggle,
    SetAutostart(Autostart),
    ToggleStartMenu,
    Toggle(Field),
    Slider(Field),
    Choice(Field),
    RunElevated,
    SetTrayState(String, crate::tray::TrayPlacement),
    PinMove(usize, i32),
    PinOpenLocation(usize),
    PinRemove(usize),
    OpenConfig,
    MergeExplorerNow,
    Restart,
    QuitApp,
}

/// Clickable hit target (content targets store un-scrolled content coordinates).
struct Hot {
    rect: (f32, f32, f32, f32),
    act: Act,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HoverTarget {
    Sidebar(usize),
    Content(usize),
    /// A command-bar button in the fixed page header.
    Header(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HomeColumns {
    two_col: bool,
    left_x: f32,
    left_w: f32,
    right_x: f32,
    right_w: f32,
    gutter: f32,
}

struct Settings {
    hwnd: HWND,
    mica: bool,
    cfg: Config,
    tab: Tab,
    autostart: Autostart,
    start_menu_shortcut: bool,
    accent: Rgba,
    scale: f32,
    w: i32,
    h: i32,
    scroll: f32,
    content_h: f32,
    rows: Vec<Row>,
    sidebar_hots: Vec<Hot>,
    content_hots: Vec<Hot>,
    /// Command-bar buttons of the fixed page header (body coordinates, not scrolled).
    header_hots: Vec<Hot>,
    hover: Option<HoverTarget>,
    tracking: bool,
    slider: Option<Field>,
    pending_apply: bool,
    skip_next_activate: bool,
    pm: Option<Pixmap>,
    /// Navigation pane + content, composited under the custom title bar.
    body_pm: Option<Pixmap>,
    /// 16px app icon for the title bar.
    title_icon: Pixmap,
    window_active: bool,
    search_hover: bool,
    /// Caption button under the mouse / held down (WinDock draws its own window buttons).
    caption_hover: Option<settings_frame::CaptionButton>,
    caption_pressed: Option<settings_frame::CaptionButton>,
    /// `TrackMouseEvent` armed for the non-client caption buttons.
    nc_tracking: bool,
    /// NavigationView collapsed to icons by the hamburger button.
    nav_compact: bool,
    search: Option<SearchState>,
    brand_icon: Pixmap,
    hicon_big: Option<HICON>,
    hicon_small: Option<HICON>,
    tray: Vec<(String, String, Option<Rc<Pixmap>>)>,
    pins: Vec<(String, String, Option<String>, Option<Rc<apps::IconSet>>)>,
    pins_sig: (Vec<String>, i32),
    monitors: Vec<util::Monitor>,
}

thread_local! {
    static S: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

/// The window at a size in points, on its first page.
#[cfg(test)]
pub(crate) fn picture(size: (f32, f32), scale: f32, language: &str) -> Pixmap {
    host::pretend_active();
    let mut s = tests::test_settings(Tab::Overview, scale);
    (s.w, s.h) = ((size.0 * scale) as i32, (size.1 * scale) as i32);
    s.mica = false;
    s.accent = [10, 132, 255, 255];
    s.autostart = Autostart::Normal;
    s.start_menu_shortcut = true;
    s.title_icon = app_icon::render_pixmap(settings_frame::frame_metrics(scale).icon_size as u32);
    s.brand_icon = app_icon::render_pixmap((40.0 * scale).round() as u32);
    s.monitors = util::monitors().into_iter().take(1).collect();
    s.cfg.explorer_single_window = true;
    s.cfg.icon_size = 44.0;
    s.cfg.language = language.into();
    s.pins = (0..10).map(|_| Default::default()).collect();
    s.build();
    s.render();
    s.pm.take().unwrap()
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

/// Geometry of the seamless 2-pane Windows 11 Settings layout in physical px:
/// `(sidebar_w, content_x, content_w)`.
fn pane_geometry(win_w: f32, scale: f32, user_compact: bool) -> (f32, f32, f32) {
    let sidebar_w = settings_frame::nav_geometry(win_w, scale, user_compact).pane_w;
    let pad = (24.0 * scale).round();
    let content_x = sidebar_w + pad;
    let content_w = (win_w - sidebar_w - 2.0 * pad).max(200.0 * scale);
    (sidebar_w, content_x, content_w)
}

/// Between the cards of the `Tổng quan` tab.
const TILE_GAP: f32 = 12.0;

/// Responsive 2-column Bento geometry for the Windows 11 Home (`Tổng quan`) tab.
fn home_columns(cx: f32, cw: f32, scale: f32) -> HomeColumns {
    let gutter = (TILE_GAP * scale).round(); // as between the tiles above
    if cw >= 580.0 * scale {
        let left_w = ((cw - gutter) / 2.0).floor();
        let right_w = cw - left_w - gutter;
        HomeColumns {
            two_col: true,
            left_x: cx,
            left_w,
            right_x: cx + left_w + gutter,
            right_w,
            gutter,
        }
    } else {
        HomeColumns {
            two_col: false,
            left_x: cx,
            left_w: cw,
            right_x: cx,
            right_w: cw,
            gutter,
        }
    }
}

// ---------------------------------------------------------------- public

/// Re-read config, active status, tray programs, pins, and monitors (when the window is open).
/// Never runs synchronous `schtasks.exe` on the UI thread; autostart is queried asynchronously on activation.
pub fn refresh_lists() {
    with(|s| {
        if s.slider.is_none() {
            s.cfg = config::load();
            s.start_menu_shortcut = app_icon::start_menu_shortcut_exists();
            s.load_lists();
            s.build();
            s.render();
        }
    });
}

/// Destroy the Settings window cleanly (flushing any pending slider edits and releasing buffers).
pub fn close() {
    if let Some(h) = with(|s| s.hwnd) {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

/// Open the WinDock app window (or bring it to the front).
pub fn open() {
    open_at(None);
}

/// Open the WinDock app window directly on the Menu bar tab (e.g. from the tray overflow chevron).
pub fn open_menubar_tab() {
    open_at(Some(Tab::MenuBar));
}

fn open_at(initial_tab: Option<Tab>) {
    if let Some(h) = with(|s| s.hwnd) {
        with(|s| {
            s.skip_next_activate = true;
            if let Some(tab) = initial_tab {
                if s.tab != tab {
                    s.tab = tab;
                    s.scroll = 0.0;
                    s.hover = None;
                }
            }
        });
        refresh_lists();
        spawn_autostart_query(h);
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
        let cw = ((960.0 * scale) as i32).min(work.right - work.left - (48.0 * scale) as i32);
        let ch = ((680.0 * scale) as i32).min(work.bottom - work.top - (60.0 * scale) as i32);
        // No WS_SYSMENU: without it Windows draws no caption buttons, so only ours show.
        // (Minimize / maximize still work: we call ShowWindow, and HTMAXBUTTON keeps Snap Layouts.)
        let style = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 & !WS_SYSMENU.0);
        let mut r = RECT { left: 0, top: 0, right: cw, bottom: ch };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), (96.0 * scale) as u32);
        let (def_w, def_h) = (r.right - r.left, r.bottom - r.top);
        let mon_rects: Vec<RECT> = util::monitors().into_iter().map(|m| m.rect).collect();
        let min_w = (640.0 * scale).round() as i32;
        let min_h = (480.0 * scale).round() as i32;
        let (x, y, ww, wh) = crate::window_state::clamp_window_bounds(
            crate::window_state::settings_bounds(),
            &mon_rects,
            work,
            def_w,
            def_h,
            min_w,
            min_h,
        );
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
        // The saved bounds may sit on a monitor with another DPI than the primary one, and no
        // WM_DPICHANGED comes for where a window is created: draw at the window's own DPI.
        let scale = {
            let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
            if dpi >= 96 {
                dpi as f32 / 96.0
            } else {
                scale
            }
        };
        let mica = gfx::style_app_window_mica(hwnd, [BASE_BG_FALLBACK[0], BASE_BG_FALLBACK[1], BASE_BG_FALLBACK[2]]);
        // Task Manager frame: our 48px title bar is client area, caption buttons included.
        extend_frame(hwnd, scale, mica);
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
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
            mica,
            cfg: config::load(),
            tab: initial_tab.unwrap_or(Tab::Overview),
            autostart: elevation::autostart_fast(),
            start_menu_shortcut: app_icon::start_menu_shortcut_exists(),
            accent: gfx::accent(),
            scale,
            w: actual_w,
            h: actual_h,
            scroll: 0.0,
            content_h: 0.0,
            rows: vec![],
            sidebar_hots: vec![],
            content_hots: vec![],
            header_hots: vec![],
            hover: None,
            tracking: false,
            slider: None,
            pending_apply: false,
            skip_next_activate: true,
            pm: None,
            body_pm: None,
            title_icon: app_icon::render_pixmap(settings_frame::frame_metrics(scale).icon_size as u32),
            window_active: true,
            search_hover: false,
            caption_hover: None,
            caption_pressed: None,
            nc_tracking: false,
            nav_compact: false,
            search: None,
            brand_icon: app_icon::render_pixmap((40.0 * scale).round() as u32),
            hicon_big,
            hicon_small,
            tray: vec![],
            pins: vec![],
            pins_sig: (vec![], 0),
            monitors: vec![],
        };
        s.load_lists();
        s.build();
        s.render();
        S.with(|c| *c.borrow_mut() = Some(s));
        spawn_autostart_query(hwnd);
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
        ("", tr("Theo Windows")),
    ]
}

fn time_options() -> Vec<(&'static str, &'static str)> {
    vec![("", tr("Theo Windows")), ("HH:mm", ""), ("h:mm tt", ""), ("HH:mm:ss", "")]
}

fn sample(fmt: &str, time: bool) -> String {
    let mut buf = [0u16; 80];
    let f = util::wide(fmt);
    let p = if fmt.is_empty() { PCWSTR::null() } else { PCWSTR(f.as_ptr()) };
    unsafe {
        if time {
            let flags = if fmt.is_empty() { TIME_NOSECONDS } else { TIME_FORMAT_FLAGS(0) };
            GetTimeFormatEx(PCWSTR::null(), flags, None, p, Some(&mut buf));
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

/// The `language` setting's choices: "auto" (Windows' language), then each language by its
/// own name.
fn language_options() -> Vec<(&'static str, String)> {
    let mut v = vec![("auto", trf("Theo Windows ({})", &[&crate::i18n::windows_lang().native_name()]))];
    v.extend(crate::i18n::Lang::ALL.iter().map(|l| (l.code(), l.native_name().to_string())));
    v
}

fn autostart_desc(a: Autostart) -> &'static str {
    match a {
        Autostart::Off => tr("Không tự chạy khi mở máy"),
        Autostart::Normal => tr("Tự chạy khi đăng nhập Windows (quyền thường)"),
        Autostart::Admin => tr("Tự chạy quyền quản trị qua Task Scheduler, không hiện UAC"),
    }
}

fn pin_subtitle(path: &str, target: Option<&str>) -> String {
    let lower = path.to_lowercase();
    if lower.starts_with("shell:appsfolder\\") {
        return tr("Ứng dụng Microsoft Store").into();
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

/// Title-bar search in progress.
struct SearchState {
    edit: search::EditState,
    /// Page to return to when the search is cleared (Esc).
    return_tab: Tab,
    focused: bool,
    /// Ctrl+A pressed: the next character or Backspace replaces everything.
    select_all: bool,
    caret_on: bool,
}

/// Lays out Task Manager page rows top to bottom (logical sizes × scale).
struct Lay {
    rows: Vec<Row>,
    y: f32,
    s: f32,
}
impl Lay {
    fn section(&mut self, title: impl Into<String>) {
        if !self.rows.is_empty() {
            // 28px above a group (the previous card already added its 2px gap)
            self.y += ((SECTION_TOP - CARD_GAP) * self.s).round();
        }
        let h = (20.0 * self.s).round();
        self.rows.push(Row {
            kind: Kind::Section(title.into()),
            icon: None,
            label: String::new(),
            sub: String::new(),
            y: self.y,
            h,
        });
        self.y += h + (SECTION_BOTTOM * self.s).round();
    }
    /// Task Manager table header: column titles over a divider, 32px.
    fn table_header(&mut self, cols: Vec<&'static str>) {
        if !self.rows.is_empty() {
            self.y += ((SECTION_BOTTOM - CARD_GAP) * self.s).round();
        }
        let h = (TABLE_HEADER_H * self.s).round();
        self.rows.push(Row { kind: Kind::TableHeader(cols), icon: None, label: String::new(), sub: String::new(), y: self.y, h });
        self.y += h;
    }
    /// Task Manager table row, 40px, no gap.
    fn table_row(&mut self, kind: Kind, label: &str, sub: &str) {
        let h = (TABLE_ROW_H * self.s).round();
        self.rows.push(Row { kind, icon: None, label: label.into(), sub: sub.into(), y: self.y, h });
        self.y += h;
    }
    /// WinUI SettingsCard: 64px with a description, 48px without, 2px apart.
    fn card(&mut self, kind: Kind, icon: Option<char>, label: &str, sub: &str, _h: f32) {
        let base = if sub.is_empty() { CARD_H_PLAIN } else { CARD_H_DESC };
        let hp = (base * self.s).round();
        self.rows.push(Row { kind, icon, label: label.into(), sub: sub.into(), y: self.y, h: hp });
        self.y += hp + (CARD_GAP * self.s).round();
    }
}

impl Settings {
    fn load_lists(&mut self) {
        self.tray = crate::tray::programs();
        self.monitors = util::monitors();
        let small = (24.0 * self.scale).round() as i32;
        if self.pins_sig.0 == self.cfg.pinned && self.pins_sig.1 == small {
            return;
        }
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
        self.pins_sig = (self.cfg.pinned.clone(), small);
    }

    fn value(&self, f: Field) -> f32 {
        let c = &self.cfg;
        match f {
            Field::IconSize => c.icon_size,
            Field::IconScale => c.icon_scale.clamp(0.65, 1.0),
            Field::IconGap => c.icon_gap,
            Field::Magnification => c.magnification,
            Field::DockOpacity => c.dock_opacity as f32,
            Field::MenubarHeight => c.menubar_height,
            Field::MenubarOpacity => c.menubar_opacity as f32,
            Field::TrayIconSize => c.tray_icon_size,
            _ => 0.0,
        }
    }

    fn range(f: Field) -> (f32, f32, f32) {
        match f {
            Field::IconSize => (24.0, 96.0, 2.0),
            Field::IconScale => (0.65, 1.0, 0.02),
            Field::IconGap => (0.0, 32.0, 1.0),
            Field::Magnification => (1.1, 2.5, 0.05),
            Field::DockOpacity | Field::MenubarOpacity => (0.0, 255.0, 1.0),
            Field::MenubarHeight => (22.0, 40.0, 1.0),
            Field::TrayIconSize => (12.0, 24.0, 1.0),
            _ => (0.0, 1.0, 1.0),
        }
    }

    fn value_text(&self, f: Field) -> String {
        let v = self.value(f);
        match f {
            Field::IconSize | Field::MenubarHeight | Field::IconGap | Field::TrayIconSize => format!("{} px", v.round()),
            Field::IconScale => format!("{:.0}%", v * 100.0),
            Field::Magnification if v <= 1.001 => tr("Tắt").into(),
            Field::Magnification => format!("{:.0}%", v * 100.0),
            Field::DockOpacity | Field::MenubarOpacity => format!("{:.0}%", v / 255.0 * 100.0),
            _ => String::new(),
        }
    }

    fn set_value(&mut self, f: Field, v: f32) -> bool {
        let (lo, hi, step) = Self::range(f);
        let v = ((v.clamp(lo, hi) - lo) / step).round() * step + lo;
        let c = &mut self.cfg;
        match f {
            Field::IconSize => {
                if (c.icon_size - v).abs() < 0.001 { return false; }
                c.icon_size = v;
            }
            Field::IconScale => {
                let nv = (v * 100.0).round() / 100.0;
                if (c.icon_scale - nv).abs() < 0.001 { return false; }
                c.icon_scale = nv;
            }
            Field::IconGap => {
                if (c.icon_gap - v).abs() < 0.001 { return false; }
                c.icon_gap = v;
            }
            Field::Magnification => {
                let nv = (v * 100.0).round() / 100.0;
                if (c.magnification - nv).abs() < 0.001 { return false; }
                c.magnification = nv;
            }
            Field::DockOpacity => {
                let nv = v as u8;
                if c.dock_opacity == nv { return false; }
                c.dock_opacity = nv;
            }
            Field::MenubarHeight => {
                if (c.menubar_height - v).abs() < 0.001 { return false; }
                c.menubar_height = v;
            }
            Field::MenubarOpacity => {
                let nv = v as u8;
                if c.menubar_opacity == nv { return false; }
                c.menubar_opacity = nv;
            }
            Field::TrayIconSize => {
                if (c.tray_icon_size - v).abs() < 0.001 { return false; }
                c.tray_icon_size = v;
            }
            _ => return false,
        }
        true
    }

    fn toggle_value(&self, f: Field) -> bool {
        let c = &self.cfg;
        match f {
            Field::ShowRunning => c.show_running,
            Field::Previews => c.window_previews,
            Field::TrayHost => c.tray_host,
            Field::HideTaskbar => c.hide_taskbar,
            Field::ReserveSpace => c.reserve_space,
            Field::ExplorerSingleWindow => c.explorer_single_window,
            Field::Magnify => c.magnification > 1.001,
            Field::StartButton => c.start_button,
            Field::TrashButton => c.trash_button,
            Field::DesktopButton => c.desktop_button,
            Field::MacPanels => c.mac_panels,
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
            Field::Language => language_options()
                .into_iter()
                .find(|(code, _)| *code == self.cfg.language)
                .map(|(_, label)| label)
                .unwrap_or_else(|| language_options()[0].1.clone()),
            _ => String::new(),
        }
    }

    fn select_tab(&mut self, tab: Tab) {
        // leaving a search always rebuilds, even when re-selecting the page it started from
        let was_searching = self.search.take().is_some();
        if was_searching || self.tab != tab {
            self.tab = tab;
            self.scroll = 0.0;
            self.hover = None;
            self.load_lists();
            self.build();
            self.render();
        }
    }

    /// Lay out individual Windows 11 `SettingsCard` rows for detail tabs.
    /// (`Tab::Overview` uses the dedicated 2-column Bento renderer.)
    fn build(&mut self) {
        if self.search.as_ref().is_some_and(|q| !q.edit.text.trim().is_empty()) {
            self.build_search_results();
            return;
        }
        let lay = self.layout_rows(self.tab);
        self.rows = lay.rows;
        if self.tab == Tab::Overview {
            // Overview's height is measured by render_home (which also clamps the scroll): the
            // row layout's height is not the page's, and clamping to it jumped to the top.
            return;
        }
        self.content_h = lay.y + 24.0 * self.scale;
        self.clamp_scroll();
    }

    fn searching(&self) -> bool {
        self.search.as_ref().is_some_and(|q| !q.edit.text.trim().is_empty())
    }

    fn start_search(&mut self) {
        match self.search.as_mut() {
            Some(q) => q.focused = true,
            None => {
                self.search = Some(SearchState {
                    edit: search::EditState::default(),
                    return_tab: self.tab,
                    focused: true,
                    select_all: false,
                    caret_on: true,
                })
            }
        }
    }

    /// Clear the search and go back to the page the user was on.
    fn end_search(&mut self) {
        if let Some(q) = self.search.take() {
            self.tab = q.return_tab;
        }
        self.scroll = 0.0;
        self.hover = None;
        self.build();
    }

    fn search_key(&mut self, k: EditKey) {
        let Some(q) = self.search.as_mut() else { return };
        let k = match (std::mem::take(&mut q.select_all), k) {
            (true, EditKey::Char(c)) => EditKey::SelectAllThenChar(c),
            (true, EditKey::Backspace | EditKey::Delete) => {
                q.edit = search::EditState::default();
                EditKey::Home
            }
            (_, k) => k,
        };
        q.edit.apply(k);
        q.caret_on = true;
        self.scroll = 0.0;
        self.hover = None;
        self.build();
    }

    #[cfg(test)]
    fn search_type(&mut self, text: &str) {
        for c in text.chars() {
            self.search_key(EditKey::Char(c));
        }
    }

    fn page_title(&self) -> String {
        match &self.search {
            Some(q) if self.searching() => trf("Kết quả cho “{}”", &[&q.edit.text.trim()]),
            _ => self.tab.title().to_string(),
        }
    }

    /// Search results: matching cards and table rows of every page, grouped by page name.
    fn build_search_results(&mut self) {
        let query = self.search.as_ref().map(|q| q.edit.text.trim().to_string()).unwrap_or_default();
        let s = self.scale;
        let mut out = Lay { rows: vec![], y: (HEADER_H * s).round(), s };
        for tab in Tab::ALL {
            // the page name matches: show the whole page (spec 5.6 matches title, description, page name)
            let page_hit = search::matches(&query, tab.title());
            let matched: Vec<Row> = self
                .layout_rows(tab)
                .rows
                .into_iter()
                .filter(|r| !matches!(r.kind, Kind::Section(_) | Kind::TableHeader(_) | Kind::Info(_)))
                .filter(|r| page_hit || search::matches(&query, &format!("{} {}", r.label, r.sub)))
                .collect();
            if matched.is_empty() {
                continue;
            }
            out.section(tab.title());
            let (mut pins_head, mut tray_head) = (false, false);
            for r in matched {
                match r.kind {
                    Kind::Pin(_) => {
                        if !std::mem::replace(&mut pins_head, true) {
                            out.table_header(vec![tr("Tên"), tr("Vị trí")]);
                        }
                        out.table_row(r.kind, &r.label, &r.sub);
                    }
                    Kind::Tray(_) => {
                        if !std::mem::replace(&mut tray_head, true) {
                            out.table_header(vec![tr("Tên"), tr("Tiến trình"), tr("Hiển thị")]);
                        }
                        out.table_row(r.kind, &r.label, &r.sub);
                    }
                    _ => out.card(r.kind, r.icon, &r.label, &r.sub, 0.0),
                }
            }
        }
        if out.rows.is_empty() {
            let msg = trf("Không tìm thấy cài đặt nào cho “{}”", &[&query]);
            out.card(Kind::Info(msg), Some('\u{E721}'), "", "", 0.0);
        }
        self.content_h = out.y + 24.0 * s;
        self.rows = out.rows;
        self.clamp_scroll();
    }

    /// The rows of one page (empty for the Overview, which draws itself).
    fn layout_rows(&self, tab: Tab) -> Lay {
        let s = self.scale;
        let active = host::is_active();
        let mut lay = Lay { rows: vec![], y: (HEADER_H * s).round(), s };
        if tab == Tab::Overview {
            return lay;
        }

        match tab {
            Tab::Overview => {}
            Tab::Dock => {
                lay.section(tr("Kích thước & Giao diện"));
                lay.card(
                    Kind::Slider(Field::IconSize),
                    Some(Field::IconSize.glyph()),
                    tr("Cỡ icon"),
                    tr("Kích thước ô mặc định của mỗi biểu tượng trên Dock"),
                    64.0,
                );
                lay.card(
                    Kind::Slider(Field::IconScale),
                    Some(Field::IconScale.glyph()),
                    tr("Độ gọn icon trong ô"),
                    tr("Thu nhỏ hoặc phóng rộng biểu tượng bên trong ô mà vẫn giữ nguyên cỡ thanh Dock"),
                    64.0,
                );
                lay.card(
                    Kind::Slider(Field::IconGap),
                    Some(Field::IconGap.glyph()),
                    tr("Khoảng cách giữa các icon"),
                    tr("Khoảng trống ngang giữa hai biểu tượng liền kề"),
                    62.0,
                );
                lay.card(
                    Kind::Slider(Field::DockOpacity),
                    Some(Field::DockOpacity.glyph()),
                    tr("Độ đậm nền dock"),
                    tr("Điều chỉnh độ trong suốt của thanh nền Dock"),
                    62.0,
                );

                lay.section(tr("Thành phần hiển thị"));
                lay.card(
                    Kind::Toggle(Field::StartButton),
                    Some(Field::StartButton.glyph()),
                    tr("Nút Start"),
                    tr("Logo Windows ở đầu dock: bấm mở Start, chuột phải mở menu Win+X"),
                    64.0,
                );
                lay.card(
                    Kind::Toggle(Field::DesktopButton),
                    Some(Field::DesktopButton.glyph()),
                    tr("Màn hình nền"),
                    tr("Ở cuối dock: bấm để hiện desktop, bấm lần nữa để mở lại các cửa sổ"),
                    64.0,
                );
                lay.card(
                    Kind::Toggle(Field::TrashButton),
                    Some(Field::TrashButton.glyph()),
                    tr("Thùng rác"),
                    tr("Ở cuối dock: bấm để mở, kéo thả file vào để xóa"),
                    64.0,
                );
                lay.card(
                    Kind::Toggle(Field::ShowRunning),
                    Some(Field::ShowRunning.glyph()),
                    tr("Hiện ứng dụng đang chạy"),
                    tr("Hiển thị thêm các cửa sổ đang mở chưa được ghim"),
                    64.0,
                );

                lay.section(tr("Hiệu ứng & Xem trước"));
                lay.card(
                    Kind::Toggle(Field::Magnify),
                    Some(Field::Magnify.glyph()),
                    tr("Phóng to khi rê chuột"),
                    tr("Tắt để chỉ làm sáng ô icon gọn như taskbar Windows 11"),
                    64.0,
                );
                if self.cfg.magnification > 1.001 {
                    lay.card(
                        Kind::Slider(Field::Magnification),
                        Some(Field::Magnification.glyph()),
                        tr("Mức phóng to"),
                        tr("Tỉ lệ phóng đại tối đa khi di chuột qua biểu tượng"),
                        62.0,
                    );
                }
                lay.card(
                    Kind::Toggle(Field::Previews),
                    Some(Field::Previews.glyph()),
                    tr("Xem trước cửa sổ"),
                    tr("Rê chuột lên icon để xem ảnh trực tiếp các cửa sổ đang mở"),
                    64.0,
                );
            }
            Tab::MenuBar => {
                lay.section(tr("Thanh trên cùng & Đồng hồ"));
                lay.card(
                    Kind::Slider(Field::MenubarHeight),
                    Some(Field::MenubarHeight.glyph()),
                    tr("Chiều cao thanh"),
                    tr("Độ cao của Menu bar ở cạnh trên màn hình"),
                    62.0,
                );
                lay.card(
                    Kind::Slider(Field::MenubarOpacity),
                    Some(Field::MenubarOpacity.glyph()),
                    tr("Độ đậm nền"),
                    tr("Điều chỉnh độ trong suốt của nền Menu bar"),
                    62.0,
                );
                lay.card(
                    Kind::Choice(Field::DateFormat),
                    Some(Field::DateFormat.glyph()),
                    tr("Định dạng ngày"),
                    tr("Cách hiển thị ngày ở góc phải Menu bar"),
                    62.0,
                );
                lay.card(
                    Kind::Choice(Field::TimeFormat),
                    Some(Field::TimeFormat.glyph()),
                    tr("Định dạng giờ"),
                    tr("Cách hiển thị đồng hồ trên Menu bar"),
                    62.0,
                );

                lay.card(
                    Kind::Toggle(Field::MacPanels),
                    Some(Field::MacPanels.glyph()),
                    tr("Bảng kiểu macOS"),
                    tr("Bấm nút trạng thái, Wi-Fi, pin hay ngày giờ thì mở bảng kiểu macOS thay cho bảng của Windows"),
                    64.0,
                );

                lay.section(tr("Khay hệ thống"));
                lay.card(
                    Kind::Toggle(Field::TrayHost),
                    Some(Field::TrayHost.glyph()),
                    tr("Hiện icon khay hệ thống"),
                    tr("Chọn hiện trên thanh, đưa vào ngăn thu gọn (⌄) hoặc ẩn hẳn · Chuột giữa lên icon để chuyển nhanh · Kéo icon để đổi chỗ"),
                    64.0,
                );
                if self.cfg.tray_host {
                    lay.card(
                        Kind::Slider(Field::TrayIconSize),
                        Some(Field::TrayIconSize.glyph()),
                        tr("Kích thước icon khay"),
                        tr("Cỡ icon khay trên Menu bar · tự thu nhỏ nếu thanh thấp hơn"),
                        62.0,
                    );
                }
                if !active {
                    lay.card(
                        Kind::Info(tr("WinDock đang tạm tắt — danh sách icon khay sẽ tự cập nhật khi bạn bật lại WinDock.").into()),
                        Some('\u{E946}'),
                        "",
                        "",
                        54.0,
                    );
                } else if !self.cfg.tray_host {
                    lay.card(
                        Kind::Info(tr("Bật mục trên để chọn hiện hoặc ẩn từng icon khay.").into()),
                        Some('\u{E946}'),
                        "",
                        "",
                        52.0,
                    );
                } else if self.tray.is_empty() {
                    lay.card(
                        Kind::Info(tr("Chưa ghi nhận icon khay nào trên Menu bar.").into()),
                        Some('\u{E946}'),
                        "",
                        "",
                        52.0,
                    );
                } else {
                    lay.table_header(vec![tr("Tên"), tr("Tiến trình"), tr("Hiển thị")]);
                    for i in 0..self.tray.len() {
                        let (exe, tip, _) = &self.tray[i];
                        lay.table_row(Kind::Tray(i), if tip.is_empty() { exe } else { tip }, exe);
                    }
                }
            }
            Tab::Pins => {
                if self.pins.is_empty() {
                    lay.card(
                        Kind::Info(tr("Chưa có ứng dụng nào được ghim — chuột phải vào icon trên Dock rồi chọn \"Giữ trong Dock\".").into()),
                        Some('\u{E718}'),
                        "",
                        "",
                        58.0,
                    );
                } else {
                    lay.table_header(vec![tr("Tên"), tr("Vị trí")]);
                    for i in 0..self.pins.len() {
                        let (path, name, loc, _) = &self.pins[i];
                        let sub = pin_subtitle(path, loc.as_deref());
                        lay.table_row(Kind::Pin(i), name, &sub);
                    }
                }
            }
            Tab::Displays => {
                lay.section(trf("Màn hình đang kết nối ({})", &[&self.monitors.len()]));
                for i in 0..self.monitors.len() {
                    let m = &self.monitors[i];
                    let title = if m.primary {
                        trf("Màn hình {} (Chính)", &[&(i + 1)])
                    } else {
                        trf("Màn hình {}", &[&(i + 1)])
                    };
                    let sub = trf(
                        "{} × {} px  ·  Tỉ lệ {}%  ·  {}",
                        &[
                            &(m.rect.right - m.rect.left),
                            &(m.rect.bottom - m.rect.top),
                            &format!("{:.0}", m.scale * 100.0),
                            &m.device,
                        ],
                    );
                    lay.card(Kind::MonitorInfo(i), Some('\u{E7F4}'), &title, &sub, 62.0);
                }

                lay.section(tr("Tuỳ chọn đa màn hình"));
                lay.card(
                    Kind::Toggle(Field::AllMonitors),
                    Some(Field::AllMonitors.glyph()),
                    tr("Dock và Menu bar trên mọi màn hình"),
                    tr("Tắt để chỉ hiển thị ở màn hình chính (đổi mục này sẽ tự khởi động lại WinDock)"),
                    66.0,
                );
                lay.card(
                    Kind::Toggle(Field::DockAllWindows),
                    Some(Field::DockAllWindows.glyph()),
                    tr("Mỗi dock hiện ứng dụng của mọi màn hình"),
                    tr("Tắt để mỗi dock chỉ hiện cửa sổ đang mở trên màn hình tương ứng"),
                    66.0,
                );
                if self.monitors.len() <= 1 {
                    lay.card(
                        Kind::Info(tr("Hiện chỉ phát hiện 1 màn hình — cài đặt sẽ tự áp dụng khi bạn cắm thêm màn hình phụ.").into()),
                        Some('\u{E946}'),
                        "",
                        "",
                        54.0,
                    );
                }
            }
        }

        lay
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_h - self.body_h()).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
    }

    // ------------------------------------------------------------ painting

    /// Height of the area under the 48px custom title bar (navigation pane + content).
    fn body_h(&self) -> f32 {
        (self.h as f32 - settings_frame::frame_metrics(self.scale).title_h).max(1.0)
    }

    /// Paint the body (navigation pane + content) into `body_pm`, then compose the window:
    /// the custom title bar on top, the body below it.
    fn render(&mut self) {
        let (w, h) = (self.w.max(1), self.body_h() as i32);
        if self.body_pm.as_ref().map(|p| p.width() as i32 != w || p.height() as i32 != h).unwrap_or(true) {
            self.body_pm = Pixmap::new(w as u32, h as u32);
        }
        let Some(mut pm) = self.body_pm.take() else { return };
        let s = self.scale;
        let fonts = gfx::fonts();
        let (sb_w, cx, cw) = pane_geometry(w as f32, s, self.nav_compact);
        let active = host::is_active();
        let elevated = elevation::is_elevated();
        let accent = self.accent;

        // 1) Transparent Mica Alt base + Task Manager-style rounded top-left Layer pane
        let mica = self.mica;
        let paint_backdrop = |pm: &mut Pixmap| {
            // Plain row fills for the big areas; only the rounded top-left corner of the layer
            // is rasterized (filling and stroking the whole layer path cost ~4 ms a frame).
            let base = if mica { [0, 0, 0, 0] } else { BASE_BG_FALLBACK };
            let layer_bg = if mica { LAYER_BG } else { LAYER_BG_FALLBACK };
            let x0 = sb_w.round() as i32;
            let r = 8.0 * s;
            let ri = r.ceil() as i32;
            gfx::fill_rect_replace(pm, 0, 0, x0, h, base);
            gfx::fill_rect_replace(pm, x0, 0, x0 + ri, ri, base);
            gfx::fill_rect_replace(pm, x0 + ri, 0, w, ri, layer_bg);
            gfx::fill_rect_replace(pm, x0, ri, w, h, layer_bg);
            let xf = x0 as f32;
            if let Some(p) = gfx::rounded_rect_corners(xf, 0.0, ri as f32, ri as f32, r, 0.0, 0.0, 0.0) {
                gfx::fill_path(pm, &p, layer_bg);
            }
            // Crisp 1px top + left Fluent layer stroke, following the corner.
            gfx::fill_rect(pm, xf + ri as f32, 0.0, (w - x0 - ri).max(0) as f32, 1.0, LAYER_BORDER);
            gfx::fill_rect(pm, xf, ri as f32, 1.0, (h - ri).max(0) as f32, LAYER_BORDER);
            let mut pb = tiny_skia::PathBuilder::new();
            let (ax, ay, k) = (xf + 0.5, 0.5, 0.447_7); // k = 1 - 0.5523 (cubic quarter circle)
            let rr = r - 0.5;
            pb.move_to(ax, ay + rr);
            pb.cubic_to(ax, ay + rr * k, ax + rr * k, ay, ax + rr, ay);
            if let Some(p) = pb.finish() {
                gfx::stroke_path(pm, &p, LAYER_BORDER, 1.0);
            }
        };
        paint_backdrop(&mut pm);

        let hovered_content = match self.hover {
            Some(HoverTarget::Content(i)) => Some(i),
            _ => None,
        };
        let mut content_hots: Vec<Hot> = vec![];

        // 2) Right Content Area
        if self.tab == Tab::Overview && !self.searching() {
            let old_scroll = self.scroll;
            let total_h = self.render_home(&mut pm, cx, cw, active, elevated, accent, hovered_content, &mut content_hots);
            self.content_h = total_h;
            self.clamp_scroll();
            if (self.scroll - old_scroll).abs() > 0.5 {
                // Widening from 1-column to 2-column while scrolled down clamped scroll: re-render cleanly.
                paint_backdrop(&mut pm);
                content_hots.clear();
                let _ = self.render_home(&mut pm, cx, cw, active, elevated, accent, hovered_content, &mut content_hots);
            }
        } else {
            self.render_detail_rows(&mut pm, cx, cw, accent, hovered_content, &mut content_hots);
        }

        // 2b) Fixed Task Manager command bar: page title + commands; content scrolls under it.
        self.render_header(&mut pm, sb_w, cx, cw, active, accent);

        // Subtle Windows 11 thin scrollbar on right edge
        if self.content_h > h as f32 {
            let frac = h as f32 / self.content_h;
            let bar_h = (h as f32 * frac).max(34.0 * s);
            let bar_y = (self.scroll / (self.content_h - h as f32)) * (h as f32 - bar_h);
            gfx::fill_rrect(&mut pm, w as f32 - 6.0 * s, bar_y, 3.0 * s, bar_h, 1.5 * s, [255, 255, 255, 84]);
        }

        // 3) NavigationView (Task Manager): hamburger, items with accent pill, footer items.
        let mut sidebar_hots: Vec<Hot> = vec![];
        let hovered_sidebar = match self.hover {
            Some(HoverTarget::Sidebar(i)) => Some(i),
            _ => None,
        };
        let ng = settings_frame::nav_geometry(w as f32, s, self.nav_compact);
        let fs = (theme::FS_BODY * s).round();
        let isz = (theme::ICON_SIZE * s).round();
        let item_x = ng.item_margin;
        let item_w = ng.pane_w - 2.0 * ng.item_margin;
        let radius = theme::RADIUS_CONTROL * s;
        let icons = fonts.icons.as_ref();

        let (hx, hy, hw, hh) = ng.hamburger;
        if hovered_sidebar == Some(sidebar_hots.len()) {
            gfx::fill_rrect(&mut pm, hx, hy, hw, hh, radius, theme::FILL_SUBTLE_HOVER);
        }
        if let Some(icons) = icons {
            gfx::draw_glyph_centered(&mut pm, icons, isz, '\u{E700}', hx + hw / 2.0, hy + hh / 2.0, theme::TEXT_PRIMARY);
        }
        sidebar_hots.push(Hot { rect: (hx, hy, hw, hh), act: Act::ToggleNav });

        let draw_item = |pm: &mut Pixmap, hots: &mut Vec<Hot>, y: f32, glyph: char, label: &str, selected: bool, act: Act| {
            let hovered = hovered_sidebar == Some(hots.len());
            if selected || hovered {
                gfx::fill_rrect(pm, item_x, y, item_w, ng.item_h, radius, theme::FILL_SUBTLE_HOVER);
            }
            if selected {
                let ph = (16.0 * s).round();
                gfx::fill_rrect(pm, item_x, y + ((ng.item_h - ph) / 2.0).round(), (3.0 * s).round(), ph, 1.5 * s, accent);
            }
            if let Some(icons) = icons {
                gfx::draw_glyph_centered(pm, icons, isz, glyph, ng.icon_cx, y + ng.item_h / 2.0, theme::TEXT_PRIMARY);
            }
            if !ng.compact {
                let t = gfx::fit_text(&fonts.regular, fs, label, ng.pane_w - ng.label_x - 12.0 * s);
                gfx::draw_text(pm, &fonts.regular, fs, ng.label_x, (y + ng.item_h / 2.0 + fs * 0.35).round(), &t, theme::TEXT_PRIMARY);
            }
            hots.push(Hot { rect: (item_x, y, item_w, ng.item_h), act });
        };

        let mut ty = ng.items_y;
        for tab in Tab::ALL {
            draw_item(&mut pm, &mut sidebar_hots, ty, tab.glyph(), tab.title(), self.tab == tab && !self.searching(), Act::SelectTab(tab));
            ty += ng.item_h;
        }

        // Footer: pinned to the bottom after a divider, same item style.
        let quit_y = h as f32 - (8.0 * s).round() - ng.item_h;
        let cfg_y = quit_y - ng.item_h;
        gfx::fill_rect(&mut pm, item_x, (cfg_y - 6.0 * s).round(), item_w, 1.0, theme::DIVIDER);
        draw_item(&mut pm, &mut sidebar_hots, cfg_y, '\u{E8A5}', tr("Mở file cấu hình"), false, Act::OpenConfig);
        draw_item(&mut pm, &mut sidebar_hots, quit_y, '\u{E7E8}', tr("Thoát WinDock"), false, Act::QuitApp);

        self.sidebar_hots = sidebar_hots;
        self.content_hots = content_hots;
        self.body_pm = Some(pm);
        self.compose_window();
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Fixed command-bar header (Task Manager): the page title (Subtitle 20 SemiBold) and the
    /// page's command buttons on the right. Repaints the layer strip so scrolled content
    /// disappears under it.
    fn render_header(&mut self, pm: &mut Pixmap, sb_w: f32, cx: f32, cw: f32, active: bool, accent: Rgba) {
        let s = self.scale;
        let fonts = gfx::fonts();
        let w = pm.width() as f32;
        let hh = (HEADER_H * s).round();
        // Clear the strip, then repaint the layer (rounded top-left corner + top/left edge).
        let mut clear = tiny_skia::Paint::default();
        clear.blend_mode = tiny_skia::BlendMode::Clear;
        if let Some(r) = tiny_skia::Rect::from_xywh(sb_w, 0.0, (w - sb_w).max(1.0), hh) {
            pm.fill_rect(r, &clear, tiny_skia::Transform::identity(), None);
        }
        if !self.mica {
            gfx::fill_rect(pm, sb_w, 0.0, w - sb_w, hh, BASE_BG_FALLBACK);
        }
        let layer_bg = if self.mica { LAYER_BG } else { LAYER_BG_FALLBACK };
        let r = 8.0 * s;
        if let Some(p) = gfx::rounded_rect_corners(sb_w, 0.0, (w - sb_w).max(1.0), hh, r, 0.0, 0.0, 0.0) {
            gfx::fill_path(pm, &p, layer_bg);
        }
        let mut pb = tiny_skia::PathBuilder::new();
        pb.move_to(sb_w + 0.5, hh);
        pb.line_to(sb_w + 0.5, r);
        pb.quad_to(sb_w + 0.5, 0.5, sb_w + r, 0.5);
        pb.line_to(w, 0.5);
        if let Some(edge) = pb.finish() {
            gfx::stroke_path(pm, &edge, LAYER_BORDER, 1.0);
        }
        // Title
        let tfs = (theme::FS_SUBTITLE * s).round();
        let mid = hh / 2.0;
        gfx::draw_text(pm, &fonts.bold, tfs, cx, (mid + tfs * 0.35).round(), &self.page_title(), TEXT);
        // Commands, right-aligned: icon 16 + label 14, 32px tall, transparent until hover
        let hovered = match self.hover {
            Some(HoverTarget::Header(i)) => Some(i),
            _ => None,
        };
        let fs = (theme::FS_BODY * s).round();
        let isz = (theme::ICON_SIZE * s).round();
        let bh = (32.0 * s).round();
        let mut right = cx + cw;
        let mut hots = vec![];
        let cmds = if self.searching() { vec![] } else { header_commands(self.tab, active) };
        for (k, (glyph, label, act)) in cmds.into_iter().enumerate().rev() {
            let bw = (12.0 * s + isz + 8.0 * s + gfx::text_width(&fonts.regular, fs, label) + 12.0 * s).round();
            let bx = right - bw;
            let by = (mid - bh / 2.0).round();
            if hovered == Some(k) {
                gfx::fill_rrect(pm, bx, by, bw, bh, theme::RADIUS_CONTROL * s, theme::FILL_SUBTLE_HOVER);
            }
            if let Some(icons) = &fonts.icons {
                gfx::draw_glyph_centered(pm, icons, isz, glyph, bx + 12.0 * s + isz / 2.0, mid, TEXT);
            }
            gfx::draw_text(pm, &fonts.regular, fs, bx + 12.0 * s + isz + 8.0 * s, (mid + fs * 0.35).round(), label, TEXT);
            hots.push((k, Hot { rect: (bx, by, bw, bh), act }));
            right = bx - 4.0 * s;
        }
        hots.sort_by_key(|(k, _)| *k);
        self.header_hots = hots.into_iter().map(|(_, h)| h).collect();
        let _ = accent;
    }

    /// Title text right edge and search box rect for the current window width.
    fn title_layout(&self) -> (settings_frame::FrameMetrics, Option<(f32, f32, f32, f32)>) {
        let m = settings_frame::frame_metrics(self.scale);
        let fs = (theme::FS_CAPTION * self.scale).round();
        let title_right = m.title_x + gfx::text_width(&gfx::fonts().regular, fs, "WinDock");
        let search = settings_frame::search_rect(self.w as f32, title_right, &m);
        (m, search)
    }

    /// Windows 11 caption buttons, 46px wide and the full title bar tall: subtle fill on hover,
    /// red behind the close glyph; glyphs dim while the window is inactive.
    fn draw_caption_buttons(&self, pm: &mut Pixmap, m: &settings_frame::FrameMetrics) {
        use settings_frame::CaptionButton;
        let s = self.scale;
        let Some(icons) = gfx::fonts().icons.as_ref() else { return };
        let zoomed = !self.hwnd.is_invalid() && unsafe { IsZoomed(self.hwnd).as_bool() };
        for b in CaptionButton::ALL {
            let (x, y, w, h) = settings_frame::caption_button_rect(self.w as f32, m, b);
            let hovered = self.caption_hover == Some(b);
            let pressed = hovered && self.caption_pressed == Some(b);
            let close = b == CaptionButton::Close;
            let bg = match (close, hovered, pressed) {
                (_, false, _) => None,
                (true, true, false) => Some([196, 43, 28, 255]),
                (true, true, true) => Some([196, 43, 28, 204]),
                (false, true, false) => Some(theme::FILL_SUBTLE_HOVER),
                (false, true, true) => Some(theme::FILL_SUBTLE_PRESSED),
            };
            if let Some(c) = bg {
                gfx::fill_rect(pm, x, y, w, h, c);
            }
            let col = if close && hovered {
                theme::TEXT_PRIMARY
            } else if pressed {
                theme::TEXT_SECONDARY
            } else if self.window_active {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_TERTIARY
            };
            let glyph = match b {
                CaptionButton::Minimize => '\u{E921}',
                CaptionButton::Maximize if zoomed => '\u{E923}',
                CaptionButton::Maximize => '\u{E922}',
                CaptionButton::Close => '\u{E8BB}',
            };
            gfx::draw_glyph_centered(pm, icons, (10.0 * s).round(), glyph, x + w / 2.0, y + h / 2.0, col);
        }
    }

    /// Task Manager title bar (app icon, "WinDock", centered search box) over Mica, with the
    /// body composited below it. The caption buttons are drawn by DWM in the right corner.
    fn compose_window(&mut self) {
        let (w, h) = (self.w.max(1), self.h.max(1));
        if self.pm.as_ref().map(|p| p.width() as i32 != w || p.height() as i32 != h).unwrap_or(true) {
            self.pm = Pixmap::new(w as u32, h as u32);
        }
        let Some(mut pm) = self.pm.take() else { return };
        let s = self.scale;
        let fonts = gfx::fonts();
        let (m, search) = self.title_layout();
        // Only the title strip needs clearing: the body copy below replaces everything under it.
        let strip = if self.mica { [0, 0, 0, 0] } else { theme::MICA_FALLBACK };
        let body_top = if self.body_pm.is_some() { m.title_h.ceil() as i32 } else { h };
        gfx::fill_rect_replace(&mut pm, 0, 0, w, body_top, strip);
        // App icon + title (dimmed while the window is inactive, like Windows)
        gfx::draw_image(&mut pm, &self.title_icon, m.icon_x, ((m.title_h - m.icon_size) / 2.0).round(), m.icon_size, 1.0);
        let fs = (theme::FS_CAPTION * s).round();
        let tcol = if self.window_active { theme::TEXT_PRIMARY } else { theme::TEXT_TERTIARY };
        gfx::draw_text(&mut pm, &fonts.regular, fs, m.title_x, (m.title_h / 2.0 + fs * 0.35).round(), "WinDock", tcol);
        // Search box
        if let Some((sx, sy, sw, sh)) = search {
            let fill = if self.search_hover { theme::FILL_CONTROL_HOVER } else { theme::FILL_CONTROL };
            gfx::fill_rrect(&mut pm, sx, sy, sw, sh, theme::RADIUS_CONTROL * s, fill);
            if let Some(p) = gfx::rounded_rect(sx + 0.5, sy + 0.5, sw - 1.0, sh - 1.0, theme::RADIUS_CONTROL * s) {
                gfx::stroke_path(&mut pm, &p, theme::STROKE_CONTROL, 1.0);
            }
            let mid = sy + sh / 2.0;
            if let Some(icons) = &fonts.icons {
                gfx::draw_glyph_centered(&mut pm, icons, (theme::ICON_SIZE * s).round(), '\u{E721}', sx + 20.0 * s, mid, theme::TEXT_SECONDARY);
            }
            let bfs = (theme::FS_BODY * s).round();
            let tx = sx + 40.0 * s;
            let base = (mid + bfs * 0.35).round();
            match &self.search {
                Some(q) => {
                    if q.focused {
                        // WinUI TextBox focus: 2px accent underline
                        gfx::fill_rect(&mut pm, sx + 1.0, sy + sh - 2.0 * s, sw - 2.0, 2.0 * s, self.accent);
                    }
                    if q.edit.text.is_empty() {
                        gfx::draw_text(&mut pm, &fonts.regular, bfs, tx, base, tr("Tìm cài đặt"), theme::TEXT_SECONDARY);
                    } else {
                        let t = gfx::fit_text(&fonts.regular, bfs, &q.edit.text, sw - 52.0 * s);
                        gfx::draw_text(&mut pm, &fonts.regular, bfs, tx, base, &t, theme::TEXT_PRIMARY);
                        if q.select_all {
                            let tw = gfx::text_width(&fonts.regular, bfs, &t);
                            gfx::fill_rect(&mut pm, tx, mid - 10.0 * s, tw, 20.0 * s, [self.accent[0], self.accent[1], self.accent[2], 90]);
                        }
                    }
                    if q.focused && q.caret_on {
                        let before: String = q.edit.text.chars().take(q.edit.caret).collect();
                        let cx = tx + gfx::text_width(&fonts.regular, bfs, &before).min(sw - 52.0 * s);
                        gfx::fill_rect(&mut pm, cx.round(), mid - 9.0 * s, 1.0 * s.max(1.0), 18.0 * s, theme::TEXT_PRIMARY);
                    }
                }
                None => {
                    gfx::draw_text(&mut pm, &fonts.regular, bfs, tx, base, tr("Tìm cài đặt"), theme::TEXT_SECONDARY);
                }
            }
        }
        self.draw_caption_buttons(&mut pm, &m);
        if let Some(body) = self.body_pm.as_ref() {
            let top = m.title_h as i32;
            gfx::copy_pixmap(&mut pm, body, 0, top);
            // Rows the body does not reach (rounding, mid-resize) must not keep an old frame.
            gfx::fill_rect_replace(&mut pm, 0, top + body.height() as i32, w, h, strip);
        }
        let page = if self.searching() { "Search" } else { self.tab.title() };
        gfx::dump_png(&format!("WinDock_Settings_{}", search::fold(page).replace(' ', "_")), &pm, theme::MICA_FALLBACK);
        self.pm = Some(pm);
    }

    /// Overview (`Tổng quan`): a status hero with the WinDock switch, four summary tiles that
    /// open their page, then the Windows integration toggles beside startup and quick actions.
    /// Every action appears once (no repeats of the sidebar or the header).
    #[allow(clippy::too_many_arguments)]
    fn render_home(
        &self,
        pm: &mut Pixmap,
        cx: f32,
        cw: f32,
        active: bool,
        elevated: bool,
        accent: Rgba,
        hovered_content: Option<usize>,
        hots: &mut Vec<Hot>,
    ) -> f32 {
        let s = self.scale;
        let fonts = gfx::fonts();
        let off = -self.scroll;
        let fs = (theme::FS_BODY * s).round();
        let fs_sub = (theme::FS_CAPTION * s).round();
        let card_r = 8.0 * s;
        let gap = (TILE_GAP * s).round();
        let pad = (16.0 * s).round();
        let accent_text = gfx::ACCENT_TEXT;

        // ---- Hero: preview, name + live status, and the master switch on the right.
        let hero_y0 = (HEADER_H * s).round() + 4.0 * s;
        let hero_h = (92.0 * s).round();
        let hy = hero_y0 + off;
        draw_card_box(pm, cx, hy, cw, hero_h, card_r);
        let thumb_w = (112.0 * s).round();
        let thumb_h = (70.0 * s).round();
        draw_desktop_preview(pm, cx + pad, hy + ((hero_h - thumb_h) / 2.0).round(), thumb_w, thumb_h, s, active);

        let mid = hy + hero_h / 2.0;
        let (sw_w, sw_h) = (44.0 * s, 22.0 * s);
        let sw_x = cx + cw - pad - 4.0 * s - sw_w;
        let state = if active { tr("Bật") } else { tr("Tắt") };
        let state_w = gfx::text_width(&fonts.regular, fs, state);
        let block_x = sw_x - 12.0 * s - state_w;

        let tx = cx + pad + thumb_w + 18.0 * s;
        let tmax = (block_x - tx - 16.0 * s).max(80.0 * s);
        gfx::draw_text(pm, &fonts.bold, (17.0 * s).round(), tx, hy + 32.0 * s, "WinDock", TEXT);
        let dot = if active { [76, 194, 120, 255] } else { [255, 255, 255, 110] };
        gfx::fill_circle(pm, tx + 4.0 * s, hy + 50.0 * s, 3.5 * s, dot);
        let status = if active { tr("Đang hoạt động · Dock và Menu bar đang chạy") } else { tr("Đang tạm tắt · Đang dùng taskbar Windows") };
        let status = gfx::fit_text(&fonts.regular, fs_sub, status, tmax - 14.0 * s);
        gfx::draw_text(pm, &fonts.regular, fs_sub, tx + 14.0 * s, hy + 54.0 * s, &status, TEXT_SEC);
        let meta = trf(
            "Phiên bản {} · {}",
            &[&env!("CARGO_PKG_VERSION"), &if elevated { tr("Quyền quản trị") } else { tr("Quyền thường") }],
        );
        let meta_end = gfx::draw_text(pm, &fonts.regular, fs_sub, tx, hy + 74.0 * s, &meta, TEXT_MUTED);
        if !elevated {
            // Inline link right after the privilege level: only offered when it would change something.
            let lx = meta_end + 10.0 * s;
            let link = tr("Nâng quyền");
            let lw = gfx::text_width(&fonts.regular, fs_sub, link);
            if lx + lw <= block_x - 8.0 * s {
                let idx = hots.len();
                gfx::draw_text(pm, &fonts.regular, fs_sub, lx, hy + 74.0 * s, link, accent_text);
                if hovered_content == Some(idx) {
                    gfx::fill_rect(pm, lx, hy + 76.0 * s, lw, 1.0 * s.max(1.0), accent_text);
                }
                hots.push(Hot { rect: (lx - 3.0 * s, hero_y0 + 74.0 * s - fs_sub - 2.0 * s, lw + 6.0 * s, fs_sub + 8.0 * s), act: Act::RunElevated });
            }
        }

        let idx = hots.len();
        let (bx, bw, bh) = (block_x - 10.0 * s, sw_x + sw_w + 10.0 * s - (block_x - 10.0 * s), 40.0 * s);
        if hovered_content == Some(idx) {
            gfx::fill_rrect(pm, bx, mid - bh / 2.0, bw, bh, theme::RADIUS_CONTROL * s, theme::FILL_SUBTLE_HOVER);
        }
        gfx::draw_text(pm, &fonts.regular, fs, block_x, mid + fs * 0.35, state, TEXT_SEC);
        draw_win11_switch(pm, sw_x, mid, sw_w, sw_h, s, active, accent);
        hots.push(Hot { rect: (bx, hero_y0 + hero_h / 2.0 - bh / 2.0, bw, bh), act: Act::MasterToggle });

        // ---- Summary tiles: the current value of each page, a click opens it.
        let tiles_y0 = hero_y0 + hero_h + gap;
        let per_row = if cw >= 640.0 * s { 4 } else { 2 };
        let tile_w = ((cw - gap * (per_row - 1) as f32) / per_row as f32).floor();
        let tile_h = (68.0 * s).round();
        let tiles: [(char, String, &str, Tab); 4] = [
            (
                Tab::Dock.glyph(),
                format!("{} px", self.cfg.icon_size.round()),
                if self.cfg.magnification > 1.001 { tr("Icon Dock · phóng to") } else { tr("Icon Dock") },
                Tab::Dock,
            ),
            (
                Tab::MenuBar.glyph(),
                format!("{} px", self.cfg.menubar_height.round()),
                if self.cfg.tray_host { tr("Menu bar · có khay") } else { tr("Menu bar") },
                Tab::MenuBar,
            ),
            (Tab::Pins.glyph(), self.pins.len().to_string(), tr("App đã ghim"), Tab::Pins),
            (Tab::Displays.glyph(), self.monitors.len().to_string(), tr("Màn hình"), Tab::Displays),
        ];
        for (k, (glyph, value, label, tab)) in tiles.into_iter().enumerate() {
            let x = cx + (k % per_row) as f32 * (tile_w + gap);
            let y0 = tiles_y0 + (k / per_row) as f32 * (tile_h + gap);
            let y = y0 + off;
            let idx = hots.len();
            draw_card_box(pm, x, y, tile_w, tile_h, card_r);
            let hovered = hovered_content == Some(idx);
            if hovered {
                gfx::fill_rrect(pm, x + 1.0, y + 1.0, tile_w - 2.0, tile_h - 2.0, card_r - 1.0, CARD_HOVER);
            }
            let badge = (34.0 * s).round();
            let (bx, by) = (x + 14.0 * s, y + ((tile_h - badge) / 2.0).round());
            gfx::fill_rrect(pm, bx, by, badge, badge, 8.0 * s, [accent[0], accent[1], accent[2], 40]);
            if let Some(icons) = &fonts.icons {
                gfx::draw_glyph_centered(pm, icons, (16.0 * s).round(), glyph, bx + badge / 2.0, by + badge / 2.0, accent_text);
                let chev = if hovered { TEXT_SEC } else { [255, 255, 255, 90] };
                gfx::draw_glyph_centered(pm, icons, (10.0 * s).round(), '\u{E76C}', x + tile_w - 16.0 * s, y + tile_h / 2.0, chev);
            }
            let vx = bx + badge + 12.0 * s;
            let vmax = (x + tile_w - 28.0 * s - vx).max(30.0 * s);
            let v = gfx::fit_text(&fonts.bold, (18.0 * s).round(), &value, vmax);
            gfx::draw_text(pm, &fonts.bold, (18.0 * s).round(), vx, y + 32.0 * s, &v, TEXT);
            let l = gfx::fit_text(&fonts.regular, fs_sub, label, vmax);
            gfx::draw_text(pm, &fonts.regular, fs_sub, vx, y + 51.0 * s, &l, TEXT_MUTED);
            hots.push(Hot { rect: (x, y0, tile_w, tile_h), act: Act::SelectTab(tab) });
        }
        let tile_rows = 4usize.div_ceil(per_row);
        let grid_end = tiles_y0 + tile_rows as f32 * tile_h + (tile_rows - 1) as f32 * gap;

        // ---- Sections below: titles sit above their cards (Windows Settings style).
        let cols = home_columns(cx, cw, s);
        let sec_h = (38.0 * s).round();
        let section = |pm: &mut Pixmap, x: f32, y0: f32, title: &str| {
            gfx::draw_text(pm, &fonts.bold, fs, x + 2.0 * s, y0 + off + 26.0 * s, title, TEXT);
        };
        // Hover fill for a row inside a card: round only the corners the card has there.
        let row_hover = |pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, first: bool, last: bool| {
            let rt = if first { card_r - 1.0 } else { 0.0 };
            let rb = if last { card_r - 1.0 } else { 0.0 };
            if let Some(p) = gfx::rounded_rect_corners(x + 1.0, y + 1.0, w - 2.0, h - 2.0, rt, rt, rb, rb) {
                gfx::fill_path(pm, &p, CARD_HOVER);
            }
        };

        // Left: Windows integration toggles.
        let left_y0 = grid_end + 6.0 * s;
        section(pm, cols.left_x, left_y0, tr("Tích hợp Windows"));
        let card_y0 = left_y0 + sec_h;
        let row_h = (60.0 * s).round();
        let auto_h = (92.0 * s).round();
        let sec_gap = 6.0 * s;
        // The columns end level: the rows on the left share out what the right one is higher by.
        let left_h = if cols.two_col { auto_h + sec_gap + sec_h + 2.0 * row_h } else { 4.0 * row_h };
        let rows: [(char, &str, &str, bool, Act); 4] = [
            (
                Field::ExplorerSingleWindow.glyph(),
                tr("File Explorer dạng tab"),
                tr("Một cửa sổ duy nhất · giữ Shift để mở riêng"),
                self.cfg.explorer_single_window,
                Act::Toggle(Field::ExplorerSingleWindow),
            ),
            (
                Field::HideTaskbar.glyph(),
                tr("Ẩn taskbar gốc"),
                tr("Tự hiện lại khi tạm tắt hoặc thoát"),
                self.cfg.hide_taskbar,
                Act::Toggle(Field::HideTaskbar),
            ),
            (
                Field::ReserveSpace.glyph(),
                tr("Giữ chỗ trên màn hình"),
                tr("Cửa sổ phóng to không che Dock và Menu bar"),
                self.cfg.reserve_space,
                Act::Toggle(Field::ReserveSpace),
            ),
            ('\u{E8A7}', tr("Lối tắt Start Menu"), tr("Tìm WinDock ngay trong Start"), self.start_menu_shortcut, Act::ToggleStartMenu),
        ];
        let n = rows.len();
        let (lx, lw) = (cols.left_x, cols.left_w);
        draw_card_box(pm, lx, card_y0 + off, lw, left_h, card_r);
        let lrow_h = left_h / n as f32;
        for (i, (glyph, title, sub, on, act)) in rows.into_iter().enumerate() {
            let r0 = card_y0 + i as f32 * lrow_h;
            let ry = r0 + off;
            let idx = hots.len();
            if i > 0 {
                gfx::fill_rect(pm, lx + 52.0 * s, ry, lw - 52.0 * s - 1.0, 1.0, DIVIDER);
            }
            if hovered_content == Some(idx) {
                row_hover(pm, lx, ry, lw, lrow_h, i == 0, i + 1 == n);
            }
            let mid = ry + lrow_h / 2.0;
            if let Some(icons) = &fonts.icons {
                gfx::draw_glyph_centered(pm, icons, (16.0 * s).round(), glyph, lx + 26.0 * s, mid, TEXT_SEC);
            }
            let tmax = (lw - 52.0 * s - 76.0 * s).max(60.0 * s);
            let t1 = gfx::fit_text(&fonts.regular, fs, title, tmax);
            let t2 = gfx::fit_text(&fonts.regular, fs_sub, sub, tmax);
            gfx::draw_text(pm, &fonts.regular, fs, lx + 52.0 * s, mid - 2.5 * s, &t1, TEXT);
            gfx::draw_text(pm, &fonts.regular, fs_sub, lx + 52.0 * s, mid + fs_sub + 2.0 * s, &t2, TEXT_MUTED);
            draw_win11_switch(pm, lx + lw - pad - 40.0 * s, mid, 40.0 * s, 20.0 * s, s, on, accent);
            hots.push(Hot { rect: (lx, r0, lw, lrow_h), act });
        }
        let left_end = card_y0 + left_h;

        // Right (below when narrow): startup mode, then the language and a quick action.
        let (rx, rw) = (cols.right_x, cols.right_w);
        let mut ry0 = if cols.two_col { left_y0 } else { left_end + 6.0 * s };
        section(pm, rx, ry0, tr("Khởi động cùng Windows"));
        let cy0 = ry0 + sec_h;
        draw_card_box(pm, rx, cy0 + off, rw, auto_h, card_r);
        let desc = gfx::fit_text(&fonts.regular, fs_sub, autostart_desc(self.autostart), rw - 2.0 * pad);
        gfx::draw_text(pm, &fonts.regular, fs_sub, rx + pad, cy0 + off + 27.0 * s, &desc, TEXT_MUTED);
        let (sx, sw, sh) = (rx + pad, rw - 2.0 * pad, (34.0 * s).round());
        let sy0 = cy0 + 42.0 * s;
        let sy = sy0 + off;
        gfx::fill_rrect(pm, sx, sy, sw, sh, 6.0 * s, SEGMENT_WELL);
        if let Some(p) = gfx::rounded_rect(sx + 0.5, sy + 0.5, sw - 1.0, sh - 1.0, 6.0 * s) {
            gfx::stroke_path(pm, &p, CARD_BORDER, 1.0);
        }
        let opts = [(Autostart::Off, tr("Tắt")), (Autostart::Normal, tr("Thường")), (Autostart::Admin, tr("Quản trị"))];
        let inset = 3.0 * s;
        let seg_w = (sw - 2.0 * inset) / 3.0;
        let seg_h = sh - 2.0 * inset;
        for (k, (mode, txt)) in opts.into_iter().enumerate() {
            let bx = sx + inset + k as f32 * seg_w;
            let by = sy + inset;
            let idx = hots.len();
            let selected = self.autostart == mode;
            if selected {
                gfx::fill_rrect(pm, bx, by, seg_w, seg_h, 4.5 * s, accent);
            } else if hovered_content == Some(idx) {
                gfx::fill_rrect(pm, bx, by, seg_w, seg_h, 4.5 * s, CONTROL_BG);
            }
            let font = if selected { &fonts.bold } else { &fonts.regular };
            let col = if selected { TEXT } else { TEXT_SEC };
            let tw = gfx::text_width(font, fs_sub, txt);
            gfx::draw_text(pm, font, fs_sub, bx + (seg_w - tw) / 2.0, by + seg_h / 2.0 + fs_sub * 0.35, txt, col);
            hots.push(Hot { rect: (bx, sy0 + inset, seg_w, seg_h), act: Act::SetAutostart(mode) });
        }
        ry0 = cy0 + auto_h + sec_gap;

        // Language: a choice button, like the detail pages' (`Kind::Choice`).
        section(pm, rx, ry0, tr("Khác"));
        let lr0 = ry0 + sec_h;
        let lry = lr0 + off;
        draw_card_box(pm, rx, lry, rw, 2.0 * row_h, card_r);
        let mid = lry + row_h / 2.0;
        if let Some(icons) = &fonts.icons {
            gfx::draw_glyph_centered(pm, icons, (16.0 * s).round(), Field::Language.glyph(), rx + 26.0 * s, mid, TEXT_SEC);
        }
        let txt = self.choice_text(Field::Language);
        let bw = (gfx::text_width(&fonts.regular, fs_sub, &txt) + 48.0 * s).max(110.0 * s).min(rw * 0.5);
        let (bx, bh) = (rx + rw - pad - bw, (32.0 * s).round());
        let tmax = (bx - rx - 52.0 * s - 12.0 * s).max(60.0 * s);
        let t1 = gfx::fit_text(&fonts.regular, fs, tr("Ngôn ngữ"), tmax);
        let t2 = gfx::fit_text(&fonts.regular, fs_sub, tr("Giao diện app"), tmax);
        gfx::draw_text(pm, &fonts.regular, fs, rx + 52.0 * s, mid - 2.5 * s, &t1, TEXT);
        gfx::draw_text(pm, &fonts.regular, fs_sub, rx + 52.0 * s, mid + fs_sub + 2.0 * s, &t2, TEXT_MUTED);
        let idx = hots.len();
        let by = mid - bh / 2.0;
        let bg = if hovered_content == Some(idx) { CONTROL_HOVER } else { CONTROL_BG };
        if let Some(p) = gfx::rounded_rect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 4.0 * s) {
            gfx::fill_path(pm, &p, bg);
            gfx::stroke_path(pm, &p, CONTROL_BORDER, 1.0);
        }
        let t = gfx::fit_text(&fonts.regular, fs_sub, &txt, bw - 34.0 * s);
        gfx::draw_text(pm, &fonts.regular, fs_sub, bx + 12.0 * s, mid + fs_sub * 0.35, &t, TEXT);
        if let Some(icons) = &fonts.icons {
            gfx::draw_glyph_centered(pm, icons, (10.0 * s).round(), '\u{E70D}', bx + bw - 14.0 * s, mid, TEXT_SEC);
        }
        hots.push(Hot { rect: (bx, lr0 + (row_h - bh) / 2.0, bw, bh), act: Act::Choice(Field::Language) });

        let qy0 = lr0 + row_h;
        let qy = qy0 + off;
        gfx::fill_rect(pm, rx + 52.0 * s, qy, rw - 52.0 * s - 1.0, 1.0, DIVIDER);
        let mid = qy + row_h / 2.0;
        let btn = tr("Gộp ngay");
        let btn_w = (gfx::text_width(&fonts.regular, (12.0 * s).round(), btn) + 32.0 * s).round();
        let btn_h = (30.0 * s).round();
        let btn_x = rx + rw - pad - btn_w;
        if let Some(icons) = &fonts.icons {
            gfx::draw_glyph_centered(pm, icons, (16.0 * s).round(), Field::ExplorerSingleWindow.glyph(), rx + 26.0 * s, mid, TEXT_SEC);
        }
        let tmax = (btn_x - rx - 52.0 * s - 12.0 * s).max(60.0 * s);
        let t1 = gfx::fit_text(&fonts.regular, fs, tr("Gộp cửa sổ File Explorer"), tmax);
        let t2 = gfx::fit_text(&fonts.regular, fs_sub, tr("Gom các cửa sổ đang mở thành tab"), tmax);
        gfx::draw_text(pm, &fonts.regular, fs, rx + 52.0 * s, mid - 2.5 * s, &t1, TEXT);
        gfx::draw_text(pm, &fonts.regular, fs_sub, rx + 52.0 * s, mid + fs_sub + 2.0 * s, &t2, TEXT_MUTED);
        let idx = hots.len();
        draw_win11_button(pm, btn_x, mid - btn_h / 2.0, btn_w, btn_h, s, btn, hovered_content == Some(idx));
        hots.push(Hot { rect: (btn_x, qy0 + (row_h - btn_h) / 2.0, btn_w, btn_h), act: Act::MergeExplorerNow });
        let right_end = qy0 + row_h;

        left_end.max(right_end) + 24.0 * s
    }

    /// Windows 11 detail tabs (`Dock`, `Menu bar`, `App đã ghim`, `Màn hình`):
    /// individual `SettingsCard` rows with leading icons and 4px vertical spacing.
    fn render_detail_rows(
        &self,
        pm: &mut Pixmap,
        cx: f32,
        cw: f32,
        accent: Rgba,
        hovered_content: Option<usize>,
        hots: &mut Vec<Hot>,
    ) {
        let s = self.scale;
        let fonts = gfx::fonts();
        let off = -self.scroll;
        let fs = (theme::FS_BODY * s).round();
        let fs_sub = (theme::FS_CAPTION * s).round();
        let fs_sec = (theme::FS_BODY * s).round();

        // The page title lives in the fixed command-bar header (see `render`).

        let view_h = pm.height() as f32;
        for row in &self.rows {
            let y = row.y + off;
            let rh = row.h;
            // Viewport culling: skip off-screen row rasterization while preserving any actively dragged slider.
            let active_drag_slider = matches!(row.kind, Kind::Slider(f) if self.slider == Some(f));
            if !active_drag_slider && (y + rh < 0.0 || y > view_h) {
                continue;
            }
            let mid = y + rh / 2.0;
            let right = cx + cw - 18.0 * s;

            if let Kind::Section(title) = &row.kind {
                gfx::draw_text(pm, &fonts.bold, fs_sec, cx, (y + rh * 0.5 + fs_sec * 0.35).round(), title, TEXT);
                continue;
            }
            if let Kind::TableHeader(cols) = &row.kind {
                let xs = table_columns(cx, cw, cols.len(), s);
                for (k, c) in cols.iter().enumerate() {
                    gfx::draw_text(pm, &fonts.regular, fs_sub, xs[k], (mid + fs_sub * 0.35).round(), c, theme::TEXT_SECONDARY);
                }
                gfx::fill_rect(pm, cx, (y + rh - 1.0).round(), cw, 1.0, theme::DIVIDER);
                continue;
            }

            let row_hot_idx = hots.len();
            let row_hovered = match row.kind {
                Kind::Toggle(_) => hovered_content == Some(row_hot_idx),
                Kind::Tray(_) => hovered_content.is_some_and(|hi| hi >= row_hot_idx && hi < row_hot_idx + 3),
                _ => false,
            };

            // Independent Windows 11 SettingsCard (table rows have no box)
            let card_r = theme::RADIUS_CONTROL * s;
            let bg = if row_hovered { CARD_HOVER } else { theme::FILL_CARD };
            let boxed = !matches!(row.kind, Kind::Pin(_) | Kind::Tray(_) | Kind::TableHeader(_));
            if let (true, Some(p)) = (boxed, gfx::rounded_rect(cx + 0.5, y + 0.5, cw - 1.0, rh - 1.0, card_r)) {
                gfx::fill_path(pm, &p, bg);
                gfx::stroke_path(pm, &p, theme::STROKE_CARD, 1.0);
            }

            // Leading icon (or custom app icon for Tray/Pin)
            let mut text_x = cx + 18.0 * s;
            if let Some(glyph) = row.icon {
                if let Some(icons) = &fonts.icons {
                    let ic_col = if matches!(row.kind, Kind::MonitorInfo(_)) { accent } else { TEXT };
                    gfx::draw_glyph_centered(pm, icons, (theme::ICON_SIZE * s).round(), glyph, cx + 24.0 * s, mid, ic_col);
                }
                text_x = cx + 52.0 * s;
            }

            let draw_label = |pm: &mut Pixmap, x: f32, max_w: f32| {
                let max_w = max_w.max(40.0 * s);
                if row.sub.is_empty() {
                    let t = gfx::fit_text(&fonts.regular, fs, &row.label, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs, x, mid + fs * 0.35, &t, TEXT);
                } else {
                    let t = gfx::fit_text(&fonts.regular, fs, &row.label, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs, x, mid - 3.0 * s, &t, TEXT);
                    let t = gfx::fit_text(&fonts.regular, fs_sub, &row.sub, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs_sub, x, mid + fs_sub + 2.5 * s, &t, theme::TEXT_SECONDARY);
                }
            };

            match &row.kind {
                Kind::Section(_) => {}
                Kind::TableHeader(cols) => {
                    let xs = table_columns(cx, cw, cols.len(), s);
                    for (k, c) in cols.iter().enumerate() {
                        gfx::draw_text(pm, &fonts.regular, fs_sub, xs[k], (mid + fs_sub * 0.35).round(), c, theme::TEXT_SECONDARY);
                    }
                    gfx::fill_rect(pm, cx, (y + rh - 1.0).round(), cw, 1.0, theme::DIVIDER);
                }
                Kind::Info(msg) => {
                    let t = gfx::fit_text(&fonts.regular, fs_sub, msg, cw - (text_x - cx) - 18.0 * s);
                    gfx::draw_text(pm, &fonts.regular, fs_sub, text_x, mid + fs_sub * 0.35, &t, TEXT_MUTED);
                }
                Kind::Toggle(f) => {
                    let f = *f;
                    draw_label(pm, text_x, right - text_x - 94.0 * s);
                    let on = self.toggle_value(f);
                    draw_win11_switch(pm, right - 40.0 * s, mid, 40.0 * s, 20.0 * s, s, on, accent);
                    let lbl = if on { tr("Bật") } else { tr("Tắt") };
                    let lw = gfx::text_width(&fonts.regular, fs, lbl);
                    gfx::draw_text(pm, &fonts.regular, fs, right - 52.0 * s - lw, mid + fs * 0.35, lbl, TEXT);
                    hots.push(Hot { rect: (cx, row.y, cw, rh), act: Act::Toggle(f) });
                }
                Kind::Slider(f) => {
                    let f = *f;
                    let track_w = (196.0 * s).min(cw * 0.34);
                    draw_label(pm, text_x, right - text_x - track_w - 78.0 * s);
                    let (lo, hi, _) = Self::range(f);
                    let v = self.value(f);
                    let tx = right - track_w;
                    let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                    let hi_idx = hots.len();
                    let active_knob = self.slider == Some(f) || hovered_content == Some(hi_idx);
                    gfx::fill_rrect(pm, tx, mid - 2.0 * s, track_w, 4.0 * s, 2.0 * s, [255, 255, 255, 58]);
                    gfx::fill_rrect(pm, tx, mid - 2.0 * s, track_w * t, 4.0 * s, 2.0 * s, accent);
                    let kx = tx + track_w * t;
                    // WinUI Slider thumb: 20px ring + 12px accent dot (14px on hover / drag)
                    gfx::fill_circle(pm, kx, mid, 10.0 * s, [69, 69, 69, 255]);
                    if let Some(p) = gfx::rounded_rect(kx - 10.0 * s, mid - 10.0 * s, 20.0 * s, 20.0 * s, 10.0 * s) {
                        gfx::stroke_path(pm, &p, theme::STROKE_CONTROL, 1.0);
                    }
                    gfx::fill_circle(pm, kx, mid, if active_knob { 7.0 * s } else { 6.0 * s }, accent);
                    let vt = self.value_text(f);
                    let vw = gfx::text_width(&fonts.regular, fs, &vt);
                    gfx::draw_text(pm, &fonts.regular, fs, tx - 16.0 * s - vw, mid + fs * 0.35, &vt, theme::TEXT_SECONDARY);
                    hots.push(Hot { rect: (tx - 12.0 * s, row.y, track_w + 24.0 * s, rh), act: Act::Slider(f) });
                }
                Kind::Choice(f) => {
                    let f = *f;
                    let txt = self.choice_text(f);
                    let bw = (gfx::text_width(&fonts.regular, fs, &txt) + 48.0 * s).max(165.0 * s).min(cw * 0.46);
                    draw_label(pm, text_x, right - text_x - bw - 18.0 * s);
                    let (bx, bh) = (right - bw, 32.0 * s);
                    let by = mid - bh / 2.0;
                    let hi_idx = hots.len();
                    let hovered = hovered_content == Some(hi_idx);
                    let bg = if hovered { CONTROL_HOVER } else { CONTROL_BG };
                    if let Some(p) = gfx::rounded_rect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 4.0 * s) {
                        gfx::fill_path(pm, &p, bg);
                        gfx::stroke_path(pm, &p, CONTROL_BORDER, 1.0);
                    }
                    let t = gfx::fit_text(&fonts.regular, fs_sub, &txt, bw - 34.0 * s);
                    gfx::draw_text(pm, &fonts.regular, fs_sub, bx + 12.0 * s, mid + fs_sub * 0.35, &t, TEXT);
                    if let Some(icons) = &fonts.icons {
                        gfx::draw_glyph_centered(pm, icons, (10.0 * s).round(), '\u{E70D}', bx + bw - 14.0 * s, mid, TEXT_SEC);
                    }
                    hots.push(Hot { rect: (bx, by - off, bw, bh), act: Act::Choice(f) });
                }
                Kind::Tray(i) => {
                    use crate::tray::{classify_exe, TrayPlacement};
                    let (exe, _, icon) = &self.tray[*i];
                    let first = hots.len();
                    let row_hovered = hovered_content.is_some_and(|h| h >= first && h < first + 4);
                    let cols = table_columns(cx, cw, 3, s);
                    if row_hovered {
                        gfx::fill_rrect(pm, cx, y, cw, rh, theme::RADIUS_CONTROL * s, theme::FILL_SUBTLE_HOVER);
                    }
                    let isz = (theme::ICON_SIZE * s).round();
                    if let Some(img) = icon {
                        gfx::draw_image(pm, img, cols[0], (mid - isz / 2.0).round(), isz, 1.0);
                    }
                    let name_x = cols[0] + isz + 12.0 * s;
                    let t = gfx::fit_text(&fonts.regular, fs, &row.label, cols[1] - name_x - 12.0 * s);
                    gfx::draw_text(pm, &fonts.regular, fs, name_x, mid + fs * 0.35, &t, TEXT);
                    let t = gfx::fit_text(&fonts.regular, fs_sub, exe, cols[2] - cols[1] - 12.0 * s);
                    gfx::draw_text(pm, &fonts.regular, fs_sub, cols[1], mid + fs_sub * 0.35, &t, theme::TEXT_SECONDARY);

                    // Hiện / Thu gọn / Ẩn: compact segmented control in the last column
                    let seg_w = (cx + cw - 12.0 * s) - cols[2];
                    let seg_h = (28.0 * s).round();
                    let sx = cols[2];
                    let sy = (mid - seg_h / 2.0).round();
                    gfx::fill_rrect(pm, sx, sy, seg_w, seg_h, theme::RADIUS_CONTROL * s, SEGMENT_WELL);
                    let cur = classify_exe(exe, &self.cfg.tray_hidden, &self.cfg.tray_overflow);
                    let opts = [(TrayPlacement::Show, tr("Hiện")), (TrayPlacement::Overflow, tr("Thu gọn")), (TrayPlacement::Hidden, tr("Ẩn"))];
                    let bw = seg_w / 3.0;
                    for (k, (state, label)) in opts.into_iter().enumerate() {
                        let bx = sx + k as f32 * bw;
                        let hovered = hovered_content == Some(hots.len());
                        let selected = cur == state;
                        if selected {
                            gfx::fill_rrect(pm, bx + 2.0 * s, sy + 2.0 * s, bw - 4.0 * s, seg_h - 4.0 * s, theme::RADIUS_CONTROL * s, theme::FILL_CONTROL_HOVER);
                            gfx::fill_rrect(pm, bx + bw * 0.3, sy + seg_h - 4.0 * s, bw * 0.4, 2.0 * s, 1.0 * s, accent);
                        } else if hovered {
                            gfx::fill_rrect(pm, bx + 2.0 * s, sy + 2.0 * s, bw - 4.0 * s, seg_h - 4.0 * s, theme::RADIUS_CONTROL * s, theme::FILL_SUBTLE_HOVER);
                        }
                        let col = if selected { TEXT } else { theme::TEXT_SECONDARY };
                        let lw = gfx::text_width(&fonts.regular, fs_sub, label);
                        gfx::draw_text(pm, &fonts.regular, fs_sub, bx + (bw - lw) / 2.0, mid + fs_sub * 0.35, label, col);
                        hots.push(Hot { rect: (bx, sy - off, bw, seg_h), act: Act::SetTrayState(exe.clone(), state) });
                    }
                    hots.push(Hot { rect: (cx, row.y, cw, rh), act: Act::Noop });
                }
                Kind::Pin(i) => {
                    let i = *i;
                    let has_loc = self.pins[i].2.is_some();
                    let mut btns: Vec<(char, Act, bool)> = vec![
                        ('\u{E70E}', Act::PinMove(i, -1), i == 0),
                        ('\u{E70D}', Act::PinMove(i, 1), i + 1 == self.pins.len()),
                    ];
                    if has_loc {
                        btns.push(('\u{E8DA}', Act::PinOpenLocation(i), false));
                    }
                    btns.push(('\u{E711}', Act::PinRemove(i), false));
                    let first = hots.len();
                    let n_hots = btns.iter().filter(|b| !b.2).count() + 1;
                    let row_hovered = hovered_content.is_some_and(|h| h >= first && h < first + n_hots);
                    let cols = table_columns(cx, cw, 2, s);
                    if row_hovered {
                        gfx::fill_rrect(pm, cx, y, cw, rh, theme::RADIUS_CONTROL * s, theme::FILL_SUBTLE_HOVER);
                    }
                    let isz = (theme::ICON_SIZE * s).round();
                    if let Some(set) = &self.pins[i].3 {
                        gfx::draw_image(pm, set.best_for(isz), cols[0], (mid - isz / 2.0).round(), isz, 1.0);
                    }
                    let name_x = cols[0] + isz + 12.0 * s;
                    let t = gfx::fit_text(&fonts.regular, fs, &row.label, cols[1] - name_x - 12.0 * s);
                    gfx::draw_text(pm, &fonts.regular, fs, name_x, mid + fs * 0.35, &t, TEXT);

                    // Row actions (32px subtle buttons) appear on hover, over the end of the path column
                    let bs = (32.0 * s).round();
                    let gap = (4.0 * s).round();
                    let actions_w = btns.len() as f32 * (bs + gap);
                    let path_w = (cx + cw - 12.0 * s) - cols[1] - if row_hovered { actions_w } else { 0.0 };
                    let t = gfx::fit_text(&fonts.regular, fs_sub, &row.sub, path_w);
                    gfx::draw_text(pm, &fonts.regular, fs_sub, cols[1], mid + fs_sub * 0.35, &t, theme::TEXT_SECONDARY);
                    let total_b = btns.len();
                    for (k, (g, act, disabled)) in btns.into_iter().enumerate() {
                        let bx = cx + cw - 8.0 * s - (bs + gap) * (total_b - k) as f32 + gap;
                        let by = (mid - bs / 2.0).round();
                        if !disabled {
                            let hovered = hovered_content == Some(hots.len());
                            if row_hovered {
                                if hovered {
                                    gfx::fill_rrect(pm, bx, by, bs, bs, theme::RADIUS_CONTROL * s, theme::FILL_CONTROL_HOVER);
                                }
                                if let Some(icons) = &fonts.icons {
                                    gfx::draw_glyph_centered(pm, icons, (theme::CHEVRON_SIZE * s).round(), g, bx + bs / 2.0, mid, TEXT);
                                }
                            }
                            hots.push(Hot { rect: (bx, by - off, bs, bs), act });
                        } else if row_hovered {
                            if let Some(icons) = &fonts.icons {
                                gfx::draw_glyph_centered(pm, icons, (theme::CHEVRON_SIZE * s).round(), g, bx + bs / 2.0, mid, theme::TEXT_DISABLED);
                            }
                        }
                    }
                    hots.push(Hot { rect: (cx, row.y, cw, rh), act: Act::Noop });
                }
                Kind::MonitorInfo(_) => {
                    draw_label(pm, text_x, right - text_x);
                }
            }
        }
    }

    /// Content coordinates (hot rects) -> client coordinates: undo the scroll and add the title
    /// bar that sits above the body. The inverse of the transform at the top of `hit`.
    fn content_to_client_y(&self, y: f32) -> f32 {
        y - self.scroll + settings_frame::frame_metrics(self.scale).title_h
    }

    fn hit(&self, x: f32, y: f32) -> Option<HoverTarget> {
        // client y -> body y (the body starts under the 48px title bar)
        let y = y - settings_frame::frame_metrics(self.scale).title_h;
        if y < 0.0 {
            return None;
        }
        let (sb_w, _, _) = pane_geometry(self.w as f32, self.scale, self.nav_compact);
        // The fixed command bar covers the top of the content: only its buttons are clickable there.
        if x >= sb_w && y < (HEADER_H * self.scale).round() {
            return self
                .header_hots
                .iter()
                .position(|h| x >= h.rect.0 && x < h.rect.0 + h.rect.2 && y >= h.rect.1 && y < h.rect.1 + h.rect.3)
                .map(HoverTarget::Header);
        }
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
            HoverTarget::Header(i) => self.header_hots.get(i).map(|h| h.act.clone()),
        }
    }

    // ------------------------------------------------------------ applying

    /// Save `config.toml` and notify Dock/Menu bar when WinDock is active.
    fn apply(&mut self) {
        self.apply_inner(false);
    }

    /// `preview_only`: mid-slider drag update — updates visuals live without triggering
    /// desktop `ABM_SETPOS` reflow or full shell icon re-extraction until mouse release.
    fn apply_inner(&mut self, preview_only: bool) {
        let disk = config::load();
        let mut cfg = self.cfg.clone();
        cfg.pinned = disk.pinned.clone();
        // Changed by dragging icons on the Menu Bar, never here: keep the saved order.
        cfg.tray_order = disk.tray_order.clone();
        let old = disk;
        config::save(&cfg);
        self.cfg = cfg;
        if !should_run_live_side_effects(host::is_active()) {
            return;
        }
        if !preview_only {
            if old.tray_host != self.cfg.tray_host {
                if self.cfg.tray_host {
                    crate::tray::start(&self.cfg.tray_hidden, &self.cfg.tray_overflow);
                } else {
                    crate::tray::stop();
                }
            }
            if old.tray_hidden != self.cfg.tray_hidden || old.tray_overflow != self.cfg.tray_overflow {
                crate::tray::set_filters(&self.cfg.tray_hidden, &self.cfg.tray_overflow);
            }
            if old.hide_taskbar != self.cfg.hide_taskbar {
                if self.cfg.hide_taskbar && !host::keep_taskbar() {
                    crate::taskbar::hide();
                } else {
                    crate::taskbar::restore();
                }
            }
            if old.explorer_single_window != self.cfg.explorer_single_window {
                crate::explorer_tabs::set_enabled(self.cfg.explorer_single_window, self.cfg.explorer_single_window);
            }
        }
        let wp = WPARAM(usize::from(preview_only));
        unsafe {
            let dh = util::hwnd_of(&DOCK_HWND);
            if !dh.is_invalid() {
                let _ = PostMessageW(Some(dh), WM_APP_RELOAD, wp, LPARAM(0));
            }
            let mh = util::hwnd_of(&MENUBAR_HWND);
            if !mh.is_invalid() {
                let _ = PostMessageW(Some(mh), WM_APP_RELOAD, wp, LPARAM(0));
            }
        }
    }

    fn slider_to(&mut self, f: Field, x: f32) {
        let Some(h) = self.content_hots.iter().find(|h| matches!(h.act, Act::Slider(g) if g == f)) else { return };
        let pad = 12.0 * self.scale;
        let (tx, tw) = (h.rect.0 + pad, h.rect.2 - 2.0 * pad);
        let (lo, hi, _) = Self::range(f);
        let t = ((x - tx) / tw).clamp(0.0, 1.0);
        if !self.set_value(f, lo + t * (hi - lo)) {
            return;
        }
        self.render();
        if !self.pending_apply {
            self.pending_apply = true;
            unsafe {
                SetTimer(Some(self.hwnd), T_APPLY, 120, None);
            }
        }
    }
}

// ---------------------------------------------------------------- Win11 Fluent primitives

fn draw_card_box(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32) {
    if let Some(p) = gfx::rounded_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r) {
        gfx::fill_path(pm, &p, CARD_BG);
        gfx::stroke_path(pm, &p, CARD_BORDER, 1.0);
    }
}

fn draw_win11_button(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, s: f32, label: &str, hovered: bool) {
    let fonts = gfx::fonts();
    let fs = (12.0 * s).round();
    let bg = if hovered { CONTROL_HOVER } else { CONTROL_BG };
    if let Some(p) = gfx::rounded_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 4.0 * s) {
        gfx::fill_path(pm, &p, bg);
        gfx::stroke_path(pm, &p, CONTROL_BORDER, 1.0);
    }
    // Signature WinUI 3 subtle top elevation specular highlight
    gfx::fill_rect(pm, x + 4.0 * s, y + 0.5, (w - 8.0 * s).max(0.0), 1.0, CONTROL_TOP_RIM);
    let t = gfx::fit_text(&fonts.regular, fs, label, (w - 16.0 * s).max(20.0 * s));
    let tw = gfx::text_width(&fonts.regular, fs, &t);
    gfx::draw_text(pm, &fonts.regular, fs, x + (w - tw) / 2.0, y + h / 2.0 + fs * 0.35, &t, TEXT);
}

/// ToggleSwitch: translucent hollow pill with thin outline when OFF; when ON a deep accent
/// fill with a white knob (with a soft shadow), which reads cleaner than WinUI's dark knob
/// on a saturated blue.
fn draw_win11_switch(pm: &mut Pixmap, tx: f32, mid: f32, tw: f32, th: f32, s: f32, on: bool, accent: Rgba) {
    let ty = mid - th / 2.0;
    if on {
        gfx::fill_rrect(pm, tx, ty, tw, th, th / 2.0, accent);
        let kx = tx + tw - th / 2.0;
        gfx::fill_circle(pm, kx, mid + 0.6 * s, 7.0 * s, [0, 0, 0, 46]);
        gfx::fill_circle(pm, kx, mid, 6.5 * s, [255, 255, 255, 255]);
    } else {
        if let Some(p) = gfx::rounded_rect(tx + 0.5, ty + 0.5, tw - 1.0, th - 1.0, th / 2.0) {
            // WinUI ToggleSwitch off: 1px secondary stroke, 12px knob
            gfx::fill_path(pm, &p, [0, 0, 0, 26]);
            gfx::stroke_path(pm, &p, theme::TEXT_SECONDARY, 1.0 * s);
        }
        gfx::fill_circle(pm, tx + th / 2.0, mid, 6.0 * s, theme::TEXT_SECONDARY);
    }
}

/// A little desktop: folds of light under the Dock, the Menu Bar and its panel, or in grey under a
/// taskbar while WinDock is off.
fn draw_desktop_preview(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, s: f32, active: bool) {
    use tiny_skia::*;
    let Some(mut small) = Pixmap::new(w as u32, h as u32) else { return };
    let shade = |c: [u8; 3]| {
        let grey = (0.3 * c[0] as f32 + 0.59 * c[1] as f32 + 0.11 * c[2] as f32) * 0.55;
        if active { Color::from_rgba8(c[0], c[1], c[2], 255) } else { Color::from_rgba8(grey as u8, grey as u8, grey as u8 + 3, 255) }
    };
    let down = |y0: f32, y1: f32, from: Color, to: Color| {
        let stops = vec![GradientStop::new(0.0, from), GradientStop::new(1.0, to)];
        let shader = LinearGradient::new(Point::from_xy(0.0, y0), Point::from_xy(0.0, y1), stops, SpreadMode::Pad, Transform::identity());
        Paint { shader: shader.unwrap_or(Shader::SolidColor(from)), anti_alias: true, ..Default::default() }
    };
    let id = Transform::identity();
    if let Some(all) = Rect::from_xywh(0.0, 0.0, w, h) {
        small.fill_rect(all, &down(0.0, h, shade([14, 24, 66]), shade([38, 74, 190])), id, None);
    }
    // (where a fold begins on the left and on the right, how much it swings, its light and its shade)
    let folds: [(f32, f32, f32, [u8; 3], [u8; 3]); 4] = [
        (0.38, 0.30, 0.07, [58, 120, 255], [40, 40, 150]),
        (0.58, 0.40, -0.06, [146, 92, 246], [84, 40, 130]),
        (0.80, 0.52, 0.05, [250, 122, 150], [150, 60, 110]),
        (0.98, 0.74, -0.05, [255, 184, 112], [220, 110, 100]),
    ];
    for (left, right, swing, light, dark) in folds {
        let edge = |u: f32| (left + (right - left) * u + swing * (u * 5.2).sin()) * h;
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, edge(0.0));
        for i in 1..=24 {
            let u = i as f32 / 24.0;
            pb.line_to(u * w, edge(u));
        }
        let rim = pb.clone().finish();
        pb.line_to(w, h);
        pb.line_to(0.0, h);
        pb.close();
        if let Some(p) = pb.finish() {
            let top = left.min(right) * h;
            small.fill_path(&p, &down(top, top + 0.55 * h, shade(light), shade(dark)), FillRule::Winding, id, None);
        }
        if let Some(p) = rim {
            gfx::stroke_path(&mut small, &p, [255, 255, 255, 46], 0.6 * s);
        }
    }

    if active {
        let glass = |pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32| {
            gfx::fill_rrect(pm, x, y, w, h, r, [24, 26, 38, 150]);
            if let Some(p) = gfx::rounded_rect(x, y, w, h, r) {
                gfx::stroke_path(pm, &p, [255, 255, 255, 70], 0.5 * s);
            }
        };
        // the bar, with a name on the left and what is told on the right
        gfx::fill_rect(&mut small, 0.0, 0.0, w, 6.0 * s, [12, 14, 26, 130]);
        gfx::fill_rrect(&mut small, 4.0 * s, 2.2 * s, 11.0 * s, 1.6 * s, 0.8 * s, [255, 255, 255, 220]);
        for (from_right, wide) in [(13.0, 9.0), (17.5, 2.6), (21.8, 2.6)] {
            gfx::fill_rrect(&mut small, w - from_right * s, 2.2 * s, wide * s, 1.6 * s, 0.8 * s, [255, 255, 255, 200]);
        }
        // the panel under it
        let (px, py) = (w - 31.0 * s, 9.0 * s);
        glass(&mut small, px, py, 27.0 * s, 25.0 * s, 5.0 * s);
        gfx::fill_rrect(&mut small, px + 3.0 * s, py + 3.0 * s, 9.5 * s, 5.5 * s, 2.7 * s, [10, 132, 255, 255]);
        gfx::fill_rrect(&mut small, px + 14.5 * s, py + 3.0 * s, 9.5 * s, 5.5 * s, 2.7 * s, [255, 255, 255, 70]);
        for (down, full) in [(12.0, 0.7), (18.0, 0.45)] {
            gfx::fill_rrect(&mut small, px + 3.0 * s, py + down * s, 21.0 * s, 2.6 * s, 1.3 * s, [255, 255, 255, 60]);
            gfx::fill_rrect(&mut small, px + 3.0 * s, py + down * s, 21.0 * full * s, 2.6 * s, 1.3 * s, [255, 255, 255, 235]);
        }
        // the Dock, as if the mouse were over it
        let icons: [([u8; 3], [u8; 3], f32); 6] = [
            ([92, 200, 255], [20, 110, 240], 6.0),
            ([255, 214, 92], [250, 150, 30], 7.0),
            ([120, 236, 150], [30, 178, 90], 9.0),
            ([255, 140, 150], [236, 56, 90], 9.0),
            ([200, 160, 255], [120, 80, 236], 7.0),
            ([250, 250, 252], [196, 200, 212], 6.0),
        ];
        let (gap, pad) = (2.2 * s, 3.4 * s);
        let dw = icons.iter().map(|i| i.2 * s).sum::<f32>() + gap * 5.0 + pad * 2.0;
        let (dx, dy, dh) = ((w - dw) / 2.0, h - 14.0 * s, 11.0 * s);
        glass(&mut small, dx, dy, dw, dh, 3.8 * s);
        let mut ix = dx + pad;
        for (light, dark, size) in icons {
            let size = size * s;
            let iy = dy + dh - 2.6 * s - size;
            if let Some(p) = gfx::rounded_rect(ix, iy, size, size, size * 0.27) {
                small.fill_path(&p, &down(iy, iy + size, shade(light), shade(dark)), FillRule::Winding, id, None);
            }
            ix += size + gap;
        }
    } else {
        gfx::fill_rect(&mut small, 0.0, h - 8.0 * s, w, 8.0 * s, [24, 24, 28, 235]);
        for i in 0..5 {
            gfx::fill_rrect(&mut small, w / 2.0 + (i as f32 * 7.0 - 16.0) * s, h - 6.0 * s, 4.0 * s, 4.0 * s, 1.0 * s, [165, 165, 172, 230]);
        }
    }

    let (x, y, r) = (x.round(), y.round(), 8.0 * s);
    let picture = Paint { shader: Pattern::new(small.as_ref(), SpreadMode::Pad, FilterQuality::Nearest, 1.0, Transform::from_translate(x, y)), anti_alias: true, ..Default::default() };
    if let Some(p) = gfx::rounded_rect(x, y, w, h, r) {
        pm.fill_path(&p, &picture, FillRule::Winding, id, None);
    }
    if let Some(p) = gfx::rounded_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r) {
        gfx::stroke_path(pm, &p, [255, 255, 255, 56], 1.0);
    }
}

/// Run an action outside the Settings borrow (safe for modal menus / dialogs / host switches).
fn run(act: Act, hwnd: HWND, x: f32) {
    match act {
        Act::SelectTab(tab) => {
            with(|s| s.select_tab(tab));
        }
        Act::Noop => {}
        Act::ToggleNav => {
            with(|s| {
                s.nav_compact = !s.nav_compact;
                s.hover = None;
                s.build();
                s.render();
            });
            crate::tooltip::hide();
        }
        Act::MasterToggle => {
            host::set_active(!host::is_active());
        }
        Act::SetAutostart(want) => {
            let raw = hwnd.0 as isize;
            std::thread::spawn(move || {
                let ok = elevation::set_autostart(want);
                let now = elevation::autostart();
                let h = HWND(raw as *mut _);
                unsafe {
                    if IsWindow(Some(h)).as_bool() {
                        let _ = PostMessageW(
                            Some(h),
                            WM_SETTINGS_AUTOSTART,
                            WPARAM(autostart_to_wparam(now)),
                            LPARAM(isize::from(!ok)),
                        );
                    }
                }
            });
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
                    Field::ExplorerSingleWindow => c.explorer_single_window = !c.explorer_single_window,
                    Field::Magnify => c.magnification = if c.magnification > 1.001 { 1.0 } else { 1.75 },
                    Field::StartButton => c.start_button = !c.start_button,
                    Field::TrashButton => c.trash_button = !c.trash_button,
                    Field::DesktopButton => c.desktop_button = !c.desktop_button,
                    Field::MacPanels => c.mac_panels = !c.mac_panels,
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
                crate::quit("starting again as administrator");
            }
        }
        Act::SetTrayState(exe, state) => {
            use crate::tray::TrayPlacement;
            with(|s| {
                s.cfg.tray_hidden.retain(|h| !h.eq_ignore_ascii_case(&exe));
                s.cfg.tray_overflow.retain(|o| !o.eq_ignore_ascii_case(&exe));
                match state {
                    TrayPlacement::Show => {}
                    TrayPlacement::Overflow => s.cfg.tray_overflow.push(exe.clone()),
                    TrayPlacement::Hidden => s.cfg.tray_hidden.push(exe.clone()),
                }
                s.apply();
                s.render();
            });
        }
        Act::PinMove(i, d) => {
            with(|s| {
                // The row index is from the list on screen; the Dock may have changed the pins
                // since (drag, unpin), so find the app by its path in the current file.
                let shown = s.pins_sig.0.get(i).cloned();
                s.cfg = config::load();
                let i = shown.and_then(|p| s.cfg.pinned.iter().position(|x| *x == p)).unwrap_or(usize::MAX);
                let j = i as i64 + d as i64;
                if i < s.cfg.pinned.len() && j >= 0 && (j as usize) < s.cfg.pinned.len() {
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
                let shown = s.pins_sig.0.get(i).cloned();
                s.cfg = config::load();
                let i = shown.and_then(|p| s.cfg.pinned.iter().position(|x| *x == p)).unwrap_or(usize::MAX);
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
        Act::MergeExplorerNow => {
            crate::explorer_tabs::merge_once_async();
        }
        Act::Restart => crate::restart(),
        Act::QuitApp => crate::quit("settings"),
    }
}

fn choice_menu(f: Field, hwnd: HWND) {
    let Some((cfg, anchor)) = with(|s| {
        let anchor = s
            .content_hots
            .iter()
            .find(|h| matches!(h.act, Act::Choice(g) if g == f))
            .map(|h| {
                let mut pt = POINT { x: h.rect.0.round() as i32, y: s.content_to_client_y(h.rect.1 + h.rect.3).round() as i32 };
                let mut up = POINT { x: pt.x, y: s.content_to_client_y(h.rect.1).round() as i32 };
                unsafe {
                    let _ = ClientToScreen(hwnd, &mut pt);
                    let _ = ClientToScreen(hwnd, &mut up);
                }
                let gap = (4.0 * s.scale).round() as i32;
                crate::menu::Anchor::Dropdown { x: pt.x, top: pt.y + gap, above: up.y - gap }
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
        Field::Language => language_options()
            .into_iter()
            .enumerate()
            .map(|(i, (code, label))| crate::menu::Entry::checked_item(i + 1, label, code == cfg.language))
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
        Field::Language => {
            let code = language_options()[i].0;
            let changed = with(|s| {
                let changed = s.cfg.language != code;
                s.cfg.language = code.to_string();
                s.apply();
                changed
            })
            .unwrap_or(false);
            if changed {
                // every string on screen was made in the old language: start again in the new one
                crate::restart();
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- window procedure

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("settings", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    use settings_frame::CaptionButton;
    match msg {
        WM_NCCALCSIZE if wp.0 != 0 => {
            // Keep the side and bottom frame, drop the caption: the client reaches the top edge.
            let params = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
            let top = params.rgrc[0].top;
            let _ = DefWindowProcW(hwnd, msg, wp, lp);
            params.rgrc[0].top = top + settings_frame::maximized_inset(frame_thickness(hwnd), IsZoomed(hwnd).as_bool());
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let def = DefWindowProcW(hwnd, msg, wp, lp);
            if def.0 != HTCLIENT as isize {
                return def; // side / bottom resize borders
            }
            let mut p = POINT { x: (lp.0 & 0xFFFF) as u16 as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut p);
            let zoomed = IsZoomed(hwnd).as_bool();
            let border = if zoomed { 0.0 } else { frame_thickness(hwnd) as f32 };
            let hit = with(|s| {
                let (m, search) = s.title_layout();
                settings_frame::title_hit(p.x as f32, p.y as f32, s.w as f32, &m, search, border)
            })
            .unwrap_or(settings_frame::TitleHit::Client);
            LRESULT(match hit {
                settings_frame::TitleHit::Caption => HTCAPTION,
                // HTMAXBUTTON also makes Windows 11 offer Snap Layouts on hover.
                settings_frame::TitleHit::Button(CaptionButton::Minimize) => HTMINBUTTON,
                settings_frame::TitleHit::Button(CaptionButton::Maximize) => HTMAXBUTTON,
                settings_frame::TitleHit::Button(CaptionButton::Close) => HTCLOSE,
                settings_frame::TitleHit::ResizeTop => HTTOP,
                _ => HTCLIENT,
            } as isize)
        }
        WM_NCMOUSEMOVE => {
            let b = caption_button_of(wp.0 as u32);
            with(|s| {
                if b.is_some() && !s.nc_tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT_FLAGS(TME_LEAVE.0 | TME_NONCLIENT_FLAG),
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    s.nc_tracking = true;
                }
                if s.caption_hover != b {
                    s.caption_hover = b;
                    s.compose_window();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            });
            if b.is_some() {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_NCMOUSELEAVE_MSG => {
            with(|s| {
                s.nc_tracking = false;
                if s.caption_hover.take().is_some() | s.caption_pressed.take().is_some() {
                    s.compose_window();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            });
            LRESULT(0)
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if caption_button_of(wp.0 as u32).is_some() => {
            // Handled here: DefWindowProc would track (and paint) the classic buttons.
            with(|s| {
                s.caption_pressed = caption_button_of(wp.0 as u32);
                s.compose_window();
                let _ = InvalidateRect(Some(hwnd), None, false);
            });
            LRESULT(0)
        }
        WM_NCLBUTTONUP if caption_button_of(wp.0 as u32).is_some() => {
            let b = caption_button_of(wp.0 as u32);
            let clicked = with(|s| {
                let was = s.caption_pressed.take();
                s.compose_window();
                let _ = InvalidateRect(Some(hwnd), None, false);
                was
            })
            .flatten();
            if clicked.is_some() && clicked == b {
                match clicked {
                    Some(CaptionButton::Minimize) => {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    Some(CaptionButton::Maximize) => {
                        let _ = ShowWindow(hwnd, if IsZoomed(hwnd).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
                    }
                    Some(CaptionButton::Close) => {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    None => {}
                }
            }
            LRESULT(0)
        }
        WM_NCRBUTTONUP if wp.0 as u32 == HTCAPTION => {
            let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
            window_menu(hwnd, x, y);
            LRESULT(0)
        }
        WM_SYSCHAR if wp.0 == 0x20 => {
            // Alt+Space: the window menu (the window has no system menu of its own).
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let title_h = with(|s| settings_frame::frame_metrics(s.scale).title_h).unwrap_or(48.0) as i32;
            window_menu(hwnd, r.left + 8, r.top + title_h);
            LRESULT(0)
        }
        WM_NCLBUTTONUP => {
            // Released somewhere else after pressing a caption button: cancel the press.
            with(|s| {
                if s.caption_pressed.take().is_some() {
                    s.compose_window();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            S.with(|c| {
                if let Ok(g) = c.try_borrow() {
                    if let Some(pm) = g.as_ref().and_then(|s| s.pm.as_ref()) {
                        gfx::blit_alpha(hdc, pm);
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            let scale = with(|s| s.scale).unwrap_or_else(|| util::primary_monitor().1);
            let mut r = RECT { left: 0, top: 0, right: (640.0 * scale) as i32, bottom: (480.0 * scale) as i32 };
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
                s.brand_icon = app_icon::render_pixmap((40.0 * s.scale).round() as u32);
                s.title_icon = app_icon::render_pixmap(settings_frame::frame_metrics(s.scale).icon_size as u32);
                extend_frame(hwnd, s.scale, s.mica);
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
        WM_SETTINGS_AUTOSTART => {
            let now = autostart_from_wparam(wp.0);
            let failed = lp.0 != 0;
            with(|s| {
                if s.autostart != now {
                    s.autostart = now;
                    s.build();
                    s.render();
                }
            });
            if failed {
                let text = windows::core::HSTRING::from(tr("Không đổi được cách khởi động (có thể bạn đã từ chối hộp thoại quyền quản trị)."));
                MessageBoxW(Some(hwnd), &text, w!("WinDock"), MB_OK | MB_ICONWARNING);
            }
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
                let (_, search) = s.title_layout();
                let on_search = search.is_some_and(|(sx, sy, sw, sh)| {
                    (x as f32) >= sx && (x as f32) < sx + sw && (y as f32) >= sy && (y as f32) < sy + sh
                });
                if on_search != s.search_hover {
                    s.search_hover = on_search;
                    s.compose_window();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                let h = s.hit(x as f32, y as f32);
                if h != s.hover {
                    s.hover = h;
                    crate::tooltip::hide();
                    let _ = KillTimer(Some(hwnd), T_NAV_TIP);
                    if matches!(h, Some(HoverTarget::Sidebar(_))) && settings_frame::nav_geometry(s.w as f32, s.scale, s.nav_compact).compact {
                        SetTimer(Some(hwnd), T_NAV_TIP, 500, None);
                    }
                    let clickable = h.and_then(|t| s.act_for(t)).is_some_and(|a| a != Act::Noop);
                    let cursor = if clickable { IDC_HAND } else { IDC_ARROW };
                    SetCursor(LoadCursorW(None, cursor).ok());
                    s.render();
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            crate::tooltip::hide();
            let _ = KillTimer(Some(hwnd), T_NAV_TIP);
            with(|s| {
                s.tracking = false;
                if std::mem::take(&mut s.search_hover) {
                    s.compose_window();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                if s.hover.take().is_some() {
                    s.render();
                }
            });
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hand = with(|s| s.hover.and_then(|t| s.act_for(t)).is_some_and(|a| a != Act::Noop)).unwrap_or(false);
            if (lp.0 & 0xFFFF) as u32 == HTCLIENT {
                SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = util::lparam_xy(lp);
            // Search box: focus it; a click anywhere else takes the focus away (results stay).
            let on_search = with(|s| {
                let (_, search) = s.title_layout();
                let hit = search.is_some_and(|(sx, sy, sw, sh)| {
                    (x as f32) >= sx && (x as f32) < sx + sw && (y as f32) >= sy && (y as f32) < sy + sh
                });
                if hit {
                    s.start_search();
                } else if let Some(q) = s.search.as_mut() {
                    q.focused = false;
                }
                s.compose_window();
                hit
            })
            .unwrap_or(false);
            let _ = InvalidateRect(Some(hwnd), None, false);
            if on_search {
                SetTimer(Some(hwnd), T_CARET, 530, None);
                return LRESULT(0);
            }
            let _ = KillTimer(Some(hwnd), T_CARET);
            let act = with(|s| s.hit(x as f32, y as f32).and_then(|t| s.act_for(t))).flatten();
            if let Some(a) = act {
                run(a, hwnd, x as f32);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with(|s| {
                if s.caption_pressed.take().is_some() {
                    s.compose_window();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            });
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
        WM_CHAR => {
            let c = char::from_u32(wp.0 as u32);
            let typed = with(|s| {
                let focused = s.search.as_ref().is_some_and(|q| q.focused);
                match c {
                    Some(c) if focused && c as u32 >= 0x20 && c as u32 != 0x7F => {
                        s.search_key(EditKey::Char(c));
                        s.render();
                        true
                    }
                    _ => focused,
                }
            })
            .unwrap_or(false);
            if typed {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_TIMER if wp.0 == T_CARET => {
            let keep = with(|s| match s.search.as_mut() {
                Some(q) if q.focused => {
                    q.caret_on = !q.caret_on;
                    s.compose_window();
                    true
                }
                _ => false,
            })
            .unwrap_or(false);
            if keep {
                let _ = InvalidateRect(Some(hwnd), None, false);
            } else {
                let _ = KillTimer(Some(hwnd), T_CARET);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_NAV_TIP => {
            let _ = KillTimer(Some(hwnd), T_NAV_TIP);
            let tip = with(|s| match s.hover {
                Some(HoverTarget::Sidebar(i)) => {
                    let label = match i {
                        0 => if s.nav_compact { tr("Mở rộng menu") } else { tr("Thu gọn menu") },
                        i if i <= Tab::ALL.len() => Tab::ALL[i - 1].title(),
                        i if i == Tab::ALL.len() + 1 => tr("Mở file cấu hình"),
                        _ => tr("Thoát WinDock"),
                    };
                    let r = s.sidebar_hots.get(i)?.rect;
                    let top = settings_frame::frame_metrics(s.scale).title_h;
                    let tw = gfx::text_width(&gfx::fonts().regular, (12.5 * s.scale).round(), label);
                    let mut p = POINT { x: (r.0 + r.2 + 8.0 * s.scale + tw / 2.0 + 10.0 * s.scale) as i32, y: (top + r.1 + r.3 / 2.0 - 13.0 * s.scale) as i32 };
                    let _ = ClientToScreen(hwnd, &mut p);
                    Some((label, p, s.scale))
                }
                _ => None,
            })
            .flatten();
            if let Some((label, p, scale)) = tip {
                crate::tooltip::show(label, p.x, p.y, scale);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == T_APPLY => {
            let _ = KillTimer(Some(hwnd), T_APPLY);
            with(|s| {
                s.pending_apply = false;
                let preview_only = s.slider.is_some();
                s.apply_inner(preview_only);
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f32;
            with(|s| {
                let old = s.scroll;
                s.scroll -= delta / 120.0 * 60.0 * s.scale;
                s.clamp_scroll();
                if (s.scroll - old).abs() > 0.01 {
                    s.hover = None;
                    s.render();
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wp.0 as u16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            // Ctrl+F: focus the search box
            if ctrl && vk == b'F' as u16 {
                with(|s| {
                    s.start_search();
                    s.compose_window();
                });
                SetTimer(Some(hwnd), T_CARET, 530, None);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            let focused = with(|s| s.search.as_ref().is_some_and(|q| q.focused)).unwrap_or(false);
            if focused {
                let key = match vk {
                    v if v == VK_BACK.0 && ctrl => Some(EditKey::CtrlBackspace),
                    v if v == VK_BACK.0 => Some(EditKey::Backspace),
                    v if v == VK_DELETE.0 => Some(EditKey::Delete),
                    v if v == VK_HOME.0 => Some(EditKey::Home),
                    v if v == VK_END.0 => Some(EditKey::End),
                    v if v == VK_LEFT.0 => Some(EditKey::Left),
                    v if v == VK_RIGHT.0 => Some(EditKey::Right),
                    _ => None,
                };
                if let Some(k) = key {
                    with(|s| {
                        s.search_key(k);
                        s.render();
                    });
                    return LRESULT(0);
                }
                if ctrl && vk == b'A' as u16 {
                    with(|s| {
                        if let Some(q) = s.search.as_mut() {
                            q.select_all = !q.edit.text.is_empty();
                        }
                        s.compose_window();
                    });
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 {
                    // Enter: open the page of the first result
                    with(|s| {
                        let first = s.rows.iter().find_map(|r| match &r.kind {
                            Kind::Section(t) => Tab::ALL.into_iter().find(|tab| tab.title() == t.as_str()),
                            _ => None,
                        });
                        if let Some(tab) = first {
                            s.select_tab(tab);
                        }
                    });
                    let _ = KillTimer(Some(hwnd), T_CARET);
                    return LRESULT(0);
                }
            }
            if vk == VK_ESCAPE.0 {
                // Esc clears an active search (back to the previous page); otherwise closes.
                let had_search = with(|s| {
                    let had = s.search.is_some();
                    if had {
                        s.end_search();
                        s.render();
                    }
                    had
                })
                .unwrap_or(false);
                if had_search {
                    let _ = KillTimer(Some(hwnd), T_CARET);
                    return LRESULT(0);
                }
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
                    let old = s.scroll;
                    s.scroll += d * s.scale;
                    s.clamp_scroll();
                    if (s.scroll - old).abs() > 0.01 {
                        s.hover = None;
                        s.render();
                    }
                });
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_ACTIVATE => {
            let active = (wp.0 & 0xFFFF) != 0;
            if !active {
                crate::tooltip::hide();
                let _ = KillTimer(Some(hwnd), T_NAV_TIP);
            }
            with(|s| {
                let mut dirty = s.window_active != active;
                s.window_active = active;
                if !active {
                    dirty |= s.caption_pressed.take().is_some();
                    // No blinking caret (a 530 ms timer) while the window is in the background.
                    if let Some(q) = s.search.as_mut() {
                        if q.caret_on {
                            q.caret_on = false;
                            dirty = true;
                        }
                    }
                    let _ = KillTimer(Some(hwnd), T_CARET);
                } else if s.search.as_ref().is_some_and(|q| q.focused) {
                    SetTimer(Some(hwnd), T_CARET, 530, None);
                }
                if dirty {
                    s.compose_window();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            });
            if (wp.0 & 0xFFFF) != 0 {
                let skip = with(|s| std::mem::take(&mut s.skip_next_activate)).unwrap_or(false);
                if !skip {
                    refresh_lists();
                    spawn_autostart_query(hwnd);
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_EXITSIZEMOVE => {
            save_window_bounds(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            save_window_bounds(hwnd);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            save_window_bounds(hwnd);
            crate::tooltip::hide();
            for t in [T_APPLY, T_CARET, T_NAV_TIP] {
                let _ = KillTimer(Some(hwnd), t);
            }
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
            gfx::release_blit_scratch();
            util::post(&DOCK_HWND, WM_APP_REFRESH);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The window menu (Restore / Minimize / Maximize / Close) on a title-bar right-click or Alt+Space,
/// drawn like WinDock's other menus.
fn window_menu(hwnd: HWND, x: i32, y: i32) {
    use crate::menu::{self, Anchor, Entry};
    let (zoomed, iconic) = unsafe { (IsZoomed(hwnd).as_bool(), IsIconic(hwnd).as_bool()) };
    let pick = |on: bool, id: usize, label: &str, glyph: char| {
        if on {
            Entry::item(id, label, Some(glyph))
        } else {
            Entry::disabled_item(id, label, Some(glyph))
        }
    };
    let items = vec![
        pick(zoomed || iconic, 1, tr("Khôi phục"), '\u{E923}'),
        pick(!iconic, 2, tr("Thu nhỏ"), '\u{E921}'),
        pick(!zoomed, 3, tr("Phóng to"), '\u{E922}'),
        Entry::Separator,
        Entry::item(4, tr("Đóng"), Some('\u{E8BB}')),
    ];
    let cmd = menu::show(hwnd, Anchor::BelowLeft { x, top: y }, &items);
    unsafe {
        match cmd {
            1 => {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            2 => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            3 => {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
            4 => {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            _ => {}
        }
    }
}

const WM_NCMOUSELEAVE_MSG: u32 = 0x02A2;
const TME_NONCLIENT_FLAG: u32 = 0x0000_0010;

/// The caption button behind a non-client hit-test code (`wParam` of `WM_NC*` mouse messages).
fn caption_button_of(ht: u32) -> Option<settings_frame::CaptionButton> {
    use settings_frame::CaptionButton;
    match ht {
        HTMINBUTTON => Some(CaptionButton::Minimize),
        HTMAXBUTTON => Some(CaptionButton::Maximize),
        HTCLOSE => Some(CaptionButton::Close),
        _ => None,
    }
}

/// Resize-frame thickness (sizing border + padded border) for the window's current DPI.
fn frame_thickness(hwnd: HWND) -> i32 {
    unsafe {
        use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Extend the DWM frame so the system draws the caption buttons in the custom title bar.
/// With Mica the whole client is glass ("sheet of glass"): transparent pixels then show the
/// Mica backdrop. Extending only the title bar leaves the rest opaque, and transparent pixels
/// there (the navigation pane) render pure black.
fn extend_frame(hwnd: HWND, scale: f32, mica: bool) {
    let top = settings_frame::frame_metrics(scale).title_h as i32;
    let margins = if mica {
        windows::Win32::UI::Controls::MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 }
    } else {
        windows::Win32::UI::Controls::MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: top, cyBottomHeight: 0 }
    };
    unsafe {
        let _ = windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

fn save_window_bounds(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            return;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() && r.right > r.left && r.bottom > r.top {
            crate::window_state::save_settings_bounds([r.left, r.top, r.right - r.left, r.bottom - r.top]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Settings` without a window: default config, empty lists, rows built for `tab`.
    pub(super) fn test_settings(tab: Tab, scale: f32) -> Settings {
        let px = || Pixmap::new(1, 1).unwrap();
        let mut s = Settings {
            hwnd: HWND::default(),
            mica: true,
            cfg: Config::default(),
            tab,
            autostart: Autostart::Off,
            start_menu_shortcut: false,
            accent: [96, 205, 255, 255],
            scale,
            w: (1000.0 * scale) as i32,
            h: (700.0 * scale) as i32,
            scroll: 0.0,
            content_h: 0.0,
            rows: vec![],
            sidebar_hots: vec![],
            content_hots: vec![],
            header_hots: vec![],
            hover: None,
            tracking: false,
            slider: None,
            pending_apply: false,
            skip_next_activate: false,
            pm: None,
            body_pm: None,
            title_icon: px(),
            window_active: true,
            search_hover: false,
            caption_hover: None,
            caption_pressed: None,
            nc_tracking: false,
            nav_compact: false,
            search: None,
            brand_icon: px(),
            hicon_big: None,
            hicon_small: None,
            tray: vec![],
            pins: vec![],
            pins_sig: (vec![], 0),
            monitors: vec![],
        };
        s.build();
        s
    }

    #[test]
    fn cards_use_winui_heights_and_gaps() {
        let s = test_settings(Tab::Dock, 1.0);
        let cards: Vec<&Row> = s.rows.iter().filter(|r| !matches!(r.kind, Kind::Section(_))).collect();
        assert!(cards.iter().all(|r| r.h == 64.0 || r.h == 48.0));
        assert_eq!(cards[1].y - (cards[0].y + cards[0].h), 2.0);
        assert!(s.rows[0].y >= 56.0); // below the command bar
    }

    /// `test_settings` plus `n` fake pinned apps.
    fn test_settings_with_pins(tab: Tab, scale: f32, n: usize) -> Settings {
        let mut s = test_settings(tab, scale);
        s.pins = (0..n).map(|i| (format!("C:\\x{i}.exe"), format!("App {i}"), None, None)).collect();
        s.build();
        s
    }

    #[test]
    fn pins_and_tray_render_as_tables() {
        let s = test_settings_with_pins(Tab::Pins, 1.0, 3);
        assert!(matches!(s.rows[0].kind, Kind::TableHeader(_)));
        assert_eq!(s.rows.iter().filter(|r| matches!(r.kind, Kind::Pin(_))).count(), 3);
        assert!(s.rows.iter().filter(|r| matches!(r.kind, Kind::Pin(_))).all(|r| r.h == 40.0));
    }

    #[test]
    fn no_results_shows_empty_state_and_esc_restores_tab() {
        let mut s = test_settings(Tab::MenuBar, 1.0);
        s.start_search();
        s.search_type("zzzz");
        assert!(s.rows.iter().any(|r| matches!(&r.kind, Kind::Info(t) if t.contains("Không tìm thấy"))));
        s.end_search();
        assert_eq!(s.tab, Tab::MenuBar);
        assert!(s.search.is_none());
    }

    #[test]
    fn picking_overview_while_searching_from_overview_shows_the_page() {
        let mut s = test_settings(Tab::Overview, 1.0);
        let page: Vec<String> = s.rows.iter().map(|r| r.label.clone()).collect();
        s.start_search();
        s.search_type("phong to");
        s.select_tab(Tab::Overview);
        assert!(s.search.is_none());
        assert_eq!(s.rows.iter().map(|r| r.label.clone()).collect::<Vec<_>>(), page, "Overview rebuilt, not stale results");
    }

    #[test]
    fn search_finds_settings_across_pages_without_diacritics() {
        let mut s = test_settings(Tab::Overview, 1.0);
        s.start_search();
        s.search_type("phong to");
        assert!(s.rows.iter().any(|r| r.label == "Phóng to khi rê chuột"));
        assert!(!s.rows.iter().any(|r| r.label == "Cỡ icon"), "only matching cards, not the whole page");
        assert!(s.rows.iter().any(|r| matches!(&r.kind, Kind::Section(t) if t == "Dock")));
    }

    #[test]
    fn header_commands_only_on_overview() {
        assert_eq!(header_commands(Tab::Overview, true).len(), 1);
        assert!(header_commands(Tab::Dock, true).is_empty());
    }

    #[test]
    fn dropdown_anchor_is_the_client_point_below_the_control() {
        // The popup must open just under the control, so the anchor has to map back onto it.
        let mut s = test_settings(Tab::MenuBar, 1.5);
        s.scroll = 37.0;
        s.content_hots = vec![Hot { rect: (900.0, 400.0, 240.0, 48.0), act: Act::Choice(Field::DateFormat) }];
        let bottom = s.content_to_client_y(400.0 + 48.0);
        assert_eq!(s.hit(1000.0, bottom - 1.0), Some(HoverTarget::Content(0)));
        assert_eq!(s.hit(1000.0, bottom + 1.0), None);
    }

    #[test]
    fn clicking_the_language_button_on_the_overview_hits_it() {
        for (w, h, scale) in [(1000.0, 1100.0, 1.0), (1400.0, 900.0, 1.0), (700.0, 1600.0, 1.0), (1924.0, 1420.0, 1.5), (1924.0, 1420.0, 2.0), (2400.0, 1700.0, 1.5)] {
            let mut s = test_settings(Tab::Overview, scale);
            s.w = w as i32;
            s.h = h as i32;
            s.render();
            let i = s
                .content_hots
                .iter()
                .position(|h| h.act == Act::Choice(Field::Language))
                .expect("the Overview has a language button");
            let r = s.content_hots[i].rect;
            let (x, y) = (r.0 + r.2 / 2.0, s.content_to_client_y(r.1 + r.3 / 2.0));
            assert_eq!(s.hit(x, y), Some(HoverTarget::Content(i)), "window {w}x{h} @{scale}, hots {:?}", s.content_hots.iter().map(|h| (h.rect, h.act.clone())).collect::<Vec<_>>());
        }
    }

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
        let (sb_w, cx, cw) = pane_geometry(640.0, 1.0, false);
        assert_eq!(sb_w, 48.0); // auto-compact NavigationView at the minimum width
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

    #[test]
    fn both_columns_of_the_overview_end_level_and_line_up_with_the_tiles() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut s = test_settings(Tab::Overview, scale);
            s.render();
            let of = |f: &dyn Fn(&Act) -> bool| s.content_hots.iter().filter(|h| f(&h.act)).map(|h| h.rect).collect::<Vec<_>>();
            let toggles = of(&|a| matches!(a, Act::Toggle(_) | Act::ToggleStartMenu));
            let tiles = of(&|a| matches!(a, Act::SelectTab(_)));
            assert_eq!((toggles.len(), tiles.len()), (4, 4));
            let left = toggles[3];
            // (the last row on the right holds a button in its middle)
            let last = of(&|a| matches!(a, Act::MergeExplorerNow))[0];
            let right_end = last.1 + last.3 / 2.0 + (60.0 * scale).round() / 2.0;
            assert!((left.1 + left.3 - right_end).abs() < 1.0, "{scale}: {} {right_end}", left.1 + left.3);
            assert!((left.0 + left.2 - tiles[1].0 - tiles[1].2).abs() <= 1.0, "{scale}: {left:?} {:?}", tiles[1]);
        }
    }

    #[test]
    fn home_columns_uses_two_columns_when_wide_and_stacks_when_narrow() {
        let wide = home_columns(252.0, 680.0, 1.0);
        assert!(wide.two_col);
        assert_eq!(wide.left_x, 252.0);
        assert!(wide.left_w >= 320.0);
        assert!(wide.right_x > wide.left_x + wide.left_w);
        assert_eq!(wide.left_w + wide.gutter + wide.right_w, 680.0);

        let narrow = home_columns(252.0, 440.0, 1.0);
        assert!(!narrow.two_col);
        assert_eq!(narrow.left_x, 252.0);
        assert_eq!(narrow.left_w, 440.0);
        assert_eq!(narrow.right_x, 252.0);
        assert_eq!(narrow.right_w, 440.0);
    }
}
