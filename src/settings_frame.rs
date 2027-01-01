//! Pure geometry of the Glasspier app window chrome (Task Manager style): the 48px custom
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
    /// Width of the caption buttons (minimize, maximize, close: 3 × 46).
    pub caption_w: f32,
    /// Width of one caption button.
    pub caption_button_w: f32,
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
        caption_w: 3.0 * (46.0 * s).round(),
        caption_button_w: (46.0 * s).round(),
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

/// The window buttons Glasspier draws itself in its title bar. (The system ones are sized for
/// the standard caption, so in our 48px bar they sat high, and hugged the screen edge when
/// the window was maximized.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

impl CaptionButton {
    pub const ALL: [CaptionButton; 3] = [CaptionButton::Minimize, CaptionButton::Maximize, CaptionButton::Close];
}

/// `(x, y, w, h)` of a caption button: 46px wide and the full title bar tall, right-aligned
/// in the order minimize, maximize, close.
pub fn caption_button_rect(win_w: f32, m: &FrameMetrics, b: CaptionButton) -> (f32, f32, f32, f32) {
    let from_right = match b {
        CaptionButton::Close => 1.0,
        CaptionButton::Maximize => 2.0,
        CaptionButton::Minimize => 3.0,
    };
    (win_w - from_right * m.caption_button_w, 0.0, m.caption_button_w, m.title_h)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleHit {
    /// Empty title bar: drag to move, double-click to maximize.
    Caption,
    Search,
    /// One of Glasspier's minimize / maximize / close buttons.
    Button(CaptionButton),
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
    // The buttons reach the top edge (like Windows' own): no resize strip above them.
    if x >= win_w - m.caption_w {
        let b = CaptionButton::ALL
            .into_iter()
            .find(|&b| {
                let (bx, _, bw, _) = caption_button_rect(win_w, m, b);
                x >= bx && x < bx + bw
            })
            .unwrap_or(CaptionButton::Close);
        return TitleHit::Button(b);
    }
    if y < resize_border {
        return TitleHit::ResizeTop;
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
        assert_eq!(title_hit(990.0, 10.0, 1000.0, &m, s, 6.0), TitleHit::Button(CaptionButton::Close));
        assert_eq!(title_hit(930.0, 40.0, 1000.0, &m, s, 6.0), TitleHit::Button(CaptionButton::Maximize));
        assert_eq!(title_hit(870.0, 2.0, 1000.0, &m, s, 6.0), TitleHit::Button(CaptionButton::Minimize));
        assert_eq!(title_hit(300.0, 2.0, 1000.0, &m, s, 6.0), TitleHit::ResizeTop);
        assert_eq!(title_hit(300.0, 60.0, 1000.0, &m, s, 6.0), TitleHit::Client);
    }

    #[test]
    fn caption_buttons_fill_the_title_bar_and_tile_the_right_edge() {
        let m = frame_metrics(1.5);
        let close = caption_button_rect(1200.0, &m, CaptionButton::Close);
        let max = caption_button_rect(1200.0, &m, CaptionButton::Maximize);
        let min = caption_button_rect(1200.0, &m, CaptionButton::Minimize);
        assert_eq!(close, (1200.0 - 69.0, 0.0, 69.0, 72.0));
        assert_eq!(max.0 + max.2, close.0);
        assert_eq!(min.0 + min.2, max.0);
        assert_eq!(min.0, 1200.0 - m.caption_w);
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
