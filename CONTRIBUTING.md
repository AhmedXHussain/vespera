# Contributing to Vespera

Thank you for contributing to Vespera.

## Prerequisites

- 64-bit Windows 10 (build 19045+) or Windows 11
- Rust stable toolchain (`https://rustup.rs`)
- Visual Studio C++ Build Tools with **Desktop development with C++**

## Building and Checking Locally

Run the same checks enforced by Windows CI before opening a pull request:

```powershell
# Lint with warnings treated as errors
cargo clippy --workspace --all-targets -- -D warnings

# Run all workspace unit and integration tests
cargo test --workspace

# Build 3-pass static-CRT SHA-256 pinned release binaries
.\tools\vespera\build-release.ps1
```

## Engineering Guidelines

- **Minimal resource usage:** Keep idle GPU at `0%`, avoid persistent idle timers, and release transient Direct2D/DIB surfaces when overlays or windows close or hibernate.
- **No OS file modifications:** Never patch or replace `C:\Windows\explorer.exe` or other Windows system files.
- **Cross-binary pinning:** Changes to `Vespera.LockTap.dll` or `Vespera.LockSvc.exe` must continue to pass `tools\vespera\build-release.ps1`.
- **Clean diffs:** Keep changes focused, avoid committing `/app/` binaries or temporary test files, and write JSON configs as UTF-8 without BOM.

## Pull Requests

1. Fork the repository and create a branch from `main`.
2. Make your change with tests where appropriate.
3. Confirm `clippy`, `cargo test --workspace`, and the release build pass.
4. Open a pull request describing what changed, why, and how you tested it.

## License

By contributing, you agree that your contributions will be licensed under **GPL-3.0-only** (`LICENSE`).
