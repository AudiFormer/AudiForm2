// SPDX-License-Identifier: MIT OR Apache-2.0
//! **Voice Denoise**, an optional native plug-in for AudiForm 2:
//! DeepFilterNet3, a small neural network trained on speech, takes the
//! noise out from under a voice as it plays (fans, hum, traffic, a busy
//! room), even noise that changes. The networks run in our own code
//! ([`net`]), with no inference library; the weights (8.5 MB, MIT OR
//! Apache-2.0) are built in. The signal processing around them
//! ([`dsp`], [`denoise`]) follows the `deep-filter-rt` crate.
//!
//! The model works on 48 kHz audio in 10 ms frames. At any other rate the
//! sound is converted to 48 kHz on the way in and back on the way out.
//! Both channels go through together and get the same gains, so a stereo
//! voice keeps its image. The whole delay (the model's 30 ms look-ahead,
//! a frame of buffering and the conversion) is reported as latency.
//!
//! The model was trained on speech: it smears sung held notes and
//! vibrato. It is made for talking.

pub mod denoise;
pub mod dsp;
pub mod net;

use std::sync::{Arc, OnceLock};

use af2_plugin::{Context, EventKind, Info, Layout, Param, Plugin};
use denoise::Denoiser;

const REDUCTION: u32 = 0;
const EXTRA: u32 = 1;
const OUTPUT: u32 = 2;

/// The model's own rate and frame.
const RATE: u32 = denoise::RATE as u32;
const HOP: usize = denoise::HOP;

/// DeepFilterNet3's weights (see `tools/convert_dfn3.py`).
static WEIGHTS: &[u8] = include_bytes!("../model/dfn3.bin");

/// The model, read once and shared by every instance.
pub fn model() -> Option<Arc<net::Model>> {
    static MODEL: OnceLock<Option<Arc<net::Model>>> = OnceLock::new();
    MODEL
        .get_or_init(|| {
            let blob = net::Blob::parse(WEIGHTS).ok()?;
            net::Model::load(&blob).ok().map(Arc::new)
        })
        .clone()
}

pub struct VoiceDenoise {
    rate: u32,
    reduction: f32,
    extra: bool,
    gain: f32,
    /// None if the model could not be loaded: the sound passes through,
    /// delayed the same.
    df: Option<Box<Denoiser>>,
    /// The session rate to 48 kHz and back; None at 48 kHz.
    down: Option<Stream>,
    up: Option<Stream>,
    /// 48 kHz frames waiting for a whole model frame.
    pending: Vec<[f32; 2]>,
    /// The model's output (after a lead of silence) waiting to be handed back.
    out: Ring,
    /// The lead, in 48 kHz frames: enough that `out` never runs dry.
    lead: usize,
    noisy: [[f32; HOP]; 2],
    clean: [[f32; HOP]; 2],
    latency: u32,
}

impl VoiceDenoise {
    fn settings(&mut self) {
        if let Some(df) = self.df.as_mut() {
            df.set_atten_lim(self.reduction);
            df.set_post_filter(if self.extra { 0.02 } else { 0.0 });
        }
    }

    fn take(&mut self, id: u32, value: f32) {
        match id {
            REDUCTION => {
                self.reduction = value.clamp(0.0, 100.0);
                self.settings();
            }
            EXTRA => {
                self.extra = value >= 0.5;
                self.settings();
            }
            OUTPUT => self.gain = 10f32.powf(value / 20.0),
            _ => {}
        }
    }

    /// Empties the buffers and puts the lead of silence back.
    fn restart(&mut self) {
        self.pending.clear();
        self.out.clear();
        for _ in 0..self.lead {
            self.out.push([0.0; 2]);
        }
        for s in [self.down.as_mut(), self.up.as_mut()].into_iter().flatten() {
            s.reset();
        }
    }

