// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Multiband Compressor: the sound split into four bands at three
//! crossovers (Linkwitz-Riley, 24 dB an octave, the bands summing back
//! flat), each band compressed on its own (threshold, ratio, attack,
//! release, makeup gain, solo, bypass), then an output gain and an
//! optional brickwall limiter (the Limiter's, its look-ahead kept in
//! time when it is off).

use crate::biquad::{Biquad, Coeffs, Shape};
use super::dynamics;
use super::{num, toggle, EffectInfo, ParamInfo, Params, Processor};

use super::parts::{coef, db, flush, gain, FrameDelay, Glide};

pub const ID: &str = "af.multiband_compressor";

pub const BANDS: usize = 4;

/// Each band's parameter keys (threshold, ratio, attack, release, gain,
/// solo, bypass), as `b<n>_<name>`.
const KEYS: [[&str; 7]; BANDS] = [
    ["b1_threshold", "b1_ratio", "b1_attack", "b1_release", "b1_gain", "b1_solo", "b1_bypass"],
    ["b2_threshold", "b2_ratio", "b2_attack", "b2_release", "b2_gain", "b2_solo", "b2_bypass"],
    ["b3_threshold", "b3_ratio", "b3_attack", "b3_release", "b3_gain", "b3_solo", "b3_bypass"],
    ["b4_threshold", "b4_ratio", "b4_attack", "b4_release", "b4_gain", "b4_solo", "b4_bypass"],
];

const GROUPS: [&str; BANDS] = ["Band 1 (Low)", "Band 2 (Low Mid)", "Band 3 (High Mid)", "Band 4 (High)"];

/// The soft knee's width, in dB.
const KNEE: f32 = 6.0;

fn band_params(b: usize) -> Vec<ParamInfo> {
    let k = KEYS[b];
    let g = GROUPS[b];
    // Lows want slower times than highs.
    let (att, rel) = [(20.0, 250.0), (10.0, 180.0), (5.0, 120.0), (2.0, 80.0)][b];
    vec![
        num(k[0], "Threshold", "dB", -60.0, 0.0, -18.0, 0.1).group(g),
        num(k[1], "Ratio", ":1", 1.0, 20.0, 2.0, 0.1).log().group(g),
        num(k[2], "Attack", "ms", 0.1, 200.0, att, 0.1).log().group(g),
        num(k[3], "Release", "ms", 5.0, 2000.0, rel, 1.0).log().group(g),
        num(k[4], "Makeup gain", "dB", -18.0, 18.0, 0.0, 0.1).group(g),
        toggle(k[5], "Solo", false).group(g),
        toggle(k[6], "Bypass", false).group(g),
    ]
}

pub fn info() -> EffectInfo {
    let mut params = vec![
        num("x1", "Low / Low Mid", "Hz", 30.0, 1000.0, 120.0, 1.0).log().group("Crossovers"),
        num("x2", "Low Mid / High Mid", "Hz", 200.0, 6000.0, 1000.0, 1.0).log().group("Crossovers"),
        num("x3", "High Mid / High", "Hz", 1500.0, 16_000.0, 6000.0, 10.0).log().group("Crossovers"),
    ];
    for b in 0..BANDS {
        params.extend(band_params(b));
    }
    params.extend([
        num("output", "Output gain", "dB", -18.0, 18.0, 0.0, 0.1).group("Output"),
        toggle("limit", "Brickwall limiter", true).group("Output"),
        num("ceiling", "Ceiling", "dB", -12.0, 0.0, -0.3, 0.1).group("Output"),
        toggle("linked", "Link channels", true).group("Output"),
    ]);
    EffectInfo {
        id: ID,
        name: "Multiband Compressor",
        category: "Dynamics",
        description: "Splits the sound into four bands and compresses each on its own: tames a boomy low end or harsh \
                      highs without touching the rest, or glues a whole mix together.",
        sidechain: false,
        params,
    }
}

