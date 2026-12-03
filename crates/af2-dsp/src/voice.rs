// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Voice clean-up with DeepFilterNet 3 (Hendrik Schröter; MIT OR
//! Apache-2.0, model included): takes noise, hum, room and hiss out from
//! under speech, a la podcast "enhance" tools. Runs in this program on the
//! CPU (tract), faster than real time; no download, no engine.
//!
//! The model works at 48 kHz on one channel at a time: other rates go
//! through the resampler and back, and every channel is cleaned on its
//! own so surround and stereo images stay as they were. Its delay is taken
//! away, so the result lines up with the input.

use af2_core::AudioBuffer;
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// The rate the model runs at.
pub const RATE: u32 = 48_000;

/// Cleans `input`. `limit_db` caps how far noise is pulled down (100 for
/// as far as it goes; a lower value leaves some air); `mix` blends the
/// cleaned sound with the original (1 = all cleaned). None if the model
/// failed to start.
pub fn clean(input: &AudioBuffer, limit_db: f32, mix: f32) -> Option<AudioBuffer> {
    clean_with(input, limit_db, mix, &|_| {})
}

/// [`clean`], telling `progress` how far it is (0..1) as it goes. The
/// channels are cleaned side by side, one thread each.
pub fn clean_with(
    input: &AudioBuffer,
    limit_db: f32,
    mix: f32,
    progress: &(dyn Fn(f32) + Sync),
) -> Option<AudioBuffer> {
    if input.frames() == 0 {
        return Some(input.clone());
    }
    let at48 = if input.rate == RATE {
        input.clone()
    } else {
        crate::resample::resample(input, RATE)
    };
    let n = at48.num_channels();
    let done: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();
    let report = || {
        let sum: f32 = done.iter().map(|d| f32::from_bits(d.load(Relaxed))).sum();
        progress(sum / n as f32);
    };
    let results: Vec<Option<Vec<f32>>> = std::thread::scope(|s| {
        let handles: Vec<_> = at48
            .channels
            .iter()
            .zip(&done)
            .map(|(ch, d)| {
                let report = &report;
                s.spawn(move || {
                    let mut model = start(limit_db)?;
                    clean_channel(&mut model, ch, &|f| {
                        d.store(f.to_bits(), Relaxed);
                        report();
                    })
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().ok().flatten()).collect()
    });
    let mut cleaned = at48.clone();
    for (k, r) in results.into_iter().enumerate() {
        cleaned.channels[k] = r?;
    }
    let mut out = if input.rate == RATE {
        cleaned
    } else {
        let mut b = crate::resample::resample(&cleaned, input.rate);
        for c in &mut b.channels {
            c.resize(input.frames(), 0.0);
        }
        b
    };
    let mix = mix.clamp(0.0, 1.0);
    if mix < 1.0 {
        for (o, i) in out.channels.iter_mut().zip(&input.channels) {
            for (s, d) in o.iter_mut().zip(i) {
                *s = *s * mix + *d * (1.0 - mix);
            }
        }
    }
    Some(out)
}

fn start(limit_db: f32) -> Option<DfTract> {
    let rp = RuntimeParams::default_with_ch(1).with_atten_lim(limit_db.clamp(0.0, 100.0));
    DfTract::new(DfParams::default(), &rp).ok()
}

/// One channel at 48 kHz, delay taken away, same length back.
fn clean_channel(model: &mut DfTract, x: &[f32], progress: &dyn Fn(f32)) -> Option<Vec<f32>> {
    let hop = model.hop_size;
    let delay = model.fft_size - model.hop_size + model.lookahead * hop;
    // Room for the delay to come out, rounded up to whole hops.
    let total = (x.len() + delay).div_ceil(hop) * hop;
    let mut noisy = x.to_vec();
    noisy.resize(total, 0.0);
    let mut enh = vec![0.0f32; total];
    let hops = total / hop;
    for (i, (n, e)) in noisy.chunks(hop).zip(enh.chunks_mut(hop)).enumerate() {
        if i % 256 == 0 {
            progress(i as f32 / hops as f32);
        }
        let nv = ArrayView2::from_shape((1, hop), n).ok()?;
        let ev = ArrayViewMut2::from_shape((1, hop), e).ok()?;
        model.process(nv, ev).ok()?;
    }
    progress(1.0);
    Some(enh[delay..delay + x.len()].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn noise_alone_is_pulled_down_and_length_and_rate_kept() {
        // White-ish noise at 44.1 kHz, stereo.
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.2 - 0.1
        };
        let n = 44_100;
        let buf = AudioBuffer {
            rate: 44_100,
            channels: vec![(0..n).map(|_| noise()).collect(), (0..n).map(|_| noise()).collect()],
        };
        let out = clean(&buf, 100.0, 1.0).expect("model runs");
        assert_eq!(out.rate, 44_100);
        assert_eq!(out.frames(), n);
        assert_eq!(out.num_channels(), 2);
        let (a, b) = (rms(&buf.channels[0][n / 2..]), rms(&out.channels[0][n / 2..]));
        assert!(b < a * 0.25, "noise {a} came out at {b}");
    }

    #[test]
    fn mix_zero_gives_back_the_input() {
        let buf = AudioBuffer {
            rate: 48_000,
            channels: vec![(0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.3).collect()],
        };
        let out = clean(&buf, 100.0, 0.0).unwrap();
        assert_eq!(out.channels[0], buf.channels[0]);
    }
}

#[cfg(test)]
mod speed {
    #[test]
    #[ignore]
    fn a_minute_of_stereo() {
        let n = 48_000 * 60;
        let ch: Vec<f32> = (0..n).map(|i| ((i * 7919) % 1000) as f32 / 5000.0 - 0.1).collect();
        let buf = af2_core::AudioBuffer { rate: 48_000, channels: vec![ch.clone(), ch] };
        let t = std::time::Instant::now();
        super::clean(&buf, 100.0, 1.0).unwrap();
        eprintln!("60 s stereo took {:?}", t.elapsed());
    }
}
