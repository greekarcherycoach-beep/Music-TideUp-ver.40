//! Audio fingerprints (Chromaprint algorithm, pure Rust) and AcoustID lookups: identifies a recording from its sound,
//! independent of file names and tags.
use crate::audio;
use crate::covers;
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use rusty_chromaprint::{Configuration, FingerprintCompressor, Fingerprinter};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Compressed, URL-safe fingerprint of the first two minutes (what AcoustID expects) and the sample count.
pub fn fingerprint(path: &Path) -> Result<String> {
    let d = audio::decode_file(path, Some(120.0), None)?;
    if d.data.len() < d.sample_rate as usize * d.channels * 5 {
        bail!("πολύ μικρό αρχείο για αναγνώριση");
    }
    let samples: Vec<i16> = d.data.iter().map(|&v| (v.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
    let cfg = Configuration::preset_test2();
    let mut fp = Fingerprinter::new(&cfg);
    fp.start(d.sample_rate, d.channels as u32).map_err(|e| anyhow!("fingerprint: {e:?}"))?;
    for chunk in samples.chunks(1 << 16) {
        fp.consume(chunk);
    }
    fp.finish();
    let raw = fp.fingerprint();
    if raw.is_empty() {
        bail!("δεν βγήκε fingerprint");
    }
    let bytes = FingerprintCompressor::from(&cfg).compress(raw);
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AcMatch {
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub score: f64,
}

/// Chooses the best recording from an AcoustID answer. `want_title` (the current title tag) helps to pick the right
/// recording when AcoustID knows several for the same sound (remixes, edits).
pub fn pick(j: &serde_json::Value, want_title: &str, min_score: f64) -> Option<AcMatch> {
    let mut results: Vec<&serde_json::Value> = j["results"].as_array()?.iter().collect();
    results.sort_by(|a, b| b["score"].as_f64().unwrap_or(0.0).partial_cmp(&a["score"].as_f64().unwrap_or(0.0)).unwrap());
    let best = results.first()?;
    let score = best["score"].as_f64()?;
    if score < min_score {
        return None;
    }
    let mut cands: Vec<AcMatch> = vec![];
    for r in best["recordings"].as_array()? {
        let title = r["title"].as_str().unwrap_or("").trim().to_string();
        let artists: Vec<String> = r["artists"].as_array().map(|a| a.iter().map(|x| format!("{}{}", x["name"].as_str().unwrap_or(""), x["joinphrase"].as_str().unwrap_or(""))).collect()).unwrap_or_default();
        let artist = artists.concat().trim().to_string();
        if title.is_empty() || artist.is_empty() {
            continue;
        }
        let album = r["releasegroups"].as_array().and_then(|g| g.iter().find(|x| x["type"].as_str() == Some("Album")).or_else(|| g.first())).and_then(|x| x["title"].as_str()).map(|s| s.to_string());
        cands.push(AcMatch { artist, title, album, score });
    }
    if want_title.trim().is_empty() {
        // no title to compare with: accept only when every candidate names the same artist
        let first = cands.first()?.clone();
        if cands.iter().all(|c| covers::similarity(&c.artist, &first.artist) >= 0.9) {
            return Some(first);
        }
        return None;
    }
    cands.into_iter().map(|c| (covers::similarity(want_title, &c.title), c)).filter(|(s, _)| *s >= 0.7).max_by(|a, b| a.0.partial_cmp(&b.0).unwrap()).map(|(_, c)| c)
}

pub fn lookup(key: &str, fp: &str, duration: f64) -> Result<serde_json::Value> {
    covers::throttle("api.acoustid.org", 400);
    let dur = format!("{}", duration.round() as u64);
    let resp = ureq::post("https://api.acoustid.org/v2/lookup")
        .set("User-Agent", covers::UA)
        .timeout(std::time::Duration::from_secs(30))
        .send_form(&[("client", key), ("meta", "recordings releasegroups"), ("duration", &dur), ("fingerprint", fp), ("format", "json")])
        .map_err(|e| anyhow!("AcoustID: {e}"))?;
    let v: serde_json::Value = resp.into_json()?;
    if v["status"].as_str() != Some("ok") {
        bail!("AcoustID: {}", v["error"]["message"].as_str().unwrap_or("άγνωστο σφάλμα"));
    }
    Ok(v)
}

/// Fingerprints the file and asks AcoustID (answers are cached per file, so repeated runs are free).
pub fn identify(path: &Path, key: &str, duration: f64, want_title: &str) -> Result<Option<AcMatch>> {
    let stamp = crate::db::stamp(path);
    let ck = "acoustid-1";
    let raw = match stamp.and_then(|(sz, mt)| crate::db::kv_get(ck, path, sz, mt)).and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok()) {
        Some(v) => v,
        None => {
            if key.trim().is_empty() {
                bail!("λείπει το AcoustID API key (Ρυθμίσεις)");
            }
            let fp = fingerprint(path)?;
            let v = lookup(key.trim(), &fp, duration)?;
            if let (Some((sz, mt)), Ok(j)) = (stamp, serde_json::to_string(&v)) {
                crate::db::kv_put(ck, path, sz, mt, &j);
            }
            v
        }
    };
    Ok(pick(&raw, want_title, 0.85))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_matching_recording() {
        let j = json!({"results":[{"score":0.97,"recordings":[
            {"title":"Ball of Fire (Remix)","artists":[{"name":"Remixer"}]},
            {"title":"Ball of Fire","artists":[{"name":"Dennis Alcapone","joinphrase":" & "},{"name":"Friend"}],"releasegroups":[{"title":"Studio One","type":"Album"}]}]}]});
        let m = pick(&j, "Ball of Fire", 0.85).unwrap();
        assert_eq!(m.artist, "Dennis Alcapone & Friend");
        assert_eq!(m.album.as_deref(), Some("Studio One"));
        assert!(pick(&j, "Ball of Fire", 0.99).is_none());
        // no title tag + disagreeing artists → no guess
        assert!(pick(&j, "", 0.85).is_none());
    }

    #[test]
    fn fingerprint_of_tone_is_stable() {
        let dir = std::env::temp_dir().join(format!("tideup-fp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        {
            let sr = 44100u32;
            let n = sr as usize * 12;
            let mut data = Vec::with_capacity(n * 4);
            for i in 0..n {
                let t = i as f32 / sr as f32;
                let v = ((t * 440.0 * std::f32::consts::TAU).sin() * 0.4 + (t * 997.0 * t.sqrt() * std::f32::consts::TAU).sin() * 0.3) * 32000.0;
                let b = (v as i16).to_le_bytes();
                data.extend([b[0], b[1], b[0], b[1]]);
            }
            let mut f = Vec::new();
            f.extend(b"RIFF");
            f.extend((36 + data.len() as u32).to_le_bytes());
            f.extend(b"WAVEfmt ");
            f.extend(16u32.to_le_bytes());
            f.extend(1u16.to_le_bytes());
            f.extend(2u16.to_le_bytes());
            f.extend(sr.to_le_bytes());
            f.extend((sr * 4).to_le_bytes());
            f.extend(4u16.to_le_bytes());
            f.extend(16u16.to_le_bytes());
            f.extend(b"data");
            f.extend((data.len() as u32).to_le_bytes());
            f.extend(data);
            std::fs::write(&p, f).unwrap();
        }
        let a = fingerprint(&p).unwrap();
        let b = fingerprint(&p).unwrap();
        assert_eq!(a, b);
        assert!(a.len() > 20);
        std::fs::remove_dir_all(&dir).ok();
    }
}
