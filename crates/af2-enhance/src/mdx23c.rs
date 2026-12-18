// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! MDX23C (TFC-TDF-Net v3, from Kim, Jung and others' work on the Sound
//! Demixing Challenge 2023), the network behind the multi-drum splitters:
//! a drum track in, one stereo stem per drum (kick, snare, toms, hi-hat,
//! cymbals) out.
//!
//! The network: the stereo spectrum (2048-point frames, 512 apart, the
//! lowest 1024 bins) is cut into 4 sub-bands stacked as channels, then a
//! U-Net of 5 scales. Each scale is two blocks of a 3x3 convolution, a
//! small two-layer net across frequency (the "TDF" part), and another 3x3
//! convolution, every layer preceded by instance normalisation and GELU.
//! The result, multiplied by the first layer's output, becomes each
//! stem's complex spectrum. Written for AudiForm 2 from the published
//! layout, so the published weights load as they are. It runs on the
//! processor through `candle`, the 3x3 convolutions as nine matrix
//! products each over shifted views of the input.

use std::collections::HashMap;

use candle_core::{DType, Device, Result, Tensor};

use crate::stft::{Spec, Stft};

pub const RATE: u32 = 44_100;
const N_FFT: usize = 2048;
const HOP: usize = 512;
/// Bins the network sees (of 1025; the top one is left silent).
const DIM_F: usize = 1024;
const SUBBANDS: usize = 4;
/// One run of the network: 1024 frames, about 11.9 s.
pub const CHUNK: usize = HOP * (1024 - 1);
const OVERLAP: usize = 2;
const EPS: f64 = 1e-5;

struct Norm {
    w: Vec<f32>,
    b: Vec<f32>,
}

impl Norm {
    /// Instance normalisation (each channel over the whole plane, with
    /// its scale and shift), then GELU, in one pass per channel. `x` is
    /// (C, H, W).
    fn act(&self, x: &Tensor) -> Result<Tensor> {
        use rayon::prelude::*;
        let (c, h, w) = x.dims3()?;
        let mut v: Vec<f32> = x.flatten_all()?.to_vec1()?;
        let n = h * w;
        v.par_chunks_mut(n).enumerate().for_each(|(k, p)| {
            let (mut s, mut s2) = (0.0f64, 0.0f64);
            for &a in p.iter() {
                s += a as f64;
            }
            let mean = s / n as f64;
            for &a in p.iter() {
                let d = a as f64 - mean;
                s2 += d * d;
            }
            let inv = 1.0 / (s2 / n as f64 + EPS).sqrt();
            let scale = (inv * self.w[k] as f64) as f32;
            let shift = (self.b[k] as f64 - mean * inv * self.w[k] as f64) as f32;
            for a in p.iter_mut() {
                *a = gelu(*a * scale + shift);
            }
        });
        Tensor::from_vec(v, (c, h, w), &Device::Cpu)
    }
}

/// GELU as PyTorch's default: x * Phi(x).
#[inline]
pub(crate) fn gelu(x: f32) -> f32 {
    0.5 * x * (1.0 + erf(x * std::f32::consts::FRAC_1_SQRT_2))
}

/// erf to within about 1.2e-7 (the Chebyshev fit for erfc in Numerical
/// Recipes).
#[inline]
fn erf(x: f32) -> f32 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let r = t * (-z * z - 1.265_512_2
        + t * (1.000_023_7
            + t * (0.374_092
                + t * (0.096_784_18
                    + t * (-0.186_288_06
                        + t * (0.278_868_07
                            + t * (-1.135_204
                                + t * (1.488_515_9 + t * (-0.822_152_2 + t * 0.170_872_77)))))))))
        .exp();
    let e = 1.0 - r;
    if x >= 0.0 {
        e
    } else {
        -e
    }
}

/// A 3x3 convolution's weight, as nine (Cout, Cin) matrices, one per tap.
struct Conv3 {
    taps: Vec<f32>,
    cout: usize,
    cin: usize,
}

