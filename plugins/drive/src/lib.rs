// SPDX-License-Identifier: MIT OR Apache-2.0
//! Drive: a stereo saturator, as an example native plug-in for AudiForm 2.
//!
//! Five parameters in three sections, a list of choices, its own value
//! text, smoothed changes and sample-accurate automation, with nothing
//! allocated while it plays, and a panel of its own (`face.rs`) with an
//! output meter fed from the audio side through an atomic.

mod face;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use af2_plugin::editor::Editor;
use af2_plugin::{Context, EventKind, Info, Layout, Param, Plugin};

const DRIVE: u32 = 0;
const MODE: u32 = 1;
const TONE: u32 = 2;
const OUTPUT: u32 = 3;
const MIX: u32 = 4;

const MODES: [&str; 4] = ["Soft", "Hard", "Tube", "Fold"];

fn db(x: f32) -> f32 {
    10f32.powf(x / 20.0)
}

/// A value that glides to its target over about 10 ms (no zipper noise).
#[derive(Clone, Copy)]
struct Smooth {
    now: f32,
    target: f32,
}

impl Smooth {
    fn new(v: f32) -> Smooth {
        Smooth { now: v, target: v }
    }

    #[inline]
    fn next(&mut self, k: f32) -> f32 {
        self.now += (self.target - self.now) * k;
        self.now
    }
}

/// One channel's filter memories.
#[derive(Clone, Copy, Default)]
struct Chan {
    /// Tone low-pass.
    lp: f32,
    /// DC blocker (the tube curve is lopsided).
    dc_x: f32,
    dc_y: f32,
}

pub struct Drive {
    rate: f32,
    drive: Smooth,
    output: Smooth,
    mix: Smooth,
    mode: usize,
    tone_hz: f32,
    /// Low-pass coefficient for `tone_hz`.
    tone_k: f32,
    /// Smoothing coefficient per sample.
    glide: f32,
    dc_r: f32,
    chans: [Chan; 2],
    /// The output's peak since the panel last looked (f32 bits; the
    /// panel takes it with `swap(0)`).
    meter: Arc<AtomicU32>,
}

impl Drive {
    fn set_rate_coeffs(&mut self) {
        let r = self.rate.max(1.0);
        self.glide = 1.0 - (-1.0 / (0.010 * r)).exp();
        self.dc_r = 1.0 - std::f32::consts::TAU * 10.0 / r;
        self.tone_k = 1.0 - (-std::f32::consts::TAU * self.tone_hz.min(r * 0.45) / r).exp();
    }

    fn take(&mut self, id: u32, value: f32) {
        match id {
            DRIVE => self.drive.target = db(value),
            MODE => self.mode = (value.round().max(0.0) as usize).min(MODES.len() - 1),
            TONE => {
                self.tone_hz = value;
                self.set_rate_coeffs();
            }
            OUTPUT => self.output.target = db(value),
            MIX => self.mix.target = (value / 100.0).clamp(0.0, 1.0),
            _ => {}
        }
    }

    #[inline]
    fn shape(mode: usize, x: f32) -> f32 {
        match mode {
            0 => x.tanh(),
            1 => x.clamp(-1.0, 1.0),
            2 => {
                if x >= 0.0 {
                    1.0 - (-x).exp()
                } else {
                    -0.8 * (1.0 - (x * 1.25).exp())
                }
            }
            _ => (x * std::f32::consts::FRAC_PI_2).sin(),
        }
    }
}

impl Plugin for Drive {
    const INFO: Info = Info::new("org.audiform.examples.drive", "Drive")
        .vendor("AudiForm 2 examples")
        .version("0.1.0")
        .category("Distortion")
        .layout(Layout::Stereo)
        .editor();

    fn params() -> Vec<Param> {
        vec![
            Param::new(DRIVE, "Drive", 0.0, 36.0, 12.0).unit("dB").group("Drive"),
            Param::choice(MODE, "Mode", &MODES, 0).group("Drive"),
            Param::new(TONE, "Tone", 800.0, 20_000.0, 12_000.0)
                .unit("Hz")
                .log()
                .group("Tone"),
            Param::new(OUTPUT, "Output", -24.0, 12.0, -6.0).unit("dB").group("Output"),
            Param::new(MIX, "Mix", 0.0, 100.0, 100.0).unit("%").group("Output"),
        ]
    }

    fn param_text(id: u32, value: f32) -> Option<String> {
        match id {
            // Gains read with their sign.
            DRIVE | OUTPUT => Some(format!("{value:+.1} dB")),
            _ => None,
        }
    }

    fn new() -> Self {
        let mut d = Drive {
            rate: 48_000.0,
            drive: Smooth::new(db(12.0)),
            output: Smooth::new(db(-6.0)),
            mix: Smooth::new(1.0),
            mode: 0,
            tone_hz: 12_000.0,
            tone_k: 1.0,
            glide: 0.0,
            dc_r: 0.999,
            chans: [Chan::default(); 2],
            meter: Arc::new(AtomicU32::new(0)),
        };
        d.set_rate_coeffs();
        d
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.rate = sample_rate;
        self.set_rate_coeffs();
    }