    /// Takes one 48 kHz frame; runs the model when a whole frame is in.
    fn feed(&mut self, f: [f32; 2]) {
        self.pending.push(f);
        if self.pending.len() < HOP {
            return;
        }
        for (i, f) in self.pending.iter().enumerate() {
            self.noisy[0][i] = f[0];
            self.noisy[1][i] = f[1];
        }
        self.pending.clear();
        let ok = match self.df.as_mut() {
            Some(df) => {
                let [cl, cr] = &mut self.clean;
                df.process([&self.noisy[0], &self.noisy[1]], [cl, cr]);
                true
            }
            None => false,
        };
        for i in 0..HOP {
            let f = if ok {
                [self.clean[0][i], self.clean[1][i]]
            } else {
                [self.noisy[0][i], self.noisy[1][i]]
            };
            let f = if f[0].is_finite() && f[1].is_finite() { f } else { [0.0; 2] };
            self.out.push(f);
        }
    }

    /// One session-rate frame through.
    fn frame(&mut self, f: [f32; 2]) -> [f32; 2] {
        let o = if self.down.is_none() {
            self.feed(f);
            self.out.pop().unwrap_or([0.0; 2])
        } else {
            // In: zero or more 48 kHz frames.
            self.down.as_mut().unwrap().push(f);
            while let Some(y) = self.down.as_mut().unwrap().take() {
                self.feed(y);
            }
            // Out: hand the model's frames over until a session frame is ready.
            loop {
                if let Some(o) = self.up.as_mut().unwrap().take() {
                    break o;
                }
                let m = self.out.pop().unwrap_or([0.0; 2]);
                self.up.as_mut().unwrap().push(m);
            }
        };
        [o[0] * self.gain, o[1] * self.gain]
    }
}

impl Plugin for VoiceDenoise {
    const INFO: Info = Info::new("org.audiform.voice-denoise", "Voice Denoise")
        .vendor("AudiForm 2")
        .version("1.0.0")
        .category("Restoration")
        .layout(Layout::Stereo);

    fn params() -> Vec<Param> {
        vec![
            Param::new(REDUCTION, "Most reduction", 0.0, 100.0, 100.0).unit("dB"),
            Param::toggle(EXTRA, "Extra clean-up", false),
            Param::new(OUTPUT, "Output", -12.0, 12.0, 0.0).unit("dB"),
        ]
    }

    fn param_text(id: u32, value: f32) -> Option<String> {
        match id {
            REDUCTION if value >= 100.0 => Some("Full".into()),
            REDUCTION if value < 0.01 => Some("Off".into()),
            OUTPUT => Some(format!("{value:+.1} dB")),
            _ => None,
        }
    }

    fn new() -> Self {
        VoiceDenoise {
            rate: RATE,
            reduction: 100.0,
            extra: false,
            gain: 1.0,
            df: None,
            down: None,
            up: None,
            pending: Vec::with_capacity(HOP),
            out: Ring::new(1),
            lead: HOP,
            noisy: [[0.0; HOP]; 2],
            clean: [[0.0; HOP]; 2],
            latency: 0,
        }
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        let rate = (sample_rate.round() as u32).max(1);
        if self.df.is_none() || rate != self.rate {
            self.rate = rate;
            self.df = model().map(|m| Box::new(Denoiser::new(m)));
            self.settings();
            if rate == RATE {
                (self.down, self.up) = (None, None);
                self.lead = HOP;
            } else {
                let (d, u) = (Stream::new(rate, RATE), Stream::new(RATE, rate));
                // Enough of a lead to cover a frame of buffering and both
                // converters' look-ahead, in 48 kHz frames.
                self.lead = HOP
                    + (d.half as f64 * RATE as f64 / rate as f64).ceil() as usize
                    + u.half
                    + 4;
                (self.down, self.up) = (Some(d), Some(u));
            }
            let model_delay = self.df.as_ref().map_or(1440, |d| d.delay());
            let secs = (self.lead + model_delay) as f64 / RATE as f64;
            self.latency = (secs * rate as f64).round() as u32;
            self.out = Ring::new(self.lead + 2 * HOP + 64);
        }
        self.restart();
    }

