// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Mastering: the finishing chain a long-time editor offers as one
//! effect. A three-band equalizer (low shelf, bell, high shelf), an
//! exciter that adds harmonics to the highs (Retro: hard, bright; Tape:
//! soft, smooth; Tube: uneven, warm), a widener, a touch of room
//! (the Reverb, a small studio), and a loudness maximizer
//! (the Limiter: true-peak, look-ahead) that pushes the
//! level up to a ceiling, then the output level.

use crate::biquad::{Coeffs, Shape, StereoSvf};
use super::{dynamics, verb};
use super::{choice, num, toggle, EffectInfo, Params, Processor};

use super::parts::{flush, gain, Glide};

pub const ID: &str = "af.mastering";

pub const EXCITER: [&str; 3] = ["Retro", "Tape", "Tube"];

/// The most the maximizer pushes the level, in dB (at 100%).
const MAX_PUSH_DB: f64 = 18.0;

pub fn info() -> EffectInfo {
    EffectInfo {
        id: ID,
        name: "Mastering",
        category: "Special",
        description: "The finishing touches in one place: a three-band EQ, an exciter that adds sparkle, a widener, \
                      a touch of room and a loudness maximizer that brings the level up to a true-peak ceiling.",
        sidechain: false,
        params: vec![
            toggle("low_on", "On", true).group("Low Shelf"),
            num("low_freq", "Frequency", "Hz", 20.0, 500.0, 100.0, 1.0).log().group("Low Shelf"),
            num("low_gain", "Gain", "dB", -12.0, 12.0, 0.0, 0.1).group("Low Shelf"),
            toggle("peak_on", "On", true).group("Bell"),
            num("peak_freq", "Frequency", "Hz", 100.0, 12_000.0, 1500.0, 1.0).log().group("Bell"),
            num("peak_gain", "Gain", "dB", -12.0, 12.0, 0.0, 0.1).group("Bell"),
            num("peak_q", "Q", "", 0.3, 10.0, 1.0, 0.01).log().group("Bell"),
            toggle("high_on", "On", true).group("High Shelf"),
            num("high_freq", "Frequency", "Hz", 1500.0, 20_000.0, 10_000.0, 10.0).log().group("High Shelf"),
            num("high_gain", "Gain", "dB", -12.0, 12.0, 0.0, 0.1).group("High Shelf"),
            choice("exciter_mode", "Exciter mode", &EXCITER, 1).group("Exciter"),
            num("exciter", "Amount", "%", 0.0, 100.0, 0.0, 1.0).group("Exciter"),
            num("width", "Width", "%", 0.0, 200.0, 100.0, 1.0).group("Widener"),
            num("reverb", "Amount", "%", 0.0, 100.0, 0.0, 1.0).group("Reverb"),
            num("maximizer", "Amount", "%", 0.0, 100.0, 0.0, 1.0).group("Loudness Maximizer"),
            num("ceiling", "Ceiling", "dBTP", -6.0, 0.0, -1.0, 0.1).group("Loudness Maximizer"),
            num("output", "Output gain", "dB", -12.0, 12.0, 0.0, 0.1).group("Output"),
        ],
    }
}

fn verb_params(amount: f64) -> Params {
    let info = verb::verb_info();
    let pairs = [
        ("kind", verb::STUDIO as f64),
        ("size", 22.0),
        ("decay", 650.0),
        ("predelay", 6.0),
        ("early", 45.0),
        ("damping", 60.0),
        ("low_cut", 260.0),
        ("high_cut", 7500.0),
        ("dry", 100.0),
        ("wet", amount * 0.3),
    ];
    let pairs: Vec<(String, f64)> = pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    Params::from_pairs(&info, &pairs)
}

fn limiter_params(p: &Params) -> Params {
    let info = dynamics::limiter_info();
    let pairs = [
        ("detect", 1.0),
        ("ceiling", p.get("ceiling")),
        ("input_boost", p.get("maximizer") / 100.0 * MAX_PUSH_DB),
        ("lookahead", 5.0),
        // Faster when pushed harder, so the level stays up.
        ("release", 140.0 - p.get("maximizer") * 0.8),
        ("linked", 1.0),
    ];
    let pairs: Vec<(String, f64)> = pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    Params::from_pairs(&info, &pairs)
}

/// The exciter's band and curve for each mode.
fn exciter_freq(mode: usize) -> f64 {
    [1800.0, 3200.0, 2400.0][mode.min(2)]
}

/// How hard the exciter drives its band into the curve, against the
/// band's own level (so quiet and loud passages get the same harmonics,
/// and quiet hiss is not boosted).
fn exciter_drive(mode: usize) -> f32 {
    [3.0, 2.2, 2.6][mode.min(2)]
}

