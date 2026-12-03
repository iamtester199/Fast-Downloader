use std::sync::Arc;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::engine::manager::DownloadManager;
use crate::settings::SettingsStore;
use crate::video::{VideoFormat, VideoService};

#[derive(Debug, Serialize, Deserialize)]
pub struct IpcMessage {
    pub action: String,
    #[serde(default)]
    pub browser_download_id: Option<u64>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub referrer: Option<String>,
    #[serde(default)]
    pub cookies: Option<String>,
    #[serde(default)]
    pub user_agent: Option<String>,
    #[serde(default)]
    pub format_id: Option<String>,
    #[serde(default)]
    pub quality_label: Option<String>,
    #[serde(default)]
    pub source_label: Option<String>,
    // Native video panel (idmbrbtn-style)
    #[serde(default)]
    pub show: Option<bool>,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub links: Option<Vec<GrabLinkIpc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrabLinkIpc {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub filename: String,
    /// When set by the extension: pre-check likely downloads only.
    #[serde(default)]
    pub selected: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ExtSettingsPayload {
    pub interception_enabled: bool,
    pub file_types: Vec<String>,
    pub video_min_size_kb: u32,
    pub locale: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct IpcResponse {
    pub success: bool,
    #[serde(default)]
    pub browser_download_id: Option<u64>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub formats: Option<Vec<VideoFormat>>,
    #[serde(default)]
    pub settings: Option<ExtSettingsPayload>,
}

/// url, filename, cookies, referrer, user_agent, format_id, quality_label, source_label
pub type DownloadRequestCallback =
    Arc<dyn Fn(String, String, String, String, String, Option<String>, Option<String>, Option<String>) + Send + Sync>;

/// show, x, y, label, page_url, cookies, title
pub type PanelUpdateCallback =
    Arc<dyn Fn(bool, i32, i32, String, String, String, String) + Send + Sync>;

/// page_url, cookies, user_agent, links
pub type GrabLinksCallback =
    Arc<dyn Fn(String, String, String, Vec<GrabLinkIpc>) + Send + Sync>;

/// magnet or .torrent path/url
pub type NewTorrentCallback = Arc<dyn Fn(String) + Send + Sync>;

const MAX_IPC_FRAME: usize = 10 * 1024 * 1024;

async fn read_ipc_frame<R: AsyncReadExt + Unpin>(stream: &mut R) -> std::io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await?;
    let n = u32::from_le_bytes(len_buf) as usize;
    if n == 0 || n > MAX_IPC_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("bad ipc frame length {n}"),
        ));
    }
    let mut buf = vec![0u8; n];
    stream.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn write_ipc_frame<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    body: &[u8],
) -> std::io::Result<()> {
    if body.len() > MAX_IPC_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "ipc frame too large",
        ));
    }
    stream.write_all(&(body.len() as u32).to_le_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

pub async fn start_ipc_server(
    manager: Arc<DownloadManager>,
    video: Arc<VideoService>,
    on_download_request: DownloadRequestCallback,
    on_panel_update: PanelUpdateCallback,
    on_grab_links: GrabLinksCallback,
    on_new_torrent: NewTorrentCallback,
) {
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;

        let pipe_name = r"\\.\pipe\fast_downloader_ipc";
        let make_server = |first: bool| {
            ServerOptions::new()
                .first_pipe_instance(first)
                .in_buffer_size(8 * 1024 * 1024)
                .out_buffer_size(1024 * 1024)
                .create(pipe_name)
        };
        // Keep a spare listening instance so the host never sees "pipe not found"
        // between clients (that gap caused duplicate GUI spawns).
        let mut server = loop {
            match make_server(true) {
                Ok(s) => break s,
                Err(e) => {
                    eprintln!("Named pipe create error: {:?}", e);
                    tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                }
            }
        };

        loop {
            if server.connect().await.is_err() {
                tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
                continue;
            }
            let connected = server;
            server = loop {
                match make_server(false) {
                    Ok(s) => break s,
                    Err(_) => {
                        tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
                    }
                }
            };

            let mgr = Arc::clone(&manager);
            let vid = Arc::clone(&video);
            let cb = Arc::clone(&on_download_request);
            let panel = Arc::clone(&on_panel_update);
            let grab = Arc::clone(&on_grab_links);
            let torrent = Arc::clone(&on_new_torrent);
            tokio::spawn(async move {
                handle_client(connected, mgr, vid, cb, panel, grab, torrent).await;
            });
        }
    }

    #[cfg(unix)]
    {
        use tokio::net::UnixListener;
        let sock_path = "/tmp/fast_downloader.sock";
        let _ = std::fs::remove_file(sock_path);
        if let Ok(listener) = UnixListener::bind(sock_path) {
            loop {
                if let Ok((stream, _)) = listener.accept().await {
                    let mgr = Arc::clone(&manager);
                    let vid = Arc::clone(&video);
                    let cb = Arc::clone(&on_download_request);
                    let panel = Arc::clone(&on_panel_update);
                    let grab = Arc::clone(&on_grab_links);
                    let torrent = Arc::clone(&on_new_torrent);
                    tokio::spawn(async move {
                        handle_unix_client(stream, mgr, vid, cb, panel, grab, torrent).await;
                    });
                }
            }
        }
    }
}

