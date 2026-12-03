# FastDownloader

Windows download manager. It pulls files over multiple connections, downloads video with yt-dlp, handles torrents, and takes downloads from Chrome, Edge, Brave, Opera, and Firefox through a browser extension.

The interface is English or Thai. The app is a native Rust program (Slint). It does not use Electron.

## What it does

- Multi-connection HTTP downloads, with a per-download speed limit
- Video downloads (YouTube and other sites yt-dlp supports), merged with the bundled ffmpeg
- BitTorrent, including magnets
- Browser extension: catch file downloads, and a button on HTML5 videos
- System tray, optional start with Windows, and a per-user install that does not need administrator rights

## Requirements

- Windows 10 or Windows 11, 64-bit
- To build from source: [Rust](https://rustup.rs/) (stable, 2024 edition) and PowerShell

The packaged build links the C runtime statically, so a PC that only runs the installer does not need the Visual C++ Redistributable.

## Install

Users should install from a setup zip, not by cloning this repo. Build that zip with the script below, or download it from this repository’s Releases page once a release is published. Steps for the zip, the extension, Firefox, updates, and uninstall are in [Install.md](Install.md).

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package_release.ps1
```

That writes `dist\FastDownloader-Setup-<version>.zip`.

## Build from source

From the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\fetch_tools.ps1
cargo build --release --manifest-path fast_downloader\Cargo.toml
```

`fetch_tools.ps1` downloads `yt-dlp.exe` and `ffmpeg.exe` into `fast_downloader\tools\`. Video downloads need both files next to the program, under `tools\`.

Run `fast_downloader\target\release\fast_downloader.exe`. For the extension while developing, register the native host with `browser_extension\install_browser_integration.bat`, then load `browser_extension` as an unpacked extension. That batch file points the host at your build; the setup zip does this itself on the target PC.

## Repository layout

| Path | What it is |
| --- | --- |
| `fast_downloader\` | The app and `fast_downloader_host` (native messaging) |
| `fast_downloader\src\engine\` | HTTP download engine |
| `fast_downloader\src\i18n\` | One file per UI language (`en.rs`, `th.rs`) |
| `fast_downloader\ui\` | Slint interface |
| `browser_extension\` | Manifest V3 extension. Strings live in `_locales\en` and `_locales\th` |
| `scripts\package_release.ps1` | Release build and setup zip |
| `scripts\installer\` | `Install.bat` / `Uninstall.bat` copied into the zip |

## Data and logs

| What | Where |
| --- | --- |
| Downloads list, settings, torrent session | `%APPDATA%\FastDownloader` |
| Log | `%LOCALAPPDATA%\FastDownloader\debug.log` |

Set `FD_DEBUG=1` before launch for extra download tracing in that log.

Downloaded files stay in the folder you chose (Downloads, unless you change it). Uninstall does not delete them.

## Browser extension

The extension id is fixed in `manifest.json`, so the native-messaging host can allow that id on every PC. Chrome and Edge will not install an unpacked extension by themselves; each user loads the `extension` folder once. See [Install.md](Install.md).

Firefox only keeps an extension after restart when Mozilla has signed it. `package_release.ps1` also writes `dist\FastDownloader-Firefox-unsigned.zip` for upload to [addons.mozilla.org](https://addons.mozilla.org/).

## License

This repository does not include a license file yet. All rights reserved by the copyright holder until one is added.
