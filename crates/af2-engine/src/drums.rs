// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! AF2 Drums, the built-in drum instrument: General MIDI drum notes in, a
//! stereo kit out. Each hit is synthesized from its piece's recipe (see
//! `drum_kits.rs`); nothing is sampled. A kit preset picks the kit, and
//! each piece group (kick, snare, hats, toms, cymbals, percussion) can
//! come from another kit at its own level and tuning (mix and match).
//!
//! - Hits are one-shots: a note's length does not matter, only its start.
//! - A hit in a choke group cuts off whatever else in its group sounds
//!   (closed and pedal hat over the open hat; mute cuica, triangle and
//!   short whistle over their open ones).
//! - Velocity sets the level and the brightness (softer hits are darker,
//!   with less click and a smaller pitch sweep).
//! - Every hit is a little different in pitch, tone, level and length
//!   (seeded by the note, so a clip renders the same every time).
//! - Each kit's bus gives its pieces their character: a short room for
//!   the bedroom kit; gentle tape saturation, wow, band limiting and a
//!   soft hiss and crackle for the lo-fi one (dusty sampled drums, with
//!   no bit or sample-rate reduction). A piece goes through the bus of
//!   the kit it comes from, so a mixed kit keeps each piece's sound; a
//!   bus runs only while its pieces play, and the noise fades out after.
//!
//! Every hit fades out by its piece's length, and the bus goes quiet a
//! few seconds after the last hit, so tails always end. Nothing allocates
//! while playing.

use std::f32::consts::{PI, TAU};

use af2_core::drums::{choke_group, DrumKit, DrumMix};

use crate::drum_kits::{piece_in, Piece};
use crate::synth::Note;

/// Hits sounding at once; the oldest gives way past this.
pub const MAX_HITS: usize = 64;
/// The longest a hit sounds (seconds).
const MAX_LEN: f32 = 4.0;
/// The bus keeps running this long after the last hit (seconds).
const BUS_TAIL: f32 = 1.5;
/// The longest a hit can be heard, with the bus's tail after it
/// (seconds): silence, exactly, after this.
pub const TAIL: f64 = MAX_LEN as f64 + BUS_TAIL as f64 + 0.1;
/// Samples worked out at once.
const CHUNK: usize = 512;
/// How long a cut-off hit takes to die away (T60, seconds).
const CHOKE_T60: f32 = 0.03;
/// A clap's quick bursts die this fast (T60, seconds).
const BURST_T60: f32 = 0.035;
/// The fade at the end of a piece's length (seconds).
const END_FADE: f32 = 0.02;

/// Coefficient for an exponential fall of 60 dB over `t60` seconds.
fn fall(t60: f32, rate: f32) -> f32 {
    if t60 <= 0.0 {
        0.0
    } else {
        (-6.907_755 / (t60 * rate)).exp()
    }
}

/// One-pole low-pass coefficient (1 = no filtering).
fn one_pole(fc: f32, rate: f32) -> f32 {
    if fc >= rate * 0.45 {
        1.0
    } else {
        1.0 - (-TAU * fc.max(1.0) / rate).exp()
    }
}

/// Soft saturation, close to tanh, bounded to ±1.
#[inline]
fn sat(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

#[inline]
fn flush(x: f32) -> f32 {
    if x.abs() < 1e-15 {
        0.0
    } else {
        x
    }
}

/// White noise, -1..1 (xorshift).
#[derive(Debug, Clone, Copy)]
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Rng {
        // Mix the seed so nearby seeds start far apart.
        let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
        x ^= x >> 16;
        x = x.wrapping_mul(0x7FEB_352D);
        x ^= x >> 15;
        Rng(x | 1)
    }

    #[inline]
    fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }

    /// 0..1.
    #[inline]
    fn unit(&mut self) -> f32 {
        self.next() * 0.5 + 0.5
    }
}

/// A state-variable filter (trapezoidal), low-, band- and high-pass at
/// once.
#[derive(Debug, Clone, Copy, Default)]
struct Svf {
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    ic1: f32,
    ic2: f32,
}

impl Svf {
    fn new(f: f32, q: f32, rate: f32) -> Svf {
        let f = f.clamp(20.0, rate * 0.45);
        let g = (PI * f / rate).tan();
        let k = 1.0 / q.max(0.1);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Svf {
            k,
            a1,
            a2,
            a3: g * a2,
            ic1: 0.0,
            ic2: 0.0,
        }
    }

    /// (low, band normalised to unity peak, high).
    #[inline]
    fn run(&mut self, x: f32) -> (f32, f32, f32) {
        let v3 = x - self.ic2;
        let v1 = self.a1 * self.ic1 + self.a2 * v3;
        let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
        self.ic1 = flush(2.0 * v1 - self.ic1);
        self.ic2 = flush(2.0 * v2 - self.ic2);
        (v2, v1 * self.k, x - self.k * v1 - v2)
    }
}

/// One sounding hit.
#[derive(Debug, Clone, Copy)]
struct Hit {
    start: f64,
    /// The bus it plays through (its kit's).
    bus: u8,
    /// When a later hit in its group cut it off.
    cut_at: f64,
    group: u8,
    age: u32,
    len: u32,
    fade: u32,
    amp: f32,
    pl: f32,
    pr: f32,
    room: f32,
    drive: f32,
    rng: Rng,
    // Tone.
    t_level: f32,
    t_f0: f32,
    t_f1: f32,
    sweep: f32,
    sweep_k: f32,
    ph1: f32,
    ph2: f32,
    ratio2: f32,
    level2: f32,
    t_env: f32,
    t_k: f32,
    t2_env: f32,
    t2_k: f32,
    t_att: f32,
    t_att_inc: f32,
    vib_ph: f32,
    vib_inc: f32,
    vib_depth: f32,
    inv_rate: f32,
    // Noise.
    n_level: f32,
    n_env: f32,
    n_k: f32,
    n_fast_k: f32,
    n_att: f32,
    n_att_inc: f32,
    bursts: u8,
    burst_in: u32,
    burst_gap: u32,
    rat_ph: f32,
    rat_inc: f32,
    rat_depth: f32,
    n_hp: Option<Svf>,
    n_f: Option<(Svf, bool)>,
    // Metal.
    m_level: f32,
    m_ph: [f32; 6],
    m_inc: [f32; 6],
    m_n: usize,
    m_env: f32,
    m_k: f32,
    m_att: f32,
    m_att_inc: f32,
    m_bp: Option<Svf>,
    m_hp: Option<Svf>,
    // Click.
    c_env: f32,
    c_k: f32,
    c_a: f32,
    c_z: f32,
    // Velocity tone (a one-pole low-pass) and the choke.
    v_a: f32,
    v_z: f32,
    cut_env: f32,
    cut_k: f32,
}

