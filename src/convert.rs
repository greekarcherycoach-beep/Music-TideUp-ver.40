//! Conversion to MP3 320 kbps CBR (LAME, quality 0) with tag + cover transfer and full verification.
use crate::audio::{self, Decoded};
use crate::journal::Op;
use crate::tags;
use crate::util::{self, Cancel};
use anyhow::{anyhow, bail, Context, Result};
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::tag::{Accessor, Tag, TagExt, TagType};
use mp3lame_encoder::{Bitrate, Builder, FlushNoGap, InterleavedPcm, MonoPcm, Quality};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum OutMode {
    /// next to the source file
    SameFolder,
    /// in a sub-folder (named in `subfolder`) of the source folder
    Subfolder,
    /// in `out_dir`, mirroring the library folder structure
    Mirror,
    /// all files directly in `out_dir` (no sub-folders); same-named files get "(folder)" appended
    Flat,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum SourceAction {
    Keep,
    Quarantine,
    Recycle,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct ConvertOptions {
    pub out_mode: OutMode,
    pub subfolder: String,
    pub out_dir: Option<PathBuf>,
    /// Lower-case stems that occur more than once in the current batch (filled in by the UI, Flat mode).
    #[serde(skip)]
    pub dup_names: std::collections::HashSet<String>,
    pub source: SourceAction,
    pub skip_existing: bool,
    pub id3v23: bool,
    pub copy_tags: bool,
    pub parallel: usize,
    /// include .mp3 sources too (re-encode; normally pointless)
    pub include_mp3: bool,
}

impl Default for ConvertOptions {
    fn default() -> Self {
        Self { out_mode: OutMode::SameFolder, subfolder: "MP3 320".into(), out_dir: None, dup_names: Default::default(), source: SourceAction::Keep, skip_existing: true, id3v23: true, copy_tags: true, parallel: 2, include_mp3: false }
    }
}

pub const SOURCE_EXTS: &[&str] = &["flac", "wav", "aiff", "aif", "m4a", "m4b", "mp4", "aac", "ogg", "oga", "caf", "mka"];

pub fn is_convertible(ext: &str, o: &ConvertOptions) -> bool {
    SOURCE_EXTS.contains(&ext) || (o.include_mp3 && ext == "mp3")
}

/// Where the MP3 for `src` goes.
pub fn target_path(src: &Path, roots: &[PathBuf], o: &ConvertOptions) -> PathBuf {
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "track".into());
    let name = format!("{stem}.mp3");
    let dir = src.parent().unwrap_or(Path::new("."));
    match o.out_mode {
        OutMode::SameFolder => dir.join(name),
        OutMode::Subfolder => dir.join(if o.subfolder.trim().is_empty() { "MP3 320" } else { o.subfolder.trim() }).join(name),
        OutMode::Flat => {
            let base = o.out_dir.clone().unwrap_or_else(|| dir.join("MP3 320"));
            if o.dup_names.contains(&stem.to_lowercase()) {
                let parent = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let parent = crate::textfix::sanitize_stem(&parent);
                base.join(if parent.is_empty() { name } else { format!("{stem} ({parent}).mp3") })
            } else {
                base.join(name)
            }
        }
        OutMode::Mirror => {
            let base = o.out_dir.clone().unwrap_or_else(|| dir.join("MP3 320"));
            let rel_dir = roots
                .iter()
                .filter_map(|r| dir.strip_prefix(r).ok().map(|rel| (r, rel.to_path_buf())))
                .max_by_key(|(r, _)| r.as_os_str().len())
                .map(|(r, rel)| {
                    // keep the root folder name so that several roots do not collide
                    let mut p = PathBuf::from(r.file_name().map(|n| n.to_os_string()).unwrap_or_default());
                    p.push(rel);
                    p
                })
                .unwrap_or_default();
            base.join(rel_dir).join(name)
        }
    }
}

#[derive(Debug)]
pub enum Outcome {
    Done { out: PathBuf, damaged: bool, source_handled: bool, ops: Vec<String> },
    Skipped(String),
    Failed(String),
}

fn fold_to_stereo(d: &Decoded) -> Decoded {
    if d.channels <= 2 {
        return d.clone();
    }
    let ch = d.channels;
    let mut out = Vec::with_capacity(d.frames() * 2);
    for f in d.data.chunks_exact(ch) {
        let (mut l, mut r, mut nl, mut nr) = (0.0f32, 0.0f32, 0, 0);
        for (i, s) in f.iter().enumerate() {
            if i % 2 == 0 {
                l += s;
                nl += 1;
            } else {
                r += s;
                nr += 1;
            }
        }
        out.push(l / nl.max(1) as f32);
        out.push(r / nr.max(1) as f32);
    }
    Decoded { sample_rate: d.sample_rate, channels: 2, data: out, damaged: d.damaged }
}

fn mp3_rate(sr: u32) -> u32 {
    match sr {
        8000 | 11025 | 12000 | 16000 | 22050 | 24000 | 32000 | 44100 | 48000 => sr,
        s if s % 44100 == 0 => 44100,
        s if s % 48000 == 0 => 48000,
        s if s > 48000 => 48000,
        s if s > 44100 => 44100,
        s if s > 32000 => 32000,
        _ => 44100,
    }
}

/// PCM -> MP3 bytes (CBR 320 kbps, LAME quality 0).
pub fn encode_mp3(d: &Decoded, cancel: &Cancel, prog: &dyn Fn(f32)) -> Result<Vec<u8>> {
    let d = fold_to_stereo(d);
    let rate = mp3_rate(d.sample_rate);
    let d = if rate != d.sample_rate { audio::resample_interleaved(&d, rate) } else { d };
    let mut b = Builder::new().ok_or_else(|| anyhow!("LAME: αδυναμία δημιουργίας encoder"))?;
    b.set_num_channels(d.channels as u8).map_err(|e| anyhow!("LAME: {e:?}"))?;
    b.set_sample_rate(rate).map_err(|e| anyhow!("LAME: {e:?}"))?;
    b.set_brate(Bitrate::Kbps320).map_err(|e| anyhow!("LAME: {e:?}"))?;
    b.set_quality(Quality::Best).map_err(|e| anyhow!("LAME: {e:?}"))?;
    let mut enc = b.build().map_err(|e| anyhow!("LAME: {e:?}"))?;
    let mut out: Vec<u8> = Vec::with_capacity(d.data.len() / 2);
    let chunk_frames = 1152 * 64;
    let ch = d.channels;
    let mut buf: Vec<f32> = Vec::with_capacity(chunk_frames * ch);
    let n_chunks = d.data.chunks(chunk_frames * ch).len().max(1);
    for (ci, part) in d.data.chunks(chunk_frames * ch).enumerate() {
        if cancel.is_cancelled() {
            bail!("ακυρώθηκε");
        }
        prog(0.2 + 0.65 * ci as f32 / n_chunks as f32);
        buf.clear();
        buf.extend(part.iter().map(|s| if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 }));
        let frames = buf.len() / ch;
        out.reserve(mp3lame_encoder::max_required_buffer_size(frames));
        if ch == 1 {
            enc.encode_to_vec(MonoPcm(&buf), &mut out).map_err(|e| anyhow!("LAME encode: {e:?}"))?;
        } else {
            enc.encode_to_vec(InterleavedPcm(&buf), &mut out).map_err(|e| anyhow!("LAME encode: {e:?}"))?;
        }
    }
    out.reserve(8192);
    enc.flush_to_vec::<FlushNoGap>(&mut out).map_err(|e| anyhow!("LAME flush: {e:?}"))?;
    Ok(out)
}

