// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Loudness and level statistics. Integrated loudness follows
//! ITU-R BS.1770-4: K-weighting, 400 ms blocks with 75 % overlap, an
//! absolute gate at -70 LUFS and a relative gate 10 LU below.

use crate::biquad::Biquad;
use crate::resample::resample_channel;
use af2_core::AudioBuffer;
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub integrated_lufs: Option<f64>,
    pub sample_peak_db: f64,
    /// Estimated by 4x oversampling.
    pub true_peak_db: f64,
    pub rms_db: f64,
    pub dc_offset: f64,
    pub duration: f64,
    /// Loudness range (EBU Tech 3342), LU.
    pub loudness_range: Option<f64>,
    /// The loudest 400 ms window, LUFS.
    pub max_momentary: Option<f64>,
    /// The loudest 3 s window, LUFS.
    pub max_short_term: Option<f64>,
}

/// The two K-weighting stages for sample rate `fs`. Constants are the
/// published BS.1770 filter design values, kept at full precision.
#[allow(clippy::excessive_precision, clippy::inconsistent_digit_grouping)]
fn k_weighting(fs: f64) -> [Biquad; 2] {
    // Stage 1: high shelf, about +4 dB above 1.5 kHz.
    let (f0, g, q) = (
        1681.974_450_955_533,
        3.999_843_853_973_347,
        0.707_175_236_955_419_6,
    );
    let k = (PI * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad::from_coeffs(
        (vh + vb * k / q + k * k) / a0,
        2.0 * (k * k - vh) / a0,
        (vh - vb * k / q + k * k) / a0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    );
    // Stage 2: high pass near 38 Hz.
    let (f0, q) = (38.135_470_876_024_44, 0.500_327_037_323_877_3);
    let k = (PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Biquad::from_coeffs(
        1.0,
        -2.0,
        1.0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    );
    [shelf, hp]
}

/// BS.1770 weight of channel `ch` of a file of `n` channels in the usual
/// (WAV) orders: the front left, right and centre count 1.0; the
/// low-frequency channel of a 5.1-and-up bed (its fourth channel) is left
/// out; every other channel (surrounds, heights) counts 1.41 (+1.5 dB).
pub fn channel_weight(n: usize, ch: usize) -> f64 {
    let fronts = match n {
        0..=3 => return 1.0,
        4 => 2,
        _ => 3,
    };
    if ch == 3 && matches!(n, 6 | 7 | 8 | 10 | 12) {
        0.0
    } else if ch < fronts {
        1.0
    } else {
        1.41
    }
}

/// Integrated loudness in LUFS, or None when everything is gated out.
pub fn integrated_loudness(buf: &AudioBuffer) -> Option<f64> {
    let fs = buf.rate as f64;
    let block = (0.4 * fs) as usize;
    let hop = (0.1 * fs) as usize;
    if buf.frames() < block || block == 0 {
        return None;
    }
    // Each channel's squared, K-weighted signal, summed block by block
    // (only the block being summed is held).
    let n = buf.channels.len();
    let sums: Vec<Vec<f64>> = std::thread::scope(|sc| {
        let jobs: Vec<_> = buf
            .channels
            .iter()
            .map(|c| {
                sc.spawn(move || {
                    let mut f = k_weighting(fs);
                    let mut piece = [0.0f32; 4096];
                    let mut held: Vec<f64> = Vec::with_capacity(block + piece.len());
                    let mut sums = Vec::new();
                    let len = c.frames();
                    for at in (0..len).step_by(piece.len()) {
                        let k = piece.len().min(len - at);
                        c.read(at, &mut piece[..k]);
                        held.extend(piece[..k].iter().map(|&s| {
                            let a = f[0].process(s as f64);
                            let y = f[1].process(a);
                            y * y
                        }));
                        let mut from = 0;
                        while from + block <= held.len() {
                            sums.push(held[from..from + block].iter().sum::<f64>());
                            from += hop;
                        }
                        held.drain(..from);
                    }
                    sums
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap_or_default()).collect()
    });
    let count = sums.iter().map(Vec::len).min().unwrap_or(0);
    let blocks: Vec<f64> = (0..count)
        .map(|k| {
            sums.iter()
                .enumerate()
                .map(|(ch, s)| channel_weight(n, ch) * s[k] / block as f64)
                .sum()
        })
        .collect();
    let lufs = |z: f64| -0.691 + 10.0 * z.max(1e-20).log10();
    let abs: Vec<f64> = blocks.into_iter().filter(|&z| lufs(z) > -70.0).collect();
    if abs.is_empty() {
        return None;
    }
    let rel_gate = lufs(abs.iter().sum::<f64>() / abs.len() as f64) - 10.0;
    let kept: Vec<f64> = abs.into_iter().filter(|&z| lufs(z) > rel_gate).collect();
    if kept.is_empty() {
        return None;
    }
    Some(lufs(kept.iter().sum::<f64>() / kept.len() as f64))
}

/// The loudness to match a clip by: its integrated loudness, or for a
/// clip shorter than one 400 ms measuring block (a sound effect, a
/// word), its whole length taken as the one block (still gated at -70
/// LUFS). BS.1770 itself gives no reading for so short a clip, which
/// left Match Loudness doing nothing to one.
pub fn clip_loudness(buf: &AudioBuffer) -> Option<f64> {
    let fs = buf.rate as f64;
    let frames = buf.frames();
    if frames >= (0.4 * fs) as usize || frames == 0 {
        return integrated_loudness(buf);
    }
    let n = buf.channels.len();
    let z: f64 = buf
        .channels
        .iter()
        .enumerate()
        .map(|(ch, c)| {
            let mut f = k_weighting(fs);
            let sum: f64 = c
                .iter()
                .map(|&s| {
                    let a = f[0].process(s as f64);
                    let y = f[1].process(a);
                    y * y
                })
                .sum();
            channel_weight(n, ch) * sum / frames as f64
        })
        .sum();
    let l = -0.691 + 10.0 * z.max(1e-20).log10();
    (l > -70.0).then_some(l)
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-10).log10()
}

pub fn analyze(buf: &AudioBuffer) -> Stats {
    // A packed file is measured from a passing copy (it stays packed).
    let copy;
    let buf = if buf.is_packed() {
        copy = buf.plain_copy();
        &copy
    } else {
        buf
    };
    let n = (buf.frames() * buf.num_channels()).max(1) as f64;
    let mut peak = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut sum = 0.0f64;
    for c in &buf.channels {
        for &s in c {
            let s = s as f64;
            peak = peak.max(s.abs());
            sum_sq += s * s;
            sum += s;
        }
    }
    // True peak: oversample a copy of each channel by four (capped at
    // ten minutes per channel to keep the scan quick).
    let mut tp = peak;
    for c in &buf.channels {
        let take = c.len().min(buf.rate as usize * 600);
        let up = resample_channel(&c[..take], 4.0);
        tp = tp.max(up.iter().fold(0.0f64, |m, &s| m.max((s as f64).abs())));
    }
    // Range and the loudest windows, from the running meter fed the
    // whole file (a mono file as one channel, so it reads as mono).
    let mut live = LiveLoudness::new(buf.rate);
    let n_ch = buf.num_channels();
    if n_ch > 0 {
        let mut frames = Vec::with_capacity(4096);
        let len = buf.frames();
        let mut at = 0;
        while at < len {
            let end = (at + 4096).min(len);
            frames.clear();
            for i in at..end {
                let l = buf.channels[0][i];
                let r = if n_ch > 1 { buf.channels[1][i] } else { 0.0 };
                frames.push([l, r]);
            }
            live.feed(&frames);
            at = end;
        }
    }
    Stats {
        loudness_range: live.range(),
        max_momentary: live.max_momentary(),
        max_short_term: live.max_short_term(),
        integrated_lufs: integrated_loudness(buf),
        sample_peak_db: db(peak),
        true_peak_db: db(tp),
        rms_db: db((sum_sq / n).sqrt()),
        dc_offset: sum / n,
        duration: buf.duration_secs(),
    }
}

/// A running loudness meter fed a stereo stream, per ITU-R BS.1770 and
/// the EBU's meter definitions: momentary (last 400 ms), short-term
/// (last 3 s), integrated since the last reset (gated), loudness range
/// (10th to 95th percentile of gated short-term values) and the highest
/// true peak (4x oversampled).
#[derive(Debug, Clone)]
pub struct LiveLoudness {
    rate: u32,
    k: [[Biquad; 2]; 2],
    /// Frames per 100 ms step.
    step: usize,
    in_step: usize,
    acc: f64,
    /// Mean square of each 100 ms step (the last few seconds).
    steps: Vec<f64>,
    /// Momentary power at every step (the gating blocks).
    blocks: Vec<f64>,
    /// Short-term power at every step once 3 s have gone by.
    shorts: Vec<f64>,
    hist: [[f32; TP_TAPS]; 2],
    kern: [[f32; TP_TAPS]; 4],
    pub max_true_peak: f32,
}

const TP_TAPS: usize = 12;

/// 4x interpolation taps (windowed sinc), one row per phase.
fn tp_kernel() -> [[f32; TP_TAPS]; 4] {
    let mut k = [[0.0f32; TP_TAPS]; 4];
    for (p, row) in k.iter_mut().enumerate() {
        for (t, v) in row.iter_mut().enumerate() {
            let x = t as f64 - (TP_TAPS / 2) as f64 + 1.0 - p as f64 / 4.0;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { (PI * x).sin() / (PI * x) };
            let w = 0.5 + 0.5 * (PI * x / (TP_TAPS as f64 / 2.0 + 1.0)).cos();
            *v = (sinc * w) as f32;
        }
    }
    k
}

fn lufs(power: f64) -> Option<f64> {
    (power > 0.0).then(|| -0.691 + 10.0 * power.log10())
}

impl LiveLoudness {
    pub fn new(rate: u32) -> Self {
        let fs = rate.max(1) as f64;
        Self {
            rate: rate.max(1),
            k: [k_weighting(fs), k_weighting(fs)],
            step: (fs / 10.0).round().max(1.0) as usize,
            in_step: 0,
            acc: 0.0,
            steps: Vec::new(),
            blocks: Vec::new(),
            shorts: Vec::new(),
            hist: [[0.0; TP_TAPS]; 2],
            kern: tp_kernel(),
            max_true_peak: 0.0,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Starts again (integrated, range and peak forgotten).
    pub fn reset(&mut self) {
        *self = Self::new(self.rate);
    }

    fn mean(&self, n: usize) -> Option<f64> {
        (self.steps.len() >= n)
            .then(|| self.steps[self.steps.len() - n..].iter().sum::<f64>() / n as f64)
    }

    pub fn feed(&mut self, frames: &[[f32; 2]]) {
        for f in frames {
            for c in 0..2 {
                let mut y = f[c] as f64;
                for st in &mut self.k[c] {
                    y = st.process(y);
                }
                self.acc += y * y;
                let h = &mut self.hist[c];
                h.copy_within(1.., 0);
                h[TP_TAPS - 1] = f[c];
                for row in &self.kern {
                    let v: f32 = row.iter().zip(h.iter()).map(|(a, b)| a * b).sum();
                    self.max_true_peak = self.max_true_peak.max(v.abs());
                }
            }
            self.in_step += 1;
            if self.in_step == self.step {
                self.steps.push(self.acc / self.step as f64);
                self.acc = 0.0;
                self.in_step = 0;
                if let Some(m) = self.mean(4) {
                    self.blocks.push(m);
                }
                if let Some(s) = self.mean(30) {
                    self.shorts.push(s);
                }
                if self.steps.len() > 600 {
                    self.steps.drain(..300);
                }
            }
        }
    }

    pub fn momentary(&self) -> Option<f64> {
        self.mean(4).and_then(lufs)
    }

    pub fn short_term(&self) -> Option<f64> {
        self.mean(30).and_then(lufs)
    }

    pub fn integrated(&self) -> Option<f64> {
        gated(&self.blocks, 10.0).map(|(p, _)| p).and_then(lufs)
    }

    /// Loudness range in LU.
    pub fn range(&self) -> Option<f64> {
        let (_, kept) = gated(&self.shorts, 20.0)?;
        if kept.len() < 2 {
            return None;
        }
        let mut l: Vec<f64> = kept.iter().filter_map(|p| lufs(*p)).collect();
        l.sort_by(f64::total_cmp);
        let at = |q: f64| l[((l.len() - 1) as f64 * q).round() as usize];
        Some(at(0.95) - at(0.10))
    }

    /// The loudest momentary (400 ms) reading so far.
    pub fn max_momentary(&self) -> Option<f64> {
        self.blocks.iter().copied().fold(None, |m: Option<f64>, p| Some(m.map_or(p, |m| m.max(p)))).and_then(lufs)
    }

    /// The loudest short-term (3 s) reading so far.
    pub fn max_short_term(&self) -> Option<f64> {
        self.shorts.iter().copied().fold(None, |m: Option<f64>, p| Some(m.map_or(p, |m| m.max(p)))).and_then(lufs)
    }

    pub fn true_peak_db(&self) -> f64 {
        db(self.max_true_peak as f64)
    }

    /// Seconds of programme measured.
    pub fn measured_secs(&self) -> f64 {
        self.blocks.len() as f64 / 10.0
    }
}

/// Mean power of `blocks` after the absolute (-70 LUFS) gate and a
/// relative gate `rel` LU under the absolute-gated mean, with the blocks
/// kept.
fn gated(blocks: &[f64], rel: f64) -> Option<(f64, Vec<f64>)> {
    let abs = 10f64.powf((-70.0 + 0.691) / 10.0);
    let a: Vec<f64> = blocks.iter().copied().filter(|p| *p > abs).collect();
    if a.is_empty() {
        return None;
    }
    let mean = a.iter().sum::<f64>() / a.len() as f64;
    let thr = mean * 10f64.powf(-rel / 10.0);
    let kept: Vec<f64> = a.into_iter().filter(|p| *p > thr).collect();
    if kept.is_empty() {
        return None;
    }
    Some((kept.iter().sum::<f64>() / kept.len() as f64, kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_full_scale_tone_reads_0_lufs() {
        // A 0 dBFS 1 kHz sine in both channels: each channel's mean
        // square is 0.5, summed 1.0, so about 0 LUFS (the -0.691 offset
        // cancels the K-filter's gain at 1 kHz).
        let fs = 48_000;
        let mut b = AudioBuffer::new(fs, 2, fs as usize * 5);
        for c in &mut b.channels {
            for (i, s) in c.iter_mut().enumerate() {
                *s = (2.0 * PI * 1000.0 * i as f64 / fs as f64).sin() as f32;
            }
        }
        let l = integrated_loudness(&b).unwrap();
        assert!(l.abs() < 0.1, "got {l}");
    }

    #[test]
    fn file_stats_give_range_and_the_loudest_windows() {
        // 6 s at -20 dBFS then 6 s at -6 dBFS (a 1 kHz tone, mono): the
        // loudest windows read the loud half, the range spans both.
        let fs = 48_000;
        let mut b = AudioBuffer::new(fs, 1, fs as usize * 12);
        for (i, s) in b.channels[0].iter_mut().enumerate() {
            let a = if i < fs as usize * 6 { 0.1 } else { 0.501 };
            *s = (a * (2.0 * PI * 1000.0 * i as f64 / fs as f64).sin()) as f32;
        }
        let st = analyze(&b);
        let loud = st.max_short_term.unwrap();
        let quiet_to_loud = st.loudness_range.unwrap();
        // A mono -6 dBFS sine reads about -9 LUFS (mean square halves).
        assert!((loud - -9.0).abs() < 0.5, "short-term {loud}");
        assert!((st.max_momentary.unwrap() - loud).abs() < 0.5);
        assert!((quiet_to_loud - 14.0).abs() < 1.5, "range {quiet_to_loud}");
    }

    #[test]
    fn mono_tone_minus_20_db() {
        let fs = 44_100;
        let mut b = AudioBuffer::new(fs, 1, fs as usize * 4);
        let amp = 0.1; // -20 dBFS peak
        for (i, s) in b.channels[0].iter_mut().enumerate() {
            *s = (amp * (2.0 * PI * 1000.0 * i as f64 / fs as f64).sin()) as f32;
        }
        let l = integrated_loudness(&b).unwrap();
        // -20 dBFS peak sine = -23.01 dB mean square; K-weighting adds
        // about +0.69 at 1 kHz, offset by the -0.691 constant.
        assert!((l + 23.0).abs() < 0.2, "got {l}");
        let st = analyze(&b);
        assert!((st.sample_peak_db + 20.0).abs() < 0.05);
        assert!((st.rms_db + 23.01).abs() < 0.05);
    }

    #[test]
    fn silence_is_gated() {
        let b = AudioBuffer::new(48_000, 2, 48_000);
        assert!(integrated_loudness(&b).is_none());
    }

    fn noise(fs: u32, secs: usize) -> Vec<f32> {
        let mut x = 0x2545_f491u32;
        (0..fs as usize * secs)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.3
            })
            .collect()
    }

    #[test]
    fn a_bed_weighs_its_channels_and_leaves_out_the_lfe() {
        let fs = 48_000;
        let n = noise(fs, 4);
        // Noise on L of a 5.1 bed reads as noise on L of a stereo file.
        let mut st = AudioBuffer::new(fs, 2, n.len());
        st.channels[0] = af2_core::Chan::from(n.clone());
        let mut bed = AudioBuffer::new(fs, 6, n.len());
        bed.channels[0] = af2_core::Chan::from(n.clone());
        let a = integrated_loudness(&st).unwrap();
        let b = integrated_loudness(&bed).unwrap();
        assert!((a - b).abs() < 0.01, "{a} {b}");
        // The LFE changes nothing.
        bed.channels[3] = af2_core::Chan::from(n.clone());
        assert!((integrated_loudness(&bed).unwrap() - b).abs() < 0.01);
        // A surround counts 1.5 dB more than a front speaker.
        let mut sur = AudioBuffer::new(fs, 6, n.len());
        sur.channels[4] = af2_core::Chan::from(n);
        let c = integrated_loudness(&sur).unwrap();
        assert!((c - b - 1.49).abs() < 0.05, "{c} {b}");
        assert_eq!(channel_weight(12, 8), 1.41);
        assert_eq!(channel_weight(2, 1), 1.0);
    }

    #[test]
    fn the_live_meter_agrees_with_the_file_measure() {
        let fs = 48_000;
        let tone: Vec<[f32; 2]> = (0..fs * 6)
            .map(|i| {
                let v = (2.0 * PI * 997.0 * i as f64 / fs as f64).sin() as f32 * 0.1;
                [v, v]
            })
            .collect();
        let mut m = LiveLoudness::new(fs as u32);
        for chunk in tone.chunks(1000) {
            m.feed(chunk);
        }
        let buf = AudioBuffer {
            rate: fs as u32,
            channels: vec![
                tone.iter().map(|f| f[0]).collect(),
                tone.iter().map(|f| f[1]).collect(),
            ],
        };
        let want = integrated_loudness(&buf).unwrap();
        let got = m.integrated().unwrap();
        assert!((got - want).abs() < 0.2, "{got} vs {want}");
        assert!((m.momentary().unwrap() - want).abs() < 0.2);
        assert!((m.short_term().unwrap() - want).abs() < 0.2);
        assert!(m.range().unwrap() < 0.5, "a steady tone has no range");
        assert!((m.true_peak_db() + 20.0).abs() < 0.3, "{}", m.true_peak_db());
        m.reset();
        assert!(m.integrated().is_none());
    }

    #[test]
    fn a_loud_and_quiet_programme_has_a_range() {
        let fs = 48_000;
        let mut m = LiveLoudness::new(fs as u32);
        for (amp, secs) in [(0.3f32, 10), (0.03, 10)] {
            let part: Vec<[f32; 2]> = (0..fs * secs)
                .map(|i| {
                    let v = (2.0 * PI * 500.0 * i as f64 / fs as f64).sin() as f32 * amp;
                    [v, v]
                })
                .collect();
            m.feed(&part);
        }
        let r = m.range().unwrap();
        assert!((r - 20.0).abs() < 2.5, "{r}");
    }

    #[test]
    fn a_clip_shorter_than_a_block_still_has_a_loudness() {
        let rate = 48_000;
        let sine = |secs: f64, amp: f32| AudioBuffer {
            rate,
            channels: vec![(0..(secs * rate as f64) as usize)
                .map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / rate as f32).sin() * amp)
                .collect()],
        };
        // The standard gives a short clip none; it is measured whole.
        assert_eq!(integrated_loudness(&sine(0.2, 0.5)), None);
        let short = clip_loudness(&sine(0.2, 0.5)).unwrap();
        let long = clip_loudness(&sine(2.0, 0.5)).unwrap();
        assert!((short - long).abs() < 0.3, "{short} vs {long}");
        assert_eq!(clip_loudness(&sine(0.2, 0.0)), None);
        assert_eq!(clip_loudness(&sine(0.0, 0.5)), None);
    }
}
