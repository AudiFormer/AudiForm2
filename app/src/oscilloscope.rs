// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Oscilloscope: the waveform itself, as a bench scope shows it. It shares
//! the Visualizer's tab and its audio (what is heard, after the master
//! fader; while stopped, the audio just before the playhead).
//!
//! - Time per division and level per division in 1-2-5 steps, on a 10 by 8
//!   graticule; the wheel changes them over the picture.
//! - A trigger (Auto, Normal or Single; either channel; rising or falling;
//!   a level dragged on the picture; high frequencies left out if wanted)
//!   placed between samples, so a steady tone stands still.
//! - Between samples the trace follows the band-limited wave the converter
//!   plays (sin x / x), not straight lines; zoomed out, every column shows
//!   the full peak-to-peak reach of its samples.
//! - Left and right, mid and side, mono, or X-Y.
//! - Readouts: peak to peak, RMS, DC, pitch; drag to measure.
//!
//! The beam is drawn into a float "phosphor" buffer that fades by the
//! chosen persistence. It stops repainting once nothing changes.

use std::time::{Duration, Instant};

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke};
use serde::{Deserialize, Serialize};

use crate::i18n::{mark, tr};
use crate::state::State;
use crate::visualizer::{Palette, VizPrefs, FPS, SCHEMES};

