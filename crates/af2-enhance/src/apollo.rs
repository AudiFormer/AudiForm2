// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Apollo (Kai Li and Yi Luo, "Apollo: Band-sequence Modeling for
//! High-Quality Audio Restoration", 2024; code and weights CC BY-SA 4.0):
//! repairs lossy-compressed music (MP3 and AAC artefacts, the lost top end)
//! at 44.1 kHz.
//!
//! The network: the spectrum (20 ms frames) is cut into 80 bands, each
//! normalised and turned into a 256-wide feature; six layers each let the
//! bands talk to one another in every frame (a small transformer with
//! rotary positions) and then follow each band through time (three
//! convolution blocks); each band's feature becomes its repaired spectrum.
//! Written for AudiForm 2 from the paper and its published model layout,
//! so the published weights load as they are. Features are kept
//! channels-last so every layer is one large matrix product.

use std::collections::HashMap;

use candle_core::{Device, Result, Tensor};
use rayon::prelude::*;
use rustfft::num_complex::Complex32;

use crate::kern;
use crate::stft::{Spec, Stft};

pub const RATE: u32 = 44_100;
const WIN: usize = 882;
const HOP: usize = 441;
const DIM: usize = 256;
const HEADS: usize = 8;
const HEAD: usize = DIM / HEADS;
const LAYERS: usize = 6;
const BANDS: usize = 80;
/// The network reaches 54 frames each way along time.
const MARGIN: usize = 56;
/// Frames worked on at once (memory: the band transformer's widest step
/// holds 2048 values per band per frame).
const CHUNK: usize = 400;
const EPS: f32 = f32::EPSILON;
const NORM_EPS: f32 = 1e-5;

fn band_widths() -> Vec<usize> {
    let enc = WIN / 2 + 1;
    let bw = WIN / 160;
    let mut v = vec![bw; BANDS - 1];
    v.push(enc - bw * (BANDS - 1));
    v
}

struct Weights(HashMap<String, Tensor>);

impl Weights {
    fn get(&self, name: &str) -> Result<Vec<f32>> {
        let t = self
            .0
            .get(name)
            .ok_or_else(|| candle_core::Error::Msg(format!("Apollo: no weight {name}")))?;
        t.flatten_all()?.to_dtype(candle_core::DType::F32)?.to_vec1()
    }
}

struct Lin {
    w: Vec<f32>,
    b: Option<Vec<f32>>,
    k: usize,
    n: usize,
}

impl Lin {
    fn load(t: &Weights, name: &str, k: usize, n: usize, bias: bool) -> Result<Lin> {
        let w = t.get(&format!("{name}.weight"))?;
        assert_eq!(w.len(), k * n, "{name}");
        let b = if bias { Some(t.get(&format!("{name}.bias"))?) } else { None };
        Ok(Lin { w, b, k, n })
    }
    fn run(&self, x: &[f32], rows: usize) -> Vec<f32> {
        kern::linear(x, rows, self.k, &self.w, self.n, self.b.as_deref())
    }
}

struct Roformer {
    cos: Vec<f32>,
    sin: Vec<f32>,
    norm: Vec<f32>,
    qkv: Lin,
    out: Lin,
    mlp_norm: Vec<f32>,
    mlp: Lin,
    mlp_out: Lin,
}

struct ConvBlock {
    dw: Vec<f32>,
    dw_b: Vec<f32>,
    norm: Vec<f32>,
    up: Lin,
    down: Lin,
}

struct Layer {
    band: Roformer,
    seq: Vec<ConvBlock>,
}

pub struct Apollo {
    widths: Vec<usize>,
    inp: Vec<(Vec<f32>, Lin)>,
    layers: Vec<Layer>,
    out: Vec<(Vec<f32>, Lin)>,
    /// The six layers on the graphics card, when there is one.
    gpu: Option<(burn::tensor::Device, Vec<crate::gpu::apollo::Layer>)>,
}

/// Frames worked on at once on the graphics card.
const GPU_CHUNK: usize = 1500;

