// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Checks against the original models' own output (made with PyTorch from
//! the published weights). The weights and fixtures are large and not in
//! the repository: these run when `AF2_ENHANCE_REF` names the folder
//! holding them.

use std::path::PathBuf;

use candle_core::{Device, Tensor};

fn refdir() -> Option<PathBuf> {
    std::env::var_os("AF2_ENHANCE_REF").map(PathBuf::from)
}

fn max_diff(a: &Tensor, b: &Tensor) -> f32 {
    (a - b)
        .unwrap()
        .abs()
        .unwrap()
        .flatten_all()
        .unwrap()
        .max(0)
        .unwrap()
        .to_scalar::<f32>()
        .unwrap()
}

#[test]
#[ignore]
fn ap_bwe_matches_the_original() {
    let Some(dir) = refdir() else { return };
    let m = crate::apbwe::ApBwe::load(&dir.join("g_16kto48k.safetensors")).unwrap();
    let f = candle_core::safetensors::load(dir.join("apbwe_fixture.safetensors"), &Device::Cpu).unwrap();
    // Our spectrogram is PyTorch's.
    let x: Vec<f32> = f["input"].to_vec1().unwrap();
    let s = crate::stft::Stft::new(1024, 80, 320).forward(&x);
    let (frames, bins) = (s.frames, s.bins);
    let mut mag = vec![0.0f32; frames * bins];
    let mut pha = vec![0.0f32; frames * bins];
    for t in 0..frames {
        for k in 0..bins {
            let c = s.data[t * bins + k];
            mag[k * frames + t] = (c.norm() + 1e-4).ln();
            pha[k * frames + t] = c.im.atan2(c.re);
        }
    }
    // Where there is sound: near the 1e-4 floor the log magnifies
    // rounding.
    let r: Vec<Vec<f32>> = f["mag_nb"].to_vec2().unwrap();
    let mut d = 0.0f32;
    for k in 0..bins {
        for t in 0..frames {
            if r[k][t] > -6.0 {
                d = d.max((mag[k * frames + t] - r[k][t]).abs());
            }
        }
    }
    eprintln!("log-amplitude in: {d}");
    assert!(d < 1e-3);
    // The network on PyTorch's own input.
    let (mw, pw) = crate::apbwe::net_for_test(&m, &f["mag_nb"], &f["pha_nb"]).unwrap();
    let dm = max_diff(&mw, &f["mag_wb"]);
    eprintln!("log-amplitude out: {dm}");
    assert!(dm < 1e-2);
    // Phase: compare as angles (wrapping), where the sound is not silent.
    let (pw, pr, mr): (Vec<Vec<f32>>, Vec<Vec<f32>>, Vec<Vec<f32>>) = (
        pw.to_vec2().unwrap(),
        f["pha_wb"].to_vec2().unwrap(),
        f["mag_wb"].to_vec2().unwrap(),
    );
    let mut worst = 0.0f32;
    for k in 0..pw.len() {
        for t in 0..pw[k].len() {
            if mr[k][t] > -6.0 {
                let d = (pw[k][t] - pr[k][t]).sin().abs();
                worst = worst.max(d);
            }
        }
    }
    eprintln!("phase out (sin of difference, audible bins): {worst}");
    assert!(worst < 0.05);
    // The whole run, on the graphics card if there is one, then the processor.
    eprintln!("on the graphics card: {}", m.on_gpu());
    let y = m.run(&x, &|_| true).unwrap();
    let r0: Vec<f32> = f["output"].to_vec1().unwrap();
    let e2: f32 = y.iter().zip(&r0).map(|(a, b)| (a - b) * (a - b)).sum();
    let s2: f32 = r0.iter().map(|b| b * b).sum();
    eprintln!("first run SNR {:.1} dB", 10.0 * (s2 / e2).log10());
    assert!(10.0 * (s2 / e2).log10() > 45.0);
    let long: Vec<f32> = x.iter().cycle().take(x.len() * 120).cloned().collect();
    for _ in 0..2 {
        let t = std::time::Instant::now();
        m.run(&long, &|_| true).unwrap();
        eprintln!("60 s took {:?}", t.elapsed());
    }
    let m = m.processor_only();
    let y = m.run(&x, &|_| true).unwrap();
    let r: Vec<f32> = f["output"].to_vec1().unwrap();
    let err = y.iter().zip(&r).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    let at = y.iter().zip(&r).position(|(a, b)| (a - b).abs() == err).unwrap();
    let e2: f32 = y.iter().zip(&r).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
    let s2: f32 = r.iter().map(|b| b * b).sum::<f32>();
    eprintln!("audio out: {err} at {at} of {}, SNR {:.1} dB", r.len(), 10.0 * (s2 / e2).log10());
    // The phase of near-silent bins is rounding noise, and the network's
    // first layer mixes every bin, so the edges differ slightly; overall
    // the two agree far below hearing.
    assert!(10.0 * (s2 / e2).log10() > 45.0);
}

#[test]
#[ignore]
fn ap_bwe_speed() {
    let Some(dir) = refdir() else { return };
    let m = crate::apbwe::ApBwe::load(&dir.join("g_16kto48k.safetensors")).unwrap();
    let x: Vec<f32> = (0..48_000 * 20).map(|i| ((i * 7919) % 1000) as f32 / 5000.0 - 0.1).collect();
    let t = std::time::Instant::now();
    m.run(&x, &|_| true).unwrap();
    eprintln!("20 s took {:?}", t.elapsed());
}

