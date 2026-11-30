// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Second-order filter sections with the curves of Robert
//! Bristow-Johnson's public "Audio EQ Cookbook", for the effects' tone
//! controls, crossovers and band limits.

use std::f64::consts::PI;

/// The cookbook's filter shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    LowPass,
    HighPass,
    /// Constant 0 dB peak gain.
    BandPass,
    Notch,
    AllPass,
    Peak,
    LowShelf,
    HighShelf,
}

/// The highest a section is tuned, as a fraction of the sample rate.
/// Nearer Nyquist the cookbook's bandwidth (`sin w0 / 2Q`) shrinks to
/// nothing: a bell set above Nyquist (20 kHz at 22.05 kHz) became a
/// resonator with a Q in the hundred thousands that rang for a minute,
/// and a crossover or pass filter's poles sat so near the unit circle
/// that a retune kicked out a burst tens of dB loud. 0.475 keeps every
/// usual setting as it was (20 kHz at 44.1 kHz is 0.454).
pub const MAX_FREQ: f64 = 0.475;

/// Normalised coefficients (a0 = 1) of one section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coeffs {
    /// Passes everything as it is.
    pub const FLAT: Coeffs = Coeffs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// A cookbook section at `freq` Hz. `q` is the quality factor (for
    /// the shelves too, as the cookbook's Q form), `gain_db` is used by
    /// Peak and the shelves. The frequency is kept below Nyquist (at
    /// most [`MAX_FREQ`] of the rate).
    pub fn new(shape: Shape, rate: u32, freq: f64, q: f64, gain_db: f64) -> Coeffs {
        let fs = f64::from(rate.max(1));
        let f = freq.clamp(1e-3, fs * MAX_FREQ);
        let q = if q > 1e-6 { q } else { 1e-6 };
        let w0 = 2.0 * PI * f / fs;
        let (sw, cw) = w0.sin_cos();
        let alpha = sw / (2.0 * q);
        let a = 10f64.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match shape {
            Shape::LowPass => (
                (1.0 - cw) / 2.0,
                1.0 - cw,
                (1.0 - cw) / 2.0,
                1.0 + alpha,
                -2.0 * cw,
                1.0 - alpha,
            ),
            Shape::HighPass => (
                (1.0 + cw) / 2.0,
                -(1.0 + cw),
                (1.0 + cw) / 2.0,
                1.0 + alpha,
                -2.0 * cw,
                1.0 - alpha,
            ),
            Shape::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cw, 1.0 - alpha),
            Shape::Notch => (1.0, -2.0 * cw, 1.0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha),
            Shape::AllPass => (
                1.0 - alpha,
                -2.0 * cw,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cw,
                1.0 - alpha,
            ),
            Shape::Peak => (
                1.0 + alpha * a,
                -2.0 * cw,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cw,
                1.0 - alpha / a,
            ),
            Shape::LowShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cw + s),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cw),
                    a * ((a + 1.0) - (a - 1.0) * cw - s),
                    (a + 1.0) + (a - 1.0) * cw + s,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cw),
                    (a + 1.0) + (a - 1.0) * cw - s,
                )
            }
            Shape::HighShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cw + s),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cw),
                    a * ((a + 1.0) + (a - 1.0) * cw - s),
                    (a + 1.0) - (a - 1.0) * cw + s,
                    2.0 * ((a - 1.0) - (a + 1.0) * cw),
                    (a + 1.0) - (a - 1.0) * cw - s,
                )
            }
        };
        Coeffs {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// The same section with its output scaled by `g`.
    pub fn scaled(self, g: f64) -> Coeffs {
        Coeffs {
            b0: self.b0 * g,
            b1: self.b1 * g,
            b2: self.b2 * g,
            ..self
        }
    }

    /// The gain at `freq` Hz, in dB.
    pub fn response_db(&self, rate: u32, freq: f64) -> f64 {
        let w = 2.0 * PI * freq / f64::from(rate.max(1));
        // H(z) at z = e^{jw}: evaluate numerator and denominator in z^-1.
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        let mag2 = (nr * nr + ni * ni) / (dr * dr + di * di).max(1e-300);
        10.0 * mag2.max(1e-300).log10()
    }
}