impl Roformer {
    /// `x` is (frames, bands, C), in place.
    fn forward(&self, x: &mut Vec<f32>, frames: usize) {
        let rows = frames * BANDS;
        let mut h = x.clone();
        kern::rms_norm(&mut h, DIM, &self.norm, NORM_EPS);
        let qkv = self.qkv.run(&h, rows); // rows x 768: per head q, k, v
        let mut att = vec![0.0f32; rows * DIM];
        let scale = 1.0 / (HEAD as f32).sqrt();
        att.par_chunks_mut(BANDS * DIM).enumerate().for_each(|(f, o)| {
            let base = &qkv[f * BANDS * DIM * 3..(f + 1) * BANDS * DIM * 3];
            let mut q = vec![0.0f32; BANDS * HEAD];
            let mut k = vec![0.0f32; BANDS * HEAD];
            let mut v = vec![0.0f32; BANDS * HEAD];
            let mut p = vec![0.0f32; BANDS];
            for hd in 0..HEADS {
                for l in 0..BANDS {
                    let src = &base[l * DIM * 3 + hd * HEAD * 3..l * DIM * 3 + (hd + 1) * HEAD * 3];
                    for d in (0..HEAD).step_by(2) {
                        let (c, s) = (self.cos[l * HEAD + d], self.sin[l * HEAD + d]);
                        let (q0, q1) = (src[d], src[d + 1]);
                        q[l * HEAD + d] = q0 * c - q1 * s;
                        q[l * HEAD + d + 1] = q1 * c + q0 * s;
                        let (k0, k1) = (src[HEAD + d], src[HEAD + d + 1]);
                        k[l * HEAD + d] = k0 * c - k1 * s;
                        k[l * HEAD + d + 1] = k1 * c + k0 * s;
                    }
                    v[l * HEAD..(l + 1) * HEAD].copy_from_slice(&src[2 * HEAD..3 * HEAD]);
                }
                for l in 0..BANDS {
                    let ql = &q[l * HEAD..(l + 1) * HEAD];
                    let mut top = f32::MIN;
                    for m in 0..BANDS {
                        let km = &k[m * HEAD..(m + 1) * HEAD];
                        let s = ql.iter().zip(km).map(|(a, b)| a * b).sum::<f32>() * scale;
                        p[m] = s;
                        top = top.max(s);
                    }
                    let mut sum = 0.0;
                    for e in p.iter_mut() {
                        *e = (*e - top).exp();
                        sum += *e;
                    }
                    let dst = &mut o[l * DIM + hd * HEAD..l * DIM + (hd + 1) * HEAD];
                    dst.fill(0.0);
                    for m in 0..BANDS {
                        let w = p[m] / sum;
                        for (d, vm) in dst.iter_mut().zip(&v[m * HEAD..(m + 1) * HEAD]) {
                            *d += w * vm;
                        }
                    }
                }
            }
        });
        let o = self.out.run(&att, rows);
        kern::add(x, &o);
        let mut h = x.clone();
        kern::rms_norm(&mut h, DIM, &self.mlp_norm, NORM_EPS);
        let m = self.mlp.run(&h, rows); // rows x 2048
        let half = DIM * 4;
        let mut g = vec![0.0f32; rows * half];
        g.par_chunks_mut(half).zip(m.par_chunks(half * 2)).for_each(|(g, m)| {
            for j in 0..half {
                // The MLP's own SiLU, then the gate's second one.
                g[j] = kern::silu(kern::silu(m[j])) * kern::silu(m[half + j]);
            }
        });
        let o = self.mlp_out.run(&g, rows);
        kern::add(x, &o);
    }
}

impl ConvBlock {
    /// `x` is (bands, frames, C), in place.
    fn forward(&self, x: &mut Vec<f32>, frames: usize) {
        let rows = BANDS * frames;
        let mut y = kern::depthwise_time(x, BANDS, frames, DIM, &self.dw, 7, &self.dw_b);
        kern::rms_norm(&mut y, DIM, &self.norm, NORM_EPS);
        let mut h = self.up.run(&y, rows);
        kern::silu_all(&mut h);
        let y = self.down.run(&h, rows);
        kern::add(x, &y);
    }
}

impl Apollo {
    /// Loads Apollo from its published `pytorch_model.bin` (the weights
    /// under `state_dict`; nothing else in the file is used or run), or
    /// a `.safetensors` copy.
    pub fn load(path: &std::path::Path) -> Result<Apollo> {
        Self::load_with(path, true)
    }

