//! Live window previews above a dock icon, like the Windows taskbar's thumbnails.
//!
//! The popup is a normal (non-layered) window: we paint the cards with tiny-skia and DWM
//! composites a live thumbnail of each window on top (`DwmRegisterThumbnail`), which also
//! works for apps running as administrator.

use crate::i18n::tr;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use tiny_skia::PixmapMut;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps::{self, IconSet};
use crate::theme;
use crate::gfx;
use crate::util;

const T_SHOW: usize = 1;
const T_POLL: usize = 2;
const SHOW_DELAY_MS: u32 = 400;
const HIDE_GRACE_MS: u128 = 350;
const PIN_FG_GRACE_MS: u128 = 150;
const MAX_CARDS: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClickTransition {
    OpenPinned,
    PinExisting,
    Close,
}

fn decide_click_transition(visible: bool, pinned: bool, same_key: bool) -> ClickTransition {
    if visible && same_key {
        if pinned {
            ClickTransition::Close
        } else {
            ClickTransition::PinExisting
        }
    } else {
        ClickTransition::OpenPinned
    }
}

fn should_dismiss_pinned(outside_click_edge: bool, escape_pressed: bool, fg_changed: bool, past_grace: bool) -> bool {
    escape_pressed || outside_click_edge || (past_grace && fg_changed)
}

/// What is pressed from now on closes a pinned popup, not what was before. Returns whether a mouse
/// button is down.
fn forget_presses() -> bool {
    util::key_state(&[VK_ESCAPE]);
    util::key_state(&util::MOUSE_BUTTONS) < 0
}

/// What the dock wants previewed.
#[derive(Clone)]
pub struct Target {
    pub key: String,
    pub windows: Vec<HWND>,
    pub icon: Option<Rc<IconSet>>,
    /// Screen x the popup is centred on, and the screen y its bottom edge sits at.
    pub anchor_x: i32,
    pub bottom: i32,
    pub scale: f32,
}

impl Target {
    /// The app with this key has another icon now. True when it is the one previewed.
    fn take_icon(&mut self, key: &str, icon: &Rc<IconSet>) -> bool {
        if self.key != key || self.icon.as_ref().is_some_and(|i| Rc::ptr_eq(i, icon)) {
            return false;
        }
        self.icon = Some(icon.clone());
        true
    }
}

struct Card {
    hwnd: HWND,
    title: String,
    thumb: Option<isize>,
    /// Card rectangle and its thumbnail box, in client px.
    rect: (f32, f32, f32, f32),
    tbox: (f32, f32, f32, f32),
}

struct Preview {
    hwnd: HWND,
    acrylic: bool,
    target: Option<Target>,
    pending: Option<Target>,
    visible: bool,
    pinned: bool,
    pinned_at: Option<Instant>,
    last_fg: HWND,
    was_btn_down: bool,
    cards: Vec<Card>,
    hover: Option<usize>,
    hover_close: bool,
    frame: Option<gfx::Frame>,
    w: i32,
    h: i32,
    k: f32,
    away_since: Option<Instant>,
    tracking: bool,
    menu_open: bool,
    poll_ticks: u32,
    /// Shown for a drag from another app: resting on a card brings that window up.
    pick: Option<crate::spring::Spring<HWND>>,
}

