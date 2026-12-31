// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

use super::*;

/// The best set by trying every one, for a few frames.
fn by_hand(s: &[f32], one: &[f32], from: usize) -> f32 {
    let n = one.len();
    let here = one[from].max(0.0);
    if from == n - 1 {
        return here;
    }
    let skip = by_hand(s, one, from + 1);
    let notes = (from + 1..n).map(|e| s[from * n + e] * (e - from) as f32 + by_hand(s, one, e));
    here + notes.fold(skip, f32::max)
}

fn noise(n: usize, seed: u64) -> Vec<f32> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 40) as f32 / (1u64 << 23) as f32 - 1.0
        })
        .collect()
}

#[test]
fn the_path_found_is_the_best_there_is() {
    for seed in 0..20 {
        let n = 9;
        let (s, one) = (noise(n * n, seed), noise(n, seed + 100));
        let p = best_path(&s, &one);
        for from in [0, 3] {
            let mut last = from;
            let total: f32 = follow(&p, from)
                .into_iter()
                .map(|(a, b)| {
                    assert!(a >= last && b >= a);
                    last = b;
                    if a == b { one[a] } else { s[a * n + b] * (b - a) as f32 }
                })
                .sum();
            assert!((total - by_hand(&s, &one, from)).abs() < 1e-5);
        }
    }
}

fn note(start: f64, end: f64, has_onset: bool, has_offset: bool) -> Note {
    Note { start, end, pitch: 60, velocity: 80, has_onset, has_offset }
}

#[test]
fn a_note_over_a_segment_s_edge_is_one_note() {
    let mut j = Joined::default();
    j.add(vec![note(1.0, 2.0, true, true), note(7.0, 8.0, true, false)]);
    // Goes on from before; then a new one; then one that never began.
    j.add(vec![note(7.5, 9.0, false, true), note(10.0, 11.0, true, true)]);
    j.add(vec![note(12.0, 13.0, false, true)]);
    let n = j.finish();
    let times: Vec<(f64, f64)> = n.iter().map(|n| (n.start, n.end)).collect();
    assert_eq!(times, [(1.0, 2.0), (7.0, 9.0), (10.0, 11.0)]);
}

#[test]
fn an_edge_s_place_is_smooth_through_the_middle() {
    let mut last = 0.0;
    for i in -400..=400 {
        let v = edge_mean(i as f32 / 100.0);
        assert!(v > last && v < 1.0, "{i}");
        assert!((v + edge_mean(-i as f32 / 100.0) - 1.0).abs() < 1e-6);
        last = v;
    }
    assert!((edge_mean(0.0) - 0.5).abs() < 1e-12);
}

