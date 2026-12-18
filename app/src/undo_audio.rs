// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The audio an undo step brings back, kept small: an edit of a few
//! seconds of a long file keeps those seconds, not a copy of the whole
//! file. Undo and redo give back exactly the samples there were.

use std::sync::Arc;

use af2_core::AudioBuffer;

/// Files smaller than this keep whole copies (no time spent comparing).
const SMALL: usize = 4 << 20;
/// Files from this size compare their channels on threads of their own.
const PARALLEL: usize = 64 << 20;

/// The audio as it was before an edit (or after, for redo), given the
/// audio as it is on the other side of that step.
#[derive(Clone)]
pub enum Before {
    /// The same audio (an edit of the markers only).
    Same,
    /// A whole copy, shared, not copied.
    Whole(Arc<AudioBuffer>),
    /// Only the frames that differ: the first `at` and the last `tail`
    /// frames are the same on both sides; `part` holds the frames between.
    Span {
        at: usize,
        tail: usize,
        part: Arc<AudioBuffer>,
    },
}

impl Before {
    /// What to keep of `old` now that `new` takes its place.
    pub fn of(old: &Arc<AudioBuffer>, new: &Arc<AudioBuffer>) -> Before {
        if Arc::ptr_eq(old, new) {
            return Before::Same;
        }
        let bytes = old.frames() * old.num_channels() * 4;
        if bytes < SMALL || old.rate != new.rate || old.num_channels() != new.num_channels() {
            return Before::Whole(old.clone());
        }
        let (n_old, n_new) = (old.frames(), new.frames());
        let short = n_old.min(n_new);
        // Each channel from each end, side by side on a big file (the
        // memory, not the comparing, is the limit).
        let ends = |c: usize| {
            let (a, b) = (&old.channels[c], &new.channels[c]);
            (
                move || same_from_start(&a[..short], &b[..short]),
                move || same_from_end(&a[n_old - short..], &b[n_new - short..]),
            )
        };
        let (mut at, mut tail) = (short, short);
        if bytes >= PARALLEL {
            std::thread::scope(|sc| {
                let jobs: Vec<_> = (0..old.num_channels())
                    .map(|c| {
                        let (f, e) = ends(c);
                        (sc.spawn(f), sc.spawn(e))
                    })
                    .collect();
                for (f, e) in jobs {
                    at = at.min(f.join().unwrap_or(0));
                    tail = tail.min(e.join().unwrap_or(0));
                }
            });
        } else {
            for c in 0..old.num_channels() {
                let (f, e) = ends(c);
                at = at.min(f());
                tail = tail.min(e());
            }
        }
        let tail = tail.min(short - at);
        let len = n_old - at - tail;
        // Not worth it when most of the file changed: share the old copy.
        if len * old.num_channels() * 4 > bytes / 2 {
            return Before::Whole(old.clone());
        }
        Before::Span {
            at,
            tail,
            part: Arc::new(slice(old, at, n_old - tail)),
        }
    }

    /// The audio on the other side of this step, made from `now`, and what
    /// to keep for stepping back again.
    pub fn restore(self, now: &Arc<AudioBuffer>) -> (Arc<AudioBuffer>, Before) {
        match self {
            Before::Same => (now.clone(), Before::Same),
            Before::Whole(b) => (b, Before::Whole(now.clone())),
            Before::Span { at, tail, part } => {
                let n = now.frames();
                let (at, tail) = (at.min(n), tail.min(n - at.min(n)));
                let back = AudioBuffer {
                    rate: now.rate,
                    channels: now
                        .channels
                        .iter()
                        .zip(&part.channels)
                        .map(|(c, p)| {
                            let mut v = Vec::with_capacity(at + p.len() + tail);
                            v.extend_from_slice(&c[..at]);
                            v.extend_from_slice(p);
                            v.extend_from_slice(&c[n - tail..]);
                            v
                        })
                        .map(af2_core::Chan::from).collect(),
                };
                let keep = Before::Span {
                    at,
                    tail,
                    part: Arc::new(slice(now, at, n - tail)),
                };
                (Arc::new(back), keep)
            }
        }
    }

    /// Bytes this step holds (whole copies counted in full).
    pub fn bytes(&self) -> usize {
        let b = |a: &AudioBuffer| a.frames() * a.num_channels() * 4;
        match self {
            Before::Same => 0,
            Before::Whole(a) => b(a),
            Before::Span { part, .. } => b(part),
        }
    }
}

fn slice(b: &AudioBuffer, from: usize, to: usize) -> AudioBuffer {
    AudioBuffer {
        rate: b.rate,
        channels: b.channels.iter().map(|c| c[from..to].to_vec()).map(af2_core::Chan::from).collect(),
    }
}

