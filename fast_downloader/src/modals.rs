//! Rust wiring for the four Main power modals (Master Spec §6):
//! Batch, Site Grabber, Scheduler (Settings lives in `main.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::batch::{self, GrabFilter, WildcardKind};
use crate::engine::downloader::DownloadStatus;
use crate::engine::manager::{categorize_file, extract_filename_from_url, DownloadManager};
use crate::scheduler::{SchedAction, SchedulerQueue};
use crate::settings::SettingsStore;
use crate::{logutil, torrent, GrabResultRow, MainWindow};

pub type TorrentSlot = Arc<Mutex<Option<Arc<torrent::TorrentEngine>>>>;

fn is_torrent_link(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.starts_with("magnet:") || l.ends_with(".torrent") || l.contains(".torrent?")
}

/// Explicit folder › rule-based auto-folder › manager default (empty string).
pub fn resolve_save_dir(mgr: &DownloadManager, explicit: &str, url: &str, category: &str) -> String {
    if !explicit.trim().is_empty() {
        return explicit.trim().to_string();
    }
    let rules = SettingsStore::load(&mgr.db).auto_folder_rules;
    let cat = if category.trim().is_empty() {
        categorize_file(&extract_filename_from_url(url))
    } else {
        category.to_string()
    };
    crate::scheduler::resolve_auto_folder(&rules, url, &cat).unwrap_or_default()
}

/// Queue a list of links: HTTP → download manager, magnet/.torrent → torrent engine.
pub fn enqueue_links(
    mgr: &Arc<DownloadManager>,
    te: &TorrentSlot,
    rt: &tokio::runtime::Handle,
    links: Vec<String>,
    save_dir: String,
    category: String,
    start: bool,
) {
    let mgr = Arc::clone(mgr);
    let te = Arc::clone(te);
    rt.spawn(async move {
        let settings = SettingsStore::load(&mgr.db);
        let threads = settings.default_threads.max(1) as usize;
        for url in links {
            let dir = resolve_save_dir(&mgr, &save_dir, &url, &category);
            if is_torrent_link(&url) {
                let eng = te.lock().unwrap().clone();
                let Some(eng) = eng else {
                    logutil::log_info("batch: torrent engine not ready, skipped magnet");
                    continue;
                };
                let dir = if dir.is_empty() {
                    mgr.default_save_dir().to_string_lossy().to_string()
                } else {
                    dir
                };
                match eng.start_download(&url, std::path::Path::new(&dir), None, None, !start).await {
                    Ok((id, out_dir)) => {
                        let _ = mgr.db.start_torrent_row(
                            &format!("torrent:{id}"),
                            "",
                            &url,
                            &url,
                            &out_dir.to_string_lossy(),
                            if start { "Downloading" } else { "Paused" },
                            &chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                        );
                    }
                    Err(e) => logutil::log_info(&format!("batch torrent failed: {e:#}")),
                }
                continue;
            }
            let cat = if category.trim().is_empty() || category == "Auto" {
                String::new()
            } else {
                category.clone()
            };
            mgr.add_download(
                url,
                String::new(),
                dir,
                threads,
                String::new(),
                String::new(),
                settings.user_agent.clone(),
                cat,
                start,
            )
            .await;
        }
    });
}

// ───────────────────────────── Batch ─────────────────────────────

fn batch_links(ui: &MainWindow) -> Vec<String> {
    if ui.get_batch_tab() == 1 {
        return batch::parse_links(&ui.get_batch_import_text());
    }
    let kind = if ui.get_batch_use_letters() {
        let first = |s: SharedString| s.trim().chars().next().unwrap_or('a');
        WildcardKind::Letters { from: first(ui.get_batch_letter_from()), to: first(ui.get_batch_letter_to()) }
    } else {
        let num = |s: SharedString, d: u64| s.trim().parse::<u64>().unwrap_or(d);
        WildcardKind::Numbers {
            from: num(ui.get_batch_num_from(), 1),
            to: num(ui.get_batch_num_to(), 1),
            width: num(ui.get_batch_pad_width(), 1).min(12) as usize,
        }
    };
    let pattern = ui.get_batch_pattern().to_string();
    if !pattern.contains('*') {
        return Vec::new();
    }
    batch::expand_wildcard(&pattern, kind)
}

