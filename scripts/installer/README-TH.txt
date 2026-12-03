FastDownloader — วิธีติดตั้ง
================================

ต้องใช้: Windows 10 หรือ 11 (64 บิต) ไม่ต้องมีสิทธิ์ Admin

1) แตกไฟล์ zip ทั้งโฟลเดอร์ก่อน (คลิกขวา > Extract All) อย่ารันจากในไฟล์ zip

2) ดับเบิลคลิก Install.bat
   - ถ้า Windows ขึ้นกรอบสีฟ้า "Windows protected your PC" ให้กด More info > Run anyway
     (โปรแกรมยังไม่ได้ลงลายเซ็นดิจิทัล จึงขึ้นคำเตือนนี้)
   - ตัวติดตั้งจะ
       * คัดลอกโปรแกรมไปที่ %LOCALAPPDATA%\Programs\FastDownloader
       * ลงทะเบียนตัวเชื่อมกับเบราว์เซอร์ (Chrome, Edge, Brave, Opera, Firefox)
       * สร้าง shortcut ที่ Start Menu และ Desktop
       * ถามว่าจะให้เปิดพร้อม Windows ใน system tray ไหม (กด Enter = ใช่)
       * เพิ่มรายการใน Settings > Apps เพื่อถอนการติดตั้งได้

3) ติดตั้ง extension (ทำครั้งเดียว) — ตัวติดตั้งจะเปิดหน้า chrome://extensions
   และเปิดโฟลเดอร์ extension ให้ พร้อมคัดลอก path ไว้ใน clipboard แล้ว
   - เปิด Developer mode (มุมขวาบน)
   - กด Load unpacked แล้วเลือกโฟลเดอร์
       %LOCALAPPDATA%\Programs\FastDownloader\extension
   - กดรูปหมุดเพื่อปัก icon FastDownloader ไว้บนแถบเครื่องมือ
   Edge: ใช้ edge://extensions แล้วทำแบบเดียวกัน (สวิตช์ Developer mode อยู่ด้านซ้าย)

   อย่าลบหรือย้ายโฟลเดอร์ extension หลังติดตั้ง เบราว์เซอร์โหลด extension จากโฟลเดอร์นี้โดยตรง

Firefox
- ถ้าในชุดติดตั้งมีไฟล์ FastDownloader-firefox.xpi ตัวติดตั้งจะเปิด Firefox ขึ้นมาให้ กด Add ได้เลย
- ถ้าไม่มีไฟล์นี้ (ยังไม่ได้ลงลายเซ็นกับ Mozilla) ลองใช้ชั่วคราวได้ที่ about:debugging
  > This Firefox > Load Temporary Add-on > เลือก manifest.json ในโฟลเดอร์ extension-firefox
  (จะหายเมื่อปิด Firefox)

ข้อมูลของโปรแกรม
- รายการดาวน์โหลด/การตั้งค่า/torrent session: %APPDATA%\FastDownloader
- Log: %LOCALAPPDATA%\FastDownloader\debug.log

อัปเดตเวอร์ชันใหม่: แตก zip ใหม่แล้วรัน Install.bat ทับได้เลย (ข้อมูลเดิมอยู่ครบ)
แล้วไปที่ chrome://extensions กดปุ่มรีโหลด (ลูกศรวน) ที่การ์ด FastDownloader

ถอนการติดตั้ง: Settings > Apps > FastDownloader > Uninstall
(หรือรัน Uninstall.bat) — ระบบจะถามก่อนว่าจะลบรายการดาวน์โหลด/การตั้งค่าด้วยไหม
ไฟล์ที่ดาวน์โหลดไว้จะไม่ถูกลบ
