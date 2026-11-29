//! The WinDock settings window ("Cài đặt WinDock").
//!
//! A normal window drawn with the same tiny-skia helpers as the dock, styled like Windows 11
//! Settings (dark cards, toggles, sliders). Every change is written to config.toml at once
//! and the dock / menu bar are told to re-read it (WM_APP_RELOAD), so it applies live.

use std::cell::RefCell;
use std::rc::Rc;

use tiny_skia::Pixmap;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps;
use crate::config::{self, Config};
use crate::elevation::{self, Autostart};
use crate::gfx::{self, Rgba};
use crate::util::{self, DOCK_HWND, MENUBAR_HWND, WM_APP_RELOAD};

const T_APPLY: usize = 1;

const BG: Rgba = [32, 32, 32, 255];
const CARD: Rgba = [43, 43, 43, 255];
const LINE: Rgba = [255, 255, 255, 14];
const TEXT: Rgba = [255, 255, 255, 255];
const DIM: Rgba = [255, 255, 255, 150];
const ACCENT: Rgba = [76, 194, 255, 255];
const CONTROL: Rgba = [255, 255, 255, 18];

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
    Autostart,
    AllMonitors,
    DockAllWindows,
    Magnify,
    StartButton,
    TrashButton,
}

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    Section(&'static str),
    Toggle(Field),
    Slider(Field),
    Choice(Field),
    Elevation,
    Tray(usize),
    Pin(usize),
    Footer,
}

struct Row {
    kind: Kind,
    label: String,
    sub: String,
    y: f32,
    h: f32,
}

#[derive(Clone, Debug)]
enum Act {
    Toggle(Field),
    Slider(Field),
    Choice(Field),
    RunElevated,
    TrayToggle(String),
    PinMove(usize, i32),
    PinRemove(usize),
    OpenConfig,
    Restart,
}

/// A clickable rectangle (content coordinates, i.e. before scrolling).
struct Hot {
    rect: (f32, f32, f32, f32),
    act: Act,
}

struct Settings {
    hwnd: HWND,
    cfg: Config,
    autostart: Autostart,
    scale: f32,
    w: i32,
    h: i32,
    scroll: f32,
    content_h: f32,
    rows: Vec<Row>,
    hots: Vec<Hot>,
    hover: Option<usize>,
    slider: Option<Field>,
    pending_apply: bool,
    pm: Option<Pixmap>,
    tray: Vec<(String, String, Option<Rc<Pixmap>>)>,
    pins: Vec<(String, String, Option<Rc<apps::IconSet>>)>,
}

thread_local! {
    static S: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Settings) -> R) -> Option<R> {
    S.with(|s| s.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

// ---------------------------------------------------------------- public

/// Re-read config, tray programs and pins (when the window is open).
pub fn refresh_lists() {
    with(|s| {
        if s.slider.is_none() {
            s.cfg = config::load();
            s.load_lists();
            s.build();
            s.render();
        }
    });
}

/// Open the settings window (or bring it to the front).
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
        let cw = (680.0 * scale) as i32;
        let ch = ((800.0 * scale) as i32).min(work.bottom - work.top - (60.0 * scale) as i32);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: cw, bottom: ch };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), (96.0 * scale) as u32);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let x = work.left + (work.right - work.left - ww) / 2;
        let y = work.top + (work.bottom - work.top - wh) / 2;
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("WinDock.Settings"),
            w!("Cài đặt WinDock"),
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
        gfx::style_popup(hwnd, None);
        let mut s = Settings {
            hwnd,
            cfg: config::load(),
            autostart: elevation::autostart(),
            scale,
            w: cw,
            h: ch,
            scroll: 0.0,
            content_h: 0.0,
            rows: vec![],
            hots: vec![],
            hover: None,
            slider: None,
            pending_apply: false,
            pm: None,
            tray: vec![],
            pins: vec![],
        };
        s.load_lists();
        s.build();
        s.render();
        S.with(|c| *c.borrow_mut() = Some(s));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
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

/// How a date / time format looks right now.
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

fn autostart_label(a: Autostart) -> &'static str {
    match a {
        Autostart::Off => "Không",
        Autostart::Normal => "Cùng Windows",
        Autostart::Admin => "Cùng Windows, quyền quản trị",
    }
}