    fn reset(&mut self) {
        self.chans = [Chan::default(); 2];
        self.drive.now = self.drive.target;
        self.output.now = self.output.target;
        self.mix.now = self.mix.target;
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
            let (k, tk, dcr, mode) = (self.glide, self.tone_k, self.dc_r, self.mode);
            let mut peak = 0f32;
            for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                let g = self.drive.next(k);
                let out = self.output.next(k);
                let mix = self.mix.next(k);
                for (x, c) in [&mut *a, &mut *b].into_iter().zip(self.chans.iter_mut()) {
                    let dry = *x;
                    let wet = Drive::shape(mode, dry * g);
                    // DC blocker, then the tone low-pass.
                    let y = wet - c.dc_x + dcr * c.dc_y;
                    c.dc_x = wet;
                    c.dc_y = if y.abs() < 1e-20 { 0.0 } else { y };
                    c.lp += (y - c.lp) * tk;
                    if c.lp.abs() < 1e-20 {
                        c.lp = 0.0;
                    }
                    *x = (dry * (1.0 - mix) + c.lp * mix) * out;
                    peak = peak.max(x.abs());
                }
            }
            // Positive floats order as their bits do: no lock, no wait.
            if peak.is_finite() {
                self.meter.fetch_max(peak.to_bits(), Ordering::Relaxed);
            }
        });
    }

    fn editor(&mut self) -> Option<Box<dyn Editor>> {
        Some(Box::new(face::Face::new(self.meter.clone())))
    }
}

af2_plugin::export!(Drive);

#[cfg(test)]
mod tests {
    use super::*;
    use af2_plugin::host::Loaded;

    #[test]
    fn it_saturates_and_names_its_values() {
        let p = unsafe { Loaded::from_entry(af2_plugin_entry) }.unwrap();
        assert_eq!(p.param_text(DRIVE, 12.0), "+12.0 dB");
        assert_eq!(p.param_text(MODE, 2.0), "Tube");
        assert_eq!(p.param_text(TONE, 440.0 * 2.0), "880 Hz");
        let mut i = p.create().unwrap();
        assert!(i.prepare(48_000.0, 512));
        let mut l: Vec<f32> = (0..512).map(|k| (k as f32 * 0.05).sin()).collect();
        let mut r = l.clone();
        // Every value at its default, as AudiForm 2 sends them first.
        let ev: Vec<_> = Drive::params()
            .iter()
            .map(|q| {
                af2_plugin::Event {
                    offset: 0,
                    kind: EventKind::Param {
                        id: q.id,
                        value: q.default,
                    },
                }
                .to_raw()
            })
            .collect();
        assert!(i.process(&mut [&mut l, &mut r], &ev, &Default::default()));
        let peak = l.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.2 && peak < 0.6, "{peak}");
        assert!(l.iter().all(|v| v.is_finite()));
    }
    #[test]
    fn its_panel_draws_and_a_drag_turns_a_knob() {
        use af2_plugin::abi;
        use af2_plugin::editor::{commands, Command};
        let p = unsafe { Loaded::from_entry(af2_plugin_entry) }.unwrap();
        assert!(p.info().has_editor);
        let mut i = p.create().unwrap();
        assert!(i.prepare(48_000.0, 512));
        let mut ed = i.create_editor().expect("a panel");
        let size = ed.size().unwrap();
        assert_eq!((size.width, size.height), (face::W, face::H));
        let values: Vec<f32> = Drive::params().iter().map(|q| q.default).collect();
        let frame = |flags: u32, dy: f32| abi::EditorInput {
            size: 0,
            flags: flags | abi::INPUT_HAS_PRESS,
            pointer_x: 66.0,
            pointer_y: 122.0 + dy,
            press_x: 66.0,
            press_y: 122.0,
            drag_x: 0.0,
            drag_y: dy,
            wheel_x: 0.0,
            wheel_y: 0.0,
            scale: 1.0,
            time: 0.0,
            values: values.as_ptr(),
            value_count: values.len() as u32,
            host: std::ptr::null_mut(),
            measure_text: None,
        };
        let f = ed.draw(&frame(0, 0.0)).unwrap();
        let texts: Vec<String> = commands(f.commands)
            .filter_map(|c| match c {
                Command::Text { text, .. } => Some(text.to_string()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "+12.0 dB"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "TUBE"), "{texts:?}");
        let down = abi::INPUT_HOVER | abi::INPUT_DOWN;
        assert_eq!(ed.draw(&frame(down | abi::INPUT_PRESSED, 0.0)).unwrap().edits.len(), 1);
        let moved = ed.draw(&frame(down, -10.0)).unwrap().edits.to_vec();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].kind, abi::EDIT_SET);
        assert!(moved[0].value > 12.0, "{:?}", moved[0]);
        let end = ed.draw(&frame(abi::INPUT_HOVER | abi::INPUT_RELEASED, 0.0)).unwrap().edits.to_vec();
        assert_eq!(end[0].kind, abi::EDIT_END);
    }
}
