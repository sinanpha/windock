//! The Menu Bar's own status icons, drawn after macOS: battery, Wi-Fi and the controls button.
//! All are given their middle, in pixels, and `s`, the display's scale.

use tiny_skia::{BlendMode, FillRule, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapPaint, PremultipliedColorU8, Rect, Stroke, Transform};

use crate::gfx::{self, DrawTarget, Rgba};

// Sizes in points, a little smaller than on macOS (battery 23 x 12, controls 14 x 13).
const BODY_W: f32 = 22.0;
const BODY_H: f32 = 11.0;
const NUB_GAP: f32 = 1.0;
const NUB_W: f32 = 1.5;
pub const BATTERY_W: f32 = BODY_W + NUB_GAP + NUB_W;
pub const WIFI_W: f32 = 15.4;
pub const CONTROLS_W: f32 = 13.0;
/// From the middle of the waves to their ends (a little under 45°).
const WIFI_ANGLE: f32 = 0.7574;

const WHITE: Rgba = [255, 255, 255, 255];
const LOW: Rgba = [255, 69, 58, 255];
const OUTLINE: Rgba = [255, 255, 255, 128];

/// How many times larger the icons are drawn than shown. The rasterizer grades an edge in 16 steps
/// only, which looks coarse on icons this small.
const FINER: usize = 4;

/// A picture of an icon, in pixels of the screen, drawn `FINER` times larger.
struct Layer {
    big: Pixmap,
    at: (i32, i32),
}

impl Layer {
    /// Covers `w` x `h` pixels from (`x`, `y`), which are whole.
    fn new(x: f32, y: f32, w: f32, h: f32) -> Option<Self> {
        let big = Pixmap::new(w.ceil() as u32 * FINER as u32, h.ceil() as u32 * FINER as u32)?;
        Some(Self { big, at: (x as i32, y as i32) })
    }

    fn to_big(&self) -> Transform {
        Transform::from_translate(-self.at.0 as f32, -self.at.1 as f32).post_scale(FINER as f32, FINER as f32)
    }

    fn fill(&mut self, path: Option<Path>, c: Rgba) {
        if let Some(p) = path {
            self.big.fill_path(&p, &solid(c), FillRule::EvenOdd, self.to_big(), None);
        }
    }

    fn stroke(&mut self, path: Option<Path>, c: Rgba, width: f32) {
        if let Some(p) = path {
            let line = Stroke { width, line_join: LineJoin::Round, ..Default::default() };
            self.big.stroke_path(&p, &solid(c), &line, self.to_big(), None);
        }
    }

    fn erase(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        if let Some(r) = Rect::from_ltrb(x0, y0, x1, y1) {
            let clear = Paint { blend_mode: BlendMode::Clear, anti_alias: false, ..Default::default() };
            self.big.fill_rect(r, &clear, self.to_big(), None);
        }
    }

    fn show<T: DrawTarget + ?Sized>(self, pm: &mut T, opacity: f32) {
        let (bw, n) = (self.big.width() as usize, FINER * FINER);
        let Some(mut small) = Pixmap::new(self.big.width() / FINER as u32, self.big.height() / FINER as u32) else { return };
        let (w, big) = (small.width() as usize, self.big.pixels());
        for (i, out) in small.pixels_mut().iter_mut().enumerate() {
            let first = (i / w * bw + i % w) * FINER;
            let mut sum = [n / 2; 4];
            for row in 0..FINER {
                for p in &big[first + row * bw..][..FINER] {
                    for (s, c) in sum.iter_mut().zip([p.red(), p.green(), p.blue(), p.alpha()]) {
                        *s += c as usize;
                    }
                }
            }
            let [r, g, b, a] = sum.map(|s| (s / n) as u8);
            *out = PremultipliedColorU8::from_rgba(r, g, b, a).unwrap_or(PremultipliedColorU8::TRANSPARENT);
        }
        let paint = PixmapPaint { opacity, ..Default::default() };
        pm.as_pixmap_mut().draw_pixmap(self.at.0, self.at.1, small.as_ref(), &paint, Transform::identity(), None);
    }
}

fn solid(c: Rgba) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Default::default() };
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p
}

