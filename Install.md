# Install

FastDownloader installs per Windows user. Administrator rights are not required. You need Windows 10 or Windows 11, 64-bit.

The file you send to another PC is `dist\FastDownloader-Setup-<version>.zip`, produced by `scripts\package_release.ps1`. Do not send a clone of this repository.

## Build the setup zip

On a machine with Rust and PowerShell, from the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package_release.ps1
```

The first run compiles a static release and, if they are missing, downloads yt-dlp and ffmpeg. It can take several minutes.

You get:

| Output | Use |
| --- | --- |
| `dist\FastDownloader-Setup-<version>.zip` | The file to install from |
| `dist\FastDownloader-Setup\` | The same files, unpacked |
| `dist\FastDownloader-Firefox-unsigned.zip` | Upload to addons.mozilla.org if you want a signed Firefox add-on |

A signed `*.xpi` placed in `scripts\installer\` is copied into the setup folder as `FastDownloader-firefox.xpi`.

## Install on a PC

1. Extract the zip (right-click, Extract All). Do not run `Install.bat` from inside the zip.
2. Double-click `Install.bat`.
3. If Windows shows “Windows protected your PC”, choose **More info**, then **Run anyway**. The program is not code-signed, so SmartScreen shows that warning.

The installer then:

- Copies the app to `%LOCALAPPDATA%\Programs\FastDownloader`
- Registers the native-messaging host for Chrome, Edge, Brave, Chromium, Opera, and Firefox, using this PC’s install path
- Adds Start menu and Desktop shortcuts
- Asks whether to start with Windows, in the tray (Enter means yes)
- Adds an entry under Settings, Apps, so it can be uninstalled
- Starts the app in the tray

A double-click of the shortcut opens the main window. If the extension starts the app, or Windows starts it at login, it stays in the tray and does not open the main window again when it is already running.

## Load the extension

Chrome and Edge cannot install this extension from the installer. Do this once. The installer opens the extensions page, opens the extension folder, and copies its path to the clipboard.

**Chrome, Brave, Opera, Chromium**

1. Open `chrome://extensions` (Brave: `brave://extensions`).
2. Turn on **Developer mode**.
3. **Load unpacked** and choose `%LOCALAPPDATA%\Programs\FastDownloader\extension`.
4. Pin the FastDownloader icon.

**Edge:** `edge://extensions`. Developer mode is on the left. Then Load unpacked, same folder.

Leave that folder where it is. The browser loads the extension from it. Do not delete or move it.

The extension id is `dbbmkgpjmnmfofpgjfnfcankdilecdjd` on every PC, because `manifest.json` contains a fixed key.

## Firefox

If the setup folder contains `FastDownloader-firefox.xpi`, `Install.bat` opens Firefox and you confirm **Add**.

Without a signed add-on, you can load it until Firefox exits:

1. Run `Install.bat` first, so the native host is registered.
2. Open `about:debugging`, choose **This Firefox**, then **Load Temporary Add-on**.
3. Select `manifest.json` inside the `extension-firefox` folder from the setup zip.

To ship a signed add-on:

