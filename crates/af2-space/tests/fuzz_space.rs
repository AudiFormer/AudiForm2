// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Property and fuzz tests over 3D Space: placing a source anywhere (and
//! beyond the room's edges) on every layout, rendering a stereo or mono
//! file onto a bed with every upmix choice, and monitoring a bed
//! binaurally or folded, at 22.05 to 192 kHz, with silence, DC, an
//! impulse, full scale, noise beyond full scale and denormal-level noise.
//! Nothing may panic, give a NaN or infinity or run away; gains stay
//! finite and power-sane; tails die to true zero (no denormal hum).
//! Every random choice comes from a fixed seed.

use af2_space::render::{spatialize_with, LfeMode, Upmix};
use af2_space::{
    point_gains, source_gains, speakers, Binaural, Monitor, Monitoring, Placement, SpaceLayout,
    SpacePos, SpatializeMode,
};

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
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn bi(&mut self) -> f32 {
        (self.unit() * 2.0 - 1.0) as f32
    }
    /// -lim..lim.
    fn span(&mut self, lim: f64) -> f64 {
        (self.unit() * 2.0 - 1.0) * lim
    }
}

const MODES: [SpatializeMode; 5] = [
    SpatializeMode::SideSpread,
    SpatializeMode::Matrix,
    SpatializeMode::Ambience,
    SpatializeMode::HeightLift,
    SpatializeMode::Steer,
];

const RATES: [u32; 6] = [22_050, 44_100, 48_000, 64_000, 96_000, 192_000];

/// A position anywhere, the room's edges and well past them included.
fn random_pos(rng: &mut Rng) -> SpacePos {
    SpacePos {
        x: rng.span(1.5),
        y: rng.span(1.5),
        z: rng.span(1.5),
        size: rng.unit() * 1.5 - 0.2,
        width: rng.span(2.0),
        rotation: rng.span(720.0),
        lfe: rng.unit() * 1.5 - 0.2,
        spread: rng.unit() * 1.5 - 0.2,
        spatialize: rng.unit() * 1.5 - 0.2,
        spatialize_mode: MODES[(rng.next() % 5) as usize],
    }
}

/// The corners and middle of the room, and the edges of every control.
fn edge_positions() -> Vec<SpacePos> {
    let mut v = Vec::new();
    for x in [-1.0, 0.0, 1.0] {
        for y in [-1.0, 0.0, 1.0] {
            for z in [-1.0, 0.0, 1.0] {
                for (size, spread) in [(0.0, 0.0), (1.0, 1.0)] {
                    v.push(SpacePos {
                        x,
                        y,
                        z,
                        size,
                        spread,
                        ..SpacePos::default()
                    });
                }
            }
        }
    }
    v
}

#[test]
fn speaker_gains_are_finite_and_sane_anywhere() {
    let mut rng = Rng::new(1);
    for layout in SpaceLayout::ALL {
        let n = speakers(layout).len();
        let mut positions = edge_positions();
        positions.extend((0..300).map(|_| random_pos(&mut rng)));
        for pos in &positions {
            let g = point_gains(
                layout,
                pos.x as f32,
                pos.y as f32,
                pos.z as f32,
                pos.size as f32,
            );
            assert_eq!(g.len(), n);
            let power: f32 = g.iter().map(|v| v * v).sum();
            assert!(
                g.iter().all(|v| v.is_finite() && *v >= -1e-6 && *v <= 1.5),
                "{layout:?} {pos:?}: {g:?}"
            );
            assert!(
                power.is_finite() && power < 4.0,
                "{layout:?} {pos:?}: power {power}"
            );
            for stereo in [false, true] {
                for side in source_gains(layout, pos, stereo) {
                    assert!(
                        side.iter().all(|v| v.is_finite() && v.abs() <= 2.0),
                        "{layout:?} {pos:?}"
                    );
                }
                let p = Placement::new(layout, pos, stereo);
                for v in p
                    .bed
                    .iter()
                    .flat_map(|s| s.iter())
                    .chain(p.spread.iter())
                    .chain(p.side.iter())
                {
                    assert!(
                        v.is_finite() && v.abs() <= 2.0,
                        "{layout:?} {pos:?}: placement {v}"
                    );
                }
                assert!(p.lfe.is_finite() && p.center.is_finite() && p.steer.is_finite());
            }
        }
    }
}

