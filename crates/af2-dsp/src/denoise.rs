// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The noise reduction engine behind the Noise Reducer, the Hiss Reducer
//! and the Waveform editor's noise reduction: one channel, streaming.
//!
//! What makes plain noise reduction warble is that it decides each
//! frequency from a single short moment: noise is uneven, so lone specks
//! of it pass while the rest is turned down. Here every decision weighs
//! the evidence around it, a few moments before and after and the
//! frequencies beside it:
//!
//! 1. Each cell's power is compared with the noise's own (learned from a
//!    stretch of only noise, or followed as it plays).
//! 2. Averages over neighbourhoods of several shapes (long in time for
//!    held notes, wide in frequency for hits and consonants) tell how sure
//!    it is that something more than noise is there. The clearest wins.
//! 3. Where something is, its level over the noise is estimated in two
//!    looks (the second guided by the first) and the Wiener gain follows.
//!    (At the higher quality, in three.)
//! 4. Where nothing is, the gain is one even floor, so what noise stays
//!    keeps its natural sound. In between the two are mixed in decibels.
//!
//! Looking ahead costs a delay of [`Denoiser::latency`] samples.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

/// Frames looked ahead.
const AHEAD: usize = 5;
/// Frames kept (a power of two over twice the look-ahead).
const RING: usize = 16;
/// How many parts the learn time's running minimum is kept in.
const SUBS: usize = 6;
/// Cells this far over the noise are certain: more says nothing new.
const MOST: f32 = 1e6;

/// The noise of a recording: its power at each frequency, whatever rate
/// or frame size it is used at.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profile {
    /// Power per Hz, evenly spaced from 0 to half of `rate`.
    pub density: Vec<f32>,
    pub rate: u32,
}

impl Profile {
    /// Learned from audio known to be only noise.
    pub fn learn(data: &[f32], rate: u32) -> Profile {
        let mut f = Frames::new(size_for(rate));
        let (size, hop) = (f.size, f.size / 4);
        let mut rows: Vec<(f32, Vec<f32>)> = Vec::new();
        let mut at = 0;
        loop {
            let part = &data[at.min(data.len())..(at + size).min(data.len())];
            let fill = part.len() as f32 / size as f32;
            if rows.is_empty() || part.len() == size {
                let row = f.power(part, 1.0 / fill.max(1e-3));
                rows.push((row.iter().sum(), row));
            }
            at += hop;
            if at + size > data.len() {
                break;
            }
        }
        // A bump or a breath in the stretch is not the noise.
        let mut totals: Vec<f32> = rows.iter().map(|r| r.0).collect();
        totals.sort_by(f32::total_cmp);
        let most = totals[totals.len() / 2] * 4.0;
        let mut sum = vec![0.0f32; size / 2 + 1];
        let mut n = 0.0f32;
        for (_, row) in rows.iter().filter(|r| r.0 <= most) {
            sum.iter_mut().zip(row).for_each(|(s, v)| *s += v);
            n += 1.0;
        }
        sum.iter_mut().for_each(|s| *s /= n.max(1.0));
        Profile::of(&sum, rate)
    }

    /// Estimated from the quietest moments of each frequency.
    pub fn estimate(data: &[f32], rate: u32, mut go_on: impl FnMut(usize) -> bool) -> Profile {
        let mut f = Frames::new(size_for(rate));
        let (size, hop) = (f.size, f.size / 2);
        let bins = size / 2 + 1;
        // Averaged over four moments and three frequencies, then the
        // level three in a hundred of those lie under (kept: those). More
        // would take the quieter passages of dense music for noise.
        let count = (data.len() / hop).max(1);
        let keep = count.div_ceil(4) * 3 / 100 + 1;
        let mut low: Vec<std::collections::BinaryHeap<Level>> = (0..bins).map(|_| Default::default()).collect();
        let (mut sum, mut wide) = (vec![0.0f32; bins], vec![0.0f32; bins]);
        let mut held = 0;
        for k in 0..count {
            let at = k * hop;
            let part = &data[at.min(data.len())..(at + size).min(data.len())];
            if part.len() == size || k == 0 {
                let row = f.power(part, 1.0);
                sum.iter_mut().zip(&row).for_each(|(s, v)| *s += v);
                held += 1;
            }
            if held == 4 || (k + 1 == count && low[0].is_empty() && held > 0) {
                spread(&sum, 1, &mut wide);
                let silent = sum.iter().sum::<f32>() / (bins as f32) < 1e-12;
                for (q, v) in low.iter_mut().zip(&wide).filter(|_| !silent) {
                    let v = Level(v / held as f32);
                    if q.len() < keep {
                        q.push(v);
                    } else if q.peek().is_some_and(|top| v.0 < top.0) {
                        q.pop();
                        q.push(v);
                    }
                }
                sum.fill(0.0);
                held = 0;
            }
            if !go_on(hop) {
                break;
            }
        }
        // So few of such averages of plain noise lie this far under it.
        let mut pow: Vec<f32> = low.iter().map(|q| q.peek().map_or(0.0, |v| v.0 * 2.26)).collect();
        let mut tmp = vec![0.0; bins];
        even_out(&mut pow, &mut tmp, 4.0, 12, 4);
        Profile::of(&pow, rate)
    }

    /// From a frame's average power per bin.
    fn of(pow: &[f32], rate: u32) -> Profile {
        // Evened out, so that a short stretch is not taken at its word at
        // every bin; but a hum's lines keep their height.
        let mut even = vec![0.0; pow.len()];
        spread(pow, 2, &mut even);
        let scale = 1.0 / per_density(2 * (pow.len() - 1), rate);
        Profile {
            density: pow
                .iter()
                .zip(&even)
                .map(|(p, e)| if *p > 2.5 * e { *p } else { *e } * scale)
                .collect(),
            rate,
        }
    }

    /// The power per bin in frames of `size` at `rate`.
    fn bins(&self, size: usize, rate: u32, out: &mut [f32]) {
        let scale = per_density(size, rate);
        let n = self.density.len();
        for (b, o) in out.iter_mut().enumerate() {
            let hz = b as f32 * rate as f32 / size as f32;
            let x = hz * 2.0 * (n.max(1) - 1) as f32 / self.rate.max(1) as f32;
            let i = x as usize;
            let t = x - i as f32;
            // (Past what it was learned at: nothing known.)
            let at = |i: usize| self.density.get(i).copied().unwrap_or(0.0);
            *o = if i < n { at(i) + (at((i + 1).min(n - 1)) - at(i)) * t } else { 0.0 } * scale;
        }
    }
}

/// A bin's power for a noise of one unit of power per Hz.
fn per_density(size: usize, rate: u32) -> f32 {
    // (The window squared sums to half the frame.)
    rate as f32 * size as f32 * 0.5
}

