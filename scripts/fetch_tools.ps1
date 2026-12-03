$ErrorActionPreference = "Stop"
$tools = Join-Path $PSScriptRoot "..\fast_downloader\tools"
New-Item -ItemType Directory -Force -Path $tools | Out-Null

$yt = Join-Path $tools "yt-dlp.exe"
Write-Host "Downloading yt-dlp..."
Invoke-WebRequest -Uri "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe" -OutFile $yt

$ffZip = Join-Path $env:TEMP "ffmpeg-essentials.zip"
Write-Host "Downloading ffmpeg essentials..."
Invoke-WebRequest -Uri "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip" -OutFile $ffZip
$ffOut = Join-Path $env:TEMP "ffmpeg-extract"
if (Test-Path $ffOut) { Remove-Item $ffOut -Recurse -Force }
Expand-Archive -Path $ffZip -DestinationPath $ffOut -Force
$ffExe = Get-ChildItem -Path $ffOut -Recurse -Filter ffmpeg.exe | Select-Object -First 1
if (-not $ffExe) { throw "ffmpeg.exe not found in archive" }
Copy-Item $ffExe.FullName (Join-Path $tools "ffmpeg.exe") -Force
Write-Host "Tools ready in $tools"