impl Conv3 {
    fn new(w: &Tensor) -> Result<Conv3> {
        let (cout, cin, _, _) = w.dims4()?;
        let taps = w.permute((2, 3, 0, 1))?.contiguous()?.flatten_all()?.to_vec1()?;
        Ok(Conv3 { taps, cout, cin })
    }

    /// Stride 1, padding 1, no bias. Done as nine matrix products over
    /// shifted views of the zero-padded input (rows W + 2 wide, so a shift
    /// is only an offset): no unfolded copy of the input is made.
    fn run(&self, x: &Tensor) -> Result<Tensor> {
        let (cin, h, w) = x.dims3()?;
        assert_eq!(cin, self.cin);
        let (pw, ph) = (w + 2, h + 2);
        let plane = ph * pw;
        let src: Vec<f32> = x.flatten_all()?.to_vec1()?;
        // Two spare values at the end: the last tap's view runs past the
        // last plane by that much (into columns that are thrown away).
        let mut pad = vec![0.0f32; cin * plane + 2];
        {
            use rayon::prelude::*;
            pad[..cin * plane].par_chunks_mut(plane).zip(src.par_chunks(h * w)).for_each(|(d, s)| {
                for r in 0..h {
                    d[(r + 1) * pw + 1..(r + 1) * pw + 1 + w].copy_from_slice(&s[r * w..(r + 1) * w]);
                }
            });
        }
        drop(src);
        let n = h * pw;
        let mut out = vec![0.0f32; self.cout * n];
        for dy in 0..3 {
            for dx in 0..3 {
                let t = dy * 3 + dx;
                let wt = &self.taps[t * self.cout * cin..(t + 1) * self.cout * cin];
                let off = dy * pw + dx;
                // SAFETY: out is cout x n (row stride n); wt is cout x cin
                // (row stride cin); the input view is cin x n with row
                // stride `plane`, starting at `off`, and its last element
                // (cin - 1) * plane + off + n - 1 is within `pad` (off + n
                // is at most plane + 2, and pad has 2 spare values).
                unsafe {
                    gemm::gemm(
                        self.cout,
                        n,
                        cin,
                        out.as_mut_ptr(),
                        1,
                        n as isize,
                        t > 0,
                        wt.as_ptr(),
                        1,
                        cin as isize,
                        pad.as_ptr().add(off),
                        1,
                        plane as isize,
                        1.0,
                        1.0,
                        false,
                        false,
                        false,
                        gemm::Parallelism::Rayon(rayon::current_num_threads()),
                    );
                }
            }
        }
        drop(pad);
        // Drop the two padding columns of every row.
        let mut v = vec![0.0f32; self.cout * h * w];
        {
            use rayon::prelude::*;
            v.par_chunks_mut(h * w).zip(out.par_chunks(n)).for_each(|(d, s)| {
                for r in 0..h {
                    d[r * w..(r + 1) * w].copy_from_slice(&s[r * pw..r * pw + w]);
                }
            });
        }
        Tensor::from_vec(v, (self.cout, h, w), &Device::Cpu)
    }
}

/// A 1x1 convolution: weight (Cout, Cin).
fn conv1(x: &Tensor, w: &Tensor) -> Result<Tensor> {
    let (cin, h, wd) = x.dims3()?;
    w.matmul(&x.reshape((cin, h * wd))?)?.reshape(((), h, wd))
}

/// A linear layer over the last axis: weight already (in, out).
fn across(x: &Tensor, wt: &Tensor) -> Result<Tensor> {
    let (c, h, wd) = x.dims3()?;
    x.reshape((c * h, wd))?.matmul(wt)?.reshape((c, h, ()))
}

struct Block {
    tfc1_n: Norm,
    tfc1: Conv3,
    tdf_n1: Norm,
    tdf1: Tensor,
    tdf_n2: Norm,
    tdf2: Tensor,
    tfc2_n: Norm,
    tfc2: Conv3,
    shortcut: Tensor,
}

