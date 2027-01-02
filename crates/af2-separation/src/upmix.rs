// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Stereo to 5.1, from a model that gives the speakers ([`from_speakers`]),
//! or on the center one takes out of a stereo mix ([`to_surround`], see
//! the `centerwide` models):
//!
//! - C: most of the center, the rest staying in left and right, so the
//!   middle keeps some width and is still there off the sweet spot.
//! - Ls, Rs: the wide part (the mix less its center, and less some of what
//!   its two sides still share, which is mostly center the model missed), a
//!   little later than the front, spread in time by all-pass filters of its
//!   own on each side, without its bass and with softer highs.
//! - L, R: the recording less what C and the surrounds add back in a
//!   fold-down. So the usual fold-down (L + 0.7071 C + 0.7071 Ls, and the
//!   same on the right) is the original recording, whatever the model did.
//! - LFE: the bass of the middle, low enough for a player's 10 dB of LFE
//!   gain to add weight and not boom. Fold-downs leave it out.

use af2_core::AudioBuffer;
use af2_dsp::biquad::{Biquad, Kind};

/// The stems of a model that gives a 5.1 mix's speakers, in its order.
pub const SPEAKERS: [&str; 4] = ["Front", "LFE", "Surround", "Center"];

/// What a fold-down to stereo takes of C, Ls and Rs (ITU-R BS.775).
pub const FOLD: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// How much of the center goes to C.
const TO_CENTER: f32 = 0.7;
/// The surrounds' level against the wide part (-2.5 dB).
const SURROUND: f32 = 0.75;
/// How much of what the wide part's sides share is kept out of the
/// surrounds. Measured on mixes with a known center: half leaves 26 to 39 dB
/// less center than wide there, against 18 to 34 in the model's own Wide.
const UNSHARE: f32 = 0.5;
/// How much later the surrounds come, so the front is heard first.
const LATE_MS: f32 = 12.0;
/// The all-pass delays that spread each surround, left and right.
const SPREAD_MS: [[f32; 3]; 2] = [[1.9, 4.3, 7.7], [2.3, 3.7, 8.9]];
const SPREAD: f32 = 0.45;
/// The surrounds' band.
const SURROUND_LOW_HZ: f64 = 120.0;
const SURROUND_HIGH_HZ: f64 = 9_000.0;
/// The LFE's top, and its level before the player's 10 dB.
const LFE_HZ: f64 = 90.0;
const LFE: f32 = 0.16;
/// The level of an LFE a model gives. A model finds what a mixer would put
/// in that channel, which is already meant for the player's 10 dB; half of
/// it, as the front speakers keep all of their bass here.
const MODEL_LFE: f32 = 0.5;

const Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// The 5.1 file (L R C LFE Ls Rs) of a stereo mix and its center, each a
/// left and a right as long as the mix.
pub fn to_surround(mix: [&[f32]; 2], center: [&[f32]; 2], rate: u32) -> AudioBuffer {
    let n = mix[0].len();
    let middle: Vec<f32> = center[0].iter().zip(center[1]).map(|(a, b)| 0.5 * (a + b)).collect();
    let c: Vec<f32> = middle.iter().map(|m| m * TO_CENTER / FOLD).collect();
    let wide = |k: usize| -> Vec<f32> {
        (0..n)
            .map(|i| {
                let shared = 0.5 * (mix[0][i] + mix[1][i]) - middle[i];
                mix[k][i] - middle[i] - UNSHARE * shared
            })
            .collect()
    };
    let (ls, rs) = std::thread::scope(|s| {
        let right = s.spawn(|| surround(&wide(1), rate, SPREAD_MS[1]));
        (surround(&wide(0), rate, SPREAD_MS[0]), right.join().expect("the right surround"))
    });
    let front = |mix: &[f32], s: &[f32]| -> Vec<f32> {
        (0..n).map(|i| mix[i] - FOLD * (c[i] + s[i])).collect()
    };
    let (l, r) = (front(mix[0], &ls), front(mix[1], &rs));
    let lfe = bass(mix, rate);
    AudioBuffer { rate, channels: af2_core::chans(vec![l, r, c, lfe, ls, rs]) }
}

