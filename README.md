# SkyQuell

A fast, small PC cleaner, game booster and system monitor for Windows 10 and 11.
Built with Rust and Tauri: one 7 MB exe, no installer, no background service.

**Download:** grab `SkyQuell.exe` from the [latest release](../../releases/latest) and run it.

## Features

**Overview & Cleanup**
- Finds and removes junk files (temp files, caches, logs, crash dumps, Recycle Bin…)
- Clean RAM in one click, plus Smart RAM that frees memory when usage goes above a limit you pick
- Auto-clean every 10 min, 30 min, 1 h, 24 h or a custom time
- Live CPU and RAM monitor, drive space, cleanup history

**Startup apps**
- See and turn off the programs that start with Windows

**Tweaks**
- Privacy, performance and network tweaks, each one explained and reversible

**Game**
- Game Booster: High performance power plan, 0.5 ms timer resolution, RAM clean, and auto-boost when a game from your list starts
- Latency monitor (DPC / ISR), ping, route and lag check, DNS speed test

**System**
- CPU details, usage per thread, speed and board temperature
- RAM, process and thread counts, top apps by RAM and CPU
- Graphics card usage, video memory, temperature and fan
- Health, temperature and wear for every disk
- Internet speed test (download, upload, ping, jitter), packet loss check and live usage graph

**Also**
- Global hotkey, tray icon, start with Windows, admin mode when needed

## Notes

- Disk temperature, wear and hours need SkyQuell to run as administrator.
- CPU temperature is read from the motherboard sensor. Some boards don't share it.
- The speed test uses Cloudflare's public speed test and about 50–800 MB of data.

## Build from source

Needs [Rust](https://rustup.rs) on Windows.

```powershell
cargo build --release
```

The exe is written to `target\release\skyquell.exe`.

## License and credits

SkyQuell is free and open source under the [MIT License](LICENSE).

It's built on the work of many open-source projects, including
[Tauri](https://tauri.app), [windows-rs](https://github.com/microsoft/windows-rs),
[winreg](https://github.com/gentoo90/winreg-rs) and [serde](https://serde.rs).
All 224 libraries and their licenses are listed in
[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt). Thank you to their authors.

The speed test uses [Cloudflare's public speed test](https://speed.cloudflare.com).
SkyQuell isn't made by or connected to Cloudflare or Microsoft.

To refresh the credits file after changing libraries:

```powershell
.\tools\make-notices.ps1 -Project . -Out THIRD-PARTY-LICENSES.txt
```
