// Prevent console window in release on Windows
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod batch;
mod confirm_popup;
mod db;
mod drive;
mod engine;
mod float_ui;
mod i18n;
mod ipc;
mod limiter;
mod list_actions;
mod logutil;
mod modals;
mod notify_util;
mod scheduler;
mod selection;
mod settings;
mod torrent;
mod tray_util;
mod ui_map;
mod video;
mod video_panel;
mod watchdog;

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::engine::downloader::DownloadStatus;
use crate::engine::manager::{categorize_file, extract_filename_from_url, DownloadManager};
use crate::ipc::listener::start_ipc_server;
use crate::settings::{Locale, Settings, SettingsStore, Theme as AppTheme};
use crate::video::VideoService;

slint::include_modules!();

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
        format!("{} B", bytes)
    }
}

fn format_speed(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

fn parse_torrent_list_id(id: &str) -> Option<usize> {
    id.strip_prefix("torrent:")?.parse().ok()
}

fn task_status_text(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Downloading => "Downloading",
        TaskStatus::Seeding => "Seeding",
        TaskStatus::Paused => "Paused",
        TaskStatus::Queued => "Queued",
        TaskStatus::Completed => "Completed",
        TaskStatus::Checking => "Checking",
        TaskStatus::Error => "Error",
        TaskStatus::LinkExpired => "Link expired",
    }
}

fn file_category_text(category: FileCategory) -> &'static str {
    match category {
        FileCategory::All => "All",
        FileCategory::Video => "Video",
        FileCategory::Music => "Music",
        FileCategory::Compressed => "Compressed",
        FileCategory::Programs => "Programs",
        FileCategory::Documents => "Documents",
        FileCategory::Other => "Other",
    }
}

#[cfg(windows)]
fn get_clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(Some(HWND::default())).ok()?;
        let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
        let ptr = GlobalLock(windows::Win32::Foundation::HGLOBAL(handle.0)) as *const u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(handle.0));
        let _ = CloseClipboard();
        Some(text)
    }
}

#[cfg(not(windows))]
fn get_clipboard_text() -> Option<String> {
    None
}

fn refresh_torrent_inspector(
    eng: &torrent::TorrentEngine,
    id: usize,
    files_model: &VecModel<TorrentFileNode>,
    peers_model: &VecModel<PeerInfo>,
    peer_rates: &mut ui_map::RateTracker,
) -> Vec<String> {
    // Served from the engine's background poll — never blocks the UI thread.
    let (files, peers, trackers) = eng.inspector_data(id);
    match Ok::<_, ()>(files) {
        Ok(files) => {
            let rows: Vec<TorrentFileNode> = files
                .into_iter()
                .map(|f| TorrentFileNode {
                    index: f.index as i32,
                    name: f.name.into(),
                    path: f.path.into(),
                    size_text: format_bytes(f.length).into(),
                    size_bytes: f.length.min(i32::MAX as u64) as i32,
                    selected: f.selected,
                    progress: 0.0,
                    priority: "Normal".into(),
                })
                .collect();
            ui_map::sync_rows(files_model, &rows);
        }
        Err(_) => ui_map::sync_rows(files_model, &[]),
    }
    let now = std::time::Instant::now();
    let window = std::time::Duration::from_millis(800);
    let prows: Vec<PeerInfo> = peers
        .into_iter()
        .take(200)
        .map(|p| {
            let down = peer_rates.sample(&format!("{id}|{}|d", p.addr), p.fetched, now, window);
            let up = peer_rates.sample(&format!("{id}|{}|u", p.addr), p.uploaded, now, window);
            PeerInfo {
                ip: p.addr.into(),
                client: p.client.into(),
                flags: p.state.into(),
                progress: 0.0,
                down_speed: if down > 0 { format_speed(down).into() } else { format!("↓ {}", ui_map::chunk_bytes_text(p.fetched, 0)).into() },
                up_speed: if up > 0 { format_speed(up).into() } else { format!("↑ {}", ui_map::chunk_bytes_text(p.uploaded, 0)).into() },
            }
        })
        .collect();
    ui_map::sync_rows(peers_model, &prows);
    trackers
}

fn open_torrent_catcher(
    engine: Arc<std::sync::Mutex<Option<Arc<torrent::TorrentEngine>>>>,
    floats: Arc<float_ui::FloatUi>,
    manager: Arc<DownloadManager>,
    rt: tokio::runtime::Handle,
    source: String,
) {
    // Show the catcher at once: resolving a magnet (asking DHT peers for the
    // torrent's info) can take from seconds to minutes, and with nothing on screen
    // it looked as if the click did nothing — users clicked the magnet again.
    let placeholder_title = torrent::magnet_display_name(&source).unwrap_or_else(|| {
        if source.starts_with("magnet:") { "Magnet link".into() } else { source.clone() }
    });
    floats.show_torrent_catcher(float_ui::TorrentCatcherFields {
        source: source.clone(),
        title: placeholder_title,
        total_bytes: 0,
        status: "Getting torrent info from peers (metadata)…".into(),
        save_dir: manager.default_save_dir().to_string_lossy().to_string(),
        ready: false,
        files: Vec::new(),
    });
    rt.spawn(async move {
        // On a cold start (app launched by the magnet click) the BitTorrent engine
        // needs a few seconds; the old 4 s wait dropped the first click.
        let eng = {
            let mut got = None;
            for _ in 0..300 {
                if let Some(e) = engine.lock().unwrap().clone() {
                    got = Some(e);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            got
        };
        let Some(eng) = eng else {
            logutil::log_info("torrent engine not ready");
            if floats.torrent_catcher_waiting_for(&source) {
                floats.show_torrent_catcher(float_ui::TorrentCatcherFields {
                    source: source.clone(),
                    title: source.clone(),
                    total_bytes: 0,
                    status: "Error: BitTorrent engine did not start (port in use?)".into(),
                    save_dir: manager.default_save_dir().to_string_lossy().to_string(),
                    ready: false,
                    files: Vec::new(),
                });
            }
            return;
        };
        let preview = tokio::time::timeout(
            std::time::Duration::from_secs(180),
            eng.preview_magnet_or_file(&source),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("no peer sent the torrent info within 3 minutes")));
        if !floats.torrent_catcher_waiting_for(&source) {
            logutil::log_info("torrent catcher closed before metadata arrived");
            return;
        }
        match preview {
            Ok(preview) => {
                logutil::log_info(&format!(
                    "torrent preview ok name='{}' hash={} files={} bytes={}",
                    preview.name,
                    preview.info_hash,
                    preview.files.len(),
                    preview.total_bytes
                ));
                let save_dir = manager.default_save_dir().to_string_lossy().to_string();
                floats.show_torrent_catcher(float_ui::TorrentCatcherFields {
                    source: preview.source,
                    title: preview.name,
                    total_bytes: preview.total_bytes,
                    status: "Metadata ready".into(),
                    save_dir,
                    ready: true,
                    files: preview
                        .files
                        .into_iter()
                        .map(|f| float_ui::TorrentCatcherFile {
                            index: f.index,
                            name: f.name,
                            length: f.length,
                            selected: f.selected,
                        })
                        .collect(),
                });
            }
            Err(e) => {
                logutil::log_info(&format!("torrent preview failed: {e:#}"));
                floats.show_torrent_catcher(float_ui::TorrentCatcherFields {
                    source: source.clone(),
                    title: source.clone(),
                    total_bytes: 0,
                    status: format!("Error: {e}"),
                    save_dir: manager.default_save_dir().to_string_lossy().to_string(),
                    ready: false,
                    files: Vec::new(),
                });
            }
        }
    });
}

fn apply_ui_settings(ui: &MainWindow, s: &Settings) {
    Theme::get(ui).set_is_dark(s.theme == AppTheme::Dark);
    float_ui::set_theme_dark(s.theme == AppTheme::Dark);
    ui.set_tr_app_title(i18n::t(s.locale, "app_title").into());
    ui.set_tr_settings(i18n::t(s.locale, "settings").into());
    ui.set_tr_save(i18n::t(s.locale, "save").into());
    ui.set_tr_cancel(i18n::t(s.locale, "cancel").into());
    ui.set_tr_start_download(i18n::t(s.locale, "start_download").into());
    ui.set_tr_download_later(i18n::t(s.locale, "download_later").into());
    ui.set_tr_theme(i18n::t(s.locale, "theme").into());
    ui.set_tr_theme_dark(i18n::t(s.locale, "theme_dark").into());
    ui.set_tr_theme_light(i18n::t(s.locale, "theme_light").into());
    ui.set_tr_language(i18n::t(s.locale, "language").into());
    ui.set_tr_yt_dlp_auto_update(i18n::t(s.locale, "yt_dlp_auto_update").into());
    ui.set_tr_yt_dlp_check_now(i18n::t(s.locale, "yt_dlp_check_now").into());
    ui.set_tr_merging(i18n::t(s.locale, "merging").into());
    ui.set_tr_default_folder(i18n::t(s.locale, "default_folder").into());
    ui.set_tr_threads(i18n::t(s.locale, "threads").into());
    ui.set_tr_interception(i18n::t(s.locale, "interception").into());
    ui.set_tr_video_min_size(i18n::t(s.locale, "video_min_size").into());
    ui.set_tr_max_concurrent(i18n::t(s.locale, "max_concurrent").into());
    ui.set_tr_speed_limit(i18n::t(s.locale, "speed_limit").into());
    ui.set_settings_theme_dark(s.theme == AppTheme::Dark);
    ui.set_settings_locale_th(s.locale == Locale::Th);
    ui.set_settings_save_dir(s.default_save_dir.clone().into());
    ui.set_settings_threads(s.default_threads as i32);
    ui.set_settings_interception(s.interception_enabled);
    ui.set_settings_video_min_kb(s.video_min_size_kb as i32);
    ui.set_settings_max_concurrent(s.max_concurrent_downloads as i32);
    ui.set_settings_speed_limit(s.speed_limit_bps as i32);
    ui.set_settings_yt_auto_update(s.yt_dlp_auto_update);
    ui.set_settings_yt_version(s.yt_dlp_version.clone().into());
    ui.set_settings_yt_status(s.yt_dlp_last_update_status.clone().into());
    ui.set_settings_file_types(s.file_types.clone().into());
    ui.set_tr_file_types(i18n::t(s.locale, "file_types").into());
    ui.set_tr_scheduler(i18n::t(s.locale, "scheduler").into());
    ui.set_tr_search(i18n::t(s.locale, "search").into());
    ui.set_settings_scheduler(s.scheduler_enabled);
    ui.set_settings_torrent_port(s.torrent_listen_port as i32);
    ui.set_settings_torrent_dht(s.torrent_dht);
    ui.set_settings_torrent_seed_ratio(s.torrent_seed_ratio);
    ui.set_settings_torrent_seed_mins(s.torrent_seed_mins as i32);
    ui.set_settings_torrent_keep_seeding(s.torrent_keep_seeding);
    ui.set_settings_ipc_port(s.ipc_port as i32);
    ui.set_settings_bypass_alt(s.bypass_alt);
    ui.set_settings_force_ctrl_shift(s.force_ctrl_shift);
    ui.set_settings_auto_folders(s.auto_folder_rules.clone().into());
    ui.set_settings_threads_choice(threads_choice(s.default_threads).into());
    ui.set_settings_chunk_stealing(s.chunk_stealing);
    ui.set_settings_user_agent(s.user_agent.clone().into());
    ui.set_settings_proxy(s.proxy.clone().into());
    ui.set_settings_site_logins(s.site_logins.clone().into());
    ui.set_settings_torrent_upnp(s.torrent_upnp);
    ui.set_settings_torrent_pex(s.torrent_pex);
    ui.set_settings_torrent_lpd(s.torrent_lpd);
    ui.set_settings_torrent_encryption(s.torrent_encryption.clone().into());
    ui.set_settings_seed_ratio_text(format!("{:.1}", s.torrent_seed_ratio).into());
    ui.set_settings_down_limit_kbps((s.speed_limit_bps / 1024).min(i32::MAX as u64) as i32);
    ui.set_settings_up_limit_kbps((s.upload_limit_bps / 1024).min(i32::MAX as u64) as i32);
    ui.set_settings_idle_boost(s.smart_limit_enabled);
    ui.set_settings_active_limit_kbps((s.smart_limit_active_bps / 1024).clamp(1, i32::MAX as u64) as i32);
    ui.set_settings_idle_mins((s.idle_unlock_secs / 60).max(1) as i32);
    ui.set_settings_show_widget(s.show_floating_widget);
}

fn apply_net_config(s: &Settings) {
    engine::net_config::set(engine::net_config::NetConfig {
        user_agent: s.user_agent.clone(),
        proxy: s.proxy.clone(),
        site_logins: s.site_logins.clone(),
    });
}

/// Snap a stored thread count to the Settings connection choices (1/4/8/16/32).
fn threads_choice(n: u32) -> &'static str {
    match n {
        0..=2 => "1",
        3..=5 => "4",
        6..=11 => "8",
        12..=23 => "16",
        _ => "32",
    }
}

