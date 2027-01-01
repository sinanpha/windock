<div align="center">

<img src="docs/images/social-preview.png" alt="Glasspier: a Dock and a Menu Bar for Windows 11" width="100%">

# Glasspier: a macOS-style Dock and Menu Bar for Windows 11

**The look of macOS, the workings of Windows.** The taskbar becomes a Dock at the bottom and a Menu Bar at the top, with glass panels for Wi-Fi, Bluetooth, sound and notifications. Start, jump lists, live previews and your tray icons stay as they are.
Free, open source, native Rust, about 20 MB of RAM.

<sub>Called WinDock until version 0.1.7.</sub>

[![Latest release](https://img.shields.io/github/v/release/sinanpha/glasspier?label=download&color=2f81f7)](https://github.com/sinanpha/glasspier/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/sinanpha/glasspier/total?color=2f81f7)](https://github.com/sinanpha/glasspier/releases)
![Windows 11](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)
![Rust](https://img.shields.io/badge/made%20with-Rust-dea584?logo=rust)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
![Languages](https://img.shields.io/badge/UI-English%20·%20Tiếng%20Việt%20·%20中文%20·%20한국어-6e7681)

**[⬇ Download for Windows 11](https://github.com/sinanpha/glasspier/releases/latest)** · [Features](#features) · [Screenshots](#screenshots) · [FAQ](#faq) · [Tiếng Việt](README.vi.md)

</div>

---

![The Glasspier Dock on Windows 11, magnifying the icons under the mouse](docs/images/dock.webp)

**Looks like a Dock, works like the taskbar you know.** Hover over an app for live previews of its windows, right-click for its recent files, and see unread badges and download progress on the icons. Your tray icons are all there too, on the Menu Bar.

<table>
<tr>
<td width="50%"><img src="docs/images/preview.jpg" alt="Live previews of an app's windows over the Dock, as on the Windows 11 taskbar"></td>
<td width="50%"><img src="docs/images/menu.jpg" alt="Recent files in an app's right-click menu, with unread badges and download progress on the Dock"></td>
</tr>
<tr>
<td colspan="2"><img src="docs/images/tray.jpg" alt="System tray icons on Glasspier's Menu Bar with the overflow drawer open, as on the Windows 11 taskbar"></td>
</tr>
<tr>
<td width="50%"><img src="docs/images/controls.jpg" alt="Glasspier's control panel on Windows 11: Wi-Fi, Bluetooth, music, brightness and sound"></td>
<td width="50%"><img src="docs/images/notices.jpg" alt="Windows notifications grouped by app, above a calendar"></td>
</tr>
<tr>
<td><img src="docs/images/wireless.jpg" alt="Joining a Wi-Fi network with its password and connecting Bluetooth headphones"></td>
<td><img src="docs/images/sound.jpg" alt="Volume of each app, sound output and battery time"></td>
</tr>
</table>

## Why Glasspier?

Most "Mac dock for Windows" projects put a picture of macOS over Windows, and leave you to find out what stopped working. Glasspier takes the layout and keeps the rest.

**It is still Windows 11.**
- The **Start button opens the real Windows 11 Start menu** (right-click for Win+X).
- The **panels show the real thing**: your Windows notifications, networks, Bluetooth devices and app volumes. Prefer the Windows ones? One switch, and the same buttons open **Quick Settings** and the **Notification Center** again.
- The **Dock behaves like the Windows 11 taskbar**: click to switch or minimize, live window previews, jump lists, unread badges, progress bars, flashing alerts, one icon per Chrome/Edge profile, drag files onto apps.
- **Every tray icon** keeps working as it does on the taskbar.

**Only the layout changes.** The taskbar is split in two: apps in a Dock at the bottom, and the active window's title, tray icons and clock in a slim Menu Bar at the top. Turn magnification off and the Dock looks like a floating Windows 11 taskbar.

And it stays light:
- **Native and tiny.** Pure Rust on the Win32 API, drawn with tiny-skia and DirectWrite. No WebView, no Electron, no .NET. About a 3 MB download and around 20 MB of RAM while running.
- **Easy to undo.** Pause or quit Glasspier and the original Windows taskbar comes straight back.
- **Four languages.** English, Tiếng Việt, 中文 (简体) and 한국어. English by default; pick another, or *Windows default*, in Settings › Overview › Language.

## Features

### Dock
- **Magnification on hover**, app names, running indicators and a bounce when an app launches. Turn magnification off for a flat, Windows 11-style highlight.
- **Live window previews** (DWM thumbnails) when you hover over a running app. Click one to switch, or middle-click it to close.
- **Drag to reorder.** Drag an icon off the Dock to unpin it; drop an `.exe` or `.lnk` between icons to pin it there.
- **Drop files on an icon** to open them with that app. Hold a file over a running app for a second and its window comes forward, so you can drop images into Photoshop, uploads into Google Drive in your browser, or attachments into Outlook.
- **Unread badges and progress bars** from Zalo, Telegram, Teams, Chrome downloads, file copies and installers (the same `ITaskbarList3` calls the taskbar receives).
- **Jump lists**: recent and frequent files plus app tasks in the right-click menu.
- **One icon per Chrome, Edge or Brave profile**, with its avatar, like the Windows taskbar.
- **Start button** (click for Start, right-click for the Win+X menu), **Show desktop** and **Trash** (Recycle Bin: drop files to delete them, right-click to empty it).

### Menu Bar
- The active app's name and window title, with its window menu.
- **Every system tray icon** (Zalo, Teams, OneDrive, Google Drive, PowerToys…), with an overflow (⌄) drawer. Show, overflow or hide each icon, and drag to reorder.
- Battery with time remaining, Wi-Fi, a controls button (scroll on it to adjust the volume), and a clock with your own date and time formats.
- **macOS-style panels** (on by default; to get the Windows ones back, right-click the bar or Settings > Menu bar): the controls button, Wi-Fi, battery and clock open glass panels right under the bar: Wi-Fi, Bluetooth, now playing, Do Not Disturb, dark mode, night light, airplane mode, brightness, sound per output and app, your Windows notifications and a calendar.

### Windows integration
- **Tabbed File Explorer**: new Explorer windows open as tabs in one window. Hold Shift to open one separately.
- **Multiple monitors**: a Dock and a Menu Bar on every display, each showing the apps on that display (or all apps, if you prefer).
- **Full-screen aware**: both bars step aside for videos, games and presentations, and when the PC is locked.
- **Reserves screen space**, so maximized windows never cover the Dock or the Menu Bar.
- **Start with Windows**, as a standard user or as administrator through Task Scheduler (no UAC prompt), so the tray icons of elevated apps like PowerToys show up too.
- **Survives Explorer restarts** and brings the taskbar back even after a crash (`glasspier.exe --restore-taskbar`).

## Screenshots

![Glasspier on Windows 11: the Dock, the Menu Bar, the control panel and the settings window](docs/images/hero.jpg)

![Glasspier's control panel in English, Vietnamese, Chinese and Korean](docs/images/languages.jpg)

<sub>Drawn by Glasspier's own code with sample data (`docs/images/make`).</sub>

## Download and install

1. Download **`Glasspier-Setup-0.2.0.exe`** from the [latest release](https://github.com/sinanpha/glasspier/releases/latest).
2. Run it. It installs for your account only, with no administrator rights, into `%LOCALAPPDATA%\Programs\Glasspier`.
3. Glasspier starts, hides the Windows taskbar and puts your pinned taskbar apps on the Dock.

Prefer no installer? Download **`Glasspier-0.2.0-portable-x64.zip`**, unzip it anywhere and run `glasspier.exe`.

**Requirements:** Windows 11 (64-bit). Windows 10 is not supported.

To uninstall, use **Settings › Apps › Installed apps › Glasspier**. The taskbar comes back, and you can choose to keep or delete your settings.

## Usage

| Action | Result |
|---|---|
| Click an icon | Open the app, switch to it, or minimize it if it is already in front |
| Middle-click an icon | Open a new window |
| Right-click an icon | Windows, jump list, *Keep in Dock*, run as administrator, quit |
| Right-click the Dock or the Menu Bar | Task Manager, Glasspier settings, restart, pause, quit |
| Scroll on the controls button (two switches) | Change the volume |

### Command line

| Command | What it does |
|---|---|
| `glasspier.exe` | Start Glasspier (if it is already running, open Settings) |
| `glasspier.exe --settings` | Open the settings window |
| `glasspier.exe --keep-taskbar` | Run without hiding the Windows taskbar |
| `glasspier.exe --quit` | Quit the running Glasspier and restore the taskbar |
| `glasspier.exe --restore-taskbar` | Rescue: show the Windows taskbar again |

Settings live in `%APPDATA%\Glasspier\config.toml`. Every change made in the settings window applies at once.

## FAQ

**Is Glasspier a macOS theme for Windows?**
No. It borrows the layout of the Dock, the Menu Bar and its panels, but what is in them is Windows 11: the Start menu, your notifications, networks and devices, jump lists and taskbar behavior. If you want a Mac-like layout without giving up how Windows works, that is what Glasspier is for.

**How do I get a Mac-like dock on Windows 11?**
Install Glasspier. It turns the taskbar into a Dock at the bottom and a Menu Bar at the top, and you can switch it off at any time from its tray icon or with `glasspier.exe --quit`.

**Does Glasspier modify Windows system files?**
No. It only hides the taskbar window and registers its bars as app bars. It saves the taskbar's original state in `%APPDATA%\Glasspier\taskbar_state.txt` and restores it when you pause or quit Glasspier, and even after a crash.

**How do I get the normal taskbar back?**
Right-click the Dock and choose *Pause* or *Quit*. If something goes wrong, run `glasspier.exe --restore-taskbar`.

**Windows SmartScreen warns about the installer. Is it safe?**
The installer is not code-signed yet, so SmartScreen shows "Windows protected your PC" for a new download. Click *More info › Run anyway*. The full source code is in this repository, and you can build the exe yourself (see below).

**I have WinDock. How do I update?**
Glasspier is the new name of WinDock. Run the Glasspier installer: it replaces WinDock and keeps your settings, your pinned apps and how it starts with Windows. (With the zip, quit WinDock first, then run `glasspier.exe`.)

**Is Glasspier free?**
Yes. It is free and open source under the MIT License, with no ads and no telemetry.

**Which languages does Glasspier support?**
English, Vietnamese (Tiếng Việt), Simplified Chinese (中文) and Korean (한국어). English is the default. Change it under **Settings › Overview › Language**, where *Windows default* follows your Windows display language.

**Does it work with several monitors?**
Yes. Each display gets its own Dock and Menu Bar, and they rebuild themselves when you plug a display in or out.

## Build from source

```powershell
git clone https://github.com/sinanpha/glasspier.git
cd glasspier
cargo build --release
.\target\release\glasspier.exe
```

You need the Rust toolchain for `x86_64-pc-windows-msvc`. To build the installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) and run `ISCC.exe installer\glasspier.iss`; the output goes to `target\dist\`.

Debug helpers: set `GLASSPIER_DUMP=<folder>` to save every frame as a PNG, and `GLASSPIER_FAKE_CURSOR=x,y` to fake the pointer position for the Dock.

## How it works

- The Dock and the Menu Bar are layered windows (`WS_EX_LAYERED`) drawn with tiny-skia and shown with `UpdateLayeredWindow`, for per-pixel alpha and click-through transparency.
- Text is drawn with DirectWrite (Segoe UI Variable and Segoe Fluent Icons, with system font fallback for Chinese and Korean).
- Glasspier creates its own `Shell_TrayWnd` to receive `Shell_NotifyIcon` messages and forwards them to Explorer, so tray icons, badges (`SetOverlayIcon`) and progress (`SetProgressValue`) reach both.
- Live previews use `DwmRegisterThumbnail`; the bars register as app bars with `SHAppBarMessage`.

## Contributing

Bug reports, ideas and pull requests are welcome. Please [open an issue](https://github.com/sinanpha/glasspier/issues) first for larger changes. Translations into more languages are especially welcome: every string is in `src/i18n.rs`.

If Glasspier is useful to you, please ⭐ **star the repository**. It helps other people find it.

## License

Glasspier is released under the [MIT License](LICENSE).

<sub>Keywords: Windows 11 taskbar replacement, dock for Windows 11, top menu bar for Windows, macOS-style dock for Windows, Rust Win32 app.</sub>
