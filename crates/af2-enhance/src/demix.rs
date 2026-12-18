// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The chunked inference the separation models were trained to be run
//! with (Music Source Separation Training's `demix`): the recording,
//! mirrored at both ends by a chunk less a step, is worked in chunks a
//! step apart; each chunk's result is weighted by a window with linear
//! fades (a tenth of a chunk) and the overlaps averaged.

pub type Stems = Vec<[Vec<f32>; 2]>;

/// `x` with `p` samples mirrored onto each end (not repeating the edge).
fn reflect_pad(x: &[f32], p: usize) -> Vec<f32> {
    let mut v = Vec::with_capacity(x.len() + 2 * p);
    v.extend((1..=p).rev().map(|i| x[i]));
    v.extend_from_slice(x);
    let last = x.len() - 1;
    v.extend((1..=p).map(|i| x[last - i]));
    v
}

/// `x` mirrored on its right end out to `n` samples.
fn reflect_right(x: &[f32], n: usize) -> Vec<f32> {
    let mut v = x.to_vec();
    let last = x.len() - 1;
    for i in 1..=n - x.len() {
        v.push(x[last - i]);
    }
    v
}

/// Runs `model` (a chunk's left and right, `chunk` long, to `stems`
/// stems) over the whole of `l` and `r`. `progress` hears 0..1 and
/// answers false to stop.
pub fn demix(
    l: &[f32],
    r: &[f32],
    chunk: usize,
    overlap: usize,
    stems: usize,
    model: &(dyn Fn(&[f32], &[f32]) -> Result<Stems, String> + Sync),
    progress: &dyn Fn(f32) -> bool,
) -> Result<Stems, String> {
    demix_with(l, r, chunk, overlap, stems, 1, model, progress)
}

/// As [`demix`], running `side_by_side` chunks at once (for a small model
/// on the processor, whose chunks are better spread over the cores than
/// its own steps are).
#[allow(clippy::too_many_arguments)]
pub fn demix_with(
    l: &[f32],
    r: &[f32],
    chunk: usize,
    overlap: usize,
    stems: usize,
    side_by_side: usize,
    model: &(dyn Fn(&[f32], &[f32]) -> Result<Stems, String> + Sync),
    progress: &dyn Fn(f32) -> bool,
) -> Result<Stems, String> {
    use rayon::prelude::*;
    let len = l.len();
    if len == 0 {
        return Ok(vec![[Vec::new(), Vec::new()]; stems]);
    }
    let step = (chunk / overlap.max(1)).max(1);
    let border = chunk - step;
    let fade = (chunk / 10).max(2);
    let padded = border > 0 && len > 2 * border;
    let mix: [Vec<f32>; 2] = if padded {
        [reflect_pad(l, border), reflect_pad(r, border)]
    } else {
        [l.to_vec(), r.to_vec()]
    };
    let n = mix[0].len();
    let mut result = vec![[vec![0.0f32; n], vec![0.0f32; n]]; stems];
    let mut counter = vec![0.0f32; n];
    let mut window = vec![1.0f32; chunk];
    for i in 0..fade {
        let v = i as f32 / (fade - 1) as f32;
        window[i] = v;
        window[chunk - fade + i] = 1.0 - v;
    }
    let starts: Vec<usize> = (0..n).step_by(step).collect();
    let chunks = starts.len().max(1);
    let take = |x: &[f32], i: usize| -> Vec<f32> {
        let seg = chunk.min(n - i);
        let part = &x[i..i + seg];
        if seg == chunk {
            part.to_vec()
        } else if seg > chunk / 2 + 1 {
            reflect_right(part, chunk)
        } else {
            let mut p = part.to_vec();
            p.resize(chunk, 0.0);
            p
        }
    };
    let mut k = 0;
    for batch in starts.chunks(side_by_side.max(1)) {
        let outs: Vec<Result<Stems, String>> = if batch.len() == 1 {
            vec![model(&take(&mix[0], batch[0]), &take(&mix[1], batch[0]))]
        } else {
            batch.par_iter().map(|&i| model(&take(&mix[0], i), &take(&mix[1], i))).collect()
        };
        for (&i, out) in batch.iter().zip(outs) {
            let out = out?;
            let seg = chunk.min(n - i);
            let first = i == 0;
            let last = i + step >= n;
            for j in 0..seg {
                let mut w = window[j];
                if (first && j < fade) || (last && j >= chunk - fade) {
                    w = 1.0;
                }
                counter[i + j] += w;
                for (st, s) in out.iter().enumerate().take(stems) {
                    result[st][0][i + j] += s[0].get(j).copied().unwrap_or(0.0) * w;
                    result[st][1][i + j] += s[1].get(j).copied().unwrap_or(0.0) * w;
                }
            }
            k += 1;
        }
        if !progress(k as f32 / chunks as f32) {
            return Err("Cancelled".into());
        }
    }
    for st in &mut result {
        for side in st.iter_mut() {
            for (v, c) in side.iter_mut().zip(&counter) {
                *v = if *c > 0.0 { *v / c } else { 0.0 };
                if !v.is_finite() {
                    *v = 0.0;
                }
            }
            if padded {
                side.drain(..border);
            }
            side.truncate(len);
        }
    }
    Ok(result)
}