/// The 5.1 file (L R C LFE Ls Rs) of a stereo mix whose [`SPEAKERS`] a
/// model gave, each a left and a right as long as the mix.
///
/// The model decides what goes to the center, the surrounds and the LFE.
/// L and R are the recording less what C and the surrounds add back, not
/// the model's own Front: that one lacks the bass it gave the LFE, and
/// whatever it lost. So the fold-down is the recording here too.
pub fn from_speakers(mix: &[Vec<f32>; 2], stems: &[[Vec<f32>; 2]], rate: u32) -> AudioBuffer {
    let mono = |s: &[Vec<f32>; 2], gain: f32| -> Vec<f32> { s[0].iter().zip(&s[1]).map(|(a, b)| 0.5 * (a + b) * gain).collect() };
    let [_, lfe, back, center] = [0, 1, 2, 3].map(|k| &stems[k]);
    let c = mono(center, 1.0 / FOLD);
    let [ls, rs] = [0, 1].map(|k| back[k].iter().map(|x| x / FOLD).collect::<Vec<f32>>());
    let front = |k: usize, s: &[f32]| -> Vec<f32> { mix[k].iter().zip(&c).zip(s).map(|((m, c), s)| m - FOLD * (c + s)).collect() };
    let (l, r) = (front(0, &ls), front(1, &rs));
    let lfe = mono(lfe, MODEL_LFE);
    AudioBuffer { rate, channels: af2_core::chans(vec![l, r, c, lfe, ls, rs]) }
}

/// The 5.1 file (L R C LFE Ls Rs) of a stereo mix from two models: the
/// center one took out, and the surrounds and LFE of one that gives the
/// [`SPEAKERS`].
///
/// The surrounds go in 3 dB lower than that model alone has them: over
/// real 5.1 mixes folded to stereo they came out too loud beside a center
/// taken out this cleanly. L and R are what is left of the recording, so
/// the fold-down is the recording here too.
pub fn from_both(mix: &[Vec<f32>; 2], center: &[Vec<f32>; 2], speakers: &[[Vec<f32>; 2]], rate: u32) -> AudioBuffer {
    let back = [0, 1].map(|k| speakers[2][k].iter().map(|x| x * FOLD).collect::<Vec<f32>>());
    let middle = [0, 1].map(|k| center[k].iter().map(|x| x * TO_CENTER).collect::<Vec<f32>>());
    from_speakers(mix, &[speakers[0].clone(), speakers[1].clone(), back, middle], rate)
}

fn surround(wide: &[f32], rate: u32, spread: [f32; 3]) -> Vec<f32> {
    let frames = |ms: f32| ((ms * rate as f32 / 1000.0).round() as usize).max(1);
    let late = frames(LATE_MS).min(wide.len());
    let mut v = vec![0.0; late];
    v.extend(wide[..wide.len() - late].iter().map(|x| x * SURROUND));
    for ms in spread {
        all_pass(&mut v, frames(ms));
    }
    let r = rate as f64;
    Biquad::new(Kind::HighPass, r, SURROUND_LOW_HZ, Q, 0.0).run(&mut v);
    if SURROUND_HIGH_HZ < r * 0.45 {
        Biquad::new(Kind::LowPass, r, SURROUND_HIGH_HZ, 0.5, 0.0).run(&mut v);
    }
    v
}

/// Schroeder's all-pass: every pitch as loud as it was, spread over time.
fn all_pass(v: &mut [f32], delay: usize) {
    let mut line = vec![0.0f32; delay];
    let mut at = 0;
    for x in v {
        let old = line[at];
        let kept = *x + SPREAD * old;
        *x = old - SPREAD * kept;
        // (A tail too quiet to matter would slow the processor down.)
        line[at] = if kept.abs() < 1e-20 { 0.0 } else { kept };
        at = (at + 1) % delay;
    }
}

/// The LFE: the middle's bass, filtered forwards and backwards so it stays
/// in step with the other speakers' bass.
fn bass(mix: [&[f32]; 2], rate: u32) -> Vec<f32> {
    let mut v: Vec<f32> = mix[0].iter().zip(mix[1]).map(|(a, b)| 0.5 * (a + b) * LFE).collect();
    for _ in 0..2 {
        Biquad::new(Kind::LowPass, rate as f64, LFE_HZ, Q, 0.0).run(&mut v);
        v.reverse();
    }
    v
}