/// A level, ordered as `f32::total_cmp` does.
#[derive(PartialEq)]
struct Level(f32);
impl Eq for Level {}
impl PartialOrd for Level {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Level {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}

/// The frame size at `rate`: about 90 ms.
pub fn size_for(rate: u32) -> usize {
    match rate {
        0..=24_000 => 2048,
        24_001..=64_000 => 4096,
        64_001..=128_000 => 8192,
        _ => 16_384,
    }
}

/// The square root of a Hann window (used going in and coming out).
fn window(size: usize) -> Vec<f32> {
    (0..size)
        .map(|i| (std::f32::consts::PI * i as f32 / size as f32).sin())
        .collect()
}

/// `a` averaged over `r` bins either side.
fn spread(a: &[f32], r: usize, out: &mut [f32]) {
    let n = a.len();
    if r == 0 {
        out.copy_from_slice(a);
        return;
    }
    let w = 2 * r + 1;
    let edge = |b: usize| {
        let (lo, hi) = (b.saturating_sub(r), (b + r + 1).min(n));
        a[lo..hi].iter().sum::<f32>() / (hi - lo) as f32
    };
    if n < w {
        (0..n).for_each(|b| out[b] = edge(b));
        return;
    }
    let k = 1.0 / w as f32;
    for (o, v) in out[r..n - r].iter_mut().zip(a.windows(w)) {
        *o = v.iter().sum::<f32>() * k;
    }
    for b in (0..r).chain(n - r..n) {
        out[b] = edge(b);
    }
}

struct Frames {
    size: usize,
    fwd: Arc<dyn RealToComplex<f32>>,
    win: Vec<f32>,
    buf: Vec<f32>,
    spec: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Frames {
    fn new(size: usize) -> Frames {
        let fwd = RealFftPlanner::new().plan_fft_forward(size);
        Frames {
            size,
            win: window(size),
            buf: vec![0.0; size],
            spec: fwd.make_output_vec(),
            scratch: fwd.make_scratch_vec(),
            fwd,
        }
    }

    /// The power per bin of up to a frame of sound.
    fn power(&mut self, part: &[f32], gain: f32) -> Vec<f32> {
        self.buf.fill(0.0);
        for ((b, v), w) in self.buf.iter_mut().zip(part).zip(&self.win) {
            *b = if v.is_finite() { v * w } else { 0.0 };
        }
        let _ = self.fwd.process_with_scratch(&mut self.buf, &mut self.spec, &mut self.scratch);
        self.spec.iter().map(|v| v.norm_sqr() * gain).collect()
    }
}

/// The points of the reduction curve, and the frequencies they begin at.
pub const CURVE: usize = 8;
pub const CURVE_HZ: [f32; CURVE] = [60.0, 150.0, 400.0, 1000.0, 2500.0, 5000.0, 9000.0, 15_000.0];

/// A reduction curve with its points at `at` (rising), at `hz`: straight
/// between its points in pitch.
pub fn curve_at(at: &[f32; CURVE], curve: &[f32; CURVE], hz: f32) -> f32 {
    let k = at.iter().position(|f| hz < *f).unwrap_or(CURVE);
    if k == 0 || k == CURVE {
        return curve[k.min(CURVE - 1)];
    }
    let t = (hz / at[k - 1]).ln() / (at[k] / at[k - 1]).ln();
    curve[k - 1] + (curve[k] - curve[k - 1]) * t
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// How far noise is turned down.
    pub reduction_db: f32,
    /// How far over the learned noise still counts as noise.
    pub threshold_db: f32,
    /// The same two for the noise's own tones: the lines of a hum, a
    /// whine, a fan's whistle, which stand out of the noise around them.
    pub tonal_reduction_db: f32,
    pub tonal_threshold_db: f32,
    /// 0 to 1: how much evidence it takes to let something through. More
    /// leaves steadier noise behind, less keeps more faint detail.
    pub smoothing: f32,
    /// Everything under this is left alone, and everything over `below_hz`
    /// (0: no upper end).
    pub above_hz: f32,
    pub below_hz: f32,
    /// How long the gain takes to fall 20 dB once a sound has ended.
    pub release_ms: f32,
    /// 0 to 1: how gradually it goes from noise to sound (0.5: as
    /// measured to be best).
    pub knee: f32,
    /// 0 to 1: how far the noise left behind is evened out to white.
    pub whitening: f32,
    /// More or less reduction (dB) at each of `curve_hz` (rising).
    pub curve: [f32; CURVE],
    pub curve_hz: [f32; CURVE],
    /// How many seconds back the noise is looked for, while no profile
    /// is set.
    pub learn_s: f32,
    /// Follows the noise quickly, band by band, from the profile set (or
    /// from nothing), instead of over `learn_s`.
    pub track: bool,
    /// A third look at every level: steadier noise left behind and more of
    /// it gone, for a little more work.
    pub fine: bool,
    /// Puts out what is taken away instead of what is left.
    pub removed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            reduction_db: 12.0,
            threshold_db: 0.0,
            tonal_reduction_db: 12.0,
            tonal_threshold_db: 0.0,
            smoothing: 0.5,
            above_hz: 0.0,
            below_hz: 0.0,
            release_ms: 0.0,
            knee: 0.5,
            whitening: 0.0,
            curve: [0.0; CURVE],
            curve_hz: CURVE_HZ,
            learn_s: 10.0,
            track: false,
            fine: false,
            removed: false,
        }
    }
}

/// What one frame keeps while the ones after it come in.
struct Row {
    spec: Vec<Complex32>,
    /// Power over the noise, and its average over 3 and 9 bins.
    over: Vec<f32>,
    over3: Vec<f32>,
    over9: Vec<f32>,
    /// How sure it is that something is there, then averaged.
    sure: Vec<f32>,
    sure5: Vec<f32>,
    firm3: Vec<f32>,
    /// The first look's own power, and over 3 bins; the second's.
    look: Vec<f32>,
    look3: Vec<f32>,
    again: Vec<f32>,
}

pub struct Denoiser {
    rate: u32,
    size: usize,
    hop: usize,
    set: Settings,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    win: Vec<f32>,
    inp: Vec<f32>,
    acc: Vec<f32>,
    frame: Vec<f32>,
    out: Vec<Complex32>,
    scratch: Vec<Complex32>,
    rows: Vec<Row>,
    tmp: Vec<f32>,
    tmp2: Vec<f32>,
    /// Samples since the last frame, and frames so far.
    count: usize,
    at: usize,
    learned: bool,
    /// The noise's power per bin.
    noise: Vec<f32>,
    /// As it was a frame ago.
    held: Vec<f32>,
    /// Following the noise: the level now, and its lowest in each of the
    /// last few stretches.
    now: Vec<f32>,
    lows: Vec<Vec<f32>>,
    sub: usize,
    sub_frames: usize,
    seen: usize,
    /// Following it quickly, when asked to.
    drift: Drift,
    /// What the settings and the noise come to per bin: what the noise is
    /// multiplied by to be compared, and the gain (ln) of pure noise.
    scale: Vec<f32>,
    floor: Vec<f32>,
    /// Worked out again when the noise or the settings change.
    stale: bool,
    /// The gain (ln) of the last frame.
    last: Vec<f32>,
    /// How many frames the third look has been at work.
    fine: usize,
    /// How alike the two channels' noise is, when they run as a pair.
    alike: f32,
    /// The last frame put out: power per bin, before and after.
    before: Vec<f32>,
    after: Vec<f32>,
}

