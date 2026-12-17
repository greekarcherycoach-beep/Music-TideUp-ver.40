//! Tag reading and *safe* tag writing (lofty).
//!
//! Every write goes through [`safe_edit`]:
//!   1. the original file is copied to a temporary file next to it,
//!   2. the change is written to the copy only,
//!   3. the copy is re-read and compared with the original (all tags except the ones we meant to
//!      change, plus duration / sample rate / channels),
//!   4. only if everything matches, the copy atomically replaces the original.
//! The original is therefore never left half-written, and a verification failure leaves it untouched.
use crate::model::Track;
use crate::util;
use anyhow::{anyhow, bail, Context, Result};
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{AudioFile, TaggedFile, TaggedFileExt};
use lofty::id3::v2::{Frame, Id3v2Tag};
use lofty::mpeg::MpegFile;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, Tag, TagExt, TagItem, TagType};
use lofty::TextEncoding;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub fn read_tagged(path: &Path) -> Result<TaggedFile> {
    let probe = Probe::open(path).with_context(|| format!("άνοιγμα {}", path.display()))?;
    let probe = probe.options(ParseOptions::new());
    let tf = probe.guess_file_type()?.read().with_context(|| format!("ανάγνωση {}", path.display()))?;
    Ok(tf)
}

/// Strict read, or — for an MP3 whose ID3v2 tag has an invalid encoding — the repaired copy.
pub fn read_tagged_lenient(path: &Path) -> Result<TaggedFile> {
    match read_tagged(path) {
        Ok(tf) => Ok(tf),
        Err(e) => read_lenient(path).ok_or(e),
    }
}

/// Creates the working copy `tmp` of `path`. When the tag cannot be parsed (invalid text encoding written by some
/// tagger) the copy gets a repaired tag; the audio bytes are untouched. Returns true when that happened.
fn make_working_copy(path: &Path, tmp: &Path) -> Result<bool> {
    if read_tagged(path).is_err() && util::ext_of(path) == "mp3" {
        let d = std::fs::read(path)?;
        if let Some((fixed, what)) = crate::repair::sanitize_id3v2(&d) {
            std::fs::write(tmp, fixed)?;
            crate::diag::log("αυτο-επισκευή-tag", format!("{} · {}", path.display(), what.join(", ")));
            return Ok(true);
        }
    }
    std::fs::copy(path, tmp)?;
    Ok(false)
}

/// MP3 whose ID3v2 tag has an invalid encoding: parse a repaired copy in memory.
fn read_lenient(path: &Path) -> Option<TaggedFile> {
    if util::ext_of(path) != "mp3" {
        return None;
    }
    let d = std::fs::read(path).ok()?;
    let (fixed, _) = crate::repair::sanitize_id3v2(&d)?;
    Probe::new(std::io::Cursor::new(fixed)).options(ParseOptions::new()).guess_file_type().ok()?.read().ok()
}

fn first_str(tag: &Tag, key: &ItemKey) -> Option<String> {
    tag.get_strings(key).map(|s| s.trim().to_string()).find(|s| !s.is_empty())
}

/// "128", "127.6", "127,6", "128 BPM", "128/64" -> first number; 0 or absurd values count as missing.
pub fn parse_bpm(s: &str) -> Option<f32> {
    let s = s.trim();
    let end = s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(s.len());
    let v: f32 = s[..end].replace(',', ".").parse().ok()?;
    if v >= 20.0 && v <= 400.0 {
        Some(v)
    } else {
        None
    }
}

fn parse_num(s: &str) -> Option<u32> {
    let d: String = s.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
    d.parse().ok()
}

/// Split a raw multi-value genre string ("Rock; Pop / Indie") into values.
pub fn split_multi(s: &str) -> Vec<String> {
    s.split(|c| c == ';' || c == '\0')
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect()
}