impl Block {
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let s = conv1(x, &self.shortcut)?;
        let x = self.tfc1.run(&self.tfc1_n.act(x)?)?;
        let t = across(&self.tdf_n1.act(&x)?, &self.tdf1)?;
        let t = across(&self.tdf_n2.act(&t)?, &self.tdf2)?;
        let x = (x + t)?;
        let x = self.tfc2.run(&self.tfc2_n.act(&x)?)?;
        x + s
    }
}

fn run_blocks(blocks: &[Block], mut x: Tensor) -> Result<Tensor> {
    for b in blocks {
        x = b.forward(&x)?;
    }
    Ok(x)
}

/// The 2x2, stride-2 convolution that halves both axes: weight as
/// (Cout, Cin * 4).
fn down(x: &Tensor, w: &Tensor) -> Result<Tensor> {
    let (c, h, wd) = x.dims3()?;
    let cols = x
        .reshape((c, h / 2, 2, wd / 2, 2))?
        .permute((0, 2, 4, 1, 3))?
        .contiguous()?
        .reshape((c * 4, h / 2 * (wd / 2)))?;
    w.matmul(&cols)?.reshape(((), h / 2, wd / 2))
}

/// The 2x2, stride-2 transposed convolution that doubles both axes:
/// weight as (Cout * 4, Cin).
fn up(x: &Tensor, w: &Tensor) -> Result<Tensor> {
    let (c, h, wd) = x.dims3()?;
    let y = w.matmul(&x.reshape((c, h * wd))?)?;
    let cout = y.dim(0)? / 4;
    y.reshape((cout, 2, 2, h, wd))?
        .permute((0, 3, 1, 4, 2))?
        .contiguous()?
        .reshape((cout, h * 2, wd * 2))
}

struct Scale {
    blocks: Vec<Block>,
    norm: Norm,
    /// Encoder: the downscale; decoder: the upscale.
    w: Tensor,
}

pub struct Mdx23c {
    stems: usize,
    first: Tensor,
    enc: Vec<Scale>,
    bottleneck: Vec<Block>,
    dec: Vec<Scale>,
    final1: Tensor,
    final2: Tensor,
    stft: Stft,
    /// The network on the graphics card, when there is one.
    gpu: Option<card::Net>,
}

struct W(HashMap<String, Tensor>);

impl W {
    fn get(&self, name: &str) -> Result<Tensor> {
        self.0
            .get(name)
            .ok_or_else(|| candle_core::Error::Msg(format!("MDX23C: no weight {name}")))?
            .to_dtype(DType::F32)?
            .to_device(&Device::Cpu)
    }
    fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
    fn norm(&self, name: &str) -> Result<Norm> {
        Ok(Norm {
            w: self.get(&format!("{name}.weight"))?.to_vec1()?,
            b: self.get(&format!("{name}.bias"))?.to_vec1()?,
        })
    }
    /// A 1x1 convolution's weight as (Cout, Cin).
    fn conv1(&self, name: &str) -> Result<Tensor> {
        let w = self.get(name)?;
        let (o, i, _, _) = w.dims4()?;
        w.reshape((o, i))
    }
    fn blocks(&self, prefix: &str) -> Result<Vec<Block>> {
        let mut v = Vec::new();
        let mut k = 0;
        while self.has(&format!("{prefix}.blocks.{k}.shortcut.weight")) {
            let p = format!("{prefix}.blocks.{k}");
            v.push(Block {
                tfc1_n: self.norm(&format!("{p}.tfc1.0"))?,
                tfc1: Conv3::new(&self.get(&format!("{p}.tfc1.2.weight"))?)?,
                tdf_n1: self.norm(&format!("{p}.tdf.0"))?,
                tdf1: self.get(&format!("{p}.tdf.2.weight"))?.t()?.contiguous()?,
                tdf_n2: self.norm(&format!("{p}.tdf.3"))?,
                tdf2: self.get(&format!("{p}.tdf.5.weight"))?.t()?.contiguous()?,
                tfc2_n: self.norm(&format!("{p}.tfc2.0"))?,
                tfc2: Conv3::new(&self.get(&format!("{p}.tfc2.2.weight"))?)?,
                shortcut: self.conv1(&format!("{p}.shortcut.weight"))?,
            });
            k += 1;
        }
        Ok(v)
    }
}

