use crate::db::Database;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

impl Theme {
    pub fn as_str(&self) -> &'static str {
        match self {
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "light" => Theme::Light,
            _ => Theme::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    En,
    Th,
}

impl Locale {
    pub fn as_str(&self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::Th => "th",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "th" => Locale::Th,
            _ => Locale::En,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub theme: Theme,
    pub locale: Locale,
    pub default_save_dir: String,
    pub default_threads: u32,
    pub interception_enabled: bool,
    pub video_min_size_kb: u32,
    pub max_concurrent_downloads: u32,
    pub speed_limit_bps: u64,
    pub yt_dlp_auto_update: bool,
    pub yt_dlp_version: String,
    pub yt_dlp_last_check_at: String,
    pub yt_dlp_last_update_status: String,
    pub scheduler_enabled: bool,
    /// Comma/space separated extensions for browser link interception.
    pub file_types: String,
    pub torrent_listen_port: u16,
    pub torrent_dht: bool,
    pub torrent_seed_ratio: f32,
    pub torrent_seed_mins: u32,
    /// Keep seeding after a torrent finishes (its files stay in use while seeding).
    /// Off: finished torrents are released at once so the files can be opened.
    pub torrent_keep_seeding: bool,
    // ── General & integration (Master Spec §6.4) ──
    /// Browser-extension endpoint port shown in Settings (native messaging uses the named pipe).
    pub ipc_port: u16,
    pub bypass_alt: bool,
    pub force_ctrl_shift: bool,
    /// `key=folder` lines; key = domain or category (see `scheduler::resolve_auto_folder`).
    pub auto_folder_rules: String,
    // ── HTTP engine ──
    pub chunk_stealing: bool,
    pub user_agent: String,
    /// `http://host:port` or `socks5://host:port`; empty = direct.
    pub proxy: String,
    /// `domain=cookie string` lines, applied when a request has no cookies.
    pub site_logins: String,
    // ── BitTorrent engine ──
    pub torrent_upnp: bool,
    pub torrent_pex: bool,
    pub torrent_lpd: bool,
    /// "Allow" | "Force" | "Disable"
    pub torrent_encryption: String,
    // ── Smart speed limiter ──
    pub upload_limit_bps: u64,
    /// Automatic Idle Boost.
    pub smart_limit_enabled: bool,
    pub smart_limit_active_bps: u64,
    pub idle_unlock_secs: u32,
    // ── Scheduler ──
    pub scheduler_queues: Vec<crate::scheduler::SchedulerQueue>,
    /// Floating "Drop URL / .torrent" widget on the desktop.
    pub show_floating_widget: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            locale: Locale::En,
            default_save_dir: String::new(),
            default_threads: 8,
            interception_enabled: true,
            video_min_size_kb: 100,
            max_concurrent_downloads: 3,
            speed_limit_bps: 0,
            yt_dlp_auto_update: true,
            yt_dlp_version: String::new(),
            yt_dlp_last_check_at: String::new(),
            yt_dlp_last_update_status: String::new(),
            scheduler_enabled: true,
            file_types: DEFAULT_FILE_TYPES.to_string(),
            torrent_listen_port: 4240,
            torrent_dht: true,
            torrent_seed_ratio: 2.0,
            torrent_seed_mins: 120,
            torrent_keep_seeding: false,
            ipc_port: 6800,
            bypass_alt: true,
            force_ctrl_shift: true,
            auto_folder_rules: String::new(),
            chunk_stealing: true,
            user_agent: String::new(),
            proxy: String::new(),
            site_logins: String::new(),
            torrent_upnp: true,
            torrent_pex: true,
            torrent_lpd: true,
            torrent_encryption: "Allow".into(),
            upload_limit_bps: 0,
            smart_limit_enabled: false,
            smart_limit_active_bps: 2 * 1024 * 1024,
            idle_unlock_secs: 300,
            scheduler_queues: crate::scheduler::default_queues(),
            show_floating_widget: true,
        }
    }
}

