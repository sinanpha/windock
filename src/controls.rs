//! What the macOS-style panels show and change: Wi-Fi, Bluetooth, media, brightness, sound…
//! Everything here may take a while, so it runs on a worker thread that lives as long as a panel
//! is open ([`Worker`]); the panel gets a [`State`] now and then and draws it.

use std::ffi::c_void;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{w, IUnknown, Interface, GUID, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as MediaSession, GlobalSystemMediaTransportControlsSessionManager as MediaManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Playback,
};
use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation};
use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};
use windows::Win32::Devices::Display::{DISPLAY_BRIGHTNESS, IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS, IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS};
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::Networking::NetworkListManager::{INetworkListManager, NetworkListManager};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SendNotifyMessageW, HWND_BROADCAST, WM_SETTINGCHANGE};

use crate::bluetooth::{self, Device};
use crate::wifi_join::{self, Attempt, Joining, Key};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Network {
    pub ssid: String,
    /// 0..=100
    pub signal: u32,
    pub secured: bool,
    /// Windows has its password: it can be joined right away.
    pub known: bool,
    pub connected: bool,
    pub key: Key,
    /// What Windows calls it, when it is known.
    pub profile: String,
    /// Windows joins it by itself. None: it is not known, or an organization decides that.
    pub auto: Option<bool>,
}

/// What is behind the network in use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Internet {
    Yes,
    /// Only after a visit to a page of the network, as in hotels.
    SignIn,
    No,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub mbps: u32,
    pub band: Option<&'static str>,
}

impl Network {
    /// How many of the three parts of the Wi-Fi symbol are lit.
    pub fn bars(&self) -> usize {
        (self.signal as usize / 34 + 1).min(3)
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_prev: bool,
    pub can_next: bool,
    /// The cover as an encoded picture (JPEG, PNG…); shared, as it rarely changes.
    pub art: Option<Arc<Vec<u8>>>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Output {
    pub id: String,
    pub name: String,
    pub current: bool,
}

/// An app that plays sound, with its own volume.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AppSound {
    pub exe: String,
    pub name: String,
    pub level: f32,
}

/// None: this PC does not have it, or Windows does not tell.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct State {
    /// Everything was read. Until then None may also mean: not yet.
    pub known: bool,
    pub wifi: Option<bool>,
    pub networks: Vec<Network>,
    /// There is a network that does not tell its name, and what it wants to know.
    pub hidden: Option<Key>,
    pub internet: Option<Internet>,
    pub link: Option<Link>,
    /// Looking around because of a click.
    pub scanning: bool,
    pub bluetooth: Option<bool>,
    /// The paired ones.
    pub devices: Vec<Device>,
    /// The last click on a device that could not be connected.
    pub lost: Option<u32>,
    pub airplane: Option<bool>,
    pub brightness: Option<u8>,
    pub dark: bool,
    pub night: Option<bool>,
    pub quiet: Option<bool>,
    pub media: Option<Media>,
    pub outputs: Vec<Output>,
    pub sounds: Vec<AppSound>,
    /// The last click on a network that led nowhere (`Joining::n`).
    pub failed: Option<u32>,
}

impl State {
    pub fn ssid(&self) -> Option<&str> {
        self.networks.iter().find(|n| n.connected).map(|n| n.ssid.as_str())
    }

    /// How it will be once `d` is done.
    pub fn apply(&mut self, d: &Do) {
        match d {
            Do::Wifi(on) => {
                self.wifi = Some(*on);
                if !on {
                    self.networks.clear();
                }
            }
            Do::Bluetooth(on) => {
                self.bluetooth = Some(*on);
                if !on {
                    self.devices.iter_mut().for_each(|d| d.connected = false);
                }
            }
            Do::Link(id, false, _) => self.devices.iter_mut().filter(|d| d.id == *id).for_each(|d| d.connected = false),
            Do::Airplane(on) => self.airplane = Some(*on),
            Do::Brightness(v) => self.brightness = Some(*v),
            Do::Dark(on) => self.dark = *on,
            Do::Night(on) => self.night = Some(*on),
            Do::Quiet(on) => self.quiet = Some(*on),
            Do::Disconnect => self.networks.iter_mut().for_each(|n| n.connected = false),
            Do::Scan => self.scanning = true,
            Do::Auto(name, on) => self.networks.iter_mut().filter(|n| n.known && n.profile == *name).for_each(|n| n.auto = Some(*on)),
            Do::Forget(name) => self.networks.iter_mut().filter(|n| n.known && n.profile == *name).for_each(|n| {
                (n.known, n.connected, n.auto) = (false, false, None);
            }),
            Do::PlayPause(on) => {
                if let Some(m) = &mut self.media {
                    m.playing = *on;
                }
            }
            Do::Output(id) => self.outputs.iter_mut().for_each(|o| o.current = o.id == *id),
            Do::AppVolume(exe, level) => self.sounds.iter_mut().filter(|s| s.exe == *exe).for_each(|s| s.level = *level),
            // (only Windows knows what comes of these)
            Do::Next | Do::Previous | Do::Join(_) | Do::Link(..) | Do::Look => {}
            // (`sysinfo` knows it)
            Do::Volume(_) => {}
        }
    }
}

/// Whether the later one makes the other needless.
pub fn same_switch(a: &Do, b: &Do) -> bool {
    match (a, b) {
        (Do::AppVolume(a, _), Do::AppVolume(b, _)) | (Do::Auto(a, _), Do::Auto(b, _)) | (Do::Forget(a), Do::Forget(b)) => a == b,
        (Do::Link(a, ..), Do::Link(b, ..)) => a == b,
        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Wifi(bool),
    Bluetooth(bool),
    Airplane(bool),
    Brightness(u8),
    Dark(bool),
    Night(bool),
    Quiet(bool),
    /// Whether it plays then.
    PlayPause(bool),
    Next,
    Previous,
    Join(Joining),
    Disconnect,
    /// Connect this Bluetooth device or let go of it, and which click it was.
    Link(String, bool, u32),
    /// Look for networks now.
    Scan,
    /// Whether Windows joins this profile by itself.
    Auto(String, bool),
    Forget(String),
    /// Nothing but: see how things are now.
    Look,
    Output(String),
    Volume(f32),
    AppVolume(String, f32),
}

impl Do {
    /// A step of a dragged slider.
    fn slides(&self) -> bool {
        matches!(self, Do::Brightness(_) | Do::Volume(_) | Do::AppVolume(..))
    }
}

/// Runs until dropped. `hwnd` gets `msg` when there is a new state to [`take`](Worker::state).
pub struct Worker {
    /// For what the reading thread has to know about.
    tx: Sender<Do>,
    hands: Sender<Do>,
    state: Arc<Mutex<State>>,
}

/// A thread that does things while another one reads how they are (which takes a moment); that one is
/// told to look when they are done (not for sliders: that takes 100 ms, and what they do is known). It ends once the sender is dropped and everything is done.
fn hands(reader: Sender<Do>, run: impl Fn(&Do) + Send + 'static) -> Sender<Do> {
    let (tx, rx) = channel::<Do>();
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        while let Ok(first) = rx.recv() {
            let all = latest(std::iter::once(first).chain(rx.try_iter()));
            all.iter().for_each(&run);
            if !all.iter().all(Do::slides) {
                let _ = reader.send(Do::Look);
            }
        }
        unsafe { CoUninitialize() };
    });
    tx
}