impl Hit {
    /// A hit of `p` at velocity `v` (0..1), its variation from `seed`.
    #[allow(clippy::too_many_arguments)]
    fn new(p: &Piece, start: f64, v: f32, pl: f32, pr: f32, group: u8, seed: u32, rate: f32) -> Hit {
        let mut rng = Rng::new(seed);
        let v = v.clamp(0.0, 1.0);
        // Per hit: up to about 18 cents, 7% tone, 0.6 dB, 6% length.
        let pf = (rng.next() * 0.015).exp2();
        let tf = 1.0 + rng.next() * 0.07;
        let lf = 10f32.powf(rng.next() * 0.03);
        let df = 1.0 + rng.next() * 0.06;
        let bright = (p.bright * (v - 1.0)).exp2() * tf;
        let amp = 10f32.powf(p.gain_db / 20.0) * v.powf(1.5) * lf;
        let pan = (p.pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        let (bl, br) = (
            pan.cos() * std::f32::consts::SQRT_2,
            pan.sin() * std::f32::consts::SQRT_2,
        );
        let t = &p.tone;
        let n = &p.noise;
        let m = &p.metal;
        let filt = |f: f32| (f * bright).min(rate * 0.45);
        let n_hp = (n.hp > 0.0).then(|| Svf::new(filt(n.hp), 0.707, rate));
        let n_f = if n.bp > 0.0 {
            Some((Svf::new(filt(n.bp), n.q, rate), true))
        } else if n.lp > 0.0 {
            Some((Svf::new(filt(n.lp), 0.707, rate), false))
        } else {
            None
        };
        let m_n = m.ratios.len().min(6);
        let mut m_inc = [0.0; 6];
        let mut m_ph = [0.0; 6];
        for i in 0..m_n {
            m_inc[i] = (m.base * m.ratios[i] * pf / rate).min(0.45);
            m_ph[i] = rng.unit();
        }
        let att_inc = |a: f32| if a > 0.0 { 1.0 / (a * rate) } else { 1.0 };
        let len = (p.len.min(MAX_LEN / df) * df * rate) as u32;
        let gap = (n.gap * rate * (1.0 + rng.next() * 0.15)) as u32;
        // Softer hits sweep less far.
        let sweep_span = 0.6 + 0.4 * v;
        Hit {
            start,
            bus: 0,
            cut_at: f64::INFINITY,
            group,
            age: 0,
            len: len.max(1),
            fade: ((END_FADE * rate) as u32).min(len / 2).max(1),
            amp,
            pl: pl * bl,
            pr: pr * br,
            room: p.room,
            drive: p.drive,
            rng,
            t_level: t.level,
            t_f0: t.f1 * pf + (t.f0 - t.f1) * pf * sweep_span,
            t_f1: t.f1 * pf,
            sweep: 1.0,
            sweep_k: if t.sweep > 0.0 {
                (-1.0 / (t.sweep * rate)).exp()
            } else {
                0.0
            },
            ph1: 0.0,
            ph2: 0.0,
            ratio2: t.ratio2,
            level2: t.level2,
            t_env: 1.0,
            t_k: fall(t.decay * df, rate),
            t2_env: 1.0,
            t2_k: fall(t.decay2 * df, rate),
            t_att: if t.attack > 0.0 { 0.0 } else { 1.0 },
            t_att_inc: att_inc(t.attack),
            vib_ph: 0.0,
            vib_inc: t.vib_rate / rate,
            vib_depth: t.vib_depth,
            inv_rate: 1.0 / rate,
            n_level: n.level,
            n_env: 1.0,
            n_k: fall(n.decay * df, rate),
            n_fast_k: fall(BURST_T60, rate),
            n_att: if n.attack > 0.0 { 0.0 } else { 1.0 },
            n_att_inc: att_inc(n.attack),
            bursts: n.bursts,
            burst_in: gap.max(1),
            burst_gap: gap.max(1),
            rat_ph: 0.0,
            rat_inc: n.rattle * pf / rate,
            rat_depth: n.rattle_depth.clamp(0.0, 1.0),
            n_hp,
            n_f,
            m_level: m.level,
            m_ph,
            m_inc,
            m_n,
            m_env: 1.0,
            m_k: fall(m.decay * df, rate),
            m_att: if m.attack > 0.0 { 0.0 } else { 1.0 },
            m_att_inc: att_inc(m.attack),
            m_bp: (m.bp > 0.0).then(|| Svf::new(filt(m.bp), m.q, rate)),
            m_hp: (m.hp > 0.0).then(|| Svf::new(filt(m.hp), 0.707, rate)),
            c_env: p.click * v * v,
            c_k: fall(0.004, rate),
            c_a: one_pole(filt(p.click_lp), rate),
            c_z: 0.0,
            v_a: one_pole(2500.0 * (4.0 * v).exp2(), rate),
            v_z: 0.0,
            cut_env: 1.0,
            cut_k: fall(CHOKE_T60, rate),
        }
    }

    /// Adds samples `from..` of this block (starting at `t0`) into the
    /// dry pair and the room send. Returns false once it has died.
    fn render(
        &mut self,
        t0: f64,
        dt: f64,
        from: usize,
        l: &mut [f32],
        r: &mut [f32],
        send: &mut [f32],
    ) -> bool {
        let n = l.len();
        let cut_from = if self.cut_at.is_finite() {
            ((self.cut_at - t0) / dt).ceil().clamp(0.0, n as f64) as usize
        } else {
            n
        };
        for i in from..n {
            if self.age >= self.len {
                return false;
            }
            let mut s = 0.0;
            // Tone.
            if self.t_level > 0.0 {
                let mut f = self.t_f1 + (self.t_f0 - self.t_f1) * self.sweep;
                self.sweep *= self.sweep_k;
                if self.vib_depth > 0.0 {
                    f *= 1.0 + self.vib_depth * (TAU * self.vib_ph).sin();
                    self.vib_ph = (self.vib_ph + self.vib_inc).fract();
                }
                let inc = (f * self.inv_rate).min(0.45);
                let mut x = (TAU * self.ph1).sin() * self.t_env;
                self.ph1 = (self.ph1 + inc).fract();
                self.t_env *= self.t_k;
                if self.ratio2 > 0.0 {
                    x += (TAU * self.ph2).sin() * self.t2_env * self.level2;
                    self.ph2 = (self.ph2 + (inc * self.ratio2).min(0.45)).fract();
                    self.t2_env *= self.t2_k;
                }
                s += x * self.t_level * self.t_att;
                self.t_att = (self.t_att + self.t_att_inc).min(1.0);
            }
            // Noise.
            if self.n_level > 0.0 {
                let mut x = self.rng.next();
                if let Some(h) = &mut self.n_hp {
                    x = h.run(x).2;
                }
                if let Some((f, band)) = &mut self.n_f {
                    let (lo, bp, _) = f.run(x);
                    x = if *band { bp } else { lo };
                }
                let mut g = self.n_env * self.n_att;
                if self.rat_inc > 0.0 {
                    let c = 0.5 + 0.5 * (TAU * self.rat_ph).cos();
                    g *= 1.0 - self.rat_depth + self.rat_depth * c * c * c;
                    self.rat_ph = (self.rat_ph + self.rat_inc).fract();
                }
                s += x * g * self.n_level;
                if self.bursts > 0 {
                    self.n_env *= self.n_fast_k;
                    self.burst_in -= 1;
                    if self.burst_in == 0 {
                        self.bursts -= 1;
                        self.n_env = 1.0;
                        self.burst_in = self.burst_gap;
                    }
                } else {
                    self.n_env *= self.n_k;
                }
                self.n_att = (self.n_att + self.n_att_inc).min(1.0);
            }
            // Metal.
            if self.m_level > 0.0 {
                let mut x = 0.0;
                for k in 0..self.m_n {
                    let ph = self.m_ph[k];
                    x += if ph < 0.5 { 1.0 } else { -1.0 };
                    self.m_ph[k] = (ph + self.m_inc[k]).fract();
                }
                x /= self.m_n.max(1) as f32;
                if let Some(f) = &mut self.m_bp {
                    x = f.run(x).1;
                }
                if let Some(f) = &mut self.m_hp {
                    x = f.run(x).2;
                }
                s += x * self.m_env * self.m_att * self.m_level;
                self.m_env *= self.m_k;
                self.m_att = (self.m_att + self.m_att_inc).min(1.0);
            }
            // Click.
            if self.c_env > 1e-6 {
                let x = self.rng.next() * self.c_env;
                self.c_z += (x - self.c_z) * self.c_a;
                s += self.c_z * 2.0;
                self.c_env *= self.c_k;
            } else {
                self.c_z = 0.0;
            }
            if self.drive > 0.0 {
                let g = 1.0 + 5.0 * self.drive;
                s = sat(s * g) / g * (1.0 + self.drive);
            }
            self.v_z = flush(self.v_z + (s - self.v_z) * self.v_a);
            let mut out = self.v_z * self.amp;
            // The end of its length, and a choke.
            let left = self.len - self.age;
            if left < self.fade {
                out *= left as f32 / self.fade as f32;
            }
            if i >= cut_from {
                self.cut_env *= self.cut_k;
                out *= self.cut_env;
            }
            l[i] += out * self.pl;
            r[i] += out * self.pr;
            send[i] += out * self.room;
            self.age += 1;
            // Gone quiet (checked now and then).
            if self.age & 63 == 0 && self.t_att >= 1.0 && self.n_att >= 1.0 && self.m_att >= 1.0
            {
                let level = self.t_env * self.t_level
                    + self.t2_env * self.level2 * self.t_level
                    + self.n_env * self.n_level * (self.bursts == 0) as u8 as f32
                    + self.m_env * self.m_level
                    + self.c_env;
                if level * self.amp * self.cut_env < 1e-6 && self.bursts == 0 {
                    return false;
                }
            }
        }
        true
    }
}

/// A feedback comb with damping, for the room.
#[derive(Debug, Clone)]
struct Comb {
    buf: Vec<f32>,
    i: usize,
    fb: f32,
    damp: f32,
    z: f32,
}

impl Comb {
    fn new(len: usize, fb: f32, damp: f32) -> Comb {
        Comb {
            buf: vec![0.0; len.max(1)],
            i: 0,
            fb,
            damp,
            z: 0.0,
        }
    }

    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.buf[self.i];
        self.z = flush(y + (self.z - y) * self.damp);
        self.buf[self.i] = flush(x + self.z * self.fb);
        self.i = (self.i + 1) % self.buf.len();
        y
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.z = 0.0;
    }
}

