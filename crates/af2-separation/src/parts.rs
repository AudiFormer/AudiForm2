// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! How many parts a vocal-parts splitter hands back.
//!
//! Such a model (`parts_splitter` in its catalog entry) puts the parts it
//! hears into its top outputs in pitch order, highest first, and leaves
//! the rest near-silent. [`arrange`] drops the silent ones and, when the
//! user asked for fewer parts than it heard, adds neighbours together,
//! the pair closest in pitch first, until that many are left. Adding is
//! right because the model's outputs add up to its input.

use af2_core::AudioBuffer;

/// A part this far under the loudest one (in energy) counts as silent.
pub const SILENT_DB: f32 = 40.0;

/// The parts choices offered: `None` is Auto (every part heard).
pub const CHOICES: [Option<usize>; 5] = [None, Some(2), Some(3), Some(4), Some(5)];

/// The results to write, renamed "Part 1 (highest)" … "Part N (lowest)",
/// and notes on what was done. `want` None keeps every part heard.
pub fn arrange(
    stems: Vec<AudioBuffer>,
    want: Option<usize>,
) -> (Vec<String>, Vec<AudioBuffer>, Vec<String>) {
    let mut notes = Vec::new();
    let energy: Vec<f64> = stems.iter().map(energy).collect();
    let loudest = energy.iter().cloned().fold(0.0, f64::max);
    let floor = loudest * 10f64.powf(-(SILENT_DB as f64) / 10.0);
    // (stem, median pitch in semitones, original part numbers)
    let mut parts: Vec<(AudioBuffer, Option<f32>, Vec<usize>)> = stems
        .into_iter()
        .zip(&energy)
        .enumerate()
        .filter(|(_, (_, &e))| loudest > 0.0 && e > floor)
        .map(|(k, (b, _))| {
            let f0 = median_pitch(&b);
            (b, f0, vec![k + 1])
        })
        .collect();
    if parts.is_empty() {
        notes.push("Every part came out silent.".to_string());
        return (Vec::new(), Vec::new(), notes);
    }
    if let Some(n) = want {
        if parts.len() < n {
            notes.push(format!(
                "Only {} parts were heard, so there are {} instead of {n}.",
                parts.len(),
                parts.len()
            ));
        }
        while parts.len() > n.max(1) {
            // The neighbours closest in pitch (unknown pitch counts as an
            // octave apart; ties go to the lower pair).
            let gap = |a: &Option<f32>, b: &Option<f32>| match (a, b) {
                (Some(a), Some(b)) => (a - b).abs(),
                _ => 12.0,
            };
            let k = (0..parts.len() - 1)
                .min_by(|&i, &j| {
                    gap(&parts[i].1, &parts[i + 1].1)
                        .partial_cmp(&gap(&parts[j].1, &parts[j + 1].1))
                        .unwrap()
                        .then(j.cmp(&i))
                })
                .unwrap();
            let (low, f_low, from_low) = parts.remove(k + 1);
            let (high, f_high, from_high) = &mut parts[k];
            add_into(high, &low);
            *f_high = match (*f_high, f_low) {
                (Some(a), Some(b)) => Some((a + b) / 2.0),
                (a, b) => a.or(b),
            };
            from_high.extend(from_low);
        }
        for (_, _, from) in &parts {
            if from.len() > 1 {
                let list: Vec<String> = from.iter().map(|k| k.to_string()).collect();
                notes.push(format!("Model parts {} were added together.", list.join(" + ")));
            }
        }
    }
    let n = parts.len();
    let names = (1..=n).map(|k| part_name(k, n)).collect();
    let bufs = parts.into_iter().map(|(b, _, _)| b).collect();
    (names, bufs, notes)
}

/// "Part 1 (highest)", "Part 2", …, "Part N (lowest)".
pub fn part_name(k: usize, n: usize) -> String {
    if n > 1 && k == 1 {
        "Part 1 (highest)".into()
    } else if n > 1 && k == n {
        format!("Part {k} (lowest)")
    } else {
        format!("Part {k}")
    }
}

fn energy(b: &AudioBuffer) -> f64 {
    b.channels
        .iter()
        .flat_map(|c| c.iter())
        .map(|&s| (s as f64) * (s as f64))
        .sum()
}

fn add_into(to: &mut AudioBuffer, from: &AudioBuffer) {
    for (a, b) in to.channels.iter_mut().zip(&from.channels) {
        for (x, y) in a.iter_mut().zip(b) {
            *x += *y;
        }
    }
}

