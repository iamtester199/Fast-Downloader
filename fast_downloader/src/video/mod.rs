pub mod updater;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VideoFormat {
    pub id: String,
    pub label: String,
    pub height: Option<u32>,
    pub is_audio_only: bool,
}

#[derive(Debug, Clone)]
pub struct VideoDownloadOpts {
    pub page_url: String,
    pub format_id: String,
    pub cookies: String,
    pub referrer: String,
    pub output_dir: PathBuf,
    pub filename_hint: String,
    /// Connections for the main stream (IDM-style splitting).
    pub threads: usize,
    /// Set by Pause / Cancel (the owning task's pause flag).
    pub cancel: Arc<AtomicBool>,
    /// The list task's own speed cap, shared by all stream downloads.
    pub own_limit: Arc<crate::engine::downloader::TaskLimit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoPhase {
    Connecting,
    Downloading,
    Merging,
    Completed,
    Error,
}

#[derive(Debug, Clone)]
pub struct VideoProgress {
    pub phase: VideoPhase,
    pub percent: f32,
    pub speed_bps: u64,
    pub message: String,
    /// Bytes received so far across all streams (0 = unknown).
    pub downloaded: u64,
    /// Total bytes across all streams (0 = unknown).
    pub total: u64,
    /// Per-connection state while our segmented engine is downloading.
    pub chunks: Vec<crate::engine::downloader::ChunkProgress>,
}

impl VideoProgress {
    fn phase(phase: VideoPhase, percent: f32, message: &str) -> Self {
        Self {
            phase,
            percent,
            speed_bps: 0,
            message: message.into(),
            downloaded: 0,
            total: 0,
            chunks: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub enum VideoError {
    Protected,
    ToolsMissing,
    Other(String),
}

impl std::fmt::Display for VideoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VideoError::Protected => write!(f, "protected stream"),
            VideoError::ToolsMissing => write!(f, "tools missing"),
            VideoError::Other(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for VideoError {}

fn yt_dlp_name() -> &'static str {
    if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    }
}

fn ffmpeg_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

pub fn tools_dir() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent() {
            candidates.push(parent.join("tools"));
            candidates.push(parent.join("..").join("tools"));
            candidates.push(parent.join("..").join("..").join("tools"));
        }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("tools"));
        candidates.push(cwd.join("fast_downloader").join("tools"));
    }
    candidates.push(PathBuf::from("tools"));

    for dir in candidates {
        let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        if dir.join(yt_dlp_name()).is_file() {
            return dir;
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("tools")))
        .unwrap_or_else(|| PathBuf::from("tools"))
}

pub fn yt_dlp_path() -> PathBuf {
    tools_dir().join(yt_dlp_name())
}

pub fn ffmpeg_path() -> PathBuf {
    tools_dir().join(ffmpeg_name())
}

pub fn tools_available() -> bool {
    yt_dlp_path().is_file() && ffmpeg_path().is_file()
}

/// Static quality choices when live probing fails (still requires yt-dlp to download).
pub fn fallback_formats() -> Vec<VideoFormat> {
    vec![
        VideoFormat {
            id: "bv*+ba/b".into(),
            label: "Best".into(),
            height: None,
            is_audio_only: false,
        },
        VideoFormat {
            id: "bv*[height<=1080]+ba/b".into(),
            label: "1080p".into(),
            height: Some(1080),
            is_audio_only: false,
        },
        VideoFormat {
            id: "bv*[height<=720]+ba/b".into(),
            label: "720p".into(),
            height: Some(720),
            is_audio_only: false,
        },
        VideoFormat {
            id: "bv*[height<=480]+ba/b".into(),
            label: "480p".into(),
            height: Some(480),
            is_audio_only: false,
        },
        VideoFormat {
            id: "ba/b".into(),
            label: "Audio only".into(),
            height: None,
            is_audio_only: true,
        },
    ]
}

/// Parse yt-dlp `-J` JSON into selectable formats (unit-testable, no network).
pub fn parse_yt_dlp_json(json: &str) -> Result<Vec<VideoFormat>> {
    let v: Value = serde_json::from_str(json).context("invalid yt-dlp json")?;
    let mut out = Vec::new();

    out.push(VideoFormat {
        id: "bv*+ba/b".into(),
        label: "Best".into(),
        height: None,
        is_audio_only: false,
    });

    let mut seen_heights = std::collections::BTreeSet::new();
    if let Some(formats) = v.get("formats").and_then(|f| f.as_array()) {
        for fmt in formats {
            let id = fmt.get("format_id").and_then(|x| x.as_str()).unwrap_or("");
            if id.is_empty() {
                continue;
            }
            let height = fmt.get("height").and_then(|x| x.as_u64()).map(|h| h as u32);
            let vcodec = fmt.get("vcodec").and_then(|x| x.as_str()).unwrap_or("none");
            let acodec = fmt.get("acodec").and_then(|x| x.as_str()).unwrap_or("none");
            let is_audio_only = vcodec == "none" && acodec != "none";
            let is_video = vcodec != "none";

            if is_audio_only {
                continue;
            }
            if let Some(h) = height
                && is_video && seen_heights.insert(h) {
                    out.push(VideoFormat {
                        id: format!("{h}"),
                        label: format!("{h}p"),
                        height: Some(h),
                        is_audio_only: false,
                    });
                }
        }
    }

    // Prefer concrete format ids when height buckets were placeholders —
    // rebuild height entries using best format_id per height.
    let mut by_height: std::collections::BTreeMap<u32, String> = std::collections::BTreeMap::new();
    if let Some(formats) = v.get("formats").and_then(|f| f.as_array()) {
        for fmt in formats {
            let id = fmt.get("format_id").and_then(|x| x.as_str()).unwrap_or("");
            let height = fmt.get("height").and_then(|x| x.as_u64()).map(|h| h as u32);
            let vcodec = fmt.get("vcodec").and_then(|x| x.as_str()).unwrap_or("none");
            if vcodec == "none" || id.is_empty() {
                continue;
            }
            if let Some(h) = height {
                by_height.entry(h).or_insert_with(|| id.to_string());
            }
        }
    }

    out.retain(|f| f.label == "Best" || f.is_audio_only);
    for (h, id) in by_height.iter().rev() {
        out.push(VideoFormat {
            id: format!("{id}+bestaudio/best"),
            label: format!("{h}p"),
            height: Some(*h),
            is_audio_only: false,
        });
    }

    out.push(VideoFormat {
        id: "ba/b".into(),
        label: "Audio only".into(),
        height: None,
        is_audio_only: true,
    });

    Ok(out)
}

fn looks_protected(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("drm")
        || m.contains("protected")
        || m.contains("only images are available")
        || m.contains("confirm your age")
}

pub struct VideoService {
    pub busy: Arc<AtomicBool>,
}

