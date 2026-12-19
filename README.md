<div align="center">

<img src="docs/images/social-preview.png" alt="WinDock – a macOS-style Dock and Menu Bar for Windows 11" width="820">

# WinDock: a macOS-style Dock and Menu Bar for Windows 11

**A free, open-source, lightweight taskbar replacement for Windows 11, written in native Rust.**
A magnifying Dock at the bottom, a Menu Bar with your tray icons at the top, live window previews, drag and drop, and about 15 MB of RAM.

[![Latest release](https://img.shields.io/github/v/release/sinanpha/windock?label=download&color=2f81f7)](https://github.com/sinanpha/windock/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/sinanpha/windock/total?color=2f81f7)](https://github.com/sinanpha/windock/releases)
![Windows 11](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)
![Rust](https://img.shields.io/badge/made%20with-Rust-dea584?logo=rust)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
![Languages](https://img.shields.io/badge/UI-English%20·%20Tiếng%20Việt%20·%20中文%20·%20한국어-6e7681)

**[⬇ Download for Windows 11](https://github.com/sinanpha/windock/releases/latest)** · [Features](#features) · [Screenshots](#screenshots) · [FAQ](#faq) · [Tiếng Việt](README.vi.md)

</div>

---

![WinDock on Windows 11: the Dock, the Menu Bar and the settings window](docs/images/hero.png)

## Why WinDock?

Want the **Mac Dock on Windows 11** without a heavy skin or an Electron app? WinDock replaces the Windows taskbar with a **macOS-style Dock** and a **top Menu Bar**, while still behaving like the taskbar you know: badges, progress bars, jump lists, live previews and the system tray all keep working.

- **Native and tiny.** Pure Rust on the Win32 API, drawn with tiny-skia and DirectWrite. No WebView, no Electron, no .NET. About a 3 MB download and around 15 MB of RAM while running.
- **Feels like Windows 11.** Segoe UI Variable, Fluent icons, Mica/Acrylic menus and a Task Manager-style settings window.
- **Easy to undo.** Pause or quit WinDock and the original Windows taskbar comes straight back.
- **Four languages.** English, Tiếng Việt, 中文 (简体) and 한국어. WinDock follows your Windows display language, or you can choose one in Settings.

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
- Volume (scroll to adjust), network, battery with time remaining, and a clock with your own date and time formats.

### Windows integration
- **Tabbed File Explorer**: new Explorer windows open as tabs in one window. Hold Shift to open one separately.
- **Multiple monitors**: a Dock and a Menu Bar on every display, each showing the apps on that display (or all apps, if you prefer).
- **Full-screen aware**: both bars step aside for videos, games and presentations, and when the PC is locked.
- **Reserves screen space**, so maximized windows never cover the Dock or the Menu Bar.
- **Start with Windows**, as a standard user or as administrator through Task Scheduler (no UAC prompt), so the tray icons of elevated apps like PowerToys show up too.
- **Survives Explorer restarts** and brings the taskbar back even after a crash (`windock.exe --restore-taskbar`).

## Screenshots

**The Dock**, with magnification and a label:

![WinDock's macOS-style Dock with magnification on Windows 11](docs/images/dock.png)

**The Menu Bar**, with the system tray, volume, network, battery and clock:

![WinDock's top Menu Bar with system tray icons on Windows 11](docs/images/menubar.png)

**In your language**: English, Tiếng Việt, 中文 and 한국어:

![WinDock settings in English, Vietnamese, Chinese and Korean](docs/images/languages.png)

## Download and install

1. Download **`WinDock-Setup-0.1.0.exe`** from the [latest release](https://github.com/sinanpha/windock/releases/latest).
2. Run it. It installs for your account only, with no administrator rights, into `%LOCALAPPDATA%\Programs\WinDock`.
3. WinDock starts, hides the Windows taskbar and puts your pinned taskbar apps on the Dock.

Prefer no installer? Download **`WinDock-0.1.0-portable-x64.zip`**, unzip it anywhere and run `windock.exe`.

**Requirements:** Windows 11 (64-bit). Windows 10 is not supported.

To uninstall, use **Settings › Apps › Installed apps › WinDock**. The taskbar comes back, and you can choose to keep or delete your settings.

## Usage

| Action | Result |
|---|---|
| Click an icon | Open the app, switch to it, or minimize it if it is already in front |
| Middle-click an icon | Open a new window |
| Right-click an icon | Windows, jump list, *Keep in Dock*, run as administrator, quit |
| Right-click the Dock or the Menu Bar | Task Manager, WinDock settings, restart, pause, quit |
| Scroll on the volume icon | Change the volume |

### Command line

| Command | What it does |
|---|---|
| `windock.exe` | Start WinDock (if it is already running, open Settings) |
| `windock.exe --settings` | Open the settings window |
| `windock.exe --keep-taskbar` | Run without hiding the Windows taskbar |
| `windock.exe --quit` | Quit the running WinDock and restore the taskbar |
| `windock.exe --restore-taskbar` | Rescue: show the Windows taskbar again |

Settings live in `%APPDATA%\WinDock\config.toml`. Every change made in the settings window applies at once.

## FAQ

**How do I get a Mac-like dock on Windows 11?**
Install WinDock. It replaces the taskbar with a magnifying Dock at the bottom and a Menu Bar at the top, and you can switch it off at any time from its tray icon or with `windock.exe --quit`.

**Does WinDock modify Windows system files?**
No. It only hides the taskbar window and registers its bars as app bars. It saves the taskbar's original state in `%APPDATA%\WinDock\taskbar_state.txt` and restores it when you pause or quit WinDock, and even after a crash.

**How do I get the normal taskbar back?**
Right-click the Dock and choose *Pause* or *Quit*. If something goes wrong, run `windock.exe --restore-taskbar`.

**Windows SmartScreen warns about the installer. Is it safe?**
The installer is not code-signed yet, so SmartScreen shows "Windows protected your PC" for a new download. Click *More info › Run anyway*. The full source code is in this repository, and you can build the exe yourself (see below).

**Is WinDock free?**
Yes. It is free and open source under the MIT License, with no ads and no telemetry.

**Which languages does WinDock support?**
English, Vietnamese (Tiếng Việt), Simplified Chinese (中文) and Korean (한국어). It follows your Windows display language; change it under **Settings › Overview › Language**.

**Does it work with several monitors?**
Yes. Each display gets its own Dock and Menu Bar, and they rebuild themselves when you plug a display in or out.

## Build from source

```powershell
git clone https://github.com/sinanpha/windock.git
cd windock
cargo build --release
.\target\release\windock.exe
```

You need the Rust toolchain for `x86_64-pc-windows-msvc`. To build the installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) and run `ISCC.exe installer\windock.iss`; the output goes to `target\dist\`.

Debug helpers: set `WINDOCK_DUMP=<folder>` to save every frame as a PNG, and `WINDOCK_FAKE_CURSOR=x,y` to fake the pointer position for the Dock.

## How it works

- The Dock and the Menu Bar are layered windows (`WS_EX_LAYERED`) drawn with tiny-skia and shown with `UpdateLayeredWindow`, for per-pixel alpha and click-through transparency.
- Text is drawn with DirectWrite (Segoe UI Variable and Segoe Fluent Icons, with system font fallback for Chinese and Korean).
- WinDock creates its own `Shell_TrayWnd` to receive `Shell_NotifyIcon` messages and forwards them to Explorer, so tray icons, badges (`SetOverlayIcon`) and progress (`SetProgressValue`) reach both.
- Live previews use `DwmRegisterThumbnail`; the bars register as app bars with `SHAppBarMessage`.

## Contributing

Bug reports, ideas and pull requests are welcome. Please [open an issue](https://github.com/sinanpha/windock/issues) first for larger changes. Translations into more languages are especially welcome: every string is in `src/i18n.rs`.

If WinDock is useful to you, please ⭐ **star the repository**. It helps other people find it.

## License

WinDock is released under the [MIT License](LICENSE).

<sub>Keywords: macOS dock for Windows 11, Mac menu bar for Windows, taskbar replacement, dock app for Windows, Rust Win32 app.</sub>
