# Build the installer package: dist\FastDownloader-Setup\ and dist\FastDownloader-Setup-<version>.zip
# Usage (PowerShell, from anywhere):  powershell -ExecutionPolicy Bypass -File scripts\package_release.ps1
$ErrorActionPreference = "Stop"
$root = Resolve-Path (Join-Path $PSScriptRoot "..")
$fd   = Join-Path $root "fast_downloader"
$ext  = Join-Path $root "browser_extension"
$inst = Join-Path $PSScriptRoot "installer"
$out  = Join-Path $root "dist\FastDownloader-Setup"
$toolsSrc = Join-Path $fd "tools"

Write-Host "== FastDownloader installer package =="

# Release build with the C runtime linked in (+crt-static), so the target PC does
# not need the Visual C++ Redistributable. Separate target dir: switching RUSTFLAGS
# would otherwise rebuild the normal dev build every time.
$oldTarget = $env:CARGO_TARGET_DIR; $oldFlags = $env:RUSTFLAGS
$env:CARGO_TARGET_DIR = Join-Path $fd "target\dist"
$env:RUSTFLAGS = "-C target-feature=+crt-static"
try {
    cargo build --release --manifest-path (Join-Path $fd "Cargo.toml")
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
    $env:CARGO_TARGET_DIR = $oldTarget; $env:RUSTFLAGS = $oldFlags
}
$release = Join-Path $fd "target\dist\release"
$exe = Join-Path $release "fast_downloader.exe"
$hostExe = Join-Path $release "fast_downloader_host.exe"
foreach ($f in @($exe, $hostExe)) { if (-not (Test-Path $f)) { throw "Missing $f" } }

$yt = Join-Path $toolsSrc "yt-dlp.exe"
$ff = Join-Path $toolsSrc "ffmpeg.exe"
if (-not (Test-Path $yt) -or -not (Test-Path $ff)) {
    Write-Host "Fetching yt-dlp / ffmpeg..."
    & (Join-Path $PSScriptRoot "fetch_tools.ps1")
}

if (Test-Path $out) { Remove-Item $out -Recurse -Force }
$app = Join-Path $out "app"
New-Item -ItemType Directory -Force -Path (Join-Path $app "tools") | Out-Null
Copy-Item $exe, $hostExe $app -Force
Copy-Item $yt, $ff (Join-Path $app "tools") -Force

# Extension (unpacked) without the developer-only host files
$extOut = Join-Path $out "extension"
New-Item -ItemType Directory -Force -Path $extOut | Out-Null
Get-ChildItem $ext -File | Where-Object { $_.Extension -notin @(".bat", ".json") -or $_.Name -eq "manifest.json" } |
    ForEach-Object { Copy-Item $_.FullName $extOut -Force }
foreach ($d in @("icons", "_locales")) { Copy-Item (Join-Path $ext $d) (Join-Path $extOut $d) -Recurse -Force }

Copy-Item (Join-Path $inst "*") $out -Force

# Firefox variant: Firefox runs MV3 background *scripts* (no service worker) and
# does not know Chrome's "key". Zip it for signing at addons.mozilla.org.
$ffDir = Join-Path $root "dist\extension-firefox"
if (Test-Path $ffDir) { Remove-Item $ffDir -Recurse -Force }
Copy-Item $extOut $ffDir -Recurse -Force
$mf = Get-Content (Join-Path $ffDir "manifest.json") -Raw -Encoding UTF8 | ConvertFrom-Json
$mf.PSObject.Properties.Remove("key")
$mf.background = [pscustomobject]@{ scripts = @("background.js") }
$mf.browser_specific_settings.gecko.strict_min_version = "115.0"
$mf.browser_specific_settings.gecko | Add-Member -NotePropertyName data_collection_permissions -NotePropertyValue ([pscustomobject]@{ required = @("none") }) -Force
[IO.File]::WriteAllText((Join-Path $ffDir "manifest.json"), ($mf | ConvertTo-Json -Depth 10), (New-Object System.Text.UTF8Encoding($false)))
$ffZip = Join-Path $root "dist\FastDownloader-Firefox-unsigned.zip"
if (Test-Path $ffZip) { Remove-Item $ffZip -Force }
Compress-Archive -Path (Join-Path $ffDir "*") -DestinationPath $ffZip -Force
Copy-Item $ffDir (Join-Path $out "extension-firefox") -Recurse -Force
# A signed copy (from addons.mozilla.org) placed in scripts\installer is shipped
# and installed into Firefox by Install.bat.
$signed = Get-ChildItem $inst -Filter "*.xpi" -ErrorAction SilentlyContinue | Select-Object -First 1
if ($signed) { Copy-Item $signed.FullName (Join-Path $out "FastDownloader-firefox.xpi") -Force }

$version = (Get-Item $exe).VersionInfo.ProductVersion
if (-not $version) { $version = "dev" }
$zip = Join-Path $root "dist\FastDownloader-Setup-$version.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path $out -DestinationPath $zip -Force

Write-Host ""
Write-Host "Package ready:" -ForegroundColor Cyan
Write-Host "  Folder: $out"
Write-Host "  Zip:    $zip   <- send this file"
Write-Host "  Firefox (upload to addons.mozilla.org to get it signed): $ffZip"
