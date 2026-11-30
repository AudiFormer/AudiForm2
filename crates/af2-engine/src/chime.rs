// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A one-shot sound played straight to the output, outside the transport:
//! a theme's start-up jingle. Built (resampled to the device's rate and
//! interleaved) on the UI thread; the audio thread only reads it, adds it
//! on the stereo pair and hands it back to be freed once it has finished.
//! It fades out quickly when asked to, or when playback starts, so it
//! never plays over the music.

use af2_core::AudioBuffer;

/// How long the fade lasts when playback starts under a chime (seconds).
pub const PLAYBACK_FADE_SECS: f32 = 0.08;

pub struct Chime {
    /// Interleaved stereo at the device's rate.
    samples: Box<[f32]>,
    /// The next frame to play.
    pos: usize,
    gain: f32,
    /// The fade's gain (1 until a fade starts) and what it loses a frame.
    fade: f32,
    fade_step: f32,
    rate: u32,
}

impl Chime {
    /// `buf` made ready for a device at `rate`, at `gain` (linear).
    pub fn new(buf: &AudioBuffer, rate: u32, gain: f32) -> Chime {
        let buf = af2_dsp::resample::resample(buf, rate.max(1));
        let frames = buf.frames();
        let mut samples = Vec::with_capacity(frames * 2);
        let ch = buf.channels.len();
        for i in 0..frames {
            let l = buf.channels.first().map_or(0.0, |c| c[i]);
            let r = if ch > 1 { buf.channels[1][i] } else { l };
            samples.push(l);
            samples.push(r);
        }
        Chime {
            samples: samples.into_boxed_slice(),
            pos: 0,
            gain,
            fade: 1.0,
            fade_step: 0.0,
            rate: rate.max(1),
        }
    }

    /// Frames in all.
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }

    /// Fades out over `secs` from where it is now (a fade already quicker
    /// is kept).
    pub fn fade_out(&mut self, secs: f32) {
        let step = 1.0 / (secs.max(0.001) * self.rate as f32);
        self.fade_step = self.fade_step.max(step);
    }

    pub fn fading(&self) -> bool {
        self.fade_step > 0.0
    }

    pub fn done(&self) -> bool {
        self.pos >= self.frames() || self.fade <= 0.0
    }

    /// Adds the next frames to the first two channels of interleaved
    /// `out` (`width` wide). No allocation.
    pub fn render(&mut self, out: &mut [f32], width: usize) {
        let width = width.max(1);
        for f in out.chunks_exact_mut(width) {
            if self.done() {
                break;
            }
            let g = self.gain * self.fade;
            let (l, r) = (
                self.samples[self.pos * 2] * g,
                self.samples[self.pos * 2 + 1] * g,
            );
            if width == 1 {
                f[0] += 0.5 * (l + r);
            } else {
                f[0] += l;
                f[1] += r;
            }
            self.pos += 1;
            self.fade = (self.fade - self.fade_step).max(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize) -> AudioBuffer {
        let mut b = AudioBuffer::new(48_000, 1, frames);
        for (i, s) in b.channels[0].iter_mut().enumerate() {
            *s = (i as f32 * 0.05).sin() * 0.5;
        }
        b
    }

    #[test]
    fn plays_once_on_both_sides_and_ends() {
        let mut c = Chime::new(&tone(1000), 48_000, 1.0);
        assert_eq!(c.frames(), 1000);
        let mut out = vec![0.0f32; 1200 * 2];
        c.render(&mut out, 2);
        assert!(c.done());
        assert_eq!(out[200], out[201], "mono goes to both sides");
        assert!(
            out[2000..].iter().all(|s| *s == 0.0),
            "nothing after the end"
        );
    }

    #[test]
    fn a_fade_reaches_silence_in_time_and_is_resampled_to_the_device() {
        let mut c = Chime::new(&tone(48_000), 44_100, 1.0);
        assert!((c.frames() as i64 - 44_100).abs() <= 1);
        c.fade_out(0.15);
        let mut out = vec![0.0f32; 44_100 * 2];
        c.render(&mut out[..(0.15 * 44_100.0) as usize * 2 + 4], 2);
        assert!(c.done(), "silent within 150 ms");
    }
}
