//! DeepRhythm: HCQM + CNN tempo estimate with autocorrelation refinement (port of okscan/deeprhythm).
use super::dsp::{self, Fft};
use anyhow::{anyhow, Result};
use std::path::Path;
use std::sync::{LazyLock, Mutex};

pub const SR: usize = 22050;
const CLIP: usize = 176400;
const N: usize = 2048;
const HOP: usize = 512;
const NB: usize = 240;
const BANDS: usize = 8;
const MAXCLIPS: usize = 40;
const REFINE_S: usize = 240;

struct Band {
    s: usize,
    e: usize,
    w: f64,
}
struct Frame {
    i0: usize,
    i1: usize,
    re: Vec<Vec<f32>>,
    im: Vec<Vec<f32>>,
}
struct Harm {
    frames: Vec<Frame>,
    n_f: usize,
    scale: Vec<f64>,
}
struct Plan {
    bands: Vec<Band>,
    t: usize,
    harm: Vec<Harm>,
}

fn plan() -> Plan {
    let nbin = N / 2 + 1;
    let mut lb: Vec<i64> = (0..=BANDS).map(|i| (10f64.powf(i as f64 * (nbin as f64).log10() / BANDS as f64) - 1.0).round_ties_even() as i64).collect();
    lb.sort();
    lb.dedup();
    let bands = (0..BANDS)
        .map(|i| {
            let s = lb[i] as usize;
            let e = if i < BANDS - 1 { lb[i + 1] as usize } else { nbin };
            Band { s, e, w: 1.0 / (e - s) as f64 }
        })
        .collect();
    let t = 1 + CLIP / HOP;
    let hop = CLIP / HOP;
    let srq = (CLIP / (HOP * 8)) as f64;
    let mut harm = vec![];
    for h in [0.5f64, 1.0, 2.0, 3.0, 4.0, 5.0] {
        let fmin = 32.7 * h / 60.0;
        let fmax = srq / 2.0;
        let bpo = NB as f64 / (fmax / fmin).log2();
        let q = 1.0 / (2f64.powf(1.0 / bpo) - 1.0);
        let fr: Vec<f64> = (0..NB).map(|k| fmin * 2f64.powf(k as f64 / bpo)).collect();
        let ln: Vec<f64> = fr.iter().map(|f| (q * srq / f).ceil()).collect();
        let maxl = ln.iter().cloned().fold(0.0, f64::max).floor();
        let width = 2f64.powf(maxl.log2().ceil()) as i64;
        let pad = width / 2;
        let n_f = ((t as i64 + 2 * pad - width) / hop as i64 + 1) as usize;
        let mut frames = vec![];
        for f in 0..n_f {
            let start = f as i64 * hop as i64 - pad;
            let i0 = start.max(0) as usize;
            let i1 = ((start + width).min(t as i64)).max(i0 as i64) as usize;
            let (mut res, mut ims) = (vec![], vec![]);
            for k in 0..NB {
                let l = ln[k];
                let li = l.floor() as i64;
                let ks = (width as f64 / 2.0 - l / 2.0).ceil() as i64 - if (l as i64) % 2 == 1 { 1 } else { 0 };
                let lo = (-l / 2.0).floor();
                let mut r = vec![0.0f32; i1 - i0];
                let mut im = vec![0.0f32; i1 - i0];
                for tt in i0..i1 {
                    let j = tt as i64 - start - ks;
                    if j < 0 || j >= li {
                        continue;
                    }
                    let th = (j as f64 + lo) * 2.0 * std::f64::consts::PI * fr[k] / srq;
                    let a = 2.0 * (0.5 - 0.5 * (2.0 * std::f64::consts::PI * j as f64 / li as f64).cos()) / l;
                    r[tt - i0] = (a * th.cos()) as f32;
                    im[tt - i0] = (a * th.sin()) as f32;
                }
                res.push(r);
                ims.push(im);
            }
            frames.push(Frame { i0, i1, re: res, im: ims });
        }
        harm.push(Harm { frames, n_f, scale: ln.iter().map(|l| l.sqrt()).collect() });
    }
    Plan { bands, t, harm }
}

