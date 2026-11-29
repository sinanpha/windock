//! Battery, volume and network status for the menu bar.

use std::cell::RefCell;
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

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Status {
    /// (percent, on AC power)
    pub battery: Option<(u8, bool)>,
    /// (level 0..1, muted)
    pub volume: Option<(f32, bool)>,
    pub net: Net,
}

thread_local! {
    static VOL: RefCell<(Option<IAudioEndpointVolume>, Option<Instant>)> = const { RefCell::new((None, None)) };
    static NET: RefCell<Option<(Instant, Net)>> = const { RefCell::new(None) };
}

fn endpoint() -> Option<IAudioEndpointVolume> {
    VOL.with(|v| {
        let mut v = v.borrow_mut();
        let stale = v.1.map(|t| t.elapsed() > Duration::from_secs(10)).unwrap_or(true);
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

fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    if s.BatteryFlag & 128 != 0 || s.BatteryLifePercent == 255 {
        return None;
    }
    Some((s.BatteryLifePercent.min(100), s.ACLineStatus == 1))
}

fn network() -> Net {
    if let Some((t, n)) = NET.with(|c| *c.borrow()) {
        if t.elapsed() < Duration::from_secs(5) {
            return n;
        }
    }
    let n = unsafe { query_network() };
    NET.with(|c| *c.borrow_mut() = Some((Instant::now(), n)));
    n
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
    let volume = endpoint().and_then(|ep| unsafe {
        let lvl = ep.GetMasterVolumeLevelScalar().ok()?;
        let mute = ep.GetMute().ok()?.as_bool();
        Some((lvl, mute))
    });
    Status { battery: battery(), volume, net: network() }
}

pub fn change_volume(delta: f32) {
    if let Some(ep) = endpoint() {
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