/// A Linkwitz-Riley crossover (two Butterworth sections each side).
#[derive(Clone, Copy)]
struct Split {
    lp: [Biquad; 2],
    hp: [Biquad; 2],
}

impl Split {
    fn new(rate: u32, f: f64) -> Self {
        let lp = Biquad::new(Coeffs::new(Shape::LowPass, rate, f, std::f64::consts::FRAC_1_SQRT_2, 0.0));
        let hp = Biquad::new(Coeffs::new(Shape::HighPass, rate, f, std::f64::consts::FRAC_1_SQRT_2, 0.0));
        Split { lp: [lp; 2], hp: [hp; 2] }
    }

    fn retune(&mut self, rate: u32, f: f64) {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        for s in &mut self.lp {
            s.set(Coeffs::new(Shape::LowPass, rate, f, q, 0.0));
        }
        for s in &mut self.hp {
            s.set(Coeffs::new(Shape::HighPass, rate, f, q, 0.0));
        }
    }

    #[inline]
    fn run(&mut self, x: f32) -> (f32, f32) {
        let lo = { let t = self.lp[0].run(x); self.lp[1].run(t) };
        let hi = { let t = self.hp[0].run(x); self.hp[1].run(t) };
        (lo, hi)
    }

    fn reset(&mut self) {
        self.lp.iter_mut().chain(self.hp.iter_mut()).for_each(Biquad::reset);
    }
}

/// The all-pass a Linkwitz-Riley pair sums to: run on the bands that
/// skip a split, so all four stay in phase.
fn allpass(rate: u32, f: f64) -> Biquad {
    Biquad::new(Coeffs::new(Shape::AllPass, rate, f, std::f64::consts::FRAC_1_SQRT_2, 0.0))
}

/// One channel's band splitter.
#[derive(Clone, Copy)]
struct Splitter {
    s: [Split; 3],
    /// Band 1 through the all-passes of splits 2 and 3; band 2 through 3's.
    ap1: [Biquad; 2],
    ap2: Biquad,
}

impl Splitter {
    fn new(rate: u32, x: [f64; 3]) -> Self {
        Splitter {
            s: [Split::new(rate, x[0]), Split::new(rate, x[1]), Split::new(rate, x[2])],
            ap1: [allpass(rate, x[1]), allpass(rate, x[2])],
            ap2: allpass(rate, x[2]),
        }
    }

    fn retune(&mut self, rate: u32, x: [f64; 3]) {
        for (s, f) in self.s.iter_mut().zip(x) {
            s.retune(rate, f);
        }
        let q = std::f64::consts::FRAC_1_SQRT_2;
        self.ap1[0].set(Coeffs::new(Shape::AllPass, rate, x[1], q, 0.0));
        self.ap1[1].set(Coeffs::new(Shape::AllPass, rate, x[2], q, 0.0));
        self.ap2.set(Coeffs::new(Shape::AllPass, rate, x[2], q, 0.0));
    }

    #[inline]
    fn run(&mut self, x: f32) -> [f32; BANDS] {
        let (b1, rest) = self.s[0].run(x);
        let (b2, rest) = self.s[1].run(rest);
        let (b3, b4) = self.s[2].run(rest);
        let b1 = { let t = self.ap1[0].run(b1); self.ap1[1].run(t) };
        let b2 = self.ap2.run(b2);
        [b1, b2, b3, b4]
    }

    fn reset(&mut self) {
        self.s.iter_mut().for_each(Split::reset);
        self.ap1.iter_mut().for_each(Biquad::reset);
        self.ap2.reset();
    }
}

/// One band's compressor (both channels).
#[derive(Clone, Copy)]
struct Band {
    threshold: f32,
    ratio: f32,
    attack: f32,
    release: f32,
    makeup: Glide,
    solo: bool,
    bypass: bool,
    /// Gain reduction now, in dB (<= 0), per channel.
    gr: [f32; 2],
}

