//! Main download list: multi-selection, right-click menu actions (IDM-style),
//! Properties dialog, delete confirmation and Settings › Clean.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::engine::downloader::DownloadStatus;
use crate::engine::manager::DownloadManager;
use crate::selection::Selection;
use crate::{float_ui, logutil, torrent, DownloadTaskItem, MainWindow, PropRow, ProtocolType, TaskStatus};

pub type TorrentSlot = Arc<std::sync::Mutex<Option<Arc<torrent::TorrentEngine>>>>;

/// Split list ids into HTTP task ids and torrent engine ids.
pub fn split_targets(ids: &[String]) -> (Vec<String>, Vec<usize>) {
    let mut http = Vec::new();
    let mut torrents = Vec::new();
    for id in ids {
        match id.strip_prefix("torrent:").map(|n| n.parse::<usize>()) {
            Some(Ok(n)) => torrents.push(n),
            Some(Err(_)) => {}
            None if id.starts_with("tdone:") => {}
            None => http.push(id.clone()),
        }
    }
    (http, torrents)
}

/// Released (finished, no longer in the BitTorrent session) torrent rows.
pub fn done_torrent_ids(ids: &[String]) -> Vec<String> {
    ids.iter().filter(|id| id.starts_with("tdone:")).cloned().collect()
}

/// What "Preview media" opens for a download at `path` (a file, or a torrent
/// folder → its largest video / audio file). Err = message for the status bar.
pub fn preview_target(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    const MEDIA: &[&str] = &[
        "mp4", "mkv", "webm", "avi", "mov", "wmv", "flv", "m4v", "mpg", "mpeg", "ts", "m2ts", "3gp",
        "mp3", "m4a", "aac", "flac", "wav", "ogg", "opus", "wma",
    ];
    let is_media = |p: &std::path::Path| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| MEDIA.contains(&e.to_ascii_lowercase().as_str()))
    };
    if path.is_dir() {
        let mut best: Option<(u64, std::path::PathBuf)> = None;
        let mut stack = vec![path.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if is_media(&p) {
                    let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                    if best.as_ref().is_none_or(|(b, _)| len > *b) {
                        best = Some((len, p));
                    }
                }
            }
        }
        return best.map(|(_, p)| p).ok_or_else(|| "No video or audio file in this download".to_string());
    }
    if !path.exists() {
        return Err("Preview: nothing downloaded yet".into());
    }
    if is_media(path) {
        Ok(path.to_path_buf())
    } else {
        Err("Preview: this is not a video or audio file".into())
    }
}

/// Confirmation text for deleting `n` items.
pub fn delete_prompt(n: usize, first_name: &str) -> String {
    if n == 1 {
        format!("Remove \"{first_name}\" from the download list?")
    } else {
        format!("Remove {n} downloads from the download list?")
    }
}

pub struct ListCtx {
    pub ui: slint::Weak<MainWindow>,
    pub mgr: Arc<DownloadManager>,
    pub te: TorrentSlot,
    pub rt: tokio::runtime::Handle,
    pub model: Rc<VecModel<DownloadTaskItem>>,
    pub sel: RefCell<Selection>,
    /// Ids of the rows currently on screen, in order (refreshed by the UI timer).
    pub view: RefCell<Vec<String>>,
    pending_delete: RefCell<Vec<String>>,
    props_id: RefCell<Option<String>>,
}

impl ListCtx {
    pub fn new(
        ui: &MainWindow,
        mgr: Arc<DownloadManager>,
        te: TorrentSlot,
        rt: tokio::runtime::Handle,
        model: Rc<VecModel<DownloadTaskItem>>,
    ) -> Rc<Self> {
        Rc::new(Self {
            ui: ui.as_weak(),
            mgr,
            te,
            rt,
            model,
            sel: RefCell::new(Selection::default()),
            view: RefCell::new(Vec::new()),
            pending_delete: RefCell::new(Vec::new()),
            props_id: RefCell::new(None),
        })
    }

    /// Re-paint the `checked` flags in place (no model rebuild → no scroll jump).
    pub fn repaint_selection(&self) {
        let sel = self.sel.borrow();
        for i in 0..self.model.row_count() {
            if let Some(mut row) = self.model.row_data(i) {
                let want = sel.is_selected(row.id.as_str());
                if row.checked != want {
                    row.checked = want;
                    self.model.set_row_data(i, row);
                }
            }
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_selection_count(sel.ids.len() as i32);
            let anchor_idx = sel
                .anchor
                .as_ref()
                .and_then(|a| self.view.borrow().iter().position(|v| v == a))
                .map(|i| i as i32)
                .unwrap_or(-1);
            if sel.ids.is_empty() {
                ui.set_selected_index(-1);
            } else if anchor_idx >= 0 {
                ui.set_selected_index(anchor_idx);
            }
        }
    }