/// A fine outline around the level. While it charges the outline is open around a bolt instead,
/// and once it is charged it looks as full as it is.
pub fn draw_battery<T: DrawTarget + ?Sized>(pm: &mut T, cx: f32, cy: f32, s: f32, pct: u8, ac: bool) {
    // Whole pixels everywhere, so the thin outline stays sharp at every scale.
    let line = s.round().max(1.0);
    let (w, h) = ((BODY_W * s).round(), (BODY_H * s).round());
    let (x, y) = ((cx - BATTERY_W * s / 2.0).round(), (cy - h / 2.0).round());
    let Some(mut icon) = Layer::new(x - 1.0, y - 1.0, BATTERY_W * s + 4.0, h + 2.0) else { return };
    icon.stroke(gfx::rounded_rect(x + line / 2.0, y + line / 2.0, w - line, h - line, 3.0 * s), OUTLINE, line);
    let (nub_x, nub_h) = (x + w + (NUB_GAP * s).round(), 4.2 * s);
    icon.fill(nub(nub_x, y + h / 2.0, NUB_W * s, nub_h), OUTLINE);
    if ac && pct < 100 {
        let (mx, my) = (x + w / 2.0, y + h / 2.0);
        icon.erase(mx - 1.8 * s, y - 1.0, mx + 3.4 * s, my);
        icon.erase(mx - 3.4 * s, my, mx + 1.8 * s, y + h + 1.0);
        icon.fill(bolt(mx, my, s), WHITE);
    } else {
        let inset = line * 2.0;
        let level = ((w - inset * 2.0) * pct.min(100) as f32 / 100.0).round().max(line * 2.0);
        let color = if pct <= 20 && !ac { LOW } else { WHITE };
        icon.fill(gfx::rounded_rect(x + inset, y + inset, level, h - inset * 2.0, 1.4 * s), color);
    }
    icon.show(pm, 1.0);
}

/// The battery's terminal: flat on the left, round on the right.
fn nub(x: f32, cy: f32, w: f32, h: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(x, cy - h / 2.0);
    pb.cubic_to(x + w * 1.3, cy - h / 4.0, x + w * 1.3, cy + h / 4.0, x, cy + h / 2.0);
    pb.close();
    pb.finish()
}

