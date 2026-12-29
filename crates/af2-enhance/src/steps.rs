// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The RoFormers' other steps on the card, one kernel each where Burn
//! makes several passes over memory: a linear layer's bias with the GELU
//! after it; the RMS norm; and the gates on the attention's heads with the
//! heads joined again. The sums are the same ones, in full precision.
//! `AF2_STEPS=0` goes back to Burn's. (A matrix product of our own, with
//! the bias and GELU in it, ran at half the speed of Burn's.)

use burn::tensor::Tensor;
use burn_backend::cubecl::dtype_to_storage_type;
use burn_cubecl::{tensor::CubeTensor, Cube};
use cubecl::prelude::{CubeCount, CubeDim};

/// Whether these kernels are used (`AF2_STEPS=0` turns them off).
pub fn steps_on() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("AF2_STEPS").is_ok_and(|v| v == "0"))
}

mod k {
    use cubecl::prelude::*;

    /// `x` + `bias` along the last axis (`cols` long), then the GELU.
    #[cube(launch)]
    pub fn gelu_kernel<F: Float>(
        x: &Tensor<F>,
        bias: &Tensor<F>,
        out: &mut Tensor<F>,
        cols: u32,
        #[define(F)] _dtype: ElemType,
    ) {
        let col = CUBE_POS_X * CUBE_DIM_X + UNIT_POS_X;
        if col < cols {
            let at = (CUBE_POS_Y * cols + col) as usize;
            let y = f32::cast_from(x[at]) + f32::cast_from(bias[col as usize]);
            let y = y * (Erf::erf(y / f32::new(1.4142135_f32)) + f32::new(1.0_f32)) / f32::new(2.0_f32);
            out[at] = F::cast_from(y);
        }
    }

    /// Each row of `x` (rows, w) over its length, times `gamma` (w) and
    /// `scale`; one group a row.
    #[cube(launch)]
    pub fn rms_kernel<F: Float>(
        x: &Tensor<F>,
        gamma: &Tensor<F>,
        out: &mut Tensor<F>,
        w: u32,
        scale: f32,
        #[comptime] threads: usize,
        #[define(F)] _dtype: ElemType,
    ) {
        let w = w as usize;
        let base = CUBE_POS_X as usize * w;
        let me = UNIT_POS_X as usize;
        let mut parts = Shared::<[f32]>::new_slice(threads);
        let mut s = f32::new(0.0_f32);
        let mut i = me;
        while i < w {
            let v = f32::cast_from(x[base + i]);
            s += v * v;
            i += threads;
        }
        parts[me] = s;
        sync_cube();
        let mut total = f32::new(0.0_f32);
        #[unroll]
        for t in 0..threads {
            total += parts[t];
        }
        let len = f32::max(f32::sqrt(total), f32::new(1e-12_f32));
        let mut i = me;
        while i < w {
            out[base + i] = F::cast_from(f32::cast_from(x[base + i]) / len * (f32::cast_from(gamma[i]) * scale));
            i += threads;
        }
    }

    /// `o` (batch, heads, n, dh) times the sigmoid of `g` (batch, n,
    /// heads), laid out (batch, n, heads · dh).
    #[cube(launch)]
    pub fn gate_kernel<F: Float>(
        o: &Tensor<F>,
        g: &Tensor<F>,
        out: &mut Tensor<F>,
        n: u32,
        heads: u32,
        dh: u32,
        #[define(F)] _dtype: ElemType,
    ) {
        let p = CUBE_POS_X;
        let h = CUBE_POS_Y;
        let b = CUBE_POS_Z;
        let d = UNIT_POS_X;
        let gate = f32::cast_from(g[((b * n + p) * heads + h) as usize]);
        let gate = f32::new(1.0_f32) / (f32::new(1.0_f32) + f32::exp(-gate));
        let v = f32::cast_from(o[(((b * heads + h) * n + p) * dh + d) as usize]);
        out[(((b * n + p) * heads + h) * dh + d) as usize] = F::cast_from(v * gate);
    }
}

fn prim<const N: usize>(t: &Tensor<N>) -> Option<CubeTensor> {
    t.clone().try_into_primitive::<Cube>().ok().map(burn_cubecl::kernel::into_contiguous)
}

fn like(x: &CubeTensor, shape: impl Into<burn::tensor::Shape>) -> CubeTensor {
    burn_cubecl::ops::numeric::empty_device_dtype(x.client.clone(), x.device.clone(), shape.into(), x.dtype)
}

fn fits(v: usize) -> bool {
    v > 0 && v <= 65535
}

/// The GELU of `x` (rows, n) + `bias` (n).
pub fn bias_gelu(x: &Tensor<2>, bias: &Tensor<1>) -> Option<Tensor<2>> {
    const THREADS: usize = 64;
    let [rows, n] = x.dims();
    if !fits(rows) || !fits(n) || bias.dims() != [n] || rows * n > u32::MAX as usize {
        return None;
    }
    let (xp, bp) = (prim(x)?, prim(bias)?);
    if xp.dtype != bp.dtype {
        return None;
    }
    let out = like(&xp, [rows, n]);
    let client = xp.client.clone();
    let dt = dtype_to_storage_type(xp.dtype);
    k::gelu_kernel::launch(
        &client,
        CubeCount::Static(n.div_ceil(THREADS) as u32, rows as u32, 1),
        CubeDim::new_1d(THREADS as u32),
        xp.into_tensor_arg(),
        bp.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        n as u32,
        dt,
    );
    Some(Tensor::from_primitive::<Cube>(out))
}