    /// Selected rows in screen order (toolbar / keyboard actions).
    pub fn current_targets(&self) -> Vec<String> {
        self.sel.borrow().ordered(&self.view.borrow())
    }

    fn row_by_id(&self, id: &str) -> Option<DownloadTaskItem> {
        self.model.iter().find(|r| r.id.as_str() == id)
    }

    pub fn press(&self, index: usize, ctrl: bool, shift: bool) {
        let view = self.view.borrow().clone();
        self.sel.borrow_mut().press(&view, index, ctrl, shift);
        self.repaint_selection();
    }

    pub fn key(self: &Rc<Self>, action: &str) {
        match action {
            "select-all" => {
                let view = self.view.borrow().clone();
                self.sel.borrow_mut().select_all(&view);
                self.repaint_selection();
            }
            "clear" => {
                self.sel.borrow_mut().clear();
                self.repaint_selection();
            }
            other => {
                let targets = self.current_targets();
                self.run(other, targets);
            }
        }
    }

    pub fn menu(self: &Rc<Self>, action: &str, clicked_id: &str) {
        if action == "select-all" {
            return self.key("select-all");
        }
        let mut targets = self.sel.borrow_mut().targets_for(clicked_id);
        let view = self.view.borrow().clone();
        targets.sort_by_key(|id| view.iter().position(|v| v == id).unwrap_or(usize::MAX));
        self.repaint_selection();
        self.run(action, targets);
    }

    /// Execute a list action on `ids`.
    pub fn run(self: &Rc<Self>, action: &str, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let first = ids[0].clone();
        match action {
            "open" => self.open_file(&first),
            "open-folder" => self.open_folder(&first),
            "properties" => self.show_properties(&first),
            "preview" => self.preview(&first),
            "copy-url" => {
                if let Some(row) = self.row_by_id(&first) {
                    copy_text(row.url_or_magnet.as_str());
                    if let Some(ui) = self.ui.upgrade() {
                        ui.set_active_status_text("Address copied".into());
                    }
                }
            }
            "seed" => self.seed(&done_torrent_ids(&ids)),
            "resume" | "pause" => {
                // Resuming a finished, released torrent = seed it again.
                if action == "resume" {
                    self.seed(&done_torrent_ids(&ids));
                }
                self.resume_or_pause(&ids, action == "resume")
            }
            "redownload" | "refresh-link" => self.open_catcher_for(&first, action == "refresh-link"),
            "delete" | "delete-files" => self.ask_delete(ids, action == "delete-files"),
            other => logutil::log_info(&format!("list action '{other}' ignored")),
        }
    }

    /// Seed finished torrents again (files already on disk are re-checked, nothing
    /// is downloaded). They keep seeding until the user stops them.
    fn seed(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let done: Vec<crate::db::DoneTorrent> =
            self.mgr.db.done_torrents().into_iter().filter(|d| ids.contains(&d.id)).collect();
        let Some(eng) = self.te.lock().unwrap().clone() else {
            self.done_message("BitTorrent engine is not ready yet".into());
            return;
        };
        let mgr = Arc::clone(&self.mgr);
        let ui = self.ui.clone();
        self.rt.spawn(async move {
            for d in done {
                let source = torrent::seed::seed_source(&d.source, &d.info_hash);
                torrent::seed::mark(&mgr.db, &d.info_hash);
                match eng.seed_existing(&source, std::path::Path::new(&d.save_path)).await {
                    Ok(id) => {
                        let _ = mgr.db.delete_torrent(&d.id);
                        let _ = mgr.db.start_torrent_row(
                            &format!("torrent:{id}"),
                            &d.info_hash,
                            &d.source,
                            &d.name,
                            &d.save_path,
                            "Seeding",
                            &d.created_at,
                        );
                        logutil::log_info(&format!("seeding {} again (id {id})", d.name));
                    }
                    Err(e) => {
                        torrent::seed::unmark(&mgr.db, &d.info_hash);
                        logutil::log_warn(&format!("seed {}: {e:#}", d.name));
                        let msg = format!("Could not seed {}: {e}", d.name);
                        let _ = ui.upgrade_in_event_loop(move |ui| ui.set_active_status_text(msg.into()));
                    }
                }
            }
        });
    }