impl VideoService {
    pub fn new() -> Self {
        Self {
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub async fn list_formats(&self, page_url: &str, cookies: &str) -> Result<Vec<VideoFormat>, VideoError> {
        if !yt_dlp_path().is_file() {
            return Err(VideoError::Other(format!(
                "tools missing (looked in {})",
                tools_dir().display()
            )));
        }

        let (resolved, referrer) = prepare_page(page_url, cookies).await;
        match self.list_formats_once(&resolved, cookies, &referrer).await {
            Ok(formats) if !formats.is_empty() => Ok(formats),
            Ok(_) => Ok(fallback_formats()),
            Err(VideoError::Protected) => Err(VideoError::Protected),
            Err(_) if !cookies.trim().is_empty() => {
                // Retry without cookies — bad Cookie headers often break YouTube probes.
                match self.list_formats_once(&resolved, "", &referrer).await {
                    Ok(formats) if !formats.is_empty() => Ok(formats),
                    Ok(_) | Err(_) => Ok(fallback_formats()),
                }
            }
            Err(_) => Ok(fallback_formats()),
        }
    }

    async fn list_formats_once(
        &self,
        page_url: &str,
        cookies: &str,
        referrer: &str,
    ) -> Result<Vec<VideoFormat>, VideoError> {
        let (mut cmd, cookie_file) = new_yt_dlp(page_url, cookies);
        let _cookie_file = TmpFile(cookie_file);
        cmd.arg("-J")
            .arg("--no-playlist")
            .arg("--no-warnings")
            .arg("--socket-timeout")
            .arg("20");
        if !referrer.trim().is_empty() {
            cmd.arg("--referer").arg(referrer);
        }
        cmd.arg(page_url).stdout(Stdio::piped()).stderr(Stdio::piped());

        let output = cmd.output().await.map_err(|e| VideoError::Other(e.to_string()))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            if looks_protected(&stderr) || looks_protected(&stdout) {
                return Err(VideoError::Protected);
            }
            let msg = stderr.trim();
            return Err(VideoError::Other(if msg.is_empty() {
                format!("yt-dlp failed ({})", output.status)
            } else {
                msg.chars().take(240).collect()
            }));
        }

        parse_yt_dlp_json(&stdout).map_err(|e| VideoError::Other(e.to_string()))
    }

    pub async fn download_video<F>(
        &self,
        mut opts: VideoDownloadOpts,
        mut on_progress: F,
    ) -> Result<PathBuf, VideoError>
    where
        F: FnMut(VideoProgress) + Send,
    {
        if !tools_available() {
            return Err(VideoError::ToolsMissing);
        }
        self.busy.store(true, Ordering::SeqCst);
        let _guard = BusyGuard(self.busy.clone());
        let (resolved, embed_referrer) = prepare_page(&opts.page_url, &opts.cookies).await;
        if resolved != opts.page_url {
            if opts.referrer.trim().is_empty() {
                opts.referrer = embed_referrer;
            }
            opts.page_url = resolved;
        }
        let _ = std::fs::create_dir_all(&opts.output_dir);
        // yt-dlp treats `[...]` in -o as template conditionals — never pass raw titles.
        let safe_stem = format!("fd_{}", chrono::Utc::now().timestamp_micros());
        on_progress(VideoProgress::phase(VideoPhase::Connecting, 0.0, "Connecting…"));

        // YouTube throttles this app's own HTTP client (the URLs come back as
        // c=VISIONOS / SABR, or as HLS). yt-dlp's downloader is not throttled,
        // so YouTube skips the multi-connection path and goes straight there.
        let mut downloaded: Option<PathBuf> = None;
        let youtube = is_youtube(&opts.page_url);
        if youtube {
            crate::logutil::log_info("youtube → yt-dlp file download (skip throttled HTTP)");
        }
        let streams = if youtube {
            Ok(Vec::new())
        } else {
            self.resolve_streams(&opts).await
        };
        match streams {
            Ok(parts) if !parts.is_empty() && parts.iter().all(StreamPart::is_direct) => {
                match self.download_parts(&opts, &parts, &safe_stem, &mut on_progress).await {
                    Ok(p) => downloaded = Some(p),
                    Err(_) if opts.cancel.load(Ordering::Relaxed) => {
                        return Err(VideoError::Other("Paused".into()));
                    }
                    Err(e) => crate::logutil::log_warn(&format!(
                        "multi-connection video download failed ({e}); falling back to yt-dlp"
                    )),
                }
            }
            Ok(parts) if parts.is_empty() => {}
            Ok(parts) => crate::logutil::log_info(&format!(
                "video uses streaming protocol(s) {:?} → yt-dlp with parallel fragments",
                parts.iter().map(|p| p.protocol.as_str()).collect::<Vec<_>>()
            )),
            Err(VideoError::Protected) => return Err(VideoError::Protected),
            Err(e) => crate::logutil::log_warn(&format!("resolve streams failed ({e}); using yt-dlp")),
        }
        let path = match downloaded {
            Some(p) => p,
            None => self.download_with_ytdlp(&opts, &safe_stem, &mut on_progress).await?,
        };
        let path = finalize_name(path, &opts);
        on_progress(VideoProgress::phase(VideoPhase::Completed, 1.0, "Completed"));
        Ok(path)
    }

    /// `yt-dlp -J -f <format>` → the concrete stream URL(s) + headers.
    async fn resolve_streams(&self, opts: &VideoDownloadOpts) -> Result<Vec<StreamPart>, VideoError> {
        let (mut cmd, cookie_file) = new_yt_dlp(&opts.page_url, &opts.cookies);
        let _cookie_file = TmpFile(cookie_file);
        cmd.arg("-J")
            .arg("-f")
            .arg(&opts.format_id)
            .arg("--no-playlist")
            .arg("--no-warnings")
            .arg("--socket-timeout")
            .arg("20")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let cap = opts.own_limit.bps.load(Ordering::Relaxed);
        if cap > 0 {
            cmd.arg("--limit-rate").arg(cap.to_string());
        }
        if !opts.referrer.trim().is_empty() {
            cmd.arg("--referer").arg(&opts.referrer);
        }
        cmd.arg(&opts.page_url);
        let out = cmd.output().await.map_err(|e| VideoError::Other(e.to_string()))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if looks_protected(&stderr) {
                return Err(VideoError::Protected);
            }
            return Err(VideoError::Other(stderr.trim().chars().take(240).collect()));
        }
        parse_resolved(&stdout).ok_or_else(|| VideoError::Other("no stream URL in yt-dlp output".into()))
    }

