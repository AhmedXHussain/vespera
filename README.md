<p align="center">
  <img src="assets/social-preview.png" width="860" alt="Vespera - Pure-Rust Windows 10/11 desktop environment" />
</p>

<h1 align="center">Vespera</h1>

<p align="center">
  Pure-Rust Windows 10/11 desktop environment: live wallpapers, floating glass shell, 58 adaptive widgets, radial hubs, native file manager with NTFS compression, S.M.A.R.T. health, system updater, and AI productivity tools in one resident process.
</p>

<p align="center">
  <a href="https://github.com/AhmedXHussain/vespera/actions/workflows/ci.yml"><img src="https://github.com/AhmedXHussain/vespera/actions/workflows/ci.yml/badge.svg" alt="Windows CI" /></a>
  <a href="https://github.com/AhmedXHussain/vespera/releases/latest"><img src="https://img.shields.io/github/v/release/AhmedXHussain/vespera?label=release" alt="Release" /></a>
  <a href="https://github.com/AhmedXHussain/scoop-vespera"><img src="https://img.shields.io/badge/Scoop-scoop--vespera-2C3E50" alt="Scoop Bucket" /></a>
  <a href="https://github.com/AhmedXHussain/vespera/discussions"><img src="https://img.shields.io/github/discussions/AhmedXHussain/vespera" alt="Discussions" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/language-Pure%20Rust-DEA584" alt="Pure Rust" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="GPL-3.0-only" /></a>
</p>

---

Vespera runs as a single static-CRT executable (`Vespera.exe`) built on Direct3D 11, Media Foundation, DirectComposition, Direct2D, and WASAPI. Zero bundled C++ runtime DLLs, zero Electron overhead, and zero OS file patches: `C:\Windows\explorer.exe` is never replaced or modified.

## Everything Vespera Includes

### Live Wallpaper Engine & Lock Screen
- **Video, GIF, and still image wallpapers:** Plays local `MP4`, `MKV`, `WebM`, `MOV`, animated `GIF`, and high-resolution still images (up to 8K) using Direct3D 11 and Media Foundation.
- **CPU decode default:** Runs at `0.00%` VideoDecode GPU out of the box, with optional 30 FPS offline caching (`--cache-30fps`).
- **Position persistence & multi-monitor modes:** Remembers playback position across restarts and supports multi-monitor fit and routing modes.
- **Optional live lock screen helpers:** SHA-256 pinned `Vespera.LockSvc.exe` and `Vespera.LockTap.dll` enable optional lock screen sync and fast-boot support.

### Floating Liquid-Glass Shell & 16 Modular Bar Islands
Replaces the taskbar experience cleanly while leaving Windows Explorer untouched. Mix, reorder, or toggle any of the **16 bar islands**:

`Status` · `Dynamic Center Pill` · `Apps` · `CPU` · `Memory` · `GPU` · `Disk` · `Network` · `Updates` · `AI Limits` · `GitHub` · `Screen Time` · `Wallpaper` · `Tray` · `Virtual Desktops` · `Show Desktop`

- **Dynamic center pill:** Adapts to media playback with synced lyrics, timers, downloads, screenshots, and live alerts.
- **Start & fuzzy search:** Instant app launcher, file search, calculator, and web shortcuts.
- **Visual `Alt+Tab` switcher:** Live window thumbnails across monitors and virtual desktops.
- **`Win+V` clipboard stash:** Pinned items, screenshot previews, and one-click Clear All.
- **Quick Settings:** Per-app audio mixer, Wi-Fi, Bluetooth, brightness, night light, power plans, mobile hotspot, VPN, and live mic/camera/screen privacy indicators.
- **International calendars:** Built-in ICU secondary calendar support alongside Gregorian.

### 58 Adaptive Desktop Widgets
A built-in catalog of **58** software-rendered desktop widgets (clocks, analog dials, world timezones, weather, live CPU/RAM/GPU/disk gauges, battery and Bluetooth rings, radial and bar audio spectrum visualizers, month calendars, photo frames, quick toggle bars, and summary cards). Widgets adapt live to wallpaper colors and hibernate automatically when covered.

### Vespera Files — Native File Explorer & Storage Toolkit
Launch with `Vespera.exe --files [path]` (or click the pinned explorer icon):
- **Multi-tab native explorer:** Full OLE drag-and-drop, live directory watching, Windows Recent view, inline previews, fast filename search, and built-in ZIP compress/extract.
- **Transparent NTFS Folder Compression (WOF):** Compress games, apps, and folders in-place using Windows Overlay Filter compression to reclaim gigabytes without affecting normal execution.
- **Accelerated Multi-Threaded Copy:** High-throughput copy and move engine with live progress.
- **3-Stage SHA-256 Duplicate Finder (`--duplicates`):** Fast size bucketing -> 4 KB partial SHA-256 -> full streaming SHA-256 to eliminate wasted space safely.
- **Parallel Disk & Largest-Folder Analyzer:** Multi-threaded folder size breakdown to pinpoint heavy directories quickly.