#[derive(Debug, Clone)]
struct Allpass {
    buf: Vec<f32>,
    i: usize,
    g: f32,
}

impl Allpass {
    fn new(len: usize, g: f32) -> Allpass {
        Allpass {
            buf: vec![0.0; len.max(1)],
            i: 0,
            g,
        }
    }

    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let d = self.buf[self.i];
        let v = x - self.g * d;
        self.buf[self.i] = flush(v);
        self.i = (self.i + 1) % self.buf.len();
        d + self.g * v
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

/// A small, short stereo room (four combs and two all-passes a side).
#[derive(Debug, Clone)]
struct Room {
    combs: [[Comb; 4]; 2],
    aps: [[Allpass; 2]; 2],
    level: f32,
}

impl Room {
    fn new(rate: f32, t60: f32, damp: f32, level: f32) -> Room {
        let ms = |m: f32| (m * 0.001 * rate) as usize;
        let comb = |m: f32| {
            let d = m * 0.001;
            Comb::new(ms(m), 10f32.powf(-3.0 * d / t60), damp)
        };
        let side = |o: f32| {
            [
                comb(11.3 + o),
                comb(13.7 + o),
                comb(16.1 + o),
                comb(18.9 + o),
            ]
        };
        let ap = |o: f32| [Allpass::new(ms(5.1 + o), 0.6), Allpass::new(ms(1.7 + o), 0.6)];
        Room {
            combs: [side(0.0), side(0.73)],
            aps: [ap(0.0), ap(0.31)],
            level,
        }
    }

    #[inline]
    fn run(&mut self, x: f32, ch: usize) -> f32 {
        let mut y = 0.0;
        for c in &mut self.combs[ch] {
            y += c.run(x);
        }
        y *= 0.25;
        for a in &mut self.aps[ch] {
            y = a.run(y);
        }
        y * self.level
    }

