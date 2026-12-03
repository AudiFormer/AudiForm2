// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The graphics card: the models' heavy layers run through Burn on wgpu
//! (Vulkan, DirectX 12 or Metal; any reasonably recent card). The same
//! layers as the processor versions, the same weights; what is cheap
//! (spectra, each band's way in and out) stays on the processor.

use burn::tensor::activation::{silu, softmax};
use burn::tensor::{DType, Device, Tensor, TensorData};

/// Whether the models' layers run in half precision on the card (twice as
/// fast for their matrix products; norms still work in full).
/// `AF2_GPU_FULL` keeps everything in full precision.
pub fn half() -> bool {
    std::env::var_os("AF2_GPU_FULL").is_none()
}

/// The graphics card that can be used, by name (checked once: it must be a
/// real card, not a software stand-in, and a tiny sum must come out right
/// on it). `AF2_NO_GPU` turns it off.
pub fn card() -> Option<&'static str> {
    use std::sync::OnceLock;
    static CARD: OnceLock<Option<String>> = OnceLock::new();
    CARD.get_or_init(|| {
        if std::env::var_os("AF2_NO_GPU").is_some() {
            return None;
        }
        std::panic::catch_unwind(|| {
            let d = Device::default();
            let id = d.identity()?;
            id.physical.as_ref()?;
            let t = Tensor::<1>::from_data(TensorData::new(vec![1.0f32, 2.0], [2]), &d);
            let v: Vec<f32> = t.sum().into_data().try_to_vec::<f32>().unwrap_or_default();
            v.first().is_some_and(|s| (*s - 3.0).abs() < 1e-6).then_some(id.name)
        })
        .ok()
        .flatten()
    })
    .as_deref()
}

/// Whether a graphics card can be used (see [`card`]).
pub fn available() -> bool {
    card().is_some()
}

pub fn device() -> Device {
    Device::default()
}

pub fn t1(v: &[f32], d: &Device) -> Tensor<1> {
    Tensor::from_data(TensorData::new(v.to_vec(), [v.len()]), d)
}

pub fn t2(v: &[f32], shape: [usize; 2], d: &Device) -> Tensor<2> {
    Tensor::from_data(TensorData::new(v.to_vec(), shape), d)
}

pub fn t3(v: Vec<f32>, shape: [usize; 3], d: &Device) -> Tensor<3> {
    Tensor::from_data(TensorData::new(v, shape), d)
}

pub fn read3(t: Tensor<3>) -> Vec<f32> {
    t.into_data().try_to_vec::<f32>().unwrap_or_default()
}

/// A layer's weight on the card, transposed for `x · Wᵀ`, with its bias.
pub struct GLin {
    wt: Tensor<2>,
    b: Option<Tensor<1>>,
    n: usize,
}

impl GLin {
    /// Its weights in half precision (it then takes and gives half).
    pub fn to_half(mut self) -> GLin {
        self.wt = self.wt.cast(DType::F16);
        self.b = self.b.map(|b| b.cast(DType::F16));
        self
    }
}

impl GLin {
    /// From PyTorch's (n x k) weight.
    pub fn new(w: &[f32], b: Option<&[f32]>, k: usize, n: usize, d: &Device) -> GLin {
        Self::new_in(w, b, k, n, d, half())
    }

    /// [`GLin::new`], in half precision only if `half`.
    pub fn new_in(w: &[f32], b: Option<&[f32]>, k: usize, n: usize, d: &Device, half: bool) -> GLin {
        let l = GLin {
            wt: t2(w, [n, k], d).transpose(),
            b: b.map(|b| t1(b, d)),
            n,
        };
        if half { l.to_half() } else { l }
    }

    /// `x` (A, B, k) to (A, B, n).
    pub fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let [a, b, k] = x.dims();
        let y = x.reshape([a * b, k]).matmul(self.wt.clone());
        let y = match &self.b {
            Some(bias) => y + bias.clone().unsqueeze::<2>(),
            None => y,
        };
        y.reshape([a, b, self.n])
    }
}

/// Root-mean-square norm over the last dimension, scaled by `w`; worked
/// in full precision, given back in `x`'s.
pub fn rms(x: Tensor<3>, w: &Tensor<1>, eps: f32) -> Tensor<3> {
    let dt = x.dtype();
    let x = x.cast(DType::F32);
    let ms = x.clone().powi_scalar(2).mean_dim(2);
    (x * (ms + eps).sqrt().recip() * w.clone().unsqueeze::<3>()).cast(dt)
}

