//! NeMo `AudioToMelSpectrogramPreprocessor` features: pre-emphasis, centred STFT with a
//! symmetric Hann window, power spectrum, the model's mel filterbank, log, per-feature
//! normalisation over the valid frames.

pub const SAMPLE_RATE: usize = 16_000;
const N_FFT: usize = 512;
const HOP: usize = 160;
const WIN: usize = 400;
const PREEMPH: f32 = 0.97;
const LOG_GUARD: f32 = 1.0 / 16_777_216.0; // 2^-24

/// `[frames][n_mels]` features for `audio` (16 kHz mono, -1..1). `fb` is `[n_mels][257]`.
pub fn features(audio: &[f32], fb: &[f32], n_mels: usize) -> (Vec<f32>, usize) {
    let n_bins = N_FFT / 2 + 1;
    let valid = audio.len() / HOP;
    if valid < 2 {
        return (Vec::new(), 0);
    }
    let mut padded = vec![0f32; audio.len() + N_FFT];
    let x = &mut padded[N_FFT / 2..N_FFT / 2 + audio.len()];
    x.copy_from_slice(audio);
    for i in (1..x.len()).rev() {
        x[i] -= PREEMPH * x[i - 1];
    }
    let window: Vec<f32> = (0..WIN)
        .map(|i| 0.5 * (1. - (2. * std::f32::consts::PI * i as f32 / (WIN - 1) as f32).cos()))
        .collect();
    let woff = (N_FFT - WIN) / 2;
    let fft = Fft::new(N_FFT);
    let mut feats = vec![0f32; valid * n_mels];
    let (mut re, mut im) = (vec![0f32; N_FFT], vec![0f32; N_FFT]);
    let mut power = vec![0f32; n_bins];
    for f in 0..valid {
        re.fill(0.);
        im.fill(0.);
        let base = f * HOP + woff;
        for i in 0..WIN {
            re[woff + i] = padded[base + i] * window[i];
        }
        fft.run(&mut re, &mut im);
        for k in 0..n_bins {
            power[k] = re[k] * re[k] + im[k] * im[k];
        }
        for m in 0..n_mels {
            let row = &fb[m * n_bins..(m + 1) * n_bins];
            let acc: f32 = row.iter().zip(&power).map(|(a, b)| a * b).sum();
            feats[f * n_mels + m] = (acc + LOG_GUARD).ln();
        }
    }
    for m in 0..n_mels {
        let mean = (0..valid)
            .map(|f| feats[f * n_mels + m] as f64)
            .sum::<f64>()
            / valid as f64;
        let var = (0..valid)
            .map(|f| (feats[f * n_mels + m] as f64 - mean).powi(2))
            .sum::<f64>()
            / (valid - 1) as f64;
        let inv = 1. / (var.sqrt() + 1e-5);
        for f in 0..valid {
            let v = &mut feats[f * n_mels + m];
            *v = ((*v as f64 - mean) * inv) as f32;
        }
    }
    (feats, valid)
}

/// In-place radix-2 complex FFT.
struct Fft {
    n: usize,
    cos: Vec<f32>,
    sin: Vec<f32>,
}

impl Fft {
    fn new(n: usize) -> Self {
        let (cos, sin) = (0..n / 2)
            .map(|k| {
                let a = -2. * std::f64::consts::PI * k as f64 / n as f64;
                (a.cos() as f32, a.sin() as f32)
            })
            .unzip();
        Self { n, cos, sin }
    }

    fn run(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
        let bits = n.trailing_zeros();
        for i in 0..n {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let step = n / len;
            for s in (0..n).step_by(len) {
                for k in 0..len / 2 {
                    let (wr, wi) = (self.cos[k * step], self.sin[k * step]);
                    let (a, b) = (s + k, s + k + len / 2);
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            len <<= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_matches_dft() {
        let n = 16;
        let x: Vec<f32> = (0..n).map(|i| ((i * 3 % 7) as f32 - 3.) * 0.5).collect();
        let (mut re, mut im) = (x.clone(), vec![0.; n]);
        Fft::new(n).run(&mut re, &mut im);
        for k in 0..n {
            let (mut r, mut i) = (0f64, 0f64);
            for (t, v) in x.iter().enumerate() {
                let a = -2. * std::f64::consts::PI * (k * t) as f64 / n as f64;
                r += *v as f64 * a.cos();
                i += *v as f64 * a.sin();
            }
            assert!((re[k] as f64 - r).abs() < 1e-4 && (im[k] as f64 - i).abs() < 1e-4);
        }
    }

    #[test]
    fn normalised_features() {
        let audio: Vec<f32> = (0..16_000)
            .map(|i| (i as f32 * 0.07).sin() * 0.3 + (i as f32 * 0.31).sin() * 0.1)
            .collect();
        let fb = vec![1f32 / 257.; 4 * 257];
        let (f, n) = features(&audio, &fb, 4);
        assert_eq!(n, 100);
        let mean: f32 = (0..n).map(|t| f[t * 4]).sum::<f32>() / n as f32;
        assert!(mean.abs() < 1e-3);
    }
}
