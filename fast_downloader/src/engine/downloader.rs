use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use anyhow::Result;
use futures_util::StreamExt;
use reqwest::header::{HeaderValue, ACCEPT, ACCEPT_ENCODING, COOKIE, RANGE, REFERER, USER_AGENT};

use crate::engine::storage::StorageWriter;

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadStatus {
    Queued,
    Connecting,
    Downloading,
    Merging,
    Paused,
    Completed,
    Error(String),
}

impl DownloadStatus {
    pub fn as_str(&self) -> &str {
        match self {
            DownloadStatus::Queued => "Queued",
            DownloadStatus::Connecting => "Connecting",
            DownloadStatus::Downloading => "Downloading",
            DownloadStatus::Merging => "Merging",
            DownloadStatus::Paused => "Paused",
            DownloadStatus::Completed => "Completed",
            DownloadStatus::Error(_) => "Error",
        }
    }
}

/// Smallest segment worth its own connection.
const MIN_SEGMENT_BYTES: u64 = 1024 * 1024;
/// Reconnect attempts per segment before giving up (counter resets after data arrives).
const MAX_SEGMENT_RETRIES: u32 = 8;

fn retry_delay(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_millis((400 * attempt as u64).min(5_000))
}

#[derive(Debug, Clone)]
pub struct ChunkProgress {
    pub id: usize,
    pub progress: f32, // 0.0 to 1.0
    /// Bytes received by this split chunk so far.
    pub downloaded: u64,
    /// Bytes assigned to this split chunk.
    pub size: u64,
}

/// Per-download speed cap (progress window › Speed Limiter), on top of the
/// global limit. Shared with a video job's stream tasks so the cap covers both.
#[derive(Debug, Default)]
pub struct TaskLimit {
    /// Bytes/sec, 0 = no cap.
    pub bps: AtomicU64,
    next_free: Mutex<Option<std::time::Instant>>,
}

impl TaskLimit {
    /// How long to wait after receiving `bytes` (0 when no cap).
    pub fn reserve(&self, bytes: u64) -> std::time::Duration {
        let bps = self.bps.load(Ordering::Relaxed);
        if bps == 0 {
            return std::time::Duration::ZERO;
        }
        let mut next = self.next_free.lock().unwrap();
        crate::limiter::reserve_slot(&mut next, std::time::Instant::now(), bytes, bps)
    }
}

pub struct DownloadTask {
    pub id: String,
    pub url: String,
    pub filename: String,
    pub save_path: PathBuf,
    pub total_size: Arc<AtomicU64>,
    pub downloaded_bytes: Arc<AtomicU64>,
    pub current_speed: Arc<AtomicU64>,
    pub status: Arc<Mutex<DownloadStatus>>,
    pub pause_flag: Arc<AtomicBool>,
    pub threads: usize,
    pub cookies: String,
    pub referrer: String,
    pub user_agent: Mutex<String>,
    pub category: String,
    pub created_at: String,
    pub chunks_progress: Arc<Mutex<Vec<ChunkProgress>>>,
    /// Shared global speed limit (bytes/sec). 0 = unlimited.
    pub speed_limit_bps: Arc<AtomicU64>,
    /// When true, `current_speed` / `progress_bps` come from yt-dlp (don't overwrite from byte deltas).
    pub external_progress: AtomicBool,
    /// UI progress in basis points (0..=10000) when total_size is unknown (video jobs).
    pub progress_bps: AtomicU32,
    /// Real file on disk when it differs from `save_path` (see `file_path`).
    pub actual_path: Mutex<Option<PathBuf>>,
    /// Server answered byte ranges (pause/resume and split chunks possible).
    pub resume_supported: AtomicBool,
    /// Max bytes per HTTP range request (0 = whole segment). YouTube needs ~10 MB.
    pub max_request_bytes: AtomicU64,
    /// yt-dlp format selector for video jobs (empty for plain HTTP tasks).
    pub video_format: Mutex<String>,
    /// How many times an idle connection took over half of a slower segment.
    pub splits: AtomicU32,
    /// Connections currently open / the most ever open at once (≤ threads).
    pub open_connections: AtomicU32,
    pub peak_connections: AtomicU32,
    /// This download's own speed cap (see `TaskLimit`).
    pub own_limit: Arc<TaskLimit>,
}

/// Counts an open HTTP connection for the lifetime of a response.
struct ConnGauge<'a>(&'a DownloadTask);
impl<'a> ConnGauge<'a> {
    fn new(t: &'a DownloadTask) -> Self {
        let now = t.open_connections.fetch_add(1, Ordering::SeqCst) + 1;
        t.peak_connections.fetch_max(now, Ordering::SeqCst);
        Self(t)
    }
}
impl Drop for ConnGauge<'_> {
    fn drop(&mut self) {
        self.0.open_connections.fetch_sub(1, Ordering::SeqCst);
    }
}

