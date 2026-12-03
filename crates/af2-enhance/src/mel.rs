// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Mel spectrograms as AudioSR's models expect them: librosa's mel
//! filterbank (Slaney's mel scale, each filter scaled to equal area) over
//! a magnitude spectrogram, then the log, clamped at 1e-5.

/// The Slaney mel scale (linear below 1 kHz, logarithmic above).
fn hz_to_mel(f: f64) -> f64 {
    let (f_sp, min_log_hz) = (200.0 / 3.0, 1000.0);
    let min_log_mel = min_log_hz / f_sp;
    let logstep = (6.4f64).ln() / 27.0;
    if f >= min_log_hz {
        min_log_mel + (f / min_log_hz).ln() / logstep
    } else {
        f / f_sp
    }
}

fn mel_to_hz(m: f64) -> f64 {
    let (f_sp, min_log_hz) = (200.0 / 3.0, 1000.0);
    let min_log_mel = min_log_hz / f_sp;
    let logstep = (6.4f64).ln() / 27.0;
    if m >= min_log_mel {
        min_log_hz * (logstep * (m - min_log_mel)).exp()
    } else {
        f_sp * m
    }
}

/// librosa's `filters.mel(sr, n_fft, n_mels, fmin, fmax)` (htk off, Slaney
/// area norm): `n_mels` rows of `n_fft / 2 + 1`.
pub fn filterbank(sr: f64, n_fft: usize, n_mels: usize, fmin: f64, fmax: f64) -> Vec<Vec<f32>> {
    let bins = n_fft / 2 + 1;
    let fft_f: Vec<f64> = (0..bins).map(|k| k as f64 * sr / n_fft as f64).collect();
    let (lo, hi) = (hz_to_mel(fmin), hz_to_mel(fmax));
    let pts: Vec<f64> = (0..n_mels + 2)
        .map(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (n_mels + 1) as f64))
        .collect();
    (0..n_mels)
        .map(|m| {
            let (a, c, b) = (pts[m], pts[m + 1], pts[m + 2]);
            let enorm = 2.0 / (b - a);
            fft_f
                .iter()
                .map(|&f| {
                    let lower = (f - a) / (c - a);
                    let upper = (b - f) / (b - c);
                    (lower.min(upper).max(0.0) * enorm) as f32
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn matches_librosa() {
        let Some(dir) = std::env::var_os("AF2_ENHANCE_REF") else { return };
        let f = candle_core::safetensors::load(
            std::path::Path::new(&dir).join("mel_fixture.safetensors"),
            &candle_core::Device::Cpu,
        )
        .unwrap();
        let r: Vec<Vec<f32>> = f["mel"].to_vec2().unwrap();
        let m = super::filterbank(48_000.0, 2048, 256, 20.0, 24_000.0);
        let mut worst = 0.0f32;
        for (a, b) in m.iter().zip(&r) {
            for (x, y) in a.iter().zip(b) {
                worst = worst.max((x - y).abs());
            }
        }
        eprintln!("mel filterbank worst difference {worst}");
        assert!(worst < 1e-6);
    }
}