    /// Download every stream with the segmented engine (all at once), then merge.
    async fn download_parts<F>(
        &self,
        opts: &VideoDownloadOpts,
        parts: &[StreamPart],
        safe_stem: &str,
        on_progress: &mut F,
    ) -> Result<PathBuf, VideoError>
    where
        F: FnMut(VideoProgress) + Send,
    {
        use crate::engine::downloader::{ChunkProgress, DownloadStatus, DownloadTask};
        on_progress(VideoProgress::phase(VideoPhase::Downloading, 0.0, ""));
        let threads = opts.threads.clamp(1, 32);
        let budget = split_connections(threads, &parts.iter().map(|p| p.filesize).collect::<Vec<_>>());
        let tasks: Vec<Arc<DownloadTask>> = parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let name = format!("{safe_stem}.part{i}.{}", p.ext);
                let mut t = DownloadTask::new(
                    format!("{safe_stem}-{i}"),
                    p.url.clone(),
                    name.clone(),
                    opts.output_dir.join(name),
                    // One connection budget shared by all streams (never above the setting).
                    budget[i],
                    if p.cookies.is_empty() { opts.cookies.clone() } else { p.cookies.clone() },
                    if p.referer.is_empty() { opts.referrer.clone() } else { p.referer.clone() },
                    "Video".into(),
                );
                t.own_limit = Arc::clone(&opts.own_limit);
                let t = Arc::new(t);
                *t.user_agent.lock().unwrap() = p.user_agent.clone();
                let cap = p.chunk_size.unwrap_or(if p.url.contains("googlevideo.com") { 10 * 1024 * 1024 } else { 0 });
                t.max_request_bytes.store(cap, Ordering::Relaxed);
                t
            })
            .collect();
        crate::logutil::log_info(&format!(
            "video streams {:?} → connections {:?} (budget {threads})",
            parts.iter().map(|p| p.format_id.as_str()).collect::<Vec<_>>(),
            budget
        ));
        let handles: Vec<_> = tasks
            .iter()
            .map(|t| tokio::spawn(Arc::clone(t).start()))
            .collect();

        let mut last = (0u64, std::time::Instant::now());
        let mut speed = 0u64;
        loop {
            if opts.cancel.load(Ordering::Relaxed) {
                for t in &tasks {
                    t.pause();
                }
            }
            let finished = handles.iter().all(|h| h.is_finished());
            let downloaded: u64 = tasks.iter().map(|t| t.downloaded_bytes.load(Ordering::Relaxed)).sum();
            let total: u64 = tasks
                .iter()
                .zip(parts)
                .map(|(t, p)| match t.total_size.load(Ordering::Relaxed) {
                    0 => p.filesize.unwrap_or(0),
                    n => n,
                })
                .sum();
            let elapsed = last.1.elapsed().as_secs_f64();
            if elapsed >= 0.5 {
                speed = (downloaded.saturating_sub(last.0) as f64 / elapsed) as u64;
                last = (downloaded, std::time::Instant::now());
            }
            let mut chunks: Vec<ChunkProgress> = Vec::new();
            for t in &tasks {
                for c in t.chunks_progress.lock().unwrap().iter() {
                    chunks.push(ChunkProgress { id: chunks.len(), ..c.clone() });
                }
            }
            on_progress(VideoProgress {
                phase: VideoPhase::Downloading,
                percent: if total > 0 { (downloaded as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 },
                speed_bps: speed,
                message: String::new(),
                downloaded,
                total,
                chunks,
            });
            if finished {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        for h in handles {
            let _ = h.await;
        }
        let cleanup = |tasks: &[Arc<DownloadTask>]| {
            for t in tasks {
                let _ = std::fs::remove_file(&t.save_path);
            }
        };
        if opts.cancel.load(Ordering::Relaxed) {
            cleanup(&tasks);
            return Err(VideoError::Other("Paused".into()));
        }
        for (i, t) in tasks.iter().enumerate() {
            let st = t.status.lock().unwrap().clone();
            if st != DownloadStatus::Completed {
                cleanup(&tasks);
                return Err(VideoError::Other(format!("stream {i} ended as {}", st.as_str())));
            }
        }

        if tasks.len() == 1 {
            let out = opts.output_dir.join(format!("{safe_stem}.{}", parts[0].ext));
            std::fs::rename(&tasks[0].save_path, &out).map_err(|e| VideoError::Other(e.to_string()))?;
            return Ok(out);
        }
        on_progress(VideoProgress::phase(VideoPhase::Merging, 1.0, "Merging audio and video…"));
        let wanted = Path::new(opts.filename_hint.trim())
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_string);
        let target = merge_target(parts, wanted.as_deref());
        let natural = merge_container(parts);
        let mut out = opts.output_dir.join(format!("{safe_stem}.{target}"));
        let mut res = self.ffmpeg_merge(&tasks, &out).await?;
        if !res.status.success() && target != natural {
            // Old ffmpeg builds refuse e.g. Opus-in-MP4: keep the streams' own container.
            crate::logutil::log_warn(&format!(
                "merge into .{target} failed ({}), using .{natural}",
                String::from_utf8_lossy(&res.stderr).trim().chars().take(160).collect::<String>()
            ));
            let _ = std::fs::remove_file(&out);
            out = opts.output_dir.join(format!("{safe_stem}.{natural}"));
            res = self.ffmpeg_merge(&tasks, &out).await?;
        }
        if !res.status.success() {
            let err = String::from_utf8_lossy(&res.stderr).trim().chars().take(240).collect::<String>();
            cleanup(&tasks);
            let _ = std::fs::remove_file(&out);
            return Err(VideoError::Other(format!("ffmpeg merge failed: {err}")));
        }
        cleanup(&tasks);
        Ok(out)
    }

    async fn ffmpeg_merge(
        &self,
        tasks: &[Arc<crate::engine::downloader::DownloadTask>],
        out: &Path,
    ) -> Result<std::process::Output, VideoError> {
        let mut cmd = Command::new(ffmpeg_path());
        cmd.arg("-y").arg("-loglevel").arg("error");
        for t in tasks {
            cmd.arg("-i").arg(&t.save_path);
        }
        for i in 0..tasks.len() {
            cmd.arg("-map").arg(i.to_string());
        }
        cmd.arg("-c").arg("copy").arg(out).stdout(Stdio::null()).stderr(Stdio::piped());
        cmd.current_dir(ytdlp_work_dir());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| VideoError::Other(format!("ffmpeg: {e}")))?;
        let _group = ChildGroup::attach(&child);
        let mut stderr = Vec::new();
        if let Some(mut err) = child.stderr.take() {
            use tokio::io::AsyncReadExt;
            let _ = err.read_to_end(&mut stderr).await;
        }
        let status = child.wait().await.map_err(|e| VideoError::Other(format!("ffmpeg: {e}")))?;
        Ok(std::process::Output {
            status,
            stdout: Vec::new(),
            stderr,
        })
    }

    /// Fallback (HLS / DASH manifests, or when direct streams fail): yt-dlp itself,
    /// with parallel fragment downloads.
    async fn download_with_ytdlp<F>(
        &self,
        opts: &VideoDownloadOpts,
        safe_stem: &str,
        on_progress: &mut F,
    ) -> Result<PathBuf, VideoError>
    where
        F: FnMut(VideoProgress) + Send,
    {
        on_progress(VideoProgress::phase(VideoPhase::Downloading, 0.0, ""));
        let out_template = opts.output_dir.join(format!("{safe_stem}.%(ext)s"));
        let (mut cmd, cookie_file) = new_yt_dlp(&opts.page_url, &opts.cookies);
        let _cookie_file = TmpFile(cookie_file);
        cmd.arg("-f")
            .arg(&opts.format_id)
            .arg("--no-playlist")
            .arg("--newline")
            .arg("--concurrent-fragments")
            .arg(opts.threads.clamp(1, 16).to_string())
            .arg("--ffmpeg-location")
            .arg(tools_dir())
            .arg("--merge-output-format")
            .arg("mp4")
            .arg("-o")
            .arg(&out_template)
            .arg(&opts.page_url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !opts.referrer.trim().is_empty() {
            cmd.arg("--referer").arg(&opts.referrer);
        }
        crate::logutil::log_info(&format!(
            "yt-dlp start url='{}' fmt='{}' out='{}'",
            opts.page_url,
            opts.format_id,
            out_template.display()
        ));

        let mut child = cmd.spawn().map_err(|e| VideoError::Other(e.to_string()))?;
        // ffmpeg is a child of yt-dlp. This job kills it when we exit or when
        // the download ends, so a .mp4.part is not left locked.
        let group = ChildGroup::attach(&child);
        let stderr_task = child.stderr.take().map(|stderr| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = BufReader::new(stderr).read_to_end(&mut buf).await;
                String::from_utf8_lossy(&buf).trim().to_string()
            })
        });
        // yt-dlp downloads video then audio as separate files; keep a running base.
        let mut base = 0u64;
        let mut part_total = 0u64;
        let mut last_percent = 0f32;
        if let Some(stdout) = child.stdout.take() {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if opts.cancel.load(Ordering::Relaxed) {
                    let _ = child.kill().await;
                    drop(group);
                    remove_partials(&opts.output_dir, safe_stem);
                    return Err(VideoError::Other("Paused".into()));
                }
                let phase = if line.to_lowercase().contains("merg") {
                    VideoPhase::Merging
                } else {
                    VideoPhase::Downloading
                };
                let percent = parse_percent(&line).unwrap_or(last_percent);
                if let Some(t) = parse_total_bytes(&line) {
                    if percent + 0.05 < last_percent && part_total > 0 {
                        base += part_total; // next stream started
                    }
                    part_total = t;
                }
                last_percent = percent;
                let done_part = (part_total as f64 * percent as f64) as u64;
                on_progress(VideoProgress {
                    phase,
                    percent,
                    speed_bps: parse_speed_bps(&line).unwrap_or(0),
                    message: line,
                    downloaded: base + done_part,
                    total: base + part_total,
                    chunks: Vec::new(),
                });
            }
        }
        let status = match child.wait().await {
            Ok(status) => status,
            Err(e) => {
                drop(group);
                remove_partials(&opts.output_dir, safe_stem);
                return Err(VideoError::Other(e.to_string()));
            }
        };
        drop(group);
        remove_partials(&opts.output_dir, safe_stem);
        let stderr_txt = match stderr_task {
            Some(t) => t.await.unwrap_or_default(),
            None => String::new(),
        };
        if !status.success() {
            let detail = if stderr_txt.is_empty() {
                format!("yt-dlp failed ({status})")
            } else {
                let tail = stderr_txt.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
                format!("yt-dlp failed: {tail}")
            };
            crate::logutil::log_error(&detail);
            on_progress(VideoProgress::phase(VideoPhase::Error, 0.0, &detail));
            return Err(VideoError::Other(detail));
        }
        newest_media_in(&opts.output_dir)
            .filter(|p| p.file_name().and_then(|s| s.to_str()).is_some_and(|n| n.starts_with(safe_stem)))
            .or_else(|| newest_media_in(&opts.output_dir))
            .ok_or_else(|| VideoError::Other("download finished but output file was not found".into()))
    }
}