fn bolt(cx: f32, cy: f32, s: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    for (i, (x, y)) in [(1.3, -5.5), (-3.5, 0.8), (-0.2, 0.8), (-1.3, 5.5), (3.5, -0.8), (0.2, -0.8)].into_iter().enumerate() {
        let (x, y) = (cx + x * s, cy + y * s);
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.close();
    pb.finish()
}

/// A dot and two waves, with softened corners; dim without a connection.
pub fn draw_wifi<T: DrawTarget + ?Sized>(pm: &mut T, cx: f32, cy: f32, s: f32, connected: bool) {
    draw_wifi_in(pm, cx, cy, s, if connected { WHITE } else { [255, 255, 255, 89] }, 3);
}

/// The same in a color; of its three parts `lit` are full, the outer ones faint.
pub fn draw_wifi_in<T: DrawTarget + ?Sized>(pm: &mut T, cx: f32, cy: f32, s: f32, color: Rgba, lit: usize) {
    let full = [color[0], color[1], color[2], 255];
    let half = WIFI_W * s / 2.0;
    let r = half / WIFI_ANGLE.sin();
    let bottom = (cy + r / 2.0).round();
    let soft = r * 0.025;
    let Some(mut icon) = Layer::new((cx - half).floor() - 1.0, (bottom - r).floor() - 1.0, half * 2.0 + 4.0, r + 4.0) else { return };
    for (i, (outer, inner)) in [(1.0, 0.813), (0.647, 0.464), (0.306, 0.0)].into_iter().enumerate() {
        let c = if i + lit >= 3 { full } else { [color[0], color[1], color[2], 90] };
        // (drawn smaller by the radius of the corners, which the line adds again)
        let part = ring_part(cx, bottom, outer * r, inner * r, soft);
        icon.fill(part.clone(), c);
        if c[3] == 255 {
            icon.stroke(part, c, soft * 2.0);
        }
    }
    icon.show(pm, color[3] as f32 / 255.0);
}

/// The part of the ring between two radii around (`cx`, `cy`) that is up to `WIFI_ANGLE` from
/// straight up, smaller by `inset` all around.
fn ring_part(cx: f32, cy: f32, outer: f32, inner: f32, inset: f32) -> Option<Path> {
    // half of an arc: its end, and the point the curve leaves it towards, right of the middle
    let arc = |r: f32| {
        let a = WIFI_ANGLE - inset / r;
        let k = 4.0 / 3.0 * (a / 2.0).tan();
        ((r * a.sin(), r * a.cos()), (r * (a.sin() - k * a.cos()), r * (a.cos() + k * a.sin())))
    };
    let mut pb = PathBuilder::new();
    let (end, ctl) = arc(outer - inset);
    pb.move_to(cx - end.0, cy - end.1);
    pb.cubic_to(cx - ctl.0, cy - ctl.1, cx + ctl.0, cy - ctl.1, cx + end.0, cy - end.1);
    if inner > 0.0 {
        let (end, ctl) = arc(inner + inset);
        pb.line_to(cx + end.0, cy - end.1);
        pb.cubic_to(cx + ctl.0, cy - ctl.1, cx - ctl.0, cy - ctl.1, cx - end.0, cy - end.1);
    } else {
        pb.line_to(cx, cy - inset / WIFI_ANGLE.sin());
    }
    pb.close();
    pb.finish()
}

/// Two switches, as on macOS' Control Center: one that is off above one that is on.
pub fn draw_controls<T: DrawTarget + ?Sized>(pm: &mut T, cx: f32, cy: f32, s: f32) {
    let line = s.round().max(1.0);
    let (w, h, gap) = ((CONTROLS_W * s).round(), (5.5 * s).round(), s.round().max(1.0));
    let (x, y) = ((cx - w / 2.0).round(), (cy - h - gap / 2.0).round());
    let Some(mut icon) = Layer::new(x - 1.0, y - 1.0, w + 2.0, h * 2.0 + gap + 2.0) else { return };
    let r = h / 2.0;
    icon.stroke(gfx::rounded_rect(x + line / 2.0, y + line / 2.0, w - line, h - line, r), WHITE, line);
    icon.fill(PathBuilder::from_circle(x + r, y + r, r - line - 0.3 * s), WHITE);
    // (the lower knob is a hole: the paths are filled even-odd)
    let y = y + h + gap;
    let mut pb = PathBuilder::new();
    if let Some(body) = gfx::rounded_rect(x, y, w, h, r) {
        pb.push_path(&body);
    }
    pb.push_circle(x + w - r, y + r, r - line * 0.95);
    icon.fill(pb.finish(), WHITE);
    icon.show(pm, 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Pixmap;

    const SCALES: [f32; 5] = [1.0, 1.25, 1.5, 2.0, 3.0];

    fn alpha(pm: &Pixmap, x: f32, y: f32) -> u8 {
        pm.pixel(x as u32, y as u32).unwrap().alpha()
    }

    fn battery(s: f32, pct: u8, ac: bool) -> Pixmap {
        let mut pm = Pixmap::new((60.0 * s).round() as u32, (28.0 * s).round() as u32).unwrap();
        let (w, h) = (pm.width() as f32, pm.height() as f32);
        draw_battery(&mut pm, w / 2.0, h / 2.0, s, pct, ac);
        pm
    }

    /// The left edge of the battery `battery` draws.
    fn battery_x(s: f32) -> f32 {
        ((60.0 * s).round() / 2.0 - BATTERY_W * s / 2.0).round()
    }

    #[test]
    fn the_battery_is_a_fine_sharp_outline_around_its_level() {
        for s in SCALES {
            let pm = battery(s, 50, false);
            let column = |x: f32| -> Vec<u8> { (0..pm.height()).map(|y| alpha(&pm, battery_x(s) + BODY_W * s * x, y as f32)).filter(|a| *a > 0).collect() };
            // through the empty half: only the top and bottom line, with no half-lit pixels next to
            // them, and quieter than the level
            let empty = column(0.75);
            assert_eq!(empty.len(), 2 * s.round() as usize, "scale {s}: {empty:?}");
            assert!(empty.iter().all(|a| *a == empty[0] && (90..160).contains(a)), "scale {s}: {empty:?}");
            assert!(column(0.3).contains(&255), "scale {s}: level");
        }
    }

    #[test]
    fn a_charging_battery_is_open_around_a_bolt_and_shows_no_level() {
        for s in SCALES {
            let pm = battery(s, 80, true);
            let (cx, cy) = (battery_x(s) + (BODY_W * s).round() / 2.0, pm.height() as f32 / 2.0);
            assert!(alpha(&pm, cx, cy) > 200, "scale {s}: the bolt");
            assert_eq!(alpha(&pm, cx - 7.0 * s, cy), 0, "scale {s}: no level");
            // the outline makes room for the bolt's tips
            let top = (0..pm.height()).find(|y| alpha(&pm, cx - 7.0 * s, *y as f32) > 0).unwrap() as f32;
            assert_eq!(alpha(&pm, cx - 0.9 * s, top), 0, "scale {s}");
        }
    }

    #[test]
    fn a_charged_battery_looks_full_also_when_plugged_in() {
        assert!(battery(2.0, 100, true).data() == battery(2.0, 100, false).data());
    }

    #[test]
    fn a_low_battery_is_red() {
        let pm = battery(2.0, 20, false);
        let p = pm.pixel(battery_x(2.0) as u32 + 6, 28).unwrap();
        assert!(p.red() > 200 && p.green() < 110, "{p:?}");
    }

    #[test]
    fn round_edges_are_finely_graded() {
        // (the rasterizer alone knows some 16 steps between an edge and its background, which
        // looks coarse on icons this small)
        let mut pm = Pixmap::new(80, 56).unwrap();
        draw_wifi(&mut pm, 40.0, 28.0, 2.0, true);
        let steps: std::collections::BTreeSet<u8> = pm.pixels().iter().map(|p| p.alpha()).collect();
        assert!(steps.len() > 60, "{}", steps.len());
    }

    #[test]
    fn wifi_is_a_dot_and_two_separate_waves() {
        for s in SCALES {
            let (w, h) = ((40.0 * s).round(), (28.0 * s).round());
            let mut pm = Pixmap::new(w as u32, h as u32).unwrap();
            draw_wifi(&mut pm, w / 2.0, h / 2.0, s, true);
            // up the middle: lit three times
            let col: Vec<bool> = (0..h as u32).map(|y| alpha(&pm, w / 2.0, y as f32) > 128).collect();
            assert_eq!(col.windows(2).filter(|p| !p[0] && p[1]).count(), 3, "scale {s}: {col:?}");
            // as wide as it says, the same on both sides, and in the middle of the bar
            let lit = |x: u32| (0..h as u32).any(|y| alpha(&pm, x as f32, y as f32) > 40);
            let (a, b) = ((0..w as u32).find(|x| lit(*x)).unwrap() as f32, (0..w as u32).rfind(|x| lit(*x)).unwrap() as f32 + 1.0);
            assert!((b - a - WIFI_W * s).abs() <= 2.0, "scale {s}: {a}..{b}");
            assert!(((a + b) / 2.0 - w / 2.0).abs() <= 0.5, "scale {s}: {a}..{b}");
            let (top, bottom) = (col.iter().position(|l| *l).unwrap() as f32, col.iter().rposition(|l| *l).unwrap() as f32 + 1.0);
            assert!(((top + bottom) / 2.0 - h / 2.0).abs() <= 1.0, "scale {s}: {top}..{bottom}");
        }
    }

    #[test]
    fn the_waves_have_softened_corners() {
        // (large, to see the corners)
        let s = 20.0;
        let mut pm = Pixmap::new(400, 400).unwrap();
        draw_wifi(&mut pm, 200.0, 200.0, s, true);
        // where the left corner of the big wave would be if it were sharp
        let half = WIFI_W * s / 2.0;
        let r = half / WIFI_ANGLE.sin();
        let top = (0..400).find(|y| alpha(&pm, 200.0, *y as f32) > 128).unwrap() as f32;
        let corner = (200.0 - half, top + r * (1.0 - WIFI_ANGLE.cos()));
        assert!(alpha(&pm, corner.0 + 1.0, corner.1) < 60);
        assert_eq!(alpha(&pm, corner.0 + 7.0, corner.1), 255);
    }

    #[test]
    fn wifi_is_dim_without_a_connection() {
        let brightest = |connected| {
            let mut pm = Pixmap::new(80, 56).unwrap();
            draw_wifi(&mut pm, 40.0, 28.0, 2.0, connected);
            pm.pixels().iter().map(|p| p.alpha()).max().unwrap()
        };
        assert_eq!(brightest(true), 255);
        assert!((60..130).contains(&brightest(false)));
    }

    #[test]
    fn the_controls_are_a_switch_that_is_off_above_one_that_is_on() {
        for s in SCALES {
            let (w, h) = ((40.0 * s).round(), (28.0 * s).round());
            let mut pm = Pixmap::new(w as u32, h as u32).unwrap();
            draw_controls(&mut pm, w / 2.0, h / 2.0, s);
            let at = |dx: f32, dy: f32| alpha(&pm, w / 2.0 + dx * s, h / 2.0 + dy * s);
            let third = CONTROLS_W / 2.0 - 2.75; // the middle of a knob
            assert!(at(-third, -3.2) > 200, "scale {s}: a knob on the left, off");
            assert!(at(1.0, -3.2) < 60, "scale {s}: an empty switch");
            assert!(at(-2.0, 3.2) > 200, "scale {s}: a full switch");
            assert!(at(third, 3.2) < 60, "scale {s}: a knob on the right, on");
        }
    }
}
