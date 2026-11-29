# WinDock Standalone App & Standby Mode Design

**Date:** 2026-11-29  
**Status:** Draft (pending user approval)

## 1. Intent & Why

WinDock currently behaves like a background utility with a single long scrolling settings window (`Cài đặt WinDock`, 680×800px, generic default Windows icon). Users want WinDock to feel and operate like a polished, standalone Windows 11 desktop application:

- Starts active silently by default whenever launched (Dock + Menu Bar on immediately), with prominent 1-click Windows autostart controls right on the Overview tab (leaving Registry/Task Scheduler untouched until the user explicitly chooses a mode, preserving any existing autostart configuration).
- Provides a dedicated, refined desktop app window (proper brand icon, Start Menu discoverability, clean sidebar + tabbed layout) instead of an endless single-column scroll list.
- Lets the user **actively turn WinDock OFF** at any time to immediately return to the default Windows Explorer taskbar, and **turn it back ON** with one click when ready — without killing the control app or hunting for an executable.

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **One-click Active ↔ Standby switching**: Toggling WinDock OFF cleanly tears down Dock, Menu Bar, tray host (`Shell_TrayWnd` interceptor + `TaskbandHWND`), window hooks, and AppBars, restoring the native Windows taskbar immediately; toggling ON brings everything back cleanly without restarting the process.
- **Standby tray icon on native Explorer taskbar**: While WinDock is OFF (standby), WinDock shows its own small icon in the native Windows system tray so closing the WinDock window keeps a lightweight, zero-friction way to reopen or re-enable WinDock.
- **Always ON by default at startup**: Launching WinDock (or booting with Windows) always starts with WinDock active silently (no window popping up unless `--settings` is passed or a second instance is launched).
- **Standalone software identity**: Custom WinDock vector icon embedded into `windock.exe` (Explorer, Task Manager, title bar, tray icon) plus easy creation/updating of a Start Menu shortcut (`WinDock.lnk`).
- **Smart, compact, refined tabbed UI**: Two-column Windows 11 Fluent / macOS System Settings style layout (fixed left sidebar with status badge + 5 focused tabs on the right), clear hover feedback, segmented autostart selector, and resizable window.
- **Zero new heavy runtime dependencies**: Stay pure Rust + `tiny-skia` + `ab_glyph` + Win32 (`windows` crate). Keep `.exe` small (~1.5 MB) and instant to open.

### Non-Goals
- Replacing the Dock or Menu Bar rendering engines or changing their existing features (magnification, DWM previews, OLE file drop, multi-profile Chrome, attention badges/progress).
- Persisting the OFF/standby state across Windows reboots (user explicitly wants WinDock always ON by default, turned OFF actively on demand).
- Adding a WebView2 / Electron / WinUI frontend.
- Adding a Windows installer (MSI/InnoSetup); a Start Menu shortcut pointing to the current `windock.exe` is sufficient.

### Anti-Goals
- Leaving the user without *either* WinDock or the Windows taskbar on crash, toggle failure, or logoff (`WM_ENDSESSION`).
- Leaking `SetWinEventHook` handles, `RegisterShellHookWindow`, AppBar registrations, or `Shell_NotifyIconW` icons across repeated ON ↔ OFF cycles.
- Breaking single-instance `--settings` / `--quit` / `--restart` behavior when WinDock is in standby mode (i.e. when `WinDock.Dock` does not exist).
- Silently downgrading elevation when toggling OFF → ON (staying in the same process preserves the admin token!).

## 3. Constraints