impl Denoiser {
    pub fn new(rate: u32, set: Settings) -> Denoiser {
        Denoiser::sized(rate, size_for(rate.max(1)), set)
    }

    /// With frames of `size` samples (a power of two). Longer ones tell
    /// notes apart better, shorter ones keep attacks crisper.
    pub fn sized(rate: u32, size: usize, set: Settings) -> Denoiser {
        let rate = rate.max(1);
        let bins = size / 2 + 1;
        let mut plan = RealFftPlanner::<f32>::new();
        let (fwd, inv) = (plan.plan_fft_forward(size), plan.plan_fft_inverse(size));
        let zero = || vec![0.0f32; bins];
        let scratch = fwd.get_scratch_len().max(inv.get_scratch_len());
        Denoiser {
            rate,
            size,
            hop: size / 4,
            set,
            fwd,
            inv,
            win: window(size),
            inp: vec![0.0; size],
            acc: vec![0.0; size],
            frame: vec![0.0; size],
            out: vec![Complex32::default(); bins],
            scratch: vec![Complex32::default(); scratch],
            rows: (0..RING)
                .map(|_| Row {
                    spec: vec![Complex32::default(); bins],
                    over: zero(),
                    over3: zero(),
                    over9: zero(),
                    sure: zero(),
                    sure5: zero(),
                    firm3: zero(),
                    look: zero(),
                    look3: zero(),
                    again: zero(),
                })
                .collect(),
            tmp: zero(),
            tmp2: zero(),
            count: 0,
            at: 0,
            learned: false,
            noise: zero(),
            held: zero(),
            now: zero(),
            lows: vec![vec![f32::MAX; bins]; SUBS + 1],
            sub: 0,
            sub_frames: 0,
            seen: 0,
            drift: Drift::new(rate, size),
            scale: zero(),
            floor: zero(),
            stale: true,
            last: zero(),
            fine: 0,
            alike: 1.0,
            before: zero(),
            after: zero(),
        }
    }

    pub fn set(&mut self, set: Settings) {
        self.stale |= self.set != set;
        if self.set.track != set.track {
            // From where it was learned, either way.
            self.drift.again();
            if self.learned {
                self.noise.copy_from_slice(&self.drift.base);
            }
        }
        self.set = set;
    }

    /// Takes the noise from `p`, or follows it as it plays. (Allocates
    /// nothing.)
    pub fn set_profile(&mut self, p: Option<&Profile>) {
        self.learned = p.is_some_and(|p| !p.density.is_empty());
        if let Some(p) = p.filter(|_| self.learned) {
            p.bins(self.size, self.rate, &mut self.noise);
        }
        self.drift.start(if self.learned { Some(&self.noise) } else { None });
        self.stale = true;
    }

    pub fn latency(&self) -> usize {
        self.size + AHEAD * self.hop
    }

    /// Forgets the sound so far, but not what it learned of the noise.
    pub fn reset(&mut self) {
        self.inp.fill(0.0);
        self.acc.fill(0.0);
        for r in &mut self.rows {
            r.spec.fill(Complex32::default());
            for v in [&mut r.over, &mut r.over3, &mut r.over9, &mut r.sure, &mut r.sure5, &mut r.firm3, &mut r.look, &mut r.look3, &mut r.again] {
                v.fill(0.0);
            }
        }
        self.last.fill(0.0);
        self.count = 0;
    }

    /// The power per bin of the sound last put out, before and after, and
    /// (after: what is left, even while `removed` puts out the rest), and
    /// of the noise; and what a full-scale sine measures in them.
    pub fn spectra(&self) -> (&[f32], &[f32], &[f32], f32) {
        let full = self.size as f32 / std::f32::consts::PI;
        (&self.before, &self.after, &self.noise, full * full)
    }

    /// One sample in, one (from [`Self::latency`] samples ago) out. True
    /// when a frame was worked on.
    #[inline]
    pub fn tick(&mut self, v: &mut f32) -> bool {
        if !self.feed(v) {
            return false;
        }
        self.listen();
        self.judge(None);
        self.put_out();
        true
    }

    /// Two channels of one recording, `a` and `b`, judged together: what
    /// is heard in both stands out of two noises sooner than out of one.
    /// (Both made alike and always ticked together.)
    #[inline]
    pub fn tick_pair(a: &mut Denoiser, b: &mut Denoiser, l: &mut f32, r: &mut f32) -> bool {
        let worked = a.feed(l);
        if b.feed(r) != worked || !worked {
            return false;
        }
        a.listen();
        b.listen();
        a.compare(b);
        b.alike = a.alike;
        a.judge(Some(b));
        b.judge(Some(a));
        a.put_out();
        b.put_out();
        true
    }

    /// Takes one sample and gives one. True when a frame is full.
    #[inline]
    fn feed(&mut self, v: &mut f32) -> bool {
        let x = if v.is_finite() { *v } else { 0.0 };
        self.inp[self.size - self.hop + self.count] = x;
        *v = self.acc[self.count];
        self.count += 1;
        if self.count < self.hop {
            return false;
        }
        self.count = 0;
        self.acc.copy_within(self.hop.., 0);
        let end = self.size - self.hop;
        self.acc[end..].fill(0.0);
        true
    }

    /// How alike the noise of the two channels is (a mono recording's is
    /// one and the same, and proves nothing twice).
    fn compare(&mut self, other: &Denoiser) {
        let t = self.at % RING;
        let (x, y) = (&self.rows[t], &other.rows[t]);
        let (mut cross, mut px, mut py) = (Complex32::default(), 1e-20f32, 1e-20f32);
        for b in 0..x.spec.len() {
            if x.over3[b] < 3.0 && y.over3[b] < 3.0 && self.noise[b] > 0.0 && other.noise[b] > 0.0 {
                // (Each bin counts the same, however loud its noise.)
                let k = 1.0 / (self.noise[b] * other.noise[b]).sqrt().max(1e-16);
                cross += x.spec[b] * y.spec[b].conj() * k;
                px += x.over[b];
                py += y.over[b];
            }
        }
        if px > 20.0 && py > 20.0 {
            let c = (cross.norm_sqr() / (px * py)).min(1.0);
            self.alike += (c - self.alike) * 0.05;
        }
    }

