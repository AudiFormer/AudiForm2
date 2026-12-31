// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! lucidrains' transformer (RMSNorm, rotary positions, gated attention,
//! GELU feed-forward) on the processor, a sequence per core: plain loops
//! and single-threaded matrix products on each sequence's own rows, with
//! the attention done a head at a time so its scores stay small. The same
//! arithmetic as the Burn version in `roformer.rs`, which the card runs.

use rayon::prelude::*;

use crate::polar::Positions;
use crate::roformer::{R, W};

/// Query rows per attention block: 64 rows of scores over a 2,000-frame
/// sequence are half a megabyte, which stays in a core's own cache.
const QUERY_BLOCK: usize = 64;

struct Layer {
    norm: Vec<f32>, // gamma · sqrt(dim)
    qkv: Vec<f32>,  // (dim, 3·h·dh)
    gates: Vec<f32>, // (dim, h)
    gates_b: Vec<f32>,
    out: Vec<f32>, // (h·dh, dim)
    out_b: Option<Vec<f32>>,
    ff_norm: Vec<f32>,
    up: Vec<f32>, // (dim, hidden)
    up_b: Vec<f32>,
    down: Vec<f32>, // (hidden, dim)
    down_b: Vec<f32>,
    hidden: usize,
    pos: Positions,
}

pub(crate) struct CpuTransformer {
    layers: Vec<Layer>,
    norm: Option<Vec<f32>>,
    dim: usize,
    heads: usize,
    dim_head: usize,
}

/// A linear layer's weight (out, in) as (in, out), and its bias.
fn lin(w: &W, name: &str) -> R<(Vec<f32>, Option<Vec<f32>>, usize)> {
    let a = w.arr(&format!("{name}.weight"))?;
    let (o, i) = (a.shape[0], a.len() / a.shape[0]);
    let mut t = vec![0f32; o * i];
    for r in 0..o {
        for c in 0..i {
            t[c * o + r] = a.data[r * i + c];
        }
    }
    let bn = format!("{name}.bias");
    let b = if w.has(&bn) { Some(w.arr(&bn)?.data.clone()) } else { None };
    Ok((t, b, o))
}

/// `c (m, n) = a (m, k) · b (k, n)` (+ `c` if `acc`), all row-major with
/// the given row strides, on this thread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mm(m: usize, n: usize, k: usize, a: &[f32], lda: usize, b: &[f32], ldb: usize, c: &mut [f32], ldc: usize, acc: bool) {
    mm_t(m, n, k, a, lda, b, ldb as isize, 1, c, ldc, acc, gemm::Parallelism::None)
}

/// As `mm`, on every core.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mm_par(m: usize, n: usize, k: usize, a: &[f32], lda: usize, b: &[f32], ldb: usize, c: &mut [f32], ldc: usize, acc: bool) {
    let threads = rayon::current_num_threads();
    mm_t(m, n, k, a, lda, b, ldb as isize, 1, c, ldc, acc, gemm::Parallelism::Rayon(threads))
}

/// As `mm` with `b`'s strides given: (row, column).
#[allow(clippy::too_many_arguments)]
pub(crate) fn mm_t(
    m: usize,
    n: usize,
    k: usize,
    a: &[f32],
    lda: usize,
    b: &[f32],
    b_rs: isize,
    b_cs: isize,
    c: &mut [f32],
    ldc: usize,
    acc: bool,
    par: gemm::Parallelism,
) {
    if m == 0 || n == 0 {
        return;
    }
    // SAFETY: the extents are within the slices: rows and columns as given.
    unsafe {
        gemm::gemm(
            m,
            n,
            k,
            c.as_mut_ptr(),
            1,
            ldc as isize,
            acc,
            a.as_ptr(),
            1,
            lda as isize,
            b.as_ptr(),
            b_cs,
            b_rs,
            if acc { 1.0 } else { 0.0 },
            1.0,
            false,
            false,
            false,
            par,
        );
    }
}

