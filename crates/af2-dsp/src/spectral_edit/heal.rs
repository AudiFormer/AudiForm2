// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Spectral Repair: new contents for an area of the time x frequency
//! plane, worked out from what surrounds it. Four ways:
//!
//! - **Attenuate** lowers whatever in the area stands out above the
//!   level around it (each band's level just before and after, or just
//!   below and above). Nothing is raised and the original phase stays,
//!   so the sound under a click or a cough is kept.
//! - **Replace** gives every band of the area the surrounding level, its
//!   phase carried on from just before and just after at each band's
//!   own measured frequency (a phase vocoder), so steady tones run
//!   through a gap or a dropout without a break.
//! - **Pattern** copies the stretch nearby that best matches what is
//!   around the area (for sounds that repeat: a beat, a rhythm, a
//!   pulse), each band's phase turned on so it fits where it lands.
//! - **Partials + Noise** tells the steady tones of the surroundings
//!   (bands well above the local floor) from the noise between them:
//!   tones are carried through as Replace does, and the noise is made
//!   anew at the surrounding level with random phase.
//!
//! The level references are the RMS of each band over a stretch of
//! frames (or bands) next to the area, far enough out that their
//! windows do not reach it. Their length is a share of the area's own
//! length (`surround`). `weighting` leans the result toward the side
//! before (or below) or after (or above) the area.

use std::f64::consts::PI;

use super::{last_frame, load_frame, ola_norm, Grid};
use crate::fft::fft;

/// What Spectral Repair does with the area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HealMode {
    #[default]
    Attenuate,
    Replace,
    Pattern,
    PartialsNoise,
}

/// Where the level references come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Direction {
    /// Before and after the area, in each band (time).
    #[default]
    Horizontal,
    /// Below and above the area, in each frame (frequency).
    Vertical,
    /// Both, combined (their geometric mean).
    Both,
}

/// Spectral Repair's settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heal {
    pub mode: HealMode,
    /// How much of the surroundings is used, as a share of the area's
    /// own length (1.0: as long as the area). For Pattern, how far
    /// beyond the nearest usable stretch the search goes.
    pub surround: f64,
    /// Attenuate: 0 leaves the area alone; each step halves (in dB)
    /// what is left of how far a cell stands above its surroundings.
    pub strength: f64,
    /// -1 takes only the side before (below), +1 only the side after
    /// (above), 0 both alike.
    pub weighting: f64,
    /// Attenuate and Replace: where the levels come from.
    pub direction: Direction,
}

impl Default for Heal {
    fn default() -> Heal {
        Heal {
            mode: HealMode::Attenuate,
            surround: 1.0,
            strength: 5.0,
            weighting: 0.0,
            direction: Direction::Horizontal,
        }
    }
}

/// The most frames (or bands) a level reference spans.
const MAX_REF: usize = 400;
const MAX_REF_BANDS: usize = 64;
/// Context frames either side compared by the Pattern search.
const CTX: i64 = 3;

/// The complex spectra of frames `lo..=hi` (those inside the signal).
struct Spec {
    lo: i64,
    hi: i64,
    bins: usize,
    x: Vec<(f64, f64)>,
    ok: Vec<bool>,
}

impl Spec {
    fn new(data: &[f32], lo: i64, hi: i64, win: &[f64], hop: usize) -> Spec {
        let n = win.len();
        let bins = n / 2 + 1;
        let last = last_frame(data.len(), hop);
        let count = (hi - lo + 1).max(0) as usize;
        let mut x = vec![(0.0, 0.0); count * bins];
        let mut ok = vec![false; count];
        let mut re = vec![0.0; n];
        let mut im = vec![0.0; n];
        for k in lo.max(0)..=hi.min(last) {
            load_frame(data, k, hop, win, &mut re, &mut im);
            fft(&mut re, &mut im, false);
            let row = (k - lo) as usize;
            ok[row] = true;
            for b in 0..bins {
                x[row * bins + b] = (re[b], im[b]);
            }
        }
        Spec {
            lo,
            hi,
            bins,
            x,
            ok,
        }
    }

    fn has(&self, k: i64) -> bool {
        k >= self.lo && k <= self.hi && self.ok[(k - self.lo) as usize]
    }

    fn get(&self, k: i64, b: usize) -> Option<(f64, f64)> {
        self.has(k)
            .then(|| self.x[(k - self.lo) as usize * self.bins + b])
    }

    fn mag(&self, k: i64, b: usize) -> Option<f64> {
        self.get(k, b).map(|(r, i)| r.hypot(i))
    }

