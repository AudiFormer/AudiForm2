// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Where a recording's sound stops: the top of its frequency range (an
//! MP3's 16 kHz low-pass, a phone call's 3.4 kHz, a 22 kHz file's 11 kHz).
//! Audio super-resolution models rebuild what is missing above that
//! line, so they need to know where it is.
//!
//! The file's long-term spectrum is averaged; the line is the highest
//! frequency still within 70 dB of the level the 500 Hz to 4 kHz band
//! sits at. A low-pass leaves a cliff there, while sound that only fades
//! naturally towards the top (cymbals, air) stays above that floor right
//! up to the top, which reads as no cutoff at all.

use af2_core::AudioBuffer;

/// How far below the reference band still counts as sound.
const FLOOR_DB: f64 = 70.0;
/// Frame size of the averaged spectrum.
const N: usize = 4096;
/// At most this many frames are looked at, spread over the file.
const MAX_FRAMES: usize = 600;

/// The frequency, in Hz, above which `buf` has no sound; None when its
/// sound reaches (nearly) the top of what its rate can hold, or it is
/// silent or too short to tell.
pub fn cutoff(buf: &AudioBuffer) -> Option<f32> {
    let frames = buf.frames();
    if frames < N || buf.num_channels() == 0 {
        return None;
    }
    let bins = N / 2 + 1;
    let mut power = vec![0.0f64; bins];
    let win = crate::fft::hann(N);
    let hops = (frames - N) / (N / 2) + 1;
    let step = hops.div_ceil(MAX_FRAMES).max(1);
    let mut re = vec![0.0; N];
    let mut im = vec![0.0; N];
    let mut used = 0usize;
    for h in (0..hops).step_by(step) {
        let at = h * (N / 2);
        for ch in &buf.channels {
            for i in 0..N {
                re[i] = ch[at + i] as f64 * win[i];
                im[i] = 0.0;
            }
            crate::fft::fft(&mut re, &mut im, false);
            for k in 0..bins {
                power[k] += re[k] * re[k] + im[k] * im[k];
            }
        }
        used += 1;
    }
    if used == 0 {
        return None;
    }
    let rate = buf.rate as f64;
    let hz = |k: usize| k as f64 * rate / N as f64;
    let db: Vec<f64> = power.iter().map(|p| 10.0 * (p + 1e-30).log10()).collect();
    // Smooth over a few bins so single tones or gaps don't decide.
    let smooth: Vec<f64> = (0..bins)
        .map(|k| {
            let (a, b) = (k.saturating_sub(4), (k + 5).min(bins));
            db[a..b].iter().sum::<f64>() / (b - a) as f64
        })
        .collect();
    let band: Vec<f64> = (0..bins)
        .filter(|&k| (500.0..=4000.0).contains(&hz(k)))
        .map(|k| smooth[k])
        .collect();
    if band.is_empty() {
        return None;
    }
    let reference = band.iter().sum::<f64>() / band.len() as f64;
    if reference < -200.0 {
        return None;
    }
    let floor = reference - FLOOR_DB;
    let top = (0..bins).rev().find(|&k| smooth[k] > floor)?;
    let line = hz(top);
    // Sound right up to the top: nothing missing.
    if line >= rate / 2.0 * 0.95 {
        return None;
    }
    Some(line as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise through a steep low-pass at `cut` Hz (or none), at `rate`.
    fn noise(rate: u32, cut: Option<f64>) -> AudioBuffer {
        // Exactly one FFT long, so the brick wall below is seamless.
        let n = 1 << 17;
        let mut seed = 7u32;
        let mut x: Vec<f32> = (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect();
        if let Some(c) = cut {
            // A brick wall: zero every bin above the cut.
            {
                let chunk = &mut x[..];
                let m = chunk.len().next_power_of_two();
                let mut re: Vec<f64> = chunk.iter().map(|&s| s as f64).collect();
                re.resize(m, 0.0);
                let mut im = vec![0.0; m];
                crate::fft::fft(&mut re, &mut im, false);
                for k in 0..m {
                    let f = k.min(m - k) as f64 * rate as f64 / m as f64;
                    if f > c {
                        re[k] = 0.0;
                        im[k] = 0.0;
                    }
                }
                crate::fft::fft(&mut re, &mut im, true);
                for (s, r) in chunk.iter_mut().zip(&re) {
                    *s = *r as f32;
                }
            }
        }
        AudioBuffer { rate, channels: vec![af2_core::Chan::from(x)] }
    }

    #[test]
    fn an_mp3_style_low_pass_is_found() {
        let c = cutoff(&noise(44_100, Some(16_000.0))).expect("found");
        assert!((15_500.0..16_600.0).contains(&c), "{c}");
        let c = cutoff(&noise(48_000, Some(4_000.0))).expect("found");
        assert!((3_700.0..4_400.0).contains(&c), "{c}");
    }

    #[test]
    fn full_range_sound_has_no_cutoff() {
        assert_eq!(cutoff(&noise(48_000, None)), None);
    }

    #[test]
    fn silence_and_tiny_files_tell_nothing() {
        assert_eq!(cutoff(&AudioBuffer::new(48_000, 2, 48_000)), None);
        assert_eq!(cutoff(&AudioBuffer::new(48_000, 1, 100)), None);
    }
}
