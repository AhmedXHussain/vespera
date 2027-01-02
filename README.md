<p align="center">
  <img src="assets/branding.png" width="96" alt="Vespera logo" />
</p>

<h1 align="center">Vespera</h1>

<p align="center">
  Pure-Rust Windows 10/11 desktop environment: live wallpapers, floating glass shell, radial hubs, adaptive widgets, and a native file manager in one resident process.
</p>

<p align="center">
  <a href="https://github.com/AhmedXHussain/vespera/actions/workflows/ci.yml"><img src="https://github.com/AhmedXHussain/vespera/actions/workflows/ci.yml/badge.svg" alt="Windows CI" /></a>
  <a href="https://github.com/AhmedXHussain/vespera/releases/tag/v1.0.0"><img src="https://img.shields.io/github/v/release/AhmedXHussain/vespera?label=release" alt="Release" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/language-Pure%20Rust-DEA584" alt="Pure Rust" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="GPL-3.0-only" /></a>
</p>

---

Vespera runs as a single static-CRT executable (`Vespera.exe`) built on Direct3D 11, Media Foundation, DirectComposition, Direct2D, and WASAPI. It never modifies system files and never replaces or patches `C:\Windows\explorer.exe`.

## Features

- **Live Wallpaper Engine:** Plays local video (`MP4`, `MKV`, `WebM`, `MOV`), animated `GIF`, and high-resolution image wallpapers with CPU decode default (`0.00%` VideoDecode GPU), optional 30 FPS caching, and playback position persistence across restarts.
- **Floating Glass Shell:** Liquid-glass bar islands, dynamic center pill, Start/search, `Win+V` clipboard stash, `Alt+Tab` switcher, quick settings, notifications, and live system/AI limit monitors.
- **Standalone Native Settings App:** Runs as a normal top-level Windows window (`Alt+Tab`, taskbar icon, Task Manager Apps) with minimize, move, and close. Closing it destroys its HWND and DirectComposition target (`0 KB` RAM while closed).
- **10 Sculpted Radial Hub Styles:** Edge-mounted quick-launch orbs with a 5x2 live preview gallery, unified **Hub size** slider (`60%`-`160%`), configurable launch mode (`Hover instant`, `Hover dwell`, `Click`), edge placement, and auto-hide on overlap or fullscreen.
- **10 Zero-GPU App Opening Choreographies:** Click-through software Direct2D overlays triggered when apps open, with a 5x2 gallery and centered live preview on the active monitor work area.
- **Perceptual Multi-Color Adaptive Theming:** Blends the dominant colors on screen via coverage-weighted circular hue blending to keep the bar, widgets, Settings, hubs, and overlays cohesive across dark and bright wallpapers. Bright wallpapers automatically apply dark obsidian scrim floors so labels stay legible.
- **Vespera Files:** Native file manager with OLE drag-and-drop, live directory watching, Recent view, and accelerated copy operations.
- **Ultra-Low Resource Gaming Mode:** Automatically hibernates decoding, trims D3D11/DXGI buffers, pauses non-essential timers, and quiets shell rendering when fullscreen apps or games take focus.

## Quick Start

Requires 64-bit Windows 10 (build 19045+) or Windows 11.

### Option 1: One-command install (recommended)

```powershell
git clone https://github.com/AhmedXHussain/vespera.git
cd vespera
.\setup.ps1
```

You can also double-click `Install-Vespera.cmd`.

By default, `setup.ps1`:
- Downloads `Vespera-windows-x64.zip` and `SHA256SUMS.txt` from the latest GitHub Release.
- Verifies SHA-256 checksums and all three embedded cross-binary pins (`Vespera.LockTap.dll`, `Vespera.LockSvc.exe`, `Vespera.exe`).
- Creates portable configs under `%LOCALAPPDATA%\Vespera\` with auto-detected installed apps.
- Defaults video playback to `decode_mode: "cpu"` (`0.00%` VideoDecode GPU) and `app_open_style: "camera_shutter"`.
- Optionally opens a wallpaper picker dialog (pass `-Wallpaper "C:\path\to\video.mp4"` or `-SkipWallpaperPicker` to skip).
- Registers a Start Menu shortcut and the `\Vespera Startup` per-user logon task (pass `-NoStartup` to skip).

### Option 2: Build from source

Requires Rust (`https://rustup.rs`) and Visual Studio C++ Build Tools.

```powershell
.\setup.ps1 -FromSource
```

Or run the 3-pass pinned release build directly:

```powershell
.\tools\vespera\build-release.ps1
```

## CLI Reference

