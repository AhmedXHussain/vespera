# Code Signing Policy

Free code signing is provided by SignPath.io, with a certificate issued by the SignPath Foundation.

## Project Scope

This policy applies to official release artifacts built from the public repository [`AhmedXHussain/vespera`](https://github.com/AhmedXHussain/vespera) under the **GPL-3.0-only** license (`LICENSE`).

Signed release binaries:
- `Vespera.exe` - Unified desktop environment binary
- `Vespera.LockSvc.exe` - Optional lock screen helper service
- `Vespera.LockTap.dll` - Optional in-process lock screen XAML helper

## Build Provenance & Integrity

- All release artifacts are built exclusively from source on GitHub Actions (`windows-2022`) using `.github/workflows/release.yml`.
- Build jobs run with `contents: read` permissions only and are isolated from the signing/publishing job.
- Release builds use a strict 3-pass static-CRT build (`tools/vespera/build-release.ps1`) that embeds the exact SHA-256 hashes of `Vespera.LockTap.dll` and `Vespera.LockSvc.exe` into `Vespera.exe`.
- Published artifacts include `SHA256SUMS.txt` and GitHub Actions build provenance attestations (`actions/attest-build-provenance`).

## Team & Roles

- **Committers and reviewers:** Ahmed Hussain ([`@AhmedXHussain`](https://github.com/AhmedXHussain))
- **Release approvers:** Ahmed Hussain ([`@AhmedXHussain`](https://github.com/AhmedXHussain))

## Privacy & User Safety

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

- Vespera collects **zero** analytics, crash telemetry, or tracking data.
- Optional network calls occur only when the user enables specific features (such as checking GitHub for updates, weather, calendar `.ics` feeds, GitHub contributions, or AI quota monitoring).
- Vespera never modifies or replaces `C:\Windows\explorer.exe` or other Windows system files.