    fn clear(&mut self) {
        for side in &mut self.combs {
            for c in side {
                c.clear();
            }
        }
        for side in &mut self.aps {
            for a in side {
                a.clear();
            }
        }
    }
}

/// The kit's bus: what makes each kit sound recorded its own way.
#[derive(Debug, Clone)]
struct Bus {
    kit: DrumKit,
    rate: f32,
    room: Room,
    // Lo-fi: tape wow (a modulated delay), band limiting, hiss and
    // crackle.
    wow: [Vec<f32>; 2],
    wow_i: usize,
    wow_ph: f32,
    flut_ph: f32,
    lp: [Svf; 2],
    lp2: [f32; 2],
    lp2_a: f32,
    hp: [Svf; 2],
    hiss_z: [f32; 2],
    pop: f32,
    rng: Rng,
    /// Follows whether the kit plays: the vinyl noise rides on it.
    act: f32,
    act_k: f32,
    /// Bedroom: a gentle top roll-off.
    soft: [f32; 2],
    soft_a: f32,
    /// Samples since the last hit sounded.
    idle: u32,
    quiet: bool,
}

const WOW_LEN_MS: f32 = 12.0;

impl Bus {
    fn new(kit: DrumKit, rate: f32) -> Bus {
        let room = match kit {
            DrumKit::BedroomPop => Room::new(rate, 0.42, 0.45, 0.55),
            DrumKit::LofiPop => Room::new(rate, 0.3, 0.55, 0.4),
        };
        let wl = (WOW_LEN_MS * 0.001 * rate) as usize + 4;
        Bus {
            kit,
            rate,
            room,
            wow: [vec![0.0; wl], vec![0.0; wl]],
            wow_i: 0,
            wow_ph: 0.0,
            flut_ph: 0.0,
            lp: [Svf::new(7800.0, 0.6, rate); 2],
            lp2: [0.0; 2],
            lp2_a: one_pole(11_000.0, rate),
            hp: [Svf::new(45.0, 0.6, rate); 2],
            hiss_z: [0.0; 2],
            pop: 0.0,
            rng: Rng::new(0x5EED),
            act: 0.0,
            act_k: fall(1.2, rate),
            soft: [0.0; 2],
            soft_a: one_pole(15_000.0, rate),
            idle: u32::MAX,
            quiet: true,
        }
    }

    fn clear(&mut self) {
        self.room.clear();
        for w in &mut self.wow {
            w.fill(0.0);
        }
        self.lp = [Svf::new(7800.0, 0.6, self.rate); 2];
        self.lp2 = [0.0; 2];
        self.hp = [Svf::new(45.0, 0.6, self.rate); 2];
        self.hiss_z = [0.0; 2];
        self.pop = 0.0;
        self.act = 0.0;
        self.soft = [0.0; 2];
        self.quiet = true;
    }

    /// Runs the dry pair and room send of `n` samples into `l` and `r`.
    fn run(&mut self, busy: bool, dl: &[f32], dr: &[f32], send: &[f32], l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        if busy {
            self.idle = 0;
            self.quiet = false;
        } else {
            self.idle = self.idle.saturating_add(n as u32);
            if self.idle > (BUS_TAIL * self.rate) as u32 {
                if !self.quiet {
                    self.clear();
                }
                return;
            }
        }
        match self.kit {
            DrumKit::BedroomPop => {
                for i in 0..n {
                    for ch in 0..2 {
                        let dry = if ch == 0 { dl[i] } else { dr[i] };
                        let x = dry + self.room.run(send[i], ch);
                        // A touch of warmth, and the very top rolled off.
                        let y = sat(x * 1.2) / 1.2;
                        self.soft[ch] = flush(self.soft[ch] + (y - self.soft[ch]) * self.soft_a);
                        let o = if ch == 0 { &mut l[i] } else { &mut r[i] };
                        *o += self.soft[ch];
                    }
                }
            }
            DrumKit::LofiPop => self.run_lofi(busy, dl, dr, send, l, r),
        }
    }

    fn run_lofi(&mut self, busy: bool, dl: &[f32], dr: &[f32], send: &[f32], l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        let rate = self.rate;
        let wl = self.wow[0].len();
        let wow_inc = 0.55 / rate;
        let flut_inc = 6.3 / rate;
        let act_up = one_pole(30.0, rate);
        for i in 0..n {
            // The vinyl noise follows the kit.
            if busy {
                self.act += (1.0 - self.act) * act_up;
            } else {
                self.act *= self.act_k;
                if self.act < 1e-4 {
                    self.act = 0.0;
                }
            }
            // Tape wow and a little flutter: one delay for both sides.
            let d_ms = 4.0
                + 0.9 * (TAU * self.wow_ph).sin()
                + 0.06 * (TAU * self.flut_ph).sin();
            self.wow_ph = (self.wow_ph + wow_inc).fract();
            self.flut_ph = (self.flut_ph + flut_inc).fract();
            let d = (d_ms * 0.001 * rate).clamp(2.0, (wl - 3) as f32);
            // Crackle: a few soft pops a second.
            let pop_on = self.act > 0.0 && self.rng.unit() < 3.0 / rate;
            if pop_on {
                self.pop = (0.004 + 0.012 * self.rng.unit()) * self.rng.next().signum();
            }
            for ch in 0..2 {
                let dry = if ch == 0 { dl[i] } else { dr[i] };
                let x = dry + self.room.run(send[i], ch);
                // Tape saturation: soft, and a little lopsided for some
                // even harmonics (warmth rather than fuzz).
                let x = (sat(x * 1.5 + 0.08) - sat(0.08)) / 1.5 * 1.1;
                let buf = &mut self.wow[ch];
                buf[self.wow_i] = x;
                let pos = self.wow_i as f32 + wl as f32 - d;
                let a = pos.floor();
                let frac = pos - a;
                let i0 = a as usize % wl;
                // Four-point Hermite: a straight line between samples would
                // waver the top end as the delay moves.
                let xm = buf[(i0 + wl - 1) % wl];
                let x0 = buf[i0];
                let x1 = buf[(i0 + 1) % wl];
                let x2 = buf[(i0 + 2) % wl];
                let c1 = 0.5 * (x1 - xm);
                let c2 = xm - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
                let c3 = 0.5 * (x2 - xm) + 1.5 * (x0 - x1);
                let mut y = ((c3 * frac + c2) * frac + c1) * frac + x0;
                // Vinyl: faint hiss and the pops.
                if self.act > 0.0 {
                    let h = self.rng.next();
                    self.hiss_z[ch] += (h - self.hiss_z[ch]) * 0.35;
                    y += (h - self.hiss_z[ch]) * 0.0012 * self.act + self.pop * self.act;
                }
                // Band limiting.
                let y = self.hp[ch].run(y).2;
                let y = self.lp[ch].run(y).0;
                self.lp2[ch] = flush(self.lp2[ch] + (y - self.lp2[ch]) * self.lp2_a);
                let o = if ch == 0 { &mut l[i] } else { &mut r[i] };
                *o += self.lp2[ch];
            }
            self.pop *= 0.6;
            if self.pop.abs() < 1e-7 {
                self.pop = 0.0;
            }
            self.wow_i = (self.wow_i + 1) % wl;
        }
    }
}

/// The buses, one per kit (in [`DrumKit::ALL`] order).
const BUSES: usize = DrumKit::ALL.len();

/// AF2 Drums playing clip notes or keys by hand.
pub struct DrumPlayer {
    kit: DrumKit,
    mix: DrumMix,
    rate: f32,
    hits: Vec<Hit>,
    buses: [Bus; BUSES],
    dl: [Vec<f32>; BUSES],
    dr: [Vec<f32>; BUSES],
    send: [Vec<f32>; BUSES],
    live_n: u32,
    /// Tests: the hits alone, without the kit's bus.
    dry: bool,
}

impl DrumPlayer {
    pub fn new(kit: DrumKit, rate: u32) -> DrumPlayer {
        let rate = rate.max(8000) as f32;
        DrumPlayer {
            kit,
            mix: DrumMix::default(),
            rate,
            hits: Vec::with_capacity(MAX_HITS),
            buses: DrumKit::ALL.map(|k| Bus::new(k, rate)),
            dl: std::array::from_fn(|_| vec![0.0; CHUNK]),
            dr: std::array::from_fn(|_| vec![0.0; CHUNK]),
            send: std::array::from_fn(|_| vec![0.0; CHUNK]),
            live_n: 0,
            dry: false,
        }
    }

