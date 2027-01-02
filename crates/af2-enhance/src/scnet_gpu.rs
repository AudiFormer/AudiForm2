// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! SCNet (see `scnet.rs`) on the graphics card through Burn, several
//! chunks at once. The LSTMs still go a step at a time, but a step costs
//! the card about the same for one chunk as for sixteen, so the chunks
//! share the steps; the convolutions are Burn's own.
//!
//! The arithmetic is the processor version's, with a batch axis in front:
//! (chunks, channels, bins, frames). Group norms take their mean in two
//! stages (over each row, then the rows), since one long sum on the card
//! loses precision. The transposed convolutions are matrix products, as
//! on the processor. The spectra and the inverse transforms stay on the
//! processor.

use burn::tensor::activation::{gelu, sigmoid, silu};
use burn::tensor::module::{conv1d, conv2d};
use burn::tensor::ops::{ConvOptions, PadMode};
use burn::tensor::{Device, Tensor, TensorData};
use rustfft::num_complex::Complex32;

use crate::pth::{Arr, Tensors};
use crate::stft::{Spec, Stft};

type R<T> = Result<T, String>;

fn arr<'a>(w: &'a Tensors, name: &str) -> R<&'a Arr> {
    w.get(name).ok_or_else(|| format!("The model file has no {name}."))
}

/// A weight as `shape` (which must hold as many values).
fn t<const N: usize>(w: &Tensors, name: &str, shape: [usize; N], d: &Device) -> R<Tensor<N>> {
    let a = arr(w, name)?;
    if shape.iter().product::<usize>() != a.data.len() {
        return Err(format!("The model file's {name} is not the size SCNet needs."));
    }
    Ok(Tensor::from_data(TensorData::new(a.data.clone(), shape), d))
}

fn shape(w: &Tensors, name: &str) -> R<Vec<usize>> {
    Ok(arr(w, name)?.shape.clone())
}

fn opt_bias(w: &Tensors, p: &str, d: &Device) -> R<Option<Tensor<1>>> {
    let name = format!("{p}.bias");
    match w.get(&name) {
        Some(a) => Ok(Some(t(w, &name, [a.data.len()], d)?)),
        None => Ok(None),
    }
}

/// GroupNorm with one group (eps 1e-5) on (items, channels, rest).
struct Gn {
    g: Tensor<3>,
    b: Tensor<3>,
}

impl Gn {
    fn load(w: &Tensors, p: &str, d: &Device) -> R<Gn> {
        let c = arr(w, &format!("{p}.weight"))?.data.len();
        Ok(Gn { g: t(w, &format!("{p}.weight"), [1, c, 1], d)?, b: t(w, &format!("{p}.bias"), [1, c, 1], d)? })
    }
    fn run3(&self, x: Tensor<3>) -> Tensor<3> {
        let m = x.clone().mean_dim(2).mean_dim(1);
        let xc = x - m;
        let v = xc.clone().powi_scalar(2).mean_dim(2).mean_dim(1);
        xc / (v + 1e-5).sqrt() * self.g.clone() + self.b.clone()
    }
    fn run4(&self, x: Tensor<4>) -> Tensor<4> {
        let [n, c, f, tt] = x.dims();
        self.run3(x.reshape([n, c, f * tt])).reshape([n, c, f, tt])
    }
}

struct Conv1 {
    w: Tensor<3>,
    b: Option<Tensor<1>>,
}

impl Conv1 {
    fn load(w: &Tensors, p: &str, d: &Device) -> R<Conv1> {
        let s = shape(w, &format!("{p}.weight"))?;
        if s.len() != 3 {
            return Err(format!("The model file's {p} is not a 1-D convolution."));
        }
        Ok(Conv1 { w: t(w, &format!("{p}.weight"), [s[0], s[1], s[2]], d)?, b: opt_bias(w, p, d)? })
    }
    fn run(&self, x: Tensor<3>, pad: usize, groups: usize) -> Tensor<3> {
        conv1d(x, self.w.clone(), self.b.clone(), ConvOptions::new([1], [pad], [1], groups))
    }
}

struct Conv2 {
    w: Tensor<4>,
    b: Option<Tensor<1>>,
}