/// Reads everything the app needs from a file. Never fails: errors are recorded in `Track::error`.
pub fn read_track(path: &Path) -> Track {
    let mut t = Track { path: path.to_path_buf(), ext: util::ext_of(path), ..Default::default() };
    if let Ok(md) = std::fs::metadata(path) {
        t.size = md.len();
        t.mtime = util::mtime_secs(&md);
    }
    let tf = match read_tagged(path) {
        Ok(tf) => tf,
        Err(e) => {
            t.error = Some(format!("{e:#}"));
            // some tags only fail on an invalid text encoding: read them from a repaired in-memory copy so that
            // genre / BPM / key / cover are still shown (the file itself is not touched)
            match read_lenient(path) {
                Some(tf) => tf,
                None => {
                    t.title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    return t;
                }
            }
        }
    };
    let props = tf.properties();
    t.duration = props.duration().as_secs_f64();
    t.bitrate = props.audio_bitrate().or(props.overall_bitrate()).unwrap_or(0);
    t.sample_rate = props.sample_rate().unwrap_or(0);
    t.channels = props.channels().unwrap_or(0);
    t.bit_depth = props.bit_depth();
    let mut tags: Vec<&Tag> = Vec::new();
    if let Some(p) = tf.primary_tag() {
        tags.push(p);
    }
    for x in tf.tags() {
        if !tags.iter().any(|y| y.tag_type() == x.tag_type()) {
            tags.push(x);
        }
    }
    for tag in &tags {
        t.has_cover |= !tag.pictures().is_empty();
        if t.title.is_empty() {
            t.title = first_str(tag, &ItemKey::TrackTitle).unwrap_or_default();
        }
        if t.artist.is_empty() {
            t.artist = first_str(tag, &ItemKey::TrackArtist).unwrap_or_default();
        }
        if t.album.is_empty() {
            t.album = first_str(tag, &ItemKey::AlbumTitle).unwrap_or_default();
        }
        if t.albumartist.is_empty() {
            t.albumartist = first_str(tag, &ItemKey::AlbumArtist).unwrap_or_default();
        }
        if t.track.is_none() {
            t.track = first_str(tag, &ItemKey::TrackNumber).and_then(|s| parse_num(&s));
        }
        if t.disc.is_none() {
            t.disc = first_str(tag, &ItemKey::DiscNumber).and_then(|s| parse_num(&s));
        }
        if t.year.is_none() {
            t.year = first_str(tag, &ItemKey::RecordingDate)
                .or_else(|| first_str(tag, &ItemKey::Year))
                .and_then(|s| parse_num(&s));
        }
        if t.genres.is_empty() {
            t.genres = tag.get_strings(&ItemKey::Genre).flat_map(split_multi).collect();
        }
        if t.bpm.is_none() {
            t.bpm = first_str(tag, &ItemKey::IntegerBpm)
                .or_else(|| first_str(tag, &ItemKey::Bpm))
                .or_else(|| ["BPM", "TEMPO", "TBPM"].iter().find_map(|n| first_str(tag, &ItemKey::Unknown((*n).into()))))
                .and_then(|s| parse_bpm(&s));
        }
        if t.key.is_empty() {
            t.key = first_str(tag, &ItemKey::InitialKey)
                .or_else(|| ["KEY", "INITIALKEY", "INITIAL KEY", "TKEY"].iter().find_map(|n| first_str(tag, &ItemKey::Unknown((*n).into()))))
                .unwrap_or_default();
        }
    }
    t
}

// ---------------------------------------------------------------------------
// Snapshots (used to prove that nothing but the intended fields changed)
// ---------------------------------------------------------------------------
pub type Snapshot = BTreeMap<String, Vec<String>>;

pub fn snapshot(tf: &TaggedFile, with_pictures: bool) -> Snapshot {
    let mut m: Snapshot = BTreeMap::new();
    for tag in tf.tags() {
        for item in tag.items() {
            let k = format!("{:?}|{:?}", tag.tag_type(), item.key());
            let v = match item.value() {
                ItemValue::Text(s) | ItemValue::Locator(s) => s.clone(),
                ItemValue::Binary(b) => format!("<bin {} bytes>", b.len()),
            };
            m.entry(k).or_default().push(v);
        }
        if with_pictures {
            for p in tag.pictures() {
                m.entry(format!("{:?}|PICTURE", tag.tag_type()))
                    .or_default()
                    .push(format!("{:?}:{}", p.pic_type(), p.data().len()));
            }
        }
    }
    for v in m.values_mut() {
        v.sort();
    }
    m
}

/// Track / disc numbers: "02" and "2" (and "02/12" vs "2/12") are the same value; lofty writes the short form.
fn numeric_equivalent(key: &str, a: &[String], b: &[String]) -> bool {
    let numeric = ["TrackNumber", "TrackTotal", "DiscNumber", "DiscTotal"].iter().any(|n| key.ends_with(&format!("|{n}")));
    if !numeric || a.len() != b.len() {
        return false;
    }
    let norm = |s: &String| s.split('/').map(|p| { let t = p.trim(); if t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty() { t.trim_start_matches('0').to_string() } else { t.to_string() } }).collect::<Vec<_>>().join("/");
    a.iter().map(norm).eq(b.iter().map(norm))
}