#[test]
#[ignore]
fn op_speed() {
    use candle_core::{DType, Device, Module, Tensor};
    let d = Device::Cpu;
    let x = Tensor::randn(0f32, 1., (1, 512, 2176), &d).unwrap();
    let w = Tensor::randn(0f32, 1., (512, 1, 7), &d).unwrap();
    let t = std::time::Instant::now();
    for _ in 0..16 { let _ = x.conv1d(&w, 3, 1, 1, 512).unwrap(); }
    eprintln!("16 dwconv {:?}", t.elapsed());
    let l = candle_nn::Linear::new(Tensor::randn(0f32, 1., (1536, 512), &d).unwrap(), Some(Tensor::zeros(1536, DType::F32, &d).unwrap()));
    let xt = x.transpose(1, 2).unwrap();
    let t = std::time::Instant::now();
    for _ in 0..32 { let _ = l.forward(&xt).unwrap(); }
    eprintln!("32 linear {:?}", t.elapsed());
    let xt = xt.contiguous().unwrap();
    let t = std::time::Instant::now();
    for _ in 0..32 { let _ = l.forward(&xt).unwrap(); }
    eprintln!("32 linear contiguous {:?}", t.elapsed());
    let y = l.forward(&xt).unwrap();
    let t = std::time::Instant::now();
    for _ in 0..16 { let _ = y.gelu_erf().unwrap(); }
    eprintln!("16 gelu {:?}", t.elapsed());
}

#[test]
#[ignore]
fn apollo_matches_the_original() {
    let Some(dir) = refdir() else { return };
    // The published file itself, read without running anything in it.
    let m = crate::apollo::Apollo::load(&dir.join("apollo.bin")).unwrap();
    let f = candle_core::safetensors::load(dir.join("apollo_fixture.safetensors"), &Device::Cpu).unwrap();
    let x: Vec<f32> = f["input"].to_vec1().unwrap();
    let (f0, f1) = m.features_for_test(&x).unwrap();
    let d0 = max_diff(&f0, &f["feat0"]);
    let d1 = max_diff(&f1, &f["feat1"]);
    let big = |t: &Tensor| t.abs().unwrap().flatten_all().unwrap().max(0).unwrap().to_scalar::<f32>().unwrap();
    eprintln!("features {d0} (of {}), after layer 1 {d1} (of {})", big(&f["feat0"]), big(&f["feat1"]));
    let diff = (&f1 - &f["feat1"]).unwrap().abs().unwrap();
    let per_band = diff.max(2).unwrap().max(1).unwrap().to_vec1::<f32>().unwrap();
    eprintln!("worst bands: {:?}", per_band.iter().enumerate().filter(|(_, v)| **v > 0.05).map(|(i, v)| (i, *v)).take(12).collect::<Vec<_>>());
    let per_t = diff.max(0).unwrap().max(0).unwrap().to_vec1::<f32>().unwrap();
    eprintln!("worst frames: {:?}", per_t.iter().enumerate().filter(|(_, v)| **v > 0.05).map(|(i, v)| (i, *v)).take(12).collect::<Vec<_>>());
    // Empty bands (above the test's 11 kHz cut) are divided by their
    // near-zero level, so rounding is magnified there; elsewhere they agree.
    assert!(d0 < 1e-2 && d1 < 0.02 * big(&f["feat1"]));
    let r: Vec<f32> = f["output"].to_vec1().unwrap();
    let snr = |y: &[f32]| {
        let e2: f32 = y.iter().zip(&r).map(|(a, b)| (a - b) * (a - b)).sum();
        let s2: f32 = r.iter().map(|b| b * b).sum();
        10.0 * (s2 / e2).log10()
    };
    eprintln!("on the graphics card: {}", m.on_gpu());
    let t = std::time::Instant::now();
    let y = m.run(&x, &|_| true).unwrap();
    eprintln!("1 s took {:?}, SNR {:.1} dB", t.elapsed(), snr(&y));
    assert!(snr(&y) > 45.0);
    // Ten seconds, for the speed.
    let long: Vec<f32> = x.iter().cycle().take(x.len() * 60).cloned().collect();
    for _ in 0..2 {
        let t = std::time::Instant::now();
        m.run(&long, &|_| true).unwrap();
        eprintln!("60 s took {:?}", t.elapsed());
    }
    let m = m.processor_only();
    let y = m.run(&x, &|_| true).unwrap();
    eprintln!("processor: SNR {:.1} dB", snr(&y));
    assert!(snr(&y) > 45.0);
}

#[test]
#[ignore]
fn matmul_speed() {
    let d = Device::Cpu;
    let a = Tensor::randn(0f32, 1., (8080, 256), &d).unwrap();
    let w = Tensor::randn(0f32, 1., (2048, 256), &d).unwrap();
    let wt = w.t().unwrap().contiguous().unwrap();
    for (name, b) in [("w.t() view", w.t().unwrap()), ("contiguous", wt)] {
        let _ = a.matmul(&b).unwrap();
        let t = std::time::Instant::now();
        for _ in 0..10 {
            let _ = a.matmul(&b).unwrap();
        }
        let s = t.elapsed().as_secs_f64() / 10.0;
        eprintln!("{name}: {:.1} ms, {:.0} GFLOPS", s * 1e3, 2.0 * 8080.0 * 256.0 * 2048.0 / s / 1e9);
    }
}

#[test]
#[ignore]
fn gpu_matmul_speed() {
    use burn::tensor::{Distribution, Tensor as BT};
    let dev = Default::default();
    let a = BT::<2>::random([8080, 256], Distribution::Default, &dev);
    let w = BT::<2>::random([256, 2048], Distribution::Default, &dev);
    let _ = a.clone().matmul(w.clone()).sum().into_data();
    let t = std::time::Instant::now();
    for i in 0..20 {
        // A different product each time, every result read back, so each
        // one really runs.
        let _ = a.clone().matmul(w.clone().add_scalar(i as f32)).sum().into_data();
    }
    let s = t.elapsed().as_secs_f64() / 20.0;
    eprintln!("gpu matmul {:.2} ms, {:.0} GFLOPS", s * 1e3, 2.0 * 8080.0 * 256.0 * 2048.0 / s / 1e9);
}

#[test]
#[ignore]
fn the_graphics_card_is_found() {
    eprintln!("card: {:?}", crate::gpu::card());
    eprintln!("{:#?}", crate::gpu::device().identity());
}

