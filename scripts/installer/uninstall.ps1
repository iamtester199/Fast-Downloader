# FastDownloader uninstaller (per user). Keeps your download list / settings unless you say so.
$ErrorActionPreference = "SilentlyContinue"
$HostName = "com.fastdownloader.app"
$dest = Join-Path $env:LOCALAPPDATA "Programs\FastDownloader"
$data = Join-Path $env:APPDATA "FastDownloader"

# Run from a temp copy so the install folder can be deleted.
if ($PSScriptRoot -and ($PSScriptRoot.TrimEnd('\') -ieq $dest.TrimEnd('\'))) {
    $tmp = Join-Path $env:TEMP "FastDownloader-uninstall.ps1"
    Copy-Item $PSCommandPath $tmp -Force
    Start-Process powershell.exe "-NoProfile -ExecutionPolicy Bypass -File `"$tmp`""
    exit
}

Write-Host "=== Uninstall FastDownloader ===" -ForegroundColor Cyan
Get-Process -Name "fast_downloader", "fast_downloader_host" | Stop-Process -Force
Start-Sleep -Milliseconds 800

foreach ($k in @(
    "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$HostName",
    "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$HostName",
    "HKCU:\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\$HostName",
    "HKCU:\Software\Chromium\NativeMessagingHosts\$HostName",
    "HKCU:\Software\Opera Software\NativeMessagingHosts\$HostName",
    "HKCU:\Software\Mozilla\NativeMessagingHosts\$HostName",
    "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FastDownloader")) {
    Remove-Item -Path $k -Recurse -Force
}
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "FastDownloader"
Remove-Item (Join-Path ([Environment]::GetFolderPath("Programs")) "FastDownloader.lnk") -Force
Remove-Item (Join-Path ([Environment]::GetFolderPath("Desktop")) "FastDownloader.lnk") -Force
Remove-Item $dest -Recurse -Force
Write-Host "[OK] Program removed"

$ans = Read-Host "Also delete your download list, settings and torrent session ($data)? Downloaded files are kept. [y/N]"
if ($ans -match '^(y|yes)$') {
    Remove-Item $data -Recurse -Force
    Remove-Item (Join-Path $env:LOCALAPPDATA "FastDownloader") -Recurse -Force
    Write-Host "[OK] Data removed"
}
Write-Host "Remove the browser extension yourself: chrome://extensions > FastDownloader > Remove"
Read-Host "Press Enter to close" | Out-Null
