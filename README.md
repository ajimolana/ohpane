<p align="center">
  <img src="app/assets/ohpane-512.png" width="96" alt="ohpane icon">
</p>

<h1 align="center">ohpane</h1>

<p align="center">Mirror and control your iPhone from a Windows PC, over USB or Wi-Fi. Free and open source.</p>

<p align="center">
  <a href="https://github.com/ajimolana/ohpane/releases/latest"><img src="https://img.shields.io/badge/Download_for_Windows-48484a?style=for-the-badge&logo=data:image/svg%2Bxml;base64,PHN2ZyB4bWxucz0naHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmcnIHZpZXdCb3g9JzAgMCAyNCAyNCc+PHBhdGggZmlsbD0nd2hpdGUnIGQ9J00wIDBoMTEuMnYxMS4ySDB6TTEyLjggMEgyNHYxMS4ySDEyLjh6TTAgMTIuOGgxMS4yVjI0SDB6TTEyLjggMTIuOEgyNFYyNEgxMi44eicvPjwvc3ZnPg==" height="36" alt="Download for Windows"></a>
</p>

<p align="center">
  <img src=".github/screenshot.jpg" width="100%" alt="ohpane on a Windows 11 desktop, showing an iPhone's Home Screen in a phone-shaped window">
</p>

ohpane shows the iPhone's screen in a window shaped like the phone, with the phone's sound playing on the PC. You control it with the mouse, touchpad and keyboard.

- Connect over a USB cable, or over Wi-Fi after you have connected once with the cable.
- Click to tap, drag to swipe, and use the mouse wheel or touchpad to scroll.
- Type into the iPhone with the PC keyboard.
- Home, power, volume and unlock buttons are in a bar that appears when the cursor nears the top of the window.
- Unlock with a saved passcode. The passcode is kept on this PC, encrypted for your Windows account only.
- The window takes the shape of your iPhone model, notch or Dynamic Island included.

ohpane is not made by Apple and is not affiliated with Apple Inc. iPhone is a trademark of Apple Inc.

## Requirements

- Windows 10 or 11, 64-bit.
- An iPhone on iOS 27 or later. Older versions do not offer the screen service ohpane uses.
- **Apple Devices**, free in the Microsoft Store (iTunes works too). You install it once. It adds the driver Windows needs to talk to an iPhone, and you never have to open it.
- **HEVC Video Extensions** from the Microsoft Store, which Windows uses to decode the iPhone's video. Many PCs already have them from the manufacturer. Install them if the iPhone connects but the picture stays black.

## Getting started