/// Worst difference and signal-to-difference ratio (dB) of `a` against `r`.
fn compare(a: &[f32], r: &[f32]) -> (f32, f32) {
    let n = a.len().min(r.len());
    let worst = a[..n].iter().zip(&r[..n]).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    let e2: f64 = a[..n].iter().zip(&r[..n]).map(|(x, y)| ((x - y) as f64).powi(2)).sum();
    let s2: f64 = r[..n].iter().map(|y| (*y as f64).powi(2)).sum();
    (worst, (10.0 * (s2 / e2.max(1e-30)).log10()) as f32)
}

#[test]
#[ignore]
fn audiosr_matches_the_original() {
    let Some(dir) = refdir() else { return };
    let t0 = std::time::Instant::now();
    let m = crate::audiosr::AudioSr::load(&dir.join("audiosr_basic.bin")).unwrap();
    eprintln!("loaded in {:?}, scale {}", t0.elapsed(), m.scale());
    let f = candle_core::safetensors::load(dir.join("audiosr_fixture.safetensors"), &Device::Cpu).unwrap();
    let v = |k: &str| -> Vec<f32> { f[k].flatten_all().unwrap().to_vec1().unwrap() };
    let frames = 1024;
    // Our mel of the band-limited input is AudioSR's.
    let low = v("low");
    let (w, snr) = compare(&m.log_mel_for_test(&low, frames), &v("lowpass_mel"));
    eprintln!("log mel: worst {w}, {snr:.1} dB");
    assert!(snr > 60.0);
    // Each network on the reference's own input.
    let (w, snr) = compare(&m.cond_for_test(v("lowpass_mel"), frames), &v("cond"));
    eprintln!("encoder: worst {w}, {snr:.1} dB");
    assert!(snr > 40.0);
    let t = std::time::Instant::now();
    let u = m.unet_for_test(v("unet_in"), [1, 32, 128, 32], 501);
    eprintln!("one U-Net pass {:?}", t.elapsed());
    let (w, snr) = compare(&u, &v("unet_out"));
    eprintln!("U-Net: worst {w}, {snr:.1} dB");
    assert!(snr > 40.0);
    let scale = v("scale")[0];
    let (w, snr) = compare(&m.decode_for_test(v("latent"), [1, 16, 128, 32]), &v("mel_decoded"));
    eprintln!("decoder: worst {w}, {snr:.1} dB (scale {scale})");
    assert!(snr > 40.0);
    let mel = v("mel");
    let mut by_band = vec![0.0f32; 256 * frames];
    for fr in 0..frames {
        for b in 0..256 {
            by_band[b * frames + fr] = mel[fr * 256 + b];
        }
    }
    let t = std::time::Instant::now();
    let (w, snr) = compare(&m.vocode_for_test(by_band, frames), &v("vocoded"));
    eprintln!("vocoder: worst {w}, {snr:.1} dB, {:?}", t.elapsed());
    assert!(snr > 40.0);
    // The whole section, with the reference's noise.
    let steps = (0..).take_while(|i| f.contains_key(&format!("noise{i}"))).count() - 1;
    let noises: Vec<Vec<f32>> = (0..=steps).map(|i| v(&format!("noise{i}"))).collect();
    let s = crate::audiosr::Settings { steps, guidance: 3.5, seed: 0 };
    let t = std::time::Instant::now();
    let y = m.section_for_test(&low, s, noises).unwrap();
    eprintln!("a 10.24 s section in {steps} steps took {:?}", t.elapsed());
    let (w, snr) = compare(&y, &v("output_unscaled"));
    eprintln!("whole section: worst {w}, {snr:.1} dB");
    assert!(snr > 25.0);
}

#[test]
#[ignore]
fn audiosr_speed() {
    let Some(dir) = refdir() else { return };
    let m = crate::audiosr::AudioSr::load(&dir.join("audiosr_basic.bin")).unwrap();
    let f = candle_core::safetensors::load(dir.join("audiosr_fixture.safetensors"), &Device::Cpu).unwrap();
    let v = |k: &str| -> Vec<f32> { f[k].flatten_all().unwrap().to_vec1().unwrap() };
    let mel = v("mel");
    let frames = 1024;
    let mut by_band = vec![0.0f32; 256 * frames];
    for fr in 0..frames {
        for b in 0..256 {
            by_band[b * frames + fr] = mel[fr * 256 + b];
        }
    }
    for _ in 0..5 {
        let t = std::time::Instant::now();
        m.vocode_for_test(by_band.clone(), frames);
        eprintln!("vocoder {:?}", t.elapsed());
    }
    for _ in 0..3 {
        let t = std::time::Instant::now();
        m.unet_for_test(v("unet_in"), [1, 32, 128, 32], 501);
        eprintln!("U-Net pass {:?}", t.elapsed());
    }
    for round in 0..2 {
        for batch in [2usize, 4, 8] {
            let mut x = Vec::new();
            for _ in 0..batch {
                x.extend(v("unet_in"));
            }
            m.unet_for_test(x.clone(), [batch, 32, 128, 32], 501);
            let t = std::time::Instant::now();
            for _ in 0..10 {
                m.unet_for_test(x.clone(), [batch, 32, 128, 32], 501);
            }
            let per = t.elapsed().as_secs_f64() / 10.0;
            eprintln!("round {round}: batch of {batch}: {:.0} ms a pass, {:.0} ms per section", per * 1e3, per * 1e3 / (batch / 2) as f64);
        }
    }
}

#[test]
#[ignore]
fn gpu_read_back_speed() {
    use burn::tensor::{Tensor as BT, TensorData};
    let d = crate::gpu::device();
    for n in [491_536usize, 491_520, 1 << 19] {
        let a = BT::<3>::from_data(TensorData::new(vec![0.5f32; n], [1, 1, n]), &d).tanh();
        let _ = a.clone().sum().into_data();
        let t = std::time::Instant::now();
        let v = a.into_data().try_to_vec::<f32>().unwrap();
        eprintln!("read back {n}: {:?} ({})", t.elapsed(), v.len());
        let b = BT::<4>::from_data(TensorData::new(vec![0.5f32; n], [1, 1, 1, n]), &d).tanh().squeeze_dim::<3>(2);
        let _ = b.clone().sum().into_data();
        let t = std::time::Instant::now();
        let _ = b.into_data().try_to_vec::<f32>().unwrap();
        eprintln!("  squeezed from 4-D: {:?}", t.elapsed());
    }
}

