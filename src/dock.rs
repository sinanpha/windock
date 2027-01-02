//! The macOS-style dock at the bottom of the primary monitor.

use crate::i18n::{tr, trf};
use std::cell::RefCell;
use std::f32::consts::PI;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY, VK_LWIN, VK_SHIFT,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps::{self, IconSet, Launch, Pin};
use crate::attention;
use crate::browsers;
use crate::filedrop::{self, Hint};
use crate::config::{self, Config};
use crate::gfx::{self, Canvas};
use crate::endtask;
use crate::jumplist;
use crate::menu::{self, Anchor, Entry as MenuEntry};
use crate::preview;
use crate::util::{self, *};

const T_ANIM: usize = 1;
const T_REFRESH: usize = 2;
const T_TASKBAR: usize = 3;
const T_PROGRESS: usize = 4;
const T_REFRESH_DEBOUNCE: usize = 6;
/// Coalesces bursts of ABN_POSCHANGED (see `APPBAR_SETTLE_MS`).
const T_APPBAR: usize = 7;
/// Polls for a drag resting on a running app's icon (spring-loading, see `spring.rs`).
const T_SPRING: usize = 8;
/// Some time after Explorer restarted: reserve the Dock's screen space again (see `TaskbarCreated`).
const T_APPBAR_RENEW: usize = 9;
/// A new window's AppUserModelID is due to be read again (see `apps::next_recheck`).
const T_IDENTITY: usize = 10;
const REFRESH_DEBOUNCE_MS: u32 = 50;
const ATTN_SECS: f32 = 1.5;
/// 32 frames a second (see `util::FRAME_MS`): this may go on for long.
const PROGRESS_MS: u32 = 25;

struct Entry {
    key: String,
    name: String,
    /// The `pinned` config entry (.lnk / exe / shell: path) when this app is pinned.
    pin: Option<String>,
    launch: Option<Launch>,
    /// Executable of the app (pin target or the window's process), may be empty.
    exe: String,
    aumid: Option<String>,
    /// What its window said about the app, when that gave the name and icon.
    relaunch: Option<apps::Relaunch>,
    /// [`apps::identity_rev`] when the name and icon were taken.
    rev: u32,
    windows: Vec<HWND>,
    icon: Option<Rc<IconSet>>,
    /// Avoid retrying missing shell/window icons on every 4s refresh tick.
    icon_tried: bool,
    /// A running app being dragged into the pinned area: laid out with the pinned apps.
    ghost_pin: bool,
}

impl Entry {
    fn pinned(&self) -> bool {
        self.pin.is_some()
    }
    fn in_pinned_zone(&self) -> bool {
        self.pin.is_some() || self.ghost_pin
    }
}

/// Files dragged over the dock from another app.
struct FileDrag {
    /// Icon under the cursor.
    target: Option<usize>,
    /// Programs dropped between icons get pinned at this position among the pinned apps.
    pin_at: Option<usize>,
    /// Over the Recycle Bin: dropping moves the files there.
    on_trash: bool,
}

/// An icon being dragged to a new place (or out of the dock).
struct Drag {
    key: String,
    /// Client coordinates of the mouse-down and of the cursor now.
    start: (f32, f32),
    cursor: (f32, f32),
    active: bool,
    was_pinned: bool,
    /// Position among the running (unpinned) apps when the drag started.
    unpinned_rank: usize,
    /// Pinned icon dragged well above the dock: dropping it unpins it.
    remove: bool,
}

struct Dock {
    hwnd: HWND,
    /// The monitor this dock lives on, and whether it only shows that monitor's windows.
    hmon: windows::Win32::Graphics::Gdi::HMONITOR,
    device: String,
    own_windows_only: bool,
    canvas: Canvas,
    cfg: Config,
    /// `cfg.pinned` as last read from the file or written to it.
    saved_pins: Vec<String>,
    pins: Vec<Pin>,
    entries: Vec<Entry>,
    mon: RECT,
    scale: f32,
    // metrics (physical px)
    base: f32,
    maxs: f32,
    gap: f32,
    hpad: f32,
    bot_pad: f32,
    panel_h: f32,
    bottom_margin: f32,
    mag_room: f32,
    sep_w: f32,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    // interaction state
    hover: f32,
    hovering: bool,
    mouse_x: f32,
    hovered: Option<usize>,
    pressed: Option<usize>,
    bounce: Vec<(String, Instant)>,
    /// Current `T_ANIM` timer interval in ms (0 = stopped).
    anim_ms: u32,
    last_tick: Option<Instant>,
    last_render: Option<Instant>,
    tracking: bool,
    fg: HWND,
    hidden: bool,
    drag: Option<Drag>,
    /// Apps asking for attention (a window flashed): bounce a few times.
    attn_bounce: Vec<(String, Instant)>,
    /// Windows already asked to re-send their taskbar state (badges).
    notified: std::collections::HashSet<isize>,
    /// Files being dragged over the dock (from Explorer…).
    file_drag: Option<FileDrag>,
    spring: crate::spring::Spring,
    drag_watch: crate::spring::DragWatch,
    /// A drag from another app is under way (as of the last spring poll).
    other_drag: bool,
    /// Timer running for an "indeterminate" progress bar animation.
    progress_anim: bool,
    // last layout: (x, y, size) per entry, panel rect, separator x
    layout: Vec<(f32, f32, f32)>,
    panel: (f32, f32, f32, f32),
    sep_x: Option<f32>,
    /// Start button (x, y, size) in the last layout, and its hover / pressed state.
    start_rect: Option<(f32, f32, f32)>,
    start_hover: bool,
    /// Press origin + Start open/close intent captured on `WM_LBUTTONDOWN` (held under `SetCapture`).
    start_down: Option<(f32, f32, StartClickIntent)>,
    /// Recycle Bin (x, y, size), the separator before it, its state and icon.
    trash_rect: Option<(f32, f32, f32)>,
    trash_sep: Option<f32>,
    trash_hover: bool,
    trash_down: Option<(f32, f32)>,
    trash_full: Option<bool>,
    trash_icon: Option<Rc<IconSet>>,
    /// Show-desktop button (x, y, size), before the Recycle Bin after the same separator.
    desktop_rect: Option<(f32, f32, f32)>,
    desktop_hover: bool,
    desktop_down: Option<(f32, f32)>,
    desktop_icon: Option<Rc<IconSet>>,
    /// Deferred icon re-extraction flag set during live slider preview drags.
    icons_need_reload: bool,
}

thread_local! {
    /// One dock per monitor; the first one (primary monitor) is the hub that receives the
    /// app-wide messages (refresh, redraw, reload…) and applies them to all docks.
    static DOCKS: RefCell<Vec<Dock>> = const { RefCell::new(Vec::new()) };
    /// The dock whose window procedure is running (the target of `with`).
    static CURRENT: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    /// Active WinEvent hooks installed while the dock is running (unhooked on destroy).
    static HOOKS: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };
    /// The title-change hook, scoped to the foreground app's process (see `follow_foreground_names`).
    static NAME_HOOK: std::cell::Cell<(u32, isize)> = const { std::cell::Cell::new((0, 0)) };
    /// Timestamp of the last full `WM_APP_REFRESH` execution (for 50ms leading+trailing debounce).
    static LAST_REFRESH: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

static REFRESH_PENDING: AtomicBool = AtomicBool::new(false);
static FG_PENDING: AtomicBool = AtomicBool::new(false);
static REDRAW_PENDING: AtomicBool = AtomicBool::new(false);

/// Coalesced request to redraw all docks (used by high-frequency progress/attention updates).
pub fn request_redraw() {
    if !REDRAW_PENDING.swap(true, Ordering::AcqRel) {
        util::post(&DOCK_HWND, WM_APP_REDRAW);
    }
}

pub fn request_foreground() {
    if !FG_PENDING.swap(true, Ordering::AcqRel) {
        util::post(&DOCK_HWND, WM_APP_FOREGROUND);
    }
}

/// Run `f` on the current dock (the one handling a message, else the primary one).
/// Returns None if the state is busy (re-entrant call).
fn with<R>(f: impl FnOnce(&mut Dock) -> R) -> Option<R> {
    let cur = CURRENT.with(|c| c.get());
    DOCKS.with(|d| {
        let mut g = d.try_borrow_mut().ok()?;
        let i = g.iter().position(|x| x.hwnd.0 as isize == cur).unwrap_or(0);
        g.get_mut(i).map(f)
    })
}

/// Run `f` on every dock.
fn with_all(mut f: impl FnMut(&mut Dock)) {
    DOCKS.with(|d| {
        if let Ok(mut g) = d.try_borrow_mut() {
            for x in g.iter_mut() {
                f(x);
            }
        }
    });
}

/// Run `f` on the dock owning window `h`.
fn with_hwnd<R>(h: HWND, f: impl FnOnce(&mut Dock) -> R) -> Option<R> {
    let prev = CURRENT.with(|c| c.replace(h.0 as isize));
    let r = with(f);
    CURRENT.with(|c| c.set(prev));
    r
}

/// Makes `hwnd` the current dock while its window procedure runs.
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

/// Name, icon, whether it runs (1) and is in front (2), badge.
#[cfg(test)]
type SampleApp<'a> = (&'a str, Option<Rc<IconSet>>, u8, Option<tiny_skia::Pixmap>);

/// A dock without a window.
#[cfg(test)]
fn sample(cfg: &Config, m: &util::Monitor, apps: &[SampleApp]) -> Dock {
    let mut d = Dock::new(HWND::default(), m, cfg, false);
    for (i, (name, icon, runs, badge)) in apps.iter().enumerate() {
        let h = HWND((0x7000_0000 + i) as *mut _);
        attention::set_overlay(h, badge.clone());
        if *runs == 2 {
            d.fg = h;
        }
        d.entries.push(Entry {
            key: name.to_string(),
            name: name.to_string(),
            pin: Some(name.to_string()),
            launch: None,
            exe: String::new(),
            aumid: None,
            relaunch: None,
            rev: 0,
            windows: if *runs > 0 { vec![h] } else { vec![] },
            icon: icon.clone(),
            icon_tried: true,
            ghost_pin: false,
        });
    }
    d.trash_icon = crate::trash::icon(96, 256);
    d.desktop_icon = crate::apps::icon_for("shell:Desktop", 96, 256);
    d.update_metrics();
    d.compute_layout();
    d
}

/// The Dock with these apps (name, icon, how it runs: 0 not, 1 running, 2 in front; badge), with
/// the mouse `mouse` icons from its first app and magnified by `hover` (0 to 1). Also where the
/// preview and the menu of the app there end: the middle of their lower edge.
#[cfg(test)]
pub(crate) fn picture(cfg: &Config, m: &util::Monitor, apps: &[SampleApp], mouse: f32, hover: f32, label: bool) -> (tiny_skia::Pixmap, (f32, f32), (f32, f32)) {
    let mut d = sample(cfg, m, apps);
    let first = d.layout[0].0 + d.base / 2.0;
    d.mouse_x = first + mouse * (d.base + d.gap);
    d.hover = hover;
    d.hovering = label;
    d.compute_layout();
    d.hovered = (hover > 0.0).then(|| d.hit_x(d.mouse_x)).flatten();
    d.render();
    let x = d.hit_x(d.mouse_x).map_or(0.0, |i| d.layout[i].0 + d.layout[i].2 / 2.0);
    (d.canvas.picture(), (x, d.panel.1 - d.mag_room - 6.0 * d.scale), (x, d.panel.1 - 8.0 * d.scale))
}

impl Dock {
    fn new(hwnd: HWND, m: &util::Monitor, cfg: &Config, own_windows_only: bool) -> Self {
        let pins: Vec<Pin> = cfg.pinned.iter().map(|p| apps::resolve_pin(p)).collect();
        Self {
            hwnd,
            hmon: m.handle,
            device: m.device.clone(),
            own_windows_only,
            canvas: Canvas::default(),
            cfg: cfg.clone(),
            saved_pins: cfg.pinned.clone(),
            pins,
            entries: vec![],
            mon: m.rect,
            scale: m.scale,
            base: 48.0,
            maxs: 1.0,
            gap: 6.0,
            hpad: 8.0,
            bot_pad: 8.0,
            panel_h: 60.0,
            bottom_margin: 6.0,
            mag_room: 0.0,
            sep_w: 12.0,
            win_x: 0,
            win_y: 0,
            win_w: 10,
            win_h: 10,
            hover: 0.0,
            hovering: false,
            mouse_x: -10000.0,
            hovered: None,
            pressed: None,
            bounce: vec![],
            anim_ms: 0,
            last_tick: None,
            last_render: None,
            tracking: false,
            fg: HWND::default(),
            hidden: false,
            drag: None,
            attn_bounce: vec![],
            notified: Default::default(),
            file_drag: None,
            spring: Default::default(),
            drag_watch: Default::default(),
            other_drag: false,
            progress_anim: false,
            layout: vec![],
            panel: (0.0, 0.0, 0.0, 0.0),
            sep_x: None,
            start_rect: None,
            start_hover: false,
            start_down: None,
            trash_rect: None,
            trash_sep: None,
            trash_hover: false,
            trash_down: None,
            trash_full: None,
            trash_icon: None,
            desktop_rect: None,
            desktop_hover: false,
            desktop_down: None,
            desktop_icon: None,
            icons_need_reload: false,
        }
    }

    fn sep_index(&self) -> Option<usize> {
        let first_unpinned = self.entries.iter().position(|e| !e.in_pinned_zone())?;
        (first_unpinned > 0).then_some(first_unpinned)
    }

    fn update_metrics(&mut self) {
        let (mon, scale) = util::monitor_rect(self.hmon);
        self.mon = mon;
        self.scale = scale;
        let s = scale;
        self.base = (self.cfg.icon_size * s).round();
        self.maxs = self.cfg.magnification.clamp(1.0, 3.0);
        self.gap = (self.cfg.icon_gap.clamp(0.0, 40.0) * s).round();
        self.hpad = ((self.cfg.icon_gap + 4.0).clamp(14.0, 20.0) * s).round();
        let (top_pad, bot_pad, bottom_margin) = dock_vertical_pads(s);
        self.bot_pad = bot_pad;
        self.panel_h = self.base + top_pad + self.bot_pad;
        self.bottom_margin = bottom_margin;
        self.mag_room = (self.base * (self.maxs - 1.0)).ceil();
        self.sep_w = (12.0 * s).round();
        let label_room = (44.0 * s).round();
        let n = self.entries.len().max(1) as f32;
        let sep = if self.sep_index().is_some() { self.sep_w } else { 0.0 };
        let base_total = n * self.base + (n - 1.0) * self.gap + 2.0 * self.hpad + sep + self.start_slot() + self.trash_slot();
        let mon_w = mon.right - mon.left;
        let want = base_total + 3.2 * self.base * (self.maxs - 1.0) + dock_side_pad(self.maxs, s);
        self.win_w = (want.ceil() as i32).min(mon_w);
        self.win_h = (label_room + self.mag_room + self.panel_h + self.bottom_margin).ceil() as i32;
        self.win_x = mon.left + (mon_w - self.win_w) / 2;
        self.win_y = mon.bottom - self.win_h;
    }

    fn appbar_thickness(&self) -> i32 {
        dock_appbar_thickness(self.panel_h, self.bottom_margin, self.scale)
    }

    fn bounce_offset(&self, key: &str) -> f32 {
        let launch = self.bounce.iter().find(|(k, _)| k == key).map(|(_, t)| {
            let t = t.elapsed().as_secs_f32();
            let amp = self.base * 0.42 * (1.0 - t / 2.0).max(0.3);
            amp * (t * PI / 0.5).sin().abs()
        });
        // attention: three quick, high hops (like macOS when an app needs you)
        let attn = self.attn_bounce.iter().find(|(k, _)| k == key).map(|(_, t)| {
            let t = t.elapsed().as_secs_f32().min(ATTN_SECS);
            self.base * 0.5 * (t * PI / (ATTN_SECS / 3.0)).sin().abs()
        });
        launch.or(attn).unwrap_or(0.0)
    }