    /// The settings and the noise, worked out per bin.
    fn prepare(&mut self) {
        const DB: f32 = std::f32::consts::LN_10 / 20.0;
        let bins = self.noise.len();
        let s = self.set;
        spread(&self.noise, 1, &mut self.tmp);
        let hz = |b: usize| b as f32 * self.rate as f32 / self.size as f32;
        // The noise's level where it matters, for the whitening.
        let (lo, hi) = ((200.0 / hz(1)) as usize, ((10_000.0 / hz(1)) as usize).min(bins - 1));
        let level = |v: f32| 10.0 * v.max(1e-20).log10();
        let mean = if s.whitening > 0.0 && hi > lo {
            self.tmp[lo..hi].iter().map(|v| level(*v)).sum::<f32>() / (hi - lo) as f32
        } else {
            0.0
        };
        for b in 0..bins {
            // A tone in the noise stands over both its sides. (Rumble
            // and hiss slope, and stand over one.)
            let low = |r: std::ops::Range<usize>| self.tmp[r].iter().fold(f32::MAX, |m, v| m.min(*v));
            let left = if b >= 3 { low(b.saturating_sub(12)..b - 2) } else { f32::MAX };
            let right = if b + 3 < bins { low(b + 3..(b + 13).min(bins)) } else { f32::MAX };
            let base = if left == f32::MAX { right } else if right == f32::MAX { left } else { left.max(right) };
            let over = self.tmp[b] / base.max(1e-20);
            let tone = ((over - 3.0) / 3.0).clamp(0.0, 1.0);
            let mix = |plain: f32, tonal: f32| plain + (tonal - plain) * tone;
            let mut cut = mix(s.reduction_db.abs(), s.tonal_reduction_db.abs()) + curve_at(&s.curve_hz, &s.curve, hz(b));
            if s.whitening > 0.0 {
                cut += (s.whitening * (level(self.tmp[b]) - mean)).clamp(-24.0, 24.0);
            }
            self.floor[b] = -cut.clamp(0.0, 80.0) * DB;
            self.scale[b] = 10f32.powf(mix(s.threshold_db, s.tonal_threshold_db) / 10.0);
        }
        self.stale = false;
    }

    /// The noise as the lowest level of the last few seconds.
    fn follow(&mut self) {
        let bins = self.now.len();
        let spec = &self.rows[self.at % RING].spec;
        for (p, s) in self.tmp2.iter_mut().zip(spec) {
            *p = s.norm_sqr();
        }
        // Digital silence teaches nothing about the noise, nor does a
        // frame it reaches into.
        let empty = self.inp.iter().filter(|v| **v == 0.0).count();
        if empty > self.size / 16 || self.tmp2.iter().sum::<f32>() / bins as f32 <= 1e-12 {
            return;
        }
        spread(&self.tmp2, 2, &mut self.tmp);
        let first = self.seen == 0;
        for (n, p) in self.now.iter_mut().zip(&self.tmp) {
            *n = if first { *p } else { p + (*n - p) * 0.75 };
            if *n < 1e-20 {
                *n = 0.0;
            }
        }
        self.seen = (self.seen + 1).min(1 << 20);
        let per_s = self.rate as f32 / self.hop as f32;
        let sub_len = ((self.set.learn_s * per_s / SUBS as f32).ceil() as usize).max(1);
        self.sub_frames += 1;
        if self.sub_frames > sub_len {
            self.sub_frames = 1;
            self.sub = (self.sub + 1) % self.lows.len();
            self.lows[self.sub].fill(f32::MAX);
        }
        for (l, n) in self.lows[self.sub].iter_mut().zip(&self.now) {
            *l = l.min(*n);
        }
        self.noise.copy_from_slice(&self.lows[0]);
        for low in &self.lows[1..] {
            for (n, l) in self.noise.iter_mut().zip(low) {
                *n = n.min(*l);
            }
        }
        // The longer the look back, the further the lowest lies under
        // the average (measured on plain noise).
        let frames = self.seen.min(sub_len * SUBS + self.sub_frames) as f32;
        let lift = 1.0 + LIFT * frames.ln();
        self.noise.iter_mut().for_each(|n| *n *= lift);
        // Noise lies evenly over neighbouring frequencies. What stands out
        // from the quietest beside it is a held note, however long it is
        // held, and not noise.
        even_out(&mut self.noise, &mut self.tmp, 2.0, 25, 0);
        // And it changes slowly: the level falls at once but rises gently.
        // (From near silence, as between edits, it may jump.)
        let up = 10f32.powf(RISE / 10.0 / per_s);
        let still = 6e-10 * self.size as f32 * 0.5;
        for (n, h) in self.noise.iter_mut().zip(&mut self.held) {
            if *h > still {
                *n = n.min(*h * up);
            }
            *h = *n;
        }
    }

    /// The new frame: its power over the noise.
    fn listen(&mut self) {
        let bins = self.now.len();
        let t = self.at;
        for ((f, x), w) in self.frame.iter_mut().zip(&self.inp).zip(&self.win) {
            *f = x * w;
        }
        let _ = self
            .fwd
            .process_with_scratch(&mut self.frame, &mut self.rows[t % RING].spec, &mut self.scratch);
        if self.set.track {
            let silent = self.inp.iter().filter(|v| **v == 0.0).count() > self.size / 16;
            if !silent {
                self.drift.follow(&self.inp, &mut self.noise);
            }
            self.stale |= t.is_multiple_of(8);
        } else if !self.learned {
            self.follow();
            self.stale = true;
        }
        if self.stale {
            self.prepare();
        }
        let r = &mut self.rows[t % RING];
        for b in 0..bins {
            // (Nothing known of the noise: nothing is taken.)
            r.over[b] = (r.spec[b].norm_sqr() / (self.noise[b] * self.scale[b]).max(1e-16)).min(MOST);
        }
        spread(&r.over, 1, &mut r.over3);
        spread(&r.over, 4, &mut r.over9);
    }

    /// What is sound and what is noise, [`AHEAD`] frames back, by what
    /// this channel holds and, in a pair, by both together.
    fn judge(&mut self, other: Option<&Denoiser>) {
        let bins = self.now.len();
        let t = self.at;
        let at = move |back: usize| (t + 2 * RING - back) % RING;
        // How sure it is, two frames back.
        let c = 2.5 + 5.0 * self.set.smoothing.clamp(0.0, 1.0);
        {
            let [r0, r1, r2, r3, r4] = [at(4), at(3), at(2), at(1), at(0)];
            let (sure, look) = (&mut self.tmp, &mut self.tmp2);
            let k = &self.rows;
            // How far over the noise, held, struck and spread out, each
            // against how much such an average of noise sways.
            let stands = |k: &[Row], b: usize| {
                let (x1, x2, x3) = (k[r1].over3[b], k[r2].over3[b], k[r3].over3[b]);
                let mid = x1 + x2 + x3;
                let long = (k[r0].over3[b] + mid + k[r4].over3[b]) / 5.0 - 1.0;
                let wide = (k[r1].over9[b] + k[r2].over9[b] + k[r3].over9[b]) / 3.0 - 1.0;
                (long, [long * 2.739, (mid / 3.0 - 1.0) * 2.121, wide * 3.674, (k[r2].over9[b] - 1.0) * 2.121])
            };
            let steep = 1.5 * 16f32.powf(0.5 - self.set.knee.clamp(0.0, 1.0));
            // An average of two unlike noises sways less.
            let both = 0.5 / (0.5 * (1.0 + self.alike)).sqrt();
            for b in 0..bins {
                let (long, own) = stands(k, b);
                let mut z = own.iter().fold(f32::MIN, |m, v| m.max(*v));
                if let Some(o) = other {
                    let (_, theirs) = stands(&o.rows, b);
                    z = own.iter().zip(&theirs).fold(z, |m, (x, y)| m.max((x + y) * both));
                }
                sure[b] = 1.0 / (1.0 + (-(z - c).clamp(-20.0, 20.0) * steep).exp());
                let f = long.max(0.0);
                let g = f / (1.0 + f);
                look[b] = g * g * k[r2].over[b];
            }
            let r = &mut self.rows[r2];
            r.sure.copy_from_slice(sure);
            spread(sure, 2, &mut r.sure5);
            r.look.copy_from_slice(look);
            spread(look, 1, &mut r.look3);
        }
        // A cell alone in being sure is a speck of noise.
        {
            let d = at(4);
            for b in 0..bins {
                let near = [6, 5, 4, 3, 2].iter().map(|j| self.rows[at(*j)].sure5[b]).sum::<f32>() / 5.0;
                self.tmp[b] = self.rows[d].sure[b] * (near * 2.0).min(1.0);
            }
            spread(&self.tmp, 1, &mut self.rows[d].firm3);
        }
    }

