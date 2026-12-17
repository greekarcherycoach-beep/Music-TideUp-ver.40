//! MAEST genre classifier (Discogs-EffNet style labels "Genre---Style"): mel features + ONNX model.
use super::dsp::{hann_periodic, softmax, Fft};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

pub const SR: usize = 16000;
const NFFT: usize = 512;
const HOP: usize = 256;
const MELS: usize = 96;
pub const MAX_LEN: usize = 1876;
const MEAN: f64 = 2.06755686098554;
const STD: f64 = 1.268292820667291;
pub const WIN: usize = 30 * SR;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Top {
    pub label: String,
    pub score: f32,
}

fn hz2mel(f: f64) -> f64 {
    if f < 1000.0 {
        3.0 * f / 200.0
    } else {
        15.0 + (f / 1000.0).ln() * (27.0 / 6.4f64.ln())
    }
}
fn mel2hz(m: f64) -> f64 {
    if m < 15.0 {
        200.0 * m / 3.0
    } else {
        1000.0 * ((6.4f64.ln() / 27.0) * (m - 15.0)).exp()
    }
}

static FB: LazyLock<Vec<Vec<f64>>> = LazyLock::new(|| {
    let nb = NFFT / 2 + 1;
    let (m0, m1) = (hz2mel(0.0), hz2mel(SR as f64 / 2.0));
    let ff: Vec<f64> = (0..MELS + 2).map(|i| mel2hz(m0 + (m1 - m0) * i as f64 / (MELS + 1) as f64)).collect();
    let mut fb = vec![vec![0.0f64; nb]; MELS];
    for m in 0..MELS {
        let enorm = 2.0 / (ff[m + 2] - ff[m]);
        for k in 0..nb {
            let f = k as f64 * (SR as f64 / 2.0) / (nb - 1) as f64;
            let down = -(ff[m] - f) / (ff[m + 1] - ff[m]);
            let up = (ff[m + 2] - f) / (ff[m + 2] - ff[m + 1]);
            fb[m][k] = down.min(up).max(0.0) * enorm;
        }
    }
    fb
});

/// Features for one 30 s window: [MAX_LEN, MELS] row-major.
pub fn features(audio: &[f32]) -> Vec<f32> {
    let half = NFFT / 2;
    let nb = half + 1;
    let n_frames = 1 + audio.len() / HOP;
    let used = n_frames.min(MAX_LEN);
    let pad_val = ((0.0 - MEAN) / (STD * 2.0)) as f32;
    let mut out = vec![pad_val; MAX_LEN * MELS];
    let hann = hann_periodic(NFFT);
    let fft = Fft::new(NFFT);
    let (mut re, mut im) = (vec![0.0f64; NFFT], vec![0.0f64; NFFT]);
    let mut pw = vec![0.0f64; nb];
    for t in 0..used {
        let start = t as i64 * HOP as i64 - half as i64;
        for i in 0..NFFT {
            let idx = start + i as i64;
            re[i] = if idx >= 0 && (idx as usize) < audio.len() { audio[idx as usize] as f64 } else { 0.0 } * hann[i];
            im[i] = 0.0;
        }
        fft.process(&mut re, &mut im);
        for k in 0..nb {
            pw[k] = re[k] * re[k] + im[k] * im[k];
        }
        for m in 0..MELS {
            let f = &FB[m];
            let mut s = 0.0;
            for k in 0..nb {
                s += f[k] * pw[k];
            }
            let s = s.max(1e-30);
            out[t * MELS + m] = (((1.0 + s * 10000.0).log10() - MEAN) / (STD * 2.0)) as f32;
        }
    }
    out
}

/// Windows to classify (1 = middle, 3 = 20/50/80 %).
pub fn segments(a: &[f32], n: usize) -> Vec<&[f32]> {
    if a.len() <= WIN {
        return vec![a];
    }
    let fr: &[f64] = if n <= 1 { &[0.5] } else { &[0.2, 0.5, 0.8] };
    fr.iter()
        .map(|f| {
            let s = (f * a.len() as f64 - WIN as f64 / 2.0).max(0.0).min((a.len() - WIN) as f64).floor() as usize;
            &a[s..s + WIN]
        })
        .collect()
}

pub struct Maest {
    session: super::Pool,
    pub labels: Vec<String>,
}

