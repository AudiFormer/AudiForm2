// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.
// Ported from Audiform (Audiform/src-tauri/src/dsp/effects/center.rs), written by its author (AudiFormer)
// for Audiform and relicensed here by them. See docs/clean-room.md.

//! Center Channel Extractor: finds the sound at one place in a stereo mix
//! (the center, usually the lead vocal; hard left or right; or out of
//! phase "surround" sound) and turns it up or down apart from the rest.
//! Center at its lowest takes the vocal out; Side at its lowest keeps
//! only the vocal.
//!
//! The work is done on the spectrum. For every frequency in each frame,
//! the left and right parts are compared with the target: their phase
//! difference (the target's phase angle, plus the turn a delay between
//! the channels gives at that frequency) and their level difference (the
//! target's pan). Within the discrimination limits a frequency counts as
//! the target; past them it fades out to side sound over a span the
//! crossover bleed sets. Amplitude bandwidth averages the levels over
//! neighbouring frequencies first, and spectral decay lets a frequency
//! that was the target fade out slowly rather than flicker. Only the
//! frequency range chosen takes part. The frames overlap by 75%; their
//! length is the FFT size, reported as latency.
//!
//! That share alone decides everything in the Classic method, so where the
//! target and another sound meet at one frequency, both go the same way.
//! The Precise method only starts from it: it learns from the share how the
//! target and the rest each lie between the channels lately, takes from
//! both channels the mix that lets the target through and cancels the rest
//! there, and learns again from what that gives ([`Stage`]). It hears a few
//! frames ahead, which adds to the latency.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use super::{choice, num, EffectInfo, Params, Processor};

pub const ID: &str = "af.center_extractor";

const EXTRACT: &[&str] = &["Center", "Left", "Right", "Surround", "Custom"];
const RANGES: &[&str] = &[
    "Full spectrum",
    "Bass",
    "Male voice",
    "Female voice",
    "Custom",
];
/// The frequency ranges by name: low and high (Hz).
const RANGE_HZ: [(f64, f64); 4] = [
    (20.0, 20_000.0),
    (20.0, 250.0),
    (90.0, 10_000.0),
    (160.0, 12_000.0),
];
pub const FFT_SIZES: [usize; 5] = [1024, 2048, 4096, 8192, 16384];
const METHODS: &[&str] = &["Classic", "Precise"];
/// The Precise method's setting of "method".
pub const PRECISE: f64 = 1.0;
/// Precise: how often it learns from its own result, and the frames back,
/// the frames ahead and the bins to each side it learns over each time.
const STAGES: usize = 3;
const BACK: usize = 4;
const AHEAD: usize = 1;
const AROUND: usize = 3;
/// Precise: frames from hearing a frame to giving it out.
const LOOK: usize = STAGES * AHEAD;
const FFT_NAMES: &[&str] = &["1024", "2048", "4096", "8192", "16384"];
/// Center and Side at their lowest are silent.
pub const LEVEL_FLOOR: f64 = -48.0;

