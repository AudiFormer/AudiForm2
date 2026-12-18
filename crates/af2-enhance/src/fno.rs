// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The FNO mask estimator (pcunwa's BS-RoFormer FNO): per band, a one
//! dimensional Fourier neural operator as neuraloperator builds `FNO1d`
//! (a grid channel appended, a two layer lifting, three Fourier blocks, a
//! two layer projection), then a GLU.
//!
//! A Fourier block's spectral convolution keeps the first 33 modes of a
//! real transform over time and weights each channel's modes by complex
//! numbers. With so few modes it is cheaper (and as exact) as products
//! with cosine and sine tables than as FFTs: forward with the 1/N of
//! `norm="forward"`, back as `irfft` sums (DC once, the rest twice, DC's
//! imaginary part dropped).

use crate::tensor::{gelu, sigmoid, Dev as Device, T as Tensor};

use crate::roformer::{groups, pick, Group, Grouped, R, W};

const LAYERS: usize = 3;

struct Block {
    /// The kept modes' weights, real and imaginary, (G, C·, modes) as (G·C, modes).
    wr: Tensor<2>,
    wi: Tensor<2>,
    bias: Tensor<3>, // G, 1, C
    skip: Grouped,
    mlp0: Grouped,
    mlp1: Grouped,
    gate: Tensor<3>, // G, 1, C
}

struct GroupNet {
    lift0: Grouped,
    lift1: Grouped,
    blocks: Vec<Block>,
    proj0: Grouped,
    proj1: Grouped,
}

pub(crate) struct FnoHeads {
    groups: Vec<Group>,
    nets: Vec<GroupNet>,
    widths: Vec<usize>,
    modes: usize,
    channels: usize,
}

/// Per band `name`'s tensor `(C, …)`, stacked as (G, 1, C).
fn per_channel(w: &W, names: &[String], d: &Device) -> R<Tensor<3>> {
    let parts = names
        .iter()
        .map(|n| {
            let a = w.arr(n)?;
            Ok(Tensor::<1>::from_vec(a.data.clone(), [a.len()], d).reshape([1, 1, a.len()]))
        })
        .collect::<R<Vec<_>>>()?;
    Ok(Tensor::cat(parts, 0))
}

impl FnoHeads {
    pub fn load(w: &W, p: &str, widths: &[usize], d: &Device) -> R<FnoHeads> {
        let groups = groups(widths);
        let mut nets = Vec::new();
        let mut modes = 0;
        let mut channels = 0;
        for g in &groups {
            let n = |s: &str| -> Vec<String> { g.bands.iter().map(|b| format!("{p}.to_freqs.{b}.0.{s}")).collect() };
            let gl = |s: &str| Grouped::load(w, &n(s), d);
            let mut blocks = Vec::new();
            for i in 0..LAYERS {
                let re = n(&format!("fno_blocks.convs.{i}.weight.tensor.re"));
                let im = n(&format!("fno_blocks.convs.{i}.weight.tensor.im"));
                let a = w.arr(&re[0])?;
                (channels, modes) = (a.shape[0], a.shape[1]);
                let stack = |names: &[String]| -> R<Tensor<2>> {
                    let mut v = Vec::with_capacity(names.len() * channels * modes);
                    for nm in names {
                        v.extend_from_slice(&w.arr(nm)?.data);
                    }
                    Ok(Tensor::from_vec(v, [names.len() * channels, modes], d))
                };
                blocks.push(Block {
                    wr: stack(&re)?,
                    wi: stack(&im)?,
                    bias: per_channel(w, &n(&format!("fno_blocks.convs.{i}.bias")), d)?,
                    skip: gl(&format!("fno_blocks.fno_skips.{i}.conv"))?,
                    mlp0: gl(&format!("fno_blocks.channel_mlp.{i}.fcs.0"))?,
                    mlp1: gl(&format!("fno_blocks.channel_mlp.{i}.fcs.1"))?,
                    gate: per_channel(w, &n(&format!("fno_blocks.channel_mlp_skips.{i}.weight")), d)?,
                });
            }
            nets.push(GroupNet {
                lift0: gl("lifting.fcs.0")?,
                lift1: gl("lifting.fcs.1")?,
                blocks,
                proj0: gl("projection.fcs.0")?,
                proj1: gl("projection.fcs.1")?,
            });
        }
        Ok(FnoHeads { groups, nets, widths: widths.to_vec(), modes, channels })
    }

