//! English. Add a key here and in every other language file, in the same order.

pub const STRINGS: &[(&str, &str)] = &[
    ("app_title", "FastDownloader"),
    ("settings", "Settings"),
    ("start_download", "Start download"),
    ("download_later", "Download later"),
    ("cancel", "Cancel"),
    ("save", "Save"),
    ("merging", "Merging audio and video…"),
    ("drm_refused", "This protected stream cannot be downloaded."),
    ("tools_missing", "yt-dlp or ffmpeg was not found in the tools folder."),
    ("yt_dlp_updating", "Updating yt-dlp in the background…"),
    ("yt_dlp_auto_update", "Update yt-dlp automatically in the background"),
    ("yt_dlp_check_now", "Check now"),
    ("category_video", "Video"),
    ("theme", "Theme"),
    ("theme_dark", "Dark"),
    ("theme_light", "Light"),
    ("language", "Language"),
    ("default_folder", "Default save folder"),
    ("threads", "Connections"),
    ("interception", "Browser interception"),
    ("video_min_size", "Hide video button below (KB)"),
    ("max_concurrent", "Max concurrent downloads"),
    ("speed_limit", "Speed limit (bytes/sec, 0 = unlimited)"),
    ("source_youtube", "YouTube"),
    ("source_facebook", "Facebook"),
    ("source_direct", "Direct media"),
    ("quality", "Quality"),
    ("connecting", "Connecting…"),
    ("downloading", "Downloading…"),
    ("completed", "Completed"),
    ("ready", "Ready"),
    ("file_types", "Intercepted file types"),
    ("scheduler", "Auto-retry failed downloads"),
    ("search", "Search downloads…"),
];

pub fn get(key: &str) -> Option<&'static str> {
    STRINGS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}
