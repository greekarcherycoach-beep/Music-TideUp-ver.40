//! BPM / key / energy / danceability estimates (port of `SA.analyze`, input: mono 16 kHz).
use super::dsp::{clamp, Fft};
use serde::{Deserialize, Serialize};

pub const NOTE: [&str; 12] = ["C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B"];
const CAM: [u8; 12] = [8, 3, 10, 5, 12, 7, 2, 9, 4, 11, 6, 1];
const MAJ: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MIN: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Basic {
    pub bpm: f64,
    pub key: String,
    pub cam: String,
    pub root: usize,
    pub minor: bool,
    pub energy: u32,
    pub dance: u32,
    pub valence: u32,
    pub lufs: f64,
    pub peak: f64,
    pub dr: f64,
    pub cent: u32,
    pub bright: u32,
    pub conf: u32,
    pub dur: f64,
}

pub fn analyze(x: &[f32], sr: f64) -> Basic {
    const N: usize = 1024;
    const H: usize = 256;
    let n = x.len();
    let peak = x.iter().fold(0.0f32, |a, b| a.max(b.abs())) as f64;
    let win: Vec<f32> = (0..N).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / N as f64).cos()) as f32).collect();
    let bin = sr / N as f64;
    let mut pc = vec![-1i32; N / 2];
    let mut fr = vec![0.0f64; N / 2];
    for k in 1..N / 2 {
        let hz = k as f64 * bin;
        fr[k] = hz;
        if hz > 60.0 && hz < 2000.0 {
            pc[k] = (((12.0 * (hz / 440.0).log2() + 69.0).round() as i64 % 12 + 12) % 12) as i32;
        }
    }
    let fft = Fft::new(N);
    let (mut re, mut im) = (vec![0.0f64; N], vec![0.0f64; N]);
    let mut prev = vec![0.0f64; N / 2];
    let t_n = if n >= N { (n - N) / H } else { 0 };
    let mut flux = vec![0.0f64; t_n];
    let mut rms = vec![0.0f64; t_n];
    let mut chroma = [0.0f64; 12];
    let (mut cent, mut flux_sum, mut mag_sum) = (0.0f64, 0.0f64, 0.0f64);
    for t in 0..t_n {
        let o = t * H;
        let mut e = 0.0f64;
        for i in 0..N {
            let v = x[o + i] as f64;
            re[i] = v * win[i] as f64;
            im[i] = 0.0;
            e += v * v;
        }
        rms[t] = (e / N as f64).sqrt();
        fft.process(&mut re, &mut im);
        let (mut fx, mut ms, mut cn) = (0.0, 0.0, 0.0);
        for k in 1..N / 2 {
            let m = re[k].hypot(im[k]).sqrt();
            let d = m - prev[k];
            if d > 0.0 {
                fx += d;
            }
            prev[k] = m;
            ms += m;
            cn += m * fr[k];
            if pc[k] >= 0 {
                chroma[pc[k] as usize] += m * m;
            }
        }
        flux[t] = fx;
        flux_sum += fx;
        mag_sum += ms;
        cent += if ms > 0.0 { cn / ms } else { 0.0 };
    }
    let fps = sr / H as f64;
    // ---- BPM
    let mut env = vec![0.0f64; t_n];
    let w = fps.round() as usize;
    for i in 0..t_n {
        let (a0, a1) = (i.saturating_sub(w), (i + w).min(t_n));
        let (mut a, mut c) = (0.0, 0.0);
        for j in a0..a1 {
            a += flux[j];
            c += 1.0;
        }
        env[i] = (flux[i] - a / c).max(0.0);
    }
    let r0: f64 = env.iter().map(|v| v * v).sum();
    let lo = (fps * 60.0 / 200.0).floor() as usize;
    let hi = (fps * 60.0 / 60.0).ceil() as usize;
    let mut r = vec![0.0f64; hi + 3];
    for l in lo.saturating_sub(1)..=hi + 1 {
        let mut s = 0.0;
        for i in 0..t_n.saturating_sub(l) {
            s += env[i] * env[i + l];
        }
        r[l] = s;
    }
    let (mut best, mut bl, mut bs) = (0.0f64, lo.max(1), 0.0f64);
    for l in lo.max(1)..=hi {
        let bp = 60.0 * fps / l as f64;
        let w = (-0.5 * ((bp / 115.0).log2() / 1.0).powi(2)).exp();
        let v = r[l] * w;
        if v > best && r[l] >= r[l - 1] && r[l] >= r[l + 1] {
            best = v;
            bl = l;
            bs = r[l];
        }
    }
    let (a, b, c) = (r[bl - 1], r[bl], r[bl + 1]);
    let den = a - 2.0 * b + c;
    let off = if den != 0.0 { 0.5 * (a - c) / den } else { 0.0 };
    let bpm = 60.0 * fps / (bl as f64 + clamp(off, -1.0, 1.0));
    let beat_str = if r0 > 0.0 { bs / r0 } else { 0.0 };
    // ---- key (Krumhansl profiles)
    let (mut bk, mut bm, mut bc) = (0usize, 0usize, -9.0f64);
    let mc = chroma.iter().sum::<f64>() / 12.0;
    for m in 0..2 {
        let pr = if m == 1 { &MIN } else { &MAJ };
        let pm = pr.iter().sum::<f64>() / 12.0;
        for k in 0..12 {
            let (mut sxy, mut sx, mut sy) = (0.0, 0.0, 0.0);
            for i in 0..12 {
                let u = chroma[(k + i) % 12] - mc;
                let v = pr[i] - pm;
                sxy += u * v;
                sx += u * u;
                sy += v * v;
            }
            let denom = (sx * sy).sqrt();
            let cc = sxy / if denom != 0.0 { denom } else { 1.0 };
            if cc > bc {
                bc = cc;
                bk = k;
                bm = m;
            }
        }
    }
    let cam = if bm == 1 { format!("{}A", CAM[(bk + 3) % 12]) } else { format!("{}B", CAM[bk]) };
    // ---- loudness
    let ms: f64 = rms.iter().map(|v| v * v).sum();
    let db = 20.0 * ((ms / t_n.max(1) as f64).sqrt() + 1e-9).log10();
    let mut rdb: Vec<f64> = rms.iter().map(|v| 20.0 * (v + 1e-9).log10()).collect();
    rdb.sort_by(|p, q| p.partial_cmp(q).unwrap());
    let dr = if rdb.is_empty() { 0.0 } else { rdb[(rdb.len() as f64 * 0.95) as usize] - rdb[(rdb.len() as f64 * 0.1) as usize] };
    let cavg = cent / t_n.max(1) as f64;
    let bright = clamp((cavg - 500.0) / 3000.0, 0.0, 1.0);
    let flux_rel = if mag_sum > 0.0 { flux_sum / mag_sum } else { 0.0 };
    let loud_n = clamp((db + 32.0) / 22.0, 0.0, 1.0);
    let energy = (100.0 * clamp(0.5 * loud_n + 0.25 * bright + 0.25 * clamp(flux_rel / 0.35, 0.0, 1.0), 0.0, 1.0)).round();
    let dance = (100.0 * clamp(beat_str / 0.45, 0.0, 1.0) * if (80.0..=170.0).contains(&bpm) { 1.0 } else { 0.8 }).round();
    let valence = (100.0 * clamp(0.3 + if bm == 1 { -0.05 } else { 0.2 } + clamp((bpm - 70.0) / 90.0, 0.0, 1.0) * 0.25 + bright * 0.2 + loud_n * 0.1, 0.0, 1.0)).round();
    Basic {
        bpm: (bpm * 10.0).round() / 10.0,
        key: format!("{}{}", NOTE[bk], if bm == 1 { " minor" } else { " major" }),
        cam,
        root: bk,
        minor: bm == 1,
        energy: energy as u32,
        dance: dance as u32,
        valence: valence as u32,
        lufs: (db * 10.0).round() / 10.0,
        peak: (20.0 * (peak + 1e-9).log10() * 10.0).round() / 10.0,
        dr: (dr * 10.0).round() / 10.0,
        cent: cavg.round() as u32,
        bright: (bright * 100.0).round() as u32,
        conf: (clamp((bc - 0.4) / 0.45, 0.0, 1.0) * 100.0).round() as u32,
        dur: n as f64 / sr,
    }
}

/// "Am" / "C" style key text from the long key name.
pub fn short_key(a: &Basic) -> String {
    let n = NOTE[a.root].replace('♯', "#").replace('♭', "b");
    if a.minor {
        format!("{n}m")
    } else {
        n
    }
}
