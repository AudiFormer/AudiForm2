// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Note-based pitch editing of one voice (or one monophonic instrument).
//!
//! * [`analyze`] follows the pitch: the YIN difference function (de
//!   Cheveigné & Kawahara, 2002), worked out through an FFT on a copy of
//!   the audio brought down to about 16 kHz, with parabolic refinement,
//!   then median smoothing and octave-jump repair.
//! * [`find_notes`] cuts the voiced stretches into notes where the pitch
//!   settles somewhere new.
//! * [`render`] moves notes and evens out their wobble by pitch-synchronous
//!   overlap-add (TD-PSOLA, Moulines & Charpentier, 1990): grains one pitch
//!   period either side of each period mark are laid down closer together
//!   or further apart. The grains keep their own shape, so the voice keeps
//!   its formants, and where nothing changes the audio comes back exactly.

use std::sync::Arc;

use rustfft::{num_complex::Complex, FftPlanner};

/// The pitch of a span of audio, one value per hop.
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    /// The audio's sample rate.
    pub rate: u32,
    /// Seconds between values.
    pub hop: f64,
    /// Pitch in Hz, 0 where there is none (silence, breath, consonants).
    pub f0: Vec<f32>,
    /// Loudness per hop (RMS), for drawing.
    pub level: Vec<f32>,
}

impl Analysis {
    /// The pitch at `t` seconds (0 unvoiced), interpolated between hops.
    pub fn f0_at(&self, t: f64) -> f32 {
        let x = t / self.hop;
        if x < 0.0 {
            return 0.0;
        }
        let i = x.floor() as usize;
        let a = self.f0.get(i).copied().unwrap_or(0.0);
        let b = self.f0.get(i + 1).copied().unwrap_or(0.0);
        if a <= 0.0 || b <= 0.0 {
            return if x - i as f64 <= 0.5 { a } else { b };
        }
        let f = (x - i as f64) as f32;
        a * (b / a).powf(f)
    }

    pub fn len_secs(&self) -> f64 {
        self.f0.len() as f64 * self.hop
    }
}

/// MIDI note number of `hz`.
pub fn midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

const LOW_HZ: f64 = 55.0;
const HIGH_HZ: f64 = 1100.0;
/// Seconds between analysis values.
pub const HOP: f64 = 0.005;

/// Follows the pitch of `mono`. `cancel` is asked now and then.
pub fn analyze(mono: &[f32], rate: u32, cancel: &dyn Fn() -> bool) -> Option<Analysis> {
    let rate_f = rate as f64;
    // Down to ~16 kHz: plenty for voices and much less work.
    let d = ((rate_f / 16_000.0).floor() as usize).max(1);
    let small = decimate(mono, d);
    let ra = rate_f / d as f64;
    let max_lag = (ra / LOW_HZ).ceil() as usize;
    let min_lag = (ra / HIGH_HZ).floor().max(2.0) as usize;
    let n = max_lag + 2; // the compared stretch
    let w = 2 * n; // the window
    let size = (w + n).next_power_of_two();
    let mut planner = FftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(size);
    let inv = planner.plan_fft_inverse(size);
    let hop_a = HOP * ra;
    let frames = (mono.len() as f64 / (HOP * rate_f)).ceil() as usize;
    let mut f0 = vec![0.0f32; frames];
    let mut level = vec![0.0f32; frames];
    let mut a = vec![Complex::new(0.0, 0.0); size];
    let mut b = vec![Complex::new(0.0, 0.0); size];
    let mut dn = vec![0.0f64; n];
    // The lag last found: the compared stretch spans n + lag samples, so
    // it starts half that before the hop's time to be centred on it.
    let mut lag = (min_lag + max_lag) / 4;
    for k in 0..frames {
        if k % 256 == 0 && cancel() {
            return None;
        }
        // The compared stretch is centred on the hop's time.
        let centre = (k as f64 * hop_a) as isize;
        let s0 = centre - ((n + lag) / 2) as isize;
        let at = |i: usize| -> f64 {
            let j = s0 + i as isize;
            if j < 0 || j as usize >= small.len() {
                0.0
            } else {
                small[j as usize] as f64
            }
        };
        let mut energy = 0.0;
        for i in 0..size {
            let x = if i < w { at(i) } else { 0.0 };
            if i < w {
                energy += x * x;
            }
            b[i] = Complex::new(x, 0.0);
            a[i] = Complex::new(if i < n { x } else { 0.0 }, 0.0);
        }
        let rms = (energy / w as f64).sqrt();
        level[k] = rms as f32;
        if rms < 0.003 {
            continue;
        }
        fwd.process(&mut a);
        fwd.process(&mut b);
        for i in 0..size {
            a[i] = a[i].conj() * b[i];
        }
        inv.process(&mut a);
        let scale = 1.0 / size as f64;
        // d(t) = e0 + e_t - 2 r(t), with running window energies.
        let e0: f64 = (0..n).map(|i| at(i).powi(2)).sum();
        let mut et = e0;
        dn[0] = 0.0;
        let mut sum = 0.0;
        for t in 1..n {
            et += at(t + n - 1).powi(2) - at(t - 1).powi(2);
            let r = a[t].re * scale;
            let dt = (e0 + et - 2.0 * r).max(0.0);
            sum += dt;
            dn[t] = if sum > 0.0 { dt * t as f64 / sum } else { 1.0 };
        }
        // The first dip under the threshold, followed to its bottom.
        let hi = max_lag.min(n - 2);
        let mut pick = None;
        let mut t = min_lag;
        while t <= hi {
            if dn[t] < 0.12 {
                while t < hi && dn[t + 1] < dn[t] {
                    t += 1;
                }
                pick = Some(t);
                break;
            }
            t += 1;
        }
        let t = match pick {
            Some(t) => t,
            None => {
                let (t, v) = (min_lag..=hi)
                    .map(|t| (t, dn[t]))
                    .fold((min_lag, f64::MAX), |m, x| if x.1 < m.1 { x } else { m });
                if v > 0.3 {
                    continue;
                }
                t
            }
        };
        let (y0, y1, y2) = (dn[t - 1], dn[t], dn[(t + 1).min(n - 1)]);
        let den = y0 - 2.0 * y1 + y2;
        let off = if den.abs() > 1e-12 { (0.5 * (y0 - y2) / den).clamp(-0.5, 0.5) } else { 0.0 };
        f0[k] = (ra / (t as f64 + off)) as f32;
        lag = t;
    }
    tidy(&mut f0);
    Some(Analysis { rate, hop: HOP, f0, level })
}

