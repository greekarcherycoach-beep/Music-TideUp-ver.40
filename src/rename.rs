//! Rename planning and (safe) application.
use crate::journal::{self, Op};
use crate::model::Track;
use crate::tags::{self, EditSpec};
use crate::textfix::{self, CleanOpts, Cleaner, Field};
use crate::util;
use lofty::tag::ItemKey;
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

pub const PRESETS: &[&str] = &[
    "{artist} - {title}",
    "{title} - {artist}",
    "{track} - {title}",
    "{track} - {artist} - {title}",
    "{title}",
    "{artist} - {album} - {track} - {title}",
    "{album} - {track} - {title}",
    "{albumartist} - {album} - {track} {title}",
];

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct RenameOptions {
    pub pattern: String,
    pub clean: CleanOpts,
    /// Use the file name for fields that are missing in the tags
    pub use_filename: bool,
    /// Prefer the file name over the tags (when tags are known to be bad)
    pub prefer_filename: bool,
    /// Zero-padding of {track}
    pub pad: usize,
    pub lower_ext: bool,
    /// Also write the cleaned title / artist / album back to the tags
    pub write_tags: bool,
    /// Instead of the pattern: just cut characters off the existing file name
    pub cut_mode: bool,
    pub cut_start: usize,
    pub cut_end: usize,
    /// Remove a leading track number such as «01 », «01 - », «1.»
    pub cut_number: bool,
}

impl Default for RenameOptions {
    fn default() -> Self {
        Self {
            pattern: PRESETS[0].to_string(),
            clean: CleanOpts::default(),
            use_filename: true,
            prefer_filename: false,
            pad: 2,
            lower_ext: true,
            write_tags: false,
            cut_mode: false,
            cut_start: 0,
            cut_end: 0,
            cut_number: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Ready,
    Same,
    Empty,
    DupInBatch,
    Exists,
    Missing,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Ready => "έτοιμο",
            Status::Same => "ίδιο",
            Status::Empty => "κενό όνομα",
            Status::DupInBatch => "διπλότυπο όνομα",
            Status::Exists => "υπάρχει ήδη",
            Status::Missing => "λείπει το αρχείο",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Fields {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub albumartist: String,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub year: Option<u32>,
    pub genre: String,
}

#[derive(Clone, Debug)]
pub struct PlanItem {
    pub path: PathBuf,
    pub old_name: String,
    pub ext: String,
    pub new_stem: String,
    pub manual: bool,
    pub fields: Fields,
    /// tag values that differ from what is stored (only used when write_tags)
    pub tag_change: bool,
    pub from_filename: bool,
    pub status: Status,
    pub checked: bool,
}

impl PlanItem {
    pub fn new_name(&self) -> String {
        if self.new_stem.is_empty() {
            String::new()
        } else {
            format!("{}{}", self.new_stem, self.ext)
        }
    }
}

macro_rules! re_static {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}
re_static!(RE_MULTI_SEP, r"(\s*[-–—]\s*){2,}");
re_static!(RE_LEAD_SEP, r"^[\s\-–—_.,;:]+|[\s\-–—_,;:]+$");
re_static!(RE_EMPTY_BR, r"[\(\[\{]\s*[\)\]\}]");

fn format_pattern(pattern: &str, f: &Fields, pad: usize) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some(j) = after.find('}') {
            let key = after[..j].trim().to_lowercase();
            let val = match key.as_str() {
                "title" => f.title.clone(),
                "artist" => f.artist.clone(),
                "album" => f.album.clone(),
                "albumartist" => f.albumartist.clone(),
                "track" => f.track.map(|n| format!("{:0w$}", n, w = pad)).unwrap_or_default(),
                "disc" => f.disc.map(|n| n.to_string()).unwrap_or_default(),
                "year" => f.year.map(|n| n.to_string()).unwrap_or_default(),
                "genre" => f.genre.clone(),
                _ => String::new(),
            };
            out.push_str(&val);
            rest = &after[j + 1..];
        } else {
            out.push_str(&rest[i..]);
            rest = "";
        }
    }
    out.push_str(rest);
    let out = RE_EMPTY_BR.replace_all(&out, "").to_string();
    let out = RE_MULTI_SEP.replace_all(&out, " - ").to_string();
    let out = RE_LEAD_SEP.replace_all(&out, "").to_string();
    textfix::collapse_spaces(&out)
}

/// Effective values for one track: tags first (or file name first), file name for what is missing.
fn effective(t: &Track, o: &RenameOptions) -> (Fields, bool) {
    let parsed = textfix::parse_filename(&t.stem());
    let mut from_fn = false;
    let mut pick = |tag: &str, guess: &str| -> String {
        let tag = tag.trim();
        let guess = guess.trim();
        if o.prefer_filename && !guess.is_empty() {
            from_fn = true;
            guess.to_string()
        } else if !tag.is_empty() {
            tag.to_string()
        } else if o.use_filename && !guess.is_empty() {
            from_fn = true;
            guess.to_string()
        } else {
            String::new()
        }
    };
    let title = pick(&t.title, &parsed.title);
    let artist = pick(&t.artist, &parsed.artist);
    let album = pick(&t.album, &parsed.album);
    let albumartist = if t.albumartist.trim().is_empty() { artist.clone() } else { t.albumartist.trim().to_string() };
    let track = t.track.or(if o.use_filename { parsed.track } else { None });
    (
        Fields { title, artist, album, albumartist, track, disc: t.disc, year: t.year, genre: t.genres.first().cloned().unwrap_or_default() },
        from_fn,
    )
}

static LEADING_NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,3}(?:\s*[-._)]+\s*|\s+)").unwrap());