/// One section with its memory (transposed direct form II, in f64).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Biquad {
    c: Coeffs,
    z1: f64,
    z2: f64,
    /// The section passes sound as it is (a shelf or bell at 0 dB, or
    /// flat): with its memory clear it is skipped, which gives exactly
    /// what running it would (y = x, and the memory stays zero).
    flat: bool,
}

/// Whether coefficients make the section pass sound as it is.
fn is_flat(c: &Coeffs) -> bool {
    c.b0 == 1.0 && c.b1 == c.a1 && c.b2 == c.a2
}

impl Biquad {
    pub fn new(c: Coeffs) -> Self {
        Biquad {
            c,
            z1: 0.0,
            z2: 0.0,
            flat: is_flat(&c),
        }
    }

    /// One sample through the section.
    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        if self.flat && self.z1 == 0.0 && self.z2 == 0.0 {
            return x;
        }
        let x = f64::from(x);
        let c = &self.c;
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        // Keep denormals from slowing the processor down: once the whole
        // memory has died away, it is zero. Both together: zeroing one
        // alone, as each crosses the line, feeds the section a step that
        // can ring on round the line for seconds (a low, resonant
        // section's two memories nearly cancel).
        if self.z1.abs() < 1e-30 && self.z2.abs() < 1e-30 {
            self.z1 = 0.0;
            self.z2 = 0.0;
        }
        y as f32
    }

    /// Forgets the memory.
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    /// New coefficients, keeping the memory (for smooth changes).
    pub fn set(&mut self, c: Coeffs) {
        self.c = c;
        self.flat = is_flat(&c);
    }

    pub fn coeffs(&self) -> Coeffs {
        self.c
    }
}

/// The same section on both sides of interleaved stereo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StereoBiquad {
    pub l: Biquad,
    pub r: Biquad,
}

impl StereoBiquad {
    pub fn new(c: Coeffs) -> Self {
        StereoBiquad {
            l: Biquad::new(c),
            r: Biquad::new(c),
        }
    }

    pub fn set(&mut self, c: Coeffs) {
        self.l.set(c);
        self.r.set(c);
    }

    /// Interleaved stereo frames, in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        for f in buf.as_chunks_mut::<2>().0 {
            f[0] = self.l.run(f[0]);
            f[1] = self.r.run(f[1]);
        }
    }

    pub fn reset(&mut self) {
        self.l.reset();
        self.r.reset();
    }
}

/// A section that is retuned while it plays (a filter's frequency
/// dragged or automated), run as a trapezoidal state-variable filter
/// (after Andrew Simper's published "linear trap" SVF) with the same
/// response as [`Biquad`] for any [`Coeffs`].
///
/// Why: a transposed direct form keeps sums worked out with the old
/// coefficients, so a sudden retune of a narrow or low section rings out
/// the mismatch; a notch at 30 Hz, Q 30, moved every block rang some
/// 90 dB over its input. The SVF's memory is two integrators' levels,
/// which mean the same whatever the tuning, so a jump just carries on.
/// It costs a few more multiplies a sample, so fixed filters stay
/// [`Biquad`]s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Svf {
    c: Coeffs,
    /// The SVF's gains and the output mix of input, band and low.
    g1: f64,
    g2: f64,
    g3: f64,
    m0: f64,
    m1: f64,
    m2: f64,
    /// The integrators' memory.
    s1: f64,
    s2: f64,
    /// Coefficients the SVF cannot take (a pole at or past z = 1 or
    /// z = -1; no stable design has one) run as a direct form instead.
    direct: Option<Biquad>,
}

