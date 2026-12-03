@echo off
setlocal

echo [FastDownloader] Removing Native Messaging Host registrations...

reg delete "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.fastdownloader.app" /f >nul 2>&1
reg delete "HKCU\Software\Microsoft\Edge\NativeMessagingHosts\com.fastdownloader.app" /f >nul 2>&1
reg delete "HKCU\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.fastdownloader.app" /f >nul 2>&1
reg delete "HKCU\Software\Chromium\NativeMessagingHosts\com.fastdownloader.app" /f >nul 2>&1
reg delete "HKCU\Software\Mozilla\NativeMessagingHosts\com.fastdownloader.app" /f >nul 2>&1

echo [Done] Registrations removed cleanly.
pause