/// File name without extension, with the requested characters cut from the start / end.
pub fn cut_stem(path: &Path, o: &RenameOptions) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    cut_text(&stem, o)
}

pub fn cut_text(stem: &str, o: &RenameOptions) -> String {
    let mut s: String = stem.to_string();
    if o.cut_number {
        if let Some(m) = LEADING_NUM.find(&s) {
            s = s[m.end()..].to_string();
        }
    }
    let n = s.chars().count();
    let (a, b) = (o.cut_start.min(n), o.cut_end.min(n.saturating_sub(o.cut_start.min(n))));
    let s: String = s.chars().skip(a).take(n - a - b).collect();
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.')).to_string()
}

pub fn plan_one(t: &Track, o: &RenameOptions, cl: &Cleaner) -> PlanItem {
    let (mut f, from_fn) = effective(t, o);
    f.title = cl.clean(&f.title, Field::Title);
    f.artist = cl.clean(&f.artist, Field::Artist);
    f.album = cl.clean(&f.album, Field::Album);
    f.albumartist = cl.clean(&f.albumartist, Field::Artist);
    let ext = if o.lower_ext { format!(".{}", t.ext.to_lowercase()) } else { format!(".{}", t.path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| t.ext.clone())) };
    let mut stem = if o.cut_mode { cut_stem(&t.path, o) } else { format_pattern(&o.pattern, &f, o.pad) };
    if f.title.is_empty() && stem.is_empty() {
        stem = String::new();
    }
    let stem = textfix::sanitize_stem(&stem);
    let dir_len = t.dir().to_string_lossy().chars().count();
    let stem = textfix::truncate_stem(&stem, &ext, textfix::max_name_units(dir_len));
    let tag_change = o.write_tags
        && (f.title != t.title || f.artist != t.artist || f.album != t.album || (!f.albumartist.is_empty() && f.albumartist != t.albumartist));
    PlanItem {
        path: t.path.clone(),
        old_name: t.file_name(),
        ext,
        new_stem: stem,
        manual: false,
        fields: f,
        tag_change,
        from_filename: from_fn,
        status: Status::Ready,
        checked: true,
    }
}

