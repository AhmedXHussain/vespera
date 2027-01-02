# Changelog

All notable changes to Vespera are documented here.

## [1.0.0] - 2027-01-02

### Added
- **Unified pure-Rust desktop suite (`Vespera.exe`)** with static-CRT 3-pass SHA-256 pinned helper binaries (`Vespera.LockSvc.exe`, `Vespera.LockTap.dll`), `SHA256SUMS.txt`, and GitHub Actions build provenance attestation.
- **Live wallpaper engine** supporting local video (`MP4`, `MKV`, `WebM`, `MOV`), animated `GIF`, and still images (up to 8K) with CPU decode default (`0.00%` VideoDecode GPU), optional 30 FPS offline cache, playback position persistence, multi-monitor support, and optional live lock screen helpers.
- **Floating liquid-glass shell** with 16 modular bar islands (`Status`, `Dynamic Center Pill`, `Apps`, `CPU`, `Memory`, `GPU`, `Disk`, `Network`, `Updates`, `AI Limits`, `GitHub`, `Screen Time`, `Wallpaper`, `Tray`, `Virtual Desktops`, `Show Desktop`), synced lyrics, timers, fuzzy Start/search, visual `Alt+Tab` switcher, `Win+V` clipboard stash with screenshot preview and Clear All, Quick Settings, privacy indicators, and ICU secondary calendars.
- **58 adaptive desktop widgets** covering clocks, analog/world dials, weather, system gauges, battery/Bluetooth rings, audio visualizers, calendars, photo frames, quick toggles, and summary cards.
- **Vespera Files** multi-tab native file manager with OLE drag-and-drop, live directory watching, Windows Recent view, inline preview, fast filename search, built-in ZIP compress/extract, **transparent NTFS folder compression (WOF)**, **accelerated multi-threaded copy**, **3-stage SHA-256 duplicate finder**, and **parallel disk analyzer**.
- **System health, cleanup, and 4-category updater** with direct S.M.A.R.T. drive health (`IOCTL_STORAGE_PREDICT_FAILURE` / ATA SMART and WMI), interactive **Free up space** preview, read-only uninstall leftover scanner, per-process telemetry, app screen-time tracking, and 1-click updates for Graphics Drivers, AI Tools, Windows Apps, and Dev Runtimes.
- **Developer and AI productivity tools**: dynamic AI session/usage quota monitor with custom JSON/HTTPS feeds, live GitHub contributions heatmap, and on-device Windows OCR text extraction.
- **Standalone native Settings window** appearing in the taskbar, `Alt+Tab`, and Task Manager Apps with minimize, move, close, remembered position, and `0 KB` RAM usage when closed.
- **10 sculpted radial hub styles** (`Chrono Bezel`, `Liquid Crest`, `Axis Crossbar`, `Origami Fan`, `Constellation`, `Vernier Scale`, `Iris Shutter`, `Monolith Slab`, `Orbital Halo`, `Ribbon Fader`) with a 5x2 live preview gallery and unified Hub size slider (`60%`-`160%`).
- **10 zero-GPU app opening choreographies** (`Iris Aperture`, `Shoji Parting`, `Drafting Trace`, `Horizon Unfold`, `Kinetic Louvers`, `Katana Cleave`, `Chronograph Sweep`, `Origami Unfold`, `Telemetry Lidar`, `Split-Flap Drop`) with a 5x2 gallery and centered live preview on the active monitor work area.
- **Perceptual multi-color adaptive theming** blending dominant screen colors across the bar, widgets, Settings, hubs, and overlays, with dark obsidian scrim floors on bright wallpapers.
- **Ultra-low resource gaming mode** with automatic decoder hibernation, D3D11/DXGI trim, and quiet shell quiescence during fullscreen apps.
- **Vespera Prism Star** brand icon, vector mark, and `assets/social-preview.png` (1280x640).
- **Turnkey install, recovery, and open-source compliance**: `setup.ps1`, `Install-Vespera.cmd`, `uninstall.ps1`, `LICENSE`, `NOTICE`, `CODE_OF_CONDUCT.md`, `CONTRIBUTING.md`, `SECURITY.md`, issue/PR templates, and packaged third-party notices.
