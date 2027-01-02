// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! What is left to do once two recordings run in step (`crate::sync`).
//!
//! [`phase`] finds the fixed difference in phase between them that tape
//! machines, EQs and transfers leave behind, and [`Phase::apply`] takes it
//! out of the synced copy: phase only, every frequency keeps its level.
//!
//! [`common`] finds the stretch the two share, for cutting both to it.
//!
//! The phase is read from the average, over the whole recording, of one
//! spectrum against the other, in steps of a sixth of an octave. Blocks of a
//! few seconds have to agree with each other for a frequency to count, and
//! what one half of the blocks teaches has to help the other half; where it
//! doesn't, that part of the spectrum is left alone. No frequency is moved
//! by more than half a cycle or [`MOST_DELAY`] against its neighbours, which
//! keeps drums tight.

use std::f64::consts::PI;
use std::sync::Mutex;

use af2_core::AudioBuffer;
use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

use crate::resample::resample_long;
use crate::sync::Sync;
use crate::watch::Watch;

type C32 = Complex<f32>;
type C64 = Complex<f64>;

/// The steps [`phase`] tells its [`Watch`] about, in all.
pub const PHASE_STEPS: usize = 100;
/// The most any frequency is held back or brought forward against the ones
/// beside it, in seconds.
const MOST_DELAY: f64 = 0.010;
/// Rows of the phase curve to an octave, from [`LOW`] Hz up.
const ROWS: f64 = 24.0;
const LOW: f64 = 20.0;
/// How wide a stretch each row is read from, in octaves.
const WIDE: f64 = 1.0 / 6.0;
/// Seconds to a block.
const BLOCK: f64 = 5.0;
/// Bass, middle and highs, for saying what was done.
const PARTS: [(f64, f64); 3] = [(30.0, 200.0), (200.0, 2000.0), (2000.0, 14_000.0)];

/// The phase one channel of the copy is off by, row by row.
#[derive(Debug, Clone)]
struct Curve {
    /// Radians to add, unwrapped.
    turn: Vec<f64>,
    /// How much the two share there, 0 to 1; 0 where it is left alone.
    trust: Vec<f64>,
}

/// How far off one part of the spectrum is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Off {
    pub low: f64,
    pub high: f64,
    /// Degrees off on average, before and after. "After" is what one half of
    /// the recording is off by with what the other half taught.
    pub before: f64,
    pub after: f64,
}

/// The phase difference between two recordings in step.
#[derive(Debug, Clone)]
pub struct Phase {
    curves: Vec<Curve>,
    /// Bass, middle, highs; None where the two share too little to say.
    pub off: [Option<Off>; 3],
    /// Stretches of the spectrum left alone in every channel, in Hz.
    pub alone: Vec<(f64, f64)>,
}

fn row(k: usize) -> f64 {
    LOW * 2f64.powf(k as f64 / ROWS)
}

fn wrap(x: f64) -> f64 {
    x - (x / (2.0 * PI)).round() * 2.0 * PI
}

/// What blocks of the two say of each other at each row, for one channel.
struct Seen {
    cross: Vec<Vec<C64>>,
    /// The power of both, multiplied and rooted.
    power: Vec<Vec<f64>>,
}

impl Seen {
    fn half(&self, by: usize) -> Seen {
        Seen {
            cross: self.cross.iter().skip(by).step_by(2).cloned().collect(),
            power: self.power.iter().skip(by).step_by(2).cloned().collect(),
        }
    }

    fn sum(&self) -> Vec<C64> {
        let rows = self.cross.first().map_or(0, |c| c.len());
        (0..rows).map(|i| self.cross.iter().map(|c| c[i]).sum()).collect()
    }

