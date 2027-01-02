# Packaged dependencies

This Rust release of Vespera links the MSVC C runtime statically and does not
ship Microsoft Visual C++ runtime DLLs. Release archives contain `Vespera.exe`,
`Vespera.LockSvc.exe`, `Vespera.LockTap.dll`, `LICENSE`, `README.md`, and
`build-identity.json`.

Windows, Media Foundation, Direct3D 11, Direct2D, DirectWrite, Windows Imaging
Component, DirectComposition, and DXGI are operating-system components. No
codecs, video wallpapers, or media samples are bundled.

Rust crates linked by Vespera are listed with their licenses in
`RUST_THIRD_PARTY_NOTICES.md`. Those components retain their own terms.

Vespera is licensed under the GNU General Public License v3.0 only
(`GPL-3.0-only`). See `LICENSE` in the repository root.
