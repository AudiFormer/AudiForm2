// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! One tensor type for the networks that run both on the graphics card
//! and on the processor: Burn (wgpu) on the card, candle on the
//! processor (whose matrix products use every core; Burn's own processor
//! backend does them on one). The methods are Burn's, so the network code
//! reads the same either way; binary operations broadcast as Burn's do.
//!
//! Errors from candle here are shape mistakes in the network code, so
//! they panic, as Burn's do.

use std::ops::{Add, Div, Mul, Sub};

use burn::tensor::{Tensor as BT, TensorData};
use candle_core::Tensor as CT;

#[derive(Clone)]
pub enum Dev {
    Card(burn::tensor::Device),
    Cpu,
}

#[derive(Clone)]
pub enum T<const N: usize> {
    B(BT<N>),
    C(CT),
}

fn ok<X>(r: candle_core::Result<X>) -> X {
    r.unwrap_or_else(|e| panic!("tensor: {e}"))
}

fn arr<const N: usize>(d: &[usize]) -> [usize; N] {
    d.try_into().unwrap_or_else(|_| panic!("tensor: rank {} where {N} was expected", d.len()))
}

impl<const N: usize> T<N> {
    pub fn from_vec(v: Vec<f32>, shape: [usize; N], d: &Dev) -> T<N> {
        match d {
            Dev::Card(d) => T::B(BT::from_data(TensorData::new(v, shape), d)),
            Dev::Cpu => T::C(ok(CT::from_vec(v, shape.to_vec(), &candle_core::Device::Cpu))),
        }
    }

    /// Waits until the graphics card has done everything queued so far
    /// (nothing on the processor, where work is done as it is asked for).
    pub fn wait_done(&self) {
        if let T::B(t) = self {
            let _ = t.device().sync();
        }
    }

    /// On the processor (candle).
    pub fn on_cpu(&self) -> bool {
        matches!(self, T::C(_))
    }

    pub fn device(&self) -> Dev {
        match self {
            T::B(t) => Dev::Card(t.device()),
            T::C(_) => Dev::Cpu,
        }
    }

    pub fn dims(&self) -> [usize; N] {
        match self {
            T::B(t) => t.dims(),
            T::C(t) => arr(t.dims()),
        }
    }

    pub fn into_vec(self) -> Vec<f32> {
        match self {
            T::B(t) => t.into_data().convert::<f32>().try_to_vec::<f32>().unwrap_or_default(),
            T::C(t) => ok(ok(t.flatten_all()).to_vec1()),
        }
    }

    pub fn reshape<const M: usize>(self, s: [usize; M]) -> T<M> {
        match self {
            T::B(t) => T::B(t.reshape(s)),
            T::C(t) => T::C(ok(t.reshape(s.to_vec()))),
        }
    }

    pub fn narrow(self, dim: usize, start: usize, len: usize) -> T<N> {
        match self {
            T::B(t) => T::B(t.narrow(dim, start, len)),
            T::C(t) => T::C(ok(t.narrow(dim, start, len))),
        }
    }

    pub fn swap_dims(self, a: usize, b: usize) -> T<N> {
        match self {
            T::B(t) => T::B(t.swap_dims(a, b)),
            T::C(t) => T::C(ok(t.transpose(a, b))),
        }
    }

    /// The last two axes swapped.
    pub fn transpose(self) -> T<N> {
        self.swap_dims(N - 2, N - 1)
    }

    /// `softmax(self · scale)` over the last axis; on the card in one fused
    /// pass worked in full precision (see `fused`).
    pub fn scaled_softmax(self, scale: f32) -> T<N> {
        if let T::B(b) = &self {
            if crate::fused::fused_on() {
                if let Some(y) = crate::fused::scaled_softmax(b, scale) {
                    return T::B(y);
                }
            }
        }
        crate::tensor::softmax(self * scale, N - 1)
    }

    /// `softmax(self · kᵀ · scale) · v` in one kernel on the card
    /// (`flash.rs`); `None` on the processor or where it can't run.
    pub fn flash_attention(&self, k: &T<N>, v: &T<N>, scale: f32) -> Option<T<N>> {
        match (self, k, v) {
            (T::B(q), T::B(k), T::B(v)) if crate::flash::flash_on() => crate::flash::attention(q, k, v, scale).map(T::B),
            _ => None,
        }
    }

    /// Queries, keys and values out of this (batch, n, 3 · heads · dh), the
    /// first two turned by rotary positions, in one kernel on the card
    /// (`rope.rs`); `None` on the processor or where it can't run.
    pub fn split_rope(&self, cos: &T<2>, sin: &T<2>, heads: usize, dh: usize) -> Option<[T<4>; 3]> {
        match (self, cos, sin) {
            (T::B(x), T::B(c), T::B(s)) if crate::rope::rope_on() && N == 3 => {
                crate::rope::split(&x.clone().reshape::<3, _>(arr::<3>(&x.dims())), c, s, heads, dh).map(|a| a.map(T::B))
            }
            _ => None,
        }
    }