    fn compute_layout(&mut self) {
        let n = self.entries.len();
        let sep_i = self.sep_index();
        let unit = self.base + self.gap;
        let sep = if sep_i.is_some() { self.sep_w } else { 0.0 };
        let nf = n.max(1) as f32;
        let st = self.start_slot();
        let tr = self.trash_slot();
        let base_total = nf * self.base + (nf - 1.0) * self.gap + 2.0 * self.hpad + sep + st + tr;
        let mut centers = Vec::with_capacity(n);
        let mut x = (self.win_w as f32 - base_total) / 2.0 + self.hpad + st;
        for i in 0..n {
            if Some(i) == sep_i {
                x += self.sep_w;
            }
            centers.push(x + self.base / 2.0);
            x += unit;
        }
        let range = 3.0;
        let sizes: Vec<f32> = centers
            .iter()
            .map(|c| {
                let d = ((self.mouse_x - c) / unit).abs();
                let f = if d < range { (1.0 + (PI * d / range).cos()) / 2.0 } else { 0.0 };
                self.base * (1.0 + (self.maxs - 1.0) * self.hover * f)
            })
            .collect();
        let total = st + self.trash_slot() + if n == 0 {
            self.base + 2.0 * self.hpad
        } else {
            sizes.iter().sum::<f32>() + (nf - 1.0) * self.gap + 2.0 * self.hpad + sep
        };
        let left = (self.win_w as f32 - total) / 2.0;
        let panel_y = self.win_h as f32 - self.bottom_margin - self.panel_h;
        let icon_bottom = panel_y + self.panel_h - self.bot_pad;
        self.layout.clear();
        self.sep_x = None;
        self.start_rect = (st > 0.0).then(|| (left + self.hpad, icon_bottom - self.base, self.base));
        let mut x = left + self.hpad + st;
        for i in 0..n {
            if Some(i) == sep_i {
                let prev_end = x - self.gap;
                self.sep_x = Some(((prev_end + x + self.sep_w) / 2.0).round());
                x += self.sep_w;
            }
            let size = sizes[i];
            let y = icon_bottom - size - self.bounce_offset(&self.entries[i].key);
            self.layout.push((x, y, size));
            x += size + self.gap;
        }
        self.trash_rect = None;
        self.trash_sep = None;
        self.desktop_rect = None;
        if self.cfg.trash_button || self.cfg.desktop_button {
            let prev_end = x - self.gap;
            self.trash_sep = Some(((prev_end + x + self.sep_w) / 2.0).round());
            x += self.sep_w;
            if self.cfg.desktop_button {
                self.desktop_rect = Some((x, icon_bottom - self.base, self.base));
                x += self.base + self.gap;
            }
            if self.cfg.trash_button {
                self.trash_rect = Some((x, icon_bottom - self.base, self.base));
            }
        }
        self.panel = (left, panel_y, total, self.panel_h);
    }

    /// Width taken by the Start button (with its gap), 0 when it is off.
    fn start_slot(&self) -> f32 {
        if self.cfg.start_button { self.base + self.gap } else { 0.0 }
    }

    /// Width taken by the buttons at the end (gap, separator, Show desktop and / or Recycle
    /// Bin), 0 when both are off.
    fn trash_slot(&self) -> f32 {
        tail_slot_width(self.cfg.desktop_button, self.cfg.trash_button, self.base, self.gap, self.sep_w)
    }

    fn hit_desktop(&self, x: f32) -> bool {
        let half = self.gap / 2.0;
        let right_edge = self.panel.0 + self.panel.2;
        self.desktop_rect
            .map(|(dx, _, sz)| {
                // the last button on the Dock reaches its right edge, as the bin does
                let right = if self.trash_rect.is_some() { dx + sz + half } else { right_edge.max(dx + sz + half) };
                x >= dx - half && x < right
            })
            .unwrap_or(false)
    }

    fn hit_trash(&self, x: f32) -> bool {
        let half = self.gap / 2.0;
        let right_edge = self.panel.0 + self.panel.2;
        self.trash_rect
            .map(|(tx, _, sz)| x >= tx - half && x <= right_edge.max(tx + sz + half))
            .unwrap_or(false)
    }

    fn icon_px(&self) -> (i32, i32) {
        let icon_scale = self.cfg.icon_scale.clamp(0.65, 1.0);
        let small = (self.base * icon_scale).round().max(12.0) as i32;
        let large = (self.base * self.maxs * icon_scale).round().max(small as f32) as i32;
        (small, large)
    }

    fn invalidate_icons(&mut self) {
        for e in &mut self.entries {
            e.icon = None;
            e.icon_tried = false;
        }
        self.trash_icon = None;
        self.desktop_icon = None;
    }

    /// Re-read whether the bin is empty and fetch the matching icon when that changed.
    fn refresh_trash(&mut self) -> bool {
        if !self.cfg.trash_button {
            return false;
        }
        crate::trash::start_watch();
        let full = crate::trash::cached_full().unwrap_or(false);
        if self.trash_full == Some(full) && self.trash_icon.is_some() {
            return false;
        }
        self.trash_full = Some(full);
        let (small, large) = self.icon_px();
        self.trash_icon = crate::trash::icon(small, large);
        true
    }

    /// Fetch the Show-desktop button's icon (the Desktop folder's) when it is missing.
    fn refresh_desktop_icon(&mut self) -> bool {
        if !self.cfg.desktop_button || self.desktop_icon.is_some() {
            return false;
        }
        let (small, large) = self.icon_px();
        self.desktop_icon = crate::apps::icon_for("shell:Desktop", small, large);
        self.desktop_icon.is_some()
    }

    fn hit_start(&self, x: f32) -> bool {
        let half = self.gap / 2.0;
        let left_edge = self.panel.0;
        self.start_rect
            .map(|(sx, _, sz)| x >= left_edge.min(sx - half) && x < sx + sz + half)
            .unwrap_or(false)
    }

    fn hit_x(&self, x: f32) -> Option<usize> {
        let half = self.gap / 2.0;
        self.layout.iter().position(|&(ix, _, sz)| x >= ix - half && x < ix + sz + half)
    }

