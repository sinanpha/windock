# Fluent Windows 11 Context Menu Implementation Plan

**Goal:** Build `src/menu.rs` (custom dark Fluent popup menu with icons, submenus, keyboard nav, and monitor-safe anchoring) and wire it into every WinDock context/dropdown menu.

**Spec:** [docs/superpowers/specs/2026-11-29-fluent-context-menu-design.md](../specs/2026-11-29-fluent-context-menu-design.md)

## Tasks
1. **Task 1 (`src/menu.rs`)**: TDD layout/placement/navigation helpers (`place_popup`, `place_submenu`, `next_selectable`, `has_gutter`), then implement the Fluent dark `tiny-skia` + DWM popup window with submenu support, hover highlights, danger tint, keyboard navigation (`Up`/`Down`/`Right`/`Left`/`Enter`/`Esc`), and clean click-outside dismissal (including clicks on `WS_EX_NOACTIVATE` WinDock bars).
2. **Task 2 (`src/main.rs`, `src/dock.rs`, `src/menubar.rs`, `src/host.rs`, `src/settings.rs`)**: Replace all `CreatePopupMenu`/`TrackPopupMenu` calls with `menu::show` using proper `Anchor` coordinates and Segoe Fluent glyphs.
3. **Task 3 (Build & Live Visual Verification)**: `cargo test`, `cargo build --release`, restart WinDock, visually verify right-click menu on Dock icon (Zalo/etc.) via `agent-desktop` screenshot to confirm positioning above Dock and Fluent dark visuals.
