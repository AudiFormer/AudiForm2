// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The insides of three effect windows, rebuilt after the project lead's
//! Audiform windows (see docs/clean-room.md):
//!
//! * **Tube Preamp** and **Opto Leveler** (`TubePanel.svelte`,
//!   `NeedleMeter.svelte`): a charcoal faceplate with brass trim, big
//!   numbered dials either side of a cream needle meter with lever
//!   switches under it, and small dials for the rest.
//! * **Limiter** (`LimiterPanel.svelte`, `SliderRow.svelte`): Peak or
//!   True peak at the top, long numbered sliders for the maximum level,
//!   input boost, look-ahead and release, and Link channels.
//!
//! Each faceplate's own colours are blended into the theme (mostly its
//! own on a dark theme, a tint on a light one), so the dials and value
//! boxes read on it. The needle follows the level worked out from the
//! rack's meters, as the effect's own meter is not plumbed to the app.

use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Rounding, Sense, Shape, Stroke};

use super::layout::{self, GAP, GAP_S};
use super::parts::{self, comp_gr};
use super::{Env, Fx};
use crate::theme::{c, ca, lerp, Rgb, Theme};
use crate::widgets;

// ------------------------------------------------------------ Looks

/// A faceplate's colours: face (top, bottom), ink, light and trim.
struct Look {
    face: Rgb,
    face2: Rgb,
    ink: Rgb,
    glow: Rgb,
    trim: Rgb,
}

/// The tube units': charcoal with amber ink and brass trim.
const TUBE: Look = Look {
    face: [0x2c, 0x2d, 0x30],
    face2: [0x1f, 0x20, 0x22],
    ink: [0xea, 0xdf, 0xc4],
    glow: [0xd9, 0xa4, 0x41],
    trim: [0x8a, 0x6a, 0x2d],
};

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = lerp(a, b, t);
    [m.r(), m.g(), m.b()]
}

/// The theme with a faceplate's colours blended in.
fn tinted(th: &Theme, look: &Look) -> Theme {
    let mut t = th.clone();
    if th.dark {
        t.panel_raised = mix(th.panel_raised, look.face, 0.85);
        t.background = mix(th.background, look.face2, 0.85);
        t.panel = mix(th.panel, look.face2, 0.7);
        t.accent = mix(th.accent, look.glow, 0.9);
        t.text = mix(th.text, look.ink, 0.75);
        t.text_dim = mix(th.text_dim, mix(look.ink, look.face, 0.45), 0.6);
        t.border = mix(th.border, look.face2, 0.4);
    } else {
        t.panel_raised = mix(th.panel_raised, look.glow, 0.10);
        t.background = mix(th.background, look.glow, 0.08);
        t.panel = mix(th.panel, look.glow, 0.06);
        t.accent = mix(mix(look.glow, [0, 0, 0], 0.4), th.accent, 0.2);
        t.accent_alt = mix(th.accent_alt, t.accent, 0.5);
    }
    t
}

/// Draws `add` with `th` as the theme the dials and boxes read.
fn with_theme(ui: &mut egui::Ui, th: &Theme, add: impl FnOnce(&mut egui::Ui)) {
    let was = widgets::theme(ui);
    widgets::set_theme(ui.ctx(), th);
    add(ui);
    widgets::set_theme(ui.ctx(), &was);
}

/// A faceplate `w` wide inside its margin (`top` more room at the top),
/// its face blended from top to bottom; `trim` draws an inset line of the
/// look's trim colour. Returns the plate's rect.
fn plate(
    ui: &mut egui::Ui,
    th: &Theme,
    look: &Look,
    w: f32,
    top: f32,
    add: impl FnOnce(&mut egui::Ui),
) -> Rect {
    let back = ui.painter().add(Shape::Noop);
    let rect = egui::Frame::none()
        .inner_margin(egui::Margin {
            left: GAP,
            right: GAP,
            top: GAP_S + top,
            bottom: GAP,
        })
        .show(ui, |ui| {
            ui.set_width(w);
            ui.vertical(add);
        })
        .response
        .rect;
    let square = th.bevel.is_some();
    let rad = if square { 0.0 } else { 6.0 };
    let mut shapes = parts::vgrad(rect, rad, c(th.panel_raised), c(th.background));
    let trim = if th.dark {
        c(look.trim)
    } else {
        ca(look.trim, 120)
    };
    shapes.push(Shape::rect_stroke(
        rect.shrink(1.5),
        rad,
        Stroke::new(2.0_f32, trim),
    ));
    shapes.push(Shape::rect_stroke(
        rect,
        rad,
        Stroke::new(1.0_f32, Color32::from_black_alpha(200)),
    ));
    ui.painter().set(back, Shape::Vec(shapes));
    rect
}

