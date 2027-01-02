// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The short-time Fourier transform the enhancement models were trained
//! with, done the way PyTorch's `stft` / `istft` do it (centred frames,
//! reflected edges, a periodic Hann window shorter than the frame placed
//! in its middle), so a model hears exactly what it learned from.

use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;

pub struct Stft {
    pub n_fft: usize,
    pub hop: usize,
    /// The window, `n_fft` long (zero outside its middle `win` samples).
    window: Vec<f32>,
}

/// A spectrogram: `frames` columns of `bins` complex values, bin-major
/// per frame (`data[t * bins + k]`).
pub struct Spec {
    pub frames: usize,
    pub bins: usize,
    pub data: Vec<Complex32>,
}

impl Stft {
    pub fn new(n_fft: usize, hop: usize, win: usize) -> Stft {
        let mut window = vec![0.0f32; n_fft];
        let left = (n_fft - win) / 2;
        for n in 0..win {
            window[left + n] =
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / win as f64).cos() as f32;
        }
        Stft { n_fft, hop, window }
    }

    /// With no window (all ones), as PyTorch does when it is given none.
    pub fn flat(n_fft: usize, hop: usize) -> Stft {
        Stft { n_fft, hop, window: vec![1.0; n_fft] }
    }

    /// The spectrogram of `x` (as `torch.stft(center=True, pad_mode="reflect")`).
    pub fn forward(&self, x: &[f32]) -> Spec {
        let (n, hop) = (self.n_fft, self.hop);
        let pad = n / 2;
        let len = x.len();
        // Reflect without repeating the edge sample, as PyTorch does.
        let at = |i: isize| -> f32 {
            if len == 0 {
                return 0.0;
            }
            let last = len as isize - 1;
            let mut j = i;
            if last == 0 {
                return x[0];
            }
            loop {
                if j < 0 {
                    j = -j;
                } else if j > last {
                    j = 2 * last - j;
                } else {
                    return x[j as usize];
                }
            }
        };
        let frames = 1 + len / hop;
        let bins = n / 2 + 1;
        let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
        let mut buf = vec![Complex32::new(0.0, 0.0); n];
        let mut data = Vec::with_capacity(frames * bins);
        for t in 0..frames {
            let start = (t * hop) as isize - pad as isize;
            for i in 0..n {
                buf[i] = Complex32::new(at(start + i as isize) * self.window[i], 0.0);
            }
            fft.process(&mut buf);
            data.extend_from_slice(&buf[..bins]);
        }
        Spec { frames, bins, data }
    }

    /// The signal back from `s` (as `torch.istft(center=True)`), `hop *
    /// (frames - 1)` samples long.
    pub fn inverse(&self, s: &Spec) -> Vec<f32> {
        let (n, hop) = (self.n_fft, self.hop);
        let full = n + hop * s.frames.saturating_sub(1);
        let mut out = vec![0.0f32; full];
        let mut env = vec![0.0f32; full];
        let ifft = FftPlanner::<f32>::new().plan_fft_inverse(n);
        let mut buf = vec![Complex32::new(0.0, 0.0); n];
        for t in 0..s.frames {
            let col = &s.data[t * s.bins..(t + 1) * s.bins];
            buf[..s.bins].copy_from_slice(col);
            // The real signal's mirror half; DC and Nyquist are real.
            buf[0].im = 0.0;
            buf[n / 2].im = 0.0;
            for k in 1..n / 2 {
                buf[n - k] = col[k].conj();
            }
            ifft.process(&mut buf);
            let at = t * hop;
            for i in 0..n {
                let w = self.window[i];
                out[at + i] += buf[i].re / n as f32 * w;
                env[at + i] += w * w;
            }
        }
        let pad = n / 2;
        let len = hop * s.frames.saturating_sub(1);
        (0..len)
            .map(|i| {
                let e = env[pad + i];
                if e > 1e-11 {
                    out[pad + i] / e
                } else {
                    0.0
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back_without_a_window_gives_the_signal() {
        let x: Vec<f32> = (0..8192).map(|i| ((i * 37) % 101) as f32 / 100.0 - 0.5).collect();
        let s = Stft::flat(1024, 256);
        let y = s.inverse(&s.forward(&x));
        assert_eq!(y.len(), 8192);
        assert!(x.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-4));
    }

    #[test]
    fn there_and_back_gives_the_signal() {
        let s = Stft::new(1024, 80, 320);
        let x: Vec<f32> = (0..8000).map(|i| ((i * 37) % 101) as f32 / 100.0 - 0.5).collect();
        let spec = s.forward(&x);
        assert_eq!(spec.frames, 101);
        let y = s.inverse(&spec);
        assert_eq!(y.len(), 8000);
        let err = x.iter().zip(&y).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err < 1e-4, "{err}");
    }
}
