//! Thin wrapper around librqbit Session/Api for FastDownloader.

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context};
use librqbit::api::{Api, ApiTorrentListOpts, TorrentIdOrHash};
use librqbit::{
    AddTorrent, AddTorrentOptions, DhtSessionConfig, ListenerMode, ListenerOptions, Session,
    SessionOptions, SessionPersistenceConfig, TorrentStatsState,
};

#[derive(Debug, Clone)]
pub struct TorrentFileInfo {
    pub index: usize,
    pub name: String,
    pub path: String,
    pub length: u64,
    pub selected: bool,
}

#[derive(Debug, Clone)]
pub struct TorrentPreview {
    pub info_hash: String,
    pub name: String,
    pub total_bytes: u64,
    pub files: Vec<TorrentFileInfo>,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct TorrentListItem {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    pub save_dir: String,
    pub progress: f32,
    pub downloaded: u64,
    pub total: u64,
    pub uploaded: u64,
    pub down_speed_bps: u64,
    pub up_speed_bps: u64,
    pub status: String,
    pub finished: bool,
    pub error: Option<String>,
    pub peers: u32,
    pub seeds: u32,
    pub ratio: f32,
    /// Stream-mode flag chosen in the catcher (librqbit 9 has no piece-order API;
    /// the flag is tracked and surfaced so the UI stays truthful).
    pub sequential: bool,
}

#[derive(Debug, Clone)]
pub struct TorrentPeerInfo {
    pub addr: String,
    pub state: String,
    /// "qBittorrent 4.6.2 · uTP"
    pub client: String,
    /// Bytes received from / sent to this peer (cumulative).
    pub fetched: u64,
    pub uploaded: u64,
}

/// Client column of the Peers tab.
pub fn peer_client_label(client: Option<&str>, kind: Option<&str>, state: &str) -> String {
    let client = client.map(str::trim).filter(|c| !c.is_empty());
    let kind = kind.map(|k| match k.to_ascii_lowercase().as_str() {
        "utp" => "uTP".to_string(),
        "tcp" => "TCP".to_string(),
        "socks" => "SOCKS".to_string(),
        other => other.to_uppercase(),
    });
    match (client, kind) {
        (Some(c), Some(k)) => format!("{c} · {k}"),
        (Some(c), None) => c.to_string(),
        (None, Some(k)) => format!("Unknown client · {k}"),
        (None, None) => format!("{state}…"),
    }
}

pub struct TorrentEngine {
    api: Api,
    session: Arc<Session>,
    sequential: std::sync::Mutex<HashSet<usize>>,
    /// Latest state, refreshed by a background thread (`spawn_poller`). The UI
    /// reads only this: librqbit's list / stats calls take its internal locks, and
    /// calling them on the UI thread froze the whole window ("Not responding")
    /// whenever librqbit was busy restoring / re-checking torrents.
    cache: std::sync::Mutex<EngineCache>,
    /// When the running poll started (ms since UNIX epoch), 0 = idle.
    poll_started_ms: std::sync::atomic::AtomicU64,
}

/// Snapshot served to the UI.
#[derive(Default)]
pub struct EngineCache {
    pub list: Vec<TorrentListItem>,
    /// Torrent the inspector shows; its files / peers / trackers are polled too.
    pub focus: Option<usize>,
    focus_data: Option<FocusData>,
}

struct FocusData {
    id: usize,
    files: Vec<TorrentFileInfo>,
    peers: Vec<TorrentPeerInfo>,
    trackers: Vec<String>,
}

impl EngineCache {
    /// Ask for `id`'s details; returns what is cached for it (empty until the
    /// poller has fetched it once).
    pub fn focus_on(&mut self, id: usize) -> (Vec<TorrentFileInfo>, Vec<TorrentPeerInfo>, Vec<String>) {
        self.focus = Some(id);
        match &self.focus_data {
            Some(f) if f.id == id => (f.files.clone(), f.peers.clone(), f.trackers.clone()),
            _ => (Vec::new(), Vec::new(), Vec::new()),
        }
    }
}

/// Network toggles from Settings → BitTorrent.
#[derive(Debug, Clone, Copy)]
pub struct TorrentNetOptions {
    pub listen_port: u16,
    pub dht: bool,
    pub upnp: bool,
    pub lpd: bool,
}

impl TorrentEngine {
    /// `session_dir`: where librqbit keeps its session (`%APPDATA%\FastDownloader\rqbit-session`).
    pub async fn start(default_dir: PathBuf, session_dir: PathBuf, net: TorrentNetOptions) -> anyhow::Result<Self> {
        let listen_port = net.listen_port;
        let enable_dht = net.dht;
        let _ = std::fs::create_dir_all(&default_dir);
        let persistence_folder = migrate_session_dir(&default_dir.join(".rqbit-session"), &session_dir);

        let mut opts = SessionOptions {
            persistence: Some(SessionPersistenceConfig::Json {
                folder: Some(persistence_folder),
            }),
            fastresume: true,
            listen: Some(ListenerOptions {
                mode: ListenerMode::TcpOnly,
                listen_addr: SocketAddr::from((Ipv4Addr::UNSPECIFIED, listen_port)),
                enable_upnp_port_forwarding: net.upnp,
                ..Default::default()
            }),
            disable_local_service_discovery: !net.lpd,
            ..Default::default()
        };
        if !enable_dht {
            opts.dht = None;
        } else {
            opts.dht = Some(DhtSessionConfig::default());
        }

        let session = Session::new_with_opts(default_dir, opts)
            .await
            .context("create librqbit session")?;
        let api = Api::new(Arc::clone(&session), None);
        Ok(Self {
            api,
            session,
            sequential: std::sync::Mutex::new(HashSet::new()),
            cache: Default::default(),
            poll_started_ms: Default::default(),
        })
    }

