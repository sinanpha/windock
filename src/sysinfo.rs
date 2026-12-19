//! Battery, volume and network status for the menu bar.

use crate::i18n::trf;
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::{implement, PCWSTR};
use windows::Win32::Foundation::{HANDLE, NO_ERROR, PROPERTYKEY};
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl};
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::*;

use crate::util;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Net {
    #[default]
    None,
    Wifi,
    Ethernet,
}

impl Net {
    fn to_u8(self) -> u8 {
        match self {
            Net::None => 0,
            Net::Wifi => 1,
            Net::Ethernet => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Net::Wifi,
            2 => Net::Ethernet,
            _ => Net::None,
        }
    }
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Status {
    /// (percent, on AC power)
    pub battery: Option<(u8, bool)>,
    /// Estimated remaining battery seconds when running on battery power (`None` if AC or unknown).
    pub battery_secs: Option<u32>,
    /// (level 0..1, muted)
    pub volume: Option<(f32, bool)>,
    pub net: Net,
}

pub fn format_duration(secs: u32) -> String {
    let mins = secs / 60;
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 && m > 0 {
        trf("{}g {}p", &[&h, &m])
    } else if h > 0 {
        trf("{} giờ", &[&h])
    } else {
        trf("{} phút", &[&m.max(1)])
    }
}

/// Fallback CoreAudio refresh interval (instant updates arrive via `IMMNotificationClient`).
const AUDIO_REFRESH_SECS: u64 = 300;
const NET_REFRESH_SECS: u64 = 15;
/// Slow-DHCP recovery interval when currently offline (`Net::None`).
const NET_OFFLINE_FALLBACK_SECS: u64 = 30;

#[implement(IMMNotificationClient)]
struct AudioDeviceWatcher;

impl IMMNotificationClient_Impl for AudioDeviceWatcher_Impl {
    fn OnDeviceStateChanged(&self, _pwstrdeviceid: &PCWSTR, _dwnewstate: DEVICE_STATE) -> windows::core::Result<()> {
        AUDIO_DIRTY.store(true, Ordering::Release);
        util::post(&util::MENUBAR_HWND, util::WM_APP_SYSINFO);
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        AUDIO_DIRTY.store(true, Ordering::Release);
        util::post(&util::MENUBAR_HWND, util::WM_APP_SYSINFO);
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender && role == eMultimedia {
            AUDIO_DIRTY.store(true, Ordering::Release);
            util::post(&util::MENUBAR_HWND, util::WM_APP_SYSINFO);
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _pwstrdeviceid: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Volume / mute changes of the default output device, pushed by Windows (volume keys, the
/// mixer, other apps): the Menu bar updates at once and the clock tick needs no COM calls.
#[implement(IAudioEndpointVolumeCallback)]
struct VolumeWatcher;

impl IAudioEndpointVolumeCallback_Impl for VolumeWatcher_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if let Some(d) = unsafe { data.as_ref() } {
            store_volume(d.fMasterVolume, d.bMuted.as_bool());
            util::post(&util::MENUBAR_HWND, util::WM_APP_SYSINFO);
        }
        Ok(())
    }
}

/// Last pushed volume: level as f32 bits, plus mute and "known" flags.
static VOL_LEVEL: AtomicU32 = AtomicU32::new(0);
static VOL_MUTED: AtomicBool = AtomicBool::new(false);
static VOL_KNOWN: AtomicBool = AtomicBool::new(false);

fn store_volume(level: f32, muted: bool) {
    VOL_LEVEL.store(level.to_bits(), Ordering::Relaxed);
    VOL_MUTED.store(muted, Ordering::Relaxed);
    VOL_KNOWN.store(true, Ordering::Release);
}

fn pushed_volume() -> Option<(f32, bool)> {
    VOL_KNOWN
        .load(Ordering::Acquire)
        .then(|| (f32::from_bits(VOL_LEVEL.load(Ordering::Relaxed)), VOL_MUTED.load(Ordering::Relaxed)))
}

struct AudioCache {
    enumerator: Option<IMMDeviceEnumerator>,
    _watcher: Option<IMMNotificationClient>,
    endpoint: Option<IAudioEndpointVolume>,
    /// Registered on `endpoint`; unregistered when the default device changes.
    volume_cb: Option<IAudioEndpointVolumeCallback>,
    checked_at: Option<Instant>,
}

impl Default for AudioCache {
    fn default() -> Self {
        Self { enumerator: None, _watcher: None, endpoint: None, volume_cb: None, checked_at: None }
    }
}

thread_local! {
    static VOL: RefCell<AudioCache> = RefCell::new(AudioCache::default());
    static NET_LAST_TRIGGER: RefCell<Option<Instant>> = const { RefCell::new(None) };
}

static AUDIO_DIRTY: AtomicBool = AtomicBool::new(true);
static NET_CACHED: AtomicU8 = AtomicU8::new(0);
static NET_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static NET_DIRTY: AtomicBool = AtomicBool::new(true);
static NET_WATCHER_OK: OnceLock<bool> = OnceLock::new();

/// Returns `(endpoint, refreshed_now)`. Keeps `IMMDeviceEnumerator` + `IMMNotificationClient`
/// alive on the UI thread so switching headphones / Bluetooth / speakers invalidates immediately.
fn endpoint(force_refresh: bool) -> (Option<IAudioEndpointVolume>, bool) {
    VOL.with(|v| {
        let mut guard = v.borrow_mut();
        let v = &mut *guard;
        let dirty = AUDIO_DIRTY.swap(false, Ordering::AcqRel);
        let expired = v.checked_at.map(|t| t.elapsed() > Duration::from_secs(AUDIO_REFRESH_SECS)).unwrap_or(true);
        if force_refresh || dirty || expired {
            unsafe {
                if v.enumerator.is_none() {
                    if let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                        let client: IMMNotificationClient = AudioDeviceWatcher.into();
                        if en.RegisterEndpointNotificationCallback(&client).is_ok() {
                            v._watcher = Some(client);
                        }
                        v.enumerator = Some(en);
                    }
                }
                if let (Some(ep), Some(cb)) = (v.endpoint.as_ref(), v.volume_cb.take()) {
                    let _ = ep.UnregisterControlChangeNotify(&cb);
                }
                VOL_KNOWN.store(false, Ordering::Release);
                v.endpoint = v
                    .enumerator
                    .as_ref()
                    .and_then(|e| e.GetDefaultAudioEndpoint(eRender, eMultimedia).ok())
                    .and_then(|d| d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok());
                if let Some(ep) = v.endpoint.as_ref() {
                    let cb: IAudioEndpointVolumeCallback = VolumeWatcher.into();
                    if ep.RegisterControlChangeNotify(&cb).is_ok() {
                        v.volume_cb = Some(cb);
                        if let Some((lvl, muted)) = read_volume(ep) {
                            store_volume(lvl, muted);
                        }
                    }
                }
            }
            v.checked_at = Some(Instant::now());
            return (v.endpoint.clone(), true);
        }
        (v.endpoint.clone(), false)
    })
}

fn read_volume(ep: &IAudioEndpointVolume) -> Option<(f32, bool)> {
    unsafe {
        let lvl = ep.GetMasterVolumeLevelScalar().ok()?;
        let mute = ep.GetMute().ok()?.as_bool();
        Some((lvl, mute))
    }
}

fn battery() -> (Option<(u8, bool)>, Option<u32>) {
    let mut s = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut s).is_err() } {
        return (None, None);
    }
    if s.BatteryFlag & 128 != 0 || s.BatteryLifePercent == 255 {
        return (None, None);
    }
    let ac = s.ACLineStatus == 1;
    let secs = (!ac && s.BatteryLifeTime != u32::MAX && s.BatteryLifeTime > 0).then_some(s.BatteryLifeTime);
    (Some((s.BatteryLifePercent.min(100), ac)), secs)
}

