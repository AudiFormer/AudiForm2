// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! AP-BWE (Ye-Xin Lu et al., "Towards High-Quality and Efficient Speech
//! Bandwidth Extension with Parallel Amplitude and Phase Prediction";
//! code and weights MIT): rebuilds the top of a band-limited recording
//! (8, 12, 16 or 24 kHz rate) up to 48 kHz. Fast, made for speech.
//!
//! The network: log-amplitude and phase spectra each go through a
//! convolution and eight ConvNeXt blocks, the two paths feeding each other
//! before every block; the amplitude comes out as a correction to the
//! input's, the phase as the angle of a predicted (real, imaginary) pair.
//! Written for AudiForm 2 from the paper and its published model layout,
//! so the published weights load as they are.

use candle_core::{DType, Device, Module, Result, Tensor, D};
use candle_nn::{Conv1d, Conv1dConfig, LayerNorm, Linear, VarBuilder};
use rustfft::num_complex::Complex32;

use crate::stft::{Spec, Stft};

/// The frame the models were trained with (48 kHz).
pub const N_FFT: usize = 1024;
pub const HOP: usize = 80;
pub const WIN: usize = 320;
const CHANNELS: usize = 512;
const LAYERS: usize = 8;
/// Frames on either side of a chunk that only feed its edges (the
/// network reaches 27 frames each way).
const MARGIN: usize = 64;
/// Frames worked on at once.
const CHUNK: usize = 2048;

struct Block {
    dwconv: Conv1d,
    norm: LayerNorm,
    pw1: Linear,
    pw2: Linear,
    gamma: Tensor,
}

impl Block {
    fn load(vb: VarBuilder) -> Result<Block> {
        let cfg = Conv1dConfig {
            padding: 3,
            groups: CHANNELS,
            ..Default::default()
        };
        Ok(Block {
            dwconv: candle_nn::conv1d(CHANNELS, CHANNELS, 7, cfg, vb.pp("dwconv"))?,
            norm: candle_nn::layer_norm(CHANNELS, 1e-6, vb.pp("norm"))?,
            pw1: candle_nn::linear(CHANNELS, CHANNELS * 3, vb.pp("pwconv1"))?,
            pw2: candle_nn::linear(CHANNELS * 3, CHANNELS, vb.pp("pwconv2"))?,
            gamma: vb.get(CHANNELS, "gamma")?,
        })
    }

    /// `x` is (1, C, T).
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let y = self.dwconv.forward(x)?.transpose(1, 2)?;
        let y = self.norm.forward(&y)?;
        let y = self.pw2.forward(&self.pw1.forward(&y)?.gelu_erf()?)?;
        let y = y.broadcast_mul(&self.gamma)?.transpose(1, 2)?;
        x + y
    }
}

pub struct ApBwe {
    pre_mag: Conv1d,
    pre_pha: Conv1d,
    norm_pre_mag: LayerNorm,
    norm_pre_pha: LayerNorm,
    mag: Vec<Block>,
    pha: Vec<Block>,
    norm_post_mag: LayerNorm,
    norm_post_pha: LayerNorm,
    post_mag: Linear,
    post_pha_r: Linear,
    post_pha_i: Linear,
    device: Device,
    /// The network on the graphics card, when there is one.
    gpu: Option<crate::gpu::apbwe::Net>,
}

