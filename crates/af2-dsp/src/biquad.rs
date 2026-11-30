// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Second-order IIR sections with the well-known "Audio EQ Cookbook"
//! (Robert Bristow-Johnson) coefficient formulas.

use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    LowPass,
    HighPass,
    Peak,
    LowShelf,
    HighShelf,
    Notch,
    BandPass,
}

/// Memory below this (about -600 dBFS) is taken as silence.
pub const FLUSH: f64 = 1e-30;

/// The memory `[x1, x2, y1, y2]`, or zeros once all of it has died away
/// under [`FLUSH`], so a tail ends in true silence instead of a stream
/// of denormal numbers (each costs the CPU a hundred times a normal one,
/// and they pass on to every effect after this one). All together:
/// zeroing one value alone as it crosses the line feeds the section a
/// step, which a low, resonant section can ring on for seconds.
#[inline(always)]
fn flush(m: [f64; 4]) -> [f64; 4] {
    if m.iter().all(|v| v.abs() < FLUSH) {
        [0.0; 4]
    } else {
        m
    }
}

/// One section. It runs as a trapezoidal state-variable filter (after
/// Andrew Simper's published "linear trap" SVF) with the response of the
/// normalised coefficients it is given: its memory is two integrators'
/// levels, which mean the same whatever the tuning, so a filter retuned
/// while sound plays (a drag, automation) just carries on. A direct
/// form keeps sums worked out with the old coefficients and rings out
/// the mismatch: a notch at 30 Hz, Q 30, moved every block rang some
/// 90 dB over its input.
/// The SVF's memory, zeroed once both have died away (as [`flush`]).
#[inline(always)]
fn flush2(s: [f64; 2]) -> [f64; 2] {
    if s[0].abs() < FLUSH && s[1].abs() < FLUSH {
        [0.0; 2]
    } else {
        s
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    /// The SVF's gains and its output mix of input, band and low.
    g: [f64; 3],
    mix: [f64; 3],
    /// The integrators' memory.
    s: [f64; 2],
    /// Coefficients the SVF cannot take (a pole at or past z = 1 or
    /// z = -1; no stable design has one) run in direct form I, with its
    /// memory of the last two inputs and outputs.
    direct: bool,
    m: [f64; 4],
}

/// The SVF's gains and output mix for normalised coefficients, or None
/// when it cannot take them. Its denominator is 1 + g(g + k) = d with
/// g = tan(w/2): from the section's own, 1 + a1 + a2 = 4g^2/d and
/// 1 - a1 + a2 = 4/d. The input carries (1, a1, a2) of the numerator,
/// the band output g/d (1, 0, -1), the low output g^2/d (1, 2, 1).
fn svf_of(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Option<([f64; 3], [f64; 3])> {
    let p = 1.0 + a1 + a2;
    let q = 1.0 - a1 + a2;
    if !(p > 1e-300 && q > 1e-300 && p.is_finite() && q.is_finite()) {
        return None;
    }
    let g = (p / q).sqrt();
    let d = 4.0 / q;
    let g1 = 1.0 / d;
    let (band, low) = (g / d, g * g / d);
    let m0 = (b0 - b1 + b2) / q;
    let m1 = (b0 - b2 - m0 * (1.0 - a2)) / (2.0 * band);
    let m2 = (b1 - m0 * a1) / (2.0 * low);
    Some(([g1, g * g1, g * g * g1], [m0, m1, m2]))
}

impl Biquad {
    /// `freq` in Hz, `q` the quality factor, `gain_db` for peak and shelves.
    /// The frequency is kept to 0.475 of the rate: nearer Nyquist the
    /// cookbook's bandwidth (`sin w0 / 2Q`) shrinks to nothing, so a band
    /// set above it rang on for many seconds and a retune kicked out a
    /// loud burst. Every usual setting is as it was (20 kHz at 44.1 kHz
    /// is 0.454).
    pub fn new(kind: Kind, rate: f64, freq: f64, q: f64, gain_db: f64) -> Self {
        let freq = freq.clamp(1.0, rate * 0.475);
        let q = q.max(0.01);
        let w0 = 2.0 * PI * freq / rate;
        let (sn, cs) = w0.sin_cos();
        let alpha = sn / (2.0 * q);
        let a = 10f64.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            Kind::LowPass => (
                (1.0 - cs) / 2.0,
                1.0 - cs,
                (1.0 - cs) / 2.0,
                1.0 + alpha,
                -2.0 * cs,
                1.0 - alpha,
            ),
            Kind::HighPass => (
                (1.0 + cs) / 2.0,
                -(1.0 + cs),
                (1.0 + cs) / 2.0,
                1.0 + alpha,
                -2.0 * cs,
                1.0 - alpha,
            ),
            Kind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            Kind::Notch => (1.0, -2.0 * cs, 1.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            Kind::Peak => (
                1.0 + alpha * a,
                -2.0 * cs,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cs,
                1.0 - alpha / a,
            ),
            Kind::LowShelf => {
                let k = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cs + k),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
                    a * ((a + 1.0) - (a - 1.0) * cs - k),
                    (a + 1.0) + (a - 1.0) * cs + k,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cs),
                    (a + 1.0) + (a - 1.0) * cs - k,
                )
            }
            Kind::HighShelf => {
                let k = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cs + k),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
                    a * ((a + 1.0) + (a - 1.0) * cs - k),
                    (a + 1.0) - (a - 1.0) * cs + k,
                    2.0 * ((a - 1.0) - (a + 1.0) * cs),
                    (a + 1.0) - (a - 1.0) * cs - k,
                )
            }
        };
        Biquad::from_coeffs(b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0)
    }

    /// Normalised coefficients (a0 = 1).
    pub fn from_coeffs(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        let mut b = Biquad {
            b0,
            b1,
            b2,
            a1,
            a2,
            ..Biquad::default()
        };
        b.tune();
        b
    }

    /// Works out the SVF's gains from the coefficients.
    fn tune(&mut self) {
        match svf_of(self.b0, self.b1, self.b2, self.a1, self.a2) {
            Some((g, mix)) => {
                self.g = g;
                self.mix = mix;
                self.direct = false;
            }
            None => self.direct = true,
        }
    }

    /// Takes another section's coefficients, keeping this one's state,
    /// so a filter can be retuned while it plays without a click.
    pub fn set_coeffs_from(&mut self, o: &Biquad) {
        self.b0 = o.b0;
        self.b1 = o.b1;
        self.b2 = o.b2;
        self.a1 = o.a1;
        self.a2 = o.a2;
        self.g = o.g;
        self.mix = o.mix;
        self.direct = o.direct;
    }

    pub fn clear(&mut self) {
        self.s = [0.0; 2];
        self.m = [0.0; 4];
    }

    /// One sample through the section.
    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        if self.direct {
            let [x1, x2, y1, y2] = self.m;
            let y = self.b0 * x + self.b1 * x1 + self.b2 * x2 - self.a1 * y1 - self.a2 * y2;
            self.m = flush([x, x1, y, y1]);
            return y;
        }
        let [g1, g2, g3] = self.g;
        let [s1, s2] = self.s;
        let v3 = x - s2;
        let v1 = g1 * s1 + g2 * v3;
        let v2 = s2 + g2 * s1 + g3 * v3;
        self.s = flush2([2.0 * v1 - s1, 2.0 * v2 - s2]);
        self.mix[0] * x + self.mix[1] * v1 + self.mix[2] * v2
    }

    pub fn run(&mut self, data: &mut [f32]) {
        for s in data {
            *s = self.process(*s as f64) as f32;
        }
    }

    /// Runs two sections with the same coefficients over two channels in
    /// one pass. The two recursions are independent, so the CPU overlaps
    /// them: about twice as fast as running each channel on its own.
    #[inline]
    pub fn run_pair(a: &mut Biquad, b: &mut Biquad, l: &mut [f32], r: &mut [f32]) {
        if !a.direct && !b.direct {
            let [g1, g2, g3] = a.g;
            let [m0, m1, m2] = a.mix;
            let [mut a1, mut a2] = a.s;
            let [mut b1, mut b2] = b.s;
            for (x, y) in l.iter_mut().zip(r.iter_mut()) {
                let xl = *x as f64;
                let xr = *y as f64;
                let (al3, bl3) = (xl - a2, xr - b2);
                let av1 = g1 * a1 + g2 * al3;
                let bv1 = g1 * b1 + g2 * bl3;
                let av2 = a2 + g2 * a1 + g3 * al3;
                let bv2 = b2 + g2 * b1 + g3 * bl3;
                a1 = 2.0 * av1 - a1;
                b1 = 2.0 * bv1 - b1;
                a2 = 2.0 * av2 - a2;
                b2 = 2.0 * bv2 - b2;
                *x = (m0 * xl + m1 * av1 + m2 * av2) as f32;
                *y = (m0 * xr + m1 * bv1 + m2 * bv2) as f32;
            }
            // Flushed once a block here (per sample would slow this loop
            // by half): a dying tail reaches true zero within a block.
            a.s = flush2([a1, a2]);
            b.s = flush2([b1, b2]);
            return;
        }
        if a.direct != b.direct {
            // Not met (the two sides are tuned alike); one at a time.
            for (x, y) in l.iter_mut().zip(r.iter_mut()) {
                *x = a.process(*x as f64) as f32;
                *y = b.process(*y as f64) as f32;
            }
            return;
        }
        let (b0, b1, b2, a1, a2) = (a.b0, a.b1, a.b2, a.a1, a.a2);
        let [mut ax1, mut ax2, mut ay1, mut ay2] = a.m;
        let [mut bx1, mut bx2, mut by1, mut by2] = b.m;
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            let xl = *x as f64;
            let xr = *y as f64;
            let yl = b0 * xl + b1 * ax1 + b2 * ax2 - a1 * ay1 - a2 * ay2;
            let yr = b0 * xr + b1 * bx1 + b2 * bx2 - a1 * by1 - a2 * by2;
            (ax2, ax1, ay2, ay1) = (ax1, xl, ay1, yl);
            (bx2, bx1, by2, by1) = (bx1, xr, by1, yr);
            *x = yl as f32;
            *y = yr as f32;
        }
        // Flushed once a block here (per sample would slow this loop by
        // half): a dying tail reaches true zero within a block of it.
        a.m = flush([ax1, ax2, ay1, ay2]);
        b.m = flush([bx1, bx2, by1, by2]);
    }

    /// True when the section passes sound unchanged (a shelf or peak at 0 dB).
    pub fn is_identity(&self) -> bool {
        (self.b0 - 1.0).abs() < 1e-12
            && (self.b1 - self.a1).abs() < 1e-12
            && (self.b2 - self.a2).abs() < 1e-12
    }

    /// Magnitude response in dB at `freq`, for drawing EQ curves.
    pub fn response_db(&self, rate: f64, freq: f64) -> f64 {
        let w = 2.0 * PI * freq / rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        let mag2 = (nr * nr + ni * ni) / (dr * dr + di * di).max(1e-30);
        10.0 * mag2.max(1e-30).log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_have_the_right_shape() {
        let fs = 48_000.0;
        let lp = Biquad::new(
            Kind::LowPass,
            fs,
            1000.0,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
        );
        assert!(lp.response_db(fs, 50.0).abs() < 0.1);
        assert!((lp.response_db(fs, 1000.0) + 3.01).abs() < 0.1);
        assert!(lp.response_db(fs, 10_000.0) < -35.0);
        let pk = Biquad::new(Kind::Peak, fs, 2000.0, 1.0, 6.0);
        assert!((pk.response_db(fs, 2000.0) - 6.0).abs() < 0.05);
        let ls = Biquad::new(
            Kind::LowShelf,
            fs,
            200.0,
            std::f64::consts::FRAC_1_SQRT_2,
            -6.0,
        );
        assert!((ls.response_db(fs, 20.0) + 6.0).abs() < 0.2);
        let nt = Biquad::new(Kind::Notch, fs, 60.0, 10.0, 0.0);
        assert!(nt.response_db(fs, 60.0) < -40.0);
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut s = 0x1357_9bdfu32;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as f32 / u32::MAX as f32 - 0.5
            })
            .collect()
    }

    /// The textbook transposed direct form II, as the sections ran before.
    fn direct(b: &Biquad, x: &[f32]) -> Vec<f32> {
        let (mut z1, mut z2) = (0.0f64, 0.0f64);
        x.iter()
            .map(|&v| {
                let v = v as f64;
                let y = b.b0 * v + z1;
                z1 = b.b1 * v - b.a1 * y + z2;
                z2 = b.b2 * v - b.a2 * y;
                y as f32
            })
            .collect()
    }

    #[test]
    fn sections_sound_as_the_direct_form_did() {
        let x = noise(48_000);
        let kinds = [
            Kind::LowPass,
            Kind::HighPass,
            Kind::Peak,
            Kind::LowShelf,
            Kind::HighShelf,
            Kind::Notch,
            Kind::BandPass,
        ];
        for fs in [22_050.0, 48_000.0, 192_000.0] {
            for kind in kinds {
                for (f, q, g) in [(5.0, 0.7, 0.0), (40.0, 30.0, -9.0), (1000.0, 2.0, 6.0), (16_000.0, 0.5, 3.0)] {
                    let b = Biquad::new(kind, fs, f, q, g);
                    let want = direct(&b, &x);
                    let mut one = b;
                    let got: Vec<f32> = x.iter().map(|v| one.process(*v as f64) as f32).collect();
                    let (mut l, mut r) = (x.clone(), x.clone());
                    let (mut pl, mut pr) = (b, b);
                    for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                        Biquad::run_pair(&mut pl, &mut pr, cl, cr);
                    }
                    for (k, w) in want.iter().enumerate() {
                        let tol = 1e-5 * w.abs().max(1.0);
                        assert!((got[k] - w).abs() < tol, "{kind:?} {f} at {fs}: {k}");
                        assert!((l[k] - w).abs() < tol && (r[k] - w).abs() < tol);
                    }
                }
            }
        }
    }

    #[test]
    fn a_retuned_section_carries_on_where_the_direct_form_rang() {
        // A narrow notch moved to a random place every 480 frames: the
        // direct form rang out tens of thousands of times its input.
        let x = noise(192_000);
        let mut s = 7u32;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            f64::from(s) / f64::from(u32::MAX)
        };
        let mut b = Biquad::default();
        let mut peak = 0.0f64;
        for (i, v) in x.iter().enumerate() {
            if i % 480 == 0 {
                let f = 20.0 * 1000f64.powf(rnd());
                b.set_coeffs_from(&Biquad::new(Kind::Notch, 192_000.0, f, 1.0 + 59.0 * rnd(), 0.0));
            }
            peak = peak.max(b.process(*v as f64).abs());
        }
        assert!(peak < 2.0, "{peak}");
    }

    #[test]
    fn a_dying_tail_ends_in_true_zero() {
        for q in [0.52, 0.71, 1.93, 8.0] {
            let mut b = Biquad::new(Kind::LowPass, 44_100.0, 43.0, q, 0.0);
            for i in 0..4410 {
                b.process(if (i / 100) % 2 == 0 { 1.0 } else { -1.0 });
            }
            let mut last = 0;
            for i in 0..44_100 * 20 {
                let y = b.process(0.0) as f32;
                assert!(!y.is_subnormal(), "Q {q}: denormal at {i}");
                if y != 0.0 {
                    last = i;
                }
            }
            assert!(last < 44_100 * 6, "Q {q}: still sounding at {last}");
        }
    }
}