    fn reset(&mut self) {
        if let Some(df) = self.df.as_mut() {
            df.reset();
        }
        self.restart();
    }

    fn latency(&self) -> u32 {
        self.latency
    }

    fn process(&mut self, ctx: &mut Context<'_>) {
        ctx.for_each_segment(|seg| {
            for e in seg.events() {
                if let EventKind::Param { id, value } = e.kind {
                    self.take(id, value);
                }
            }
            let Some((l, r)) = seg.stereo() else {
                return;
            };
            for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                let o = self.frame([*a, *b]);
                (*a, *b) = (o[0], o[1]);
            }
        });
    }
}

af2_plugin::export!(VoiceDenoise);

// ------------------------------------------------------- the frame ring

/// A first-in first-out queue of stereo frames that never grows.
struct Ring {
    buf: Vec<[f32; 2]>,
    head: usize,
    len: usize,
}

impl Ring {
    fn new(cap: usize) -> Self {
        Ring { buf: vec![[0.0; 2]; cap.max(1)], head: 0, len: 0 }
    }
    fn clear(&mut self) {
        (self.head, self.len) = (0, 0);
    }
    fn push(&mut self, f: [f32; 2]) {
        let cap = self.buf.len();
        if self.len == cap {
            // Full (not at the sizes used): the oldest goes.
            self.head = (self.head + 1) % cap;
            self.len -= 1;
        }
        self.buf[(self.head + self.len) % cap] = f;
        self.len += 1;
    }
    fn pop(&mut self) -> Option<[f32; 2]> {
        if self.len == 0 {
            return None;
        }
        let f = self.buf[self.head];
        self.head = (self.head + 1) % self.buf.len();
        self.len -= 1;
        Some(f)
    }
}

// ------------------------------------------------- streaming rate change

/// Half the filter's width at the lower of the two rates, in its samples.
const TAPS: usize = 32;
/// Table points per sample of the filter.
const STEPS: usize = 512;
/// Input history kept, in frames (above the widest filter).
const HIST: usize = 1024;

/// Sample-rate conversion a frame at a time: a windowed-sinc (Blackman)
/// filter from a table, cut off just under the lower rate's Nyquist
/// frequency. Output `j` is the input at `j * step`, made as soon as the
/// input `half` samples past it has arrived.
struct Stream {
    /// Input samples per output sample.
    step: f64,
    /// Half the filter's width, in input samples.
    half: usize,
    table: Vec<f32>,
    hist: Vec<[f32; 2]>,
    /// Input frames seen.
    seen: u64,
    /// Where the next output falls, in input samples.
    pos: f64,
    /// Outputs made but not yet taken.
    ready: Ring,
}

impl Stream {
    fn new(from: u32, to: u32) -> Self {
        let step = from as f64 / to as f64;
        let fc = (to as f64 / from as f64).min(1.0) * 0.95;
        let half = ((TAPS as f64 / fc).ceil() as usize).min(HIST / 2 - 8);
        let table = (0..=half * STEPS)
            .map(|i| {
                let x = i as f64 / STEPS as f64;
                let a = std::f64::consts::PI * fc * x;
                let sinc = if i == 0 { 1.0 } else { a.sin() / a };
                // Blackman over [-half, half].
                let t = 0.5 + 0.5 * x / half as f64;
                let w = 0.42 - 0.5 * (std::f64::consts::TAU * t).cos()
                    + 0.08 * (2.0 * std::f64::consts::TAU * t).cos();
                (fc * sinc * w) as f32
            })
            .collect();
        Stream {
            step,
            half,
            table,
            hist: vec![[0.0; 2]; HIST],
            seen: 0,
            pos: 0.0,
            ready: Ring::new(64),
        }
    }

