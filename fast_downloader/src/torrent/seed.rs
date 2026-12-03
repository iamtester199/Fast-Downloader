//! Seeding a finished torrent on request (right-click › Seed).
//!
//! Finished torrents are released from the session so their files are free. When
//! the user asks to seed one again it is re-added (librqbit re-checks the files
//! already on disk, downloads nothing) and stays seeding until the user stops it.
//! The info hashes are remembered across restarts.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::db::Database;

const KEY: &str = "torrent_seed_hashes";

fn set() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// What to re-add: the original magnet / .torrent, else a magnet built from the hash.
pub fn seed_source(source: &str, info_hash: &str) -> String {
    let s = source.trim();
    let usable = s.starts_with("magnet:")
        || s.starts_with("http://")
        || s.starts_with("https://")
        || (s.to_lowercase().ends_with(".torrent") && std::path::Path::new(s).is_file());
    if usable { s.to_string() } else { format!("magnet:?xt=urn:btih:{info_hash}") }
}

pub fn load(db: &Database) {
    let saved = db.get_setting(KEY).ok().flatten().unwrap_or_default();
    *set().lock().unwrap() = saved.split(',').filter(|h| !h.is_empty()).map(str::to_lowercase).collect();
}

fn save(db: &Database, s: &HashSet<String>) {
    let mut v: Vec<&str> = s.iter().map(String::as_str).collect();
    v.sort();
    let _ = db.set_setting(KEY, &v.join(","));
}

pub fn mark(db: &Database, info_hash: &str) {
    let mut s = set().lock().unwrap();
    if s.insert(info_hash.to_lowercase()) {
        save(db, &s);
    }
}

pub fn unmark(db: &Database, info_hash: &str) {
    let mut s = set().lock().unwrap();
    if s.remove(&info_hash.to_lowercase()) {
        save(db, &s);
    }
}

pub fn requested(info_hash: &str) -> bool {
    set().lock().unwrap().contains(&info_hash.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_source_prefers_original() {
        assert_eq!(seed_source("magnet:?xt=urn:btih:AB&tr=x", "ab"), "magnet:?xt=urn:btih:AB&tr=x");
        assert_eq!(seed_source("https://t.org/a.torrent", "ab"), "https://t.org/a.torrent");
        // Older rows stored only the hash.
        assert_eq!(seed_source("ab12", "ab12"), "magnet:?xt=urn:btih:ab12");
        assert_eq!(seed_source("", "ab12"), "magnet:?xt=urn:btih:ab12");
        // A local .torrent that was deleted since → magnet.
        assert_eq!(seed_source("C:/nope/gone.torrent", "ab12"), "magnet:?xt=urn:btih:ab12");
    }

    #[test]
    fn requested_hashes_persist() {
        let path = std::env::temp_dir().join(format!("fd_seed_{}.db", std::process::id()));
        let db = Database::init_at(path.clone()).unwrap();
        mark(&db, "ABCD");
        assert!(requested("abcd"));
        *set().lock().unwrap() = HashSet::new();
        load(&db);
        assert!(requested("ABCD"), "survives restart");
        unmark(&db, "abcd");
        load(&db);
        assert!(!requested("abcd"));
        let _ = std::fs::remove_file(path);
    }
}