/// `x / max(|x|, 1e-12) · √w · gamma` over the last axis (`w` long).
pub fn rms(x: &Tensor<3>, gamma: &Tensor<1>) -> Option<Tensor<3>> {
    const THREADS: usize = 64;
    let [a, b, w] = x.dims();
    if !fits(a * b) || gamma.dims() != [w] || a * b * w > u32::MAX as usize {
        return None;
    }
    let (xp, gp) = (prim(x)?, prim(gamma)?);
    if xp.dtype != gp.dtype {
        return None;
    }
    let out = like(&xp, [a, b, w]);
    let client = xp.client.clone();
    let dt = dtype_to_storage_type(xp.dtype);
    k::rms_kernel::launch(
        &client,
        CubeCount::Static((a * b) as u32, 1, 1),
        CubeDim::new_1d(THREADS as u32),
        xp.into_tensor_arg(),
        gp.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        w as u32,
        (w as f32).sqrt(),
        THREADS,
        dt,
    );
    Some(Tensor::from_primitive::<Cube>(out))
}

/// The attention's output `o` (batch, heads, n, dh) times the sigmoid of
/// `gates` (batch, n, heads), its heads joined: (batch, n, heads · dh).
pub fn gate(o: &Tensor<4>, gates: &Tensor<3>) -> Option<Tensor<3>> {
    let [b, h, n, dh] = o.dims();
    if gates.dims() != [b, n, h] || !(fits(b) && fits(h) && fits(n)) || !matches!(dh, 32 | 64 | 128) || b * h * n * dh > u32::MAX as usize {
        return None;
    }
    let (op, gp) = (prim(o)?, prim(gates)?);
    if op.dtype != gp.dtype {
        return None;
    }
    let out = like(&op, [b, n, h * dh]);
    let client = op.client.clone();
    let dt = dtype_to_storage_type(op.dtype);
    k::gate_kernel::launch(
        &client,
        CubeCount::Static(n as u32, h as u32, b as u32),
        CubeDim::new_1d(dh as u32),
        op.into_tensor_arg(),
        gp.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        n as u32,
        h as u32,
        dh as u32,
        dt,
    );
    Some(Tensor::from_primitive::<Cube>(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use burn::tensor::{Distribution, TensorData};

    fn read<const N: usize>(t: Tensor<N>) -> Vec<f32> {
        t.into_data().try_to_vec::<f32>().unwrap()
    }

    fn close(got: &[f32], want: &[f32], what: &str) {
        assert_eq!(got.len(), want.len());
        for (i, (g, w)) in got.iter().zip(want).enumerate() {
            assert!((g - w).abs() <= 2e-6 * w.abs().max(1.0), "{what} at {i}: {g} {w}");
        }
    }

    #[test]
    fn the_norm_and_gates_are_the_plain_sums() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        let r = Distribution::Normal(0.0, 1.0);
        for (a, b, w) in [(3, 801, 384), (2, 5, 256), (1, 1, 70), (4, 3, 7)] {
            let (x, g) = (Tensor::<3>::random([a, b, w], r, &d), Tensor::<1>::random([w], r, &d));
            // A silent row stays silent.
            let x = x.slice_assign([0..1, 0..1, 0..w], Tensor::zeros([1, 1, w], &d));
            let got = read(rms(&x, &g).expect("runs on the card"));
            let g = read(g);
            let want: Vec<f32> = read(x)
                .chunks(w)
                .flat_map(|row| {
                    let len = row.iter().map(|v| (*v as f64).powi(2)).sum::<f64>().sqrt().max(1e-12);
                    row.iter().zip(&g).map(|(v, g)| (*v as f64 / len * *g as f64 * (w as f64).sqrt()) as f32).collect::<Vec<_>>()
                })
                .collect();
            close(&got, &want, "norm");
        }
        for (b, h, n, dh) in [(2, 8, 801, 64), (70, 8, 60, 64), (1, 3, 1, 32)] {
            let (o, g) = (Tensor::<4>::random([b, h, n, dh], r, &d), Tensor::<3>::random([b, n, h], r, &d));
            let got = read(gate(&o, &g).expect("runs on the card"));
            let (o, g) = (read(o), read(g));
            let want: Vec<f32> = (0..b * n * h * dh)
                .map(|i| {
                    let (e, hd, p, s) = (i % dh, i / dh % h, i / (dh * h) % n, i / (dh * h * n));
                    let q = 1.0 / (1.0 + (-g[(s * n + p) * h + hd] as f64).exp());
                    (o[((s * h + hd) * n + p) * dh + e] as f64 * q) as f32
                })
                .collect();
            close(&got, &want, "gates");
        }
    }

    #[test]
    fn the_bias_and_gelu_are_burns() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        for (rows, n) in [(1000, 1536), (3, 1024), (5, 7)] {
            let v: Vec<f32> = (0..rows * n).map(|i| (i % 1601) as f32 / 100.0 - 8.0).collect();
            let x = Tensor::<2>::from_data(TensorData::new(v, [rows, n]), &d);
            let b = Tensor::<1>::random([n], Distribution::Normal(0.0, 1.0), &d);
            let got = read(bias_gelu(&x, &b).expect("runs on the card"));
            close(&got, &read(burn::tensor::activation::gelu(x + b.unsqueeze())), "gelu");
        }
    }
}