impl Mdx23c {
    /// Loads the weights at `path`, on the graphics card too if `gpu` and
    /// one can be used.
    pub fn load(path: &std::path::Path, gpu: bool) -> Result<Mdx23c> {
        // Saved bare, or inside a training checkpoint's "state_dict".
        let mut raw = crate::read_weights(path, None)?;
        if !raw.contains_key("first_conv.weight") {
            raw = crate::read_weights(path, Some("state_dict"))?;
        }
        let w = W(raw);
        let first = w.conv1("first_conv.weight")?;
        let dim_c = first.dim(1)?;
        if dim_c != SUBBANDS * 2 * 2 {
            candle_core::bail!("MDX23C: expected a stereo model in {SUBBANDS} sub-bands");
        }
        let mut enc = Vec::new();
        let mut k = 0;
        while w.has(&format!("encoder_blocks.{k}.downscale.conv.2.weight")) {
            let p = format!("encoder_blocks.{k}");
            let d = w.get(&format!("{p}.downscale.conv.2.weight"))?;
            let (o, i, _, _) = d.dims4()?;
            enc.push(Scale {
                blocks: w.blocks(&format!("{p}.tfc_tdf"))?,
                norm: w.norm(&format!("{p}.downscale.conv.0"))?,
                w: d.reshape((o, i * 4))?,
            });
            k += 1;
        }
        let mut dec = Vec::new();
        for k in 0..enc.len() {
            let p = format!("decoder_blocks.{k}");
            let u = w.get(&format!("{p}.upscale.conv.2.weight"))?;
            let (i, o, _, _) = u.dims4()?;
            // (Cin, Cout, 2, 2) to (Cout * 4, Cin).
            let u = u.reshape((i, o * 4))?.t()?.contiguous()?;
            dec.push(Scale {
                blocks: w.blocks(&format!("{p}.tfc_tdf"))?,
                norm: w.norm(&format!("{p}.upscale.conv.0"))?,
                w: u,
            });
        }
        let final2 = w.conv1("final_conv.2.weight")?;
        let stems = final2.dim(0)? / dim_c;
        let bottleneck = w.blocks("bottleneck_block")?;
        let final1 = w.conv1("final_conv.0.weight")?;
        Ok(Mdx23c {
            stems,
            first,
            enc,
            bottleneck,
            dec,
            final1,
            final2,
            stft: Stft::new(N_FFT, HOP, N_FFT),
            gpu: if gpu && crate::gpu::available() { Some(card::Net::load(&w)?) } else { None },
        })
    }

    pub fn on_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    pub fn stems(&self) -> usize {
        self.stems
    }

    /// The network on one chunk's mixed spectrum (16, 256, frames): the
    /// stems' (stems * 16, 256, frames).
    fn net(&self, mix: &Tensor) -> Result<Tensor> {
        let first = conv1(mix, &self.first)?;
        let mut x = first.transpose(1, 2)?.contiguous()?;
        let mut skips = Vec::with_capacity(self.enc.len());
        for s in &self.enc {
            x = run_blocks(&s.blocks, x)?;
            skips.push(x.clone());
            x = down(&s.norm.act(&x)?, &s.w)?;
        }
        x = run_blocks(&self.bottleneck, x)?;
        for s in &self.dec {
            x = up(&s.norm.act(&x)?, &s.w)?;
            x = Tensor::cat(&[x, skips.pop().unwrap()], 0)?;
            x = run_blocks(&s.blocks, x)?;
        }
        let x = (x.transpose(1, 2)? * &first)?;
        let x = conv1(&Tensor::cat(&[mix, &x], 0)?, &self.final1)?.gelu_erf()?;
        conv1(&x, &self.final2)
    }

