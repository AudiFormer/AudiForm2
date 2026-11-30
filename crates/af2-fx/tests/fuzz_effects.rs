// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Property and fuzz tests over every effect there is: the `af.*`
//! effects from [`af2_fx::registry`] and the built-in live effects from
//! [`af2_dsp::Effect::all`], found from the lists (none picked by hand).
//!
//! Each is driven at 22.05 to 192 kHz, on mono, stereo, 5.1 and 7.1, in
//! blocks of 1, 32, 480 and 4096 frames and blocks that change size, with
//! silence, DC, an impulse, a full-scale square, white noise beyond full
//! scale, denormal-level noise and a loud burst followed by a long
//! silence; with every control at its minimum, at its maximum, at random
//! values and moved every block; reset and run again. The checks: no NaN
//! or infinity ever, the output stays within a sane ceiling, the tail
//! dies away to true silence (no denormal hum), reported latency is the
//! real delay, nothing panics and processing allocates nothing.
//!
//! Every random choice comes from a fixed seed, so a failure repeats.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;

use af2_dsp::live::Live;
use af2_dsp::Effect;

// ------------------------------------------------------------ allocation watch

struct Counting;

thread_local! {
    static WATCH: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = WATCH.try_with(|w| {
            if w.get() {
                let _ = COUNT.try_with(|c| c.set(c.get() + 1));
            }
        });
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let _ = WATCH.try_with(|w| {
            if w.get() {
                let _ = COUNT.try_with(|c| c.set(c.get() + 1));
            }
        });
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static A: Counting = Counting;

/// Runs `f` and counts the allocations it made on this thread.
fn counted<R>(f: impl FnOnce() -> R) -> (R, usize) {
    COUNT.with(|c| c.set(0));
    WATCH.with(|w| w.set(true));
    let r = f();
    WATCH.with(|w| w.set(false));
    (r, COUNT.with(|c| c.get()))
}

// ------------------------------------------------------------ denormal watch

/// Whether the processor did arithmetic on a denormal number since the
/// flags were last cleared: x86's MXCSR keeps a sticky "denormal operand"
/// flag for every SSE instruction (f32 and f64 alike) on this thread.
/// Exact and deterministic, unlike timing; it sees a filter memory or an
/// envelope stuck in denormals even when the sound that comes out is not.
/// Elsewhere it reports nothing.
mod denormal_watch {
    #[cfg(target_arch = "x86_64")]
    #[allow(deprecated)]
    pub fn clear() {
        use std::arch::x86_64::{_mm_getcsr, _mm_setcsr};
        // SAFETY: only the sticky exception flags (bits 0-5) are cleared.
        unsafe { _mm_setcsr(_mm_getcsr() & !0x3f) }
    }

    #[cfg(target_arch = "x86_64")]
    #[allow(deprecated)]
    pub fn touched() -> bool {
        use std::arch::x86_64::_mm_getcsr;
        // SAFETY: reads the control and status register.
        unsafe { _mm_getcsr() & 0x2 != 0 }
    }

    #[cfg(not(target_arch = "x86_64"))]
    pub fn clear() {}

    #[cfg(not(target_arch = "x86_64"))]
    pub fn touched() -> bool {
        false
    }
}

// ------------------------------------------------------------ randomness

/// A small, fixed-seed generator (xorshift64*).
#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// 0..1.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// -1..1.
    fn bi(&mut self) -> f32 {
        (self.unit() * 2.0 - 1.0) as f32
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn seed_of(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    })
}

// ------------------------------------------------------------ effects, found from the lists

/// One control, from either list.
#[derive(Clone, Debug)]
struct Ctl {
    key: &'static str,
    min: f64,
    max: f64,
    default: f64,
    unit: &'static str,
    log: bool,
    discrete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Fx(&'static str),
    Dsp(Effect),
}

#[derive(Clone, Debug)]
struct Fx {
    kind: Kind,
    ctls: Vec<Ctl>,
}

impl Fx {
    fn id(&self) -> &'static str {
        match self.kind {
            Kind::Fx(id) => id,
            Kind::Dsp(e) => e.id(),
        }
    }

    fn defaults(&self) -> Vec<f64> {
        self.ctls.iter().map(|c| c.default).collect()
    }
    fn mins(&self) -> Vec<f64> {
        self.ctls.iter().map(|c| c.min).collect()
    }
    fn maxs(&self) -> Vec<f64> {
        self.ctls.iter().map(|c| c.max).collect()
    }
    fn random(&self, rng: &mut Rng) -> Vec<f64> {
        self.ctls.iter().map(|c| rand_value(c, rng)).collect()
    }
    /// Each control a small step from `v` (a drag), kept in range.
    fn nudge(&self, v: &[f64], rng: &mut Rng) -> Vec<f64> {
        self.ctls
            .iter()
            .zip(v)
            .map(|(c, &x)| {
                if c.discrete {
                    x
                } else {
                    (x + (c.max - c.min) * 0.02 * rng.bi() as f64).clamp(c.min, c.max)
                }
            })
            .collect()
    }