    fn render(&mut self) {
        if self.hidden {
            return;
        }
        self.compute_layout();
        let s = self.scale;
        let (w, h) = (self.win_w, self.win_h);
        let (px, py, pw, ph) = self.panel;
        let pin_mark = self.file_drag.as_ref().and_then(|f| f.pin_at).map(|_| self.pin_slot(self.mouse_x).1);
        let Some(mut pm) = self.canvas.begin(w, h) else { return };
        let pm = &mut pm;

        // Nearly invisible hit areas: keep the mouse "inside" while icons are magnified
        // and make the strip under the dock (screen edge) clickable.
        if self.hover > 0.01 || self.hovering {
            gfx::fill_rect(pm, px, py - self.mag_room, pw, self.mag_room, [0, 0, 0, 1]);
        }
        gfx::fill_rect(pm, px, py + ph, pw, h as f32 - (py + ph), [0, 0, 0, 1]);

        // Panel
        let radius = (self.panel_h * 0.30).clamp(10.0 * s, 16.0 * s).round();
        if let Some(path) = gfx::rounded_rect(px + 0.5, py + 0.5, pw - 1.0, ph - 1.0, radius) {
            gfx::fill_path(pm, &path, [28, 28, 32, self.cfg.dock_opacity]);
            gfx::stroke_path(pm, &path, [255, 255, 255, 48], 1.0 * s.max(1.0));
        }
        if let Some(sx) = self.sep_x {
            let pad = 8.0 * s;
            gfx::fill_rect(pm, sx, py + pad, (1.0 * s).max(1.0), ph - 2.0 * pad, [255, 255, 255, 70]);
        }
        let icon_scale = self.cfg.icon_scale.clamp(0.65, 1.0);
        if let Some((sx, sy, sz)) = self.start_rect {
            let pressed = self.start_down.is_some();
            if self.start_hover || pressed {
                let (px_pad, py_pad) = (3.5 * s, 3.0 * s);
                let a = if pressed { 26 } else { 40 };
                gfx::fill_rrect(pm, sx - px_pad, sy - py_pad, sz + 2.0 * px_pad, sz + 2.0 * py_pad, 8.0 * s, [255, 255, 255, a]);
            }
            draw_start_logo(pm, sx, sy, sz, icon_scale);
        }
        if let Some(tsx) = self.trash_sep {
            let pad = 8.0 * s;
            gfx::fill_rect(pm, tsx, py + pad, (1.0 * s).max(1.0), ph - 2.0 * pad, [255, 255, 255, 70]);
        }
        if let Some((dx, dy, dsz)) = self.desktop_rect {
            let pressed = self.desktop_down.is_some();
            if self.desktop_hover || pressed {
                let (px_pad, py_pad) = (3.5 * s, 3.0 * s);
                let a = if pressed { 26 } else { 40 };
                gfx::fill_rrect(pm, dx - px_pad, dy - py_pad, dsz + 2.0 * px_pad, dsz + 2.0 * py_pad, 8.0 * s, [255, 255, 255, a]);
            }
            if let Some(set) = &self.desktop_icon {
                let (rx, ry, rsz) = icon_draw_rect(dx, dy, dsz, icon_scale);
                gfx::draw_image(pm, set.best_for(rsz), rx, ry, rsz, 1.0);
            }
        }
        if let Some((tx, ty, tsz)) = self.trash_rect {
            let target = self.file_drag.as_ref().map(|f| f.on_trash).unwrap_or(false);
            let pressed = self.trash_down.is_some();
            if self.trash_hover || pressed || target {
                let (px_pad, py_pad) = (3.5 * s, 3.0 * s);
                let a = if pressed { 26 } else { 40 };
                gfx::fill_rrect(pm, tx - px_pad, ty - py_pad, tsz + 2.0 * px_pad, tsz + 2.0 * py_pad, 8.0 * s, [255, 255, 255, a]);
            }
            if let Some(set) = &self.trash_icon {
                let (rx, ry, rsz) = icon_draw_rect(tx, ty, tsz, icon_scale);
                gfx::draw_image(pm, set.best_for(rsz), rx, ry, rsz, 1.0);
            }
        }

        // Files dragged over the dock: light up the target icon, or mark where a program would be pinned
        if let Some(fd) = &self.file_drag {
            if let Some(&(ix, iy, sz)) = fd.target.and_then(|i| self.layout.get(i)) {
                let pad = 5.0 * s;
                gfx::fill_rrect(pm, ix - pad, iy - pad, sz + 2.0 * pad, sz + 2.0 * pad, sz * 0.26, [255, 255, 255, 60]);
            }
            if let Some(x) = pin_mark {
                gfx::fill_rrect(pm, x - 1.5 * s, py + 8.0 * s, 3.0 * s, ph - 16.0 * s, 1.5 * s, [76, 194, 255, 255]);
            }
        }

        // Icons (the one being dragged is drawn last, under the cursor)
        let dragging = self.drag.as_ref().filter(|d| d.active).map(|d| (d.key.clone(), d.cursor, d.remove));
        let mut dragged: Option<(usize, f32, f32, f32)> = None;
        let mut any_indeterminate = false;
        for (i, e) in self.entries.iter().enumerate() {
            let (ix, iy, sz) = self.layout[i];
            if let Some((key, (cx, cy), _)) = &dragging {
                if *key == e.key {
                    let dx = (cx - sz / 2.0).clamp(0.0, (w as f32 - sz).max(0.0));
                    let dy = (cy - sz / 2.0).min(iy).max(0.0);
                    dragged = Some((i, dx, dy, sz));
                    continue;
                }
            }
            if self.maxs <= 1.001 && dragging.is_none() && (self.hovered == Some(i) || self.pressed == Some(i)) {
                // no magnification: light up the icon's slot, like the Windows 11 taskbar
                let (px_pad, py_pad) = (3.5 * s, 3.0 * s);
                let a = if self.pressed == Some(i) { 26 } else { 40 };
                gfx::fill_rrect(pm, ix - px_pad, iy - py_pad, sz + 2.0 * px_pad, sz + 2.0 * py_pad, 8.0 * s, [255, 255, 255, a]);
            }
            let opacity = if self.pressed == Some(i) { 0.6 } else { 1.0 };
            let (rx, ry, rsz) = icon_draw_rect(ix, iy, sz, icon_scale);
            draw_icon(pm, e, rx, ry, rsz, opacity);
            if !e.windows.is_empty() {
                let active = e.windows.contains(&self.fg);
                let cx = ix + sz / 2.0;
                let cy = py + ph - self.bot_pad / 2.0;
                let (iw, ih, c) = if attention::is_flashing(&e.windows) {
                    // the app wants you (new message…): orange pill, like a flashing taskbar button
                    (10.0 * s, 2.8 * s, [255, 159, 10, 255])
                } else if active {
                    (10.0 * s, 2.6 * s, [255, 255, 255, 240])
                } else {
                    (4.6 * s, 2.4 * s, [255, 255, 255, 160])
                };
                gfx::fill_rrect(pm, cx - iw / 2.0, cy - ih / 2.0, iw, ih, ih / 2.0, c);
                if let Some(p) = attention::progress_for(&e.windows) {
                    any_indeterminate |= p.state == attention::TBPF_INDETERMINATE;
                    draw_progress(pm, p, rx, ry, rsz, s);
                }
                if let Some(badge) = attention::overlay_for(&e.windows) {
                    draw_badge(pm, &badge, rx, ry, rsz, s);
                }
            }
        }
        if let (Some((i, dx, dy, sz)), Some((_, _, remove))) = (dragged, &dragging) {
            let (rx, ry, rsz) = icon_draw_rect(dx, dy, sz, icon_scale);
            draw_icon(pm, &self.entries[i], rx, ry, rsz, if *remove { 0.45 } else { 0.9 });
            if *remove {
                draw_label(pm, s, w, dx + sz / 2.0, dy, tr("Bỏ khỏi Dock"));
            }
        }

        // Label above the hovered icon (the live preview shows names itself)
        let show_label = self.hovering && (self.hover > 0.5 || self.maxs <= 1.001) && dragging.is_none() && !preview::is_visible();
        if show_label && self.trash_hover {
            if let Some((tx, ty, tsz)) = self.trash_rect {
                draw_label(pm, s, w, tx + tsz / 2.0, ty, tr("Thùng rác"));
            }
        }
        if show_label && self.desktop_hover {
            if let Some((dx, dy, dsz)) = self.desktop_rect {
                draw_label(pm, s, w, dx + dsz / 2.0, dy, tr("Màn hình nền"));
            }
        }
        if show_label && self.start_hover {
            if let Some((sx, sy, sz)) = self.start_rect {
                draw_label(pm, s, w, sx + sz / 2.0, sy, "Start");
            }
        }
        if let (true, Some(i)) = (show_label, self.hovered) {
            if let (Some(e), Some(&(ix, iy, sz))) = (self.entries.get(i), self.layout.get(i)) {
                draw_label(pm, s, w, ix + sz / 2.0, iy, &e.name);
            }
        }

        if any_indeterminate != self.progress_anim {
            self.progress_anim = any_indeterminate;
            unsafe {
                if any_indeterminate {
                    SetTimer(Some(self.hwnd), T_PROGRESS, PROGRESS_MS, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), T_PROGRESS);
                }
            }
        }
        self.canvas.present(self.hwnd, self.win_x, self.win_y);
        self.last_render = Some(Instant::now());
    }

    fn preview_target(&self, i: usize) -> Option<preview::Target> {
        let e = self.entries.get(i)?;
        if e.windows.is_empty() {
            return None;
        }
        let &(ix, _, sz) = self.layout.get(i)?;
        let top = self.panel.1 - self.mag_room;
        Some(preview::Target {
            key: e.key.clone(),
            windows: e.windows.clone(),
            icon: e.icon.clone(),
            anchor_x: self.win_x + (ix + sz / 2.0).round() as i32,
            bottom: self.win_y + (top - 6.0 * self.scale).round() as i32,
            scale: self.scale,
        })
    }

    /// Tell the preview popup which app (if any) the mouse is over.
    fn update_preview(&self) {
        if previews_shown(self.cfg.window_previews, self.drag.is_some(), self.file_drag.is_some(), self.other_drag) {
            if let Some(t) = self.hovered.and_then(|i| self.preview_target(i)) {
                preview::hover(t);
                return;
            }
        }
        preview::unhover();
    }

    // ------------------------------------------------------------ files dropped from other apps

    /// Where (among the pinned apps) a program dropped at client x would be pinned,
    /// and the x of the insertion mark.
    fn pin_slot(&self, x: f32) -> (usize, f32) {
        let pinned: Vec<usize> = (0..self.entries.len()).filter(|&j| self.entries[j].pinned()).collect();
        let k = pinned.iter().filter(|&&j| self.layout[j].0 + self.layout[j].2 / 2.0 < x).count();
        let mark = match (k, pinned.first()) {
            (0, Some(&j)) => self.layout[j].0 - self.gap / 2.0,
            (0, None) => self.panel.0 + self.hpad / 2.0,
            (k, _) => {
                let j = pinned[k - 1];
                self.layout[j].0 + self.layout[j].2 + self.gap / 2.0
            }
        };
        (k, mark)
    }

    fn file_drag_over(&mut self, sx: i32, files: &[String]) -> Hint {
        self.ensure_anim();
        preview::hide_hover();
        let x = (sx - self.win_x) as f32;
        let hit = if files.is_empty() { None } else { self.hit_x(x) };
        let on_trash = !files.is_empty() && self.hit_trash(x);
        // nothing is dropped on the Show-desktop button (pinning there would land far from it)
        let pin_at = (hit.is_none() && !self.hit_desktop(x) && filedrop::pinnable(files)).then(|| self.pin_slot(x).0);
        let hint = if on_trash {
            Hint::Trash
        } else {
            match hit.and_then(|i| self.entries.get(i)) {
            Some(e) if is_explorer(e) => Hint::OpenLocation,
            Some(e) if e.launch.is_some() => Hint::OpenWith(e.name.clone()),
            Some(_) => Hint::None,
            None if pin_at.is_some() => Hint::Pin,
            None => Hint::None,
            }
        };
        let fd = self.file_drag.get_or_insert(FileDrag { target: None, pin_at: None, on_trash: false });
        let target_changed = fd.target != hit;
        if target_changed {
            fd.target = hit;
        }
        let changed = target_changed || fd.pin_at != pin_at || fd.on_trash != on_trash;
        fd.pin_at = pin_at;
        fd.on_trash = on_trash;
        if changed {
            self.render();
        }
        hint
    }

    /// Updates and returns `other_drag` (read by `update_preview` between polls).
    fn dragging_from_other_app(&mut self) -> bool {
        let down = util::any_mouse_button_down();
        let drag = self.drag_watch.update(down, down && util::drag_capture());
        self.other_drag = drag_from_other_app(drag, self.pressed.is_some(), self.drag.is_some());
        self.other_drag
    }

    /// Spring-loading poll (`T_SPRING`): a drag from another app resting on a running app's
    /// icon brings its window up so the drag can be dropped into it, like the taskbar.
    /// Runs ten times a second, so with no button held it only reads the button state.
    fn spring_poll(&mut self, now_ms: u64) {
        let dragging = self.dragging_from_other_app();
        if !dragging {
            self.spring.poll(now_ms, false, None);
            return;
        }
        let p = cursor_pos();
        let (px, py, pw, _) = self.panel;
        let (x, y) = ((p.x - self.win_x) as f32, (p.y - self.win_y) as f32);
        let on_dock = !self.hidden && x >= px && x <= px + pw && y >= py - self.mag_room && y <= self.win_h as f32;
        let over = if on_dock { self.hit_x(x).filter(|&i| self.entries.get(i).is_some_and(|e| !e.windows.is_empty())) } else { None };
        if on_dock {
            self.ensure_anim(); // hover magnification and labels follow the drag
            preview::hide_hover();
        }
        let Some(i) = self.spring.poll(now_ms, true, over) else { return };
        let Some(e) = self.entries.get(i) else { return };
        match spring_action(e.windows.len(), self.cfg.window_previews) {
            // the app's window the user last had in front, not whichever was enumerated first
            SpringAct::Raise => {
                if let Some(h) = util::frontmost(util::z_order(), &e.windows) {
                    util::focus_window(h);
                }
            }
            SpringAct::Pick => {
                if let Some(t) = self.preview_target(i) {
                    preview::show_for_drag(t);
                }
            }
        }
    }

    // ------------------------------------------------------------ drag & drop

    fn start_drag(&mut self, i: usize, x: f32, y: f32) {
        let Some(e) = self.entries.get(i) else { return };
        let npinned = self.entries.iter().filter(|e| e.pinned()).count();
        self.drag = Some(Drag {
            key: e.key.clone(),
            start: (x, y),
            cursor: (x, y),
            active: false,
            was_pinned: e.pinned(),
            unpinned_rank: i.saturating_sub(npinned),
            remove: false,
        });
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    /// Follow the cursor: activate after a small move, then move the icon to its new slot.
    fn drag_update(&mut self, x: f32, y: f32) -> bool {
        let threshold = 6.0 * self.scale;
        let Some(dr) = self.drag.as_mut() else { return false };
        dr.cursor = (x, y);
        if !dr.active {
            if (x - dr.start.0).abs() < threshold && (y - dr.start.1).abs() < threshold {
                return false;
            }
            let draggable = self.entries.iter().any(|e| e.key == dr.key && (e.pinned() || e.launch.is_some()));
            if !draggable {
                return false;
            }
            dr.active = true;
            self.pressed = None;
            preview::hide();
        }
        let (key, was_pinned, rank) = (dr.key.clone(), dr.was_pinned, dr.unpinned_rank);
        let Some(cur) = self.entries.iter().position(|e| e.key == key) else { return true };
        let remove = was_pinned && y < self.panel.1 - self.mag_room - self.base * 0.3;
        // Other icons of the pinned area, with their centres as if the dragged icon's slot
        // were closed up. Comparing against these (not the live ones) avoids flip-flopping:
        // the icon moves one slot when the cursor passes half a slot past a neighbour.
        let slot_w = self.layout.get(cur).map(|l| l.2).unwrap_or(self.base) + self.gap;
        let pinned_centers: Vec<f32> = (0..self.entries.len())
            .filter(|&j| j != cur && self.entries[j].pinned())
            .map(|j| {
                let c = self.layout[j].0 + self.layout[j].2 / 2.0;
                (if j > cur { c - slot_w } else { c }) + slot_w / 2.0
            })
            .collect();
        let zone_edge = (0..self.entries.len())
            .filter(|&j| j != cur && self.entries[j].pinned())
            .last()
            .map(|j| self.layout[j].0 + self.layout[j].2 + self.gap / 2.0 + self.sep_w / 2.0)
            .unwrap_or(self.panel.0 + self.hpad + self.base / 2.0);
        let sep_before = self.sep_index().is_some();
        let mut e = self.entries.remove(cur);
        if was_pinned || x < zone_edge {
            e.ghost_pin = !was_pinned;
            let k = pinned_centers.iter().filter(|&&c| c < x).count();
            self.entries.insert(k, e);
        } else {
            e.ghost_pin = false;
            let npinned = self.entries.iter().filter(|e| e.pinned()).count();
            let idx = (npinned + rank).min(self.entries.len());
            self.entries.insert(idx, e);
        }
        if let Some(dr) = self.drag.as_mut() {
            dr.remove = remove;
        }
        if self.sep_index().is_some() != sep_before {
            self.update_metrics();
        }
        true
    }

    /// Mouse released. Returns Some(true) when a drag was completed (not a click).
    fn end_drag(&mut self) -> Option<bool> {
        let dr = self.drag.take()?;
        unsafe {
            let _ = ReleaseCapture();
        }
        if !dr.active {
            return Some(false);
        }
        if dr.remove {
            if let Some(pin) = self.entries.iter().find(|e| e.key == dr.key).and_then(|e| e.pin.clone()) {
                self.cfg.pinned.retain(|p| !p.eq_ignore_ascii_case(&pin));
                self.pins.retain(|p| !p.path.eq_ignore_ascii_case(&pin));
                browsers::delete_own_shortcut(&pin);
            }
        } else {
            let mut cfg_pins = vec![];
            let mut pins = vec![];
            for e in &self.entries {
                let path = if let Some(p) = &e.pin {
                    p.clone()
                } else if e.ghost_pin {
                    match pin_path_for(e) {
                        Some(p) => p,
                        None => continue,
                    }
                } else {
                    continue;
                };
                if cfg_pins.iter().any(|p: &String| p.eq_ignore_ascii_case(&path)) {
                    continue;
                }
                let pin = self.pins.iter().find(|p| p.path.eq_ignore_ascii_case(&path)).cloned();
                pins.push(pin.unwrap_or_else(|| apps::resolve_pin(&path)));
                cfg_pins.push(path);
            }
            self.cfg.pinned = cfg_pins;
            self.pins = pins;
        }
        for e in &mut self.entries {
            e.ghost_pin = false;
        }
        self.pins_changed();
        Some(true)
    }

    /// Capture lost mid-drag (e.g. Alt+Tab): put everything back.
    fn cancel_drag(&mut self) {
        if let Some(dr) = self.drag.take() {
            if dr.active {
                for e in &mut self.entries {
                    e.ghost_pin = false;
                }
                // rebuild from the unchanged pins
                self.entries.sort_by_key(|e| !e.pinned());
                self.refresh();
                self.update_metrics();
                self.render();
            }
        }
    }

    fn set_anim_rate(&mut self, ms: u32) {
        if self.anim_ms == ms {
            return;
        }
        self.anim_ms = ms;
        unsafe {
            if ms == 0 {
                let _ = KillTimer(Some(self.hwnd), T_ANIM);
                self.last_tick = None;
            } else {
                SetTimer(Some(self.hwnd), T_ANIM, ms, None);
            }
        }
    }

    fn ensure_anim(&mut self) {
        self.set_anim_rate(util::FRAME_MS);
    }

    /// One animation frame. Returns desired next timer interval in ms (0 = stop timer).
    fn tick(&mut self) -> u32 {
        static FAKE_CURSOR: std::sync::OnceLock<Option<POINT>> = std::sync::OnceLock::new();
        let fake = *FAKE_CURSOR.get_or_init(|| {
            let s = std::env::var("GLASSPIER_FAKE_CURSOR").ok()?;
            let (a, b) = s.split_once(',')?;
            Some(POINT { x: a.trim().parse().ok()?, y: b.trim().parse().ok()? })
        });
        let p = fake.unwrap_or_else(cursor_pos);
        let x = (p.x - self.win_x) as f32;
        let y = (p.y - self.win_y) as f32;
        let (px, py, pw, _) = self.panel;
        let top = if self.hovering { py - self.mag_room } else { py };
        let dragging = self.drag.as_ref().map(|d| d.active).unwrap_or(false);
        let inside = dragging
            || (!self.hidden && x >= px && x <= px + pw && y >= top && y <= self.win_h as f32 && p.x >= self.mon.left);
        let mag_on = self.maxs > 1.001;
        let target = if inside && mag_on { 1.0 } else { 0.0 };
        let prev = (self.hover, self.mouse_x, self.hovered, self.hovering);
        let moved = if self.drag.is_some() { self.drag_update(x, y) } else { false };
        let dt = self.last_tick.map(|t| t.elapsed().as_secs_f32().clamp(0.001, 0.05)).unwrap_or(0.016);
        self.last_tick = Some(Instant::now());
        self.hovering = inside;
        if (target - self.hover).abs() > 0.0 {
            let alpha = 1.0 - (-20.0 * dt).exp();
            self.hover += (target - self.hover) * alpha;
            if (target - self.hover).abs() < 0.01 {
                self.hover = target;
            }
        }
        if inside {
            self.mouse_x = x;
        }
        self.hovered = if inside { self.hit_x(x) } else { None };
        let start_was = self.start_hover;
        self.start_hover = inside && self.hit_start(x);
        let trash_was = self.trash_hover;
        self.trash_hover = inside && self.hit_trash(x);
        let desktop_was = self.desktop_hover;
        self.desktop_hover = inside && self.hit_desktop(x);
        // Stop bouncing right after the first hop once the app window appears, or after 1.5s max.
        let entries = &self.entries;
        let had_bounce = !self.bounce.is_empty() || !self.attn_bounce.is_empty();
        self.bounce.retain(|(k, t)| {
            let el = t.elapsed().as_secs_f32();
            let running = entries.iter().any(|e| &e.key == k && !e.windows.is_empty());
            should_keep_bounce(el, running)
        });
        self.attn_bounce.retain(|(_, t)| t.elapsed().as_secs_f32() < ATTN_SECS);
        if self.hovered != prev.2 {
            self.update_preview();
        }
        let cursor_changed = if mag_on {
            prev != (self.hover, self.mouse_x, self.hovered, self.hovering)
        } else {
            (prev.0, prev.2, prev.3) != (self.hover, self.hovered, self.hovering)
        };
        let changed = moved
            || start_was != self.start_hover
            || trash_was != self.trash_hover
            || desktop_was != self.desktop_hover
            || cursor_changed
            || had_bounce
            || !self.bounce.is_empty()
            || !self.attn_bounce.is_empty();
        if changed {
            self.render();
        }
        // Once hover settles at target (0 or 1) and nothing bounces, stop the timer (0 Hz idle CPU).
        let hover_animating = (target - self.hover).abs() > 0.0;
        let bouncing = !self.bounce.is_empty() || !self.attn_bounce.is_empty();
        let next_ms = if hover_animating || bouncing || self.drag.is_some() || self.file_drag.is_some() { util::FRAME_MS } else { 0 };
        if next_ms == 0 {
            self.last_tick = None;
        }
        next_ms
    }

    /// Re-enumerate windows and rebuild the entry list. Returns true when something changed.
    fn refresh(&mut self) -> bool {
        let wins = apps::list_windows();
        let changed = self.refresh_with(&wins);
        attention::prune();
        changed
    }

    fn refresh_with(&mut self, all_wins: &[HWND]) -> bool {
        if self.drag.as_ref().map(|d| d.active).unwrap_or(false) {
            return false; // entries are being reordered by hand
        }
        let mut wins = all_wins.to_vec();
        if self.own_windows_only {
            // one dock per monitor: only the windows on this one
            wins.retain(|&h| util::monitor_of_window(h) == self.hmon);
        }
        let (small, large) = self.icon_px();
        // Before the Dock is first shown, extract icons right away (the Dock appears complete);
        // after that, a new app's icon is extracted on the icon thread so the UI never stalls.
        let async_icons = self.last_render.is_some();
        let mut entries: Vec<Entry> = self
            .pins
            .iter()
            .map(|p| Entry {
                key: p.key.clone(),
                name: p.name.clone(),
                pin: Some(p.path.clone()),
                launch: Some(Launch::path(&p.path)),
                exe: p.target.clone().unwrap_or_default(),
                aumid: p.aumid.clone(),
                relaunch: None,
                rev: 0,
                windows: vec![],
                icon: None,
                icon_tried: false,
                ghost_pin: false,
            })
            .collect();
        let npins = entries.len();
        for h in wins {
            let m = apps::window_meta(h);
            let pi = self
                .pins
                .iter()
                .position(|p| p.matches_aumid(&m))
                .or_else(|| self.pins.iter().position(|p| p.matches_exe(&m)))
                .or_else(|| self.pins.iter().position(|p| p.matches_exe_name(&m)));
            if let Some(i) = pi {
                entries[i].windows.push(h);
                continue;
            }
            if !self.cfg.show_running {
                continue;
            }
            let key = apps::app_key(&m);
            if let Some(e) = entries[npins..].iter_mut().find(|e| e.key == key) {
                e.windows.push(h);
                continue;
            }
            // reuse what we already know about this app
            let relaunch = apps::relaunch_of(&m).cloned();
            let rev = apps::identity_rev(&key);
            let old = self.entries.iter().find(|e| e.key == key && e.relaunch == relaunch && e.rev == rev);
            let (name, launch, icon, icon_tried) = match old {
                // (an icon dropped by `invalidate_icons` is not "tried": fetch it again below)
                Some(o) if o.icon.is_some() || o.icon_tried => (o.name.clone(), o.launch.clone(), o.icon.clone(), o.icon_tried),
                _ => {
                    let launch = apps::launch_for(&m);
                    let sources = [apps::icon_source(&m, launch.as_ref()), (!m.exe.is_empty()).then(|| m.exe.clone())];
                    // an app run by another program (pythonw.exe): only its window has its icon
                    let mut icon = (m.hosted.is_some() && launch.is_none()).then(|| apps::icon_for_window(h)).flatten();
                    let mut pending = false;
                    for src in sources.iter().flatten() {
                        if icon.is_some() {
                            break;
                        }
                        if async_icons {
                            match apps::icon_for_async(src, small, large) {
                                apps::IconLookup::Ready(set) => icon = Some(set),
                                apps::IconLookup::Pending => pending = true,
                                apps::IconLookup::Missing => continue,
                            }
                        } else {
                            icon = apps::icon_for(src, small, large);
                            if icon.is_none() {
                                continue;
                            }
                        }
                        break;
                    }
                    if pending {
                        // The icon is being extracted off the UI thread: the app joins the Dock
                        // when it is ready (WM_APP_ICONS), without a letter placeholder first.
                        continue;
                    }
                    let icon = icon.or_else(|| apps::icon_for_window(h));
                    (apps::app_name(&m), launch, icon, true)
                }
            };
            entries.push(Entry {
                key,
                name,
                pin: None,
                launch,
                exe: m.exe.clone(),
                aumid: m.aumid.clone(),
                relaunch,
                rev,
                windows: vec![h],
                icon,
                icon_tried,
                ghost_pin: false,
            });
        }
        // Keep unpinned apps in a stable order (order of first appearance).
        let old_order: Vec<String> = self.entries.iter().filter(|e| !e.pinned()).map(|e| e.key.clone()).collect();
        let (pinned, mut unpinned): (Vec<Entry>, Vec<Entry>) = entries.into_iter().partition(|e| e.pinned());
        unpinned.sort_by_key(|e| old_order.iter().position(|k| k == &e.key).unwrap_or(usize::MAX));
        let mut entries = pinned;
        entries.extend(unpinned);
        for (i, e) in entries.iter_mut().enumerate() {
            if e.pinned() {
                if e.exe.is_empty() {
                    if let Some(&h) = e.windows.first() {
                        e.exe = apps::window_meta(h).exe;
                    }
                }
                let prev = self.entries.iter().find(|o| o.key == e.key);
                let prev_icon = prev.and_then(|o| o.icon.clone());
                let prev_tried = prev.map(|o| o.icon_tried).unwrap_or(false);
                if prev_icon.is_some() {
                    e.icon = prev_icon;
                    e.icon_tried = true;
                } else if !prev_tried {
                    e.icon = apps::icon_for(&self.pins[i].path, small, large)
                        .or_else(|| e.windows.first().and_then(|&h| apps::icon_for_window(h)));
                    // Only mark exhausted once we've either loaded an icon or had a running window to try.
                    e.icon_tried = e.icon.is_some() || !e.windows.is_empty();
                } else {
                    e.icon_tried = true;
                }
            }
        }
        let structure_changed = entries.len() != self.entries.len()
            || entries.iter().zip(&self.entries).any(|(a, b)| a.key != b.key);
        let changed = structure_changed
            || entries.iter().zip(&self.entries).any(|(a, b)| a.windows != b.windows || a.relaunch != b.relaunch || a.rev != b.rev);
        for e in &entries {
            if let (Some(icon), true) = (&e.icon, self.entries.iter().any(|o| o.key == e.key && o.rev != e.rev)) {
                preview::icon_changed(&e.key, icon);
            }
        }
        self.entries = entries;
        // New windows: ask them for their badge (apps answer TaskbarButtonCreated with it).
        let hub = self.hwnd == hwnd_of(&DOCK_HWND);
        // New app windows too big for the space left by the bars: fit them into it.
        for e in &self.entries {
            for &h in &e.windows {
                util::fit_new_window(h);
            }
        }
        if hub {
            for e in &self.entries {
                if !e.windows.is_empty() {
                    crate::window_state::observe_entry(&e.key, &e.windows);
                }
            }
        }
        if crate::tray::is_running() && (hub || self.own_windows_only) {
            let all: Vec<HWND> = self.entries.iter().flat_map(|e| e.windows.iter().copied()).collect();
            self.notified.retain(|k| all.iter().any(|h| h.0 as isize == *k));
            for h in all {
                if self.notified.insert(h.0 as isize) {
                    crate::tray::request_button_state(h);
                }
            }
        }
        if structure_changed {
            self.update_metrics();
        }
        let trash_changed = self.refresh_trash() | self.refresh_desktop_icon();
        let fg = unsafe { GetForegroundWindow() };
        let fg_changed = fg != self.fg;
        self.fg = fg;
        changed || fg_changed || trash_changed
    }

    /// Apply a new configuration (from the settings window).
    /// When `preview_only` is true (mid-slider drag), keep existing icon bitmaps so dragging
    /// stays 60 FPS without shell COM churn; full icon reload happens once on mouse release.
    fn reload(&mut self, cfg: Config, shared_wins: &[HWND], preview_only: bool) {
        if cfg.pinned != self.cfg.pinned {
            self.pins = cfg.pinned.iter().map(|p| apps::resolve_pin(p)).collect();
        }
        self.saved_pins = cfg.pinned.clone();
        let resize = cfg.icon_size != self.cfg.icon_size
            || cfg.magnification != self.cfg.magnification
            || (cfg.icon_scale - self.cfg.icon_scale).abs() > 0.001;
        self.cfg = cfg;
        if !self.cfg.window_previews {
            preview::hide();
        }
        self.update_metrics();
        if !preview_only && (resize || self.icons_need_reload) {
            self.icons_need_reload = false;
            // icons are rendered for the old sizes: fetch them again
            self.invalidate_icons();
            self.entries.retain(|e| e.pinned());
        } else if preview_only && resize {
            self.icons_need_reload = true;
        }
        self.refresh_with(shared_wins);
        self.update_metrics();
        self.render();
    }

    /// Persist `cfg.pinned` and rebuild the dock after pins were added, removed or moved.
    fn pins_changed(&mut self) {
        // Write only what changed of the pins: this dock's copy of the settings may be older than the
        // file (a tray change, Settings) or stand in for one that could not be read, and saving it
        // whole would revert those.
        let pinned = config::update(|c| c.pinned = config::merged(&self.saved_pins, &self.cfg.pinned, &c.pinned)).pinned;
        if pinned != self.cfg.pinned {
            self.pins = pinned.iter().map(|p| apps::resolve_pin(p)).collect();
            self.cfg.pinned = pinned.clone();
        }
        self.saved_pins = pinned;
        // the other docks (other monitors) pick the new pins up from config.toml
        if DOCKS.with(|d| d.try_borrow().map(|g| g.len() > 1).unwrap_or(true)) {
            util::post(&DOCK_HWND, WM_APP_RELOAD);
        }
        self.refresh();
        self.update_metrics();
        self.render();
        // An open Settings window lists the pins too: keep its rows (and their indices) current.
        crate::settings::refresh_lists();
    }

    fn check_fullscreen(&mut self) {
        let fs = util::foreground_is_fullscreen(&self.mon);
        if fs != self.hidden {
            self.hidden = fs;
            // The menu bars look on their own only when the foreground changes (or every few
            // seconds): a full-screen window that is not in front (a slide show on the second
            // monitor, its presenter view on the first) would stay under the menu bar meanwhile.
            crate::menubar::request_foreground();
            if fs {
                preview::hide();
                if self.progress_anim {
                    self.progress_anim = false;
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), T_PROGRESS);
                    }
                }
            }
            unsafe {
                let _ = ShowWindow(self.hwnd, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
            if !fs {
                self.render();
            }
        }
    }
}

