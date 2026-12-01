// SPDX-License-Identifier: MIT OR Apache-2.0
//! Poly Synth: a small polyphonic synth, as an example native instrument
//! for AudiForm 2.
//!
//! Sixteen voices of two detuned oscillators through a resonant low-pass,
//! with an attack and release envelope. Notes, pitch bend and parameter
//! changes all land on their own sample (see `for_each_segment`), and
//! nothing is allocated while it plays: the voices are made in `new`.

use af2_plugin::{Context, EventKind, Info, Layout, NoteEvent, Param, Plugin, Tail};

const WAVE: u32 = 0;
const DETUNE: u32 = 1;
const CUTOFF: u32 = 2;
const RESONANCE: u32 = 3;
const ATTACK: u32 = 4;
const RELEASE: u32 = 5;
const VOLUME: u32 = 6;

const WAVES: [&str; 4] = ["Sine", "Sawtooth", "Square", "Triangle"];
const VOICES: usize = 16;
const PITCH_BEND: u8 = 129;
/// Pitch bend's reach, in semitones each way.
const BEND_RANGE: f32 = 2.0;

/// PolyBLEP: rounds off a step at phase `t` (0..1) for increment `dt`.
#[inline]
fn blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

#[inline]
fn osc(wave: usize, t: f32, dt: f32) -> f32 {
    match wave {
        0 => (t * std::f32::consts::TAU).sin(),
        1 => 2.0 * t - 1.0 - blep(t, dt),
        2 => {
            let sq = if t < 0.5 { 1.0 } else { -1.0 };
            sq + blep(t, dt) - blep((t + 0.5).fract(), dt)
        }
        _ => 1.0 - 4.0 * (t - 0.5).abs(),
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    active: bool,
    gate: bool,
    pitch: u8,
    channel: u8,
    /// Semitones off the key (the note's tuning).
    tune: f32,
    velocity: f32,
    env: f32,
    p1: f32,
    p2: f32,
    /// Filter memories, per side.
    s1: [f32; 2],
    s2: [f32; 2],
    /// When it started (for stealing the oldest).
    age: u64,
}

pub struct PolySynth {
    rate: f32,
    voices: [Voice; VOICES],
    clock: u64,
    wave: usize,
    detune: f32,
    cutoff: f32,
    resonance: f32,
    attack_ms: f32,
    release_ms: f32,
    gain: f32,
    /// Pitch bend per channel, in semitones.
    bend: [f32; 16],
    att_k: f32,
    rel_k: f32,
}

impl PolySynth {
    fn coeffs(&mut self) {
        let r = self.rate.max(1.0);
        self.att_k = 1.0 - (-1.0 / (self.attack_ms * 0.001 * r)).exp();
        self.rel_k = 1.0 - (-1.0 / (self.release_ms * 0.001 * r)).exp();
    }

    fn take(&mut self, id: u32, v: f32) {
        match id {
            WAVE => self.wave = (v.round().max(0.0) as usize).min(WAVES.len() - 1),
            DETUNE => self.detune = v,
            CUTOFF => self.cutoff = v,
            RESONANCE => self.resonance = v.clamp(0.0, 0.95),
            ATTACK => {
                self.attack_ms = v.max(0.1);
                self.coeffs();
            }
            RELEASE => {
                self.release_ms = v.max(1.0);
                self.coeffs();
            }
            VOLUME => self.gain = 10f32.powf(v / 20.0),
            _ => {}
        }
    }

    fn note(&mut self, n: NoteEvent) {
        match n {
            NoteEvent::On {
                pitch,
                velocity,
                channel,
                tuning,
            } => {
                self.clock += 1;
                // A free voice, else the oldest.
                let k = self
                    .voices
                    .iter()
                    .position(|v| !v.active)
                    .unwrap_or_else(|| {
                        (0..VOICES).min_by_key(|&i| self.voices[i].age).unwrap_or(0)
                    });
                let v = &mut self.voices[k];
                let restart = !v.active;
                *v = Voice {
                    active: true,
                    gate: true,
                    pitch,
                    channel,
                    tune: tuning / 100.0,
                    velocity,
                    env: if restart { 0.0 } else { v.env },
                    age: self.clock,
                    ..*v
                };
            }
            NoteEvent::Off { pitch, channel } => {
                for v in self.voices.iter_mut() {
                    if v.active && v.gate && v.pitch == pitch && v.channel == channel {
                        v.gate = false;
                    }
                }
            }
            NoteEvent::Control {
                controller,
                value,
                channel,
            } => {
                if controller == PITCH_BEND {
                    self.bend[channel as usize & 15] = (value - 0.5) * 2.0 * BEND_RANGE;
                }
            }
        }
    }
}

impl Plugin for PolySynth {
    const INFO: Info = Info::new("org.audiform.examples.poly-synth", "Poly Synth")
        .vendor("AudiForm 2 examples")
        .version("0.1.0")
        .category("Synth")
        .instrument()
        .layout(Layout::Stereo);

    fn params() -> Vec<Param> {
        vec![
            Param::choice(WAVE, "Wave", &WAVES, 1).group("Oscillator"),
            Param::new(DETUNE, "Detune", 0.0, 50.0, 8.0)
                .unit("cents")
                .group("Oscillator"),
            Param::new(CUTOFF, "Cutoff", 100.0, 18_000.0, 4000.0)
                .unit("Hz")
                .log()
                .group("Filter"),
            Param::new(RESONANCE, "Resonance", 0.0, 0.95, 0.2).group("Filter"),
            Param::new(ATTACK, "Attack", 1.0, 2000.0, 5.0)
                .unit("ms")
                .log()
                .group("Envelope"),
            Param::new(RELEASE, "Release", 5.0, 5000.0, 300.0)
                .unit("ms")
                .log()
                .group("Envelope"),
            Param::new(VOLUME, "Volume", -36.0, 6.0, -12.0)
                .unit("dB")
                .group("Output"),
        ]
    }

    fn param_text(id: u32, value: f32) -> Option<String> {
        match id {
            RESONANCE => Some(format!("{:.0}%", value / 0.95 * 100.0)),
            _ => None,
        }
    }

    fn new() -> Self {
        let mut s = PolySynth {
            rate: 48_000.0,
            voices: [Voice::default(); VOICES],
            clock: 0,
            wave: 1,
            detune: 8.0,
            cutoff: 4000.0,
            resonance: 0.2,
            attack_ms: 5.0,
            release_ms: 300.0,
            gain: 0.25,
            bend: [0.0; 16],
            att_k: 0.0,
            rel_k: 0.0,
        };
        s.coeffs();
        s
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.rate = sample_rate;
        self.coeffs();
    }

    fn reset(&mut self) {
        for v in self.voices.iter_mut() {
            *v = Voice::default();
        }
        self.bend = [0.0; 16];
    }

    fn tail(&self) -> Tail {
        // Long enough for the release to die away.
        Tail::Samples((self.release_ms * 0.001 * self.rate * 5.0) as u32)
    }

    fn process(&mut self, ctx: &mut Context<'_>) {
        ctx.for_each_segment(|seg| {
            for e in seg.events() {
                match e.kind {
                    EventKind::Param { id, value } => self.take(id, value),
                    EventKind::Note(n) => self.note(n),
                }
            }
            let rate = self.rate;
            // The filter (a TPT state-variable low-pass) for this segment.
            let g = (std::f32::consts::PI * self.cutoff.min(rate * 0.45) / rate).tan();
            let k = 2.0 - 2.0 * self.resonance;
            let a1 = 1.0 / (1.0 + g * (g + k));
            let (wave, det) = (self.wave, self.detune / 1200.0);
            let (att, rel, gain) = (self.att_k, self.rel_k, self.gain);
            let bend = self.bend;
            let Some((l, r)) = seg.stereo() else {
                return;
            };
            for v in self.voices.iter_mut().filter(|v| v.active) {
                let semis = v.pitch as f32 - 69.0 + v.tune + bend[v.channel as usize & 15];
                let f = 440.0 * (semis / 12.0).exp2();
                let d1 = (f * (-det).exp2() / rate).min(0.49);
                let d2 = (f * det.exp2() / rate).min(0.49);
                let amp = gain * (0.3 + 0.7 * v.velocity);
                for (x, y) in l.iter_mut().zip(r.iter_mut()) {
                    let target = if v.gate { 1.0 } else { 0.0 };
                    v.env += (target - v.env) * if v.gate { att } else { rel };
                    let o1 = osc(wave, v.p1, d1);
                    let o2 = osc(wave, v.p2, d2);
                    v.p1 = (v.p1 + d1).fract();
                    v.p2 = (v.p2 + d2).fract();
                    let e = v.env * amp;
                    for (side, input) in [(0, o1 * 0.7 + o2 * 0.3), (1, o1 * 0.3 + o2 * 0.7)] {
                        let v3 = input - v.s2[side];
                        let v1 = a1 * (v.s1[side] + g * v3);
                        let v2 = v.s2[side] + g * v1;
                        v.s1[side] = 2.0 * v1 - v.s1[side];
                        v.s2[side] = 2.0 * v2 - v.s2[side];
                        let out = v2 * e;
                        if side == 0 {
                            *x += out;
                        } else {
                            *y += out;
                        }
                    }
                }
                if !v.gate && v.env < 1e-4 {
                    v.active = false;
                }
            }
        });
    }
}

af2_plugin::export!(PolySynth);

#[cfg(test)]
mod tests {
    use super::*;
    use af2_plugin::host::Loaded;
    use af2_plugin::Event;

    #[test]
    fn a_note_sounds_and_dies_away_after_it_ends() {
        let p = unsafe { Loaded::from_entry(af2_plugin_entry) }.unwrap();
        assert!(p.info().is_instrument());
        assert_eq!(p.param_text(WAVE, 1.0), "Sawtooth");
        assert_eq!(p.param_text(CUTOFF, 4000.0), "4.00 kHz");
        let mut i = p.create().unwrap();
        assert!(i.prepare(48_000.0, 4800));
        let on = Event {
            offset: 100,
            kind: EventKind::Note(NoteEvent::On {
                pitch: 57,
                velocity: 1.0,
                channel: 0,
                tuning: 0.0,
            }),
        }
        .to_raw();
        let mut l = vec![0.0f32; 4800];
        let mut r = vec![0.0f32; 4800];
        assert!(i.process(&mut [&mut l, &mut r], &[on], &Default::default()));
        assert!(l[..100].iter().all(|v| *v == 0.0), "silent before the note");
        let peak = l.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.05, "{peak}");
        let off = Event {
            offset: 0,
            kind: EventKind::Note(NoteEvent::Off {
                pitch: 57,
                channel: 0,
            }),
        }
        .to_raw();
        // Two seconds after the note ends: silent again.
        for k in 0..20 {
            l.fill(0.0);
            r.fill(0.0);
            let ev = if k == 0 { vec![off] } else { Vec::new() };
            assert!(i.process(&mut [&mut l, &mut r], &ev, &Default::default()));
        }
        assert!(l.iter().all(|v| v.abs() < 1e-3));
    }
}