/// One media stream yt-dlp resolved for the chosen format (video, audio or both).
#[derive(Debug, Clone, PartialEq)]
pub struct StreamPart {
    pub format_id: String,
    pub url: String,
    pub ext: String,
    pub protocol: String,
    pub user_agent: String,
    pub referer: String,
    pub filesize: Option<u64>,
    /// yt-dlp's `downloader_options.http_chunk_size` (YouTube: ~10 MiB per request).
    pub chunk_size: Option<u64>,
    /// Cookie header for this stream (CDN often 403s without it).
    pub cookies: String,
}

impl StreamPart {
    /// Plain HTTP(S) file → can be split across connections by our engine.
    pub fn is_direct(&self) -> bool {
        matches!(self.protocol.as_str(), "https" | "http") && self.url.starts_with("http")
    }
}

/// Share one connection budget across the streams (video + audio) by size, so
/// the total never exceeds the user's "connections per file" setting.
pub fn split_connections(budget: usize, sizes: &[Option<u64>]) -> Vec<usize> {
    let n = sizes.len();
    if n == 0 {
        return Vec::new();
    }
    let budget = budget.max(1);
    if budget <= n {
        return vec![1; n];
    }
    let known = sizes.iter().all(|s| s.is_some_and(|v| v > 0));
    // Unknown sizes: the first stream (video) is usually ~3× the audio.
    let weights: Vec<f64> = sizes
        .iter()
        .enumerate()
        .map(|(i, s)| if known { s.unwrap() as f64 } else if i == 0 { 3.0 } else { 1.0 })
        .collect();
    let sum: f64 = weights.iter().sum();
    let mut out: Vec<usize> = weights
        .iter()
        .map(|w| ((budget as f64 * w / sum).floor() as usize).max(1))
        .collect();
    // Trim overshoot (from the max(1) floors) or hand out the remainder, largest first.
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| weights[b].partial_cmp(&weights[a]).unwrap_or(std::cmp::Ordering::Equal));
    while out.iter().sum::<usize>() > budget {
        if let Some(&i) = order.iter().find(|&&i| out[i] > 1) {
            out[i] -= 1;
        } else {
            break;
        }
    }
    let mut k = 0;
    while out.iter().sum::<usize>() < budget {
        out[order[k % n]] += 1;
        k += 1;
    }
    out
}

/// Parse `yt-dlp -J -f <fmt>` output into the streams to fetch.
pub fn parse_resolved(json: &str) -> Option<Vec<StreamPart>> {
    let v: Value = serde_json::from_str(json).ok()?;
    let one = |f: &Value| -> Option<StreamPart> {
        let url = f.get("url")?.as_str()?.to_string();
        let headers = f.get("http_headers");
        let header = |k: &str| {
            headers
                .and_then(|h| h.get(k))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        };
        let num = |k: &str| f.get(k).and_then(|x| x.as_f64()).filter(|n| *n > 0.0).map(|n| n as u64);
        Some(StreamPart {
            format_id: f.get("format_id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            url,
            ext: f.get("ext").and_then(|x| x.as_str()).unwrap_or("mp4").to_string(),
            protocol: f.get("protocol").and_then(|x| x.as_str()).unwrap_or("https").to_string(),
            user_agent: header("User-Agent"),
            referer: header("Referer"),
            filesize: num("filesize").or_else(|| num("filesize_approx")),
            chunk_size: f
                .get("downloader_options")
                .and_then(|d| d.get("http_chunk_size"))
                .and_then(|x| x.as_f64())
                .filter(|n| *n > 0.0)
                .map(|n| n as u64),
            cookies: f
                .get("cookies")
                .and_then(|x| x.as_str())
                .map(cookie_header_from_ytdlp)
                .unwrap_or_default(),
        })
    };
    if let Some(list) = v.get("requested_formats").and_then(|x| x.as_array()) {
        let parts: Option<Vec<StreamPart>> = list.iter().map(one).collect();
        return parts.filter(|p| !p.is_empty());
    }
    one(&v).map(|p| vec![p])
}

/// Container for merging the parts with `ffmpeg -c copy`.
pub fn merge_container(parts: &[StreamPart]) -> &'static str {
    let exts: Vec<&str> = parts.iter().map(|p| p.ext.as_str()).collect();
    if exts.iter().all(|e| matches!(*e, "mp4" | "m4a" | "m4v")) {
        "mp4"
    } else if exts.iter().all(|e| *e == "webm") {
        "webm"
    } else {
        "mkv"
    }
}

