//! Independent download windows (IDM-style): one info dialog and one progress
//! window per download. They do not show or raise the main list window.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use slint::ComponentHandle;


use crate::{
    ActiveProgressWindow, ChunkBarData, CompletionWindow, FloatingWidgetWindow,
    GrabGroupItemData, GrabGroupWindow, GrabLinkData, GrabberWindow, HttpCatcherWindow,
    ProgressConnectionRow, TorrentCatcherWindow, TorrentFileRow,
};

pub struct HttpCatcherFields {
    pub url: String,
    pub filename: String,
    pub save_dir: String,
    pub size: String,
    pub resume_supported: bool,
    pub category: String,
    pub threads: i32,
    pub cookies: String,
    pub referrer: String,
    pub quality: String,
    pub source: String,
    pub format_id: String,
    pub user_agent: String,
    /// Non-empty when the catcher was opened by "Refresh Link" for an existing task.
    pub refresh_task_id: String,
}

#[derive(Default)]
pub struct ProgressSnap {
    pub id: String,
    pub filename: String,
    pub status: String,
    pub percent: f32,
    pub speed: String,
    pub detail: String,
    pub path: String,
    pub done: bool,
    pub paused: bool,
    pub connections: Vec<ProgressConnectionSnap>,
    /// "4.20 GB" (empty = unknown yet).
    pub size: String,
    /// "1.90 GB (45.2%)".
    pub downloaded: String,
    /// "1m 34s".
    pub eta: String,
    /// "Yes" / "No" / "".
    pub resume: String,
    /// This download's own speed cap (bytes/sec, 0 = none).
    pub limit_bps: u64,
}

pub struct ProgressConnectionSnap {
    pub id: i32,
    pub status: String,
    pub progress: f32,
    pub speed: String,
    /// "12.3 MB / 50.0 MB" — bytes received by this split chunk.
    pub downloaded: String,
}

type InfoAction = Arc<dyn Fn(String, String, String, String, i32, String, String) + Send + Sync>;
type IdAction = Arc<dyn Fn(String) + Send + Sync>;
type TextAction = Arc<dyn Fn(String) + Send + Sync>;
type VoidAction = Arc<dyn Fn() + Send + Sync>;
/// selected links, cookies, referrer, user_agent, save_dir
type GrabStartAction =
    Arc<dyn Fn(Vec<(String, String)>, String, String, String, String) + Send + Sync>;
/// source, save_dir, only_file_indexes, paused, sequential_download
/// (source, save_dir, torrent name, only_files, paused, sequential)
type TorrentConfirmAction = Arc<dyn Fn(String, String, String, Vec<usize>, bool, bool) + Send + Sync>;

#[derive(Clone)]
pub struct TorrentCatcherFile {
    pub index: usize,
    pub name: String,
    pub length: u64,
    pub selected: bool,
}

#[derive(Clone)]
pub struct TorrentCatcherFields {
    pub source: String,
    pub title: String,
    pub total_bytes: u64,
    pub status: String,
    pub save_dir: String,
    pub ready: bool,
    pub files: Vec<TorrentCatcherFile>,
}

#[derive(Clone)]
pub struct GroupItemSnap {
    pub id: String,
    pub filename: String,
    pub status: String,
    pub active: bool,
    pub done_ok: bool,
    pub failed: bool,
}

#[derive(Clone)]
pub struct GrabLinkItem {
    pub url: String,
    pub filename: String,
    pub selected: bool,
}

static INSTALLED: OnceLock<Arc<FloatUi>> = OnceLock::new();

pub fn install(ui: Arc<FloatUi>) {
    let _ = INSTALLED.set(ui);
}

pub fn get() -> Option<Arc<FloatUi>> {
    INSTALLED.get().cloned()
}

pub struct FloatUi {
    http_catcher: Mutex<Option<slint::Weak<HttpCatcherWindow>>>,
    progress: Mutex<HashMap<String, slint::Weak<ActiveProgressWindow>>>,
    completion: Mutex<HashMap<String, slint::Weak<CompletionWindow>>>,
    completed_seen: Mutex<HashSet<String>>,
    widget: Mutex<Option<slint::Weak<FloatingWidgetWindow>>>,
    grabber: Mutex<Option<slint::Weak<GrabberWindow>>>,
    grab_group: Mutex<Option<slint::Weak<GrabGroupWindow>>>,
    torrent_catcher: Mutex<Option<slint::Weak<TorrentCatcherWindow>>>,
    grab_items: Mutex<Vec<GrabLinkItem>>,
    grab_page: Mutex<String>,
    grab_cookies: Mutex<String>,
    grab_ua: Mutex<String>,
    group_folder: Mutex<String>,
    group_task_ids: Mutex<Vec<String>>,
    torrent_source: Mutex<String>,
    torrent_files: Mutex<Vec<TorrentCatcherFile>>,
    on_start: Mutex<Option<InfoAction>>,
    on_later: Mutex<Option<InfoAction>>,
    on_pause: Mutex<Option<IdAction>>,
    on_limit: Mutex<Option<Arc<dyn Fn(String, u64) + Send + Sync>>>,
    on_cancel: Mutex<Option<IdAction>>,
    on_open: Mutex<Option<IdAction>>,
    on_open_folder: Mutex<Option<IdAction>>,
    on_stop_seeding: Mutex<Option<IdAction>>,
    on_widget_drop: Mutex<Option<TextAction>>,
    on_toggle_main: Mutex<Option<VoidAction>>,
    on_grab_start: Mutex<Option<GrabStartAction>>,
    on_torrent_confirm: Mutex<Option<TorrentConfirmAction>>,
    /// format id + quality label for the info window currently shown.
    pending_format: Mutex<(String, String)>,
    pending_ua: Mutex<String>,
    pending_refresh: Mutex<String>,
}