pub fn center_extractor_info() -> EffectInfo {
    EffectInfo {
        id: ID,
        sidechain: false,
        name: "Center Channel Extractor",
        category: "Stereo",
        description: "Turns the sound at one place in a stereo mix (the center, usually the vocal) up or down apart from the rest: take a vocal out, or keep only the vocal.",
        params: vec![
            choice("extract", "Extract", EXTRACT, 0).group("Extraction"),
            num("phase", "Phase angle", "°", -180.0, 180.0, 0.0, 1.0).group("Extraction"),
            num("pan", "Pan", "%", -100.0, 100.0, 0.0, 1.0).group("Extraction"),
            num("delay", "Delay", "ms", -10.0, 10.0, 0.0, 0.01).group("Extraction"),
            choice("range", "Frequency range", RANGES, 0).group("Extraction"),
            num("center_freq", "Center frequency", "Hz", 20.0, 20_000.0, 1_000.0, 1.0)
                .log()
                .group("Extraction"),
            num("width", "Width", "oct", 0.5, 10.0, 4.0, 0.1).group("Extraction"),
            num("bleed", "Crossover bleed", "%", 0.0, 100.0, 20.0, 1.0).group("Discrimination"),
            num("phase_disc", "Phase discrimination", "°", 1.0, 90.0, 15.0, 0.5)
                .group("Discrimination"),
            num("amp_disc", "Amplitude discrimination", "dB", 0.5, 20.0, 3.0, 0.1)
                .group("Discrimination"),
            num("amp_band", "Amplitude bandwidth", "bins", 0.0, 20.0, 2.0, 1.0)
                .group("Discrimination"),
            num("decay", "Spectral decay", "%", 0.0, 100.0, 0.0, 1.0).group("Discrimination"),
            num("center", "Center level", "dB", LEVEL_FLOOR, 12.0, 0.0, 0.1),
            num("side", "Side level", "dB", LEVEL_FLOOR, 12.0, 0.0, 0.1),
            choice("fft", "FFT size", FFT_NAMES, 2).group("Advanced"),
            // (Classic is the default only for what was saved before there
            // was a choice: new ones are made Precise.)
            choice("method", "Method", METHODS, 0).group("Advanced"),
        ],
    }
}

/// What to look for, from the settings.
#[derive(Debug, Clone, Copy)]
struct Target {
    /// Left's phase ahead of right's (radians).
    phase: f32,
    /// Delay of the right channel against the left (seconds).
    delay: f32,
    /// Right's level over left's (dB).
    ratio: f32,
    /// Hard left or right: the phase cannot be measured, so it is not used.
    hard: bool,
    /// The angle between the channels: 0 left, a quarter turn right.
    theta: f32,
}

/// How far to each side of its spot the extractor takes sound in whole, and
/// how much further it fades out: in shares of the way from hard left to
/// hard right (so the center has 0.5 to each side).
pub fn beam(amp_disc: f64, bleed: f64) -> (f64, f64) {
    let whole = 10f64.powf(amp_disc / 20.0).atan() / std::f64::consts::FRAC_PI_2 - 0.5;
    (whole, whole * (0.25 + bleed / 100.0 * 3.75))
}

fn target(p: &Params) -> Target {
    let (phase, pan, delay) = match p.index("extract") {
        0 => (0.0, 0.0, 0.0),
        1 => (0.0, -100.0, 0.0),
        2 => (0.0, 100.0, 0.0),
        3 => (180.0, 0.0, 0.0),
        _ => (p.get("phase"), p.get("pan"), p.get("delay")),
    };
    // Constant-power pan law: the level each side gets at that pan.
    let theta = (pan.clamp(-100.0, 100.0) / 100.0 + 1.0) * std::f64::consts::FRAC_PI_4;
    let (l, r) = (theta.cos().max(1e-3), theta.sin().max(1e-3));
    Target {
        phase: phase.to_radians() as f32,
        delay: (delay / 1000.0) as f32,
        ratio: (20.0 * (r / l).log10()) as f32,
        hard: pan.abs() >= 99.0,
        theta: match pan {
            p if p <= -99.0 => 0.0,
            p if p >= 99.0 => std::f32::consts::FRAC_PI_2,
            _ => theta as f32,
        },
    }
}

/// Low and high edges of the frequency range taking part (Hz).
fn band(p: &Params) -> (f64, f64) {
    match RANGE_HZ.get(p.index("range")) {
        Some(r) => *r,
        None => {
            let c = p.get("center_freq").max(20.0);
            let half = 2f64.powf(p.get("width").max(0.1) / 2.0);
            (c / half, c * half)
        }
    }
}

fn level(db: f64) -> f32 {
    if db <= LEVEL_FLOOR + 1e-9 {
        0.0
    } else {
        super::db_to_gain(db)
    }
}

/// 1 within `tol`, fading to 0 over the span past it.
fn within(x: f32, tol: f32, span: f32) -> f32 {
    if x <= tol {
        1.0
    } else {
        (1.0 - (x - tol) / span).max(0.0)
    }
}

