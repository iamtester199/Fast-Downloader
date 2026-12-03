use std::sync::atomic::Ordering;

use slint::{Model, SharedString, VecModel};

use crate::engine::downloader::{DownloadStatus, DownloadTask};
use crate::torrent::TorrentListItem;
use crate::{DownloadTaskItem, FileCategory, ProtocolType, TaskStatus};

fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

fn format_speed(bytes_per_second: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_second))
}

fn format_eta(remaining: u64, speed: u64) -> String {
    if speed == 0 {
        return "-".into();
    }
    let seconds = remaining / speed;
    if seconds >= 3600 {
        format!("{}h {:02}m", seconds / 3600, seconds % 3600 / 60)
    } else if seconds >= 60 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

fn parse_task_status(status: &str) -> TaskStatus {
    let normalized = status.trim().to_ascii_lowercase();
    if normalized.contains("expired")
        || normalized.contains("http 401")
        || normalized.contains("http 403")
    {
        TaskStatus::LinkExpired
    } else {
        match normalized.as_str() {
            "downloading" | "connecting" | "merging" => TaskStatus::Downloading,
            "seeding" => TaskStatus::Seeding,
            "paused" => TaskStatus::Paused,
            "queued" | "initializing" | "unknown" => TaskStatus::Queued,
            "completed" | "finished" => TaskStatus::Completed,
            "checking" => TaskStatus::Checking,
            _ => TaskStatus::Error,
        }
    }
}

pub fn parse_file_category(category: &str) -> FileCategory {
    match category.trim().to_ascii_lowercase().as_str() {
        "all" => FileCategory::All,
        "video" | "videos" => FileCategory::Video,
        "music" | "audio" => FileCategory::Music,
        "compressed" | "archive" | "archives" => FileCategory::Compressed,
        "program" | "programs" | "application" | "applications" => FileCategory::Programs,
        "document" | "documents" => FileCategory::Documents,
        _ => FileCategory::Other,
    }
}

pub fn map_http_task(task: &DownloadTask) -> DownloadTaskItem {
    let downloaded = task.downloaded_bytes.load(Ordering::Relaxed);
    let total = task.total_size.load(Ordering::Relaxed);
    let speed = task.current_speed.load(Ordering::Relaxed);
    let engine_status = task.status.lock().unwrap().clone();
    let status_text = match &engine_status {
        DownloadStatus::Error(message) => message.as_str(),
        status => status.as_str(),
    };
    let status = parse_task_status(status_text);
    let completed = status == TaskStatus::Completed;
    let active = status == TaskStatus::Downloading;
    let live_connections = task
        .chunks_progress
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.progress < 1.0)
        .count() as i32;
    let progress = if total > 0 {
        (downloaded as f32 / total as f32).clamp(0.0, 1.0)
    } else if completed {
        1.0
    } else {
        task.progress_bps.load(Ordering::Relaxed) as f32 / 10_000.0
    };

    DownloadTaskItem {
        id: task.id.clone().into(),
        // The file really written (video merges / server renames may change the
        // extension or add " (1)"), not the name proposed when the job started.
        name: {
            let actual = task.file_path();
            if actual != task.save_path {
                actual.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| task.filename.clone())
            } else {
                task.filename.clone()
            }
        }
        .into(),
        protocol: ProtocolType::Http,
        category: parse_file_category(&task.category),
        status,
        size_text: if total > 0 {
            format_bytes(total).into()
        } else {
            "Unknown".into()
        },
        downloaded_text: format_bytes(downloaded).into(),
        progress,
        down_speed: if active {
            format_speed(speed).into()
        } else {
            "-".into()
        },
        up_speed: "-".into(),
        eta: if active {
            format_eta(total.saturating_sub(downloaded), speed).into()
        } else if completed {
            "Done".into()
        } else {
            "-".into()
        },
        save_path: task.file_path().to_string_lossy().to_string().into(),
        url_or_magnet: task.url.clone().into(),
        queue_name: SharedString::default(),
        resume_supported: task.resume_supported.load(Ordering::Relaxed),
        // Live connections (video jobs and dynamic splitting change the count).
        active_threads: if active { live_connections.max(1) } else { 0 },
        max_threads: (task.threads as i32).max(live_connections),
        seeds_connected: 0,
        seeds_total: 0,
        peers_connected: 0,
        peers_total: 0,
        share_ratio: SharedString::default(),
        sequential_mode: false,
        checked: false,
        added_at: task.created_at.clone().into(),
        added_text: SharedString::default(),
    }
}