pub fn wire_batch(ui: &MainWindow, mgr: Arc<DownloadManager>, te: TorrentSlot, rt: tokio::runtime::Handle) {
    let preview = Rc::new(VecModel::<SharedString>::default());
    ui.set_batch_preview(ModelRc::from(Rc::clone(&preview)));

    let regenerate = {
        let weak = ui.as_weak();
        let preview = Rc::clone(&preview);
        Rc::new(move || {
            let Some(ui) = weak.upgrade() else { return };
            let links = batch_links(&ui);
            let rows: Vec<SharedString> = links.iter().map(SharedString::from).collect();
            crate::ui_map::sync_rows(&preview, &rows);
            ui.set_batch_preview_count(links.len() as i32);
            ui.set_batch_status(if links.len() >= batch::MAX_BATCH_URLS {
                format!("Capped at {} URLs", batch::MAX_BATCH_URLS).into()
            } else {
                "".into()
            });
        })
    };

    {
        let weak = ui.as_weak();
        let mgr = Arc::clone(&mgr);
        let regenerate = Rc::clone(&regenerate);
        ui.on_open_batch_modal(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_batch_save_dir().is_empty() {
                ui.set_batch_save_dir(mgr.default_save_dir().to_string_lossy().to_string().into());
            }
            // Spec §6.1: textarea is pre-populated with links found on the clipboard.
            if ui.get_batch_import_text().trim().is_empty()
                && let Some(clip) = crate::get_clipboard_text()
            {
                let links = batch::parse_links(&clip);
                if !links.is_empty() {
                    ui.set_batch_import_text(links.join("\n").into());
                }
            }
            ui.set_show_batch_modal(true);
            regenerate();
        });
    }
    {
        let regenerate = Rc::clone(&regenerate);
        ui.on_batch_regenerate(move || regenerate());
    }
    {
        let weak = ui.as_weak();
        let regenerate = Rc::clone(&regenerate);
        ui.on_batch_import_clipboard(move || {
            let Some(ui) = weak.upgrade() else { return };
            let found = crate::get_clipboard_text()
                .map(|c| batch::parse_links(&c))
                .unwrap_or_default();
            if found.is_empty() {
                ui.set_batch_status("No URLs or magnet links on the clipboard".into());
                return;
            }
            let mut text = ui.get_batch_import_text().to_string();
            if !text.trim().is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&found.join("\n"));
            ui.set_batch_import_text(text.into());
            ui.set_batch_tab(1);
            regenerate();
        });
    }
    {
        let weak = ui.as_weak();
        let regenerate = Rc::clone(&regenerate);
        ui.on_batch_import_file(move || {
            let Some(path) = rfd::FileDialog::new()
                .add_filter("Link lists", &["txt", "ef2"])
                .add_filter("All files", &["*"])
                .pick_file()
            else {
                return;
            };
            let Some(ui) = weak.upgrade() else { return };
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    ui.set_batch_import_text(text.into());
                    ui.set_batch_tab(1);
                    regenerate();
                }
                Err(e) => ui.set_batch_status(format!("Could not read file: {e}").into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_batch_browse_dir(move || {
            if let Some(dir) = rfd::FileDialog::new().pick_folder()
                && let Some(ui) = weak.upgrade()
            {
                ui.set_batch_save_dir(dir.to_string_lossy().to_string().into());
            }
        });
    }
    for start in [false, true] {
        let weak = ui.as_weak();
        let mgr = Arc::clone(&mgr);
        let te = Arc::clone(&te);
        let rt = rt.clone();
        let handler = move || {
            let Some(ui) = weak.upgrade() else { return };
            let links = batch_links(&ui);
            if links.is_empty() {
                return;
            }
            let n = links.len();
            enqueue_links(
                &mgr,
                &te,
                &rt,
                links,
                ui.get_batch_save_dir().to_string(),
                ui.get_batch_category().to_string(),
                start,
            );
            logutil::log_info(&format!("batch queued {n} link(s) start={start}"));
            ui.set_active_status_text(format!("Batch: {n} link(s) {}", if start { "started" } else { "queued" }).into());
            ui.set_show_batch_modal(false);
        };
        if start {
            ui.on_batch_start_all(handler);
        } else {
            ui.on_batch_add_all(handler);
        }
    }
}

// ─────────────────────────── Site grabber ───────────────────────────

const GRAB_MAX_PAGES: usize = 40;
const GRAB_MAX_RESULTS: usize = 2000;
const GRAB_SIZE_PROBES: usize = 60;

fn looks_like_page(link: &str) -> bool {
    matches!(
        batch::url_extension(link).as_str(),
        "" | "html" | "htm" | "php" | "asp" | "aspx" | "jsp" | "cgi"
    )
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KB * KB * KB {
        format!("{:.2} GB", b / (KB * KB * KB))
    } else if b >= KB * KB {
        format!("{:.1} MB", b / (KB * KB))
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Breadth-first crawl up to `depth` levels; returns (url, kind, size_text).
async fn crawl(start: String, depth: u32, same_domain: bool, filter: GrabFilter) -> Result<Vec<(String, &'static str, String)>, String> {
    let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .timeout(std::time::Duration::from_secs(15))
        .user_agent(ua)
        .build()
        .map_err(|e| e.to_string())?;
    let mut queue: std::collections::VecDeque<(String, u32)> = [(start.clone(), 1)].into();
    let mut visited = std::collections::HashSet::new();
    let mut found: Vec<(String, &'static str)> = Vec::new();
    let mut first_error = None;
    while let Some((page, level)) = queue.pop_front() {
        if visited.len() >= GRAB_MAX_PAGES || found.len() >= GRAB_MAX_RESULTS {
            break;
        }
        if !visited.insert(page.clone()) {
            continue;
        }
        let html = match client.get(&page).send().await {
            Ok(r) if r.status().is_success() => {
                let is_html = r
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.contains("html"))
                    .unwrap_or(true);
                if !is_html {
                    continue;
                }
                r.text().await.unwrap_or_default()
            }
            Ok(r) => {
                first_error.get_or_insert(format!("HTTP {}", r.status().as_u16()));
                continue;
            }
            Err(e) => {
                first_error.get_or_insert(e.to_string());
                continue;
            }
        };
        for link in batch::extract_page_links(&page, &html) {
            if let Some(kind) = filter.classify(&link) {
                if !found.iter().any(|(u, _)| *u == link) {
                    found.push((link, kind));
                }
            } else if level < depth
                && looks_like_page(&link)
                && (!same_domain || batch::same_host(&start, &link))
            {
                queue.push_back((link, level + 1));
            }
        }
    }
    if found.is_empty()
        && let Some(e) = first_error
        && visited.len() <= 1
    {
        return Err(e);
    }
    // Size probe (HEAD) for the first N results, 8 at a time.
    let mut sizes: Vec<String> = vec![String::new(); found.len()];
    let probe_n = found.len().min(GRAB_SIZE_PROBES);
    for chunk_start in (0..probe_n).step_by(8) {
        let end = (chunk_start + 8).min(probe_n);
        let futs = (chunk_start..end).map(|i| {
            let c = client.clone();
            let u = found[i].0.clone();
            async move {
                c.head(&u)
                    .timeout(std::time::Duration::from_secs(5))
                    .send()
                    .await
                    .ok()
                    .and_then(|r| r.content_length())
                    .filter(|n| *n > 0)
            }
        });
        let res = futures_util::future::join_all(futs).await;
        for (off, len) in res.into_iter().enumerate() {
            if let Some(len) = len {
                sizes[chunk_start + off] = format_size(len);
            }
        }
    }
    Ok(found
        .into_iter()
        .zip(sizes)
        .map(|((u, k), s)| (u, k, if s.is_empty() { "—".into() } else { s }))
        .collect())
}

fn grab_selected_count(model: &ModelRc<GrabResultRow>) -> i32 {
    model.iter().filter(|r| r.selected).count() as i32
}

pub fn wire_grabber_modal(ui: &MainWindow, rt: tokio::runtime::Handle) {
    let results = Rc::new(VecModel::<GrabResultRow>::default());
    ui.set_grab_results(ModelRc::from(Rc::clone(&results)));
    // Generation counter: a late scan result never overwrites a newer scan.
    let generation = Arc::new(std::sync::atomic::AtomicU64::new(0));

    {
        let weak = ui.as_weak();
        ui.on_open_grabber_modal(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_grab_page_url().is_empty()
                && let Some(clip) = crate::get_clipboard_text()
                && let Some(first) = batch::parse_links(&clip)
                    .into_iter()
                    .find(|l| l.starts_with("http"))
            {
                ui.set_grab_page_url(first.into());
            }
            ui.set_show_grabber_modal(true);
        });
    }
    {
        let weak = ui.as_weak();
        let results_rc = Rc::clone(&results);
        let generation = Arc::clone(&generation);
        ui.on_grab_scan(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut url = ui.get_grab_page_url().trim().to_string();
            if url.is_empty() {
                ui.set_grab_status("Enter a page URL".into());
                return;
            }
            if !url.contains("://") {
                url = format!("https://{url}");
                ui.set_grab_page_url(url.clone().into());
            }
            let depth: u32 = ui.get_grab_depth().parse().unwrap_or(1).clamp(1, 3);
            let filter = GrabFilter {
                video: ui.get_grab_f_video(),
                audio: ui.get_grab_f_audio(),
                archives: ui.get_grab_f_archives(),
                images: ui.get_grab_f_images(),
                custom: if ui.get_grab_f_custom() { ui.get_grab_custom_exts().to_string() } else { String::new() },
            };
            let same = ui.get_grab_same_domain();
            results_rc.set_vec(Vec::new());
            ui.set_grab_selected_count(0);
            ui.set_grab_busy(true);
            ui.set_grab_status(format!("Scanning (depth {depth})…").into());
            let gen_id = generation.fetch_add(1, Ordering::SeqCst) + 1;
            let generation = Arc::clone(&generation);
            let weak = weak.clone();
            rt.spawn(async move {
                let out = crawl(url, depth, same, filter).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if generation.load(Ordering::SeqCst) != gen_id {
                        return;
                    }
                    let Some(ui) = weak.upgrade() else { return };
                    ui.set_grab_busy(false);
                    match out {
                        Ok(rows) => {
                            let n = rows.len();
                            let rows: Vec<GrabResultRow> = rows
                                .into_iter()
                                .map(|(u, kind, size)| GrabResultRow {
                                    filename: extract_filename_from_url(&u).into(),
                                    url: u.into(),
                                    kind: kind.into(),
                                    size_text: size.into(),
                                    selected: true,
                                })
                                .collect();
                            let model = ui.get_grab_results();
                            if let Some(vm) = model.as_any().downcast_ref::<VecModel<GrabResultRow>>() {
                                vm.set_vec(rows);
                            }
                            ui.set_grab_selected_count(grab_selected_count(&model));
                            ui.set_grab_status(if n == 0 {
                                "No matching files found".into()
                            } else {
                                format!("Found {n} file(s)").into()
                            });
                        }
                        Err(e) => ui.set_grab_status(format!("Scan failed: {e}").into()),
                    }
                });
            });
        });
    }
    {
        let weak = ui.as_weak();
        let results = Rc::clone(&results);
        ui.on_grab_toggle(move |i, on| {
            let i = i as usize;
            if let Some(mut row) = results.row_data(i) {
                row.selected = on;
                results.set_row_data(i, row);
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_grab_selected_count(grab_selected_count(&ui.get_grab_results()));
            }
        });
    }
    for all in [true, false] {
        let weak = ui.as_weak();
        let results = Rc::clone(&results);
        let f = move || {
            for i in 0..results.row_count() {
                if let Some(mut row) = results.row_data(i) {
                    row.selected = all;
                    results.set_row_data(i, row);
                }
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_grab_selected_count(if all { results.row_count() as i32 } else { 0 });
            }
        };
        if all {
            ui.on_grab_select_all(f);
        } else {
            ui.on_grab_select_none(f);
        }
    }
    {
        let weak = ui.as_weak();
        let results = Rc::clone(&results);
        ui.on_grab_download_selected(move || {
            let Some(ui) = weak.upgrade() else { return };
            let selected: Vec<(String, String)> = results
                .iter()
                .filter(|r| r.selected)
                .map(|r| (r.url.to_string(), r.filename.to_string()))
                .collect();
            if selected.is_empty() {
                return;
            }
            let Some(folder) = rfd::FileDialog::new()
                .set_title("Choose folder for group download")
                .pick_folder()
            else {
                return;
            };
            let page = ui.get_grab_page_url().to_string();
            if let Some(floats) = crate::float_ui::get() {
                floats.start_grab_group(selected, String::new(), page, String::new(), folder.to_string_lossy().to_string());
            }
            ui.set_show_grabber_modal(false);
        });
    }
}

