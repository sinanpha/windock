//! The window of the macOS-style panels: one at a time, right under the Menu Bar. What it shows is
//! in `panel_ui.rs`; here are the window, the mouse and what a click does.

use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tiny_skia::{Pixmap, PixmapMut};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::Ime::{ImmAssociateContext, HIMC};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps::{self, IconLookup};
use crate::controls::{self, same_switch, Do, Worker};
use crate::gfx::{self, Canvas};
use crate::glass::{self, Backdrop};
use crate::notices::Watcher;
use crate::glide::Glide;
use crate::panel_ui::{Act, Area, Entry, Model, Page, Slider, Tile, Ui, View, whole_percent, within_years, ART, ART_RADIUS, NOTICE_ICON, SIZE, WIDTH};
use crate::wifi_join::{Joining, Key};
use crate::{sysinfo, tooltip, util};

const T_POLL: usize = 1;
const T_FADE: usize = 2;
const T_SLIDE: usize = 3;
const T_GLIDE: usize = 4;
/// A dragged slider moves this often: twice a picture of the screen, or its steps are uneven. A mouse
/// may tell a thousand times a second where it is.
const FRAME: Duration = Duration::from_millis(7);
const WM_STATE: u32 = WM_APP + 40;
const WM_NOTICES: u32 = WM_APP + 41;

/// From the bar to the panel and from the panel to the screen's edge, in points. The window is
/// larger than the panel by as much, for the shadows.
const MARGIN: f32 = 10.0;
/// The wheel by one notch, in points.
const NOTCH: f32 = 64.0;
/// How long what a click asked for is shown before Windows says so too.
const TRUST: Duration = Duration::from_millis(2500);
/// (the worker gives up earlier)
const JOIN_TIME: Duration = Duration::from_secs(20);
/// Headphones that are there take three to six seconds.
const LINK_TIME: Duration = Duration::from_secs(12);

/// Where on which screen a panel opens.
#[derive(Clone, Copy)]
pub struct Place {
    pub mon: RECT,
    pub scale: f32,
    /// The clicked button (screen).
    pub button: RECT,
}

impl Place {
    /// Pixels of one point of a panel.
    fn unit(&self) -> f32 {
        self.scale * SIZE
    }
}

/// The copy of the screen behind a panel, made while the button is still held down.
struct Ahead {
    of: (i32, i32, i32, i32),
    at: Instant,
    rx: Receiver<Option<Backdrop>>,
}

struct Panel {
    hwnd: HWND,
    visible: bool,
    /// The page the bar's button opened.
    root: Page,
    place: Place,
    model: Model,
    worker: Option<Worker>,
    watcher: Option<Watcher>,
    canvas: Canvas,
    /// The glass below the contents, as long as `base_of` is what is to be drawn.
    base: Option<Pixmap>,
    /// Only the sheet, while the page is higher than the panel.
    rim: Option<Pixmap>,
    base_of: (Vec<Tile>, i32, (i32, i32)),
    rim_of: (Page, (i32, i32)),
    backdrop: Option<Backdrop>,
    ahead: Option<Ahead>,
    /// The right edge and the top of the page (screen).
    corner: (i32, i32),
    /// The window (screen).
    at: RECT,
    page_h: f32,
    scroll: f32,
    glide: Glide,
    hits: Vec<(Area, Act)>,
    hover: Option<Act>,
    /// Where the mouse is in the window.
    mouse: Option<(i32, i32)>,
    pressed: Option<Act>,
    /// The slider that is dragged, its track, and how far from the knob's middle it was taken.
    sliding: Option<(Slider, Area, f32)>,
    /// When the slider last moved, and where to since then.
    slid: Instant,
    late: Option<(Slider, f32)>,
    /// What was asked for and may not be so yet.
    asked: Vec<(Do, Instant)>,
    joining_since: Instant,
    linking_since: Instant,
    links: u32,
    /// Counts the clicks on networks.
    joins: u32,
    esc_was_down: bool,
    /// What a touchpad turned the wheel by and was not a whole notch yet.
    turned: f32,
    art_of: Option<Arc<Vec<u8>>>,
    alpha: u8,
    tracking: bool,
    was_btn_down: bool,
    fg_at_open: HWND,
    ticks: u32,
}

/// What is left to do for a click once the panel is not borrowed any more.
#[derive(Debug, PartialEq)]
enum Then {
    Nothing,
    /// Close the panel and open this.
    Launch(String),
    /// Close the panel and press these keys.
    Keys(Vec<VIRTUAL_KEY>),
    /// Remember the round buttons: before and after a click.
    Save(Vec<String>, Vec<String>),
    /// Take the keyboard.
    Type,
}

/// What a turn of the wheel does.
#[derive(Debug, PartialEq)]
enum Wheel {
    Scroll(f32),
    /// Show the spare buttons, or hide them.
    More(bool),
    Nothing,
}

/// Whole notches out of the small steps of a touchpad; `rest` keeps what is left.
fn whole(rest: &mut f32, notches: f32) -> i32 {
    // (the other way: from the start)
    if *rest * notches < 0.0 {
        *rest = 0.0;
    }
    *rest += notches;
    let n = rest.trunc();
    *rest -= n;
    n as i32
}

/// A page that is higher than the panel scrolls; at its ends the wheel opens and closes the spare
/// buttons. `more`: whether they are shown, None: this page has none.
fn wheel(notches: f32, scroll: f32, most: f32, more: Option<bool>) -> Wheel {
    let to = (scroll - notches * NOTCH).clamp(0.0, most.max(0.0));
    match more {
        _ if to != scroll => Wheel::Scroll(to),
        Some(false) if notches < 0.0 => Wheel::More(true),
        Some(true) if notches > 0.0 => Wheel::More(false),
        _ => Wheel::Nothing,
    }
}

