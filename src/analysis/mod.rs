//! Song analysis: genre (MAEST), key (OpenKeyScan), tempo (DeepRhythm) + energy / danceability.
pub mod basic;
pub mod deeprhythm;
pub mod dsp;
pub mod maest;
pub mod models;
pub mod openkey;

use crate::audio;
use crate::journal::Op;
use crate::tags::{self, EditSpec};
use crate::util::{self, Cancel};
use anyhow::{anyhow, Result};
use lofty::tag::ItemKey;
use maest::{TagFormat, Top};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyFormat {
    Standard,
    Camelot,
    OpenKey,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum GenreMode {
    /// Replace the existing genre
    Replace,
    /// Only files whose genre is empty
    OnlyEmpty,
    /// Add to the existing genres
    Append,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AnalysisOptions {
    pub use_maest: bool,
    pub use_key: bool,
    pub use_tempo: bool,
    /// 1 = middle 30 s, 3 = three windows
    pub windows: u8,
    pub maest_full: bool,
    pub tag_format: TagFormat,
    pub top_n: usize,
    /// percent: extra genres only if their probability is above this
    pub threshold: f32,
    pub write_genre: bool,
    pub genre_mode: GenreMode,
    pub write_bpm: bool,
    pub write_key: bool,
    pub key_format: KeyFormat,
    pub write_energy: bool,
    pub write_dance: bool,
    pub keep_bak: bool,
    /// BPM / Key / Energy / Danceability are written only into files where that tag is still empty
    pub only_missing: bool,
    /// files analysed in parallel
    pub threads: usize,
    /// intra-op threads of every model session (ONNX)
    pub model_threads: usize,
    /// do not analyse files that already have everything that would be written (only with only_missing)
    pub skip_complete: bool,
    /// Skip files already analysed (cache)
    pub use_cache: bool,
}

impl Default for AnalysisOptions {
    fn default() -> Self {
        Self {
            use_maest: true,
            use_key: true,
            use_tempo: true,
            windows: 3,
            maest_full: false,
            tag_format: TagFormat::Style,
            top_n: 2,
            threshold: 15.0,
            write_genre: true,
            genre_mode: GenreMode::OnlyEmpty,
            write_bpm: true,
            write_key: true,
            key_format: KeyFormat::Camelot,
            write_energy: false,
            write_dance: false,
            keep_bak: false,
            only_missing: false,
            threads: 2,
            model_threads: 2,
            skip_complete: true,
            use_cache: true,
        }
    }
}

impl AnalysisOptions {
    /// true when the file already has every value this run would write, so analysing it is pointless
    pub fn is_complete(&self, t: &crate::model::Track) -> bool {
        if !(self.only_missing && self.skip_complete) {
            return false;
        }
        let need_bpm = self.use_tempo && self.write_bpm && t.bpm.is_none();
        let need_key = self.use_key && self.write_key && t.key.trim().is_empty();
        let need_genre = self.use_maest && self.write_genre && (self.genre_mode != GenreMode::OnlyEmpty || t.genres.is_empty());
        !(need_bpm || need_key || need_genre)
    }
    pub fn needed_models(&self) -> Vec<models::Model> {
        models::needed(self.use_maest, self.maest_full, self.use_key, self.use_tempo)
    }
    fn signature(&self) -> String {
        format!("m{}k{}t{}w{}f{}", self.use_maest as u8, self.use_key as u8, self.use_tempo as u8, self.windows, self.maest_full as u8)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Analysis {
    pub top: Vec<Top>,
    pub bpm: Option<f64>,
    pub bpm_conf: f64,
    pub key_cls: Option<usize>,
    pub key_conf: f64,
    pub basic: basic::Basic,
    pub damaged: bool,
}

impl Analysis {
    pub fn genres(&self, o: &AnalysisOptions) -> Vec<String> {
        maest::build_tag(&self.top, o.top_n.max(1), o.threshold / 100.0, o.tag_format)
    }
    /// Best BPM estimate: DeepRhythm when available, else the quick estimator.
    pub fn bpm_value(&self) -> Option<f64> {
        self.bpm.or(if self.basic.bpm > 0.0 { Some(self.basic.bpm) } else { None })
    }
    pub fn key_text(&self, f: KeyFormat) -> Option<String> {
        if let Some(c) = self.key_cls {
            let (s, cam, ok, _, _) = openkey::names(c);
            return Some(match f {
                KeyFormat::Standard => s,
                KeyFormat::Camelot => cam,
                KeyFormat::OpenKey => ok,
            });
        }
        if self.basic.cam.is_empty() {
            return None;
        }
        Some(match f {
            KeyFormat::Standard => basic::short_key(&self.basic),
            KeyFormat::Camelot => self.basic.cam.clone(),
            KeyFormat::OpenKey => {
                let c: usize = self.basic.cam.trim_end_matches(|c: char| c.is_alphabetic()).parse().unwrap_or(1);
                format!("{}{}", (c + 4) % 12 + 1, if self.basic.minor { "m" } else { "d" })
            }
        })
    }
}

fn env() -> Result<&'static ort::environment::Environment> {
    static ENV: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    if let Some(e) = ENV.get() {
        return Ok(e);
    }
    let e = ort::init().with_name("tideup").build().map_err(|e| anyhow!("ONNX Runtime: {e}"))?;
    Ok(ENV.get_or_init(|| e))
}

/// Builds an ONNX Runtime session for `model` (errors are converted to plain strings: ort errors are not `Send`).
pub fn make_session(model: &Path, threads: usize, what: &str) -> Result<ort::session::Session> {
    let env = env()?;
    let m = |e: String| anyhow!("{what}: {e}");
    let b = ort::session::Session::builder(env).map_err(|e| m(e.to_string()))?;
    let mut b = b.with_intra_threads(threads.max(1)).map_err(|e| m(e.to_string()))?;
    b.commit_from_file(model).map_err(|e| m(e.to_string()))
}

/// Several independent ONNX sessions of one model. With a single session behind a Mutex all parallel files wait for
/// each other (the CPU stays mostly idle); with a pool every worker thread normally finds a free session.
pub struct Pool<T = ort::session::Session> {
    items: Vec<std::sync::Mutex<T>>,
    next: std::sync::atomic::AtomicUsize,
}

impl Pool<ort::session::Session> {
    pub fn build(model: &Path, threads: usize, n: usize, what: &str) -> Result<Self> {
        Pool::from_fn(n, || make_session(model, threads, what))
    }
}

impl<T> Pool<T> {
    pub fn from_fn(n: usize, mut make: impl FnMut() -> Result<T>) -> Result<Self> {
        let mut items = vec![];
        for _ in 0..n.max(1) {
            items.push(std::sync::Mutex::new(make()?));
        }
        Ok(Pool { items, next: std::sync::atomic::AtomicUsize::new(0) })
    }

    pub fn size(&self) -> usize {
        self.items.len()
    }

    /// Runs `f` on a free session (waits for one only when all are busy).
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let n = self.items.len();
        let start = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % n;
        for k in 0..n {
            if let Ok(mut g) = self.items[(start + k) % n].try_lock() {
                return f(&mut g);
            }
        }
        let mut g = self.items[start].lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }
}

pub struct Engines {
    pub maest: Option<maest::Maest>,
    pub key: Option<openkey::KeyNet>,
    pub tempo: Option<deeprhythm::DeepRhythm>,
}

impl Engines {
    pub fn load(o: &AnalysisOptions) -> Result<Self> {
        let th = o.model_threads.clamp(1, 8);
        let n = o.threads.clamp(1, 8);
        let maest = if o.use_maest {
            let m = if o.maest_full { models::Model::MaestFull } else { models::Model::MaestQuant };
            // the full model is big: at most 4 copies in memory
            Some(maest::Maest::load(&m.path(), &models::Model::MaestConfig.path(), th, if o.maest_full { n.min(4) } else { n })?)
        } else {
            None
        };
        let key = if o.use_key { Some(openkey::KeyNet::load(&models::Model::KeyNet.path(), th, n)?) } else { None };
        let tempo = if o.use_tempo { Some(deeprhythm::DeepRhythm::load(&models::Model::DeepRhythm.path(), th, n)?) } else { None };
        Ok(Engines { maest, key, tempo })
    }
}

pub fn analyze_file(eng: &Engines, path: &Path, o: &AnalysisOptions, cancel: &Cancel) -> Result<Analysis> {
    let d = audio::decode_file(path, Some(1800.0), Some(cancel))?;
    if cancel.is_cancelled() {
        return Err(anyhow!("ακυρώθηκε"));
    }
    if d.frames() < d.sample_rate as usize * 3 {
        return Err(anyhow!("πολύ σύντομο αρχείο (<3 s)"));
    }
    let mono = d.mono();
    let y16 = audio::resample(&mono, d.sample_rate, 16000);
    let mut a = Analysis { damaged: d.damaged, basic: basic::analyze(&y16, 16000.0), ..Default::default() };
    if let Some(m) = &eng.maest {
        a.top = m.classify(&y16, o.windows as usize, 10)?;
    }
    if eng.key.is_some() || eng.tempo.is_some() {
        let mut y44 = audio::resample(&mono, d.sample_rate, 44100);
        let pk = y44.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        if pk > 0.0 {
            let g = 0.95 / pk;
            y44.iter_mut().for_each(|v| *v *= g);
        }
        drop(mono);
        if let Some(k) = &eng.key {
            match k.key(&y44) {
                Ok(r) => {
                    a.key_cls = Some(r.cls);
                    a.key_conf = r.conf;
                }
                Err(e) => {
                    eprintln!("key {}: {e}", path.display());
                    crate::diag::log("key-σφάλμα", format!("{}: {e}", path.display()));
                }
            }
        }
        if cancel.is_cancelled() {
            return Err(anyhow!("ακυρώθηκε"));
        }
        if let Some(t) = &eng.tempo {
            match t.tempo(&y44) {
                Ok(r) => {
                    a.bpm = Some(r.bpm);
                    a.bpm_conf = r.conf;
                }
                Err(e) => {
                    eprintln!("tempo {}: {e}", path.display());
                    crate::diag::log("tempo-σφάλμα", format!("{}: {e}", path.display()));
                }
            }
        }
    }
    Ok(a)
}

/// What gets written for one file.
pub fn write_tags(path: &Path, a: &Analysis, o: &AnalysisOptions) -> Result<Option<Op>> {
    write_impl(path, a, o, false).map(|r| r.0)
}

/// Dry run: would writing this file succeed, and in which mode? The original is never touched.
pub fn probe_tags(path: &Path, a: &Analysis, o: &AnalysisOptions) -> Result<Option<tags::WriteMode>> {
    write_impl(path, a, o, true).map(|r| r.1)
}

fn run_edit(dry: bool, path: &Path, spec: &EditSpec, f: impl FnMut(&mut lofty::file::TaggedFile) -> Result<()>) -> Result<Option<tags::WriteMode>> {
    if dry {
        tags::probe_edit(path, spec, f).map(Some)
    } else {
        tags::safe_edit(path, spec, f).map(|_| None)
    }
}

fn write_impl(path: &Path, a: &Analysis, o: &AnalysisOptions, dry: bool) -> Result<(Option<Op>, Option<tags::WriteMode>)> {
    let mut mode = None;
    let mut sets: Vec<(ItemKey, String)> = vec![];
    let mut genres: Option<Vec<String>> = None;
    let mut keys: Vec<ItemKey> = vec![];
    if o.write_genre {
        let g = a.genres(o);
        if !g.is_empty() {
            keys.push(ItemKey::Genre);
            genres = Some(g);
        }
    }
    if o.write_bpm {
        if let Some(b) = a.bpm_value() {
            keys.push(ItemKey::IntegerBpm);
            sets.push((ItemKey::IntegerBpm, format!("{}", b.round() as i64)));
        }
    }
    if o.write_key {
        if let Some(k) = a.key_text(o.key_format) {
            keys.push(ItemKey::InitialKey);
            sets.push((ItemKey::InitialKey, k));
        }
    }
    if o.write_energy {
        let k = ItemKey::Unknown("ENERGY".into());
        keys.push(k.clone());
        sets.push((k, a.basic.energy.to_string()));
    }
    if o.write_dance {
        let k = ItemKey::Unknown("DANCEABILITY".into());
        keys.push(k.clone());
        sets.push((k, a.basic.dance.to_string()));
    }
    if o.only_missing && !sets.is_empty() {
        let probe: Vec<ItemKey> = sets.iter().map(|(k, _)| k.clone()).collect();
        let cur = tags::read_values(path, &probe)?;
        let filled = |k: &ItemKey| -> bool {
            cur.get(&format!("{k:?}")).map(|v| v.iter().any(|x| if *k == ItemKey::IntegerBpm { tags::parse_bpm(x).is_some() } else { !x.trim().is_empty() })).unwrap_or(false)
        };
        let skip: Vec<ItemKey> = probe.into_iter().filter(|k| filled(k)).collect();
        sets.retain(|(k, _)| !skip.contains(k));
        keys.retain(|k| !skip.contains(k));
    }
    if keys.is_empty() {
        return Ok((None, None));
    }
    let old = tags::read_values(path, &keys)?;
    if let Some(g) = &genres {
        let cur = old.get("Genre").cloned().unwrap_or_default();
        let cur: Vec<String> = cur.iter().flat_map(|s| tags::split_multi(s)).collect();
        let new: Option<Vec<String>> = match o.genre_mode {
            GenreMode::Replace => Some(g.clone()),
            GenreMode::OnlyEmpty => {
                if cur.is_empty() {
                    Some(g.clone())
                } else {
                    None
                }
            }
            GenreMode::Append => {
                let mut v = cur.clone();
                for x in g {
                    if !v.iter().any(|y| y.eq_ignore_ascii_case(x)) {
                        v.push(x.clone());
                    }
                }
                if v == cur {
                    None
                } else {
                    Some(v)
                }
            }
        };
        let spec = EditSpec { allow: keys.clone(), allow_pictures: false, latin1_pictures: false, keep_bak: o.keep_bak };
        mode = run_edit(dry, path, &spec, |tf| {
            if let Some(n) = &new {
                tags::set_genres(tf, n);
            }
            for (k, v) in &sets {
                tags::set_text(tf, k.clone(), v);
            }
            Ok(())
        })?;
    } else {
        let spec = EditSpec { allow: keys.clone(), allow_pictures: false, latin1_pictures: false, keep_bak: o.keep_bak };
        mode = run_edit(dry, path, &spec, |tf| {
            for (k, v) in &sets {
                tags::set_text(tf, k.clone(), v);
            }
            Ok(())
        })?;
    }
    if dry {
        return Ok((None, mode));
    }
    Ok((Some(Op::Tags { path: path.to_path_buf(), old }), mode))
}

/// Results cache: path|size|mtime|engines -> analysis.
#[derive(Default, Serialize, Deserialize)]
pub struct Cache {
    pub map: HashMap<String, Analysis>,
}

impl Cache {
    fn file() -> std::path::PathBuf {
        util::app_dir().join("analysis-cache.json")
    }
    pub fn load() -> Self {
        std::fs::read_to_string(Self::file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string(self) {
            let tmp = Self::file().with_extension("tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, Self::file());
            }
        }
    }
    pub fn key(t: &crate::model::Track, o: &AnalysisOptions) -> String {
        Self::key_for(&t.path, t.size, t.mtime, o)
    }
    pub fn key_for(path: &Path, size: u64, mtime: i64, o: &AnalysisOptions) -> String {
        format!("{}|{}|{}|{}", path.display(), size, mtime, o.signature())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_on_click_track() {
        // 120 BPM clicks over a tone, 16 kHz
        let sr = 16000usize;
        let y: Vec<f32> = (0..sr * 20)
            .map(|i| {
                let beat = sr / 2;
                let p = i % beat;
                let env = if p < 800 { (1.0 - p as f32 / 800.0) * 0.8 } else { 0.0 };
                env * (2.0 * std::f32::consts::PI * 200.0 * i as f32 / sr as f32).sin() + 0.02 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin()
            })
            .collect();
        let b = basic::analyze(&y, sr as f64);
        assert!(b.dur > 19.0);
        assert!(b.energy <= 100 && b.dance <= 100);
        assert!(b.bpm > 40.0 && b.bpm < 220.0);
    }

    #[test]
    fn key_formats() {
        let mut a = Analysis::default();
        a.key_cls = Some(7);
        assert_eq!(a.key_text(KeyFormat::Standard).unwrap(), "Am");
        assert_eq!(a.key_text(KeyFormat::Camelot).unwrap(), "8A");
        assert_eq!(a.key_text(KeyFormat::OpenKey).unwrap(), "1m");
    }

    /// Needs real models: TIDEUP_TEST_MODELS=<dir with keynet.onnx, deeprhythm.onnx> and ORT_DYLIB_PATH.
    #[test]
    #[ignore]
    fn real_models_smoke() {
        let dir = std::path::PathBuf::from(std::env::var("TIDEUP_TEST_MODELS").unwrap());
        let sr = 44100usize;
        // 120 BPM kick pattern + A minor chord, 40 s
        let y: Vec<f32> = (0..sr * 40)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let p = i % (sr / 2);
                let kick = if p < 4000 { (1.0 - p as f32 / 4000.0) * (2.0 * std::f32::consts::PI * 60.0 * t).sin() } else { 0.0 };
                let chord: f32 = [220.0f32, 261.63, 329.63].iter().map(|f| (2.0 * std::f32::consts::PI * f * t).sin()).sum::<f32>() * 0.1;
                (kick * 0.8 + chord).clamp(-1.0, 1.0)
            })
            .collect();
        let k = openkey::KeyNet::load(&dir.join("keynet.onnx"), 2, 1).unwrap().key(&y).unwrap();
        println!("key {} conf {:.2}", openkey::NAMES[k.cls], k.conf);
        let t = deeprhythm::DeepRhythm::load(&dir.join("deeprhythm.onnx"), 2, 1).unwrap().tempo(&y).unwrap();
        println!("tempo {} (coarse {}) conf {:.2}", t.bpm, t.coarse, t.conf);
        assert!((t.bpm - 120.0).abs() < 3.0 || (t.bpm - 60.0).abs() < 2.0 || (t.bpm - 240.0).abs() < 4.0);
    }
}

#[cfg(test)]
mod write_roundtrip {
    use super::*;

    #[test]
    fn written_bpm_key_genre_are_read_back() {
        let src = std::env::var("TIDEUP_SAMPLE").ok().map(std::path::PathBuf::from).or_else(|| walk("/tmp/lib"));
        let Some(src) = src else { return };
        let dir = std::env::temp_dir().join("tideup-wr");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("a.mp3");
        std::fs::copy(&src, &p).unwrap();
        let before = tags::read_track(&p);
        let mut a = Analysis::default();
        a.bpm = Some(127.6);
        a.key_cls = Some(3);
        a.top = vec![Top { label: "Electronic---Ambient".into(), score: 0.6 }];
        let mut o = AnalysisOptions::default();
        o.genre_mode = GenreMode::Replace;
        o.write_energy = true;
        o.write_dance = true;
        a.basic.energy = 72;
        a.basic.dance = 64;
        let h0 = std::fs::read(&p).unwrap();
        let mode = probe_tags(&p, &a, &o).unwrap();
        assert!(mode.is_some());
        assert_eq!(h0, std::fs::read(&p).unwrap(), "probe must not touch the file");
        assert!(!dir.join(".a.mp3.tideup-tmp").exists());
        write_tags(&p, &a, &o).unwrap();
        let after = tags::read_track(&p);
        eprintln!("before bpm={:?} key={:?} genre={:?}", before.bpm, before.key, before.genres);
        eprintln!("after  bpm={:?} key={:?} genre={:?} size {}→{} mtime {}→{}", after.bpm, after.key, after.genres, before.size, after.size, before.mtime, after.mtime);
        assert_eq!(after.bpm.map(|b| b.round() as i64), Some(128));
        assert!(!after.key.is_empty());
        assert!(!after.genres.is_empty());
        let v = tags::read_values(&p, &[ItemKey::Unknown("ENERGY".into()), ItemKey::Unknown("DANCEABILITY".into()), ItemKey::InitialKey, ItemKey::IntegerBpm]).unwrap();
        eprintln!("values {v:?}");
        assert_eq!(v.get("Unknown(\"ENERGY\")").and_then(|x| x.first()).map(|s| s.as_str()), Some("72"));
        assert_eq!(v.get("Unknown(\"DANCEABILITY\")").and_then(|x| x.first()).map(|s| s.as_str()), Some("64"));
    }

    fn walk(d: &str) -> Option<std::path::PathBuf> {
        for e in std::fs::read_dir(d).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(x) = walk(p.to_str()?) {
                    return Some(x);
                }
            } else if p.extension().map(|x| x == "mp3").unwrap_or(false) {
                return Some(p);
            }
        }
        None
    }

    #[test]
    fn only_missing_keeps_existing_values() {
        let Some(src) = std::env::var("TIDEUP_SAMPLE").ok().map(std::path::PathBuf::from) else { return };
        let dir = std::env::temp_dir().join("tideup-om");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("a.mp3");
        std::fs::copy(&src, &p).unwrap();
        let mut a = Analysis::default();
        a.bpm = Some(100.0);
        a.key_cls = Some(3);
        let mut o = AnalysisOptions::default();
        o.write_genre = false;
        write_tags(&p, &a, &o).unwrap();
        let first = tags::read_track(&p);
        // a second analysis with other values must not overwrite when only_missing is set
        a.bpm = Some(150.0);
        a.key_cls = Some(7);
        o.only_missing = true;
        write_tags(&p, &a, &o).unwrap();
        let second = tags::read_track(&p);
        assert_eq!(first.bpm, second.bpm);
        assert_eq!(first.key, second.key);
        o.only_missing = false;
        write_tags(&p, &a, &o).unwrap();
        assert_eq!(tags::read_track(&p).bpm.map(|b| b.round() as i64), Some(150));
    }
}