/// Container to merge into: the extension the user picked (the confirm dialog says
/// ".mp4") wins — ffmpeg stream-copies VP9 / AV1 / Opus into MP4 fine. Without a
/// preference, the natural container of the streams.
pub fn merge_target(parts: &[StreamPart], wanted: Option<&str>) -> &'static str {
    let natural = merge_container(parts);
    match wanted.map(|w| w.to_ascii_lowercase()).as_deref() {
        Some("mp4") => "mp4",
        Some("mkv") => "mkv",
        Some("webm") => if natural == "webm" { "webm" } else { "mkv" },
        _ => natural,
    }
}

/// Total bytes in a yt-dlp progress line: `[download]  12.3% of ~ 45.67MiB at …`.
fn parse_total_bytes(line: &str) -> Option<u64> {
    let lower = line.to_ascii_lowercase();
    let rest = lower.split(" of ").nth(1)?;
    let tok = rest.trim_start().trim_start_matches('~').split_whitespace().next()?;
    let split = tok.find(|c: char| c.is_ascii_alphabetic())?;
    let num: f64 = tok[..split].parse().ok()?;
    let unit = &tok[split..];
    let mult = match unit {
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "mib" => 1024.0 * 1024.0,
        "kib" => 1024.0,
        "gb" => 1e9,
        "mb" => 1e6,
        "kb" => 1e3,
        "b" => 1.0,
        _ => return None,
    };
    Some((num * mult).round() as u64)
}

/// Rename the temp output to the page title, keeping the real container extension.
fn finalize_name(path: PathBuf, opts: &VideoDownloadOpts) -> PathBuf {
    let hint = opts.filename_hint.trim();
    if hint.is_empty() {
        return path;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_string();
    let hint_path = Path::new(hint);
    let stem = match hint_path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) {
        Some(e) if matches!(e.as_str(), "mp4" | "mkv" | "webm" | "m4a" | "mp3" | "mov") => {
            hint_path.file_stem().and_then(|s| s.to_str()).unwrap_or(hint).to_string()
        }
        _ => hint.to_string(),
    };
    let dest = unique_path(&opts.output_dir.join(format!("{stem}.{ext}")));
    match std::fs::rename(&path, &dest) {
        Ok(()) => dest,
        Err(e) => {
            crate::logutil::log_warn(&format!("rename to title failed ({e}); keeping {}", path.display()));
            path
        }
    }
}

struct BusyGuard(Arc<AtomicBool>);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn parse_percent(line: &str) -> Option<f32> {
    let idx = line.find('%')?;
    let start = line[..idx].rfind(|c: char| c.is_ascii_digit() || c == '.')?;
    // walk back for full number
    let mut s = start;
    while s > 0 && (line.as_bytes()[s - 1].is_ascii_digit() || line.as_bytes()[s - 1] == b'.') {
        s -= 1;
    }
    line[s..idx].parse::<f32>().ok().map(|p| (p / 100.0).clamp(0.0, 1.0))
}

/// Parse yt-dlp speed fragments like `1.23MiB/s` / `450KiB/s` / `12.5MB/s`.
fn parse_speed_bps(line: &str) -> Option<u64> {
    let lower = line.to_ascii_lowercase();
    for tok in lower.split_whitespace() {
        let Some(rest) = tok.strip_suffix("/s") else {
            continue;
        };
        let split = rest
            .find(|c: char| c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let num: f64 = rest[..split].parse().ok()?;
        let unit = &rest[split..];
        let mult = if unit.starts_with("gi") {
            1024.0 * 1024.0 * 1024.0
        } else if unit.starts_with('g') {
            1000.0 * 1000.0 * 1000.0
        } else if unit.starts_with("mi") {
            1024.0 * 1024.0
        } else if unit.starts_with('m') {
            1000.0 * 1000.0
        } else if unit.starts_with("ki") {
            1024.0
        } else if unit.starts_with('k') {
            1000.0
        } else {
            1.0
        };
        return Some((num * mult) as u64);
    }
    None
}

fn newest_media_in(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let rd = std::fs::read_dir(dir).ok()?;
    for e in rd.flatten() {
        let path = e.path();
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "mp4" | "mkv" | "webm" | "m4a" | "mp3") {
            continue;
        }
        let modified = e.metadata().ok()?.modified().ok()?;
        if best.as_ref().map(|(t, _)| modified > *t).unwrap_or(true) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, p)| p)
}

fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for i in 1..10_000 {
        let candidate = parent.join(format!("{stem} ({i}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{stem}-{}.bin", chrono::Utc::now().timestamp()))
}

/// Writable directory for yt-dlp temp files.
///
/// The app is often started from `C:\Windows\System32` (browser native host, tray,
/// Run key). yt-dlp then creates `tmp*.tmp` in that working directory and dies
/// with permission denied. `-P temp:` plus `current_dir` keep those files here.
pub fn ytdlp_work_dir() -> PathBuf {
    let mut candidates = Vec::new();
    candidates.push(std::env::temp_dir().join("fd_ytdlp"));
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(base).join("FastDownloader").join("tmp"));
    }
    if let Some(base) = std::env::var_os("USERPROFILE") {
        candidates.push(
            PathBuf::from(base)
                .join("AppData")
                .join("Local")
                .join("Temp")
                .join("fd_ytdlp"),
        );
    }
    for dir in candidates {
        if std::fs::create_dir_all(&dir).is_ok() {
            let probe = dir.join(".fd_w");
            if std::fs::write(&probe, b"ok").is_ok() {
                let _ = std::fs::remove_file(&probe);
                return dir;
            }
        }
    }
    std::env::temp_dir()
}

struct TmpFile(Option<PathBuf>);

impl Drop for TmpFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Spawn yt-dlp in a writable directory, with cookies in a Netscape file.
/// Header cookies are deprecated and get scoped only to the page host.
fn new_yt_dlp(page_url: &str, cookies: &str) -> (Command, Option<PathBuf>) {
    let dir = ytdlp_work_dir();
    let mut cmd = Command::new(yt_dlp_path());
    cmd.current_dir(&dir);
    // Frozen yt-dlp buffers progress when stdout is a pipe, so the window
    // stays on "Connecting" until the process exits.
    cmd.env("PYTHONUNBUFFERED", "1");
    cmd.arg("-P").arg(format!("temp:{}", dir.display()));
    // Default clients (web / visionos) now return SABR or HLS, and this app's
    // HTTP stack gets throttled on those URLs. tv_embedded and mediaconnect
    // still return plain HTTPS files. Do not append `default` — that merges
    // the throttled formats back in.
    if is_youtube(page_url) {
        cmd.arg("--extractor-args")
            .arg("youtube:player_client=tv_embedded,mediaconnect");
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let cookie_file = attach_cookie_file(&mut cmd, &dir, page_url, cookies);
    (cmd, cookie_file)
}

fn is_youtube(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    u.contains("youtube.com/") || u.contains("youtu.be/") || u.contains("music.youtube.com/")
}

/// yt-dlp and the ffmpeg it spawns. Closing the job (download finished, or this
/// process exiting) kills anything still holding a `.part` file.
struct ChildGroup {
    #[cfg(windows)]
    job: Option<windows::Win32::Foundation::HANDLE>,
}

// The job handle is only closed on drop, from whichever thread finishes the
// download. Closing a job handle is thread-safe.
#[cfg(windows)]
unsafe impl Send for ChildGroup {}
#[cfg(windows)]
unsafe impl Sync for ChildGroup {}

impl ChildGroup {
    fn attach(child: &tokio::process::Child) -> Self {
        #[cfg(windows)]
        {
            Self { job: bind_kill_job(child) }
        }
        #[cfg(not(windows))]
        {
            let _ = child;
            Self {}
        }
    }
}

impl Drop for ChildGroup {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(job);
            }
        }
    }
}

