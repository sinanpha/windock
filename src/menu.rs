//! Modern Windows 11 Fluent dark context menu (tiny-skia + DWM rounded shadow popup).
//!
//! Drop-in synchronous replacement for Win32 `TrackPopupMenu`: supports Segoe Fluent icons,
//! Windows 11 shell-menu metrics (32px rows, #2C2C2C Acrylic tint, no red items), app images,
//! 1-level submenus (e.g. browser profiles),
//! keyboard navigation, and smart positioning above the Dock / below the Menu Bar.

use std::cell::RefCell;

use tiny_skia::{Pixmap, PixmapMut};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{self, Rgba};
use crate::theme;
use crate::util;

const HOVER: Rgba = theme::FILL_SUBTLE_HOVER;
const DIVIDER: Rgba = theme::DIVIDER;
const TEXT: Rgba = theme::TEXT_PRIMARY;
const ICON_COL: Rgba = theme::TEXT_PRIMARY;
const CHEVRON_COL: Rgba = theme::TEXT_SECONDARY;
const DISABLED: Rgba = theme::TEXT_DISABLED;

/// Windows 11 menus never color destructive items: `danger` only exists for callers' intent.
fn item_colors(_danger: bool, disabled: bool, checked: bool, hovered: bool, accent: Rgba) -> (Option<Rgba>, Rgba, Rgba) {
    if disabled {
        return (None, DISABLED, DISABLED);
    }
    let bg = hovered.then_some(HOVER);
    let ic = if checked { accent } else { ICON_COL };
    (bg, TEXT, ic)
}

/// Windows 11 shell-menu metrics (mouse input), in client px at `scale`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct MenuMetrics {
    /// Outer padding above the first and below the last row.
    pad: f32,
    row_h: f32,
    sep_h: f32,
    /// Horizontal margin of a row's hover highlight inside the panel.
    side_margin: f32,
    /// Left edge of the 16px icon.
    icon_x: f32,
    /// Left edge of the label when the menu has icons.
    text_x: f32,
}

fn menu_metrics(scale: f32) -> MenuMetrics {
    let s = scale;
    MenuMetrics {
        pad: (4.0 * s).round(),
        row_h: (32.0 * s).round(),
        sep_h: (9.0 * s).round(),
        side_margin: (4.0 * s).round(),
        icon_x: (16.0 * s).round(),
        text_x: (48.0 * s).round(),
    }
}

#[derive(Clone, Debug)]
pub enum Entry {
    Item {
        id: usize,
        label: String,
        icon: Option<char>,
        checked: bool,
        disabled: bool,
        danger: bool,
        /// App image shown instead of a glyph (e.g. a window entry with its app icon).
        image: Option<std::rc::Rc<Pixmap>>,
    },
    Submenu {
        label: String,
        icon: Option<char>,
        items: Vec<Entry>,
    },
    Separator,
    /// Section title such as the shell jump list's "Recent": secondary text, not clickable.
    Header(String),
}

impl Entry {
    pub fn item(id: usize, label: impl Into<String>, icon: Option<char>) -> Self {
        Entry::Item { id, label: label.into(), icon, checked: false, disabled: false, danger: false, image: None }
    }

    pub fn checked_item(id: usize, label: impl Into<String>, checked: bool) -> Self {
        Entry::Item { id, label: label.into(), icon: None, checked, disabled: false, danger: false, image: None }
    }

    pub fn disabled_item(id: usize, label: impl Into<String>, icon: Option<char>) -> Self {
        Entry::Item { id, label: label.into(), icon, checked: false, disabled: true, danger: false, image: None }
    }

    pub fn danger_item(id: usize, label: impl Into<String>, icon: Option<char>) -> Self {
        Entry::Item { id, label: label.into(), icon, checked: false, disabled: false, danger: true, image: None }
    }

    pub fn image_item(id: usize, label: impl Into<String>, image: std::rc::Rc<Pixmap>) -> Self {
        Entry::Item { id, label: label.into(), icon: None, checked: false, disabled: false, danger: false, image: Some(image) }
    }

    pub fn header(label: impl Into<String>) -> Self {
        Entry::Header(label.into())
    }

    pub fn submenu(label: impl Into<String>, icon: Option<char>, items: Vec<Entry>) -> Self {
        Entry::Submenu { label: label.into(), icon, items }
    }

