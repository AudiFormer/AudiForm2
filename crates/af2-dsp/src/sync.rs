// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Lining up two recordings of the same performance that came off tape
//! separately: finding the time map between them ([`analyse`]) and playing
//! one of them through it ([`render`]).
//!
//! Two transfers differ by an offset, by a speed, and by a slow wander of
//! that speed. They may also be different mixes, so no single moment can be
//! trusted: a voice only one of them has, a fade, a repeated bar. The map is
//! therefore found from coarse to fine, each step looking only a little way
//! round the last:
//!
//! 1. the rhythm of both (energy rises in bands) gives a straight line, then
//!    a path round it, good to about a hundredth of a second;
//! 2. whitened cross-correlation of the audio itself, with the speed already
//!    taken out, follows the path to a fraction of a millisecond;
//! 3. a matched filter: the fixed difference between the two mixes (level,
//!    EQ, panning, polarity) is estimated over the whole recording, and what
//!    is left at each moment and frequency says how much to trust it there.
//!    The delay is read from the trusted parts, to far below a sample.
//!
//! Every step ends in the same smoother: the speed of a tape changes slowly,
//! so moments that say little are filled in from their neighbours. How
//! slowly is learned from the recording, by testing how well one half of the
//! spectrum predicts the other; the same two halves say how far off the
//! result may still be.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use af2_core::{AudioBuffer, Range};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::resample::resample_long;
use crate::watch::Watch;

type C32 = Complex<f32>;
type C64 = Complex<f64>;

/// The steps [`analyse`] tells its [`Watch`] about, in all.
pub const ANALYSE_STEPS: usize = 1320;

/// The furthest apart two speeds may be, either way in steps of
/// [`SPEED_STEP`]: about a semitone and a half, what a turntable's pitch
/// slider covers.
const SPEEDS: i32 = 11;
const SPEED_STEP: f64 = 0.008;

/// The shortest recording there is enough to go on in, in seconds.
pub const SHORTEST: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncError {
    Stopped,
    TooShort,
    /// One of the two has no sound at all.
    Silent,
}

/// Where in the source each moment of the reference is, in seconds, so it
/// holds at any sample rate. One smooth curve, or, where tape was spliced
/// in one file and not in the other, several, each with its own stretch of
/// the reference.
#[derive(Debug, Clone)]
pub struct TimeMap {
    parts: Vec<Part>,
}

#[derive(Debug, Clone)]
struct Part {
    /// The stretch of the reference it is for. Between two parts there may
    /// be a gap, for which the source has nothing.
    from: f64,
    to: f64,
    curve: Curve,
}

/// A place where the two files were cut differently.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Splice {
    /// Seconds into the reference.
    pub time: f64,
    /// How much the source has there that the reference lacks, in seconds;
    /// below zero, how much it lacks.
    pub extra: f64,
}

/// Shorter holes than this are bridged with the sound round them.
const HOLE: f64 = 0.05;
/// How long one part takes to give way to the next, in seconds.
const JOIN: f64 = 0.005;

impl TimeMap {
    fn whole(curve: Curve) -> TimeMap {
        TimeMap { parts: vec![Part { from: f64::MIN, to: f64::MAX, curve }] }
    }

    fn part(&self, t: f64) -> usize {
        self.parts.partition_point(|p| p.from <= t).max(1) - 1
    }

    /// The source time, in seconds, that belongs at `t` in the reference.
    pub fn at(&self, t: f64) -> f64 {
        self.parts[self.part(t)].curve.at(t)
    }

    /// Whether the source has anything for `t`, as far as splices go.
    pub fn covers(&self, t: f64) -> bool {
        t <= self.parts[self.part(t)].to
    }

    /// The reference time at which the source time `s` belongs; for what
    /// was cut out, that of the nearest thing that wasn't.
    pub fn back(&self, s: f64) -> f64 {
        let mut near = (f64::MAX, 0.0);
        for p in &self.parts {
            let t = p.curve.back(s);
            let c = t.clamp(p.from, p.to);
            if (t - c).abs() < near.0 {
                near = ((t - c).abs(), c);
            }
        }
        near.1
    }

    /// Joins parts again whose cut turned out to be none: the map goes on
    /// across it as if it weren't there.
    fn mend(&mut self) {
        let mut k = 1;
        while k < self.parts.len() {
            let (p, q) = (&self.parts[k - 1], &self.parts[k]);
            if p.to == q.from && (q.curve.at(q.from) - p.curve.at(p.to)).abs() < 3e-4 {
                let mid = p.to;
                let ease = |t: f64| (0.5 + (t - mid) / 0.5).clamp(0.0, 1.0);
                let y = (0..p.curve.y.len())
                    .map(|i| {
                        let t = i as f64 * p.curve.step;
                        let e = ease(t);
                        p.curve.at(t) * (1.0 - e) + q.curve.at(t) * e
                    })
                    .collect();
                let part = Part { from: p.from, to: q.to, curve: Curve::through(p.curve.step, y) };
                self.parts[k - 1] = part;
                self.parts.remove(k);
            } else {
                k += 1;
            }
        }
    }

    /// The map for the same two files when the reference has `r` seconds more
    /// at its start, and the source `s`.
    fn moved(mut self, r: f64, s: f64) -> TimeMap {
        for p in &mut self.parts {
            // (The outer ends are the ends of time and stay there.)
            p.from = if p.from == f64::MIN { p.from } else { p.from + r };
            p.to = if p.to == f64::MAX { p.to } else { p.to + r };
            p.curve.start += r;
            p.curve.y.iter_mut().for_each(|y| *y += s);
        }
        self
    }

    /// Takes out parts that end before they begin. A stretch the source
    /// seems to lack can be longer than the part that comes after it; then
    /// nothing is left of that part.
    fn drop_empty(&mut self) {
        let mut k = 1;
        while k < self.parts.len() {
            if self.parts[k].to > self.parts[k].from {
                k += 1;
                continue;
            }
            self.parts.remove(k);
            let end = self.parts[k - 1].to;
            match self.parts.get_mut(k) {
                Some(next) => next.from = next.from.max(end),
                None => self.parts[k - 1].to = f64::MAX,
            }
        }
    }

    /// Where the two were cut differently.
    pub fn splices(&self) -> Vec<Splice> {
        self.parts
            .windows(2)
            .map(|p| Splice {
                time: p[0].to,
                extra: p[1].curve.at(p[1].from) - p[0].curve.at(p[0].to) - (p[1].from - p[0].to),
            })
            .collect()
    }

    /// Whether one curve goes for all from `a` to `b`.
    fn same(&self, a: f64, b: f64) -> bool {
        self.part(a) == self.part(b) && self.covers(b)
    }
}

/// A smooth curve through evenly spaced knots, straight beyond both ends.
#[derive(Debug, Clone)]
struct Curve {
    /// Where the first knot is.
    start: f64,
    step: f64,
    y: Vec<f64>,
    /// Second derivatives at the knots (a natural cubic spline).
    m: Vec<f64>,
}

impl Curve {
    /// The curve through `y`, one value every `step` seconds from 0.
    fn through(step: f64, mut y: Vec<f64>) -> Curve {
        while y.len() < 2 {
            y.push(y.last().map_or(0.0, |v| v + step));
        }
        let n = y.len();
        let mut m = vec![0.0; n];
        // The usual three-term system, solved forwards and back.
        let mut c = vec![0.0; n];
        for i in 1..n - 1 {
            let d = 6.0 * (y[i + 1] - 2.0 * y[i] + y[i - 1]) / (step * step);
            let p = 4.0 - c[i - 1];
            c[i] = 1.0 / p;
            m[i] = (d - m[i - 1]) / p;
        }
        for i in (1..n - 1).rev() {
            m[i] -= c[i] * m[i + 1];
        }
        Curve { start: 0.0, step, y, m }
    }

    /// The source time, in seconds, that belongs at `t` in the reference.
    fn at(&self, t: f64) -> f64 {
        let n = self.y.len();
        let h = self.step;
        let t = t - self.start;
        let x = t / h;
        if x <= 0.0 {
            return self.y[0] + t * self.end_slope(true);
        }
        if x >= (n - 1) as f64 {
            return self.y[n - 1] + (t - (n - 1) as f64 * h) * self.end_slope(false);
        }
        let i = (x as usize).min(n - 2);
        let (b, a) = (x - i as f64, 1.0 - (x - i as f64));
        a * self.y[i]
            + b * self.y[i + 1]
            + ((a * a * a - a) * self.m[i] + (b * b * b - b) * self.m[i + 1]) * h * h / 6.0
    }

    /// The speed beyond an end: what it was on average near there, as the
    /// very last knots have little to hold them.
    fn end_slope(&self, first: bool) -> f64 {
        let n = self.y.len();
        let k = ((10.0 / self.step) as usize).clamp(1, n - 1);
        let (a, b) = if first { (0, k) } else { (n - 1 - k, n - 1) };
        (self.y[b] - self.y[a]) / (k as f64 * self.step)
    }

    /// The reference time at which the source time `s` belongs.
    fn back(&self, s: f64) -> f64 {
        // The speed is always near 1, so this settles in a few steps.
        let mut t = self.start + s - self.y[0];
        for _ in 0..60 {
            let e = self.at(t) - s;
            t -= e;
            if e.abs() < 1e-12 {
                break;
            }
        }
        t
    }
}

/// How the map did at one moment of the reference.
#[derive(Debug, Clone, Copy)]
pub struct Point {
    /// Seconds into the reference.
    pub time: f64,
    /// 0 to 1: how much there was to go on here. Low where the map was
    /// filled in from its neighbours.
    pub confidence: f32,
    /// How far the map may still be off here, in seconds, going by how far
    /// two halves of the spectrum disagree. None where there was too little
    /// to tell.
    pub stray: Option<f64>,
}

/// What [`analyse`] found.
#[derive(Debug, Clone)]
pub struct Sync {
    pub map: TimeMap,
    pub points: Vec<Point>,
    /// Where the source's first sample lands in the reference, in seconds.
    pub offset: f64,
    /// The source's speed against the reference, over the part they share:
    /// 0.004 when it has to be played 0.4 % faster to keep up.
    pub speed: f64,
    /// How far the source would drift at most from the best single offset
    /// and speed, in seconds: what the map is for.
    pub wander: f64,
    /// The typical and the 95th-percentile stray, in seconds.
    pub stray: f64,
    pub stray_most: f64,
    /// The source is upside down against the reference.
    pub inverted: bool,
    /// The part of the reference the source covers, in seconds.
    pub shared: (f64, f64),
    /// Where the two were cut differently.
    pub splices: Vec<Splice>,
    /// The two may not be the same recording at all: this is the best there
    /// was, but little in them agrees.
    pub weak: bool,
    /// One file is far longer than the other, and this is the stretch of it,
    /// in its own seconds, where the other was found.
    pub found: Option<Found>,
}

/// Where the shorter file is in the longer one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    /// The longer one is the reference.
    pub in_reference: bool,
    pub from: f64,
    pub to: f64,
}

/// Runs `f` for 0..n on every processor; the results in order. Stops early
/// (None) when the watch does. `share` steps are told to it over the run.
fn each<T: Send>(
    n: usize,
    watch: &Watch,
    share: usize,
    f: impl Fn(usize) -> T + std::marker::Sync,
) -> Option<Vec<T>> {
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<T>>> = Mutex::new((0..n).map(|_| None).collect());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(n);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Relaxed);
                if i >= n || watch.stopped() {
                    return;
                }
                let v = f(i);
                if let Ok(mut o) = out.lock() {
                    o[i] = Some(v);
                }
                watch.add((i + 1) * share / n - i * share / n);
            });
        }
    });
    if n == 0 {
        watch.add(share);
    }
    out.into_inner().ok()?.into_iter().collect()
}

/// The channels to listen to, at `rate`.
fn listen(buf: &AudioBuffer, rate: f64) -> Vec<Vec<f32>> {
    buf.channels
        .iter()
        .take(2)
        .map(|c| resample_long(c, rate / buf.rate as f64, &Watch::default()))
        .collect()
}

// ---- playing through a map ------------------------------------------------

/// A Kaiser-windowed sinc, tabled finely enough that a straight line between
/// neighbouring phases is exact to about -130 dB.
struct Kernel {
    half: usize,
    table: Vec<f32>,
}

const PHASES: usize = 2048;

impl Kernel {
    fn new(half: usize, cutoff: f64, beta: f64) -> Kernel {
        let bessel = |x: f64| {
            let (mut sum, mut term) = (1.0, 1.0);
            for k in 1..60 {
                term *= (x / (2.0 * k as f64)).powi(2);
                sum += term;
            }
            sum
        };
        let i0 = bessel(beta);
        let taps = 2 * half;
        let mut table = Vec::with_capacity((PHASES + 1) * taps);
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let row: Vec<f64> = (0..taps)
                .map(|k| {
                    let x = k as f64 - (half as f64 - 1.0) - frac;
                    let u = x / half as f64;
                    if u.abs() >= 1.0 {
                        return 0.0;
                    }
                    let a = PI * x * cutoff;
                    let sinc = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                    sinc * bessel(beta * (1.0 - u * u).sqrt()) / i0
                })
                .collect();
            // Every phase passes a steady level unchanged.
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Kernel { half, table }
    }

    #[inline]
    fn read(&self, x: &[f32], pos: f64) -> f32 {
        let base = pos.floor();
        let frac = (pos - base) * PHASES as f64;
        let p = (frac as usize).min(PHASES - 1);
        let mix = (frac - p as f64) as f32;
        let taps = 2 * self.half;
        let first = base as i64 - (self.half as i64 - 1);
        let n = x.len() as i64;
        if first >= n || first + taps as i64 <= 0 {
            return 0.0;
        }
        let r0 = &self.table[p * taps..(p + 1) * taps];
        let r1 = &self.table[(p + 1) * taps..(p + 2) * taps];
        let lo = (-first).max(0) as usize;
        let hi = (n - first).min(taps as i64) as usize;
        let src = &x[(first + lo as i64) as usize..(first + hi as i64) as usize];
        let (r0, r1) = (&r0[lo..hi], &r1[lo..hi]);
        // Eight sums side by side, which the compiler does at once.
        let mut acc = [0.0f32; 8];
        let whole = src.len() / 8 * 8;
        for ((s, a), b) in src[..whole]
            .chunks_exact(8)
            .zip(r0[..whole].chunks_exact(8))
            .zip(r1[..whole].chunks_exact(8))
        {
            for k in 0..8 {
                acc[k] += s[k] * (a[k] + mix * (b[k] - a[k]));
            }
        }
        let mut sum: f32 = acc.iter().sum();
        for k in whole..src.len() {
            sum += src[k] * (r0[k] + mix * (r1[k] - r0[k]));
        }
        sum
    }
}