impl Conv2 {
    fn load(w: &Tensors, p: &str, d: &Device) -> R<Conv2> {
        let s = shape(w, &format!("{p}.weight"))?;
        if s.len() != 4 {
            return Err(format!("The model file's {p} is not a 2-D convolution."));
        }
        Ok(Conv2 { w: t(w, &format!("{p}.weight"), [s[0], s[1], s[2], s[3]], d)?, b: opt_bias(w, p, d)? })
    }
    fn run(&self, x: Tensor<4>, pad: usize, stride: [usize; 2]) -> Tensor<4> {
        conv2d(x, self.w.clone(), self.b.clone(), ConvOptions::new(stride, [pad, pad], [1, 1], 1))
    }
}

fn glu<const N: usize>(x: Tensor<N>, dim: usize) -> Tensor<N> {
    let n = x.dims()[dim] / 2;
    x.clone().narrow(dim, 0, n) * sigmoid(x.narrow(dim, n, n))
}

struct ConvLayer {
    n1: Gn,
    c1: Conv1,
    dw: Conv1,
    n2: Gn,
    c2: Conv1,
}

struct Band {
    stride: usize,
    kernel: usize,
    down: Conv2, // (O, C, k, 1)
    layers: Vec<ConvLayer>,
}

struct Sd {
    bands: Vec<Band>,
    global: Conv2,
    sr: [f64; 2],
}

/// A bidirectional LSTM, both ways stepped together.
struct Lstm {
    wih: [Tensor<2>; 2], // (in, 4H)
    b: [Tensor<1>; 2],
    whh: Tensor<3>, // (2, H, 4H)
    h: usize,
}

fn transposed(a: &Arr) -> (Vec<f32>, usize, usize) {
    let (o, i) = (a.shape[0], a.data.len() / a.shape[0]);
    let mut v = vec![0f32; o * i];
    for r in 0..o {
        for c in 0..i {
            v[c * o + r] = a.data[r * i + c];
        }
    }
    (v, i, o)
}

impl Lstm {
    fn load(w: &Tensors, p: &str, d: &Device) -> R<Lstm> {
        let mut wih = Vec::new();
        let mut b = Vec::new();
        let mut whh = Vec::new();
        let mut h = 0;
        for s in ["", "_reverse"] {
            let (v, i, g4) = transposed(arr(w, &format!("{p}.weight_ih_l0{s}"))?);
            wih.push(Tensor::from_data(TensorData::new(v, [i, g4]), d));
            let (v, _, _) = transposed(arr(w, &format!("{p}.weight_hh_l0{s}"))?);
            whh.extend(v);
            let bi = &arr(w, &format!("{p}.bias_ih_l0{s}"))?.data;
            let bh = &arr(w, &format!("{p}.bias_hh_l0{s}"))?.data;
            b.push(Tensor::from_data(TensorData::new(bi.iter().zip(bh).map(|(a, c)| a + c).collect::<Vec<f32>>(), [g4]), d));
            h = g4 / 4;
        }
        let whh = Tensor::from_data(TensorData::new(whh, [2, h, 4 * h]), d);
        let mut b = b.into_iter();
        let mut wih = wih.into_iter();
        Ok(Lstm { wih: [wih.next().unwrap(), wih.next().unwrap()], b: [b.next().unwrap(), b.next().unwrap()], whh, h })
    }

    /// (B, L, in) to (B, L, 2H): forwards and backwards side by side.
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let [bn, l, i] = x.dims();
        let h = self.h;
        let flat = x.reshape([bn * l, i]);
        let pre = |dir: usize| {
            (flat.clone().matmul(self.wih[dir].clone()) + self.b[dir].clone().unsqueeze()).reshape([bn, l, 4 * h]).swap_dims(0, 1)
        };
        // (2, L, B, 4H), the backward half in reversed time.
        let pre = Tensor::stack::<4>(vec![pre(0), pre(1).flip([0])], 0);
        let d = pre.device();
        let mut hs = Tensor::<3>::zeros([2, bn, h], &d);
        let mut cs = Tensor::<3>::zeros([2, bn, h], &d);
        let mut outs = Vec::with_capacity(l);
        for k in 0..l {
            let g = pre.clone().narrow(1, k, 1).reshape([2, bn, 4 * h]) + hs.matmul(self.whh.clone());
            let ig = sigmoid(g.clone().narrow(2, 0, h));
            let fg = sigmoid(g.clone().narrow(2, h, h));
            let gg = g.clone().narrow(2, 2 * h, h).tanh();
            let og = sigmoid(g.narrow(2, 3 * h, h));
            cs = fg * cs + ig * gg;
            hs = og * cs.clone().tanh();
            outs.push(hs.clone());
        }
        let y = Tensor::stack::<4>(outs, 1); // 2, L, B, H
        let fw = y.clone().narrow(0, 0, 1).reshape([l, bn, h]);
        let bw = y.narrow(0, 1, 1).reshape([l, bn, h]).flip([0]);
        Tensor::cat(vec![fw, bw], 2).swap_dims(0, 1)
    }
}