impl Svf {
    pub fn new(c: Coeffs) -> Self {
        let mut s = Svf {
            c,
            g1: 0.0,
            g2: 0.0,
            g3: 0.0,
            m0: 1.0,
            m1: 0.0,
            m2: 0.0,
            s1: 0.0,
            s2: 0.0,
            direct: None,
        };
        s.set(c);
        s
    }

    /// New coefficients, keeping the memory (a retune while it plays).
    pub fn set(&mut self, c: Coeffs) {
        self.c = c;
        // The SVF's denominator is 1 + g(g + k) = d with g = tan(w/2);
        // from the section's own, 1 + a1 + a2 = 4g^2/d, 1 - a1 + a2 = 4/d.
        let p = 1.0 + c.a1 + c.a2;
        let q = 1.0 - c.a1 + c.a2;
        if !(p > 1e-300 && q > 1e-300 && p.is_finite() && q.is_finite()) {
            let mut b = self.direct.unwrap_or(Biquad::new(c));
            b.set(c);
            self.direct = Some(b);
            return;
        }
        self.direct = None;
        let g = (p / q).sqrt();
        let d = 4.0 / q;
        self.g1 = 1.0 / d;
        self.g2 = g * self.g1;
        self.g3 = g * self.g2;
        // The output mix that gives the section's numerator: the input
        // carries (1, a1, a2), the band g/d (1, 0, -1), the low
        // g^2/d (1, 2, 1).
        let (band, low) = (g / d, g * g / d);
        self.m0 = (c.b0 - c.b1 + c.b2) / q;
        self.m1 = (c.b0 - c.b2 - self.m0 * (1.0 - c.a2)) / (2.0 * band);
        self.m2 = (c.b1 - self.m0 * c.a1) / (2.0 * low);
    }

    pub fn coeffs(&self) -> Coeffs {
        self.c
    }

    /// One sample through the section.
    #[inline]
    pub fn run(&mut self, x: f32) -> f32 {
        if let Some(b) = &mut self.direct {
            return b.run(x);
        }
        let x = f64::from(x);
        let v3 = x - self.s2;
        let v1 = self.g1 * self.s1 + self.g2 * v3;
        let v2 = self.s2 + self.g2 * self.s1 + self.g3 * v3;
        self.s1 = 2.0 * v1 - self.s1;
        self.s2 = 2.0 * v2 - self.s2;
        // Both together once died away (see `Biquad::run`).
        if self.s1.abs() < 1e-30 && self.s2.abs() < 1e-30 {
            self.s1 = 0.0;
            self.s2 = 0.0;
        }
        (self.m0 * x + self.m1 * v1 + self.m2 * v2) as f32
    }

    /// Forgets the memory.
    pub fn reset(&mut self) {
        self.s1 = 0.0;
        self.s2 = 0.0;
        if let Some(b) = &mut self.direct {
            b.reset();
        }
    }
}

/// An [`Svf`] on both sides of interleaved stereo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StereoSvf {
    pub l: Svf,
    pub r: Svf,
}

impl StereoSvf {
    pub fn new(c: Coeffs) -> Self {
        StereoSvf {
            l: Svf::new(c),
            r: Svf::new(c),
        }
    }

    pub fn set(&mut self, c: Coeffs) {
        self.l.set(c);
        self.r.set(c);
    }

    /// Interleaved stereo frames, in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        for f in buf.as_chunks_mut::<2>().0 {
            f[0] = self.l.run(f[0]);
            f[1] = self.r.run(f[1]);
        }
    }

    pub fn reset(&mut self) {
        self.l.reset();
        self.r.reset();
    }
}

/// The Q of each second-order section of a Butterworth filter of order
/// `2 * sections`: 1 / (2 sin((2k + 1) pi / (2n))).
pub fn butterworth_qs(sections: usize) -> Fixed<f64, 8> {
    let n = (2 * sections) as f64;
    (0..sections)
        .map(|k| 1.0 / (2.0 * ((2 * k + 1) as f64 * PI / (2.0 * n)).sin()))
        .collect()
}