fn rms(x: &[f32], g: &[f32], out: &mut [f32]) {
    let n = x.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
    for ((o, v), g) in out.iter_mut().zip(x).zip(g) {
        *o = v / n * g;
    }
}

/// e^x for x <= 0 to within about one unit in the last place: Cephes'
/// `expf` (range reduction by ln 2 in two parts, a degree-6 polynomial,
/// the power of two put in the exponent bits). No branches, so a loop of
/// it runs a vector of lanes at a time; values below -87 give zero, as
/// the library's would underflow to.
#[inline(always)]
fn exp_neg(x: f32) -> f32 {
    const LOG2E: f32 = std::f32::consts::LOG2_E;
    const C1: f32 = 0.693_359_4;
    const C2: f32 = -2.121_944_4e-4;
    const ROUND: f32 = 12_582_912.0; // 1.5 · 2^23: adding it rounds to an integer
    let lo = x < -87.0;
    let x = x.max(-87.0);
    let n = (x * LOG2E + ROUND) - ROUND;
    let r = x - n * C1 - n * C2;
    let mut p = 1.987_569_1e-4f32;
    p = p * r + 1.398_199_9e-3;
    p = p * r + 8.333_452e-3;
    p = p * r + 4.166_579_6e-2;
    p = p * r + 1.666_666_5e-1;
    p = p * r + 5.000_000_1e-1;
    let e = p * r * r + r + 1.0;
    let two_n = f32::from_bits(((n as i32 + 127) as u32) << 23);
    if lo {
        0.0
    } else {
        e * two_n
    }
}