/// One round of learning in the Precise method: the power of the target and
/// of the rest (left, right, and what they share) over the last frames.
struct Stage {
    /// Per frame (a ring) and bin: target, left, right, shared (two parts),
    /// evened out over the bins beside.
    rows: Vec<[Vec<f32>; 5]>,
    at: usize,
}

impl Stage {
    const ROWS: usize = BACK + AHEAD + 1;

    fn new(bins: usize) -> Self {
        Self {
            rows: (0..Self::ROWS).map(|_| std::array::from_fn(|_| vec![0.0; bins])).collect(),
            at: 0,
        }
    }

    /// Takes a frame: the target's part `c` with its uncertainty `v`, and
    /// the two channels without it.
    fn push(&mut self, c: &[Complex32], v: Option<&[f32]>, rest: [&[Complex32]; 2], aim: &[(f32, Complex32)], tmp: &mut [f32]) {
        self.at = (self.at + 1) % Self::ROWS;
        let row = &mut self.rows[self.at];
        for (part, out) in row.iter_mut().enumerate() {
            for (k, t) in tmp.iter_mut().enumerate() {
                let (l, r) = (rest[0][k], rest[1][k]);
                let u = v.map_or(0.0, |v| v[k]);
                let (gl, gr) = aim[k];
                *t = match part {
                    0 => c[k].norm_sqr() + u,
                    1 => l.norm_sqr() + u * gl * gl,
                    2 => r.norm_sqr() + u * gr.norm_sqr(),
                    3 => l.re * r.re + l.im * r.im + u * gl * gr.re,
                    _ => l.im * r.re - l.re * r.im - u * gl * gr.im,
                };
            }
            // (In f64: a quiet bin far above a loud one keeps its value.)
            let bins = tmp.len();
            let mut sum: f64 = tmp[..AROUND].iter().map(|v| f64::from(*v)).sum();
            for (k, o) in out.iter_mut().enumerate() {
                if k + AROUND < bins {
                    sum += f64::from(tmp[k + AROUND]);
                }
                if k > AROUND {
                    sum -= f64::from(tmp[k - AROUND - 1]);
                }
                *o = (sum / (2 * AROUND + 1) as f64) as f32;
            }
        }
    }

    /// The target in the frame [`AHEAD`] back, `x` its two channels: into
    /// `c`, with how unsure it is into `v`.
    fn solve(&self, x: [&[Complex32]; 2], aim: &[(f32, Complex32)], reach: &[f32], c: &mut [Complex32], v: &mut [f32]) {
        // Near frames count more.
        let mut shares = [0.0f32; Stage::ROWS];
        for (age, s) in shares.iter_mut().enumerate() {
            *s = if age < AHEAD {
                (age + 1) as f32 / (AHEAD + 1) as f32
            } else {
                (BACK + 1 - (age - AHEAD)) as f32 / (BACK + 1) as f32
            };
        }
        let all: f32 = shares.iter().sum();
        let rows: [&[Vec<f32>; 5]; Stage::ROWS] = std::array::from_fn(|age| &self.rows[(self.at + Self::ROWS - age) % Self::ROWS]);
        for k in 0..c.len() {
            if reach[k] <= 0.0 {
                c[k] = Complex32::default();
                v[k] = 0.0;
                continue;
            }
            let mut m = [0.0f32; 5];
            for (row, s) in rows.iter().zip(&shares) {
                for (m, part) in m.iter_mut().zip(row.iter()) {
                    *m += part[k] * s / all;
                }
            }
            let (gl, gr) = aim[k];
            let pc = m[0].max(0.0);
            let lam = 2e-4 * (m[1] + m[2] + pc) + 1e-14;
            let (a, d, x01) = (m[1] + lam, m[2] + lam, Complex32::new(m[3], m[4]));
            let det = (a * d - x01.norm_sqr()).max(lam * lam);
            // What hears the target and cancels the rest.
            let wl = (Complex32::new(d * gl, 0.0) - x01 * gr) / det;
            let wr = (gr * a - x01.conj() * gl) / det;
            let q = gl * wl.re + (gr.conj() * wr).re;
            let u = pc / (1.0 + pc * q.max(0.0));
            c[k] = (wl.conj() * x[0][k] + wr.conj() * x[1][k]) * u;
            v[k] = u;
        }
    }

