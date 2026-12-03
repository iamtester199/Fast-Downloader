@echo off
setlocal

set HOST_JSON=%~dp0com.fastdownloader.app.json
set HOST_MOZ_JSON=%~dp0com.fastdownloader.app.moz.json

echo [FastDownloader] Registering Native Messaging Host for Chrome, Edge, Brave, and Firefox...

:: Google Chrome
reg add "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.fastdownloader.app" /ve /t REG_SZ /d "%HOST_JSON%" /f >nul 2>&1
if %errorlevel% equ 0 (echo  [OK] Google Chrome registered) else (echo  [FAIL] Google Chrome registration failed)

:: Microsoft Edge
reg add "HKCU\Software\Microsoft\Edge\NativeMessagingHosts\com.fastdownloader.app" /ve /t REG_SZ /d "%HOST_JSON%" /f >nul 2>&1
if %errorlevel% equ 0 (echo  [OK] Microsoft Edge registered) else (echo  [FAIL] Microsoft Edge registration failed)

:: Brave Browser
reg add "HKCU\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.fastdownloader.app" /ve /t REG_SZ /d "%HOST_JSON%" /f >nul 2>&1
if %errorlevel% equ 0 (echo  [OK] Brave Browser registered) else (echo  [FAIL] Brave Browser registration failed)

:: Chromium Default
reg add "HKCU\Software\Chromium\NativeMessagingHosts\com.fastdownloader.app" /ve /t REG_SZ /d "%HOST_JSON%" /f >nul 2>&1
if %errorlevel% equ 0 (echo  [OK] Chromium registered) else (echo  [FAIL] Chromium registration failed)

:: Mozilla Firefox
reg add "HKCU\Software\Mozilla\NativeMessagingHosts\com.fastdownloader.app" /ve /t REG_SZ /d "%HOST_MOZ_JSON%" /f >nul 2>&1
if %errorlevel% equ 0 (echo  [OK] Mozilla Firefox registered) else (echo  [FAIL] Mozilla Firefox registration failed)

echo.
echo [Done] FastDownloader Native Messaging Host is fully registered!
echo You can now load the extension in developer mode in Chrome / Edge / Brave / Firefox.
pause