/// Default inset scale so the Dock keeps its comfortable pill size and hit targets while icons
/// have clean breathing room around them (user-configurable via `config.icon_scale`).
const ICON_VISUAL_SCALE: f32 = 0.84;

fn icon_draw_rect(ix: f32, iy: f32, sz: f32, visual_scale: f32) -> (f32, f32, f32) {
    let scale = visual_scale.clamp(0.65, 1.0);
    let rsz = (sz * scale).round().max(12.0);
    let pad = ((sz - rsz) / 2.0).round();
    ((ix + pad).round(), (iy + pad).round(), rsz)
}

/// Cap `WM_MOUSEMOVE` rendering to <=60 FPS so high-polling mice (250-1000 Hz) never trigger
/// hundreds of full-Dock software renders per second, while keeping 0ms latency on hover entry.
fn should_render_mousemove(anim_ms: u32, last_render_ms: Option<u128>) -> bool {
    if anim_ms != 0 {
        return false;
    }
    last_render_ms.map(|ms| ms >= 16).unwrap_or(true)
}

/// A drag & drop is under way (see `spring::DragWatch`) and it is not Glasspier's own (an icon
/// click or icon drag): something is being dragged from another app, e.g. a file from the
/// desktop. An elevated dock gets no OLE drag events for it, so this is how it notices.
fn drag_from_other_app(drag: bool, dock_press: bool, icon_drag: bool) -> bool {
    drag && !dock_press && !icon_drag
}

/// Whether hovering an icon may open the window preview. Never during a drag: the popup would
/// cover the window the drag is meant for, and it cannot take a drop itself.
#[derive(Debug, PartialEq)]
enum SpringAct {
    /// Bring the app's window up.
    Raise,
    /// Show its windows' previews: the drag picks one by resting on it.
    Pick,
}

/// What a drag resting on a running app's icon does. With several windows Glasspier cannot know
/// which one the drag is meant for (a Chrome profile's Drive window or its other one), so the
/// user picks, like on the taskbar.
fn spring_action(windows: usize, previews: bool) -> SpringAct {
    if windows > 1 && previews {
        SpringAct::Pick
    } else {
        SpringAct::Raise
    }
}

fn previews_shown(enabled: bool, icon_drag: bool, file_drag: bool, other_drag: bool) -> bool {
    enabled && !icon_drag && !file_drag && !other_drag
}

/// Keep launch bounce for up to 1.5s while the app starts, stopping cleanly as soon as the first
/// hop finishes (>=0.5s) once the app's window is open (never missing a narrow phase window).
fn should_keep_bounce(elapsed_secs: f32, running: bool) -> bool {
    elapsed_secs < 1.5 && !(running && elapsed_secs >= 0.5)
}

/// The buttons at the Dock's ends, which are not apps.
#[derive(Clone, Copy, PartialEq, Debug)]
enum EdgeButton {
    Start,
    Desktop,
    Trash,
}

/// Width of the buttons at the end of the Dock: a gap and a separator, then Show desktop and
/// the Recycle Bin (whichever are on, with a gap between them); 0 when both are off.
fn tail_slot_width(desktop: bool, trash: bool, base: f32, gap: f32, sep_w: f32) -> f32 {
    match (desktop, trash) {
        (false, false) => 0.0,
        (true, true) => gap + sep_w + base + gap + base,
        _ => gap + sep_w + base,
    }
}

/// Accept a Start/Trash button click if release stays near the press origin (surviving both
/// magnification panel shifts and slight upward hand drift off the screen edge while captured).
fn edge_button_click_matches(hit_now: bool, down: (f32, f32), up: (f32, f32), base: f32, panel_h: f32) -> bool {
    if (up.1 - down.1).abs() > panel_h * 1.25 {
        return false;
    }
    hit_now || (up.0 - down.0).abs() <= base * 0.90
}

/// Extra horizontal transparent padding on the Dock window: compact when magnification is off
/// (saves ~15% DIB RAM and per-frame pixel bandwidth while keeping edge labels unclipped).
fn dock_side_pad(maxs: f32, scale: f32) -> f32 {
    if maxs <= 1.001 {
        100.0 * scale
    } else {
        260.0 * scale
    }
}

/// Leading+trailing debounce helper for `WM_APP_REFRESH`: returns `0` to run immediately (0ms
/// first-event latency) or the remaining delay in ms when another refresh ran within 50ms.
fn refresh_debounce_wait_ms(elapsed_ms: Option<u128>) -> u32 {
    match elapsed_ms {
        Some(ms) if ms < REFRESH_DEBOUNCE_MS as u128 => (REFRESH_DEBOUNCE_MS as u128 - ms).max(10) as u32,
        _ => 0,
    }
}

fn draw_icon<T: gfx::DrawTarget + ?Sized>(pm: &mut T, e: &Entry, ix: f32, iy: f32, sz: f32, opacity: f32) {
    match &e.icon {
        Some(set) => gfx::draw_image(pm, set.best_for(sz), ix, iy, sz, opacity),
        None => {
            let fonts = gfx::fonts();
            gfx::fill_rrect(pm, ix, iy, sz, sz, sz * 0.22, [90, 90, 100, (230.0 * opacity) as u8]);
            let letter: String = e.name.chars().next().unwrap_or('?').to_uppercase().collect();
            let fs = sz * 0.5;
            let tw = gfx::text_width(&fonts.bold, fs, &letter);
            gfx::draw_text(pm, &fonts.bold, fs, ix + (sz - tw) / 2.0, iy + sz * 0.68, &letter, [255, 255, 255, 255]);
        }
    }
}

/// The Windows 11 logo: four blue squares, lighter towards the bottom right.
fn draw_start_logo<T: gfx::DrawTarget + ?Sized>(pm: &mut T, x: f32, y: f32, sz: f32, icon_scale: f32) {
    let logo = (sz * (0.66 * (icon_scale.clamp(0.65, 1.0) / ICON_VISUAL_SCALE)).clamp(0.50, 0.78)).round();
    let gap = (logo * 0.07).max(1.0);
    let q = (logo - gap) / 2.0;
    let ox = (x + (sz - logo) / 2.0).round();
    let oy = (y + (sz - logo) / 2.0).round();
    let colors: [[u8; 4]; 4] = [[0, 120, 212, 255], [22, 147, 228, 255], [22, 147, 228, 255], [48, 175, 245, 255]];
    for (k, (dx, dy)) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].into_iter().enumerate() {
        gfx::fill_rrect(pm, ox + dx * (q + gap), oy + dy * (q + gap), q, q, q * 0.12, colors[k]);
    }
}

/// Taskbar progress (downloads, copies, installs…) as a bar across the bottom of the icon.
fn draw_progress<T: gfx::DrawTarget + ?Sized>(pm: &mut T, p: attention::Progress, ix: f32, iy: f32, sz: f32, s: f32) {
    let bw = (sz * 0.8).round();
    let bh = (sz * 0.11).max(5.0 * s).round();
    let bx = (ix + (sz - bw) / 2.0).round();
    let by = (iy + sz - bh - sz * 0.05).round();
    let r = bh / 2.0;
    if let Some(path) = gfx::rounded_rect(bx, by, bw, bh, r) {
        gfx::fill_path(pm, &path, [20, 20, 24, 210]);
        gfx::stroke_path(pm, &path, [255, 255, 255, 90], 1.0);
    }
    let color = match p.state {
        attention::TBPF_ERROR => [232, 17, 35, 255],
        attention::TBPF_PAUSED => [255, 193, 7, 255],
        _ => [76, 194, 255, 255],
    };
    let inner = 1.5 * s;
    let (fx, fy, fh) = (bx + inner, by + inner, bh - 2.0 * inner);
    let full = bw - 2.0 * inner;
    if p.state == attention::TBPF_INDETERMINATE {
        // a segment sliding back and forth
        let t = progress_clock() % 1.6 / 1.6;
        let seg = full * 0.35;
        let pos = if t < 0.5 { t * 2.0 } else { 2.0 - t * 2.0 };
        gfx::fill_rrect(pm, fx + (full - seg) * pos, fy, seg, fh, fh / 2.0, color);
    } else {
        let w = (full * p.value).max(fh);
        gfx::fill_rrect(pm, fx, fy, w, fh, fh / 2.0, color);
    }
}

fn progress_clock() -> f32 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}

/// The app's overlay icon (unread count…) on the top-right corner of its dock icon.
fn draw_badge<T: gfx::DrawTarget + ?Sized>(pm: &mut T, badge: &tiny_skia::Pixmap, ix: f32, iy: f32, sz: f32, s: f32) {
    let b = (sz * 0.42).max(16.0 * s).round();
    let bx = (ix + sz - b * 0.78).round();
    let by = (iy - b * 0.18).round();
    // soft dark halo so the badge stands out from the icon under it
    gfx::fill_circle(pm, bx + b / 2.0, by + b / 2.0, b * 0.56, [0, 0, 0, 70]);
    gfx::draw_image(pm, badge, bx, by, b, 1.0);
}

/// A name bubble centred on `cx`, just above `top`.
fn draw_label<T: gfx::DrawTarget + ?Sized>(pm: &mut T, s: f32, w: i32, cx: f32, top: f32, text: &str) {
    let fonts = gfx::fonts();
    let fs = 13.0 * s;
    // Shorten names wider than the dock: a wider bubble also made `clamp` panic (min > max).
    let text = gfx::fit_text(&fonts.regular, fs, text, (w as f32 - 26.0 * s).max(20.0 * s));
    let text = text.as_str();
    let tw = gfx::text_width(&fonts.regular, fs, text);
    let bw = tw + 22.0 * s;
    let bh = 26.0 * s;
    let bx = (cx - bw / 2.0).clamp(2.0, (w as f32 - bw - 2.0).max(2.0));
    let by = (top - bh - 10.0 * s).max(1.0);
    if let Some(p) = gfx::rounded_rect(bx, by, bw, bh, 7.0 * s) {
        gfx::fill_path(pm, &p, [36, 36, 40, 235]);
        gfx::stroke_path(pm, &p, [255, 255, 255, 40], 1.0);
    }
    gfx::draw_text(pm, &fonts.regular, fs, bx + 11.0 * s, by + bh / 2.0 + fs * 0.36, text, [255, 255, 255, 255]);
}

fn is_explorer(e: &Entry) -> bool {
    e.aumid.as_deref().map(|a| a.eq_ignore_ascii_case(apps::EXPLORER_AUMID)).unwrap_or(false)
        || e.exe.to_lowercase().ends_with("\\explorer.exe")
}

/// Files are being dragged over dock `hwnd` at screen point (x, y): what would a drop do?
pub fn file_drag_over(hwnd: HWND, x: i32, _y: i32, files: &[String]) -> Hint {
    with_hwnd(hwnd, |d| d.file_drag_over(x, files)).unwrap_or(Hint::None)
}

