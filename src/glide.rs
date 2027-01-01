//! Scrolling that glides to where the wheel sent it instead of jumping there.

use std::time::{Duration, Instant};

/// A page that scrolls. At rest until `turn`; then `step` once a frame (`util::FRAME_MS`).
#[derive(Default)]
pub struct Glide(Option<Run>);

struct Run {
    /// Where the page is, and the pixel it is shown at.
    pos: f32,
    at: f32,
    to: f32,
    /// How fast what is left gets smaller.
    rate: f32,
    last: Instant,
}

impl Glide {
    /// Where the page at `now` is on its way to: the next turn of the wheel goes on from there.
    pub fn aim(&self, now: f32) -> f32 {
        self.0.as_ref().filter(|r| r.at == now).map_or(now, |r| r.to)
    }

    /// Send the page at `from` to `to`; `gentle`: in the small steps of a touchpad, which are
    /// followed closely. True: it was at rest, its frames have to start.
    pub fn turn(&mut self, from: f32, to: f32, gentle: bool, t: Instant) -> bool {
        let rate = if gentle { 45.0 } else { 18.0 };
        if let Some(r) = self.0.as_mut().filter(|r| r.at == from) {
            (r.to, r.rate) = (to, rate);
            return false;
        }
        // (the first frame moves it already)
        let last = t.checked_sub(Duration::from_millis(16)).unwrap_or(t);
        self.0 = Some(Run { pos: from, at: from, to, rate, last });
        true
    }

    /// Where the page at `now` is a frame later, to the pixel (`px`: how large one is). None: at
    /// rest, or something else put the page elsewhere.
    pub fn step(&mut self, now: f32, px: f32, t: Instant) -> Option<f32> {
        let Some(r) = self.0.as_mut().filter(|r| r.at == now && r.at != r.to) else {
            self.0 = None;
            return None;
        };
        let dt = t.saturating_duration_since(r.last).as_secs_f32().clamp(0.001, 0.05);
        r.last = t;
        r.pos += (r.to - r.pos) * (1.0 - (-r.rate * dt).exp());
        r.at = if (r.to - r.pos).abs() < px { r.to } else { (r.pos / px).round() * px };
        Some(r.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The places a page is at after one turn of the wheel, a picture of the screen apart.
    fn places(g: &mut Glide, from: f32, to: f32, gentle: bool) -> Vec<f32> {
        let mut t = Instant::now();
        assert!(g.turn(from, to, gentle, t));
        let mut at = vec![from];
        while let Some(y) = g.step(*at.last().unwrap(), 1.0, t) {
            at.push(y);
            t += Duration::from_millis(16);
            assert!(at.len() < 100, "never there: {at:?}");
        }
        at
    }

    #[test]
    fn a_notch_glides_and_ends_where_it_should() {
        let at = places(&mut Glide::default(), 0.0, 120.0, false);
        assert_eq!(*at.last().unwrap(), 120.0);
        assert!(at[1] > 0.0, "the first frame moves already");
        assert!((8..=30).contains(&at.len()), "{at:?}");
        assert!(at.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] < 50.0), "{at:?}");
        assert!(at.iter().all(|y| y.fract() == 0.0), "{at:?}");
        // most of it is done soon
        assert!(at[7] > 90.0, "{at:?}");
    }

    #[test]
    fn a_touchpad_is_followed_closely() {
        let at = places(&mut Glide::default(), 0.0, 20.0, true);
        assert!(at[3] >= 15.0, "{at:?}");
    }

    #[test]
    fn notches_add_up() {
        let (mut g, t) = (Glide::default(), Instant::now());
        g.turn(0.0, 100.0, false, t);
        let y = g.step(0.0, 1.0, t).unwrap();
        assert_eq!(g.aim(y), 100.0);
        assert!(!g.turn(y, 200.0, false, t), "its frames go on");
        assert_eq!(g.aim(y), 200.0);
    }

    #[test]
    fn it_lets_go_when_the_page_was_put_elsewhere() {
        let (mut g, t) = (Glide::default(), Instant::now());
        g.turn(0.0, 100.0, false, t);
        g.step(0.0, 1.0, t).unwrap();
        // another page, or a shorter one
        assert_eq!(g.aim(0.0), 0.0);
        assert_eq!(g.step(0.0, 1.0, t), None);
        assert!(g.turn(0.0, 50.0, false, t), "its frames start again");
    }
}