    fn clear(&mut self) {
        self.rows.iter_mut().flatten().for_each(|r| r.fill(0.0));
    }
}

/// What the Precise method keeps.
struct Precise {
    stages: Vec<Stage>,
    /// The last frames' channels (a ring).
    past: Vec<[Vec<Complex32>; 2]>,
    at: usize,
    c: Vec<Complex32>,
    v: Vec<f32>,
    rest: [Vec<Complex32>; 2],
    tmp: Vec<f32>,
    /// Per bin: how the target lies in left and right.
    aim: Vec<(f32, Complex32)>,
}

impl Precise {
    fn new(bins: usize) -> Self {
        let row = || vec![Complex32::default(); bins];
        Self {
            stages: (0..STAGES).map(|_| Stage::new(bins)).collect(),
            past: (0..=LOOK).map(|_| [row(), row()]).collect(),
            at: 0,
            c: row(),
            v: vec![0.0; bins],
            rest: [row(), row()],
            tmp: vec![0.0; bins],
            aim: vec![(0.0, Complex32::default()); bins],
        }
    }

    /// Takes a frame and the share of target in it, and turns it into the
    /// frame [`LOOK`] back with the target at `gc` and the rest at `gs`.
    fn frame(&mut self, spec: &mut [Vec<Complex32>; 2], mask: &[f32], reach: &[f32], gc: f32, gs: f32) {
        self.at = (self.at + 1) % self.past.len();
        for (p, s) in self.past[self.at].iter_mut().zip(spec.iter()) {
            p.copy_from_slice(s);
        }
        for (k, m) in mask.iter().enumerate() {
            let (l, r) = (spec[0][k], spec[1][k]);
            let (gl, gr) = self.aim[k];
            self.c[k] = (l * gl + gr.conj() * r) * *m;
            self.rest[0][k] = l * (1.0 - m);
            self.rest[1][k] = r * (1.0 - m);
        }
        let n = self.past.len();
        for s in 0..STAGES {
            let v = (s > 0).then_some(&self.v[..]);
            self.stages[s].push(&self.c, v, [&self.rest[0], &self.rest[1]], &self.aim, &mut self.tmp);
            let [l, r] = &self.past[(self.at + n - (s + 1) * AHEAD) % n];
            self.stages[s].solve([l, r], &self.aim, reach, &mut self.c, &mut self.v);
            if s + 1 == STAGES {
                for k in 0..mask.len() {
                    let (gl, gr) = self.aim[k];
                    let c = self.c[k] * (reach[k] * (gc - gs));
                    spec[0][k] = l[k] * gs + c * gl;
                    spec[1][k] = r[k] * gs + c * gr;
                }
            } else {
                for k in 0..mask.len() {
                    let (gl, gr) = self.aim[k];
                    self.rest[0][k] = l[k] - self.c[k] * gl;
                    self.rest[1][k] = r[k] - self.c[k] * gr;
                }
            }
        }
    }

    fn clear(&mut self) {
        self.stages.iter_mut().for_each(Stage::clear);
        self.past.iter_mut().flatten().for_each(|p| p.fill(Complex32::default()));
    }
}

