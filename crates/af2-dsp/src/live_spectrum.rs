// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A coarse spectrogram built as sound comes in, for showing a take while
//! it is recorded: some twenty columns a second of [`BANDS`] levels, a byte
//! each, so it costs next to nothing to make and an hour of a channel
//! takes about 16 MB.

use std::sync::Arc;

use rustfft::{num_complex::Complex, Fft};

/// Levels in a column, lowest frequency first: even steps at the bottom,
/// wider and wider ones above about 1 kHz.
pub const BANDS: usize = 192;
/// Where the steps start to widen, Hz.
const BEND: f64 = 1000.0;

pub struct LiveSpectrum {
    rate: u32,
    size: usize,
    fft: Arc<dyn Fft<f32>>,
    win: Vec<f32>,
    /// Scales a transform's power so that a full-scale tone is 1.
    norm: f32,
    /// Per band, the bins it spans (from, to), or the place between two
    /// bins where it is narrower than one.
    spans: Vec<Result<(usize, usize), (usize, f32)>>,
    /// Sound not yet moved past.
    tail: Vec<f32>,
    /// The first of a column's two transforms.
    half: Option<[u8; BANDS]>,
    levels: Vec<u8>,
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

/// The place of `hz` among the bands (0 to [`BANDS`]) of sound at `rate`.
pub fn band_at(hz: f64, rate: u32) -> f64 {
    let top = f64::from(rate.max(1)) / 2.0;
    BANDS as f64 * (hz / BEND).asinh() / (top / BEND).asinh()
}

fn hz_of(band: f64, rate: u32) -> f64 {
    let top = f64::from(rate.max(1)) / 2.0;
    BEND * (band / BANDS as f64 * (top / BEND).asinh()).sinh()
}

/// A level in dB as it is kept: -110 dB and below is 0, -10 dB and above 255.
fn byte(power: f32) -> u8 {
    let db = 10.0 * power.max(1e-20).log10();
    (((db + 110.0) / 100.0).clamp(0.0, 1.0) * 255.0).round() as u8
}

impl LiveSpectrum {
    pub fn new(rate: u32) -> Self {
        let size = (rate as usize / 24).next_power_of_two().max(64);
        let win: Vec<f32> = crate::fft::hann(size).iter().map(|&w| w as f32).collect();
        let fft = rustfft::FftPlanner::<f32>::new().plan_fft_forward(size);
        let bin = |hz: f64| (hz * size as f64 / f64::from(rate.max(1))).min((size / 2 - 1) as f64);
        let spans = (0..BANDS)
            .map(|b| {
                let (lo, hi) = (bin(hz_of(b as f64, rate)), bin(hz_of(b as f64 + 1.0, rate)));
                if hi - lo >= 1.0 {
                    Ok((lo.round() as usize, (hi.round() as usize).max(lo.round() as usize + 1)))
                } else {
                    let m = bin(hz_of(b as f64 + 0.5, rate));
                    Err((m as usize, m.fract() as f32))
                }
            })
            .collect();
        Self {
            rate,
            size,
            win: win.clone(),
            norm: (2.0 / win.iter().sum::<f32>()).powi(2),
            spans,
            // (A transform is centred on the half column it stands for.)
            tail: vec![0.0; size / 4],
            half: None,
            levels: Vec::new(),
            buf: vec![Complex::default(); size],
            scratch: vec![Complex::default(); fft.get_inplace_scratch_len()],
            fft,
        }
    }

    pub fn push(&mut self, x: &[f32]) {
        self.tail.extend_from_slice(x);
        let hop = self.size / 2;
        let mut at = 0;
        while at + self.size <= self.tail.len() {
            let now = self.transform(at);
            match self.half.take() {
                None => self.half = Some(now),
                Some(before) => self.levels.extend(before.iter().zip(&now).map(|(a, b)| a.max(b))),
            }
            at += hop;
        }
        self.tail.drain(..at);
    }