    /// [`Apollo::load`], using the graphics card only if `gpu` (and one
    /// can be used).
    pub fn load_with(path: &std::path::Path, gpu: bool) -> Result<Apollo> {
        let t = Weights(crate::read_weights(path, Some("state_dict"))?);
        let widths = band_widths();
        let inp = widths
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                Ok((
                    t.get(&format!("BN.{i}.0.weight"))?,
                    Lin::load(&t, &format!("BN.{i}.1"), b * 2 + 1, DIM, true)?,
                ))
            })
            .collect::<Result<_>>()?;
        let layers = (0..LAYERS)
            .map(|i| {
                let p = format!("net.{i}");
                let r = format!("{p}.band_net");
                Ok(Layer {
                    band: Roformer {
                        cos: t.get(&format!("{r}.cos_freq"))?,
                        sin: t.get(&format!("{r}.sin_freq"))?,
                        norm: t.get(&format!("{r}.input_norm.weight"))?,
                        qkv: Lin::load(&t, &format!("{r}.weight"), DIM, DIM * 3, false)?,
                        out: Lin::load(&t, &format!("{r}.output"), DIM, DIM, false)?,
                        mlp_norm: t.get(&format!("{r}.MLP.0.weight"))?,
                        mlp: Lin::load(&t, &format!("{r}.MLP.1"), DIM, DIM * 8, false)?,
                        mlp_out: Lin::load(&t, &format!("{r}.MLP_output"), DIM * 4, DIM, false)?,
                    },
                    seq: (0..3)
                        .map(|j| {
                            let c = format!("{p}.seq_net.blocks.{j}.conv");
                            Ok(ConvBlock {
                                dw: t.get(&format!("{c}.0.weight"))?,
                                dw_b: t.get(&format!("{c}.0.bias"))?,
                                norm: t.get(&format!("{c}.1.weight"))?,
                                up: Lin::load(&t, &format!("{c}.2"), DIM, DIM * 4, true)?,
                                down: Lin::load(&t, &format!("{c}.4"), DIM * 4, DIM, true)?,
                            })
                        })
                        .collect::<Result<_>>()?,
                })
            })
            .collect::<Result<_>>()?;
        let out = widths
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                Ok((
                    t.get(&format!("output.{i}.0.weight"))?,
                    Lin::load(&t, &format!("output.{i}.1"), DIM, b * 4, true)?,
                ))
            })
            .collect::<Result<_>>()?;
        let mut m = Apollo { widths, inp, layers, out, gpu: None };
        if gpu && crate::gpu::available() {
            m.gpu = Some(m.to_gpu());
        }
        Ok(m)
    }

    /// Runs on the processor only, even with a graphics card.
    pub fn processor_only(mut self) -> Apollo {
        self.gpu = None;
        self
    }

    pub fn on_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    fn to_gpu(&self) -> (burn::tensor::Device, Vec<crate::gpu::apollo::Layer>) {
        use crate::gpu::{self, apollo as g, GLin};
        let d = gpu::device();
        // Full precision: its features grow past what half holds.
        let lin = |l: &Lin| GLin::new_in(&l.w, l.b.as_deref(), l.k, l.n, &d, false);
        let layers = self
            .layers
            .iter()
            .map(|l| g::Layer {
                band: g::Roformer {
                    cos: gpu::t2(&l.band.cos, [l.band.cos.len() / HEAD, HEAD], &d),
                    sin: gpu::t2(&l.band.sin, [l.band.sin.len() / HEAD, HEAD], &d),
                    norm: gpu::t1(&l.band.norm, &d),
                    qkv: lin(&l.band.qkv),
                    out: lin(&l.band.out),
                    mlp_norm: gpu::t1(&l.band.mlp_norm, &d),
                    mlp: lin(&l.band.mlp),
                    mlp_out: lin(&l.band.mlp_out),
                },
                seq: l
                    .seq
                    .iter()
                    .map(|c| g::Block {
                        dw: gpu::t3(c.dw.clone(), [DIM, 1, 7], &d),
                        dw_b: gpu::t1(&c.dw_b, &d),
                        norm: gpu::t1(&c.norm, &d),
                        up: lin(&c.up),
                        down: lin(&c.down),
                    })
                    .collect(),
            })
            .collect();
        (d, layers)
    }

    /// Frames `a..b` of `spec` as the network's input, (bands, T, C).
    fn features(&self, spec: &Spec, a: usize, b: usize) -> Vec<f32> {
        let t = b - a;
        let mut lo_of = Vec::with_capacity(BANDS);
        let mut lo = 0;
        for &w in &self.widths {
            lo_of.push(lo);
            lo += w;
        }
        let per: Vec<Vec<f32>> = (0..BANDS)
            .into_par_iter()
            .map(|k| {
                let w = self.widths[k];
                let c = 2 * w + 1;
                let mut v = vec![0.0f32; t * c];
                for f in 0..t {
                    let at = (a + f) * spec.bins + lo_of[k];
                    let col = &spec.data[at..at + w];
                    let p = (col.iter().map(|c| c.norm_sqr()).sum::<f32>() + EPS).sqrt();
                    let row = &mut v[f * c..(f + 1) * c];
                    for (j, z) in col.iter().enumerate() {
                        row[j] = z.re / p;
                        row[w + j] = z.im / p;
                    }
                    row[2 * w] = p.ln();
                }
                let (norm, lin) = &self.inp[k];
                kern::rms_norm(&mut v, c, norm, NORM_EPS);
                lin.run(&v, t)
            })
            .collect();
        per.concat()
    }

    fn layer(&self, l: &Layer, f: &mut Vec<f32>, t: usize) {
        let mut x = kern::swap01(f, BANDS, t, DIM); // frames, bands, C
        l.band.forward(&mut x, t);
        *f = kern::swap01(&x, t, BANDS, DIM);
        for c in &l.seq {
            c.forward(f, t);
        }
    }

    /// The network on frames `a..b`: the repaired spectrum per frame, bin-major.
    fn net(&self, spec: &Spec, a: usize, b: usize) -> Vec<Complex32> {
        let t = b - a;
        let mut f = self.features(spec, a, b);
        match &self.gpu {
            Some((d, layers)) => {
                // Start each chunk from the card's memory tidied: the pool's
                // leftovers otherwise slow later chunks several times.
                d.memory_cleanup();
                let x = crate::gpu::t3(f, [BANDS, t, DIM], d);
                f = crate::gpu::read3(crate::gpu::apollo::Layer::run_all(layers, x));
            }
            None => {
                for l in &self.layers {
                    self.layer(l, &mut f, t);
                }
            }
        }
        let mut out = vec![Complex32::new(0.0, 0.0); t * spec.bins];
        let mut lo = 0;
        for (k, &w) in self.widths.iter().enumerate() {
            let mut x = f[k * t * DIM..(k + 1) * t * DIM].to_vec();
            let (norm, lin) = &self.out[k];
            kern::rms_norm(&mut x, DIM, norm, NORM_EPS);
            let y = lin.run(&x, t); // t x 4w
            for fr in 0..t {
                let r = &y[fr * 4 * w..(fr + 1) * 4 * w];
                for j in 0..w {
                    let sig = |v: f32| 1.0 / (1.0 + (-v).exp());
                    let re = r[j] * sig(r[2 * w + j]);
                    let im = r[w + j] * sig(r[3 * w + j]);
                    out[fr * spec.bins + lo + j] = Complex32::new(re, im);
                }
            }
            lo += w;
        }
        out
    }

    /// Repairs `x`, mono at 44.1 kHz, telling `progress` how far it is
    /// (0..1). Same length back.
    pub fn run(&self, x: &[f32], progress: &dyn Fn(f32) -> bool) -> Result<Vec<f32>> {
        if x.is_empty() {
            return Ok(Vec::new());
        }
        let stft = Stft::new(WIN, HOP, WIN);
        let spec = stft.forward(x);
        let (frames, bins) = (spec.frames, spec.bins);
        let mut out = Spec {
            frames,
            bins,
            data: vec![Complex32::new(0.0, 0.0); frames * bins],
        };
        let mut start = 0;
        while start < frames {
            if !progress(start as f32 / frames as f32) {
                return Err(candle_core::Error::Msg("Cancelled".into()));
            }
            let chunk = if self.gpu.is_some() { GPU_CHUNK } else { CHUNK };
            let end = (start + chunk).min(frames);
            let (a, b) = (start.saturating_sub(MARGIN), (end + MARGIN).min(frames));
            let r = self.net(&spec, a, b);
            out.data[start * bins..end * bins].copy_from_slice(&r[(start - a) * bins..(end - a) * bins]);
            start = end;
        }
        progress(1.0);
        let mut y = stft.inverse(&out);
        y.resize(x.len(), 0.0);
        Ok(y)
    }

    /// The input features and the first layer's output, as (bands, C, T)
    /// tensors (PyTorch's layout), for the fixture check.
    #[doc(hidden)]
    pub fn features_for_test(&self, x: &[f32]) -> Result<(Tensor, Tensor)> {
        let spec = Stft::new(WIN, HOP, WIN).forward(x);
        let t = spec.frames;
        let f0 = self.features(&spec, 0, t);
        let mut f1 = f0.clone();
        self.layer(&self.layers[0], &mut f1, t);
        let as_t = |v: Vec<f32>| -> Result<Tensor> {
            Tensor::from_vec(v, (BANDS, t, DIM), &Device::Cpu)?.transpose(1, 2)?.contiguous()
        };
        Ok((as_t(f0)?, as_t(f1)?))
    }
}