/// `source` played through `map`, from `from` to `to` seconds of the
/// reference, at its own sample rate: pitch follows speed, as on tape. All
/// channels go through the one map. Silence where the source has nothing.
/// The watch is told about every sample made.
pub fn render(source: &AudioBuffer, map: &TimeMap, from: f64, to: f64, watch: &Watch) -> AudioBuffer {
    const PIECE: usize = 1 << 14;
    let rate = source.rate as f64;
    let frames = ((to - from) * rate).round().max(0.0) as usize;
    // Where the source runs faster than it is written, what would fold over
    // is taken off first.
    let fastest = map
        .parts
        .iter()
        .flat_map(|p| p.curve.y.windows(2).map(|y| (y[1] - y[0]) / p.curve.step))
        .fold(1.0, f64::max);
    let kernel = Kernel::new(128, 1.0 / fastest, 11.0);
    // The frames of the source that are heard, when they are few of many.
    let within = {
        let edge = |t: f64| map.parts.iter().map(move |p| p.curve.at(t.clamp(p.from, p.to)) * rate);
        let (a, b) = edge(from).chain(edge(to)).fold((f64::MAX, 0.0f64), |(a, b), v| (a.min(v), b.max(v)));
        let a = (a - rate).clamp(0.0, source.frames() as f64) as usize;
        let n = ((b + rate).max(0.0) as usize).min(source.frames()).saturating_sub(a);
        (n < source.frames() / 2).then_some((a, n))
    };
    let channels = source
        .channels
        .iter()
        .map(|c| {
            // A song out of an album: only what is played is unpacked.
            let part;
            let (c, skip): (&[f32], f64) = match within {
                Some((a, n)) => {
                    let mut v = vec![0.0; n];
                    c.read(a, &mut v);
                    part = v;
                    (&part, a as f64)
                }
                None => (c, 0.0),
            };
            let mut out = vec![0.0f32; frames];
            let pieces = Mutex::new(out.chunks_mut(PIECE).enumerate());
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
            std::thread::scope(|s| {
                for _ in 0..threads.min(frames.div_ceil(PIECE)) {
                    s.spawn(|| loop {
                        let Some((k, part)) = pieces.lock().ok().and_then(|mut p| p.next()) else {
                            return;
                        };
                        for (i, o) in part.iter_mut().enumerate() {
                            let t = from + (k * PIECE + i) as f64 / rate;
                            *o = heard(map, t, |s| kernel.read(c, s * rate - skip));
                        }
                        if !watch.add(part.len()) {
                            return;
                        }
                    });
                }
            });
            out
        })
        .collect();
    AudioBuffer {
        rate: source.rate,
        channels: af2_core::chans(channels),
    }
}

/// What `read` gives for the source time at `t`; round a splice, one part
/// giving way to the next, and silence where the source has nothing.
#[inline]
fn heard(map: &TimeMap, t: f64, read: impl Fn(f64) -> f32) -> f32 {
    let k = map.part(t);
    let p = &map.parts[k];
    let ramp = |x: f64| (0.5 + x / JOIN).clamp(0.0, 1.0) as f32;
    // How much of this part, coming in after `from` and leaving at `to`.
    let (come, stay) = (ramp(t - p.from), ramp(p.to - t));
    let mut v = 0.0;
    if come.min(stay) > 0.0 {
        v = come * stay * read(p.curve.at(t));
    }
    if come < 1.0 && k > 0 {
        let q = &map.parts[k - 1];
        v += ramp(q.to - t) * read(q.curve.at(t));
    }
    if let Some(q) = map.parts.get(k + 1) {
        let x = ramp(t - q.from);
        if x > 0.0 {
            v += x * read(q.curve.at(t));
        }
    }
    v
}

// ---- the smoother ---------------------------------------------------------

/// The curve nearest the points `y` (trusted by `w`) whose speed changes
/// least: the sum of w (x - y)^2 plus `stiff` times the squared second
/// differences is smallest.
fn smooth(y: &[f64], w: &[f64], stiff: f64) -> Vec<f64> {
    let n = y.len();
    if n < 3 {
        return y.to_vec();
    }
    // The system has five diagonals; factor it as L D L'.
    let tiny = stiff * 1e-12 + 1e-30;
    let (mut d, mut l1, mut l2) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    let mut z = vec![0.0; n];
    let inner = |i: usize| (i < n - 2) as u8 as f64;
    for i in 0..n {
        let mid = inner(i)
            + if i >= 1 { 4.0 * inner(i - 1) } else { 0.0 }
            + if i >= 2 { inner(i - 2) } else { 0.0 };
        let mut dd = w[i] + tiny + stiff * mid;
        let mut zz = w[i] * y[i] + tiny * y[i];
        if i >= 2 {
            l2[i] = stiff * inner(i - 2) / d[i - 2];
        }
        if i >= 1 {
            let off = -2.0 * inner(i - 1) - if i >= 2 { 2.0 * inner(i - 2) } else { 0.0 };
            let mut o = stiff * off;
            if i >= 2 {
                o -= l2[i] * d[i - 2] * l1[i - 1];
            }
            l1[i] = o / d[i - 1];
            dd -= l1[i] * l1[i] * d[i - 1];
            zz -= l1[i] * z[i - 1];
        }
        if i >= 2 {
            dd -= l2[i] * l2[i] * d[i - 2];
            zz -= l2[i] * z[i - 2];
        }
        d[i] = dd;
        z[i] = zz;
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        x[i] = z[i] / d[i];
        if i + 1 < n {
            x[i] -= l1[i + 1] * x[i + 1];
        }
        if i + 2 < n {
            x[i] -= l2[i + 2] * x[i + 2];
        }
    }
    x
}

fn median(mut v: Vec<f64>) -> f64 {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return 0.0;
    }
    let k = v.len() / 2;
    *v.select_nth_unstable_by(k, f64::total_cmp).1
}

fn percentile(mut v: Vec<f64>, p: f64) -> f64 {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return 0.0;
    }
    let k = ((v.len() - 1) as f64 * p).round() as usize;
    *v.select_nth_unstable_by(k, f64::total_cmp).1
}

/// [`smooth`], in which a point far off pulls no harder than one a little
/// off. (Letting go of it altogether would let a true bend that was missed
/// once be missed for good.)
fn smooth_robust(y: &[f64], w: &[f64], stiff: f64) -> Vec<f64> {
    let mut now = w.to_vec();
    let mut x = smooth(y, &now, stiff);
    for _ in 0..10 {
        let off: Vec<f64> = (0..y.len()).map(|i| (y[i] - x[i]) * w[i].sqrt()).collect();
        let used: Vec<f64> = (0..y.len()).filter(|&i| w[i] > 0.0).map(|i| off[i].abs()).collect();
        let scale = 1.48 * median(used) + 1e-15;
        for i in 0..y.len() {
            now[i] = w[i] / (off[i].abs() / (2.0 * scale)).max(1.0);
        }
        x = smooth(y, &now, stiff);
    }
    x
}

/// How stiff [`smooth`] must be, for points `dt` apart, when the speed
/// wanders by `sigma` over a second.
fn stiffness(sigma: f64, dt: f64) -> f64 {
    1.0 / (sigma * sigma * dt * dt * dt)
}

/// The best path through rows of scores: one column per row, moving at most
/// `reach` columns a row for `cost` times the distance squared (a tape drifts,
/// it doesn't dart), or for the price of `jump` any distance.
fn path(rows: &[Vec<f32>], reach: usize, cost: f32, jump: f32) -> Vec<usize> {
    let Some(first) = rows.first() else { return Vec::new() };
    let n = first.len();
    let mut best = first.clone();
    let mut from: Vec<Vec<u16>> = Vec::with_capacity(rows.len());
    for row in &rows[1..] {
        let top = (0..n).max_by(|&a, &b| best[a].total_cmp(&best[b])).unwrap_or(0);
        let mut next = vec![best[top] - jump; n];
        let mut f = vec![top as u16; n];
        for j in 0..n {
            for k in j.saturating_sub(reach)..=(j + reach).min(n - 1) {
                let v = best[k] - cost * (j.abs_diff(k) as f32).powi(2);
                if v > next[j] {
                    next[j] = v;
                    f[j] = k as u16;
                }
            }
            next[j] += row[j];
        }
        best = next;
        from.push(f);
    }
    let mut j = (0..n).max_by(|&a, &b| best[a].total_cmp(&best[b])).unwrap_or(0);
    let mut out = vec![j];
    for f in from.iter().rev() {
        j = f[j] as usize;
        out.push(j);
    }
    out.reverse();
    out
}

/// The line that runs on through rows of scores with the fewest turns.
/// Parts of a mix can sit at delays of their own that drift against each
/// other. Whichever is loudest at a moment stands out most, and following
/// that would slide from one to the other and back; a tape's own speed
/// hardly ever turns so. That a line is there counts here, not by how much
/// it stands out, and every turn costs. `per` rows make one straight piece.
fn steady(rows: &[Vec<f32>], per: usize, steep: usize, turn: f32) -> Vec<usize> {
    let Some(cols) = rows.first().map(Vec::len) else { return Vec::new() };
    let wide = 4;
    let there: Vec<Vec<f32>> = rows
        .iter()
        .map(|row| {
            let v: Vec<f32> = row.iter().map(|v| (v / 1.6).max(1.0).ln().min(1.0)).collect();
            (0..cols)
                .map(|j| v[j.saturating_sub(wide)..(j + wide + 1).min(cols)].iter().copied().fold(0.0, f32::max))
                .collect()
        })
        .collect();
    let slopes = 2 * steep + 1;
    let off = |s: usize, i: usize, n: usize| -> i64 {
        ((s as i64 - steep as i64) as f64 * i as f64 / n as f64).round() as i64
    };
    // best[column at the start of a piece][slope of the piece before it]
    let mut best = vec![0.0f32; cols * slopes];
    let mut from: Vec<Vec<u16>> = Vec::new();
    for piece in there.chunks(per) {
        // Turning: the best slope to come from, for each slope to go on with.
        let mut turned = vec![0u16; cols * slopes];
        let mut next = vec![f32::MIN; cols * slopes];
        for j in 0..cols {
            let b = &best[j * slopes..(j + 1) * slopes];
            let mut v = b.to_vec();
            let mut f: Vec<u16> = (0..slopes as u16).collect();
            for s in 1..slopes {
                if v[s - 1] - turn > v[s] {
                    (v[s], f[s]) = (v[s - 1] - turn, f[s - 1]);
                }
            }
            for s in (0..slopes - 1).rev() {
                if v[s + 1] - turn > v[s] {
                    (v[s], f[s]) = (v[s + 1] - turn, f[s + 1]);
                }
            }
            for s in 0..slopes {
                let end = j as i64 + off(s, per, per);
                if v[s] == f32::MIN || !(0..cols as i64).contains(&end) {
                    continue;
                }
                let sum: f32 =
                    piece.iter().enumerate().map(|(i, row)| row[(j as i64 + off(s, i, per)) as usize]).sum();
                let k = end as usize * slopes + s;
                next[k] = v[s] + sum;
                turned[k] = f[s];
            }
        }
        best = next;
        from.push(turned);
    }
    let top = (0..best.len()).max_by(|&a, &b| best[a].total_cmp(&best[b])).unwrap_or(0);
    let (mut j, mut s) = (top / slopes, top % slopes);
    let mut out = vec![0; rows.len()];
    for (k, turned) in from.iter().enumerate().rev() {
        let start = j as i64 - off(s, per, per);
        for i in 0..per.min(rows.len() - k * per) {
            out[k * per + i] = (start + off(s, i, per)) as usize;
        }
        s = turned[j * slopes + s] as usize;
        j = start as usize;
    }
    out
}

// ---- step 1: rhythm -------------------------------------------------------

const BANDS: usize = 24;
/// Rhythm frames in a second.
const FPS: f64 = 100.0;

/// Energy rises in bands, [`FPS`] a second, each band evened out.
fn rhythm(ch: &[Vec<f32>], rate: f64) -> Vec<[f32; BANDS]> {
    let size = ((0.046 * rate) as usize).next_power_of_two();
    let len = ch.iter().map(Vec::len).max().unwrap_or(0);
    rhythm_of(ch.len(), len, size, rate, &Watch::default(), |c, at, out| {
        let x = ch[c].get(at..).unwrap_or(&[]);
        let n = x.len().min(out.len());
        out[..n].copy_from_slice(&x[..n]);
    })
    .unwrap_or_default()
}

/// [`rhythm`] of `len` frames of `chans` channels, heard through windows of
/// `size`. `read` fills a buffer of zeros with the frames from a place on.
fn rhythm_of(
    chans: usize,
    len: usize,
    size: usize,
    rate: f64,
    watch: &Watch,
    read: impl Fn(usize, usize, &mut [f32]) + std::marker::Sync,
) -> Option<Vec<[f32; BANDS]>> {
    let frames = (len as f64 / rate * FPS) as usize;
    let win = crate::fft::hann(size);
    let plan = FftPlanner::<f32>::new().plan_fft_forward(size);
    let edge = |b: usize| 100.0 * (50.0f64).powf(b as f64 / BANDS as f64) * size as f64 / rate;
    let power = each(frames.div_ceil(512), watch, 0, |c| {
        let mut z = vec![C32::default(); size];
        let mut out = Vec::new();
        // All the sound these frames need, from half a window early on.
        let base = (c as f64 * 512.0 / FPS * rate) as i64 - size as i64 / 2;
        let lead = (-base).max(0) as usize;
        let n = (512.0 / FPS * rate) as usize + size + 2;
        let ch: Vec<Vec<f32>> = (0..chans)
            .map(|c| {
                let mut v = vec![0.0f32; n];
                read(c, (base + lead as i64) as usize, &mut v[lead..]);
                v
            })
            .collect();
        for f in c * 512..((c + 1) * 512).min(frames) {
            let mut e = [0.0f32; BANDS];
            let at = ((f as f64 / FPS * rate) as i64 - size as i64 / 2 - base) as usize;
            for x in &ch {
                for (k, v) in z.iter_mut().enumerate() {
                    *v = C32::new(x[at + k] * win[k] as f32, 0.0);
                }
                plan.process(&mut z);
                for (b, e) in e.iter_mut().enumerate() {
                    let lo = (edge(b) as usize).clamp(1, size / 2 - 1);
                    let hi = (edge(b + 1) as usize).clamp(lo + 1, size / 2);
                    *e += z[lo..hi].iter().map(|v| v.norm_sqr()).sum::<f32>();
                }
            }
            out.push(e);
        }
        out
    })?
    .concat();
    let mut out = vec![[0.0f32; BANDS]; frames];
    for b in 0..BANDS {
        let floor = power.iter().map(|p| p[b] as f64).sum::<f64>() / frames.max(1) as f64 * 1e-3 + 1e-12;
        let log: Vec<f32> = power.iter().map(|p| (p[b] as f64 + floor).ln() as f32).collect();
        let rise: Vec<f64> = (0..frames)
            .map(|i| (log[i] - log[i.saturating_sub(2)]).max(0.0) as f64)
            .collect();
        let near = running_mean(&rise, 201);
        let flat: Vec<f64> = rise.iter().zip(&near).map(|(a, b)| a - b).collect();
        let rms = (flat.iter().map(|v| v * v).sum::<f64>() / frames.max(1) as f64).sqrt() + 1e-9;
        for (o, v) in out.iter_mut().zip(&flat) {
            o[b] = (v / rms) as f32;
        }
    }
    Some(out)
}