    fn resume_or_pause(&self, ids: &[String], resume: bool) {
        let (http, torrents) = split_targets(ids);
        let mgr = Arc::clone(&self.mgr);
        let te = Arc::clone(&self.te);
        self.rt.spawn(async move {
            for id in http {
                if resume {
                    mgr.resume_download(&id).await;
                } else {
                    mgr.pause_download(&id).await;
                }
            }
            let eng = te.lock().unwrap().clone();
            if let Some(eng) = eng {
                for tid in torrents {
                    let _ = if resume { eng.resume(tid).await } else { eng.pause(tid).await };
                }
            }
        });
    }

    fn file_path(&self, id: &str) -> Option<std::path::PathBuf> {
        if let Some(tid) = crate::parse_torrent_list_id(id) {
            let eng = self.te.lock().unwrap().clone()?;
            let t = eng.list_with_stats().into_iter().find(|t| t.id == tid)?;
            return Some(torrent::torrent_content_path(std::path::Path::new(&t.save_dir), &t.name));
        }
        if id.starts_with("tdone:") {
            let d = self.mgr.db.done_torrents().into_iter().find(|d| d.id == id)?;
            return Some(torrent::torrent_content_path(std::path::Path::new(&d.save_path), &d.name));
        }
        let tasks = self.mgr.tasks.lock().unwrap();
        tasks.iter().find(|t| t.id == id).map(|t| t.file_path())
    }

    fn open_file(&self, id: &str) {
        let Some(row) = self.row_by_id(id) else { return };
        if row.status != TaskStatus::Completed && row.status != TaskStatus::Seeding {
            // Not finished yet → show its progress window instead (IDM behaviour).
            if let Some(floats) = float_ui::get() {
                floats.open_progress(float_ui::ProgressSnap {
                    id: row.id.to_string(),
                    filename: row.name.to_string(),
                    status: crate::task_status_text(row.status).into(),
                    percent: row.progress,
                    speed: row.down_speed.to_string(),
                    detail: row.downloaded_text.to_string(),
                    path: row.save_path.to_string(),
                    done: false,
                    paused: row.status == TaskStatus::Paused,
                    connections: Vec::new(),
                    ..Default::default()
                });
            }
            return;
        }
        let Some(p) = self.file_path(id) else { return };
        if p.exists() {
            if let Err(e) = open::that(&p) {
                logutil::log_warn(&format!("open {}: {e}", p.display()));
                self.done_message(format!("Could not open file: {e}"));
            }
        } else {
            // Moved / renamed / deleted outside the app → show where it should be.
            self.done_message(format!("File not found: {}", p.display()));
            crate::open_file_in_explorer(&p);
        }
    }

    /// IDM "Preview": play the file while it is still downloading (players show
    /// what has arrived; torrents in Sequential mode fill from the start).
    fn preview(&self, id: &str) {
        let is_video_job = self.mgr.tasks.lock().unwrap().iter().any(|t| {
            t.id == id
                && *t.status.lock().unwrap() != DownloadStatus::Completed
                && (t.external_progress.load(Ordering::Relaxed) || !t.video_format.lock().unwrap().is_empty())
        });
        if is_video_job {
            self.done_message("Preview: video and audio are downloaded separately — it opens once they are merged".into());
            return;
        }
        let Some(p) = self.file_path(id) else {
            self.done_message("Preview: nothing downloaded yet".into());
            return;
        };
        match preview_target(&p) {
            Ok(target) => {
                if let Err(e) = open::that(&target) {
                    logutil::log_warn(&format!("preview {}: {e}", target.display()));
                    self.done_message(format!("Preview: no program could open {} ({e})", target.display()));
                }
            }
            Err(msg) => self.done_message(msg),
        }
    }

    fn open_folder(&self, id: &str) {
        if let Some(p) = self.file_path(id) {
            crate::open_file_in_explorer(&p);
        }
    }