    pub fn kit(&self) -> DrumKit {
        self.kit
    }

    /// Another kit preset: hits already sounding ring on; the next ones
    /// come from the new kit (or wherever the mix sends their group).
    pub fn set_kit(&mut self, kit: DrumKit) {
        self.kit = kit;
    }

    pub fn mix(&self) -> DrumMix {
        self.mix
    }

    /// Another mix and match: the next hits take it, those sounding ring
    /// on as they were.
    pub fn set_mix(&mut self, mix: DrumMix) {
        self.mix = mix;
    }

    /// Hits sounding now.
    pub fn sounding(&self) -> usize {
        self.hits.len()
    }

    /// A hit of `key` at `t` (seconds), velocity 0..1, with pan gains.
    /// Keys off the General MIDI drum map are ignored.
    pub fn hit(&mut self, t: f64, key: u8, vel: f32, pl: f32, pr: f32, seed: u32) {
        let Some((p, src)) = piece_in(self.kit, &self.mix, key) else {
            return;
        };
        let group = choke_group(key);
        if group != 0 {
            for h in self.hits.iter_mut().filter(|h| h.group == group && h.start < t) {
                h.cut_at = h.cut_at.min(t);
            }
        }
        if self.hits.len() >= MAX_HITS {
            // The oldest gives way.
            if let Some(i) = (0..self.hits.len()).max_by_key(|&i| self.hits[i].age) {
                self.hits.swap_remove(i);
            }
        }
        let mut h = Hit::new(&p, t, vel, pl, pr, group, seed, self.rate);
        h.bus = bus_of(src) as u8;
        self.hits.push(h);
    }

    /// A key played by hand.
    pub fn key_on(&mut self, t: f64, key: u8, vel: f32, pl: f32, pr: f32) {
        self.live_n = self.live_n.wrapping_add(1);
        let seed = self.live_n.wrapping_mul(0x2545_F491) ^ key as u32;
        self.hit(t, key, vel, pl, pr, seed);
    }

    /// Every hit stops at once and the bus goes quiet.
    pub fn clear(&mut self) {
        self.hits.clear();
        for b in &mut self.buses {
            b.clear();
            b.idle = u32::MAX;
        }
    }

    /// After a jump to `t0`: nothing sounding, the next note the first at
    /// or after `t0`.
    pub fn seek(&mut self, t0: f64, notes: &[Note], note_at: &mut usize) {
        self.clear();
        *note_at = notes.partition_point(|n| n.start < t0);
    }

    /// Adds `l.len()` samples from `t0` into `l` and `r`, starting the
    /// clip notes (sorted by start) from `note_at` as they come.
    pub fn render(
        &mut self,
        t0: f64,
        dt: f64,
        l: &mut [f32],
        r: &mut [f32],
        notes: &[Note],
        note_at: &mut usize,
    ) {
        let n = l.len();
        let mut done = 0;
        while done < n {
            let m = (n - done).min(CHUNK);
            let t = t0 + dt * done as f64;
            self.render_part(t, dt, &mut l[done..done + m], &mut r[done..done + m], notes, note_at);
            done += m;
        }
    }

