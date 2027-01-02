// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! SCNet with a mask head (Music Source Separation Training's
//! `scnet_masked`, as the SATB choir splitter uses it): the stereo
//! spectrum (normalised STFT, a learnt embedding per bin added) goes
//! through three sparse down-sampling blocks that cut it into low, middle
//! and high bands at different strides, six dual-path LSTM layers that
//! alternate with a real Fourier transform over time, and three up-sampling
//! blocks back, then a small convolutional head gives each source a complex
//! mask over the mix's spectrum. Plain SCNet ("scnet") has neither the
//! embedding nor the head: the last up-sampling block gives each source's
//! spectrum itself.
//!
//! On the processor through candle, the LSTMs in plain loops, chunks side
//! by side; on the graphics card (`scnet_gpu.rs`) through Burn, sixteen
//! chunks a batch sharing each LSTM step.

use std::path::Path;

use candle_core::{Device, Module, Tensor, D};
use rustfft::num_complex::Complex32;
use serde_json::Value;

use crate::stft::{Spec, Stft};

type R<T> = Result<T, String>;

fn e(x: candle_core::Error) -> String {
    format!("SCNet: {x}")
}

struct W(crate::pth::Tensors);

impl W {
    fn t(&self, name: &str) -> R<Tensor> {
        let a = self.0.get(name).ok_or_else(|| format!("The model file has no {name}."))?;
        Tensor::from_slice(&a.data, a.shape.as_slice(), &Device::Cpu).map_err(e)
    }
    fn count(&self, prefix: &str) -> usize {
        (0..).take_while(|i| self.0.keys().any(|k| k.starts_with(&format!("{prefix}.{i}.")))).count()
    }
}

/// GroupNorm with one group: each item (axis 0) to zero mean and unit
/// variance over everything else, then per channel (axis 1) scaled.
struct Gn {
    g: Tensor,
    b: Tensor,
}

impl Gn {
    fn load(w: &W, p: &str) -> R<Gn> {
        Ok(Gn { g: w.t(&format!("{p}.weight"))?, b: w.t(&format!("{p}.bias"))? })
    }
    fn run(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        let dims = x.dims().to_vec();
        let n = dims[0];
        // Means of means: one running sum over a long chunk's millions of
        // values loses too much to rounding.
        let last = dims[dims.len() - 1];
        let mean = |t: &Tensor| t.reshape((n, (), last))?.mean(2)?.mean_keepdim(1);
        let flat = x.reshape((n, ()))?;
        let m = mean(&flat)?;
        let xc = flat.broadcast_sub(&m)?;
        let v = mean(&xc.sqr()?)?;
        let y = xc.broadcast_div(&(v + 1e-5)?.sqrt()?)?.reshape(dims.as_slice())?;
        let mut shape = vec![1usize; dims.len()];
        shape[1] = dims[1];
        y.broadcast_mul(&self.g.reshape(shape.as_slice())?)?.broadcast_add(&self.b.reshape(shape.as_slice())?)
    }
}

/// A convolution's weight and bias.
struct Conv {
    w: Tensor,
    b: Option<Tensor>,
}

impl Conv {
    fn load(w: &W, p: &str) -> R<Conv> {
        let bn = format!("{p}.bias");
        Ok(Conv { w: w.t(&format!("{p}.weight"))?, b: if w.0.contains_key(&bn) { Some(w.t(&bn)?) } else { None } })
    }
    fn bias(&self, y: Tensor, rank: usize) -> candle_core::Result<Tensor> {
        match &self.b {
            Some(b) => {
                let mut s = vec![1usize; rank];
                s[1] = b.dims()[0];
                y.broadcast_add(&b.reshape(s.as_slice())?)
            }
            None => Ok(y),
        }
    }
    /// (N, C, L), weight (O, C/g, k).
    fn c1(&self, x: &Tensor, pad: usize, stride: usize, groups: usize) -> candle_core::Result<Tensor> {
        let y = x.conv1d(&self.w, pad, stride, 1, groups)?;
        self.bias(y, 3)
    }
    /// (N, C, H, W), weight (O, C, k, k).
    fn c2(&self, x: &Tensor, pad: usize) -> candle_core::Result<Tensor> {
        let y = x.conv2d(&self.w, pad, 1, 1, 1)?;
        self.bias(y, 4)
    }
}

