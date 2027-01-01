// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Damage old tapes and their transfers carry, found and mended:
//!
//! * A **notch** is a narrow band that is too quiet from start to end, as
//!   a filter against a television's line whistle leaves it. The usual
//!   level of every band (the median over the file) is compared with the
//!   level either side. What the filter turned down is still there, so
//!   the mend turns it up again, with the filter that undoes the notch:
//!   the same curve upside down, at minimum phase, which also undoes the
//!   phase shift of an ordinary (minimum phase) notch filter.
//! * A **dropout** is a moment where the tape lost contact with the head:
//!   the sound sinks, the treble most, and comes back as it was. When two
//!   sides carry much the same sound and only one sinks, that is certain,
//!   and the other side tells what the level should have been. Otherwise
//!   a dropout shows by taking the tape's own hiss down with it, below
//!   the lowest level around, and by coming back without the burst a
//!   consonant or a new note starts with. A closed mouth can look the
//!   same, so those are only possible dropouts.

use std::sync::Arc;

use rustfft::num_complex::Complex32 as C;
use rustfft::{Fft, FftPlanner};

use crate::watch::Watch;

// ------------------------------------------------------------ notches

/// A band that is too quiet throughout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Notch {
    pub hz: f32,
    /// Between the points 6 dB down.
    pub width: f32,
    pub depth_db: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchRule {
    pub min_depth_db: f32,
    /// Nothing is looked for below this: single notes leave gaps there.
    pub above_hz: f32,
}

impl Default for NotchRule {
    fn default() -> Self {
        NotchRule { min_depth_db: 9.0, above_hz: 2000.0 }
    }
}

/// The most frames a level curve is measured from.
const MOST: usize = 1000;
/// The most a notch is turned up by.
const MOST_GAIN: f32 = 48.0;

fn notch_size(rate: u32) -> usize {
    if rate > 64_000 { 32_768 } else { 16_384 }
}

fn db(p: f32) -> f32 {
    10.0 * (p + 1e-20).log10()
}

fn median(v: &mut [f32]) -> f32 {
    percentile(v, 0.5)
}

fn percentile(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let k = ((v.len() - 1) as f32 * p).round() as usize;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}

fn hann(n: usize) -> Vec<f32> {
    crate::fft::hann(n).into_iter().map(|v| v as f32).collect()
}