/// A linear layer, weight as (in, out).
struct Lin {
    w: Tensor<2>,
    b: Tensor<1>,
}

impl Lin {
    fn load(w: &Tensors, p: &str, d: &Device) -> R<Lin> {
        let (v, i, o) = transposed(arr(w, &format!("{p}.weight"))?);
        Ok(Lin { w: Tensor::from_data(TensorData::new(v, [i, o]), d), b: t(w, &format!("{p}.bias"), [o], d)? })
    }
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let [bn, l, i] = x.dims();
        let o = self.w.dims()[1];
        (x.reshape([bn * l, i]).matmul(self.w.clone()) + self.b.clone().unsqueeze()).reshape([bn, l, o])
    }
}

struct DualPath {
    norm: [Gn; 2],
    lstm: [Lstm; 2],
    lin: [Lin; 2],
}

/// ConvTranspose2d with a (k, 1) kernel along the bins: all taps in one
/// product, then laid side by side (stride k) or overlapped (stride 1).
struct Up {
    w: Tensor<2>, // (k·O, Ci)
    b: Option<Tensor<1>>,
    k: usize,
    o: usize,
}

impl Up {
    fn load(w: &Tensors, p: &str, d: &Device) -> R<Up> {
        let a = arr(w, &format!("{p}.weight"))?; // (Ci, O, k, 1)
        let (ci, o, k) = (a.shape[0], a.shape[1], a.shape[2]);
        let mut v = vec![0f32; k * o * ci];
        for c in 0..ci {
            for oo in 0..o {
                for j in 0..k {
                    v[(j * o + oo) * ci + c] = a.data[(c * o + oo) * k + j];
                }
            }
        }
        Ok(Up { w: Tensor::from_data(TensorData::new(v, [k * o, ci]), d), b: opt_bias(w, p, d)?, k, o })
    }
    fn run(&self, x: Tensor<4>, s: usize) -> R<Tensor<4>> {
        let [n, ci, nb, tt] = x.dims();
        let (k, o) = (self.k, self.o);
        let flat = x.swap_dims(0, 1).reshape([ci, n * nb * tt]);
        let y = self.w.clone().matmul(flat).reshape([k, o, n, nb, tt]);
        let y = if s == k {
            y.permute([2, 1, 3, 0, 4]).reshape([n, o, nb * k, tt])
        } else if s == 1 {
            let mut acc: Option<Tensor<4>> = None;
            for j in 0..k {
                let tap = y.clone().narrow(0, j, 1).reshape([o, n, nb, tt]).swap_dims(0, 1);
                let tap = tap.pad((0, 0, j, k - 1 - j), PadMode::Constant(0.0));
                acc = Some(match acc {
                    Some(a) => a + tap,
                    None => tap,
                });
            }
            acc.unwrap()
        } else {
            return Err(format!("SCNet: an up-sampling stride of {s} with a kernel of {k}"));
        };
        Ok(match &self.b {
            Some(b) => y + b.clone().reshape([1, o, 1, 1]),
            None => y,
        })
    }
}

pub(crate) struct GpuScNet {
    d: Device,
    n_fft: usize,
    hop: usize,
    sources: usize,
    pos: Option<Tensor<4>>, // (1, 4, F, 1)
    enc: Vec<Sd>,
    dp: Vec<DualPath>,
    dec: Vec<(Conv2, Vec<Up>)>,
    /// The mask head; without one the network gives the spectra.
    mask: Option<(Conv2, Conv2)>,
}