#[cfg(test)]
mod skip_tests {
    use super::*;
    #[test]
    fn complete_files_are_skipped_only_when_asked() {
        let mut t = crate::model::Track::default();
        let mut o = AnalysisOptions::default();
        assert!(!o.is_complete(&t));
        o.only_missing = true;
        assert!(!o.is_complete(&t)); // nothing there yet
        t.bpm = Some(120.0);
        t.key = "8A".into();
        t.genres = vec!["House".into()];
        assert!(o.is_complete(&t));
        t.bpm = None;
        assert!(!o.is_complete(&t));
        o.use_tempo = false; // tempo not requested -> not needed
        assert!(o.is_complete(&t));
        o.skip_complete = false;
        assert!(!o.is_complete(&t));
    }
}

#[cfg(test)]
mod pool_tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// 8 workers each need the "model" for 100 ms: with one session they take ~800 ms, with 8 sessions ~100 ms
    fn run(sessions: usize) -> Duration {
        let pool = Pool::from_fn(sessions, || Ok(0u32)).unwrap();
        let t0 = Instant::now();
        std::thread::scope(|sc| {
            for _ in 0..8 {
                sc.spawn(|| pool.with(|c| {
                    *c += 1;
                    std::thread::sleep(Duration::from_millis(100));
                }));
            }
        });
        t0.elapsed()
    }

    #[test]
    fn pool_runs_in_parallel() {
        let one = run(1);
        let eight = run(8);
        assert!(one >= Duration::from_millis(750), "{one:?}");
        assert!(eight < Duration::from_millis(400), "{eight:?}");
    }
}