pub fn file_drag_leave(hwnd: HWND) {
    with_hwnd(hwnd, |d| {
        d.file_drag = None;
        d.render();
    });
}

enum DropAct {
    Trash,
    Open(Launch, String),
    Location,
    Pin(usize),
}

pub fn file_drop(hwnd: HWND, x: i32, _y: i32, files: Vec<String>) {
    let _g = CurrentGuard::enter(hwnd);
    let act = with(|d| {
        let pin_at = d.file_drag.as_ref().and_then(|f| f.pin_at);
        let rel = (x - d.win_x) as f32;
        let act = if d.hit_trash(rel) {
            Some(DropAct::Trash)
        } else {
            match d.hit_x(rel).and_then(|i| d.entries.get(i)) {
            Some(e) if is_explorer(e) => Some(DropAct::Location),
            Some(e) => e.launch.clone().map(|l| DropAct::Open(l, e.key.clone())),
            None => pin_at.filter(|_| filedrop::pinnable(&files)).map(DropAct::Pin),
            }
        };
        d.file_drag = None;
        d.render();
        act
    })
    .flatten();
    match act {
        Some(DropAct::Open(launch, key)) => {
            if filedrop::open_with(&launch, &files) {
                bounce(key);
            }
        }
        Some(DropAct::Location) => filedrop::open_location(&files),
        Some(DropAct::Trash) => crate::trash::recycle(files),
        Some(DropAct::Pin(k)) => {
            with(|d| {
                for (j, f) in files.iter().enumerate() {
                    if d.cfg.pinned.iter().any(|p| p.eq_ignore_ascii_case(f)) {
                        continue;
                    }
                    let at = (k + j).min(d.cfg.pinned.len()).min(d.pins.len());
                    d.cfg.pinned.insert(at, f.clone());
                    d.pins.insert(at, apps::resolve_pin(f));
                }
                d.pins_changed();
            });
            sync_appbar();
        }
        None => {}
    }
}

pub fn hovered_key() -> Option<String> {
    DOCKS.with(|d| {
        let g = d.try_borrow().ok()?;
        g.iter().find_map(|x| x.hovered.and_then(|i| x.entries.get(i)).map(|e| e.key.clone()))
    })
}

/// True if screen point `p` lies over any visible dock panel (used to avoid dismissing a
/// click-pinned window preview when the user clicks back on the dock itself).
pub fn is_point_over_dock(p: POINT) -> bool {
    DOCKS.with(|d| {
        let Ok(g) = d.try_borrow() else { return false };
        g.iter().any(|x| {
            if x.hidden {
                return false;
            }
            let lx = (p.x - x.win_x) as f32;
            let ly = (p.y - x.win_y) as f32;
            let (px, py, pw, _) = x.panel;
            let top = if x.hovering { py - x.mag_room } else { py };
            lx >= px && lx <= px + pw && ly >= top && ly <= x.win_h as f32
        })
    })
}

// ---------------------------------------------------------------- actions (run outside the borrow)

fn trash_menu(hwnd: HWND, anchor: Anchor) {
    let full = crate::trash::cached_full().unwrap_or(true);
    let items = vec![
        MenuEntry::item(1, tr("Mở thùng rác"), Some('\u{E8DA}')),
        if full {
            MenuEntry::danger_item(2, tr("Dọn sạch thùng rác…"), Some('\u{E74D}'))
        } else {
            MenuEntry::disabled_item(2, tr("Dọn sạch thùng rác…"), Some('\u{E74D}'))
        },
    ];
    match menu::show(hwnd, anchor, &items) {
        1 => crate::trash::open(),
        2 => {
            crate::trash::empty(hwnd);
            request_refresh();
        }
        _ => {}
    }
}

fn launch_entry(i: usize) {
    let Some((key, launch, exe, aumid)) = with(|d| {
        d.entries.get(i).map(|e| {
            (
                e.key.clone(),
                e.launch.clone(),
                e.exe.clone(),
                e.aumid.clone().unwrap_or_default(),
            )
        })
    })
    .flatten() else {
        return;
    };
    if let Some(l) = launch {
        let gen = util::bump_launch_focus_gen();
        let restore_max = crate::window_state::was_maximized(&key);
        crate::window_state::begin_launch(&key);
        let existing: Vec<isize> = apps::list_windows().into_iter().map(|h| h.0 as isize).collect();
        let fg_before = unsafe { GetForegroundWindow().0 as isize };
        util::launch(&l.path, l.args.as_deref());
        util::watch_and_focus_launched(gen, key.clone(), exe, aumid, existing, fg_before, restore_max);
        bounce(key);
    }
}

fn bounce(key: String) {
    with(|d| {
        d.bounce.retain(|(k, _)| k != &key);
        d.bounce.push((key, Instant::now()));
        d.ensure_anim();
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClickAction {
    Launch,
    Focus(usize),
    Minimize(usize),
    TogglePreview,
}

/// Windows 11 taskbar click rules:
/// - 0 windows (or Shift+Click): launch a new instance.
/// - 1 window: minimize if currently foreground & visible, else restore and focus.
/// - 2+ windows: open/toggle the live window preview picker (never cycle/flip windows).
fn decide_click_action(win_count: usize, fg_index: Option<usize>, single_minimized: bool, shift_held: bool) -> ClickAction {
    if win_count == 0 || shift_held {
        return ClickAction::Launch;
    }
    if win_count > 1 {
        return ClickAction::TogglePreview;
    }
    if fg_index == Some(0) && !single_minimized {
        ClickAction::Minimize(0)
    } else {
        ClickAction::Focus(0)
    }
}

/// Which of an app's windows is in front, for a click on its icon.
/// None when the click closed Start or a panel: that was in front, though the app has the focus back.
fn front_index(wins: &[HWND], fg: HWND, fg_root: HWND, after_flyout: bool) -> Option<usize> {
    wins.iter().position(|&h| !after_flyout && (h == fg || h == fg_root))
}

fn activate(i: usize, after_flyout: bool) {
    let Some((wins, target)) = with(|d| {
        let wins = d.entries.get(i)?.windows.clone();
        let target = d.preview_target(i);
        Some((wins, target))
    })
    .flatten() else {
        return;
    };
    let shift_held = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
    let (fg_index, single_minimized) = unsafe {
        let fg = GetForegroundWindow();
        let fg_root = GetAncestor(fg, GA_ROOTOWNER);
        let fg_idx = front_index(&wins, fg, fg_root, after_flyout);
        let min = wins.len() == 1 && IsIconic(wins[0]).as_bool();
        (fg_idx, min)
    };
    match decide_click_action(wins.len(), fg_index, single_minimized, shift_held) {
        ClickAction::Launch => {
            let _prof = crate::prof::Scope::new("click", 0, 1);
            preview::hide();
            launch_entry(i);
        }
        ClickAction::Focus(idx) => {
            let _prof = crate::prof::Scope::new("click", 0, 2);
            util::bump_launch_focus_gen();
            preview::hide();
            util::window_op_async(util::WindowOp::Focus(wins[idx].0 as isize));
            request_refresh();
        }
        ClickAction::Minimize(idx) => {
            let _prof = crate::prof::Scope::new("click", 0, 3);
            util::bump_launch_focus_gen();
            preview::hide();
            util::window_op_async(util::WindowOp::Minimize(wins[idx].0 as isize));
            request_refresh();
        }
        ClickAction::TogglePreview => {
            let _prof = crate::prof::Scope::new("click", 0, 4);
            util::bump_launch_focus_gen();
            if let Some(t) = target {
                preview::toggle_click(t);
            }
        }
    }
}

fn add_pin(d: &mut Dock, path: String) {
    if d.cfg.pinned.iter().any(|p| p.eq_ignore_ascii_case(&path)) {
        return;
    }
    d.cfg.pinned.push(path.clone());
    d.pins.push(apps::resolve_pin(&path));
}

/// A shortcut that opens `profile` of the browser at `exe` (created in Glasspier's Pins folder).
fn profile_shortcut(kind: browsers::Kind, exe: &str, p: &browsers::Profile) -> Option<String> {
    browsers::create_shortcut(
        &kind.display_name(p),
        exe,
        &browsers::Kind::launch_args(&p.dir),
        kind.profile_icon(&p.dir).as_deref(),
        &kind.profile_aumid(&p.dir),
    )
}

/// What to store in `pinned` for a running, unpinned app.
fn pin_path_for(e: &Entry) -> Option<String> {
    if let Some((kind, p)) = apps::browser_profile_of(&e.exe, e.aumid.as_deref()) {
        return profile_shortcut(kind, &e.exe, &p);
    }
    let l = e.launch.as_ref()?;
    // (the bare path of its command could be the browser that shows its window)
    if let (Some(r), Some(id)) = (&e.relaunch, &e.aumid) {
        return browsers::create_shortcut(&r.name, &l.path, l.args.as_deref().unwrap_or(""), r.icon.as_deref(), id);
    }
    Some(l.path.clone())
}

fn toggle_pin(i: usize) {
    let changed = with(|d| {
        let e = d.entries.get(i)?;
        if let Some(pin) = e.pin.clone() {
            d.cfg.pinned.retain(|p| !p.eq_ignore_ascii_case(&pin));
            d.pins.retain(|p| !p.path.eq_ignore_ascii_case(&pin));
            browsers::delete_own_shortcut(&pin);
        } else {
            let path = pin_path_for(e)?;
            add_pin(d, path);
        }
        d.pins_changed();
        Some(())
    })
    .flatten();
    if changed.is_some() {
        sync_appbar();
    }
}

fn pin_profile(exe: &str, kind: browsers::Kind, p: &browsers::Profile) {
    let Some(path) = profile_shortcut(kind, exe, p) else { return };
    with(|d| {
        add_pin(d, path);
        d.pins_changed();
    });
    sync_appbar();
}

fn close_app(i: usize) {
    if let Some((key, wins)) = with(|d| d.entries.get(i).map(|e| (e.key.clone(), e.windows.clone()))).flatten() {
        crate::window_state::observe_entry(&key, &wins);
        for h in wins {
            util::close_window(h);
        }
    }
}

/// Browser profiles shown in an entry's menu: (kind, exe, [(profile, already pinned)]).
fn browser_menu_info(d: &Dock, e: &Entry) -> Option<(browsers::Kind, String, Vec<(browsers::Profile, bool)>)> {
    let kind = browsers::Kind::from_exe(&e.exe)?;
    let profiles = kind.profiles();
    if profiles.len() < 2 {
        return None;
    }
    let list = profiles
        .into_iter()
        .map(|p| {
            let id = kind.profile_aumid(&p.dir);
            let pinned = d.pins.iter().any(|pin| {
                pin.aumid.as_deref().map(|a| a.eq_ignore_ascii_case(&id)).unwrap_or(false)
                    && pin.target.as_deref().and_then(browsers::Kind::from_exe) == Some(kind)
            });
            (p, pinned)
        })
        .collect();
    Some((kind, e.exe.clone(), list))
}

struct MenuInfo {
    key: String,
    name: String,
    launch: Option<Launch>,
    pinned: bool,
    windows: Vec<HWND>,
    /// Jump list AppID inputs: explicit AppUserModelID and the pinned shortcut.
    aumid: Option<String>,
    pin: Option<String>,
    exe: String,
    browser: Option<(browsers::Kind, String, Vec<(browsers::Profile, bool)>)>,
    /// The app's small icon, shown on its window entries like the Windows taskbar menu.
    icon: Option<Rc<tiny_skia::Pixmap>>,
}

fn context_menu(idx: Option<usize>, anchor: Anchor) {
    let hwnd = with(|d| d.hwnd).unwrap_or_else(|| hwnd_of(&DOCK_HWND));
    let info = idx.and_then(|i| {
        with(|d| {
            let e = d.entries.get(i)?;
            Some(MenuInfo {
                key: e.key.clone(),
                name: e.name.clone(),
                launch: e.launch.clone(),
                pinned: e.pinned(),
                windows: e.windows.clone(),
                aumid: e.aumid.clone(),
                pin: e.pin.clone(),
                exe: e.exe.clone(),
                browser: browser_menu_info(d, e),
                icon: e.icon.as_ref().map(|i| i.small.clone()),
            })
        })
        .flatten()
    });
    // Whether a windowless app still runs (for "End task") takes a scan of all processes:
    // done on another thread while the jump list loads.
    let scan = info.as_ref().filter(|m| m.windows.is_empty()).map(|_| std::thread::spawn(endtask::processes));
    let mut items: Vec<MenuEntry> = vec![];
    let mut targets: Vec<jumplist::Target> = vec![];
    let mut app_id: Option<String> = None;
    match &info {
        Some(mi) => {
            // Like the Windows taskbar: the app's jump list first.
            app_id = jumplist::app_id(mi.aumid.as_deref(), mi.windows.first().copied(), mi.pin.as_deref());
            let px = crate::theme::ICON_SIZE * with(|d| d.scale).unwrap_or(1.0);
            let sections = app_id.as_deref().map(|id| jumplist::load(id, px)).unwrap_or_default();
            for section in sections {
                if !section.title.is_empty() {
                    items.push(MenuEntry::header(section.title));
                }
                for item in section.items {
                    match item {
                        jumplist::Item::Separator => items.push(MenuEntry::Separator),
                        jumplist::Item::Entry { name, icon, target } if targets.len() < 100 => {
                            let id = 500 + targets.len();
                            // A shortcut without an icon of its own shows the app's, as on the taskbar.
                            let icon = icon.or_else(|| {
                                matches!(target, jumplist::Target::Link(_)).then(|| mi.icon.clone()).flatten()
                            });
                            items.push(match icon {
                                Some(img) => MenuEntry::image_item(id, name, img),
                                None => MenuEntry::item(id, name, Some('\u{E8A5}')),
                            });
                            targets.push(target);
                        }
                        jumplist::Item::Entry { .. } => {}
                    }
                }
            }
            if !targets.is_empty() {
                items.push(MenuEntry::Separator);
            }
            if let Some((kind, _, profiles)) = &mi.browser {
                let open_sub: Vec<MenuEntry> = profiles
                    .iter()
                    .enumerate()
                    .take(50)
                    .map(|(j, (p, _))| MenuEntry::item(200 + j, &p.name, None))
                    .collect();
                items.push(MenuEntry::submenu(
                    trf("Mở {} với tài khoản", &[&kind.label()]),
                    Some('\u{E77B}'),
                    open_sub,
                ));
                let pin_sub: Vec<MenuEntry> = profiles
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, pinned))| !pinned)
                    .take(50)
                    .map(|(j, (p, _))| MenuEntry::item(300 + j, &p.name, None))
                    .collect();
                if !pin_sub.is_empty() {
                    items.push(MenuEntry::submenu(tr("Ghim tài khoản vào Dock"), Some('\u{E718}'), pin_sub));
                }
                items.push(MenuEntry::Separator);
            }
            // The app itself: opens a new instance.
            if mi.launch.is_some() {
                items.push(match &mi.icon {
                    Some(img) => MenuEntry::image_item(1, &mi.name, img.clone()),
                    None => MenuEntry::item(1, &mi.name, Some('\u{E8A7}')),
                });
            }
            if mi.launch.is_some() || mi.pinned {
                items.push(if mi.pinned {
                    MenuEntry::item(2, tr("Bỏ khỏi Dock"), Some('\u{E77A}'))
                } else {
                    MenuEntry::item(2, tr("Giữ trong Dock"), Some('\u{E718}'))
                });
            }
            // "End task" is always offered (greyed when nothing of the app runs), also for an
            // app without a window: one closed to the tray keeps running in the background.
            if !mi.exe.to_ascii_lowercase().ends_with(r"\explorer.exe") {
                let label = tr("Kết thúc tác vụ");
                let running = match scan {
                    Some(t) => {
                        let list = t.join().unwrap_or_default();
                        !endtask::plan(&end_task_app(mi), Some(&list)).is_empty()
                    }
                    // Its windows are open: it runs.
                    None => true,
                };
                items.push(if !running {
                    MenuEntry::disabled_item(6, label, Some('\u{E733}'))
                } else {
                    MenuEntry::item(6, label, Some('\u{E733}'))
                });
            }
            if !mi.windows.is_empty() {
                items.push(MenuEntry::item(
                    3,
                    if mi.windows.len() > 1 { tr("Đóng tất cả cửa sổ") } else { tr("Đóng cửa sổ") },
                    Some('\u{E711}'),
                ));
            }
        }
        None => items = crate::app_menu_items(),
    }
    let cmd = menu::show(hwnd, anchor, &items);
    let resolve_idx = || {
        let key = &info.as_ref()?.key;
        with(|d| d.entries.iter().position(|e| &e.key == key)).flatten()
    };
    match cmd {
        1 => {
            if let Some(i) = resolve_idx() {
                launch_entry(i);
            }
        }
        2 => {
            if let Some(i) = resolve_idx() {
                toggle_pin(i);
            }
        }
        3 => {
            if let Some(i) = resolve_idx() {
                close_app(i);
            }
        }
        6 => {
            if let Some(m) = info.as_ref() {
                // Looked up again: processes may have come or gone while the menu was open.
                endtask::run(endtask::plan(&end_task_app(m), None));
            }
        }
        c @ 10..20 => crate::run_app_menu(c),
        c @ 500..600 => {
            if let (Some(t), Some(m)) = (targets.get(c - 500), info.as_ref()) {
                let app = jumplist::App { id: app_id.as_deref().unwrap_or(""), exe: &m.exe };
                jumplist::open(t, hwnd, &app);
            }
        }
        c @ 200..300 => {
            if let Some((_, exe, profiles)) = info.as_ref().and_then(|m| m.browser.as_ref()) {
                if let Some((p, _)) = profiles.get(c - 200) {
                    util::launch(exe, Some(&browsers::Kind::launch_args(&p.dir)));
                }
            }
        }
        c @ 300..400 => {
            if let Some((kind, exe, profiles)) = info.as_ref().and_then(|m| m.browser.as_ref()) {
                if let Some((p, _)) = profiles.get(c - 300) {
                    pin_profile(exe, *kind, p);
                }
            }
        }
        _ => {}
    }
}