/// A network of the right shape with made-up weights.
fn made_up() -> Tensors {
    let mut t = Tensors::new();
    let mut seed = 1;
    let mut put = |name: &str, shape: &[usize], scale: f32| {
        seed += 1;
        let data = noise(shape.iter().product(), seed).iter().map(|v| v * scale).collect();
        t.insert(name.to_string(), crate::pth::Arr { shape: shape.to_vec(), data });
    };
    let p = "framewiseFeatureExtractor";
    put(&format!("{p}.spectrogramExtractor.win"), &[WIN], 1.0);
    put(&format!("{p}.spectrogramExtractor.winGen.sigma"), &[WINS - 1], 1.0);
    put(&format!("{p}.spectrogramExtractor.winGen.center"), &[WINS - 1], 1.0);
    put(&format!("{p}.freq2mels"), &[WIN / 2 + 1, MELS], 0.001);
    let mut lin = |name: &str, n: usize, k: usize| {
        put(&format!("{name}.weight"), &[n, k], 1.7 / (k as f32).sqrt());
        put(&format!("{name}.bias"), &[n], 0.1);
    };
    for (n, h) in [("velocityPredictor", 128), ("refinedOFPredictor", 4)] {
        lin(&format!("{n}.0"), 512, 3 * DIM);
        lin(&format!("{n}.3"), h, 512);
    }
    lin("scorer.map.0", 2 * DIM + 1, DIM);
    for (n, d, c) in [("posEmbedBuilder", 64, 1), ("posEmbedBuilderAttnTF", DIM, 2), ("posEmbedBuilderAttnTE", DIM, 2)] {
        lin(&format!("backbone.{n}.proj"), d, c);
        lin(&format!("backbone.{n}.mlp.0"), 4 * d, d);
        lin(&format!("backbone.{n}.mlp.3"), d, 4 * d);
    }
    for i in 0..2 {
        for a in ["F", "T"] {
            let l = format!("backbone.encoderLayers.{i}");
            lin(&format!("{l}.mhaBlock{a}.module.out_proj"), DIM, DIM);
            lin(&format!("{l}.fnnBlock{a}.module.0"), 4 * DIM, DIM);
            lin(&format!("{l}.fnnBlock{a}.module.3"), DIM, 4 * DIM);
        }
    }
    for i in 0..2 {
        for a in ["F", "T"] {
            let l = format!("backbone.encoderLayers.{i}");
            for n in ["q", "k", "v"] {
                put(&format!("{l}.mhaBlock{a}.module.{n}_proj_weight"), &[DIM, DIM], 0.1);
            }
            put(&format!("{l}.mhaBlock{a}.scale"), &[DIM], 0.5);
            put(&format!("{l}.fnnBlock{a}.scale"), &[DIM], 0.5);
        }
    }
    let convs = [("inputConv", 64, WINS), ("downConv.1", 128, 64), ("downConv.5", 256, 128), ("downConv.9", 256, 256), ("downConv.13", 256, 256)];
    for (n, o, c) in convs {
        put(&format!("backbone.{n}.weight"), &[o, c, 3, 3], 0.6 / (c as f32).sqrt());
        put(&format!("backbone.{n}.bias"), &[o], 0.1);
    }
    for (n, c) in [(2, 128), (6, 256), (10, 256), (14, 256)] {
        put(&format!("backbone.downConv.{n}.weight"), &[c], 1.0);
        put(&format!("backbone.downConv.{n}.bias"), &[c], 0.1);
    }
    put("backbone.upConv1dSkip.weight", &[DIM, DIM, UP], 0.1);
    put("backbone.upConv1dSkip.bias", &[DIM], 0.1);
    t
}

/// The card's network, its search and its picking, against the processor's.
#[test]
fn the_card_and_the_processor_agree() {
    if !crate::gpu::available() {
        return;
    }
    let weights = || Weights::load(&W(made_up(), false)).unwrap();
    let (cpu, card) = (CpuNet::new(weights()), crate::transkun_gpu::GpuNet::new(&weights()));
    let heard: Vec<Vec<f32>> = (5..7).map(|s| noise(FRAMES * MELS * WINS, s).iter().map(|v| v.abs()).collect()).collect();
    let (got, ctx) = card.run(heard.clone()).unwrap();
    let rows: Vec<usize> = (0..TRACKS * FRAMES).step_by(97).collect();
    for (i, h) in heard.into_iter().enumerate() {
        let (want, w) = cpu.run(h);
        let g = card.pick(&ctx, i, &rows).unwrap();
        let (mut e, mut p) = (0f64, 0f64);
        for (r, g) in rows.iter().zip(g.chunks(DIM)) {
            for (a, b) in g.iter().zip(&w[r * DIM..]) {
                e += ((a - b) as f64).powi(2);
                p += (*b as f64).powi(2);
            }
        }
        let db = 10.0 * (e / p).log10();
        eprintln!("segment {i}: features differ by {db:.1} dB");
        assert!(db < -80.0);
        // (Made-up scores have near ties here and there.)
        let (mut same, mut all, mut notes) = (0, 0, 0);
        for (a, b) in got[i * TRACKS..].iter().zip(&want) {
            all += FRAMES;
            notes += b.len.iter().filter(|l| **l > 0).count();
            same += a.len.iter().zip(&b.len).zip(a.single.iter().zip(&b.single)).filter(|((a, b), (c, d))| a == b && c == d).count();
        }
        eprintln!("  {same} of {all} frames alike, {notes} starts");
        assert!(same as f64 > all as f64 * 0.998 && notes > 100);
    }
}
