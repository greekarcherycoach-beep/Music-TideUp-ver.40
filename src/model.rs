//! Shared data model: one `Track` per audio file in the library.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Track {
    pub path: PathBuf,
    pub size: u64,
    /// Unix seconds
    pub mtime: i64,
    /// lower-case extension without the dot
    pub ext: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub albumartist: String,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub year: Option<u32>,
    pub genres: Vec<String>,
    pub bpm: Option<f32>,
    /// Initial key as stored in the tag (free text)
    pub key: String,
    pub has_cover: bool,
    pub duration: f64,
    /// kbps (0 = unknown)
    pub bitrate: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub bit_depth: Option<u8>,
    /// Set when the file could not be parsed (tags are then empty)
    pub error: Option<String>,
}

impl Track {
    /// false only for files whose contents could not be read at all (no tags, no duration)
    pub fn readable(&self) -> bool {
        self.error.is_none() || self.duration > 0.0
    }

    pub fn file_name(&self) -> String {
        self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
    pub fn stem(&self) -> String {
        self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or_else(|| Path::new(""))
    }
    pub fn genre_string(&self) -> String {
        self.genres.join("; ")
    }
}

#[derive(Default)]
pub struct Library {
    pub tracks: Vec<Track>,
    pub roots: Vec<PathBuf>,
    index: HashMap<PathBuf, usize>,
    /// Changes whenever the contents change (lets callers cache derived data).
    pub gen: u64,
}

impl Library {
    pub fn new(roots: Vec<PathBuf>, tracks: Vec<Track>) -> Self {
        let mut l = Library { tracks, roots, index: HashMap::new(), gen: 0 };
        l.reindex();
        l
    }
    fn reindex(&mut self) {
        static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.gen = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.index = self.tracks.iter().enumerate().map(|(i, t)| (t.path.clone(), i)).collect();
    }
    pub fn get(&self, p: &Path) -> Option<&Track> {
        self.index.get(p).map(|&i| &self.tracks[i])
    }
    pub fn len(&self) -> usize {
        self.tracks.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }
    /// Remove `removed` paths and insert/replace the given tracks.
    pub fn apply_refresh(&mut self, removed: &[PathBuf], changed: Vec<Track>) {
        if !removed.is_empty() {
            let rm: std::collections::HashSet<&PathBuf> = removed.iter().collect();
            self.tracks.retain(|t| !rm.contains(&t.path));
            self.reindex();
        }
        self.gen = self.gen.wrapping_add(1_000_000_007);
        for t in changed {
            match self.index.get(&t.path) {
                Some(&i) => self.tracks[i] = t,
                None => {
                    self.index.insert(t.path.clone(), self.tracks.len());
                    self.tracks.push(t);
                }
            }
        }
        self.tracks.sort_by_cached_key(|t| t.path.to_string_lossy().to_lowercase());
        self.reindex();
    }
}

/// Numbers shown on the overview page and in the status bar, computed in a single pass.
#[derive(Clone, Default)]
pub struct LibStats {
    pub n: usize,
    pub size: u64,
    pub dur: f64,
    pub no_cover: usize,
    pub no_genre: usize,
    pub no_bpm: usize,
    pub no_key: usize,
    pub bad: usize,
    /// files whose contents cannot be read at all (their tags are unknown, so they are left out of the "missing" counts)
    pub unreadable: usize,
    pub mp3: usize,
    pub convertible: usize,
    pub fmts: std::collections::BTreeMap<String, usize>,
}

impl LibStats {
    pub fn of(tr: &[Track]) -> LibStats {
        let mut s = LibStats { n: tr.len(), ..Default::default() };
        for t in tr {
            s.size += t.size;
            s.dur += t.duration;
            let ok = t.readable();
            s.no_cover += (ok && !t.has_cover) as usize;
            s.no_genre += (ok && t.genres.is_empty()) as usize;
            s.no_bpm += (ok && t.bpm.is_none()) as usize;
            s.no_key += (ok && t.key.trim().is_empty()) as usize;
            s.bad += t.error.is_some() as usize;
            s.unreadable += !ok as usize;
            s.mp3 += (t.ext == "mp3") as usize;
            s.convertible += matches!(t.ext.as_str(), "flac" | "wav" | "m4a" | "ogg" | "aiff" | "aif" | "wv") as usize;
            *s.fmts.entry(t.ext.to_uppercase()).or_default() += 1;
        }
        s
    }
}