pub fn map_torrent_row(row: &TorrentListItem) -> DownloadTaskItem {
    let status_text = row.error.as_deref().unwrap_or(&row.status);
    let status = if row.finished && row.status != "Seeding" {
        TaskStatus::Completed
    } else {
        parse_task_status(status_text)
    };

    DownloadTaskItem {
        id: format!("torrent:{}", row.id).into(),
        name: row.name.clone().into(),
        protocol: ProtocolType::BitTorrent,
        category: FileCategory::Other,
        status,
        size_text: if row.total > 0 {
            format_bytes(row.total).into()
        } else {
            "Unknown".into()
        },
        downloaded_text: format_bytes(row.downloaded).into(),
        progress: row.progress,
        down_speed: if row.down_speed_bps > 0 {
            format_speed(row.down_speed_bps).into()
        } else {
            "-".into()
        },
        up_speed: if row.up_speed_bps > 0 {
            format_speed(row.up_speed_bps).into()
        } else {
            "-".into()
        },
        eta: if row.finished {
            "Done".into()
        } else {
            "-".into()
        },
        save_path: row.save_dir.clone().into(),
        url_or_magnet: row.info_hash.clone().into(),
        queue_name: SharedString::default(),
        resume_supported: true,
        active_threads: 0,
        max_threads: 0,
        seeds_connected: row.seeds as i32,
        seeds_total: row.seeds as i32,
        peers_connected: row.peers as i32,
        peers_total: row.peers as i32,
        share_ratio: format!("{:.2}", row.ratio).into(),
        sequential_mode: row.sequential,
        checked: false,
        // Filled from the DB (first-added time) by the caller.
        added_at: SharedString::default(),
        added_text: SharedString::default(),
    }
}

/// A finished torrent that was released from the session (see `db::DoneTorrent`).
pub fn map_done_torrent(d: &crate::db::DoneTorrent) -> DownloadTaskItem {
    DownloadTaskItem {
        id: d.id.clone().into(),
        name: d.name.clone().into(),
        protocol: ProtocolType::BitTorrent,
        category: FileCategory::Other,
        status: TaskStatus::Completed,
        size_text: if d.total_size > 0 { format_bytes(d.total_size).into() } else { "-".into() },
        downloaded_text: format_bytes(d.total_size).into(),
        progress: 1.0,
        down_speed: "-".into(),
        up_speed: "-".into(),
        eta: "Done".into(),
        save_path: d.save_path.clone().into(),
        url_or_magnet: d.source.clone().into(),
        queue_name: SharedString::default(),
        resume_supported: true,
        active_threads: 0,
        max_threads: 0,
        seeds_connected: 0,
        seeds_total: 0,
        peers_connected: 0,
        peers_total: 0,
        share_ratio: "-".into(),
        sequential_mode: false,
        checked: false,
        added_at: d.created_at.clone().into(),
        added_text: SharedString::default(),
    }
}

pub fn sync_task_model(model: &VecModel<DownloadTaskItem>, next: &[DownloadTaskItem]) {
    let same_ids = model.row_count() == next.len()
        && (0..next.len()).all(|i| model.row_data(i).map(|row| row.id) == Some(next[i].id.clone()));
    if same_ids {
        for (index, item) in next.iter().enumerate() {
            model.set_row_data(index, item.clone());
        }
    } else {
        model.set_vec(next.to_vec());
    }
}

/// Short start time for the list: "Today 10:54" / "Yesterday 21:03" / "9 Nov 21:03"
/// / "3 Jan 2025 08:00". `at` is "YYYY-MM-DD HH:MM[:SS]"; `today` is "YYYY-MM-DD".
pub fn added_label(at: &str, today: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    let parsed = chrono::NaiveDateTime::parse_from_str(at, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(at, "%Y-%m-%d %H:%M"));
    let Ok(dt) = parsed else { return at.to_string() };
    let (date, time) = (dt.date(), dt.format("%H:%M"));
    if date == today {
        format!("Today {time}")
    } else if today.pred_opt() == Some(date) {
        format!("Yesterday {time}")
    } else if date.year() == today.year() {
        format!("{} {time}", dt.format("%-d %b"))
    } else {
        format!("{} {time}", dt.format("%-d %b %Y"))
    }
}

/// Newest download first across HTTP and torrents (`added_at` is "YYYY-MM-DD HH:MM[:SS]").
pub fn sort_newest_first(items: &mut [DownloadTaskItem]) {
    // "HH:MM" (older records) sorts as "HH:MM:00"; rows without a time go last.
    fn key(at: &str) -> String {
        if at.len() == 16 { format!("{at}:00") } else { at.to_string() }
    }
    items.sort_by(|a, b| key(&b.added_at).cmp(&key(&a.added_at)));
}

