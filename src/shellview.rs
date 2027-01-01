//! Opens the Windows 11 shell flyouts (Quick Settings, Notification Center) the way the taskbar
//! does: through the WindowsUdk `ShellViewCoordinator`, flagged as mouse-invoked. Win+A / Win+N
//! count as keyboard invocations and make XAML draw a focus rectangle on the first control.
//! The API is undocumented, so every step is checked and callers fall back to the hotkey.

use core::ffi::c_void;
use std::ptr::null_mut;
use windows::core::{IUnknown, Interface, GUID, HRESULT, HSTRING};
use windows::Win32::System::WinRT::{RoActivateInstance, RoGetActivationFactory};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_LWIN};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GetForegroundWindow, GetWindowThreadProcessId, ASFW_ANY};

const IID_COORDINATOR_FACTORY: GUID = GUID::from_u128(0xbb8446e1_05d0_5510_80dd_96e9ebd9e006);
const IID_COORDINATOR: GUID = GUID::from_u128(0xbc6fd3a4_3561_5629_abdd_170ab289ef2f);
const IID_SHOW_OPTIONS: GUID = GUID::from_u128(0x8f3c6994_b3e4_52a3_975c_af266b6c6d8a);
const IID_SHOW_OPTIONS3: GUID = GUID::from_u128(0x8f7addf0_77e6_5a32_a9ce_e8d9905aafd0);

/// `WindowsUdk.UI.Shell.ShellView` values.
pub const ACTION_CENTER: i32 = 0;
pub const CONTROL_CENTER: i32 = 6;
/// `WindowsUdk.UI.Shell.InputDeviceKind::Mouse`.
const INPUT_MOUSE: i32 = 2;

// Vtable slots, counted after IUnknown (3) + IInspectable (3).
const SLOT_FACTORY_CREATE: usize = 6; // IShellViewCoordinatorFactory::CreateInstance
const SLOT_OPTIONS_SET_INPUT_KIND: usize = 13; // IShowShellViewOptions::put_InputDeviceKind
const SLOT_COORDINATOR_TRY_SHOW: usize = 11; // IShellViewCoordinator::TryShowAsync
const SLOT_OPTIONS3_SET_TRANSFER_FG: usize = 7; // IShowShellViewOptions3::put_TransferForegroundRights

type CreateFn = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT;
type SetI32Fn = unsafe extern "system" fn(*mut c_void, i32) -> HRESULT;
type SetBoolFn = unsafe extern "system" fn(*mut c_void, bool) -> HRESULT;
type TryShowFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;

unsafe fn slot<F: Copy>(this: *mut c_void, index: usize) -> F {
    let vtable = *(this as *const *const usize);
    std::mem::transmute_copy(&*vtable.add(index))
}

unsafe fn query(unknown: &IUnknown, iid: &GUID) -> Option<IUnknown> {
    let mut p = null_mut();
    if unknown.query(iid, &mut p).is_ok() && !p.is_null() {
        Some(IUnknown::from_raw(p))
    } else {
        None
    }
}

/// Click on a menu-bar item that owns `view`: opens it, or closes it when it is the flyout
/// already in front. `hotkey` is the Win+<key> shortcut for the same flyout, used to close it
/// (closing draws no focus rectangle) and as the fallback when the shell API is missing.
pub fn toggle(view: i32, hotkey: VIRTUAL_KEY) {
    if front_view() == Some(view) || unsafe { try_show(view).is_none() } {
        crate::util::send_keys(&[VK_LWIN, hotkey]);
    }
}

thread_local! {
    /// Coordinator and pending show operation of the last request (see `try_show`).
    static KEEP_ALIVE: std::cell::RefCell<Option<(IUnknown, Option<IUnknown>)>> = const { std::cell::RefCell::new(None) };
}

/// Which flyout holds the foreground (they take it while open): Quick Settings lives in
/// ShellHost.exe, Notification Center in ShellExperienceHost.exe.
pub fn front_view() -> Option<i32> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        let exe = crate::apps::exe_for_pid(pid);
        let name = exe.rsplit('\\').next().unwrap_or("");
        if name.eq_ignore_ascii_case("ShellHost.exe") {
            Some(CONTROL_CENTER)
        } else if name.eq_ignore_ascii_case("ShellExperienceHost.exe") {
            Some(ACTION_CENTER)
        } else {
            None
        }
    }
}

unsafe fn try_show(view: i32) -> Option<()> {
    let factory: IUnknown = RoGetActivationFactory(&HSTRING::from("WindowsUdk.UI.Shell.ShellViewCoordinator")).ok()?;
    let factory = query(&factory, &IID_COORDINATOR_FACTORY)?;
    let mut raw = null_mut();
    slot::<CreateFn>(factory.as_raw(), SLOT_FACTORY_CREATE)(factory.as_raw(), view, &mut raw).ok().ok()?;
    if raw.is_null() {
        return None;
    }
    let coordinator = query(&IUnknown::from_raw(raw), &IID_COORDINATOR)?;

    let options = RoActivateInstance(&HSTRING::from("WindowsUdk.UI.Shell.ShowShellViewOptions")).ok()?;
    let options = query(&options.cast::<IUnknown>().ok()?, &IID_SHOW_OPTIONS)?;
    slot::<SetI32Fn>(options.as_raw(), SLOT_OPTIONS_SET_INPUT_KIND)(options.as_raw(), INPUT_MOUSE).ok().ok()?;

    // Let the flyout take the foreground (Glasspier got the click, so it may hand that on); without
    // it the flyout neither light-dismisses on an outside click nor counts as "in front".
    if let Some(o3) = query(&options, &IID_SHOW_OPTIONS3) {
        let _ = slot::<SetBoolFn>(o3.as_raw(), SLOT_OPTIONS3_SET_TRANSFER_FG)(o3.as_raw(), true);
    }
    let _ = AllowSetForegroundWindow(ASFW_ANY);

    let mut op = null_mut();
    slot::<TryShowFn>(coordinator.as_raw(), SLOT_COORDINATOR_TRY_SHOW)(coordinator.as_raw(), options.as_raw(), &mut op)
        .ok()
        .ok()?;
    // Keep the coordinator and the pending IAsyncOperation<bool> alive until the next click:
    // releasing them right away can cancel the request before the shell acts on it.
    let op = (!op.is_null()).then(|| IUnknown::from_raw(op));
    KEEP_ALIVE.with(|k| *k.borrow_mut() = Some((coordinator, op)));
    Some(())
}