impl GpuScNet {
    #[allow(clippy::too_many_arguments)]
    pub fn load(
        w: &Tensors,
        strides: &[usize],
        kernels: &[usize],
        sr: [f64; 2],
        n_fft: usize,
        hop: usize,
        sources: usize,
        d: &Device,
    ) -> R<GpuScNet> {
        let count = |prefix: &str| (0..).take_while(|i| w.keys().any(|k| k.starts_with(&format!("{prefix}.{i}.")))).count();
        let mut enc = Vec::new();
        for i in 0..count("encoder") {
            let p = format!("encoder.{i}");
            let mut bands = Vec::new();
            for b in 0..3 {
                let cm = format!("{p}.conv_modules.{b}.layers");
                let layers = (0..count(&cm))
                    .map(|l| {
                        let q = format!("{cm}.{l}");
                        Ok(ConvLayer {
                            n1: Gn::load(w, &format!("{q}.0"), d)?,
                            c1: Conv1::load(w, &format!("{q}.1"), d)?,
                            dw: Conv1::load(w, &format!("{q}.3"), d)?,
                            n2: Gn::load(w, &format!("{q}.4"), d)?,
                            c2: Conv1::load(w, &format!("{q}.6"), d)?,
                        })
                    })
                    .collect::<R<Vec<_>>>()?;
                bands.push(Band { stride: strides[b], kernel: kernels[b], down: Conv2::load(w, &format!("{p}.SDlayer.convs.{b}"), d)?, layers });
            }
            enc.push(Sd { bands, global: Conv2::load(w, &format!("{p}.globalconv"), d)?, sr });
        }
        let dp = (0..count("separation_net.dp_modules"))
            .map(|i| {
                let p = format!("separation_net.dp_modules.{i}");
                Ok(DualPath {
                    norm: [Gn::load(w, &format!("{p}.norm_layers.0"), d)?, Gn::load(w, &format!("{p}.norm_layers.1"), d)?],
                    lstm: [Lstm::load(w, &format!("{p}.lstm_layers.0"), d)?, Lstm::load(w, &format!("{p}.lstm_layers.1"), d)?],
                    lin: [Lin::load(w, &format!("{p}.linear_layers.0"), d)?, Lin::load(w, &format!("{p}.linear_layers.1"), d)?],
                })
            })
            .collect::<R<Vec<_>>>()?;
        let dec = (0..count("decoder"))
            .map(|i| {
                let fuse = Conv2::load(w, &format!("decoder.{i}.0.conv"), d)?;
                let ups = (0..3).map(|b| Up::load(w, &format!("decoder.{i}.1.convtrs.{b}"), d)).collect::<R<Vec<_>>>()?;
                Ok((fuse, ups))
            })
            .collect::<R<Vec<_>>>()?;
        let masked = w.contains_key("mask_layer.0.weight");
        let pos = if masked {
            let ps = shape(w, "pos_embed_f")?; // (1, C, F, 1)
            Some(t(w, "pos_embed_f", [1, ps[1], ps[2], 1], d)?)
        } else {
            None
        };
        Ok(GpuScNet {
            d: d.clone(),
            n_fft,
            hop,
            sources,
            pos,
            enc,
            dp,
            dec,
            mask: if masked { Some((Conv2::load(w, "mask_layer.0", d)?, Conv2::load(w, "mask_layer.2", d)?)) } else { None },
        })
    }

    fn sd(&self, s: &Sd, x: Tensor<4>) -> (Tensor<4>, Tensor<4>, Vec<usize>, Vec<usize>) {
        let [n, _, f, tt] = x.dims();
        let a = (f as f64 * s.sr[0]).ceil() as usize;
        let b = (f as f64 * (s.sr[0] + s.sr[1])).ceil() as usize;
        let mut outs = Vec::new();
        let mut orig = Vec::new();
        for (band, (lo, hi)) in s.bands.iter().zip([(0, a), (a, b), (b, f)]) {
            let len = hi - lo;
            orig.push(len);
            let tp = if band.stride == 1 { band.kernel - 1 } else { (band.stride - len % band.stride) % band.stride };
            let (pl, pr) = (tp / 2, tp - tp / 2);
            let xb = x.clone().narrow(2, lo, len).pad((0, 0, pl, pr), PadMode::Constant(0.0));
            let y = band.down.run(xb, 0, [band.stride, 1]); // N, O, F', T
            let [_, o, fp, _] = y.dims();
            // Along time per bin: (N·F', O, T).
            let mut z = y.swap_dims(1, 2).reshape([n * fp, o, tt]);
            for l in &band.layers {
                let hh = glu(l.c1.run(l.n1.run3(z.clone()), 1, 1), 1);
                let hid = hh.dims()[1];
                let hh = silu(l.n2.run3(l.dw.run(hh, 1, hid)));
                z = z + l.c2.run(hh, 0, 1);
            }
            outs.push(gelu(z).reshape([n, fp, o, tt]).swap_dims(1, 2));
        }
        let lengths = outs.iter().map(|z| z.dims()[2]).collect();
        let full = Tensor::cat(outs, 2);
        let out = s.global.run(full.clone(), 1, [1, 1]);
        (out, full, lengths, orig)
    }