fn clipboard_text() -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT).ok().and_then(|h| {
            let h = HGLOBAL(h.0);
            let p = GlobalLock(h) as *const u16;
            if p.is_null() {
                return None;
            }
            // (no password is longer, whatever else was copied)
            let all = std::slice::from_raw_parts(p, (GlobalSize(h) / 2).min(256));
            let text = String::from_utf16_lossy(all.split(|c| *c == 0).next().unwrap_or(&[]));
            let _ = GlobalUnlock(h);
            Some(text)
        });
        let _ = CloseClipboard();
        text
    }
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Panel) -> R) -> Option<R> {
    PANEL.with(|p| p.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

/// The page a bar's button has open on the screen `mon`.
pub fn open_on(mon: &RECT) -> Option<Page> {
    PANEL.with(|p| p.try_borrow().ok().and_then(|g| g.as_ref().filter(|p| p.visible && p.place.mon == *mon).map(|p| p.root)))
}

pub fn hide() {
    with(|p| p.hide());
}

/// A click on a button of the bar.
pub fn toggle(page: Page, place: Place, tiles: Vec<String>) {
    if open_on(&place.mon) == Some(page) {
        hide();
        return;
    }
    ensure();
    let was_open = with(|p| std::mem::replace(&mut p.visible, false) && p.close()).unwrap_or(false);
    if was_open {
        // (what is behind is copied from the screen: without the old panel)
        unsafe {
            let _ = DwmFlush();
            let _ = DwmFlush();
        }
    }
    with(|p| p.open(page, place, tiles));
}

/// The button is held down and the panel opens once it is let go: copy the screen meanwhile.
pub fn prepare(page: Page, place: Place) {
    ensure();
    with(|p| p.look_ahead(page, place));
}

fn ensure() {
    if PANEL.with(|p| p.borrow().is_some()) {
        return;
    }
    unsafe {
        let class = w!("WinDock.Panel");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: util::hinstance(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED;
        let Ok(hwnd) = CreateWindowExW(style, class, w!("Glasspier Panel"), WS_POPUP, 0, 0, 1, 1, None, None, Some(util::hinstance()), None) else {
            return;
        };
        // passwords are typed as they are, without an input method
        ImmAssociateContext(hwnd, HIMC::default());
        PANEL.with(|p| {
            *p.borrow_mut() = Some(Panel::new(hwnd));
        });
    }
}

fn draw_sheet(backdrop: Option<&Backdrop>, pm: &mut PixmapMut, (x, y, w, h): (f32, f32, f32, f32), radius: f32, origin: (i32, i32), s: f32) {
    match (backdrop, tiny_skia::Rect::from_xywh(x, y, w, h)) {
        (Some(b), Some(r)) => b.sheet(pm, origin, r, radius, s),
        _ => gfx::fill_rrect(pm, x, y, w, h, radius, [44, 44, 52, 250]),
    }
}

/// How many threads draw the glass, for a few milliseconds.
fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
}

fn inside(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// Unix seconds and today's date.
fn now() -> (i64, (i32, i32, i32)) {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let t = unsafe { GetLocalTime() };
    (unix, (t.wYear as i32, t.wMonth as i32, t.wDay as i32))
}

fn week_start() -> i32 {
    let mut b = [0u16; 4];
    unsafe { GetLocaleInfoEx(windows::core::PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut b)) };
    (b[0] as i32 - '0' as i32).clamp(0, 6)
}

/// The right edge of a page `w` wide: the controls and notifications sit at the screen's edge, the
/// small ones begin under their button if they fit.
fn right_edge(page: Page, place: &Place, w: f32) -> i32 {
    let edge = place.mon.right - (MARGIN * place.unit()).round() as i32;
    match page {
        Page::Controls | Page::Notices => edge,
        _ => (place.button.left + (w * place.unit()).round() as i32).min(edge),
    }
}

impl Panel {
    fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            visible: false,
            root: Page::Controls,
            place: Place { mon: RECT::default(), scale: 1.0, button: RECT::default() },
            model: Model::default(),
            worker: None,
            watcher: None,
            canvas: Canvas::default(),
            base: None,
            rim: None,
            base_of: Default::default(),
            rim_of: (Page::Controls, (0, 0)),
            backdrop: None,
            ahead: None,
            corner: (0, 0),
            at: RECT::default(),
            page_h: 0.0,
            scroll: 0.0,
            glide: Glide::default(),
            hits: vec![],
            hover: None,
            mouse: None,
            pressed: None,
            sliding: None,
            slid: Instant::now(),
            late: None,
            asked: vec![],
            joining_since: Instant::now(),
            linking_since: Instant::now(),
            links: 0,
            joins: 0,
            esc_was_down: false,
            turned: 0.0,
            art_of: None,
            alpha: 255,
            tracking: false,
            was_btn_down: false,
            fg_at_open: HWND::default(),
            ticks: 0,
        }
    }

    fn open(&mut self, page: Page, place: Place, tiles: Vec<String>) {
        let started = Instant::now();
        let s = place.unit();
        let margin = MARGIN * s;
        self.root = page;
        self.place = place;
        let (unix, today) = now();
        let m = &mut self.model;
        m.page = page;
        m.back = false;
        m.editing = false;
        m.tiles = tiles;
        m.more = false;
        m.joining = None;
        m.entry = None;
        m.linking = None;
        m.unlinked = None;
        m.details = None;
        m.sure = false;
        m.all_nets = false;
        m.typing = false;
        m.all_apps = false;
        m.open_groups.clear();
        m.month = 0;
        m.view = View::Days;
        (m.now, m.today) = (unix, today);
        m.week_start = week_start();
        m.sys = sysinfo::poll();
        let top = place.button.bottom + margin.round() as i32;
        m.room = (place.mon.bottom - top) as f32 / s - MARGIN - page.pad() * 2.0;
        self.scroll = 0.0;
        self.hover = None;
        self.pressed = None;
        self.sliding = None;
        self.asked.clear();
        self.esc_was_down = util::key_state(&[VK_ESCAPE]) < 0;
        self.turned = 0.0;
        self.ticks = 0;
        self.base = None;

        // (the first look at how things are goes on while the screen is copied)
        if page == Page::Notices {
            self.watcher = Some(Watcher::start(self.hwnd, WM_NOTICES));
        } else {
            self.worker = Some(Worker::start(self.hwnd, WM_STATE));
        }
        let of = self.behind(page);
        self.corner = (of.0 + of.2 - margin as i32, top);
        self.backdrop = match self.ahead.take() {
            Some(a) if a.of == of && a.at.elapsed() < Duration::from_millis(1500) => a.rx.recv_timeout(Duration::from_millis(200)).ok().flatten(),
            _ => None,
        }
        .or_else(|| Backdrop::capture(of.0, of.1, of.2, of.3, s));

        if let Some(watcher) = &self.watcher {
            while watcher.list().is_none() && started.elapsed() < Duration::from_millis(200) {
                std::thread::sleep(Duration::from_millis(4));
            }
            self.model.notices = watcher.list();
            self.load_icons();
        }
        if let Some(worker) = &self.worker {
            if !self.model.state.known {
                self.model.state = controls::warmed().unwrap_or_default();
            }
            let first = !self.model.state.known;
            // The first time nothing is known yet: better a moment later than a panel that jumps.
            while first && !worker.state().known && started.elapsed() < Duration::from_millis(350) {
                std::thread::sleep(Duration::from_millis(4));
            }
            if first {
                self.model.state = worker.state();
            }
            self.new_art();
        }

        self.visible = true;
        self.was_btn_down = util::key_state(&util::MOUSE_BUTTONS) < 0;
        self.fg_at_open = unsafe { GetForegroundWindow() };
        self.alpha = 0;
        self.render();
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
            SetTimer(Some(self.hwnd), T_POLL, 50, None);
            SetTimer(Some(self.hwnd), T_FADE, util::FRAME_MS, None);
        }
        self.fade();
        util::post(&util::MENUBAR_HWND, util::WM_APP_REDRAW);
    }

    /// The part of the screen that may come to lie behind this page and those it leads to.
    fn behind(&mut self, page: Page) -> (i32, i32, i32, i32) {
        let (s, place) = (self.place.unit(), self.place);
        let margin = MARGIN * s;
        self.model.page = page;
        let (w, _) = Ui::measure(s).page(&self.model);
        let top = place.button.bottom + margin.round() as i32;
        let wide = (WIDTH * s + margin * 2.0) as i32;
        let left = right_edge(page, &place, w + page.pad() * 2.0) + margin as i32 - wide;
        (left, top - margin as i32, wide, place.mon.bottom - top + margin as i32)
    }

    fn look_ahead(&mut self, page: Page, place: Place) {
        if self.visible {
            return;
        }
        self.place = place;
        let of = self.behind(page);
        let (tx, rx) = channel();
        let s = place.unit();
        std::thread::spawn(move || tx.send(Backdrop::capture(of.0, of.1, of.2, of.3, s)));
        self.ahead = Some(Ahead { of, at: Instant::now(), rx });
    }

    /// Let go of everything that is only needed while it is open. True.
    fn close(&mut self) -> bool {
        self.stop_typing();
        self.visible = false;
        self.worker = None;
        self.watcher = None;
        self.backdrop = None;
        self.base = None;
        self.rim = None;
        self.base_of = Default::default();
        self.canvas.release();
        self.tracking = false;
        self.sliding = None;
        self.late = None;
        self.glide = Glide::default();
        self.hits.clear();
        self.model.icons.clear();
        self.model.notices = None;
        self.mouse = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_POLL);
            let _ = KillTimer(Some(self.hwnd), T_FADE);
            let _ = KillTimer(Some(self.hwnd), T_GLIDE);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        true
    }

    /// Forget what was typed and give the keyboard back to the window that had it.
    fn stop_typing(&mut self) {
        self.model.entry = None;
        self.model.typing = false;
        unsafe {
            if GetForegroundWindow() == self.hwnd && !self.fg_at_open.is_invalid() {
                let _ = SetForegroundWindow(self.fg_at_open);
            }
        }
    }

    fn typed(&mut self, c: char) {
        if !self.model.typing || self.model.joining.is_some() {
            return;
        }
        let Some(e) = &mut self.model.entry else { return };
        let enter = match c {
            // Ctrl+V
            '\u{16}' => {
                if let Some(t) = clipboard_text() {
                    e.paste(&t);
                }
                false
            }
            c => e.typed(c),
        };
        if enter && e.ready() {
            self.click(Act::Connect);
        }
        self.render();
    }

    /// Escape, once per press: first the password goes, then the panel.
    fn escape(&mut self) {
        self.esc_was_down = true;
        if self.model.entry.is_some() {
            self.stop_typing();
            self.render();
        } else {
            self.hide();
        }
    }

    fn join(&mut self, j: Joining) {
        self.joins += 1;
        self.joining_since = Instant::now();
        self.model.joining = Some(j.ssid.clone());
        if let Some(w) = &self.worker {
            w.send(Do::Join(Joining { n: self.joins, ..j }));
        }
    }

    fn leaf(&mut self, months: i32) {
        self.model.month = within_years(self.model.today, self.model.month + months);
    }

    /// `at`: where the mouse is in the window.
    fn turn_wheel(&mut self, notches: f32, at: (i32, i32)) {
        let (x, y) = self.page_point(at.0, at.1);
        if self.hits.iter().any(|(a, act)| *act == Act::Calendar && a.has(x, y)) {
            let n = whole(&mut self.turned, notches);
            if n != 0 {
                self.leaf(-n * self.model.view.step());
                self.hover = None;
                self.render();
            }
            return;
        }
        let m = &self.model;
        let more = (m.page == Page::Controls && !m.editing && m.spare().next().is_some()).then_some(m.more);
        match wheel(notches, self.glide.aim(self.scroll), self.page_h - m.room, more) {
            Wheel::Scroll(to) => {
                if self.glide.turn(self.scroll, to, notches.abs() < 1.0, Instant::now()) {
                    unsafe { SetTimer(Some(self.hwnd), T_GLIDE, util::FRAME_MS, None) };
                    self.glide_on();
                }
                return;
            }
            Wheel::More(on) => self.model.more = on,
            Wheel::Nothing => return,
        }
        self.hover = None;
        self.render();
    }

    /// One frame of scrolling.
    fn glide_on(&mut self) {
        match self.glide.step(self.scroll, 1.0 / self.place.unit(), Instant::now()) {
            Some(y) => {
                self.scroll = y;
                self.hover = None;
                self.render();
            }
            None => unsafe {
                let _ = KillTimer(Some(self.hwnd), T_GLIDE);
            },
        }
    }

    fn hide(&mut self) {
        if self.visible {
            self.close();
            util::post(&util::MENUBAR_HWND, util::WM_APP_REDRAW);
        }
    }

    fn fade(&mut self) {
        self.alpha = self.alpha.saturating_add(85);
        self.canvas.fade(self.hwnd, self.alpha);
        if self.alpha == 255 {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_FADE);
            }
            self.ready();
        }
    }

    /// What the first drag of a slider needs in a hurry.
    fn ready(&self) {
        if self.model.page == Page::Controls {
            crate::panel_ui::ready(self.place.unit());
        }
    }

    fn render(&mut self) {
        self.draw();
        // something else may have come under the mouse
        if let Some((x, y)) = self.mouse.filter(|_| self.visible && self.sliding.is_none()) {
            let over = self.act_at(x, y).map(|h| h.1);
            if over != self.hover {
                self.hover = over;
                self.draw();
            }
        }
    }

    fn draw(&mut self) {
        if !self.visible {
            return;
        }
        let s = self.place.unit();
        let mut ui = Ui::measure(s);
        let (w, h) = ui.page(&self.model);
        let shown_h = h.min(self.model.room);
        self.page_h = h;
        self.scroll = self.scroll.clamp(0.0, h - shown_h);
        let margin = (MARGIN * s).round() as i32;
        let around = (self.around() * s).round();
        let (pw, ph) = ((w * s + around * 2.0).round() as i32, (shown_h * s + around * 2.0).round() as i32);
        let (x, y) = (self.corner.0 + margin - pw, self.corner.1 - margin);
        self.at = RECT { left: x, top: y, right: x + pw, bottom: y + ph };
        let from = (around / s, around / s - self.scroll);

        let of = (ui.tiles, self.scroll.to_bits() as i32, (pw, ph));
        if self.base.is_none() || self.base_of != of {
            // (the sheet stays where it is while the page scrolls)
            let kept = self.base.is_some() && self.rim_of == (self.model.page, (pw, ph));
            let rim = self.rim.take().filter(|_| kept && h > shown_h);
            self.rim = rim.or_else(|| (h > shown_h).then(|| self.glass(&[], from, (x, y), (pw, ph), None)).flatten());
            self.rim_of = (self.model.page, (pw, ph));
            self.base = self.glass(&of.0, from, (x, y), (pw, ph), self.rim.as_ref());
            self.base_of = of;
        }
        let (Some(base), Some(mut pm)) = (&self.base, self.canvas.begin(pw, ph)) else { return };
        pm.data_mut().copy_from_slice(base.data());
        let mut ui = Ui::draw(&mut pm, s, from, self.hover.clone(), self.pressed.is_some() && self.pressed == self.hover);
        ui.page(&self.model);
        self.hits = ui.hits;
        // what is scrolled past the ends of the page does not run over the sheet's rim
        if let Some(rim) = &self.rim {
            let row = pw as usize * 4;
            let (n, all) = (around as usize * row, ph as usize * row);
            if self.scroll > 0.0 {
                pm.data_mut()[..n].copy_from_slice(&rim.data()[..n]);
            }
            if self.scroll < h - shown_h {
                pm.data_mut()[all - n..].copy_from_slice(&rim.data()[all - n..]);
            }
        }
        self.canvas.present(self.hwnd, x, y);
        if self.alpha < 255 {
            self.canvas.fade(self.hwnd, self.alpha);
        }
    }

    /// From the window's edge to the page.
    fn around(&self) -> f32 {
        MARGIN + self.model.page.pad()
    }

    /// The sheet and these tiles on it. `sheet`: the same without tiles, if there is one.
    fn glass(&self, tiles: &[Tile], from: (f32, f32), origin: (i32, i32), (pw, ph): (i32, i32), sheet: Option<&Pixmap>) -> Option<Pixmap> {
        let s = self.place.unit();
        let edge = (MARGIN * s).round();
        let (w, h) = (pw as f32 - edge * 2.0, ph as f32 - edge * 2.0);
        let (page, backdrop) = (self.model.page, self.backdrop.as_ref());
        glass::in_bands(pw.max(1) as u32, ph.max(1) as u32, threads(), |pm, down| {
            let (up, origin) = (down as f32, (origin.0, origin.1 + down));
            // Not to be seen, but the gaps between the tiles do not let clicks through to the window
            // behind.
            if let Some(sheet) = sheet {
                let row = pw as usize * 4;
                let from = &sheet.data()[down as usize * row..];
                let n = from.len().min(pm.data_mut().len());
                pm.data_mut()[..n].copy_from_slice(&from[..n]);
            } else {
                gfx::fill_rect(pm, edge, edge - up, w, h, [0, 0, 0, 1]);
            }
            if page.pad() > 0.0 && sheet.is_none() {
                draw_sheet(backdrop, pm, (edge, edge - up, w, h), page.radius() * s, origin, s);
            }
            for t in tiles {
                let (x, y) = (((t.at.x + from.0) * s).round(), ((t.at.y + from.1) * s).round() - up);
                let (w, h) = (t.at.w * s, t.at.h * s);
                // (its shadow is around it)
                if y > pm.height() as f32 + 12.0 * s || y + h < -12.0 * s {
                    continue;
                }
                if page.pad() == 0.0 {
                    draw_sheet(backdrop, pm, (x, y, w, h), t.radius * s, origin, s);
                } else if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w, h) {
                    glass::tile(pm, r, t.radius * s, s);
                }
            }
        })
    }

    /// A place in the window, in points of the page.
    fn page_point(&self, x: i32, y: i32) -> (f32, f32) {
        let s = self.place.unit();
        (x as f32 / s - self.around(), y as f32 / s - self.around() + self.scroll)
    }

    fn act_at(&self, x: i32, y: i32) -> Option<(Area, Act)> {
        let (x, y) = self.page_point(x, y);
        self.hits.iter().rev().find(|(a, _)| a.has(x, y)).cloned()
    }

    fn mouse_moved(&mut self, x: i32, y: i32) {
        self.mouse = Some((x, y));
        if let Some((which, track, grip)) = self.sliding.clone() {
            self.slide(which, track.along(self.page_point(x, y).0 - grip));
            return;
        }
        let hover = self.act_at(x, y).map(|h| h.1);
        if hover != self.hover {
            self.hover = hover;
            self.render();
        }
    }

    /// The mouse goes down on a slider.
    fn take_slider(&mut self, which: Slider, track: Area, x: i32, y: i32) {
        let grip = track.grip(self.model.level(&which), self.page_point(x, y).0);
        self.sliding = Some((which, track, grip));
        self.mouse_moved(x, y);
    }

    fn slide(&mut self, which: Slider, v: f32) {
        if self.slid.elapsed() < FRAME {
            self.late = Some((which, v));
            unsafe { SetTimer(Some(self.hwnd), T_SLIDE, FRAME.as_millis() as u32, None) };
            return;
        }
        self.late = None;
        self.slid = Instant::now();
        match which {
            Slider::Volume => {
                // (to set it takes up to 4 ms: as long as to draw the panel)
                if let Some(w) = &self.worker {
                    w.send(Do::Volume(v));
                }
                sysinfo::note_volume(v);
                self.model.sys.volume = Some((v, v <= 0.0));
            }
            Slider::Brightness => {
                self.model.dragged = Some(v);
                let b = whole_percent(v);
                if self.model.state.brightness != Some(b) {
                    self.ask(Do::Brightness(b));
                }
            }
            Slider::App(exe) => self.ask(Do::AppVolume(exe, v)),
        }
        self.render();
    }

    /// Go to where the slider was dragged meanwhile.
    fn catch_up(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_SLIDE);
        }
        if let Some((which, v)) = self.late.take() {
            self.slid = Instant::now().checked_sub(FRAME).unwrap_or(self.slid);
            self.slide(which, v);
        }
    }

    /// Have the worker do it, and show it done.
    fn ask(&mut self, d: Do) {
        self.model.state.apply(&d);
        self.asked.retain(|(a, _)| !same_switch(a, &d));
        self.asked.push((d.clone(), Instant::now()));
        if let Some(w) = &self.worker {
            w.send(d);
        }
    }

    /// What Windows says, with what was just asked for.
    fn new_state(&mut self) {
        let Some(mut state) = self.worker.as_ref().map(|w| w.state()) else { return };
        if !state.known && self.model.state.known {
            return;
        }
        self.asked.retain(|(_, t)| t.elapsed() < TRUST);
        self.asked.iter().for_each(|(d, _)| state.apply(d));
        // the network whose password is being typed does not go away because one look missed it
        if let Some(e) = &self.model.entry {
            if state.wifi == Some(true) && !state.networks.iter().any(|n| n.ssid == e.ssid) {
                state.networks.extend(self.model.state.networks.iter().find(|n| n.ssid == e.ssid).cloned());
            }
        }
        let mut news = false;
        if let Some(ssid) = self.model.joining.clone() {
            if state.ssid() == Some(&ssid) {
                self.model.joining = None;
                if self.model.entry.as_ref().is_some_and(|e| e.network() == ssid) {
                    self.stop_typing();
                }
                news = true;
            } else if state.failed == Some(self.joins) || self.joining_since.elapsed() > JOIN_TIME {
                self.model.joining = None;
                // ask for the password (again): the one Windows has may be an old one
                let key = state.networks.iter().find(|n| n.ssid == ssid).map(|n| n.key).unwrap_or_default();
                match &mut self.model.entry {
                    Some(e) if e.network() == ssid => e.failed = true,
                    None if matches!(key, Key::Password(..)) => self.model.entry = Some(Entry { ssid, key, failed: true, ..Default::default() }),
                    _ => {}
                }
                news = true;
            }
        }
        if let Some(id) = self.model.linking.clone() {
            let there = state.devices.iter().any(|d| d.id == id && d.connected);
            let lost = state.lost == Some(self.links) || self.linking_since.elapsed() > LINK_TIME || state.bluetooth != Some(true);
            if there || lost {
                self.model.linking = None;
                self.model.unlinked = (!there).then_some(id);
                news = true;
            }
        }
        if news || state != self.model.state {
            self.model.state = state;
            self.new_art();
            self.render();
        }
    }

    fn new_art(&mut self) {
        let art = self.model.state.media.as_ref().and_then(|m| m.art.clone());
        let same = match (&art, &self.art_of) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        };
        if !same {
            let px = (ART * self.place.unit()).round() as u32;
            self.model.art = art.as_ref().and_then(|a| gfx::decode_square(a, px)).map(|p| rounded(p, ART_RADIUS * self.place.unit()));
            self.art_of = art;
        }
    }

    fn new_notices(&mut self) {
        let Some(list) = self.watcher.as_ref().and_then(|w| w.list()) else { return };
        self.model.notices = Some(list);
        self.load_icons();
        self.render();
    }

    /// Icons of the apps with notifications come from the icon thread. True if one was new.
    fn load_icons(&mut self) -> bool {
        let m = &mut self.model;
        let px = (NOTICE_ICON * self.place.unit()).round() as i32;
        let mut new = false;
        for n in m.notices.iter().flatten().flatten() {
            if n.app_id.is_empty() || m.icons.contains_key(&n.app_id) {
                continue;
            }
            if let IconLookup::Ready(set) = apps::icon_for_async(&format!("shell:AppsFolder\\{}", n.app_id), px, px) {
                m.icons.insert(n.app_id.clone(), set);
                new = true;
            }
        }
        new
    }

    fn go_to(&mut self, page: Page) {
        self.stop_typing();
        self.model.details = None;
        self.model.sure = false;
        self.model.back = page != self.root;
        self.model.page = page;
        self.model.editing = false;
        self.scroll = 0.0;
        self.hover = None;
    }

    fn click(&mut self, act: Act) -> Then {
        let st = &self.model.state;
        let settings = |page: &str| Then::Launch(format!("ms-settings:{page}"));
        match act {
            Act::Show(page) => self.go_to(page),
            Act::Wifi => match st.wifi {
                Some(on) => self.ask(Do::Wifi(!on)),
                None if !st.known => {}
                None => return settings("network-status"),
            },
            Act::Bluetooth => match st.bluetooth {
                Some(on) => self.ask(Do::Bluetooth(!on)),
                None if !st.known => {}
                None => return settings("bluetooth"),
            },
            Act::Quiet => match st.quiet {
                Some(on) => self.ask(Do::Quiet(!on)),
                None => return settings("notifications"),
            },
            Act::Tile("dark") => {
                let d = Do::Dark(!st.dark);
                self.ask(d);
            }
            Act::Tile("night") => match st.night {
                Some(on) => self.ask(Do::Night(!on)),
                None => return settings("nightlight"),
            },
            Act::Tile("airplane") => match st.airplane {
                Some(on) => self.ask(Do::Airplane(!on)),
                None => return settings("network-airplanemode"),
            },
            Act::Tile("captions") => return Then::Keys(vec![VK_LWIN, VK_LCONTROL, VK_L]),
            Act::Tile("cast") => return Then::Keys(vec![VK_LWIN, VK_K]),
            Act::Tile("project") => return Then::Keys(vec![VK_LWIN, VK_P]),
            Act::Tile("hotspot") => return settings("network-mobilehotspot"),
            Act::Tile("share") => return settings("crossdevice"),
            Act::Tile("studio") => return settings("camera"),
            Act::Tile(_) => return settings("easeofaccess"),
            Act::Keep(id) => {
                let before = self.model.tiles.clone();
                let tiles = &mut self.model.tiles;
                match tiles.iter().position(|t| t == id) {
                    Some(i) => drop(tiles.remove(i)),
                    None => tiles.push(id.into()),
                }
                self.render();
                return Then::Save(before, self.model.tiles.clone());
            }
            Act::Edit => self.model.editing = !self.model.editing,
            Act::More => self.model.more = !self.model.more,
            Act::PlayPause => {
                let plays = st.media.as_ref().is_some_and(|m| m.playing);
                self.ask(Do::PlayPause(!plays));
            }
            Act::Next => self.ask(Do::Next),
            Act::Previous => self.ask(Do::Previous),
            Act::Slide(_) => {}
            Act::Mute => {
                sysinfo::toggle_mute();
                self.model.sys.volume = sysinfo::volume().or(self.model.sys.volume);
            }
            Act::Join(ssid) => {
                let net = st.networks.iter().find(|n| n.ssid == ssid);
                if let Some(n) = net.filter(|n| !n.connected && self.model.joining.is_none()) {
                    let with = (!n.known).then(|| (n.key, Default::default()));
                    let profile = n.profile.clone();
                    self.stop_typing();
                    self.join(Joining { ssid, profile, with, ..Default::default() });
                }
            }
            Act::Disconnect => {
                if st.ssid().is_some() {
                    self.ask(Do::Disconnect);
                }
            }
            Act::Link(id, on) => {
                self.links += 1;
                self.linking_since = Instant::now();
                self.model.unlinked = None;
                self.model.linking = on.then(|| id.clone());
                self.ask(Do::Link(id, on, self.links));
            }
            Act::Scan => self.ask(Do::Scan),
            Act::AllNets => self.model.all_nets = true,
            Act::Details(ssid) => {
                let open = self.model.details.as_ref() == Some(&ssid);
                self.stop_typing();
                self.model.sure = false;
                self.model.details = (!open).then_some(ssid);
            }
            Act::Auto(ssid, on) => {
                if let Some(n) = st.networks.iter().find(|n| n.known && n.ssid == ssid) {
                    self.ask(Do::Auto(n.profile.clone(), on));
                }
            }
            Act::Forget(ssid) => {
                let profile = st.networks.iter().find(|n| n.known && n.ssid == ssid).map(|n| n.profile.clone());
                if !std::mem::replace(&mut self.model.sure, true) {
                    // (asked once more)
                } else if let Some(p) = profile {
                    self.model.sure = false;
                    self.model.details = None;
                    self.ask(Do::Forget(p));
                }
            }
            Act::Hidden => {
                let open = self.model.entry.as_ref().is_some_and(|e| e.hidden);
                if open {
                    self.stop_typing();
                } else if self.model.joining.is_none() {
                    // (most have WPA2, unless Windows sees one and says otherwise)
                    let key = st.hidden.filter(|k| matches!(k, Key::Password(..))).unwrap_or(Key::Password("WPA2PSK", "AES"));
                    self.model.details = None;
                    self.model.entry = Some(Entry { key, hidden: true, on_name: true, ..Default::default() });
                    self.render();
                    return Then::Type;
                }
            }
            Act::Password(ssid) => {
                let key = st.networks.iter().find(|n| n.ssid == ssid).map(|n| n.key).unwrap_or_default();
                let open = self.model.entry.as_ref().is_some_and(|e| e.ssid == ssid);
                if open {
                    self.stop_typing();
                } else if self.model.joining.is_none() {
                    self.model.details = None;
                    self.model.entry = Some(Entry { ssid, key, ..Default::default() });
                    self.render();
                    return Then::Type;
                }
            }
            Act::Type | Act::TypeName => {
                if let Some(e) = &mut self.model.entry {
                    e.on_name = act == Act::TypeName;
                }
                return Then::Type;
            }
            Act::Reveal => {
                if let Some(e) = &mut self.model.entry {
                    e.shown = !e.shown;
                    e.on_name = false;
                }
                self.render();
                return Then::Type;
            }
            Act::Connect => {
                if let Some(e) = self.model.entry.as_mut().filter(|e| e.ready()) {
                    (e.failed, e.odd) = (false, false);
                    let key = if e.password.text().is_empty() { Key::None("open", "none") } else { e.key };
                    let j = Joining { ssid: e.network().into(), with: Some((key, e.password.clone())), hidden: e.hidden, ..Default::default() };
                    self.join(j);
                }
            }
            Act::Output(id) => self.ask(Do::Output(id)),
            Act::Open(uri) => return Then::Launch(uri.into()),
            Act::Notice(id) => {
                let app = self.model.notices.iter().flatten().flatten().find(|n| n.id == id).map(|n| n.app_id.clone());
                self.dismiss(vec![id]);
                if let Some(app) = app.filter(|a| !a.is_empty()) {
                    return Then::Launch(format!("shell:AppsFolder\\{app}"));
                }
            }
            Act::Dismiss(ids) => self.dismiss(ids),
            Act::Expand(app) => {
                if !self.model.open_groups.remove(&app) {
                    self.model.open_groups.insert(app);
                }
            }
            Act::AllApps => self.model.all_apps = true,
            Act::AskNotices => {
                if let Some(w) = &self.watcher {
                    w.ask_access();
                }
                return settings("privacy-notifications");
            }
            Act::Month(0) => (self.model.month, self.model.view) = (0, View::Days),
            Act::Month(by) => self.leaf(by),
            Act::Zoom => self.model.view = self.model.view.out(),
            Act::Pick(month) => {
                self.model.month = within_years(self.model.today, month);
                self.model.view = self.model.view.into();
            }
            Act::Calendar => {}
        }
        self.render();
        Then::Nothing
    }

    fn dismiss(&mut self, ids: Vec<u32>) {
        if let Some(Some(l)) = self.model.notices.as_mut() {
            l.retain(|n| !ids.contains(&n.id));
        }
        if let Some(w) = &self.watcher {
            w.remove(ids);
        }
        self.hover = None;
    }

    fn tick(&mut self) {
        if !self.visible {
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        let left = !fg.is_invalid() && fg != self.fg_at_open && fg != self.hwnd && !util::is_own_window(fg);
        let typing = self.model.typing && fg == self.hwnd;
        if typing != self.model.typing {
            self.model.typing = typing;
            self.render();
        }
        if util::newly_pressed(util::key_state(&[VK_ESCAPE]), &mut self.esc_was_down) {
            self.escape();
            return;
        }
        if left {
            #[cfg(test)]
            println!("closed: another window in front {left} ({} -> {})", util::class_name(self.fg_at_open), util::class_name(fg));
            self.hide();
            return;
        }
        if util::newly_pressed(util::key_state(&util::MOUSE_BUTTONS), &mut self.was_btn_down) {
            let p = util::cursor_pos();
            // (its own button closes it when it is let go)
            if !inside(&self.at, p) && !inside(&self.place.button, p) {
                #[cfg(test)]
                println!("closed: click outside");
                // (the click says which window is next)
                self.fg_at_open = HWND::default();
                self.hide();
                return;
            }
        }
        self.ticks += 1;
        let mut changed = false;
        if self.sliding.is_none() {
            let volume = if self.ticks.is_multiple_of(20) {
                let sys = sysinfo::poll();
                let (unix, today) = now();
                changed |= sys.battery != self.model.sys.battery || sys.battery_secs != self.model.sys.battery_secs;
                changed |= today != self.model.today || unix / 60 != self.model.now / 60;
                (self.model.now, self.model.today) = (unix, today);
                self.model.sys.battery = sys.battery;
                self.model.sys.battery_secs = sys.battery_secs;
                sys.volume
            } else {
                sysinfo::volume().or(self.model.sys.volume)
            };
            changed |= volume != self.model.sys.volume;
            self.model.sys.volume = volume;
        }
        if self.root == Page::Notices && self.ticks < 80 && self.ticks.is_multiple_of(3) {
            changed |= self.load_icons();
        }
        if changed {
            self.render();
        }
        // what was asked for but did not happen is shown as it is again
        if self.asked.iter().any(|(_, t)| t.elapsed() >= TRUST) || self.model.joining.is_some() || self.model.linking.is_some() {
            self.new_state();
        }
    }
}