    fn build(&self, rate: u32, vals: &[f64]) -> Box<dyn Run> {
        match self.kind {
            Kind::Fx(id) => {
                let info = af2_fx::info(id).unwrap();
                let p = fx_params(&info, vals);
                let p_ = af2_fx::build(id, rate, &p).unwrap_or_else(|| panic!("{id} builds"));
                Box::new(FxRun { p: p_, info, rate })
            }
            Kind::Dsp(e) => {
                let v: Vec<f32> = vals.iter().map(|x| *x as f32).collect();
                let p = af2_dsp::live::build(e, rate, &v).unwrap();
                Box::new(DspRun {
                    p,
                    l: vec![0.0; MAX_BLOCK],
                    r: vec![0.0; MAX_BLOCK],
                })
            }
        }
    }

    /// The effect's form on a bed of `ch` channels (1, 6 or 8): its own
    /// for the effects that have one, else copies per speaker pair, as a
    /// host builds it.
    fn build_bed(
        &self,
        rate: u32,
        vals: &[f64],
        ch: usize,
    ) -> Option<Box<dyn af2_dsp::wide::Wide>> {
        register();
        let slot = af2_core::EffectSlot {
            effect: self.id().into(),
            values: vals.iter().map(|v| *v as f32).collect(),
            bypass: false,
            position: None,
            sidechain: None,
            data: None,
            ext_id: None,
        };
        af2_dsp::wide::build_wide(&slot, rate, &af2_dsp::wide::labels(ch), MAX_BLOCK)
    }
}

fn rand_value(c: &Ctl, rng: &mut Rng) -> f64 {
    let u = rng.unit();
    let v = if c.discrete {
        (c.min + (u * (c.max - c.min + 1.0)).floor()).min(c.max)
    } else if c.log && c.min > 0.0 {
        c.min * (c.max / c.min).powf(u)
    } else {
        c.min + u * (c.max - c.min)
    };
    v.clamp(c.min, c.max)
}

fn fx_params(info: &af2_fx::EffectInfo, vals: &[f64]) -> af2_fx::Params {
    let pairs: Vec<(String, f64)> = info
        .params
        .iter()
        .zip(vals)
        .map(|(p, v)| (p.key.to_string(), *v))
        .collect();
    af2_fx::Params::from_pairs(info, &pairs)
}

/// Every effect there is that runs live.
fn all_effects() -> Vec<Fx> {
    let mut out: Vec<Fx> = af2_fx::registry()
        .into_iter()
        .map(|i| Fx {
            kind: Kind::Fx(i.id),
            ctls: i
                .params
                .iter()
                .map(|p| Ctl {
                    key: p.key,
                    min: p.min,
                    max: p.max,
                    default: p.default,
                    unit: p.unit,
                    log: p.log,
                    discrete: p.toggle || !p.choices.is_empty(),
                })
                .collect(),
        })
        .collect();
    for e in Effect::all() {
        if af2_dsp::live::build(e, 48_000, &e.defaults()).is_none() {
            continue;
        }
        out.push(Fx {
            kind: Kind::Dsp(e),
            ctls: e
                .params()
                .iter()
                .map(|p| Ctl {
                    key: p.name,
                    min: p.min as f64,
                    max: p.max as f64,
                    default: p.default as f64,
                    unit: p.unit,
                    log: p.log,
                    discrete: false,
                })
                .collect(),
        });
    }
    assert!(out.len() > 40, "{} effects found", out.len());
    out
}

/// The largest block any test hands an effect.
const MAX_BLOCK: usize = 4096;

/// One running effect on interleaved stereo.
trait Run: Send {
    fn process(&mut self, buf: &mut [f32]);
    /// New settings; false when the host would build it again.
    fn update(&mut self, vals: &[f64]) -> bool;
    fn reset(&mut self);
    fn latency(&self) -> usize;
}

struct FxRun {
    p: Box<dyn af2_fx::Processor>,
    info: af2_fx::EffectInfo,
    #[allow(dead_code)]
    rate: u32,
}

impl Run for FxRun {
    fn process(&mut self, buf: &mut [f32]) {
        self.p.process(buf)
    }
    fn update(&mut self, vals: &[f64]) -> bool {
        let p = fx_params(&self.info, vals);
        self.p.update(&p)
    }
    fn reset(&mut self) {
        self.p.reset()
    }
    fn latency(&self) -> usize {
        self.p.latency()
    }
}

struct DspRun {
    p: Box<dyn Live>,
    l: Vec<f32>,
    r: Vec<f32>,
}

impl Run for DspRun {
    fn process(&mut self, buf: &mut [f32]) {
        for part in buf.chunks_mut(MAX_BLOCK * 2) {
            let n = part.len() / 2;
            let (l, r) = (&mut self.l[..n], &mut self.r[..n]);
            for i in 0..n {
                l[i] = part[2 * i];
                r[i] = part[2 * i + 1];
            }
            self.p.process(l, r);
            for i in 0..n {
                part[2 * i] = l[i];
                part[2 * i + 1] = r[i];
            }
        }
    }
    fn update(&mut self, vals: &[f64]) -> bool {
        let v: Vec<f32> = vals.iter().map(|x| *x as f32).collect();
        self.p.set(&v);
        true
    }
    fn reset(&mut self) {
        self.p.reset()
    }
    fn latency(&self) -> usize {
        self.p.latency()
    }
}

// ------------------------------------------------------------ the host's factories

/// An `af.*` effect in a live chain, as the app wraps one.
struct FxLive {
    p: Box<dyn af2_fx::Processor>,
    buf: Vec<f32>,
    info: af2_fx::EffectInfo,
    params: af2_fx::Params,
}

