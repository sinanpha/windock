//! The pages of the macOS-style panels: what is where, how it looks and what a click on it does.
//! A page is one function that runs twice: first only to measure (no picture), then to draw. All
//! places are in points, counted from the panel's own corner.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use tiny_skia::{PathBuilder, Pixmap, PixmapMut};

use crate::apps::IconSet;
use crate::bluetooth::Kind;
use crate::controls::{Internet, Network, State};
use crate::gfx::{self, Rgba};
use crate::i18n::{self, tr, trf, Lang};
use crate::notices::{self, Notice};
use crate::status_icons;
use crate::sysinfo::{self, Status};
use crate::text::FontFace;
use crate::wifi_join::{Key, Secret};

const WHITE: Rgba = [255, 255, 255, 255];
const SOFT: Rgba = [255, 255, 255, 214];
const FAINT: Rgba = [255, 255, 255, 150];
const BLUE: Rgba = [10, 132, 255, 255];
const RED: Rgba = [255, 69, 58, 255];
const INK: Rgba = [28, 28, 32, 255];

/// Text is larger than its place says: the panels are small (`SIZE`), it stays readable.
const TEXT: f32 = 1.12;

// The heights and gaps keep the proportions of the Control Center of macOS.
const GAP: f32 = 14.0;
const COL_GAP: f32 = 14.0;
const PILL_H: f32 = 66.0;
const BUTTON_H: f32 = 60.0;
/// A button with its caption.
const CELL_H: f32 = 81.0;
/// A tile with a title and a slider.
const SLIDER_H: f32 = 84.0;
/// The round part of a slider.
const KNOB: f32 = 22.0;
const FOOTER_H: f32 = 32.0;
const MORE_H: f32 = 24.0;
/// How large the panels are: one of their points is this many of the screen's.
pub const SIZE: f32 = 0.8;
/// Every panel is as wide as Windows' Quick Settings: 360 points of the screen.
pub const WIDTH: f32 = 360.0 / SIZE;
const CONTROLS_W: f32 = WIDTH - PAD * 2.0;
const COL: f32 = (CONTROLS_W - COL_GAP * 3.0) / 4.0;
const MENU_W: f32 = WIDTH;
const NOTICES_W: f32 = WIDTH - PAD * 2.0;
const PAD: f32 = 15.0;
/// Of the sheet below the tiles.
const SHEET_RADIUS: f32 = 24.0;
/// Of the tiles, both as on macOS.
const TILE_RADIUS: f32 = 15.0;
const CHIP_RADIUS: f32 = 11.0;
/// Of the wide tiles of the controls: they are as round as those of macOS 26.
const ROUND: f32 = 28.0;
const ROW: f32 = 40.0;
const OTHER_NETWORKS: usize = 8;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Controls,
    Wifi,
    Bluetooth,
    Sound,
    Battery,
    Notices,
}

impl Page {
    /// Loose tiles lie on a sheet of glass that is larger by this much all around, so what is
    /// behind the panel does not show between them. The small pages are one tile: 0.
    pub fn pad(self) -> f32 {
        match self {
            Page::Controls | Page::Notices => PAD,
            _ => 0.0,
        }
    }

    /// Of the corners of the sheet.
    pub fn radius(self) -> f32 {
        if self == Page::Controls { 38.0 } else { SHEET_RADIUS }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Slider {
    Brightness,
    Volume,
    /// The program's path.
    App(String),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    Show(Page),
    Wifi,
    Bluetooth,
    /// Connect this device or let go of it.
    Link(String, bool),
    Quiet,
    Tile(&'static str),
    /// Show or hide this round button (while the controls are edited).
    Keep(&'static str),
    Edit,
    PlayPause,
    Next,
    Previous,
    Slide(Slider),
    Mute,
    Join(String),
    /// Leave the network in use.
    Disconnect,
    /// Look for networks now.
    Scan,
    /// Show or hide what can be done with this known network.
    Details(String),
    /// Whether Windows joins it by itself.
    Auto(String, bool),
    /// The second click does it.
    Forget(String),
    /// Also the weaker networks.
    AllNets,
    /// Show or hide the place for a hidden network's name and password.
    Hidden,
    TypeName,
    /// Show or hide the place for this network's password.
    Password(String),
    /// Type into it.
    Type,
    Reveal,
    /// Join with what was typed.
    Connect,
    /// Show the buttons that are not among the chosen ones, or hide them again.
    More,
    Output(String),
    /// A page of Windows' Settings.
    Open(&'static str),
    Notice(u32),
    Dismiss(Vec<u32>),
    Expand(String),
    AllApps,
    AskNotices,
    /// Months further, 0: back to today.
    Month(i32),
    /// The calendar itself: the wheel leafs through it.
    Calendar,
    /// From the days to the months to the years.
    Zoom,
    /// This many months from today was picked.
    Pick(i32),
}

/// The place where a network's password is typed.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Entry {
    pub ssid: String,
    pub key: Key,
    pub password: Secret,
    /// The password is readable.
    pub shown: bool,
    /// The network was tried and did not let us in.
    pub failed: bool,
    /// A character was typed that Wi-Fi passwords do not have: an input method is on.
    pub odd: bool,
    /// For a network that does not tell its name: `name` is typed too, `ssid` is empty.
    pub hidden: bool,
    pub name: String,
    /// The keys go to the name.
    pub on_name: bool,
}

impl Entry {
    /// A typed character. True: Enter.
    pub fn typed(&mut self, c: char) -> bool {
        if self.on_name {
            match c {
                '\r' | '\t' => self.on_name = false,
                '\u{8}' => drop(self.name.pop()),
                '\u{7f}' => self.name.clear(),
                // (names have up to 32 bytes)
                c if !c.is_control() && c != '\u{fffd}' && self.name.len() + c.len_utf8() <= 32 => self.name.push(c),
                _ => {}
            }
            self.failed = false;
            return false;
        }
        match c {
            '\t' if self.hidden => {
                self.on_name = true;
                return false;
            }
            '\r' => return true,
            '\u{8}' => self.password.pop(),
            // Ctrl+Backspace
            '\u{7f}' => self.password.clear(),
            c if c.is_control() => return false,
            c => self.odd = !self.password.push(c) && !c.is_ascii(),
        }
        self.failed = false;
        false
    }

    /// The network it is about.
    pub fn network(&self) -> &str {
        if self.hidden { &self.name } else { &self.ssid }
    }

    /// Enough was typed to try it. (Whether a hidden network has a password only the user knows.)
    pub fn ready(&self) -> bool {
        !self.network().trim().is_empty() && (self.password.is_whole() || self.hidden && self.password.text().is_empty())
    }

    pub fn paste(&mut self, text: &str) {
        text.trim().chars().filter(|c| !c.is_control()).for_each(|c| {
            self.typed(c);
        });
    }
}

/// The buttons there are: name, glyph, caption.
pub const TILES: [(&str, char, &str); 10] = [
    ("dark", '\0', "Nền tối"),
    ("night", '\u{F08C}', "Ánh sáng đêm"),
    ("airplane", '\u{E709}', "Máy bay"),
    ("captions", '\u{ED1E}', "Phụ đề"),
    ("access", '\u{E776}', "Trợ năng"),
    ("studio", '\u{E794}', "Studio"),
    ("cast", '\u{EC15}', "Truyền"),
    ("project", '\u{EBC6}', "Chiếu"),
    ("hotspot", '\u{E704}', "Phát Wi-Fi"),
    ("share", '\u{E72D}', "Chia sẻ gần"),
];

fn caption(id: &str) -> &'static str {
    match id {
        "dark" => tr("Nền tối"),
        "night" => tr("Ánh sáng đêm"),
        "airplane" => tr("Máy bay"),
        "captions" => tr("Phụ đề"),
        "access" => tr("Trợ năng"),
        "studio" => tr("Studio"),
        "cast" => tr("Truyền"),
        "hotspot" => tr("Phát Wi-Fi"),
        "share" => tr("Chia sẻ gần"),
        _ => tr("Chiếu"),
    }
}

/// Everything a page shows.
pub struct Model {
    pub page: Page,
    /// The page was reached from the controls: it has a way back.
    pub back: bool,
    pub state: State,
    pub sys: Status,
    /// Where the brightness was dragged to: the screen itself knows whole percents only.
    pub dragged: Option<f32>,
    pub tiles: Vec<String>,
    pub editing: bool,
    /// Also the buttons that are not among the chosen ones.
    pub more: bool,
    pub art: Option<Pixmap>,
    pub joining: Option<String>,
    pub entry: Option<Entry>,
    /// The Bluetooth device that is being connected.
    pub linking: Option<String>,
    /// The one that could not be.
    pub unlinked: Option<String>,
    /// The known network that is shown with what can be done with it.
    pub details: Option<String>,
    /// "Forget" was clicked once.
    pub sure: bool,
    /// Also the weaker networks.
    pub all_nets: bool,
    /// The keyboard is ours.
    pub typing: bool,
    /// None: not read yet.
    pub notices: Option<notices::List>,
    pub icons: HashMap<String, Rc<IconSet>>,
    pub open_groups: HashSet<String>,
    pub all_apps: bool,
    pub month: i32,
    pub view: View,
    /// Unix seconds, and the local date (year, month, day).
    pub now: i64,
    pub today: (i32, i32, i32),
    /// 0: weeks start on Monday, 6: on Sunday.
    pub week_start: i32,
    /// How high the panel may be.
    pub room: f32,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            page: Page::Controls,
            back: false,
            state: State::default(),
            sys: Status { battery: None, battery_secs: None, volume: None, net: sysinfo::Net::None },
            dragged: None,
            tiles: vec![],
            editing: false,
            more: false,
            art: None,
            joining: None,
            entry: None,
            linking: None,
            unlinked: None,
            details: None,
            sure: false,
            all_nets: false,
            typing: false,
            notices: None,
            icons: HashMap::new(),
            open_groups: HashSet::new(),
            all_apps: false,
            month: 0,
            view: View::Days,
            now: 0,
            today: (2026, 1, 1),
            week_start: 0,
            room: 800.0,
        }
    }
}

impl Model {
    /// The buttons that are not among the chosen ones.
    pub fn spare(&self) -> impl Iterator<Item = &'static (&'static str, char, &'static str)> + '_ {
        TILES.iter().filter(|t| !self.tiles.iter().any(|id| id == t.0))
    }