#[cfg(windows)]
fn bind_kill_job(child: &tokio::process::Child) -> Option<windows::Win32::Foundation::HANDLE> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            )
            .is_err()
            {
                let _ = CloseHandle(job);
                return None;
            }
            let pid = child.id()?;
            let Ok(proc) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) else {
                let _ = CloseHandle(job);
                return None;
            };
            let assigned = AssignProcessToJobObject(job, proc).is_ok();
            let _ = CloseHandle(proc);
            if !assigned {
                let _ = CloseHandle(job);
                return None;
            }
            Some(job)
        }
}

/// Drop `fd_<id>.mp4.part` / `.ytdl` left next to a finished or failed download.
fn remove_partials(dir: &Path, stem: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(stem)
            && (name.ends_with(".part") || name.ends_with(".ytdl") || name.ends_with(".temp"))
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Previous runs that were closed mid-merge leave ffmpeg.exe locking `fd_*.part`.
pub fn reap_leftover_ffmpeg() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        };
        use windows::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        };
        use windows::core::PWSTR;
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return };
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry).is_err() {
            let _ = CloseHandle(snap);
            return;
        }
        let ours = ffmpeg_path();
        loop {
            let exe = entry.szExeFile.iter().take_while(|c| **c != 0).copied().collect::<Vec<_>>();
            let name = String::from_utf16_lossy(&exe);
            if name.eq_ignore_ascii_case("ffmpeg.exe")
                && let Ok(proc) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    false,
                    entry.th32ProcessID,
                )
            {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                if QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
                    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
                    if paths_equal(&path, &ours) {
                        if TerminateProcess(proc, 1).is_ok() {
                            crate::logutil::log_info(&format!(
                                "stopped leftover ffmpeg pid {}",
                                entry.th32ProcessID
                            ));
                        }
                    }
                }
                let _ = CloseHandle(proc);
            }
            if Process32NextW(snap, &mut entry).is_err() {
                break;
            }
        }
        let _ = CloseHandle(snap);
    }
    if let Some(dir) = dirs_downloads() {
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("fd_") && name.ends_with(".part") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    fn norm(p: &Path) -> String {
        let s = p.to_string_lossy();
        // canonicalize() prefixes `\\?\`, QueryFullProcessImageNameW does not.
        let s = s.strip_prefix(r"\\?\").unwrap_or(s.as_ref());
        s.trim_end_matches(['\\', '/']).to_ascii_lowercase()
    }
    norm(a) == norm(b)
}

fn dirs_downloads() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Downloads"))
    }
}

fn attach_cookie_file(cmd: &mut Command, dir: &Path, page_url: &str, cookies: &str) -> Option<PathBuf> {
    let body = netscape_cookie_file(page_url, cookies)?;
    let path = dir.join(format!(
        "fd_ck_{}_{}.txt",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    if std::fs::write(&path, body).is_ok() {
        cmd.arg("--cookies").arg(&path);
        Some(path)
    } else if let Some(h) = cookie_header_arg(cookies) {
        cmd.arg("--add-header").arg(h);
        None
    } else {
        None
    }
}

/// `Cookie` request header → Netscape cookie file body, scoped to the site
/// (`.tiktok.com`), so subdomains still receive the cookies.
pub fn netscape_cookie_file(page_url: &str, cookies: &str) -> Option<String> {
    let domain = cookie_domain(page_url)?;
    let pairs = parse_cookie_pairs(cookies);
    if pairs.is_empty() {
        return None;
    }
    let secure = page_url.trim().to_ascii_lowercase().starts_with("https://");
    let flag = if secure { "TRUE" } else { "FALSE" };
    let mut out = String::from("# Netscape HTTP Cookie File\n");
    for (name, value) in pairs {
        out.push_str(&domain);
        out.push('\t');
        out.push_str("TRUE\t/\t");
        out.push_str(flag);
        out.push_str("\t0\t");
        out.push_str(&name);
        out.push('\t');
        out.push_str(&value);
        out.push('\n');
    }
    Some(out)
}

fn parse_cookie_pairs(cookies: &str) -> Vec<(String, String)> {
    cookies
        .split(';')
        .filter_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            let name = name.trim();
            if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c == '\t') {
                return None;
            }
            let value = value.trim().replace(['\t', '\r', '\n'], "");
            Some((name.to_string(), value))
        })
        .collect()
}

fn cookie_domain(page_url: &str) -> Option<String> {
    let host = url::Url::parse(page_url).ok()?.host_str()?.to_string();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Some(host);
    }
    let parts: Vec<&str> = host.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return Some(format!(".{host}"));
    }
    let n = parts.len();
    let sld = parts[n - 2];
    let tld = parts[n - 1];
    let multi = matches!(sld, "co" | "com" | "net" | "org" | "ac" | "gov" | "edu") && tld.len() == 2 && n >= 3;
    let start = if multi { n - 3 } else { n - 2 };
    Some(format!(".{}", parts[start..].join(".")))
}

/// Pass Cookie header via yt-dlp --add-header. Fallback when the cookie file cannot be written.
pub fn cookie_header_arg(cookies: &str) -> Option<String> {
    let c = cookies.trim();
    if c.is_empty() {
        None
    } else {
        Some(format!("Cookie: {c}"))
    }
}

fn is_embed_page(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    path.contains("/embed/") || path.ends_with("/embed")
}

/// Embed pages (JW/vdohide-style) only contain `PLAYER_CONFIG`; the media URL is
/// `https://{node.playlist}/{vdoId}/playlist.m3u8`. yt-dlp's generic extractor
/// rejects the HTML page as an unsupported URL.
pub fn player_media_url(html: &str) -> Option<String> {
    let marker = html.find("PLAYER_CONFIG")?;
    let rest = &html[marker..];
    let eq = rest.find('=')?;
    let json = extract_json_object(rest[eq + 1..].trim_start())?;
    let v: Value = serde_json::from_str(json).ok()?;
    if let Some(src) = v.get("sources").and_then(|s| s.as_str()) {
        let src = src.trim();
        if src.starts_with("http://") || src.starts_with("https://") {
            return Some(src.to_string());
        }
    }
    let id = v.get("vdoId").and_then(|s| s.as_str())?.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return None;
    }
    let host = v.pointer("/node/playlist").and_then(|s| s.as_str())?.trim().trim_end_matches('/');
    if host.is_empty() || host.contains(' ') || host.contains('@') {
        return None;
    }
    let base = if host.starts_with("http://") || host.starts_with("https://") {
        host.to_string()
    } else if host.contains('/') || host.contains('\\') {
        return None;
    } else {
        format!("https://{host}")
    };
    Some(format!("{base}/{}/playlist.m3u8", encode_path_seg(id)))
}