pub struct CenterExtractor {
    precise: Option<Box<Precise>>,
    n: usize,
    hop: usize,
    win: Vec<f32>,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    input: [Vec<f32>; 2],
    acc: [Vec<f32>; 2],
    out: [Vec<f32>; 2],
    pos: usize,
    frame: Vec<f32>,
    spec: [Vec<Complex32>; 2],
    scratch: Vec<Complex32>,
    rate: f32,
    /// Per bin: last frame's share of target sound (0 to 1).
    mask: Vec<f32>,
    /// Per bin: the levels, before and after averaging over neighbours.
    mags: [Vec<f32>; 2],
    smooth: [Vec<f32>; 2],
    /// Per bin: how much it takes part, from the frequency range (0 to 1).
    reach: Vec<f32>,
    target: Target,
    phase_tol: f32,
    amp_tol: f32,
    /// Precise: the same as an angle, and its fade.
    beam: f32,
    edge: f32,
    /// The fade past the limits, as a multiple of each limit.
    bleed: f32,
    amp_band: usize,
    decay: f32,
    center: f32,
    side: f32,
}

impl CenterExtractor {
    pub fn new(p: &Params, rate: u32) -> Self {
        let n = FFT_SIZES[p.index("fft").min(FFT_SIZES.len() - 1)];
        let hop = n / 4;
        let bins = n / 2 + 1;
        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(n);
        let inv = planner.plan_fft_inverse(n);
        let scratch_len = fwd.get_scratch_len().max(inv.get_scratch_len());
        // Square-root Hann on both sides: a Hann window in all, which
        // adds up to 2 at 75% overlap.
        let win = (0..n)
            .map(|i| (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).sqrt())
            .collect();
        let mut s = Self {
            precise: (p.index("method") == 1).then(|| Box::new(Precise::new(bins))),
            n,
            hop,
            win,
            fwd,
            inv,
            input: [vec![0.0; n], vec![0.0; n]],
            acc: [vec![0.0; n], vec![0.0; n]],
            out: [vec![0.0; hop], vec![0.0; hop]],
            pos: 0,
            frame: vec![0.0; n],
            spec: [
                vec![Complex32::default(); bins],
                vec![Complex32::default(); bins],
            ],
            scratch: vec![Complex32::default(); scratch_len],
            rate: rate.max(1) as f32,
            mask: vec![0.0; bins],
            mags: [vec![0.0; bins], vec![0.0; bins]],
            smooth: [vec![0.0; bins], vec![0.0; bins]],
            reach: vec![0.0; bins],
            target: target(p),
            phase_tol: 0.0,
            amp_tol: 0.0,
            beam: 0.0,
            edge: 0.0,
            bleed: 0.0,
            amp_band: 0,
            decay: 0.0,
            center: 1.0,
            side: 1.0,
        };
        s.set_params(p);
        s
    }

    fn set_params(&mut self, p: &Params) {
        self.target = target(p);
        self.phase_tol = p.get("phase_disc").to_radians() as f32;
        self.amp_tol = p.get("amp_disc") as f32;
        self.bleed = 0.25 + (p.get("bleed") / 100.0) as f32 * 3.75;
        self.amp_band = p.get("amp_band").round().max(0.0) as usize;
        self.decay = (p.get("decay") / 100.0 * 0.95) as f32;
        self.center = level(p.get("center"));
        self.side = level(p.get("side"));
        // A quarter-octave fade at each edge of the range, so its edges do not ring.
        let (lo, hi) = band(p);
        let bin_hz = f64::from(self.rate) / self.n as f64;
        let edge = 2f64.powf(0.25);
        for (k, r) in self.reach.iter_mut().enumerate() {
            let f = (k as f64 * bin_hz).max(1.0);
            let a = ((f / (lo / edge)).log2() / edge.log2()).clamp(0.0, 1.0);
            let b = (((hi * edge) / f).log2() / edge.log2()).clamp(0.0, 1.0);
            *r = (a.min(b)) as f32;
        }
        if let Some(pr) = &mut self.precise {
            let t = self.target;
            let gr = t.theta.sin();
            for (k, a) in pr.aim.iter_mut().enumerate() {
                let turn = t.phase + std::f32::consts::TAU * (k as f64 * bin_hz) as f32 * t.delay;
                *a = (t.theta.cos(), Complex32::from_polar(gr, if t.hard { 0.0 } else { -turn }));
            }
            (self.beam, self.edge) = {
                let (whole, edge) = beam(p.get("amp_disc"), p.get("bleed"));
                ((whole * std::f64::consts::FRAC_PI_2) as f32, (edge * std::f64::consts::FRAC_PI_2) as f32)
            };
        }
    }

