// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Renders the themes' start-up jingles (`assets/jingles/*.flac`), all
//! composed for AudiForm 2 and made here from plain DSP: additive and FM
//! bells, plucked strings (Karplus-Strong), band-limited saws and pulses,
//! filtered noise, and AudiForm 2's own reverb, filters and loudness
//! meter. Each is timed to its theme's splash or boot sequence (see
//! `app/src/splash.rs` and `hud::boot`), levelled to the same loudness
//! with its peaks under -3 dBFS, and faded at both ends.
//!
//! `cargo run --release -p af2-io --example render_jingles -- [out dir]
//! [names...]` (by default all of them, into `assets/jingles`).

use af2_core::AudioBuffer;
use af2_dsp::biquad::{Biquad, Kind};
use af2_dsp::live::Live;

const SR: f32 = 48_000.0;
/// Integrated loudness every jingle is levelled to (LUFS).
const TARGET_LUFS: f64 = -16.5;
/// The highest a peak may reach (dBFS), a little under -3 for safety.
const CEILING_DB: f32 = -3.3;
/// The longest a jingle may run (seconds).
const MAX_SECS: f32 = 3.5;

// ------------------------------------------------------------ toolkit

fn ns(secs: f32) -> usize {
    (secs.max(0.0) * SR) as usize
}

fn hz(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

const TAU: f32 = std::f32::consts::TAU;

/// A small deterministic random source (xorshift).
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }
    /// -1..1
    fn bi(&mut self) -> f32 {
        self.next() * 2.0 - 1.0
    }
}

#[derive(Clone)]
struct Mix {
    l: Vec<f32>,
    r: Vec<f32>,
}

impl Mix {
    fn new(secs: f32) -> Mix {
        Mix {
            l: vec![0.0; ns(secs)],
            r: vec![0.0; ns(secs)],
        }
    }
    fn len(&self) -> usize {
        self.l.len()
    }
    /// Adds a mono sound at `at` seconds, equal-power panned (-1..1).
    fn add(&mut self, at: f32, sig: &[f32], gain: f32, pan: f32) {
        let a = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        let (gl, gr) = (a.cos() * gain, a.sin() * gain);
        let o = ns(at);
        for (i, s) in sig.iter().enumerate() {
            let k = o + i;
            if k >= self.len() {
                break;
            }
            self.l[k] += s * gl;
            self.r[k] += s * gr;
        }
    }
    fn add_mix(&mut self, at: f32, m: &Mix, gain: f32) {
        let o = ns(at);
        for i in 0..m.len() {
            let k = o + i;
            if k >= self.len() {
                break;
            }
            self.l[k] += m.l[i] * gain;
            self.r[k] += m.r[i] * gain;
        }
    }
}

/// Band-limited step correction (polyBLEP).
fn blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// A band-limited sawtooth following `f(t)` Hz for `secs`.
fn saw(secs: f32, phase: f32, f: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut p = phase;
    (0..ns(secs))
        .map(|i| {
            let dt = (f(i as f32 / SR) / SR).min(0.45);
            let y = 2.0 * p - 1.0 - blep(p, dt);
            p += dt;
            if p >= 1.0 {
                p -= 1.0;
            }
            y
        })
        .collect()
}

/// A band-limited pulse of width `duty` following `f(t)`.
fn pulse(secs: f32, duty: f32, f: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut p = 0.0f32;
    (0..ns(secs))
        .map(|i| {
            let dt = (f(i as f32 / SR) / SR).min(0.45);
            let mut y = if p < duty { 1.0 } else { -1.0 };
            y += blep(p, dt);
            let q = (p - duty + 1.0) % 1.0;
            y -= blep(q, dt);
            p += dt;
            if p >= 1.0 {
                p -= 1.0;
            }
            y
        })
        .collect()
}

/// Sine following `f(t)` Hz.
fn sine(secs: f32, f: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut p = 0.0f32;
    (0..ns(secs))
        .map(|i| {
            let y = (p * TAU).sin();
            p = (p + f(i as f32 / SR) / SR).fract();
            y
        })
        .collect()
}

fn noise(secs: f32, seed: u32) -> Vec<f32> {
    let mut r = Rng(seed | 1);
    (0..ns(secs)).map(|_| r.bi()).collect()
}

/// Multiplies by an envelope `e(t)`.
fn env(mut s: Vec<f32>, e: impl Fn(f32) -> f32) -> Vec<f32> {
    for (i, x) in s.iter_mut().enumerate() {
        *x *= e(i as f32 / SR);
    }
    s
}

/// Attack `a` (linear), then exponential decay with time constant `tau`.
fn ad(a: f32, tau: f32) -> impl Fn(f32) -> f32 {
    move |t| {
        if t < a {
            t / a.max(1e-5)
        } else {
            (-(t - a) / tau).exp()
        }
    }
}

/// Attack `a`, hold to `hold`, release with time constant `tau`.
fn ahr(a: f32, hold: f32, tau: f32) -> impl Fn(f32) -> f32 {
    move |t| {
        if t < a {
            (t / a.max(1e-5)).powf(1.5)
        } else if t < hold {
            1.0
        } else {
            (-(t - hold) / tau).exp()
        }
    }
}

/// Additive bell: partials as (ratio, amplitude, decay time constant).
fn bell(f: f32, secs: f32, attack: f32, parts: &[(f32, f32, f32)]) -> Vec<f32> {
    let mut out = vec![0.0; ns(secs)];
    for &(ratio, amp, tau) in parts {
        let fr = f * ratio;
        if fr > SR * 0.45 {
            continue;
        }
        for (i, o) in out.iter_mut().enumerate() {
            let t = i as f32 / SR;
            let e = if t < attack { t / attack } else { (-(t - attack) / tau).exp() };
            *o += (t * fr * TAU).sin() * amp * e;
        }
    }
    out
}

/// Two-operator FM: carrier `f`, modulator at `ratio`, index `idx(t)`,
/// amplitude `amp(t)`.
fn fm(f: f32, secs: f32, ratio: f32, idx: impl Fn(f32) -> f32, amp: impl Fn(f32) -> f32) -> Vec<f32> {
    (0..ns(secs))
        .map(|i| {
            let t = i as f32 / SR;
            let m = (t * f * ratio * TAU).sin() * idx(t);
            (t * f * TAU + m).sin() * amp(t)
        })
        .collect()
}