#[test]
#[ignore]
fn gpu_conv_speed() {
    use burn::tensor::module::{conv1d, conv2d, conv_transpose1d};
    use burn::tensor::ops::{ConvOptions, ConvTransposeOptions};
    use burn::tensor::{Distribution, Tensor as BT};
    let d = crate::gpu::device();
    let read = |t: BT<3>| t.into_data().try_to_vec::<f32>().unwrap().len();
    for (c, l, k, dil) in [(768usize, 6144usize, 15usize, 5usize), (192, 122_884, 15, 5), (192, 122_884, 3, 1), (48, 491_536, 15, 5), (48, 491_536, 3, 1)] {
        let x = BT::<3>::random([1, c, l], Distribution::Default, &d);
        let w = BT::<3>::random([c, c, k], Distribution::Default, &d);
        let pad = (k * dil - dil) / 2;
        for name in ["conv1d", "conv2d"] {
            let run = || -> BT<3> {
                if name == "conv1d" {
                    conv1d(x.clone(), w.clone(), None, ConvOptions::new([1], [pad], [dil], 1))
                } else {
                    conv2d(x.clone().unsqueeze_dim(2), w.clone().unsqueeze_dim(2), None, ConvOptions::new([1, 1], [0, pad], [1, dil], 1)).squeeze_dim(2)
                }
            };
            read(run());
            let t = std::time::Instant::now();
            read(run());
            let s = t.elapsed().as_secs_f64();
            eprintln!("{name} c{c} L{l} k{k} d{dil}: {:.1} ms, {:.0} GFLOPS", s * 1e3, 2.0 * (c * c * k * l) as f64 / s / 1e9);
        }
    }
    let x = BT::<3>::random([1, 384, 30_721], Distribution::Default, &d);
    let w = BT::<3>::random([384, 192, 8], Distribution::Default, &d);
    let run = || conv_transpose1d(x.clone(), w.clone(), None, ConvTransposeOptions::new([4], [2], [0], [1], 1));
    read(run());
    let t = std::time::Instant::now();
    read(run());
    eprintln!("conv_transpose1d 384->192 x4: {:?}", t.elapsed());
}

#[test]
#[ignore]
fn gpu_attention_speed() {
    use burn::tensor::activation::softmax;
    use burn::tensor::{Distribution, Tensor as BT};
    let d = crate::gpu::device();
    let q = BT::<4>::random([4, 8, 1024, 32], Distribution::Default, &d);
    let k = BT::<4>::random([4, 8, 1024, 32], Distribution::Default, &d);
    let v = BT::<4>::random([4, 8, 1024, 32], Distribution::Default, &d);
    let read = |t: BT<4>| t.into_data().try_to_vec::<f32>().unwrap().len();
    for name in ["scores only", "plain", "x20 chained"] {
        let run = || -> BT<4> {
            match name {
                "scores only" => q.clone().matmul(k.clone().swap_dims(2, 3)),
                "plain" => softmax(q.clone().matmul(k.clone().swap_dims(2, 3)) / 32f32.sqrt(), 3).matmul(v.clone()),
                _ => {
                    let mut x = q.clone();
                    for _ in 0..20 {
                        x = softmax(x.matmul(k.clone().swap_dims(2, 3)) / 32f32.sqrt(), 3).matmul(v.clone());
                    }
                    x
                }
            }
        };
        read(run());
        let t = std::time::Instant::now();
        read(run());
        eprintln!("{name}: {:?}", t.elapsed());
    }
    // A plain big matrix product with the same work as one QK^T, for scale.
    let a = BT::<2>::random([32 * 1024, 32], Distribution::Default, &d);
    let b = BT::<2>::random([32, 1024], Distribution::Default, &d);
    let r2 = |t: BT<2>| t.into_data().try_to_vec::<f32>().unwrap().len();
    r2(a.clone().matmul(b.clone()));
    let t = std::time::Instant::now();
    r2(a.clone().matmul(b.clone()));
    eprintln!("same work as one flat product: {:?}", t.elapsed());
}

#[test]
#[ignore]
fn gpu_half_speed() {
    use burn::tensor::activation::softmax;
    use burn::tensor::{DType, Distribution, Tensor as BT};
    let d = crate::gpu::device();
    for dt in [DType::F32, DType::F16] {
        let a = BT::<2>::random([8192, 1024], Distribution::Default, &d).cast(dt);
        let b = BT::<2>::random([1024, 4096], Distribution::Default, &d).cast(dt);
        let r = |t: BT<2>| t.sum().cast(DType::F32).into_data().try_to_vec::<f32>().unwrap().len();
        r(a.clone().matmul(b.clone()));
        let t = std::time::Instant::now();
        for i in 0..10 {
            r(a.clone().matmul(b.clone().add_scalar(i as f32)));
        }
        let s = t.elapsed().as_secs_f64() / 10.0;
        eprintln!("{dt:?} matmul: {:.0} GFLOPS", 2.0 * 8192.0 * 1024.0 * 4096.0 / s / 1e9);
        let q = BT::<4>::random([4, 8, 1024, 32], Distribution::Default, &d).cast(dt);
        let k = BT::<4>::random([4, 8, 1024, 32], Distribution::Default, &d).cast(dt);
        let r4 = |t: BT<4>| t.sum().cast(DType::F32).into_data().try_to_vec::<f32>().unwrap().len();
        let run = || {
            let mut x = q.clone();
            for _ in 0..20 {
                x = softmax(x.matmul(k.clone().swap_dims(2, 3)) / 32f32.sqrt(), 3).matmul(k.clone());
            }
            x
        };
        r4(run());
        let t = std::time::Instant::now();
        r4(run());
        eprintln!("{dt:?} 20 attentions: {:?}", t.elapsed());
    }
}

