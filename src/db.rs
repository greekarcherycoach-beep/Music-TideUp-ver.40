//! Local SQLite database (`library.db`): scan cache, cached diagnoses / audio checks and cached web answers.
//! Everything degrades gracefully: if the database cannot be opened, the program simply works without caches.
use crate::model::Track;
use crate::util;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Bump when the tag reader changes in a way that makes cached tracks wrong.
pub const READER_VERSION: i64 = 4;

static DB: OnceLock<Option<Mutex<Connection>>> = OnceLock::new();

fn open() -> Option<Mutex<Connection>> {
    let _ = std::fs::remove_file(util::app_dir().join("scan-cache.json")); // old JSON cache
    let path = util::app_dir().join("library.db");
    let c = Connection::open(path).ok()?;
    let _ = c.pragma_update(None, "journal_mode", "WAL");
    let _ = c.pragma_update(None, "synchronous", "NORMAL");
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS tracks(path TEXT PRIMARY KEY, size INTEGER, mtime INTEGER, ver INTEGER, json TEXT);
         CREATE TABLE IF NOT EXISTS kv(kind TEXT, path TEXT, size INTEGER, mtime INTEGER, json TEXT, PRIMARY KEY(kind, path));
         CREATE TABLE IF NOT EXISTS http(url TEXT PRIMARY KEY, ts INTEGER, body TEXT);",
    )
    .ok()?;
    Some(Mutex::new(c))
}

fn with<R>(f: impl FnOnce(&mut Connection) -> rusqlite::Result<R>) -> Option<R> {
    let m = DB.get_or_init(open).as_ref()?;
    let mut g = m.lock().ok()?;
    f(&mut g).ok()
}

fn key(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------- tracks (scan cache)

pub fn tracks_load() -> HashMap<PathBuf, Track> {
    with(|c| {
        let mut st = c.prepare("SELECT json FROM tracks WHERE ver = ?1")?;
        let rows = st.query_map(params![READER_VERSION], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|j| j.ok()).filter_map(|j| serde_json::from_str::<Track>(&j).ok()).map(|t| (t.path.clone(), t)).collect())
    })
    .unwrap_or_default()
}

/// Inserts / replaces the given tracks and removes the given paths, in one transaction.
pub fn tracks_save(upsert: &[&Track], delete: &[PathBuf]) {
    with(|c| {
        let tx = c.transaction()?;
        {
            let mut up = tx.prepare("INSERT OR REPLACE INTO tracks(path,size,mtime,ver,json) VALUES (?1,?2,?3,?4,?5)")?;
            for t in upsert {
                if let Ok(j) = serde_json::to_string(t) {
                    up.execute(params![key(&t.path), t.size as i64, t.mtime, READER_VERSION, j])?;
                }
            }
            let mut del = tx.prepare("DELETE FROM tracks WHERE path = ?1")?;
            for p in delete {
                del.execute(params![key(p)])?;
            }
        }
        tx.commit()
    });
}

pub fn tracks_clear() {
    with(|c| c.execute("DELETE FROM tracks", []));
}

// ---------------------------------------------------------------- per-file results (diagnoses, audio checks…)

/// Cached JSON of `kind` for a file, valid only while size and modification time are unchanged.
pub fn kv_get(kind: &str, path: &Path, size: u64, mtime: i64) -> Option<String> {
    with(|c| c.query_row("SELECT json FROM kv WHERE kind=?1 AND path=?2 AND size=?3 AND mtime=?4", params![kind, key(path), size as i64, mtime], |r| r.get::<_, String>(0)).optional()).flatten()
}

pub fn kv_put(kind: &str, path: &Path, size: u64, mtime: i64, json: &str) {
    with(|c| c.execute("INSERT OR REPLACE INTO kv(kind,path,size,mtime,json) VALUES (?1,?2,?3,?4,?5)", params![kind, key(path), size as i64, mtime, json]));
}

pub fn kv_clear() {
    with(|c| c.execute("DELETE FROM kv", []));
}

/// Size and modification time of a file as stored in the cache keys.
pub fn stamp(p: &Path) -> Option<(u64, i64)> {
    std::fs::metadata(p).ok().map(|md| (md.len(), util::mtime_secs(&md)))
}

// ---------------------------------------------------------------- web answers

pub fn http_get(url: &str, max_age_secs: i64) -> Option<String> {
    with(|c| c.query_row("SELECT body FROM http WHERE url=?1 AND ts>=?2", params![url, now() - max_age_secs], |r| r.get::<_, String>(0)).optional()).flatten()
}

pub fn http_put(url: &str, body: &str) {
    with(|c| c.execute("INSERT OR REPLACE INTO http(url,ts,body) VALUES (?1,?2,?3)", params![url, now(), body]));
}

pub fn http_clear() {
    with(|c| c.execute("DELETE FROM http", []));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kv_and_http_roundtrip() {
        let p = PathBuf::from("/x/y.mp3");
        kv_put("test-kind", &p, 10, 5, "{\"a\":1}");
        assert_eq!(kv_get("test-kind", &p, 10, 5).as_deref(), Some("{\"a\":1}"));
        assert!(kv_get("test-kind", &p, 11, 5).is_none());
        assert!(kv_get("test-kind", &p, 10, 6).is_none());
        http_put("https://example.test/q", "body");
        assert_eq!(http_get("https://example.test/q", 60).as_deref(), Some("body"));
        assert!(http_get("https://example.test/q", -10).is_none());
    }

    #[test]
    fn tracks_roundtrip() {
        let t = Track { path: PathBuf::from("/db-test/a.mp3"), size: 3, mtime: 4, ..Default::default() };
        tracks_save(&[&t], &[]);
        assert!(tracks_load().contains_key(&t.path));
        tracks_save(&[], &[t.path.clone()]);
        assert!(!tracks_load().contains_key(&t.path));
    }
}