impl Live for FxLive {
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let len = l.len().min(r.len());
        let step = (self.buf.len() / 2).max(1);
        let mut at = 0;
        while at < len {
            let n = (len - at).min(step);
            for i in 0..n {
                self.buf[i * 2] = l[at + i];
                self.buf[i * 2 + 1] = r[at + i];
            }
            self.p.process(&mut self.buf[..n * 2]);
            for i in 0..n {
                l[at + i] = self.buf[i * 2];
                r[at + i] = self.buf[i * 2 + 1];
            }
            at += n;
        }
    }
    fn set(&mut self, vals: &[f32]) {
        for (c, v) in self.info.params.iter().zip(vals) {
            self.params.set(c.key, c.clamp(*v as f64));
        }
        let _ = self.p.update(&self.params);
    }
    fn reset(&mut self) {
        self.p.reset();
    }
    fn latency(&self) -> usize {
        self.p.latency()
    }
    fn vary(&mut self, k: usize) {
        self.p.vary(k);
    }
}

fn slot_params(slot: &af2_core::EffectSlot) -> Option<(af2_fx::EffectInfo, af2_fx::Params)> {
    let info = af2_fx::info(&slot.effect)?;
    let vals: Vec<f64> = slot.values.iter().map(|v| *v as f64).collect();
    let p = fx_params(&info, &vals);
    Some((info, p))
}

fn live_factory(slot: &af2_core::EffectSlot, rate: u32) -> Option<Box<dyn Live>> {
    let (info, params) = slot_params(slot)?;
    let p = af2_fx::build(&slot.effect, rate, &params)?;
    Some(Box::new(FxLive {
        p,
        buf: vec![0.0; 2048 * 2],
        info,
        params,
    }))
}

struct FxWide(Box<dyn af2_fx::Processor>);

impl af2_dsp::wide::Wide for FxWide {
    fn process(&mut self, buf: &mut [f32]) {
        self.0.process(buf)
    }
    fn set(&mut self, _vals: &[f32]) {}
    fn reset(&mut self) {
        self.0.reset()
    }
    fn latency(&self) -> usize {
        self.0.latency()
    }
}

fn wide_factory(
    slot: &af2_core::EffectSlot,
    rate: u32,
    names: &[String],
    _block: usize,
) -> Option<Box<dyn af2_dsp::wide::Wide>> {
    let (_, params) = slot_params(slot)?;
    let p = af2_fx::build_wide(&slot.effect, rate, &params, None, names)?;
    Some(Box::new(FxWide(p)))
}

fn register() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        af2_dsp::live::register_factory(live_factory);
        af2_dsp::wide::register_wide_factory(wide_factory);
    });
}

// ------------------------------------------------------------ inputs

#[derive(Clone, Copy, Debug, PartialEq)]
enum Input {
    Silence,
    Dc,
    Impulse,
    Square,
    /// White noise at +6 dBFS (peaks of 2.0).
    HotNoise,
    /// Noise at 1e-38, the edge of the denormal range.
    Denormal,
    /// A loud burst, then silence.
    Burst,
}

const INPUTS: [Input; 7] = [
    Input::Silence,
    Input::Dc,
    Input::Impulse,
    Input::Square,
    Input::HotNoise,
    Input::Denormal,
    Input::Burst,
];

const RATES: [u32; 6] = [22_050, 44_100, 48_000, 64_000, 96_000, 192_000];

/// Interleaved frames of `ch` channels.
fn signal(input: Input, rate: u32, frames: usize, ch: usize, rng: &mut Rng) -> Vec<f32> {
    let mut out = vec![0.0f32; frames * ch];
    let period = (rate as usize / 220).max(2);
    for f in 0..frames {
        for c in 0..ch {
            out[f * ch + c] = match input {
                Input::Silence => 0.0,
                Input::Dc => 0.7,
                Input::Impulse => {
                    if f == 0 {
                        1.0
                    } else {
                        0.0
                    }
                }
                Input::Square => {
                    if (f % period) < period / 2 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                Input::HotNoise => 2.0 * rng.bi(),
                Input::Denormal => 1e-38 * rng.bi(),
                Input::Burst => {
                    if f < rate as usize / 10 {
                        rng.bi()
                    } else {
                        0.0
                    }
                }
            };
        }
    }
    out
}

/// How blocks are cut.
#[derive(Clone, Copy, Debug)]
enum Blocks {
    Fixed(usize),
    /// A new size every block (1..=4096).
    Changing,
}

const BLOCKINGS: [Blocks; 5] = [
    Blocks::Fixed(1),
    Blocks::Fixed(32),
    Blocks::Fixed(480),
    Blocks::Fixed(4096),
    Blocks::Changing,
];

fn next_block(b: Blocks, rng: &mut Rng) -> usize {
    match b {
        Blocks::Fixed(n) => n,
        Blocks::Changing => match rng.below(6) {
            0 => 1,
            1 => 1 + rng.below(31),
            2 => 480,
            3 => MAX_BLOCK,
            _ => 1 + rng.below(MAX_BLOCK),
        },
    }
}

// ------------------------------------------------------------ checks

/// The loudest an effect may make anything: +24 dBFS over the input's
/// own peak (at least full scale), more only for a gain stage set to boost.
fn ceiling(fx: &Fx, vals: &[f64], input_peak: f32) -> f32 {
    // Controls that add gain on purpose (an input, output, makeup or
    // boost in dB) count in full; other boosts in dB (EQ bands, tone
    // controls) count twice the largest, as neighbouring bands overlap.
    let mut boost_db = 0.0;
    let mut band_db = 0.0f64;
    for (c, v) in fx.ctls.iter().zip(vals) {
        if c.unit != "dB" || *v <= 0.0 {
            continue;
        }
        let k = c.key.to_ascii_lowercase();
        let gainish = [
            "gain", "output", "makeup", "out", "boost", "input", "trim", "volume",
        ]
        .iter()
        .any(|g| k.contains(g));
        if gainish {
            boost_db += *v;
        } else {
            band_db = band_db.max(*v);
        }
    }
    boost_db += 2.0 * band_db;
    16.0 * input_peak.max(1.0) * 10f32.powf(boost_db as f32 / 20.0)
}

/// Problems found, gathered from every thread.
#[derive(Default)]
struct Report(Mutex<Vec<String>>);

impl Report {
    fn fail(&self, s: String) {
        let mut v = self.0.lock().unwrap();
        if v.len() < 400 {
            v.push(s);
        }
    }
    fn assert_clean(self, what: &str) {
        let v = self.0.into_inner().unwrap();
        if !v.is_empty() {
            let mut v = v;
            v.sort();
            v.dedup();
            panic!("{what}: {} problems\n{}", v.len(), v.join("\n"));
        }
    }
}

/// Runs `f` for every effect, spread over the machine's cores, turning a
/// panic into a reported failure.
fn each_effect(report: &Report, f: impl Fn(&Fx, &Report) + Sync) {
    let all = all_effects();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(fx) = all.get(i) else { break };
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(fx, report)));
                if let Err(e) = r {
                    let msg = e
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    report.fail(format!("{}: PANIC {msg}", fx.id()));
                }
            });
        }
    });
}

