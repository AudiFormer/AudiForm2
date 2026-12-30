// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! What edits on a long file cost: how long the window waits, how long
//! until the edit is in, and the memory it takes on the way. Run with
//! `cargo test --release edit_bench -- --ignored --nocapture`;
//! `AF2_EDIT_MIN` sets the file's minutes (4 channels, 48 kHz).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use af2_core::AudioBuffer;
use af2_dsp::Effect;

use crate::state::{Mode, State};

fn sound(minutes: f64) -> AudioBuffer {
    let n = (minutes * 60.0 * 48_000.0) as usize;
    let mut x = 77u32;
    AudioBuffer {
        rate: 48_000,
        channels: (0..4)
            .map(|k| {
                (0..n)
                    .map(|i| {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        let t = ((i / 48 % 100) as f32 / 100.0 - 0.5) * 0.4 / (k + 1) as f32;
                        t + (x as f32 / u32::MAX as f32 - 0.5) * 0.02
                    })
                    .collect()
            })
            .collect(),
    }
}

fn print_of(b: &AudioBuffer) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut v = vec![0.0f32; 4096];
    for c in &b.channels {
        for at in (0..c.frames()).step_by(4096) {
            let n = 4096.min(c.frames() - at);
            c.read(at, &mut v[..n]);
            for s in &v[..n] {
                h = (h ^ u64::from(s.to_bits())).wrapping_mul(0x100_0000_01b3);
            }
        }
    }
    h
}

fn measure(st: &mut State, what: &str, f: impl FnOnce(&mut State)) {
    let base = crate::memstat::private_mb();
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let peak = std::thread::spawn(move || {
        let mut m = 0.0f64;
        while !s2.load(Ordering::Relaxed) {
            m = m.max(crate::memstat::private_mb());
            std::thread::sleep(Duration::from_millis(2));
        }
        m
    });
    let t = Instant::now();
    f(st);
    let held = t.elapsed();
    settle(st);
    let done = t.elapsed();
    stop.store(true, Ordering::Relaxed);
    let peak = peak.join().unwrap();
    let after = crate::memstat::private_mb();
    eprintln!(
        "{what:<26} window held {:8.0} ms  done {:8.0} ms  peak +{:6.0} MB  kept +{:6.0} MB  {:016x}",
        held.as_secs_f64() * 1e3,
        done.as_secs_f64() * 1e3,
        peak - base,
        after - base,
        print_of(&st.doc().unwrap().buf),
    );
}

fn settle(st: &mut State) {
    crate::edit_job::settle(st);
}

#[test]
#[ignore]
fn edit_bench() {
    crate::fx::register();
    let min: f64 = std::env::var("AF2_EDIT_MIN").ok().and_then(|v| v.parse().ok()).unwrap_or(5.0);
    let only = std::env::var("AF2_EDIT_ONLY").unwrap_or_default();
    let src = sound(min);
    eprintln!("{min} min of 4 channels: {} MB of samples", src.frames() * 16 >> 20);
    let ops: Vec<(&str, Box<dyn Fn(&mut State)>)> = vec![
        ("Delete a second", Box::new(|st| st.edit_delete("Delete"))),
        ("Silence a second", Box::new(|st| st.apply_effect(Effect::Silence))),
        ("Amplify all", Box::new(|st| { st.select_all(); st.apply_effect(Effect::Amplify) })),
        ("Compressor all", Box::new(|st| { st.select_all(); st.apply_effect(Effect::Compressor) })),
        ("Speed all", Box::new(|st| { st.select_all(); st.apply_effect(Effect::Speed) })),
        ("Rack of two", Box::new(|st| {
            st.select_all();
            let mut s = crate::rack::new_slot("af.gain");
            s.values = crate::fx::defaults("af.gain");
            s.values[0] = -6.0;
            st.file_chain = vec![s.clone(), s];
            crate::rack::apply_file_rack(st)
        })),
        ("Noise Reduction all", Box::new(|st| { st.select_all(); st.apply_effect(Effect::NoiseReduction) })),
    ];
    for (name, op) in ops {
        if !only.is_empty() && !name.contains(&only) {
            continue;
        }
        let mut st = State::new();
        let mut b = src.clone();
        // As a recording or an opened file comes: packed where it pays.
        b.pack();
        let id = st.add_doc("long".into(), None, b);
        st.current = Some(id);
        st.mode = Mode::Waveform;
        st.doc_mut().unwrap().sel = Some((30.0, 31.0));
        st.effect_values.insert(Effect::Speed, vec![2.0]);
        st.effect_values.insert(Effect::Amplify, vec![-6.0]);
        measure(&mut st, name, &*op);
    }
}
