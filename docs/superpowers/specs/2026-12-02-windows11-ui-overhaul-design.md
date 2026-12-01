# WinDock Windows 11 UI Overhaul — Task Manager-style App Window, Shell Context Menus, New App Icon

**Date:** 2026-12-02
**Status:** Draft (pending user approval)

## 1. Intent & Why

The user wants WinDock's own UI to look and feel like an inbox Windows 11 app — "đẹp, tinh tế, sang như Win". References supplied: Windows 11 **Task Manager** (for the WinDock app window) and the Windows 11 **desktop right-click menu** (for WinDock's context menus). The app icon should be redone to match.

The current UI already uses Windows 11 tokens (Mica Alt, Acrylic, DirectWrite Segoe UI Variable), but differs in visible details:

| Area | Now | Windows 11 reference |
|---|---|---|
| App window header | Large brand block (36px icon + "WinDock / Đang hoạt động") above the nav | Task Manager: compact title bar (icon + title + centered search), hamburger button above the nav |
| Nav items | Count badges ("17", "2"), 38px rows | No badges, 40px rows, accent pill, collapsible to icons-only |
| Page header | 28px page title + subtitle line | 20px Semibold page title in a command bar with action buttons on the right |
| Lists (pins, tray icons) | One card per item | Task Manager-style table rows |
| Context menu | Light grey (thin Acrylic picks up the wallpaper), 13.5px text, red "Thoát" | Dark #2C2C2C Acrylic, 14px text, no red items |
| App icon | Flat dark square drawn twice (app + build.rs, separate code) | Fluent-style colorful icon, one source |

## 2. Goals, Non-Goals, Anti-Goals

### Goals
- WinDock app window rebuilt in the **Task Manager layout**: custom 48px title bar with centered search, collapsible NavigationView with hamburger, rounded content layer, compact command-bar page headers, Settings-card rows, Task Manager-style tables for lists.
- **Search** across all settings (and pinned apps / tray icons) from the title bar.
- Context menus that read like the Windows 11 shell menu.
- A new **Fluent-style app icon**, rendered from one shared source for the exe resource, Start Menu shortcut, title bar, standby tray icon.
- One shared **theme module** (`src/theme.rs`) holding the Fluent dark tokens and type ramp, used by the app window, context menus, tray overflow drawer, window previews and tooltips so every WinDock surface matches.