fn note(ui: &mut egui::Ui, th: &Theme, w: f32, text: &str) {
    layout::note(ui, w, RichText::new(text).size(10.5).color(c(th.text_dim)));
}

// ------------------------------------------------------------ Tube units

const TUBE_W: f32 = 600.0;
const BIG: f32 = 108.0;
const SMALL: f32 = 58.0;
/// Audiform's numbered dial scale.
const NUMS: [f64; 11] = [
    0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0,
];

/// The title strip: the name in amber capitals and what it is.
fn tube_title(ui: &mut egui::Ui, th: &Theme, w: f32, name: &str, sub: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.label(
            RichText::new(name.to_uppercase())
                .size(15.0)
                .strong()
                .extra_letter_spacing(1.8)
                .color(c(th.accent)),
        );
        ui.label(
            RichText::new(sub)
                .size(10.0)
                .italics()
                .extra_letter_spacing(0.8)
                .color(ca(th.text, 150)),
        );
    });
    let (x, y) = (ui.cursor().left(), ui.cursor().top() + 2.0);
    ui.painter().line_segment(
        [pos2(x, y), pos2(x + w, y)],
        Stroke::new(1.0_f32, ca(th.accent, 90)),
    );
    ui.add_space(GAP_S);
}

/// The rule above the small dials.
fn tube_rule(ui: &mut egui::Ui, th: &Theme, w: f32) {
    ui.add_space(2.0);
    let (x, y) = (ui.cursor().left(), ui.cursor().top());
    ui.painter().line_segment(
        [pos2(x, y), pos2(x + w, y)],
        Stroke::new(1.0_f32, ca(th.accent, 52)),
    );
    ui.add_space(6.0);
}

/// A lever switch: `key`'s choice 1 named above (`b`), 0 below (`a`); the
/// lit name is the one the bat points to.
fn lever(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx, key: &str, a: &str, b: &str) {
    let on = fx.get(key).round() as i64 == 1;
    let name = fx.ctl(key).map(|c| c.name.clone()).unwrap_or_default();
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let word = |ui: &mut egui::Ui, t: &str, lit: bool| {
            ui.label(
                RichText::new(crate::i18n::tr(t).to_uppercase())
                    .size(9.0)
                    .extra_letter_spacing(0.9)
                    .color(if lit { c(th.accent) } else { ca(th.text, 115) }),
            );
        };
        word(ui, b, on);
        let (r, resp) = ui.allocate_exact_size(vec2(22.0, 30.0), Sense::click());
        let p = ui.painter();
        p.rect_filled(
            r,
            Rounding::same(11.0),
            lerp(th.panel_raised, th.text, 0.18),
        );
        p.rect_stroke(
            r,
            Rounding::same(11.0),
            Stroke::new(1.0_f32, Color32::BLACK),
        );
        p.circle_filled(r.center(), 6.0, lerp(th.background, [0, 0, 0], 0.4));
        let tip = if on {
            pos2(r.center().x, r.top() + 3.0)
        } else {
            pos2(r.center().x, r.bottom() - 3.0)
        };
        p.line_segment(
            [r.center(), tip],
            Stroke::new(6.0_f32, Color32::from_rgb(0x8d, 0x8f, 0x94)),
        );
        p.line_segment(
            [r.center(), tip],
            Stroke::new(2.5_f32, Color32::from_rgb(0xe8, 0xe9, 0xec)),
        );
        word(ui, a, !on);
        if resp
            .on_hover_text(format!(
                "{name}: {}. Click to switch.",
                if on { b } else { a }
            ))
            .clicked()
        {
            fx.set(key, if on { 0.0 } else { 1.0 });
        }
    });
}

/// Where a reading falls on the needle scale (0..1), spread by amplitude.
fn needle_pos(db: f64) -> f64 {
    let g = |d: f64| 10f64.powf(d.clamp(-20.0, 3.0) / 20.0);
    (g(db) - g(-20.0)) / (g(3.0) - g(-20.0))
}

