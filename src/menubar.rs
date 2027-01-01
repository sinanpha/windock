//! The macOS-style menu bar at the top: active app, tray icons, status icons and clock.

use crate::i18n::{tr, trf};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use tiny_skia::{Pixmap, PixmapMut};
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
use crate::status_icons::{self, BATTERY_W};
use crate::sysinfo::{self, Net, Status};
use crate::tooltip;
use crate::tray::{self, Click, TrayKey};
use crate::util::{self, *};

const T_CLOCK: usize = 1;
/// In the bar's menu, next to the ids of `run_app_menu`.
const MENU_MAC_PANELS: usize = 40;
const T_TIP: usize = 2;
const T_VOL_TIP: usize = 3;
const T_TITLE_DEBOUNCE: usize = 4;
const T_APPBAR: usize = 5;
/// Some time after Explorer restarted: reserve the bar's screen space again (see `TaskbarCreated`).
const T_APPBAR_RENEW: usize = 6;
const TITLE_DEBOUNCE_MS: u32 = 80;

const BAR_EDGE_PAD: f32 = 6.0;
const PILL_GAP: f32 = 1.0;
const TEXT_PILL_PAD: f32 = 6.0;
const LEFT_PILL_PAD: f32 = 7.0;
/// Wi-Fi and the controls: as roomy as on macOS (the tray icons stay closer together).
const STATUS_SLOT: f32 = 28.0;
const BATTERY_PAD: f32 = 7.0;
const TRAY_SLOT: f32 = 24.0;
const OVERFLOW_SLOT: f32 = 22.0;

#[derive(Debug, PartialEq)]
struct RightLayout {
    clock: (f32, f32),
    controls: (f32, f32),
    network: (f32, f32),
    battery: Option<(f32, f32)>,
    trays: Vec<(usize, f32, f32)>,
    overflow: Option<(f32, f32)>,
    right_start: f32,
}

fn layout_right_items(
    w: f32,
    s: f32,
    left_end: f32,
    clock_tw: f32,
    has_battery: bool,
    tray_slot: f32,
    tray_count: usize,
    overflow_count: usize,
) -> RightLayout {
    let pill_gap = (PILL_GAP * s).round().max(1.0);
    let text_pad = TEXT_PILL_PAD * s;
    let mut rx = w - BAR_EDGE_PAD * s;

    let clock_w = clock_tw + text_pad * 2.0;
    let clock = (rx - clock_w, rx);
    rx = clock.0 - pill_gap;

    // from the right as on macOS: clock, controls, Wi-Fi, battery
    let mut take = |width: f32| {
        let range = (rx - width, rx);
        rx = range.0 - pill_gap;
        range
    };
    let slot = (STATUS_SLOT * s).round();
    let controls = take(slot);
    let network = take(slot);
    let battery = has_battery.then(|| take(((BATTERY_W + BATTERY_PAD * 2.0) * s).round()));

    let tray_slot = (tray_slot * s).round();
    let ov_w = (OVERFLOW_SLOT * s).round();
    let floor = left_end + 120.0 * s;
    let fit = |reserve: f32| {
        let mut x = rx;
        let mut n = 0;
        while n < tray_count && x - tray_slot >= floor + reserve {
            x -= tray_slot + pill_gap;
            n += 1;
        }
        n
    };
    // Icons that do not fit move into the overflow drawer, so the chevron shows for them too.
    let chevron = overflow_count > 0 || fit(0.0) < tray_count;
    let overflow_reserve = if chevron { ov_w + pill_gap } else { 0.0 };
    let mut trays = Vec::new();
    for i in (0..tray_count).rev() {
        if rx - tray_slot < floor + overflow_reserve {
            break;
        }
        let x0 = rx - tray_slot;
        trays.push((i, x0, rx));
        rx = x0 - pill_gap;
    }

    let overflow = if chevron && rx - ov_w >= left_end + 80.0 * s {
        let x0 = rx - ov_w;
        let range = (x0, rx);
        rx = x0 - pill_gap;
        Some(range)
    } else {
        None
    };

    RightLayout { clock, controls, network, battery, trays, overflow, right_start: rx + pill_gap }
}

/// Width of a tray icon's slot (logical px) for icons of `icon` px: the default slot, wider for
/// big icons.
fn tray_slot_for(icon: f32) -> f32 {
    TRAY_SLOT.max(icon + 10.0)
}

/// The gap a dragged tray icon dropped at `x` goes into: the index of the shown icon it lands
/// before, or one past the last. `slots` are the shown icons (index, left, right), left to right.
fn tray_drop_gap(slots: &[(usize, f32, f32)], x: f32) -> Option<usize> {
    let last = slots.last()?;
    Some(slots.iter().find(|(_, a, b)| x < (a + b) / 2.0).map_or(last.0 + 1, |s| s.0))
}

/// A tray icon being dragged, as drawn: x on the bar, its index in the bar's icons (if it is
/// one), its image, and whether dropping it now puts it back.
type DragView = (f32, Option<usize>, Option<Rc<Pixmap>>, bool);

/// A tray icon held down with the left button: dragging it past a few px moves it.
#[derive(Clone, Copy, Debug)]
struct TrayDrag {
    /// The dragged icon: by key, as icons coming or going while it is held shift the indexes.
    key: TrayKey,
    down_x: f32,
    x: f32,
    y: f32,
    active: bool,
}

/// Dropping a dragged tray icon this far above or below the bar puts it back.
fn tray_drag_cancels(y: f32, bar_h: f32) -> bool {
    y > bar_h * 4.0 || y < -bar_h * 3.0
}