fn swish(x: &Tensor) -> candle_core::Result<Tensor> {
    x * candle_nn::ops::sigmoid(x)?
}

fn glu(x: &Tensor, dim: usize) -> candle_core::Result<Tensor> {
    let n = x.dims()[dim] / 2;
    x.narrow(dim, 0, n)? * candle_nn::ops::sigmoid(&x.narrow(dim, n, n)?)?
}

/// One residual layer of a ConvolutionModule.
struct ConvLayer {
    n1: Gn,
    c1: Conv,
    dw: Conv,
    n2: Gn,
    c2: Conv,
}

struct Band {
    stride: usize,
    kernel: usize,
    down: Conv, // weight (O, C, k, 1)
    layers: Vec<ConvLayer>,
}

struct Sd {
    bands: Vec<Band>,
    global: Conv,
    sr: [f64; 2],
}

struct Lstm {
    wih: [Vec<f32>; 2], // (in, 4H)
    whh: [Vec<f32>; 2], // (H, 4H)
    b: [Vec<f32>; 2],
    h: usize,
    input: usize,
}

impl Lstm {
    fn load(w: &W, p: &str) -> R<Lstm> {
        let tr = |name: &str| -> R<(Vec<f32>, usize, usize)> {
            let a = w.0.get(name).ok_or_else(|| format!("The model file has no {name}."))?;
            let (o, i) = (a.shape[0], a.data.len() / a.shape[0]);
            let mut t = vec![0f32; o * i];
            for r in 0..o {
                for c in 0..i {
                    t[c * o + r] = a.data[r * i + c];
                }
            }
            Ok((t, o, i))
        };
        let one = |s: &str| -> R<(Vec<f32>, Vec<f32>, Vec<f32>, usize, usize)> {
            let (wih, g4, input) = tr(&format!("{p}.weight_ih_l0{s}"))?;
            let (whh, _, _) = tr(&format!("{p}.weight_hh_l0{s}"))?;
            let bi = &w.0.get(&format!("{p}.bias_ih_l0{s}")).ok_or("The model file has no LSTM bias.")?.data;
            let bh = &w.0.get(&format!("{p}.bias_hh_l0{s}")).ok_or("The model file has no LSTM bias.")?.data;
            Ok((wih, whh, bi.iter().zip(bh).map(|(a, b)| a + b).collect(), g4 / 4, input))
        };
        let (a, b, c, h, input) = one("")?;
        let (d, f, g, _, _) = one("_reverse")?;
        Ok(Lstm { wih: [a, d], whh: [b, f], b: [c, g], h, input })
    }

    /// (N, L, in) to (N, L, 2H): forwards, then backwards, side by side.
    /// Plain loops and one matrix product a step: a step's work is small,
    /// so candle's per-operation cost would be most of it.
    fn run(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        use crate::cpu_transformer::mm;
        let (n, l, i) = x.dims3()?;
        let h = self.h;
        let g4 = 4 * h;
        let xv: Vec<f32> = x.flatten_all()?.to_vec1()?;
        let dir = |d: usize| -> Vec<f32> {
            // Every step's input part at once.
            let mut pre = vec![0f32; n * l * g4];
            mm(n * l, g4, i, &xv, i, &self.wih[d], g4, &mut pre, g4, false);
            for r in pre.chunks_mut(g4) {
                for (e, b) in r.iter_mut().zip(&self.b[d]) {
                    *e += b;
                }
            }
            let mut hs = vec![0f32; n * h];
            let mut cs = vec![0f32; n * h];
            let mut g = vec![0f32; n * g4];
            let mut out = vec![0f32; n * l * h];
            for k in 0..l {
                let t = if d == 0 { k } else { l - 1 - k };
                for r in 0..n {
                    g[r * g4..(r + 1) * g4].copy_from_slice(&pre[(r * l + t) * g4..(r * l + t + 1) * g4]);
                }
                mm(n, g4, h, &hs, h, &self.whh[d], g4, &mut g, g4, true);
                for r in 0..n {
                    let gr = &g[r * g4..(r + 1) * g4];
                    for j in 0..h {
                        let ig = sig(gr[j]);
                        let fg = sig(gr[h + j]);
                        let gg = gr[2 * h + j].tanh();
                        let og = sig(gr[3 * h + j]);
                        let c = fg * cs[r * h + j] + ig * gg;
                        cs[r * h + j] = c;
                        let hv = og * c.tanh();
                        hs[r * h + j] = hv;
                        out[(r * l + t) * h + j] = hv;
                    }
                }
            }
            out
        };
        let _ = self.input;
        let (f, b) = rayon::join(|| dir(0), || dir(1));
        let f = Tensor::from_vec(f, (n, l, h), x.device())?;
        let b = Tensor::from_vec(b, (n, l, h), x.device())?;
        Tensor::cat(&[f, b], 2)
    }
}