    /// The mixed spectrum the network hears, (16, 256, frames): channel
    /// `(side * 2 + re/im) * 4 + subband`, row = bin within the sub-band.
    fn input(&self, l: &[f32], r: &[f32]) -> Result<(Tensor, usize)> {
        let (a, b) = rayon::join(|| self.stft.forward(l), || self.stft.forward(r));
        let specs = [a, b];
        let frames = specs[0].frames;
        let fb = DIM_F / SUBBANDS;
        let mut v = vec![0.0f32; 16 * fb * frames];
        for (side, s) in specs.iter().enumerate() {
            for t in 0..frames {
                for bin in 0..DIM_F {
                    let c = s.data[t * s.bins + bin];
                    let (sb, f) = (bin / fb, bin % fb);
                    for (ri, val) in [c.re, c.im].into_iter().enumerate() {
                        let ch = (side * 2 + ri) * SUBBANDS + sb;
                        v[(ch * fb + f) * frames + t] = val;
                    }
                }
            }
        }
        Ok((Tensor::from_vec(v, (16, fb, frames), &Device::Cpu)?, frames))
    }

    /// One chunk (each side `CHUNK` long) to each stem's left and right.
    pub fn chunk(&self, l: &[f32], r: &[f32]) -> Result<Vec<[Vec<f32>; 2]>> {
        let (mix, frames) = self.input(l, r)?;
        let y: Vec<f32> = match &self.gpu {
            Some(g) => g.forward(mix.flatten_all()?.to_vec1()?, [16, DIM_F / SUBBANDS, frames]),
            None => self.net(&mix)?.flatten_all()?.to_vec1()?,
        };
        let fb = DIM_F / SUBBANDS;
        let bins = N_FFT / 2 + 1;
        use rayon::prelude::*;
        let sides: Vec<Vec<f32>> = (0..self.stems * 2)
            .into_par_iter()
            .map(|k| {
                let (st, side) = (k / 2, k % 2);
                let mut data = vec![rustfft::num_complex::Complex32::new(0.0, 0.0); frames * bins];
                for bin in 0..DIM_F {
                    let (sb, f) = (bin / fb, bin % fb);
                    let re_ch = ((st * 2 + side) * 2) * SUBBANDS + sb;
                    let im_ch = re_ch + SUBBANDS;
                    for t in 0..frames {
                        data[t * bins + bin] = rustfft::num_complex::Complex32::new(
                            y[(re_ch * fb + f) * frames + t],
                            y[(im_ch * fb + f) * frames + t],
                        );
                    }
                }
                self.stft.inverse(&Spec { frames, bins, data })
            })
            .collect();
        let mut it = sides.into_iter();
        let mut out = Vec::with_capacity(self.stems);
        while let (Some(l), Some(r)) = (it.next(), it.next()) {
            out.push([l, r]);
        }
        Ok(out)
    }

    /// Separates a whole recording (stereo, at [`RATE`]): overlapping
    /// chunks, cross-faded, as the model's own inference does. `progress`
    /// hears 0..1 and answers false to stop.
    pub fn run(&self, l: &[f32], r: &[f32], progress: &dyn Fn(f32) -> bool) -> Result<Vec<[Vec<f32>; 2]>> {
        let len = l.len();
        let step = CHUNK / OVERLAP;
        let border = CHUNK - step;
        let fade = CHUNK / 10;
        let padded = len > 2 * border;
        let mix: [Vec<f32>; 2] = if padded {
            [reflect_pad(l, border), reflect_pad(r, border)]
        } else {
            [l.to_vec(), r.to_vec()]
        };
        let n = mix[0].len();
        let mut result = vec![[vec![0.0f32; n], vec![0.0f32; n]]; self.stems];
        let mut counter = vec![0.0f32; n];
        let mut window = vec![1.0f32; CHUNK];
        for i in 0..fade {
            let v = i as f32 / (fade - 1) as f32;
            window[i] = v;
            window[CHUNK - fade + i] = 1.0 - v;
        }
        let chunks = n.div_ceil(step).max(1);
        let mut i = 0;
        let mut k = 0;
        while i < n {
            let seg = CHUNK.min(n - i);
            let take = |x: &[f32]| -> Vec<f32> {
                let part = &x[i..i + seg];
                if seg == CHUNK {
                    part.to_vec()
                } else if seg > CHUNK / 2 {
                    reflect_right(part, CHUNK)
                } else {
                    let mut p = part.to_vec();
                    p.resize(CHUNK, 0.0);
                    p
                }
            };
            let stems = self.chunk(&take(&mix[0]), &take(&mix[1]))?;
            let first = i == 0;
            i += step;
            let last = i >= n;
            for (j, w) in window.iter().enumerate().take(seg) {
                let mut w = *w;
                if (first && j < fade) || (last && j >= CHUNK - fade) {
                    w = 1.0;
                }
                counter[i - step + j] += w;
                for (st, s) in stems.iter().enumerate() {
                    result[st][0][i - step + j] += s[0][j] * w;
                    result[st][1][i - step + j] += s[1][j] * w;
                }
            }
            k += 1;
            if !progress(k as f32 / chunks as f32) {
                candle_core::bail!("Cancelled");
            }
        }
        for st in &mut result {
            for side in st.iter_mut() {
                for (v, c) in side.iter_mut().zip(&counter) {
                    *v = if *c > 0.0 { *v / c } else { 0.0 };
                    if !v.is_finite() {
                        *v = 0.0;
                    }
                }
                if padded {
                    side.drain(..border);
                    side.truncate(len);
                }
            }
        }
        Ok(result)
    }
}

