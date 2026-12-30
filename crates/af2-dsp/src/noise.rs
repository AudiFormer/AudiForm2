// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Spectral noise reduction by STFT gain masking.
//!
//! The noise floor per frequency bin is either learned from a "noise
//! print" (a stretch of only noise the user picked) or estimated as a
//! low percentile of each bin's level over the whole selection. Each
//! bin then gets a gain that falls towards `floor` as its level nears the
//! noise floor, smoothed over time and frequency to avoid warbling.

use std::collections::BinaryHeap;

use crate::fft::{fft, hann};
use crate::watch::Watch;

const SIZE: usize = 2048;
const HOP: usize = SIZE / 4;

/// Per-bin noise magnitudes, from audio known to be only noise.
#[derive(Debug, Clone, PartialEq)]
pub struct NoisePrint {
    pub bins: Vec<f64>,
}

/// Frame `f` of `data`, windowed and transformed.
fn frame(data: &[f32], win: &[f64], f: usize) -> (Vec<f64>, Vec<f64>) {
    let start = f as i64 * HOP as i64 - SIZE as i64 / 2;
    let mut re = vec![0.0; SIZE];
    let mut im = vec![0.0; SIZE];
    for k in 0..SIZE {
        let idx = start + k as i64;
        if idx >= 0 && (idx as usize) < data.len() {
            re[k] = data[idx as usize] as f64 * win[k];
        }
    }
    fft(&mut re, &mut im, false);
    (re, im)
}

fn frames(data: &[f32]) -> impl Iterator<Item = (usize, Vec<f64>, Vec<f64>)> + '_ {
    let win = hann(SIZE);
    (0..data.len().div_ceil(HOP) + 1).map(move |f| {
        let (re, im) = frame(data, &win, f);
        (f, re, im)
    })
}

pub fn learn(data: &[f32]) -> NoisePrint {
    let mut sum = vec![0.0; SIZE / 2 + 1];
    let mut n = 0.0;
    for (_, re, im) in frames(data) {
        for (b, s) in sum.iter_mut().enumerate() {
            *s += re[b].hypot(im[b]);
        }
        n += 1.0;
    }
    NoisePrint {
        bins: sum.into_iter().map(|s| s / f64::max(n, 1.0)).collect(),
    }
}