#[inline]
fn excite(mode: usize, x: f32, env: f32) -> f32 {
    let d = exciter_drive(mode);
    let env = env.max(1e-6);
    let x = x / env * d;
    let y = match mode {
        // Retro: hard clipping, bright and edgy.
        0 => x.clamp(-1.0, 1.0),
        // Tape: a soft, even curve.
        1 => x.tanh(),
        // Tube: uneven halves, the even harmonics of a valve.
        _ => {
            if x >= 0.0 {
                x.tanh()
            } else {
                (x * 0.6).tanh() / 0.6
            }
        }
    };
    y * env / d
}

pub struct Mastering {
    rate: u32,
    eq: [StereoSvf; 3],
    ex_in: StereoSvf,
    ex_out: StereoSvf,
    mode: usize,
    exciter: Glide,
    /// The exciter band's level per side (peak, 1 ms up, 60 ms down).
    env: [f32; 2],
    env_up: f32,
    env_down: f32,
    width: Glide,
    output: Glide,
    reverb_on: bool,
    reverb: Box<dyn Processor>,
    limiter: Box<dyn Processor>,
    /// The reverb's and limiter's own values, changed in place (no
    /// allocating on the audio thread when a control moves).
    verb_p: Params,
    lim_p: Params,
}

impl Mastering {
    pub fn new(p: &Params, rate: u32) -> Self {
        let flat = Coeffs::FLAT;
        let mut m = Mastering {
            rate,
            eq: [StereoSvf::new(flat); 3],
            ex_in: StereoSvf::new(flat),
            ex_out: StereoSvf::new(flat),
            mode: 1,
            exciter: Glide::new(0.0, rate),
            env: [0.0; 2],
            env_up: super::parts::coef(1.0, rate),
            env_down: super::parts::coef(60.0, rate),
            width: Glide::new(1.0, rate),
            output: Glide::new(1.0, rate),
            reverb_on: false,
            reverb: Box::new(verb::Reverb::new(&verb_params(p.get("reverb")), rate)),
            limiter: Box::new(dynamics::Limiter::new(&limiter_params(p), rate)),
            verb_p: verb_params(p.get("reverb")),
            lim_p: limiter_params(p),
        };
        m.set(p);
        m.exciter.settle();
        m.width.settle();
        m.output.settle();
        m
    }

    fn set(&mut self, p: &Params) {
        let r = self.rate;
        let band = |on: &str, c: Coeffs| if p.on(on) { c } else { Coeffs::FLAT };
        self.eq[0].set(band("low_on", Coeffs::new(Shape::LowShelf, r, p.get("low_freq"), 0.707, p.get("low_gain"))));
        self.eq[1].set(band(
            "peak_on",
            Coeffs::new(Shape::Peak, r, p.get("peak_freq"), p.get("peak_q"), p.get("peak_gain")),
        ));
        self.eq[2].set(band("high_on", Coeffs::new(Shape::HighShelf, r, p.get("high_freq"), 0.707, p.get("high_gain"))));
        self.mode = p.index("exciter_mode").min(2);
        let f = exciter_freq(self.mode);
        self.ex_in.set(Coeffs::new(Shape::HighPass, r, f, 0.707, 0.0));
        self.ex_out.set(Coeffs::new(Shape::HighPass, r, f * 0.8, 0.707, 0.0));
        self.exciter.target = (p.get("exciter") / 100.0) as f32;
        self.width.target = (p.get("width") / 100.0) as f32;
        self.output.target = gain(p.get("output") as f32);
        let amount = p.get("reverb");
        if amount > 0.0 && !self.reverb_on {
            self.reverb.reset();
        }
        self.reverb_on = amount > 0.0;
        self.verb_p.set("wet", amount * 0.3);
        self.reverb.update(&self.verb_p);
        self.lim_p.set("ceiling", p.get("ceiling"));
        self.lim_p.set("input_boost", p.get("maximizer") / 100.0 * MAX_PUSH_DB);
        self.lim_p.set("release", 140.0 - p.get("maximizer") * 0.8);
        self.limiter.update(&self.lim_p);
    }
}

