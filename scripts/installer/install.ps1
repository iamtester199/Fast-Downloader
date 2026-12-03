# FastDownloader installer (per user, no admin rights needed).
# Run through Install.bat (it bypasses the PowerShell execution policy for this script only).
param([switch]$Quiet)
$ErrorActionPreference = "Stop"

$ExtensionId = "dbbmkgpjmnmfofpgjfnfcankdilecdjd"   # fixed by "key" in extension/manifest.json
$OldIds = @("fdlgafpefpbbeehpopjjnlkggopbkfml", "ngpampappnmepgilojfohadhhmbhlaek", "llbjbkhnmlidjebalopleeepgdfgcpec")
$HostName = "com.fastdownloader.app"

$src  = $PSScriptRoot
$dest = Join-Path $env:LOCALAPPDATA "Programs\FastDownloader"
$exe  = Join-Path $dest "fast_downloader.exe"
$hostExe = Join-Path $dest "fast_downloader_host.exe"

Write-Host ""
Write-Host "=== FastDownloader setup ===" -ForegroundColor Cyan
Write-Host "Install folder: $dest"

# Files from a downloaded zip are marked "from the internet"; unblock ours.
Get-ChildItem -Path $src -Recurse -File | Unblock-File -ErrorAction SilentlyContinue

# 1. Close a running copy (upgrade)
$running = Get-Process -Name "fast_downloader" -ErrorAction SilentlyContinue
if ($running) {
    Write-Host "Closing the running FastDownloader..."
    $running | Stop-Process -Force
    Start-Sleep -Milliseconds 800
}

# 2. Copy program + extension
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Copy-Item -Path (Join-Path $src "app\*") -Destination $dest -Recurse -Force
$extDest = Join-Path $dest "extension"
if (Test-Path $extDest) { Remove-Item $extDest -Recurse -Force }
Copy-Item -Path (Join-Path $src "extension") -Destination $extDest -Recurse -Force
Copy-Item -Path (Join-Path $src "uninstall.ps1") -Destination $dest -Force
Write-Host "[OK] Files copied"

# 3. Native messaging host manifests (point at THIS machine's install folder)
$origins = @("chrome-extension://$ExtensionId/") + ($OldIds | ForEach-Object { "chrome-extension://$_/" })
$chrome = [ordered]@{ name = $HostName; description = "FastDownloader Native Messaging Host"; path = $hostExe; type = "stdio"; allowed_origins = $origins }
$moz    = [ordered]@{ name = $HostName; description = "FastDownloader Native Messaging Host"; path = $hostExe; type = "stdio"; allowed_extensions = @("fastdownloader@tonec.rebuild") }
$chromeJson = Join-Path $dest "$HostName.json"
$mozJson    = Join-Path $dest "$HostName.moz.json"
$utf8 = New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllText($chromeJson, ($chrome | ConvertTo-Json -Depth 5), $utf8)
[IO.File]::WriteAllText($mozJson, ($moz | ConvertTo-Json -Depth 5), $utf8)

$browsers = [ordered]@{
    "Google Chrome"   = "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$HostName"
    "Microsoft Edge"  = "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$HostName"
    "Brave"           = "HKCU:\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\$HostName"
    "Vivaldi / Chromium" = "HKCU:\Software\Chromium\NativeMessagingHosts\$HostName"
    "Opera"           = "HKCU:\Software\Opera Software\NativeMessagingHosts\$HostName"
    "Firefox"         = "HKCU:\Software\Mozilla\NativeMessagingHosts\$HostName"
}
foreach ($b in $browsers.GetEnumerator()) {
    $file = if ($b.Key -eq "Firefox") { $mozJson } else { $chromeJson }
    New-Item -Path $b.Value -Force | Out-Null
    Set-ItemProperty -Path $b.Value -Name "(default)" -Value $file
}
Write-Host "[OK] Browser bridge registered (Chrome, Edge, Brave, Chromium, Opera, Firefox)"

