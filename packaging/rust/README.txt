VESPERA 1.0.0

A pure-Rust Windows desktop environment powered by Direct3D 11, Media
Foundation, WASAPI, DirectComposition, and Direct2D. Static MSVC CRT build
with zero bundled C++ runtime DLLs.

QUICK START
1. Run .\setup.ps1 (or double-click Install-Vespera.cmd), or extract
   Vespera-windows-x64.zip after checking SHA256SUMS.txt and launch
   Vespera.exe. No administrator rights are required.
2. Click the Vespera icon in the glass bar or system tray (or run
   Vespera.exe --settings) to open the standalone Settings window and pick a
   wallpaper, hub style, app opening style, widgets, and appearance options.
3. Close Settings anytime to release its window memory (0 KB when closed).
4. Run Vespera.exe --restore to restore the static Windows wallpaper, or
   Vespera.exe --quit to stop Vespera cleanly.

INCLUDED COMPONENTS
- Vespera.exe: unified resident binary covering the live wallpaper engine,
  floating glass shell, desktop widgets, radial hubs, standalone Settings app,
  and Vespera Files explorer.
- Vespera.LockSvc.exe: optional lock screen and fast-boot helper service.
- Vespera.LockTap.dll: optional in-process lock screen XAML helper.

CLI FLAGS
- --autostart            Start in background mode
- --settings             Open or focus the Settings window
- --files [path]         Open Vespera Files
- --status               Print live engine status JSON
- --cache-30fps <video>  Build a 30 FPS cached copy of a video wallpaper
- --restore              Restore the static Windows wallpaper
- --quit                 Exit cleanly

START WITH WINDOWS
Creates one per-user Task Scheduler logon task ("Vespera Startup") launching
Vespera.exe --autostart with normal user privileges. Pass -NoStartup to
setup.ps1 to skip it.

UNINSTALL
Run .\uninstall.ps1 to stop Vespera, restore the static Windows wallpaper, and
remove the scheduled task, Start Menu shortcut, and binaries while preserving
%LOCALAPPDATA%\Vespera. Pass -PurgeData to delete saved settings as well.

INTEGRITY
Builds without a trusted Authenticode signature are unsigned. Compare SHA-256
checksums against SHA256SUMS.txt before running.