/// The mean over `width` (odd) values round each, fewer at the ends.
fn running_mean(x: &[f64], width: usize) -> Vec<f64> {
    let half = width / 2;
    let mut sum = vec![0.0; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        sum[i + 1] = sum[i] + v;
    }
    (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half + 1).min(x.len()));
            (sum[b] - sum[a]) / (b - a) as f64
        })
        .collect()
}

/// `len` frames of rhythm played `speed` times faster, `from` its start.
fn piece(r: &[[f32; BANDS]], from: f64, len: usize, speed: f64) -> Vec<[f32; BANDS]> {
    (0..len)
        .map(|i| {
            let t = from + i as f64 * speed;
            let k = t.floor();
            let f = (t - k) as f32;
            let get = |k: f64| {
                if k < 0.0 { [0.0; BANDS] } else { r.get(k as usize).copied().unwrap_or([0.0; BANDS]) }
            };
            let (a, b) = (get(k), get(k + 1.0));
            std::array::from_fn(|i| a[i] + f * (b[i] - a[i]))
        })
        .collect()
}

/// A straight line from source to reference frames: at `a` + `r` * s.
#[derive(Clone, Copy, Debug)]
struct Line {
    a: f64,
    r: f64,
    score: f32,
}

/// The line through as many of `most` pieces of the source as can be.
fn find_line(rf: &[[f32; BANDS]], sf: &[[f32; BANDS]], most: usize, watch: &Watch) -> Option<Line> {
    let (nr, ns) = (rf.len(), sf.len());
    let len = (ns / 4).clamp(100, 800);
    let count = (ns / (len / 2)).clamp(6, most);
    let size = (nr + 2 * len).next_power_of_two();
    let mut plans = FftPlanner::<f32>::new();
    let (fwd, inv) = (plans.plan_fft_forward(size), plans.plan_fft_inverse(size));
    // Two bands at a time, as the real and the imaginary part: the real part
    // of what comes out is the sum of both.
    let bands: Vec<Vec<C32>> = (0..BANDS / 2)
        .map(|b| {
            let mut z = vec![C32::default(); size];
            for (z, r) in z[len..].iter_mut().zip(rf) {
                *z = C32::new(r[2 * b], r[2 * b + 1]);
            }
            fwd.process(&mut z);
            z
        })
        .collect();
    let speeds: Vec<f64> = (-SPEEDS..=SPEEDS).map(|k| 1.0 + k as f64 * SPEED_STEP).collect();
    let all_speeds = speeds.len();
    // How well each piece of the source fits everywhere, at each speed.
    // A few speeds at a time: against a whole album each takes its megabytes.
    const AT_ONCE: usize = 4;
    let mut best: Option<Line> = None;
    for (done, speeds) in speeds.chunks(AT_ONCE).enumerate() {
        let share = |k: usize| k * 220 / all_speeds;
        let part = share((done * AT_ONCE + speeds.len()).min(all_speeds)) - share(done * AT_ONCE);
        let fits = each(speeds.len() * count, watch, part, |job| {
            let speed = speeds[job / count];
            let from = (job % count) as f64 * (ns as f64 - len as f64 * speed).max(0.0) / (count - 1) as f64;
            let p = piece(sf, from, len, speed);
            let mut sum = vec![C32::default(); size];
            let mut z = vec![C32::default(); size];
            for b in 0..BANDS / 2 {
                z.fill(C32::default());
                for (z, p) in z.iter_mut().zip(&p) {
                    *z = C32::new(p[2 * b], p[2 * b + 1]);
                }
                fwd.process(&mut z);
                for ((s, z), r) in sum.iter_mut().zip(&z).zip(&bands[b]) {
                    *s += r * z.conj();
                }
            }
            inv.process(&mut sum);
            // sum[k]: the piece starting at reference frame k - len.
            let fit: Vec<f32> = sum[..nr + len].iter().map(|v| v.re).collect();
            let rms = (fit.iter().map(|v| (v * v) as f64).sum::<f64>() / fit.len() as f64).sqrt() as f32 + 1e-9;
            // A piece may land a few frames off a straight line.
            const SLACK: usize = 5;
            let mut wide = vec![0.0f32; fit.len()];
            for (i, w) in wide.iter_mut().enumerate() {
                let near = &fit[i.saturating_sub(SLACK)..(i + SLACK + 1).min(fit.len())];
                *w = (near.iter().copied().fold(f32::MIN, f32::max) / rms).min(12.0);
            }
            let mut order: Vec<usize> = (1..fit.len() - 1)
                .filter(|&i| fit[i] > fit[i - 1] && fit[i] >= fit[i + 1] && fit[i] > 2.0 * rms)
                .collect();
            order.sort_by(|&a, &b| fit[b].total_cmp(&fit[a]));
            order.truncate(16);
            (from, wide, order)
        })?;
        let lines = each(speeds.len(), watch, 0, |k| {
            let set = &fits[k * count..(k + 1) * count];
            let mut best = Line { a: 0.0, r: 1.0, score: f32::MIN };
            for (i, a) in set.iter().enumerate() {
                for b in &set[i + 1..] {
                    let run = b.0 - a.0;
                    if run < ns as f64 * 0.15 {
                        continue;
                    }
                    for &x in &a.2 {
                        for &y in &b.2 {
                            let r = (y as f64 - x as f64) / run;
                            if (r * speeds[k] - 1.0).abs() > 0.6 * SPEED_STEP {
                                continue;
                            }
                            let at0 = x as f64 - r * a.0;
                            let score = set
                                .iter()
                                .map(|p| {
                                    let i = (at0 + r * p.0).round();
                                    if i < 0.0 { 0.0 } else { p.1.get(i as usize).copied().unwrap_or(0.0) }
                                })
                                .sum::<f32>()
                                / count as f32;
                            if score > best.score {
                                best = Line { a: at0 - len as f64, r, score };
                            }
                        }
                    }
                }
            }
            best
        })?;
        for l in lines.into_iter().filter(|l| l.score > f32::MIN) {
            if best.is_none_or(|b| l.score >= b.score) {
                best = Some(l);
            }
        }
    }
    best
}

/// How much of the longer file is kept on either side of where the shorter
/// one was found, in seconds: more than [`follow_line`] looks.
const AROUND_IT: f64 = 40.0;

/// Where the shorter of two files is in the other, when that is so much
/// longer (a side of an LP against one song of it) that the rest only gets
/// in the way: the frames of the longer one to look at.
fn locate(short: &AudioBuffer, long: &AudioBuffer, watch: &Watch) -> Option<Range> {
    let hear = |b: &AudioBuffer| {
        let rate = b.rate as f64;
        let size = 1usize << (0.046 * rate).log2().round().max(4.0) as usize;
        rhythm_of(b.num_channels().min(2), b.frames(), size, rate, watch, |c, at, out| {
            let c = &b.channels[c];
            let n = c.len().saturating_sub(at).min(out.len());
            if n > 0 {
                c.read(at, &mut out[..n]);
            }
        })
    };
    let (sf, lf) = (hear(short)?, hear(long)?);
    let line = find_line(&lf, &sf, 16, watch)?;
    let rate = long.rate as f64;
    let at = |t: f64| ((t * rate).max(0.0) as usize).min(long.frames());
    let (from, to) = (line.a / FPS, (line.a + line.r * sf.len() as f64) / FPS);
    Some(Range::new(at(from - AROUND_IT), at(to + AROUND_IT)))
}

/// The path round the line, for every second of the reference: where the
/// source is there (in its own frames), how far that can be trusted, and
/// where it leaps because one of the two was cut.
struct Walk {
    source: Vec<f64>,
    trust: Vec<f64>,
    hop: usize,
    cuts: Vec<f64>,
}

fn follow_line(rf: &[[f32; BANDS]], sf: &[[f32; BANDS]], line: Line, watch: &Watch) -> Option<Walk> {
    let len = (rf.len().min(sf.len()) / 4).clamp(100, 400);
    let hop = (len / 4).min(100);
    // Half a minute either way: a verse cut out or put in.
    let reach = 3000.min(sf.len());
    let speed = 1.0 / line.r;
    // The source at the reference's speed, so that a delay is a shift.
    let even = piece(sf, (-(reach as f64) - len as f64 - line.a) * speed, rf.len() + 2 * (reach + len), speed);
    let count = rf.len() / hop + 1;
    let energy: Vec<f64> = even.iter().map(|v| v.iter().map(|v| (v * v) as f64).sum()).collect();
    let rows = each(count, watch, 60, |i| {
        let at = (i * hop) as i64 - len as i64 / 2;
        let p: Vec<[f32; BANDS]> = (at..at + len as i64)
            .map(|i| usize::try_from(i).ok().and_then(|i| rf.get(i)).copied().unwrap_or([0.0; BANDS]))
            .collect();
        let own: f32 = p.iter().flatten().map(|v| v * v).sum::<f32>() + 1.0;
        let first = (at + len as i64) as usize;
        let mut all: f64 = energy[first..first + len].iter().sum();
        (0..=2 * reach)
            .map(|k| {
                let dot: f32 = p
                    .iter()
                    .zip(&even[first + k..])
                    .map(|(a, b)| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>())
                    .sum();
                let v = dot / (own * (all as f32 + 1.0)).sqrt();
                all += energy.get(first + k + len).unwrap_or(&0.0) - energy[first + k];
                v
            })
            .collect::<Vec<f32>>()
    })?;
    // Staying put has to look worse for some seconds before a leap pays.
    let steps = path(&rows, (hop / 50).max(1), 0.01, 2.5);
    let (leaps, mut stray) = leaps(&steps, 4, 4, 8 * 100 / hop, 3);
    // A stretch that fits nowhere (silence after the end, a passage only one
    // of the two has) lands just anywhere: it is no evidence of a cut.
    let fit = |r: std::ops::Range<usize>| median(r.map(|i| rows[i][steps[i]] as f64).collect());
    // (Where the line says there is no source, nothing could fit.)
    let first = ((line.a / hop as f64).ceil().max(0.0) as usize).min(count);
    let last = (((line.a + line.r * sf.len() as f64) / hop as f64).max(0.0) as usize).min(count);
    let usual = if last > first + 2 { fit(first..last) } else { fit(0..count) };
    let ends: Vec<usize> = [0].into_iter().chain(leaps).chain([count]).collect();
    let mut leaps = Vec::new();
    let mut before = None;
    for w in ends.windows(2).filter(|w| w[0] < w[1]) {
        if fit(w[0]..w[1]) < 0.5 * usual {
            stray[w[0]..w[1]].fill(true);
            continue;
        }
        if let Some(b) = before {
            leaps.push((b + w[0]) / 2);
        }
        before = Some(w[1]);
    }
    let source = |i: usize, j: usize| (i as f64 + j as f64 - reach as f64 - line.a) * speed;
    let mut cuts = Vec::new();
    for &k in &leaps {
        // The path before and after, compared frame by frame.
        let j0 = steps[(0..k).rev().find(|&i| !stray[i]).unwrap_or(0)];
        let j1 = steps[(k..count).find(|&i| !stray[i]).unwrap_or(count - 1)];
        let from = (k * hop).saturating_sub(len + 2 * hop);
        let to = (k * hop + len + 2 * hop).min(rf.len());
        let fit = |i: usize, j: usize| -> f64 {
            let e = &even[i + len + j];
            rf[i].iter().zip(e).map(|(a, b)| (a * b) as f64).sum()
        };
        let (a, b): (Vec<f64>, Vec<f64>) = (from..to).map(|i| (fit(i, j0), fit(i, j1))).unzip();
        cuts.push((from + best_cut(&a, &b, j0.saturating_sub(j1))) as f64);
    }
    Some(Walk {
        source: steps.iter().enumerate().map(|(i, &j)| source(i * hop, j)).collect(),
        trust: (0..count)
            .map(|i| if stray[i] { 0.0 } else { (rows[i][steps[i]].max(0.0) as f64).powi(2) })
            .collect(),
        hop,
        cuts,
    })
}

/// The best place to go from the evidence `a` over to `b`, which starts
/// `gap` further on.
fn best_cut(a: &[f64], b: &[f64], gap: usize) -> usize {
    let mut score: f64 = b.iter().skip(gap).sum();
    let mut best = (score, 0);
    for k in 0..a.len() {
        score += a[k];
        if let Some(v) = b.get(k + gap) {
            score -= v;
        }
        if score > best.0 {
            best = (score, k + 1);
        }
    }
    best.1
}

// ---- steps 2 and 3: the audio itself --------------------------------------

/// Delays read along the reference, `dt` seconds apart from `t0`: how much
/// later than the map says the source's sound is there, and how sharply
/// that is known (1 / variance, up to a common factor).
struct Delays {
    t0: f64,
    dt: f64,
    late: Vec<f64>,
    info: Vec<f64>,
}