/// A value to fill a [`Fixed`]'s unused places with.
pub trait Blank: Copy {
    const BLANK: Self;
}

impl Blank for f64 {
    const BLANK: Self = 0.0;
}

impl Blank for realfft::num_complex::Complex64 {
    const BLANK: Self = realfft::num_complex::Complex64::new(0.0, 0.0);
}

impl<A: Blank, B: Blank> Blank for (A, B) {
    const BLANK: Self = (A::BLANK, B::BLANK);
}

impl Blank for Coeffs {
    /// A section that passes the sound through.
    const BLANK: Self = Coeffs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };
}

/// A list of at most `N` values kept inline rather than on the heap, so
/// filter designs can be worked out on the audio thread (an `update`)
/// without allocating. Reads as a slice. Pushing past `N` is a bug in the
/// caller (the designs' sizes are bounded); it panics in debug builds and
/// drops the value in release.
#[derive(Debug, Clone, Copy)]
pub struct Fixed<T: Blank, const N: usize> {
    v: [T; N],
    n: usize,
}

impl<T: Blank, const N: usize> Fixed<T, N> {
    pub const fn new() -> Self {
        Fixed { v: [T::BLANK; N], n: 0 }
    }

    /// Sorts in place, keeping equal values in their order (insertion
    /// sort: no scratch space, and these lists are short).
    pub fn sort_stable_by(&mut self, mut less: impl FnMut(&T, &T) -> bool) {
        let s = &mut self.v[..self.n];
        for i in 1..s.len() {
            let mut j = i;
            while j > 0 && less(&s[j], &s[j - 1]) {
                s.swap(j, j - 1);
                j -= 1;
            }
        }
    }

    pub fn push(&mut self, x: T) {
        debug_assert!(self.n < N, "Fixed list full ({N})");
        if self.n < N {
            self.v[self.n] = x;
            self.n += 1;
        }
    }
}

impl<T: Blank, const N: usize> Default for Fixed<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Blank, const N: usize> std::ops::Deref for Fixed<T, N> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.v[..self.n]
    }
}

impl<T: Blank, const N: usize> FromIterator<T> for Fixed<T, N> {
    fn from_iter<I: IntoIterator<Item = T>>(it: I) -> Self {
        let mut f = Self::new();
        f.extend(it);
        f
    }
}

impl<T: Blank, const N: usize> Extend<T> for Fixed<T, N> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, it: I) {
        for x in it {
            self.push(x);
        }
    }
}

impl<T: Blank, const N: usize> IntoIterator for Fixed<T, N> {
    type Item = T;
    type IntoIter = std::iter::Take<std::array::IntoIter<T, N>>;
    fn into_iter(self) -> Self::IntoIter {
        self.v.into_iter().take(self.n)
    }
}

