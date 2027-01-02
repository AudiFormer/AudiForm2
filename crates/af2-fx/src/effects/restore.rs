// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Restoration effects written for AudiForm 2: Click Repair, Clip Repair,
//! Noise Reducer, Hiss Reducer and Room Reducer. Slot ids and control
//! keys are the ones Audiform sessions save, so their voice chains carry
//! over; the processing is our own.
//!
//! * **Click Repair** and **Clip Repair** run the finders in
//!   `af2_dsp::repair` over a sliding window (a block with some sound
//!   either side, so a fault at a block edge is still seen whole), the
//!   same code the Diagnostics panel scans with.
//! * **Noise Reducer** and **Hiss Reducer** run `af2_dsp::denoise`. The
//!   noise is a profile learned from the sound (kept in the slot's data)
//!   or followed as it plays. Hiss leaves everything under its frequency
//!   alone.
//! * **Room Reducer** estimates the reverberant tail in each frequency
//!   from what was there a moment ago, decayed at the room's rate, and
//!   turns that part down: short overlapping frames, a gain per
//!   frequency, overlap-add back.

use super::{choice, num, toggle, EffectInfo, Params, Processor};
use af2_dsp::denoise::{Denoiser, Profile, Settings, CURVE, CURVE_HZ};
use af2_dsp::repair::{self, Scratch, Span};
use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

pub const CLICK: &str = "af.click_repair";
pub const CLIP: &str = "af.clip_repair";
pub const NOISE: &str = "af.noise_reducer";
pub const HISS: &str = "af.hiss_reducer";
pub const ROOM: &str = "af.room_reducer";

pub fn click_info() -> EffectInfo {
    EffectInfo {
        id: CLICK,
        sidechain: false,
        name: "Click Repair",
        category: "Restoration",
        description: "Smooths over clicks, pops and lip smacks: finds tiny jumps in the waveform and redraws them from the sound around them.",
        params: vec![
            num("sensitivity", "Sensitivity", "%", 0.0, 100.0, 50.0, 1.0),
            num("width", "Max click length", "ms", 0.1, 3.0, 1.0, 0.1),
        ],
    }
}

pub fn clip_info() -> EffectInfo {
    EffectInfo {
        id: CLIP,
        sidechain: false,
        name: "Clip Repair",
        category: "Restoration",
        description: "Redraws peaks a too-hot recording flattened, then brings the level down so the rebuilt peaks fit.",
        params: vec![
            num("level", "Clip threshold", "dB", -12.0, 0.0, -0.5, 0.1),
            num("longest", "Max flat length", "ms", 0.1, 10.0, 3.0, 0.1),
            num("output", "Output level", "dB", -12.0, 0.0, -3.0, 0.1),
        ],
    }
}

pub fn noise_info() -> EffectInfo {
    EffectInfo {
        id: NOISE,
        sidechain: false,
        name: "Noise Reducer",
        category: "Restoration",
        description: "Turns down steady background sound (tape hiss, fans, air conditioning, preamp noise) under music or a voice. Learn the noise from a stretch of it, or let it follow along.",
        params: vec![
            num("reduction", "Reduction", "dB", 0.0, 40.0, 12.0, 0.5),
            num("strength", "Threshold", "", 0.5, 8.0, 2.0, 0.01).log(),
            num("learn", "Learn time", "s", 0.5, 30.0, 10.0, 0.1).log(),
            num("smoothing", "Smoothing", "%", 0.0, 100.0, 50.0, 1.0),
            choice("profile", "Noise Profile", &["Adaptive", "Learned"], 0),
            toggle("removed", "Output Noise Only", false),
            num("meter", "Meter", "", 0.0, (VIEWS - 1) as f64, 0.0, 1.0).hidden(),
            toggle("tonal_link", "Link Tonal", true),
            num("tonal_reduction", "Tonal Reduction", "dB", 0.0, 40.0, 12.0, 0.5),
            num("tonal_strength", "Tonal Threshold", "", 0.5, 8.0, 2.0, 0.01).log(),
            num("low", "From", "Hz", 20.0, 12_000.0, 20.0, 1.0).log(),
            num("high", "To", "Hz", 200.0, 20_000.0, 20_000.0, 1.0).log(),
            num("release", "Release", "ms", 0.0, 1000.0, 0.0, 1.0),
            num("knee", "Knee", "%", 0.0, 100.0, 50.0, 1.0),
            num("whitening", "Whitening", "%", 0.0, 100.0, 0.0, 1.0),
            choice("fft", "FFT Size", &["2048", "4096", "8192"], 1),
            toggle("stereo_link", "Stereo Link", true),
            num("curve1", "Curve 1", "dB", -20.0, 20.0, 0.0, 0.1),
            num("curve2", "Curve 2", "dB", -20.0, 20.0, 0.0, 0.1),
            num("curve3", "Curve 3", "dB", -20.0, 20.0, 0.0, 0.1),
            num("curve4", "Curve 4", "dB", -20.0, 20.0, 0.0, 0.1),
            num("curve5", "Curve 5", "dB", -20.0, 20.0, 0.0, 0.1),
            num("curve6", "Curve 6", "dB", -20.0, 20.0, 0.0, 0.1),
            num("curve7", "Curve 7", "dB", -20.0, 20.0, 0.0, 0.1),
            num("curve8", "Curve 8", "dB", -20.0, 20.0, 0.0, 0.1),
            // (Added later: at the end, and each starts out as it was before
            // there was a control for it.)
            num("curve1_hz", "Curve 1 Frequency", "Hz", 20.0, 20_000.0, 60.0, 1.0).log(),
            num("curve2_hz", "Curve 2 Frequency", "Hz", 20.0, 20_000.0, 150.0, 1.0).log(),
            num("curve3_hz", "Curve 3 Frequency", "Hz", 20.0, 20_000.0, 400.0, 1.0).log(),
            num("curve4_hz", "Curve 4 Frequency", "Hz", 20.0, 20_000.0, 1000.0, 1.0).log(),
            num("curve5_hz", "Curve 5 Frequency", "Hz", 20.0, 20_000.0, 2500.0, 1.0).log(),
            num("curve6_hz", "Curve 6 Frequency", "Hz", 20.0, 20_000.0, 5000.0, 1.0).log(),
            num("curve7_hz", "Curve 7 Frequency", "Hz", 20.0, 20_000.0, 9000.0, 1.0).log(),
            num("curve8_hz", "Curve 8 Frequency", "Hz", 20.0, 20_000.0, 15_000.0, 1.0).log(),
            choice("tracking", "Tracking", &["Slow", "Fast"], 0),
            choice("quality", "Quality", &["Standard", "Higher"], 0),
        ],
    }
}