### System Health, Cleanup & 4-Category Updater
- **S.M.A.R.T. Drive Health:** Direct physical drive health, temperature, wear percentage, and power-on hours across drives via `IOCTL_STORAGE_PREDICT_FAILURE` / ATA SMART and WMI.
- **Transparent Storage Cleanup:** Interactive **Free up space** preview showing the exact items to be removed before deleting anything, plus read-only uninstall leftover scanning.
- **1-Click 4-Category System Updater:** Live outdated count badge with individual buttons and Update All for **Graphics Drivers**, **AI Tools**, **Windows Apps**, and **Dev Runtimes**.
- **Hardware Telemetry & Screen Time:** Per-process CPU, RAM, GPU, VRAM, temperature, network throughput, and daily app screen-time tracking.

### Developer & AI Productivity
- **Dynamic AI Usage & Session Limit Monitor:** Live bar and panel quota tracking with reset countdowns, threshold warnings, and custom JSON/HTTPS feed support.
- **Live GitHub Contributions:** Compact bar widget and full contribution heatmap panel with streak summary.
- **On-Device OCR & Screenshot Capture:** Native Windows OCR (`Windows.Media.Ocr`) text extraction directly from images and screenshots with zero cloud upload.

### 10 Sculpted Radial Hub Styles
Switch live in **Settings -> Wallpaper -> Radial hubs** (hotkey `Ctrl+Alt+Space`) using the 5x2 visual preview gallery and unified **Hub size** slider (`60%`-`160%`). Supports `Hover instant`, `Hover dwell`, or `Click` launch modes, edge placement, and auto-hide on overlap or fullscreen. All 10 render in software Direct2D with `0 KB` resting DIBs, `0%` idle GPU, and `0` idle timers.

`Chrono Bezel` · `Liquid Crest` · `Axis Crossbar` · `Origami Fan` · `Constellation` · `Vernier Scale` · `Iris Shutter` · `Monolith Slab` · `Orbital Halo` · `Ribbon Fader`

### 10 Zero-GPU App Opening Choreographies
Switch live in **Settings -> Appearance -> Motion** using the 5x2 gallery or **Preview** button (plays centered on the active monitor work area). Every style runs on a transient click-through software Direct2D DIB destroyed immediately after settle (`0%` GPU, `0 MB` VRAM, `0 KB` resting RAM, `0` idle timers).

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

### Standalone Native Settings App & Adaptive Theming
- **Normal Windows app window:** Vespera Settings runs as a top-level Win32/DirectComposition window (`Alt+Tab`, taskbar icon, Task Manager Apps) with minimize, move, close, and remembered position. Closing it destroys its HWND and DirectComposition target (`0 KB` RAM while closed).
- **Perceptual multi-color adaptive theming:** Blends dominant screen colors via coverage-weighted circular hue blending across the glass bar, 58 widgets, Settings, radial hubs, and opening overlays. Bright wallpapers automatically trigger dark obsidian scrim floors so labels stay sharp and legible.

### Ultra-Low Resource Gaming Mode
Automatically detects fullscreen apps and games, hibernates video decoding, trims D3D11/DXGI buffers, pauses non-essential timers, and quiets shell rendering until you return to the desktop.

## Quick Start

Requires 64-bit Windows 10 (build 19045+) or Windows 11.

### Option 1: One-command install (recommended)

Without cloning:

```powershell
irm https://raw.githubusercontent.com/AhmedXHussain/vespera/main/setup.ps1 | iex
```

Or after cloning:

```powershell
git clone https://github.com/AhmedXHussain/vespera.git
cd vespera
powershell -ExecutionPolicy Bypass -File .\setup.ps1
```

You can also double-click `Install-Vespera.cmd`.

> Note: Unsigned releases may trigger a Windows SmartScreen prompt on first launch; verify `SHA256SUMS.txt` and build provenance before running (see [SECURITY.md](SECURITY.md)).

