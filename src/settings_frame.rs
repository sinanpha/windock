//! Pure geometry of the WinDock app window chrome (Task Manager style): the 48px custom
//! title bar with its centered search box, hit testing, and the NavigationView pane.
//! No Win32 calls here, so everything is unit-tested.

/// Title bar layout in client px at a given DPI scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameMetrics {
    pub title_h: f32,
    pub icon_x: f32,
    pub icon_size: f32,
    pub title_x: f32,
    pub search_h: f32,
    pub search_max_w: f32,
    /// Width of the system caption buttons (minimize, maximize, close: 3 × 46).
    pub caption_w: f32,
    pub scale: f32,
}

pub fn frame_metrics(scale: f32) -> FrameMetrics {
    let s = scale;
    FrameMetrics {
        title_h: (48.0 * s).round(),
        icon_x: (16.0 * s).round(),
        icon_size: (16.0 * s).round(),
        title_x: (48.0 * s).round(),
        search_h: (32.0 * s).round(),
        search_max_w: (400.0 * s).round(),
        caption_w: (138.0 * s).round(),
        scale: s,
    }
}

/// The centered search box `(x, y, w, h)`: at most 400px wide, kept 12px clear of the title
/// text and of the caption buttons; `None` when less than 160px would remain.
pub fn search_rect(win_w: f32, title_text_right: f32, m: &FrameMetrics) -> Option<(f32, f32, f32, f32)> {
    let s = m.scale;
    let left = title_text_right + 12.0 * s;
    let right = win_w - m.caption_w - 12.0 * s;
    let w = m.search_max_w.min(right - left).floor();
    if w < 160.0 * s {
        return None;
    }
    let x = (win_w / 2.0 - w / 2.0).clamp(left, right - w).round();
    let y = ((m.title_h - m.search_h) / 2.0).round();
    Some((x, y, w, m.search_h))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleHit {
    /// Empty title bar: drag to move, double-click to maximize.
    Caption,
    Search,
    /// The system-drawn minimize / maximize / close buttons (DWM handles them).
    CaptionButtons,
    ResizeTop,
    Client,
}

pub fn title_hit(
    x: f32,
    y: f32,
    win_w: f32,
    m: &FrameMetrics,
    search: Option<(f32, f32, f32, f32)>,
    resize_border: f32,
) -> TitleHit {
    if y >= m.title_h {
        return TitleHit::Client;
    }
    if y < resize_border {
        return TitleHit::ResizeTop;
    }
    if x >= win_w - m.caption_w {
        return TitleHit::CaptionButtons;
    }
    if let Some((sx, sy, sw, sh)) = search {
        if x >= sx && x < sx + sw && y >= sy && y < sy + sh {
            return TitleHit::Search;
        }
    }
    TitleHit::Caption
}

/// NavigationView pane geometry, in body coordinates (the body starts under the title bar).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavGeom {
    pub pane_w: f32,
    pub compact: bool,
    pub item_h: f32,
    /// Horizontal margin of an item's highlight inside the pane.
    pub item_margin: f32,
    /// X center of the 16px item icon.
    pub icon_cx: f32,
    pub label_x: f32,
    /// Hamburger button `(x, y, w, h)`.
    pub hamburger: (f32, f32, f32, f32),
    /// Y of the first navigation item.
    pub items_y: f32,
}

/// Expanded 280px, compact 48px (icons only). Compact when the user collapsed it or the
/// window is narrower than 860 logical px.
pub fn nav_geometry(win_w: f32, scale: f32, user_compact: bool) -> NavGeom {
    let s = scale;
    let compact = user_compact || win_w < (860.0 * s).round();
    let hamburger = ((4.0 * s).round(), (4.0 * s).round(), (40.0 * s).round(), (36.0 * s).round());
    NavGeom {
        pane_w: if compact { (48.0 * s).round() } else { (280.0 * s).round() },
        compact,
        item_h: (40.0 * s).round(),
        item_margin: (4.0 * s).round(),
        icon_cx: (24.0 * s).round(),
        label_x: (48.0 * s).round(),
        hamburger,
        items_y: hamburger.1 + hamburger.3 + (4.0 * s).round(),
    }
}

/// Windows places a maximized window's edges past the monitor by the frame thickness; with
/// a custom frame the client area must be inset by that much so nothing is cut off.
pub fn maximized_inset(frame_thickness: i32, maximized: bool) -> i32 {
    if maximized {
        frame_thickness
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_metrics_scale_with_dpi() {
        assert_eq!(frame_metrics(1.25).title_h, 60.0);
        assert_eq!(frame_metrics(2.0).caption_w, 276.0);
    }

    #[test]
    fn search_rect_never_overlaps_title_or_caption_buttons() {
        let m = frame_metrics(1.25);
        let win_w = 640.0 * 1.25;
        let title_right = m.title_x + 60.0 * 1.25;
        if let Some((x, _, w, _)) = search_rect(win_w, title_right, &m) {
            assert!(x >= title_right + 12.0 * 1.25);
            assert!(x + w <= win_w - m.caption_w - 12.0 * 1.25);
        }
        assert_eq!(search_rect(1600.0, 100.0, &frame_metrics(1.0)).unwrap().2, 400.0);
    }

    #[test]
    fn title_hit_regions() {
        let m = frame_metrics(1.0);
        let s = search_rect(1000.0, 110.0, &m);
        assert_eq!(title_hit(200.0, 10.0, 1000.0, &m, s, 6.0), TitleHit::Caption);
        assert_eq!(title_hit(500.0, 24.0, 1000.0, &m, s, 6.0), TitleHit::Search);
        assert_eq!(title_hit(990.0, 10.0, 1000.0, &m, s, 6.0), TitleHit::CaptionButtons);
        assert_eq!(title_hit(300.0, 2.0, 1000.0, &m, s, 6.0), TitleHit::ResizeTop);
        assert_eq!(title_hit(300.0, 60.0, 1000.0, &m, s, 6.0), TitleHit::Client);
    }

    #[test]
    fn nav_auto_compacts_below_860_and_on_user_request() {
        assert!(!nav_geometry(1000.0, 1.0, false).compact);
        assert!(nav_geometry(859.0, 1.0, false).compact);
        assert!(nav_geometry(1000.0, 1.0, true).compact);
        assert_eq!(nav_geometry(1000.0, 1.0, false).pane_w, 280.0);
        assert_eq!(nav_geometry(800.0, 2.0, false).pane_w, 96.0);
    }

    #[test]
    fn maximized_client_is_inset_by_frame() {
        assert_eq!(maximized_inset(8, true), 8);
        assert_eq!(maximized_inset(8, false), 0);
    }
}
