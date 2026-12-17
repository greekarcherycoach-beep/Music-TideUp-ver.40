//! Shared DSP helpers (FFT wrapper, Kaiser decimation, loading helpers).
use rustfft::{num_complex::Complex, Fft as RFft, FftPlanner};
use std::sync::Arc;

pub struct Fft {
    pub n: usize,
    plan: Arc<dyn RFft<f64>>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        let plan = FftPlanner::<f64>::new().plan_fft_forward(n);
        Fft { n, plan }
    }
    /// In-place forward FFT on separate real / imaginary arrays.
    pub fn process(&self, re: &mut [f64], im: &mut [f64]) {
        let mut buf: Vec<Complex<f64>> = re.iter().zip(im.iter()).map(|(a, b)| Complex::new(*a, *b)).collect();
        self.plan.process(&mut buf);
        for (i, c) in buf.iter().enumerate() {
            re[i] = c.re;
            im[i] = c.im;
        }
    }
}

pub fn hann_periodic(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()).collect()
}

fn i0(x: f64) -> f64 {
    let (mut s, mut t) = (1.0, 1.0);
    for k in 1..40 {
        t *= (x / 2.0 / k as f64).powi(2);
        s += t;
    }
    s
}

/// Kaiser low-pass + decimation by 2 (port of `okHalf`), scaled by `sc`.
pub fn half(y: &[f32], sc: f64) -> Vec<f32> {
    const L: i64 = 48;
    let fc = 0.25;
    let mut h = vec![0.0f64; (2 * L + 1) as usize];
    let mut sum = 0.0;
    for n in -L..=L {
        let x = if n == 0 { 2.0 * fc } else { (2.0 * std::f64::consts::PI * fc * n as f64).sin() / (std::f64::consts::PI * n as f64) };
        h[(n + L) as usize] = x * i0(8.0 * (1.0 - (n as f64 / L as f64).powi(2)).sqrt()) / i0(8.0);
        sum += h[(n + L) as usize];
    }
    for v in h.iter_mut() {
        *v /= sum;
    }
    let n = y.len() as i64;
    let m = (n + 1) / 2;
    let mut out = Vec::with_capacity(m as usize);
    for k in 0..m {
        let c = 2 * k;
        let a = (c - L).max(0);
        let b = (c + L).min(n - 1);
        let mut acc = 0.0f64;
        for j in a..=b {
            acc += y[j as usize] as f64 * h[(c - j + L) as usize];
        }
        out.push((acc * sc) as f32);
    }
    out
}

pub fn clamp(v: f64, a: f64, b: f64) -> f64 {
    v.max(a).min(b)
}

pub fn softmax(l: &[f32]) -> Vec<f64> {
    let m = l.iter().cloned().fold(f32::MIN, f32::max);
    let e: Vec<f64> = l.iter().map(|v| ((*v - m) as f64).exp()).collect();
    let z: f64 = e.iter().sum();
    e.iter().map(|v| v / z).collect()
}
