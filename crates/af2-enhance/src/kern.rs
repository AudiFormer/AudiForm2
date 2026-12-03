// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The few building blocks the models need, on plain row-major buffers,
//! spread over every core: matrix products (through `gemm`), norms,
//! activations and a depthwise convolution along time.

use rayon::prelude::*;

/// `x` (rows x k) times the transpose of `w` (n x k, as PyTorch stores a
/// layer's weight), plus `bias`: rows x n.
pub fn linear(x: &[f32], rows: usize, k: usize, w: &[f32], n: usize, bias: Option<&[f32]>) -> Vec<f32> {
    assert_eq!(x.len(), rows * k);
    assert_eq!(w.len(), n * k);
    let mut out = vec![0.0f32; rows * n];
    if rows == 0 {
        return out;
    }
    // SAFETY: every pointer covers the matrix its strides describe: out is
    // rows x n (row stride n), x rows x k (row stride k), and w read as the
    // k x n matrix w^T (element (r, c) at w[c * k + r]).
    unsafe {
        gemm::gemm(
            rows,
            n,
            k,
            out.as_mut_ptr(),
            1,
            n as isize,
            false,
            x.as_ptr(),
            1,
            k as isize,
            w.as_ptr(),
            k as isize,
            1,
            0.0,
            1.0,
            false,
            false,
            false,
            gemm::Parallelism::Rayon(rayon::current_num_threads()),
        );
    }
    if let Some(b) = bias {
        out.par_chunks_mut(n).for_each(|r| r.iter_mut().zip(b).for_each(|(o, b)| *o += b));
    }
    out
}

/// Root-mean-square norm of each `c`-long row, scaled by `w`.
pub fn rms_norm(x: &mut [f32], c: usize, w: &[f32], eps: f32) {
    x.par_chunks_mut(c).for_each(|r| {
        let ms = r.iter().map(|v| v * v).sum::<f32>() / c as f32;
        let s = 1.0 / (ms + eps).sqrt();
        r.iter_mut().zip(w).for_each(|(v, w)| *v *= s * w);
    });
}

pub fn silu(v: f32) -> f32 {
    v / (1.0 + (-v).exp())
}

pub fn silu_all(x: &mut [f32]) {
    x.par_chunks_mut(4096).for_each(|c| c.iter_mut().for_each(|v| *v = silu(*v)));
}

/// `a += b`, element by element.
pub fn add(a: &mut [f32], b: &[f32]) {
    a.par_chunks_mut(4096)
        .zip(b.par_chunks(4096))
        .for_each(|(a, b)| a.iter_mut().zip(b).for_each(|(a, b)| *a += b));
}

/// Depthwise convolution along time, `x` laid out (items, T, C), kernel
/// `w` (C x taps, centred, zero beyond the ends) plus `bias` (C).
pub fn depthwise_time(x: &[f32], items: usize, t: usize, c: usize, w: &[f32], taps: usize, bias: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0f32; x.len()];
    let half = (taps / 2) as isize;
    out.par_chunks_mut(t * c).enumerate().for_each(|(i, o)| {
        let src = &x[i * t * c..(i + 1) * t * c];
        for f in 0..t {
            let row = &mut o[f * c..(f + 1) * c];
            row.copy_from_slice(bias);
            for k in 0..taps {
                let at = f as isize + k as isize - half;
                if at < 0 || at >= t as isize {
                    continue;
                }
                let s = &src[at as usize * c..(at as usize + 1) * c];
                for ch in 0..c {
                    row[ch] += w[ch * taps + k] * s[ch];
                }
            }
        }
    });
    let _ = items;
    out
}

/// (a, b, c) laid out to (b, a, c).
pub fn swap01(x: &[f32], a: usize, b: usize, c: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; x.len()];
    out.par_chunks_mut(a * c).enumerate().for_each(|(j, o)| {
        for i in 0..a {
            o[i * c..(i + 1) * c].copy_from_slice(&x[(i * b + j) * c..(i * b + j + 1) * c]);
        }
    });
    out
}