impl Maest {
    pub fn load(model: &Path, config: &Path, threads: usize, sessions: usize) -> Result<Self> {
        let session = super::Pool::build(model, threads, sessions, "MAEST")?;
        let cfg: serde_json::Value = serde_json::from_slice(&std::fs::read(config)?)?;
        let id2 = cfg.get("id2label").and_then(|v| v.as_object()).ok_or_else(|| anyhow!("config.json χωρίς id2label"))?;
        let mut labels = vec![String::new(); id2.len()];
        for (k, v) in id2 {
            if let (Ok(i), Some(s)) = (k.parse::<usize>(), v.as_str()) {
                if i < labels.len() {
                    labels[i] = s.to_string();
                }
            }
        }
        Ok(Maest { session, labels })
    }

    /// Averaged class probabilities over the segments, top `k`.
    pub fn classify(&self, audio16k: &[f32], n_windows: usize, k: usize) -> Result<Vec<Top>> {
        let segs = segments(audio16k, n_windows);
        let mut acc: HashMap<usize, f64> = HashMap::new();
        for s in &segs {
            let feats = features(s);
            let p = self.run(feats)?;
            for (i, v) in p.iter().enumerate() {
                *acc.entry(i).or_default() += v / segs.len() as f64;
            }
        }
        let mut v: Vec<(usize, f64)> = acc.into_iter().collect();
        v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        Ok(v.into_iter().take(k).map(|(i, s)| Top { label: self.labels.get(i).cloned().unwrap_or_else(|| i.to_string()), score: s as f32 }).collect())
    }

    fn run(&self, feats: Vec<f32>) -> Result<Vec<f64>> {
        let e = |e: String| anyhow!("MAEST: {e}");
        let input = ort::value::Tensor::from_array((vec![1i64, MAX_LEN as i64, MELS as i64], feats)).map_err(|x| e(x.to_string()))?;
        self.session.with(|sess| -> Result<Vec<f64>> {
            let outs = sess.run(ort::inputs!["input_values" => input]).map_err(|x| e(x.to_string()))?;
            let (_, logits) = outs["logits"].try_extract_tensor::<f32>().map_err(|x| e(x.to_string()))?;
            Ok(softmax(logits))
        })
    }
}

/// Port of `buildTag`: genre / style / "genre - style" strings from the top list.
pub fn build_tag(top: &[Top], n: usize, thr: f32, fmt: TagFormat) -> Vec<String> {
    let mut picks: Vec<String> = vec![];
    for t in top {
        if picks.len() >= n {
            break;
        }
        if !picks.is_empty() && t.score < thr {
            break;
        }
        let (g, s) = match t.label.split_once("---") {
            Some((g, s)) => (g.to_string(), Some(s.to_string())),
            None => (t.label.clone(), None),
        };
        let v = match fmt {
            TagFormat::Genre => g,
            TagFormat::Style => s.unwrap_or(g),
            TagFormat::Both => match s {
                Some(s) => format!("{g} - {s}"),
                None => g,
            },
        };
        if !picks.contains(&v) {
            picks.push(v);
        }
    }
    picks
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum TagFormat {
    Style,
    Genre,
    Both,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_shape_and_range() {
        let a: Vec<f32> = (0..SR * 3).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / SR as f32).sin() * 0.5).collect();
        let f = features(&a);
        assert_eq!(f.len(), MAX_LEN * MELS);
        assert!(f.iter().all(|v| v.is_finite()));
        let pad = ((0.0 - MEAN) / (STD * 2.0)) as f32;
        assert!((f[MELS * 10 + 14] - pad).abs() > 0.1);
        assert!((f[(MAX_LEN - 1) * MELS] - pad).abs() < 1e-6);
    }

    #[test]
    fn segments_and_tags() {
        let a = vec![0.0f32; WIN * 2];
        assert_eq!(segments(&a, 3).len(), 3);
        assert_eq!(segments(&a, 1).len(), 1);
        assert_eq!(segments(&a[..1000], 3).len(), 1);
        let top = vec![Top { label: "Electronic---House".into(), score: 0.5 }, Top { label: "Electronic---Techno".into(), score: 0.3 }, Top { label: "Rock---Punk".into(), score: 0.05 }];
        assert_eq!(build_tag(&top, 3, 0.1, TagFormat::Style), vec!["House", "Techno"]);
        assert_eq!(build_tag(&top, 2, 0.0, TagFormat::Genre), vec!["Electronic", "Rock"]);
        assert_eq!(build_tag(&top, 1, 0.0, TagFormat::Both), vec!["Electronic - House"]);
    }
}
