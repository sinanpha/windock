# WinDock Standalone App & Standby Mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Transform WinDock from a hidden utility with a single scrolling settings dialog into a polished standalone Windows 11 desktop application with custom embedded branding, Start Menu discoverability, instant Active ↔ Standby switching back to the native Windows Explorer taskbar (with an Explorer tray icon during standby), and a refined 2-column 5-tab UI.

**Architecture:** Introduce a persistent hidden `WinDock.Host` controller window (`src/host.rs`) that owns the Active/Standby lifecycle, IPC (`--settings`, `--quit`), shutdown cleanup, and the Explorer standby `Shell_NotifyIconW` icon; generate a custom multi-resolution WinDock icon both at build time (`build.rs` emitting a pure-Rust Win32 `.res`) and at runtime (`src/app_icon.rs`); fix teardown leaks in `dock.rs`/`menubar.rs` and allow `WinDock.Settings` on the Dock in `apps.rs`; and rebuild `src/settings.rs` as a resizable 2-column, 5-tab Fluent-dark `tiny-skia` desktop app.

**Tech Stack:** Rust 2021 (`x86_64-pc-windows-msvc`), `windows 0.62`, `tiny-skia 0.11`, `ab_glyph 0.2`, `serde`/`toml` (zero new external crate dependencies).

**Spec:** [docs/superpowers/specs/2026-11-29-windock-app-redesign-design.md](../specs/2026-11-29-windock-app-redesign-design.md)

## Global Constraints