#[test]
#[ignore]
fn audiosr_long_run_speed() {
    let Some(dir) = refdir() else { return };
    let m = crate::audiosr::AudioSr::load(&dir.join("audiosr_basic.bin")).unwrap();
    let f = candle_core::safetensors::load(dir.join("audiosr_fixture.safetensors"), &Device::Cpu).unwrap();
    let low: Vec<f32> = f["low"].to_vec1().unwrap();
    // 40 s (four sections and a bit) of the test sound.
    let x: Vec<f32> = low.iter().cycle().take(48_000 * 40).cloned().collect();
    let mut y = Vec::new();
    for steps in [25, 50] {
        let t = std::time::Instant::now();
        let s = crate::audiosr::Settings { steps, ..Default::default() };
        y = m.run(&x, 8_000.0, s, &|_| true).unwrap();
        eprintln!("40 s at {steps} steps took {:?}", t.elapsed());
    }
    assert_eq!(y.len(), x.len());
    let peak = y.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    assert!(peak > 0.05 && peak <= 1.0, "{peak}");
}

/// The universal Apollo (wider features) from its published checkpoint,
/// over 12 s, so the processor's 4 s chunks and the card's 15 s ones both
/// join inside it: the joins must not show.
#[test]
#[ignore]
fn apollo_universal_matches_the_original() {
    let Some(dir) = refdir() else { return };
    let f = candle_core::safetensors::load(dir.join("apollo_uni_fixture.safetensors"), &Device::Cpu).unwrap();
    let x: Vec<f32> = f["input"].to_vec1().unwrap();
    let r: Vec<f32> = f["output"].to_vec1().unwrap();
    let snr = |y: &[f32]| {
        let e2: f64 = y.iter().zip(&r).map(|(a, b)| ((a - b) * (a - b)) as f64).sum();
        let s2: f64 = r.iter().map(|b| (b * b) as f64).sum();
        10.0 * (s2 / e2).log10()
    };
    // Worst 0.1 s stretch, where a join would show.
    let worst = |y: &[f32]| {
        y.chunks(4410).zip(r.chunks(4410)).map(|(a, b)| {
            let e2: f64 = a.iter().zip(b).map(|(a, b)| ((a - b) * (a - b)) as f64).sum();
            let s2: f64 = b.iter().map(|b| (b * b) as f64).sum();
            10.0 * (s2 / e2.max(1e-30)).log10()
        }).fold(f64::MAX, f64::min)
    };
    let m = crate::apollo::Apollo::load(&dir.join("apollo_uni.ckpt")).unwrap();
    let t = std::time::Instant::now();
    let y = m.run(&x, &|_| true).unwrap();
    eprintln!("card {}: 12 s took {:?}, SNR {:.1} dB, worst stretch {:.1} dB", m.on_gpu(), t.elapsed(), snr(&y), worst(&y));
    assert!(snr(&y) > 45.0 && worst(&y) > 35.0);
    let m = m.processor_only();
    let t = std::time::Instant::now();
    let y = m.run(&x, &|_| true).unwrap();
    eprintln!("processor: 12 s took {:?}, SNR {:.1} dB, worst stretch {:.1} dB", t.elapsed(), snr(&y), worst(&y));
    assert!(snr(&y) > 45.0 && worst(&y) > 35.0);
}

/// How alike the two channels' rebuilt top ends come out when the two
/// channels nearly match (as most of a stereo mix does): diagnostic.
#[test]
#[ignore]
fn apollo_stereo_coherence() {
    let Some(dir) = refdir() else { return };
    let f = candle_core::safetensors::load(dir.join("apollo_uni_fixture.safetensors"), &Device::Cpu).unwrap();
    let l: Vec<f32> = f["input"].to_vec1().unwrap();
    let l = l[..44_100 * 6].to_vec();
    // The right: the left plus a little of its own noise (-40 dB).
    let mut s = 7u32;
    let r: Vec<f32> = l.iter().map(|v| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); v + ((s >> 8) as f32 / 16777216.0 - 0.5) * 0.006 }).collect();
    let high = |x: &[f32]| -> Vec<f32> {
        // Above 12 kHz only (where the model rebuilds).
        let st = crate::stft::Stft::new(2048, 512, 2048);
        let mut sp = st.forward(x);
        let cut = (12_000.0 / 44_100.0 * 2048.0) as usize;
        for t in 0..sp.frames { for k in 0..cut { sp.data[t * sp.bins + k] = Default::default(); } }
        st.inverse(&sp)
    };
    let corr = |a: &[f32], b: &[f32]| {
        let ab: f64 = a.iter().zip(b).map(|(x, y)| (*x as f64) * (*y as f64)).sum();
        let aa: f64 = a.iter().map(|x| (*x as f64).powi(2)).sum();
        let bb: f64 = b.iter().map(|x| (*x as f64).powi(2)).sum();
        ab / (aa * bb).sqrt()
    };
    for name in ["apollo.bin", "apollo_uni.ckpt"] {
        let m = crate::apollo::Apollo::load(&dir.join(name)).unwrap();
        let yl = m.run(&l, &|_| true).unwrap();
        let yr = m.run(&r, &|_| true).unwrap();
        let (hl, hr) = (high(&yl), high(&yr));
        let side: f64 = hl.iter().zip(&hr).map(|(a, b)| ((a - b) as f64 / 2.0).powi(2)).sum();
        let mid: f64 = hl.iter().zip(&hr).map(|(a, b)| ((a + b) as f64 / 2.0).powi(2)).sum();
        // Mid and side instead.
        let mi: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a + b) / 2.0).collect();
        let si: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a - b) / 2.0).collect();
        let (ym, ys) = (m.run(&mi, &|_| true).unwrap(), m.run(&si, &|_| true).unwrap());
        let ml: Vec<f32> = ym.iter().zip(&ys).map(|(a, b)| a + b).collect();
        let mr: Vec<f32> = ym.iter().zip(&ys).map(|(a, b)| a - b).collect();
        let (gl, gr) = (high(&ml), high(&mr));
        let side2: f64 = gl.iter().zip(&gr).map(|(a, b)| ((a - b) as f64 / 2.0).powi(2)).sum();
        let mid2: f64 = gl.iter().zip(&gr).map(|(a, b)| ((a + b) as f64 / 2.0).powi(2)).sum();
        let e = |x: &[f32]| x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
        eprintln!("{name} mid/side: top ends alike to {:.3}; side {:.1} dB under; top level vs L/R run {:.1} dB",
            corr(&gl, &gr), 10.0 * (mid2 / side2).log10(), 10.0 * ((e(&gl) + e(&gr)) / (e(&hl) + e(&hr))).log10());
        eprintln!("{name}: inputs alike to {:.4}; rebuilt top ends alike to {:.3}; their side {:.1} dB under the middle",
            corr(&l, &r), corr(&hl, &hr), 10.0 * (mid / side).log10());
    }
}