impl Band {
    fn set(&mut self, p: &Params, b: usize, rate: u32) {
        let k = KEYS[b];
        self.threshold = p.get(k[0]) as f32;
        self.ratio = p.get(k[1]).max(1.0) as f32;
        self.attack = coef(p.get(k[2]), rate);
        self.release = coef(p.get(k[3]), rate);
        self.makeup.target = gain(p.get(k[4]) as f32);
        self.solo = p.on(k[5]);
        self.bypass = p.on(k[6]);
    }

    /// The gain reduction (dB) for a level of `level` dB.
    #[inline]
    fn curve(&self, level: f32) -> f32 {
        let over = level - self.threshold;
        let slope = 1.0 / self.ratio - 1.0;
        if over <= -KNEE / 2.0 {
            0.0
        } else if over >= KNEE / 2.0 {
            over * slope
        } else {
            let x = over + KNEE / 2.0;
            slope * x * x / (2.0 * KNEE)
        }
    }

    #[inline]
    fn follow(&mut self, c: usize, want: f32) {
        let g = &mut self.gr[c];
        // Toward more reduction at the attack, back at the release.
        let k = if want < *g { self.attack } else { self.release };
        *g = flush(want + (*g - want) * k);
    }
}

pub struct Multiband {
    rate: u32,
    x: [f64; 3],
    split: [Splitter; 2],
    bands: [Band; BANDS],
    linked: bool,
    output: Glide,
    limit: bool,
    limiter: Box<dyn Processor>,
    /// Keeps the sound in time with the limiter's look-ahead when it is off.
    hold: Option<FrameDelay>,
    /// The limiter's own values, changed in place.
    lim_p: Params,
}

fn limiter_params(p: &Params) -> Params {
    let info = dynamics::limiter_info();
    let pairs = [
        ("detect", 1.0),
        ("ceiling", p.get("ceiling")),
        ("input_boost", 0.0),
        ("lookahead", 3.0),
        ("release", 80.0),
        ("linked", 1.0),
    ];
    let pairs: Vec<(String, f64)> = pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    Params::from_pairs(&info, &pairs)
}

fn crossovers(p: &Params) -> [f64; 3] {
    // Kept in order, a third of an octave apart at least.
    let x1 = p.get("x1");
    let x2 = p.get("x2").max(x1 * 1.26);
    let x3 = p.get("x3").max(x2 * 1.26);
    [x1, x2, x3]
}

impl Multiband {
    pub fn new(p: &Params, rate: u32) -> Self {
        let x = crossovers(p);
        let band = Band {
            threshold: 0.0,
            ratio: 1.0,
            attack: 0.0,
            release: 0.0,
            makeup: Glide::new(1.0, rate),
            solo: false,
            bypass: false,
            gr: [0.0; 2],
        };
        let limiter: Box<dyn Processor> = Box::new(dynamics::Limiter::new(&limiter_params(p), rate));
        let lat = limiter.latency();
        let mut m = Multiband {
            rate,
            x,
            split: [Splitter::new(rate, x); 2],
            bands: [band; BANDS],
            linked: true,
            output: Glide::new(1.0, rate),
            limit: true,
            limiter,
            hold: (lat > 0).then(|| FrameDelay::new(lat)),
            lim_p: limiter_params(p),
        };
        m.set(p);
        m.output.settle();
        m.bands.iter_mut().for_each(|b| b.makeup.settle());
        m
    }

    fn set(&mut self, p: &Params) {
        let x = crossovers(p);
        if x != self.x {
            self.x = x;
            for s in &mut self.split {
                s.retune(self.rate, x);
            }
        }
        for (b, band) in self.bands.iter_mut().enumerate() {
            band.set(p, b, self.rate);
        }
        self.linked = p.on("linked");
        self.output.target = gain(p.get("output") as f32);
        self.limit = p.on("limit");
        self.lim_p.set("ceiling", p.get("ceiling"));
        self.limiter.update(&self.lim_p);
    }
}