- Pure Rust + `tiny-skia` + `ab_glyph` + Win32 (`windows 0.62`); **zero** WebView2, Electron, or new external crate dependencies.
- Windows 11 Per-Monitor DPI Aware V2 (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`); all UI sizes scale cleanly across mixed-DPI monitors.
- Elevation/UIPI preservation: Active ↔ Standby toggles stay inside the same process (preserving Admin token); `WinDock.Host` whitelists `WM_CLOSE`, `WM_APP_SETTINGS`, and `TaskbarCreated` via `elevation::allow_messages`.
- Normal launch and Windows logon launch ALWAYS start **Active**; only internal in-app `restart()` / `relaunch_elevated()` forward `--standby` when currently in Standby.
- Never leave the user without either WinDock or the native Windows taskbar on exit, standby transition, or `WM_ENDSESSION`.
- All UI labels and tooltips in natural Vietnamese matching existing WinDock copy.

## Review Focus

1. **Rapid/repeated ON ↔ OFF toggles:** Toggling Standby ON → OFF → ON multiple times must not leak `HWINEVENTHOOK`s, shell hooks, `HICON` handles, or duplicate tray icons on Explorer. Covered by hook cleanup + `next_transition` idempotency tests in Tasks 2 & 3.
2. **Editing settings while in Standby:** Toggling `hide_taskbar`, `tray_host`, or `reserve_space` while WinDock is OFF must persist to `config.toml` WITHOUT prematurely hiding Explorer's taskbar or starting the fake `Shell_TrayWnd`. Covered by `apply_plan` unit test in Task 4.
3. **Single-instance / `--quit` during Standby:** Launching `windock.exe` again (or from the Start Menu shortcut) or running `--quit` while `WinDock.Dock` is destroyed must still reach `WinDock.Host` reliably. Covered by host target resolution in Task 3.
4. **Minimizing or closing the `WinDock` window:** Closing (`WM_CLOSE` / `Esc`) destroys only the app window (never exits WinDock); minimizing while Active shows `WinDock` on the Dock so it can be restored with one click. Covered by `is_allowed_own_class` test in Task 2 and `WM_CLOSE` handling in Task 4.
5. **Small / mixed-DPI / resized windows:** Resizing the app window down to `720×500` logical px or moving across DPI scales must not overflow text, clip the sidebar, or break slider/tab hit-testing. Covered by layout & hit-test bounds tests in Task 4.

---

## File Structure

| File | Responsibility |
|---|---|
| `build.rs` *(Create)* | Generate multi-size WinDock `.ico` (16, 32, 48, 256px) and wrap it in a standard Win32 `.res` file in pure Rust; pass it to the MSVC linker (`cargo:rustc-link-arg-bins`) so `windock.exe` carries an embedded icon resource (ID 1). |
| `src/app_icon.rs` *(Create)* | Runtime `tiny-skia` vector icon renderer (`render_pixmap`), `HICON` creator (`create_hicon` via `CreateIconIndirect`), and Start Menu shortcut manager (`start_menu_shortcut_exists`, `set_start_menu_shortcut`). |
| `src/dock.rs` *(Modify)* | Track and unhook `SetWinEventHook` handles in `dock::destroy()`; hide preview and reset `DOCK_HWND` and `REFRESH_PENDING`. |
| `src/menubar.rs` *(Modify)* | Reset `MENUBAR_HWND` to `0` in `menubar::destroy()`. |
| `src/apps.rs` *(Modify)* | Allow `WinDock.Settings` through `is_app_window` (via pure `is_allowed_own_class`) so the standalone app appears on the Dock when open. |
| `src/util.rs` *(Modify)* | Add `HOST_HWND: AtomicIsize` and `WM_APP_HOST_TRAY: u32 = WM_APP + 8`. |
| `src/elevation.rs` *(Modify)* | Add `build_relaunch_args(standby, settings, keep_taskbar)` and update `relaunch_elevated` to forward flags cleanly. |
| `src/host.rs` *(Create)* | Persistent hidden `WinDock.Host` window owning `is_active()`, `set_active(bool)`, `keep_taskbar()`, `init()`, `shutdown()`, Explorer standby `Shell_NotifyIconW` icon + context menu, and `TaskbarCreated` re-registration. |
| `src/main.rs` *(Modify)* | Parse `--standby`, target `WinDock.Host` (fallback `WinDock.Dock`) for `--quit` and single-instance, delegate lifecycle to `host`, forward flags on `restart()`, add `"Mở WinDock…"` and `"Tạm tắt về Taskbar Windows"` to app menu. |
| `src/gfx.rs` *(Modify)* | Add `style_app_window(hwnd, caption_rgb)` setting dark mode, rounded corners, and `DWMWA_CAPTION_COLOR`. |
| `src/settings.rs` *(Modify)* | Redesigned resizable 2-column 5-tab `"WinDock"` desktop app window with custom icon, live hover highlights, segmented autostart selector, master ON/OFF card, keyboard navigation, and standby-safe config applying. |

---

### Task 1: Custom App Icon, Embedded `.res` Resource, and Start Menu Shortcut

**Files:**
- Create: `build.rs`
- Create: `src/app_icon.rs`
- Modify: `src/main.rs:11-28` (declare `mod app_icon;`)

**Interfaces:**
- Consumes: `crate::config`, `crate::util::wide`
- Produces:
  - `pub fn app_icon::render_pixmap(size: u32) -> tiny_skia::Pixmap`
  - `pub fn app_icon::create_hicon(size: u32) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON>`
  - `pub fn app_icon::start_menu_shortcut_path() -> std::path::PathBuf`
  - `pub fn app_icon::start_menu_shortcut_exists() -> bool`
  - `pub fn app_icon::set_start_menu_shortcut(enable: bool) -> bool`

- [ ] **Step 1: Write failing unit tests in `src/app_icon.rs` and declare `mod app_icon;` in `src/main.rs`**

Add `mod app_icon;` to `src/main.rs` and create `src/app_icon.rs` with stub signatures and these tests:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_non_empty_icon_at_standard_sizes() {
        for sz in [16u32, 32, 64] {
            let pm = render_pixmap(sz);
            assert_eq!(pm.width(), sz);
            assert_eq!(pm.height(), sz);
            let opaque = pm.data().chunks_exact(4).filter(|p| p[3] > 200).count();
            assert!(opaque > (sz * sz / 3) as usize, "size {sz} had too few opaque pixels: {opaque}");
        }
    }

    #[test]
    fn start_menu_path_points_to_windock_lnk() {
        let p = start_menu_shortcut_path();
        assert_eq!(p.file_name().and_then(|s| s.to_str()), Some("WinDock.lnk"));
        assert!(p.to_string_lossy().to_lowercase().contains("start menu\\programs"));
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test app_icon`
Expected: FAIL (panic / `todo!()` or assertion failure on stub `render_pixmap`).

- [ ] **Step 3: Implement `src/app_icon.rs`**

Implement:
- `render_pixmap(size: u32) -> Pixmap`: draws a crisp rounded-square dark indigo/slate badge (`#1E2438`) with subtle light top rim, a top menu-bar accent line, and a bottom translucent glass dock pill holding 3 colorful macOS/Win11-style mini tiles (`#4CC2FF`, `#30D158`, `#FF9F0A`) so it reads cleanly at 16px, 32px, and 64px on both dark and light backgrounds.
- `create_hicon(size: u32) -> Option<HICON>`: renders `render_pixmap(size)`, un-premultiplies to 32-bit BGRA top-down DIB via `CreateDIBSection`, creates a 1-bit monochrome mask via `CreateBitmap(sz, sz, 1, 1, None)`, calls `CreateIconIndirect`, cleans up both `HBITMAP`s, and returns `Some(hicon)`.
- `start_menu_shortcut_path() -> PathBuf`: `%APPDATA%\Microsoft\Windows\Start Menu\Programs\WinDock.lnk`.
- `start_menu_shortcut_exists() -> bool`: `start_menu_shortcut_path().exists()`.
- `set_start_menu_shortcut(enable: bool) -> bool`: if `false`, deletes the `.lnk` (succeeding if absent); if `true`, writes `.lnk` via `IShellLinkW` + `IPersistFile` pointing to `std::env::current_exe()`, arguments `"--settings"`, description `"WinDock"`, icon location `(exe, 0)`.

- [ ] **Step 4: Implement `build.rs` to embed WinDock's icon resource into `windock.exe`**

Write pure-Rust `build.rs` (zero external crates or `rc.exe` needed):
- Renders the same rounded-square WinDock icon design directly as uncompressed 32-bit BGRA BMP-style ICO entries (16×16, 32×32, 48×48, 256×256) — or standard PNG-in-ICO for 256×256 and 32-bit DIB+AND-mask for 16/32/48 — and writes a valid Win32 `.res` file containing `RT_ICON` (IDs 1..4) and `RT_GROUP_ICON` (ID 1) into `$OUT_DIR/windock.res`.
- Emits `println!("cargo:rustc-link-arg-bins={}", res_path.display());` when `CARGO_CFG_TARGET_ENV == "msvc"`.
- Include a small self-verification assertion in `build.rs` checking the 32-byte Win32 `.res` null header and non-zero payload so malformed `.res` fails fast at build time.

- [ ] **Step 5: Run tests and verify build embeds the icon cleanly**

Run: `cargo test app_icon`
Expected: PASS (2 passed, 0 failed), and `build.rs` links `windock.res` with zero linker errors.

- [ ] **Step 6: Commit**

```bash
git add build.rs src/app_icon.rs src/main.rs
git commit -m "feat: add custom WinDock app icon, embedded exe resource, and Start Menu shortcut"
```

---

### Task 2: Clean Teardown & Standalone App Window Visibility on Dock

**Files:**
- Modify: `src/dock.rs:144-153, 1765-1776, 1902-1919`
- Modify: `src/menubar.rs:644-656`
- Modify: `src/apps.rs:64-102, 439-468`

**Interfaces:**
- Consumes: `crate::preview::hide`
- Produces:
  - Leak-free `dock::destroy()` (unhooks all `HWINEVENTHOOK`s, hides preview, resets `DOCK_HWND = 0`, `REFRESH_PENDING = false`)
  - Clean `menubar::destroy()` (resets `MENUBAR_HWND = 0`)
  - `pub(crate) fn apps::is_allowed_own_class(class: &str) -> bool`

- [ ] **Step 1: Write failing unit test in `src/apps.rs`**

Add to `apps::tests`:
```rust
#[test]
fn only_settings_window_is_allowed_as_own_app_window() {
    assert!(is_allowed_own_class("WinDock.Settings"));
    for hidden in [
        "WinDock.Dock",
        "WinDock.MenuBar",
        "WinDock.Host",
        "WinDock.Preview",
        "WinDock.Tooltip",
        "WinDock.Taskband",
        "Shell_TrayWnd",
    ] {
        assert!(!is_allowed_own_class(hidden), "{hidden} must not appear on Dock");
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test only_settings_window_is_allowed_as_own_app_window`
Expected: FAIL (`is_allowed_own_class` not found).

- [ ] **Step 3: Implement `is_allowed_own_class` in `src/apps.rs` and update `is_app_window`**

- Define `pub(crate) fn is_allowed_own_class(class: &str) -> bool { class == "WinDock.Settings" }`.
- In `is_app_window(h, own_pid)`: compute `let cls = class_name(h);` before the `own_pid` check, and replace `if pid == own_pid { return false; }` with `if pid == own_pid && !is_allowed_own_class(&cls) { return false; }`.
- In `apps::icon_source` / `dock.rs` refresh: when `meta.pid == std::process::id()`, `apps::icon_for_window(h)` already fetches `WM_GETICON` (`ICON_BIG`), which will return our crisp WinDock icon once Task 4 sets `WM_SETICON`! Also ensure `apps::launch_for` returns `Some(Launch { path: exe, args: Some("--settings".into()) })` when `meta.pid == std::process::id()` so right-click *Mở cửa sổ mới* / middle-click on the WinDock dock icon opens/focuses WinDock cleanly.

- [ ] **Step 4: Fix teardown in `src/dock.rs` and `src/menubar.rs`**

- In `src/dock.rs`:
  - Add `static HOOKS: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };` inside `thread_local!`.
  - In `install_hooks()`: push every non-invalid `HWINEVENTHOOK` returned by the 5 `SetWinEventHook` calls into `HOOKS`.
  - In `dock::destroy()`:
    - Call `preview::hide()`.
    - Drain `HOOKS` and call `UnhookWinEvent(h)` for each hook.
    - Existing loop removes AppBars, deregisters shell hook on `hub`, unregisters `filedrop`, destroys each dock window.
    - Reset `DOCK_HWND.store(0, Ordering::SeqCst)` and `REFRESH_PENDING.store(false, Ordering::SeqCst)`.
- In `src/menubar.rs`:
  - In `menubar::destroy()`: reset `MENUBAR_HWND.store(0, Ordering::SeqCst)`.

- [ ] **Step 5: Run full unit test suite**

Run: `cargo test`
Expected: PASS (all existing tests + `only_settings_window_is_allowed_as_own_app_window`).

- [ ] **Step 6: Commit**

```bash
git add src/apps.rs src/dock.rs src/menubar.rs
git commit -m "fix: unhook win events cleanly on destroy and show WinDock window on Dock"
```

---

### Task 3: Persistent Host Window, Standby Mode, and Explorer Tray Icon

**Files:**
- Modify: `src/util.rs:14-24`
- Modify: `src/elevation.rs:107-116, 293-304`
- Create: `src/host.rs`
- Modify: `src/main.rs:1-205`

**Interfaces:**
- Consumes: `crate::app_icon::create_hicon`, `crate::config`, `crate::dock`, `crate::elevation`, `crate::menubar`, `crate::preview`, `crate::settings`, `crate::taskbar`, `crate::tooltip`, `crate::tray`, `crate::util`
- Produces:
  - `util::HOST_HWND: AtomicIsize`, `util::WM_APP_HOST_TRAY: u32 = WM_APP + 8`
  - `elevation::build_relaunch_args(standby: bool, settings: bool, keep_taskbar: bool) -> Vec<String>`
  - `elevation::relaunch_elevated_with(standby: bool, settings: bool, keep_taskbar: bool) -> bool`
  - `host::init(keep_taskbar: bool, start_standby: bool)`
  - `host::is_active() -> bool`
  - `host::keep_taskbar() -> bool`
  - `host::set_active(enable: bool)`
  - `host::shutdown()`

- [ ] **Step 1: Write failing unit tests in `src/elevation.rs` and `src/host.rs`**

In `src/elevation.rs` tests:
```rust
#[test]
fn relaunch_args_forward_standby_settings_and_keep_taskbar() {
    assert_eq!(build_relaunch_args(false, false, false), vec!["--restart"]);
    assert_eq!(
        build_relaunch_args(true, true, true),
        vec!["--restart", "--standby", "--settings", "--keep-taskbar"]
    );
}
```
In `src/host.rs` tests:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_is_noop_when_state_matches() {
        assert_eq!(next_transition(true, true), None);
        assert_eq!(next_transition(false, false), None);
        assert_eq!(next_transition(true, false), Some(false));
        assert_eq!(next_transition(false, true), Some(true));
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test relaunch_args_forward_standby_settings_and_keep_taskbar`
Expected: FAIL (`build_relaunch_args` not defined).

- [ ] **Step 3: Update `src/util.rs` and `src/elevation.rs`**

- `src/util.rs`: add `pub const WM_APP_HOST_TRAY: u32 = WM_APP + 8;` and `pub static HOST_HWND: AtomicIsize = AtomicIsize::new(0);`.
- `src/elevation.rs`:
  - Implement `pub fn build_relaunch_args(standby: bool, settings: bool, keep_taskbar: bool) -> Vec<String>` always starting with `"--restart"`, appending `"--standby"`, `"--settings"`, `"--keep-taskbar"` when true.
  - Implement `pub fn relaunch_elevated_with(standby: bool, settings: bool, keep_taskbar: bool) -> bool` joining `build_relaunch_args(...)` with spaces and calling `ShellExecuteW(..., "runas", ...)`.
  - Keep `pub fn relaunch_elevated() -> bool` delegating to `relaunch_elevated_with(!crate::host::is_active(), crate::settings::is_open(), crate::host::keep_taskbar())`.

- [ ] **Step 4: Implement `src/host.rs`**

Create `src/host.rs`:
- `static ACTIVE: AtomicBool` (initially `false`), `static KEEP_TASKBAR: AtomicBool` (initially `false`), `static TRAY_SHOWN: AtomicBool` (initially `false`).
- `thread_local! static TRAY_HICON: Cell<isize>` to track and `DestroyIcon` the standby tray `HICON` cleanly without leaks.
- `fn next_transition(current: bool, enable: bool) -> Option<bool>` returning `(current != enable).then_some(enable)`.
- `pub fn init(keep_taskbar: bool, start_standby: bool)`:
  - Stores `KEEP_TASKBAR`.
  - Registers class `WinDock.Host` with `host_wndproc` and creates hidden `WS_POPUP`, `WS_EX_TOOLWINDOW` 0×0 window; stores handle in `util::HOST_HWND`.
  - Calls `elevation::allow_messages(hwnd, &[WM_CLOSE, util::WM_APP_SETTINGS, crate::taskbar_created_msg()])`.
  - If `start_standby`: sets `ACTIVE = false` and calls `add_standby_tray()`.
  - Else: calls `start_bars()` (sets `ACTIVE = true`, loads `cfg`, respects `keep_taskbar`, hides taskbar if `cfg.hide_taskbar`, calls `menubar::create(&cfg)`, `dock::create(&cfg)`, and `tray::start(&cfg.tray_hidden)` if `cfg.tray_host`).
- `pub fn set_active(enable: bool)`:
  - Guards via `let Some(next) = next_transition(is_active(), enable) else { return };`.
  - If `next == false` (Active → Standby):
    - Sets `ACTIVE = false`.
    - Calls `preview::hide()`, `tooltip::hide()`, `tray::stop()`, `menubar::destroy()`, `dock::destroy()`, `taskbar::restore()`.
    - Calls `add_standby_tray()`.
    - Calls `settings::refresh_lists()`.
  - If `next == true` (Standby → Active):
    - Calls `remove_standby_tray()`.
    - Calls `start_bars()` (sets `ACTIVE = true`, hides taskbar if configured and not `keep_taskbar`, creates menubar + dock, starts tray host if configured).
    - Calls `settings::refresh_lists()`.
- Standby tray icon (`add_standby_tray` / `remove_standby_tray`):
  - Uses `NOTIFYICONDATAW` with `uID = 1`, `uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP`, `uCallbackMessage = util::WM_APP_HOST_TRAY`, `hIcon = app_icon::create_hicon(32)` (destroying any previous icon handle), tip `"WinDock (Đang tạm tắt — bấm để mở)"`.
  - Calls `Shell_NotifyIconW(NIM_ADD, &nid)` / `Shell_NotifyIconW(NIM_DELETE, &nid)`.
- `host_wndproc`:
  - `WM_APP_SETTINGS` → `crate::settings::open()`.
  - `WM_APP_HOST_TRAY`:
    - `WM_LBUTTONUP` / `WM_LBUTTONDBLCLK` → `crate::settings::open()`.
    - `WM_RBUTTONUP` / `WM_CONTEXTMENU` → popup menu (`SetForegroundWindow` + `TrackPopupMenu` + `WM_NULL`):
      - `1`: `"Mở WinDock"` (marked `MF_DEFAULT` via `SetMenuDefaultItem(menu, 1, 0)`) → `settings::open()`
      - `2`: `"Bật lại WinDock"` → `set_active(true)`
      - separator
      - `3`: `"Thoát hoàn toàn"` → `crate::quit()`
  - `WM_QUERYENDSESSION` → `LRESULT(1)`.
  - `WM_ENDSESSION` (`wp.0 != 0`) → `crate::cleanup()`.
  - `WM_CLOSE` → `crate::quit()`.
  - `taskbar_created_msg()` (when `!util::SELF_BROADCAST.load(SeqCst)` and `!is_active()`) → `add_standby_tray()`.
- `pub fn shutdown()`:
  - Calls `remove_standby_tray()`.
  - If `is_active()` (or defensively always): `tray::stop()`, `menubar::destroy()`, `dock::destroy()`, `taskbar::restore()`, `ACTIVE.store(false, SeqCst)`.
  - Destroys `WinDock.Host` window and resets `HOST_HWND` to `0`.

- [ ] **Step 5: Wire `src/host.rs` into `src/main.rs`**

- Declare `mod host;`.
- Add helper `find_running_host() -> Option<HWND>` checking `FindWindowW(w!("WinDock.Host"), None)` then falling back to `FindWindowW(w!("WinDock.Dock"), None)`.
- Use `find_running_host()` for `--quit` (`WM_CLOSE`) and single-instance (`WM_APP_SETTINGS`).
- Parse `let start_standby = args.iter().any(|a| a == "--standby");`.
- Replace direct `taskbar::hide` / `menubar::create` / `dock::create` / `tray::start` in `main()` with `host::init(keep_taskbar, start_standby)`.
- Replace body of `cleanup()` with `host::shutdown()`.
- In `restart()`: record `RESTART_STANDBY = !host::is_active()`, `REOPEN_SETTINGS = settings::is_open()`, and on spawn pass `elevation::build_relaunch_args(...)`.
- In `append_app_menu` / `run_app_menu`:
  - `14`: `"Mở WinDock…"`
  - `16`: `"Tạm tắt về Taskbar Windows"` → `host::set_active(false)`
  - `11`: `"Khởi động lại WinDock"`
  - `15` (if `!is_elevated()`): `"Chạy lại với quyền quản trị"`
  - `12`: `"Thoát hoàn toàn"`

- [ ] **Step 6: Run unit tests**

Run: `cargo test`
Expected: PASS (all tests green including `relaunch_args_forward_standby_settings_and_keep_taskbar` and `transition_is_noop_when_state_matches`).

- [ ] **Step 7: Commit**

```bash
git add src/util.rs src/elevation.rs src/host.rs src/main.rs
git commit -m "feat: add persistent WinDock.Host controller and standby mode with Explorer tray icon"
```

---

### Task 4: Redesigned 2-Column 5-Tab WinDock Desktop App Window

**Files:**
- Modify: `src/gfx.rs:347-360`
- Modify: `src/settings.rs:1-951`

**Interfaces:**
- Consumes: `crate::app_icon::{render_pixmap, create_hicon, start_menu_shortcut_exists, set_start_menu_shortcut}`, `crate::host::{is_active, set_active}`, `crate::elevation::{is_elevated, autostart, set_autostart, relaunch_elevated, Autostart}`, `crate::apps`, `crate::config`, `crate::gfx`, `crate::tray`, `crate::taskbar`, `crate::util`
- Produces:
  - `gfx::style_app_window(hwnd: HWND, caption_rgb: [u8; 3])`
  - `settings::open()`, `settings::refresh_lists()`, `settings::is_open()`

- [ ] **Step 1: Write failing unit tests in `src/settings.rs`**

Add pure logic tests at the bottom of `src/settings.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_apply_never_triggers_live_shell_side_effects() {
        assert!(!should_run_live_side_effects(false));
        assert!(should_run_live_side_effects(true));
    }

    #[test]
    fn tab_navigation_wraps_and_maps_digits() {
        assert_eq!(Tab::from_index(0), Some(Tab::Overview));
        assert_eq!(Tab::from_index(4), Some(Tab::Displays));
        assert_eq!(Tab::from_index(5), None);
    }

    #[test]
    fn content_width_stays_safe_at_minimum_window_size() {
        let (sb_w, cx, cw) = pane_geometry(720.0, 1.0);
        assert!(sb_w >= 200.0 && sb_w <= 230.0);
        assert!(cx >= sb_w);
        assert!(cw >= 440.0);
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test standby_apply_never_triggers_live_shell_side_effects`
Expected: FAIL (`should_run_live_side_effects`, `Tab`, `pane_geometry` not defined).

- [ ] **Step 3: Add `style_app_window` to `src/gfx.rs`**

In `src/gfx.rs`, add:
```rust
pub fn style_app_window(hwnd: HWND, caption_rgb: [u8; 3]) {
    use windows::Win32::Graphics::Dwm::*;
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const _, 4);
        let [r, g, b] = caption_rgb;
        let c: u32 = r as u32 | (g as u32) << 8 | (b as u32) << 16;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &c as *const _ as *const _, 4);
    }
}
```

- [ ] **Step 4: Implement the redesigned 2-column 5-tab app window in `src/settings.rs`**

Implement cleanly with exact spec alignment:
- **Types & pure helpers**:
  - `#[derive(Clone, Copy, PartialEq, Eq, Debug)] enum Tab { Overview, Dock, MenuBar, Pins, Displays }` with `Tab::ALL`, `Tab::from_index(usize)`, `Tab::title()`, `Tab::subtitle()`, `Tab::glyph()`.
  - `fn should_run_live_side_effects(active: bool) -> bool { active }`.
  - `fn pane_geometry(win_w: f32, scale: f32) -> (f32, f32, f32)` returning `(sidebar_w, content_x, content_w)` with `sidebar_w = (216.0 * scale).round()`, `pad = 24.0 * scale`, `content_x = sidebar_w + pad`, `content_w = (win_w - sidebar_w - 2.0 * pad).max(200.0 * scale)`.