/// The readings that belong to each part of the map.
fn spans(map: &TimeMap, dt: f64, count: usize) -> Vec<std::ops::Range<usize>> {
    let edge = |t: f64| ((t / dt).ceil().max(0.0) as usize).min(count);
    let ends: Vec<usize> = map.parts[1..].iter().map(|p| edge(p.from)).chain([count]).collect();
    let mut from = 0;
    ends.into_iter()
        .map(|to| {
            let s = from..to.max(from);
            from = s.end;
            s
        })
        .collect()
}

/// The map after taking `d` into account; `sigma` as in [`stiffness`].
fn bend(map: &TimeMap, d: &Delays, sigma: f64, turn: f64, scale: f64, step: f64, secs: f64) -> TimeMap {
    let parts = map
        .parts
        .iter()
        .zip(spans(map, d.dt, d.late.len()))
        .map(|(p, span)| {
            if span.len() < 3 {
                return p.clone();
            }
            let (line, x) = settle_part(p, d, span.clone(), sigma, turn, scale);
            let curve = Curve::through(d.dt, x);
            let first = d.t0 + span.start as f64 * d.dt;
            let n = (secs / step).ceil() as usize + 2;
            let y = (0..n)
                .map(|i| {
                    let t = i as f64 * step;
                    line.0 + line.1 * t + curve.at(t - first)
                })
                .collect();
            Part { curve: Curve::through(step, y), ..p.clone() }
        })
        .collect();
    TimeMap { parts }
}

/// The smoothed curve at the readings `span` of `d`, less a straight line
/// near it, which is kept apart to keep the numbers small.
fn settle_part(
    p: &Part,
    d: &Delays,
    span: std::ops::Range<usize>,
    sigma: f64,
    turn: f64,
    scale: f64,
) -> ((f64, f64), Vec<f64>) {
    let time = |i: usize| d.t0 + i as f64 * d.dt;
    let (t0, t1) = (time(span.start), time(span.end));
    let r = (p.curve.at(t1) - p.curve.at(t0)) / (t1 - t0);
    let a = p.curve.at(t0) - r * t0;
    // A reading so near a splice that it hears both sides says little.
    let clear = |t: f64| t - p.from > 0.12 && p.to - t > 0.12;
    let y: Vec<f64> =
        span.clone().map(|i| p.curve.at(time(i) - d.late[i]) - a - r * time(i)).collect();
    let w: Vec<f64> = span
        .map(|i| d.info[i] * scale * if clear(time(i)) { 1.0 } else { 1e-3 })
        .collect();
    if turn <= 0.0 {
        return ((a, r), smooth_robust(&y, &w, stiffness(sigma, d.dt)));
    }
    // The record's turning and the rest in turns. The rest first as stiff as
    // it gets, or it would take the turning for its own.
    let mut round = vec![0.0; y.len()];
    let mut x = Vec::new();
    for k in 0..4 {
        let less: Vec<f64> = y.iter().zip(&round).map(|(y, r)| y - r).collect();
        let sigma = if k == 0 { sigma.min(5e-5) } else { sigma };
        x = smooth_robust(&less, &w, stiffness(sigma, d.dt));
        if k < 3 {
            let left: Vec<f64> = y.iter().zip(&x).map(|(y, x)| y - x).collect();
            round = turning(&left, &w, t0, d.dt, turn);
        }
    }
    x.iter_mut().zip(&round).for_each(|(x, r)| *x += r);
    ((a, r), x)
}

/// The part of `y` (trusted by `w`; `dt` seconds apart from `t0`) that comes
/// round `turn` times a second, as a record does whose hole is off centre or
/// that is warped: up to three harmonics, whose size and phase may change
/// over some ten seconds.
fn turning(y: &[f64], w: &[f64], t0: f64, dt: f64, turn: f64) -> Vec<f64> {
    /// Seconds between two fits, and how far each reaches.
    const EVERY: f64 = 4.0;
    const REACH: f64 = 10.0;
    const MOST: usize = 7;
    type Sums = [[f64; MOST + 1]; MOST];
    let harmonics = (1..=3).filter(|h| *h as f64 * turn * dt < 0.35).count();
    let n = 1 + 2 * harmonics;
    let shape = |i: usize| -> [f64; MOST] {
        let mut v = [0.0; MOST];
        v[0] = 1.0;
        for h in 0..harmonics {
            let (sin, cos) = (2.0 * PI * turn * (h + 1) as f64 * (t0 + i as f64 * dt)).sin_cos();
            (v[1 + 2 * h], v[2 + 2 * h]) = (sin, cos);
        }
        v
    };
    // Single readings far off count for less.
    let scale = 2.0 * 1.48 * median((0..y.len()).filter(|&i| w[i] > 0.0).map(|i| y[i].abs() * w[i].sqrt()).collect());
    let secs = y.len() as f64 * dt;
    let count = (secs / EVERY).ceil() as usize + 1;
    let near: Vec<Sums> = (0..count)
        .map(|k| {
            let mid = k as f64 * EVERY;
            let mut sums = [[0.0; MOST + 1]; MOST];
            let from = ((mid - REACH) / dt).ceil().max(0.0) as usize;
            let to = (((mid + REACH) / dt) as usize + 1).min(y.len());
            for i in from..to {
                let u = (i as f64 * dt - mid) / REACH;
                let off = y[i].abs() * w[i].sqrt() / (scale + 1e-30);
                let g = w[i] / off.max(1.0) * (0.5 + 0.5 * (PI * u).cos());
                let v = shape(i);
                for p in 0..n {
                    for q in 0..n {
                        sums[p][q] += g * v[p] * v[q];
                    }
                    sums[p][MOST] += g * v[p] * y[i];
                }
            }
            sums
        })
        .collect();
    let fits: Vec<[f64; MOST]> = (0..count)
        .map(|k| {
            // Where there is little to go on, as it is round about.
            let mut m = near[k];
            for (j, o) in near.iter().enumerate().take(k + 11).skip(k.saturating_sub(10)) {
                let g = 0.03 * (1.0 - k.abs_diff(j) as f64 / 11.0);
                m.iter_mut().flatten().zip(o.iter().flatten()).for_each(|(m, o)| *m += g * o);
            }
            solve(&mut m, n)
        })
        .collect();
    (0..y.len())
        .map(|i| {
            let x = i as f64 * dt / EVERY;
            let k = (x as usize).min(count - 2);
            let f = x - k as f64;
            let v = shape(i);
            (1..n).map(|p| v[p] * (fits[k][p] * (1.0 - f) + fits[k + 1][p] * f)).sum()
        })
        .collect()
}

/// Solves the first `n` equations of `m`, whose last column is the right
/// side; the matrix is symmetric and has no negative side to it.
fn solve<const N: usize, const M: usize>(m: &mut [[f64; M]; N], n: usize) -> [f64; N] {
    let least = (0..n).map(|i| m[i][i]).sum::<f64>() * 1e-6 + 1e-300;
    (0..n).for_each(|i| m[i][i] += least);
    for i in 0..n {
        let row = m[i];
        for below in m.iter_mut().take(n).skip(i + 1) {
            let f = below[i] / row[i];
            (i..n).chain([M - 1]).for_each(|c| below[c] -= f * row[c]);
        }
    }
    let mut x = [0.0; N];
    for i in (0..n).rev() {
        let known: f64 = (i + 1..n).map(|c| m[i][c] * x[c]).sum();
        x[i] = (m[i][M - 1] - known) / m[i][i];
    }
    x
}

/// The slowest and fastest a record is taken to turn, in turns a second:
/// 33, 45 and 78 rpm, each with room for a speed that is off.
const TURNS: (f64, f64) = (0.45, 1.5);

/// Whether what is left of the readings once all slow changes are out comes
/// round at a steady rate, and how many times a second. Only what both
/// halves of the spectrum have counts.
fn find_turn(map: &TimeMap, d: &[Delays; 2], scale: f64) -> Option<f64> {
    const BLOCK: f64 = 24.0;
    let left = [0, 1].map(|h| {
        let slow = settle(map, &d[h], 5e-5, 0.0, scale);
        let at = |i: usize| map.at(d[h].t0 + i as f64 * d[h].dt - d[h].late[i]);
        let off: Vec<f64> = slow.iter().enumerate().map(|(i, s)| at(i) - s).collect();
        let most = 4.0 * 1.48 * median(off.iter().map(|v| v.abs()).collect());
        off.into_iter().zip(&d[h].info).map(|(v, w)| if *w > 0.0 { v.clamp(-most, most) } else { 0.0 }).collect()
    });
    let left: [Vec<f64>; 2] = left;
    let dt = d[0].dt;
    let per = ((BLOCK / dt) as usize).min(left[0].len()).max(1);
    let rates: Vec<f64> = (0..).map(|k| TURNS.0 - 0.15 + k as f64 * 0.01).take_while(|f| *f < TURNS.1 + 0.15).collect();
    let power: Vec<f64> = rates
        .iter()
        .map(|f| {
            let blocks = left[0].chunks(per).zip(left[1].chunks(per));
            blocks
                .map(|(a, b)| {
                    let sum = |x: &[f64]| -> C64 {
                        let n = x.len() as f64;
                        x.iter()
                            .enumerate()
                            .map(|(i, v)| {
                                let shape = 0.5 - 0.5 * (2.0 * PI * (i as f64 + 0.5) / n).cos();
                                C64::from_polar(v * shape, -2.0 * PI * f * i as f64 * dt)
                            })
                            .sum()
                    };
                    (sum(a) * sum(b).conj()).re
                })
                .sum::<f64>()
        })
        .collect();
    let best = (0..rates.len())
        .filter(|&k| (TURNS.0..=TURNS.1).contains(&rates[k]))
        .max_by(|&a, &b| power[a].total_cmp(&power[b]))?;
    let round = (0..rates.len()).filter(|&k| k.abs_diff(best) > 8).map(|k| power[k].max(0.0)).collect();
    (power[best] > 8.0 * median(round)).then_some(rates[best])
}

/// The smoothed source times at all of `d`'s readings.
fn settle(map: &TimeMap, d: &Delays, sigma: f64, turn: f64, scale: f64) -> Vec<f64> {
    let mut out = Vec::with_capacity(d.late.len());
    for (p, span) in map.parts.iter().zip(spans(map, d.dt, d.late.len())) {
        let time = |i: usize| d.t0 + i as f64 * d.dt;
        if span.len() < 3 {
            out.extend(span.map(|i| p.curve.at(time(i))));
            continue;
        }
        let (line, x) = settle_part(p, d, span.clone(), sigma, turn, scale);
        out.extend(span.zip(x).map(|(i, x)| line.0 + line.1 * time(i) + x));
    }
    out
}

/// The map with a further cut before each of the readings `cuts`, `dt`
/// apart. Both sides are the same curve until they are bent.
fn recut(map: &TimeMap, cuts: &[usize], dt: f64) -> TimeMap {
    let mut parts = Vec::new();
    for p in &map.parts {
        let mut from = p.from;
        for &c in cuts {
            let t = (c as f64 - 0.5) * dt;
            if t > from && t < p.to {
                parts.push(Part { from, to: t, curve: p.curve.clone() });
                from = t;
            }
        }
        parts.push(Part { from, to: p.to, curve: p.curve.clone() });
    }
    TimeMap { parts }
}

/// Puts every cut where the audio (at a low `rate`) changes from fitting the
/// part before to fitting the part after, looking `within` seconds round it.
fn place_cuts(map: &mut TimeMap, a: &[Vec<f32>], b: &[Vec<f32>], rate: f64, within: f64) {
    const HOP: f64 = 0.005;
    let kernel = Kernel::new(16, 1.0, 6.0);
    let step = (HOP * rate) as usize;
    let win = 8 * step;
    // Highs up a little: they tell a fit from a near miss.
    let crisp = |x: Vec<f32>| -> Vec<f32> { x.windows(2).map(|w| w[1] - 0.9 * w[0]).collect() };
    for k in 1..map.parts.len() {
        let (p, q) = (map.parts[k - 1].clone(), map.parts[k].clone());
        let mid = (p.to + q.from) / 2.0;
        let span = q.from - p.to;
        // No further than half way to the next cut.
        let lo = (mid - span / 2.0 - within).max((p.from.max(0.0) + p.to) / 2.0).max(0.0);
        let end = a.iter().map(Vec::len).max().unwrap_or(0) as f64 / rate;
        let hi = (mid + span / 2.0 + within).min((q.from + q.to.min(end)) / 2.0);
        let (lo, hi) = match rough_cut(a, b, rate, &p.curve, &q.curve, lo, hi) {
            Some(t) => ((t - 0.3).max(lo), (t + span + 0.3).min(hi)),
            None => (lo, hi),
        };
        let frames = ((hi - lo) / (step as f64 / rate)) as usize;
        if frames < 4 {
            continue;
        }
        let first = (lo * rate) as i64 - win as i64 / 2;
        let n = frames * step + win + 1;
        let r: Vec<Vec<f32>> = a.iter().map(|x| crisp(cut(x, first, n))).collect();
        let fit = |c: &Curve| -> Vec<f64> {
            let one = TimeMap::whole(c.clone());
            let s: Vec<Vec<f32>> =
                b.iter().map(|x| crisp(warped(x, &one, &kernel, rate, first, n))).collect();
            (0..frames)
                .map(|f| {
                    let w = f * step..f * step + win;
                    let dot = |x: &[f32], y: &[f32]| -> f64 {
                        x[w.clone()].iter().zip(&y[w.clone()]).map(|(a, b)| (a * b) as f64).sum()
                    };
                    let mut sum = 0.0;
                    for x in &r {
                        for y in &s {
                            sum += dot(x, y).powi(2) / (dot(x, x) * dot(y, y) + 1e-12);
                        }
                    }
                    sum
                })
                .collect()
        };
        // Where the source lacks something, the part after starts later.
        let jump = q.curve.at(mid) - p.curve.at(mid);
        let hole = if jump < -HOLE { -jump } else { 0.0 };
        let sec = step as f64 / rate;
        let at = lo + best_cut(&fit(&p.curve), &fit(&q.curve), (hole / sec) as usize) as f64 * sec;
        map.parts[k - 1].to = at;
        map.parts[k].from = at + hole;
    }
    map.drop_empty();
}