/// Per-key byte-rate from cumulative counters (per HTTP chunk / connection).
/// Rates refresh at most every `window`; between refreshes the last rate is kept
/// so 150 ms UI ticks don't flicker.
#[derive(Default)]
pub struct RateTracker {
    last: std::collections::HashMap<String, (u64, std::time::Instant)>,
    rate: std::collections::HashMap<String, u64>,
}

impl RateTracker {
    pub fn sample(&mut self, key: &str, bytes: u64, now: std::time::Instant, window: std::time::Duration) -> u64 {
        match self.last.get(key).copied() {
            None => {
                self.last.insert(key.to_string(), (bytes, now));
                self.rate.insert(key.to_string(), 0);
                0
            }
            Some((prev, at)) => {
                let elapsed = now.saturating_duration_since(at);
                if elapsed < window {
                    return self.rate.get(key).copied().unwrap_or(0);
                }
                let r = if bytes >= prev {
                    ((bytes - prev) as f64 / elapsed.as_secs_f64()).round() as u64
                } else {
                    0
                };
                self.last.insert(key.to_string(), (bytes, now));
                self.rate.insert(key.to_string(), r);
                r
            }
        }
    }

    /// Forget keys not sampled in this tick's `alive` set.
    pub fn retain(&mut self, alive: &std::collections::HashSet<String>) {
        self.last.retain(|k, _| alive.contains(k));
        self.rate.retain(|k, _| alive.contains(k));
    }
}

/// "12.3 MB / 50.0 MB" for a chunk row (size unknown → just the downloaded part).
pub fn chunk_bytes_text(downloaded: u64, size: u64) -> String {
    fn fmt(b: u64) -> String {
        const KB: f64 = 1024.0;
        let v = b as f64;
        if v >= KB * KB * KB {
            format!("{:.2} GB", v / (KB * KB * KB))
        } else if v >= KB * KB {
            format!("{:.1} MB", v / (KB * KB))
        } else if v >= KB {
            format!("{:.1} KB", v / KB)
        } else {
            format!("{b} B")
        }
    }
    if size == 0 {
        fmt(downloaded)
    } else {
        format!("{} / {}", fmt(downloaded), fmt(size))
    }
}

/// Sync a window property's model in place when it is already a `VecModel`;
/// otherwise return a fresh model for the caller to install once.
pub fn sync_model_rc<T: Clone + 'static>(current: &slint::ModelRc<T>, next: Vec<T>) -> Option<slint::ModelRc<T>> {
    if let Some(vm) = current.as_any().downcast_ref::<VecModel<T>>() {
        sync_rows(vm, &next);
        None
    } else {
        Some(slint::ModelRc::new(VecModel::from(next)))
    }
}