/// The usual level of each band of `x`, in dB, and the levels it came
/// from, frame by frame. None when there is too little sound.
fn usual(x: &[f32], n: usize, watch: &Watch) -> Option<(Vec<f32>, Vec<Vec<f32>>)> {
    if x.len() < n * 8 {
        return None;
    }
    let count = (x.len() / (n / 2) - 1).min(MOST);
    let step = (x.len() - n) as f64 / (count - 1).max(1) as f64;
    let win = hann(n);
    let fft = FftPlanner::new().plan_fft_forward(n);
    let mut buf = vec![C::default(); n];
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut all: Vec<(f32, Vec<f32>)> = Vec::with_capacity(count);
    for k in 0..count {
        let at = (k as f64 * step) as usize;
        for (o, (s, w)) in buf.iter_mut().zip(x[at..at + n].iter().zip(&win)) {
            *o = C::new(s * w, 0.0);
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        let p: Vec<f32> = buf[..=n / 2].iter().map(|v| v.norm_sqr()).collect();
        all.push((p.iter().sum(), p.into_iter().map(db).collect()));
        if !watch.add(x.len() / count) {
            return None;
        }
    }
    // Silence and near silence say nothing about a filter.
    let mut e: Vec<f32> = all.iter().map(|a| a.0).collect();
    let mid = median(&mut e);
    if mid <= 1e-9 {
        return None;
    }
    let rows: Vec<Vec<f32>> = all.into_iter().filter(|a| a.0 > mid * 1e-3).map(|a| a.1).collect();
    let mut col = vec![0.0; rows.len()];
    let curve = (0..=n / 2)
        .map(|b| {
            for (c, r) in col.iter_mut().zip(&rows) {
                *c = r[b];
            }
            median(&mut col)
        })
        .collect();
    Some((curve, rows))
}

fn smooth3(v: &[f32], b: usize) -> f32 {
    let (lo, hi) = (b.saturating_sub(1), (b + 2).min(v.len()));
    v[lo..hi].iter().sum::<f32>() / (hi - lo) as f32
}

/// The notches of `chans`, lowest first; one several channels share is
/// named once.
pub fn find_notches(chans: &[&[f32]], rate: u32, rule: &NotchRule, watch: &Watch) -> Vec<Notch> {
    let each: Vec<Vec<Notch>> = std::thread::scope(|s| {
        let jobs: Vec<_> = chans.iter().map(|x| s.spawn(|| notches_of(x, rate, rule, watch))).collect();
        jobs.into_iter().map(|j| j.join().unwrap_or_default()).collect()
    });
    let mut out: Vec<Notch> = Vec::new();
    for n in each.into_iter().flatten() {
        match out.iter_mut().find(|o| (o.hz - n.hz).abs() < o.width.max(n.width)) {
            Some(o) if o.depth_db >= n.depth_db => {}
            Some(o) => *o = n,
            None => out.push(n),
        }
    }
    out.sort_by(|a, b| a.hz.total_cmp(&b.hz));
    out
}

fn notches_of(x: &[f32], rate: u32, rule: &NotchRule, watch: &Watch) -> Vec<Notch> {
    let n = notch_size(rate);
    let Some((m, rows)) = usual(x, n, watch) else { return Vec::new() };
    let hz = rate as f32 / n as f32;
    let bin = |f: f32| (f / hz).round() as usize;
    let top = bin((rate as f32 / 2.0 - 1500.0).min(20_000.0));
    let first = bin(rule.above_hz).max(bin(200.0));
    // The level a band should have: the upper part of what is around it.
    let half = bin(900.0);
    let base = |b: usize| {
        let (lo, hi) = (b.saturating_sub(half), (b + half).min(m.len()));
        let mut v: Vec<f32> = m[lo..hi].iter().step_by(4).copied().collect();
        percentile(&mut v, 0.7)
    };
    // Every 8th band's base will do; the curve is smooth.
    let bases: Vec<f32> = (0..=top / 8 + 1).map(|k| base((k * 8).min(m.len() - 1))).collect();
    let dip = |b: usize| {
        let t = (b % 8) as f32 / 8.0;
        bases[b / 8] * (1.0 - t) + bases[b / 8 + 1] * t - smooth3(&m, b)
    };
    let mut out = Vec::new();
    let mut b = first;
    while b < top {
        if dip(b) <= 6.0 {
            b += 1;
            continue;
        }
        let lo = b;
        while b < top && dip(b) > 6.0 {
            b += 1;
        }
        let hi = b;
        let w = (hi - lo).max(4);
        let width = (hi - lo) as f32 * hz;
        if !(24.0..=1200.0).contains(&width) || hi + 3 * w >= m.len() || lo < 3 * w {
            continue;
        }
        let c = (lo..hi).max_by(|a, b| dip(*a).total_cmp(&dip(*b))).unwrap_or(lo);
        let side = |r: std::ops::Range<usize>| median(&mut m[r].to_vec());
        let (below, above) = (side(lo - 3 * w..lo - w), side(hi + w..hi + 3 * w));
        let depth = (below + above) / 2.0 - smooth3(&m, c);
        // Both shores alike, or it is only where the sound ends.
        if depth < rule.min_depth_db.max(6.0) || (below - above).abs() > 8.0 {
            continue;
        }
        // There from start to end: what a filter does and music doesn't.
        let held = rows
            .iter()
            .filter(|r| {
                let near: f32 = r[lo - 3 * w..lo - w].iter().sum::<f32>() / (2 * w) as f32;
                let in_it: f32 = r[c - 1..=c + 1].iter().sum::<f32>() / 3.0;
                near - in_it > depth * 0.3
            })
            .count();
        if held as f32 >= rows.len() as f32 * 0.85 {
            out.push(Notch { hz: c as f32 * hz, width, depth_db: depth });
        }
    }
    out
}

/// Turns the notches of `x` up again.
pub fn heal_notches(x: &mut [f32], rate: u32, notches: &[Notch], watch: &Watch) {
    let n = notch_size(rate);
    let Some((m, _)) = usual(x, n, watch) else { return };
    let hz = rate as f32 / n as f32;
    let mut gain = vec![0.0f32; n / 2 + 1];
    for k in notches {
        // The skirts of a filter reach well past its middle.
        let c = (k.hz / hz).round() as usize;
        let w = ((k.width / hz / 2.0).round() as usize).max(3);
        let reach = 6 * w;
        if c < reach * 2 || c + reach * 2 >= m.len() {
            continue;
        }
        let side = |r: std::ops::Range<usize>| median(&mut m[r].to_vec());
        let (below, above) = (side(c - 2 * reach..c - reach), side(c + reach..c + 2 * reach));
        for b in c - reach..=c + reach {
            let d = b as f32 - c as f32;
            let t = (d / (3 * reach) as f32) + 0.5;
            let want = below + (above - below) * t;
            // Wider averages out on the skirts, where the curve is flat.
            let s = ((d.abs() / w as f32) * 2.0) as usize;
            let (lo, hi) = (b - s.min(b), (b + s + 1).min(m.len()));
            let is = m[lo..hi].iter().sum::<f32>() / (hi - lo) as f32;
            let edge = ((reach as f32 - d.abs()) / (2 * w) as f32).clamp(0.0, 1.0);
            gain[b] = gain[b].max((want - is).clamp(0.0, MOST_GAIN) * edge);
        }
    }
    if gain.iter().all(|g| *g == 0.0) {
        return;
    }
    let h = minimum_phase(&gain, n);
    add_filtered(x, &h, watch);
}

/// The impulse response (less the sound itself) of the minimum phase
/// filter with these gains, in dB, on `n / 2 + 1` bands.
fn minimum_phase(gain: &[f32], n: usize) -> Vec<f32> {
    let big = n * 4;
    let mut p = FftPlanner::new();
    let (fwd, inv) = (p.plan_fft_forward(big), p.plan_fft_inverse(big));
    let ln = std::f32::consts::LN_10 / 20.0;
    let at = |k: usize| {
        let k = k.min(big - k);
        let (b, t) = (k / 4, (k % 4) as f32 / 4.0);
        (gain[b] * (1.0 - t) + gain[(b + 1).min(n / 2)] * t) * ln
    };
    let mut c: Vec<C> = (0..big).map(|k| C::new(at(k), 0.0)).collect();
    // The logarithm's causal half, doubled, has the phase that goes with it.
    inv.process(&mut c);
    for (k, v) in c.iter_mut().enumerate() {
        let f = if k == 0 || k == big / 2 { 1.0 } else if k < big / 2 { 2.0 } else { 0.0 };
        *v = C::new(v.re * f / big as f32, 0.0);
    }
    fwd.process(&mut c);
    for v in c.iter_mut() {
        *v = v.exp();
    }
    inv.process(&mut c);
    let len = 2 * n;
    let fade = len / 4;
    let mut h: Vec<f32> = c[..len].iter().map(|v| v.re / big as f32).collect();
    h[0] -= 1.0;
    for (i, v) in h[len - fade..].iter_mut().enumerate() {
        *v *= 0.5 + 0.5 * (std::f32::consts::PI * i as f32 / fade as f32).cos();
    }
    h
}

/// Adds `x` through `h` to `x` (overlap-add).
fn add_filtered(x: &mut [f32], h: &[f32], watch: &Watch) {
    let size = (h.len() * 2).next_power_of_two();
    let block = size - h.len();
    let mut p = FftPlanner::new();
    let (fwd, inv) = (p.plan_fft_forward(size), p.plan_fft_inverse(size));
    let mut hf = vec![C::default(); size];
    for (o, v) in hf.iter_mut().zip(h) {
        o.re = *v / size as f32;
    }
    fwd.process(&mut hf);
    let mut tail = vec![0.0f32; h.len()];
    let mut buf = vec![C::default(); size];
    for part in x.chunks_mut(block) {
        buf.fill(C::default());
        for (o, v) in buf.iter_mut().zip(part.iter()) {
            o.re = *v;
        }
        fwd.process(&mut buf);
        for (v, h) in buf.iter_mut().zip(&hf) {
            *v *= *h;
        }
        inv.process(&mut buf);
        for (v, t) in buf.iter_mut().zip(&tail) {
            v.re += t;
        }
        for (o, v) in part.iter_mut().zip(&buf) {
            *o += v.re;
        }
        for (t, v) in tail.iter_mut().zip(&buf[block..]) {
            *t = v.re;
        }
        if !watch.add(part.len()) {
            return;
        }
    }
}

// ----------------------------------------------------------- dropouts

/// A moment where the sound sank.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dropout {
    /// In samples.
    pub start: usize,
    pub len: usize,
    /// Which channels sank, one bit each.
    pub chans: u32,
    /// How far the treble sank.
    pub depth_db: f32,
    /// One side sank and the other, which carries the same, did not.
    pub sure: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropRule {
    /// 0 to 100: higher finds shallower ones.
    pub sensitivity: f32,
    pub longest_ms: f32,
    /// Also those that may be a consonant or a rest.
    pub possible: bool,
}

impl Default for DropRule {
    fn default() -> Self {
        DropRule { sensitivity: 50.0, longest_ms: 300.0, possible: true }
    }
}

/// The bands dropouts are judged in, in Hz.
const EDGES: [f32; 11] = [60.0, 250.0, 500.0, 1000.0, 2000.0, 3000.0, 4500.0, 6500.0, 9000.0, 12_000.0, 15_500.0];
const BANDS: usize = EDGES.len() - 1;
/// The first band a tape's lost contact always reaches.
const TREBLE: usize = 4;
type Level = [f32; BANDS];

fn drop_size(rate: u32) -> usize {
    if rate > 64_000 { 1024 } else { 512 }
}

struct Bands {
    n: usize,
    hop: usize,
    win: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    /// First and last bin of each band.
    of: [(usize, usize); BANDS],
    buf: Vec<C>,
    scratch: Vec<C>,
}

impl Bands {
    fn new(rate: u32, hops: usize) -> Bands {
        let n = drop_size(rate);
        let hz = rate as f32 / n as f32;
        let fft = FftPlanner::new().plan_fft_forward(n);
        let of = std::array::from_fn(|b| {
            let lo = ((EDGES[b] / hz).round() as usize).clamp(1, n / 2 - 1);
            (lo, ((EDGES[b + 1] / hz).round() as usize).clamp(lo + 1, n / 2))
        });
        let scratch = vec![C::default(); fft.get_inplace_scratch_len()];
        Bands { n, hop: n / hops, win: hann(n), fft, of, buf: vec![C::default(); n], scratch }
    }

    /// The spectrum of the frame centred on sample `at` into `buf`.
    fn frame(&mut self, x: &[f32], at: i64) {
        let from = at - (self.n / 2) as i64;
        for (i, (o, w)) in self.buf.iter_mut().zip(&self.win).enumerate() {
            let k = from + i as i64;
            let v = if k >= 0 { x.get(k as usize).copied().unwrap_or(0.0) } else { 0.0 };
            *o = C::new(v * w, 0.0);
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
    }

    fn level(&mut self, x: &[f32], at: i64) -> Level {
        self.frame(x, at);
        std::array::from_fn(|b| {
            let (lo, hi) = self.of[b];
            db(self.buf[lo..hi].iter().map(|v| v.norm_sqr()).sum::<f32>() / (hi - lo) as f32)
        })
    }
}

/// Every frame's level, each averaged with its neighbours.
fn levels(x: &[f32], rate: u32, watch: &Watch) -> Vec<Level> {
    let mut b = Bands::new(rate, 4);
    let count = x.len() / b.hop + 1;
    let mut v = Vec::with_capacity(count);
    for k in 0..count {
        v.push(b.level(x, (k * b.hop) as i64));
        if k % 1024 == 0 && !watch.add(1024 * b.hop) {
            return Vec::new();
        }
    }
    let at = |k: usize, b: usize| v[k.min(count - 1)][b];
    (0..count)
        .map(|k| std::array::from_fn(|b| (at(k.saturating_sub(1), b) + at(k, b) + at(k + 1, b)) / 3.0))
        .collect()
}

/// For every block of `q` rows, `f` of the values within `reach` blocks.
fn around(rows: usize, q: usize, reach: usize, v: impl Fn(usize) -> f32, inner: f32, outer: f32) -> Vec<f32> {
    let blocks: Vec<f32> = (0..rows.div_ceil(q))
        .map(|k| percentile(&mut (k * q..((k + 1) * q).min(rows)).map(&v).collect::<Vec<_>>(), inner))
        .collect();
    (0..blocks.len())
        .map(|k| {
            let r = k.saturating_sub(reach)..(k + reach + 1).min(blocks.len());
            percentile(&mut blocks[r].to_vec(), outer)
        })
        .collect()
}

fn mid_of(v: &[Level], r: std::ops::Range<usize>) -> Level {
    std::array::from_fn(|b| median(&mut v[r.start.min(v.len())..r.end.min(v.len())].iter().map(|l| l[b]).collect::<Vec<_>>()))
}

/// Quieter than this either side, there is nothing to miss.
const HEARD: f32 = -62.0;

/// The dropouts of `chans` (the first two are taken as left and right),
/// in order.
pub fn find_dropouts(chans: &[&[f32]], rate: u32, rule: &DropRule, watch: &Watch) -> Vec<Dropout> {
    let lv: Vec<Vec<Level>> = std::thread::scope(|s| {
        let jobs: Vec<_> = chans.iter().map(|x| s.spawn(|| levels(x, rate, watch))).collect();
        jobs.into_iter().map(|j| j.join().unwrap_or_default()).collect()
    });
    if watch.stopped() {
        return Vec::new();
    }
    let hop = drop_size(rate) / 4;
    let dt = hop as f32 / rate as f32;
    // Half way finds 6 dB and more.
    let least = 12.0 - 0.12 * rule.sensitivity.clamp(0.0, 100.0);
    let least = least.max(2.0);
    let mut out: Vec<Dropout> = Vec::new();
    let mut add = |c: usize, (i, j): (usize, usize), depth: f32, sure: bool| {
        let d = Dropout { start: i * hop, len: (j - i) * hop, chans: 1 << c, depth_db: depth, sure };
        match out.iter_mut().find(|o| o.start < d.start + d.len + 2 * hop && d.start < o.start + o.len + 2 * hop) {
            // A certain one stands for itself; two sides sinking are one.
            Some(o) if o.sure && !d.sure => {}
            Some(o) if d.sure && !o.sure => *o = d,
            Some(o) => {
                let end = (o.start + o.len).max(d.start + d.len);
                o.start = o.start.min(d.start);
                o.len = end - o.start;
                o.chans |= d.chans;
                o.depth_db = o.depth_db.max(d.depth_db);
            }
            None => out.push(d),
        }
    };
    if chans.len() >= 2 && lv[0].len() == lv[1].len() {
        for c in 0..2 {
            for (span, depth) in one_side(&lv[c], &lv[1 - c], dt, least, rule) {
                // A sound only this side has may simply have stopped. That
                // can take away no more than its share of the level.
                let own = own_share(chans[c], chans[1 - c], rate, span, hop);
                if depth - own >= least && own < 1.5 {
                    add(c, span, depth, true);
                }
            }
        }
    }
    if rule.possible {
        for (c, l) in lv.iter().enumerate() {
            for (span, depth) in under_floor(l, dt, least, rule) {
                add(c, span, depth, false);
            }
        }
    }
    out.sort_by_key(|d| d.start);
    out
}

/// Runs of true, those a frame or two apart joined.
fn runs(on: &[bool]) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = Vec::new();
    for (k, _) in on.iter().enumerate().filter(|o| *o.1) {
        match v.last_mut() {
            Some(l) if k <= l.1 + 2 => l.1 = k + 1,
            _ => v.push((k, k + 1)),
        }
    }
    v
}

/// Where `a` sinks against `b`, which it otherwise keeps to.
fn one_side(a: &[Level], b: &[Level], dt: f32, least: f32, rule: &DropRule) -> Vec<((usize, usize), f32)> {
    let rows = a.len();
    let q = ((0.05 / dt) as usize).max(1);
    let reach = 16;
    // Bands with sound in them: a filtered top says nothing.
    let usual: Vec<Vec<f32>> = (0..BANDS).map(|n| around(rows, q, reach, |k| a[k][n] - b[k][n], 0.5, 0.5)).collect();
    let stray: Vec<Vec<f32>> =
        (0..BANDS).map(|n| around(rows, q, reach, |k| (a[k][n] - b[k][n] - usual[n][k / q]).abs(), 0.5, 0.5)).collect();
    let sank = |k: usize| -> [f32; BANDS] { std::array::from_fn(|n| usual[n][k / q] - (a[k][n] - b[k][n])) };
    let on: Vec<bool> = (0..rows)
        .map(|k| {
            let s = sank(k);
            let t = &s[TREBLE..];
            let mut st: Vec<f32> = (TREBLE..BANDS).map(|n| stray[n][k / q]).collect();
            // The two sides keep together here, to a dB or two.
            let near = median(&mut st);
            near < 2.0
                && median(&mut t.to_vec()) > least.max(near * 4.0) * 0.6
                && t.iter().filter(|v| **v > least * 0.35).count() * 5 >= t.len() * 4
        })
        .collect();
    let pad = ((0.03 / dt) as usize).max(4);
    let mut out = Vec::new();
    for (i, j) in runs(&on) {
        if (j - i) as f32 * dt * 1000.0 > rule.longest_ms || i < pad + 4 || j + pad + 4 > rows {
            continue;
        }
        let depth = (i..j).map(|k| median(&mut sank(k)[TREBLE..].to_vec())).fold(0.0, f32::max);
        let (ab, aa) = (mid_of(a, i - pad - 3..i - 3), mid_of(a, j + 3..j + 3 + pad));
        let (bb, ba) = (mid_of(b, i - pad - 3..i - 3), mid_of(b, j + 3..j + 3 + pad));
        let low = |v: &[Level], n: usize| (i..j).map(|k| v[k][n]).fold(f32::MAX, f32::min);
        let high = |v: &[Level], n: usize| (i..j).map(|k| v[k][n]).fold(f32::MIN, f32::max);
        // It is `a` that sank, not `b` that rose.
        let mut fell: Vec<f32> = (TREBLE..BANDS).map(|n| (ab[n] + aa[n]) / 2.0 - low(a, n)).collect();
        // And `b` carries on level: when it too rises or falls, a note or
        // a breath reached the two sides differently.
        let mut rose: Vec<f32> = (TREBLE..BANDS).map(|n| high(b, n) - bb[n].min(ba[n])).collect();
        let mut dipped: Vec<f32> = (TREBLE..BANDS).map(|n| bb[n].max(ba[n]) - low(b, n)).collect();
        // Both come back as they left, and without the burst of a note.
        let apart = |x: &Level, y: &Level| median(&mut (TREBLE..BANDS).map(|n| (x[n] - y[n]).abs()).collect::<Vec<_>>());
        let burst = |v: &[Level], after: &Level| {
            let next = mid_of(v, j + 1..j + 6);
            median(&mut (TREBLE..BANDS).map(|n| next[n] - after[n]).collect::<Vec<_>>())
        };
        // (The deeper it sank, the less a small change around it matters.)
        let slack = (depth * 0.4).max(4.0);
        if apart(&ab, &aa) > slack || apart(&bb, &ba) > slack || burst(a, &aa) > slack - 1.0 || burst(b, &ba) > slack - 1.0 {
            continue;
        }
        let heard = ab[TREBLE].max(aa[TREBLE]) > HEARD;
        if depth >= least && heard && median(&mut fell) > least * 0.6 && median(&mut rose) < 5.0 && median(&mut dipped) < 5.0 {
            out.push(((i.saturating_sub(1), j + 1), depth));
        }
    }
    out
}

/// How far, in dB, the treble of `a` would sink around `span` if
/// everything `b` does not carry too were to stop: from how much of it
/// runs in step with `b` (their coherence) before and after.
fn own_share(a: &[f32], b: &[f32], rate: u32, (i, j): (usize, usize), hop: usize) -> f32 {
    let mut f = Bands::new(rate, 2);
    let far = (rate as f32 * 0.4) as usize / f.hop;
    let (i, j) = (i * hop, j * hop);
    let step = f.hop;
    let at = (2..far).flat_map(|k| [i as i64 - (k * step) as i64, (j + k * step) as i64]);
    let (lo, hi) = (f.of[TREBLE].0, f.of[BANDS - 1].1);
    let mut sum = vec![(0.0f32, 0.0f32, C::default()); hi - lo];
    for t in at.filter(|t| *t >= 0 && (*t as usize) < a.len()) {
        f.frame(a, t);
        let x = f.buf[lo..hi].to_vec();
        f.frame(b, t);
        // Every moment counts alike: a loud beat both sides share says
        // little of the quieter sound between.
        for r in f.of[TREBLE..].iter().map(|r| r.0..r.1) {
            let power = |v: &[C]| v.iter().map(|v| v.norm_sqr()).sum::<f32>().max(1e-20);
            let own = &x[r.start - lo..r.end - lo];
            let other = &f.buf[r.clone()];
            let (p, q) = (power(own).recip(), power(other).recip());
            let both = (p * q).sqrt();
            for (s, (x, y)) in sum[r.start - lo..r.end - lo].iter_mut().zip(own.iter().zip(other)) {
                s.0 += x.norm_sqr() * p;
                s.1 += y.norm_sqr() * q;
                s.2 += x * y.conj() * both;
            }
        }
    }
    let mut each: Vec<f32> = (TREBLE..BANDS)
        .map(|n| {
            let r = &sum[f.of[n].0 - lo..f.of[n].1 - lo];
            let all: f32 = r.iter().map(|s| s.0).sum();
            let both: f32 = r.iter().map(|s| s.2.norm_sqr() / s.1.max(1e-20)).sum();
            -db(both / all.max(1e-20))
        })
        .collect();
    median(&mut each)
}

/// Where `a` sinks below everything around it.
fn under_floor(a: &[Level], dt: f32, least: f32, rule: &DropRule) -> Vec<((usize, usize), f32)> {
    let rows = a.len();
    let q = ((0.05 / dt) as usize).max(1);
    let floor: Vec<Vec<f32>> = (0..BANDS).map(|n| around(rows, q, 40, |k| a[k][n], 0.2, 0.1)).collect();
    let on: Vec<bool> = (0..rows)
        .map(|k| {
            let mut u: Vec<f32> = (TREBLE..BANDS).map(|n| floor[n][k / q] - a[k][n]).collect();
            let deep = u.iter().filter(|v| **v > 1.0).count() * 5 >= u.len() * 4;
            deep && median(&mut u) > least * 0.4
        })
        .collect();
    let pad = ((0.04 / dt) as usize).max(4);
    let mut out = Vec::new();
    for (i, j) in runs(&on) {
        // (Its edges are above the floor already.)
        if (j - i) as f32 * dt * 1000.0 > rule.longest_ms * 0.8 || i < pad + 8 || j + pad + 8 > rows {
            continue;
        }
        let (i, j) = (i - 2, j + 2);
        let (before, after) = (mid_of(a, i - pad - 2..i - 2), mid_of(a, j + 2..j + 2 + pad));
        let low: Level = std::array::from_fn(|n| (i..j).map(|k| a[k][n]).fold(f32::MAX, f32::min));
        let t = TREBLE..BANDS;
        let mut fell: Vec<f32> = t.clone().map(|n| before[n].min(after[n]) - low[n]).collect();
        let mut apart: Vec<f32> = t.clone().map(|n| (before[n] - after[n]).abs()).collect();
        // The burst of a consonant or of a note struck.
        let next = mid_of(a, j..j + 4);
        let mut burst: Vec<f32> = t.clone().map(|n| next[n] - after[n]).collect();
        let depth = median(&mut fell);
        if depth >= least * 1.35
            && median(&mut apart) < 4.0
            && median(&mut burst) < 3.0
            && before[TREBLE].min(after[TREBLE]) > HEARD
        {
            out.push(((i, j), depth));
        }
    }
    out
}

/// The most a dropout is turned up by.
const MOST_LIFT: f32 = 36.0;

/// Mends channel `c` of `chans` where `d` says it sank. `beside`: the
/// other side of a certain dropout.
pub fn heal_dropout(x: &mut [f32], beside: Option<&[f32]>, rate: u32, d: &Dropout) {
    let mut b = Bands::new(rate, 8);
    let (hop, n) = (b.hop, b.n);
    let ms = |m: f32| (m / 1000.0 * rate as f32) as usize / hop;
    let first = (d.start / hop) as i64;
    let last = ((d.start + d.len).div_ceil(hop)) as i64;
    let beside = beside.filter(|_| d.sure);
    // Levels are read a window's half away from the damage.
    let gap = (n / 2 / hop) as i64;
    let long = if beside.is_some() { ms(120.0) } else { ms(45.0) } as i64;
    let read = |x: &[f32], b: &mut Bands, r: std::ops::Range<i64>| -> Vec<Level> {
        r.filter(|k| *k >= 0 && (*k as usize) * hop < x.len()).map(|k| b.level(x, k * hop as i64)).collect()
    };
    let (rb, ra) = (first - gap - long..first - gap, last + gap + 1..last + gap + 1 + long);
    let (mut before, mut after) = (read(x, &mut b, rb.clone()), read(x, &mut b, ra.clone()));
    if let Some(o) = beside {
        // How much louder this side usually is.
        for (own, r) in [(&mut before, rb), (&mut after, ra)] {
            for (l, m) in own.iter_mut().zip(read(o, &mut b, r)) {
                (0..BANDS).for_each(|n| l[n] -= m[n]);
            }
        }
    }
    let (before, after) = match (before.is_empty(), after.is_empty()) {
        (true, true) => return,
        (true, false) => (mid_of(&after, 0..after.len()), mid_of(&after, 0..after.len())),
        (false, true) => (mid_of(&before, 0..before.len()), mid_of(&before, 0..before.len())),
        _ => (mid_of(&before, 0..before.len()), mid_of(&after, 0..after.len())),
    };
    let (from, to) = (first - gap / 2, last + gap / 2);
    let hz = rate as f32 / n as f32;
    let centre: [f32; BANDS] = std::array::from_fn(|k| (EDGES[k] * EDGES[k + 1]).sqrt().ln());
    let weight = |k: i64| {
        let out = (first - k).max(k - last).max(0) as f32;
        1.0 - out / (gap / 2 + 1) as f32
    };
    let inv = FftPlanner::new().plan_fft_inverse(n);
    // Hann squared at 1/8 steps adds up to 3.
    let norm = 1.0 / (3.0 * n as f32);
    // A window longer than the hole sees some of its edges, so what is
    // missing is found in a few rounds.
    for round in 0..4 {
        let mut change = vec![0.0f32; ((to - from + 1) as usize) * hop + n];
        let base = from * hop as i64 - (n / 2) as i64;
        for k in from..=to {
            let at = k * hop as i64;
            let other = beside.map(|o| {
                let l = b.level(o, at);
                (l, b.buf.clone())
            });
            let is = b.level(x, at);
            let t = ((k - first) as f32 / (last - first).max(1) as f32).clamp(0.0, 1.0);
            let lift: Level = std::array::from_fn(|n| {
                let usual = before[n] + (after[n] - before[n]) * t;
                let want = usual + other.as_ref().map_or(0.0, |o| o.0[n]);
                (want - is[n]).clamp(0.0, MOST_LIFT)
            });
            if lift.iter().all(|l| *l < 0.5) {
                continue;
            }
            for i in 0..=n / 2 {
                let f = (i as f32 * hz).max(20.0).ln();
                let g = match centre.iter().position(|c| *c > f) {
                    Some(0) => lift[0],
                    None => lift[BANDS - 1],
                    Some(p) => {
                        let u = (f - centre[p - 1]) / (centre[p] - centre[p - 1]);
                        lift[p - 1] * (1.0 - u) + lift[p] * u
                    }
                } * weight(k);
                let own = b.buf[i];
                let mut add = own * (10f32.powf(g / 20.0) - 1.0);
                // Nothing left to turn up: the other side's sound, at
                // this side's usual level.
                if let (Some((_, o)), true) = (&other, round == 0 && g > 14.0) {
                    let p = centre.iter().position(|c| *c > f).unwrap_or(BANDS - 1);
                    let usual = before[p] + (after[p] - before[p]) * t;
                    let w = ((g - 14.0) / 8.0).min(1.0);
                    add = add * (1.0 - w) + (o[i] * 10f32.powf(usual / 20.0) - own) * w;
                }
                b.buf[i] = add;
                if i > 0 && i < n / 2 {
                    b.buf[n - i] = add.conj();
                }
            }
            b.buf[0].im = 0.0;
            b.buf[n / 2].im = 0.0;
            inv.process_with_scratch(&mut b.buf, &mut b.scratch);
            let o = (at - (n / 2) as i64 - base) as usize;
            for (c, (v, w)) in change[o..o + n].iter_mut().zip(b.buf.iter().zip(&b.win)) {
                *c += v.re * w * norm;
            }
        }
        for (i, v) in change.iter().enumerate().filter(|v| *v.1 != 0.0) {
            if let Some(s) = usize::try_from(base + i as i64).ok().and_then(|k| x.get_mut(k)) {
                *s += v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn noise(n: usize, mut s: u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * 0.2
            })
            .collect()
    }

    /// A plain two-pole notch at `hz`.
    fn notch(x: &[f32], rate: f32, hz: f32, q: f32) -> Vec<f32> {
        let w = 2.0 * std::f64::consts::PI * (hz / rate) as f64;
        let a = w.sin() / (2.0 * q as f64);
        let (b0, b1, a0, a2) = (1.0, -2.0 * w.cos(), 1.0 + a, 1.0 - a);
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0, 0.0, 0.0);
        x.iter()
            .map(|v| {
                let x0 = *v as f64;
                let y = (b0 * x0 + b1 * x1 + b0 * x2 - b1 * y1 - a2 * y2) / a0;
                (x2, x1, y2, y1) = (x1, x0, y1, y);
                y as f32
            })
            .collect()
    }

    fn off(a: &[f32], b: &[f32]) -> f32 {
        let e: f32 = a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum();
        let s: f32 = b.iter().map(|x| x * x).sum();
        10.0 * (e / s).log10()
    }

    #[test]
    fn a_notch_is_found_and_the_sound_in_it_comes_back() {
        let clean = noise(44_100 * 30, 7);
        let cut = notch(&clean, 44_100.0, 15_625.0, 140.0);
        let w = Watch::default();
        let rule = NotchRule::default();
        assert!(find_notches(&[&clean], 44_100, &rule, &w).is_empty());
        let f = find_notches(&[&cut, &cut], 44_100, &rule, &w);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!((f[0].hz - 15_625.0).abs() < 8.0 && f[0].depth_db > 15.0, "{f:?}");
        let mut y = cut.clone();
        heal_notches(&mut y, 44_100, &f, &w);
        assert!(find_notches(&[&y], 44_100, &rule, &w).is_empty());
        let mid = 44_100..44_100 * 29;
        let (was, now) = (off(&cut[mid.clone()], &clean[mid.clone()]), off(&y[mid.clone()], &clean[mid]));
        assert!(now < was - 6.0, "{was} dB off before, {now} after");
    }

    fn music(n: usize) -> Vec<f32> {
        let hiss = noise(n, 3);
        (0..n)
            .map(|i| {
                let t = i as f32 / 44_100.0;
                let tones: f32 = (1..30).map(|k| (2.0 * PI * 220.0 * k as f32 * t).sin() / k as f32).sum();
                tones * 0.1 + hiss[i] * 0.3
            })
            .collect()
    }

    /// `x` with its level sunk to `depth` around `at`.
    fn sink(x: &[f32], at: usize, len: usize, depth: f32) -> Vec<f32> {
        let mut y = x.to_vec();
        for i in 0..len {
            let g = 0.5 - 0.5 * (2.0 * PI * i as f32 / len as f32).cos();
            let g = (g * 1.6).min(1.0);
            y[at + i] *= 10f32.powf(-depth * g / 20.0);
        }
        y
    }

    #[test]
    fn a_dropout_on_one_side_is_certain_and_comes_back_from_the_other() {
        let l = music(44_100 * 10);
        let r: Vec<f32> = l.iter().zip(noise(l.len(), 99)).map(|(a, n)| a * 0.8 + n * 0.01).collect();
        let (at, len) = (200_000, 1300);
        let bad = sink(&l, at, len, 24.0);
        let w = Watch::default();
        assert!(find_dropouts(&[&l, &r], 44_100, &DropRule::default(), &w).is_empty());
        let f = find_dropouts(&[&bad, &r], 44_100, &DropRule::default(), &w);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].sure && f[0].chans == 1 && f[0].start < at + len && f[0].start + f[0].len > at, "{f:?}");
        let mut y = bad.clone();
        heal_dropout(&mut y, Some(&r), 44_100, &f[0]);
        let span = at..at + len;
        let (was, now) = (off(&bad[span.clone()], &l[span.clone()]), off(&y[span.clone()], &l[span]));
        assert!(now < was - 6.0, "{was} dB off before, {now} after");
        // A second away nothing changed.
        assert_eq!(y[..at - 4000], bad[..at - 4000]);
        assert!(find_dropouts(&[&y, &r], 44_100, &DropRule::default(), &w).is_empty());
    }

    #[test]
    fn a_dropout_in_mono_is_only_possible_and_is_mended_from_its_surroundings() {
        let l = music(44_100 * 10);
        let (at, len) = (200_000, 1800);
        let bad = sink(&l, at, len, 20.0);
        let w = Watch::default();
        let f = find_dropouts(&[&bad], 44_100, &DropRule::default(), &w);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(!f[0].sure);
        let mut y = bad.clone();
        heal_dropout(&mut y, None, 44_100, &f[0]);
        let span = at..at + len;
        let (was, now) = (off(&bad[span.clone()], &l[span.clone()]), off(&y[span.clone()], &l[span]));
        assert!(now < was - 6.0, "{was} dB off before, {now} after");
        let none = DropRule { possible: false, ..DropRule::default() };
        assert!(find_dropouts(&[&bad], 44_100, &none, &w).is_empty());
    }
}
