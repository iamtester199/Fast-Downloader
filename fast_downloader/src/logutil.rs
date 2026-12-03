//! Durable debug logging — writes to `%LOCALAPPDATA%\FastDownloader\debug.log`
//! (and mirrors to `e:\CA\IDM\out.log` when that folder is writable).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

fn default_log_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(base) = dirs_local_appdata() {
        paths.push(base.join("FastDownloader").join("debug.log"));
    }
    paths.push(PathBuf::from(r"e:\CA\IDM\out.log"));
    paths.push(PathBuf::from("fast_downloader_debug.log"));
    paths
}

fn dirs_local_appdata() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

pub fn init() {
    let paths = default_log_paths();
    for p in &paths {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(
                f,
                "\n===== FastDownloader start {} =====",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
            );
            *LOG_PATH.lock().unwrap() = Some(p.clone());
            break;
        }
    }

    // Also append to out.log if different from primary.
    for p in &paths {
        if LOG_PATH.lock().unwrap().as_ref() == Some(p) {
            continue;
        }
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = OpenOptions::new().create(true).append(true).open(p);
    }

    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".into()
        };
        log_error(&format!("PANIC at {loc}: {msg}"));
        prev(info);
    }));

    log_info("logging initialized");
}

#[allow(dead_code)]
pub fn log_path() -> Option<PathBuf> {
    LOG_PATH.lock().unwrap().clone()
}

fn write_line(level: &str, msg: &str) {
    let line = format!(
        "{} [{}] {}\n",
        chrono::Local::now().format("%H:%M:%S%.3f"),
        level,
        msg
    );
    // Primary
    if let Some(p) = LOG_PATH.lock().unwrap().clone()
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&p)
    {
        let _ = f.write_all(line.as_bytes());
        let _ = f.flush();
    }
    // Always try project out.log too
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(r"e:\CA\IDM\out.log")
    {
        let _ = f.write_all(line.as_bytes());
        let _ = f.flush();
    }
    eprintln!("{line}");
}

pub fn log_info(msg: &str) {
    write_line("INFO", msg);
}

pub fn log_warn(msg: &str) {
    write_line("WARN", msg);
}

pub fn log_error(msg: &str) {
    write_line("ERROR", msg);
}

pub fn log_debug(msg: &str) {
    // Opt-in: set FD_DEBUG=1 for verbose download probing.
    if std::env::var_os("FD_DEBUG").is_some() {
        write_line("DEBUG", msg);
    }
}
