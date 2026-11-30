//! The macOS-style menu bar at the top: active app, tray icons, status icons and clock.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use tiny_skia::{PathBuilder, Pixmap};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ABE_TOP;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps;
use crate::config::Config;
use crate::gfx::{self, Canvas};
use crate::sysinfo::{self, Net, Status};
use crate::tooltip;
use crate::tray::{self, Click, TrayKey};
use crate::util::{self, *};

const T_CLOCK: usize = 1;
const T_TIP: usize = 2;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Start,
    App,
    Tray(usize),
    Volume,
    Network,
    Battery,
    Clock,
}

struct MenuBar {
    hwnd: HWND,
    hmon: windows::Win32::Graphics::Gdi::HMONITOR,
    canvas: Canvas,
    cfg: Config,
    mon: RECT,
    scale: f32,
    w: i32,
    h: i32,
    hits: Vec<(Hit, f32, f32)>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    tray: Vec<(TrayKey, Option<Rc<Pixmap>>, String)>,
    app_name: String,
    title: String,
    sys: Status,
    clock: String,
    tracking: bool,
    hidden: bool,
    clock_ticks: u32,
}

static FG_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Coalesced notification that the foreground window or its title changed.
pub fn request_foreground() {
    if !FG_PENDING.swap(true, Ordering::AcqRel) {
        util::post(&MENUBAR_HWND, WM_APP_FOREGROUND);
    }
}

thread_local! {
    /// One menu bar per monitor; the first (primary) is the hub for app-wide messages.
    static BARS: RefCell<Vec<MenuBar>> = const { RefCell::new(Vec::new()) };
    static CURRENT: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// Run `f` on the current menu bar (the one handling a message, else the primary one).
fn with<R>(f: impl FnOnce(&mut MenuBar) -> R) -> Option<R> {
    let cur = CURRENT.with(|c| c.get());
    BARS.with(|b| {
        let mut g = b.try_borrow_mut().ok()?;
        let i = g.iter().position(|x| x.hwnd.0 as isize == cur).unwrap_or(0);
        g.get_mut(i).map(f)
    })
}

fn with_all(mut f: impl FnMut(&mut MenuBar)) {
    BARS.with(|b| {
        if let Ok(mut g) = b.try_borrow_mut() {
            for x in g.iter_mut() {
                f(x);
            }
        }
    });
}

struct CurrentGuard(isize);
impl CurrentGuard {
    fn enter(hwnd: HWND) -> Self {
        CurrentGuard(CURRENT.with(|c| c.replace(hwnd.0 as isize)))
    }
}
impl Drop for CurrentGuard {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.0));
    }
}

fn sync_appbar_of(hwnd: HWND) {
    let _g = CurrentGuard::enter(hwnd);
    sync_appbar();
}

fn clock_text(cfg: &Config) -> String {
    unsafe {
        let mut d = [0u16; 80];
        let mut t = [0u16; 80];
        let df = util::wide(&cfg.date_format);
        let tf = util::wide(&cfg.time_format);
        let dfp = if cfg.date_format.is_empty() { PCWSTR::null() } else { PCWSTR(df.as_ptr()) };
        let tfp = if cfg.time_format.is_empty() { PCWSTR::null() } else { PCWSTR(tf.as_ptr()) };
        let dflags = if cfg.date_format.is_empty() { DATE_SHORTDATE } else { ENUM_DATE_FORMATS_FLAGS(0) };
        GetDateFormatEx(PCWSTR::null(), dflags, None, dfp, Some(&mut d), PCWSTR::null());
        GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, tfp, Some(&mut t));
        let (d, t) = (util::from_wide(&d), util::from_wide(&t));
        if d.is_empty() {
            t
        } else {
            format!("{d}   {t}")
        }
    }
}

impl MenuBar {
    fn update_metrics(&mut self) {
        let (mon, scale) = util::monitor_rect(self.hmon);
        self.mon = mon;
        self.scale = scale;
        self.w = mon.right - mon.left;
        self.h = (self.cfg.menubar_height * scale).round() as i32;
    }