    fn frame(&mut self) {
        let n = self.n;
        let hop = self.hop;
        for c in 0..2 {
            for (o, (x, w)) in self
                .frame
                .iter_mut()
                .zip(self.input[c].iter().zip(&self.win))
            {
                *o = x * w;
            }
            let _ = self.fwd.process_with_scratch(
                &mut self.frame,
                &mut self.spec[c],
                &mut self.scratch,
            );
            for (m, s) in self.mags[c].iter_mut().zip(&self.spec[c]) {
                *m = s.norm();
            }
            // Amplitude bandwidth: each level averaged with its neighbours.
            let b = self.amp_band;
            let bins = self.mags[c].len();
            let mut sum: f32 = self.mags[c][..b.min(bins)].iter().sum();
            for k in 0..bins {
                if k + b < bins {
                    sum += self.mags[c][k + b];
                }
                if k > b {
                    sum -= self.mags[c][k - b - 1];
                }
                let count = (k + b).min(bins - 1) + 1 - k.saturating_sub(b);
                self.smooth[c][k] = sum / count as f32;
            }
        }

        let t = self.target;
        let bin_hz = self.rate / n as f32;
        let floor = 1e-9;
        for k in 0..self.mask.len() {
            let mut m = 0.0;
            if self.reach[k] > 0.0 {
                let (l, r) = (self.spec[0][k], self.spec[1][k]);
                let amp = if self.precise.is_some() {
                    let at = self.smooth[1][k].atan2(self.smooth[0][k] + floor);
                    within((at - t.theta).abs(), self.beam, self.edge)
                } else {
                    let ratio =
                        20.0 * ((self.smooth[1][k] + floor) / (self.smooth[0][k] + floor)).log10();
                    within(
                        (ratio.clamp(-60.0, 60.0) - t.ratio).abs(),
                        self.amp_tol,
                        self.amp_tol * self.bleed,
                    )
                };
                let ph = if t.hard {
                    1.0
                } else {
                    let want = t.phase + std::f32::consts::TAU * k as f32 * bin_hz * t.delay;
                    let d = (l * r.conj()).arg() - want;
                    let d = (d + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                        - std::f32::consts::PI;
                    within(d.abs(), self.phase_tol, self.phase_tol * self.bleed)
                };
                m = amp * ph * self.reach[k];
            }
            // Spectral decay: a share that falls, falls slowly.
            let prev = self.mask[k];
            if m < prev {
                // Died away: zero, not a denormal kept for ever.
                m = super::flush(prev * self.decay + m * (1.0 - self.decay));
            }
            self.mask[k] = m;
        }

        let scale = 1.0 / (n as f32 * 2.0);
        let (gc, gs) = (self.center, self.side);
        if let Some(p) = &mut self.precise {
            p.frame(&mut self.spec, &self.mask, &self.reach, gc, gs);
        }
        for c in 0..2 {
            if self.precise.is_none() {
                for (s, m) in self.spec[c].iter_mut().zip(&self.mask) {
                    *s *= gs + m * (gc - gs);
                }
            }
            let last = self.spec[c].len() - 1;
            self.spec[c][0].im = 0.0;
            self.spec[c][last].im = 0.0;
            let _ = self.inv.process_with_scratch(
                &mut self.spec[c],
                &mut self.frame,
                &mut self.scratch,
            );
            for ((a, x), w) in self.acc[c].iter_mut().zip(&self.frame).zip(&self.win) {
                *a += x * w * scale;
            }
            self.out[c].copy_from_slice(&self.acc[c][..hop]);
            self.acc[c].copy_within(hop.., 0);
            self.acc[c][n - hop..].fill(0.0);
            self.input[c].copy_within(hop.., 0);
        }
    }
}

impl Processor for CenterExtractor {
    fn process(&mut self, buf: &mut [f32]) {
        let start = self.n - self.hop;
        for f in buf.as_chunks_mut::<2>().0 {
            for (c, v) in f.iter_mut().enumerate() {
                self.input[c][start + self.pos] = *v;
                *v = self.out[c][self.pos];
            }
            self.pos += 1;
            if self.pos == self.hop {
                self.pos = 0;
                self.frame();
            }
        }
    }

