//! Persistent settings (JSON in the user's config folder).
use crate::util;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Discogs personal token supplied by the user (can be changed in the Settings window).
pub const DEFAULT_DISCOGS_TOKEN: &str = "qaNWYfuipngZMbwmLJmTqKfSALgWAGCSVBSNIFfp";

/// AcoustID application key supplied by the user (audio fingerprint lookups; can be changed in the Settings window).
pub const DEFAULT_ACOUSTID_KEY: &str = "vxGPSVyrvr";

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// Not remembered between runs: the program always starts with an empty folder list.
    #[serde(skip)]
    pub folders: Vec<PathBuf>,
    pub recursive: bool,
    pub threads: usize,
    pub discogs_token: String,
    pub lastfm_key: String,
    pub acoustid_key: String,
    /// Where "quarantined" files go (None = default app folder)
    pub quarantine_dir: Option<PathBuf>,
    /// Keep a `.bak` copy of every file whose tags are rewritten
    pub keep_bak: bool,
    pub rename: crate::rename::RenameOptions,
    pub dupes: crate::dupes::DupeOptions,
    pub covers: crate::covers::CoverOptions,
    pub analysis: crate::analysis::AnalysisOptions,
    pub convert: crate::convert::ConvertOptions,
    pub genres: crate::genres::GenreOptions,
    pub repair: crate::repair::RepairOptions,
    pub edit: crate::edit::ToolSpec,
}

impl Default for Settings {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        Settings {
            folders: vec![],
            recursive: true,
            threads: cores.clamp(2, 8),
            discogs_token: DEFAULT_DISCOGS_TOKEN.to_string(),
            lastfm_key: String::new(),
            acoustid_key: DEFAULT_ACOUSTID_KEY.to_string(),
            quarantine_dir: None,
            keep_bak: false,
            rename: Default::default(),
            dupes: Default::default(),
            covers: Default::default(),
            analysis: Default::default(),
            convert: Default::default(),
            genres: Default::default(),
            repair: Default::default(),
            edit: Default::default(),
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        util::app_dir().join("settings.json")
    }
    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let tmp = Self::path().with_extension("tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, Self::path());
            }
        }
    }
    pub fn quarantine_root(&self) -> PathBuf {
        self.quarantine_dir.clone().unwrap_or_else(util::default_quarantine_dir)
    }
}

/// Portable "session": all options, optionally the folder list and the action journal (for moving to another PC).
#[derive(Serialize, Deserialize)]
pub struct Session {
    pub version: u32,
    pub settings: serde_json::Value,
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    #[serde(default)]
    pub journal: Vec<crate::journal::Batch>,
}

pub fn export_session(s: &Settings, include_keys: bool, include_folders: bool, include_journal: bool) -> anyhow::Result<String> {
    let mut v = serde_json::to_value(s)?;
    if !include_keys {
        v["discogs_token"] = serde_json::Value::String(String::new());
        v["lastfm_key"] = serde_json::Value::String(String::new());
        v["acoustid_key"] = serde_json::Value::String(String::new());
    }
    let sess = Session {
        version: 1,
        settings: v,
        folders: if include_folders { s.folders.clone() } else { vec![] },
        journal: if include_journal { crate::journal::load() } else { vec![] },
    };
    Ok(serde_json::to_string_pretty(&sess)?)
}

/// Applies a session on top of `cur`. Empty API keys in the file keep the current ones.
pub fn import_session(cur: &Settings, text: &str) -> anyhow::Result<(Settings, usize)> {
    let sess: Session = serde_json::from_str(text).map_err(|e| anyhow::anyhow!("μη έγκυρο αρχείο συνεδρίας: {e}"))?;
    let mut new: Settings = serde_json::from_value(sess.settings)?;
    if new.discogs_token.trim().is_empty() {
        new.discogs_token = cur.discogs_token.clone();
    }
    if new.acoustid_key.trim().is_empty() {
        new.acoustid_key = cur.acoustid_key.clone();
    }
    if new.lastfm_key.trim().is_empty() {
        new.lastfm_key = cur.lastfm_key.clone();
    }
    new.folders = if sess.folders.is_empty() { cur.folders.clone() } else { sess.folders };
    let n = sess.journal.len();
    if n > 0 {
        crate::journal::merge(sess.journal);
    }
    Ok((new, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_roundtrip_keeps_keys_private() {
        let mut a = Settings::default();
        a.threads = 3;
        a.folders = vec![PathBuf::from("/m")];
        let txt = export_session(&a, false, true, false).unwrap();
        assert!(!txt.contains(DEFAULT_DISCOGS_TOKEN));
        assert!(!txt.contains(DEFAULT_ACOUSTID_KEY));
        let mut cur = Settings::default();
        cur.threads = 7;
        let (b, _) = import_session(&cur, &txt).unwrap();
        assert_eq!(b.threads, 3);
        assert_eq!(b.discogs_token, cur.discogs_token);
        assert_eq!(b.folders, a.folders);
        assert!(import_session(&cur, "not json").is_err());
    }
}
