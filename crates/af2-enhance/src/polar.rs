// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Which positions a transformer's attention uses, and the polar kind
//! (PoPE, arXiv 2509.10534): each number of a query or key becomes a
//! magnitude (its softplus) at an angle that grows with the position, so
//! queries and keys come out twice as wide as the values. The keys'
//! angles also have a learned offset per head, held to [-2π, 0].

use burn::tensor::Tensor;
use burn_backend::cubecl::dtype_to_storage_type;
use burn_cubecl::Cube;

use crate::roformer::{R, W};

/// An attention layer's positions.
pub(crate) enum Positions {
    /// Rotary: the frequencies.
    Rotary(Vec<f32>),
    /// Polar: a frequency per number of a head, and the keys' offsets
    /// (heads · dh).
    Polar { inv: Vec<f32>, bias: Vec<f32> },
}

impl Positions {
    /// Those of the attention layer `p` in the file.
    pub fn load(w: &W, p: &str) -> R<Positions> {
        let polar = format!("{p}.pope_embed.inv_freqs");
        if w.has(&polar) {
            return Ok(Positions::Polar {
                inv: w.arr(&polar)?.data.clone(),
                bias: w.arr(&format!("{p}.pope_embed.bias"))?.data.clone(),
            });
        }
        Ok(Positions::Rotary(w.arr(&format!("{p}.rotary_embed.freqs"))?.data.clone()))
    }
}

/// Cosine and sine side by side for `n` positions: (heads + 1, n, 2 · dh),
/// first the queries', then the keys' of each head.
pub(crate) fn table(inv: &[f32], bias: &[f32], heads: usize, n: usize) -> Vec<f32> {
    use rayon::prelude::*;
    let dh = inv.len();
    let mut t = vec![0f32; (heads + 1) * n * 2 * dh];
    t.par_chunks_mut(2 * dh).enumerate().for_each(|(i, row)| {
        let (r, p) = (i / n, i % n);
        for d in 0..dh {
            let off = if r == 0 { 0.0 } else { bias[(r - 1) * dh + d].clamp(-std::f32::consts::TAU, 0.0) };
            let (s, c) = (p as f32 * inv[d] + off).sin_cos();
            row[2 * d] = c;
            row[2 * d + 1] = s;
        }
    });
    t
}

/// `ln(1 + eˣ)`.
fn softplus(x: f32) -> f32 {
    x.max(0.0) + (-x.abs()).exp().ln_1p()
}

/// One head's row `x` (dh) to `out` (2 · dh) with its row of the table.
pub(crate) fn turn(x: &[f32], cs: &[f32], out: &mut [f32]) {
    for (d, &v) in x.iter().enumerate() {
        let m = softplus(v);
        out[2 * d] = m * cs[2 * d];
        out[2 * d + 1] = m * cs[2 * d + 1];
    }
}

/// The queries and keys of `x` (batch, n, 3 · heads · dh), each (batch,
/// heads, n, 2 · dh), worked out on the processor.
pub(crate) fn split_plain(x: &[f32], table: &[f32], b: usize, n: usize, heads: usize, dh: usize) -> (Vec<f32>, Vec<f32>) {
    let part = |first: usize, keys: bool| {
        let mut out = vec![0f32; b * heads * n * 2 * dh];
        for (i, o) in out.chunks_mut(2 * dh).enumerate() {
            let (p, h, s) = (i % n, i / n % heads, i / (n * heads));
            let from = (s * n + p) * 3 * heads * dh + first + h * dh;
            let row = if keys { h + 1 } else { 0 };
            turn(&x[from..from + dh], &table[(row * n + p) * 2 * dh..], o);
        }
        out
    };
    (part(0, false), part(heads * dh, true))
}

mod k {
    use cubecl::prelude::*;