static WARM: Mutex<Option<State>> = Mutex::new(None);

/// Read everything once ahead: the very first time takes several times as long as any other.
pub fn warm() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            // (without having Windows look for networks: nobody may ever open the panel)
            let state = Reader { scanned: Some(Instant::now()), ..Default::default() }.read();
            if let Ok(mut w) = WARM.lock() {
                *w = Some(state);
            }
            unsafe { CoUninitialize() };
        });
    });
}

/// What `warm` found, once.
pub fn warmed() -> Option<State> {
    WARM.lock().ok()?.take()
}

impl Worker {
    pub fn start(hwnd: HWND, msg: u32) -> Self {
        let (tx, rx) = channel::<Do>();
        let hands = hands(tx.clone(), run);
        let state = Arc::new(Mutex::new(State::default()));
        let (shared, hwnd) = (state.clone(), hwnd.0 as isize);
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut reader = Reader::default();
            let mut busy = Instant::now();
            // what is known at once, so that the panel has its height from the start
            if let Ok(mut s) = shared.lock() {
                *s = State { brightness: brightness(), dark: dark_mode(), night: night_light(), airplane: airplane(), ..Default::default() };
            }
            loop {
                let new = reader.read();
                let changed = shared.lock().map(|mut s| std::mem::replace(&mut *s, new.clone()) != new).unwrap_or(false);
                if changed {
                    unsafe {
                        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
                    }
                }
                let wait = match reader.attempt {
                    Some(_) => 250,
                    // (what a click changed settles within moments; otherwise nobody is in a hurry)
                    None if busy.elapsed() < Duration::from_secs(4) => 700,
                    None => 1500,
                };
                match rx.recv_timeout(Duration::from_millis(wait)) {
                    Ok(first) => {
                        busy = Instant::now();
                        for d in latest(std::iter::once(first).chain(rx.try_iter())) {
                            match d {
                                Do::Join(j) => reader.join(j),
                                Do::Scan => (reader.scanned, reader.asked) = (None, Some(Instant::now())),
                                Do::Link(id, on, n) => {
                                    reader.links.push((id, on, n));
                                }
                                d => run(&d),
                            }
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        // (a new network is only saved once it worked, the panel may be closed by then)
                        while reader.attempt.is_some() {
                            std::thread::sleep(Duration::from_millis(200));
                            reader.follow();
                        }
                        break;
                    }
                }
            }
            drop(reader);
            unsafe { CoUninitialize() };
        });
        Self { tx, hands, state }
    }

    pub fn state(&self) -> State {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn send(&self, d: Do) {
        let to = match d {
            Do::Join(_) | Do::Link(..) | Do::Scan | Do::Disconnect | Do::Forget(_) | Do::Auto(..) => &self.tx,
            _ => &self.hands,
        };
        let _ = to.send(d);
    }
}

/// While a slider is dragged only its last place matters.
fn latest(queue: impl Iterator<Item = Do>) -> Vec<Do> {
    let mut out: Vec<Do> = vec![];
    for d in queue {
        if d.slides() && out.last().is_some_and(|l| same_switch(l, &d)) {
            out.pop();
        }
        out.push(d);
    }
    out
}

type Cover = Option<Arc<Vec<u8>>>;

/// Something that may take long, on a thread of its own, one at a time.
struct Aside<T>(Option<Receiver<T>>);

impl<T> Default for Aside<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Send + 'static> Aside<T> {
    /// The result of `f`, or of an earlier one that was still running. None: not within `patience`.
    fn get(&mut self, patience: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let rx = self.0.take().unwrap_or_else(|| {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let _ = tx.send(f());
                unsafe { CoUninitialize() };
            });
            rx
        });
        match rx.recv_timeout(patience) {
            Ok(v) => Some(v),
            Err(RecvTimeoutError::Timeout) => {
                self.0 = Some(rx);
                None
            }
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }
}

/// What the worker keeps between two reads.
#[derive(Default)]
struct Reader {
    media: Option<MediaManager>,
    /// The cover of (title, artist).
    art: Option<((String, String), Cover)>,
    scanned: Option<Instant>,
    /// When a click asked to look around.
    asked: Option<Instant>,
    /// The network in use and what was found out about it.
    link: Option<(String, Option<Link>)>,
    /// How the network in use reaches the Internet, since when.
    level: Option<(NetworkConnectivityLevel, Instant)>,
    attempt: Option<Attempt>,
    failed: Option<u32>,
    /// The paired devices, and when they were read.
    devices: Option<(Instant, Vec<Device>)>,
    devices_aside: Aside<Option<Vec<Device>>>,
    /// Clicks on devices that wait for their turn or are being done (device, connect it, `Do::Link`'s number).
    links: Vec<(String, bool, u32)>,
    link_aside: Aside<bool>,
    lost: Option<u32>,
}

impl Reader {
    fn join(&mut self, j: Joining) {
        let n = j.n;
        self.attempt = None;
        self.attempt = Attempt::start(j);
        if self.attempt.is_none() {
            crate::log::write("panel: Join failed");
            self.failed = Some(n);
        }
    }

    /// See what became of joining a network.
    fn follow(&mut self) {
        if let Some((worked, n)) = self.attempt.as_ref().and_then(|a| a.end().map(|e| (e, a.n))) {
            self.attempt = None;
            if !worked {
                self.failed = Some(n);
            }
        }
    }

