// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Piano Roll's Pitch lane: each note's tuning in cents, drawn as a
//! stem up or down from the centre line. The lane's scale is stretched
//! near the middle so fine tunings can be seen and set: the inner half of
//! each side is the first semitone (100 cents), the outer half the rest
//! of the octave (to 1200).
//!
//! Drag a stem to set it (to the cent); Shift drags finely (a tenth of a
//! cent a point, from where it was); Ctrl snaps to whole semitones and
//! Alt to quarter tones (50 cents). Drag across several notes to draw
//! them. Double-click a stem for none. The Tools row sets or randomizes
//! the picked notes' tuning together.

use af2_core::midi::NOTE_CENTS_MAX;

/// Cents per point of a Shift (fine) drag.
pub const FINE_PER_PX: f32 = 0.1;

/// Where `cents` sits in the lane: -1 (bottom) .. 1 (top), 0 the centre.
pub fn lane_pos(cents: f32) -> f32 {
    let c = if cents.is_finite() {
        cents.clamp(-NOTE_CENTS_MAX, NOTE_CENTS_MAX)
    } else {
        0.0
    };
    let a = c.abs();
    let u = if a <= 100.0 {
        0.5 * a / 100.0
    } else {
        0.5 + 0.5 * (a - 100.0) / (NOTE_CENTS_MAX - 100.0)
    };
    u.copysign(c)
}

/// The cents at lane position `u` (-1..1): [`lane_pos`] undone.
pub fn cents_at(u: f32) -> f32 {
    let u = if u.is_finite() {
        u.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let a = u.abs();
    let c = if a <= 0.5 {
        a / 0.5 * 100.0
    } else {
        100.0 + (a - 0.5) / 0.5 * (NOTE_CENTS_MAX - 100.0)
    };
    c.copysign(u)
}

/// A dragged value kept to its steps: Ctrl whole semitones, else Alt
/// quarter tones, else a tenth of a cent (`fine`) or a whole cent.
pub fn snap_cents(cents: f32, ctrl: bool, alt: bool, fine: bool) -> f32 {
    let step = if ctrl {
        100.0
    } else if alt {
        50.0
    } else if fine {
        0.1
    } else {
        1.0
    };
    af2_core::noteops::clean_cents((cents / step).round() * step)
}

/// The value a stem drag sets. Plain, Ctrl or Alt: where the pointer is
/// (`u`, -1..1). Shift: `from` (the value when the drag began) moved by
/// `dy_up` points (up is more), a tenth of a cent a point; Ctrl or Alt
/// still snap it.
pub fn dragged_cents(u: f32, from: f32, dy_up: f32, shift: bool, ctrl: bool, alt: bool) -> f32 {
    if shift {
        snap_cents(from + dy_up * FINE_PER_PX, ctrl, alt, true)
    } else {
        snap_cents(cents_at(u), ctrl, alt, false)
    }
}

/// The tag shown for a value: "+33.5 ct", "−1 st", "0 ct". Whole
/// semitones read as semitones.
pub fn cents_text(cents: f32) -> String {
    let c = af2_core::noteops::clean_cents(cents);
    if c == 0.0 {
        return "0 ct".into();
    }
    let sign = if c > 0.0 { "+" } else { "\u{2212}" };
    let a = c.abs();
    if (a / 100.0).fract() == 0.0 {
        format!("{sign}{} st", (a / 100.0) as i32)
    } else if a.fract() == 0.0 {
        format!("{sign}{a:.0} ct")
    } else {
        format!("{sign}{a:.1} ct")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lane_scale_is_stretched_near_the_middle_and_undoes() {
        assert_eq!(lane_pos(0.0), 0.0);
        assert_eq!(lane_pos(100.0), 0.5);
        assert_eq!(lane_pos(-50.0), -0.25);
        assert_eq!(lane_pos(1200.0), 1.0);
        assert_eq!(lane_pos(-9999.0), -1.0);
        assert_eq!(lane_pos(f32::NAN), 0.0);
        for c in [
            -1200.0, -650.0, -100.0, -33.5, 0.0, 12.0, 100.0, 700.0, 1200.0,
        ] {
            assert!((cents_at(lane_pos(c)) - c).abs() < 1e-3, "{c}");
        }
    }

    #[test]
    fn ctrl_snaps_to_semitones_alt_to_quarter_tones_shift_is_fine() {
        assert_eq!(snap_cents(33.46, false, false, false), 33.0);
        assert_eq!(snap_cents(33.46, false, false, true), 33.5);
        assert_eq!(snap_cents(160.0, true, false, false), 200.0);
        assert_eq!(snap_cents(-140.0, true, false, false), -100.0);
        assert_eq!(snap_cents(70.0, false, true, false), 50.0);
        assert_eq!(snap_cents(80.0, false, true, false), 100.0);
        // Ctrl wins over Alt.
        assert_eq!(snap_cents(80.0, true, true, false), 100.0);
        // Shift: from where it was, a tenth of a cent a point.
        assert_eq!(dragged_cents(0.9, 10.0, 15.0, true, false, false), 11.5);
        assert_eq!(dragged_cents(0.9, 10.0, -3.0, true, false, false), 9.7);
        // Plain: where the pointer is.
        assert_eq!(dragged_cents(0.25, 0.0, 0.0, false, false, false), 50.0);
        assert_eq!(dragged_cents(1.0, 0.0, 0.0, false, false, false), 1200.0);
    }

    #[test]
    fn the_tag_reads_cents_or_semitones() {
        assert_eq!(cents_text(33.5), "+33.5 ct");
        assert_eq!(cents_text(-100.0), "\u{2212}1 st");
        assert_eq!(cents_text(1200.0), "+12 st");
        assert_eq!(cents_text(-7.0), "\u{2212}7 ct");
        assert_eq!(cents_text(0.0), "0 ct");
        assert_eq!(cents_text(50.0), "+50 ct");
    }
}
