//! Windowed-sinc resampler (Hann window, 16 zero crossings) with streaming state.
//!
//! TinyASR needs 16 kHz mono f32. Microphones typically deliver 44.1/48 kHz, so every sample goes
//! through this resampler exactly once on the way in.

#[derive(Debug, Clone)]
pub struct Resampler {
    up: usize,
    down: usize,
    half: usize,
    taps: usize,
    phases: usize,
    /// `table[phase * taps + j]`: weight of input sample `(centre - half + 1 + j)`.
    table: Vec<f32>,
    /// Input samples not yet consumed; `base` is the absolute index of `buf[0]`.
    buf: Vec<f32>,
    base: u64,
    /// Index (in input samples, scaled by `up`) of the next output position: `pos / up` is the
    /// integer part, `pos % up` the fraction.
    pos: u64,
    finished: bool,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let g = gcd(from as u64, to as u64) as usize;
        let up = (to as usize / g).max(1);
        let down = (from as usize / g).max(1);
        let cutoff = (to as f64 / from as f64).min(1.0);
        let half = (16.0 / cutoff).ceil() as usize;
        let taps = 2 * half + 1;
        let phases = up.min(1024);
        let mut table = vec![0f32; phases * taps];
        for ph in 0..phases {
            let frac = ph as f64 / phases as f64;
            for j in 0..taps {
                // x: distance from the output position, in input samples
                let x = j as f64 - half as f64 + frac;
                let w = 0.5 * (1.0 + (std::f64::consts::PI * x / half as f64).cos()); // Hann over [-half, half]
                let sinc = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * cutoff * x).sin() / (std::f64::consts::PI * cutoff * x) };
                table[ph * taps + j] = (sinc * w * cutoff) as f32;
            }
        }
        // Normalise each phase so DC is preserved exactly.
        for ph in 0..phases {
            let sum: f32 = table[ph * taps..(ph + 1) * taps].iter().sum();
            if sum > 0.0 {
                for v in &mut table[ph * taps..(ph + 1) * taps] {
                    *v /= sum;
                }
            }
        }
        Self { up, down, half, taps, phases, table, buf: Vec::new(), base: 0, pos: 0, finished: false }
    }

    pub fn ratio(&self) -> f64 {
        self.up as f64 / self.down as f64
    }

    /// Feed input samples; returns whatever output samples are fully determined so far.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        self.buf.extend_from_slice(input);
        self.drain(false)
    }

    /// Pad with zeros and return the remaining output.
    pub fn flush(&mut self) -> Vec<f32> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let pad = self.half + 1;
        self.buf.extend(std::iter::repeat_n(0.0, pad));
        self.drain(true)
    }

    fn drain(&mut self, flush: bool) -> Vec<f32> {
        let total = self.base + self.buf.len() as u64;
        let mut out = Vec::new();
        loop {
            let int_pos = self.pos / self.up as u64;
            let need_end = int_pos + self.half as u64 + 1;
            // Without flush, only produce outputs whose window lies entirely in real input.
            let limit = if flush { total } else { total.saturating_sub(self.half as u64) };
            if need_end > limit {
                break;
            }
            let frac = (self.pos % self.up as u64) as usize;
            let phase = frac * self.phases / self.up;
            let start_abs = int_pos as i64 - self.half as i64;
            let mut acc = 0f32;
            let row = &self.table[phase * self.taps..(phase + 1) * self.taps];
            for (j, w) in row.iter().enumerate() {
                let idx = start_abs + j as i64;
                if idx < 0 {
                    continue;
                }
                acc += self.buf[(idx as u64 - self.base) as usize] * w;
            }
            out.push(acc);
            self.pos += self.down as u64;
        }
        // Drop samples that no future output will read.
        let keep_from = (self.pos / self.up as u64).saturating_sub(self.half as u64);
        if keep_from > self.base {
            let n = (keep_from - self.base) as usize;
            let n = n.min(self.buf.len());
            self.buf.drain(..n);
            self.base += n as u64;
        }
        out
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// Resample a complete buffer in one go.
pub fn resample_all(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to {
        return input.to_vec();
    }
    let mut r = Resampler::new(from, to);
    let mut out = r.process(input);
    out.extend(r.flush());
    out
}

/// Mix interleaved samples of `channels` channels down to mono.
pub fn to_mono(interleaved: &[f32], channels: u16) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    let ch = channels as usize;
    interleaved.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect()
}

/// Root-mean-square level of a block, 0..1.
pub fn rms_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let e: f32 = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    e.sqrt().clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, secs: f64, freq: f64) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize).map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin() as f32).collect()
    }

    fn dominant_freq(x: &[f32], rate: u32) -> f64 {
        // Zero-crossing estimate on a clean sine.
        let n = x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        n as f64 * rate as f64 / x.len() as f64
    }

    #[test]
    fn preserves_tone_and_length() {
        for from in [48_000u32, 44_100, 22_050, 16_000] {
            let src = sine(from, 1.0, 440.0);
            let out = resample_all(&src, from, 16_000);
            assert!((out.len() as i64 - 16_000).abs() <= 2, "{from}: {} samples", out.len());
            let body = &out[200..out.len() - 200];
            let f = dominant_freq(body, 16_000);
            assert!((f - 440.0).abs() < 5.0, "{from}: {f} Hz");
            let amp = body.iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!((amp - 1.0).abs() < 0.02, "{from}: amplitude {amp}");
        }
    }

    #[test]
    fn streaming_matches_batch() {
        let src = sine(48_000, 0.5, 300.0);
        let batch = resample_all(&src, 48_000, 16_000);
        let mut r = Resampler::new(48_000, 16_000);
        let mut stream = Vec::new();
        for chunk in src.chunks(317) {
            stream.extend(r.process(chunk));
        }
        stream.extend(r.flush());
        assert_eq!(stream.len(), batch.len());
        let max_diff = stream.iter().zip(&batch).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(max_diff < 1e-4, "{max_diff}");
    }

    #[test]
    fn suppresses_above_nyquist() {
        let mut src = sine(48_000, 1.0, 440.0);
        for (i, s) in src.iter_mut().enumerate() {
            let t = i as f64 / 48_000.0;
            *s = 0.5 * *s + 0.5 * (2.0 * std::f64::consts::PI * 12_000.0 * t).sin() as f32;
        }
        let out = resample_all(&src, 48_000, 16_000);
        // Compare energy with the pure tone case: the 12 kHz component (above 8 kHz Nyquist) must be mostly gone.
        let e_mixed: f32 = out[500..out.len() - 500].iter().map(|s| s * s).sum();
        let pure = resample_all(&sine(48_000, 1.0, 440.0), 48_000, 16_000);
        let e_pure: f32 = pure[500..pure.len() - 500].iter().map(|s| s * s).sum();
        let mixed_amp = (e_mixed / e_pure).sqrt();
        assert!(mixed_amp < 0.75, "aliasing energy too high: {mixed_amp}");
    }

    #[test]
    fn mono_downmix() {
        assert_eq!(to_mono(&[1.0, 3.0, 2.0, 4.0], 2), vec![2.0, 3.0]);
        assert_eq!(to_mono(&[1.0], 1), vec![1.0]);
    }
}
