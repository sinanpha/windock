//! The parts of the pictures in docs/images, drawn by the code that draws them on the screen, with
//! made-up networks, devices and notifications. docs/images/make puts them together.

use std::rc::Rc;

use tiny_skia::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

use crate::apps::{icon_for, IconSet};
use crate::bluetooth::{Device, Kind};
use crate::config::Config;
use crate::controls::{AppSound, Internet, Link, Media, Network, Output, State};
use crate::gfx;
use crate::glass::{self, Backdrop};
use crate::notices::Notice;
use crate::panel_ui::{Area, Entry, Model, Page, Ui};
use crate::sysinfo::{Net, Status};
use crate::wifi_join::Key;

/// Pixels per point.
const S: f32 = 2.0;
const NOW: i64 = 1_798_000_000;

struct Words {
    song: &'static str,
    nets: [&'static str; 4],
    buds: &'static str,
    speaker: &'static str,
    mouse: &'static str,
    speakers: &'static str,
    notices: [(&'static str, &'static str, &'static str); 4],
    pages: [&'static str; 3],
    files: [&'static str; 4],
}

const EN: Words = Words {
    song: "Golden Hour",
    nets: ["Home", "Studio 5G", "Coffee Corner", "Guest"],
    buds: "Earbuds",
    speaker: "Living room speaker",
    mouse: "Mouse",
    speakers: "Speakers",
    notices: [
        ("Slack", "Design team", "The new icons are in. Have a look when you can!"),
        ("Slack", "Mai", "Lunch at 12?"),
        ("Outlook", "Weekly review", "Moved to 10:00, room 2"),
        ("Teams", "Project Aurora", "Minh shared a file with you"),
    ],
    pages: ["Weekend in Da Lat", "Sales dashboard", "Recipes"],
    files: ["Project proposal", "Meeting notes", "Travel plan", "Invoice template"],
};

const VI: Words = Words {
    song: "Golden Hour",
    nets: ["Nhà", "Studio 5G", "Cà phê Góc Phố", "Khách"],
    buds: "Tai nghe",
    speaker: "Loa phòng khách",
    mouse: "Chuột",
    speakers: "Loa máy tính",
    notices: [
        ("Slack", "Nhóm thiết kế", "Bộ icon mới đã xong, rảnh thì xem giúp mình nhé!"),
        ("Slack", "Mai", "12 giờ đi ăn trưa không?"),
        ("Outlook", "Họp tuần", "Dời sang 10:00, phòng 2"),
        ("Teams", "Dự án Aurora", "Minh vừa chia sẻ một tệp với bạn"),
    ],
    pages: ["Cuối tuần ở Đà Lạt", "Bảng doanh số", "Công thức nấu ăn"],
    files: ["Đề xuất dự án", "Biên bản họp", "Kế hoạch du lịch", "Mẫu hoá đơn"],
};

fn store(id: &str) -> String {
    format!("shell:AppsFolder\\{id}")
}

fn icon(source: &str) -> Option<Rc<IconSet>> {
    let set = icon_for(source, 96, 256);
    if set.is_none() {
        println!("no icon: {source}");
    }
    set
}

fn cover() -> Pixmap {
    let mut pm = Pixmap::new(160, 160).unwrap();
    let mut fill = |path: &Path, from: [u8; 3], to: [u8; 3]| {
        let c = |c: [u8; 3]| Color::from_rgba8(c[0], c[1], c[2], 255);
        let shader = LinearGradient::new(Point::from_xy(0.0, 0.0), Point::from_xy(60.0, 160.0), vec![GradientStop::new(0.0, c(from)), GradientStop::new(1.0, c(to))], SpreadMode::Pad, Transform::identity()).unwrap();
        pm.fill_path(path, &Paint { shader, anti_alias: true, ..Default::default() }, FillRule::Winding, Transform::identity(), None);
    };
    fill(&PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, 160.0, 160.0).unwrap()), [255, 176, 92], [214, 62, 104]);
    fill(&PathBuilder::from_circle(80.0, 84.0, 40.0).unwrap(), [255, 240, 200], [255, 196, 110]);
    fill(&PathBuilder::from_rect(Rect::from_xywh(0.0, 104.0, 160.0, 56.0).unwrap()), [120, 40, 110], [62, 22, 84]);
    pm
}

fn badge(text: &str) -> Pixmap {
    let mut pm = Pixmap::new(64, 64).unwrap();
    gfx::fill_rrect(&mut pm, 2.0, 2.0, 60.0, 60.0, 30.0, [255, 59, 48, 255]);
    let font = &gfx::fonts().bold;
    let w = gfx::text_width(font, 40.0, text);
    gfx::draw_text(&mut pm, font, 40.0, 32.0 - w / 2.0, 46.0, text, [255, 255, 255, 255]);
    pm
}

fn model(page: Page, w: &Words) -> Model {
    let net = |i: usize, signal, connected: bool, known: bool| Network {
        profile: w.nets[i].into(),
        auto: known.then_some(true),
        ssid: w.nets[i].into(),
        signal,
        secured: i != 3,
        known,
        connected,
        key: if i == 3 { Key::None("open", "none") } else { Key::Password("WPA2PSK", "AES") },
    };
    let device = |name: &str, battery, kind| Device { id: name.into(), name: name.into(), connected: battery != None, battery, kind };
    let ids = [("Slack", store("com.squirrel.slack.slack")), ("Outlook", store("Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows")), ("Teams", store("MSTeams_8wekyb3d8bbwe!MSTeams"))];
    let notices = w.notices.iter().enumerate().map(|(i, (app, title, body))| Notice {
        id: i as u32 + 1,
        app: app.to_string(),
        app_id: app.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        when: NOW - [60, 240, 1500, 5400][i],
    });
    Model {
        page,
        state: State {
            known: true,
            wifi: Some(true),
            networks: vec![net(0, 92, true, true), net(1, 74, false, true), net(2, 55, false, false), net(3, 30, false, false)],
            bluetooth: Some(true),
            devices: vec![device(w.buds, Some(85), Kind::Audio), device(w.mouse, Some(60), Kind::Mouse), device(w.speaker, None, Kind::Audio)],
            airplane: Some(false),
            brightness: Some(72),
            dark: true,
            night: Some(false),
            quiet: Some(false),
            media: Some(Media { title: w.song.into(), artist: "Aurora Lane".into(), playing: true, can_prev: true, can_next: true, art: None }),
            outputs: vec![Output { id: "a".into(), name: w.speakers.into(), current: false }, Output { id: "b".into(), name: w.buds.into(), current: true }],
            sounds: vec![AppSound { exe: "c".into(), name: "Google Chrome".into(), level: 0.7 }, AppSound { exe: "s".into(), name: "Slack".into(), level: 0.35 }],
            link: Some(Link { mbps: 1201, band: Some("5 GHz") }),
            internet: Some(Internet::Yes),
            ..Default::default()
        },
        sys: Status { battery: Some((82, false)), battery_secs: Some(5 * 3600 + 20 * 60), volume: Some((0.45, false)), net: Net::Wifi },
        tiles: Config::default().panel_tiles,
        art: Some(cover()),
        notices: Some(Some(notices.collect())),
        icons: ids.iter().filter_map(|(app, id)| Some((app.to_string(), icon(id)?))).collect(),
        now: NOW,
        today: (2027, 1, 15),
        ..Default::default()
    }
}

/// The bar close up, `BAR` points wide and as large as the picture needs it, over its open drawer.
const BAR: i32 = 620;

fn tray_open(cfg: &Config, screen: &crate::util::Monitor, w: &Words, clock: &str, out: String) {
    let s = 2240.0 / BAR as f32;
    let near = crate::util::Monitor { scale: s, ..screen.clone() };
    let large = |ids: &[&str]| -> Vec<_> { ids.iter().filter_map(|id| icon(&store(id)).map(|i| i.large.clone())).collect() };
    let drawer = large(&["Microsoft.SecHealthUI_8wekyb3d8bbwe!SecHealthUI", "Microsoft.WindowsAlarms_8wekyb3d8bbwe!App", "Microsoft.PowerToysWin32", "Microsoft.YourPhone_8wekyb3d8bbwe!App", "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App", "MSTeams_8wekyb3d8bbwe!MSTeams", "Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows", "Microsoft.ScreenSketch_8wekyb3d8bbwe!App", "Microsoft.MicrosoftStickyNotes_8wekyb3d8bbwe!App", "Microsoft.Paint_8wekyb3d8bbwe!App"]);
    let mut on_bar = large(&["com.squirrel.slack.slack", "Telegram.TelegramDesktop", "com.vng.zalo"]);
    on_bar.extend(icon("C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Google Drive.lnk").map(|i| i.large.clone()));
    let popup = crate::tray_overflow::picture(Some(&drawer), 1, s).unwrap();
    let (bar, x) = crate::menubar::picture(cfg, &near, BAR, ("Word", w.files[0]), &on_bar, clock, None);
    crate::tray_overflow::picture(None, 0, s);
    let mut pm = Pixmap::new(bar.width(), bar.height() + popup.height() + (60.0 * S) as u32).unwrap();
    pm.draw_pixmap(0, 0, bar.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    put(&mut pm, &popup, (x - popup.width() as f32 / 2.0).round() / S, (bar.height() as f32 + 6.0 * s).round() / S);
    pm.save_png(out).unwrap();
}

/// A window at its place, with round corners and a shadow as Windows gives them.
fn put(desk: &mut Pixmap, window: &Pixmap, x: f32, y: f32) {
    let (w, h) = (window.width() as f32, window.height() as f32);
    let (x, y, r) = (x * S, y * S, 8.0 * S);
    for i in (1..=24).rev() {
        let d = i as f32 * 1.5 * S;
        gfx::fill_rrect(desk, x - d, y - d + 10.0 * S, w + d * 2.0, h + d * 2.0, r + d, [0, 0, 0, 5]);
    }
    let paint = Paint { shader: Pattern::new(window.as_ref(), SpreadMode::Pad, FilterQuality::Nearest, 1.0, Transform::from_translate(x, y)), anti_alias: true, ..Default::default() };
    desk.fill_path(&gfx::rounded_rect(x, y, w, h, r).unwrap(), &paint, FillRule::Winding, Transform::identity(), None);
    gfx::stroke_path(desk, &gfx::rounded_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r).unwrap(), [255, 255, 255, 40], 1.0);
}

/// The Dock in use, as wide as it is and `UP` points higher: with a preview of the browser's
/// windows, and with the menu of Word. Gives where the preview is, in points.
const UP: f32 = 300.0;

fn at_work(cfg: &Config, screen: &crate::util::Monitor, apps: &[(&str, Option<Rc<IconSet>>, u8, Option<Pixmap>)], w: &Words, to: impl Fn(&str) -> String) -> (f32, f32) {
    use crate::attention::{set_progress_state, set_progress_value, TBPF_NOPROGRESS, TBPF_NORMAL};
    use crate::i18n::tr;
    let order = [0, 2, 3, 4, 5, 1, 7, 6, 8, 9].map(|i: usize| apps[i].clone());
    let layer = |dock: &Pixmap, popup: &Pixmap, at: (f32, f32)| {
        let mut pm = Pixmap::new(dock.width(), dock.height() + (UP * S) as u32).unwrap();
        pm.draw_pixmap(0, (UP * S) as i32, dock.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        let (x, y) = ((at.0 - popup.width() as f32 / 2.0).round() / S, (at.1 - popup.height() as f32).round() / S + UP);
        put(&mut pm, popup, x, y);
        (pm, (x, y))
    };

    let (dock, at, _) = crate::dock::picture(cfg, screen, &order, 5.0, 1.0, false);
    let (pm, place) = layer(&dock, &crate::preview::picture(&w.pages, order[5].1.clone(), 0, S), at);
    pm.save_png(to("preview")).unwrap();

    let chrome = windows::Win32::Foundation::HWND(0x7000_0001 as *mut _);
    set_progress_state(chrome, TBPF_NORMAL);
    set_progress_value(chrome, 42_000);
    let mut order = order;
    (order[1].2, order[7].2) = (1, 1);
    let (dock, _, at) = crate::dock::picture(cfg, screen, &order, 7.0, 0.0, false);
    set_progress_state(chrome, TBPF_NOPROGRESS);
    let word = order[7].1.as_ref().unwrap().small.clone();
    let mut items = vec![crate::menu::Entry::header(tr("Gần đây"))];
    items.extend(w.files.iter().map(|f| crate::menu::Entry::image_item(9, *f, word.clone())));
    items.extend([
        crate::menu::Entry::Separator,
        crate::menu::Entry::image_item(1, "Word", word.clone()),
        crate::menu::Entry::item(2, tr("Bỏ khỏi Dock"), Some('\u{E77A}')),
        crate::menu::Entry::item(6, tr("Kết thúc tác vụ"), Some('\u{E733}')),
        crate::menu::Entry::item(3, tr("Đóng cửa sổ"), Some('\u{E711}')),
    ]);
    layer(&dock, &crate::menu::picture(items, 1, S), at).0.save_png(to("menu")).unwrap();
    place
}

/// Panels at their places (in points; `k`: how much smaller than on the screen) over a wallpaper.
fn scene(out: &str, wall: &Pixmap, k: f32, panels: &[(f32, f32, Model)]) {
    let s = S * k;
    let (w, h) = (wall.width(), wall.height());
    let cell = 4.0 * s;
    let (gw, gh) = ((w as f32 / cell).ceil() as usize, (h as f32 / cell).ceil() as usize);
    let mut rgb = Vec::with_capacity(gw * gh * 4);
    for y in 0..gh {
        for x in 0..gw {
            let at = |v: usize, max: u32| (((v as f32 + 0.5) * cell) as u32).min(max - 1);
            let c = wall.pixel(at(x, w), at(y, h)).unwrap();
            rgb.extend([c.red(), c.green(), c.blue(), 0]);
        }
    }
    let glass = Backdrop::for_test(rgb, gw, gh, cell);
    let mut pm = Pixmap::new(w, h).unwrap();
    for (x, y, m) in panels {
        let (x, y) = (x / k, y / k);
        let mut ui = Ui::measure(1.0);
        let (w, h) = ui.page(m);
        let tiles = ui.tiles;
        let pad = m.page.pad();
        println!("{out}: {:?} {} x {}", m.page, w + pad * 2.0, h + pad * 2.0);
        let place = |a: Area, by: f32| Rect::from_xywh((a.x + x + pad - by) * s, (a.y + y + pad - by) * s, (a.w + by * 2.0) * s, (a.h + by * 2.0) * s).unwrap();
        if pad > 0.0 {
            glass.sheet(&mut pm.as_mut(), (0, 0), place(Area { x: 0.0, y: 0.0, w, h }, pad), m.page.radius() * s, s);
        }
        for t in tiles {
            match pad > 0.0 {
                true => glass::tile(&mut pm.as_mut(), place(t.at, 0.0), t.radius * s, s),
                false => glass.sheet(&mut pm.as_mut(), (0, 0), place(t.at, 0.0), t.radius * s, s),
            }
        }
        Ui::draw(&mut pm.as_mut(), s, (x + pad, y + pad), None, false).page(m);
    }
    pm.save_png(out).unwrap();
}

/// By hand, for docs/images/make: draws into the folder named by GLASSPIER_SHOTS, where the
/// wallpapers are. For a screen at 200 %.
#[test]
#[ignore]
fn parts() {
    let Ok(dir) = std::env::var("GLASSPIER_SHOTS") else { return };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let screen = crate::util::monitors().into_iter().find(|m| m.primary).unwrap();
    assert_eq!(screen.scale, S);
    let wall = |name: &str| Pixmap::load_png(format!("{dir}/wall-{name}.png")).unwrap();
    let cfg = Config { icon_size: 44.0, ..Config::default() };

    let programs = |n: &str| format!("C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\{n}.lnk");
    let apps = [
        ("File Explorer", store("Microsoft.Windows.Explorer"), 1, None),
        ("Microsoft Edge", programs("Microsoft Edge"), 2, None),
        ("Google Chrome", programs("Google Chrome"), 0, None),
        ("Outlook", store("Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows"), 1, Some("3")),
        ("Slack", store("com.squirrel.slack.slack"), 1, None),
        ("Visual Studio Code", store("Microsoft.VisualStudioCode"), 1, None),
        ("Word", programs("Word"), 0, None),
        ("Excel", programs("Excel"), 0, None),
        ("Terminal", store("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"), 0, None),
        ("Telegram", store("Telegram.TelegramDesktop"), 1, Some("2")),
    ]
    .map(|(name, source, runs, b)| (name, icon(&source), runs, b.map(badge)));
    let small = |source: &str| icon(source).map(|i| i.large.clone());
    let tray: Vec<_> = [programs("Google Drive"), store("com.squirrel.slack.slack"), store("Telegram.TelegramDesktop")].iter().filter_map(|s| small(s)).collect();

    crate::i18n::init("en");
    let frames = 96;
    for i in 0..frames {
        // in at the left, along the icons, out at the right
        let t = i as f32 / (frames - 1) as f32;
        let ease = |t: f32| t * t * (3.0 - 2.0 * t);
        let hover = ease((t * 7.0).min(1.0)) * ease(((1.0 - t) * 7.0).min(1.0));
        let mouse = -0.4 + ease(t) * 9.8;
        crate::dock::picture(&cfg, &screen, &apps, mouse, hover, true).0.save_png(format!("{dir}/dock-{i:02}.png")).unwrap();
    }

    for (lang, w, clock) in [("en", &EN, "Fri 15 Jan  9:41 AM"), ("vi", &VI, "T6 15 Thg1  9:41")] {
        crate::i18n::init(lang);
        crate::dock::picture(&cfg, &screen, &apps, 5.0, 1.0, true).0.save_png(format!("{dir}/dock-{lang}.png")).unwrap();
        crate::menubar::picture(&cfg, &screen, 1440, ("Glasspier", ""), &tray, clock, Some(Page::Controls)).0.save_png(format!("{dir}/bar-{lang}.png")).unwrap();
        let window = crate::settings::picture((930.0, 700.0), S, lang);
        let mut desk = wall("hero");
        put(&mut desk, &window, 30.0, 60.0);
        desk.save_png(format!("{dir}/desk-{lang}.png")).unwrap();

        let to = |name: &str| format!("{dir}/{name}-{lang}.png");
        tray_open(&cfg, &screen, w, clock, to("tray"));
        let (x, y) = at_work(&cfg, &screen, &apps, w, to);
        std::fs::write(format!("{dir}/places-{lang}.js"), format!("var PREVIEW = [{x}, {y}];")).unwrap();
        scene(&to("hero"), &desk, 1.0, &[(980.0, 32.0, model(Page::Controls, w))]);
        scene(&to("controls"), &wall("controls"), 1.0, &[(590.0, 49.0, model(Page::Controls, w))]);
        let mut wifi = model(Page::Wifi, w);
        let mut entry = Entry { ssid: w.nets[2].into(), ..Default::default() };
        entry.paste("goodcoffee");
        (wifi.entry, wifi.typing) = (Some(entry), true);
        scene(&to("wireless"), &wall("wireless"), 1.0, &[(95.0, 230.0, wifi), (575.0, 230.0, model(Page::Bluetooth, w))]);
        scene(&to("notices"), &wall("notices"), 1.0, &[(590.0, 35.0, model(Page::Notices, w))]);
        scene(&to("sound"), &wall("sound"), 1.0, &[(95.0, 230.0, model(Page::Sound, w)), (575.0, 230.0, model(Page::Battery, w))]);
    }
    for (i, lang) in ["en", "vi", "zh", "ko"].into_iter().enumerate() {
        crate::i18n::init(lang);
        let w = if lang == "vi" { &VI } else { &EN };
        scene(&format!("{dir}/language-{i}.png"), &wall("languages"), 0.56, &[(26.0 + 272.0 * i as f32, 190.0, model(Page::Controls, w))]);
    }
}