impl Processor for Mastering {
    fn process(&mut self, buf: &mut [f32]) {
        for s in self.eq.iter_mut() {
            s.process(buf);
        }
        let mode = self.mode;
        for f in buf.as_chunks_mut::<2>().0 {
            let amt = self.exciter.next();
            let w = self.width.next();
            let (mut l, mut r) = (f[0], f[1]);
            if amt > 0.0 || self.exciter.target > 0.0 {
                let hl = self.ex_in.l.run(l);
                let hr = self.ex_in.r.run(r);
                for (e, h) in self.env.iter_mut().zip([hl, hr]) {
                    let a = h.abs();
                    let k = if a > *e { self.env_up } else { self.env_down };
                    *e = flush(a + (*e - a) * k);
                }
                let el = self.ex_out.l.run(excite(mode, hl, self.env[0]));
                let er = self.ex_out.r.run(excite(mode, hr, self.env[1]));
                l += el * amt;
                r += er * amt;
            }
            let mid = (l + r) * 0.5;
            let side = (l - r) * 0.5 * w;
            f[0] = mid + side;
            f[1] = mid - side;
        }
        if self.reverb_on {
            self.reverb.process(buf);
        }
        self.limiter.process(buf);
        for f in buf.as_chunks_mut::<2>().0 {
            let g = self.output.next();
            f[0] *= g;
            f[1] *= g;
        }
    }

    fn latency(&self) -> usize {
        self.limiter.latency()
    }

    fn reset(&mut self) {
        self.eq.iter_mut().for_each(StereoSvf::reset);
        self.ex_in.reset();
        self.ex_out.reset();
        self.env = [0.0; 2];
        self.reverb.reset();
        self.limiter.reset();
        self.exciter.settle();
        self.width.settle();
        self.output.settle();
    }

    fn update(&mut self, p: &Params) -> bool {
        self.set(p);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::parts::tests::{defaults, peak, rms, tone};

    fn run(p: &Params, buf: &mut [f32]) -> usize {
        let mut m = Mastering::new(p, 48_000);
        for b in buf.chunks_mut(256) {
            m.process(b);
        }
        m.latency()
    }

    #[test]
    fn at_its_defaults_it_leaves_a_quiet_tone_as_it_was() {
        let p = defaults(ID);
        let clean = tone(48_000, 1.0, 440.0, 0.25);
        let mut buf = clean.clone();
        let lat = run(&p, &mut buf);
        let shifted = &buf[lat * 2..];
        let err: f32 = shifted.iter().zip(&clean).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 1e-3, "{err}");
    }

    #[test]
    fn the_maximizer_makes_it_louder_but_never_past_the_ceiling() {
        let mut p = defaults(ID);
        p.set("maximizer", 80.0);
        p.set("ceiling", -1.0);
        let clean = tone(48_000, 1.0, 200.0, 0.3);
        let mut buf = clean.clone();
        run(&p, &mut buf);
        let tail = &buf[buf.len() / 2..];
        assert!(rms(tail) > rms(&clean) * 2.0, "{} vs {}", rms(tail), rms(&clean));
        assert!(peak(tail) <= gain(-1.0) * 1.02, "{}", peak(tail));
    }

    #[test]
    fn the_exciter_brightens_and_the_widener_widens() {
        // Harmonics of a 2 kHz tone: its third (6 kHz), where there was none.
        let at = |buf: &[f32], hz: f64| {
            let l: Vec<f32> = buf[buf.len() / 2..].chunks(2).map(|f| f[0]).collect();
            let w = 2.0 * std::f64::consts::PI * hz / 48_000.0;
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, x) in l.iter().enumerate() {
                re += *x as f64 * (w * i as f64).cos();
                im += *x as f64 * (w * i as f64).sin();
            }
            (re * re + im * im).sqrt() * 2.0 / l.len() as f64
        };
        for (mode, name) in EXCITER.iter().enumerate() {
            let mut p = defaults(ID);
            p.set("exciter", 100.0);
            p.set("exciter_mode", mode as f64);
            let clean = tone(48_000, 0.5, 2000.0, 0.3);
            let mut buf = clean.clone();
            run(&p, &mut buf);
            let h3 = at(&buf, 6000.0);
            assert!(h3 > 0.003 && at(&clean, 6000.0) < 1e-4, "{name}: {h3}");
        }
        // Tube's uneven halves make even harmonics too (4 kHz).
        let mut p = defaults(ID);
        p.set("exciter", 100.0);
        p.set("exciter_mode", 2.0);
        let mut buf = tone(48_000, 0.5, 2000.0, 0.3);
        run(&p, &mut buf);
        assert!(at(&buf, 4000.0) > 0.002, "{}", at(&buf, 4000.0));
        // Width 0 is mono.
        let mut p = defaults(ID);
        p.set("width", 0.0);
        let mut buf: Vec<f32> = tone(48_000, 0.3, 300.0, 0.3)
            .chunks(2)
            .flat_map(|f| [f[0], -f[1] * 0.5])
            .collect();
        run(&p, &mut buf);
        let tail = &buf[buf.len() / 2..];
        assert!(tail.chunks(2).all(|f| (f[0] - f[1]).abs() < 1e-3));
    }
}