// ───────────────────────────── Scheduler ─────────────────────────────

fn queue_to_ui(ui: &MainWindow, q: &SchedulerQueue) {
    ui.set_sched_start_enabled(q.start_enabled);
    ui.set_sched_start_time(q.start_time.clone().into());
    ui.set_sched_stop_enabled(q.stop_enabled);
    ui.set_sched_stop_time(q.stop_time.clone().into());
    ui.set_sched_d_mon(q.days[0]);
    ui.set_sched_d_tue(q.days[1]);
    ui.set_sched_d_wed(q.days[2]);
    ui.set_sched_d_thu(q.days[3]);
    ui.set_sched_d_fri(q.days[4]);
    ui.set_sched_d_sat(q.days[5]);
    ui.set_sched_d_sun(q.days[6]);
    ui.set_sched_max_concurrent(q.max_concurrent.max(1) as i32);
    ui.set_sched_sync_hours(q.periodic_sync_hours as i32);
    ui.set_sched_av_enabled(q.antivirus_enabled);
    ui.set_sched_av_command(q.antivirus_cmd.clone().into());
    ui.set_sched_auto_extract(q.auto_extract);
    ui.set_sched_system_action(q.system_action.clone().into());
}

fn queue_from_ui(ui: &MainWindow, name: &str) -> SchedulerQueue {
    let norm = |t: SharedString, fallback: &str| {
        crate::scheduler::parse_hhmm(&t)
            .map(|m| format!("{:02}:{:02}", m / 60, m % 60))
            .unwrap_or_else(|| fallback.to_string())
    };
    SchedulerQueue {
        name: name.to_string(),
        start_enabled: ui.get_sched_start_enabled(),
        start_time: norm(ui.get_sched_start_time(), "00:00"),
        stop_enabled: ui.get_sched_stop_enabled(),
        stop_time: norm(ui.get_sched_stop_time(), "07:00"),
        days: [
            ui.get_sched_d_mon(),
            ui.get_sched_d_tue(),
            ui.get_sched_d_wed(),
            ui.get_sched_d_thu(),
            ui.get_sched_d_fri(),
            ui.get_sched_d_sat(),
            ui.get_sched_d_sun(),
        ],
        max_concurrent: ui.get_sched_max_concurrent().max(1) as u32,
        periodic_sync_hours: ui.get_sched_sync_hours().max(0) as u32,
        antivirus_enabled: ui.get_sched_av_enabled(),
        antivirus_cmd: ui.get_sched_av_command().to_string(),
        auto_extract: ui.get_sched_auto_extract(),
        system_action: ui.get_sched_system_action().to_string(),
    }
}

