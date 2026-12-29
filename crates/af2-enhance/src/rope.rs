// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Rotary positions on the card in one kernel: takes the joined queries,
//! keys and values (batch, n, 3 · heads · dh) apart into three tensors
//! (batch, heads, n, dh), turning the queries and keys on the way. Burn
//! works the same out in a dozen passes over memory. `AF2_ROPE=0` goes
//! back to those.

use burn::tensor::Tensor;
use burn_backend::cubecl::dtype_to_storage_type;
use burn_cubecl::Cube;

/// Whether the one-kernel rotary step is used (`AF2_ROPE=0` turns it off).
pub fn rope_on() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("AF2_ROPE").is_ok_and(|v| v == "0"))
}

mod k {
    use cubecl::prelude::*;

    /// One group per (position, head, sequence), one thread per pair.
    #[cube(launch)]
    pub fn rope_kernel<F: Float>(
        x: &Tensor<F>,
        cos: &Tensor<F>,
        sin: &Tensor<F>,
        q: &mut Tensor<F>,
        k: &mut Tensor<F>,
        v: &mut Tensor<F>,
        n: u32,
        heads: u32,
        dh: u32,
        #[define(F)] _dtype: ElemType,
    ) {
        let p = CUBE_POS_X;
        let h = CUBE_POS_Y;
        let b = CUBE_POS_Z;
        let d = UNIT_POS_X * 2;
        let part = heads * dh;
        let from = ((b * n + p) * 3 * part + h * dh + d) as usize;
        let to = (((b * heads + h) * n + p) * dh + d) as usize;
        let at = (p * dh + d) as usize;
        let part = part as usize;
        let c = cos[at];
        let s = sin[at];
        let q0 = x[from];
        let q1 = x[from + 1];
        q[to] = q0 * c - q1 * s;
        q[to + 1] = q1 * c + q0 * s;
        let k0 = x[from + part];
        let k1 = x[from + part + 1];
        k[to] = k0 * c - k1 * s;
        k[to + 1] = k1 * c + k0 * s;
        v[to] = x[from + 2 * part];
        v[to + 1] = x[from + 2 * part + 1];
    }
}

/// Queries, keys and values from `x` (batch, n, 3 · heads · dh), the first
/// two turned by `cos` and `sin` (n, dh). `None` when it can't run here.
pub fn split(x: &Tensor<3>, cos: &Tensor<2>, sin: &Tensor<2>, heads: usize, dh: usize) -> Option<[Tensor<4>; 3]> {
    use cubecl::prelude::{CubeCount, CubeDim};
    let [b, n, w] = x.dims();
    let fits = |v: usize| v > 0 && v <= 65535;
    if w != 3 * heads * dh || cos.dims() != [n, dh] || sin.dims() != [n, dh] || !matches!(dh, 32 | 64 | 128) {
        return None;
    }
    if !(fits(b) && fits(n) && fits(heads)) || (b * n * w) > u32::MAX as usize {
        return None;
    }
    let xp = burn_cubecl::kernel::into_contiguous(x.clone().try_into_primitive::<Cube>().ok()?);
    let cp = burn_cubecl::kernel::into_contiguous(cos.clone().try_into_primitive::<Cube>().ok()?);
    let sp = burn_cubecl::kernel::into_contiguous(sin.clone().try_into_primitive::<Cube>().ok()?);
    if xp.dtype != cp.dtype || xp.dtype != sp.dtype {
        return None;
    }
    let client = xp.client.clone();
    let dt = dtype_to_storage_type(xp.dtype);
    let out = || {
        let shape = burn::tensor::Shape::from([b, heads, n, dh]);
        burn_cubecl::ops::numeric::empty_device_dtype(xp.client.clone(), xp.device.clone(), shape, xp.dtype)
    };
    let (q, k, v) = (out(), out(), out());
    k::rope_kernel::launch(
        &client,
        CubeCount::Static(n as u32, heads as u32, b as u32),
        CubeDim::new_1d(dh as u32 / 2),
        xp.clone().into_tensor_arg(),
        cp.into_tensor_arg(),
        sp.into_tensor_arg(),
        q.clone().into_tensor_arg(),
        k.clone().into_tensor_arg(),
        v.clone().into_tensor_arg(),
        n as u32,
        heads as u32,
        dh as u32,
        dt,
    );
    Some([q, k, v].map(Tensor::from_primitive::<Cube>))
}

#[cfg(test)]
mod tests {
    use super::*;
    use burn::tensor::Distribution;

    #[test]
    fn turns_as_the_plain_sums_do() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        for (b, n, h, dh) in [(3, 1151, 8, 64), (70, 62, 8, 64), (1, 1, 2, 32), (2, 7, 3, 128)] {
            let x = Tensor::<3>::random([b, n, 3 * h * dh], Distribution::Normal(0.0, 1.0), &d);
            let angle: Vec<f32> = (0..n * dh).map(|i| ((i / dh) as f32) * 0.7 / (1 + (i % dh) / 2) as f32).collect();
            let make = |f: fn(f32) -> f32| {
                let v: Vec<f32> = angle.iter().map(|a| f(*a)).collect();
                Tensor::<2>::from_data(burn::tensor::TensorData::new(v, [n, dh]), &d)
            };
            let (cos, sin) = (make(f32::cos), make(f32::sin));
            let read = |t: Tensor<4>| t.into_data().try_to_vec::<f32>().unwrap();
            let got = split(&x, &cos, &sin, h, dh).expect("runs on the card").map(read);
            let xs = x.into_data().try_to_vec::<f32>().unwrap();
            for (part, got) in got.iter().enumerate() {
                for i in 0..b * h * n * dh {
                    let (e, p, hd, s) = (i % dh, i / dh % n, i / (dh * n) % h, i / (dh * n * h));
                    let at = |e: usize| xs[(s * n + p) * 3 * h * dh + (part * h + hd) * dh + e];
                    let (sn, cs) = angle[p * dh + e].sin_cos();
                    let want = match (part, e % 2) {
                        (2, _) => at(e),
                        (_, 0) => at(e) * cs - at(e + 1) * sn,
                        _ => at(e) * cs + at(e - 1) * sn,
                    };
                    assert!((got[i] - want).abs() < 2e-6 * want.abs().max(1.0) * 4.0, "{b} {n} {h} {dh} part {part} at {i}: {} {want}", got[i]);
                }
            }
        }
    }
}
