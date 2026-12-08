// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Distortion: drive into one of seven curves (Soft Clip, Hard Clip,
//! Tube, Fuzz, Foldback, Rectifier, Bit Crusher), with a bias that makes
//! the halves uneven, a low cut before it and a tone (high cut) after.
//! The curves run four times oversampled so high drive doesn't fold
//! harsh aliases back down; the Bit Crusher doesn't (its grit is the
//! point).

use crate::biquad::{Biquad, Coeffs, Shape, StereoSvf};
use super::{choice, num, EffectInfo, Params, Processor};

use super::parts::{gain, Glide};

pub const ID: &str = "af.distortion";

pub const CURVES: [&str; 7] = ["Soft Clip", "Hard Clip", "Tube", "Fuzz", "Foldback", "Rectifier", "Bit Crusher"];
const CRUSH: usize = 6;

const OVERSAMPLE: usize = 4;

pub fn info() -> EffectInfo {
    EffectInfo {
        id: ID,
        name: "Distortion",
        category: "Special",
        description: "Drives the sound into a curve, from gentle warmth to fuzz, foldback and bit-crushed grit, \
                      with a low cut before it and a tone control after.",
        sidechain: false,
        params: vec![
            choice("curve", "Curve", &CURVES, 0),
            num("drive", "Drive", "dB", 0.0, 48.0, 12.0, 0.1),
            num("bias", "Bias", "%", -100.0, 100.0, 0.0, 1.0),
            num("low_cut", "Low cut", "Hz", 20.0, 1000.0, 20.0, 1.0).log().group("Tone"),
            num("tone", "Tone", "Hz", 500.0, 20_000.0, 20_000.0, 10.0).log().group("Tone"),
            num("bits", "Bits", "", 1.0, 16.0, 8.0, 1.0).group("Bit Crusher"),
            num("downsample", "Downsample", "x", 1.0, 50.0, 1.0, 1.0).group("Bit Crusher"),
            num("mix", "Mix", "%", 0.0, 100.0, 100.0, 1.0).group("Output"),
            num("output", "Output gain", "dB", -36.0, 12.0, -6.0, 0.1).group("Output"),
        ],
    }
}

#[inline]
fn shape(curve: usize, x: f32) -> f32 {
    match curve {
        0 => x.tanh(),
        1 => x.clamp(-1.0, 1.0),
        // Tube: the positive half saturates sooner.
        2 => {
            if x >= 0.0 {
                1.0 - (-x * 1.3).exp()
            } else {
                -(1.0 - (x * 0.8).exp()) * 0.9
            }
        }
        // Fuzz: squared off hard, a gated buzz.
        3 => {
            let y = (x * 3.0).tanh();
            y.signum() * y.abs().powf(0.3)
        }
        // Foldback: past ±1 the wave folds back on itself.
        4 => {
            let t = (x + 1.0).rem_euclid(4.0);
            (if t < 2.0 { t - 1.0 } else { 3.0 - t }).clamp(-1.0, 1.0)
        }
        // Rectifier: the lower half flipped up (an octave above), softened.
        5 => (x.abs() * 2.0 - 0.5).tanh() * 0.8,
        _ => x,
    }
}

pub struct Distortion {
    rate: u32,
    curve: usize,
    drive: Glide,
    bias: Glide,
    mix: Glide,
    output: Glide,
    low_cut: StereoSvf,
    tone: StereoSvf,
    /// Up and down sampling filters (two sections each, per channel).
    up: [[Biquad; 2]; 2],
    down: [[Biquad; 2]; 2],
    /// After the curve: removes what the bias leaves at DC.
    dc: [Biquad; 2],
    bits: f32,
    hold_every: usize,
    held: [f32; 2],
    count: usize,
    /// The dry sound of the block, for the mix (kept, not made each block).
    dry: Vec<f32>,
}

impl Distortion {
    pub fn new(p: &Params, rate: u32) -> Self {
        let os = rate * OVERSAMPLE as u32;
        let aa = |i: usize| {
            let q = [0.54, 1.31][i];
            Biquad::new(Coeffs::new(Shape::LowPass, os, rate as f64 * 0.45, q, 0.0))
        };
        let pair = [aa(0), aa(1)];
        let dc = Biquad::new(Coeffs::new(Shape::HighPass, rate, 10.0, 0.707, 0.0));
        let mut d = Distortion {
            rate,
            curve: 0,
            drive: Glide::new(1.0, rate),
            bias: Glide::new(0.0, rate),
            mix: Glide::new(1.0, rate),
            output: Glide::new(1.0, rate),
            low_cut: StereoSvf::new(Coeffs::FLAT),
            tone: StereoSvf::new(Coeffs::FLAT),
            up: [pair; 2],
            down: [pair; 2],
            dc: [dc; 2],
            bits: 8.0,
            hold_every: 1,
            held: [0.0; 2],
            count: 0,
            dry: Vec::with_capacity(8192),
        };
        d.set(p);
        for g in [&mut d.drive, &mut d.bias, &mut d.mix, &mut d.output] {
            g.settle();
        }
        d
    }