/// A plucked string (Karplus-Strong with a tuned fractional delay).
/// `bright` 0..1 shapes the pick, `decay` is the loop gain per period
/// (0.99..0.9995), `pick` the pick position along the string (0..0.5).
fn pluck(f: f32, secs: f32, bright: f32, decay: f32, pick: f32, seed: u32) -> Vec<f32> {
    let period = SR / f;
    let total = period - 0.5;
    let n = total.floor().max(2.0) as usize;
    let frac = total - n as f32;
    let c = (1.0 - frac) / (1.0 + frac);
    let mut rng = Rng(seed | 1);
    // The excitation: noise, low-passed by `bright`, combed at the pick.
    let mut ex: Vec<f32> = Vec::with_capacity(n);
    let mut lp = 0.0;
    let k = 0.15 + 0.85 * bright;
    for _ in 0..n {
        lp += k * (rng.bi() - lp);
        ex.push(lp);
    }
    let d = ((pick * n as f32) as usize).max(1);
    let combed: Vec<f32> = (0..n).map(|i| ex[i] - if i >= d { ex[i - d] } else { 0.0 }).collect();
    let mean = combed.iter().sum::<f32>() / n as f32;
    let mut buf: Vec<f32> = combed.iter().map(|x| x - mean).collect();
    let mut out = Vec::with_capacity(ns(secs));
    let (mut idx, mut prev, mut ap_x, mut ap_y) = (0usize, 0.0f32, 0.0f32, 0.0f32);
    for _ in 0..ns(secs) {
        let x = buf[idx];
        let avg = 0.5 * (x + prev);
        prev = x;
        // Allpass for the fraction of a sample.
        let y = c * avg + ap_x - c * ap_y;
        ap_x = avg;
        ap_y = y;
        buf[idx] = y * decay;
        idx = (idx + 1) % n;
        out.push(x);
    }
    out
}

fn biquad(kind: Kind, f: f32, q: f32, gain_db: f32) -> Biquad {
    Biquad::new(kind, SR as f64, f.clamp(10.0, SR * 0.45) as f64, q as f64, gain_db as f64)
}

fn filter(mut s: Vec<f32>, kind: Kind, f: f32, q: f32) -> Vec<f32> {
    let mut b = biquad(kind, f, q, 0.0);
    for x in s.iter_mut() {
        *x = b.process(*x as f64) as f32;
    }
    s
}

/// A filter whose frequency follows `f(t)`.
fn sweep(mut s: Vec<f32>, kind: Kind, q: f32, f: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut b = biquad(kind, f(0.0), q, 0.0);
    for (i, x) in s.iter_mut().enumerate() {
        if i % 32 == 0 {
            b.set_coeffs_from(&biquad(kind, f(i as f32 / SR), q, 0.0));
        }
        *x = b.process(*x as f64) as f32;
    }
    s
}

fn filter_mix(m: &mut Mix, kind: Kind, f: f32, q: f32, gain_db: f32) {
    let (mut a, mut b) = (biquad(kind, f, q, gain_db), biquad(kind, f, q, gain_db));
    for i in 0..m.len() {
        m.l[i] = a.process(m.l[i] as f64) as f32;
        m.r[i] = b.process(m.r[i] as f64) as f32;
    }
}

/// AudiForm 2's reverb over the mix: room, damping, mix, width,
/// pre-delay (ms).
fn reverb(m: &mut Mix, room: f32, damp: f32, mix: f32, width: f32, pre_ms: f32) {
    let mut rv = af2_dsp::reverb::Reverb::new(SR as u32);
    rv.set(&[room, damp, mix, width, pre_ms]);
    for (l, r) in m.l.chunks_mut(512).zip(m.r.chunks_mut(512)) {
        rv.process(l, r);
    }
}

/// Reads `buf` `d` samples back (fractional, linear).
fn tap(buf: &[f32], pos: usize, d: f32) -> f32 {
    let n = buf.len();
    let p = pos as f32 + n as f32 - d;
    let i = p.floor() as usize;
    let fr = p - p.floor();
    buf[i % n] * (1.0 - fr) + buf[(i + 1) % n] * fr
}

/// Chorus: each side through a delay swaying at its own phase.
fn chorus(m: &mut Mix, depth_ms: f32, rate: f32, wet: f32) {
    let len = ns(0.05);
    let (mut bl, mut br) = (vec![0.0; len], vec![0.0; len]);
    for i in 0..m.len() {
        let t = i as f32 / SR;
        bl[i % len] = m.l[i];
        br[i % len] = m.r[i];
        let dl = (8.0 + depth_ms * (0.5 + 0.5 * (TAU * rate * t).sin())) * SR / 1000.0;
        let dr = (8.0 + depth_ms * (0.5 + 0.5 * (TAU * rate * t + 1.9).sin())) * SR / 1000.0;
        let (wl, wr) = (tap(&bl, i, dl), tap(&br, i, dr));
        m.l[i] = m.l[i] * (1.0 - wet * 0.5) + wr * wet;
        m.r[i] = m.r[i] * (1.0 - wet * 0.5) + wl * wet;
    }
}

/// Tape: wow and flutter (a swaying delay), a little saturation.
fn tape(m: &mut Mix, wow_ms: f32, wow_hz: f32, flutter_ms: f32, drive: f32) {
    let len = ns(0.06);
    let (mut bl, mut br) = (vec![0.0; len], vec![0.0; len]);
    for i in 0..m.len() {
        let t = i as f32 / SR;
        bl[i % len] = m.l[i];
        br[i % len] = m.r[i];
        let d = (12.0
            + wow_ms * (TAU * wow_hz * t).sin()
            + 0.4 * wow_ms * (TAU * wow_hz * 1.73 * t + 1.0).sin()
            + flutter_ms * (TAU * 6.8 * t).sin())
            * SR
            / 1000.0;
        let (l, r) = (tap(&bl, i, d), tap(&br, i, d));
        let sat = |x: f32| (x * drive).tanh() / drive.max(1e-3).tanh().max(1e-3);
        m.l[i] = if drive > 0.0 { sat(l) } else { l };
        m.r[i] = if drive > 0.0 { sat(r) } else { r };
    }
}

