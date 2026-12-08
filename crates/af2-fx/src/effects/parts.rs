// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Small parts the Mastering, Multiband Compressor, Distortion and
//! Doppler Shifter share.

/// The coefficient of a one-pole smoother that gets ~63% of the way in
/// `ms` milliseconds at `rate`.
pub fn coef(ms: f64, rate: u32) -> f32 {
    if ms <= 0.0 {
        return 0.0;
    }
    (-1.0 / (ms * 0.001 * rate as f64)).exp() as f32
}

/// Zero for a value too small to hear, so a fading memory never
/// lingers as a denormal (which the processor computes very slowly).
#[inline(always)]
pub fn flush(x: f32) -> f32 {
    if x.abs() < 1e-20 {
        0.0
    } else {
        x
    }
}

pub fn db(gain: f32) -> f32 {
    20.0 * gain.max(1e-12).log10()
}

pub fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A value glided to its target a sample at a time (no zipper noise
/// when a control moves while playing).
#[derive(Debug, Clone, Copy)]
pub struct Glide {
    pub cur: f32,
    pub target: f32,
    k: f32,
}

impl Glide {
    pub fn new(v: f32, rate: u32) -> Self {
        Glide {
            cur: v,
            target: v,
            k: coef(20.0, rate),
        }
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        self.cur = self.target + flush((self.cur - self.target) * self.k);
        self.cur
    }

    pub fn settle(&mut self) {
        self.cur = self.target;
    }
}

/// A fixed delay of whole frames, for keeping a bypassed part in time
/// with the latency it would have.
#[derive(Debug, Clone)]
pub struct FrameDelay {
    buf: Vec<[f32; 2]>,
    pos: usize,
}

impl FrameDelay {
    pub fn new(frames: usize) -> Self {
        FrameDelay {
            buf: vec![[0.0; 2]; frames.max(1)],
            pos: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// The frame `len` frames ago, `x` stored in its place.
    #[inline]
    pub fn run(&mut self, x: [f32; 2]) -> [f32; 2] {
        let y = self.buf[self.pos];
        self.buf[self.pos] = x;
        self.pos = (self.pos + 1) % self.buf.len();
        y
    }

    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|f| *f = [0.0; 2]);
        self.pos = 0;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::{build, info, Params};
    use crate::presets::factory;
    use std::collections::BTreeMap;

    pub(crate) fn defaults(id: &str) -> Params {
        Params::resolve(&info(id).unwrap(), &BTreeMap::new())
    }

    /// A stereo tone, interleaved.
    pub(crate) fn tone(rate: u32, secs: f64, hz: f64, amp: f32) -> Vec<f32> {
        let n = (secs * rate as f64) as usize;
        (0..n)
            .flat_map(|i| {
                let s = (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin() as f32 * amp;
                [s, s]
            })
            .collect()
    }

    pub(crate) fn peak(buf: &[f32]) -> f32 {
        buf.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }

    pub(crate) fn rms(buf: &[f32]) -> f32 {
        (buf.iter().map(|s| s * s).sum::<f32>() / buf.len().max(1) as f32).sqrt()
    }

    #[test]
    fn silence_after_tiny_input_settles_to_true_zeros() {
        // No denormals lingering (they cost the processor dearly).
        for i in [
            super::super::mastering::info(),
            super::super::multiband::info(),
            super::super::distortion::info(),
            super::super::doppler::info(),
        ] {
            for rate in [44_100, 192_000] {
                let mut fx = build(i.id, rate, &defaults(i.id)).unwrap();
                let mut tiny = vec![1e-39f32; 1024];
                fx.process(&mut tiny);
                let mut left = Vec::new();
                for _ in 0..(rate as usize * 3 / 512) {
                    let mut b = vec![0.0f32; 1024];
                    fx.process(&mut b);
                    left = b;
                }
                assert!(
                    left.iter().all(|s| *s == 0.0 || s.abs() > 1e-30),
                    "{} at {rate}: {:?}",
                    i.id,
                    left.iter().find(|s| **s != 0.0)
                );
            }
        }
    }

    #[test]
    fn each_preset_group_is_listed_together() {
        // The window heads each group once ("Pop: Shiny" under Pop).
        for i in [
            super::super::mastering::info(),
            super::super::multiband::info(),
            super::super::distortion::info(),
            super::super::doppler::info(),
        ] {
            let mut seen: Vec<&str> = Vec::new();
            for (name, _) in factory(i.id) {
                let g = name.split_once(": ").map_or("", |(g, _)| g);
                if seen.last() != Some(&g) {
                    assert!(!seen.contains(&g), "{}: group {g:?} split", i.id);
                    seen.push(g);
                }
            }
        }
    }

    #[test]
    fn every_effect_builds_runs_and_stays_finite_with_every_preset() {
        for i in [
            super::super::mastering::info(),
            super::super::multiband::info(),
            super::super::distortion::info(),
            super::super::doppler::info(),
        ] {
            assert!(!factory(i.id).is_empty(), "{} has presets", i.id);
            let mut sets: Vec<Params> = vec![defaults(i.id)];
            for (name, values) in factory(i.id) {
                for (k, _) in values.iter() {
                    assert!(i.param(k).is_some(), "{}: preset {name} sets unknown {k}", i.id);
                }
                let pairs: Vec<(String, f64)> = values.iter().map(|(k, v)| (k.to_string(), *v)).collect();
                sets.push(Params::from_pairs(&i, &pairs));
            }
            for p in sets {
                for rate in [44_100, 48_000, 96_000] {
                    let mut fx = build(i.id, rate, &p).unwrap();
                    let mut buf = tone(rate, 0.5, 220.0, 0.5);
                    // Some noise too, for the multiband and the exciter.
                    let mut seed = 1u32;
                    for s in buf.iter_mut() {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        *s += ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.1;
                    }
                    for block in buf.chunks_mut(512) {
                        fx.process(block);
                    }
                    assert!(buf.iter().all(|s| s.is_finite()), "{} at {rate}", i.id);
                    assert!(peak(&buf) < 8.0, "{} at {rate}: {}", i.id, peak(&buf));
                    // Takes its own values back while it plays.
                    assert!(fx.update(&p));
                    fx.reset();
                }
            }
        }
    }
}