    fn phase(&self, k: i64, b: usize) -> Option<f64> {
        self.get(k, b).map(|(r, i)| i.atan2(r))
    }

    /// RMS of band `b` over the frames `ks` that exist.
    fn rms_frames(&self, ks: std::ops::RangeInclusive<i64>, b: usize) -> Option<f64> {
        let (mut s, mut c) = (0.0, 0usize);
        for k in ks {
            if let Some(m) = self.mag(k, b) {
                s += m * m;
                c += 1;
            }
        }
        (c > 0).then(|| (s / c as f64).sqrt())
    }

    /// RMS of frame `k` over bands `lo..=hi` (clipped to the spectrum).
    fn rms_bands(&self, k: i64, lo: i64, hi: i64) -> Option<f64> {
        let (mut s, mut c) = (0.0, 0usize);
        for b in lo.max(0)..=hi.min(self.bins as i64 - 1) {
            if let Some(m) = self.mag(k, b as usize) {
                s += m * m;
                c += 1;
            }
        }
        (c > 0).then(|| (s / c as f64).sqrt())
    }
}

/// Wraps an angle to -pi..pi.
fn wrap(a: f64) -> f64 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

/// The weights of the side before and the side after at `f` (0 at the
/// side before, 1 at the side after), leaned by `weighting`.
fn sides(f: f64, weighting: f64) -> (f64, f64) {
    let w = weighting.clamp(-1.0, 1.0);
    ((1.0 - f) * (1.0 - w), f * (1.0 + w))
}

/// Blends the level before (`a`) and after (`z`) as [`sides`] says; one
/// side missing gives the other.
fn interp(a: Option<f64>, z: Option<f64>, f: f64, weighting: f64) -> Option<f64> {
    match (a, z) {
        (Some(a), Some(z)) => {
            let (wa, wz) = sides(f, weighting);
            let s = wa + wz;
            Some(if s < 1e-12 {
                0.5 * (a + z)
            } else {
                (a * wa + z * wz) / s
            })
        }
        (a, z) => a.or(z),
    }
}

/// Runs of `true` in `0..len`: (first, last).
fn runs(len: usize, on: impl Fn(usize) -> bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        if !on(i) {
            i += 1;
            continue;
        }
        let s = i;
        while i < len && on(i) {
            i += 1;
        }
        out.push((s, i - 1));
    }
    out
}

/// The reference length for a run `len` long.
fn ref_len(surround: f64, len: usize, max: usize) -> i64 {
    ((surround.max(0.0) * len as f64).round() as usize).clamp(2, max) as i64
}

struct Ctx<'a> {
    grid: &'a Grid,
    spec: &'a Spec,
    kmin: i64,
    kmax: i64,
    hop: usize,
    n: usize,
    bins: usize,
    /// Frames between a run and its first reference frame.
    off: i64,
    heal: Heal,
}