- **Window creation & lifecycle**:
  - Title `"WinDock"`, style `WS_OVERLAPPEDWINDOW`, default client size `860 × 600` logical px (clamped to work area), centered on primary monitor.
  - `gfx::style_app_window(hwnd, [24, 24, 28])`.
  - Set `ICON_BIG` (`create_hicon((32.0 * scale) as u32)`) and `ICON_SMALL` (`create_hicon((16.0 * scale) as u32)`) via `SendMessageW(hwnd, WM_SETICON, ...)`, storing handles in `Settings` and destroying them on `WM_DESTROY`.
  - Handle `WM_GETMINMAXINFO` enforcing minimum client size `720 × 500` logical px (adjusted for window frame via `AdjustWindowRectExForDpi`).
  - Handle `WM_SIZE` updating `w`, `h`, rebuilding layout & clamping scroll, repainting.
  - Handle `WM_DPICHANGED` updating `scale`, resizing to suggested rect, reloading icons, rebuilding & repainting.
  - Handle `WM_CLOSE` → `DestroyWindow(hwnd)` only (WinDock keeps running in Active or Standby).
- **Palette & layout**:
  - Sidebar bg `#18181C`, content bg `#202024`, card bg `#2A2A30`, card hover `#32323A`, subtle hairline `#FFFFFF12`, accent `#4CC2FF`, green status `#30D158`, muted status `#8E8E93`, danger hover `#C42B1C`.
  - Fixed left sidebar (`sidebar_w`):
    - Brand header: 32px `app_icon::render_pixmap` + `"WinDock"` bold + `"v0.1.0"` muted + status pill (`● Đang hoạt động` green / `● Đang tạm tắt` muted) + compact `"Admin"` pill when `elevation::is_elevated()`.
    - 5 tab rows (`40px` tall, Fluent icon + title, 3px `#4CC2FF` left indicator when selected, hover fill when hovered).
    - Bottom utility buttons: `"Mở file cấu hình"` (`Act::OpenConfig`) and `"Thoát hoàn toàn"` (`Act::QuitApp`, danger tint on hover).
  - Right scrollable content pane (resets `scroll = 0.0` on tab switch, clips content cleanly to pane rect, thin overlay scrollbar on right edge):
    - **Tab 1 (`Tổng quan`)**:
      - Hero card `"Chế độ WinDock"` with dynamic subtitle + prominent pill switch (`Act::MasterToggle` → `host::set_active(!host::is_active())`).
      - Card `"Khởi động cùng Windows"` with 3-way segmented pill control (`Tắt` | `Bình thường` | `Quản trị`, `Act::SetAutostart(Autostart)`).
      - Card `"Tích hợp Windows"`:
        - `"Quyền quản trị"` (status + button `"Chạy lại với quyền quản trị"` when `!is_elevated()`).
        - `"Ẩn taskbar gốc của Windows"` toggle (with subtitle `"Áp dụng khi bật WinDock"` when `!host::is_active()`).
        - `"Giữ chỗ trên màn hình"` toggle (with subtitle `"Áp dụng khi bật WinDock"` when `!host::is_active()`).
        - `"Lối tắt trong Start Menu"` toggle (`Act::ToggleStartMenu` → `app_icon::set_start_menu_shortcut(!exists)`).
      - Quick actions row: `"Khởi động lại WinDock"` + `"Mở file cấu hình"`.
    - **Tab 2 (`Dock`)**:
      - Grouped cards: *Kích thước & Giao diện* (`Cỡ icon`, `Khoảng cách giữa các icon`, `Độ đậm nền dock`), *Thành phần* (`Nút Start`, `Thùng rác`, `Hiện app đang chạy`), *Hiệu ứng & Xem trước* (`Phóng to khi rê chuột`, conditional `Mức phóng to`, `Xem trước cửa sổ`).
    - **Tab 3 (`Menu bar`)**:
      - Card 1 (*Giao diện & Đồng hồ*): `Chiều cao`, `Độ đậm nền`, `Ngày` choice, `Giờ` choice.
      - Card 2 (*Khay hệ thống*): `Icon khay hệ thống` toggle + detected tray apps list (icon, title, exe, toggle) when active & `tray_host`, or clear muted explanation row when Standby / `tray_host` off.
    - **Tab 4 (`App đã ghim`)**:
      - Header `"App đã ghim (N)"` + drag-and-drop tip.
      - Pinned items list with 24px icon, app name, compact path/type subtitle, and `↑`, `↓`, `Mở vị trí` (when non-`shell:` file exists), `✕` buttons; empty-state card when none.
    - **Tab 5 (`Màn hình`)**:
      - Card 1 (*Màn hình đang kết nối*): rows from `util::monitors()` showing `Màn hình 1 (Chính)` / `Màn hình N`, resolution `W × H`, DPI scale `N%`.
      - Card 2 (*Tuỳ chọn đa màn hình*): `Dock và menu bar trên mọi màn hình` & `Mỗi dock hiện app của mọi màn hình` toggles (with note *"Đổi mục này sẽ tự khởi động lại WinDock"*, plus info hint if only 1 monitor is connected).