    fn open_catcher_for(&self, id: &str, refresh: bool) {
        let Some(row) = self.row_by_id(id) else { return };
        if row.protocol != ProtocolType::Http {
            return;
        }
        let Some(floats) = float_ui::get() else { return };
        let threads = crate::settings::SettingsStore::load(&self.mgr.db).default_threads.max(1) as i32;
        floats.show_http_catcher(float_ui::HttpCatcherFields {
            url: row.url_or_magnet.to_string(),
            filename: row.name.to_string(),
            save_dir: std::path::Path::new(row.save_path.as_str())
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| self.mgr.default_save_dir().to_string_lossy().to_string()),
            size: row.size_text.to_string(),
            resume_supported: row.resume_supported,
            category: crate::file_category_text(row.category).into(),
            threads,
            cookies: String::new(),
            referrer: String::new(),
            quality: String::new(),
            source: if refresh { "Refresh download address — paste the new link".into() } else { String::new() },
            format_id: String::new(),
            user_agent: String::new(),
            refresh_task_id: if refresh { row.id.to_string() } else { String::new() },
        });
    }

    fn ask_delete(&self, ids: Vec<String>, with_files: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let first_name = self.row_by_id(&ids[0]).map(|r| r.name.to_string()).unwrap_or_default();
        ui.set_confirm_title(if ids.len() == 1 { "Delete download".into() } else { format!("Delete {} downloads", ids.len()).into() });
        ui.set_confirm_message(delete_prompt(ids.len(), &first_name).into());
        ui.set_confirm_check_label("Also delete the file(s) from disk".into());
        ui.set_confirm_checked(with_files);
        ui.set_confirm_ok_label("Delete".into());
        ui.set_confirm_kind("delete".into());
        *self.pending_delete.borrow_mut() = ids;
        ui.set_show_confirm(true);
    }

    pub fn request_clean(&self, kind: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (title, msg, ok) = if kind == "all" {
            (
                "Clean download list",
                "Remove EVERY download (HTTP and torrents) from the list and history? Running downloads are stopped. Files already on disk are kept.",
                "Clean all",
            )
        } else {
            (
                "Remove completed",
                "Remove all completed downloads from the list? Files on disk are kept.",
                "Remove",
            )
        };
        ui.set_confirm_title(title.into());
        ui.set_confirm_message(msg.into());
        ui.set_confirm_check_label("".into());
        ui.set_confirm_checked(false);
        ui.set_confirm_ok_label(ok.into());
        ui.set_confirm_kind(format!("clean-{kind}").into());
        ui.set_show_confirm(true);
    }

    pub fn confirm(&self, kind: &str, checked: bool) {
        match kind {
            "delete" => {
                let ids = std::mem::take(&mut *self.pending_delete.borrow_mut());
                self.delete_now(&ids, checked);
            }
            "clean-all" => {
                let n = self.mgr.clear_history();
                let torrents: Vec<String> = self
                    .te
                    .lock()
                    .unwrap()
                    .clone()
                    .map(|e| e.list_with_stats().into_iter().map(|t| format!("torrent:{}", t.id)).collect())
                    .unwrap_or_default();
                let mut torrents = torrents;
                torrents.extend(self.mgr.db.done_torrents().into_iter().map(|d| d.id));
                let nt = torrents.len();
                self.delete_now(&torrents, false);
                self.done_message(format!("Download list cleaned ({} items)", n + nt));
            }
            "clean-completed" => {
                let done: Vec<String> = self
                    .mgr
                    .tasks
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|t| *t.status.lock().unwrap() == DownloadStatus::Completed)
                    .map(|t| t.id.clone())
                    .collect();
                let n = self.mgr.remove_tasks(&done, false);
                // Finished torrents that are no longer seeding (paused after the ratio/time limit).
                let finished: Vec<String> = self
                    .te
                    .lock()
                    .unwrap()
                    .clone()
                    .map(|e| {
                        e.list_with_stats()
                            .into_iter()
                            .filter(|t| t.finished && t.status != "Seeding")
                            .map(|t| format!("torrent:{}", t.id))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut finished = finished;
                finished.extend(self.mgr.db.done_torrents().into_iter().map(|d| d.id));
                let nt = finished.len();
                self.delete_now(&finished, false);
                self.done_message(format!("Removed {} completed item(s)", n + nt));
            }
            _ => {}
        }
    }

    fn done_message(&self, msg: String) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_active_status_text(msg.into());
        }
    }

    fn delete_now(&self, ids: &[String], with_files: bool) {
        let (http, torrents) = split_targets(ids);
        let n = self.mgr.remove_tasks(&http, with_files);
        // Released torrents: only a DB row (+ files on disk) is left.
        for id in done_torrent_ids(ids) {
            if with_files && let Some(p) = self.file_path(&id) {
                let res = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
                if let Err(e) = res {
                    logutil::log_warn(&format!("delete files {}: {e}", p.display()));
                }
            }
            let _ = self.mgr.db.delete_torrent(&id);
        }
        if !torrents.is_empty() {
            let te = Arc::clone(&self.te);
            let mgr = Arc::clone(&self.mgr);
            self.rt.spawn(async move {
                let eng = te.lock().unwrap().clone();
                if let Some(eng) = eng {
                    let hashes: Vec<(usize, String)> =
                        eng.list_with_stats().into_iter().map(|t| (t.id, t.info_hash)).collect();
                    for tid in torrents {
                        if let Some((_, h)) = hashes.iter().find(|(i, _)| *i == tid) {
                            torrent::seed::unmark(&mgr.db, h);
                        }
                        if let Err(e) = eng.delete(tid, with_files).await {
                            logutil::log_warn(&format!("delete torrent {tid}: {e:#}"));
                        }
                        let _ = mgr.db.delete_torrent(&format!("torrent:{tid}"));
                    }
                }
            });
        }
        logutil::log_info(&format!("deleted {} item(s) files={with_files} (http {n})", ids.len()));
        {
            let mut sel = self.sel.borrow_mut();
            for id in ids {
                sel.ids.remove(id);
            }
            if sel.anchor.as_ref().is_some_and(|a| ids.contains(a)) {
                sel.anchor = None;
            }
        }
        self.repaint_selection();
        if let Some(ui) = self.ui.upgrade() {
            if self.sel.borrow().ids.is_empty() {
                ui.set_selected_index(-1);
            }
            if self.props_id.borrow().as_ref().is_some_and(|p| ids.contains(p)) {
                ui.set_show_properties(false);
            }
        }
    }

    fn show_properties(&self, id: &str) {
        let Some(row) = self.row_by_id(id) else { return };
        let Some(ui) = self.ui.upgrade() else { return };
        let mut rows: Vec<(String, String)> = Vec::new();
        let torrent = row.protocol == ProtocolType::BitTorrent;
        rows.push(("File name".into(), row.name.to_string()));
        rows.push(("Status".into(), crate::task_status_text(row.status).into()));
        rows.push(("Type".into(), if torrent { "BitTorrent".into() } else { "HTTP / Direct".into() }));
        rows.push(("Size".into(), row.size_text.to_string()));
        rows.push(("Downloaded".into(), format!("{} ({:.1}%)", row.downloaded_text, row.progress * 100.0)));
        if torrent {
            rows.push(("Save folder".into(), row.save_path.to_string()));
            rows.push(("Magnet / source".into(), row.url_or_magnet.to_string()));
            rows.push(("Seeds / peers".into(), format!("{} / {}", row.seeds_connected, row.peers_connected)));
            rows.push(("Share ratio".into(), row.share_ratio.to_string()));
            if let Some(tid) = crate::parse_torrent_list_id(id)
                && let Some(eng) = self.te.lock().unwrap().clone()
            {
                if let Some(t) = eng.list_with_stats().into_iter().find(|t| t.id == tid) {
                    rows.push(("Info hash".into(), t.info_hash.clone()));
                    rows.push(("Uploaded".into(), crate::ui_map::chunk_bytes_text(t.uploaded, 0)));
                }
                let trackers = eng.inspector_data(tid).2;
                if !trackers.is_empty() {
                    rows.push(("Trackers".into(), trackers.join("\n")));
                }
            }
            if let Some(hash) = id.strip_prefix("tdone:") {
                rows.push(("Info hash".into(), hash.to_string()));
                rows.push(("Seeding".into(), "Stopped — files released".into()));
            }
            rows.push(("Added".into(), row.added_at.to_string()));
        } else {
            rows.push(("Saved to".into(), row.save_path.to_string()));
            rows.push(("Address (URL)".into(), row.url_or_magnet.to_string()));
            rows.push(("Category".into(), crate::file_category_text(row.category).into()));
            rows.push(("Resume support".into(), if row.resume_supported { "Yes".into() } else { "No / unknown".into() }));
            let tasks = self.mgr.tasks.lock().unwrap();
            if let Some(t) = tasks.iter().find(|t| t.id == id) {
                rows.push(("Connections".into(), t.threads.to_string()));
                if !t.referrer.is_empty() {
                    rows.push(("Referrer".into(), t.referrer.clone()));
                }
                rows.push(("Added".into(), t.created_at.clone()));
                rows.push((
                    "Bytes".into(),
                    format!(
                        "{} of {}",
                        t.downloaded_bytes.load(Ordering::Relaxed),
                        t.total_size.load(Ordering::Relaxed)
                    ),
                ));
            }
        }
        let model: Vec<PropRow> = rows
            .into_iter()
            .map(|(label, value)| PropRow { label: label.into(), value: value.into() })
            .collect();
        ui.set_props_rows(ModelRc::new(VecModel::from(model)));
        ui.set_props_title(row.name.clone());
        ui.set_props_torrent(torrent);
        ui.set_props_completed(matches!(row.status, TaskStatus::Completed | TaskStatus::Seeding));
        *self.props_id.borrow_mut() = Some(id.to_string());
        ui.set_show_properties(true);
    }

    pub fn props_action(self: &Rc<Self>, action: &str) {
        let Some(id) = self.props_id.borrow().clone() else { return };
        if action == "refresh-link"
            && let Some(ui) = self.ui.upgrade()
        {
            ui.set_show_properties(false);
        }
        self.run(action, vec![id]);
    }
}

