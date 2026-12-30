// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Attention on the card in one kernel ("flash" attention).
//!
//! `softmax(q·kᵀ · scale) · v` as Burn works it writes the whole score
//! matrix out (N² numbers per head), reads it back for the softmax, writes
//! it again and reads it once more for the product with `v`. For the
//! RoFormers' long time-axis attention that is gigabytes per layer. Here
//! each thread keeps one query row and its output in registers and walks
//! the keys a tile at a time from shared memory, with a running maximum
//! and sum (the online softmax), so the scores never leave the chip. All
//! arithmetic is in full precision. `AF2_FLASH=0` goes back to Burn's.

use burn::tensor::Tensor;
use burn_backend::cubecl::dtype_to_storage_type;
use burn_cubecl::Cube;

/// Whether the one-kernel attention is used (`AF2_FLASH=0` turns it off).
pub fn flash_on() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("AF2_FLASH").is_ok_and(|v| v == "0"))
}

/// Keys per shared tile.
const KEYS: usize = 32;
/// Keys per step of the running softmax.
const STEP: usize = 8;

/// Query rows per block (one thread each). Every block reads all the keys
/// and values, so on long sequences larger blocks save gigabytes of memory
/// traffic a layer; short ones would leave most of a large block idle.
fn rows(n: usize, most: u32) -> u32 {
    if n > 128 && most >= 128 { 128 } else { 64 }
}

/// Has the card's driver build the attention kernel for heads `dh` wide, so
/// that it is ready by the time a model's weights are.
pub fn prepare(d: &burn::tensor::Device, dh: usize) {
    for n in [8, 256] {
        let x = Tensor::<3>::zeros([1, n, dh], d);
        if let Some(y) = attention(&x, &x, &x, 1.0) {
            let _ = y.into_data();
        }
    }
}

mod k {
    use cubecl::prelude::*;

    /// `q` and `k` are (heads, n, kw), `v` and `out` (heads, n, dh), all
    /// contiguous.
    #[cube(launch)]
    pub fn flash_kernel<F: Float>(
        q: &Tensor<F>,
        k: &Tensor<F>,
        v: &Tensor<F>,
        out: &mut Tensor<F>,
        n: u32,
        scale: f32,
        #[comptime] dh: usize,
        #[comptime] kw: usize,
        #[comptime] bc: usize,
        #[comptime] step: usize,
        #[define(F)] _dtype: ElemType,
    ) {
        let head = CUBE_POS_Y as usize;
        let row = CUBE_POS_X * CUBE_DIM_X + UNIT_POS_X;
        let nn = n as usize;
        let base = head * nn * dh;
        let mut r = row as usize;
        if row >= n {
            r = 0;
        }
        let kbase = head * nn * kw;
        let mut qr = Array::<f32>::new(kw);
        let mut o = Array::<f32>::new(dh);
        #[unroll]
        for d in 0..kw {
            qr[d] = f32::cast_from(q[kbase + r * kw + d]) * scale;
        }
        #[unroll]
        for d in 0..dh {
            o[d] = f32::new(0.0_f32);
        }
        let mut ks = Shared::<[f32]>::new_slice(bc * kw);
        let mut vs = Shared::<[f32]>::new_slice(bc * dh);
        let mut s = Array::<f32>::new(step);
        let mut m = f32::new(-3.0e38_f32);
        let mut l = f32::new(0.0_f32);
        let mut t0 = 0usize;
        while t0 < nn {
            let mut i = UNIT_POS_X as usize;
            while i < bc * kw {
                if t0 + i / kw < nn {
                    ks[i] = f32::cast_from(k[kbase + t0 * kw + i]);
                } else {
                    ks[i] = f32::new(0.0_f32);
                }
                i += CUBE_DIM_X as usize;
            }
            let mut i = UNIT_POS_X as usize;
            while i < bc * dh {
                if t0 + i / dh < nn {
                    vs[i] = f32::cast_from(v[base + t0 * dh + i]);
                } else {
                    vs[i] = f32::new(0.0_f32);
                }
                i += CUBE_DIM_X as usize;
            }
            sync_cube();
            // The softmax is brought up to date every `step` keys: only that
            // many are written out in full, which the driver builds several
            // times faster than the whole tile, and which runs as fast.
            let mut g = 0usize;
            while g < bc {
                let mut tm = m;
                #[unroll]
                for j in 0..step {
                    let mut acc = f32::new(0.0_f32);
                    #[unroll]
                    for d in 0..kw {
                        acc += qr[d] * ks[(g + j) * kw + d];
                    }
                    if t0 + g + j >= nn {
                        acc = f32::new(-3.0e38_f32);
                    }
                    s[j] = acc;
                    tm = f32::max(tm, acc);
                }
                let corr = f32::exp(m - tm);
                l *= corr;
                #[unroll]
                for d in 0..dh {
                    o[d] *= corr;
                }
                #[unroll]
                for j in 0..step {
                    let p = f32::exp(s[j] - tm);
                    l += p;
                    #[unroll]
                    for d in 0..dh {
                        o[d] += p * vs[(g + j) * dh + d];
                    }
                }
                m = tm;
                g += step;
            }
            sync_cube();
            t0 += bc;
        }
        if row < n {
            let inv = f32::new(1.0_f32) / l;
            #[unroll]
            for d in 0..dh {
                out[base + r * dh + d] = F::cast_from(o[d] * inv);
            }
        }
    }
}