    /// The transform tables for `t` frames: forward cos and −sin (t, modes)
    /// with the 1/t, back (modes, t) with irfft's weights.
    fn tables(&self, t: usize, d: &Device) -> [Tensor<2>; 4] {
        let m = self.modes.min(t / 2 + 1);
        let mut fc = vec![0.0f32; t * self.modes];
        let mut fs = vec![0.0f32; t * self.modes];
        let mut bc = vec![0.0f32; self.modes * t];
        let mut bs = vec![0.0f32; self.modes * t];
        for n in 0..t {
            for k in 0..m {
                // The angle reduced first: k·n can be large.
                let a = 2.0 * std::f64::consts::PI * ((k * n) % t) as f64 / t as f64;
                let (s, c) = a.sin_cos();
                fc[n * self.modes + k] = (c / t as f64) as f32;
                fs[n * self.modes + k] = (-s / t as f64) as f32;
                let twice = if k == 0 || (t % 2 == 0 && k == t / 2) { 1.0 } else { 2.0 };
                bc[k * t + n] = (twice * c) as f32;
                bs[k * t + n] = if k == 0 { 0.0 } else { (-twice * s) as f32 };
            }
        }
        [
            Tensor::from_vec(fc, [t, self.modes], d),
            Tensor::from_vec(fs, [t, self.modes], d),
            Tensor::from_vec(bc, [self.modes, t], d),
            Tensor::from_vec(bs, [self.modes, t], d),
        ]
    }

    /// `x` (bands, T, dim) to the mask (T, Σ width).
    pub fn forward(&self, x: Tensor<3>) -> Tensor<2> {
        let [_, t, _] = x.dims();
        let d = x.device();
        let [fc, fs, bc, bs] = self.tables(t, &d);
        let c = self.channels;
        let grid: Vec<f32> = (0..t).map(|n| (n as f64 / t as f64) as f32).collect();
        let grid = Tensor::<1>::from_vec(grid, [t], &d).reshape([1, t, 1]);
        let mut per_band: Vec<Option<Tensor<2>>> = vec![None; self.widths.len()];
        for (g, net) in self.groups.iter().zip(&self.nets) {
            let gn = g.bands.len();
            let xs = pick(&x, &g.bands);
            let xs = Tensor::cat(vec![xs, grid.clone().expand([gn, t, 1])], 2);
            let mut y = net.lift1.run(gelu(net.lift0.run(xs)));
            for (i, b) in net.blocks.iter().enumerate() {
                let last = i == LAYERS - 1;
                let skip = b.skip.run(y.clone());
                let gate = y.clone() * b.gate.clone();
                // The spectral convolution, over time, per channel.
                let rows = y.swap_dims(1, 2).reshape([gn * c, t]);
                let xr = rows.clone().matmul(fc.clone());
                let xi = rows.matmul(fs.clone());
                let yr = xr.clone() * b.wr.clone() - xi.clone() * b.wi.clone();
                let yi = xr * b.wi.clone() + xi * b.wr.clone();
                let spec = (yr.matmul(bc.clone()) + yi.matmul(bs.clone())).reshape([gn, c, t]).swap_dims(1, 2);
                let mut z = spec + b.bias.clone() + skip;
                if !last {
                    z = gelu(z);
                }
                let mut z = b.mlp1.run(gelu(b.mlp0.run(z))) + gate;
                if !last {
                    z = gelu(z);
                }
                y = z;
            }
            let y = net.proj1.run(gelu(net.proj0.run(y)));
            let a = y.clone().narrow(2, 0, g.width);
            let y = a * sigmoid(y.narrow(2, g.width, g.width));
            for (i, &band) in g.bands.iter().enumerate() {
                per_band[band] = Some(y.clone().narrow(0, i, 1).reshape([t, g.width]));
            }
        }
        Tensor::cat(per_band.into_iter().map(|t| t.unwrap()).collect(), 1)
    }
}