    fn read(&mut self) -> State {
        self.follow();
        let radios = radios();
        let radio = |kind| pick(&radios, kind).and_then(|r| r.State().ok()).map(|s| s == RadioState::On);
        let wifi = radio(RadioKind::WiFi);
        // (looking around while a network is joined gets in its way)
        let scan = self.attempt.is_none() && self.scanned.is_none_or(|t| t.elapsed() > Duration::from_secs(10));
        if scan {
            self.scanned = Some(Instant::now());
        }
        let (networks, hidden) = if wifi == Some(true) { networks(scan) } else { Default::default() };
        let ssid = networks.iter().find(|n| n.connected).map(|n| n.ssid.clone());
        if scan || self.link.as_ref().map(|l| &l.0) != ssid.as_ref() {
            self.link = ssid.clone().map(|s| (s, link()));
        }
        let bluetooth = radio(RadioKind::Bluetooth);
        if bluetooth != Some(true) {
            self.devices = None;
            self.links.clear();
        } else if self.devices.as_ref().is_none_or(|d| d.0.elapsed() > Duration::from_millis(1500)) {
            if let Some(d) = self.devices_aside.get(Duration::from_millis(150), bluetooth::devices) {
                self.devices = d.map(|d| (Instant::now(), d));
            }
        }
        if let Some((id, on, n)) = self.links.first().cloned() {
            if let Some(ok) = self.link_aside.get(Duration::from_millis(50), move || bluetooth::link(&id, on).is_some()) {
                self.links.remove(0);
                if !ok {
                    crate::log::write("panel: Link failed");
                    self.lost = Some(n);
                }
            }
        }
        let level = ssid.and_then(|_| level());
        if self.level.map(|l| l.0) != level {
            self.level = level.map(|l| (l, Instant::now()));
        }
        State {
            known: true,
            wifi,
            networks,
            hidden,
            internet: self.level.and_then(|(l, since)| internet(l, since.elapsed())),
            link: self.link.as_ref().and_then(|l| l.1),
            // (Windows takes up to four seconds to look around)
            scanning: self.asked.is_some_and(|t| t.elapsed() < Duration::from_secs(4)),
            bluetooth,
            devices: self.devices.as_ref().map(|d| d.1.clone()).unwrap_or_default(),
            lost: self.lost,
            airplane: airplane(),
            brightness: brightness(),
            dark: dark_mode(),
            night: night_light(),
            quiet: quiet(),
            media: self.media(),
            outputs: outputs().unwrap_or_default(),
            sounds: sounds().unwrap_or_default(),
            failed: self.failed,
        }
    }

    fn media(&mut self) -> Option<Media> {
        if self.media.is_none() {
            self.media = MediaManager::RequestAsync().ok()?.join().ok();
        }
        let s = self.media.as_ref()?.GetCurrentSession().ok()?;
        let p = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let key = (p.Title().ok()?.to_string(), p.Artist().map(|a| a.to_string()).unwrap_or_default());
        if key.0.is_empty() {
            return None;
        }
        // (a cover may come a little after its title)
        if self.art.as_ref().is_none_or(|(k, art)| *k != key || art.is_none()) {
            self.art = Some((key.clone(), p.Thumbnail().ok().and_then(|t| cover(&t).ok()).map(Arc::new)));
        }
        let info = s.GetPlaybackInfo().ok()?;
        let can = info.Controls().ok()?;
        Some(Media {
            title: key.0,
            artist: key.1,
            playing: info.PlaybackStatus().is_ok_and(|s| s == Playback::Playing),
            can_prev: can.IsPreviousEnabled().unwrap_or(false),
            can_next: can.IsNextEnabled().unwrap_or(false),
            art: self.art.as_ref().and_then(|a| a.1.clone()),
        })
    }
}

fn cover(t: &windows::Storage::Streams::IRandomAccessStreamReference) -> windows::core::Result<Vec<u8>> {
    let s = t.OpenReadAsync()?.join()?;
    let size = (s.Size()? as u32).min(4 << 20);
    let buf = s.ReadAsync(&Buffer::Create(size)?, size, InputStreamOptions::None)?.join()?;
    let r = DataReader::FromBuffer(&buf)?;
    let mut v = vec![0u8; buf.Length()? as usize];
    r.ReadBytes(&mut v)?;
    Ok(v)
}

fn run(d: &Do) {
    let ok = match d {
        Do::Wifi(on) => set_radio(RadioKind::WiFi, *on),
        Do::Bluetooth(on) => set_radio(RadioKind::Bluetooth, *on),
        Do::Airplane(on) => set_airplane(*on),
        Do::Brightness(v) => set_brightness(*v),
        Do::Dark(on) => set_dark_mode(*on),
        Do::Night(on) => set_night_light(*on),
        Do::Quiet(on) => set_quiet(*on),
        Do::PlayPause(true) => media_key(|s| s.TryPlayAsync()?.join()),
        Do::PlayPause(false) => media_key(|s| s.TryPauseAsync()?.join()),
        Do::Next => media_key(|s| s.TrySkipNextAsync()?.join()),
        Do::Previous => media_key(|s| s.TrySkipPreviousAsync()?.join()),
        // (the worker does this one, it takes a while)
        Do::Join(_) | Do::Scan | Do::Link(..) | Do::Look => Some(()),
        Do::Disconnect => disconnect(),
        Do::Auto(name, on) => wifi_join::set_auto(name, *on),
        Do::Forget(name) => wifi_join::forget(name),
        Do::Output(id) => set_output(id),
        Do::Volume(level) => {
            crate::sysinfo::set_volume(*level);
            Some(())
        }
        Do::AppVolume(exe, level) => set_app_volume(exe, *level),
    };
    if ok.is_none() {
        // (never what it was for: a network's name is nobody's business)
        let what = format!("{d:?}");
        crate::log::write(&format!("panel: {} failed", what.split('(').next().unwrap_or("")));
    }
}

fn media_key(f: impl FnOnce(&MediaSession) -> windows::core::Result<bool>) -> Option<()> {
    let s = MediaManager::RequestAsync().ok()?.join().ok()?.GetCurrentSession().ok()?;
    f(&s).ok()?.then_some(())
}

// ---------------------------------------------------------------- radios

fn radio(kind: RadioKind) -> Option<Radio> {
    pick(&radios(), kind)
}

fn radios() -> Vec<Radio> {
    Radio::GetRadiosAsync().and_then(|r| r.join()).map(|all| all.into_iter().collect()).unwrap_or_default()
}

fn pick(all: &[Radio], kind: RadioKind) -> Option<Radio> {
    all.iter().find(|r| r.Kind().is_ok_and(|k| k == kind)).cloned()
}

fn set_radio(kind: RadioKind, on: bool) -> Option<()> {
    let _ = Radio::RequestAccessAsync().ok()?.join();
    let state = if on { RadioState::On } else { RadioState::Off };
    let r = radio(kind)?.SetStateAsync(state).ok()?.join().ok()?;
    (r == windows::Devices::Radios::RadioAccessStatus::Allowed).then_some(())
}