    /// The phase curve, leaving out rows where `skip`.
    fn curve(&self, skip: &[bool]) -> Curve {
        let x = self.sum();
        let rows = x.len();
        let power: Vec<f64> = (0..rows).map(|i| self.power.iter().map(|p| p[i]).sum()).collect();
        let loudest = power.iter().copied().fold(0.0, f64::max);
        let trust: Vec<f64> = (0..rows)
            .map(|i| {
                if skip.get(i) == Some(&true) || power[i] <= loudest * 1e-7 {
                    return 0.0;
                }
                // Blocks that point every which way add up to about one of
                // them; those that agree, to as many as there are.
                let each: f64 = self.cross.iter().map(|c| c[i].norm_sqr()).sum::<f64>() + 1e-30;
                let agree = x[i].norm_sqr() / each;
                (x[i].norm() / power[i]).min(1.0) * ((agree - 3.0) / (agree + 1e-9)).clamp(0.0, 1.0)
            })
            .collect();
        // The likeliest curve of all that turn no faster than allowed.
        const STATES: usize = 217;
        let state = |s: usize| (s as f64 - (STATES / 2) as f64) * PI / 36.0;
        let cost = |i: usize, s: usize| {
            let a = state(s);
            -trust[i] * (a - x[i].arg()).cos() - 0.003 * a.cos() + 1e-5 * a.abs()
        };
        let mut best: Vec<f64> = (0..STATES).map(|s| cost(0, s)).collect();
        let mut back: Vec<Vec<u8>> = Vec::with_capacity(rows);
        for i in 1..rows {
            let most = (steepest(row(i)) / (PI / 36.0)).floor().max(1.0) as usize;
            let mut from = vec![0u8; STATES];
            let next = (0..STATES)
                .map(|s| {
                    let (lo, hi) = (s.saturating_sub(most), (s + most).min(STATES - 1));
                    let (mut low, mut at) = (f64::MAX, s);
                    for p in lo..=hi {
                        let d = (p as f64 - s as f64) * PI / 36.0;
                        let v = best[p] + 0.2 * d * d;
                        if v < low {
                            (low, at) = (v, p);
                        }
                    }
                    from[s] = at as u8;
                    low + cost(i, s)
                })
                .collect();
            best = next;
            back.push(from);
        }
        let mut s = (0..STATES).min_by(|&a, &b| best[a].total_cmp(&best[b])).unwrap_or(STATES / 2);
        let mut turn = vec![0.0; rows];
        for i in (0..rows).rev() {
            turn[i] = state(s);
            if i > 0 {
                s = back[i - 1][s] as usize;
            }
        }
        // From steps to a smooth line: near each step towards what was
        // measured, then evened out.
        let near: Vec<f64> = (0..rows)
            .map(|i| {
                let d = wrap(x[i].arg() - turn[i]);
                turn[i] + trust[i] * d.clamp(-0.5, 0.5)
            })
            .collect();
        let turn = (0..rows)
            .map(|i| {
                let (mut sum, mut all) = (0.0, 0.0);
                for (k, v) in near.iter().enumerate().take((i + 4).min(rows)).skip(i.saturating_sub(3)) {
                    let w = (0.05 + trust[k]) * (1.0 - (k as f64 - i as f64).abs() / 4.0);
                    sum += w * v;
                    all += w;
                }
                sum / all
            })
            .collect();
        Curve { turn, trust }
    }
}

/// The furthest the phase may turn from one row to the next at `f` Hz.
fn steepest(f: f64) -> f64 {
    2.0 * PI * (MOST_DELAY * f).min(0.5) * std::f64::consts::LN_2 / ROWS
}