impl Ctx<'_> {
    fn cell(&self, k: i64, b: usize) -> usize {
        (k - self.kmin) as usize * self.bins + b
    }

    fn cells(&self) -> usize {
        (self.kmax - self.kmin + 1) as usize * self.bins
    }

    fn on(&self, k: i64, b: usize) -> bool {
        self.grid.at(k, b) > 1e-6
    }

    /// Per cell: the level from before and after it in its band.
    fn horizontal(&self) -> Vec<Option<f64>> {
        let mut out = vec![None; self.cells()];
        let frames = (self.kmax - self.kmin + 1) as usize;
        for b in 0..self.bins {
            for (s, e) in runs(frames, |i| self.on(self.kmin + i as i64, b)) {
                let (r0, r1) = (self.kmin + s as i64, self.kmin + e as i64);
                let l = ref_len(self.heal.surround, e - s + 1, MAX_REF);
                let before = self
                    .spec
                    .rms_frames(r0 - self.off - l + 1..=r0 - self.off, b);
                let after = self
                    .spec
                    .rms_frames(r1 + self.off..=r1 + self.off + l - 1, b);
                let span = (r1 - r0 + 2) as f64;
                for k in r0..=r1 {
                    let f = (k - r0 + 1) as f64 / span;
                    out[self.cell(k, b)] = interp(before, after, f, self.heal.weighting);
                }
            }
        }
        out
    }

    /// Per cell: the level from below and above it in its frame.
    fn vertical(&self) -> Vec<Option<f64>> {
        let mut out = vec![None; self.cells()];
        for k in self.kmin..=self.kmax {
            if !self.spec.has(k) {
                continue;
            }
            for (b0, b1) in runs(self.bins, |b| self.on(k, b)) {
                let l = ref_len(self.heal.surround, b1 - b0 + 1, MAX_REF_BANDS);
                let (b0, b1) = (b0 as i64, b1 as i64);
                let below = (b0 > 1)
                    .then(|| self.spec.rms_bands(k, b0 - l, b0 - 1))
                    .flatten();
                let above = (b1 + 1 < self.bins as i64)
                    .then(|| self.spec.rms_bands(k, b1 + 1, b1 + l))
                    .flatten();
                let span = (b1 - b0 + 2) as f64;
                for b in b0..=b1 {
                    let f = (b - b0 + 1) as f64 / span;
                    out[self.cell(k, b as usize)] = interp(below, above, f, self.heal.weighting);
                }
            }
        }
        out
    }

    /// The level each cell should have, from the chosen direction (the
    /// other one when the chosen has nothing to go on).
    fn targets(&self, dir: Direction) -> Vec<Option<f64>> {
        match dir {
            Direction::Horizontal => {
                let h = self.horizontal();
                if h.iter().any(Option::is_none) {
                    let v = self.vertical();
                    h.into_iter().zip(v).map(|(h, v)| h.or(v)).collect()
                } else {
                    h
                }
            }
            Direction::Vertical => {
                let v = self.vertical();
                if v.iter().any(Option::is_none) {
                    let h = self.horizontal();
                    v.into_iter().zip(h).map(|(v, h)| v.or(h)).collect()
                } else {
                    v
                }
            }
            Direction::Both => {
                let h = self.horizontal();
                let v = self.vertical();
                h.into_iter()
                    .zip(v)
                    .map(|(h, v)| match (h, v) {
                        (Some(h), Some(v)) => Some((h * v).sqrt()),
                        (h, v) => h.or(v),
                    })
                    .collect()
            }
        }
    }

    /// Band `b`'s frequency in radians per sample, measured from the
    /// phase advance between frames `k0` and `k0 + 1`.
    fn omega(&self, k0: i64, b: usize) -> Option<f64> {
        let p0 = self.spec.phase(k0, b)?;
        let p1 = self.spec.phase(k0 + 1, b)?;
        let centre = 2.0 * PI * b as f64 / self.n as f64;
        Some(centre + wrap(p1 - p0 - centre * self.hop as f64) / self.hop as f64)
    }

    /// Per cell: the phase (as a unit phasor) carried on from just before
    /// and just after its run, or None with neither side to go on.
    fn carried_phase(&self) -> Vec<Option<(f64, f64)>> {
        let mut out = vec![None; self.cells()];
        let frames = (self.kmax - self.kmin + 1) as usize;
        let hop = self.hop as f64;
        for b in 0..self.bins {
            for (s, e) in runs(frames, |i| self.on(self.kmin + i as i64, b)) {
                let (r0, r1) = (self.kmin + s as i64, self.kmin + e as i64);
                let kb = r0 - self.off;
                let ka = r1 + self.off;
                let before = self
                    .omega(kb - 1, b)
                    .and_then(|w| Some((self.spec.phase(kb, b)?, w)));
                let after = self
                    .omega(ka, b)
                    .and_then(|w| Some((self.spec.phase(ka, b)?, w)));
                let span = (r1 - r0 + 2) as f64;
                for k in r0..=r1 {
                    let f = (k - r0 + 1) as f64 / span;
                    let (wb, wa) = sides(f, self.heal.weighting);
                    let pb = before.map(|(p, w)| p + w * hop * (k - kb) as f64);
                    let pa = after.map(|(p, w)| p - w * hop * (ka - k) as f64);
                    let ph = match (pb, pa) {
                        (Some(pb), Some(pa)) => {
                            let (re, im) =
                                (wb * pb.cos() + wa * pa.cos(), wb * pb.sin() + wa * pa.sin());
                            if re.hypot(im) > 1e-9 {
                                Some(im.atan2(re))
                            } else if wb >= wa {
                                Some(pb)
                            } else {
                                Some(pa)
                            }
                        }
                        (p, q) => p.or(q),
                    };
                    out[self.cell(k, b)] = ph.map(|p| (p.cos(), p.sin()));
                }
            }
        }
        out
    }

    fn x(&self, k: i64, b: usize) -> (f64, f64) {
        self.spec.get(k, b).unwrap_or((0.0, 0.0))
    }

    fn attenuate(&self) -> Vec<(f64, f64)> {
        let t = self.targets(self.heal.direction);
        let keep = 0.5f64.powf(self.heal.strength.max(0.0));
        let mut out = vec![(0.0, 0.0); self.cells()];
        for k in self.kmin..=self.kmax {
            for b in 0..self.bins {
                let (xr, xi) = self.x(k, b);
                let i = self.cell(k, b);
                let mag = xr.hypot(xi);
                out[i] = match t[i] {
                    Some(t) if mag > t && mag > 1e-12 => {
                        let new = if t > 1e-12 {
                            t * (mag / t).powf(keep)
                        } else {
                            mag * (1.0 - (1.0 - keep).min(1.0))
                        };
                        let s = new / mag;
                        (xr * s, xi * s)
                    }
                    _ => (xr, xi),
                };
            }
        }
        out
    }

    fn replace(&self) -> Vec<(f64, f64)> {
        let t = self.targets(self.heal.direction);
        let ph = self.carried_phase();
        let mut out = vec![(0.0, 0.0); self.cells()];
        for k in self.kmin..=self.kmax {
            for b in 0..self.bins {
                let i = self.cell(k, b);
                out[i] = self.replaced(k, b, t[i], ph[i]);
            }
        }
        out
    }

    /// Level `t` with phasor `ph` (the original phase without one); the
    /// original cell without a level.
    fn replaced(&self, k: i64, b: usize, t: Option<f64>, ph: Option<(f64, f64)>) -> (f64, f64) {
        let (xr, xi) = self.x(k, b);
        let Some(t) = t else { return (xr, xi) };
        let (c, s) = ph.unwrap_or_else(|| {
            let m = xr.hypot(xi);
            if m > 1e-12 {
                (xr / m, xi / m)
            } else {
                (1.0, 0.0)
            }
        });
        (t * c, t * s)
    }

    /// Bands any cell of the area is in.
    fn band_mask(&self) -> Vec<bool> {
        (0..self.bins)
            .map(|b| (self.kmin..=self.kmax).any(|k| self.on(k, b)))
            .collect()
    }

    /// The farthest the Pattern search reaches beyond the nearest
    /// usable offset, and that offset.
    fn pattern_reach(surround: f64, frames: i64, off: i64) -> (i64, i64) {
        let dmin = frames + 2 * off + CTX;
        let reach = ((surround.max(0.0) * frames as f64).round() as i64).clamp(4, MAX_REF as i64);
        (dmin, reach)
    }

    /// The offset (in frames) of the stretch that best matches the
    /// area's surroundings, or None when none fits in the signal.
    fn pattern_offset(&self) -> Option<i64> {
        let frames = self.kmax - self.kmin + 1;
        let (dmin, reach) = Ctx::pattern_reach(self.heal.surround, frames, self.off);
        let mask = self.band_mask();
        let bands: Vec<usize> = (0..self.bins).filter(|&b| mask[b]).collect();
        let ctx: Vec<i64> = (self.kmin - self.off - CTX + 1..=self.kmin - self.off)
            .chain(self.kmax + self.off..=self.kmax + self.off + CTX - 1)
            .filter(|&k| self.spec.has(k))
            .collect();
        if bands.is_empty() {
            return None;
        }
        let peak = ctx
            .iter()
            .flat_map(|&k| bands.iter().map(move |&b| (k, b)))
            .filter_map(|(k, b)| self.spec.mag(k, b))
            .fold(0.0f64, f64::max);
        let eps = (peak * 1e-3).max(1e-9);
        let lmag = |k: i64, b: usize| (self.spec.mag(k, b).unwrap_or(0.0) + eps).ln();
        let mut best: Option<(f64, i64)> = None;
        for d in (-(dmin + reach)..=-dmin).chain(dmin..=dmin + reach) {
            // Every frame the copy reads (and the one before, for the
            // phase advance) must be in the signal.
            if !(self.kmin + d - 1..=self.kmax + d).all(|k| self.spec.has(k)) {
                continue;
            }
            let score = if ctx.is_empty() {
                d.abs() as f64
            } else {
                if !ctx.iter().all(|&k| self.spec.has(k + d)) {
                    continue;
                }
                let mut s = 0.0;
                for &k in &ctx {
                    for &b in &bands {
                        let e = lmag(k, b) - lmag(k + d, b);
                        s += e * e;
                    }
                }
                s / (ctx.len() * bands.len()) as f64
            };
            let w = self.heal.weighting.clamp(-1.0, 1.0);
            let lean = if d < 0 { 1.0 + 0.5 * w } else { 1.0 - 0.5 * w };
            // Ties go to the nearer stretch.
            let score = score * lean * (1.0 + 1e-6 * d.abs() as f64);
            if best.is_none_or(|(b, _)| score < b) {
                best = Some((score, d));
            }
        }
        best.map(|(_, d)| d)
    }

    fn pattern(&self) -> Vec<(f64, f64)> {
        let Some(d) = self.pattern_offset() else {
            return self.replace();
        };
        let mut out = vec![(0.0, 0.0); self.cells()];
        let shift = (d * self.hop as i64) as f64;
        for k in self.kmin..=self.kmax {
            for b in 0..self.bins {
                let (sr, si) = self.x(k + d, b);
                // Turned on by the band's own frequency over the shift,
                // so a steady tone keeps its phase where it lands.
                let turn = self.omega(k + d - 1, b).map_or(0.0, |w| -w * shift);
                let (c, s) = (turn.cos(), turn.sin());
                out[self.cell(k, b)] = (sr * c - si * s, sr * s + si * c);
            }
        }
        out
    }

    fn partials_noise(&self, win: &[f64]) -> Vec<(f64, f64)> {
        let frames = (self.kmax - self.kmin + 1) as usize;
        let l = ref_len(self.heal.surround, frames, MAX_REF);
        // The surroundings' spectrum, its floor, and the bands of its
        // steady tones (peaks well above the floor, with their skirts).
        let r: Vec<f64> = (0..self.bins)
            .map(|b| {
                let before = self
                    .spec
                    .rms_frames(self.kmin - self.off - l + 1..=self.kmin - self.off, b);
                let after = self
                    .spec
                    .rms_frames(self.kmax + self.off..=self.kmax + self.off + l - 1, b);
                interp(before, after, 0.5, self.heal.weighting).unwrap_or(0.0)
            })
            .collect();
        let floor: Vec<f64> = (0..self.bins)
            .map(|b| {
                let lo = b.saturating_sub(8);
                let hi = (b + 8).min(self.bins - 1);
                let mut v: Vec<f64> = r[lo..=hi].to_vec();
                v.sort_by(|a, b| a.total_cmp(b));
                v[v.len() / 2]
            })
            .collect();
        let mut tonal = vec![false; self.bins];
        for b in 0..self.bins {
            let up = b == 0 || r[b] >= r[b - 1];
            let down = b + 1 >= self.bins || r[b] >= r[b + 1];
            if up && down && r[b] > 4.0 * floor[b] && r[b] > 1e-9 {
                for j in b.saturating_sub(2)..=(b + 2).min(self.bins - 1) {
                    tonal[j] = true;
                }
            }
        }
        let t = self.horizontal();
        let ph = self.carried_phase();
        // Noise made frame by frame with random phase adds up by power,
        // not by amplitude: this brings it back to the level measured.
        let norm = ola_norm(win, self.hop);
        let mean_norm = norm.iter().sum::<f64>() / norm.len() as f64;
        let win_sq: f64 = win.iter().map(|w| w * w).sum();
        let gain = (mean_norm * self.n as f64 / win_sq.max(1e-12)).sqrt();
        let mut out = vec![(0.0, 0.0); self.cells()];
        for k in self.kmin..=self.kmax {
            for b in 0..self.bins {
                let i = self.cell(k, b);
                out[i] = if tonal[b] {
                    self.replaced(k, b, t[i], ph[i])
                } else {
                    match t[i] {
                        Some(t) => {
                            let p = 2.0 * PI * rand01(k, b);
                            (t * gain * p.cos(), t * gain * p.sin())
                        }
                        None => self.x(k, b),
                    }
                };
            }
        }
        out
    }
}

