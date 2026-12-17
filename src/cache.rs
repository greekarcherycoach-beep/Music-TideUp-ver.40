//! Scan cache on top of the SQLite database: a file whose size and modification time are unchanged is not re-read
//! (this includes files that could not be read — they are retried when the file changes or the reader is updated).
use crate::db;
use crate::model::Track;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct ScanCache {
    map: HashMap<PathBuf, Track>,
}

impl ScanCache {
    pub fn load() -> Self {
        ScanCache { map: db::tracks_load() }
    }

    /// The cached track when the file still has the same size and mtime.
    pub fn get(&self, p: &Path, size: u64, mtime: i64) -> Option<Track> {
        self.map.get(p).filter(|t| t.size == size && t.mtime == mtime).cloned()
    }

    /// Writes only what changed: new / modified tracks are upserted, tracks of the scanned folders that vanished are deleted.
    pub fn save(self, tracks: &[Track], roots: &[PathBuf]) {
        let mut upsert: Vec<&Track> = vec![];
        let mut present = std::collections::HashSet::with_capacity(tracks.len());
        for t in tracks {
            present.insert(&t.path);
            match self.map.get(&t.path) {
                Some(old) if old.size == t.size && old.mtime == t.mtime => {}
                _ => upsert.push(t),
            }
        }
        let delete: Vec<PathBuf> = self.map.keys().filter(|p| roots.iter().any(|r| p.starts_with(r)) && !present.contains(*p)).cloned().collect();
        db::tracks_save(&upsert, &delete);
    }

    pub fn clear() {
        db::tracks_clear();
        db::kv_clear();
        db::http_clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_only_if_unchanged() {
        let mut c = ScanCache::default();
        let t = Track { path: PathBuf::from("/x/a.mp3"), size: 10, mtime: 5, ..Default::default() };
        c.map.insert(t.path.clone(), t);
        assert!(c.get(Path::new("/x/a.mp3"), 10, 5).is_some());
        assert!(c.get(Path::new("/x/a.mp3"), 11, 5).is_none());
        assert!(c.get(Path::new("/x/a.mp3"), 10, 6).is_none());
    }
}
