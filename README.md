<p align="center">
  <img src="docs/assets/logo.svg" alt="roamwall logo" width="84" height="84">
</p>

<h1 align="center">roamwall</h1>

<p align="center"><strong>Your desktop, aware of where you are.</strong></p>

<p align="center">A lightweight, fail-safe wallpaper switcher for Windows and Linux written in Rust.</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#install">Install</a> ·
  <a href="#configuration">Configuration</a> ·
  <a href="#roadmap">Roadmap</a>
</p>

<p align="center">
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Built_with-Rust-2563EB?logo=rust&logoColor=white" alt="Built with Rust"></a>
  <img src="https://img.shields.io/badge/Windows-1E293B?logo=data:image/svg%2Bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAxNiAxNiIgZmlsbD0id2hpdGUiPjxyZWN0IHg9IjEiIHk9IjEiIHdpZHRoPSI2LjIiIGhlaWdodD0iNi4yIi8%2BPHJlY3QgeD0iOC44IiB5PSIxIiB3aWR0aD0iNi4yIiBoZWlnaHQ9IjYuMiIvPjxyZWN0IHg9IjEiIHk9IjguOCIgd2lkdGg9IjYuMiIgaGVpZ2h0PSI2LjIiLz48cmVjdCB4PSI4LjgiIHk9IjguOCIgd2lkdGg9IjYuMiIgaGVpZ2h0PSI2LjIiLz48L3N2Zz4%3D" alt="Windows">
  <img src="https://img.shields.io/badge/Linux-1E293B?logo=linux&logoColor=white" alt="Linux">
  <a href="https://github.com/rovlas4/roamwall/releases/latest"><img src="https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/rovlas4/roamwall/badges/binary-size.json" alt="Release binary size"></a>
  <a href="https://github.com/rovlas4/roamwall/actions/workflows/ci.yml"><img src="https://github.com/rovlas4/roamwall/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-2563EB" alt="MIT license"></a>
</p>

**roamwall** switches your desktop between a discreet **Work** profile and a rotating **Personal** wallpaper collection based on the MAC address of your active router gateway. It compiles to a single lightweight native binary with no bundled browser, no background polling on Windows, and fail-safe defaults so your personal wallpapers never appear at the office, offline, or on wake.

## Features

| Feature | What it does |
|---|---|
| **Gateway MAC detection** | Identifies trusted home networks by router ARP/neighbor MAC over **Ethernet and Wi-Fi**, avoiding IP collisions on `192.168.x.x` LANs and Wi-Fi-only SSID limits. |
| **Fail-safe by default** | Enforces the Work wallpaper immediately on boot, unknown networks, disconnect, shutdown, sleep, lid close, and screen lock via `Win + L`. |
| **Smart Shuffle** | No-replacement Fisher-Yates cycle persisted to disk, newly added images prioritized at the front of the queue, and no back-to-back repeats across cycle boundaries. |
| **Native-res 16:9 framing** | Keeps images `>= 1080p` at exact native pixels centered over a Gaussian-blurred backdrop; upscales smaller images with optional `realesrgan-ncnn-vulkan` and falls back cleanly to `Lanczos3`. |
| **Instant controls** | Native Windows system tray via `tray-icon` and `muda`, global shortcuts `Ctrl + Alt + F9` for work lock and `Ctrl + Alt + F10` for next wallpaper, and exact rotation timer reset on manual skip. |
| **Multi-desktop & taskbar** | Syncs Windows 11 Virtual Desktops via `IDesktopWallpaper` and optionally auto-hides the taskbar in Personal mode via `SHAppBarMessage`. |
| **Live folder sync** | Watches `personal_dir` with `notify` using a 3 s debounce and incrementally builds new images into `cache_dir` while cleaning removed entries. |

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/architecture-light.svg">
    <img src="docs/assets/architecture-dark.svg" alt="roamwall architecture diagram" width="880">
  </picture>
</p>

