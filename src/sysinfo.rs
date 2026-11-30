//! Battery, volume and network status for the menu bar.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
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
    /// (level 0..1, muted)
    pub volume: Option<(f32, bool)>,
    pub net: Net,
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

fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    if s.BatteryFlag & 128 != 0 || s.BatteryLifePercent == 255 {
        return None;
    }
    Some((s.BatteryLifePercent.min(100), s.ACLineStatus == 1))
}

/// Non-blocking network check: reads cached state immediately and refreshes `GetAdaptersAddresses`
/// off the UI thread every 15s so the UI thread never stutters on network stack queries.
fn network() -> Net {
    let need_refresh = NET_LAST_TRIGGER.with(|c| {
        let mut t = c.borrow_mut();
        let due = t.map(|prev| prev.elapsed() >= Duration::from_secs(NET_REFRESH_SECS)).unwrap_or(true);
        if due {
            *t = Some(Instant::now());
        }
        due
    });
    if need_refresh && !NET_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| {
            let n = unsafe { query_network() };
            NET_CACHED.store(n.to_u8(), Ordering::Relaxed);
            NET_IN_FLIGHT.store(false, Ordering::Release);
        });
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
    Status { battery: battery(), volume, net: network() }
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