/// The reduction curve's controls, in the order of `CURVE_HZ`.
pub const CURVE_KEYS: [&str; CURVE] =
    ["curve1", "curve2", "curve3", "curve4", "curve5", "curve6", "curve7", "curve8"];
/// And where each of its points sits.
pub const CURVE_HZ_KEYS: [&str; CURVE] = [
    "curve1_hz", "curve2_hz", "curve3_hz", "curve4_hz", "curve5_hz", "curve6_hz", "curve7_hz", "curve8_hz",
];

/// The points (Hz, dB) from the lowest to the highest: a control moved by
/// automation or typed in may have passed its neighbour.
pub fn curve_points(get: impl Fn(&str) -> Option<f64>) -> ([f32; CURVE], [f32; CURVE]) {
    let mut p: [(f32, f32); CURVE] = std::array::from_fn(|k| {
        let hz = get(CURVE_HZ_KEYS[k]).map_or(CURVE_HZ[k], |v| v as f32);
        (hz, get(CURVE_KEYS[k]).unwrap_or(0.0) as f32)
    });
    p.sort_by(|a, b| a.0.total_cmp(&b.0));
    (p.map(|v| v.0), p.map(|v| v.1))
}

/// How many times the usual frame the `fft` control asks for.
pub fn fft_times(v: f64) -> f64 {
    2f64.powf(v.round().clamp(0.0, 2.0) - 1.0)
}

pub fn hiss_info() -> EffectInfo {
    EffectInfo {
        id: HISS,
        sidechain: false,
        name: "Hiss Reducer",
        category: "Restoration",
        description: "Turns down hiss in the top end only, leaving the body of the voice untouched.",
        params: vec![
            num("reduction", "Reduction", "dB", 0.0, 40.0, 10.0, 0.5),
            num("strength", "Threshold", "", 0.5, 8.0, 2.0, 0.01).log(),
            num("freq", "Above", "Hz", 1000.0, 12_000.0, 3000.0, 10.0).log(),
            num("learn", "Learn time", "s", 0.5, 30.0, 10.0, 0.1).log(),
            choice("profile", "Noise Profile", &["Adaptive", "Learned"], 0),
            toggle("removed", "Output Noise Only", false),
            num("meter", "Meter", "", 0.0, (VIEWS - 1) as f64, 0.0, 1.0).hidden(),
        ],
    }
}

pub fn room_info() -> EffectInfo {
    EffectInfo {
        id: ROOM,
        sidechain: false,
        name: "Room Reducer",
        category: "Restoration",
        description: "Pulls back the ring of a bare room after each word, so a voice recorded at a distance sounds closer.",
        params: vec![
            num("amount", "Amount", "%", 0.0, 100.0, 50.0, 1.0),
            num("decay", "Room decay", "s", 0.1, 3.0, 0.6, 0.01).log(),
            num("reduction", "Reduction limit", "dB", 0.0, 30.0, 12.0, 0.5),
        ],
    }
}