#[cfg(windows)]
async fn handle_client(
    mut stream: tokio::net::windows::named_pipe::NamedPipeServer,
    manager: Arc<DownloadManager>,
    video: Arc<VideoService>,
    on_download_request: DownloadRequestCallback,
    on_panel_update: PanelUpdateCallback,
    on_grab_links: GrabLinksCallback,
    on_new_torrent: NewTorrentCallback,
) {
    let resp = match read_ipc_frame(&mut stream).await {
        Ok(buf) => match serde_json::from_slice::<IpcMessage>(&buf) {
            Ok(msg) => {
                process_message(
                    msg,
                    &manager,
                    &video,
                    &on_download_request,
                    &on_panel_update,
                    &on_grab_links,
                    &on_new_torrent,
                )
                .await
            }
            Err(e) => err_resp(&format!("bad ipc json: {e}"), None),
        },
        Err(e) => err_resp(&format!("ipc read: {e}"), None),
    };
    if let Ok(resp_bytes) = serde_json::to_vec(&resp) {
        let _ = write_ipc_frame(&mut stream, &resp_bytes).await;
    }
}

#[cfg(unix)]
async fn handle_unix_client(
    mut stream: tokio::net::UnixStream,
    manager: Arc<DownloadManager>,
    video: Arc<VideoService>,
    on_download_request: DownloadRequestCallback,
    on_panel_update: PanelUpdateCallback,
    on_grab_links: GrabLinksCallback,
    on_new_torrent: NewTorrentCallback,
) {
    let resp = match read_ipc_frame(&mut stream).await {
        Ok(buf) => match serde_json::from_slice::<IpcMessage>(&buf) {
            Ok(msg) => {
                process_message(
                    msg,
                    &manager,
                    &video,
                    &on_download_request,
                    &on_panel_update,
                    &on_grab_links,
                    &on_new_torrent,
                )
                .await
            }
            Err(e) => err_resp(&format!("bad ipc json: {e}"), None),
        },
        Err(e) => err_resp(&format!("ipc read: {e}"), None),
    };
    if let Ok(resp_bytes) = serde_json::to_vec(&resp) {
        let _ = write_ipc_frame(&mut stream, &resp_bytes).await;
    }
}

fn ok_resp(message: &str) -> IpcResponse {
    IpcResponse {
        success: true,
        browser_download_id: None,
        message: message.into(),
        formats: None,
        settings: None,
    }
}

fn err_resp(message: &str, browser_download_id: Option<u64>) -> IpcResponse {
    IpcResponse {
        success: false,
        browser_download_id,
        message: message.into(),
        formats: None,
        settings: None,
    }
}

