// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Fingerprints of the audio after every edit, on files of one, two, four
//! and six channels: run before and after a change to how edits work, and
//! compare. `cargo test --release edit_prints -- --ignored --nocapture`.

use std::fmt::Write as _;

use af2_core::AudioBuffer;
use af2_dsp::Effect;

use crate::state::{Mode, State};

fn sound(ch: usize, n: usize) -> AudioBuffer {
    let mut x = 99u32;
    AudioBuffer {
        rate: 48_000,
        channels: (0..ch)
            .map(|k| {
                (0..n)
                    .map(|i| {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        let loud = if i / 9_000 % 4 == 3 { 0.004 } else { 0.7 };
                        let t = (i as f32 * 0.03 * (k + 1) as f32).sin() * loud;
                        // 24-bit values, so the file packs.
                        ((t + (x as f32 / u32::MAX as f32 - 0.5) * 0.02) * 8_388_608.0).round()
                            / 8_388_608.0
                    })
                    .collect()
            })
            .collect(),
    }
}

fn print_of(st: &State) -> String {
    let b = &st.doc().unwrap().buf;
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for c in &b.channels {
        for i in 0..c.frames() {
            h = (h ^ u64::from(c.at(i).unwrap().to_bits())).wrapping_mul(0x100_0000_01b3);
        }
    }
    let lufs = af2_dsp::loudness::integrated_loudness(b).map_or(0, f64::to_bits);
    format!("{}x{} {h:016x} {lufs:016x} pk{:08x}", b.num_channels(), b.frames(), b.peak().to_bits())
}

fn open(ch: usize, n: usize) -> State {
    let mut b = sound(ch, n);
    b.pack();
    let mut st = State::new();
    let id = st.add_doc("t".into(), None, b);
    st.current = Some(id);
    st.mode = Mode::Waveform;
    st
}

#[test]
#[ignore]
fn edit_prints() {
    crate::fx::register();
    let effects = [
        Effect::Amplify, Effect::Normalize, Effect::MatchLoudness, Effect::GainEnvelope,
        Effect::FadeIn, Effect::FadeOut, Effect::Invert, Effect::Reverse, Effect::Silence,
        Effect::DcOffset, Effect::ParametricEq, Effect::HighPass, Effect::LowPass, Effect::Notch,
        Effect::HumRemover, Effect::Compressor, Effect::Limiter, Effect::NoiseGate,
        Effect::DeEsser, Effect::NoiseReduction, Effect::Echo, Effect::Reverb,
        Effect::StereoWidth, Effect::Speed,
    ];
    let mut out = String::new();
    let n = 60_123;
    for ch in [1usize, 2, 4, 6] {
        for how in ["all", "part", "one channel", "sounds"] {
            let mut ops: Vec<(String, Box<dyn Fn(&mut State)>)> = Vec::new();
            for e in effects {
                ops.push((format!("{e:?}"), Box::new(move |st| {
                    match e {
                        Effect::Speed => { st.effect_values.insert(e, vec![1.37]); }
                        Effect::MatchLoudness => { st.effect_values.insert(e, vec![-9.0, -1.0]); }
                        Effect::Amplify => { st.effect_values.insert(e, vec![-3.3]); }
                        _ => {}
                    }
                    st.apply_effect(e);
                })));
            }
            for (_, list) in crate::fx::catalog() {
                for (id, _) in list {
                    ops.push((format!("rack {id}"), Box::new(move |st| {
                        let mut s = crate::rack::new_slot(&id);
                        s.values = crate::fx::defaults(&id);
                        st.file_chain = vec![s];
                        st.file_rack.input_db = 1.5;
                        st.file_rack.output_db = -2.0;
                        st.file_rack.mix = 0.6;
                        crate::rack::apply_file_rack(st);
                    })));
                }
            }
            ops.push(("level".into(), Box::new(|st| { crate::level_hud::apply(st, 2.5); })));
            ops.push(("delete".into(), Box::new(|st| st.edit_delete("Delete"))));
            ops.push(("crop".into(), Box::new(|st| st.edit_crop())));
            ops.push(("cut, paste".into(), Box::new(|st| { st.edit_cut(); st.edit_paste() })));
            ops.push(("copy, paste".into(), Box::new(|st| { st.edit_copy(); st.edit_paste() })));
            ops.push(("copy, paste later".into(), Box::new(|st| {
                st.edit_copy();
                let d = st.doc_mut().unwrap();
                d.sel = None;
                d.cursor = 0.9;
                st.edit_paste()
            })));
            ops.push(("insert".into(), Box::new(|st| st.insert_buffer("Insert", AudioBuffer { rate: 44_100, ..sound(2, 5_000) }))));
            for (name, op) in ops {
                let mut st = open(ch, n);
                let d = st.doc_mut().unwrap();
                d.cursor = 0.4;
                match how {
                    "part" => d.sel = Some((0.4, 0.9)),
                    "one channel" => {
                        d.sel = Some((0.4, 0.9));
                        d.chans = d.chans.toggle(0);
                    }
                    "sounds" => {
                        use crate::spectral_select::{Region, SPoint};
                        d.sel = None;
                        d.spec_sel.regions.push(Region::Box {
                            a: SPoint { t: 0.4, u: crate::spectral_select::hz_to_u(200.0) },
                            b: SPoint { t: 0.7, u: crate::spectral_select::hz_to_u(3_000.0) },
                        });
                    }
                    _ => {}
                }
                op(&mut st);
                let _ = write!(out, "{ch} {how} {name}: {}", print_of(&st));
                let d = st.doc().unwrap();
                let _ = write!(out, " sel {:?} at {:?} undo {:?}", d.sel, d.cursor, d.history.undo_label());
                st.undo();
                let _ = write!(out, " | {}", print_of(&st));
                st.redo();
                let _ = writeln!(out, " | {}", print_of(&st));
            }
        }
    }
    // Pauses taken out, and turned down.
    for fix in [crate::diagnostics::PauseFix::Delete, crate::diagnostics::PauseFix::TurnDown] {
        let b = sound(2, 200_000);
        let set = crate::diagnostics::Settings { pause_fix: fix, ..Default::default() };
        let items: Vec<(f64, f64)> = (0..5).map(|k| (0.5625 + k as f64 * 0.75, 0.19)).collect();
        let o = crate::diagnostics::fix(&b, crate::diagnostics::Kind::Silence, &set, &items, 1);
        let mut st = State::new();
        let id = st.add_doc("t".into(), None, o.buf.unwrap());
        st.current = Some(id);
        let _ = writeln!(out, "pauses {fix:?}: {} {:?}", print_of(&st), o.removed);
    }
    std::fs::write(std::env::var("AF2_PRINTS").unwrap(), out).unwrap();
}