// ------------------------------------------------------ block repair

/// Runs a fix over a sliding window of each channel: `CTX` samples of
/// context, a `BLOCK` to put out, `CTX` samples of look-ahead.
const BLOCK: usize = 2048;
const CTX: usize = 256;
const WIN: usize = CTX + BLOCK + CTX;

enum Fix {
    Click { sensitivity: f32, longest: usize },
    Clip { level: f32, longest: usize, out_gain: f32 },
}

pub struct BlockRepair {
    rate: u32,
    fix: Fix,
    hist: [Vec<f32>; 2],
    /// How many new samples have come in since the last window ran.
    filled: usize,
    /// The finished block being played out, and where we are in it.
    out: [Vec<f32>; 2],
    pos: usize,
    scr: Scratch,
}

impl BlockRepair {
    fn new(fix: Fix, rate: u32) -> Self {
        Self {
            rate,
            fix,
            hist: [vec![0.0; WIN], vec![0.0; WIN]],
            filled: 0,
            out: [vec![0.0; BLOCK], vec![0.0; BLOCK]],
            pos: 0,
            scr: Scratch::with_capacity(WIN),
        }
    }

    pub fn click(p: &Params, rate: u32) -> Self {
        let mut s = Self::new(
            Fix::Click {
                sensitivity: 0.0,
                longest: 1,
            },
            rate,
        );
        s.set(p);
        s
    }

    pub fn clip(p: &Params, rate: u32) -> Self {
        let mut s = Self::new(
            Fix::Clip {
                level: 1.0,
                longest: 1,
                out_gain: 1.0,
            },
            rate,
        );
        s.set(p);
        s
    }

    fn samples(&self, ms: f64) -> usize {
        ((ms / 1000.0) * self.rate as f64).ceil().max(1.0) as usize
    }

    fn set(&mut self, p: &Params) {
        self.fix = match self.fix {
            Fix::Click { .. } => Fix::Click {
                sensitivity: p.get("sensitivity") as f32,
                longest: self.samples(p.get("width")).min(CTX - 8),
            },
            Fix::Clip { .. } => Fix::Clip {
                level: 10f32.powf(p.get("level") as f32 / 20.0),
                longest: self.samples(p.get("longest")).min(CTX - 8),
                out_gain: 10f32.powf(p.get("output") as f32 / 20.0),
            },
        };
    }

    fn run_window(&mut self) {
        for c in 0..2 {
            let h = &mut self.hist[c];
            match self.fix {
                Fix::Click {
                    sensitivity,
                    longest,
                } => repair::find_clicks_into(h, sensitivity, longest, &mut self.scr),
                Fix::Clip { level, longest, .. } => {
                    repair::find_clipped_into(h, level, longest, &mut self.scr.spans)
                }
            }
            for i in 0..self.scr.spans.len() {
                let s: Span = self.scr.spans[i];
                // Faults reaching into the played context are left as
                // they went out.
                if s.start >= 2 {
                    repair::fill(h, s);
                }
            }
            let g = match self.fix {
                Fix::Clip { out_gain, .. } => out_gain,
                Fix::Click { .. } => 1.0,
            };
            for (o, v) in self.out[c].iter_mut().zip(&h[CTX..CTX + BLOCK]) {
                *o = v * g;
            }
            h.copy_within(BLOCK.., 0);
        }
        self.pos = 0;
    }
}

impl Processor for BlockRepair {
    fn process(&mut self, buf: &mut [f32]) {
        for f in buf.as_chunks_mut::<2>().0 {
            let at = 2 * CTX + self.filled;
            self.hist[0][at] = f[0];
            self.hist[1][at] = f[1];
            f[0] = self.out[0][self.pos];
            f[1] = self.out[1][self.pos];
            self.pos += 1;
            self.filled += 1;
            if self.filled == BLOCK {
                self.filled = 0;
                self.run_window();
            }
        }
    }

    fn latency(&self) -> usize {
        BLOCK + CTX
    }

    fn reset(&mut self) {
        for c in 0..2 {
            self.hist[c].fill(0.0);
            self.out[c].fill(0.0);
        }
        self.filled = 0;
        self.pos = 0;
    }

    fn update(&mut self, p: &Params) -> bool {
        self.set(p);
        true
    }
}

// --------------------------------------------------- spectral engine

/// The Room Reducer's settings as the engine uses them.
#[derive(Default)]
struct Room {
    amount: f32,
    /// Power decay over the look-back distance.
    decay: f32,
    floor: f32,
}

/// Frames back the room tail is predicted from.
const ROOM_BACK: usize = 4;