/// How far (in slots: -1, 0 or 1) the shown tray icon at position `q` moves aside while the icon
/// at position `from` is dragged into the gap before position `gap` (positions count the shown
/// icons left to right; `gap` = their count is after the last), making room where it would land.
fn tray_make_room(q: usize, from: usize, gap: usize) -> i32 {
    if gap > from + 1 && q > from && q < gap {
        -1
    } else if gap < from && q >= gap && q < from {
        1
    } else {
        0
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Start,
    App,
    TrayOverflow,
    Tray(usize),
    Controls,
    Network,
    Battery,
    Clock,
}

struct MenuBar {
    hwnd: HWND,
    hmon: windows::Win32::Graphics::Gdi::HMONITOR,
    /// Display device name: monitor handles can change on a display change, names do not.
    device: String,
    canvas: Canvas,
    cfg: Config,
    mon: RECT,
    scale: f32,
    w: i32,
    h: i32,
    hits: Vec<(Hit, f32, f32)>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    captured: bool,
    start_down: Option<(f32, f32, StartClickIntent)>,
    /// Last reservation decision: the Menu Bar sits inside a top taskbar's strip (see `sync_appbar`).
    inside_taskbar: bool,
    tray: Vec<(TrayKey, Option<Rc<Pixmap>>, String)>,
    overflow_count: usize,
    /// Tray icons that did not fit on this bar: shown in the overflow drawer instead.
    spill: Vec<TrayKey>,
    tray_drag: Option<TrayDrag>,
    /// An icon dragged out of the overflow drawer over this bar: (key, image, x on this bar).
    drawer_drag: Option<(TrayKey, Option<Rc<Pixmap>>, f32)>,
    raw_fg_hwnd: HWND,
    fg_hwnd: HWND,
    app_name: String,
    title: String,
    sys: Status,
    clock: String,
    tracking: bool,
    hidden: bool,
    clock_ticks: u32,
}

static FG_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TITLE_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TRAY_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Coalesced notification that the foreground window changed.
pub fn request_foreground() {
    if !FG_PENDING.swap(true, Ordering::AcqRel) {
        util::post(&MENUBAR_HWND, WM_APP_FOREGROUND);
    }
}

/// A window turned out to belong to another app than first thought: the name shown may be wrong.
pub fn window_identity_changed() {
    with_all(|b| b.raw_fg_hwnd = HWND::default()); // or the same foreground window is not looked up again
    request_foreground();
}

/// Coalesced notification that only the foreground window's title changed (e.g. browser tab switch).
/// Avoids re-running fullscreen checks and window metadata lookups.
pub fn request_title_refresh() {
    if !TITLE_PENDING.swap(true, Ordering::AcqRel) {
        util::post(&MENUBAR_HWND, WM_APP_TITLE);
    }
}

/// Coalesced notification that tray icons or overflow state changed.
pub fn request_tray_refresh() {
    if !TRAY_PENDING.swap(true, Ordering::AcqRel) {
        util::post(&MENUBAR_HWND, WM_APP_TRAY);
    }
}

/// An icon is being dragged out of the overflow drawer, the cursor at `pt` (screen): the bar on
/// that monitor shows where it would land once the cursor is on the bar.
pub fn drawer_drag_move(key: TrayKey, icon: Option<Rc<Pixmap>>, pt: POINT) {
    with_all(|b| {
        let on_bar = pt.x >= b.mon.left && pt.x < b.mon.right && pt.y >= b.mon.top - b.h && pt.y < b.mon.top + drawer_drop_band(b.h);
        let new = on_bar.then(|| (key, icon.clone(), (pt.x - b.mon.left) as f32));
        if new.is_some() || b.drawer_drag.is_some() {
            b.drawer_drag = new;
            b.render();
        }
    });
}

/// The drawer drag was given up: the bars stop showing it.
pub fn drawer_drag_cancel() {
    with_all(|b| {
        if b.drawer_drag.take().is_some() {
            b.render();
        }
    });
}

/// The drawer drag ended with the button up at `pt` (screen): onto the tray of the bar it is
/// over, if any. Returns whether the icon went onto a bar.
pub fn drawer_drag_drop(key: TrayKey, pt: POINT) -> bool {
    drawer_drag_move(key, None, pt); // the bar under the release point, if any
    let mut target: Option<(Vec<TrayKey>, usize)> = None;
    with_all(|b| {
        let Some((_, _, x)) = b.drawer_drag.take() else { return };
        b.render();
        let over_chevron = b.hit_at(x) == Some(Hit::TrayOverflow);
        let slots = b.tray_slots();
        if let (false, Some(gap)) = (over_chevron, tray_drop_gap(&slots, x)) {
            target = Some((b.tray.iter().map(|t| t.0).collect(), gap));
        }
    });
    match target {
        Some((keys, gap)) => {
            tray::place_on_bar(&keys, key, gap);
            true
        }
        None => false,
    }
}

/// How far below the top of the monitor (px) a cursor dragging an icon out of the drawer counts
/// as on a bar `bar_h` tall: the bar and a little below it, short of the drawer's icons.
fn drawer_drop_band(bar_h: i32) -> i32 {
    bar_h + bar_h / 4
}

/// Leading + trailing debounce for high-frequency title updates (`EVENT_OBJECT_NAMECHANGE`).
/// Runs immediately on the first change, then coalesces rapid bursts for `TITLE_DEBOUNCE_MS`.
fn title_debounce_wait_ms(elapsed_ms: Option<u128>) -> u32 {
    match elapsed_ms {
        Some(ms) if ms < TITLE_DEBOUNCE_MS as u128 => (TITLE_DEBOUNCE_MS as u128 - ms).max(1) as u32,
        _ => 0,
    }
}

fn opt_rc_eq<T>(a: &Option<Rc<T>>, b: &Option<Rc<T>>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => Rc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}

thread_local! {
    /// One menu bar per monitor; the first (primary) is the hub for app-wide messages.
    static BARS: RefCell<Vec<MenuBar>> = const { RefCell::new(Vec::new()) };
    static CURRENT: Cell<isize> = const { Cell::new(0) };
    static LAST_TITLE_UPDATE: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn perform_title_refresh_all() {
    LAST_TITLE_UPDATE.with(|c| c.set(Some(Instant::now())));
    with_all(|b| {
        if b.update_title_only() {
            b.render();
        }
    });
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

/// Every few seconds (from the Dock's timer): reserve each menu bar's space again if Explorer
/// dropped it.
pub fn reclaim_lost_space() {
    let bars: Vec<(HWND, RECT, i32)> = BARS.with(|b| {
        b.borrow()
            .iter()
            .filter(|x| x.cfg.reserve_space)
            .map(|x| (x.hwnd, x.mon, if x.inside_taskbar { 0 } else { x.h }))
            .collect()
    });
    for (h, mon, thickness) in bars {
        crate::shellq::reclaim_if_lost(h, ABE_TOP, mon, thickness);
    }
}

fn sync_appbar_of(hwnd: HWND) {
    let _g = CurrentGuard::enter(hwnd);
    sync_appbar();
}

fn clock_timer_ms(time_format: &str) -> u32 {
    if time_format.contains('s') {
        1000
    } else {
        2000
    }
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
        let tflags = if cfg.time_format.is_empty() { TIME_NOSECONDS } else { TIME_FORMAT_FLAGS(0) };
        GetDateFormatEx(PCWSTR::null(), dflags, None, dfp, Some(&mut d), PCWSTR::null());
        GetTimeFormatEx(PCWSTR::null(), tflags, None, tfp, Some(&mut t));
        let (d, t) = (util::from_wide(&d), util::from_wide(&t));
        if d.is_empty() {
            t
        } else {
            format!("{d}  {t}")
        }
    }
}

/// The bar with this app in front and these tray icons, `open` as if a panel hung from that button.
/// Also where the middle of the drawer's arrow is.
#[cfg(test)]
pub(crate) fn picture(cfg: &Config, m: &util::Monitor, width: i32, app: (&str, &str), tray: &[Rc<Pixmap>], clock: &str, open: Option<crate::panel_ui::Page>) -> (Pixmap, f32) {
    let mut b = MenuBar::new(HWND::default(), m, cfg);
    b.update_metrics();
    b.scale = m.scale;
    b.h = (cfg.menubar_height * b.scale).round() as i32;
    b.w = (width as f32 * b.scale) as i32;
    (b.app_name, b.title, b.clock) = (app.0.into(), app.1.into(), clock.into());
    b.tray = tray.iter().enumerate().map(|(i, p)| (TrayKey { hwnd: i as u32 + 1, uid: 0, guid: None }, Some(p.clone()), String::new())).collect();
    b.overflow_count = 3;
    b.sys = Status { battery: Some((82, false)), battery_secs: None, volume: Some((0.5, false)), net: Net::Wifi };
    b.hover = [Hit::Clock, Hit::Controls, Hit::Network, Hit::Battery].into_iter().find(|h| open.is_some() && panel_page(*h) == open);
    b.render();
    let (x0, x1) = b.hit_range(Hit::TrayOverflow).unwrap_or_default();
    (b.canvas.picture(), (x0 + x1) / 2.0)
}

impl MenuBar {
    fn new(hwnd: HWND, m: &util::Monitor, cfg: &Config) -> Self {
        Self {
            hwnd,
            hmon: m.handle,
            device: m.device.clone(),
            canvas: Canvas::default(),
            cfg: cfg.clone(),
            mon: m.rect,
            scale: m.scale,
            w: 10,
            h: 10,
            hits: vec![],
            hover: None,
            pressed: None,
            captured: false,
            inside_taskbar: false,
            start_down: None,
            tray: tray::visible(),
            overflow_count: tray::overflow().len(),
            spill: vec![],
            tray_drag: None,
            drawer_drag: None,
            raw_fg_hwnd: HWND::default(),
            fg_hwnd: HWND::default(),
            app_name: "Desktop".into(),
            title: String::new(),
            sys: Status::default(),
            clock: String::new(),
            tracking: false,
            hidden: false,
            clock_ticks: 0,
        }
    }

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
            // Fast path when foreground HWND has not changed: skip class/exe/root lookups
            // (still fall through for late-resolving UWP ApplicationFrameHost).
            if fg == self.raw_fg_hwnd
                && !self.app_name.is_empty()
                && !self.app_name.eq_ignore_ascii_case("ApplicationFrameHost")
            {
                let title = if self.fg_hwnd.is_invalid() { String::new() } else { util::window_text(fg) };
                if title != self.title {
                    self.title = title;
                    return true;
                }
                return false;
            }
            let cls = util::class_name(fg);
            if matches!(
                cls.as_str(),
                "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "WinDock.Tooltip" | "WinDock.Menu" | "WinDock.TrayOverflow"
            ) {
                return false;
            }
            let exe = apps::window_meta(fg).exe.to_lowercase();
            if ["lockapp.exe", "startmenuexperiencehost.exe", "searchhost.exe", "shellexperiencehost.exe", "shellhost.exe"]
                .iter()
                .any(|e| exe.ends_with(e))
            {
                return false;
            }
            let (fg_hwnd, name, title) = if matches!(cls.as_str(), "Progman" | "WorkerW") {
                (HWND::default(), "Desktop".to_string(), String::new())
            } else {
                let root = GetAncestor(fg, GA_ROOTOWNER);
                let root = if root.is_invalid() { fg } else { root };
                let meta = apps::window_meta(root);
                (root, apps::app_name(&meta), util::window_text(fg))
            };
            let changed = name != self.app_name || title != self.title;
            self.raw_fg_hwnd = fg;
            self.fg_hwnd = fg_hwnd;
            self.app_name = name;
            self.title = title;
            changed
        }
    }

    /// Lightweight title-only update for `EVENT_OBJECT_NAMECHANGE` (never triggers fullscreen checks).
    fn update_title_only(&mut self) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_invalid() || util::is_own_window(fg) {
                return false;
            }
            if fg == self.raw_fg_hwnd
                && !self.app_name.is_empty()
                && !self.app_name.eq_ignore_ascii_case("ApplicationFrameHost")
            {
                let title = if self.fg_hwnd.is_invalid() { String::new() } else { util::window_text(fg) };
                if title != self.title {
                    self.title = title;
                    return true;
                }
                return false;
            }
        }
        self.update_foreground()
    }

    fn poll(&mut self) -> bool {
        let sys = sysinfo::poll();
        let clock = clock_text(&self.cfg);
        let changed = !sys.looks_like(&self.sys) || clock != self.clock;
        self.sys = sys;
        self.clock = clock;
        changed
    }

    fn hit_at(&self, x: f32) -> Option<Hit> {
        self.hits.iter().find(|(_, a, b)| x >= *a && x < *b).map(|(h, _, _)| *h)
    }

    /// The macOS-style panel this opens and where, if those are switched on.
    fn panel_of(&self, hit: Hit) -> Option<(crate::panel_ui::Page, crate::panel::Place)> {
        let page = panel_page(hit).filter(|_| self.cfg.mac_panels)?;
        let r = self.hit_range(hit)?;
        let left = self.mon.left;
        let button = RECT { left: left + r.0.floor() as i32, top: self.mon.top, right: left + r.1.ceil() as i32, bottom: self.mon.top + self.h };
        Some((page, crate::panel::Place { mon: self.mon, scale: self.scale, button }))
    }

    fn hit_range(&self, hit: Hit) -> Option<(f32, f32)> {
        self.hits.iter().find(|(h, _, _)| *h == hit).map(|(_, a, b)| (*a, *b))
    }

    /// Tray icon size in logical px (`Config::tray_icon_size`).
    fn tray_icon_px(&self) -> f32 {
        self.cfg.tray_icon_size.clamp(10.0, 32.0)
    }

    /// The tray icons shown on this bar right now: (index into `tray`, left, right), left to right.
    fn tray_slots(&self) -> Vec<(usize, f32, f32)> {
        let mut v: Vec<(usize, f32, f32)> =
            self.hits.iter().filter_map(|(h, a, b)| if let Hit::Tray(i) = h { Some((*i, *a, *b)) } else { None }).collect();
        v.sort_by(|a, b| a.1.total_cmp(&b.1));
        v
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
        let tray_px = self.tray_icon_px();
        let Some(mut pm) = self.canvas.begin(w, h) else { return };
        let pm = &mut pm;
        gfx::fill_rect(pm, 0.0, 0.0, w as f32, hf, [20, 20, 24, self.cfg.menubar_opacity]);
        gfx::fill_rect(pm, 0.0, hf - 1.0, w as f32, 1.0, [255, 255, 255, 16]);
        let mut hits: Vec<(Hit, f32, f32)> = vec![];
        let pill_gap = (PILL_GAP * s).round().max(1.0);
        let text_pad = TEXT_PILL_PAD * s;
        let left_pad = LEFT_PILL_PAD * s;

        // ---- left: Windows logo + active app
        let mut x = BAR_EDGE_PAD * s;
        let logo = (13.0 * s).round();
        let start_w = logo + left_pad * 2.0;
        if hover == Some(Hit::Start) {
            gfx::fill_rrect(pm, x, 3.0 * s, start_w, hf - 6.0 * s, 5.0 * s, [255, 255, 255, 42]);
        }
        // Extend hit box to x = 0 so the top-left screen corner (Fitts's Law) also clicks Start.
        hits.push((Hit::Start, 0.0, x + start_w));

        let open = crate::panel::open_on(&self.mon);
        let mut region = |pm: &mut PixmapMut<'_>, hit: Hit, a: f32, b: f32| {
            if hover == Some(hit) || (open.is_some() && open == panel_page(hit)) {
                gfx::fill_rrect(pm, a, 3.0 * s, b - a, hf - 6.0 * s, 5.0 * s, [255, 255, 255, 42]);
            }
            hits.push((hit, a, b));
        };
        // The glyph is a little smaller than its slot and softer than pure white, so it sits
        // with the app name instead of outshining it.
        let glyph = (11.0 * s).round();
        let lx = (x + left_pad + (logo - glyph) / 2.0).round();
        let q = ((glyph - 1.5 * s) / 2.0).floor();
        let ly = ((hf - glyph) / 2.0).round();
        for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            gfx::fill_rect(pm, lx + dx * (glyph - q), ly + dy * (glyph - q), q, q, [255, 255, 255, 200]);
        }
        x += start_w + pill_gap;
        let app_fg = [255, 255, 255, 224];
        let name = gfx::fit_text(&fonts.regular, fs, &self.app_name, 260.0 * s);
        let tw = gfx::text_width(&fonts.regular, fs, &name);
        let app_w = tw + left_pad * 2.0;
        region(pm, Hit::App, x, x + app_w);
        gfx::draw_text(pm, &fonts.regular, fs, x + left_pad, base, &name, app_fg);
        x += app_w + 8.0 * s;
        let left_end = x;

        // ---- right: clock, controls, network, battery, tray
        let clock_tw = gfx::text_width(&fonts.regular, fs, &self.clock);
        let layout = layout_right_items(
            w as f32,
            s,
            left_end,
            clock_tw,
            self.sys.battery.is_some(),
            tray_slot_for(tray_px),
            self.tray.len(),
            self.overflow_count,
        );

        let (c0, c1) = layout.clock;
        region(pm, Hit::Clock, c0, c1);
        gfx::draw_text(pm, &fonts.regular, fs, c0 + text_pad, base, &self.clock, white);

        let (k0, k1) = layout.controls;
        region(pm, Hit::Controls, k0, k1);
        status_icons::draw_controls(pm, (k0 + k1) / 2.0, hf / 2.0, s);

        let (n0, n1) = layout.network;
        region(pm, Hit::Network, n0, n1);
        match (self.sys.net, &fonts.icons) {
            (Net::Ethernet, Some(icons)) => {
                gfx::draw_glyph_centered(pm, icons, (15.0 * s).round(), '\u{E839}', (n0 + n1) / 2.0, hf / 2.0, white)
            }
            (net, _) => status_icons::draw_wifi(pm, (n0 + n1) / 2.0, hf / 2.0, s, net != Net::None),
        }

        if let (Some((b0, b1)), Some((pct, ac))) = (layout.battery, self.sys.battery) {
            region(pm, Hit::Battery, b0, b1);
            status_icons::draw_battery(pm, (b0 + b1) / 2.0, hf / 2.0, s, pct, ac);
        }

        let shown = layout.trays.len().min(self.tray.len());
        self.spill = self.tray[..self.tray.len() - shown].iter().map(|t| t.0).collect();

        // tray icons, in the user's order (new programs on the left)
        let isz = (tray_px * s).min(hf - 8.0 * s).round();
        // The icon being dragged: one of this bar's (x, its index in `tray`, its image, put back if
        // dropped now), or one dragged out of the overflow drawer (its index if it is a bar icon
        // that did not fit).
        let drag: Option<DragView> = match (&self.tray_drag, &self.drawer_drag) {
            (Some(d), _) if d.active => self.tray.iter().position(|t| t.0 == d.key).map(|i| (d.x, Some(i), self.tray[i].1.clone(), tray_drag_cancels(d.y, hf))),
            (_, Some((key, icon, x))) => Some((*x, self.tray.iter().position(|t| t.0 == *key), icon.clone(), false)),
            _ => None,
        };
        // left to right (the layout lists them from the right)
        let mut tray_slots = layout.trays.clone();
        tray_slots.sort_by(|a, b| a.1.total_cmp(&b.1));
        // While an icon is dragged along the tray the others move aside to show where it lands
        // (one dragged in from the drawer pushes the icons on its left further left, as the tray
        // grows leftwards); over the overflow chevron, or far enough off the bar to put it back,
        // nothing moves.
        let over_chevron = drag.as_ref().is_some_and(|d| layout.overflow.is_some_and(|(a, b)| d.0 >= a && d.0 < b));
        let cancels = drag.as_ref().is_some_and(|d| d.3);
        let room = drag.as_ref().filter(|_| !over_chevron && !cancels).and_then(|d| {
            let pos = |i: usize| tray_slots.iter().position(|t| t.0 == i);
            let gap = tray_drop_gap(&tray_slots, d.0)?;
            Some((d.1.and_then(pos), pos(gap).unwrap_or(tray_slots.len())))
        });
        let drag_from = drag.as_ref().and_then(|d| d.1);
        for (i, x0, x1) in layout.trays {
            region(pm, Hit::Tray(i), x0, x1);
            if let Some(img) = &self.tray[i].1 {
                let slot = x1 - x0;
                let dragged = drag_from == Some(i);
                let q = || tray_slots.iter().position(|t| t.0 == i).unwrap_or(0);
                let (dx, op) = match room {
                    Some(_) if dragged => continue,
                    Some((Some(from_pos), gap_pos)) => (tray_make_room(q(), from_pos, gap_pos) as f32 * (slot + pill_gap), 1.0),
                    Some((None, gap_pos)) => (if q() < gap_pos { -(slot + pill_gap) } else { 0.0 }, 1.0),
                    None if dragged && over_chevron && !cancels => (0.0, 0.3),
                    None => (0.0, 1.0),
                };
                gfx::draw_image(pm, img, (x0 + dx + (slot - isz) / 2.0).round(), ((hf - isz) / 2.0).round(), isz, op);
            }
        }
        if let Some((x0, x1)) = layout.overflow {
            region(pm, Hit::TrayOverflow, x0, x1);
            // An icon dragged in from the drawer pushes the tray left: the chevron moves with it.
            let ov_dx = match (room, tray_slots.first()) {
                (Some((None, _)), Some(t)) => -(t.2 - t.1 + pill_gap),
                _ => 0.0,
            };
            let (x0, x1) = (x0 + ov_dx, x1 + ov_dx);
            let ov_w = x1 - x0;
            let open = crate::tray_overflow::is_visible();
            if open {
                gfx::fill_rrect(pm, x0, 3.0 * s, ov_w, hf - 6.0 * s, 5.0 * s, [255, 255, 255, 48]);
            }
            if let Some(icons) = &fonts.icons {
                let g = if open { '\u{E70E}' } else { '\u{E70D}' };
                gfx::draw_glyph_centered(pm, icons, (10.5 * s).round(), g, x0 + ov_w / 2.0, hf / 2.0, white);
            }
        }
        // a dragged tray icon: where it would land, and the icon itself under the cursor
        if let Some((x, _, icon, _)) = drag {
            match layout.overflow.filter(|_| over_chevron && !cancels) {
                // Over the chevron: a smaller, faded icon under the lit-up chevron, so both show.
                Some((x0, x1)) => {
                    gfx::fill_rrect(pm, x0, 3.0 * s, x1 - x0, hf - 6.0 * s, 5.0 * s, [255, 255, 255, 70]);
                    if let Some(img) = &icon {
                        let small = (isz * 0.75).round();
                        gfx::draw_image(pm, img, (x - small / 2.0).round(), ((hf - small) / 2.0).round(), small, 0.55);
                    }
                    if let Some(icons) = &fonts.icons {
                        let g = if crate::tray_overflow::is_visible() { '\u{E70E}' } else { '\u{E70D}' };
                        gfx::draw_glyph_centered(pm, icons, (10.5 * s).round(), g, x0 + (x1 - x0) / 2.0, hf / 2.0, white);
                    }
                }
                None => {
                    if let Some(img) = &icon {
                        let op = if cancels { 0.45 } else { 1.0 };
                        gfx::draw_image(pm, img, (x - isz / 2.0).round(), ((hf - isz) / 2.0).round(), isz, op);
                    }
                }
            }
        }

        // ---- window title in the remaining space
        let avail = layout.right_start - 16.0 * s - left_end;
        if avail > 40.0 * s && self.title != self.app_name {
            let t = gfx::fit_text(&fonts.regular, fs, &self.title, avail);
            gfx::draw_text(pm, &fonts.regular, fs, left_end, base, &t, dim);
        }

        self.hits = hits;
        self.canvas.present(self.hwnd, self.mon.left, self.mon.top);
    }

    /// Redraw just the slots of tray icons whose image changed (an app animating its icon, Task
    /// Manager's CPU meter every second) instead of the whole bar. False when that can't be done
    /// (an icon is being dragged, a changed icon has no slot on this bar, nothing drawn yet):
    /// render it all then.
    fn redraw_tray_icons(&mut self, changed: &[usize]) -> bool {
        if self.hidden || changed.is_empty() || self.tray_drag.as_ref().is_some_and(|d| d.active) || self.drawer_drag.is_some() {
            return false;
        }
        let s = self.scale;
        let hf = self.h as f32;
        let isz = (self.tray_icon_px() * s).min(hf - 8.0 * s).round();
        for &i in changed {
            let (Some((a, b)), Some(Some(img))) = (self.hit_range(Hit::Tray(i)), self.tray.get(i).map(|t| t.1.clone())) else {
                return false;
            };
            let (c0, c1) = (a.floor() as i32, b.ceil() as i32);
            let hover = self.hover == Some(Hit::Tray(i));
            let opacity = self.cfg.menubar_opacity;
            let ok = self.canvas.patch_columns(self.hwnd, self.mon.left, self.mon.top, (self.w, self.h), (c0, c1), |pm| {
                // as render() draws it: bar background, bottom line, hover, icon
                let cw = (c1 - c0) as f32;
                gfx::fill_rect(pm, c0 as f32, 0.0, cw, hf, [20, 20, 24, opacity]);
                gfx::fill_rect(pm, c0 as f32, hf - 1.0, cw, 1.0, [255, 255, 255, 16]);
                if hover {
                    gfx::fill_rrect(pm, a, 3.0 * s, b - a, hf - 6.0 * s, 5.0 * s, [255, 255, 255, 42]);
                }
                gfx::draw_image(pm, &img, (a + ((b - a) - isz) / 2.0).round(), ((hf - isz) / 2.0).round(), isz, 1.0);
            });
            if !ok {
                return false;
            }
        }
        true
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

// ---------------------------------------------------------------- actions

fn tray_anchor(range: (f32, f32), bar: &MenuBar) -> POINT {
    POINT { x: bar.mon.left + ((range.0 + range.1) / 2.0) as i32, y: bar.mon.top + bar.h }
}

fn status_tooltip(hit: Hit, sys: &Status, overflow_count: usize) -> Option<String> {
    match hit {
        Hit::TrayOverflow => Some(trf("Ngăn thu gọn ({} biểu tượng)", &[&overflow_count])),
        Hit::Controls => {
            let (lvl, muted) = sys.volume?;
            let pct = (lvl * 100.0).round() as u32;
            let line1 = if muted || pct == 0 {
                trf("Âm lượng: Tắt tiếng ({}%)", &[&pct])
            } else {
                trf("Âm lượng: {}%", &[&pct])
            };
            Some(format!("{line1}\n{}", tr("Cuộn chuột để chỉnh")))
        }
        Hit::Network => Some(match sys.net {
            Net::Wifi => tr("Mạng: Wi-Fi").into(),
            Net::Ethernet => tr("Mạng: Ethernet").into(),
            Net::None => tr("Mạng: Không có kết nối").into(),
        }),
        Hit::Battery => {
            let (pct, ac) = sys.battery?;
            if ac {
                Some(trf("Pin: {}% — Đang cắm sạc", &[&pct]))
            } else if let Some(secs) = sys.battery_secs {
                Some(trf("Pin: {}% — Còn khoảng {}", &[&pct, &sysinfo::format_duration(secs)]))
            } else {
                Some(trf("Pin: {}% — Đang tính thời gian còn lại", &[&pct]))
            }
        }
        _ => None,
    }
}

fn volume_osd_text(sys: &Status) -> Option<String> {
    let (lvl, muted) = sys.volume?;
    let pct = (lvl * 100.0).round() as u32;
    if muted || pct == 0 {
        Some(tr("Âm lượng: Tắt tiếng").into())
    } else {
        Some(trf("Âm lượng: {}%", &[&pct]))
    }
}

fn app_window_menu() {
    let Some((hwnd, fg, anchor)) = with(|b| {
        let range = b.hit_range(Hit::App).unwrap_or((40.0 * b.scale, 140.0 * b.scale));
        let top = b.mon.top + b.h + (6.0 * b.scale).round() as i32;
        let x = b.mon.left + range.0.round() as i32;
        (b.hwnd, b.fg_hwnd, crate::menu::Anchor::BelowLeft { x, top })
    }) else {
        return;
    };
    let valid = !fg.is_invalid() && unsafe { IsWindow(Some(fg)).as_bool() };
    let (zoomed, can_max, topmost) = if valid {
        (
            unsafe { IsZoomed(fg).as_bool() },
            crate::window_state::has_maximize_box(fg),
            util::is_topmost(fg),
        )
    } else {
        (false, false, false)
    };

    let mut items = Vec::with_capacity(7);
    if valid {
        items.push(crate::menu::Entry::item(1, tr("Thu nhỏ"), Some('\u{E921}')));
        if zoomed {
            items.push(crate::menu::Entry::item(2, tr("Thu gọn kích thước"), Some('\u{E923}')));
        } else if can_max {
            items.push(crate::menu::Entry::item(2, tr("Phóng to"), Some('\u{E922}')));
        } else {
            items.push(crate::menu::Entry::disabled_item(2, tr("Phóng to"), Some('\u{E922}')));
        }
        items.push(crate::menu::Entry::checked_item(3, tr("Luôn trên cùng"), topmost));
        items.push(crate::menu::Entry::Separator);
        items.push(crate::menu::Entry::danger_item(4, tr("Đóng cửa sổ"), Some('\u{E8BB}')));
        items.push(crate::menu::Entry::Separator);
    }
    items.push(crate::menu::Entry::item(5, tr("Mở cài đặt Glasspier"), Some('\u{E713}')));

    match crate::menu::show(hwnd, anchor, &items) {
        1 if valid => util::minimize_window(fg),
        2 if valid => {
            if zoomed {
                util::unmaximize_window(fg);
            } else {
                util::maximize_window(fg);
            }
            util::focus_window(fg);
        }
        3 if valid => util::set_topmost(fg, !topmost),
        4 if valid => util::close_window(fg),
        5 => crate::settings::open(),
        _ => {}
    }
}

fn overflow_chevron_menu() {
    let Some((hwnd, anchor)) = with(|b| {
        let range = b.hit_range(Hit::TrayOverflow).unwrap_or((b.w as f32 - 200.0 * b.scale, b.w as f32 - 170.0 * b.scale));
        let top = b.mon.top + b.h + (6.0 * b.scale).round() as i32;
        let x = b.mon.left + range.0.round() as i32;
        (b.hwnd, crate::menu::Anchor::BelowLeft { x, top })
    }) else {
        return;
    };
    let items = vec![
        crate::menu::Entry::item(1, tr("Quản lý icon khay hệ thống…"), Some('\u{EA8F}')),
        crate::menu::Entry::Separator,
        crate::menu::Entry::item(2, tr("Mở cài đặt Glasspier"), Some('\u{E713}')),
    ];
    match crate::menu::show(hwnd, anchor, &items) {
        1 => crate::settings::open_menubar_tab(),
        2 => crate::settings::open(),
        _ => {}
    }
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
        Hit::TrayOverflow => {
            tooltip::hide();
            if matches!(kind, Click::Right) {
                crate::tray_overflow::hide();
                overflow_chevron_menu();
                with_all(|b| b.render());
                return;
            }
            if let Some((anchor, toggle_rect, s, spill)) = with(|b| {
                let r = b.hit_range(Hit::TrayOverflow)?;
                let rect = RECT {
                    left: b.mon.left + r.0.floor() as i32,
                    top: b.mon.top,
                    right: b.mon.left + r.1.ceil() as i32,
                    bottom: b.mon.top + b.h,
                };
                Some((tray_anchor(r, b), rect, b.scale, b.spill.clone()))
            })
            .flatten()
            {
                crate::tray_overflow::toggle(anchor.x, anchor.y + (6.0 * s).round() as i32, toggle_rect, s, spill);
                with_all(|b| b.render());
            }
        }
        _ if matches!(kind, Click::Right) => bar_menu(),
        Hit::Start => util::execute_start_click(StartClickIntent::Open),
        Hit::App => {
            tooltip::hide();
            app_window_menu();
        }
        Hit::Controls | Hit::Network | Hit::Battery | Hit::Clock if with(|b| b.cfg.mac_panels) == Some(true) => {
            tooltip::hide();
            let tiles = with(|b| b.cfg.panel_tiles.clone()).unwrap_or_default();
            if let Some((page, place)) = with(|b| b.panel_of(hit)).flatten() {
                crate::panel::toggle(page, place, tiles);
            }
        }
        Hit::Controls | Hit::Network | Hit::Battery => {
            tooltip::hide();
            crate::shellview::toggle(crate::shellview::CONTROL_CENTER, VIRTUAL_KEY(0x41)); // Win+A
        }
        Hit::Clock => {
            tooltip::hide();
            crate::shellview::toggle(crate::shellview::ACTION_CENTER, VIRTUAL_KEY(0x4E)); // Win+N
        }
    }
}