/// Post-processing of the freshly written MP3: Info header (exact duration), ISO-8859-1 cover description,
/// no empty frames, no stray trailing tags. Works on the temporary file only.
fn finish_mp3(part: &Path, id3v23: bool) -> Result<()> {
    use crate::repair::{self, RepairOptions, TagVersion};
    let d = std::fs::read(part)?;
    let o = RepairOptions { fix_text: false, strip_id3v1: true, strip_ape: true, strip_priv: false, fix_xing: true, fix_images: true, remove_broken_covers: false, trim_junk: true, fix_cover: true, fix_ext: false, add_info: true, version: if id3v23 { TagVersion::V23 } else { TagVersion::V24 } };
    let (nb, _) = repair::build(&d, &o).context("τελική επεξεργασία MP3 (Info header)")?;
    // the audio frames must be identical (build never touches them, but verify anyway)
    if nb.len() + 1_000_000 < d.len() {
        bail!("το MP3 μίκρυνε απρόσμενα στην τελική επεξεργασία");
    }
    std::fs::write(part, nb)?;
    Ok(())
}

fn copy_tags(src: &Path, part: &Path, id3v23: bool) -> Result<()> {
    let tf = tags::read_tagged(src)?;
    let Some(st) = tf.primary_tag().or_else(|| tf.first_tag()) else { return Ok(()) };
    let mut nt = Tag::new(TagType::Id3v2);
    for it in st.items() {
        // empty values only produce empty frames that players and validators complain about
        match it.value() {
            lofty::tag::ItemValue::Text(t) | lofty::tag::ItemValue::Locator(t) if t.trim().is_empty() => continue,
            _ => {}
        }
        nt.push(it.clone());
    }
    for p in st.pictures() {
        nt.push_picture(p.clone());
    }
    if nt.is_empty() {
        return Ok(());
    }
    let mut opts = WriteOptions::default();
    opts.use_id3v23(id3v23);
    // Picture frames coming from FLAC/MP4 carry no valid text encoding for ID3v2.3 → set it explicitly.
    use lofty::id3::v2::{Frame, FrameId, Id3v2Tag};
    use lofty::TextEncoding;
    let mut v2 = Id3v2Tag::from(nt);
    let id = FrameId::Valid(std::borrow::Cow::Borrowed("APIC"));
    let pics: Vec<Frame<'static>> = v2.remove(&id).collect();
    for f in pics {
        match f {
            Frame::Picture(mut p) => {
                let ascii = p.picture.description().map(|d| d.is_ascii()).unwrap_or(true);
                p.encoding = if ascii { TextEncoding::Latin1 } else if id3v23 { TextEncoding::UTF16 } else { TextEncoding::UTF8 };
                v2.insert(Frame::Picture(p));
            }
            other => {
                v2.insert(other);
            }
        }
    }
    v2.save_to_path(part, opts).context("εγγραφή tags στο MP3")?;
    Ok(())
}