fn extract_json_object(s: &str) -> Option<&str> {
    let start = s.find('{')?;
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escape = false;
    for i in start..bytes.len() {
        let c = bytes[i];
        if in_str {
            if escape {
                escape = false;
            } else if c == b'\\' {
                escape = true;
            } else if c == b'"' {
                in_str = false;
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// yt-dlp puts `name=value; Domain=…; Path=…; Secure` in each format's `cookies`.
/// The HTTP engine needs only the name/value pairs.
fn cookie_header_from_ytdlp(raw: &str) -> String {
    const ATTRS: &[&str] = &["domain", "path", "expires", "max-age", "secure", "httponly", "samesite", "version"];
    raw.split(';')
        .filter_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            let name = name.trim();
            if name.is_empty() || ATTRS.iter().any(|a| name.eq_ignore_ascii_case(a)) {
                return None;
            }
            Some(format!("{name}={}", value.trim()))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn encode_path_seg(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `(media_url, referrer)`. Referrer is the embed page when the URL was rewritten.
async fn prepare_page(page_url: &str, cookies: &str) -> (String, String) {
    if !is_embed_page(page_url) {
        return (page_url.to_string(), String::new());
    }
    match fetch_page_html(page_url, cookies).await {
        Ok(html) => match player_media_url(&html) {
            Some(media) => {
                crate::logutil::log_info(&format!("embed player → {media}"));
                (media, page_url.to_string())
            }
            None => (page_url.to_string(), String::new()),
        },
        Err(e) => {
            crate::logutil::log_warn(&format!("embed page fetch failed ({e})"));
            (page_url.to_string(), String::new())
        }
    }
}

async fn fetch_page_html(page_url: &str, cookies: &str) -> Result<String, VideoError> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| VideoError::Other(e.to_string()))?;
    let mut req = client.get(page_url).header(
        reqwest::header::USER_AGENT,
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
    );
    let cookies = cookies.trim();
    if !cookies.is_empty() {
        req = req.header(reqwest::header::COOKIE, cookies);
    }
    req = req.header(reqwest::header::REFERER, page_url);
    let text = req
        .send()
        .await
        .map_err(|e| VideoError::Other(e.to_string()))?
        .text()
        .await
        .map_err(|e| VideoError::Other(e.to_string()))?;
    Ok(text.chars().take(512_000).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_formats_picks_heights() {
        let json = r#"{
          "formats": [
            {"format_id": "137", "height": 1080, "vcodec": "avc1", "acodec": "none"},
            {"format_id": "136", "height": 720, "vcodec": "avc1", "acodec": "none"},
            {"format_id": "140", "height": null, "vcodec": "none", "acodec": "mp4a"}
          ]
        }"#;
        let formats = parse_yt_dlp_json(json).unwrap();
        assert!(formats.iter().any(|f| f.label == "Best"));
        assert!(formats.iter().any(|f| f.height == Some(1080)));
        assert!(formats.iter().any(|f| f.height == Some(720)));
        assert!(formats.iter().any(|f| f.is_audio_only));
    }

    #[test]
    fn parse_percent_from_yt_dlp_line() {
        assert!((parse_percent("[download]  45.2% of 10MiB").unwrap() - 0.452).abs() < 0.001);
    }

    #[test]
    fn resolved_merge_formats() {
        let json = r#"{
          "title": "Clip",
          "requested_formats": [
            {"format_id": "137", "url": "https://rr1.googlevideo.com/v?id=1", "ext": "mp4", "protocol": "https",
             "filesize": 1000000, "http_headers": {"User-Agent": "UA/1", "Referer": "https://www.youtube.com/"},
             "downloader_options": {"http_chunk_size": 10485760}},
            {"format_id": "140", "url": "https://rr1.googlevideo.com/a?id=2", "ext": "m4a", "protocol": "https",
             "filesize_approx": 50000.7, "http_headers": {"User-Agent": "UA/1"}}
          ]
        }"#;
        let parts = parse_resolved(json).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].format_id, "137");
        assert_eq!(parts[0].user_agent, "UA/1");
        assert_eq!(parts[0].referer, "https://www.youtube.com/");
        assert_eq!(parts[0].filesize, Some(1_000_000));
        assert_eq!(parts[0].chunk_size, Some(10_485_760));
        assert_eq!(parts[1].filesize, Some(50_000));
        assert!(parts.iter().all(|p| p.is_direct()));
        assert_eq!(merge_container(&parts), "mp4");
    }

    #[test]
    fn resolved_single_and_manifest_formats() {
        let single = r#"{"format_id": "hd", "url": "https://video.fbcdn.net/x.mp4", "ext": "mp4", "protocol": "https"}"#;
        let p = parse_resolved(single).unwrap();
        assert_eq!(p.len(), 1);
        assert!(p[0].is_direct());
        let hls = r#"{"format_id": "hls-720", "url": "https://x/master.m3u8", "ext": "mp4", "protocol": "m3u8_native"}"#;
        assert!(!parse_resolved(hls).unwrap()[0].is_direct());
        assert!(parse_resolved("not json").is_none());
        assert!(parse_resolved(r#"{"title": "no url"}"#).is_none());
    }

    #[test]
    fn merge_target_follows_the_chosen_extension() {
        let part = |ext: &str| StreamPart {
            format_id: String::new(), url: String::new(), ext: ext.into(), protocol: "https".into(),
            user_agent: String::new(), referer: String::new(), filesize: None, chunk_size: None, cookies: String::new(),
        };
        let yt = [part("webm"), part("webm")];
        assert_eq!(merge_target(&yt, Some("mp4")), "mp4", "user picked .mp4 → .mp4 (was .webm)");
        assert_eq!(merge_target(&yt, Some("MKV")), "mkv");
        assert_eq!(merge_target(&[part("mp4"), part("webm")], Some("webm")), "mkv", "h264 can't go in webm");
        assert_eq!(merge_target(&yt, Some("webm")), "webm");
        assert_eq!(merge_target(&yt, None), "webm");
        assert_eq!(merge_target(&yt, Some("avi")), "webm", "unknown → natural container");
    }

    #[test]
    fn merge_container_choices() {
        let part = |ext: &str| StreamPart {
            format_id: String::new(), url: String::new(), ext: ext.into(), protocol: "https".into(),
            user_agent: String::new(), referer: String::new(), filesize: None, chunk_size: None, cookies: String::new(),
        };
        assert_eq!(merge_container(&[part("webm"), part("webm")]), "webm");
        assert_eq!(merge_container(&[part("mp4"), part("webm")]), "mkv");
        assert_eq!(merge_container(&[part("mp4")]), "mp4");
        assert_eq!(merge_container(&[part("webm")]), "webm");
    }

    #[test]
    fn direct_stream_downloads_with_many_connections_and_reports_bytes() {
        use crate::engine::downloader::tests::{body, serve, ServerCfg};
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        let dir = std::env::temp_dir().join(format!("fd_vid_{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = Arc::new(body(5 * 1024 * 1024));
        let (out, events, stats) = rt.block_on(async {
            let (url, stats) = serve(ServerCfg { advertise_ranges: true, honour_ranges: true, ..Default::default() }, Arc::clone(&data)).await;
            let part = StreamPart {
                format_id: "18".into(), url, ext: "mp4".into(), protocol: "https".into(),
                user_agent: "UA".into(), referer: String::new(), filesize: Some(5 * 1024 * 1024), chunk_size: Some(512 * 1024), cookies: String::new(),
            };
            let opts = VideoDownloadOpts {
                page_url: "https://example.com/watch".into(), format_id: "18".into(), cookies: String::new(),
                referrer: String::new(), output_dir: dir.clone(), filename_hint: "Clip.mp4".into(),
                threads: 4, cancel: Arc::new(AtomicBool::new(false)), own_limit: Default::default(),
            };
            let mut events: Vec<VideoProgress> = Vec::new();
            let svc = VideoService::new();
            let out = svc.download_parts(&opts, &[part], "fd_test", &mut |p| events.push(p)).await;
            (out, events, stats)
        });
        let out = out.expect("downloaded");
        assert_eq!(std::fs::read(&out).unwrap(), *data, "byte-exact output");
        let last = events.last().unwrap();
        assert_eq!(last.downloaded, 5 * 1024 * 1024, "bytes reported (list no longer shows 0 B)");
        assert_eq!(last.total, 5 * 1024 * 1024);
        assert!(events.iter().any(|e| e.chunks.len() == 4), "per-connection rows reported");
        assert!(events.iter().all(|e| e.chunks.len() <= 4), "never more rows than connections");
        assert!(stats.max_live.load(Ordering::SeqCst) >= 2, "parallel connections");
        assert!(stats.range_requests.load(Ordering::SeqCst) > 0);
        assert!(stats.range_requests.load(Ordering::SeqCst) >= 10, "capped range requests (512 KB)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connection_budget_is_shared_between_streams() {
        let mb = 1024 * 1024;
        // 8 connections, 90 MB video + 10 MB audio → 7 + 1.
        assert_eq!(split_connections(8, &[Some(90 * mb), Some(10 * mb)]), vec![7, 1]);
        // Never exceeds the budget, every stream gets at least one.
        for budget in 1..=32 {
            let v = split_connections(budget, &[Some(50 * mb), Some(50 * mb)]);
            assert!(v.iter().all(|&n| n >= 1));
            assert!(v.iter().sum::<usize>() <= budget.max(2), "budget {budget}: {v:?}");
        }
        assert_eq!(split_connections(16, &[Some(10 * mb)]), vec![16]);
        // Unknown sizes → video favoured.
        assert_eq!(split_connections(8, &[None, None]), vec![6, 2]);
    }

    #[test]
    fn total_bytes_from_progress_line() {
        assert_eq!(parse_total_bytes("[download]  45.2% of   10.00MiB at  1.50MiB/s ETA 00:04"), Some(10 * 1024 * 1024));
        assert_eq!(parse_total_bytes("[download]  12.0% of ~ 1.50GiB at 3MiB/s"), Some(1610612736));
        assert_eq!(parse_total_bytes("[download] 100% of  512.00KiB in 00:01"), Some(512 * 1024));
        assert_eq!(parse_total_bytes("[Merger] Merging formats"), None);
    }

    #[test]
    fn parse_speed_from_yt_dlp_line() {
        let bps = parse_speed_bps("[download]  45.2% of 10.00MiB at  1.50MiB/s ETA 00:04").unwrap();
        assert!((bps as f64 - 1.5 * 1024.0 * 1024.0).abs() < 1024.0);
    }

    #[test]
    fn embed_player_config_becomes_playlist_not_an_advert() {
        let html = r#"<script>window.PLAYER_CONFIG = {"adverts":{"video":{"list":[{"mp4Url":"https://cdn.example/ad.mp4"}]}},"vdoId":"iM_ZQr6wf-wux","node":{"static":"static.vdohls.com","playlist":"vdohls.com"}};</script>"#;
        assert_eq!(
            player_media_url(html).as_deref(),
            Some("https://vdohls.com/iM_ZQr6wf-wux/playlist.m3u8")
        );
        let direct = r#"window.PLAYER_CONFIG = {"sources":"https://cdn.example/master.m3u8","vdoId":"abc","node":{"playlist":"vdohls.com"}};"#;
        assert_eq!(
            player_media_url(direct).as_deref(),
            Some("https://cdn.example/master.m3u8")
        );
        assert!(player_media_url("<html>no player</html>").is_none());
    }

    #[test]
    fn cookies_are_scoped_to_the_registrable_domain() {
        let body = netscape_cookie_file(
            "https://www.tiktok.com/@tuuryarec/video/1",
            "sessionid=abc; ttwid=1%7Cxyz",
        )
        .unwrap();
        assert!(body.contains(".tiktok.com\tTRUE\t/\tTRUE\t0\tsessionid\tabc"));
        assert!(body.contains("ttwid\t1%7Cxyz"));
        assert!(!body.contains("www.tiktok.com"));
        let uk = netscape_cookie_file("https://player.example.co.uk/embed/1", "a=b").unwrap();
        assert!(uk.lines().any(|l| l.starts_with(".example.co.uk\t")));
        assert!(netscape_cookie_file("https://example.com/v", "   ").is_none());
    }

    #[test]
    fn ytdlp_stream_cookies_drop_domain_attributes() {
        let header = cookie_header_from_ytdlp(
            "ttwid=abc; Domain=.tiktok.com; Path=/; Secure; Expires=123; tt_chain_token=\"xyz\"; Domain=.tiktok.com; Path=/",
        );
        assert_eq!(header, "ttwid=abc; tt_chain_token=\"xyz\"");
        assert!(cookie_header_from_ytdlp("").is_empty());
    }

    #[test]
    fn windows_verbatim_prefix_does_not_hide_the_same_ffmpeg() {
        let plain = PathBuf::from(r"C:\Users\Computer\AppData\Local\Programs\FastDownloader\tools\ffmpeg.exe");
        let verbatim = PathBuf::from(r"\\?\C:\Users\Computer\AppData\Local\Programs\FastDownloader\tools\ffmpeg.exe");
        assert!(paths_equal(&plain, &verbatim));
        assert!(paths_equal(&verbatim, &plain));
        assert!(!paths_equal(&plain, &PathBuf::from(r"C:\ffmpeg\ffmpeg.exe")));
    }

    #[test]
    fn partial_files_are_removed_and_the_finished_file_stays() {
        let dir = std::env::temp_dir().join(format!(
            "fd_part_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stem = "fd_123";
        std::fs::write(dir.join("fd_123.mp4"), b"ok").unwrap();
        std::fs::write(dir.join("fd_123.mp4.part"), b"x").unwrap();
        std::fs::write(dir.join("fd_123.f308.webm.part"), b"x").unwrap();
        std::fs::write(dir.join("fd_999.mp4.part"), b"keep").unwrap();
        remove_partials(&dir, stem);
        assert!(dir.join("fd_123.mp4").is_file());
        assert!(!dir.join("fd_123.mp4.part").exists());
        assert!(!dir.join("fd_123.f308.webm.part").exists());
        assert!(dir.join("fd_999.mp4.part").is_file(), "another download's part stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ytdlp_work_dir_is_writable_and_not_system32() {
        let dir = ytdlp_work_dir();
        let probe = dir.join("fd_probe.tmp");
        std::fs::write(&probe, b"ok").unwrap();
        std::fs::remove_file(&probe).unwrap();
        let lower = dir.to_string_lossy().to_ascii_lowercase();
        assert!(!lower.contains("system32"), "{dir:?}");
    }
}