- **Platform**: Windows 11, Per-Monitor DPI Aware V2 (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`), multi-monitor setups with mixed DPI (e.g. 200% + 125%).
- **Elevation / UIPI**: WinDock frequently runs elevated (via Task Scheduler autostart) so it can intercept tray icons of elevated apps like PowerToys.
  - Because OFF ↔ ON happens **inside the same running process**, elevation is preserved automatically with no extra UAC prompts.
  - Any persistent controller window must whitelist cross-integrity messages (`WM_CLOSE`, `WM_APP_SETTINGS`, `TaskbarCreated`) via `elevation::allow_messages`.
- **Single-threaded Win32 UI loop**: All UI windows (`WinDock.Host`, `WinDock.Dock`, `WinDock.MenuBar`, `WinDock.Settings`, `WinDock.Preview`, `WinDock.Tooltip`, fake `Shell_TrayWnd`) run on the main STA/OLE thread.
- **Build environment**: `x86_64-pc-windows-msvc`, offline sandbox compatible (avoid external build-time downloads or new crates unless strictly necessary).

## 4. Approaches Considered

### Runtime ON/OFF Lifecycle
1. **Approach A — Standby Mode + Explorer Tray Icon (Selected)**
   - Toggling OFF stops Dock, Menu Bar, fake `Shell_TrayWnd`, hooks, and AppBars, restores the native Windows taskbar, and registers a single `Shell_NotifyIconW` icon on Explorer's taskbar.
   - Closing the app window while ON hides the window and keeps WinDock running; closing while OFF keeps the lightweight standby tray icon so the user can turn WinDock back ON in 1 click. Exiting completely is an explicit *"Thoát hoàn toàn"* action.
   - *Trade-off*: Adds a small persistent hidden host window (`WinDock.Host`) and lifecycle cleanup/hook-unregistration logic, in exchange for seamless PowerToys/StartAllBack-grade UX and preserved admin elevation across toggles.
2. **Approach B — Toggle OFF = Quit Process**
   - Simpler (no standby state), 0 MB RAM when off, but the window disappears on toggle and re-enabling requires launching from Start Menu again (and re-triggering UAC if not launched via scheduled task). Rejected by user.

### App Window & UI Architecture
1. **Option 1 — Pure Rust `tiny-skia` 2-Column Tabbed App + Embedded Icon (Selected)**
   - Refactors `settings.rs` into a structured 2-column desktop app (sidebar + 5 tabs), adds a custom vector app icon (embedded into `.exe` via `build.rs` and generated as `HICON` at runtime), and adds Start Menu shortcut support.
   - *Trade-off*: Custom painting of controls (sidebar, segmented control, cards, hover states, scrollbar), but keeps ~1.5 MB binary, <50ms open time, zero extra processes, and visual consistency with the rest of WinDock.
2. **Option 2 — Embedded WebView2 (HTML/CSS/JS)**
   - Richer layout primitives out of the box, but spawns `msedgewebview2.exe` (+60–120 MB RAM), slower cold open, and breaks WinDock's core zero-WebView identity. Rejected.
3. **Option 3 — Classic Win32 Controls / WinUI 3**
   - Classic Win32 lacks clean dark-mode styling; WinUI 3 adds heavy packaging/toolchain complexity. Rejected.

## 5. Architecture & Detailed Design

### 5.1 Persistent Controller Window (`src/host.rs`)
Currently, `main.rs` uses `FindWindowW("WinDock.Dock")` for `--quit` and single-instance `--settings`, and `dock.rs` handles `WM_QUERYENDSESSION`/`WM_ENDSESSION`. When WinDock enters Standby mode, `WinDock.Dock` is destroyed.

We introduce a lightweight, always-alive hidden top-level window **`WinDock.Host`** created before Dock/Menu Bar and destroyed only at final process exit:

- **Class name**: `WinDock.Host` (hidden `WS_POPUP`, `WS_EX_TOOLWINDOW`, 0×0).
- **IPC & Single Instance**:
  - `main.rs` `--quit` and second-instance activation locate `WinDock.Host` (falling back to `WinDock.Dock` only for backwards safety) and post `WM_CLOSE` or `WM_APP_SETTINGS`.
  - `elevation::allow_messages(host_hwnd, &[WM_CLOSE, WM_APP_SETTINGS, taskbar_created_msg()])`.
- **Session shutdown**: `WinDock.Host` handles `WM_QUERYENDSESSION` (returns `1`) and `WM_ENDSESSION` (`cleanup()`).
- **Runtime Active / Standby State (`AtomicBool ACTIVE`)**:
  - `host::is_active() -> bool`: `true` when Dock + Menu Bar are active, `false` in Standby.
  - `host::set_active(enable: bool)`:
    - **Transition `true -> false` (Enter Standby)**:
      1. `preview::hide()`, `tooltip::hide()`.
      2. `tray::stop()` (destroys our fake `Shell_TrayWnd` & `TaskbandHWND`, broadcasts `TaskbarCreated` so running apps re-register their tray icons with Explorer's real taskbar!).
      3. `menubar::destroy()` (removes top AppBars, destroys menu bar windows).
      4. `dock::destroy()` (unhooks all `HWINEVENTHOOK`s, deregisters shell hook, revokes OLE drag-drop, removes bottom AppBars, destroys dock windows, resets `DOCK_HWND` to `0`).
      5. Reset `MENUBAR_HWND` to `0`.
      6. `taskbar::restore()` (shows Explorer's taskbar windows and restores original auto-hide state).
      7. Register WinDock's own standby tray icon via `Shell_NotifyIconW(NIM_ADD)` owned by `WinDock.Host`.
      8. Refresh the app window if open (`settings::refresh_lists()`).
    - **Transition `false -> true` (Resume Active)**:
      1. Remove WinDock's standby tray icon via `Shell_NotifyIconW(NIM_DELETE)`.
      2. Reload `cfg = config::load()` (respecting `--keep-taskbar` CLI override if process was started with it).
      3. If `cfg.hide_taskbar`, call `taskbar::hide()`.
      4. `menubar::create(&cfg)` and `dock::create(&cfg)` (AppBars registered before tray interception, same order as `main.rs`).
      5. If `cfg.tray_host`, call `tray::start(&cfg.tray_hidden)`.
      6. Refresh the app window if open (`settings::refresh_lists()`).
  - **Edge case — Explorer restarts during Standby**:
    - `WinDock.Host` listens for `TaskbarCreated` (ignoring when `SELF_BROADCAST` is true). If `!is_active()`, it re-adds its standby tray icon via `Shell_NotifyIconW(NIM_ADD)`.
  - **Edge case — Clean exit (`cleanup()`)**:
    - Always removes the standby tray icon (if present), stops active components if active, restores taskbar if hidden, and destroys `WinDock.Host`.

### 5.2 Standby Tray Icon Behavior
When WinDock is in **Standby** (OFF), `WinDock.Host` registers a `NOTIFYICONDATAW` icon on Windows's native taskbar:
- **Icon**: Custom WinDock 16/32px `HICON` (from `app_icon`).
- **Tooltip**: `"WinDock (Đang tạm tắt — bấm để mở)"`.
- **Left click (`WM_LBUTTONUP`)**: Opens and focuses the WinDock app window (`settings::open()`).
- **Right click (`WM_RBUTTONUP` / `WM_CONTEXTMENU`)**: Native popup menu (with `SetForegroundWindow` + `WM_NULL` pattern):
  - `Mở WinDock` (bold/default item)
  - `Bật lại WinDock`
  - *(separator)*
  - `Thoát hoàn toàn`

### 5.3 Clean Teardown Fixes in Existing Modules
To make repeated ON ↔ OFF toggling leak-free and rock-solid:
- **`dock.rs`**:
  - Store all 5 `HWINEVENTHOOK` handles returned by `install_hooks()` in a `thread_local!` `Vec<HWINEVENTHOOK>` and call `UnhookWinEvent` on every handle inside `dock::destroy()`, then clear the vec.
  - Reset `DOCK_HWND` to `0` and `REFRESH_PENDING` to `false` in `dock::destroy()`.
  - Ensure `preview::hide()` is called in `dock::destroy()`.
- **`menubar.rs`**:
  - Reset `MENUBAR_HWND` to `0` in `menubar::destroy()`.
- **Main process flags (`main.rs` & `elevation.rs`)**:
  - Normal launch / Windows logon launch always starts **Active** (ON).
  - Add an internal `--standby` flag forwarded ONLY by self-restart (`restart()`) and in-app elevation (`relaunch_elevated()`) when currently in Standby, along with `--settings` (if window is open) and `--keep-taskbar` (if originally passed). This ensures clicking *"Chạy lại với quyền quản trị"* or *"Khởi động lại WinDock"* while in Standby keeps Standby active instead of unexpectedly hiding Explorer's taskbar.
  - Store `keep_taskbar` CLI flag in an `AtomicBool` so `host::set_active(true)` honors `--keep-taskbar` consistently.
- **Standalone window visibility on Dock (`apps.rs`)** *(our call)*:
  - Currently `apps::is_app_window` skips every window with `pid == own_pid`. Update it so `WinDock.Settings` **does** appear as a running app icon on the Dock while open (while still excluding `WinDock.Dock`, `WinDock.MenuBar`, `WinDock.Host`, `WinDock.Preview`, `WinDock.Tooltip`, and our fake `Shell_TrayWnd` / `WinDock.Taskband`). That way minimizing the WinDock app window while Active leaves a clickable WinDock icon on the Dock to restore it — just like a real standalone software app.
- **Context menu shortcut (`main.rs`)** *(our call)*:
  - In `append_app_menu` (right-click menu on Dock/Menu bar): rename `"Cài đặt WinDock…"` → `"Mở WinDock…"` and add `"Tạm tắt về Taskbar Windows"` (calls `host::set_active(false)`) right above `"Thoát WinDock"` for quick access without even opening the window.

### 5.4 Custom App Identity & Start Menu Shortcut (`src/app_icon.rs` + `build.rs`)
- **Icon design**: Clean, modern rounded-square macOS/Win11-inspired glyph representing WinDock — dark indigo/slate squircle background with a subtle translucent dock pill at the bottom and crisp blue/cyan app tiles + top menu bar accent line.
- **Single source of truth**:
  - Runtime: `app_icon::render_pixmap(size)` draws the icon using `tiny-skia` (used in the app sidebar header, window `WM_SETICON` `ICON_BIG`/`ICON_SMALL`, and standby tray icon via `CreateIconIndirect`).
  - Executable resource & Start Menu shortcut:
    - Provide a `.ico` asset (multi-size: 16, 32, 48, 256px) generated cleanly and embedded into `windock.exe` via `build.rs` (producing a standard Win32 `.res` file directly in pure Rust — no external `rc.exe` or crates required — and passing `cargo:rustc-link-arg-bins=...` to MSVC linker!).
- **Start Menu Shortcut (`elevation.rs` or `app_icon.rs`)**:
  - Path: `%APPDATA%\Microsoft\Windows\Start Menu\Programs\WinDock.lnk`.
  - Target: current `windock.exe`, Arguments: `--settings` *(Wait — think carefully!)*:
    - If WinDock is **already running** (normal case): running `windock.exe` (even without args!) triggers single-instance detection and opens the WinDock window!
    - If WinDock is **not running**: clicking WinDock in Start Menu starts WinDock normally; passing `--settings` ALSO opens the app window right away so clicking the app in Start Menu always gives immediate visible feedback (never feels like "nothing happened").
    - Let's use `--settings` for the Start Menu shortcut so whether WinDock is already running or stopped, clicking **WinDock** in Start Menu always shows the WinDock window!
  - Expose a helper `start_menu_shortcut_exists()` and `ensure_start_menu_shortcut()` / `remove_start_menu_shortcut()` accessible from the **Tổng quan** tab (and optionally create it automatically on first open if desired — **our call**: provide a clean toggle/button in **Tổng quan** rather than silently dropping shortcuts without user visibility, OR create/update on button click; we'll surface it clearly in **Tổng quan** as a toggle `"Lối tắt trong Start Menu"`!).

### 5.5 Redesigned Desktop App Window (`src/settings.rs`)
#### Window Chrome & Geometry
- **Title**: `"WinDock"` (instead of `"Cài đặt WinDock"`).
- **Window class**: `WinDock.Settings` (kept compatible), styled with `WS_OVERLAPPEDWINDOW` (resizable, with `WM_GETMINMAXINFO` enforcing minimum `720 × 500` logical px).
- **Default size**: `860 × 600` logical px (clamped to work area with margin), centered on primary monitor.
- **DWM styling**: `DWMWA_USE_IMMERSIVE_DARK_MODE = 1`, `DWMWCP_ROUND`, custom window titlebar/caption color (`DWMWA_CAPTION_COLOR = #18181C`) matching the sidebar for a seamless, modern Windows 11 app frame.
- **Icons**: Sets `ICON_BIG` (32×scale) and `ICON_SMALL` (16×scale) via `WM_SETICON` using `app_icon`.
- **Close (`WM_CLOSE`)**: Destroys only the app window; never quits WinDock.

#### Layout & Visual Hierarchy
- **Left Sidebar (`216px` logical width, background `#18181C`, subtle `1px` right divider `#FFFFFF0F`)**:
  - **Brand Header (~88px tall)**:
    - 32px WinDock icon + `"WinDock"` (semibold 16px) + version `"v0.1.0"` (muted 11px).
    - Live status pill underneath:
      - Active: green dot (`#30D158`) + `"Đang hoạt động"` (subtle green-tinted pill).
      - Standby: gray dot (`#8E8E93`) + `"Đang tạm tắt"` (neutral pill).
      - If elevated: compact `"Admin"` chip beside it.
  - **Navigation Tabs** (each 40px tall, 8px horizontal margin, 6px corner radius, 3px left accent bar `#4CC2FF` + `#FFFFFF14` fill when selected, `#FFFFFF0C` fill on hover):
    1. `Tổng quan` (icon `\u{E80F}` Home)
    2. `Dock` (icon `\u{E737}` / `\u{F0E2}` Grid/Dock)
    3. `Menu bar` (icon `\u{E700}` / `\u{E8A1}` Top bar)
    4. `App đã ghim` (icon `\u{E718}` Pin)
    5. `Màn hình` (icon `\u{E7F4}` Monitor)
  - **Sidebar Footer** (pinned to bottom of sidebar, above 14px padding):
    - Subtle compact button: `"Mở file cấu hình"` (`\u{E8A5}` document icon)
    - Subtle compact danger-hover button: `"Thoát hoàn toàn"` (`\u{E7E8}` power icon)

- **Right Content Pane (flexible width, background `#202024`, `24px` horizontal padding, independent vertical scroll + thin overlay scrollbar)**:
  - **Tab Header** (fixed or top of scroll): Large tab title (`20px` semibold) + concise 1-line subtitle (`12.5px` muted).
  - **Tab 1 — `Tổng quan`**:
    - **Hero Master Card** (prominent subtle-accent border when active):
      - Title: `"Chế độ WinDock"`
      - Subtitle:
        - When ON: `"Dock và Menu bar đang bật. Tắt để quay về taskbar Explorer mặc định."`
        - When OFF: `"Đang dùng taskbar Windows mặc định. Gạt bật để dùng lại WinDock."`
      - Right side: prominent pill toggle switch (`Bật` / `Tắt`) wired directly to `host::set_active(!active)`.
    - **Card: Khởi động cùng Windows**:
      - Label: `"Khởi động cùng Windows"` + dynamic subtitle explaining current mode (e.g., `"Tự mở ở quyền quản trị qua Task Scheduler, không hiện UAC"`).
      - **3-segment pill selector**: `[ Tắt ] [ Bình thường ] [ Quản trị ]` — direct 1-click switching (no hidden dropdown!).
    - **Card: Tích hợp Windows**:
      - Row 1: `"Quyền quản trị"` — shows current status; if not elevated, displays button `"Chạy lại với quyền quản trị"`.
      - Row 2: `"Ẩn taskbar gốc của Windows"` — editable toggle (in Standby, saves to `config.toml` for the next time WinDock turns ON and displays a subtle note `"Áp dụng khi bật WinDock"`, without calling `taskbar::hide()` while in Standby).
      - Row 3: `"Giữ chỗ trên màn hình"` — editable toggle (same standby behavior: persists to `config.toml`, takes effect when WinDock is ON).
      - Row 4: `"Lối tắt trong Start Menu"` — toggle creating/removing `%APPDATA%\Microsoft\Windows\Start Menu\Programs\WinDock.lnk`.
    - **Quick Actions Row**: `"Khởi động lại WinDock"` button + `"Mở file cấu hình"` button.
  - **Tab 2 — `Dock`**:
    - Card 1 (*Giao diện*): `Cỡ icon` slider (32–96 px), `Khoảng cách giữa các icon` slider (0–32 px), `Độ đậm nền dock` slider (0–100%).
    - Card 2 (*Thành phần*): `Nút Start` toggle, `Thùng rác` toggle, `Hiện app đang chạy` toggle.
    - Card 3 (*Hiệu ứng & Xem trước*): `Phóng to khi rê chuột` toggle, conditional `Mức phóng to` slider (110%–250%), `Xem trước cửa sổ` toggle.
  - **Tab 3 — `Menu bar`**:
    - Card 1 (*Giao diện & Đồng hồ*): `Chiều cao` slider (22–40 px), `Độ đậm nền` slider (0–100%), `Định dạng ngày` choice, `Định dạng giờ` choice.
    - Card 2 (*Khay hệ thống*): `Icon khay hệ thống` toggle + list of active tray programs (icon + tooltip + exe + toggle) when `tray_host` is enabled & WinDock is active; helpful muted message when `tray_host` is off or WinDock is in Standby.
  - **Tab 4 — `App đã ghim`**:
    - Header shows count (`"App đã ghim (N)"`) + tip about drag-and-drop on the dock.
    - Card list of pinned items: 24px icon, app name, compact path/type subtitle (e.g. `Microsoft Store` / `.lnk` / `.exe`), and hover-styled action buttons: `↑`, `↓`, `Mở vị trí` (when file path exists), `✕` (unpin).
    - Empty state card if no pins exist.
  - **Tab 5 — `Màn hình`**:
    - Card 1 (*Màn hình đang kết nối*): compact list of monitors from `util::monitors()` showing `Màn hình 1 (Chính)` / `Màn hình 2`, resolution (e.g. `2880 × 1800`), and DPI scale (`200%`).
    - Card 2 (*Tuỳ chọn đa màn hình*): `Dock và menu bar trên mọi màn hình` toggle + `Mỗi dock hiện app của mọi màn hình` toggle (with subtle note *"Thay đổi sẽ tự khởi động lại WinDock"*). When only 1 monitor is connected, rows remain visible (so user knows the feature exists) with a muted hint *"Hiện chỉ phát hiện 1 màn hình"*.

#### Interaction Polish
- **Live hover repaint**: `WM_MOUSEMOVE` + `TrackMouseEvent(TME_LEAVE)` updates `hover` state and repaints hover highlights smoothly on sidebar tabs, cards/buttons, segmented buttons, and slider knobs (currently `settings.rs` only changed cursor and did NOT repaint hover states!).
- **Resize handling (`WM_SIZE`)**: Recomputes layout widths/scroll clamp and repaints cleanly on window resize; `WM_GETMINMAXINFO` clamps min size to `720 × 500` logical px.
- **DPI change (`WM_DPICHANGED`)**: Updates `self.scale`, reloads scaled pin icons, rebuilds layout, and resizes to the suggested rect.
- **Keyboard shortcuts (`WM_KEYDOWN`)**:
  - `Esc`: closes the app window (`DestroyWindow`).
  - `1`..`5` (with `Ctrl` or when no modal menu is open): switches tabs directly.
  - `Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End`: scrolls the active tab content.
- **Settings live apply while in Standby**: Changing config sliders/toggles while WinDock is OFF still saves cleanly to `config.toml` so they take effect the moment WinDock is turned back ON (and skips starting `tray::start` or `taskbar::hide` while Standby is active!).

## 6. Decisions Left to the Builder
- Exact RGBA shade refinements for hover/pressed states and subtle divider alphas.
- Whether to split the UI rendering helpers out of `settings.rs` into a companion module (e.g., `src/ui.rs`) to keep each file concise and maintainable.
- Exact geometric curves/colors of the custom WinDock vector icon, as long as it reads crisply at 16px, 32px, and 256px on both light and dark taskbar/Explorer surfaces.
- Unit tests for pure state/logic pieces (`.res`/`.ico` encoder, layout hit-testing, segmented control state, standby config guard).