    /// As [`T::split_rope`] for polar positions (`polar.rs`): the queries
    /// and keys come out twice as wide as the values.
    pub fn split_polar(&self, table: &T<3>, heads: usize, dh: usize) -> Option<[T<4>; 3]> {
        match (self, table) {
            (T::B(x), T::B(t)) if N == 3 => {
                crate::polar::split(&x.clone().reshape::<3, _>(arr::<3>(&x.dims())), t, heads, dh).map(|a| a.map(T::B))
            }
            _ => None,
        }
    }

    /// The RMS norm over the last axis in one kernel on the card
    /// (`steps.rs`); `None` on the processor or where it can't run.
    pub fn one_pass_rms(&self, gamma: &T<1>) -> Option<T<N>> {
        match (self, gamma) {
            (T::B(x), T::B(g)) if crate::steps::steps_on() && N == 3 => {
                crate::steps::rms(&x.clone().reshape::<3, _>(arr::<3>(&x.dims())), g).map(|y| T::B(y.reshape(self.dims())))
            }
            _ => None,
        }
    }

    /// This (rows, n) with `bias` (n) added, then the GELU, likewise.
    pub fn one_pass_bias_gelu(&self, bias: &T<1>) -> Option<T<N>> {
        match (self, bias) {
            (T::B(x), T::B(b)) if crate::steps::steps_on() && N == 2 => {
                crate::steps::bias_gelu(&x.clone().reshape::<2, _>(arr::<2>(&x.dims())), b).map(|y| T::B(y.reshape(self.dims())))
            }
            _ => None,
        }
    }

    /// This (batch, heads, n, dh) times the sigmoid of `gates` (batch, n,
    /// heads), the heads joined, likewise.
    pub fn one_pass_gate(&self, gates: &T<3>) -> Option<T<3>> {
        match (self, gates) {
            (T::B(o), T::B(g)) if crate::steps::steps_on() && N == 4 => {
                crate::steps::gate(&o.clone().reshape::<4, _>(arr::<4>(&o.dims())), g).map(T::B)
            }
            _ => None,
        }
    }

    /// As the right side of [`T::matmul_weights`]: in 16-bit where the card's
    /// tensor cores can be used and gain from it, else as it is.
    pub fn to_half(self) -> T<N> {
        match self {
            T::B(t) if crate::cores::worth(&t.dims()) && crate::cores::ready(&t.device()) => T::B(t.cast(burn::tensor::DType::F16)),
            t => t,
        }
    }

    /// The product with weights that may have been through [`T::to_half`].
    pub fn matmul_weights(self, w: &T<N>) -> T<N> {
        match (self, w) {
            (T::B(a), T::B(b)) if b.dtype() == burn::tensor::DType::F16 => T::B(crate::cores::matmul(a, b)),
            (a, b) => a.matmul(b.clone()),
        }
    }

    pub fn matmul(self, o: T<N>) -> T<N> {
        match (self, o) {
            (T::B(a), T::B(b)) => T::B(a.matmul(b)),
            (T::C(a), T::C(b)) => T::C(match a.matmul(&b) {
                Ok(y) => y,
                // candle multiplies only (nearly) contiguous operands.
                Err(_) => ok(ok(a.contiguous()).matmul(&ok(b.contiguous()))),
            }),
            _ => panic!("tensor: two devices"),
        }
    }

    /// Axes of size one put in front up to rank `M`.
    pub fn unsqueeze<const M: usize>(self) -> T<M> {
        match self {
            T::B(t) => T::B(t.unsqueeze::<M>()),
            T::C(t) => {
                let mut s = vec![1usize; M - N];
                s.extend_from_slice(t.dims());
                T::C(ok(t.reshape(s)))
            }
        }
    }

    pub fn unsqueeze_dim<const M: usize>(self, d: usize) -> T<M> {
        match self {
            T::B(t) => T::B(t.unsqueeze_dim::<M>(d)),
            T::C(t) => T::C(ok(t.unsqueeze(d))),
        }
    }

    pub fn sum_dim(self, d: usize) -> T<N> {
        match self {
            T::B(t) => T::B(t.sum_dim(d)),
            T::C(t) => T::C(ok(t.sum_keepdim(d))),
        }
    }

    pub fn mean_dim(self, d: usize) -> T<N> {
        match self {
            T::B(t) => T::B(t.mean_dim(d)),
            T::C(t) => T::C(ok(t.mean_keepdim(d))),
        }
    }

    pub fn max_dim(self, d: usize) -> T<N> {
        match self {
            T::B(t) => T::B(t.max_dim(d)),
            T::C(t) => T::C(ok(t.max_keepdim(d))),
        }
    }