## Install

### Prebuilt binaries

Download `roamwall-windows-x86_64.exe` or `roamwall-linux-x86_64` from [Releases](https://github.com/rovlas4/roamwall/releases).

### From source

Requires Rust 1.85+ with edition 2024:

```bash
git clone https://github.com/rovlas4/roamwall.git
cd roamwall
cargo build --release
```

## Quick start

1. Copy the example config and fill in your router MAC and folders:

   ```powershell
   cp config.example.toml config.toml
   ```

2. Build the 16:9 wallpaper cache:

   ```powershell
   roamwall sync
   ```

3. Verify network detection and start the background daemon:

   ```powershell
   roamwall status
   roamwall daemon
   ```

### Commands & shortcuts

| Command / Shortcut | Action |
|---|---|
| `roamwall status` | Print config status, work lock state, home network match, and active wallpaper. |
| `roamwall sync [--force]` | Incrementally build 16:9 blurred images from `personal_dir` into `cache_dir`. |
| `roamwall reroll` | Advance to the next smart-shuffled personal wallpaper. |
| `roamwall toggle` | Toggle manual work lock on/off. |
| `roamwall daemon` | Run the event-driven background listener with system tray, hotkeys, and watcher. |
| `Ctrl + Alt + F9` | Instant work lock toggle in Windows daemon. |
| `Ctrl + Alt + F10` | Instant next personal wallpaper and reset rotation timer in Windows daemon. |

## Configuration

See [config.example.toml](config.example.toml) for a ready-to-edit template. Unknown keys are rejected on load.

| Key | Default | Description |
|---|---|---|
| `gateway_macs` | `[]` | Trusted router MAC addresses in `AA-BB-CC-DD-EE-FF` or `aa:bb:...` format. |
| `work_wallpaper` | `""` | Safe wallpaper enforced on unknown networks, offline, lock, or sleep. |
| `personal_dir` | `""` | Folder containing original personal images, never modified. |
| `cache_dir` | `""` | Output folder for processed 16:9 images and queue state. |
| `upscaler_bin` | — | Optional path to `realesrgan-ncnn-vulkan` for images smaller than `min_width x min_height`. |
| `rotate_minutes` | `15` | Automatic rotation interval while in Personal mode. |
| `min_width` / `min_height` | `1920` / `1080` | Minimum output resolution; larger images up to max resolution preserve native pixels. |
| `max_width` / `max_height` | `3840` / `2160` | Maximum output resolution cap so oversized canvases stay within OS wallpaper texture limits. |
| `blur_radius` / `bg_brightness` | `18` / `0.85` | Gaussian blur radius and brightness multiplier for the 16:9 backdrop. |
| `hide_taskbar_on_personal` | `true` | Auto-hide the Windows taskbar while in Personal mode. |
| `revert_on_lock_or_sleep` | `true` | Immediately restore `work_wallpaper` on lock, sleep, or shutdown. |
| `hotkeys_enabled` | `true` | Register `Ctrl + Alt + F9` and `Ctrl + Alt + F10` in daemon mode. |

## Status & roadmap

> **Status: `v0.1.0`.** Verified live on Windows 11 with `IDesktopWallpaper`, IP Helper API, `SHAppBarMessage`, tray, and hotkeys. Linux `/proc/net/route` and `/proc/net/arp` parsers are unit-tested in CI on Ubuntu; GNOME `gsettings` and KDE `plasma-apply-wallpaperimage` dispatchers are implemented for desktop environments.

- [x] `v0.1.0`: Windows native daemon, tray, hotkeys, fail-safe hooks, Smart Shuffle, 16:9 imaging pipeline, Linux GNOME/KDE backend
- [ ] `v0.2.0`: On-demand Preferences window with `egui` and `eframe`
- [ ] `v0.2.0`: Linux Wayland wallpaper setters `swww` / `hyprpaper` and tray support

## License

[MIT](LICENSE)