impl Settings {
    fn load_lists(&mut self) {
        self.tray = crate::tray::programs();
        let small = (20.0 * self.scale).round() as i32;
        self.pins = self
            .cfg
            .pinned
            .iter()
            .map(|p| {
                let pin = apps::resolve_pin(p);
                (p.clone(), pin.name, apps::icon_for(p, small, small))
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
            Field::IconSize => (32.0, 96.0, 2.0),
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
            Field::Autostart => autostart_label(self.autostart).into(),
            _ => String::new(),
        }
    }

    /// Lay out the rows (content coordinates).
    fn build(&mut self) {
        let s = self.scale;
        let mut rows: Vec<Row> = vec![];
        let mut y = 20.0 * s;
        let mut push = |kind: Kind, label: &str, sub: &str, h: f32| {
            rows.push(Row { kind, label: label.into(), sub: sub.into(), y, h: h * s });
            y += h * s;
        };
        push(Kind::Section("Dock"), "", "", 44.0);
        push(Kind::Slider(Field::IconSize), "Cỡ icon", "", 64.0);
        push(Kind::Slider(Field::IconGap), "Khoảng cách giữa các icon", "", 64.0);
        push(Kind::Toggle(Field::StartButton), "Nút Start", "Logo Windows ở đầu dock: bấm mở Start, chuột phải mở menu Win+X", 64.0);
        push(Kind::Toggle(Field::TrashButton), "Thùng rác", "Ở cuối dock: bấm để mở, thả file lên để xoá vào thùng rác", 64.0);
        push(Kind::Toggle(Field::Magnify), "Phóng to khi rê chuột", "Tắt: chỉ làm sáng icon, như taskbar Windows 11", 64.0);
        if self.cfg.magnification > 1.001 {
            push(Kind::Slider(Field::Magnification), "Mức phóng to", "", 64.0);
        }
        push(Kind::Slider(Field::DockOpacity), "Độ đậm nền dock", "", 64.0);
        push(Kind::Toggle(Field::Previews), "Xem trước cửa sổ", "Rê chuột lên icon để thấy các cửa sổ đang mở", 64.0);
        push(Kind::Toggle(Field::ShowRunning), "Hiện app đang chạy", "Cả những app chưa ghim vào Dock", 64.0);

        push(Kind::Section("Menu bar"), "", "", 52.0);
        push(Kind::Slider(Field::MenubarHeight), "Chiều cao", "", 64.0);
        push(Kind::Slider(Field::MenubarOpacity), "Độ đậm nền", "", 64.0);
        push(Kind::Toggle(Field::TrayHost), "Icon khay hệ thống", "Đưa icon khay (Zalo, Unikey…) lên menu bar", 64.0);
        push(Kind::Choice(Field::DateFormat), "Ngày", "", 64.0);
        push(Kind::Choice(Field::TimeFormat), "Giờ", "", 64.0);

        push(Kind::Section("Hệ thống"), "", "", 52.0);
        push(Kind::Choice(Field::Autostart), "Khởi động cùng Windows", "", 64.0);
        push(Kind::Elevation, "Quyền quản trị", "", 72.0);
        push(Kind::Toggle(Field::HideTaskbar), "Ẩn taskbar Windows", "Taskbar trở lại khi thoát WinDock", 64.0);
        push(Kind::Toggle(Field::ReserveSpace), "Giữ chỗ trên màn hình", "Cửa sổ phóng to không che dock và menu bar", 64.0);

        if util::monitors().len() > 1 {
            push(Kind::Section("Nhiều màn hình"), "", "", 52.0);
            push(Kind::Toggle(Field::AllMonitors), "Dock và menu bar trên mọi màn hình", "Tắt: chỉ ở màn hình chính", 64.0);
            push(Kind::Toggle(Field::DockAllWindows), "Mỗi dock hiện app của mọi màn hình", "Tắt: dock chỉ hiện app có cửa sổ trên màn hình của nó", 64.0);
        }

        if !self.tray.is_empty() {
            push(Kind::Section("Icon khay trên menu bar"), "", "", 52.0);
            for i in 0..self.tray.len() {
                let (exe, tip, _) = &self.tray[i];
                push(Kind::Tray(i), if tip.is_empty() { exe } else { tip }, exe, 52.0);
            }
        }

        push(Kind::Section("App đã ghim"), "", "", 52.0);
        if self.pins.is_empty() {
            push(Kind::Section("(chưa ghim app nào — chuột phải icon trên dock › Giữ trong Dock)"), "", "", 36.0);
        }
        for i in 0..self.pins.len() {
            let name = self.pins[i].1.clone();
            push(Kind::Pin(i), &name, "", 52.0);
        }
        push(Kind::Footer, "", "", 76.0);
        self.content_h = y + 12.0 * s;
        self.rows = rows;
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
        gfx::fill_rect(&mut pm, 0.0, 0.0, w as f32, h as f32, BG);
        let mut hots: Vec<Hot> = vec![];
        let margin = 20.0 * s;
        let cw = w as f32 - 2.0 * margin;
        let off = -self.scroll;
        let fs = (14.0 * s).round();
        let fs_sub = (12.0 * s).round();
        let n = self.rows.len();
        for ri in 0..n {
            let (kind, label, sub, y0, rh) = {
                let r = &self.rows[ri];
                (r.kind.clone(), r.label.clone(), r.sub.clone(), r.y, r.h)
            };
            let y = y0 + off;
            let in_card = !matches!(kind, Kind::Section(_) | Kind::Footer);
            if in_card {
                // card background; rounded at the top of a group and at its bottom
                let first = ri == 0 || matches!(self.rows[ri - 1].kind, Kind::Section(_));
                let last = ri + 1 >= n || matches!(self.rows[ri + 1].kind, Kind::Section(_) | Kind::Footer);
                let bg = CARD;
                let r = 6.0 * s;
                let top = if first { y } else { y - r };
                let bottom = if last { y + rh - 2.0 * s } else { y + rh + r };
                if let Some(p) = gfx::rounded_rect(margin, top, cw, bottom - top, r) {
                    gfx::fill_path(&mut pm, &p, bg);
                }
                if !first {
                    gfx::fill_rect(&mut pm, margin + 16.0 * s, y, cw - 32.0 * s, 1.0, LINE);
                }
            }
            let text_x = margin + 18.0 * s;
            let mid = y + rh / 2.0;
            let right = margin + cw - 18.0 * s;
            let draw_label = |pm: &mut Pixmap, x: f32, max_w: f32| {
                if sub.is_empty() {
                    let t = gfx::fit_text(&fonts.regular, fs, &label, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs, x, mid + fs * 0.36, &t, TEXT);
                } else {
                    let t = gfx::fit_text(&fonts.regular, fs, &label, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs, x, mid - 3.0 * s, &t, TEXT);
                    let t = gfx::fit_text(&fonts.regular, fs_sub, &sub, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs_sub, x, mid + fs_sub + 1.0 * s, &t, DIM);
                }
            };
            match kind {
                Kind::Section(title) => {
                    let f = if title.starts_with('(') { fs_sub } else { (15.0 * s).round() };
                    let font = if title.starts_with('(') { &fonts.regular } else { &fonts.bold };
                    let col = if title.starts_with('(') { DIM } else { TEXT };
                    gfx::draw_text(&mut pm, font, f, margin + 4.0 * s, y + rh - 12.0 * s, title, col);
                }
                Kind::Toggle(f) => {
                    draw_label(&mut pm, text_x, cw - 120.0 * s);
                    let on = self.toggle_value(f);
                    let (tw, th) = (40.0 * s, 20.0 * s);
                    let tx = right - tw;
                    let ty = mid - th / 2.0;
                    if on {
                        gfx::fill_rrect(&mut pm, tx, ty, tw, th, th / 2.0, ACCENT);
                        gfx::fill_circle(&mut pm, tx + tw - th / 2.0, mid, 6.0 * s, [0, 0, 0, 255]);
                    } else {
                        if let Some(p) = gfx::rounded_rect(tx + 0.5, ty + 0.5, tw - 1.0, th - 1.0, th / 2.0) {
                            gfx::stroke_path(&mut pm, &p, [255, 255, 255, 160], 1.0 * s);
                        }
                        gfx::fill_circle(&mut pm, tx + th / 2.0, mid, 5.0 * s, [255, 255, 255, 200]);
                    }
                    let lbl = if on { "Bật" } else { "Tắt" };
                    let lw = gfx::text_width(&fonts.regular, fs, lbl);
                    gfx::draw_text(&mut pm, &fonts.regular, fs, tx - 12.0 * s - lw, mid + fs * 0.36, lbl, DIM);
                    hots.push(Hot { rect: (margin, y0, cw, rh), act: Act::Toggle(f) });
                }
                Kind::Slider(f) => {
                    draw_label(&mut pm, text_x, cw * 0.4);
                    let (lo, hi, _) = Self::range(f);
                    let v = self.value(f);
                    let track_w = 220.0 * s;
                    let tx = right - track_w;
                    let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                    gfx::fill_rrect(&mut pm, tx, mid - 2.0 * s, track_w, 4.0 * s, 2.0 * s, [255, 255, 255, 60]);
                    gfx::fill_rrect(&mut pm, tx, mid - 2.0 * s, track_w * t, 4.0 * s, 2.0 * s, ACCENT);
                    let kx = tx + track_w * t;
                    gfx::fill_circle(&mut pm, kx, mid, 10.0 * s, [69, 69, 69, 255]);
                    gfx::fill_circle(&mut pm, kx, mid, 6.0 * s, ACCENT);
                    let vt = self.value_text(f);
                    let vw = gfx::text_width(&fonts.regular, fs, &vt);
                    gfx::draw_text(&mut pm, &fonts.regular, fs, tx - 18.0 * s - vw, mid + fs * 0.36, &vt, DIM);
                    hots.push(Hot { rect: (tx - 12.0 * s, y0, track_w + 24.0 * s, rh), act: Act::Slider(f) });
                }
                Kind::Choice(f) => {
                    draw_label(&mut pm, text_x, cw * 0.4);
                    let txt = self.choice_text(f);
                    let bw = (gfx::text_width(&fonts.regular, fs, &txt) + 48.0 * s).max(160.0 * s).min(cw * 0.55);
                    let (bx, bh) = (right - bw, 32.0 * s);
                    let by = mid - bh / 2.0;
                    gfx::fill_rrect(&mut pm, bx, by, bw, bh, 4.0 * s, CONTROL);
                    let t = gfx::fit_text(&fonts.regular, fs, &txt, bw - 40.0 * s);
                    gfx::draw_text(&mut pm, &fonts.regular, fs, bx + 12.0 * s, mid + fs * 0.36, &t, TEXT);
                    if let Some(icons) = &fonts.icons {
                        gfx::draw_glyph_centered(&mut pm, icons, (10.0 * s).round(), '\u{E70D}', bx + bw - 16.0 * s, mid, DIM);
                    }
                    hots.push(Hot { rect: (bx, by - off, bw, bh), act: Act::Choice(f) });
                }
                Kind::Elevation => {
                    let elevated = elevation::is_elevated();
                    let sub = if elevated {
                        "WinDock đang chạy với quyền quản trị: icon khay của app quyền admin (PowerToys…) hiện đủ."
                    } else {
                        "Cần để hiện icon khay của app chạy quyền admin như PowerToys."
                    };
                    let tmax = if elevated { cw - 36.0 * s } else { cw - 260.0 * s };
                    let t = gfx::fit_text(&fonts.regular, fs, &label, tmax);
                    gfx::draw_text(&mut pm, &fonts.regular, fs, text_x, mid - 3.0 * s, &t, TEXT);
                    let t = gfx::fit_text(&fonts.regular, fs_sub, sub, tmax);
                    gfx::draw_text(&mut pm, &fonts.regular, fs_sub, text_x, mid + fs_sub + 1.0 * s, &t, DIM);
                    if !elevated {
                        let txt = "Chạy lại với quyền quản trị";
                        let bw = gfx::text_width(&fonts.regular, fs, txt) + 28.0 * s;
                        let (bx, bh) = (right - bw, 32.0 * s);
                        let by = mid - bh / 2.0;
                        gfx::fill_rrect(&mut pm, bx, by, bw, bh, 4.0 * s, CONTROL);
                        gfx::draw_text(&mut pm, &fonts.regular, fs, bx + 14.0 * s, mid + fs * 0.36, txt, TEXT);
                        hots.push(Hot { rect: (bx, by - off, bw, bh), act: Act::RunElevated });
                    }
                }
                Kind::Tray(i) => {
                    let (exe, _, icon) = &self.tray[i];
                    let isz = (20.0 * s).round();
                    if let Some(img) = icon {
                        gfx::draw_image(&mut pm, img, text_x, mid - isz / 2.0, isz, 1.0);
                    }
                    draw_label(&mut pm, text_x + isz + 12.0 * s, cw - 200.0 * s);
                    let on = !self.cfg.tray_hidden.iter().any(|h| h.eq_ignore_ascii_case(exe));
                    let (tw, th) = (40.0 * s, 20.0 * s);
                    let tx = right - tw;
                    if on {
                        gfx::fill_rrect(&mut pm, tx, mid - th / 2.0, tw, th, th / 2.0, ACCENT);
                        gfx::fill_circle(&mut pm, tx + tw - th / 2.0, mid, 6.0 * s, [0, 0, 0, 255]);
                    } else {
                        if let Some(p) = gfx::rounded_rect(tx + 0.5, mid - th / 2.0 + 0.5, tw - 1.0, th - 1.0, th / 2.0) {
                            gfx::stroke_path(&mut pm, &p, [255, 255, 255, 160], 1.0 * s);
                        }
                        gfx::fill_circle(&mut pm, tx + th / 2.0, mid, 5.0 * s, [255, 255, 255, 200]);
                    }
                    hots.push(Hot { rect: (margin, y0, cw, rh), act: Act::TrayToggle(exe.clone()) });
                }
                Kind::Pin(i) => {
                    let isz = (20.0 * s).round();
                    if let Some(set) = &self.pins[i].2 {
                        gfx::draw_image(&mut pm, set.best_for(isz), text_x, mid - isz / 2.0, isz, 1.0);
                    }
                    draw_label(&mut pm, text_x + isz + 12.0 * s, cw - 220.0 * s);
                    // ↑ ↓ ✕ buttons
                    let bs = 32.0 * s;
                    let glyphs = [('\u{E70E}', Act::PinMove(i, -1)), ('\u{E70D}', Act::PinMove(i, 1)), ('\u{E711}', Act::PinRemove(i))];
                    for (k, (g, act)) in glyphs.into_iter().enumerate() {
                        let bx = right - bs * (3 - k) as f32 - 6.0 * s * (2 - k) as f32;
                        let by = mid - bs / 2.0;
                        let disabled = matches!(act, Act::PinMove(_, -1)) && i == 0
                            || matches!(act, Act::PinMove(_, 1)) && i + 1 == self.pins.len();
                        gfx::fill_rrect(&mut pm, bx, by, bs, bs, 4.0 * s, CONTROL);
                        let col = if disabled { [255, 255, 255, 60] } else { TEXT };
                        if let Some(icons) = &fonts.icons {
                            gfx::draw_glyph_centered(&mut pm, icons, (12.0 * s).round(), g, bx + bs / 2.0, mid, col);
                        }
                        if !disabled {
                            hots.push(Hot { rect: (bx, by - off, bs, bs), act });
                        }
                    }
                }
                Kind::Footer => {
                    let mut bx = margin;
                    for (txt, act) in [("Mở file cấu hình", Act::OpenConfig), ("Khởi động lại WinDock", Act::Restart)] {
                        let bw = gfx::text_width(&fonts.regular, fs, txt) + 28.0 * s;
                        let (by, bh) = (y + 20.0 * s, 34.0 * s);
                        gfx::fill_rrect(&mut pm, bx, by, bw, bh, 4.0 * s, CONTROL);
                        gfx::draw_text(&mut pm, &fonts.regular, fs, bx + 14.0 * s, by + bh / 2.0 + fs * 0.36, txt, TEXT);
                        hots.push(Hot { rect: (bx, by - off, bw, bh), act });
                        bx += bw + 10.0 * s;
                    }
                }
            }
        }
        // scrollbar
        if self.content_h > h as f32 {
            let frac = h as f32 / self.content_h;
            let bar_h = (h as f32 * frac).max(30.0 * s);
            let bar_y = (self.scroll / (self.content_h - h as f32)) * (h as f32 - bar_h);
            gfx::fill_rrect(&mut pm, w as f32 - 6.0 * s, bar_y, 3.0 * s, bar_h, 1.5 * s, [255, 255, 255, 70]);
        }
        self.hots = hots;
        self.pm = Some(pm);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let cy = y + self.scroll;
        self.hots.iter().position(|h| x >= h.rect.0 && x < h.rect.0 + h.rect.2 && cy >= h.rect.1 && cy < h.rect.1 + h.rect.3)
    }

    // ------------------------------------------------------------ applying

    /// Save config.toml and let the dock / menu bar pick it up.
    fn apply(&mut self) {
        // keep changes the dock made meanwhile (pins moved by drag & drop…)
        let disk = config::load();
        let mut cfg = self.cfg.clone();
        cfg.pinned = disk.pinned.clone();
        let old = disk;
        config::save(&cfg);
        self.cfg = cfg;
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
            if self.cfg.hide_taskbar {
                crate::taskbar::hide();
            } else {
                crate::taskbar::restore();
            }
        }
        util::post(&DOCK_HWND, WM_APP_RELOAD);
        util::post(&MENUBAR_HWND, WM_APP_RELOAD);
    }