fn copy_text(text: &str) {
    #[cfg(windows)]
    {
        let _ = crate::set_clipboard_text(text);
    }
    #[cfg(not(windows))]
    {
        let _ = text;
    }
}

pub fn wire(ui: &MainWindow, ctx: &Rc<ListCtx>) {
    {
        let ctx = Rc::clone(ctx);
        ui.on_row_pressed(move |index, ctrl, shift| ctx.press(index.max(0) as usize, ctrl, shift));
    }
    {
        let ctx = Rc::clone(ctx);
        ui.on_row_menu(move |action, id| ctx.menu(action.as_str(), id.as_str()));
    }
    {
        let ctx = Rc::clone(ctx);
        ui.on_list_key(move |action| ctx.key(action.as_str()));
    }
    {
        let ctx = Rc::clone(ctx);
        ui.on_props_action(move |action| ctx.props_action(action.as_str()));
    }
    {
        let ctx = Rc::clone(ctx);
        ui.on_confirm_accept(move |kind, checked| ctx.confirm(kind.as_str(), checked));
    }
    {
        let ctx = Rc::clone(ctx);
        ui.on_request_clean(move |kind| ctx.request_clean(kind.as_str()));
    }
    {
        // Inspector › General › Preview media (was never connected → did nothing).
        let ctx = Rc::clone(ctx);
        ui.on_preview_media(move || {
            if let Some(id) = ctx.current_targets().into_iter().next() {
                ctx.run("preview", vec![id]);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_http_and_torrent_ids() {
        let ids: Vec<String> = ["abc", "torrent:3", "torrent:x", "def", "torrent:10"].iter().map(|s| s.to_string()).collect();
        let (http, t) = split_targets(&ids);
        assert_eq!(http, vec!["abc", "def"]);
        assert_eq!(t, vec![3, 10]);
        let ids: Vec<String> = ["abc", "tdone:ff", "torrent:1"].iter().map(|s| s.to_string()).collect();
        let (http, t) = split_targets(&ids);
        assert_eq!(http, vec!["abc"], "released torrents are not HTTP tasks");
        assert_eq!(t, vec![1]);
        assert_eq!(done_torrent_ids(&ids), vec!["tdone:ff"]);
    }

    #[test]
    fn preview_picks_a_media_file() {
        let dir = std::env::temp_dir().join(format!("fd_prev_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Show/Extras")).unwrap();
        std::fs::write(dir.join("Show/readme.txt"), vec![0u8; 5000]).unwrap();
        std::fs::write(dir.join("Show/ep1.mkv"), vec![0u8; 300]).unwrap();
        std::fs::write(dir.join("Show/Extras/trailer.MP4"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.join("song.mp3"), b"x").unwrap();
        std::fs::write(dir.join("setup.exe"), b"x").unwrap();
        // File: media → itself; other types are refused (never "preview" an .exe).
        assert_eq!(preview_target(&dir.join("song.mp3")).unwrap(), dir.join("song.mp3"));
        assert!(preview_target(&dir.join("setup.exe")).unwrap_err().contains("not a video or audio"));
        // Folder (torrent): largest media file, searching sub-folders.
        assert_eq!(preview_target(&dir.join("Show")).unwrap(), dir.join("Show/ep1.mkv"));
        assert!(preview_target(&dir.join("missing.mp4")).unwrap_err().contains("nothing downloaded"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_prompt_wording() {
        assert_eq!(delete_prompt(1, "a.zip"), "Remove \"a.zip\" from the download list?");
        assert_eq!(delete_prompt(4, "a.zip"), "Remove 4 downloads from the download list?");
    }
}
