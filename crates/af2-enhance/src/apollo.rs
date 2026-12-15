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
/// Attention heads; the feature width (256 in the original, 384 in the
/// universal model) is read from the weights.
const HEADS: usize = 8;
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
    dim: usize,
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
    dim: usize,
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
    /// The feature width.
    dim: usize,
    widths: Vec<usize>,
    inp: Vec<(Vec<f32>, Lin)>,
    layers: Vec<Layer>,
    out: Vec<(Vec<f32>, Lin)>,
    /// The six layers on the graphics card, when there is one.
    gpu: Option<(burn::tensor::Device, Vec<crate::gpu::apollo::Layer>)>,
}

/// Frames worked on at once on the graphics card: twice the earlier 1500,
/// which halves the time (each chunk's fixed cost on the card is paid half
/// as often) with the same output, bit for bit, as the margins cover
/// what the layers look at. A card that runs out of memory at this size
/// goes on at [`GPU_CHUNK_SMALL`].
const GPU_CHUNK: usize = 3000;
const GPU_CHUNK_SMALL: usize = 1500;

impl Roformer {
    /// `x` is (frames, bands, C), in place.
    fn forward(&self, x: &mut Vec<f32>, frames: usize) {
        let (dim, head) = (self.dim, self.dim / HEADS);
        let rows = frames * BANDS;
        let mut h = x.clone();
        kern::rms_norm(&mut h, dim, &self.norm, NORM_EPS);
        let qkv = self.qkv.run(&h, rows); // rows x 3C: per head q, k, v
        let mut att = vec![0.0f32; rows * dim];
        let scale = 1.0 / (head as f32).sqrt();
        att.par_chunks_mut(BANDS * dim).enumerate().for_each(|(f, o)| {
            let base = &qkv[f * BANDS * dim * 3..(f + 1) * BANDS * dim * 3];
            let mut q = vec![0.0f32; BANDS * head];
            let mut k = vec![0.0f32; BANDS * head];
            let mut v = vec![0.0f32; BANDS * head];
            let mut p = vec![0.0f32; BANDS];
            for hd in 0..HEADS {
                for l in 0..BANDS {
                    let src = &base[l * dim * 3 + hd * head * 3..l * dim * 3 + (hd + 1) * head * 3];
                    for d in (0..head).step_by(2) {
                        let (c, s) = (self.cos[l * head + d], self.sin[l * head + d]);
                        let (q0, q1) = (src[d], src[d + 1]);
                        q[l * head + d] = q0 * c - q1 * s;
                        q[l * head + d + 1] = q1 * c + q0 * s;
                        let (k0, k1) = (src[head + d], src[head + d + 1]);
                        k[l * head + d] = k0 * c - k1 * s;
                        k[l * head + d + 1] = k1 * c + k0 * s;
                    }
                    v[l * head..(l + 1) * head].copy_from_slice(&src[2 * head..3 * head]);
                }
                for l in 0..BANDS {
                    let ql = &q[l * head..(l + 1) * head];
                    let mut top = f32::MIN;
                    for m in 0..BANDS {
                        let km = &k[m * head..(m + 1) * head];
                        let s = ql.iter().zip(km).map(|(a, b)| a * b).sum::<f32>() * scale;
                        p[m] = s;
                        top = top.max(s);
                    }
                    let mut sum = 0.0;
                    for e in p.iter_mut() {
                        *e = (*e - top).exp();
                        sum += *e;
                    }
                    let dst = &mut o[l * dim + hd * head..l * dim + (hd + 1) * head];
                    dst.fill(0.0);
                    for m in 0..BANDS {
                        let w = p[m] / sum;
                        for (d, vm) in dst.iter_mut().zip(&v[m * head..(m + 1) * head]) {
                            *d += w * vm;
                        }
                    }
                }
            }
        });
        let o = self.out.run(&att, rows);
        kern::add(x, &o);
        let mut h = x.clone();
        kern::rms_norm(&mut h, dim, &self.mlp_norm, NORM_EPS);
        let m = self.mlp.run(&h, rows); // rows x 8C
        let half = dim * 4;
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
        let dim = self.dim;
        let rows = BANDS * frames;
        let mut y = kern::depthwise_time(x, BANDS, frames, dim, &self.dw, 7, &self.dw_b);
        kern::rms_norm(&mut y, dim, &self.norm, NORM_EPS);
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
        let dim = t.0.get("BN.0.1.bias").map(|b| b.elem_count()).unwrap_or(256);
        let inp = widths
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                Ok((
                    t.get(&format!("BN.{i}.0.weight"))?,
                    Lin::load(&t, &format!("BN.{i}.1"), b * 2 + 1, dim, true)?,
                ))
            })
            .collect::<Result<_>>()?;
        let layers = (0..LAYERS)
            .map(|i| {
                let p = format!("net.{i}");
                let r = format!("{p}.band_net");
                Ok(Layer {
                    band: Roformer {
                        dim,
                        cos: t.get(&format!("{r}.cos_freq"))?,
                        sin: t.get(&format!("{r}.sin_freq"))?,
                        norm: t.get(&format!("{r}.input_norm.weight"))?,
                        qkv: Lin::load(&t, &format!("{r}.weight"), dim, dim * 3, false)?,
                        out: Lin::load(&t, &format!("{r}.output"), dim, dim, false)?,
                        mlp_norm: t.get(&format!("{r}.MLP.0.weight"))?,
                        mlp: Lin::load(&t, &format!("{r}.MLP.1"), dim, dim * 8, false)?,
                        mlp_out: Lin::load(&t, &format!("{r}.MLP_output"), dim * 4, dim, false)?,
                    },
                    seq: (0..3)
                        .map(|j| {
                            let c = format!("{p}.seq_net.blocks.{j}.conv");
                            Ok(ConvBlock {
                                dim,
                                dw: t.get(&format!("{c}.0.weight"))?,
                                dw_b: t.get(&format!("{c}.0.bias"))?,
                                norm: t.get(&format!("{c}.1.weight"))?,
                                up: Lin::load(&t, &format!("{c}.2"), dim, dim * 4, true)?,
                                down: Lin::load(&t, &format!("{c}.4"), dim * 4, dim, true)?,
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
                    Lin::load(&t, &format!("output.{i}.1"), dim, b * 4, true)?,
                ))
            })
            .collect::<Result<_>>()?;
        let mut m = Apollo { dim, widths, inp, layers, out, gpu: None };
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
                    cos: gpu::t2(&l.band.cos, [l.band.cos.len() / (self.dim / HEADS), self.dim / HEADS], &d),
                    sin: gpu::t2(&l.band.sin, [l.band.sin.len() / (self.dim / HEADS), self.dim / HEADS], &d),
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
                        dw: gpu::t3(c.dw.clone(), [self.dim, 1, 7], &d),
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
        let mut x = kern::swap01(f, BANDS, t, self.dim); // frames, bands, C
        l.band.forward(&mut x, t);
        *f = kern::swap01(&x, t, BANDS, self.dim);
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
                let x = crate::gpu::t3(f, [BANDS, t, self.dim], d);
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
            let mut x = f[k * t * self.dim..(k + 1) * t * self.dim].to_vec();
            let (norm, lin) = &self.out[k];
            kern::rms_norm(&mut x, self.dim, norm, NORM_EPS);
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
        let chunk = if self.gpu.is_some() { GPU_CHUNK } else { CHUNK };
        self.run_in(x, chunk, progress)
    }

    /// [`Apollo::run`], `chunk` frames at a time.
    pub(crate) fn run_in(&self, x: &[f32], mut chunk: usize, progress: &dyn Fn(f32) -> bool) -> Result<Vec<f32>> {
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
            let end = (start + chunk).min(frames);
            let (a, b) = (start.saturating_sub(MARGIN), (end + MARGIN).min(frames));
            let r = if self.gpu.is_some() && chunk > GPU_CHUNK_SMALL {
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.net(&spec, a, b))) {
                    Ok(r) => r,
                    // Out of the card's memory: the rest in smaller chunks.
                    Err(_) => {
                        if let Some((d, _)) = &self.gpu {
                            d.memory_cleanup();
                        }
                        chunk = GPU_CHUNK_SMALL;
                        continue;
                    }
                }
            } else {
                self.net(&spec, a, b)
            };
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
            Tensor::from_vec(v, (BANDS, t, self.dim), &Device::Cpu)?.transpose(1, 2)?.contiguous()
        };
        Ok((as_t(f0)?, as_t(f1)?))
    }
}
