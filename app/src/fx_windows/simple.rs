// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Faces for the AudiForm effects that had only plain dial columns: the
//! Dynamics, De-Esser, Breath Gate and Speech Leveler units (a needle over
//! the transfer curve, like the other dynamics faces), and a plain
//! faceplate (big dials between the input and output bars, small ones
//! under them) for the repair tools, Gain and Pitch Shift.

use super::dynamics::{centre, input_db, UNIT_W};
use super::layout::{self, GAP, HERO, KNOB, SIDE};
use super::parts::{self, comp_gr};
use super::{Env, Fx};

/// The Dynamics unit (a compressor with a channel link).
pub fn dynamics(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let (thr, ratio, knee) = (fx.get("threshold"), fx.get("ratio"), fx.get("knee"));
    let mk = fx.get("makeup");
    let target = input_db(env).map_or(0.0, |i| comp_gr(i, thr, ratio, knee));
    let gr = parts::est_gr(
        ui,
        env.key.with("gr"),
        target,
        fx.get("attack"),
        fx.get("release"),
    );
    parts::faceplate(ui, &env.th, "Dynamics", "", UNIT_W, |ui| {
        layout::hero(ui, UNIT_W, SIDE, |ui, i| match i {
            0 => fx.knob(ui, "threshold", HERO, "", &[-60.0, -40.0, -20.0, 0.0]),
            1 => centre(
                ui,
                env,
                -gr,
                "GAIN REDUCTION",
                &|i| i - comp_gr(i, thr, ratio, knee) + mk,
                Some(thr),
            ),
            _ => fx.knob_fmt(ui, "ratio", HERO, "", &[1.0, 5.0, 10.0, 20.0], &|v| {
                format!("{v:.1}:1")
            }),
        });
        ui.add_space(GAP);
        let keys = ["attack", "release", "knee", "makeup"];
        layout::cells(ui, UNIT_W, keys.len(), |ui, i| {
            fx.knob(ui, keys[i], KNOB, "", &[]);
        });
        ui.add_space(GAP);
        layout::centred(ui, UNIT_W, |ui| fx.toggle(ui, "linked", ""));
    });
}

/// The De-Esser: how far over the threshold the s sounds go is cut, up to
/// the reduction limit, from the frequency up.
pub fn deesser(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let (thr, red) = (fx.get("threshold"), fx.get("reduction"));
    let target = input_db(env).map_or(0.0, |i| (i - thr).clamp(0.0, red));
    let gr = parts::est_gr(ui, env.key.with("gr"), target, 2.0, 60.0);
    parts::faceplate(ui, &env.th, "De-Esser", "", UNIT_W, |ui| {
        layout::hero(ui, UNIT_W, SIDE, |ui, i| match i {
            0 => fx.knob(ui, "threshold", HERO, "", &[-60.0, -40.0, -20.0, 0.0]),
            1 => centre(
                ui,
                env,
                -gr,
                "SIBILANCE CUT",
                &|i| i - (i - thr).clamp(0.0, red),
                Some(thr),
            ),
            _ => fx.knob(ui, "reduction", HERO, "", &[0.0, 6.0, 12.0, 18.0, 24.0]),
        });
        ui.add_space(GAP);
        layout::centred(ui, UNIT_W, |ui| {
            fx.knob(ui, "freq", KNOB, "", &[]);
        });
    });
}

/// The Breath Gate: below the threshold the level drops by the depth.
pub fn breath_gate(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let (thr, depth) = (fx.get("threshold"), fx.get("range"));
    let target = input_db(env).map_or(0.0, |i| if i < thr { -depth } else { 0.0 });
    let gr = parts::est_gr(
        ui,
        env.key.with("gr"),
        target,
        fx.get("attack"),
        fx.get("release"),
    );
    parts::faceplate(ui, &env.th, "Breath Gate", "", UNIT_W, |ui| {
        layout::hero(ui, UNIT_W, SIDE, |ui, i| match i {
            0 => fx.knob(ui, "threshold", HERO, "", &[-80.0, -60.0, -40.0, -20.0, 0.0]),
            1 => centre(
                ui,
                env,
                -gr,
                "ATTENUATION",
                &|i| if i < thr { i + depth } else { i },
                Some(thr),
            ),
            _ => fx.knob(ui, "range", HERO, "", &[-100.0, -60.0, -30.0, 0.0]),
        });
        ui.add_space(GAP);
        let keys = ["attack", "hold", "release"];
        layout::cells(ui, UNIT_W, keys.len(), |ui, i| {
            fx.knob(ui, keys[i], KNOB, "", &[]);
        });
    });
}

/// The gain the Speech Leveler works toward for a voice at `i` dB: up or
/// down to the voice level within its limits, none in the pauses.
fn leveler_gain(i: f64, target: f64, boost: f64, cut: f64, floor: f64) -> f64 {
    if i < floor {
        0.0
    } else {
        (target - i).clamp(-cut, boost)
    }
}

/// The Speech Leveler: the needle shows the gain it is giving.
pub fn speech_leveler(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let (target, boost, cut, floor) = (
        fx.get("target"),
        fx.get("max_gain"),
        fx.get("max_cut"),
        fx.get("floor"),
    );
    let speed = fx.get("speed");
    let want = input_db(env).map_or(0.0, |i| -leveler_gain(i, target, boost, cut, floor));
    let gr = parts::est_gr(ui, env.key.with("gr"), want, speed * 0.5, speed);
    parts::faceplate(ui, &env.th, "Speech Leveler", "", UNIT_W, |ui| {
        layout::hero(ui, UNIT_W, SIDE, |ui, i| match i {
            0 => fx.knob(ui, "target", HERO, "", &[-40.0, -30.0, -20.0, -10.0]),
            1 => centre(
                ui,
                env,
                -gr,
                "GAIN",
                &|i| i + leveler_gain(i, target, boost, cut, floor),
                Some(floor),
            ),
            _ => fx.knob(ui, "max_gain", HERO, "", &[0.0, 10.0, 20.0, 30.0]),
        });
        ui.add_space(GAP);
        let keys = ["max_cut", "speed", "floor"];
        layout::cells(ui, UNIT_W, keys.len(), |ui, i| {
            fx.knob(ui, keys[i], KNOB, "", &[]);
        });
    });
}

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

pub fn gain(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    plain(ui, fx, env, "Gain", &["gain"], &[]);
}

pub fn pitch_shift(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    plain(ui, fx, env, "Pitch Shift", &["semitones", "cents"], &[]);
}

#[cfg(test)]
mod tests {
    use super::leveler_gain;
    use crate::fx_windows::{ctls, Env, Fx, PANELS};

    const FACES: [&str; 11] = [
        "af.dynamics",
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

    #[test]
    fn the_leveler_lifts_quiet_speech_cuts_loud_and_leaves_pauses() {
        // Voice level -20, at most +10 / -6, pauses below -50.
        assert_eq!(leveler_gain(-35.0, -20.0, 10.0, 6.0, -50.0), 10.0);
        assert_eq!(leveler_gain(-24.0, -20.0, 10.0, 6.0, -50.0), 4.0);
        assert_eq!(leveler_gain(-5.0, -20.0, 10.0, 6.0, -50.0), -6.0);
        assert_eq!(leveler_gain(-60.0, -20.0, 10.0, 6.0, -50.0), 0.0);
    }
}
