use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::settings::Settings;
use crate::video::{tools_dir, yt_dlp_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    SkippedDisabled,
    UpToDate,
    Updated { version: String },
    DeferredBusy,
    Failed(String),
}

/// Compare dotted or date-like yt-dlp versions (e.g. 2025.10.14).
pub fn is_newer(candidate: &str, current: &str) -> bool {
    if current.trim().is_empty() {
        return true;
    }
    let parse = |s: &str| -> Vec<u32> {
        s.split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse().ok())
            .collect()
    };
    let a = parse(candidate);
    let b = parse(current);
    a > b
}

async fn remote_yt_dlp_tag() -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get("https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest")
        .header("User-Agent", "FastDownloader")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("GitHub HTTP {}", resp.status()));
    }
    let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    if tag.is_empty() {
        Err("empty release tag".into())
    } else {
        Ok(tag)
    }
}

async fn download_yt_dlp_to(path: &PathBuf) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .map_err(|e| e.to_string())?;
    let bytes = client
        .get("https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe")
        .header("User-Agent", "FastDownloader")
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    if bytes.len() < 1_000_000 {
        return Err(format!("download too small ({} bytes)", bytes.len()));
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let part = path.with_extension("exe.part");
    std::fs::write(&part, &bytes).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&part, path).map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn check_and_update(settings: &Settings, busy: &AtomicBool) -> UpdateOutcome {
    check_and_update_inner(settings, busy, false).await
}

/// Manual "Check now" — runs even when auto-update is disabled.
pub async fn check_and_update_forced(settings: &Settings, busy: &AtomicBool) -> UpdateOutcome {
    check_and_update_inner(settings, busy, true).await
}

async fn check_and_update_inner(
    settings: &Settings,
    busy: &AtomicBool,
    force: bool,
) -> UpdateOutcome {
    if !force && !settings.yt_dlp_auto_update {
        return UpdateOutcome::SkippedDisabled;
    }
    if busy.load(Ordering::SeqCst) {
        return UpdateOutcome::DeferredBusy;
    }

    let remote = match remote_yt_dlp_tag().await {
        Ok(t) => t,
        Err(e) => return UpdateOutcome::Failed(e),
    };

    if !is_newer(&remote, &settings.yt_dlp_version) {
        return UpdateOutcome::UpToDate;
    }

    if busy.load(Ordering::SeqCst) {
        return UpdateOutcome::DeferredBusy;
    }

    let dest = {
        let dir = tools_dir();
        let _ = std::fs::create_dir_all(&dir);
        yt_dlp_path()
    };

    match download_yt_dlp_to(&dest).await {
        Ok(()) => UpdateOutcome::Updated { version: remote },
        Err(e) => UpdateOutcome::Failed(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_version_detected() {
        assert!(is_newer("2025.10.14", "2025.09.01"));
        assert!(!is_newer("2025.09.01", "2025.10.14"));
        assert!(is_newer("2026.01.01", ""));
    }
}