/// The stereo fold-down of a 5.1 file, as players and AudiForm 2 make it
/// (without the LFE).
#[cfg(test)]
pub(crate) fn fold(b: &AudioBuffer) -> [Vec<f32>; 2] {
    [0, 1].map(|k| (0..b.frames()).map(|i| b.channels[k][i] + FOLD * (b.channels[2][i] + b.channels[4 + k][i])).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    fn db(v: &[f32]) -> f32 {
        10.0 * (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).max(1e-20).log10()
    }

    fn noise(seed: u32, n: usize) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (s >> 8) as f32 / 16_777_216.0 * 0.4 - 0.2
            })
            .collect()
    }

    /// Whatever the model gives, the fold-down is the recording; what it
    /// puts in each speaker is there, and nowhere else but the front.
    #[test]
    fn speakers_fold_down_to_the_recording() {
        let n = 20_000;
        let pair = |s: u32| [noise(s, n), noise(s + 1, n)];
        let voice = noise(9, n);
        let stems = [pair(1), pair(3), pair(5), [voice.clone(), voice.clone()]];
        let mix = pair(7);
        let b = from_speakers(&mix, &stems, RATE);
        assert_eq!((b.num_channels(), b.frames()), (6, n));
        for (f, m) in fold(&b).iter().zip(&mix) {
            assert!(f.iter().zip(m).all(|(a, b)| (a - b).abs() < 1e-5));
        }
        assert!(b.channels[2].iter().zip(&voice).all(|(a, v)| (a * FOLD - v).abs() < 1e-5));
        assert!(b.channels[5].iter().zip(&stems[2][1]).all(|(a, v)| (a * FOLD - v).abs() < 1e-5));
    }

    #[test]
    fn two_models_together_fold_down_to_the_recording() {
        let n = 20_000;
        let pair = |s: u32| [noise(s, n), noise(s + 1, n)];
        let (mix, center, speakers) = (pair(1), pair(3), [pair(5), pair(7), pair(9), pair(11)]);
        let b = from_both(&mix, &center, &speakers, RATE);
        for (f, m) in fold(&b).iter().zip(&mix) {
            assert!(f.iter().zip(m).all(|(a, b)| (a - b).abs() < 1e-5));
        }
        // The center is the first model's, the surrounds the second's.
        let c = |i: usize| 0.5 * (center[0][i] + center[1][i]) * TO_CENTER / FOLD;
        assert!((0..n).all(|i| (b.channels[2][i] - c(i)).abs() < 1e-5 && (b.channels[4][i] - speakers[2][0][i]).abs() < 1e-5));
    }

    fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(a, b)| a + b).collect()
    }

    #[test]
    fn folds_down_to_the_recording_even_when_the_model_errs() {
        let n = RATE as usize;
        let (c, wl, wr, wrong) = (noise(1, n), noise(2, n), noise(3, n), noise(4, n));
        let (l, r) = (add(&c, &wl), add(&c, &wr));
        // A center with something of its own that the mix never had.
        let bad = add(&c, &wrong);
        for center in [&c, &bad] {
            let out = to_surround([&l, &r], [center, center], RATE);
            assert_eq!((out.num_channels(), out.frames()), (6, n));
            for (f, m) in fold(&out).iter().zip([&l, &r]) {
                let off: Vec<f32> = f.iter().zip(m).map(|(a, b)| a - b).collect();
                assert!(db(&off) - db(m) < -120.0, "{} dB", db(&off) - db(m));
            }
        }
    }

    #[test]
    fn each_part_goes_to_its_speakers() {
        let n = RATE as usize;
        let none = vec![0.0; n];
        let c = noise(1, n);
        // Only a center: silent surrounds, most of it in C.
        let out = to_surround([&c, &c], [&c, &c], RATE);
        assert!(out.channels[4].iter().chain(out.channels[5].iter()).all(|x| *x == 0.0));
        assert!(db(&out.channels[2]) > db(&out.channels[0]) + 9.0);
        assert_eq!(out.channels[0].to_vec(), out.channels[1].to_vec());
        // Only something on the left: nothing in C, little on the right.
        let out = to_surround([&c, &none], [&none, &none], RATE);
        assert!(out.channels[2].iter().all(|x| *x == 0.0));
        assert!(db(&out.channels[1]) < db(&out.channels[0]) - 18.0);
        assert!(db(&out.channels[5]) < db(&out.channels[4]) - 9.0);
        let under = db(&out.channels[0]) - db(&out.channels[4]);
        // (White noise: half of it is above the surrounds' band.)
        assert!((4.0..15.0).contains(&under), "the surround sits {under} dB under the front");
        // And it comes later.
        let first = out.channels[4].iter().position(|x| *x != 0.0).unwrap();
        assert_eq!(first, 529);
    }

    #[test]
    fn the_two_surrounds_differ_and_the_lfe_holds_only_bass() {
        let n = RATE as usize * 2;
        let none = vec![0.0; n];
        let w = noise(7, n);
        let out = to_surround([&w, &w], [&none, &none], RATE);
        let (a, b) = (&out.channels[4], &out.channels[5]);
        let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(p, q)| p * q).sum::<f32>();
        let alike = dot(a, b) / (dot(a, a) * dot(b, b)).sqrt();
        assert!(alike.abs() < 0.4, "{alike}");
        let tone = |hz: f32| -> f32 {
            let t: Vec<f32> = (0..n).map(|i| (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.5).collect();
            db(&to_surround([&t, &t], [&t, &t], RATE).channels[3]) - db(&t)
        };
        assert!((tone(40.0) + 16.0).abs() < 1.0, "{}", tone(40.0));
        assert!(tone(400.0) < -60.0, "{}", tone(400.0));
        // A recording shorter than the delay is no trouble.
        assert_eq!(to_surround([&w[..5], &w[..5]], [&w[..5], &w[..5]], RATE).frames(), 5);
    }
}
