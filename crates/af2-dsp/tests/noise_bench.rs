// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Noise reduction measured against sounds whose noise is known (run by
//! hand: `cargo test --release -p af2-dsp --test noise_bench -- --ignored
//! --nocapture`). The gains are read off the engine and laid on the sound
//! and the noise apart, in 30 bands from 100 Hz to 16 kHz that count alike:
//!
//! * `cut`: how far the noise went down where there was nothing else (dB);
//! * `harm`: what was lost of the wanted sound against all of it (dB,
//!   lower is better);
//! * `gain`: how much nearer the clean sound the result is than the noisy
//!   one was (dB, higher is better);
//! * `sway`: how unevenly the noise left behind was turned down (dB);
//! * `off`: how far the engine's idea of the noise is from it (dB);
//! * `ms/s`: the time it takes, a second of one channel.

use af2_dsp::denoise::{Denoiser, Profile, Settings};
use realfft::num_complex::Complex32;
use realfft::RealFftPlanner;
use std::f32::consts::{PI, TAU};

const RATE: u32 = 48_000;
const SECS: usize = 24;
const N: usize = RATE as usize * SECS;

struct Rng(u32);
impl Rng {
    fn flat(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32
    }
    fn bell(&mut self) -> f32 {
        (self.flat() + self.flat() + self.flat() + self.flat() - 2.0) * 1.732
    }
}

/// A two-pole resonance.
struct Ring(f32, f32);
impl Ring {
    fn run(&mut self, x: f32, hz: f32, wide: f32) -> f32 {
        let r = (-PI * wide / RATE as f32).exp();
        let y = x * (1.0 - r) + 2.0 * r * (TAU * hz / RATE as f32).cos() * self.0 - r * r * self.1;
        self.1 = self.0;
        self.0 = y;
        y
    }
}