fn status_ui_label(locale: Locale, status: &DownloadStatus) -> String {
    match status {
        DownloadStatus::Queued => "Queued".into(),
        DownloadStatus::Connecting => i18n::t(locale, "connecting").into(),
        DownloadStatus::Downloading => i18n::t(locale, "downloading").into(),
        DownloadStatus::Merging => i18n::t(locale, "merging").into(),
        DownloadStatus::Paused => "Paused".into(),
        DownloadStatus::Completed => i18n::t(locale, "completed").into(),
        DownloadStatus::Error(e) => format!("Error: {e}"),
    }
}

fn video_phase_label(locale: Locale, phase: crate::video::VideoPhase) -> &'static str {
    match phase {
        crate::video::VideoPhase::Connecting => i18n::t(locale, "connecting"),
        crate::video::VideoPhase::Downloading => i18n::t(locale, "downloading"),
        crate::video::VideoPhase::Merging => i18n::t(locale, "merging"),
        crate::video::VideoPhase::Completed => i18n::t(locale, "completed"),
        crate::video::VideoPhase::Error => "Error",
    }
}

#[cfg(windows)]
fn main_hwnd(ui: &MainWindow) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = ui.window().window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(w) => Some(windows::Win32::Foundation::HWND(w.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Show Main (restoring from minimized) and raise it above other apps.
fn show_main(ui: &MainWindow) {
    let _ = ui.show();
    if ui.window().is_minimized() {
        ui.window().set_minimized(false);
    }
    #[cfg(windows)]
    if let Some(hwnd) = main_hwnd(ui) {
        bring_window_to_front(hwnd);
    }
}

/// Tray left-click / widget double-click: hide when shown, show when hidden or minimized.
fn toggle_main(ui: &MainWindow) {
    if ui.window().is_visible() && !ui.window().is_minimized() {
        let _ = ui.hide();
    } else {
        show_main(ui);
    }
}

/// Raise `hwnd` above other apps. Uses Main's real HWND — finding it by the
/// title "FastDownloader" could match the floating widget or the hidden video
/// panel instead (and SW_RESTORE would then pop the panel up).
#[cfg(windows)]
fn bring_window_to_front(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, ShowWindow,
        SetForegroundWindow, SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_RESTORE,
    };

    unsafe {
        let fg = GetForegroundWindow();
        let mut fg_tid = 0u32;
        let _ = GetWindowThreadProcessId(fg, Some(&mut fg_tid));
        let cur = GetCurrentThreadId();
        if fg_tid != 0 && fg_tid != cur {
            let _ = AttachThreadInput(cur, fg_tid, true);
        }
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
        let _ = BringWindowToTop(hwnd);
        // Flash to TOPMOST so the download dialog is unmistakable (IDM-like), then release.
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        if fg_tid != 0 && fg_tid != cur {
            let _ = AttachThreadInput(cur, fg_tid, false);
        }
    }
}

#[cfg(windows)]
fn set_clipboard_text(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        OpenClipboard(Some(HWND::default())).map_err(|e| e.to_string())?;
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| e.to_string())?;
        let ptr = GlobalLock(hmem) as *mut u16;
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
        }
        let _ = SetClipboardData(
            CF_UNICODETEXT,
            Some(windows::Win32::Foundation::HANDLE(hmem.0)),
        );
        let _ = CloseClipboard();
    }
    Ok(())
}

/// `explorer.exe` argument that opens the folder with `path` selected.
/// Must be passed with `raw_arg`: `.arg()` re-escapes the inner quotes and
/// Explorer then ignores the path and opens its default folder.
fn explorer_select_arg(path: &std::path::Path) -> String {
    format!("/select,\"{}\"", path.to_string_lossy().replace('/', "\\"))
}

/// Open the folder holding `path` (file highlighted when it exists).
fn open_file_in_explorer(path: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if path.is_file() {
            let _ = std::process::Command::new("explorer.exe")
                .raw_arg(explorer_select_arg(path))
                .spawn();
            return;
        }
    }
    let folder = if path.is_dir() {
        Some(path.to_path_buf())
    } else {
        path.parent().filter(|p| p.is_dir()).map(|p| p.to_path_buf())
    };
    match folder {
        Some(f) => {
            if let Err(e) = open::that(&f) {
                logutil::log_warn(&format!("open folder {}: {e}", f.display()));
            }
        }
        None => logutil::log_warn(&format!("open folder: {} does not exist", path.display())),
    }
}

/// Run (or re-run after Pause) a video job for an existing list task.
async fn run_video_task(
    mgr: Arc<DownloadManager>,
    video: Arc<VideoService>,
    task: Arc<engine::downloader::DownloadTask>,
    format_id: String,
    cookies: String,
    quality: String,
) {
    *task.video_format.lock().unwrap() = format_id.clone();
    task.pause_flag.store(false, Ordering::Relaxed);
    let locale = SettingsStore::load(&mgr.db).locale;
    let page_url = task.url.clone();
    let filename = task.filename.clone();
    let out_dir = task
        .save_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| mgr.default_save_dir());
    task.external_progress.store(true, Ordering::Relaxed);
    *task.status.lock().unwrap() = DownloadStatus::Connecting;
    let _ = mgr.db.update_status(&task.id, "Connecting");

    let opts = crate::video::VideoDownloadOpts {
        page_url: page_url.clone(),
        format_id,
        cookies,
        referrer: page_url,
        output_dir: out_dir,
        filename_hint: filename.clone(),
        threads: SettingsStore::load(&mgr.db).default_threads.max(1) as usize,
        cancel: Arc::clone(&task.pause_flag),
        own_limit: Arc::clone(&task.own_limit),
    };
    let task_prog = Arc::clone(&task);
    let result = video
        .download_video(opts, move |p| {
            match p.phase {
                crate::video::VideoPhase::Connecting => {
                    *task_prog.status.lock().unwrap() = DownloadStatus::Connecting;
                }
                crate::video::VideoPhase::Downloading => {
                    *task_prog.status.lock().unwrap() = DownloadStatus::Downloading;
                }
                crate::video::VideoPhase::Merging => {
                    *task_prog.status.lock().unwrap() = DownloadStatus::Merging;
                }
                crate::video::VideoPhase::Completed => {
                    *task_prog.status.lock().unwrap() = DownloadStatus::Completed;
                }
                crate::video::VideoPhase::Error => {
                    *task_prog.status.lock().unwrap() = DownloadStatus::Error(p.message.clone());
                }
            }
            let label = video_phase_label(locale, p.phase).to_string();
            task_prog.current_speed.store(p.speed_bps, Ordering::Relaxed);
            let bps = (p.percent.clamp(0.0, 1.0) * 10_000.0) as u32;
            task_prog.progress_bps.store(bps, Ordering::Relaxed);
                        // Real byte counts (were never set → list showed 0 B).
                        if p.total > 0 {
                            task_prog.total_size.store(p.total, Ordering::Relaxed);
                        }
                        if p.downloaded > 0 {
                            task_prog.downloaded_bytes.store(p.downloaded, Ordering::Relaxed);
                        }
                        if !p.chunks.is_empty() {
                            *task_prog.chunks_progress.lock().unwrap() = p.chunks.clone();
                        }
            let _ = label;
        })
        .await;

    match result {
        Ok(path) => {
            logutil::log_info(&format!("download ok → {}", path.display()));
            task.set_actual_path(path.clone());
            let _ = mgr.db.update_save_path(&task.id, &path.to_string_lossy());
            if let Ok(meta) = std::fs::metadata(&path) {
                task.total_size.store(meta.len(), Ordering::Relaxed);
                task.downloaded_bytes.store(meta.len(), Ordering::Relaxed);
            }
            *task.status.lock().unwrap() = DownloadStatus::Completed;
            task.progress_bps.store(10_000, Ordering::Relaxed);
            let now = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
            let _ = mgr.db.set_completed(&task.id, &now);
            let done_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("video.mp4")
                .to_string();
            crate::notify_util::download_completed(&done_name, locale);
            let _ = quality;
        }
        Err(_) if task.pause_flag.load(Ordering::Relaxed) => {
            *task.status.lock().unwrap() = DownloadStatus::Paused;
            let _ = mgr.db.update_status(&task.id, "Paused");
        }
        Err(e) => {
            let msg = match &e {
                crate::video::VideoError::Protected => i18n::t(locale, "drm_refused").to_string(),
                crate::video::VideoError::ToolsMissing => {
                    i18n::t(locale, "tools_missing").to_string()
                }
                other => other.to_string(),
            };
            logutil::log_error(&format!("download failed: {msg} ({e})"));
            *task.status.lock().unwrap() = DownloadStatus::Error(msg.clone());
            let _ = mgr.db.update_status(&task.id, "Error");
            crate::notify_util::download_completed(&format!("Error: {msg}"), locale);
        }
    }
}

/// On Windows, returns `Some(mutex)` for the primary instance (keep it alive for
/// the process lifetime — `HANDLE` drop does not close it). Returns `None` if
/// another instance already owns the mutex (existing app is pinged via IPC).
#[cfg(windows)]
fn claim_single_instance(show_existing: bool) -> Option<windows::Win32::Foundation::HANDLE> {
    use std::fs::OpenOptions;
    use std::io::{Read, Write};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    let wide: Vec<u16> = "Local\\FastDownloader.SingleInstance"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe { CreateMutexW(None, true, PCWSTR(wide.as_ptr())) }.ok()?;
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already {
        unsafe {
            let _ = CloseHandle(handle);
        }
        if !show_existing {
            return None; // `--tray` start while already running: stay hidden.
        }
        if let Ok(mut pipe) = OpenOptions::new()
            .read(true)
            .write(true)
            .open(r"\\.\pipe\fast_downloader_ipc")
        {
            let msg = br#"{"action":"show_window"}"#;
            let len = (msg.len() as u32).to_le_bytes();
            let _ = pipe.write_all(&len);
            let _ = pipe.write_all(msg);
            let _ = pipe.flush();
            let mut len_buf = [0u8; 4];
            if pipe.read_exact(&mut len_buf).is_ok() {
                let n = u32::from_le_bytes(len_buf) as usize;
                if n > 0 && n < 1024 * 1024 {
                    let mut buf = vec![0u8; n];
                    let _ = pipe.read_exact(&mut buf);
                }
            }
        }
        return None;
    }
    Some(handle)
}