struct Chan {
    inp: Vec<f32>,
    acc: Vec<f32>,
    /// Smoothed power per bin.
    pow: Vec<f32>,
    gain: Vec<f32>,
    /// Recent power spectra (room look-back), a ring.
    past: Vec<Vec<f32>>,
}

pub struct Spectral {
    rate: u32,
    size: usize,
    hop: usize,
    room: Room,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    win: Vec<f32>,
    ch: [Chan; 2],
    frame: Vec<f32>,
    spec: Vec<Complex32>,
    scratch_f: Vec<Complex32>,
    scratch_i: Vec<Complex32>,
    /// Samples since the last frame.
    count: usize,
    past_at: usize,
}

impl Spectral {
    fn new(rate: u32) -> Self {
        let size = if rate > 64_000 { 4096 } else { 2048 };
        let hop = size / 4;
        let bins = size / 2 + 1;
        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(size);
        let inv = planner.plan_fft_inverse(size);
        // sqrt-Hann on both sides: together a Hann, which sums to 2 at 75% overlap.
        let win: Vec<f32> = (0..size)
            .map(|i| {
                (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / size as f32).cos()).sqrt()
            })
            .collect();
        let chan = || Chan {
            inp: vec![0.0; size],
            acc: vec![0.0; size],
            pow: vec![0.0; bins],
            gain: vec![1.0; bins],
            past: vec![vec![0.0; bins]; ROOM_BACK],
        };
        Self {
            rate,
            size,
            hop,
            room: Room::default(),
            scratch_f: fwd.make_scratch_vec(),
            scratch_i: inv.make_scratch_vec(),
            fwd,
            inv,
            win,
            ch: [chan(), chan()],
            frame: vec![0.0; size],
            spec: vec![Complex32::new(0.0, 0.0); bins],
            count: 0,
            past_at: 0,
        }
    }

    pub fn room(p: &Params, rate: u32) -> Self {
        let mut s = Self::new(rate);
        s.set_room(p);
        s
    }

    fn set_room(&mut self, p: &Params) {
        // The tail falls 60 dB over the decay time; over the look-back
        // distance its power falls by this much.
        let back_s = (ROOM_BACK * self.hop) as f64 / self.rate as f64;
        let decay = 10f64.powf(-6.0 * back_s / p.get("decay").max(0.05)) as f32;
        self.room = Room {
            amount: (p.get("amount") / 100.0) as f32,
            decay,
            floor: 10f32.powf(-(p.get("reduction") as f32) / 20.0),
        };
    }

    fn run_frame(&mut self) {
        let size = self.size;
        let bins = size / 2 + 1;
        for c in 0..2 {
            for i in 0..size {
                self.frame[i] = self.ch[c].inp[i] * self.win[i];
            }
            if self
                .fwd
                .process_with_scratch(&mut self.frame, &mut self.spec, &mut self.scratch_f)
                .is_err()
            {
                return;
            }
            let ch = &mut self.ch[c];
            for b in 0..bins {
                let pw = self.spec[b].norm_sqr();
                // A band gone silent is zero, not a denormal: x 0.6 rounds
                // the smallest one back to itself, so it stuck there and
                // every frame after worked on a thousand denormals.
                ch.pow[b] = super::flush(pw + (ch.pow[b] - pw) * 0.6);
            }
            let Room { amount, decay, floor } = self.room;
            let back = &ch.past[self.past_at % ROOM_BACK];
            for b in 0..bins {
                let tail = amount * decay * back[b];
                let p = ch.pow[b].max(1e-20);
                let g = (1.0 - tail / p).max(floor);
                ch.gain[b] = g + (ch.gain[b] - g) * 0.3;
            }
            ch.past[self.past_at % ROOM_BACK].copy_from_slice(&ch.pow);
            for b in 0..bins {
                self.spec[b] *= ch.gain[b];
            }
            self.spec[0].im = 0.0;
            self.spec[bins - 1].im = 0.0;
            if self
                .inv
                .process_with_scratch(&mut self.spec, &mut self.frame, &mut self.scratch_i)
                .is_err()
            {
                return;
            }
            let norm = 1.0 / (size as f32 * 2.0);
            for i in 0..size {
                ch.acc[i] += self.frame[i] * self.win[i] * norm;
            }
        }
        self.past_at += 1;
    }
}

impl Processor for Spectral {
    fn process(&mut self, buf: &mut [f32]) {
        let (size, hop) = (self.size, self.hop);
        for f in buf.as_chunks_mut::<2>().0 {
            let at = size - hop + self.count;
            for c in 0..2 {
                self.ch[c].inp[at] = f[c];
                f[c] = self.ch[c].acc[self.count];
            }
            self.count += 1;
            if self.count == hop {
                self.count = 0;
                for c in 0..2 {
                    let ch = &mut self.ch[c];
                    ch.acc.copy_within(hop.., 0);
                    ch.acc[size - hop..].fill(0.0);
                }
                self.run_frame();
                for c in 0..2 {
                    self.ch[c].inp.copy_within(hop.., 0);
                }
            }
        }
    }

