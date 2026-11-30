// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The built-in drum kits' pieces: for each General MIDI drum key, the
//! recipe the drum voice in `drums.rs` synthesizes it from. Every sound
//! is made from a few parts mixed together:
//!
//! - a tone: a sine that sweeps from one pitch to another, with an
//!   optional second partial and vibrato (kick, tom, bongo, whistle...);
//! - a noise: filtered white noise, which can come in quick bursts (a
//!   clap) or be chopped by a rattle (a guiro, a vibraslap);
//! - a metal: a few square waves at unrelated pitches, band-passed (hats,
//!   cymbals, cowbell);
//! - a click: a very short filtered noise tick (a beater or stick).
//!
//! Times are T60s in seconds (the time to fall 60 dB), pitches in Hz.

use af2_core::drums::{DrumKit, DrumMix};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub level: f32,
    /// Starting pitch, and the pitch it sweeps to.
    pub f0: f32,
    pub f1: f32,
    /// Time constant of the sweep (seconds).
    pub sweep: f32,
    pub attack: f32,
    pub decay: f32,
    /// A second partial at `ratio2` times the pitch (0 = none).
    pub ratio2: f32,
    pub level2: f32,
    pub decay2: f32,
    /// Vibrato rate (Hz) and depth (a fraction of the pitch).
    pub vib_rate: f32,
    pub vib_depth: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Noise {
    pub level: f32,
    pub attack: f32,
    pub decay: f32,
    /// High-pass corner (0 = none).
    pub hp: f32,
    /// Low-pass corner, used when there is no band-pass (0 = none).
    pub lp: f32,
    /// Band-pass centre (0 = none) and its Q.
    pub bp: f32,
    pub q: f32,
    /// Quick bursts before the last one (a clap's hands), `gap` apart.
    pub bursts: u8,
    pub gap: f32,
    /// A rattle chopping the noise: its rate (Hz, 0 = none) and depth.
    pub rattle: f32,
    pub rattle_depth: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metal {
    pub level: f32,
    /// The lowest square's pitch; the others are `ratios` times it.
    pub base: f32,
    pub ratios: &'static [f32],
    pub attack: f32,
    pub decay: f32,
    pub hp: f32,
    pub bp: f32,
    pub q: f32,
}

/// One drum: its parts, and how it sits in the kit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece {
    pub tone: Tone,
    pub noise: Noise,
    pub metal: Metal,
    /// A stick or beater click: its level and low-pass.
    pub click: f32,
    pub click_lp: f32,
    /// Saturation, 0..1.
    pub drive: f32,
    pub gain_db: f32,
    /// -1 (left) to 1 (right), the drummer's view from the audience.
    pub pan: f32,
    /// How much goes to the kit's room, 0..1.
    pub room: f32,
    /// The longest it sounds (seconds); it fades out by then.
    pub len: f32,
    /// Octaves the filters close from the hardest hit to a soft one.
    pub bright: f32,
}

// Ratios for the metal squares, chosen to be unrelated to each other.
const HAT: [f32; 6] = [1.0, 1.304, 1.653, 1.897, 2.432, 2.871];
const CYM: [f32; 6] = [1.0, 1.183, 1.517, 1.761, 2.139, 2.618];
const JINGLE: [f32; 4] = [1.0, 1.37, 1.73, 2.11];
const BELL: [f32; 2] = [1.0, 1.489];

const TONE_OFF: Tone = Tone {
    level: 0.0,
    f0: 100.0,
    f1: 100.0,
    sweep: 0.0,
    attack: 0.0,
    decay: 0.2,
    ratio2: 0.0,
    level2: 0.0,
    decay2: 0.2,
    vib_rate: 0.0,
    vib_depth: 0.0,
};

const NOISE_OFF: Noise = Noise {
    level: 0.0,
    attack: 0.0,
    decay: 0.2,
    hp: 0.0,
    lp: 0.0,
    bp: 0.0,
    q: 0.707,
    bursts: 0,
    gap: 0.0,
    rattle: 0.0,
    rattle_depth: 0.0,
};