impl<'a, T: Blank, const N: usize> IntoIterator for &'a Fixed<T, N> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookbook_curves_land_where_they_should() {
        let r = 48_000;
        let lp = Coeffs::new(
            Shape::LowPass,
            r,
            1000.0,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
        );
        assert!((lp.response_db(r, 1000.0) + 3.01).abs() < 0.05);
        assert!(lp.response_db(r, 20.0).abs() < 0.01);
        let pk = Coeffs::new(Shape::Peak, r, 1000.0, 1.0, 6.0);
        assert!((pk.response_db(r, 1000.0) - 6.0).abs() < 0.01);
        let ls = Coeffs::new(Shape::LowShelf, r, 200.0, 0.7, -9.0);
        assert!((ls.response_db(r, 10.0) + 9.0).abs() < 0.1);
        assert!(ls.response_db(r, 15_000.0).abs() < 0.1);
        let hs = Coeffs::new(Shape::HighShelf, r, 3000.0, 0.7, 4.0);
        assert!((hs.response_db(r, 20_000.0) - 4.0).abs() < 0.2);
        let bp = Coeffs::new(Shape::BandPass, r, 2000.0, 2.0, 0.0);
        assert!(bp.response_db(r, 2000.0).abs() < 0.01);
    }

    #[test]
    fn butterworth_qs_match_the_known_values() {
        let q = butterworth_qs(2);
        assert!((q[0] - 1.3066).abs() < 1e-3 && (q[1] - 0.5412).abs() < 1e-3);
        assert!((butterworth_qs(1)[0] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9);
    }

    #[test]
    fn a_section_filters_samples() {
        let mut b = Biquad::new(Coeffs::new(Shape::HighPass, 48_000, 100.0, 0.707, 0.0));
        let mut y = 0.0;
        for _ in 0..48_000 {
            y = b.run(1.0);
        }
        assert!(y.abs() < 1e-4, "DC is removed: {y}");
        let mut f = Biquad::new(Coeffs::FLAT);
        assert_eq!(f.run(0.3), 0.3);
    }

    /// Samples until an impulse's ring falls 100 dB below its peak.
    fn ring_frames(c: Coeffs) -> usize {
        let mut b = Biquad::new(c);
        let mut peak = 0.0f32;
        let mut last = 0;
        for i in 0..2_000_000 {
            let y = b.run(if i == 0 { 1.0 } else { 0.0 }).abs();
            peak = peak.max(y);
            if y > peak * 1e-5 {
                last = i;
            }
        }
        last
    }

    #[test]
    fn a_band_set_above_nyquist_does_not_ring_for_ever() {
        // A bell at 20 kHz, Q 100, +24 dB on 22.05 kHz audio: tuned at the
        // old limit (0.4999 of the rate) it took some ten minutes to fall
        // 100 dB; now about a second and a half.
        let c = Coeffs::new(Shape::Peak, 22_050, 20_000.0, 100.0, 24.0);
        assert!(ring_frames(c) < 2 * 22_050, "{} frames", ring_frames(c));
        // Usual settings are untouched: 20 kHz at 44.1 kHz is below the limit.
        let at = |rate: u32, f: f64| Coeffs::new(Shape::Peak, rate, f, 2.0, 6.0);
        assert!(20_000.0 < 44_100.0 * MAX_FREQ && 20_000.0 < 48_000.0 * MAX_FREQ);
        assert!((at(44_100, 20_000.0).response_db(44_100, 20_000.0) - 6.0).abs() < 0.01);
    }

    #[test]
    fn a_dying_tail_reaches_true_zero_with_no_denormals() {
        // A low, resonant section: its two memories nearly cancel, and
        // zeroing them one at a time as each crossed the flush line made
        // it ring on at about 1e-33 for seconds.
        for q in [0.52, 0.71, 1.93, 8.0] {
            let mut b = Biquad::new(Coeffs::new(Shape::LowPass, 44_100, 43.0, q, 0.0));
            for i in 0..4410 {
                b.run(if (i / 100) % 2 == 0 { 1.0 } else { -1.0 });
            }
            let mut nonzero = 0;
            for i in 0..44_100 * 20 {
                let y = b.run(0.0);
                assert!(!y.is_subnormal(), "Q {q}: denormal at {i}");
                if y != 0.0 {
                    nonzero = i;
                }
            }
            assert!(nonzero < 44_100 * 6, "Q {q}: still sounding at frame {nonzero}");
            assert_eq!((b.z1, b.z2), (0.0, 0.0));
        }
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut s = 0x2468_ace1u32;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as f32 / u32::MAX as f32 - 0.5
            })
            .collect()
    }

    #[test]
    fn the_svf_sounds_the_same_as_the_direct_form() {
        let x = noise(48_000);
        let shapes = [
            Shape::LowPass,
            Shape::HighPass,
            Shape::BandPass,
            Shape::Notch,
            Shape::AllPass,
            Shape::Peak,
            Shape::LowShelf,
            Shape::HighShelf,
        ];
        let settings = [
            (10.0, 0.7, 6.0),
            (40.0, 30.0, -12.0),
            (1000.0, 2.0, 9.0),
            (20_000.0, 0.5, -3.0),
        ];
        for rate in [22_050, 48_000, 192_000] {
            for shape in shapes {
                for (f, q, g) in settings {
                    let c = Coeffs::new(shape, rate, f, q, g);
                    let (mut a, mut b) = (Biquad::new(c), Svf::new(c));
                    let worst = x
                        .iter()
                        .fold(0.0f32, |m, v| m.max((a.run(*v) - b.run(*v)).abs()));
                    assert!(worst < 1e-5, "{shape:?} {f} Hz Q {q} at {rate}: {worst:e}");
                }
            }
        }
        // A first-order section (a pole at zero) and a flat one.
        let k = (PI * 300.0 / 48_000.0).tan();
        let c = Coeffs {
            b0: k / (1.0 + k),
            b1: k / (1.0 + k),
            b2: 0.0,
            a1: (k - 1.0) / (k + 1.0),
            a2: 0.0,
        };
        let (mut a, mut b) = (Biquad::new(c), Svf::new(c));
        assert!(x.iter().all(|v| (a.run(*v) - b.run(*v)).abs() < 1e-5));
        let mut flat = Svf::new(Coeffs::FLAT);
        assert!(x.iter().all(|v| (flat.run(*v) - *v).abs() < 1e-7));
    }

    #[test]
    fn a_retuned_svf_carries_on_where_the_direct_form_rings_out() {
        // Retuned to a random frequency and Q every 480 frames: the
        // transposed direct form rang far over its input; the SVF stays
        // near it.
        let x = noise(192_000);
        let mut s = 99u32;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            f64::from(s) / f64::from(u32::MAX)
        };
        for shape in [Shape::Notch, Shape::LowPass, Shape::HighPass, Shape::Peak] {
            let (mut a, mut b) = (Biquad::new(Coeffs::FLAT), Svf::new(Coeffs::FLAT));
            let (mut pa, mut pb) = (0.0f32, 0.0f32);
            for (i, v) in x.iter().enumerate() {
                if i % 480 == 0 {
                    let f = 20.0 * 1000f64.powf(rnd());
                    let c = Coeffs::new(shape, 192_000, f, 1.0 + 59.0 * rnd(), -12.0);
                    a.set(c);
                    b.set(c);
                }
                pa = pa.max(a.run(*v).abs());
                pb = pb.max(b.run(*v).abs());
            }
            assert!(pa > 20.0, "{shape:?}: the old form rang to {pa}");
            assert!(pb < 8.0, "{shape:?}: {pb}");
        }
    }

    #[test]
    fn a_flat_section_is_skipped_and_gives_exactly_what_running_it_would() {
        let x = noise(4800);
        for c in [
            Coeffs::FLAT,
            Coeffs::new(Shape::Peak, 48_000, 1000.0, 1.0, 0.0),
            Coeffs::new(Shape::LowShelf, 48_000, 120.0, 0.7, 0.0),
            Coeffs::new(Shape::HighShelf, 48_000, 3200.0, 0.7, 0.0),
        ] {
            let mut b = Biquad::new(c);
            assert!(b.flat, "{c:?}");
            for v in &x {
                // The textbook steps, for comparison.
                let (y, z1, z2) = {
                    let xv = f64::from(*v);
                    let y = c.b0 * xv + b.z1;
                    (y as f32, c.b1 * xv - c.a1 * y + b.z2, c.b2 * xv - c.a2 * y)
                };
                assert_eq!(b.run(*v), y);
                assert_eq!((b.z1, b.z2), (z1, z2));
            }
        }
        // Turned flat while it still rings: it runs until the ring is gone.
        let mut b = Biquad::new(Coeffs::new(Shape::Peak, 48_000, 1000.0, 4.0, 12.0));
        b.run(1.0);
        b.set(Coeffs::new(Shape::Peak, 48_000, 1000.0, 4.0, 0.0));
        assert!(b.run(0.0) != 0.0);
    }
}
