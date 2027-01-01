// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A check run over the effect faces that replaced the old plain dial
//! columns: each must show every control and fit a window. (The faces
//! themselves are in `dyn_faces.rs`, `restore_faces.rs` and `pitch_face.rs`.)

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
                learn: false,
                learning: false,
                changed: false,
                released: false,
                uid,
            };
            let env = Env {
                th: crate::theme::Theme::default(),
                levels: Some((0.3, 0.2)),
                playing: true,
                spatial: false,
                channels: af2_dsp::wide::labels(2),
                rate: 48_000,
                tempo: None,
                key: uid,
                heard: None,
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
            // (The reduction curve is points on the graph.)
            for ctl in c.iter().filter(|c| !c.hidden && !c.key.starts_with("curve")) {
                // (A pick-one control shows its options.)
                if !ctl.choices.is_empty() {
                    assert!(ctl.choices.iter().all(|o| texts.contains(crate::i18n::tr(o).as_ref() as &str)), "{id}: {texts}");
                    continue;
                }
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