impl DownloadTask {
    /// Where the file really is on disk (a server `Content-Disposition` name or a
    /// yt-dlp output name can differ from the planned `save_path`).
    pub fn file_path(&self) -> PathBuf {
        self.actual_path
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| self.save_path.clone())
    }

    pub fn set_actual_path(&self, path: PathBuf) {
        *self.actual_path.lock().unwrap() = Some(path);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        url: String,
        filename: String,
        save_path: PathBuf,
        threads: usize,
        cookies: String,
        referrer: String,
        category: String,
    ) -> Self {
        Self {
            id,
            url,
            filename,
            save_path,
            total_size: Arc::new(AtomicU64::new(0)),
            downloaded_bytes: Arc::new(AtomicU64::new(0)),
            current_speed: Arc::new(AtomicU64::new(0)),
            status: Arc::new(Mutex::new(DownloadStatus::Queued)),
            pause_flag: Arc::new(AtomicBool::new(false)),
            threads: threads.clamp(1, 32),
            cookies,
            referrer,
            user_agent: Mutex::new(String::new()),
            category,
            created_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            chunks_progress: Arc::new(Mutex::new(Vec::new())),
            speed_limit_bps: Arc::new(AtomicU64::new(0)),
            external_progress: AtomicBool::new(false),
            progress_bps: AtomicU32::new(0),
            actual_path: Mutex::new(None),
            resume_supported: AtomicBool::new(false),
            max_request_bytes: AtomicU64::new(0),
            video_format: Mutex::new(String::new()),
            splits: AtomicU32::new(0),
            open_connections: AtomicU32::new(0),
            peak_connections: AtomicU32::new(0),
            own_limit: Arc::new(TaskLimit::default()),
        }
    }

    async fn throttle(&self, bytes_just_written: u64) {
        // One process-wide pacer: the limit caps the aggregate rate of every
        // connection of every task (Smart Speed Limiter, Master Spec §6.4).
        let limit = self.speed_limit_bps.load(Ordering::Relaxed);
        crate::limiter::pace(bytes_just_written, limit).await;
        let own = self.own_limit.reserve(bytes_just_written);
        if !own.is_zero() {
            tokio::time::sleep(own).await;
        }
    }

    pub fn build_client(&self) -> Result<reqwest::Client> {
        // No total deadline — a 45s timeout was aborting large files mid-download.
        // read_timeout only fires when the socket goes idle. HTTP/1.1 so each
        // segment gets its own TCP connection (HTTP/2 would multiplex them into one).
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(10))
            .connect_timeout(std::time::Duration::from_secs(20))
            .read_timeout(std::time::Duration::from_secs(60))
            .pool_max_idle_per_host(32)
            .tcp_nodelay(true)
            .http1_only();
        let proxy = crate::engine::net_config::get().proxy;
        let client = if proxy.trim().is_empty() {
            client
        } else {
            match reqwest::Proxy::all(proxy.trim()) {
                Ok(p) => client.proxy(p),
                Err(e) => {
                    crate::logutil::log_warn(&format!("ignoring invalid proxy '{proxy}': {e}"));
                    client
                }
            }
        };
        Ok(client.build()?)
    }

    pub fn apply_headers(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let net = crate::engine::net_config::get();
        let mut ua = self.user_agent.lock().unwrap().clone();
        if ua.trim().is_empty() {
            ua = net.user_agent.clone();
        }
        let mut r = req
            .header(USER_AGENT, if ua.trim().is_empty() { BROWSER_UA } else { ua.trim() })
            .header(ACCEPT, "*/*")
            .header(ACCEPT_ENCODING, "identity")
            .header(
                reqwest::header::ACCEPT_LANGUAGE,
                "en-US,en;q=0.9,th;q=0.8",
            );

        let referer = if !self.referrer.trim().is_empty() {
            self.referrer.trim().to_string()
        } else if let Some(id) = crate::drive::extract_drive_file_id(&self.url) {
            format!("https://drive.google.com/file/d/{id}/view")
        } else {
            String::new()
        };
        if !referer.is_empty() {
            if let Ok(v) = HeaderValue::from_str(&referer) {
                r = r.header(REFERER, v);
            } else {
                crate::logutil::log_warn("referrer header rejected (invalid chars)");
            }
        }
        let cookies = if self.cookies.trim().is_empty() {
            crate::engine::net_config::cookie_for_url(&net.site_logins, &self.url).unwrap_or_default()
        } else {
            self.cookies.clone()
        };
        if !cookies.trim().is_empty() {
            // HTTP headers must be ASCII — strip anything that would drop the whole Cookie.
            let cleaned: String = cookies
                .chars()
                .filter(|c| *c == '\t' || (' '..='~').contains(c))
                .collect();
            match HeaderValue::from_str(cleaned.trim()) {
                Ok(v) => r = r.header(COOKIE, v),
                Err(_) => {
                    crate::logutil::log_warn("cookie header rejected after sanitize");
                }
            }
        }
        r
    }

    pub async fn start(self: Arc<Self>) -> Result<()> {
        {
            let mut st = self.status.lock().unwrap();
            if *st == DownloadStatus::Completed {
                return Ok(());
            }
            *st = DownloadStatus::Connecting;
        }

        // Google Drive share links → direct export URL (cookies still applied).
        let resolved = crate::drive::normalize_download_url(&self.url);
        if resolved != self.url {
            // Keep original for display; download uses resolved via local binding below.
        }
        let download_url = resolved;
        let drive_id = crate::drive::extract_drive_file_id(&download_url);
        let is_drive = crate::drive::is_google_drive_url(&download_url);

        let cookie_names: Vec<&str> = self
            .cookies
            .split(';')
            .filter_map(|p| {
                let name = p.trim().split('=').next()?.trim();
                if name.is_empty() { None } else { Some(name) }
            })
            .collect();
        crate::logutil::log_info(&format!(
            "http download start id={} drive={} cookies_len={} cookie_names={cookie_names:?} referrer_len={} ua_len={} url='{}'",
            self.id,
            is_drive,
            self.cookies.len(),
            self.referrer.len(),
            self.user_agent.lock().unwrap().len(),
            download_url
        ));

        let client = self.build_client()?;

        // Probe server for Content-Length and Range support
        let mut detected_len = 0u64;
        let mut accept_ranges = false;

        // Drive often breaks on HEAD / Range — skip probe and stream.
        if !is_drive {
            let head_req = self.apply_headers(client.head(&download_url));
            if let Ok(resp) = head_req.send().await
                && resp.status().is_success()
            {
                if let Some(cl) = resp.content_length() {
                    detected_len = cl;
                }
                if let Some(ar) = resp.headers().get("accept-ranges")
                    && let Ok(s) = ar.to_str()
                    && s.to_lowercase().contains("bytes")
                {
                    accept_ranges = true;
                }
            }

            // Many servers honour Range without advertising Accept-Ranges in HEAD.
            if detected_len == 0 || !accept_ranges {
                let range_req = self
                    .apply_headers(client.get(&download_url).header(RANGE, "bytes=0-0"));
                if let Ok(resp) = range_req.send().await {
                    if resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
                        accept_ranges = true;
                        if let Some(cr) = resp.headers().get("content-range")
                            && let Ok(s) = cr.to_str()
                            && let Some(pos) = s.rfind('/')
                            && let Ok(total) = s[pos + 1..].trim().parse::<u64>()
                        {
                            detected_len = total;
                        }
                    } else if resp.status().is_success()
                        && let Some(cl) = resp.content_length()
                    {
                        detected_len = cl;
                    }
                }
            }
        }

        self.total_size.store(detected_len, Ordering::Relaxed);
        self.resume_supported.store(accept_ranges, Ordering::Relaxed);

        {
            let mut st = self.status.lock().unwrap();
            *st = DownloadStatus::Downloading;
        }

        if detected_len > 0 && accept_ranges && detected_len >= MIN_SEGMENT_BYTES && !is_drive {
            let seg_res = self
                .download_segmented_url(client.clone(), detected_len, &download_url)
                .await;
            if let Err(e) = seg_res
                && !self.pause_flag.load(Ordering::Relaxed)
            {
                eprintln!("Segmented download failed: {:?}, falling back to single stream...", e);
                self.downloaded_bytes.store(0, Ordering::Relaxed);
                self.download_single_stream_url(client, &download_url, drive_id.as_deref())
                    .await?;
            }
        } else {
            self.download_single_stream_url(client, &download_url, drive_id.as_deref())
                .await?;
        }

        Ok(())
    }

    async fn download_segmented_url(
        self: &Arc<Self>,
        client: reqwest::Client,
        total_size: u64,
        url: &str,
    ) -> Result<()> {
        use crate::engine::segmenter::{initial_segments, steal, steal_min_split};

        StorageWriter::preallocate(&self.save_path, total_size)?;
        let segs = initial_segments(total_size, self.threads.clamp(1, 32), MIN_SEGMENT_BYTES);
        self.downloaded_bytes.store(0, Ordering::Relaxed);
        {
            let mut prog = self.chunks_progress.lock().unwrap();
            prog.clear();
            for s in &segs {
                prog.push(ChunkProgress { id: s.id, progress: 0.0, downloaded: 0, size: s.size() });
            }
        }
        crate::logutil::log_info(&format!(
            "segmented start id={} connections={} bytes={total_size} cap={}",
            self.id,
            segs.len(),
            self.max_request_bytes.load(Ordering::Relaxed)
        ));
        let n = segs.len();
        let min_split = steal_min_split(total_size, n);
        let plan = Arc::new(Mutex::new(segs));

        let mut handles = Vec::new();
        // One worker = one connection = one UI row (rows never exceed `threads`);
        // a worker that finishes early takes half of the slowest remaining segment.
        for worker in 0..n {
            let task = Arc::clone(self);
            let client = client.clone();
            let url = url.to_string();
            let plan = Arc::clone(&plan);
            handles.push(tokio::spawn(async move {
                let mut idx = worker;
                loop {
                    task.download_segment(&client, &url, &plan, idx, worker).await?;
                    if task.pause_flag.load(Ordering::Relaxed) {
                        return Ok::<(), anyhow::Error>(());
                    }
                    let next = {
                        let mut segs = plan.lock().unwrap();
                        segs[idx].active = false;
                        let stolen = steal(&mut segs, min_split);
                        if let Some(new_idx) = stolen {
                            segs[new_idx].owner = worker;
                            task.splits.fetch_add(1, Ordering::Relaxed);
                            let new_start = segs[new_idx].start;
                            let taken = segs[new_idx].size();
                            let victim = segs.iter().find(|s| s.end + 1 == new_start).map(|s| s.owner);
                            // Rows are per connection and cumulative: the victim's row loses
                            // the tail it gave away, this row grows by it (never resets to 0).
                            let mut prog = task.chunks_progress.lock().unwrap();
                            if let Some(owner) = victim
                                && let Some(e) = prog.iter_mut().find(|e| e.id == owner)
                            {
                                e.size = e.size.saturating_sub(taken).max(e.downloaded);
                                e.progress = (e.downloaded as f32 / e.size.max(1) as f32).clamp(0.0, 1.0);
                            }
                            if let Some(e) = prog.iter_mut().find(|e| e.id == worker) {
                                e.size = e.downloaded + taken;
                                e.progress = (e.downloaded as f32 / e.size.max(1) as f32).clamp(0.0, 1.0);
                            }
                        }
                        stolen
                    };
                    match next {
                        Some(n) => idx = n,
                        None => return Ok(()),
                    }
                }
            }));
        }

        let mut first_err: Option<String> = None;
        for h in handles {
            match h.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    crate::logutil::log_warn(&format!("segment worker id={}: {e:#}", self.id));
                    // One dead connection must not stall the rest: its range gets stolen.
                    first_err.get_or_insert(format!("{e:#}"));
                }
                Err(e) => {
                    first_err.get_or_insert(format!("worker panic: {e}"));
                }
            }
        }

        let all_done = plan.lock().unwrap().iter().all(|s| s.done());
        let mut st = self.status.lock().unwrap();
        if self.pause_flag.load(Ordering::Relaxed) {
            *st = DownloadStatus::Paused;
        } else if all_done {
            *st = DownloadStatus::Completed;
        } else {
            *st = DownloadStatus::Error("Segmented download incomplete".into());
            anyhow::bail!(
                "segmented download incomplete ({} of {total_size} bytes): {}",
                self.downloaded_bytes.load(Ordering::Relaxed),
                first_err.unwrap_or_default()
            );
        }
        Ok(())
    }

    /// Download one segment (its `end` may shrink while running when another
    /// worker steals the tail). Reconnects on network errors, IDM-style.
    async fn download_segment(
        self: &Arc<Self>,
        client: &reqwest::Client,
        url: &str,
        plan: &Arc<Mutex<Vec<crate::engine::segmenter::Segment>>>,
        idx: usize,
        row: usize,
    ) -> Result<()> {
        use crate::engine::segmenter::request_end;

        let file = std::fs::OpenOptions::new().write(true).open(&self.save_path)?;
        // Bytes this connection fetched before this segment (rows are cumulative).
        let base = {
            let seg_done = plan.lock().unwrap()[idx].downloaded();
            let prog = self.chunks_progress.lock().unwrap();
            prog.iter().find(|e| e.id == row).map(|e| e.downloaded).unwrap_or(0).saturating_sub(seg_done)
        };
        let mut failures = 0u32;
        loop {
            if self.pause_flag.load(Ordering::Relaxed) {
                return Ok(());
            }
            let (pos, end) = {
                let segs = plan.lock().unwrap();
                (segs[idx].pos, segs[idx].end)
            };
            if pos > end {
                return Ok(());
            }
            let cap = match self.max_request_bytes.load(Ordering::Relaxed) {
                0 => None,
                c => Some(c),
            };
            let req_end = request_end(pos, end, cap);
            let range = format!("bytes={pos}-{req_end}");
            let _conn = ConnGauge::new(self);
            let resp = self
                .apply_headers(client.get(url).header(RANGE, HeaderValue::from_str(&range)?))
                .send()
                .await;
            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    failures += 1;
                    if failures > MAX_SEGMENT_RETRIES {
                        anyhow::bail!("connection failed {failures}×: {e}");
                    }
                    tokio::time::sleep(retry_delay(failures)).await;
                    continue;
                }
            };
            let status = resp.status();
            if status.is_server_error() || status.as_u16() == 429 || status.as_u16() == 408 {
                failures += 1;
                if failures > MAX_SEGMENT_RETRIES {
                    anyhow::bail!("HTTP {status} after {failures} retries");
                }
                tokio::time::sleep(retry_delay(failures)).await;
                continue;
            }
            if status != reqwest::StatusCode::PARTIAL_CONTENT {
                // 200 = server ignored Range (can't split); 4xx = link refused.
                anyhow::bail!("range request answered HTTP {status}");
            }

            let mut stream = resp.bytes_stream();
            let mut got_data = false;
            let mut stream_error = None;
            while let Some(item) = stream.next().await {
                if self.pause_flag.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let data = match item {
                    Ok(d) => d,
                    Err(e) => {
                        stream_error = Some(e);
                        break;
                    }
                };
                // Reserve the bytes we own before writing: a concurrent steal may
                // have moved `end` below this packet's tail.
                let (write_at, write_len, seg_size, seg_done) = {
                    let mut segs = plan.lock().unwrap();
                    let seg = &mut segs[idx];
                    let room = if seg.pos > seg.end { 0 } else { seg.end + 1 - seg.pos };
                    let len = (data.len() as u64).min(room);
                    let at = seg.pos;
                    seg.pos += len;
                    (at, len, seg.size(), seg.downloaded())
                };
                if write_len == 0 {
                    return Ok(()); // segment finished (tail was stolen)
                }
                let bytes = &data[..write_len as usize];
                #[cfg(windows)]
                {
                    use std::os::windows::fs::FileExt;
                    let mut off = 0usize;
                    while off < bytes.len() {
                        off += file.seek_write(&bytes[off..], write_at + off as u64)?;
                    }
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::FileExt;
                    file.write_all_at(bytes, write_at)?;
                }
                got_data = true;
                self.downloaded_bytes.fetch_add(write_len, Ordering::Relaxed);
                {
                    let mut prog = self.chunks_progress.lock().unwrap();
                    if let Some(e) = prog.iter_mut().find(|e| e.id == row) {
                        e.downloaded = base + seg_done;
                        e.size = base + seg_size;
                        e.progress = (e.downloaded as f32 / e.size.max(1) as f32).clamp(0.0, 1.0);
                    }
                }
                self.throttle(write_len).await;
                if write_at + write_len > req_end {
                    break; // this request's range is complete
                }
            }
            if got_data {
                failures = 0;
            }
            if let Some(e) = stream_error {
                failures += 1;
                if failures > MAX_SEGMENT_RETRIES {
                    anyhow::bail!("stream broke {failures}×: {e}");
                }
                tokio::time::sleep(retry_delay(failures)).await;
            }
        }
    }

    async fn download_single_stream_url(
        self: &Arc<Self>,
        client: reqwest::Client,
        url: &str,
        drive_id: Option<&str>,
    ) -> Result<()> {
        if let Some(parent) = self.save_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let candidates = if drive_id.is_some() {
            crate::drive::drive_url_candidates(url)
        } else {
            vec![url.to_string()]
        };

        let mut resp_opt = None;
        let mut chosen_url = String::new();
        let mut last_err = String::new();
        for candidate in candidates {
            let mut active_url = candidate;
            crate::logutil::log_debug(&format!(
                "GET try id={} url='{active_url}'",
                self.id
            ));
            let req = self.apply_headers(client.get(&active_url));
            let Ok(resp) = req.send().await else {
                last_err = "network error".into();
                crate::logutil::log_warn(&format!("GET network error id={}", self.id));
                continue;
            };
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let snippet: String = body
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(160)
                    .collect();
                last_err = format!("HTTP {status}");
                crate::logutil::log_warn(&format!(
                    "GET failed id={} status={status} url='{active_url}' body='{snippet}'",
                    self.id
                ));
                continue;
            }

            let ctype = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();

            if ctype.contains("text/html") {
                if let Some(id) = drive_id {
                    let html = resp.text().await.unwrap_or_default();
                    let snippet: String = html
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(240)
                        .collect();
                    crate::logutil::log_warn(&format!(
                        "Drive HTML id={} url='{active_url}' body='{snippet}'",
                        self.id
                    ));
                    if let Some(next) = crate::drive::drive_confirm_url_from_html(&html, id) {
                        active_url = next;
                        match self.apply_headers(client.get(&active_url)).send().await {
                            Ok(r2) if r2.status().is_success() => {
                                let ctype2 = r2
                                    .headers()
                                    .get(reqwest::header::CONTENT_TYPE)
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("")
                                    .to_ascii_lowercase();
                                if ctype2.contains("text/html") {
                                    last_err = "Drive still returned HTML after confirm".into();
                                    continue;
                                }
                                chosen_url = active_url.clone();
                                resp_opt = Some(r2);
                                break;
                            }
                            Ok(r2) => {
                                last_err = format!("HTTP {}", r2.status());
                                continue;
                            }
                            Err(_) => {
                                last_err = "confirm retry failed".into();
                                continue;
                            }
                        }
                    } else {
                        last_err = "Drive confirmation page could not be parsed".into();
                        continue;
                    }
                } else {
                    last_err = "unexpected HTML response".into();
                    continue;
                }
            } else {
                chosen_url = active_url.clone();
                resp_opt = Some(resp);
                break;
            }
        }

        let Some(resp) = resp_opt else {
            let mut st = self.status.lock().unwrap();
            *st = DownloadStatus::Error(if last_err.is_empty() {
                "Google Drive download failed".into()
            } else {
                last_err
            });
            return Ok(());
        };

        if let Some(cl) = resp.content_length()
            && cl > 0
        {
            self.total_size.store(cl, Ordering::Relaxed);
        }

        let total = self.total_size.load(Ordering::Relaxed);
        let mut accept_ranges = resp
            .headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("bytes");
        // Google Drive & many CDNs honour Range without saying so — ask directly.
        if !accept_ranges && total >= 2 * 1024 * 1024 && self.threads > 1 && !chosen_url.is_empty() {
            if let Ok(r) = self
                .apply_headers(client.get(&chosen_url).header(RANGE, "bytes=0-0"))
                .send()
                .await
            {
                accept_ranges = r.status() == reqwest::StatusCode::PARTIAL_CONTENT;
            }
        }
        if accept_ranges {
            self.resume_supported.store(true, Ordering::Relaxed);
        }
        // IDM-style: several TCP connections once the server advertises a size.
        let resp = if total >= 2 * 1024 * 1024 && accept_ranges && self.threads > 1 && !chosen_url.is_empty()
        {
            drop(resp);
            self.downloaded_bytes.store(0, Ordering::Relaxed);
            *self.status.lock().unwrap() = DownloadStatus::Downloading;
            crate::logutil::log_info(&format!(
                "segmented download id={} threads={} bytes={total} url='{chosen_url}'",
                self.id, self.threads
            ));
            match self.download_segmented_url(client.clone(), total, &chosen_url).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    crate::logutil::log_warn(&format!(
                        "segmented failed id={} ({e}); falling back to one connection",
                        self.id
                    ));
                    self.downloaded_bytes.store(0, Ordering::Relaxed);
                    *self.status.lock().unwrap() = DownloadStatus::Downloading;
                    let req = self.apply_headers(client.get(&chosen_url));
                    let Ok(again) = req.send().await else {
                        let mut st = self.status.lock().unwrap();
                        *st = DownloadStatus::Error("retry after segmented failed".into());
                        return Ok(());
                    };
                    if !again.status().is_success() {
                        let mut st = self.status.lock().unwrap();
                        *st = DownloadStatus::Error(format!("HTTP {}", again.status()));
                        return Ok(());
                    }
                    again
                }
            }
        } else {
            resp
        };

        // Rename target file when Content-Disposition has a real name.
        // Must sanitize: tracker/CDNs often send `:` / path segments that break Windows (os error 123).
        let mut save_path = self.save_path.clone();
        if let Some(cd) = resp.headers().get(reqwest::header::CONTENT_DISPOSITION)
            && let Ok(s) = cd.to_str()
            && let Some(name) = parse_content_disposition_filename(s)
            && let Some(parent) = save_path.parent()
        {
            let safe = crate::confirm_popup::sanitize_grab_filename(&name);
            if !safe.is_empty() && safe != "download" {
                let new_path = parent.join(&safe);
                crate::logutil::log_info(&format!(
                    "content-disposition rename id={} -> '{}'",
                    self.id, safe
                ));
                save_path = new_path;
                self.set_actual_path(save_path.clone());
            }
        }

        self.write_body_to(resp, &save_path).await?;
        let total_written = self.downloaded_bytes.load(Ordering::Relaxed);

        let mut st = self.status.lock().unwrap();
        if self.pause_flag.load(Ordering::Relaxed) {
            *st = DownloadStatus::Paused;
        } else if total_written > 0 {
            if self.total_size.load(Ordering::Relaxed) == 0 {
                self.total_size.store(total_written, Ordering::Relaxed);
            }
            *st = DownloadStatus::Completed;
        } else {
            *st = DownloadStatus::Error("Empty response from server".into());
        }

        Ok(())
    }

    async fn write_body_to(&self, resp: reqwest::Response, save_path: &std::path::Path) -> Result<()> {
        use std::io::{BufWriter, Write};

        if let Some(parent) = save_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(save_path)?;
        let mut file = BufWriter::with_capacity(1024 * 1024, file);
        let mut stream = resp.bytes_stream();
        while let Some(item) = stream.next().await {
            if self.pause_flag.load(Ordering::Relaxed) {
                break;
            }
            let data = item?;
            file.write_all(&data)?;
            let len = data.len() as u64;
            self.downloaded_bytes.fetch_add(len, Ordering::Relaxed);
            self.throttle(len).await;
        }
        file.flush()?;
        Ok(())
    }

    pub fn pause(&self) {
        self.pause_flag.store(true, Ordering::Relaxed);
    }
}