/// A stereo echo: `time` seconds, `fb` feedback, crossing sides.
fn pingpong(m: &mut Mix, time: f32, fb: f32, wet: f32) {
    let d = ns(time).max(1);
    let (mut bl, mut br) = (vec![0.0f32; d], vec![0.0f32; d]);
    for i in 0..m.len() {
        let k = i % d;
        let (el, er) = (bl[k], br[k]);
        bl[k] = m.r[i] * 0.7 + er * fb;
        br[k] = m.l[i] * 0.7 + el * fb;
        m.l[i] += el * wet;
        m.r[i] += er * wet;
    }
}

// ------------------------------------------------------- instruments

/// A soft mallet bell: mostly the fundamental, a little octave and
/// twelfth.
fn mallet(f: f32, secs: f32, tau: f32) -> Vec<f32> {
    bell(
        f,
        secs,
        0.004,
        &[(1.0, 1.0, tau), (2.0, 0.22, tau * 0.45), (3.0, 0.07, tau * 0.25), (4.17, 0.04, tau * 0.15)],
    )
}

/// A glassy, crisp FM ping (a slightly inharmonic modulator).
fn ping(f: f32, secs: f32, tau: f32, bite: f32) -> Vec<f32> {
    let a = fm(f, secs, 3.5, move |t| bite * (-t / 0.06).exp() + 0.15, ad(0.002, tau));
    let b = fm(f * 2.0, secs, 1.0, move |t| 0.6 * (-t / 0.2).exp(), ad(0.002, tau * 0.5));
    a.iter().zip(&b).map(|(x, y)| x * 0.8 + y * 0.25).collect()
}

/// An electric piano in the manner of a tine piano: an FM body whose
/// brightness falls away, a short metallic tine on the strike.
fn epiano(f: f32, secs: f32, vel: f32) -> Vec<f32> {
    let tau = 1.9 * (440.0 / f).powf(0.35);
    let body = fm(f, secs, 1.0, move |t| vel * (1.5 * (-t / 0.32).exp() + 0.25), ad(0.003, tau));
    let tine = fm(f, secs, 14.0, move |t| 0.9 * vel * (-t / 0.03).exp(), ad(0.001, 0.09));
    body.iter().zip(&tine).map(|(b, t)| b * 0.85 + t * 0.12 * vel).collect()
}

/// Detuned saws for a pad, `cents` apart.
fn saws(f: f32, secs: f32, cents: f32, seed: u32) -> Vec<f32> {
    let mut r = Rng(seed | 1);
    let mut out = vec![0.0; ns(secs)];
    for k in [-1.0f32, 0.0, 1.0] {
        let ff = f * 2f32.powf(k * cents / 1200.0);
        let s = saw(secs, r.next(), move |_| ff);
        for (o, x) in out.iter_mut().zip(s) {
            *o += x / 3.0;
        }
    }
    out
}

/// A struck glass: soft attack, sine with a touch of its octave and a
/// slow shimmer.
fn glass(f: f32, secs: f32, attack: f32, tau: f32) -> Vec<f32> {
    let s = sine(secs, move |t| f * (1.0 + 0.0015 * (TAU * 5.2 * t).sin()));
    let o = sine(secs, move |_| f * 2.0);
    let e = ahr(attack, attack, tau);
    s.iter()
        .zip(&o)
        .enumerate()
        .map(|(i, (a, b))| (a + 0.12 * b) * e(i as f32 / SR))
        .collect()
}

/// A rising bubble: a sine that sweeps up as it rings away.
fn bubble(f0: f32, tau: f32) -> Vec<f32> {
    let secs = tau * 6.0;
    let s = sine(secs, move |t| f0 * (1.0 + 2.2 * t / secs));
    env(s, move |t| {
        let a = (t / 0.0015).min(1.0);
        a * (-t / tau).exp()
    })
}

/// A short square beep through a small speaker.
fn beep(f: f32, secs: f32) -> Vec<f32> {
    let s = pulse(secs + 0.02, 0.5, move |_| f);
    let s = env(s, move |t| if t < 0.002 { t / 0.002 } else if t < secs { 1.0 } else { (-(t - secs) / 0.004).exp() });
    let s = filter(s, Kind::LowPass, 4200.0, 0.7);
    filter(s, Kind::HighPass, 380.0, 0.7)
}

// ------------------------------------------------------------ jingles

/// Zero Point: a holographic HUD wakes. A sub thump as the window
/// powers up, three crisp glass pings on the three rings rippling out
/// (stacked fifths, rising), data blips as the wordmark's letters lock
/// in, a whoosh with the light bar, and a cool major-ninth bloom.
fn zero_point() -> Mix {
    let mut m = Mix::new(2.7);
    let thump = env(sine(0.5, |t| 38.0 + 40.0 * (-t / 0.08).exp()), ad(0.004, 0.12));
    m.add(0.0, &thump, 0.55, 0.0);
    for (k, (n, pan)) in [(76.0, -0.35), (83.0, 0.35), (90.0, 0.0)].into_iter().enumerate() {
        let p = ping(hz(n), 1.6, 0.55, 2.6);
        m.add(0.18 * k as f32, &p, 0.30 - 0.04 * k as f32, pan);
    }
    // The letters lock in (A U D I F O R M _ 2), up a pentatonic.
    let steps = [88.0, 90.0, 92.0, 95.0, 97.0, 95.0, 97.0, 100.0, 0.0, 102.0];
    for (i, n) in steps.iter().enumerate() {
        if *n == 0.0 {
            continue;
        }
        let at = 0.5 + 0.07 * i as f32;
        let b = env(sine(0.04, move |_| hz(*n)), ad(0.001, 0.008));
        m.add(at, &b, 0.07, if i % 2 == 0 { -0.6 } else { 0.6 });
    }
    // The light bar sweeping open.
    let w = sweep(noise(0.8, 7), Kind::BandPass, 2.5, |t| 900.0 * (6.0f32).powf(t / 0.6));
    let w = env(w, |t| (t / 0.4).min(1.0) * (-(t - 0.4).max(0.0) / 0.12).exp());
    m.add(0.55, &w, 0.12, -0.3);
    m.add(0.57, &w, 0.12, 0.3);
    // The bloom: E major ninth, airy.
    for (i, n) in [64.0, 71.0, 75.0, 78.0, 83.0].into_iter().enumerate() {
        let g = glass(hz(n), 2.0, 0.22, 0.5);
        let g = env(g, ahr(0.001, 0.9, 0.55));
        m.add(0.6 + 0.02 * i as f32, &g, 0.075, -0.4 + 0.2 * i as f32);
    }
    let accent = ping(hz(95.0), 1.2, 0.5, 1.4);
    m.add(1.2, &accent, 0.1, 0.25);
    chorus(&mut m, 2.0, 0.4, 0.3);
    reverb(&mut m, 0.7, 0.35, 0.24, 1.0, 12.0);
    m
}

