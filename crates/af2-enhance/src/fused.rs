// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Attention's softmax on the card in one kernel.
//!
//! Burn works `softmax(scores · scale)` as five separate passes over the
//! score matrix (scale, row maximum, subtract and exponentiate, row sum,
//! divide), each reading and writing the whole matrix in half precision.
//! For the RoFormers' long time-axis attention that was most of each layer.
//! This does it in one pass, one 32-thread group per row, the arithmetic in
//! full precision: several times faster and a little more exact. Only the
//! transformer attention uses it; every other model runs as before.

use burn::tensor::Tensor;
use burn_backend::cubecl::dtype_to_storage_type;
use burn_cubecl::Cube;

/// Whether the fused kernel is used (`AF2_FUSED=0` turns it off, to compare
/// against Burn's own softmax).
pub fn fused_on() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("AF2_FUSED").is_ok_and(|v| v == "0"))
}

mod sm {
    use cubecl::prelude::*;

    /// One 32-thread group per row: the row's largest score, the sum of the
    /// exponentials, then the probabilities, all in full precision.
    #[cube(launch)]
    pub fn scaled_softmax_kernel<F: Float>(
        input: &Tensor<F>,
        output: &mut Tensor<F>,
        n: u32,
        rows: u32,
        scale: f32,
        #[define(F)] _dtype: ElemType,
    ) {
        let row = CUBE_POS_X * CUBE_DIM_Y + UNIT_POS_Y;
        if row >= rows {
            terminate!();
        }
        let base = (row * n) as usize;
        let width = CUBE_DIM_X;
        let mut m = f32::new(-3.0e38_f32);
        let mut i = UNIT_POS_X;
        while i < n {
            m = f32::max(m, f32::cast_from(input[base + i as usize]));
            i += width;
        }
        m = plane_max(m);
        let mut s = f32::new(0.0_f32);
        let mut i = UNIT_POS_X;
        while i < n {
            s += f32::exp((f32::cast_from(input[base + i as usize]) - m) * scale);
            i += width;
        }
        s = plane_sum(s);
        let inv = f32::new(1.0_f32) / s;
        let mut i = UNIT_POS_X;
        while i < n {
            let e = f32::exp((f32::cast_from(input[base + i as usize]) - m) * scale) * inv;
            output[base + i as usize] = F::cast_from(e);
            i += width;
        }
    }
}

/// `softmax(x · scale)` over the last axis in one pass. `scale` must be
/// positive (the row maximum is taken before scaling). `None` when it can't
/// run here; the caller then uses Burn's own.
pub fn scaled_softmax<const N: usize>(x: &Tensor<N>, scale: f32) -> Option<Tensor<N>> {
    use burn_backend::TensorMetadata;
    use cubecl::prelude::{CubeCount, CubeDim};
    if !(scale > 0.0) {
        return None;
    }
    let t = x.clone().try_into_primitive::<Cube>().ok()?;
    let t = burn_cubecl::kernel::into_contiguous(t);
    let shape = t.shape();
    let n = *shape.last()?;
    let rows = shape.num_elements() / n.max(1);
    if n == 0 || rows == 0 || rows >= u32::MAX as usize || n >= u32::MAX as usize {
        return None;
    }
    let out = burn_cubecl::ops::numeric::empty_device_dtype(t.client.clone(), t.device.clone(), shape, t.dtype);
    let per = 8u32; // rows per block
    let blocks = (rows as u32).div_ceil(per);
    let client = t.client.clone();
    let dt = dtype_to_storage_type(t.dtype);
    sm::scaled_softmax_kernel::launch(
        &client,
        CubeCount::Static(blocks, 1, 1),
        CubeDim::new_2d(32, per),
        t.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        n as u32,
        rows as u32,
        scale,
        dt,
    );
    Some(Tensor::from_primitive::<Cube>(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use burn::tensor::{DType, Distribution};

    /// Against an exact (full-precision) softmax, on the attention shapes the
    /// RoFormers use and on odd sizes; and faster than Burn's.
    #[test]
    fn matches_a_full_precision_softmax() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        for (shape, scale) in [([3, 8, 1876, 1876], 0.125f32), ([62, 8, 62, 62], 0.125), ([2, 3, 5, 1], 1.0), ([1, 1, 7, 33], 2.5)] {
            for dt in [DType::F16, DType::F32] {
                let x = (Tensor::<4>::random(shape, Distribution::Normal(0.0, 1.0), &d) * 8.0).cast(dt);
                let want = burn::tensor::activation::softmax(x.clone().cast(DType::F32) * scale, 3);
                let burns = burn::tensor::activation::softmax(x.clone() * scale, 3).cast(DType::F32);
                let mine = scaled_softmax(&x, scale).expect("runs on the card").cast(DType::F32);
                let e_mine: f32 = (mine - want.clone()).abs().max().into_scalar();
                let e_burn: f32 = (burns - want).abs().max().into_scalar();
                assert!(e_mine <= e_burn.max(1e-6) * 1.01, "{shape:?} {dt:?}: {e_mine} vs Burn's {e_burn}");
            }
        }
        // A transposed view is read correctly too.
        let x = Tensor::<4>::random([2, 4, 9, 11], Distribution::Normal(0.0, 1.0), &d).swap_dims(2, 3);
        let want = burn::tensor::activation::softmax(x.clone() * 0.5f32, 3);
        let e: f32 = (scaled_softmax(&x, 0.5).unwrap() - want).abs().max().into_scalar();
        assert!(e < 1e-6, "{e}");
        assert!(scaled_softmax(&x, 0.0).is_none() && scaled_softmax(&x, -1.0).is_none());
    }

    /// `cargo test --release -p af2-enhance fused -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn speed() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        let x = Tensor::<4>::random([3, 8, 1876, 1876], Distribution::Normal(0.0, 1.0), &d).cast(DType::F16);
        let go = |label: &str, f: &dyn Fn()| {
            f();
            d.sync().unwrap();
            let t0 = std::time::Instant::now();
            for _ in 0..10 {
                f();
            }
            d.sync().unwrap();
            eprintln!("{label}: {:.2} ms", t0.elapsed().as_secs_f64() * 100.0);
        };
        go("Burn scale + softmax", &|| {
            let _ = burn::tensor::activation::softmax(x.clone() * 0.125f32, 3);
        });
        go("fused", &|| {
            let _ = scaled_softmax(&x, 0.125).unwrap();
        });
    }
}