unsafe extern "system" fn on_ip_interface_change(
    _ctx: *const c_void,
    _row: *const MIB_IPINTERFACE_ROW,
    _notif: MIB_NOTIFICATION_TYPE,
) {
    // Only mark dirty inside the IP Helper callback (never call IP Helper APIs synchronously
    // here to avoid re-entrancy deadlocks). Coalesced by the UI poll loop.
    NET_DIRTY.store(true, Ordering::Release);
    util::post(&util::MENUBAR_HWND, util::WM_APP_SYSINFO);
}

unsafe extern "system" fn on_route_change(
    _ctx: *const c_void,
    _row: *const MIB_IPFORWARD_ROW2,
    _notif: MIB_NOTIFICATION_TYPE,
) {
    NET_DIRTY.store(true, Ordering::Release);
    util::post(&util::MENUBAR_HWND, util::WM_APP_SYSINFO);
}

fn ensure_net_watcher() -> bool {
    *NET_WATCHER_OK.get_or_init(|| unsafe {
        let mut ip_handle = HANDLE::default();
        let ip_ok = NotifyIpInterfaceChange(
            AF_UNSPEC,
            Some(on_ip_interface_change),
            None,
            false,
            &mut ip_handle,
        ) == NO_ERROR;
        let mut route_handle = HANDLE::default();
        let _ = NotifyRouteChange2(
            AF_UNSPEC,
            Some(on_route_change),
            std::ptr::null(),
            false,
            &mut route_handle,
        );
        ip_ok
    })
}

