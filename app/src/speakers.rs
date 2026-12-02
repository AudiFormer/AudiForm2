// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Which speaker each channel of a surround file is for, set from the
//! Waveform editor: right-click a channel's name at the right of its lane
//! and pick a speaker, as in Audition.
//!
//! A WAV file names its speakers with one channel mask, and its channels
//! always come in the mask's order (left, right, centre, LFE, back, ...).
//! So giving a channel another speaker reorders the channels to match: the
//! picked speaker's audio takes that speaker's place, and a channel that
//! already had that speaker takes the old one in exchange. Playback, Audio
//! Separation, the channel names and Save then all follow the new layout.
//! It is one undo step.

use af2_core::AudioBuffer;

use crate::state::Doc;

/// The speakers a WAV channel mask can name: bit, and its name.
pub const SPEAKERS: [(u32, &str); 18] = [
    (0, "Left"),
    (1, "Right"),
    (2, "Centre"),
    (3, "LFE"),
    (4, "Left surround (back)"),
    (5, "Right surround (back)"),
    (6, "Left of centre"),
    (7, "Right of centre"),
    (8, "Centre back"),
    (9, "Left side"),
    (10, "Right side"),
    (11, "Top centre"),
    (12, "Left top front"),
    (13, "Top front centre"),
    (14, "Right top front"),
    (15, "Left top back"),
    (16, "Top back centre"),
    (17, "Right top back"),
];

/// The name of speaker `bit`.
pub fn speaker_name(bit: u32) -> &'static str {
    SPEAKERS
        .iter()
        .find(|(b, _)| *b == bit)
        .map_or("?", |(_, n)| *n)
}

/// Whether a file with `n` channels can have its speakers set (surround:
/// three channels or more, as many as a mask can name).
pub fn assignable(n: usize) -> bool {
    (3..=SPEAKERS.len()).contains(&n)
}

/// The speaker of each channel of `doc`, in order (its file's layout, or
/// the usual one for its channel count).
pub fn bits_of(doc: &Doc) -> Vec<u32> {
    let n = doc.buf.num_channels();
    let mask = doc
        .speaker_mask()
        .unwrap_or_else(|| af2_io::export::wav::default_channel_mask(n as u16));
    (0..18u32).filter(|b| mask & (1 << b) != 0).take(n).collect()
}

/// The layout after giving channel `ch` the speaker `bit`: each channel's
/// speaker (a channel that had `bit` takes `ch`'s old one). None when
/// nothing changes.
pub fn reassigned(bits: &[u32], ch: usize, bit: u32) -> Option<Vec<u32>> {
    let old = *bits.get(ch)?;
    if old == bit {
        return None;
    }
    let mut next = bits.to_vec();
    if let Some(j) = bits.iter().position(|&b| b == bit) {
        next[j] = old;
    }
    next[ch] = bit;
    Some(next)
}

/// The order channels take for `bits` in a WAV file (by speaker): entry
/// `i` is the channel that goes `i`-th.
pub fn wav_order(bits: &[u32]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..bits.len()).collect();
    order.sort_by_key(|&i| bits[i]);
    order
}

/// `buf` with its channels in `order` (channel `i` of the result is
/// channel `order[i]` of `buf`).
pub fn reorder(buf: &AudioBuffer, order: &[usize]) -> AudioBuffer {
    let mut out = buf.clone();
    for (i, &from) in order.iter().enumerate() {
        out.channels[i] = buf.channels[from].clone();
    }
    out
}

impl Doc {
    /// Gives channel `ch` the speaker `bit` (see the module notes), as
    /// one undo step. False when nothing changed.
    pub fn assign_speaker(&mut self, ch: usize, bit: u32) -> bool {
        let n = self.buf.num_channels();
        if !assignable(n) {
            return false;
        }
        let Some(next) = reassigned(&bits_of(self), ch, bit) else {
            return false;
        };
        let order = wav_order(&next);
        let buf = reorder(&self.buf, &order);
        let mask = next.iter().fold(0u32, |m, b| m | (1 << b));
        let chans = self.chans.permuted(&order);
        let label = format!("Assign Channel {} to {}", ch + 1, speaker_name(bit));
        self.set_buffer(&label, buf);
        self.channel_mask = Some(mask);
        self.chans = chans;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_51() -> Doc {
        let mut buf = AudioBuffer::new(48_000, 6, 4);
        for (k, ch) in buf.channels.iter_mut().enumerate() {
            ch.fill(k as f32);
        }
        let mut d = Doc::new(1, "film.wav".into(), None, buf);
        d.channel_mask = Some(0x3F);
        d
    }

    #[test]
    fn a_channel_given_a_used_speaker_swaps_with_it() {
        assert_eq!(reassigned(&[0, 1, 2, 3, 4, 5], 0, 2), Some(vec![2, 1, 0, 3, 4, 5]));
        assert_eq!(reassigned(&[0, 1, 2], 1, 1), None);
        // A speaker the file doesn't have: that channel just takes it.
        assert_eq!(reassigned(&[0, 1, 2, 3, 4, 5], 4, 9), Some(vec![0, 1, 2, 3, 9, 5]));
    }

    #[test]
    fn assigning_reorders_the_audio_and_undo_brings_it_back() {
        let mut d = doc_51();
        // Channel 1 (L) was really the centre: L and C trade places.
        assert!(d.assign_speaker(0, 2));
        assert_eq!(d.speaker_mask(), Some(0x3F));
        assert_eq!(d.buf.channels[0][0], 2.0, "left is what was the centre");
        assert_eq!(d.buf.channels[2][0], 0.0, "centre is what was channel 1");
        assert_eq!(d.history.undo_label(), Some("Assign Channel 1 to Centre"));
        // The back pair as sides. Channel 5 (Lb) as the left side moves
        // after Rb, as WAV order puts sides after the back pair; then the
        // Rb now in fifth place becomes the right side.
        assert!(d.assign_speaker(4, 9));
        assert_eq!(d.buf.channels[5][0], 4.0, "the old channel 5 is now sixth");
        assert!(d.assign_speaker(4, 10));
        assert_eq!(d.speaker_mask(), Some(0x60F));
        assert_eq!(crate::waveform::channel_name_in(6, d.speaker_mask(), 4), "Ls");
        d.undo();
        d.undo();
        d.undo();
        assert_eq!(d.speaker_mask(), Some(0x3F));
        assert_eq!(d.buf.channels[0][0], 0.0);
        d.redo();
        assert_eq!(d.buf.channels[0][0], 2.0);
    }

    #[test]
    fn a_soloed_channel_stays_with_its_audio() {
        let mut d = doc_51();
        d.chans = d.chans.solo(0);
        // Channel 1 becomes the right speaker: it moves to second place.
        assert!(d.assign_speaker(0, 1));
        assert_eq!(d.chans.on(), vec![1]);
        assert_eq!(d.buf.channels[1][0], 0.0);
    }

    #[test]
    fn stereo_and_mono_are_left_alone() {
        let mut d = Doc::new(1, "a.wav".into(), None, AudioBuffer::new(48_000, 2, 4));
        assert!(!d.assign_speaker(0, 2));
        assert!(d.history.undo_label().is_none());
    }
}