    fn transform(&mut self, at: usize) -> [u8; BANDS] {
        let x = &self.tail[at..at + self.size];
        let mut out = [0; BANDS];
        if x.iter().all(|v| v.abs() < 1e-7) {
            return out;
        }
        for ((z, v), w) in self.buf.iter_mut().zip(x).zip(&self.win) {
            // (A driver's stray NaN must not blank the picture's column.)
            *z = Complex::new(if v.is_finite() { v * w } else { 0.0 }, 0.0);
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        let p = |k: usize| self.buf[k.min(self.size / 2 - 1)].norm_sqr() * self.norm;
        for (o, s) in out.iter_mut().zip(&self.spans) {
            *o = byte(match *s {
                Ok((a, b)) => (a..b).map(p).sum::<f32>() / (b - a) as f32,
                Err((k, f)) => p(k) * (1.0 - f) + p(k + 1) * f,
            });
        }
        out
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Whole columns so far.
    pub fn columns(&self) -> usize {
        self.levels.len() / BANDS
    }

    /// How long a column lasts, seconds.
    pub fn column_secs(&self) -> f64 {
        self.size as f64 / f64::from(self.rate.max(1))
    }

    pub fn column(&self, k: usize) -> Option<&[u8]> {
        self.levels.get(k * BANDS..(k + 1) * BANDS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, rate: u32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin() as f32 * 0.1).collect()
    }

    #[test]
    fn a_tone_lands_in_its_band_at_its_level() {
        for rate in [22_050u32, 44_100, 48_000, 96_000, 192_000] {
            for hz in [60.0, 440.0, 1500.0, 9000.0] {
                let mut s = LiveSpectrum::new(rate);
                s.push(&tone(hz, rate, rate as usize));
                let c = s.column(s.columns() / 2).unwrap();
                let top = (0..BANDS).max_by_key(|&b| c[b]).unwrap();
                let want = band_at(hz, rate);
                assert!((top as f64 + 0.5 - want).abs() < 2.5, "{rate} {hz}: {top} for {want}");
                // -20 dB, less what a wide band averages away.
                let db = f64::from(c[top]) / 255.0 * 100.0 - 110.0;
                assert!((-35.0..-18.0).contains(&db), "{rate} {hz}: {db}");
            }
        }
    }

    #[test]
    fn it_comes_out_the_same_however_it_is_fed() {
        let x = tone(700.0, 48_000, 50_000);
        let (mut a, mut b) = (LiveSpectrum::new(48_000), LiveSpectrum::new(48_000));
        a.push(&x);
        x.chunks(137).for_each(|c| b.push(c));
        assert_eq!(a.levels, b.levels);
        // In time with the sound, all but the last column or so.
        let secs = a.columns() as f64 * a.column_secs();
        assert!((50_000.0 / 48_000.0 - secs) < 0.1, "{secs}");
    }

    #[test]
    fn a_sound_starts_in_its_own_column() {
        let mut s = LiveSpectrum::new(48_000);
        let mut x = vec![0.0; 2048 * 5];
        x.extend(tone(1000.0, 48_000, 2048 * 5));
        s.push(&x);
        let loud = |k: usize| *s.column(k).unwrap().iter().max().unwrap();
        assert_eq!(loud(3), 0);
        assert!(loud(5) > 180, "{}", loud(5));
    }

    /// An hour of a channel takes a moment, not minutes.
    #[test]
    #[ignore]
    fn cost() {
        let x = tone(700.0, 48_000, 480_000);
        let mut s = LiveSpectrum::new(48_000);
        let t = std::time::Instant::now();
        for _ in 0..36 {
            x.chunks(800).for_each(|c| s.push(c));
        }
        eprintln!("COST {:.3} ms per second of sound, {} bytes a second", t.elapsed().as_secs_f64() * 1000.0 / 360.0, s.levels.len() / 360);
    }
}
