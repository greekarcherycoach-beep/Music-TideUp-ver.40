//! OpenKeyScan: log-CQT + KeyNet CNN (port of okscan/dsp.py, MIT).
use super::dsp::{self, Fft};
use anyhow::{anyhow, Result};
use std::path::Path;
use std::sync::Mutex;

pub const SR: usize = 44100;
const HOP: usize = 8820;
const FMIN: f64 = 65.0;
const BINS: usize = 105;
const BPO: usize = 24;
const MAXS: usize = 600;

pub const NAMES: [&str; 24] = [
    "Ab minor", "Eb minor", "Bb minor", "F minor", "C minor", "G minor", "D minor", "A minor", "E minor", "B minor", "F# minor", "C# minor", "B major", "F# major", "Db major", "Ab major", "Eb major", "Bb major", "F major", "C major", "G major", "D major", "A major", "E major",
];

pub fn pitch_class(n: &str) -> usize {
    match n {
        "C" => 0,
        "C#" | "Db" => 1,
        "D" => 2,
        "D#" | "Eb" => 3,
        "E" => 4,
        "F" => 5,
        "F#" | "Gb" => 6,
        "G" => 7,
        "G#" | "Ab" => 8,
        "A" => 9,
        "A#" | "Bb" => 10,
        _ => 11,
    }
}

struct Band {
    idx: Vec<Vec<u32>>,
    re: Vec<Vec<f32>>,
    im: Vec<Vec<f32>>,
}

struct Oct {
    nfft: usize,
    hop: usize,
    b: Band,
    down: bool,
}

struct Plan {
    oct: Vec<Oct>,
    norm: Vec<f64>,
}

fn plan() -> Plan {
    let nb = BINS;
    let n_oct = (nb as f64 / BPO as f64).ceil() as usize;
    let n_filt = BPO.min(nb);
    let mut freqs: Vec<f64> = vec![];
    for o in 0..n_oct {
        for k in 0..BPO {
            freqs.push(2f64.powi(o as i32) * 2f64.powf(k as f64 / BPO as f64));
        }
    }
    freqs.truncate(nb);
    for f in freqs.iter_mut() {
        *f *= FMIN;
    }
    let lf: Vec<f64> = freqs.iter().map(|f| f.log2()).collect();
    let mut bp = vec![0.0f64; nb];
    bp[0] = 1.0 / (lf[1] - lf[0]);
    bp[nb - 1] = 1.0 / (lf[nb - 1] - lf[nb - 2]);
    for i in 1..nb - 1 {
        bp[i] = 2.0 / (lf[i + 1] - lf[i - 1]);
    }
    let alpha: Vec<f64> = bp.iter().map(|b| (2f64.powf(2.0 / b) - 1.0) / (2f64.powf(2.0 / b) + 1.0)).collect();
    let mut oct = vec![];
    let (mut my_sr, mut my_hop) = (SR as f64, HOP);
    for i in 0..n_oct {
        let hi = if i == 0 { nb } else { nb - n_filt * i };
        let lo = nb.saturating_sub(n_filt * (i + 1));
        let lens: Vec<f64> = (lo..hi).map(|j| my_sr / (alpha[j] * freqs[j])).collect();
        let maxlen = lens.iter().cloned().fold(0.0, f64::max);
        let nfft = 2usize.pow(maxlen.log2().ceil() as u32);
        let half = nfft / 2;
        let fft = Fft::new(nfft);
        let mut b = Band { idx: vec![], re: vec![], im: vec![] };
        for q in 0..lens.len() {
            let ilen = lens[q];
            let f = freqs[lo + q];
            let st = (-ilen / 2.0).floor() as i64;
            let lt = (ilen / 2.0).floor() as i64 - st;
            let mut re = vec![0.0f64; nfft];
            let mut im = vec![0.0f64; nfft];
            let lp = ((nfft as i64 - lt) / 2) as usize;
            let mut l1 = 0.0;
            for j in 0..lt {
                let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * j as f64 / lt as f64).cos();
                let t = (st + j) as f64 * 2.0 * std::f64::consts::PI * f / my_sr;
                re[lp + j as usize] = t.cos() * w;
                im[lp + j as usize] = t.sin() * w;
                l1 += w;
            }
            let sc = lens[q] / nfft as f64 / l1;
            for j in lp..lp + lt as usize {
                re[j] *= sc;
                im[j] *= sc;
            }
            fft.process(&mut re, &mut im);
            let mag: Vec<f64> = (0..=half).map(|k| re[k].hypot(im[k])).collect();
            let tot: f64 = mag.iter().sum();
            let mut srt = mag.clone();
            srt.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let (mut cum, mut th) = (0.0, srt[0]);
            for k in 0..srt.len() {
                cum += srt[k] / tot;
                if !(cum < 0.01) {
                    th = srt[k];
                    break;
                }
            }
            let g = (SR as f64 / my_sr).sqrt();
            let (mut ix, mut rr, mut ii) = (vec![], vec![], vec![]);
            for k in 0..=half {
                if mag[k] >= th {
                    ix.push(k as u32);
                    rr.push((re[k] * g) as f32);
                    ii.push((im[k] * g) as f32);
                }
            }
            b.idx.push(ix);
            b.re.push(rr);
            b.im.push(ii);
        }
        let down = my_hop % 2 == 0 && i + 1 < n_oct;
        oct.push(Oct { nfft, hop: my_hop, b, down });
        if down {
            my_hop /= 2;
            my_sr /= 2.0;
        }
    }
    let norm = freqs.iter().enumerate().map(|(i, f)| (SR as f64 / (alpha[i] * f)).sqrt()).collect();
    Plan { oct, norm }
}

