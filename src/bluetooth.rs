//! The paired Bluetooth devices: what they are, whether they are connected, how full their battery
//! is, and connecting headphones and speakers without a way through Settings.

use windows::core::{Interface, RuntimeType, GUID, HSTRING};
use windows::Devices::Enumeration::*;
use windows::Foundation::IReference;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Kind {
    /// Headphones and speakers: they can be connected from here, everything else comes by itself.
    Audio,
    Phone,
    Computer,
    Keyboard,
    Mouse,
    #[default]
    Other,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Device {
    /// What Windows groups the parts of a device by.
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub battery: Option<u8>,
    pub kind: Kind,
}

/// Paired ones of both kinds of Bluetooth, worded as Windows' own selectors do it: without the last
/// part Windows looks around for 30 s first.
const PAIRED: &str = r#"System.Devices.DevObjectType:=5 AND (System.Devices.Aep.ProtocolId:="{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}" OR System.Devices.Aep.ProtocolId:="{bb7bb05e-5972-42b5-94fc-76eaa7084d49}") AND (System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True OR System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#False)"#;
const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const CONTAINER: &str = "System.Devices.Aep.ContainerId";
const MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const MINOR: &str = "System.Devices.Aep.Bluetooth.Cod.Minor";
const APPEARANCE: &str = "System.Devices.Aep.Bluetooth.Le.Appearance";
const BATTERY: &str = "{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2";
const PKEY_CONTAINER: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c), pid: 2 };

fn value<T: RuntimeType + 'static>(d: &DeviceInformation, name: &str) -> Option<T> {
    d.Properties().ok()?.Lookup(&HSTRING::from(name)).ok()?.cast::<IReference<T>>().ok()?.Value().ok()
}

fn find(query: &str, props: &[&str], kind: DeviceInformationKind) -> windows::core::Result<Vec<DeviceInformation>> {
    let props: windows_collections::IIterable<HSTRING> = props.iter().map(|p| HSTRING::from(*p)).collect::<Vec<_>>().into();
    let all = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(query), &props, kind)?.join()?;
    Ok(all.into_iter().collect())
}

/// From the class a device tells (major, minor), or its appearance if it is a low energy one.
fn kind(class: Option<(u16, u16)>, appearance: Option<u16>) -> Kind {
    match (class, appearance) {
        (Some((4, _)), _) => Kind::Audio,
        (Some((2, _)), _) => Kind::Phone,
        (Some((1, _)), _) => Kind::Computer,
        (Some((5, minor)), _) if minor & 16 != 0 => Kind::Keyboard,
        (Some((5, minor)), _) if minor & 32 != 0 => Kind::Mouse,
        (_, Some(961)) => Kind::Keyboard,
        (_, Some(962)) => Kind::Mouse,
        // (categories have 64 numbers each: phones, computers, audio sinks and what is worn on ears)
        (_, Some(a)) if a / 64 == 1 => Kind::Phone,
        (_, Some(a)) if a / 64 == 2 => Kind::Computer,
        (_, Some(a)) if matches!(a / 64, 0x21 | 0x25) => Kind::Audio,
        _ => Kind::Other,
    }
}

/// None: Windows does not tell.
pub fn devices() -> Option<Vec<Device>> {
    let all = find(PAIRED, &[CONNECTED, CONTAINER, MAJOR, MINOR, APPEARANCE], DeviceInformationKind::AssociationEndpoint).ok()?;
    let found = all.iter().filter(|d| d.Pairing().and_then(|p| p.IsPaired()).unwrap_or(false)).filter_map(|d| {
        Some(Device {
            id: format!("{{{:?}}}", value::<GUID>(d, CONTAINER)?),
            name: d.Name().ok()?.to_string(),
            connected: value(d, CONNECTED).unwrap_or(false),
            battery: None,
            kind: kind(value(d, MAJOR).map(|a| (a, value(d, MINOR).unwrap_or(0))), value(d, APPEARANCE)),
        })
    });
    let mut out = tidy(found.collect());
    out.iter_mut().filter(|d| d.connected).for_each(|d| d.battery = battery(&d.id));
    Some(out)
}

/// One of the parts of a device knows it. (That of a device that is away is an old one.)
fn battery(id: &str) -> Option<u8> {
    let parts = find(&format!("System.Devices.ContainerId:=\"{id}\""), &[BATTERY], DeviceInformationKind::Device).ok()?;
    parts.iter().find_map(|d| value::<u8>(d, BATTERY)).filter(|b| *b <= 100)
}

/// One row per device (some are there once for each kind of Bluetooth), those in use first.
fn tidy(found: Vec<Device>) -> Vec<Device> {
    let mut out: Vec<Device> = vec![];
    for d in found.into_iter().filter(|d| !d.name.trim().is_empty()) {
        match out.iter_mut().find(|o| o.id == d.id) {
            Some(o) => {
                o.connected |= d.connected;
                if o.kind == Kind::Other {
                    o.kind = d.kind;
                }
            }
            None => out.push(d),
        }
    }
    out.sort_by_cached_key(|d| (!d.connected, d.name.to_lowercase()));
    out
}