/// About where between `lo` and `hi` the audio goes over from fitting the
/// curve `p` to fitting `q`. Whitened, so that two quite different mixes
/// will do; that takes longer windows, so it is good to a quarter second.
fn rough_cut(
    a: &[Vec<f32>],
    b: &[Vec<f32>],
    rate: f64,
    p: &Curve,
    q: &Curve,
    lo: f64,
    hi: f64,
) -> Option<f64> {
    const HOP: f64 = 0.05;
    let n = (0.4 * rate) as usize;
    let size = (2 * n).next_power_of_two();
    let frames = ((hi - lo) / HOP) as usize;
    let mut plans = FftPlanner::<f32>::new();
    let (fwd, inv) = (plans.plan_fft_forward(size), plans.plan_fft_inverse(size));
    let shape = crate::fft::hann(n);
    let kernel = Kernel::new(16, 1.0, 6.0);
    let spectra = |x: Vec<Vec<f32>>| -> Vec<Vec<C32>> {
        views(x)
            .iter()
            .map(|x| {
                let mut z = vec![C32::default(); size];
                for ((z, x), w) in z.iter_mut().zip(x).zip(&shape) {
                    z.re = x * *w as f32;
                }
                fwd.process(&mut z);
                z
            })
            .collect()
    };
    let (first, last) = ((100.0 / rate * size as f64) as usize, size * 9 / 20);
    let near = (0.0004 * rate).ceil() as usize;
    let whole = [p, q].map(|c| TimeMap::whole(c.clone()));
    let mut score = [Vec::new(), Vec::new()];
    for f in 0..frames {
        let at = ((lo + f as f64 * HOP) * rate) as i64 - n as i64 / 2;
        let xa = spectra(a.iter().map(|x| cut(x, at, n)).collect());
        for (map, score) in whole.iter().zip(&mut score) {
            let xb = spectra(b.iter().map(|x| warped(x, map, &kernel, rate, at, n)).collect());
            let mut top = 0.0f32;
            for x in &xa {
                for y in &xb {
                    let mut z = vec![C32::default(); size];
                    for k in first..last {
                        let c = x[k] * y[k].conj();
                        z[k] = c / (c.norm() + 1e-9).powf(0.8);
                    }
                    inv.process(&mut z);
                    let all = z.iter().map(|v| v.re * v.re).sum::<f32>() / size as f32 + 1e-30;
                    let here = (0..=near).chain(size - near..size).map(|k| z[k].re * z[k].re);
                    top = top.max(here.fold(0.0, f32::max) / all);
                }
            }
            score.push((top as f64).sqrt());
        }
    }
    let jump = q.at(lo) - p.at(lo);
    let hole = if jump < -HOLE { -jump } else { 0.0 };
    let k = best_cut(&score[0], &score[1], (hole / HOP) as usize);
    // At an edge there was nothing to go by.
    (k > 0 && k < frames).then(|| lo + k as f64 * HOP)
}

/// Left, right and, for a pair, their sum and difference.
fn views(mut x: Vec<Vec<f32>>) -> Vec<Vec<f32>> {
    if x.len() > 1 {
        let sum = x[0].iter().zip(&x[1]).map(|(a, b)| a + b).collect();
        let dif = x[0].iter().zip(&x[1]).map(|(a, b)| a - b).collect();
        x.extend([sum, dif]);
    }
    x
}

/// The source through the map at `n` reference frames from `at`, at `rate`.
fn warped(x: &[f32], map: &TimeMap, kernel: &Kernel, rate: f64, at: i64, n: usize) -> Vec<f32> {
    // The map is so nearly straight that short runs of it are.
    const RUN: usize = 64;
    let mut out = Vec::with_capacity(n + RUN);
    let mut p0 = map.at(at as f64 / rate) * rate;
    while out.len() < n {
        let from = at + out.len() as i64;
        let (t0, t1) = (from as f64 / rate, (from + RUN as i64) as f64 / rate);
        let p1 = map.at(t1) * rate;
        if map.same(t0, t1) {
            let step = (p1 - p0) / RUN as f64;
            for k in 0..RUN {
                out.push(kernel.read(x, p0 + k as f64 * step));
            }
        } else {
            for k in 0..RUN {
                let t = (from + k as i64) as f64 / rate;
                out.push(heard(map, t, |s| kernel.read(x, s * rate)));
            }
        }
        p0 = p1;
    }
    out.truncate(n);
    out
}

fn cut(x: &[f32], at: i64, n: usize) -> Vec<f32> {
    (0..n as i64)
        .map(|i| usize::try_from(at + i).ok().and_then(|i| x.get(i)).copied().unwrap_or(0.0))
        .collect()
}

/// Whitened cross-correlation in windows `n` samples long, `hop` apart, up
/// to `r` samples either way, over every pairing of channels: one row for
/// each, which stands out from about 1 where the two fit.
#[allow(clippy::too_many_arguments)]
fn fits(
    a: &[Vec<f32>],
    b: &[Vec<f32>],
    rate: f64,
    map: &TimeMap,
    (n, hop, r): (usize, usize, usize),
    high: f64,
    watch: &Watch,
    share: usize,
) -> Option<Vec<Vec<f32>>> {
    let size = (n + r + 1).next_power_of_two();
    let len = a.iter().map(Vec::len).max().unwrap_or(0);
    let count = len / hop + 1;
    let mut plans = FftPlanner::<f32>::new();
    let (fwd, inv) = (plans.plan_fft_forward(size), plans.plan_fft_inverse(size));
    let shape = crate::fft::hann(n);
    let kernel = Kernel::new(16, 1.0, 6.0);
    let spectrum = |x: &Vec<f32>| {
        let mut z = vec![C32::default(); size];
        for ((z, x), w) in z.iter_mut().zip(x).zip(&shape) {
            z.re = x * *w as f32;
        }
        fwd.process(&mut z);
        z
    };
    let (lo, hi) = (
        (60.0 / rate * size as f64) as usize,
        ((high / rate * size as f64) as usize).min(size / 2),
    );
    each(count, watch, share, |i| {
        let at = (i * hop) as i64 - n as i64 / 2;
        let xa: Vec<Vec<C32>> =
            views(a.iter().map(|x| cut(x, at, n)).collect()).iter().map(&spectrum).collect();
        let xb: Vec<Vec<C32>> = views(b.iter().map(|x| warped(x, map, &kernel, rate, at, n)).collect())
            .iter()
            .map(&spectrum)
            .collect();
        let mut row = vec![0.0f32; 2 * r + 1];
        let mut z = vec![C32::default(); size];
        for p in &xa {
            for q in &xb {
                let mean = (lo..hi).map(|k| (p[k] * q[k].conj()).norm()).sum::<f32>() / (hi - lo) as f32;
                if mean < 1e-9 {
                    continue;
                }
                z.fill(C32::default());
                for k in lo..hi {
                    let c = p[k] * q[k].conj();
                    // Mostly, not wholly, white: loud parts say a bit more.
                    z[k] = c / (c.norm() + 1e-4 * mean).powf(0.8);
                }
                inv.process(&mut z);
                let all: f32 = z.iter().map(|v| v.re * v.re).sum::<f32>() / size as f32 + 1e-30;
                for (j, row) in row.iter_mut().enumerate() {
                    let v = z[(j + size - r) % size].re;
                    *row += v * v / all;
                }
            }
        }
        let mean = row.iter().sum::<f32>() / row.len() as f32;
        if mean > 0.0 {
            row.iter_mut().for_each(|v| *v = (*v / mean).sqrt());
        }
        row
    })
}

/// Step 2: whitened cross-correlation in windows `win` seconds long, up to
/// `reach` seconds either way, over every pairing of channels.
#[allow(clippy::too_many_arguments)]
fn correlate(
    a: &[Vec<f32>],
    b: &[Vec<f32>],
    rate: f64,
    map: &TimeMap,
    win: f64,
    reach: f64,
    high: f64,
    watch: &Watch,
    share: usize,
    jump: f32,
) -> Option<(Delays, Vec<usize>)> {
    let n = (win * rate) as usize;
    let hop = n / 4;
    let r = (reach * rate) as usize;
    let rows = fits(a, b, rate, map, (n, hop, r), high, watch, share)?;
    let count = rows.len();
    // The speed is already close: a few tenths of a percent at most.
    let near = ((0.004 * hop as f64) as usize).max(3);
    let dt = hop as f64 / rate;
    let mut d = Delays { t0: 0.0, dt, late: Vec::new(), info: Vec::new() };
    let mut cuts = Vec::new();
    for span in spans(map, dt, count) {
        let mut ends = vec![span.start];
        if jump < f32::MAX {
            let steps = path(&rows[span.clone()], near, 0.1, jump);
            let least = (0.001 * rate) as usize;
            let (leaps, _) =
                leaps(&steps, near.max(least), 0, 0, (1.0 / dt) as usize);
            ends.extend(
                leaps
                    .into_iter()
                    .filter(|&k| broken(&rows[span.clone()], &steps, k, (3.0 / dt) as usize))
                    .map(|k| k + span.start),
            );
            cuts.extend(&ends[1..]);
        }
        ends.push(span.end);
        for w in ends.windows(2) {
            let rows = &rows[w[0]..w[1]];
            // Along the steadiest line, and no further from it than a tape
            // may waver round it.
            let line = steady(rows, (2.0 / dt) as usize, (0.0025 * 2.0 * rate) as usize, 0.5);
            let round = (0.0008 * rate) as usize;
            let close: Vec<Vec<f32>> = rows
                .iter()
                .zip(&line)
                .map(|(row, &l)| {
                    row.iter().enumerate().map(|(j, &v)| if j.abs_diff(l) <= round { v } else { 0.0 }).collect()
                })
                .collect();
            for (row, j) in rows.iter().zip(path(&close, near, 0.1, f32::MAX)) {
                d.late.push((j as f64 + top(row, j) - r as f64) / rate);
                d.info.push((row[j] as f64 - 1.5).max(0.0).powi(2));
            }
        }
    }
    Some((d, cuts))
}

/// A record with its hole off centre, or a warped one, runs fast and slow
/// once every turn, by up to some milliseconds: too quickly for the steady
/// lines looked for in [`correlate`]. Each half-dozen turns are therefore
/// tried against every size and phase of such a swing. Gives how many times
/// a second it comes round, and `map` with the swing in it; None when there
/// is none to speak of. `map` may hold slow changes only.
fn find_swing(
    a: &[Vec<f32>],
    b: &[Vec<f32>],
    rate: f64,
    map: &TimeMap,
    secs: f64,
    watch: &Watch,
    share: usize,
) -> Option<(f64, TimeMap)> {
    let hop = (rate / 16.0) as usize;
    let dt = hop as f64 / rate;
    // The widest swing looked for, how far its middle may be off, and how
    // far that may move over half a block.
    let (wide, off, lean) = ((0.003 * rate) as usize, (0.003 * rate) as usize, (0.003 * rate) as usize);
    let r = wide + off + lean + 1;
    let rows = fits(a, b, rate, map, (4 * hop, hop, r), 4000.0, watch, share)?;
    let rows: Vec<Vec<f32>> = rows
        .iter()
        .map(|row| row.iter().map(|v| (v / 1.6).max(1.0).ln().min(1.0)).collect())
        .collect();
    let per = ((12.0 / dt) as usize).min(rows.len());
    // Blocks half over each other, the last one right at the end.
    let half = (per / 2).max(1);
    let count = (rows.len() - per).div_ceil(half) + 1;
    let start = |k: usize| (k * half).min(rows.len() - per);
    let angles = 24;
    // How well block `k` fits a swing of each size and angle, at `f` a second.
    let block = |k: usize, f: f64, lean_to: f64, sizes: &[f64]| -> Vec<f32> {
        let from = start(k);
        let waves: Vec<(f64, f64)> =
            (from..from + per).map(|i| (2.0 * PI * f * i as f64 * dt).sin_cos()).collect();
        let mut out = Vec::with_capacity(sizes.len() * angles);
        for size in sizes {
            for angle in 0..angles {
                let (sin, cos) = (2.0 * PI * angle as f64 / angles as f64).sin_cos();
                let mut sum = vec![0.0f32; 2 * off + 1];
                for (i, (row, w)) in rows[from..].iter().zip(&waves).enumerate() {
                    let lean_to = lean_to * (2.0 * i as f64 / per as f64 - 1.0);
                    let at = (size * (w.0 * cos + w.1 * sin) + lean_to).round() as i64;
                    let row = &row[((1 + wide + lean) as i64 + at) as usize..];
                    sum.iter_mut().zip(row).for_each(|(s, v)| *s += v);
                }
                out.push(sum.iter().copied().fold(0.0, f32::max));
                // One of no size has no angle.
                if *size == 0.0 {
                    out.resize(out.len() + angles - 1, out[out.len() - 1]);
                    break;
                }
            }
        }
        out
    };
    let top = |v: &[f32]| v.iter().copied().fold(0.0, f32::max);
    let quiet = Watch::default();
    // How fast it turns: what is gained over no swing, in blocks spread over
    // the recording, against what other rates gain by chance.
    let few = count.min(24);
    let sizes: Vec<f64> = (0..).map(|k| 1.5 * 1.5f64.powi(k)).take_while(|s| *s <= wide as f64).collect();
    let sizes: Vec<f64> = [0.0].into_iter().chain(sizes).collect();
    let rates: Vec<f64> = (0..).map(|k| TURNS.0 + 0.02 * k as f64).take_while(|f| *f <= TURNS.1).collect();
    let gains = each(rates.len() * few, &quiet, 0, |job| {
        let v = block(job % few * count / few, rates[job / few], 0.0, &sizes);
        top(&v) - v[0]
    })?;
    let gains: Vec<f64> = gains.chunks(few).map(|g| g.iter().sum::<f32>() as f64).collect();
    let best = (0..rates.len()).max_by(|&a, &b| gains[a].total_cmp(&gains[b]))?;
    let chance = median((0..rates.len()).filter(|k| k.abs_diff(best) > 4).map(|k| gains[k]).collect());
    if gains[best] < 2.0 * chance || gains[best] < 0.03 * (few * per) as f64 {
        return None;
    }
    let mut turn = rates[best];
    // Then its size and angle all along, each block with its neighbours.
    let sizes: Vec<f64> = (0..=wide).map(|k| k as f64).collect();
    let leans: Vec<f64> = (-3..=3).map(|k| k as f64 * lean as f64 / 3.0).collect();
    let mut swing: Vec<C64> = Vec::new();
    for pass in 0..2 {
        let all = each(count, &quiet, 0, |k| {
            let mut best = vec![0.0f32; sizes.len() * angles];
            for l in &leans {
                best.iter_mut().zip(block(k, turn, *l, &sizes)).for_each(|(b, v)| *b = b.max(v));
            }
            best
        })?;
        swing = (0..count)
            .map(|k| {
                let (p, q) = (&all[k.saturating_sub(1)], &all[(k + 1).min(count - 1)]);
                let v = |i: usize| all[k][i] + 0.5 * (p[i] + q[i]);
                let i = (0..all[k].len()).max_by(|&a, &b| v(a).total_cmp(&v(b))).unwrap_or(0);
                C64::from_polar(sizes[i / angles] / rate, 2.0 * PI * (i % angles) as f64 / angles as f64)
            })
            .collect();
        // An angle that moves on from block to block: the rate is a little
        // off.
        if pass == 0 && count > 2 {
            let on: C64 = swing[..count - 1].windows(2).map(|w| w[1] * w[0].conj()).sum();
            turn += on.arg() / (2.0 * PI * half as f64 * dt);
        }
    }
    let late = |t: f64| {
        let mid = |k: usize| (start(k) + half) as f64 * dt;
        let k = (1..count).rfind(|&k| mid(k) <= t).unwrap_or(0);
        let next = (k + 1).min(count - 1);
        let f = ((t - mid(k)) / (mid(next) - mid(k)).max(dt)).clamp(0.0, 1.0);
        ((swing[k] * (1.0 - f) + swing[next] * f) * C64::from_polar(1.0, 2.0 * PI * turn * t)).im
    };
    let step = 0.1;
    let parts = map.parts.iter().map(|p| {
        let y = (0..(secs / step).ceil() as usize + 2).map(|i| i as f64 * step);
        Part { curve: Curve::through(step, y.map(|t| p.curve.at(t - late(t))).collect()), ..p.clone() }
    });
    Some((turn, TimeMap { parts: parts.collect() }))
}