/// Finds the phase difference between `reference` and `copy`, whose first
/// sample is `from` seconds into the reference. None if stopped, or if they
/// share less than a few blocks.
pub fn phase(
    reference: &AudioBuffer,
    copy: &AudioBuffer,
    from: f64,
    sync: &Sync,
    watch: &Watch,
) -> Option<Phase> {
    let rate = reference.rate.min(copy.rate).min(48_000) as f64;
    let listen = |c: &[f32], r: u32| {
        let v = resample_long(c, rate / r as f64, &Watch::default());
        watch.add(10 / reference.num_channels().max(copy.num_channels()).max(1));
        v
    };
    let mut a: Vec<Vec<f32>> = reference.channels.iter().map(|c| listen(c, reference.rate)).collect();
    let b: Vec<Vec<f32>> = copy.channels.iter().map(|c| listen(c, copy.rate)).collect();
    if a.is_empty() || b.is_empty() || watch.stopped() {
        return None;
    }
    if a.len() != b.len() {
        // Mono against stereo: each channel against the sum.
        let n = a[0].len();
        let k = 1.0 / a.len() as f32;
        a = vec![(0..n).map(|i| a.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() * k).collect()];
    }
    let shift = (from * rate).round();
    // What rounding leaves, in samples: the copy lies this much later.
    let rest = from * rate - shift;
    let size = ((0.35 * rate) as usize).next_power_of_two();
    let hop = size / 2;
    let bins = size / 2 + 1;
    let top = (rate * 0.45).min(19_000.0);
    let rows = ((top / LOW).log2() * ROWS) as usize;
    let per = ((BLOCK * rate / hop as f64) as usize).max(1);
    let start = (sync.shared.0 * rate).max(shift).max(0.0) as usize;
    let end = (sync.shared.1 * rate)
        .min(a[0].len() as f64)
        .min(b[0].len() as f64 + shift)
        .max(0.0) as usize;
    let blocks = (end.saturating_sub(start + size)) / hop / per;
    if blocks < 4 {
        return None;
    }
    // How sure the map is of a moment says how much it counts.
    let sure = |t: f64| {
        let k = sync.points.partition_point(|p| p.time < t).min(sync.points.len().saturating_sub(1));
        sync.points.get(k).map_or(1.0, |p| p.confidence as f64)
    };
    let fft = FftPlanner::<f32>::new().plan_fft_forward(size);
    let shape: Vec<f32> = crate::fft::hann(size).iter().map(|v| *v as f32).collect();
    let chans = b.len();
    type Block = Vec<(Vec<C64>, Vec<f64>)>;
    let done: Mutex<Vec<(usize, Block)>> = Mutex::new(Vec::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads.min(blocks) {
            s.spawn(|| loop {
                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if k >= blocks || watch.stopped() {
                    return;
                }
                let mut cross = vec![vec![C64::default(); bins]; chans];
                let mut pa = vec![vec![0.0f64; bins]; chans];
                let mut pb = pa.clone();
                let spectrum = |x: &[f32], at: isize| {
                    let mut z: Vec<C32> = (0..size)
                        .map(|i| {
                            let v = usize::try_from(at + i as isize).ok().and_then(|i| x.get(i));
                            C32::new(v.copied().unwrap_or(0.0) * shape[i], 0.0)
                        })
                        .collect();
                    fft.process(&mut z);
                    z.truncate(bins);
                    z
                };
                for f in 0..per {
                    let at = start + (k * per + f) * hop;
                    let za: Vec<Vec<C32>> = a.iter().map(|c| spectrum(c, at as isize)).collect();
                    let zb: Vec<Vec<C32>> = b.iter().map(|c| spectrum(c, at as isize - shift as isize)).collect();
                    let loud = |z: &[Vec<C32>]| {
                        z.iter().flatten().map(|v| v.norm_sqr() as f64).sum::<f64>() / z.len() as f64
                    };
                    let (ea, eb) = (loud(&za), loud(&zb));
                    // Quiet moments count as much as loud ones, silence not.
                    let floor = size as f64 * size as f64 * 1e-9;
                    let w = sure((at + size / 2) as f64 / rate);
                    let (ga, gb) = (w / (ea + floor), w / (eb + floor));
                    let g = (ga * gb).sqrt();
                    for c in 0..chans {
                        let (x, y) = (&za[c.min(za.len() - 1)], &zb[c]);
                        for i in 0..bins {
                            let (p, q) = (x[i], y[i]);
                            let v = p * q.conj();
                            cross[c][i] += C64::new(v.re as f64, v.im as f64) * g;
                            pa[c][i] += p.norm_sqr() as f64 * ga;
                            pb[c][i] += q.norm_sqr() as f64 * gb;
                        }
                    }
                }
                let out = (0..chans)
                    .map(|c| {
                        for (i, v) in cross[c].iter_mut().enumerate() {
                            *v *= C64::from_polar(1.0, 2.0 * PI * i as f64 * rest / size as f64);
                        }
                        let x = by_row(&cross[c], rate / size as f64, rows);
                        let (p, q) =
                            (by_row(&pa[c], rate / size as f64, rows), by_row(&pb[c], rate / size as f64, rows));
                        (x, p.iter().zip(&q).map(|(p, q)| (p * q).sqrt()).collect())
                    })
                    .collect();
                if let Ok(mut d) = done.lock() {
                    d.push((k, out));
                }
                watch.add((k + 1) * 60 / blocks - k * 60 / blocks);
            });
        }
    });
    if watch.stopped() {
        return None;
    }
    let mut done = done.into_inner().ok()?;
    done.sort_by_key(|d| d.0);
    let mut curves = Vec::new();
    // For the summary: cross-spectrum left with nothing done, and with what
    // the other half taught.
    let mut told: Vec<(C64, C64, f64)> = Vec::new();
    for c in 0..chans {
        let seen = Seen {
            cross: done.iter().map(|d| d.1[c].0.clone()).collect(),
            power: done.iter().map(|d| d.1[c].1.clone()).collect(),
        };
        let halves = [seen.half(0), seen.half(1)];
        let taught = [halves[0].curve(&[]), halves[1].curve(&[])];
        let sums = [halves[0].sum(), halves[1].sum()];
        let power: Vec<f64> = (0..rows).map(|i| seen.power.iter().map(|p| p[i]).sum::<f64>() + 1e-30).collect();
        // What each half gains from the other, near each row.
        let gain: Vec<f64> = (0..rows)
            .map(|i| {
                (0..2)
                    .map(|h| {
                        let x = sums[h][i];
                        ((x * C64::from_polar(1.0, -taught[1 - h].turn[i])).re - x.re) / power[i]
                    })
                    .sum()
            })
            .collect();
        let skip: Vec<bool> = (0..rows)
            .map(|i| {
                let near = i.saturating_sub(6)..(i + 7).min(rows);
                let mean = |f: &dyn Fn(usize) -> f64| near.clone().map(f).sum::<f64>() / near.len() as f64;
                // A turn that brings the other half nothing is a guess.
                // (Where they are in phase already there is none, and
                // nothing to gain either: that is worth knowing.)
                let turns = mean(&|k| (wrap(taught[0].turn[k]).abs() + wrap(taught[1].turn[k]).abs()) / 2.0);
                mean(&|k| gain[k]) < if turns > 0.25 { 0.01 } else { -0.01 }
            })
            .collect();
        let whole = seen.curve(&skip);
        for i in 0..rows {
            for h in 0..2 {
                let x = sums[h][i] / power[i];
                let t = if whole.trust[i] > 0.0 { taught[1 - h].turn[i] } else { whole.turn[i] };
                told.push((x, x * C64::from_polar(1.0, -t), whole.trust[i]));
            }
        }
        curves.push(whole);
    }
    watch.add(20);
    let off = PARTS.map(|(low, high)| {
        let (mut all, mut before, mut after, mut n) = (0.0, 0.0, 0.0, 0);
        for (k, (x, y, trust)) in told.iter().enumerate() {
            let f = row(k / 2 % rows);
            if f < low || f >= high {
                continue;
            }
            n += 1;
            let w = x.norm() * trust;
            all += w;
            before += w * x.arg().abs();
            after += w * y.arg().abs();
        }
        (n > 0 && all / n as f64 > 0.002).then(|| Off {
            low,
            high: high.min(top),
            before: (before / all).to_degrees(),
            after: (after / all).to_degrees(),
        })
    });
    // Holes in what was measured, those worth a word: half an octave and up.
    let mut alone: Vec<(f64, f64)> = Vec::new();
    let mut from = None;
    for i in 0..=rows {
        let none = i < rows && curves.iter().all(|c| c.trust[i] < 0.03);
        match (none, from) {
            (true, None) => from = Some(i),
            (false, Some(k)) => {
                if (i - k) as f64 >= ROWS / 2.0 && row(i) > 30.0 {
                    alone.push((row(k), row(i.min(rows - 1))));
                }
                from = None;
            }
            _ => {}
        }
    }
    Some(Phase { curves, off, alone })
}