static PLAN: LazyLock<Plan> = LazyLock::new(plan);

fn bands_of(x: &[f32], p: &Plan) -> Vec<f32> {
    let l = x.len() as i64;
    let win = dsp::hann_periodic(N);
    let fft = Fft::new(N);
    let (mut re, mut im) = (vec![0.0f64; N], vec![0.0f64; N]);
    let mut out = vec![0.0f32; BANDS * p.t];
    for t in 0..p.t {
        for i in 0..N {
            let mut q = (t * HOP + i) as i64 - (N / 2) as i64;
            if q < 0 {
                q = -q;
            } else if q >= l {
                q = 2 * (l - 1) - q;
            }
            let q = q.clamp(0, l - 1) as usize;
            re[i] = x[q] as f64 * win[i];
            im[i] = 0.0;
        }
        fft.process(&mut re, &mut im);
        for (b, bd) in p.bands.iter().enumerate() {
            let mut acc = 0.0;
            for k in bd.s..bd.e {
                acc += re[k].hypot(im[k]);
            }
            out[b * p.t + t] = (acc * bd.w) as f32;
        }
    }
    out
}

/// Network input for a batch of clips: [B, 6, NB, BANDS] row-major.
fn hcqm(clips: &[&[f32]]) -> Vec<f32> {
    let p = &*PLAN;
    let t = p.t;
    let b = clips.len();
    let mut bands = vec![0.0f32; b * BANDS * t];
    for (i, c) in clips.iter().enumerate() {
        bands[i * BANDS * t..(i + 1) * BANDS * t].copy_from_slice(&bands_of(c, p));
    }
    let mut db: Vec<f32> = bands.iter().map(|v| 10.0 * v.max(1e-10).log10()).collect();
    let mx = db.iter().cloned().fold(f32::MIN, f32::max);
    let fl = mx - 80.0;
    for v in db.iter_mut() {
        if *v < fl {
            *v = fl;
        }
    }
    let rows = b * BANDS;
    let mut osf = vec![0.0f32; rows * t];
    for r in 0..rows {
        for tt in 3..t {
            osf[r * t + tt] = (db[r * t + tt - 2] - db[r * t + tt - 3]).max(0.0);
        }
    }
    let mut out = vec![0.0f32; b * 6 * NB * BANDS];
    for (hi, h) in p.harm.iter().enumerate() {
        for r in 0..rows {
            let (c, bd) = (r / BANDS, r % BANDS);
            for k in 0..NB {
                let mut tot = 0.0f64;
                for f in &h.frames {
                    let (mut sr, mut si) = (0.0f64, 0.0f64);
                    let (rr, ii) = (&f.re[k], &f.im[k]);
                    for tt in f.i0..f.i1 {
                        let v = osf[r * t + tt] as f64;
                        sr += v * rr[tt - f.i0] as f64;
                        si += v * ii[tt - f.i0] as f64;
                    }
                    tot += (sr * h.scale[k]).hypot(si * h.scale[k]);
                }
                let ff = bd * NB + k;
                out[((c * 6 + hi) * NB + (ff >> 3)) * BANDS + (ff & 7)] = (tot / h.n_f as f64) as f32;
            }
        }
    }
    out
}