fn end_task_app(m: &MenuInfo) -> endtask::App<'_> {
    endtask::App {
        windows: &m.windows,
        exe: &m.exe,
        aumid: m.aumid.as_deref(),
        args: m.launch.as_ref().and_then(|l| l.args.as_deref()),
    }
}

/// Reserve the screen space of the current dock (outside the state borrow: the shell
/// sends app-bar notifications back to our windows while it works).
pub fn sync_appbar() {
    if let Some((hwnd, mon, th, reserve)) = with(|d| (d.hwnd, d.mon, d.appbar_thickness(), d.cfg.reserve_space)) {
        if reserve {
            crate::shellq::set_pos(hwnd, ABE_BOTTOM, mon, th);
        }
    }
}

/// Every few seconds: reserve each Dock's space again if Explorer dropped it.
fn reclaim_lost_space() {
    let bars: Vec<(HWND, RECT, i32)> = DOCKS.with(|d| {
        d.borrow().iter().filter(|x| x.cfg.reserve_space).map(|x| (x.hwnd, x.mon, x.appbar_thickness())).collect()
    });
    for (h, mon, thickness) in bars {
        crate::shellq::reclaim_if_lost(h, ABE_BOTTOM, mon, thickness);
    }
}

fn sync_appbar_of(hwnd: HWND) {
    let _g = CurrentGuard::enter(hwnd);
    sync_appbar();
}

fn sync_appbar_all() {
    let hwnds: Vec<HWND> = DOCKS.with(|d| d.borrow().iter().map(|x| x.hwnd).collect());
    for h in hwnds {
        sync_appbar_of(h);
    }
}

/// The monitors changed resolution, scale or position: re-layout every dock.
fn relayout(mons: &[util::Monitor]) {
    let mut scale_changed = false;
    with_all(|d| {
        let old_scale = d.scale;
        if let Some(m) = mons.iter().find(|m| m.device == d.device) {
            d.hmon = m.handle;
        }
        d.update_metrics();
        if (d.scale - old_scale).abs() > 0.001 {
            scale_changed = true;
        }
    });
    if scale_changed {
        apps::clear_icon_cache();
        let wins = apps::list_windows();
        with_all(|d| {
            d.invalidate_icons();
            d.refresh_with(&wins);
            d.render();
        });
        attention::prune();
    } else {
        with_all(|d| d.render());
    }
    sync_appbar_all();
}

fn request_refresh() {
    if !REFRESH_PENDING.swap(true, Ordering::AcqRel) {
        util::post(&DOCK_HWND, WM_APP_REFRESH);
    }
}

fn perform_refresh_all() {
    LAST_REFRESH.with(|c| c.set(Some(Instant::now())));
    let wins = apps::list_windows();
    let mut resized: Vec<HWND> = vec![];
    with_all(|d| {
        let old = (d.win_w, d.win_h);
        if d.refresh_with(&wins) {
            d.render();
            if preview::is_visible() {
                d.update_preview();
            }
        }
        d.check_fullscreen();
        if old != (d.win_w, d.win_h) {
            resized.push(d.hwnd);
        }
    });
    attention::prune();
    for h in resized {
        sync_appbar_of(h);
    }
    watch_new_windows();
}

/// Nothing tells when a window changes its AppUserModelID: look again while there are new windows
/// (no timer runs otherwise).
fn watch_new_windows() {
    let hub = hwnd_of(&DOCK_HWND);
    if hub.is_invalid() {
        return;
    }
    if let Some(wait) = apps::next_recheck(Instant::now()) {
        unsafe { SetTimer(Some(hub), T_IDENTITY, (wait.as_millis() as u32).max(10), None) };
    }
}

