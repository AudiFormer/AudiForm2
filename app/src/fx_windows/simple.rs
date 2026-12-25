// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A plain faceplate (big dials between the input and output bars, small
//! ones under them) for the repair tools and Pitch Shift. (The Dynamics,
//! De-Esser, Breath Gate, Speech Leveler and Gain faces are in
//! `dyn_faces.rs`.)

use super::dynamics::UNIT_W;
use super::layout::{self, GAP, HERO, KNOB, SIDE};
use super::parts;
use super::{Env, Fx};

/// A plain faceplate: the `big` dials between the input and output bars,
/// the `small` ones in a row under them.
fn plain(ui: &mut egui::Ui, fx: &mut Fx, env: &Env, title: &str, big: &[&str], small: &[&str]) {
    const BAR: f32 = 40.0;
    parts::faceplate(ui, &env.th, title, "", UNIT_W, |ui| {
        let mut weights = vec![BAR];
        weights.extend(std::iter::repeat(SIDE).take(big.len()));
        weights.push(BAR);
        let last = weights.len() - 1;
        layout::row(ui, UNIT_W, &weights, |ui, i| {
            if i == 0 {
                parts::level_bar(ui, env, false, HERO + 20.0);
            } else if i == last {
                parts::level_bar(ui, env, true, HERO + 20.0);
            } else {
                layout::centred(ui, SIDE, |ui| fx.knob(ui, big[i - 1], HERO, "", &[]));
            }
        });
        if !small.is_empty() {
            ui.add_space(GAP);
            layout::cells(ui, UNIT_W, small.len(), |ui, i| {
                fx.knob(ui, small[i], KNOB, "", &[]);
            });
        }
    });
}

pub fn noise_reducer(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    plain(ui, fx, env, "Noise Reducer", &["reduction", "strength"], &["learn", "smoothing"]);
}

pub fn hiss_reducer(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    plain(ui, fx, env, "Hiss Reducer", &["reduction", "freq"], &["strength", "learn"]);
}

pub fn room_reducer(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    plain(ui, fx, env, "Room Reducer", &["amount", "reduction"], &["decay"]);
}

pub fn click_repair(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    plain(ui, fx, env, "Click Repair", &["sensitivity", "width"], &[]);
}

pub fn clip_repair(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    plain(ui, fx, env, "Clip Repair", &["level", "output"], &["longest"]);
}

pub fn pitch_shift(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    plain(ui, fx, env, "Pitch Shift", &["semitones", "cents"], &[]);
}

#[cfg(test)]
mod tests {
    use crate::fx_windows::{ctls, Env, Fx, PANELS};

    const FACES: [&str; 12] = [
        "af.dynamics",
        "af.limiter",
        "af.deesser",
        "af.breath_gate",
        "af.speech_leveler",
        "af.noise_reducer",
        "af.hiss_reducer",
        "af.room_reducer",
        "af.click_repair",
        "af.clip_repair",
        "af.gain",
        "af.pitch_shift",
    ];

    /// Each face draws a dial for every one of its effect's controls (the
    /// switches aside), and keeps to a window's width.
    #[test]
    fn each_face_shows_every_control() {
        crate::fx::register();
        for id in FACES {
            let panel = PANELS.iter().find(|(p, _)| *p == id).expect("listed").1;
            let c = ctls(id);
            assert!(!c.is_empty(), "{id} has controls");
            let uid = egui::Id::new(("face", id));
            let mut fx = Fx {
                id: id.into(),
                vals: c.iter().map(|c| c.default as f32).collect(),
                ctls: c.clone(),
                data: None,
                new_data: None,
                new_effect: None,
                changed: false,
                released: false,
                uid,
            };
            let env = Env {
                th: crate::theme::Theme::default(),
                levels: Some((0.3, 0.2)),
                playing: true,
                spatial: false,
                rate: 48_000,
                tempo: None,
                key: uid,
            };
            let ctx = egui::Context::default();
            let mut width = 0.0;
            let mut out = None;
            for _ in 0..2 {
                out = Some(ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        width = ui.scope(|ui| panel(ui, &mut fx, &env)).response.rect.width();
                    });
                }));
            }
            // Every dial writes its control's name.
            let mut texts = String::new();
            for s in out.unwrap().shapes {
                if let egui::Shape::Text(t) = s.shape {
                    texts.push_str(t.galley.text());
                    texts.push('|');
                }
            }
            for ctl in &c {
                assert!(
                    texts.contains(crate::i18n::tr(&ctl.name).as_ref() as &str),
                    "{id}: nothing shows {} in {texts}",
                    ctl.name
                );
            }
            assert!(width < 700.0, "{id} is {width} wide");
            assert!(!fx.changed, "{id} changed nothing by being drawn");
        }
    }
}