/// `softmax(q · kᵀ · scale) · v` for `q` and `k` of shape (…, n, kw) and
/// `v` (…, n, dh): the output (…, n, dh). `None` when it can't run here (the caller then
/// works it the usual way).
pub fn attention<const N: usize>(q: &Tensor<N>, k: &Tensor<N>, v: &Tensor<N>, scale: f32) -> Option<Tensor<N>> {
    use burn_backend::TensorMetadata;
    use cubecl::prelude::{CubeCount, CubeDim};
    let dims = v.dims();
    if N < 2 || k.dims() != q.dims() || q.dims()[..N - 1] != dims[..N - 1] {
        return None;
    }
    let (n, dh, kw) = (dims[N - 2], dims[N - 1], q.dims()[N - 1]);
    if !matches!(dh, 32 | 64 | 128) || !matches!(kw, 32 | 64 | 128) || n == 0 || n >= u32::MAX as usize {
        return None;
    }
    let heads: usize = dims[..N - 2].iter().product();
    if heads == 0 || heads > 65535 {
        return None;
    }
    let prim = |t: &Tensor<N>| t.clone().try_into_primitive::<Cube>().ok().map(burn_cubecl::kernel::into_contiguous);
    let (qp, kp, vp) = (prim(q)?, prim(k)?, prim(v)?);
    if qp.dtype != kp.dtype || qp.dtype != vp.dtype {
        return None;
    }
    let out = burn_cubecl::ops::numeric::empty_device_dtype(qp.client.clone(), vp.device.clone(), vp.shape(), vp.dtype);
    let client = qp.client.clone();
    let dt = dtype_to_storage_type(qp.dtype);
    let rows = rows(n, client.properties().hardware.max_units_per_cube);
    k::flash_kernel::launch(
        &client,
        CubeCount::Static((n as u32).div_ceil(rows), heads as u32, 1),
        CubeDim::new_1d(rows),
        qp.into_tensor_arg(),
        kp.into_tensor_arg(),
        vp.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        n as u32,
        scale,
        dh,
        kw,
        KEYS,
        STEP,
        dt,
    );
    Some(Tensor::from_primitive::<Cube>(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use burn::tensor::{DType, Distribution};

    fn reference(q: &Tensor<4>, k: &Tensor<4>, v: &Tensor<4>, scale: f32) -> Tensor<4> {
        let (q, k, v) = (q.clone().cast(DType::F32), k.clone().cast(DType::F32), v.clone().cast(DType::F32));
        burn::tensor::activation::softmax(q.matmul(k.swap_dims(2, 3)) * scale, 3).matmul(v)
    }

    /// Against Burn's attention in full precision, on the RoFormers' shapes
    /// and on sizes that don't fill a tile.
    #[test]
    fn matches_burns_attention() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        for shape in [[2, 8, 1876, 64], [3, 8, 62, 64], [1, 2, 7, 64], [1, 1, 33, 32], [2, 3, 65, 128]] {
            let r = |s: f64| Tensor::<4>::random(shape, Distribution::Normal(0.0, s), &d);
            let (q, k, v) = (r(2.0), r(2.0), r(1.0));
            let want = reference(&q, &k, &v, 0.125);
            let got = attention(&q, &k, &v, 0.125).expect("runs on the card");
            let e: f32 = (got - want.clone()).abs().max().into_scalar();
            let top: f32 = want.abs().max().into_scalar();
            assert!(e <= 2e-5 * top.max(1.0), "{shape:?}: {e}");
        }
        // Queries and keys wider than the values (polar positions).
        for n in [1724, 62, 5] {
            let r = |w: usize| Tensor::<4>::random([2, 8, n, w], Distribution::Normal(0.0, 1.0), &d);
            let (q, k, v) = (r(128), r(128), r(64));
            let e: f32 =
                (attention(&q, &k, &v, 0.125).expect("runs on the card") - reference(&q, &k, &v, 0.125)).abs().max().into_scalar();
            assert!(e < 2e-5, "n {n}: {e}");
        }
        // A transposed view is read correctly too.
        let r = |s: [usize; 4]| Tensor::<4>::random(s, Distribution::Normal(0.0, 1.0), &d);
        let q = r([2, 4, 64, 40]).swap_dims(2, 3);
        let (k, v) = (r([2, 4, 40, 64]), r([2, 4, 40, 64]));
        let e: f32 = (attention(&q, &k, &v, 0.5).unwrap() - reference(&q, &k, &v, 0.5)).abs().max().into_scalar();
        assert!(e < 1e-5, "{e}");
    }

    /// `cargo test --release -p af2-enhance flash -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn speed() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        let r = || Tensor::<4>::random([6, 8, 1876, 64], Distribution::Normal(0.0, 1.0), &d);
        let (q, k, v) = (r(), r(), r());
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
        go("matmul + fused softmax + matmul", &|| {
            let sc = q.clone().matmul(k.clone().swap_dims(2, 3));
            let p = crate::fused::scaled_softmax(&sc, 0.125).unwrap();
            let _ = p.matmul(v.clone());
        });
        go("flash", &|| {
            let _ = attention(&q, &k, &v, 0.125).unwrap();
        });
    }
}