/// Runtime state shared by the scheduler runner and post-queue actions.
#[derive(Default)]
pub struct SchedulerRuntime {
    /// Queue whose start fired most recently (post-actions follow its config).
    pub active_queue: Option<SchedulerQueue>,
    /// HTTP downloads were started by the active queue and are still being watched.
    pub watching: bool,
    /// Files that finished while `watching` (system action needs ≥ 1).
    pub finished_while_watching: usize,
    pub prev_minute: Option<u32>,
    pub completed_seen: std::collections::HashSet<String>,
    /// Pending system action + deadline.
    pub countdown: Option<(String, std::time::Instant)>,
}

pub type SchedulerShared = Arc<Mutex<SchedulerRuntime>>;

/// Apply a queue start/stop to the HTTP engine.
pub fn apply_queue_action(mgr: &DownloadManager, rtm: &SchedulerShared, q: &SchedulerQueue, action: SchedAction) {
    match action {
        SchedAction::Start => {
            mgr.max_concurrent.store(q.max_concurrent.max(1), Ordering::Relaxed);
            {
                let tasks = mgr.tasks.lock().unwrap();
                for t in tasks.iter() {
                    let resumable = matches!(*t.status.lock().unwrap(), DownloadStatus::Paused | DownloadStatus::Queued);
                    if resumable {
                        t.pause_flag.store(false, Ordering::Relaxed);
                        *t.status.lock().unwrap() = DownloadStatus::Queued;
                        let _ = mgr.db.update_status(&t.id, "Queued");
                    }
                }
            }
            mgr.pump_queue();
            let mut r = rtm.lock().unwrap();
            r.active_queue = Some(q.clone());
            r.watching = true;
            r.finished_while_watching = 0;
            logutil::log_info(&format!("scheduler: start '{}' max={}", q.name, q.max_concurrent));
        }
        SchedAction::Stop => {
            {
                let tasks = mgr.tasks.lock().unwrap();
                for t in tasks.iter() {
                    let active = matches!(
                        *t.status.lock().unwrap(),
                        DownloadStatus::Connecting | DownloadStatus::Downloading | DownloadStatus::Queued
                    );
                    if active {
                        t.pause();
                        // pause() only raises the flag; a task still Queued would be
                        // restarted by pump_queue, so park it explicitly.
                        *t.status.lock().unwrap() = DownloadStatus::Paused;
                        let _ = mgr.db.update_status(&t.id, "Paused");
                    }
                }
            }
            let settings = SettingsStore::load(&mgr.db);
            mgr.max_concurrent.store(settings.max_concurrent_downloads.max(1), Ordering::Relaxed);
            rtm.lock().unwrap().watching = false;
            logutil::log_info(&format!("scheduler: stop '{}'", q.name));
        }
    }
}