- **Interaction & Standby guard**:
  - Separate hit regions for fixed sidebar (`sidebar_hots`, screen/client y) vs scrollable content (`content_hots`, scrolled by `self.scroll`), with `WM_MOUSEMOVE` + `TrackMouseEvent(TME_LEAVE)` repainting hover state whenever `hover` changes.
  - `WM_KEYDOWN`: `VK_ESCAPE` closes window; `1`..`5` with `Ctrl` switches tabs; `Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End` scrolls content pane.
  - In `apply()`: always saves `config.toml` (preserving disk `pinned`). Only runs `tray::start`/`stop`/`set_hidden`, `taskbar::hide`/`restore`, and `WM_APP_RELOAD` when `should_run_live_side_effects(host::is_active())` is `true`!

- [ ] **Step 5: Run full unit test suite**

Run: `cargo test`
Expected: PASS (all unit tests green, zero compiler warnings).

- [ ] **Step 6: Commit**

```bash
git add src/gfx.rs src/settings.rs
git commit -m "feat: redesign WinDock desktop app window with 2-column 5-tab layout"
```

---

### Task 5: Release Build, Live Deployment, and End-to-End Verification via `agent-desktop`

**Files:**
- Verify: `target/release/windock.exe`
- Update: `README.md` (briefly reflect new standalone window & Standby mode if helpful — optional, keep concise)