impl Processor for Multiband {
    fn process(&mut self, buf: &mut [f32]) {
        let any_solo = self.bands.iter().any(|b| b.solo);
        for f in buf.as_chunks_mut::<2>().0 {
            let l = self.split[0].run(f[0]);
            let r = self.split[1].run(f[1]);
            let (mut ol, mut or) = (0.0, 0.0);
            for (i, band) in self.bands.iter_mut().enumerate() {
                let mk = band.makeup.next();
                if any_solo && !band.solo {
                    continue;
                }
                let (bl, br) = (l[i], r[i]);
                if band.bypass {
                    ol += bl;
                    or += br;
                    continue;
                }
                let (ll, lr) = (db(bl.abs()), db(br.abs()));
                if self.linked {
                    let want = band.curve(ll.max(lr));
                    band.follow(0, want);
                    band.gr[1] = band.gr[0];
                } else {
                    let (wl, wr) = (band.curve(ll), band.curve(lr));
                    band.follow(0, wl);
                    band.follow(1, wr);
                }
                ol += bl * gain(band.gr[0]) * mk;
                or += br * gain(band.gr[1]) * mk;
            }
            let g = self.output.next();
            f[0] = ol * g;
            f[1] = or * g;
        }
        if self.limit {
            self.limiter.process(buf);
        } else if let Some(h) = &mut self.hold {
            for f in buf.as_chunks_mut::<2>().0 {
                let y = h.run([f[0], f[1]]);
                f[0] = y[0];
                f[1] = y[1];
            }
        }
    }

    fn latency(&self) -> usize {
        self.hold.as_ref().map_or(0, FrameDelay::len)
    }

    fn reset(&mut self) {
        self.split.iter_mut().for_each(Splitter::reset);
        for b in &mut self.bands {
            b.gr = [0.0; 2];
            b.makeup.settle();
        }
        self.output.settle();
        self.limiter.reset();
        if let Some(h) = &mut self.hold {
            h.reset();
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
    use super::super::parts::tests::{defaults, rms, tone};

    fn flat() -> Params {
        let mut p = defaults(ID);
        for k in KEYS {
            p.set(k[1], 1.0); // ratio 1: no compression
        }
        p.set("limit", 0.0);
        p
    }

    fn run(p: &Params, buf: &mut [f32]) -> usize {
        let mut m = Multiband::new(p, 48_000);
        for b in buf.chunks_mut(300) {
            m.process(b);
        }
        m.latency()
    }

    #[test]
    fn with_nothing_compressing_the_bands_sum_back_to_the_level_it_was() {
        for hz in [60.0, 400.0, 2500.0, 9000.0] {
            let clean = tone(48_000, 1.0, hz, 0.3);
            let mut buf = clean.clone();
            run(&flat(), &mut buf);
            let (a, b) = (rms(&buf[buf.len() / 2..]), rms(&clean[clean.len() / 2..]));
            assert!((db(a) - db(b)).abs() < 0.2, "{hz} Hz: {} dB", db(a) - db(b));
        }
    }

    #[test]
    fn a_band_compresses_only_its_own_frequencies() {
        let mut p = flat();
        p.set("b1_threshold", -40.0);
        p.set("b1_ratio", 10.0);
        let mut low = tone(48_000, 1.0, 60.0, 0.5);
        let mut high = tone(48_000, 1.0, 3000.0, 0.5);
        let (l0, h0) = (rms(&low), rms(&high));
        run(&p, &mut low);
        run(&p, &mut high);
        assert!(db(rms(&low[low.len() / 2..])) < db(l0) - 10.0);
        assert!((db(rms(&high[high.len() / 2..])) - db(h0)).abs() < 0.5);
    }

    #[test]
    fn solo_plays_one_band_and_latency_holds_with_the_limiter_off() {
        let mut p = flat();
        p.set("b4_solo", 1.0);
        let mut low = tone(48_000, 1.0, 80.0, 0.5);
        run(&p, &mut low);
        assert!(rms(&low[low.len() / 2..]) < 0.01);
        let on = Multiband::new(&defaults(ID), 48_000).latency();
        assert!(on > 0);
        assert_eq!(Multiband::new(&flat(), 48_000).latency(), on);
    }
}