/// Ask the sound driver to connect a device or to let go of it, as Windows' own buttons do.
/// Whether it is there shows a moment later. None: nothing could be asked.
pub fn link(id: &str, on: bool) -> Option<()> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let all = en.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0)).ok()?;
        let mut asked = None;
        for i in 0..all.GetCount().ok()? {
            let Ok(end) = all.Item(i) else { continue };
            if container(&end).is_some_and(|c| c.eq_ignore_ascii_case(id)) && ask(&en, &end, on).is_ok() {
                asked = Some(());
            }
        }
        asked
    }
}

unsafe fn container(end: &IMMDevice) -> Option<String> {
    let v = end.OpenPropertyStore(STGM_READ).ok()?.GetValue(&PKEY_CONTAINER).ok()?;
    let p = PropVariantToStringAlloc(&v).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

unsafe fn ask(en: &IMMDeviceEnumerator, end: &IMMDevice, on: bool) -> windows::core::Result<()> {
    let p = end.Activate::<IDeviceTopology>(CLSCTX_ALL, None)?.GetConnector(0)?.GetDeviceIdConnectedTo()?;
    let filter = en.GetDevice(p);
    CoTaskMemFree(Some(p.0 as *const _));
    let control: IKsControl = filter?.Activate(CLSCTX_ALL, None)?;
    let what = if on { KSPROPERTY_ONESHOT_RECONNECT } else { KSPROPERTY_ONESHOT_DISCONNECT };
    let mut q = KSIDENTIFIER::default();
    q.Anonymous.Anonymous = KSIDENTIFIER_0_0 { Set: KSPROPSETID_BtAudio, Id: what.0 as u32, Flags: KSPROPERTY_TYPE_GET };
    let mut n = 0;
    control.KsProperty(&q, std::mem::size_of_val(&q) as u32, std::ptr::null_mut(), 0, &mut n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_shows_what_it_is() {
        // headphones, a phone, a laptop, a classic keyboard and mouse
        assert_eq!([(4, 6), (2, 3), (1, 3), (5, 16), (5, 32)].map(|(a, b)| kind(Some((a, b)), None)), [Kind::Audio, Kind::Phone, Kind::Computer, Kind::Keyboard, Kind::Mouse]);
        // the low energy ones say it another way
        assert_eq!([961, 962, 0x941, 64, 640].map(|a| kind(None, Some(a))), [Kind::Keyboard, Kind::Mouse, Kind::Audio, Kind::Phone, Kind::Other]);
        assert_eq!(kind(None, None), Kind::Other);
    }

    #[test]
    fn the_paired_ones_are_asked_for_without_looking_around() {
        // (looking around takes Windows 30 s while Bluetooth is on, and disturbs what is connected)
        assert!(PAIRED.contains("OR System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#False)"));
    }

    #[test]
    fn a_device_is_listed_once_and_those_in_use_first() {
        let d = |id: &str, name: &str, connected, kind| Device { id: id.into(), name: name.into(), connected, battery: None, kind };
        // (a headset that speaks both kinds of Bluetooth is there twice)
        let list = tidy(vec![d("1", "Zed", false, Kind::Other), d("2", "Beats", false, Kind::Audio), d("1", "Zed", true, Kind::Audio), d("3", "", true, Kind::Other), d("4", "alto", false, Kind::Audio)]);
        assert_eq!(list.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Zed", "alto", "Beats"]);
        assert_eq!((list[0].connected, list[0].kind), (true, Kind::Audio));
    }
    /// By hand: what this PC has. Prints no names, connects nothing.
    #[test]
    #[ignore]
    fn probe() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let all = devices().unwrap();
            assert!(t.elapsed().as_millis() < 1500, "it looks around");
            println!("{} ms: {:?}", t.elapsed().as_millis(), all.iter().map(|d| (d.kind, d.connected, d.battery)).collect::<Vec<_>>());
        }
        // whether the sound driver would take the question
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let ends = en.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATEMASK_ALL)).unwrap();
            let all = devices().unwrap();
            for i in 0..ends.GetCount().unwrap() {
                let end = ends.Item(i).unwrap();
                let ours = container(&end).and_then(|c| all.iter().position(|d| d.id.eq_ignore_ascii_case(&c)));
                let filter = end.Activate::<IDeviceTopology>(CLSCTX_ALL, None).and_then(|t| t.GetConnector(0)).and_then(|c| c.GetDeviceIdConnectedTo());
                let control = filter.and_then(|p| en.GetDevice(p)).and_then(|d| d.Activate::<IKsControl>(CLSCTX_ALL, None));
                println!("  end of device {ours:?}, state {:?}, control {:?}", end.GetState().map(|s| s.0), control.map(|_| ()).map_err(|e| e.code()));
            }
        }
    }
}