**Interfaces:**
- Consumes: `agent-desktop` MCP tools (`desktop_launch`, `desktop_screenshot`, `desktop_list_windows`, `desktop_mouse_click`)

- [ ] **Step 1: Run full test suite and release build**

Move running `target\release\windock.exe` aside (`windock.running.exe`), then run:
- `cargo test` → Expected: 100% pass.
- `cargo build --release` → Expected: exit 0, zero warnings.

- [ ] **Step 2: Restart WinDock cleanly and open the redesigned WinDock app window**

Restart via `restart_windock.ps1`, then open WinDock window (`windock.exe --settings`), verify via `desktop_list_windows` that a `"WinDock"` window appears AND verify on screen via `desktop_screenshot` that:
1. Custom WinDock icon appears in title bar, sidebar header, and on the Dock.
2. All 5 tabs (`Tổng quan`, `Dock`, `Menu bar`, `App đã ghim`, `Màn hình`) render cleanly with crisp alignment and zero text clipping.
3. Toggle **Chế độ WinDock → Tắt**: Dock & Menu Bar disappear, native Windows Explorer taskbar returns cleanly, and WinDock standby icon appears in the Explorer tray.
4. Toggle **Chế độ WinDock → Bật**: Standby tray icon disappears, Dock & Menu Bar return cleanly with Admin elevation preserved.

- [ ] **Step 3: Clean up any temporary files and check `git status`**

Run: `git status`
Expected: clean working tree with all commits recorded.