/// Builds the graphics card's copy of the network from the weights.
fn to_gpu(t: &std::collections::HashMap<String, Tensor>) -> Result<crate::gpu::apbwe::Net> {
    use crate::gpu::{self, apbwe as g, GLin};
    let d = gpu::device();
    let v = |name: &str| -> Result<Vec<f32>> {
        t.get(name)
            .ok_or_else(|| candle_core::Error::Msg(format!("AP-BWE: no weight {name}")))?
            .flatten_all()?
            .to_vec1()
    };
    let bins = N_FFT / 2 + 1;
    let lin = |p: &str, k: usize, n: usize| -> Result<GLin> {
        Ok(GLin::new(&v(&format!("{p}.weight"))?, Some(&v(&format!("{p}.bias"))?), k, n, &d))
    };
    let norm = |p: &str| -> Result<g::Norm> {
        Ok(g::Norm {
            w: gpu::t1(&v(&format!("{p}.weight"))?, &d),
            b: gpu::t1(&v(&format!("{p}.bias"))?, &d),
        })
    };
    let pre = |p: &str| -> Result<(burn::tensor::Tensor<3>, burn::tensor::Tensor<1>)> {
        Ok((
            gpu::t3(v(&format!("{p}.weight"))?, [CHANNELS, bins, 7], &d),
            gpu::t1(&v(&format!("{p}.bias"))?, &d),
        ))
    };
    let blocks = |p: &str| -> Result<Vec<g::Block>> {
        (0..LAYERS)
            .map(|i| {
                let b = format!("{p}.{i}");
                Ok(g::Block {
                    dw: gpu::t3(v(&format!("{b}.dwconv.weight"))?, [CHANNELS, 1, 7], &d),
                    dw_b: gpu::t1(&v(&format!("{b}.dwconv.bias"))?, &d),
                    norm: norm(&format!("{b}.norm"))?,
                    pw1: lin(&format!("{b}.pwconv1"), CHANNELS, CHANNELS * 3)?,
                    pw2: lin(&format!("{b}.pwconv2"), CHANNELS * 3, CHANNELS)?,
                    gamma: gpu::t1(&v(&format!("{b}.gamma"))?, &d),
                })
            })
            .collect()
    };
    Ok(g::Net {
        pre_mag: pre("conv_pre_mag")?,
        pre_pha: pre("conv_pre_pha")?,
        norm_pre_mag: norm("norm_pre_mag")?,
        norm_pre_pha: norm("norm_pre_pha")?,
        mag: blocks("convnext_mag")?,
        pha: blocks("convnext_pha")?,
        norm_post_mag: norm("norm_post_mag")?,
        norm_post_pha: norm("norm_post_pha")?,
        post_mag: lin("linear_post_mag", CHANNELS, bins)?,
        post_pha_r: lin("linear_post_pha_r", CHANNELS, bins)?,
        post_pha_i: lin("linear_post_pha_i", CHANNELS, bins)?,
    })
}

/// A (1, C, T) tensor through a layer norm over C.
fn norm_c(n: &LayerNorm, x: &Tensor) -> Result<Tensor> {
    n.forward(&x.transpose(1, 2)?)?.transpose(1, 2)
}

impl ApBwe {
    /// Loads the weights in `path` (a `.safetensors` file).
    pub fn load(path: &std::path::Path) -> Result<ApBwe> {
        Self::load_with(path, true)
    }

    /// [`ApBwe::load`], using the graphics card only if `gpu` (and one
    /// can be used).
    pub fn load_with(path: &std::path::Path, gpu: bool) -> Result<ApBwe> {
        let device = Device::Cpu;
        let tensors = crate::read_weights(path, None)?;
        let gpu = if gpu && crate::gpu::available() { Some(to_gpu(&tensors)?) } else { None };
        let vb = VarBuilder::from_tensors(tensors, DType::F32, &device);
        let bins = N_FFT / 2 + 1;
        let cfg = Conv1dConfig {
            padding: 3,
            ..Default::default()
        };
        Ok(ApBwe {
            pre_mag: candle_nn::conv1d(bins, CHANNELS, 7, cfg, vb.pp("conv_pre_mag"))?,
            pre_pha: candle_nn::conv1d(bins, CHANNELS, 7, cfg, vb.pp("conv_pre_pha"))?,
            norm_pre_mag: candle_nn::layer_norm(CHANNELS, 1e-6, vb.pp("norm_pre_mag"))?,
            norm_pre_pha: candle_nn::layer_norm(CHANNELS, 1e-6, vb.pp("norm_pre_pha"))?,
            mag: (0..LAYERS)
                .map(|i| Block::load(vb.pp(format!("convnext_mag.{i}"))))
                .collect::<Result<_>>()?,
            pha: (0..LAYERS)
                .map(|i| Block::load(vb.pp(format!("convnext_pha.{i}"))))
                .collect::<Result<_>>()?,
            norm_post_mag: candle_nn::layer_norm(CHANNELS, 1e-6, vb.pp("norm_post_mag"))?,
            norm_post_pha: candle_nn::layer_norm(CHANNELS, 1e-6, vb.pp("norm_post_pha"))?,
            post_mag: candle_nn::linear(CHANNELS, bins, vb.pp("linear_post_mag"))?,
            post_pha_r: candle_nn::linear(CHANNELS, bins, vb.pp("linear_post_pha_r"))?,
            post_pha_i: candle_nn::linear(CHANNELS, bins, vb.pp("linear_post_pha_i"))?,
            device,
            gpu,
        })
    }

    /// Runs on the processor only, even with a graphics card.
    pub fn processor_only(mut self) -> ApBwe {
        self.gpu = None;
        self
    }