/// `v`, one value a bin of `width` Hz, added up round each row.
fn by_row<T>(v: &[T], width: f64, rows: usize) -> Vec<T>
where
    T: Copy + Default + std::ops::Add<Output = T> + std::ops::Sub<Output = T> + std::ops::Mul<f64, Output = T>,
{
    let mut sums = Vec::with_capacity(v.len() + 1);
    let mut sum = T::default();
    sums.push(sum);
    for x in v {
        sum = sum + *x;
        sums.push(sum);
    }
    let at = |p: f64| {
        let p = p.clamp(0.0, v.len() as f64);
        let i = (p as usize).min(v.len() - 1);
        sums[i] + (sums[i + 1] - sums[i]) * (p - i as f64)
    };
    (0..rows)
        .map(|k| {
            let f = row(k) / width;
            let half = (f * (2f64.powf(WIDE / 2.0) - 1.0)).max(0.75);
            at(f + half + 0.5) - at(f - half + 0.5)
        })
        .collect()
}

impl Curve {
    /// The phase to add at `f` Hz, for sound at `rate`.
    fn at(&self, f: f64, rate: f64) -> f64 {
        let n = self.turn.len();
        let whole = |a: f64| (a / PI).round() * PI;
        let last = row(n - 1);
        if f <= LOW {
            // Down to what a filter can have at 0 Hz: a half turn or none.
            let e = whole(self.turn[0]);
            return e + (self.turn[0] - e) * f / LOW;
        }
        if f >= last {
            let e = whole(self.turn[n - 1]);
            return self.turn[n - 1] + (e - self.turn[n - 1]) * ((f - last) / (rate / 2.0 - last)).min(1.0);
        }
        let p = (f / LOW).log2() * ROWS;
        let i = (p as usize).min(n - 2);
        self.turn[i] + (self.turn[i + 1] - self.turn[i]) * (p - i as f64)
    }

