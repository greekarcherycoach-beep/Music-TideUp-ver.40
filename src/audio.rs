//! Audio decoding (symphonia) and resampling shared by the analysis and conversion modules.
use anyhow::{anyhow, bail, Context, Result};
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymErr;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Interleaved f32 PCM, nominal range [-1, 1].
#[derive(Clone)]
pub struct Decoded {
    pub sample_rate: u32,
    pub channels: usize,
    pub data: Vec<f32>,
    /// true when decoding hit errors / truncation and the result may be shorter than the file
    pub damaged: bool,
}

impl Decoded {
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.data.len() / self.channels
        }
    }
    pub fn duration(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / self.sample_rate as f64
        }
    }
    /// Average of all channels.
    pub fn mono(&self) -> Vec<f32> {
        let ch = self.channels.max(1);
        if ch == 1 {
            return self.data.clone();
        }
        self.data.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect()
    }
}

/// Decode a file completely (optionally stopping after `max_seconds`).
/// Corrupt packets are skipped; `damaged` is set when that happened.
pub fn decode_file(path: &Path, max_seconds: Option<f64>, cancel: Option<&crate::util::Cancel>) -> Result<Decoded> {
    let file = std::fs::File::open(path).with_context(|| format!("άνοιγμα {}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
        .map_err(|e| anyhow!("μη υποστηριζόμενη μορφή: {e}"))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("δεν βρέθηκε κανάλι ήχου"))?
        .clone();
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| anyhow!("δεν υπάρχει decoder: {e}"))?;

    let mut sample_rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut channels = track.codec_params.channels.map(|c| c.count()).unwrap_or(0);
    let mut data: Vec<f32> = Vec::new();
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    let mut damaged = false;
    let mut bad_in_row = 0;
    loop {
        if let Some(c) = cancel {
            if c.is_cancelled() {
                bail!("ακυρώθηκε");
            }
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymErr::IoError(_)) => break, // EOF
            Err(SymErr::ResetRequired) => break,
            Err(SymErr::DecodeError(_)) => {
                damaged = true;
                bad_in_row += 1;
                if bad_in_row > 200 {
                    break;
                }
                continue;
            }
            Err(_) => {
                damaged = true;
                break;
            }
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                bad_in_row = 0;
                let spec = *buf.spec();
                sample_rate = spec.rate;
                channels = spec.channels.count();
                if sbuf.as_ref().map(|b| b.capacity() < buf.capacity() * channels).unwrap_or(true) {
                    sbuf = Some(SampleBuffer::<f32>::new(buf.capacity() as u64, spec));
                }
                let sb = sbuf.as_mut().unwrap();
                sb.copy_interleaved_ref(buf);
                data.extend_from_slice(sb.samples());
                if let Some(max) = max_seconds {
                    if sample_rate > 0 && channels > 0 && (data.len() / channels) as f64 / sample_rate as f64 >= max {
                        break;
                    }
                }
            }
            Err(SymErr::DecodeError(_)) | Err(SymErr::IoError(_)) => {
                damaged = true;
                bad_in_row += 1;
                if bad_in_row > 200 {
                    break;
                }
            }
            Err(e) => {
                damaged = true;
                if data.is_empty() {
                    return Err(anyhow!("αποκωδικοποίηση: {e}"));
                }
                break;
            }
        }
    }
    if data.is_empty() || sample_rate == 0 || channels == 0 {
        bail!("δεν αποκωδικοποιήθηκε ήχος");
    }
    for v in data.iter_mut() {
        if !v.is_finite() {
            *v = 0.0;
        }
    }
    Ok(Decoded { sample_rate, channels, data, damaged })
}

// ---------------------------------------------------------------------------
// Resampling: Kaiser-windowed sinc, table driven. Quality is far above what the analysis needs
// and good enough for MP3 conversion of rare 88.2/96/192 kHz sources.
// ---------------------------------------------------------------------------
fn bessel_i0(x: f64) -> f64 {
    let mut s = 1.0;
    let mut t = 1.0;
    for k in 1..60 {
        t *= (x / 2.0 / k as f64).powi(2);
        s += t;
        if t < 1e-14 * s {
            break;
        }
    }
    s
}

/// Resample one channel from `from` Hz to `to` Hz.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() || from == 0 || to == 0 {
        return x.to_vec();
    }
    let ratio = to as f64 / from as f64;
    let fc = 0.5 * ratio.min(1.0) * 0.965; // cut-off in cycles per input sample
    let zeros = 14.0;
    let hw = zeros / (2.0 * fc); // half width in input samples
    let beta = 9.0;
    let over = 512usize; // table entries per input sample
    let tlen = (hw * over as f64).ceil() as usize + 2;
    let i0b = bessel_i0(beta);
    let table: Vec<f32> = (0..tlen)
        .map(|i| {
            let d = i as f64 / over as f64;
            let s = if d == 0.0 { 2.0 * fc } else { (2.0 * std::f64::consts::PI * fc * d).sin() / (std::f64::consts::PI * d) };
            let r = (d / hw).min(1.0);
            let w = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / i0b;
            (s * w) as f32
        })
        .collect();
    let out_len = (x.len() as f64 * ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    let n = x.len() as isize;
    for k in 0..out_len {
        let c = k as f64 / ratio;
        let lo = ((c - hw).ceil() as isize).max(0);
        let hi = ((c + hw).floor() as isize).min(n - 1);
        let mut acc = 0.0f32;
        let mut i = lo;
        while i <= hi {
            let d = ((i as f64 - c).abs() * over as f64) as f32;
            let idx = d as usize;
            let fr = d - idx as f32;
            let h = table[idx] * (1.0 - fr) + table[(idx + 1).min(tlen - 1)] * fr;
            acc += x[i as usize] * h;
            i += 1;
        }
        out.push(acc);
    }
    out
}

/// Resample interleaved multichannel audio.
pub fn resample_interleaved(d: &Decoded, to: u32) -> Decoded {
    if d.sample_rate == to {
        return d.clone();
    }
    let ch = d.channels.max(1);
    let chans: Vec<Vec<f32>> = (0..ch)
        .map(|c| {
            let plane: Vec<f32> = d.data.iter().skip(c).step_by(ch).copied().collect();
            resample(&plane, d.sample_rate, to)
        })
        .collect();
    let n = chans.iter().map(|c| c.len()).min().unwrap_or(0);
    let mut data = Vec::with_capacity(n * ch);
    for i in 0..n {
        for c in &chans {
            data.push(c[i]);
        }
    }
    Decoded { sample_rate: to, channels: ch, data, damaged: d.damaged }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_keeps_sine_frequency() {
        let sr = 44100.0f32;
        let x: Vec<f32> = (0..44100).map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr).sin()).collect();
        let y = resample(&x, 44100, 16000);
        assert!((y.len() as i64 - 16000).abs() <= 1);
        // zero crossings of a 1 kHz sine over 1 s = ~2000
        let zc = y.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((zc as i64 - 1000).abs() <= 2, "zc={zc}");
        let peak = y[2000..14000].iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(peak > 0.97 && peak < 1.03, "peak={peak}");
    }
}