    fn dual_path(&self, dp: &DualPath, x: Tensor<4>) -> Tensor<4> {
        let [n, c, f, tt] = x.dims();
        // Across bins, each frame a sequence.
        let y = dp.norm[0].run4(x.clone()).permute([0, 3, 2, 1]).reshape([n * tt, f, c]);
        let y = dp.lin[0].run(dp.lstm[0].run(y)).reshape([n, tt, f, c]).permute([0, 3, 2, 1]);
        let x = y + x;
        // Across frames, each bin a sequence.
        let y = dp.norm[1].run4(x.clone()).permute([0, 2, 3, 1]).reshape([n * f, tt, c]);
        let y = dp.lin[1].run(dp.lstm[1].run(y)).reshape([n, f, tt, c]).permute([0, 3, 1, 2]);
        y + x
    }

    /// The masks, or the sources' spectra where there is no mask head
    /// (chunks, 4 · sources, F, T), for spectra already on the card as
    /// (chunks, 4, F, T).
    fn masks(&self, x: Tensor<4>) -> R<Tensor<4>> {
        let prof = std::env::var_os("AF2_PROFILE").is_some();
        let clock = std::time::Instant::now();
        let lap = |name: &str, x: &Tensor<4>| {
            if prof {
                let _ = x.clone().sum().into_data().try_into_vec::<f32>();
                eprintln!("    scnet {name}: {:?}", clock.elapsed());
            }
        };
        let [_, _, f, _] = x.dims();
        let mut x = match &self.pos {
            Some(p) => x + p.clone().narrow(2, 0, f),
            None => x,
        };
        let mut skips = Vec::new();
        for s in &self.enc {
            let (o, skip, lens, orig) = self.sd(s, x);
            skips.push((skip, lens, orig));
            x = o;
            lap("encoder", &x);
        }
        let tt = x.dims()[3];
        let (fc, fs, bc, bs) = dft(tt, &self.d);
        for (i, dp) in self.dp.iter().enumerate() {
            x = self.dual_path(dp, x);
            let [n, c, f, t] = x.dims();
            x = if i % 2 == 0 {
                let flat = x.reshape([n * c * f, t]);
                let m = fc.dims()[1];
                let re = flat.clone().matmul(fc.clone()).reshape([n, c, f, m]);
                let im = flat.matmul(fs.clone()).reshape([n, c, f, m]);
                Tensor::cat(vec![re, im], 1)
            } else {
                let h = c / 2;
                let re = x.clone().narrow(1, 0, h).reshape([n * h * f, t]).matmul(bc.clone());
                let im = x.narrow(1, h, h).reshape([n * h * f, t]).matmul(bs.clone());
                (re + im).reshape([n, h, f, tt])
            };
            lap("dual path", &x);
        }
        for (fuse, ups) in &self.dec {
            let (skip, lens, orig) = skips.pop().unwrap();
            let y = x + skip;
            let y = glu(fuse.run(Tensor::cat(vec![y.clone(), y], 1), 1, [1, 1]), 1);
            let mut outs = Vec::new();
            let mut at = 0;
            for (b, up) in ups.iter().enumerate() {
                let nb = if b == 2 { y.dims()[2] - at } else { lens[b] };
                let xb = y.clone().narrow(2, at, nb);
                at += nb;
                let o = up.run(xb, self.enc[0].bands[b].stride)?;
                let cur = o.dims()[2];
                let dist = orig[b].abs_diff(cur) / 2;
                outs.push(o.narrow(2, dist, orig[b]));
            }
            x = Tensor::cat(outs, 2);
            lap("decoder", &x);
        }
        let m = match &self.mask {
            Some((a, b)) => b.run(gelu(a.run(x, 1, [1, 1])), 0, [1, 1]).tanh(),
            None => x,
        };
        lap("mask", &m);
        Ok(m)
    }

