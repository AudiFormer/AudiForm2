// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Noise reduction over whole buffers: the Waveform editor's Noise
//! Reduction and Reduce Noise with Print, on the engine of
//! [`crate::denoise`]. The noise is either learned from a "noise print" (a
//! stretch of only noise the user picked) or estimated from the quietest
//! moments of each frequency.

use crate::denoise::{run, Denoiser, Settings};
use crate::watch::Watch;

pub use crate::denoise::Profile as NoisePrint;

pub fn learn(data: &[f32], rate: u32) -> NoisePrint {
    NoisePrint::learn(data, rate)
}

/// Estimates the noise from the quietest moments of each frequency.
pub fn estimate(data: &[f32], rate: u32) -> NoisePrint {
    NoisePrint::estimate(data, rate, |_| true)
}

/// Estimates (without `prints`) and reduces the noise of every channel,
/// side by side.
pub fn reduce_channels(
    channels: &mut [af2_core::Chan],
    rate: u32,
    prints: Option<&[NoisePrint]>,
    set: &Settings,
    watch: &Watch,
) {
    std::thread::scope(|sc| {
        for (i, ch) in channels.iter_mut().enumerate() {
            sc.spawn(move || {
                let own;
                let print = match prints {
                    // One print per channel; extra channels use the first.
                    Some(p) => match p.get(i).or(p.first()) {
                        Some(p) => p,
                        None => return,
                    },
                    None => {
                        own = NoisePrint::estimate(ch, rate, |n| watch.add(n));
                        &own
                    }
                };
                if !watch.stopped() {
                    reduce(ch, rate, print, set, watch);
                }
            });
        }
    });
}

/// Reduces noise in `data` in place.
pub fn reduce(data: &mut [f32], rate: u32, print: &NoisePrint, set: &Settings, watch: &Watch) {
    if data.is_empty() {
        return;
    }
    let mut d = Denoiser::new(rate, *set);
    d.set_profile(Some(print));
    run(&mut d, data, |n| watch.add(n));
}

/// The settings for the older controls: how far noise is turned down, and
/// a sensitivity from 1 to 4 where more counts more as noise.
pub fn settings(reduction_db: f64, sensitivity: f64) -> Settings {
    Settings {
        reduction_db: reduction_db as f32,
        threshold_db: 10.0 * (sensitivity.max(0.1) / 1.6).log10() as f32,
        ..Default::default()
    }
}
