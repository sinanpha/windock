//! A small click-through tooltip window (used for tray icons in the menu bar).

use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::theme;
use crate::gfx::{self, Canvas};
use crate::util;

thread_local! {
    static TIP: RefCell<Option<(HWND, Canvas, bool)>> = const { RefCell::new(None) };
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, wp, lp)
}

fn ensure() -> Option<HWND> {
    TIP.with(|t| {
        let mut t = t.try_borrow_mut().ok()?;
        if t.is_none() {
            unsafe {
                util::register_class(w!("WinDock.Tooltip"), Some(proc_));
                let h = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                    w!("WinDock.Tooltip"),
                    w!(""),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(util::hinstance()),
                    None,
                )
                .ok()?;
                *t = Some((h, Canvas::default(), false));
            }
        }
        t.as_ref().map(|x| x.0)
    })
}

/// Most lines a tooltip shows (a tray tip is at most 127 characters).
const MAX_LINES: usize = 6;

/// Break `text` into lines at most `max_w` wide (as `width` measures them): at its own line
/// breaks, then between words; a word too wide on its own is cut by `fit`. At most `max_lines`
/// lines, the last one ending in "…" when text was left out.
fn wrap_lines(text: &str, max_w: f32, max_lines: usize, width: impl Fn(&str) -> f32, fit: impl Fn(&str) -> String) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cut = false;
    'paras: for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let cand = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if width(&cand) <= max_w {
                line = cand;
                continue;
            }
            if !line.is_empty() {
                if out.len() == max_lines {
                    cut = true;
                    break 'paras;
                }
                out.push(std::mem::take(&mut line));
            }
            line = if width(word) <= max_w { word.to_string() } else { fit(word) };
        }
        if out.len() == max_lines {
            cut = !line.is_empty();
            break;
        }
        if !line.is_empty() {
            out.push(line);
        }
    }
    if cut {
        if let Some(last) = out.last_mut() {
            *last = fit(&format!("{} …", last.trim_end_matches('…')));
            if !last.ends_with('…') {
                last.push('…');
            }
        }
    }
    out
}

fn max_tooltip_text_width(mon_w: i32, scale: f32) -> f32 {
    let pad = 20.0 * scale;
    let by_scale = 340.0 * scale;
    let by_mon = (mon_w as f32 * 0.45 - pad).max(120.0 * scale);
    by_scale.min(by_mon)
}

/// Show `text` centred horizontally on `x`, with its top edge at `y`.
pub fn show(text: &str, x: i32, y: i32, scale: f32) {
    let Some(_) = ensure() else { return };
    TIP.with(|t| {
        let Ok(mut t) = t.try_borrow_mut() else { return };
        let Some((h, canvas, visible)) = t.as_mut() else { return };
        let fonts = gfx::fonts();
        let fs = 12.5 * scale;
        let (mon, _) = util::monitor_at(POINT { x, y });
        let max_text_w = max_tooltip_text_width(mon.right - mon.left, scale);
        let lines = wrap_lines(
            text,
            max_text_w,
            MAX_LINES,
            |s| gfx::text_width(&fonts.regular, fs, s),
            |s| gfx::fit_text(&fonts.regular, fs, s, max_text_w),
        );
        if lines.is_empty() {
            return;
        }
        let tw = lines
            .iter()
            .map(|l| gfx::text_width(&fonts.regular, fs, l))
            .fold(0.0, f32::max);
        let line_h = fs * 1.35;
        let w = (tw + 20.0 * scale).ceil() as i32;
        let hgt = (lines.len() as f32 * line_h + 12.0 * scale).ceil() as i32;
        let min_left = mon.left + 4;
        let left = (x - w / 2).clamp(min_left, (mon.right - w - 4).max(min_left));
        let Some(mut pm) = canvas.begin(w, hgt) else { return };
        let pm = &mut pm;
        if let Some(p) = gfx::rounded_rect(0.5, 0.5, w as f32 - 1.0, hgt as f32 - 1.0, 4.0 * scale) {
            gfx::fill_path(pm, &p, theme::FLYOUT_SOLID);
            gfx::stroke_path(pm, &p, [theme::FLYOUT_BORDER_RGB[0], theme::FLYOUT_BORDER_RGB[1], theme::FLYOUT_BORDER_RGB[2], 255], 1.0);
        }
        for (i, l) in lines.iter().enumerate() {
            let base = 6.0 * scale + line_h * i as f32 + line_h * 0.5 + fs * 0.36;
            gfx::draw_text(pm, &fonts.regular, fs, 10.0 * scale, base, l, theme::TEXT_PRIMARY);
        }
        canvas.present(*h, left, y);
        *visible = true;
        unsafe {
            // Re-assert HWND_TOPMOST so the tooltip stays above recently opened topmost popups (e.g. TrayOverflow).
            let _ = SetWindowPos(
                *h,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    });
}

pub fn hide() {
    TIP.with(|t| {
        if let Ok(mut t) = t.try_borrow_mut() {
            if let Some((h, canvas, visible)) = t.as_mut() {
                if *visible {
                    *visible = false;
                    unsafe {
                        let _ = ShowWindow(*h, SW_HIDE);
                    }
                    canvas.release();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One unit per character; `fit` keeps what fits and adds "…".
    fn wrap(text: &str, max_w: f32, max_lines: usize) -> Vec<String> {
        let fit = |s: &str| {
            let n = (max_w as usize).saturating_sub(1);
            if s.chars().count() <= max_w as usize { s.to_string() } else { s.chars().take(n).collect::<String>() + "…" }
        };
        wrap_lines(text, max_w, max_lines, |s| s.chars().count() as f32, fit)
    }

    #[test]
    fn long_tooltips_wrap_between_words_instead_of_being_cut() {
        assert_eq!(wrap("Google Drive", 20.0, 6), vec!["Google Drive"]);
        assert_eq!(wrap("one two three four five", 10.0, 6), vec!["one two", "three four", "five"]);
        // the app's own line breaks are kept, each line wrapped on its own
        assert_eq!(wrap("Drive\nUp to date and synced", 12.0, 6), vec!["Drive", "Up to date", "and synced"]);
        // a word too long for a line is cut
        assert_eq!(wrap("a verylongwordindeed b", 8.0, 6), vec!["a", "verylon…", "b"]);
        // too many lines: the last one shown ends in "…"
        assert_eq!(wrap("aa bb cc dd ee", 2.0, 2), vec!["aa", "b…"]);
        assert!(wrap("", 10.0, 6).is_empty());
    }

    #[test]
    fn tooltip_max_width_clamps_for_narrow_and_wide_monitors() {
        assert!((max_tooltip_text_width(1920, 1.0) - 340.0).abs() < 0.01);
        assert!((max_tooltip_text_width(1920, 1.5) - 510.0).abs() < 0.01);
        assert!(max_tooltip_text_width(640, 1.0) <= 270.0);
    }
}