/// `p` with its corners cut off.
fn rounded(mut p: Pixmap, radius: f32) -> Pixmap {
    let (w, h) = (p.width(), p.height());
    if let (Some(path), Some(mut mask)) = (gfx::rounded_rect(0.0, 0.0, w as f32, h as f32, radius), tiny_skia::Mask::new(w, h)) {
        mask.fill_path(&path, tiny_skia::FillRule::Winding, true, Default::default());
        p.apply_mask(&mask);
    }
    p
}

fn finish(then: Then) {
    match then {
        Then::Nothing => {}
        Then::Launch(what) => {
            hide();
            util::launch(&what, None);
        }
        Then::Keys(keys) => {
            hide();
            util::send_keys(&keys);
        }
        Then::Type => {
            let Some(hwnd) = with(|p| p.hwnd) else { return };
            util::focus_window(hwnd);
            with(|p| {
                p.model.typing = unsafe { GetForegroundWindow() } == hwnd;
                p.render();
            });
        }
        Then::Save(before, after) => {
            crate::config::update(|c| c.panel_tiles = crate::config::merged(&before, &after, &c.panel_tiles));
            util::post(&util::MENUBAR_HWND, util::WM_APP_RELOAD);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("panel", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_xy(lp);
            with(|p| {
                if !p.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    p.tracking = TrackMouseEvent(&mut t).is_ok();
                    tooltip::hide();
                }
                p.mouse_moved(x, y);
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|p| {
                p.tracking = false;
                p.mouse = None;
                if p.sliding.is_none() && p.hover.take().is_some() {
                    p.render();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = util::lparam_xy(lp);
            SetCapture(hwnd);
            with(|p| {
                let hit = p.act_at(x, y);
                if let Some((track, Act::Slide(which))) = hit.clone() {
                    p.take_slider(which, track, x, y);
                }
                p.pressed = hit.map(|h| h.1);
                if p.pressed.is_some() && p.sliding.is_none() {
                    p.render();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = util::lparam_xy(lp);
            let then = with(|p| {
                p.catch_up();
                p.sliding = None;
                let pressed = p.pressed.take()?;
                if p.act_at(x, y).is_none_or(|h| h.1 != pressed) {
                    p.render();
                    return None;
                }
                Some(p.click(pressed))
            })
            .flatten();
            let _ = ReleaseCapture();
            finish(then.unwrap_or(Then::Nothing));
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with(|p| {
                p.catch_up();
                p.sliding = None;
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
            // (the wheel tells the place on the screen)
            let (x, y) = util::lparam_xy(lp);
            with(|p| p.turn_wheel(delta, (x - p.at.left, y - p.at.top)));
            LRESULT(0)
        }
        WM_CHAR => {
            // (surrogates and the like are not in passwords)
            with(|p| p.typed(char::from_u32(wp.0 as u32).unwrap_or('\u{fffd}')));
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
            with(|p| {
                if !p.esc_was_down {
                    p.escape();
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            with(|p| match wp.0 {
                T_FADE => p.fade(),
                T_SLIDE => p.catch_up(),
                T_GLIDE => p.glide_on(),
                _ => p.tick(),
            });
            LRESULT(0)
        }
        WM_STATE => {
            with(|p| p.new_state());
            LRESULT(0)
        }
        WM_NOTICES => {
            with(|p| p.new_notices());
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(button: (i32, i32)) -> Place {
        let mon = RECT { left: 0, top: 0, right: 2880, bottom: 1800 };
        Place { mon, scale: 2.0, button: RECT { left: button.0, top: 0, right: button.1, bottom: 56 } }
    }

    #[test]
    fn panels_stay_on_their_screen() {
        // near the right edge everything ends a margin (8 points of the screen) from it
        for page in [Page::Controls, Page::Notices, Page::Wifi, Page::Battery] {
            assert_eq!(right_edge(page, &place((2600, 2660)), 290.0), 2864);
        }
        // a small panel begins under its button where there is room
        assert_eq!(right_edge(Page::Wifi, &place((1000, 1060)), 290.0), 1464);
    }

    #[test]
    fn a_cover_gets_round_corners() {
        let mut p = Pixmap::new(40, 40).unwrap();
        p.fill(tiny_skia::Color::WHITE);
        let p = rounded(p, 10.0);
        assert_eq!((p.pixel(0, 0).unwrap().alpha(), p.pixel(20, 20).unwrap().alpha()), (0, 255));
    }

    #[test]
    fn the_wheel_scrolls_and_shows_more_at_the_end() {
        // all of the page is in view: the wheel opens and closes the spare buttons
        assert_eq!(wheel(-1.0, 0.0, -50.0, Some(false)), Wheel::More(true));
        assert_eq!(wheel(1.0, 0.0, -50.0, Some(true)), Wheel::More(false));
        assert_eq!(wheel(-1.0, 0.0, -50.0, Some(true)), Wheel::Nothing);
        assert_eq!(wheel(1.0, 0.0, -50.0, Some(false)), Wheel::Nothing);
        assert_eq!(wheel(-1.0, 0.0, -50.0, None), Wheel::Nothing);
        // a low screen: first what is there
        assert_eq!(wheel(-1.0, 0.0, 40.0, Some(false)), Wheel::Scroll(40.0));
        assert_eq!(wheel(-1.0, 40.0, 40.0, Some(false)), Wheel::More(true));
        assert_eq!(wheel(1.0, 40.0, 300.0, Some(true)), Wheel::Scroll(0.0));
    }

    #[test]
    fn a_touchpad_leafs_by_whole_notches() {
        let mut rest = 0.0;
        assert_eq!([0.5, 0.25, 0.25, 0.5].map(|d| whole(&mut rest, d)), [0, 0, 1, 0]);
        // turned around: at once from the start
        assert_eq!([-0.5, -0.5, -2.0].map(|d| whole(&mut rest, d)), [0, -1, -2]);
    }

    fn pump(ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        let mut msg = MSG::default();
        while Instant::now() < until {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            apps::take_finished_icons();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// By hand: open the real panels for a moment. GLASSPIER_PANELS=notices opens only that one.
    #[test]
    #[ignore]
    fn live() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        crate::i18n::init("vi");
        let (mon, scale) = util::monitor_at(POINT { x: 10, y: 10 });
        let button = RECT { left: mon.right - 500, top: 0, right: mon.right - 440, bottom: mon.top + (28.0 * scale) as i32 };
        let place = Place { mon, scale, button };
        let pages: &[Page] = match std::env::var("GLASSPIER_PANELS").as_deref() {
            Ok("notices") => &[Page::Notices, Page::Notices],
            _ => &[Page::Controls, Page::Wifi, Page::Battery, Page::Controls],
        };
        let dump = std::env::var("GLASSPIER_DUMP").ok();
        for (i, page) in pages.iter().enumerate() {
            if open_on(&mon) == Some(*page) {
                hide();
            }
            let t = Instant::now();
            toggle(*page, place, crate::config::Config::default().panel_tiles);
            let opened = t.elapsed();
            assert_eq!(open_on(&mon), Some(*page));
            let mut waited = 0;
            while *page == Page::Notices && with(|p| p.model.notices.is_none()).unwrap() && waited < 4000 {
                pump(10);
                waited += 10;
            }
            pump(700);
            let (draw, whole, size) = with(|p| {
                let t = Instant::now();
                p.render();
                let draw = t.elapsed();
                p.base = None;
                let t = Instant::now();
                p.render();
                (draw, t.elapsed(), (p.at.right - p.at.left, p.at.bottom - p.at.top))
            })
            .unwrap();
            println!("{page:?}: open {opened:?}, notices after {waited} ms, redraw {draw:?}, with glass {whole:?}, {size:?} px");
            if let Some(d) = &dump {
                for f in std::fs::read_dir(d).unwrap().flatten() {
                    let name = f.file_name().to_string_lossy().into_owned();
                    if name.starts_with("WinDock_Panel@") {
                        std::fs::rename(f.path(), format!("{d}/live-{i}.png")).unwrap();
                    }
                }
            }
        }
        // the ways between the pages, by clicks on the window itself
        if pages[0] == Page::Controls {
            let click = |want: Act| {
                assert!(open_on(&mon).is_some(), "closed by a click or another window meanwhile: try again");
                let (hwnd, x, y) = with(|p| {
                    let a = p.hits.iter().find(|h| h.1 == want).unwrap().0;
                    let s = p.place.unit();
                    (p.hwnd, ((a.x + a.w - 8.0 + p.around()) * s) as i32, ((a.y + a.h / 2.0 + p.around() - p.scroll) * s) as i32)
                })
                .unwrap();
                let at = LPARAM((y << 16 | x & 0xffff) as isize);
                unsafe {
                    SendMessageW(hwnd, WM_LBUTTONDOWN, None, Some(at));
                    SendMessageW(hwnd, WM_LBUTTONUP, None, Some(at));
                }
                pump(80);
            };
            for (act, page) in [(Act::Show(Page::Sound), Page::Sound), (Act::Show(Page::Controls), Page::Controls), (Act::Show(Page::Wifi), Page::Wifi), (Act::Show(Page::Controls), Page::Controls)] {
                click(act);
                assert_eq!(with(|p| p.model.page), Some(page));
            }
            click(Act::Edit);
            assert_eq!(with(|p| p.model.editing), Some(true));
        }
        hide();
        assert_eq!(open_on(&mon), None);
        pump(50);
    }

    fn example(page: Page) -> Panel {
        let mut p = Panel::new(HWND::default());
        p.place = Place { mon: RECT { left: 0, top: 0, right: 1440, bottom: 900 }, scale: 1.0, button: RECT { left: 1200, top: 0, right: 1230, bottom: 28 } };
        p.model = crate::panel_ui::tests::model(page);
        p.model.room = 800.0;
        (p.corner, p.visible) = ((1240, 32), true);
        p.render();
        p
    }

    #[test]
    fn a_dragged_slider_takes_only_the_last_of_many_moves() {
        let mut p = example(Page::Sound);
        let exe = p.model.state.sounds[0].exe.clone();
        let level = |p: &Panel| p.model.state.sounds[0].level;
        let mut to = |p: &mut Panel, v| p.slide(Slider::App(exe.clone()), v);
        p.slid = Instant::now() - FRAME;
        to(&mut p, 0.1);
        assert_eq!(level(&p), 0.1);
        // more moves than pictures: they wait for the next one
        p.slid = Instant::now() + Duration::from_secs(5);
        to(&mut p, 0.2);
        to(&mut p, 0.3);
        assert_eq!(level(&p), 0.1);
        p.catch_up();
        assert_eq!(level(&p), 0.3);
        // nothing is left that could undo a later one
        p.slid = Instant::now() - FRAME;
        to(&mut p, 0.4);
        p.catch_up();
        assert_eq!(level(&p), 0.4);
    }

    /// Every new text costs some 2 ms, the first ones many more: a slider that says another number at
    /// each step stuttered, most of all when it was first dragged.
    #[test]
    fn a_dragged_slider_has_no_new_text_drawn() {
        let mut p = example(Page::Controls);
        p.ready();
        let before = crate::text::drawn();
        for i in 0..=100 {
            p.model.state.brightness = Some(i);
            p.model.sys.volume = Some((i as f32 / 100.0, i == 0));
            p.render();
        }
        assert_eq!(crate::text::drawn() - before, 0);
    }

    #[test]
    fn the_brightness_slider_moves_between_two_percent_too() {
        let mut p = example(Page::Controls);
        let mut to = |v| {
            p.slid = Instant::now() - FRAME;
            p.slide(Slider::Brightness, v);
            (p.model.level(&Slider::Brightness), p.model.state.brightness)
        };
        assert_eq!(to(0.304), (0.304, Some(30)));
        assert_eq!(to(0.301), (0.301, Some(30)));
        // (the screen itself knows whole percents only)
        let asked = p.asked.len();
        assert_eq!(asked, 1);
        // the brightness keys, or another program
        p.model.state.brightness = Some(80);
        assert_eq!(p.model.level(&Slider::Brightness), 0.8);
    }

    #[test]
    fn a_knob_taken_at_its_edge_does_not_jump() {
        let mut p = example(Page::Controls);
        p.model.sys.volume = Some((0.5, false));
        p.render();
        let track = p.hits.iter().find(|h| h.1 == Act::Slide(Slider::Brightness)).unwrap().0;
        let (s, around) = (p.place.unit(), p.around());
        let px = |x: f32| (((x + around) * s).round() as i32, ((track.mid().1 + around) * s) as i32);
        let level = |p: &Panel| p.model.level(&Slider::Brightness);
        let before = level(&p);
        // (`along` the other way round)
        let knob = (0..=1000).map(|i| track.x + track.w * i as f32 / 1000.0).find(|x| track.along(*x) >= before).unwrap();
        let (x, y) = px(knob + 6.0);
        p.slid = Instant::now() - FRAME;
        p.take_slider(Slider::Brightness, track, x, y);
        assert!((level(&p) - before).abs() < 0.001, "{} {before}", level(&p));
        // it goes as far as the mouse
        p.slid = Instant::now() - FRAME;
        p.mouse_moved(x - 50, y);
        let far = track.along(knob) - track.along(knob - 50.0 / s);
        assert!((before - level(&p) - far).abs() < 0.005, "{} {before} {far}", level(&p));
        // next to the knob the track is clicked: the knob comes to the mouse
        p.sliding = None;
        let (x, y) = px(track.mid().0);
        p.slid = Instant::now() - FRAME;
        p.take_slider(Slider::Brightness, track, x, y);
        assert!((level(&p) - 0.5).abs() < 0.005, "{}", level(&p));
    }

    fn many(n: usize) -> Panel {
        let mut p = example(Page::Notices);
        let when = p.model.now;
        let list = (0..n).map(|i| crate::notices::Notice { id: i as u32, app: format!("App {i}"), app_id: format!("App {i}"), title: "Title".into(), body: "Some text".into(), when });
        p.model.notices = Some(Some(list.collect()));
        p.model.all_apps = true;
        p.render();
        assert!(p.page_h > p.model.room + 400.0);
        p
    }

    #[test]
    fn the_wheel_glides_through_a_long_page() {
        let mut p = many(40);
        // (over the notifications, not the calendar)
        let list = p.hits.iter().find(|h| matches!(h.1, Act::Notice(_))).unwrap().0.mid();
        let s = p.place.unit();
        let at = (((list.0 + p.around()) * s) as i32, ((list.1 + p.around()) * s) as i32);
        p.turn_wheel(-1.0, at);
        assert!(p.scroll > 0.0 && p.scroll < NOTCH / 2.0, "{}", p.scroll);
        p.turn_wheel(-1.0, at);
        let t = Instant::now();
        while p.glide.aim(p.scroll) != p.scroll {
            std::thread::sleep(Duration::from_millis(10));
            p.glide_on();
            assert!(t.elapsed() < Duration::from_secs(3), "{}", p.scroll);
        }
        assert_eq!(p.scroll, NOTCH * 2.0);
    }

    #[test]
    fn a_scrolled_page_looks_as_if_drawn_anew() {
        let mut p = many(40);
        p.scroll = 100.0;
        p.render();
        let scrolled = p.base.clone().unwrap();
        p.base = None;
        p.rim = None;
        p.render();
        let anew = p.glass(&p.base_of.0, (p.around(), p.around() - p.scroll), (p.at.left, p.at.top), p.base_of.2, None).unwrap();
        assert!(p.rim.is_some());
        assert_eq!(scrolled.data().iter().zip(anew.data()).filter(|(a, b)| a != b).count(), 0);
    }

    #[test]
    fn what_comes_under_a_resting_mouse_is_lit() {
        let mut p = example(Page::Controls);
        let (a, act) = p.hits.iter().find(|h| h.1 == Act::Bluetooth).unwrap().clone();
        let s = p.place.unit();
        let at = |a: Area| (((a.mid().0 + p.around()) * s) as i32, ((a.mid().1 + p.around()) * s) as i32);
        let (x, y) = at(a);
        p.mouse_moved(x, y);
        assert_eq!(p.hover, Some(act));
        // another page comes under it, without a move
        p.click(Act::Show(Page::Wifi));
        assert_eq!(p.hover, p.act_at(x, y).map(|h| h.1));
        assert_ne!(p.hover, Some(Act::Bluetooth));
    }

    /// Clicks and wheel turns in any order on every page, with nobody to carry them out.
    #[test]
    fn no_order_of_clicks_breaks_it() {
        let mut seed = 7u32;
        let mut dice = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        for start in [Page::Controls, Page::Wifi, Page::Bluetooth, Page::Sound, Page::Battery, Page::Notices] {
            let mut p = example(start);
            p.root = start;
            p.model.room = if dice(2) == 0 { 800.0 } else { 260.0 };
            for step in 0..120 {
                let all: Vec<Act> = p.hits.iter().map(|h| h.1.clone()).filter(|a| !matches!(a, Act::Slide(_) | Act::Mute)).collect();
                assert!(!all.is_empty(), "{start:?} step {step}: nothing to click");
                match dice(8) {
                    0 => p.turn_wheel([-1.0, 1.0, 0.3][dice(3)], (dice(340) as i32, dice(700) as i32)),
                    1 => p.mouse_moved(dice(340) as i32, dice(700) as i32),
                    2 => p.typed(['a', '\u{8}', '\r', 'ế'][dice(4)]),
                    3 => {
                        // Windows says something else meanwhile
                        p.model.state = [crate::controls::State::default(), crate::panel_ui::tests::model(start).state][dice(2)].clone();
                        p.render();
                    }
                    _ => drop(p.click(all[dice(all.len())].clone())),
                }
                let (w, h) = (p.at.right - p.at.left, p.at.bottom - p.at.top);
                assert!(w > 100 && h > 40 && h < 900, "{start:?} step {step}: {w} x {h}");
                assert!(p.scroll >= 0.0 && p.scroll <= (p.page_h - p.model.room).max(0.0) + 0.01);
            }
        }
    }

    /// By hand: a hundred notifications with long texts, all open.
    #[test]
    #[ignore]
    fn many_notices() {
        for (n, apps) in [(3, 3), (100, 5), (100, 100)] {
            let mut p = example(Page::Notices);
            p.place.scale = 2.0;
            let app = |i: usize| format!("App {}", i % apps);
            let list = (0..n).map(|i| crate::notices::Notice { id: i as u32, app: app(i), app_id: app(i), title: "Một tiêu đề khá dài 🎉 ".repeat(5), body: "đoạn chữ rất dài ".repeat(60), when: p.model.now - i as i64 * 700 });
            p.model.notices = Some(Some(list.collect()));
            p.model.all_apps = true;
            p.model.open_groups = (0..apps).map(|i| format!("{}|{}", app(i), app(i))).collect();
            p.render();
            let mut ms = vec![];
            for i in 0..20 {
                let t = Instant::now();
                p.hover = Some(Act::Notice(i % 2));
                p.render();
                ms.push(t.elapsed().as_secs_f32() * 1000.0);
            }
            ms.sort_by(f32::total_cmp);
            println!("{n} of {apps} apps: page {} high, redraw {:.1} ms, worst {:.1} ms", p.page_h, ms[10], ms[19]);
            let mut ms: Vec<f32> = (0..20).map(|i| {
                let t = Instant::now();
                p.scroll = (p.page_h - p.model.room).max(0.0) * i as f32 / 20.0;
                p.render();
                t.elapsed().as_secs_f32() * 1000.0
            }).collect();
            ms.sort_by(f32::total_cmp);
            println!("    scrolled: {:.1} ms, worst {:.1} ms", ms[10], ms[19]);
        }
    }

    /// By hand: how long everything the hand does takes, off the screen.
    #[test]
    #[ignore]
    fn speed() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let mon = RECT { left: -20000, top: -20000, right: -17120, bottom: -18200 };
        let place = Place { mon, scale: 2.0, button: RECT { left: -17620, top: -20000, right: -17560, bottom: -19944 } };
        let tiles = crate::config::Config::default().panel_tiles;
        for page in [Page::Controls, Page::Controls, Page::Controls, Page::Wifi] {
            // (as long as a click lasts)
            prepare(page, place);
            pump(80);
            let t = Instant::now();
            toggle(page, place, tiles.clone());
            let opened = t.elapsed();
            while with(|p| p.alpha) != Some(255) {
                pump(1);
                assert!(t.elapsed() < Duration::from_secs(3), "alpha {:?} open {:?}", with(|p| p.alpha), open_on(&mon));
            }
            println!("{page:?}: open {opened:?}, whole after {:?}", t.elapsed());
            pump(500);
            hide();
            pump(50);
        }
        toggle(Page::Controls, place, tiles);
        pump(1200);
        let c = crate::controls::tests::cpu_ms();
        with(|p| p.visible = false);
        let worker = with(|p| p.worker.take());
        pump(3_000);
        println!("the test alone for 3 s: {:.0} ms of CPU", crate::controls::tests::cpu_ms() - c);
        with(|p| (p.visible, p.worker) = (true, worker.flatten()));
        let c = crate::controls::tests::cpu_ms();
        pump(10_000);
        println!("left alone for 10 s: {:.0} ms of CPU", crate::controls::tests::cpu_ms() - c);
        let ms = |what: &str, f: &mut dyn FnMut(&mut Panel, usize)| {
            let mut all: Vec<f32> = (0..30).map(|i| { let t = Instant::now(); with(|p| f(p, i)); t.elapsed().as_secs_f32() * 1000.0 }).collect();
            all.sort_by(f32::total_cmp);
            println!("{what}: middle {:.1} ms, worst {:.1} ms", all[15], all[29]);
        };
        ms("hover", &mut |p, i| { p.hover = Some([Act::Wifi, Act::Bluetooth][i % 2].clone()); p.render(); });
        let mut pm = Pixmap::new(752, 1059).unwrap();
        ms("contents alone", &mut |p, _| assert!(Ui::draw(&mut pm.as_mut(), p.place.unit(), (14.0, 14.0), None, false).page(&p.model).0 > 0.0));
        ms("to the screen", &mut |p, _| p.canvas.present(p.hwnd, p.at.left, p.at.top));
        ms("measure", &mut |p, _| assert!(Ui::measure(p.place.unit()).page(&p.model).0 > 0.0));
        ms("volume drag", &mut |p, i| { p.model.sys.volume = Some((i as f32 / 30.0, false)); p.render(); });
        ms("volume read", &mut |_, _| drop(sysinfo::poll()));
        ms("glass", &mut |p, _| { p.base = None; p.render(); });
        ms("to a page and back", &mut |p, i| { p.click(Act::Show([Page::Wifi, Page::Controls][i % 2])); p.render(); });
        hide();
    }

    /// By hand: a slider dragged along at an even pace, off the screen: what each step costs, and how
    /// far from the mouse the slider is when the screen shows its next picture. Changes no
    /// brightness and leaves the volume as it is.
    #[test]
    #[ignore]
    fn drag() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let mon = RECT { left: -20000, top: -20000, right: -17120, bottom: -18200 };
        let place = Place { mon, scale: 2.0, button: RECT { left: -17620, top: -20000, right: -17560, bottom: -19944 } };
        toggle(Page::Controls, place, crate::config::Config::default().panel_tiles);
        let hwnd = with(|p| p.hwnd).unwrap();
        // (a click elsewhere does not close it)
        unsafe { KillTimer(Some(hwnd), T_POLL) }.unwrap();
        pump(1500);
        let worker = with(|p| p.worker.take());
        let ms = |what: &str, f: &mut dyn FnMut(&mut Panel, usize)| {
            let mut all: Vec<f32> = (0..60).map(|i| { let t = Instant::now(); with(|p| f(p, i)); t.elapsed().as_secs_f32() * 1000.0 }).collect();
            all.sort_by(f32::total_cmp);
            println!("{what}: middle {:.2} ms, worst {:.2} ms", all[30], all[59]);
        };
        ms("draw the panel", &mut |p, i| { p.model.state.brightness = Some(i as u8); p.render(); });
        ms("to the screen", &mut |p, _| p.canvas.present(p.hwnd, p.at.left, p.at.top));
        sysinfo::poll();
        if let Some((v, false)) = sysinfo::volume() {
            ms("set the volume", &mut |_, _| sysinfo::set_volume(v));
        }
        for every in [8u64, 1] {
            let (track, s, around) = with(|p| (p.hits.iter().find(|h| h.1 == Act::Slide(Slider::Brightness)).unwrap().0, p.place.unit(), p.around())).unwrap();
            let at = move |v: f32| LPARAM((((track.mid().1 + around) * s) as isize) << 16 | ((track.x + track.w * v + around) * s) as isize);
            unsafe { SendMessageW(hwnd, WM_LBUTTONDOWN, None, Some(at(0.2))) };
            let (to, start) = (hwnd.0 as isize, Instant::now());
            let along = |t: Duration| 0.2 + 0.2 * t.as_secs_f32();
            let mouse = std::thread::spawn(move || {
                while start.elapsed() < Duration::from_millis(2000) {
                    let _ = unsafe { PostMessageW(Some(HWND(to as *mut _)), WM_MOUSEMOVE, WPARAM(0), at(along(start.elapsed()))) };
                    std::thread::sleep(Duration::from_millis(every));
                }
            });
            let mut seen: Vec<(Duration, f32)> = vec![];
            let mut msg = MSG::default();
            while start.elapsed() < Duration::from_millis(2000) {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                        let v = with(|p| p.model.level(&Slider::Brightness)).unwrap();
                        if seen.last().is_none_or(|l| l.1 != v) {
                            seen.push((start.elapsed(), v));
                        }
                    }
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            mouse.join().unwrap();
            unsafe { SendMessageW(hwnd, WM_LBUTTONUP, None, Some(at(0.6))) };
            // what a screen with 60 pictures a second shows
            let px = track.w * s;
            let shown: Vec<f32> = (12..115).map(|i| seen.iter().rev().find(|e| e.0 <= Duration::from_micros(16_667 * i)).unwrap().1 * px).collect();
            let steps: Vec<f32> = shown.windows(2).map(|w| w[1] - w[0]).collect();
            let still = steps.iter().filter(|d| **d < 0.5).count();
            let even = 0.2 * px / 60.0;
            let off = (steps.iter().map(|d| (d - even).powi(2)).sum::<f32>() / steps.len() as f32).sqrt();
            println!("moved every {every} ms: {} pictures, {still} of {} times it stood still, steps {even:.1} px +- {off:.1}, largest {:.1}", seen.len(), steps.len(), steps.iter().copied().fold(0.0, f32::max));
        }
        with(|p| p.worker = worker.flatten());
        hide();
    }

    /// By hand: the real panel for 9 s, for a real mouse to drag its sliders. Says where they are on
    /// the screen, and puts brightness and volume back.
    #[test]
    #[ignore]
    fn on_screen() {
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        controls::warm();
        std::thread::sleep(Duration::from_millis(300));
        let (mon, scale) = util::monitor_at(POINT { x: 10, y: 10 });
        let button = RECT { left: mon.right - 500, top: 0, right: mon.right - 440, bottom: mon.top + (28.0 * scale) as i32 };
        toggle(Page::Controls, Place { mon, scale, button }, crate::config::Config::default().panel_tiles);
        let before = with(|p| {
            for (name, which) in [("light", Slider::Brightness), ("sound", Slider::Volume)] {
                let (a, s) = (p.hits.iter().find(|h| h.1 == Act::Slide(which.clone())).unwrap().0, p.place.unit());
                let x = |v: f32| p.at.left + ((a.x + 11.0 + (a.w - 22.0) * v + p.around()) * s) as i32;
                let level = if which == Slider::Volume { p.model.sys.volume.map_or(0.5, |v| v.0) } else { p.model.level(&which) };
                println!("{name} {} {} {} {}", x(0.0), x(1.0), p.at.top + ((a.mid().1 + p.around()) * s) as i32, x(level));
            }
            (p.model.sys.volume, p.model.state.brightness)
        })
        .unwrap();
        let (start, mut msg) = (Instant::now(), MSG::default());
        unsafe { SetTimer(None, 0, 200, None) };
        while start.elapsed() < Duration::from_secs(9) && unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            let t = Instant::now();
            unsafe { DispatchMessageW(&msg) };
            if t.elapsed() > Duration::from_millis(12) {
                println!("# at {:.0} ms: message {:#x} {} took {:.1} ms", start.elapsed().as_secs_f32() * 1000.0, msg.message, msg.wParam.0, t.elapsed().as_secs_f32() * 1000.0);
            }
        }
        if let Some(v) = before.0 {
            sysinfo::set_volume(v.0);
        }
        with(|p| before.1.iter().for_each(|b| p.ask(Do::Brightness(*b))));
        hide();
        pump(300);
    }

    /// By hand: a slider taken right after the panel opened, off the screen: which messages held it
    /// up, and how late it followed the mouse. Brightness and volume are set to what they are.
    #[test]
    #[ignore]
    fn first_drag() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        controls::warm();
        std::thread::sleep(Duration::from_millis(400));
        let mon = RECT { left: -20000, top: -20000, right: -17120, bottom: -18200 };
        let place = Place { mon, scale: 2.0, button: RECT { left: -17620, top: -20000, right: -17560, bottom: -19944 } };
        for (round, which) in [Slider::Volume, Slider::Brightness, Slider::Volume, Slider::Brightness].into_iter().enumerate() {
            let t = Instant::now();
            toggle(Page::Controls, place, crate::config::Config::default().panel_tiles);
            println!("{round}: {which:?}, open after {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
            let hwnd = with(|p| p.hwnd).unwrap();
            pump(150);
            let before = with(|p| (p.model.sys.volume, p.model.state.brightness)).unwrap();
            let (track, s, around) = with(|p| (p.hits.iter().find(|h| h.1 == Act::Slide(which.clone())).unwrap().0, p.place.unit(), p.around())).unwrap();
            let at = move |v: f32| LPARAM((((track.mid().1 + around) * s) as isize) << 16 | ((track.x + track.w * v + around) * s) as isize);
            let first = if which == Slider::Volume { before.0.map_or(0.5, |v| v.0) } else { before.1.map_or(0.5, |b| b as f32 / 100.0) };
            let way = if first > 0.5 { -0.15 } else { 0.15 };
            let along = move |t: Duration| first + way * t.as_secs_f32();
            let (to, start) = (hwnd.0 as isize, Instant::now());
            let _ = unsafe { PostMessageW(Some(hwnd), WM_LBUTTONDOWN, WPARAM(0), at(first)) };
            let mouse = std::thread::spawn(move || {
                while start.elapsed() < Duration::from_millis(1500) {
                    let _ = unsafe { PostMessageW(Some(HWND(to as *mut _)), WM_MOUSEMOVE, WPARAM(0), at(along(start.elapsed()))) };
                    std::thread::sleep(Duration::from_millis(8));
                }
            });
            let (mut msg, mut late, mut grip) = (MSG::default(), vec![], None);
            while start.elapsed() < Duration::from_millis(1500) {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let t = Instant::now();
                        DispatchMessageW(&msg);
                        let ms = t.elapsed().as_secs_f32() * 1000.0;
                        if ms > 7.0 {
                            println!("    at {:.0} ms: message {:#x} {} took {ms:.1} ms", (t - start).as_secs_f32() * 1000.0, msg.message, msg.wParam.0);
                        }
                        let v = with(|p| if which == Slider::Volume { p.model.sys.volume.map_or(0.0, |v| v.0) } else { p.model.level(&which) }).unwrap();
                        // (how far along the mouse was when it was where the slider is now)
                        let behind = along(start.elapsed()) - v;
                        let grip = *grip.get_or_insert(behind);
                        late.push((behind - grip) / way * 1000.0);
                    }
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            mouse.join().unwrap();
            unsafe { SendMessageW(hwnd, WM_LBUTTONUP, None, Some(at(along(start.elapsed())))) };
            pump(300);
            with(|p| match which {
                Slider::Volume => before.0.iter().for_each(|v| sysinfo::set_volume(v.0)),
                _ => before.1.iter().for_each(|b| p.ask(Do::Brightness(*b))),
            });
            late.sort_by(f32::total_cmp);
            println!("    behind the mouse: middle {:.0} ms, 95% {:.0} ms, worst {:.0} ms", late[late.len() / 2], late[late.len() * 95 / 100], late[late.len() - 1]);
            hide();
            pump(300);
        }
    }

    /// By hand: a screen too low for the page, off the screen; the wheel scrolls it.
    #[test]
    #[ignore]
    fn scrolls() {
        let mon = RECT { left: -20000, top: -20000, right: -17120, bottom: -19200 };
        let place = Place { mon, scale: 2.0, button: RECT { left: -17620, top: -20000, right: -17560, bottom: -19944 } };
        toggle(Page::Controls, place, crate::config::Config::default().panel_tiles);
        let hwnd = with(|p| p.hwnd).unwrap();
        unsafe { SendMessageW(hwnd, WM_MOUSEWHEEL, Some(WPARAM(((-120i32) << 16) as u32 as usize)), None) };
        let (scroll, at, over) = with(|p| (p.scroll, p.at, p.page_h - p.model.room)).unwrap();
        assert!(scroll > 0.0 && scroll <= over && at.bottom <= mon.bottom, "{scroll} {over} {at:?}");
        hide();
    }

    /// By hand: the wheel over the calendar, off the screen. Shows no notifications.
    #[test]
    #[ignore]
    fn leafs() {
        let mon = RECT { left: -20000, top: -20000, right: -17120, bottom: -18200 };
        let place = Place { mon, scale: 2.0, button: RECT { left: -17620, top: -20000, right: -17560, bottom: -19944 } };
        toggle(Page::Notices, place, vec![]);
        let (hwnd, x, y) = with(|p| {
            let a = p.hits.iter().find(|h| h.1 == Act::Calendar).unwrap().0;
            let s = p.place.unit();
            (p.hwnd, p.at.left + ((a.x + 100.0 + p.around()) * s) as i32, p.at.top + ((a.y + 150.0 + p.around()) * s) as i32)
        })
        .unwrap();
        let turn = |d: i32| unsafe {
            let at = LPARAM(((y & 0xffff) << 16 | x & 0xffff) as isize);
            SendMessageW(hwnd, WM_MOUSEWHEEL, Some(WPARAM(((d * 120) << 16) as u32 as usize)), Some(at));
            with(|p| p.model.month).unwrap()
        };
        assert_eq!([turn(-1), turn(-1), turn(1), turn(2)], [1, 2, 1, -1]);
        with(|p| p.click(Act::Zoom));
        assert_eq!(turn(-1), 11);
        with(|p| p.click(Act::Month(0)));
        assert_eq!(with(|p| (p.model.month, p.model.view)), Some((0, View::Days)));
        hide();
    }

    /// By hand: keys typed into the Wi-Fi page, off the screen. Nothing is joined.
    #[test]
    #[ignore]
    fn types_a_password() {
        let mon = RECT { left: -20000, top: -20000, right: -17120, bottom: -18200 };
        let place = Place { mon, scale: 2.0, button: RECT { left: -17620, top: -20000, right: -17560, bottom: -19944 } };
        toggle(Page::Wifi, place, vec![]);
        let hwnd = with(|p| p.hwnd).unwrap();
        // (as a click on a network does it, without taking the keyboard from the user)
        let open = || {
            with(|p| {
                let key = Key::Password("WPA2PSK", "AES");
                p.model.state.networks.push(crate::controls::Network { ssid: "Glasspier test".into(), key, ..Default::default() });
                assert_eq!(p.click(Act::Password("Glasspier test".into())), Then::Type);
                p.model.typing = true;
            })
            .unwrap()
        };
        let key = |msg, k: u32| unsafe { SendMessageW(hwnd, msg, Some(WPARAM(k as usize)), None) };
        let text = || with(|p| p.model.entry.as_ref().map(|e| e.password.text().to_string())).unwrap();
        open();
        "abc12".chars().for_each(|c| drop(key(WM_CHAR, c as u32)));
        key(WM_CHAR, 8);
        assert_eq!(text().as_deref(), Some("abc1"));
        key(WM_CHAR, 13);
        assert_eq!(with(|p| p.model.joining.clone()), Some(None), "too short to be sent");
        // Escape: first the password goes, then the panel
        key(WM_KEYDOWN, VK_ESCAPE.0 as u32);
        assert_eq!((text(), open_on(&mon)), (None, Some(Page::Wifi)));
        with(|p| p.esc_was_down = false);
        key(WM_KEYDOWN, VK_ESCAPE.0 as u32);
        assert_eq!(open_on(&mon), None);
        // nothing of it is left when the panel closes
        toggle(Page::Wifi, place, vec![]);
        open();
        key(WM_CHAR, 'x' as u32);
        hide();
        assert_eq!(text(), None);
    }

    /// By hand: what opening and closing the panels again and again costs, off the screen.
    #[test]
    #[ignore]
    fn memory() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::ProcessStatus::*;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let used = |what: &str| unsafe {
            let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
            let size = std::mem::size_of_val(&m) as u32;
            GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut _, size).unwrap();
            let mut handles = 0;
            GetProcessHandleCount(GetCurrentProcess(), &mut handles).unwrap();
            println!("{what}: {:.1} MB, {handles} handles", m.PrivateUsage as f32 / 1048576.0);
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mon = RECT { left: -20000, top: -20000, right: -17120, bottom: -18200 };
        let place = Place { mon, scale: 2.0, button: RECT { left: -17620, top: -20000, right: -17560, bottom: -19944 } };
        pump(200);
        used("before");
        for page in [Page::Controls, Page::Notices] {
            for i in 1..=12 {
                toggle(page, place, crate::config::Config::default().panel_tiles);
                pump(if i == 1 { 1500 } else { 700 });
                if i == 1 {
                    used(&format!("{page:?} open"));
                }
                hide();
                pump(300);
                if matches!(i, 1 | 4 | 8 | 12) {
                    used(&format!("{page:?} closed {i}"));
                }
            }
        }
        pump(3000);
        used("after");
    }
}