    fn is_selectable(&self) -> bool {
        match self {
            Entry::Item { disabled, .. } => !disabled,
            Entry::Submenu { items, .. } => !items.is_empty(),
            Entry::Separator | Entry::Header(_) => false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Anchor {
    /// Centered horizontally on `x`, sitting cleanly above `bottom` (used for Dock icons & background).
    AboveCenter { x: i32, bottom: i32 },
    /// Left-aligned at `x`, sitting cleanly below `top` (used for Menu bar & Settings dropdowns).
    BelowLeft { x: i32, top: i32 },
    /// A dropdown control's menu: left-aligned at `x` below `top` (under the control), or, when
    /// there is no room below, ending at `above` (over the control's top edge) so it never covers
    /// the control: the release of the click that opened it would otherwise pick an item.
    Dropdown { x: i32, top: i32, above: i32 },
    /// Centered on cursor `x`, opening above `y` (used for Standby Explorer tray icon).
    AboveCursor { x: i32, y: i32 },
}

fn anchor_point(anchor: Anchor) -> POINT {
    match anchor {
        Anchor::AboveCenter { x, bottom } => POINT { x, y: bottom },
        Anchor::BelowLeft { x, top } => POINT { x, y: top },
        Anchor::Dropdown { x, top, .. } => POINT { x, y: top },
        Anchor::AboveCursor { x, y } => POINT { x, y },
    }
}

fn clamp_i32(v: i32, lo: i32, hi: i32) -> i32 {
    if hi < lo {
        lo
    } else {
        v.clamp(lo, hi)
    }
}

fn place_popup(anchor: Anchor, w: i32, h: i32, mon: RECT, margin: i32) -> (i32, i32) {
    let min_x = mon.left + margin;
    let max_x = mon.right - w - margin;
    let min_y = mon.top + margin;
    let max_y = mon.bottom - h - margin;
    match anchor {
        Anchor::AboveCenter { x, bottom } => {
            let px = clamp_i32(x - w / 2, min_x, max_x);
            let py = clamp_i32(bottom - h, min_y, max_y);
            (px, py)
        }
        Anchor::BelowLeft { x, top } => {
            let px = clamp_i32(x, min_x, max_x);
            let py = if top + h <= mon.bottom - margin {
                top.max(min_y)
            } else {
                clamp_i32(top - h, min_y, max_y)
            };
            (px, py)
        }
        Anchor::Dropdown { x, top, above } => {
            let px = clamp_i32(x, min_x, max_x);
            let py = if top + h <= mon.bottom - margin {
                top.max(min_y)
            } else {
                clamp_i32(above - h, min_y, max_y)
            };
            (px, py)
        }
        Anchor::AboveCursor { x, y } => {
            let px = clamp_i32(x - w / 2, min_x, max_x);
            let py = if y - h >= min_y {
                (y - h).min(max_y)
            } else {
                clamp_i32(y, min_y, max_y)
            };
            (px, py)
        }
    }
}

fn place_submenu(px: i32, pw: i32, item_y: i32, sw: i32, sh: i32, mon: RECT, margin: i32) -> (i32, i32) {
    let right_x = px + pw - 2;
    let left_x = px - sw + 2;
    let x = if right_x + sw <= mon.right - margin {
        right_x
    } else if left_x >= mon.left + margin {
        left_x
    } else {
        clamp_i32(right_x, mon.left + margin, mon.right - sw - margin)
    };
    let y = clamp_i32(item_y, mon.top + margin, mon.bottom - sh - margin);
    (x, y)
}

fn next_selectable(items: &[Entry], cur: Option<usize>, dir: i32) -> Option<usize> {
    let n = items.len();
    if n == 0 {
        return None;
    }
    let start = match cur {
        Some(i) => i as i32,
        None => if dir >= 0 { -1 } else { n as i32 },
    };
    for step in 1..=n {
        let idx = ((start + dir * step as i32).rem_euclid(n as i32)) as usize;
        if items[idx].is_selectable() {
            return Some(idx);
        }
    }
    None
}

fn has_gutter(items: &[Entry]) -> bool {
    items.iter().any(|e| match e {
        Entry::Item { icon, checked, image, .. } => icon.is_some() || image.is_some() || *checked,
        Entry::Submenu { icon, .. } => icon.is_some(),
        Entry::Separator | Entry::Header(_) => false,
    })
}

// ---------------------------------------------------------------- panel geometry & rendering

struct MenuPanel {
    hwnd: HWND,
    items: Vec<Entry>,
    scale: f32,
    acrylic: bool,
    accent: Rgba,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    gutter: bool,
    /// `(top_y, height)` per item in client px.
    rows: Vec<(f32, f32)>,
    hover: Option<usize>,
    tracking: bool,
    frame: Option<gfx::Frame>,
}

/// A menu with the mouse over the row numbered `hover`.
#[cfg(test)]
pub(crate) fn picture(items: Vec<Entry>, hover: usize, scale: f32) -> Pixmap {
    let (w, h, gutter, rows) = MenuPanel::measure(&items, scale);
    let mut m = MenuPanel { hwnd: HWND::default(), items, scale, acrylic: false, accent: [76, 194, 255, 255], x: 0, y: 0, w, h, gutter, rows, hover: Some(hover), tracking: false, frame: None };
    m.render(None);
    m.frame.take().unwrap().picture()
}

impl MenuPanel {
    fn measure(items: &[Entry], scale: f32) -> (i32, i32, bool, Vec<(f32, f32)>) {
        let s = scale;
        let m = menu_metrics(s);
        let fonts = gfx::fonts();
        let fs = (theme::FS_BODY * s).round();
        let gutter = has_gutter(items);
        let text_x = if gutter { m.text_x } else { m.side_margin + (12.0 * s).round() };
        let has_sub = items.iter().any(|e| matches!(e, Entry::Submenu { .. }));
        let right_pad = if has_sub { 40.0 * s } else { 20.0 * s };

        let mut max_text = 0.0f32;
        let mut rows = Vec::with_capacity(items.len());
        let mut y = m.pad;
        for e in items {
            match e {
                Entry::Separator => {
                    rows.push((y, m.sep_h));
                    y += m.sep_h;
                }
                Entry::Item { label, checked, .. } => {
                    let font = if *checked { &fonts.bold } else { &fonts.regular };
                    max_text = max_text.max(gfx::text_width(font, fs, label));
                    rows.push((y, m.row_h));
                    y += m.row_h;
                }
                Entry::Submenu { label, .. } => {
                    max_text = max_text.max(gfx::text_width(&fonts.regular, fs, label));
                    rows.push((y, m.row_h));
                    y += m.row_h;
                }
                Entry::Header(label) => {
                    // Starts at the icon column, so it may use the gutter as well.
                    max_text = max_text.max(gfx::text_width(&fonts.regular, fs, label) - (text_x - m.icon_x));
                    rows.push((y, m.row_h));
                    y += m.row_h;
                }
            }
        }
        let w = (text_x + max_text + right_pad).clamp(180.0 * s, 360.0 * s).ceil() as i32;
        let h = (y + m.pad).ceil() as i32;
        (w, h, gutter, rows)
    }

    fn hit(&self, _x: f32, y: f32) -> Option<usize> {
        for (i, &(ry, rh)) in self.rows.iter().enumerate() {
            if y >= ry && y < ry + rh {
                return self.items[i].is_selectable().then_some(i);
            }
        }
        None
    }

    fn render(&mut self, active_submenu_idx: Option<usize>) {
        let (w, h) = (self.w.max(1), self.h.max(1));
        let Some(mut frame) = gfx::Frame::reuse(self.frame.take(), w, h) else { return };
        frame.rows(0, h, |pm| self.draw(pm, active_submenu_idx));
        if gfx::dump_dir().is_some() {
            gfx::dump_png("Glasspier_Menu", &frame.picture(), [32, 32, 32, 255]);
        }
        self.frame = Some(frame);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn draw(&self, pm: &mut PixmapMut, active_submenu_idx: Option<usize>) {
        let (w, h) = (pm.width(), pm.height());
        let s = self.scale;
        let m = menu_metrics(s);
        let fonts = gfx::fonts();
        let fs = (theme::FS_BODY * s).round();
        let isz = (theme::ICON_SIZE * s).round();
        let text_x = if self.gutter { m.text_x } else { m.side_margin + (12.0 * s).round() };
        let (wf, hf) = (w as f32, h as f32);
        // Surface: DWM Acrylic shows through a #2C2C2C tint so the menu reads like the shell's
        // on any wallpaper; solid #2C2C2C when Acrylic is unavailable. DWM rounds the corners.
        pm.fill(tiny_skia::Color::TRANSPARENT);
        let surface = if self.acrylic { theme::FLYOUT_TINT } else { theme::FLYOUT_SOLID };
        gfx::fill_rrect(pm, 0.0, 0.0, wf, hf, theme::RADIUS_OVERLAY * s, surface);

        let row_bg = |pm: &mut PixmapMut, ry: f32, rh: f32, c: Rgba| {
            let x = m.side_margin;
            gfx::fill_rrect(pm, x, ry, wf - 2.0 * x, rh, theme::RADIUS_CONTROL * s, c);
        };
        for (i, e) in self.items.iter().enumerate() {
            let (ry, rh) = self.rows[i];
            let mid = ry + rh / 2.0;
            let hovered = self.hover == Some(i) || active_submenu_idx == Some(i);
            match e {
                Entry::Separator => {
                    // Windows 11 MenuFlyoutSeparator spans the full width, 4px space above/below.
                    gfx::fill_rect(pm, 0.0, mid.floor(), wf, 1.0, DIVIDER);
                }
                Entry::Header(label) => {
                    let x = if self.gutter { m.icon_x } else { text_x };
                    let t = gfx::fit_text(&fonts.regular, fs, label, wf - m.side_margin - 12.0 * s - x);
                    gfx::draw_text(pm, &fonts.regular, fs, x, mid + fs * 0.35, &t, theme::TEXT_SECONDARY);
                }
                Entry::Item { id: _, label, icon, checked, disabled, danger, image } => {
                    let (hover_bg, txt_col, ic_col) = item_colors(*danger, *disabled, *checked, hovered, self.accent);
                    if let Some(bg) = hover_bg {
                        row_bg(pm, ry, rh, bg);
                    }
                    if self.gutter {
                        if let (Some(img), false) = (image, *checked) {
                            gfx::draw_image(pm, img, m.icon_x, (mid - isz / 2.0).round(), isz, if *disabled { 0.4 } else { 1.0 });
                        } else {
                            let glyph = if *checked { Some('\u{E73E}') } else { *icon };
                            if let (Some(g), Some(icons)) = (glyph, &fonts.icons) {
                                gfx::draw_glyph_centered(pm, icons, isz, g, m.icon_x + isz / 2.0, mid, ic_col);
                            }
                        }
                    }
                    let font = if *checked { &fonts.bold } else { &fonts.regular };
                    let max_w = (wf - m.side_margin - 12.0 * s) - text_x;
                    let t = gfx::fit_text(font, fs, label, max_w);
                    gfx::draw_text(pm, font, fs, text_x, mid + fs * 0.35, &t, txt_col);
                }
                Entry::Submenu { label, icon, items } => {
                    let disabled = items.is_empty();
                    if hovered && !disabled {
                        row_bg(pm, ry, rh, HOVER);
                    }
                    let col = if disabled { DISABLED } else { TEXT };
                    let ic_col = if disabled { DISABLED } else { ICON_COL };
                    if self.gutter {
                        if let (Some(g), Some(icons)) = (*icon, &fonts.icons) {
                            gfx::draw_glyph_centered(pm, icons, isz, g, m.icon_x + isz / 2.0, mid, ic_col);
                        }
                    }
                    let max_w = (wf - m.side_margin - 36.0 * s) - text_x;
                    let t = gfx::fit_text(&fonts.regular, fs, label, max_w);
                    gfx::draw_text(pm, &fonts.regular, fs, text_x, mid + fs * 0.35, &t, col);
                    if let Some(icons) = &fonts.icons {
                        gfx::draw_glyph_centered(
                            pm,
                            icons,
                            (theme::CHEVRON_SIZE * s).round(),
                            '\u{E974}',
                            wf - m.side_margin - 18.0 * s,
                            mid,
                            if disabled { DISABLED } else { CHEVRON_COL },
                        );
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- modal session state

struct ActiveMenu {
    root: MenuPanel,
    sub: Option<(usize, MenuPanel)>,
    mon: RECT,
    scale: f32,
    /// When true, keyboard Up/Down/Enter acts on the open submenu.
    focus_sub: bool,
    result: Option<usize>,
}

thread_local! {
    static ACTIVE: RefCell<Option<ActiveMenu>> = const { RefCell::new(None) };
}

fn ensure_class() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(menu_wndproc),
            hInstance: util::hinstance(),
            lpszClassName: w!("WinDock.Menu"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

fn create_popup_window(ex: WINDOW_EX_STYLE, x: i32, y: i32, w: i32, h: i32, owner: Option<HWND>) -> Option<(HWND, bool)> {
    unsafe {
        let hwnd = CreateWindowExW(
            ex,
            w!("WinDock.Menu"),
            w!(""),
            WS_POPUP,
            x,
            y,
            w,
            h,
            owner,
            None,
            Some(util::hinstance()),
            None,
        )
        .ok()?;
        let acrylic = gfx::style_popup_acrylic(hwnd, Some(theme::FLYOUT_BORDER_RGB));
        Some((hwnd, acrylic))
    }
}

impl ActiveMenu {
    fn close_submenu(&mut self) {
        if let Some((_, sub)) = self.sub.take() {
            unsafe {
                let _ = DestroyWindow(sub.hwnd);
            }
        }
        self.focus_sub = false;
    }

    fn open_submenu(&mut self, parent_idx: usize, focus: bool) {
        if self.sub.as_ref().map(|(i, _)| *i) == Some(parent_idx) {
            if focus {
                self.focus_sub = true;
                if let Some((_, sub)) = self.sub.as_mut() {
                    if sub.hover.is_none() {
                        sub.hover = next_selectable(&sub.items, None, 1);
                    }
                    sub.render(None);
                }
            }
            return;
        }
        self.close_submenu();
        let Some(Entry::Submenu { items, .. }) = self.root.items.get(parent_idx).cloned() else { return };
        if items.is_empty() {
            return;
        }
        let (sw, sh, gutter, rows) = MenuPanel::measure(&items, self.scale);
        let item_top = self.root.y + self.root.rows[parent_idx].0.round() as i32 - (4.0 * self.scale).round() as i32;
        let margin = (8.0 * self.scale).round() as i32;
        let (sx, sy) = place_submenu(self.root.x, self.root.w, item_top, sw, sh, self.mon, margin);
        let Some((hwnd, acrylic)) = create_popup_window(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            sx,
            sy,
            sw,
            sh,
            Some(self.root.hwnd),
        ) else {
            return;
        };
        let mut sub = MenuPanel {
            hwnd,
            items,
            scale: self.scale,
            acrylic,
            accent: self.root.accent,
            x: sx,
            y: sy,
            w: sw,
            h: sh,
            gutter,
            rows,
            hover: None,
            tracking: false,
            frame: None,
        };
        if focus {
            sub.hover = next_selectable(&sub.items, None, 1);
            self.focus_sub = true;
        }
        sub.render(None);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        self.sub = Some((parent_idx, sub));
        self.root.render(Some(parent_idx));
    }

    fn is_menu_hwnd(&self, h: HWND) -> bool {
        h == self.root.hwnd || self.sub.as_ref().map(|(_, s)| s.hwnd == h).unwrap_or(false)
    }

    fn activate_item(&mut self, from_sub: bool, idx: usize) {
        if from_sub {
            if let Some((_, sub)) = &self.sub {
                if let Some(Entry::Item { id, disabled: false, .. }) = sub.items.get(idx) {
                    self.result = Some(*id);
                }
            }
        } else {
            match self.root.items.get(idx) {
                Some(Entry::Item { id, disabled: false, .. }) => self.result = Some(*id),
                Some(Entry::Submenu { .. }) => self.open_submenu(idx, true),
                _ => {}
            }
        }
    }
}

/// Show a Fluent Windows 11 dark context menu synchronously.
/// Returns the selected item's `id`, or `0` if dismissed without choosing.
/// Close the open menu, choosing nothing; false when there is none. It is gone once its own
/// message loop has gone round.
pub fn dismiss() -> bool {
    ACTIVE.with(|a| match a.try_borrow_mut() {
        Ok(mut a) => a.as_mut().map(|m| m.result = m.result.or(Some(0))).is_some(),
        Err(_) => true,
    })
}

pub fn show(owner: HWND, anchor: Anchor, items: &[Entry]) -> usize {
    if items.is_empty() {
        return 0;
    }
    // Guard against re-entrant menu calls
    if ACTIVE.with(|a| a.borrow().is_some()) {
        return 0;
    }
    ensure_class();
    let (mon, scale) = util::monitor_at(anchor_point(anchor));
    let (w, h, gutter, rows) = MenuPanel::measure(items, scale);
    let margin = (8.0 * scale).round() as i32;
    let (x, y) = place_popup(anchor, w, h, mon, margin);
    let Some((hwnd, acrylic)) = create_popup_window(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        x,
        y,
        w,
        h,
        (!owner.is_invalid()).then_some(owner),
    ) else {
        return 0;
    };

    let mut root = MenuPanel {
        hwnd,
        items: items.to_vec(),
        scale,
        acrylic,
        accent: gfx::accent(),
        x,
        y,
        w,
        h,
        gutter,
        rows,
        hover: None,
        tracking: false,
        frame: None,
    };
    root.render(None);

    ACTIVE.with(|a| {
        *a.borrow_mut() = Some(ActiveMenu {
            root,
            sub: None,
            mon,
            scale,
            focus_sub: false,
            result: None,
        });
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        util::focus_window(hwnd);

        let mut msg = MSG::default();
        loop {
            let done = ACTIVE.with(|a| a.borrow().as_ref().map(|m| m.result.is_some()).unwrap_or(true));
            if done {
                break;
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                // Re-post WM_QUIT so the main loop still exits cleanly
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            // Clicking any other Glasspier window (including WS_EX_NOACTIVATE Dock / MenuBar)
            // dismisses the menu cleanly instead of leaving it stranded.
            if matches!(msg.message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN) {
                let inside = ACTIVE.with(|a| a.borrow().as_ref().map(|m| m.is_menu_hwnd(msg.hwnd)).unwrap_or(false));
                if !inside {
                    ACTIVE.with(|a| {
                        if let Some(m) = a.borrow_mut().as_mut() {
                            m.result = Some(0);
                        }
                    });
                    // A click on the window that opened the menu only closes it (like a native
                    // menu): passing it on made the owner's button-up open the same menu again.
                    if msg.hwnd != owner || owner.is_invalid() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    } else {
                        swallow_button_up(owner, msg.message);
                    }
                    break;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let chosen = ACTIVE.with(|a| {
        if let Some(mut m) = a.borrow_mut().take() {
            m.close_submenu();
            unsafe {
                let _ = DestroyWindow(m.root.hwnd);
            }
            m.result.unwrap_or(0)
        } else {
            0
        }
    });
    crate::text::release_scratch();
    chosen
}

/// Drop the button-up that belongs to a button-down we swallowed, so the owner never sees half a
/// click (its right-button-up would open a context menu again). Waits at most one second.
unsafe fn swallow_button_up(owner: HWND, down: u32) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
    let (vk, up) = match down {
        WM_RBUTTONDOWN => (if swapped { VK_LBUTTON } else { VK_RBUTTON }, WM_RBUTTONUP),
        WM_MBUTTONDOWN => (VK_MBUTTON, WM_MBUTTONUP),
        WM_NCLBUTTONDOWN => (if swapped { VK_RBUTTON } else { VK_LBUTTON }, WM_NCLBUTTONUP),
        _ => (if swapped { VK_RBUTTON } else { VK_LBUTTON }, WM_LBUTTONUP),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let mut m = MSG::default();
    loop {
        if PeekMessageW(&mut m, Some(owner), up, up, PM_REMOVE).as_bool() {
            return;
        }
        if GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000 == 0 {
            // Released: its message may only now be queued.
            let _ = PeekMessageW(&mut m, Some(owner), up, up, PM_REMOVE);
            return;
        }
        if std::time::Instant::now() > deadline {
            return;
        }
        let _ = MsgWaitForMultipleObjects(None, false, 15, QS_MOUSEBUTTON);
    }
}

unsafe extern "system" fn menu_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => {
            let is_sub = ACTIVE.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().and_then(|m| m.sub.as_ref().map(|(_, s)| s.hwnd == hwnd)))
                    .unwrap_or(false)
            });
            if is_sub {
                return LRESULT(MA_NOACTIVATE as isize);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            ACTIVE.with(|a| {
                if let Ok(g) = a.try_borrow() {
                    if let Some(m) = g.as_ref() {
                        if m.root.hwnd == hwnd {
                            if let Some(frame) = m.root.frame.as_ref() {
                                frame.blit(hdc);
                            }
                        } else if let Some((_, sub)) = &m.sub {
                            if sub.hwnd == hwnd {
                                if let Some(frame) = sub.frame.as_ref() {
                                    frame.blit(hdc);
                                }
                            }
                        }
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) == WA_INACTIVE as usize {
                ACTIVE.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(m) = g.as_mut() {
                            if m.root.hwnd == hwnd && m.result.is_none() {
                                m.result = Some(0);
                            }
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_xy(lp);
            ACTIVE.with(|a| {
                let Ok(mut g) = a.try_borrow_mut() else { return };
                let Some(m) = g.as_mut() else { return };
                if m.root.hwnd == hwnd {
                    if !m.root.tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        m.root.tracking = true;
                    }
                    let hit = m.root.hit(x as f32, y as f32);
                    if hit != m.root.hover {
                        m.root.hover = hit;
                        m.focus_sub = false;
                        match hit.and_then(|i| m.root.items.get(i).map(|e| (i, matches!(e, Entry::Submenu { .. })))) {
                            Some((i, true)) => m.open_submenu(i, false),
                            _ => m.close_submenu(),
                        }
                        let sub_i = m.sub.as_ref().map(|(i, _)| *i);
                        m.root.render(sub_i);
                    }
                } else if let Some((_, sub)) = m.sub.as_mut() {
                    if sub.hwnd == hwnd {
                        if !sub.tracking {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = TrackMouseEvent(&mut tme);
                            sub.tracking = true;
                        }
                        let hit = sub.hit(x as f32, y as f32);
                        if hit != sub.hover {
                            sub.hover = hit;
                            m.focus_sub = true;
                            sub.render(None);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            ACTIVE.with(|a| {
                let Ok(mut g) = a.try_borrow_mut() else { return };
                let Some(m) = g.as_mut() else { return };
                if m.root.hwnd == hwnd {
                    m.root.tracking = false;
                    // Keep parent row highlighted if its submenu is open
                    let sub_i = m.sub.as_ref().map(|(i, _)| *i);
                    if m.root.hover != sub_i {
                        m.root.hover = sub_i;
                        m.root.render(sub_i);
                    }
                } else if let Some((_, sub)) = m.sub.as_mut() {
                    if sub.hwnd == hwnd {
                        sub.tracking = false;
                        if sub.hover.take().is_some() {
                            sub.render(None);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = util::lparam_xy(lp);
            ACTIVE.with(|a| {
                let Ok(mut g) = a.try_borrow_mut() else { return };
                let Some(m) = g.as_mut() else { return };
                if m.root.hwnd == hwnd {
                    if let Some(i) = m.root.hit(x as f32, y as f32) {
                        m.activate_item(false, i);
                    }
                } else if let Some((_, sub)) = &m.sub {
                    if sub.hwnd == hwnd {
                        if let Some(i) = sub.hit(x as f32, y as f32) {
                            m.activate_item(true, i);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wp.0 as u16;
            ACTIVE.with(|a| {
                let Ok(mut g) = a.try_borrow_mut() else { return };
                let Some(m) = g.as_mut() else { return };
                if vk == VK_ESCAPE.0 {
                    if m.sub.is_some() && m.focus_sub {
                        m.close_submenu();
                        m.root.render(None);
                    } else {
                        m.result = Some(0);
                    }
                    return;
                }
                if m.focus_sub {
                    if vk == VK_LEFT.0 {
                        m.close_submenu();
                        m.root.render(None);
                        return;
                    }
                    if let Some((_, sub)) = m.sub.as_mut() {
                        match vk {
                            v if v == VK_DOWN.0 => {
                                sub.hover = next_selectable(&sub.items, sub.hover, 1);
                                sub.render(None);
                            }
                            v if v == VK_UP.0 => {
                                sub.hover = next_selectable(&sub.items, sub.hover, -1);
                                sub.render(None);
                            }
                            v if v == VK_RETURN.0 => {
                                if let Some(i) = sub.hover {
                                    m.activate_item(true, i);
                                }
                            }
                            _ => {}
                        }
                    }
                } else {
                    match vk {
                        v if v == VK_DOWN.0 => {
                            m.root.hover = next_selectable(&m.root.items, m.root.hover, 1);
                            m.close_submenu();
                            m.root.render(None);
                        }
                        v if v == VK_UP.0 => {
                            m.root.hover = next_selectable(&m.root.items, m.root.hover, -1);
                            m.close_submenu();
                            m.root.render(None);
                        }
                        v if v == VK_RIGHT.0 => {
                            if let Some(i) = m.root.hover {
                                if matches!(m.root.items.get(i), Some(Entry::Submenu { .. })) {
                                    m.open_submenu(i, true);
                                }
                            }
                        }
                        v if v == VK_RETURN.0 => {
                            if let Some(i) = m.root.hover {
                                m.activate_item(false, i);
                            }
                        }
                        _ => {}
                    }
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon() -> RECT {
        RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
    }

    #[test]
    fn above_center_anchors_above_dock_and_clamps_to_monitor() {
        let (x, y) = place_popup(Anchor::AboveCenter { x: 960, bottom: 1000 }, 240, 200, mon(), 8);
        assert_eq!((x, y), (840, 800));
        let (lx, _) = place_popup(Anchor::AboveCenter { x: 40, bottom: 1000 }, 240, 200, mon(), 8);
        assert_eq!(lx, 8);
        let (rx, _) = place_popup(Anchor::AboveCenter { x: 1900, bottom: 1000 }, 240, 200, mon(), 8);
        assert_eq!(rx, 1920 - 240 - 8);
    }

    #[test]
    fn below_left_flips_above_when_bottom_overflows() {
        let (x, y) = place_popup(Anchor::BelowLeft { x: 100, top: 40 }, 200, 180, mon(), 8);
        assert_eq!((x, y), (100, 40));
        let (_, fy) = place_popup(Anchor::BelowLeft { x: 100, top: 980 }, 200, 180, mon(), 8);
        assert_eq!(fy, 800);
    }

    #[test]
    fn dropdown_opens_below_its_control_or_wholly_above_it() {
        // room below: just under the control
        let (x, y) = place_popup(Anchor::Dropdown { x: 100, top: 400, above: 352 }, 200, 180, mon(), 8);
        assert_eq!((x, y), (100, 400));
        // no room below: above the control, never over it (the click's release would pick an item)
        let (_, fy) = place_popup(Anchor::Dropdown { x: 100, top: 984, above: 936 }, 200, 180, mon(), 8);
        assert_eq!(fy, 936 - 180);
        assert!(fy + 180 <= 936, "the menu must not cover the control");
    }

    #[test]
    fn submenu_opens_right_and_flips_left_near_monitor_edge() {
        let (rx, ry) = place_submenu(500, 220, 400, 180, 160, mon(), 8);
        assert_eq!((rx, ry), (718, 400));
        let (lx, _) = place_submenu(1720, 190, 400, 180, 160, mon(), 8);
        assert_eq!(lx, 1720 - 180 + 2);
    }

    #[test]
    fn keyboard_navigation_skips_separators_and_disabled_items() {
        let items = vec![
            Entry::Item { id: 1, label: "A".into(), icon: None, checked: false, disabled: false, danger: false, image: None },
            Entry::Separator,
            Entry::Item { id: 2, label: "B".into(), icon: None, checked: false, disabled: true, danger: false, image: None },
            Entry::Item { id: 3, label: "C".into(), icon: None, checked: false, disabled: false, danger: false, image: None },
        ];
        assert_eq!(next_selectable(&items, None, 1), Some(0));
        assert_eq!(next_selectable(&items, Some(0), 1), Some(3));
        assert_eq!(next_selectable(&items, Some(3), 1), Some(0));
        assert_eq!(next_selectable(&items, Some(0), -1), Some(3));
    }

    #[test]
    fn gutter_is_only_reserved_when_icons_or_checkmarks_exist() {
        let plain = vec![Entry::Item { id: 1, label: "Plain".into(), icon: None, checked: false, disabled: false, danger: false, image: None }];
        assert!(!has_gutter(&plain));
        let with_icon = vec![Entry::Item { id: 1, label: "Icon".into(), icon: Some('\u{E711}'), checked: false, disabled: false, danger: false, image: None }];
        assert!(has_gutter(&with_icon));
    }

    #[test]
    fn menu_metrics_match_windows_11_shell_menu() {
        let m = menu_metrics(1.0);
        assert_eq!((m.pad, m.row_h, m.sep_h, m.side_margin), (4.0, 32.0, 9.0, 4.0));
        assert_eq!((m.icon_x, m.text_x), (16.0, 48.0)); // 4 margin + 12, 4 + 44
        assert_eq!(menu_metrics(2.0).row_h, 64.0);
    }

    #[test]
    fn danger_items_are_never_red() {
        for hovered in [false, true] {
            let normal = item_colors(false, false, false, hovered, [0, 120, 212, 255]);
            let danger = item_colors(true, false, false, hovered, [0, 120, 212, 255]);
            assert_eq!(normal, danger);
        }
    }
}