    /// The filter for sound at `rate`; its middle is the moment itself.
    fn filter(&self, rate: f64) -> Vec<f32> {
        let size = ((0.6 * rate) as usize).next_power_of_two();
        let mut plans = FftPlanner::<f64>::new();
        let (fwd, inv) = (plans.plan_fft_forward(size), plans.plan_fft_inverse(size));
        let mut z = vec![C64::default(); size];
        for k in 0..=size / 2 {
            z[k] = C64::from_polar(1.0, self.at(k as f64 * rate / size as f64, rate));
            z[(size - k) % size] = z[k].conj();
        }
        let shape = |i: usize| {
            let t = i.min(size - i) as f64 / (size / 2) as f64;
            let e = ((1.0 - t) / 0.4).min(1.0);
            (e * PI / 2.0).sin().powi(2)
        };
        // Fading its ends out disturbs the level a little, evening the level
        // puts a little back in the ends: a few rounds settle both.
        for round in 0..6 {
            inv.process(&mut z);
            for (i, v) in z.iter_mut().enumerate() {
                *v = C64::new(v.re * shape(i) / size as f64, 0.0);
            }
            if round < 5 {
                fwd.process(&mut z);
                z.iter_mut().for_each(|v| *v /= v.norm().max(1e-9));
            }
        }
        (0..size).map(|i| z[(i + size / 2) % size].re as f32).collect()
    }
}

impl Phase {
    /// Whether there is anything to take out.
    pub fn any(&self) -> bool {
        self.curves.iter().any(|c| c.turn.iter().any(|t| t.abs() > 0.02))
    }

    /// Turns the copy's phase. False if stopped, the copy then as it was.
    pub fn apply(&self, copy: &mut AudioBuffer, watch: &Watch) -> bool {
        let mut out = Vec::new();
        for (c, x) in copy.channels.iter().enumerate() {
            let Some(curve) = self.curves.get(c) else { return true };
            out.push(convolve(x, &curve.filter(copy.rate as f64), watch));
            if watch.stopped() {
                return false;
            }
        }
        copy.channels = af2_core::chans(out);
        true
    }
}

/// `x` through the filter `h`, its middle on the moment itself.
fn convolve(x: &[f32], h: &[f32], watch: &Watch) -> Vec<f32> {
    let size = (h.len() * 4).next_power_of_two();
    let piece = size - h.len() + 1;
    let mut plans = FftPlanner::<f64>::new();
    let (fwd, inv) = (plans.plan_fft_forward(size), plans.plan_fft_inverse(size));
    let mut hz: Vec<C64> = h.iter().map(|v| C64::new(*v as f64 / size as f64, 0.0)).collect();
    hz.resize(size, C64::default());
    fwd.process(&mut hz);
    let mut out = vec![0.0f32; x.len()];
    let pieces = Mutex::new(out.chunks_mut(piece).enumerate());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let Some((k, part)) = pieces.lock().ok().and_then(|mut p| p.next()) else { return };
                // Output i needs x from i + mid - (len - 1) to i + mid.
                let first = (k * piece + h.len() / 2) as isize - (h.len() - 1) as isize;
                let mut z: Vec<C64> = (0..size)
                    .map(|i| {
                        let v = usize::try_from(first + i as isize).ok().and_then(|i| x.get(i));
                        C64::new(v.copied().unwrap_or(0.0) as f64, 0.0)
                    })
                    .collect();
                fwd.process(&mut z);
                z.iter_mut().zip(&hz).for_each(|(a, b)| *a *= b);
                inv.process(&mut z);
                for (o, v) in part.iter_mut().zip(&z[h.len() - 1..]) {
                    *o = v.re as f32;
                }
                if !watch.add(part.len()) {
                    return;
                }
            });
        }
    });
    out
}

/// The stretch two recordings in step share, in seconds of the reference.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Common {
    pub from: f64,
    pub to: f64,
    /// Where the first and the last moment lie that can be told apart from
    /// chance, when the ends lie well outside them (under a fade, say): the
    /// ends are then only as good as the map carried on.
    pub sure_from: Option<f64>,
    pub sure_to: Option<f64>,
}