    fn latency(&self) -> usize {
        self.n + if self.precise.is_some() { LOOK * self.hop } else { 0 }
    }

    fn reset(&mut self) {
        for c in 0..2 {
            self.input[c].fill(0.0);
            self.acc[c].fill(0.0);
            self.out[c].fill(0.0);
        }
        self.mask.fill(0.0);
        if let Some(p) = &mut self.precise {
            p.clear();
        }
        self.pos = 0;
    }

    /// Everything but the FFT size and the method can change while it plays.
    fn update(&mut self, p: &Params) -> bool {
        if (p.index("method") == 1) != self.precise.is_some() {
            return false;
        }
        if FFT_SIZES[p.index("fft").min(FFT_SIZES.len() - 1)] != self.n {
            return false;
        }
        self.set_params(p);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn params(list: &[(&str, f64)]) -> Params {
        let info = center_extractor_info();
        let map = list.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        Params::resolve(&info, &map)
    }

    /// Output level (dB) of a 1 kHz tone with these left and right gains.
    fn run(list: &[(&str, f64)], gl: f32, gr: f32) -> (f32, f32) {
        let rate = 48_000;
        let mut fx = CenterExtractor::new(&params(list), rate);
        let frames = rate as usize;
        let mut buf: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = (TAU * 1000.0 * i as f32 / rate as f32).sin() * 0.5;
                [s * gl, s * gr]
            })
            .collect();
        fx.process(&mut buf);
        let tail = &buf[frames..];
        let rms = |c: usize| {
            let (sum, n) = tail
                .iter()
                .skip(c)
                .step_by(2)
                .fold((0.0, 0), |(s, n), v| (s + v * v, n + 1));
            let r = (sum / n as f32).sqrt();
            20.0 * (r / (0.5 / 2f32.sqrt())).max(1e-9).log10()
        };
        (rms(0), rms(1))
    }

    #[test]
    fn passes_the_sound_through_at_zero_levels() {
        let (l, r) = run(&[], 1.0, 0.6);
        assert!(l.abs() < 0.2, "{l}");
        assert!((r - 20.0 * 0.6f32.log10()).abs() < 0.2, "{r}");
    }

    #[test]
    fn takes_out_the_center_and_keeps_the_sides() {
        let (l, _) = run(&[("center", LEVEL_FLOOR)], 1.0, 1.0);
        assert!(l < -40.0, "center left in: {l}");
        let (l, r) = run(&[("center", LEVEL_FLOOR)], 1.0, 0.0);
        assert!(l > -1.0, "a hard-left sound was cut: {l}");
        assert!(r < -40.0);
    }

    #[test]
    fn keeps_only_the_center() {
        let (l, _) = run(&[("side", LEVEL_FLOOR)], 1.0, 1.0);
        assert!(l.abs() < 0.3, "{l}");
        let (l, _) = run(&[("side", LEVEL_FLOOR)], 1.0, 0.1);
        assert!(l < -40.0, "{l}");
    }

    #[test]
    fn finds_out_of_phase_sound_as_surround() {
        let (l, _) = run(&[("extract", 3.0), ("center", LEVEL_FLOOR)], 1.0, -1.0);
        assert!(l < -40.0, "{l}");
        let (l, _) = run(&[("extract", 3.0), ("center", LEVEL_FLOOR)], 1.0, 1.0);
        assert!(l > -1.0, "{l}");
    }