### Non-Goals
- Dock and Menu Bar visuals (not part of this request).
- New settings or behaviors (every existing setting and action stays, nothing new except search and collapsing the nav).
- Light theme (WinDock is dark-only today; the user's system is dark).
- WinUI 3 / XAML Islands / WebView.

### Anti-Goals
- Losing or hiding any existing setting, quick action, or the autostart / elevation / standby controls.
- Blurry text or misaligned pixels at 125% / 200% or when moving between monitors with different DPI.
- Regressing responsiveness: render only on change, no animation timers left running, no synchronous `schtasks` on the UI thread.
- Breaking keyboard use (Tab / arrows / Enter / Esc / Ctrl+1..5) or Vietnamese text input in the search box (Unikey and Microsoft Telex IME).
- Breaking window snapping (Snap Layouts flyout on the maximize button), resizing from all edges, or the saved window bounds.

## 3. Constraints
- Pure Rust: `tiny-skia` + `text.rs` (DirectWrite/Direct2D software rasterizer) + `windows` 0.62; builds offline from the existing cargo cache (build-dependencies may add crates already in the cache, e.g. `tiny-skia`).
- Per-Monitor DPI Aware V2; the user runs 200% (primary) and 125% (secondary).
- Mica Alt backdrop on the app window and DWM Acrylic on popups must keep working; solid fallbacks when DWM backdrops are unavailable.
- Elevation: when WinDock runs elevated, the window must still accept the messages it needs (`ChangeWindowMessageFilterEx` already used).

## 4. Approaches

1. **Restyle in place (chosen).** Keep `settings.rs`' data model (Tab / Field / Kind / Act, `build()` rows, `run()` actions) and replace the frame, navigation, header and drawing layer; move tokens into `theme.rs`. Lowest regression risk for a 2.5k-line module that already works; every setting keeps its wiring.
2. **Rewrite with a retained-mode widget layer** (Control trait, layout tree). Cleaner long term but rewrites all 2.5k lines and every interaction at once — high risk for a visual change.
3. **Native controls / XAML Islands.** Rejected: non-goal, adds size and still would not match pixel-for-pixel without WinUI.

The user chose the Task Manager direction; approach 1 is the builder's call.

## 5. Design

### 5.1 Theme (`src/theme.rs`)
Dark Fluent tokens (WinUI 3 dark values), shared by all surfaces:
- Text: Primary `#FFFFFF`, Secondary `rgba(255,255,255,0.786)`, Tertiary `0.544`, Disabled `0.363`.
- Fills: SubtleSecondary (hover) `rgba(255,255,255,0.0605)`, SubtleTertiary (pressed) `0.0419`, Control `0.0605`, ControlSecondary `0.0837`, Card `0.0512`, CardSecondary `0.0326`.
- Strokes: CardStroke `rgba(0,0,0,0.10)` + inner `rgba(255,255,255,0.0698)` look; ControlStroke `0.0698`; Divider `0.0837`; FlyoutStroke `rgba(0,0,0,0.20)`.
- Surfaces: Mica Alt base (transparent over DWM), Layer `#3A3A3A @ 0.30` over Mica (content pane), Flyout tint `#2C2C2C`.
- Accent: live system accent, dark-mode "Light 2" variant for fills (as today).
- Type ramp (Segoe UI Variable): Caption 12, Body 14, BodyStrong 14 Semibold, Subtitle 20 Semibold. Icons: Segoe Fluent Icons 16 (nav, cards, menus), 12 (chevrons).
- Radii: Control 4, Overlay 8. Motion: none beyond hover/pressed states (no timers).

### 5.2 App window frame (Task Manager)
- Custom 48px title bar: the frame is extended into the client area (`WM_NCCALCSIZE` removes the caption, `DwmExtendFrameIntoClientArea`), caption buttons stay **system-drawn** through `DwmDefWindowProc` so they look native and keep the Snap Layouts flyout; `WM_NCHITTEST` returns `HTCAPTION` for the empty title area and resize borders on all edges.
- Title bar contents: app icon 16px at x=16 (vertically centered), "WinDock" Caption 12 at x=48 (dimmed to Tertiary when the window is inactive), centered **search box** (32px tall, max 400px wide, shrinks with the window, never overlaps the caption buttons).
- Mica Alt across title bar and nav; the content pane is a Layer surface starting at the nav's right edge, 48px from the top, with an 8px top-left corner radius and a 1px stroke on its top and left edges (as today, moved down under the title bar).
- Minimum window size so nothing overlaps: 640 × 480 logical. Saved bounds keep working.

### 5.3 Navigation pane
- Hamburger button (40 × 36) at the top of the pane, toggles **expanded (280px)** ↔ **compact (48px, icons only)**. The pane auto-compacts when the window is narrower than 860 logical px; in compact mode hovering an item shows a tooltip with its name.
- Items: Tổng quan, Dock, Menu bar, App đã ghim, Màn hình — 40px rows, 4px side margin, radius 4, Fluent icon 16 at x=16, label Body 14 at x=48. Selected: SubtleSecondary fill + 3 × 16 accent pill at the left edge; hover SubtleSecondary; pressed SubtleTertiary. **No count badges, no brand block.**
- Footer (bottom, after a divider): "Mở file cấu hình", "Thoát WinDock" as the same item style.

### 5.4 Page header (command bar)
- 56px row at the top of the content pane: page title Subtitle 20 Semibold at x=24.
- Right-aligned command buttons (Fluent icon 16 + Body 14 label, 32px tall, transparent until hover), only existing actions: Tổng quan → "Tạm tắt / Bật WinDock", "Khởi động lại"; other pages have none for now.
- The old 28px title + subtitle line is removed; the subtitle text moves into the search index only.

### 5.5 Content
- Section headers BodyStrong 14, 28px above a group, 8px below.
- **Settings cards** (sliders, toggles, choices, info): min height 64 with description / 48 without, padding 16, radius 4, Card fill + CardStroke; Fluent icon 16 at x=16; title Body 14, description Caption 12 Secondary; control right-aligned 16 from the edge; 2px gap between cards in a group.
- Controls match WinUI 3: ToggleSwitch 40 × 20 (off: 1px stroke + 12px knob; on: accent fill + 12px dark knob, 14px on hover) with "Bật / Tắt" Body 14 label 12px to its left; Slider (4px track, 20px thumb ring with 12px accent dot, 14px on hover) with the value Body 14 to its left; ComboBox 32px (Control fill, ControlStroke, chevron E70D 12) opening the Fluent context menu below it; Buttons 32px Control fill.
- **Tables** for lists, Task Manager style: a header row (Caption 12 Secondary column titles, 32px), rows 40px with hover/pressed fills, no card boxes:
  - App đã ghim: icon 16 · Tên · Vị trí (path, Secondary, ellipsized) · row actions (↑ ↓ ✕ as 32px subtle buttons) shown on hover/selection.
  - Icon khay (in Menu bar page): icon 16 · Tên · Tiến trình (exe) · state selector Hiện / Thu gọn / Ẩn (compact segmented control, existing behavior).
- Màn hình page keeps cards (2 monitors + 2 toggles).
- Tổng quan keeps its current content (status, quick actions, autostart selector, elevation, Explorer tabs, desktop preview) restyled with the new tokens and card grid; the two-column layout stays for wide windows.

### 5.6 Search
- Click or **Ctrl+F** focuses the box; typing replaces the page with "Kết quả cho “…”": matching setting cards grouped under their page name (section headers), plus matching pinned apps and tray icons; cards stay fully interactive. Esc clears and returns to the previous page; Enter activates the first result's page.
- Matching is case- and **diacritic-insensitive** over title + description + page name ("man hinh" finds "Màn hình", "phong to" finds "Phóng to").
- Text input: `WM_CHAR` (Unikey sends characters + backspaces), IME composition via default handling producing `WM_CHAR`; caret blinks with a single timer only while focused; Backspace, Delete, Home/End, Ctrl+Backspace, Ctrl+A + typing to replace. No mouse text selection (out of scope).

### 5.7 Context menus (`menu.rs`)
- Surface: DWM Acrylic plus a **#2C2C2C tint layer (~85% opacity)** painted under the items so it reads like the shell menu on any wallpaper; 1px FlyoutStroke border, DWM rounded corners (8) and shadow; solid `#2C2C2C` fallback.
- Metrics (mouse): 4px outer padding; rows 32px with 4px side margin and radius 4; icon 16 at 12px from the row's left edge; label Body 14 at 44px; submenu chevron E974 12px right-aligned; separators 1px Divider spanning the full width with 4px space above and below.
- States: hover SubtleSecondary, pressed SubtleTertiary, disabled text Disabled.
- **No red items**: "danger" entries render like normal items (Windows does not color destructive menu items).
- Window entries at the top of a Dock icon menu show the app's own small icon instead of a generic window glyph when available.
- The same Acrylic tint + border treatment applies to the tray overflow drawer, window previews and tooltips via `theme.rs`.

### 5.8 App icon
- New artwork in the Windows 11 Fluent icon style (colorful, soft gradients, light from the top, subtle depth, no outlines): a rounded-square "desktop" tile with a blue→indigo gradient, a thin menu-bar highlight along the top, and a frosted glass dock pill at the bottom holding four small colorful app tiles; a soft contact shadow under the dock.
- Small sizes (16, 20, 24) use a simplified variant (tile + dock pill + three dots) so it stays crisp; large sizes (32, 48, 256) use the full detail.
- **One source of truth**: the drawing code lives in one file used both by the app (`app_icon.rs`) and by `build.rs` (via `#[path]` include and `tiny-skia` as a build-dependency) for the exe's `.ico` resource (16/20/24/32/48/256). The Start Menu shortcut, title bar, nav (if shown) and standby tray icon all use it.
- The user signs off on rendered previews (256 and 16/32 side by side) before it replaces the current icon.

## 6. Testing
- Unit tests: nav compact threshold and geometry at minimum size; search matching (diacritics, case, multi-word); title-bar hit test map (caption, search box, buttons area left to DWM, resize borders); menu metrics (row heights, no danger color); icon renderer produces non-empty, opaque-enough pixels at every resource size.
- Visual checks: when `WINDOCK_DUMP` is set, the app window and context menu also save their frames to PNG (like the Dock/Menu Bar today), so each page can be reviewed at 200% and 125%.
- Manual: Snap Layouts flyout, resizing, Ctrl+F + Vietnamese typing (Unikey Telex), keyboard navigation, elevated run.

## 7. Calls made by the builder (Claude) — please check
- Approach 1 (restyle in place) rather than a rewrite.
- Caption buttons drawn by the system (DWM), not custom-drawn.
- Nav auto-compacts below 860px; expanded width 280px.
- Search also finds pinned apps and tray icons, not only settings.
- Lists become Task Manager tables; Màn hình stays as cards.
- Danger (red) styling removed from all menus and the app window.
- The same tokens are applied to the tray overflow drawer, window previews and tooltips for consistency.

## 8. Left to the implementation
- Exact pixel tuning against Windows at 125% / 200%.
- Internal code organization inside `settings.rs` (it may be split into `settings/` submodules if that keeps files manageable).
