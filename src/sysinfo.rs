//! Battery, volume and network status for the menu bar.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, NO_ERROR};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::*;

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

pub fn format_duration_vi(secs: u32) -> String {
    let mins = secs / 60;
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 && m > 0 {
        format!("{h}g {m}p")
    } else if h > 0 {
        format!("{h} giờ")
    } else {
        format!("{} phút", m.max(1))
    }
}

/// Keep the CoreAudio endpoint cached for 5 minutes (or until a COM call fails) instead of
/// recreating `IMMDeviceEnumerator` every 10s, avoiding CoreAudio handle/thread churn.
const AUDIO_REFRESH_SECS: u64 = 300;
const NET_REFRESH_SECS: u64 = 15;

thread_local! {
    static VOL: RefCell<(Option<IAudioEndpointVolume>, Option<Instant>)> = const { RefCell::new((None, None)) };
    static NET_LAST_TRIGGER: RefCell<Option<Instant>> = const { RefCell::new(None) };
}

static NET_CACHED: AtomicU8 = AtomicU8::new(0);
static NET_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static NET_DIRTY: AtomicBool = AtomicBool::new(true);
static NET_WATCHER_OK: OnceLock<bool> = OnceLock::new();

fn endpoint(force_refresh: bool) -> Option<IAudioEndpointVolume> {
    VOL.with(|v| {
        let mut v = v.borrow_mut();
        let stale = force_refresh || v.1.map(|t| t.elapsed() > Duration::from_secs(AUDIO_REFRESH_SECS)).unwrap_or(true);
        if v.0.is_none() || stale {
            v.0 = unsafe {
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .and_then(|e| e.GetDefaultAudioEndpoint(eRender, eMultimedia))
                    .and_then(|d| d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None))
                    .ok()
            };
            v.1 = Some(Instant::now());
        }
        v.0.clone()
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
}

fn ensure_net_watcher() -> bool {
    *NET_WATCHER_OK.get_or_init(|| unsafe {
        let mut handle = HANDLE::default();
        NotifyIpInterfaceChange(
            AF_UNSPEC,
            Some(on_ip_interface_change),
            None,
            false,
            &mut handle,
        ) == NO_ERROR
    })
}

/// Non-blocking event-driven network check: uses `NotifyIpInterfaceChange` so idle polling spawns
/// zero threads, coalescing interface change bursts into a single off-UI `GetAdaptersAddresses`
/// refresh. Falls back to periodic 15s polling only if OS notification registration fails.
fn network() -> Net {
    let watcher_active = ensure_net_watcher();
    let need_refresh = if watcher_active {
        NET_DIRTY.swap(false, Ordering::AcqRel)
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
        std::thread::spawn(|| {
            let n = unsafe { query_network() };
            NET_CACHED.store(n.to_u8(), Ordering::Relaxed);
            NET_IN_FLIGHT.store(false, Ordering::Release);
        });
    } else if need_refresh && watcher_active {
        // A refresh was already in flight while another interface change arrived; re-run once done.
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
                    71 => return Net::Wifi, // IF_TYPE_IEEE80211
                    6 => best = Net::Ethernet,
                    _ => {}
                }
            }
            p = a.Next;
        }
        return best;
    }
    Net::None
}

pub fn poll() -> Status {
    let volume = endpoint(false)
        .and_then(|ep| read_volume(&ep))
        .or_else(|| endpoint(true).and_then(|ep| read_volume(&ep)));
    let (battery, battery_secs) = battery();
    Status { battery, battery_secs, volume, net: network() }
}

pub fn change_volume(delta: f32) {
    let ep = endpoint(false).or_else(|| endpoint(true));
    if let Some(ep) = ep {
        unsafe {
            if let Ok(v) = ep.GetMasterVolumeLevelScalar() {
                let _ = ep.SetMasterVolumeLevelScalar((v + delta).clamp(0.0, 1.0), std::ptr::null());
                if delta > 0.0 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
        }
    }
}