1. Run `package_release.ps1` and upload `dist\FastDownloader-Firefox-unsigned.zip` at [addons.mozilla.org](https://addons.mozilla.org/) (Developer Hub, Submit a New Add-on, **On your own**).
2. Put the signed `.xpi` in `scripts\installer\`.
3. Run `package_release.ps1` again and use the new setup zip.

## Update

Extract the new zip and run `Install.bat` again. The download list and settings in `%APPDATA%\FastDownloader` stay. Then reload the extension card on `chrome://extensions` (the reload button on the FastDownloader card).

## Uninstall

Settings, Apps, FastDownloader, Uninstall. Or run `Uninstall.bat` from the setup folder.

The uninstaller asks before deleting the download list and settings. Files you already downloaded are not deleted. Remove the extension yourself on the browser’s extensions page.

## Where things are stored

| What | Path |
| --- | --- |
| Program | `%LOCALAPPDATA%\Programs\FastDownloader` |
| Extension the browser loads | `%LOCALAPPDATA%\Programs\FastDownloader\extension` |
| Download list, settings, torrent session | `%APPDATA%\FastDownloader` |
| Log | `%LOCALAPPDATA%\FastDownloader\debug.log` |

---

## วิธีติดตั้ง (ภาษาไทย)

ใช้ Windows 10 หรือ 11 แบบ 64 บิต ไม่ต้องใช้สิทธิ์ผู้ดูแลระบบ ไฟล์ที่ส่งไปเครื่องอื่นคือ `dist\FastDownloader-Setup-<เวอร์ชัน>.zip` จากสคริปต์ `scripts\package_release.ps1` ไม่ใช่โฟลเดอร์ซอร์สทั้งก้อน

### สร้างชุดติดตั้ง

ที่รากของ repo บนเครื่องที่มี Rust กับ PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package_release.ps1
```

ครั้งแรกจะคอมไพล์นาน เพราะลิงก์ runtime เข้าไปในตัวโปรแกรม เครื่องปลายทางจึงไม่ต้องลง Visual C++ Redistributable ถ้ายังไม่มี yt-dlp กับ ffmpeg สคริปต์จะดาวน์โหลดให้

ได้ไฟล์ `dist\FastDownloader-Setup-<เวอร์ชัน>.zip` และโฟลเดอร์ `dist\FastDownloader-Setup\` ข้างในมีโปรแกรม, extension, `Install.bat`, `Uninstall.bat` และคำอธิบายสั้นใน `README-TH.txt`

### ติดตั้ง

1. แตก zip ให้หมดก่อน (คลิกขวา แล้ว Extract All) อย่ารันจากในไฟล์ zip
2. ดับเบิลคลิก `Install.bat`
3. ถ้าขึ้น “Windows protected your PC” ให้กด **More info** แล้ว **Run anyway** เพราะโปรแกรมยังไม่ได้เซ็นลายเซ็นดิจิทัล

ตัวติดตั้งจะคัดลอกโปรแกรมไปที่ `%LOCALAPPDATA%\Programs\FastDownloader` ลงทะเบียนตัวเชื่อมกับ Chrome, Edge, Brave, Chromium, Opera และ Firefox สร้างทางลัดที่ Start Menu กับ Desktop ถามว่าจะเปิดพร้อม Windows ในถาดระบบไหม (กด Enter = ใช่) แล้วเปิดโปรแกรมไว้ในถาด

ดับเบิลคลิกทางลัดเองจะเปิดหน้าต่างหลัก ถ้า extension หรือ Windows เป็นคนสั่งเปิด และโปรแกรมทำงานอยู่แล้ว จะไม่เด้งหน้าต่างหลักซ้ำ

### ใส่ extension

Chrome กับ Edge ไม่ให้ตัวติดตั้งใส่ extension ให้เอง ทำครั้งเดียว ตัวติดตั้งเปิดหน้า extensions เปิดโฟลเดอร์ และคัดลอก path ไว้ให้แล้ว

1. เปิด Developer mode
2. กด Load unpacked แล้วเลือก `%LOCALAPPDATA%\Programs\FastDownloader\extension`
3. ปักหมุดไอคอน FastDownloader

Edge ใช้ `edge://extensions` สวิตช์ Developer mode อยู่ด้านซ้าย อย่าลบหรือย้ายโฟลเดอร์นี้หลังติดตั้ง

รหัส extension เป็น `dbbmkgpjmnmfofpgjfnfcankdilecdjd` ทุกเครื่อง เพราะกำหนดไว้ใน `manifest.json`

### Firefox

ถ้าในชุดติดตั้งมี `FastDownloader-firefox.xpi` ตัวติดตั้งจะเปิด Firefox ขึ้นมา กด Add ได้เลย

ถ้ายังไม่มีไฟล์ที่ Mozilla เซ็นแล้ว ใช้ชั่วคราวได้จนกว่าจะปิด Firefox: ติดตั้งโปรแกรมก่อน แล้วเปิด `about:debugging` เลือก This Firefox แล้ว Load Temporary Add-on เลือก `manifest.json` ในโฟลเดอร์ `extension-firefox`

ถ้าต้องการใส่ถาวร ให้อัปโหลด `dist\FastDownloader-Firefox-unsigned.zip` ที่ addons.mozilla.org แบบแจกเอง (On your own) เอาไฟล์ `.xpi` ที่ได้ไปไว้ใน `scripts\installer\` แล้วรัน `package_release.ps1` อีกครั้ง

### อัปเดตและถอนการติดตั้ง

อัปเดต: แตก zip ใหม่แล้วรัน `Install.bat` ทับได้ รายการดาวน์โหลดและการตั้งค่าอยู่ที่ `%APPDATA%\FastDownloader` ไม่หาย จากนั้นกดรีโหลดที่การ์ด extension

ถอนการติดตั้ง: Settings, Apps, FastDownloader, Uninstall หรือรัน `Uninstall.bat` ระบบจะถามก่อนลบรายการดาวน์โหลดและการตั้งค่า ไฟล์ที่โหลดเสร็จแล้วไม่ถูกลบ ส่วน extension ต้องลบเองในหน้า extensions

| สิ่งที่เก็บ | ที่อยู่ |
| --- | --- |
| ตัวโปรแกรม | `%LOCALAPPDATA%\Programs\FastDownloader` |
| Extension ที่เบราว์เซอร์โหลด | `%LOCALAPPDATA%\Programs\FastDownloader\extension` |
| รายการดาวน์โหลด การตั้งค่า torrent | `%APPDATA%\FastDownloader` |
| บันทึกการทำงาน | `%LOCALAPPDATA%\FastDownloader\debug.log` |