/// The drum splitter against PyTorch on one full chunk (made by the
/// script beside the fixture from the published weights).
#[test]
#[ignore]
fn mdx23c_matches_the_original() {
    let Some(dir) = refdir() else { return };
    let gpu = std::env::var_os("AF2_TEST_GPU").is_some();
    let m = crate::mdx23c::Mdx23c::load(&dir.join("drumsep5.ckpt"), gpu).unwrap();
    eprintln!("on the card: {}", m.on_gpu());
    assert_eq!(m.stems(), 5);
    let f = candle_core::safetensors::load(dir.join("mdx23c_fixture.safetensors"), &Device::Cpu).unwrap();
    let x: Vec<Vec<f32>> = f["input"].to_vec2().unwrap();
    // The spectrum in, laid out as the original's.
    let mix = crate::mdx23c::input_for_test(&m, &x[0], &x[1]).unwrap();
    let spec = f["spec"].reshape((4, 4, 256, 1024)).unwrap().reshape((16, 256, 1024)).unwrap();
    let ds = max_diff(&mix, &spec);
    eprintln!("spectrum: {ds}");
    assert!(ds < 1e-2);
    let first = crate::mdx23c::first_for_test(&m, &mix).unwrap();
    let df = max_diff(&first, &f["first_conv"]);
    eprintln!("first layer: {df}");
    let t = std::time::Instant::now();
    let y = m.chunk(&x[0], &x[1]).unwrap();
    eprintln!("one chunk: {:?} ({:?})", t.elapsed(), crate::gpu::card());
    let t = std::time::Instant::now();
    let _ = m.chunk(&x[0], &x[1]).unwrap();
    eprintln!("again: {:?}", t.elapsed());
    let r: Vec<Vec<Vec<f32>>> = f["stems"].to_vec3().unwrap();
    for (st, pair) in y.iter().enumerate() {
        for side in 0..2 {
            let a = &pair[side];
            let b = &r[st][side];
            let peak = b.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let d = a.iter().zip(b).map(|(p, q)| (p - q).abs()).fold(0.0f32, f32::max);
            let e: f32 = a.iter().zip(b).map(|(p, q)| (p - q) * (p - q)).sum();
            let s: f32 = b.iter().map(|q| q * q).sum();
            eprintln!("stem {st} side {side}: peak {peak:.3} max diff {d:.2e} error {:.1} dB", 10.0 * (e / s.max(1e-20)).log10());
            assert!(e / s.max(1e-20) < 1e-6, "stem {st}");
        }
    }
}

/// Where a drum-splitter chunk's time goes: the spectrum in, the network,
/// the stems' way back out.
#[test]
#[ignore]
fn mdx23c_profile() {
    let Some(dir) = refdir() else { return };
    let gpu = std::env::var_os("AF2_TEST_GPU").is_some();
    let m = crate::mdx23c::Mdx23c::load(&dir.join("drumsep5.ckpt"), gpu).unwrap();
    let f = candle_core::safetensors::load(dir.join("mdx23c_fixture.safetensors"), &Device::Cpu).unwrap();
    let x: Vec<Vec<f32>> = f["input"].to_vec2().unwrap();
    let _ = m.chunk(&x[0], &x[1]).unwrap();
    let t = std::time::Instant::now();
    let mix = crate::mdx23c::input_for_test(&m, &x[0], &x[1]).unwrap();
    eprintln!("spectrum in: {:?}", t.elapsed());
    let t = std::time::Instant::now();
    let _ = m.chunk(&x[0], &x[1]).unwrap();
    eprintln!("whole chunk: {:?} (gpu {})", t.elapsed(), m.on_gpu());
    drop(mix);
    let t = std::time::Instant::now();
    let _ = m.run(&x[0][..200_000], &x[1][..200_000], &|_| true).unwrap();
    eprintln!("run on 4.5 s: {:?}", t.elapsed());
}

/// Apollo on the card at several chunk sizes: the time each takes for a
/// minute, and how far its output is from the usual size's.
#[test]
#[ignore]
fn apollo_chunk_sizes() {
    let Some(dir) = refdir() else { return };
    let m = crate::apollo::Apollo::load(&dir.join("apollo.bin")).unwrap();
    let f = candle_core::safetensors::load(dir.join("apollo_fixture.safetensors"), &Device::Cpu).unwrap();
    let x: Vec<f32> = f["input"].to_vec1().unwrap();
    let long: Vec<f32> = x.iter().cycle().take(x.len() * 60).cloned().collect();
    let base = m.run_in(&long, 1500, &|_| true).unwrap();
    let s2: f32 = base.iter().map(|b| b * b).sum();
    for chunk in [3000, 1500, 3000] {
        let t = std::time::Instant::now();
        let y = m.run_in(&long, chunk, &|_| true).unwrap();
        let e2: f32 = y.iter().zip(&base).map(|(a, b)| (a - b) * (a - b)).sum();
        let db = 10.0 * (e2 / s2).log10();
        eprintln!("chunk {chunk}: {:?}, {db:.1} dB from 1500", t.elapsed());
        assert!(e2 == 0.0 || db < -90.0, "chunk {chunk} changes the output");
    }
}