/// Low-passes and keeps every `d`th sample.
fn decimate(x: &[f32], d: usize) -> Vec<f32> {
    if d <= 1 {
        return x.to_vec();
    }
    // Windowed sinc, cut at 0.45 of the new Nyquist band.
    let taps = 16 * d + 1;
    let fc = 0.45 / d as f64;
    let mid = (taps / 2) as f64;
    let h: Vec<f64> = (0..taps)
        .map(|i| {
            let m = i as f64 - mid;
            let s = if m == 0.0 { 2.0 * fc } else { (2.0 * std::f64::consts::PI * fc * m).sin() / (std::f64::consts::PI * m) };
            let w = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (taps - 1) as f64).cos()
                + 0.08 * (4.0 * std::f64::consts::PI * i as f64 / (taps - 1) as f64).cos();
            s * w
        })
        .collect();
    let half = taps / 2;
    (0..x.len() / d)
        .map(|o| {
            let c = o * d;
            let mut acc = 0.0;
            for (j, hv) in h.iter().enumerate() {
                let i = c as isize + j as isize - half as isize;
                if i >= 0 && (i as usize) < x.len() {
                    acc += hv * x[i as usize] as f64;
                }
            }
            acc as f32
        })
        .collect()
}

/// Median smoothing, octave-jump repair and dropping voiced blips.
fn tidy(f0: &mut [f32]) {
    let n = f0.len();
    let m: Vec<f32> = f0.iter().map(|&f| if f > 0.0 { midi(f) } else { f32::NAN }).collect();
    let mut out = f0.to_vec();
    for i in 0..n {
        if m[i].is_nan() {
            continue;
        }
        let mut near: Vec<f32> = (i.saturating_sub(4)..(i + 5).min(n)).filter_map(|j| (!m[j].is_nan()).then_some(m[j])).collect();
        if near.len() < 4 {
            // Too little voiced around it to trust (the ragged edge of a
            // breath or consonant).
            out[i] = 0.0;
            continue;
        }
        near.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let med = near[near.len() / 2];
        let mut v = m[i];
        // An octave out from its neighbours: an octave error.
        for _ in 0..2 {
            if v - med > 9.0 {
                v -= 12.0;
            } else if med - v > 9.0 {
                v += 12.0;
            }
        }
        if (v - med).abs() > 3.0 {
            // A leap its neighbours don't share: not a pitch.
            out[i] = 0.0;
            continue;
        }
        if (v - med).abs() > 1.0 {
            v = med;
        }
        out[i] = 440.0 * 2f32.powf((v - 69.0) / 12.0);
    }
    // Voiced runs under 30 ms are noise.
    let mut i = 0;
    while i < n {
        if out[i] <= 0.0 {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && out[i] > 0.0 {
            i += 1;
        }
        if ((i - s) as f64) * HOP < 0.03 {
            out[s..i].fill(0.0);
        }
    }
    f0.copy_from_slice(&out);
}

/// A note found in an analysis: hop indices `[a, b)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    pub a: usize,
    pub b: usize,
}