pub const DEFAULT_FILE_TYPES: &str =
    "zip,rar,7z,tar,gz,bz2,xz,iso,bin,cue,exe,msi,dmg,pkg,deb,rpm,apk,appx,msix,mp3,flac,wav,m4a,aac,ogg,wma,mp4,mkv,avi,mov,wmv,flv,webm,m4v,3gp,pdf,doc,docx,xls,xlsx,ppt,pptx,torrent";

impl Settings {
    pub fn file_types_list(&self) -> Vec<String> {
        self.file_types
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    }
}

pub struct SettingsStore;

impl SettingsStore {
    pub fn load(db: &Database) -> Settings {
        let mut s = Settings::default();
        if let Ok(Some(v)) = db.get_setting("theme") {
            s.theme = Theme::parse(&v);
        }
        if let Ok(Some(v)) = db.get_setting("locale") {
            s.locale = Locale::parse(&v);
        }
        if let Ok(Some(v)) = db.get_setting("default_save_dir") {
            s.default_save_dir = v;
        }
        if let Ok(Some(v)) = db.get_setting("default_threads")
            && let Ok(n) = v.parse() {
                s.default_threads = n;
            }
        if let Ok(Some(v)) = db.get_setting("interception_enabled") {
            s.interception_enabled = v == "1" || v.eq_ignore_ascii_case("true");
        }
        if let Ok(Some(v)) = db.get_setting("video_min_size_kb")
            && let Ok(n) = v.parse() {
                s.video_min_size_kb = n;
            }
        if let Ok(Some(v)) = db.get_setting("max_concurrent_downloads")
            && let Ok(n) = v.parse() {
                s.max_concurrent_downloads = n;
            }
        if let Ok(Some(v)) = db.get_setting("speed_limit_bps")
            && let Ok(n) = v.parse() {
                s.speed_limit_bps = n;
            }
        if let Ok(Some(v)) = db.get_setting("yt_dlp_auto_update") {
            s.yt_dlp_auto_update = v == "1" || v.eq_ignore_ascii_case("true");
        }
        if let Ok(Some(v)) = db.get_setting("yt_dlp_version") {
            s.yt_dlp_version = v;
        }
        if let Ok(Some(v)) = db.get_setting("yt_dlp_last_check_at") {
            s.yt_dlp_last_check_at = v;
        }
        if let Ok(Some(v)) = db.get_setting("yt_dlp_last_update_status") {
            s.yt_dlp_last_update_status = v;
        }
        if let Ok(Some(v)) = db.get_setting("scheduler_enabled") {
            s.scheduler_enabled = v == "1" || v.eq_ignore_ascii_case("true");
        }
        if let Ok(Some(v)) = db.get_setting("file_types")
            && !v.trim().is_empty() {
                s.file_types = v;
            }
        if let Ok(Some(v)) = db.get_setting("torrent_listen_port")
            && let Ok(n) = v.parse() {
                s.torrent_listen_port = n;
            }
        if let Ok(Some(v)) = db.get_setting("torrent_dht") {
            s.torrent_dht = v == "1" || v.eq_ignore_ascii_case("true");
        }
        if let Ok(Some(v)) = db.get_setting("torrent_seed_ratio")
            && let Ok(n) = v.parse() {
                s.torrent_seed_ratio = n;
            }
        if let Ok(Some(v)) = db.get_setting("torrent_seed_mins")
            && let Ok(n) = v.parse() {
                s.torrent_seed_mins = n;
            }
        let get = |k: &str| db.get_setting(k).ok().flatten();
        let flag = |v: String| v == "1" || v.eq_ignore_ascii_case("true");
        if let Some(v) = get("torrent_keep_seeding") {
            s.torrent_keep_seeding = flag(v);
        }
        if let Some(n) = get("ipc_port").and_then(|v| v.parse().ok()) {
            s.ipc_port = n;
        }
        if let Some(v) = get("bypass_alt") {
            s.bypass_alt = flag(v);
        }
        if let Some(v) = get("force_ctrl_shift") {
            s.force_ctrl_shift = flag(v);
        }
        if let Some(v) = get("auto_folder_rules") {
            s.auto_folder_rules = v;
        }
        if let Some(v) = get("chunk_stealing") {
            s.chunk_stealing = flag(v);
        }
        if let Some(v) = get("user_agent") {
            s.user_agent = v;
        }
        if let Some(v) = get("proxy") {
            s.proxy = v;
        }
        if let Some(v) = get("site_logins") {
            s.site_logins = v;
        }
        if let Some(v) = get("torrent_upnp") {
            s.torrent_upnp = flag(v);
        }
        if let Some(v) = get("torrent_pex") {
            s.torrent_pex = flag(v);
        }
        if let Some(v) = get("torrent_lpd") {
            s.torrent_lpd = flag(v);
        }
        if let Some(v) = get("torrent_encryption")
            && matches!(v.as_str(), "Allow" | "Force" | "Disable")
        {
            s.torrent_encryption = v;
        }
        if let Some(n) = get("upload_limit_bps").and_then(|v| v.parse().ok()) {
            s.upload_limit_bps = n;
        }
        if let Some(v) = get("smart_limit_enabled") {
            s.smart_limit_enabled = flag(v);
        }
        if let Some(n) = get("smart_limit_active_bps").and_then(|v| v.parse().ok()) {
            s.smart_limit_active_bps = n;
        }
        if let Some(n) = get("idle_unlock_secs").and_then(|v| v.parse().ok()) {
            s.idle_unlock_secs = n;
        }
        if let Some(v) = get("show_floating_widget") {
            s.show_floating_widget = flag(v);
        }
        if let Some(q) = get("scheduler_queues")
            .and_then(|v| serde_json::from_str::<Vec<crate::scheduler::SchedulerQueue>>(&v).ok())
            .filter(|q| !q.is_empty())
        {
            s.scheduler_queues = q;
        }
        s
    }