fn mel_filters() -> &'static Vec<(Vec<usize>, Vec<f64>)> {
    static F: LazyLock<Vec<(Vec<usize>, Vec<f64>)>> = LazyLock::new(|| {
        let nm = 128;
        let fsp = 200.0 / 3.0;
        let mlh = 1000.0;
        let mlm = mlh / fsp;
        let ls = 6.4f64.ln() / 27.0;
        let h2m = |f: f64| if f >= mlh { mlm + (f / mlh).ln() / ls } else { f / fsp };
        let m2h = |m: f64| if m >= mlm { mlh * (ls * (m - mlm)).exp() } else { fsp * m };
        let m1 = h2m(SR as f64 / 2.0);
        let mf: Vec<f64> = (0..nm + 2).map(|i| m2h(m1 * i as f64 / (nm + 1) as f64)).collect();
        (0..nm)
            .map(|i| {
                let (mut ks, mut ws) = (vec![], vec![]);
                for k in 0..=1024usize {
                    let fk = k as f64 * SR as f64 / 2048.0;
                    let w = ((fk - mf[i]) / (mf[i + 1] - mf[i])).min((mf[i + 2] - fk) / (mf[i + 2] - mf[i + 1])).max(0.0) * 2.0 / (mf[i + 2] - mf[i]);
                    if w > 0.0 {
                        ks.push(k);
                        ws.push(w);
                    }
                }
                (ks, ws)
            })
            .collect()
    });
    &F
}

fn onset(y: &[f32]) -> Vec<f32> {
    let (n, h) = (2048usize, 128usize);
    let f = mel_filters();
    let t_n = 1 + y.len() / h;
    let win = dsp::hann_periodic(n);
    let fft = Fft::new(n);
    let (mut re, mut im) = (vec![0.0f64; n], vec![0.0f64; n]);
    let mut s = vec![0.0f32; 128 * t_n];
    let mut mx = f32::MIN;
    for t in 0..t_n {
        for i in 0..n {
            let p = (t * h + i) as i64 - (n / 2) as i64;
            re[i] = if p >= 0 && (p as usize) < y.len() { y[p as usize] as f64 * win[i] } else { 0.0 };
            im[i] = 0.0;
        }
        fft.process(&mut re, &mut im);
        for m in 0..128 {
            let (ks, ws) = &f[m];
            let mut a = 0.0;
            for q in 0..ks.len() {
                let k = ks[q];
                a += ws[q] * (re[k] * re[k] + im[k] * im[k]);
            }
            let v = (10.0 * a.max(1e-10).log10()) as f32;
            s[m * t_n + t] = v;
            if v > mx {
                mx = v;
            }
        }
    }
    let fl = mx - 80.0;
    let mut env = vec![0.0f32; t_n];
    for t in 9..t_n {
        let mut a = 0.0f32;
        for m in 0..128 {
            let p = s[m * t_n + t - 8].max(fl);
            let q = s[m * t_n + t - 9].max(fl);
            if p > q {
                a += p - q;
            }
        }
        env[t] = a / 128.0;
    }
    env
}

fn refine(env: &[f32], coarse: f64) -> f64 {
    let fps = SR as f64 / 128.0;
    let n = env.len();
    if n == 0 {
        return coarse;
    }
    let mean = env.iter().map(|v| *v as f64).sum::<f64>() / n as f64;
    let a0 = (coarse - 1.0).max(20.0);
    let nc = ((coarse + 2.0 - a0) / 0.01).ceil() as usize;
    let max_lag = (60.0 * fps / a0 * 16.0).ceil() as usize + 2;
    if max_lag >= n {
        return coarse;
    }
    let mut m = 1usize;
    while m < 2 * n {
        m <<= 1;
    }
    let fft = Fft::new(m);
    let (mut re, mut im) = (vec![0.0f64; m], vec![0.0f64; m]);
    for i in 0..n {
        re[i] = env[i] as f64 - mean;
    }
    fft.process(&mut re, &mut im);
    for i in 0..m {
        re[i] = re[i] * re[i] + im[i] * im[i];
        im[i] = 0.0;
    }
    fft.process(&mut re, &mut im);
    let (mut best, mut bc) = (f64::MIN, coarse);
    for c in 0..nc {
        let bpm = a0 + c as f64 * 0.01;
        let mut sc = 0.0;
        for b in 1..=16 {
            let x = 60.0 * fps / bpm * b as f64;
            let i = x.floor() as usize;
            let fr = x - i as f64;
            sc += (re[i] * (1.0 - fr) + re[i + 1] * fr) / m as f64;
        }
        if sc > best {
            best = sc;
            bc = bpm;
        }
    }
    bc
}

