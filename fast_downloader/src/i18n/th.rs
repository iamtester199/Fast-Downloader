//! ไทย. เพิ่มคีย์ที่นี่และในไฟล์ภาษาอื่นทุกไฟล์ ตามลำดับเดียวกัน.

pub const STRINGS: &[(&str, &str)] = &[
    ("app_title", "FastDownloader"),
    ("settings", "ตั้งค่า"),
    ("start_download", "เริ่มดาวน์โหลด"),
    ("download_later", "ดาวน์โหลดภายหลัง"),
    ("cancel", "ยกเลิก"),
    ("save", "บันทึก"),
    ("merging", "กำลังรวมเสียงและวิดีโอ…"),
    ("drm_refused", "ไม่สามารถดาวน์โหลดสตรีมที่ป้องกันได้"),
    ("tools_missing", "ไม่พบ yt-dlp หรือ ffmpeg ในโฟลเดอร์ tools"),
    ("yt_dlp_updating", "กำลังอัปเดต yt-dlp เบื้องหลัง…"),
    ("yt_dlp_auto_update", "อัปเดต yt-dlp อัตโนมัติเบื้องหลัง"),
    ("yt_dlp_check_now", "ตรวจสอบเลย"),
    ("category_video", "วิดีโอ"),
    ("theme", "ธีม"),
    ("theme_dark", "มืด"),
    ("theme_light", "สว่าง"),
    ("language", "ภาษา"),
    ("default_folder", "โฟลเดอร์บันทึกเริ่มต้น"),
    ("threads", "จำนวนการเชื่อมต่อ"),
    ("interception", "ดักดาวน์โหลดจากเบราว์เซอร์"),
    ("video_min_size", "ซ่อนปุ่มวิดีโอถ้าเล็กกว่า (KB)"),
    ("max_concurrent", "ดาวน์โหลดพร้อมกันสูงสุด"),
    ("speed_limit", "จำกัดความเร็ว (ไบต์/วินาที, 0 = ไม่จำกัด)"),
    ("source_youtube", "YouTube"),
    ("source_facebook", "Facebook"),
    ("source_direct", "มีเดียโดยตรง"),
    ("quality", "ความละเอียด"),
    ("connecting", "กำลังเชื่อมต่อ…"),
    ("downloading", "กำลังดาวน์โหลด…"),
    ("completed", "เสร็จสิ้น"),
    ("ready", "พร้อม"),
    ("file_types", "นามสกุลไฟล์ที่ดักจับ"),
    ("scheduler", "ลองดาวน์โหลดที่ล้มเหลวใหม่อัตโนมัติ"),
    ("search", "ค้นหาการดาวน์โหลด…"),
];

pub fn get(key: &str) -> Option<&'static str> {
    STRINGS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}