    fn latency(&self) -> usize {
        self.size
    }

    fn reset(&mut self) {
        for ch in &mut self.ch {
            ch.inp.fill(0.0);
            ch.acc.fill(0.0);
            ch.gain.fill(1.0);
            for p in &mut ch.past {
                p.fill(0.0);
            }
        }
        self.count = 0;
    }

    fn update(&mut self, p: &Params) -> bool {
        self.set_room(p);
        true
    }
}

// ------------------------------------------------- noise and hiss

/// The live pictures there are to go round (0 is nobody's).
pub const VIEWS: usize = 64;
/// Bands in a picture.
pub const BANDS: usize = 128;

/// The middle of band `k` of a picture, in Hz.
pub fn band_hz(k: f64) -> f64 {
    30.0 * (20_000.0f64 / 30.0).powf(k / (BANDS - 1) as f64)
}

/// What a reducer hears, puts out and takes for noise right now: dBFS per
/// band, written by the audio thread and read by the window.
pub struct View {
    before: [AtomicU32; BANDS],
    after: [AtomicU32; BANDS],
    noise: [AtomicU32; BANDS],
    beat: AtomicU32,
}

#[derive(Clone)]
pub struct Reading {
    pub before: [f32; BANDS],
    pub after: [f32; BANDS],
    pub noise: [f32; BANDS],
    /// Counts up with every frame.
    pub beat: u32,
}

impl View {
    pub fn read(&self) -> Reading {
        let all = |a: &[AtomicU32; BANDS]| std::array::from_fn(|k| f32::from_bits(a[k].load(Relaxed)));
        Reading {
            before: all(&self.before),
            after: all(&self.after),
            noise: all(&self.noise),
            beat: self.beat.load(Relaxed),
        }
    }
}

/// Picture `k` (the slot's hidden `meter` value). The first call makes
/// them all: building a processor does, off the audio thread.
pub fn view(k: usize) -> &'static View {
    static ALL: OnceLock<Vec<View>> = OnceLock::new();
    let quiet = || std::array::from_fn(|_| AtomicU32::new((-200.0f32).to_bits()));
    let all = ALL.get_or_init(|| {
        let one = || View { before: quiet(), after: quiet(), noise: quiet(), beat: AtomicU32::new(0) };
        (0..VIEWS).map(|_| one()).collect()
    });
    &all[k.min(VIEWS - 1)]
}

/// A learned noise, as the slot's data keeps it: hundredths of a dB per
/// Hz, a list per channel.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    noise_rate: u32,
    noise: Vec<Vec<i16>>,
}

/// The slot data for a learned noise.
pub fn profile_json(chans: &[Profile]) -> String {
    let cb = |v: &f32| (1000.0 * v.max(1e-30).log10()).round().clamp(-30_000.0, 30_000.0) as i16;
    let s = Saved {
        noise_rate: chans.first().map_or(0, |p| p.rate),
        noise: chans.iter().take(2).map(|p| p.density.iter().map(cb).collect()).collect(),
    };
    serde_json::to_string(&s).unwrap_or_default()
}

/// The noise in a slot's data (none when it has none, or is broken).
pub fn profile_of(data: Option<&str>) -> Vec<Profile> {
    let Some(s) = data.and_then(|d| serde_json::from_str::<Saved>(d).ok()) else {
        return Vec::new();
    };
    if s.noise_rate == 0 || s.noise.iter().any(|n| n.len() < 2 || n.len() > 1 << 16) {
        return Vec::new();
    }
    let hz = |v: &i16| 10f32.powf(f32::from(*v) / 1000.0);
    s.noise
        .iter()
        .map(|n| Profile { density: n.iter().map(hz).collect(), rate: s.noise_rate })
        .collect()
}

pub struct Reducer {
    ch: [Denoiser; 2],
    learned: Vec<Profile>,
    /// Whether the learned noise is in use.
    using: bool,
    view: &'static View,
    shown: bool,
    /// The bins of each band of the picture.
    bands: Vec<(usize, usize)>,
    size: usize,
    usual: usize,
    link: bool,
}

impl Reducer {
    pub fn new(p: &Params, rate: u32, data: Option<&str>) -> Self {
        let set = Self::settings(p);
        let usual = af2_dsp::denoise::size_for(rate.max(1));
        let size = Self::size(p, usual);
        let bin = |k: f64| (band_hz(k) * size as f64 / f64::from(rate.max(1))).round() as usize;
        let mut s = Reducer {
            ch: [Denoiser::sized(rate, size, set), Denoiser::sized(rate, size, set)],
            learned: profile_of(data),
            using: false,
            view: view(0),
            shown: false,
            bands: (0..BANDS)
                .map(|k| (bin(k as f64 - 0.5), bin(k as f64 + 0.5)))
                .map(|(a, b)| (a.min(size / 2), b.max(a + 1).min(size / 2 + 1)))
                .collect(),
            size,
            usual,
            link: false,
        };
        s.update(p);
        s
    }