fn parse_content_disposition_filename(cd: &str) -> Option<String> {
    let mut raw = None;
    if let Some(rest) = cd.split("filename*=").nth(1) {
        let part = rest.split(';').next()?.trim();
        let name = part.split("''").nth(1).unwrap_or(part).trim_matches('"');
        if !name.is_empty() {
            raw = Some(percent_decode(name));
        }
    }
    if raw.is_none()
        && let Some(rest) = cd.split("filename=").nth(1)
    {
        let name = rest
            .split(';')
            .next()?
            .trim()
            .trim_matches('"')
            .to_string();
        if !name.is_empty() {
            raw = Some(name);
        }
    }
    let name = raw?;
    // Drop any directory components the server may have smuggled in.
    let leaf = std::path::Path::new(&name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(name.as_str())
        .to_string();
    if leaf.is_empty() {
        None
    } else {
        Some(leaf)
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(h) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(h, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Clone, Default)]
    pub(crate) struct ServerCfg {
        pub(crate) advertise_ranges: bool,
        pub(crate) honour_ranges: bool,
        /// Cut the first N range responses after 64 KB (simulated dropped connection).
        pub(crate) drop_first: usize,
        /// Delay per 32 KB written for responses that start at byte 0 (one slow connection).
        pub(crate) slow_start_ms: u64,
    }

    pub(crate) struct Stats {
        requests: AtomicUsize,
        pub(crate) range_requests: AtomicUsize,
        live: AtomicUsize,
        pub(crate) max_live: AtomicUsize,
        dropped: AtomicUsize,
    }

    pub(crate) fn body(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 % 251) as u8).collect()
    }

    pub(crate) async fn serve(cfg: ServerCfg, data: Arc<Vec<u8>>) -> (String, Arc<Stats>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stats = Arc::new(Stats {
            requests: AtomicUsize::new(0),
            range_requests: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
            max_live: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
        });
        let st = Arc::clone(&stats);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let cfg = cfg.clone();
                let data = Arc::clone(&data);
                let st = Arc::clone(&st);
                tokio::spawn(async move {
                    loop {
                        let mut req = Vec::new();
                        let mut buf = [0u8; 1024];
                        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                            match sock.read(&mut buf).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => req.extend_from_slice(&buf[..n]),
                            }
                        }
                        let text = String::from_utf8_lossy(&req).to_string();
                        st.requests.fetch_add(1, Ordering::SeqCst);
                        let head = text.starts_with("HEAD");
                        let range = text
                            .lines()
                            .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                            .and_then(|l| l.split('=').nth(1))
                            .and_then(|r| {
                                let (a, b) = r.trim().split_once('-')?;
                                Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
                            });
                        let total = data.len();
                        let (status, start, end) = match range {
                            Some((a, b)) if cfg.honour_ranges && a < total => {
                                st.range_requests.fetch_add(1, Ordering::SeqCst);
                                ("206 Partial Content", a, b.min(total - 1))
                            }
                            _ => ("200 OK", 0, total - 1),
                        };
                        let len = end + 1 - start;
                        let mut hdr = format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nContent-Type: application/octet-stream\r\n");
                        if cfg.advertise_ranges {
                            hdr.push_str("Accept-Ranges: bytes\r\n");
                        }
                        if status.starts_with("206") {
                            hdr.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
                        }
                        hdr.push_str("\r\n");
                        if sock.write_all(hdr.as_bytes()).await.is_err() {
                            return;
                        }
                        if head {
                            continue;
                        }
                        let live = st.live.fetch_add(1, Ordering::SeqCst) + 1;
                        st.max_live.fetch_max(live, Ordering::SeqCst);
                        let cut = status.starts_with("206")
                            && st.dropped.fetch_add(1, Ordering::SeqCst) < cfg.drop_first;
                        let slow = start == 0 && cfg.slow_start_ms > 0;
                        let mut off = start;
                        let mut ok = true;
                        while off <= end {
                            let to = (off + 32 * 1024).min(end + 1);
                            if sock.write_all(&data[off..to]).await.is_err() {
                                ok = false;
                                break;
                            }
                            off = to;
                            if cut && off - start >= 64 * 1024 {
                                ok = false;
                                break;
                            }
                            if slow {
                                tokio::time::sleep(std::time::Duration::from_millis(cfg.slow_start_ms)).await;
                            } else {
                                tokio::task::yield_now().await;
                            }
                        }
                        st.live.fetch_sub(1, Ordering::SeqCst);
                        if !ok {
                            return; // drop the connection
                        }
                    }
                });
            }
        });
        (format!("http://{addr}/file.bin"), stats)
    }

    #[test]
    fn splits_even_when_head_hides_accept_ranges() {
        let cfg = ServerCfg { advertise_ranges: false, honour_ranges: true, ..Default::default() };
        let (task, stats, data, _) = run_download_checked(cfg, 6 * 1024 * 1024, 4, 0);
        assert_eq!(*task.status.lock().unwrap(), DownloadStatus::Completed);
        assert!(stats.range_requests.load(Ordering::SeqCst) >= 4, "used several ranged connections");
        assert!(stats.max_live.load(Ordering::SeqCst) >= 2, "connections ran in parallel");
        assert_eq!(task.downloaded_bytes.load(Ordering::Relaxed), data.len() as u64);
    }

    #[test]
    fn falls_back_to_one_stream_when_range_ignored() {
        let cfg = ServerCfg { advertise_ranges: false, honour_ranges: false, ..Default::default() };
        let (task, _stats, data, _) = run_download_checked(cfg, 3 * 1024 * 1024, 4, 0);
        assert_eq!(*task.status.lock().unwrap(), DownloadStatus::Completed);
        assert_eq!(task.downloaded_bytes.load(Ordering::Relaxed), data.len() as u64);
    }

    #[test]
    fn reconnects_after_dropped_connections() {
        let cfg = ServerCfg { advertise_ranges: true, honour_ranges: true, drop_first: 3, ..Default::default() };
        let (task, stats, _data, _) = run_download_checked(cfg, 6 * 1024 * 1024, 4, 0);
        assert_eq!(*task.status.lock().unwrap(), DownloadStatus::Completed);
        assert!(stats.range_requests.load(Ordering::SeqCst) >= 7, "dropped ranges were re-requested");
    }

    #[test]
    fn caps_each_range_request() {
        let cfg = ServerCfg { advertise_ranges: true, honour_ranges: true, ..Default::default() };
        let (task, stats, _data, _) = run_download_checked(cfg, 4 * 1024 * 1024, 2, 256 * 1024);
        assert_eq!(*task.status.lock().unwrap(), DownloadStatus::Completed);
        assert!(stats.range_requests.load(Ordering::SeqCst) >= 16, "4 MB / 256 KB requests");
    }

    #[test]
    fn per_download_limit_caps_all_connections_together() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        let data = Arc::new(body(2 * 1024 * 1024));
        let dir = std::env::temp_dir().join(format!("fd_lim_{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.bin");
        let elapsed = rt.block_on(async {
            let cfg = ServerCfg { advertise_ranges: true, honour_ranges: true, ..Default::default() };
            let (url, _stats) = serve(cfg, Arc::clone(&data)).await;
            let task = Arc::new(DownloadTask::new("lim".into(), url, "file.bin".into(), path.clone(), 4, String::new(), String::new(), "General".into()));
            task.own_limit.bps.store(1024 * 1024, Ordering::Relaxed); // 1 MB/s
            let t0 = std::time::Instant::now();
            let r = tokio::time::timeout(std::time::Duration::from_secs(30), Arc::clone(&task).start()).await;
            assert!(r.is_ok());
            assert_eq!(*task.status.lock().unwrap(), DownloadStatus::Completed);
            t0.elapsed()
        });
        assert_eq!(std::fs::read(&path).unwrap(), *data, "content intact");
        // 2 MB at 1 MB/s over 4 connections ≈ 2 s (the first second is a burst budget at most).
        assert!(elapsed >= std::time::Duration::from_millis(900), "not throttled: {elapsed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn idle_connections_steal_from_the_slow_one() {
        let cfg = ServerCfg { advertise_ranges: true, honour_ranges: true, slow_start_ms: 40, ..Default::default() };
        let (task, _stats, _data, _) = run_download_checked(cfg, 24 * 1024 * 1024, 4, 0);
        assert_eq!(*task.status.lock().unwrap(), DownloadStatus::Completed);
        assert!(task.splits.load(Ordering::Relaxed) > 0, "segments were split dynamically");
        let rows = task.chunks_progress.lock().unwrap().clone();
        assert_eq!(rows.len(), 4, "one row per connection, never more than the thread count");
        // Rows count everything their connection fetched: a connection that moves on
        // to a stolen range keeps its bytes (no "600 KB → 0 B" jumps in the table).
        let sum: u64 = rows.iter().map(|r| r.downloaded).sum();
        assert_eq!(sum, 24 * 1024 * 1024, "rows add up to the file: {rows:?}");
        assert!(rows.iter().all(|r| r.downloaded == r.size && r.progress >= 0.999), "{rows:?}");
        let peak = task.peak_connections.load(Ordering::SeqCst);
        assert!((2..=4).contains(&peak), "never more than 4 parallel connections (peak {peak})");
    }

    /// run_download + byte-exact file comparison.
    fn run_download_checked(cfg: ServerCfg, size: usize, threads: usize, cap: u64) -> (Arc<DownloadTask>, Arc<Stats>, Vec<u8>, PathBuf) {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        let data = Arc::new(body(size));
        let dir = std::env::temp_dir().join(format!("fd_seg_{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.bin");
        let (task, stats) = rt.block_on(async {
            let (url, stats) = serve(cfg, Arc::clone(&data)).await;
            let task = Arc::new(DownloadTask::new("t".into(), url, "file.bin".into(), path.clone(), threads, String::new(), String::new(), "General".into()));
            task.max_request_bytes.store(cap, Ordering::Relaxed);
            let r = tokio::time::timeout(std::time::Duration::from_secs(60), Arc::clone(&task).start()).await;
            assert!(r.is_ok(), "download timed out");
            (task, stats)
        });
        let got = std::fs::read(&path).unwrap_or_default();
        assert_eq!(got.len(), data.len(), "file size");
        assert!(got == *data, "file content is byte-exact");
        let _ = std::fs::remove_dir_all(&dir);
        (task, stats, data.to_vec(), path)
    }

    #[test]
    fn file_path_follows_server_rename() {
        let t = DownloadTask::new(
            "id".into(),
            "https://ex.com/dl?id=1".into(),
            "dl".into(),
            PathBuf::from("D:/Downloads/dl"),
            4,
            String::new(),
            String::new(),
            "General".into(),
        );
        assert_eq!(t.file_path(), PathBuf::from("D:/Downloads/dl"));
        t.set_actual_path(PathBuf::from("D:/Downloads/report.pdf"));
        assert_eq!(t.file_path(), PathBuf::from("D:/Downloads/report.pdf"));
    }
}