    /// Refresh `cache` every 400 ms on a dedicated thread (never the UI thread).
    pub fn spawn_poller(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("torrent-poll".into()).spawn(move || {
            loop {
                let Some(eng) = weak.upgrade() else { return };
                eng.poll_started_ms.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
                let list = eng.poll_list();
                let focus = eng.cache.lock().unwrap().focus;
                let focus_data = focus.map(|id| FocusData {
                    id,
                    files: eng.poll_files(id).unwrap_or_default(),
                    peers: eng.poll_peers(id),
                    trackers: eng.poll_trackers(id),
                });
                {
                    let mut c = eng.cache.lock().unwrap();
                    c.list = list;
                    if focus_data.as_ref().map(|f| Some(f.id)) == Some(c.focus) {
                        c.focus_data = focus_data;
                    }
                }
                eng.poll_started_ms.store(0, std::sync::atomic::Ordering::Relaxed);
                drop(eng);
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        });
    }

    /// Seconds the current background poll has been running (librqbit busy / stuck).
    pub fn poll_busy_secs(&self) -> u64 {
        match self.poll_started_ms.load(std::sync::atomic::Ordering::Relaxed) {
            0 => 0,
            t => now_ms().saturating_sub(t) / 1000,
        }
    }

    /// Cached list (never blocks on librqbit).
    pub fn list_with_stats(&self) -> Vec<TorrentListItem> {
        self.cache.lock().unwrap().list.clone()
    }

    /// Cached details of the torrent shown in the inspector (also makes the
    /// poller fetch them for `id`).
    pub fn inspector_data(&self, id: usize) -> (Vec<TorrentFileInfo>, Vec<TorrentPeerInfo>, Vec<String>) {
        self.cache.lock().unwrap().focus_on(id)
    }

    pub async fn preview_magnet_or_file(&self, source: &str) -> anyhow::Result<TorrentPreview> {
        let add = add_from_source(source)?;
        let resp = self
            .api
            .api_add_torrent(
                add,
                Some(AddTorrentOptions {
                    list_only: true,
                    ..Default::default()
                }),
            )
            .await
            .map_err(|e| anyhow!("list torrent metadata: {e}"))?;
        Ok(preview_from_api(resp.details, source))
    }

    /// Add a torrent into `<save_dir>/<torrent name>`. `name` comes from the catcher;
    /// otherwise the magnet's `dn=` or the metadata is used. Returns the session id
    /// and the folder the files go to.
    pub async fn start_download(
        &self,
        source: &str,
        save_dir: &Path,
        name: Option<&str>,
        only_files: Option<Vec<usize>>,
        paused: bool,
    ) -> anyhow::Result<(usize, PathBuf)> {
        let mut name = name
            .map(str::trim)
            .filter(|n| !n.is_empty() && *n != "torrent" && *n != source.trim())
            .map(str::to_string)
            .or_else(|| magnet_display_name(source));
        if name.is_none() {
            name = self.preview_magnet_or_file(source).await.ok().map(|p| p.name);
        }
        let out_dir = torrent_output_dir(save_dir, name.as_deref().unwrap_or(""));
        let _ = std::fs::create_dir_all(&out_dir);
        let add = add_from_source(source)?;
        let resp = self
            .api
            .api_add_torrent(
                add,
                Some(AddTorrentOptions {
                    paused,
                    overwrite: true,
                    only_files,
                    output_folder: Some(out_dir.to_string_lossy().into_owned()),
                    ..Default::default()
                }),
            )
            .await
            .map_err(|e| anyhow!("add torrent: {e}"))?;
        let id = resp.id.ok_or_else(|| anyhow!("torrent added without id"))?;
        Ok((id, out_dir))
    }

    /// Re-add a finished torrent whose files are already in `out_dir`: librqbit
    /// checks the pieces on disk and, all present, goes straight to seeding.
    pub async fn seed_existing(&self, source: &str, out_dir: &Path) -> anyhow::Result<usize> {
        let add = add_from_source(source)?;
        let resp = self
            .api
            .api_add_torrent(
                add,
                Some(AddTorrentOptions {
                    overwrite: true,
                    output_folder: Some(out_dir.to_string_lossy().into_owned()),
                    ..Default::default()
                }),
            )
            .await
            .map_err(|e| anyhow!("add torrent for seeding: {e}"))?;
        resp.id.ok_or_else(|| anyhow!("torrent added without id"))
    }

    fn poll_list(&self) -> Vec<TorrentListItem> {
        let list = self
            .api
            .api_torrent_list_ext(ApiTorrentListOpts { with_stats: true });
        list.torrents
            .into_iter()
            .filter_map(|t| {
                let id = t.id?;
                let stats = t.stats;
                let (progress_bytes, total, uploaded, finished, status, error, down, up, peers, seeds) =
                    if let Some(s) = stats.as_ref() {
                        let status = match &s.state {
                            TorrentStatsState::Initializing { .. } => "Initializing".to_string(),
                            TorrentStatsState::Live => {
                                if s.finished {
                                    "Seeding".to_string()
                                } else {
                                    "Downloading".to_string()
                                }
                            }
                            TorrentStatsState::Paused => "Paused".to_string(),
                            TorrentStatsState::Error => "Error".to_string(),
                        };
                        let (down, up, peers) = if let Some(live) = &s.live {
                            (
                                live.download_speed.as_bytes(),
                                live.upload_speed.as_bytes(),
                                live.snapshot.peer_stats.live as u32,
                            )
                        } else {
                            (0, 0, 0)
                        };
                        let seeds = if let Some(live) = &s.live {
                            live.snapshot.peer_stats.live_seeders as u32
                        } else {
                            0
                        };
                        (
                            s.progress_bytes,
                            s.total_bytes,
                            s.uploaded_bytes,
                            s.finished,
                            status,
                            s.error.clone(),
                            down,
                            up,
                            peers,
                            seeds,
                        )
                    } else {
                        (0, 0, 0, false, "Unknown".into(), None, 0, 0, 0, 0)
                    };
                let progress = if total > 0 {
                    (progress_bytes as f32 / total as f32).clamp(0.0, 1.0)
                } else if finished {
                    1.0
                } else {
                    0.0
                };
                let ratio = if progress_bytes > 0 {
                    uploaded as f32 / progress_bytes as f32
                } else {
                    0.0
                };
                Some(TorrentListItem {
                    id,
                    info_hash: t.info_hash,
                    name: t.name.unwrap_or_else(|| "torrent".into()),
                    save_dir: t.output_folder,
                    progress,
                    downloaded: progress_bytes,
                    total,
                    uploaded,
                    down_speed_bps: down,
                    up_speed_bps: up,
                    status,
                    finished,
                    error,
                    peers,
                    seeds,
                    ratio,
                    sequential: self.sequential.lock().unwrap().contains(&id),
                })
            })
            .collect()
    }

    fn poll_files(&self, id: usize) -> anyhow::Result<Vec<TorrentFileInfo>> {
        let d = self
            .api
            .api_torrent_details(TorrentIdOrHash::Id(id))
            .map_err(|e| anyhow!("{e}"))?;
        Ok(d.files
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, f)| TorrentFileInfo {
                index,
                name: f.components.last().cloned().unwrap_or(f.name.clone()),
                path: f.components.join("/"),
                length: f.length,
                selected: f.included,
            })
            .collect())
    }

