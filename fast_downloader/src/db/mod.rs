use std::path::PathBuf;
use std::sync::Mutex;
use rusqlite::{params, Connection, Result};

#[derive(Debug, Clone)]
pub struct DownloadRecord {
    pub id: String,
    pub url: String,
    pub filename: String,
    pub save_path: String,
    pub total_size: i64,
    pub downloaded_bytes: i64,
    pub status: String,
    pub speed: i64,
    pub threads: i64,
    pub category: String,
    pub created_at: String,
    pub completed_at: Option<String>,
}

/// A finished torrent that was released from the BitTorrent session (its files
/// are no longer held open) but stays in the download list.
#[derive(Debug, Clone, PartialEq)]
pub struct DoneTorrent {
    pub id: String,
    pub info_hash: String,
    pub source: String,
    pub name: String,
    pub save_path: String,
    pub total_size: u64,
    pub created_at: String,
}

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn init() -> Result<Self> {
        Self::init_at(get_database_path())
    }

    pub fn init_at(db_path: PathBuf) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let conn = Connection::open(&db_path)?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS downloads (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL,
                filename TEXT NOT NULL,
                save_path TEXT NOT NULL,
                total_size INTEGER NOT NULL,
                downloaded_bytes INTEGER NOT NULL,
                status TEXT NOT NULL,
                speed INTEGER NOT NULL DEFAULT 0,
                threads INTEGER NOT NULL DEFAULT 8,
                category TEXT NOT NULL DEFAULT 'General',
                created_at TEXT NOT NULL,
                completed_at TEXT
            )",
            [],
        )?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            )",
            [],
        )?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS torrents (
                id TEXT PRIMARY KEY,
                info_hash TEXT NOT NULL,
                source TEXT NOT NULL,
                name TEXT NOT NULL,
                save_path TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL
            )",
            [],
        )?;

        // Added in v1.8: size of released (finished) torrents. Errors = already there.
        let _ = conn.execute(
            "ALTER TABLE torrents ADD COLUMN total_size INTEGER NOT NULL DEFAULT 0",
            [],
        );

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn upsert_torrent(
        &self,
        id: &str,
        info_hash: &str,
        source: &str,
        name: &str,
        save_path: &str,
        status: &str,
        created_at: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO torrents (id, info_hash, source, name, save_path, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                 info_hash = CASE WHEN excluded.info_hash = '' THEN torrents.info_hash ELSE excluded.info_hash END,
                 source = CASE WHEN excluded.source = '' THEN torrents.source ELSE excluded.source END,
                 name = excluded.name, save_path = excluded.save_path, status = excluded.status",
            params![id, info_hash, source, name, save_path, status, created_at],
        )?;
        Ok(())
    }

    /// Row for a torrent that was *just added*. librqbit reuses session ids, so an
    /// old row under the same id (another torrent) must not lend it its date.
    #[allow(clippy::too_many_arguments)]
    pub fn start_torrent_row(
        &self,
        id: &str,
        info_hash: &str,
        source: &str,
        name: &str,
        save_path: &str,
        status: &str,
        created_at: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO torrents (id, info_hash, source, name, save_path, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, info_hash, source, name, save_path, status, created_at],
        )?;
        Ok(())
    }

    /// First-added time of the torrent row `id` — only if the row belongs to
    /// `info_hash` (or does not know its hash yet).
    pub fn torrent_created_at_for(&self, id: &str, info_hash: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        let (hash, at): (String, String) = conn
            .query_row(
                "SELECT info_hash, created_at FROM torrents WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()?;
        (hash.is_empty() || hash.eq_ignore_ascii_case(info_hash)).then_some(at)
    }

    /// When the torrent was first added (kept across status updates).
    #[cfg(test)]
    pub fn torrent_created_at(&self, id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT created_at FROM torrents WHERE id = ?1", params![id], |r| r.get(0))
            .ok()
    }

    /// Move a live row (`torrent:<n>`) to a released record `tdone:<info_hash>`,
    /// keeping when it was first added.
    pub fn complete_torrent(
        &self,
        live_id: &str,
        info_hash: &str,
        name: &str,
        save_path: &str,
        total_size: u64,
    ) -> Result<String> {
        let id = format!("tdone:{info_hash}");
        let conn = self.conn.lock().unwrap();
        let prev: Option<(String, String)> = conn
            .query_row(
                "SELECT source, created_at FROM torrents WHERE id = ?1",
                params![live_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let (source, created_at) = prev.unwrap_or_else(|| {
            (info_hash.to_string(), chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string())
        });
        conn.execute(
            "INSERT OR REPLACE INTO torrents (id, info_hash, source, name, save_path, status, created_at, total_size)
             VALUES (?1, ?2, ?3, ?4, ?5, 'Completed', ?6, ?7)",
            params![id, info_hash, source, name, save_path, created_at, total_size as i64],
        )?;
        conn.execute("DELETE FROM torrents WHERE id = ?1", params![live_id])?;
        Ok(id)
    }

    pub fn done_torrents(&self) -> Vec<DoneTorrent> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, info_hash, source, name, save_path, total_size, created_at
             FROM torrents WHERE id LIKE 'tdone:%' ORDER BY created_at DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            Ok(DoneTorrent {
                id: r.get(0)?,
                info_hash: r.get(1)?,
                source: r.get(2)?,
                name: r.get(3)?,
                save_path: r.get(4)?,
                total_size: r.get::<_, i64>(5)?.max(0) as u64,
                created_at: r.get(6)?,
            })
        })
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    }

    pub fn delete_torrent(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM torrents WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT value FROM settings WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn insert_download(&self, record: &DownloadRecord) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO downloads (
                id, url, filename, save_path, total_size, downloaded_bytes,
                status, speed, threads, category, created_at, completed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                record.id,
                record.url,
                record.filename,
                record.save_path,
                record.total_size,
                record.downloaded_bytes,
                record.status,
                record.speed,
                record.threads,
                record.category,
                record.created_at,
                record.completed_at
            ],
        )?;
        Ok(())
    }

    pub fn update_progress(&self, id: &str, downloaded: u64, total: u64, speed: u64, status: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE downloads SET downloaded_bytes = ?1, total_size = ?2, speed = ?3, status = ?4 WHERE id = ?5",
            params![downloaded as i64, total as i64, speed as i64, status, id],
        )?;
        Ok(())
    }

    pub fn update_status(&self, id: &str, status: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE downloads SET status = ?1 WHERE id = ?2",
            params![status, id],
        )?;
        Ok(())
    }

    pub fn set_completed(&self, id: &str, completed_at: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE downloads SET status = 'Completed', completed_at = ?1 WHERE id = ?2",
            params![completed_at, id],
        )?;
        Ok(())
    }

    pub fn update_save_path(&self, id: &str, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let name = std::path::Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        conn.execute(
            "UPDATE downloads SET save_path = ?1, filename = CASE WHEN ?3 = '' THEN filename ELSE ?3 END WHERE id = ?2",
            params![path, id, name],
        )?;
        Ok(())
    }

    pub fn update_url(&self, id: &str, url: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE downloads SET url = ?1 WHERE id = ?2", params![url, id])?;
        Ok(())
    }

    pub fn delete_download(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM downloads WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn load_all(&self) -> Result<Vec<DownloadRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, url, filename, save_path, total_size, downloaded_bytes,
                    status, speed, threads, category, created_at, completed_at
             FROM downloads ORDER BY created_at DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(DownloadRecord {
                id: row.get(0)?,
                url: row.get(1)?,
                filename: row.get(2)?,
                save_path: row.get(3)?,
                total_size: row.get(4)?,
                downloaded_bytes: row.get(5)?,
                status: row.get(6)?,
                speed: row.get(7)?,
                threads: row.get(8)?,
                category: row.get(9)?,
                created_at: row.get(10)?,
                completed_at: row.get(11)?,
            })
        })?;

        let mut list = Vec::new();
        for rec in rows.flatten() {
            list.push(rec);
        }
        Ok(list)
    }
}