    pub fn on_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// The network on (1, bins, T) log-amplitude and phase: the wide-band
    /// log-amplitude, and the phase's (real, imaginary) pair, each (T, bins).
    fn net(&self, mag: &Tensor, pha: &Tensor) -> Result<(Tensor, Tensor, Tensor)> {
        let mut xm = norm_c(&self.norm_pre_mag, &self.pre_mag.forward(mag)?)?;
        let mut xp = norm_c(&self.norm_pre_pha, &self.pre_pha.forward(pha)?)?;
        for (bm, bp) in self.mag.iter().zip(&self.pha) {
            xm = (&xm + &xp)?;
            xp = (&xp + &xm)?;
            xm = bm.forward(&xm)?;
            xp = bp.forward(&xp)?;
        }
        let xm = self.norm_post_mag.forward(&xm.transpose(1, 2)?)?;
        let mag_wb = (mag.transpose(1, 2)? + self.post_mag.forward(&xm)?)?;
        let xp = self.norm_post_pha.forward(&xp.transpose(1, 2)?)?;
        let r = self.post_pha_r.forward(&xp)?;
        let i = self.post_pha_i.forward(&xp)?;
        Ok((mag_wb.squeeze(0)?, r.squeeze(0)?, i.squeeze(0)?))
    }

    /// Widens `x`, mono at 48 kHz whose sound stops where the model was
    /// trained for, telling `progress` how far it is (0..1; it answers false to stop). Same length back.
    pub fn run(&self, x: &[f32], progress: &dyn Fn(f32) -> bool) -> Result<Vec<f32>> {
        if x.is_empty() {
            return Ok(Vec::new());
        }
        let stft = Stft::new(N_FFT, HOP, WIN);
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
            let end = (start + CHUNK).min(frames);
            let (a, b) = (start.saturating_sub(MARGIN), (end + MARGIN).min(frames));
            let n = b - a;
            let mut mag = vec![0.0f32; bins * n];
            let mut pha = vec![0.0f32; bins * n];
            for t in 0..n {
                for k in 0..bins {
                    let c = spec.data[(a + t) * bins + k];
                    mag[k * n + t] = (c.norm() + 1e-4).ln();
                    pha[k * n + t] = c.im.atan2(c.re);
                }
            }
            let (m, r, i) = match &self.gpu {
                Some(g) => {
                    let d = crate::gpu::device();
                    let (m, r, i) = g.forward(
                        crate::gpu::t3(mag, [1, bins, n], &d),
                        crate::gpu::t3(pha, [1, bins, n], &d),
                    );
                    let rows = |t: burn::tensor::Tensor<3>| -> Vec<Vec<f32>> {
                        crate::gpu::read3(t).chunks(bins).map(|r| r.to_vec()).collect()
                    };
                    (rows(m), rows(r), rows(i))
                }
                None => {
                    let mag = Tensor::from_vec(mag, (1, bins, n), &self.device)?;
                    let pha = Tensor::from_vec(pha, (1, bins, n), &self.device)?;
                    let (m, r, i) = self.net(&mag, &pha)?;
                    (m.to_vec2::<f32>()?, r.to_vec2::<f32>()?, i.to_vec2::<f32>()?)
                }
            };
            for t in start..end {
                let row = t - a;
                for k in 0..bins {
                    let amp = m[row][k].exp();
                    let ph = i[row][k].atan2(r[row][k]);
                    out.data[t * bins + k] = Complex32::new(amp * ph.cos(), amp * ph.sin());
                }
            }
            start = end;
        }
        progress(1.0);
        let mut y = stft.inverse(&out);
        y.resize(x.len(), 0.0);
        Ok(y)
    }
}

/// Used by the tests and the fixture check: the network alone on a
/// (bins, T) log-amplitude and phase.
#[doc(hidden)]
pub fn net_for_test(m: &ApBwe, mag: &Tensor, pha: &Tensor) -> Result<(Tensor, Tensor)> {
    let (mw, r, i) = m.net(&mag.unsqueeze(0)?, &pha.unsqueeze(0)?)?;
    let _ = D::Minus1;
    let ph: Vec<Vec<f32>> = {
        let (r, i) = (r.to_vec2::<f32>()?, i.to_vec2::<f32>()?);
        r.iter()
            .zip(&i)
            .map(|(r, i)| r.iter().zip(i).map(|(r, i)| i.atan2(*r)).collect())
            .collect()
    };
    let t = ph.len();
    let bins = ph.first().map_or(0, |r| r.len());
    let flat: Vec<f32> = ph.into_iter().flatten().collect();
    Ok((mw.t()?, Tensor::from_vec(flat, (t, bins), &m.device)?.t()?))
}