By default, `setup.ps1`:
- Downloads `Vespera-windows-x64.zip` and `SHA256SUMS.txt` from the latest GitHub Release.
- Verifies SHA-256 checksums and all three embedded cross-binary pins (`Vespera.LockTap.dll`, `Vespera.LockSvc.exe`, `Vespera.exe`).
- Creates portable configs under `%LOCALAPPDATA%\Vespera\` with auto-detected installed apps.
- Defaults video playback to `decode_mode: "cpu"` (`0.00%` VideoDecode GPU) and `app_open_style: "camera_shutter"`.
- Optionally opens a wallpaper picker dialog (pass `-Wallpaper "C:\path\to\video.mp4"` or `-SkipWallpaperPicker` to skip).
- Registers a Start Menu shortcut and the `\Vespera Startup` per-user logon task (pass `-NoStartup` to skip).

### Option 2: Install via Scoop

```powershell
scoop bucket add vespera https://github.com/AhmedXHussain/scoop-vespera
scoop install vespera
```

A validated WinGet 1.6.0 manifest is also included under [`packaging/winget/`](packaging/winget/manifests/a/AhmedXHussain/Vespera/1.0.0/).

### Option 3: Build from source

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
| `Vespera.exe --reveal <file>` | Open Vespera Files and highlight `<file>` |
| `Vespera.exe --duplicates [path]` | Open the 3-stage SHA-256 duplicate finder |
| `Vespera.exe --status` | Print live engine status as JSON |
| `Vespera.exe --cache-30fps <video>` | Generate a 30 FPS cached video copy |
| `Vespera.exe --restore` | Restore the static Windows wallpaper and taskbar |
| `Vespera.exe --uninstall` | Run the built-in uninstaller (keeps user data) |
| `Vespera.exe --version` / `--help` | Print version or CLI usage |
| `Vespera.exe --quit` | Shut down cleanly and restore the taskbar |

## Architecture & Build Provenance

Vespera ships three static-CRT Windows binaries built in a strict 3-pass SHA-256 pinning chain (`tools/vespera/build-release.ps1`):

1. `Vespera.LockTap.dll` - Optional in-process lock screen XAML helper.
2. `Vespera.LockSvc.exe` - Optional lock screen helper service, built with the pinned SHA-256 of `Vespera.LockTap.dll`.
3. `Vespera.exe` - Unified resident executable, built with the pinned SHA-256 hashes of both helper binaries.

Release artifacts are checksummed in `SHA256SUMS.txt` and attested via GitHub Actions Build Provenance. Verify a downloaded archive with:

```powershell
gh attestation verify Vespera-windows-x64.zip -R AhmedXHussain/vespera
```

A lightweight crash-recovery watchdog (`Vespera.exe --watch <pid>`) automatically restores the Windows taskbar if the main process exits unexpectedly and shuts down immediately when you quit Vespera.

## Resource Footprint

Measured on Windows 11 x64 with a 1080p live video wallpaper (`decode_mode: "cpu"`):

| State | VideoDecode GPU | 3D GPU | Working Set |
| --- | --- | --- | --- |
| Bare desktop | `0.00%` | `~1.6-3.0%` | `~49 MB` cold start (trims lower when idle) |
| Fullscreen / covered (hibernated) | `0.00%` | `0.00%-0.07%` | `~19-22 MB` |
| Radial hubs + app openings (idle) | `0.00%` | `0.00%` | `0 KB` resting DIBs |

## Security & Safe Recovery

- Runs per-user with no administrator rights required for normal install or use.
- Never replaces or patches `C:\Windows\explorer.exe` or other Windows system files.
- Run `.\uninstall.ps1` to stop Vespera, restore the static Windows wallpaper, and remove the logon task, Start Menu shortcut, and binaries while preserving `%LOCALAPPDATA%\Vespera` (pass `-PurgeData` to delete saved settings too).
- See [SECURITY.md](SECURITY.md) for checksum verification and vulnerability reporting, and [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md) for signing and privacy guarantees.

## Documentation & Community

- [CHANGELOG.md](CHANGELOG.md) - Release history
- [CONTRIBUTING.md](CONTRIBUTING.md) - Building, testing, and pull request guidelines
- [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) - Community standards
- [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md) - Code signing and privacy policy
- [SECURITY.md](SECURITY.md) - Security policy, checksum verification, and reporting
- [NOTICE](NOTICE) - License and attribution summary
- [packaging/rust/KNOWN_LIMITATIONS.md](packaging/rust/KNOWN_LIMITATIONS.md) - Display, codec, and OS notes
- [packaging/rust/RUST_THIRD_PARTY_NOTICES.md](packaging/rust/RUST_THIRD_PARTY_NOTICES.md) - Third-party Rust crate licenses

## License

Vespera is licensed as a whole under **GPL-3.0-only**. See [LICENSE](LICENSE) and [NOTICE](NOTICE). Individual dual-licensed workspace crates (`crates/smooth-shapes`, `crates/smooth-motion`, `crates/smooth-compose`) retain their `MIT OR Apache-2.0` license texts.