impl FloatUi {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            http_catcher: Mutex::new(None),
            progress: Mutex::new(HashMap::new()),
            completion: Mutex::new(HashMap::new()),
            completed_seen: Mutex::new(HashSet::new()),
            widget: Mutex::new(None),
            grabber: Mutex::new(None),
            grab_group: Mutex::new(None),
            torrent_catcher: Mutex::new(None),
            grab_items: Mutex::new(Vec::new()),
            grab_page: Mutex::new(String::new()),
            grab_cookies: Mutex::new(String::new()),
            grab_ua: Mutex::new(String::new()),
            group_folder: Mutex::new(String::new()),
            group_task_ids: Mutex::new(Vec::new()),
            torrent_source: Mutex::new(String::new()),
            torrent_files: Mutex::new(Vec::new()),
            on_start: Mutex::new(None),
            on_later: Mutex::new(None),
            on_pause: Mutex::new(None),
            on_limit: Mutex::new(None),
            on_cancel: Mutex::new(None),
            on_open: Mutex::new(None),
            on_open_folder: Mutex::new(None),
            on_stop_seeding: Mutex::new(None),
            on_widget_drop: Mutex::new(None),
            on_toggle_main: Mutex::new(None),
            on_grab_start: Mutex::new(None),
            on_torrent_confirm: Mutex::new(None),
            pending_format: Mutex::new((String::new(), String::new())),
            pending_ua: Mutex::new(String::new()),
            pending_refresh: Mutex::new(String::new()),
        })
    }

    pub fn set_on_torrent_confirm(&self, f: TorrentConfirmAction) {
        *self.on_torrent_confirm.lock().unwrap() = Some(f);
    }

    pub fn show_torrent_catcher(self: &Arc<Self>, fields: TorrentCatcherFields) {
        let this = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || {
            this.show_torrent_catcher_ui(fields);
        });
    }

    fn show_torrent_catcher_ui(self: &Arc<Self>, fields: TorrentCatcherFields) {
        *self.torrent_source.lock().unwrap() = fields.source.clone();
        *self.torrent_files.lock().unwrap() = fields.files.clone();
        let win = if let Some(w) = self
            .torrent_catcher
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            w
        } else {
            let win = TorrentCatcherWindow::new().expect("torrent catcher");
            apply_theme(&win);
            let this = Arc::clone(self);
            let _ = win.window().on_close_requested(move || {
                this.clear_torrent_catcher_state();
                slint::CloseRequestResponse::HideWindow
            });
            self.wire_torrent_catcher(win.as_weak());
            *self.torrent_catcher.lock().unwrap() = Some(win.as_weak());
            win
        };
        win.set_torrent_title(fields.title.into());
        win.set_torrent_size(format_size(fields.total_bytes).into());
        win.set_torrent_status(fields.status.into());
        win.set_save_dir(fields.save_dir.into());
        win.set_ready(fields.ready);
        win.set_sequential_download(false);
        self.refresh_torrent_catcher_model(&win);
        place_window(&win, 0, 480, 440);
        let _ = win.show();
    }

    fn refresh_torrent_catcher_model(&self, win: &TorrentCatcherWindow) {
        let files = self.torrent_files.lock().unwrap();
        let mut selected_bytes = 0u64;
        let mut selected_count = 0i32;
        let rows: Vec<TorrentFileRow> = files
            .iter()
            .map(|f| {
                if f.selected {
                    selected_bytes += f.length;
                    selected_count += 1;
                }
                TorrentFileRow {
                    index: f.index as i32,
                    name: f.name.clone().into(),
                    size_str: format_size(f.length).into(),
                    selected: f.selected,
                }
            })
            .collect();
        if let Some(m) = crate::ui_map::sync_model_rc(&win.get_files(), rows) {
            win.set_files(m);
        }
        win.set_selected_summary(
            format!(
                "Total selected: {selected_count} files ({})",
                format_size(selected_bytes)
            )
            .into(),
        );
    }

    fn wire_torrent_catcher(self: &Arc<Self>, weak: slint::Weak<TorrentCatcherWindow>) {
        let this = Arc::clone(self);
        let this_cancel = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_cancel(move || {
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            this_cancel.clear_torrent_catcher_state();
        });

        let this_b = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_browse_folder(move || {
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Torrent save folder")
                .pick_folder()
            {
                if let Some(win) = w.upgrade() {
                    win.set_save_dir(path.to_string_lossy().to_string().into());
                }
                let _ = this_b;
            }
        });

        let this_a = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_select_all(move || {
            for f in this_a.torrent_files.lock().unwrap().iter_mut() {
                f.selected = true;
            }
            if let Some(win) = w.upgrade() {
                this_a.refresh_torrent_catcher_model(&win);
            }
        });
        let this_n = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_select_none(move || {
            for f in this_n.torrent_files.lock().unwrap().iter_mut() {
                f.selected = false;
            }
            if let Some(win) = w.upgrade() {
                this_n.refresh_torrent_catcher_model(&win);
            }
        });
        let this_v = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_select_video(move || {
            for f in this_v.torrent_files.lock().unwrap().iter_mut() {
                let lower = f.name.to_lowercase();
                f.selected = [".mp4", ".mkv", ".avi", ".mov", ".webm", ".m4v"]
                    .iter()
                    .any(|ext| lower.ends_with(ext));
            }
            if let Some(win) = w.upgrade() {
                this_v.refresh_torrent_catcher_model(&win);
            }
        });
        let this_t = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_toggle_file(move |idx, checked| {
            if let Some(f) = this_t
                .torrent_files
                .lock()
                .unwrap()
                .iter_mut()
                .find(|f| f.index == idx as usize)
            {
                f.selected = checked;
            }
            if let Some(win) = w.upgrade() {
                this_t.refresh_torrent_catcher_model(&win);
            }
        });

        let confirm = |this: Arc<FloatUi>, weak: slint::Weak<TorrentCatcherWindow>, paused: bool| {
            let source = this.torrent_source.lock().unwrap().clone();
            let only: Vec<usize> = this
                .torrent_files
                .lock()
                .unwrap()
                .iter()
                .filter(|f| f.selected)
                .map(|f| f.index)
                .collect();
            let save_dir = weak
                .upgrade()
                .map(|w| w.get_save_dir().to_string())
                .unwrap_or_default();
            let sequential = weak
                .upgrade()
                .map(|w| w.get_sequential_download())
                .unwrap_or(false);
            let name = weak
                .upgrade()
                .map(|w| w.get_torrent_title().to_string())
                .unwrap_or_default();
            if let Some(win) = weak.upgrade() {
                let _ = win.hide();
            }
            if let Some(f) = this.on_torrent_confirm.lock().unwrap().clone() {
                f(source, save_dir, name, only, paused, sequential);
            }
            this.clear_torrent_catcher_state();
        };

        let this_s = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_start_now(move || {
            confirm(Arc::clone(&this_s), w.clone(), false);
        });
        let this_l = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_download_later(move || {
            confirm(Arc::clone(&this_l), w.clone(), true);
        });
    }

    /// The catcher is still open for `source` (not closed / confirmed meanwhile).
    pub fn torrent_catcher_waiting_for(&self, source: &str) -> bool {
        *self.torrent_source.lock().unwrap() == source
    }

    fn clear_torrent_catcher_state(&self) {
        *self.torrent_catcher.lock().unwrap() = None;
        self.torrent_source.lock().unwrap().clear();
        self.torrent_files.lock().unwrap().clear();
    }

    pub fn is_group_task(&self, id: &str) -> bool {
        self.group_task_ids.lock().unwrap().iter().any(|t| t == id)
    }

    /// Show / reset the group progress window for a new batch.
    pub fn start_group_ui(self: &Arc<Self>, folder: String, placeholders: Vec<(String, String)>) {
        let this = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || {
            *this.group_folder.lock().unwrap() = folder.clone();
            *this.group_task_ids.lock().unwrap() =
                placeholders.iter().map(|(id, _)| id.clone()).collect();
            let win = this.ensure_group_window();
            win.set_folder(folder.into());
            win.set_finished(false);
            win.set_overall_progress(0.0);
            win.set_current_file("Starting…".into());
            win.set_summary(format!("0 / {} done", placeholders.len()).into());
            let rows: Vec<GrabGroupItemData> = placeholders
                .into_iter()
                .map(|(id, filename)| GrabGroupItemData {
                    id: id.into(),
                    filename: filename.into(),
                    status: "Queued".into(),
                })
                .collect();
            if let Some(m) = crate::ui_map::sync_model_rc(&win.get_items(), rows) {
            win.set_items(m);
        }
            place_window(&win, 0, 560, 460);
            let _ = win.show();
        });
    }

    pub fn refresh_group(&self, snaps: &[GroupItemSnap]) {
        let Some(win) = self
            .grab_group
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        else {
            return;
        };
        if self.group_task_ids.lock().unwrap().is_empty() {
            return;
        }
        let ids = self.group_task_ids.lock().unwrap().clone();
        let by_id: std::collections::HashMap<&str, &GroupItemSnap> =
            snaps.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut rows = Vec::new();
        let mut done = 0i32;
        let mut failed = 0i32;
        let mut current = String::new();
        let mut finished_all = !ids.is_empty();
        for id in &ids {
            let Some(snap) = by_id.get(id.as_str()) else {
                finished_all = false;
                rows.push(GrabGroupItemData {
                    id: id.clone().into(),
                    filename: "…".into(),
                    status: "Queued".into(),
                });
                continue;
            };
            if snap.done_ok {
                done += 1;
            } else if snap.failed {
                failed += 1;
            } else {
                finished_all = false;
            }
            if snap.active && current.is_empty() {
                current = snap.filename.clone();
            }
            rows.push(GrabGroupItemData {
                id: snap.id.clone().into(),
                filename: snap.filename.clone().into(),
                status: snap.status.clone().into(),
            });
        }
        let total = ids.len().max(1) as i32;
        let settled = done + failed;
        if let Some(m) = crate::ui_map::sync_model_rc(&win.get_items(), rows) {
            win.set_items(m);
        }
        win.set_summary(
            format!("{settled} / {total} settled · {done} ok · {failed} failed").into(),
        );
        win.set_current_file(if finished_all {
            "All finished".into()
        } else if current.is_empty() {
            "Waiting…".into()
        } else {
            current.into()
        });
        win.set_overall_progress((settled as f32 / total as f32).clamp(0.0, 1.0));
        win.set_finished(finished_all && settled > 0);
    }

    pub fn set_on_grab_start(&self, f: GrabStartAction) {
        *self.on_grab_start.lock().unwrap() = Some(f);
    }

    /// Start a grouped download (Site Grabber modal reuses the IPC grabber pipeline).
    pub fn start_grab_group(
        &self,
        selected: Vec<(String, String)>,
        cookies: String,
        referrer: String,
        user_agent: String,
        save_dir: String,
    ) {
        if let Some(f) = self.on_grab_start.lock().unwrap().clone() {
            f(selected, cookies, referrer, user_agent, save_dir);
        }
    }

    fn clear_grabber_state(&self) {
        *self.grabber.lock().unwrap() = None;
        self.grab_items.lock().unwrap().clear();
        self.grab_cookies.lock().unwrap().clear();
        self.grab_ua.lock().unwrap().clear();
    }

    pub fn show_grabber(
        self: &Arc<Self>,
        page_url: String,
        cookies: String,
        user_agent: String,
        links: Vec<GrabLinkItem>,
    ) {
        let this = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || {
            this.show_grabber_ui(page_url, cookies, user_agent, links);
        });
    }

    pub fn pending_format(&self) -> (String, String) {
        self.pending_format.lock().unwrap().clone()
    }

    pub fn pending_ua(&self) -> String {
        self.pending_ua.lock().unwrap().clone()
    }

    /// Task id the open HTTP catcher is refreshing (consumed on Start).
    pub fn take_pending_refresh(&self) -> Option<String> {
        let id = std::mem::take(&mut *self.pending_refresh.lock().unwrap());
        (!id.is_empty()).then_some(id)
    }

    pub fn set_on_start(&self, f: InfoAction) {
        *self.on_start.lock().unwrap() = Some(f);
    }
    pub fn set_on_later(&self, f: InfoAction) {
        *self.on_later.lock().unwrap() = Some(f);
    }
    pub fn set_on_pause(&self, f: IdAction) {
        *self.on_pause.lock().unwrap() = Some(f);
    }
    /// Progress window › Speed Limiter: (task id, bytes/sec; 0 = no limit).
    pub fn set_on_limit(&self, f: Arc<dyn Fn(String, u64) + Send + Sync>) {
        *self.on_limit.lock().unwrap() = Some(f);
    }
    pub fn set_on_cancel(&self, f: IdAction) {
        *self.on_cancel.lock().unwrap() = Some(f);
    }
    pub fn set_on_open(&self, f: IdAction) {
        *self.on_open.lock().unwrap() = Some(f);
    }
    pub fn set_on_open_folder(&self, f: IdAction) {
        *self.on_open_folder.lock().unwrap() = Some(f);
    }
    pub fn set_on_stop_seeding(&self, f: IdAction) {
        *self.on_stop_seeding.lock().unwrap() = Some(f);
    }
    pub fn set_on_widget_drop(&self, f: TextAction) {
        *self.on_widget_drop.lock().unwrap() = Some(f);
    }
    pub fn set_on_toggle_main(&self, f: VoidAction) {
        *self.on_toggle_main.lock().unwrap() = Some(f);
    }

    pub fn show_widget(self: &Arc<Self>) {
        let this = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || {
            if this.widget.lock().unwrap().as_ref().and_then(|w| w.upgrade()).is_some() {
                return;
            }
            let win = FloatingWidgetWindow::new().expect("floating widget");
            apply_theme(&win);
            this.wire_widget(win.as_weak());
            place_window(&win, 0, 140, 44);
            let _ = win.show();
            *this.widget.lock().unwrap() = Some(win.as_weak());
        });
    }

    /// Settings / tray: show or remove the floating drop-target widget.
    pub fn set_widget_visible(self: &Arc<Self>, visible: bool) {
        if visible {
            return self.show_widget();
        }
        let this = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = this.widget.lock().unwrap().take().and_then(|w| w.upgrade()) {
                let _ = w.hide();
            }
        });
    }

    pub fn refresh_widget(&self, speed: String, active_count: i32) {
        if let Some(win) = self.widget.lock().unwrap().as_ref().and_then(|w| w.upgrade()) {
            win.set_speed(speed.into());
            win.set_active_count(active_count);
        }
    }

    pub fn show_http_catcher(self: &Arc<Self>, fields: HttpCatcherFields) {
        let this = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || this.show_http_catcher_ui(fields));
    }

    pub fn open_progress(self: &Arc<Self>, snap: ProgressSnap) {
        let this = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || this.upsert_progress(snap));
    }

    /// UI-thread refresh of windows that are already open.
    pub fn refresh_progress(self: &Arc<Self>, snaps: &[ProgressSnap]) {
        let mut finished = Vec::new();
        let map = self.progress.lock().unwrap();
        for snap in snaps {
            if snap.done && map.contains_key(&snap.id) {
                finished.push(snap);
            } else if let Some(w) = map.get(&snap.id).and_then(|w| w.upgrade()) {
                apply_progress(&w, snap);
            }
        }
        drop(map);
        for snap in finished {
            self.finish_progress(snap);
        }
        let live: HashSet<&str> = snaps.iter().map(|s| s.id.as_str()).collect();
        self.completed_seen
            .lock()
            .unwrap()
            .retain(|id| live.contains(id.as_str()));
    }

    fn show_http_catcher_ui(self: &Arc<Self>, fields: HttpCatcherFields) {
        let win = if let Some(w) = self
            .http_catcher
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            w
        } else {
            let win = HttpCatcherWindow::new().expect("HTTP catcher");
            apply_theme(&win);
            let this = Arc::clone(self);
            let _ = win.window().on_close_requested(move || {
                this.clear_http_catcher_state();
                slint::CloseRequestResponse::HideWindow
            });
            self.wire_http_catcher(win.as_weak());
            *self.http_catcher.lock().unwrap() = Some(win.as_weak());
            win
        };
        win.set_info_url(fields.url.into());
        win.set_info_filename(fields.filename.into());
        win.set_info_save_dir(fields.save_dir.into());
        win.set_info_filesize_str(fields.size.into());
        win.set_resume_supported(fields.resume_supported);
        win.set_info_category(fields.category.into());
        win.set_info_threads(fields.threads);
        win.set_info_cookies(fields.cookies.into());
        win.set_info_referrer(fields.referrer.into());
        win.set_info_quality_label(fields.quality.clone().into());
        win.set_info_source_label(fields.source.into());
        win.set_info_format_id(fields.format_id.clone().into());
        *self.pending_format.lock().unwrap() = (fields.format_id, fields.quality);
        *self.pending_ua.lock().unwrap() = fields.user_agent;
        *self.pending_refresh.lock().unwrap() = fields.refresh_task_id;
        place_window(&win, 0, 460, 336);
        let _ = win.show();
    }

    /// Update size/resume line after async HEAD (or range) preflight.
    pub fn patch_http_catcher_probe(self: &Arc<Self>, size: String, resume_supported: bool) {
        let this = Arc::clone(self);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = this
                .http_catcher
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|w| w.upgrade())
            {
                win.set_info_filesize_str(size.into());
                win.set_resume_supported(resume_supported);
            }
        });
    }

    fn wire_http_catcher(self: &Arc<Self>, weak: slint::Weak<HttpCatcherWindow>) {
        let this = Arc::clone(self);
        let this_cancel = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_cancel(move || {
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            this_cancel.clear_http_catcher_state();
        });

        let this_s = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_start_download(move |url, name, dir, cat, threads, cookies, referrer| {
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            if let Some(f) = this_s.on_start.lock().unwrap().clone() {
                f(
                    url.to_string(),
                    name.to_string(),
                    dir.to_string(),
                    cat.to_string(),
                    threads,
                    cookies.to_string(),
                    referrer.to_string(),
                );
            }
            this_s.clear_http_catcher_state();
        });

        let this_l = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_download_later(move |url, name, dir, cat, threads, cookies, referrer| {
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            if let Some(f) = this_l.on_later.lock().unwrap().clone() {
                f(
                    url.to_string(),
                    name.to_string(),
                    dir.to_string(),
                    cat.to_string(),
                    threads,
                    cookies.to_string(),
                    referrer.to_string(),
                );
            }
            this_l.clear_http_catcher_state();
        });

        let w = weak.clone();
        weak.upgrade().unwrap().on_browse(move || {
            if let Some(path) = rfd::FileDialog::new().pick_folder()
                && let Some(win) = w.upgrade()
            {
                win.set_info_save_dir(path.to_string_lossy().to_string().into());
            }
        });

        let w = weak.clone();
        weak.upgrade().unwrap().on_url_changed(move |url| {
            let url_s = url.to_string();
            if url_s.trim().is_empty() {
                return;
            }
            let fname = crate::engine::manager::extract_filename_from_url(&url_s);
            let cat = crate::engine::manager::categorize_file(&fname);
            if let Some(win) = w.upgrade() {
                win.set_info_filename(fname.into());
                win.set_info_category(cat.into());
            }
        });
    }

    fn clear_http_catcher_state(&self) {
        *self.http_catcher.lock().unwrap() = None;
        *self.pending_format.lock().unwrap() = (String::new(), String::new());
        self.pending_ua.lock().unwrap().clear();
        self.pending_refresh.lock().unwrap().clear();
    }

    fn upsert_progress(self: &Arc<Self>, snap: ProgressSnap) {
        if snap.done {
            self.finish_progress(&snap);
            return;
        }
        if let Some(w) = self
            .progress
            .lock()
            .unwrap()
            .get(&snap.id)
            .and_then(|w| w.upgrade())
        {
            apply_progress(&w, &snap);
            let _ = w.show();
            return;
        }
        let win = ActiveProgressWindow::new().expect("progress window");
            apply_theme(&win);
        let close_id = snap.id.clone();
        let this = Arc::clone(self);
        let _ = win.window().on_close_requested(move || {
            this.progress.lock().unwrap().remove(&close_id);
            slint::CloseRequestResponse::HideWindow
        });
        let id = snap.id.clone();
        self.wire_progress(win.as_weak(), id.clone());
        apply_progress(&win, &snap);
        let index = self.progress.lock().unwrap().len() as i32;
        place_window(&win, index, 500, 340);
        let _ = win.show();
        self.progress.lock().unwrap().insert(id, win.as_weak());
    }

    fn show_grabber_ui(
        self: &Arc<Self>,
        page_url: String,
        cookies: String,
        user_agent: String,
        links: Vec<GrabLinkItem>,
    ) {
        *self.grab_page.lock().unwrap() = page_url.clone();
        *self.grab_cookies.lock().unwrap() = cookies;
        *self.grab_ua.lock().unwrap() = user_agent;
        *self.grab_items.lock().unwrap() = links;

        let win = if let Some(w) = self.grabber.lock().unwrap().as_ref().and_then(|w| w.upgrade()) {
            w
        } else {
            let win = GrabberWindow::new().expect("grabber window");
            apply_theme(&win);
            let this = Arc::clone(self);
            let _ = win.window().on_close_requested(move || {
                this.clear_grabber_state();
                slint::CloseRequestResponse::HideWindow
            });
            self.wire_grabber(win.as_weak());
            *self.grabber.lock().unwrap() = Some(win.as_weak());
            win
        };
        win.set_page_url(page_url.into());
        self.refresh_grabber_model(&win);
        place_window(&win, 0, 560, 440);
        let _ = win.show();
    }

    fn refresh_grabber_model(&self, win: &GrabberWindow) {
        let items = self.grab_items.lock().unwrap();
        let mut rows = Vec::new();
        let mut selected = 0i32;
        for it in items.iter() {
            if it.selected {
                selected += 1;
            }
            rows.push(GrabLinkData {
                url: it.url.clone().into(),
                filename: it.filename.clone().into(),
                selected: it.selected,
            });
        }
        if let Some(m) = crate::ui_map::sync_model_rc(&win.get_links(), rows) {
            win.set_links(m);
        }
        win.set_selected_count(selected);
    }

    fn wire_grabber(self: &Arc<Self>, weak: slint::Weak<GrabberWindow>) {
        let this = Arc::clone(self);
        let w = weak.clone();
        let this_c = Arc::clone(&this);
        weak.upgrade().unwrap().on_cancel(move || {
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            this_c.clear_grabber_state();
        });

        let this_t = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_toggle(move |idx, checked| {
            {
                let mut items = this_t.grab_items.lock().unwrap();
                if let Some(it) = items.get_mut(idx as usize) {
                    it.selected = checked;
                }
            }
            if let Some(win) = w.upgrade() {
                this_t.refresh_grabber_model(&win);
            }
        });

        let this_a = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_select_all(move || {
            for it in this_a.grab_items.lock().unwrap().iter_mut() {
                it.selected = true;
            }
            if let Some(win) = w.upgrade() {
                this_a.refresh_grabber_model(&win);
            }
        });

        let this_n = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_select_none(move || {
            for it in this_n.grab_items.lock().unwrap().iter_mut() {
                it.selected = false;
            }
            if let Some(win) = w.upgrade() {
                this_n.refresh_grabber_model(&win);
            }
        });

        let this_s = Arc::clone(&this);
        let w = weak.clone();
        weak.upgrade().unwrap().on_start_selected(move || {
            let selected: Vec<(String, String)> = this_s
                .grab_items
                .lock()
                .unwrap()
                .iter()
                .filter(|i| i.selected)
                .map(|i| (i.url.clone(), i.filename.clone()))
                .collect();
            let cookies = this_s.grab_cookies.lock().unwrap().clone();
            let referrer = this_s.grab_page.lock().unwrap().clone();
            let ua = this_s.grab_ua.lock().unwrap().clone();
            if selected.is_empty() {
                return;
            }
            let folder = rfd::FileDialog::new()
                .set_title("Choose folder for group download")
                .pick_folder();
            let Some(folder) = folder else {
                return;
            };
            let save_dir = folder.to_string_lossy().to_string();
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            if let Some(f) = this_s.on_grab_start.lock().unwrap().clone() {
                f(selected, cookies, referrer, ua, save_dir);
            }
            this_s.clear_grabber_state();
        });
    }

    fn ensure_group_window(self: &Arc<Self>) -> GrabGroupWindow {
        if let Some(w) = self.grab_group.lock().unwrap().as_ref().and_then(|w| w.upgrade()) {
            return w;
        }
        let win = GrabGroupWindow::new().expect("grab group window");
            apply_theme(&win);
        let _ = win
            .window()
            .on_close_requested(|| slint::CloseRequestResponse::HideWindow);
        self.wire_group(win.as_weak());
        *self.grab_group.lock().unwrap() = Some(win.as_weak());
        win
    }

    fn wire_group(self: &Arc<Self>, weak: slint::Weak<GrabGroupWindow>) {
        let this = Arc::clone(self);
        let w = weak.clone();
        weak.upgrade().unwrap().on_close_win(move || {
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
        });

        let this_f = Arc::clone(&this);
        weak.upgrade().unwrap().on_open_folder(move || {
            let folder = this_f.group_folder.lock().unwrap().clone();
            if !folder.is_empty() {
                let _ = open::that(&folder);
            }
        });

        let this_c = Arc::clone(&this);
        weak.upgrade().unwrap().on_cancel_remaining(move || {
            let ids = this_c.group_task_ids.lock().unwrap().clone();
            if let Some(f) = this_c.on_cancel.lock().unwrap().clone() {
                for id in ids {
                    f(id);
                }
            }
        });
    }

    fn wire_progress(self: &Arc<Self>, weak: slint::Weak<ActiveProgressWindow>, id: String) {
        let w = weak.clone();
        weak.upgrade().unwrap().on_hide_win(move || {
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
        });

        let this = Arc::clone(self);
        let id_p = id.clone();
        weak.upgrade().unwrap().on_pause(move || {
            if let Some(f) = this.on_pause.lock().unwrap().clone() {
                f(id_p.clone());
            }
        });
        let this = Arc::clone(self);
        let id_c = id.clone();
        let w = weak.clone();
        weak.upgrade().unwrap().on_cancel(move || {
            if let Some(f) = this.on_cancel.lock().unwrap().clone() {
                f(id_c.clone());
            }
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            this.progress.lock().unwrap().remove(&id_c);
        });
        let this = Arc::clone(self);
        let id_o = id.clone();
        weak.upgrade().unwrap().on_open_file(move || {
            if let Some(f) = this.on_open.lock().unwrap().clone() {
                f(id_o.clone());
            }
        });
        let this = Arc::clone(self);
        let id_l = id.clone();
        let w = weak.clone();
        weak.upgrade().unwrap().on_set_limit(move |kbps| {
            let bps = (kbps.max(0) as u64) * 1024;
            if let Some(f) = this.on_limit.lock().unwrap().clone() {
                f(id_l.clone(), bps);
            }
            if let Some(win) = w.upgrade() {
                win.set_limit_current(limit_text(bps).into());
            }
        });
        let this = Arc::clone(self);
        let id_f = id;
        weak.upgrade().unwrap().on_open_folder(move || {
            if let Some(f) = this.on_open_folder.lock().unwrap().clone() {
                f(id_f.clone());
            }
        });
    }

    fn finish_progress(self: &Arc<Self>, snap: &ProgressSnap) {
        let open_win = self.progress.lock().unwrap().remove(&snap.id).and_then(|w| w.upgrade());
        if !self.completed_seen.lock().unwrap().insert(snap.id.clone()) {
            if let Some(win) = open_win {
                let _ = win.hide();
            }
            return;
        }
        let plan = match &open_win {
            Some(w) => completion_plan(w.get_open_file_on_done(), w.get_open_folder_on_done(), w.get_close_on_done()),
            None => completion_plan(false, false, true),
        };
        if let Some(win) = &open_win {
            if plan.close_window {
                let _ = win.hide();
            } else {
                // Keep it: becomes the "complete" view with Open file / Open folder.
                apply_progress(win, snap);
                win.set_finished(true);
                win.set_percent(1.0);
                win.set_status("Download complete".into());
                win.set_speed("-".into());
                win.set_eta("Done".into());
                win.set_paused(false);
            }
        }
        if plan.open_file
            && let Some(f) = self.on_open.lock().unwrap().clone()
        {
            f(snap.id.clone());
        }
        if plan.open_folder
            && let Some(f) = self.on_open_folder.lock().unwrap().clone()
        {
            f(snap.id.clone());
        }
        if !plan.show_dialog {
            return;
        }
        let win = CompletionWindow::new().expect("completion window");
            apply_theme(&win);
        win.set_task_id(snap.id.clone().into());
        win.set_filename(snap.filename.clone().into());
        win.set_path(snap.path.clone().into());
        win.set_torrent(snap.id.starts_with("torrent:"));
        self.wire_completion(win.as_weak(), snap.id.clone());
        let close_id = snap.id.clone();
        let this = Arc::clone(self);
        let _ = win.window().on_close_requested(move || {
            this.completion.lock().unwrap().remove(&close_id);
            slint::CloseRequestResponse::HideWindow
        });
        place_window(&win, 0, 400, 180);
        let _ = win.show();
        self.completion.lock().unwrap().insert(snap.id.clone(), win.as_weak());
    }

    fn wire_completion(self: &Arc<Self>, weak: slint::Weak<CompletionWindow>, id: String) {
        let on_open = self.on_open.lock().unwrap().clone();
        let this = Arc::clone(self);
        let w = weak.clone();
        let id_open = id.clone();
        weak.upgrade().unwrap().on_open_file(move || {
            if let Some(f) = &on_open {
                f(id_open.clone());
            }
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            this.completion.lock().unwrap().remove(&id_open);
        });
        let on_folder = self.on_open_folder.lock().unwrap().clone();
        let id_folder = id.clone();
        weak.upgrade().unwrap().on_open_folder(move || {
            if let Some(f) = &on_folder {
                f(id_folder.clone());
            }
        });
        let this = Arc::clone(self);
        let w = weak.clone();
        let id_close = id.clone();
        weak.upgrade().unwrap().on_close_win(move || {
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            this.completion.lock().unwrap().remove(&id_close);
        });
        let on_stop = self.on_stop_seeding.lock().unwrap().clone();
        let this = Arc::clone(self);
        let w = weak.clone();
        let id_stop = id;
        weak.upgrade().unwrap().on_stop_seeding(move || {
            if let Some(f) = &on_stop {
                f(id_stop.clone());
            }
            if let Some(win) = w.upgrade() {
                let _ = win.hide();
            }
            this.completion.lock().unwrap().remove(&id_stop);
        });
    }

    fn wire_widget(&self, weak: slint::Weak<FloatingWidgetWindow>) {
        let toggle = self.on_toggle_main.lock().unwrap().clone();
        weak.upgrade().unwrap().on_toggle_main(move || {
            if let Some(f) = &toggle {
                f();
            }
        });
        let drop_action = self.on_widget_drop.lock().unwrap().clone();
        weak.upgrade().unwrap().on_payload_dropped(move |data| {
            let payload = data
                .file_paths()
                .ok()
                .and_then(|mut paths| paths.next().map(|p| p.to_string_lossy().to_string()))
                .or_else(|| data.plain_text().ok().map(|s| s.to_string()));
            if let (Some(f), Some(payload)) = (&drop_action, payload) {
                f(payload);
            }
        });
    }
}