/// Preserve a model allocation so Slint views keep their row bindings stable.
pub fn sync_rows<T: Clone + 'static>(model: &VecModel<T>, next: &[T]) {
    if model.row_count() == next.len() {
        for (index, row) in next.iter().enumerate() {
            model.set_row_data(index, row.clone());
        }
    } else {
        model.set_vec(next.to_vec());
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn row_name_is_the_file_actually_saved() {
        let t = crate::engine::downloader::DownloadTask::new(
            "v".into(), "https://youtube.com/watch?v=x".into(), "Clip.mp4".into(),
            std::path::PathBuf::from("D:/Videos/Clip.mp4"), 8, String::new(), String::new(), "Video".into(),
        );
        assert_eq!(map_http_task(&t).name.as_str(), "Clip.mp4");
        t.set_actual_path(std::path::PathBuf::from("D:/Videos/Clip (1).webm"));
        assert_eq!(map_http_task(&t).name.as_str(), "Clip (1).webm");
    }


    #[test]
    fn added_label_is_short_and_relative() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        assert_eq!(added_label("2026-11-10 10:54:07", today), "Today 10:54");
        assert_eq!(added_label("2026-11-09 21:03", today), "Yesterday 21:03");
        assert_eq!(added_label("2026-11-01 09:00:00", today), "1 Nov 09:00");
        assert_eq!(added_label("2025-01-03 08:00:00", today), "3 Jan 2025 08:00");
        assert_eq!(added_label("", today), "");
        assert_eq!(added_label("garbage", today), "garbage");
    }

    #[test]
    fn list_is_newest_first_across_protocols() {
        let mk = |id: &str, at: &str| DownloadTaskItem { id: id.into(), added_at: at.into(), ..Default::default() };
        let mut v = vec![
            mk("http-old", "2026-11-09 08:00"),
            mk("http-new", "2026-11-10 10:50:10"),
            mk("torrent:1", "2026-11-10 10:54:00"),
            mk("torrent:2", "2026-11-01 09:00:00"),
            mk("http-mid", "2026-11-10 10:50"),
        ];
        sort_newest_first(&mut v);
        let ids: Vec<String> = v.iter().map(|i| i.id.to_string()).collect();
        assert_eq!(ids, ["torrent:1", "http-new", "http-mid", "http-old", "torrent:2"]);
    }


    #[test]
    fn rate_tracker_measures_per_key_and_holds_between_windows() {
        use std::time::{Duration, Instant};
        let w = Duration::from_millis(500);
        let t0 = Instant::now();
        let mut r = RateTracker::default();
        assert_eq!(r.sample("t#0", 1000, t0, w), 0, "first sample has no rate");
        assert_eq!(r.sample("t#0", 1500, t0 + Duration::from_millis(200), w), 0, "inside window keeps last");
        assert_eq!(r.sample("t#0", 3000, t0 + Duration::from_millis(1000), w), 2000);
        assert_eq!(r.sample("t#0", 3000, t0 + Duration::from_millis(1100), w), 2000);
        assert_eq!(r.sample("t#1", 50, t0, w), 0, "keys are independent");
        // Counter reset (chunk restarted) must not underflow.
        assert_eq!(r.sample("t#0", 10, t0 + Duration::from_millis(2000), w), 0);
        let alive: std::collections::HashSet<String> = ["t#1".to_string()].into();
        r.retain(&alive);
        assert_eq!(r.sample("t#0", 10, t0 + Duration::from_millis(2100), w), 0);
    }

    #[test]
    fn chunk_bytes_formatting() {
        assert_eq!(chunk_bytes_text(12 * 1024 * 1024 + 300 * 1024, 50 * 1024 * 1024), "12.3 MB / 50.0 MB");
        assert_eq!(chunk_bytes_text(512, 2048), "512 B / 2.0 KB");
        assert_eq!(chunk_bytes_text(3 * 1024, 0), "3.0 KB");
    }


    #[test]
    fn sync_model_rc_reuses_existing_vec_model() {
        use std::rc::Rc;
        let vm = Rc::new(VecModel::from(vec![1, 2, 3]));
        let rc = slint::ModelRc::from(Rc::clone(&vm));
        assert!(sync_model_rc(&rc, vec![7, 8, 9]).is_none(), "same-size update must stay in place");
        assert_eq!(vm.row_data(1), Some(8));
        assert!(sync_model_rc(&rc, vec![4]).is_none(), "resize also stays in the same VecModel");
        assert_eq!(rc.row_count(), 1);
        let empty: slint::ModelRc<i32> = slint::ModelRc::default();
        let fresh = sync_model_rc(&empty, vec![5]).expect("non-VecModel gets a new model");
        assert_eq!(fresh.row_data(0), Some(5));
    }

    use super::*;

    fn item(id: &str, progress: f32) -> DownloadTaskItem {
        DownloadTaskItem {
            id: id.into(),
            progress,
            ..Default::default()
        }
    }

    #[test]
    fn parses_known_file_categories_case_insensitively() {
        assert_eq!(parse_file_category("Video"), FileCategory::Video);
        assert_eq!(parse_file_category(" audio "), FileCategory::Music);
        assert_eq!(parse_file_category("ARCHIVES"), FileCategory::Compressed);
        assert_eq!(parse_file_category("Applications"), FileCategory::Programs);
        assert_eq!(parse_file_category("documents"), FileCategory::Documents);
    }

    #[test]
    fn unknown_file_category_maps_to_other() {
        assert_eq!(parse_file_category("torrent"), FileCategory::Other);
        assert_eq!(parse_file_category(""), FileCategory::Other);
    }

    #[test]
    fn sync_updates_rows_when_ids_and_order_are_stable() {
        let model = VecModel::from(vec![item("a", 0.1), item("b", 0.2)]);
        sync_task_model(&model, &[item("a", 0.7), item("b", 0.8)]);

        assert_eq!(model.row_count(), 2);
        assert_eq!(model.row_data(0).unwrap().id.as_str(), "a");
        assert_eq!(model.row_data(0).unwrap().progress, 0.7);
        assert_eq!(model.row_data(1).unwrap().progress, 0.8);
    }

    #[test]
    fn sync_replaces_rows_when_identity_changes() {
        let model = VecModel::from(vec![item("a", 0.1)]);
        sync_task_model(&model, &[item("b", 0.5), item("c", 0.9)]);

        assert_eq!(model.row_count(), 2);
        assert_eq!(model.row_data(0).unwrap().id.as_str(), "b");
        assert_eq!(model.row_data(1).unwrap().id.as_str(), "c");
    }

    #[test]
    fn sync_rows_updates_without_replacing_equal_length_model() {
        let model = VecModel::from(vec![1, 2]);
        sync_rows(&model, &[7, 8]);
        assert_eq!(model.row_data(0), Some(7));
        assert_eq!(model.row_data(1), Some(8));
    }
}