/// Windows' own radio manager, which its airplane mode switch uses. Undocumented, so what it says
/// is checked before it is believed.
const CLSID_RADIO_MANAGER: GUID = GUID::from_u128(0x581333f6_28db_41be_bc7a_ff201f12f3f6);
const IID_RADIO_MANAGER: GUID = GUID::from_u128(0xdb3afbfb_08e6_46c6_aa70_bf9a34c30ab7);
const SLOT_GET_SYSTEM_RADIO: usize = 5;
const SLOT_SET_SYSTEM_RADIO: usize = 6;

unsafe fn slot<F: Copy>(this: &IUnknown, index: usize) -> F {
    let vtable = *(this.as_raw() as *const *const usize);
    std::mem::transmute_copy(&*vtable.add(index))
}

unsafe fn create(clsid: &GUID, iid: &GUID, context: CLSCTX) -> Option<IUnknown> {
    let base: IUnknown = CoCreateInstance(clsid, None, context).ok()?;
    let mut p = std::ptr::null_mut();
    base.query(iid, &mut p).ok().ok()?;
    (!p.is_null()).then(|| IUnknown::from_raw(p))
}

fn airplane() -> Option<bool> {
    unsafe {
        let m = create(&CLSID_RADIO_MANAGER, &IID_RADIO_MANAGER, CLSCTX_ALL)?;
        let (mut on, mut other, mut why) = (-1i32, 0i32, 0i32);
        type Get = unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32, *mut i32) -> HRESULT;
        slot::<Get>(&m, SLOT_GET_SYSTEM_RADIO)(m.as_raw(), &mut on, &mut other, &mut why).ok().ok()?;
        matches!(on, 0 | 1).then_some(on == 0)
    }
}

fn set_airplane(airplane_on: bool) -> Option<()> {
    airplane()?;
    unsafe {
        let m = create(&CLSID_RADIO_MANAGER, &IID_RADIO_MANAGER, CLSCTX_ALL)?;
        type Set = unsafe extern "system" fn(*mut c_void, i32) -> HRESULT;
        slot::<Set>(&m, SLOT_SET_SYSTEM_RADIO)(m.as_raw(), !airplane_on as i32).ok().ok()
    }
}

// ---------------------------------------------------------------- Wi-Fi networks

pub struct Wlan(pub HANDLE);

impl Wlan {
    pub fn open() -> Option<Self> {
        let (mut h, mut v) = (HANDLE::default(), 0);
        (unsafe { WlanOpenHandle(2, None, &mut v, &mut h) } == 0).then_some(Self(h))
    }

    pub fn adapter(&self) -> Option<GUID> {
        unsafe {
            let mut list = std::ptr::null_mut();
            if WlanEnumInterfaces(self.0, None, &mut list) != 0 || list.is_null() {
                return None;
            }
            let id = ((*list).dwNumberOfItems > 0).then(|| (*list).InterfaceInfo[0].InterfaceGuid);
            WlanFreeMemory(list as *const _);
            id
        }
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        unsafe { WlanCloseHandle(self.0, None) };
    }
}

/// What is around, and what a network without a name wants to know if there is one.
fn networks(scan: bool) -> (Vec<Network>, Option<Key>) {
    let Some((wlan, id)) = Wlan::open().and_then(|w| w.adapter().map(|id| (w, id))) else { return Default::default() };
    let mut found = vec![];
    unsafe {
        if scan {
            WlanScan(wlan.0, &id, None, None, None);
        }
        let mut list = std::ptr::null_mut();
        if WlanGetAvailableNetworkList(wlan.0, &id, 0, None, &mut list) != 0 || list.is_null() {
            return Default::default();
        }
        let all = std::slice::from_raw_parts((*list).Network.as_ptr(), (*list).dwNumberOfItems as usize);
        for n in all {
            let len = (n.dot11Ssid.uSSIDLength as usize).min(n.dot11Ssid.ucSSID.len());
            let name = &n.strProfileName;
            let profile = String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())]);
            let known = n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0;
            found.push(Network {
                ssid: String::from_utf8_lossy(&n.dot11Ssid.ucSSID[..len]).into_owned(),
                signal: n.wlanSignalQuality,
                secured: n.bSecurityEnabled.as_bool(),
                known,
                auto: if known { wifi_join::auto(&wlan, &id, &profile) } else { None },
                profile,
                connected: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                key: Key::of(n.dot11DefaultAuthAlgorithm, n.dot11DefaultCipherAlgorithm),
            });
        }
        WlanFreeMemory(list as *const _);
    }
    let hidden = hidden(&found);
    (tidy(found), hidden)
}

fn hidden(found: &[Network]) -> Option<Key> {
    found.iter().find(|n| n.ssid.is_empty()).map(|n| n.key)
}

/// Speed and band of the network in use.
fn link() -> Option<Link> {
    let wlan = Wlan::open()?;
    let id = wlan.adapter()?;
    unsafe {
        let (mut size, mut data) = (0, std::ptr::null_mut());
        if WlanQueryInterface(wlan.0, &id, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None) != 0 || data.is_null() {
            return None;
        }
        let whole = size as usize >= std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>();
        let at = whole.then(|| (*(data as *const WLAN_CONNECTION_ATTRIBUTES)).wlanAssociationAttributes);
        WlanFreeMemory(data);
        let at = at?;
        let mut list = std::ptr::null_mut();
        let mut khz = None;
        if WlanGetNetworkBssList(wlan.0, &id, Some(&at.dot11Ssid), dot11_BSS_type_infrastructure, true, None, &mut list) == 0 && !list.is_null() {
            let all = std::slice::from_raw_parts(std::ptr::addr_of!((*list).wlanBssEntries) as *const WLAN_BSS_ENTRY, (*list).dwNumberOfItems as usize);
            khz = all.iter().find(|b| b.dot11Bssid == at.dot11Bssid).map(|b| b.ulChCenterFrequency);
            WlanFreeMemory(list as *const _);
        }
        Some(Link { mbps: at.ulRxRate / 1000, band: khz.map(band) })
    }
}

fn band(khz: u32) -> &'static str {
    match khz {
        ..3_000_000 => "2.4 GHz",
        3_000_000..5_925_000 => "5 GHz",
        _ => "6 GHz",
    }
}

/// How the Wi-Fi network in use reaches the Internet. (The list of all connection profiles would
/// tell too, but takes 0.4 s.)
fn level() -> Option<NetworkConnectivityLevel> {
    let id = Wlan::open()?.adapter()?;
    let online = unsafe {
        let all: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok()?;
        let all = all.GetNetworkConnections().ok()?;
        let mut online = false;
        loop {
            let (mut c, mut n) = ([None], 0);
            if all.Next(&mut c, Some(&mut n)).is_err() || n == 0 {
                break online;
            }
            let [Some(c)] = c else { break online };
            online |= c.GetAdapterId().is_ok_and(|a| a == id) && c.IsConnectedToInternet().is_ok_and(|on| on.as_bool());
        }
    };
    if online {
        return Some(NetworkConnectivityLevel::InternetAccess);
    }
    let own = NetworkInformation::GetInternetConnectionProfile().ok().filter(|p| p.IsWlanConnectionProfile().unwrap_or(false));
    Some(own.and_then(|p| p.GetNetworkConnectivityLevel().ok()).unwrap_or(NetworkConnectivityLevel::None))
}