/// Whether the path's leap at `k` is a splice. At one, everything moves at
/// once: what was followed before is gone after, and what is followed after
/// wasn't there before. Where two parts of a mix run side by side at delays
/// of their own (a voice laid over from another tape), the path may hop from
/// one to the other, but both go on.
fn broken(rows: &[Vec<f32>], steps: &[usize], k: usize, look: usize) -> bool {
    let cols = rows[0].len();
    // The join itself is blurred over a window or so.
    let gap = 4;
    let before = k.saturating_sub(gap + look)..k.saturating_sub(gap);
    let after = (k + gap).min(rows.len())..(k + gap + look).min(rows.len());
    if before.is_empty() || after.is_empty() {
        return false;
    }
    let (old, new) = (steps[before.end - 1], steps[after.start]);
    // How well a line goes on from column `j`, away from the leap, against
    // how well one can be made out from just anywhere.
    // Near a splice the map so far may slope, so a line may, too: steadily.
    let line = |span: &[Vec<f32>], back: bool, j: usize| -> f32 {
        let along = |j: usize, slope: i64| -> f32 {
            let mut best = vec![f32::MIN; cols];
            best[j.saturating_sub(4)..(j + 5).min(cols)].fill(0.0);
            for i in 0..span.len() {
                let row = if back { &span[span.len() - 1 - i] } else { &span[i] };
                let last = std::mem::replace(&mut best, vec![f32::MIN; cols]);
                for (j, b) in best.iter_mut().enumerate() {
                    *b = (-1..=1)
                        .filter_map(|k| last.get(usize::try_from(j as i64 - slope + k).ok()?))
                        .copied()
                        .fold(f32::MIN, f32::max)
                        + row[j];
                }
            }
            best.iter().copied().fold(f32::MIN, f32::max) / span.len() as f32
        };
        let from = |j: usize| (-2..=2).map(|s| along(j, s)).fold(f32::MIN, f32::max);
        let mut any: Vec<f32> = (0..24).map(|k| from((2 * k + 1) * cols / 48)).collect();
        from(j) - *any.select_nth_unstable_by(12, f32::total_cmp).1
    };
    let (b, a) = (&rows[before], &rows[after]);
    // Lines too faint to tell are left alone.
    let (was, is) = (line(b, true, old), line(a, false, new));
    was.min(is) > 5.0 && line(a, false, old) < 0.35 * was && line(b, true, new) < 0.2 * is
}

/// Where a path leaps by more than `least` and stays there, and which of
/// its rows are only an excursion: gone and back (to within `same`) inside
/// `long` rows, as when a voice that was laid over the music later wins for
/// a phrase, or too short (`brief`) to count.
fn leaps(steps: &[usize], least: usize, same: usize, long: usize, brief: usize) -> (Vec<usize>, Vec<bool>) {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    for k in 1..=steps.len() {
        if k == steps.len() || steps[k].abs_diff(steps[k - 1]) > least {
            runs.push((from, k));
            from = k;
        }
    }
    let mut stray = vec![false; steps.len()];
    let mut cuts = Vec::new();
    let mut i = 0;
    while i < runs.len() {
        let (a, b) = runs[i];
        // Too short to stand alone, at either end or between two leaps.
        if b - a < brief && runs.len() > 1 {
            stray[a..b].fill(true);
            i += 1;
            continue;
        }
        let end = steps[b - 1];
        let home = (i + 1..runs.len())
            .take_while(|&j| runs[j].0 - b <= long)
            .filter(|&j| steps[runs[j].0].abs_diff(end) <= same && runs[j].1 - runs[j].0 >= brief)
            .last();
        let next = match home {
            Some(j) => {
                stray[b..runs[j].0].fill(true);
                j
            }
            None => {
                let j = (i + 1..runs.len()).find(|&j| runs[j].1 - runs[j].0 >= brief);
                if let Some(j) = j {
                    // Midway through whatever was too short to tell.
                    cuts.push((b + runs[j].0) / 2);
                }
                j.unwrap_or(runs.len())
            }
        };
        if home.is_none() {
            let to = runs.get(next).map_or(steps.len(), |r| r.0);
            stray[b..to].fill(true);
        }
        i = next;
    }
    (cuts, stray)
}

/// How far the top of the curve through `v[j]` and its neighbours is from j.
fn top(v: &[f32], j: usize) -> f64 {
    if j == 0 || j + 1 >= v.len() {
        return 0.0;
    }
    let (a, b, c) = (v[j - 1] as f64, v[j] as f64, v[j + 1] as f64);
    let bend = a - 2.0 * b + c;
    if bend >= 0.0 {
        return 0.0;
    }
    (0.5 * (a - c) / bend).clamp(-0.5, 0.5)
}

/// The fixed difference between the two mixes: per frequency, how much of
/// each source channel is in each reference channel.
struct Mix {
    h: Vec<[[C32; 2]; 2]>,
    /// The source is upside down against the reference.
    inverted: bool,
}

/// Sums over the whole recording that a [`Mix`] is made from.
#[derive(Clone)]
struct Sums {
    aa: Vec<[f64; 2]>,
    bb: Vec<[[C64; 2]; 2]>,
    ab: Vec<[[C64; 2]; 2]>,
}

/// Delays from two interleaved halves of the spectrum.
struct Reading {
    /// Along the best unbroken path.
    near: [Delays; 2],
    /// Each half and moment for itself: what tells the same recording from
    /// another one.
    alone: [Delays; 2],
}

impl Sums {
    fn all(parts: &[Sums]) -> Sums {
        let mut sum = parts[0].clone();
        for s in &parts[1..] {
            for k in 0..sum.bb.len() {
                for x in 0..2 {
                    for y in 0..2 {
                        sum.bb[k][x][y] += s.bb[k][x][y];
                        sum.ab[k][x][y] += s.ab[k][x][y];
                    }
                    sum.aa[k][x] += s.aa[k][x];
                }
            }
        }
        sum
    }

    /// The `len` neighbouring parts in which the two files have most in
    /// common.
    fn steadiest(parts: &[Sums], len: usize) -> Sums {
        let alike = |s: &Sums| -> f64 {
            (0..s.bb.len())
                .map(|k| {
                    let own = (s.bb[k][0][0].re + s.bb[k][1][1].re) * (s.aa[k][0] + s.aa[k][1]);
                    s.ab[k].iter().flatten().map(|v| v.norm_sqr()).sum::<f64>() / (own + 1e-30)
                })
                .sum()
        };
        parts
            .windows(len.min(parts.len()))
            .map(Sums::all)
            .map(|s| (alike(&s), s))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map_or_else(|| Sums::all(parts), |(_, s)| s)
    }
}

struct Matched<'a> {
    a: &'a [Vec<f32>],
    b: &'a [Vec<f32>],
    rate: f64,
    size: usize,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
    shape: Vec<f32>,
    kernel: Kernel,
}

/// However clean the two are, this share of the reference counts as not
/// explained by the source.
const LEAST: f32 = 0.05;

/// Finer than a sample by this much when reading the delay.
const FINE: usize = 4;

