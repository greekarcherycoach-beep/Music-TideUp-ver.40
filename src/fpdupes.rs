//! Duplicate detection by SOUND: Chromaprint fingerprints (the algorithm behind AcoustID) are computed locally and
//! compared locally, so the same recording is found whatever its file name, tags, bit rate or format (MP3 vs FLAC ...).
//! No internet and no AcoustID quota are needed: that matters for tens of thousands of files.
use crate::audio;
use crate::db;
use crate::dupes::Progress;
use crate::model::Track;
use crate::util::Cancel;
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use rayon::prelude::*;
use rusty_chromaprint::{match_fingerprints, Configuration, Fingerprinter};
use std::sync::Arc;

/// Seconds of audio that are fingerprinted (from the start of the file).
pub const SECS: f64 = 90.0;
const KIND: &str = "fpraw1";

fn cfg() -> Configuration {
    Configuration::preset_test2()
}

/// Raw fingerprint (one u32 per ~0.124 s) of the first `SECS` seconds.
pub fn raw_fingerprint(path: &std::path::Path) -> Result<Vec<u32>> {
    let d = audio::decode_file(path, Some(SECS), None)?;
    if d.data.len() < d.sample_rate as usize * d.channels * 5 {
        bail!("πολύ μικρό αρχείο");
    }
    let samples: Vec<i16> = d.data.iter().map(|&v| (v.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
    let c = cfg();
    let mut fp = Fingerprinter::new(&c);
    fp.start(d.sample_rate, d.channels as u32).map_err(|e| anyhow!("fingerprint: {e:?}"))?;
    for chunk in samples.chunks(1 << 16) {
        fp.consume(chunk);
    }
    fp.finish();
    let raw = fp.fingerprint().to_vec();
    if raw.len() < 20 {
        bail!("δεν βγήκε fingerprint");
    }
    Ok(raw)
}

fn encode(v: &[u32]) -> String {
    let mut b = Vec::with_capacity(v.len() * 4);
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD_NO_PAD.encode(b)
}

fn decode(s: &str) -> Option<Vec<u32>> {
    let b = base64::engine::general_purpose::STANDARD_NO_PAD.decode(s).ok()?;
    if b.len() % 4 != 0 || b.is_empty() {
        return None;
    }
    Some(b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

/// From the cache (keyed by path + size + mtime, like the analysis cache) or computed and stored.
pub fn fingerprint_cached(t: &Track) -> Result<Vec<u32>> {
    if let Some(s) = db::kv_get(KIND, &t.path, t.size, t.mtime) {
        if let Some(v) = decode(&s) {
            return Ok(v);
        }
    }
    let v = raw_fingerprint(&t.path)?;
    db::kv_put(KIND, &t.path, t.size, t.mtime, &encode(&v));
    Ok(v)
}

/// Do two fingerprints describe the same recording? At least `min_cover` of the shorter one must match well.
pub fn same_sound(a: &[u32], b: &[u32], min_cover: f32) -> bool {
    let c = cfg();
    let segs = match match_fingerprints(a, b, &c) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let good: f32 = segs.iter().filter(|s| s.score < 8.0).map(|s| s.duration(&c)).sum();
    let len = a.len().min(b.len()) as f32 * c.item_duration_in_seconds();
    len > 0.0 && good >= min_cover * len
}

/// Pairs of indices (into `items`) that contain the same recording. Candidates are files whose durations differ by at
/// most `tol` seconds, so a radio edit is never confused with an extended mix.
pub fn find_pairs(items: &[&Track], tol: f64, min_cover: f32, threads_hint: usize, cancel: &Cancel, prog: &Arc<Progress>) -> Result<Vec<(usize, usize)>> {
    let _ = threads_hint;
    let usable: Vec<usize> = (0..items.len()).filter(|&i| items[i].duration >= 10.0).collect();
    prog.set_pub("Δακτυλικά αποτυπώματα ήχου", usable.len());
    let fps: Vec<(usize, Option<Vec<u32>>)> = usable
        .par_iter()
        .map(|&i| {
            crate::jobs::wait();
            if cancel.is_cancelled() {
                return (i, None);
            }
            let r = fingerprint_cached(items[i]);
            if let Err(e) = &r {
                crate::diag::log("δακτυλικό-σφάλμα", &format!("{} · {e:#}", items[i].path.display()));
            }
            prog.tick_pub();
            (i, r.ok())
        })
        .collect();
    if cancel.is_cancelled() {
        return Err(anyhow!("cancelled"));
    }
    let mut order: Vec<(usize, Vec<u32>)> = fps.into_iter().filter_map(|(i, f)| f.map(|f| (i, f))).collect();
    order.sort_by(|a, b| items[a.0].duration.partial_cmp(&items[b.0].duration).unwrap());
    prog.set_pub("Σύγκριση ήχου", order.len());
    let edges: Vec<Vec<(usize, usize)>> = (0..order.len())
        .into_par_iter()
        .map(|a| {
            crate::jobs::wait();
            prog.tick_pub();
            let mut out = vec![];
            if cancel.is_cancelled() {
                return out;
            }
            let (ia, fa) = (&order[a].0, &order[a].1);
            for b in a + 1..order.len() {
                let (ib, fb) = (&order[b].0, &order[b].1);
                if items[*ib].duration - items[*ia].duration > tol {
                    break;
                }
                if same_sound(fa, fb, min_cover) {
                    out.push((*ia, *ib));
                }
            }
            out
        })
        .collect();
    if cancel.is_cancelled() {
        return Err(anyhow!("cancelled"));
    }
    Ok(edges.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn ff(args: &[&str]) {
        let o = Command::new("ffmpeg").args(["-y", "-loglevel", "error"]).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn codec_roundtrip() {
        let v = vec![1u32, 0xFFFF_FFFF, 12345, 0];
        assert_eq!(decode(&encode(&v)).unwrap(), v);
    }

    /// same music as 320k MP3 / 96k MP3 / FLAC / shifted start must match; different music must not
    #[test]
    fn same_song_in_other_encodings_matches_other_song_does_not() {
        let d = std::env::temp_dir().join(format!("tideup-fp-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // "music": a melody of changing notes with a beat
        let song = |seed: u32| {
            let (step, len) = if seed == 1 { (7, 1.5) } else { (5, 1.1) };
            let notes: Vec<String> = (0..32).map(|i| format!("{}", 220.0 * 2f64.powf((((i * i) % 7 * step + i / 3) % 12) as f64 / 12.0))).collect();
            let mut e = String::new();
            for (i, f) in notes.iter().enumerate() {
                if i > 0 {
                    e.push('+');
                }
                e.push_str(&format!("0.25*sin(2*PI*{f}*t)*between(t,{},{})", i as f64 * len, i as f64 * len + len - 0.1));
            }
            format!("aevalsrc='{e}+0.1*sin(2*PI*55*t)*lt(mod(t,0.5),0.1)':s=44100:d=36")
        };
        let a = d.join("a.flac");
        ff(&["-f", "lavfi", "-i", &song(1), a.to_str().unwrap()]);
        let a320 = d.join("a320.mp3");
        ff(&["-i", a.to_str().unwrap(), "-b:a", "320k", a320.to_str().unwrap()]);
        let a96 = d.join("a96.mp3");
        ff(&["-i", a.to_str().unwrap(), "-b:a", "96k", "-ac", "1", "-ar", "32000", a96.to_str().unwrap()]);
        let ashift = d.join("ashift.mp3");
        ff(&["-ss", "0.7", "-i", a.to_str().unwrap(), "-b:a", "192k", ashift.to_str().unwrap()]);
        let b = d.join("b.mp3");
        ff(&["-f", "lavfi", "-i", &song(4), "-b:a", "192k", b.to_str().unwrap()]);
        let f = |p: &std::path::Path| raw_fingerprint(p).unwrap();
        let (fa, f320, f96, fsh, fb) = (f(&a), f(&a320), f(&a96), f(&ashift), f(&b));
        assert!(same_sound(&fa, &f320, 0.8), "flac vs 320k");
        assert!(same_sound(&fa, &f96, 0.8), "flac vs 96k mono 32k");
        assert!(same_sound(&f320, &fsh, 0.7), "start shifted by 0.7 s");
        assert!(!same_sound(&fa, &fb, 0.8), "different melody");
        let _ = std::fs::remove_dir_all(&d);
    }
}