    /// A control only one of the two effects has.
    fn find(p: &Params, k: &str) -> Option<f64> {
        p.values().find(|v| v.0 == k).map(|v| v.1)
    }

    fn size(p: &Params, usual: usize) -> usize {
        (usual as f64 * Self::find(p, "fft").map_or(1.0, fft_times)) as usize
    }

    fn settings(p: &Params) -> Settings {
        let find = |k: &str| Self::find(p, k);
        let share = |k: &str, d: f32| find(k).map_or(d, |v| (v / 100.0) as f32);
        let over = |v: f64| 10.0 * (v.max(0.1) / 2.0).log10() as f32;
        let (reduction, strength) = (p.get("reduction"), p.get("strength"));
        let apart = find("tonal_link").is_some_and(|v| v < 0.5);
        let tonal = |k: &str, same: f64| find(k).filter(|_| apart).unwrap_or(same);
        let low = find("freq").or(find("low")).unwrap_or(0.0);
        let (curve_hz, curve) = curve_points(find);
        Settings {
            reduction_db: reduction as f32,
            threshold_db: over(strength),
            tonal_reduction_db: tonal("tonal_reduction", reduction) as f32,
            tonal_threshold_db: over(tonal("tonal_strength", strength)),
            smoothing: share("smoothing", 0.5),
            // (At its end, a range control is open.)
            above_hz: if low <= 20.5 { 0.0 } else { low as f32 },
            below_hz: find("high").filter(|v| *v < 19_950.0).unwrap_or(0.0) as f32,
            release_ms: find("release").unwrap_or(0.0) as f32,
            knee: share("knee", 0.5),
            whitening: share("whitening", 0.0),
            curve,
            curve_hz,
            learn_s: p.get("learn") as f32,
            track: find("tracking").is_some_and(|v| v >= 0.5),
            fine: find("quality").is_some_and(|v| v >= 0.5),
            removed: p.get("removed") >= 0.5,
        }
    }

    fn show(view: &View, bands: &[(usize, usize)], a: &Denoiser, b: &Denoiser) {
        let (l, r) = (a.spectra(), b.spectra());
        let put = |to: &[AtomicU32; BANDS], a: &[f32], b: &[f32]| {
            for (o, (from, end)) in to.iter().zip(bands) {
                let most = |x: &[f32]| x[*from..*end].iter().fold(0.0f32, |m, v| m.max(*v));
                let db = 10.0 * (most(a).max(most(b)) / l.3).max(1e-20).log10();
                o.store(db.to_bits(), Relaxed);
            }
        };
        put(&view.before, l.0, r.0);
        put(&view.after, l.1, r.1);
        put(&view.noise, l.2, r.2);
        view.beat.fetch_add(1, Relaxed);
    }
}

impl Processor for Reducer {
    fn process(&mut self, buf: &mut [f32]) {
        let [a, b] = &mut self.ch;
        for f in buf.as_chunks_mut::<2>().0 {
            let [l, r] = f;
            let worked = if self.link {
                Denoiser::tick_pair(a, b, l, r)
            } else {
                b.tick(r);
                a.tick(l)
            };
            if worked && self.shown {
                Self::show(self.view, &self.bands, a, b);
            }
        }
    }

    fn latency(&self) -> usize {
        self.ch[0].latency()
    }

    fn reset(&mut self) {
        // The learned noise is kept: a seek does not change the room.
        self.ch.iter_mut().for_each(Denoiser::reset);
    }

    fn update(&mut self, p: &Params) -> bool {
        // Another frame size is another processor.
        if Self::size(p, self.usual) != self.size {
            return false;
        }
        self.link = Self::find(p, "stereo_link").is_some_and(|v| v >= 0.5);
        let mut set = Self::settings(p);
        set.track &= p.get("profile") < 0.5 || self.learned.is_empty();
        // (Following quickly starts from what was learned, if anything was.)
        let using = (p.get("profile") >= 0.5 || set.track) && !self.learned.is_empty();
        for (c, d) in self.ch.iter_mut().enumerate() {
            d.set(set);
            if using != self.using {
                d.set_profile(self.learned.get(c).or(self.learned.first()).filter(|_| using));
            }
        }
        self.using = using;
        let k = p.get("meter").round().max(0.0) as usize;
        self.shown = k > 0;
        self.view = view(k);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build, params_from};