    fn set(&mut self, p: &Params) {
        self.curve = p.index("curve").min(CURVES.len() - 1);
        self.drive.target = gain(p.get("drive") as f32);
        self.bias.target = (p.get("bias") / 100.0 * 0.5) as f32;
        self.mix.target = (p.get("mix") / 100.0) as f32;
        self.output.target = gain(p.get("output") as f32);
        let lc = p.get("low_cut");
        self.low_cut
            .set(if lc > 20.5 { Coeffs::new(Shape::HighPass, self.rate, lc, 0.707, 0.0) } else { Coeffs::FLAT });
        let t = p.get("tone");
        self.tone.set(if t < 19_900.0 { Coeffs::new(Shape::LowPass, self.rate, t, 0.707, 0.0) } else { Coeffs::FLAT });
        self.bits = p.get("bits").round().clamp(1.0, 16.0) as f32;
        self.hold_every = p.get("downsample").round().max(1.0) as usize;
    }

    #[inline]
    fn curve_os(&mut self, c: usize, x: f32, drive: f32, bias: f32) -> f32 {
        // Zero-stuffed up, filtered, shaped, filtered, every fourth kept.
        let mut out = 0.0;
        for k in 0..OVERSAMPLE {
            let s = if k == 0 { x * OVERSAMPLE as f32 } else { 0.0 };
            let u = { let t = self.up[c][0].run(s); self.up[c][1].run(t) };
            let y = shape(self.curve, u * drive + bias) - shape(self.curve, bias);
            let d = { let t = self.down[c][0].run(y); self.down[c][1].run(t) };
            if k == 0 {
                out = d;
            }
        }
        out
    }
}

impl Processor for Distortion {
    fn process(&mut self, buf: &mut [f32]) {
        self.dry.clear();
        self.dry.extend_from_slice(buf);
        self.low_cut.process(buf);
        for f in buf.as_chunks_mut::<2>().0 {
            let drive = self.drive.next();
            let bias = self.bias.next();
            if self.curve == CRUSH {
                if self.count == 0 {
                    let steps = 2f32.powf(self.bits - 1.0);
                    for c in 0..2 {
                        let x = (f[c] * drive + bias).clamp(-1.0, 1.0);
                        self.held[c] = (x * steps).round() / steps;
                    }
                }
                self.count = (self.count + 1) % self.hold_every;
                f[0] = self.held[0];
                f[1] = self.held[1];
            } else {
                f[0] = self.curve_os(0, f[0], drive, bias);
                f[1] = self.curve_os(1, f[1], drive, bias);
            }
            f[0] = self.dc[0].run(f[0]);
            f[1] = self.dc[1].run(f[1]);
        }
        self.tone.process(buf);
        for (f, d) in buf.as_chunks_mut::<2>().0.iter_mut().zip(self.dry.as_chunks::<2>().0) {
            let m = self.mix.next();
            let g = self.output.next();
            f[0] = (f[0] * g) * m + d[0] * (1.0 - m);
            f[1] = (f[1] * g) * m + d[1] * (1.0 - m);
        }
    }

    fn reset(&mut self) {
        self.low_cut.reset();
        self.tone.reset();
        self.up.iter_mut().chain(self.down.iter_mut()).flatten().for_each(Biquad::reset);
        self.dc.iter_mut().for_each(Biquad::reset);
        self.held = [0.0; 2];
        self.count = 0;
        for g in [&mut self.drive, &mut self.bias, &mut self.mix, &mut self.output] {
            g.settle();
        }
    }

    fn update(&mut self, p: &Params) -> bool {
        self.set(p);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::parts::tests::{defaults, peak, tone};

    #[test]
    fn every_curve_adds_harmonics_and_stays_bounded() {
        for (c, name) in CURVES.iter().enumerate() {
            let mut p = defaults(ID);
            p.set("curve", c as f64);
            p.set("drive", 24.0);
            p.set("output", 0.0);
            let clean = tone(48_000, 0.5, 220.0, 0.5);
            let mut buf = clean.clone();
            let mut d = Distortion::new(&p, 48_000);
            for b in buf.chunks_mut(128) {
                d.process(b);
            }
            assert!(peak(&buf) < 2.0, "{name}: {}", peak(&buf));
            let diff: f32 = buf.iter().zip(&clean).map(|(a, b)| (a - b).abs()).sum::<f32>() / buf.len() as f32;
            assert!(diff > 0.01, "{name} changed the sound ({diff})");
        }
    }

    #[test]
    fn mix_at_zero_is_the_dry_sound() {
        let mut p = defaults(ID);
        p.set("mix", 0.0);
        let clean = tone(48_000, 0.2, 440.0, 0.5);
        let mut buf = clean.clone();
        Distortion::new(&p, 48_000).process(&mut buf);
        assert!(buf.iter().zip(&clean).all(|(a, b)| (a - b).abs() < 1e-6));
    }
}