const METAL_OFF: Metal = Metal {
    level: 0.0,
    base: 400.0,
    ratios: &HAT,
    attack: 0.0,
    decay: 0.2,
    hp: 0.0,
    bp: 0.0,
    q: 1.0,
};

const BLANK: Piece = Piece {
    tone: TONE_OFF,
    noise: NOISE_OFF,
    metal: METAL_OFF,
    click: 0.0,
    click_lp: 6000.0,
    drive: 0.0,
    gain_db: 0.0,
    pan: 0.0,
    room: 0.0,
    len: 1.0,
    bright: 1.0,
};

/// The piece AF2 Drums plays for `key` with the kit preset `kit` and its
/// mix and match `mix`: the piece from the kit its group comes from, at
/// the group's level and tuning, and that kit (whose bus it goes
/// through). None for a key off the General MIDI drum map.
pub fn piece_in(kit: DrumKit, mix: &DrumMix, key: u8) -> Option<(Piece, DrumKit)> {
    let (_, src, level_db, semis) = mix.route(kit, key)?;
    let mut p = piece(src, key)?;
    p.gain_db += level_db;
    if semis != 0.0 {
        retune(&mut p, (semis / 12.0).exp2());
    }
    Some((p, src))
}

/// A piece tuned by the ratio `f`: its tone and metal by all of it, its
/// noise's filters by half as much (the wires and the air change less
/// than the head), and a higher-tuned drum rings a little shorter.
fn retune(p: &mut Piece, f: f32) {
    let half = f.sqrt();
    let ring = f.powf(-0.3);
    p.tone.f0 *= f;
    p.tone.f1 *= f;
    p.tone.decay *= ring;
    p.tone.decay2 *= ring;
    p.metal.base *= f;
    p.metal.bp *= f;
    p.metal.hp *= half;
    p.metal.decay *= ring;
    p.noise.bp *= f;
    p.noise.hp *= half;
    p.noise.lp *= half;
    p.noise.decay *= ring;
    p.noise.rattle *= f;
}

/// The piece `kit` plays for `key`, or None for a key off the General
/// MIDI drum map.
pub fn piece(kit: DrumKit, key: u8) -> Option<Piece> {
    let lofi = kit == DrumKit::LofiPop;
    let mut p = core(lofi, key).or_else(|| percussion(key))?;
    if lofi {
        // Sampled off a record: everything a little driven (warm, not
        // fuzzy), less room, cymbals cut shorter.
        p.drive = (p.drive + 0.1).min(0.7);
        p.room *= 0.5;
        // The bus's band limiting takes a little level off.
        p.gain_db += 1.5;
    } else {
        p.drive *= 0.5;
    }
    Some(p)
}

fn tom(lofi: bool, base: f32, pan: f32) -> Piece {
    let d = if lofi { 0.8 } else { 1.0 };
    Piece {
        tone: Tone {
            level: 1.0,
            f0: base * 1.45,
            f1: base,
            sweep: 0.045,
            attack: 0.0005,
            decay: (0.5 + 18.0 / base) * d,
            ratio2: 1.52,
            level2: 0.22,
            decay2: 0.18 * d,
            ..TONE_OFF
        },
        noise: Noise {
            level: 0.12,
            decay: 0.06,
            bp: base * 6.0,
            q: 0.8,
            ..NOISE_OFF
        },
        click: 0.25,
        click_lp: if lofi { 4500.0 } else { 3000.0 },
        drive: if lofi { 0.45 } else { 0.1 },
        gain_db: -8.5,
        pan,
        room: 0.4,
        len: 1.6,
        ..BLANK
    }
}

