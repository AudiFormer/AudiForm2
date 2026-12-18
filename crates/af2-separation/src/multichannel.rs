// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Separating files with more than two channels, and files with some
//! channels switched off, with the stereo models.
//!
//! The channels to process are put into passes by their speaker roles:
//! the speaker pairs (L+R, Ls+Rs, Lb+Rb, Lc+Rc and the height pairs) go
//! through the model as stereo, and the single speakers (C, LFE, the
//! centre back and top centres) each go through on their own, copied to
//! both sides and folded back to one channel afterwards. A pair with one
//! side switched off is a single-speaker pass of the other side. Each
//! stem's passes are then put back into one file with the source's
//! channels: the processed channels carry their part of the stem, the
//! channels not processed are silent. A pass whose input is silent (an
//! empty LFE, say) is not run; its channels stay silent.

use af2_core::AudioBuffer;

/// One pass through the stereo model: one or two of the source's
/// channels (by index).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub channels: Vec<usize>,
    /// "L+R", "C", "LFE", "Ls+Rs" ...
    pub label: String,
}

/// The speaker pairs, by WAVE speaker-mask bit: front, back, front of
/// centre, side, top front, top back.
const PAIRS: [(u32, u32); 6] = [(0, 1), (4, 5), (6, 7), (9, 10), (12, 14), (15, 17)];

fn partner(bit: u32) -> Option<u32> {
    PAIRS.iter().find_map(|&(a, b)| {
        if a == bit {
            Some(b)
        } else if b == bit {
            Some(a)
        } else {
            None
        }
    })
}

fn speaker_name(bit: u32, sides: bool) -> &'static str {
    match bit {
        0 => "L",
        1 => "R",
        2 => "C",
        3 => "LFE",
        4 if sides => "Lb",
        4 => "Ls",
        5 if sides => "Rb",
        5 => "Rs",
        6 => "Lc",
        7 => "Rc",
        8 => "Cb",
        9 => "Ls",
        10 => "Rs",
        11 => "Tc",
        12 => "Ltf",
        13 => "Tfc",
        14 => "Rtf",
        15 => "Ltb",
        16 => "Tbc",
        _ => "Rtb",
    }
}

/// The passes for an `n`-channel source with WAVE speaker mask `mask`
/// (None, or one that does not name every channel: the usual one for the
/// channel count) when only the channels with `enabled[k]` set are
/// processed (a channel past the end of `enabled` counts as on). In the
/// order of their first channel.
pub fn channel_groups(n: usize, mask: Option<u32>, enabled: &[bool]) -> Vec<Group> {
    let on = |k: usize| enabled.get(k).copied().unwrap_or(true);
    let mono = |k: usize, label: String| Group {
        channels: vec![k],
        label,
    };
    match n {
        0 => return Vec::new(),
        1 => return if on(0) { vec![mono(0, "M".into())] } else { Vec::new() },
        _ => {}
    }
    let mask = if n == 2 {
        Some(0x3)
    } else {
        mask.filter(|m| m.count_ones() as usize == n)
            .or_else(|| {
                let d = af2_io::export::wav::default_channel_mask(n as u16);
                (d.count_ones() as usize == n).then_some(d)
            })
    };
    let Some(mask) = mask else {
        // No known layout: neighbouring channels in pairs.
        let mut out = Vec::new();
        let mut k = 0;
        while k < n {
            let pair = k + 1 < n && on(k) && on(k + 1);
            if pair {
                out.push(Group {
                    channels: vec![k, k + 1],
                    label: format!("{}+{}", k + 1, k + 2),
                });
                k += 2;
                continue;
            }
            if on(k) {
                out.push(mono(k, format!("{}", k + 1)));
            }
            k += 1;
        }
        return out;
    };
    let sides = mask & 0x600 != 0;
    let bits: Vec<u32> = (0..32).filter(|b| mask & (1 << b) != 0).collect();
    let index_of = |bit: u32| bits.iter().position(|&b| b == bit);
    let mut used = vec![false; n];
    let mut out = Vec::new();
    for k in 0..n {
        if used[k] || !on(k) {
            continue;
        }
        used[k] = true;
        let bit = bits[k];
        let mate = partner(bit)
            .and_then(index_of)
            .filter(|&j| !used[j] && on(j));
        match mate {
            Some(j) => {
                used[j] = true;
                out.push(Group {
                    channels: vec![k, j],
                    label: format!(
                        "{}+{}",
                        speaker_name(bit, sides),
                        speaker_name(bits[j], sides)
                    ),
                });
            }
            None => out.push(mono(k, speaker_name(bit, sides).into())),
        }
    }
    out
}

