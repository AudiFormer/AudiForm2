// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Syncing two transfers of one recording, on made-up music whose true time
//! map is known: how near the found map comes, and what is called weak.

use std::f64::consts::PI;

use af2_core::AudioBuffer;
use af2_dsp::align::{common, grid, phase, PHASE_STEPS};
use af2_dsp::sync::{analyse, render, Sync, SyncError, ANALYSE_STEPS};
use af2_dsp::watch::Watch;

struct Dice(u64);
impl Dice {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// One struck, decaying sound: when, its partials (radians a second, level)
/// and how it sits in the two sides.
struct Hit {
    at: f64,
    decay: f64,
    partials: Vec<(f64, f64, f64)>,
    pan: f64,
}

/// A made-up band: steady beats, a repeated run of chords, some of it off
/// the grid. Written as formulas so it can be played at any moment exactly.
fn band(seed: u64, secs: f64) -> Vec<Hit> {
    let mut d = Dice(seed);
    let mut hits = Vec::new();
    let beat = 0.42 + 0.1 * d.next();
    let chords: Vec<f64> = (0..4).map(|_| 110.0 * 2f64.powf((d.next() * 12.0).floor() / 12.0)).collect();
    let mut t = 0.3;
    let mut n = 0;
    while t < secs {
        let root = chords[n / 4 % 4];
        for k in 0..3 {
            let f = root * [1.0, 1.26, 1.5][k] * if n % 3 == 0 { 2.0 } else { 1.0 };
            hits.push(Hit {
                at: t + 0.012 * d.next(),
                decay: 3.0 + 3.0 * d.next(),
                partials: (1..12)
                    .map(|h| {
                        let f = f * h as f64 * (1.0 + 0.0004 * (h * h) as f64);
                        (2.0 * PI * f, 0.12 / h as f64 * (0.4 + d.next()), 2.0 * PI * d.next())
                    })
                    .collect(),
                pan: d.next(),
            });
        }
        // Something brushed: a cluster of high, short partials.
        hits.push(Hit {
            at: t + beat * if d.next() < 0.3 { 0.5 } else { 0.0 },
            decay: 30.0,
            partials: (0..40)
                .map(|_| (2.0 * PI * (1500.0 + 7000.0 * d.next()), 0.02, 2.0 * PI * d.next()))
                .collect(),
            pan: d.next(),
        });
        t += beat;
        n += 1;
    }
    hits
}

/// The band as heard at the moments `when(i)`.
fn play(hits: &[Hit], rate: u32, frames: usize, when: impl Fn(f64) -> f64 + std::marker::Sync) -> AudioBuffer {
    let mut out = vec![vec![0.0f32; frames]; 2];
    let threads = 16;
    let parts: Vec<Vec<Vec<f32>>> = std::thread::scope(|s| {
        let jobs: Vec<_> = (0..threads)
            .map(|k| {
                let when = &when;
                s.spawn(move || {
                    let (a, b) = (k * frames / threads, (k + 1) * frames / threads);
                    let mut o = vec![vec![0.0f32; b - a]; 2];
                    for i in a..b {
                        let t = when(i as f64 / rate as f64);
                        // Hits are in order; those long over are silent.
                        let from = hits.partition_point(|h| h.at < t - 1.6);
                        for h in hits[from..].iter().take_while(|h| h.at < t + 0.3) {
                            let x = t - h.at;
                            if x <= 0.0 {
                                continue;
                            }
                            let e = (-h.decay * x).exp() * (x / 0.002).min(1.0) * ((1.6 - x) / 0.2).clamp(0.0, 1.0);
                            let v: f64 = h.partials.iter().map(|p| p.1 * (p.0 * x + p.2).sin()).sum::<f64>() * e;
                            o[0][i - a] += (v * (1.0 - h.pan)) as f32;
                            o[1][i - a] += (v * h.pan) as f32;
                        }
                    }
                    o
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    });
    for c in 0..2 {
        let mut at = 0;
        for p in &parts {
            out[c][at..at + p[c].len()].copy_from_slice(&p[c]);
            at += p[c].len();
        }
    }
    AudioBuffer { rate, channels: af2_core::chans(out) }
}

fn each_sample(b: &AudioBuffer, mut f: impl FnMut(usize, usize, f32) -> f32) -> AudioBuffer {
    AudioBuffer {
        rate: b.rate,
        channels: af2_core::chans(
            b.channels
                .iter()
                .enumerate()
                .map(|(c, x)| x.iter().enumerate().map(|(i, &v)| f(c, i, v)).collect())
                .collect(),
        ),
    }
}

/// A singer only one file has: a gliding, vibrating voice, louder than the
/// band, with rests.
fn sing(b: &AudioBuffer) -> AudioBuffer {
    let rate = b.rate as f64;
    let mut phase = 0.0;
    let voice: Vec<f32> = (0..b.frames())
        .map(|i| {
            let t = i as f64 / rate;
            let f = 260.0 * 2f64.powf(0.4 * (0.9 * t).sin() + 0.02 * (2.0 * PI * 5.5 * t).sin());
            phase += 2.0 * PI * f / rate;
            let on = ((0.7 * t).sin() * 4.0 + 1.0).clamp(0.0, 1.0);
            (on * (1..14).map(|h| (phase * h as f64).sin() * 0.25 / h as f64).sum::<f64>()) as f32
        })
        .collect();
    each_sample(b, |_, i, v| v + voice[i])
}

fn hiss(b: &AudioBuffer, level: f64, seed: u64) -> AudioBuffer {
    let mut d = Dice(seed);
    each_sample(b, |_, _, v| v + (level * (d.next() + d.next() + d.next() - 1.5)) as f32)
}

fn fade_out(b: &AudioBuffer, secs: f64) -> AudioBuffer {
    let (n, len) = (b.frames() as f64, secs * b.rate as f64);
    each_sample(b, |_, i, v| v * (((n - i as f64) / len).min(1.0) as f32).powi(2))
}

/// The largest and the typical error of the map against the truth over
/// `from..to`, in seconds.
fn errors(s: &Sync, truth: impl Fn(f64) -> f64, from: f64, to: f64) -> (f64, f64) {
    let mut e: Vec<f64> = (0..2000)
        .map(|i| from + (to - from) * i as f64 / 1999.0)
        .map(|t| (s.map.at(t) - truth(t)).abs())
        .collect();
    e.sort_by(f64::total_cmp);
    (e[e.len() - 1], e[e.len() / 2])
}

fn run(a: &AudioBuffer, b: &AudioBuffer) -> Result<Sync, SyncError> {
    analyse(a, b, &Watch::new(ANALYSE_STEPS))
}

/// An offset, a speed and a wander, as a source time for a reference time.
fn tape(t: f64) -> f64 {
    2.137 + 1.0046 * t + 0.004 * (0.11 * t).sin() + 0.00004 * (2.0 * PI * 0.6 * t).sin()
}

/// The reference time for a source time.
fn tape_back(s: f64) -> f64 {
    let mut t = s - 2.137;
    for _ in 0..40 {
        t -= tape(t) - s;
    }
    t
}

#[test]
fn two_transfers_with_a_voice_a_fade_noise_and_another_rate() {
    let hits = band(11, 60.0);
    let reference = fade_out(&hiss(&sing(&play(&hits, 48_000, 48_000 * 50, |t| t)), 0.002, 5), 8.0);
    // Another rate, level and balance, upside down, with more at each end.
    let source = play(&hits, 44_100, 44_100 * 56, tape_back);
    let (l, r) = (source.channels[0].to_vec(), source.channels[1].to_vec());
    let source = each_sample(&source, |c, i, v| -0.5 * (0.8 * v + 0.2 * if c == 0 { r[i] } else { l[i] }));
    let source = hiss(&source, 0.002, 6);
    let s = run(&reference, &source).unwrap();
    let (most, usual) = errors(&s, tape, 1.0, 46.0);
    println!("off by {:.4} ms at most, {:.4} ms typically", most * 1e3, usual * 1e3);
    assert!(most < 1.2e-4 && usual < 1.5e-5, "{most} {usual}");
    assert!(s.inverted);
    assert!((s.speed - 0.0046).abs() < 2e-4, "{}", s.speed);
    assert!((s.offset - tape_back(0.0)).abs() < 2e-3, "{}", s.offset);
    assert!(s.stray_most < 1e-4, "{}", s.stray_most);
}

#[test]
fn the_synced_copy_cancels() {
    let hits = band(23, 34.0);
    let reference = play(&hits, 44_100, 44_100 * 24, |t| t);
    let source = play(&hits, 44_100, 44_100 * 30, tape_back);
    let s = run(&reference, &source).unwrap();
    assert!(!s.inverted);
    let out = render(&source, &s.map, 0.0, 24.0, &Watch::default());
    assert_eq!((out.frames(), out.num_channels()), (reference.frames(), 2));
    let (mut left, mut all) = (0.0f64, 0.0f64);
    for c in 0..2 {
        for i in 44_100..44_100 * 23 {
            all += (reference.channels[c][i] as f64).powi(2);
            left += (reference.channels[c][i] as f64 - out.channels[c][i] as f64).powi(2);
        }
    }
    let db = 10.0 * (left / all).log10();
    println!("what is left: {db:.1} dB");
    assert!(db < -30.0, "{db}");
}

#[test]
fn a_large_speed_difference_in_mono() {
    let hits = band(37, 50.0);
    let mono = |b: AudioBuffer| af2_dsp::resample::remix(&b, 1);
    let truth = |t: f64| 0.955 * t - 4.0;
    let reference = mono(play(&hits, 32_000, 32_000 * 40, |t| t));
    let source = mono(play(&hits, 48_000, 48_000 * 30, |s| (s + 4.0) / 0.955));
    let s = run(&reference, &source).unwrap();
    let (most, _) = errors(&s, truth, 5.5, 34.0);
    println!("off by {:.4} ms at most", most * 1e3);
    assert!(most < 1e-4, "{most}");
    assert!((s.offset - 4.0 / 0.955).abs() < 1e-3);
}

/// Cut tape: 3 s taken out at 20 s, 2 s of something else put in at 41 s, and
/// a join at 55 s that lost 7 ms.
#[test]
fn cut_and_joined_tape_is_followed() {
    const SPEED: f64 = 1.003;
    let hits = band(71, 100.0);
    let reference = play(&hits, 44_100, 44_100 * 75, |t| t);
    let source = play(&hits, 44_100, 44_100 * 74, |s| match s / SPEED {
        u if u < 20.0 => u,
        u if u < 38.0 => u + 3.0,
        u if u < 40.0 => u + 45.0,
        u if u < 54.0 => u + 1.0,
        u => u + 1.007,
    });
    let s = run(&reference, &source).unwrap();
    println!("{:?}", s.splices);
    // What went missing counts in the reference's time, what came in, in the
    // source's.
    let want = [(20.0, -3.0), (41.0, 2.0 * SPEED), (55.0, -0.007)];
    assert_eq!(s.splices.len(), want.len(), "{:?}", s.splices);
    for (got, (time, extra)) in s.splices.iter().zip(want) {
        assert!((got.time - time).abs() < 0.3, "{got:?}");
        assert!((got.extra - extra).abs() < 1e-3, "{got:?}");
    }
    for (from, to, less) in [(1.0, 19.5, 0.0), (23.5, 40.5, 3.0), (41.5, 54.5, 1.0), (55.5, 73.0, 1.007)] {
        let (most, usual) = errors(&s, |t| (t - less) * SPEED, from, to);
        println!("{from} to {to}: off by {:.4} ms at most, {:.4} ms typically", most * 1e3, usual * 1e3);
        assert!(most < 1e-4 && usual < 2e-5, "{most} {usual}");
    }
    // What the source never had is silence in the copy, not a wrong part.
    let out = render(&source, &s.map, 0.0, 75.0, &Watch::default());
    let there = |t: f64| out.channels[0][(t * 44_100.0) as usize..][..4_410].iter().any(|v| v.abs() > 1e-3);
    assert!(there(19.0) && !there(21.5) && there(24.0));
}

/// Two parts laid over each other on different tapes drift against each
/// other by a few ms and take turns at being the louder: the
/// map keeps to one of them and doesn't slide over. (It may where they come
/// within about a millisecond, or where one all but vanishes under the other.)
#[test]
fn it_keeps_to_one_of_two_drifting_parts() {
    let (one, two) = (band(83, 90.0), band(97, 90.0));
    let drift = |t: f64| 0.0029 + 0.0011 * (0.15 * t).sin();
    let turns = |b: &AudioBuffer, up: f64| {
        each_sample(b, |_, i, v| v * 10f32.powf((up * 0.3 * (i as f64 / 44_100.0 * 0.45).sin()) as f32))
    };
    let add = |a: AudioBuffer, b: AudioBuffer| each_sample(&a, |c, i, v| v + b.channels[c][i]);
    let n = 44_100 * 80;
    let reference = add(
        turns(&play(&one, 44_100, n, |t| t), 1.0),
        turns(&play(&two, 44_100, n, |t| t), -1.0),
    );
    let source = add(
        turns(&play(&one, 44_100, n, |t| t), 1.0),
        turns(&play(&two, 44_100, n, |t| t - drift(t)), -1.0),
    );
    let s = run(&reference, &source).unwrap();
    assert!(s.splices.is_empty(), "{:?}", s.splices);
    let first = errors(&s, |t| t, 2.0, 78.0).0;
    let second = errors(&s, |t| t + drift(t), 2.0, 78.0).0;
    println!("off by {:.3} ms at most from one, {:.3} ms from the other", first * 1e3, second * 1e3);
    assert!(first.min(second) < 5e-4, "{first} {second}");
}

/// The reference goes on for a repeat the source no longer has: that is
/// where the source ends, not a cut.
#[test]
fn a_repeat_after_the_end_is_no_cut() {
    let hits = band(101, 60.0);
    let again = |t: f64| if t < 45.0 { t } else { t - 13.0 };
    let reference = play(&hits, 44_100, 44_100 * 57, again);
    let source = play(&hits, 44_100, 44_100 * 45, |t| t);
    let s = run(&reference, &source).unwrap();
    assert!(s.splices.is_empty(), "{:?}", s.splices);
    assert!(errors(&s, |t| t, 1.0, 44.0).0 < 1e-4);
}

/// Other music altogether still gives a copy, and says that it is a guess.
/// Only what has nothing in it is refused.
#[test]
fn different_music_is_a_weak_match() {
    let a = play(&band(41, 30.0), 44_100, 44_100 * 25, |t| t);
    let b = play(&band(59, 30.0), 44_100, 44_100 * 25, |t| t);
    let s = run(&a, &b).unwrap();
    assert!(s.weak);
    assert!(s.speed.abs() < 0.1 && s.shared.1 - s.shared.0 > 5.0, "{} {:?}", s.speed, s.shared);
    let from = s.map.back(0.0);
    assert!(common(&a, &copy_of(&b, &s, from), from, &s).is_some());
    assert!(!run(&a, &a).unwrap().weak);
    // Something in only one of the two places, however little.
    let b = hiss(&AudioBuffer::new(44_100, 2, 44_100 * 20), 0.01, 3);
    assert!(run(&a, &b).unwrap().weak);
    let silent = AudioBuffer::new(44_100, 2, 44_100 * 20);
    assert_eq!(run(&a, &silent).err(), Some(SyncError::Silent));
    let short = AudioBuffer::new(44_100, 2, 44_100);
    assert_eq!(run(&a, &short).err(), Some(SyncError::TooShort));
}

/// A record: clicks and surface noise on top, bass up and top down.
fn surface(b: &AudioBuffer, seed: u64) -> AudioBuffer {
    let mut d = Dice(seed);
    let (mut low, mut dull, mut click) = ([0.0f64; 2], [0.0f64; 2], 0.0f64);
    let b = each_sample(b, |c, _, v| {
        low[c] += 0.02 * (v as f64 - low[c]);
        dull[c] += 0.6 * (v as f64 - dull[c]);
        if d.next() < 2.0 / 44_100.0 {
            click = d.next() - 0.5;
        }
        click *= -0.75;
        (0.8 * dull[c] + 0.5 * low[c] + click) as f32
    });
    hiss(&b, 0.004, seed + 1)
}

/// What is played at `s` seconds into a record that is too fast, has its
/// hole off centre (`wow`, the most its speed is off by) and drifts.
fn record(s: f64, speed: f64, wow: f64) -> f64 {
    let w = 2.0 * PI * 100.0 / 180.0;
    speed * s + 0.02 * (0.11 * s).sin() + wow / w * (w * s + 1.0).sin() + 0.1 * wow / w * (2.0 * w * s).sin()
}

/// The second for which [`record`] gives `t`.
fn record_back(t: f64, speed: f64, wow: f64) -> f64 {
    let mut s = t / speed;
    for _ in 0..60 {
        s -= (record(s, speed, wow) - t) / speed;
    }
    s
}

#[test]
fn a_record_off_centre_is_followed_round_every_turn() {
    let hits = band(139, 110.0);
    let reference = play(&hits, 44_100, 44_100 * 90, |t| t);
    for (speed, wow) in [(1.03, 0.005), (0.965, 0.002), (1.075, 0.0005)] {
        let source = play(&hits, 44_100, 44_100 * 95, |s| record(s, speed, wow));
        // In mono, as many are.
        let source = surface(&source, 17);
        let source = each_sample(&source, |_, i, _| 0.5 * (source.channels[0][i] + source.channels[1][i]));
        let s = run(&reference, &source).unwrap();
        // The tone control has a delay of its own, the same all along.
        let truth = |t: f64| record_back(t, speed, wow);
        let late = s.map.at(40.0) - truth(40.0);
        let (most, usual) = errors(&s, |t| truth(t) + late, 2.0, 84.0);
        println!("{speed} {wow}: off by {:.4} ms at most, {:.4} ms typically", most * 1e3, usual * 1e3);
        assert!(!s.weak && s.splices.is_empty(), "{:?}", s.splices);
        assert!(most < 1.5e-4 && usual < 3e-5, "{most} {usual}");
    }
}

/// One song against a whole side it is on, either way round: it is found,
/// and the side can be cut to it.
#[test]
fn one_song_is_found_in_a_whole_side() {
    let (at, long) = (230.0, 50.0);
    let hits = band(151, long);
    // Other songs on both sides of it, and silence between, as on a record.
    let others = [(band(163, 100.0), 0.0), (band(167, 126.0), 102.0), (band(173, 130.0), at + long + 2.0)];
    let heard = |s: f64| record(s, 1.02, 0.001);
    let n = 22_050 * 400;
    let mut side = play(&hits, 22_050, n, |s| heard(s) - at);
    for (hits, from) in &others {
        let more = play(hits, 22_050, n, |s| heard(s) - from);
        side = each_sample(&side, |c, i, v| v + more.channels[c][i]);
    }
    let side = hiss(&side, 0.0002, 8);
    let song = play(&hits, 44_100, 44_100 * long as usize, |t| t);
    let (first, last) = (record_back(at, 1.02, 0.001), record_back(at + long, 1.02, 0.001));

    let s = run(&song, &side).unwrap();
    let most = errors(&s, |t| record_back(at + t, 1.02, 0.001), 1.0, long - 1.0).0;
    println!("the side to the song: off by {:.4} ms at most, {:?}", most * 1e3, s.found);
    assert!(most < 1.5e-4 && !s.weak, "{most}");
    let found = s.found.unwrap();
    assert!(!found.in_reference && (found.from - first).abs() < 0.01 && (found.to - last).abs() < 0.01, "{found:?}");
    // Played a stretch at a time, only that stretch of the side is read.
    let out = render(&side, &s.map, 0.0, long, &Watch::default());
    assert_eq!(out.frames(), 22_050 * long as usize);
    let c = common(&song, &out, 0.0, &s).unwrap();
    assert!(c.from < 1.0 && c.to > long - 1.0, "{c:?}");

    let s = run(&side, &song).unwrap();
    let most = errors(&s, |t| record(t, 1.02, 0.001) - at, first + 1.0, last - 1.0).0;
    println!("the song to the side: off by {:.4} ms at most, {:?}", most * 1e3, s.found);
    assert!(most < 1.5e-4 && !s.weak, "{most}");
    let from = s.map.back(0.0);
    let c = common(&side, &copy_of(&song, &s, from), from, &s).unwrap();
    assert!((c.from - first).abs() < 1.0 && (c.to - last).abs() < 1.0, "{c:?} {first} {last}");
}

#[test]
fn it_stops_when_told() {
    let a = play(&band(41, 12.0), 22_050, 22_050 * 10, |t| t);
    let w = Watch::new(ANALYSE_STEPS);
    w.stop();
    assert_eq!(analyse(&a, &a, &w).err(), Some(SyncError::Stopped));
}

/// Two all-pass stages, as an EQ or a tape machine leaves them: phase is
/// turned round 90 Hz and round 1.8 kHz, no level is changed.
fn turned(b: &AudioBuffer) -> AudioBuffer {
    let channels = b.channels.iter().map(|c| {
        let mut v: Vec<f64> = c.iter().map(|x| *x as f64).collect();
        for (f, q) in [(90.0, 0.6), (1800.0, 0.5)] {
            let w = 2.0 * PI * f / b.rate as f64;
            let al = w.sin() / (2.0 * q);
            let (b0, b1, b2) = ((1.0 - al) / (1.0 + al), -2.0 * w.cos() / (1.0 + al), 1.0);
            let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
            for s in &mut v {
                let y = b0 * *s + b1 * x1 + b2 * x2 - b1 * y1 - b0 * y2;
                (x2, x1, y2, y1) = (x1, *s, y1, y);
                *s = y;
            }
        }
        v.into_iter().map(|x| x as f32).collect::<Vec<f32>>()
    });
    AudioBuffer { rate: b.rate, channels: af2_core::chans(channels.collect()) }
}

/// What is left of `a` with `b` taken away, in dB, away from the ends.
fn rest(a: &AudioBuffer, b: &AudioBuffer) -> f64 {
    let r = 44_100 * 3..a.frames().min(b.frames()) - 44_100 * 3;
    let (mut all, mut left) = (0.0f64, 0.0f64);
    for (x, y) in a.channels.iter().zip(&b.channels) {
        for i in r.clone() {
            all += (x[i] as f64).powi(2);
            left += (x[i] as f64 - y[i] as f64).powi(2);
        }
    }
    10.0 * (left / all).log10()
}

fn copy_of(source: &AudioBuffer, s: &Sync, from: f64) -> AudioBuffer {
    let mut c = render(source, &s.map, from, s.map.back(source.duration_secs()), &Watch::default());
    if s.inverted {
        c.channels.iter_mut().for_each(|c| c.iter_mut().for_each(|v| *v = -*v));
    }
    c
}

#[test]
fn a_fixed_phase_difference_is_taken_out_and_no_level_changes() {
    let hits = band(113, 60.0);
    let reference = play(&hits, 44_100, 44_100 * 60, |t| t);
    let source = turned(&play(&hits, 44_100, 44_100 * 60, |t| t + 0.004 * (0.1 * t).sin()));
    let source = each_sample(&source, |_, _, v| -v);
    let s = run(&reference, &source).unwrap();
    let copy = copy_of(&source, &s, 0.0);
    let watch = Watch::new(PHASE_STEPS);
    let p = phase(&reference, &copy, 0.0, &s, &watch).unwrap();
    let mut out = copy.clone();
    assert!(p.any() && p.apply(&mut out, &Watch::default()));
    let (was, now) = (rest(&reference, &copy), rest(&reference, &out));
    println!("left {was:.1} dB before, {now:.1} dB after, {:?}, progress {}", p.off, watch.progress());
    assert!(was > -6.0 && now < -20.0, "{was} {now}");
    for o in p.off.iter().flatten() {
        assert!(o.after < 10.0, "{o:?}");
    }
    // A click through it: every frequency as loud as before, and next to
    // nothing long before the click.
    let n = 1 << 17;
    let mut click = AudioBuffer::new(44_100, 2, n);
    click.channels.iter_mut().for_each(|c| c[n / 2] = 1.0);
    p.apply(&mut click, &Watch::default());
    for c in &click.channels {
        let (mut re, mut im): (Vec<f64>, Vec<f64>) = (c.iter().map(|v| *v as f64).collect(), vec![0.0; n]);
        af2_dsp::fft::fft(&mut re, &mut im, false);
        let bins = |f: f64| (f * n as f64 / 44_100.0) as usize;
        let most = (bins(20.0)..bins(20_000.0))
            .map(|k| (10.0 * (re[k] * re[k] + im[k] * im[k]).log10()).abs())
            .fold(0.0, f64::max);
        let early: f64 = c[..n / 2 - 441].iter().map(|v| (*v as f64).powi(2)).sum();
        println!("level off by {most:.4} dB at most, {:.1} dB more than 10 ms early", 10.0 * early.log10());
        assert!(most < 0.1, "{most}");
        assert!(early < 0.003, "{early}");
    }
}

/// Highs that are another sound altogether: nothing to go by there, so the
/// phase stays, while the rest is lined up.
#[test]
fn phase_is_left_alone_where_the_two_share_nothing() {
    let hits = band(127, 60.0);
    let mut d = Dice(9);
    let mut hiss = |b: &AudioBuffer| {
        // Noise above 9 kHz or so, over what there is.
        let mut last = [0.0f64; 3];
        let mut c = b.clone();
        for ch in &mut c.channels {
            for v in ch.iter_mut() {
                let x = d.next() - 0.5;
                *v += (0.15 * (x - 3.0 * last[0] + 3.0 * last[1] - last[2])) as f32;
                last = [x, last[0], last[1]];
            }
        }
        c
    };
    let music = play(&hits, 44_100, 44_100 * 60, |t| t);
    let (reference, source) = (hiss(&music), hiss(&turned(&music)));
    let s = run(&reference, &source).unwrap();
    let copy = copy_of(&source, &s, 0.0);
    let p = phase(&reference, &copy, 0.0, &s, &Watch::default()).unwrap();
    println!("{:?} {:?}", p.off, p.alone);
    assert!(p.alone.iter().any(|a| a.1 > 15_000.0), "{:?}", p.alone);
    assert!(p.off[0].unwrap().after < 15.0);
}

/// The reference has a count-in the source lacks, the source ends sooner
/// and under a fade: the shared stretch starts at the music.
#[test]
fn the_shared_stretch_leaves_out_a_count_in() {
    let hits = band(131, 60.0);
    let mut count = band(7, 4.0);
    count.retain(|h| h.at < 3.2);
    let n = 44_100 * 50;
    let lead = play(&count, 44_100, n, |t| t);
    let music = play(&hits, 44_100, n, |t| t - 5.0);
    let reference = each_sample(&music, |c, i, v| v + lead.channels[c][i]);
    // Three seconds of near silence, then the same music.
    let mut d = Dice(5);
    let source = play(&hits, 48_000, 48_000 * 40, |t| t - 3.0);
    let source = each_sample(&source, |_, i, v| {
        let left = 40.0 - i as f64 / 48_000.0;
        v * (left / 4.0).min(1.0) as f32 + 1e-5 * (d.next() as f32 - 0.5)
    });
    let s = run(&reference, &source).unwrap();
    let g = grid(44_100, 48_000);
    assert_eq!(g, 300.0);
    let from = (s.map.back(0.0) * g).floor() / g;
    let c = common(&reference, &copy_of(&source, &s, from), from, &s).unwrap();
    println!("{c:?}");
    // The first hit is 0.3 s into the music, 5.3 s into the reference.
    assert!((5.2..5.35).contains(&c.from), "{c:?}");
    assert!((40.0..=42.01).contains(&c.to), "{c:?}");
    for t in [c.from, c.to] {
        assert!((t * g - (t * g).round()).abs() < 1e-6, "{t}");
    }
}