/// Cuts the voiced stretches into notes: a new note where the pitch has
/// moved more than ~3/4 semitone from where the note sits for 40 ms.
pub fn find_notes(an: &Analysis) -> Vec<Found> {
    let n = an.f0.len();
    let m: Vec<f32> = an.f0.iter().map(|&f| if f > 0.0 { midi(f) } else { f32::NAN }).collect();
    let hold = (0.04 / an.hop).round() as usize;
    let min_len = (0.06 / an.hop).round() as usize;
    let mut out: Vec<Found> = Vec::new();
    let mut i = 0;
    while i < n {
        if m[i].is_nan() {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < n && !m[i].is_nan() {
            i += 1;
        }
        let run_end = i;
        // Within the run.
        let mut a = run_start;
        let mut j = run_start;
        while j < run_end {
            let centre = centre_of(&m[a..=j.max(a)]);
            if (m[j] - centre).abs() > 0.75 && j - a >= min_len {
                let k_end = (j + hold).min(run_end);
                let away = m[j..k_end].iter().all(|v| (v - centre).abs() > 0.75);
                if away && k_end - j >= hold.min(run_end - j) {
                    out.push(Found { a, b: j });
                    a = j;
                }
            }
            j += 1;
        }
        out.push(Found { a, b: run_end });
    }
    // Too short: joined to the note before (if it touches), else dropped.
    let mut merged: Vec<Found> = Vec::new();
    for f in out {
        if f.b - f.a < min_len {
            if let Some(p) = merged.last_mut() {
                if p.b == f.a {
                    p.b = f.b;
                    continue;
                }
            }
            if f.b - f.a < min_len / 2 {
                continue;
            }
        }
        merged.push(f);
    }
    merged
}

/// The note's pitch centre (MIDI): the median of its voiced values.
fn centre_of(m: &[f32]) -> f32 {
    let mut v: Vec<f32> = m.iter().copied().filter(|x| !x.is_nan()).collect();
    if v.is_empty() {
        return f32::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

/// The centre (MIDI) of the voiced analysis between `t0` and `t1` seconds.
pub fn centre(an: &Analysis, t0: f64, t1: f64) -> f32 {
    let a = (t0 / an.hop).floor().max(0.0) as usize;
    let b = ((t1 / an.hop).ceil() as usize).min(an.f0.len());
    if a >= b {
        return f32::NAN;
    }
    let m: Vec<f32> = an.f0[a..b].iter().map(|&f| if f > 0.0 { midi(f) } else { f32::NAN }).collect();
    centre_of(&m)
}

/// A note to change, in seconds from the start of the rendered span.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edit {
    pub start: f64,
    pub end: f64,
    /// Semitones.
    pub shift: f32,
    /// 0..1 of the wobble pulled to the centre.
    pub flatten: f32,
}

/// The pitch (MIDI) each hop is moved to, NaN where unvoiced; and the
/// ratio (new over old frequency) per hop.
pub fn targets(an: &Analysis, edits: &[Edit]) -> (Vec<f32>, Vec<f32>) {
    let n = an.f0.len();
    let mut target = vec![f32::NAN; n];
    let mut ratio = vec![1.0f32; n];
    // The notes' moves (semitones), smoothed below so notes glide into
    // each other; the evening-out is per hop and stays sharp.
    let mut step = vec![0.0f32; n];
    let mut even = vec![0.0f32; n];
    // Which frames a note covers (its move holds right across it, voiced
    // or not, so a breath inside a phrase doesn't dip back).
    let mut owned = vec![false; n];
    let mut spans: Vec<(usize, usize, f32)> = Vec::new();
    for e in edits {
        let c = centre(an, e.start, e.end);
        let a = (e.start / an.hop).round().max(0.0) as usize;
        let b = ((e.end / an.hop).round() as usize).min(n);
        if a >= b {
            continue;
        }
        spans.push((a, b, e.shift));
        // 1 flattens the wobble to the note's centre; below 0 widens it
        // (-1: twice as wide).
        let fl = e.flatten.clamp(-2.0, 1.0);
        for k in a..b {
            step[k] = e.shift;
            owned[k] = true;
        }
        if fl == 0.0 || c.is_nan() {
            continue;
        }
        // The wobble is read from the pitch smoothed over ±25 ms, so the
        // reading's own hop-to-hop noise is not stamped into the voice (it
        // fluttered), and a stray reading far off the note is left alone.
        let dev = |k: usize| -> Option<f32> {
            let f = an.f0[k];
            if f <= 0.0 {
                return None;
            }
            let d = c - midi(f);
            (d.abs() <= 2.5).then_some(d)
        };
        let r = (0.025 / an.hop).round().max(1.0) as isize;
        // Eased in and out at the note's ends over 30 ms.
        let edge = (0.03 / an.hop).round().max(1.0) as f32;
        for k in a..b {
            let (mut num, mut den) = (0.0f32, 0.0f32);
            for d in -r..=r {
                let j = k as isize + d;
                if j < a as isize || j >= b as isize {
                    continue;
                }
                if let Some(v) = dev(j as usize) {
                    let w = 0.5 + 0.5 * (std::f32::consts::PI * d as f32 / (r + 1) as f32).cos();
                    num += w * v;
                    den += w;
                }
            }
            if den > 0.0 && dev(k).is_some() {
                let ease = ((k - a) as f32 / edge).min((b - k) as f32 / edge).min(1.0);
                even[k] = num / den * fl * ease;
            }
        }
    }
    // Between notes: a short gap carries the move across, eased from one
    // note's move to the next; a long one (a rest) goes back to as sung.
    spans.sort_by_key(|s| s.0);
    let short = (0.15 / an.hop).round() as usize;
    for w in spans.windows(2) {
        let (_, b0, s0) = w[0];
        let (a1, _, s1) = w[1];
        if a1 > b0 && a1 - b0 <= short {
            for k in b0..a1 {
                if !owned[k] {
                    let x = (k - b0) as f32 / (a1 - b0) as f32;
                    step[k] = s0 + (s1 - s0) * x;
                }
            }
        }
    }
    // Glide between notes instead of jumping: the moves smoothed with a
    // raised-cosine over ±45 ms (the inside of a note keeps its move).
    let r = (0.045 / an.hop).round().max(1.0) as isize;
    let w: Vec<f32> = (-r..=r).map(|d| 0.5 + 0.5 * (std::f32::consts::PI * d as f32 / (r + 1) as f32).cos()).collect();
    for k in 0..n {
        let (mut num, mut den) = (0.0f32, 0.0f32);
        for (q, d) in (-r..=r).enumerate() {
            let j = k as isize + d;
            if j >= 0 && (j as usize) < n {
                num += w[q] * step[j as usize];
                den += w[q];
            }
        }
        let st = if den > 0.0 { num / den } else { 0.0 };
        ratio[k] = 2f32.powf((st + even[k]) / 12.0);
        if an.f0[k] > 0.0 {
            target[k] = midi(an.f0[k]) + st + even[k];
        }
    }
    (target, ratio)
}

/// Moves the notes of `src` (one buffer per channel, `rate`) as `edits`
/// say, following `an` (the pitch of the same span). Returns the new
/// audio, as long as `src`. None if cancelled.
pub fn render(src: &[&[f32]], an: &Analysis, edits: &[Edit], cancel: &dyn Fn() -> bool) -> Option<Vec<Vec<f32>>> {
    let len = src.first().map_or(0, |c| c.len());
    if len == 0 || edits.is_empty() {
        return Some(src.iter().map(|c| c.to_vec()).collect());
    }
    let rate = an.rate as f64;
    let (_, ratio) = targets(an, edits);
    let ratio_at = |s: f64| -> f64 {
        let x = s / rate / an.hop;
        let k = x.floor().max(0.0) as usize;
        let a = ratio.get(k).copied().unwrap_or(1.0) as f64;
        let b = ratio.get(k + 1).copied().unwrap_or(a as f32) as f64;
        a + (b - a) * (x - k as f64).clamp(0.0, 1.0)
    };
    // The smoothed period (samples) at a sample, or 0 where unvoiced.
    let unvoiced = 0.005 * rate;
    let period_at = |t: f64| -> f64 {
        let f = an.f0_at(t / rate);
        if f > 0.0 { rate / f as f64 } else { 0.0 }
    };
    // The mono mix, low-passed both ways (no delay) so each period has one
    // clear crest to put a mark on.
    let mono: Vec<f32> = (0..len)
        .map(|i| src.iter().map(|c| c[i]).sum::<f32>() / src.len() as f32)
        .collect();
    let lp = {
        let k = (-std::f64::consts::TAU * 900.0 / rate).exp();
        let mut y = vec![0.0f64; len];
        let mut z = 0.0f64;
        for _ in 0..2 {
            for i in 0..len {
                z = (1.0 - k) * mono[i] as f64 + k * z;
                y[i] = z;
            }
        }
        z = 0.0;
        for _ in 0..2 {
            for i in (0..len).rev() {
                z = (1.0 - k) * y[i] + k * z;
                y[i] = z;
            }
        }
        y
    };
    // Analysis marks: one per period, each where the last one plus a
    // period says, nudged halfway towards the crest found near there
    // (always the same polarity within a voiced run), so the marks follow
    // the sung pitch smoothly instead of hopping between crests.
    let mut marks: Vec<f64> = Vec::new();
    let mut t = 0.0f64;
    let mut sign = 0.0f64;
    let mut steps = 0usize;
    while (t as usize) < len {
        steps += 1;
        if steps % 4096 == 0 && cancel() {
            return None;
        }
        let p = period_at(t);
        if p <= 0.0 {
            sign = 0.0;
            marks.push(t);
            t += unvoiced;
            continue;
        }
        if sign == 0.0 {
            // The start of a voiced run: its biggest crest in one period
            // sets the polarity and the first mark.
            let a = t as usize;
            let b = ((t + p) as usize).min(len - 1);
            let best = (a..=b).max_by(|&x, &y| lp[x].abs().partial_cmp(&lp[y].abs()).unwrap()).unwrap_or(a);
            sign = if lp[best] < 0.0 { -1.0 } else { 1.0 };
            let m = best as f64;
            if marks.last().is_some_and(|&l| m - l < 0.5 * p) {
                t = marks.last().unwrap() + p;
                continue;
            }
            marks.push(m);
            t = m + p;
            continue;
        }
        let r = (p / 8.0).max(1.0);
        let a = (t - r).max(0.0) as usize;
        let b = ((t + r) as usize).min(len - 1);
        let best = (a..=b).max_by(|&x, &y| (sign * lp[x]).partial_cmp(&(sign * lp[y])).unwrap()).unwrap_or(a);
        // Between samples: the crest of a parabola through the three
        // around it.
        let crest = if best > 0 && best + 1 < len {
            let (y0, y1, y2) = (lp[best - 1], lp[best], lp[best + 1]);
            let d = y0 - 2.0 * y1 + y2;
            if d.abs() > 1e-12 { best as f64 + (0.5 * (y0 - y2) / d).clamp(-0.5, 0.5) } else { best as f64 }
        } else {
            best as f64
        };
        let m = 0.5 * t + 0.5 * crest;
        if m >= len as f64 {
            break;
        }
        marks.push(m);
        t = m + period_at(m).max(1.0);
    }
    if marks.len() < 3 {
        return Some(src.iter().map(|c| c.to_vec()).collect());
    }
    // Steadier marks: a crest found a little early or late puts its
    // grain off the beat, and a moved note then flutters by that much
    // from period to period. Inside a voiced run each mark is pulled
    // towards the midpoint of its neighbours (twice), so the marks keep
    // the sung pitch's course without the crest finder's scatter.
    for _ in 0..2 {
        let prev = marks.clone();
        for i in 1..prev.len() - 1 {
            let p = period_at(prev[i]);
            let (a, b) = (prev[i] - prev[i - 1], prev[i + 1] - prev[i]);
            if p > 0.0 && (a - p).abs() < 0.3 * p && (b - p).abs() < 0.3 * p {
                marks[i] = 0.5 * prev[i] + 0.25 * (prev[i - 1] + prev[i + 1]);
            }
        }
    }
    // A grain's length either side: the period there (or the unvoiced
    // step).
    let span = |i: usize| -> f64 {
        let p = period_at(marks[i]);
        if p > 0.0 { p } else { unvoiced }
    };
    let mut out: Vec<Vec<f64>> = vec![vec![0.0; len]; src.len()];
    let mut wsum = vec![0.0f64; len];
    // Adds the grain around analysis mark `a`, laid at `s`, weighted `g`,
    // with a Hann window `h` either side.
    let add = |a: f64, s: f64, h: f64, g: f64, out: &mut Vec<Vec<f64>>, wsum: &mut Vec<f64>| {
        let lo = (s - h).ceil().max(0.0) as isize;
        let hi = (s + h).floor().min(len as f64 - 1.0) as isize;
        for o in lo..=hi {
            let x = (o as f64 - s) / h;
            let w = g * (0.5 + 0.5 * (std::f64::consts::PI * x).cos());
            let si = a + (o as f64 - s);
            if si < 0.0 || si >= (len - 1) as f64 {
                continue;
            }
            let j = si.floor() as usize;
            let fr = si - j as f64;
            for (c, ch) in src.iter().enumerate() {
                let v = ch[j] as f64 * (1.0 - fr) + ch[j + 1] as f64 * fr;
                out[c][o as usize] += w * v;
            }
            wsum[o as usize] += w;
        }
    };
    // Synthesis marks: each the smoothed period over the ratio after the
    // last. Each takes the two analysis grains either side of where it
    // falls, blended by how near each is, so moving through the take
    // never jumps from one grain to the next.
    let mut s = marks[0];
    let mut i = 0usize;
    let mut locked = false;
    steps = 0;
    while s < len as f64 {
        steps += 1;
        if steps % 4096 == 0 && cancel() {
            return None;
        }
        let rho = ratio_at(s).clamp(0.25, 4.0);
        if (rho - 1.0).abs() < 1e-4 {
            // Untouched here: back onto the take's own marks, so it comes
            // out exactly as it went in. Not in one jump (that's a splice
            // you hear): it slides there by a few percent of a period a
            // step, and locks on once within half a sample.
            while i + 1 < marks.len() && marks[i + 1] <= s {
                i += 1;
            }
            if i + 1 >= marks.len() {
                break;
            }
            let near = if (marks[i + 1] - s).abs() < (s - marks[i]).abs() { marks[i + 1] } else { marks[i] };
            let d = near - s;
            if d.abs() <= 0.5 {
                s = near;
                locked = true;
            } else {
                // Gently where there's a pitch to bend (1.5% of a period
                // a step, about a quarter of a semitone), quicker through
                // breath and consonants.
                let v = period_at(s);
                let step = if v > 0.0 { 0.015 * v } else { 0.1 * unvoiced };
                s += d.clamp(-step, step);
            }
        } else {
            locked = false;
        }
        while i + 2 < marks.len() && marks[i + 1] <= s {
            i += 1;
        }
        let (m0, m1) = (marks[i], marks[i + 1]);
        let fr = ((s - m0) / (m1 - m0)).clamp(0.0, 1.0);
        // The period here as the marks measure it (the take's own
        // periods), where they agree with the pitch reading: the reading
        // wobbles a little from hop to hop on a real voice, and spacing
        // the new periods by it fluttered.
        let pa = {
            let p = period_at(s);
            let gap = m1 - m0;
            if p <= 0.0 {
                unvoiced
            } else if (gap - p).abs() < 0.25 * p {
                gap
            } else {
                p
            }
        };
        // Unvoiced stretches keep their own spacing (nothing to shift).
        let ps = if period_at(s) > 0.0 { pa / rho } else { pa };
        for (k, g) in [(i, 1.0 - fr), (i + 1, fr)] {
            if g > 1e-3 {
                let h = span(k).max(ps).max(4.0);
                add(marks[k], s, h, g, &mut out, &mut wsum);
            }
        }
        // Locked on: on to the take's next mark, so untouched audio is
        // laid exactly where it was.
        if locked {
            match marks[i..].iter().find(|&&m| m > s + 0.5) {
                Some(&m) => s = m,
                None => break,
            }
        } else {
            s += ps.max(1.0);
        }
    }
    Some(
        out.into_iter()
            .enumerate()
            .map(|(c, ch)| {
                ch.into_iter()
                    .enumerate()
                    .map(|(k, v)| if wsum[k] > 1e-3 { (v / wsum[k]) as f32 } else { src[c][k] })
                    .collect()
            })
            .collect(),
    )
}

/// Shares an analysis between threads.
pub type Shared = Arc<Analysis>;

#[cfg(test)]
mod tests {
    use super::*;

    /// A voice-like tone (harmonics falling off) at `hz(t)`.
    fn voice(rate: u32, secs: f64, hz: impl Fn(f64) -> f64) -> Vec<f32> {
        let n = (rate as f64 * secs) as usize;
        let mut ph = 0.0f64;
        (0..n)
            .map(|i| {
                let t = i as f64 / rate as f64;
                ph += 2.0 * std::f64::consts::PI * hz(t) / rate as f64;
                let s: f64 = (1..=10).map(|h| (ph * h as f64).sin() / h as f64).sum();
                (0.2 * s) as f32
            })
            .collect()
    }

    /// A sung-vowel stand-in: harmonics shaped by three formants, each
    /// with its own phase, and a little breath.
    fn vowel(rate: u32, secs: f64, hz: impl Fn(f64) -> f64) -> Vec<f32> {
        let n = (rate as f64 * secs) as usize;
        let mut ph = 0.0f64;
        let mut seed = 12345u32;
        let phases: Vec<f64> = (0..60).map(|h| (h as f64 * 2.399963).rem_euclid(std::f64::consts::TAU)).collect();
        (0..n)
            .map(|i| {
                let t = i as f64 / rate as f64;
                let f = hz(t);
                ph += std::f64::consts::TAU * f / rate as f64;
                let mut s = 0.0;
                for h in 1..60 {
                    let fh = f * h as f64;
                    if fh > 7000.0 {
                        break;
                    }
                    let g = |c: f64, bw: f64| 1.0 / (1.0 + ((fh - c) / bw).powi(2));
                    let a = g(700.0, 130.0) + 0.6 * g(1220.0, 150.0) + 0.3 * g(2600.0, 250.0) + 0.05;
                    s += a * (ph * h as f64 + phases[h]).sin();
                }
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (seed >> 9) as f64 / (1u32 << 23) as f64 - 0.5;
                (0.12 * s + 0.004 * noise) as f32
            })
            .collect()
    }

    /// Frame-to-frame pitch wobble (semitones, mean) and level wobble
    /// (dB, mean) over a steady stretch.
    fn roughness(x: &[f32], rate: u32, t0: f64, t1: f64) -> (f32, f32) {
        let an = analyze(x, rate, &|| false).unwrap();
        let ks: Vec<usize> = (0..an.f0.len()).filter(|&k| {
            let t = k as f64 * an.hop;
            t >= t0 && t < t1 && an.f0[k] > 0.0 && an.f0[k - 1] > 0.0
        }).collect();
        let dp = ks.iter().map(|&k| (midi(an.f0[k]) - midi(an.f0[k - 1])).abs()).sum::<f32>() / ks.len() as f32;
        // Level over whole periods (3), so a steady tone reads steady.
        let mut fs: Vec<f32> = ks.iter().map(|&k| an.f0[k]).collect();
        fs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let w = (3.0 * rate as f64 / fs[fs.len() / 2] as f64).round() as usize;
        let lv: Vec<f32> = (((t0 * rate as f64) as usize)..((t1 * rate as f64) as usize)).step_by(w)
            .map(|a| {
                let e = x[a..a + w].iter().map(|v| v * v).sum::<f32>() / w as f32;
                10.0 * (e + 1e-12).log10()
            })
            .collect();
        let dl = lv.windows(2).map(|p| (p[1] - p[0]).abs()).sum::<f32>() / (lv.len() - 1) as f32;
        (dp, dl)
    }

    #[test]
    fn moved_vowels_come_out_steady_without_flutter_or_pumping() {
        let rate = 48_000;
        for (name, x) in [
            ("flat 196", vowel(rate, 1.5, |_| 196.0)),
            ("vibrato 220", vowel(rate, 1.5, |t| 220.0 * 2f64.powf(0.3 / 12.0 * (std::f64::consts::TAU * 5.5 * t).sin()))),
            ("high 523", vowel(rate, 1.5, |_| 523.25)),
        ] {
            let an = analyze(&x, rate, &|| false).unwrap();
            let base = roughness(&x, rate, 0.2, 1.3);
            for sh in [0.3f32, 2.0, -3.0, 7.0] {
                let e = [Edit { start: 0.0, end: 1.5, shift: sh, flatten: 0.0 }];
                let y = render(&[&x], &an, &e, &|| false).unwrap();
                let r = roughness(&y[0], rate, 0.2, 1.3);
                eprintln!("{name} shift {sh:+}: pitch wobble {:.4} (in {:.4})  level wobble {:.3} dB (in {:.3})", r.0, base.0, r.1, base.1);
                // No flutter or pumping added (the old render added up to
                // 1.4 semitones and 0.23 dB here).
                assert!(r.0 < base.0 + 0.01, "{name} {sh}: pitch wobble {} vs {}", r.0, base.0);
                assert!(r.1 < 0.08, "{name} {sh}: level wobble {}", r.1);
            }
        }
    }

    /// Clicks: the vowels here have nothing above 7 kHz, so a click shows
    /// as a burst above 9 kHz. Returns 1 ms windows with that band over
    /// `floor` (RMS), and the loudest window's RMS, with their times.
    fn clicks(x: &[f32], rate: u32, floor: f32) -> (usize, f32, Vec<f64>) {
        // Four 2-pole high-passes at 9 kHz.
        let w0 = std::f64::consts::TAU * 9000.0 / rate as f64;
        let al = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let cw = w0.cos();
        let (b0, b1, b2, a0, a1, a2) = ((1.0 + cw) / 2.0, -(1.0 + cw), (1.0 + cw) / 2.0, 1.0 + al, -2.0 * cw, 1.0 - al);
        let mut y: Vec<f64> = x.iter().map(|&v| v as f64).collect();
        for _ in 0..4 {
            let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
            for v in y.iter_mut() {
                let x0 = *v;
                let o = (b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
                x2 = x1;
                x1 = x0;
                y2 = y1;
                y1 = o;
                *v = o;
            }
        }
        let w = (rate / 1000) as usize;
        let (mut n, mut worst, mut at) = (0, 0.0f32, Vec::new());
        for (k, c) in y.chunks(w).enumerate().skip(2) {
            let r = (c.iter().map(|v| v * v).sum::<f64>() / c.len() as f64).sqrt() as f32;
            worst = worst.max(r);
            if r > floor {
                n += 1;
                if at.len() < 10 {
                    at.push(k as f64 / 1000.0);
                }
            }
        }
        (n, worst, at)
    }

    /// A sung line: notes stepping about, with short unvoiced gaps.
    fn line(rate: u32) -> (Vec<f32>, Vec<(f64, f64)>) {
        let notes = [(0.0, 0.4, 196.0), (0.4, 0.75, 220.0), (0.82, 1.2, 246.94), (1.2, 1.5, 233.08), (1.58, 2.1, 196.0), (2.1, 2.4, 261.63)];
        let total = 2.4;
        let hz = move |t: f64| {
            for &(a, b, f) in &notes {
                if t >= a && t < b {
                    // A little scoop into each note.
                    let k = ((t - a) / 0.04).min(1.0);
                    return f * 2f64.powf(-0.3 * (1.0 - k) / 12.0);
                }
            }
            0.0
        };
        let v = vowel(rate, total, move |t| { let f = hz(t); if f > 0.0 { f } else { 200.0 } });
        let x: Vec<f32> = v
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let t = i as f64 / rate as f64;
                // Silence in the gaps, eased in and out over 10 ms.
                let g = notes.iter().map(|&(a, b, _)| ((t - a) / 0.01).clamp(0.0, 1.0).min(((b - t) / 0.01).clamp(0.0, 1.0))).fold(0.0, f64::max);
                (s as f64 * g) as f32
            })
            .collect();
        (x, notes.iter().map(|&(a, b, _)| (a, b)).collect())
    }

    #[test]
    fn moved_notes_render_without_clicks_at_note_changes_gaps_or_glides() {
        let rate = 48_000;
        let (x, spans) = line(rate);
        let an = analyze(&x, rate, &|| false).unwrap();
        let (_, floor, _) = clicks(&x, rate, 1.0);
        let floor = floor * 3.0;
        eprintln!("input's loudest 1 ms above 9 kHz: {:.5} (counting over {floor:.5})", floor / 3.0);
        for (name, moves, fl) in [
            ("small moves", [0.7f32, -0.4, 1.0, 0.0, -2.0, 0.5], 0.3f32),
            ("big moves", [3.0, -4.0, 5.0, 0.0, -7.0, 2.0], 0.0),
            ("flattened", [0.0; 6], 1.0),
        ] {
            let e: Vec<Edit> = spans.iter().zip(moves).map(|(&(a, b), sh)| Edit { start: a, end: b, shift: sh, flatten: fl }).collect();
            let y = render(&[&x], &an, &e, &|| false).unwrap();
            let r = clicks(&y[0], rate, floor);
            eprintln!("{name}: {} click ms, loudest {:.5}, at {:?}", r.0, r.1, r.2);
            // (The very start can't glide in: the take starts on a moved note.)
            assert!(r.2.iter().all(|&t| t < 0.01), "{name}: clicks at {:?}", r.2);
        }
    }

    fn mean_pitch(an: &Analysis, t0: f64, t1: f64) -> f32 {
        let v: Vec<f32> = (0..an.f0.len())
            .filter(|&k| {
                let t = k as f64 * an.hop;
                t >= t0 && t < t1 && an.f0[k] > 0.0
            })
            .map(|k| midi(an.f0[k]))
            .collect();
        v.iter().sum::<f32>() / v.len() as f32
    }

    #[test]
    fn follows_a_tone_and_cuts_two_notes_where_the_pitch_steps() {
        let rate = 48_000;
        let x = voice(rate, 1.2, |t| if t < 0.6 { 220.0 } else { 246.94 });
        let an = analyze(&x, rate, &|| false).unwrap();
        assert!((mean_pitch(&an, 0.1, 0.5) - 57.0).abs() < 0.05, "{}", mean_pitch(&an, 0.1, 0.5));
        assert!((mean_pitch(&an, 0.7, 1.1) - 59.0).abs() < 0.05);
        let notes = find_notes(&an);
        assert_eq!(notes.len(), 2, "{notes:?}");
        let cut = notes[1].a as f64 * an.hop;
        assert!((cut - 0.6).abs() < 0.05, "{cut}");
    }

    #[test]
    fn untouched_audio_comes_back_as_it_was() {
        let rate = 48_000;
        let x = voice(rate, 0.8, |_| 196.0);
        let an = analyze(&x, rate, &|| false).unwrap();
        let e = [Edit { start: 0.1, end: 0.7, shift: 0.0, flatten: 0.0 }];
        let y = render(&[&x], &an, &e, &|| false).unwrap();
        let err = x.iter().zip(&y[0]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err < 1e-4, "{err}");
    }

    #[test]
    fn a_nudged_note_lands_on_its_new_pitch_and_a_flattened_one_holds_still() {
        let rate = 48_000;
        // 220 Hz with a wide vibrato (±40 cents).
        let x = voice(rate, 1.0, |t| 220.0 * 2f64.powf(0.4 / 12.0 * (2.0 * std::f64::consts::PI * 5.5 * t).sin()));
        let an = analyze(&x, rate, &|| false).unwrap();
        // Up a whole tone.
        let e = [Edit { start: 0.0, end: 1.0, shift: 2.0, flatten: 0.0 }];
        let y = render(&[&x], &an, &e, &|| false).unwrap();
        let ay = analyze(&y[0], rate, &|| false).unwrap();
        let moved = mean_pitch(&ay, 0.2, 0.8);
        assert!((moved - 59.0).abs() < 0.1, "{moved}");
        // Flattened: the wobble mostly gone.
        let e = [Edit { start: 0.0, end: 1.0, shift: 0.0, flatten: 1.0 }];
        let y = render(&[&x], &an, &e, &|| false).unwrap();
        let ay = analyze(&y[0], rate, &|| false).unwrap();
        let spread = |a: &Analysis| {
            let v: Vec<f32> = (40..160).filter(|&k| a.f0[k] > 0.0).map(|k| midi(a.f0[k])).collect();
            let m = v.iter().sum::<f32>() / v.len() as f32;
            (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
        };
        let before = spread(&an);
        let after = spread(&ay);
        assert!(after < before * 0.35, "wobble {before} -> {after}");
        // Below 0: the wobble widens (-1: about twice as wide).
        let e = [Edit { start: 0.0, end: 1.0, shift: 0.0, flatten: -1.0 }];
        let y = render(&[&x], &an, &e, &|| false).unwrap();
        let wide = spread(&analyze(&y[0], rate, &|| false).unwrap());
        assert!(wide > before * 1.6 && wide < before * 2.4, "wobble {before} -> {wide}");
    }

    #[test]
    fn notes_moved_by_different_amounts_glide_into_each_other() {
        let rate = 48_000;
        // A held note with a short unvoiced gap in the middle.
        let mut x = voice(rate, 1.2, |_| 220.0);
        for s in &mut x[(0.55 * rate as f64) as usize..(0.62 * rate as f64) as usize] {
            *s = 0.0;
        }
        let an = analyze(&x, rate, &|| false).unwrap();
        let e = [
            Edit { start: 0.0, end: 0.3, shift: 3.0, flatten: 0.0 },
            Edit { start: 0.3, end: 0.55, shift: 0.0, flatten: 0.0 },
            Edit { start: 0.62, end: 1.2, shift: 1.0, flatten: 0.0 },
        ];
        let (target, ratio) = targets(&an, &e);
        // No step: a 3-semitone change spreads over ~90 ms, neighbouring
        // frames (5 ms) under 0.3 semitone apart, line and sound alike.
        for k in 1..target.len() {
            if !target[k].is_nan() && !target[k - 1].is_nan() {
                assert!((target[k] - target[k - 1]).abs() < 0.3, "jump at {k}: {} -> {}", target[k - 1], target[k]);
            }
            let st = |r: f32| 12.0 * r.log2();
            assert!((st(ratio[k]) - st(ratio[k - 1])).abs() < 0.3, "ratio jump at {k}");
        }
        // The middles keep their moves.
        let at = |t: f64| 12.0 * ratio[(t / an.hop) as usize].log2();
        assert!((at(0.15) - 3.0).abs() < 0.01 && at(0.43).abs() < 0.01 && (at(0.9) - 1.0).abs() < 0.01);
        // Across the short gap the move eases from 0 to 1, never back
        // to as sung in between.
        assert!(at(0.585) > 0.2 && at(0.585) < 0.8, "{}", at(0.585));
    }

    /// Measures pitch flutter on a real take: `AF2_FLUTTER=<folder>` with
    /// `v2.f32` (mono f32, 44.1 kHz) and `notes.txt` (start end shift
    /// flatten, seconds of the take). Prints the hop-to-hop pitch jitter
    /// (cents) inside edited notes, sung versus rendered, for the edits as
    /// saved, without their flatten, and with whole-semitone shifts.
    #[test]
    #[ignore]
    fn probe_real_flutter() {
        let dir = std::path::PathBuf::from(std::env::var("AF2_FLUTTER").expect("AF2_FLUTTER"));
        let raw = std::fs::read(dir.join("v2.f32")).unwrap();
        let all: Vec<f32> = raw.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let rate = 44_100u32;
        let (t0, t1) = (
            std::env::var("AF2_T0").ok().and_then(|v| v.parse().ok()).unwrap_or(91.0f64),
            std::env::var("AF2_T1").ok().and_then(|v| v.parse().ok()).unwrap_or(131.0f64),
        );
        let src = &all[(t0 * rate as f64) as usize..((t1 * rate as f64) as usize).min(all.len())];
        let notes: Vec<Edit> = std::fs::read_to_string(dir.join("notes.txt"))
            .unwrap()
            .lines()
            .filter_map(|l| {
                let v: Vec<f64> = l.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                (v.len() == 4 && v[0] >= t0 && v[1] <= t1).then(|| Edit {
                    start: v[0] - t0,
                    end: v[1] - t0,
                    shift: v[2] as f32,
                    flatten: v[3] as f32,
                })
            })
            .collect();
        let an = analyze(src, rate, &|| false).unwrap();
        // Jitter: the median of |pitch - its own ±15 ms average| in cents
        // over voiced hops of the chosen notes.
        let jitter = |a: &Analysis, pick: &dyn Fn(&Edit) -> bool| -> (f64, f64, usize) {
            let mut v = Vec::new();
            for e in notes.iter().filter(|e| pick(e)) {
                let ka = (e.start / a.hop) as usize + 4;
                let kb = ((e.end / a.hop) as usize).min(a.f0.len()).saturating_sub(4);
                for k in ka.max(3)..kb {
                    let w = &a.f0[k - 3..=k + 3];
                    if w.iter().all(|&f| f > 0.0) {
                        let m: f64 = w.iter().map(|&f| midi(f) as f64).sum::<f64>() / 7.0;
                        v.push(((midi(a.f0[k]) as f64 - m) * 100.0).abs());
                    }
                }
            }
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            if v.is_empty() { return (f64::NAN, f64::NAN, 0); }
            let p = |q: f64| v[((v.len() - 1) as f64 * q) as usize];
            (p(0.5), p(0.9), v.len())
        };
        let report = |name: &str, edits: &[Edit]| {
            let out = render(&[src], &an, edits, &|| false).unwrap();
            let b = analyze(&out[0], rate, &|| false).unwrap();
            let groups: [(&str, &dyn Fn(&Edit) -> bool); 4] = [
                ("untouched", &|e: &Edit| e.shift == 0.0 && e.flatten == 0.0),
                ("shift only", &|e: &Edit| e.shift != 0.0 && e.flatten == 0.0),
                ("flatten", &|e: &Edit| e.flatten != 0.0),
                ("all edited", &|e: &Edit| e.shift != 0.0 || e.flatten != 0.0),
            ];
            for (g, f) in groups {
                let (s, r) = (jitter(&an, f), jitter(&b, f));
                eprintln!(
                    "{name:<16} {g:<11} n {:5}  sung median {:5.2} p90 {:5.2}  rendered median {:5.2} p90 {:5.2} cents",
                    s.2, s.0, s.1, r.0, r.1
                );
            }
            if let Ok(o) = std::env::var("AF2_FLUTTER_OUT") {
                let bytes: Vec<u8> = out[0].iter().flat_map(|x| x.to_le_bytes()).collect();
                std::fs::write(std::path::Path::new(&o).join(format!("{}.f32", name.replace(' ', "_"))), bytes).unwrap();
            }
        };
        eprintln!("{} notes, {} edited", notes.len(), notes.iter().filter(|e| e.shift != 0.0 || e.flatten != 0.0).count());
        report("as saved", &notes);
        let no_flat: Vec<Edit> = notes.iter().map(|e| Edit { flatten: 0.0, ..*e }).collect();
        report("no flatten", &no_flat);
        let snapped: Vec<Edit> = notes.iter().map(|e| Edit { shift: e.shift.round(), ..*e }).collect();
        report("whole semitones", &snapped);
    }

    /// Pitch jitter (cents, median and p90) a shift adds to a steady
    /// vowel with a slow vibrato, for several shifts.
    #[test]
    #[ignore]
    fn probe_synthetic_flutter() {
        let rate = 44_100;
        let x = vowel(rate, 4.0, |t| 220.0 * 2f64.powf(0.3 / 12.0 * (std::f64::consts::TAU * 5.0 * t).sin()));
        let an = analyze(&x, rate, &|| false).unwrap();
        let jit = |a: &Analysis| {
            let mut v = Vec::new();
            for k in 60..a.f0.len() - 60 {
                let w = &a.f0[k - 3..=k + 3];
                if w.iter().all(|&f| f > 0.0) {
                    let m: f64 = w.iter().map(|&f| midi(f) as f64).sum::<f64>() / 7.0;
                    v.push(((midi(a.f0[k]) as f64 - m) * 100.0).abs());
                }
            }
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            (v[v.len() / 2], v[v.len() * 9 / 10])
        };
        eprintln!("sung {:?}", jit(&an));
        for (shift, flatten) in [(0.12f32, 0.0f32), (0.5, 0.0), (1.0, 0.0), (-0.43, 0.0), (0.0, 0.5), (0.0, 1.0)] {
            let e = [Edit { start: 0.2, end: 3.8, shift, flatten }];
            let out = render(&[&x], &an, &e, &|| false).unwrap();
            let b = analyze(&out[0], rate, &|| false).unwrap();
            eprintln!("shift {shift:+.2} flatten {flatten:.1}: {:?}", jit(&b));
        }
    }
}