/// Compares two snapshots ignoring keys that contain one of `ignore` (Debug names of `ItemKey`).
fn diff_snapshots(before: &Snapshot, after: &Snapshot, ignore: &[String]) -> Option<String> {
    let skip = |k: &str| ignore.iter().any(|i| k.ends_with(&format!("|{}", i)));
    for (k, v) in before {
        if skip(k) {
            continue;
        }
        match after.get(k) {
            Some(a) if a == v || numeric_equivalent(k, a, v) => {}
            Some(a) => return Some(format!("{} άλλαξε: {:?} → {:?}", k, v, a)),
            None => {
                // a total without a track/disc number ("/12") cannot be represented; losing it loses no real information
                let orphan = ["Track", "Disc"].iter().any(|w| {
                    k.ends_with(&format!("|{w}Total"))
                        && !before.iter().any(|(bk, bv)| bk.ends_with(&format!("|{w}Number")) && k.split('|').next() == bk.split('|').next() && bv.iter().any(|x| !x.trim().is_empty()))
                });
                if !orphan {
                    return Some(format!("{} χάθηκε", k));
                }
            }
        }
    }
    for k in after.keys() {
        if !skip(k) && !before.contains_key(k) {
            return Some(format!("{} προστέθηκε χωρίς λόγο", k));
        }
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct EditSpec {
    /// Re-encode APIC descriptions as ISO-8859-1 (max. player compatibility, like Cover Adder).
    pub latin1_pictures: bool,
    /// Items that are *allowed* to change (their values are not compared).
    pub allow: Vec<ItemKey>,
    /// Cover pictures are allowed to change.
    pub allow_pictures: bool,
    /// Keep the pre-edit file as `<name>.<ext>.bak`
    pub keep_bak: bool,
}

impl EditSpec {
    pub fn keys(keys: &[ItemKey]) -> Self {
        Self { allow: keys.to_vec(), ..Default::default() }
    }
    pub fn cover() -> Self {
        Self { allow_pictures: true, latin1_pictures: true, ..Default::default() }
    }
}

fn id3v2_major(path: &Path) -> Option<u8> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = [0u8; 10];
    f.read_exact(&mut h).ok()?;
    if &h[0..3] == b"ID3" {
        Some(h[3])
    } else {
        None
    }
}

fn tmp_path_for(path: &Path) -> PathBuf {
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!(".{}.tideup-tmp", name))
}

/// Apply `edit` to a temporary copy of `path`, verify it, then atomically replace the original.
pub fn safe_edit(path: &Path, spec: &EditSpec, edit: impl FnMut(&mut TaggedFile) -> Result<()>) -> Result<()> {
    edit_impl(path, spec, edit, true).map(|_| ())
}

/// Same steps as `safe_edit` but the original is never touched: tells whether (and how) the write would succeed.
pub fn probe_edit(path: &Path, spec: &EditSpec, edit: impl FnMut(&mut TaggedFile) -> Result<()>) -> Result<WriteMode> {
    edit_impl(path, spec, edit, false)
}