/// The macOS-style panel of a button.
fn panel_page(hit: Hit) -> Option<crate::panel_ui::Page> {
    use crate::panel_ui::Page;
    match hit {
        Hit::Controls => Some(Page::Controls),
        Hit::Network => Some(Page::Wifi),
        Hit::Battery => Some(Page::Battery),
        Hit::Clock => Some(Page::Notices),
        _ => None,
    }
}

/// What a click is on, for `util::click_after_flyout`: a right click on the clock or a status icon
/// brings up the bar's menu instead of its panel, and Glasspier's own panels (`own_panels`) do not
/// close those of Windows.
fn click_on(pressed: Option<Hit>, start_pressed: bool, right: bool, own_panels: bool) -> ClickOn {
    match pressed {
        _ if start_pressed => ClickOn::StartButton,
        Some(Hit::Start) => ClickOn::StartButton,
        Some(Hit::Clock | Hit::Controls | Hit::Network | Hit::Battery) if !right && !own_panels => ClickOn::PanelButton,
        _ => ClickOn::Other,
    }
}

/// Accept a Menu Bar Start click if released on Start OR after a slight downward/horizontal drift
/// off the thin top strip while held under `SetCapture`.
fn menubar_start_click_matches(hit_now: Option<Hit>, down: (f32, f32), up: (f32, f32), start_right: f32, bar_h: f32, scale: f32) -> bool {
    if (up.1 - down.1).abs() > bar_h * 2.5 {
        return false;
    }
    hit_now == Some(Hit::Start) || (up.0 >= -8.0 * scale && up.0 <= start_right + 24.0 * scale)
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
    let mut items = crate::app_menu_items();
    let mac_panels = with(|b| b.cfg.mac_panels).unwrap_or(false);
    items.insert(2, crate::menu::Entry::checked_item(MENU_MAC_PANELS, tr("Bảng kiểu macOS"), mac_panels));
    let cmd = crate::menu::show(hwnd, anchor, &items);
    if cmd == MENU_MAC_PANELS {
        crate::panel::hide();
        crate::config::update(|c| c.mac_panels = !mac_panels);
        util::post(&MENUBAR_HWND, util::WM_APP_RELOAD);
        crate::settings::refresh_lists();
        return;
    }
    crate::run_app_menu(cmd);
}