    fn rng(seed: u32) -> impl FnMut() -> f32 {
        let mut s = seed;
        move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s as f32 / u32::MAX as f32) * 2.0 - 1.0
        }
    }

    fn fx(id: &str, set: &[(&str, f64)]) -> Box<dyn Processor> {
        let pairs: Vec<(String, f64)> = set.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        build(id, 48_000, &params_from(id, &pairs).unwrap()).unwrap()
    }

    fn run(p: &mut Box<dyn Processor>, buf: &mut [f32]) {
        for b in buf.chunks_mut(512) {
            p.process(b);
        }
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|s| s * s).sum::<f32>() / v.len().max(1) as f32).sqrt()
    }

    fn sine(frames: usize, hz: f32, amp: f32) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let v = (2.0 * std::f32::consts::PI * hz * i as f32 / 48_000.0).sin() * amp;
                [v, v]
            })
            .collect()
    }

    #[test]
    fn click_repair_removes_a_click_and_keeps_the_timing() {
        let mut p = fx(CLICK, &[]);
        let lat = p.latency();
        let clean = sine(48_000, 220.0, 0.3);
        let mut b = clean.clone();
        for k in 0..4 {
            b[2 * (20_000 + k)] += 0.7 * if k % 2 == 0 { 1.0 } else { -1.0 };
            b[2 * (20_000 + k) + 1] += 0.7 * if k % 2 == 0 { 1.0 } else { -1.0 };
        }
        run(&mut p, &mut b);
        let err = (19_900..20_100)
            .map(|i| (b[2 * (i + lat)] - clean[2 * i]).abs())
            .fold(0.0, f32::max);
        assert!(err < 0.03, "{err}");
    }

    #[test]
    fn clip_repair_rebuilds_peaks_and_lowers_the_level() {
        let mut p = fx(CLIP, &[("output", -6.0)]);
        let mut b: Vec<f32> = sine(48_000, 100.0, 1.3)
            .into_iter()
            .map(|s| s.clamp(-1.0, 1.0))
            .collect();
        run(&mut p, &mut b);
        let peak = b[20_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        // Rebuilt above 1.0, then lowered 6 dB.
        assert!(peak > 0.55 && peak < 0.75, "{peak}");
    }

    #[test]
    fn noise_reducer_turns_down_steady_noise_but_keeps_the_voice() {
        let mut r = rng(7);
        let frames = 48_000 * 5;
        let noise: Vec<f32> = (0..frames).flat_map(|_| {
            let v = r() * 0.01;
            [v, v]
        }).collect();
        // Noise alone: quieter after the learn time.
        let mut p = fx(NOISE, &[("reduction", 20.0)]);
        let mut b = noise.clone();
        run(&mut p, &mut b);
        let tail = 2 * 48_000 * 3;
        assert!(rms(&b[tail..]) < rms(&noise[tail..]) * 0.4, "{} vs {}", rms(&b[tail..]), rms(&noise[tail..]));
        // Speech-like bursts (a tone in syllables) over the noise come
        // through nearly whole. A steady tone would count as background.
        let tone: Vec<f32> = sine(frames, 440.0, 0.3)
            .chunks(2)
            .enumerate()
            .flat_map(|(i, f)| {
                let on = (i % 16_800) < 9_600;
                if on { [f[0], f[1]] } else { [0.0, 0.0] }
            })
            .collect();
        let mut p = fx(NOISE, &[("reduction", 20.0)]);
        let mut mixed: Vec<f32> = tone.iter().zip(&noise).map(|(a, b)| a + b).collect();
        run(&mut p, &mut mixed);
        let ratio = rms(&mixed[tail..]) / rms(&tone[tail..]);
        assert!((ratio - 1.0).abs() < 0.1, "{ratio}");
    }

    /// The range, the curve and the noise's own tones each do their part.
    #[test]
    fn noise_reducer_works_where_it_is_told() {
        let frames = 48_000 * 4;
        let mut r = rng(5);
        // Noise with a whine in it.
        let x: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let w = (std::f32::consts::TAU * 3000.0 * i as f32 / 48_000.0).sin() * 0.01;
                [r() * 0.01 + w, r() * 0.01 + w]
            })
            .collect();
        let left: Vec<f32> = x.iter().step_by(2).copied().collect();
        let data = profile_json(&[Profile::learn(&left, 48_000)]);
        // The level near `hz` after, against before.
        let change = |set: &[(&str, f64)], hz: f32| {
            let mut set = set.to_vec();
            set.push(("profile", 1.0));
            let pairs: Vec<(String, f64)> = set.iter().map(|(k, v)| (k.to_string(), *v)).collect();
            let mut p = crate::build_with(NOISE, 48_000, &params_from(NOISE, &pairs).unwrap(), Some(&data), None).unwrap();
            let mut y = x.clone();
            run(&mut p, &mut y);
            let level = |v: &[f32]| {
                let out: Vec<f32> = v.iter().step_by(2).copied().collect();
                let d = Profile::learn(&out[96_000..180_000], 48_000).density;
                let k = (hz * 2.0 * (d.len() - 1) as f32 / 48_000.0).round() as usize;
                10.0 * d[k - 3..k + 4].iter().sum::<f32>().log10()
            };
            level(&y) - level(&x)
        };
        let near = |got: f32, want: f32, what: &str| assert!((got - want).abs() < 1.5, "{what}: {got} for {want}");
        let base = [("reduction", 20.0)];
        near(change(&base, 1000.0), -20.0, "all of it");
        near(change(&base, 3000.0), -20.0, "the whine too");
        let apart = [("reduction", 6.0), ("tonal_link", 0.0), ("tonal_reduction", 30.0)];
        near(change(&apart, 1000.0), -6.0, "the hiss lightly");
        near(change(&apart, 3000.0), -30.0, "the whine hard");
        let range = [("reduction", 20.0), ("low", 2000.0), ("high", 9000.0)];
        near(change(&range, 1000.0), 0.0, "under the range");
        near(change(&range, 5000.0), -20.0, "in it");
        near(change(&range, 12_000.0), 0.0, "over it");
        near(change(&[("reduction", 12.0), ("curve4", 10.0)], 1000.0), -22.0, "the curve");
        // Its point moved up to 6 kHz takes the change along.
        let moved = [("reduction", 12.0), ("curve6", 10.0), ("curve6_hz", 6500.0), ("curve7", 10.0)];
        near(change(&moved, 7500.0), -22.0, "a moved point");
        near(change(&moved, 2500.0), -12.0, "and what it left");
        near(change(&[("reduction", 20.0), ("quality", 1.0)], 1000.0), -20.0, "the higher quality");
        for fft in [0.0, 2.0] {
            near(change(&[("reduction", 20.0), ("fft", fft)], 1000.0), -20.0, "another frame size");
        }
    }

    /// A session from before the curve's points could be moved holds fewer
    /// values, and gets the curve, tracking and quality it had.
    #[test]
    fn what_came_later_begins_as_it_was() {
        let i = noise_info();
        let old = i.params.iter().position(|p| p.key == "curve8").unwrap();
        for (k, p) in i.params.iter().enumerate() {
            let later = CURVE_HZ_KEYS.contains(&p.key) || ["tracking", "quality"].contains(&p.key);
            assert_eq!(later, k > old, "{}", p.key);
        }
        let set = Reducer::settings(&params_from(NOISE, &[]).unwrap());
        assert_eq!(set, Settings { curve_hz: CURVE_HZ, ..Default::default() });
        assert!(!set.track && !set.fine);
        // Points that passed each other still make a curve.
        let (hz, db) = curve_points(|k| match k {
            "curve1_hz" => Some(500.0),
            "curve1" => Some(3.0),
            _ => None,
        });
        assert!(hz.is_sorted());
        assert_eq!((hz[2], db[2]), (500.0, 3.0));
    }

    #[test]
    fn hiss_reducer_leaves_the_lows_alone() {
        let frames = 48_000 * 4;
        let mut r = rng(3);
        let low = sine(frames, 200.0, 0.2);
        let mut p = fx(HISS, &[("freq", 3000.0), ("reduction", 30.0)]);
        let mut b: Vec<f32> = low.iter().map(|s| s + r() * 0.003).collect();
        run(&mut p, &mut b);
        let tail = 2 * 48_000 * 3;
        let ratio = rms(&b[tail..]) / rms(&low[tail..]);
        assert!((ratio - 1.0).abs() < 0.05, "{ratio}");
    }

    #[test]
    fn room_reducer_shortens_a_tail() {
        // A burst, then a decaying tone (the room) after it.
        let frames = 48_000;
        let mut b = vec![0.0f32; frames * 2];
        for i in 0..frames {
            let t = i as f32 / 48_000.0;
            let env = if i < 9600 { 1.0 } else { (-(t - 0.2) * 8.0).exp() };
            let v = (2.0 * std::f32::consts::PI * 500.0 * t).sin() * 0.4 * env;
            b[2 * i] = v;
            b[2 * i + 1] = v;
        }
        let dry = b.clone();
        let mut p = fx(ROOM, &[("amount", 100.0), ("decay", 0.8)]);
        let lat = p.latency();
        run(&mut p, &mut b);
        let tail = |v: &[f32], off: usize| rms(&v[2 * (14_400 + off)..2 * (24_000 + off)]);
        assert!(tail(&b, lat) < tail(&dry, 0) * 0.8, "{} vs {}", tail(&b, lat), tail(&dry, 0));
    }
}