    /// Chunks (each its left and right, all the same length) to each
    /// chunk's sources.
    pub fn chunks(&self, chunks: &[[Vec<f32>; 2]]) -> R<Vec<Vec<[Vec<f32>; 2]>>> {
        use rayon::prelude::*;
        let prof = std::env::var_os("AF2_PROFILE").is_some();
        let clock = std::time::Instant::now();
        let len = chunks[0][0].len();
        let hop = self.hop;
        let mut pad = hop - len % hop;
        if (len + pad) / hop % 2 == 0 {
            pad += hop;
        }
        // (Plain SCNet was trained on frames with no window.)
        let stft = if self.mask.is_some() { Stft::new(self.n_fft, hop, self.n_fft) } else { Stft::flat(self.n_fft, hop) };
        let specs: Vec<[Spec; 2]> = chunks
            .par_iter()
            .map(|c| {
                let sp = |x: &[f32]| {
                    let mut v = x.to_vec();
                    v.resize(len + pad, 0.0);
                    stft.forward(&v)
                };
                [sp(&c[0]), sp(&c[1])]
            })
            .collect();
        let (t, f) = (specs[0][0].frames, specs[0][0].bins);
        let n = chunks.len();
        let norm = 1.0 / (self.n_fft as f32).sqrt();
        // (N, 4, F, T): left re, left im, right re, right im.
        let mut v = vec![0f32; n * 4 * f * t];
        v.par_chunks_mut(4 * f * t).zip(&specs).for_each(|(out, sp)| {
            for (side, s) in sp.iter().enumerate() {
                for fr in 0..t {
                    for k in 0..f {
                        let c = s.data[fr * f + k];
                        out[((side * 2) * f + k) * t + fr] = c.re * norm;
                        out[((side * 2 + 1) * f + k) * t + fr] = c.im * norm;
                    }
                }
            }
        });
        if prof {
            eprintln!("  scnet {n} chunks: spectra {:?}", clock.elapsed());
        }
        let x = Tensor::<4>::from_data(TensorData::new(v, [n, 4, f, t]), &self.d);
        let masks = self.masks(x)?;
        if prof {
            let _ = masks.clone().sum().into_data().try_into_vec::<f32>();
            eprintln!("  scnet: network {:?}", clock.elapsed());
        }
        let m: Vec<f32> = masks.into_data().convert::<f32>().try_into_vec::<f32>().map_err(|e| format!("SCNet: {e:?}"))?;
        if prof {
            eprintln!("  scnet: masks read back {:?}", clock.elapsed());
        }
        let per = 4 * self.sources * f * t;
        let out = (0..n)
            .into_par_iter()
            .map(|ci| {
                let m = &m[ci * per..(ci + 1) * per];
                (0..self.sources)
                    .map(|s| {
                        let side = |side: usize| {
                            let (cr, cim) = ((s * 4 + side * 2) * f * t, (s * 4 + side * 2 + 1) * f * t);
                            let mut data = vec![Complex32::new(0.0, 0.0); t * f];
                            for fr in 0..t {
                                for k in 0..f {
                                    let mk = Complex32::new(m[cr + k * t + fr], m[cim + k * t + fr]);
                                    data[fr * f + k] = if self.mask.is_some() { specs[ci][side].data[fr * f + k] * mk } else { mk / norm };
                                }
                            }
                            let mut y = stft.inverse(&Spec { frames: t, bins: f, data });
                            y.truncate(len);
                            y
                        };
                        [side(0), side(1)]
                    })
                    .collect()
            })
            .collect();
        if prof {
            eprintln!("  scnet: inverse transforms {:?}", clock.elapsed());
        }
        Ok(out)
    }
}

/// The real Fourier transform over `t` samples ("ortho") and back, as
/// matrices: forward (T, M) cosine and sine, inverse (M, T).
fn dft(t: usize, d: &Device) -> (Tensor<2>, Tensor<2>, Tensor<2>, Tensor<2>) {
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
    let mk = |v: Vec<f32>, r: usize, c: usize| Tensor::from_data(TensorData::new(v, [r, c]), d);
    (mk(fc, t, m), mk(fs, t, m), mk(bc, m, t), mk(bs, m, t))
}