    /// The gain, [`AHEAD`] frames back, and the sound through it.
    fn put_out(&mut self) {
        let bins = self.now.len();
        let t = self.at;
        let at = move |back: usize| (t + 2 * RING - back) % RING;
        let bin = |hz: f32| (hz * self.size as f32 / self.rate as f32) as usize;
        let from = bin(self.set.above_hz);
        let to = if self.set.below_hz > 0.0 { bin(self.set.below_hz) } else { bins };
        // (ln of the gain, a frame.)
        let fall = if self.set.release_ms > 0.0 {
            std::f32::consts::LN_10 * self.hop as f32 * 1000.0 / (self.set.release_ms * self.rate as f32)
        } else {
            f32::MAX
        };
        let d = at(AHEAD);
        // The third look needs the second's around it.
        self.fine = if self.set.fine { (self.fine + 1).min(3) } else { 0 };
        let fine = self.fine == 3;
        if self.set.fine {
            let k = &self.rows;
            for b in 0..bins {
                let xi = [6, 5, 4, 3, 2].iter().map(|j| k[at(*j)].look[b]).sum::<f32>() / 5.0;
                let g = xi / (1.0 + xi);
                self.tmp[b] = g * g * k[at(4)].over[b];
            }
            self.rows[at(4)].again.copy_from_slice(&self.tmp);
        }
        for b in 0..bins {
            let k = &self.rows;
            let s = k[d].spec[b];
            let g = if b < from || b > to {
                1.0
            } else {
                let p = (k[at(6)].firm3[b] + k[d].firm3[b] + k[at(4)].firm3[b]) / 3.0;
                let xi = if fine {
                    let (lo, hi) = (b.saturating_sub(1), (b + 1).min(bins - 1));
                    let near = &k[d].again;
                    (k[at(6)].again[b] + near[b] + k[at(4)].again[b] + (near[lo] + near[hi]) * 0.5) / 4.0
                } else {
                    [7, 6, 5, 4, 3].iter().map(|j| k[at(*j)].look3[b]).sum::<f32>() / 5.0
                };
                let floor = self.floor[b];
                let g = (xi / (1.0 + xi)).max(1e-9).ln().max(floor);
                let g = (g * p + floor * (1.0 - p)).max(self.last[b] - fall);
                self.last[b] = g;
                g.exp()
            };
            let y = s * if self.set.removed { 1.0 - g } else { g };
            self.before[b] = s.norm_sqr();
            // (What is left, also while only what is taken is heard.)
            self.after[b] = (s * g).norm_sqr();
            self.out[b] = y;
        }
        self.out[0].im = 0.0;
        self.out[bins - 1].im = 0.0;
        let _ = self
            .inv
            .process_with_scratch(&mut self.out, &mut self.frame, &mut self.scratch);
        let norm = 1.0 / (self.size as f32 * 2.0);
        for ((a, f), w) in self.acc.iter_mut().zip(&self.frame).zip(&self.win) {
            *a += f * w * norm;
        }
        self.at = (self.at + 1) % (RING * 1024);
        self.inp.copy_within(self.hop.., 0);
    }
}

/// Follows a noise that changes: for each band, how far it has moved (dB)
/// from where it started. Each bin's power against the starting noise goes
/// into the band's histogram, which forgets within about a second. However
/// much sound there is, the cells between its notes and words hold only
/// noise, and they lie lowest: the level a small share of the histogram
/// lies under says where the noise is now. (The lowest level over time
/// alone has to wait for a pause, and lags a rising noise by all the time
/// it looks back.)
struct Drift {
    frames: Frames,
    bands: Vec<Band>,
    /// Where the noise started (power per bin).
    base: Vec<f32>,
    known: bool,
    /// The power, averaged over neighbours, then over a moment.
    wide: Vec<f32>,
    even: Vec<f32>,
    seen: usize,
    per_s: f32,
    /// The bands between the cliffs (see [`CLIFF`]).
    within: std::ops::Range<usize>,
}

struct Band {
    from: usize,
    to: usize,
    mid: f32,
    /// A dB a step; how much it holds, and the sum of what went in.
    hist: [f32; STEPS],
    full: f32,
    sum: f32,
    /// Where the noise seems to be (dB from the start), how much that is
    /// worth, and where it is taken to be.
    aim: f32,
    trust: f32,
    moved: f32,
}

/// The histogram's length (dB), and the step that stands for no change.
const STEPS: usize = 256;
const ZERO: f32 = 128.0;
/// How long the histogram remembers (s).
const MEMORY: f32 = 0.4;
/// The share of it that is surely noise, and how far under the noise's
/// average that lies (measured on plain noise, dB).
const SHARE: f32 = 0.05;
const UNDER: f32 = 3.5;
/// How much steeper than where it started the noise may become (dB an
/// octave).
const STEEP: f32 = 3.0;
/// Between two bands side by side, a fall no noise has by itself (dB): past
/// it a filter has emptied the recording (above an MP3's 16 kHz, or a CD's
/// 22 kHz in a file at a higher rate), and it says nothing of the noise.
const CLIFF: f32 = 15.0;
/// How fast the noise followed may rise and fall (dB a second).
const CLIMB: f32 = 8.0;
const DROP: f32 = 30.0;

impl Drift {
    fn new(rate: u32, size: usize) -> Drift {
        let bins = size / 2 + 1;
        let hz = rate as f32 / size as f32;
        let (mut bands, mut at) = (Vec::new(), 1);
        while at < bins {
            // A third of an octave, or as many bins as tell it apart.
            let to = ((at as f32 * 1.26) as usize).max(at + (150.0 / hz) as usize).max(at + 8);
            let to = if to + 8 >= bins { bins } else { to };
            bands.push(Band {
                from: at,
                to,
                mid: (at + to) as f32 * 0.5,
                hist: [0.0; STEPS],
                full: 0.0,
                sum: 0.0,
                aim: 0.0,
                trust: 0.0,
                moved: 0.0,
            });
            at = to;
        }
        let mut frames = Frames::new(size);
        // (A whole Hann window, not its root: loud notes spill less into
        // the gaps between them.)
        let gain = (4.0f32 / 3.0).sqrt();
        frames.win.iter_mut().for_each(|w| *w *= *w * gain);
        let mut d = Drift {
            frames,
            bands,
            base: vec![0.0; bins],
            known: false,
            wide: vec![0.0; bins],
            even: vec![0.0; bins],
            seen: 0,
            per_s: rate as f32 / (size / 4) as f32,
            within: 0..usize::MAX,
        };
        d.start(None);
        d
    }