/// Seconds to a level reading.
const TICK: f64 = 0.01;

/// Where there is sound, one value every [`TICK`] of the reference from 0.
fn sounding(buf: &AudioBuffer, from: f64, ticks: usize) -> Vec<bool> {
    let rate = buf.rate as f64;
    let level: Vec<f64> = (0..ticks)
        .map(|k| {
            let at = |t: f64| (((t - from) * rate).round().max(0.0) as usize).min(buf.frames());
            let (a, b) = (at(k as f64 * TICK), at((k + 1) as f64 * TICK));
            let sum: f64 = buf.channels.iter().flat_map(|c| &c[a..b]).map(|v| (*v as f64).powi(2)).sum();
            sum / ((b - a) * buf.num_channels()).max(1) as f64
        })
        .collect();
    let even: Vec<f64> = (0..ticks)
        .map(|k| {
            let w = &level[k.saturating_sub(2)..(k + 3).min(ticks)];
            w.iter().sum::<f64>() / w.len() as f64
        })
        .collect();
    let mut sorted: Vec<f64> = even.iter().copied().filter(|v| *v > 1e-12).collect();
    sorted.sort_by(f64::total_cmp);
    let pick = |p: f64| sorted.get((sorted.len() as f64 * p) as usize).copied().unwrap_or(0.0);
    // Hiss alone is no sound: 6 dB over the quietest there is, as
    // long as that is quiet enough to be hiss and not music.
    let loud = pick(0.95);
    let least = (pick(0.002) * 4.0).clamp(loud * 1e-6, loud * 1e-4);
    even.iter().map(|v| *v > least).collect()
}

/// Finds the stretch both have sound for. `copy` starts `from` seconds into
/// the reference. Both ends fall on whole samples of both files, counted
/// from the reference's start (with `from` a whole number of [`grid`]
/// steps).
pub fn common(reference: &AudioBuffer, copy: &AudioBuffer, from: f64, sync: &Sync) -> Option<Common> {
    let lo = from.max(0.0).max(sync.shared.0);
    let hi = reference.duration_secs().min(from + copy.duration_secs()).min(sync.shared.1);
    let ticks = (hi / TICK).max(0.0) as usize;
    let first = (lo / TICK).ceil() as usize;
    let good: Vec<f64> = sync.points.iter().filter(|p| p.confidence >= 0.5).map(|p| p.time).collect();
    // (In a weak match nothing is sure: all the map has the two share.)
    let (sure_a, sure_b) = match (good.first(), good.last()) {
        (Some(a), Some(b)) if !sync.weak => (*a, *b),
        _ if sync.weak => (lo, hi),
        _ => return None,
    };
    let (a, b) = (sounding(reference, 0.0, ticks), sounding(copy, from, ticks));
    let both: Vec<bool> = a.iter().zip(&b).map(|(a, b)| *a && *b).collect();
    let tick = |t: f64| ((t / TICK) as usize).clamp(first, ticks.saturating_sub(1).max(first));
    // Out from the first and last sure moments until one of them has been
    // silent for a while.
    const REST: usize = 40;
    let walk = |start: usize, step: isize| {
        let mut last = start as isize;
        let mut k = start as isize;
        while k >= first as isize && k < ticks as isize && (k - last).abs() <= REST as isize {
            if both[k as usize] {
                last = k;
            }
            k += step;
        }
        last as usize
    };
    if first >= ticks {
        return None;
    }
    // (A sure moment may lie just outside the sound itself.)
    let start = (tick(sure_a)..ticks).find(|&k| both[k])?;
    let end = (first..=tick(sure_b)).rev().find(|&k| both[k])?;
    let (start, end) = (walk(start, -1), walk(end, 1));
    // A little before the first sound, and a little after the last.
    let g = grid(reference.rate, copy.rate);
    let a = ((start as f64 * TICK - 0.02).max(lo) * g - 1e-6).ceil() / g;
    let b = (((end + 1) as f64 * TICK + 0.05).min(hi) * g + 1e-6).floor() / g;
    if b - a < 1.0 {
        return None;
    }
    Some(Common {
        from: a,
        to: b,
        sure_from: (sure_a - a > 1.0).then_some(sure_a),
        sure_to: (b - sure_b > 1.0).then_some(sure_b),
    })
}

/// How many times a second samples of both rates fall together.
pub fn grid(a: u32, b: u32) -> f64 {
    let (mut a, mut b) = (a.max(1), b.max(1));
    while b > 0 {
        (a, b) = (b, a % b);
    }
    a as f64
}