impl Matched<'_> {
    fn hop(&self) -> usize {
        self.size / 4
    }

    fn bins(&self, high: f64) -> (usize, usize) {
        let per = self.size as f64 / self.rate;
        ((40.0 * per) as usize, ((high * per) as usize).min(self.size / 2))
    }

    /// The mix from the sums, its own delay taken out so that the two
    /// line up where their sound does. Parts of a mix can have delays of
    /// their own; `keep` stays with the one the map already follows.
    fn mix(&self, s: &Sums, keep: bool) -> Mix {
        let bins = s.bb.len();
        let mut h = vec![[[C32::default(); 2]; 2]; bins];
        for k in 0..bins {
            let b = &s.bb[k];
            let reg = (b[0][0].re + b[1][1].re) * 1e-3 + 1e-20;
            let (p, q) = (b[0][0].re + reg, b[1][1].re + reg);
            let det = p * q - b[0][1].norm_sqr();
            for i in 0..2 {
                let (x, y) = (s.ab[k][i][0], s.ab[k][i][1]);
                h[k][i][0] = to32((x * q - y * b[1][0]) / det);
                h[k][i][1] = to32((y * p - x * b[0][1]) / det);
            }
        }
        let mut mix = Mix { h, inverted: false };
        // Its sharpest moment, all channels together, is the delay. Level
        // and EQ taken out of both sides, so it is the same moment whichever
        // of the two is the reference.
        let size = self.size * FINE;
        let mut sum = vec![0.0f64; size];
        for i in 0..2 {
            for j in 0..2 {
                let mut z = vec![C32::default(); size];
                for k in 1..bins {
                    z[k] = to32(s.ab[k][i][j] / (s.aa[k][i] * s.bb[k][j][j].re + 1e-30).sqrt());
                }
                self.inv.process(&mut z);
                sum.iter_mut().zip(&z).for_each(|(s, z)| *s += z.norm_sqr() as f64);
            }
        }
        let near = if keep { (1e-4 * self.rate * FINE as f64) as usize } else { size };
        let peak = (0..size)
            .filter(|&k| k.min(size - k) <= near)
            .max_by(|&a, &b| sum[a].total_cmp(&sum[b]))
            .unwrap_or(0);
        let near = [size - 1, 0, 1].map(|d| sum[(peak + d) % size] as f32);
        let mut at = peak as f64 + top(&near, 1);
        if at > size as f64 / 2.0 {
            at -= size as f64;
        }
        let turn = 2.0 * PI * at / size as f64;
        for (k, h) in mix.h.iter_mut().enumerate() {
            let e = to32(C64::from_polar(1.0, turn * k as f64));
            h.iter_mut().flatten().for_each(|v| *v *= e);
        }
        // Everything in one file against everything in the other: the way
        // the highest point of that points is the way up.
        let mut z = vec![C32::default(); size];
        for k in 1..bins {
            let own = (s.bb[k][0][0].re + s.bb[k][1][1].re) * (s.aa[k][0] + s.aa[k][1]) + 1e-30;
            let sum: C64 = s.ab[k].iter().flatten().sum();
            z[k] = to32(sum / own.sqrt());
        }
        self.inv.process(&mut z);
        let near = (1e-3 * self.rate * FINE as f64) as usize;
        mix.inverted = (0..size)
            .filter(|&k| k.min(size - k) <= near)
            .map(|k| z[k].re)
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .is_some_and(|v| v < 0.0);
        mix
    }

    /// One time through both files. With a mix: the delays read from the
    /// frequencies up to `high`, over `over` frames at a time and up to
    /// `reach` seconds either way, from two interleaved halves of the
    /// spectrum. Always: the sums for the next mix.
    #[allow(clippy::too_many_arguments)]
    fn pass(
        &self,
        map: &TimeMap,
        mixes: &[&Mix],
        high: f64,
        over: usize,
        reach: f64,
        watch: &Watch,
        share: usize,
    ) -> Option<(Vec<Sums>, Reading)> {
        const BLOCK: usize = 192;
        const AROUND: usize = 8;
        let (size, hop) = (self.size, self.hop());
        let len = self.a.iter().map(Vec::len).max().unwrap_or(0);
        let frames = len / hop + 1;
        let (lo, hi) = self.bins(high);
        let all = self.bins(16_000.0).1;
        let every = (over / 3).max(1);
        let margin = AROUND + over / 2 + 1;
        let r = (reach * self.rate * FINE as f64) as usize;
        let half: Vec<bool> = (0..all)
            .map(|k| ((k.max(1) as f64).log2() * 3.0).floor() as i64 % 2 == 0)
            .collect();
        let fine = size * FINE;
        let per = 2.0 * PI * self.rate / size as f64;
        let parts = each(frames.div_ceil(BLOCK), watch, share, |c| {
            let mix = mixes.get(c % mixes.len().max(1));
            let first = c as i64 * BLOCK as i64 - margin as i64;
            let n = BLOCK + 2 * margin;
            let span = (n - 1) * hop + size;
            let at = first * hop as i64 - size as i64 / 2;
            // Spectra of the pair as one transform: left real, right
            // imaginary, taken apart after.
            let spectra = |x: Vec<Vec<f32>>| -> Vec<[C32; 2]> {
                let mut out = vec![[C32::default(); 2]; n * all];
                let mut z = vec![C32::default(); size];
                for f in 0..n {
                    let at = f * hop;
                    for (k, z) in z.iter_mut().enumerate() {
                        let w = self.shape[k];
                        *z = C32::new(x[0][at + k] * w, x.get(1).map_or(0.0, |x| x[at + k] * w));
                    }
                    self.fwd.process(&mut z);
                    for k in 1..all {
                        let (p, q) = (z[k], z[size - k].conj());
                        let d = p - q;
                        out[f * all + k] = [(p + q) * 0.5, C32::new(d.im, -d.re) * 0.5];
                    }
                }
                level(&mut out, n, all, AROUND);
                out
            };
            let fa = spectra(self.a.iter().map(|x| cut(x, at, span)).collect());
            let fb = spectra(
                self.b.iter().map(|x| warped(x, map, &self.kernel, self.rate, at, span)).collect(),
            );
            let mut fp = fb.clone();
            // What the source doesn't explain, evened out over neighbours.
            let mut rest = vec![[0.0f32; 2]; n * all];
            for f in 0..n {
                for k in 1..all {
                    let i = f * all + k;
                    fp[i] = match mix {
                        Some(m) => {
                            let h = &m.h[k];
                            [0, 1].map(|c| h[c][0] * fb[i][0] + h[c][1] * fb[i][1])
                        }
                        None => [C32::default(); 2],
                    };
                    rest[i] = [0, 1].map(|c| (fa[i][c] - fp[i][c]).norm_sqr());
                }
            }
            blur(&mut rest, n, all, AROUND, 4);
            // However well a tone is explained, it is only one tone: a few
            // sure ones would fit again a whole cycle later, so none counts
            // for much more than its share.
            let mut own: Vec<[f32; 2]> = fa.iter().map(|z| z.map(|z| z.norm_sqr())).collect();
            blur(&mut own, n, all, AROUND, 4);
            for (r, o) in rest.iter_mut().zip(&own) {
                (0..2).for_each(|c| r[c] = r[c].max(o[c] * LEAST));
            }
            let mut sums = Sums {
                aa: vec![[0.0; 2]; all],
                bb: vec![[[C64::default(); 2]; 2]; all],
                ab: vec![[[C64::default(); 2]; 2]; all],
            };
            let last = (margin + BLOCK).min(margin + frames - c * BLOCK);
            for f in margin..last {
                for k in 1..all {
                    let i = f * all + k;
                    let w = 2.0 / (rest[i][0] + rest[i][1]) as f64;
                    let (a, b) = (fa[i].map(to64), fb[i].map(to64));
                    for x in 0..2 {
                        for y in 0..2 {
                            sums.bb[k][x][y] += b[x] * b[y].conj() * w;
                            sums.ab[k][x][y] += a[x] * b[y].conj() * w;
                        }
                        sums.aa[k][x] += a[x].norm_sqr() * w;
                    }
                }
            }
            let mut found = Vec::new();
            if mix.is_some() {
                let mut z = vec![C32::default(); fine];
                for f in (margin..last).filter(|f| (c * BLOCK + f - margin).is_multiple_of(every)) {
                    let mut sum = vec![C32::default(); all];
                    let mut info = [0.0f64; 2];
                    for g in f - over / 2..=f + over / 2 {
                        for k in lo.max(1)..hi {
                            let i = g * all + k;
                            let mut sharp = 0.0;
                            for c in 0..2 {
                                sum[k] += fa[i][c] * fp[i][c].conj() / rest[i][c];
                                sharp += fp[i][c].norm_sqr() / rest[i][c];
                            }
                            info[half[k] as usize] += 2.0 * sharp as f64 * (per * k as f64).powi(2);
                        }
                    }
                    // Both halves in one transform: one real, one imaginary.
                    z.fill(C32::default());
                    for k in lo.max(1)..hi {
                        let s = if half[k] { C32::new(-sum[k].im, sum[k].re) } else { sum[k] };
                        let t = if half[k] {
                            C32::new(sum[k].im, sum[k].re)
                        } else {
                            sum[k].conj()
                        };
                        z[k] = s;
                        z[fine - k] = t;
                    }
                    self.inv.process(&mut z);
                    let row: [Vec<f32>; 2] = [
                        (0..=2 * r).map(|j| z[(j + fine - r) % fine].re).collect(),
                        (0..=2 * r).map(|j| z[(j + fine - r) % fine].im).collect(),
                    ];
                    found.push((row, info));
                }
            }
            (sums, found)
        })?;
        let (sums, found): (Vec<Sums>, Vec<Vec<_>>) = parts.into_iter().unzip();
        let found = found.concat();
        let dt = (every * hop) as f64 / self.rate;
        // Read alone, a moment with a few strong tones fits nearly as well a
        // whole cycle off. The best unbroken path through all moments, both
        // halves together, doesn't slip.
        let rows: Vec<Vec<f32>> = found
            .iter()
            .map(|(row, _)| {
                let sum: Vec<f32> = row[0].iter().zip(&row[1]).map(|(a, b)| a + b).collect();
                let rms = (sum.iter().map(|v| v * v).sum::<f32>() / sum.len() as f32).sqrt() + 1e-20;
                sum.iter().map(|v| v / rms).collect()
            })
            .collect();
        let per_col = 1.0 / (self.rate * FINE as f64);
        let near = ((0.0015 * dt / per_col) as usize).clamp(3, 60);
        let steps: Vec<usize> = spans(map, dt, rows.len())
            .into_iter()
            .flat_map(|s| path(&rows[s], near, 0.02 / near as f32, f32::MAX))
            .collect();
        let empty = || Delays { t0: 0.0, dt, late: vec![], info: vec![] };
        let (mut near, mut alone) = ([empty(), empty()], [empty(), empty()]);
        for ((row, info), &at) in found.iter().zip(&steps) {
            for h in 0..2 {
                let v = &row[h];
                // The very edge is no top at all.
                let read = |j: usize| {
                    let late = (j as f64 + top(v, j) - r as f64) * per_col;
                    (late, if j == 0 || j == 2 * r { 0.0 } else { info[h] })
                };
                let mut j = at;
                while j > 0 && v[j - 1] > v[j] {
                    j -= 1;
                }
                while j < 2 * r && v[j + 1] > v[j] {
                    j += 1;
                }
                let best = (0..v.len()).max_by(|&a, &b| v[a].total_cmp(&v[b])).unwrap_or(r);
                for (d, j) in [(&mut near[h], j), (&mut alone[h], best)] {
                    let (late, info) = read(j);
                    d.late.push(late);
                    d.info.push(info);
                }
            }
        }
        Some((sums, Reading { near, alone }))
    }
}

fn to32(z: C64) -> C32 {
    C32::new(z.re as f32, z.im as f32)
}
fn to64(z: C32) -> C64 {
    C64::new(z.re as f64, z.im as f64)
}

/// Brings every moment of `v` (rows of `cols` bins) to the same loudness, so
/// that a fade in one file, or a quiet passage, counts as any other does.
/// Both channels get the same gain.
fn level(v: &mut [[C32; 2]], n: usize, cols: usize, rows: usize) {
    // Highs are weaker in all music; weighing them up keeps the bass from
    // deciding alone.
    let loud: Vec<f64> = v
        .chunks_exact(cols)
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(k, z)| (z[0].norm_sqr() + z[1].norm_sqr()) as f64 * k as f64)
                .sum()
        })
        .collect();
    let near = running_mean(&loud, 2 * rows + 1);
    for f in 0..n {
        let gain = (cols as f64 / (near[f] + 1e-9)).sqrt() as f32 * 10.0;
        v[f * cols..(f + 1) * cols].iter_mut().flatten().for_each(|z| *z *= gain);
    }
}

/// Evens out `v` (rows of `cols`) over `rows` either way and `near` columns
/// either way, never to nothing.
fn blur(v: &mut [[f32; 2]], n: usize, cols: usize, rows: usize, near: usize) {
    let src = v.to_vec();
    for k in 0..cols {
        let mut sum = [0.0f64; 2];
        for f in 0..rows.min(n) {
            (0..2).for_each(|c| sum[c] += src[f * cols + k][c] as f64);
        }
        for f in 0..n {
            if f + rows < n {
                (0..2).for_each(|c| sum[c] += src[(f + rows) * cols + k][c] as f64);
            }
            if f > rows {
                (0..2).for_each(|c| sum[c] -= src[(f - rows - 1) * cols + k][c] as f64);
            }
            let m = (f + rows).min(n - 1) - f.saturating_sub(rows) + 1;
            v[f * cols + k] = [0, 1].map(|c| (sum[c].max(0.0) / m as f64) as f32);
        }
    }
    let mut row = vec![[0.0f32; 2]; cols];
    for f in 0..n {
        let line = &mut v[f * cols..(f + 1) * cols];
        row.copy_from_slice(line);
        for (k, o) in line.iter_mut().enumerate() {
            let part = &row[k.saturating_sub(near)..(k + near + 1).min(cols)];
            *o = [0, 1].map(|c| part.iter().map(|v| v[c]).sum::<f32>() / part.len() as f32 + 1e-9);
        }
    }
}

/// Both halves as one reading.
fn together(d: &[Delays; 2]) -> Delays {
    let n = d[0].late.len();
    let mut out = Delays { t0: d[0].t0, dt: d[0].dt, late: vec![0.0; n], info: vec![0.0; n] };
    for i in 0..n {
        let (p, q) = (d[0].info[i], d[1].info[i]);
        out.info[i] = p + q;
        out.late[i] = if p + q > 0.0 { (p * d[0].late[i] + q * d[1].late[i]) / (p + q) } else { 0.0 };
    }
    out
}

/// The factor that makes `info` mean what it says, from how far the two
/// halves really disagree.
fn calibrate(d: &[Delays; 2]) -> f64 {
    let v = (0..d[0].late.len())
        .filter(|&i| d[0].info[i] > 0.0 && d[1].info[i] > 0.0)
        .map(|i| {
            let var = 1.0 / d[0].info[i] + 1.0 / d[1].info[i];
            (d[0].late[i] - d[1].late[i]).abs() / var.sqrt()
        })
        .collect();
    let spread = 1.48 * median(v);
    1.0 / (spread * spread).max(1e-12)
}

/// The wander that lets each half of the spectrum foretell the other best,
/// and how well it does (less is better).
fn learn_wander(map: &TimeMap, d: &[Delays; 2], turn: f64, scale: f64) -> (f64, f64) {
    let try_at = |sigma: f64| -> f64 {
        [0usize, 1]
            .iter()
            .map(|&h| {
                let mine = settle(map, &d[h], sigma, turn, scale);
                let other = &d[1 - h];
                (0..mine.len())
                    .map(|i| {
                        let t = other.t0 + i as f64 * other.dt;
                        let y = map.at(t - other.late[i]);
                        (1.0 + (y - mine[i]).powi(2) * other.info[i] * scale / 4.0).ln()
                    })
                    .sum::<f64>()
            })
            .sum()
    };
    let mut best = (f64::MAX, 1e-4);
    // From a steady machine to one that flutters; looser than that only
    // follows chance.
    for k in 0..11 {
        let sigma = 1e-5 * 10f64.powf(k as f64 / 4.0);
        let v = try_at(sigma);
        if v < best.0 {
            best = (v, sigma);
        }
    }
    (best.1, best.0)
}

/// Finds where every moment of `reference` is in `source`. The watch is
/// told about [`ANALYSE_STEPS`] steps in all, and can stop it. Two files
/// that have little in common give the best there is, marked as weak.
pub fn analyse(reference: &AudioBuffer, source: &AudioBuffer, watch: &Watch) -> Result<Sync, SyncError> {
    let secs = |b: &AudioBuffer| b.frames() as f64 / b.rate as f64;
    let (long_r, long_s) = (secs(reference), secs(source));
    if long_r < SHORTEST || long_s < SHORTEST {
        return Err(SyncError::TooShort);
    }
    // (Nothing louder than the last bit of 24.)
    if reference.peak().min(source.peak()) < 1e-7 {
        return Err(SyncError::Silent);
    }
    let much = |long: f64, short: f64| long > 1.5 * short && long > short + 3.0 * AROUND_IT;
    let whole = |b: &AudioBuffer| Range::new(0, b.frames());
    let (mut r, mut s) = (whole(reference), whole(source));
    if much(long_r, long_s) {
        r = locate(source, reference, watch).unwrap_or(r);
    } else if much(long_s, long_r) {
        s = locate(reference, source, watch).unwrap_or(s);
    } else {
        watch.add(220);
    }
    if watch.stopped() {
        return Err(SyncError::Stopped);
    }
    if r == whole(reference) && s == whole(source) {
        return analyse_all(reference, source, false, watch);
    }
    let in_reference = s == whole(source);
    let mut sync = if in_reference {
        analyse_all(&reference.slice(r), source, true, watch)?
    } else {
        analyse_all(reference, &source.slice(s), true, watch)?
    };
    let (r, s) = (r.start as f64 / reference.rate as f64, s.start as f64 / source.rate as f64);
    sync.map = sync.map.moved(r, s);
    sync.points.iter_mut().for_each(|p| p.time += r);
    sync.splices.iter_mut().for_each(|p| p.time += r);
    sync.shared = (sync.map.back(0.0).max(0.0), sync.map.back(long_s).min(long_r));
    sync.offset = sync.map.back(0.0);
    let (from, to) =
        if in_reference { sync.shared } else { (sync.map.at(0.0).max(0.0), sync.map.at(long_r).min(long_s)) };
    sync.found = Some(Found { in_reference, from, to });
    Ok(sync)
}