/// Softmax of `r · scale`, in place.
pub(crate) fn softmax_row(r: &mut [f32], scale: f32) {
    let mut mx = [f32::MIN; 8];
    let mut chunks = r.chunks_exact_mut(8);
    for c in &mut chunks {
        for (m, v) in mx.iter_mut().zip(c.iter_mut()) {
            *v *= scale;
            *m = m.max(*v);
        }
    }
    let mut top = mx.iter().copied().fold(f32::MIN, f32::max);
    for v in chunks.into_remainder() {
        *v *= scale;
        top = top.max(*v);
    }
    for v in r.iter_mut() {
        *v = exp_neg(*v - top);
    }
    let mut acc = [0f32; 8];
    let mut chunks = r.chunks_exact(8);
    for c in &mut chunks {
        for (a, v) in acc.iter_mut().zip(c) {
            *a += v;
        }
    }
    let sum = acc.iter().sum::<f32>() + chunks.remainder().iter().sum::<f32>();
    let inv = 1.0 / sum;
    for v in r.iter_mut() {
        *v *= inv;
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

impl CpuTransformer {
    pub fn load(w: &W, p: &str, heads: usize, dim_head: usize) -> R<CpuTransformer> {
        let n = w.count(&format!("{p}.layers"));
        let mut layers = Vec::with_capacity(n);
        let mut dim = 0;
        for i in 0..n {
            let lp = format!("{p}.layers.{i}");
            let g = w.arr(&format!("{lp}.0.norm.gamma"))?;
            dim = g.len();
            let s = (dim as f32).sqrt();
            let (qkv, _, _) = lin(w, &format!("{lp}.0.to_qkv"))?;
            let (gates, gb, _) = lin(w, &format!("{lp}.0.to_gates"))?;
            let (out, out_b, _) = lin(w, &format!("{lp}.0.to_out.0"))?;
            let fg = w.arr(&format!("{lp}.1.net.0.gamma"))?;
            let (up, ub, hidden) = lin(w, &format!("{lp}.1.net.1"))?;
            let (down, db, _) = lin(w, &format!("{lp}.1.net.4"))?;
            layers.push(Layer {
                norm: g.data.iter().map(|v| v * s).collect(),
                qkv,
                gates,
                gates_b: gb.unwrap_or_else(|| vec![0.0; heads]),
                out,
                out_b,
                ff_norm: fg.data.iter().map(|v| v * s).collect(),
                up,
                up_b: ub.unwrap_or_else(|| vec![0.0; hidden]),
                down,
                down_b: db.unwrap_or_else(|| vec![0.0; dim]),
                hidden,
                pos: Positions::load(w, &format!("{lp}.0"))?,
            });
        }
        let nk = format!("{p}.norm.gamma");
        let norm = if w.has(&nk) {
            let s = (dim as f32).sqrt();
            Some(w.arr(&nk)?.data.iter().map(|v| v * s).collect())
        } else {
            None
        };
        Ok(CpuTransformer { layers, norm, dim, heads, dim_head })
    }

    /// `x`: `b` sequences of `n` tokens of `dim`, in place.
    pub fn forward(&self, x: &mut [f32], n: usize) {
        let dim = self.dim;
        // Position tables per layer: rotary ones (n, dh) cos and sin, pairs
        // interleaved; polar ones as `polar::table` gives them, and nothing.
        let tables: Vec<(Vec<f32>, Vec<f32>)> = self
            .layers
            .iter()
            .map(|l| {
                let freqs = match &l.pos {
                    Positions::Rotary(f) => f,
                    Positions::Polar { inv, bias } => return (crate::polar::table(inv, bias, self.heads, n), Vec::new()),
                };
                let w = freqs.len() * 2;
                let mut c = vec![0f32; n * w];
                let mut s = vec![0f32; n * w];
                for p in 0..n {
                    for (j, &f) in freqs.iter().enumerate() {
                        let (sa, ca) = (p as f32 * f).sin_cos();
                        c[p * w + 2 * j] = ca;
                        c[p * w + 2 * j + 1] = ca;
                        s[p * w + 2 * j] = sa;
                        s[p * w + 2 * j + 1] = sa;
                    }
                }
                (c, s)
            })
            .collect();
        x.par_chunks_mut(n * dim).for_each(|seq| self.sequence(seq, n, &tables));
    }

    fn sequence(&self, x: &mut [f32], n: usize, tables: &[(Vec<f32>, Vec<f32>)]) {
        let (dim, h, dh) = (self.dim, self.heads, self.dim_head);
        let inner = h * dh;
        let scale = (dh as f32).powf(-0.5);
        let mut xn = vec![0f32; n * dim];
        let mut qkv = vec![0f32; n * 3 * inner];
        let mut gates = vec![0f32; n * h];
        let mut o = vec![0f32; n * inner];
        let mut scores = vec![0f32; QUERY_BLOCK.min(n) * n];
        for (l, (cos, sin)) in self.layers.iter().zip(tables) {
            let (rot, polar) = match &l.pos {
                Positions::Rotary(f) => (f.len() * 2, false),
                Positions::Polar { .. } => (0, true),
            };
            for t in 0..n {
                rms(&x[t * dim..(t + 1) * dim], &l.norm, &mut xn[t * dim..(t + 1) * dim]);
            }
            mm(n, 3 * inner, dim, &xn, dim, &l.qkv, 3 * inner, &mut qkv, 3 * inner, false);
            mm(n, h, dim, &xn, dim, &l.gates, h, &mut gates, h, false);
            // Rotary positions on q and k (the first `rot` of each head).
            for t in 0..n {
                let row = &mut qkv[t * 3 * inner..(t + 1) * 3 * inner];
                for part in 0..2 {
                    for hh in 0..h {
                        let v = &mut row[part * inner + hh * dh..part * inner + hh * dh + rot];
                        for j in (0..rot).step_by(2) {
                            let (a, b) = (v[j], v[j + 1]);
                            let (c, s) = (cos[t * rot + j], sin[t * rot + j]);
                            v[j] = a * c - b * s;
                            v[j + 1] = b * c + a * s;
                        }
                    }
                }
            }
            for hh in 0..h {
                // Where the head's queries and keys are: in place, or, with
                // polar positions, written out twice as wide.
                let turned = polar.then(|| {
                    let part = |first: usize, row: usize| {
                        let mut out = vec![0f32; n * 2 * dh];
                        for (t, o) in out.chunks_mut(2 * dh).enumerate() {
                            let from = t * 3 * inner + first + hh * dh;
                            crate::polar::turn(&qkv[from..from + dh], &cos[(row * n + t) * 2 * dh..], o);
                        }
                        out
                    };
                    (part(0, 0), part(inner, hh + 1))
                });
                let (qs, k, wide, stride) = match &turned {
                    Some((q, k)) => (&q[..], &k[..], 2 * dh, 2 * dh),
                    None => (&qkv[hh * dh..], &qkv[inner + hh * dh..], dh, 3 * inner),
                };
                let v = &qkv[2 * inner + hh * dh..];
                // A block of query rows at a time, so the scores stay in
                // the core's cache however long the sequence.
                for q0 in (0..n).step_by(QUERY_BLOCK) {
                    let rows = QUERY_BLOCK.min(n - q0);
                    let q = &qs[q0 * stride..];
                    let sc = &mut scores[..rows * n];
                    // scores = q kᵀ
                    mm_t(rows, n, wide, q, stride, k, 1, stride as isize, sc, n, false, gemm::Parallelism::None);
                    for r in sc.chunks_mut(n) {
                        softmax_row(r, scale);
                    }
                    mm(rows, dh, n, sc, n, v, 3 * inner, &mut o[q0 * inner + hh * dh..], inner, false);
                }
                for t in 0..n {
                    let g = sigmoid(gates[t * h + hh] + l.gates_b[hh]);
                    for e in &mut o[t * inner + hh * dh..t * inner + (hh + 1) * dh] {
                        *e *= g;
                    }
                }
            }
            // x += o · out (+ bias)
            mm(n, dim, inner, &o, inner, &l.out, dim, x, dim, true);
            if let Some(b) = &l.out_b {
                for r in x.chunks_mut(dim) {
                    for (e, b) in r.iter_mut().zip(b) {
                        *e += b;
                    }
                }
            }
            // Feed-forward.
            for t in 0..n {
                rms(&x[t * dim..(t + 1) * dim], &l.ff_norm, &mut xn[t * dim..(t + 1) * dim]);
            }
            let mut hid = vec![0f32; n * l.hidden];
            mm(n, l.hidden, dim, &xn, dim, &l.up, l.hidden, &mut hid, l.hidden, false);
            for r in hid.chunks_mut(l.hidden) {
                for (e, b) in r.iter_mut().zip(&l.up_b) {
                    *e = crate::mdx23c::gelu(*e + b);
                }
            }
            mm(n, dim, l.hidden, &hid, l.hidden, &l.down, dim, x, dim, true);
            for r in x.chunks_mut(dim) {
                for (e, b) in r.iter_mut().zip(&l.down_b) {
                    *e += b;
                }
            }
        }
        if let Some(g) = &self.norm {
            let mut tmp = vec![0f32; dim];
            for r in x.chunks_mut(dim) {
                rms(r, g, &mut tmp);
                r.copy_from_slice(&tmp);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn exp_neg_matches_the_library() {
        let mut worst = 0f64;
        let mut x = -90.0f32;
        while x <= 0.0 {
            let (a, b) = (super::exp_neg(x) as f64, (x as f64).exp());
            if b > 1e-37 {
                worst = worst.max(((a - b) / b).abs());
            }
            x += 1e-4;
        }
        assert!(worst < 3e-7, "relative error {worst:e}");
        assert_eq!(super::exp_neg(-100.0), 0.0);
        assert_eq!(super::exp_neg(0.0), 1.0);
    }

}