/// Audiform's needle meter: a cream face lit from below, the scale from
/// -20 to +3 with the red above 0, its name, and a smooth needle, in a
/// dark bezel. `reading` is dB against the 0 mark.
fn vu(ui: &mut egui::Ui, id: egui::Id, reading: f64, caption: &str, width: f32) {
    let h = width * 0.5;
    let (outer, _) = ui.allocate_exact_size(vec2(width + 12.0, h + 12.0), Sense::hover());
    let shown = parts::ballistic(ui, id, reading, 0.12);
    let p = ui.painter_at(outer);
    p.rect_filled(
        outer,
        Rounding::same(6.0),
        Color32::from_rgb(0x14, 0x13, 0x12),
    );
    let rect = outer.shrink(6.0);
    // The face: warm cream, brighter low in the middle.
    let mut face = egui::Mesh::default();
    let (rim, mid) = (
        Color32::from_rgb(0xd9, 0xbf, 0x86),
        Color32::from_rgb(0xf6, 0xe7, 0xc1),
    );
    face.colored_vertex(pos2(rect.center().x, rect.top() + h * 0.85), mid);
    let n = 24;
    for k in 0..=n {
        let t = k as f32 / n as f32 * std::f32::consts::TAU;
        let (s, co) = t.sin_cos();
        let q = pos2(
            (rect.center().x + co * width).clamp(rect.left(), rect.right()),
            (rect.top() + h * 0.85 + s * h * 1.3).clamp(rect.top(), rect.bottom()),
        );
        face.colored_vertex(q, rim);
        if k > 0 {
            face.add_triangle(0, k, k + 1);
        }
    }
    p.add(Shape::mesh(face));
    let ink = Color32::from_rgb(0x2a, 0x24, 0x20);
    let red = Color32::from_rgb(0xb3, 0x26, 0x1e);
    let pivot = pos2(rect.center().x, rect.top() + h * 1.55);
    let radius = h * 1.02;
    let ang = |u: f64| (-48.0 + u * 96.0 - 90.0f64).to_radians() as f32;
    let at = |u: f64, r: f32| pivot + vec2(ang(u).cos(), ang(u).sin()) * r;
    let arc = |from: f64, to: f64| -> Vec<egui::Pos2> {
        (0..=40)
            .map(|k| at(from + (to - from) * k as f64 / 40.0, radius))
            .collect()
    };
    let zero = needle_pos(0.0);
    p.add(Shape::line(arc(0.0, 1.0), Stroke::new(1.4_f32, ink)));
    p.add(Shape::line(arc(zero, 1.0), Stroke::new(4.0_f32, red)));
    for m in [
        -20.0, -10.0, -7.0, -5.0, -3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0,
    ] {
        let u = needle_pos(m);
        let col = if m > 0.0 { red } else { ink };
        p.line_segment(
            [at(u, radius), at(u, radius + 6.0)],
            Stroke::new(1.2_f32, col),
        );
        p.text(
            at(u, radius + 14.0),
            Align2::CENTER_CENTER,
            if m > 0.0 {
                format!("+{m}")
            } else {
                format!("{m}")
            },
            FontId::proportional(9.0),
            col,
        );
    }
    p.text(
        pos2(rect.center().x, rect.bottom() - 24.0),
        Align2::CENTER_CENTER,
        caption,
        FontId::proportional(8.0),
        Color32::from_rgb(0x5a, 0x4c, 0x3c),
    );
    let tip = at(needle_pos(shown), radius + 4.0);
    p.line_segment(
        [pivot, tip],
        Stroke::new(1.6_f32, Color32::from_rgb(0x1a, 0x15, 0x12)),
    );
    let hood = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 14.0), rect.max);
    p.rect_filled(hood, Rounding::ZERO, Color32::from_rgb(0x1c, 0x1a, 0x18));
}

/// The rack's output in dB while playing.
fn output_db(env: &Env) -> f64 {
    if !env.playing {
        return -90.0;
    }
    env.levels.map_or(-90.0, |(_, o)| Env::db(o))
}

fn input_db(env: &Env) -> Option<f64> {
    env.playing.then_some(())?;
    env.levels.map(|(i, _)| Env::db(i))
}

pub fn preamp(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = tinted(&env.th, &TUBE);
    let reading = output_db(env) + 18.0;
    with_theme(ui, &th, |ui| {
        plate(ui, &th, &TUBE, TUBE_W, 0.0, |ui| {
            tube_title(ui, &th, TUBE_W, "Tube Preamp", "vintage tube preamplifier");
            layout::row(ui, TUBE_W, &[1.0, 1.0, 1.9, 1.0], |ui, i| match i {
                0 => fx.knob(ui, "input", BIG, "", &[-12.0, 0.0, 12.0, 24.0]),
                1 => fx.knob_fmt(ui, "drive", BIG, "", &NUMS, &|v| format!("{v:.0} %")),
                2 => {
                    ui.vertical_centered(|ui| {
                        vu(ui, env.key.with("needle"), reading, "OUTPUT", 200.0);
                        ui.add_space(GAP_S);
                        lever(ui, &th, fx, "transformer", "Clean", "Transformer");
                    });
                }
                _ => fx.knob(ui, "output", BIG, "", &[-24.0, -12.0, 0.0, 12.0]),
            });
            tube_rule(ui, &th, TUBE_W);
            small_row(ui, fx, &["low", "high", "mix"]);
            note(
                ui,
                &th,
                TUBE_W,
                "Drive adds warmth; past halfway it starts to sound overdriven. The needle shows the output against a 0 mark at -18 dBFS.",
            );
        });
    });
}

