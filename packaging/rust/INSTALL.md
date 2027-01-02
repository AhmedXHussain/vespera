# Install Vespera 1.0.0

Builds without a trusted Authenticode signature are unsigned. Compare SHA-256
digests against `SHA256SUMS.txt` before installing.

## Install and use

1. Clone the repository and run `.\setup.ps1` (or double-click
   `Install-Vespera.cmd`), OR download `Vespera-windows-x64.zip` from GitHub
   Releases, verify it against `SHA256SUMS.txt`, extract it, and run
   `Vespera.exe`.
   No administrator rights or bundled C++ runtime DLLs are required.
2. Open Settings (`Vespera.exe --settings`, or click the Vespera icon in the
   glass bar or system tray) to choose a wallpaper, adjust radial hubs, pick an
   app opening style, and configure widgets and shell behavior.
3. Close the Settings window whenever you are done. It destroys its native
   window and DirectComposition target immediately (`0 KB` RAM while closed).
4. Run `Vespera.exe --restore` at any time to restore the static Windows
   desktop wallpaper, or `Vespera.exe --quit` to exit cleanly.

**Start with Windows** creates one per-user Task Scheduler logon task
(`"Vespera Startup"`) invoking `Vespera.exe --autostart` with normal user
privileges.

## Upgrade and uninstall

Run `.\setup.ps1` again (or extract a newer release archive over your install
folder) to update binaries while keeping `%LOCALAPPDATA%\Vespera` intact. Run
`.\uninstall.ps1` to stop Vespera, restore the static Windows wallpaper, and
remove binaries, shortcuts, and the startup task (add `-PurgeData` to remove
saved settings too).

## Package integrity

`setup.ps1` verifies `SHA256SUMS.txt` and all three embedded cross-binary
SHA-256 pins (`Vespera.LockTap.dll`, `Vespera.LockSvc.exe`, and `Vespera.exe`).