/// The kit pieces, which differ between the kits.
fn core(lofi: bool, key: u8) -> Option<Piece> {
    let hat = |decay: f32, attack: f32, gain_db: f32, len: f32| Piece {
        metal: Metal {
            level: if lofi { 0.6 } else { 0.5 },
            base: if lofi { 400.0 } else { 360.0 },
            ratios: &HAT,
            attack: attack * 0.5,
            decay,
            hp: if lofi { 6500.0 } else { 7500.0 },
            bp: if lofi { 9000.0 } else { 10_500.0 },
            q: 0.9,
        },
        noise: Noise {
            level: 0.5,
            attack,
            decay: decay * 0.85,
            hp: if lofi { 6000.0 } else { 8000.0 },
            ..NOISE_OFF
        },
        drive: if lofi { 0.3 } else { 0.0 },
        gain_db,
        pan: 0.3,
        len,
        bright: 1.5,
        ..BLANK
    };
    let cym = |base: f32, decay: f32, hp: f32, bp: f32, pan: f32, len: f32| {
        let d = if lofi { 0.75 } else { 1.0 };
        Piece {
            metal: Metal {
                level: 0.6,
                base,
                ratios: &CYM,
                attack: 0.001,
                decay: decay * d,
                hp,
                bp,
                q: 0.45,
            },
            noise: Noise {
                level: 0.45,
                attack: 0.002,
                decay: decay * 0.8 * d,
                hp: hp * 0.85,
                lp: 12_000.0,
                ..NOISE_OFF
            },
            click: 0.15,
            click_lp: 8000.0,
            drive: if lofi { 0.35 } else { 0.0 },
            gain_db: -12.0,
            pan,
            room: 0.15,
            len,
            bright: 1.3,
            ..BLANK
        }
    };
    let ride = |base: f32, ping: f32, pan: f32| Piece {
        tone: Tone {
            level: 0.2,
            f0: ping,
            f1: ping,
            decay: 0.6,
            ratio2: 1.41,
            level2: 0.5,
            decay2: 0.4,
            ..TONE_OFF
        },
        metal: Metal {
            level: 0.45,
            base,
            ratios: &CYM,
            attack: 0.0005,
            decay: if lofi { 1.8 } else { 2.4 },
            hp: 5000.0,
            bp: 8500.0,
            q: 1.2,
        },
        noise: Noise {
            level: 0.15,
            decay: 0.25,
            hp: 7000.0,
            ..NOISE_OFF
        },
        click: 0.2,
        click_lp: 9000.0,
        drive: if lofi { 0.3 } else { 0.0 },
        gain_db: -13.0,
        pan,
        room: 0.1,
        len: 3.5,
        bright: 1.3,
    };
    Some(match key {
        // Kicks: the bedroom kick muted and a little boomy (a felt
        // beater, low sweep), the lo-fi one punchy and driven.
        35 | 36 => {
            let deep = key == 35;
            if lofi {
                Piece {
                    tone: Tone {
                        level: 1.0,
                        f0: if deep { 160.0 } else { 210.0 },
                        f1: if deep { 46.0 } else { 51.0 },
                        sweep: if deep { 0.03 } else { 0.022 },
                        attack: 0.0005,
                        decay: if deep { 0.6 } else { 0.48 },
                        ..TONE_OFF
                    },
                    noise: Noise {
                        level: 0.1,
                        decay: 0.02,
                        lp: 4000.0,
                        ..NOISE_OFF
                    },
                    click: 0.45,
                    click_lp: 5000.0,
                    drive: 0.6,
                    gain_db: -3.0,
                    len: 1.0,
                    ..BLANK
                }
            } else {
                Piece {
                    tone: Tone {
                        level: 1.0,
                        f0: if deep { 95.0 } else { 125.0 },
                        f1: if deep { 45.0 } else { 52.0 },
                        sweep: if deep { 0.05 } else { 0.035 },
                        attack: 0.001,
                        decay: if deep { 0.6 } else { 0.5 },
                        ratio2: 1.6,
                        level2: 0.06,
                        decay2: 0.12,
                        ..TONE_OFF
                    },
                    noise: Noise {
                        level: 0.08,
                        attack: 0.001,
                        decay: 0.035,
                        lp: 1600.0,
                        ..NOISE_OFF
                    },
                    click: 0.12,
                    click_lp: 1500.0,
                    drive: 0.2,
                    gain_db: -3.0,
                    room: 0.08,
                    len: 1.0,
                    ..BLANK
                }
            }
        }
        // Side stick: a woody knock on the rim.
        37 => Piece {
            tone: Tone {
                level: 0.7,
                f0: 540.0,
                f1: 480.0,
                sweep: 0.01,
                decay: 0.06,
                ratio2: 2.27,
                level2: 0.5,
                decay2: 0.04,
                ..TONE_OFF
            },
            noise: Noise {
                level: 0.35,
                decay: 0.04,
                bp: 2400.0,
                q: 1.5,
                ..NOISE_OFF
            },
            click: 0.4,
            click_lp: 7000.0,
            drive: if lofi { 0.3 } else { 0.0 },
            gain_db: -9.0,
            room: 0.35,
            len: 0.4,
            ..BLANK
        },
        // Snares: a body and the wires. The bedroom snare darker with a
        // short room and a little rattle left in the wires; the lo-fi
        // one crunchier.
        38 | 40 => {
            let two = key == 40;
            if lofi {
                Piece {
                    tone: Tone {
                        level: 0.6,
                        f0: if two { 290.0 } else { 250.0 },
                        f1: if two { 235.0 } else { 200.0 },
                        sweep: 0.015,
                        decay: if two { 0.11 } else { 0.14 },
                        ratio2: 1.58,
                        level2: 0.3,
                        decay2: 0.07,
                        ..TONE_OFF
                    },
                    noise: Noise {
                        level: 0.8,
                        decay: if two { 0.2 } else { 0.26 },
                        hp: if two { 1800.0 } else { 1200.0 },
                        lp: 9000.0,
                        ..NOISE_OFF
                    },
                    click: 0.35,
                    click_lp: 6000.0,
                    drive: if two { 0.55 } else { 0.45 },
                    gain_db: -3.5,
                    room: 0.3,
                    len: 1.0,
                    ..BLANK
                }
            } else {
                Piece {
                    tone: Tone {
                        level: 0.55,
                        f0: if two { 265.0 } else { 230.0 },
                        f1: if two { 215.0 } else { 188.0 },
                        sweep: 0.02,
                        decay: if two { 0.13 } else { 0.16 },
                        ratio2: 1.58,
                        level2: 0.35,
                        decay2: 0.09,
                        ..TONE_OFF
                    },
                    noise: Noise {
                        level: 0.6,
                        attack: 0.0005,
                        decay: if two { 0.26 } else { 0.34 },
                        hp: if two { 1500.0 } else { 900.0 },
                        lp: if two { 8500.0 } else { 6500.0 },
                        // The wires buzz on a little after the hit.
                        rattle: 95.0,
                        rattle_depth: 0.25,
                        ..NOISE_OFF
                    },
                    click: 0.25,
                    click_lp: 4000.0,
                    drive: 0.1,
                    gain_db: -3.0,
                    room: 0.5,
                    len: 1.0,
                    ..BLANK
                }
            }
        }
        // Clap: four quick bursts of band-passed noise, then the tail.
        39 => Piece {
            noise: Noise {
                level: 1.0,
                decay: if lofi { 0.2 } else { 0.24 },
                hp: 500.0,
                bp: if lofi { 1400.0 } else { 1150.0 },
                q: 1.3,
                bursts: 3,
                gap: 0.0105,
                ..NOISE_OFF
            },
            drive: if lofi { 0.4 } else { 0.0 },
            gain_db: -2.0,
            room: 0.55,
            len: 0.9,
            ..BLANK
        },
        // Toms, low to high.
        41 => tom(lofi, 82.0, 0.45),
        43 => tom(lofi, 98.0, 0.3),
        45 => tom(lofi, 113.0, 0.15),
        47 => tom(lofi, 131.0, 0.0),
        48 => tom(lofi, 151.0, -0.15),
        50 => tom(lofi, 176.0, -0.3),
        // Hats: soft-edged and tight (brushed-like attack) in the bedroom
        // kit, crunchy in the lo-fi one.
        42 => hat(
            if lofi { 0.06 } else { 0.07 },
            if lofi { 0.001 } else { 0.003 },
            -12.0,
            0.4,
        ),
        44 => hat(0.045, 0.006, -10.0, 0.3),
        46 => hat(if lofi { 0.9 } else { 1.1 }, 0.003, -14.0, 1.8),
        // Cymbals.
        49 => cym(420.0, 2.0, 4000.0, 6500.0, -0.35, 3.5),
        57 => cym(470.0, 2.3, 4200.0, 7000.0, 0.4, 3.8),
        55 => cym(520.0, 0.9, 5000.0, 8000.0, -0.5, 1.6),
        52 => Piece {
            noise: Noise {
                bp: 4500.0,
                q: 0.5,
                lp: 0.0,
                ..cym(0.0, 1.3, 0.0, 0.0, 0.0, 0.0).noise
            },
            metal: Metal {
                bp: 3800.0,
                q: 0.6,
                hp: 2000.0,
                ..cym(330.0, 1.3, 2000.0, 3800.0, 0.0, 0.0).metal
            },
            drive: 0.5,
            ..cym(330.0, 1.3, 2000.0, 3800.0, 0.5, 2.5)
        },
        51 => ride(560.0, 3100.0, -0.3),
        59 => ride(610.0, 3400.0, 0.35),
        53 => Piece {
            tone: Tone {
                level: 0.6,
                f0: 1180.0,
                f1: 1180.0,
                decay: 1.4,
                ratio2: 2.37,
                level2: 0.5,
                decay2: 0.8,
                ..TONE_OFF
            },
            metal: Metal {
                level: 0.3,
                base: 600.0,
                ratios: &CYM,
                decay: 1.2,
                hp: 3000.0,
                bp: 5500.0,
                q: 1.5,
                ..METAL_OFF
            },
            click: 0.2,
            click_lp: 9000.0,
            gain_db: -14.0,
            pan: -0.3,
            room: 0.1,
            len: 2.5,
            ..BLANK
        },
        // Tambourine: jingles shaken in three quick bursts.
        54 => Piece {
            metal: Metal {
                level: 0.5,
                base: 2600.0,
                ratios: &JINGLE,
                decay: 0.25,
                hp: 6000.0,
                bp: 9000.0,
                q: 0.7,
                ..METAL_OFF
            },
            noise: Noise {
                level: 0.6,
                decay: 0.2,
                hp: 7000.0,
                bursts: 2,
                gap: 0.014,
                ..NOISE_OFF
            },
            drive: if lofi { 0.3 } else { 0.0 },
            gain_db: -14.0,
            pan: 0.5,
            room: 0.2,
            len: 0.7,
            bright: 1.3,
            ..BLANK
        },
        // Shakers.
        69 => Piece {
            noise: Noise {
                level: 1.0,
                attack: 0.008,
                decay: 0.12,
                hp: 5500.0,
                ..NOISE_OFF
            },
            gain_db: -15.0,
            pan: 0.4,
            room: 0.15,
            len: 0.3,
            ..BLANK
        },
        70 => Piece {
            noise: Noise {
                level: 1.0,
                attack: 0.004,
                decay: 0.07,
                hp: 4500.0,
                bp: 7500.0,
                q: 0.8,
                ..NOISE_OFF
            },
            gain_db: -13.0,
            pan: -0.4,
            room: 0.15,
            len: 0.25,
            ..BLANK
        },
        _ => return None,
    })
}

