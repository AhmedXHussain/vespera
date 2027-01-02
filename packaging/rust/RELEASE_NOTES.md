# Vespera 1.0.0 - Release Notes

Pure-Rust Windows 10/11 desktop environment delivering live wallpapers, a floating liquid-glass shell, a standalone native Settings window, 10 sculpted radial hub layouts, 10 zero-GPU app opening choreographies, adaptive desktop widgets, and a native file manager inside one resident process (`Vespera.exe`).

## Highlights

- **Standalone Settings App Window:** Native Win32/DirectComposition top-level window appearing in the taskbar, `Alt+Tab`, and Task Manager Apps with its own Vespera Prism Star icon. Stays open behind other apps, supports minimize/move/close, and destroys its window target completely when closed (`0 KB` RAM).
- **10 Sculpted Radial Hub Styles:** `Chrono Bezel`, `Liquid Crest`, `Axis Crossbar`, `Origami Fan`, `Constellation`, `Vernier Scale`, `Iris Shutter`, `Monolith Slab`, `Orbital Halo`, and `Ribbon Fader`, with a 5x2 live preview gallery and unified Hub size slider (`60%`-`160%`).
- **10 Zero-GPU App Opening Choreographies:** Centered live previews and a 5x2 selection gallery running on transient click-through software Direct2D overlays (`0%` GPU, `0 MB` VRAM, `0 KB` resting RAM, `0` idle timers).
- **Perceptual Multi-Color Adaptive Theming:** Blends dominant screen colors across the bar, widgets, Settings, hubs, and opening overlays, with high-contrast dark scrim floors on bright wallpapers.
- **Vespera Files:** Native file explorer with OLE drag-and-drop, live directory watching, and accelerated copy operations.
- **Ultra-Low Resource Gaming Mode:** Automatic decoder hibernation, `0.00%` VideoDecode GPU in CPU decode mode, D3D11/DXGI trim, and quiet shell quiescence during fullscreen apps.

## Included Files

- `Vespera.exe` - Unified resident desktop binary.
- `Vespera.LockSvc.exe` - Optional lock screen helper service (SHA-256 pinned).
- `Vespera.LockTap.dll` - Optional lock screen XAML helper (SHA-256 pinned).
- `LICENSE`, `README.md`, `build-identity.json`, and `SHA256SUMS.txt`.