fn edit_impl(path: &Path, spec: &EditSpec, mut edit: impl FnMut(&mut TaggedFile) -> Result<()>, commit: bool) -> Result<WriteMode> {
    let md = std::fs::metadata(path).with_context(|| format!("δεν βρέθηκε {}", path.display()))?;
    if md.permissions().readonly() {
        util::clear_readonly(path);
    }
    let original = read_tagged_lenient(path)?;
    let before = snapshot(&original, !spec.allow_pictures);
    let p_before = (
        original.properties().duration().as_millis() as i64,
        original.properties().sample_rate(),
        original.properties().channels(),
    );
    let use_v23 = id3v2_major(path) == Some(3);

    let tmp = tmp_path_for(path);
    let is_id3 = original.primary_tag_type() == TagType::Id3v2 && original.file_type() == lofty::file::FileType::Mpeg;
    let modes: &[WriteMode] = if is_id3 { &[WriteMode::Standard, WriteMode::Normalized, WriteMode::Upgrade24] } else { &[WriteMode::Standard] };
    let mut result: Result<()> = Ok(());
    let mut tried: Vec<String> = vec![];
    let mut used = WriteMode::Standard;
    for &mode in modes {
        used = mode;
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = make_working_copy(path, &tmp) {
            return Err(anyhow!("δημιουργία προσωρινού αντιγράφου: {e}"));
        }
        result = (|| -> Result<()> {
        let mut tf = read_tagged(&tmp)?;
        edit(&mut tf)?;
        let mut opts = WriteOptions::default();
        opts.use_id3v23(use_v23 && mode != WriteMode::Upgrade24);
        // lofty drops custom (non-standard) fields on ID3v2, so TXXX frames are written explicitly afterwards.
        let customs: Vec<(String, Option<String>)> = {
            let tag = tf.primary_tag().or_else(|| tf.first_tag());
            spec.allow
                .iter()
                .filter_map(|k| match k {
                    ItemKey::Unknown(n) => Some((n.clone(), tag.and_then(|t| t.get_string(k)).map(|v| v.to_string()))),
                    _ => None,
                })
                .collect()
        };
        save_tagged(&mut tf, &tmp, opts, use_v23, mode).context("εγγραφή tags")?;
        if !customs.is_empty() || spec.latin1_pictures {
            let latin1 = spec.latin1_pictures;
            with_id3v2(&tmp, |t| {
                let mut ch = false;
                for (n, v) in &customs {
                    match v {
                        Some(v) => {
                            t.insert_user_text(n.clone(), v.clone());
                            ch = true;
                        }
                        None => {
                            let before = t.len();
                            t.retain(|f| !matches!(f, Frame::UserText(e) if e.description.eq_ignore_ascii_case(n)));
                            ch |= t.len() != before;
                        }
                    }
                }
                if latin1 {
                    ch |= pictures_to_latin1(t);
                }
                ch
            })
            .context("εγγραφή custom πεδίων ID3")?;
        }
        // ---- verification
        let check = read_tagged(&tmp).context("επανάγνωση μετά την εγγραφή")?;
        let after = snapshot(&check, !spec.allow_pictures);
        let ignore: Vec<String> = spec.allow.iter().map(|k| format!("{:?}", k)).collect();
        if let Some(d) = diff_snapshots(&before, &after, &ignore) {
            bail!("η επαλήθευση απέτυχε – {}", d);
        }
        let p_after = (
            check.properties().duration().as_millis() as i64,
            check.properties().sample_rate(),
            check.properties().channels(),
        );
        if (p_before.0 - p_after.0).abs() > 1500 || p_before.1 != p_after.1 || p_before.2 != p_after.2 {
            bail!("η επαλήθευση απέτυχε – άλλαξαν οι ιδιότητες του ήχου");
        }
        let (nlen, olen) = (std::fs::metadata(&tmp)?.len(), md.len());
        if nlen + 2_000_000 < olen / 2 {
            bail!("η επαλήθευση απέτυχε – το αρχείο έγινε ύποπτα μικρότερο");
        }
        Ok(())
        })();
        match &result {
            Ok(()) => break,
            Err(e) => {
                tried.push(format!("{mode:?}: {e:#}"));
                crate::diag::log("εγγραφή-προσπάθεια-απέτυχε", format!("{} · {mode:?}: {e:#}", path.display()));
            }
        }
    }
    if result.is_err() && tried.len() > 1 {
        result = result.map_err(|_| anyhow!("όλοι οι τρόποι εγγραφής απέτυχαν — {}", tried.join(" | ")));
    }
    if result.is_ok() && used != WriteMode::Standard {
        crate::diag::log("εγγραφή-εναλλακτικός-τρόπος", format!("{} · {used:?}", path.display()));
    }
    if !commit {
        let _ = std::fs::remove_file(&tmp);
        return result.map(|_| used);
    }
    match result {
        Ok(()) => {
            if spec.keep_bak {
                let bak = path.with_file_name(format!("{}.bak", path.file_name().unwrap().to_string_lossy()));
                if !bak.exists() {
                    let _ = std::fs::copy(path, &bak);
                }
            }
            if let Err(e) = std::fs::rename(&tmp, path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(anyhow!("αντικατάσταση αρχείου: {e}"));
            }
            Ok(used)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Convenience editors (use inside `safe_edit`)
// ---------------------------------------------------------------------------
/// The tag we write to: the primary one, creating it when the file has none.
pub fn ensure_tag(tf: &mut TaggedFile) -> &mut Tag {
    if tf.primary_tag().is_none() && tf.first_tag().is_none() {
        let t = Tag::new(tf.primary_tag_type());
        tf.insert_tag(t);
    }
    let pt = tf.primary_tag_type();
    if tf.tag(pt).is_some() {
        tf.tag_mut(pt).unwrap()
    } else {
        tf.first_tag_mut().unwrap()
    }
}

pub fn set_text(tf: &mut TaggedFile, key: ItemKey, value: &str) {
    let tag = ensure_tag(tf);
    tag.remove_key(&key);
    let v = value.trim();
    if !v.is_empty() {
        let item = TagItem::new(key.clone(), ItemValue::Text(v.to_string()));
        if matches!(key, ItemKey::Unknown(_)) {
            tag.insert_unchecked(item);
        } else {
            tag.push(item);
        }
    }
}

/// How a tag gets written; later modes are tried only when the earlier ones fail verification.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WriteMode {
    /// lofty default (+ valid picture encodings)
    Standard,
    /// every text frame gets an explicit, valid encoding (Latin-1 for ASCII, else UTF-16)
    Normalized,
    /// as Normalized but the tag is upgraded to ID3v2.4 / UTF-8
    Upgrade24,
}

fn enc_for(texts: &[&str], v23: bool) -> TextEncoding {
    if texts.iter().all(|t| t.is_ascii()) {
        TextEncoding::Latin1
    } else if v23 {
        TextEncoding::UTF16
    } else {
        TextEncoding::UTF8
    }
}

/// Rebuilds the tag with explicit encodings on every frame that has one.
fn normalize_encodings(v2: Id3v2Tag, v23: bool) -> Id3v2Tag {
    let mut out = Id3v2Tag::new();
    out.set_flags(*v2.flags());
    for f in v2 {
        let f = match f {
            Frame::Text(mut t) => {
                t.encoding = enc_for(&[&t.value], v23);
                Frame::Text(t)
            }
            Frame::UserText(mut t) => {
                t.encoding = enc_for(&[&t.description, &t.content], v23);
                Frame::UserText(t)
            }
            Frame::Comment(mut t) => {
                t.encoding = enc_for(&[&t.description, &t.content], v23);
                Frame::Comment(t)
            }
            Frame::UnsynchronizedText(mut t) => {
                t.encoding = enc_for(&[&t.description, &t.content], v23);
                Frame::UnsynchronizedText(t)
            }
            Frame::Picture(mut p) => {
                p.encoding = enc_for(&[p.picture.description().unwrap_or("")], v23);
                Frame::Picture(p)
            }
            other => other,
        };
        out.insert(f);
    }
    out
}

/// Saves `tf`. For MP3 files with an ID3v2 tag the picture frames (and, in the fallback modes, all text frames)
/// get an explicit valid text encoding first: lofty would otherwise write e.g. an empty UTF-16 description
/// without a byte-order mark, which cannot be read back.
fn save_tagged(tf: &mut TaggedFile, to: &Path, opts: WriteOptions, v23: bool, mode: WriteMode) -> Result<()> {
    if tf.file_type() == lofty::file::FileType::Mpeg && tf.primary_tag_type() == TagType::Id3v2 {
        if let Some(tag) = tf.primary_tag().cloned() {
            let v23 = v23 && mode != WriteMode::Upgrade24;
            let v2 = Id3v2Tag::from(tag);
            let v2 = if mode == WriteMode::Standard {
                let mut v2 = v2;
                pictures_with_valid_encoding(&mut v2, v23);
                v2
            } else {
                normalize_encodings(v2, v23)
            };
            v2.save_to_path(to, opts)?;
            return Ok(());
        }
    }
    tf.save_to_path(to, opts)?;
    Ok(())
}

fn pictures_with_valid_encoding(v2: &mut Id3v2Tag, v23: bool) {
    let id = lofty::id3::v2::FrameId::Valid(std::borrow::Cow::Borrowed("APIC"));
    let frames: Vec<Frame<'static>> = v2.remove(&id).collect();
    for f in frames {
        match f {
            Frame::Picture(mut p) => {
                p.encoding = enc_for(&[p.picture.description().unwrap_or("")], v23);
                v2.insert(Frame::Picture(p));
            }
            other => {
                v2.insert(other);
            }
        }
    }
}

/// Replace the genre field. ID3v2.3 / MP4 get a single "A; B" string, others one item per value.
pub fn set_genres(tf: &mut TaggedFile, genres: &[String]) {
    let single = matches!(tf.primary_tag_type(), TagType::Id3v2 | TagType::Mp4Ilst);
    let tag = ensure_tag(tf);
    tag.remove_key(&ItemKey::Genre);
    let g: Vec<&String> = genres.iter().filter(|s| !s.trim().is_empty()).collect();
    if g.is_empty() {
        return;
    }
    if single {
        let joined = g.iter().map(|s| s.trim()).collect::<Vec<_>>().join("; ");
        tag.push(TagItem::new(ItemKey::Genre, ItemValue::Text(joined)));
    } else {
        for s in g {
            tag.push(TagItem::new(ItemKey::Genre, ItemValue::Text(s.trim().to_string())));
        }
    }
}

pub fn mime_of(data: &[u8]) -> Option<MimeType> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(MimeType::Jpeg)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(MimeType::Png)
    } else {
        None
    }
}