/// Bad news only once they last: right after joining Windows is still finding out.
fn internet(level: NetworkConnectivityLevel, lasted: Duration) -> Option<Internet> {
    match level {
        NetworkConnectivityLevel::InternetAccess => Some(Internet::Yes),
        NetworkConnectivityLevel::ConstrainedInternetAccess => Some(Internet::SignIn),
        _ => (lasted > Duration::from_secs(4)).then_some(Internet::No),
    }
}

/// One row per name (Windows lists a known network twice), without the hidden ones: the one in
/// use first, then the known ones, then by strength, but only roughly: rows do not trade places
/// under the mouse because a signal wavers.
fn tidy(found: Vec<Network>) -> Vec<Network> {
    let mut out: Vec<Network> = vec![];
    for n in found.into_iter().filter(|n| !n.ssid.trim().is_empty()) {
        match out.iter_mut().find(|o| o.ssid == n.ssid) {
            Some(o) => {
                o.signal = o.signal.max(n.signal);
                if n.known && !o.known {
                    (o.known, o.profile, o.auto) = (true, n.profile, n.auto);
                }
                o.connected |= n.connected;
            }
            None => out.push(n),
        }
    }
    out.sort_by(|a, b| (b.connected, b.known, b.bars()).cmp(&(a.connected, a.known, a.bars())).then_with(|| a.ssid.cmp(&b.ssid)));
    out
}

/// Leave the network in use. Windows does not go back to it by itself until it is joined again.
fn disconnect() -> Option<()> {
    let wlan = Wlan::open()?;
    let id = wlan.adapter()?;
    (unsafe { WlanDisconnect(wlan.0, &id, None) } == 0).then_some(())
}

// ---------------------------------------------------------------- brightness

/// The built-in display's device; other displays have none.
fn lcd() -> Option<HANDLE> {
    unsafe {
        CreateFileW(w!(r"\\.\LCD"), 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok()
    }
}

fn brightness() -> Option<u8> {
    unsafe {
        let h = lcd()?;
        let (mut b, mut n) = (DISPLAY_BRIGHTNESS::default(), 0u32);
        let size = std::mem::size_of::<DISPLAY_BRIGHTNESS>() as u32;
        let ok = DeviceIoControl(h, IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS, None, 0, Some(&mut b as *mut _ as *mut _), size, Some(&mut n), None);
        let _ = CloseHandle(h);
        ok.ok()?;
        Some(if b.ucDisplayPolicy == 2 { b.ucDCBrightness } else { b.ucACBrightness }.min(100))
    }
}

#[cfg(test)]
static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn set_brightness(v: u8) -> Option<()> {
    #[cfg(test)]
    DONE.store(true, std::sync::atomic::Ordering::Release);
    // (tests leave this PC as it is)
    #[cfg(test)]
    let v = if crate::sysinfo::really() { v } else { brightness().unwrap_or(v) };
    unsafe {
        let h = lcd()?;
        let v = v.min(100);
        // 3: the level to use both when plugged in and on battery
        let b = DISPLAY_BRIGHTNESS { ucDisplayPolicy: 3, ucACBrightness: v, ucDCBrightness: v };
        let size = std::mem::size_of::<DISPLAY_BRIGHTNESS>() as u32;
        let ok = DeviceIoControl(h, IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS, Some(&b as *const _ as *const _), size, None, 0, None, None);
        let _ = CloseHandle(h);
        ok.ok()
    }
}

// ---------------------------------------------------------------- registry switches

const PERSONALIZE: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
const NIGHT: PCWSTR = w!(
    r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate"
);

fn dark_mode() -> bool {
    let (mut v, mut n) = (1u32, 4u32);
    unsafe {
        let _ = RegGetValueW(HKEY_CURRENT_USER, PERSONALIZE, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut n));
    }
    v == 0
}

fn set_dark_mode(on: bool) -> Option<()> {
    let v = (!on as u32).to_le_bytes();
    unsafe {
        for name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
            RegSetKeyValueW(HKEY_CURRENT_USER, PERSONALIZE, name, REG_DWORD.0, Some(v.as_ptr() as *const _), 4).ok().ok()?;
        }
        let what = w!("ImmersiveColorSet");
        SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(what.as_ptr() as isize)).ok()
    }
}

/// Where the "on" mark goes in the night light record: after `43 42 01 00` for the second time.
const NIGHT_MARK: usize = 23;
/// The length of the record's inner part.
const NIGHT_LEN: usize = 18;

/// The record is not documented: only one that looks exactly as expected is read or changed.
fn night_state(d: &[u8]) -> Option<bool> {
    let known = d.len() > 40 && d[..4] == [0x43, 0x42, 1, 0] && d[8..10] == [0x2a, 6] && d[15..18] == [0x2a, 0x2b, 0x0e] && d[19..23] == [0x43, 0x42, 1, 0];
    match (known, d.get(NIGHT_LEN)?, d.get(NIGHT_MARK)?) {
        (true, 0x15, 0x10) => Some(true),
        (true, 0x13, 0xd0) => Some(false),
        _ => None,
    }
}

/// The record with night light `on`, written at `now` (Unix seconds).
fn night_record(d: &[u8], on: bool, now: u64) -> Option<Vec<u8>> {
    let was = night_state(d)?;
    let mut v = d.to_vec();
    if on && !was {
        v.splice(NIGHT_MARK..NIGHT_MARK, [0x10, 0]);
        v[NIGHT_LEN] = 0x15;
    } else if !on && was {
        v.drain(NIGHT_MARK..NIGHT_MARK + 2);
        v[NIGHT_LEN] = 0x13;
    }
    // the time as a number of 5 groups of 7 bits
    for (i, b) in v[10..15].iter_mut().enumerate() {
        *b = (now >> (7 * i)) as u8 & 0x7f | if i < 4 { 0x80 } else { 0 };
    }
    Some(v)
}

fn night_data() -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 512];
    let mut n = buf.len() as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, NIGHT, w!("Data"), RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut n)) }.ok().ok()?;
    buf.truncate(n as usize);
    Some(buf)
}

fn night_light() -> Option<bool> {
    night_state(&night_data()?)
}