| Command | Action |
| --- | --- |
| `Vespera.exe` / `--autostart` | Start the desktop environment |
| `Vespera.exe --settings` | Open or focus the Settings window |
| `Vespera.exe --files [path]` | Open Vespera Files (optionally at `path`) |
| `Vespera.exe --status` | Print live engine status as JSON |
| `Vespera.exe --cache-30fps <video>` | Generate a 30 FPS cached video copy |
| `Vespera.exe --restore` | Restore the static Windows wallpaper |
| `Vespera.exe --quit` | Shut down cleanly and restore the taskbar |

## Radial Hub Styles

Switch live in **Settings -> Wallpaper -> Radial hubs** (hotkey `Ctrl+Alt+Space`). All 10 styles render with software Direct2D into transient DIBs with `0 KB` resting RAM, `0%` idle GPU, and `0` idle timers.

`Chrono Bezel` · `Liquid Crest` · `Axis Crossbar` · `Origami Fan` · `Constellation` · `Vernier Scale` · `Iris Shutter` · `Monolith Slab` · `Orbital Halo` · `Ribbon Fader`

## App Opening Choreographies

Switch live in **Settings -> Appearance -> Motion** with the 5x2 gallery or **Preview** button (plays centered on the active monitor work area).

| Key | Name | Effect |
| --- | --- | --- |
| `off` | Off | Disabled |
| `camera_shutter` | Iris Aperture | 8 rotating shutter blades opening from center |
| `silk_shoji` | Shoji Parting | Dual lattice screens gliding apart horizontally |
| `drafting_blueprint` | Drafting Trace | Architectural corner crosshairs and perimeter trace |
| `horizon_slit` | Horizon Unfold | Anamorphic top and bottom matte reveal |
| `venetian_louvers` | Kinetic Louvers | 7 staggered horizontal slat collapses |
| `diagonal_katana` | Katana Cleave | Diagonal split-plane sweep with accent flash line |
| `chrono_sweep` | Chronograph Sweep | 360-degree radar sweep across a 36-tick bezel |
| `prism_origami` | Origami Unfold | 4 corner quadrants unfolding outward |
| `telemetry_scan` | Telemetry Lidar | Horizontal scanline sweep with live dimensions readout |
| `monolith_curtain` | Split-Flap Drop | 6 mechanical shutter flaps folding open |

## Architecture & Integrity

Vespera ships three static-CRT Windows binaries built in a strict 3-pass SHA-256 pinning chain (`tools/vespera/build-release.ps1`):

1. `Vespera.LockTap.dll` - Optional in-process lock screen XAML helper.
2. `Vespera.LockSvc.exe` - Optional lock screen helper service, built with the pinned SHA-256 of `Vespera.LockTap.dll`.
3. `Vespera.exe` - Unified resident executable, built with the pinned SHA-256 hashes of both helper binaries.

All binaries and release archives are checksummed in `SHA256SUMS.txt`. A small crash-recovery watchdog (`Vespera.exe --watch <pid>`) automatically restores the Windows taskbar if the main process terminates unexpectedly and exits as soon as you quit Vespera.

## Resource Footprint

Measured on Windows 11 x64 with a 1080p live video wallpaper (`decode_mode: "cpu"`):

| State | VideoDecode GPU | 3D GPU | Working Set |
| --- | --- | --- | --- |
| Bare desktop | `0.00%` | `~1.6-3.0%` | `~49 MB` cold start (trims lower when idle) |
| Fullscreen / covered (hibernated) | `0.00%` | `0.00%-0.07%` | `~19-22 MB` |
| Radial hubs + app openings (idle) | `0.00%` | `0.00%` | `0 KB` resting DIBs |

## Security & Safe Recovery

- No administrator rights required for normal install or use.
- `C:\Windows\explorer.exe` and other OS files are never replaced or patched.
- Run `.\uninstall.ps1` to stop Vespera, restore the static Windows wallpaper, and remove the logon task, Start Menu shortcut, and binaries while preserving `%LOCALAPPDATA%\Vespera` (pass `-PurgeData` to delete saved settings as well).
- See [SECURITY.md](SECURITY.md) for checksum verification and vulnerability reporting.

## Documentation

- [CHANGELOG.md](CHANGELOG.md) - Release history
- [CONTRIBUTING.md](CONTRIBUTING.md) - Building, testing, and pull request guidelines
- [SECURITY.md](SECURITY.md) - Reporting vulnerabilities and verifying binaries
- [packaging/rust/KNOWN_LIMITATIONS.md](packaging/rust/KNOWN_LIMITATIONS.md) - Display, codec, and OS notes
- [packaging/rust/RUST_THIRD_PARTY_NOTICES.md](packaging/rust/RUST_THIRD_PARTY_NOTICES.md) - Crate licenses

## License

Licensed under **GPL-3.0-only**. See [LICENSE](LICENSE).
