//! Duplicate detection (exact content, same audio stream, same song by name / tags + duration) and junk finder.
use crate::model::Track;
use crate::util::Cancel;
use anyhow::{anyhow, Result};
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use unicode_normalization::UnicodeNormalization;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeepRule {
    BestQuality,
    Largest,
    Oldest,
    Newest,
    ShortestPath,
    FirstFolder,
}

impl KeepRule {
    pub const ALL: [KeepRule; 6] = [KeepRule::BestQuality, KeepRule::Largest, KeepRule::Oldest, KeepRule::Newest, KeepRule::ShortestPath, KeepRule::FirstFolder];
    pub fn label(self) -> &'static str {
        match self {
            KeepRule::BestQuality => "Κράτα την καλύτερη ποιότητα",
            KeepRule::Largest => "Κράτα το μεγαλύτερο αρχείο",
            KeepRule::Oldest => "Κράτα το παλαιότερο",
            KeepRule::Newest => "Κράτα το νεότερο",
            KeepRule::ShortestPath => "Κράτα τη μικρότερη διαδρομή",
            KeepRule::FirstFolder => "Κράτα αυτό από τον πρώτο φάκελο της λίστας",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct DupeOptions {
    pub min_size: u64,
    pub verify: bool,
    pub audio_hash: bool,
    pub name_match: bool,
    /// duration tolerance in seconds for the "same song" matching
    pub name_tol: f64,
    /// compare the SOUND (local Chromaprint fingerprints): finds the same recording in any format / bit rate / name
    pub sound_match: bool,
    /// duration tolerance (s) for sound matches
    pub sound_tol: f64,
    pub use_tags: bool,
    pub keep: KeepRule,
    pub junk_min_secs: f64,
    pub junk_min_kbps: u32,
    pub junk_min_kb: u64,
}

impl Default for DupeOptions {
    fn default() -> Self {
        Self { min_size: 1, verify: true, audio_hash: true, name_match: true, name_tol: 2.0, sound_match: false, sound_tol: 2.0, use_tags: true, keep: KeepRule::BestQuality, junk_min_secs: 30.0, junk_min_kbps: 96, junk_min_kb: 50 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Exact,
    Audio,
    Similar,
    /// same recording according to the audio fingerprint
    Sound,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Exact => "ταυτόσημα",
            Kind::Audio => "ίδιος ήχος",
            Kind::Similar => "ίδιο τραγούδι",
            Kind::Sound => "ίδιος ήχος (αποτύπωμα)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Member {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: i64,
    pub duration: f64,
    pub bitrate: u32,
    pub sample_rate: u32,
    pub bit_depth: Option<u8>,
    pub ext: String,
    pub title: String,
    pub artist: String,
}

impl Member {
    fn from(t: &Track) -> Self {
        Member { path: t.path.clone(), size: t.size, mtime: t.mtime, duration: t.duration, bitrate: t.bitrate, sample_rate: t.sample_rate, bit_depth: t.bit_depth, ext: t.ext.clone(), title: t.title.clone(), artist: t.artist.clone() }
    }
    pub fn lossless(&self) -> bool {
        matches!(self.ext.as_str(), "flac" | "wav" | "aiff" | "aif" | "ape" | "wv" | "alac")
    }
    /// Higher is better
    pub fn quality(&self) -> u64 {
        if self.lossless() {
            1_000_000 + self.sample_rate as u64 / 100 + self.bit_depth.unwrap_or(16) as u64 * 10
        } else {
            self.bitrate as u64
        }
    }
}

#[derive(Clone, Debug)]
pub struct Group {
    pub kind: Kind,
    pub members: Vec<Member>,
}

impl Group {
    pub fn wasted(&self) -> u64 {
        let tot: u64 = self.members.iter().map(|m| m.size).sum();
        tot - self.members.iter().map(|m| m.size).max().unwrap_or(0)
    }
    /// Index of the member to keep under `rule` (roots: the library folders, in order).
    pub fn keeper(&self, rule: KeepRule, roots: &[PathBuf]) -> usize {
        let mut best = 0;
        for i in 1..self.members.len() {
            if better(&self.members[i], &self.members[best], rule, roots) {
                best = i;
            }
        }
        best
    }
}

fn root_rank(p: &Path, roots: &[PathBuf]) -> usize {
    roots.iter().position(|r| p.starts_with(r)).unwrap_or(usize::MAX)
}

fn better(a: &Member, b: &Member, rule: KeepRule, roots: &[PathBuf]) -> bool {
    use std::cmp::Ordering::*;
    let tie = |a: &Member, b: &Member| {
        // larger, then older, then shorter path
        b.size.cmp(&a.size).then(a.mtime.cmp(&b.mtime)).then(a.path.as_os_str().len().cmp(&b.path.as_os_str().len())).then(a.path.cmp(&b.path))
    };
    let ord = match rule {
        KeepRule::BestQuality => b.quality().cmp(&a.quality()).then_with(|| tie(a, b)),
        KeepRule::Largest => b.size.cmp(&a.size).then_with(|| tie(a, b)),
        KeepRule::Oldest => a.mtime.cmp(&b.mtime).then_with(|| tie(a, b)),
        KeepRule::Newest => b.mtime.cmp(&a.mtime).then_with(|| tie(a, b)),
        KeepRule::ShortestPath => a.path.as_os_str().len().cmp(&b.path.as_os_str().len()).then_with(|| tie(a, b)),
        KeepRule::FirstFolder => root_rank(&a.path, roots).cmp(&root_rank(&b.path, roots)).then_with(|| tie(a, b)),
    };
    ord == Less
}

#[derive(Default)]
pub struct Progress {
    pub stage: Mutex<String>,
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}

impl Progress {
    pub fn set_pub(&self, stage: &str, total: usize) {
        self.set(stage, total)
    }
    pub fn tick_pub(&self) {
        self.tick()
    }
    fn set(&self, stage: &str, total: usize) {
        *self.stage.lock().unwrap() = stage.to_string();
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }
    fn tick(&self) {
        self.done.fetch_add(1, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// hashing
// ---------------------------------------------------------------------------
const PART: u64 = 64 * 1024;

fn partial_hash(path: &Path, size: u64) -> Result<[u8; 32]> {
    let mut f = std::fs::File::open(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; PART as usize];
    let offsets: Vec<u64> = if size <= 3 * PART { vec![0] } else { vec![0, (size - PART) / 2, size - PART] };
    for off in offsets {
        f.seek(SeekFrom::Start(off))?;
        let want = if size <= 3 * PART { size } else { PART };
        let mut left = want;
        while left > 0 {
            let n = f.read(&mut buf[..(left.min(PART)) as usize])?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            left -= n as u64;
        }
    }
    Ok(*h.finalize().as_bytes())
}

fn full_hash(path: &Path, cancel: &Cancel) -> Result<[u8; 32]> {
    let mut f = std::fs::File::open(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.is_cancelled() {
            return Err(anyhow!("cancelled"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(*h.finalize().as_bytes())
}

pub fn files_equal(a: &Path, b: &Path, cancel: &Cancel) -> Result<bool> {
    let (mut fa, mut fb) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        if cancel.is_cancelled() {
            return Err(anyhow!("cancelled"));
        }
        let n = read_full(&mut fa, &mut x)?;
        let m = read_full(&mut fb, &mut y)?;
        if n != m || x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

fn read_full(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut t = 0;
    while t < buf.len() {
        let n = f.read(&mut buf[t..])?;
        if n == 0 {
            break;
        }
        t += n;
    }
    Ok(t)
}

/// Hash of the audio payload only (ID3v2/ID3v1/APE tags skipped for MP3, metadata blocks skipped for FLAC).
pub fn audio_hash(path: &Path, ext: &str, cancel: &Cancel) -> Result<Option<[u8; 32]>> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let (mut start, mut end) = (0u64, len);
    match ext {
        "mp3" => {
            let mut h = [0u8; 10];
            if f.read_exact(&mut h).is_ok() && &h[0..3] == b"ID3" {
                let sz = ((h[6] as u64 & 0x7f) << 21) | ((h[7] as u64 & 0x7f) << 14) | ((h[8] as u64 & 0x7f) << 7) | (h[9] as u64 & 0x7f);
                start = 10 + sz + if h[5] & 0x10 != 0 { 10 } else { 0 };
            }
            // trailing tags
            loop {
                if end < start + 128 {
                    break;
                }
                let mut t = [0u8; 128];
                f.seek(SeekFrom::Start(end - 128))?;
                f.read_exact(&mut t)?;
                if &t[0..3] == b"TAG" {
                    end -= 128;
                    continue;
                }
                // APEv2 footer (32 bytes) just before ID3v1 / at the end
                let mut ft = [0u8; 32];
                if end >= start + 32 {
                    f.seek(SeekFrom::Start(end - 32))?;
                    f.read_exact(&mut ft)?;
                    if &ft[0..8] == b"APETAGEX" {
                        let sz = u32::from_le_bytes([ft[12], ft[13], ft[14], ft[15]]) as u64;
                        // a valid APE footer size includes the 32 footer bytes; anything else is damaged -> stop (never loop)
                        if sz < 32 || sz > end - start {
                            break;
                        }
                        end -= sz;
                        continue;
                    }
                }
                break;
            }
        }
        "flac" => {
            let mut m = [0u8; 4];
            f.seek(SeekFrom::Start(0))?;
            if f.read_exact(&mut m).is_err() || &m != b"fLaC" {
                return Ok(None);
            }
            let mut pos = 4u64;
            loop {
                let mut bh = [0u8; 4];
                f.seek(SeekFrom::Start(pos))?;
                if f.read_exact(&mut bh).is_err() {
                    return Ok(None);
                }
                let last = bh[0] & 0x80 != 0;
                let l = ((bh[1] as u64) << 16) | ((bh[2] as u64) << 8) | bh[3] as u64;
                pos += 4 + l;
                if last {
                    break;
                }
                if pos >= len {
                    return Ok(None);
                }
            }
            start = pos;
        }
        _ => return Ok(None),
    }
    if end <= start + 1024 {
        return Ok(None);
    }
    f.seek(SeekFrom::Start(start))?;
    let mut h = blake3::Hasher::new();
    let mut left = end - start;
    let mut buf = vec![0u8; 1 << 20];
    while left > 0 {
        if cancel.is_cancelled() {
            return Err(anyhow!("cancelled"));
        }
        let n = f.read(&mut buf[..left.min(1 << 20) as usize])?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(Some(*h.finalize().as_bytes()))
}

// ---------------------------------------------------------------------------
// names
// ---------------------------------------------------------------------------
static COPY_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:\s*[\(\[]\s*\d{1,3}\s*[\)\]]|[\s_\-]+(?:copy|αντίγραφο)(?:\s*\(?\d{1,3}\)?)?)\s*$").unwrap());
static COPY_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:copy of|αντίγραφο του)\s+").unwrap());
static LEAD_NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,3}\s*[\.\-_)]?\s+").unwrap());

pub fn norm_text(s: &str) -> String {
    let t: String = s.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect::<String>().to_lowercase();
    let mut t = t.trim().to_string();
    loop {
        let a = COPY_PREFIX.replace(&t, "").trim().to_string();
        let b = COPY_SUFFIX.replace(&a, "").trim().to_string();
        if b == t {
            break;
        }
        t = b;
    }
    let cleaned: String = t.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn norm_name(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let s = norm_text(&stem);
    LEAD_NUM.replace(&s, "").to_string()
}

// ---------------------------------------------------------------------------
// union-find
// ---------------------------------------------------------------------------
struct Uf {
    p: Vec<usize>,
    rank: Vec<u8>,
}
impl Uf {
    fn new(n: usize) -> Self {
        Uf { p: (0..n).collect(), rank: vec![0; n] }
    }
    fn find(&mut self, mut x: usize) -> usize {
        while self.p[x] != x {
            self.p[x] = self.p[self.p[x]];
            x = self.p[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize, r: u8) {
        let (ra, rb) = (self.find(a), self.find(b));
        let m = r.max(self.rank[ra]).max(self.rank[rb]);
        if ra != rb {
            self.p[ra] = rb;
        }
        let root = self.find(a);
        self.rank[root] = m;
    }
}

#[cfg(unix)]
fn file_id(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}
#[cfg(not(unix))]
fn file_id(_p: &Path) -> Option<(u64, u64)> {
    None
}

pub fn find_duplicates(tracks: &[Track], o: &DupeOptions, threads: usize, cancel: &Cancel, prog: &Arc<Progress>) -> Result<Vec<Group>> {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads.max(1)).build()?;
    pool.install(|| -> Result<Vec<Group>> {
        let items: Vec<&Track> = tracks.iter().filter(|t| t.size >= o.min_size.max(1) && std::fs::metadata(&t.path).is_ok()).collect();
        let n = items.len();
        let mut uf = Uf::new(n);

        // ---- exact content
        prog.set("Ομαδοποίηση κατά μέγεθος", n);
        let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
        for (i, t) in items.iter().enumerate() {
            by_size.entry(t.size).or_default().push(i);
        }
        let mut cands: Vec<usize> = vec![];
        for v in by_size.values().filter(|v| v.len() > 1) {
            // drop hard links (same physical file)
            let mut seen = std::collections::HashSet::new();
            for &i in v {
                match file_id(&items[i].path) {
                    Some(id) => {
                        if seen.insert(id) {
                            cands.push(i)
                        }
                    }
                    None => cands.push(i),
                }
            }
        }
        prog.set("Γρήγορο hash", cands.len());
        let ph: Vec<(usize, Option<[u8; 32]>)> = cands
            .par_iter()
            .map(|&i| {
                prog.tick();
                (i, if cancel.is_cancelled() { None } else { partial_hash(&items[i].path, items[i].size).ok() })
            })
            .collect();
        if cancel.is_cancelled() {
            return Err(anyhow!("cancelled"));
        }
        let mut by_part: HashMap<(u64, [u8; 32]), Vec<usize>> = HashMap::new();
        for (i, h) in ph {
            if let Some(h) = h {
                by_part.entry((items[i].size, h)).or_default().push(i);
            }
        }
        let cands2: Vec<usize> = by_part.values().filter(|v| v.len() > 1).flatten().copied().collect();
        prog.set("Πλήρες hash (BLAKE3)", cands2.len());
        let fh: Vec<(usize, Option<[u8; 32]>)> = cands2
            .par_iter()
            .map(|&i| {
                let r = full_hash(&items[i].path, cancel).ok();
                prog.tick();
                (i, r)
            })
            .collect();
        if cancel.is_cancelled() {
            return Err(anyhow!("cancelled"));
        }
        let mut by_full: HashMap<(u64, [u8; 32]), Vec<usize>> = HashMap::new();
        for (i, h) in fh {
            if let Some(h) = h {
                by_full.entry((items[i].size, h)).or_default().push(i);
            }
        }
        let full_groups: Vec<Vec<usize>> = by_full.into_values().filter(|v| v.len() > 1).collect();
        prog.set("Επαλήθευση byte-προς-byte", full_groups.len());
        for g in full_groups {
            prog.tick();
            if o.verify {
                // split into truly identical sets
                let mut reps: Vec<Vec<usize>> = vec![];
                'outer: for i in g {
                    for set in reps.iter_mut() {
                        if files_equal(&items[set[0]].path, &items[i].path, cancel)? {
                            set.push(i);
                            continue 'outer;
                        }
                    }
                    reps.push(vec![i]);
                }
                for set in reps.into_iter().filter(|s| s.len() > 1) {
                    for &j in &set[1..] {
                        uf.union(set[0], j, 0);
                    }
                }
            } else {
                for &j in &g[1..] {
                    uf.union(g[0], j, 0);
                }
            }
        }

        // ---- same audio stream (different tags)
        if o.audio_hash {
            let tg: Vec<usize> = (0..n).filter(|&i| matches!(items[i].ext.as_str(), "mp3" | "flac")).collect();
            prog.set("Hash του ήχου (χωρίς tags)", tg.len());
            let hs: Vec<(usize, Option<[u8; 32]>)> = tg
                .par_iter()
                .map(|&i| {
                    let r = audio_hash(&items[i].path, &items[i].ext, cancel).ok().flatten();
                    prog.tick();
                    (i, r)
                })
                .collect();
            if cancel.is_cancelled() {
                return Err(anyhow!("cancelled"));
            }
            let mut by: HashMap<[u8; 32], Vec<usize>> = HashMap::new();
            for (i, h) in hs {
                if let Some(h) = h {
                    by.entry(h).or_default().push(i);
                }
            }
            for v in by.values().filter(|v| v.len() > 1) {
                for &j in &v[1..] {
                    uf.union(v[0], j, 1);
                }
            }
        }

        // ---- same song by name / tags + duration
        if o.name_match {
            prog.set("Παρόμοια ονόματα + διάρκεια", n);
            let names: Vec<String> = items.iter().map(|t| norm_name(&t.path)).collect();
            let tagkey: Vec<String> = items
                .iter()
                .map(|t| if o.use_tags && !t.title.trim().is_empty() && !t.artist.trim().is_empty() { format!("{}|{}", norm_text(&t.artist), norm_text(&t.title)) } else { String::new() })
                .collect();
            let related = |x: &str, y: &str| x == y || y.starts_with(&format!("{x} ")) || x.starts_with(&format!("{y} "));
            // (a) by tags
            let mut by_tag: HashMap<&str, Vec<usize>> = HashMap::new();
            for i in 0..n {
                if !tagkey[i].is_empty() && items[i].duration > 0.0 {
                    by_tag.entry(tagkey[i].as_str()).or_default().push(i);
                }
            }
            let mut edges: Vec<(usize, usize)> = vec![];
            for v in by_tag.values_mut().filter(|v| v.len() > 1) {
                v.sort_by(|&a, &b| items[a].duration.partial_cmp(&items[b].duration).unwrap());
                for a in 0..v.len() {
                    for b in a + 1..v.len() {
                        if items[v[b]].duration - items[v[a]].duration > o.name_tol {
                            break;
                        }
                        edges.push((v[a], v[b]));
                    }
                }
            }
            // (b) by file name
            let mut by_first: HashMap<(String, String), Vec<usize>> = HashMap::new();
            for i in 0..n {
                if items[i].duration > 0.0 && names[i].len() >= 3 {
                    by_first.entry((items[i].ext.clone(), names[i].split(' ').next().unwrap_or("").to_string())).or_default().push(i);
                }
            }
            for v in by_first.values_mut().filter(|v| v.len() > 1) {
                v.sort_by(|&a, &b| items[a].duration.partial_cmp(&items[b].duration).unwrap());
                for a in 0..v.len() {
                    for b in a + 1..v.len() {
                        if items[v[b]].duration - items[v[a]].duration > o.name_tol {
                            break;
                        }
                        if related(&names[v[a]], &names[v[b]]) {
                            edges.push((v[a], v[b]));
                        }
                    }
                }
            }
            for (a, b) in edges {
                uf.union(a, b, 2);
            }
        }

        // ---- same recording by sound fingerprint (any format / bit rate / name)
        if o.sound_match {
            let pairs = crate::fpdupes::find_pairs(&items, o.sound_tol, 0.8, threads, cancel, prog)?;
            crate::diag::log("δακτυλικό", &format!("{} ζεύγη ίδιου ήχου", pairs.len()));
            for (a, b) in pairs {
                uf.union(a, b, 3);
            }
        }

        // ---- collect
        let mut comps: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in 0..n {
            let r = uf.find(i);
            comps.entry(r).or_default().push(i);
        }
        let mut out = vec![];
        for (root, mut v) in comps {
            if v.len() < 2 {
                continue;
            }
            v.sort_by_key(|&i| items[i].path.to_string_lossy().to_lowercase());
            let kind = match uf.rank[root] {
                0 => Kind::Exact,
                1 => Kind::Audio,
                2 => Kind::Similar,
                _ => Kind::Sound,
            };
            out.push(Group { kind, members: v.into_iter().map(|i| Member::from(items[i])).collect() });
        }
        out.sort_by(|a, b| b.wasted().cmp(&a.wasted()));
        Ok(out)
    })
}

// ---------------------------------------------------------------------------
// junk
// ---------------------------------------------------------------------------
#[derive(Clone, Debug)]
pub struct Junk {
    pub member: Member,
    pub reason: String,
}

pub fn find_junk(tracks: &[Track], o: &DupeOptions) -> Vec<Junk> {
    let mut out = vec![];
    for t in tracks {
        let mut reasons = vec![];
        if t.size == 0 {
            reasons.push("κενό αρχείο (0 bytes)".to_string());
        } else if let Some(e) = &t.error {
            reasons.push(format!("δεν διαβάζεται: {e}"));
        } else {
            if t.size < o.junk_min_kb * 1024 {
                reasons.push(format!("πολύ μικρό ({} KB)", t.size / 1024));
            }
            if t.duration > 0.0 && t.duration < o.junk_min_secs {
                reasons.push(format!("πολύ σύντομο ({:.0}s)", t.duration));
            }
            let lossless = matches!(t.ext.as_str(), "flac" | "wav" | "aiff" | "aif" | "ape" | "wv");
            if !lossless && t.bitrate > 0 && t.bitrate < o.junk_min_kbps {
                reasons.push(format!("χαμηλή ποιότητα ({} kbps)", t.bitrate));
            }
        }
        if !reasons.is_empty() {
            out.push(Junk { member: Member::from(t), reason: reasons.join(", ") });
        }
    }
    out.sort_by(|a, b| a.member.path.cmp(&b.member.path));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, b: &[u8]) {
        std::fs::write(p, b).unwrap();
    }

    fn tr(p: &Path, dur: f64) -> Track {
        let md = std::fs::metadata(p).unwrap();
        Track { path: p.to_path_buf(), size: md.len(), ext: "mp3".into(), duration: dur, ..Default::default() }
    }

    #[test]
    fn norm() {
        assert_eq!(norm_name(Path::new("/x/01 - Héllo_World (1).mp3")), "hello world");
        assert_eq!(norm_name(Path::new("/x/Song - Copy.mp3")), "song");
    }

    #[test]
    fn exact_and_similar() {
        let d = std::env::temp_dir().join(format!("tideup-dp-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let body: Vec<u8> = (0..400_000u32).map(|i| (i * 7 % 251) as u8).collect();
        write(&d.join("a.mp3"), &body);
        write(&d.join("b copy.mp3"), &body);
        let mut other = body.clone();
        other[200_000] ^= 0xff; // same size, different content
        write(&d.join("c.mp3"), &other);
        write(&d.join("Song - Artist.mp3"), &body[..1000]);
        write(&d.join("Song.mp3"), &other[..2000]);
        let tracks = vec![tr(&d.join("a.mp3"), 100.0), tr(&d.join("b copy.mp3"), 100.0), tr(&d.join("c.mp3"), 100.0), tr(&d.join("Song - Artist.mp3"), 200.0), tr(&d.join("Song.mp3"), 201.0)];
        let prog = Arc::new(Progress::default());
        let mut o = DupeOptions::default();
        o.name_match = false;
        o.audio_hash = false;
        let g = find_duplicates(&tracks, &o, 2, &Cancel::new(), &prog).unwrap();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].members.len(), 2);
        assert_eq!(g[0].kind, Kind::Exact);
        o.name_match = true;
        let g = find_duplicates(&tracks, &o, 2, &Cancel::new(), &prog).unwrap();
        assert_eq!(g.len(), 2, "{:?}", g.iter().map(|g| (g.kind, g.members.len())).collect::<Vec<_>>());
        assert!(g.iter().any(|g| g.kind == Kind::Similar && g.members.len() == 2));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn keeper_rules() {
        let m = |p: &str, br: u32, size: u64| Member { path: p.into(), size, mtime: 0, duration: 1.0, bitrate: br, sample_rate: 44100, bit_depth: None, ext: "mp3".into(), title: "".into(), artist: "".into() };
        let g = Group { kind: Kind::Similar, members: vec![m("/a/1.mp3", 128, 100), m("/a/2.mp3", 320, 300), m("/a/3.mp3", 192, 200)] };
        assert_eq!(g.keeper(KeepRule::BestQuality, &[]), 1);
        assert_eq!(g.keeper(KeepRule::Largest, &[]), 1);
    }

    #[test]
    fn audio_hash_ignores_tags() {
        let d = std::env::temp_dir().join(format!("tideup-ah-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let audio: Vec<u8> = (0..5000u32).map(|i| (i % 253) as u8).collect();
        let mut a = b"ID3\x03\x00\x00\x00\x00\x00\x05hello".to_vec();
        a.extend(&audio);
        let mut b = b"ID3\x03\x00\x00\x00\x00\x00\x08goodbye!".to_vec();
        b.extend(&audio);
        b.extend(b"TAG");
        b.extend(vec![0u8; 125]);
        write(&d.join("a.mp3"), &a);
        write(&d.join("b.mp3"), &b);
        let c = Cancel::new();
        assert_eq!(audio_hash(&d.join("a.mp3"), "mp3", &c).unwrap(), audio_hash(&d.join("b.mp3"), "mp3", &c).unwrap());
        std::fs::remove_dir_all(&d).ok();
    }
}