    /// Session-wide P2P rate limits (bytes/sec, 0 = unlimited).
    pub fn set_rate_limits(&self, download_bps: u64, upload_bps: u64) {
        let nz = |v: u64| std::num::NonZeroU32::new(v.min(u32::MAX as u64) as u32);
        self.session.ratelimits.set_download_bps(nz(download_bps));
        self.session.ratelimits.set_upload_bps(nz(upload_bps));
    }

    pub fn set_sequential(&self, id: usize, on: bool) {
        let mut set = self.sequential.lock().unwrap();
        if on {
            set.insert(id);
        } else {
            set.remove(&id);
        }
    }

    /// Announce URLs known for the torrent (metainfo + magnet `tr=`).
    fn poll_trackers(&self, id: usize) -> Vec<String> {
        let Ok(handle) = self.api.mgr_handle(TorrentIdOrHash::Id(id)) else {
            return Vec::new();
        };
        let mut list: Vec<String> = handle.shared().trackers.iter().map(|u| u.to_string()).collect();
        list.sort();
        list
    }

    /// Connected peers of a running torrent, busiest first (empty when the torrent
    /// is paused / finished and released — there are no connections then).
    fn poll_peers(&self, id: usize) -> Vec<TorrentPeerInfo> {
        // The filter type is not re-exported; its default = live peers only.
        let Ok(snap) = self.api.api_peer_stats(TorrentIdOrHash::Id(id), Default::default()) else {
            return Vec::new();
        };
        let mut out: Vec<TorrentPeerInfo> = snap
            .peers
            .into_iter()
            .map(|(addr, p)| {
                let kind = p.conn_kind.map(|k| format!("{k:?}"));
                TorrentPeerInfo {
                    client: peer_client_label(p.client_name.as_deref(), kind.as_deref(), p.state),
                    state: p.state.to_string(),
                    fetched: p.counters.fetched_bytes,
                    uploaded: p.counters.uploaded_bytes,
                    addr,
                }
            })
            .collect();
        out.sort_by(|a, b| (b.fetched + b.uploaded).cmp(&(a.fetched + a.uploaded)).then(a.addr.cmp(&b.addr)));
        out
    }