    fn reset(&mut self) {
        self.hist.fill([0.0; 2]);
        (self.seen, self.pos) = (0, 0.0);
        self.ready.clear();
    }

    #[inline]
    fn kernel(&self, x: f64) -> f32 {
        let a = x.abs() * STEPS as f64;
        let i = a as usize;
        if i + 1 >= self.table.len() {
            return 0.0;
        }
        let frac = (a - i as f64) as f32;
        self.table[i] + (self.table[i + 1] - self.table[i]) * frac
    }

    /// Takes one input frame; the outputs it completes wait for `take`.
    fn push(&mut self, f: [f32; 2]) {
        self.hist[(self.seen % HIST as u64) as usize] = f;
        self.seen += 1;
        let last = (self.seen - 1) as f64;
        while self.pos + self.half as f64 <= last {
            let c = self.pos.floor() as i64;
            let mut acc = [0.0f32; 2];
            for n in (c - self.half as i64 + 1).max(0)..=c + self.half as i64 {
                let k = self.kernel(self.pos - n as f64);
                let s = self.hist[(n as u64 % HIST as u64) as usize];
                acc[0] += s[0] * k;
                acc[1] += s[1] * k;
            }
            self.ready.push(acc);
            self.pos += self.step;
        }
    }

    fn take(&mut self) -> Option<[f32; 2]> {
        self.ready.pop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_plugin::host::Loaded;

    /// White noise from a fixed seed.
    fn noise(len: usize, amp: f32) -> Vec<f32> {
        let mut s = 0x2545_f491_4f6c_dd1du64;
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                ((s >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0) * amp
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn run(p: &mut VoiceDenoise, l: &mut [f32], r: &mut [f32]) {
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let o = p.frame([*a, *b]);
            (*a, *b) = (o[0], o[1]);
        }
    }

    #[test]
    fn it_takes_steady_noise_down_at_any_rate() {
        for rate in [48_000u32, 44_100, 96_000, 22_050] {
            let mut p = VoiceDenoise::new();
            p.prepare(rate as f32, 512);
            let src = noise(rate as usize * 2, 0.1);
            let (mut l, mut r) = (src.clone(), src.clone());
            run(&mut p, &mut l, &mut r);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()));
            let (a, b) = (rms(&l[l.len() / 2..]), rms(&src));
            assert!(a < b / 10.0, "{rate}: {a} vs {b}");
        }
    }