/// Seconds per division.
const TIMES: [f64; 11] = [
    20e-6, 50e-6, 100e-6, 200e-6, 500e-6, 1e-3, 2e-3, 5e-3, 10e-3, 20e-3, 50e-3,
];
/// Level per division, full scale being 1.
const LEVELS: [f32; 9] = [0.5, 0.25, 0.1, 0.05, 0.025, 0.01, 0.005, 0.0025, 0.001];
const DIVS_X: f64 = 10.0;
const DIVS_Y: f32 = 8.0;
/// The picture is at most this many pixels; bigger panels draw coarser.
const MAX_PIXELS: usize = 1_000_000;
/// Samples each side the sin x / x interpolation reaches.
const TAPS: i64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Show {
    Split,
    Overlaid,
    MidSide,
    Mono,
    Xy,
}
const SHOWS: [(Show, &str); 5] = [
    (Show::Split, mark("Left and right")),
    (Show::Overlaid, mark("Left and right, overlaid")),
    (Show::MidSide, mark("Mid and side")),
    (Show::Mono, mark("Mono")),
    (Show::Xy, mark("X-Y")),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Auto,
    Normal,
    Single,
}
const MODES: [(Mode, &str, &str); 3] = [
    (Mode::Auto, mark("Auto"), mark("Keeps drawing even when nothing crosses the trigger level.")),
    (Mode::Normal, mark("Normal"), mark("Draws only when the sound crosses the trigger level.")),
    (Mode::Single, mark("Single"), mark("Catches the next crossing, then holds it.")),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Glow {
    Off,
    Short,
    Medium,
    Long,
}
const GLOWS: [(Glow, &str); 4] = [
    (Glow::Off, mark("Off")),
    (Glow::Short, mark("Short")),
    (Glow::Medium, mark("Medium")),
    (Glow::Long, mark("Long")),
];

impl Glow {
    /// Seconds for the glow to fall to about a third.
    fn tau(self) -> f32 {
        match self {
            Glow::Off => 0.0,
            Glow::Short => 0.06,
            Glow::Medium => 0.35,
            Glow::Long => 2.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScopePrefs {
    pub show: Show,
    pub time: usize,
    pub level: usize,
    pub mode: Mode,
    /// The trigger listens to the second channel shown (right, or side).
    pub second: bool,
    pub falling: bool,
    pub hf_reject: bool,
    pub trigger: f32,
    pub glow: Glow,
}

impl Default for ScopePrefs {
    fn default() -> Self {
        ScopePrefs {
            show: Show::Split,
            time: 6,
            level: 0,
            mode: Mode::Auto,
            second: false,
            falling: false,
            hf_reject: false,
            trigger: 0.0,
            glow: Glow::Short,
        }
    }
}

impl ScopePrefs {
    pub fn from_value(v: Option<&serde_json::Value>) -> ScopePrefs {
        let mut p: ScopePrefs = v
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        p.time = p.time.min(TIMES.len() - 1);
        p.level = p.level.min(LEVELS.len() - 1);
        p.trigger = if p.trigger.is_finite() { p.trigger.clamp(-1.0, 1.0) } else { 0.0 };
        p
    }

    fn window(&self) -> f64 {
        TIMES[self.time] * DIVS_X
    }

    fn channels(&self) -> usize {
        if self.show == Show::Mono { 1 } else { 2 }
    }

    /// The trigger's channel: 0 or 1.
    fn source(&self) -> usize {
        usize::from(self.second && self.channels() == 2)
    }

    fn split(&self) -> bool {
        matches!(self.show, Show::Split | Show::MidSide)
    }

    /// Where a channel's zero line sits, in divisions below the top.
    fn zero(&self, ch: usize) -> f32 {
        match (self.split(), ch) {
            (true, 0) => DIVS_Y * 0.25,
            (true, _) => DIVS_Y * 0.75,
            _ => DIVS_Y * 0.5,
        }
    }

    fn names(&self) -> [&'static str; 2] {
        match self.show {
            Show::MidSide => [mark("Mid"), mark("Side")],
            Show::Mono => [mark("Mono"), ""],
            _ => [mark("Left"), mark("Right")],
        }
    }
}

// ----------------------------------------------------------------- signal

/// The wave between samples, by windowed sin x / x over 16 of them.
fn between(s: &[f32], x: f64) -> f32 {
    let i = x.floor() as i64;
    let f = x - i as f64;
    let at = |k: i64| usize::try_from(k).ok().and_then(|k| s.get(k)).copied().unwrap_or(0.0) as f64;
    if f < 1e-9 {
        return at(i) as f32;
    }
    let (mut sum, mut norm) = (0.0, 0.0);
    // sin(pi (x - k)) only changes sign from tap to tap.
    let mut sign = if TAPS % 2 == 1 { 1.0 } else { -1.0 };
    for k in (1 - TAPS)..=TAPS {
        let d = f - k as f64;
        let u = d / (TAPS as f64 + 0.5);
        let win = (1.0 - u * u).max(0.0);
        let w = sign / d * win * win;
        sum += w * at(i + k);
        norm += w;
        sign = -sign;
    }
    (sum / norm) as f32
}

/// Every place `s` crosses `level` upward (`falling`: downward) in
/// `from..to`, having first gone `hyst` past it the other way. Oldest first.
fn crossings(s: &[f32], level: f32, falling: bool, hyst: f32, from: usize, to: usize) -> Vec<f64> {
    let sg = if falling { -1.0 } else { 1.0 };
    let v = |x: f32| (x - level) * sg;
    let mut out = Vec::new();
    let mut armed = false;
    // A little before the range, so a crossing right at its start counts.
    for i in from.saturating_sub(4096)..to.min(s.len()) {
        let now = v(s[i]);
        if now < -hyst {
            armed = true;
        } else if now >= 0.0 && armed && i > 0 {
            armed = false;
            if i > from {
                let (mut a, mut b) = ((i - 1) as f64, i as f64);
                for _ in 0..12 {
                    let m = (a + b) * 0.5;
                    if v(between(s, m)) < 0.0 { a = m } else { b = m }
                }
                out.push((a + b) * 0.5);
            }
        }
    }
    out
}

/// `s` with what lies above about 300 Hz taken away, not moved in time.
fn hf_rejected(s: &[f32], rate: f32) -> Vec<f32> {
    let k = 1.0 - (-std::f32::consts::TAU * 300.0 / rate).exp();
    let mut out = s.to_vec();
    let mut y = out.first().copied().unwrap_or(0.0);
    for x in out.iter_mut() {
        y += k * (*x - y);
        *x = y;
    }
    for x in out.iter_mut().rev() {
        y += k * (*x - y);
        *x = y;
    }
    out
}

/// The pitch of a steady sound in Hz, or None (noise, chords, silence).
/// The YIN difference function, then ever longer multiples of the period
/// for a finer reading.
fn pitch(s: &[f32], rate: f32) -> Option<f32> {
    let step = ((rate / 48_000.0).round() as usize).max(1);
    let s: Vec<f32> = s.chunks_exact(step).map(|c| c.iter().sum::<f32>() / step as f32).collect();
    let rate = rate / step as f32;
    let max = ((rate / 25.0) as usize).min(s.len() / 2);
    if max < 8 {
        return None;
    }
    let s = &s[s.len() - max * 2..];
    if s.iter().map(|x| x * x).sum::<f32>() / (s.len() as f32) < 1e-8 {
        return None;
    }
    let mut d = vec![1.0f32; max];
    let mut run = 0.0f32;
    for (t, out) in d.iter_mut().enumerate().skip(1) {
        let e: f32 = s[..max].iter().zip(&s[t..t + max]).map(|(a, b)| (a - b) * (a - b)).sum();
        run += e;
        *out = if run > 0.0 { e * t as f32 / run } else { 1.0 };
    }
    let dip = |t: usize| -> f32 {
        if t < 1 || t + 1 >= max {
            return t as f32;
        }
        let (a, b, c) = (d[t - 1], d[t], d[t + 1]);
        let den = a - 2.0 * b + c;
        if den > 1e-12 { t as f32 + (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { t as f32 }
    };
    let mut t = (2..max - 1).find(|&t| d[t] < 0.15 && d[t] <= d[t + 1])?;
    let mut period = dip(t);
    let mut m = 1.0;
    while period * m * 2.0 + 3.0 < max as f32 {
        let guess = (period * m * 2.0).round() as usize;
        t = (guess.saturating_sub(1)..=guess + 1).min_by(|a, b| d[*a].total_cmp(&d[*b]))?;
        if d[t] > 0.2 {
            break;
        }
        m *= 2.0;
        period = dip(t) / m;
    }
    Some(rate / period)
}

#[derive(Debug, Clone, Copy, Default)]
struct Reading {
    pp: f32,
    rms: f32,
    dc: f32,
    hz: Option<f32>,
}

fn read(s: &[f32], rate: f32) -> Reading {
    if s.is_empty() {
        return Reading::default();
    }
    let (lo, hi) = s.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    let n = s.len() as f64;
    Reading {
        pp: hi - lo,
        rms: (s.iter().map(|&x| x as f64 * x as f64).sum::<f64>() / n).sqrt() as f32,
        dc: (s.iter().map(|&x| x as f64).sum::<f64>() / n) as f32,
        hz: pitch(s, rate),
    }
}

fn channel(cap: &[[f32; 2]], show: Show, ch: usize) -> Vec<f32> {
    cap.iter()
        .map(|&[l, r]| match (show, ch) {
            (Show::Mono, _) | (Show::MidSide, 0) => (l + r) * 0.5,
            (Show::MidSide, _) => (l - r) * 0.5,
            (_, 0) => l,
            _ => r,
        })
        .collect()
}

// ------------------------------------------------------------------- beam

/// How lit each pixel is, per channel.
#[derive(Default)]
struct Phosphor {
    w: usize,
    h: usize,
    lit: [Vec<f32>; 2],
}

impl Phosphor {
    fn resize(&mut self, w: usize, h: usize) {
        if (self.w, self.h) != (w, h) {
            (self.w, self.h) = (w, h);
            self.lit = [vec![0.0; w * h], vec![0.0; w * h]];
        }
    }

    fn fade(&mut self, k: f32) {
        for x in self.lit.iter_mut().flatten() {
            *x = if *x < 1e-3 { 0.0 } else { *x * k };
        }
    }

    /// The trace of `s`: its sample `t0` at the left edge, `spp` samples a
    /// pixel, `zero` the row of 0 and `gain` rows per unit. It stays
    /// within `rows`, its own half of a split picture.
    #[allow(clippy::too_many_arguments)]
    fn trace(&mut self, ch: usize, s: &[f32], t0: f64, spp: f64, zero: f32, gain: f32, rows: (f32, f32), e: f32, dot: f32) {
        let end = s.len() as f64 - 1.0;
        let straight = |x: f64| {
            let i = x as usize;
            let a = s[i.min(s.len() - 1)];
            a + (s[(i + 1).min(s.len() - 1)] - a) * (x - i as f64) as f32
        };
        let h = self.h as f32;
        for x in 0..self.w {
            let a = t0 + x as f64 * spp;
            let b = a + spp;
            if a < 0.0 || b > end {
                continue;
            }
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            let mut put = |v: f32| {
                lo = lo.min(v);
                hi = hi.max(v);
            };
            if spp <= 4.0 {
                for k in 0..=4 {
                    put(between(s, a + spp * k as f64 / 4.0));
                }
            } else {
                put(straight(a));
                put(straight(b));
                s[a.ceil() as usize..=b as usize].iter().for_each(|&v| put(v));
            }
            let top = (zero - hi * gain).clamp(-20.0, h + 20.0);
            let bot = (zero - lo * gain).clamp(-20.0, h + 20.0);
            // A fast beam lights each spot less, as on a tube.
            let e = e * (1.0 + (bot - top) / (h * 0.08)).powf(-0.35);
            let reach = 5.0 * dot;
            let from = (top - reach).max(rows.0) as usize;
            let to = ((bot + reach).max(0.0) as usize + 1).min(rows.1 as usize).min(self.h);
            for y in from..to {
                let p = y as f32 + 0.5;
                let d = (top - p).max(p - bot) / dot;
                if d <= 0.0 {
                    self.lit[ch][y * self.w + x] += e * 1.05;
                    continue;
                }
                self.lit[ch][y * self.w + x] += e * ((-1.6 * d * d).exp() + 0.05 * (-0.14 * d * d).exp());
            }
        }
    }

    /// One spot of the beam, spread smoothly over 4 by 4 pixels.
    fn spot(&mut self, x: f32, y: f32, e: f32) {
        let (x, y) = (x - 0.5, y - 0.5);
        if !(1.0..self.w as f32 - 3.0).contains(&x) || !(1.0..self.h as f32 - 3.0).contains(&y) {
            return;
        }
        let w = |f: f32| {
            let g = 1.0 - f;
            [
                g * g * g / 6.0,
                (3.0 * f * f * f - 6.0 * f * f + 4.0) / 6.0,
                (3.0 * g * g * g - 6.0 * g * g + 4.0) / 6.0,
                f * f * f / 6.0,
            ]
        };
        let (wx, wy) = (w(x.fract()), w(y.fract()));
        let (ix, iy) = (x as usize - 1, y as usize - 1);
        for (j, b) in wy.iter().enumerate() {
            let at = (iy + j) * self.w + ix;
            for (o, a) in self.lit[0][at..at + 4].iter_mut().zip(&wx) {
                *o += e * a * b;
            }
        }
    }

    /// X-Y: left across, right up. Light by time spent, so slow parts of a
    /// figure burn brighter.
    fn figure(&mut self, l: &[f32], r: &[f32], gain: f32, e: f32) {
        let n = l.len().min(r.len());
        if n < 2 * TAPS as usize + 2 {
            return;
        }
        let (cx, cy) = (self.w as f32 * 0.5, self.h as f32 * 0.5);
        const UP: usize = 4;
        let (from, to) = (TAPS as usize, n - TAPS as usize - 1);
        let e = e / ((to - from) * UP) as f32;
        let mut last: Option<(f32, f32)> = None;
        for k in 0..=(to - from) * UP {
            let t = from as f64 + k as f64 / UP as f64;
            let p = (cx + between(l, t) * gain, cy - between(r, t) * gain);
            if let Some(q) = last {
                let (dx, dy) = (p.0 - q.0, p.1 - q.1);
                let m = (dx.hypot(dy).ceil() as usize).clamp(1, 48);
                for j in 0..m {
                    let f = j as f32 / m as f32;
                    self.spot(q.0 + dx * f, q.1 + dy * f, e / m as f32);
                }
            }
            last = Some(p);
        }
    }

    fn image(&self, back: [f32; 3], a: [f32; 3], b: [f32; 3]) -> egui::ColorImage {
        let mut img = egui::ColorImage::new([self.w, self.h], Color32::BLACK);
        // 1 - exp(-x), looked up: a million of them a picture add up.
        let curve: Vec<f32> = (0..=1024).map(|i| 1.0 - (-(i as f32) / 128.0).exp()).collect();
        let tone = |x: f32| curve[((x * 128.0) as usize).min(1024)];
        let dark = Color32::from_rgb(back[0] as u8, back[1] as u8, back[2] as u8);
        for ((o, &p), &q) in img.pixels.iter_mut().zip(&self.lit[0]).zip(&self.lit[1]) {
            if p + q < 2e-3 {
                *o = dark;
                continue;
            }
            let (p, q) = (tone(p), tone(q));
            let hot = (p.max(q) - 0.75).max(0.0) * 1.1;
            let mix = |i: usize| {
                let v = back[i] * (1.0 - p.max(q)) + (a[i] * p + b[i] * q).min(255.0);
                (v + (255.0 - v) * hot).clamp(0.0, 255.0) as u8
            };
            *o = Color32::from_rgb(mix(0), mix(1), mix(2));
        }
        img
    }
}

// ------------------------------------------------------------------ panel

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Free,
    Triggered,
    Waiting,
}

/// What the oscilloscope keeps between pictures.
pub struct Scope {
    lit: Phosphor,
    tex: Option<egui::TextureHandle>,
    /// The frames on show, their rate, and which one sits at the centre.
    cap: Vec<[f32; 2]>,
    rate: u32,
    at: f64,
    status: Status,
    held: bool,
    /// Single: only crossings after this many frames count.
    armed: usize,
    /// The last trace in 128 steps: the next one starts at the crossing
    /// that looks most like it, so a complex tone does not hop about.
    shape: Vec<f32>,
    readings: [Reading; 2],
    read_at: Option<Instant>,
    last: Option<Instant>,
    /// What the picture was drawn from, and since when that has not changed.
    key: u64,
    still: Option<Instant>,
    level_drag: bool,
    /// A dragged measurement: two corners, as fractions of the picture.
    ruler: Option<(Pos2, Pos2)>,
    wheel: f32,
}

impl Default for Scope {
    fn default() -> Self {
        Scope {
            lit: Phosphor::default(),
            tex: None,
            cap: Vec::new(),
            rate: 48_000,
            at: 0.0,
            status: Status::Free,
            held: false,
            armed: 0,
            shape: Vec::new(),
            readings: [Reading::default(); 2],
            read_at: None,
            last: None,
            key: 0,
            still: None,
            level_drag: false,
            ruler: None,
            wheel: 0.0,
        }
    }
}

fn time_text(s: f64) -> String {
    let a = s.abs();
    let (v, u) = if a < 0.9995e-3 { (s * 1e6, "µs") } else if a < 0.9995 { (s * 1e3, "ms") } else { (s, "s") };
    let d = if v.abs() >= 100.0 || v.fract().abs() < 1e-6 { 0 } else { 2 };
    format!("{v:.d$} {u}")
}

fn hz_text(f: f32) -> String {
    if f >= 10_000.0 { format!("{:.2} kHz", f / 1000.0) } else { format!("{f:.1} Hz") }
}

fn note_text(f: f32) -> String {
    const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let n = 69.0 + 12.0 * (f / 440.0).log2();
    let k = n.round() as i32;
    let cents = ((n - k as f32) * 100.0).round() as i32;
    let name = format!("{}{}", N[k.rem_euclid(12) as usize], k.div_euclid(12) - 1);
    if cents == 0 { name } else { format!("{name} {cents:+}¢") }
}

fn db_text(x: f32) -> String {
    if x > 1e-6 { format!("{:.1} dB", 20.0 * x.log10()) } else { "-∞ dB".into() }
}

impl Scope {
    /// Places the trace on `cap`. False: nothing to draw yet (Normal and
    /// Single, waiting). `newest` is the count of frames written when `cap`
    /// was taken.
    fn trigger(&mut self, p: &ScopePrefs, playing: bool, newest: usize) -> bool {
        let half = p.window() * 0.5 * self.rate as f64;
        let len = self.cap.len();
        let to = (len as f64 - half).max(0.0) as usize;
        let mut from = (half as usize).min(to);
        if p.mode == Mode::Single && playing {
            let fresh = newest.wrapping_sub(self.armed).min(len);
            from = from.max(len - fresh);
        }
        let mut s = channel(&self.cap, p.show, p.source());
        if p.hf_reject {
            s = hf_rejected(&s, self.rate as f32);
        }
        let hyst = LEVELS[p.level] * 0.05;
        let found = crossings(&s, p.trigger, p.falling, hyst, from, to);
        let shape_at = |c: f64| -> Vec<f32> {
            (0..128)
                .map(|k| {
                    let x = c + (k as f64 / 127.0 - 0.5) * 2.0 * half;
                    s.get(x.max(0.0) as usize).copied().unwrap_or(0.0)
                })
                .collect()
        };
        let pick = match p.mode {
            Mode::Single => found.first().copied(),
            _ if self.shape.len() == 128 => {
                let mut best: Option<(f32, f64)> = None;
                for &c in found.iter().rev().take(24) {
                    let v = shape_at(c);
                    let (mut ab, mut aa, mut bb) = (0.0, 1e-9, 1e-9);
                    for (a, b) in v.iter().zip(&self.shape) {
                        ab += a * b;
                        aa += a * a;
                        bb += b * b;
                    }
                    let like = ab / (aa * bb).sqrt();
                    // The newest wins unless an older one is clearly closer.
                    if best.is_none_or(|(b, _)| like > b + 0.01) {
                        best = Some((like, c));
                    }
                }
                best.map(|b| b.1)
            }
            _ => found.last().copied(),
        };
        match pick {
            Some(c) => {
                self.shape = shape_at(c);
                self.at = c;
                self.status = Status::Triggered;
                if p.mode == Mode::Single {
                    self.held = true;
                }
                true
            }
            None if p.mode == Mode::Auto => {
                self.at = len as f64 - 1.0 - half;
                self.status = Status::Free;
                true
            }
            None => {
                self.status = Status::Waiting;
                false
            }
        }
    }

    /// Draws one picture's worth of light. `dt`: seconds since the last.
    fn expose(&mut self, p: &ScopePrefs, w: usize, h: usize, dt: f32, dot: f32) {
        self.lit.resize(w, h);
        let tau = p.glow.tau();
        let keep = if tau > 0.0 { (-dt / tau).exp() } else { 0.0 };
        self.lit.fade(keep);
        // Each picture adds what faded, so a still trace holds its brightness.
        let e = 2.2 * (1.0 - keep);
        let row = h as f32 / DIVS_Y;
        let gain = row / LEVELS[p.level];
        if p.show == Show::Xy {
            let (l, r) = (channel(&self.cap, p.show, 0), channel(&self.cap, p.show, 1));
            self.lit.figure(&l, &r, gain, e * h as f32 * 5.0 * dot);
            return;
        }
        let span = p.window() * self.rate as f64;
        let t0 = self.at - span * 0.5;
        for ch in 0..p.channels() {
            let s = channel(&self.cap, p.show, ch);
            if !s.is_empty() {
                let half = h as f32 * 0.5;
                let rows = match (p.split(), ch) {
                    (true, 0) => (0.0, half),
                    (true, _) => (half, h as f32),
                    _ => (0.0, h as f32),
                };
                self.lit.trace(ch, &s, t0, span / w as f64, row * p.zero(ch), gain, rows, e, dot);
            }
        }
    }

    /// Time and level per division that suit what is playing.
    fn auto_set(&self, p: &mut ScopePrefs) {
        let mut peak = 0.0f32;
        let mut hz = None;
        for ch in 0..p.channels() {
            let s = channel(&self.cap, p.show, ch);
            peak = s.iter().fold(peak, |a, x| a.max(x.abs()));
            hz = hz.or_else(|| pitch(&s[s.len() - s.len().min(self.rate as usize / 10)..], self.rate as f32));
        }
        if peak < 1e-5 {
            return;
        }
        let room = if p.split() { 1.9 } else { 3.8 };
        p.level = LEVELS.iter().rposition(|l| l * room >= peak).unwrap_or(0);
        let want = hz.map_or(0.05, |f| 3.0 / f as f64);
        p.time = TIMES.iter().position(|t| t * DIVS_X >= want).unwrap_or(TIMES.len() - 1);
        p.trigger = 0.0;
    }
}

/// A channel's colour, lifted where the theme's own would be hard to see.
fn beam(pal: &Palette, ch: usize) -> [f32; 3] {
    let v = pal.at(ch as f32 * 0.5).map(|v| v.clamp(0.0, 255.0) as u8);
    crate::theme::readable(&[pal.back.map(|v| v as u8)], &[v], crate::theme::READ_TEXT).map(f32::from)
}

fn hash(key: &mut u64, v: u64) {
    *key = (*key ^ v).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
}

/// The oscilloscope's controls and picture, inside the Visualizer's tab.
pub fn show(ui: &mut egui::Ui, st: &mut State, prefs: &mut VizPrefs, sc: &mut Scope) {
    controls(ui, st, prefs, sc);
    let p = prefs.scope.clone();
    let avail = ui
        .available_rect_before_wrap()
        .intersect(ui.clip_rect())
        .intersect(ui.ctx().screen_rect());
    if !avail.is_positive() {
        return;
    }
    let (all, resp) = ui.allocate_exact_size(avail.size(), Sense::click_and_drag());
    let pal = Palette::for_theme(prefs.scheme, st.phase.low, st.phase.high, &st.theme);
    let back = Color32::from_rgb(pal.back[0] as u8, pal.back[1] as u8, pal.back[2] as u8);
    ui.painter().rect_filled(all, 0.0, back);
    // The readouts have their own strip, so they never cover the trace.
    let strip = if all.height() > 120.0 { 6.0 + 15.0 * p.channels() as f32 } else { 0.0 };
    let mut rect = Rect::from_min_max(all.min, pos2(all.right(), all.bottom() - strip));
    if p.show == Show::Xy {
        rect = Rect::from_center_size(rect.center(), egui::Vec2::splat(rect.width().min(rect.height())));
    }
    let dpr = ui.ctx().pixels_per_point().min(1.5);
    let (mut w, mut h) = ((rect.width() * dpr) as usize, (rect.height() * dpr) as usize);
    if w < 16 || h < 16 {
        return;
    }
    let mut dot = dpr;
    if w * h > MAX_PIXELS {
        let k = (MAX_PIXELS as f32 / (w * h) as f32).sqrt();
        (w, h) = ((w as f32 * k) as usize, (h as f32 * k) as usize);
        dot *= k;
    }

    pointer(ui, &resp, rect, prefs, sc);
    let p = prefs.scope.clone();

    // ---- a new picture, when one is due
    let step = Duration::from_secs_f32(1.0 / prefs.fps.max(1) as f32);
    let now = Instant::now();
    let since = sc.last.map(|t| now - t);
    let playing = st.is_playing();
    let live = playing && !sc.held;
    let mut wait = Some(step);
    if since.is_none_or(|s| s + Duration::from_millis(2) >= step) {
        let dt = since.map_or(0.03, |s| s.as_secs_f32()).clamp(0.001, 0.2);
        sc.last = Some(now);
        let newest = af2_engine::scope::written();
        if !sc.held {
            let r = if playing { af2_engine::scope::rate() } else { sc.rate } as f64;
            let secs = if p.show == Show::Xy {
                if playing { dt.max(0.02) as f64 } else { 0.05 }
            } else {
                p.window() + p.window().max(0.06)
            };
            let (cap, rate) = st.scope_frames((r * secs) as usize + 2 * TAPS as usize + 2);
            sc.cap = cap;
            sc.rate = rate.max(1);
        }
        let mut key = 0xcbf2_9ce4_8422_2325u64;
        for f in &sc.cap {
            hash(&mut key, (f[0].to_bits() as u64) << 32 | f[1].to_bits() as u64);
        }
        for v in [w as u64, h as u64, sc.held as u64, p.show as u64, p.time as u64, p.level as u64] {
            hash(&mut key, v);
        }
        for v in [p.mode as u64, p.second as u64, p.falling as u64, p.hf_reject as u64, p.glow as u64] {
            hash(&mut key, v);
        }
        hash(&mut key, p.trigger.to_bits() as u64);
        pal.back.iter().chain(&pal.at(0.0)).chain(&pal.at(0.5)).for_each(|v| hash(&mut key, v.to_bits() as u64));
        let fresh = key != sc.key || live;
        if fresh {
            sc.key = key;
            sc.still = Some(now);
        }
        // Nothing new and the last glow has settled: leave the picture be.
        let settling = sc.still.is_some_and(|t| now - t < Duration::from_secs_f32(p.glow.tau() * 6.0 + 0.05));
        if fresh || settling {
            let draw = sc.held || p.show == Show::Xy || sc.trigger(&p, playing, newest);
            if draw {
                sc.expose(&p, w, h, dt, dot);
                let img = sc.lit.image(pal.back, beam(&pal, 0), beam(&pal, 1));
                match &mut sc.tex {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => sc.tex = Some(ui.ctx().load_texture("oscilloscope", img, egui::TextureOptions::LINEAR)),
                }
            }
            if sc.read_at.is_none_or(|t| now - t > Duration::from_millis(200)) || !live {
                sc.read_at = Some(now);
                let span = ((sc.rate as f64 * p.window().max(0.09)) as usize).min(sc.cap.len());
                for ch in 0..p.channels() {
                    let s = channel(&sc.cap[sc.cap.len() - span..], p.show, ch);
                    sc.readings[ch] = read(&s, sc.rate as f32);
                }
            }
        } else {
            wait = None;
        }
    } else if let Some(s) = since {
        wait = Some(step.saturating_sub(s));
    }
    if live {
        ui.ctx().request_repaint_after(wait.unwrap_or(step));
    } else if let Some(t) = wait {
        ui.ctx().request_repaint_after(t);
    } else if st.scope_job.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }

    if let Some(t) = &sc.tex {
        ui.painter_at(rect).image(
            t.id(),
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    overlay(ui, &resp, all, rect, &p, sc, &pal, strip > 0.0);
}

/// Trigger handle, measuring and the wheel.
fn pointer(ui: &egui::Ui, resp: &egui::Response, rect: Rect, prefs: &mut VizPrefs, sc: &mut Scope) {
    let p = &mut prefs.scope;
    let div = rect.height() / DIVS_Y;
    let y0 = rect.top() + div * p.zero(p.source());
    let ty = (y0 - p.trigger / LEVELS[p.level] * div).clamp(rect.top(), rect.bottom());
    let on_handle = |q: Pos2| p.show != Show::Xy && q.x > rect.right() - 20.0 && (q.y - ty).abs() < 11.0;
    if resp.drag_started() {
        let from = ui.input(|i| i.pointer.press_origin()).unwrap_or_default();
        sc.level_drag = on_handle(from);
        if !sc.level_drag && rect.contains(from) {
            let f = ((from - rect.min) / rect.size()).to_pos2();
            sc.ruler = Some((f, f));
        }
    }
    if sc.level_drag || resp.hover_pos().is_some_and(on_handle) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if let (true, Some(q)) = (resp.dragged(), resp.interact_pointer_pos()) {
        if sc.level_drag {
            p.trigger = ((y0 - q.y) / div * LEVELS[p.level]).clamp(-1.0, 1.0);
        } else if let Some(r) = &mut sc.ruler {
            let f = (q - rect.min) / rect.size();
            r.1 = pos2(f.x.clamp(0.0, 1.0), f.y.clamp(0.0, 1.0));
        }
    }
    if resp.drag_stopped() && sc.level_drag {
        sc.level_drag = false;
        prefs.save();
    }
    if resp.clicked() {
        sc.ruler = None;
    }
    if resp.hovered() {
        let (d, shift) = ui.input(|i| (i.raw_scroll_delta, i.modifiers.shift));
        sc.wheel += d.y + d.x;
        if sc.wheel.abs() >= 40.0 {
            let up = sc.wheel > 0.0;
            sc.wheel = 0.0;
            let p = &mut prefs.scope;
            let zoom = |k: usize, n: usize, finer_up: bool| {
                if finer_up { (k + 1).min(n - 1) } else { k.saturating_sub(1) }
            };
            if shift || p.show == Show::Xy {
                p.level = zoom(p.level, LEVELS.len(), up);
            } else {
                p.time = zoom(p.time, TIMES.len(), !up);
            }
            sc.ruler = None;
            sc.shape.clear();
            prefs.save();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn overlay(
    ui: &egui::Ui,
    resp: &egui::Response,
    all: Rect,
    rect: Rect,
    p: &ScopePrefs,
    sc: &Scope,
    pal: &Palette,
    strip: bool,
) {
    let rgb = |v: [f32; 3], a: u8| Color32::from_rgba_unmultiplied(v[0] as u8, v[1] as u8, v[2] as u8, a);
    let ink = |a: u8| rgb(pal.step(1.0), a);
    let name_color = |ch: usize| rgb(beam(pal, ch), 255);
    let pt = ui.painter_at(all);
    let font = FontId::proportional(11.0);
    let xy = p.show == Show::Xy;
    let nx = if xy { DIVS_Y as usize } else { DIVS_X as usize };
    let (dx, dy) = (rect.width() / nx as f32, rect.height() / DIVS_Y);

    // ---- graticule
    for k in 0..=nx {
        let x = rect.left() + dx * k as f32;
        let a = if k * 2 == nx { 46 } else { 14 };
        pt.vline(x, rect.y_range(), Stroke::new(1.0_f32, ink(a)));
    }
    for k in 0..=DIVS_Y as usize {
        let y = rect.top() + dy * k as f32;
        let mid = (0..p.channels()).any(|c| p.zero(c) == k as f32) || (xy && k == 4);
        pt.hline(rect.x_range(), y, Stroke::new(1.0_f32, ink(if mid { 46 } else { 14 })));
        if mid && dx > 30.0 {
            for t in 0..nx * 5 {
                let x = rect.left() + dx * t as f32 / 5.0;
                pt.vline(x, y - 2.5..=y + 2.5, Stroke::new(1.0_f32, ink(46)));
            }
        }
    }

    let label = |at: Pos2, al: Align2, text: String, col: Color32| {
        let g = pt.layout_no_wrap(text, font.clone(), col);
        let r = al.anchor_size(at, g.size());
        let r = r.translate(vec2(
            (all.left() + 2.0 - r.left()).max(0.0) - (r.right() - all.right() + 2.0).max(0.0),
            0.0,
        ));
        pt.rect_filled(r.expand2(vec2(3.0, 1.0)), 2.0, rgb(pal.back, 215));
        pt.galley(r.min, g, col);
    };

    // ---- trigger level and place
    if !xy {
        let col = name_color(p.source());
        let y = rect.top() + dy * (p.zero(p.source()) - p.trigger / LEVELS[p.level]);
        let y = y.clamp(rect.top() + 5.0, rect.bottom() - 5.0);
        let x = rect.right() - 1.0;
        pt.add(egui::Shape::convex_polygon(
            vec![pos2(x - 9.0, y), pos2(x, y - 5.0), pos2(x, y + 5.0)],
            col,
            Stroke::NONE,
        ));
        let cx = rect.center().x;
        pt.add(egui::Shape::convex_polygon(
            vec![pos2(cx - 5.0, rect.top()), pos2(cx + 5.0, rect.top()), pos2(cx, rect.top() + 7.0)],
            col,
            Stroke::NONE,
        ));
        if sc.level_drag {
            pt.extend(egui::Shape::dashed_line(
                &[pos2(rect.left(), y), pos2(x, y)],
                Stroke::new(1.0_f32, col),
                5.0,
                4.0,
            ));
            label(pos2(x - 14.0, y), Align2::RIGHT_CENTER, format!("{:.3}  {}", p.trigger, db_text(p.trigger.abs())), col);
        }
    }

    // ---- corners
    if all.width() > 200.0 && all.height() > 90.0 {
        let status = if sc.held {
            Some(tr("Held"))
        } else if xy {
            None
        } else {
            Some(match sc.status {
                Status::Triggered => tr("Triggered"),
                Status::Free => tr("Free running"),
                Status::Waiting => tr("Waiting for trigger"),
            })
        };
        if let Some(s) = status {
            label(pos2(all.right() - 6.0, all.top() + 4.0), Align2::RIGHT_TOP, s.to_string(), ink(200));
        }
        for ch in 0..p.channels() {
            let (at, al) = match (xy, p.split(), ch) {
                (true, _, 0) => (rect.right_center() + vec2(-4.0, 10.0), Align2::RIGHT_CENTER),
                (true, _, _) => (rect.center_top() + vec2(8.0, 4.0), Align2::LEFT_TOP),
                (_, true, c) => (rect.left_top() + vec2(5.0, 4.0 + rect.height() * 0.5 * c as f32), Align2::LEFT_TOP),
                (_, _, c) => (rect.left_top() + vec2(5.0, 4.0 + 16.0 * c as f32), Align2::LEFT_TOP),
            };
            label(at, al, tr(p.names()[ch]).to_string(), name_color(ch));
        }
    }

    // ---- measuring
    let value = |fy: f32, ch: usize| (p.zero(ch) - fy * DIVS_Y) * LEVELS[p.level];
    if let (Some((a, b)), false) = (sc.ruler, xy) {
        if (b - a).length() > 0.004 {
            let at = |f: Pos2| rect.min + f.to_vec2() * rect.size();
            let r = Rect::from_two_pos(at(a), at(b));
            pt.rect(r, 0.0, ink(16), Stroke::new(1.0_f32, ink(150)));
            let dt = ((b.x - a.x) as f64 * p.window()).abs();
            let mut text = format!("Δ {}", time_text(dt));
            if dt > 1e-7 {
                text += &format!("  {}", hz_text((1.0 / dt) as f32));
            }
            text += &format!("  {:.3}", ((b.y - a.y) * DIVS_Y * LEVELS[p.level]).abs());
            let below = r.bottom() + 18.0 < rect.bottom();
            let (y, al) = if below { (r.bottom() + 4.0, Align2::CENTER_TOP) } else { (r.top() - 4.0, Align2::CENTER_BOTTOM) };
            label(pos2(r.center().x, y), al, text, ink(235));
        }
    } else if let (Some(q), false, false) = (resp.hover_pos(), xy, sc.level_drag) {
        if rect.shrink(1.0).contains(q) && q.x < rect.right() - 20.0 {
            let f = (q - rect.min) / rect.size();
            let ch = usize::from(p.split() && f.y > 0.5);
            let v = value(f.y, ch);
            let t = (f.x as f64 - 0.5) * p.window();
            pt.vline(q.x, rect.y_range(), Stroke::new(1.0_f32, ink(45)));
            pt.hline(rect.x_range(), q.y, Stroke::new(1.0_f32, ink(45)));
            label(q + vec2(10.0, -10.0), Align2::LEFT_BOTTOM, format!("{}  {v:.3}  {}", time_text(t), db_text(v.abs())), ink(235));
        }
    }

    // ---- readouts
    if strip {
        for ch in 0..p.channels() {
            let r = sc.readings[ch];
            let y = all.bottom() - 3.0 - 15.0 * (p.channels() - ch) as f32;
            let mut x = all.left() + 6.0;
            let mut put = |text: String, col: Color32, least: f32| {
                let g = pt.layout_no_wrap(text, font.clone(), col);
                if x + g.size().x < all.right() - 4.0 {
                    let w = g.size().x.max(least);
                    pt.galley(pos2(x, y), g, col);
                    x += w + 12.0;
                } else {
                    x = f32::MAX;
                }
            };
            // Fixed widths: the numbers change, their places do not.
            put(tr(p.names()[ch]).to_string(), name_color(ch), 34.0);
            put(format!("P-P {:.3}", r.pp), ink(225), 58.0);
            put(format!("RMS {}", db_text(r.rms)), ink(225), 82.0);
            put(r.hz.map_or("- Hz".into(), hz_text), ink(225), 60.0);
            put(r.hz.map_or(String::new(), note_text), ink(225), 52.0);
            put(format!("DC {:+.4}", r.dc), ink(225), 0.0);
        }
    }
}

fn controls(ui: &mut egui::Ui, st: &State, prefs: &mut VizPrefs, sc: &mut Scope) {
    let before = prefs.clone();
    let font = egui::TextStyle::Button.resolve(ui.style());
    let wide = |ui: &egui::Ui, t: &str| {
        ui.fonts(|f| f.layout_no_wrap(tr(t).to_string(), font.clone(), Color32::WHITE).size().x)
    };
    let widths = [
        150.0,
        108.0,
        108.0,
        wide(ui, mark("Trigger")) + 30.0,
        wide(ui, mark("Display")) + 30.0,
        wide(ui, mark("Auto set")) + 24.0,
        wide(ui, mark("Hold")) + 24.0,
    ];
    let gap = ui.spacing().item_spacing.x;
    for row in crate::visualizer::pack(&widths, ui.available_width(), gap) {
        ui.horizontal(|ui| {
            for k in row {
                match k {
                    0 => {
                        let cur = SHOWS.iter().find(|s| s.0 == prefs.scope.show).map_or("", |s| s.1);
                        egui::ComboBox::from_id_salt("osc-show")
                            .selected_text(tr(cur))
                            .width(140.0)
                            .truncate()
                            .show_ui(ui, |ui| {
                                for (s, l) in SHOWS {
                                    ui.selectable_value(&mut prefs.scope.show, s, tr(l));
                                }
                            });
                    }
                    1 => {
                        let text = |t: f64| format!("{}/div", time_text(t));
                        ui.add_enabled_ui(prefs.scope.show != Show::Xy, |ui| {
                            egui::ComboBox::from_id_salt("osc-time")
                                .selected_text(text(TIMES[prefs.scope.time]))
                                .width(98.0)
                                .show_ui(ui, |ui| {
                                    for (i, t) in TIMES.iter().enumerate() {
                                        ui.selectable_value(&mut prefs.scope.time, i, text(*t));
                                    }
                                })
                                .response
                                .on_hover_text(tr("Time across one division. The wheel over the picture changes it."));
                        });
                    }
                    2 => {
                        let text = |l: f32| format!("{l}/div");
                        egui::ComboBox::from_id_salt("osc-level")
                            .selected_text(text(LEVELS[prefs.scope.level]))
                            .width(98.0)
                            .show_ui(ui, |ui| {
                                for (i, l) in LEVELS.iter().enumerate() {
                                    ui.selectable_value(&mut prefs.scope.level, i, text(*l));
                                }
                            })
                            .response
                            .on_hover_text(tr("Level up one division; full scale is 1. Shift and the wheel over the picture change it."));
                    }
                    3 => {
                        ui.add_enabled_ui(prefs.scope.show != Show::Xy, |ui| {
                            ui.menu_button(tr("Trigger"), |ui| trigger_menu(ui, &mut prefs.scope));
                        });
                    }
                    4 => {
                        ui.menu_button(tr("Display"), |ui| {
                            let dim = ui.visuals().weak_text_color();
                            ui.label(RichText::new(tr("Persistence")).color(dim));
                            for (g, l) in GLOWS {
                                ui.radio_value(&mut prefs.scope.glow, g, tr(l));
                            }
                            ui.separator();
                            ui.label(RichText::new(tr("Colors")).color(dim));
                            for (s, l) in SCHEMES {
                                ui.radio_value(&mut prefs.scheme, s, tr(l));
                            }
                            ui.separator();
                            ui.label(RichText::new(tr("Pictures a second")).color(dim));
                            ui.horizontal(|ui| {
                                for f in FPS {
                                    ui.radio_value(&mut prefs.fps, f, f.to_string());
                                }
                            });
                        });
                    }
                    5 => {
                        if ui
                            .button(tr("Auto set"))
                            .on_hover_text(tr("Picks the time and level that suit what is playing."))
                            .clicked()
                        {
                            sc.auto_set(&mut prefs.scope);
                        }
                    }
                    _ => {
                        if ui
                            .add(egui::Button::new(tr("Hold")).selected(sc.held))
                            .on_hover_text(tr("Freezes the picture; time and level can still be changed."))
                            .clicked()
                        {
                            sc.held = !sc.held;
                            if sc.held {
                                sc.keep_more(&prefs.scope, st.is_playing());
                            } else {
                                sc.armed = af2_engine::scope::written();
                            }
                        }
                    }
                }
            }
        });
    }
    if prefs.scope.mode != before.scope.mode {
        sc.armed = af2_engine::scope::written();
        sc.held = false;
    }
    if *prefs != before {
        sc.shape.clear();
        sc.ruler = None;
        prefs.save();
    }
}

impl Scope {
    /// On Hold: reach back for a longer stretch around what is on show, so
    /// it can still be zoomed out.
    fn keep_more(&mut self, p: &ScopePrefs, playing: bool) {
        if !playing || p.show == Show::Xy {
            return;
        }
        let n = ((self.rate as f64 * 1.2) as usize).min(af2_engine::scope::CAPACITY);
        if n <= self.cap.len() {
            return;
        }
        self.cap = af2_engine::scope::latest(n);
        self.shape.clear();
        let free = ScopePrefs { mode: Mode::Auto, ..p.clone() };
        self.trigger(&free, false, 0);
    }
}

fn trigger_menu(ui: &mut egui::Ui, p: &mut ScopePrefs) {
    for (m, l, tip) in MODES {
        ui.radio_value(&mut p.mode, m, tr(l)).on_hover_text(tr(tip));
    }
    if p.channels() == 2 {
        ui.separator();
        for (k, n) in p.names().into_iter().enumerate() {
            ui.radio_value(&mut p.second, k == 1, tr(n));
        }
    }
    ui.separator();
    ui.radio_value(&mut p.falling, false, tr("Rising edge"));
    ui.radio_value(&mut p.falling, true, tr("Falling edge"));
    ui.separator();
    ui.checkbox(&mut p.hf_reject, tr("Ignore high frequencies"))
        .on_hover_text(tr("Triggers on the bass alone, which holds full mixes steadier."));
    if ui
        .button(tr("Level to zero"))
        .on_hover_text(tr("Or drag the arrow at the picture's right edge."))
        .clicked()
    {
        p.trigger = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, rate: f64, n: usize, phase: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (0.5 * (std::f64::consts::TAU * hz * i as f64 / rate + phase).sin()) as f32)
            .collect()
    }

    #[test]
    fn follows_the_wave_between_samples() {
        // 9 kHz at 48 kHz: 5.3 samples a cycle, where straight lines are far off.
        let s = sine(9000.0, 48_000.0, 200, 0.3);
        for k in 0..400 {
            let x = 60.0 + k as f64 * 0.17;
            let want = 0.5 * (std::f64::consts::TAU * 9000.0 * x / 48_000.0 + 0.3).sin();
            assert!((between(&s, x) as f64 - want).abs() < 0.004, "{x}");
        }
        assert_eq!(between(&s, 77.0), s[77]);
    }

    #[test]
    fn a_steady_tone_stands_still() {
        // Whatever moment the capture ends on, the trace starts at the
        // same place in the cycle, to a small part of a sample.
        let p = ScopePrefs { show: Show::Mono, trigger: 0.1, ..Default::default() };
        for falling in [false, true] {
            let p = ScopePrefs { falling, ..p.clone() };
            let mut sc = Scope::default();
            for k in 0..20 {
                let s = sine(1234.5, 48_000.0, 4000, k as f64 * 0.71);
                sc.cap = s.iter().map(|&x| [x, x]).collect();
                assert!(sc.trigger(&p, true, 0));
                assert_eq!(sc.status, Status::Triggered);
                let m = channel(&sc.cap, Show::Mono, 0);
                assert!((between(&m, sc.at) - 0.1).abs() < 1e-3);
                let rises = between(&m, sc.at + 0.5) > between(&m, sc.at - 0.5);
                assert_eq!(rises, !falling);
            }
        }
    }

    #[test]
    fn noise_near_the_level_does_not_retrigger() {
        let mut s = sine(100.0, 48_000.0, 4800, 0.0);
        for (i, x) in s.iter_mut().enumerate() {
            *x += if i % 2 == 0 { 0.004 } else { -0.004 };
        }
        // Ten cycles, one rising crossing each (the first starts on it).
        let n = crossings(&s, 0.0, false, 0.0125, 0, s.len()).len();
        assert!((9..=10).contains(&n), "{n}");
    }

    #[test]
    fn modes_without_a_crossing() {
        let mut sc = Scope { cap: vec![[0.0; 2]; 5000], ..Default::default() };
        let mut p = ScopePrefs::default();
        assert!(sc.trigger(&p, true, 0));
        assert_eq!(sc.status, Status::Free);
        p.mode = Mode::Normal;
        assert!(!sc.trigger(&p, true, 0));
        assert_eq!(sc.status, Status::Waiting);
        // Single waits for sound after it was armed, then holds.
        p.mode = Mode::Single;
        sc.cap = sine(440.0, 48_000.0, 5000, 0.0).iter().map(|&x| [x, x]).collect();
        sc.armed = 9000;
        assert!(!sc.trigger(&p, true, 9000));
        assert!(!sc.held);
        assert!(sc.trigger(&p, true, 14_000));
        assert!(sc.held);
    }

    #[test]
    fn reads_level_and_pitch() {
        for hz in [41.2, 440.0, 1234.5, 5000.0] {
            for rate in [44_100.0, 96_000.0] {
                let r = read(&sine(hz, rate, (rate * 0.1) as usize, 1.0), rate as f32);
                let got = r.hz.unwrap_or(0.0) as f64;
                assert!((got / hz - 1.0).abs() < 0.002, "{hz} at {rate}: {got}");
                assert!((r.pp - 1.0).abs() < 0.03, "{}", r.pp);
                assert!((r.rms - 0.3536).abs() < 0.02, "{}", r.rms);
            }
        }
        let mut x = 1u32;
        let noise: Vec<f32> = (0..4800)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                x as f32 / u32::MAX as f32 - 0.5
            })
            .collect();
        assert_eq!(read(&noise, 48_000.0).hz, None);
        assert_eq!(read(&[0.0; 4800], 48_000.0).hz, None);
        assert_eq!(note_text(440.0), "A4");
        assert_eq!(note_text(261.63), "C4");
    }

    #[test]
    fn auto_set_fits_the_sound() {
        let sc = Scope {
            cap: sine(440.0, 48_000.0, 9600, 0.0).iter().map(|&x| [x * 0.1, x * 0.1]).collect(),
            ..Default::default()
        };
        let mut p = ScopePrefs { trigger: 0.7, ..Default::default() };
        sc.auto_set(&mut p);
        assert_eq!(TIMES[p.time], 1e-3);
        assert_eq!(LEVELS[p.level], 0.05);
        assert_eq!(p.trigger, 0.0);
    }

    #[test]
    fn draws_at_any_size_and_setting() {
        let cap: Vec<[f32; 2]> = sine(440.0, 48_000.0, 60_000, 0.0)
            .iter()
            .zip(sine(554.0, 48_000.0, 60_000, 0.4))
            .map(|(&a, b)| [a * 3.0, b])
            .collect();
        for (show, _) in SHOWS {
            for time in 0..TIMES.len() {
                for (w, h) in [(16, 16), (300, 120)] {
                    let p = ScopePrefs { show, time, level: time % LEVELS.len(), ..Default::default() };
                    let n = if show == Show::Xy { 1600 } else { cap.len() };
                    let mut sc = Scope { cap: cap[..n].to_vec(), ..Default::default() };
                    sc.trigger(&p, true, 0);
                    sc.expose(&p, w, h, 0.03, 1.0);
                    assert!(sc.lit.lit.iter().flatten().all(|x| x.is_finite()));
                    assert_eq!(sc.lit.image([0.0; 3], [255.0; 3], [9.0; 3]).size, [w, h]);
                }
            }
        }
        // Nothing captured, and a zoom past what a held capture has.
        let mut sc = Scope::default();
        sc.expose(&ScopePrefs::default(), 64, 64, 0.03, 1.0);
    }

    #[test]
    fn bad_saved_settings_fall_back() {
        assert_eq!(ScopePrefs::from_value(None), ScopePrefs::default());
        let v = serde_json::json!({"time": 99, "level": 99, "trigger": 7.0});
        let p = ScopePrefs::from_value(Some(&v));
        assert_eq!((p.time, p.level, p.trigger), (TIMES.len() - 1, LEVELS.len() - 1, 1.0));
    }

    /// `cargo test --release -p audiform2 scope_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn scope_cost() {
        let cap: Vec<[f32; 2]> = sine(440.0, 48_000.0, 48_000, 0.0)
            .iter()
            .zip(sine(3554.0, 48_000.0, 48_000, 0.4))
            .map(|(&a, b)| [a, b])
            .collect();
        for (show, time, n) in [(Show::Split, 2, 5000), (Show::Split, 6, 5000), (Show::Split, 10, 48_000), (Show::Xy, 6, 1600)] {
            let p = ScopePrefs { show, time, ..Default::default() };
            let mut sc = Scope { cap: cap[..n].to_vec(), ..Default::default() };
            let t = Instant::now();
            for _ in 0..100 {
                sc.trigger(&p, true, 0);
                sc.expose(&p, 1200, 800, 0.03, 1.5);
                std::hint::black_box(sc.lit.image([0.0; 3], [255.0; 3], [9.0; 3]));
            }
            println!("{show:?} {}: {:.2} ms a picture", time_text(TIMES[time]), t.elapsed().as_secs_f64() * 10.0);
        }
    }
}