/// Started by the browser extension (native host passes `--tray`) or at Windows
/// sign-in: run in the system tray without showing the main window.
fn start_in_tray<I: IntoIterator<Item = String>>(args: I) -> bool {
    args.into_iter().skip(1).any(|a| {
        let a = a.trim_start_matches(['-', '/']).to_ascii_lowercase();
        matches!(a.as_str(), "tray" | "minimized" | "background" | "hidden")
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Hold the single-instance mutex for the whole process lifetime.
    #[cfg(windows)]
    let _single_instance = {
        match claim_single_instance(!start_in_tray(std::env::args())) {
            Some(h) => h,
            None => return Ok(()),
        }
    };

    logutil::init();
    logutil::log_info("FastDownloader starting");
    // A previous run closed mid-merge leaves ffmpeg.exe locking fd_*.part.
    video::reap_leftover_ffmpeg();
    watchdog::start();

    let tokio_runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let manager = Arc::new(DownloadManager::new(tokio_runtime.handle().clone()));
    torrent::seed::load(&manager.db);
    let video_service = Arc::new(VideoService::new());
    {
        // Resume / scheduler restart of a paused video job → re-run the video pipeline.
        let mgr_weak = Arc::downgrade(&manager);
        let video = Arc::clone(&video_service);
        let rt = tokio_runtime.handle().clone();
        *manager.video_resume.lock().unwrap() = Some(Arc::new(move |task| {
            let Some(mgr) = mgr_weak.upgrade() else { return };
            let fmt = task.video_format.lock().unwrap().clone();
            let fmt = if fmt.trim().is_empty() { "bv*+ba/b".to_string() } else { fmt };
            let cookies = task.cookies.clone();
            rt.spawn(run_video_task(mgr, Arc::clone(&video), task, fmt, cookies, String::new()));
        }));
    }
    let float_ui = float_ui::FloatUi::new();
    float_ui::install(Arc::clone(&float_ui));
    let main_window = MainWindow::new()?;
    let downloads_model = Rc::new(VecModel::<DownloadTaskItem>::default());
    main_window.set_downloads(ModelRc::from(Rc::clone(&downloads_model)));
    let inspector_chunks_model = Rc::new(VecModel::<ChunkState>::default());
    let inspector_files_model = Rc::new(VecModel::<TorrentFileNode>::default());
    let inspector_peers_model = Rc::new(VecModel::<PeerInfo>::default());
    let inspector_trackers_model = Rc::new(VecModel::<TrackerInfo>::default());
    main_window.set_detail_chunks(ModelRc::from(Rc::clone(&inspector_chunks_model)));
    main_window.set_detail_torrent_files(ModelRc::from(Rc::clone(&inspector_files_model)));
    main_window.set_detail_torrent_peers(ModelRc::from(Rc::clone(&inspector_peers_model)));
    main_window.set_detail_torrent_trackers(ModelRc::from(Rc::clone(
        &inspector_trackers_model,
    )));
    let ui_close = main_window.as_weak();
    main_window.window().on_close_requested(move || {
        if let Some(ui) = ui_close.upgrade() {
            let _ = ui.hide();
        }
        slint::CloseRequestResponse::HideWindow
    });

    let torrent_engine: Arc<std::sync::Mutex<Option<Arc<torrent::TorrentEngine>>>> =
        Arc::new(std::sync::Mutex::new(None));
    {
        let te = Arc::clone(&torrent_engine);
        let loaded = SettingsStore::load(&manager.db);
        let dir = manager.default_save_dir();
        let net = torrent::TorrentNetOptions {
            listen_port: loaded.torrent_listen_port,
            dht: loaded.torrent_dht,
            upnp: loaded.torrent_upnp,
            lpd: loaded.torrent_lpd,
        };
        tokio_runtime.spawn(async move {
            let session_dir = db::app_data_dir().join("rqbit-session");
            match torrent::TorrentEngine::start(dir, session_dir, net).await {
                Ok(eng) => {
                    logutil::log_info("torrent engine ready");
                    let eng = Arc::new(eng);
                    eng.spawn_poller();
                    *te.lock().unwrap() = Some(eng);
                }
                Err(e) => logutil::log_info(&format!("torrent engine failed: {e:#}")),
            }
        });
    }

    {
        let ui = main_window.as_weak();
        float_ui.set_on_toggle_main(Arc::new(move || {
            if let Some(ui) = ui.upgrade() {
                toggle_main(&ui);
            }
        }));

        let te = Arc::clone(&torrent_engine);
        let floats = Arc::clone(&float_ui);
        let mgr = Arc::clone(&manager);
        let rt = tokio_runtime.handle().clone();
        float_ui.set_on_widget_drop(Arc::new(move |payload| {
            let source = payload.trim().trim_matches('"').to_string();
            if source.is_empty() {
                return;
            }
            let lower = source.to_lowercase();
            if source.starts_with("magnet:") || lower.ends_with(".torrent") || lower.contains(".torrent?") {
                open_torrent_catcher(
                    Arc::clone(&te),
                    Arc::clone(&floats),
                    Arc::clone(&mgr),
                    rt.clone(),
                    source,
                );
                return;
            }
            let filename = extract_filename_from_url(&source);
            let settings = SettingsStore::load(&mgr.db);
            floats.show_http_catcher(float_ui::HttpCatcherFields {
                url: source,
                filename: filename.clone(),
                save_dir: mgr.default_save_dir().to_string_lossy().to_string(),
                size: "Checking...".into(),
                resume_supported: false,
                category: categorize_file(&filename),
                threads: settings.default_threads.max(1) as i32,
                cookies: String::new(),
                referrer: String::new(),
                quality: String::new(),
                source: "Floating widget".into(),
                format_id: String::new(),
                user_agent: String::new(),
                refresh_task_id: String::new(),
            });
        }));
        if SettingsStore::load(&manager.db).show_floating_widget {
            float_ui.show_widget();
        }
    }

    {
        let loaded = SettingsStore::load(&manager.db);
        apply_ui_settings(&main_window, &loaded);
        apply_net_config(&loaded);
    }

    // Native TOPMOST video panel (idmbrbtn-style).
    // The same download catcher as a normal file, so the name can be edited
    // before Start. format_id tells Start to run the video pipeline.
    let video_panel = video_panel::VideoPanelHandle::start();
    {
        let mgr_click = Arc::clone(&manager);
        let floats = Arc::clone(&float_ui);
        let panel_for_pick = Arc::clone(&video_panel);
        video_panel.set_on_pick(move |page_url, format_id, quality_label, title| {
            logutil::log_info(&format!(
                "video_panel pick title='{title}' quality='{quality_label}' url='{page_url}' fmt='{format_id}'"
            ));
            let save_dir = mgr_click.default_save_dir().to_string_lossy().to_string();
            let cookies = panel_for_pick.current_cookies();
            let fname = confirm_popup::sanitize_filename(&title);
            let threads = SettingsStore::load(&mgr_click.db).default_threads.max(1) as i32;
            floats.show_http_catcher(float_ui::HttpCatcherFields {
                url: page_url,
                filename: fname,
                save_dir,
                size: "Video".into(),
                resume_supported: false,
                category: "Video".into(),
                threads,
                cookies,
                referrer: String::new(),
                quality: quality_label,
                source: "Video".into(),
                format_id,
                user_agent: String::new(),
                refresh_task_id: String::new(),
            });
        });
    }
    {
        let panel = Arc::clone(&video_panel);
        let video = Arc::clone(&video_service);
        let rt = tokio_runtime.handle().clone();
        video_panel.set_on_menu_request(move |page_url, cookies| {
            let panel = Arc::clone(&panel);
            let video = Arc::clone(&video);
            rt.spawn(async move {
                let items = match video.list_formats(&page_url, &cookies).await {
                    Ok(formats) if !formats.is_empty() => formats
                        .into_iter()
                        .take(12)
                        .map(|f| video_panel::QualityItem {
                            id: f.id,
                            label: f.label,
                        })
                        .collect(),
                    _ => video_panel::default_qualities(),
                };
                // Prefetch only — menu opens instantly on click with cached items.
                panel.set_cached_formats(&page_url, items);
            });
        });
    }
    let panel_for_ipc = Arc::clone(&video_panel);

    // IPC Request Handler: Opens Download File Info Dialog & Brings window to front!
    let mgr_for_ipc = Arc::clone(&manager);
    let rt_handle_ipc = tokio_runtime.handle().clone();

    let floats_ipc = Arc::clone(&float_ui);
    let main_weak_ipc = main_window.as_weak();
    let on_download_request = Arc::new(move |url: String, filename_hint: String, cookies: String, referrer: String, user_agent: String, format_id: Option<String>, quality_label: Option<String>, source_label: Option<String>| {
        let mgr_ref = Arc::clone(&mgr_for_ipc);
        let floats = Arc::clone(&floats_ipc);

        logutil::log_info(&format!(
            "ipc download_request url='{url}' hint='{filename_hint}' cookies={} ua_len={} fmt={format_id:?}",
            cookies.len(),
            user_agent.len()
        ));

        if url.trim().is_empty() {
            // "Open FastDownloader App" from the extension / second launch:
            // show Main even when it is hidden in the tray.
            let _ = main_weak_ipc.upgrade_in_event_loop(|ui| show_main(&ui));
            return;
        }

        let raw_name = if !filename_hint.trim().is_empty() {
            filename_hint
        } else {
            extract_filename_from_url(&url)
        };
        let filename = confirm_popup::sanitize_filename(&raw_name);

        let category = if format_id.is_some() {
            "Video".into()
        } else {
            categorize_file(&filename)
        };
        let save_dir = {
            let rule_dir = modals::resolve_save_dir(&mgr_ref, "", &url, &category);
            if rule_dir.is_empty() {
                mgr_ref.default_save_dir().to_string_lossy().to_string()
            } else {
                rule_dir
            }
        };
        let default_threads = SettingsStore::load(&mgr_ref.db).default_threads.max(1) as i32;

        let url_probe = crate::drive::normalize_download_url(&url);
        let floats_for_probe = Arc::clone(&floats);
        let skip_probe = format_id.is_some();
        let is_drive = crate::drive::is_google_drive_url(&url);

        // Show dialog immediately
        let url_s = url.clone();
        let fname_s = if filename.trim().is_empty() && is_drive {
            "drive_file.bin".into()
        } else {
            filename.clone()
        };
        let cat_s = category.clone();
        let sdir_s = save_dir.clone();
        let cookies_s = cookies.clone();
        let referrer_s = referrer.clone();
        let quality_s = quality_label.unwrap_or_default();
        let source_s = source_label.unwrap_or_default();
        let format_s = format_id.unwrap_or_default();

        floats.show_http_catcher(float_ui::HttpCatcherFields {
            url: url_s,
            filename: fname_s,
            save_dir: sdir_s,
            size: if skip_probe {
                "Video job".into()
            } else if is_drive {
                "Google Drive".into()
            } else {
                "Checking...".into()
            },
            resume_supported: false,
            category: cat_s,
            threads: default_threads,
            cookies: cookies_s,
            referrer: referrer_s,
            quality: quality_s,
            source: source_s,
            format_id: format_s,
            user_agent,
            refresh_task_id: String::new(),
        });

        if skip_probe {
            return;
        }

        // Background probe to fetch file size (Drive: skip HEAD, size unknown until stream)
        if is_drive {
            return;
        }
        rt_handle_ipc.spawn(async move {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::limited(10))
                .timeout(std::time::Duration::from_secs(10))
                .build();

            if let Ok(c) = client {
                let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/130.0.0.0";
                let req = c
                    .head(&url_probe)
                    .header(reqwest::header::USER_AGENT, ua)
                    .send()
                    .await;

                let mut size_str = "Unknown".to_string();
                let mut resume_supported = false;
                if let Ok(resp) = &req {
                    if let Some(len) = resp.content_length()
                        && len > 0
                    {
                        size_str = format_bytes(len);
                    }
                    if let Some(ar) = resp.headers().get(reqwest::header::ACCEPT_RANGES) {
                        resume_supported = ar
                            .to_str()
                            .map(|s| s.to_ascii_lowercase().starts_with("bytes"))
                            .unwrap_or(false);
                    }
                }
                if !resume_supported {
                    if let Ok(range_resp) = c
                        .get(&url_probe)
                        .header(reqwest::header::USER_AGENT, ua)
                        .header(reqwest::header::RANGE, "bytes=0-0")
                        .send()
                        .await
                    {
                        resume_supported = range_resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
                        if size_str == "Unknown"
                            && let Some(len) = range_resp.content_length()
                            && len > 0
                        {
                            size_str = format_bytes(len);
                        }
                    }
                }

                floats_for_probe.patch_http_catcher_probe(size_str, resume_supported);
            }
        });
    });

    let mgr_ipc_start = Arc::clone(&manager);
    let video_ipc = Arc::clone(&video_service);
    let floats_for_ipc = Arc::clone(&float_ui);
    let floats_for_torrent = Arc::clone(&float_ui);
    let te_for_ipc = Arc::clone(&torrent_engine);
    let mgr_for_torrent_ipc = Arc::clone(&manager);
    let rt_for_torrent_ipc = tokio_runtime.handle().clone();
    tokio_runtime.spawn(async move {
        let on_panel = Arc::new(move |show: bool, x: i32, y: i32, label: String, page_url: String, cookies: String, title: String| {
            if show {
                panel_for_ipc.update(true, x, y, &label, &page_url, &cookies, &title);
            } else {
                panel_for_ipc.hide();
            }
        });
        let floats_grab = floats_for_ipc;
        let on_grab = Arc::new(
            move |page_url: String,
                  cookies: String,
                  user_agent: String,
                  links: Vec<crate::ipc::listener::GrabLinkIpc>| {
                logutil::log_info(&format!(
                    "grab_links page='{page_url}' count={} cookies={}",
                    links.len(),
                    cookies.len()
                ));
                let items: Vec<float_ui::GrabLinkItem> = links
                    .into_iter()
                    .filter(|l| !l.url.trim().is_empty())
                    .map(|l| {
                        let filename = if l.filename.trim().is_empty() {
                            extract_filename_from_url(&l.url)
                        } else {
                            l.filename
                        };
                        let selected = l.selected.unwrap_or(true);
                        float_ui::GrabLinkItem {
                            url: l.url,
                            filename,
                            selected,
                        }
                    })
                    .collect();
                floats_grab.show_grabber(page_url, cookies, user_agent, items);
            },
        );
        let on_new_torrent = Arc::new(move |source: String| {
            logutil::log_info(&format!("ipc new_torrent source='{source}'"));
            open_torrent_catcher(
                Arc::clone(&te_for_ipc),
                Arc::clone(&floats_for_torrent),
                Arc::clone(&mgr_for_torrent_ipc),
                rt_for_torrent_ipc.clone(),
                source,
            );
        });
        start_ipc_server(
            mgr_ipc_start,
            video_ipc,
            on_download_request,
            on_panel,
            on_grab,
            on_new_torrent,
        )
        .await;
    });

    // Settings
    let ui_weak = main_window.as_weak();
    let mgr_for_settings = Arc::clone(&manager);
    main_window.on_toolbar_open_settings(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let s = SettingsStore::load(&mgr_for_settings.db);
            apply_ui_settings(&ui, &s);
            ui.set_settings_tab(0);
            ui.set_show_settings_dialog(true);
        }
    });

    let ui_weak = main_window.as_weak();
    main_window.on_cancel_settings_dialog(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_show_settings_dialog(false);
        }
    });

    let ui_weak = main_window.as_weak();
    let mgr_for_browse_set = Arc::clone(&manager);
    main_window.on_browse_settings_save_dir(move || {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_settings_save_dir(path.to_string_lossy().to_string().into());
            }
            let _ = mgr_for_browse_set;
        }
    });

    let ui_weak = main_window.as_weak();
    let mgr_for_save_set = Arc::clone(&manager);
    main_window.on_save_settings(move || {
        let Some(ui) = ui_weak.upgrade() else { return };
        let mut s = SettingsStore::load(&mgr_for_save_set.db);
        s.theme = if ui.get_settings_theme_dark() { AppTheme::Dark } else { AppTheme::Light };
        s.locale = if ui.get_settings_locale_th() { Locale::Th } else { Locale::En };
        s.default_save_dir = ui.get_settings_save_dir().trim().to_string();
        s.default_threads = ui.get_settings_threads_choice().parse::<u32>().unwrap_or(8).clamp(1, 32);
        s.interception_enabled = ui.get_settings_interception();
        s.video_min_size_kb = ui.get_settings_video_min_kb().max(0) as u32;
        s.max_concurrent_downloads = ui.get_settings_max_concurrent().max(1) as u32;
        s.speed_limit_bps = ui.get_settings_down_limit_kbps().max(0) as u64 * 1024;
        s.upload_limit_bps = ui.get_settings_up_limit_kbps().max(0) as u64 * 1024;
        s.smart_limit_enabled = ui.get_settings_idle_boost();
        s.smart_limit_active_bps = ui.get_settings_active_limit_kbps().max(1) as u64 * 1024;
        s.idle_unlock_secs = ui.get_settings_idle_mins().max(1) as u32 * 60;
        s.yt_dlp_auto_update = ui.get_settings_yt_auto_update();
        s.scheduler_enabled = ui.get_settings_scheduler();
        s.torrent_listen_port = ui.get_settings_torrent_port().clamp(1024, 65535) as u16;
        s.torrent_dht = ui.get_settings_torrent_dht();
        s.torrent_upnp = ui.get_settings_torrent_upnp();
        s.torrent_pex = ui.get_settings_torrent_pex();
        s.torrent_lpd = ui.get_settings_torrent_lpd();
        s.torrent_encryption = ui.get_settings_torrent_encryption().to_string();
        s.torrent_seed_ratio = ui
            .get_settings_seed_ratio_text()
            .trim()
            .replace(',', ".")
            .parse::<f32>()
            .map(|r| r.max(0.0))
            .unwrap_or(s.torrent_seed_ratio);
        s.torrent_seed_mins = ui.get_settings_torrent_seed_mins().max(0) as u32;
        s.torrent_keep_seeding = ui.get_settings_torrent_keep_seeding();
        s.ipc_port = ui.get_settings_ipc_port().clamp(1024, 65535) as u16;
        s.bypass_alt = ui.get_settings_bypass_alt();
        s.force_ctrl_shift = ui.get_settings_force_ctrl_shift();
        s.auto_folder_rules = ui.get_settings_auto_folders().to_string();
        s.chunk_stealing = ui.get_settings_chunk_stealing();
        s.user_agent = ui.get_settings_user_agent().trim().to_string();
        s.proxy = ui.get_settings_proxy().trim().to_string();
        s.site_logins = ui.get_settings_site_logins().to_string();
        if s.show_floating_widget != ui.get_settings_show_widget() {
            s.show_floating_widget = ui.get_settings_show_widget();
            if let Some(f) = float_ui::get() {
                f.set_widget_visible(s.show_floating_widget);
            }
            tray_util::set_widget_checked(s.show_floating_widget);
        }
        let file_types = ui.get_settings_file_types();
        let ft = file_types.to_string();
        s.file_types = if ft.trim().is_empty() {
            crate::settings::DEFAULT_FILE_TYPES.to_string()
        } else {
            ft
        };
        let _ = SettingsStore::save(&mgr_for_save_set.db, &s);
        if !s.default_save_dir.trim().is_empty() {
            mgr_for_save_set.set_default_save_dir(std::path::PathBuf::from(&s.default_save_dir));
        }
        mgr_for_save_set.apply_limits(
            s.max_concurrent_downloads,
            s.speed_limit_bps,
            s.scheduler_enabled,
        );
        mgr_for_save_set.pump_queue();
        apply_net_config(&s);
        apply_ui_settings(&ui, &s);
        ui.set_show_settings_dialog(false);
    });

    let ui_weak = main_window.as_weak();
    let mgr_yt = Arc::clone(&manager);
    let video_yt = Arc::clone(&video_service);
    let rt_yt = tokio_runtime.handle().clone();
    main_window.on_check_yt_dlp_now(move || {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_settings_yt_status(i18n::t(Locale::En, "yt_dlp_updating").into());
        }
        let ui_w = ui_weak.clone();
        let db = Arc::clone(&mgr_yt.db);
        let busy = Arc::clone(&video_yt.busy);
        rt_yt.spawn(async move {
            let mut s = SettingsStore::load(&db);
            let outcome = crate::video::updater::check_and_update_forced(&s, &busy).await;
            let status = match &outcome {
                crate::video::updater::UpdateOutcome::Updated { version } => {
                    s.yt_dlp_version = version.clone();
                    s.yt_dlp_last_update_status = format!("Updated to {version}");
                    s.yt_dlp_last_check_at = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
                    let _ = SettingsStore::save(&db, &s);
                    s.yt_dlp_last_update_status.clone()
                }
                crate::video::updater::UpdateOutcome::UpToDate => {
                    s.yt_dlp_last_update_status = "Already up to date".into();
                    s.yt_dlp_last_check_at = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
                    let _ = SettingsStore::save(&db, &s);
                    s.yt_dlp_last_update_status.clone()
                }
                crate::video::updater::UpdateOutcome::DeferredBusy => "Deferred — download in progress".into(),
                crate::video::updater::UpdateOutcome::SkippedDisabled => "Auto-update is disabled".into(),
                crate::video::updater::UpdateOutcome::Failed(e) => format!("Update failed: {e}"),
            };
            let ver = s.yt_dlp_version.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_w.upgrade() {
                    ui.set_settings_yt_status(status.into());
                    ui.set_settings_yt_version(ver.into());
                }
            });
        });
    });

    // Background yt-dlp auto-update loop
    {
        let db = Arc::clone(&manager.db);
        let busy = Arc::clone(&video_service.busy);
        tokio_runtime.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
            loop {
                let mut s = SettingsStore::load(&db);
                let outcome = crate::video::updater::check_and_update(&s, &busy).await;
                match outcome {
                    crate::video::updater::UpdateOutcome::Updated { version } => {
                        s.yt_dlp_version = version.clone();
                        s.yt_dlp_last_update_status = format!("Updated to {version}");
                        s.yt_dlp_last_check_at =
                            chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
                        let _ = SettingsStore::save(&db, &s);
                    }
                    crate::video::updater::UpdateOutcome::UpToDate => {
                        s.yt_dlp_last_check_at =
                            chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
                        s.yt_dlp_last_update_status = "Up to date".into();
                        let _ = SettingsStore::save(&db, &s);
                    }
                    _ => {}
                }
                tokio::time::sleep(std::time::Duration::from_secs(24 * 3600)).await;
            }
        });
    }

    // Toolbar Add URL — floating info window (does not raise the main list).
    let mgr_for_add = Arc::clone(&manager);
    let floats_add = Arc::clone(&float_ui);
    main_window.on_toolbar_add_url(move || {
        let threads = SettingsStore::load(&mgr_for_add.db).default_threads.max(1) as i32;
        floats_add.show_http_catcher(float_ui::HttpCatcherFields {
            url: String::new(),
            filename: String::new(),
            save_dir: mgr_for_add.default_save_dir().to_string_lossy().to_string(),
            size: "Unknown".into(),
            resume_supported: false,
            category: "General".into(),
            threads,
            cookies: String::new(),
            referrer: String::new(),
            quality: String::new(),
            source: String::new(),
            format_id: String::new(),
            user_agent: String::new(),
            refresh_task_id: String::new(),
        });
    });

    // Toolbar Add Torrent (.torrent file, or magnet from clipboard).
    {
        let te = Arc::clone(&torrent_engine);
        let floats = Arc::clone(&float_ui);
        let mgr = Arc::clone(&manager);
        let rt = tokio_runtime.handle().clone();
        main_window.on_toolbar_add_torrent(move || {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Torrent", &["torrent"])
                .set_title("Open .torrent (Cancel = use clipboard magnet)")
                .pick_file()
            {
                open_torrent_catcher(
                    Arc::clone(&te),
                    Arc::clone(&floats),
                    Arc::clone(&mgr),
                    rt.clone(),
                    path.to_string_lossy().to_string(),
                );
                return;
            }
            if let Some(clip) = get_clipboard_text() {
                let t = clip.trim().to_string();
                if t.starts_with("magnet:")
                    || t.to_lowercase().ends_with(".torrent")
                    || t.to_lowercase().contains(".torrent?")
                {
                    open_torrent_catcher(
                        Arc::clone(&te),
                        Arc::clone(&floats),
                        Arc::clone(&mgr),
                        rt.clone(),
                        t,
                    );
                }
            }
        });
    }

    // Torrent catcher Start / Later
    {
        let te = Arc::clone(&torrent_engine);
        let mgr = Arc::clone(&manager);
        let rt = tokio_runtime.handle().clone();
        float_ui.set_on_torrent_confirm(Arc::new(move |source, save_dir, name, only_files, paused, sequential| {
            let te = Arc::clone(&te);
            let mgr = Arc::clone(&mgr);
            rt.spawn(async move {
                let eng = te.lock().unwrap().clone();
                let Some(eng) = eng else {
                    logutil::log_info("torrent confirm: engine missing");
                    return;
                };
                let only = if only_files.is_empty() {
                    None
                } else {
                    Some(only_files)
                };
                match eng
                    .start_download(
                        &source,
                        std::path::Path::new(&save_dir),
                        Some(&name),
                        only,
                        paused,
                    )
                    .await
                {
                    Ok((id, out_dir)) => {
                        eng.set_sequential(id, sequential);
                        let _ = mgr.db.start_torrent_row(
                            &format!("torrent:{id}"),
                            "",
                            &source,
                            if name.trim().is_empty() { &source } else { &name },
                            &out_dir.to_string_lossy(),
                            if paused { "Paused" } else { "Downloading" },
                            &chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                        );
                        logutil::log_info(&format!(
                            "torrent started id={id} paused={paused} sequential={sequential}"
                        ));
                    }
                    Err(e) => logutil::log_info(&format!("torrent start failed: {e:#}")),
                }
            });
        }));
    }

    // Start Download Now (from Info Dialog)
    let ui_weak = main_window.as_weak();
    let mgr_for_start = Arc::clone(&manager);
    let video_for_start = Arc::clone(&video_service);
    let rt_handle = tokio_runtime.handle().clone();
    let floats_for_start = Arc::clone(&float_ui);
    let start_download = Arc::new(move |url: String, filename: String, save_dir: String, category: String, threads: i32, cookies: String, referrer: String| {
        let url_s = url;
        let fname_s = confirm_popup::sanitize_grab_filename(&filename);
        let sdir_s = save_dir.to_string();
        let cat_s = category.to_string();
        let th = threads as usize;
        let cookies_s = cookies.to_string();
        let referrer_s = referrer.to_string();
        let user_agent = floats_for_start.pending_ua();
        let mgr = Arc::clone(&mgr_for_start);
        let video = Arc::clone(&video_for_start);
        let ui_w = ui_weak.clone();

        let (format_id, quality_label) = floats_for_start.pending_format();

        logutil::log_info(&format!(
            "on_start_download_now url='{url_s}' file='{fname_s}' fmt='{format_id}' cat='{cat_s}'"
        ));

        // Expired-link refresh: keep the task, swap its URL, resume (Master Spec §6 / §8).
        if let Some(task_id) = floats_for_start.take_pending_refresh() {
            let Some(task) = mgr.replace_task_url(&task_id, &url_s, cookies_s, referrer_s) else {
                logutil::log_info(&format!("refresh: task {task_id} vanished"));
                return;
            };
            let floats = Arc::clone(&floats_for_start);
            rt_handle.spawn(async move {
                mgr.resume_download(&task.id).await;
                floats.open_progress(float_ui::ProgressSnap {
                    id: task.id.clone(),
                    filename: task.filename.clone(),
                    status: "Connecting...".into(),
                    percent: 0.0,
                    speed: String::new(),
                    detail: String::new(),
                    path: task.save_path.to_string_lossy().to_string(),
                    done: false,
                    paused: false,
                    connections: Vec::new(),
                    ..Default::default()
                });
            });
            return;
        }

        rt_handle.spawn(async move {
            if !format_id.trim().is_empty() {
                let out_dir = if sdir_s.trim().is_empty() {
                    mgr.default_save_dir()
                } else {
                    std::path::PathBuf::from(&sdir_s)
                };
                let hint_name = fname_s.clone();
                let locale = SettingsStore::load(&mgr.db).locale;
                // Respect concurrent download limit before starting yt-dlp.
                loop {
                    let max = mgr.max_concurrent.load(Ordering::Relaxed) as usize;
                    if mgr.active_download_count() < max {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                // Track in manager so Merging/speed show in the list (yt-dlp path, not HTTP chunks).
                let task = mgr
                    .add_download(
                        url_s.clone(),
                        hint_name.clone(),
                        out_dir.to_string_lossy().to_string(),
                        1,
                        cookies_s.clone(),
                        referrer_s.clone(),
                        user_agent.clone(),
                        if cat_s.trim().is_empty() {
                            "Video".into()
                        } else {
                            cat_s.clone()
                        },
                        false,
                    )
                    .await;
                {
                    task.external_progress.store(true, Ordering::Relaxed);
                    *task.status.lock().unwrap() = DownloadStatus::Connecting;
                    let _ = mgr.db.update_status(&task.id, "Connecting");
                }
                let tid = task.id.clone();
                let out_dir_ui = out_dir.to_string_lossy().to_string();
                let connecting = i18n::t(locale, "connecting").to_string();
                if let Some(floats) = float_ui::get() {
                    floats.open_progress(float_ui::ProgressSnap {
                        id: tid.clone(),
                        filename: hint_name.clone(),
                        status: connecting.clone(),
                        percent: 0.0,
                        speed: String::new(),
                        detail: String::new(),
                        path: out_dir_ui.clone(),
                        done: false,
                        paused: false,
                        connections: Vec::new(),
                        ..Default::default()
                    });
                }

                run_video_task(mgr, video, task, format_id, cookies_s, quality_label).await;
                return;
            }

            let task = mgr.add_download(url_s, fname_s, sdir_s, th, cookies_s, referrer_s, user_agent.clone(), cat_s, true).await;

            let tid = task.id.clone();
            let tfname = task.filename.clone();
            let tpath = task.save_path.to_string_lossy().to_string();
            if let Some(floats) = float_ui::get() {
                floats.open_progress(float_ui::ProgressSnap {
                    id: tid,
                    filename: tfname,
                    status: "Connecting...".into(),
                    percent: 0.0,
                    speed: String::new(),
                    detail: String::new(),
                    path: tpath,
                    done: false,
                    paused: false,
                    connections: Vec::new(),
                    ..Default::default()
                });
            }
            let _ = ui_w;
        });
    });
    float_ui.set_on_start(start_download);

    // Grabber → one group window + shared destination folder (no per-file popups).
    {
        let mgr = Arc::clone(&manager);
        let rt = tokio_runtime.handle().clone();
        let floats = Arc::clone(&float_ui);
        float_ui.set_on_grab_start(Arc::new(
            move |selected, cookies, referrer, user_agent, save_dir| {
                logutil::log_info(&format!(
                    "grabber group start count={} dir='{save_dir}' cookies={}",
                    selected.len(),
                    cookies.len()
                ));
                let mgr = Arc::clone(&mgr);
                let floats = Arc::clone(&floats);
                let threads = SettingsStore::load(&mgr.db).default_threads.max(1) as usize;
                rt.spawn(async move {
                    let mut placeholders: Vec<(String, String)> = Vec::new();
                    let mut used_names = std::collections::HashSet::new();
                    for (url, filename) in selected {
                        let mut fname = confirm_popup::sanitize_grab_filename(&filename);
                        if !used_names.insert(fname.clone()) {
                            let (stem, ext) = match fname.rsplit_once('.') {
                                Some((s, e)) if !e.is_empty() && e.len() <= 8 => {
                                    (s.to_string(), format!(".{e}"))
                                }
                                _ => (fname.clone(), String::new()),
                            };
                            let mut n = 2u32;
                            loop {
                                let candidate = format!("{stem}_{n}{ext}");
                                if used_names.insert(candidate.clone()) {
                                    fname = candidate;
                                    break;
                                }
                                n += 1;
                            }
                        }
                        let cat = categorize_file(&fname);
                        let task = mgr
                            .add_download(
                                url,
                                fname.clone(),
                                save_dir.clone(),
                                threads,
                                cookies.clone(),
                                referrer.clone(),
                                user_agent.clone(),
                                cat,
                                true,
                            )
                            .await;
                        placeholders.push((task.id.clone(), task.filename.clone()));
                    }
                    floats.start_group_ui(save_dir, placeholders);
                });
            },
        ));
    }

    {
        let mgr_later = Arc::clone(&manager);
        let rt_later = tokio_runtime.handle().clone();
        let floats_later = Arc::clone(&float_ui);
        float_ui.set_on_later(Arc::new(move |url, filename, save_dir, category, threads, cookies, referrer| {
            let mgr = Arc::clone(&mgr_later);
            if let Some(task_id) = floats_later.take_pending_refresh() {
                // Refresh link but keep it queued for later.
                let _ = mgr.replace_task_url(&task_id, &url, cookies, referrer);
                return;
            }
            let (format_id, _) = floats_later.pending_format();
            let filename = confirm_popup::sanitize_grab_filename(&filename);
            let th = threads as usize;
            rt_later.spawn(async move {
                let task = mgr
                    .add_download(url, filename, save_dir, th, cookies, referrer, String::new(), category, false)
                    .await;
                if !format_id.trim().is_empty() {
                    *task.video_format.lock().unwrap() = format_id;
                    task.external_progress.store(true, Ordering::Relaxed);
                }
            });
        }));
    }

    // Sidebar filter selection
    let ui_weak = main_window.as_weak();
    main_window.on_select_protocol(move |protocol| {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_protocol_filter(protocol);
            ui.set_selected_category("All".into());
            ui.set_selected_index(-1);
        }
    });

    let ui_weak = main_window.as_weak();
    main_window.on_select_status(move |status| {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_status_filter(status);
            ui.set_selected_index(-1);
        }
    });

    let ui_weak = main_window.as_weak();
    main_window.on_select_category(move |cat| {
        if let Some(ui) = ui_weak.upgrade() {
            ui.set_selected_category(cat);
            ui.set_selected_index(-1);
        }
    });

    // Main list: multi-select, right-click menu, Properties, delete, Clean.
    let list_ctx = list_actions::ListCtx::new(
        &main_window,
        Arc::clone(&manager),
        Arc::clone(&torrent_engine),
        tokio_runtime.handle().clone(),
        Rc::clone(&downloads_model),
    );
    list_actions::wire(&main_window, &list_ctx);
    {
        let ctx = Rc::clone(&list_ctx);
        main_window.on_toolbar_resume(move || ctx.run("resume", ctx.current_targets()));
        let ctx = Rc::clone(&list_ctx);
        main_window.on_toolbar_pause(move || ctx.run("pause", ctx.current_targets()));
        let ctx = Rc::clone(&list_ctx);
        main_window.on_toolbar_stop(move || ctx.run("pause", ctx.current_targets()));
        let ctx = Rc::clone(&list_ctx);
        main_window.on_toolbar_delete(move || ctx.run("delete", ctx.current_targets()));
    }
    {
        let names: Vec<slint::SharedString> = SettingsStore::load(&manager.db)
            .scheduler_queues
            .iter()
            .map(|q| q.name.clone().into())
            .collect();
        main_window.set_queue_names(ModelRc::new(VecModel::from(names)));
    }
    // Status-bar limiter toggle: switches Automatic Idle Boost on/off (persisted).
    {
        let mgr = Arc::clone(&manager);
        let ui_weak = main_window.as_weak();
        main_window.on_cycle_speed_limit(move || {
            let mut s = SettingsStore::load(&mgr.db);
            s.smart_limit_enabled = !s.smart_limit_enabled;
            let _ = SettingsStore::save(&mgr.db, &s);
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_settings_idle_boost(s.smart_limit_enabled);
                ui.set_active_status_text(
                    if s.smart_limit_enabled { "Smart speed limiter on" } else { "Smart speed limiter off" }.into(),
                );
            }
        });
    }

    // Power modals (Master Spec §6)
    modals::wire_batch(
        &main_window,
        Arc::clone(&manager),
        Arc::clone(&torrent_engine),
        tokio_runtime.handle().clone(),
    );
    modals::wire_grabber_modal(&main_window, tokio_runtime.handle().clone());
    let scheduler_rt: modals::SchedulerShared = Arc::new(std::sync::Mutex::new(modals::SchedulerRuntime::default()));
    modals::wire_scheduler(&main_window, Arc::clone(&manager), Arc::clone(&scheduler_rt));

    // Toolbar Stop All
    let mgr_for_stopall = Arc::clone(&manager);
    let te_for_stopall = Arc::clone(&torrent_engine);
    let rt_handle = tokio_runtime.handle().clone();
    main_window.on_toolbar_stop_all(move || {
        let mgr = Arc::clone(&mgr_for_stopall);
        let te = Arc::clone(&te_for_stopall);
        rt_handle.spawn(async move {
            mgr.stop_all().await;
            let eng = te.lock().unwrap().clone();
            if let Some(eng) = eng {
                let ids: Vec<usize> = eng.list_with_stats().into_iter().map(|t| t.id).collect();
                for id in ids {
                    let _ = eng.pause(id).await;
                }
            }
        });
    });

    // Context-aware inspector callbacks
    {
        let ui_weak = main_window.as_weak();
        main_window.on_close_inspector(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_selected_index(-1);
            }
        });
    }
    {
        let ui_weak = main_window.as_weak();
        let mgr = Arc::clone(&manager);
        main_window.on_refresh_expired_link(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(item) = ui.get_downloads().row_data(ui.get_selected_index() as usize) else {
                return;
            };
            if item.protocol != ProtocolType::Http {
                return;
            }
            if let Some(floats) = float_ui::get() {
                floats.show_http_catcher(float_ui::HttpCatcherFields {
                    url: item.url_or_magnet.to_string(),
                    filename: item.name.to_string(),
                    save_dir: std::path::Path::new(item.save_path.as_str())
                        .parent()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|| mgr.default_save_dir().to_string_lossy().to_string()),
                    size: item.size_text.to_string(),
                    resume_supported: item.resume_supported,
                    category: file_category_text(item.category).into(),
                    threads: SettingsStore::load(&mgr.db).default_threads.max(1) as i32,
                    cookies: String::new(),
                    referrer: String::new(),
                    quality: String::new(),
                    source: "Refresh expired link — paste the new address".into(),
                    format_id: String::new(),
                    user_agent: String::new(),
                    refresh_task_id: item.id.to_string(),
                });
            }
        });
    }
    {
        let ui_weak = main_window.as_weak();
        let te = Arc::clone(&torrent_engine);
        let rt = tokio_runtime.handle().clone();
        let files_model = Rc::clone(&inspector_files_model);
        main_window.on_torrent_toggle_file(move |file_idx, checked| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let sel = ui.get_selected_index() as usize;
            let downloads = ui.get_downloads();
            let Some(item) = downloads.row_data(sel) else { return };
            let Some(tid) = parse_torrent_list_id(&item.id) else { return };

            let mut only: Vec<usize> = Vec::new();
            for i in 0..files_model.row_count() {
                if let Some(mut row) = files_model.row_data(i) {
                    if row.index == file_idx {
                        row.selected = checked;
                    }
                    if row.selected {
                        only.push(row.index as usize);
                    }
                    files_model.set_row_data(i, row);
                }
            }
            let te = Arc::clone(&te);
            rt.spawn(async move {
                let eng = te.lock().unwrap().clone();
                if let Some(eng) = eng {
                    let _ = eng.update_only_files(tid, &only).await;
                }
            });
        });
    }
    // Preview media: wired in list_actions::wire (the old stub here only logged
    // and, registered later, overrode it).
    {
        let ui_weak = main_window.as_weak();
        let mgr = Arc::clone(&manager);
        let rt = tokio_runtime.handle().clone();
        main_window.on_torrent_add_webseed(move |url| {
            let url = url.to_string().trim().to_string();
            if url.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else { return };
            let sel = ui.get_selected_index() as usize;
            let downloads = ui.get_downloads();
            let save_dir = downloads
                .row_data(sel)
                .map(|i| i.save_path.to_string())
                .unwrap_or_else(|| mgr.default_save_dir().to_string_lossy().to_string());
            let filename = extract_filename_from_url(&url);
            let threads = SettingsStore::load(&mgr.db).default_threads.max(1) as usize;
            let mgr = Arc::clone(&mgr);
            ui.set_detail_webseed_url("".into());
            rt.spawn(async move {
                mgr.add_download(
                    url,
                    filename,
                    save_dir,
                    threads,
                    String::new(),
                    String::new(),
                    String::new(),
                    "General".into(),
                    true,
                )
                .await;
            });
        });
    }

    // Toolbar Clean Done
    let mgr_for_clean = Arc::clone(&manager);
    let rt_handle = tokio_runtime.handle().clone();
    main_window.on_toolbar_delete_completed(move || {
        let mgr = Arc::clone(&mgr_for_clean);
        rt_handle.spawn(async move {
            mgr.remove_completed().await;
        });
    });

    // Toolbar Open Folder
    let ui_weak = main_window.as_weak();
    let mgr_for_fold = Arc::clone(&manager);
    main_window.on_toolbar_open_folder(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let idx = ui.get_selected_index() as usize;
            let downloads = ui.get_downloads();
            if idx < downloads.row_count()
                && let Some(item) = downloads.row_data(idx) {
                    let path = std::path::PathBuf::from(item.save_path.as_str());
                    open_file_in_explorer(&path);
                    return;
                }
        }
        let _ = open::that(mgr_for_fold.default_save_dir());
    });

    // Search filter (applied in UI timer via property)
    let ui_weak = main_window.as_weak();
    main_window.on_filter_changed(move |_q| {
        let _ = ui_weak.upgrade();
    });

    let ui_weak = main_window.as_weak();
    let mgr_for_copy = Arc::clone(&manager);
    main_window.on_copy_selected_url(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let idx = ui.get_selected_index() as usize;
            let downloads = ui.get_downloads();
            if idx < downloads.row_count()
                && let Some(item) = downloads.row_data(idx)
            {
                let url = item.url_or_magnet.to_string();
                let _ = mgr_for_copy;
                #[cfg(windows)]
                {
                    let _ = set_clipboard_text(&url);
                }
                ui.set_active_status_text(format!("Copied URL ({})", url.chars().take(48).collect::<String>()).into());
            }
        }
    });

    let ui_weak = main_window.as_weak();
    main_window.on_show_selected_progress(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let idx = ui.get_selected_index() as usize;
            let downloads = ui.get_downloads();
            if idx < downloads.row_count()
                && let Some(item) = downloads.row_data(idx)
            {
                if let Some(floats) = float_ui::get() {
                    floats.open_progress(float_ui::ProgressSnap {
                        id: item.id.to_string(),
                        filename: item.name.to_string(),
                        status: task_status_text(item.status).into(),
                        percent: item.progress,
                        speed: item.down_speed.to_string(),
                        detail: item.downloaded_text.to_string(),
                        path: item.save_path.to_string(),
                        done: item.status == TaskStatus::Completed,
                        paused: item.status == TaskStatus::Paused,
                        connections: Vec::new(),
                        ..Default::default()
                    });
                }
            }
        }
    });

    let ui_weak = main_window.as_weak();
    main_window.on_open_selected_folder(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let idx = ui.get_selected_index() as usize;
            let downloads = ui.get_downloads();
            if idx < downloads.row_count()
                && let Some(item) = downloads.row_data(idx)
            {
                open_file_in_explorer(std::path::Path::new(item.save_path.as_str()));
            }
        }
    });

    let ui_weak = main_window.as_weak();
    let mgr_for_redl = Arc::clone(&manager);
    main_window.on_redownload_selected(move || {
        if let Some(ui) = ui_weak.upgrade() {
            let idx = ui.get_selected_index() as usize;
            let downloads = ui.get_downloads();
            if idx < downloads.row_count()
                && let Some(item) = downloads.row_data(idx)
            {
                if let Some(floats) = float_ui::get() {
                    let threads = SettingsStore::load(&mgr_for_redl.db).default_threads.max(1) as i32;
                    floats.show_http_catcher(float_ui::HttpCatcherFields {
                        url: item.url_or_magnet.to_string(),
                        filename: item.name.to_string(),
                        save_dir: std::path::Path::new(item.save_path.as_str())
                            .parent()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        size: item.size_text.to_string(),
                        resume_supported: item.resume_supported,
                        category: file_category_text(item.category).into(),
                        threads,
                        cookies: String::new(),
                        referrer: String::new(),
                        quality: String::new(),
                        source: String::new(),
                        format_id: String::new(),
                        user_agent: String::new(),
                        refresh_task_id: String::new(),
                    });
                }
            }
        }
    });

    // Double-click: open finished file / show progress (HTTP and torrents alike).
    {
        let ctx = Rc::clone(&list_ctx);
        main_window.on_open_selected_file(move |id| ctx.run("open", vec![id.to_string()]));
    }

    // Floating progress/completion controls
    let mgr_for_p_pause = Arc::clone(&manager);
    let rt_handle = tokio_runtime.handle().clone();
    {
        let mgr = Arc::clone(&mgr_for_p_pause);
        let te = Arc::clone(&torrent_engine);
        let rt = rt_handle.clone();
        float_ui.set_on_pause(Arc::new(move |id| {
            let mgr = Arc::clone(&mgr);
            let te = Arc::clone(&te);
            let rt = rt.clone();
            rt.spawn(async move {
                if let Some(tid) = parse_torrent_list_id(&id) {
                    let eng = { te.lock().unwrap().clone() };
                    if let Some(eng) = eng {
                        let paused = eng
                            .list_with_stats()
                            .iter()
                            .find(|t| t.id == tid)
                            .map(|t| t.status == "Paused")
                            .unwrap_or(false);
                        if paused {
                            let _ = eng.resume(tid).await;
                        } else {
                            let _ = eng.pause(tid).await;
                        }
                    }
                    return;
                }
                let is_paused = {
                    let tasks = mgr.tasks.lock().unwrap();
                    tasks
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| *t.status.lock().unwrap() == DownloadStatus::Paused)
                        .unwrap_or(false)
                };
                if is_paused {
                    mgr.resume_download(&id).await;
                } else {
                    mgr.pause_download(&id).await;
                }
            });
        }));
        let mgr = Arc::clone(&mgr_for_p_pause);
        let te = Arc::clone(&torrent_engine);
        let rt = rt_handle.clone();
        {
            // Progress window › Speed Limiter (this download only).
            let mgr = Arc::clone(&mgr_for_p_pause);
            float_ui.set_on_limit(Arc::new(move |id, bps| {
                if let Some(t) = mgr.tasks.lock().unwrap().iter().find(|t| t.id == id) {
                    t.own_limit.bps.store(bps, Ordering::Relaxed);
                    logutil::log_info(&format!("per-download limit id={id} bps={bps}"));
                }
            }));
        }
        float_ui.set_on_cancel(Arc::new(move |id| {
            let mgr = Arc::clone(&mgr);
            let te = Arc::clone(&te);
            rt.spawn(async move {
                if let Some(tid) = parse_torrent_list_id(&id) {
                    let eng = { te.lock().unwrap().clone() };
                    if let Some(eng) = eng {
                        let _ = eng.pause(tid).await;
                    }
                    return;
                }
                mgr.pause_download(&id).await;
            });
        }));
        let mgr = Arc::clone(&manager);
        let te = Arc::clone(&torrent_engine);
        float_ui.set_on_open(Arc::new(move |id| {
            if let Some(tid) = parse_torrent_list_id(&id) {
                if let Some(eng) = te.lock().unwrap().clone()
                    && let Some(t) = eng.list_with_stats().into_iter().find(|t| t.id == tid)
                {
                    let _ = open::that(std::path::Path::new(&t.save_dir).join(&t.name));
                }
                return;
            }
            let tasks = mgr.tasks.lock().unwrap();
            if let Some(task) = tasks.iter().find(|t| t.id == id) {
                let _ = open::that(task.file_path());
            }
        }));
        let mgr = Arc::clone(&manager);
        let te = Arc::clone(&torrent_engine);
        float_ui.set_on_open_folder(Arc::new(move |id| {
            if let Some(tid) = parse_torrent_list_id(&id) {
                if let Some(eng) = te.lock().unwrap().clone()
                    && let Some(t) = eng.list_with_stats().into_iter().find(|t| t.id == tid)
                {
                    let _ = open::that(&t.save_dir);
                }
                return;
            }
            let tasks = mgr.tasks.lock().unwrap();
            if let Some(task) = tasks.iter().find(|t| t.id == id) {
                open_file_in_explorer(&task.file_path());
            }
        }));
        let te = Arc::clone(&torrent_engine);
        let rt = rt_handle;
        float_ui.set_on_stop_seeding(Arc::new(move |id| {
            let te = Arc::clone(&te);
            rt.spawn(async move {
                if let Some(tid) = parse_torrent_list_id(&id) {
                    let eng = { te.lock().unwrap().clone() };
                    if let Some(eng) = eng {
                        let _ = eng.pause(tid).await;
                    }
                }
            });
        }));
    }
    // High-precision UI Refresh & SQLite Synchronization Timer (150ms)
    let ui_weak = main_window.as_weak();
    let mgr_timer = Arc::clone(&manager);
    let te_timer = Arc::clone(&torrent_engine);
    let rt_timer = tokio_runtime.handle().clone();
    let downloads_model_timer = Rc::clone(&downloads_model);
    let inspector_chunks_timer = Rc::clone(&inspector_chunks_model);
    let inspector_files_timer = Rc::clone(&inspector_files_model);
    let inspector_peers_timer = Rc::clone(&inspector_peers_model);
    let inspector_trackers_timer = Rc::clone(&inspector_trackers_model);
    let mut last_bytes: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    let mut last_instant = std::time::Instant::now();
    let mut torrent_finished_at: std::collections::HashMap<usize, std::time::Instant> =
        std::collections::HashMap::new();
    let mut sync_counter = 0;
    let mut sched_counter = 0;
    // Torrent list ids → first-added time (from the DB, cached).
    let mut torrent_added: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    // Finished torrents dropped from the session (files released) — DB rows, cached.
    let mut done_torrents: Vec<db::DoneTorrent> = manager.db.done_torrents();
    let releasing: Arc<std::sync::Mutex<std::collections::HashSet<usize>>> = Arc::default();
    let scheduler_rt_timer = Arc::clone(&scheduler_rt);
    let mut applied_p2p_limits: Option<(u64, u64)> = None;
    let mut chunk_rates = ui_map::RateTracker::default();
    let mut peer_rates = ui_map::RateTracker::default();
    let mut torrent_poll_warned = false;
    let timer_list = Rc::clone(&list_ctx);
    let mut settings_cache = (std::time::Instant::now(), SettingsStore::load(&manager.db));

    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(150),
        move || {
            let ui = match ui_weak.upgrade() {
                Some(u) => u,
                None => return,
            };
            watchdog::beat(1);
            {
                let size = ui.window().size();
                let logical_w = size.width as f32 / ui.window().scale_factor().max(0.5);
                let want = logical_w >= 1280.0;
                if ui.get_list_wide() != want {
                    ui.set_list_wide(want);
                }
            }

            // Keep queue moving when slots free; retry errors periodically.
            sync_counter += 1;
            if sync_counter % 10 == 0 {
                mgr_timer.pump_queue();
            }
            sched_counter += 1;
            if sched_counter >= 200 {
                // ~30s at 150ms tick
                sched_counter = 0;
                mgr_timer.scheduler_tick();
            }
            modals::scheduler_runner_tick(&ui, &mgr_timer, &scheduler_rt_timer);

            let current_category = ui.get_selected_category().to_string();
            let protocol_filter = ui.get_protocol_filter().to_string();
            let status_filter = ui.get_status_filter().to_string();
            let tasks_guard = mgr_timer.tasks.lock().unwrap();
            let tick_now = std::time::Instant::now();
            let mut alive_chunks: std::collections::HashSet<String> = std::collections::HashSet::new();

            let mut items: Vec<DownloadTaskItem> = Vec::new();
            let mut popup_snaps: Vec<float_ui::ProgressSnap> = Vec::new();
            let mut _current_total_downloaded = 0u64;

            let mut count_all = 0;
            let mut count_unf = 0;
            let mut count_fin = 0;
            let mut count_cmp = 0;
            let mut count_prg = 0;
            let mut count_vid = 0;
            let mut count_mus = 0;
            let mut count_doc = 0;
            let mut count_downloading = 0;
            let mut count_seeding = 0;

            // Settings are re-read at most once per second (each load is ~40 SQLite reads).
            if settings_cache.0.elapsed() >= std::time::Duration::from_secs(1) {
                settings_cache = (std::time::Instant::now(), SettingsStore::load(&mgr_timer.db));
            }
            let settings_now = settings_cache.1.clone();
            let locale = settings_now.locale;
            let filter_q = ui.get_filter_query().to_string().to_lowercase();

            for task in tasks_guard.iter() {
                count_all += 1;
                let downloaded = task.downloaded_bytes.load(Ordering::Relaxed);
                _current_total_downloaded += downloaded;
                let total = task.total_size.load(Ordering::Relaxed);

                let status = {
                    let st = task.status.lock().unwrap();
                    st.clone()
                };

                let is_completed = status == DownloadStatus::Completed;
                if matches!(status, DownloadStatus::Downloading | DownloadStatus::Merging) {
                    count_downloading += 1;
                }
                if is_completed {
                    count_fin += 1;
                } else {
                    count_unf += 1;
                }

                match task.category.as_str() {
                    "Compressed" => count_cmp += 1,
                    "Programs" => count_prg += 1,
                    "Video" => count_vid += 1,
                    "Music" => count_mus += 1,
                    "Documents" => count_doc += 1,
                    _ => {}
                }

                // Category + search filter
                let matches_category = match current_category.as_str() {
                    "All" => true,
                    "Unfinished" => !is_completed,
                    "Finished" => is_completed,
                    cat => task.category == cat,
                };
                let matches_search = filter_q.is_empty()
                    || task.filename.to_lowercase().contains(&filter_q)
                    || task.url.to_lowercase().contains(&filter_q);
                let matches_protocol = protocol_filter != "torrent";
                let matches_status = match status_filter.as_str() {
                    "downloading" => matches!(
                        status,
                        DownloadStatus::Connecting
                            | DownloadStatus::Downloading
                            | DownloadStatus::Merging
                    ),
                    "completed" => is_completed,
                    "seeding" => false,
                    _ => true,
                };
                let matches_filter =
                    matches_category && matches_search && matches_protocol && matches_status;

                let speed = task.current_speed.load(Ordering::Relaxed);
                let progress = if total > 0 {
                    (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                } else if is_completed {
                    1.0
                } else {
                    task.progress_bps.load(Ordering::Relaxed) as f32 / 10_000.0
                };

                let show_speed = matches!(
                    status,
                    DownloadStatus::Downloading | DownloadStatus::Merging
                );
                let status_label = status_ui_label(locale, &status);

                let mapped = ui_map::map_http_task(task);
                let snap_size = if total > 0 { format_bytes(total) } else { String::new() };
                let snap_downloaded = if total > 0 {
                    format!("{} ({:.1}%)", format_bytes(downloaded), progress * 100.0)
                } else {
                    format_bytes(downloaded)
                };
                let snap_eta = mapped.eta.to_string();
                let snap_resume = if task.external_progress.load(Ordering::Relaxed) {
                    String::new()
                } else if mapped.resume_supported {
                    "Yes".into()
                } else if total > 0 || downloaded > 0 {
                    "No".into()
                } else {
                    String::new()
                };
                if matches_filter {
                    items.push(mapped);
                }

                popup_snaps.push(float_ui::ProgressSnap {
                    limit_bps: task.own_limit.bps.load(Ordering::Relaxed),
                    size: snap_size,
                    downloaded: snap_downloaded,
                    eta: snap_eta,
                    resume: snap_resume,
                    id: task.id.clone(),
                    filename: task.filename.clone(),
                    status: status_label.clone(),
                    percent: progress,
                    speed: if show_speed { format_speed(speed) } else { String::new() },
                    detail: format!(
                        "{} / {}",
                        format_bytes(downloaded),
                        if total > 0 { format_bytes(total) } else { "…".into() }
                    ),
                    path: task.file_path().to_string_lossy().to_string(),
                    done: is_completed,
                    paused: status == DownloadStatus::Paused,
                    connections: {
                        let mut conns: Vec<float_ui::ProgressConnectionSnap> = task
                        .chunks_progress
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|chunk| {
                            let key = format!("{}#{}", task.id, chunk.id);
                            let rate = chunk_rates.sample(&key, chunk.downloaded, tick_now, std::time::Duration::from_millis(600));
                            alive_chunks.insert(key);
                            let chunk_active = show_speed && chunk.progress < 1.0;
                            float_ui::ProgressConnectionSnap {
                                id: chunk.id as i32,
                                status: if chunk.progress >= 1.0 {
                                    "Complete".into()
                                } else if chunk_active && rate > 0 {
                                    "Receiving data…".into()
                                } else if chunk_active {
                                    "Connecting".into()
                                } else {
                                    "Waiting".into()
                                },
                                progress: chunk.progress,
                                speed: if chunk_active { format_speed(rate) } else { "-".into() },
                                downloaded: ui_map::chunk_bytes_text(chunk.downloaded, chunk.size),
                            }
                        })
                        .collect();
                        // Single-stream downloads (no Range support / unknown size /
                        // Google Drive) have no split chunks — show the one connection.
                        if conns.is_empty() && (downloaded > 0 || show_speed) {
                            conns.push(float_ui::ProgressConnectionSnap {
                                id: 0,
                                status: if is_completed {
                                    "Complete".into()
                                } else if show_speed {
                                    "Receiving data…".into()
                                } else {
                                    "Waiting".into()
                                },
                                progress,
                                speed: if show_speed { format_speed(speed) } else { "-".into() },
                                downloaded: ui_map::chunk_bytes_text(downloaded, total),
                            });
                        }
                        conns
                    },
                });

                // Periodic Sync to SQLite (every ~2 seconds)
                if sync_counter % 15 == 0 {
                    mgr_timer.sync_task_to_db(task);
                }
            }
            // Merge BitTorrent rows from librqbit session into the main list.
            // (chunk rate keys of tasks that vanished are dropped after the inspector pass)
            let seed_ratio_limit = settings_now.torrent_seed_ratio;
            let seed_mins_limit = settings_now.torrent_seed_mins;
            // Smart Speed Limiter (Master Spec §6.4): manual cap, or throttle while the
            // user is active and unlock after `idle_unlock_secs` of no input.
            let limiter_mode = limiter::effective_limit(
                settings_now.speed_limit_bps,
                settings_now.smart_limit_enabled,
                settings_now.smart_limit_active_bps,
                if settings_now.smart_limit_enabled { limiter::idle_seconds() } else { 0 },
                settings_now.idle_unlock_secs as u64,
            );
            if mgr_timer.speed_limit_bps.load(Ordering::Relaxed) != limiter_mode.bps() {
                // The timer already holds `tasks` (set_speed_limit would lock it again).
                mgr_timer.set_speed_limit_locked(&tasks_guard, limiter_mode.bps());
            }
            ui.set_speed_limit_label(limiter::limiter_label(limiter_mode).into());
            let p2p_limits = (limiter_mode.bps(), settings_now.upload_limit_bps);
            let mut p2p_down = 0u64;
            let mut p2p_up = 0u64;
            watchdog::beat(2);
            let eng_opt = te_timer.lock().unwrap().clone();
            if let Some(eng) = eng_opt.as_ref() {
                let busy = eng.poll_busy_secs();
                if busy >= 10 && !torrent_poll_warned {
                    torrent_poll_warned = true;
                    logutil::log_warn(&format!("torrent engine busy for {busy} s (list frozen, UI unaffected)"));
                } else if busy == 0 {
                    torrent_poll_warned = false;
                }
                if applied_p2p_limits != Some(p2p_limits) {
                    eng.set_rate_limits(p2p_limits.0, p2p_limits.1);
                    applied_p2p_limits = Some(p2p_limits);
                }
                let torrents = eng.list_with_stats();
                let mut stop_ids: Vec<usize> = Vec::new();
                for t in &torrents {
                    p2p_down = p2p_down.saturating_add(t.down_speed_bps);
                    p2p_up = p2p_up.saturating_add(t.up_speed_bps);
                    if t.status == "Downloading" {
                        count_downloading += 1;
                    } else if t.status == "Seeding" {
                        count_seeding += 1;
                    }
                    count_all += 1;
                    if t.finished {
                        count_fin += 1;
                        torrent_finished_at
                            .entry(t.id)
                            .or_insert_with(std::time::Instant::now);
                    } else {
                        count_unf += 1;
                        torrent_finished_at.remove(&t.id);
                    }

                    if t.finished && t.status != "Initializing" && t.error.is_none() {
                        let ratio_hit =
                            seed_ratio_limit > 0.0 && t.ratio >= seed_ratio_limit;
                        let time_hit = seed_mins_limit > 0
                            && torrent_finished_at
                                .get(&t.id)
                                .map(|at| at.elapsed().as_secs() >= seed_mins_limit as u64 * 60)
                                .unwrap_or(false);
                        // Paused seeding counts as "limit reached" (the user stopped it).
                        // Seeding asked for from the list (right-click › Seed) runs
                        // until the user stops it.
                        let on_request = torrent::seed::requested(&t.info_hash);
                        let paused = t.status == "Paused";
                        let limit_hit = if on_request { paused } else { ratio_hit || time_hit || paused };
                        if torrent::should_release(
                            t.finished,
                            settings_now.torrent_keep_seeding || on_request,
                            limit_hit,
                        )
                            && releasing.lock().unwrap().insert(t.id)
                        {
                            stop_ids.push(t.id);
                        }
                    }

                    let matches_category = match current_category.as_str() {
                        "All" => true,
                        "Unfinished" => !t.finished,
                        "Finished" => t.finished,
                        _ => false,
                    };
                    let matches_search = filter_q.is_empty()
                        || t.name.to_lowercase().contains(&filter_q)
                        || t.info_hash.to_lowercase().contains(&filter_q);
                    let matches_protocol = protocol_filter != "http";
                    let matches_status = match status_filter.as_str() {
                        "downloading" => t.status == "Downloading",
                        "seeding" => t.status == "Seeding",
                        "completed" => t.finished,
                        _ => true,
                    };
                    let list_id = format!("torrent:{}", t.id);
                    let completed_pieces = t.progress.clamp(0.0, 1.0) * 24.0;
                    popup_snaps.push(float_ui::ProgressSnap {
                        limit_bps: 0,
                        size: format_bytes(t.total),
                        downloaded: format!("{} ({:.1}%)", format_bytes(t.downloaded), t.progress * 100.0),
                        eta: ui_map::map_torrent_row(t).eta.to_string(),
                        resume: "Yes".into(),
                        id: list_id.clone(),
                        filename: t.name.clone(),
                        status: t.status.clone(),
                        percent: t.progress,
                        speed: format_speed(t.down_speed_bps),
                        detail: format!("{} / {}", format_bytes(t.downloaded), format_bytes(t.total)),
                        path: t.save_dir.clone(),
                        done: t.finished,
                        paused: t.status == "Paused",
                        connections: (0..24)
                            .map(|piece| float_ui::ProgressConnectionSnap {
                                id: piece,
                                status: if completed_pieces >= (piece + 1) as f32 {
                                    "Complete".into()
                                } else if t.status == "Downloading" {
                                    "Downloading".into()
                                } else {
                                    "Waiting".into()
                                },
                                progress: (completed_pieces - piece as f32).clamp(0.0, 1.0),
                                speed: if t.status == "Downloading" {
                                    format_speed(t.down_speed_bps)
                                } else {
                                    "-".into()
                                },
                                downloaded: ui_map::chunk_bytes_text(
                                    (t.total as f64 / 24.0 * (completed_pieces - piece as f32).clamp(0.0, 1.0) as f64) as u64,
                                    t.total / 24,
                                ),
                            })
                            .collect(),
                    });
                    if !(matches_category && matches_search && matches_protocol && matches_status) {
                        continue;
                    }
                    // Keyed by info hash: librqbit reuses session ids, so `torrent:3`
                    // may be a different torrent than the one the DB remembers.
                    let added_at = torrent_added
                        .entry(t.info_hash.clone())
                        .or_insert_with(|| {
                            mgr_timer.db.torrent_created_at_for(&list_id, &t.info_hash).unwrap_or_else(|| {
                                let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
                                let _ = mgr_timer.db.start_torrent_row(
                                    &list_id, &t.info_hash, &t.info_hash, &t.name, &t.save_dir, &t.status, &now,
                                );
                                now
                            })
                        })
                        .clone();
                    let mut row = ui_map::map_torrent_row(t);
                    row.added_at = added_at.into();
                    items.push(row);
                    if sync_counter % 15 == 0 {
                        // Status refresh only: source "" keeps the magnet; created_at is kept.
                        let _ = mgr_timer.db.upsert_torrent(
                            &list_id,
                            &t.info_hash,
                            "",
                            &t.name,
                            &t.save_dir,
                            &t.status,
                            &chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                        );
                    }
                }
                if !stop_ids.is_empty() {
                    // Finished: drop the torrent from the session (files stay on disk) so
                    // its file handles close — players / Explorer can use the files at
                    // once. The row stays in the list as a completed torrent.
                    let eng = Arc::clone(eng);
                    let mgr = Arc::clone(&mgr_timer);
                    let releasing = Arc::clone(&releasing);
                    let rows: Vec<torrent::TorrentListItem> =
                        torrents.iter().filter(|t| stop_ids.contains(&t.id)).cloned().collect();
                    rt_timer.spawn(async move {
                        for t in rows {
                            match eng.delete(t.id, false).await {
                                Ok(()) => {
                                    let _ = mgr.db.complete_torrent(
                                        &format!("torrent:{}", t.id),
                                        &t.info_hash,
                                        &t.name,
                                        &t.save_dir,
                                        t.total,
                                    );
                                    torrent::seed::unmark(&mgr.db, &t.info_hash);
                                    logutil::log_info(&format!("torrent {} finished — released files", t.name));
                                }
                                Err(e) => logutil::log_warn(&format!("release torrent {}: {e:#}", t.id)),
                            }
                            releasing.lock().unwrap().remove(&t.id);
                        }
                    });
                }

            }

            watchdog::beat(3);
            // Finished torrents released from the session stay listed as Completed.
            if sync_counter % 4 == 0 {
                done_torrents = mgr_timer.db.done_torrents();
            }
            for d in &done_torrents {
                count_all += 1;
                count_fin += 1;
                let matches_category = matches!(current_category.as_str(), "All" | "Finished");
                let matches_search = filter_q.is_empty()
                    || d.name.to_lowercase().contains(&filter_q)
                    || d.info_hash.to_lowercase().contains(&filter_q);
                let matches_status = matches!(status_filter.as_str(), "completed" | "all" | "");
                if matches_category && matches_search && protocol_filter != "http" && matches_status {
                    items.push(ui_map::map_done_torrent(d));
                }
            }
            ui_map::sort_newest_first(&mut items);
            let today = chrono::Local::now().date_naive();
            for it in items.iter_mut() {
                it.added_text = ui_map::added_label(&it.added_at, today).into();
            }

            watchdog::beat(4);
            // Multi-selection survives refreshes: ids → checked flags + anchor row.
            {
                let view_ids: Vec<String> = items.iter().map(|i| i.id.to_string()).collect();
                let alive: std::collections::HashSet<String> = view_ids.iter().cloned().collect();
                let mut sel = timer_list.sel.borrow_mut();
                sel.retain_existing(&alive);
                for it in items.iter_mut() {
                    it.checked = sel.is_selected(it.id.as_str());
                }
                let anchor_idx = sel
                    .anchor
                    .as_ref()
                    .and_then(|a| view_ids.iter().position(|v| v == a))
                    .map(|i| i as i32)
                    .unwrap_or(-1);
                if sel.ids.is_empty() || anchor_idx < 0 {
                    if ui.get_selected_index() >= 0 && sel.ids.is_empty() {
                        ui.set_selected_index(-1);
                    }
                } else {
                    ui.set_selected_index(anchor_idx);
                }
                ui.set_selection_count(sel.ids.len() as i32);
                drop(sel);
                *timer_list.view.borrow_mut() = view_ids;
            }

            watchdog::beat(5);
            // Refresh the selected inspector without replacing any model allocations.
            let selected = ui.get_selected_index();
            if selected >= 0 {
                if let Some(item) = items.get(selected as usize) {
                    ui.set_detail_filename(item.name.clone());
                    ui.set_detail_url(item.url_or_magnet.clone());
                    ui.set_detail_path(item.save_path.clone());
                    ui.set_detail_status(task_status_text(item.status).into());
                    ui.set_detail_size(item.size_text.clone());
                    ui.set_detail_downloaded(item.downloaded_text.clone());
                    ui.set_detail_progress(item.progress);
                    ui.set_detail_resume_supported(item.resume_supported);
                    ui.set_detail_active_connections(item.active_threads);
                    ui.set_detail_max_connections(item.max_threads);
                    ui.set_detail_seeds(item.seeds_connected);
                    ui.set_detail_peers(item.peers_connected);
                    ui.set_detail_share_ratio(item.share_ratio.clone());

                    if item.protocol == ProtocolType::BitTorrent {
                        ui.set_detail_is_torrent(true);
                        let segment_count = 24usize;
                        let completed = item.progress.clamp(0.0, 1.0) * segment_count as f32;
                        let chunks: Vec<ChunkState> = (0..segment_count)
                            .map(|index| ChunkState {
                                id: index as i32,
                                progress: (completed - index as f32).clamp(0.0, 1.0),
                                active: item.status == TaskStatus::Downloading,
                                speed_text: item.down_speed.clone(),
                                status_text: if completed >= (index + 1) as f32 {
                                    "Complete".into()
                                } else {
                                    "Pending".into()
                                },
                                downloaded_text: SharedString::default(),
                            })
                            .collect();
                        ui_map::sync_rows(&inspector_chunks_timer, &chunks);
                        if sync_counter % 7 == 0 {
                            if let (Some(eng), Some(tid)) =
                                (eng_opt.as_ref(), parse_torrent_list_id(&item.id))
                            {
                                let tracker_urls = refresh_torrent_inspector(
                                    eng,
                                    tid,
                                    &inspector_files_timer,
                                    &inspector_peers_timer,
                                    &mut peer_rates,
                                );
                                let tracker_status = match item.status {
                                    TaskStatus::Downloading | TaskStatus::Seeding => "Working",
                                    TaskStatus::Paused => "Paused",
                                    TaskStatus::Error => "Error",
                                    _ => "Updating…",
                                };
                                let trackers: Vec<TrackerInfo> = tracker_urls
                                    .into_iter()
                                    .map(|url| TrackerInfo {
                                        url: url.into(),
                                        status: tracker_status.into(),
                                        seeds: item.seeds_connected,
                                        peers: item.peers_connected,
                                        next_announce: "-".into(),
                                    })
                                    .collect();
                                ui_map::sync_rows(&inspector_trackers_timer, &trackers);
                            }
                        }
                    } else {
                        ui.set_detail_is_torrent(false);
                        let chunk_rows = tasks_guard
                            .iter()
                            .find(|task| task.id == item.id.as_str())
                            .map(|task| {
                                task.chunks_progress
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .map(|chunk| {
                                        let rate = chunk_rates.sample(
                                            &format!("{}#{}", task.id, chunk.id),
                                            chunk.downloaded,
                                            tick_now,
                                            std::time::Duration::from_millis(600),
                                        );
                                        let active = item.status == TaskStatus::Downloading && chunk.progress < 1.0;
                                        ChunkState {
                                            id: chunk.id as i32,
                                            progress: chunk.progress,
                                            active,
                                            speed_text: if active { format_speed(rate).into() } else { "-".into() },
                                            status_text: if chunk.progress >= 1.0 {
                                                "Complete".into()
                                            } else if active {
                                                "Receiving".into()
                                            } else {
                                                "Waiting".into()
                                            },
                                            downloaded_text: ui_map::chunk_bytes_text(chunk.downloaded, chunk.size).into(),
                                        }
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        ui_map::sync_rows(&inspector_chunks_timer, &chunk_rows);
                        ui_map::sync_rows(&inspector_files_timer, &[]);
                        ui_map::sync_rows(&inspector_peers_timer, &[]);
                        ui_map::sync_rows(&inspector_trackers_timer, &[]);
                    }
                } else {
                    ui.set_selected_index(-1);
                }
            }
            chunk_rates.retain(&alive_chunks);
            ui.set_p2p_down_speed(format_speed(p2p_down).into());
            ui.set_p2p_up_speed(format_speed(p2p_up).into());

            if let Some(floats) = float_ui::get() {
                floats.refresh_progress(&popup_snaps);
                let mut group_snaps: Vec<float_ui::GroupItemSnap> = Vec::new();
                for task in tasks_guard.iter() {
                    if !floats.is_group_task(&task.id) {
                        continue;
                    }
                    let status = task.status.lock().unwrap().clone();
                    let is_completed = status == DownloadStatus::Completed;
                    let failed = matches!(status, DownloadStatus::Error(_));
                    let active = matches!(
                        status,
                        DownloadStatus::Connecting
                            | DownloadStatus::Downloading
                            | DownloadStatus::Merging
                    );
                    let status_label = status_ui_label(locale, &status);
                    group_snaps.push(float_ui::GroupItemSnap {
                        id: task.id.clone(),
                        filename: task.filename.clone(),
                        status: status_label,
                        active,
                        done_ok: is_completed,
                        failed,
                    });
                }
                floats.refresh_group(&group_snaps);
            }

            // Per-task + aggregate speed from byte deltas
            let elapsed = last_instant.elapsed().as_secs_f64();
            if elapsed >= 0.25 {
                let mut aggregate: u64 = 0;
                for task in tasks_guard.iter() {
                    let dl = task.downloaded_bytes.load(Ordering::Relaxed);
                    let prev = last_bytes.get(&task.id).copied().unwrap_or(dl);
                    let delta = dl.saturating_sub(prev);
                    let st = task.status.lock().unwrap();
                    let speed = if task.external_progress.load(Ordering::Relaxed) {
                        // Keep yt-dlp-reported speed (including during Merging).
                        match *st {
                            DownloadStatus::Downloading | DownloadStatus::Merging => {
                                task.current_speed.load(Ordering::Relaxed)
                            }
                            _ => 0,
                        }
                    } else if *st == DownloadStatus::Downloading && elapsed > 0.0 {
                        (delta as f64 / elapsed) as u64
                    } else {
                        0
                    };
                    if !task.external_progress.load(Ordering::Relaxed) {
                        task.current_speed.store(speed, Ordering::Relaxed);
                    } else if !matches!(
                        *st,
                        DownloadStatus::Downloading | DownloadStatus::Merging
                    ) {
                        task.current_speed.store(0, Ordering::Relaxed);
                    }
                    aggregate = aggregate.saturating_add(speed);
                    last_bytes.insert(task.id.clone(), dl);
                }
                ui.set_total_speed(format_speed(aggregate).into());
                ui.set_http_aggregate_speed(format_speed(aggregate).into());
                last_instant = std::time::Instant::now();
            }

            // Update Counts
            watchdog::beat(7);
            ui.set_count_all(count_all);
            ui.set_count_unfinished(count_unf);
            ui.set_count_finished(count_fin);
            ui.set_count_compressed(count_cmp);
            ui.set_count_programs(count_prg);
            ui.set_count_video(count_vid);
            ui.set_count_music(count_mus);
            ui.set_count_documents(count_doc);
            ui.set_count_downloading(count_downloading);
            ui.set_count_seeding(count_seeding);
            if let Some(floats) = float_ui::get() {
                let http_speed = tasks_guard
                    .iter()
                    .map(|task| task.current_speed.load(Ordering::Relaxed))
                    .sum::<u64>();
                floats.refresh_widget(
                    format_speed(http_speed.saturating_add(p2p_down)),
                    count_downloading + count_seeding,
                );
            }

            watchdog::beat(4);
            ui_map::sync_task_model(&downloads_model_timer, &items);
            watchdog::beat(6);
        },
    );

    // System tray (same icon as browser extension)
    {
        let ui_show = main_window.as_weak();
        let ui_toggle = main_window.as_weak();
        let mgr_widget = Arc::clone(&manager);
        let floats_widget = Arc::clone(&float_ui);
        let ui_widget = main_window.as_weak();
        tray_util::start_tray(
            tray_util::TrayActions {
                toggle_main: Arc::new(move || {
                    let _ = ui_toggle.upgrade_in_event_loop(|ui| toggle_main(&ui));
                }),
                show_main: Arc::new(move || {
                    let _ = ui_show.upgrade_in_event_loop(|ui| show_main(&ui));
                }),
                set_widget: Arc::new(move |on| {
                    let mut s = SettingsStore::load(&mgr_widget.db);
                    s.show_floating_widget = on;
                    let _ = SettingsStore::save(&mgr_widget.db, &s);
                    floats_widget.set_widget_visible(on);
                    let _ = ui_widget.upgrade_in_event_loop(move |ui| ui.set_settings_show_widget(on));
                }),
                quit: Arc::new(|| {
                    let _ = slint::invoke_from_event_loop(|| {
                        let _ = slint::quit_event_loop();
                    });
                }),
            },
            SettingsStore::load(&manager.db).show_floating_widget,
        );
    }

    // Master Spec §7.2: keep the loop alive while Main is hidden in the tray —
    // `run()` would end the process when the last visible window closes.
    if start_in_tray(std::env::args()) {
        logutil::log_info("started in the system tray (--tray)");
    } else {
        main_window.show()?;
    }
    slint::run_event_loop_until_quit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_start_flags() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(start_in_tray(a(&["fd.exe", "--tray"])));
        assert!(start_in_tray(a(&["fd.exe", "/minimized"])));
        assert!(start_in_tray(a(&["fd.exe", "--Background"])));
        assert!(!start_in_tray(a(&["fd.exe"])));
        assert!(!start_in_tray(a(&["fd.exe", "C:/x.torrent"])));
    }

    #[test]
    fn explorer_select_argument_quotes_path_once() {
        assert_eq!(
            explorer_select_arg(std::path::Path::new(r"C:\Users\me\Downloads\my file.zip")),
            r#"/select,"C:\Users\me\Downloads\my file.zip""#
        );
    }
}