    #[test]
    fn with_no_reduction_it_passes_the_sound_delayed_by_its_latency() {
        for rate in [48_000u32, 44_100, 96_000] {
            let mut p = VoiceDenoise::new();
            p.prepare(rate as f32, 512);
            p.take(REDUCTION, 0.0);
            let lat = p.latency() as usize;
            let n = rate as usize;
            let tone = |hz: f64, i: usize| {
                (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin() as f32 * 0.3
            };
            let (sl, sr): (Vec<f32>, Vec<f32>) = (0..n).map(|i| (tone(440.0, i), tone(660.0, i))).unzip();
            let (mut l, mut r) = (sl.clone(), sr.clone());
            run(&mut p, &mut l, &mut r);
            let mut worst = 0.0f32;
            for i in n / 2..n {
                worst = worst.max((l[i] - sl[i - lat]).abs()).max((r[i] - sr[i - lat]).abs());
            }
            assert!(worst < 0.02, "{rate}: off by {worst} at latency {lat}");
        }
    }

    #[test]
    fn a_reset_starts_clean() {
        let mut p = VoiceDenoise::new();
        p.prepare(44_100.0, 512);
        let src = noise(44_100, 0.3);
        let (mut l, mut r) = (src.clone(), src.clone());
        run(&mut p, &mut l, &mut r);
        p.reset();
        // Silence after the reset stays silent: nothing from before leaks.
        let (mut l, mut r) = (vec![0.0f32; 8000], vec![0.0f32; 8000]);
        run(&mut p, &mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn the_converter_keeps_a_tone_at_its_level() {
        let mut s = Stream::new(44_100, 48_000);
        let mut out = Vec::new();
        for i in 0..44_100 {
            let v = (std::f64::consts::TAU * 1000.0 * i as f64 / 44_100.0).sin() as f32;
            s.push([v, v]);
            while let Some(o) = s.take() {
                out.push(o[0]);
            }
        }
        assert!((out.len() as i64 - 48_000).abs() < 100, "{}", out.len());
        let r = rms(&out[4800..]);
        assert!((r - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01, "{r}");
    }

    /// Speech-like test sound: a voice-band buzz that comes and goes, over
    /// noise, different on each side when `split`.
    fn test_sound(frames: usize, split: bool) -> [Vec<f32>; 2] {
        let n = noise(frames * HOP * 2, 0.05);
        let mut out = [vec![0f32; frames * HOP], vec![0f32; frames * HOP]];
        for (c, ch) in out.iter_mut().enumerate() {
            for (i, v) in ch.iter_mut().enumerate() {
                let t = i as f32 / 48_000.0;
                let on = ((t * 2.5).sin() > 0.0) as u8 as f32;
                let f0 = 140.0 + 30.0 * (t * 3.0).sin();
                let mut s = 0.0;
                for h in 1..12 {
                    s += (std::f32::consts::TAU * f0 * h as f32 * t).sin() / h as f32;
                }
                let k = if split { c * frames * HOP + i } else { i };
                *v = 0.2 * on * s + n[k];
            }
        }
        out
    }

    /// Our networks against the reference (deep-filter-rt on tract), frame
    /// by frame, on two different channels and on two equal ones.
    #[test]
    fn it_matches_the_reference_engine() {
        use deep_filter_rt::tract::{DfParams, DfTract, RuntimeParams};
        for split in [true, false] {
            for (reduction, beta) in [(100.0, 0.0), (18.0, 0.02)] {
                let rp = RuntimeParams::default_with_ch(2)
                    .with_atten_lim(reduction)
                    .with_post_filter(beta);
                let mut reference = DfTract::new(DfParams::default(), &rp).unwrap();
                let mut ours = Denoiser::new(model().unwrap());
                ours.set_atten_lim(reduction);
                ours.set_post_filter(beta);
                let frames = 300;
                let src = test_sound(frames, split);
                let mut worst = 0f32;
                let mut peak = 0f32;
                for f in 0..frames {
                    let (l, r) = (&src[0][f * HOP..(f + 1) * HOP], &src[1][f * HOP..(f + 1) * HOP]);
                    let mut noisy = ndarray::Array2::<f32>::zeros((2, HOP));
                    noisy.row_mut(0).assign(&ndarray::ArrayView1::from(l));
                    noisy.row_mut(1).assign(&ndarray::ArrayView1::from(r));
                    let mut want = ndarray::Array2::<f32>::zeros((2, HOP));
                    reference.process(noisy.view(), want.view_mut()).unwrap();
                    let (mut gl, mut gr) = ([0f32; HOP], [0f32; HOP]);
                    ours.process([l, r], [&mut gl, &mut gr]);
                    for i in 0..HOP {
                        worst = worst.max((gl[i] - want[[0, i]]).abs()).max((gr[i] - want[[1, i]]).abs());
                        peak = peak.max(want[[0, i]].abs());
                    }
                }
                assert!(peak > 0.05, "the reference put out next to nothing");
                assert!(worst < 1e-4, "split {split}, {reduction} dB: off by {worst} (peak {peak})");
            }
        }
    }

    #[test]
    fn it_loads_as_a_plugin() {
        let p = unsafe { Loaded::from_entry(af2_plugin_entry) }.unwrap();
        assert_eq!(p.param_text(REDUCTION, 100.0), "Full");
        assert_eq!(p.param_text(OUTPUT, 3.0), "+3.0 dB");
        assert!(p.create().is_ok());
    }
}