    /// Begins at `noise`, or not knowing anything.
    fn start(&mut self, noise: Option<&[f32]>) {
        self.known = noise.is_some();
        // (Nothing known: as if it were white, and very quiet.)
        let quiet = self.base.len() as f32 * 1e-9;
        match noise {
            Some(n) => self.base.copy_from_slice(n),
            None => self.base.fill(quiet),
        }
        self.again();
    }

    fn again(&mut self) {
        for b in &mut self.bands {
            b.hist.fill(0.0);
            (b.full, b.sum, b.aim, b.trust, b.moved) = (0.0, 0.0, 0.0, 0.0, 0.0);
        }
        self.seen = 0;
    }

    /// Hears a frame, and writes the noise as it is now.
    fn follow(&mut self, inp: &[f32], noise: &mut [f32]) {
        let f = &mut self.frames;
        f.buf.iter_mut().zip(inp).zip(&f.win).for_each(|((b, x), w)| *b = x * w);
        let _ = f.fwd.process_with_scratch(&mut f.buf, &mut f.spec, &mut f.scratch);
        // (`noise` holds the power for a moment.)
        noise.iter_mut().zip(&f.spec).for_each(|(p, s)| *p = s.norm_sqr());
        spread(noise, 1, &mut self.wide);
        // Digital silence teaches nothing about the noise.
        if noise.iter().sum::<f32>() / noise.len() as f32 > 1e-12 {
            self.take();
        }
        let n = self.bands.len();
        let mut k = 0;
        for (b, o) in noise.iter_mut().enumerate() {
            while k + 2 < n && b as f32 > self.bands[k + 1].mid {
                k += 1;
            }
            let (x, y) = (&self.bands[k], &self.bands[(k + 1).min(n - 1)]);
            let mut t = ((b as f32 - x.mid) / (y.mid - x.mid).max(1.0)).clamp(0.0, 1.0);
            // (Nothing runs across a cliff.)
            if self.within.contains(&k) != self.within.contains(&(k + 1)) {
                t = if b < x.to { 0.0 } else { 1.0 };
            }
            let moved = x.moved + (y.moved - x.moved) * t;
            *o = self.base[b] * (moved * (std::f32::consts::LN_10 / 10.0)).exp();
        }
    }

    fn take(&mut self) {
        let hold = if self.seen == 0 { 0.0 } else { 0.6 };
        let keep = (-1.0 / (MEMORY * self.per_s)).exp();
        for (e, v) in self.even.iter_mut().zip(&self.wide) {
            *e = v + (*e - v) * hold;
        }
        for b in &mut self.bands {
            b.hist.iter_mut().for_each(|v| *v = if *v > 1e-6 { *v * keep } else { 0.0 });
            b.full *= keep;
            b.sum *= keep;
            for (e, n) in self.even[b.from..b.to].iter().zip(&self.base[b.from..b.to]) {
                if *n > 1e-16 {
                    let over = (e / n).max(1e-12);
                    let at = 10.0 * over.log10() + ZERO;
                    b.hist[at.clamp(0.0, STEPS as f32 - 1.0) as usize] += 1.0;
                    b.full += 1.0;
                    b.sum += over;
                }
            }
            if b.full <= 1e-3 {
                b.trust = 0.0;
                continue;
            }
            let want = b.full * SHARE;
            let (mut under, mut at) = (0.0, ZERO);
            for (i, v) in b.hist.iter().enumerate() {
                if under + v >= want && *v > 0.0 {
                    at = i as f32 + (want - under) / v;
                    break;
                }
                under += v;
            }
            b.aim = at - ZERO + UNDER;
            // A band with loud sound in it may not show its noise at all.
            let loud = 10.0 * (b.sum / b.full).log10() - b.aim;
            b.trust = (-((loud - 2.0).max(0.0) / 8.0).powi(2)).exp().max(1e-4);
        }
        // So each goes by those beside it too, by their worth, and never
        // stands much over any: sound can only make the noise seem louder.
        let (up, down) = (CLIMB / self.per_s, DROP / self.per_s);
        // (From the middle out, to the first cliff on either side.)
        let level = |k: usize| self.bands[k].aim;
        let n = self.bands.len();
        let heard = |k: usize| self.bands[k].trust > 0.0;
        let mid = (0..n).filter(|k| heard(*k)).max_by(|a, b| level(*a).total_cmp(&level(*b))).unwrap_or(0);
        let top = (mid + 1..n).find(|k| heard(*k) && level(*k) < level(k - 1) - CLIFF).unwrap_or(n);
        let low = (0..mid).rev().find(|k| heard(*k) && level(*k) < level(k + 1) - CLIFF).map_or(0, |k| k + 1);
        self.within = low..top;
        for k in 0..self.bands.len() {
            let own = &self.bands[k];
            let (mut sum, mut all, mut most) = (0.03 * own.moved, 0.03, f32::MAX);
            // (Past a cliff each goes by itself.)
            let near = if k < low { 0..low } else if k >= top { top..n } else { low..top };
            for (j, b) in self.bands.iter().enumerate().filter(|(j, b)| b.trust > 0.0 && near.contains(j)) {
                let w = b.trust * NEAR[j.abs_diff(k).min(NEAR.len() - 1)];
                sum += w * b.aim;
                all += w;
                most = most.min(b.aim + 1.0 + STEEP * (b.mid / own.mid).log2().abs());
            }
            let to = (sum / all).min(most);
            let b = &mut self.bands[k];
            b.moved = if !self.known && self.seen < 10 { to } else { to.clamp(b.moved - down, b.moved + up) };
        }
        self.seen += 1;
    }
}

/// What a band counts for so many bands away.
const NEAR: [f32; 8] = [1.0, 0.35, 0.1225, 0.043, 0.015, 0.005, 0.002, 0.0005];

/// How fast the lowest level sinks under the average with the look back.
const LIFT: f32 = 0.2;
/// How fast the noise followed may rise (dB a second).
const RISE: f32 = 1.0;

/// Brings bins over `most` times the quietest within `reach` groups of
/// four down to that. Rumble climbs steeply towards the lows and is
/// let, up to `slope` times 3 dB an octave.
fn even_out(noise: &mut [f32], tmp: &mut [f32], most: f32, reach: usize, slope: i32) {
    let n = noise.len().div_ceil(4);
    for (t, c) in tmp.iter_mut().zip(noise.chunks(4)) {
        *t = c.iter().sum::<f32>() / c.len() as f32;
    }
    for (j, c) in noise.chunks_mut(4).enumerate() {
        let (lo, hi) = (j.saturating_sub(reach), (j + reach + 1).min(n));
        let under = tmp[lo..=j].iter().fold(f32::MAX, |m, v| m.min(*v));
        let over = (j + 1..hi).fold(f32::MAX, |m, i| {
            let up = (i as f32 + 0.5) / (j as f32 + 0.5);
            m.min(tmp[i] * up.powi(slope))
        });
        let top = most * under.min(over);
        c.iter_mut().for_each(|v| *v = v.min(top));
    }
}