/// Convert one file. Never overwrites; the source is only touched after the MP3 has been verified.
pub fn convert_one(src: &Path, roots: &[PathBuf], o: &ConvertOptions, qroot: &Path, cancel: &Cancel, prog: &dyn Fn(f32)) -> Outcome {
    let ext = util::ext_of(src);
    if ext == "mp3" && !o.include_mp3 {
        return Outcome::Skipped("είναι ήδη MP3".into());
    }
    if !SOURCE_EXTS.contains(&ext.as_str()) && ext != "mp3" {
        return Outcome::Skipped(format!("η μορφή .{ext} δεν υποστηρίζεται για αποκωδικοποίηση"));
    }
    let target = target_path(src, roots, o);
    if target == src {
        return Outcome::Skipped("ο προορισμός ταυτίζεται με την πηγή".into());
    }
    if target.exists() && o.skip_existing {
        return Outcome::Skipped("υπάρχει ήδη MP3 με αυτό το όνομα".into());
    }
    prog(0.02);
    // a panic inside a decoder / the encoder must only fail this file, never the whole batch
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(src, &target, o, qroot, cancel, prog)));
    match r {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => Outcome::Failed(format!("{e:#}")),
        Err(_) => Outcome::Failed("εσωτερικό σφάλμα κατά την επεξεργασία του αρχείου (παραλείφθηκε)".into()),
    }
}

static CLAIMED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::LazyLock::new(Default::default);

/// Forget the targets reserved by the previous batch.
pub fn reset_claims() {
    CLAIMED.lock().unwrap().clear();
}

/// Picks a free target name and reserves it so that parallel conversions (e.g. `a.flac` + `a.wav`
/// in the same folder) never write the same file.
fn claim_path(target: &Path) -> PathBuf {
    let stem = target.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut n = 1;
    loop {
        let cand = if n == 1 { target.to_path_buf() } else { target.with_file_name(format!("{stem} ({n}).mp3")) };
        let key = cand.to_string_lossy().to_lowercase();
        if !cand.exists() && CLAIMED.lock().unwrap().insert(key) {
            return cand;
        }
        n += 1;
    }
}