pub fn build_plan(tracks: &[&Track], o: &RenameOptions) -> Vec<PlanItem> {
    let cl = Cleaner::new(&o.clean);
    let mut v: Vec<PlanItem> = tracks.par_iter().map(|t| plan_one(t, o, &cl)).collect();
    finalize(&mut v);
    v
}

fn key(name: &str) -> String {
    name.nfc().collect::<String>().to_lowercase()
}

/// Recomputes statuses (conflicts inside the batch and with files on disk). Unchecks anything not Ready.
pub fn finalize(items: &mut [PlanItem]) {
    let mut listing: HashMap<PathBuf, Option<HashSet<String>>> = HashMap::new();
    // targets of items that will really change
    let mut targets: HashMap<(PathBuf, String), usize> = HashMap::new();
    let mut leaving: HashSet<(PathBuf, String)> = HashSet::new();
    for it in items.iter() {
        let dir = it.path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let nn = it.new_name();
        if nn.is_empty() {
            continue;
        }
        if it.old_name != nn {
            *targets.entry((dir.clone(), key(&nn))).or_default() += 1;
            if it.checked {
                leaving.insert((dir, key(&it.old_name)));
            }
        }
    }
    for it in items.iter_mut() {
        let dir = it.path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let nn = it.new_name();
        it.status = if nn.is_empty() {
            Status::Empty
        } else if it.old_name == nn {
            Status::Same
        } else if targets.get(&(dir.clone(), key(&nn))).copied().unwrap_or(0) > 1 {
            Status::DupInBatch
        } else {
            let names = listing.entry(dir.clone()).or_insert_with(|| {
                std::fs::read_dir(&dir).ok().map(|rd| rd.flatten().map(|e| key(&e.file_name().to_string_lossy())).collect())
            });
            let exists = names.as_ref().map(|n| n.contains(&key(&nn))).unwrap_or(false);
            let is_self_case = key(&nn) == key(&it.old_name);
            if exists && !is_self_case && !leaving.contains(&(dir.clone(), key(&nn))) {
                Status::Exists
            } else {
                Status::Ready
            }
        };
        if it.status != Status::Ready && !(it.tag_change && it.status == Status::Same) {
            it.checked = false;
        }
    }
}

#[derive(Default)]
pub struct ApplyReport {
    pub renamed: usize,
    pub tagged: usize,
    pub errors: Vec<String>,
    pub removed: Vec<PathBuf>,
    pub changed: Vec<PathBuf>,
}

fn rename_checked(src: &Path, dst: &Path) -> anyhow::Result<()> {
    if !src.exists() {
        anyhow::bail!("το αρχείο δεν υπάρχει πια");
    }
    let same_ci = key(&src.to_string_lossy()) == key(&dst.to_string_lossy());
    if dst.exists() && !same_ci {
        anyhow::bail!("ο προορισμός υπάρχει ήδη");
    }
    if same_ci {
        // case-only change: hop through a temporary name
        let tmp = src.with_file_name(format!(".{}.tideup-case", std::process::id()));
        std::fs::rename(src, &tmp)?;
        if let Err(e) = std::fs::rename(&tmp, dst) {
            let _ = std::fs::rename(&tmp, src);
            return Err(e.into());
        }
    } else {
        std::fs::rename(src, dst)?;
    }
    if !dst.exists() {
        anyhow::bail!("η μετονομασία δεν επαληθεύτηκε");
    }
    Ok(())
}