/// Replace the front cover with `data` (JPEG or PNG bytes).
pub fn set_cover(tf: &mut TaggedFile, data: Vec<u8>) -> Result<()> {
    let mime = mime_of(&data).ok_or_else(|| anyhow!("η εικόνα δεν είναι JPEG/PNG"))?;
    let tag = ensure_tag(tf);
    tag.remove_picture_type(PictureType::CoverFront);
    tag.push_picture(Picture::new_unchecked(PictureType::CoverFront, Some(mime), None, data));
    Ok(())
}

/// Returns the embedded front cover (or the first picture) of a file.
pub fn read_cover(path: &Path) -> Option<Vec<u8>> {
    let tf = read_tagged(path).ok()?;
    for tag in tf.tags() {
        if let Some(p) = tag.pictures().iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| tag.pictures().first()) {
            return Some(p.data().to_vec());
        }
    }
    None
}

/// Read the current text values of the given keys (used by the journal for undo).
pub fn read_values(path: &Path, keys: &[ItemKey]) -> Result<BTreeMap<String, Vec<String>>> {
    let tf = read_tagged_lenient(path)?;
    let mut out = BTreeMap::new();
    if let Some(tag) = tf.primary_tag().or_else(|| tf.first_tag()) {
        for k in keys {
            out.insert(format!("{:?}", k), tag.get_strings(k).map(|s| s.to_string()).collect());
        }
    }
    Ok(out)
}

