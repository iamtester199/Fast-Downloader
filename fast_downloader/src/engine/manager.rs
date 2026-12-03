use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;
use url::Url;

use crate::db::{Database, DownloadRecord};
use crate::engine::downloader::{DownloadStatus, DownloadTask};
use crate::settings::SettingsStore;

/// Restarts a paused video (yt-dlp) job — those can't run through the HTTP engine.
pub type VideoResumeHook = Arc<dyn Fn(Arc<DownloadTask>) + Send + Sync>;

pub struct DownloadManager {
    pub tasks: Mutex<Vec<Arc<DownloadTask>>>,
    default_save_dir: Mutex<PathBuf>,
    pub db: Arc<Database>,
    pub max_concurrent: AtomicU32,
    pub speed_limit_bps: Arc<AtomicU64>,
    pub scheduler_enabled: AtomicU32, // 1 = on
    /// Explicit runtime handle — UI timer / Slint callbacks are outside Tokio.
    runtime: Handle,
    pub video_resume: Mutex<Option<VideoResumeHook>>,
}

impl DownloadManager {
    pub fn new(runtime: Handle) -> Self {
        Self::with_db(runtime, Database::init().expect("Failed to initialize SQLite database"))
    }

    pub fn with_db(runtime: Handle, db: Database) -> Self {
        let default_save_dir = dirs_downloads().unwrap_or_else(|| PathBuf::from("C:\\Downloads"));
        let db = Arc::new(db);
        let settings = SettingsStore::load(&db);

        let mgr = Self {
            tasks: Mutex::new(Vec::new()),
            default_save_dir: Mutex::new(if settings.default_save_dir.trim().is_empty() {
                default_save_dir
            } else {
                PathBuf::from(&settings.default_save_dir)
            }),
            db,
            max_concurrent: AtomicU32::new(settings.max_concurrent_downloads.max(1)),
            speed_limit_bps: Arc::new(AtomicU64::new(settings.speed_limit_bps)),
            scheduler_enabled: AtomicU32::new(if settings.scheduler_enabled { 1 } else { 0 }),
            runtime,
            video_resume: Mutex::new(None),
        };

        // Load existing downloads from SQLite database
        mgr.load_from_database();
        mgr
    }

    pub fn apply_limits(&self, max_concurrent: u32, speed_limit_bps: u64, scheduler_enabled: bool) {
        self.max_concurrent
            .store(max_concurrent.max(1), Ordering::Relaxed);
        self.speed_limit_bps
            .store(speed_limit_bps, Ordering::Relaxed);
        self.scheduler_enabled
            .store(if scheduler_enabled { 1 } else { 0 }, Ordering::Relaxed);
        let tasks = self.tasks.lock().unwrap();
        for t in tasks.iter() {
            t.speed_limit_bps
                .store(speed_limit_bps, Ordering::Relaxed);
        }
    }

    /// Global HTTP limit (bytes/sec, 0 = unlimited) for every task, for a caller
    /// that already holds `tasks` (the UI timer). Locking `tasks` again there froze the app for good:
    /// std's Mutex is not re-entrant.
    pub fn set_speed_limit_locked(&self, tasks: &[Arc<DownloadTask>], bps: u64) {
        self.speed_limit_bps.store(bps, Ordering::Relaxed);
        for t in tasks {
            t.speed_limit_bps.store(bps, Ordering::Relaxed);
        }
    }

    pub fn default_save_dir(&self) -> PathBuf {
        self.default_save_dir.lock().unwrap().clone()
    }

    pub fn set_default_save_dir(&self, dir: PathBuf) {
        *self.default_save_dir.lock().unwrap() = dir;
    }

    pub fn active_download_count(&self) -> usize {
        let tasks = self.tasks.lock().unwrap();
        Self::active_count(&tasks)
    }

    fn active_count(tasks: &[Arc<DownloadTask>]) -> usize {
        tasks
            .iter()
            .filter(|t| {
                let st = t.status.lock().unwrap();
                matches!(
                    *st,
                    DownloadStatus::Downloading | DownloadStatus::Connecting | DownloadStatus::Merging
                )
            })
            .count()
    }