// ---------------------------------------------------------------- window procedure

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("dock", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    // messages of this window act on its dock; app-wide ones arrive at the hub (primary dock)
    let _g = CurrentGuard::enter(hwnd);
    match msg {
        // (with Settings in front, WS_EX_NOACTIVATE alone would not keep the bar from taking the focus)
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            with(|d| {
                if !d.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    d.tracking = true;
                }
                let since_render = d.last_render.map(|t| t.elapsed().as_millis());
                if should_render_mousemove(d.anim_ms, since_render) {
                    let next_ms = d.tick();
                    d.set_anim_rate(next_ms);
                } else {
                    // Coalesce high-polling mouse moves onto the next frame.
                    d.ensure_anim();
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|d| {
                d.tracking = false;
                let next_ms = d.tick();
                d.set_anim_rate(next_ms);
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lp);
            let keep_preview = with(|d| {
                let i = d.hit_x(x as f32)?;
                let key = &d.entries.get(i)?.key;
                Some(preview::is_showing_key(key))
            })
            .flatten()
            .unwrap_or(false);
            if !keep_preview {
                preview::hide();
            }
            let hit_edge = with(|d| {
                if d.hit_start(x as f32) {
                    return Some(EdgeButton::Start);
                }
                if d.hit_desktop(x as f32) {
                    return Some(EdgeButton::Desktop);
                }
                if d.hit_trash(x as f32) {
                    return Some(EdgeButton::Trash);
                }
                None
            })
            .flatten();
            if let Some(button) = hit_edge {
                let intent = (button == EdgeButton::Start).then(util::capture_start_click_intent);
                with(|d| {
                    let down = (x as f32, y as f32);
                    match (button, intent) {
                        (EdgeButton::Start, Some(intent)) => d.start_down = Some((down.0, down.1, intent)),
                        (EdgeButton::Desktop, _) => d.desktop_down = Some(down),
                        _ => d.trash_down = Some(down),
                    }
                    d.render();
                });
                SetCapture(hwnd);
                return LRESULT(0);
            }
            with(|d| {
                d.pressed = d.hit_x(x as f32);
                if let Some(i) = d.pressed {
                    d.start_drag(i, x as f32, y as f32);
                }
                d.ensure_anim();
                d.render();
            });
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            // our own ReleaseCapture happens after taking start_down/trash_down/drag (ignored here)
            with(|d| {
                let had_edge = d.start_down.take().is_some()
                    | d.trash_down.take().is_some()
                    | d.desktop_down.take().is_some()
                    | d.pressed.take().is_some();
                d.cancel_drag();
                if had_edge {
                    d.render();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let on_start = with(|d| d.start_down.is_some()) == Some(true);
            let on = if on_start { ClickOn::StartButton } else { ClickOn::Other };
            let Some(after_flyout) = util::click_after_flyout(hwnd, msg, wp, lp, on) else { return LRESULT(0) };
            let (x, y) = lparam_xy(lp);
            let start = with(|d| {
                let (dx, dy, intent) = d.start_down.take()?;
                let matched = edge_button_click_matches(
                    d.hit_start(x as f32),
                    (dx, dy),
                    (x as f32, y as f32),
                    d.base,
                    d.panel_h,
                );
                d.render();
                Some((matched, intent))
            })
            .flatten();
            if let Some((matched, intent)) = start {
                let _ = ReleaseCapture();
                if matched {
                    util::execute_start_click(intent);
                }
                return LRESULT(0);
            }
            let desktop = with(|d| {
                let (dx, dy) = d.desktop_down.take()?;
                let matched = edge_button_click_matches(
                    d.hit_desktop(x as f32),
                    (dx, dy),
                    (x as f32, y as f32),
                    d.base,
                    d.panel_h,
                );
                d.render();
                Some(matched)
            })
            .flatten();
            if let Some(matched) = desktop {
                let _ = ReleaseCapture();
                if matched {
                    preview::hide();
                    crate::tray::toggle_desktop();
                }
                return LRESULT(0);
            }
            let trash = with(|d| {
                let (dx, dy) = d.trash_down.take()?;
                let matched = edge_button_click_matches(
                    d.hit_trash(x as f32),
                    (dx, dy),
                    (x as f32, y as f32),
                    d.base,
                    d.panel_h,
                );
                d.render();
                Some(matched)
            })
            .flatten();
            if let Some(matched) = trash {
                let _ = ReleaseCapture();
                if matched {
                    crate::trash::open();
                }
                return LRESULT(0);
            }
            if with(|d| d.end_drag()).flatten() == Some(true) {
                with(|d| d.pressed = None);
                sync_appbar();
                return LRESULT(0);
            }
            let act = with(|d| {
                let hit = d.hit_x(x as f32);
                let p = d.pressed.take();
                let _prof = crate::prof::Scope::new("click", 0, 0);
                d.render();
                if hit.is_some() && hit == p {
                    hit
                } else {
                    None
                }
            })
            .flatten();
            if let Some(i) = act {
                activate(i, after_flyout);
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            if util::click_after_flyout(hwnd, msg, wp, lp, ClickOn::Other).is_none() {
                return LRESULT(0);
            }
            let (x, _) = lparam_xy(lp);
            if let Some(i) = with(|d| d.hit_x(x as f32)).flatten() {
                launch_entry(i);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, _) = lparam_xy(lp);
            let on_start = with(|d| d.hit_start(x as f32)) == Some(true);
            let on = if on_start { ClickOn::StartButton } else { ClickOn::Other };
            if util::click_after_flyout(hwnd, msg, wp, lp, on).is_none() {
                return LRESULT(0);
            }
            preview::hide();
            if on_start {
                util::send_keys(&[VK_LWIN, VIRTUAL_KEY(0x58)]); // Win+X: the power-user menu
                return LRESULT(0);
            }
            if let Some(Some(anchor)) = with(|d| {
                d.hit_trash(x as f32).then(|| {
                    let (tx, _, tsz) = d.trash_rect.unwrap_or((x as f32, 0.0, 0.0));
                    let top = d.win_y + d.panel.1.round() as i32 - (8.0 * d.scale).round() as i32;
                    Anchor::AboveCenter { x: d.win_x + (tx + tsz / 2.0).round() as i32, bottom: top }
                })
            }) {
                trash_menu(hwnd, anchor);
                return LRESULT(0);
            }
            let p = cursor_pos();
            let (idx, anchor) = with(|d| {
                let idx = d.hit_x(x as f32);
                let anchor_top = idx
                    .and_then(|i| d.layout.get(i))
                    .map(|&(_, iy, _)| iy.min(d.panel.1))
                    .unwrap_or(d.panel.1);
                let top = d.win_y + anchor_top.round() as i32 - (8.0 * d.scale).round() as i32;
                let ax = idx
                    .and_then(|i| d.layout.get(i))
                    .map(|&(ix, _, sz)| d.win_x + (ix + sz / 2.0).round() as i32)
                    .unwrap_or(p.x);
                (idx, Anchor::AboveCenter { x: ax, bottom: top })
            })
            .unwrap_or((None, Anchor::AboveCenter { x: p.x, bottom: p.y }));
            context_menu(idx, anchor);
            LRESULT(0)
        }
        WM_APP_REDRAW => {
            REDRAW_PENDING.store(false, Ordering::Release);
            with_all(|d| d.render());
            LRESULT(0)
        }
        WM_APP_SETTINGS => {
            crate::settings::open();
            LRESULT(0)
        }
        WM_APP_RELOAD => {
            // settings changed config.toml: apply it to every dock (wp.0 == 1 => live slider preview)
            let preview_only = wp.0 != 0;
            let cfg = config::load();
            if with(|d| d.cfg.all_monitors != cfg.all_monitors || d.cfg.dock_all_windows != cfg.dock_all_windows) == Some(true) {
                crate::host::request_monitor_sync(); // docks are added / removed
            }
            let resized_icons = with(|d| {
                d.icons_need_reload
                    || d.cfg.icon_size != cfg.icon_size
                    || d.cfg.magnification != cfg.magnification
                    || (d.cfg.icon_scale - cfg.icon_scale).abs() > 0.001
            })
            .unwrap_or(false);
            if !preview_only && resized_icons {
                apps::clear_icon_cache();
            }
            let wins = apps::list_windows();
            let mut changes: Vec<(HWND, bool, bool)> = vec![];
            with_all(|d| {
                let old = d.cfg.reserve_space;
                d.reload(cfg.clone(), &wins, preview_only);
                changes.push((d.hwnd, old, d.cfg.reserve_space));
            });
            attention::prune();
            if !preview_only {
                for (h, old, new) in changes {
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
        WM_TIMER => {
            match wp.0 {
                T_ANIM => {
                    with(|d| {
                        let next_ms = d.tick();
                        d.set_anim_rate(next_ms);
                    });
                }
                T_REFRESH => {
                    with(|d| {
                        if d.refresh() {
                            d.render();
                        }
                        d.check_fullscreen();
                    });
                    watch_new_windows();
                }
                T_TASKBAR => {
                    crate::taskbar::enforce();
                    crate::menubar::recheck_taskbar_strip();
                    reclaim_lost_space();
                    crate::menubar::reclaim_lost_space();
                }
                T_PROGRESS => {
                    with(|d| d.render());
                }
                T_SPRING => {
                    let now = crate::spring::now_ms();
                    with(|d| d.spring_poll(now));
                }
                T_APPBAR => {
                    let _ = KillTimer(Some(hwnd), T_APPBAR);
                    crate::taskbar::recheck();
                    sync_appbar();
                }
                T_APPBAR_RENEW | util::T_APPBAR_RETRY => {
                    let _ = KillTimer(Some(hwnd), wp.0);
                    if with(|d| d.cfg.reserve_space).unwrap_or(false) {
                        crate::shellq::register(hwnd);
                        sync_appbar();
                    }
                }
                T_IDENTITY => {
                    let _ = KillTimer(Some(hwnd), T_IDENTITY);
                    if apps::recheck_new_windows(Instant::now()) {
                        crate::menubar::window_identity_changed();
                        perform_refresh_all(); // (keeps watching)
                    } else {
                        watch_new_windows();
                    }
                }
                T_REFRESH_DEBOUNCE => {
                    let _ = KillTimer(Some(hwnd), T_REFRESH_DEBOUNCE);
                    REFRESH_PENDING.store(false, Ordering::Release);
                    perform_refresh_all();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            filedrop::handle_dropfiles(hwnd, windows::Win32::UI::Shell::HDROP(wp.0 as *mut _));
            LRESULT(0)
        }
        WM_APP_REFRESH => {
            let elapsed = LAST_REFRESH.with(|c| c.get().map(|t| t.elapsed().as_millis()));
            let wait = refresh_debounce_wait_ms(elapsed);
            if wait > 0 {
                // Keep REFRESH_PENDING=true so further WinEvents in this burst don't even post.
                SetTimer(Some(hwnd), T_REFRESH_DEBOUNCE, wait, None);
                return LRESULT(0);
            }
            let _ = KillTimer(Some(hwnd), T_REFRESH_DEBOUNCE);
            REFRESH_PENDING.store(false, Ordering::Release);
            perform_refresh_all();
            LRESULT(0)
        }
        WM_APP_FOREGROUND => {
            FG_PENDING.store(false, Ordering::Release);
            let fg = GetForegroundWindow();
            // the user looked at the window that was asking for attention
            let seen = attention::clear_flash(fg) | attention::clear_flash(GetAncestor(fg, GA_ROOTOWNER));
            with_all(|d| {
                if d.hwnd == hwnd_of(&DOCK_HWND) {
                    for e in &d.entries {
                        if e.windows.contains(&fg) || e.windows.contains(&d.fg) {
                            crate::window_state::observe_entry(&e.key, &e.windows);
                        }
                    }
                }
                d.check_fullscreen();
                let old_active = d.entries.iter().position(|e| e.windows.contains(&d.fg));
                let new_active = d.entries.iter().position(|e| e.windows.contains(&fg));
                if fg != d.fg || seen {
                    d.fg = fg;
                    if seen || old_active != new_active {
                        d.render();
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_ICONS => {
            if apps::take_finished_icons() {
                perform_refresh_all();
            }
            LRESULT(0)
        }
        WM_APP_APPBAR_RETRY => {
            // Explorer was too busy to reserve the bar's space: register and reserve it again later
            SetTimer(Some(hwnd), util::T_APPBAR_RETRY, 3000, None);
            LRESULT(0)
        }
        WM_APP_APPBAR => {
            if matches!(wp.0 as u32, ABN_POSCHANGED | ABN_STATECHANGE) {
                // Each check is a synchronous round trip to Explorer; one per burst is enough.
                SetTimer(Some(hwnd), T_APPBAR, util::APPBAR_SETTLE_MS, None);
            }
            LRESULT(0)
        }
        // (a dock whose monitor just went waits for `sync_monitors`: laid out now, it would land
        // on the primary monitor and reserve space there)
        WM_DPICHANGED if with(|d| util::monitor_exists(d.hmon)) == Some(false) => LRESULT(0),
        WM_DPICHANGED => {
            let mut scale_changed = false;
            with(|d| {
                let old_scale = d.scale;
                d.update_metrics();
                if (d.scale - old_scale).abs() > 0.001 {
                    scale_changed = true;
                }
            });
            if scale_changed {
                apps::clear_icon_cache();
                with(|d| {
                    d.invalidate_icons();
                    d.refresh();
                    d.render();
                });
            } else {
                with(|d| d.render());
            }
            sync_appbar();
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0 {
                crate::end_session();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            crate::quit("closed by another program");
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => {
            if msg == shellhook_msg() && msg != 0 {
                on_shell_hook(wp.0 as u32, HWND(lp.0 as *mut _));
                return LRESULT(0);
            }
            if msg == crate::taskbar_created_msg() && msg != 0 {
                if util::is_own_taskbar_created(lp) {
                    return LRESULT(0); // our own broadcast (tray start), not an Explorer restart
                }
                // Explorer restarted: re-register our app bar, auto-hide and hide the new taskbar.
                crate::taskbar::reapply();
                let reserve = with(|d| d.cfg.reserve_space).unwrap_or(false);
                if reserve {
                    crate::shellq::register(hwnd);
                    sync_appbar();
                    // A just-started Explorer can drop this: without it a maximized window covers
                    // the whole monitor, reads as full screen, and the Dock stays hidden.
                    SetTimer(Some(hwnd), T_APPBAR_RENEW, 3000, None);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

// ---------------------------------------------------------------- win event hooks

/// The process to hook title changes in now, if it differs from `hooked`. Never 0 (that hooks
/// every process: some apps rename objects over a hundred times a second) nor Glasspier itself.
fn name_hook_change(hooked: u32, fg_pid: u32, own_pid: u32) -> Option<u32> {
    (fg_pid != 0 && fg_pid != own_pid && fg_pid != hooked).then_some(fg_pid)
}

/// Only the foreground window's title is shown (in the menu bar), so title changes are watched
/// in the foreground app's process alone instead of system-wide.
fn follow_foreground_names(fg: HWND) {
    let mut pid = 0u32;
    if !fg.is_invalid() {
        unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
    }
    let (hooked, old) = NAME_HOOK.with(|c| c.get());
    let Some(pid) = name_hook_change(hooked, pid, std::process::id()) else { return };
    unsafe {
        if old != 0 {
            let _ = UnhookWinEvent(HWINEVENTHOOK(old as *mut _));
        }
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let h = SetWinEventHook(EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE, None, Some(win_event), pid, 0, flags);
        NAME_HOOK.with(|c| c.set(if h.is_invalid() { (0, 0) } else { (pid, h.0 as isize) }));
    }
}

fn unhook_names() {
    let (_, h) = NAME_HOOK.with(|c| c.replace((0, 0)));
    if h != 0 {
        unsafe {
            let _ = UnhookWinEvent(HWINEVENTHOOK(h as *mut _));
        }
    }
}

pub(crate) unsafe extern "system" fn win_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    let _prof = crate::prof::Scope::new("winevent", event, (id_object == OBJID_WINDOW.0 && id_child == 0) as usize);
    if event == EVENT_SYSTEM_FOREGROUND {
        follow_foreground_names(hwnd);
        util::observe_start_window_event(hwnd, true, false);
        crate::tray::note_foreground(hwnd);
        util::notify_window_activity();
        request_foreground();
        crate::menubar::request_foreground();
        // Avoid full EnumWindows refresh on ordinary focus switches between already-known windows.
        if !hwnd.is_invalid() {
            let root = GetAncestor(hwnd, GA_ROOTOWNER);
            let known = is_top_level_known(hwnd) || (!root.is_invalid() && is_top_level_known(root));
            if !known {
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                let app_window = ex & WS_EX_APPWINDOW.0 != 0;
                if app_window || (ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) == 0) {
                    request_refresh();
                }
            }
        }
        return;
    }
    if id_object != OBJID_WINDOW.0 || id_child != CHILDID_SELF as i32 || hwnd.is_invalid() {
        return;
    }
    if event == EVENT_SYSTEM_MINIMIZEEND {
        util::fit_restored_window(hwnd);
        return;
    }
    if event == EVENT_OBJECT_DESTROY && id_object == OBJID_WINDOW.0 && id_child == 0 {
        util::fit_forget(hwnd);
        crate::tray::window_gone(hwnd);
    }
    if event == EVENT_OBJECT_NAMECHANGE {
        if hwnd == GetForegroundWindow() {
            crate::menubar::request_title_refresh();
        }
        return;
    }
    if event == EVENT_OBJECT_CLOAKED || event == EVENT_OBJECT_HIDE {
        util::observe_start_window_event(hwnd, false, true);
    }
    // Explorer shows its taskbar again (after restarting, or a settings change): hide it now,
    // not at the next check up to 2.5 s later.
    if event == EVENT_OBJECT_SHOW && crate::taskbar::is_taskbar_class(&util::class_name(hwnd)) {
        crate::taskbar::hide_shown(hwnd);
        return;
    }
    // show / hide / destroy / (un)cloak of top-level windows
    if event == EVENT_OBJECT_DESTROY || GetAncestor(hwnd, GA_ROOT) == hwnd {
        if event == EVENT_OBJECT_DESTROY && !is_top_level_known(hwnd) {
            return;
        }
        // Skip tooltips, dropdown popups and non-activating overlays that cannot appear on the Dock.
        if matches!(
            event,
            EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED | EVENT_OBJECT_UNCLOAKED
        ) {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let app_window = ex & WS_EX_APPWINDOW.0 != 0;
            if !app_window && (ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0) && !is_top_level_known(hwnd) {
                return;
            }
        }
        if event == EVENT_OBJECT_SHOW {
            util::notify_window_activity();
        }
        request_refresh();
    }
}

fn is_top_level_known(h: HWND) -> bool {
    DOCKS.with(|d| d.try_borrow().map(|g| g.iter().any(|x| x.entries.iter().any(|e| e.windows.contains(&h)))).unwrap_or(true))
}

fn shellhook_msg() -> u32 {
    static M: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *M.get_or_init(|| unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) })
}

const HSHELL_WINDOWACTIVATED: u32 = 4;
const HSHELL_RUDEAPPACTIVATED: u32 = 0x8004;
const HSHELL_FLASH: u32 = 0x8006;

fn on_shell_hook(code: u32, h: HWND) {
    match code {
        HSHELL_FLASH => {
            if h == unsafe { GetForegroundWindow() } {
                return;
            }
            if attention::flash(h) {
                // first flash: bounce the app's icon a few times
                with_all(|d| {
                    if let Some(e) = d.entries.iter().find(|e| e.windows.contains(&h)) {
                        let key = e.key.clone();
                        d.attn_bounce.retain(|(k, _)| k != &key);
                        d.attn_bounce.push((key, Instant::now()));
                        d.ensure_anim();
                    }
                    d.render();
                });
            }
        }
        HSHELL_WINDOWACTIVATED | HSHELL_RUDEAPPACTIVATED => {
            if attention::clear_flash(h) {
                with_all(|d| d.render());
            }
        }
        _ => {}
    }
}

fn install_hooks() {
    unsafe {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
            // a window dragged to another monitor moves to that monitor's dock
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            // a window first shown by restoring it from minimized: fit it if too big
            (EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZEEND),
        ];
        follow_foreground_names(GetForegroundWindow());
        HOOKS.with(|hooks| {
            let mut hooks = hooks.borrow_mut();
            for (lo, hi) in ranges {
                let h = SetWinEventHook(lo, hi, None, Some(win_event), 0, 0, flags);
                if !h.is_invalid() {
                    hooks.push(h);
                }
            }
        });
    }
}

// ---------------------------------------------------------------- creation

/// Monitors that get a dock (and a menu bar): all of them, or only the primary one.
pub fn bar_monitors(cfg: &Config) -> Vec<util::Monitor> {
    let mut v = util::monitors();
    if !cfg.all_monitors {
        v.truncate(1);
    }
    v
}

pub fn create(cfg: &Config) {
    util::register_class(w!("WinDock.Dock"), Some(wndproc));
    let mons = bar_monitors(cfg);
    let multi = mons.len() > 1;
    for (i, m) in mons.iter().enumerate() {
        create_one(cfg, m, i == 0, multi && !cfg.dock_all_windows);
    }
    install_hooks();
    elect_hub();
}

/// Which monitors lose and gain a bar, from the monitors that have one now to those that should.
#[derive(Debug, PartialEq)]
pub struct BarChanges {
    pub remove: Vec<String>,
    pub add: Vec<String>,
}

pub fn bar_changes(have: &[String], want: &[String]) -> BarChanges {
    BarChanges {
        remove: have.iter().filter(|d| !want.contains(d)).cloned().collect(),
        add: want.iter().filter(|d| !have.contains(d)).cloned().collect(),
    }
}

/// Monitors came or went, or changed: give each its dock. The docks of the monitors that stayed
/// are kept as they are (Glasspier used to restart here: every sleep or wake-up with an external
/// monitor made the Dock and the menu bar vanish and the Windows taskbar flash by).
pub fn sync_monitors(cfg: &Config, mons: &[util::Monitor]) {
    let want: Vec<String> = mons.iter().map(|m| m.device.clone()).collect();
    let changes = bar_changes(&monitor_devices(), &want);
    let gone: Vec<(HWND, bool)> = DOCKS.with(|d| {
        d.borrow().iter().filter(|x| changes.remove.contains(&x.device)).map(|x| (x.hwnd, x.cfg.reserve_space)).collect()
    });
    for &(hwnd, reserve) in &gone {
        destroy_one(hwnd, reserve);
    }
    let own_windows_only = mons.len() > 1 && !cfg.dock_all_windows;
    DOCKS.with(|d| {
        let mut d = d.borrow_mut();
        d.retain(|x| !gone.iter().any(|(h, _)| *h == x.hwnd));
        for x in d.iter_mut() {
            x.own_windows_only = own_windows_only;
        }
    });
    for m in mons.iter().filter(|m| changes.add.contains(&m.device)) {
        create_one(cfg, m, hwnd_of(&DOCK_HWND).is_invalid(), own_windows_only);
    }
    if cfg.reserve_space {
        crate::shellq::space_changes(); // (the docks that stay ask for theirs only once laid out)
    }
    // the primary monitor's dock comes first: it is the hub
    DOCKS.with(|d| d.borrow_mut().sort_by_key(|x| want.iter().position(|w| *w == x.device)));
    elect_hub();
    relayout(mons);
    perform_refresh_all(); // windows moved to the monitors that are left
}

/// Make the first dock the hub, the window that gets the app-wide messages and timer. What was asked
/// for while there was none is lost (`forget_pending`): its callers refresh all docks themselves.
fn elect_hub() {
    let Some(hub) = DOCKS.with(|d| d.borrow().first().map(|x| x.hwnd)) else { return };
    let docks: Vec<HWND> = DOCKS.with(|d| d.borrow().iter().map(|x| x.hwnd).collect());
    unsafe {
        for h in docks.into_iter().filter(|h| *h != hub) {
            let _ = DeregisterShellHookWindow(h);
            let _ = KillTimer(Some(h), T_TASKBAR);
            let _ = KillTimer(Some(h), T_IDENTITY);
        }
        DOCK_HWND.store(hub.0 as isize, Ordering::SeqCst);
        forget_pending();
        request_foreground();
        // shell hook: HSHELL_FLASH when an app flashes its taskbar button (new message…)
        let _ = RegisterShellHookWindow(hub);
        crate::elevation::allow_messages(hub, &[shellhook_msg()]);
        SetTimer(Some(hub), T_TASKBAR, 2500, None);
    }
    apps::announce_finished_icons(hub);
}

/// Requests still queued for a hub that is gone would keep these set forever: badges, progress,
/// new windows and full-screen hiding would stop updating.
fn forget_pending() {
    REFRESH_PENDING.store(false, Ordering::SeqCst);
    FG_PENDING.store(false, Ordering::SeqCst);
    REDRAW_PENDING.store(false, Ordering::SeqCst);
}

fn destroy_one(hwnd: HWND, reserve: bool) {
    if reserve {
        crate::shellq::remove(hwnd);
    }
    unsafe {
        if hwnd == hwnd_of(&DOCK_HWND) {
            let _ = DeregisterShellHookWindow(hwnd);
            DOCK_HWND.store(0, Ordering::SeqCst);
            forget_pending();
        }
        filedrop::unregister(hwnd);
        let _ = DestroyWindow(hwnd);
    }
}

fn create_one(cfg: &Config, m: &util::Monitor, primary: bool, own_windows_only: bool) {
    unsafe {
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("WinDock.Dock"),
            w!("Glasspier Dock"),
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
            DOCK_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        }
        crate::elevation::allow_messages(hwnd, &[crate::taskbar_created_msg(), WM_APP_APPBAR, WM_CLOSE, WM_APP_SETTINGS]);

        let dock = Dock::new(hwnd, m, cfg, own_windows_only);
        DOCKS.with(|d| d.borrow_mut().push(dock));
        with_hwnd(hwnd, |d| {
            d.update_metrics();
            d.refresh();
            d.update_metrics();
            d.render();
        });
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if cfg.reserve_space {
            crate::shellq::register(hwnd);
            sync_appbar_of(hwnd);
        }
        SetTimer(Some(hwnd), T_REFRESH, 10_000, None);
        // coalescable: Windows may batch this wake-up with others (it only watches for drags)
        SetCoalescableTimer(Some(hwnd), T_SPRING, 100, None, 50);
        if std::env::var_os("GLASSPIER_FAKE_CURSOR").is_some() && primary {
            with_hwnd(hwnd, |d| d.ensure_anim());
        }
        filedrop::register(hwnd);
    }
}

pub fn destroy() {
    preview::hide();
    unhook_names();
    HOOKS.with(|hooks| {
        for h in hooks.borrow_mut().drain(..) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
    });
    let docks: Vec<(HWND, bool)> =
        DOCKS.with(|d| d.borrow().iter().map(|x| (x.hwnd, x.cfg.reserve_space)).collect());
    for (hwnd, reserve) in docks {
        destroy_one(hwnd, reserve);
    }
    DOCKS.with(|d| d.borrow_mut().clear());
    DOCK_HWND.store(0, Ordering::SeqCst);
    forget_pending();
}

/// Device names of the monitors that have a dock, to notice monitors being (dis)connected.
pub fn monitor_devices() -> Vec<String> {
    DOCKS.with(|d| d.borrow().iter().map(|x| x.device.clone()).collect())
}

/// Balanced vertical padding inside/under the Dock pill: `(top_pad, bot_pad, bottom_margin)`.
fn dock_vertical_pads(scale: f32) -> (f32, f32, f32) {
    ((5.5 * scale).round(), (7.5 * scale).round(), (2.0 * scale).round())
}

/// Reserved AppBar thickness at the bottom edge of the screen.
fn dock_appbar_thickness(panel_h: f32, bottom_margin: f32, scale: f32) -> i32 {
    (panel_h + bottom_margin + 1.0 * scale).ceil() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::{SettingsFile, THREE_PINS};
    use crate::util::tests::on_an_empty_desktop;

    fn monitor(device: &str) -> util::Monitor {
        util::Monitor { handle: Default::default(), rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, scale: 1.0, primary: true, device: device.into() }
    }

    #[test]
    fn a_pin_made_after_the_settings_file_was_unreadable_leaves_the_others() {
        // (the file when Glasspier starts, and whether another program holds it then)
        let pins = |at_start: &'static str, held: bool| {
            on_an_empty_desktop(move || {
                let file = SettingsFile::new(at_start);
                let lock = held.then(|| file.lock());
                let mut d = Dock::new(HWND::default(), &monitor("D1"), &config::load(), false);
                (d.cfg.trash_button, d.cfg.desktop_button) = (false, false);
                drop(lock);
                file.write(THREE_PINS);
                add_pin(&mut d, r"C:\new.exe".into());
                d.pins_changed();
                let shown: Vec<String> = d.entries.iter().filter_map(|e| e.pin.clone()).collect();
                (config::load().pinned, shown)
            })
        };
        let all = [r"C:\a.exe", r"C:\b.exe", r"C:\c.exe", r"C:\new.exe"].map(String::from).to_vec();
        assert_eq!(pins(THREE_PINS, false), (all.clone(), all.clone()));
        assert_eq!(pins(THREE_PINS, true), (all.clone(), all.clone()), "held by another program at the start");
        assert_eq!(pins("pinned = [", false), (all.clone(), all), "with a mistake the user corrected");
    }

    /// Message-only windows as docks on these monitors.
    fn add_docks(devices: &[&str], cfg: &Config) -> Vec<HWND> {
        let windows: Vec<HWND> = devices
            .iter()
            .map(|_| unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap() })
            .collect();
        DOCKS.with(|d| d.borrow_mut().extend(windows.iter().zip(devices).map(|(h, m)| Dock::new(*h, &monitor(m), cfg, false))));
        windows
    }

    // One test, as what was asked for is kept in statics.
    #[test]
    fn a_new_hub_hears_of_changes_whatever_was_asked_for_before() {
        on_an_empty_desktop(|| {
            let cfg = Config { reserve_space: false, trash_button: false, desktop_button: false, ..Default::default() };
            let hears = |hub: HWND| {
                let posted = |msg| unsafe { PeekMessageW(&mut MSG::default(), Some(hub), msg, msg, PM_REMOVE).as_bool() };
                while posted(WM_APP_REFRESH) || posted(WM_APP_REDRAW) {}
                request_refresh();
                request_redraw();
                (posted(WM_APP_REFRESH), posted(WM_APP_REDRAW))
            };
            // Glasspier started while every display was off: windows come and go before there is a dock
            request_refresh();
            request_redraw();
            let first = add_docks(&["D1"], &cfg);
            elect_hub();
            assert_eq!(hears(first[0]), (true, true), "the first dock");

            // the hub's monitor and another one go; something changes before there is a new hub
            add_docks(&["D2", "D3"], &cfg);
            destroy_one(first[0], false);
            request_refresh();
            request_redraw();
            sync_monitors(&cfg, &[monitor("D3")]);
            let left = hwnd_of(&DOCK_HWND);
            assert_eq!(monitor_devices(), ["D3"]);
            assert_eq!(hears(left), (true, true), "the dock that is left");
            destroy();
        });
    }

    /// An app that draws its own title bar, so its content is as big as its window. Maximized it takes
    /// the whole screen, as it does while nothing else has its place there.
    unsafe extern "system" fn app_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_NCCALCSIZE => return LRESULT(0),
            WM_GETMINMAXINFO => {
                let (mon, _) = util::primary_monitor();
                let info = &mut *(lp.0 as *mut MINMAXINFO);
                info.ptMaxPosition = POINT::default();
                info.ptMaxSize = POINT { x: mon.right, y: mon.bottom };
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(h, msg, wp, lp)
    }

    #[test]
    fn a_maximized_window_that_has_yet_to_make_room_for_the_dock_does_not_hide_it() {
        if !util::tests::alone("dock::tests::a_maximized_window_that_has_yet_to_make_room_for_the_dock_does_not_hide_it") {
            return;
        }
        let wait = || unsafe {
            let (start, mut msg) = (Instant::now(), MSG::default());
            while start.elapsed().as_millis() < 300 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let window = |class, style, r: RECT| unsafe {
            util::register_class(class, Some(app_proc));
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), style, r.left, r.top, w, h, None, None, Some(util::hinstance()), None).unwrap();
            let _ = ShowWindow(h, if style.contains(WS_MAXIMIZE) { SW_MAXIMIZE } else { SW_SHOW });
            h
        };
        let mon = util::monitors()[0].rect;
        // paused: no bars, the whole screen is the apps' (the taskbar hides itself from now on)
        let app = window(w!("App"), WS_CAPTION | WS_THICKFRAME | WS_MAXIMIZE, mon);
        let settings = window(w!("WinDock.Settings"), WS_OVERLAPPEDWINDOW, RECT { left: 100, top: 100, right: 500, bottom: 400 });
        let mut covers = RECT::default();
        unsafe { GetWindowRect(app, &mut covers).unwrap() };
        assert!(unsafe { IsZoomed(app).as_bool() } && covers == mon, "{covers:?} on {mon:?}");

        let cfg = Config { reserve_space: true, all_monitors: false, trash_button: false, desktop_button: false, ..Default::default() };
        create(&cfg);
        let _ = unsafe { KillTimer(Some(hwnd_of(&DOCK_HWND)), T_TASKBAR) }; // (looks at the real free space)
        let shown = || unsafe { IsWindowVisible(hwnd_of(&DOCK_HWND)).as_bool() };
        wait();
        assert!(shown(), "on again, from Settings");
        unsafe { DestroyWindow(settings).unwrap() };
        request_foreground();
        wait();
        assert!(shown(), "on again, from the taskbar's icon");

        // full screen in the same moment: a window without a title bar
        let video = window(w!("App"), WS_POPUP, mon);
        request_foreground();
        wait();
        assert!(!shown(), "a video");
        unsafe { DestroyWindow(video).unwrap() };
        request_foreground();
        wait();
        assert!(shown(), "the video is over");

        // the space is lost later on: the whole screen counts as full screen until it is asked for again
        let lost = || {
            crate::shellq::room_made();
            request_foreground();
            wait();
            assert!(!shown(), "no space for the Dock");
        };
        lost();
        util::post(&DOCK_HWND, crate::taskbar_created_msg());
        wait();
        assert!(shown(), "Explorer started again");
        lost();
        sync_monitors(&cfg, &bar_monitors(&cfg));
        wait();
        assert!(shown(), "the monitors changed");
        destroy();
    }

    /// By hand: what one picture of the dock costs while the mouse runs along its icons.
    #[test]
    #[ignore]
    fn speed() {
        let screen = util::Monitor { rect: RECT { left: 0, top: 0, right: 2880, bottom: 1800 }, scale: 2.0, ..util::monitors().remove(0) };
        let icon = crate::apps::icon_for("shell:Desktop", 96, 256);
        let apps: Vec<SampleApp> = (0..14).map(|i| ("An app", icon.clone(), (i % 2) as u8, None)).collect();
        let mut d = sample(&Config::default(), &screen, &apps);
        (d.hover, d.hovering) = (1.0, true);
        let mut ms: Vec<f32> = (0..120).map(|i| {
            let t = Instant::now();
            d.mouse_x = d.panel.0 + d.panel.2 * i as f32 / 120.0;
            d.render();
            t.elapsed().as_secs_f32() * 1000.0
        }).collect();
        // (the first one reads the fonts)
        println!("the first {:.1} ms", ms.remove(0));
        ms.sort_by(f32::total_cmp);
        println!("dock {} x {}: middle {:.2} ms, worst {:.2} ms", d.win_w, d.win_h, ms[60], ms[118]);
    }

    #[test]
    fn only_the_bars_of_monitors_that_came_or_went_change() {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // the external monitor sleeps, then wakes up
        assert_eq!(bar_changes(&v(&["D1", "D2"]), &v(&["D1"])), BarChanges { remove: v(&["D2"]), add: vec![] });
        assert_eq!(bar_changes(&v(&["D1"]), &v(&["D1", "D2"])), BarChanges { remove: vec![], add: v(&["D2"]) });
        // another monitor became the primary one: nothing to rebuild
        assert_eq!(bar_changes(&v(&["D1", "D2"]), &v(&["D2", "D1"])), BarChanges { remove: vec![], add: vec![] });
        // lid closed: only the external monitor is left
        assert_eq!(bar_changes(&v(&["D1"]), &v(&["D2"])), BarChanges { remove: v(&["D1"]), add: v(&["D2"]) });
    }

    #[test]
    fn compact_dock_reserves_less_height_than_windows_taskbar_at_32px_icons() {
        let (top_pad, bot_pad, margin) = dock_vertical_pads(1.0);
        let panel_h = 32.0 + top_pad + bot_pad;
        let thickness = dock_appbar_thickness(panel_h, margin, 1.0);
        assert!(top_pad >= 5.0 && bot_pad >= 7.0);
        assert!(thickness <= 49, "thickness={thickness}");
    }

    #[test]
    fn a_drag_from_another_app_is_a_drag_that_did_not_start_on_the_dock() {
        assert!(drag_from_other_app(true, false, false));
        assert!(!drag_from_other_app(false, false, false), "no drag under way");
        assert!(!drag_from_other_app(true, true, false), "press on a dock icon");
        assert!(!drag_from_other_app(true, false, true), "dragging a dock icon");
    }

    #[test]
    fn a_drag_resting_on_a_multi_window_app_offers_its_windows_to_pick() {
        assert_eq!(spring_action(1, true), SpringAct::Raise);
        assert_eq!(spring_action(3, true), SpringAct::Pick);
        // with previews turned off there is nothing to pick from: bring up the frontmost
        assert_eq!(spring_action(3, false), SpringAct::Raise);
    }

    #[test]
    fn title_changes_are_followed_only_in_the_foreground_app() {
        let own = 1;
        assert_eq!(name_hook_change(0, 100, own), Some(100), "first foreground app");
        assert_eq!(name_hook_change(100, 100, own), None, "same app: keep the hook");
        assert_eq!(name_hook_change(100, 200, own), Some(200), "switched app");
        // pid 0 would hook every process again; Glasspier's own windows need no hook
        assert_eq!(name_hook_change(100, 0, own), None);
        assert_eq!(name_hook_change(100, own, own), None);
    }

    #[test]
    fn no_window_preview_while_something_is_dragged_over_the_dock() {
        assert!(previews_shown(true, false, false, false));
        assert!(!previews_shown(false, false, false, false), "previews turned off");
        assert!(!previews_shown(true, true, false, false), "dragging a dock icon");
        assert!(!previews_shown(true, false, true, false), "OLE file drag");
        // a file dragged from the desktop to an elevated dock: the preview would cover the
        // window the file is meant for, and it cannot take the drop itself
        assert!(!previews_shown(true, false, false, true), "drag from another app");
    }

    #[test]
    fn a_click_that_closed_start_or_a_panel_does_not_minimize_the_app_that_got_the_focus_back() {
        let h = |n: isize| HWND(n as *mut _);
        assert_eq!(front_index(&[h(1), h(2)], h(2), h(2), false), Some(1));
        assert_eq!(front_index(&[h(1)], h(9), h(1), false), Some(0), "a dialog of its window");
        assert_eq!(front_index(&[h(1)], h(3), h(3), false), None);
        assert_eq!(front_index(&[h(1)], h(1), h(1), true), None, "Start was in front, not the app");
    }

    /// Windows lets a click activate a WS_EX_NOACTIVATE window when its own program is in front:
    /// a click on Glasspier's icon then found the Dock in front, not the window it was to minimize.
    #[test]
    fn a_click_on_the_bar_leaves_the_focus_where_it_is() {
        let answer = unsafe { wndproc(HWND::default(), WM_MOUSEACTIVATE, WPARAM(0), LPARAM(0)) };
        assert_eq!(answer.0, MA_NOACTIVATE as isize);
    }

    #[test]
    fn win11_click_action_opens_preview_for_multi_window_apps_instead_of_cycling() {
        assert_eq!(decide_click_action(0, None, false, false), ClickAction::Launch);
        assert_eq!(decide_click_action(2, None, false, true), ClickAction::Launch);
        assert_eq!(decide_click_action(1, None, false, false), ClickAction::Focus(0));
        assert_eq!(decide_click_action(1, Some(0), true, false), ClickAction::Focus(0));
        assert_eq!(decide_click_action(1, Some(0), false, false), ClickAction::Minimize(0));
        // Multi-window apps ALWAYS toggle preview, whether background or foreground
        assert_eq!(decide_click_action(2, None, false, false), ClickAction::TogglePreview);
        assert_eq!(decide_click_action(2, Some(0), false, false), ClickAction::TogglePreview);
        assert_eq!(decide_click_action(3, Some(1), false, false), ClickAction::TogglePreview);
    }

    #[test]
    fn the_dock_end_fits_show_desktop_and_the_bin() {
        assert_eq!(tail_slot_width(false, false, 48.0, 12.0, 9.0), 0.0);
        assert_eq!(tail_slot_width(false, true, 48.0, 12.0, 9.0), 69.0);
        assert_eq!(tail_slot_width(true, false, 48.0, 12.0, 9.0), 69.0);
        assert_eq!(tail_slot_width(true, true, 48.0, 12.0, 9.0), 129.0);
    }

    #[test]
    fn icon_draw_rect_insets_and_centers_icon_inside_unchanged_slot() {
        let (rx, ry, rsz) = icon_draw_rect(100.0, 20.0, 64.0, ICON_VISUAL_SCALE);
        assert!(rsz < 64.0 && rsz >= 50.0, "rsz={rsz}");
        assert_eq!(rx - 100.0, ry - 20.0);
        assert!(((rx + rsz / 2.0) - 132.0).abs() <= 1.0);

        let (fx, fy, fsz) = icon_draw_rect(100.0, 20.0, 64.0, 1.0);
        assert_eq!((fx, fy, fsz), (100.0, 20.0, 64.0));

        let (_, _, csz) = icon_draw_rect(100.0, 20.0, 64.0, 0.72);
        assert!(csz < rsz && csz >= 44.0, "csz={csz}");
    }

    #[test]
    fn mousemove_throttles_high_polling_mice_without_adding_first_frame_latency() {
        // Fresh hover entry (no timer, no recent render) renders immediately
        assert!(should_render_mousemove(0, None));
        assert!(should_render_mousemove(0, Some(20)));
        // High-polling mouse bursts (<16ms since last render) or active timer defer to T_ANIM
        assert!(!should_render_mousemove(0, Some(2)));
        assert!(!should_render_mousemove(16, Some(50)));
        assert!(!should_render_mousemove(33, Some(50)));
    }

    #[test]
    fn bounce_stops_reliably_after_first_hop_once_running() {
        assert!(should_keep_bounce(0.2, false));
        assert!(should_keep_bounce(0.2, true));
        assert!(should_keep_bounce(0.9, false));
        assert!(!should_keep_bounce(1.5, false));
        // Even if startup lag skipped past 0.56s, stops immediately once running & >= 0.5s
        assert!(!should_keep_bounce(0.58, true));
    }

    #[test]
    fn edge_button_click_survives_magnification_shift_and_slight_upward_drift() {
        // Panel shifted left by 30px during click so hit_now became false, cursor barely moved -> still clicks
        assert!(edge_button_click_matches(false, (520.0, 1750.0), (522.0, 1750.0), 48.0, 90.0));
        // Slight upward hand drift (60px above bottom pill) under mouse capture -> still clicks
        assert!(edge_button_click_matches(true, (536.0, 1750.0), (536.0, 1690.0), 64.0, 90.0));
        assert!(edge_button_click_matches(false, (536.0, 1750.0), (540.0, 1690.0), 64.0, 90.0));
        // Dragging far sideways or far up into the screen cancels intentionally
        assert!(!edge_button_click_matches(false, (520.0, 1750.0), (620.0, 1750.0), 48.0, 90.0));
        assert!(!edge_button_click_matches(true, (536.0, 1750.0), (536.0, 1550.0), 64.0, 90.0));
    }

    #[test]
    fn refresh_debounce_runs_first_event_immediately_and_coalesces_bursts() {
        assert_eq!(refresh_debounce_wait_ms(None), 0);
        assert_eq!(refresh_debounce_wait_ms(Some(50)), 0);
        assert_eq!(refresh_debounce_wait_ms(Some(200)), 0);
        assert_eq!(refresh_debounce_wait_ms(Some(10)), 40);
        assert_eq!(refresh_debounce_wait_ms(Some(45)), 10);
    }

    #[test]
    fn dock_side_pad_shrinks_when_magnification_is_disabled() {
        assert_eq!(dock_side_pad(1.0, 2.0), 200.0);
        assert_eq!(dock_side_pad(1.5, 2.0), 520.0);
    }
}