struct Resp {
    r: Vec<f32>,
    i: Vec<f32>,
    nf: usize,
    nb: usize,
}

fn octave(y: &[f32], o: &Oct) -> Resp {
    let (nfft, hop) = (o.nfft, o.hop);
    let half = nfft >> 1;
    let nf = 1 + y.len() / hop;
    let nb = o.b.idx.len();
    let mut rr = vec![0.0f32; nb * nf];
    let mut ii = vec![0.0f32; nb * nf];
    let fft = Fft::new(nfft);
    let (mut re, mut im) = (vec![0.0f64; nfft], vec![0.0f64; nfft]);
    for t in 0..nf {
        let s0 = t as i64 * hop as i64 - half as i64;
        for i in 0..nfft {
            let p = s0 + i as i64;
            re[i] = if p >= 0 && (p as usize) < y.len() { y[p as usize] as f64 } else { 0.0 };
            im[i] = 0.0;
        }
        fft.process(&mut re, &mut im);
        for f in 0..nb {
            let (ix, br, bi) = (&o.b.idx[f], &o.b.re[f], &o.b.im[f]);
            let (mut sr, mut si) = (0.0f64, 0.0f64);
            for q in 0..ix.len() {
                let k = ix[q] as usize;
                sr += br[q] as f64 * re[k] - bi[q] as f64 * im[k];
                si += br[q] as f64 * im[k] + bi[q] as f64 * re[k];
            }
            rr[f * nf + t] = sr as f32;
            ii[f * nf + t] = si as f32;
        }
    }
    Resp { r: rr, i: ii, nf, nb }
}

/// log1p(|CQT|), shape [BINS, T] row-major, last 2 frames dropped.
pub fn spec(y: &[f32]) -> (Vec<f32>, usize) {
    let p = plan();
    let mut resp = vec![];
    let mut yy: Vec<f32> = y.to_vec();
    for o in &p.oct {
        resp.push(octave(&yy, o));
        if o.down {
            yy = dsp::half(&yy, std::f64::consts::SQRT_2);
        }
    }
    let mc = resp.iter().map(|r| r.nf).min().unwrap();
    let t_n = mc - 2;
    let mut out = vec![0.0f32; BINS * t_n];
    let mut end = BINS;
    for r in &resp {
        let n = r.nb;
        let take = n.min(end);
        let r0 = n - take;
        let o0 = end - take;
        for f in 0..take {
            let k = o0 + f;
            for t in 0..t_n {
                let a = r.r[(r0 + f) * r.nf + t] as f64;
                let b = r.i[(r0 + f) * r.nf + t] as f64;
                out[k * t_n + t] = (a.hypot(b) / p.norm[k]).ln_1p() as f32;
            }
        }
        end -= n;
    }
    (out, t_n)
}

