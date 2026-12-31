# macOS-style panels: Control Center, Wi-Fi, battery, notifications

Approved by the user on 2026-12-31 ("Làm đi") from a mockup and this description.

## Why
The Menu Bar looks like macOS, but its buttons open Windows' own panels. The user wants the panels
themselves to look like macOS (Tahoe), with everything Windows Quick Settings offers, plus the
Windows notifications, and a switch to go back to Windows' panels.

## What
- Controls button: Control Center, loose glass tiles in a grid of 4 columns: Wi-Fi, Bluetooth, now
  playing, do not disturb, dark mode, night light, airplane mode, live captions, accessibility,
  studio effects, brightness, sound (output device, volume per app), battery, settings.
- Wi-Fi icon and battery icon: a small panel each (networks / charge and time left).
- Clock: notifications grouped by app (open the app, clear one, clear all) above a month calendar.
- Setting "Bảng kiểu macOS" (`mac_panels`, on by default) in Settings > Menu bar and in the bar's
  right-click menu. Off: exactly as before.

## Limits told to the user
- Another app cannot press the buttons inside a notification: a click opens the app.
- Studio effects and accessibility open Windows' pages; pairing a new Bluetooth device opens Windows' wizard.
- Airplane mode, night light and do not disturb have no official API. What does not work reliably
  opens Windows' page instead.
- The glass blurs a picture of what is behind, taken when the panel opens.

## Approaches
1. Own layered window with a blurred snapshot (chosen): loose tiles as on macOS Tahoe.
2. One DWM Acrylic window: live blur, but a single panel, as macOS looked before Tahoe.
3. Windows.UI.Composition backdrop brushes: live and loose, but a second renderer in the app.

## Parts
- `controls.rs`: reads and changes Windows' state on a worker thread that lives while a panel is open.
- `glass.rs`: the snapshot, the blur, and drawing a tile.
- `panel.rs`: the window, layout, input. One panel at a time.
- `notices.rs`: Windows' notifications, only in memory, never logged.

## Order
Control Center with the Wi-Fi and battery panels first, then notifications.