/// Depthwise convolution along T of (items, T, C): kernel (C, 1, taps).
/// As a sum of the input's shifted copies, each scaled per channel: the
/// card's own convolution is many times slower at this.
pub fn depthwise_time(x: Tensor<3>, w: &Tensor<3>, b: &Tensor<1>, taps: usize) -> Tensor<3> {
    let [n, t, c] = x.dims();
    let dt = x.dtype();
    let p = taps / 2;
    let w = w.clone().reshape([c, taps]).cast(dt);
    let zeros = Tensor::<3>::zeros([n, p, c], &x.device()).cast(dt);
    let xp = Tensor::cat(vec![zeros.clone(), x, zeros], 1);
    let mut y = b.clone().cast(dt).reshape([1, 1, c]).repeat_dim(0, 1);
    let mut acc: Option<Tensor<3>> = None;
    for k in 0..taps {
        let term = xp.clone().narrow(1, k, t) * w.clone().narrow(1, k, 1).reshape([1, 1, c]);
        acc = Some(match acc {
            Some(a) => a + term,
            None => term,
        });
    }
    y = y + acc.expect("at least one tap");
    y
}

pub use burn::tensor::activation::sigmoid;

/// Apollo's six layers on the card.
pub mod apollo {
    use super::*;

    const DIM: usize = 256;
    const HEADS: usize = 8;
    const HEAD: usize = DIM / HEADS;
    const EPS: f32 = 1e-5;

    pub struct Roformer {
        pub cos: Tensor<2>,
        pub sin: Tensor<2>,
        pub norm: Tensor<1>,
        pub qkv: GLin,
        pub out: GLin,
        pub mlp_norm: Tensor<1>,
        pub mlp: GLin,
        pub mlp_out: GLin,
    }

    pub struct Block {
        pub dw: Tensor<3>,
        pub dw_b: Tensor<1>,
        pub norm: Tensor<1>,
        pub up: GLin,
        pub down: GLin,
    }

    pub struct Layer {
        pub band: Roformer,
        pub seq: Vec<Block>,
    }

    /// Rotary positions on (T, H, L, n): each pair (a, b) becomes
    /// (a cos - b sin, b cos + a sin), the angles by position along L.
    fn rope(f: Tensor<4>, cos: &Tensor<2>, sin: &Tensor<2>) -> Tensor<4> {
        let [t, h, l, n] = f.dims();
        let pairs = f.clone().reshape([t, h, l, n / 2, 2]);
        let a = pairs.clone().narrow(4, 0, 1);
        let b = pairs.narrow(4, 1, 1);
        let turned = Tensor::cat(vec![b.neg(), a], 4).reshape([t, h, l, n]);
        let c = cos.clone().narrow(0, 0, l).unsqueeze::<4>();
        let s = sin.clone().narrow(0, 0, l).unsqueeze::<4>();
        f * c + turned * s
    }

    impl Roformer {
        /// `x` is (T, bands, C).
        fn forward(&self, x: Tensor<3>) -> Tensor<3> {
            let [t, l, _] = x.dims();
            let w = self.qkv.run(rms(x.clone(), &self.norm, EPS)); // T, L, 3C
            let w = w.reshape([t, l, HEADS, HEAD * 3]).swap_dims(1, 2); // T, H, L, 3n
            let q = rope(w.clone().narrow(3, 0, HEAD), &self.cos, &self.sin);
            let k = rope(w.clone().narrow(3, HEAD, HEAD), &self.cos, &self.sin);
            let v = w.narrow(3, 2 * HEAD, HEAD);
            let att = softmax(q.matmul(k.swap_dims(2, 3)) / (HEAD as f32).sqrt(), 3);
            let a = att.matmul(v).swap_dims(1, 2).reshape([t, l, DIM]);
            let out = self.out.run(a) + x;
            let m = silu(self.mlp.run(rms(out.clone(), &self.mlp_norm, EPS)));
            let gate = m.clone().narrow(2, 0, DIM * 4);
            let z = m.narrow(2, DIM * 4, DIM * 4);
            out.clone() + self.mlp_out.run(silu(gate) * z)
        }
    }

    impl Block {
        /// `x` is (bands, T, C).
        fn forward(&self, x: Tensor<3>) -> Tensor<3> {
            let y = depthwise_time(x.clone(), &self.dw, &self.dw_b, 7);
            let y = rms(y, &self.norm, EPS);
            x + self.down.run(silu(self.up.run(y)))
        }
    }

    impl Layer {
        /// `x` is (bands, T, C).
        pub fn forward(&self, x: Tensor<3>) -> Tensor<3> {
            let y = self.band.forward(x.swap_dims(0, 1)).swap_dims(0, 1);
            self.seq.iter().fold(y, |y, b| b.forward(y))
        }

        /// The six layers, in full precision (Apollo's features grow past
        /// what half precision holds).
        pub fn run_all(layers: &[Layer], x: Tensor<3>) -> Tensor<3> {
            let y = layers.iter().fold(x, |x, l| {
                let y = l.forward(x);
                // Each layer worked out before the next is queued.
                let _ = y.device().sync();
                y
            });
            y.cast(DType::F32)
        }
    }
}