pub fn key_from_name(name: &str) -> Option<ItemKey> {
    Some(match name {
        "Genre" => ItemKey::Genre,
        "TrackTitle" => ItemKey::TrackTitle,
        "TrackArtist" => ItemKey::TrackArtist,
        "AlbumTitle" => ItemKey::AlbumTitle,
        "AlbumArtist" => ItemKey::AlbumArtist,
        "IntegerBpm" => ItemKey::IntegerBpm,
        "Bpm" => ItemKey::Bpm,
        "InitialKey" => ItemKey::InitialKey,
        "RecordingDate" => ItemKey::RecordingDate,
        "Year" => ItemKey::Year,
        "TrackNumber" => ItemKey::TrackNumber,
        "DiscNumber" => ItemKey::DiscNumber,
        "Composer" => ItemKey::Composer,
        "Comment" => ItemKey::Comment,
        n if n.starts_with("Unknown(\"") && n.ends_with("\")") => ItemKey::Unknown(n[9..n.len() - 2].to_string()),
        _ => return None,
    })
}


/// Run `f` on the ID3v2 tag of an MP3-like file; when it returns `true` only that tag is rewritten.
/// `Ok(false)`: no ID3v2 tag / not an MPEG file (nothing done).
pub fn with_id3v2(path: &Path, f: impl FnOnce(&mut Id3v2Tag) -> bool) -> Result<bool> {
    let mut tag = {
        let mut file = std::fs::File::open(path)?;
        let Ok(mpeg) = MpegFile::read_from(&mut file, ParseOptions::new()) else { return Ok(false) };
        match mpeg.id3v2() {
            Some(t) => t.clone(),
            None => return Ok(false),
        }
    };
    let v3 = tag.original_version() == lofty::id3::v2::Id3v2Version::V3;
    if f(&mut tag) {
        let mut o = WriteOptions::default();
        o.use_id3v23(v3);
        tag.save_to_path(path, o).context("εγγραφή ID3v2")?;
        return Ok(true);
    }
    Ok(false)
}

/// APIC frames whose description is plain ASCII get ISO-8859-1 (no BOM / UTF-16). Returns true if anything changed.
pub fn pictures_to_latin1(t: &mut Id3v2Tag) -> bool {
    let id = lofty::id3::v2::FrameId::Valid(std::borrow::Cow::Borrowed("APIC"));
    let frames: Vec<Frame<'static>> = t.remove(&id).collect();
    let mut changed = false;
    for f in frames {
        match f {
            Frame::Picture(mut p) => {
                let ascii = p.picture.description().map(|d| d.is_ascii()).unwrap_or(true);
                if p.encoding != TextEncoding::Latin1 && ascii {
                    p.encoding = TextEncoding::Latin1;
                    changed = true;
                }
                t.insert(Frame::Picture(p));
            }
            other => {
                t.insert(other);
            }
        }
    }
    changed
}