    fn spawn_task(&self, task: Arc<DownloadTask>) {
        let db = Arc::clone(&self.db);
        let tid = task.id.clone();
        self.runtime.spawn(async move {
            let res = task.clone().start().await;
            let (status_str, err_detail, dl, tot) = {
                let st = task.status.lock().unwrap();
                let dl = task.downloaded_bytes.load(Ordering::Relaxed);
                let tot = task.total_size.load(Ordering::Relaxed);
                let err = match &*st {
                    DownloadStatus::Error(m) => Some(m.clone()),
                    _ => None,
                };
                (st.as_str().to_string(), err, dl, tot)
            };
            let _ = db.update_progress(&tid, dl, tot, 0, &status_str);
            // Server-chosen file name → remember the real path (Open / Open folder).
            let real = task.file_path();
            if real != task.save_path {
                let _ = db.update_save_path(&tid, &real.to_string_lossy());
            }
            if status_str == "Completed" {
                let now = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
                let _ = db.set_completed(&tid, &now);
                let locale = crate::settings::SettingsStore::load(&db).locale;
                crate::notify_util::download_completed(&task.filename, locale);
            }
            if let Err(e) = res {
                crate::logutil::log_error(&format!("Download task {tid} error: {e:?}"));
            } else if let Some(m) = err_detail {
                crate::logutil::log_error(&format!(
                    "Download task {tid} failed file='{}' reason={m}",
                    task.filename
                ));
            } else {
                crate::logutil::log_info(&format!(
                    "Download task {tid} finished status={status_str} bytes={dl}/{tot}"
                ));
            }
        });
    }

    /// Start queued tasks until concurrent limit is reached.
    pub fn pump_queue(&self) {
        let max = self.max_concurrent.load(Ordering::Relaxed) as usize;
        let tasks = self.tasks.lock().unwrap();
        let mut active = Self::active_count(&tasks);
        for task in tasks.iter() {
            if active >= max {
                break;
            }
            let should_start = {
                let st = task.status.lock().unwrap();
                matches!(*st, DownloadStatus::Queued)
            };
            if should_start {
                task.pause_flag.store(false, Ordering::Relaxed);
                *task.status.lock().unwrap() = DownloadStatus::Connecting;
                task.speed_limit_bps
                    .store(self.speed_limit_bps.load(Ordering::Relaxed), Ordering::Relaxed);
                let _ = self.db.update_status(&task.id, "Connecting");
                crate::logutil::log_info(&format!(
                    "pump_queue start id={} file='{}'",
                    task.id, task.filename
                ));
                let is_video = task.external_progress.load(Ordering::Relaxed)
                    || !task.video_format.lock().unwrap().is_empty();
                if is_video {
                    // Video jobs restart through yt-dlp/stream resolution, not the HTTP engine
                    // (which would download the web page itself).
                    match self.video_resume.lock().unwrap().clone() {
                        Some(hook) => hook(Arc::clone(task)),
                        None => *task.status.lock().unwrap() = DownloadStatus::Paused,
                    }
                } else {
                    self.spawn_task(Arc::clone(task));
                }
                active += 1;
            }
        }
    }

    /// The timer still calls this. Failed tasks stay failed — retrying them
    /// put the same error back on screen every half minute.
    pub fn scheduler_tick(&self) {}

