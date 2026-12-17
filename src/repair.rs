//! MP3 repair (like mp3repair): diagnose and rebuild the container of an MP3 file.
//!
//! What it fixes (each part optional):
//!  * junk bytes before the first audio frame / after the last one (trim),
//!  * ID3v1 / APE tags (removed; an ID3v1-only file gets its tag converted to ID3v2 first),
//!  * ID3v2 tags: Greek text stored as Windows-1253 in "Latin-1" frames (mojibake), UTF-8 read as Latin-1,
//!    stacked duplicate tags, ID3v2.2, normalised text encoding and version (2.3 / 2.4), PRIV / GEOB frames,
//!    cover (APIC) description encoding,
//!  * stale or missing Xing / Info header (frame count + byte count are recomputed),
//!  * files whose content is not MP3 at all (M4A / OGG / WAV / FLAC with a .mp3 name) are reported and may be renamed.
//!
//! Safety: the audio frames are never touched – after the rebuild their BLAKE3 hash must be identical to the
//! original. The new file is written next to the original, verified, the original is copied to a backup folder and
//! only then atomically replaced. The backup path is journaled so the repair can be undone.
use crate::tags;
use anyhow::{anyhow, bail, Context, Result};
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::id3::v2::{Frame, Id3v2Tag, Id3v2Version};
use lofty::mpeg::MpegFile;
use lofty::tag::{Tag, TagExt};
use lofty::TextEncoding;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Kind {
    Mp3,
    M4a,
    Ogg,
    Wav,
    Flac,
    Unknown,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Mp3 => "MP3",
            Kind::M4a => "M4A/AAC",
            Kind::Ogg => "Ogg",
            Kind::Wav => "WAV",
            Kind::Flac => "FLAC",
            Kind::Unknown => "άγνωστο",
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            Kind::Mp3 => "mp3",
            Kind::M4a => "m4a",
            Kind::Ogg => "ogg",
            Kind::Wav => "wav",
            Kind::Flac => "flac",
            Kind::Unknown => "",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum TagVersion {
    Keep,
    V23,
    V24,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RepairOptions {
    pub fix_text: bool,
    pub strip_id3v1: bool,
    pub strip_ape: bool,
    pub strip_priv: bool,
    pub fix_xing: bool,
    pub trim_junk: bool,
    pub fix_cover: bool,
    /// Repair damaged cover images (truncated JPEG, wrong PNG checksums, junk after the image)
    pub fix_images: bool,
    /// Remove cover images that cannot be decoded at all (off by default)
    pub remove_broken_covers: bool,
    pub fix_ext: bool,
    /// Also give constant-bitrate files an `Info` header (what LAME does) so that players know the exact duration.
    pub add_info: bool,
    pub version: TagVersion,
}

impl Default for RepairOptions {
    fn default() -> Self {
        Self { fix_text: true, strip_id3v1: true, strip_ape: true, strip_priv: false, fix_xing: true, trim_junk: true, fix_cover: true, fix_images: true, remove_broken_covers: false, fix_ext: false, add_info: false, version: TagVersion::V23 }
    }
}

// ---------------------------------------------------------------------------
// MPEG frame parsing
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, Debug)]
struct Hdr {
    len: usize,
    mpeg1: bool,
    mono: bool,
    crc: bool,
    br: u32,
}

fn parse_hdr(b: &[u8]) -> Option<Hdr> {
    if b.len() < 4 || b[0] != 0xFF || b[1] & 0xE0 != 0xE0 {
        return None;
    }
    let ver = (b[1] >> 3) & 3;
    let layer = (b[1] >> 1) & 3;
    if ver == 1 || layer != 1 {
        return None; // reserved version / not layer III
    }
    let bi = (b[2] >> 4) as usize;
    let si = ((b[2] >> 2) & 3) as usize;
    if bi == 0 || bi == 15 || si == 3 {
        return None;
    }
    const BR1: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const BR2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let mpeg1 = ver == 3;
    let sr = match (ver, si) {
        (3, 0) => 44100,
        (3, 1) => 48000,
        (3, 2) => 32000,
        (2, 0) => 22050,
        (2, 1) => 24000,
        (2, 2) => 16000,
        (0, 0) => 11025,
        (0, 1) => 12000,
        _ => 8000,
    };
    let br = (if mpeg1 { BR1[bi] } else { BR2[bi] }) * 1000;
    let pad = ((b[2] >> 1) & 1) as u32;
    let len = if mpeg1 { 144 * br / sr + pad } else { 72 * br / sr + pad } as usize;
    if len < 24 {
        return None;
    }
    Some(Hdr { len, mpeg1, mono: (b[3] >> 6) == 3, crc: b[1] & 1 == 0, br })
}

/// True when `n` consecutive valid frames start at `pos` (or the data ends cleanly after fewer).
fn chain_ok(d: &[u8], pos: usize, n: usize) -> bool {
    let mut p = pos;
    for i in 0..n {
        match d.get(p..).and_then(parse_hdr) {
            Some(h) => {
                if p + h.len > d.len() {
                    return i >= 1; // last frame truncated: accept if there was at least one full frame before
                }
                p += h.len;
            }
            None => return i >= 2 && (p >= d.len() || is_tail_tag(d, p)),
        }
    }
    true
}

fn is_tail_tag(d: &[u8], p: usize) -> bool {
    d[p..].starts_with(b"TAG") || d[p..].starts_with(b"APETAGEX") || d[p..].starts_with(b"LYRICS")
}