/// The part's typical pitch, as a MIDI note number: the median of the
/// pitches found in its louder moments, or None when it has no clear
/// pitch. Rough on purpose; it only orders the merges.
pub fn median_pitch(b: &AudioBuffer) -> Option<f32> {
    // Mono, brought down to about 11 kHz by averaging (pitches up to
    // ~1.1 kHz need no more).
    let step = (b.rate / 11_025).max(1) as usize;
    let rate = b.rate as f32 / step as f32;
    let len = b.channels.first()?.len() / step;
    let nch = b.channels.len().max(1) as f32;
    let mono: Vec<f32> = (0..len)
        .map(|i| {
            let mut s = 0.0;
            for c in &b.channels {
                s += c[i * step..(i + 1) * step].iter().sum::<f32>();
            }
            s / (step as f32 * nch)
        })
        .collect();
    const FRAME: usize = 1024;
    let min_lag = (rate / 1100.0) as usize;
    let max_lag = ((rate / 65.0) as usize).min(FRAME / 2);
    let frames: Vec<&[f32]> = mono.chunks_exact(FRAME).collect();
    if frames.is_empty() || min_lag < 2 {
        return None;
    }
    let power: Vec<f32> = frames.iter().map(|f| f.iter().map(|x| x * x).sum()).collect();
    let top = power.iter().cloned().fold(0.0, f32::max);
    if top <= 0.0 {
        return None;
    }
    // The loudest moments, at most 400 of them, spread over the file.
    let mut loud: Vec<usize> = (0..frames.len()).filter(|&k| power[k] > top * 1e-3).collect();
    if loud.len() > 400 {
        let every = loud.len() as f32 / 400.0;
        loud = (0..400).map(|i| loud[(i as f32 * every) as usize]).collect();
    }
    let mut found: Vec<f32> = Vec::new();
    let mut d = vec![0.0f32; max_lag + 1];
    for k in loud {
        let f = frames[k];
        let w = FRAME - max_lag;
        // YIN: difference function, cumulative-mean normalised.
        for (lag, dl) in d.iter_mut().enumerate().skip(1) {
            *dl = (0..w).map(|i| (f[i] - f[i + lag]).powi(2)).sum();
        }
        let mut sum = 0.0;
        let mut best = None;
        for lag in 1..=max_lag {
            sum += d[lag];
            let v = if sum > 0.0 { d[lag] * lag as f32 / sum } else { 1.0 };
            if lag >= min_lag && v < 0.15 {
                // Walk down to the dip's bottom.
                let mut l = lag;
                while l < max_lag && d[l + 1] < d[l] {
                    l += 1;
                }
                best = Some(l);
                break;
            }
        }
        if let Some(l) = best {
            let hz = rate / l as f32;
            found.push(69.0 + 12.0 * (hz / 440.0).log2());
        }
    }
    if found.len() < 3 {
        return None;
    }
    found.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some(found[found.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(midi: f32, amp: f32) -> AudioBuffer {
        let rate = 44_100;
        let hz = 440.0 * 2f32.powf((midi - 69.0) / 12.0);
        let ch: Vec<f32> = (0..rate * 2)
            .map(|i| {
                let t = i as f32 / rate as f32;
                // A few harmonics, like a voice.
                amp * ((2.0 * std::f32::consts::PI * hz * t).sin()
                    + 0.5 * (4.0 * std::f32::consts::PI * hz * t).sin()
                    + 0.25 * (6.0 * std::f32::consts::PI * hz * t).sin())
            })
            .collect();
        AudioBuffer { rate: rate as u32, channels: vec![af2_core::Chan::from(ch.clone()), af2_core::Chan::from(ch)] }
    }

    #[test]
    fn finds_the_pitch() {
        for midi in [43.0, 55.0, 64.0, 76.0] {
            let got = median_pitch(&tone(midi, 0.3)).unwrap();
            assert!((got - midi).abs() < 0.5, "{midi}: {got}");
        }
        let silent = AudioBuffer { rate: 44_100, channels: vec![af2_core::Chan::from(vec![0.0; 44_100]); 2] };
        assert_eq!(median_pitch(&silent), None);
    }

    #[test]
    fn auto_drops_silent_parts() {
        let stems = vec![tone(72.0, 0.3), tone(64.0, 0.3), tone(55.0, 0.3), tone(40.0, 0.001), tone(36.0, 0.0)];
        let (names, bufs, notes) = arrange(stems, None);
        assert_eq!(names, ["Part 1 (highest)", "Part 2", "Part 3 (lowest)"]);
        assert_eq!(bufs.len(), 3);
        assert!(notes.is_empty());
    }

    #[test]
    fn merges_the_closest_neighbours() {
        // 72, 69, 60, 48: 72 and 69 are closest, then (70.5, 60) vs (60, 48).
        let stems = vec![tone(72.0, 0.3), tone(69.0, 0.3), tone(60.0, 0.3), tone(48.0, 0.3), tone(30.0, 0.0)];
        let first = stems[0].channels[0][100] + stems[1].channels[0][100];
        let (names, bufs, notes) = arrange(stems.clone(), Some(3));
        assert_eq!(names, ["Part 1 (highest)", "Part 2", "Part 3 (lowest)"]);
        assert!((bufs[0].channels[0][100] - first).abs() < 1e-6, "summed in the waveform");
        assert_eq!(notes, ["Model parts 1 + 2 were added together."]);
        let (names, _, notes) = arrange(stems, Some(2));
        assert_eq!(names.len(), 2);
        assert_eq!(notes, ["Model parts 1 + 2 + 3 were added together."]);
    }

    #[test]
    fn asking_for_more_than_heard_keeps_what_is_there() {
        let stems = vec![tone(70.0, 0.3), tone(58.0, 0.3), tone(40.0, 0.0)];
        let (names, _, notes) = arrange(stems, Some(4));
        assert_eq!(names.len(), 2);
        assert_eq!(notes.len(), 1);
    }
}