fn set_night_light(on: bool) -> Option<()> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let v = night_record(&night_data()?, on, now)?;
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, NIGHT, w!("Data"), REG_BINARY.0, Some(v.as_ptr() as *const _), v.len() as u32) }.ok().ok()
}

// ---------------------------------------------------------------- do not disturb

/// Undocumented, as the radio manager above.
const CLSID_QUIET: GUID = GUID::from_u128(0xf53321fa_34f8_4b7f_b9a3_361877cb94cf);
const IID_QUIET: GUID = GUID::from_u128(0x6bff4732_81ec_4ffb_ae67_b6c1bc29631f);
const QUIET_OFF: &str = "Microsoft.QuietHoursProfile.Unrestricted";
const QUIET_ON: &str = "Microsoft.QuietHoursProfile.PriorityOnly";

fn quiet_profile() -> Option<(IUnknown, String)> {
    unsafe {
        let q = create(&CLSID_QUIET, &IID_QUIET, CLSCTX_LOCAL_SERVER)?;
        let mut p = PWSTR::null();
        type Get = unsafe extern "system" fn(*mut c_void, *mut PWSTR) -> HRESULT;
        slot::<Get>(&q, 3)(q.as_raw(), &mut p).ok().ok()?;
        if p.is_null() {
            return None;
        }
        let name = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        Some((q, name.filter(|n| n.starts_with("Microsoft.QuietHoursProfile."))?))
    }
}

fn quiet() -> Option<bool> {
    Some(quiet_profile()?.1 != QUIET_OFF)
}

fn set_quiet(on: bool) -> Option<()> {
    let (q, _) = quiet_profile()?;
    let name = HSTRING::from(if on { QUIET_ON } else { QUIET_OFF });
    type Put = unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT;
    unsafe { slot::<Put>(&q, 4)(q.as_raw(), PCWSTR(name.as_ptr())).ok().ok() }
}

// ---------------------------------------------------------------- sound outputs

const PKEY_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
const SLOT_SET_DEFAULT_ENDPOINT: usize = 13;

unsafe fn device_id(d: &IMMDevice) -> Option<String> {
    let p = d.GetId().ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

fn outputs() -> Option<Vec<Output>> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let current = en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok().and_then(|d| device_id(&d));
        let all = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
        let mut out = vec![];
        for i in 0..all.GetCount().ok()? {
            let Ok(d) = all.Item(i) else { continue };
            let Some(id) = device_id(&d) else { continue };
            let name = d.OpenPropertyStore(STGM_READ).and_then(|s| s.GetValue(&PKEY_FRIENDLY_NAME)).and_then(|v| PropVariantToStringAlloc(&v)).ok();
            let Some(name) = name.and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            }) else {
                continue;
            };
            out.push(Output { current: current.as_ref() == Some(&id), id, name });
        }
        Some(out)
    }
}

/// The sessions of the current output that play or could at any moment, with their app's path.
fn sessions() -> Option<Vec<(String, ISimpleAudioVolume)>> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let m: IAudioSessionManager2 = en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?.Activate(CLSCTX_ALL, None).ok()?;
        let all = m.GetSessionEnumerator().ok()?;
        let mut out = vec![];
        for i in 0..all.GetCount().ok()? {
            let Ok(s) = all.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
            if s.IsSystemSoundsSession() == S_OK || s.GetState().is_ok_and(|s| s == AudioSessionStateExpired) {
                continue;
            }
            let exe = s.GetProcessId().map(crate::apps::exe_for_pid).unwrap_or_default();
            if let (false, Ok(v)) = (exe.is_empty(), s.cast::<ISimpleAudioVolume>()) {
                out.push((exe, v));
            }
        }
        Some(out)
    }
}