    pub async fn pause(&self, id: usize) -> anyhow::Result<()> {
        self.api
            .api_torrent_action_pause(TorrentIdOrHash::Id(id))
            .await
            .map(|_| ())
            .map_err(|e| anyhow!("{e}"))
    }

    pub async fn resume(&self, id: usize) -> anyhow::Result<()> {
        self.api
            .api_torrent_action_start(TorrentIdOrHash::Id(id))
            .await
            .map(|_| ())
            .map_err(|e| anyhow!("{e}"))
    }

    pub async fn delete(&self, id: usize, delete_files: bool) -> anyhow::Result<()> {
        if delete_files {
            self.api
                .api_torrent_action_delete(TorrentIdOrHash::Id(id))
                .await
                .map(|_| ())
                .map_err(|e| anyhow!("{e}"))
        } else {
            self.api
                .api_torrent_action_forget(TorrentIdOrHash::Id(id))
                .await
                .map(|_| ())
                .map_err(|e| anyhow!("{e}"))
        }
    }

    pub async fn update_only_files(&self, id: usize, only: &[usize]) -> anyhow::Result<()> {
        let set: HashSet<usize> = only.iter().copied().collect();
        self.api
            .api_torrent_action_update_only_files(TorrentIdOrHash::Id(id), &set)
            .await
            .map(|_| ())
            .map_err(|e| anyhow!("{e}"))
    }
}

