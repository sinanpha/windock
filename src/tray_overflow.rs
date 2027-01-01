//! Collapsible Windows 11 Fluent tray overflow drawer (`⌄`) anchored below the Menu Bar.

use std::cell::RefCell;
use std::rc::Rc;

use tiny_skia::Pixmap;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::theme;
use crate::gfx::{self, Rgba};
use crate::tooltip;
use crate::tray::{self, Click, TrayKey};
use crate::util;

const T_POLL: usize = 1;
const T_TIP: usize = 2;
const MAX_COLS: usize = 5;

const HOVER: Rgba = theme::FILL_SUBTLE_HOVER;
const HOVER_BORDER: Rgba = [255, 255, 255, 18];

struct OverflowPopup {
    hwnd: HWND,
    acrylic: bool,
    visible: bool,
    items: Vec<(TrayKey, Option<Rc<Pixmap>>, String)>,
    anchor_x: i32,
    top: i32,
    toggle_rect: RECT,
    scale: f32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    cols: usize,
    cell: f32,
    pad: f32,
    hover: Option<usize>,
    pressed: Option<usize>,
    /// An icon held down with the left button: dragging it out moves it to the Menu Bar.
    drag: Option<DrawerDrag>,
    tracking: bool,
    was_btn_down: bool,
    fg_at_open: HWND,
    pm: Option<Pixmap>,
}

/// An icon held in the drawer (`item` = its index, `key` its tray key); `down` and `pt` are the
/// press and the cursor (screen), `active` once it moved far enough to be a drag.
#[derive(Clone, Copy)]
struct DrawerDrag {
    item: usize,
    key: TrayKey,
    down: POINT,
    pt: POINT,
    active: bool,
}

thread_local! {
    static POPUP: RefCell<Option<OverflowPopup>> = const { RefCell::new(None) };
    /// Bar icons that did not fit on the Menu bar that opened the drawer: listed first.
    static SPILL: RefCell<Vec<TrayKey>> = const { RefCell::new(Vec::new()) };
}

/// What the drawer lists: the bar's spilled icons, then the ones placed in the drawer.
fn drawer_items() -> Vec<(TrayKey, Option<Rc<Pixmap>>, String)> {
    let spill = SPILL.with(|s| s.borrow().clone());
    let mut v: Vec<_> = if spill.is_empty() {
        vec![]
    } else {
        tray::visible().into_iter().filter(|t| spill.contains(&t.0)).collect()
    };
    v.extend(tray::overflow());
    v
}