/// The hand percussion, the same in both kits (the lo-fi kit's drive and
/// bus still colour it).
fn percussion(key: u8) -> Option<Piece> {
    let tone = |f0: f32, f1: f32, sweep: f32, decay: f32, r2: f32, l2: f32, d2: f32| Tone {
        level: 1.0,
        f0,
        f1,
        sweep,
        attack: 0.0005,
        decay,
        ratio2: r2,
        level2: l2,
        decay2: d2,
        ..TONE_OFF
    };
    let slap = |level: f32, bp: f32, decay: f32| Noise {
        level,
        decay,
        bp,
        q: 1.0,
        ..NOISE_OFF
    };
    Some(match key {
        56 => Piece {
            metal: Metal {
                level: 1.0,
                base: 545.0,
                ratios: &BELL,
                decay: 0.35,
                bp: 850.0,
                q: 1.2,
                ..METAL_OFF
            },
            click: 0.15,
            gain_db: -14.0,
            pan: -0.2,
            room: 0.2,
            len: 0.8,
            ..BLANK
        },
        58 => Piece {
            noise: Noise {
                level: 0.9,
                decay: 1.1,
                bp: 3200.0,
                q: 2.0,
                rattle: 24.0,
                rattle_depth: 0.95,
                ..NOISE_OFF
            },
            metal: Metal {
                level: 0.3,
                base: 900.0,
                decay: 0.9,
                bp: 4000.0,
                q: 2.0,
                ..METAL_OFF
            },
            gain_db: -15.0,
            pan: 0.4,
            room: 0.2,
            len: 1.6,
            ..BLANK
        },
        // Bongos and congas: a short pitch drop and a slap of noise.
        60 | 61 => {
            let hi = key == 60;
            Piece {
                tone: tone(
                    if hi { 480.0 } else { 340.0 },
                    if hi { 420.0 } else { 292.0 },
                    0.02,
                    if hi { 0.2 } else { 0.25 },
                    1.62,
                    0.2,
                    0.08,
                ),
                noise: slap(0.25, 2500.0, 0.025),
                click: 0.2,
                gain_db: -14.0,
                pan: if hi { 0.35 } else { 0.25 },
                room: 0.25,
                len: 0.6,
                ..BLANK
            }
        }
        62 => Piece {
            tone: tone(370.0, 342.0, 0.015, 0.07, 1.5, 0.12, 0.05),
            noise: slap(0.45, 1800.0, 0.03),
            click: 0.25,
            gain_db: -13.0,
            pan: -0.25,
            room: 0.25,
            len: 0.4,
            ..BLANK
        },
        63 | 64 => {
            let hi = key == 63;
            Piece {
                tone: tone(
                    if hi { 350.0 } else { 252.0 },
                    if hi { 332.0 } else { 236.0 },
                    0.02,
                    if hi { 0.45 } else { 0.5 },
                    1.5,
                    0.12,
                    0.15,
                ),
                noise: slap(0.15, 1500.0, 0.03),
                click: 0.15,
                gain_db: -13.0,
                pan: if hi { -0.25 } else { -0.4 },
                room: 0.25,
                len: 0.9,
                ..BLANK
            }
        }
        // Timbales: a bright head and a ringing shell.
        65 | 66 => {
            let hi = key == 65;
            Piece {
                tone: tone(
                    if hi { 530.0 } else { 390.0 },
                    if hi { 505.0 } else { 368.0 },
                    0.01,
                    0.55,
                    1.59,
                    0.35,
                    0.35,
                ),
                metal: Metal {
                    level: 0.2,
                    base: if hi { 700.0 } else { 560.0 },
                    decay: 0.3,
                    bp: 3500.0,
                    q: 1.5,
                    ..METAL_OFF
                },
                click: 0.4,
                click_lp: 8000.0,
                gain_db: -14.0,
                pan: if hi { 0.3 } else { 0.15 },
                room: 0.25,
                len: 1.0,
                ..BLANK
            }
        }
        67 | 68 => {
            let f = if key == 67 { 910.0 } else { 680.0 };
            Piece {
                tone: tone(f, f, 0.0, 0.5, 2.46, 0.4, 0.25),
                click: 0.15,
                click_lp: 9000.0,
                gain_db: -15.0,
                pan: if key == 67 { -0.35 } else { -0.25 },
                room: 0.2,
                len: 0.9,
                ..BLANK
            }
        }
        // Whistles: a warbling sine, cut short or held.
        71 | 72 => {
            let short = key == 71;
            Piece {
                tone: Tone {
                    attack: 0.012,
                    vib_rate: 32.0,
                    vib_depth: 0.02,
                    ..tone(
                        if short { 2350.0 } else { 2250.0 },
                        if short { 2350.0 } else { 2250.0 },
                        0.0,
                        3.0,
                        0.0,
                        0.0,
                        0.0,
                    )
                },
                gain_db: -21.0,
                pan: -0.3,
                room: 0.2,
                len: if short { 0.14 } else { 0.5 },
                ..BLANK
            }
        }
        // Guiros: noise chopped into a scrape.
        73 | 74 => {
            let short = key == 73;
            Piece {
                noise: Noise {
                    level: 1.0,
                    attack: 0.01,
                    decay: if short { 1.0 } else { 1.5 },
                    bp: 3300.0,
                    q: 2.0,
                    rattle: if short { 55.0 } else { 42.0 },
                    rattle_depth: 1.0,
                    ..NOISE_OFF
                },
                gain_db: -11.0,
                pan: 0.3,
                room: 0.2,
                len: if short { 0.12 } else { 0.42 },
                ..BLANK
            }
        }
        75 => Piece {
            tone: tone(2450.0, 2450.0, 0.0, 0.09, 0.0, 0.0, 0.0),
            click: 0.15,
            click_lp: 9000.0,
            gain_db: -14.0,
            pan: -0.35,
            room: 0.25,
            len: 0.3,
            ..BLANK
        },
        76 | 77 => {
            let f = if key == 76 { 1750.0 } else { 1200.0 };
            Piece {
                tone: tone(f, f, 0.0, 0.08, 2.7, 0.3, 0.04),
                click: 0.3,
                click_lp: 9000.0,
                gain_db: -14.0,
                pan: if key == 76 { 0.25 } else { 0.15 },
                room: 0.25,
                len: 0.3,
                ..BLANK
            }
        }
        // Cuicas: the mute one drops, the open one squeals upward.
        78 => Piece {
            tone: Tone {
                attack: 0.004,
                ..tone(600.0, 430.0, 0.04, 0.18, 0.0, 0.0, 0.0)
            },
            noise: slap(0.1, 800.0, 0.1),
            gain_db: -12.0,
            pan: -0.2,
            room: 0.2,
            len: 0.3,
            ..BLANK
        },
        79 => Piece {
            tone: Tone {
                attack: 0.01,
                ..tone(320.0, 680.0, 0.1, 0.7, 0.0, 0.0, 0.0)
            },
            noise: slap(0.08, 900.0, 0.3),
            gain_db: -13.0,
            pan: -0.2,
            room: 0.2,
            len: 0.5,
            ..BLANK
        },
        // Triangles: two high partials and a little shimmer.
        80 | 81 => {
            let open = key == 81;
            Piece {
                tone: tone(
                    4250.0,
                    4250.0,
                    0.0,
                    if open { 2.6 } else { 0.14 },
                    2.33,
                    0.4,
                    if open { 1.8 } else { 0.1 },
                ),
                metal: Metal {
                    level: 0.15,
                    base: 3000.0,
                    decay: if open { 1.5 } else { 0.1 },
                    bp: 9000.0,
                    q: 2.0,
                    ..METAL_OFF
                },
                gain_db: -19.0,
                pan: 0.4,
                room: 0.15,
                len: if open { 3.5 } else { 0.3 },
                bright: 0.8,
                ..BLANK
            }
        }
        _ => return None,
    })
}