1. Download the latest release zip from the [Releases page](https://github.com/ajimolana/ohpane/releases).
2. Extract it to a folder and run `ohpane.exe`. Keep `zlaac.dll` next to it: it decodes the iPhone's sound.
3. Plug in the iPhone and unlock it. When it asks "Trust This Computer?", tap **Trust**.
4. On the iPhone, turn on **Settings > Privacy & Security > Developer Mode**, then restart the iPhone when asked.

The iPhone screen appears in the window. If it does not, click **How to connect** in the window.

If the Developer Mode switch is not in Settings, plug the iPhone in with ohpane open: ohpane makes the switch appear.

The first time an iPhone connects, ohpane installs Apple's Developer Disk Image on it. Xcode does the same on a Mac. It needs an internet connection and about a minute, and it happens only once, because the image stays on the iPhone after restarts. ohpane downloads the image files (about 17 MB) from the public [DeveloperDiskImage](https://github.com/doronz88/DeveloperDiskImage) repository and keeps them in `%LOCALAPPDATA%\ohpane\ddi`. Apple's signing server then personalises the image for your iPhone, and the iPhone refuses any image without that signature.

The release is not code-signed, so on first launch Windows may show "Windows protected your PC". Choose **More info**, then **Run anyway**.

### Updating and uninstalling

- To update, close ohpane and replace the files in its folder with those from the new release zip. Your settings are kept.
- To uninstall, delete the ohpane folder and `%LOCALAPPDATA%\ohpane`. That folder holds the Wi-Fi pairing, the window position, the volume, the downloaded Developer Disk Image and the saved passcode, which is encrypted for your Windows account. Then, on the iPhone, remove ohpane in Settings > Developer > Paired Computers, if that list is shown.

ohpane installs nothing outside its own folder and `%LOCALAPPDATA%\ohpane`. It does not run in the background when its window is closed.

### Wi-Fi

Wi-Fi is convenient but less smooth than the cable, depending on your network. For the best experience, use USB.

Once the iPhone has connected by cable, ohpane also pairs it for Wi-Fi by itself. After that you can unplug the cable. Keep the iPhone and the PC on the same Wi-Fi network, with the iPhone unlocked, and ohpane finds it.

If you remove ohpane from the iPhone's paired computers, plug the cable in once. ohpane then pairs again by itself.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| Alt+H | Home |
| Alt+L | Lock (side button) |
| Alt+U | Unlock with the saved passcode |
| Alt+P | Set or change the saved passcode |
| Alt+A | iPhone sound on this PC on or off |

## Building from source

ohpane is written in Rust and builds with the GNU toolchain for `x86_64-pc-windows-gnu`. This target is set in `.cargo/config.toml`, so no Visual Studio is needed.

1. Install Rust with `rustup`, then add the target:

   ```
   rustup target add x86_64-pc-windows-gnu
   ```

2. The GNU target needs `dlltool.exe` for its Windows imports. Build the small pure-Rust stand-in that comes with this repository:

   ```
   rustc -O --edition 2021 tools/coff_dlltool.rs -o %USERPROFILE%\.cargo\bin\dlltool.exe
   ```

3. Build:

   ```
   cargo build --release
   ```

   The app is `target/x86_64-pc-windows-gnu/release/ohpane.exe`.

4. Run the tests:

   ```
   cargo test --release
   ```

PC sound needs `zlaac.dll`, ohpane's AAC decoder. Its source is in `tools/zlaac/`. To build it, open an MSYS2 MINGW64 shell, install the tools with `pacman -S mingw-w64-x86_64-gcc make diffutils tar xz`, and run `tools/zlaac/build.sh`. The script downloads the official FFmpeg release, checks its checksum, and puts the DLL in `app/runtime/`. The app build then copies it next to `ohpane.exe`. Without it, ohpane works but plays no sound.

`phone-cli` is a command-line tool for testing the connection, input and streaming without the window. Its commands are listed at the top of `crates/cli/src/main.rs`.

## Layout

| Path | Contents |
| --- | --- |
| `app/` | The window: UI (Slint), video presentation, audio, input from the PC |
| `crates/engine/` | iPhone connection (USB and Wi-Fi), screen stream, input |
| `crates/cli/` | `phone-cli` |
| `vendor/` | HEVC decoding and audio output, from iPhone Link (see `vendor/README.md`) |
| `tools/` | `coff_dlltool.rs`; `zlaac/`, the AAC decoder DLL and its build script |

## Credits

- [iPhone Link](https://github.com/kelvindaniyar/iphone-link) by Kelvin Daniyar (GPL-3.0). The video decoding and audio output in `vendor/` come from it, as does `tools/coff_dlltool.rs`.
- [idevice](https://github.com/jkcoxson/idevice) by Jackson Coxson (MIT). It talks to the iPhone over USB and over the network.
- [Slint](https://slint.dev) (used under GPL-3.0) for the user interface.
- [FFmpeg](https://ffmpeg.org) (LGPL-2.1-or-later), used by the AAC audio decoder.

See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for all components and their licenses.

## Author

Made by [Maulana Raji Shofil Fuadi](https://maulworks.vercel.app).

## License

ohpane is free software, licensed under the GNU General Public License, version 3 or (at your option) any later version. See [LICENSE](LICENSE).
