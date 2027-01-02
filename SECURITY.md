# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| `1.0.x` | Yes |

## Reporting a Vulnerability

Please do not open public issues for security vulnerabilities.

Instead, report vulnerabilities privately through **GitHub Security Advisories** on this repository (`Security -> Report a vulnerability`). Include:
- Affected version or commit SHA
- Windows version and build number
- Clear reproduction steps or proof of concept
- Potential impact

You will receive an acknowledgment as soon as possible and updates as the issue is investigated and patched.

## Binary Integrity & Unsigned Builds

Builds published without a trusted Authenticode certificate are unsigned. Always verify downloaded release files before running them:

1. Check `Vespera-windows-x64.zip` against `SHA256SUMS.txt`:
   ```powershell
   Get-FileHash .\Vespera-windows-x64.zip -Algorithm SHA256
   Get-Content .\SHA256SUMS.txt
   ```
2. Verify GitHub Actions build provenance attestation (requires GitHub CLI `gh`):
   ```powershell
   gh attestation verify Vespera-windows-x64.zip -R AhmedXHussain/vespera
   gh attestation verify Vespera.exe -R AhmedXHussain/vespera
   ```
3. `setup.ps1` fails closed if `SHA256SUMS.txt` is missing or invalid, and verifies that `Vespera.LockSvc.exe` embeds the exact SHA-256 hash of `Vespera.LockTap.dll`, and that `Vespera.exe` embeds the exact SHA-256 hashes of both helper binaries before overwriting an existing installation.

## System Safety

- Vespera runs per-user under standard privileges and stores user data in `%LOCALAPPDATA%\Vespera\`.
- `C:\Windows\explorer.exe` and system files are never replaced or modified.
- The crash-recovery watchdog (`Vespera.exe --watch <pid>`) restores the Windows taskbar automatically if the main process exits unexpectedly.
- Run `Vespera.exe --restore` to restore the static desktop wallpaper, or `.\uninstall.ps1` to remove the installation cleanly.
