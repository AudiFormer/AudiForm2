// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! An iterative radix-2 complex FFT and a spectrogram helper.

use std::f64::consts::PI;

use rustfft::num_complex::Complex;

/// In-place FFT of `re` + i`im` (length a power of two).
/// `inverse` runs the inverse transform, scaled by 1/n.
pub fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    assert!(n.is_power_of_two() && im.len() == n);
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2;
    while len <= n {
        let ang = sign * 2.0 * PI / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let a = start + k;
                let b = a + len / 2;
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let ncr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = ncr;
            }
        }
        len <<= 1;
    }
    if inverse {
        let s = 1.0 / n as f64;
        re.iter_mut().for_each(|x| *x *= s);
        im.iter_mut().for_each(|x| *x *= s);
    }
}

pub fn hann(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos())
        .collect()
}

/// Magnitudes in dBFS for `columns` evenly spaced frames between
/// `start` and `end` of `data`. Each column has `size / 2` bins, low first.
///
/// The columns are independent, so a wide picture is shared out over the
/// machine's cores (the result is the same however it is split).
pub fn spectrogram(
    data: &[f32],
    start: usize,
    end: usize,
    columns: usize,
    size: usize,
) -> Vec<Vec<f32>> {
    let size = size.next_power_of_two().max(64);
    let win = hann(size);
    let norm = 2.0 / win.iter().sum::<f64>();
    let span = end.saturating_sub(start).max(1) as f64;
    let columns = columns.max(1);
    let plan = rustfft::FftPlanner::<f64>::new().plan_fft_forward(size);
    let mut out: Vec<Vec<f32>> = vec![Vec::new(); columns];
    let fill = |first_col: usize, cols: &mut [Vec<f32>]| {
        let mut buf = vec![Complex::new(0.0, 0.0); size];
        let mut scratch = vec![Complex::new(0.0, 0.0); plan.get_inplace_scratch_len()];
        for (j, col) in cols.iter_mut().enumerate() {
            let c = first_col + j;
            let centre = start as f64 + span * (c as f64 + 0.5) / columns as f64;
            let first = centre as i64 - size as i64 / 2;
            // Past the sound's ends there is only silence (a long view over
            // a file still being recorded into).
            if first >= data.len() as i64 || first + size as i64 <= 0 {
                *col = vec![-200.0; size / 2];
                continue;
            }
            for (k, z) in buf.iter_mut().enumerate() {
                let idx = first + k as i64;
                let s = if idx >= 0 && (idx as usize) < data.len() {
                    data[idx as usize] as f64
                } else {
                    0.0
                };
                *z = Complex::new(s * win[k], 0.0);
            }
            plan.process_with_scratch(&mut buf, &mut scratch);
            *col = buf[..size / 2]
                .iter()
                .map(|z| {
                    let m = (z.re * z.re + z.im * z.im).sqrt() * norm;
                    (20.0 * m.max(1e-10).log10()) as f32
                })
                .collect();
        }
    };
    // Below a few hundred transforms a thread costs more than it saves.
    let work = columns * size;
    let threads = if work < 1 << 18 {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .clamp(1, 8)
            .min(columns)
    };
    if threads <= 1 {
        fill(0, &mut out);
    } else {
        let per = columns.div_ceil(threads);
        std::thread::scope(|s| {
            for (i, chunk) in out.chunks_mut(per).enumerate() {
                let fill = &fill;
                s.spawn(move || fill(i * per, chunk));
            }
        });
    }
    out
}

/// The spectrogram as it was made before (the radix-2 transform above, one
/// column at a time), to check the faster one against.
#[cfg(test)]
fn spectrogram_reference(
    data: &[f32],
    start: usize,
    end: usize,
    columns: usize,
    size: usize,
) -> Vec<Vec<f32>> {
    let size = size.next_power_of_two().max(64);
    let win = hann(size);
    let norm = 2.0 / win.iter().sum::<f64>();
    let span = end.saturating_sub(start).max(1) as f64;
    let mut re = vec![0.0; size];
    let mut im = vec![0.0; size];
    (0..columns.max(1))
        .map(|c| {
            let centre = start as f64 + span * (c as f64 + 0.5) / columns.max(1) as f64;
            let first = centre as i64 - size as i64 / 2;
            for k in 0..size {
                let idx = first + k as i64;
                let s = if idx >= 0 && (idx as usize) < data.len() {
                    data[idx as usize] as f64
                } else {
                    0.0
                };
                re[k] = s * win[k];
                im[k] = 0.0;
            }
            fft(&mut re, &mut im, false);
            (0..size / 2)
                .map(|b| {
                    let m = (re[b] * re[b] + im[b] * im[b]).sqrt() * norm;
                    (20.0 * m.max(1e-10).log10()) as f32
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_peak_bin() {
        let n = 256;
        let mut re: Vec<f64> = (0..n)
            .map(|i| (2.0 * PI * 8.0 * i as f64 / n as f64).sin())
            .collect();
        let orig = re.clone();
        let mut im = vec![0.0; n];
        fft(&mut re, &mut im, false);
        let mags: Vec<f64> = (0..n / 2).map(|b| re[b].hypot(im[b])).collect();
        let peak = mags
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap()
            .0;
        assert_eq!(peak, 8);
        fft(&mut re, &mut im, true);
        for (a, b) in re.iter().zip(&orig) {
            assert!((a - b).abs() < 1e-9);
        }
    }

    #[test]
    fn spectrogram_finds_a_tone() {
        let rate = 48_000.0;
        let data: Vec<f32> = (0..48_000)
            .map(|i| (2.0 * std::f32::consts::PI * 3000.0 * i as f32 / rate).sin())
            .collect();
        let cols = spectrogram(&data, 0, data.len(), 4, 1024);
        let col = &cols[2];
        let peak = col
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        let freq = peak.0 as f64 * rate as f64 / 1024.0;
        assert!((freq - 3000.0).abs() < 50.0);
        assert!(
            peak.1.abs() < 1.5,
            "full-scale sine reads about 0 dBFS, got {}",
            peak.1
        );
    }

    /// The shared-out rustfft spectrogram matches the one-column-at-a-time
    /// radix-2 one it replaced, to far below a colour step (a step of the
    /// display's colour scale is 100/255 dB).
    #[test]
    fn spectrogram_matches_reference() {
        let mut x = 12345u32;
        let data: Vec<f32> = (0..200_000)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let n = x as f32 / u32::MAX as f32 - 0.5;
                0.3 * (i as f32 * 0.0371).sin() + 0.2 * n
            })
            .collect();
        for (start, end, cols, size) in [
            (0, 200_000, 7, 1024),
            (1_000, 150_000, 300, 2048),
            (0, 200_000, 1200, 512),
        ] {
            let a = spectrogram(&data, start, end, cols, size);
            let b = spectrogram_reference(&data, start, end, cols, size);
            assert_eq!(a.len(), b.len());
            let mut worst = 0.0f32;
            for (ca, cb) in a.iter().zip(&b) {
                assert_eq!(ca.len(), cb.len());
                for (x, y) in ca.iter().zip(cb) {
                    // Near the -200 dB floor rounding dominates; the
                    // display clips at -110 dB anyway.
                    if *y > -140.0 {
                        worst = worst.max((x - y).abs());
                    }
                }
            }
            assert!(worst < 1e-3, "{cols} columns: off by {worst} dB");
        }
    }
}