pub struct Tempo {
    pub bpm: f64,
    pub conf: f64,
    pub coarse: f64,
}

pub struct DeepRhythm {
    session: super::Pool,
}

impl DeepRhythm {
    pub fn load(model: &Path, threads: usize, sessions: usize) -> Result<Self> {
        Ok(DeepRhythm { session: super::Pool::build(model, threads, sessions, "DeepRhythm")? })
    }

    fn net(&self, y: &[f32]) -> Result<(f64, f64)> {
        let n = y.len() / CLIP;
        let idx: Vec<usize> = if n <= MAXCLIPS { (0..n).collect() } else { (0..MAXCLIPS).map(|i| ((i * (n - 1)) as f64 / (MAXCLIPS - 1) as f64).round() as usize).collect() };
        let mut probs = vec![0.0f64; 256];
        let e = |e: String| anyhow!("DeepRhythm: {e}");
        for chunk in idx.chunks(8) {
            let part: Vec<&[f32]> = chunk.iter().map(|&i| &y[i * CLIP..(i + 1) * CLIP]).collect();
            let data = hcqm(&part);
            let input = ort::value::Tensor::from_array((vec![part.len() as i64, 6, NB as i64, BANDS as i64], data)).map_err(|x| e(x.to_string()))?;
            let lg: Vec<f32> = self.session.with(|s| -> Result<Vec<f32>> {
                let outs = s.run(ort::inputs!["hcqm" => input]).map_err(|x| e(x.to_string()))?;
                let (_, lg) = outs["logits"].try_extract_tensor::<f32>().map_err(|x| e(x.to_string()))?;
                Ok(lg.to_vec())
            })?;
            if lg.len() < part.len() * 256 {
                return Err(anyhow!("απροσδόκητη έξοδος DeepRhythm"));
            }
            for c in 0..part.len() {
                let p = dsp::softmax(&lg[c * 256..(c + 1) * 256]);
                for k in 0..256 {
                    probs[k] += p[k] / idx.len() as f64;
                }
            }
        }
        let cls = (1..256).fold(0, |a, k| if probs[k] > probs[a] { k } else { a });
        Ok((30.0 + cls as f64, probs[cls]))
    }

    /// `y44`: mono 44.1 kHz.
    pub fn tempo(&self, y44: &[f32]) -> Result<Tempo> {
        let y22 = dsp::half(y44, 1.0);
        if y22.len() < CLIP {
            return Err(anyhow!("πολύ σύντομο για τέμπο (<8 s)"));
        }
        let (coarse, conf) = self.net(&y22)?;
        let st = y22.len().saturating_sub(REFINE_S * SR) / 2;
        let end = (st + REFINE_S * SR).min(y22.len());
        let bpm = refine(&onset(&y22[st..end]), coarse);
        Ok(Tempo { bpm: (bpm * 100.0).round() / 100.0, conf, coarse })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_and_hcqm_shapes() {
        let p = &*PLAN;
        assert_eq!(p.bands.len(), BANDS);
        assert!(p.bands.iter().all(|b| b.e > b.s));
        assert_eq!(p.harm.len(), 6);
        let clip: Vec<f32> = (0..CLIP).map(|i| ((i % 11025) < 400) as u8 as f32 * 0.8).collect();
        let d = hcqm(&[&clip]);
        assert_eq!(d.len(), 6 * NB * BANDS);
        assert!(d.iter().all(|v| v.is_finite()));
        assert!(d.iter().any(|v| *v > 0.0));
    }

    #[test]
    fn refine_finds_click_tempo() {
        let fps = SR as f64 / 128.0;
        let period = 60.0 * fps / 120.0;
        let n = (fps * 60.0) as usize;
        let env: Vec<f32> = (0..n).map(|i| if ((i as f64) % period) < 1.0 { 1.0 } else { 0.0 }).collect();
        let b = refine(&env, 121.0);
        assert!((b - 120.0).abs() < 0.6, "bpm {b}");
    }
}
