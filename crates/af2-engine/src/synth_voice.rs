// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The built-in synth's full engine, used once any of the newer controls
//! is set (the untouched instrument keeps the original engine in
//! `synth.rs`, bit for bit).
//!
//! Voices: each note (or the one voice in Mono and Legato) has its own
//! oscillators (two, each stacked up to five times for unison, with
//! sync, FM, a sub and noise), its own filter (the original 2-pole
//! state-variable filter or a driven 4-pole ladder, low-, high- or
//! band-pass) and its envelopes. One LFO and the pitch bend and mod
//! wheel are shared, as on most classic polysynths. A bit-crusher, a
//! chorus and a ping-pong echo follow.
//!
//! Analog (off unless set) gives each voice what a hardware synth's has:
//! its own small pitch, brightness and level offsets, oscillators that
//! wander slowly and apart, free-running phases, a soft saturation into
//! the filter and a faint noise floor. Its randomness is seeded from each
//! note, so a clip plays and exports the same every time.
//!
//! Envelopes are worked out from each voice's own times, so a jump
//! starts the notes sounding there at the right level. Filters are tuned
//! every 16 samples. Everything is allocated up front: nothing allocates
//! while playing.

use af2_core::midi::{Instrument, Wave};
use af2_core::synth_model::{
    FilterKind, FilterType, LfoShape, SynthControls, VoiceMode, MAX_UNISON, MAX_VOICES,
};
use std::f32::consts::{PI, TAU};

use crate::synth::{envelope, Note};

const MAXV: usize = MAX_VOICES as usize;
const MAXU: usize = MAX_UNISON as usize;
/// Samples between filter tunings and voice checks.
const CTRL: usize = 16;
/// Longest chorus delay, seconds.
const CHORUS_MAX: f32 = 0.03;
/// Longest echo time, seconds.
pub(crate) const ECHO_MAX: f32 = 2.0;

/// A held key in Mono and Legato (for going back to it when a later key
/// comes up).
#[derive(Debug, Clone, Copy)]
struct Held {
    id: u32,
    note: Note,
}

#[derive(Debug, Clone, Copy, Default)]
struct FState {
    s: [f32; 4],
}

#[derive(Debug, Clone, Copy, Default)]
struct Coefs {
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    /// Ladder: one stage's gain g/(1+g), feedback and make-up gain.
    lg: f32,
    lk: f32,
    comp: f32,
}

#[derive(Debug, Clone, Copy)]
struct Voice {
    on: bool,
    id: u32,
    note: Note,
    /// When the envelopes started, and when the key came up.
    start: f64,
    end: f64,
    /// Pitch now (log2 Hz) and where it glides to.
    log_f: f32,
    target: f32,
    accent: bool,
    seq: u64,
    ph1: [f32; MAXU],
    ph2: [f32; MAXU],
    phm: [f32; MAXU],
    sub: f32,
    noise: u32,
    flt: [FState; 2],
    co: Coefs,
    /// Analog: pitch offset (octaves), oscillator 2's extra ratio,
    /// cutoff offset (octaves) and level, the drift now and where it is
    /// heading (pitch, oscillator 2), and the voice's random state.
    ap: f32,
    ap2: f32,
    acut: f32,
    again: f32,
    a_pitch: f32,
    a_osc2: f32,
    dr: [f32; 2],
    drt: [f32; 2],
    rng: u32,
    /// Air: its two high-pass stages per side (last input, output).
    air: [[f32; 4]; 2],
    /// Low cut: its high-pass per side (last input, output).
    lc: [[f32; 2]; 2],
}

impl Voice {
    fn new() -> Voice {
        Voice {
            on: false,
            id: 0,
            note: crate::synth::note(0.0, 0.0, 60, 100, 0.0),
            start: 0.0,
            end: 0.0,
            log_f: 8.0,
            target: 8.0,
            accent: false,
            seq: 0,
            ph1: [0.0; MAXU],
            ph2: [0.0; MAXU],
            phm: [0.0; MAXU],
            sub: 0.0,
            noise: 1,
            flt: [FState::default(); 2],
            co: Coefs::default(),
            ap: 0.0,
            ap2: 1.0,
            acut: 0.0,
            again: 1.0,
            a_pitch: 0.0,
            a_osc2: 0.0,
            dr: [0.0; 2],
            drt: [0.0; 2],
            rng: 1,
            air: [[0.0; 4]; 2],
            lc: [[0.0; 2]; 2],
        }
    }

    /// -1..1 from the voice's own random state.
    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    /// A fresh voice's analog character (amount `amt`), seeded from its
    /// note so the same note always comes out the same.
    fn analog_seed(&mut self, n: &Note, amt: f32) {
        let b = n.start.to_bits();
        self.rng = (n.freq.to_bits() ^ b as u32 ^ (b >> 32) as u32).wrapping_mul(0x9E37_79B9) | 1;
        if amt <= 0.0 {
            self.ap = 0.0;
            self.ap2 = 1.0;
            self.acut = 0.0;
            self.again = 1.0;
            return;
        }
        for _ in 0..3 {
            self.rand();
        }
        // Cents and octaves at full amount.
        self.a_pitch = self.rand() * 5.0 * amt;
        self.a_osc2 = self.rand() * 3.0 * amt;
        self.acut = self.rand() * 0.2 * amt;
        self.again = 1.0 + self.rand() * 0.07 * amt;
        // Free-running: each note starts somewhere in the cycle, the two
        // oscillators together (so the patch's blend holds), drifting
        // apart from there.
        let p = self.rand() * 0.5 + 0.5;
        for u in 0..MAXU {
            self.ph1[u] = (self.ph1[u] + p).fract();
            self.ph2[u] = (self.ph2[u] + p).fract();
        }
        self.dr = [self.rand(), self.rand()];
        self.drt = self.dr;
        self.ap = self.a_pitch / 1200.0;
        self.ap2 = 1.0;
    }

    /// Every 16 samples: the slow drift moves on (amount `amt`).
    fn analog_drift(&mut self, amt: f32) {
        for k in 0..2 {
            // A new heading now and then (about every 0.2 s at 48 kHz).
            if self.rand() > 0.9985 {
                self.drt[k] = self.rand();
            }
            self.dr[k] += (self.drt[k] - self.dr[k]) * 0.0015;
        }
        self.ap = (self.a_pitch + self.dr[0] * 6.0 * amt) / 1200.0;
        self.ap2 = ((self.a_osc2 + self.dr[1] * 4.0 * amt) / 1200.0).exp2();
    }

    /// Fresh oscillators and filter (a new note on a free voice).
    fn clear(&mut self, n: usize) {
        for u in 0..MAXU {
            // Unison copies start spread round the cycle so they do not
            // all add up on the first wave; a single one starts at zero.
            let p = if n > 1 {
                (u as f32 * 0.381_966).fract()
            } else {
                0.0
            };
            self.ph1[u] = p;
            self.ph2[u] = p;
            self.phm[u] = 0.0;
        }
        self.sub = 0.0;
        self.flt = [FState::default(); 2];
        self.air = [[0.0; 4]; 2];
        self.lc = [[0.0; 2]; 2];
    }
}