    /// The same, both methods.
    #[test]
    fn both_methods_keep_the_simple_promises() {
        let p = ("method", PRECISE);
        let (l, r) = run(&[p], 1.0, 0.6);
        assert!(l.abs() < 0.05 && (r - 20.0 * 0.6f32.log10()).abs() < 0.05, "{l} {r}");
        let (l, _) = run(&[p, ("center", LEVEL_FLOOR)], 1.0, 1.0);
        assert!(l < -40.0, "center left in: {l}");
        let (l, r) = run(&[p, ("center", LEVEL_FLOOR)], 1.0, 0.0);
        assert!(l > -0.5 && r < -40.0, "hard left: {l} {r}");
        let (l, _) = run(&[p, ("side", LEVEL_FLOOR)], 1.0, 1.0);
        assert!(l.abs() < 0.3, "{l}");
        let (l, _) = run(&[p, ("side", LEVEL_FLOOR)], 1.0, 0.1);
        assert!(l < -40.0, "{l}");
        for (x, gl, gr) in [(1.0, 1.0, 0.0), (2.0, 0.0, 1.0), (3.0, 1.0, -1.0)] {
            let (l, r) = run(&[p, ("extract", x), ("center", LEVEL_FLOOR)], gl, gr);
            assert!(l.max(r) < -40.0, "{x}: {l} {r}");
            let (l, r) = run(&[p, ("extract", x), ("side", LEVEL_FLOOR)], gl, gr);
            assert!(l.max(r).abs() < 0.3, "{x}: {l} {r}");
        }
        let (l, _) = run(&[p, ("range", 1.0), ("center", LEVEL_FLOOR)], 1.0, 1.0);
        assert!(l > -0.5, "a 1 kHz tone is not bass: {l}");
    }

    /// Two sounds over each other at every frequency: one in the middle,
    /// one off to a side. Precise tells them apart better, and at equal
    /// levels gives exactly what came in.
    #[test]
    fn precise_parts_what_overlaps() {
        let rate = 48_000u32;
        let frames = rate as usize * 2;
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        // (Each comes and goes, out of step.)
        let (mut mid, mut side) = (Vec::new(), Vec::new());
        for i in 0..frames {
            let t = i as f32 / rate as f32;
            mid.push(noise() * (0.55 + 0.45 * (TAU * 2.3 * t).sin()));
            side.push(noise() * (0.55 + 0.45 * (TAU * 1.7 * t).cos()));
        }
        let mix: Vec<f32> = (0..frames).flat_map(|i| [mid[i] + side[i], mid[i] + side[i] * 0.2]).collect();
        let off = |method: f64, list: &[(&str, f64)], want: &dyn Fn(usize) -> [f32; 2]| {
            let mut all = vec![("method", method)];
            all.extend_from_slice(list);
            let mut fx = CenterExtractor::new(&params(&all), rate);
            let lat = fx.latency();
            let mut buf = mix.clone();
            buf.resize((frames + lat) * 2, 0.0);
            fx.process(&mut buf);
            let (mut err, mut sum) = (1e-20f32, 0.0f32);
            for i in 12_000..frames - 12_000 {
                let w = want(i);
                for c in 0..2 {
                    err += (buf[(i + lat) * 2 + c] - w[c]).powi(2);
                    sum += w[c].powi(2);
                }
            }
            10.0 * (sum / err).log10()
        };
        let alone = |i: usize| [mid[i], mid[i]];
        let (old, new) = (off(0.0, &[("side", LEVEL_FLOOR)], &alone), off(PRECISE, &[("side", LEVEL_FLOOR)], &alone));
        assert!(new > old + 1.0, "classic {old} dB, precise {new} dB");
        let same = off(PRECISE, &[], &|i| [mix[i * 2], mix[i * 2 + 1]]);
        assert!(same > 90.0, "{same}");
    }

    #[test]
    fn leaves_frequencies_outside_the_range_alone() {
        let (l, _) = run(&[("range", 1.0), ("center", LEVEL_FLOOR)], 1.0, 1.0);
        assert!(l > -1.0, "a 1 kHz tone is not bass: {l}");
    }
}