/// Cover Adder "repair": fix the encoding of embedded covers (picture and every other tag stay identical).
pub fn repair_cover_encoding(path: &Path, dry: bool) -> Result<bool> {
    // is there anything to fix?
    let mut needs = false;
    {
        let mut file = std::fs::File::open(path)?;
        if let Ok(m) = MpegFile::read_from(&mut file, ParseOptions::new()) {
            if let Some(t) = m.id3v2() {
                let mut c = t.clone();
                needs = pictures_to_latin1(&mut c);
            }
        }
    }
    if !needs || dry {
        return Ok(needs);
    }
    let mut spec = EditSpec::cover();
    spec.latin1_pictures = true;
    safe_edit(path, &spec, |_tf| Ok(()))?;
    Ok(true)
}

#[cfg(test)]
mod id3_tests {
    use super::*;
    use lofty::tag::Accessor;

    pub fn fake_mp3(p: &Path) {
        let frame: Vec<u8> = [vec![0xFF, 0xFB, 0x90, 0x00], vec![0u8; 413]].concat();
        let mut data = vec![];
        for _ in 0..8 {
            data.extend_from_slice(&frame);
        }
        std::fs::write(p, data).unwrap();
    }

    #[test]
    fn custom_fields_and_latin1_cover() {
        let d = std::env::temp_dir().join(format!("tideup-id3-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("a.mp3");
        fake_mp3(&p);
        let mut t = Id3v2Tag::new();
        t.set_title("Hello".into());
        t.save_to_path(&p, WriteOptions::default()).unwrap();
        let k = ItemKey::Unknown("ENERGY".into());
        safe_edit(&p, &EditSpec::keys(&[k.clone()]), |tf| {
            set_text(tf, k.clone(), "70");
            Ok(())
        })
        .unwrap();
        assert_eq!(read_values(&p, &[k.clone()]).unwrap().values().next().unwrap(), &vec!["70".to_string()]);
        // cover
        let mut img = vec![];
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64, 64, image::Rgb([9, 9, 200])))
            .write_to(&mut std::io::Cursor::new(&mut img), image::ImageFormat::Jpeg)
            .unwrap();
        crate::covers::embed(&p, &img, false).unwrap();
        assert!(read_cover(&p).is_some());
        assert_eq!(read_values(&p, &[k.clone()]).unwrap().values().next().unwrap(), &vec!["70".to_string()]);
        let enc = {
            let mut f = std::fs::File::open(&p).unwrap();
            let m = MpegFile::read_from(&mut f, ParseOptions::new()).unwrap();
            m.id3v2().unwrap().into_iter().find_map(|f| if let Frame::Picture(p) = f { Some(p.encoding) } else { None })
        };
        assert_eq!(enc, Some(TextEncoding::Latin1));
        // removing the custom field
        safe_edit(&p, &EditSpec::keys(&[k.clone()]), |tf| {
            set_text(tf, k.clone(), "");
            Ok(())
        })
        .unwrap();
        assert!(read_values(&p, &[k.clone()]).unwrap().values().next().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod save_tests {
    use super::*;

    /// MP3 with a v2.3 UTF-16 tag and an ASCII-description cover must survive safe_edit (regression: "invalid byte order mark").
    #[test]
    fn v23_utf16_with_cover_can_be_edited() {
        let Ok(src) = std::env::var("TIDEUP_SAMPLE") else { return };
        let p = std::env::temp_dir().join("tideup-se.mp3");
        std::fs::copy(&src, &p).unwrap();
        let spec = EditSpec { allow: vec![ItemKey::Genre], allow_pictures: false, latin1_pictures: false, keep_bak: false };
        safe_edit(&p, &spec, |tf| {
            set_genres(tf, &["Jazz".to_string()]);
            Ok(())
        })
        .unwrap();
        assert_eq!(read_track(&p).genres, vec!["Jazz".to_string()]);
    }

    #[test]
    fn every_write_mode_gives_a_readable_file() {
        let Ok(src) = std::env::var("TIDEUP_SAMPLE") else { return };
        for (i, mode) in [WriteMode::Standard, WriteMode::Normalized, WriteMode::Upgrade24].into_iter().enumerate() {
            let p = std::env::temp_dir().join(format!("tideup-mode{i}.mp3"));
            std::fs::copy(&src, &p).unwrap();
            let mut tf = read_tagged(&p).unwrap();
            let title = read_track(&p).title;
            set_genres(&mut tf, &["Soul Jazz".to_string()]);
            set_text(&mut tf, ItemKey::Comment, "σχόλιο ελληνικά");
            let v23 = id3v2_major(&p) == Some(3);
            let mut o = WriteOptions::default();
            o.use_id3v23(v23 && mode != WriteMode::Upgrade24);
            save_tagged(&mut tf, &p, o, v23, mode).unwrap();
            let t = read_track(&p);
            assert!(t.error.is_none(), "{mode:?}: {:?}", t.error);
            assert_eq!(t.genres, vec!["Soul Jazz".to_string()], "{mode:?}");
            assert_eq!(t.title, title, "{mode:?}");
            assert!(read_cover(&p).is_some(), "{mode:?} lost the cover");
        }
    }
}

#[cfg(test)]
mod bad_dir_probe {
    use super::*;
    /// Dev helper: prints how every file in $TIDEUP_BADDIR is read and diagnosed.
    #[test]
    fn probe_bad_dir() {
        let Ok(d) = std::env::var("TIDEUP_BADDIR") else { return };
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            let t = read_track(&p);
            let dg = crate::repair::diagnose(&p, &crate::repair::RepairOptions::default());
            eprintln!("{}\n  read error: {:?}\n  diagnose: {:?}\n  genres={:?} bpm={:?} key={:?} cover={}", p.display(), t.error, dg.map(|d| d.issues), t.genres, t.bpm, t.key, t.has_cover);
        }
    }
}

#[cfg(test)]
mod read_back_tests {
    use super::*;

    #[test]
    fn bpm_parsing_is_tolerant() {
        assert_eq!(parse_bpm("128"), Some(128.0));
        assert_eq!(parse_bpm(" 127,6 "), Some(127.6));
        assert_eq!(parse_bpm("128 BPM"), Some(128.0));
        assert_eq!(parse_bpm("0"), None);
        assert_eq!(parse_bpm("abc"), None);
    }

    /// A file whose tag cannot be parsed still shows its genre / BPM / key / cover.
    #[test]
    fn unreadable_tag_is_read_leniently() {
        let Ok(src) = std::env::var("TIDEUP_SAMPLE") else { return };
        let mut a = crate::analysis::Analysis::default();
        a.bpm = Some(124.0);
        a.key_cls = Some(5);
        a.top = vec![crate::analysis::maest::Top { label: "Jazz---Soul Jazz".into(), score: 0.7 }];
        let dir = std::env::temp_dir().join("tideup-len");
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("x.mp3");
        std::fs::copy(&src, &f).unwrap();
        crate::analysis::write_tags(&f, &a, &crate::analysis::AnalysisOptions::default()).unwrap();
        // break it the way some taggers do: UTF-16 cover description without BOM
        let mut d = std::fs::read(&f).unwrap();
        let mut p = 10;
        loop {
            let n = u32::from_be_bytes([d[p + 4], d[p + 5], d[p + 6], d[p + 7]]) as usize;
            if &d[p..p + 4] == b"APIC" {
                d[p + 10] = 1;
                break;
            }
            p += 10 + n;
        }
        std::fs::write(&f, &d).unwrap();
        let t = read_track(&f);
        assert!(t.error.is_some());
        assert!(t.readable());
        assert!(t.has_cover && t.bpm.is_some() && !t.genres.is_empty() && !t.key.is_empty(), "{:?}", (t.has_cover, t.bpm, &t.genres, &t.key));
    }

    /// Writing to a file whose tag cannot be parsed repairs the tag on the way and succeeds.
    #[test]
    fn write_repairs_unparsable_tag() {
        let Ok(src) = std::env::var("TIDEUP_SAMPLE") else { return };
        let p = std::env::temp_dir().join("tideup-heal.mp3");
        std::fs::copy(&src, &p).unwrap();
        let mut d = std::fs::read(&p).unwrap();
        let mut q = 10;
        loop {
            let n = u32::from_be_bytes([d[q + 4], d[q + 5], d[q + 6], d[q + 7]]) as usize;
            if &d[q..q + 4] == b"APIC" {
                d[q + 10] = 1;
                break;
            }
            q += 10 + n;
        }
        std::fs::write(&p, &d).unwrap();
        assert!(read_track(&p).error.is_some());
        let spec = EditSpec { allow: vec![ItemKey::Genre, ItemKey::InitialKey], allow_pictures: false, latin1_pictures: false, keep_bak: false };
        safe_edit(&p, &spec, |tf| {
            set_genres(tf, &["Soul Jazz".to_string()]);
            set_text(tf, ItemKey::InitialKey, "4A");
            Ok(())
        })
        .unwrap();
        let t = read_track(&p);
        assert!(t.error.is_none(), "{:?}", t.error);
        assert_eq!(t.genres, vec!["Soul Jazz".to_string()]);
        assert_eq!(t.key, "4A");
        assert!(t.has_cover);
    }
}