    fn render_part(
        &mut self,
        t0: f64,
        dt: f64,
        l: &mut [f32],
        r: &mut [f32],
        notes: &[Note],
        note_at: &mut usize,
    ) {
        let n = l.len();
        let t1 = t0 + dt * n as f64;
        while let Some(note) = notes.get(*note_at).filter(|x| x.start < t1) {
            let seed = (*note_at as u32).wrapping_mul(0x9E37_79B9) ^ (note.pitch as u32) << 24;
            self.hit(note.start.max(t0), note.pitch, note.vel, note.pl, note.pr, seed);
            *note_at += 1;
        }
        for b in 0..BUSES {
            self.dl[b][..n].fill(0.0);
            self.dr[b][..n].fill(0.0);
            self.send[b][..n].fill(0.0);
        }
        let mut i = 0;
        while i < self.hits.len() {
            let h = &mut self.hits[i];
            let b = (h.bus as usize).min(BUSES - 1);
            let from = ((h.start - t0) / dt).ceil().max(0.0) as usize;
            let alive = from >= n
                || h.render(
                    t0,
                    dt,
                    from,
                    &mut self.dl[b][..n],
                    &mut self.dr[b][..n],
                    &mut self.send[b][..n],
                );
            if alive {
                i += 1;
            } else {
                self.hits.swap_remove(i);
            }
        }
        for b in 0..BUSES {
            let (dl, dr, send) = (&self.dl[b][..n], &self.dr[b][..n], &self.send[b][..n]);
            if self.dry {
                for i in 0..n {
                    l[i] += dl[i];
                    r[i] += dr[i];
                }
                continue;
            }
            // Its hits sound, or one just ended in this block.
            let on = self.hits.iter().any(|h| h.bus as usize == b) || dl.iter().any(|x| *x != 0.0);
            self.buses[b].run(on, dl, dr, send, l, r);
        }
    }
}

/// The bus of the pieces from `kit`.
fn bus_of(kit: DrumKit) -> usize {
    DrumKit::ALL.iter().position(|k| *k == kit).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::note;
    use af2_core::drums::{GM_DRUM_FIRST, GM_DRUM_LAST};

    const RATE: u32 = 48_000;

    fn render(kit: DrumKit, notes: Vec<Note>, secs: f64) -> (Vec<f32>, Vec<f32>) {
        render_with(kit, notes, secs, false)
    }

    fn render_with(kit: DrumKit, notes: Vec<Note>, secs: f64, dry: bool) -> (Vec<f32>, Vec<f32>) {
        render_mix(kit, DrumMix::default(), notes, secs, dry)
    }

    fn render_mix(
        kit: DrumKit,
        mix: DrumMix,
        notes: Vec<Note>,
        secs: f64,
        dry: bool,
    ) -> (Vec<f32>, Vec<f32>) {
        let mut notes = notes;
        notes.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut p = DrumPlayer::new(kit, RATE);
        p.set_mix(mix);
        p.dry = dry;
        let n = (secs * RATE as f64) as usize;
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let dt = 1.0 / RATE as f64;
        let mut at = 0;
        // In blocks of an odd size, as a host might ask.
        let mut done = 0;
        while done < n {
            let m = (n - done).min(441);
            p.render(
                done as f64 * dt,
                dt,
                &mut l[done..done + m],
                &mut r[done..done + m],
                &notes,
                &mut at,
            );
            done += m;
        }
        (l, r)
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn window(x: &[f32], a: f64, b: f64) -> &[f32] {
        let s = |t: f64| ((t * RATE as f64) as usize).min(x.len());
        &x[s(a)..s(b)]
    }

    #[test]
    fn every_gm_key_sounds_in_both_kits() {
        for kit in DrumKit::ALL {
            for key in GM_DRUM_FIRST..=GM_DRUM_LAST {
                let (l, r) = render(kit, vec![note(0.0, 0.1, key, 110, 0.0)], 0.6);
                let p = peak(&l).max(peak(&r));
                assert!(p > 0.01, "{kit:?} key {key} peaks at {p}");
                assert!(p < 1.0, "{kit:?} key {key} peaks at {p}");
            }
        }
    }

    #[test]
    fn keys_off_the_map_are_silent() {
        for kit in DrumKit::ALL {
            for key in (0..GM_DRUM_FIRST).chain(GM_DRUM_LAST + 1..=127) {
                let (l, r) = render(kit, vec![note(0.0, 0.1, key, 127, 0.0)], 0.2);
                assert_eq!(peak(&l).max(peak(&r)), 0.0, "{kit:?} key {key}");
            }
            let mut p = DrumPlayer::new(kit, RATE);
            p.key_on(0.0, 20, 1.0, 1.0, 1.0);
            p.key_on(0.0, 100, 1.0, 1.0, 1.0);
            assert_eq!(p.sounding(), 0);
        }
    }

    #[test]
    fn a_closed_or_pedal_hat_chokes_the_open_hat() {
        for kit in DrumKit::ALL {
            for closer in [42u8, 44] {
                // Ringing on its own at 0.3..0.45 s; cut off when closed.
                // Dry (the room and the vinyl noise would blur it): what
                // is left of the open hat is the pair less the closed hat.
                let open = render_with(kit, vec![note(0.0, 0.1, 46, 110, 0.0)], 1.0, true);
                let both = render_with(
                    kit,
                    vec![note(0.0, 0.1, 46, 110, 0.0), note(0.2, 0.3, closer, 110, 0.0)],
                    1.0,
                    true,
                );
                let closed = render_with(kit, vec![note(0.2, 0.3, closer, 110, 0.0)], 1.0, true);
                let left: Vec<f32> = both.0.iter().zip(&closed.0).map(|(a, b)| a - b).collect();
                let ring = rms(window(&open.0, 0.3, 0.45));
                let cut = rms(window(&left, 0.3, 0.45));
                assert!(ring > 2e-4, "{kit:?}: the open hat rings ({ring})");
                assert!(cut < ring * 0.05, "{kit:?} {closer}: {cut} vs {ring}");
            }
            // The open hat alone is not cut by a kick.
            let with_kick = render(
                kit,
                vec![note(0.0, 0.1, 46, 110, 0.0), note(0.2, 0.3, 36, 110, 0.0)],
                1.0,
            );
            assert!(rms(window(&with_kick.0, 0.3, 0.45)) > 2e-4);
        }
    }

    #[test]
    fn mute_cuica_triangle_and_whistle_cut_their_open_ones() {
        for (open, mute, at) in [(79u8, 78u8, 0.1), (81, 80, 0.3), (72, 71, 0.1)] {
            let alone = render(DrumKit::BedroomPop, vec![note(0.0, 0.1, open, 110, 0.0)], 0.8);
            let cut = render(
                DrumKit::BedroomPop,
                vec![note(0.0, 0.1, open, 110, 0.0), note(at, at + 0.1, mute, 110, 0.0)],
                0.8,
            );
            // Past the mute hit's own sound.
            let a = rms(window(&alone.0, at + 0.33, at + 0.4));
            let b = rms(window(&cut.0, at + 0.33, at + 0.4));
            assert!(a > 1e-4, "{open} rings ({a})");
            assert!(b < a * 0.1, "{mute} cuts {open}: {b} vs {a}");
        }
    }

    #[test]
    fn velocity_sets_the_level_and_brightness() {
        for kit in DrumKit::ALL {
            for key in [36u8, 38, 42, 49] {
                let loud = render(kit, vec![note(0.0, 0.1, key, 127, 0.0)], 0.5);
                let mid = render(kit, vec![note(0.0, 0.1, key, 80, 0.0)], 0.5);
                let soft = render(kit, vec![note(0.0, 0.1, key, 30, 0.0)], 0.5);
                let (a, b, c) = (rms(&loud.0), rms(&mid.0), rms(&soft.0));
                assert!(a > b * 1.5 && b > c * 1.5, "{kit:?} {key}: {a} {b} {c}");
                // Softer is darker: less of the sound in the top end.
                let hf = |x: &[f32]| {
                    let d: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
                    rms(&d) / rms(x).max(1e-9)
                };
                assert!(hf(&soft.0) < hf(&loud.0), "{kit:?} {key}");
            }
        }
    }

    #[test]
    fn repeated_hits_are_not_identical() {
        let notes: Vec<Note> = (0..2).map(|i| note(i as f64 * 0.5, 0.1, 38, 100, 0.0)).collect();
        let (l, _) = render(DrumKit::BedroomPop, notes, 1.0);
        let a = window(&l, 0.0, 0.1);
        let b = window(&l, 0.5, 0.6);
        let diff: f32 = a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum();
        assert!(diff > 1.0, "{diff}");
        // But a render is the same every time.
        let again = render(
            DrumKit::BedroomPop,
            (0..2).map(|i| note(i as f64 * 0.5, 0.1, 38, 100, 0.0)).collect(),
            1.0,
        );
        assert_eq!(l, again.0);
    }

    #[test]
    fn no_nans_or_denormals_and_the_tails_end() {
        for kit in DrumKit::ALL {
            let notes: Vec<Note> = (GM_DRUM_FIRST..=GM_DRUM_LAST)
                .enumerate()
                .map(|(i, k)| note(i as f64 * 0.05, i as f64 * 0.05 + 0.04, k, 127, 0.0))
                .collect();
            let last = notes.last().unwrap().start;
            let secs = last + TAIL + 1.0;
            let (l, r) = render(kit, notes, secs);
            for x in l.iter().chain(&r) {
                assert!(x.is_finite(), "{kit:?}");
                assert!(*x == 0.0 || x.abs() >= f32::MIN_POSITIVE, "{kit:?} denormal");
            }
            // Silent, exactly, once the longest tail and the bus are done.
            let end = window(&l, last + TAIL, secs);
            assert!(end.iter().all(|x| *x == 0.0), "{kit:?}: {}", peak(end));
            let end = window(&r, last + TAIL, secs);
            assert!(end.iter().all(|x| *x == 0.0), "{kit:?}: {}", peak(end));
        }
    }

    #[test]
    fn many_hits_at_once_stay_bounded() {
        let mut notes = Vec::new();
        for i in 0..400 {
            notes.push(note(i as f64 * 0.004, 0.1, 35 + (i % 47) as u8, 127, 0.0));
        }
        for kit in DrumKit::ALL {
            let (l, _) = render(kit, notes.clone(), 2.0);
            assert!(l.iter().all(|x| x.is_finite() && x.abs() < 8.0), "{kit:?}");
        }
    }

    #[test]
    fn the_synth_plays_its_kit_and_goes_back_to_its_own_sound() {
        use af2_core::midi::Instrument;
        let inst = Instrument {
            kit: Some(DrumKit::BedroomPop),
            ..Instrument::default()
        };
        let dt = 1.0 / RATE as f64;
        let run = |s: &mut crate::synth::Synth, t0: f64| {
            let (mut l, mut r) = (vec![0.0; 9600], vec![0.0; 9600]);
            s.render(t0, dt, &mut l, &mut r);
            l
        };
        // A clip note on key 90 is off the map: silent as drums, heard as synth.
        let mut s = crate::synth::Synth::new(inst, vec![note(0.0, 0.1, 90, 110, 0.0)], RATE);
        assert_eq!(peak(&run(&mut s, 0.0)), 0.0);
        let mut s = crate::synth::Synth::new(inst, vec![note(0.0, 0.1, 38, 110, 0.0)], RATE);
        assert!(peak(&run(&mut s, 0.0)) > 0.01);
        // Live keys.
        let mut s = crate::synth::Synth::live(inst, RATE);
        s.notes.reserve(8); // as the audition does
        s.key_on(0.0, 36, 110, 0.0);
        assert!(peak(&run(&mut s, 0.0)) > 0.01);
        // Back to the synth: a held key plays its tone.
        s.set(Instrument::default());
        s.key_on(0.2, 90, 110, 0.0);
        assert!(peak(&run(&mut s, 0.2)) > 0.01);
        assert!(s.release() < 1.0);
    }

    #[test]
    fn a_seek_starts_from_the_next_note() {
        let notes = vec![note(0.0, 0.1, 36, 120, 0.0), note(1.0, 1.1, 38, 120, 0.0)];
        let mut p = DrumPlayer::new(DrumKit::LofiPop, RATE);
        let mut at = 0;
        p.seek(0.5, &notes, &mut at);
        assert_eq!(at, 1);
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
        p.render(0.5, 1.0 / RATE as f64, &mut l, &mut r, &notes, &mut at);
        // The kick is not heard (it was before the jump).
        assert_eq!(peak(&l), 0.0);
    }

    #[test]
    fn the_kits_level_match_the_synth() {
        // A groove's loudness near a few synth notes' (within 8 dB).
        let synth = {
            let mut s = crate::synth::Synth::new(
                af2_core::midi::Instrument::default(),
                vec![
                    note(0.0, 1.9, 60, 100, 0.0),
                    note(0.0, 1.9, 64, 100, 0.0),
                    note(0.0, 1.9, 67, 100, 0.0),
                ],
                RATE,
            );
            let n = 2 * RATE as usize;
            let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
            s.render(0.0, 1.0 / RATE as f64, &mut l, &mut r);
            rms(&l)
        };
        for kit in DrumKit::ALL {
            let mut notes = Vec::new();
            for i in 0..8 {
                let t = i as f64 * 0.25;
                notes.push(note(t, t + 0.1, 42, 90, 0.0));
                if i % 4 == 0 {
                    notes.push(note(t, t + 0.1, 36, 110, 0.0));
                }
                if i % 4 == 2 {
                    notes.push(note(t, t + 0.1, 38, 105, 0.0));
                }
            }
            let (l, _) = render(kit, notes, 2.0);
            let db = 20.0 * (rms(&l) / synth).log10();
            assert!(db.abs() < 8.0, "{kit:?}: {db:.1} dB from the synth");
        }
    }

    fn mixed(f: impl FnOnce(&mut DrumMix)) -> DrumMix {
        let mut m = DrumMix::default();
        f(&mut m);
        m
    }

    #[test]
    fn each_piece_group_comes_from_the_kit_it_is_set_to() {
        use af2_core::drums::DrumPart;
        // Bedroom kick and snare with lo-fi hats.
        let mix = mixed(|m| m.part_mut(DrumPart::HiHats).source = Some(DrumKit::LofiPop));
        let one = |kit: DrumKit, mix: DrumMix, key: u8| {
            render_mix(kit, mix, vec![note(0.0, 0.1, key, 110, 0.0)], 1.5, false).0
        };
        for key in [42u8, 44, 46] {
            let m = one(DrumKit::BedroomPop, mix, key);
            // Exactly the lo-fi kit's hat, through the lo-fi bus...
            assert_eq!(m, one(DrumKit::LofiPop, DrumMix::default(), key), "{key}");
            // ...and not the bedroom one.
            assert_ne!(m, one(DrumKit::BedroomPop, DrumMix::default(), key), "{key}");
        }
        for key in [36u8, 38, 49, 45] {
            assert_eq!(
                one(DrumKit::BedroomPop, mix, key),
                one(DrumKit::BedroomPop, DrumMix::default(), key),
                "{key}"
            );
        }
        // The other way round: a lo-fi preset with a bedroom kick.
        let mix = mixed(|m| m.part_mut(DrumPart::Kick).source = Some(DrumKit::BedroomPop));
        assert_eq!(
            one(DrumKit::LofiPop, mix, 36),
            one(DrumKit::BedroomPop, DrumMix::default(), 36)
        );
        // A groove of both: the sum of each kit's part alone (the two
        // buses are independent).
        let groove = vec![
            note(0.0, 0.1, 36, 110, 0.0),
            note(0.0, 0.1, 42, 90, 0.0),
            note(0.25, 0.35, 42, 70, 0.0),
            note(0.5, 0.6, 38, 105, 0.0),
            note(0.5, 0.6, 42, 90, 0.0),
        ];
        let mix = mixed(|m| m.part_mut(DrumPart::HiHats).source = Some(DrumKit::LofiPop));
        let both = render_mix(DrumKit::BedroomPop, mix, groove.clone(), 2.0, false).0;
        let bed = render(DrumKit::BedroomPop, groove.iter().filter(|n| n.pitch != 42).copied().collect(), 2.0).0;
        let lofi = render(DrumKit::LofiPop, groove.iter().filter(|n| n.pitch == 42).copied().collect(), 2.0).0;
        // (The variation seeds follow the note's place in the clip, so
        // compare loudness, not samples.)
        let sum: Vec<f32> = bed.iter().zip(&lofi).map(|(a, b)| a + b).collect();
        let db = 20.0 * (rms(&both) / rms(&sum)).log10();
        assert!(db.abs() < 1.0, "{db}");
    }

    #[test]
    fn a_piece_groups_level_and_tuning_change_it() {
        use af2_core::drums::DrumPart;
        let one = |mix: DrumMix, key: u8| {
            render_mix(DrumKit::BedroomPop, mix, vec![note(0.0, 0.1, key, 110, 0.0)], 0.6, true).0
        };
        let plain = one(DrumMix::default(), 38);
        let down = one(mixed(|m| m.part_mut(DrumPart::Snare).level_db = -6.0), 38);
        let r = rms(&down) / rms(&plain);
        assert!((r - 0.5012).abs() < 0.01, "{r}");
        // Another group's level leaves the snare alone.
        assert_eq!(one(mixed(|m| m.part_mut(DrumPart::Kick).level_db = -6.0), 38), plain);
        // Tuned up an octave: the tom's pitch (zero crossings) about doubles.
        let crossings = |x: &[f32]| x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        let tom = one(DrumMix::default(), 45);
        let up = one(mixed(|m| m.part_mut(DrumPart::Toms).tune = 12.0), 45);
        let (a, b) = (crossings(window(&tom, 0.05, 0.2)), crossings(window(&up, 0.05, 0.2)));
        assert!(b as f32 > a as f32 * 1.7 && (b as f32) < a as f32 * 2.3, "{a} {b}");
    }

    /// Power of `x` (Hann-windowed) at `f` Hz.
    fn power_at(x: &[f32], f: f32) -> f32 {
        let n = x.len();
        let w = TAU * f / RATE as f32;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let hann = 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos();
            let a = (w * i as f32) as f64;
            re += (v * hann) as f64 * a.cos();
            im += (v * hann) as f64 * a.sin();
        }
        ((re * re + im * im) / (n as f64 * n as f64)) as f32
    }

    #[test]
    fn the_lofi_bus_adds_no_bit_crush_or_aliasing() {
        // A steady 5 kHz tone through the lo-fi bus: past the saturation's
        // harmonics, nothing new may appear (a sample-rate reduction folds
        // images back down; a bit reduction adds a floor of steps). Run
        // twice, with the tone and without, and take the difference: the
        // hiss and crackle cancel exactly and leave the tone's own path.
        let f0 = 5000.0f32;
        let n = 24_000;
        let run = |amp: f32| {
            let mut bus = Bus::new(DrumKit::LofiPop, RATE as f32);
            let mut out = vec![0.0f32; n];
            let mut r = vec![0.0f32; n];
            let mut i = 0;
            while i < n {
                let m = (n - i).min(CHUNK);
                let x: Vec<f32> = (i..i + m)
                    .map(|k| amp * (TAU * f0 * k as f32 / RATE as f32).sin())
                    .collect();
                let z = vec![0.0; m];
                bus.run(true, &x, &x, &z, &mut out[i..i + m], &mut r[i..i + m]);
                i += m;
            }
            out
        };
        let with = run(0.4);
        let without = run(0.0);
        let tone: Vec<f32> = with.iter().zip(&without).map(|(a, b)| a - b).collect();
        // After the wow's delay has filled.
        let tone = &tone[4800..];
        let main = power_at(tone, f0);
        let mut worst = (0.0f32, 0.0f32);
        let mut f = 150.0f32;
        while f < 21_000.0 {
            // Away from the tone and its harmonics (the wow and flutter's
            // sidebands sit right next to them, as on real tape).
            let near = (f / f0).round() * f0;
            if (f - near).abs() > 400.0 {
                let p = power_at(tone, f);
                if p > worst.0 {
                    worst = (p, f);
                }
            }
            f += 37.0;
        }
        let db = 10.0 * (worst.0 / main).log10();
        assert!(db < -60.0, "a spur {db:.1} dB at {} Hz", worst.1);
    }

    #[test]
    fn the_lofi_snare_has_no_stepped_top_end() {
        // Dusty, band-limited: little of the snare above 12 kHz, and no
        // held (stepped) samples in it.
        let (l, _) = render(DrumKit::LofiPop, vec![note(0.0, 0.1, 38, 115, 0.0)], 0.5);
        let x = window(&l, 0.0, 0.4);
        let low = power_at(x, 3000.0) + power_at(x, 1500.0) + power_at(x, 6000.0);
        let high = power_at(x, 13_000.0) + power_at(x, 15_000.0) + power_at(x, 17_000.0);
        assert!(high < low * 0.01, "{high} vs {low}");
        let held = x.windows(2).filter(|w| w[0] == w[1] && w[0] != 0.0).count();
        assert!(held < x.len() / 1000, "{held} held samples");
    }
}
