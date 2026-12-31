// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.
// Ported from Audiform (Audiform/src-tauri/src/dsp/effects/mixer.rs), written by its author (AudiFormer)
// for Audiform and relicensed here by them. See docs/clean-room.md.

//! Channel Mixer: builds each output channel from any amount of every
//! input channel, with the polarity of each part flipped if asked. Swaps
//! sides, folds to mono, takes one side to both, or fixes a cable wired in
//! reverse polarity. On a surround file or a speaker bed it routes the
//! first eight channels among themselves; any after those pass through.

use std::sync::OnceLock;

use super::{num, toggle, EffectInfo, ParamInfo, Params, Processor};

pub const ID: &str = "af.channel_mixer";

/// The most channels routed.
pub const CHANNELS: usize = 8;

/// Each route's (amount, polarity) keys, by output then input. Left and
/// right keep the names they were first saved under.
fn keys() -> &'static [[(&'static str, &'static str); CHANNELS]; CHANNELS] {
    static K: OnceLock<[[(&'static str, &'static str); CHANNELS]; CHANNELS]> = OnceLock::new();
    K.get_or_init(|| {
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        std::array::from_fn(|o| {
            std::array::from_fn(|i| {
                let k = if o < 2 && i < 2 {
                    format!("{}{}", ["l", "r"][o], ["l", "r"][i])
                } else {
                    format!("m{}{}", o + 1, i + 1)
                };
                let inv = leak(format!("{k}_inv"));
                (leak(k), inv)
            })
        })
    })
}

/// The key of how much of input `inp` output `out` gets (both from 0).
pub fn amount_key(out: usize, inp: usize) -> &'static str {
    keys()[out][inp].0
}

/// The key of that route's polarity switch.
pub fn invert_key(out: usize, inp: usize) -> &'static str {
    keys()[out][inp].1
}

fn params() -> &'static [ParamInfo] {
    static P: OnceLock<Vec<ParamInfo>> = OnceLock::new();
    P.get_or_init(|| {
        let mut v = vec![
            num("ll", "Left from left", "%", 0.0, 100.0, 100.0, 1.0).group("Left output"),
            toggle("ll_inv", "Invert left into left", false).group("Left output"),
            num("lr", "Left from right", "%", 0.0, 100.0, 0.0, 1.0).group("Left output"),
            toggle("lr_inv", "Invert right into left", false).group("Left output"),
            num("rl", "Right from left", "%", 0.0, 100.0, 0.0, 1.0).group("Right output"),
            toggle("rl_inv", "Invert left into right", false).group("Right output"),
            num("rr", "Right from right", "%", 0.0, 100.0, 100.0, 1.0).group("Right output"),
            toggle("rr_inv", "Invert right into right", false).group("Right output"),
        ];
        // The channels past left and right, after those: a session saved
        // before they were there keeps its values. Plain lists leave them
        // out; the mixer's own window shows as many as there are.
        for o in 0..CHANNELS {
            for i in (0..CHANNELS).filter(|i| o > 1 || *i > 1) {
                let all = if o == i { 100.0 } else { 0.0 };
                let (k, inv) = keys()[o][i];
                v.push(num(k, k, "%", 0.0, 100.0, all, 1.0).hidden());
                v.push(toggle(inv, inv, false).hidden());
            }
        }
        v
    })
}

pub fn mixer_info() -> EffectInfo {
    EffectInfo {
        id: ID,
        sidechain: false,
        name: "Channel Mixer",
        category: "Amplitude",
        description: "Makes each output channel from a share of every input channel, each with its own polarity switch: swap sides, fold to mono, copy one side to both.",
        params: params().to_vec(),
    }
}

pub struct ChannelMixer {
    /// Channels in a frame.
    ch: usize,
    /// Each output's gain from each input.
    m: [[f32; CHANNELS]; CHANNELS],
}

impl ChannelMixer {
    pub fn new(p: &Params) -> Self {
        Self::wide(p, 2)
    }

    /// Over interleaved frames of `ch` channels.
    pub fn wide(p: &Params, ch: usize) -> Self {
        let mut s = Self { ch: ch.max(1), m: [[0.0; CHANNELS]; CHANNELS] };
        s.take(p);
        s
    }