/// Solar Flare: an amber sun gathering. Warm detuned saws swell as
/// their filter opens, a bright streak climbs an octave like a flare,
/// and at the top the chord blooms over a low glowing boom.
fn solar_flare() -> Mix {
    let mut m = Mix::new(2.9);
    let chord = [50.0, 57.0, 62.0, 66.0, 69.0];
    for (i, n) in chord.into_iter().enumerate() {
        let s = saws(hz(n), 2.8, 9.0, 11 + i as u32);
        let s = sweep(s, Kind::LowPass, 0.9, |t| {
            if t < 1.25 {
                260.0 * (14.0f32).powf((t / 1.25).powf(1.6))
            } else {
                3640.0 * (-(t - 1.25) / 0.9).exp() + 500.0
            }
        });
        let s = env(s, |t| {
            if t < 1.25 {
                (t / 1.25).powf(1.4)
            } else {
                (-(t - 1.25) / 0.65).exp()
            }
        });
        m.add(0.0, &s, 0.11, -0.5 + 0.25 * i as f32);
    }
    // The flare's streak.
    let streak = sine(1.6, |t| hz(69.0) * 2f32.powf((t / 1.25).min(1.0)));
    let streak = env(streak, |t| (t / 1.25).min(1.0).powf(2.0) * (-(t - 1.25).max(0.0) / 0.12).exp());
    m.add(0.0, &streak, 0.07, 0.15);
    let riser = sweep(noise(1.5, 3), Kind::BandPass, 1.6, |t| 400.0 * (18.0f32).powf((t / 1.3).min(1.0)));
    let riser = env(riser, |t| (t / 1.25).min(1.0).powf(2.0) * (-(t - 1.25).max(0.0) / 0.1).exp());
    m.add(0.0, &riser, 0.09, -0.2);
    // The bloom.
    let boom = env(sine(1.6, |t| hz(38.0) * (1.0 + 0.4 * (-t / 0.05).exp())), ad(0.006, 0.45));
    m.add(1.25, &boom, 0.42, 0.0);
    for (i, n) in [74.0, 76.0, 81.0, 86.0].into_iter().enumerate() {
        let b = bell(hz(n), 1.6, 0.01, &[(1.0, 1.0, 0.55), (2.0, 0.3, 0.25), (3.0, 0.1, 0.12)]);
        m.add(1.25 + 0.03 * i as f32, &b, 0.07, -0.45 + 0.3 * i as f32);
    }
    chorus(&mut m, 3.0, 0.3, 0.25);
    reverb(&mut m, 0.75, 0.55, 0.26, 1.0, 20.0);
    m
}

/// Neon Abyss: sinking into dark water. A deep sub falls away, water
/// gurgles through a resonant filter that dives and surfaces, a few
/// slow bubbles rise, and a cool C sharp minor ninth glows up through a
/// swaying filter, a cyan ping on top.
fn neon_abyss() -> Mix {
    let mut m = Mix::new(3.0);
    let sub = env(sine(2.0, |t| 58.0 - 16.0 * (t / 1.6).min(1.0)), ahr(0.08, 0.3, 0.6));
    m.add(0.0, &sub, 0.5, 0.0);
    for (side, ph) in [(-0.6f32, 0.0f32), (0.6, 1.7)] {
        let w = sweep(noise(2.0, 21 + (ph * 10.0) as u32), Kind::BandPass, 7.0, move |t| {
            let base = if t < 0.7 {
                2600.0 * (0.12f32).powf(t / 0.7)
            } else {
                312.0 * (3.0f32).powf(((t - 0.7) / 1.0).min(1.0))
            };
            base * (1.0 + 0.35 * (TAU * 2.6 * t + ph).sin())
        });
        let w = env(w, |t| (t / 0.15).min(1.0) * (-(t - 0.6).max(0.0) / 0.5).exp());
        m.add(0.0, &w, 0.14, side);
    }
    for (at, f, pan) in [(0.3, 330.0, -0.4), (0.55, 420.0, 0.3), (0.72, 290.0, 0.1), (1.05, 510.0, -0.2)] {
        let b = filter(bubble(f, 0.035), Kind::LowPass, 1800.0, 0.7);
        m.add(at, &b, 0.22, pan);
    }
    for (i, n) in [49.0, 56.0, 63.0, 64.0, 68.0].into_iter().enumerate() {
        let s = saws(hz(n), 2.2, 7.0, 40 + i as u32);
        let s = sweep(s, Kind::LowPass, 3.0, |t| 500.0 + 900.0 * (0.5 - 0.5 * (TAU * 0.9 * t).cos()));
        let s = env(s, ahr(0.35, 0.9, 0.55));
        m.add(0.85, &s, 0.085, -0.5 + 0.25 * i as f32);
    }
    let p = filter(ping(hz(80.0), 1.6, 0.6, 1.6), Kind::LowPass, 3500.0, 0.7);
    m.add(0.9, &p, 0.14, 0.2);
    chorus(&mut m, 4.0, 0.25, 0.35);
    reverb(&mut m, 0.85, 0.6, 0.3, 1.0, 25.0);
    m
}