/// The first bad sample in `buf`: (index, value) for a NaN, an infinity
/// or anything past `ceil`.
fn first_bad(buf: &[f32], ceil: f32) -> Option<(usize, f32)> {
    buf.iter()
        .position(|v| !v.is_finite() || v.abs() > ceil)
        .map(|i| (i, buf[i]))
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Runs a whole signal through `p` in blocks cut by `b`.
fn run_blocks(p: &mut dyn Run, buf: &mut [f32], b: Blocks, rng: &mut Rng) {
    let mut at = 0;
    while at < buf.len() {
        let n = (next_block(b, rng) * 2).min(buf.len() - at);
        p.process(&mut buf[at..at + n]);
        at += n;
    }
}

// ------------------------------------------------------------ the tests

/// Every input, every rate, every way of cutting blocks, controls at
/// their defaults, minimums, maximums and at random: finite and bounded.
#[test]
fn every_effect_stays_finite_and_bounded_on_every_input_rate_and_block() {
    let report = Report::default();
    each_effect(&report, |fx, report| {
        let mut rng = Rng::new(seed_of(fx.id()));
        let sets: Vec<(&str, Vec<f64>)> = vec![
            ("default", fx.defaults()),
            ("min", fx.mins()),
            ("max", fx.maxs()),
            ("random", fx.random(&mut rng)),
            ("random", fx.random(&mut rng)),
        ];
        let mut k = 0usize;
        for &rate in &RATES {
            for (si, (name, vals)) in sets.iter().enumerate() {
                let mut p = fx.build(rate, vals);
                for &input in &INPUTS {
                    let blocks = BLOCKINGS[k % BLOCKINGS.len()];
                    k += 1;
                    // A fifth of a second (a whole second for the burst).
                    let secs = if input == Input::Burst { 1.0 } else { 0.2 };
                    let frames = (rate as f64 * secs) as usize;
                    let mut buf = signal(input, rate, frames, 2, &mut rng);
                    let ceil = ceiling(fx, vals, peak(&buf));
                    run_blocks(p.as_mut(), &mut buf, blocks, &mut rng);
                    if let Some((i, v)) = first_bad(&buf, ceil) {
                        report.fail(format!(
                            "{} {name}#{si} {rate} Hz {input:?} {blocks:?}: sample {i} = {v} (ceiling {ceil})",
                            fx.id()
                        ));
                    }
                    // Reset or a fresh copy between runs, by turns.
                    if k % 2 == 0 {
                        p.reset();
                    } else {
                        p = fx.build(rate, vals);
                    }
                }
            }
        }
    });
    report.assert_clean("finite and bounded");
}

/// A loud burst, then silence: at the default settings the tail dies
/// away to nothing (under -100 dBFS) within a minute; at any settings
/// it never runs away (echoes set past 100% feedback may ring on, as
/// they are meant to, but stay bounded); and no denormal values come out.
#[test]
fn every_tail_dies_away_without_denormals() {
    let report = Report::default();
    each_effect(&report, |fx, report| {
        let mut rng = Rng::new(seed_of(fx.id()) ^ 7);
        let sets: Vec<(&str, Vec<f64>)> = vec![
            ("default", fx.defaults()),
            ("min", fx.mins()),
            ("max", fx.maxs()),
            ("random", fx.random(&mut rng)),
            ("random", fx.random(&mut rng)),
        ];
        for &rate in &[22_050u32, 48_000, 192_000] {
            for (name, vals) in &sets {
                let mut p = fx.build(rate, vals);
                let burst = rate as usize / 4;
                let mut buf = signal(Input::HotNoise, rate, burst, 2, &mut rng);
                run_blocks(p.as_mut(), &mut buf, Blocks::Fixed(480), &mut rng);
                let ceil = ceiling(fx, vals, 2.0);
                // Up to a minute of silence, a tenth of a second at a time.
                let block = rate as usize / 10;
                let mut silent = vec![0.0f32; block * 2];
                let mut quiet_for = 0usize;
                let mut denormal = Vec::new();
                let mut after = 0;
                for b in 0..600 {
                    silent.fill(0.0);
                    p.process(&mut silent);
                    if let Some((i, v)) = first_bad(&silent, ceil) {
                        report.fail(format!(
                            "{} {name} {rate} Hz tail: sample {i} of block {b} = {v} (ceiling {ceil})",
                            fx.id()
                        ));
                        break;
                    }
                    if let Some(v) = silent.iter().find(|v| v.is_subnormal()) {
                        denormal.push((b, *v));
                    }
                    quiet_for = if peak(&silent) < 1e-5 {
                        quiet_for + 1
                    } else {
                        0
                    };
                    // Once quiet for a second, five more: long enough for
                    // a slow filter's memory to sink into denormals.
                    if quiet_for >= 10 {
                        after += 1;
                        if after > 50 {
                            break;
                        }
                    }
                }
                // Three more seconds of silence: the processor must not
                // still be working on denormal numbers inside (a memory or
                // envelope stuck in them costs ~100x the CPU, heard or not).
                if quiet_for >= 10 {
                    denormal_watch::clear();
                    for _ in 0..30 {
                        silent.fill(0.0);
                        p.process(&mut silent);
                    }
                    if denormal_watch::touched() {
                        report.fail(format!(
                            "{} {name} {rate} Hz: still computing with denormals 6 s into silence",
                            fx.id()
                        ));
                    }
                }
                // A block or two on the way down may hold one; a tail that
                // keeps giving them is stuck there.
                if denormal.len() > 2 {
                    report.fail(format!(
                        "{} {name} {rate} Hz: denormals out in {} silent blocks (from block {}, e.g. {:e})",
                        fx.id(),
                        denormal.len(),
                        denormal[0].0,
                        denormal[0].1
                    ));
                }
                if quiet_for < 10 && *name == "default" {
                    report.fail(format!(
                        "{} {name} {rate} Hz: still {:.2e} after a minute of silence",
                        fx.id(),
                        peak(&silent)
                    ));
                }
            }
        }
    });
    report.assert_clean("tails");
}

/// Denormal-level noise in (after sound, so filters and envelopes are
/// mid-way): finite and bounded, and once it gives way to silence the
/// output holds no denormals (they cost a hundred times the CPU on x86).
#[test]
fn denormal_input_is_harmless() {
    let report = Report::default();
    each_effect(&report, |fx, report| {
        let mut rng = Rng::new(seed_of(fx.id()) ^ 11);
        for &rate in &[22_050u32, 44_100, 96_000] {
            for vals in [fx.defaults(), fx.random(&mut rng)] {
                let mut p = fx.build(rate, &vals);
                let mut buf = signal(Input::Square, rate, rate as usize / 10, 2, &mut rng);
                run_blocks(p.as_mut(), &mut buf, Blocks::Fixed(480), &mut rng);
                let mut buf = signal(Input::Denormal, rate, rate as usize * 2, 2, &mut rng);
                run_blocks(p.as_mut(), &mut buf, Blocks::Fixed(480), &mut rng);
                let ceil = ceiling(fx, &vals, 1.0);
                if let Some((i, v)) = first_bad(&buf, ceil) {
                    report.fail(format!(
                        "{} {rate} Hz denormal input: sample {i} = {v}",
                        fx.id()
                    ));
                }
                // Then 6 s of silence; the last 4 s must be free of them,
                // out and inside.
                let mut buf = vec![0.0f32; rate as usize * 4];
                run_blocks(p.as_mut(), &mut buf, Blocks::Fixed(480), &mut rng);
                denormal_watch::clear();
                let mut buf = vec![0.0f32; rate as usize * 8];
                run_blocks(p.as_mut(), &mut buf, Blocks::Fixed(480), &mut rng);
                if denormal_watch::touched() {
                    report.fail(format!(
                        "{} {rate} Hz {vals:?}: computing with denormals 2 s into silence after denormal input",
                        fx.id()
                    ));
                }
                let n = buf.iter().filter(|v| v.is_subnormal()).count();
                if n > 0 {
                    report.fail(format!(
                        "{} {rate} Hz {vals:?}: {n} denormal samples in silence after denormal input",
                        fx.id()
                    ));
                }
            }
        }
    });
    report.assert_clean("denormals");
}

/// Controls moved every block, both by small steps (a drag) and by wild
/// jumps (automation gone mad), in blocks that change size: finite and
/// bounded, and a drag makes no jump far beyond what the input has.
#[test]
fn controls_moved_every_block_never_blow_up() {
    let report = Report::default();
    each_effect(&report, |fx, report| {
        let mut rng = Rng::new(seed_of(fx.id()) ^ 3);
        for &rate in &[22_050u32, 48_000, 192_000] {
            for wild in [false, true] {
                let mut vals = fx.defaults();
                let mut p = fx.build(rate, &vals);
                let frames = rate as usize; // a second
                let mut buf = signal(Input::HotNoise, rate, frames, 2, &mut rng);
                for s in buf.iter_mut() {
                    *s *= 0.25;
                }
                let mut at = 0;
                let mut blocks = 0;
                while at < buf.len() {
                    let n =
                        (next_block(Blocks::Changing, &mut rng).min(1024) * 2).min(buf.len() - at);
                    vals = if wild {
                        fx.random(&mut rng)
                    } else {
                        fx.nudge(&vals, &mut rng)
                    };
                    if !p.update(&vals) {
                        // The host builds it afresh with the new values.
                        p = fx.build(rate, &vals);
                    }
                    p.process(&mut buf[at..at + n]);
                    // A drag keeps to the usual ceiling; wild jumps get 6 dB
                    // more (a tone stack's fixed-form filters retuned in
                    // one go kick a little). Before the tunable filters
                    // ran as SVFs (`af2_fx::biquad::Svf`), a notch leapt
                    // across the range rang 40 dB and more over this.
                    let ceil = ceiling(fx, &vals, 0.5) * if wild { 2.0 } else { 1.0 };
                    if let Some((i, v)) = first_bad(&buf[at..at + n], ceil) {
                        report.fail(format!(
                            "{} {rate} Hz wild={wild} block {blocks}: sample {} = {v} (ceiling {ceil}) vals {:?}",
                            fx.id(),
                            at + i,
                            vals
                        ));
                        break;
                    }
                    at += n;
                    blocks += 1;
                }
            }
        }
    });
    report.assert_clean("automation");
}

/// After a reset an effect is as new: the same input gives the same
/// output as a fresh copy, and silence in gives silence out at once.
#[test]
fn a_reset_forgets_everything() {
    // These keep what they have learned of the background noise across a
    // seek, on purpose (the room has not changed).
    const KEEP_LEARNING: [&str; 2] = ["af.noise_reducer", "af.hiss_reducer"];
    let report = Report::default();
    each_effect(&report, |fx, report| {
        if KEEP_LEARNING.contains(&fx.id()) {
            return;
        }
        let mut rng = Rng::new(seed_of(fx.id()) ^ 5);
        for &rate in &[44_100u32, 96_000] {
            for vals in [fx.defaults(), fx.random(&mut rng)] {
                let probe = signal(Input::Impulse, rate, rate as usize / 5, 2, &mut rng);
                let mut fresh = fx.build(rate, &vals);
                let mut a = probe.clone();
                run_blocks(fresh.as_mut(), &mut a, Blocks::Fixed(480), &mut rng);

                let mut used = fx.build(rate, &vals);
                let mut loud = signal(Input::HotNoise, rate, rate as usize / 2, 2, &mut rng);
                run_blocks(used.as_mut(), &mut loud, Blocks::Fixed(480), &mut rng);
                used.reset();
                let mut b = probe.clone();
                run_blocks(used.as_mut(), &mut b, Blocks::Fixed(480), &mut rng);
                let diff = a
                    .iter()
                    .zip(&b)
                    .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
                let scale = peak(&a).max(1e-3);
                if diff > 1e-3 * scale.max(1.0) {
                    report.fail(format!(
                        "{} {rate} Hz vals {vals:?}: after reset differs from fresh by {diff:e} (peak {scale:e})",
                        fx.id()
                    ));
                }
            }
        }
    });
    report.assert_clean("reset");
}

/// Where an effect reports a delay, its output lines up with the input
/// that far back (found by cross-correlating a noise input; effects whose
/// output is not a delayed copy at defaults are skipped).
#[test]
fn reported_latency_is_the_real_delay() {
    let report = Report::default();
    let checked = std::sync::atomic::AtomicUsize::new(0);
    each_effect(&report, |fx, report| {
        let mut rng = Rng::new(seed_of(fx.id()) ^ 9);
        for &rate in &[44_100u32, 48_000, 96_000] {
            let vals = fx.defaults();
            let mut p = fx.build(rate, &vals);
            let lat = p.latency();
            let frames = rate as usize / 2;
            let src = signal(Input::HotNoise, rate, frames, 2, &mut rng)
                .iter()
                .map(|v| v * 0.05)
                .collect::<Vec<f32>>();
            let mut out = src.clone();
            run_blocks(p.as_mut(), &mut out, Blocks::Fixed(480), &mut rng);
            // Left channel, lags 0..=max(lat*2, 4096).
            let l_in: Vec<f32> = src.iter().step_by(2).copied().collect();
            let l_out: Vec<f32> = out.iter().step_by(2).copied().collect();
            let max_lag = (lat * 2).max(4096).min(frames / 2);
            let e_in: f64 = l_in.iter().map(|v| (*v as f64).powi(2)).sum();
            let e_out: f64 = l_out.iter().map(|v| (*v as f64).powi(2)).sum();
            if e_out < 1e-9 {
                continue;
            }
            let mut best = (0usize, 0.0f64);
            for lag in 0..=max_lag {
                let c: f64 = l_in[..frames - lag]
                    .iter()
                    .zip(&l_out[lag..])
                    .map(|(a, b)| *a as f64 * *b as f64)
                    .sum();
                let c = c / (e_in * e_out).sqrt();
                if c.abs() > best.1.abs() {
                    best = (lag, c);
                }
            }
            // Only effects whose output is mostly a delayed copy.
            if best.1.abs() < 0.6 {
                continue;
            }
            checked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // A reported delay must be the delay (a sample either way);
            // with none reported, only a filter's group delay is allowed.
            let slack = if lat > 0 {
                1
            } else {
                16 * rate as usize / 48_000
            };
            if best.0.abs_diff(lat) > slack {
                report.fail(format!(
                    "{} {rate} Hz: reports {lat} frames, the sound comes {} late (corr {:.2})",
                    fx.id(),
                    best.0,
                    best.1
                ));
            }
        }
    });
    report.assert_clean("latency");
    let checked = checked.into_inner();
    assert!(checked > 60, "only {checked} runs lined up to check");
}

/// Processing allocates nothing, at any block size up to 4096 frames and
/// after a reset (once a first block has been through).
#[test]
fn processing_never_allocates() {
    let report = Report::default();
    each_effect(&report, |fx, report| {
        let mut rng = Rng::new(seed_of(fx.id()) ^ 13);
        for &rate in &[22_050u32, 48_000, 192_000] {
            for vals in [fx.defaults(), fx.maxs(), fx.random(&mut rng)] {
                let mut p = fx.build(rate, &vals);
                let mut warm = signal(Input::HotNoise, rate, MAX_BLOCK, 2, &mut rng);
                p.process(&mut warm);
                let mut buf = signal(Input::HotNoise, rate, rate as usize / 2, 2, &mut rng);
                let mut rng2 = rng.clone();
                let ((), n) = counted(|| {
                    run_blocks(p.as_mut(), &mut buf, Blocks::Changing, &mut rng2);
                    p.reset();
                    run_blocks(p.as_mut(), &mut buf, Blocks::Fixed(1), &mut rng2);
                });
                rng = rng2;
                if n > 0 {
                    report.fail(format!(
                        "{} {rate} Hz: {n} allocations while processing",
                        fx.id()
                    ));
                }
            }
        }
    });
    report.assert_clean("allocation");
}

/// Mono, 5.1 and 7.1 (each effect's own bed form where it has one, else
/// copies per speaker pair): finite, bounded, and the tail dies away.
#[test]
fn every_effect_runs_clean_on_mono_and_surround() {
    let report = Report::default();
    each_effect(&report, |fx, report| {
        let mut rng = Rng::new(seed_of(fx.id()) ^ 17);
        let sets = [fx.defaults(), fx.maxs(), fx.mins(), fx.random(&mut rng)];
        let mut k = 0;
        for ch in [1usize, 6, 8] {
            for &rate in &[22_050u32, 48_000, 192_000] {
                for (si, vals) in sets.iter().enumerate() {
                    let Some(mut w) = fx.build_bed(rate, vals, ch) else {
                        report.fail(format!("{} has no form on {ch} channels", fx.id()));
                        continue;
                    };
                    for input in [Input::HotNoise, Input::Impulse, Input::Square, Input::Dc] {
                        k += 1;
                        let frames = rate as usize / 5;
                        let mut buf = signal(input, rate, frames, ch, &mut rng);
                        let ceil = ceiling(fx, vals, peak(&buf));
                        let mut at = 0;
                        while at < buf.len() {
                            let n =
                                (next_block(BLOCKINGS[k % 5], &mut rng) * ch).min(buf.len() - at);
                            w.process(&mut buf[at..at + n]);
                            at += n;
                        }
                        if let Some((i, v)) = first_bad(&buf, ceil) {
                            report.fail(format!(
                                "{} {ch} ch {rate} Hz set {si} {input:?}: sample {i} (ch {}) = {v}",
                                fx.id(),
                                i % ch
                            ));
                        }
                        if k % 2 == 0 {
                            w.reset();
                        }
                    }
                    // The tail: up to 30 s of silence.
                    let block = rate as usize / 10;
                    let mut silent = vec![0.0f32; block * ch];
                    let mut quiet = 0;
                    for _ in 0..300 {
                        silent.fill(0.0);
                        w.process(&mut silent);
                        if !silent.iter().all(|v| v.is_finite()) {
                            report.fail(format!("{} {ch} ch {rate} Hz: NaN in the tail", fx.id()));
                            break;
                        }
                        quiet = if peak(&silent) < 1e-5 { quiet + 1 } else { 0 };
                        if quiet >= 10 {
                            break;
                        }
                    }
                    if quiet >= 10 {
                        denormal_watch::clear();
                        for _ in 0..20 {
                            silent.fill(0.0);
                            w.process(&mut silent);
                        }
                        if denormal_watch::touched() {
                            report.fail(format!(
                                "{} {ch} ch {rate} Hz set {si}: computing with denormals in silence",
                                fx.id()
                            ));
                        }
                    }
                    if quiet < 10 && si == 0 {
                        report.fail(format!(
                            "{} {ch} ch {rate} Hz set {si}: tail still {:.2e} after 30 s",
                            fx.id(),
                            peak(&silent)
                        ));
                    }
                }
            }
        }
    });
    report.assert_clean("beds");
}

/// Every factory preset loads and plays loud and quiet material at low,
/// usual and high rates without a NaN, a panic or a runaway level.
#[test]
fn every_preset_plays_clean() {
    let report = Report::default();
    let count = std::sync::atomic::AtomicUsize::new(0);
    each_effect(&report, |fx, report| {
        let Kind::Fx(id) = fx.kind else { return };
        let info = af2_fx::info(id).unwrap();
        let mut rng = Rng::new(seed_of(id) ^ 19);
        for (name, set) in af2_fx::presets::factory(id) {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let saved: Vec<(String, f64)> = set.iter().map(|(k, v)| (k.to_string(), *v)).collect();
            let params = af2_fx::params_from(id, &saved).unwrap();
            let vals: Vec<f64> = info.params.iter().map(|p| params.get(p.key)).collect();
            for &rate in &[22_050u32, 48_000, 192_000] {
                let mut p = af2_fx::build(id, rate, &params).unwrap();
                for input in [Input::Square, Input::HotNoise, Input::Burst] {
                    let mut buf = signal(input, rate, rate as usize / 5, 2, &mut rng);
                    let ceil = ceiling(fx, &vals, peak(&buf));
                    let mut at = 0;
                    while at < buf.len() {
                        let n = (next_block(Blocks::Changing, &mut rng) * 2).min(buf.len() - at);
                        p.process(&mut buf[at..at + n]);
                        at += n;
                    }
                    if let Some((i, v)) = first_bad(&buf, ceil) {
                        report.fail(format!(
                            "{id} preset {name:?} {rate} Hz {input:?}: sample {i} = {v}"
                        ));
                    }
                }
            }
        }
    });
    report.assert_clean("presets");
    assert!(count.into_inner() > 100);
}

/// The effects a sidechain can key, keyed by silence, by a key far
/// louder than full scale, by denormal noise and by a key that jumps
/// between them: finite and bounded, and the key never makes the effect
/// louder than its ceiling.
#[test]
fn keyed_effects_stay_clean_whatever_the_key() {
    let report = Report::default();
    let keyed = std::sync::atomic::AtomicUsize::new(0);
    each_effect(&report, |fx, report| {
        let Kind::Fx(id) = fx.kind else { return };
        if !af2_fx::takes_sidechain(id) {
            return;
        }
        keyed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut rng = Rng::new(seed_of(id) ^ 23);
        for &rate in &[22_050u32, 48_000, 192_000] {
            for vals in [fx.defaults(), fx.maxs(), fx.mins(), fx.random(&mut rng)] {
                let info = af2_fx::info(id).unwrap();
                let mut p = af2_fx::build(id, rate, &fx_params(&info, &vals)).unwrap();
                for key_kind in [
                    Input::Silence,
                    Input::HotNoise,
                    Input::Denormal,
                    Input::Burst,
                ] {
                    let frames = rate as usize / 4;
                    let mut buf = signal(Input::HotNoise, rate, frames, 2, &mut rng);
                    let key = signal(key_kind, rate, frames, 2, &mut rng);
                    let ceil = ceiling(fx, &vals, peak(&buf));
                    let mut at = 0;
                    while at < buf.len() {
                        let n = (next_block(Blocks::Changing, &mut rng) * 2).min(buf.len() - at);
                        p.process_keyed(&mut buf[at..at + n], &key[at..at + n]);
                        at += n;
                    }
                    if let Some((i, v)) = first_bad(&buf, ceil) {
                        report.fail(format!("{id} {rate} Hz key {key_kind:?}: sample {i} = {v}"));
                    }
                }
            }
        }
    });
    report.assert_clean("keyed");
    assert!(keyed.into_inner() >= 3);
}

/// The effects with their own form on a speaker bed, on 5.1 and 7.1.4,
/// with their controls moved every block (and rebuilt when they ask),
/// reset now and then: finite and bounded.
#[test]
fn bed_forms_take_controls_moved_every_block() {
    let report = Report::default();
    each_effect(&report, |fx, report| {
        let Kind::Fx(id) = fx.kind else { return };
        if !af2_fx::NATIVE_WIDE.contains(&id) {
            return;
        }
        let info = af2_fx::info(id).unwrap();
        let mut rng = Rng::new(seed_of(id) ^ 29);
        for ch in [6usize, 12] {
            let names = af2_dsp::wide::labels(ch);
            for &rate in &[22_050u32, 48_000, 96_000] {
                let mut vals = fx.defaults();
                let build = |v: &[f64]| {
                    af2_fx::build_wide(id, rate, &fx_params(&info, v), None, &names).unwrap()
                };
                let mut p = build(&vals);
                let frames = rate as usize / 2;
                let mut buf = signal(Input::HotNoise, rate, frames, ch, &mut rng);
                for s in buf.iter_mut() {
                    *s *= 0.25;
                }
                let mut at = 0;
                let mut blocks = 0;
                while at < buf.len() {
                    let n =
                        (next_block(Blocks::Changing, &mut rng).min(1024) * ch).min(buf.len() - at);
                    vals = if blocks % 2 == 0 {
                        fx.random(&mut rng)
                    } else {
                        fx.nudge(&vals, &mut rng)
                    };
                    if !p.update(&fx_params(&info, &vals)) {
                        p = build(&vals);
                    }
                    if blocks % 17 == 16 {
                        p.reset();
                    }
                    p.process(&mut buf[at..at + n]);
                    let ceil = ceiling(fx, &vals, 0.5) * 2.0;
                    if let Some((i, v)) = first_bad(&buf[at..at + n], ceil) {
                        report.fail(format!(
                            "{id} {ch} ch {rate} Hz block {blocks}: sample {} = {v}",
                            at + i
                        ));
                        break;
                    }
                    at += n;
                    blocks += 1;
                }
            }
        }
    });
    report.assert_clean("bed automation");
}