thread_local! {
    static PV: RefCell<Option<Preview>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Preview) -> R) -> Option<R> {
    PV.with(|p| p.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn ensure() {
    let exists = PV.with(|p| p.borrow().is_some());
    if exists {
        return;
    }
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            hInstance: util::hinstance(),
            lpszClassName: w!("WinDock.Preview"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("WinDock.Preview"),
            w!("Glasspier Preview"),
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
        let acrylic = gfx::style_popup_acrylic(hwnd, Some(theme::FLYOUT_BORDER_RGB));
        PV.with(|p| {
            *p.borrow_mut() = Some(Preview::new(hwnd, acrylic))
        });
    }
}

// ---------------------------------------------------------------- public API (called by the dock)

/// The mouse is over an app with windows.
pub fn hover(t: Target) {
    ensure();
    with(|p| {
        if p.visible {
            p.away_since = None;
            let same_key = p.target.as_ref().map(|c| c.key == t.key).unwrap_or(false);
            let same = same_key && p.target.as_ref().map(|c| c.windows == t.windows).unwrap_or(false);
            if !same {
                if !same_key {
                    p.pinned = false;
                    p.pinned_at = None;
                }
                p.show(t);
            }
        } else {
            p.pending = Some(t);
            unsafe {
                SetTimer(Some(p.hwnd), T_SHOW, SHOW_DELAY_MS, None);
            }
        }
    });
}

/// User clicked a multi-window dock icon: open/pin the preview immediately (like Windows 11
/// Taskbar), upgrade an open hover-preview into click-pinned, or close if already click-pinned.
pub fn toggle_click(t: Target) {
    ensure();
    with(|p| {
        p.pending = None;
        unsafe {
            let _ = KillTimer(Some(p.hwnd), T_SHOW);
        }
        let same_key = p.target.as_ref().map(|c| c.key == t.key).unwrap_or(false);
        match decide_click_transition(p.visible, p.pinned, same_key) {
            ClickTransition::Close => p.hide(),
            ClickTransition::PinExisting => {
                p.pinned = true;
                p.pinned_at = Some(Instant::now());
                p.last_fg = unsafe { GetForegroundWindow() };
                p.was_btn_down = forget_presses();
                p.away_since = None;
                let same_wins = p.target.as_ref().map(|c| c.windows == t.windows).unwrap_or(false);
                if !same_wins {
                    p.show(t);
                }
            }
            ClickTransition::OpenPinned => {
                p.pinned = true;
                p.pinned_at = Some(Instant::now());
                p.last_fg = unsafe { GetForegroundWindow() };
                p.was_btn_down = forget_presses();
                p.show(t);
            }
        }
    });
}

/// The mouse left the app icons (the popup stays while the mouse is over it or click-pinned).
pub fn unhover() {
    with(|p| {
        if !p.visible {
            p.pending = None;
            unsafe {
                let _ = KillTimer(Some(p.hwnd), T_SHOW);
            }
        }
    });
}

pub fn hide() {
    with(|p| p.hide());
}

/// Hide a hover or click preview, but not one a drag is picking a window from.
pub fn hide_hover() {
    with(|p| {
        if p.pick.is_none() {
            p.hide();
        }
    });
}

/// A drag from another app rested on the icon of an app with several windows: show them at
/// once; resting the drag on one brings that window up (see `poll`).
pub fn show_for_drag(t: Target) {
    ensure();
    with(|p| {
        p.pending = None;
        unsafe {
            let _ = KillTimer(Some(p.hwnd), T_SHOW);
        }
        p.pinned = false;
        p.pinned_at = None;
        p.show(t);
        if p.visible {
            p.pick = Some(crate::spring::Spring::new(crate::spring::PICK_MS));
        }
    });
}

pub fn is_visible() -> bool {
    with(|p| p.visible).unwrap_or(false)
}

/// An app changed its icon: an open preview of it shows the new one.
pub fn icon_changed(key: &str, icon: &Rc<IconSet>) {
    with(|p| {
        if let Some(t) = &mut p.pending {
            t.take_icon(key, icon);
        }
        if p.target.as_mut().is_some_and(|t| t.take_icon(key, icon)) && p.visible {
            p.render();
        }
    });
}

pub fn is_showing_key(key: &str) -> bool {
    with(|p| p.visible && p.target.as_ref().map(|t| t.key == key).unwrap_or(false)).unwrap_or(false)
}

/// The popup of an app with windows of these titles, the mouse over the one numbered `hover`.
#[cfg(test)]
pub(crate) fn picture(titles: &[&str], icon: Option<Rc<IconSet>>, hover: usize, scale: f32) -> tiny_skia::Pixmap {
    let mut p = Preview::new(HWND::default(), false);
    let rects = p.lay_out(titles.len(), f32::MAX, scale);
    p.cards = titles.iter().zip(rects).map(|(t, (rect, tbox))| Card { hwnd: HWND::default(), title: t.to_string(), thumb: None, rect, tbox }).collect();
    p.target = Some(Target { key: String::new(), windows: vec![], icon, anchor_x: 0, bottom: 0, scale });
    p.hover = Some(hover);
    p.render();
    p.frame.take().unwrap().picture()
}

// ---------------------------------------------------------------- implementation

impl Preview {
    fn new(hwnd: HWND, acrylic: bool) -> Self {
        Preview {
            hwnd,
            acrylic,
            target: None,
            pending: None,
            visible: false,
            pinned: false,
            pinned_at: None,
            last_fg: HWND::default(),
            was_btn_down: false,
            cards: vec![],
            hover: None,
            hover_close: false,
            frame: None,
            w: 0,
            h: 0,
            k: 1.0,
            away_since: None,
            tracking: false,
            menu_open: false,
            poll_ticks: 0,
            pick: None,
        }
    }

    fn unregister(&mut self) {
        for c in &mut self.cards {
            if let Some(id) = c.thumb.take() {
                unsafe {
                    let _ = DwmUnregisterThumbnail(id);
                }
            }
        }
    }

    fn hide(&mut self) {
        self.pending = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_SHOW);
            let _ = KillTimer(Some(self.hwnd), T_POLL);
        }
        if !self.visible {
            return;
        }
        self.unregister();
        self.cards.clear();
        self.frame = None;
        self.visible = false;
        self.pinned = false;
        self.pinned_at = None;
        self.target = None;
        self.hover = None;
        self.pick = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        crate::text::release_scratch();
        crate::dock::request_redraw();
    }

    fn show(&mut self, t: Target) {
        self.unregister();
        let wins: Vec<HWND> = t.windows.iter().copied().filter(|&h| unsafe { IsWindow(Some(h)).as_bool() }).take(MAX_CARDS).collect();
        if wins.is_empty() {
            self.hide();
            return;
        }
        let s = t.scale;
        let (mon, _) = util::monitor_at(POINT { x: t.anchor_x, y: t.bottom - 1 });
        let rects = self.lay_out(wins.len(), (mon.right - mon.left) as f32, s);
        let x = clamp_preview_x(t.anchor_x, self.w, mon.left, mon.right);
        let y = (t.bottom - self.h).max(mon.top);
        self.cards = wins
            .iter()
            .zip(rects)
            .map(|(&h, (rect, tbox))| Card { hwnd: h, title: apps::title(h), thumb: None, rect, tbox })
            .collect();
        self.visible = true;
        self.target = Some(t);
        self.away_since = None;
        self.hover = None;
        // Render before showing so the first WM_PAINT never flashes a stale/black frame.
        self.render();
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, self.w, self.h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        for c in &mut self.cards {
            c.thumb = register_thumb(self.hwnd, c.hwnd, c.tbox);
        }
        unsafe {
            SetTimer(Some(self.hwnd), T_POLL, 50, None);
        }
        crate::dock::request_redraw();
    }

    /// Sizes the popup for `n` windows on a screen this wide: each one's card and thumbnail box.
    fn lay_out(&mut self, n: usize, screen_w: f32, s: f32) -> Vec<((f32, f32, f32, f32), (f32, f32, f32, f32))> {
        let (card_w, gap, pad) = (232.0 * s, 6.0 * s, 8.0 * s);
        let total = n as f32 * card_w + (n as f32 - 1.0) * gap + 2.0 * pad;
        let avail = (screen_w - 16.0 * s).max(160.0);
        let k = if total > avail { (avail / total).clamp(0.2, 1.0) } else { 1.0 };
        self.k = k;
        let (card_w, gap, pad) = (card_w * k, gap * k, pad * k);
        let title_h = 30.0 * s * k.max(0.8);
        let (tw, th) = (card_w - 16.0 * s * k, 132.0 * s * k);
        let card_h = title_h + th + 8.0 * s * k;
        self.w = (n as f32 * card_w + (n as f32 - 1.0) * gap + 2.0 * pad).ceil() as i32;
        self.h = (card_h + 2.0 * pad).ceil() as i32;
        (0..n)
            .map(|i| {
                let cx = pad + i as f32 * (card_w + gap);
                ((cx, pad, card_w, card_h), (cx + (card_w - tw) / 2.0, pad + title_h, tw, th))
            })
            .collect()
    }

    fn render(&mut self) {
        let (w, h) = (self.w.max(1), self.h.max(1));
        let Some(mut frame) = gfx::Frame::reuse(self.frame.take(), w, h) else { return };
        frame.rows(0, h, |pm| self.draw(pm));
        self.frame = Some(frame);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn draw(&self, pm: &mut PixmapMut) {
        let (w, h) = (pm.width(), pm.height());
        let s = self.target.as_ref().map(|t| t.scale).unwrap_or(1.0);
        let k = self.k;
        let fonts = gfx::fonts();
        // Same surface as Glasspier menus: shell-like #2C2C2C tint over Acrylic, solid fallback.
        pm.fill(tiny_skia::Color::TRANSPARENT);
        let surface = if self.acrylic { theme::FLYOUT_TINT } else { theme::FLYOUT_SOLID };
        gfx::fill_rrect(pm, 0.0, 0.0, w as f32, h as f32, theme::RADIUS_OVERLAY * s, surface);
        let icon = self.target.as_ref().and_then(|t| t.icon.clone());
        for (i, c) in self.cards.iter().enumerate() {
            let (x, y, cw, _ch) = c.rect;
            let hovered = self.hover == Some(i);
            if hovered {
                gfx::fill_rrect(pm, x, y, c.rect.2, c.rect.3, 6.0 * s, [255, 255, 255, 16]);
                if let Some(p) = gfx::rounded_rect(x + 0.5, y + 0.5, c.rect.2 - 1.0, c.rect.3 - 1.0, 6.0 * s) {
                    gfx::stroke_path(pm, &p, [255, 255, 255, 22], 1.0);
                }
            }
            let title_h = c.tbox.1 - y;
            let isz = (16.0 * s).round();
            let ix = x + 8.0 * s * k;
            let iy = y + (title_h - isz) / 2.0;
            if let Some(set) = &icon {
                gfx::draw_image(pm, set.best_for(isz), ix, iy, isz, 1.0);
            }
            let fs = (12.5 * s).round();
            let close_w = 26.0 * s;
            let tx = ix + isz + 8.0 * s;
            let max_w = (x + cw - (if hovered { close_w + 6.0 * s } else { 8.0 * s })) - tx;
            let t = gfx::fit_text(&fonts.regular, fs, &c.title, max_w);
            gfx::draw_text(pm, &fonts.regular, fs, tx, y + title_h / 2.0 + fs * 0.36, &t, [255, 255, 255, 245]);
            if hovered {
                let (bx, by, bs) = close_rect(c, s);
                if self.hover_close {
                    // Authentic Windows 11 taskbar preview red close hover
                    gfx::fill_rrect(pm, bx, by, bs, bs, 4.0 * s, [196, 43, 28, 225]);
                }
                if let Some(icons) = &fonts.icons {
                    gfx::draw_glyph_centered(pm, icons, (10.0 * s).round(), '\u{E8BB}', bx + bs / 2.0, by + bs / 2.0, [255, 255, 255, 255]);
                } else {
                    gfx::draw_text(pm, &fonts.regular, fs, bx + bs * 0.3, by + bs * 0.7, "×", [255, 255, 255, 255]);
                }
            }
            // Placeholder under the live thumbnail (visible when a window has no thumbnail).
            let (bx, by, bw, bh) = c.tbox;
            if c.thumb.is_none() {
                gfx::fill_rrect(pm, bx, by, bw, bh, 6.0 * s, [255, 255, 255, 14]);
                if let Some(set) = &icon {
                    let sz = (bh * 0.4).min(48.0 * s);
                    gfx::draw_image(pm, set.best_for(sz), bx + (bw - sz) / 2.0, by + (bh - sz) / 2.0, sz, 1.0);
                }
            }
        }
    }

    fn hit(&self, x: f32, y: f32) -> (Option<usize>, bool) {
        let s = self.target.as_ref().map(|t| t.scale).unwrap_or(1.0);
        for (i, c) in self.cards.iter().enumerate() {
            let (cx, cy, cw, ch) = c.rect;
            if x >= cx && x < cx + cw && y >= cy && y < cy + ch {
                let (bx, by, bs) = close_rect(c, s);
                let on_close = x >= bx && x < bx + bs && y >= by && y < by + bs;
                return (Some(i), on_close);
            }
        }
        (None, false)
    }

    /// Periodic check: drop closed windows, refresh live titles, and hide once away.
    fn poll(&mut self) {
        if !self.visible || self.menu_open {
            return;
        }
        let before = self.cards.len();
        if self.cards.iter().any(|c| unsafe { !IsWindow(Some(c.hwnd)).as_bool() }) {
            if let Some(mut t) = self.target.clone() {
                t.windows.retain(|&h| unsafe { IsWindow(Some(h)).as_bool() });
                if t.windows.is_empty() {
                    self.hide();
                    return;
                }
                self.show(t);
            }
        }
        // Refresh card titles periodically (~250ms) so live title updates (tabs, media, downloads) show up.
        self.poll_ticks = self.poll_ticks.wrapping_add(1);
        if self.poll_ticks % 5 == 0 {
            let mut title_changed = false;
            for c in &mut self.cards {
                let latest = util::window_text(c.hwnd);
                if !latest.is_empty() && latest != c.title {
                    c.title = latest;
                    title_changed = true;
                }
            }
            if title_changed {
                self.render();
            }
        }
        let p = util::cursor_pos();
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        let over_popup = p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
        let esc_state = util::key_state(&[VK_ESCAPE]);
        let esc = esc_state < 0;
        if self.pick.is_some() {
            // the popup gets no mouse messages during a drag: follow the cursor ourselves
            if util::key_state(&util::MOUSE_BUTTONS) >= 0 || esc {
                self.hide(); // dropped, or the drag was cancelled
                return;
            }
            let hit = if over_popup { self.hit((p.x - r.left) as f32, (p.y - r.top) as f32).0 } else { None };
            if hit != self.hover || self.hover_close {
                self.hover = hit;
                self.hover_close = false;
                self.render();
            }
            let win = hit.map(|i| self.cards[i].hwnd);
            if let Some(h) = self.pick.as_mut().and_then(|s| s.poll(crate::spring::now_ms(), true, win)) {
                self.hide();
                util::focus_window(h);
                return;
            }
        }
        if self.pinned {
            let pressed = util::newly_pressed(util::key_state(&util::MOUSE_BUTTONS), &mut self.was_btn_down);
            let over_dock = crate::dock::is_point_over_dock(p);
            let outside_click_edge = pressed && !over_popup && !over_dock;
            let fg_changed = unsafe { GetForegroundWindow() } != self.last_fg;
            let past_grace = self.pinned_at.map(|t| t.elapsed().as_millis() > PIN_FG_GRACE_MS).unwrap_or(true);
            if should_dismiss_pinned(outside_click_edge, esc_state != 0, fg_changed, past_grace) {
                self.hide();
            }
            return;
        }
        if esc {
            self.hide();
            return;
        }
        let key = self.target.as_ref().map(|t| t.key.clone());
        let over_icon = key.is_some() && crate::dock::hovered_key() == key;
        if over_popup || over_icon || self.cards.len() != before {
            self.away_since = None;
        } else {
            let since = *self.away_since.get_or_insert_with(Instant::now);
            if since.elapsed().as_millis() > HIDE_GRACE_MS {
                self.hide();
            }
        }
    }
}

fn close_rect(c: &Card, s: f32) -> (f32, f32, f32) {
    let bs = 24.0 * s;
    let title_h = c.tbox.1 - c.rect.1;
    (c.rect.0 + c.rect.2 - bs - 4.0 * s, c.rect.1 + (title_h - bs) / 2.0, bs)
}

fn register_thumb(dest: HWND, src: HWND, tbox: (f32, f32, f32, f32)) -> Option<isize> {
    unsafe {
        let id = DwmRegisterThumbnail(dest, src).ok()?;
        let size = DwmQuerySizeOrDefault(id);
        let (bx, by, bw, bh) = tbox;
        let (sw, sh) = (size.cx.max(1) as f32, size.cy.max(1) as f32);
        let f = (bw / sw).min(bh / sh).min(1.0);
        let (dw, dh) = (sw * f, sh * f);
        let dx = bx + (bw - dw) / 2.0;
        let dy = by + (bh - dh) / 2.0;
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT {
                left: dx.round() as i32,
                top: dy.round() as i32,
                right: (dx + dw).round() as i32,
                bottom: (dy + dh).round() as i32,
            },
            rcSource: RECT::default(),
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: false.into(),
        };
        if DwmUpdateThumbnailProperties(id, &props).is_err() || size.cx <= 0 || size.cy <= 0 {
            let _ = DwmUnregisterThumbnail(id);
            return None;
        }
        Some(id)
    }
}

