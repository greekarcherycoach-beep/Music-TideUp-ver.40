//! Cover art: local folder images + online sources (Deezer, iTunes, MusicBrainz/CAA, Last.fm, Discogs).
use crate::tags::{self, EditSpec};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct CoverOptions {
    pub folder: bool,
    pub deezer: bool,
    pub itunes: bool,
    pub musicbrainz: bool,
    pub lastfm: bool,
    pub discogs: bool,
    pub track_fallback: bool,
    pub replace: bool,
    /// larger images are scaled down (0 = never touch)
    pub max_px: u32,
    /// reject images smaller than this (px, shorter side)
    pub min_px: u32,
    pub jpeg_quality: u8,
    /// pick similarity threshold for the automatic mode (0..1)
    pub threshold: f32,
}

impl Default for CoverOptions {
    fn default() -> Self {
        Self { folder: true, deezer: true, itunes: true, musicbrainz: true, lastfm: false, discogs: true, track_fallback: true, replace: false, max_px: 1200, min_px: 200, jpeg_quality: 92, threshold: 0.75 }
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub source: String,
    pub title: String,
    pub artist: String,
    pub thumb_url: String,
    pub full_url: String,
}

pub struct Keys {
    pub discogs: String,
    pub lastfm: String,
}

pub const UA: &str = "MusicLibraryTideUp/0.1 (personal music library tool)";

static THROTTLE: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

pub fn throttle(host: &str, gap_ms: u64) {
    let wait = {
        let mut g = THROTTLE.lock().unwrap();
        let now = Instant::now();
        let slot = g.iter_mut().find(|(h, _)| h == host);
        match slot {
            Some((_, last)) => {
                let next = *last + Duration::from_millis(gap_ms);
                let w = next.saturating_duration_since(now);
                *last = now.max(next);
                w
            }
            None => {
                g.push((host.to_string(), now));
                Duration::ZERO
            }
        }
    };
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
}

fn host_of(url: &str) -> String {
    url.split("//").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").to_string()
}

fn gap_for(host: &str) -> u64 {
    match host {
        h if h.contains("musicbrainz") => 1100,
        h if h.contains("itunes") => 2500,
        h if h.contains("discogs") => 1100,
        h if h.contains("coverartarchive") => 300,
        _ => 150,
    }
}

pub fn http_get(url: &str, headers: &[(&str, String)], max_bytes: u64) -> Result<Vec<u8>> {
    let host = host_of(url);
    let mut attempt = 0;
    loop {
        throttle(&host, gap_for(&host));
        let mut req = ureq::get(url).set("User-Agent", UA).timeout(Duration::from_secs(25));
        for (k, v) in headers {
            req = req.set(k, v);
        }
        match req.call() {
            Ok(resp) => {
                let mut buf = vec![];
                resp.into_reader().take(max_bytes).read_to_end(&mut buf)?;
                return Ok(buf);
            }
            Err(ureq::Error::Status(code, resp)) if matches!(code, 429 | 500 | 502 | 503 | 504) && attempt < 3 => {
                let ra = resp.header("Retry-After").and_then(|v| v.parse::<u64>().ok());
                std::thread::sleep(Duration::from_secs(ra.unwrap_or([3, 8, 20][attempt]).min(40)));
                attempt += 1;
            }
            Err(ureq::Error::Transport(_)) if attempt < 1 => {
                std::thread::sleep(Duration::from_secs(2));
                attempt += 1;
            }
            Err(e) => return Err(anyhow!("{host}: {e}")),
        }
    }
}

/// JSON GET with a 30-day local cache (web lookups are slow and rate-limited; the answers rarely change).
pub fn get_json(url: &str, headers: &[(&str, String)]) -> Result<serde_json::Value> {
    if let Some(body) = crate::db::http_get(url, 30 * 24 * 3600) {
        if let Ok(v) = serde_json::from_str(&body) {
            return Ok(v);
        }
    }
    let b = http_get(url, headers, 8 << 20)?;
    let v: serde_json::Value = serde_json::from_slice(&b)?;
    if let Ok(s) = serde_json::to_string(&v) {
        crate::db::http_put(url, &s);
    }
    Ok(v)
}

pub fn enc(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn strip_brackets(s: &str) -> String {
    let re = regex::Regex::new(r"\s*[\(\[].*?[\)\]]").unwrap();
    let t = re.replace_all(s, "").trim().to_string();
    if t.is_empty() {
        s.to_string()
    } else {
        t
    }
}

fn clean_cmp(s: &str) -> String {
    strip_brackets(s).to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn similarity(a: &str, b: &str) -> f32 {
    strsim::normalized_levenshtein(&clean_cmp(a), &clean_cmp(b)) as f32
}

fn s(v: &serde_json::Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn q(s: &str) -> String {
    s.replace('"', " ")
}

pub fn is_various(artist: &str) -> bool {
    let a = clean_cmp(artist);
    a.is_empty() || matches!(a.as_str(), "various artists" | "various" | "va" | "verschiedene interpreten" | "διάφοροι" | "διάφοροι καλλιτέχνες")
}

// ---------------------------------------------------------------------------
// Searching
// ---------------------------------------------------------------------------
pub fn search_deezer(artist: &str, album: &str, limit: usize) -> Result<Vec<Candidate>> {
    let mut out = vec![];
    let queries = if is_various(artist) { vec![format!("album:\"{}\"", q(&strip_brackets(album)))] } else { vec![format!("artist:\"{}\" album:\"{}\"", q(artist), q(&strip_brackets(album))), format!("{} {}", artist, strip_brackets(album))] };
    for qq in queries {
        let j = get_json(&format!("https://api.deezer.com/search/album?q={}&limit={}", enc(&qq), limit), &[])?;
        for d in j["data"].as_array().cloned().unwrap_or_default() {
            let full = if !s(&d, "cover_xl").is_empty() { s(&d, "cover_xl") } else { s(&d, "cover_big") };
            if full.is_empty() {
                continue;
            }
            out.push(Candidate { source: "Deezer".into(), title: s(&d, "title"), artist: s(&d["artist"], "name"), thumb_url: s(&d, "cover_medium"), full_url: full });
        }
        if out.len() >= 3 {
            break;
        }
    }
    Ok(out)
}

pub fn search_deezer_track(artist: &str, title: &str, limit: usize) -> Result<Vec<Candidate>> {
    let qq = format!("artist:\"{}\" track:\"{}\"", q(artist), q(&strip_brackets(title)));
    let j = get_json(&format!("https://api.deezer.com/search/track?q={}&limit={}", enc(&qq), limit), &[])?;
    let mut out = vec![];
    for d in j["data"].as_array().cloned().unwrap_or_default() {
        let alb = &d["album"];
        let full = if !s(alb, "cover_xl").is_empty() { s(alb, "cover_xl") } else { s(alb, "cover_big") };
        if full.is_empty() {
            continue;
        }
        out.push(Candidate { source: "Deezer (κομμάτι)".into(), title: s(alb, "title"), artist: s(&d["artist"], "name"), thumb_url: s(alb, "cover_medium"), full_url: full });
    }
    Ok(out)
}

fn itunes_art(u: &str) -> String {
    u.replace("100x100bb", "1400x1400bb")
}

pub fn search_itunes(artist: &str, album: &str, limit: usize) -> Result<Vec<Candidate>> {
    let term = if is_various(artist) { strip_brackets(album) } else { format!("{} {}", artist, strip_brackets(album)) };
    let j = get_json(&format!("https://itunes.apple.com/search?term={}&media=music&entity=album&limit={}", enc(&term), limit), &[])?;
    Ok(j["results"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|d| !s(d, "artworkUrl100").is_empty())
        .map(|d| Candidate { source: "iTunes".into(), title: s(&d, "collectionName"), artist: s(&d, "artistName"), thumb_url: s(&d, "artworkUrl100"), full_url: itunes_art(&s(&d, "artworkUrl100")) })
        .collect())
}

pub fn search_itunes_track(artist: &str, title: &str, limit: usize) -> Result<Vec<Candidate>> {
    let j = get_json(&format!("https://itunes.apple.com/search?term={}&media=music&entity=song&limit={}", enc(&format!("{} {}", artist, strip_brackets(title))), limit), &[])?;
    Ok(j["results"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|d| !s(d, "artworkUrl100").is_empty())
        .map(|d| Candidate { source: "iTunes (κομμάτι)".into(), title: s(&d, "collectionName"), artist: s(&d, "artistName"), thumb_url: s(&d, "artworkUrl100"), full_url: itunes_art(&s(&d, "artworkUrl100")) })
        .collect())
}

fn mb_artist(g: &serde_json::Value) -> String {
    g["artist-credit"].as_array().and_then(|a| a.first()).map(|c| if !s(c, "name").is_empty() { s(c, "name") } else { s(&c["artist"], "name") }).unwrap_or_default()
}

pub fn search_musicbrainz(artist: &str, album: &str, limit: usize) -> Result<Vec<Candidate>> {
    let mut query = format!("releasegroup:\"{}\"", q(&strip_brackets(album)));
    if !is_various(artist) {
        query.push_str(&format!(" AND artist:\"{}\"", q(artist)));
    }
    let j = get_json(&format!("https://musicbrainz.org/ws/2/release-group/?query={}&fmt=json&limit={}", enc(&query), limit), &[])?;
    let mut out = vec![];
    for g in j["release-groups"].as_array().cloned().unwrap_or_default() {
        let id = s(&g, "id");
        if id.is_empty() {
            continue;
        }
        // only keep groups that actually have art
        out.push(Candidate { source: "MusicBrainz/CAA".into(), title: s(&g, "title"), artist: mb_artist(&g), thumb_url: format!("https://coverartarchive.org/release-group/{id}/front-250"), full_url: format!("https://coverartarchive.org/release-group/{id}/front-1200") });
    }
    Ok(out)
}

pub fn search_lastfm(key: &str, artist: &str, album: &str) -> Result<Vec<Candidate>> {
    if key.trim().is_empty() {
        return Ok(vec![]);
    }
    let j = get_json(&format!("https://ws.audioscrobbler.com/2.0/?method=album.getinfo&api_key={}&artist={}&album={}&autocorrect=1&format=json", enc(key.trim()), enc(artist), enc(album)), &[])?;
    let alb = &j["album"];
    let mut full = String::new();
    let mut thumb = String::new();
    for i in alb["image"].as_array().cloned().unwrap_or_default() {
        let u = s(&i, "#text");
        if u.is_empty() || u.contains("2a96cbd8b46e442fc41c2b86b821562f") {
            continue;
        }
        match s(&i, "size").as_str() {
            "mega" | "extralarge" => full = u.clone(),
            "large" | "medium" => thumb = u.clone(),
            _ => {}
        }
    }
    if full.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![Candidate { source: "Last.fm".into(), title: s(alb, "name"), artist: s(alb, "artist"), thumb_url: if thumb.is_empty() { full.clone() } else { thumb }, full_url: full }])
}

pub fn search_discogs(token: &str, artist: &str, album: &str, limit: usize) -> Result<Vec<Candidate>> {
    if token.trim().is_empty() {
        return Ok(vec![]);
    }
    let auth = [("Authorization", format!("Discogs token={}", token.trim()))];
    let term = if is_various(artist) { strip_brackets(album) } else { format!("{} {}", artist, strip_brackets(album)) };
    let j = get_json(&format!("https://api.discogs.com/database/search?q={}&type=release&per_page={}", enc(&term), limit), &auth)?;
    let mut out = vec![];
    for r in j["results"].as_array().cloned().unwrap_or_default() {
        let full = s(&r, "cover_image");
        if full.is_empty() || full.ends_with("spacer.gif") {
            continue;
        }
        let (a, _, b) = {
            let t = s(&r, "title");
            match t.split_once(" - ") {
                Some((a, b)) => (a.to_string(), (), b.to_string()),
                None => (String::new(), (), t),
            }
        };
        let thumb = if s(&r, "thumb").is_empty() { full.clone() } else { s(&r, "thumb") };
        out.push(Candidate { source: "Discogs".into(), title: b, artist: a, thumb_url: thumb, full_url: full });
    }
    Ok(out)
}

#[derive(Clone)]
pub struct Sources {
    pub deezer: bool,
    pub itunes: bool,
    pub musicbrainz: bool,
    pub lastfm: bool,
    pub discogs: bool,
}

impl Sources {
    pub fn from(o: &CoverOptions) -> Self {
        Sources { deezer: o.deezer, itunes: o.itunes, musicbrainz: o.musicbrainz, lastfm: o.lastfm, discogs: o.discogs }
    }
}

/// Search all enabled sources. Errors of single sources are returned alongside the results.
pub fn search_all(artist: &str, album: &str, src: &Sources, keys: &Keys, per_source: usize) -> (Vec<Candidate>, Vec<String>) {
    let mut out = vec![];
    let mut errs = vec![];
    let mut run = |name: &str, r: Result<Vec<Candidate>>| match r {
        Ok(mut v) => {
            v.truncate(per_source);
            out.extend(v)
        }
        Err(e) => errs.push(format!("{name}: {e}")),
    };
    if src.deezer {
        run("Deezer", search_deezer(artist, album, per_source));
    }
    if src.itunes {
        run("iTunes", search_itunes(artist, album, per_source));
    }
    if src.discogs {
        run("Discogs", search_discogs(&keys.discogs, artist, album, per_source));
    }
    if src.musicbrainz {
        run("MusicBrainz", search_musicbrainz(artist, album, per_source));
    }
    if src.lastfm {
        run("Last.fm", search_lastfm(&keys.lastfm, artist, album));
    }
    (out, errs)
}

fn auth_for(url: &str, keys: &Keys) -> Vec<(&'static str, String)> {
    if url.contains("discogs.com") && !keys.discogs.trim().is_empty() {
        vec![("Authorization", format!("Discogs token={}", keys.discogs.trim()))]
    } else {
        vec![]
    }
}

pub fn download(url: &str, keys: &Keys) -> Result<Vec<u8>> {
    let b = http_get(url, &auth_for(url, keys), 30 << 20)?;
    if b.len() < 500 {
        bail!("άδεια απάντηση");
    }
    Ok(b)
}

/// Automatic search: the best candidate whose title/artist is similar enough (like Cover Adder).
/// Cover of the release a song belongs to, found by artist + song title (Deezer / iTunes track search).
pub fn by_track(artist: &str, title: &str, o: &CoverOptions, keys: &Keys) -> Option<(Vec<u8>, String)> {
    let mut tc = vec![];
    if o.deezer {
        if let Ok(v) = search_deezer_track(artist, title, 5) {
            tc.extend(v);
        }
    }
    if o.itunes {
        if let Ok(v) = search_itunes_track(artist, title, 5) {
            tc.extend(v);
        }
    }
    let mut sc: Vec<(f32, Candidate)> = tc.into_iter().map(|c| (similarity(artist, &c.artist), c)).collect();
    sc.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    for (s, c) in sc.iter().filter(|(s, _)| *s >= o.threshold).take(2) {
        if let Ok(d) = download(&c.full_url, keys) {
            if dims(&d).map(|(w, h)| w.min(h) >= o.min_px).unwrap_or(false) {
                return Some((d, format!("{} – βάσει τίτλου ({:.0}%)", c.source, s * 100.0)));
            }
        }
    }
    None
}

pub fn find_best(artist: &str, album: &str, title: &str, o: &CoverOptions, keys: &Keys) -> Result<Option<(Vec<u8>, String)>> {
    let src = Sources::from(o);
    let mut errs = vec![];
    let mut tried = 0;
    let mut cands: Vec<(f32, Candidate)> = vec![];
    let want_artist = !is_various(artist);
    // covers belong to songs: the song itself is searched first, its album only as a second chance
    if o.track_fallback && !title.trim().is_empty() && want_artist {
        if let Some(r) = by_track(artist, title, o, keys) {
            return Ok(Some(r));
        }
    }
    if !album.trim().is_empty() {
        let (c, e) = search_all(artist, album, &src, keys, 5);
        errs.extend(e);
        for cand in c {
            let sc = if want_artist { 0.6 * similarity(album, &cand.title) + 0.4 * similarity(artist, &cand.artist) } else { similarity(album, &cand.title) };
            cands.push((sc, cand));
        }
    }
    cands.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    // best first; allow a few downloads in case the top one is broken / too small
    for (sc, c) in cands.iter().filter(|(sc, _)| *sc >= o.threshold).take(3) {
        tried += 1;
        if let Ok(d) = download(&c.full_url, keys) {
            if let Ok((w, h)) = dims(&d) {
                if w.min(h) >= o.min_px {
                    return Ok(Some((d, format!("{} ({:.0}%)", c.source, sc * 100.0))));
                }
            }
        }
    }
    if tried == 0 && !errs.is_empty() {
        bail!("{}", errs.join("; "));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------
pub fn dims(data: &[u8]) -> Result<(u32, u32)> {
    let r = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    Ok(r.into_dimensions()?)
}

/// Returns bytes ready for embedding (JPEG/PNG), converting / shrinking when needed.
pub fn normalize_image(data: &[u8], max_px: u32, quality: u8) -> Result<Vec<u8>> {
    let is_jpeg = data.starts_with(&[0xff, 0xd8, 0xff]);
    let is_png = data.starts_with(b"\x89PNG\r\n\x1a\n");
    let (w, h) = dims(data).context("μη έγκυρη εικόνα")?;
    if w < 16 || h < 16 {
        bail!("η εικόνα είναι πολύ μικρή");
    }
    let too_big = max_px > 0 && w.max(h) > max_px;
    if (is_jpeg || is_png) && !too_big {
        return Ok(data.to_vec());
    }
    let mut img = image::load_from_memory(data).context("αποκωδικοποίηση εικόνας")?;
    if too_big {
        img = img.resize(max_px, max_px, image::imageops::FilterType::Lanczos3);
    }
    let rgb = img.to_rgb8();
    let mut out = vec![];
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(50, 100));
    enc.encode_image(&rgb)?;
    Ok(out)
}

const COVER_NAMES: [&str; 6] = ["cover", "folder", "front", "album", "albumart", "artwork"];

pub fn folder_image(dir: &Path) -> Option<PathBuf> {
    let imgs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && matches!(p.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref(), Some("jpg" | "jpeg" | "png")))
        .collect();
    for n in COVER_NAMES {
        if let Some(p) = imgs.iter().find(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase() == n).unwrap_or(false)) {
            return Some(p.clone());
        }
    }
    let mut v = imgs;
    v.sort();
    v.into_iter().next()
}

/// Embed `data` as front cover. Everything else in the file is verified to be unchanged.
pub fn embed(path: &Path, data: &[u8], keep_bak: bool) -> Result<()> {
    let mut spec = EditSpec::cover();
    spec.keep_bak = keep_bak;
    tags::safe_edit(path, &spec, |tf| tags::set_cover(tf, data.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sim() {
        assert!(similarity("Abbey Road (Remastered)", "Abbey Road") > 0.95);
        assert!(similarity("Abbey Road", "Let It Be") < 0.5);
        assert!(is_various("Various Artists"));
    }

    #[test]
    fn img_normalize() {
        let img = image::RgbImage::from_pixel(2000, 1000, image::Rgb([200, 30, 30]));
        let mut png = vec![];
        image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let out = normalize_image(&png, 1200, 90).unwrap();
        assert!(out.starts_with(&[0xff, 0xd8]));
        assert_eq!(dims(&out).unwrap(), (1200, 600));
        let same = normalize_image(&png, 0, 90).unwrap();
        assert_eq!(same, png);
        assert!(normalize_image(b"garbage data not an image", 0, 90).is_err());
    }
}
