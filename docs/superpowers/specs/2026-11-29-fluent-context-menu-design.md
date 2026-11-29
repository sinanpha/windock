# Fluent Windows 11 Context Menu Design

**Date:** 2026-11-29  
**Status:** Approved

## Intent & Why
Replace WinDock's classic light-mode Win32 `TrackPopupMenu` context menus (which clash with the dark Dock/Menu Bar, waste left gutter space, lack icons, and overlap the Dock icons by anchoring to `cursor_pos()`) with a unified, modern, compact Windows 11 Fluent dark popup menu (`src/menu.rs`) that anchors cleanly above the Dock and below the Menu Bar.

## Approaches
- **Custom `tiny-skia` + DWM Fluent popup (`src/menu.rs`) — Selected:** Matches `preview.rs` and `settings.rs` (`gfx::style_popup` dark mode, rounded corners, border, `CS_DROPSHADOW`), supports Segoe Fluent icons, compact 30px rows, red danger hover, submenus (Chrome/Edge/Brave profiles), full keyboard navigation, and exact icon/bar anchoring.
- **Undocumented `uxtheme` dark `HMENU` — Rejected:** Retains oversized Win32 padding, lacks clean icon support, and does not solve visual consistency or submenu polish.

## Key Design Points
- Synchronous `menu::show(owner, anchor, items) -> usize` drop-in replacement for `TrackPopupMenu`.
- Smart anchoring:
  - Dock icon / Recycle Bin: `AboveCenter` centered on icon midpoint, `8px` above the Dock panel top, clamped to the monitor.
  - Dock background: `AboveCenter` at cursor X, `8px` above the Dock panel top.
  - Menu Bar: `BelowLeft` at cursor X, `6px` below the Menu Bar bottom.
  - Settings Date/Time dropdown: `BelowLeft` aligned under the clicked control.
  - Standby Explorer tray icon: `AboveCursor` cleanly above the Explorer taskbar.
- Unified across `dock.rs`, `menubar.rs`, `host.rs`, `settings.rs`, and `main.rs` app menu builder.