/// Bit-for-bit comparison, a block at a time (vectorises).
const BLOCK: usize = 64;

fn block_same(a: &[f32], b: &[f32]) -> bool {
    a.iter()
        .zip(b)
        .fold(0u32, |acc, (x, y)| acc | (x.to_bits() ^ y.to_bits()))
        == 0
}

/// How many samples from the start are the same in `a` and `b` (equal
/// lengths).
fn same_from_start(a: &[f32], b: &[f32]) -> usize {
    let mut i = 0;
    for (x, y) in a.chunks_exact(BLOCK).zip(b.chunks_exact(BLOCK)) {
        if !block_same(x, y) {
            break;
        }
        i += BLOCK;
    }
    i + a[i..]
        .iter()
        .zip(&b[i..])
        .take_while(|(x, y)| x.to_bits() == y.to_bits())
        .count()
}

/// How many samples from the end are the same in `a` and `b` (equal
/// lengths).
fn same_from_end(a: &[f32], b: &[f32]) -> usize {
    let mut i = 0;
    for (x, y) in a.rchunks_exact(BLOCK).zip(b.rchunks_exact(BLOCK)) {
        if !block_same(x, y) {
            break;
        }
        i += BLOCK;
    }
    let (a, b) = (&a[..a.len() - i], &b[..b.len() - i]);
    i + a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x.to_bits() == y.to_bits())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(frames: usize, ch: usize, seed: u32) -> AudioBuffer {
        let mut x = seed.max(1);
        AudioBuffer {
            rate: 48_000,
            channels: (0..ch)
                .map(|_| {
                    (0..frames)
                        .map(|_| {
                            x ^= x << 13;
                            x ^= x >> 17;
                            x ^= x << 5;
                            x as f32 / u32::MAX as f32 - 0.5
                        })
                        .collect()
                })
                .collect(),
        }
    }

    fn bits(b: &AudioBuffer) -> Vec<Vec<u32>> {
        b.channels
            .iter()
            .map(|c| c.iter().map(|s| s.to_bits()).collect())
            .collect()
    }

    /// Steps back and forth through `edit`: the audio comes back bit for
    /// bit, and a span is kept when `small` says the change is small.
    fn round_trip(old: AudioBuffer, edit: impl FnOnce(&mut AudioBuffer), small: bool) {
        let old = Arc::new(old);
        let mut b = (*old).clone();
        edit(&mut b);
        let new = Arc::new(b);
        let before = Before::of(&old, &new);
        assert_eq!(matches!(before, Before::Span { .. }), small);
        if small {
            assert!(before.bytes() < old.frames() * old.num_channels() * 4 / 4);
        }
        let (back, redo) = before.restore(&new);
        assert_eq!(bits(&back), bits(&old));
        let (fwd, undo) = redo.restore(&back);
        assert_eq!(bits(&fwd), bits(&new));
        let (back2, _) = undo.restore(&fwd);
        assert_eq!(bits(&back2), bits(&old));
    }

    const LONG: usize = 48_000 * 30;

    #[test]
    fn an_edit_in_the_middle_keeps_only_that_part() {
        round_trip(
            noise(LONG, 2, 1),
            |b| {
                for c in &mut b.channels {
                    for s in &mut c[500_000..600_003] {
                        *s *= 0.5;
                    }
                }
            },
            true,
        );
    }

    #[test]
    fn a_big_file_compares_on_threads_with_the_same_result() {
        let frames = PARALLEL / 8 + 1000;
        let mut b = AudioBuffer::new(48_000, 2, frames);
        b.channels[0][frames / 3] = 0.5;
        round_trip(
            b,
            |b| {
                b.channels[1][frames / 2] = 0.25;
                b.channels[0].truncate(frames - 10);
                b.channels[1].truncate(frames - 10);
            },
            true,
        );
    }

    #[test]
    fn deleting_and_inserting_keep_only_that_part() {
        round_trip(
            noise(LONG, 2, 2),
            |b| {
                for c in &mut b.channels {
                    c.drain(1_000_001..1_100_000);
                }
            },
            true,
        );
        round_trip(
            noise(LONG, 2, 3),
            |b| {
                for c in &mut b.channels {
                    let at = c.len() - 7;
                    c.splice(at..at, std::iter::repeat(0.25).take(48_013));
                }
            },
            true,
        );
        // At the very start and end.
        round_trip(noise(LONG, 1, 4), |b| b.channels[0][0] = 9.0, true);
        round_trip(
            noise(LONG, 1, 5),
            |b| {
                let n = b.channels[0].len();
                b.channels[0][n - 1] = 9.0;
            },
            true,
        );
    }

    #[test]
    fn one_channel_edited_keeps_a_span_of_both() {
        round_trip(
            noise(LONG, 2, 6),
            |b| {
                for s in &mut b.channels[1][10..2000] {
                    *s = -*s;
                }
            },
            true,
        );
    }

    #[test]
    fn whole_file_edits_and_small_files_share_the_old_copy() {
        round_trip(
            noise(LONG, 2, 7),
            |b| {
                for c in &mut b.channels {
                    for s in c.iter_mut() {
                        *s *= 0.9;
                    }
                }
            },
            false,
        );
        round_trip(noise(10_000, 2, 8), |b| b.channels[0][5] = 1.0, false);
        // Another channel count: a whole copy.
        round_trip(
            noise(LONG, 2, 9),
            |b| {
                b.channels.pop();
            },
            false,
        );
    }

    #[test]
    fn signed_zero_and_nan_compare_by_their_bits() {
        // A NaN left alone is no change; one written is.
        let mut n = noise(LONG, 1, 10);
        n.channels[0][200] = f32::NAN;
        round_trip(n, |b| b.channels[0][100] = f32::NAN, true);
        let mut z = noise(LONG, 1, 11);
        z.channels[0][300] = 0.0;
        round_trip(z, |b| b.channels[0][300] = -0.0, true);
    }

    fn history_bytes(d: &crate::state::Doc) -> usize {
        d.history.states().map(|(b, ..)| b.bytes()).sum()
    }

    /// Selection edits on a long file keep about the audio they changed,
    /// and undo and redo walk back and forth exactly.
    #[test]
    fn a_files_undo_history_holds_only_what_edits_changed() {
        let orig = noise(48_000 * 60, 2, 13);
        let mut d = crate::state::Doc::new(1, "long".into(), None, orig.clone());
        let second = 48_000;
        let mut states = vec![bits(&d.buf)];
        for k in 0..5 {
            let mut b = (*d.buf).clone();
            for c in &mut b.channels {
                for s in &mut c[k * 7 * second..k * 7 * second + second] {
                    *s *= 0.5;
                }
            }
            d.set_buffer(&format!("Gain {k}"), b);
            states.push(bits(&d.buf));
        }
        // A cut: everything after it moves, yet only the cut is kept.
        let mut b = (*d.buf).clone();
        for c in &mut b.channels {
            c.drain(40 * second..41 * second);
        }
        d.set_buffer("Delete", b);
        states.push(bits(&d.buf));
        d.edit_markers("Add marker", |m| {
            m.push(af2_core::session::Marker {
                name: "M".into(),
                time: 1.0,
                length: 0.0,
                kind: Default::default(),
                ext_id: None,
            })
        });
        states.push(bits(&d.buf));
        let one_second = second * 2 * 4;
        assert!(
            history_bytes(&d) <= one_second * 6 + 4096,
            "{}",
            history_bytes(&d)
        );
        for s in states.iter().rev().skip(1) {
            assert!(d.undo());
            assert_eq!(&bits(&d.buf), s);
        }
        assert!(!d.undo());
        assert!(d.markers.is_empty());
        for s in states.iter().skip(1) {
            assert!(d.redo());
            assert_eq!(&bits(&d.buf), s);
        }
        assert_eq!(d.markers.len(), 1);
        assert!(history_bytes(&d) <= one_second * 6 + 4096);
    }

    /// Past the budget the oldest steps go; the newest always stays.
    #[test]
    fn the_history_is_trimmed_to_its_budget_oldest_first() {
        let mut d = crate::state::Doc::new(1, "long".into(), None, noise(48_000 * 30, 2, 14));
        let whole = d.buf.frames() * 2 * 4;
        for k in 0..4 {
            let mut b = (*d.buf).clone();
            for c in &mut b.channels {
                for s in c.iter_mut() {
                    *s *= 0.9;
                }
            }
            d.set_buffer(&format!("Gain {k}"), b);
        }
        assert_eq!(d.history.undo_len(), 4);
        d.trim_history_to(whole * 2);
        assert_eq!(
            d.history.labels().collect::<Vec<_>>(),
            vec!["Gain 2", "Gain 3"]
        );
        d.trim_history_to(0);
        assert_eq!(d.history.labels().collect::<Vec<_>>(), vec!["Gain 3"]);
        assert!(d.undo());
        assert!(!d.undo());
    }

    #[test]
    fn the_same_audio_keeps_nothing() {
        let a = Arc::new(noise(LONG, 2, 12));
        let b = Before::of(&a, &a);
        assert!(matches!(b, Before::Same) && b.bytes() == 0);
        let (back, _) = b.restore(&a);
        assert!(Arc::ptr_eq(&back, &a));
    }
}