/// [`analyse`], for two files of about the same extent. `within`: one of
/// them was cut out of a longer one, and has something else at its ends.
fn analyse_all(
    reference: &AudioBuffer,
    source: &AudioBuffer,
    within: bool,
    watch: &Watch,
) -> Result<Sync, SyncError> {
    let secs = |b: &AudioBuffer| b.frames() as f64 / b.rate as f64;
    let (long_r, long_s) = (secs(reference), secs(source));
    let stop = || SyncError::Stopped;
    let rate = reference.rate.min(source.rate).min(48_000) as f64;
    let (a, b) = (listen(reference, rate), listen(source, rate));
    if !watch.add(60) {
        return Err(stop());
    }

    // 1: rhythm.
    let (rf, sf) = (rhythm(&a, rate), rhythm(&b, rate));
    if !watch.add(20) {
        return Err(stop());
    }
    let line = find_line(&rf, &sf, 48, watch);
    if watch.stopped() {
        return Err(stop());
    }
    // Nothing in common: start against start is as good as anything.
    let line = line.unwrap_or(Line { a: 0.0, r: 1.0, score: 0.0 });
    let walk = follow_line(&rf, &sf, line, watch).ok_or_else(stop)?;
    let step = 0.25;
    let knots = (long_r / step).ceil() as usize + 2;
    let straight = |t: f64| (t * FPS - line.a) / line.r / FPS;
    let mut map = TimeMap::whole(Curve::through(step, (0..knots).map(|i| straight(i as f64 * step)).collect()));
    for t in walk.cuts.iter().map(|c| c / FPS) {
        if let Some(last) = map.parts.last_mut().filter(|p| t > p.from.max(0.0)) {
            let next = Part { from: t, ..last.clone() };
            last.to = t;
            map.parts.push(next);
        }
    }
    let dt = walk.hop as f64 / FPS;
    let trust = walk.trust.clone();
    let d = Delays {
        t0: 0.0,
        dt,
        late: walk
            .source
            .iter()
            .enumerate()
            .map(|(i, s)| i as f64 * dt - (line.a + line.r * s) / FPS)
            .collect(),
        info: walk.trust,
    };
    // Good to about 10 ms where the rhythm fits well.
    map = bend(&map, &d, 2e-4, 0.0, 1e4, step, long_r);
    // What goes before or after a song on a record is another song, and may
    // well keep the beat of some part of this one. Only what fits about as
    // well as the longest stretch that fits is taken for a part of the song.
    if within && map.parts.len() > 1 {
        let fit = |p: &Part| {
            let there = |i: &usize| {
                let t = *i as f64 * dt;
                (p.from..=p.to).contains(&t) && (0.0..=long_s).contains(&p.curve.at(t))
            };
            let v: Vec<f64> = (0..trust.len()).filter(there).map(|i| trust[i]).collect();
            (v.iter().sum::<f64>(), v.len().max(1) as f64)
        };
        let fits: Vec<(f64, f64)> = map.parts.iter().map(fit).collect();
        let main = fits.iter().copied().max_by(|a, b| a.0.total_cmp(&b.0)).map_or(0.0, |f| f.0 / f.1);
        let mut keep = fits.iter().map(|f| f.0 / f.1 >= 0.75 * main);
        map.parts.retain(|_| keep.next() == Some(true));
        // Its neighbours go on where one was taken out.
        let last = map.parts.len() - 1;
        map.parts[0].from = f64::MIN;
        map.parts[last].to = f64::MAX;
        for k in 1..map.parts.len() {
            map.parts[k - 1].to = map.parts[k].from;
        }
    }
    for k in 1..map.parts.len() {
        let t = map.parts[k].from;
        let jump = map.parts[k].curve.at(t) - map.parts[k - 1].curve.at(t);
        if jump < -HOLE {
            map.parts[k].from -= jump;
        }
    }
    map.drop_empty();
    // Music repeats: where one of the two ends first, the other's last chorus
    // may look like one gone by. A part needs some seconds of its own.
    let own = |p: &Part| p.curve.at(p.to.min(long_r)).min(long_s) - p.curve.at(p.from.max(0.0)).max(0.0);
    while map.parts.len() > 1 && map.parts.last().is_some_and(|p| own(p) < 3.0) {
        map.parts.pop();
        if let Some(p) = map.parts.last_mut() {
            p.to = f64::MAX;
        }
    }
    while map.parts.len() > 1 && own(&map.parts[0]) < 3.0 {
        map.parts.remove(0);
        map.parts[0].from = f64::MIN;
    }
    // 2: the audio, at a low rate.
    let low = 11_025.0;
    let (la, lb): (Vec<_>, Vec<_>) = (
        a.iter().map(|x| resample_long(x, low / rate, &Watch::default())).collect(),
        b.iter().map(|x| resample_long(x, low / rate, &Watch::default())).collect(),
    );
    let mut turn = 0.0;
    let mut step = step;
    for (reach, high, noise, jump) in
        [(0.060, 3000.0, 1e-3, 16.0), (0.005, 5000.0, 3e-4, f32::MAX), (0.002, 5000.0, 2e-4, f32::MAX)]
    {
        let (d, cuts) =
            correlate(&la, &lb, low, &map, 0.5, reach, high, watch, 60, jump).ok_or_else(stop)?;
        map = recut(&map, &cuts, d.dt);
        let trust = 1.0 / (noise * noise) / 100.0;
        if jump < f32::MAX {
            let slow = bend(&map, &d, 2e-4, 0.0, trust, step, long_r);
            if let Some(found) = find_swing(&la, &lb, low, &slow, long_r, watch, 40) {
                (turn, map) = found;
                step = 0.1;
                place_cuts(&mut map, &la, &lb, low, 1.0);
                continue;
            }
            if watch.stopped() {
                return Err(stop());
            }
        }
        map = bend(&map, &d, 2e-3, turn, trust, step, long_r);
        place_cuts(&mut map, &la, &lb, low, 1.0);
    }

    // 3: the matched filter, at full rate.
    let size = ((0.07 * rate) as usize).next_power_of_two();
    let mut plans = FftPlanner::<f32>::new();
    let m = Matched {
        a: &a,
        b: &b,
        rate,
        size,
        fwd: plans.plan_fft_forward(size),
        inv: plans.plan_fft_inverse(size * FINE),
        shape: crate::fft::hann(size).iter().map(|v| *v as f32).collect(),
        kernel: Kernel::new(24, 1.0, 7.0),
    };
    let knot = 0.05;
    let mut mix: Option<Mix> = None;
    let mut last = None;
    for (k, &(high, over, reach)) in [
        (3000.0, 9, 0.001),
        (6000.0, 9, 0.001),
        // Short looks from here on: machines flutter several times a second,
        // and a record does on top of its slow swing.
        (12000.0, 3, 0.0005),
        (12000.0, 3, 0.0005),
        (12000.0, 3, 0.0005),
        (12000.0, 3, 0.0005),
        (12000.0, 3, 0.0005),
    ]
    .iter()
    .enumerate()
    {
        // The mix has to be learned again whenever the map has moved.
        for _ in 0..if k == 0 { 3 } else { 1 } {
            let (sums, _) =
                m.pass(&map, mix.as_ref().as_slice(), high, 1, 0.0, watch, 20).ok_or_else(stop)?;
            // Parts of a mix can sit at slightly different delays. Learned
            // from everything at once, the map could settle on one of them
            // here and another there, so one stretch leads and the rest of
            // the recording is fitted to it.
            let sums = if k == 0 { Sums::steadiest(&sums, 5) } else { Sums::all(&sums) };
            mix = Some(m.mix(&sums, k >= 5));
        }
        let (_, Reading { near: d, .. }) = m.pass(&map, mix.as_ref().as_slice(), high, over, reach, watch, 40).ok_or_else(stop)?;
        let scale = calibrate(&d);
        // Neighbouring readings share most of their frames.
        let scale = scale / 3.0;
        let (mut sigma, plain) = learn_wander(&map, &d, 0.0, scale);
        // A turning that is real lets each half foretell the other better.
        let mut round = 0.0;
        for f in [turn, find_turn(&map, &d, scale).unwrap_or(0.0)] {
            if f > 0.0 && round == 0.0 {
                let (s, v) = learn_wander(&map, &d, f, scale);
                if v < plain {
                    (sigma, round) = (s, f);
                }
            }
        }
        turn = round;
        let both = together(&d);
        map = bend(&map, &both, sigma, turn, scale, knot, long_r);
        last = Some((d, sigma, turn, scale));
    }
    // A mix can be learned between any two recordings, the better the less
    // there is of them. So every other stretch is read again with what the
    // stretches between them taught: that says something of the first ones
    // only when the recording is the same.
    let (sums, _) = m.pass(&map, mix.as_ref().as_slice(), 12000.0, 1, 0.0, watch, 20).ok_or_else(stop)?;
    let taught = |by: usize| {
        let some: Vec<Sums> = sums.iter().skip(by).step_by(2).cloned().collect();
        (!some.is_empty()).then(|| m.mix(&Sums::all(&some), true))
    };
    let (even, odd) = (taught(0), taught(1).ok_or(SyncError::TooShort)?);
    let even = even.ok_or(SyncError::TooShort)?;
    let (_, Reading { alone: crossed, .. }) =
        m.pass(&map, &[&odd, &even], 12000.0, 9, 0.0005, watch, 20).ok_or_else(stop)?;
    // How sure each moment is, from longer looks: there chance has less say.
    let (_, seen) = m.pass(&map, mix.as_ref().as_slice(), 12000.0, 9, 0.0005, watch, 20).ok_or_else(stop)?;
    map.mend();
    place_cuts(&mut map, &la, &lb, low, 0.3);
    let (d, sigma, turn, scale) = last.ok_or(SyncError::TooShort)?;
    let mix = mix.ok_or(SyncError::TooShort)?;
    let mut sync = report(map, &d, &seen, &crossed, sigma, turn, scale, &mix, long_r, long_s);
    // Two that don't match can seem cut to pieces, or to touch at one end
    // only. One straight line through them is the more useful attempt.
    let long = sync.shared.1 - sync.shared.0;
    if sync.weak && (long < SHORTEST / 2.0 || sync.splices.len() as f64 > 1.0 + long / 30.0) {
        let along = |line: Line| {
            let y = [0.0, 1.0].map(|t| (t * FPS - line.a) / line.r / FPS);
            let map = TimeMap::whole(Curve::through(1.0, y.to_vec()));
            let shared = (map.back(0.0).max(0.0), map.back(long_s).min(long_r));
            (map, shared, 1.0 / line.r - 1.0)
        };
        let mut best = along(line);
        if best.1 .1 - best.1 .0 < SHORTEST / 2.0 {
            best = along(Line { a: 0.0, r: 1.0, score: 0.0 });
        }
        (sync.map, sync.shared, sync.speed) = best;
        (sync.offset, sync.wander) = (sync.map.back(0.0), 0.0);
        sync.splices.clear();
        sync.points.clear();
    }
    Ok(sync)
}

#[allow(clippy::too_many_arguments)]
fn report(
    map: TimeMap,
    d: &[Delays; 2],
    seen: &Reading,
    crossed: &[Delays; 2],
    sigma: f64,
    turn: f64,
    scale: f64,
    mix: &Mix,
    long_r: f64,
    long_s: f64,
) -> Sync {
    let shared = (map.back(0.0).max(0.0), map.back(long_s).min(long_r));
    let (near, alone) = (&seen.near, &seen.alone);
    let time = |i: usize| near[0].t0 + i as f64 * near[0].dt;
    let inside: Vec<usize> = (0..crossed[0].late.len())
        .filter(|&i| (shared.0..=shared.1).contains(&time(i)))
        .collect();
    // The two halves of the spectrum were read on their own. In the same
    // recording they agree most of the time (three quarters and up in real
    // pairs); in two different ones only by chance (below a tenth).
    let same = |d: &[Delays; 2], i: usize| {
        d.iter().all(|d| d.info[i] > 0.0) && (d[0].late[i] - d[1].late[i]).abs() < 3e-5
    };
    let agree = |i: usize| same(alone, i);
    let share = inside.iter().filter(|&&i| same(crossed, i)).count() as f64 / inside.len().max(1) as f64;
    let weak = share < 0.3;
    let halves = [0, 1].map(|h| settle(&map, &d[h], sigma, turn, scale));
    let info: Vec<f64> = (0..near[0].late.len()).map(|i| near[0].info[i] + near[1].info[i]).collect();
    let usual = median(inside.iter().map(|&i| info[i]).collect()) + 1e-30;
    let about = |i: usize, dt: f64, n: usize| {
        let (i, near) = ((time(i) / dt).round() as usize, (0.5 / dt).ceil() as usize);
        i.saturating_sub(near).min(n - 1)..(i + near + 1).min(n)
    };
    let points: Vec<Point> = inside
        .iter()
        .map(|&i| {
            let w = about(i, near[0].dt, info.len());
            let sum: f64 = w.clone().map(|k| info[k]).sum::<f64>() / w.len() as f64;
            let close = w.clone().filter(|&k| agree(k)).count() as f64 / w.len() as f64;
            let confidence = (close * (sum / usual).min(1.0).powf(0.25)) as f32;
            let w = about(i, d[0].dt, halves[0].len());
            let off = (w.clone().map(|k| (halves[0][k] - halves[1][k]).powi(2)).sum::<f64>()
                / w.len() as f64)
                .sqrt();
            Point {
                time: time(i),
                confidence,
                stray: (confidence > 0.1).then_some(off),
            }
        })
        .collect();
    let strays: Vec<f64> = points.iter().filter_map(|p| p.stray).collect();
    // The best straight line through the longest unbroken stretch, to say
    // what the map is worth.
    let part = |t: f64| map.part(t);
    let main = (0..map.parts.len())
        .max_by_key(|&k| points.iter().filter(|p| part(p.time) == k).count())
        .unwrap_or(0);
    let ts: Vec<f64> = points.iter().map(|p| p.time).filter(|&t| part(t) == main).collect();
    let n = ts.len().max(1) as f64;
    let (mt, my) =
        (ts.iter().sum::<f64>() / n, ts.iter().map(|&t| map.at(t)).sum::<f64>() / n);
    let (mut xy, mut xx) = (0.0, 1e-30);
    for &t in &ts {
        xy += (t - mt) * (map.at(t) - my);
        xx += (t - mt) * (t - mt);
    }
    let r = xy / xx;
    let wander = ts.iter().map(|&t| (map.at(t) - my - r * (t - mt)).abs()).fold(0.0, f64::max);
    Sync {
        offset: map.back(0.0),
        speed: if ts.len() > 1 { r - 1.0 } else { 0.0 },
        wander,
        stray: median(strays.clone()),
        stray_most: percentile(strays, 0.95),
        inverted: mix.inverted,
        shared,
        splices: map.splices(),
        points,
        map,
        weak,
        found: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_that_ends_before_it_begins_is_dropped() {
        let part = |from: f64, to: f64, late: f64| {
            let y = (0..200).map(|i| i as f64 + late).collect();
            Part { from, to, curve: Curve::through(1.0, y) }
        };
        // The second should start 55 s later than it does, after its end.
        let mut map = TimeMap {
            parts: vec![part(f64::MIN, 69.0, 0.0), part(124.0, 70.0, -55.0), part(70.0, f64::MAX, 0.5)],
        };
        map.drop_empty();
        assert_eq!(map.parts.len(), 2);
        assert!((map.at(100.0) - 100.5).abs() < 1e-9);
        assert!((map.back(100.5) - 100.0).abs() < 1e-3);
        // Nothing after it: the part before goes on to the end.
        let mut map = TimeMap { parts: vec![part(f64::MIN, 69.0, 0.0), part(124.0, 70.0, -55.0)] };
        map.drop_empty();
        assert_eq!(map.parts.len(), 1);
        assert!(map.covers(150.0) && map.splices().is_empty());
    }
}