static THEME_DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Theme chosen in Settings; each Slint window owns its own `Theme` global instance.
pub fn set_theme_dark(dark: bool) {
    THEME_DARK.store(dark, std::sync::atomic::Ordering::Relaxed);
    if let Some(ui) = get()
        && let Some(w) = ui.widget.lock().unwrap().as_ref().and_then(|w| w.upgrade())
    {
        apply_theme(&w);
    }
}

fn apply_theme<'a, T: ComponentHandle>(win: &'a T)
where
    crate::Theme<'a>: slint::Global<'a, T>,
{
    use slint::Global;
    crate::Theme::get(win).set_is_dark(THEME_DARK.load(std::sync::atomic::Ordering::Relaxed));
}

fn format_size(bytes: u64) -> String {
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

fn limit_text(bps: u64) -> String {
    if bps == 0 { "No limit".into() } else { format!("{} KB/s", bps / 1024) }
}

/// What happens when a download in an open progress window finishes
/// (progress window › Completion Options).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionPlan {
    pub open_file: bool,
    pub open_folder: bool,
    /// Hide the progress window (and show the "download complete" box).
    pub close_window: bool,
    pub show_dialog: bool,
}

pub fn completion_plan(open_file: bool, open_folder: bool, close_window: bool) -> CompletionPlan {
    CompletionPlan { open_file, open_folder, close_window, show_dialog: close_window && !open_file }
}