/// The same network on the graphics card (Burn on wgpu), in full
/// precision, every layer as matrix products as on the processor.
mod card {
    use burn::tensor::activation::gelu;
    use burn::tensor::{Device, Tensor, TensorData};
    use candle_core::Result;

    use super::{W, EPS};

    fn get<const N: usize>(w: &W, name: &str, d: &Device) -> Result<Tensor<N>> {
        let t = w.get(name)?;
        let shape: [usize; N] = t
            .dims()
            .try_into()
            .map_err(|_| candle_core::Error::Msg(format!("MDX23C: {name} has an unexpected shape")))?;
        let v: Vec<f32> = t.flatten_all()?.to_vec1()?;
        Ok(Tensor::from_data(TensorData::new(v, shape), d))
    }

    /// A 1x1 convolution's weight as (Cout, Cin).
    fn get1(w: &W, name: &str, d: &Device) -> Result<Tensor<2>> {
        let t = get::<4>(w, name, d)?;
        let [o, i, _, _] = t.dims();
        Ok(t.reshape([o, i]))
    }

    struct Norm {
        w: Tensor<2>,
        b: Tensor<2>,
    }

    impl Norm {
        fn load(w: &W, name: &str, d: &Device) -> Result<Norm> {
            let g = get::<1>(w, &format!("{name}.weight"), d)?;
            let c = g.dims()[0];
            Ok(Norm { w: g.reshape([c, 1]), b: get::<1>(w, &format!("{name}.bias"), d)?.reshape([c, 1]) })
        }
        fn act(&self, x: Tensor<3>) -> Tensor<3> {
            let [c, h, wd] = x.dims();
            let f = x.reshape([c, h * wd]);
            let mean = f.clone().mean_dim(1);
            let dv = f - mean;
            let var = dv.clone().powi_scalar(2).mean_dim(1);
            let y = dv * (var + EPS as f32).sqrt().recip() * self.w.clone() + self.b.clone();
            gelu(y).reshape([c, h, wd])
        }
    }

    fn conv1(x: Tensor<3>, w: &Tensor<2>) -> Tensor<3> {
        let [c, h, wd] = x.dims();
        let o = w.dims()[0];
        w.clone().matmul(x.reshape([c, h * wd])).reshape([o, h, wd])
    }