/// The RoFormer variants against PyTorch (UVR6's model code) on one chunk
/// of a real song. `AF2_ROFORMER_REF` holds `<case>.safetensors` (made by
/// the reference script) and `<case>.spec.json`; `AF2_ROFORMER_WEIGHTS`
/// the published checkpoints. `AF2_TEST_GPU` runs it on the card.
fn roformer_case(case: &str, ckpt: &str) {
    let (Some(dir), Some(wdir)) = (std::env::var_os("AF2_ROFORMER_REF"), std::env::var_os("AF2_ROFORMER_WEIGHTS")) else {
        return;
    };
    let (dir, wdir) = (PathBuf::from(dir), PathBuf::from(wdir));
    let gpu = std::env::var_os("AF2_TEST_GPU").is_some() && crate::gpu::available();
    let spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{case}.spec.json"))).unwrap()).unwrap();
    let t = std::time::Instant::now();
    let m = crate::roformer::load_on(&wdir.join(ckpt), &spec, gpu).unwrap();
    eprintln!("{case}: loaded in {:?}, on the card: {}", t.elapsed(), m.on_gpu());
    let f = candle_core::safetensors::load(dir.join(format!("{case}.safetensors")), &Device::Cpu).unwrap();
    let x: Vec<Vec<f32>> = f["input"].to_vec2().unwrap();
    let db = |a: &[f32], b: &[f32]| {
        let e: f64 = a.iter().zip(b).map(|(p, q)| ((p - q) as f64).powi(2)).sum();
        let s: f64 = b.iter().map(|q| (*q as f64).powi(2)).sum();
        10.0 * (e / s.max(1e-30)).log10()
    };
    if let (Some(tr), Some(sg)) = (f.get("trunk"), f.get("segm")) {
        let (_, t, b, dm) = tr.dims4().unwrap();
        let mine = crate::roformer::segm_for_test(&m, tr.flatten_all().unwrap().to_vec1().unwrap(), t, b, dm);
        if let Some(mine) = mine {
            // The reference is (1, 4, T, bins); mine (T, bins·4).
            let r = sg.squeeze(0).unwrap().permute((1, 2, 0)).unwrap().flatten_all().unwrap().to_vec1::<f32>().unwrap();
            eprintln!("{case}: HyperACE branch alone {:.1} dB", db(&mine, &r));
        }
    }
    let mask = crate::roformer::mask_for_test(&m, &x[0], &x[1]);
    let r: Vec<f32> = f["mask"].flatten_all().unwrap().to_vec1().unwrap();
    assert_eq!(mask.len(), r.len(), "mask size");
    let md = db(&mask, &r);
    eprintln!("{case}: mask {md:.1} dB");
    let t = std::time::Instant::now();
    let y = m.chunk(&x[0], &x[1]).unwrap();
    eprintln!("{case}: one chunk ({} s of audio) in {:?}", x[0].len() / 44_100, t.elapsed());
    let r: Vec<Vec<f32>> = f["output"].to_vec2().unwrap();
    let mut worst = f64::MIN;
    for side in 0..2 {
        let n = r[side].len().min(y[0][side].len());
        let e = db(&y[0][side][..n], &r[side][..n]);
        eprintln!("{case}: side {side} output {e:.1} dB");
        if std::env::var_os("AF2_WHERE").is_some() {
            // Where the difference sits: the worst tenths of a second, and very low sound.
            let d: Vec<f32> = (0..n).map(|i| y[0][side][i] - r[side][i]).collect();
            let mut b: Vec<(f64, usize)> = d.chunks(4410).enumerate().map(|(i, c)| (c.iter().map(|v| (*v as f64).powi(2)).sum(), i)).collect();
            let all: f64 = b.iter().map(|x| x.0).sum();
            b.sort_by(|p, q| q.0.total_cmp(&p.0));
            let mean: f64 = d.iter().map(|v| *v as f64).sum::<f64>() / n as f64;
            eprintln!("  of {} tenths, {:.1}% / {:.1}% in {} / {}; mean {mean:e}, rms {:e}", b.len(), 100.0 * b[0].0 / all, 100.0 * b[1].0 / all, b[0].1, b[1].1, (all / n as f64).sqrt());
            eprintln!("  first {:?} last {:?}", &d[..4], &d[n - 4..]);
        }
        worst = worst.max(e);
    }
    assert!(worst < if gpu { -80.0 } else { -100.0 }, "{case}: {worst:.1} dB");
}

#[test]
#[ignore]
fn roformer_fv7_matches_the_original() {
    roformer_case("fv7", "voc_fv7.ckpt");
}

#[test]
#[ignore]
fn roformer_denoise_matches_the_original() {
    roformer_case("denoise", "mel-denoise.ckpt");
}

/// The models moved to this engine last: those named in
/// `AF2_ROFORMER_CASES` (ids, commas between), or every one below.
#[test]
#[ignore]
fn roformer_moved_models_match_the_originals() {
    let all = "bs-polarformer,becruily-inst,bs-karaoke-becruily,bs-resurrection-inst,dereverb-bs-anvuew,\
               dereverb-echo-sucial,dereverb-mel-anvuew,gabox-inst-fv9,gabox-inst-fvx,mel-karaoke-becruily,xlance-dereverb";
    let ids = std::env::var("AF2_ROFORMER_CASES").unwrap_or(all.into());
    for id in ids.split(',') {
        roformer_case(id, &format!("{id}.ckpt"));
    }
}

#[test]
#[ignore]
fn roformer_flowers_matches_the_original() {
    roformer_case("flowers", "inst_gaboxFlowersV10.ckpt");
}

#[test]
#[ignore]
fn roformer_karaoke_matches_the_original() {
    roformer_case("karaoke", "karaoke_bs_roformer_anvuew.ckpt");
}

#[test]
#[ignore]
fn roformer_large_matches_the_original() {
    roformer_case("large", "bs_large_v2_inst.ckpt");
}

#[test]
#[ignore]
fn roformer_fno_matches_the_original() {
    roformer_case("fno", "bs_roformer_fno.ckpt");
}

#[test]
#[ignore]
fn roformer_hyperace_voc_matches_the_original() {
    roformer_case("hyperace_voc", "bs_roformer_voc_hyperacev2.ckpt");
}

#[test]
#[ignore]
fn roformer_hyperace_inst_matches_the_original() {
    roformer_case("hyperace_inst", "bs_roformer_inst_hyperacev2.ckpt");
}

