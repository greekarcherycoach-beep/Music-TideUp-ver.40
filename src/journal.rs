//! Operation journal: every destructive batch is recorded so that it can be undone from the bottom bar.
use crate::tags::{self, EditSpec};
use crate::util;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "op")]
pub enum Op {
    /// File renamed / moved
    Rename { from: PathBuf, to: PathBuf },
    /// File moved to the quarantine folder
    Quarantine { orig: PathBuf, moved: PathBuf },
    /// Text tag values before the change: key name (ItemKey Debug name) -> values
    Tags { path: PathBuf, old: BTreeMap<String, Vec<String>> },
    /// File content replaced (e.g. MP3 repair): `backup` holds the previous bytes
    Restore { path: PathBuf, backup: PathBuf },
    /// Informational only (not undoable): e.g. cover added, file converted
    Note { text: String },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Batch {
    pub time: String,
    pub name: String,
    pub ops: Vec<Op>,
}

fn path() -> PathBuf {
    util::app_dir().join("journal.json")
}

pub fn load() -> Vec<Batch> {
    std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save(b: &[Batch]) {
    // keep the last 200 batches
    let start = b.len().saturating_sub(200);
    if let Ok(s) = serde_json::to_string(&b[start..]) {
        let tmp = path().with_extension("tmp");
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, path());
        }
    }
}

/// Adds batches from an imported session (older than the existing ones, no duplicates by time+name).
pub fn merge(mut incoming: Vec<Batch>) {
    let mut all = load();
    incoming.retain(|b| !all.iter().any(|a| a.time == b.time && a.name == b.name));
    incoming.append(&mut all);
    save(&incoming);
}

pub fn record(name: &str, ops: Vec<Op>) {
    if ops.is_empty() {
        return;
    }
    let mut all = load();
    all.push(Batch { time: util::now_human(), name: name.to_string(), ops });
    save(&all);
}

/// What the "Undo" button would revert (name, number of ops).
pub fn last_undoable() -> Option<(String, usize)> {
    load()
        .iter()
        .rev()
        .find(|b| b.ops.iter().any(|o| !matches!(o, Op::Note { .. })))
        .map(|b| (b.name.clone(), b.ops.iter().filter(|o| !matches!(o, Op::Note { .. })).count()))
}

pub struct UndoReport {
    pub name: String,
    pub done: usize,
    pub errors: Vec<String>,
    pub touched: Vec<PathBuf>,
    pub gone: Vec<PathBuf>,
}

/// Reverts the most recent undoable batch.
pub fn undo_last() -> Option<UndoReport> {
    let mut all = load();
    let idx = all.iter().rposition(|b| b.ops.iter().any(|o| !matches!(o, Op::Note { .. })))?;
    let batch = all.remove(idx);
    let mut rep = UndoReport { name: batch.name.clone(), done: 0, errors: vec![], touched: vec![], gone: vec![] };
    for op in batch.ops.iter().rev() {
        let r: Result<()> = (|| match op {
            Op::Rename { from, to } => {
                util::move_file(to, from)?;
                rep.gone.push(to.clone());
                rep.touched.push(from.clone());
                Ok(())
            }
            Op::Quarantine { orig, moved } => {
                util::move_file(moved, orig)?;
                rep.touched.push(orig.clone());
                Ok(())
            }
            Op::Tags { path, old } => {
                let keys: Vec<_> = old.keys().filter_map(|k| tags::key_from_name(k)).collect();
                let spec = EditSpec::keys(&keys);
                tags::safe_edit(path, &spec, |tf| {
                    for (k, vals) in old {
                        if let Some(key) = tags::key_from_name(k) {
                            if matches!(key, lofty::tag::ItemKey::Genre) {
                                tags::set_genres(tf, vals);
                            } else {
                                tags::set_text(tf, key, &vals.join("; "));
                            }
                        }
                    }
                    Ok(())
                })?;
                rep.touched.push(path.clone());
                Ok(())
            }
            Op::Restore { path, backup } => {
                let data = std::fs::read(backup).map_err(|e| anyhow::anyhow!("backup: {e}"))?;
                let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let tmp = path.with_file_name(format!(".{name}.tideup-tmp"));
                std::fs::write(&tmp, data)?;
                util::clear_readonly(path);
                std::fs::rename(&tmp, path).map_err(|e| anyhow::anyhow!("επαναφορά: {e}"))?;
                rep.touched.push(path.clone());
                Ok(())
            }
            Op::Note { .. } => Ok(()),
        })();
        match r {
            Ok(()) => rep.done += 1,
            Err(e) => rep.errors.push(format!("{e:#}")),
        }
    }
    save(&all);
    Some(rep)
}
