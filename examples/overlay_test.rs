//! Manual check for Glasspier's badge / attention support.
//! Opens a window, puts an overlay icon (badge) on its taskbar button and flashes it.
//!   cargo run --example overlay_test
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn proc_(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w, l)
}

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: inst, lpszClassName: w!("OverlayTest"), ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("OverlayTest"),
            w!("Overlay test"),
            WS_OVERLAPPEDWINDOW,
            100,
            100,
            400,
            200,
            None,
            None,
            Some(inst),
            None,
        )
        .unwrap();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let tbl: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).unwrap();
        tbl.HrInit().unwrap();
        // let the taskbar(s) create the button first
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let icon = LoadIconW(None, IDI_ERROR).unwrap();
        println!("SetOverlayIcon: {:?}", tbl.SetOverlayIcon(hwnd, icon, w!("3 tin nhắn")));
        // flash after another window is in front
        std::thread::sleep(std::time::Duration::from_millis(500));
        let fw = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            uCount: 0,
            dwTimeout: 0,
        };
        let _ = FlashWindowEx(&fw);
        let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(8);
        // `overlay_test <secs> progress`: also report taskbar progress (normal, paused, error,
        // indeterminate, then a normal bar filling up until the end)
        if std::env::args().nth(2).as_deref() == Some("progress") {
            let pump = |ms: u64| {
                let t = std::time::Instant::now();
                let mut m = MSG::default();
                while t.elapsed().as_millis() < ms as u128 {
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            };
            let _ = tbl.SetProgressState(hwnd, TBPF_NORMAL);
            let _ = tbl.SetProgressValue(hwnd, 30, 100);
            pump(300);
            let _ = tbl.SetProgressValue(hwnd, 3000, 10000);
            pump(300);
            let _ = tbl.SetProgressValue(hwnd, 7, 7);
            pump(300);
            for st in [TBPF_PAUSED, TBPF_ERROR, TBPF_INDETERMINATE, TBPF_NORMAL] {
                let _ = tbl.SetProgressState(hwnd, st);
                pump(300);
            }
            let steps = secs * 10;
            for i in 0..=steps {
                let _ = tbl.SetProgressValue(hwnd, i, steps);
                pump(100);
            }
            let _ = tbl.SetProgressState(hwnd, TBPF_NOPROGRESS);
            let _ = DestroyWindow(hwnd);
            return;
        }
        let start = std::time::Instant::now();
        let mut msg = MSG::default();
        while start.elapsed().as_secs() < secs {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let _ = DestroyWindow(hwnd);
    }
}