pub fn wire_scheduler(ui: &MainWindow, mgr: Arc<DownloadManager>, rtm: SchedulerShared) {
    let working: Rc<RefCell<Vec<SchedulerQueue>>> = Rc::new(RefCell::new(Vec::new()));
    let selected = Rc::new(Cell::new(0usize));
    let names = Rc::new(VecModel::<SharedString>::default());
    ui.set_sched_queues(ModelRc::from(Rc::clone(&names)));

    let push_names = {
        let names = Rc::clone(&names);
        let working = Rc::clone(&working);
        Rc::new(move || {
            let rows: Vec<SharedString> = working.borrow().iter().map(|q| q.name.clone().into()).collect();
            names.set_vec(rows);
        })
    };
    // Write the form back into the working copy for the selected queue.
    let store_current = {
        let working = Rc::clone(&working);
        let selected = Rc::clone(&selected);
        Rc::new(move |ui: &MainWindow| {
            let i = selected.get();
            let mut w = working.borrow_mut();
            if let Some(q) = w.get_mut(i) {
                *q = queue_from_ui(ui, &q.name.clone());
            }
        })
    };
    let show_selected = {
        let working = Rc::clone(&working);
        let selected = Rc::clone(&selected);
        Rc::new(move |ui: &MainWindow| {
            let w = working.borrow();
            let i = selected.get().min(w.len().saturating_sub(1));
            selected.set(i);
            if let Some(q) = w.get(i) {
                queue_to_ui(ui, q);
            }
            ui.set_sched_selected(i as i32);
        })
    };

    {
        let weak = ui.as_weak();
        let (mgr, working, selected) = (Arc::clone(&mgr), Rc::clone(&working), Rc::clone(&selected));
        let (push_names, show_selected) = (Rc::clone(&push_names), Rc::clone(&show_selected));
        ui.on_open_scheduler_modal(move || {
            let Some(ui) = weak.upgrade() else { return };
            *working.borrow_mut() = SettingsStore::load(&mgr.db).scheduler_queues;
            selected.set(0);
            push_names();
            show_selected(&ui);
            ui.set_sched_status("".into());
            ui.set_show_scheduler_modal(true);
        });
    }
    {
        let weak = ui.as_weak();
        let (store_current, show_selected, selected) = (Rc::clone(&store_current), Rc::clone(&show_selected), Rc::clone(&selected));
        ui.on_sched_select_queue(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            store_current(&ui);
            selected.set(i.max(0) as usize);
            show_selected(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let (store_current, show_selected, selected, working, push_names) =
            (Rc::clone(&store_current), Rc::clone(&show_selected), Rc::clone(&selected), Rc::clone(&working), Rc::clone(&push_names));
        ui.on_sched_add_queue(move |name| {
            let Some(ui) = weak.upgrade() else { return };
            store_current(&ui);
            let mut base = name.trim().to_string();
            if base.is_empty() {
                base = "New Queue".into();
            }
            let mut unique = base.clone();
            let mut n = 2;
            while working.borrow().iter().any(|q| q.name.eq_ignore_ascii_case(&unique)) {
                unique = format!("{base} {n}");
                n += 1;
            }
            working.borrow_mut().push(SchedulerQueue { name: unique, ..Default::default() });
            selected.set(working.borrow().len() - 1);
            ui.set_sched_new_name("".into());
            push_names();
            show_selected(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let (show_selected, selected, working, push_names) =
            (Rc::clone(&show_selected), Rc::clone(&selected), Rc::clone(&working), Rc::clone(&push_names));
        ui.on_sched_remove_queue(move || {
            let Some(ui) = weak.upgrade() else { return };
            if working.borrow().len() <= 1 {
                return;
            }
            let i = selected.get();
            if i < working.borrow().len() {
                working.borrow_mut().remove(i);
            }
            push_names();
            show_selected(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let (mgr, store_current, working) = (Arc::clone(&mgr), Rc::clone(&store_current), Rc::clone(&working));
        ui.on_sched_save(move || {
            let Some(ui) = weak.upgrade() else { return };
            store_current(&ui);
            let mut s = SettingsStore::load(&mgr.db);
            s.scheduler_queues = working.borrow().clone();
            match SettingsStore::save(&mgr.db, &s) {
                Ok(()) => {
                    ui.set_sched_status("Saved".into());
                    let names: Vec<SharedString> = s.scheduler_queues.iter().map(|q| q.name.clone().into()).collect();
                    ui.set_queue_names(ModelRc::new(VecModel::from(names)));
                }
                Err(e) => ui.set_sched_status(format!("Save failed: {e}").into()),
            }
        });
    }
    for action in [SchedAction::Start, SchedAction::Stop] {
        let weak = ui.as_weak();
        let (mgr, rtm) = (Arc::clone(&mgr), Arc::clone(&rtm));
        let (store_current, working, selected) = (Rc::clone(&store_current), Rc::clone(&working), Rc::clone(&selected));
        let f = move || {
            let Some(ui) = weak.upgrade() else { return };
            store_current(&ui);
            let q = working.borrow().get(selected.get()).cloned();
            if let Some(q) = q {
                apply_queue_action(&mgr, &rtm, &q, action);
                ui.set_sched_status(
                    format!("{} {}", q.name, if action == SchedAction::Start { "started" } else { "stopped" }).into(),
                );
            }
        };
        if action == SchedAction::Start {
            ui.on_sched_start_now(f);
        } else {
            ui.on_sched_stop_now(f);
        }
    }
    {
        let weak = ui.as_weak();
        let rtm = Arc::clone(&rtm);
        ui.on_cancel_post_action(move || {
            rtm.lock().unwrap().countdown = None;
            if let Some(ui) = weak.upgrade() {
                ui.set_post_action_countdown(0);
                ui.set_post_action_label("".into());
                ui.set_active_status_text("System action cancelled".into());
            }
            logutil::log_info("scheduler: post-queue system action cancelled");
        });
    }
}

/// Run a shell command line without a console window.
fn spawn_command_line(line: &str) {
    if line.trim().is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", line])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("sh").args(["-c", line]).spawn();
    }
}

/// Post-download actions for one finished file (antivirus + auto-extract).
fn run_file_post_actions(q: &SchedulerQueue, path: &std::path::Path) {
    let file = path.to_string_lossy().to_string();
    if q.antivirus_enabled && !q.antivirus_cmd.trim().is_empty() {
        let line = crate::scheduler::antivirus_command_line(&q.antivirus_cmd, &file);
        logutil::log_info(&format!("post-action antivirus: {line}"));
        spawn_command_line(&line);
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if q.auto_extract && matches!(ext.as_str(), "zip" | "rar" | "7z" | "tar" | "gz") {
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if let Some(parent) = path.parent() {
            let dest = parent.join(stem);
            let _ = std::fs::create_dir_all(&dest);
            // Windows 10+ ships bsdtar, which extracts zip / rar / 7z / tar.
            logutil::log_info(&format!("post-action extract: {} → {}", file, dest.display()));
            let _ = std::process::Command::new("tar")
                .arg("-xf")
                .arg(path)
                .arg("-C")
                .arg(&dest)
                .spawn();
        }
    }
}

/// Called from the Main UI timer (~150 ms). Fires queue start/stop at their
/// times, runs per-file post-actions, and drives the 60 s system-action countdown.
pub fn scheduler_runner_tick(ui: &MainWindow, mgr: &DownloadManager, rtm: &SchedulerShared) {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    let minute = now.hour() * 60 + now.minute();
    let weekday = now.weekday().num_days_from_monday() as usize;

    let prev = {
        let mut r = rtm.lock().unwrap();
        let p = r.prev_minute.replace(minute);
        p
    };
    if let Some(prev) = prev
        && prev != minute
    {
        let queues = SettingsStore::load(&mgr.db).scheduler_queues;
        for q in &queues {
            if let Some(action) = q.due(prev, minute, weekday) {
                apply_queue_action(mgr, rtm, q, action);
                ui.set_active_status_text(
                    format!("Scheduler: {} {}", q.name, if action == SchedAction::Start { "started" } else { "stopped" }).into(),
                );
            }
        }
    }

    // Per-file post actions + "queue finished" detection.
    let (finished_files, any_active) = {
        let tasks = mgr.tasks.lock().unwrap();
        let mut r = rtm.lock().unwrap();
        let mut newly = Vec::new();
        let mut any_active = false;
        for t in tasks.iter() {
            let st = t.status.lock().unwrap().clone();
            match st {
                DownloadStatus::Completed => {
                    if r.completed_seen.insert(t.id.clone()) && r.prev_minute.is_some() && r.watching {
                        newly.push(t.save_path.clone());
                    }
                }
                DownloadStatus::Connecting | DownloadStatus::Downloading | DownloadStatus::Merging | DownloadStatus::Queued => {
                    any_active = true;
                }
                _ => {}
            }
        }
        (newly, any_active)
    };
    let active_queue = rtm.lock().unwrap().active_queue.clone();
    if let Some(q) = &active_queue {
        for f in &finished_files {
            run_file_post_actions(q, f);
        }
    }

    let mut r = rtm.lock().unwrap();
    r.finished_while_watching += finished_files.len();
    if r.watching && !any_active && r.countdown.is_none() {
        r.watching = false;
        if r.finished_while_watching > 0
            && let Some(q) = &active_queue
            && crate::scheduler::system_action_command(&q.system_action).is_some()
        {
            r.countdown = Some((q.system_action.clone(), std::time::Instant::now() + std::time::Duration::from_secs(60)));
            logutil::log_info(&format!("scheduler: '{}' finished → {} in 60 s", q.name, q.system_action));
        }
    }
    match r.countdown.clone() {
        Some((action, deadline)) => {
            let left = deadline.saturating_duration_since(std::time::Instant::now()).as_secs() as i32;
            if left <= 0 {
                r.countdown = None;
                ui.set_post_action_countdown(0);
                ui.set_post_action_label("".into());
                if let Some((prog, args)) = crate::scheduler::system_action_command(&action) {
                    logutil::log_info(&format!("scheduler: running system action {action}"));
                    let _ = std::process::Command::new(prog).args(args).spawn();
                }
            } else {
                ui.set_post_action_countdown(left.max(1));
                ui.set_post_action_label(action.into());
            }
        }
        None => {
            if ui.get_post_action_countdown() != 0 {
                ui.set_post_action_countdown(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mgr_with_tasks(n: usize) -> (tokio::runtime::Runtime, Arc<DownloadManager>, std::path::PathBuf) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let path = std::env::temp_dir().join(format!("fd_sched_{stamp}.db"));
        let mgr = Arc::new(DownloadManager::with_db(
            rt.handle().clone(),
            crate::db::Database::init_at(path.clone()).unwrap(),
        ));
        for i in 0..n {
            rt.block_on(mgr.add_download(
                format!("https://ex.com/{i}.bin"),
                format!("{i}.bin"),
                std::env::temp_dir().to_string_lossy().to_string(),
                1,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                false,
            ));
        }
        (rt, mgr, path)
    }

    #[test]
    fn queue_stop_parks_queued_tasks_so_pump_does_not_restart_them() {
        let (_rt, mgr, path) = mgr_with_tasks(2);
        let rtm: SchedulerShared = Arc::default();
        let q = SchedulerQueue::default();
        // add_download(start=false) leaves both tasks Queued.
        apply_queue_action(&mgr, &rtm, &q, SchedAction::Stop);
        mgr.pump_queue();
        for t in mgr.tasks.lock().unwrap().iter() {
            assert_eq!(*t.status.lock().unwrap(), DownloadStatus::Paused, "task {} restarted", t.id);
        }
        assert!(!rtm.lock().unwrap().watching);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn queue_start_applies_concurrency_and_watches() {
        let (_rt, mgr, path) = mgr_with_tasks(3);
        let rtm: SchedulerShared = Arc::default();
        let q = SchedulerQueue { max_concurrent: 2, ..Default::default() };
        apply_queue_action(&mgr, &rtm, &q, SchedAction::Stop);
        apply_queue_action(&mgr, &rtm, &q, SchedAction::Start);
        assert_eq!(mgr.max_concurrent.load(Ordering::Relaxed), 2);
        let started = mgr
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| *t.status.lock().unwrap() == DownloadStatus::Connecting)
            .count();
        assert_eq!(started, 2);
        let r = rtm.lock().unwrap();
        assert!(r.watching);
        assert_eq!(r.active_queue.as_ref().map(|q| q.name.as_str()), Some("Main Queue"));
        drop(r);
        mgr.stop_all_blocking_for_test();
        let _ = std::fs::remove_file(path);
    }
}
