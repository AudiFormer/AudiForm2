// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Timing of the Audiform effects (run by hand, release).

#[test]
#[ignore]
fn bench_fx() {
    let rate = 48_000u32;
    let n = rate as usize * 30;
    let src: Vec<f32> = (0..n * 2)
        .map(|i| ((i as f32) * 0.013).sin() * 0.3)
        .collect();
    for (id, pairs) in [
        ("af.reverb", vec![("mix".to_string(), 0.2)]),
        ("af.opto_leveler", vec![]),
    ] {
        let p = af2_fx::params_from(id, &pairs).unwrap();
        let mut fx = af2_fx::build(id, rate, &p).unwrap();
        let mut b = src.clone();
        let t0 = std::time::Instant::now();
        for c in b.chunks_mut(512) {
            fx.process(c);
        }
        let took = t0.elapsed().as_secs_f64();
        eprintln!("{id}: {:.1} ms per 30 s stereo", took * 1000.0);
    }
}

/// Timing of every effect (both lists) at its defaults: 10 s of stereo
/// noise at 48 kHz in 512-frame blocks, best of three. Run by hand:
/// `cargo test --release -p af2-fx --test bench_fx -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_every_effect() {
    let rate = 48_000u32;
    let n = rate as usize * 10;
    let mut seed = 0x1234_5678u32;
    let src: Vec<f32> = (0..n * 2)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.5
        })
        .collect();
    let time = |run: &mut dyn FnMut(&mut [f32])| {
        let mut best = f64::MAX;
        for _ in 0..3 {
            let mut b = src.clone();
            let t0 = std::time::Instant::now();
            for c in b.chunks_mut(1024) {
                run(c);
            }
            best = best.min(t0.elapsed().as_secs_f64());
            std::hint::black_box(&b);
        }
        best * 1000.0
    };
    for info in af2_fx::registry() {
        let p = af2_fx::params_from(info.id, &[]).unwrap();
        let mut fx = af2_fx::build(info.id, rate, &p).unwrap();
        let ms = time(&mut |c| fx.process(c));
        eprintln!("{:<28} {ms:8.1} ms", info.id);
    }
    for e in af2_dsp::Effect::all() {
        let Some(mut fx) = af2_dsp::live::build(e, rate, &e.defaults()) else {
            continue;
        };
        let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        let ms = time(&mut |c| {
            let m = c.len() / 2;
            for i in 0..m {
                l[i] = c[2 * i];
                r[i] = c[2 * i + 1];
            }
            fx.process(&mut l[..m], &mut r[..m]);
            for i in 0..m {
                c[2 * i] = l[i];
                c[2 * i + 1] = r[i];
            }
        });
        eprintln!("{:<28} {ms:8.1} ms", e.id());
    }
}
