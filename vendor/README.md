# Vendored upstream crates

Copied unchanged from Kelvin Daniyar's iPhone Link v5.0.2 repository
(https://github.com/kelvindaniyar/iphone-link), `rust-v4/crates/`:

- `iphone-link-video`: HEVC decode (Media Foundation), D3D11, NV12 shader
- `iphone-link-audio`: WASAPI output and the AAC-ELD wrapper for `zlaac.dll`

Both are GPL-3.0; see `LICENSE-upstream`. ohpane is GPL-3.0-or-later.
To update them, copy the two folders again from a newer upstream checkout.
`tools/coff_dlltool.rs` comes from the same repository (`rust-v4/tools/`).