/// `%APPDATA%\FastDownloader` — database, torrent session (and nothing else).
pub fn app_data_dir() -> PathBuf {
    get_database_path().parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
}

fn get_database_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let path = PathBuf::from(appdata).join("FastDownloader").join("downloads.db");
            return path;
        }
    }
    PathBuf::from("downloads.db")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn torrent_upsert_keeps_first_added_time() {
        let path = std::env::temp_dir().join(format!("fd_db_{}.db", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        let db = Database::init_at(path.clone()).unwrap();
        db.upsert_torrent("torrent:1", "", "magnet:?x", "magnet:?x", "D:/T", "Downloading", "2026-11-10 10:00:00").unwrap();
        db.upsert_torrent("torrent:1", "abc", "abc", "Movie", "D:/T/Movie", "Seeding", "2026-11-10 12:34:56").unwrap();
        assert_eq!(db.torrent_created_at("torrent:1").as_deref(), Some("2026-11-10 10:00:00"));
        assert_eq!(db.torrent_created_at("torrent:9"), None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn saved_path_update_also_renames_the_record() {
        let path = std::env::temp_dir().join(format!("fd_db4_{}.db", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        let db = Database::init_at(path.clone()).unwrap();
        db.insert_download(&DownloadRecord {
            id: "v1".into(), url: "u".into(), filename: "Clip.mp4".into(), save_path: "D:/V/Clip.mp4".into(),
            total_size: 0, downloaded_bytes: 0, status: "Queued".into(), speed: 0, threads: 8,
            category: "Video".into(), created_at: "2026-11-10 12:00:00".into(), completed_at: None,
        }).unwrap();
        db.update_save_path("v1", "D:/V/Clip.webm").unwrap();
        let r = db.load_all().unwrap().into_iter().find(|r| r.id == "v1").unwrap();
        assert_eq!((r.save_path.as_str(), r.filename.as_str()), ("D:/V/Clip.webm", "Clip.webm"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn reused_session_id_gets_a_fresh_date() {
        let path = std::env::temp_dir().join(format!("fd_db3_{}.db", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        let db = Database::init_at(path.clone()).unwrap();
        // Stale row left by an older torrent that had session id 3.
        db.upsert_torrent("torrent:3", "old", "magnet:?old", "Old", "D:/T/Old", "Seeding", "2026-10-01 08:00:00").unwrap();
        assert_eq!(db.torrent_created_at_for("torrent:3", "new"), None, "row is another torrent's");
        assert_eq!(db.torrent_created_at_for("torrent:3", "OLD").as_deref(), Some("2026-10-01 08:00:00"));
        db.start_torrent_row("torrent:3", "", "magnet:?new", "New", "D:/T/New", "Downloading", "2026-11-10 12:00:00").unwrap();
        assert_eq!(db.torrent_created_at("torrent:3").as_deref(), Some("2026-11-10 12:00:00"));
        // Hash unknown at add time → the first status refresh fills it; date stays.
        assert_eq!(db.torrent_created_at_for("torrent:3", "new").as_deref(), Some("2026-11-10 12:00:00"));
        db.upsert_torrent("torrent:3", "new", "", "New", "D:/T/New", "Downloading", "2026-11-10 12:05:00").unwrap();
        assert_eq!(db.torrent_created_at_for("torrent:3", "new").as_deref(), Some("2026-11-10 12:00:00"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn released_torrent_keeps_source_and_added_time() {
        let path = std::env::temp_dir().join(format!("fd_db2_{}.db", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
        let db = Database::init_at(path.clone()).unwrap();
        db.upsert_torrent("torrent:2", "", "magnet:?xt=urn:btih:ff", "Show", "D:/T/Show", "Downloading", "2026-11-10 09:00:00").unwrap();
        // Status refresh without a source must not wipe the magnet link.
        db.upsert_torrent("torrent:2", "ff", "", "Show", "D:/T/Show", "Seeding", "2026-11-10 11:00:00").unwrap();
        let id = db.complete_torrent("torrent:2", "ff", "Show", "D:/T/Show", 1234).unwrap();
        assert_eq!(id, "tdone:ff");
        assert_eq!(db.torrent_created_at("torrent:2"), None, "live row moved");
        assert_eq!(
            db.done_torrents(),
            vec![DoneTorrent {
                id: "tdone:ff".into(),
                info_hash: "ff".into(),
                source: "magnet:?xt=urn:btih:ff".into(),
                name: "Show".into(),
                save_path: "D:/T/Show".into(),
                total_size: 1234,
                created_at: "2026-11-10 09:00:00".into(),
            }]
        );
        // Released twice (e.g. re-added and finished again) → still one row.
        db.upsert_torrent("torrent:5", "ff", "magnet:?xt=urn:btih:ff", "Show", "D:/T/Show", "Seeding", "2026-11-10 12:00:00").unwrap();
        db.complete_torrent("torrent:5", "ff", "Show", "D:/T/Show", 1234).unwrap();
        assert_eq!(db.done_torrents().len(), 1);
        db.delete_torrent("tdone:ff").unwrap();
        assert!(db.done_torrents().is_empty());
        let _ = std::fs::remove_file(path);
    }
}