/// A repeatable random number in 0..1 for cell (k, b).
fn rand01(k: i64, b: usize) -> f64 {
    let mut s = (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (b as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    s ^= s >> 33;
    s = s.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    s ^= s >> 33;
    (s >> 11) as f64 / (1u64 << 53) as f64
}

/// The frames beyond the area Spectral Repair reads, each side.
fn margin(heal: &Heal, frames: i64, off: i64) -> i64 {
    match heal.mode {
        HealMode::Pattern => {
            let (dmin, reach) = Ctx::pattern_reach(heal.surround, frames, off);
            dmin + reach + CTX + off + 2
        }
        _ => off + ref_len(heal.surround, frames as usize, MAX_REF) + 2,
    }
}

/// The new contents of every cell of frames `kmin..=kmax` (frame by
/// frame, `fft / 2 + 1` bins each) for `heal`. The caller blends each
/// cell toward it by the grid's weight.
pub(super) fn heal_cells(
    data: &[f32],
    grid: &Grid,
    kmin: i64,
    kmax: i64,
    win: &[f64],
    hop: usize,
    heal: Heal,
) -> Vec<(f64, f64)> {
    let n = win.len();
    let off = (n / (2 * hop)) as i64 + 1;
    let m = margin(&heal, kmax - kmin + 1, off);
    let spec = Spec::new(data, kmin - m, kmax + m, win, hop);
    let cx = Ctx {
        grid,
        spec: &spec,
        kmin,
        kmax,
        hop,
        n,
        bins: n / 2 + 1,
        off,
        heal,
    };
    match heal.mode {
        HealMode::Attenuate => cx.attenuate(),
        HealMode::Replace => cx.replace(),
        HealMode::Pattern => cx.pattern(),
        HealMode::PartialsNoise => cx.partials_noise(win),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{edit_channel, Action, Grid};
    use super::*;

    const RATE: f64 = 48_000.0;
    const N: usize = 2048;

    fn tone(len: usize, hz: f64, amp: f64) -> Vec<f32> {
        (0..len)
            .map(|i| (amp * (2.0 * PI * hz * i as f64 / RATE).sin()) as f32)
            .collect()
    }

    fn noise(len: usize, amp: f64, seed: u32) -> Vec<f32> {
        let mut s = seed.max(1);
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                ((s as f64 / u32::MAX as f64) * 2.0 - 1.0) as f32 * amp as f32
            })
            .collect()
    }

    /// The level of `hz` in `x[a..b]`, as an amplitude.
    fn level(x: &[f32], a: usize, b: usize, hz: f64) -> f64 {
        let (mut s, mut c) = (0.0, 0.0);
        for (i, &v) in x[a..b].iter().enumerate() {
            let ph = 2.0 * PI * hz * (a + i) as f64 / RATE;
            s += v as f64 * ph.sin();
            c += v as f64 * ph.cos();
        }
        2.0 * s.hypot(c) / (b - a) as f64
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    fn db(x: f64) -> f64 {
        20.0 * x.max(1e-12).log10()
    }

    /// Ones over frames `k0..=k1` and bands `f0..=f1` Hz.
    fn grid(k0: i64, k1: i64, f0: f64, f1: f64) -> Grid {
        let mut g = Grid::new(N, k0, (k1 - k0 + 1) as usize);
        let bins = g.bins();
        for f in 0..g.frames {
            for b in 0..bins {
                let hz = b as f64 * RATE / N as f64;
                if hz >= f0 && hz <= f1 {
                    g.w[f * bins + b] = 1.0;
                }
            }
        }
        g
    }

    /// Frames around sample `at`: the frame it is in and `r` either side.
    fn around(at: usize, r: i64) -> (i64, i64) {
        let k = (at / (N / 4)) as i64;
        (k - r, k + r)
    }

    fn apply(x: &[f32], g: &Grid, h: Heal) -> Vec<f32> {
        let (first, seg) = edit_channel(x, g, Action::Heal(h), &mut |_| {}).unwrap();
        let mut y = x.to_vec();
        y[first..first + seg.len()].copy_from_slice(&seg);
        y
    }

    fn with(mode: HealMode) -> Heal {
        Heal {
            mode,
            ..Heal::default()
        }
    }

    /// A 1 kHz tone with a loud click at 1 s.
    fn clicked_tone() -> (Vec<f32>, Vec<f32>, usize) {
        let clean = tone(96_000, 1000.0, 0.3);
        let mut x = clean.clone();
        let click = 48_000;
        for i in 0..8 {
            x[click + i] += if i % 2 == 0 { 0.9 } else { -0.9 };
        }
        (x, clean, click)
    }

    /// The click is gone and the tone is still there, near the click.
    fn assert_click_healed(y: &[f32], clean: &[f32], click: usize, what: &str) {
        let (a, b) = (click - 1000, click + 1000);
        let peak = y[a..b].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 0.4, "{what}: click still peaks at {peak}");
        let lvl = db(level(y, a, b, 1000.0)) - db(0.3);
        assert!(lvl.abs() < 1.0, "{what}: tone level {lvl} dB");
        let err: Vec<f32> = y[a..b]
            .iter()
            .zip(&clean[a..b])
            .map(|(p, q)| p - q)
            .collect();
        assert!(
            db(rms(&err) / rms(&clean[a..b])) < -15.0,
            "{what}: error {} dB",
            db(rms(&err) / rms(&clean[a..b]))
        );
    }

    #[test]
    fn attenuate_removes_a_click_and_keeps_the_tone() {
        let (x, clean, click) = clicked_tone();
        let (k0, k1) = around(click, 2);
        let y = apply(
            &x,
            &grid(k0, k1, 0.0, RATE / 2.0),
            with(HealMode::Attenuate),
        );
        assert_click_healed(&y, &clean, click, "attenuate");
    }

    #[test]
    fn attenuate_strength_zero_changes_nothing_and_never_raises() {
        let (x, _, click) = clicked_tone();
        let (k0, k1) = around(click, 2);
        let g = grid(k0, k1, 0.0, RATE / 2.0);
        let h = Heal {
            strength: 0.0,
            ..with(HealMode::Attenuate)
        };
        let y = apply(&x, &g, h);
        let worst = x
            .iter()
            .zip(&y)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-5, "strength 0 moved a sample by {worst}");
        // A quiet gap in a tone is not filled: Attenuate only lowers.
        let mut gap = tone(96_000, 1000.0, 0.3);
        gap[47_000..49_000].iter_mut().for_each(|v| *v = 0.0);
        let y = apply(&gap, &g, with(HealMode::Attenuate));
        assert!(rms(&y[47_500..48_500]) < 0.05, "the gap was filled");
    }

    #[test]
    fn replace_removes_a_click_and_keeps_the_tone() {
        let (x, clean, click) = clicked_tone();
        let (k0, k1) = around(click, 2);
        let y = apply(&x, &grid(k0, k1, 0.0, RATE / 2.0), with(HealMode::Replace));
        assert_click_healed(&y, &clean, click, "replace");
    }

    #[test]
    fn replace_fills_a_dropout_so_the_tone_runs_on() {
        let clean = tone(96_000, 1234.5, 0.3);
        let mut x = clean.clone();
        // 20 ms of nothing.
        x[48_000..48_960].iter_mut().for_each(|v| *v = 0.0);
        let (k0, _) = around(48_000, 2);
        let (_, k1) = around(48_960, 2);
        let y = apply(&x, &grid(k0, k1, 0.0, RATE / 2.0), with(HealMode::Replace));
        let (a, b) = (48_000, 48_960);
        let lvl = db(level(&y, a, b, 1234.5)) - db(0.3);
        assert!(lvl.abs() < 1.5, "tone in the gap at {lvl} dB");
        let err: Vec<f32> = y[a..b]
            .iter()
            .zip(&clean[a..b])
            .map(|(p, q)| p - q)
            .collect();
        let e = db(rms(&err) / rms(&clean[a..b]));
        assert!(e < -12.0, "the fill is off the tone by {e} dB");
    }

    #[test]
    fn two_d_and_vertical_fall_back_when_there_is_nothing_above_or_below() {
        // The area takes every band, so only time has references.
        let (x, clean, click) = clicked_tone();
        let (k0, k1) = around(click, 2);
        for dir in [Direction::Both, Direction::Vertical] {
            let h = Heal {
                direction: dir,
                ..with(HealMode::Attenuate)
            };
            let y = apply(&x, &grid(k0, k1, 0.0, RATE / 2.0), h);
            assert_click_healed(&y, &clean, click, &format!("{dir:?}"));
        }
    }

    #[test]
    fn vertical_attenuate_takes_out_a_whistle_that_never_stops() {
        // A 3 kHz whistle from start to end over hiss: nothing before or
        // after it, only the hiss in the bands below and above.
        let len = 48_000;
        let hiss = noise(len, 0.05, 7);
        let whistle = tone(len, 3000.0, 0.3);
        let x: Vec<f32> = hiss.iter().zip(&whistle).map(|(a, b)| a + b).collect();
        let last = ((len - 1) / (N / 4)) as i64;
        let g = grid(0, last, 2850.0, 3150.0);
        let h = Heal {
            direction: Direction::Vertical,
            strength: 10.0,
            ..with(HealMode::Attenuate)
        };
        let y = apply(&x, &g, h);
        let (a, b) = (10_000, 38_000);
        let left = db(level(&y, a, b, 3000.0) / 0.3);
        assert!(left < -20.0, "whistle only down {left} dB");
        // The rest of the hiss is still there.
        let moved = db(rms(&y[a..b]) / rms(&hiss[a..b]));
        assert!(moved.abs() < 1.5, "hiss level moved {moved} dB");
    }

    #[test]
    fn weighting_leans_toward_the_side_chosen() {
        // The tone steps from quiet to loud across a gap.
        let len = 96_000;
        let mut x = tone(len, 1000.0, 0.1);
        let loud = tone(len, 1000.0, 0.4);
        x[48_000..].copy_from_slice(&loud[48_000..]);
        let (k0, k1) = (around(47_000, 0).0, around(49_000, 0).1);
        let g = grid(k0, k1, 0.0, RATE / 2.0);
        let (a, b) = (47_400, 48_600);
        let lean = |w: f64| {
            let h = Heal {
                weighting: w,
                ..with(HealMode::Replace)
            };
            level(&apply(&x, &g, h), a, b, 1000.0)
        };
        let (before, even, after) = (lean(-1.0), lean(0.0), lean(1.0));
        assert!((db(before) - db(0.1)).abs() < 2.0, "before only: {before}");
        assert!((db(after) - db(0.4)).abs() < 2.0, "after only: {after}");
        assert!(before < even && even < after, "{before} {even} {after}");
    }

    #[test]
    fn pattern_puts_back_a_missing_beat() {
        // 1.5 kHz bursts, 5120 samples on and 5120 off (20 frames a
        // period), with one burst gone.
        let len = 144_000;
        let period = 10_240;
        let clean: Vec<f32> = tone(len, 1500.0, 0.3)
            .into_iter()
            .enumerate()
            .map(|(i, v)| if i % period < period / 2 { v } else { 0.0 })
            .collect();
        let mut x = clean.clone();
        let gone = 7 * period;
        x[gone..gone + period / 2].iter_mut().for_each(|v| *v = 0.0);
        let (k0, k1) = (around(gone, 0).0 - 2, around(gone + period / 2, 0).1 + 2);
        let g = grid(k0, k1, 1000.0, 2000.0);
        let (a, b) = (gone + 500, gone + period / 2 - 500);
        let h = Heal {
            surround: 2.0,
            ..with(HealMode::Pattern)
        };
        let y = apply(&x, &g, h);
        let lvl = db(level(&y, a, b, 1500.0) / 0.3);
        assert!(lvl.abs() < 1.5, "the beat came back at {lvl} dB");
        let err: Vec<f32> = y[a..b]
            .iter()
            .zip(&clean[a..b])
            .map(|(p, q)| p - q)
            .collect();
        let e = db(rms(&err) / rms(&clean[a..b]));
        assert!(e < -10.0, "the copy is off by {e} dB");
        // Replace has only the average level to go on: Pattern is closer.
        let r = apply(
            &x,
            &g,
            Heal {
                surround: 2.0,
                ..with(HealMode::Replace)
            },
        );
        let er: Vec<f32> = r[a..b]
            .iter()
            .zip(&clean[a..b])
            .map(|(p, q)| p - q)
            .collect();
        assert!(
            rms(&err) < rms(&er),
            "pattern {} vs replace {}",
            rms(&err),
            rms(&er)
        );
    }

    #[test]
    fn partials_and_noise_keep_the_tone_and_the_hiss_but_not_the_click() {
        let len = 96_000;
        let hiss = noise(len, 0.05, 3);
        let t = tone(len, 1000.0, 0.3);
        let clean: Vec<f32> = hiss.iter().zip(&t).map(|(a, b)| a + b).collect();
        let mut x = clean.clone();
        let click = 48_000;
        for i in 0..8 {
            x[click + i] += if i % 2 == 0 { 0.9 } else { -0.9 };
        }
        let (k0, k1) = around(click, 3);
        let y = apply(
            &x,
            &grid(k0, k1, 0.0, RATE / 2.0),
            with(HealMode::PartialsNoise),
        );
        let (a, b) = (click - 800, click + 800);
        let peak = y[a..b].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 0.5, "click still peaks at {peak}");
        let lvl = db(level(&y, a, b, 1000.0) / 0.3);
        assert!(lvl.abs() < 1.0, "tone at {lvl} dB");
        // What is left once the tone is taken out: hiss at its own level.
        let rest: Vec<f32> = y[a..b].iter().zip(&t[a..b]).map(|(p, q)| p - q).collect();
        let n = db(rms(&rest) / rms(&hiss[a..b]));
        assert!(n.abs() < 3.0, "hiss in the gap at {n} dB");
    }
}
