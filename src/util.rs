//! Small shared helpers: formatting, paths, quarantine moves, app directories.
use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const AUDIO_EXTS: &[&str] = &["mp3", "flac", "m4a", "m4b", "mp4", "aac", "ogg", "oga", "opus", "wav", "wma", "aif", "aiff", "ape", "wv"];

pub fn is_audio(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn ext_of(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn human_size(n: u64) -> String {
    let mut v = n as f64;
    for u in ["B", "KB", "MB", "GB", "TB"] {
        if v < 1024.0 || u == "TB" {
            return if u == "B" { format!("{} B", n) } else { format!("{:.2} {}", v, u) };
        }
        v /= 1024.0;
    }
    unreachable!()
}

pub fn fmt_duration(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "–".into();
    }
    let s = secs.round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn now_stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

pub fn now_human() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// `%APPDATA%/MusicLibraryTideUp` (Windows) or the platform equivalent.
pub fn app_dir() -> PathBuf {
    let d = dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("MusicLibraryTideUp");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Models are large; keep them in the local (non-roaming) data dir.
pub fn models_dir() -> PathBuf {
    let d = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("MusicLibraryTideUp").join("models");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn default_quarantine_dir() -> PathBuf {
    let d = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("MusicLibraryTideUp").join("quarantine");
    d
}

/// A cancellation flag that can be cloned into worker threads.
#[derive(Clone, Default)]
pub struct Cancel(pub Arc<AtomicBool>);
impl Cancel {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
        // a paused job must wake up to notice the cancellation
        crate::jobs::resume();
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    pub fn reset(&self) {
        self.0.store(false, Ordering::Relaxed)
    }
}

/// Returns `p` if free, otherwise `name (1).ext`, `name (2).ext`, ...
pub fn unique_path(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let dir = p.parent().unwrap_or_else(|| Path::new("."));
    for i in 1..10_000 {
        let c = dir.join(format!("{} ({}){}", stem, i, ext));
        if !c.exists() {
            return c;
        }
    }
    p.to_path_buf()
}

/// Rename that also works across drives (copy + verify + delete) and never overwrites.
pub fn move_file(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("δημιουργία φακέλου {}", parent.display()))?;
    }
    if dst.exists() {
        return Err(anyhow!("ο προορισμός υπάρχει ήδη: {}", dst.display()));
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Different volume (or locked): copy, verify size, then remove the source
            let n = std::fs::copy(src, dst).with_context(|| format!("αντιγραφή {}", src.display()))?;
            let want = std::fs::metadata(src)?.len();
            if n != want {
                let _ = std::fs::remove_file(dst);
                return Err(anyhow!("η αντιγραφή δεν ολοκληρώθηκε σωστά"));
            }
            std::fs::remove_file(src).with_context(|| format!("διαγραφή πηγής {}", src.display()))?;
            Ok(())
        }
    }
}

/// Moves a file to `<quarantine>/<drive>/<path without drive>` (like Dupe Hunter). Returns the new path.
pub fn quarantine(src: &Path, quarantine_root: &Path) -> Result<PathBuf> {
    let abs = std::fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    let mut rel = PathBuf::new();
    for c in abs.components() {
        use std::path::Component::*;
        match c {
            Prefix(p) => {
                let s = p.as_os_str().to_string_lossy().replace(['\\', ':', '?', '/'], "");
                let s = s.trim_start_matches("UNC").to_string();
                rel.push(if s.is_empty() { "drive".into() } else { s });
            }
            Normal(n) => rel.push(n),
            _ => {}
        }
    }
    let dst = unique_path(&quarantine_root.join(rel));
    move_file(src, &dst)?;
    Ok(dst)
}

/// Sends a file to the OS recycle bin.
pub fn recycle(src: &Path) -> Result<()> {
    trash::delete(src).map_err(|e| anyhow!("Κάδος ανακύκλωσης: {}", e))
}

/// Clears the read-only attribute (Windows) so that the file can be replaced.
pub fn clear_readonly(p: &Path) {
    if let Ok(md) = std::fs::metadata(p) {
        let mut perm = md.permissions();
        if perm.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(p, perm);
        }
    }
}

pub fn mtime_secs(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Opens a web address in the default browser (no shell involved, so `&` in the address is safe).
pub fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    r.map(|_| ())
}