/// Synth Sunset: driving into an 80s sunset. A plucky pulse arpeggio
/// in sixteenths over C minor and A flat, a pumping bass under it, an
/// echo bouncing side to side, then a wide B flat chord with a big
/// gated snare.
fn synth_sunset() -> Mix {
    let mut m = Mix::new(3.0);
    let step = 0.09;
    let arps = [
        [60.0, 67.0, 72.0, 75.0, 79.0, 74.0, 75.0, 79.0],
        [56.0, 63.0, 68.0, 72.0, 75.0, 70.0, 72.0, 75.0],
    ];
    let mut arp = Mix::new(3.0);
    for (b, bar) in arps.iter().enumerate() {
        for (i, n) in bar.iter().enumerate() {
            let at = step * (b * 8 + i) as f32;
            let f = hz(*n);
            let s = pulse(0.3, 0.3, move |_| f);
            let s = sweep(s, Kind::LowPass, 2.0, |t| 900.0 + 5200.0 * (-t / 0.06).exp());
            let s = env(s, ad(0.002, 0.07));
            arp.add(at, &s, 0.16, 0.0);
        }
    }
    pingpong(&mut arp, step * 3.0, 0.38, 0.45);
    m.add_mix(0.0, &arp, 1.0);
    for (b, root) in [36.0, 32.0].into_iter().enumerate() {
        for k in 0..4 {
            let at = step * (b * 8 + k * 2) as f32;
            let f = hz(root);
            let s = saw(0.2, 0.0, move |_| f);
            let s = sweep(s, Kind::LowPass, 1.2, |t| 220.0 + 1400.0 * (-t / 0.05).exp());
            let s = env(s, ahr(0.003, 0.12, 0.03));
            m.add(at, &s, 0.3, 0.0);
        }
    }
    // The landing.
    let land = step * 16.0;
    let bass = {
        let f = hz(34.0);
        let s = saw(1.5, 0.0, move |_| f);
        let s = sweep(s, Kind::LowPass, 1.0, |t| 200.0 + 1200.0 * (-t / 0.12).exp());
        env(s, ahr(0.003, 0.6, 0.35))
    };
    m.add(land, &bass, 0.32, 0.0);
    let mut pad = Mix::new(1.5);
    for (i, n) in [58.0, 65.0, 70.0, 74.0, 77.0].into_iter().enumerate() {
        let s = saws(hz(n), 1.5, 12.0, 60 + i as u32);
        let s = filter(s, Kind::LowPass, 3200.0, 0.8);
        let s = env(s, ahr(0.01, 0.55, 0.4));
        pad.add(0.0, &s, 0.09, -0.6 + 0.3 * i as f32);
    }
    chorus(&mut pad, 3.5, 0.5, 0.5);
    m.add_mix(land, &pad, 1.0);
    // Gated snare: a crack and a short, cut-off room.
    let mut snare = Mix::new(0.5);
    let crack = env(filter(noise(0.4, 99), Kind::HighPass, 900.0, 0.7), ad(0.001, 0.07));
    let body = env(sine(0.3, |t| 190.0 + 60.0 * (-t / 0.02).exp()), ad(0.001, 0.05));
    snare.add(0.0, &crack, 0.4, 0.0);
    snare.add(0.0, &body, 0.35, 0.0);
    reverb(&mut snare, 0.9, 0.3, 0.6, 1.0, 0.0);
    for i in 0..snare.len() {
        let t = i as f32 / SR;
        let g = if t < 0.24 { 1.0 } else { (-(t - 0.24) / 0.012).exp() };
        snare.l[i] *= g;
        snare.r[i] *= g;
    }
    m.add_mix(land, &snare, 0.9);
    reverb(&mut m, 0.6, 0.4, 0.15, 1.0, 10.0);
    m
}

/// Studio Lite: plain and gentle. Two soft mallet notes, up a fourth,
/// in a small room.
fn studio_lite() -> Mix {
    let mut m = Mix::new(2.0);
    m.add(0.0, &mallet(hz(76.0), 1.9, 0.6), 0.3, -0.1);
    m.add(0.24, &mallet(hz(81.0), 1.7, 0.7), 0.3, 0.1);
    reverb(&mut m, 0.45, 0.6, 0.14, 0.7, 6.0);
    m
}

/// Analog: a walnut desk and a tape machine. A tine piano rolls a B flat
/// major ninth, a short melody steps down through it, and it settles on
/// F major ninth, the whole thing wavering a little on tape, with a
/// gentle side-to-side tremolo.
fn analog() -> Mix {
    let mut m = Mix::new(3.4);
    let roll = |m: &mut Mix, at: f32, notes: &[f32], vel: f32| {
        for (i, n) in notes.iter().enumerate() {
            let e = epiano(hz(*n), 3.0, vel);
            m.add(at + 0.022 * i as f32, &e, 0.11, -0.3 + 0.15 * i as f32);
        }
    };
    roll(&mut m, 0.0, &[46.0, 53.0, 57.0, 60.0, 62.0], 0.8);
    for (at, n, vel) in [(0.42, 77.0, 0.9), (0.6, 76.0, 0.7), (0.8, 72.0, 0.8), (0.98, 74.0, 0.65)] {
        let e = env(epiano(hz(n), 1.6, vel), ahr(0.001, 0.35, 0.25));
        m.add(at, &e, 0.15, 0.15);
    }
    roll(&mut m, 1.18, &[41.0, 53.0, 57.0, 64.0, 67.0, 69.0], 0.95);
    // Tremolo across the stereo field.
    for i in 0..m.len() {
        let t = i as f32 / SR;
        let w = 0.18 * (TAU * 4.6 * t).sin();
        m.l[i] *= 1.0 + w;
        m.r[i] *= 1.0 - w;
    }
    tape(&mut m, 0.9, 0.55, 0.035, 1.6);
    filter_mix(&mut m, Kind::LowPass, 8500.0, 0.7, 0.0);
    filter_mix(&mut m, Kind::LowShelf, 180.0, 0.7, 2.0);
    reverb(&mut m, 0.55, 0.65, 0.16, 0.8, 15.0);
    m
}

/// Moonlight Aero: smoky glass under the stars. Glass tones of a B
/// major ninth breathe in one by one, high starlight glints scatter
/// across the sky, all in a wide, airy space.
fn moonlight_aero() -> Mix {
    let mut m = Mix::new(3.4);
    for (i, n) in [71.0, 78.0, 85.0, 87.0].into_iter().enumerate() {
        let g = glass(hz(n), 3.2, 0.35, 0.9);
        let g = env(g, ahr(0.001, 1.5 - 0.1 * i as f32, 0.6));
        m.add(0.15 * i as f32, &g, 0.07, -0.45 + 0.3 * i as f32);
    }
    let stars = [95.0, 97.0, 99.0, 102.0, 104.0, 107.0];
    let mut r = Rng(1234);
    for k in 0..14 {
        let at = 0.2 + 2.0 * (k as f32 / 14.0) + 0.08 * r.bi();
        let n = stars[(r.next() * stars.len() as f32) as usize % stars.len()];
        let b = bell(hz(n), 0.9, 0.002, &[(1.0, 1.0, 0.25), (2.76, 0.2, 0.08)]);
        m.add(at, &b, 0.035 + 0.02 * r.next(), r.bi() * 0.9);
    }
    chorus(&mut m, 2.5, 0.2, 0.3);
    reverb(&mut m, 0.92, 0.2, 0.42, 1.0, 30.0);
    m
}

