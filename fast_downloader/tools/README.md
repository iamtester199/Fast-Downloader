# FastDownloader tools

Place these binaries next to the built app (copied to the same folder as `fast_downloader.exe` under `tools/`):

- `yt-dlp.exe` — YouTube / Facebook video resolution
- `ffmpeg.exe` — audio/video remux (`-c copy`)

Developer helper:

```powershell
powershell -ExecutionPolicy Bypass -File ..\..\scripts\fetch_tools.ps1
```

The app also auto-updates `yt-dlp.exe` in the background when enabled in Settings.