    fn update_foreground(&mut self) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_invalid() || util::is_own_window(fg) {
                return false;
            }
            let cls = util::class_name(fg);
            if matches!(cls.as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "WinDock.Tooltip") {
                return false;
            }
            let exe = apps::window_meta(fg).exe.to_lowercase();
            if ["lockapp.exe", "startmenuexperiencehost.exe", "searchhost.exe", "shellexperiencehost.exe", "shellhost.exe"]
                .iter()
                .any(|e| exe.ends_with(e))
            {
                return false;
            }
            let (name, title) = if matches!(cls.as_str(), "Progman" | "WorkerW") {
                ("Desktop".to_string(), String::new())
            } else {
                let root = GetAncestor(fg, GA_ROOTOWNER);
                let root = if root.is_invalid() { fg } else { root };
                let meta = apps::window_meta(root);
                (apps::app_name(&meta), util::window_text(fg))
            };
            let changed = name != self.app_name || title != self.title;
            self.app_name = name;
            self.title = title;
            changed
        }
    }

    fn poll(&mut self) -> bool {
        let sys = sysinfo::poll();
        let clock = clock_text(&self.cfg);
        let changed = sys != self.sys || clock != self.clock;
        self.sys = sys;
        self.clock = clock;
        changed
    }

    fn hit_at(&self, x: f32) -> Option<Hit> {
        self.hits.iter().find(|(_, a, b)| x >= *a && x < *b).map(|(h, _, _)| *h)
    }

    fn hit_range(&self, hit: Hit) -> Option<(f32, f32)> {
        self.hits.iter().find(|(h, _, _)| *h == hit).map(|(_, a, b)| (*a, *b))
    }

    fn render(&mut self) {
        if self.hidden {
            return;
        }
        let s = self.scale;
        let (w, h) = (self.w, self.h);
        let hf = h as f32;
        let fonts = gfx::fonts();
        let fs = (15.0 * s).round();
        let base = (hf / 2.0 + fs * 0.35).round();
        let white = [255, 255, 255, 255];
        let dim = [255, 255, 255, 165];
        let hover = self.hover;
        let pm = self.canvas.begin(w, h);
        gfx::fill_rect(pm, 0.0, 0.0, w as f32, hf, [20, 20, 24, self.cfg.menubar_opacity]);
        gfx::fill_rect(pm, 0.0, hf - 1.0, w as f32, 1.0, [255, 255, 255, 16]);
        let mut hits: Vec<(Hit, f32, f32)> = vec![];
        let mut region = |pm: &mut Pixmap, hit: Hit, a: f32, b: f32| {
            if hover == Some(hit) {
                gfx::fill_rrect(pm, a, 3.0 * s, b - a, hf - 6.0 * s, 5.0 * s, [255, 255, 255, 42]);
            }
            hits.push((hit, a, b));
        };

        // ---- left: Windows logo + active app
        let mut x = 14.0 * s;
        let logo = (13.0 * s).round();
        region(pm, Hit::Start, x - 8.0 * s, x + logo + 8.0 * s);
        let q = ((logo - 1.5 * s) / 2.0).floor();
        let ly = ((hf - logo) / 2.0).round();
        for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            gfx::fill_rect(pm, x + dx * (logo - q), ly + dy * (logo - q), q, q, white);
        }
        x += logo + 20.0 * s;
        let name = gfx::fit_text(&fonts.bold, fs, &self.app_name, 260.0 * s);
        let tw = gfx::text_width(&fonts.bold, fs, &name);
        region(pm, Hit::App, x - 9.0 * s, x + tw + 9.0 * s);
        gfx::draw_text(pm, &fonts.bold, fs, x, base, &name, white);
        x += tw + 22.0 * s;
        let left_end = x;

        // ---- right: clock, battery, network, volume, tray
        let mut rx = w as f32 - 14.0 * s;
        let tw = gfx::text_width(&fonts.regular, fs, &self.clock);
        region(pm, Hit::Clock, rx - tw - 9.0 * s, rx + 9.0 * s);
        gfx::draw_text(pm, &fonts.regular, fs, rx - tw, base, &self.clock, white);
        rx -= tw + 24.0 * s;

        if let Some((pct, ac)) = self.sys.battery {
            let txt = format!("{pct}%");
            let pfs = (14.0 * s).round();
            let pbase = (hf / 2.0 + pfs * 0.35).round();
            let ptw = gfx::text_width(&fonts.regular, pfs, &txt);
            let bw = 25.0 * s;
            let total = ptw + 6.0 * s + bw + 2.5 * s;
            region(pm, Hit::Battery, rx - total - 8.0 * s, rx + 8.0 * s);
            gfx::draw_text(pm, &fonts.regular, pfs, rx - total, pbase, &txt, white);
            draw_battery(pm, rx - bw - 2.5 * s, hf / 2.0, s, pct, ac);
            rx -= total + 20.0 * s;
        }

        if let Some(icons) = &fonts.icons {
            let slot = 24.0 * s;
            let gs = (15.0 * s).round();
            let (glyph, col) = match self.sys.net {
                Net::Wifi => ('\u{E701}', white),
                Net::Ethernet => ('\u{E839}', white),
                Net::None => ('\u{E701}', [255, 255, 255, 90]),
            };
            region(pm, Hit::Network, rx - slot, rx);
            gfx::draw_glyph_centered(pm, icons, gs, glyph, rx - slot / 2.0, hf / 2.0, col);
            rx -= slot + 6.0 * s;

            let glyph = match self.sys.volume {
                Some((_, true)) | Some((0.0, _)) => '\u{E74F}',
                Some((v, _)) if v < 0.34 => '\u{E993}',
                Some((v, _)) if v < 0.67 => '\u{E994}',
                Some(_) => '\u{E995}',
                None => '\u{E74F}',
            };
            region(pm, Hit::Volume, rx - slot, rx);
            gfx::draw_glyph_centered(pm, icons, gs, glyph, rx - slot / 2.0, hf / 2.0, white);
            rx -= slot + 14.0 * s;
        }

        // tray icons, newest on the left
        let slot = (24.0 * s).round();
        let isz = (16.0 * s).min(hf - 6.0 * s).round();
        for (i, (_, icon, _)) in self.tray.iter().enumerate().rev() {
            if rx - slot < left_end + 120.0 * s {
                break;
            }
            let x0 = rx - slot;
            region(pm, Hit::Tray(i), x0, rx);
            if let Some(img) = icon {
                gfx::draw_image(pm, img, (x0 + (slot - isz) / 2.0).round(), ((hf - isz) / 2.0).round(), isz, 1.0);
            }
            rx = x0;
        }

        // ---- window title in the remaining space
        let avail = rx - 24.0 * s - left_end;
        if avail > 40.0 * s && self.title != self.app_name {
            let t = gfx::fit_text(&fonts.regular, fs, &self.title, avail);
            gfx::draw_text(pm, &fonts.regular, fs, left_end, base, &t, dim);
        }

        self.hits = hits;
        self.canvas.present(self.hwnd, self.mon.left, self.mon.top);
    }

    fn check_fullscreen(&mut self) {
        let fs = util::foreground_is_fullscreen(&self.mon);
        if fs != self.hidden {
            self.hidden = fs;
            unsafe {
                let _ = ShowWindow(self.hwnd, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
            if !fs {
                self.render();
            }
        }
    }
}

fn draw_battery(pm: &mut Pixmap, x: f32, cy: f32, s: f32, pct: u8, ac: bool) {
    let bw = 22.0 * s;
    let bh = 11.0 * s;
    let y = cy - bh / 2.0;
    if let Some(p) = gfx::rounded_rect(x, y, bw, bh, 3.0 * s) {
        gfx::stroke_path(pm, &p, [255, 255, 255, 190], 1.1 * s);
    }
    gfx::fill_rrect(pm, x + bw + 1.0 * s, cy - 2.2 * s, 1.8 * s, 4.4 * s, 0.9 * s, [255, 255, 255, 190]);
    let inner = (bw - 4.0 * s) * pct as f32 / 100.0;
    let color = if pct <= 20 && !ac { [255, 69, 58, 255] } else { [255, 255, 255, 235] };
    gfx::fill_rrect(pm, x + 2.0 * s, y + 2.0 * s, inner.max(1.5 * s), bh - 4.0 * s, 1.5 * s, color);
    if ac {
        let (cx, k) = (x + bw / 2.0, 0.95 * s);
        let pts = [(1.2, -5.5), (-3.2, 0.8), (-0.2, 0.8), (-1.2, 5.5), (3.2, -0.8), (0.2, -0.8)];
        let mut pb = PathBuilder::new();
        for (i, (px, py)) in pts.iter().enumerate() {
            let (px, py) = (cx + px * k, cy + py * k);
            if i == 0 {
                pb.move_to(px, py);
            } else {
                pb.line_to(px, py);
            }
        }
        pb.close();
        if let Some(path) = pb.finish() {
            gfx::stroke_path(pm, &path, [20, 20, 24, 220], 1.6 * s);
            gfx::fill_path(pm, &path, [255, 255, 255, 255]);
        }
    }
}

// ---------------------------------------------------------------- actions

fn tray_anchor(range: (f32, f32), bar: &MenuBar) -> POINT {
    POINT { x: bar.mon.left + ((range.0 + range.1) / 2.0) as i32, y: bar.mon.top + bar.h }
}

fn do_click(hit: Hit, kind: Click) {
    match hit {
        Hit::Tray(i) => {
            let Some((key, anchor)) = with(|b| {
                let key = b.tray.get(i)?.0;
                let r = b.hit_range(hit)?;
                Some((key, tray_anchor(r, b)))
            })
            .flatten() else {
                return;
            };
            tooltip::hide();
            // Explorer passes the cursor position; most apps open their menu there.
            let p = util::cursor_pos();
            let anchor = POINT { x: p.x, y: anchor.y.max(p.y) };
            tray::click(key, kind, anchor);
        }
        _ if matches!(kind, Click::Right) => bar_menu(),
        Hit::Start => util::send_keys(&[VK_LWIN]),
        Hit::App => util::send_keys(&[VK_MENU, VK_SPACE]),
        Hit::Volume | Hit::Network | Hit::Battery => util::send_keys(&[VK_LWIN, VIRTUAL_KEY(0x41)]), // Win+A
        Hit::Clock => util::send_keys(&[VK_LWIN, VIRTUAL_KEY(0x4E)]),                              // Win+N
    }
}

fn handle_lbutton_dblclk(pressed: &mut Option<Hit>, hit: Option<Hit>) -> Option<Hit> {
    if matches!(hit, Some(Hit::Tray(_))) {
        // Absorb the trailing WM_LBUTTONUP so a double-click does not also fire a second single-click.
        *pressed = None;
        hit
    } else {
        *pressed = hit;
        None
    }
}

fn bar_menu() {
    let p = util::cursor_pos();
    let (hwnd, anchor) = with(|b| {
        let top = b.mon.top + b.h + (6.0 * b.scale).round() as i32;
        (b.hwnd, crate::menu::Anchor::BelowLeft { x: p.x, top })
    })
    .unwrap_or_else(|| (hwnd_of(&MENUBAR_HWND), crate::menu::Anchor::BelowLeft { x: p.x, top: p.y }));
    let items = crate::app_menu_items();
    let cmd = crate::menu::show(hwnd, anchor, &items);
    crate::run_app_menu(cmd);
}

// ---------------------------------------------------------------- window procedure

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _g = CurrentGuard::enter(hwnd);
    match msg {
        WM_MOUSEMOVE => {
            let (x, _) = lparam_xy(lp);
            with(|b| {
                if !b.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    b.tracking = true;
                }
                let hit = b.hit_at(x as f32);
                if hit != b.hover {
                    b.hover = hit;
                    b.render();
                    tooltip::hide();
                    if matches!(hit, Some(Hit::Tray(_))) {
                        SetTimer(Some(hwnd), T_TIP, 450, None);
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|b| {
                b.tracking = false;
                b.hover = None;
                b.pressed = None;
                b.render();
            });
            tooltip::hide();
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            let (x, _) = lparam_xy(lp);
            with(|b| b.pressed = b.hit_at(x as f32));
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, _) = lparam_xy(lp);
            let dbl = with(|b| {
                let hit = b.hit_at(x as f32);
                handle_lbutton_dblclk(&mut b.pressed, hit)
            })
            .flatten();
            if let Some(h) = dbl {
                do_click(h, Click::Double);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, _) = lparam_xy(lp);
            let right = msg == WM_RBUTTONUP;
            let hit = with(|b| {
                let h = b.hit_at(x as f32);
                let p = b.pressed.take();
                if h == p {
                    h
                } else {
                    None
                }
            })
            .flatten();
            match hit {
                Some(h) => do_click(h, if right { Click::Right } else { Click::Left }),
                None if right => bar_menu(),
                None => {}
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16;
            let p = util::cursor_pos();
            let over_volume = with(|b| b.hit_at((p.x - b.mon.left) as f32) == Some(Hit::Volume)).unwrap_or(false);
            if over_volume {
                sysinfo::change_volume(if delta > 0 { 0.04 } else { -0.04 });
                with(|b| {
                    b.poll();
                    b.render();
                });
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wp.0 {
                T_CLOCK => {
                    with(|b| {
                        b.clock_ticks = b.clock_ticks.wrapping_add(1);
                        let a = b.poll();
                        let c = b.clock_ticks % 3 == 0 && b.update_foreground();
                        if a || c {
                            b.render();
                        }
                        if b.clock_ticks % 3 == 0 {
                            b.check_fullscreen();
                        }
                    });
                }
                T_TIP => {
                    let _ = KillTimer(Some(hwnd), T_TIP);
                    let tip = with(|b| match b.hover {
                        Some(Hit::Tray(i)) => {
                            let r = b.hit_range(Hit::Tray(i))?;
                            let text = b.tray.get(i)?.2.clone();
                            (!text.is_empty()).then(|| (text, tray_anchor(r, b), b.scale))
                        }
                        _ => None,
                    })
                    .flatten();
                    if let Some((text, anchor, s)) = tip {
                        tooltip::show(&text, anchor.x, anchor.y + (4.0 * s) as i32, s);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let new = tray::visible();
            let mut changed = false;
            with_all(|b| {
                changed |= new.len() != b.tray.len() || new.iter().zip(&b.tray).any(|(a, c)| a.0 != c.0);
                b.tray = new.clone();
                b.render();
            });
            if changed {
                crate::settings::refresh_lists();
            }
            LRESULT(0)
        }
        WM_APP_RELOAD => {
            let cfg = crate::config::load();
            let tray_now = tray::visible();
            let mut changes: Vec<(HWND, bool, bool)> = vec![];
            with_all(|b| {
                let old = b.cfg.reserve_space;
                b.cfg = cfg.clone();
                b.update_metrics();
                b.clock = clock_text(&b.cfg);
                b.tray = tray_now.clone();
                b.render();
                changes.push((b.hwnd, old, b.cfg.reserve_space));
            });
            for (h, old, new) in changes {
                match (old, new) {
                    (false, true) => {
                        util::appbar_register(h);
                        sync_appbar_of(h);
                    }
                    (true, false) => util::appbar_remove(h),
                    _ => sync_appbar_of(h),
                }
            }
            LRESULT(0)
        }
        WM_APP_FOREGROUND => {
            FG_PENDING.store(false, Ordering::Release);
            with_all(|b| {
                b.check_fullscreen();
                if b.update_foreground() {
                    b.render();
                }
            });
            LRESULT(0)
        }
        WM_APP_APPBAR => {
            if wp.0 as u32 == windows::Win32::UI::Shell::ABN_POSCHANGED {
                sync_appbar();
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            with(|b| {
                b.update_metrics();
                b.clock = clock_text(&b.cfg);
                b.render();
            });
            if msg != WM_SETTINGCHANGE {
                sync_appbar();
            }
            LRESULT(0)
        }
        _ => {
            if msg == crate::taskbar_created_msg() && msg != 0 {
                if util::SELF_BROADCAST.load(Ordering::SeqCst) {
                    return LRESULT(0); // our own broadcast (tray start), not an Explorer restart
                }
                let reserve = with(|b| b.cfg.reserve_space).unwrap_or(false);
                if reserve {
                    util::appbar_register(hwnd);
                    sync_appbar();
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

pub fn sync_appbar() {
    if let Some((hwnd, mon, h, reserve)) = with(|b| (b.hwnd, b.mon, b.h, b.cfg.reserve_space)) {
        if reserve {
            util::appbar_set_pos(hwnd, ABE_TOP, mon, h);
        }
    }
}

pub fn create(cfg: &Config) {
    util::register_class_styled(w!("WinDock.MenuBar"), Some(wndproc), CS_DBLCLKS);
    for (i, m) in crate::dock::bar_monitors(cfg).iter().enumerate() {
        create_one(cfg, m, i == 0);
    }
}

fn create_one(cfg: &Config, m: &util::Monitor, primary: bool) {
    unsafe {
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("WinDock.MenuBar"),
            w!("WinDock Menu Bar"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(util::hinstance()),
            None,
        ) else {
            return;
        };
        if primary {
            MENUBAR_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        }
        crate::elevation::allow_messages(hwnd, &[crate::taskbar_created_msg(), WM_APP_APPBAR]);
        let bar = MenuBar {
            hwnd,
            hmon: m.handle,
            canvas: Canvas::default(),
            cfg: cfg.clone(),
            mon: m.rect,
            scale: m.scale,
            w: 10,
            h: 10,
            hits: vec![],
            hover: None,
            pressed: None,
            tray: tray::visible(),
            app_name: "Desktop".into(),
            title: String::new(),
            sys: Status::default(),
            clock: String::new(),
            tracking: false,
            hidden: false,
            clock_ticks: 0,
        };
        BARS.with(|b| b.borrow_mut().push(bar));
        let _g = CurrentGuard::enter(hwnd);
        with(|b| {
            b.update_metrics();
            b.poll();
            b.update_foreground();
            b.render();
        });
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if cfg.reserve_space {
            util::appbar_register(hwnd);
            sync_appbar();
        }
        SetTimer(Some(hwnd), T_CLOCK, 2000, None);
    }
}

pub fn destroy() {
    let bars: Vec<(HWND, bool)> = BARS.with(|b| b.borrow().iter().map(|x| (x.hwnd, x.cfg.reserve_space)).collect());
    tooltip::hide();
    for (hwnd, reserve) in bars {
        if reserve {
            util::appbar_remove(hwnd);
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    BARS.with(|b| b.borrow_mut().clear());
    MENUBAR_HWND.store(0, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dblclk_on_tray_dispatches_and_clears_pressed() {
        let mut pressed = Some(Hit::Tray(2));
        let dbl = handle_lbutton_dblclk(&mut pressed, Some(Hit::Tray(2)));
        assert_eq!(dbl, Some(Hit::Tray(2)));
        assert_eq!(pressed, None);
    }

    #[test]
    fn dblclk_on_non_tray_preserves_pressed_for_up() {
        let mut pressed = None;
        let dbl = handle_lbutton_dblclk(&mut pressed, Some(Hit::Volume));
        assert_eq!(dbl, None);
        assert_eq!(pressed, Some(Hit::Volume));
    }
}