/// Prism: light split into colours. A bright bell arpeggio races up D
/// Lydian, panning across the spectrum left to right, and bursts into a
/// sparkling chord over a soft low fifth.
fn prism() -> Mix {
    let mut m = Mix::new(2.8);
    let notes = [62.0, 66.0, 69.0, 73.0, 76.0, 80.0, 81.0, 85.0, 88.0, 92.0];
    for (i, n) in notes.iter().enumerate() {
        let f = hz(*n);
        let a = fm(f, 1.2, 2.0, |t| 1.2 * (-t / 0.08).exp() + 0.1, ad(0.001, 0.35));
        let s = fm(f, 1.2, 3.5, |t| 0.8 * (-t / 0.03).exp(), ad(0.001, 0.12));
        let b: Vec<f32> = a.iter().zip(&s).map(|(x, y)| x * 0.8 + y * 0.2).collect();
        m.add(0.055 * i as f32, &b, 0.13, -0.9 + 1.8 * i as f32 / (notes.len() - 1) as f32);
    }
    let burst = 0.6;
    for (i, n) in [86.0, 90.0, 93.0, 97.0].into_iter().enumerate() {
        let b = bell(hz(n), 1.9, 0.002, &[(1.0, 1.0, 0.7), (2.0, 0.25, 0.3), (3.0, 0.1, 0.15)]);
        m.add(burst + 0.012 * i as f32, &b, 0.075, -0.6 + 0.4 * i as f32);
    }
    // Glints trilling on.
    for k in 0..8 {
        let n = if k % 2 == 0 { 100.0 } else { 98.0 };
        let b = bell(hz(n), 0.5, 0.002, &[(1.0, 1.0, 0.1)]);
        m.add(burst + 0.08 + 0.06 * k as f32, &b, 0.05 * (1.0 - k as f32 / 9.0), if k % 2 == 0 { 0.7 } else { -0.7 });
    }
    for n in [50.0, 57.0] {
        let g = env(glass(hz(n), 2.2, 0.2, 0.8), ahr(0.001, 1.0, 0.5));
        m.add(0.0, &g, 0.12, 0.0);
    }
    pingpong(&mut m, 0.165, 0.3, 0.25);
    reverb(&mut m, 0.75, 0.3, 0.25, 1.0, 10.0);
    m
}

/// Grey Desktop '95: a beige PC of the mid-1990s and its sound card.
/// A tiny speaker beep as it starts, then two-operator FM, as the sound
/// cards of the day made it: four notes that ask and answer over a soft
/// FM string chord that swells in, and a last chime from the high end.
fn grey_desktop_95() -> Mix {
    let mut m = Mix::new(3.0);
    m.add(0.0, &beep(1046.5, 0.05), 0.06, 0.0);
    for (at, n) in [(0.2, 72.0), (0.34, 79.0), (0.48, 76.0), (0.62, 81.0)] {
        let f = hz(n);
        let hold = if n == 81.0 { 1.3 } else { 0.25 };
        let e = fm(f, 2.2, 1.0, move |t| 2.2 * (-t / 0.18).exp() + 0.5, ahr(0.004, hold, 0.35));
        m.add(at, &e, 0.15, if n == 79.0 { 0.25 } else { -0.1 });
    }
    for (i, n) in [60.0, 65.0, 69.0, 76.0].into_iter().enumerate() {
        let f = hz(n);
        let s = fm(f, 2.6, 2.0, |_| 0.9, ahr(0.6, 1.3, 0.45));
        let v = fm(f * 1.004, 2.6, 2.0, |_| 0.9, ahr(0.6, 1.3, 0.45));
        let s: Vec<f32> = s.iter().zip(&v).map(|(a, b)| 0.5 * (a + b)).collect();
        m.add(0.2, &s, 0.05, -0.4 + 0.27 * i as f32);
    }
    let bass = fm(hz(48.0), 2.2, 1.0, |t| 1.5 * (-t / 0.2).exp() + 0.3, ahr(0.01, 1.0, 0.4));
    m.add(0.62, &bass, 0.16, 0.0);
    let chime = fm(hz(93.0), 1.4, 3.0, |t| 1.4 * (-t / 0.1).exp(), ad(0.002, 0.45));
    m.add(1.2, &chime, 0.06, 0.4);
    // The sound card's 22 kHz output and a modest room.
    filter_mix(&mut m, Kind::LowPass, 9500.0, 0.7, 0.0);
    reverb(&mut m, 0.6, 0.5, 0.16, 0.8, 8.0);
    m
}

/// Phosphor: a green-screen terminal wakes. A relay click as it powers
/// on, a soft tick as each letter of the wordmark settles, a patter of
/// keys as the status line types itself, then the terminal's two-tone
/// ready beep from a small case speaker.
fn phosphor() -> Mix {
    let mut m = Mix::new(2.4);
    let click = env(filter(noise(0.05, 5), Kind::BandPass, 2500.0, 1.5), ad(0.0005, 0.006));
    m.add(0.0, &click, 0.5, 0.0);
    let hum = env(sine(0.5, |_| 60.0), ad(0.01, 0.12));
    m.add(0.0, &hum, 0.25, 0.0);
    for i in 0..10 {
        if i == 8 {
            continue;
        }
        let at = 0.5 + 0.07 * i as f32;
        let f = if i % 2 == 0 { 1760.0 } else { 1568.0 };
        m.add(at, &beep(f, 0.022), 0.06, 0.0);
    }
    let mut r = Rng(42);
    let mut at = 0.92;
    while at < 1.58 {
        let k = env(filter(noise(0.02, 300 + (at * 1000.0) as u32), Kind::BandPass, 3200.0 + 800.0 * r.bi(), 2.0), ad(0.0004, 0.003));
        m.add(at, &k, 0.22, 0.2 * r.bi());
        at += 0.045 + 0.03 * r.next();
    }
    m.add(1.62, &beep(880.0, 0.08), 0.13, 0.0);
    m.add(1.72, &beep(1318.5, 0.16), 0.13, 0.0);
    // The case: a little boxy resonance, a small room.
    filter_mix(&mut m, Kind::Peak, 1900.0, 1.2, 4.0);
    reverb(&mut m, 0.3, 0.7, 0.1, 0.4, 2.0);
    m
}