    fn slider_to(&mut self, f: Field, x: f32) {
        let Some(h) = self.hots.iter().find(|h| matches!(h.act, Act::Slider(g) if g == f)) else { return };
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

/// Run an action that may show menus or dialogs (outside the state borrow).
fn run(act: Act, hwnd: HWND, x: f32) {
    match act {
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
                    s.build(); // rows appear / disappear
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
                    util::post(&DOCK_HWND, WM_APP_RELOAD);
                }
                s.load_lists();
                s.build();
                s.render();
            });
        }
        Act::PinRemove(i) => {
            with(|s| {
                s.cfg = config::load();
                if i < s.cfg.pinned.len() {
                    let p = s.cfg.pinned.remove(i);
                    crate::browsers::delete_own_shortcut(&p);
                    config::save(&s.cfg);
                    util::post(&DOCK_HWND, WM_APP_RELOAD);
                }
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
    }
}

fn choice_menu(f: Field, hwnd: HWND) {
    let Some(cfg) = with(|s| s.cfg.clone()) else { return };
    let autostart = with(|s| s.autostart).unwrap_or(Autostart::Off);
    let items: Vec<(String, bool)> = match f {
        Field::DateFormat => date_options().iter().map(|(v, l)| (option_label(v, l, false), *v == cfg.date_format)).collect(),
        Field::TimeFormat => time_options().iter().map(|(v, l)| (option_label(v, l, true), *v == cfg.time_format)).collect(),
        Field::Autostart => [Autostart::Off, Autostart::Normal, Autostart::Admin]
            .iter()
            .map(|a| (autostart_label(*a).to_string(), *a == autostart))
            .collect(),
        _ => return,
    };
    let cmd = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, (text, checked)) in items.iter().enumerate() {
            let flags = if *checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, i + 1, &HSTRING::from(text.as_str()));
        }
        let p = util::cursor_pos();
        let c = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTBUTTON, p.x, p.y, None, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        c
    };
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
        Field::Autostart => {
            let want = [Autostart::Off, Autostart::Normal, Autostart::Admin][i];
            let ok = elevation::set_autostart(want);
            let now = elevation::autostart();
            with(|s| {
                s.autostart = now;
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
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_xy(lp);
            with(|s| {
                if let Some(f) = s.slider {
                    s.slider_to(f, x as f32);
                    return;
                }
                let h = s.hit(x as f32, y as f32);
                if h != s.hover {
                    s.hover = h;
                    let cursor = if h.is_some() { IDC_HAND } else { IDC_ARROW };
                    SetCursor(LoadCursorW(None, cursor).ok());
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
            let act = with(|s| s.hit(x as f32, y as f32).map(|i| s.hots[i].act.clone())).flatten();
            if let Some(a) = act {
                run(a, hwnd, x as f32);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let done = with(|s| s.slider.take()).flatten();
            if done.is_some() {
                let _ = ReleaseCapture();
                let _ = KillTimer(Some(hwnd), T_APPLY);
                with(|s| {
                    s.pending_apply = false;
                    s.apply();
                });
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
        WM_ACTIVATE => {
            // refresh lists (tray icons come and go, pins change from the dock)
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
            S.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    *g = None;
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn is_open() -> bool {
    with(|s| s.hwnd).is_some()
}