async fn process_message(
    msg: IpcMessage,
    manager: &DownloadManager,
    video: &VideoService,
    on_download_request: &DownloadRequestCallback,
    on_panel_update: &PanelUpdateCallback,
    on_grab_links: &GrabLinksCallback,
    on_new_torrent: &NewTorrentCallback,
) -> IpcResponse {
    match msg.action.as_str() {
        "video_panel" => {
            let show = msg.show.unwrap_or(false);
            let x = msg.x.unwrap_or(0);
            let y = msg.y.unwrap_or(0);
            let label = msg.label.unwrap_or_else(|| "Download this video".into());
            let url = msg.url.unwrap_or_default();
            let cookies = msg.cookies.unwrap_or_default();
            let title = msg.title.unwrap_or_default();
            on_panel_update(show, x, y, label, url, cookies, title);
            ok_resp("panel ok")
        }
        "grab_links" => {
            let page_url = msg.url.unwrap_or_default();
            let cookies = msg.cookies.unwrap_or_default();
            let user_agent = msg.user_agent.unwrap_or_default();
            let links = msg.links.unwrap_or_default();
            let n = links.len();
            on_grab_links(page_url, cookies, user_agent, links);
            ok_resp(&format!("grabber opened ({n} links)"))
        }
        "new_torrent" => {
            let url = msg.url.unwrap_or_default();
            if url.trim().is_empty() {
                return err_resp("Missing torrent/magnet URL", msg.browser_download_id);
            }
            on_new_torrent(url);
            ok_resp("torrent catcher requested")
        }
        "new_download" | "new_video_download" => {
            if let Some(url) = msg.url {
                let lower = url.to_lowercase();
                let path = lower.split(['?', '#']).next().unwrap_or("");
                if lower.starts_with("magnet:") || path.ends_with(".torrent") {
                    on_new_torrent(url);
                    return ok_resp("torrent catcher requested");
                }
                let filename = msg.filename.unwrap_or_default();
                let cookies = msg.cookies.unwrap_or_default();
                let referrer = msg.referrer.unwrap_or_default();
                let user_agent = msg.user_agent.unwrap_or_default();
                on_download_request(
                    url,
                    filename,
                    cookies,
                    referrer,
                    user_agent,
                    msg.format_id,
                    msg.quality_label,
                    msg.source_label,
                );
                IpcResponse {
                    success: true,
                    browser_download_id: msg.browser_download_id,
                    message: "Download info requested".into(),
                    formats: None,
                    settings: None,
                }
            } else {
                err_resp("Missing URL", msg.browser_download_id)
            }
        }
        "list_formats" => {
            let url = msg.url.unwrap_or_default();
            let cookies = msg.cookies.unwrap_or_default();
            if url.is_empty() {
                return err_resp("Missing URL", None);
            }
            match video.list_formats(&url, &cookies).await {
                Ok(formats) => IpcResponse {
                    success: true,
                    browser_download_id: None,
                    message: "ok".into(),
                    formats: Some(formats),
                    settings: None,
                },
                Err(e) => err_resp(&e.to_string(), None),
            }
        }
        "get_settings" | "settings_changed" => {
            let s = SettingsStore::load(&manager.db);
            IpcResponse {
                success: true,
                browser_download_id: None,
                message: "ok".into(),
                formats: None,
                settings: Some(ExtSettingsPayload {
                    interception_enabled: s.interception_enabled,
                    file_types: s.file_types_list(),
                    video_min_size_kb: s.video_min_size_kb,
                    locale: s.locale.as_str().to_string(),
                }),
            }
        }
        "show_window" => {
            on_download_request(
                "".into(),
                "".into(),
                "".into(),
                "".into(),
                "".into(),
                None,
                None,
                None,
            );
            ok_resp("Window requested")
        }
        _ => err_resp("Unknown action", msg.browser_download_id),
    }
}