/// The Mall's motif: four bell notes over a lush, slowed pad. `slow`
/// stretches its time; `night` darkens it, adds stars, more reverb.
fn mall(slow: f32, night: bool) -> Mix {
    let len = 2.75 * slow + 0.9;
    let mut m = Mix::new(len);
    let mut pad = Mix::new(len);
    let chords = [
        (0.0, [51.0, 58.0, 62.0, 65.0, 67.0]),
        (1.55 * slow, [44.0, 56.0, 60.0, 63.0, 67.0]),
    ];
    for (c, (at, notes)) in chords.iter().enumerate() {
        let hold = if c == 0 { 1.55 * slow } else { len - at - 0.7 };
        for (i, n) in notes.iter().enumerate() {
            let s = saws(hz(*n), hold + 0.9, 11.0, 80 + (c * 10 + i) as u32);
            let s = filter(s, Kind::LowPass, if night { 1200.0 } else { 1900.0 }, 0.8);
            let s = env(s, ahr(if c == 0 { 0.9 * slow } else { 0.25 }, hold, 0.35));
            pad.add(*at, &s, 0.07, -0.6 + 0.3 * i as f32);
        }
    }
    // Slowed down, as if off a worn tape.
    chorus(&mut pad, 4.0, 0.35, 0.5);
    m.add_mix(0.0, &pad, 1.0);
    // The bell motif, with the neon sign's strike.
    let motif = [(0.0, 82.0), (0.2, 79.0), (0.4, 84.0), (0.7, 77.0)];
    for (k, (dt, n)) in motif.iter().enumerate() {
        let at = 0.55 * slow.sqrt() + dt * slow;
        let vel = if k == 3 { 0.85 } else { 0.75 };
        let e = epiano(hz(*n), 2.0, vel);
        m.add(at, &e, 0.16, [-0.3, 0.3, -0.1, 0.15][k]);
        // Its echo an octave up, faint, like a second neon tube.
        let e2 = epiano(hz(*n + 12.0), 1.2, 0.5);
        m.add(at + 0.012, &e2, 0.035, 0.0);
    }
    let low = env(sine(len, |_| hz(39.0)), ahr(0.6 * slow, 1.55 * slow, 0.3));
    m.add(0.0, &low, 0.22, 0.0);
    let low2 = env(sine(len, |_| hz(32.0)), ahr(0.2, len - 1.55 * slow - 0.8, 0.3));
    m.add(1.55 * slow, &low2, 0.22, 0.0);
    if night {
        let mut r = Rng(555);
        for k in 0..10 {
            let at = 0.1 + 0.9 * (k as f32 / 10.0) + 0.05 * r.bi();
            let n = [96.0, 99.0, 101.0, 103.0][(r.next() * 4.0) as usize % 4];
            let b = bell(hz(n), 0.8, 0.002, &[(1.0, 1.0, 0.2)]);
            m.add(at, &b, 0.025, r.bi() * 0.9);
        }
    }
    tape(&mut m, 0.7, 0.4, 0.02, 0.0);
    if night {
        filter_mix(&mut m, Kind::LowPass, 5200.0, 0.7, 0.0);
        reverb(&mut m, 0.93, 0.45, 0.45, 1.0, 35.0);
    } else {
        filter_mix(&mut m, Kind::LowPass, 7500.0, 0.7, 0.0);
        reverb(&mut m, 0.82, 0.4, 0.3, 1.0, 22.0);
    }
    m
}

/// Undercurrent: deep water turning. A low rumble, bubbles rising
/// faster and higher as the title rises from the deep, and as it
/// breaks the surface a soft bell, muffled at first, ringing clear.
fn undercurrent() -> Mix {
    let mut m = Mix::new(3.2);
    let rumble = env(filter(noise(2.6, 9), Kind::LowPass, 140.0, 0.8), |t| (t / 0.5).min(1.0) * (-(t - 1.6).max(0.0) / 0.4).exp());
    m.add(0.0, &rumble, 0.35, 0.0);
    let sub = env(sine(2.6, |t| 44.0 + 4.0 * (TAU * 0.3 * t).sin()), ahr(0.4, 1.7, 0.4));
    m.add(0.0, &sub, 0.2, 0.0);
    let mut r = Rng(31);
    let mut at = 0.12;
    while at < 1.95 {
        let k = at / 1.95;
        let f = 280.0 + 900.0 * k + 250.0 * r.next();
        let b = sweep(bubble(f, 0.02 + 0.02 * r.next()), Kind::LowPass, 0.7, |_| 1400.0 + 2400.0 * k);
        m.add(at, &b, 0.16 + 0.1 * r.next(), r.bi() * 0.7);
        at += 0.16 - 0.1 * k + 0.08 * r.next();
    }
    let surface = 1.95;
    for (i, n) in [81.0, 88.0].into_iter().enumerate() {
        let b = bell(hz(n), 1.25, 0.006, &[(1.0, 1.0, 0.55), (2.0, 0.2, 0.25), (2.98, 0.08, 0.15)]);
        let b = sweep(b, Kind::LowPass, 0.7, |t| 900.0 * (12.0f32).powf((t / 0.25).min(1.0)));
        m.add(surface + 0.05 * i as f32, &b, 0.15, if i == 0 { -0.2 } else { 0.25 });
    }
    chorus(&mut m, 5.0, 0.3, 0.3);
    reverb(&mut m, 0.88, 0.55, 0.34, 1.0, 20.0);
    m
}

/// System: neutral, quiet, gets out of the way. One soft dyad, struck
/// almost together, a short ring.
fn system() -> Mix {
    let mut m = Mix::new(1.8);
    m.add(0.0, &mallet(hz(74.0), 1.7, 0.55), 0.26, -0.15);
    m.add(0.03, &mallet(hz(81.0), 1.7, 0.5), 0.2, 0.15);
    reverb(&mut m, 0.4, 0.6, 0.12, 0.6, 5.0);
    m
}

// ------------------------------------------------------------ master

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