/// Values worked out from the instrument when it is set.
#[derive(Debug, Clone, Copy, Default)]
struct Derived {
    r1: f32,
    r2: f32,
    uni: [f32; MAXU],
    pan_l: [f32; MAXU],
    pan_r: [f32; MAXU],
    uni_n: usize,
    uni_gain: f32,
    stereo: bool,
    glide_k: f32,
    release: f64,
    voices: usize,
    osc2_same: bool,
    wave2: Wave,
}

pub(crate) struct Engine {
    inst: Instrument,
    x: SynthControls,
    d: Derived,
    rate: f32,
    dt: f32,
    voices: [Voice; MAXV],
    held: [Option<Held>; MAXV],
    seq: u64,
    /// The pitch the last note played (log2 Hz), to glide from.
    last: Option<f32>,
    crush: Crush,
    chorus: Chorus,
    echo: Echo,
}

impl Engine {
    pub(crate) fn new(inst: Instrument, rate: f32) -> Engine {
        let mut e = Engine {
            inst,
            x: inst.ext,
            d: Derived::default(),
            rate,
            dt: 1.0 / rate,
            voices: [Voice::new(); MAXV],
            held: [None; MAXV],
            seq: 0,
            last: None,
            crush: Crush::default(),
            chorus: Chorus::new(rate),
            echo: Echo::new(rate),
        };
        e.set(inst);
        e
    }