/// Small dials in a centred row, 22 apart.
fn small_row(ui: &mut egui::Ui, fx: &mut Fx, keys: &[&str]) {
    let cell = SMALL.max(66.0) + 22.0;
    let n = keys.len() as f32;
    let side = ((TUBE_W - cell * n) / 2.0).max(0.0);
    let mut weights = vec![side];
    weights.extend(keys.iter().map(|_| cell));
    weights.push(side);
    layout::row(ui, TUBE_W, &weights, |ui, i| {
        if i >= 1 && i <= keys.len() {
            fx.knob(ui, keys[i - 1], SMALL, "", &[]);
        }
    });
}

/// The Opto Leveler's static reduction for the needle (Peak Reduction
/// lowers the threshold to 60 dB down; Compress about 3:1 with a wide
/// knee, Limit about 20:1 with a narrow one).
fn opto_gr(fx: &Fx, input: f64) -> f64 {
    let thr = -fx.get("peak") * 0.6;
    if fx.get("mode").round() as i64 == 1 {
        comp_gr(input, thr, 20.0, 3.0)
    } else {
        comp_gr(input, thr, 3.0, 12.0)
    }
}

pub fn opto(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = tinted(&env.th, &TUBE);
    let target = input_db(env).map_or(0.0, |i| opto_gr(fx, i));
    let gr = parts::est_gr(ui, env.key.with("gr"), target, 10.0, 300.0);
    let out_mode = fx.get("meter").round() as i64 == 1;
    let reading = if out_mode { output_db(env) + 18.0 } else { -gr };
    with_theme(ui, &th, |ui| {
        plate(ui, &th, &TUBE, TUBE_W, 0.0, |ui| {
            tube_title(
                ui,
                &th,
                TUBE_W,
                "Opto Leveler",
                "optical leveling amplifier",
            );
            layout::row(ui, TUBE_W, &[1.0, 1.9, 1.0], |ui, i| match i {
                0 => fx.knob_fmt(ui, "gain", BIG, "", &NUMS, &|v| format!("{v:.1}")),
                1 => {
                    ui.vertical_centered(|ui| {
                        vu(
                            ui,
                            env.key.with("needle"),
                            reading,
                            if out_mode { "OUTPUT" } else { "GAIN REDUCTION" },
                            230.0,
                        );
                        ui.add_space(GAP_S);
                        layout::cells(ui, 200.0, 2, |ui, k| match k {
                            0 => lever(ui, &th, fx, "mode", "Compress", "Limit"),
                            _ => lever(ui, &th, fx, "meter", "Reduction", "Output"),
                        });
                    });
                }
                _ => fx.knob_fmt(ui, "peak", BIG, "", &NUMS, &|v| format!("{v:.1}")),
            });
            tube_rule(ui, &th, TUBE_W);
            small_row(ui, fx, &["emphasis", "tube", "mix"]);
            note(
                ui,
                &th,
                TUBE_W,
                "Turn up Peak Reduction until the needle shows a few dB of leveling, then set Gain for the level you want. Emphasis makes it listen harder to \"s\" sounds.",
            );
        });
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_faces_name_real_controls() {
        let has = |id: &str, keys: &[&str]| {
            let info = af2_fx::info(id).unwrap();
            for k in keys {
                assert!(info.param(k).is_some(), "{id} {k}");
            }
        };
        has(
            "af.amp_model",
            &[
                "gate", "gate_db", "input", "bass", "middle", "treble", "output", "level", "cab",
            ],
        );
        has(
            "af.tube_preamp",
            &[
                "input",
                "drive",
                "transformer",
                "output",
                "low",
                "high",
                "mix",
            ],
        );
        has(
            "af.opto_leveler",
            &["gain", "peak", "mode", "meter", "emphasis", "tube", "mix"],
        );
        has(
            "af.limiter",
            &[
                "detect",
                "ceiling",
                "input_boost",
                "lookahead",
                "release",
                "linked",
            ],
        );
    }
}
