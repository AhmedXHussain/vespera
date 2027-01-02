# Packaged dependencies

This Rust release of Vespera links the MSVC C runtime statically and does not
ship Microsoft Visual C++ runtime DLLs. Release archives (`Vespera-windows-x64.zip`)
contain:

- `Vespera.exe`
- `Vespera.LockSvc.exe`
- `Vespera.LockTap.dll`
- `LICENSE` (GNU GPL v3.0)
- `NOTICE`
- `README.md`
- `RUST_THIRD_PARTY_NOTICES.md`
- `THIRD_PARTY_NOTICES.md`
- `LICENSE-MIT` and `LICENSE-APACHE` (for dual-licensed workspace crates)
- `build-identity.json`

`packaging/rust/Vespera.Cursors.pak` is an optional cursor pack archive kept in
the source repository for cursor engine tests and is omitted from slim release
archives. Normal Windows cursors are used by default.

Windows, Media Foundation, Direct3D 11, Direct2D, DirectWrite, DirectComposition,
Windows Imaging Component (WIC), WASAPI, and DXGI are operating-system components,
not bundled codecs. No video wallpapers or media samples are packaged.

Direct Rust crates linked by Vespera are listed with their licenses in
`RUST_THIRD_PARTY_NOTICES.md`. Those components retain their own terms.

Vespera is licensed under the GNU General Public License v3.0 only (`GPL-3.0-only`).
See `LICENSE` in the repository root.