fn apply_progress(win: &ActiveProgressWindow, snap: &ProgressSnap) {
    win.set_task_id(snap.id.clone().into());
    win.set_filename(snap.filename.clone().into());
    win.set_status(snap.status.clone().into());
    win.set_percent(snap.percent);
    win.set_speed(snap.speed.clone().into());
    win.set_detail(snap.detail.clone().into());
    win.set_path(snap.path.clone().into());
    win.set_paused(snap.paused);
    win.set_size_text(if snap.size.is_empty() { "Unknown".into() } else { snap.size.clone().into() });
    win.set_downloaded_text(snap.downloaded.clone().into());
    win.set_eta(if snap.eta.is_empty() { "-".into() } else { snap.eta.clone().into() });
    win.set_resume(snap.resume.clone().into());
    win.set_torrent(snap.id.starts_with("torrent:"));
    win.set_limit_current(limit_text(snap.limit_bps).into());
    let chunks: Vec<ChunkBarData> = snap
        .connections
        .iter()
        .map(|c| ChunkBarData { id: c.id, progress: c.progress })
        .collect();
    let rows: Vec<ProgressConnectionRow> = snap
        .connections
        .iter()
        .map(|c| ProgressConnectionRow {
            id: c.id,
            status: c.status.clone().into(),
            progress: c.progress,
            speed: c.speed.clone().into(),
            downloaded: c.downloaded.clone().into(),
        })
        .collect();
    if let Some(m) = crate::ui_map::sync_model_rc(&win.get_chunks(), chunks) {
        win.set_chunks(m);
    }
    if let Some(m) = crate::ui_map::sync_model_rc(&win.get_connections(), rows) {
        win.set_connections(m);
    }
}

fn place_window(win: &impl ComponentHandle, index: i32, width: i32, height: i32) {
    let (right, bottom) = work_area();
    let x = (right - width - 16).max(8);
    let y = (bottom - height - 16 - index * (height + 10)).max(8);
    win.window()
        .set_position(slint::LogicalPosition::new(x as f32, y as f32));
}

fn work_area() -> (i32, i32) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
        let mut rc = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut rc as *mut RECT as *mut _),
                windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        if rc.right > 0 && rc.bottom > 0 {
            return (rc.right, rc.bottom);
        }
    }
    (1280, 800)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_options() {
        // Defaults: close the progress window, show the "complete" box.
        let p = completion_plan(false, false, true);
        assert_eq!(p, CompletionPlan { open_file: false, open_folder: false, close_window: true, show_dialog: true });
        // Auto-open the file → no extra dialog asking to open it.
        let p = completion_plan(true, false, true);
        assert!(p.open_file && p.close_window && !p.show_dialog);
        // Keep the window: it turns into the "complete" view itself.
        let p = completion_plan(false, true, false);
        assert!(p.open_folder && !p.close_window && !p.show_dialog);
    }
}