    /// Where a slider is (0..=1).
    pub fn level(&self, which: &Slider) -> f32 {
        match which {
            Slider::Brightness => {
                let b = self.state.brightness.unwrap_or(0);
                // (something else may have changed it since)
                self.dragged.filter(|v| whole_percent(*v) == b).unwrap_or(b as f32 / 100.0)
            }
            Slider::Volume => self.sys.volume.map_or(0.0, |(v, muted)| if muted { 0.0 } else { v }),
            Slider::App(exe) => self.state.sounds.iter().find(|a| a.exe == *exe).map_or(0.0, |a| a.level),
        }
    }
}

pub fn whole_percent(level: f32) -> u8 {
    (level * 100.0).round() as u8
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn area(x: f32, y: f32, w: f32, h: f32) -> Area {
    Area { x, y, w, h }
}

impl Area {
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn mid(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    /// How far (0..=1) a slider is whose knob has its middle at `x`.
    pub fn along(&self, x: f32) -> f32 {
        ((x - self.x - KNOB / 2.0) / (self.w - KNOB)).clamp(0.0, 1.0)
    }
    /// The middle of the knob of a slider at `level`.
    fn knob(&self, level: f32) -> f32 {
        self.x + KNOB / 2.0 + (self.w - KNOB) * level.clamp(0.0, 1.0)
    }
    /// How far from the middle of the knob the mouse took it. 0 next to it.
    pub fn grip(&self, level: f32, x: f32) -> f32 {
        let off = x - self.knob(level);
        if off.abs() <= KNOB / 2.0 { off } else { 0.0 }
    }
}

/// Glass goes below everything else and is drawn on its own (`glass.rs`).
#[derive(Clone, PartialEq, Debug)]
pub struct Tile {
    pub at: Area,
    pub radius: f32,
}

pub struct Ui<'a, 'b> {
    pm: Option<&'a mut PixmapMut<'b>>,
    s: f32,
    /// Where the page's corner is in the picture, in points.
    from: (f32, f32),
    hover: Option<Act>,
    /// Whether the mouse holds down what it is on.
    pressed: bool,
    pub tiles: Vec<Tile>,
    pub hits: Vec<(Area, Act)>,
}

impl<'a, 'b> Ui<'a, 'b> {
    pub fn measure(s: f32) -> Self {
        Self { pm: None, s, from: (0.0, 0.0), hover: None, pressed: false, tiles: vec![], hits: vec![] }
    }

    pub fn draw(pm: &'a mut PixmapMut<'b>, s: f32, from: (f32, f32), hover: Option<Act>, pressed: bool) -> Self {
        Self { pm: Some(pm), s, from, hover, pressed, tiles: vec![], hits: vec![] }
    }

    /// The page and its size.
    pub fn page(&mut self, m: &Model) -> (f32, f32) {
        match m.page {
            Page::Controls => controls(self, m),
            Page::Wifi => wifi(self, m),
            Page::Sound => sound(self, m),
            Page::Bluetooth => bluetooth(self, m),
            Page::Battery => battery(self, m),
            Page::Notices => notification_center(self, m),
        }
    }

    fn px(&self, a: Area) -> (f32, f32, f32, f32) {
        ((a.x + self.from.0) * self.s, (a.y + self.from.1) * self.s, a.w * self.s, a.h * self.s)
    }

    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        ((x + self.from.0) * self.s, (y + self.from.1) * self.s)
    }

    /// Whether what is this high from `y` on is above or below the picture: no need to draw it.
    fn unseen(&self, y: f32, h: f32) -> bool {
        let top = (y + self.from.1) * self.s;
        self.pm.as_ref().is_some_and(|pm| top > pm.height() as f32 || top + h * self.s < 0.0)
    }

    fn tile(&mut self, at: Area, radius: f32) {
        self.tiles.push(Tile { at, radius });
    }

    /// A click here does `act`; lit while the mouse is on it, darker while it is held down.
    fn hit(&mut self, a: Area, radius: f32, act: Act) {
        if self.hover.as_ref() == Some(&act) {
            self.fill(a, radius, if self.pressed { [0, 0, 0, 64] } else { [255, 255, 255, 26] });
        }
        self.hits.push((a, act));
    }

    fn fill(&mut self, a: Area, radius: f32, c: Rgba) {
        let (x, y, w, h) = self.px(a);
        let r = radius * self.s;
        if let Some(pm) = self.pm.as_deref_mut() {
            gfx::fill_rrect(pm, x, y, w, h, r, c);
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, d: f32, c: Rgba) {
        self.fill(area(cx - d / 2.0, cy - d / 2.0, d, d), d / 2.0, c);
    }

    fn width(&self, text: &str, size: f32, bold: bool) -> f32 {
        gfx::text_width(face(bold), size * TEXT * self.s, text) / self.s
    }

    #[allow(clippy::too_many_arguments)]
    /// Cut off after `max` points. Returns how wide it became.
    fn text(&mut self, x: f32, baseline: f32, size: f32, bold: bool, c: Rgba, text: &str, max: f32) -> f32 {
        if self.unseen(baseline - size * 1.5, size * 2.5) {
            return 0.0;
        }
        let (px, py) = self.at(x, baseline);
        let (font, size) = (face(bold), size * TEXT * self.s);
        let text = gfx::fit_text(font, size, text, max * self.s);
        if let Some(pm) = self.pm.as_deref_mut() {
            gfx::draw_text(pm, font, size, px.round(), py.round(), &text, c);
        }
        gfx::text_width(font, size, &text) / self.s
    }

    #[allow(clippy::too_many_arguments)]
    fn text_mid(&mut self, cx: f32, baseline: f32, size: f32, bold: bool, c: Rgba, text: &str, max: f32) {
        let w = self.width(text, size, bold).min(max);
        self.text(cx - w / 2.0, baseline, size, bold, c, text, max + 0.5);
    }

    fn text_end(&mut self, right: f32, baseline: f32, size: f32, c: Rgba, text: &str) -> f32 {
        let w = self.width(text, size, false);
        self.text(right - w, baseline, size, false, c, text, w + 1.0);
        w
    }

    /// A number that changes while a slider is dragged, up to `right`: digit by digit, as every new
    /// text costs some 2 ms (see `ready`).
    fn number(&mut self, right: f32, baseline: f32, size: f32, c: Rgba, text: &str) {
        let mut x = right;
        for ch in text.chars().rev() {
            x -= self.text_end(x, baseline, size, c, ch.encode_utf8(&mut [0; 4]));
        }
    }

    fn glyph(&mut self, cx: f32, cy: f32, size: f32, ch: char, c: Rgba) {
        let (x, y) = self.at(cx, cy);
        let size = (size * self.s).round();
        if let Some(pm) = self.pm.as_deref_mut() {
            gfx::draw_glyph_centered(pm, &FontFace::Icons, size, ch, x, y, c);
        }
    }

    fn wifi(&mut self, cx: f32, cy: f32, size: f32, c: Rgba, lit: usize) {
        let (x, y) = self.at(cx, cy);
        let s = self.s * size / 15.4;
        if let Some(pm) = self.pm.as_deref_mut() {
            status_icons::draw_wifi_in(pm, x, y, s, c, lit);
        }
    }

    fn picture(&mut self, img: &Pixmap, a: Area) {
        let (x, y, w, _) = self.px(a);
        if let Some(pm) = self.pm.as_deref_mut() {
            gfx::draw_image(pm, img, x.round(), y.round(), w.round(), 1.0);
        }
    }

    fn line(&mut self, x: f32, y: f32, w: f32) {
        self.fill(area(x, y, w, 1.0 / self.s.max(1.0)), 0.0, [255, 255, 255, 44]);
    }

    fn switch(&mut self, right: f32, cy: f32, on: bool) {
        let a = area(right - 38.0, cy - 11.0, 38.0, 22.0);
        self.fill(a, 11.0, if on { BLUE } else { [255, 255, 255, 62] });
        self.circle(if on { right - 11.0 } else { right - 27.0 }, cy, 18.0, WHITE);
    }

    /// The hit area is as wide as the track, and the knob stays on it: see `Area::along`.
    fn slider(&mut self, x: f32, cy: f32, w: f32, value: f32, act: Slider) {
        let hit = area(x, cy - 13.0, w, 26.0);
        let knob = hit.knob(value);
        self.fill(area(x, cy - 3.0, w, 6.0), 3.0, [255, 255, 255, 62]);
        self.fill(area(x, cy - 3.0, knob - x, 6.0), 3.0, WHITE);
        // (a thin shadow parts it from the white half of the track)
        self.circle(knob, cy + 0.5, KNOB + 1.5, [0, 0, 0, 56]);
        self.circle(knob, cy, KNOB, WHITE);
        self.hits.push((hit, Act::Slide(act)));
    }

    #[allow(clippy::too_many_arguments)]
    /// A small glass button around `text`; returns its right edge.
    fn chip(&mut self, x: f32, y: f32, h: f32, radius: f32, text: &str, act: Act) -> f32 {
        let w = self.width(text, 12.0, false) + 26.0;
        let a = area(x, y, w, h);
        self.tile(a, radius);
        self.hit(a, radius, act);
        self.text(x + 13.0, y + h / 2.0 + 4.3, 12.0, false, WHITE, text, w);
        x + w
    }
}

fn face(bold: bool) -> &'static FontFace {
    let f = gfx::fonts();
    if bold {
        &f.bold
    } else {
        &f.regular
    }
}

/// The middle of the round icon in a pill.
const ICON_X: f32 = 33.0;

/// The connected Bluetooth device, or how many there are.
fn devices_in_use(st: &State) -> String {
    let mut all = st.devices.iter().filter(|d| d.connected && st.bluetooth == Some(true));
    match (all.next(), all.count()) {
        (None, _) => on_off(st, st.bluetooth).into(),
        (Some(d), 0) => d.name.clone(),
        (_, more) => tr("{} thiết bị").replace("{}", &(more + 1).to_string()),
    }
}

fn on_off(st: &State, on: Option<bool>) -> &'static str {
    match on {
        Some(true) => tr("Bật"),
        Some(false) => tr("Tắt"),
        None if !st.known => "…",
        None => tr("Không có"),
    }
}

// ---------------------------------------------------------------- controls

fn controls(ui: &mut Ui, m: &Model) -> (f32, f32) {
    let st = &m.state;
    let half = COL * 2.0 + COL_GAP;
    let col = |i: usize| i as f32 * (COL + COL_GAP);

    let on = st.wifi == Some(true);
    let below = match (st.wifi, st.ssid()) {
        (Some(true), Some(name)) => name.to_string(),
        (Some(true), None) => tr("Chưa kết nối").into(),
        (state, _) => on_off(st, state).into(),
    };
    pill(ui, 0.0, 0.0, half, on, "Wi-Fi", &below, Act::Wifi, Act::Show(Page::Wifi));
    ui.wifi(ICON_X, PILL_H / 2.0, 21.0, if on { BLUE } else { WHITE }, 3);

    let y = PILL_H + GAP;
    let on = st.bluetooth == Some(true);
    pill(ui, 0.0, y, half, on, "Bluetooth", &devices_in_use(st), Act::Bluetooth, Act::Show(Page::Bluetooth));
    ui.glyph(ICON_X, y + PILL_H / 2.0, 20.0, '\u{E702}', if on { BLUE } else { WHITE });

    now_playing(ui, m, area(col(2), 0.0, half, PILL_H * 2.0 + GAP));

    let mut y = y + PILL_H + GAP;
    let on = st.quiet == Some(true);
    pill(ui, 0.0, y, half, on, tr("Không làm phiền"), on_off(st, st.quiet), Act::Quiet, Act::Quiet);
    ui.glyph(ICON_X, y + PILL_H / 2.0, 20.0, '\u{E708}', if on { [94, 92, 230, 255] } else { WHITE });

    // the buttons: two next to the last pill, then four a row
    let shown: Vec<_> = if m.editing {
        TILES.iter().collect()
    } else {
        let kept = m.tiles.iter().filter_map(|id| TILES.iter().find(|t| t.0 == id));
        kept.chain(m.spare().filter(|_| m.more)).collect()
    };
    for (i, t) in shown.iter().enumerate() {
        let slot = i + 2;
        button(ui, m, t, col(slot % 4), y + (slot / 4) as f32 * (CELL_H + GAP));
    }
    y += if shown.is_empty() { PILL_H + GAP } else { (shown.len() + 2).div_ceil(4) as f32 * (CELL_H + GAP) };

    if !m.editing && m.spare().next().is_some() {
        let text = if m.more { tr("Thu lại") } else { tr("Xem thêm") };
        let w = ui.width(text, 11.0, false) + 44.0;
        let a = area((CONTROLS_W - w) / 2.0, y - 4.0, w, MORE_H);
        ui.fill(a, MORE_H / 2.0, [255, 255, 255, 20]);
        ui.hit(a, MORE_H / 2.0, Act::More);
        ui.text(a.x + 14.0, a.mid().1 + 4.0, 11.0, false, SOFT, text, w);
        ui.glyph(a.x + w - 18.0, a.mid().1 + 0.5, 9.0, if m.more { '\u{E70E}' } else { '\u{E70D}' }, SOFT);
        y += MORE_H + GAP - 4.0;
    }

    if let Some(b) = st.brightness {
        let a = area(0.0, y, CONTROLS_W, SLIDER_H);
        ui.tile(a, ROUND);
        ui.text(19.0, y + 31.0, 13.0, true, WHITE, tr("Màn hình"), 280.0);
        ui.number(CONTROLS_W - 20.0, y + 31.0, 12.0, SOFT, &format!("{b}%"));
        ui.glyph(27.0, y + 57.0, 15.0, '\u{EC8A}', WHITE);
        ui.glyph(CONTROLS_W - 28.0, y + 57.0, 18.0, '\u{E706}', WHITE);
        ui.slider(45.0, y + 57.0, CONTROLS_W - 92.0, m.level(&Slider::Brightness), Slider::Brightness);
        y += SLIDER_H + GAP;
    }
    if let Some((level, muted)) = m.sys.volume {
        ui.tile(area(0.0, y, CONTROLS_W, SLIDER_H), ROUND);
        ui.text(19.0, y + 31.0, 13.0, true, WHITE, tr("Âm thanh"), 230.0);
        ui.number(CONTROLS_W - 20.0, y + 31.0, 12.0, SOFT, &percent(level, muted));
        volume_row(ui, 19.0, y + 57.0, CONTROLS_W - 19.0 - 36.0, level, muted);
        let more = area(CONTROLS_W - 45.0, y + 42.0, 30.0, 30.0);
        ui.fill(more, 15.0, [255, 255, 255, 48]);
        ui.hit(more, 15.0, Act::Show(Page::Sound));
        ui.glyph(more.mid().0, more.mid().1, 14.0, '\u{E7F5}', WHITE);
        y += SLIDER_H + GAP;
    }

    footer(ui, m, y);
    (CONTROLS_W, y + FOOTER_H)
}

/// Everything the sliders of the controls may come to show at scale `s`, drawn ahead.
pub fn ready(s: f32) {
    crate::text::prepare(*face(false), 12.0 * TEXT * s, "0123456789%");
    crate::text::prepare(FontFace::Icons, (15.0 * s).round(), "\u{E74F}\u{E992}");
}

/// What the volume is, as Windows says it.
fn percent(level: f32, muted: bool) -> String {
    format!("{:.0}%", if muted { 0.0 } else { level * 100.0 })
}

/// Loudspeaker, track, loudspeaker from `x` to `right`.
fn volume_row(ui: &mut Ui, x: f32, cy: f32, right: f32, level: f32, muted: bool) {
    let silent = muted || level < 0.005;
    ui.hit(area(x - 4.0, cy - 12.0, 24.0, 24.0), 12.0, Act::Mute);
    ui.glyph(x + 8.0, cy, 15.0, if silent { '\u{E74F}' } else { '\u{E992}' }, WHITE);
    ui.glyph(right - 9.0 - 4.0, cy, 17.0, '\u{E995}', WHITE);
    ui.slider(x + 25.0, cy, right - x - 25.0 - 30.0, if muted { 0.0 } else { level }, Slider::Volume);
}

#[allow(clippy::too_many_arguments)]
fn pill(ui: &mut Ui, x: f32, y: f32, w: f32, on: bool, title: &str, below: &str, switch: Act, more: Act) {
    let a = area(x, y, w, PILL_H);
    let mid = y + PILL_H / 2.0;
    ui.tile(a, PILL_H / 2.0);
    ui.hit(a, PILL_H / 2.0, more);
    ui.circle(x + ICON_X, mid, 42.0, if on { WHITE } else { [255, 255, 255, 46] });
    ui.hit(area(x + ICON_X - 21.0, mid - 21.0, 42.0, 42.0), 21.0, switch);
    let left = x + 64.0;
    let room = w - 64.0 - 14.0;
    if ui.width(title, 13.0, true) <= room {
        ui.text(left, mid - 3.5, 13.0, true, WHITE, title, room);
        ui.text(left, mid + 14.0, 11.5, false, SOFT, below, room);
    } else {
        let lines = wrap(title, room, 2, |t| ui.width(t, 12.5, true));
        for (i, l) in lines.iter().enumerate() {
            ui.text(left, mid - 10.5 + i as f32 * 14.5, 12.5, true, WHITE, l, room);
        }
        ui.text(left, mid + 19.0, 11.0, false, SOFT, below, room);
    }
}

/// The cover of what is played.
pub const ART: f32 = 48.0;
pub const ART_RADIUS: f32 = 10.0;
/// An app's icon next to its notification.
pub const NOTICE_ICON: f32 = 38.0;

fn now_playing(ui: &mut Ui, m: &Model, a: Area) {
    ui.tile(a, ROUND);
    let (x, right) = (a.x + 16.0, a.x + a.w - 14.0);
    let art = area(x, a.y + 16.0, ART, ART);
    let playing = m.state.media.as_ref();
    match (&m.art, playing) {
        (Some(p), Some(_)) => ui.picture(p, art),
        _ => {
            ui.fill(art, ART_RADIUS, [255, 255, 255, 40]);
            ui.glyph(art.mid().0, art.mid().1, 19.0, '\u{EC4F}', SOFT);
        }
    }
    let (title, artist) = playing.map_or((tr("Không phát gì"), ""), |p| (&p.title, &p.artist));
    let left = art.x + art.w + 11.0;
    let lines = wrap(title, right - left, 2, |t| ui.width(t, 13.0, true));
    // next to the middle of the cover
    let rows = lines.len() + usize::from(!artist.is_empty());
    let mut base = art.mid().1 + 4.8 - (rows as f32 - 1.0) * 7.75;
    for l in &lines {
        ui.text(left, base, 13.0, true, if playing.is_some() { WHITE } else { SOFT }, l, right - left);
        base += 15.5;
    }
    ui.text(left, base, 11.5, false, SOFT, artist, right - left);
    let (cx, cy) = (a.x + a.w / 2.0, a.y + a.h - 37.0);
    let is_playing = playing.is_some_and(|p| p.playing);
    let buttons = [
        (cx - 48.0, 16.0, '\u{F8AC}', Act::Previous, playing.is_some_and(|p| p.can_prev)),
        (cx, 24.0, if is_playing { '\u{F8AE}' } else { '\u{F5B0}' }, Act::PlayPause, playing.is_some()),
        (cx + 48.0, 16.0, '\u{F8AD}', Act::Next, playing.is_some_and(|p| p.can_next)),
    ];
    for (bx, size, ch, act, usable) in buttons {
        if usable {
            ui.hit(area(bx - 17.0, cy - 17.0, 34.0, 34.0), 17.0, act);
        }
        ui.glyph(bx, cy, size, ch, if usable { WHITE } else { [255, 255, 255, 90] });
    }
}

fn button(ui: &mut Ui, m: &Model, &(id, glyph, _): &(&'static str, char, &str), x: f32, y: f32) {
    let a = area(x, y, COL, BUTTON_H);
    let st = &m.state;
    let lit = match id {
        "dark" => st.dark,
        "night" => st.night == Some(true),
        "airplane" => st.airplane == Some(true),
        _ => false,
    };
    ui.tile(a, BUTTON_H / 2.0);
    if lit {
        ui.fill(a, BUTTON_H / 2.0, [255, 255, 255, 245]);
    }
    let kept = m.tiles.iter().any(|t| t == id);
    ui.hit(a, BUTTON_H / 2.0, if m.editing { Act::Keep(id) } else { Act::Tile(id) });
    let c = if lit { INK } else { WHITE };
    let (cx, mid) = a.mid();
    if id == "dark" {
        half_circle(ui, cx, mid, c);
    } else {
        ui.glyph(cx, mid, 22.0, glyph, c);
    }
    ui.text_mid(cx, y + BUTTON_H + 16.5, 10.5, false, SOFT, caption(id), COL + COL_GAP - 3.0);
    if m.editing {
        let (bx, by) = (a.x + a.w - 9.0, y + 9.0);
        ui.circle(bx, by, 20.0, if kept { RED } else { [48, 209, 88, 255] });
        ui.glyph(bx, by, 10.0, if kept { '\u{E738}' } else { '\u{E710}' }, WHITE);
    }
}

/// A circle whose right half is full, as light and dark are drawn on macOS.
fn half_circle(ui: &mut Ui, cx: f32, cy: f32, c: Rgba) {
    let ((x, y), s) = (ui.at(cx, cy), ui.s);
    let Some(pm) = ui.pm.as_deref_mut() else { return };
    let mut ring = PathBuilder::new();
    ring.push_circle(x, y, 9.4 * s);
    if let Some(p) = ring.finish() {
        gfx::stroke_path(pm, &p, c, 1.6 * s);
    }
    // (up to the ring, without a gap)
    let (r, k) = (9.4 * s, 9.4 * s * 0.5523);
    let mut half = PathBuilder::new();
    half.move_to(x, y - r);
    half.cubic_to(x + k, y - r, x + r, y - k, x + r, y);
    half.cubic_to(x + r, y + k, x + k, y + r, x, y + r);
    half.close();
    if let Some(p) = half.finish() {
        gfx::fill_path(pm, &p, c);
    }
}

fn footer(ui: &mut Ui, m: &Model, y: f32) {
    let battery = m.sys.battery.map(|(pct, ac)| if ac { trf("{}% · đang sạc", &[&pct]) } else { format!("{pct}%") });
    let edit = if m.editing { tr("Xong") } else { tr("Sửa điều khiển") };
    let battery_w = battery.as_ref().map_or(0.0, |t| ui.width(t, 12.0, false) + 58.0 + 8.0);
    let edit_w = ui.width(edit, 12.0, false) + 26.0;
    let mut x = (CONTROLS_W - battery_w - edit_w - 8.0 - 42.0) / 2.0;
    if let (Some(t), Some((pct, ac))) = (battery, m.sys.battery) {
        let a = area(x, y, battery_w - 8.0, FOOTER_H);
        ui.tile(a, FOOTER_H / 2.0);
        ui.hit(a, FOOTER_H / 2.0, Act::Show(Page::Battery));
        let ((bx, by), s) = (ui.at(x + 25.0, y + FOOTER_H / 2.0), ui.s);
        if let Some(pm) = ui.pm.as_deref_mut() {
            status_icons::draw_battery(pm, bx, by, s, pct, ac);
        }
        ui.text(x + 45.0, y + FOOTER_H / 2.0 + 4.3, 12.0, false, WHITE, &t, 200.0);
        x += battery_w;
    }
    x = ui.chip(x, y, FOOTER_H, FOOTER_H / 2.0, edit, Act::Edit) + 8.0;
    let a = area(x, y, 42.0, FOOTER_H);
    ui.tile(a, FOOTER_H / 2.0);
    ui.hit(a, FOOTER_H / 2.0, Act::Open("ms-settings:"));
    ui.glyph(x + 21.0, y + FOOTER_H / 2.0, 15.0, '\u{E713}', WHITE);
}

// ---------------------------------------------------------------- small pages, like menus

/// The title of a menu, with the way back; returns where the rows start.
fn menu_title(ui: &mut Ui, m: &Model, title: &str) -> f32 {
    let mut x = 16.0;
    if m.back {
        ui.hit(area(8.0, 15.0, 28.0, 28.0), 14.0, Act::Show(Page::Controls));
        ui.glyph(21.5, 29.0, 11.0, '\u{E76B}', WHITE);
        x = 40.0;
    }
    ui.text(x, 34.0, 14.0, true, WHITE, title, 170.0);
    ui.line(16.0, 56.0, MENU_W - 32.0);
    62.0
}

fn menu_label(ui: &mut Ui, y: f32, text: &str) -> f32 {
    ui.text(16.0, y + 19.0, 11.5, true, FAINT, text, MENU_W - 32.0);
    y + 27.0
}

fn menu_row(ui: &mut Ui, y: f32, text: &str, act: Act) -> f32 {
    ui.hit(area(7.0, y, MENU_W - 14.0, ROW - 4.0), 9.0, act);
    ui.text(16.0, y + 22.8, 13.0, false, WHITE, text, MENU_W - 32.0);
    y + ROW - 4.0
}

fn menu_line(ui: &mut Ui, y: f32) -> f32 {
    ui.line(16.0, y + 7.0, MENU_W - 32.0);
    y + 14.0
}

fn menu_end(ui: &mut Ui, y: f32) -> (f32, f32) {
    let a = area(0.0, 0.0, MENU_W, y + 8.0);
    ui.tile(a, SHEET_RADIUS);
    (a.w, a.h)
}

/// A row with a round picture on its left, blue when it is the one in use.
fn menu_choice(ui: &mut Ui, y: f32, text: &str, on: bool, end: f32, act: Act) -> f32 {
    ui.hit(area(7.0, y, MENU_W - 14.0, ROW), 11.0, act);
    ui.circle(29.0, y + ROW / 2.0, 29.0, if on { BLUE } else { [255, 255, 255, 46] });
    ui.text(50.0, y + ROW / 2.0 + 4.7, 13.0, false, WHITE, text, MENU_W - 50.0 - end);
    y + ROW
}

/// Leads to the sign-in page of the network in use, wherever that is; Windows opens this one too.
const SIGN_IN: &str = "http://www.msftconnecttest.com/redirect";
const AMBER: Rgba = [255, 196, 92, 255];

/// How the network in use is doing.
fn standing(m: &Model, n: &Network) -> (&'static str, Rgba) {
    match m.state.internet {
        Some(Internet::SignIn) => (tr("Cần đăng nhập. Bấm để mở trang."), AMBER),
        Some(Internet::No) => (tr("Không có Internet"), AMBER),
        _ if n.secured => (tr("Đã kết nối, bảo mật"), FAINT),
        _ => (tr("Đã kết nối, không bảo mật"), FAINT),
    }
}

/// What can be done with the known network above; returns where the next row starts.
fn details(ui: &mut Ui, m: &Model, n: &Network, y: f32) -> f32 {
    const X: f32 = 50.0;
    let mut y = y;
    let link = m.state.link.filter(|_| n.connected);
    let mut facts: Vec<String> = vec![];
    facts.extend(link.and_then(|l| l.band).map(String::from));
    facts.extend(link.filter(|l| l.mbps > 0).map(|l| format!("{} Mbps", l.mbps)));
    facts.extend(n.key.name().map(String::from));
    if !facts.is_empty() {
        ui.text(X, y + 13.0, 11.5, false, FAINT, &facts.join("  ·  "), MENU_W - X - 16.0);
        y += 22.0;
    }
    let Some(on) = n.auto else {
        ui.text(X, y + 13.0, 11.5, false, FAINT, tr("Mạng này do tổ chức của bạn quản lý."), MENU_W - X - 16.0);
        return y + 26.0;
    };
    ui.hit(area(X - 9.0, y, MENU_W - X + 2.0, 34.0), 9.0, Act::Auto(n.ssid.clone(), !on));
    ui.text(X, y + 21.5, 13.0, false, WHITE, tr("Tự động kết nối"), 260.0);
    ui.switch(MENU_W - 16.0, y + 17.0, on);
    y += 34.0;
    let (say, c) = if m.sure { (tr("Bấm lần nữa để quên"), WHITE) } else { (tr("Quên mạng này"), SOFT) };
    let a = area(X, y + 5.0, ui.width(say, 11.5, false) + 24.0, 26.0);
    ui.fill(a, 13.0, if m.sure { RED } else { [255, 255, 255, 40] });
    ui.hit(a, 13.0, Act::Forget(n.ssid.clone()));
    ui.text(a.x + 12.0, a.mid().1 + 4.1, 11.5, false, c, say, a.w);
    y + 40.0
}

fn wifi(ui: &mut Ui, m: &Model) -> (f32, f32) {
    let mut y = menu_title(ui, m, "Wi-Fi");
    let st = &m.state;
    if let Some(on) = st.wifi {
        ui.switch(MENU_W - 16.0, 29.0, on);
        ui.hits.push((area(MENU_W - 62.0, 12.0, 56.0, 34.0), Act::Wifi));
        if on {
            let a = area(MENU_W - 96.0, 14.0, 30.0, 30.0);
            ui.hit(a, 15.0, Act::Scan);
            ui.glyph(a.mid().0, 29.0, 14.0, '\u{E72C}', if st.scanning { [255, 255, 255, 70] } else { WHITE });
        }
    } else {
        let say = if st.known { tr("Máy này không có Wi-Fi") } else { "…" };
        ui.text(16.0, y + 22.0, 13.0, false, SOFT, say, MENU_W - 32.0);
        y += 36.0;
    }
    let row = |ui: &mut Ui, y: f32, n: &crate::controls::Network| {
        let entry = m.entry.as_ref().filter(|e| !e.hidden && e.ssid == n.ssid);
        let act = match n.key {
            _ if n.connected && st.internet == Some(Internet::SignIn) => Act::Open(SIGN_IN),
            _ if n.connected => Act::Details(n.ssid.clone()),
            Key::Password(..) if entry.is_some() || !n.known => Act::Password(n.ssid.clone()),
            Key::Other if !n.known => Act::Open("ms-availablenetworks:"),
            _ => Act::Join(n.ssid.clone()),
        };
        let leave = n.connected.then(|| ui.width(tr("Ngắt kết nối"), 11.5, false) + 24.0);
        let joining = m.joining.as_ref() == Some(&n.ssid);
        let (mid, end);
        if let Some(w) = leave {
            const H: f32 = 48.0;
            (mid, end) = (y + H / 2.0, y + H);
            ui.hit(area(7.0, y, MENU_W - 14.0, H), 11.0, act);
            ui.circle(29.0, mid, 29.0, BLUE);
            let room = MENU_W - 50.0 - w - 54.0;
            ui.text(50.0, mid - 2.5, 13.0, false, WHITE, &n.ssid, room);
            let (say, c) = standing(m, n);
            ui.text(50.0, mid + 13.0, 11.0, false, c, say, room);
        } else {
            end = menu_choice(ui, y, &n.ssid, false, if n.known { 74.0 } else { 44.0 }, act);
            mid = y + ROW / 2.0;
        }
        if n.known && !joining {
            let x = leave.map_or(MENU_W - 52.0, |w| MENU_W - 14.0 - w - 18.0);
            let a = area(x - 14.0, mid - 14.0, 28.0, 28.0);
            ui.hit(a, 14.0, Act::Details(n.ssid.clone()));
            ui.glyph(x, mid, 13.0, '\u{E712}', SOFT);
        }
        ui.wifi(29.0, mid, 15.0, WHITE, n.bars());
        if let Some(w) = leave {
            let a = area(MENU_W - 14.0 - w, mid - 13.0, w, 26.0);
            ui.fill(a, 13.0, [255, 255, 255, 40]);
            ui.hit(a, 13.0, Act::Disconnect);
            ui.text(a.x + 12.0, mid + 4.1, 11.5, false, WHITE, tr("Ngắt kết nối"), w);
        } else if joining {
            ui.text_end(MENU_W - 17.0, mid + 4.2, 11.5, FAINT, "…");
        } else if n.secured {
            ui.glyph(MENU_W - 24.0, mid, 12.0, '\u{E72E}', FAINT);
        }
        match entry {
            Some(e) => password(ui, m, e, end),
            None if n.known && m.details.as_ref() == Some(&n.ssid) => details(ui, m, n, end),
            None => end,
        }
    };
    let (now, others): (Vec<_>, Vec<_>) = st.networks.iter().partition(|n| n.connected);
    if !now.is_empty() {
        y = menu_label(ui, y, tr("Mạng đang dùng"));
        for n in now {
            y = row(ui, y, n);
        }
    }
    if !others.is_empty() {
        y = menu_label(ui, y, if st.scanning { tr("Đang tìm mạng…") } else { tr("Mạng khác") });
        // (one that is being typed for stays, however weak it gets)
        let asked = |n: &&Network| m.entry.as_ref().is_some_and(|e| e.ssid == n.ssid) || m.details.as_ref() == Some(&n.ssid);
        let more = others.len() > OTHER_NETWORKS && !m.all_nets;
        let count = others.len();
        for (_, n) in others.into_iter().enumerate().filter(|(i, n)| m.all_nets || *i < OTHER_NETWORKS || asked(n)) {
            y = row(ui, y, n);
        }
        if more {
            y = menu_row(ui, y, &tr("Xem tất cả ({})").replace("{}", &count.to_string()), Act::AllNets);
        }
    }
    if st.wifi == Some(true) {
        let entry = m.entry.as_ref().filter(|e| e.hidden);
        let mid = y + ROW / 2.0;
        y = menu_choice(ui, y, tr("Mạng ẩn…"), false, 44.0, Act::Hidden);
        ui.glyph(29.0, mid, 13.0, '\u{E710}', WHITE);
        if let Some(e) = entry {
            y = network_name(ui, m, e, y);
            y = password(ui, m, e, y);
        }
        y = menu_line(ui, y);
    }
    y = menu_row(ui, y, tr("Cài đặt Wi-Fi…"), Act::Open("ms-settings:network-wifi"));
    menu_end(ui, y)
}

/// Where something is typed.
fn field(ui: &mut Ui, a: Area, typing: bool, text: &str, hint: &str, room: f32, caret: bool) {
    let mid = a.mid().1;
    if typing {
        ui.fill(area(a.x - 1.5, a.y - 1.5, a.w + 3.0, a.h + 3.0), 11.5, BLUE);
        ui.fill(a, 10.0, [44, 44, 50, 255]);
    } else {
        ui.fill(a, 10.0, [0, 0, 0, 70]);
    }
    // the end of a long one stays in view
    let mut tail = text;
    while ui.width(tail, 13.0, false) > room {
        tail = &tail[tail.chars().next().map_or(0, char::len_utf8)..];
    }
    let x = a.x + 12.0;
    let w = ui.width(tail, 13.0, false);
    if text.is_empty() {
        ui.text(x, mid + 4.7, 13.0, false, FAINT, hint, room);
    } else {
        ui.text(x, mid + 4.7, 13.0, false, WHITE, tail, room + 1.0);
    }
    if caret {
        ui.fill(area(x + w + 1.0, mid - 8.5, 1.4, 17.0), 0.7, WHITE);
    }
}

/// Where the name of a hidden network is typed.
fn network_name(ui: &mut Ui, m: &Model, e: &Entry, y: f32) -> f32 {
    let a = area(50.0, y + 3.0, MENU_W - 50.0 - 16.0, 34.0);
    let on = m.typing && e.on_name;
    field(ui, a, on, &e.name, tr("Tên mạng"), a.w - 24.0, on && m.joining.is_none());
    ui.hits.push((a, Act::TypeName));
    y + 42.0
}

/// Where the password for the network above is typed; returns where the next row starts.
fn password(ui: &mut Ui, m: &Model, e: &Entry, y: f32) -> f32 {
    const X: f32 = 50.0;
    const H: f32 = 34.0;
    let busy = m.joining.as_deref() == Some(e.network());
    let label = tr("Kết nối");
    let bw = ui.width(label, 12.5, true) + 28.0;
    let field = area(X, y + 3.0, MENU_W - X - 16.0 - bw - 8.0, H);
    let mid = field.mid().1;
    let on = m.typing && !e.on_name;
    let shown: String = if e.shown { e.password.text().into() } else { "•".repeat(e.password.text().len()) };
    self::field(ui, field, on, &shown, tr("Mật khẩu"), field.w - 12.0 - 34.0, on && !busy);
    ui.hits.push((field, Act::Type));
    let eye = area(field.x + field.w - 31.0, mid - 14.0, 28.0, 28.0);
    ui.hit(eye, 8.0, Act::Reveal);
    ui.glyph(eye.mid().0, mid, 14.0, if e.shown { '\u{ED1A}' } else { '\u{E7B3}' }, SOFT);

    let ready = e.ready() && !busy;
    let b = area(field.x + field.w + 8.0, field.y, bw, H);
    ui.fill(b, 10.0, if ready { BLUE } else { [255, 255, 255, 36] });
    if ready {
        ui.hit(b, 10.0, Act::Connect);
    }
    ui.text(b.x + 14.0, mid + 4.5, 12.5, true, if ready { WHITE } else { FAINT }, label, bw);

    let (say, c) = match () {
        _ if busy => (tr("Đang kết nối…"), SOFT),
        _ if e.failed && e.hidden => (tr("Không kết nối được. Bạn kiểm tra lại tên và mật khẩu nhé."), FAILED),
        _ if e.failed => (tr("Không kết nối được. Bạn kiểm tra lại mật khẩu nhé."), FAILED),
        _ if e.odd => (tr("Mật khẩu Wi-Fi không có dấu: hãy tắt bộ gõ tiếng Việt."), AMBER),
        _ if e.hidden => (tr("Để trống mật khẩu nếu mạng không có."), FAINT),
        _ => (tr("Ít nhất 8 ký tự. Enter để kết nối."), FAINT),
    };
    ui.text(X, y + H + 20.0, 11.0, false, c, say, MENU_W - X - 16.0);
    y + H + 30.0
}

const FAILED: Rgba = [255, 146, 138, 255];

fn bluetooth(ui: &mut Ui, m: &Model) -> (f32, f32) {
    let mut y = menu_title(ui, m, "Bluetooth");
    let st = &m.state;
    if let Some(on) = st.bluetooth {
        ui.switch(MENU_W - 16.0, 29.0, on);
        ui.hits.push((area(MENU_W - 62.0, 12.0, 56.0, 34.0), Act::Bluetooth));
    } else {
        let say = if st.known { tr("Máy này không có Bluetooth") } else { "…" };
        ui.text(16.0, y + 22.0, 13.0, false, SOFT, say, MENU_W - 32.0);
        y += 36.0;
    }
    let (now, others): (Vec<_>, Vec<_>) = st.devices.iter().filter(|_| st.bluetooth == Some(true)).partition(|d| d.connected);
    if !now.is_empty() {
        y = menu_label(ui, y, tr("Đang dùng"));
        for d in now {
            const H: f32 = 48.0;
            let mid = y + H / 2.0;
            let mut end = 16.0;
            if d.kind == Kind::Audio {
                let w = ui.width(tr("Ngắt kết nối"), 11.5, false) + 24.0;
                let a = area(MENU_W - 14.0 - w, mid - 13.0, w, 26.0);
                ui.fill(a, 13.0, [255, 255, 255, 40]);
                ui.hit(a, 13.0, Act::Link(d.id.clone(), false));
                ui.text(a.x + 12.0, mid + 4.1, 11.5, false, WHITE, tr("Ngắt kết nối"), w);
                end = w + 24.0;
            }
            ui.circle(29.0, mid, 29.0, BLUE);
            ui.glyph(29.0, mid, 14.0, picture(d.kind), WHITE);
            let below = match d.battery {
                Some(b) => format!("{} {b}%", tr("Pin")),
                None => tr("Đã kết nối").into(),
            };
            ui.text(50.0, mid - 2.5, 13.0, false, WHITE, &d.name, MENU_W - 50.0 - end);
            ui.text(50.0, mid + 13.0, 11.0, false, FAINT, &below, MENU_W - 50.0 - end);
            y += H;
        }
    }
    if !others.is_empty() {
        y = menu_label(ui, y, tr("Đã ghép nối"));
        for d in others {
            let mid = y + ROW / 2.0;
            let (say, c) = match () {
                _ if m.linking.as_ref() == Some(&d.id) => (tr("Đang kết nối…"), SOFT),
                _ if m.unlinked.as_ref() == Some(&d.id) => (tr("Không thấy thiết bị"), FAILED),
                _ => ("", FAINT),
            };
            let w = if say.is_empty() { 0.0 } else { ui.text_end(MENU_W - 17.0, mid + 4.2, 11.5, c, say) + 12.0 };
            if d.kind == Kind::Audio && m.linking.is_none() {
                ui.hit(area(7.0, y, MENU_W - 14.0, ROW), 11.0, Act::Link(d.id.clone(), true));
            }
            ui.circle(29.0, mid, 29.0, [255, 255, 255, 46]);
            ui.glyph(29.0, mid, 14.0, picture(d.kind), WHITE);
            ui.text(50.0, mid + 4.7, 13.0, false, WHITE, &d.name, MENU_W - 50.0 - 17.0 - w);
            y += ROW;
        }
    }
    if st.bluetooth == Some(true) {
        y = if st.devices.is_empty() { y } else { menu_line(ui, y) };
        y = menu_row(ui, y, tr("Thêm thiết bị…"), Act::Open("DevicePairingWizard.exe"));
    }
    y = menu_row(ui, y, tr("Cài đặt Bluetooth…"), Act::Open("ms-settings:bluetooth"));
    menu_end(ui, y)
}

fn picture(k: Kind) -> char {
    match k {
        Kind::Audio => '\u{E7F6}',
        Kind::Phone => '\u{E8EA}',
        Kind::Computer => '\u{E7F8}',
        Kind::Keyboard => '\u{E92E}',
        Kind::Mouse => '\u{E962}',
        Kind::Other => '\u{E702}',
    }
}

fn sound(ui: &mut Ui, m: &Model) -> (f32, f32) {
    let mut y = menu_title(ui, m, tr("Âm thanh"));
    if let Some((level, muted)) = m.sys.volume {
        ui.number(MENU_W - 16.0, 34.0, 14.0, SOFT, &percent(level, muted));
        volume_row(ui, 16.0, y + 20.0, MENU_W - 12.0, level, muted);
        y += ROW + 2.0;
    }
    if !m.state.outputs.is_empty() {
        y = menu_line(ui, y - 2.0);
        y = menu_label(ui, y - 4.0, tr("Đầu ra"));
        for o in &m.state.outputs {
            let mid = y + ROW / 2.0;
            y = menu_choice(ui, y, &o.name, o.current, 16.0, Act::Output(o.id.clone()));
            ui.glyph(29.0, mid, 14.0, '\u{E7F5}', WHITE);
        }
    }
    if !m.state.sounds.is_empty() {
        y = menu_label(ui, y, tr("Ứng dụng"));
        for a in m.state.sounds.iter().take(6) {
            ui.text(16.0, y + 17.0, 12.5, false, WHITE, &a.name, MENU_W - 80.0);
            ui.number(MENU_W - 16.0, y + 17.0, 11.5, FAINT, &format!("{:.0}%", a.level * 100.0));
            ui.slider(16.0, y + 33.0, MENU_W - 32.0, a.level, Slider::App(a.exe.clone()));
            y += 50.0;
        }
    }
    y = menu_line(ui, y);
    y = menu_row(ui, y, tr("Cài đặt âm thanh…"), Act::Open("ms-settings:sound"));
    menu_end(ui, y)
}

fn battery(ui: &mut Ui, m: &Model) -> (f32, f32) {
    let mut y = menu_title(ui, m, tr("Pin"));
    if let Some((pct, ac)) = m.sys.battery {
        ui.text_end(MENU_W - 16.0, 34.0, 14.0, SOFT, &format!("{pct}%"));
        ui.text(16.0, y + 19.0, 13.0, false, SOFT, if ac { tr("Nguồn điện: Bộ sạc") } else { tr("Nguồn điện: Pin") }, MENU_W - 32.0);
        y += 29.0;
        if !ac {
            let left = match m.sys.battery_secs {
                Some(secs) => trf("Còn khoảng {}", &[&sysinfo::format_duration(secs)]),
                None => tr("Đang tính thời gian còn lại").into(),
            };
            ui.text(16.0, y + 15.0, 13.0, false, SOFT, &left, MENU_W - 32.0);
            y += 24.0;
        }
        y = menu_line(ui, y);
    }
    y = menu_row(ui, y, tr("Tiết kiệm pin…"), Act::Open("ms-settings:batterysaver"));
    y = menu_row(ui, y, tr("Cài đặt pin…"), Act::Open("ms-settings:powersleep"));
    menu_end(ui, y)
}

// ---------------------------------------------------------------- notifications and calendar

fn notification_center(ui: &mut Ui, m: &Model) -> (f32, f32) {
    let mut y = 0.0;
    let list = m.notices.as_ref().and_then(|l| l.as_ref());
    ui.text(6.0, 20.0, 15.0, true, WHITE, tr("Thông báo"), 200.0);
    if list.is_some_and(|l| !l.is_empty()) {
        let w = ui.width(tr("Xoá tất cả"), 12.0, false) + 26.0;
        ui.chip(NOTICES_W - w, 0.0, 29.0, CHIP_RADIUS, tr("Xoá tất cả"), Act::Dismiss(list.into_iter().flatten().map(|n| n.id).collect()));
    }
    y += 42.0;
    match (&m.notices, list) {
        (None, _) => y = note(ui, y, tr("Đang đọc thông báo…"), None),
        (_, None) => y = note(ui, y, tr("Windows chưa cho Glasspier đọc thông báo"), Some((tr("Cho phép…"), Act::AskNotices))),
        (_, Some(l)) if l.is_empty() => y = note(ui, y, tr("Không có thông báo mới"), None),
        (_, Some(l)) => {
            let groups = notices::by_app(l);
            // as many apps as leave the calendar in view
            let fit = (((m.room - y - CALENDAR_H - 30.0) / 98.0) as usize).max(2);
            let n = if m.all_apps || groups.len() <= fit + 1 { groups.len() } else { fit };
            for g in &groups[..n] {
                y = group(ui, m, g, y);
            }
            if n < groups.len() {
                let text = trf("Xem thêm {} ứng dụng", &[&(groups.len() - n)]);
                let w = ui.width(&text, 12.0, false) + 26.0;
                ui.chip((NOTICES_W - w) / 2.0, y, 26.0, CHIP_RADIUS, &text, Act::AllApps);
                y += 26.0 + GAP;
            }
        }
    }
    calendar(ui, m, y);
    (NOTICES_W, y + CALENDAR_H)
}

fn note(ui: &mut Ui, y: f32, text: &str, button: Option<(&str, Act)>) -> f32 {
    let h = if button.is_some() { 92.0 } else { 58.0 };
    ui.tile(area(0.0, y, NOTICES_W, h), TILE_RADIUS);
    ui.text_mid(NOTICES_W / 2.0, y + 34.0, 13.0, false, SOFT, text, NOTICES_W - 28.0);
    if let Some((label, act)) = button {
        let w = ui.width(label, 12.0, false) + 26.0;
        let a = area((NOTICES_W - w) / 2.0, y + 51.0, w, 26.0);
        ui.fill(a, 13.0, [255, 255, 255, 48]);
        ui.hit(a, 13.0, act);
        ui.text(a.x + 13.0, a.y + 17.3, 12.0, false, WHITE, label, w);
    }
    y + h + GAP
}

/// The notifications of one app: a stack, or all of them when it was opened.
fn group(ui: &mut Ui, m: &Model, g: &[&Notice], mut y: f32) -> f32 {
    let key = format!("{}|{}", g[0].app_id, g[0].app);
    if g.len() > 1 && !m.open_groups.contains(&key) {
        y = card(ui, m, g[0], Act::Expand(key), g.iter().map(|n| n.id).collect(), y);
        // the ones below it look out
        for (i, inset) in (1..g.len().min(3)).zip([14.0, 28.0]) {
            let (x, top, w, h) = ui.px(area(inset, y, NOTICES_W - inset * 2.0, 6.0));
            let r = 6.0 * ui.s;
            if let (Some(pm), Some(p)) = (ui.pm.as_deref_mut(), gfx::rounded_rect_corners(x, top, w, h, 0.0, 0.0, r, r)) {
                gfx::fill_path(pm, &p, [255, 255, 255, if i == 1 { 52 } else { 30 }]);
            }
            y += 6.0;
        }
        return y + GAP - 1.0;
    }
    if g.len() > 1 {
        ui.text(6.0, y + 17.0, 13.0, true, WHITE, &g[0].app, 200.0);
        let w = ui.width(tr("Thu lại"), 12.0, false) + 26.0;
        ui.chip(NOTICES_W - w, y, 24.0, CHIP_RADIUS, tr("Thu lại"), Act::Expand(key));
        y += 32.0;
    }
    for n in g {
        y = card(ui, m, n, Act::Notice(n.id), vec![n.id], y) + 8.0;
    }
    y + GAP - 9.0
}

fn card(ui: &mut Ui, m: &Model, n: &Notice, act: Act, ids: Vec<u32>, y: f32) -> f32 {
    let (x, right) = (66.0, NOTICES_W - 16.0);
    let lines = |ui: &Ui| wrap(&n.body, right - x, 2, |t| ui.width(t, 13.0, false));
    let count = line_count(&n.body, ui.s, || lines(ui).len());
    let h = 58.0 + count as f32 * 17.0 + if count == 0 { 6.0 } else { 4.0 };
    let a = area(0.0, y, NOTICES_W, h);
    ui.tile(a, TILE_RADIUS);
    let dismiss = Act::Dismiss(ids);
    if ui.pm.is_none() || ui.unseen(y - 8.0, h + 16.0) {
        ui.hits.push((a, act));
        ui.hits.push((area(-6.0, y - 6.0, 24.0, 24.0), dismiss));
        return y + h;
    }
    let body = lines(ui);
    let hovered = ui.hover.as_ref().is_some_and(|o| *o == act || *o == dismiss);
    ui.hit(a, TILE_RADIUS, act);
    let icon = area(16.0, y + (h - NOTICE_ICON) / 2.0, NOTICE_ICON, NOTICE_ICON);
    match m.icons.get(&n.app_id) {
        Some(set) => ui.picture(set.best_for(NOTICE_ICON * ui.s), icon),
        None => {
            ui.fill(icon, 9.0, BLUE);
            let first = n.app.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            ui.text_mid(icon.mid().0, icon.mid().1 + 6.0, 17.0, true, WHITE, &first, 30.0);
        }
    }
    let w = ui.text_end(right, y + 27.0, 11.5, FAINT, &ago(m.now - n.when));
    ui.text(x, y + 27.0, 12.0, true, SOFT, &n.app, right - x - w - 8.0);
    ui.text(x, y + 44.5, 13.0, true, WHITE, &n.title, right - x);
    for (i, l) in body.iter().enumerate() {
        ui.text(x, y + 61.5 + i as f32 * 17.0, 13.0, false, SOFT, l, right - x);
    }
    ui.hits.push((area(-6.0, y - 6.0, 24.0, 24.0), dismiss));
    if hovered {
        ui.circle(7.0, y + 7.0, 20.0, [92, 92, 98, 255]);
        ui.glyph(7.0, y + 7.0, 9.0, '\u{E711}', WHITE);
    }
    y + h
}

fn ago(secs: i64) -> String {
    match secs {
        ..=59 => tr("bây giờ").into(),
        60..=3599 => trf("{} phút", &[&(secs / 60)]),
        3600..=86399 => trf("{} giờ", &[&(secs / 3600)]),
        _ => trf("{} ngày", &[&(secs / 86400)]),
    }
}

/// How many lines the text of a notification takes, remembered: all of them are asked for each time
/// the page is drawn, seen or not. (Of the text itself only a hash is kept.)
fn line_count(text: &str, s: f32, count: impl FnOnce() -> usize) -> usize {
    thread_local!(static KNOWN: RefCell<HashMap<u64, usize>> = RefCell::default());
    let mut h = DefaultHasher::new();
    (text, s.to_bits()).hash(&mut h);
    let key = h.finish();
    if let Some(n) = KNOWN.with_borrow(|k| k.get(&key).copied()) {
        return n;
    }
    let n = count();
    KNOWN.with_borrow_mut(|k| {
        if k.len() > 500 {
            k.clear();
        }
        k.insert(key, n);
    });
    n
}

/// `text` in at most `max` lines of `room`; the last one takes the rest (and is cut off when drawn).
fn wrap(text: &str, room: f32, max: usize, width: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines: Vec<String> = vec![];
    for word in text.split_whitespace() {
        let last = lines.len() == max;
        match lines.last_mut() {
            Some(l) if last || width(&format!("{l} {word}")) <= room => {
                l.push(' ');
                l.push_str(word);
                // (more than a line can show anyway)
                if last && l.chars().count() > 200 {
                    break;
                }
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

/// Days since 1970 of a date of our calendar.
fn day_number(y: i32, m: i32, d: i32) -> i32 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// (year, month), how many days it has, and in which column its first day is.
fn month(today: (i32, i32, i32), further: i32, week_start: i32) -> ((i32, i32), i32, i32) {
    let n = today.0 * 12 + today.1 - 1 + further;
    let (y, m) = (n.div_euclid(12), n.rem_euclid(12) + 1);
    let (first, next) = (day_number(y, m, 1), day_number(y + m / 12, m % 12 + 1, 1));
    // (1970 began on a Thursday; 0: Monday)
    let weekday = (first + 3).rem_euclid(7);
    ((y, m), next - first, (weekday - week_start).rem_euclid(7))
}

/// What the calendar shows; a click on its title goes one step out, a click on a month or a year
/// one step in.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum View {
    #[default]
    Days,
    Months,
    Years,
}

impl View {
    /// How many months the arrows and the wheel go.
    pub fn step(self) -> i32 {
        match self {
            View::Days => 1,
            View::Months => 12,
            View::Years => 144,
        }
    }
    pub fn out(self) -> Self {
        match self {
            View::Days => View::Months,
            View::Months => View::Years,
            View::Years => View::Days,
        }
    }
    pub fn into(self) -> Self {
        match self {
            View::Years => View::Months,
            _ => View::Days,
        }
    }
}

/// `further` months from today, but not out of the years 1900 to 2199.
pub fn within_years(today: (i32, i32, i32), further: i32) -> i32 {
    let now = today.0 * 12 + today.1 - 1;
    (now + further).clamp(1900 * 12, 2199 * 12 + 11) - now
}

/// A week in the calendar.
const DAY_H: f32 = 39.0;
const DAYS_TOP: f32 = 72.0;
/// Always as high as six weeks, whatever it shows: leafing does not move anything.
const CALENDAR_H: f32 = DAYS_TOP + 6.0 * DAY_H + 10.0;

fn calendar(ui: &mut Ui, m: &Model, y: f32) {
    let a = area(0.0, y, NOTICES_W, CALENDAR_H);
    ui.tile(a, TILE_RADIUS);
    ui.hits.push((a, Act::Calendar));
    let ((year, mon), days, first) = month(m.today, m.month, m.week_start);
    let lang = i18n::current();
    const LONG: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let first_year = year - year.rem_euclid(12);
    let title = match (m.view, lang) {
        (View::Days, Lang::Vi) => format!("Tháng {mon}, {year}"),
        (View::Days, Lang::Zh) => format!("{year}年{mon}月"),
        (View::Days, Lang::Ko) => format!("{year}년 {mon}월"),
        (View::Days, Lang::En) => format!("{} {year}", LONG[mon as usize - 1]),
        (View::Months, _) => year.to_string(),
        (View::Years, _) => format!("{first_year} – {}", first_year + 11),
    };
    let w = ui.width(&title, 14.0, true);
    ui.hit(area(10.0, y + 11.0, w + 34.0, 28.0), 9.0, Act::Zoom);
    ui.text(18.0, y + 30.0, 14.0, true, WHITE, &title, 220.0);
    ui.glyph(18.0 + w + 13.0, y + 26.0, 9.0, if m.view == View::Years { '\u{E70E}' } else { '\u{E70D}' }, SOFT);
    for (x, ch, by) in [(NOTICES_W - 56.0, '\u{E76B}', -1), (NOTICES_W - 27.0, '\u{E76C}', 1)] {
        ui.hit(area(x - 13.0, y + 12.0, 26.0, 26.0), 13.0, Act::Month(by * m.view.step()));
        ui.glyph(x, y + 25.0, 11.0, ch, WHITE);
    }
    // back to today; the months are leafed through next to it
    let here = m.month == 0 && m.view == View::Days;
    let label = tr("Hôm nay");
    let w = ui.width(label, 11.5, false) + 22.0;
    let chip = area(NOTICES_W - 56.0 - 13.0 - 8.0 - w, y + 12.0, w, 26.0);
    ui.fill(chip, CHIP_RADIUS, if here { [255, 255, 255, 24] } else { BLUE });
    ui.hit(chip, CHIP_RADIUS, Act::Month(0));
    ui.text(chip.x + 11.0, y + 29.0, 11.5, false, if here { SOFT } else { WHITE }, label, w);

    if m.view != View::Days {
        for i in 0..12 {
            // how many months from today it is, and whether today is in it
            let (text, further, now) = if m.view == View::Months {
                let text = match lang {
                    Lang::Vi => format!("Tháng {}", i + 1),
                    Lang::Zh => format!("{}月", i + 1),
                    Lang::Ko => format!("{}월", i + 1),
                    Lang::En => LONG[i as usize][..3].to_string(),
                };
                let further = m.month + i + 1 - mon;
                (text, further, further == 0)
            } else {
                let to = first_year + i;
                (to.to_string(), m.month + (to - year) * 12, to == m.today.0)
            };
            let (w, h) = ((NOTICES_W - 28.0 - 24.0) / 4.0, (CALENDAR_H - 54.0 - 14.0 - 16.0) / 3.0);
            let cell = area(14.0 + (i % 4) as f32 * (w + 8.0), y + 54.0 + (i / 4) as f32 * (h + 8.0), w, h);
            ui.fill(cell, CHIP_RADIUS, if now { BLUE } else { [255, 255, 255, 16] });
            ui.hit(cell, CHIP_RADIUS, Act::Pick(further));
            ui.text_mid(cell.mid().0, cell.mid().1 + 4.7, 13.0, now, WHITE, &text, w - 6.0);
        }
        return;
    }

    let names = match lang {
        Lang::Vi => ["T2", "T3", "T4", "T5", "T6", "T7", "CN"],
        Lang::Zh => ["一", "二", "三", "四", "五", "六", "日"],
        Lang::Ko => ["월", "화", "수", "목", "금", "토", "일"],
        Lang::En => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
    };
    let step = (NOTICES_W - 28.0) / 7.0;
    let x = |c: i32| 14.0 + step * (c as f32 + 0.5);
    for c in 0..7 {
        ui.text_mid(x(c), y + 61.0, 11.0, false, FAINT, names[((c + m.week_start) % 7) as usize], step);
    }
    let before = month(m.today, m.month - 1, m.week_start).1;
    for cell in 0..42 {
        let d = cell - first + 1;
        let cy = y + DAYS_TOP + (cell / 7) as f32 * DAY_H + DAY_H / 2.0;
        // the ends of the months around it
        let (d, ours) = match d {
            ..=0 => (d + before, false),
            _ if d > days => (d - days, false),
            _ => (d, true),
        };
        let today = ours && (year, mon, d) == m.today;
        if today {
            ui.circle(x(cell % 7), cy, 34.0, BLUE);
        }
        let weekend = (cell % 7 + m.week_start) % 7 >= 5;
        let c = match () {
            _ if !ours => [255, 255, 255, 70],
            _ if weekend && !today => FAINT,
            _ => WHITE,
        };
        ui.text_mid(x(cell % 7), cy + 4.7, 13.0, today, c, &d.to_string(), step);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::bluetooth::Device;
    use crate::controls::{AppSound, Link, Media, Output};

    #[test]
    fn the_controls_are_as_high_for_their_width_as_on_macos() {
        // measured there: 836 by 596, without the edit mode
        let m = model(Page::Controls);
        let (_, _, (w, h)) = measured(&m);
        let pad = m.page.pad() * 2.0;
        let ratio = (h + pad) / (w + pad);
        assert!((1.32..=1.44).contains(&ratio), "{ratio}");
    }

    pub fn model(page: Page) -> Model {
        let net = |ssid: &str, signal, connected: bool| Network { profile: ssid.into(), auto: connected.then_some(true), ssid: ssid.into(), signal, secured: ssid != "Café", known: connected, connected, key: if ssid == "Café" { Key::None("open", "none") } else { Key::Password("WPA2PSK", "AES") } };
        let notice = |id, app: &str, title: &str, body: &str, ago: i64| Notice {
            id,
            app: app.into(),
            app_id: app.into(),
            title: title.into(),
            body: body.into(),
            when: 1_798_000_000 - ago,
        };
        Model {
            page,
            state: State {
                known: true,
                wifi: Some(true),
                networks: vec![net("Home", 90, true), net("Next door", 50, false), net("Café", 20, false)],
                bluetooth: Some(page == Page::Bluetooth),
                devices: vec![device("Buds", true, Kind::Audio), device("Speaker", false, Kind::Audio), device("Mouse", false, Kind::Mouse)],
                airplane: Some(false),
                brightness: Some(79),
                dark: true,
                night: Some(false),
                quiet: Some(false),
                media: Some(Media { title: "A song with a rather long name".into(), artist: "YouTube".into(), playing: true, can_prev: true, can_next: true, art: None }),
                outputs: vec![
                    Output { id: "a".into(), name: "Speakers (Realtek Audio)".into(), current: true },
                    Output { id: "b".into(), name: "Headphones".into(), current: false },
                ],
                sounds: vec![AppSound { exe: "c".into(), name: "Google Chrome".into(), level: 0.7 }],
                link: Some(Link { mbps: 866, band: Some("5 GHz") }),
                internet: Some(Internet::Yes),
                ..Default::default()
            },
            sys: Status { battery: Some((80, true)), battery_secs: None, volume: Some((0.25, false)), net: sysinfo::Net::Wifi },
            tiles: crate::config::Config::default().panel_tiles,
            notices: Some(Some(vec![
                notice(1, "Zalo", "Project group", "I just sent the new file", 120),
                notice(2, "Zalo", "Project group", "Hello", 180),
                notice(3, "Zalo", "Project group", "Hello", 190),
                notice(4, "Calendar", "Weekly meeting", "9:00 – 10:00, room 2. Please bring the numbers of the last month and the plan for the next one, thanks", 3700),
                notice(5, "Outlook", "Quote for January", "", 200_000),
            ])),
            now: 1_798_000_000,
            today: (2026, 12, 31),
            ..Default::default()
        }
    }

    const PAGES: [Page; 6] = [Page::Controls, Page::Wifi, Page::Bluetooth, Page::Sound, Page::Battery, Page::Notices];

    fn measured(m: &Model) -> (Vec<(Area, Act)>, Vec<Tile>, (f32, f32)) {
        let mut ui = Ui::measure(1.0);
        let size = ui.page(m);
        (ui.hits, ui.tiles, size)
    }

    #[test]
    fn everything_is_inside_the_panel() {
        for page in PAGES {
            for editing in [false, true] {
                let m = Model { editing, back: true, more: true, entry: Some(Entry { ssid: "Next door".into(), ..Default::default() }), ..model(page) };
                let (hits, tiles, (w, h)) = measured(&m);
                assert_eq!(w + page.pad() * 2.0, WIDTH, "as wide as Quick Settings");
                assert!(!tiles.is_empty());
                for a in hits.iter().map(|x| x.0).chain(tiles.iter().map(|t| t.at)) {
                    assert!(a.x >= -6.0 && a.y >= -6.0 && a.x + a.w <= w + 0.1 && a.y + a.h <= h + 0.1, "{page:?} {a:?} in {w}x{h}");
                }
            }
        }
    }

    #[test]
    fn measuring_and_drawing_agree() {
        for page in PAGES {
            let m = model(page);
            let (hits, tiles, (w, h)) = measured(&m);
            let mut pm = Pixmap::new(w as u32, h as u32).unwrap();
            let mut pm = pm.as_mut();
            let mut ui = Ui::draw(&mut pm, 1.0, (0.0, 0.0), Some(Act::Wifi), false);
            assert_eq!(ui.page(&m), (w, h));
            assert_eq!((ui.hits, ui.tiles), (hits, tiles));
        }
    }

    #[test]
    fn glass_tiles_do_not_overlap() {
        for page in PAGES {
            for editing in [false, true] {
                let (_, tiles, _) = measured(&Model { editing, ..model(page) });
                for (i, a) in tiles.iter().enumerate() {
                    for b in &tiles[i + 1..] {
                        let (a, b) = (a.at, b.at);
                        let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                        assert!(apart, "{page:?}: {a:?} {b:?}");
                    }
                }
            }
        }
    }

    /// The topmost thing at a place, as the panel looks it up.
    fn at(m: &Model, x: f32, y: f32) -> Option<Act> {
        measured(m).0.into_iter().rev().find(|(a, _)| a.has(x, y)).map(|(_, act)| act)
    }

    #[test]
    fn a_pills_circle_switches_and_the_rest_opens_the_list() {
        let m = model(Page::Controls);
        assert_eq!(at(&m, 34.0, 34.0), Some(Act::Wifi));
        assert_eq!(at(&m, 100.0, 34.0), Some(Act::Show(Page::Wifi)));
        assert_eq!(at(&m, 34.0, 114.0), Some(Act::Bluetooth));
    }

    #[test]
    fn a_slider_is_as_long_as_its_track() {
        let (hits, ..) = measured(&model(Page::Controls));
        let a = hits.iter().find(|h| h.1 == Act::Slide(Slider::Volume)).unwrap().0;
        assert_eq!((a.along(a.x - 5.0), a.along(a.x + a.w / 2.0), a.along(a.x + a.w + 5.0)), (0.0, 0.5, 1.0));
    }

    #[test]
    fn a_slider_has_a_round_knob_that_stays_on_its_track() {
        for level in [0.0, 0.5, 1.0] {
            let mut pm = Pixmap::new(200, 60).unwrap();
            let mut view = pm.as_mut();
            let mut ui = Ui::draw(&mut view, 1.0, (0.0, 0.0), None, false);
            ui.slider(40.0, 30.0, 120.0, level, Slider::Volume);
            let a = ui.hits[0].0;
            // white well above the thin track only where the knob is
            let lit: Vec<u32> = (0..200).filter(|x| pm.pixel(*x, 23).unwrap().red() > 200).collect();
            let (first, last) = (*lit.first().expect("no knob"), *lit.last().unwrap());
            assert!(first >= 40 && last < 160, "{level}: {first}..{last}");
            // the mouse in its middle means this level
            let mid = (first + last + 1) as f32 / 2.0;
            assert!((a.along(mid) - level).abs() < 0.01, "{level}: {}", a.along(mid));
        }
    }

    #[test]
    fn without_a_built_in_screen_battery_or_sound_their_controls_are_left_out() {
        let mut m = model(Page::Controls);
        let full = measured(&m).2 .1;
        m.state.brightness = None;
        m.sys.battery = None;
        m.sys.volume = None;
        let (hits, _, (_, h)) = measured(&m);
        assert_eq!(full - h, 2.0 * (SLIDER_H + GAP));
        assert!(!hits.iter().any(|h| matches!(h.1, Act::Slide(_) | Act::Show(Page::Battery))));
    }

    #[test]
    fn the_buttons_that_were_not_chosen_are_one_click_away() {
        let names = |m: &Model| measured(m).0.into_iter().filter_map(|h| if let Act::Tile(id) = h.1 { Some(id) } else { None }).collect::<Vec<_>>();
        let m = model(Page::Controls);
        let few = names(&m);
        assert_eq!(few.len(), 6);
        let m = Model { more: true, ..m };
        let all = names(&m);
        // the chosen ones stay where they are
        assert_eq!((&all[..6], all.len()), (&few[..], TILES.len()));
        // nothing to show: no button for it
        let m = Model { more: false, tiles: TILES.iter().map(|t| t.0.to_string()).collect(), ..m };
        assert!(!measured(&m).0.iter().any(|h| h.1 == Act::More));
    }

    #[test]
    fn a_click_on_a_network_does_what_it_needs() {
        let mut m = model(Page::Wifi);
        m.state.networks.push(Network { ssid: "Office".into(), secured: true, ..Default::default() });
        let a = acts(&m);
        for want in [Act::Details("Home".into()), Act::Password("Next door".into()), Act::Join("Café".into()), Act::Open("ms-availablenetworks:")] {
            assert!(a.contains(&want), "{want:?} in {a:?}");
        }
        assert!(!a.contains(&Act::Type));
        m.entry = Some(Entry { ssid: "Next door".into(), ..Default::default() });
        let a = acts(&m);
        assert!(a.contains(&Act::Type) && !a.contains(&Act::Connect), "nothing typed yet");
        m.entry.as_mut().unwrap().paste(" 12345678\n");
        assert!(acts(&m).contains(&Act::Connect));
        m.joining = Some("Next door".into());
        assert!(!acts(&m).contains(&Act::Connect), "once is enough");
    }

    fn acts(m: &Model) -> Vec<Act> {
        measured(m).0.into_iter().map(|h| h.1).collect()
    }

    fn device(name: &str, connected: bool, kind: Kind) -> Device {
        Device { id: name.into(), name: name.into(), connected, battery: connected.then_some(80), kind }
    }

    #[test]
    fn headphones_are_connected_and_left_with_one_click() {
        let mut m = model(Page::Bluetooth);
        let a = acts(&m);
        assert!(a.contains(&Act::Link("Buds".into(), false)) && a.contains(&Act::Link("Speaker".into(), true)), "{a:?}");
        // a mouse comes and goes by itself
        assert!(!a.iter().any(|a| matches!(a, Act::Link(d, _) if d == "Mouse")));
        m.linking = Some("Speaker".into());
        assert!(!acts(&m).contains(&Act::Link("Speaker".into(), true)), "once is enough");
        // nothing moves while it connects or when that failed
        let h = measured(&m).2;
        (m.linking, m.unlinked) = (None, Some("Speaker".into()));
        assert_eq!(measured(&m).2, h);
        assert!(acts(&m).contains(&Act::Link("Speaker".into(), true)), "try again");
        m.state.bluetooth = Some(false);
        assert!(!acts(&m).iter().any(|a| matches!(a, Act::Link(..))));
    }

    #[test]
    fn scrolled_out_of_view_everything_keeps_its_place() {
        let mut m = model(Page::Notices);
        m.all_apps = true;
        let mut all = Ui::measure(1.0);
        let size = all.page(&m);
        for up in [0.0, 180.0, 5000.0] {
            let mut pm = Pixmap::new(400, 120).unwrap();
            let mut pm = pm.as_mut();
            let mut ui = Ui::draw(&mut pm, 1.0, (0.0, -up), None, false);
            assert_eq!(ui.page(&m), size);
            assert_eq!((ui.hits, ui.tiles), (all.hits.clone(), all.tiles.clone()));
        }
    }

    #[test]
    fn what_was_not_read_yet_is_not_called_missing() {
        let mut m = model(Page::Controls);
        m.state = State::default();
        assert_eq!((on_off(&m.state, None), devices_in_use(&m.state).as_str()), ("…", "…"));
        m.state.known = true;
        assert_eq!(on_off(&m.state, None), tr("Không có"));
    }

    #[test]
    fn the_controls_name_the_connected_device() {
        let mut m = model(Page::Controls);
        m.state.bluetooth = Some(true);
        assert_eq!(devices_in_use(&m.state), "Buds");
        assert_eq!(at(&m, 100.0, 114.0), Some(Act::Show(Page::Bluetooth)));
        m.state.devices.push(device("Pen", true, Kind::Other));
        assert_eq!(devices_in_use(&m.state), tr("{} thiết bị").replace("{}", "2"));
        m.state.devices.clear();
        assert_eq!(devices_in_use(&m.state), on_off(&m.state, Some(true)));
    }

    #[test]
    fn what_can_be_done_with_a_saved_network_is_one_click_away() {
        let mut m = model(Page::Wifi);
        assert!(acts(&m).contains(&Act::Scan));
        assert!(!acts(&m).iter().any(|a| matches!(a, Act::Auto(..) | Act::Forget(_))));
        m.details = Some("Home".into());
        let a = acts(&m);
        assert!(a.contains(&Act::Auto("Home".into(), false)) && a.contains(&Act::Forget("Home".into())), "{a:?}");
        // one that an organization manages is left alone
        m.state.networks[0].auto = None;
        assert!(!acts(&m).iter().any(|a| matches!(a, Act::Auto(..) | Act::Forget(_))));
        // a stranger has nothing to forget
        assert!(!a.contains(&Act::Details("Next door".into())));
    }

    #[test]
    fn a_network_that_wants_a_sign_in_leads_to_its_page() {
        let mut m = model(Page::Wifi);
        m.state.internet = Some(Internet::SignIn);
        assert!(acts(&m).contains(&Act::Open(SIGN_IN)));
        m.state.internet = Some(Internet::Yes);
        assert!(!acts(&m).contains(&Act::Open(SIGN_IN)));
    }

    #[test]
    fn all_networks_can_be_seen() {
        let mut m = model(Page::Wifi);
        m.state.networks.extend((0..20).map(|i| Network { ssid: format!("n{i}"), key: Key::Password("WPA2PSK", "AES"), ..Default::default() }));
        let rows = |m: &Model| acts(m).iter().filter(|a| matches!(a, Act::Password(_))).count();
        assert!(rows(&m) < 10 && acts(&m).contains(&Act::AllNets));
        m.all_nets = true;
        assert!(rows(&m) == 21 && !acts(&m).contains(&Act::AllNets));
    }

    #[test]
    fn a_hidden_network_is_joined_by_its_name() {
        let mut m = model(Page::Wifi);
        assert!(acts(&m).contains(&Act::Hidden));
        let mut e = Entry { hidden: true, on_name: true, ..Default::default() };
        "Nhà ở".chars().for_each(|c| assert!(!e.typed(c)));
        assert_eq!((e.network(), e.odd), ("Nhà ở", false));
        // Enter: on to the password, which may be empty
        assert!(e.ready() && !e.typed('\r') && !e.on_name);
        e.typed('1');
        assert!(!e.ready(), "too short");
        e.paste("2345678");
        assert!(e.ready());
        // Tab: back to the name, that Windows wants in 32 bytes
        e.typed('\t');
        e.paste(&"ở".repeat(30));
        assert!(e.on_name && e.name.len() <= 32);
        m.entry = Some(e);
        let a = acts(&m);
        assert!(a.contains(&Act::TypeName) && a.contains(&Act::Type) && a.contains(&Act::Connect));
        m.joining = Some(m.entry.as_ref().unwrap().name.clone());
        assert!(!acts(&m).contains(&Act::Connect), "once is enough");
    }

    #[test]
    fn only_the_network_in_use_can_be_left() {
        let mut m = model(Page::Wifi);
        let leave = |m: &Model| measured(m).0.into_iter().filter(|h| h.1 == Act::Disconnect).map(|h| h.0).collect::<Vec<_>>();
        let a = leave(&m);
        assert_eq!(a.len(), 1);
        // the button lies on its network's row and is on top of it
        assert_eq!(at(&m, a[0].mid().0, a[0].mid().1), Some(Act::Disconnect));
        assert_eq!(at(&m, 60.0, a[0].mid().1), Some(Act::Details("Home".into())));
        m.state.networks[0].connected = false;
        assert!(leave(&m).is_empty());
    }

    #[test]
    fn typing_a_password() {
        let mut e = Entry { failed: true, ..Default::default() };
        "abc".chars().for_each(|c| assert!(!e.typed(c)));
        assert_eq!((e.password.text(), e.failed), ("abc", false));
        e.typed('\u{8}');
        e.typed('\u{1b}');
        assert_eq!((e.password.text(), e.odd), ("ab", false));
        e.typed('ư');
        assert_eq!((e.password.text(), e.odd), ("ab", true));
        e.typed('\u{7f}');
        assert_eq!(e.password.text(), "");
        assert!(e.typed('\r'));
    }

    #[test]
    fn a_long_password_stays_in_its_field() {
        let mut m = model(Page::Wifi);
        m.typing = true;
        for shown in [false, true] {
            let mut e = Entry { ssid: "Next door".into(), shown, ..Default::default() };
            e.paste(&"W".repeat(64));
            m.entry = Some(e);
            let size = measured(&m).2;
            let mut pm = Pixmap::new(size.0 as u32, size.1 as u32).unwrap();
            Ui::draw(&mut pm.as_mut(), 1.0, (0.0, 0.0), None, false).page(&m);
        }
    }

    #[test]
    fn the_volume_is_told_like_windows_tells_it() {
        assert_eq!((percent(0.256, false).as_str(), percent(0.5, true).as_str(), percent(1.0, false).as_str()), ("26%", "0%", "100%"));
    }

    #[test]
    fn while_editing_every_button_can_be_kept_or_dropped() {
        let m = Model { editing: true, tiles: vec!["night".into()], ..model(Page::Controls) };
        let n = measured(&m).0.iter().filter(|h| matches!(h.1, Act::Keep(_))).count();
        assert_eq!(n, TILES.len());
        let m = Model { editing: false, ..m };
        let tiles: Vec<_> = measured(&m).0.into_iter().filter(|h| matches!(h.1, Act::Tile(_))).map(|h| h.1).collect();
        assert_eq!(tiles, [Act::Tile("night")]);
    }

    #[test]
    fn a_stack_opens_and_a_single_notification_is_activated() {
        let mut m = model(Page::Notices);
        assert_eq!(at(&m, 200.0, 70.0), Some(Act::Expand("Zalo|Zalo".into())));
        assert_eq!(at(&m, 3.0, 39.0), Some(Act::Dismiss(vec![1, 2, 3])));
        m.open_groups.insert("Zalo|Zalo".into());
        assert_eq!(at(&m, 200.0, 100.0), Some(Act::Notice(1)));
    }

    #[test]
    fn many_apps_leave_the_calendar_in_view() {
        let mut m = model(Page::Notices);
        m.notices = Some(Some((0..30).map(|i| Notice { id: i, app: format!("App {i}"), app_id: format!("{i}"), title: "t".into(), body: "b".into(), when: 0 }).collect()));
        let (hits, _, (_, h)) = measured(&m);
        assert!(h <= m.room, "{h}");
        assert!(hits.iter().any(|h| h.1 == Act::AllApps));
        m.all_apps = true;
        assert!(measured(&m).2 .1 > m.room);
    }

    #[test]
    fn a_button_leads_back_to_today() {
        let mut m = model(Page::Notices);
        for month in [0, 5] {
            m.month = month;
            let hits = measured(&m).0;
            let place = |act: Act| hits.iter().rfind(|h| h.1 == act).unwrap().0;
            // next to the arrows, not only the title
            let (today, back) = (place(Act::Month(0)), place(Act::Month(-1)));
            assert!(today.x + today.w <= back.x && back.x - today.x - today.w < 20.0, "{today:?} {back:?}");
        }
    }

    #[test]
    fn the_calendar_is_not_squeezed() {
        // on macOS a day is about three quarters as high as it is wide
        let ratio = DAY_H / ((NOTICES_W - 28.0) / 7.0);
        assert!((0.68..0.8).contains(&ratio), "{ratio}");
    }

    #[test]
    fn leafing_through_the_calendar_moves_nothing() {
        let mut m = model(Page::Notices);
        let size = measured(&m).2;
        for view in [View::Days, View::Months, View::Years] {
            for month in -14..14 {
                (m.view, m.month) = (view, month);
                assert_eq!(measured(&m).2, size);
            }
        }
    }

    #[test]
    fn a_year_and_a_month_are_picked_in_a_few_clicks() {
        // from December 2026 to March 2031
        let mut m = Model { view: View::Years, ..model(Page::Notices) };
        let picks = |m: &Model| measured(m).0.into_iter().filter_map(|h| if let Act::Pick(n) = h.1 { Some(n) } else { None }).collect::<Vec<_>>();
        let to = |n| month((2026, 12, 31), n, 0).0;
        let years = picks(&m);
        assert_eq!(years.iter().map(|n| to(*n).0).collect::<Vec<_>>(), (2016..2028).collect::<Vec<_>>());
        m.month = 144;
        m.month = *picks(&m).iter().find(|n| to(**n).0 == 2031).unwrap();
        m.view = m.view.into();
        let months = picks(&m);
        assert_eq!((months.len(), to(months[2])), (12, (2031, 3)));
        assert_eq!(m.view.into(), View::Days);
    }

    #[test]
    fn the_calendar_ends_somewhere() {
        let today = (2026, 12, 31);
        assert_eq!(within_years(today, 5), 5);
        assert_eq!(month(today, within_years(today, 1_000_000), 0).0, (2199, 12));
        assert_eq!(month(today, within_years(today, -1_000_000), 0).0, (1900, 1));
    }

    #[test]
    fn months_begin_on_the_right_day() {
        // 1 December 2026 is a Tuesday, 1 January 2027 a Friday, 1 February 2028 (leap) a Tuesday
        let today = (2026, 12, 31);
        assert_eq!(month(today, 0, 0), ((2026, 12), 31, 1));
        assert_eq!(month(today, 1, 0), ((2027, 1), 31, 4));
        assert_eq!(month(today, 14, 0), ((2028, 2), 29, 1));
        assert_eq!(month(today, 0, 6), ((2026, 12), 31, 2));
        assert_eq!(month(today, -12, 0).0, (2025, 12));
        assert_eq!(day_number(1970, 1, 1), 0);
    }

    #[test]
    fn text_wraps_between_words_and_the_last_line_takes_the_rest() {
        let w = |t: &str| t.chars().count() as f32;
        assert_eq!(wrap("aa bb cc dd ee", 5.0, 2, w), ["aa bb", "cc dd ee"]);
        assert_eq!(wrap("aa", 5.0, 2, w), ["aa"]);
        assert!(wrap("", 5.0, 2, w).is_empty());
    }

    /// By hand: every page over a colored background, into the file named by GLASSPIER_SHEET.
    #[test]
    #[ignore]
    fn sheet() {
        let Ok(path) = std::env::var("GLASSPIER_SHEET") else { return };
        crate::i18n::init("vi");
        let s = 1.6;
        let mut out = Pixmap::new(3040, 2280).unwrap();
        let mut rgb = vec![];
        for y in 0..570 {
            for x in 0..760 {
                let (u, v) = (x as f32 / 585.0, y as f32 / 570.0);
                let c = [60.0 + 130.0 * (u * 7.0).sin().max(0.0), 60.0 + 60.0 * v, 120.0 + 100.0 * (1.0 - v) * (u * 5.0).cos().abs()];
                rgb.extend([c[0] as u8, c[1] as u8, c[2] as u8, 0]);
                let p = tiny_skia::Rect::from_xywh(x as f32 * 4.0, y as f32 * 4.0, 4.0, 4.0).unwrap();
                let mut paint = tiny_skia::Paint::default();
                paint.set_color_rgba8(c[0] as u8, c[1] as u8, c[2] as u8, 255);
                out.fill_rect(p, &paint, Default::default(), None);
            }
        }
        let glass = crate::glass::Backdrop::for_test(rgb, 760, 570, 4.0);
        let editing = Model { more: true, ..model(Page::Controls) };
        let mut wifi = model(Page::Wifi);
        let mut e = Entry { ssid: "Next door".into(), ..Default::default() };
        e.paste("12345678");
        (wifi.entry, wifi.typing) = (Some(e), true);
        let mut home = Model { details: Some("Home".into()), ..model(Page::Wifi) };
        home.typing = true;
        home.entry = Some(Entry { hidden: true, name: "Lab".into(), ..Default::default() });
        let bt = Model { unlinked: Some("Speaker".into()), back: true, ..model(Page::Bluetooth) };
        let places = [(1430.0, 8.0, home), (1430.0, 480.0, bt), (20.0, 20.0, model(Page::Controls)), (490.0, 20.0, model(Page::Notices)), (966.0, 8.0, wifi), (966.0, 400.0, model(Page::Sound)), (966.0, 810.0, model(Page::Battery)), (490.0, 670.0, Model { view: View::Months, notices: Some(Some(vec![])), ..model(Page::Notices) }), (966.0, 1040.0, Model { view: View::Years, month: 3, notices: Some(Some(vec![])), ..model(Page::Notices) }), (20.0, 670.0, editing)];
        for (x, y, m) in places {
            let (_, tiles, (w, h)) = measured(&m);
            let pad = m.page.pad();
            let place = |a: Area, by: f32| tiny_skia::Rect::from_xywh((a.x + x - by) * s, (a.y + y - by) * s, (a.w + by * 2.0) * s, (a.h + by * 2.0) * s).unwrap();
            if pad > 0.0 {
                glass.sheet(&mut out.as_mut(), (0, 0), place(area(0.0, 0.0, w, h), pad), m.page.radius() * s, s);
            }
            for t in tiles {
                match pad > 0.0 {
                    true => crate::glass::tile(&mut out.as_mut(), place(t.at, 0.0), t.radius * s, s),
                    false => glass.sheet(&mut out.as_mut(), (0, 0), place(t.at, 0.0), t.radius * s, s),
                }
            }
            let mut pm = out.as_mut();
            Ui::draw(&mut pm, s, (x, y), Some(Act::Notice(4)), false).page(&m);
        }
        out.save_png(path).unwrap();
    }
}