fn with<R>(f: impl FnOnce(&mut OverflowPopup) -> R) -> Option<R> {
    POPUP.with(|p| p.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn grid_metrics(count: usize, scale: f32) -> (usize, usize, f32, f32, i32, i32) {
    let cols = count.clamp(1, MAX_COLS);
    let rows = count.max(1).div_ceil(cols);
    let cell = (38.0 * scale).round();
    let pad = (6.0 * scale).round();
    let w = (pad * 2.0 + cols as f32 * cell).ceil() as i32;
    let h = (pad * 2.0 + rows as f32 * cell).ceil() as i32;
    (cols, rows, cell, pad, w, h)
}

fn any_mouse_down() -> bool {
    unsafe {
        (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_MBUTTON.0 as i32) as u16 & 0x8000) != 0
    }
}

fn ensure() {
    if POPUP.with(|p| p.borrow().is_some()) {
        return;
    }
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: util::hinstance(),
            lpszClassName: w!("WinDock.TrayOverflow"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("WinDock.TrayOverflow"),
            w!("WinDock Tray Overflow"),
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
        POPUP.with(|p| {
            *p.borrow_mut() = Some(OverflowPopup::new(hwnd, acrylic));
        });
    }
}

pub fn is_visible() -> bool {
    with(|p| p.visible).unwrap_or(false)
}

pub fn toggle(anchor_x: i32, top: i32, toggle_rect: RECT, scale: f32, spill: Vec<TrayKey>) {
    if is_visible() {
        hide();
        return;
    }
    SPILL.with(|s| *s.borrow_mut() = spill);
    let items = drawer_items();
    if items.is_empty() {
        return;
    }
    ensure();
    with(|p| {
        p.anchor_x = anchor_x;
        p.top = top;
        p.toggle_rect = toggle_rect;
        p.scale = scale;
        p.show(items);
    });
}

pub fn refresh_if_visible() {
    if !is_visible() {
        return;
    }
    let items = drawer_items();
    if items.is_empty() {
        hide();
        return;
    }
    with(|p| p.update(items));
}

pub fn hide() {
    with(|p| p.hide());
}

/// The drawer with these icons, the mouse over the one numbered `hover`. Bars drawn until `None` is
/// asked for show it open.
#[cfg(test)]
pub(crate) fn picture(icons: Option<&[Rc<Pixmap>]>, hover: usize, scale: f32) -> Option<Pixmap> {
    let mut p = OverflowPopup::new(HWND::default(), false);
    let pm = icons.map(|icons| {
        p.items = icons.iter().map(|i| (TrayKey { hwnd: 0, uid: 0, guid: None }, Some(i.clone()), String::new())).collect();
        (p.scale, p.hover, p.visible) = (scale, Some(hover), true);
        p.lay_out();
        p.render();
        p.pm.take().unwrap()
    });
    POPUP.with(|c| *c.borrow_mut() = pm.is_some().then_some(p));
    pm
}

impl OverflowPopup {
    fn new(hwnd: HWND, acrylic: bool) -> Self {
        OverflowPopup {
            hwnd,
            acrylic,
            visible: false,
            items: vec![],
            anchor_x: 0,
            top: 0,
            toggle_rect: RECT::default(),
            scale: 1.0,
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            cols: 1,
            cell: 38.0,
            pad: 6.0,
            hover: None,
            pressed: None,
            drag: None,
            tracking: false,
            was_btn_down: false,
            fg_at_open: HWND::default(),
            pm: None,
        }
    }

    fn lay_out(&mut self) {
        let (cols, _, cell, pad, w, h) = grid_metrics(self.items.len(), self.scale);
        self.cols = cols;
        self.cell = cell;
        self.pad = pad;
        self.w = w;
        self.h = h;
    }

    /// New icon list while open: keep the hover / press and the open-time state, so a tray
    /// icon changing (a tooltip, a new icon) does not drop what the cursor is on.
    fn update(&mut self, items: Vec<(TrayKey, Option<Rc<Pixmap>>, String)>) {
        let n = items.len();
        let keep = (self.hover, self.pressed, self.was_btn_down, self.fg_at_open);
        let drag = self.drag;
        self.show(items);
        self.drag = drag.and_then(|d| Some(DrawerDrag { item: self.items.iter().position(|t| t.0 == d.key)?, ..d }));
        self.hover = keep.0.filter(|&i| i < n);
        self.pressed = keep.1.filter(|&i| i < n);
        self.was_btn_down = keep.2;
        self.fg_at_open = keep.3;
        if self.hover.is_some() || self.pressed.is_some() {
            self.render();
        }
    }

    fn show(&mut self, items: Vec<(TrayKey, Option<Rc<Pixmap>>, String)>) {
        self.items = items;
        self.hover = None;
        self.pressed = None;
        self.drag = None;
        self.lay_out();
        let (w, h) = (self.w, self.h);
        let (mon, _) = util::monitor_at(POINT { x: self.anchor_x, y: self.top });
        let margin = (8.0 * self.scale).round() as i32;
        self.x = (self.anchor_x - w / 2).clamp(mon.left + margin, (mon.right - w - margin).max(mon.left + margin));
        self.y = self.top.clamp(mon.top + margin, (mon.bottom - h - margin).max(mon.top + margin));
        self.visible = true;
        self.was_btn_down = any_mouse_down();
        self.fg_at_open = unsafe { GetForegroundWindow() };
        // Paint fresh pixmap before showing to avoid a 1-frame stale/black flash.
        self.render();
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                self.x,
                self.y,
                self.w,
                self.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            SetTimer(Some(self.hwnd), T_POLL, 50, None);
        }
    }

    fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.hover = None;
        self.pressed = None;
        if self.drag.take().is_some_and(|d| d.active) {
            crate::menubar::drawer_drag_cancel();
        }
        self.tracking = false;
        self.pm = None;
        self.items.clear();
        tooltip::hide();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_POLL);
            let _ = KillTimer(Some(self.hwnd), T_TIP);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        gfx::release_blit_scratch();
        util::post(&util::MENUBAR_HWND, util::WM_APP_REDRAW);
    }

    fn cell_rect(&self, i: usize) -> (f32, f32, f32, f32) {
        let col = i % self.cols;
        let row = i / self.cols;
        (self.pad + col as f32 * self.cell, self.pad + row as f32 * self.cell, self.cell, self.cell)
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if x < self.pad || y < self.pad {
            return None;
        }
        let col = ((x - self.pad) / self.cell) as usize;
        let row = ((y - self.pad) / self.cell) as usize;
        if col >= self.cols {
            return None;
        }
        let idx = row * self.cols + col;
        (idx < self.items.len()).then_some(idx)
    }

    fn render(&mut self) {
        let (w, h) = (self.w.max(1), self.h.max(1));
        if self.pm.as_ref().map(|p| p.width() as i32 != w || p.height() as i32 != h).unwrap_or(true) {
            self.pm = Pixmap::new(w as u32, h as u32);
        }
        let Some(mut pm) = self.pm.take() else { return };
        let s = self.scale;
        // Same surface as WinDock menus: shell-like #2C2C2C tint over Acrylic, solid fallback.
        pm.fill(tiny_skia::Color::TRANSPARENT);
        let surface = if self.acrylic { theme::FLYOUT_TINT } else { theme::FLYOUT_SOLID };
        gfx::fill_rrect(&mut pm, 0.0, 0.0, w as f32, h as f32, theme::RADIUS_OVERLAY * s, surface);
        let isz = (18.0 * s).round();
        for (i, (_, icon, _)) in self.items.iter().enumerate() {
            let (cx, cy, cw, ch) = self.cell_rect(i);
            if self.hover == Some(i) {
                if let Some(p) = gfx::rounded_rect(cx + 2.0 * s, cy + 2.0 * s, cw - 4.0 * s, ch - 4.0 * s, 4.0 * s) {
                    gfx::fill_path(&mut pm, &p, HOVER);
                    gfx::stroke_path(&mut pm, &p, HOVER_BORDER, 1.0);
                }
            }
            if let Some(img) = icon {
                let held = self.drag.is_some_and(|d| d.active && d.item == i);
                gfx::draw_image(
                    &mut pm,
                    img,
                    (cx + (cw - isz) / 2.0).round(),
                    (cy + (ch - isz) / 2.0).round(),
                    isz,
                    if held { 0.3 } else { 1.0 },
                );
            }
        }
        // the dragged icon under the cursor while it is still over the drawer
        if let Some(d) = self.drag.filter(|d| d.active) {
            if let Some(img) = self.items.get(d.item).and_then(|t| t.1.as_ref()) {
                let (x, y) = ((d.pt.x - self.x) as f32, (d.pt.y - self.y) as f32);
                gfx::draw_image(&mut pm, img, (x - isz / 2.0).round(), (y - isz / 2.0).round(), isz, 1.0);
            }
        }
        self.pm = Some(pm);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn poll(&mut self) {
        if !self.visible {
            return;
        }
        let esc = unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
        if esc {
            self.hide();
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        if !fg.is_invalid() && fg != self.fg_at_open && !util::is_own_window(fg) {
            self.hide();
            return;
        }
        let btn = any_mouse_down();
        let edge = btn && !self.was_btn_down;
        self.was_btn_down = btn;
        if edge {
            let p = util::cursor_pos();
            let inside = p.x >= self.x && p.x < self.x + self.w && p.y >= self.y && p.y < self.y + self.h;
            let on_toggle = p.x >= self.toggle_rect.left
                && p.x < self.toggle_rect.right
                && p.y >= self.toggle_rect.top
                && p.y < self.toggle_rect.bottom;
            if !inside && !on_toggle {
                self.hide();
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let _prof = crate::prof::Scope::new("overflow", msg, if msg == WM_TIMER { wp.0 } else { 0 });
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            POPUP.with(|p| {
                if let Ok(g) = p.try_borrow() {
                    if let Some(pm) = g.as_ref().and_then(|x| x.pm.as_ref()) {
                        gfx::blit_alpha(hdc, pm);
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_xy(lp);
            // Dragging a held icon: past a few px it leaves the drawer for the Menu Bar.
            let moved = with(|p| {
                let mut d = p.drag?;
                d.pt = POINT { x: p.x + x, y: p.y + y };
                let far = ((d.pt.x - d.down.x).pow(2) + (d.pt.y - d.down.y).pow(2)) as f32 >= (5.0 * p.scale).powi(2);
                if !d.active && far {
                    d.active = true;
                    p.hover = None;
                    p.pressed = None;
                    tooltip::hide();
                    let _ = KillTimer(Some(hwnd), T_TIP);
                }
                p.drag = Some(d);
                if !d.active {
                    return None;
                }
                p.render();
                Some((d.key, p.items.get(d.item).and_then(|t| t.1.clone()), d.pt))
            })
            .flatten();
            if let Some((key, icon, pt)) = moved {
                crate::menubar::drawer_drag_move(key, icon, pt);
                return LRESULT(0);
            }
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
                let hit = p.hit(x as f32, y as f32);
                if hit != p.hover {
                    p.hover = hit;
                    p.render();
                    tooltip::hide();
                    let _ = KillTimer(Some(hwnd), T_TIP);
                    if hit.is_some() {
                        SetTimer(Some(hwnd), T_TIP, 350, None);
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|p| {
                p.tracking = false;
                if p.hover.take().is_some() {
                    p.render();
                }
            });
            tooltip::hide();
            let _ = KillTimer(Some(hwnd), T_TIP);
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let (x, y) = util::lparam_xy(lp);
            let ended = with(|p| {
                p.pressed = p.hit(x as f32, y as f32);
                let was = p.drag.take().is_some_and(|d| d.active);
                if msg == WM_LBUTTONDOWN {
                    let pt = POINT { x: p.x + x, y: p.y + y };
                    p.drag = p.pressed.map(|i| DrawerDrag { item: i, key: p.items[i].0, down: pt, pt, active: false });
                }
                if was {
                    p.render();
                }
                was
            })
            .unwrap_or(false);
            if ended {
                crate::menubar::drawer_drag_cancel();
            }
            if msg == WM_LBUTTONDOWN {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let ended = with(|p| {
                let was = p.drag.take().is_some_and(|d| d.active);
                if was {
                    p.render();
                }
                was
            })
            .unwrap_or(false);
            if ended {
                crate::menubar::drawer_drag_cancel();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            let (x, y) = util::lparam_xy(lp);
            if msg == WM_LBUTTONUP {
                // A held icon dragged out: drop it on the Menu Bar (or back into the drawer).
                let drag = with(|p| {
                    let d = p.drag.take()?;
                    p.pressed = if d.active { None } else { p.pressed };
                    d.active.then(|| {
                        p.render();
                        (d.key, POINT { x: p.x + x, y: p.y + y })
                    })
                })
                .flatten();
                let _ = ReleaseCapture();
                if let Some((key, pt)) = drag {
                    crate::menubar::drawer_drag_drop(key, pt);
                    return LRESULT(0);
                }
            }
            let item = with(|p| {
                let h = p.hit(x as f32, y as f32);
                let ok = h.is_some() && h == p.pressed;
                p.pressed = None;
                if !ok {
                    return None;
                }
                let i = h?;
                let (cx, cy, cw, ch) = p.cell_rect(i);
                let anchor = POINT { x: p.x + (cx + cw / 2.0) as i32, y: p.y + (cy + ch) as i32 };
                Some((p.items[i].0, anchor))
            })
            .flatten();
            if let Some((key, anchor)) = item {
                if msg == WM_MBUTTONUP {
                    // Middle-click moves the icon right back to the main Menu Bar.
                    tray::toggle_overflow_for_key(key);
                } else {
                    let kind = if msg == WM_RBUTTONUP { Click::Right } else { Click::Left };
                    hide();
                    let cur = util::cursor_pos();
                    let pt = POINT { x: cur.x, y: anchor.y.max(cur.y) };
                    tray::click(key, kind, pt);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wp.0 {
                T_POLL => {
                    with(|p| p.poll());
                }
                T_TIP => {
                    let _ = KillTimer(Some(hwnd), T_TIP);
                    let tip = with(|p| {
                        let i = p.hover?;
                        let key = p.items.get(i)?.0;
                        let live = tray::tip_for(key);
                        let text = if live.is_empty() { p.items.get(i)?.2.clone() } else { live };
                        if text.is_empty() {
                            return None;
                        }
                        let (cx, cy, cw, ch) = p.cell_rect(i);
                        Some((text, p.x + (cx + cw / 2.0) as i32, p.y + (cy + ch + 4.0 * p.scale) as i32, p.scale))
                    })
                    .flatten();
                    if let Some((text, tx, ty, s)) = tip {
                        tooltip::show(&text, tx, ty, s);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_metrics_wraps_after_five_icons_per_row() {
        let (c1, r1, _, _, w1, h1) = grid_metrics(3, 1.0);
        assert_eq!((c1, r1), (3, 1));
        assert!(w1 > h1);

        let (c2, r2, _, _, _, _) = grid_metrics(7, 1.0);
        assert_eq!((c2, r2), (5, 2));

        let (c3, r3, _, _, _, _) = grid_metrics(1, 2.0);
        assert_eq!((c3, r3), (1, 1));
    }
}