// ---------------------------------------------------------------- window procedure

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("menubar", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    let _g = CurrentGuard::enter(hwnd);
    match msg {
        // (with Settings in front, WS_EX_NOACTIVATE alone would not keep the bar from taking the focus)
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            with(|b| {
                if let Some(d) = b.tray_drag.as_mut().filter(|_| b.captured) {
                    d.x = x as f32;
                    d.y = y as f32;
                    if !d.active && (d.x - d.down_x).abs() >= 5.0 * b.scale {
                        d.active = true;
                        b.hover = None;
                        tooltip::hide();
                        let _ = KillTimer(Some(hwnd), T_TIP);
                    }
                    if d.active {
                        b.render();
                        return;
                    }
                }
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
                    if hit.is_some_and(|h| h != Hit::Clock && b.panel_of(h).is_some()) {
                        crate::controls::warm();
                    }
                    tooltip::hide();
                    let _ = KillTimer(Some(hwnd), T_TIP);
                    if matches!(
                        hit,
                        Some(Hit::Tray(_) | Hit::TrayOverflow | Hit::Controls | Hit::Network | Hit::Battery)
                    ) {
                        SetTimer(Some(hwnd), T_TIP, 420, None);
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|b| {
                b.tracking = false;
                let had_hover = b.hover.take().is_some();
                if !b.captured {
                    b.pressed = None;
                }
                if had_hover {
                    b.render();
                }
            });
            tooltip::hide();
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with(|b| {
                b.captured = false;
                b.pressed = None;
                b.start_down = None;
                if b.tray_drag.take().is_some_and(|d| d.active) {
                    b.render();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let (x, y) = lparam_xy(lp);
            let hit = with(|b| {
                let h = b.hit_at(x as f32);
                b.pressed = h;
                let was_dragging = b.tray_drag.is_some_and(|d| d.active);
                // Only icons whose program is known can be put in order (the order is by program).
                b.tray_drag = match h {
                    Some(Hit::Tray(i)) if msg == WM_LBUTTONDOWN => b
                        .tray
                        .get(i)
                        .filter(|t| tray::exe_for_key(t.0).is_some_and(|e| !e.is_empty()))
                        .map(|t| TrayDrag { key: t.0, down_x: x as f32, x: x as f32, y: y as f32, active: false }),
                    _ => None,
                };
                if was_dragging {
                    b.render(); // another button pressed mid-drag: the drag is over
                }
                h
            })
            .flatten();
            // A press cancels the pending hover tooltip; otherwise it pops up next to the menu or
            // flyout the click opens.
            let _ = KillTimer(Some(hwnd), T_TIP);
            tooltip::hide();
            if msg == WM_LBUTTONDOWN && hit.is_some() {
                if hit == Some(Hit::Start) {
                    let intent = util::capture_start_click_intent();
                    with(|b| b.start_down = Some((x as f32, y as f32, intent)));
                }
                with(|b| b.captured = true);
                SetCapture(hwnd);
                if let Some((page, place)) = hit.and_then(|h| with(|b| b.panel_of(h)).flatten()) {
                    crate::panel::prepare(page, place);
                }
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            if util::click_after_flyout(hwnd, msg, wp, lp, ClickOn::Other).is_none() {
                return LRESULT(0);
            }
            let (x, _) = lparam_xy(lp);
            let key = with(|b| {
                let h = b.hit_at(x as f32);
                let ok = h.is_some() && h == b.pressed;
                b.pressed = None;
                if ok {
                    if let Some(Hit::Tray(i)) = h {
                        return b.tray.get(i).map(|t| t.0);
                    }
                }
                None
            })
            .flatten();
            if let Some(k) = key {
                tooltip::hide();
                tray::toggle_overflow_for_key(k);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lp);
            let (dbl, preserved) = with(|b| {
                let hit = b.hit_at(x as f32);
                let dbl = handle_lbutton_dblclk(&mut b.pressed, hit);
                (dbl, b.pressed)
            })
            .unwrap_or((None, None));
            if let Some(h) = dbl {
                do_click(h, Click::Double);
            } else if preserved.is_some() {
                if preserved == Some(Hit::Start) {
                    let intent = util::capture_start_click_intent();
                    with(|b| b.start_down = Some((x as f32, y as f32, intent)));
                }
                with(|b| b.captured = true);
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let on = with(|b| click_on(b.pressed, b.start_down.is_some(), msg == WM_RBUTTONUP, b.cfg.mac_panels)).unwrap_or(ClickOn::Other);
            if util::click_after_flyout(hwnd, msg, wp, lp, on).is_none() {
                return LRESULT(0);
            }
            let (x, y) = lparam_xy(lp);
            let right = msg == WM_RBUTTONUP;
            if !right {
                // A dragged tray icon: drop it into its new place, or into the overflow drawer.
                let drop = with(|b| {
                    let d = b.tray_drag.take().filter(|d| d.active)?;
                    b.pressed = None;
                    b.captured = false;
                    let slots = b.tray_slots();
                    let keys: Vec<TrayKey> = b.tray.iter().map(|t| t.0).collect();
                    let key = d.key;
                    b.render();
                    // gone meanwhile, or dragged well away from the bar: put it back
                    let Some(from) = keys.iter().position(|k| *k == key) else { return Some(None) };
                    if tray_drag_cancels(y as f32, b.h as f32) {
                        return Some(None);
                    }
                    if b.hit_at(x as f32) == Some(Hit::TrayOverflow) {
                        return Some(Some((key, keys, from, None)));
                    }
                    Some(tray_drop_gap(&slots, x as f32).map(|gap| (key, keys, from, Some(gap))))
                })
                .flatten();
                if let Some(drop) = drop {
                    let _ = ReleaseCapture();
                    tooltip::hide();
                    match drop {
                        Some((key, _, _, None)) => tray::toggle_overflow_for_key(key),
                        Some((_, keys, from, Some(gap))) => tray::reorder(&keys, from, gap),
                        None => {}
                    }
                    return LRESULT(0);
                }
            }
            let (was_captured, start_act, hit) = with(|b| {
                let was_cap = std::mem::replace(&mut b.captured, false);
                let h = b.hit_at(x as f32);
                let p = b.pressed.take();
                let sd = b.start_down.take();
                if !right {
                    if let Some((dx, dy, intent)) = sd {
                        let start_right = b.hit_range(Hit::Start).map(|r| r.1).unwrap_or(36.0 * b.scale);
                        let matched = menubar_start_click_matches(h, (dx, dy), (x as f32, y as f32), start_right, b.h as f32, b.scale);
                        return (was_cap, Some((matched, intent)), None);
                    }
                }
                let matched_hit = if h == p { h } else { None };
                (was_cap, None, matched_hit)
            })
            .unwrap_or((false, None, None));
            if was_captured {
                let _ = ReleaseCapture();
            }
            if let Some((matched, intent)) = start_act {
                if matched {
                    tooltip::hide();
                    util::execute_start_click(intent);
                }
                return LRESULT(0);
            }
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
            let over_controls = with(|b| b.hit_at((p.x - b.mon.left) as f32) == Some(Hit::Controls)).unwrap_or(false);
            // Touchpads send many small deltas: step 4% per notch (WHEEL_DELTA) of travel,
            // not per message, so a light swipe no longer jumps the volume to 0 or 100.
            static WHEEL_ACC: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
            if !over_controls {
                WHEEL_ACC.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            let steps = if over_controls {
                let acc = WHEEL_ACC.load(std::sync::atomic::Ordering::Relaxed) + delta as i32;
                let steps = acc / 120;
                WHEEL_ACC.store(acc - steps * 120, std::sync::atomic::Ordering::Relaxed);
                steps
            } else {
                0
            };
            if steps != 0 {
                sysinfo::change_volume(0.04 * steps as f32);
                let osd = with(|b| {
                    if b.poll() {
                        b.render();
                    }
                    let r = b.hit_range(Hit::Controls)?;
                    let txt = volume_osd_text(&b.sys)?;
                    Some((txt, tray_anchor(r, b), b.scale))
                })
                .flatten();
                if let Some((txt, anchor, s)) = osd {
                    let _ = KillTimer(Some(hwnd), T_TIP);
                    tooltip::show(&txt, anchor.x, anchor.y + (4.0 * s) as i32, s);
                    SetTimer(Some(hwnd), T_VOL_TIP, 1100, None);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wp.0 {
                T_CLOCK => {
                    with(|b| {
                        b.clock_ticks = b.clock_ticks.wrapping_add(1);
                        if b.hidden {
                            // Hidden under a full-screen app: no status polling or drawing, only
                            // watch for the app to leave so the bar comes back promptly.
                            b.check_fullscreen();
                            if !b.hidden {
                                b.poll();
                                b.update_foreground();
                                b.render();
                            }
                            return;
                        }
                        let fg_every = if b.cfg.time_format.contains('s') { 6 } else { 3 };
                        let a = b.poll();
                        let c = b.clock_ticks % fg_every == 0 && b.update_foreground();
                        if a || c {
                            b.render();
                        }
                        if b.clock_ticks % (fg_every * 2) == 0 {
                            b.check_fullscreen();
                        }
                    });
                }
                T_APPBAR => {
                    let _ = KillTimer(Some(hwnd), T_APPBAR);
                    crate::taskbar::recheck();
                    sync_appbar();
                }
                T_APPBAR_RENEW | util::T_APPBAR_RETRY => {
                    let _ = KillTimer(Some(hwnd), wp.0);
                    if with(|b| b.cfg.reserve_space).unwrap_or(false) {
                        crate::shellq::register(hwnd);
                        sync_appbar();
                    }
                }
                T_TITLE_DEBOUNCE => {
                    let _ = KillTimer(Some(hwnd), T_TITLE_DEBOUNCE);
                    perform_title_refresh_all();
                }
                T_TIP => {
                    let _ = KillTimer(Some(hwnd), T_TIP);
                    let tip = with(|b| {
                        let hit = b.hover?;
                        let r = b.hit_range(hit)?;
                        let text = match hit {
                            Hit::Tray(i) => {
                                let key = b.tray.get(i)?.0;
                                let live = tray::tip_for(key);
                                if live.is_empty() { b.tray.get(i)?.2.clone() } else { live }
                            }
                            _ => status_tooltip(hit, &b.sys, b.overflow_count + b.spill.len())?,
                        };
                        (!text.is_empty()).then(|| (text, tray_anchor(r, b), b.scale))
                    })
                    .flatten();
                    if let Some((text, anchor, s)) = tip {
                        tooltip::show(&text, anchor.x, anchor.y + (4.0 * s) as i32, s);
                    }
                }
                T_VOL_TIP => {
                    let _ = KillTimer(Some(hwnd), T_VOL_TIP);
                    tooltip::hide();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_REDRAW => {
            with_all(|b| b.render());
            LRESULT(0)
        }
        WM_APP_TRAY => {
            TRAY_PENDING.store(false, Ordering::Release);
            let new = tray::visible();
            let ov_count = tray::overflow_count();
            let mut list_changed = false;
            with_all(|b| {
                let keys_changed = new.len() != b.tray.len()
                    || ov_count != b.overflow_count
                    || new.iter().zip(&b.tray).any(|(a, c)| a.0 != c.0);
                // Only some icons' images changed: redraw just those.
                let changed: Vec<usize> =
                    if keys_changed { vec![] } else { new.iter().zip(&b.tray).enumerate().filter(|(_, (a, c))| !opt_rc_eq(&a.1, &c.1)).map(|(i, _)| i).collect() };
                list_changed |= keys_changed;
                b.tray = new.clone();
                b.overflow_count = ov_count;
                if keys_changed || (!changed.is_empty() && !b.redraw_tray_icons(&changed)) {
                    b.render();
                }
            });
            crate::tray_overflow::refresh_if_visible();
            if list_changed {
                crate::settings::refresh_lists();
            }
            LRESULT(0)
        }
        WM_APP_SYSINFO => {
            with_all(|b| {
                if b.poll() {
                    b.render();
                }
            });
            LRESULT(0)
        }
        WM_APP_RELOAD => {
            let preview_only = wp.0 != 0;
            let cfg = crate::config::load();
            let tray_now = tray::visible();
            let ov_count = tray::overflow_count();
            let mut changes: Vec<(HWND, bool, bool)> = vec![];
            let timer_ms = clock_timer_ms(&cfg.time_format);
            with_all(|b| {
                let old = b.cfg.reserve_space;
                b.cfg = cfg.clone();
                b.update_metrics();
                b.clock = clock_text(&b.cfg);
                b.tray = tray_now.clone();
                b.overflow_count = ov_count;
                b.render();
                changes.push((b.hwnd, old, b.cfg.reserve_space));
            });
            if !preview_only {
                for (h, old, new) in changes {
                    SetTimer(Some(h), T_CLOCK, timer_ms, None);
                    match (old, new) {
                        (false, true) => {
                            crate::shellq::register(h);
                            sync_appbar_of(h);
                        }
                        (true, false) => crate::shellq::remove(h),
                        _ => sync_appbar_of(h),
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_FOREGROUND => {
            FG_PENDING.store(false, Ordering::Release);
            let _ = KillTimer(Some(hwnd), T_TITLE_DEBOUNCE);
            LAST_TITLE_UPDATE.with(|c| c.set(Some(Instant::now())));
            with_all(|b| {
                {
                    let _prof = crate::prof::Scope::new("fgswitch", 0, 1);
                    b.check_fullscreen();
                }
                let changed = {
                    let _prof = crate::prof::Scope::new("fgswitch", 0, 2);
                    b.update_foreground()
                };
                if changed {
                    let _prof = crate::prof::Scope::new("fgswitch", 0, 3);
                    b.render();
                }
            });
            LRESULT(0)
        }
        WM_APP_TITLE => {
            TITLE_PENDING.store(false, Ordering::Release);
            let elapsed = LAST_TITLE_UPDATE.with(|c| c.get().map(|t| t.elapsed().as_millis()));
            let wait = title_debounce_wait_ms(elapsed);
            if wait == 0 {
                let _ = KillTimer(Some(hwnd), T_TITLE_DEBOUNCE);
                perform_title_refresh_all();
            } else {
                SetTimer(Some(hwnd), T_TITLE_DEBOUNCE, wait, None);
            }
            LRESULT(0)
        }
        WM_APP_APPBAR_RETRY => {
            // Explorer was too busy to reserve the bar's space: register and reserve it again later
            SetTimer(Some(hwnd), util::T_APPBAR_RETRY, 3000, None);
            LRESULT(0)
        }
        WM_APP_APPBAR => {
            if matches!(wp.0 as u32, windows::Win32::UI::Shell::ABN_POSCHANGED | windows::Win32::UI::Shell::ABN_STATECHANGE) {
                SetTimer(Some(hwnd), T_APPBAR, util::APPBAR_SETTLE_MS, None);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            let mons = (msg == WM_DISPLAYCHANGE).then(util::monitors);
            // A bar whose monitor just went waits for `sync_monitors`: laid out now, it would land
            // on the primary monitor and reserve a second strip there.
            let here = with(|b| match &mons {
                Some(v) => v.iter().any(|m| m.device == b.device),
                None => util::monitor_exists(b.hmon),
            });
            if here == Some(false) {
                return LRESULT(0);
            }
            with(|b| {
                let old = (b.w, b.h, b.scale, b.clock.clone());
                if let Some(m) = mons.as_ref().and_then(|v| v.iter().find(|m| m.device == b.device)) {
                    b.hmon = m.handle;
                }
                b.update_metrics();
                b.clock = clock_text(&b.cfg);
                if msg != WM_SETTINGCHANGE || old != (b.w, b.h, b.scale, b.clock.clone()) {
                    b.render();
                }
            });
            if msg != WM_SETTINGCHANGE {
                sync_appbar();
            }
            LRESULT(0)
        }
        _ => {
            if msg == crate::taskbar_created_msg() && msg != 0 {
                if util::is_own_taskbar_created(lp) {
                    return LRESULT(0); // our own broadcast (tray start), not an Explorer restart
                }
                let reserve = with(|b| b.cfg.reserve_space).unwrap_or(false);
                if reserve {
                    crate::shellq::register(hwnd);
                    sync_appbar();
                    // A just-started Explorer can drop this: without it a maximized window covers
                    // the whole monitor, reads as full screen, and the bar stays hidden.
                    SetTimer(Some(hwnd), T_APPBAR_RENEW, 3000, None);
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
            // A taskbar moved to the top keeps its strip reserved (no auto-hide there), and the
            // shell would stack our reservation below it: a second strip under the Menu Bar.
            // The Menu Bar fits inside the taskbar's strip, so reserve nothing extra then.
            let inside_taskbar = crate::taskbar::is_hidden() && crate::taskbar::top_strip(&crate::taskbar::rects(), mon) >= h;
            with(|b| b.inside_taskbar = inside_taskbar);
            crate::shellq::set_pos(hwnd, ABE_TOP, mon, if inside_taskbar { 0 } else { h });
        }
    }
}

/// Called periodically: the taskbar's move to another edge settles after the shell's
/// notifications, so a reservation decided mid-move can be stale. Reading the taskbar's
/// rectangle is cheap; the shell round trip happens only when the decision changes.
pub fn recheck_taskbar_strip() {
    if !crate::taskbar::is_hidden() {
        return;
    }
    let rects = crate::taskbar::rects();
    let mut stale = vec![];
    with_all(|b| {
        if b.cfg.reserve_space && (crate::taskbar::top_strip(&rects, b.mon) >= b.h) != b.inside_taskbar {
            stale.push(b.hwnd);
        }
    });
    for h in stale {
        sync_appbar_of(h);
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
            w!("Glasspier Menu Bar"),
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
        let bar = MenuBar::new(hwnd, m, cfg);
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
            crate::shellq::register(hwnd);
            sync_appbar();
        }
        SetTimer(Some(hwnd), T_CLOCK, clock_timer_ms(&cfg.time_format), None);
    }
}

/// Give each monitor its menu bar after monitors came or went (see `dock::sync_monitors`).
pub fn sync_monitors(cfg: &Config, mons: &[util::Monitor]) {
    let want: Vec<String> = mons.iter().map(|m| m.device.clone()).collect();
    let have: Vec<String> = BARS.with(|b| b.borrow().iter().map(|x| x.device.clone()).collect());
    let changes = crate::dock::bar_changes(&have, &want);
    let gone: Vec<(HWND, bool)> = BARS.with(|b| {
        b.borrow().iter().filter(|x| changes.remove.contains(&x.device)).map(|x| (x.hwnd, x.cfg.reserve_space)).collect()
    });
    for &(hwnd, reserve) in &gone {
        if reserve {
            crate::shellq::remove(hwnd);
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    BARS.with(|b| b.borrow_mut().retain(|x| !gone.iter().any(|(h, _)| *h == x.hwnd)));
    for m in mons.iter().filter(|m| changes.add.contains(&m.device)) {
        create_one(cfg, m, false);
    }
    // the primary monitor's bar comes first: it is the hub
    let hub = BARS.with(|b| {
        let mut b = b.borrow_mut();
        b.sort_by_key(|x| want.iter().position(|w| *w == x.device));
        b.first().map(|x| x.hwnd.0 as isize).unwrap_or(0)
    });
    if MENUBAR_HWND.swap(hub, Ordering::SeqCst) != hub {
        forget_pending();
        request_foreground();
        request_tray_refresh();
    }
    with_all(|b| {
        if let Some(m) = mons.iter().find(|m| m.device == b.device) {
            b.hmon = m.handle;
        }
        b.update_metrics();
        b.render();
    });
    let hwnds: Vec<HWND> = BARS.with(|b| b.borrow().iter().map(|x| x.hwnd).collect());
    for h in hwnds {
        sync_appbar_of(h);
    }
}

/// Requests still queued for a hub that is gone would keep these set forever: the title and the
/// tray icons would stop updating.
fn forget_pending() {
    FG_PENDING.store(false, Ordering::SeqCst);
    TITLE_PENDING.store(false, Ordering::SeqCst);
    TRAY_PENDING.store(false, Ordering::SeqCst);
}

pub fn destroy() {
    let bars: Vec<(HWND, bool)> = BARS.with(|b| b.borrow().iter().map(|x| (x.hwnd, x.cfg.reserve_space)).collect());
    crate::tray_overflow::hide();
    tooltip::hide();
    for (hwnd, reserve) in bars {
        if reserve {
            crate::shellq::remove(hwnd);
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    BARS.with(|b| b.borrow_mut().clear());
    MENUBAR_HWND.store(0, Ordering::SeqCst);
    forget_pending();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status_icons::{CONTROLS_W, WIFI_W};

    /// Windows lets a click activate a WS_EX_NOACTIVATE window when its own program is in front:
    /// the window then lost the focus to the bar.
    #[test]
    fn a_click_on_the_bar_leaves_the_focus_where_it_is() {
        let answer = unsafe { wndproc(HWND::default(), WM_MOUSEACTIVATE, WPARAM(0), LPARAM(0)) };
        assert_eq!(answer.0, MA_NOACTIVATE as isize);
    }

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
        let dbl = handle_lbutton_dblclk(&mut pressed, Some(Hit::Controls));
        assert_eq!(dbl, None);
        assert_eq!(pressed, Some(Hit::Controls));
    }

    #[test]
    fn only_a_left_click_on_a_panels_own_button_opens_or_closes_it() {
        for hit in [Hit::Clock, Hit::Controls, Hit::Network, Hit::Battery] {
            assert_eq!(click_on(Some(hit), false, false, false), ClickOn::PanelButton, "{hit:?}");
            assert_eq!(click_on(Some(hit), false, true, false), ClickOn::Other, "{hit:?}: the bar's menu");
            assert_eq!(click_on(Some(hit), false, false, true), ClickOn::Other, "{hit:?}: closes what Windows has open");
        }
        assert_eq!(click_on(Some(Hit::Start), false, true, false), ClickOn::StartButton);
        assert_eq!(click_on(None, true, false, false), ClickOn::StartButton);
        for hit in [Some(Hit::Tray(0)), Some(Hit::App), Some(Hit::TrayOverflow), None] {
            assert_eq!(click_on(hit, false, false, false), ClickOn::Other, "{hit:?}");
        }
    }

    #[test]
    fn menubar_start_click_survives_slight_downward_drift_under_capture() {
        // Clicking (39, 28) on 56px 2x Menu Bar and drifting down to y=70 still triggers Start
        assert!(menubar_start_click_matches(None, (39.0, 28.0), (39.0, 70.0), 66.0, 56.0, 2.0));
        assert!(menubar_start_click_matches(Some(Hit::Start), (10.0, 10.0), (20.0, 20.0), 66.0, 56.0, 2.0));
        // Dragging far down or sideways cancels intentionally
        assert!(!menubar_start_click_matches(None, (39.0, 28.0), (39.0, 220.0), 66.0, 56.0, 2.0));
        assert!(!menubar_start_click_matches(None, (39.0, 28.0), (200.0, 28.0), 66.0, 56.0, 2.0));
    }

    #[test]
    fn clock_formats_and_timer_cadence_handle_custom_time_formats() {
        assert_eq!(clock_timer_ms(""), 2000);
        assert_eq!(clock_timer_ms("HH:mm"), 2000);
        assert_eq!(clock_timer_ms("h:mm tt"), 2000);
        assert_eq!(clock_timer_ms("HH:mm:ss"), 1000);

        for fmt in ["", "HH:mm", "h:mm tt", "HH:mm:ss"] {
            let mut cfg = Config::default();
            cfg.date_format = String::new();
            cfg.time_format = fmt.into();
            let text = clock_text(&cfg);
            assert!(!text.is_empty(), "clock_text returned empty for format {fmt:?}");
            if fmt == "HH:mm:ss" {
                assert_eq!(text.matches(':').count(), 2, "expected seconds in {text:?}");
            }
        }
    }

    #[test]
    fn status_tooltips_format_volume_network_battery_and_overflow() {
        let sys = Status {
            battery: Some((80, false)),
            battery_secs: Some(3 * 3600 + 20 * 60),
            volume: Some((0.46, false)),
            net: Net::Wifi,
        };
        assert_eq!(
            status_tooltip(Hit::Controls, &sys, 0).as_deref(),
            Some("Âm lượng: 46%\nCuộn chuột để chỉnh")
        );
        assert_eq!(volume_osd_text(&sys).as_deref(), Some("Âm lượng: 46%"));
        assert_eq!(status_tooltip(Hit::Network, &sys, 0).as_deref(), Some("Mạng: Wi-Fi"));
        assert_eq!(
            status_tooltip(Hit::Battery, &sys, 0).as_deref(),
            Some("Pin: 80% — Còn khoảng 3g 20p")
        );
        assert_eq!(
            status_tooltip(Hit::Battery, &Status { battery_secs: None, ..sys.clone() }, 0).as_deref(),
            Some("Pin: 80% — Đang tính thời gian còn lại")
        );
        assert_eq!(
            status_tooltip(Hit::TrayOverflow, &sys, 4).as_deref(),
            Some("Ngăn thu gọn (4 biểu tượng)")
        );

        let muted_ac = Status {
            battery: Some((100, true)),
            battery_secs: None,
            volume: Some((0.5, true)),
            net: Net::None,
        };
        assert_eq!(volume_osd_text(&muted_ac).as_deref(), Some("Âm lượng: Tắt tiếng"));
        assert_eq!(
            status_tooltip(Hit::Battery, &muted_ac, 0).as_deref(),
            Some("Pin: 100% — Đang cắm sạc")
        );
    }

    #[test]
    fn clock_text_uses_compact_date_time_gap() {
        let mut cfg = Config::default();
        cfg.date_format = "ddd d MMM".into();
        cfg.time_format = "HH:mm".into();
        let text = clock_text(&cfg);
        assert!(text.contains("  "), "expected double-space separator in {text:?}");
        assert!(!text.contains("   "), "unexpected wide triple-space separator in {text:?}");
    }

    #[test]
    fn a_dragged_tray_icon_lands_before_the_icon_whose_middle_it_is_left_of() {
        let slots = [(3, 100.0, 124.0), (4, 125.0, 149.0), (5, 150.0, 174.0)];
        assert_eq!(tray_drop_gap(&slots, 90.0), Some(3));
        assert_eq!(tray_drop_gap(&slots, 111.0), Some(3));
        assert_eq!(tray_drop_gap(&slots, 113.0), Some(4));
        assert_eq!(tray_drop_gap(&slots, 170.0), Some(6));
        assert_eq!(tray_drop_gap(&slots, 400.0), Some(6));
        assert_eq!(tray_drop_gap(&[], 100.0), None);
        // dragging the icon at position 1 to the gap before 4 moves 2 and 3 left, and back again
        let room = |from, gap| (0..5).map(|q| tray_make_room(q, from, gap)).collect::<Vec<_>>();
        assert_eq!(room(1, 4), [0, 0, -1, -1, 0]);
        assert_eq!(room(3, 1), [0, 1, 1, 0, 0]);
        assert_eq!(room(2, 2), [0; 5]);
        assert_eq!(room(2, 3), [0; 5]);
        assert_eq!(room(0, 5), [0, -1, -1, -1, -1]);
        assert!(tray_drag_cancels(240.0, 56.0) && tray_drag_cancels(-200.0, 56.0) && !tray_drag_cancels(100.0, 56.0));
        // big icons get wider slots; the default size keeps the default slot
        assert_eq!(tray_slot_for(14.0), TRAY_SLOT);
        assert_eq!(tray_slot_for(22.0), 32.0);
    }

    #[test]
    fn tray_icons_that_do_not_fit_bring_the_overflow_chevron() {
        // Narrow bar, nothing configured for the drawer: the chevron still appears for the spill.
        let layout = layout_right_items(800.0, 1.0, 300.0, 110.0, true, TRAY_SLOT, 20, 0);
        assert!(layout.trays.len() < 20);
        assert!(layout.overflow.is_some());
        // Everything fits: no chevron.
        let roomy = layout_right_items(1920.0, 1.0, 200.0, 110.0, true, TRAY_SLOT, 2, 0);
        assert_eq!(roomy.trays.len(), 2);
        assert!(roomy.overflow.is_none());
    }

    #[test]
    fn right_layout_uses_uniform_pill_gaps_and_compact_rhythm() {
        let layout = layout_right_items(1920.0, 1.0, 200.0, 110.0, true, TRAY_SLOT, 2, 3);

        // Rightmost pill aligns cleanly to edge margin
        assert_eq!(layout.clock.1, 1920.0 - BAR_EDGE_PAD);

        // from the right as on macOS: clock, controls, Wi-Fi, battery, and then the tray
        let bat = layout.battery.expect("battery pill");
        let (ctl, net) = (layout.controls, layout.network);
        let ov = layout.overflow.expect("overflow pill");
        assert_eq!(layout.trays.len(), 2);

        // Every adjacent pill is separated by exactly PILL_GAP (no dead zones, no overlaps)
        assert_eq!(layout.clock.0 - ctl.1, PILL_GAP);
        assert_eq!(ctl.0 - net.1, PILL_GAP);
        assert_eq!(net.0 - bat.1, PILL_GAP);
        assert_eq!(bat.0 - layout.trays[0].2, PILL_GAP);
        assert_eq!(layout.trays[0].1 - layout.trays[1].2, PILL_GAP);
        assert_eq!(layout.trays[1].1 - ov.1, PILL_GAP);
        assert_eq!(layout.right_start, ov.0);

        let mid = |r: (f32, f32)| (r.0 + r.1) / 2.0;
        assert_eq!(mid((layout.trays[0].1, layout.trays[0].2)) - mid((layout.trays[1].1, layout.trays[1].2)), TRAY_SLOT + PILL_GAP);

        // The gaps one sees between battery, Wi-Fi, controls and clock are about the same
        let gaps = [
            (mid(net) - WIFI_W / 2.0) - (mid(bat) + BATTERY_W / 2.0),
            (mid(ctl) - CONTROLS_W / 2.0) - (mid(net) + WIFI_W / 2.0),
            (layout.clock.0 + TEXT_PILL_PAD) - (mid(ctl) + CONTROLS_W / 2.0),
        ];
        assert!(gaps.iter().all(|g| (13.5..=15.5).contains(g)), "{gaps:?}");

        // Without a battery the tray follows Wi-Fi
        let desktop = layout_right_items(1920.0, 1.0, 200.0, 110.0, false, TRAY_SLOT, 2, 3);
        assert_eq!(desktop.network.0 - desktop.trays[0].2, PILL_GAP);
    }

    #[test]
    fn title_debounce_runs_first_update_immediately_and_coalesces_bursts() {
        assert_eq!(title_debounce_wait_ms(None), 0);
        assert_eq!(title_debounce_wait_ms(Some(0)), TITLE_DEBOUNCE_MS);
        assert_eq!(title_debounce_wait_ms(Some(30)), TITLE_DEBOUNCE_MS - 30);
        assert_eq!(title_debounce_wait_ms(Some(TITLE_DEBOUNCE_MS as u128)), 0);
        assert_eq!(title_debounce_wait_ms(Some(500)), 0);
    }
}
