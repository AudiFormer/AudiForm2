// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Property and fuzz tests over the offline side of the DSP: every
//! built-in effect from [`Effect::all`] applied to a whole buffer (as
//! the Effects menu does), time stretch and pitch, resampling, noise
//! reduction, repair and loudness. Edge cases: empty and one-frame
//! buffers, silence, DC, an impulse, full scale, noise beyond full scale
//! and denormal-level noise; mono to 7.1; 22.05 to 192 kHz; every control
//! at its ends and at random. Nothing may panic, give a NaN or infinity,
//! or come out absurdly loud. Every random choice comes from a fixed seed.

use af2_core::AudioBuffer;
use af2_dsp::Effect;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn bi(&mut self) -> f32 {
        (self.unit() * 2.0 - 1.0) as f32
    }
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Silence,
    Dc,
    Impulse,
    Square,
    HotNoise,
    Denormal,
    Burst,
}

const INPUTS: [Input; 7] = [
    Input::Silence,
    Input::Dc,
    Input::Impulse,
    Input::Square,
    Input::HotNoise,
    Input::Denormal,
    Input::Burst,
];

fn buffer(input: Input, rate: u32, channels: usize, frames: usize, rng: &mut Rng) -> AudioBuffer {
    let period = (rate as usize / 220).max(2);
    let channels = (0..channels)
        .map(|_| {
            (0..frames)
                .map(|f| match input {
                    Input::Silence => 0.0,
                    Input::Dc => -0.6,
                    Input::Impulse => (f == 0) as u8 as f32,
                    Input::Square => {
                        if f % period < period / 2 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    Input::HotNoise => 2.0 * rng.bi(),
                    Input::Denormal => 1e-38 * rng.bi(),
                    Input::Burst => {
                        if f < frames / 8 {
                            rng.bi()
                        } else {
                            0.0
                        }
                    }
                })
                .collect()
        })
        .collect();
    AudioBuffer { rate, channels }
}

fn peak(b: &AudioBuffer) -> f32 {
    b.channels
        .iter()
        .flatten()
        .fold(0.0f32, |m, v| m.max(v.abs()))
}

fn bad(b: &AudioBuffer, ceil: f32) -> Option<(usize, usize, f32)> {
    for (c, ch) in b.channels.iter().enumerate() {
        if let Some(i) = ch.iter().position(|v| !v.is_finite() || v.abs() > ceil) {
            return Some((c, i, ch[i]));
        }
    }
    None
}

/// The loudest an effect may make anything: 24 dB over the input's peak
/// (at least full scale), more only for Amplify set to boost; Normalize
/// and Match Loudness aim at or under full scale.
fn ceiling(e: Effect, vals: &[f32], input_peak: f32) -> f32 {
    let base = 16.0 * input_peak.max(1.0);
    match e {
        Effect::Amplify => base * 10f32.powf(vals[0].max(0.0) / 20.0),
        Effect::Normalize | Effect::MatchLoudness => 1.01,
        Effect::Compressor => base * 10f32.powf(vals[5].max(0.0) / 20.0),
        Effect::Limiter => base * 10f32.powf(vals[1].max(0.0) / 20.0),
        Effect::ParametricEq => base * 10f32.powf(18.0 * 3.0 / 20.0),
        _ => base,
    }
}

#[test]
fn every_effect_applied_offline_stays_finite_bounded_and_keeps_its_length() {
    let mut problems = Vec::new();
    let mut rng = Rng::new(42);
    for e in Effect::all() {
        let specs = e.params();
        let mut sets: Vec<Vec<f32>> = vec![
            e.defaults(),
            specs.iter().map(|p| p.min).collect(),
            specs.iter().map(|p| p.max).collect(),
        ];
        for _ in 0..2 {
            sets.push(
                specs
                    .iter()
                    .map(|p| p.min + (p.max - p.min) * rng.unit() as f32)
                    .collect(),
            );
        }
        let mut k = 0usize;
        for &rate in &[22_050u32, 44_100, 48_000, 64_000, 96_000, 192_000] {
            for (si, vals) in sets.iter().enumerate() {
                for &input in &INPUTS {
                    k += 1;
                    let channels = [1usize, 2, 6, 8][k % 4];
                    let frames = [0usize, 1, 2, 333, rate as usize / 10][k % 5];
                    let b = buffer(input, rate, channels, frames, &mut rng);
                    let out = std::panic::catch_unwind(|| e.process(&b, vals));
                    let Ok(out) = out else {
                        problems.push(format!(
                            "{} set {si} {rate} Hz {channels} ch {frames} frames {input:?}: PANIC",
                            e.id()
                        ));
                        continue;
                    };
                    let ceil = ceiling(e, vals, peak(&b));
                    if let Some((c, i, v)) = bad(&out, ceil) {
                        problems.push(format!(
                            "{} set {si} {vals:?} {rate} Hz {channels} ch {frames} frames {input:?}: ch {c} sample {i} = {v}",
                            e.id()
                        ));
                    }
                    if out.num_channels() != channels {
                        problems.push(format!(
                            "{}: {channels} channels in, {} out",
                            e.id(),
                            out.num_channels()
                        ));
                    }
                    if e != Effect::Speed && out.frames() != frames {
                        problems.push(format!(
                            "{}: {frames} frames in, {} out",
                            e.id(),
                            out.frames()
                        ));
                    }
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} problems\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn stretch_and_pitch_take_any_input_and_setting() {
    use af2_dsp::stretch::{render, Kind, Params};
    let mut rng = Rng::new(7);
    let mut problems = Vec::new();
    for kind in [Kind::Monophonic, Kind::Polyphonic, Kind::Varispeed] {
        for &rate in &[22_050u32, 48_000, 192_000] {
            for (ratio, pitch) in [
                (1.0, 0.0),
                (0.05, 24.0),
                (20.0, -24.0),
                (0.5, 7.0),
                (2.0, -12.0),
                (1.0, 0.01),
            ] {
                for &input in &INPUTS {
                    for frames in [0usize, 1, 100, rate as usize / 5] {
                        let b = buffer(input, rate, 2, frames, &mut rng);
                        let src: Vec<&[f32]> = b.channels.iter().map(|c| c.as_slice()).collect();
                        let p = Params {
                            ratio,
                            pitch,
                            kind,
                            window_ms: [5.0, 40.0, 200.0][(frames + rate as usize) % 3],
                            transients: 50.0,
                            preserve_formants: frames % 2 == 0,
                            high_precision: frames % 3 == 0,
                        };
                        let out_len = ((frames as f64) * ratio).ceil() as usize;
                        let r = std::panic::catch_unwind(|| {
                            render(&src, rate, &p, 0.0, out_len, &|| false)
                        });
                        match r {
                            Err(_) => problems.push(format!(
                                "{kind:?} {rate} {ratio} {pitch} {input:?} {frames}: PANIC"
                            )),
                            Ok(None) => problems.push(format!("{kind:?}: cancelled unasked")),
                            Ok(Some(out)) => {
                                let ceil = 16.0 * peak(&b).max(1.0);
                                for c in &out {
                                    if c.len() != out_len {
                                        problems.push(format!(
                                            "{kind:?} {ratio}: {} frames, wanted {out_len}",
                                            c.len()
                                        ));
                                    }
                                    if let Some(v) =
                                        c.iter().find(|v| !v.is_finite() || v.abs() > ceil)
                                    {
                                        problems.push(format!("{kind:?} {rate} {ratio} {pitch} {input:?} {frames}: {v}"));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} problems\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn resampling_remixing_and_loudness_take_any_input() {
    let mut rng = Rng::new(9);
    for &rate in &[22_050u32, 44_100, 48_000, 64_000, 96_000, 192_000] {
        for &input in &INPUTS {
            for frames in [0usize, 1, 2, 1000] {
                for channels in [1usize, 2, 6, 8] {
                    let b = buffer(input, rate, channels, frames, &mut rng);
                    for to in [8_000u32, 22_050, 44_100, 48_000, 192_000] {
                        let r = af2_dsp::resample::resample(&b, to);
                        assert_eq!(r.num_channels(), channels);
                        let lim = 4.0 * peak(&b).max(1.0);
                        assert!(
                            r.channels
                                .iter()
                                .flatten()
                                .all(|v| v.is_finite() && v.abs() <= lim),
                            "resample {rate}->{to} {input:?} {frames}"
                        );
                    }
                    for n in [1usize, 2, 6, 8] {
                        let m = af2_dsp::resample::remix(&b, n);
                        assert_eq!(m.num_channels(), n);
                        assert!(m.channels.iter().flatten().all(|v| v.is_finite()));
                    }
                    let stats = af2_dsp::loudness::analyze(&b);
                    let _ = format!("{stats:?}");
                    if let Some(l) = af2_dsp::loudness::integrated_loudness(&b) {
                        assert!(l.is_finite() && l < 20.0, "{input:?}: {l} LUFS");
                    }
                }
            }
        }
        // Live loudness: fed any blocks, its readings are finite or None.
        let mut live = af2_dsp::loudness::LiveLoudness::new(rate);
        for &input in &INPUTS {
            let b = buffer(input, rate, 2, rate as usize / 2, &mut rng);
            let frames: Vec<[f32; 2]> = (0..b.frames())
                .map(|i| [b.channels[0][i], b.channels[1][i]])
                .collect();
            for blk in frames.chunks(1 + (rate as usize / 37)) {
                live.feed(blk);
            }
            for v in [
                live.momentary(),
                live.short_term(),
                live.integrated(),
                live.range(),
            ]
            .into_iter()
            .flatten()
            {
                assert!(v.is_finite(), "{input:?}: {v}");
            }
            assert!(!live.true_peak_db().is_nan());
        }
    }
}

#[test]
fn noise_reduction_and_repair_take_any_input() {
    let mut rng = Rng::new(11);
    for &rate in &[22_050u32, 48_000, 192_000] {
        for &input in &INPUTS {
            for frames in [0usize, 1, 7, 4096, rate as usize / 4] {
                let b = buffer(input, rate, 1, frames, &mut rng);
                let x = &b.channels[0];
                let lim = 4.0 * peak(&b).max(1.0);
                for (red, sens) in [(0.0, 1.0), (40.0, 4.0), (12.0, 1.6)] {
                    let mut y = x.clone();
                    let print = af2_dsp::noise::estimate(&y, rate);
                    af2_dsp::noise::reduce(&mut y, rate, &print, &af2_dsp::noise::settings(red, sens), &Default::default());
                    assert!(
                        y.iter().all(|v| v.is_finite() && v.abs() <= lim),
                        "reduce {input:?} {frames}"
                    );
                    let mut z = x.clone();
                    let learned = af2_dsp::noise::learn(&z, rate);
                    af2_dsp::noise::reduce(&mut z, rate, &learned, &af2_dsp::noise::settings(red, sens), &Default::default());
                    assert!(z.iter().all(|v| v.is_finite()));
                }
                for sens in [0.0f32, 50.0, 100.0] {
                    let mut y = x.clone();
                    for s in af2_dsp::repair::find_clicks(&y, rate, sens, 5.0) {
                        assert!(s.end() <= y.len());
                        af2_dsp::repair::fill(&mut y, s);
                    }
                    for s in af2_dsp::repair::find_clipped(&x.clone(), rate, -0.1, 20.0) {
                        assert!(s.end() <= y.len());
                        af2_dsp::repair::fill(&mut y, s);
                    }
                    assert!(
                        y.iter().all(|v| v.is_finite() && v.abs() <= lim),
                        "repair {input:?} {frames} {sens}"
                    );
                }
            }
        }
    }
}