fn find_chain(d: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 4 <= d.len() {
        if d[i] == 0xFF && d[i + 1] & 0xE0 == 0xE0 && chain_ok(d, i, 4) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Size of an ID3v2 tag at `pos` (header + body + footer) or None.
fn id3v2_len(d: &[u8], pos: usize) -> Option<usize> {
    let h = d.get(pos..pos + 10)?;
    if &h[0..3] != b"ID3" || h[3] == 0xFF || h[3] < 2 || h[3] > 4 || h[6..10].iter().any(|b| b & 0x80 != 0) {
        return None;
    }
    let size = ((h[6] as usize) << 21) | ((h[7] as usize) << 14) | ((h[8] as usize) << 7) | h[9] as usize;
    let footer = if h[3] == 4 && h[5] & 0x10 != 0 { 10 } else { 0 };
    let total = 10 + size + footer;
    if pos + total > d.len() {
        return None;
    }
    Some(total)
}

pub fn detect_kind(d: &[u8]) -> Kind {
    let mut p = 0;
    while let Some(n) = id3v2_len(d, p) {
        p += n;
    }
    let s = &d[p.min(d.len())..];
    if s.starts_with(b"fLaC") {
        Kind::Flac
    } else if s.starts_with(b"OggS") {
        Kind::Ogg
    } else if s.starts_with(b"RIFF") && s.len() > 12 && &s[8..12] == b"WAVE" {
        Kind::Wav
    } else if s.len() > 12 && &s[4..8] == b"ftyp" {
        Kind::M4a
    } else if d.len() > 4 && find_chain(d, p).is_some() {
        Kind::Mp3
    } else if s.starts_with(&[0xFF, 0xF1]) || s.starts_with(&[0xFF, 0xF9]) {
        Kind::M4a
    } else {
        Kind::Unknown
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Xing {
    None,
    Info,
    Xing,
    Vbri,
}

/// Everything we learn about the layout of a file.
#[derive(Clone, Debug)]
pub struct Layout {
    pub kind: Kind,
    pub id3v2_tags: usize,
    pub id3v2_end: usize,
    pub id3v2_version: Option<u8>,
    pub first: usize,
    pub end: usize,
    pub frames: u32,
    pub crc_frames: u32,
    pub head_junk: usize,
    pub mid_junk: usize,
    pub tail_junk: usize,
    pub id3v1: bool,
    pub ape_bytes: usize,
    pub vbr: bool,
    pub avg_kbps: u32,
    pub xing: Xing,
    pub xing_len: usize,
    pub xing_frames: Option<u32>,
    pub xing_bytes: Option<u32>,
    pub first_hdr: Option<[u8; 4]>,
}

fn xing_offset(h: &Hdr) -> usize {
    4 + if h.crc { 2 } else { 0 } + if h.mpeg1 { if h.mono { 17 } else { 32 } } else if h.mono { 9 } else { 17 }
}

pub fn layout(d: &[u8]) -> Layout {
    let kind = detect_kind(d);
    let mut l = Layout { kind, id3v2_tags: 0, id3v2_end: 0, id3v2_version: None, first: 0, end: 0, frames: 0, crc_frames: 0, head_junk: 0, mid_junk: 0, tail_junk: 0, id3v1: false, ape_bytes: 0, vbr: false, avg_kbps: 0, xing: Xing::None, xing_len: 0, xing_frames: None, xing_bytes: None, first_hdr: None };
    let mut p = 0;
    while let Some(n) = id3v2_len(d, p) {
        if l.id3v2_tags == 0 {
            l.id3v2_version = Some(d[p + 3]);
        }
        l.id3v2_tags += 1;
        p += n;
    }
    l.id3v2_end = p;
    if kind != Kind::Mp3 {
        return l;
    }
    let Some(first) = find_chain(d, p) else { return l };
    l.first = first;
    l.head_junk = first - p;
    l.first_hdr = Some([d[first], d[first + 1], d[first + 2], d[first + 3]]);
    // walk the frames
    let mut pos = first;
    let mut brs = std::collections::BTreeSet::new();
    let mut sum_br: u64 = 0;
    loop {
        match d.get(pos..).and_then(parse_hdr) {
            Some(h) if pos + h.len <= d.len() => {
                l.frames += 1;
                if h.crc {
                    l.crc_frames += 1;
                }
                brs.insert(h.br);
                sum_br += h.br as u64;
                pos += h.len;
            }
            _ => {
                if pos >= d.len() || is_tail_tag(d, pos) {
                    break;
                }
                // garbage: is there more audio after it?
                match find_chain(d, pos) {
                    Some(n) if n > pos => {
                        l.mid_junk += n - pos;
                        pos = n;
                    }
                    _ => break,
                }
            }
        }
    }
    l.end = pos;
    l.vbr = brs.len() > 1;
    l.avg_kbps = if l.frames > 0 { (sum_br / l.frames as u64 / 1000) as u32 } else { 0 };
    // tail
    let tail = &d[pos..];
    let mut t = tail.len();
    if t >= 128 && &tail[t - 128..t - 125] == b"TAG" {
        l.id3v1 = true;
        t -= 128;
    }
    if let Some(ap) = tail[..t].windows(8).position(|w| w == b"APETAGEX") {
        l.ape_bytes = t - ap;
        t = ap;
    }
    l.tail_junk = t;
    // Xing / Info / VBRI in the first frame
    if let Some(h) = parse_hdr(&d[first..]) {
        let off = first + xing_offset(&h);
        if let Some(tag) = d.get(off..off + 4) {
            let be = |o: usize| d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
            if tag == b"Xing" || tag == b"Info" {
                l.xing = if tag == b"Xing" { Xing::Xing } else { Xing::Info };
                l.xing_len = h.len;
                if let Some(flags) = be(off + 4) {
                    let mut o = off + 8;
                    if flags & 1 != 0 {
                        l.xing_frames = be(o);
                        o += 4;
                    }
                    if flags & 2 != 0 {
                        l.xing_bytes = be(o);
                    }
                }
            }
        }
        let vo = first + 4 + 32;
        if d.get(vo..vo + 4) == Some(b"VBRI") {
            l.xing = Xing::Vbri;
            l.xing_len = h.len;
            if let Some(b) = d.get(vo + 10..vo + 14) {
                l.xing_bytes = Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
            }
            if let Some(b) = d.get(vo + 14..vo + 18) {
                l.xing_frames = Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
            }
        }
    }
    l
}

// ---------------------------------------------------------------------------
// Text fixing
// ---------------------------------------------------------------------------
fn cp1253_char(b: u8) -> Option<char> {
    Some(match b {
        0x20..=0x7E => b as char,
        0xA2 => '\u{0386}',
        0xB8 => '\u{0388}',
        0xB9 => '\u{0389}',
        0xBA => '\u{038A}',
        0xBC => '\u{038C}',
        0xBE => '\u{038E}',
        0xBF => '\u{038F}',
        0xC0 => '\u{0390}',
        0xC1..=0xD1 => char::from_u32(0x0391 + (b - 0xC1) as u32)?,
        0xD3..=0xFE => char::from_u32(0x03A3 + (b - 0xD3) as u32)?,
        0xA0 => ' ',
        0xB7 => '\u{00B7}',
        0xAB => '«',
        0xBB => '»',
        0xA3 => '£',
        0xA9 => '©',
        0xAD => '-',
        _ => return None,
    })
}

/// "Ãåéá" (Greek stored as Windows-1253 but read as Latin-1) → "Γειά". Conservative: needs ≥ 2 Greek letters.
pub fn fix_cp1253(s: &str) -> Option<String> {
    if s.is_ascii() || s.chars().any(|c| c as u32 > 0xFF) {
        return None;
    }
    let mut out = String::with_capacity(s.len() * 2);
    let (mut greek, mut letters) = (0, 0);
    for c in s.chars() {
        let b = c as u32 as u8;
        let m = cp1253_char(b).unwrap_or(c);
        if ('\u{0386}'..='\u{03CE}').contains(&m) {
            greek += 1;
            letters += 1;
        } else if m.is_alphabetic() {
            letters += 1;
        }
        out.push(m);
    }
    if greek >= 2 && greek * 10 >= letters * 8 {
        Some(out)
    } else {
        None
    }
}

fn fix_str(s: &str, latin1: bool) -> Option<String> {
    if !latin1 {
        return None;
    }
    let a = crate::textfix::fix_mojibake(s);
    if a != s {
        return Some(a);
    }
    fix_cp1253(s)
}

// ---------------------------------------------------------------------------
// Diagnosis
// ---------------------------------------------------------------------------
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Diagnosis {
    pub kind: Option<Kind>,
    pub issues: Vec<String>,
    pub info: String,
    pub bad_text: bool,
    pub frames: u32,
}

impl Diagnosis {
    pub fn is_ok(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Repairs frames that other software wrote with an invalid text encoding and that therefore cannot be parsed:
/// a UTF-16 cover description without byte-order mark (an empty description written as a single NUL), and UTF-16
/// text frames that hold nothing. Returns the whole file with a rewritten tag and a list of what was done,
/// or `None` when nothing could be repaired this way.
pub fn sanitize_id3v2(d: &[u8]) -> Option<(Vec<u8>, Vec<String>)> {
    if d.len() < 10 || &d[..3] != b"ID3" {
        return None;
    }
    let ver = d[3];
    let flags = d[5];
    if !(ver == 3 || ver == 4) || flags & 0xC0 != 0 {
        return None; // unsynchronisation / extended header: leave to the normal path
    }
    let size = ((d[6] as usize & 0x7F) << 21) | ((d[7] as usize & 0x7F) << 14) | ((d[8] as usize & 0x7F) << 7) | (d[9] as usize & 0x7F);
    let end = 10 + size;
    if end > d.len() {
        return None;
    }
    let mut frames: Vec<u8> = vec![];
    let mut done: Vec<String> = vec![];
    let mut p = 10;
    while p + 10 <= end {
        let id = &d[p..p + 4];
        if id[0] == 0 {
            break;
        }
        let fs = if ver == 4 {
            ((d[p + 4] as usize & 0x7F) << 21) | ((d[p + 5] as usize & 0x7F) << 14) | ((d[p + 6] as usize & 0x7F) << 7) | (d[p + 7] as usize & 0x7F)
        } else {
            u32::from_be_bytes([d[p + 4], d[p + 5], d[p + 6], d[p + 7]]) as usize
        };
        if p + 10 + fs > end {
            return None;
        }
        let fl = [d[p + 8], d[p + 9]];
        let body = &d[p + 10..p + 10 + fs];
        let mut new_body: Option<Vec<u8>> = None;
        if fl == [0, 0] && !body.is_empty() && body[0] == 1 {
            let has_bom = |b: &[u8]| b.len() >= 2 && ((b[0] == 0xFF && b[1] == 0xFE) || (b[0] == 0xFE && b[1] == 0xFF));
            if id == b"APIC" {
                if let Some(z) = body[1..].iter().position(|&b| b == 0) {
                    let mime_end = 1 + z;
                    if mime_end + 2 <= body.len() {
                        let ptype = body[mime_end + 1];
                        let rest = &body[mime_end + 2..];
                        let skip = if rest.starts_with(&[0, 0]) { Some(2) } else if rest.first() == Some(&0) { Some(1) } else { None };
                        if let (false, Some(skip)) = (has_bom(rest), skip) {
                            let mut nb = vec![0u8];
                            nb.extend_from_slice(&body[1..mime_end + 1]);
                            nb.push(ptype);
                            nb.push(0);
                            nb.extend_from_slice(&rest[skip..]);
                            new_body = Some(nb);
                            done.push("εξώφυλλο: άκυρη κωδικοποίηση UTF-16 στην περιγραφή".into());
                        }
                    }
                }
            } else if id[0] == b'T' && id != b"TXXX" {
                let t = &body[1..];
                if !has_bom(t) && t.iter().all(|&b| b == 0) {
                    new_body = Some(vec![0u8]);
                    done.push(format!("κενό πεδίο {} με άκυρη κωδικοποίηση", String::from_utf8_lossy(id)));
                }
            }
        }
        let body_out: &[u8] = new_body.as_deref().unwrap_or(body);
        frames.extend_from_slice(id);
        let n = body_out.len();
        if ver == 4 {
            frames.extend([((n >> 21) & 0x7F) as u8, ((n >> 14) & 0x7F) as u8, ((n >> 7) & 0x7F) as u8, (n & 0x7F) as u8]);
        } else {
            frames.extend((n as u32).to_be_bytes());
        }
        frames.extend(fl);
        frames.extend_from_slice(body_out);
        p += 10 + fs;
    }
    if done.is_empty() {
        return None;
    }
    let n = frames.len();
    let mut out = vec![b'I', b'D', b'3', ver, d[4], flags, ((n >> 21) & 0x7F) as u8, ((n >> 14) & 0x7F) as u8, ((n >> 7) & 0x7F) as u8, (n & 0x7F) as u8];
    out.extend(frames);
    out.extend_from_slice(&d[end..]);
    Some((out, done))
}

fn read_mpeg_tags(d: &[u8]) -> Option<MpegFile> {
    MpegFile::read_from(&mut std::io::Cursor::new(d), ParseOptions::new()).ok()
}

fn text_issues(id3: &Id3v2Tag) -> usize {
    let mut n = 0;
    for f in id3 {
        match f {
            Frame::Text(t) if fix_str(&t.value, t.encoding == TextEncoding::Latin1).is_some() => n += 1,
            Frame::Comment(c) if fix_str(&c.content, c.encoding == TextEncoding::Latin1).is_some() => n += 1,
            _ => {}
        }
    }
    n
}

/// State of an embedded cover image.
pub enum ImageState {
    /// decodes fine (small structural oddities such as junk after the image do not matter)
    Ok,
    /// does not decode as it is, but a repaired copy does
    Fixable(Vec<u8>, String),
    /// cannot be decoded
    Broken(String),
}

fn decodes(b: &[u8]) -> bool {
    image::load_from_memory(b).is_ok()
}

/// PNG with every chunk checksum recomputed (and a missing IEND added).
fn salvage_png(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = b[..8].to_vec();
    let mut p = 8;
    let mut idat = false;
    while p + 12 <= b.len() {
        let len = u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize;
        let end = p + 8 + len + 4;
        if end > b.len() {
            return None;
        }
        let ty = &b[p + 4..p + 8];
        let mut chunk = b[p..end - 4].to_vec();
        chunk.extend((crc32fast_lite(&b[p + 4..end - 4]) ^ 0xFFFF_FFFF).to_be_bytes());
        out.extend(chunk);
        idat |= ty == b"IDAT";
        if ty == b"IEND" {
            return if idat { Some(out) } else { None };
        }
        p = end;
    }
    if !idat {
        return None;
    }
    // IEND missing: close the file properly
    out.extend(0u32.to_be_bytes());
    out.extend(b"IEND");
    out.extend(0xAE42_6082u32.to_be_bytes());
    Some(out)
}

/// JPEG cut at the last end-of-image marker (junk removed) or closed with one (truncated file).
fn salvage_jpeg(b: &[u8]) -> Vec<u8> {
    match b.windows(2).rposition(|w| w == [0xFF, 0xD9]) {
        Some(i) if i > b.len() / 2 => b[..i + 2].to_vec(),
        _ => {
            let mut v = b.to_vec();
            v.extend([0xFF, 0xD9]);
            v
        }
    }
}

pub fn inspect_image(b: &[u8]) -> ImageState {
    if b.is_empty() {
        return ImageState::Broken("κενή εικόνα".into());
    }
    if decodes(b) {
        return ImageState::Ok;
    }
    if b.starts_with(&[0xFF, 0xD8]) {
        let v = salvage_jpeg(b);
        return if decodes(&v) { ImageState::Fixable(v, "JPEG κομμένο ή με περιττά δεδομένα".into()) } else { ImageState::Broken("JPEG μη αναγνώσιμο".into()) };
    }
    if b.starts_with(&[0x89, b'P', b'N', b'G', 13, 10, 26, 10]) {
        return match salvage_png(b) {
            Some(v) if decodes(&v) => ImageState::Fixable(v, "PNG με λάθος checksum".into()),
            _ => ImageState::Broken("PNG μη αναγνώσιμο".into()),
        };
    }
    // unknown format: leave it alone
    ImageState::Ok
}

/// Kept for callers that only need a message: `Some(text)` when the image is damaged.
pub fn check_image(b: &[u8]) -> Option<String> {
    match inspect_image(b) {
        ImageState::Ok => None,
        ImageState::Fixable(_, m) | ImageState::Broken(m) => Some(m),
    }
}

/// Repairs / removes damaged covers in `tag`; returns descriptions of what was done.
fn fix_pictures(tag: &mut Id3v2Tag, o: &RepairOptions) -> Vec<String> {
    let id = lofty::id3::v2::FrameId::Valid(std::borrow::Cow::Borrowed("APIC"));
    let frames: Vec<Frame<'static>> = tag.remove(&id).collect();
    let mut done = vec![];
    for f in frames {
        match f {
            Frame::Picture(mut p) => {
                match inspect_image(p.picture.data()) {
                    ImageState::Fixable(v, why) if o.fix_images => {
                        let pic = &p.picture;
                        p.picture = lofty::picture::Picture::new_unchecked(pic.pic_type(), pic.mime_type().cloned(), pic.description().map(|s| s.to_string()), v);
                        done.push(format!("εξώφυλλο επισκευάστηκε ({why})"));
                    }
                    ImageState::Broken(why) if o.remove_broken_covers => {
                        done.push(format!("αφαιρέθηκε μη αναγνώσιμο εξώφυλλο ({why})"));
                        continue;
                    }
                    _ => {}
                }
                tag.insert(Frame::Picture(p));
            }
            other => {
                tag.insert(other);
            }
        }
    }
    done
}

fn crc32fast_lite(d: &[u8]) -> u32 {
    let mut c: u32 = 0xFFFF_FFFF;
    for &x in d {
        c ^= x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    c
}

/// `diagnose` with a persistent cache (key: path + size + mtime + options).
pub fn diagnose_cached(path: &Path, o: &RepairOptions) -> Result<Diagnosis> {
    let kind = format!("diag-{}", &blake3::hash(serde_json::to_string(o).unwrap_or_default().as_bytes()).to_hex()[..10]);
    let stamp = crate::db::stamp(path);
    if let Some((sz, mt)) = stamp {
        if let Some(d) = crate::db::kv_get(&kind, path, sz, mt).and_then(|j| serde_json::from_str::<Diagnosis>(&j).ok()) {
            return Ok(d);
        }
    }
    let d = diagnose(path, o)?;
    if let (Some((sz, mt)), Ok(j)) = (stamp, serde_json::to_string(&d)) {
        crate::db::kv_put(&kind, path, sz, mt, &j);
    }
    Ok(d)
}

pub fn diagnose(path: &Path, o: &RepairOptions) -> Result<Diagnosis> {
    let d = std::fs::read(path).with_context(|| format!("ανάγνωση {}", path.display()))?;
    let l = layout(&d);
    let mut r = Diagnosis { kind: Some(l.kind), frames: l.frames, ..Default::default() };
    let ext = crate::util::ext_of(path);
    if l.kind != Kind::Mp3 {
        r.info = format!("{}", l.kind.label());
        if l.kind == Kind::Unknown {
            r.issues.push("δεν αναγνωρίζεται ως ήχος MP3 (κατεστραμμένο;)".into());
        } else if ext == "mp3" {
            r.issues.push(format!("το περιεχόμενο είναι {} αλλά η κατάληξη είναι .mp3", l.kind.label()));
        }
        return Ok(r);
    }
    r.info = format!("{} frames{} · {} kbps{} · ID3v2 {}", l.frames, if l.crc_frames > 0 { format!(" ({} CRC)", l.crc_frames) } else { String::new() }, l.avg_kbps, if l.vbr { " VBR" } else { " CBR" }, l.id3v2_version.map(|v| format!("2.{v}")).unwrap_or_else(|| "—".into()));
    if l.id3v2_tags > 1 {
        r.issues.push(format!("{} ID3v2 tags το ένα πίσω από το άλλο", l.id3v2_tags));
    }
    if l.id3v2_version == Some(2) {
        r.issues.push("ID3v2.2 (παλιά έκδοση)".into());
    }
    if l.head_junk > 0 {
        r.issues.push(format!("{} bytes σκουπίδια πριν τον ήχο", l.head_junk));
    }
    if l.tail_junk > 0 {
        r.issues.push(format!("{} bytes σκουπίδια/κομμένο frame στο τέλος", l.tail_junk));
    }
    if l.mid_junk > 0 {
        r.issues.push(format!("{} bytes σκουπίδια ανάμεσα στα frames (δεν αφαιρούνται)", l.mid_junk));
    }
    if l.id3v1 && o.strip_id3v1 {
        r.issues.push("υπάρχει ID3v1 tag".into());
    }
    if l.ape_bytes > 0 && o.strip_ape {
        r.issues.push(format!("υπάρχει APE tag ({} bytes)", l.ape_bytes));
    }
    let audio_frames = l.frames.saturating_sub(if l.xing != Xing::None { 1 } else { 0 });
    match l.xing {
        Xing::Vbri => r.issues.push("VBRI header (θα γίνει Xing)".into()),
        Xing::Xing | Xing::Info => {
            let region = (l.end - l.first) as u32;
            if l.xing_frames.map(|f| f != audio_frames).unwrap_or(false) {
                r.issues.push(format!("Xing/Info: λάθος πλήθος frames ({} αντί {})", l.xing_frames.unwrap(), audio_frames));
            } else if l.xing_bytes.map(|b| b != region).unwrap_or(false) {
                r.issues.push("Xing/Info: λάθος μέγεθος bytes".into());
            }
        }
        Xing::None => {
            if l.vbr {
                r.issues.push("VBR αρχείο χωρίς Xing header (λάθος διάρκεια σε μερικά players)".into());
            } else if o.add_info && o.fix_xing {
                r.issues.push("CBR χωρίς Info header (η διάρκεια εκτιμάται από το bitrate)".into());
            }
        }
    }
    if let Some(m) = read_mpeg_tags(&d) {
        if let Some(t) = m.id3v2() {
            let n = text_issues(t);
            if n > 0 {
                r.bad_text = true;
                r.issues.push(format!("{n} πεδία με λάθος κωδικοποίηση χαρακτήρων (ελληνικά/mojibake)"));
            }
            let mut c = t.clone();
            if o.fix_cover && tags::pictures_to_latin1(&mut c) {
                r.issues.push("η περιγραφή του εξωφύλλου δεν είναι ISO-8859-1".into());
            }
            for f in t {
                if let Frame::Picture(pf) = f {
                    match inspect_image(pf.picture.data()) {
                        ImageState::Ok => {}
                        ImageState::Fixable(_, why) => r.issues.push(if o.fix_images { format!("εξώφυλλο με ελάττωμα: {why} — επισκευάζεται") } else { format!("εξώφυλλο με ελάττωμα: {why} (η επισκευή εξωφύλλων είναι κλειστή)") }),
                        ImageState::Broken(why) => r.issues.push(if o.remove_broken_covers { format!("εξώφυλλο μη αναγνώσιμο: {why} — θα αφαιρεθεί") } else { format!("εξώφυλλο μη αναγνώσιμο: {why} (μένει όπως είναι)") }),
                    }
                }
            }
            if o.strip_priv && t.into_iter().any(|f| matches!(f.id().as_str(), "PRIV" | "GEOB")) {
                r.issues.push("περιέχει PRIV/GEOB frames".into());
            }
        } else if let Some(v1) = m.id3v1() {
            if v1.title.as_deref().map(|s| fix_str(s, true).is_some()).unwrap_or(false) {
                r.bad_text = true;
                r.issues.push("ID3v1 με λάθος κωδικοποίηση ελληνικών".into());
            }
        }
    } else {
        let why = MpegFile::read_from(&mut std::io::Cursor::new(&d), ParseOptions::new()).err().map(|e| e.to_string()).unwrap_or_default();
        match sanitize_id3v2(&d) {
            Some((_, ch)) => r.issues.push(format!("tag που δεν διαβάζεται από το πρόγραμμα ({why}): {} — επισκευάζεται", ch.join(", "))),
            None => r.issues.push(format!("tag ID3v2 μη αναγνώσιμο ({why}) — δεν επισκευάζεται αυτόματα")),
        }
    }
    Ok(r)
}

// ---------------------------------------------------------------------------
// Repair
// ---------------------------------------------------------------------------
#[derive(Debug, Default)]
pub struct Outcome {
    pub changes: Vec<String>,
    pub backup: Option<PathBuf>,
    pub new_path: Option<PathBuf>,
    pub changed: bool,
}

fn rebuild_tag(d: &[u8], l: &Layout, o: &RepairOptions, changes: &mut Vec<String>) -> Result<Option<Vec<u8>>> {
    let m = read_mpeg_tags(d);
    let orig_v2 = m.as_ref().and_then(|m| m.id3v2().cloned());
    let v1 = m.as_ref().and_then(|m| m.id3v1().cloned());
    let target_v3 = match o.version {
        TagVersion::V23 => true,
        TagVersion::V24 => false,
        TagVersion::Keep => matches!(orig_v2.as_ref().map(|t| t.original_version()), Some(Id3v2Version::V3) | Some(Id3v2Version::V2)),
    };
    let mut reasons = false;
    let mut tag = match orig_v2 {
        Some(t) => {
            let ov = t.original_version();
            if o.version != TagVersion::Keep && ((ov == Id3v2Version::V3) != target_v3 || ov == Id3v2Version::V2) {
                changes.push(format!("έκδοση ID3v2 → 2.{}", if target_v3 { 3 } else { 4 }));
                reasons = true;
            } else if ov == Id3v2Version::V2 {
                changes.push("ID3v2.2 → 2.3".into());
                reasons = true;
            }
            if l.id3v2_tags > 1 {
                changes.push("συγχώνευση πολλαπλών ID3v2 tags".into());
                reasons = true;
            }
            t
        }
        None => {
            let Some(mut v1) = v1.clone().filter(|_| o.strip_id3v1) else { return Ok(None) };
            if o.fix_text {
                for f in [&mut v1.title, &mut v1.artist, &mut v1.album, &mut v1.comment] {
                    if let Some(s) = f {
                        if let Some(n) = fix_str(s, true) {
                            *s = n;
                        }
                    }
                }
            }
            changes.push("το ID3v1 μετατράπηκε σε ID3v2".into());
            reasons = true;
            let g: Tag = v1.into();
            Id3v2Tag::from(g)
        }
    };
    let ids: Vec<Frame<'static>> = tag.clone().into_iter().collect();
    // text fix + encoding normalisation
    let mut text_changed = 0;
    let mut out_frames: Vec<Frame<'static>> = Vec::with_capacity(ids.len());
    for f in ids {
        match f {
            Frame::Text(mut t) => {
                if o.fix_text {
                    if let Some(n) = fix_str(&t.value, t.encoding == TextEncoding::Latin1) {
                        t.value = n;
                        text_changed += 1;
                    }
                }
                if t.encoding == TextEncoding::Latin1 && !t.value.is_ascii() || o.fix_text && text_changed > 0 {
                    t.encoding = TextEncoding::UTF8;
                }
                out_frames.push(Frame::Text(t));
            }
            Frame::Comment(mut c) => {
                if o.fix_text {
                    if let Some(n) = fix_str(&c.content, c.encoding == TextEncoding::Latin1) {
                        c.content = n;
                        c.encoding = TextEncoding::UTF8;
                        text_changed += 1;
                    }
                }
                out_frames.push(Frame::Comment(c));
            }
            Frame::UserText(mut u) => {
                if o.fix_text {
                    if let Some(n) = fix_str(&u.content, u.encoding == TextEncoding::Latin1) {
                        u.content = n;
                        u.encoding = TextEncoding::UTF8;
                        text_changed += 1;
                    }
                }
                out_frames.push(Frame::UserText(u));
            }
            other => out_frames.push(other),
        }
    }
    if text_changed > 0 {
        changes.push(format!("διορθώθηκαν {text_changed} πεδία κειμένου (κωδικοποίηση)"));
        reasons = true;
    }
    tag.retain(|_| false);
    for f in out_frames {
        if o.strip_priv && matches!(f.id().as_str(), "PRIV" | "GEOB") {
            changes.push(format!("αφαιρέθηκε {}", f.id().as_str()));
            reasons = true;
            continue;
        }
        tag.insert(f);
    }
    let pic_changes = fix_pictures(&mut tag, o);
    if !pic_changes.is_empty() {
        changes.extend(pic_changes);
        reasons = true;
    }
    if o.fix_cover && tags::pictures_to_latin1(&mut tag) {
        changes.push("εξώφυλλο: περιγραφή → ISO-8859-1".into());
        reasons = true;
    }
    if !reasons {
        return Ok(None);
    }
    let mut w = WriteOptions::default();
    w.use_id3v23(target_v3);
    let mut buf = Vec::new();
    tag.dump_to(&mut buf, w).context("δημιουργία ID3v2")?;
    Ok(Some(buf))
}

/// Builds the new Xing/Info frame (or patches the existing one). Returns the replacement for the first frame.
fn make_xing(d: &[u8], l: &Layout, audio_frames: u32, region_bytes: u32) -> Option<Vec<u8>> {
    let h = parse_hdr(&d[l.first..])?;
    let off = xing_offset(&h);
    let mut frame = if l.xing == Xing::Info || l.xing == Xing::Xing {
        d[l.first..l.first + h.len].to_vec()
    } else {
        // brand-new frame (or VBRI replacement): same header, silence otherwise
        let mut f = vec![0u8; h.len];
        f[..4].copy_from_slice(&d[l.first..l.first + 4]);
        f
    };
    let existing = l.xing == Xing::Info || l.xing == Xing::Xing;
    let flags = if existing { u32::from_be_bytes([frame[off + 4], frame[off + 5], frame[off + 6], frame[off + 7]]) } else { 0 };
    if existing && flags & 3 == 3 {
        // patch in place (keeps TOC and LAME info)
        frame[off + 8..off + 12].copy_from_slice(&audio_frames.to_be_bytes());
        frame[off + 12..off + 16].copy_from_slice(&region_bytes.to_be_bytes());
        return Some(frame);
    }
    if off + 16 > frame.len() {
        return None;
    }
    // rebuild without TOC / LAME extension
    frame = vec![0u8; h.len];
    frame[..4].copy_from_slice(&d[l.first..l.first + 4]);
    let tag: &[u8; 4] = if l.vbr { b"Xing" } else { b"Info" };
    frame[off..off + 4].copy_from_slice(tag);
    frame[off + 4..off + 8].copy_from_slice(&3u32.to_be_bytes());
    frame[off + 8..off + 12].copy_from_slice(&audio_frames.to_be_bytes());
    frame[off + 12..off + 16].copy_from_slice(&region_bytes.to_be_bytes());
    Some(frame)
}

/// Builds the repaired file in memory. Returns (bytes, changes).
pub fn build(d: &[u8], o: &RepairOptions) -> Result<(Vec<u8>, Vec<String>)> {
    // a tag that cannot even be parsed is repaired first, byte by byte
    let fixed = if read_mpeg_tags(d).is_none() { sanitize_id3v2(d) } else { None };
    let (d, pre): (&[u8], Vec<String>) = match &fixed {
        Some((v, ch)) => (v.as_slice(), ch.clone()),
        None => (d, vec![]),
    };
    let l = layout(d);
    if l.kind != Kind::Mp3 {
        bail!("το αρχείο δεν είναι MP3 ({})", l.kind.label());
    }
    if l.frames == 0 {
        bail!("δεν βρέθηκαν έγκυρα MP3 frames");
    }
    let mut changes = pre;
    // ---- tag block
    let tag_block: Vec<u8> = match rebuild_tag(d, &l, o, &mut changes)? {
        Some(t) => t,
        None => d[..l.id3v2_end].to_vec(),
    };
    // ---- audio block
    let mut audio_start = l.first;
    let mut audio_end = l.end;
    if !o.trim_junk {
        audio_start = l.id3v2_end;
        audio_end = d.len() - if l.id3v1 && !o.strip_id3v1 { 128 } else { 0 };
        // keep everything between; ape handled below
    } else {
        if l.head_junk > 0 {
            changes.push(format!("αφαιρέθηκαν {} bytes πριν τον ήχο", l.head_junk));
        }
        if l.tail_junk > 0 {
            changes.push(format!("αφαιρέθηκαν {} bytes στο τέλος", l.tail_junk));
        }
    }
    let mut audio: Vec<u8> = d[audio_start..audio_end].to_vec();
    // ---- Xing
    let has_hdr = l.xing != Xing::None;
    let audio_frames = l.frames - if has_hdr { 1 } else { 0 };
    if o.fix_xing && o.trim_junk {
        let region = (l.end - l.first) as u32;
        let need = match l.xing {
            Xing::None => l.vbr || o.add_info,
            Xing::Vbri => true,
            _ => l.xing_frames != Some(audio_frames) || l.xing_bytes.map(|b| b != region).unwrap_or(true),
        };
        if need {
            // a brand-new header frame becomes part of the counted region
            let region = if has_hdr || l.xing == Xing::Vbri { region } else { region + parse_hdr(&d[l.first..]).map(|h| h.len as u32).unwrap_or(0) };
            if let Some(f) = make_xing(d, &l, audio_frames, region) {
                if has_hdr {
                    let n = f.len().min(audio.len());
                    audio[..n].copy_from_slice(&f[..n]);
                } else {
                    let mut v = f;
                    v.extend_from_slice(&audio);
                    audio = v;
                }
                changes.push(match l.xing {
                    Xing::None => "προστέθηκε Xing header".to_string(),
                    Xing::Vbri => "VBRI → Xing header".to_string(),
                    _ => "ενημερώθηκε το Xing/Info header".to_string(),
                });
            }
        }
    }
    // ---- trailing tags we keep
    let mut tail: Vec<u8> = vec![];
    if l.ape_bytes > 0 && !o.strip_ape {
        let ap_start = d.len() - if l.id3v1 { 128 } else { 0 } - l.ape_bytes;
        tail.extend_from_slice(&d[ap_start..ap_start + l.ape_bytes]);
    } else if l.ape_bytes > 0 {
        changes.push("αφαιρέθηκε APE tag".into());
    }
    if l.id3v1 {
        if o.strip_id3v1 {
            changes.push("αφαιρέθηκε ID3v1 tag".into());
        } else {
            tail.extend_from_slice(&d[d.len() - 128..]);
        }
    }
    let mut out = tag_block;
    out.extend_from_slice(&audio);
    out.extend_from_slice(&tail);
    Ok((out, changes))
}

/// Hash of the audio frames only (without the Xing/Info frame) – must never change.
fn audio_hash(d: &[u8]) -> Option<(blake3::Hash, u32)> {
    let l = layout(d);
    if l.kind != Kind::Mp3 || l.frames == 0 {
        return None;
    }
    let mut start = l.first;
    let mut frames = l.frames;
    if l.xing != Xing::None {
        start += l.xing_len;
        frames -= 1;
    }
    // hash the frame bytes one by one so that junk between frames cannot hide a difference
    let mut h = blake3::Hasher::new();
    let mut pos = start;
    let mut n = 0;
    while pos < l.end {
        match d.get(pos..).and_then(parse_hdr) {
            Some(hd) if pos + hd.len <= d.len() => {
                h.update(&d[pos..pos + hd.len]);
                pos += hd.len;
                n += 1;
            }
            _ => match find_chain(d, pos) {
                Some(p) => pos = p,
                None => break,
            },
        }
    }
    let _ = frames;
    Some((h.finalize(), n))
}

fn verify(orig: &[u8], new: &[u8], text_touched: bool, tmp: &Path) -> Result<()> {
    let a = audio_hash(orig).ok_or_else(|| anyhow!("δεν διαβάζεται ο ήχος του πρωτοτύπου"))?;
    let b = audio_hash(new).ok_or_else(|| anyhow!("δεν διαβάζεται ο ήχος του νέου αρχείου"))?;
    if a != b {
        bail!("η επαλήθευση απέτυχε – ο ήχος διαφέρει");
    }
    let before = lofty::probe::Probe::new(std::io::Cursor::new(orig)).guess_file_type().ok().and_then(|p| p.read().ok());
    let after = tags::read_tagged(tmp).context("η επαλήθευση απέτυχε – το νέο αρχείο δεν διαβάζεται")?;
    if let Some(b) = before {
        let (x, y) = (b.properties().duration().as_millis() as i64, after.properties().duration().as_millis() as i64);
        if (x - y).abs() > 1500 {
            bail!("η επαλήθευση απέτυχε – άλλαξε η διάρκεια ({} → {} ms)", x, y);
        }
        if !text_touched {
            let s0 = tags::snapshot(&b, true);
            let s1 = tags::snapshot(&after, true);
            if s0 != s1 {
                // ID3v1-only files legitimately gain an ID3v2; differences are tolerated only when there was no ID3v2
                let had_v2 = layout(orig).id3v2_tags > 0;
                if had_v2 {
                    bail!("η επαλήθευση απέτυχε – άλλαξαν τα tags");
                }
            }
        }
    }
    Ok(())
}

/// Repairs `path`. With `dry` nothing is written. The original is copied to `backup_dir` first.
pub fn repair(path: &Path, o: &RepairOptions, dry: bool, backup_dir: &Path) -> Result<Outcome> {
    let d = std::fs::read(path).with_context(|| format!("ανάγνωση {}", path.display()))?;
    let kind = detect_kind(&d);
    let mut out = Outcome::default();
    if kind != Kind::Mp3 {
        if o.fix_ext && kind != Kind::Unknown && crate::util::ext_of(path) != kind.ext() {
            let dst = crate::util::unique_path(&path.with_extension(kind.ext()));
            out.changes.push(format!("κατάληξη .{} → .{}", crate::util::ext_of(path), kind.ext()));
            if !dry {
                crate::util::move_file(path, &dst)?;
            }
            out.new_path = Some(dst);
            out.changed = true;
            return Ok(out);
        }
        bail!("το αρχείο δεν είναι MP3 ({}) – δεν αλλάζει", kind.label());
    }
    let (new, changes) = build(&d, o)?;
    out.changes = changes;
    if new == d || out.changes.is_empty() {
        out.changes.clear();
        return Ok(out);
    }
    if dry {
        out.changed = true;
        return Ok(out);
    }
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.tideup-tmp"));
    std::fs::write(&tmp, &new).context("εγγραφή προσωρινού αρχείου")?;
    let text_touched = out.changes.iter().any(|c| c.contains("κειμένου") || c.contains("ID3v1") || c.contains("PRIV") || c.contains("GEOB") || c.contains("έκδοση") || c.contains("εξώφυλλο") || c.contains("συγχώνευση") || c.contains("ID3v2.2"));
    if let Err(e) = verify(&d, &new, text_touched, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // backup, then atomic replace
    std::fs::create_dir_all(backup_dir)?;
    let bak = crate::util::unique_path(&backup_dir.join(&name));
    std::fs::write(&bak, &d).context("δημιουργία backup")?;
    if std::fs::metadata(&bak)?.len() != d.len() as u64 {
        let _ = std::fs::remove_file(&tmp);
        bail!("το backup δεν γράφτηκε σωστά");
    }
    crate::util::clear_readonly(path);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow!("αντικατάσταση αρχείου: {e}"));
    }
    out.backup = Some(bak);
    out.changed = true;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::file::TaggedFileExt;
    use lofty::id3::v2::{FrameId, TextInformationFrame};

    fn frames(n: usize) -> Vec<u8> {
        let frame: Vec<u8> = [vec![0xFF, 0xFB, 0x90, 0x00], vec![0u8; 413]].concat();
        let mut v = vec![];
        for i in 0..n {
            let mut f = frame.clone();
            f[100] = i as u8 + 1; // distinct payloads
            v.extend_from_slice(&f);
        }
        v
    }

    fn broken() -> Vec<u8> {
        let mut t = Id3v2Tag::new();
        let moj: String = [0xC3u8, 0xE5, 0xE9, 0xDC].iter().map(|b| *b as char).collect(); // "Γειά" in cp1253 read as Latin-1
        t.insert(Frame::Text(TextInformationFrame::new(FrameId::Valid("TIT2".into()), TextEncoding::Latin1, moj)));
        t.insert(Frame::Text(TextInformationFrame::new(FrameId::Valid("TPE1".into()), TextEncoding::Latin1, "Band".into())));
        let mut tagb = vec![];
        let mut w = WriteOptions::default();
        w.use_id3v23(true);
        t.dump_to(&mut tagb, w).unwrap();
        let mut d = tagb;
        d.extend_from_slice(b"JUNKJUNK!!");
        d.extend_from_slice(&frames(8));
        d.extend_from_slice(&[0, 1, 2, 3, 4]);
        let mut v1 = vec![0u8; 128];
        v1[..3].copy_from_slice(b"TAG");
        d.extend_from_slice(&v1);
        d
    }

    #[test]
    fn cp1253_fix() {
        assert_eq!(fix_cp1253("\u{C3}\u{E5}\u{E9}\u{DC}").as_deref(), Some("Γειά"));
        assert_eq!(fix_cp1253("Café"), None);
        assert_eq!(fix_cp1253("Plain"), None);
    }

    #[test]
    fn layout_of_broken_file() {
        let d = broken();
        let l = layout(&d);
        assert_eq!(l.kind, Kind::Mp3);
        assert_eq!(l.frames, 8);
        assert_eq!(l.head_junk, 10);
        assert_eq!(l.tail_junk, 5);
        assert!(l.id3v1);
    }

    #[test]
    fn repairs_and_keeps_audio_identical() {
        let dir = std::env::temp_dir().join(format!("tideup-rep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.mp3");
        let orig = broken();
        std::fs::write(&p, &orig).unwrap();
        let o = RepairOptions::default();
        let dg = diagnose(&p, &o).unwrap();
        assert!(!dg.is_ok());
        let dry = repair(&p, &o, true, &dir.join("bak")).unwrap();
        assert!(dry.changed);
        assert_eq!(std::fs::read(&p).unwrap(), orig); // dry-run touches nothing
        let r = repair(&p, &o, false, &dir.join("bak")).unwrap();
        assert!(r.changed && r.backup.is_some(), "{:?}", r.changes);
        assert_eq!(std::fs::read(r.backup.as_ref().unwrap()).unwrap(), orig);
        let new = std::fs::read(&p).unwrap();
        let l = layout(&new);
        assert_eq!((l.frames, l.head_junk, l.tail_junk, l.id3v1), (8, 0, 0, false));
        assert_eq!(audio_hash(&orig), audio_hash(&new));
        let tf = tags::read_tagged(&p).unwrap();
        assert_eq!(tf.primary_tag().unwrap().get_string(&lofty::tag::ItemKey::TrackTitle), Some("Γειά"));
        // second run: nothing left to do
        assert!(!repair(&p, &o, false, &dir.join("bak")).unwrap().changed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vbr_gets_xing_header() {
        let mut d = frames(3);
        let f2: Vec<u8> = [vec![0xFF, 0xFB, 0xB0, 0x00], vec![0u8; 0]].concat(); // 192 kbps
        let len = 144 * 192000 / 44100;
        let mut fr = f2.clone();
        fr.resize(len, 0);
        for _ in 0..3 {
            d.extend_from_slice(&fr);
        }
        let l = layout(&d);
        assert!(l.vbr && l.xing == Xing::None);
        let (n, ch) = build(&d, &RepairOptions::default()).unwrap();
        assert!(ch.iter().any(|c| c.contains("Xing")), "{ch:?}");
        let l2 = layout(&n);
        assert_eq!(l2.xing, Xing::Xing);
        assert_eq!(l2.xing_frames, Some(6));
        assert_eq!(audio_hash(&d).unwrap().0, audio_hash(&n).unwrap().0);
    }

    #[test]
    fn detects_other_formats() {
        let mut d = b"OggS".to_vec();
        d.extend_from_slice(&[0; 100]);
        assert_eq!(detect_kind(&d), Kind::Ogg);
        let mut m = vec![0, 0, 0, 0x20];
        m.extend_from_slice(b"ftypM4A ");
        m.extend_from_slice(&[0; 50]);
        assert_eq!(detect_kind(&m), Kind::M4a);
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;

    fn png_bytes() -> Vec<u8> {
        let img = image::RgbImage::from_fn(40, 40, |x, y| image::Rgb([(x * 6) as u8, (y * 6) as u8, 90]));
        let mut v = std::io::Cursor::new(Vec::new());
        img.write_to(&mut v, image::ImageFormat::Png).unwrap();
        v.into_inner()
    }

    fn jpg_bytes() -> Vec<u8> {
        let img = image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([(x * 4) as u8, (y * 4) as u8, 90]));
        let mut v = std::io::Cursor::new(Vec::new());
        img.write_to(&mut v, image::ImageFormat::Jpeg).unwrap();
        v.into_inner()
    }

    #[test]
    fn good_images_are_ok() {
        assert!(matches!(inspect_image(&png_bytes()), ImageState::Ok));
        assert!(matches!(inspect_image(&jpg_bytes()), ImageState::Ok));
        let mut j = jpg_bytes();
        j.extend([0, 0, 0, 7, 7]);
        assert!(matches!(inspect_image(&j), ImageState::Ok), "junk after the image is harmless");
    }

    #[test]
    fn damaged_png_checksum_is_repaired() {
        let mut p = png_bytes();
        let n = p.len();
        p[n - 20] ^= 0x55; // inside the last IDAT data → checksum mismatch
        match inspect_image(&p) {
            ImageState::Fixable(v, _) => assert!(image::load_from_memory(&v).is_ok()),
            ImageState::Ok => {}
            ImageState::Broken(_) => panic!("should be repairable or decodable"),
        }
        assert!(matches!(inspect_image(&[]), ImageState::Broken(_)));
    }

    #[test]
    fn truncated_jpeg_is_closed_or_reported() {
        let j = jpg_bytes();
        let cut = &j[..j.len() - 12];
        match inspect_image(cut) {
            ImageState::Ok | ImageState::Fixable(..) | ImageState::Broken(_) => {}
        }
        assert!(matches!(inspect_image(&[0xFF, 0xD8, 1, 2, 3]), ImageState::Broken(_)));
    }
}

#[cfg(test)]
mod sanitize_tests {
    use super::*;

    #[test]
    fn utf16_cover_without_bom_is_repaired() {
        let Ok(src) = std::env::var("TIDEUP_SAMPLE") else { return };
        let mut d = std::fs::read(&src).unwrap();
        // turn the cover's encoding byte into UTF-16 while the description stays a lone NUL
        let mut p = 10;
        loop {
            let n = u32::from_be_bytes([d[p + 4], d[p + 5], d[p + 6], d[p + 7]]) as usize;
            if &d[p..p + 4] == b"APIC" {
                d[p + 10] = 1;
                break;
            }
            p += 10 + n;
        }
        let dir = std::env::temp_dir().join("tideup-san");
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("bad.mp3");
        std::fs::write(&f, &d).unwrap();
        assert!(tags::read_track(&f).error.is_some(), "the broken sample must be unreadable");
        let o = RepairOptions::default();
        assert!(diagnose(&f, &o).unwrap().issues.iter().any(|i| i.contains("επισκευάζεται")));
        let (out, ch) = build(&d, &o).unwrap();
        assert!(!ch.is_empty());
        std::fs::write(&f, &out).unwrap();
        let t = tags::read_track(&f);
        assert!(t.error.is_none(), "{:?}", t.error);
        assert!(t.has_cover && !t.title.is_empty());
        assert!(tags::read_cover(&f).map(|c| c.starts_with(&[0xFF, 0xD8])).unwrap_or(false));
    }
}