#[allow(non_snake_case)]
unsafe fn DwmQuerySizeOrDefault(id: isize) -> SIZE {
    DwmQueryThumbnailSourceSize(id).unwrap_or_default()
}

fn show_card_menu(owner: HWND, target: HWND, scale: f32) {
    let iconic = unsafe { IsIconic(target).as_bool() };
    let zoomed = unsafe { IsZoomed(target).as_bool() };
    let can_max = crate::window_state::has_maximize_box(target);

    let mut items = Vec::with_capacity(5);
    items.push(crate::menu::Entry::item(
        1,
        if iconic { tr("Khôi phục") } else { tr("Chuyển tới cửa sổ") },
        Some('\u{E8A7}'),
    ));
    if zoomed {
        items.push(crate::menu::Entry::item(2, tr("Thu gọn kích thước"), Some('\u{E923}')));
    } else if can_max {
        items.push(crate::menu::Entry::item(2, tr("Phóng to"), Some('\u{E922}')));
    } else {
        items.push(crate::menu::Entry::disabled_item(2, tr("Phóng to"), Some('\u{E922}')));
    }
    if iconic {
        items.push(crate::menu::Entry::disabled_item(3, tr("Thu nhỏ"), Some('\u{E921}')));
    } else {
        items.push(crate::menu::Entry::item(3, tr("Thu nhỏ"), Some('\u{E921}')));
    }
    items.push(crate::menu::Entry::Separator);
    items.push(crate::menu::Entry::danger_item(4, tr("Đóng cửa sổ"), Some('\u{E8BB}')));

    let p = util::cursor_pos();
    let anchor = crate::menu::Anchor::AboveCursor {
        x: p.x,
        y: p.y - (4.0 * scale).round() as i32,
    };
    let chosen = crate::menu::show(owner, anchor, &items);

    with(|pv| {
        pv.menu_open = false;
        pv.away_since = None;
        pv.was_btn_down = forget_presses();
        pv.last_fg = unsafe { GetForegroundWindow() };
    });

    match chosen {
        1 => {
            hide();
            util::focus_window(target);
        }
        2 => {
            hide();
            if zoomed {
                util::unmaximize_window(target);
            } else {
                util::maximize_window(target);
            }
            util::focus_window(target);
        }
        3 => {
            hide();
            util::minimize_window(target);
        }
        4 => {
            if let Some(key) = with(|pv| pv.target.as_ref().map(|t| t.key.clone())).flatten() {
                crate::window_state::observe_entry(&key, &[target]);
            }
            util::close_window(target);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- window procedure

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("preview", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            PV.with(|p| {
                if let Ok(g) = p.try_borrow() {
                    if let Some(frame) = g.as_ref().and_then(|p| p.frame.as_ref()) {
                        frame.blit(hdc);
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_xy(lp);
            with(|p| {
                if !p.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    p.tracking = true;
                }
                p.away_since = None;
                let (hit, close) = p.hit(x as f32, y as f32);
                if (hit, close) != (p.hover, p.hover_close) {
                    p.hover = hit;
                    p.hover_close = close;
                    p.render();
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|p| {
                p.tracking = false;
                if p.hover.is_some() {
                    p.hover = None;
                    p.hover_close = false;
                    p.render();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let (x, y) = util::lparam_xy(lp);
            let act = with(|p| {
                let (hit, close) = p.hit(x as f32, y as f32);
                hit.map(|i| (p.cards[i].hwnd, close || msg == WM_MBUTTONUP))
            })
            .flatten();
            match act {
                Some((h, true)) => {
                    if let Some(key) = with(|pv| pv.target.as_ref().map(|t| t.key.clone())).flatten() {
                        crate::window_state::observe_entry(&key, &[h]);
                    }
                    util::close_window(h);
                    // the poll timer drops the card once the window is really gone
                }
                Some((h, false)) => {
                    hide();
                    util::window_op_async(util::WindowOp::Focus(h.0 as isize));
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = util::lparam_xy(lp);
            let card = with(|p| {
                let (hit, _) = p.hit(x as f32, y as f32);
                let i = hit?;
                p.menu_open = true;
                Some((p.cards[i].hwnd, p.target.as_ref().map(|t| t.scale).unwrap_or(1.0)))
            })
            .flatten();
            if let Some((target_hwnd, scale)) = card {
                show_card_menu(hwnd, target_hwnd, scale);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wp.0 {
                T_SHOW => {
                    let _ = KillTimer(Some(hwnd), T_SHOW);
                    with(|p| {
                        if let Some(t) = p.pending.take() {
                            p.show(t);
                        }
                    });
                }
                T_POLL => {
                    with(|p| p.poll());
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn clamp_preview_x(anchor_x: i32, w: i32, mon_left: i32, mon_right: i32) -> i32 {
    let min_x = mon_left + 8;
    let max_x = (mon_right - w - 8).max(min_x);
    (anchor_x - w / 2).clamp(min_x, max_x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_preview_x_never_panics_when_popup_exceeds_monitor_width() {
        // Portrait monitor or high-DPI narrow screen where w > mon_w - 16
        assert_eq!(clamp_preview_x(540, 1200, 0, 1080), 8);
        assert_eq!(clamp_preview_x(960, 400, 0, 1920), 760);
        assert_eq!(clamp_preview_x(1900, 400, 0, 1920), 1512);
    }

    #[test]
    fn an_open_preview_takes_its_apps_new_icon() {
        let icon = || IconSet::single(tiny_skia::Pixmap::new(4, 4).unwrap());
        let (old, new) = (icon(), icon());
        let mut t = Target { key: "a".into(), windows: vec![], icon: Some(old.clone()), anchor_x: 0, bottom: 0, scale: 1.0 };
        assert!(!t.take_icon("b", &new), "another app's");
        assert!(Rc::ptr_eq(t.icon.as_ref().unwrap(), &old));
        assert!(t.take_icon("a", &new));
        assert!(Rc::ptr_eq(t.icon.as_ref().unwrap(), &new));
        assert!(!t.take_icon("a", &new), "nothing to redraw");
    }

    #[test]
    fn click_transition_opens_upgrades_hover_and_toggles_pinned() {
        assert_eq!(decide_click_transition(false, false, false), ClickTransition::OpenPinned);
        assert_eq!(decide_click_transition(true, true, false), ClickTransition::OpenPinned);
        // Clicking the same app while hover-preview is showing pins it instead of closing
        assert_eq!(decide_click_transition(true, false, true), ClickTransition::PinExisting);
        // Clicking the same app a second time while already click-pinned closes it
        assert_eq!(decide_click_transition(true, true, true), ClickTransition::Close);
    }

    #[test]
    fn pinned_preview_dismisses_on_escape_outside_click_or_foreground_change_after_grace() {
        assert!(!should_dismiss_pinned(false, false, false, true));
        assert!(!should_dismiss_pinned(false, false, true, false));
        assert!(should_dismiss_pinned(false, false, true, true));
        assert!(should_dismiss_pinned(true, false, false, false));
        assert!(should_dismiss_pinned(false, true, false, false));
    }
}