    fn take(&mut self, p: &Params) {
        for (o, row) in self.m.iter_mut().enumerate() {
            for (i, g) in row.iter_mut().enumerate() {
                let v = (p.get(amount_key(o, i)) / 100.0) as f32;
                *g = if p.on(invert_key(o, i)) { -v } else { v };
            }
        }
    }
}

impl Processor for ChannelMixer {
    fn process(&mut self, buf: &mut [f32]) {
        if self.ch == 2 {
            let ([a, b], [c, d]) = ([self.m[0][0], self.m[0][1]], [self.m[1][0], self.m[1][1]]);
            for f in buf.as_chunks_mut::<2>().0 {
                let (l, r) = (f[0], f[1]);
                f[0] = a * l + b * r;
                f[1] = c * l + d * r;
            }
            return;
        }
        let n = self.ch.min(CHANNELS);
        for f in buf.chunks_exact_mut(self.ch) {
            let mut x = [0.0f32; CHANNELS];
            x[..n].copy_from_slice(&f[..n]);
            for (y, row) in f[..n].iter_mut().zip(&self.m) {
                *y = x[..n].iter().zip(row).map(|(x, g)| x * g).sum();
            }
        }
    }

    fn reset(&mut self) {}

    fn update(&mut self, p: &Params) -> bool {
        self.take(p);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn mix(over: &[(&str, f64)], l: f32, r: f32) -> (f32, f32) {
        let saved: BTreeMap<String, f64> =
            over.iter().map(|(k, v)| ((*k).to_string(), *v)).collect();
        let mut m = ChannelMixer::new(&Params::resolve(&mixer_info(), &saved));
        let mut b = [l, r];
        m.process(&mut b);
        (b[0], b[1])
    }

    #[test]
    fn passes_swaps_and_flips() {
        assert_eq!(mix(&[], 0.5, -0.25), (0.5, -0.25));
        let swap = [("ll", 0.0), ("lr", 100.0), ("rl", 100.0), ("rr", 0.0)];
        assert_eq!(mix(&swap, 0.5, -0.25), (-0.25, 0.5));
        assert_eq!(mix(&[("rr_inv", 1.0)], 0.5, 0.5), (0.5, -0.5));
        let (l, r) = mix(
            &[("ll", 50.0), ("lr", 50.0), ("rl", 50.0), ("rr", 50.0)],
            1.0,
            0.0,
        );
        assert!((l - 0.5).abs() < 1e-6 && (r - 0.5).abs() < 1e-6);
    }
    #[test]
    fn a_surround_frame_routes_eight_channels_and_passes_the_rest() {
        let run = |over: &[(&str, f64)]| {
            let saved: BTreeMap<String, f64> = over.iter().map(|(k, v)| ((*k).to_string(), *v)).collect();
            let mut m = ChannelMixer::wide(&Params::resolve(&mixer_info(), &saved), 12);
            let mut b: Vec<f32> = (1..=24).map(|v| v as f32).collect();
            m.process(&mut b);
            b
        };
        let same: Vec<f32> = (1..=24).map(|v| v as f32).collect();
        assert_eq!(run(&[]), same, "straight through at first");
        // The centre into the left at half, and the last surround flipped.
        let b = run(&[(amount_key(0, 2), 50.0), (invert_key(7, 7), 1.0)]);
        assert_eq!((b[0], b[12]), (1.0 + 1.5, 13.0 + 7.5));
        assert_eq!((b[7], b[19]), (-8.0, -20.0));
        assert_eq!((&b[8..12], &b[20..]), (&same[8..12], &same[20..]));
    }

    #[test]
    fn left_and_right_keep_their_saved_places() {
        let first: Vec<&str> = mixer_info().params.iter().take(8).map(|p| p.key).collect();
        assert_eq!(first, ["ll", "ll_inv", "lr", "lr_inv", "rl", "rl_inv", "rr", "rr_inv"]);
        assert_eq!(mixer_info().params.len(), 2 * CHANNELS * CHANNELS);
    }
}