/// A look-ahead peak limiter (gain rides under `ceiling`).
fn limit(m: &mut Mix, ceiling: f32) {
    let look = ns(0.002);
    let release = (-1.0 / (0.06 * SR)).exp();
    let n = m.len();
    let peak: Vec<f32> = (0..n).map(|i| m.l[i].abs().max(m.r[i].abs())).collect();
    let mut want = vec![1.0f32; n];
    for i in 0..n {
        let p = peak[i];
        if p > ceiling {
            let g = ceiling / p;
            for w in want.iter_mut().take(i + 1).skip(i.saturating_sub(look)) {
                *w = w.min(g);
            }
        }
    }
    let mut g = 1.0f32;
    for i in 0..n {
        g = if want[i] < g { want[i] } else { want[i] + (g - want[i]) * release };
        m.l[i] *= g;
        m.r[i] *= g;
    }
}

fn loudness(m: &Mix) -> f64 {
    let buf = AudioBuffer {
        rate: SR as u32,
        channels: vec![m.l.clone(), m.r.clone()],
    };
    af2_dsp::loudness::integrated_loudness(&buf).unwrap_or(-70.0)
}

fn peak(m: &Mix) -> f32 {
    m.l.iter().chain(&m.r).fold(0.0f32, |a, x| a.max(x.abs()))
}

/// Trims the silent tail, fades both ends, levels and limits.
fn master(mut m: Mix, stereo: bool) -> Mix {
    // Mono files are levelled as they are heard: the same on both sides.
    if !stereo {
        for i in 0..m.len() {
            let x = 0.5 * (m.l[i] + m.r[i]);
            m.l[i] = x;
            m.r[i] = x;
        }
    }
    // Nothing above 15 kHz (it keeps the files small; no one misses it in
    // a start-up sound).
    filter_mix(&mut m, Kind::LowPass, 15_000.0, 0.6, 0.0);
    // End where the tail falls 54 dB under the peak (and fade into it),
    // and at MAX_SECS at the most.
    let pk = peak(&m).max(1e-6);
    let floor = pk * 0.002;
    let last = (0..m.len()).rev().find(|&i| m.l[i].abs().max(m.r[i].abs()) > floor).unwrap_or(m.len() - 1);
    let end = (last + ns(0.05)).min(m.len()).min(ns(MAX_SECS));
    m.l.truncate(end);
    m.r.truncate(end);
    let ceiling = 10f32.powf(CEILING_DB / 20.0);
    for _ in 0..4 {
        let g = 10f32.powf((TARGET_LUFS - loudness(&m)) as f32 / 20.0);
        for x in m.l.iter_mut().chain(m.r.iter_mut()) {
            *x *= g;
        }
        limit(&mut m, ceiling);
    }
    let fo = if m.len() >= ns(MAX_SECS) { ns(0.45) } else { ns(0.12) };
    let (fi, fo) = (ns(0.004), fo.min(m.len() / 3));
    let n = m.len();
    for i in 0..n {
        let a = (i as f32 / fi as f32).min(1.0);
        let b = ((n - i) as f32 / fo as f32).min(1.0);
        let g = a * b * b;
        m.l[i] *= g;
        m.r[i] *= g;
    }
    // Strictly under the ceiling after the fades.
    let p = peak(&m);
    if p > ceiling {
        for x in m.l.iter_mut().chain(m.r.iter_mut()) {
            *x *= ceiling / p;
        }
    }
    m
}

fn write_flac(path: &std::path::Path, m: &Mix, stereo: bool) {
    use af2_io::export::flac::FlacWriter;
    let ch = if stereo { 2 } else { 1 };
    let f = std::fs::File::create(path).unwrap();
    let mut w = FlacWriter::new(std::io::BufWriter::new(f), SR as u32, ch, 16, 8, &[]).unwrap();
    let mut rng = Rng(2024);
    // Plain rounding: dither would only add noise for FLAC to carry.
    let q = |x: f32, _: &mut Rng| ((x * 32767.0).round() as i32).clamp(-32768, 32767);
    let mut s = Vec::with_capacity(m.len() * ch);
    for i in 0..m.len() {
        if stereo {
            s.push(q(m.l[i], &mut rng));
            s.push(q(m.r[i], &mut rng));
        } else {
            s.push(q(0.5 * (m.l[i] + m.r[i]), &mut rng));
        }
    }
    w.write(&s).unwrap();
    w.finish().unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = std::path::PathBuf::from(args.first().cloned().unwrap_or_else(|| "assets/jingles".into()));
    std::fs::create_dir_all(&out).unwrap();
    let only: Vec<&str> = args.iter().skip(1).map(|s| s.as_str()).collect();
    type Make = fn() -> Mix;
    // (file name, maker, stereo)
    let builtins: [(&str, Make, bool); 14] = [
        ("zero-point", zero_point, false),
        ("solar-flare", solar_flare, false),
        ("neon-abyss", neon_abyss, false),
        ("synth-sunset", synth_sunset, false),
        ("studio-lite", studio_lite, false),
        ("analog", analog, false),
        ("moonlight-aero", moonlight_aero, false),
        ("prism", prism, false),
        ("grey-desktop-95", grey_desktop_95, false),
        ("phosphor", phosphor, false),
        ("mall-day", || mall(1.0, false), false),
        ("mall-night", || mall(1.3, true), false),
        ("undercurrent", undercurrent, false),
        ("system", system, false),
    ];
    for (name, make, stereo) in &builtins {
        if !only.is_empty() && !only.contains(name) {
            continue;
        }
        let m = master(make(), *stereo);
        let path = out.join(format!("{name}.flac"));
        write_flac(&path, &m, *stereo);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        // Its shape: loudness each tenth of a second.
        let shape: String = m
            .l
            .chunks(ns(0.1))
            .zip(m.r.chunks(ns(0.1)))
            .map(|(a, b)| {
                let e = a.iter().chain(b).map(|x| x * x).sum::<f32>() / (2 * a.len()) as f32;
                let d = 10.0 * e.max(1e-12).log10();
                b" .:-=+*#%@"[((d + 60.0) / 6.0).clamp(0.0, 9.0) as usize] as char
            })
            .collect();
        println!(
            "{name:16} {:.2} s  peak {:6.2} dBFS  {:6.2} LUFS  {:4} KB {} |{shape}|",
            m.len() as f32 / SR,
            db(peak(&m)),
            loudness(&m),
            size / 1024,
            if *stereo { "stereo" } else { "mono" }
        );
    }
}