/// Layer norm over the last dimension, with weight and bias; worked in
/// full precision, given back in `x`'s.
pub fn layer_norm(x: Tensor<3>, w: &Tensor<1>, b: &Tensor<1>, eps: f32) -> Tensor<3> {
    let dt = x.dtype();
    let x = x.cast(DType::F32);
    let mean = x.clone().mean_dim(2);
    let c = x - mean;
    let var = c.clone().powi_scalar(2).mean_dim(2);
    (c * (var + eps).sqrt().recip() * w.clone().unsqueeze::<3>() + b.clone().unsqueeze::<3>()).cast(dt)
}

/// AP-BWE's network on the card.
pub mod apbwe {
    use super::*;
    use burn::tensor::activation::gelu;

    const EPS: f32 = 1e-6;

    pub struct Norm {
        pub w: Tensor<1>,
        pub b: Tensor<1>,
    }

    impl Norm {
        fn run(&self, x: Tensor<3>) -> Tensor<3> {
            layer_norm(x, &self.w, &self.b, EPS)
        }
    }

    pub struct Block {
        pub dw: Tensor<3>,
        pub dw_b: Tensor<1>,
        pub norm: Norm,
        pub pw1: GLin,
        pub pw2: GLin,
        pub gamma: Tensor<1>,
    }

    impl Block {
        /// `x` is (1, T, C).
        fn forward(&self, x: Tensor<3>) -> Tensor<3> {
            let y = self.norm.run(depthwise_time(x.clone(), &self.dw, &self.dw_b, 7));
            let y = self.pw2.run(gelu(self.pw1.run(y)));
            let dt = y.dtype();
            x + y * self.gamma.clone().cast(dt).unsqueeze::<3>()
        }
    }

    pub struct Net {
        pub pre_mag: (Tensor<3>, Tensor<1>),
        pub pre_pha: (Tensor<3>, Tensor<1>),
        pub norm_pre_mag: Norm,
        pub norm_pre_pha: Norm,
        pub mag: Vec<Block>,
        pub pha: Vec<Block>,
        pub norm_post_mag: Norm,
        pub norm_post_pha: Norm,
        pub post_mag: GLin,
        pub post_pha_r: GLin,
        pub post_pha_i: GLin,
    }

    impl Net {
        /// Log-amplitude and phase (1, bins, T) in; the wide-band
        /// log-amplitude and the phase's (real, imaginary) pair out, each
        /// (1, T, bins).
        pub fn forward(&self, mag: Tensor<3>, pha: Tensor<3>) -> (Tensor<3>, Tensor<3>, Tensor<3>) {
            // The first convolution (7 taps, every bin to every channel) as
            // one matrix product over the input's shifted copies.
            let pre = |x: Tensor<3>, (w, b): &(Tensor<3>, Tensor<1>)| -> Tensor<3> {
                let [_, bins, t] = x.dims();
                let [o, _, k] = w.dims();
                let p = k / 2;
                let d = x.device();
                let z = Tensor::<3>::zeros([1, bins, p], &d);
                let xp = Tensor::cat(vec![z.clone(), x, z], 2);
                let cols: Vec<Tensor<3>> = (0..k).map(|j| xp.clone().narrow(2, j, t)).collect();
                let cols = Tensor::cat(cols, 1).reshape([k * bins, t]); // tap-major
                let wm = w.clone().swap_dims(1, 2).reshape([o, k * bins]);
                let (cols, wm, dt) = if half() {
                    (cols.cast(DType::F16), wm.cast(DType::F16), DType::F16)
                } else {
                    (cols, wm, DType::F32)
                };
                let y = wm.matmul(cols) + b.clone().cast(dt).reshape([o, 1]);
                y.unsqueeze_dim::<3>(0).swap_dims(1, 2)
            };
            let mut xm = self.norm_pre_mag.run(pre(mag.clone(), &self.pre_mag));
            let mut xp = self.norm_pre_pha.run(pre(pha, &self.pre_pha));
            for (bm, bp) in self.mag.iter().zip(&self.pha) {
                xm = xm + xp.clone();
                xp = xp + xm.clone();
                xm = bm.forward(xm);
                xp = bp.forward(xp);
            }
            let m = mag.swap_dims(1, 2) + self.post_mag.run(self.norm_post_mag.run(xm)).cast(DType::F32);
            let xp = self.norm_post_pha.run(xp);
            (
                m,
                self.post_pha_r.run(xp.clone()).cast(DType::F32),
                self.post_pha_i.run(xp).cast(DType::F32),
            )
        }
    }
}