/// A level, ordered as `f64::total_cmp` does.
#[derive(PartialEq)]
struct Level(f64);
impl Eq for Level {}
impl PartialOrd for Level {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Level {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}

/// Estimates the noise floor as the 10th percentile of each bin.
pub fn estimate(data: &[f32]) -> NoisePrint {
    estimate_with(data, &Watch::default())
}

fn estimate_with(data: &[f32], watch: &Watch) -> NoisePrint {
    // Only the quietest tenth of each bin is ever kept (a heap with the
    // loudest of them on top): the level wanted is that top one.
    let keep = (data.len().div_ceil(HOP) + 1) / 10 + 1;
    let mut per_bin: Vec<BinaryHeap<Level>> = (0..=SIZE / 2).map(|_| BinaryHeap::new()).collect();
    for (_, re, im) in frames(data) {
        for (b, q) in per_bin.iter_mut().enumerate() {
            let v = Level(re[b].hypot(im[b]));
            if q.len() < keep {
                q.push(v);
            } else if let Some(mut top) = q.peek_mut() {
                if v < *top {
                    *top = v;
                }
            }
        }
        if !watch.add(HOP) {
            break;
        }
    }
    NoisePrint {
        bins: per_bin
            .iter()
            .map(|q| q.peek().map_or(0.0, |v| v.0))
            .collect(),
    }
}

/// Estimates and reduces the noise of every channel, side by side.
pub fn reduce_channels(
    channels: &mut [af2_core::Chan],
    prints: Option<&[NoisePrint]>,
    reduction_db: f64,
    sensitivity: f64,
    watch: &Watch,
) {
    std::thread::scope(|sc| {
        for (i, ch) in channels.iter_mut().enumerate() {
            sc.spawn(move || {
                let own;
                let print = match prints {
                    // One print per channel; extra channels use the first.
                    Some(p) => match p.get(i).or(p.first()) {
                        Some(p) => p,
                        None => return,
                    },
                    None => {
                        own = estimate_with(ch, watch);
                        &own
                    }
                };
                if !watch.stopped() {
                    reduce_with(ch, print, reduction_db, sensitivity, watch);
                }
            });
        }
    });
}

/// Reduces noise in `data` in place.
/// `reduction_db`: how far noise is pushed down (e.g. 12).
/// `sensitivity`: multiplier on the noise floor before masking (1..4).
pub fn reduce(data: &mut [f32], print: &NoisePrint, reduction_db: f64, sensitivity: f64) {
    reduce_with(data, print, reduction_db, sensitivity, &Watch::default());
}

fn reduce_with(
    data: &mut [f32],
    print: &NoisePrint,
    reduction_db: f64,
    sensitivity: f64,
    watch: &Watch,
) {
    if data.is_empty() {
        return;
    }
    let floor = 10f64.powf(-reduction_db.abs() / 20.0);
    let win = hann(SIZE);
    // The frames overlapping where the work is now, added up; what no
    // later frame reaches goes into `data`, always behind what is read.
    let mut out = vec![0.0f64; SIZE];
    let mut norm = vec![0.0f64; SIZE];
    let mut prev_gain = vec![1.0f64; SIZE / 2 + 1];
    let count = data.len().div_ceil(HOP) + 1;
    for f in 0..count {
        let (mut re, mut im) = frame(data, &win, f);
        let mut gain: Vec<f64> = (0..=SIZE / 2)
            .map(|b| {
                let mag = re[b].hypot(im[b]);
                let thr = print.bins.get(b).copied().unwrap_or(0.0) * sensitivity;
                if mag <= 1e-12 {
                    floor
                } else {
                    // Soft knee: full gain at 2x the threshold, floor at 1x.
                    let r = ((mag / thr.max(1e-12)) - 1.0).clamp(0.0, 1.0);
                    floor + (1.0 - floor) * r * r
                }
            })
            .collect();
        // Smooth across frequency, then attack fast / release slow in time.
        let smooth: Vec<f64> = (0..gain.len())
            .map(|b| {
                let lo = b.saturating_sub(2);
                let hi = (b + 3).min(gain.len());
                gain[lo..hi].iter().sum::<f64>() / (hi - lo) as f64
            })
            .collect();
        for b in 0..gain.len() {
            let g = smooth[b];
            gain[b] = if g > prev_gain[b] {
                g
            } else {
                prev_gain[b] * 0.6 + g * 0.4
            };
            prev_gain[b] = gain[b];
        }
        for b in 0..=SIZE / 2 {
            re[b] *= gain[b];
            im[b] *= gain[b];
            if b > 0 && b < SIZE / 2 {
                re[SIZE - b] *= gain[b];
                im[SIZE - b] *= gain[b];
            }
        }
        fft(&mut re, &mut im, true);
        let start = f as i64 * HOP as i64 - SIZE as i64 / 2;
        for k in 0..SIZE {
            out[k] += re[k] * win[k];
            norm[k] += win[k] * win[k];
        }
        let ready = if f + 1 == count { SIZE } else { HOP };
        for k in 0..ready {
            let idx = start + k as i64;
            if idx >= 0 && (idx as usize) < data.len() && norm[k] > 1e-9 {
                data[idx as usize] = (out[k] / norm[k]) as f32;
            }
        }
        for v in [&mut out, &mut norm] {
            v.copy_within(HOP.., 0);
            v[SIZE - HOP..].fill(0.0);
        }
        if !watch.add(HOP) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiss_drops_and_tone_stays() {
        let rate = 48_000.0;
        let mut seed = 1u32;
        let mut rng = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32) * 2.0 - 1.0
        };
        let n = 48_000;
        let noise: Vec<f32> = (0..n).map(|_| rng() * 0.02).collect();
        let tone: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate).sin() * 0.5)
            .collect();
        let print = learn(&noise);
        let mut only_noise = noise.clone();
        reduce(&mut only_noise, &print, 20.0, 1.5);
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        assert!(rms(&only_noise[4000..44_000]) < rms(&noise[4000..44_000]) * 0.3);
        let mut mixed: Vec<f32> = tone.iter().zip(&noise).map(|(a, b)| a + b).collect();
        reduce(&mut mixed, &print, 20.0, 1.5);
        let err = rms(&mixed[4000..44_000]
            .iter()
            .zip(&tone[4000..44_000])
            .map(|(a, b)| a - b)
            .collect::<Vec<_>>());
        assert!(err < 0.02, "tone damaged: {err}");
    }
}