fn input(kind: usize, rate: u32, frames: usize, channels: usize, rng: &mut Rng) -> Vec<Vec<f32>> {
    let period = (rate as usize / 220).max(2);
    (0..channels)
        .map(|_| {
            (0..frames)
                .map(|f| match kind {
                    0 => 0.0,
                    1 => 0.7,
                    2 => (f == 0) as u8 as f32,
                    3 => {
                        if f % period < period / 2 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    4 => 2.0 * rng.bi(),
                    5 => 1e-38 * rng.bi(),
                    _ => {
                        if f < frames / 6 {
                            rng.bi()
                        } else {
                            0.0
                        }
                    }
                })
                .collect()
        })
        .collect()
}

#[test]
fn rendering_onto_a_bed_takes_any_input_position_and_upmix() {
    let mut rng = Rng::new(2);
    let mut problems = Vec::new();
    let mut k = 0usize;
    for layout in SpaceLayout::ALL {
        let n = speakers(layout).len();
        for &rate in &RATES {
            for _ in 0..4 {
                k += 1;
                let pos = random_pos(&mut rng);
                let up = Upmix {
                    exact: k % 2 == 0,
                    divergence: rng.unit() as f32 * 1.4 - 0.2,
                    dialogue: rng.unit() as f32 * 1.4 - 0.2,
                    center_lows: k % 3 == 0,
                    lfe_mode: if k % 2 == 0 {
                        LfeMode::Copy
                    } else {
                        LfeMode::Split
                    },
                    lfe_hz: [10.0, 30.0, 120.0, 250.0, 1000.0][k % 5],
                    ambient_height: rng.unit() as f32 * 1.4 - 0.2,
                    keep_center_low: k % 4 < 2,
                    diffusion: rng.unit() as f32 * 1.4 - 0.2,
                    rear_hf_db: rng.span(24.0) as f32,
                    top_hf_db: rng.span(24.0) as f32,
                };
                let kind = k % 7;
                let channels = 1 + k % 2;
                let frames = [0usize, 1, 3, 1000, rate as usize / 4][k % 5];
                let src = input(kind, rate, frames, channels, &mut rng);
                let peak_in = src.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
                let r = std::panic::catch_unwind(|| spatialize_with(layout, &pos, &up, rate, &src));
                let Ok(bed) = r else {
                    problems.push(format!("{layout:?} {rate} {pos:?} {frames}: PANIC"));
                    continue;
                };
                if bed.len() != n || bed.iter().any(|c| c.len() != frames) {
                    problems.push(format!(
                        "{layout:?}: {} channels of {:?}",
                        bed.len(),
                        bed.first().map(|c| c.len())
                    ));
                }
                // Shelves up to +24 dB on the rears and heights.
                let ceil = 16.0 * peak_in.max(1.0) * 16.0;
                if let Some(v) = bed
                    .iter()
                    .flatten()
                    .find(|v| !v.is_finite() || v.abs() > ceil)
                {
                    problems.push(format!(
                        "{layout:?} {rate} Hz kind {kind} {frames} frames {pos:?} {up:?}: {v}"
                    ));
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
fn monitoring_a_bed_stays_clean_and_falls_silent() {
    let mut rng = Rng::new(3);
    let mut problems = Vec::new();
    for (li, layout) in SpaceLayout::ALL.into_iter().enumerate() {
        let n = speakers(layout).len();
        // Two rates per layout, every rate over the layouts.
        for &rate in &[RATES[li % 6], RATES[(li + 3) % 6]] {
            for monitor in [Monitor::Binaural, Monitor::StereoFold, Monitor::Speakers] {
                let mut m = Monitoring::new(layout, monitor, rate);
                for kind in 0..7 {
                    let frames = rate as usize / 10;
                    let chans = input(kind, rate, frames, n, &mut rng);
                    let bed: Vec<f32> = (0..frames)
                        .flat_map(|f| chans.iter().map(move |c| c[f]))
                        .collect();
                    let peak_in = bed.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                    let mut out = vec![0.0f32; frames * 2];
                    // Blocks of changing size, as a host sends them.
                    let mut at = 0;
                    let mut b = 0;
                    while at < frames {
                        let len = [1usize, 32, 480, 4096, 7][b % 5].min(frames - at);
                        m.process(
                            &bed[at * n..(at + len) * n],
                            &mut out[at * 2..(at + len) * 2],
                        );
                        at += len;
                        b += 1;
                    }
                    let ceil = 16.0 * peak_in.max(1.0) * n as f32;
                    if let Some(v) = out.iter().find(|v| !v.is_finite() || v.abs() > ceil) {
                        problems.push(format!("{layout:?} {rate} {monitor:?} kind {kind}: {v}"));
                    }
                }
                // Then silence: within a few seconds, true silence.
                let block = rate as usize / 10;
                let silent = vec![0.0f32; block * n];
                let mut out = vec![0.0f32; block * 2];
                let mut denormal_blocks = 0;
                let mut quiet = 0;
                for _ in 0..80 {
                    m.process(&silent, &mut out);
                    if out.iter().any(|v| v.is_subnormal()) {
                        denormal_blocks += 1;
                    }
                    quiet = if out.iter().all(|v| v.abs() < 1e-5) {
                        quiet + 1
                    } else {
                        0
                    };
                }
                if quiet < 40 {
                    problems.push(format!("{layout:?} {rate} {monitor:?}: tail not silent"));
                }
                denormal_watch::clear();
                for _ in 0..10 {
                    m.process(&silent, &mut out);
                }
                if denormal_watch::touched() {
                    problems.push(format!(
                        "{layout:?} {rate} {monitor:?}: computing with denormals in silence"
                    ));
                }
                if denormal_blocks > 2 {
                    problems.push(format!("{layout:?} {rate} {monitor:?}: denormals in {denormal_blocks} silent blocks"));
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
fn a_reset_binaural_monitor_is_as_new() {
    let mut rng = Rng::new(4);
    for layout in SpaceLayout::ALL {
        for &rate in &[44_100u32, 96_000] {
            let n = speakers(layout).len();
            let frames = rate as usize / 5;
            let probe: Vec<f32> = (0..frames * n)
                .map(|i| if i < n { 1.0 } else { 0.0 })
                .collect();
            let mut fresh = Binaural::new(layout, rate);
            let mut a = vec![0.0f32; frames * 2];
            fresh.process(&probe, &mut a);
            let mut used = Binaural::new(layout, rate);
            let loud: Vec<f32> = (0..frames * n).map(|_| rng.bi()).collect();
            let mut junk = vec![0.0f32; frames * 2];
            used.process(&loud, &mut junk);
            used.reset();
            let mut b = vec![0.0f32; frames * 2];
            used.process(&probe, &mut b);
            let diff = a
                .iter()
                .zip(&b)
                .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
            assert!(diff < 1e-6, "{layout:?} {rate}: {diff}");
        }
    }
}

/// A burst then a long silence, rendered onto every layout with every
/// way of spreading it: the tail ends in true silence, not denormals.
#[test]
fn a_rendered_tail_ends_in_true_silence() {
    let mut rng = Rng::new(5);
    let mut problems = Vec::new();
    for layout in SpaceLayout::ALL {
        for (mi, mode) in MODES.into_iter().enumerate() {
            let rate = [22_050u32, 48_000, 96_000][mi % 3];
            let frames = rate as usize * 4;
            let mut src = input(6, rate, frames, 2, &mut rng);
            for c in &mut src {
                for v in c[rate as usize / 2..].iter_mut() {
                    *v = 0.0;
                }
            }
            let pos = SpacePos {
                spread: 0.8,
                spatialize: 0.8,
                spatialize_mode: mode,
                lfe: 0.5,
                ..SpacePos::default()
            };
            let up = Upmix {
                lfe_mode: LfeMode::Split,
                center_lows: true,
                dialogue: 0.5,
                rear_hf_db: -6.0,
                top_hf_db: 3.0,
                ambient_height: 0.5,
                ..Upmix::default()
            };
            let bed = spatialize_with(layout, &pos, &up, rate, &src);
            for (c, ch) in bed.iter().enumerate() {
                let tail = &ch[rate as usize * 3..];
                let n = tail.iter().filter(|v| v.is_subnormal()).count();
                if n > 0 {
                    problems.push(format!("{layout:?} {mode:?} {rate}: channel {c} has {n} denormals 2.5 s into silence"));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} problems
{}",
        problems.len(),
        problems.join(
            "
"
        )
    );
}

/// The per-sample parts a live 3D Space track runs (Place Elements, the
/// room's diffusers, the LFE filter): after a burst, a silence that
/// costs nothing extra (no arithmetic on denormal numbers inside) and
/// gives true zeros.
#[test]
fn the_live_room_parts_fall_truly_silent() {
    use af2_space::diffuse::{Decorrelator, Diffuser};
    use af2_space::lfe::LfeFilter;
    use af2_space::steer::Steer;
    let mut rng = Rng::new(6);
    let mut problems = Vec::new();
    for layout in SpaceLayout::ALL {
        let n = speakers(layout).len();
        for &rate in &[22_050u32, 48_000, 192_000] {
            let pos = SpacePos {
                spread: 0.9,
                spatialize: 0.9,
                ..SpacePos::default()
            };
            let place = Placement::new(layout, &pos, true);
            let mut steer = Steer::new(layout, rate, 3);
            steer.set_diffusion(0.7);
            let mut diff = Diffuser::new(rate, 1);
            let mut dec = Decorrelator::new(rate, 2);
            let mut lfe = LfeFilter::new(rate);
            let mut out = vec![0.0f32; n];
            let mut frame = vec![0.0f32; n];
            let mut run = |l: f32, r: f32, out: &mut [f32], frame: &mut [f32]| -> f32 {
                steer.run(l, r, out);
                frame.fill(0.0);
                diff.run(l, r, &place, frame);
                let d = dec.run(l);
                let y = lfe.run(l + r);
                out.iter()
                    .chain(frame.iter())
                    .chain(d.iter())
                    .fold(y.abs(), |m, v| m.max(v.abs()))
            };
            for _ in 0..rate / 4 {
                let (l, r) = (rng.bi(), rng.bi());
                run(l, r, &mut out, &mut frame);
            }
            // Slow smoothing (high Diffusion) takes a few seconds to pass
            // down through the denormals; after that, none.
            for _ in 0..rate * 8 {
                run(0.0, 0.0, &mut out, &mut frame);
            }
            denormal_watch::clear();
            let mut loudest = 0.0f32;
            for _ in 0..rate / 2 {
                loudest = loudest.max(run(0.0, 0.0, &mut out, &mut frame));
            }
            if denormal_watch::touched() {
                problems.push(format!(
                    "{layout:?} {rate}: computing with denormals 8 s into silence"
                ));
            }
            if loudest != 0.0 {
                problems.push(format!(
                    "{layout:?} {rate}: still {loudest:e} 8 s into silence"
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