    pub fn powi_scalar(self, p: i32) -> T<N> {
        match self {
            T::B(t) => T::B(t.powi_scalar(p)),
            T::C(t) => T::C(ok(if p == 2 { t.sqr() } else { t.powf(p as f64) })),
        }
    }

    pub fn sqrt(self) -> T<N> {
        match self {
            T::B(t) => T::B(t.sqrt()),
            T::C(t) => T::C(ok(t.sqrt())),
        }
    }

    pub fn clamp_min(self, v: f32) -> T<N> {
        match self {
            T::B(t) => T::B(t.clamp_min(v)),
            T::C(t) => T::C(ok(t.maximum(v as f64))),
        }
    }

    pub fn neg(self) -> T<N> {
        match self {
            T::B(t) => T::B(t.neg()),
            T::C(t) => T::C(ok(t.neg())),
        }
    }

    pub fn tanh(self) -> T<N> {
        match self {
            T::B(t) => T::B(t.tanh()),
            T::C(t) => T::C(ok(t.tanh())),
        }
    }

    /// Zeros around the last two axes: (left, right, top, bottom).
    pub fn pad(self, p: (usize, usize, usize, usize)) -> T<N> {
        match self {
            T::B(t) => T::B(t.pad(p, burn::tensor::ops::PadMode::Constant(0.0))),
            T::C(t) => {
                let t = ok(t.pad_with_zeros(N - 1, p.0, p.1));
                T::C(ok(t.pad_with_zeros(N - 2, p.2, p.3)))
            }
        }
    }

    pub fn expand(self, s: [usize; N]) -> T<N> {
        match self {
            T::B(t) => T::B(t.expand(s)),
            T::C(t) => T::C(ok(t.broadcast_as(s.to_vec()))),
        }
    }

    pub fn cat(v: Vec<T<N>>, dim: usize) -> T<N> {
        if matches!(v.first(), Some(T::B(_))) {
            T::B(BT::cat(v.into_iter().map(|t| if let T::B(t) = t { t } else { panic!("tensor: two devices") }).collect(), dim))
        } else {
            let v: Vec<CT> = v.into_iter().map(|t| if let T::C(t) = t { t } else { panic!("tensor: two devices") }).collect();
            T::C(ok(CT::cat(&v, dim)))
        }
    }

    pub fn stack<const M: usize>(v: Vec<T<N>>, dim: usize) -> T<M> {
        if matches!(v.first(), Some(T::B(_))) {
            T::B(BT::stack::<M>(v.into_iter().map(|t| if let T::B(t) = t { t } else { panic!("tensor: two devices") }).collect(), dim))
        } else {
            let v: Vec<CT> = v.into_iter().map(|t| if let T::C(t) = t { t } else { panic!("tensor: two devices") }).collect();
            T::C(ok(CT::stack(&v, dim)))
        }
    }
}

pub fn sigmoid<const N: usize>(x: T<N>) -> T<N> {
    match x {
        T::B(t) => T::B(burn::tensor::activation::sigmoid(t)),
        T::C(t) => T::C(ok(candle_nn::ops::sigmoid(&t))),
    }
}

/// GELU with the error function (PyTorch's default).
pub fn gelu<const N: usize>(x: T<N>) -> T<N> {
    match x {
        T::B(t) => T::B(burn::tensor::activation::gelu(t)),
        T::C(t) => T::C(ok(t.gelu_erf())),
    }
}

pub fn softmax<const N: usize>(x: T<N>, dim: usize) -> T<N> {
    match x {
        T::B(t) => T::B(burn::tensor::activation::softmax(t, dim)),
        T::C(t) if dim == N - 1 => T::C(ok(candle_nn::ops::softmax_last_dim(&ok(t.contiguous())))),
        T::C(t) => T::C(ok(candle_nn::ops::softmax(&t, dim))),
    }
}

macro_rules! binary {
    ($tr:ident, $f:ident, $c:ident) => {
        impl<const N: usize> $tr<T<N>> for T<N> {
            type Output = T<N>;
            fn $f(self, o: T<N>) -> T<N> {
                match (self, o) {
                    (T::B(a), T::B(b)) => T::B($tr::<BT<N>>::$f(a, b)),
                    (T::C(a), T::C(b)) => T::C(ok(a.$c(&b))),
                    _ => panic!("tensor: two devices"),
                }
            }
        }
        impl<const N: usize> $tr<f32> for T<N> {
            type Output = T<N>;
            fn $f(self, v: f32) -> T<N> {
                match self {
                    T::B(a) => T::B($tr::<f32>::$f(a, v)),
                    T::C(a) => T::C(ok($tr::<f64>::$f(a, v as f64))),
                }
            }
        }
    };
}

binary!(Add, add, broadcast_add);
binary!(Sub, sub, broadcast_sub);
binary!(Mul, mul, broadcast_mul);
binary!(Div, div, broadcast_div);