    pub fn save(db: &Database, s: &Settings) -> rusqlite::Result<()> {
        db.set_setting("theme", s.theme.as_str())?;
        db.set_setting("locale", s.locale.as_str())?;
        db.set_setting("default_save_dir", &s.default_save_dir)?;
        db.set_setting("default_threads", &s.default_threads.to_string())?;
        db.set_setting(
            "interception_enabled",
            if s.interception_enabled { "1" } else { "0" },
        )?;
        db.set_setting("video_min_size_kb", &s.video_min_size_kb.to_string())?;
        db.set_setting(
            "max_concurrent_downloads",
            &s.max_concurrent_downloads.to_string(),
        )?;
        db.set_setting("speed_limit_bps", &s.speed_limit_bps.to_string())?;
        db.set_setting(
            "yt_dlp_auto_update",
            if s.yt_dlp_auto_update { "1" } else { "0" },
        )?;
        db.set_setting("yt_dlp_version", &s.yt_dlp_version)?;
        db.set_setting("yt_dlp_last_check_at", &s.yt_dlp_last_check_at)?;
        db.set_setting("yt_dlp_last_update_status", &s.yt_dlp_last_update_status)?;
        db.set_setting(
            "scheduler_enabled",
            if s.scheduler_enabled { "1" } else { "0" },
        )?;
        db.set_setting("file_types", &s.file_types)?;
        db.set_setting("torrent_listen_port", &s.torrent_listen_port.to_string())?;
        db.set_setting("torrent_dht", if s.torrent_dht { "1" } else { "0" })?;
        db.set_setting("torrent_seed_ratio", &s.torrent_seed_ratio.to_string())?;
        db.set_setting("torrent_seed_mins", &s.torrent_seed_mins.to_string())?;
        db.set_setting("torrent_keep_seeding", if s.torrent_keep_seeding { "1" } else { "0" })?;
        let b = |v: bool| if v { "1" } else { "0" };
        db.set_setting("ipc_port", &s.ipc_port.to_string())?;
        db.set_setting("bypass_alt", b(s.bypass_alt))?;
        db.set_setting("force_ctrl_shift", b(s.force_ctrl_shift))?;
        db.set_setting("auto_folder_rules", &s.auto_folder_rules)?;
        db.set_setting("chunk_stealing", b(s.chunk_stealing))?;
        db.set_setting("user_agent", &s.user_agent)?;
        db.set_setting("proxy", &s.proxy)?;
        db.set_setting("site_logins", &s.site_logins)?;
        db.set_setting("torrent_upnp", b(s.torrent_upnp))?;
        db.set_setting("torrent_pex", b(s.torrent_pex))?;
        db.set_setting("torrent_lpd", b(s.torrent_lpd))?;
        db.set_setting("torrent_encryption", &s.torrent_encryption)?;
        db.set_setting("upload_limit_bps", &s.upload_limit_bps.to_string())?;
        db.set_setting("smart_limit_enabled", b(s.smart_limit_enabled))?;
        db.set_setting("smart_limit_active_bps", &s.smart_limit_active_bps.to_string())?;
        db.set_setting("idle_unlock_secs", &s.idle_unlock_secs.to_string())?;
        db.set_setting("show_floating_widget", b(s.show_floating_widget))?;
        db.set_setting(
            "scheduler_queues",
            &serde_json::to_string(&s.scheduler_queues).unwrap_or_else(|_| "[]".into()),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn settings_roundtrip_theme_and_auto_update() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("fd_settings_test_{stamp}.db"));
        let db = Database::init_at(path.clone()).expect("init db");
        let s = Settings {
            theme: Theme::Light,
            locale: Locale::Th,
            yt_dlp_auto_update: false,
            max_concurrent_downloads: 5,
            ..Default::default()
        };
        SettingsStore::save(&db, &s).expect("save");
        let loaded = SettingsStore::load(&db);
        assert_eq!(loaded.theme, Theme::Light);
        assert_eq!(loaded.locale, Locale::Th);
        assert!(!loaded.yt_dlp_auto_update);
        assert_eq!(loaded.max_concurrent_downloads, 5);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn settings_roundtrip_spec_extension_fields() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("fd_settings_ext_{stamp}.db"));
        let db = Database::init_at(path.clone()).expect("init db");
        let defaults = SettingsStore::load(&db);
        assert_eq!(defaults.ipc_port, 6800);
        assert_eq!(defaults.idle_unlock_secs, 300);
        assert_eq!(defaults.scheduler_queues.len(), 2);
        assert!(defaults.show_floating_widget, "widget is on by default");
        let mut queues = crate::scheduler::default_queues();
        queues[1].start_enabled = true;
        queues[1].system_action = "Hibernate".into();
        let s = Settings {
            ipc_port: 7001,
            bypass_alt: false,
            auto_folder_rules: "github.com=D:\\Code".into(),
            chunk_stealing: false,
            user_agent: "UA/1".into(),
            proxy: "socks5://127.0.0.1:1080".into(),
            torrent_pex: false,
            torrent_encryption: "Force".into(),
            upload_limit_bps: 1024,
            smart_limit_enabled: true,
            smart_limit_active_bps: 5_000_000,
            idle_unlock_secs: 60,
            scheduler_queues: queues.clone(),
            show_floating_widget: false,
            ..Default::default()
        };
        SettingsStore::save(&db, &s).expect("save");
        let l = SettingsStore::load(&db);
        assert_eq!(l.ipc_port, 7001);
        assert!(!l.bypass_alt);
        assert_eq!(l.auto_folder_rules, "github.com=D:\\Code");
        assert!(!l.chunk_stealing);
        assert_eq!(l.user_agent, "UA/1");
        assert_eq!(l.proxy, "socks5://127.0.0.1:1080");
        assert!(!l.torrent_pex);
        assert_eq!(l.torrent_encryption, "Force");
        assert_eq!(l.upload_limit_bps, 1024);
        assert!(l.smart_limit_enabled);
        assert_eq!(l.smart_limit_active_bps, 5_000_000);
        assert_eq!(l.idle_unlock_secs, 60);
        assert_eq!(l.scheduler_queues, queues);
        assert!(!l.show_floating_widget);
        let _ = std::fs::remove_file(path);
    }
}