fn level(mut v: Vec<f32>, rms: f32) -> Vec<f32> {
    let now = (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt().max(1e-9);
    v.iter_mut().for_each(|x| *x *= rms / now);
    v
}

/// Syllables of a voice: a buzz or a hiss through moving resonances, with
/// short gaps and a breath between phrases.
fn speech(seed: u32) -> Vec<f32> {
    let mut r = Rng(seed);
    let mut out = vec![0.0; N];
    let (mut f, mut phase) = ([Ring(0.0, 0.0), Ring(0.0, 0.0), Ring(0.0, 0.0)], 0.0f32);
    let mut at = 0;
    while at < N {
        for _ in 0..6 + (r.flat() * 5.0) as usize {
            let len = ((0.12 + 0.14 * r.flat()) * RATE as f32) as usize;
            let hiss = r.flat() < 0.25;
            let hz = [300.0 + 500.0 * r.flat(), 900.0 + 1400.0 * r.flat(), 2400.0 + 900.0 * r.flat()];
            let pitch = 105.0 + 50.0 * r.flat();
            for i in 0..len {
                let Some(o) = out.get_mut(at + i) else { break };
                let u = i as f32 / len as f32;
                let env = (PI * u).sin().powf(0.6);
                phase += pitch * (1.1 - 0.2 * u) / RATE as f32;
                let buzz = if phase >= 1.0 { phase -= 1.0; 12.0 } else { 0.0 };
                *o = if hiss {
                    f[2].run(r.bell() * 1.5, 5500.0, 2500.0) * env
                } else {
                    let x = buzz + r.bell() * 0.02;
                    (f[0].run(x, hz[0], 80.0) + 0.5 * f[1].run(x, hz[1], 110.0) + 0.3 * f[2].run(x, hz[2], 160.0)) * env
                };
            }
            at += len + ((0.02 + 0.05 * r.flat()) * RATE as f32) as usize;
        }
        at += ((0.35 + 0.4 * r.flat()) * RATE as f32) as usize;
    }
    level(out, 0.06)
}

/// Notes of eight partials, a chord every `every` seconds ringing for
/// `ring`, and a brushed hit on every half of it when `hits`.
fn music(seed: u32, every: f32, ring: f32, hits: bool) -> Vec<f32> {
    let mut r = Rng(seed);
    let mut out = vec![0.0; N];
    let step = (every * RATE as f32) as usize;
    for k in 0..N / step {
        let root = 110.0 * 2f32.powf([0.0, 5.0, 7.0, 3.0][k % 4] / 12.0);
        for semi in [0.0, 7.0, 12.0, 16.0, 19.0] {
            let hz = root * 2f32.powf(semi / 12.0);
            for h in 1..=10 {
                let (f, a, p) = (hz * h as f32 * (1.0 + 2e-4 * (h * h) as f32), 1.0 / (h as f32).powf(1.3), r.flat() * TAU);
                let fall = ring / (1.0 + 0.15 * h as f32);
                for i in 0..((ring * 3.0 * RATE as f32) as usize).min(N - k * step) {
                    let t = i as f32 / RATE as f32;
                    out[k * step + i] += a * (TAU * f * t + p).sin() * (-t / fall).exp() * (t / 0.004).min(1.0);
                }
            }
        }
        if hits {
            for at in [k * step, k * step + step / 2] {
                let (mut was, mut low) = (0.0, 0.0);
                for i in 0..(0.15 * RATE as f32) as usize {
                    let Some(o) = out.get_mut(at + i) else { break };
                    let x = r.bell();
                    low += (x - low) * 0.6;
                    *o += (low - was) * 2.5 * (-(i as f32) / (0.03 * RATE as f32)).exp();
                    was = low;
                }
            }
        }
    }
    level(out, 0.08)
}

/// Tape-like noise whose level (dB) and tilt (dB, lows up and highs down)
/// move as `drift` says at each second.
fn noise(seed: u32, drift: &dyn Fn(f32) -> (f32, f32)) -> Vec<f32> {
    let mut r = Rng(seed);
    let mut low = 0.0;
    (0..N)
        .map(|i| {
            let (gain, tilt) = drift(i as f32 / RATE as f32);
            let x = r.bell() * 0.004;
            low += (x - low) * 0.12;
            let amp = |d: f32| 10f32.powf(d / 20.0);
            (low * 1.6 * amp(tilt) + (x - low) * 0.8 * amp(-tilt)) * amp(gain)
        })
        .collect()
}

#[derive(Default, Clone, Copy)]
struct Score {
    cut: f32,
    harm: f32,
    gain: f32,
    sway: f32,
    off: f32,
    ms: f32,
}

fn score(d: &mut Denoiser, clean: &[f32], dirt: &[f32]) -> Score {
    let took = {
        // (The engine's own time, a second of one channel.)
        let t = std::time::Instant::now();
        let mut v = 0.0;
        for i in 0..2 * RATE as usize {
            v = clean[i] + dirt[i];
            d.tick(&mut v);
        }
        std::hint::black_box(v);
        d.reset();
        t.elapsed().as_secs_f32() * 500.0
    };
    let size = (d.spectra().0.len() - 1) * 2;
    let fwd = RealFftPlanner::<f32>::new().plan_fft_forward(size);
    let win: Vec<f32> = (0..size).map(|i| (PI * i as f32 / size as f32).sin()).collect();
    let (mut buf, mut a, mut b) = (fwd.make_input_vec(), fwd.make_output_vec(), fwd.make_output_vec());
    let hz = |b: usize| b as f32 * RATE as f32 / size as f32;
    let band = |b: usize| ((hz(b) / 100.0).ln() / 160f32.ln() * 30.0).floor();
    let mut sums = [[0.0f64; 8]; 30];
    let (mut n, mut sum, mut sq) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..N {
        let mut v = clean[i] + dirt[i];
        // The frame judged now is the one that left off `latency - size` ago.
        let Some(end) = (i + 1).checked_sub(d.latency() - size) else {
            d.tick(&mut v);
            continue;
        };
        if !d.tick(&mut v) || end < size || end < 4 * RATE as usize {
            continue;
        }
        let mut take = |x: &[f32], out: &mut [Complex32]| {
            buf.iter_mut().zip(&x[end - size..end]).zip(&win).for_each(|((o, x), w)| *o = x * w);
            fwd.process(&mut buf, out).unwrap();
        };
        take(clean, &mut a);
        take(dirt, &mut b);
        let (before, after) = (d.spectra().0, d.spectra().1);
        for k in 1..a.len() {
            let t = band(k);
            if !(0.0..30.0).contains(&t) {
                continue;
            }
            let g = (after[k] / before[k].max(1e-20)).sqrt();
            let (s, m) = (a[k].norm_sqr(), b[k].norm_sqr());
            let to = &mut sums[t as usize];
            if s < 0.1 * m {
                to[0] += f64::from(m);
                to[1] += f64::from(m * g * g);
                let db = f64::from(20.0 * g.max(1e-5).log10());
                (n, sum, sq) = (n + 1.0, sum + db, sq + db * db);
            }
            to[6] += f64::from(d.spectra().2[k]);
            to[2] += f64::from(s);
            to[3] += f64::from(s * (1.0 - g) * (1.0 - g));
            to[4] += f64::from(m);
            to[5] += f64::from(((a[k] + b[k]) * g - a[k]).norm_sqr());
        }
    }
    let mean = |x: usize, y: usize| {
        let all: Vec<f64> = sums.iter().filter(|s| s[y] > 0.0 && s[x] > 0.0).map(|s| 10.0 * (s[x] / s[y]).log10()).collect();
        (all.iter().sum::<f64>() / all.len().max(1) as f64) as f32
    };
    Score {
        cut: mean(0, 1),
        harm: mean(3, 2),
        gain: mean(4, 5),
        sway: (sq / n - (sum / n).powi(2)).max(0.0).sqrt() as f32,
        off: mean(6, 4),
        ms: took,
    }
}

type Drift = (&'static str, fn(f32) -> (f32, f32));
const DRIFTS: [Drift; 5] = [
    ("steady", |_| (0.0, 0.0)),
    ("swell", |t| (-6.0 * (t * TAU / 24.0).cos(), 0.0)),
    ("colour", |t| (0.0, -7.0 * (t * TAU / 24.0).cos())),
    ("step up", |t| (if t < 11.0 { 0.0 } else { 9.0 }, 0.0)),
    ("step down", |t| (if t < 11.0 { 0.0 } else { -9.0 }, 0.0)),
];

fn sounds() -> Vec<(&'static str, Vec<f32>)> {
    vec![
        ("nothing", vec![0.0; N]),
        ("speech", speech(11)),
        ("plucks", music(5, 0.8, 0.25, false)),
        ("band", music(7, 0.5, 1.2, true)),
        ("pads", music(9, 4.0, 6.0, false)),
    ]
}

/// Every setup on every sound and drift, side by side on a few threads.
fn table(setups: &[(&str, &(dyn Fn(&[f32], &[f32]) -> Denoiser + Sync))], drifts: &[Drift]) {
    let sounds = sounds();
    println!("{:<8} {:<10} {:<22} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6}", "sound", "noise", "setup", "cut", "harm", "gain", "sway", "off", "ms/s");
    let mut mean = vec![Score::default(); setups.len()];
    for (sound, clean) in &sounds {
        for (drift, how) in drifts {
            let dirt = noise(77, how);
            let print = noise(1234, how);
            let got: Vec<Score> = setups
                .chunks(4)
                .flat_map(|some| {
                    std::thread::scope(|sc| {
                        let all: Vec<_> = some
                            .iter()
                            .map(|(_, make)| sc.spawn(|| score(&mut make(&dirt, &print), clean, &dirt)))
                            .collect();
                        all.into_iter().map(|j| j.join().unwrap()).collect::<Vec<_>>()
                    })
                })
                .collect();
            for (((name, _), s), m) in setups.iter().zip(got).zip(&mut mean) {
                println!("{sound:<8} {drift:<10} {name:<22} {:6.2} {:6.2} {:6.2} {:6.2} {:6.2} {:6.2}", s.cut, s.harm, s.gain, s.sway, s.off, s.ms);
                m.cut += s.cut;
                m.harm += s.harm;
                m.gain += s.gain;
                m.sway += s.sway;
                m.off += s.off.abs();
                m.ms += s.ms;
            }
        }
    }
    let n = (sounds.len() * drifts.len()) as f32;
    // (Nothing is lost of nothing.)
    let some = n - drifts.len() as f32;
    for ((name, _), m) in setups.iter().zip(&mean) {
        println!("{:<19} {name:<22} {:6.2} {:6.2} {:6.2} {:6.2} {:6.2} {:6.2}", "MEAN", m.cut / n, m.harm / some, m.gain / n, m.sway / n, m.off / n, m.ms / n);
    }
}

const BASE: Settings = Settings {
    reduction_db: 15.0,
    threshold_db: 0.0,
    tonal_reduction_db: 15.0,
    tonal_threshold_db: 0.0,
    smoothing: 0.5,
    above_hz: 0.0,
    below_hz: 0.0,
    release_ms: 0.0,
    knee: 0.5,
    whitening: 0.0,
    curve: [0.0; 8],
    curve_hz: af2_dsp::denoise::CURVE_HZ,
    learn_s: 10.0,
    track: false,
    fine: false,
    removed: false,
};

/// The noise as learned before it starts to move.
fn early(print: &[f32]) -> Profile {
    Profile::learn(&print[..2 * RATE as usize], RATE)
}

#[test]
#[ignore]
fn following_the_noise() {
    let adaptive = |learn_s: f32| move |_: &[f32], _: &[f32]| Denoiser::new(RATE, Settings { learn_s, ..BASE });
    let learned = |_: &[f32], print: &[f32]| {
        let mut d = Denoiser::new(RATE, BASE);
        d.set_profile(Some(&early(print)));
        d
    };
    let blind = |_: &[f32], _: &[f32]| Denoiser::new(RATE, Settings { track: true, ..BASE });
    let track = |_: &[f32], print: &[f32]| {
        let mut d = Denoiser::new(RATE, Settings { track: true, ..BASE });
        d.set_profile(Some(&early(print)));
        d
    };
    table(
        &[
            ("track", &track),
            ("track blind", &blind),
            ("learned", &learned),
            ("adaptive 2 s", &adaptive(2.0)),
            ("adaptive 10 s", &adaptive(10.0)),
            ("adaptive 30 s", &adaptive(30.0)),
        ],
        &DRIFTS,
    );
}

#[test]
#[ignore]
fn quality() {
    let at = |fine: bool| {
        move |_: &[f32], print: &[f32]| {
            let mut d = Denoiser::new(RATE, Settings { fine, ..BASE });
            d.set_profile(Some(&early(print)));
            d
        }
    };
    table(&[("standard", &at(false)), ("high", &at(true))], &DRIFTS[..1]);
}