/// The SATB SCNet against PyTorch (UVR6's code) on one 2 s chunk.
#[test]
#[ignore]
fn scnet_choir_matches_the_original() {
    scnet_case("scnet", "scnet_masked_choirsep_exp.ckpt");
}

/// The 5.1 SCNet, which has no mask head, against the same network written
/// out in PyTorch, on one 11 s chunk of a song at unit loudness.
#[test]
#[ignore]
fn scnet_surround_matches_pytorch() {
    scnet_case("scnet51", "surround_scnet.ckpt");
}

fn scnet_case(reference: &str, weights: &str) {
    let (Some(dir), Some(wdir)) = (std::env::var_os("AF2_ROFORMER_REF"), std::env::var_os("AF2_ROFORMER_WEIGHTS")) else {
        return;
    };
    let (dir, wdir) = (PathBuf::from(dir), PathBuf::from(wdir));
    let spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{reference}.spec.json"))).unwrap()).unwrap();
    let gpu = std::env::var_os("AF2_TEST_GPU").is_some() && crate::gpu::available();
    let m = crate::scnet::ScNet::load(&wdir.join(weights), &spec, gpu).unwrap();
    eprintln!("scnet: on the card: {}", m.on_gpu());
    let f = candle_core::safetensors::load(dir.join(format!("{reference}.safetensors")), &Device::Cpu).unwrap();
    let x: Vec<Vec<f32>> = f["input"].to_vec2().unwrap();
    let t = std::time::Instant::now();
    let clock = std::time::Instant::now();
    let stages = candle_core::safetensors::load(dir.join(format!("{reference}_stages.safetensors")), &Device::Cpu).unwrap_or_default();
    let y = m
        .chunk_inner(&x[0], &x[1], &mut |name, t| {
            if let Some(r) = f.get(name).or(stages.get(name)) {
                let a: Vec<f32> = t.flatten_all().unwrap().to_vec1().unwrap();
                let b: Vec<f32> = r.flatten_all().unwrap().to_vec1().unwrap();
                if a.len() != b.len() {
                    eprintln!("scnet: {name} size {:?} vs {:?}", t.dims(), r.dims());
                    return;
                }
                let e: f64 = a.iter().zip(&b).map(|(p, q)| ((p - q) as f64).powi(2)).sum();
                let p: f64 = b.iter().map(|q| (*q as f64).powi(2)).sum();
                eprintln!("scnet: {name} {:.1} dB at {:?}", 10.0 * (e / p.max(1e-30)).log10(), clock.elapsed());
            }
        })
        .unwrap();
    eprintln!("scnet: one 2 s chunk in {:?}", t.elapsed());
    let r: Vec<Vec<Vec<f32>>> = f["output"].to_vec3().unwrap();
    let mut worst = f64::MIN;
    for (s, name) in m.sources.iter().enumerate() {
        for side in 0..2 {
            let (a, b) = (&y[s][side], &r[s][side]);
            let e: f64 = a.iter().zip(b).map(|(p, q)| ((p - q) as f64).powi(2)).sum();
            let p: f64 = b.iter().map(|q| (*q as f64).powi(2)).sum();
            let db = 10.0 * (e / p.max(1e-30)).log10();
            eprintln!("scnet: {name} side {side}: {db:.1} dB");
            worst = worst.max(db);
        }
    }
    // float32 through six LSTM layers: PyTorch is no closer to itself.
    assert!(worst < -95.0, "{worst:.1} dB");

    if m.on_gpu() {
        // On the card: alone, then in a batch of three with a different
        // chunk between, which must not change it.
        let other: Vec<Vec<f32>> = x.iter().map(|c| c.iter().rev().map(|v| v * 0.5).collect()).collect();
        let one = [x[0].clone(), x[1].clone()];
        for round in 0..2 {
            let t = std::time::Instant::now();
            let single = m.chunks_on_gpu(std::slice::from_ref(&one)).unwrap().unwrap();
            eprintln!("scnet card: one chunk in {:?} (round {round})", t.elapsed());
            let t = std::time::Instant::now();
            let three = m.chunks_on_gpu(&[one.clone(), [other[0].clone(), other[1].clone()], one.clone()]).unwrap().unwrap();
            eprintln!("scnet card: three chunks in {:?}", t.elapsed());
            let mut worst = f64::MIN;
            let mut drift = f64::MIN;
            for (s, name) in m.sources.iter().enumerate() {
                for side in 0..2 {
                    let b = &r[s][side];
                    let p: f64 = b.iter().map(|q| (*q as f64).powi(2)).sum();
                    let db = |a: &[f32], b: &[f32]| {
                        let e: f64 = a.iter().zip(b).map(|(p, q)| ((p - q) as f64).powi(2)).sum();
                        10.0 * (e / p.max(1e-30)).log10()
                    };
                    let d = db(&single[0][s][side], b);
                    if round == 0 {
                        eprintln!("scnet card: {name} side {side}: {d:.1} dB");
                    }
                    worst = worst.max(d);
                    drift = drift.max(db(&three[0][s][side], &single[0][s][side])).max(db(&three[2][s][side], &single[0][s][side]));
                }
            }
            eprintln!("scnet card: batched against alone {drift:.1} dB");
            assert!(worst < -90.0, "card {worst:.1} dB");
            assert!(drift < -100.0, "batch {drift:.1} dB");
        }
    }

    // A minute through the chunked run: on the card, batched; else chunks
    // side by side.
    let mut long_l = Vec::new();
    let mut long_r = Vec::new();
    for _ in 0..(60 * m.rate as usize / x[0].len()).max(1) {
        long_l.extend_from_slice(&x[0]);
        long_r.extend_from_slice(&x[1]);
    }
    let t = std::time::Instant::now();
    let out = m.run(&long_l, &long_r, &|_| true).unwrap();
    eprintln!("scnet: {:.0} s of audio in {:?}", long_l.len() as f32 / m.rate as f32, t.elapsed());
    assert_eq!(out.len(), 4);
    assert_eq!(out[0][0].len(), long_l.len());
}