/// Applies all checked items. Tags first (on the old path), then the rename. Everything is journaled.
pub fn apply(items: &[PlanItem], o: &RenameOptions, keep_bak: bool, progress: &dyn Fn(usize, usize)) -> ApplyReport {
    let mut rep = ApplyReport::default();
    let mut ops: Vec<Op> = vec![];
    let todo: Vec<&PlanItem> = items.iter().filter(|i| i.checked).collect();
    // chains: a target that is another item's source -> two phases
    let sources: HashSet<(PathBuf, String)> = todo.iter().map(|i| (i.path.parent().unwrap_or(Path::new("")).to_path_buf(), key(&i.old_name))).collect();
    let mut phase2: Vec<(PathBuf, PathBuf, PathBuf)> = vec![]; // (orig, tmp, final)
    let n = todo.len();
    for (k, it) in todo.iter().enumerate() {
        progress(k, n);
        let mut cur = it.path.clone();
        if !cur.exists() {
            rep.errors.push(format!("{}: το αρχείο δεν υπάρχει πια", it.old_name));
            continue;
        }
        if o.write_tags && it.tag_change {
            let keys = [ItemKey::TrackTitle, ItemKey::TrackArtist, ItemKey::AlbumTitle, ItemKey::AlbumArtist];
            let old = tags::read_values(&cur, &keys).unwrap_or_default();
            let mut spec = EditSpec::keys(&keys);
            spec.keep_bak = keep_bak;
            let f = &it.fields;
            match tags::safe_edit(&cur, &spec, |tf| {
                tags::set_text(tf, ItemKey::TrackTitle, &f.title);
                tags::set_text(tf, ItemKey::TrackArtist, &f.artist);
                tags::set_text(tf, ItemKey::AlbumTitle, &f.album);
                if !f.albumartist.is_empty() {
                    tags::set_text(tf, ItemKey::AlbumArtist, &f.albumartist);
                }
                Ok(())
            }) {
                Ok(()) => {
                    ops.push(Op::Tags { path: cur.clone(), old });
                    rep.tagged += 1;
                    rep.changed.push(cur.clone());
                }
                Err(e) => {
                    rep.errors.push(format!("{}: tags: {e:#}", it.old_name));
                }
            }
        }
        let nn = it.new_name();
        if nn.is_empty() || nn == it.old_name {
            continue;
        }
        let dst = cur.with_file_name(&nn);
        let dir = cur.parent().unwrap_or(Path::new("")).to_path_buf();
        if dst.exists() && sources.contains(&(dir, key(&nn))) && key(&nn) != key(&it.old_name) {
            let tmp = cur.with_file_name(format!(".{}-{}.tideup-ren", k, std::process::id()));
            match std::fs::rename(&cur, &tmp) {
                Ok(()) => phase2.push((cur.clone(), tmp, dst)),
                Err(e) => rep.errors.push(format!("{}: {e}", it.old_name)),
            }
            continue;
        }
        match rename_checked(&cur, &dst) {
            Ok(()) => {
                ops.push(Op::Rename { from: cur.clone(), to: dst.clone() });
                rep.renamed += 1;
                rep.removed.push(cur.clone());
                rep.changed.push(dst.clone());
                cur = dst;
                let _ = cur;
            }
            Err(e) => rep.errors.push(format!("{}: {e:#}", it.old_name)),
        }
    }
    for (orig, tmp, dst) in phase2 {
        if dst.exists() {
            // target still occupied: restore
            let _ = std::fs::rename(&tmp, &orig);
            rep.errors.push(format!("{}: ο προορισμός υπάρχει ακόμα", dst.display()));
            continue;
        }
        match std::fs::rename(&tmp, &dst) {
            Ok(()) => {
                ops.push(Op::Rename { from: orig.clone(), to: dst.clone() });
                rep.renamed += 1;
                rep.removed.push(orig);
                rep.changed.push(dst);
            }
            Err(e) => {
                let _ = std::fs::rename(&tmp, &orig);
                rep.errors.push(format!("{}: {e}", dst.display()));
            }
        }
    }
    journal::record("Μετονομασία αρχείων", ops);
    progress(n, n);
    let _ = util::now_stamp;
    rep
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(path: &str, title: &str, artist: &str, track: Option<u32>) -> Track {
        Track {
            path: PathBuf::from(path),
            ext: "mp3".into(),
            title: title.into(),
            artist: artist.into(),
            track,
            ..Default::default()
        }
    }

    #[test]
    fn pattern_basic() {
        let o = RenameOptions::default();
        let cl = Cleaner::new(&o.clean);
        let it = plan_one(&tr("/m/01 - hello_world.mp3", "hello  world ", "the ARTIST", Some(1)), &o, &cl);
        assert_eq!(it.new_name(), "The Artist - Hello World.mp3");
    }

    #[test]
    fn pattern_missing_fields() {
        let mut o = RenameOptions::default();
        o.pattern = "{track} - {artist} - {title}".into();
        let cl = Cleaner::new(&o.clean);
        let it = plan_one(&tr("/m/x.mp3", "Song", "", None), &o, &cl);
        assert_eq!(it.new_name(), "Song.mp3");
    }

    #[test]
    fn filename_fallback() {
        let o = RenameOptions::default();
        let cl = Cleaner::new(&o.clean);
        let it = plan_one(&tr("/m/artist one - 03 - my song (official video).mp3", "", "", None), &o, &cl);
        assert_eq!(it.new_name(), "Artist One - My Song.mp3");
    }

    #[test]
    fn invalid_chars() {
        let mut o = RenameOptions::default();
        o.clean.case_mode = textfix::CaseMode::Keep;
        let cl = Cleaner::new(&o.clean);
        let it = plan_one(&tr("/m/x.mp3", "What?/Why*", "A:B", None), &o, &cl);
        assert!(!it.new_name().contains(['?', '/', '*', ':']));
    }

    #[test]
    fn real_rename_and_conflicts() {
        let dir = std::env::temp_dir().join(format!("tideup-rn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("b.mp3");
        let b = dir.join("a.mp3");
        std::fs::write(&a, b"1").unwrap();
        std::fs::write(&b, b"2").unwrap();
        // swap names a<->b via manual stems
        let o = RenameOptions::default();
        let mk = |p: &Path, stem: &str| PlanItem {
            path: p.to_path_buf(),
            old_name: p.file_name().unwrap().to_string_lossy().into(),
            ext: ".mp3".into(),
            new_stem: stem.into(),
            manual: true,
            fields: Fields { title: "".into(), artist: "".into(), album: "".into(), albumartist: "".into(), track: None, disc: None, year: None, genre: "".into() },
            tag_change: false,
            from_filename: false,
            status: Status::Ready,
            checked: true,
        };
        let mut items = vec![mk(&a, "a"), mk(&b, "b")];
        finalize(&mut items);
        assert_eq!(items[0].status, Status::Ready);
        let rep = apply(&items, &o, false, &|_, _| {});
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
        assert_eq!(std::fs::read(dir.join("a.mp3")).unwrap(), b"1");
        assert_eq!(std::fs::read(dir.join("b.mp3")).unwrap(), b"2");
        // existing file conflict
        let mut items = vec![mk(&dir.join("a.mp3"), "b")];
        let c = dir.join("c.mp3");
        std::fs::write(&c, b"3").unwrap();
        items.push(mk(&c, "zz"));
        items[1].checked = false;
        finalize(&mut items);
        assert_eq!(items[0].status, Status::Exists);
        // case-only
        let mut items = vec![mk(&dir.join("b.mp3"), "B")];
        finalize(&mut items);
        assert_eq!(items[0].status, Status::Ready);
        let rep = apply(&items, &o, false, &|_, _| {});
        assert!(rep.errors.is_empty());
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.contains(&"B.mp3".to_string()), "{names:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cut_characters() {
        let mut o = RenameOptions::default();
        o.cut_number = true;
        assert_eq!(cut_text("01 Ball of Fire", &o), "Ball of Fire");
        assert_eq!(cut_text("01 - Bean's", &o), "Bean's");
        assert_eq!(cut_text("1999 Song", &o), "1999 Song");
        o.cut_number = false;
        o.cut_start = 3;
        o.cut_end = 4;
        assert_eq!(cut_text("01 Ball of Fire (2)", &o), "Ball of Fire");
        o.cut_start = 99;
        assert_eq!(cut_text("abc", &o), "");
    }
}