/// Non-blocking event-driven network check: uses `NotifyIpInterfaceChange` + `NotifyRouteChange2`
/// so idle polling spawns zero threads while connected, pushing Menu Bar updates immediately when
/// the async refresh detects a change.
fn network() -> Net {
    let watcher_active = ensure_net_watcher();
    let cached = Net::from_u8(NET_CACHED.load(Ordering::Relaxed));
    let need_refresh = if watcher_active {
        let dirty = NET_DIRTY.swap(false, Ordering::AcqRel);
        if dirty {
            true
        } else if cached == Net::None {
            NET_LAST_TRIGGER.with(|c| {
                let mut t = c.borrow_mut();
                let due = t.map(|prev| prev.elapsed() >= Duration::from_secs(NET_OFFLINE_FALLBACK_SECS)).unwrap_or(false);
                if due {
                    *t = Some(Instant::now());
                }
                due
            })
        } else {
            false
        }
    } else {
        NET_LAST_TRIGGER.with(|c| {
            let mut t = c.borrow_mut();
            let due = t.map(|prev| prev.elapsed() >= Duration::from_secs(NET_REFRESH_SECS)).unwrap_or(true);
            if due {
                *t = Some(Instant::now());
            }
            due
        })
    };
    if need_refresh && !NET_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        NET_LAST_TRIGGER.with(|c| *c.borrow_mut() = Some(Instant::now()));
        std::thread::spawn(|| {
            let n = unsafe { query_network() };
            let prev = NET_CACHED.swap(n.to_u8(), Ordering::Relaxed);
            NET_IN_FLIGHT.store(false, Ordering::Release);
            if prev != n.to_u8() {
                util::post(&util::MENUBAR_HWND, util::WM_APP_SYSINFO);
            }
        });
    } else if need_refresh && watcher_active {
        // A refresh was already in flight while another interface/route change arrived; re-run once done.
        NET_DIRTY.store(true, Ordering::Release);
    }
    Net::from_u8(NET_CACHED.load(Ordering::Relaxed))
}

unsafe fn query_network() -> Net {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = vec![0; size as usize / 8];
    for _ in 0..3 {
        let r = GetAdaptersAddresses(0, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size);
        if r == 111 {
            // ERROR_BUFFER_OVERFLOW
            buf = vec![0; size as usize / 8 + 1];
            continue;
        }
        if r != 0 {
            return Net::None;
        }
        let mut best = Net::None;
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = &*p;
            if a.OperStatus == IfOperStatusUp && !a.FirstGatewayAddress.is_null() {
                match a.IfType {
                    6 => return Net::Ethernet, // IF_TYPE_ETHERNET_CSMACD (preferred when both active)
                    71 => best = Net::Wifi,    // IF_TYPE_IEEE80211
                    _ => {}
                }
            }
            p = a.Next;
        }
        return best;
    }
    Net::None
}

/// Unregister the audio callbacks and release the COM objects while COM and the audio stack are
/// still up (thread-local destructors would only run inside `ExitProcess`).
pub fn shutdown() {
    VOL.with(|v| {
        let Ok(mut c) = v.try_borrow_mut() else { return };
        unsafe {
            if let (Some(ep), Some(cb)) = (c.endpoint.as_ref(), c.volume_cb.as_ref()) {
                let _ = ep.UnregisterControlChangeNotify(cb);
            }
            if let (Some(en), Some(w)) = (c.enumerator.as_ref(), c._watcher.as_ref()) {
                let _ = en.UnregisterEndpointNotificationCallback(w);
            }
        }
        *c = AudioCache::default();
    });
}

pub fn poll() -> Status {
    let (ep, refreshed) = endpoint(false);
    let volume = pushed_volume().or_else(|| ep.and_then(|e| read_volume(&e))).or_else(|| {
        if refreshed {
            None
        } else {
            endpoint(true).0.and_then(|e| read_volume(&e))
        }
    });
    let (battery, battery_secs) = battery();
    Status { battery, battery_secs, volume, net: network() }
}

pub fn change_volume(delta: f32) {
    let apply = |ep: &IAudioEndpointVolume| -> bool {
        unsafe {
            let Ok(v) = ep.GetMasterVolumeLevelScalar() else { return false };
            let _ = ep.SetMasterVolumeLevelScalar((v + delta).clamp(0.0, 1.0), std::ptr::null());
            if delta > 0.0 {
                let _ = ep.SetMute(false, std::ptr::null());
            }
            // The change notification arrives later on another thread: record the new level now
            // so the Menu bar and its volume tooltip show it right away.
            if let Some((lvl, muted)) = read_volume(ep) {
                store_volume(lvl, muted);
            }
            true
        }
    };
    let (ep, refreshed) = endpoint(false);
    if let Some(ep) = ep {
        if apply(&ep) {
            return;
        }
    }
    if !refreshed {
        if let (Some(ep), _) = endpoint(true) {
            let _ = apply(&ep);
        }
    }
}
