// SPDX-License-Identifier: MIT OR Apache-2.0
//! One 10 ms frame of DeepFilterNet3 on two channels: the STFT, the
//! features, the networks of [`crate::net`], the band gains and the deep
//! filter, back to samples. The steps follow `DfTract::process` of the
//! `deep-filter-rt` crate (MIT OR Apache-2.0), with its default settings
//! and the mask averaged over the channels; the networks are our own code.
//!
//! When both channels have carried the same sound since the start (a mono
//! voice on a stereo track), the networks run once for both: their
//! memories are equal, so the result is the same.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::dsp::{post_filter, Complex32, DFState};
use crate::net::{Chan, Model, DF_ORDER, NB_DF, NB_ERB};

pub const RATE: usize = 48_000;
pub const HOP: usize = 480;
const FFT: usize = 960;
const N_FREQS: usize = FFT / 2 + 1;
const CONV_LOOKAHEAD: usize = 2;
const LOOKAHEAD: usize = 2;
const MIN_DB: f32 = -10.0;
const MAX_DB_ERB: f32 = 30.0;
const MAX_DB_DF: f32 = 20.0;

fn norm_alpha() -> f32 {
    // As libDF works it out for a time constant of 1 s.
    let alpha = (-(HOP as f32 / RATE as f32) / 1.0).exp();
    let mut a = 1.0;
    let mut precision = 3;
    while a >= 1.0 {
        a = (alpha * 10i32.pow(precision) as f32).round() / 10i32.pow(precision) as f32;
        precision += 1;
    }
    a
}

#[derive(Clone)]
pub struct Denoiser {
    model: Arc<Model>,
    states: [DFState; 2],
    chans: [Chan; 2],
    /// Whether both channels have had the same sound since the start.
    twin: bool,
    roll_y: VecDeque<Vec<Complex32>>,
    roll_x: VecDeque<Vec<Complex32>>,
    spec: Vec<Complex32>,
    erb: [[f32; NB_ERB]; 2],
    cplx: [[f32; 2 * NB_DF]; 2],
    mask: [[f32; NB_ERB]; 2],
    coefs: [Vec<f32>; 2],
    alpha: f32,
    skip: usize,
    /// The gain the noise is held at, at most (None: no limit).
    atten_lim: Option<f32>,
    post_beta: f32,
}

impl Denoiser {
    pub fn new(model: Arc<Model>) -> Denoiser {
        let state = || {
            let mut s = DFState::new(RATE, FFT, HOP, NB_ERB, 2);
            s.init_norm_states(NB_DF);
            s
        };
        let frame = || vec![Complex32::default(); 2 * N_FREQS];
        Denoiser {
            model,
            states: [state(), state()],
            chans: [Chan::default(), Chan::default()],
            twin: true,
            roll_y: (0..DF_ORDER + CONV_LOOKAHEAD).map(|_| frame()).collect(),
            roll_x: (0..DF_ORDER.max(LOOKAHEAD)).map(|_| frame()).collect(),
            spec: frame(),
            erb: [[0.0; NB_ERB]; 2],
            cplx: [[0.0; 2 * NB_DF]; 2],
            mask: [[0.0; NB_ERB]; 2],
            coefs: [vec![0.0; NB_DF * DF_ORDER * 2], vec![0.0; NB_DF * DF_ORDER * 2]],
            alpha: norm_alpha(),
            skip: 0,
            atten_lim: None,
            post_beta: 0.0,
        }
    }

    /// Back to the start, without allocating.
    pub fn reset(&mut self) {
        for s in self.states.iter_mut() {
            s.reset();
        }
        for c in self.chans.iter_mut() {
            c.clear();
        }
        self.twin = true;
        for f in self.roll_y.iter_mut().chain(self.roll_x.iter_mut()) {
            f.fill(Complex32::default());
        }
        self.skip = 0;
    }

    /// The delay of the output against the input, in samples at 48 kHz.
    pub fn delay(&self) -> usize {
        FFT - HOP + LOOKAHEAD * HOP
    }

    /// Limits the reduction to `db` dB; 100 and above don't limit it.
    pub fn set_atten_lim(&mut self, db: f32) {
        let lim = db.abs();
        self.atten_lim = if lim >= 100.0 {
            None
        } else if lim < 0.01 {
            Some(1.0)
        } else {
            Some(10f32.powf(-lim / 20.0))
        };
    }

    /// The post filter's strength; 0 turns it off.
    pub fn set_post_filter(&mut self, beta: f32) {
        self.post_beta = beta.max(0.0);
    }

    fn attenuates(&self) -> bool {
        self.atten_lim != Some(1.0)
    }

    /// The frame of `roll_x` the output belongs to.
    fn noisy_index() -> usize {
        LOOKAHEAD.max(DF_ORDER) - LOOKAHEAD - 1
    }

