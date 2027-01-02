# Known Limitations - Vespera 1.0.0

## Verification scope
- Verified on Windows 11 x64 via GitHub Actions (`windows-2022`) with `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and the 3-pass static-CRT SHA-256 pinned release build (`tools/vespera/build-release.ps1`).
- Live desktop host parenting (`Progman`/`WorkerW`) requires an interactive `WinSta0\Default` user desktop session with Explorer running.
- Windows 10 Explorer `WorkerW` fallback, physical hot-plug/HDR panels, S3/Modern Standby hardware transitions, and multi-GPU laptops beyond tested machines depend on system drivers and fall back safely to static wallpaper management when unsupported. On Windows 10, custom Taskbar styles use native monochrome acrylic glass (`ACCENT_ENABLE_ACRYLICBLURBEHIND`, build >= 17134) while custom Start Menu styling remains Windows 11-only.

## Displays
- Supports up to two unambiguous SDR outputs, each up to `3840x2160` (`4K`). Panels exceeding `3840x2160`, active HDR/ACM, monitor cloning/spanning, or more than two active outputs fall back safely to static wallpaper management.
- If Windows "Choose a fit" is set to **Span**, static poster placement fails (`wallpaper-position`). Switch Windows wallpaper fit to **Fill** to enable static poster placement.

## Media
- Video playback defaults to `decode_mode: "cpu"` (`0.00%` VideoDecode GPU) for maximum gaming headroom. Optional `auto` hardware Media Foundation decode (`H.264`, `HEVC Main`, `AV1 Profile 0`, `VP8`, `VP9`, progressive, square pixels, SDR/BT.709 up to `4K 60 FPS`) and offline 30 FPS caching (`Vespera.exe --cache-30fps <video>`) are also supported, alongside WIC + `D3D11_USAGE_DEFAULT` BGRA upload for animated GIFs and still images up to 8K.
- Windows N editions require the optional Microsoft Media Feature Pack.
- Standard `0 / 90 / 180 / 270` degree video rotation metadata is handled on GPU by the D3D11 Video Processor when supported; non-orthogonal rotation angles remain unsupported.
- Paused, covered, and occluded states hibernate active frame pumping and trim buffers while keeping playback position persisted.

## Behavior & Code Signing
- Low-memory conditions hold static wallpaper and re-check on a bounded cadence before resuming playback automatically.
- Browser/URL wallpapers require the system Microsoft Edge WebView2 Runtime (no `WebView2Loader.dll` is bundled). Windows `Win+L` lock screen sync uses native WinRT `LockScreen::SetImageFileAsync` alongside an optional live lock screen helper (`Vespera.LockSvc.exe` + `Vespera.LockTap.dll`).
- Release binaries without a trusted Authenticode certificate remain unsigned; verify downloaded artifacts with `SHA256SUMS.txt` and `gh attestation verify` (see `SECURITY.md`).