    /// One group per (position, head, sequence), one thread per number.
    #[cube(launch)]
    pub fn polar_kernel<F: Float>(
        x: &Tensor<F>,
        table: &Tensor<F>,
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
        let d = UNIT_POS_X;
        let part = heads * dh;
        let from = ((b * n + p) * 3 * part + h * dh + d) as usize;
        let row = (b * heads + h) * n + p;
        let to = ((row * dh + d) * 2) as usize;
        let at = ((p * dh + d) * 2) as usize;
        let kat = ((((h + 1) * n + p) * dh + d) * 2) as usize;
        let part = part as usize;
        let one = F::new(1.0_f32);
        let zero = F::new(0.0_f32);
        let a = x[from];
        let m = F::max(a, zero) + F::ln(one + F::exp(-F::abs(a)));
        q[to] = m * table[at];
        q[to + 1] = m * table[at + 1];
        let a = x[from + part];
        let m = F::max(a, zero) + F::ln(one + F::exp(-F::abs(a)));
        k[to] = m * table[kat];
        k[to + 1] = m * table[kat + 1];
        v[(row * dh + d) as usize] = x[from + 2 * part];
    }
}

/// Queries, keys (batch, heads, n, 2 · dh) and values (batch, heads, n, dh)
/// from `x` (batch, n, 3 · heads · dh) in one kernel. `None` when it can't
/// run here.
pub(crate) fn split(x: &Tensor<3>, table: &Tensor<3>, heads: usize, dh: usize) -> Option<[Tensor<4>; 3]> {
    use cubecl::prelude::{CubeCount, CubeDim};
    let [b, n, w] = x.dims();
    let fits = |v: usize| v > 0 && v <= 65535;
    if w != 3 * heads * dh || table.dims() != [heads + 1, n, 2 * dh] || !matches!(dh, 32 | 64 | 128) {
        return None;
    }
    if !(fits(b) && fits(n) && fits(heads)) || (b * n * w) > u32::MAX as usize {
        return None;
    }
    let xp = burn_cubecl::kernel::into_contiguous(x.clone().try_into_primitive::<Cube>().ok()?);
    let tp = burn_cubecl::kernel::into_contiguous(table.clone().try_into_primitive::<Cube>().ok()?);
    if xp.dtype != tp.dtype {
        return None;
    }
    let client = xp.client.clone();
    let dt = dtype_to_storage_type(xp.dtype);
    let out = |wide: usize| {
        let shape = burn::tensor::Shape::from([b, heads, n, wide]);
        burn_cubecl::ops::numeric::empty_device_dtype(xp.client.clone(), xp.device.clone(), shape, xp.dtype)
    };
    let (q, k, v) = (out(2 * dh), out(2 * dh), out(dh));
    k::polar_kernel::launch(
        &client,
        CubeCount::Static(n as u32, heads as u32, b as u32),
        CubeDim::new_1d(dh as u32),
        xp.clone().into_tensor_arg(),
        tp.into_tensor_arg(),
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
    use burn::tensor::{Distribution, TensorData};

    #[test]
    fn the_card_turns_as_the_processor_does() {
        if !crate::gpu::available() {
            return;
        }
        let d = crate::gpu::device();
        for (b, n, h, dh) in [(3, 1151, 8, 64), (70, 62, 8, 64), (1, 1, 2, 32), (2, 7, 3, 128)] {
            let x = Tensor::<3>::random([b, n, 3 * h * dh], Distribution::Normal(0.0, 3.0), &d);
            let inv: Vec<f32> = (0..dh).map(|j| 10_000f32.powf(-(j as f32) / dh as f32)).collect();
            let bias: Vec<f32> = (0..h * dh).map(|i| 0.5 - i as f32 * 0.013).collect();
            let t = table(&inv, &bias, h, n);
            let tt = Tensor::<3>::from_data(TensorData::new(t.clone(), [h + 1, n, 2 * dh]), &d);
            let [q, k, v] = split(&x, &tt, h, dh).expect("runs on the card");
            let read = |t: Tensor<4>| t.into_data().try_to_vec::<f32>().unwrap();
            let xs = x.into_data().try_to_vec::<f32>().unwrap();
            let (wq, wk) = split_plain(&xs, &t, b, n, h, dh);
            for (got, want) in [(read(q), wq), (read(k), wk)] {
                for (a, w) in got.iter().zip(&want) {
                    assert!((a - w).abs() < 3e-6 * w.abs().max(1.0), "{b} {n} {h} {dh}: {a} {w}");
                }
            }
            for (i, a) in read(v).iter().enumerate() {
                let (e, p, hd, s) = (i % dh, i / dh % n, i / (dh * n) % h, i / (dh * n * h));
                assert_eq!(*a, xs[(s * n + p) * 3 * h * dh + (2 * h + hd) * dh + e]);
            }
        }
    }
}