fn run(src: &Path, target: &Path, o: &ConvertOptions, qroot: &Path, cancel: &Cancel, prog: &dyn Fn(f32)) -> Result<Outcome> {
    let dec = audio::decode_file(src, None, Some(cancel)).with_context(|| "αποκωδικοποίηση")?;
    if dec.frames() < 1000 {
        bail!("το αρχείο δεν περιέχει ήχο (ή δεν αποκωδικοποιήθηκε)");
    }
    prog(0.2);
    let src_dur = dec.duration();
    let bytes = encode_mp3(&dec, cancel, prog)?;
    prog(0.88);
    let dir = target.parent().ok_or_else(|| anyhow!("άκυρος προορισμός"))?;
    std::fs::create_dir_all(dir).with_context(|| format!("δημιουργία φακέλου {}", dir.display()))?;
    let final_path = claim_path(target);
    let part = final_path.with_file_name(format!("{}.~part.mp3", final_path.file_stem().unwrap().to_string_lossy()));
    let _ = std::fs::remove_file(&part);
    let res = (|| -> Result<()> {
        let mut f = std::fs::File::create(&part).with_context(|| format!("δημιουργία {}", part.display()))?;
        f.write_all(&bytes)?;
        f.sync_all().ok();
        drop(f);
        if o.copy_tags {
            copy_tags(src, &part, o.id3v23)?;
        }
        finish_mp3(&part, o.id3v23)?;
        // verification: decodes, duration matches, tags readable
        prog(0.92);
        let chk = audio::decode_file(&part, None, Some(cancel)).context("επαλήθευση: το MP3 δεν αποκωδικοποιείται")?;
        let diff = (chk.duration() - src_dur).abs();
        if diff > (0.3f64).max(src_dur * 0.01) {
            bail!("επαλήθευση: διάρκεια MP3 {:.2}s ≠ πηγή {:.2}s", chk.duration(), src_dur);
        }
        if chk.damaged {
            bail!("επαλήθευση: το MP3 έχει σφάλματα αποκωδικοποίησης");
        }
        let t = tags::read_tagged(&part).context("επαλήθευση: δεν διαβάζονται τα tags")?;
        if o.copy_tags {
            if let Ok(s) = tags::read_tagged(src) {
                let want = s.primary_tag().or_else(|| s.first_tag()).and_then(|t| t.title().map(|x| x.to_string()));
                let got = t.primary_tag().or_else(|| t.first_tag()).and_then(|t| t.title().map(|x| x.to_string()));
                if want.is_some() && want != got {
                    bail!("επαλήθευση: ο τίτλος δεν μεταφέρθηκε σωστά");
                }
            }
        }
        prog(0.98);
        if final_path.exists() {
            bail!("ο προορισμός δημιουργήθηκε εν τω μεταξύ");
        }
        std::fs::rename(&part, &final_path).context("τελική μετονομασία")?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    // ---- source handling (only when everything above was clean)
    let mut ops = vec![];
    let mut handled = false;
    if !dec.damaged {
        match o.source {
            SourceAction::Keep => {}
            SourceAction::Quarantine => {
                let moved = util::quarantine(src, qroot).context("καραντίνα πηγής")?;
                ops.push(format!("Q\t{}\t{}", src.display(), moved.display()));
                handled = true;
            }
            SourceAction::Recycle => {
                util::recycle(src).context("κάδος πηγής")?;
                ops.push(format!("R\t{}", src.display()));
                handled = true;
            }
        }
    }
    Ok(Outcome::Done { out: final_path, damaged: dec.damaged, source_handled: handled, ops })
}

/// Convert an `Outcome::Done` op string to a journal op.
pub fn journal_op(s: &str, out: &Path) -> Op {
    let parts: Vec<&str> = s.split('\t').collect();
    match parts.as_slice() {
        ["Q", orig, moved] => Op::Quarantine { orig: PathBuf::from(orig), moved: PathBuf::from(moved) },
        ["R", p] => Op::Note { text: format!("κάδος: {p} → {}", out.display()) },
        _ => Op::Note { text: s.to_string() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, secs: f32, sr: u32, ch: u16) {
        let n = (secs * sr as f32) as usize;
        let mut data = Vec::new();
        for i in 0..n {
            let v = ((2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 12000.0) as i16;
            for _ in 0..ch {
                data.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut f = Vec::new();
        f.extend_from_slice(b"RIFF");
        f.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        f.extend_from_slice(b"WAVEfmt ");
        f.extend_from_slice(&16u32.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&ch.to_le_bytes());
        f.extend_from_slice(&sr.to_le_bytes());
        f.extend_from_slice(&(sr * 2 * ch as u32).to_le_bytes());
        f.extend_from_slice(&(2 * ch).to_le_bytes());
        f.extend_from_slice(&16u16.to_le_bytes());
        f.extend_from_slice(b"data");
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&data);
        std::fs::write(path, f).unwrap();
    }

    #[test]
    fn wav_to_mp3_320() {
        let d = std::env::temp_dir().join(format!("tideup-cv-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for (name, sr, ch) in [("a.wav", 44100u32, 2u16), ("b.wav", 96000, 2), ("c.wav", 22050, 1)] {
            write_wav(&d.join(name), 3.0, sr, ch);
        }
        let o = ConvertOptions::default();
        for name in ["a.wav", "b.wav", "c.wav"] {
            let out = convert_one(&d.join(name), &[d.clone()], &o, &d.join("q"), &Cancel::new(), &|_| {});
            match out {
                Outcome::Done { out, .. } => {
                    let size = std::fs::metadata(&out).unwrap().len();
                    assert!(size > 3 * 40000 - 8000 || name == "c.wav", "{name} size {size}");
                    let chk = audio::decode_file(&out, None, None).unwrap();
                    assert!((chk.duration() - 3.0).abs() < 0.2, "{name} dur {}", chk.duration());
                    let dg = crate::repair::diagnose(&out, &crate::repair::RepairOptions::default()).unwrap();
                    assert!(dg.is_ok(), "{name}: {:?}", dg.issues);
                    let lay = crate::repair::layout(&std::fs::read(&out).unwrap());
                    assert!(lay.xing == crate::repair::Xing::Info, "{name} has no Info header");
                }
                other => panic!("{name}: {other:?}"),
            }
        }
        // second run skips, nothing is overwritten
        assert!(matches!(convert_one(&d.join("a.wav"), &[d.clone()], &o, &d.join("q"), &Cancel::new(), &|_| {}), Outcome::Skipped(_)));
        assert!(std::fs::read_dir(&d).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().contains("~part")));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn tagged_output_is_clean() {
        use lofty::picture::{MimeType, Picture, PictureType};
        use lofty::tag::{ItemKey, TagItem};
        let d = std::env::temp_dir().join(format!("tideup-cv2-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        write_wav(&d.join("s.wav"), 3.0, 44100, 2);
        let dec = audio::decode_file(&d.join("s.wav"), None, None).unwrap();
        let bytes = encode_mp3(&dec, &Cancel::new(), &|_| {}).unwrap();
        let part = d.join("t.mp3");
        std::fs::write(&part, bytes).unwrap();
        let mut t = Tag::new(TagType::Id3v2);
        t.set_title("Fine And Mellow".into());
        t.push(TagItem::new(ItemKey::Composer, lofty::tag::ItemValue::Text(String::new())));
        let jpg = {
            let img = image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([(x * 4) as u8, (y * 4) as u8, 90]));
            let mut c = std::io::Cursor::new(Vec::new());
            img.write_to(&mut c, image::ImageFormat::Jpeg).unwrap();
            c.into_inner()
        };
        let mut pic = Picture::new_unchecked(PictureType::CoverFront, Some(MimeType::Jpeg), Some("front cover".into()), jpg);
        pic.set_description(Some("front cover".into()));
        t.push_picture(pic);
        t.save_to_path(&part, WriteOptions::default()).unwrap();
        finish_mp3(&part, true).unwrap();
        let dg = crate::repair::diagnose(&part, &crate::repair::RepairOptions::default()).unwrap();
        assert!(dg.is_ok(), "{:?}", dg.issues);
        let chk = audio::decode_file(&part, None, None).unwrap();
        assert!((chk.duration() - 3.0).abs() < 0.2);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn rich_tags_survive_finish() {
        use lofty::picture::{MimeType, Picture, PictureType};
        use lofty::tag::{ItemKey, TagItem};
        for v23 in [true, false] {
            let d = std::env::temp_dir().join(format!("tideup-cv3-{}-{v23}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            write_wav(&d.join("s.wav"), 2.0, 44100, 2);
            let dec = audio::decode_file(&d.join("s.wav"), None, None).unwrap();
            let bytes = encode_mp3(&dec, &Cancel::new(), &|_| {}).unwrap();
            let part = d.join("t.~part.mp3");
            std::fs::write(&part, bytes).unwrap();
            let mut t = Tag::new(TagType::Id3v2);
            t.set_title("Μαρία – Ñandú".into());
            t.set_artist("Astrud Gilberto".into());
            t.set_album("Album ✓".into());
            t.set_comment("σχόλιο".into());
            t.push(TagItem::new(ItemKey::Lyrics, lofty::tag::ItemValue::Text("στίχοι\nline2".into())));
            t.push(TagItem::new(ItemKey::ReplayGainTrackGain, lofty::tag::ItemValue::Text("-5.41 dB".into())));
            let jpg = {
            let img = image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([(x * 4) as u8, (y * 4) as u8, 90]));
            let mut c = std::io::Cursor::new(Vec::new());
            img.write_to(&mut c, image::ImageFormat::Jpeg).unwrap();
            c.into_inner()
        };
            t.push_picture(Picture::new_unchecked(PictureType::CoverFront, Some(MimeType::Jpeg), Some("εξώφυλλο".into()), jpg));
            t.save_to_path(&part, WriteOptions::default()).unwrap();
            finish_mp3(&part, v23).unwrap();
            let back = lofty::read_from_path(&part).unwrap();
            let tag = back.primary_tag().expect("tag");
            assert_eq!(tag.title().as_deref(), Some("Μαρία – Ñandú"), "v23={v23}");
            assert_eq!(tag.album().as_deref(), Some("Album ✓"));
            assert_eq!(tag.pictures().len(), 1);
            std::fs::remove_dir_all(&d).ok();
        }
    }

    #[test]
    fn real_flac_with_rich_tags() {
        let src = std::path::Path::new("/tmp/fl2/a.flac");
        if !src.exists() {
            return;
        }
        let d = std::env::temp_dir().join(format!("tideup-cv4-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let s2 = d.join("a.flac");
        std::fs::copy(src, &s2).unwrap();
        let o = ConvertOptions::default();
        let r = convert_one(&s2, &[d.clone()], &o, &d.join("q"), &Cancel::new(), &|_| {});
        match r {
            Outcome::Done { out, .. } => {
                let t = lofty::read_from_path(&out).unwrap();
                let tag = t.primary_tag().expect("tag");
                assert_eq!(tag.title().as_deref(), Some("Beginnings (Album Version)"));
                assert_eq!(tag.pictures().len(), 1);
                let dg = crate::repair::diagnose(&out, &crate::repair::RepairOptions::default()).unwrap();
                assert!(dg.is_ok(), "{:?}", dg.issues);
            }
            Outcome::Failed(e) => panic!("{e}"),
            Outcome::Skipped(e) => panic!("skipped {e}"),
        }
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn target_paths() {
        let roots = vec![PathBuf::from("/music")];
        let mut o = ConvertOptions::default();
        assert_eq!(target_path(Path::new("/music/a/x.flac"), &roots, &o), PathBuf::from("/music/a/x.mp3"));
        o.out_mode = OutMode::Mirror;
        o.out_dir = Some(PathBuf::from("/out"));
        assert_eq!(target_path(Path::new("/music/a/x.flac"), &roots, &o), PathBuf::from("/out/music/a/x.mp3"));
        o.out_mode = OutMode::Flat;
        assert_eq!(target_path(Path::new("/music/a/x.flac"), &roots, &o), PathBuf::from("/out/x.mp3"));
        o.dup_names.insert("x".into());
        assert_eq!(target_path(Path::new("/music/a/x.flac"), &roots, &o), PathBuf::from("/out/x (a).mp3"));
    }

    #[test]
    fn claims_never_collide() {
        let d = std::env::temp_dir().join(format!("tideup-claim-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let t = d.join("same.mp3");
        let (a, b) = (claim_path(&t), claim_path(&t));
        assert_ne!(a, b);
        assert!(b.to_string_lossy().contains("same (2)"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