# 4. Shortcuts
$shell = New-Object -ComObject WScript.Shell
$startMenu = Join-Path ([Environment]::GetFolderPath("Programs")) "FastDownloader.lnk"
$desktop   = Join-Path ([Environment]::GetFolderPath("Desktop")) "FastDownloader.lnk"
foreach ($lnkPath in @($startMenu, $desktop)) {
    $lnk = $shell.CreateShortcut($lnkPath)
    $lnk.TargetPath = $exe
    $lnk.WorkingDirectory = $dest
    $lnk.IconLocation = "$exe,0"
    $lnk.Save()
}
Write-Host "[OK] Shortcuts: Start menu + Desktop"

# 5. Start with Windows (in the system tray)
$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$autostart = $true
if (-not $Quiet) {
    $ans = Read-Host "Start FastDownloader in the system tray when Windows starts? [Y/n]"
    $autostart = -not ($ans -match '^(n|no)$')
}
if ($autostart) {
    Set-ItemProperty -Path $runKey -Name "FastDownloader" -Value "`"$exe`" --tray"
    Write-Host "[OK] Starts with Windows (tray)"
} else {
    Remove-ItemProperty -Path $runKey -Name "FastDownloader" -ErrorAction SilentlyContinue
}

# 6. Apps & features entry (uninstall)
$version = (Get-Item $exe).VersionInfo.ProductVersion
$uninstKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FastDownloader"
New-Item -Path $uninstKey -Force | Out-Null
$uninstallCmd = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$dest\uninstall.ps1`""
@{
    DisplayName = "FastDownloader"; DisplayVersion = "$version"; Publisher = "FastDownloader"
    DisplayIcon = "$exe,0"; InstallLocation = $dest; UninstallString = $uninstallCmd
    NoModify = 1; NoRepair = 1
}.GetEnumerator() | ForEach-Object {
    $type = if ($_.Value -is [int]) { "DWord" } else { "String" }
    New-ItemProperty -Path $uninstKey -Name $_.Key -Value $_.Value -PropertyType $type -Force | Out-Null
}
Write-Host "[OK] Listed in Settings > Apps (for uninstall)"

# 7. Browser extension: Chrome/Edge only allow store extensions to install themselves,
#    so the user loads the unpacked folder once (its ID is fixed, the bridge already trusts it).
Write-Host ""
Write-Host "=== Last step: add the browser extension (once) ===" -ForegroundColor Yellow
Write-Host " 1. In the browser that just opened: turn ON 'Developer mode' (top right)"
Write-Host " 2. Click 'Load unpacked' and choose this folder:"
Write-Host "      $extDest" -ForegroundColor Green
Write-Host "    (the folder path is also on your clipboard)"
Write-Host " 3. Pin the FastDownloader icon in the toolbar"
Set-Clipboard -Value $extDest -ErrorAction SilentlyContinue
Start-Process explorer.exe $extDest
$chromePath = @("$env:ProgramFiles\Google\Chrome\Application\chrome.exe", "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe", "$env:LOCALAPPDATA\Google\Chrome\Application\chrome.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
$edgePath = @("${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if ($chromePath) { Start-Process $chromePath "chrome://extensions" }
elseif ($edgePath) { Start-Process $edgePath "edge://extensions" }

# Firefox: a signed .xpi (from addons.mozilla.org) is installed by opening it in Firefox.
$xpi = Join-Path $src "FastDownloader-firefox.xpi"
$firefoxPath = @("$env:ProgramFiles\Mozilla Firefox\firefox.exe", "${env:ProgramFiles(x86)}\Mozilla Firefox\firefox.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if ($firefoxPath -and (Test-Path $xpi)) {
    $xpiDest = Join-Path $dest "FastDownloader-firefox.xpi"
    Copy-Item $xpi $xpiDest -Force
    Write-Host ""
    Write-Host "Firefox: click 'Add' in the Firefox window that opens." -ForegroundColor Yellow
    Start-Process $firefoxPath "`"$xpiDest`""
}

# 8. Start the app (tray)
Start-Process $exe "--tray"
Write-Host ""
Write-Host "Done. FastDownloader is running in the system tray." -ForegroundColor Cyan
if (-not $Quiet) { Read-Host "Press Enter to close" | Out-Null }
