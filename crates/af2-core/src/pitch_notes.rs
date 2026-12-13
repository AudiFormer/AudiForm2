// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A clip's pitch edits: the notes found in its audio, each with how far
//! it is nudged and how much its wobble is evened out. Times are seconds
//! in the clip's source, so trimming or moving the clip keeps them on the
//! audio they belong to.

use serde::{Deserialize, Serialize};

/// One sung or played note of a clip's audio.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PitchNote {
    /// Where it starts and ends, seconds in the source.
    pub start: f64,
    pub end: f64,
    /// How far it is moved, in semitones (fractional: cents count).
    #[serde(default)]
    pub shift: f32,
    /// How much of its pitch wobble (vibrato, drift) is pulled to its
    /// centre: 0 leaves it as sung, 1 holds it dead on.
    #[serde(default)]
    pub flatten: f32,
}

impl PitchNote {
    /// Whether it changes the sound at all.
    pub fn edited(&self) -> bool {
        self.shift.abs() > 1e-4 || self.flatten.abs() > 1e-4
    }
}

/// A clip's notes, in time order and not overlapping.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PitchNotes {
    pub notes: Vec<PitchNote>,
}

impl PitchNotes {
    /// Whether any note changes the sound.
    pub fn edited(&self) -> bool {
        self.notes.iter().any(|n| n.edited())
    }

    /// A fingerprint of everything that changes the sound (0: nothing).
    pub fn fingerprint(&self) -> u64 {
        if !self.edited() {
            return 0;
        }
        // FNV-1a over the edited notes' bits.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |v: u64| {
            for b in v.to_le_bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for n in self.notes.iter().filter(|n| n.edited()) {
            eat(n.start.to_bits());
            eat(n.end.to_bits());
            eat(n.shift.to_bits() as u64);
            eat(n.flatten.to_bits() as u64);
        }
        h.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_notes_change_nothing_and_an_edit_changes_the_fingerprint() {
        let mut p = PitchNotes {
            notes: vec![PitchNote { start: 0.0, end: 1.0, shift: 0.0, flatten: 0.0 }],
        };
        assert!(!p.edited());
        assert_eq!(p.fingerprint(), 0);
        p.notes[0].shift = 0.5;
        let a = p.fingerprint();
        assert_ne!(a, 0);
        p.notes[0].shift = 0.25;
        assert_ne!(p.fingerprint(), a);
    }
}