/// Runs `d` over `data` in place, its delay taken out. `go_on` is told
/// of every stretch done and stops the work with false.
pub fn run(d: &mut Denoiser, data: &mut [f32], mut go_on: impl FnMut(usize) -> bool) {
    let lat = d.latency();
    let n = data.len();
    let mut told = 0;
    for i in 0..n + lat {
        let mut v = data.get(i).copied().unwrap_or(0.0);
        d.tick(&mut v);
        if i >= lat {
            data[i - lat] = v;
        }
        told += 1;
        if told == 16_384 {
            told = 0;
            if i < n && !go_on(16_384) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rush(n: usize, mut s: u32, amp: f32) -> Vec<f32> {
        // Bell-shaped, as real noise is.
        let mut r = move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as f32 / u32::MAX as f32 - 0.5
        };
        (0..n).map(|_| (r() + r() + r() + r()) * amp * 1.732).collect()
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }

    fn db(a: f32) -> f32 {
        20.0 * a.max(1e-12).log10()
    }

    /// The same level wherever the noise is learned from, at any rate.
    #[test]
    fn every_way_of_learning_agrees_on_plain_noise() {
        for rate in [22_050u32, 44_100, 96_000] {
            let x = rush(rate as usize * 12, 5, 0.01);
            // White noise of this level, per Hz.
            let want = rms(&x).powi(2) / rate as f32 * 1.0;
            let mid = |v: &[f32]| {
                let mut v = v[20..v.len() - 20].to_vec();
                v.sort_by(f32::total_cmp);
                10.0 * (v[v.len() / 2] / want).log10()
            };
            let learned = mid(&Profile::learn(&x, rate).density);
            assert!(learned.abs() < 0.3, "{rate}: learned {learned}");
            let guessed = mid(&Profile::estimate(&x, rate, |_| true).density);
            assert!(guessed.abs() < 0.8, "{rate}: estimated {guessed}");
            for learn_s in [0.5, 2.0, 10.0] {
                let mut d = Denoiser::new(rate, Settings { learn_s, ..Default::default() });
                let mut all = Vec::new();
                for (i, v) in x.iter().enumerate() {
                    if d.tick(&mut v.clone()) && i > x.len() / 2 {
                        all.push(mid(&d.noise) - 10.0 * per_density(d.size, rate).log10());
                    }
                }
                let got = all.iter().sum::<f32>() / all.len() as f32;
                assert!(got.abs() < 0.8, "{rate}: followed over {learn_s} s {got}");
            }
        }
    }

    #[test]
    fn noise_sinks_evenly_and_a_tone_stays() {
        let rate = 44_100;
        let noise = rush(rate * 6, 9, 0.01);
        let p = Profile::learn(&rush(rate, 77, 0.01), rate as u32);
        let set = Settings { reduction_db: 20.0, ..Default::default() };
        let make = || {
            let mut d = Denoiser::new(rate as u32, set);
            d.set_profile(Some(&p));
            d
        };
        let mut y = noise.clone();
        run(&mut make(), &mut y, |_| true);
        let cut = db(rms(&y[20_000..240_000])) - db(rms(&noise[20_000..240_000]));
        assert!((-20.5..-18.5).contains(&cut), "{cut}");
        // What is left is the same noise, only quieter: nothing twitters.
        let left = y[20_000..240_000]
            .iter()
            .zip(&noise[20_000..])
            .map(|(a, b)| a - b * 0.1)
            .collect::<Vec<_>>();
        assert!(db(rms(&left)) < db(rms(&noise)) - 24.0, "{}", db(rms(&left)) - db(rms(&noise)));
        let tone: Vec<f32> = (0..noise.len())
            .map(|i| (i as f32 * 440.0 / rate as f32 * std::f32::consts::TAU).sin() * 0.1)
            .collect();
        let mut y: Vec<f32> = tone.iter().zip(&noise).map(|(a, b)| a + b).collect();
        run(&mut make(), &mut y, |_| true);
        let err: Vec<f32> = y.iter().zip(&tone).map(|(a, b)| a - b).collect();
        assert!(db(rms(&err[20_000..240_000])) < db(rms(&noise)) - 15.0, "{}", db(rms(&err)) - db(rms(&noise)));
    }

    #[test]
    fn what_is_left_and_what_is_taken_add_up() {
        let x: Vec<f32> = rush(60_000, 3, 0.05)
            .iter()
            .enumerate()
            .map(|(i, v)| v * if (i / 9000) % 2 == 0 { 1.0 } else { 0.1 })
            .collect();
        let go = |removed| {
            let mut y = x.clone();
            let mut d = Denoiser::new(44_100, Settings { removed, ..Default::default() });
            run(&mut d, &mut y, |_| true);
            y
        };
        let (a, b) = (go(false), go(true));
        let worst = (0..x.len()).map(|i| (a[i] + b[i] - x[i]).abs()).fold(0.0, f32::max);
        assert!(worst < 1e-5, "{worst}");
    }

    /// Release holds the noise open a while after a sound ends.
    #[test]
    fn release_lets_go_slowly() {
        let rate = 44_100usize;
        let noise = rush(rate * 4, 9, 0.01);
        let p = Profile::learn(&rush(rate, 77, 0.01), rate as u32);
        let x: Vec<f32> = noise
            .iter()
            .enumerate()
            .map(|(i, v)| v * if i < 2 * rate { 20.0 } else { 1.0 })
            .collect();
        let after = |release_ms| {
            let mut y = x.clone();
            let mut d = Denoiser::new(rate as u32, Settings { reduction_db: 30.0, release_ms, ..Default::default() });
            d.set_profile(Some(&p));
            run(&mut d, &mut y, |_| true);
            let at = 2 * rate + rate * 3 / 10;
            db(rms(&y[at..at + rate / 20])) - db(rms(&noise))
        };
        let (quick, slow) = (after(0.0), after(600.0));
        assert!(quick < -25.0, "{quick}");
        assert!((-16.0..-5.0).contains(&slow), "{slow}");
    }

    /// The Output line of the picture is what is left, also while only
    /// what is taken is heard, and also where the curve takes nothing.
    #[test]
    fn the_picture_shows_what_is_left() {
        let rate = 44_100;
        let noise = rush(rate * 2, 9, 0.01);
        let p = Profile::learn(&noise, rate as u32);
        let x: Vec<f32> = noise
            .iter()
            .enumerate()
            .map(|(i, v)| v + (i as f32 * 1000.0 / rate as f32 * std::f32::consts::TAU).sin() * 0.1)
            .collect();
        let mut curve = [0.0; CURVE];
        curve[3] = -13.0;
        let seen = |removed| {
            let mut d = Denoiser::new(rate as u32, Settings { curve, removed, ..Default::default() });
            d.set_profile(Some(&p));
            run(&mut d, &mut x.clone(), |_| true);
            let mut d2 = Denoiser::new(rate as u32, Settings { curve, removed, ..Default::default() });
            d2.set_profile(Some(&p));
            x.iter().for_each(|v| {
                d2.tick(&mut v.clone());
            });
            d2.spectra().1.to_vec()
        };
        let (kept, taken) = (seen(false), seen(true));
        assert_eq!(kept, taken);
        // (1 kHz, where the curve leaves everything.)
        let bin = 1000 * 4096 / rate;
        let most = taken[bin - 2..bin + 3].iter().fold(0.0f32, |m, v| m.max(*v));
        let full = (4096.0 / std::f32::consts::PI).powi(2);
        assert!((db((most / full).sqrt()) + 20.0).abs() < 2.0, "{}", db((most / full).sqrt()));
    }

    /// Following quickly, the noise is found again soon after it rises or
    /// falls, from a profile or from nothing, and a chord held over it
    /// stays.
    #[test]
    fn a_noise_that_changes_is_followed() {
        let rate = 44_100usize;
        let step = |i: usize| if i < 5 * rate { 1.0 } else if i < 10 * rate { 3.0 } else { 0.5 };
        let noise: Vec<f32> = rush(rate * 15, 9, 0.002).iter().enumerate().map(|(i, v)| v * step(i)).collect();
        let p = Profile::learn(&rush(rate, 77, 0.002), rate as u32);
        let chord = |i: usize| {
            let t = i as f32 / rate as f32;
            [220.0, 277.2, 329.6, 440.0].iter().map(|f| (t * f * std::f32::consts::TAU).sin() * 0.05).sum::<f32>()
        };
        for known in [true, false] {
            for sound in [false, true] {
                let clean: Vec<f32> = (0..noise.len()).map(|i| if sound { chord(i) } else { 0.0 }).collect();
                let mut y: Vec<f32> = clean.iter().zip(&noise).map(|(a, b)| a + b).collect();
                let mut d = Denoiser::new(rate as u32, Settings { reduction_db: 20.0, track: true, ..Default::default() });
                d.set_profile(Some(&p).filter(|_| known));
                run(&mut d, &mut y, |_| true);
                for (a, b) in [(2, 5), (8, 10), (12, 15)] {
                    let at = a * rate..b * rate - rate / 2;
                    let err: Vec<f32> = at.clone().map(|i| y[i] - clean[i]).collect();
                    let down = db(rms(&err)) - db(rms(&noise[at]));
                    assert!(down < if sound { -12.0 } else { -17.0 }, "known {known}, sound {sound}, {a} s: {down}");
                }
            }
        }
    }

    /// The third look leaves the noise steadier and a tone as close.
    #[test]
    fn the_higher_quality_is_higher() {
        let rate = 44_100usize;
        let noise = rush(rate * 6, 9, 0.01);
        let p = Profile::learn(&rush(rate, 77, 0.01), rate as u32);
        // Short notes: where the two differ.
        let clean: Vec<f32> = (0..noise.len())
            .map(|i| {
                let t = (i % (rate / 3)) as f32 / rate as f32;
                (1..9).map(|h| (t * 330.0 * h as f32 * std::f32::consts::TAU).sin() * 0.05 / h as f32).sum::<f32>() * (-t * 12.0).exp()
            })
            .collect();
        let err = |fine| {
            let mut y: Vec<f32> = clean.iter().zip(&noise).map(|(a, b)| a + b).collect();
            let mut d = Denoiser::new(rate as u32, Settings { reduction_db: 20.0, fine, ..Default::default() });
            d.set_profile(Some(&p));
            run(&mut d, &mut y, |_| true);
            let e: Vec<f32> = (rate..5 * rate).map(|i| y[i] - clean[i]).collect();
            db(rms(&e))
        };
        let (usual, fine) = (err(false), err(true));
        assert!(fine < usual - 0.03, "{fine} for {usual}");
    }

    /// A chord held far longer than the learn time is not noise.
    #[test]
    fn following_the_noise_keeps_a_held_chord() {
        let rate = 44_100;
        let noise = rush(rate * 12, 9, 0.002);
        let chord: Vec<f32> = (0..noise.len())
            .map(|i| {
                let t = i as f32 / rate as f32;
                if t < 1.5 { return 0.0; }
                [220.0, 277.2, 329.6, 440.0].iter().map(|f| (t * f * std::f32::consts::TAU).sin() * 0.05).sum()
            })
            .collect();
        let mut y: Vec<f32> = chord.iter().zip(&noise).map(|(a, b)| a + b).collect();
        let mut d = Denoiser::new(rate as u32, Settings { learn_s: 2.0, ..Default::default() });
        run(&mut d, &mut y, |_| true);
        let late = 9 * rate..11 * rate;
        let (got, want) = (db(rms(&y[late.clone()])), db(rms(&chord[late])));
        assert!((got - want).abs() < 0.3, "{got} for {want}");
    }
}

#[cfg(test)]
mod cliff_tests {
    use super::*;

    /// A recording a filter emptied above some frequency (a CD at twice the
    /// rate, an MP3): the noise below is followed as ever.
    #[test]
    fn an_empty_top_does_not_hide_the_noise() {
        let rate = 88_200;
        let mut seed = 7u32;
        let mut rng = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32) * 2.0 - 1.0
        };
        // Noise, steeply filtered at 16 kHz (a long windowed sinc).
        let n = 255;
        let fc = 16_000.0 / rate as f32;
        let taps: Vec<f32> = (0..n)
            .map(|i| {
                let x = i as f32 - (n / 2) as f32;
                let s = if x == 0.0 { 2.0 * fc } else { (std::f32::consts::TAU * fc * x).sin() / (std::f32::consts::PI * x) };
                let w = std::f32::consts::TAU * i as f32 / (n - 1) as f32;
                s * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
            })
            .collect();
        let raw: Vec<f32> = (0..rate as usize * 4 + n).map(|_| rng() * 0.01).collect();
        let x: Vec<f32> = raw.windows(n).map(|w| w.iter().zip(&taps).map(|(a, b)| a * b).sum()).collect();
        let set = Settings { track: true, reduction_db: 12.0, ..Default::default() };
        let mut d = Denoiser::new(rate, set);
        x.iter().for_each(|v| {
            d.tick(&mut v.clone());
        });
        let known = Profile::learn(&x, rate);
        let size = (d.noise.len() - 1) * 2;
        let mut want = vec![0.0; d.noise.len()];
        known.bins(size, rate, &mut want);
        for hz in [300.0, 1_000.0, 4_000.0, 9_000.0, 12_000.0] {
            let b = (hz * size as f32 / rate as f32) as usize;
            let off = 10.0 * (d.noise[b] / want[b]).log10();
            assert!(off.abs() < 3.0, "{hz} Hz: {off:.1} dB off");
        }
    }
}