    pub(crate) fn set(&mut self, inst: Instrument) {
        self.inst = inst;
        let x = inst.ext;
        self.x = x;
        let semis =
            |o: i8, s: i8, c: f32| 2f32.powf((o as f32 * 12.0 + s as f32 + c / 100.0) / 12.0);
        let n = x.unison.clamp(1, MAX_UNISON) as usize;
        let mut d = Derived {
            r1: semis(x.osc1_octave, x.osc1_semi, x.osc1_fine),
            r2: semis(x.osc2_octave, x.osc2_semi, inst.detune),
            uni_n: n,
            uni_gain: 1.0 / (n as f32).sqrt(),
            stereo: n > 1 && x.width > 0.0,
            glide_k: if x.glide > 0.0005 {
                1.0 - (-3.0 / (x.glide * self.rate)).exp()
            } else {
                1.0
            },
            release: inst.release.max(0.001) as f64,
            voices: match x.mode {
                VoiceMode::Poly => x.voices.clamp(1, MAX_VOICES) as usize,
                _ => 1,
            },
            osc2_same: false,
            wave2: x.osc2_wave.unwrap_or(inst.wave),
            ..Derived::default()
        };
        d.osc2_same = (d.r2 - d.r1).abs() < 1e-7 && d.wave2 == inst.wave && !x.sync && x.fm2 <= 0.0;
        for u in 0..MAXU {
            let f = if n > 1 {
                u as f32 / (n - 1) as f32 - 0.5
            } else {
                0.0
            };
            d.uni[u] = 2f32.powf(x.spread * f / 1200.0);
            let p = (f * 2.0 * x.width.clamp(0.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
            d.pan_l[u] = p.cos() * std::f32::consts::SQRT_2;
            d.pan_r[u] = p.sin() * std::f32::consts::SQRT_2;
        }
        self.d = d;
        // Voices beyond a smaller count let go.
        for v in self.voices[d.voices..].iter_mut() {
            v.on = false;
        }
    }

    pub(crate) fn clear(&mut self) {
        for v in &mut self.voices {
            v.on = false;
        }
        self.held = [None; MAXV];
        self.last = None;
        self.crush = Crush::default();
        self.chorus.clear();
        self.echo.clear();
    }

    /// Starts note `n` (its key `id`) at time `t`, its envelopes from
    /// `from` (earlier than `t` after a jump).
    pub(crate) fn note_on(&mut self, t: f64, from: f64, id: u32, n: Note) {
        let target = n.freq.max(1.0).log2();
        let accent = self.x.accent > 0.0 && n.vel >= 0.787;
        self.seq += 1;
        let seq = self.seq;
        let uni = self.d.uni_n;
        let glide = self.x.glide > 0.0005;
        match self.x.mode {
            VoiceMode::Poly => {
                let lim = self.d.voices;
                let pick = self.voices[..lim]
                    .iter()
                    .position(|v| !v.on)
                    .unwrap_or_else(|| {
                        // Steal: the oldest let go, else the oldest.
                        let mut best = 0;
                        let mut key = (true, u64::MAX);
                        for (i, v) in self.voices[..lim].iter().enumerate() {
                            let k = (t < v.end, v.seq);
                            if k < key {
                                key = k;
                                best = i;
                            }
                        }
                        best
                    });
                let from_f = match self.last {
                    Some(l) if glide => l,
                    _ => target,
                };
                let v = &mut self.voices[pick];
                v.clear(uni);
                v.on = true;
                v.id = id;
                v.note = n;
                v.start = from;
                v.end = n.end;
                v.log_f = from_f;
                v.target = target;
                v.accent = accent;
                v.seq = seq;
                v.noise = (seq as u32).wrapping_mul(0x9E37_79B9) | 1;
                v.analog_seed(&n, self.x.analog);
            }
            mode => {
                // Remember the key (the oldest goes when all are taken).
                if let Some(slot) = self.held.iter_mut().find(|h| h.is_none()) {
                    *slot = Some(Held { id, note: n });
                } else {
                    self.held.rotate_left(1);
                    self.held[MAXV - 1] = Some(Held { id, note: n });
                }
                let last = self.last;
                let v = &mut self.voices[0];
                let overlap = v.on && t < v.end;
                if !v.on {
                    v.clear(uni);
                    v.start = from;
                    v.log_f = match (mode, last) {
                        (VoiceMode::Mono, Some(l)) if glide => l,
                        _ => target,
                    };
                    v.noise = (seq as u32).wrapping_mul(0x9E37_79B9) | 1;
                    v.analog_seed(&n, self.x.analog);
                } else if mode == VoiceMode::Mono || !overlap {
                    // Envelopes start again; the oscillators and filter
                    // run on.
                    v.start = from;
                    if mode == VoiceMode::Legato || !glide {
                        v.log_f = target;
                    }
                } else if !glide {
                    // Legato without glide: straight to the new pitch.
                    v.log_f = target;
                }
                v.on = true;
                v.id = id;
                v.note = n;
                v.end = n.end;
                v.target = target;
                v.accent = accent;
                v.seq = seq;
            }
        }
        self.last = Some(target);
    }

    /// Key `id` came up at `t` (live notes; a clip's notes know their ends).
    pub(crate) fn note_off(&mut self, t: f64, id: u32) {
        for v in self
            .voices
            .iter_mut()
            .filter(|v| v.on && v.id == id && v.end > t)
        {
            v.end = t.max(v.start);
        }
        for h in self.held.iter_mut().flatten() {
            if h.id == id && h.note.end > t {
                h.note.end = t;
            }
        }
    }

    pub(crate) fn all_off(&mut self, t: f64) {
        for v in self.voices.iter_mut().filter(|v| v.on && v.end > t) {
            v.end = t.max(v.start);
        }
        self.held = [None; MAXV];
    }

    /// Notes still held down (live), for handing over to the original
    /// engine: (key, note with its start where its envelope started).
    pub(crate) fn held_notes(&self, t: f64) -> impl Iterator<Item = (u32, Note)> + '_ {
        self.voices
            .iter()
            .filter(move |v| v.on && v.end > t)
            .map(|v| {
                let mut n = v.note;
                n.start = v.start;
                (v.id, n)
            })
    }

    /// Every 16 samples: Mono goes back to a key still held, voices that
    /// have died away free up, filters are tuned.
    fn control(&mut self, t: f64, lfo: f32) {
        if self.x.mode != VoiceMode::Poly {
            for h in self.held.iter_mut() {
                if h.is_some_and(|x| x.note.end <= t) {
                    *h = None;
                }
            }
            let v = &mut self.voices[0];
            if v.on && t >= v.end {
                if let Some(h) = self.held.iter().rev().flatten().next() {
                    v.id = h.id;
                    v.note = h.note;
                    v.end = h.note.end;
                    v.target = h.note.freq.max(1.0).log2();
                    if self.x.glide <= 0.0005 {
                        v.log_f = v.target;
                    }
                }
            }
        }
        let x = self.x;
        let inst = self.inst;
        let rate = self.rate;
        let rel = self.d.release;
        for v in self.voices.iter_mut().filter(|v| v.on) {
            let tl = t - v.start;
            if tl > (v.end - v.start).max(0.0) + rel + 0.002 {
                v.on = false;
                continue;
            }
            if x.analog > 0.0 {
                v.analog_drift(x.analog);
            }
            let held = (v.end - v.start).max(0.0) as f32;
            let fe = adsr(
                x.f_attack,
                x.f_decay,
                x.f_sustain,
                x.f_release,
                tl as f32,
                held,
            );
            let key = 12.0 * (v.log_f - 8.031_384); // semitones from middle C
            let mut oct = x.filter_env * fe
                + x.key_track * key / 12.0
                + x.lfo_filter * lfo
                + x.vel_filter * v.note.vel
                + v.acut
                + v.dr[0] * 0.1 * x.analog;
            if v.accent {
                oct += x.accent * (1.0 + 2.5 * fe);
            }
            let cut = (inst.cutoff * 2f32.powf(oct)).clamp(20.0, rate * 0.45);
            v.co = tune(cut, inst.resonance, x.filter_kind, rate);
        }
    }

    /// Adds `n` samples from `t0` into `l` and `r`: `pf` the shared pitch
    /// factor (bend, vibrato) and `lfo` the shared LFO (with its depth),
    /// per sample. Clip notes from `notes[*at]` on start as their times
    /// come (none live).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &mut self,
        t0: f64,
        dt: f64,
        l: &mut [f32],
        r: &mut [f32],
        pf: &[f32],
        lfo: &[f32],
        notes: &[Note],
        at: &mut usize,
    ) {
        let n = l.len();
        let mut i = 0;
        while i < n {
            let t = t0 + dt * i as f64;
            // Notes starting by this sample.
            while let Some(x) = notes.get(*at).copied().filter(|x| x.start < t + dt * 0.5) {
                self.note_on(t, x.start, *at as u32, x);
                *at += 1;
            }
            self.control(t, lfo[i]);
            let mut m = CTRL.min(n - i);
            // Stop short of the next note's start.
            if let Some(x) = notes.get(*at) {
                let k = ((x.start - t) / dt - 0.5).ceil().max(1.0);
                if k < m as f64 {
                    m = k as usize;
                }
            }
            for v in 0..MAXV {
                if self.voices[v].on {
                    self.voice(
                        v,
                        t,
                        dt,
                        &mut l[i..i + m],
                        &mut r[i..i + m],
                        &pf[i..i + m],
                        &lfo[i..i + m],
                    );
                }
            }
            i += m;
        }
        if self.x.crush_bits > 0.0 || self.x.crush_down > 1.0 {
            self.crush.run(l, r, &self.x);
        }
        if self.x.chorus > 0.0 {
            self.chorus.run(l, r, &self.x, self.dt);
        }
        if self.x.echo > 0.0 {
            self.echo.run(l, r, &self.x);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn voice(
        &mut self,
        k: usize,
        t: f64,
        dt: f64,
        l: &mut [f32],
        r: &mut [f32],
        pf: &[f32],
        lfo: &[f32],
    ) {
        let x = self.x;
        let inst = self.inst;
        let d = self.d;
        let dtf = dt as f32;
        let v = &mut self.voices[k];
        let held = (v.end - v.start).max(0.0) as f32;
        let vs = x.velocity.clamp(0.0, 1.0);
        let mut gain = ((1.0 - vs) + vs * v.note.vel * v.note.vel) * 0.5;
        if v.accent {
            gain *= 1.0 + 0.6 * x.accent;
        }
        let fm_on = x.fm > 0.0 || x.fm2 > 0.0;
        let fm_vel = (1.0 - vs) + vs * v.note.vel;
        let sync_env = x.osc2_env != 0.0;
        let (w1, w2) = (inst.wave, d.wave2);
        let (l1, l2) = (x.osc1_level, x.osc2_level);
        let analog = x.analog.clamp(0.0, 1.0);
        // A gentle cubic bend: some 3rd harmonic on loud parts, the level
        // all but unchanged.
        let sat = 0.08 * analog;
        // Air's high-pass (two one-pole stages near 5 kHz) and level.
        let air_a = 1.0 / (1.0 + TAU * 5000.0 * dtf);
        let air_g = x.air.clamp(0.0, 1.0);
        // Low cut's one-pole high-pass (off at 0).
        let lc_on = x.low_cut > 0.0;
        let lc_a = 1.0 / (1.0 + TAU * x.low_cut.clamp(1.0, 0.4 / dtf) * dtf);
        for i in 0..l.len() {
            let tl = (t - v.start + dt * i as f64) as f32;
            let env = if x.env_curve > 0.0 {
                curved_envelope(&inst, x.env_curve, tl, held)
            } else {
                envelope(&inst, tl, held)
            };
            if env <= 0.0 && tl > held {
                continue;
            }
            v.log_f += (v.target - v.log_f) * d.glide_k;
            let f = (v.log_f + v.ap).exp2() * pf[i];
            let pw = (x.pw + x.lfo_pwm * lfo[i]).clamp(0.05, 0.95);
            let r2 = if sync_env {
                let fe = adsr(x.f_attack, x.f_decay, x.f_sustain, x.f_release, tl, held);
                d.r2 * v.ap2 * (x.osc2_env * fe / 12.0).exp2()
            } else {
                d.r2 * v.ap2
            };
            let fm_env = if fm_on {
                fm_vel * (-tl / x.fm_decay.max(0.01)).exp() / TAU
            } else {
                0.0
            };
            let (fm_i, fm2_i) = (x.fm * fm_env, x.fm2 * fm_env);
            let (mut sl, mut sr) = (0.0f32, 0.0f32);
            for u in 0..d.uni_n {
                let fu = f * d.uni[u];
                let inc1 = (fu * d.r1 * dtf).min(0.49);
                let mut p1 = v.ph1[u];
                // The modulator's swing (oscillator 2 takes it too, at its
                // own amount).
                let mut ms = 0.0;
                if fm_on {
                    let incm = (fu * d.r1 * x.fm_ratio * dtf).min(0.49);
                    ms = (TAU * v.phm[u]).sin();
                    p1 = (p1 + ms * fm_i).rem_euclid(1.0);
                    v.phm[u] = wrap(v.phm[u] + incm);
                }
                let o1 = wave(w1, p1, inc1, pw);
                let o2 = if d.osc2_same {
                    o1
                } else {
                    let inc2 = (fu * r2 * dtf).min(0.49);
                    let p2m = if fm2_i != 0.0 {
                        (v.ph2[u] + ms * fm2_i).rem_euclid(1.0)
                    } else {
                        v.ph2[u]
                    };
                    let o = wave(w2, p2m, inc2, pw);
                    let mut p2 = v.ph2[u] + inc2;
                    if x.sync && v.ph1[u] + inc1 >= 1.0 {
                        // Restart with oscillator 1's new cycle.
                        let frac = (v.ph1[u] + inc1 - 1.0) / inc1.max(1e-9);
                        p2 = frac * inc2;
                    }
                    v.ph2[u] = wrap(p2);
                    o
                };
                v.ph1[u] = wrap(v.ph1[u] + inc1);
                let mut s = (l1 * o1 + l2 * o2) * 0.5;
                if u == 0 {
                    if x.sub > 0.0 {
                        let incs = (f * d.r1 * 0.5 * dtf).min(0.49);
                        s += x.sub * 0.5 * wave(Wave::Square, v.sub, incs, 0.5);
                        v.sub = wrap(v.sub + incs);
                    }
                    if x.noise > 0.0 {
                        v.noise ^= v.noise << 13;
                        v.noise ^= v.noise >> 17;
                        v.noise ^= v.noise << 5;
                        s += x.noise * 0.5 * (v.noise as f32 / u32::MAX as f32 * 2.0 - 1.0);
                    }
                    if analog > 0.0 {
                        // A faint noise floor, and the circuit's soft
                        // saturation into the filter.
                        s += analog * 0.003 * v.rand();
                        let c = s.clamp(-1.5, 1.5);
                        s = c - sat * c * c * c;
                    }
                }
                if d.stereo {
                    sl += s * d.pan_l[u];
                    sr += s * d.pan_r[u];
                } else {
                    sl += s;
                }
            }
            if lc_on {
                let h = &mut v.lc;
                h[0][1] = lc_a * (h[0][1] + sl - h[0][0]);
                h[0][0] = sl;
                sl = h[0][1];
                if d.stereo {
                    h[1][1] = lc_a * (h[1][1] + sr - h[1][0]);
                    h[1][0] = sr;
                    sr = h[1][1];
                }
                for y in h.iter_mut().flatten() {
                    if y.abs() < 1e-20 {
                        *y = 0.0;
                    }
                }
            }
            let mut g = env * gain * d.uni_gain * v.again;
            if x.lfo_amp > 0.0 {
                g *= 1.0 - x.lfo_amp.min(1.0) * 0.5 * (1.0 - lfo[i]);
            }
            if d.stereo {
                let a = filt(
                    &v.co,
                    &mut v.flt[0],
                    sl,
                    x.filter_type,
                    x.filter_kind,
                    x.drive,
                );
                let b = filt(
                    &v.co,
                    &mut v.flt[1],
                    sr,
                    x.filter_type,
                    x.filter_kind,
                    x.drive,
                );
                l[i] += a * g * v.note.pl;
                r[i] += b * g * v.note.pr;
            } else {
                let a = filt(
                    &v.co,
                    &mut v.flt[0],
                    sl,
                    x.filter_type,
                    x.filter_kind,
                    x.drive,
                ) * g;
                l[i] += a * v.note.pl;
                r[i] += a * v.note.pr;
            }
            if air_g > 0.0 {
                for c in 0..2 {
                    let w = v.rand();
                    let h = &mut v.air[c];
                    h[1] = air_a * (h[1] + w - h[0]);
                    h[0] = w;
                    h[3] = air_a * (h[3] + h[1] - h[2]);
                    h[2] = h[1];
                }
                let k = g * air_g;
                l[i] += v.air[0][3] * k * v.note.pl;
                r[i] += v.air[1][3] * k * v.note.pr;
            }
        }
    }
}

#[cfg(test)]
mod curve_tests {
    use super::*;

    #[test]
    fn a_curved_decay_falls_faster_then_tails_off_and_ends_together() {
        let inst = Instrument {
            attack: 0.01,
            decay: 2.0,
            sustain: 0.0,
            release: 0.5,
            ..Instrument::default()
        };
        let line = |t: f32| envelope(&inst, t, 10.0);
        let curve = |t: f32| curved_envelope(&inst, 0.67, t, 10.0);
        // The same peak and the same end; well under the line midway.
        assert_eq!(curve(0.01), line(0.01));
        assert!(curve(1.0) < line(1.0) * 0.3);
        assert!(curve(2.02) == 0.0 && line(2.02) == 0.0);
        // Released early: also falls on the curve, from where it was.
        let rel = curved_envelope(&inst, 0.67, 0.75, 0.5);
        assert!(rel > 0.0 && rel < envelope(&inst, 0.75, 0.5));
    }

    #[test]
    fn low_cut_thins_the_fundamental_and_keeps_the_top() {
        use crate::synth::{note, Synth};
        // A held saw at 110 Hz, its level at harmonic `h`.
        let level = |low_cut: f32, h: f32| {
            let mut inst = Instrument {
                cutoff: 18_000.0,
                resonance: 0.0,
                sustain: 1.0,
                ..Instrument::default()
            };
            inst.ext.osc2_level = 0.0;
            inst.ext.low_cut = low_cut;
            let rate = 48_000;
            let mut s = Synth::new(inst, vec![note(0.0, 1.0, 45, 100, 0.0)], rate);
            let n = 24_000;
            let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
            s.render(0.0, 1.0 / rate as f64, &mut l, &mut r);
            let x = &l[12_000..];
            let w = std::f32::consts::TAU * 110.0 * h / rate as f32;
            let (c, sn) = x.iter().enumerate().fold((0.0, 0.0), |(c, s), (k, v)| {
                (c + v * (w * k as f32).cos(), s + v * (w * k as f32).sin())
            });
            (c * c + sn * sn).sqrt()
        };
        // Off by default, so older sessions sound as before.
        assert_eq!(af2_core::synth_model::SynthControls::default().low_cut, 0.0);
        // At 2 kHz: the fundamental falls by some 25 dB, the 30th
        // harmonic (3.3 kHz) by under 3 dB.
        assert!(level(2000.0, 1.0) < level(0.0, 1.0) * 0.08);
        assert!(level(2000.0, 30.0) > level(0.0, 30.0) * 0.7);
    }
}

#[inline]
fn wrap(p: f32) -> f32 {
    if p >= 1.0 {
        p - 1.0
    } else {
        p
    }
}

/// The amp envelope with curved decay and release (`curve` 0..1: the
/// falling parts as (1 - x)^(1 + 3 curve)); the attack stays a line.
pub(crate) fn curved_envelope(i: &Instrument, curve: f32, t: f32, held: f32) -> f32 {
    let p = 1.0 + 3.0 * curve.clamp(0.0, 1.0);
    let held_level = |t: f32| -> f32 {
        let a = i.attack.max(0.0005);
        let d = i.decay.max(0.001);
        if t < a {
            t / a
        } else if t < a + d {
            i.sustain + (1.0 - i.sustain) * (1.0 - (t - a) / d).powf(p)
        } else {
            i.sustain
        }
    };
    if t <= held {
        held_level(t)
    } else {
        let x = (t - held) / i.release.max(0.001);
        if x >= 1.0 {
            0.0
        } else {
            held_level(held) * (1.0 - x).powf(p)
        }
    }
}

/// ADSR level `t` seconds into a note held `held` seconds (linear, the
/// release from wherever it was).
pub(crate) fn adsr(a: f32, d: f32, s: f32, r: f32, t: f32, held: f32) -> f32 {
    let lvl = |t: f32| -> f32 {
        let a = a.max(0.0005);
        let d = d.max(0.001);
        if t < a {
            t / a
        } else if t < a + d {
            1.0 - (1.0 - s) * (t - a) / d
        } else {
            s
        }
    };
    if t <= held {
        lvl(t)
    } else {
        let x = (t - held) / r.max(0.001);
        if x >= 1.0 {
            0.0
        } else {
            lvl(held) * (1.0 - x)
        }
    }
}

fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// One band-limited oscillator sample at phase `ph` (0..1).
#[inline]
pub(crate) fn wave(w: Wave, ph: f32, inc: f32, pw: f32) -> f32 {
    match w {
        Wave::Sine => (TAU * ph).sin(),
        Wave::Saw => 2.0 * ph - 1.0 - poly_blep(ph, inc),
        Wave::Square => {
            let mut v = if ph < 0.5 { 1.0 } else { -1.0 };
            v += poly_blep(ph, inc);
            v -= poly_blep((ph + 0.5).fract(), inc);
            v
        }
        Wave::Pulse => {
            let mut v = if ph < pw { 1.0 } else { -1.0 };
            v += poly_blep(ph, inc);
            v -= poly_blep((ph + 1.0 - pw).fract(), inc);
            // Without the offset a narrow pulse carries.
            v - (2.0 * pw - 1.0)
        }
        Wave::Triangle => 1.0 - 4.0 * (ph - 0.5).abs(),
    }
}

/// The LFO's value (-1..1) at phase `ph`; `sh` the held random level.
pub(crate) fn lfo_wave(s: LfoShape, ph: f32, sh: f32) -> f32 {
    match s {
        LfoShape::Sine => (TAU * ph).sin(),
        LfoShape::Triangle => 1.0 - 4.0 * (ph - 0.5).abs(),
        LfoShape::Square => {
            if ph < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        LfoShape::Saw => 1.0 - 2.0 * ph,
        LfoShape::SampleHold => sh,
    }
}

fn tune(cut: f32, res: f32, kind: FilterKind, rate: f32) -> Coefs {
    let g = (PI * cut / rate).tan();
    let res = res.clamp(0.0, 1.0);
    let mut c = Coefs::default();
    match kind {
        FilterKind::Classic => {
            c.k = 2.0 - 1.9 * res;
            c.a1 = 1.0 / (1.0 + g * (g + c.k));
            c.a2 = g * c.a1;
            c.a3 = g * c.a2;
        }
        FilterKind::Ladder => {
            c.lg = g / (1.0 + g);
            c.lk = 3.96 * res;
            c.comp = 1.0 + 0.6 * c.lk;
        }
    }
    c
}

/// A cheap tanh (exact enough for saturation, and bounded).
#[inline]
fn soft(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

#[inline]
fn filt(c: &Coefs, st: &mut FState, x: f32, ty: FilterType, kind: FilterKind, drive: f32) -> f32 {
    match kind {
        FilterKind::Classic => {
            let s = &mut st.s;
            let v3 = x - s[1];
            let v1 = c.a1 * s[0] + c.a2 * v3;
            let v2 = s[1] + c.a2 * s[0] + c.a3 * v3;
            s[0] = 2.0 * v1 - s[0];
            s[1] = 2.0 * v2 - s[1];
            match ty {
                FilterType::LowPass => v2,
                FilterType::BandPass => v1,
                FilterType::HighPass => x - c.k * v1 - v2,
            }
        }
        FilterKind::Ladder => {
            let x = if drive > 0.0 {
                let dg = 1.0 + 4.0 * drive;
                soft(x * dg) / soft(dg).max(0.5) * (1.0 + 0.5 * drive)
            } else {
                x
            };
            let g = c.lg;
            let b = 1.0 - g;
            let s = &mut st.s;
            let sig = g * g * g * b * s[0] + g * g * b * s[1] + g * b * s[2] + b * s[3];
            let g4 = g * g * g * g;
            let u = soft((x - c.lk * sig) / (1.0 + c.lk * g4));
            let mut y = [0.0f32; 4];
            let mut inp = u;
            for k in 0..4 {
                let v = (inp - s[k]) * g;
                y[k] = v + s[k];
                s[k] = y[k] + v;
                inp = y[k];
            }
            // Keep denormals out of a dying tail.
            for v in s.iter_mut() {
                if v.abs() < 1e-20 {
                    *v = 0.0;
                }
            }
            let out = match ty {
                FilterType::LowPass => y[3],
                FilterType::BandPass => 4.0 * (y[1] - 2.0 * y[2] + y[3]),
                FilterType::HighPass => u - 4.0 * y[0] + 6.0 * y[1] - 4.0 * y[2] + y[3],
            };
            out * c.comp
        }
    }
}

/// A bit-crusher: fewer levels (`crush_bits`) and each sample held
/// `crush_down` times (a lower sample rate, aliasing and all).
#[derive(Debug, Clone, Copy, Default)]
struct Crush {
    hold: [f32; 2],
    ph: f32,
}

impl Crush {
    fn run(&mut self, l: &mut [f32], r: &mut [f32], x: &SynthControls) {
        let step = 1.0 / x.crush_down.clamp(1.0, 32.0);
        let levels = if x.crush_bits > 0.0 {
            2f32.powf(x.crush_bits.clamp(1.0, 16.0) - 1.0)
        } else {
            0.0
        };
        for i in 0..l.len() {
            self.ph += step;
            if self.ph >= 1.0 - 1e-6 {
                self.ph -= 1.0;
                let q = |v: f32| {
                    if levels > 0.0 {
                        (v * levels).round() / levels
                    } else {
                        v
                    }
                };
                self.hold = [q(l[i]), q(r[i])];
            }
            l[i] = self.hold[0];
            r[i] = self.hold[1];
        }
    }
}

/// A ping-pong echo: the left repeats into the right and back, each
/// repeat a little darker.
struct Echo {
    buf: [Vec<f32>; 2],
    pos: usize,
    lp: [f32; 2],
    rate: f32,
}

impl Echo {
    fn new(rate: f32) -> Echo {
        let n = (rate * ECHO_MAX) as usize + 4;
        Echo {
            buf: [vec![0.0; n], vec![0.0; n]],
            pos: 0,
            lp: [0.0; 2],
            rate,
        }
    }

    fn clear(&mut self) {
        for b in &mut self.buf {
            b.fill(0.0);
        }
        self.lp = [0.0; 2];
    }

    fn run(&mut self, l: &mut [f32], r: &mut [f32], x: &SynthControls) {
        let len = self.buf[0].len();
        let dly = ((x.echo_time.clamp(0.02, ECHO_MAX) * self.rate) as usize).clamp(1, len - 1);
        let fb = x.echo_feedback.clamp(0.0, 0.9);
        let mix = x.echo.clamp(0.0, 1.0);
        // A gentle one-pole low-pass in the loop (about 7 kHz at 48 kHz).
        let k = 0.6;
        for i in 0..l.len() {
            let rp = (self.pos + len - dly) % len;
            let (el, er) = (self.buf[0][rp], self.buf[1][rp]);
            let ins = [l[i], r[i]];
            let mono = 0.5 * (ins[0] + ins[1]);
            // Left takes the input and the right's repeats; right the left's.
            let wl = mono + fb * er;
            let wr = fb * el;
            self.lp[0] += (wl - self.lp[0]) * k;
            self.lp[1] += (wr - self.lp[1]) * k;
            for (c, v) in self.lp.iter_mut().enumerate() {
                if v.abs() < 1e-20 {
                    *v = 0.0;
                }
                self.buf[c][self.pos] = *v;
            }
            l[i] = ins[0] + el * mix;
            r[i] = ins[1] + er * mix;
            self.pos = (self.pos + 1) % len;
        }
    }
}

/// A stereo chorus: two short delays swept by a triangle in opposite
/// directions.
struct Chorus {
    buf: [Vec<f32>; 2],
    pos: usize,
    ph: f32,
    rate: f32,
}

impl Chorus {
    fn new(rate: f32) -> Chorus {
        let n = (rate * CHORUS_MAX) as usize + 4;
        Chorus {
            buf: [vec![0.0; n], vec![0.0; n]],
            pos: 0,
            ph: 0.0,
            rate,
        }
    }

    fn clear(&mut self) {
        for b in &mut self.buf {
            b.fill(0.0);
        }
    }

    fn run(&mut self, l: &mut [f32], r: &mut [f32], x: &SynthControls, dt: f32) {
        let len = self.buf[0].len();
        let mix = x.chorus.clamp(0.0, 1.0);
        let base = 0.0035 * self.rate;
        let swing = (0.0005 + 0.0045 * x.chorus_depth.clamp(0.0, 1.0)) * self.rate;
        let inc = x.chorus_rate.clamp(0.01, 10.0) * dt;
        for i in 0..l.len() {
            let tri = 1.0 - 4.0 * (self.ph - 0.5).abs();
            self.ph = wrap(self.ph + inc);
            let ins = [l[i], r[i]];
            self.buf[0][self.pos] = ins[0];
            self.buf[1][self.pos] = ins[1];
            let mut wet = [0.0f32; 2];
            for (c, w) in wet.iter_mut().enumerate() {
                let dly =
                    (base + swing * if c == 0 { tri } else { -tri }).clamp(1.0, len as f32 - 2.0);
                let rp = self.pos as f32 - dly + len as f32;
                let i0 = rp.floor();
                let fr = rp - i0;
                let a = self.buf[c][i0 as usize % len];
                let b = self.buf[c][(i0 as usize + 1) % len];
                *w = a + (b - a) * fr;
            }
            l[i] = ins[0] * (1.0 - 0.35 * mix) + wet[0] * 0.75 * mix;
            r[i] = ins[1] * (1.0 - 0.35 * mix) + wet[1] * 0.75 * mix;
            self.pos = (self.pos + 1) % len;
        }
    }
}

impl Engine {
    /// After a jump to `t0`: everything stops, and the clip notes
    /// sounding there start again at the level their envelopes have
    /// reached.
    pub(crate) fn seek(&mut self, t0: f64, notes: &[Note], at: &mut usize) {
        self.clear();
        *at = notes.partition_point(|n| n.start < t0);
        let rel = self.d.release;
        for (k, n) in notes[..*at].iter().enumerate() {
            if n.end + rel > t0 {
                self.note_on(t0, n.start, k as u32, *n);
            }
        }
    }
}

/// Property and fuzz tests over the built-in synth: every model, chords
/// at several velocities, rates and voice counts, live keys, and every
/// control pushed to its ends and to random values. No NaN, no stuck
/// note after release, levels within a sane range, tails to true zero.
/// Every random choice comes from a fixed seed.
#[cfg(test)]
mod synth_fuzz_tests {
    use super::*;
    use crate::synth::{note, Synth};
    use af2_core::synth_model::SynthModel;

    /// Whether the processor did arithmetic on a denormal number since the
    /// flags were last cleared (x86's sticky MXCSR "denormal operand" flag,
    /// for f32 and f64 alike): sees a memory stuck in denormals even when
    /// the sound that comes out is not. Elsewhere it reports nothing.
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

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn unit(&mut self) -> f32 {
            (self.next() >> 40) as f32 / (1u64 << 24) as f32
        }
        fn pick<T: Copy>(&mut self, v: &[T]) -> T {
            v[(self.next() % v.len() as u64) as usize]
        }
    }

    const RATES: [u32; 6] = [22_050, 44_100, 48_000, 64_000, 96_000, 192_000];

    /// Renders `secs` from `t0` in blocks of changing size; the peak.
    fn play(s: &mut Synth, rate: u32, t0: f64, secs: f64, sizes: &[usize]) -> (f32, bool, usize) {
        let dt = 1.0 / rate as f64;
        let total = (secs * rate as f64) as usize;
        let (mut l, mut r) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
        let (mut done, mut k, mut peak, mut finite, mut sub) = (0, 0, 0.0f32, true, 0);
        while done < total {
            let n = sizes[k % sizes.len()].min(total - done).max(1);
            k += 1;
            l[..n].fill(0.0);
            r[..n].fill(0.0);
            s.render(t0 + done as f64 * dt, dt, &mut l[..n], &mut r[..n]);
            for v in l[..n].iter().chain(&r[..n]) {
                finite &= v.is_finite();
                peak = peak.max(v.abs());
                sub += v.is_subnormal() as usize;
            }
            done += n;
        }
        (peak, finite, sub)
    }

    /// A four-note chord at `vel`, held half a second from 0.1 s.
    fn chord(vel: u8) -> Vec<crate::synth::Note> {
        [48u8, 55, 60, 64]
            .iter()
            .enumerate()
            .map(|(k, p)| note(0.1, 0.6, *p, vel, k as f32 * 0.5 - 0.75))
            .collect()
    }

    /// The longest the instrument may sound after its keys come up: the
    /// release, the effects' tails, a little slack.
    fn tail(inst: &Instrument) -> f64 {
        let x = inst.ext;
        let mut t = inst.release.max(0.001) as f64 + 0.1;
        if x.echo > 0.0 {
            // Repeats falling by the feedback each time, from full scale
            // to under -100 dB, the loop's low-pass helping.
            let fb = x.echo_feedback.clamp(0.0, 0.9).max(0.05) as f64;
            let repeats = (-100.0 / (20.0 * fb.log10())).ceil();
            t += repeats * x.echo_time.clamp(0.02, ECHO_MAX) as f64;
        }
        if x.chorus > 0.0 {
            t += CHORUS_MAX as f64;
        }
        t
    }

    #[test]
    fn every_synth_model_plays_chords_cleanly_and_stops() {
        let mut problems = Vec::new();
        for model in SynthModel::ALL {
            for (ri, &rate) in RATES.iter().enumerate() {
                for voices in [1u8, 4, 16] {
                    for vel in [1u8, 64, 127] {
                        let mut inst = model.preset();
                        inst.ext.voices = voices;
                        let mut s = Synth::new(inst, chord(vel), rate);
                        let sizes = [[1usize, 32, 480, 4096][ri % 4], 77];
                        let (peak, finite, _) = play(&mut s, rate, 0.0, 0.7, &sizes);
                        let what = format!("{model:?} {rate} Hz {voices} voices vel {vel}");
                        if !finite {
                            problems.push(format!("{what}: NaN"));
                        }
                        // A chord of four at full velocity: well under +12
                        // dBFS; even the softest note is heard.
                        if peak > 4.0 {
                            problems.push(format!("{what}: peak {peak}"));
                        }
                        // Velocity 1 plays some 90 dB down, by design.
                        if peak < if vel == 1 { 1e-6 } else { 1e-4 } {
                            problems.push(format!("{what}: silent ({peak})"));
                        }
                        // After the keys come up and the tail has gone: silence.
                        let after = tail(&inst);
                        let _ = play(&mut s, rate, 0.7, after, &sizes);
                        denormal_watch::clear();
                        let (rest, _, sub) = play(&mut s, rate, 0.7 + after, 0.3, &sizes);
                        if denormal_watch::touched() && !inst.is_classic() {
                            problems
                                .push(format!("{what}: computing with denormals after release"));
                        }
                        if rest > 1e-4 {
                            problems
                                .push(format!("{what}: still {rest} {after:.1} s after release"));
                        }
                        // The untouched instrument plays through the original
                        // engine (synth.rs), whose output filter keeps no
                        // guard against denormals: left to that engine.
                        if sub > 0 && !inst.is_classic() {
                            problems.push(format!("{what}: {sub} denormals after release"));
                        }
                    }
                }
            }
        }
        assert!(
            problems.is_empty(),
            "{} problems\n{}",
            problems.len(),
            problems.join("\n")
        );
    }

    #[test]
    fn keys_played_by_hand_all_stop() {
        let mut problems = Vec::new();
        for model in SynthModel::ALL {
            for &rate in &[22_050u32, 48_000, 192_000] {
                let inst = model.preset();
                let mut s = Synth::live(inst, rate);
                let dt = 1.0 / rate as f64;
                let (mut l, mut r) = (vec![0.0f32; 480], vec![0.0f32; 480]);
                let mut t = 0.0;
                // More keys than voices, pressed and let go in a tangle;
                // some let go twice, one never let go until all-off.
                let key = |k: u32| (36 + (k * 7) % 48) as u8;
                for k in 0..40u32 {
                    s.key_on(t, key(k), (1 + (k * 37) % 127) as u8, 0.0);
                    s.render(t, dt, &mut l, &mut r);
                    t += 480.0 * dt;
                    if k % 3 == 0 {
                        s.key_off(t, key(k));
                        s.key_off(t, key(k));
                    }
                }
                for k in 0..40u32 {
                    s.key_off(t, key(k));
                }
                s.keys_off(t);
                let after = tail(&inst);
                let (_, finite, _) = play(&mut s, rate, t, after, &[480]);
                let (rest, _, _) = play(&mut s, rate, t + after, 0.3, &[480]);
                if !finite || rest > 1e-4 {
                    problems.push(format!(
                        "{model:?} {rate}: finite {finite}, still {rest} after all keys up"
                    ));
                }
            }
        }
        assert!(
            problems.is_empty(),
            "{} problems\n{}",
            problems.len(),
            problems.join("\n")
        );
    }

    fn random_controls(rng: &mut Rng, extreme: bool) -> Instrument {
        let u = |rng: &mut Rng, lo: f32, hi: f32| {
            if extreme {
                if rng.next() % 2 == 0 {
                    lo
                } else {
                    hi
                }
            } else {
                lo + (hi - lo) * rng.unit()
            }
        };
        let mut i = Instrument {
            wave: rng.pick(&[
                Wave::Sine,
                Wave::Triangle,
                Wave::Saw,
                Wave::Square,
                Wave::Pulse,
            ]),
            detune: u(rng, -100.0, 100.0),
            attack: u(rng, 0.0, 2.0),
            decay: u(rng, 0.0, 4.0),
            sustain: u(rng, 0.0, 1.0),
            release: u(rng, 0.0, 3.0),
            cutoff: u(rng, 20.0, 20_000.0),
            resonance: u(rng, 0.0, 1.0),
            gain_db: u(rng, -24.0, 6.0),
            ..Instrument::default()
        };
        let x = &mut i.ext;
        x.osc1_octave = rng.pick(&[-3, 0, 3]);
        x.osc1_semi = rng.pick(&[-12, 0, 12]);
        x.osc1_fine = u(rng, -100.0, 100.0);
        x.osc1_level = u(rng, 0.0, 1.0);
        x.osc2_wave = rng.pick(&[None, Some(Wave::Sine), Some(Wave::Pulse), Some(Wave::Saw)]);
        x.osc2_octave = rng.pick(&[-3, 0, 3]);
        x.osc2_semi = rng.pick(&[-12, 0, 7]);
        x.osc2_level = u(rng, 0.0, 1.0);
        x.osc2_env = u(rng, -48.0, 48.0);
        x.sync = rng.next() % 2 == 0;
        x.pw = u(rng, 0.05, 0.95);
        x.sub = u(rng, 0.0, 1.0);
        x.noise = u(rng, 0.0, 1.0);
        x.air = u(rng, 0.0, 1.0);
        x.fm = u(rng, 0.0, 10.0);
        x.fm_ratio = u(rng, 0.25, 16.0);
        x.fm2 = u(rng, 0.0, 10.0);
        x.fm_decay = u(rng, 0.0, 10.0);
        x.filter_type = rng.pick(&[
            FilterType::LowPass,
            FilterType::HighPass,
            FilterType::BandPass,
        ]);
        x.filter_kind = rng.pick(&[FilterKind::Classic, FilterKind::Ladder]);
        x.drive = u(rng, 0.0, 1.0);
        x.key_track = u(rng, 0.0, 2.0);
        x.filter_env = u(rng, -6.0, 6.0);
        x.vel_filter = u(rng, 0.0, 4.0);
        x.f_attack = u(rng, 0.0, 2.0);
        x.f_decay = u(rng, 0.0, 4.0);
        x.f_sustain = u(rng, 0.0, 1.0);
        x.f_release = u(rng, 0.0, 4.0);
        x.lfo_shape = rng.pick(&[
            LfoShape::Sine,
            LfoShape::Triangle,
            LfoShape::Square,
            LfoShape::Saw,
            LfoShape::SampleHold,
        ]);
        x.lfo_rate = u(rng, 0.01, 50.0);
        x.lfo_depth = u(rng, 0.0, 1.0);
        x.lfo_pitch = u(rng, 0.0, 24.0);
        x.lfo_filter = u(rng, 0.0, 6.0);
        x.lfo_pwm = u(rng, 0.0, 0.45);
        x.lfo_amp = u(rng, 0.0, 1.0);
        x.glide = u(rng, 0.0, 2.0);
        x.mode = rng.pick(&[VoiceMode::Poly, VoiceMode::Mono, VoiceMode::Legato]);
        x.voices = rng.pick(&[1, 2, 8, 16]);
        x.unison = rng.pick(&[1, 3, 5]);
        x.spread = u(rng, 0.0, 100.0);
        x.width = u(rng, 0.0, 1.0);
        x.velocity = u(rng, 0.0, 1.0);
        x.env_curve = u(rng, 0.0, 1.0);
        x.accent = u(rng, 0.0, 1.0);
        x.chorus = u(rng, 0.0, 1.0);
        x.chorus_rate = u(rng, 0.01, 10.0);
        x.chorus_depth = u(rng, 0.0, 1.0);
        x.analog = u(rng, 0.0, 1.0);
        x.crush_bits = rng.pick(&[0.0, 1.0, 8.0, 16.0]);
        x.crush_down = u(rng, 1.0, 32.0);
        x.echo = u(rng, 0.0, 1.0);
        x.echo_time = u(rng, 0.02, 2.0);
        x.echo_feedback = u(rng, 0.0, 0.9);
        i
    }

    #[test]
    fn any_synth_settings_stay_finite_bounded_and_stop() {
        let mut rng = Rng(0x5eed_1234_abcd_ef01);
        let mut problems = Vec::new();
        for round in 0..120 {
            let inst = random_controls(&mut rng, round % 3 == 0);
            let rate = RATES[round % RATES.len()];
            // Accents, the loop and stacks can add up; still bounded.
            let mut s = Synth::new(inst, chord((1 + (round * 41) % 127) as u8), rate);
            let held = 0.7 + inst.attack.max(0.0) as f64 + inst.decay.max(0.0) as f64 * 0.2;
            let (peak, finite, _) = play(&mut s, rate, 0.0, held.min(3.0), &[480, 1, 4096, 33]);
            let what = format!("round {round} {rate} Hz {inst:?}");
            if !finite || peak > 16.0 {
                problems.push(format!("{what}: finite {finite} peak {peak}"));
                continue;
            }
            let t = held.min(3.0);
            let after =
                tail(&inst).max(0.0) + inst.attack.max(0.0) as f64 + inst.decay.max(0.0) as f64;
            let _ = play(&mut s, rate, t, after, &[4096]);
            denormal_watch::clear();
            let (rest, finite, sub) = play(&mut s, rate, t + after, 0.3, &[4096]);
            if denormal_watch::touched() && !inst.is_classic() {
                problems.push(format!("{what}: computing with denormals after release"));
            }
            if !finite || rest > 1e-4 || (sub > 0 && !inst.is_classic()) {
                problems.push(format!(
                    "{what}: after release finite {finite}, still {rest}, {sub} denormals"
                ));
            }
        }
        assert!(
            problems.is_empty(),
            "{} problems\n{}",
            problems.len(),
            problems.join("\n")
        );
    }

    #[test]
    fn a_synth_reset_mid_chord_falls_silent() {
        for model in SynthModel::ALL {
            let inst = model.preset();
            let mut s = Synth::new(inst, chord(100), 48_000);
            let _ = play(&mut s, 48_000, 0.0, 0.3, &[480]);
            s.reset();
            // Played on from past the chord: nothing left sounding.
            let (rest, finite, _) = play(&mut s, 48_000, 5.0 + tail(&inst), 0.2, &[480]);
            assert!(finite && rest < 1e-4, "{model:?}: {rest}");
        }
    }
}

/// Timing of the synth's models (run by hand, release):
/// `cargo test --release -p af2-engine synth_bench -- --ignored --nocapture`.
#[cfg(test)]
mod synth_bench {
    use crate::synth::{note, Synth};
    use af2_core::synth_model::SynthModel;

    #[test]
    #[ignore]
    fn synth_bench_models() {
        let rate = 48_000u32;
        let dt = 1.0 / rate as f64;
        for model in SynthModel::ALL {
            let notes: Vec<_> = (0..40)
                .flat_map(|k| {
                    let t = k as f64 * 0.25;
                    [48u8, 55, 60, 64].map(|p| note(t, t + 0.5, p, 100, 0.0))
                })
                .collect();
            let mut best = f64::MAX;
            for _ in 0..3 {
                let mut s = Synth::new(model.preset(), notes.clone(), rate);
                let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
                let t0 = std::time::Instant::now();
                for b in 0..(rate as usize * 10 / 512) {
                    l.fill(0.0);
                    r.fill(0.0);
                    s.render(b as f64 * 512.0 * dt, dt, &mut l, &mut r);
                    std::hint::black_box(&l);
                }
                best = best.min(t0.elapsed().as_secs_f64());
            }
            eprintln!(
                "{:<14} {:7.1} ms per 10 s",
                format!("{model:?}"),
                best * 1000.0
            );
        }
    }
}