/// Folder a torrent downloads into: `<save_dir>/<torrent name>` (IDM / qBittorrent
/// "create subfolder"). Not doubled when the user already picked that folder.
pub fn torrent_output_dir(save_dir: &Path, name: &str) -> PathBuf {
    if name.trim().is_empty() {
        return save_dir.to_path_buf();
    }
    let folder = crate::confirm_popup::sanitize_grab_filename(name);
    let already = save_dir
        .file_name()
        .is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(&folder));
    if already { save_dir.to_path_buf() } else { save_dir.join(folder) }
}

/// `dn=` display name of a magnet link (percent / `+` decoded).
pub fn magnet_display_name(source: &str) -> Option<String> {
    let query = source.strip_prefix("magnet:?")?;
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "dn")
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// What "Open" / "Open folder" should point at for a torrent whose files live in
/// `save_dir` (the per-torrent folder, or the parent folder for older downloads).
pub fn torrent_content_path(save_dir: &Path, name: &str) -> PathBuf {
    let inner = save_dir.join(name);
    if !name.is_empty() && inner.exists() { inner } else { save_dir.to_path_buf() }
}

/// A finished torrent is dropped from the session (closing its file handles, so
/// players / Explorer can open, move or delete the files) unless the user keeps
/// seeding — then only once the ratio / time limit is reached.
pub fn should_release(finished: bool, keep_seeding: bool, limit_hit: bool) -> bool {
    finished && (!keep_seeding || limit_hit)
}

/// Move the torrent session folder from its old place (`<save dir>\.rqbit-session`)
/// to `new` (next to the database) once. Returns the folder to use.
pub fn migrate_session_dir(old: &Path, new: &Path) -> PathBuf {
    let new_has_data = std::fs::read_dir(new).map(|mut d| d.next().is_some()).unwrap_or(false);
    if !new_has_data && old.is_dir() {
        if let Some(parent) = new.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::remove_dir(new); // empty leftover, so rename can succeed
        // Same drive: a rename. Other drive (D: downloads, C: AppData): copy + delete.
        if std::fs::rename(old, new).is_err() && copy_dir(old, new).is_ok() {
            let _ = std::fs::remove_dir_all(old);
        }
    }
    let _ = std::fs::create_dir_all(new);
    new.to_path_buf()
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn add_from_source(source: &str) -> anyhow::Result<AddTorrent<'static>> {
    if source.starts_with("magnet:")
        || source.starts_with("http://")
        || source.starts_with("https://")
    {
        Ok(AddTorrent::from_url(source.to_string()))
    } else {
        AddTorrent::from_local_filename(source)
            .with_context(|| format!("read torrent file {source}"))
    }
}