    /// 3x3, padding 1: nine matrix products over shifted views of the
    /// padded input (several times faster on the card than its own
    /// convolution at these sizes).
    fn conv3(x: Tensor<3>, w: &Tensor<4>) -> Tensor<3> {
        let [c, h, wd] = x.dims();
        let o = w.dims()[0];
        let p = x.pad((1, 1, 1, 1), burn::tensor::ops::PadMode::Constant(0.0));
        let mut acc: Option<Tensor<2>> = None;
        for dy in 0..3 {
            for dx in 0..3 {
                let wt = w.clone().narrow(2, dy, 1).narrow(3, dx, 1).reshape([o, c]);
                let v = p.clone().narrow(1, dy, h).narrow(2, dx, wd).reshape([c, h * wd]);
                let t = wt.matmul(v);
                acc = Some(match acc { Some(a) => a + t, None => t });
            }
        }
        acc.unwrap().reshape([o, h, wd])
    }

    fn across(x: Tensor<3>, wt: &Tensor<2>) -> Tensor<3> {
        let [c, h, wd] = x.dims();
        let o = wt.dims()[1];
        x.reshape([c * h, wd]).matmul(wt.clone()).reshape([c, h, o])
    }

    fn down(x: Tensor<3>, w: &Tensor<2>) -> Tensor<3> {
        let [c, h, wd] = x.dims();
        let o = w.dims()[0];
        let cols = x.reshape([c, h / 2, 2, wd / 2, 2]).permute([0, 2, 4, 1, 3]).reshape([c * 4, h / 2 * (wd / 2)]);
        w.clone().matmul(cols).reshape([o, h / 2, wd / 2])
    }

    fn up(x: Tensor<3>, w: &Tensor<2>) -> Tensor<3> {
        let [c, h, wd] = x.dims();
        let o = w.dims()[0] / 4;
        w.clone()
            .matmul(x.reshape([c, h * wd]))
            .reshape([o, 2, 2, h, wd])
            .permute([0, 3, 1, 4, 2])
            .reshape([o, h * 2, wd * 2])
    }

    struct Block {
        tfc1_n: Norm,
        tfc1: Tensor<4>,
        tdf_n1: Norm,
        tdf1: Tensor<2>,
        tdf_n2: Norm,
        tdf2: Tensor<2>,
        tfc2_n: Norm,
        tfc2: Tensor<4>,
        shortcut: Tensor<2>,
    }

    impl Block {
        fn forward(&self, x: Tensor<3>) -> Tensor<3> {
            let s = conv1(x.clone(), &self.shortcut);
            let x = conv3(self.tfc1_n.act(x), &self.tfc1);
            let t = across(self.tdf_n1.act(x.clone()), &self.tdf1);
            let t = across(self.tdf_n2.act(t), &self.tdf2);
            let x = x + t;
            conv3(self.tfc2_n.act(x), &self.tfc2) + s
        }
    }

    fn blocks(w: &W, prefix: &str, d: &Device) -> Result<Vec<Block>> {
        let mut v = Vec::new();
        let mut k = 0;
        while w.has(&format!("{prefix}.blocks.{k}.shortcut.weight")) {
            let p = format!("{prefix}.blocks.{k}");
            v.push(Block {
                tfc1_n: Norm::load(w, &format!("{p}.tfc1.0"), d)?,
                tfc1: get::<4>(w, &format!("{p}.tfc1.2.weight"), d)?,
                tdf_n1: Norm::load(w, &format!("{p}.tdf.0"), d)?,
                tdf1: get::<2>(w, &format!("{p}.tdf.2.weight"), d)?.transpose(),
                tdf_n2: Norm::load(w, &format!("{p}.tdf.3"), d)?,
                tdf2: get::<2>(w, &format!("{p}.tdf.5.weight"), d)?.transpose(),
                tfc2_n: Norm::load(w, &format!("{p}.tfc2.0"), d)?,
                tfc2: get::<4>(w, &format!("{p}.tfc2.2.weight"), d)?,
                shortcut: get1(w, &format!("{p}.shortcut.weight"), d)?,
            });
            k += 1;
        }
        Ok(v)
    }

    struct Scale {
        blocks: Vec<Block>,
        norm: Norm,
        w: Tensor<2>,
    }

    pub struct Net {
        d: Device,
        first: Tensor<2>,
        enc: Vec<Scale>,
        bottleneck: Vec<Block>,
        dec: Vec<Scale>,
        final1: Tensor<2>,
        final2: Tensor<2>,
    }

