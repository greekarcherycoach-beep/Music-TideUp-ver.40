//! Audio health check: decoding errors, truncation, silence, clipping and the spectral cutoff that betrays
//! "fake" high-bitrate files (e.g. a 320 kbps MP3 that was made from a 128 kbps one, or a "lossless" file made from an MP3).
use crate::analysis::dsp::{hann_periodic, Fft};
use crate::audio;
use crate::model::Track;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AudioReport {
    pub decoded_secs: f64,
    pub damaged: bool,
    pub truncated: bool,
    pub peak: f32,
    pub clipped_pct: f32,
    pub silence_head: f32,
    pub silence_tail: f32,
    pub silent_pct: f32,
    /// highest frequency with real content (Hz); None when not measurable
    pub cutoff_hz: Option<f32>,
    /// roughly which MP3 bitrate class the cutoff corresponds to
    pub source_kbps: Option<u32>,
    pub fake: bool,
    pub issues: Vec<String>,
}

impl AudioReport {
    pub fn is_ok(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Typical LAME low-pass → bitrate class.
fn kbps_for_cutoff(hz: f32) -> u32 {
    match hz {
        h if h <= 16_300.0 => 128,
        h if h <= 17_300.0 => 160,
        h if h <= 18_400.0 => 192,
        h if h <= 19_600.0 => 256,
        _ => 320,
    }
}

/// Average power spectrum over evenly spread, non-silent windows → cutoff frequency.
pub fn spectral_cutoff(mono: &[f32], sr: u32) -> Option<f32> {
    const N: usize = 4096;
    if mono.len() < N * 8 || sr < 32_000 {
        return None;
    }
    let fft = Fft::new(N);
    let win = hann_periodic(N);
    let wins = 48usize;
    let span = mono.len() - N;
    let mut acc = vec![0f64; N / 2];
    let mut used = 0;
    for w in 0..wins {
        let start = span * w / (wins - 1);
        let seg = &mono[start..start + N];
        let rms = (seg.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / N as f64).sqrt();
        if rms < 0.003 {
            continue; // silence / fade
        }
        let mut re: Vec<f64> = seg.iter().zip(&win).map(|(v, w)| *v as f64 * w).collect();
        let mut im = vec![0f64; N];
        fft.process(&mut re, &mut im);
        for k in 0..N / 2 {
            acc[k] += re[k] * re[k] + im[k] * im[k];
        }
        used += 1;
    }
    if used < 4 {
        return None;
    }
    let db: Vec<f64> = acc.iter().map(|p| 10.0 * (p / used as f64 + 1e-12).log10()).collect();
    let hz = |k: usize| k as f64 * sr as f64 / N as f64;
    let bin = |f: f64| (f * N as f64 / sr as f64) as usize;
    let (a, b) = (bin(1000.0), bin(5000.0));
    let mid = db[a..b].iter().sum::<f64>() / (b - a) as f64;
    let thr = mid - 55.0;
    // smoothed scan from the top
    let sm = |k: usize| -> f64 {
        let lo = k.saturating_sub(4);
        let hi = (k + 5).min(N / 2);
        db[lo..hi].iter().sum::<f64>() / (hi - lo) as f64
    };
    let top = bin((sr as f64 / 2.0 * 0.995).min(22_500.0));
    (a..=top).rev().find(|&k| sm(k) > thr).map(|k| hz(k) as f32)
}

/// `check` with a persistent cache (key: path + size + mtime).
pub fn check_cached(path: &Path, t: &Track) -> Result<AudioReport> {
    let stamp = crate::db::stamp(path);
    if let Some((sz, mt)) = stamp {
        if let Some(r) = crate::db::kv_get("audio-1", path, sz, mt).and_then(|j| serde_json::from_str::<AudioReport>(&j).ok()) {
            return Ok(r);
        }
    }
    let r = check(path, t)?;
    if let (Some((sz, mt)), Ok(j)) = (stamp, serde_json::to_string(&r)) {
        crate::db::kv_put("audio-1", path, sz, mt, &j);
    }
    Ok(r)
}

pub fn check(path: &Path, t: &Track) -> Result<AudioReport> {
    let d = audio::decode_file(path, None, None)?;
    let mono = d.mono();
    let sr = d.sample_rate;
    let mut r = AudioReport { decoded_secs: d.duration(), damaged: d.damaged, ..Default::default() };
    // peak / clipping
    let mut clipped = 0usize;
    let mut run = 0;
    for v in &mono {
        let a = v.abs();
        r.peak = r.peak.max(a);
        if a >= 0.9995 {
            run += 1;
            if run >= 3 {
                clipped += 1;
            }
        } else {
            run = 0;
        }
    }
    r.clipped_pct = clipped as f32 * 100.0 / mono.len().max(1) as f32;
    // silence in 100 ms blocks (< -60 dBFS RMS)
    let blk = (sr as usize / 10).max(1);
    let levels: Vec<bool> = mono.chunks(blk).map(|c| ((c.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / c.len() as f64).sqrt()) < 0.001).collect();
    let n = levels.len().max(1);
    r.silent_pct = levels.iter().filter(|s| **s).count() as f32 * 100.0 / n as f32;
    r.silence_head = levels.iter().take_while(|s| **s).count() as f32 / 10.0;
    r.silence_tail = levels.iter().rev().take_while(|s| **s).count() as f32 / 10.0;
    // truncation: the header promises more than what could be decoded
    if t.duration > 5.0 && r.decoded_secs + 3.0 < t.duration && r.decoded_secs < t.duration * 0.97 {
        r.truncated = true;
    }
    r.cutoff_hz = spectral_cutoff(&mono, sr);
    if let Some(c) = r.cutoff_hz {
        r.source_kbps = Some(kbps_for_cutoff(c));
        let lossy_claim = matches!(t.ext.as_str(), "mp3") && t.bitrate >= 256;
        let lossless = matches!(t.ext.as_str(), "flac" | "wav" | "aiff" | "aif" | "wv" | "ape");
        if (lossy_claim && c < 17_500.0) || (lossless && c < 17_000.0) {
            r.fake = true;
        }
    }
    // verdict
    if r.damaged {
        r.issues.push("σφάλματα αποκωδικοποίησης (φθαρμένα frames)".into());
    }
    if r.truncated {
        r.issues.push(format!("κομμένο αρχείο: αποκωδικοποιήθηκαν {:.0}s από {:.0}s", r.decoded_secs, t.duration));
    }
    if r.silent_pct > 90.0 {
        r.issues.push("σχεδόν σιωπή σε όλο το αρχείο".into());
    } else {
        if r.silence_head > 8.0 {
            r.issues.push(format!("{:.0}s σιωπή στην αρχή", r.silence_head));
        }
        if r.silence_tail > 15.0 {
            r.issues.push(format!("{:.0}s σιωπή στο τέλος", r.silence_tail));
        }
    }
    if r.clipped_pct > 0.2 {
        r.issues.push(format!("clipping ({:.1}% των δειγμάτων)", r.clipped_pct));
    }
    if r.fake {
        let c = r.cutoff_hz.unwrap_or(0.0) / 1000.0;
        if t.ext == "mp3" {
            r.issues.push(format!("ύποπτο «ψεύτικο» {} kbps: το φάσμα κόβεται στα {:.1} kHz (σαν ~{} kbps)", t.bitrate, c, r.source_kbps.unwrap_or(128)));
        } else {
            r.issues.push(format!("ύποπτο lossless: το φάσμα κόβεται στα {:.1} kHz (προέρχεται πιθανώς από MP3 ~{} kbps)", c, r.source_kbps.unwrap_or(128)));
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_bank(max_hz: f64, sr: u32, secs: usize) -> Vec<f32> {
        let n = sr as usize * secs;
        let mut out = vec![0f32; n];
        let mut seed = 12345u64;
        let tones: Vec<(f64, f64)> = (0..300)
            .map(|i| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let ph = (seed >> 33) as f64 / (1u64 << 31) as f64 * std::f64::consts::TAU;
                (200.0 + (max_hz - 200.0) * i as f64 / 299.0, ph)
            })
            .collect();
        for (i, o) in out.iter_mut().enumerate() {
            let t = i as f64 / sr as f64;
            let s: f64 = tones.iter().map(|(f, p)| (std::f64::consts::TAU * f * t + p).sin()).sum();
            *o = (s / 300.0 * 3.0) as f32;
        }
        out
    }

    #[test]
    fn cutoff_is_detected() {
        let lo = tone_bank(16_000.0, 44_100, 6);
        let c = spectral_cutoff(&lo, 44_100).unwrap();
        assert!((15_000.0..17_000.0).contains(&c), "{c}");
        let hi = tone_bank(21_000.0, 44_100, 6);
        let c = spectral_cutoff(&hi, 44_100).unwrap();
        assert!(c > 20_000.0, "{c}");
    }

    #[test]
    fn classes() {
        assert_eq!(kbps_for_cutoff(16_000.0), 128);
        assert_eq!(kbps_for_cutoff(20_500.0), 320);
    }
}