    fn load_from_database(&self) {
        if let Ok(records) = self.db.load_all() {
            let mut tasks = self.tasks.lock().unwrap();
            for rec in records {
                let task = Arc::new(DownloadTask::new(
                    rec.id.clone(),
                    rec.url,
                    rec.filename,
                    PathBuf::from(rec.save_path),
                    rec.threads as usize,
                    "".into(),
                    "".into(),
                    rec.category,
                ));

                task.total_size.store(rec.total_size as u64, Ordering::Relaxed);
                task.downloaded_bytes.store(rec.downloaded_bytes as u64, Ordering::Relaxed);

                // Never auto-resume old jobs on launch — empty cookies / stale Drive
                // tokens would hammer sites. User clicks Resume when ready.
                let st = match rec.status.as_str() {
                    "Completed" => DownloadStatus::Completed,
                    "Error" => DownloadStatus::Error("Stopped".into()),
                    _ => DownloadStatus::Paused,
                };
                *task.status.lock().unwrap() = st;

                tasks.push(task);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_download(
        &self,
        url: String,
        filename_hint: String,
        save_dir_hint: String,
        threads: usize,
        cookies: String,
        referrer: String,
        user_agent: String,
        category_hint: String,
        start_immediately: bool,
    ) -> Arc<DownloadTask> {
        let url = crate::drive::normalize_download_url(&url);
        let filename_raw = if !filename_hint.trim().is_empty() {
            filename_hint
        } else if crate::drive::is_google_drive_url(&url) {
            "drive_file.bin".into()
        } else {
            extract_filename_from_url(&url)
        };
        let filename = crate::confirm_popup::sanitize_grab_filename(&filename_raw);

        let category = if !category_hint.trim().is_empty() {
            category_hint
        } else {
            categorize_file(&filename)
        };

        // Use category subfolder or default
        let base_dir = if save_dir_hint.trim().is_empty() {
            self.default_save_dir()
        } else {
            PathBuf::from(save_dir_hint)
        };

        let save_path = base_dir.join(&filename);
        let id = format!("{:x}", chrono::Utc::now().timestamp_micros());

        let task = Arc::new(DownloadTask::new(
            id.clone(),
            url.clone(),
            filename.clone(),
            save_path.clone(),
            threads,
            cookies,
            referrer,
            category.clone(),
        ));
        *task.user_agent.lock().unwrap() = user_agent;
        task.speed_limit_bps
            .store(self.speed_limit_bps.load(Ordering::Relaxed), Ordering::Relaxed);

        // Save to SQLite
        let record = DownloadRecord {
            id,
            url,
            filename,
            save_path: save_path.to_string_lossy().to_string(),
            total_size: 0,
            downloaded_bytes: 0,
            status: "Queued".into(),
            speed: 0,
            threads: threads as i64,
            category,
            created_at: task.created_at.clone(),
            completed_at: None,
        };
        if let Err(e) = self.db.insert_download(&record) {
            eprintln!("Failed to insert download into SQLite: {:?}", e);
        }

        {
            let mut tasks = self.tasks.lock().unwrap();
            tasks.insert(0, Arc::clone(&task)); // Insert at the top of the list
        }

        if start_immediately {
            self.pump_queue();
        }

        task
    }

    /// Expired-link refresh: swap a task onto a fresh URL while keeping its id,
    /// file and progress, so a later resume continues where it stopped.
    /// Returns the replacement task (left `Paused`); `None` if `id` is unknown.
    pub fn replace_task_url(&self, id: &str, new_url: &str, cookies: String, referrer: String) -> Option<Arc<DownloadTask>> {
        let url = crate::drive::normalize_download_url(new_url.trim());
        let mut tasks = self.tasks.lock().unwrap();
        let pos = tasks.iter().position(|t| t.id == id)?;
        let old = Arc::clone(&tasks[pos]);
        old.pause();
        let fresh = Arc::new(DownloadTask::new(
            old.id.clone(),
            url.clone(),
            old.filename.clone(),
            old.save_path.clone(),
            old.threads.max(1),
            cookies,
            referrer,
            old.category.clone(),
        ));
        *fresh.user_agent.lock().unwrap() = old.user_agent.lock().unwrap().clone();
        fresh.total_size.store(old.total_size.load(Ordering::Relaxed), Ordering::Relaxed);
        fresh.downloaded_bytes.store(old.downloaded_bytes.load(Ordering::Relaxed), Ordering::Relaxed);
        fresh.speed_limit_bps.store(self.speed_limit_bps.load(Ordering::Relaxed), Ordering::Relaxed);
        *fresh.status.lock().unwrap() = DownloadStatus::Paused;
        tasks[pos] = Arc::clone(&fresh);
        let _ = self.db.update_url(id, &url);
        let _ = self.db.update_status(id, "Paused");
        crate::logutil::log_info(&format!("refresh link id={id} file='{}'", fresh.filename));
        Some(fresh)
    }

    pub async fn pause_download(&self, id: &str) {
        let tasks = self.tasks.lock().unwrap();
        if let Some(task) = tasks.iter().find(|t| t.id == id) {
            task.pause();
            let _ = self.db.update_status(id, "Paused");
        }
    }

    pub async fn resume_download(&self, id: &str) {
        {
            let tasks = self.tasks.lock().unwrap();
            if let Some(task) = tasks.iter().find(|t| t.id == id) {
                task.pause_flag.store(false, Ordering::Relaxed);
                *task.status.lock().unwrap() = DownloadStatus::Queued;
                let _ = self.db.update_status(id, "Queued");
            }
        }
        self.pump_queue();
    }

    pub async fn stop_all(&self) {
        let tasks = self.tasks.lock().unwrap();
        for task in tasks.iter() {
            let mut st = task.status.lock().unwrap();
            if matches!(*st, DownloadStatus::Completed | DownloadStatus::Error(_)) {
                continue;
            }
            task.pause();
            // pause() only raises the flag; park Queued/Connecting tasks so
            // pump_queue does not restart them on the next tick.
            *st = DownloadStatus::Paused;
            let _ = self.db.update_status(&task.id, "Paused");
        }
    }

    /// Remove several tasks at once (stopping them first). With `delete_files`
    /// the target file on disk is removed too. Returns how many were removed.
    pub fn remove_tasks(&self, ids: &[String], delete_files: bool) -> usize {
        let mut tasks = self.tasks.lock().unwrap();
        let mut removed = 0;
        tasks.retain(|task| {
            if !ids.iter().any(|id| *id == task.id) {
                return true;
            }
            task.pause();
            *task.status.lock().unwrap() = DownloadStatus::Paused;
            if delete_files && task.save_path.is_file() {
                if let Err(e) = std::fs::remove_file(&task.save_path) {
                    crate::logutil::log_warn(&format!("delete file {}: {e}", task.save_path.display()));
                }
            }
            let _ = self.db.delete_download(&task.id);
            removed += 1;
            false
        });
        removed
    }

    /// "Clean" — forget every HTTP task (files on disk are kept). Returns the count.
    pub fn clear_history(&self) -> usize {
        let ids: Vec<String> = self.tasks.lock().unwrap().iter().map(|t| t.id.clone()).collect();
        self.remove_tasks(&ids, false)
    }

    pub async fn remove_completed(&self) {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.retain(|task| {
            let st = task.status.lock().unwrap();
            if *st == DownloadStatus::Completed {
                let _ = self.db.delete_download(&task.id);
                false
            } else {
                true
            }
        });
    }

    #[cfg(test)]
    pub fn stop_all_blocking_for_test(&self) {
        for t in self.tasks.lock().unwrap().iter() {
            t.pause();
            *t.status.lock().unwrap() = DownloadStatus::Paused;
        }
    }

    pub fn sync_task_to_db(&self, task: &DownloadTask) {
        let downloaded = task.downloaded_bytes.load(Ordering::Relaxed);
        let total = task.total_size.load(Ordering::Relaxed);
        let speed = task.current_speed.load(Ordering::Relaxed);
        let st = {
            let s = task.status.lock().unwrap();
            s.as_str().to_string()
        };
        let _ = self.db.update_progress(&task.id, downloaded, total, speed, &st);
    }
}

pub fn categorize_file(filename: &str) -> String {
    let lower = filename.to_lowercase();
    if lower.ends_with(".zip") || lower.ends_with(".rar") || lower.ends_with(".7z")
        || lower.ends_with(".tar") || lower.ends_with(".gz") || lower.ends_with(".iso") || lower.ends_with(".bz2")
    {
        "Compressed".into()
    } else if lower.ends_with(".exe") || lower.ends_with(".msi") || lower.ends_with(".apk")
        || lower.ends_with(".dmg") || lower.ends_with(".pkg") || lower.ends_with(".deb")
    {
        "Programs".into()
    } else if lower.ends_with(".mp4") || lower.ends_with(".mkv") || lower.ends_with(".avi")
        || lower.ends_with(".mov") || lower.ends_with(".flv") || lower.ends_with(".webm")
    {
        "Video".into()
    } else if lower.ends_with(".mp3") || lower.ends_with(".wav") || lower.ends_with(".flac")
        || lower.ends_with(".aac") || lower.ends_with(".m4a") || lower.ends_with(".ogg")
    {
        "Music".into()
    } else if lower.ends_with(".pdf") || lower.ends_with(".doc") || lower.ends_with(".docx")
        || lower.ends_with(".xls") || lower.ends_with(".xlsx") || lower.ends_with(".ppt") || lower.ends_with(".txt")
    {
        "Documents".into()
    } else {
        "General".into()
    }
}

pub fn extract_filename_from_url(raw_url: &str) -> String {
    if let Ok(parsed) = Url::parse(raw_url)
        && let Some(mut segments) = parsed.path_segments()
            && let Some(last) = segments.next_back() {
                let clean = last.split('?').next().unwrap_or("").trim();
                if !clean.is_empty() {
                    return clean.to_string();
                }
            }
    format!("download_{}.dat", chrono::Utc::now().timestamp())
}

fn dirs_downloads() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Ok(userprofile) = std::env::var("USERPROFILE") {
            let p = PathBuf::from(userprofile).join("Downloads");
            return Some(p);
        }
    }
    #[cfg(unix)]
    {
        if let Ok(home) = std::env::var("HOME") {
            let p = PathBuf::from(home).join("Downloads");
            return Some(p);
        }
    }
    None
}


#[cfg(test)]
mod tests {
    use super::*;

