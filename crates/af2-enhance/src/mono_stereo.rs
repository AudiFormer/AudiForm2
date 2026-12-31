// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A whole recording through a model that makes stereo out of mono.
//!
//! Such a model is trained on a pair whose *sum* is the mono recording, so
//! its left and right come back at half the level (6 dB down). They add up
//! to the recording but for a remainder some 25 dB below it. Only their
//! difference is news: put around the recording itself, it gives the pair
//! at the recording's own level, whose mono fold-down is the recording.
//!
//! Each piece of the song may place an instrument a little differently.
//! The pieces are blended over their whole overlap, so the picture drifts
//! from one to the next instead of moving within a second or two.

use crate::demix::{demix_faded, Stems};

/// `l` and `r` (a mono recording; their middle is what is heard) to a
/// stereo pair, with `model` giving a chunk's left and right.
pub fn run(
    l: &[f32],
    r: &[f32],
    chunk: usize,
    overlap: usize,
    model: &dyn Fn(&[f32]) -> Result<[Vec<f32>; 2], String>,
    progress: &dyn Fn(f32) -> bool,
) -> Result<Stems, String> {
    let mid: Vec<f32> = l.iter().zip(r).map(|(a, b)| 0.5 * (a + b)).collect();
    // With no overlap there is nothing to blend with.
    let fade = if overlap > 1 { chunk / 2 } else { 0 };
    let one = |c: &[[Vec<f32>; 2]]| -> Result<Vec<Stems>, String> {
        c.iter()
            .map(|c| {
                let [mut a, b] = model(&c[0])?;
                // In the pair's scale the side is (2 left - 2 right) / 2.
                a.iter_mut().zip(&b).for_each(|(a, b)| *a -= b);
                Ok(vec![[a, Vec::new()]])
            })
            .collect()
    };
    let mut made = demix_faded(&mid, &mid, chunk, overlap, fade, 1, 1, &one, progress)?;
    let [mut side, _] = made.swap_remove(0);
    if overlap <= 1 {
        // The window is nought at a chunk's first and last sample, and here
        // no other chunk covers them.
        for k in (chunk..side.len().saturating_sub(1)).step_by(chunk.max(1)) {
            side[k] = side[k + 1];
            side[k - 1] = side[k - 2];
        }
    }
    let left = mid.iter().zip(&side).map(|(m, s)| m + s).collect();
    let right = mid.iter().zip(&side).map(|(m, s)| m - s).collect();
    Ok(vec![[left, right]])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model that puts everything at one place, `pan` of the way left, at
    /// half level and with some of it lost, as the real one does.
    fn placed(x: &[f32], pan: f32) -> [Vec<f32>; 2] {
        let s = |g: f32| x.iter().map(|v| v * 0.5 * g * 0.95).collect();
        [s(1.0 + pan), s(1.0 - pan)]
    }

    #[test]
    fn the_pair_folds_down_to_the_recording_at_its_own_level() {
        for (len, overlap) in [(5_003, 2), (900, 2), (2_500, 1), (7_000, 4)] {
            let x: Vec<f32> = (0..len).map(|i| (i as f32 * 0.37).sin() * 0.5).collect();
            let y = run(&x, &x, 1_000, overlap, &|c| Ok(placed(c, 0.6)), &|_| true).unwrap();
            let [l, r] = &y[0];
            assert_eq!((y.len(), l.len(), r.len()), (1, len, len));
            for i in 0..len {
                assert!((0.5 * (l[i] + r[i]) - x[i]).abs() < 1e-6, "fold-down at {i}");
            }
            // Placed throughout, at the ends too.
            let side = |a: usize, b: usize| (a..b).map(|i| (0.5 * (l[i] - r[i]) - x[i] * 0.57).abs()).fold(0.0, f32::max);
            assert!(side(2, len - 2) < if overlap > 1 { 1e-5 } else { 0.2 }, "len {len} overlap {overlap}");
        }
    }

    #[test]
    fn a_piece_that_places_things_elsewhere_drifts_in_slowly() {
        let x = vec![0.5f32; 6_000];
        let n = std::cell::Cell::new(0);
        let model = |c: &[f32]| {
            n.set(n.get() + 1);
            Ok(placed(c, if n.get() % 2 == 0 { 0.6 } else { -0.6 }))
        };
        let y = run(&x, &x, 1_000, 2, &model, &|_| true).unwrap();
        // From one side to the other takes half a chunk, evenly.
        let step = y[0][0].windows(2).map(|w| (w[0] - w[1]).abs()).fold(0.0, f32::max);
        assert!(step < 0.6 / 450.0, "{step}");
    }
}