    impl Net {
        pub fn load(w: &W) -> Result<Net> {
            let d = crate::gpu::device();
            let mut enc = Vec::new();
            let mut k = 0;
            while w.has(&format!("encoder_blocks.{k}.downscale.conv.2.weight")) {
                let p = format!("encoder_blocks.{k}");
                let dw = get::<4>(w, &format!("{p}.downscale.conv.2.weight"), &d)?;
                let [o, i, _, _] = dw.dims();
                enc.push(Scale {
                    blocks: blocks(w, &format!("{p}.tfc_tdf"), &d)?,
                    norm: Norm::load(w, &format!("{p}.downscale.conv.0"), &d)?,
                    w: dw.reshape([o, i * 4]),
                });
                k += 1;
            }
            let mut dec = Vec::new();
            for k in 0..enc.len() {
                let p = format!("decoder_blocks.{k}");
                let uw = get::<4>(w, &format!("{p}.upscale.conv.2.weight"), &d)?;
                let [i, o, _, _] = uw.dims();
                dec.push(Scale {
                    blocks: blocks(w, &format!("{p}.tfc_tdf"), &d)?,
                    norm: Norm::load(w, &format!("{p}.upscale.conv.0"), &d)?,
                    w: uw.reshape([i, o * 4]).transpose(),
                });
            }
            Ok(Net {
                first: get1(w, "first_conv.weight", &d)?,
                enc,
                bottleneck: blocks(w, "bottleneck_block", &d)?,
                dec,
                final1: get1(w, "final_conv.0.weight", &d)?,
                final2: get1(w, "final_conv.2.weight", &d)?,
                d,
            })
        }

        /// The mixed spectrum `mix` (shape `shape`) to the stems'.
        pub fn forward(&self, mix: Vec<f32>, shape: [usize; 3]) -> Vec<f32> {
            let mix = Tensor::<3>::from_data(TensorData::new(mix, shape), &self.d);
            let first = conv1(mix.clone(), &self.first);
            let mut x = first.clone().swap_dims(1, 2);
            let mut skips = Vec::with_capacity(self.enc.len());
            for s in &self.enc {
                for b in &s.blocks {
                    x = b.forward(x);
                }
                skips.push(x.clone());
                x = down(s.norm.act(x), &s.w);
            }
            for b in &self.bottleneck {
                x = b.forward(x);
            }
            for s in &self.dec {
                x = up(s.norm.act(x), &s.w);
                x = Tensor::cat(vec![x, skips.pop().unwrap()], 0);
                for b in &s.blocks {
                    x = b.forward(x);
                }
            }
            let x = x.swap_dims(1, 2) * first;
            let x = gelu(conv1(Tensor::cat(vec![mix, x], 0), &self.final1));
            conv1(x, &self.final2).into_data().try_to_vec::<f32>().unwrap_or_default()
        }
    }
}

/// `x` with `p` samples mirrored onto each end (not repeating the edge).
fn reflect_pad(x: &[f32], p: usize) -> Vec<f32> {
    let mut v = Vec::with_capacity(x.len() + 2 * p);
    v.extend((1..=p).rev().map(|i| x[i]));
    v.extend_from_slice(x);
    let last = x.len() - 1;
    v.extend((1..=p).map(|i| x[last - i]));
    v
}

/// `x` mirrored on its right end out to `n` samples.
fn reflect_right(x: &[f32], n: usize) -> Vec<f32> {
    let mut v = x.to_vec();
    let last = x.len() - 1;
    for i in 1..=n - x.len() {
        v.push(x[last - i]);
    }
    v
}

/// For the fixture test: the network on a spectrum laid out as PyTorch's
/// `cac2cws` gives it.
#[cfg(test)]
pub(crate) fn input_for_test(m: &Mdx23c, l: &[f32], r: &[f32]) -> Result<Tensor> {
    Ok(m.input(l, r)?.0)
}

#[cfg(test)]
pub(crate) fn first_for_test(m: &Mdx23c, mix: &Tensor) -> Result<Tensor> {
    conv1(mix, &m.first)
}