    fn temp_mgr(rt: &tokio::runtime::Runtime, tag: &str) -> (DownloadManager, std::path::PathBuf) {
        let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let path = std::env::temp_dir().join(format!("fd_mgr_{tag}_{stamp}.db"));
        (DownloadManager::with_db(rt.handle().clone(), Database::init_at(path.clone()).unwrap()), path)
    }

    fn add(rt: &tokio::runtime::Runtime, mgr: &DownloadManager, dir: &std::path::Path, name: &str) -> Arc<DownloadTask> {
        rt.block_on(mgr.add_download(
            format!("https://ex.com/{name}"),
            name.into(),
            dir.to_string_lossy().to_string(),
            1,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            false,
        ))
    }

    #[test]
    fn remove_tasks_bulk_with_and_without_files() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (mgr, db) = temp_mgr(&rt, "bulk");
        let dir = std::env::temp_dir().join(format!("fd_bulk_{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = add(&rt, &mgr, &dir, "a.bin");
        let b = add(&rt, &mgr, &dir, "b.bin");
        let c = add(&rt, &mgr, &dir, "c.bin");
        for t in [&a, &b, &c] {
            std::fs::write(&t.save_path, b"x").unwrap();
        }
        assert_eq!(mgr.remove_tasks(&[a.id.clone(), "missing".into()], false), 1);
        assert!(a.save_path.exists(), "keep file when not asked to delete");
        assert!(a.pause_flag.load(Ordering::Relaxed));
        assert_eq!(mgr.remove_tasks(&[b.id.clone(), c.id.clone()], true), 2);
        assert!(!b.save_path.exists() && !c.save_path.exists());
        assert!(mgr.tasks.lock().unwrap().is_empty());
        assert!(mgr.db.load_all().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn speed_limit_can_change_while_the_ui_holds_the_task_list() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (mgr, db) = temp_mgr(&rt, "limit");
        let t = add(&rt, &mgr, &std::env::temp_dir(), "l.bin");
        let mgr = Arc::new(mgr);
        let m = Arc::clone(&mgr);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let guard = m.tasks.lock().unwrap(); // what the UI timer holds
            m.set_speed_limit_locked(&guard, 4096);
            drop(guard);
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(), "deadlocked");
        assert_eq!(mgr.speed_limit_bps.load(Ordering::Relaxed), 4096);
        assert_eq!(t.speed_limit_bps.load(Ordering::Relaxed), 4096);
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn stop_all_parks_queued_tasks_and_keeps_completed() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (mgr, db) = temp_mgr(&rt, "stopall");
        let dir = std::env::temp_dir();
        let q = add(&rt, &mgr, &dir, "q.bin");
        let done = add(&rt, &mgr, &dir, "done.bin");
        *done.status.lock().unwrap() = DownloadStatus::Completed;
        rt.block_on(mgr.stop_all());
        mgr.pump_queue();
        assert_eq!(*q.status.lock().unwrap(), DownloadStatus::Paused, "queued task must not restart");
        assert_eq!(*done.status.lock().unwrap(), DownloadStatus::Completed);
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn resuming_a_video_job_uses_the_video_hook_not_http() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (mgr, db) = temp_mgr(&rt, "vidresume");
        let dir = std::env::temp_dir();
        let v = add(&rt, &mgr, &dir, "clip.mp4");
        *v.video_format.lock().unwrap() = "bv*+ba/b".into();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        *mgr.video_resume.lock().unwrap() = Some(Arc::new(move |_t| {
            c.fetch_add(1, Ordering::SeqCst);
        }));
        rt.block_on(mgr.resume_download(&v.id));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "video hook invoked");
        assert_eq!(*v.status.lock().unwrap(), DownloadStatus::Connecting);
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn clear_history_forgets_everything_but_keeps_files() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (mgr, db) = temp_mgr(&rt, "clean");
        let dir = std::env::temp_dir().join(format!("fd_clean_{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = add(&rt, &mgr, &dir, "a.bin");
        std::fs::write(&a.save_path, b"x").unwrap();
        *a.status.lock().unwrap() = DownloadStatus::Downloading;
        add(&rt, &mgr, &dir, "b.bin");
        assert_eq!(mgr.clear_history(), 2);
        assert!(a.pause_flag.load(Ordering::Relaxed), "running task is stopped");
        assert!(a.save_path.exists());
        assert!(mgr.tasks.lock().unwrap().is_empty());
        assert!(mgr.db.load_all().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn replace_task_url_keeps_identity_progress_and_persists() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let path = std::env::temp_dir().join(format!("fd_mgr_refresh_{stamp}.db"));
        let mgr = DownloadManager::with_db(rt.handle().clone(), Database::init_at(path.clone()).unwrap());
        let task = rt.block_on(mgr.add_download(
            "https://old.example.com/f.bin?token=dead".into(),
            "f.bin".into(),
            std::env::temp_dir().to_string_lossy().to_string(),
            4,
            String::new(),
            String::new(),
            "UA/1".into(),
            String::new(),
            false,
        ));
        task.total_size.store(1000, Ordering::Relaxed);
        task.downloaded_bytes.store(400, Ordering::Relaxed);
        *task.status.lock().unwrap() = DownloadStatus::Error("HTTP 403".into());

        let fresh = mgr
            .replace_task_url(&task.id, "https://new.example.com/f.bin?token=ok", "c=1".into(), "https://ref/".into())
            .expect("task exists");
        assert_eq!(fresh.id, task.id);
        assert_eq!(fresh.url, "https://new.example.com/f.bin?token=ok");
        assert_eq!(fresh.save_path, task.save_path);
        assert_eq!(fresh.downloaded_bytes.load(Ordering::Relaxed), 400);
        assert_eq!(fresh.total_size.load(Ordering::Relaxed), 1000);
        assert_eq!(fresh.cookies, "c=1");
        assert_eq!(*fresh.user_agent.lock().unwrap(), "UA/1");
        assert_eq!(*fresh.status.lock().unwrap(), DownloadStatus::Paused);
        assert!(task.pause_flag.load(Ordering::Relaxed), "old task must be stopped");
        {
            let tasks = mgr.tasks.lock().unwrap();
            assert_eq!(tasks.len(), 1);
            assert!(Arc::ptr_eq(&tasks[0], &fresh));
        }
        let rec = mgr.db.load_all().unwrap().into_iter().find(|r| r.id == task.id).unwrap();
        assert_eq!(rec.url, "https://new.example.com/f.bin?token=ok");
        assert!(mgr.replace_task_url("nope", "https://x/", String::new(), String::new()).is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scheduler_tick_leaves_errors_stopped() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (mgr, db) = temp_mgr(&rt, "sched");
        mgr.scheduler_enabled.store(1, Ordering::Relaxed);
        let task = add(&rt, &mgr, &std::env::temp_dir(), "stuck.bin");
        *task.status.lock().unwrap() = DownloadStatus::Error("yt-dlp failed: Unsupported URL".into());
        mgr.scheduler_tick();
        assert!(matches!(*task.status.lock().unwrap(), DownloadStatus::Error(_)));
        let _ = std::fs::remove_file(db);
    }
}