    /// One frame: `noisy` and `out` are `[left, right]`, 480 samples each.
    /// Returns the local SNR estimate in dB.
    pub fn process(&mut self, noisy: [&[f32]; 2], out: [&mut [f32]; 2]) -> f32 {
        let [out_l, out_r] = out;
        let mut outs = [out_l, out_r];
        let (mut max_a, mut e) = (0f32, 0f32);
        for x in noisy[0].iter().chain(noisy[1]) {
            max_a = max_a.max(x.abs());
            e += x * x;
        }
        let _ = max_a;
        if e / ((2 * HOP) as f32) < 1e-7 {
            self.skip += 1;
        } else {
            self.skip = 0;
        }
        if self.skip > 5 && self.attenuates() {
            for o in outs.iter_mut() {
                o.fill(0.0);
            }
            return -15.0;
        }
        if self.twin && noisy[0] != noisy[1] {
            // From here on the channels differ: the right one takes the
            // memories the left one has kept for both.
            self.twin = false;
            let (l, r) = self.chans.split_at_mut(1);
            r[0].copy_from(&l[0]);
        }

        // The newest spectrum into the oldest slots of the rolling buffers.
        let mut y = self.roll_y.pop_front().unwrap();
        let mut x = self.roll_x.pop_front().unwrap();
        for (c, state) in self.states.iter_mut().enumerate() {
            state.analysis(noisy[c], &mut self.spec[c * N_FREQS..(c + 1) * N_FREQS]);
        }
        y.copy_from_slice(&self.spec);
        x.copy_from_slice(&self.spec);
        self.roll_y.push_back(y);
        self.roll_x.push_back(x);

        if !self.attenuates() {
            let n = &self.roll_x[Self::noisy_index()];
            for (c, o) in outs.iter_mut().enumerate() {
                self.states[c].synthesis_from(&n[c * N_FREQS..(c + 1) * N_FREQS], o);
            }
            return 35.0;
        }

        // The encoder.
        let nets = if self.twin { 1 } else { 2 };
        for c in 0..2 {
            let s = &self.spec[c * N_FREQS..(c + 1) * N_FREQS];
            self.states[c].feat_erb(s, self.alpha, &mut self.erb[c]);
            self.states[c].feat_cplx_t(&s[..NB_DF], self.alpha, &mut self.cplx[c]);
        }
        let mut lsnr = 0.0;
        for c in 0..nets {
            let l = self.model.encode(&mut self.chans[c], &self.erb[c], &self.cplx[c]);
            if c == 0 {
                lsnr = l;
            }
        }
        let (apply_gains, gain_zeros, apply_df) = if lsnr < MIN_DB {
            (false, true, false)
        } else if lsnr > MAX_DB_ERB {
            (false, false, false)
        } else if lsnr > MAX_DB_DF {
            (true, false, false)
        } else {
            (true, false, true)
        };

        // Stage 1: the band gains, averaged over the channels.
        let slot = DF_ORDER - 1;
        if apply_gains || gain_zeros {
            let mut gains = [0f32; NB_ERB];
            if apply_gains {
                for c in 0..nets {
                    self.model.erb_gains(&mut self.chans[c], &mut self.mask[c]);
                }
                if nets == 1 {
                    gains = self.mask[0];
                } else {
                    for (b, g) in gains.iter_mut().enumerate() {
                        *g = (self.mask[0][b] + self.mask[1][b]) * 0.5;
                    }
                }
            }
            let y = &mut self.roll_y[slot];
            for c in 0..2 {
                self.states[0].apply_mask(&mut y[c * N_FREQS..(c + 1) * N_FREQS], &gains);
            }
        }
        self.spec.copy_from_slice(&self.roll_y[slot]);

        // Stage 2: the deep filter on the lowest 96 bins.
        if apply_df {
            for c in 0..nets {
                self.model.df_coefs(&mut self.chans[c], &mut self.coefs[c]);
            }
            for c in 0..2 {
                let coefs = &self.coefs[c.min(nets - 1)];
                let o = &mut self.spec[c * N_FREQS..c * N_FREQS + NB_DF];
                o.fill(Complex32::default());
                for (t, frame) in self.roll_x.iter().enumerate() {
                    let s = &frame[c * N_FREQS..c * N_FREQS + NB_DF];
                    for f in 0..NB_DF {
                        let k = (f * DF_ORDER + t) * 2;
                        o[f] += s[f] * Complex32::new(coefs[k], coefs[k + 1]);
                    }
                }
            }
        }

        let noisy_spec = &self.roll_x[Self::noisy_index()];
        if apply_gains && self.post_beta > 0.0 {
            post_filter(noisy_spec, &mut self.spec, self.post_beta);
        }
        if let Some(lim) = self.atten_lim {
            for (e, n) in self.spec.iter_mut().zip(noisy_spec) {
                *e = *e * (1.0 - lim) + n * lim;
            }
        }
        for (c, o) in outs.iter_mut().enumerate() {
            self.states[c].synthesis_from(&self.spec[c * N_FREQS..(c + 1) * N_FREQS], o);
        }
        lsnr
    }
}