fn preview_from_api(details: librqbit::api::TorrentDetailsResponse, source: &str) -> TorrentPreview {
    let files = details
        .files
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(index, f)| TorrentFileInfo {
            index,
            name: f.components.last().cloned().unwrap_or(f.name.clone()),
            path: f.components.join("/"),
            length: f.length,
            selected: f.included,
        })
        .collect::<Vec<_>>();
    let total_bytes = files.iter().map(|f| f.length).sum();
    TorrentPreview {
        info_hash: details.info_hash,
        name: details.name.unwrap_or_else(|| "torrent".into()),
        total_bytes,
        files,
        source: source.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_dir_is_named_after_the_torrent() {
        let base = Path::new("D:/Downloads");
        assert_eq!(torrent_output_dir(base, "Ubuntu 24.04 ISO"), base.join("Ubuntu 24.04 ISO"));
        assert_eq!(torrent_output_dir(base, "a:b/c?"), base.join("a_b_c_"), "sanitised");
        assert_eq!(torrent_output_dir(base, "  "), base.to_path_buf(), "no name → save dir");
        let picked = Path::new("D:/Downloads/Movie");
        assert_eq!(torrent_output_dir(picked, "Movie"), picked.to_path_buf(), "not doubled");
    }

    #[test]
    fn magnet_dn_is_decoded() {
        assert_eq!(
            magnet_display_name("magnet:?xt=urn:btih:abc&dn=Big+Buck%20Bunny&tr=udp%3A%2F%2Fx").as_deref(),
            Some("Big Buck Bunny")
        );
        assert_eq!(magnet_display_name("magnet:?xt=urn:btih:abc"), None);
        assert_eq!(magnet_display_name("C:/x.torrent"), None);
    }

    #[test]
    fn content_path_prefers_named_entry() {
        let dir = std::env::temp_dir().join(format!("fd_tc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Show")).unwrap();
        // New layout: files directly inside <save>/<name> → open that folder.
        assert_eq!(torrent_content_path(&dir.join("Show"), "Show"), dir.join("Show"));
        // Old layout: <save>/<name> exists as file or folder → point at it.
        std::fs::write(dir.join("song.mp3"), b"x").unwrap();
        assert_eq!(torrent_content_path(&dir, "song.mp3"), dir.join("song.mp3"));
        // Single-file torrent inside its own folder: <save>/<name>/<name>.
        std::fs::create_dir_all(dir.join("Film")).unwrap();
        std::fs::write(dir.join("Film").join("Film"), b"x").unwrap();
        assert_eq!(torrent_content_path(&dir.join("Film"), "Film"), dir.join("Film").join("Film"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspector_cache_follows_focus() {
        let mut c = EngineCache::default();
        assert!(c.focus_on(3).0.is_empty(), "nothing fetched yet");
        assert_eq!(c.focus, Some(3), "poller is asked for torrent 3");
        c.focus_data = Some(FocusData {
            id: 3,
            files: vec![TorrentFileInfo { index: 0, name: "a".into(), path: "a".into(), length: 1, selected: true }],
            peers: Vec::new(),
            trackers: vec!["udp://t".into()],
        });
        let (files, _, trackers) = c.focus_on(3);
        assert_eq!((files.len(), trackers.len()), (1, 1));
        // Switching torrents never shows the previous torrent's files.
        assert!(c.focus_on(4).0.is_empty());
        assert_eq!(c.focus, Some(4));
    }

    #[test]
    fn session_folder_moves_next_to_the_database() {
        let base = std::env::temp_dir().join(format!("fd_sess_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let old = base.join("Downloads/.rqbit-session");
        let new = base.join("AppData/FastDownloader/rqbit-session");
        std::fs::create_dir_all(old.join("fastresume")).unwrap();
        std::fs::write(old.join("session.json"), b"{\"torrents\":{}}").unwrap();
        std::fs::write(old.join("fastresume/abc.bin"), b"x").unwrap();
        assert_eq!(migrate_session_dir(&old, &new), new);
        assert_eq!(std::fs::read(new.join("session.json")).unwrap(), b"{\"torrents\":{}}");
        assert!(new.join("fastresume/abc.bin").exists(), "sub-folders moved too");
        assert!(!old.exists(), "old folder removed");
        // Already migrated → nothing to do, never overwritten by a stale old copy.
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("session.json"), b"stale").unwrap();
        assert_eq!(migrate_session_dir(&old, &new), new);
        assert_eq!(std::fs::read(new.join("session.json")).unwrap(), b"{\"torrents\":{}}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn peer_labels() {
        assert_eq!(peer_client_label(Some("qBittorrent 4.6.2"), Some("Utp"), "live"), "qBittorrent 4.6.2 · uTP");
        assert_eq!(peer_client_label(None, Some("Tcp"), "live"), "Unknown client · TCP");
        assert_eq!(peer_client_label(Some("  "), None, "connecting"), "connecting…");
        assert_eq!(peer_client_label(None, None, "queued"), "queued…");
    }

    #[test]
    fn release_rules() {
        assert!(!should_release(false, false, false), "still downloading");
        assert!(should_release(true, false, false), "done, not seeding → free the files now");
        assert!(!should_release(true, true, false), "keep seeding until a limit is hit");
        assert!(should_release(true, true, true), "seed limit reached");
    }
}