fn sig(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

struct DualPath {
    norm: [Gn; 2],
    lstm: [Lstm; 2],
    lin: [candle_nn::Linear; 2],
}

pub struct ScNet {
    pub rate: u32,
    pub chunk: usize,
    pub overlap: usize,
    pub sources: Vec<String>,
    n_fft: usize,
    hop: usize,
    pos: Option<Tensor>, // (C, F, 1)
    enc: Vec<Sd>,
    dp: Vec<DualPath>,
    dec: Vec<(Conv, Vec<Conv>)>,
    /// The mask head; without one the network gives the spectra.
    mask: Option<(Conv, Conv)>,
    /// The song is brought to unit loudness for the network, and back.
    normalize: bool,
    /// The same network on the graphics card, if it is to run there.
    gpu: Option<crate::scnet_gpu::GpuScNet>,
}

/// The real Fourier transform over the last axis ("ortho"), and back, as
/// products with tables: `t` samples, `t/2 + 1` bins.
struct Dft {
    fc: Tensor, // (T, M)
    fs: Tensor,
    bc: Tensor, // (M, T)
    bs: Tensor,
}

impl Dft {
    fn new(t: usize) -> candle_core::Result<Dft> {
        let m = t / 2 + 1;
        let s = 1.0 / (t as f64).sqrt();
        let (mut fc, mut fs, mut bc, mut bs) = (vec![0f32; t * m], vec![0f32; t * m], vec![0f32; m * t], vec![0f32; m * t]);
        for n in 0..t {
            for k in 0..m {
                let a = 2.0 * std::f64::consts::PI * ((k * n) % t) as f64 / t as f64;
                let (sn, cs) = a.sin_cos();
                fc[n * m + k] = (cs * s) as f32;
                fs[n * m + k] = (-sn * s) as f32;
                let twice = if k == 0 || (t % 2 == 0 && k == t / 2) { 1.0 } else { 2.0 };
                bc[k * t + n] = (twice * cs * s) as f32;
                bs[k * t + n] = if twice == 1.0 { 0.0 } else { (-twice * sn * s) as f32 };
            }
        }
        let d = &Device::Cpu;
        Ok(Dft {
            fc: Tensor::from_vec(fc, (t, m), d)?,
            fs: Tensor::from_vec(fs, (t, m), d)?,
            bc: Tensor::from_vec(bc, (m, t), d)?,
            bs: Tensor::from_vec(bs, (m, t), d)?,
        })
    }
}

/// (rows, L) times (L, K).
fn mm_last(x: &Tensor, m: &Tensor) -> candle_core::Result<Tensor> {
    let dims = x.dims().to_vec();
    let l = *dims.last().unwrap();
    let rows: usize = dims[..dims.len() - 1].iter().product();
    let mut out = dims.clone();
    *out.last_mut().unwrap() = m.dims()[1];
    x.reshape((rows, l))?.matmul(m)?.reshape(out.as_slice())
}

/// ConvTranspose2d with a (k, 1) kernel and (s, 1) stride along the bins
/// of (C, n, T): each tap a matrix product, the taps laid out `s` apart
/// (side by side when `s == k`, overlapped and summed when `s == 1`).
fn conv_tr(x: &Tensor, c: &Conv, s: usize) -> candle_core::Result<Tensor> {
    let (ci, n, t) = x.dims3()?;
    let (_, o, k) = c.w.dims3()?;
    let flat = x.reshape((ci, n * t))?;
    let taps: Vec<Tensor> = (0..k)
        .map(|j| c.w.narrow(2, j, 1)?.squeeze(2)?.t()?.matmul(&flat)?.reshape((o, n, t)))
        .collect::<candle_core::Result<_>>()?;
    let y = if s == k {
        Tensor::stack(&taps, 2)?.reshape((o, n * k, t))?
    } else if s == 1 {
        let len = n + k - 1;
        let mut acc = Tensor::zeros((o, len, t), candle_core::DType::F32, x.device())?;
        for (j, tp) in taps.iter().enumerate() {
            acc = (acc + tp.pad_with_zeros(1, j, k - 1 - j)?)?;
        }
        acc
    } else {
        candle_core::bail!("an up-sampling stride of {s} with a kernel of {k}")
    };
    match &c.b {
        Some(b) => y.broadcast_add(&b.reshape((o, 1, 1))?),
        None => Ok(y),
    }
}

impl ScNet {
    /// Loads the model at `path` as `spec` describes it; on the graphics
    /// card too if `gpu` and one can be used.
    pub fn load(path: &Path, spec: &Value, gpu: bool) -> R<ScNet> {
        let w = W(crate::pth::read(path)?);
        let us = |k: &str, d: usize| spec[k].as_u64().map(|v| v as usize).unwrap_or(d);
        let strides: Vec<usize> = spec["band_stride"].as_array().map(|a| a.iter().filter_map(|v| v.as_u64()).map(|v| v as usize).collect()).unwrap_or(vec![1, 4, 16]);
        let kernels: Vec<usize> = spec["band_kernel"].as_array().map(|a| a.iter().filter_map(|v| v.as_u64()).map(|v| v as usize).collect()).unwrap_or(vec![3, 4, 16]);
        let sr: Vec<f64> = spec["band_SR"].as_array().map(|a| a.iter().filter_map(|v| v.as_f64()).collect()).unwrap_or(vec![0.175, 0.392, 0.433]);
        let sources: Vec<String> = spec["sources"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if sources.is_empty() || strides.len() != 3 || kernels.len() != 3 || sr.len() < 2 {
            return Err("The model list's SCNet settings are incomplete.".into());
        }
        let n_enc = w.count("encoder");
        let mut enc = Vec::with_capacity(n_enc);
        for i in 0..n_enc {
            let p = format!("encoder.{i}");
            let mut bands = Vec::new();
            for b in 0..3 {
                let cm = format!("{p}.conv_modules.{b}.layers");
                let layers = (0..w.count(&cm))
                    .map(|l| {
                        let q = format!("{cm}.{l}");
                        Ok(ConvLayer {
                            n1: Gn::load(&w, &format!("{q}.0"))?,
                            c1: Conv::load(&w, &format!("{q}.1"))?,
                            dw: Conv::load(&w, &format!("{q}.3"))?,
                            n2: Gn::load(&w, &format!("{q}.4"))?,
                            c2: Conv::load(&w, &format!("{q}.6"))?,
                        })
                    })
                    .collect::<R<Vec<_>>>()?;
                let mut down = Conv::load(&w, &format!("{p}.SDlayer.convs.{b}"))?;
                down.w = down.w.squeeze(3).map_err(e)?;
                bands.push(Band { stride: strides[b], kernel: kernels[b], down, layers });
            }
            enc.push(Sd { bands, global: Conv::load(&w, &format!("{p}.globalconv"))?, sr: [sr[0], sr[1]] });
        }
        let n_dp = w.count("separation_net.dp_modules");
        let mut dp = Vec::with_capacity(n_dp);
        for i in 0..n_dp {
            let p = format!("separation_net.dp_modules.{i}");
            let lin = |j: usize| -> R<candle_nn::Linear> {
                Ok(candle_nn::Linear::new(w.t(&format!("{p}.linear_layers.{j}.weight"))?, Some(w.t(&format!("{p}.linear_layers.{j}.bias"))?)))
            };
            dp.push(DualPath {
                norm: [Gn::load(&w, &format!("{p}.norm_layers.0"))?, Gn::load(&w, &format!("{p}.norm_layers.1"))?],
                lstm: [Lstm::load(&w, &format!("{p}.lstm_layers.0"))?, Lstm::load(&w, &format!("{p}.lstm_layers.1"))?],
                lin: [lin(0)?, lin(1)?],
            });
        }
        let dec = (0..w.count("decoder"))
            .map(|i| {
                let fuse = Conv::load(&w, &format!("decoder.{i}.0.conv"))?;
                let ups = (0..3)
                    .map(|b| {
                        let mut c = Conv::load(&w, &format!("decoder.{i}.1.convtrs.{b}"))?;
                        c.w = c.w.squeeze(3).map_err(e)?;
                        Ok(c)
                    })
                    .collect::<R<Vec<_>>>()?;
                Ok((fuse, ups))
            })
            .collect::<R<Vec<_>>>()?;
        let masked = w.0.contains_key("mask_layer.0.weight");
        let pos = if masked { Some(w.t("pos_embed_f")?.squeeze(0).map_err(e)?) } else { None };
        let gpu = if gpu && crate::gpu::available() {
            Some(crate::scnet_gpu::GpuScNet::load(
                &w.0,
                &strides,
                &kernels,
                [sr[0], sr[1]],
                us("nfft", 4096),
                us("hop_size", 1024),
                sources.len(),
                &crate::gpu::device(),
            )?)
        } else {
            None
        };
        Ok(ScNet {
            gpu,
            rate: us("sample_rate", 44_100) as u32,
            chunk: us("chunk_size", 88_200),
            overlap: us("num_overlap", 4).max(1),
            sources,
            n_fft: us("nfft", 4096),
            hop: us("hop_size", 1024),
            pos,
            enc,
            dp,
            dec,
            mask: if masked { Some((Conv::load(&w, "mask_layer.0")?, Conv::load(&w, "mask_layer.2")?)) } else { None },
            normalize: spec["normalize"].as_bool().unwrap_or(false),
        })
    }

    /// A sparse down-sampling block on (C, F, T): the blocks' output, the
    /// skip, each band's length after and before.
    fn sd(&self, s: &Sd, x: &Tensor) -> candle_core::Result<(Tensor, Tensor, Vec<usize>, Vec<usize>)> {
        let (_, f, t) = x.dims3()?;
        let a = (f as f64 * s.sr[0]).ceil() as usize;
        let b = (f as f64 * (s.sr[0] + s.sr[1])).ceil() as usize;
        let splits = [(0, a), (a, b), (b, f)];
        let mut outs = Vec::new();
        let mut orig = Vec::new();
        for (band, (lo, hi)) in s.bands.iter().zip(splits) {
            let len = hi - lo;
            orig.push(len);
            let tp = if band.stride == 1 { band.kernel - 1 } else { (band.stride - len % band.stride) % band.stride };
            let (pl, pr) = (tp / 2, tp - tp / 2);
            // (C, F, T) to (T, C, F): a 1-D convolution along the bins.
            let xb = x.narrow(1, lo, len)?.pad_with_zeros(1, pl, pr)?.permute((2, 0, 1))?.contiguous()?;
            let y = band.down.c1(&xb, 0, band.stride, 1)?; // T, O, F'
            let (_, o, fp) = y.dims3()?;
            // Along time per bin: (F', O, T).
            let mut z = y.permute((2, 1, 0))?.contiguous()?;
            for l in &band.layers {
                let h = l.c1.c1(&l.n1.run(&z)?, 1, 1, 1)?;
                let h = glu(&h, 1)?;
                let hid = h.dims()[1];
                let h = l.dw.c1(&h, 1, 1, hid)?;
                let h = swish(&l.n2.run(&h)?)?;
                z = (z + l.c2.c1(&h, 0, 1, 1)?)?;
            }
            let z = z.gelu_erf()?.permute((1, 0, 2))?; // O, F', T
            let _ = (o, fp, t);
            outs.push(z);
        }
        let lengths = outs.iter().map(|z| z.dims()[1]).collect();
        let full = Tensor::cat(&outs, 1)?.contiguous()?;
        let out = s.global.c2(&full.unsqueeze(0)?, 1)?.squeeze(0)?;
        Ok((out, full, lengths, orig))
    }

    fn dual_path(&self, d: &DualPath, x: &Tensor) -> candle_core::Result<Tensor> {
        let (c, f, t) = x.dims3()?;
        // Across bins, each frame a sequence.
        let y = d.norm[0].run(&x.unsqueeze(0)?)?.squeeze(0)?;
        let y = y.permute((2, 1, 0))?.contiguous()?; // T, F, C
        let y = d.lin[0].forward(&d.lstm[0].run(&y)?)?; // T, F, C
        let x = (y.permute((2, 1, 0))? + x)?;
        // Across frames, each bin a sequence.
        let y = d.norm[1].run(&x.unsqueeze(0)?)?.squeeze(0)?;
        let y = y.permute((1, 2, 0))?.contiguous()?; // F, T, C
        let y = d.lin[1].forward(&d.lstm[1].run(&y)?)?;
        let _ = (c, f, t);
        y.permute((2, 0, 1))? + x
    }

    /// One chunk: each source's (left, right).
    pub fn chunk(&self, l: &[f32], r: &[f32]) -> R<Vec<[Vec<f32>; 2]>> {
        self.chunk_inner(l, r, &mut |_, _| {}).map_err(e)
    }

    pub(crate) fn chunk_inner(
        &self,
        l: &[f32],
        r: &[f32],
        rec: &mut dyn FnMut(&str, &Tensor),
    ) -> candle_core::Result<Vec<[Vec<f32>; 2]>> {
        let len = l.len();
        let hop = self.hop;
        let mut pad = hop - len % hop;
        if (len + pad) / hop % 2 == 0 {
            pad += hop;
        }
        // (Plain SCNet was trained on frames with no window.)
        let stft = if self.mask.is_some() { Stft::new(self.n_fft, hop, self.n_fft) } else { Stft::flat(self.n_fft, hop) };
        let padded = |x: &[f32]| {
            let mut v = x.to_vec();
            v.resize(len + pad, 0.0);
            v
        };
        let (sl, sr) = rayon::join(|| stft.forward(&padded(l)), || stft.forward(&padded(r)));
        let (t, f) = (sl.frames, sl.bins);
        let norm = 1.0 / (self.n_fft as f32).sqrt();
        // (4, F, T): left re, left im, right re, right im.
        let mut v = vec![0f32; 4 * f * t];
        for (side, s) in [&sl, &sr].iter().enumerate() {
            for fr in 0..t {
                for k in 0..f {
                    let c = s.data[fr * f + k];
                    v[((side * 2) * f + k) * t + fr] = c.re * norm;
                    v[((side * 2 + 1) * f + k) * t + fr] = c.im * norm;
                }
            }
        }
        let x = Tensor::from_vec(v, (4, f, t), &Device::Cpu)?;
        let mut x = match &self.pos {
            Some(p) => x.broadcast_add(&p.narrow(1, 0, f)?)?,
            None => x,
        };
        rec("input", &x);
        let mut skips = Vec::new();
        for (i, s) in self.enc.iter().enumerate() {
            let (o, skip, lens, orig) = self.sd(s, &x)?;
            rec(&format!("enc{i}"), &o);
            skips.push((skip, lens, orig));
            x = o;
        }
        let tt = x.dims()[2];
        let dft = Dft::new(tt)?;
        for (i, d) in self.dp.iter().enumerate() {
            x = self.dual_path(d, &x)?;
            x = if i % 2 == 0 {
                let re = mm_last(&x, &dft.fc)?;
                let im = mm_last(&x, &dft.fs)?;
                Tensor::cat(&[re, im], 0)?
            } else {
                let c = x.dims()[0] / 2;
                (mm_last(&x.narrow(0, 0, c)?, &dft.bc)? + mm_last(&x.narrow(0, c, c)?, &dft.bs)?)?
            };
        }
        rec("separation", &x);
        for (di, (fuse, ups)) in self.dec.iter().enumerate() {
            let (skip, lens, orig) = skips.pop().unwrap();
            let y = (x + skip)?;
            let y = Tensor::cat(&[&y, &y], 0)?;
            let y = glu(&fuse.c2(&y.unsqueeze(0)?, 1)?.squeeze(0)?, 0)?;
            rec(&format!("fuse{di}"), &y);
            let mut outs = Vec::new();
            let mut at = 0;
            for (b, up) in ups.iter().enumerate() {
                let n = if b == 2 { y.dims()[1] - at } else { lens[b] };
                let xb = y.narrow(1, at, n)?; // C, n, T
                at += n;
                let o = conv_tr(&xb, up, self.enc[0].bands[b].stride)?; // O, n', T
                let cur = o.dims()[1];
                let dist = orig[b].abs_diff(cur) / 2;
                outs.push(o.narrow(1, dist, orig[b])?);
            }
            x = Tensor::cat(&outs, 1)?.contiguous()?;
            rec(&format!("up{di}"), &x);
        }
        // 4S, F, T.
        let m = match &self.mask {
            Some((a, b)) => b.c2(&a.c2(&x.unsqueeze(0)?, 1)?.gelu_erf()?, 0)?.tanh()?.squeeze(0)?,
            None => x,
        };
        rec("mask", &m);
        let m: Vec<f32> = m.flatten_all()?.to_vec1()?;
        let specs = [&sl, &sr];
        let mut out = Vec::with_capacity(self.sources.len());
        for s in 0..self.sources.len() {
            let sides: Vec<Vec<f32>> = {
                use rayon::prelude::*;
                (0..2usize)
                    .into_par_iter()
                    .map(|side| {
                        let (cr, ci) = ((s * 4 + side * 2) * f * t, (s * 4 + side * 2 + 1) * f * t);
                        let mut data = vec![Complex32::new(0.0, 0.0); t * f];
                        for fr in 0..t {
                            for k in 0..f {
                                let mk = Complex32::new(m[cr + k * t + fr], m[ci + k * t + fr]);
                                data[fr * f + k] = if self.mask.is_some() { specs[side].data[fr * f + k] * mk } else { mk / norm };
                            }
                        }
                        let mut y = stft.inverse(&Spec { frames: t, bins: f, data });
                        y.truncate(len);
                        y
                    })
                    .collect()
            };
            let mut it = sides.into_iter();
            out.push([it.next().unwrap(), it.next().unwrap()]);
        }
        let _ = D::Minus1;
        Ok(out)
    }

    /// Whether the network runs on the graphics card.
    pub fn on_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// Chunks (each its left and right) on the graphics card, in one batch.
    #[cfg(test)]
    pub(crate) fn chunks_on_gpu(&self, chunks: &[[Vec<f32>; 2]]) -> Option<R<Vec<Vec<[Vec<f32>; 2]>>>> {
        self.gpu.as_ref().map(|g| g.chunks(chunks))
    }

    pub fn run(&self, l: &[f32], r: &[f32], progress: &dyn Fn(f32) -> bool) -> R<Vec<[Vec<f32>; 2]>> {
        if !self.normalize {
            return self.split(l, r, progress);
        }
        // By the mean and the spread of its mono sum, as it was trained.
        let n = l.len().max(2) as f64;
        let mono = || l.iter().zip(r).map(|(a, b)| (*a as f64 + *b as f64) * 0.5);
        let mean = mono().sum::<f64>() / n;
        let std = (mono().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n).sqrt().max(1e-8);
        let (mean, std) = (mean as f32, std as f32);
        let to = |x: &[f32]| x.iter().map(|v| (v - mean) / std).collect::<Vec<f32>>();
        let mut out = self.split(&to(l), &to(r), progress)?;
        for side in out.iter_mut().flatten() {
            side.iter_mut().for_each(|v| *v *= std);
        }
        Ok(out)
    }

    fn split(&self, l: &[f32], r: &[f32], progress: &dyn Fn(f32) -> bool) -> R<Vec<[Vec<f32>; 2]>> {
        if let Some(g) = &self.gpu {
            // Sixteen chunks a batch: the LSTM steps cost the card about
            // the same for sixteen as for one. Long chunks go fewer at a
            // time: sixteen of 11 s overfill a 12 GB card, which then runs
            // five times slower, and four are as fast as eight. A card that
            // runs out of room hands the whole job to the processor.
            let fits = (4 * 485_100 / self.chunk.max(1)).clamp(1, 16);
            let batch = std::env::var("AF2_SCNET_BATCH").ok().and_then(|v| v.parse().ok()).unwrap_or(fits).max(1);
            let quiet = std::panic::take_hook();
            std::panic::set_hook(Box::new(|_| {}));
            let tried = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::demix::demix_batched(l, r, self.chunk, self.overlap, self.sources.len(), batch, &|c| g.chunks(c), progress)
            }));
            std::panic::set_hook(quiet);
            match tried {
                Ok(r) => return r,
                Err(_) => eprintln!("The graphics card ran out of room: finishing on the processor."),
            }
        }
        // Chunks side by side, a core each, rather than each spread thin.
        let threads = rayon::current_num_threads().clamp(1, 16);
        crate::demix::demix_with(l, r, self.chunk, self.overlap, self.sources.len(), threads, &|a, b| self.chunk(a, b), progress)
    }
}