/// One row per app: a browser alone may have several sessions.
fn sounds() -> Option<Vec<AppSound>> {
    let mut out: Vec<AppSound> = vec![];
    for (exe, v) in sessions()? {
        if out.iter().any(|s| s.exe == exe) {
            continue;
        }
        let stem = || exe.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe").to_string();
        out.push(AppSound {
            name: crate::apps::file_description(&exe).unwrap_or_else(stem),
            level: unsafe { v.GetMasterVolume() }.unwrap_or(1.0),
            exe,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Some(out)
}

fn set_app_volume(exe: &str, level: f32) -> Option<()> {
    for (_, v) in sessions()?.into_iter().filter(|s| s.0 == exe) {
        unsafe { v.SetMasterVolume(level.clamp(0.0, 1.0), std::ptr::null()) }.ok()?;
    }
    Some(())
}

fn set_output(id: &str) -> Option<()> {
    unsafe {
        let p = create(&CLSID_POLICY_CONFIG, &IID_POLICY_CONFIG, CLSCTX_ALL)?;
        let id = HSTRING::from(id);
        type Set = unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT;
        for role in [eConsole, eMultimedia, eCommunications] {
            slot::<Set>(&p, SLOT_SET_DEFAULT_ENDPOINT)(p.as_raw(), PCWSTR(id.as_ptr()), role.0).ok().ok()?;
        }
        Some(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const NIGHT_ON: [u8; 43] = [
        0x43, 0x42, 1, 0, 0x0a, 2, 1, 0, 0x2a, 6, 0xc0, 0xe6, 0xfa, 0xd6, 6, 0x2a, 0x2b, 0x0e, 0x15, 0x43, 0x42, 1, 0, 0x10, 0, 0xd0, 0x0a, 2, 0xc6, 0x14, 0xe7,
        0xf2, 0xc1, 0xbf, 0xa1, 0xb6, 0xb3, 0xee, 1, 0, 0, 0, 0,
    ];

    #[test]
    fn night_light_is_switched_in_its_record_and_back() {
        assert_eq!(night_state(&NIGHT_ON), Some(true));
        let off = night_record(&NIGHT_ON, false, 1_798_000_000).unwrap();
        assert_eq!((off.len(), night_state(&off)), (41, Some(false)));
        let on = night_record(&off, true, 1_798_000_000).unwrap();
        assert_eq!((on.len(), night_state(&on)), (43, Some(true)));
        assert_eq!(on[19..], NIGHT_ON[19..]);
        // written now: the time is a number of 7-bit groups
        let time = on[10..15].iter().enumerate().fold(0u64, |t, (i, b)| t | ((b & 0x7f) as u64) << (7 * i));
        assert_eq!(time, 1_798_000_000);
    }

    #[test]
    fn a_night_light_record_that_looks_different_is_left_alone() {
        let mut d = NIGHT_ON;
        d[16] = 0x2c;
        assert_eq!(night_state(&d), None);
        assert_eq!(night_record(&d, false, 0), None);
        assert_eq!(night_state(&[]), None);
        assert_eq!(night_state(&NIGHT_ON[..20]), None);
    }

    #[test]
    fn networks_are_listed_once_with_the_one_in_use_first() {
        let n = |ssid: &str, signal, known, connected| Network { ssid: ssid.into(), signal, secured: true, known, connected, ..Default::default() };
        let list = tidy(vec![
            n("far", 20, false, false),
            n("home", 60, false, false),
            n("", 99, false, false),
            n("near", 90, false, false),
            n("work", 30, true, false),
            n("home", 55, true, true),
        ]);
        assert_eq!(list.iter().map(|n| n.ssid.as_str()).collect::<Vec<_>>(), ["home", "work", "near", "far"]);
        assert_eq!((list[0].signal, list[0].known, list[0].connected), (60, true, true));
    }

    #[test]
    fn a_network_keeps_its_place_while_its_signal_wavers() {
        let order = |signals: [u32; 3]| {
            let n = |ssid: &str, signal| Network { ssid: ssid.into(), signal, ..Default::default() };
            let list = tidy(vec![n("a", signals[0]), n("b", signals[1]), n("c", signals[2])]);
            list.iter().map(|n| n.ssid.clone()).collect::<String>()
        };
        assert_eq!(order([80, 90, 40]), "abc");
        assert_eq!(order([90, 80, 45]), "abc");
        assert_eq!(order([20, 80, 45]), "bca");
    }

    #[test]
    fn a_hidden_network_is_no_row_but_noticed() {
        let n = |ssid: &str, key| Network { ssid: ssid.into(), key, ..Default::default() };
        let wpa = Key::Password("WPA2PSK", "AES");
        let all = [n("home", Key::Other), n("", wpa)];
        assert_eq!(hidden(&all), Some(wpa));
        assert_eq!((hidden(&all[..1]), tidy(all.to_vec()).len()), (None, 1));
    }

    #[test]
    fn a_missing_internet_is_only_told_once_it_lasts() {
        use NetworkConnectivityLevel as L;
        let (now, later) = (Duration::ZERO, Duration::from_secs(5));
        assert_eq!(internet(L::InternetAccess, now), Some(Internet::Yes));
        assert_eq!(internet(L::ConstrainedInternetAccess, now), Some(Internet::SignIn));
        // (right after joining Windows does not know yet)
        assert_eq!((internet(L::LocalAccess, now), internet(L::None, now)), (None, None));
        assert_eq!((internet(L::LocalAccess, later), internet(L::None, later)), (Some(Internet::No), Some(Internet::No)));
    }

    #[test]
    fn the_band_comes_from_the_frequency() {
        assert_eq!([2_412_000, 2_484_000, 5_180_000, 5_885_000, 5_935_000, 7_115_000].map(band), ["2.4 GHz", "2.4 GHz", "5 GHz", "5 GHz", "6 GHz", "6 GHz"]);
    }

    #[test]
    fn a_click_does_not_wait_for_what_is_being_read() {
        let (tx, rx) = channel();
        let (nudge, nudged) = channel();
        let hands = hands(nudge, move |d| {
            let _ = tx.send(d.clone());
        });
        hands.send(Do::Dark(true)).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Do::Dark(true)));
        // then the reader looks at once
        assert_eq!(nudged.recv_timeout(Duration::from_secs(5)), Ok(Do::Look));
        // what was asked for right before the panel closed is still done
        hands.send(Do::Night(true)).unwrap();
        drop(hands);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Do::Night(true)));
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_err());
    }

    #[test]
    fn something_slow_does_not_hold_up_the_rest() {
        let mut a = Aside::default();
        let slow = || {
            std::thread::sleep(Duration::from_millis(400));
            7
        };
        let t = Instant::now();
        assert_eq!(a.get(Duration::from_millis(50), slow), None);
        // asked again: still the same one, nothing piles up
        assert_eq!(a.get(Duration::ZERO, || 8), None);
        assert!(t.elapsed() < Duration::from_millis(300));
        assert_eq!(a.get(Duration::from_secs(5), || 9), Some(7));
        // one that is quick enough is there at once, and one that failed does not block the next
        assert_eq!(a.get(Duration::from_secs(5), || 10), Some(10));
        assert_eq!(a.get(Duration::from_secs(5), || if true { std::panic::resume_unwind(Box::new(())) } else { 0 }), None);
        assert_eq!(a.get(Duration::from_secs(5), || 11), Some(11));
    }

    #[test]
    fn a_left_device_is_still_in_the_list() {
        let d = |id: &str| crate::bluetooth::Device { id: id.into(), name: id.into(), connected: true, battery: Some(50), kind: crate::bluetooth::Kind::Audio };
        let mut s = State { devices: vec![d("a"), d("b")], ..Default::default() };
        // (whether it can be reached only Windows knows)
        s.apply(&Do::Link("a".into(), true, 1));
        s.apply(&Do::Link("b".into(), false, 2));
        assert_eq!(s.devices.iter().map(|d| d.connected).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn a_forgotten_network_stays_in_the_list_as_a_stranger() {
        let net = |name: &str, connected| Network { ssid: name.into(), profile: name.into(), connected, known: true, auto: Some(true), ..Default::default() };
        let mut s = State { wifi: Some(true), networks: vec![net("home", true), net("work", false)], ..Default::default() };
        s.apply(&Do::Auto("work".into(), false));
        assert_eq!(s.networks.iter().map(|n| n.auto).collect::<Vec<_>>(), [Some(true), Some(false)]);
        s.apply(&Do::Forget("home".into()));
        assert_eq!((s.networks[0].known, s.networks[0].connected, s.networks[0].auto, s.networks[1].known), (false, false, None, true));
        // switching one does not undo what was just done to another
        assert!(!same_switch(&Do::Auto("a".into(), true), &Do::Auto("b".into(), true)));
    }

    /// To read everything takes 100 ms and a good part of a processor: not at each step of a slider,
    /// of which everything is known.
    #[test]
    fn a_dragged_slider_has_nothing_read_again() {
        let (reader, looks) = channel();
        let (did, done) = channel();
        let hands = hands(reader, move |d| drop(did.send(d.clone())));
        for d in [Do::Brightness(10), Do::AppVolume("a".into(), 0.5)] {
            hands.send(d).unwrap();
            done.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        assert_eq!(looks.recv_timeout(Duration::from_millis(60)), Err(RecvTimeoutError::Timeout));
        hands.send(Do::Dark(true)).unwrap();
        assert_eq!(looks.recv_timeout(Duration::from_secs(5)), Ok(Do::Look));
    }

    #[test]
    fn of_a_dragged_slider_only_the_last_place_is_set() {
        let q = [Do::Brightness(10), Do::Brightness(20), Do::Dark(true), Do::Brightness(30), Do::Brightness(40)];
        assert_eq!(latest(q.into_iter()), [Do::Brightness(20), Do::Dark(true), Do::Brightness(40)]);
    }

    #[test]
    fn a_click_shows_at_once_what_it_does() {
        let net = Network { ssid: "home".into(), connected: true, ..Default::default() };
        let mut s = State { wifi: Some(true), networks: vec![net], ..Default::default() };
        s.outputs = ["a", "b"].map(|id| Output { id: id.into(), name: id.into(), current: id == "a" }).to_vec();
        s.sounds = ["x", "y"].map(|exe| AppSound { exe: exe.into(), name: exe.into(), level: 1.0 }).to_vec();
        for d in [Do::Wifi(false), Do::Night(true), Do::Output("b".into()), Do::AppVolume("y".into(), 0.5)] {
            s.apply(&d);
        }
        assert_eq!((s.wifi, s.ssid(), s.night), (Some(false), None, Some(true)));
        assert_eq!(s.outputs.iter().map(|o| o.current).collect::<Vec<_>>(), [false, true]);
        assert_eq!(s.sounds.iter().map(|s| s.level).collect::<Vec<_>>(), [1.0, 0.5]);
    }

    #[test]
    fn a_left_network_is_still_in_the_list() {
        let net = Network { ssid: "home".into(), connected: true, known: true, ..Default::default() };
        let mut s = State { wifi: Some(true), networks: vec![net], ..Default::default() };
        s.apply(&Do::Disconnect);
        assert_eq!((s.wifi, s.ssid(), s.networks.len()), (Some(true), None, 1));
    }

    #[test]
    fn only_the_same_switch_replaces_an_earlier_click() {
        assert!(same_switch(&Do::Wifi(true), &Do::Wifi(false)));
        assert!(!same_switch(&Do::Wifi(true), &Do::Night(true)));
        assert!(!same_switch(&Do::AppVolume("a".into(), 0.1), &Do::AppVolume("b".into(), 0.1)));
    }

    /// By hand: set everything to what it is already, so nothing changes on this PC.
    #[test]
    #[ignore]
    fn probe_setting() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let s = Reader::default().read();
        println!("brightness {:?}", s.brightness.map(|v| set_brightness(v)));
        println!("bluetooth {:?}", s.bluetooth.map(|on| set_radio(RadioKind::Bluetooth, on)));
        println!("quiet {:?}", s.quiet.map(set_quiet));
        println!("night {:?}", s.night.map(set_night_light));
        println!("dark {:?}", set_dark_mode(s.dark));
        println!("output {:?}", s.outputs.iter().find(|o| o.current).map(|o| set_output(&o.id)));
        for a in &s.sounds {
            println!("app volume {:?}", set_app_volume(&a.exe, a.level));
        }
        let after = Reader::default().read();
        assert_eq!((after.brightness, after.bluetooth, after.quiet, after.night, after.dark), (s.brightness, s.bluetooth, s.quiet, s.night, s.dark));
    }

    /// What this process has used of the processor, in ms.
    pub fn cpu_ms() -> f32 {
        let mut t = [FILETIME::default(); 4];
        let [a, b, k, u] = &mut t;
        unsafe { windows::Win32::System::Threading::GetProcessTimes(windows::Win32::System::Threading::GetCurrentProcess(), a, b, k, u) }.unwrap();
        [t[2], t[3]].iter().map(|t| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f32 / 10_000.0).sum()
    }

    /// By hand: how long a click takes to reach the screen's backlight while everything is read.
    /// Sets the brightness it has.
    #[test]
    #[ignore]
    fn latency() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let w = Worker::start(HWND::default(), 0);
        while !w.state().known {
            std::thread::sleep(Duration::from_millis(5));
        }
        let Some(b) = brightness() else { return };
        let c = cpu_ms();
        let mut took = vec![];
        for i in 0..40 {
            DONE.store(false, std::sync::atomic::Ordering::Release);
            let t = Instant::now();
            w.send(Do::Brightness(b));
            while !DONE.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::sleep(Duration::from_micros(300));
            }
            took.push(t.elapsed().as_secs_f32() * 1000.0);
            std::thread::sleep(Duration::from_millis(i * 7 % 60));
        }
        took.sort_by(f32::total_cmp);
        println!("click to backlight: middle {:.1} ms, worst {:.1} ms", took[20], took[39]);
        println!("busy: {:.0} ms of CPU", cpu_ms() - c);
        let c = cpu_ms();
        std::thread::sleep(Duration::from_secs(10));
        println!("open and left alone for 10 s: {:.0} ms of CPU", cpu_ms() - c);
    }

    /// By hand: what this PC says. Prints no names.
    #[test]
    #[ignore]
    fn probe() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let t = Instant::now();
        let mut r = Reader::default();
        let s = r.read();
        println!("first {} ms", t.elapsed().as_millis());
        assert!(t.elapsed() < Duration::from_secs(3));
        let t = Instant::now();
        let s2 = r.read();
        println!("again {} ms, same: {}", t.elapsed().as_millis(), s == s2);
        fn time<T>(what: &str, mut f: impl FnMut() -> T) {
            let _ = f();
            let (t, c) = (Instant::now(), cpu_ms());
            for _ in 0..10 {
                let _ = f();
            }
            println!("  {what}: {:.1} ms, of which {:.1} ms of our own CPU", t.elapsed().as_secs_f32() * 100.0, (cpu_ms() - c) / 10.0);
        }
        time("radio", || radio(RadioKind::WiFi).and_then(|r| r.State().ok()));
        time("networks", || networks(false));
        time("link", link);
        time("level", level);
        println!("  level: {:?}", level());
        time("sign-in", || NetworkInformation::GetInternetConnectionProfile().and_then(|p| p.GetNetworkConnectivityLevel()));
        time("airplane", airplane);
        time("brightness", brightness);
        time("night", night_light);
        time("quiet", quiet);
        time("outputs", outputs);
        time("sounds", sounds);
        time("media", || r.media());
        println!("wifi {:?}, {} networks, connected {}, known {}", s.wifi, s.networks.len(), s.ssid().is_some(), s.networks.iter().filter(|n| n.known).count());
        println!("bluetooth {:?} airplane {:?} brightness {:?} dark {} night {:?} quiet {:?}", s.bluetooth, s.airplane, s.brightness, s.dark, s.night, s.quiet);
        println!("media {:?}", s.media.as_ref().map(|m| (m.playing, m.can_prev, m.can_next, m.art.as_ref().map(|a| (a.len(), a[..4].to_vec())))));
        println!("apps with sound {}", s.sounds.len());
        println!("outputs {} current {}", s.outputs.len(), s.outputs.iter().filter(|o| o.current).count());
    }
}