pub struct KeyNet {
    session: super::Pool,
}

pub struct KeyResult {
    pub cls: usize,
    pub conf: f64,
}

impl KeyNet {
    pub fn load(model: &Path, threads: usize, sessions: usize) -> Result<Self> {
        Ok(KeyNet { session: super::Pool::build(model, threads, sessions, "KeyNet")? })
    }

    /// `y`: mono 44.1 kHz, peak-normalised to 0.95.
    pub fn key(&self, y: &[f32]) -> Result<KeyResult> {
        if y.len() < SR * 3 {
            return Err(anyhow!("πολύ σύντομο αρχείο"));
        }
        let st = (y.len().saturating_sub(MAXS * SR)) / 2;
        let end = (st + MAXS * SR).min(y.len());
        let (data, t) = spec(&y[st..end]);
        let e = |e: String| anyhow!("KeyNet: {e}");
        let input = ort::value::Tensor::from_array((vec![1i64, 1, BINS as i64, t as i64], data)).map_err(|x| e(x.to_string()))?;
        let p = self.session.with(|s| -> Result<Vec<f64>> {
            let outs = s.run(ort::inputs!["spec" => input]).map_err(|x| e(x.to_string()))?;
            let (_, lg) = outs["logits"].try_extract_tensor::<f32>().map_err(|x| e(x.to_string()))?;
            Ok(dsp::softmax(lg))
        })?;
        let (ci, conf) = p.iter().enumerate().fold((0, 0.0), |a, (i, v)| if *v > a.1 { (i, *v) } else { a });
        Ok(KeyResult { cls: ci, conf })
    }
}

/// (standard short name like "Abm"/"C", camelot like "1A", open key like "6m", pitch class, minor)
pub fn names(cls: usize) -> (String, String, String, usize, bool) {
    let n = NAMES[cls];
    let (tonic, mode) = n.split_once(' ').unwrap();
    let minor = mode == "minor";
    let std = format!("{}{}", tonic, if minor { "m" } else { "" });
    let c: usize = cls % 12 + 1;
    let cam = format!("{}{}", c, if cls < 12 { "A" } else { "B" });
    // Open Key = Camelot rotated (8B = 1d, 8A = 1m)
    let ok_n = (c + 4) % 12 + 1;
    let ok = format!("{}{}", ok_n, if minor { "m" } else { "d" });
    (std, cam, ok, pitch_class(tonic), minor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_shape() {
        let y: Vec<f32> = (0..SR * 12).map(|i| (2.0 * std::f32::consts::PI * 220.0 * i as f32 / SR as f32).sin() * 0.9).collect();
        let (d, t) = spec(&y);
        assert_eq!(d.len(), BINS * t);
        assert!(t >= 55 && t <= 62, "t={t}");
        assert!(d.iter().all(|v| v.is_finite() && *v >= 0.0));
        let mid = t / 2;
        let (mut bi, mut bv) = (0, 0.0);
        for k in 0..BINS {
            if d[k * t + mid] > bv {
                bv = d[k * t + mid];
                bi = k;
            }
        }
        assert!((38..=46).contains(&bi), "peak bin {bi}");
    }

    #[test]
    fn name_mapping() {
        let (s, cam, ok, pc, minor) = names(7);
        assert_eq!((s.as_str(), cam.as_str(), ok.as_str(), pc, minor), ("Am", "8A", "1m", 9, true));
        let (s, cam, _, _, _) = names(19);
        assert_eq!((s.as_str(), cam.as_str()), ("C", "8B"));
    }
}