/// The stereo input of a pass: its two channels, or its one channel on
/// both sides.
pub fn group_input(source: &AudioBuffer, g: &Group) -> AudioBuffer {
    let a = &source.channels[g.channels[0]];
    let b = g.channels.get(1).map_or(a, |&k| &source.channels[k]);
    AudioBuffer {
        rate: source.rate,
        channels: vec![a.clone(), b.clone()],
    }
}

/// What [`separate_grouped`] made.
#[derive(Debug, Clone)]
pub struct Grouped {
    /// One buffer per stem, shaped like the source.
    pub stems: Vec<AudioBuffer>,
    /// The passes not run because their input was silent.
    pub skipped: Vec<String>,
}

/// Separates `source` pass by pass and puts each stem back together.
/// `pass(k, input)` separates the stereo `input` of pass `k` (at the
/// source's rate) into `stems` buffers at the source's rate; a stem with
/// one channel counts for both sides. The stems come back with the
/// source's channels, rate and length; channels in no pass are silent.
pub fn separate_grouped(
    source: &AudioBuffer,
    groups: &[Group],
    stems: usize,
    mut pass: impl FnMut(usize, &AudioBuffer) -> Result<Vec<AudioBuffer>, String>,
) -> Result<Grouped, String> {
    let frames = source.frames();
    let n = source.num_channels();
    let mut out: Vec<AudioBuffer> = (0..stems)
        .map(|_| AudioBuffer::new(source.rate, n, frames))
        .collect();
    let mut skipped = Vec::new();
    for (k, g) in groups.iter().enumerate() {
        let silent = g
            .channels
            .iter()
            .all(|&c| source.channels[c].iter().all(|s| s.abs() < 1e-9));
        if silent {
            skipped.push(g.label.clone());
            continue;
        }
        let input = group_input(source, g);
        let res = pass(k, &input)?;
        if res.len() != stems {
            return Err(format!(
                "The separation of {} gave {} stems instead of {stems}.",
                g.label,
                res.len()
            ));
        }
        for (dest, r) in out.iter_mut().zip(&res) {
            let side = |i: usize| &r.channels[i.min(r.num_channels() - 1)];
            let fit = |v: &[f32]| {
                let mut v = v.to_vec();
                v.resize(frames, 0.0);
                v
            };
            if g.channels.len() == 2 {
                dest.channels[g.channels[0]] = af2_core::Chan::from(fit(side(0)));
                dest.channels[g.channels[1]] = af2_core::Chan::from(fit(side(1)));
            } else {
                // Folded back: the two sides of the copied channel.
                let (l, rr) = (side(0), side(1));
                let folded: Vec<f32> = l.iter().zip(rr).map(|(a, b)| 0.5 * (a + b)).collect();
                dest.channels[g.channels[0]] = af2_core::Chan::from(fit(&folded));
            }
        }
    }
    Ok(Grouped {
        stems: out,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(g: &[Group]) -> Vec<(&str, Vec<usize>)> {
        g.iter().map(|g| (g.label.as_str(), g.channels.clone())).collect()
    }

    #[test]
    fn surround_groups_by_speaker_roles() {
        let all = [true; 6];
        // 5.1 with back surrounds (the usual mask) and with sides.
        for mask in [None, Some(0x3F), Some(0x60F)] {
            let g = channel_groups(6, mask, &all);
            let want = vec![
                ("L+R", vec![0, 1]),
                ("C", vec![2]),
                ("LFE", vec![3]),
                ("Ls+Rs", vec![4, 5]),
            ];
            assert_eq!(labels(&g), want, "{mask:?}");
        }
        // 7.1: back and side pairs.
        let g = channel_groups(8, None, &[true; 8]);
        assert_eq!(
            labels(&g),
            vec![
                ("L+R", vec![0, 1]),
                ("C", vec![2]),
                ("LFE", vec![3]),
                ("Lb+Rb", vec![4, 5]),
                ("Ls+Rs", vec![6, 7]),
            ]
        );
        // 7.1.4: the height pairs too.
        let g = channel_groups(12, None, &[true; 12]);
        assert_eq!(g.len(), 7);
        assert_eq!(labels(&g)[5], ("Ltf+Rtf", vec![8, 9]));
        assert_eq!(labels(&g)[6], ("Ltb+Rtb", vec![10, 11]));
        // A mask that does not fit the count: the usual one.
        assert_eq!(channel_groups(6, Some(0x3), &all).len(), 4);
    }

    #[test]
    fn only_enabled_channels_and_half_pairs_go_alone() {
        // 5.1 with R and LFE off: L alone, C alone, Ls+Rs.
        let on = [true, false, true, false, true, true];
        let g = channel_groups(6, None, &on);
        assert_eq!(
            labels(&g),
            vec![("L", vec![0]), ("C", vec![2]), ("Ls+Rs", vec![4, 5])]
        );
        // Stereo: both, or one side alone; mono.
        assert_eq!(labels(&channel_groups(2, None, &[true, true])), vec![("L+R", vec![0, 1])]);
        assert_eq!(labels(&channel_groups(2, None, &[false, true])), vec![("R", vec![1])]);
        assert_eq!(labels(&channel_groups(1, None, &[])), vec![("M", vec![0])]);
        // No layout for 9 channels: neighbours in pairs.
        let g = channel_groups(9, None, &[true; 9]);
        assert_eq!(g.len(), 5);
        assert_eq!(labels(&g)[4], ("9", vec![8]));
    }

    /// A stand-in model: stem 0 is the input times 0.25, stem 1 the input
    /// times 0.75; it notes the inputs it was given.
    fn fake(
        seen: &mut Vec<AudioBuffer>,
    ) -> impl FnMut(usize, &AudioBuffer) -> Result<Vec<AudioBuffer>, String> + '_ {
        move |_, input| {
            assert_eq!(input.num_channels(), 2, "the model always gets stereo");
            seen.push(input.clone());
            Ok([0.25f32, 0.75]
                .iter()
                .map(|g| AudioBuffer {
                    rate: input.rate,
                    channels: input
                        .channels
                        .iter()
                        .map(|c| c.iter().map(|s| s * g).collect())
                        .collect(),
                })
                .collect())
        }
    }

    fn surround() -> AudioBuffer {
        // Each channel a constant: channel k holds (k + 1) / 10.
        let mut b = AudioBuffer::new(48_000, 6, 100);
        for (k, c) in b.channels.iter_mut().enumerate() {
            c.fill((k + 1) as f32 / 10.0);
        }
        b
    }

    #[test]
    fn whole_surround_file_merges_back_into_surround_stems() {
        let src = surround();
        let groups = channel_groups(6, None, &[true; 6]);
        let mut seen = Vec::new();
        let r = separate_grouped(&src, &groups, 2, fake(&mut seen)).unwrap();
        assert_eq!(seen.len(), 4, "LR, C, LFE, LsRs");
        // The centre went in on both sides.
        assert_eq!(seen[1].channels[0], seen[1].channels[1]);
        assert_eq!(r.stems.len(), 2);
        for (s, gain) in r.stems.iter().zip([0.25f32, 0.75]) {
            assert_eq!(s.num_channels(), 6);
            assert_eq!(s.frames(), 100);
            assert_eq!(s.rate, 48_000);
            for k in 0..6 {
                let want = (k + 1) as f32 / 10.0 * gain;
                assert!((s.channels[k][50] - want).abs() < 1e-6, "ch {k}");
            }
        }
        // The stems add back up to the source.
        for k in 0..6 {
            let sum = r.stems[0].channels[k][7] + r.stems[1].channels[k][7];
            assert!((sum - src.channels[k][7]).abs() < 1e-6);
        }
        assert!(r.skipped.is_empty());
    }

    #[test]
    fn channels_switched_off_stay_silent_and_silent_passes_are_skipped() {
        let mut src = surround();
        src.channels[3].fill(0.0); // an empty LFE
        // R off.
        let on = [true, false, true, true, true, true];
        let groups = channel_groups(6, None, &on);
        let mut seen = Vec::new();
        let r = separate_grouped(&src, &groups, 2, fake(&mut seen)).unwrap();
        assert_eq!(r.skipped, vec!["LFE".to_string()]);
        assert_eq!(seen.len(), 3, "L, C, Ls+Rs");
        for s in &r.stems {
            assert!(s.channels[1].iter().all(|&x| x == 0.0), "R is off");
            assert!(s.channels[3].iter().all(|&x| x == 0.0), "LFE silent");
        }
        assert!((r.stems[0].channels[0][0] - 0.025).abs() < 1e-6, "L alone, folded back");
        assert!((r.stems[1].channels[5][0] - 0.45).abs() < 1e-6);
    }

    #[test]
    fn short_or_mono_results_are_fitted() {
        let src = surround();
        let groups = channel_groups(6, None, &[true; 6]);
        // A model that gives one channel, a few frames short.
        let r = separate_grouped(&src, &groups, 1, |_, input| {
            let mut c = input.channels[0].clone();
            c.truncate(90);
            Ok(vec![AudioBuffer {
                rate: input.rate,
                channels: vec![c],
            }])
        })
        .unwrap();
        let s = &r.stems[0];
        assert_eq!(s.frames(), 100);
        // The pair's one result channel counts for both sides.
        assert!((s.channels[1][10] - 0.1).abs() < 1e-6);
        assert_eq!(s.channels[1][95], 0.0);
        // A wrong stem count is an error.
        let e = separate_grouped(&src, &groups, 2, |_, i| Ok(vec![i.clone()]));
        assert!(e.is_err());
    }
}
