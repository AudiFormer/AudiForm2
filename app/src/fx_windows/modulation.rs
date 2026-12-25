// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Modulation window, drawn as a rack module with two scopes,
//! driving `af.modulation`.
//!
//! Across the top, four tiles pick the kind (Chorus, Flanger, Phaser,
//! Double Track), each with its own small picture and its own light
//! blended into the theme. Below them the module splits in two:
//!
//! * **LFO**: a scope of the sweep over two turns, the left side's trace
//!   and the right side's running behind it by the width, a dot riding
//!   the sweep while sound plays, and the big Rate and Depth dials.
//! * **What the kind does**, on its own scope: the chorus voices as taps
//!   on a delay line swinging about their delay; the flanger's comb and
//!   the phaser's notches as a frequency response, drawn where the sweep
//!   is now with the span it sweeps over shaded. The kind's own dials sit
//!   under it.
//!
//! Then the Movement (Feedback, Width, Room spread) and the Mix (Dry and
//! Wet between the input and output bars).
//!
//! Double Track has its own layout: the Input keys and Mono; the copy's
//! place against the source (-20 to +20 ms, its sway shaded) over the
//! Offset dial; the LFO's shape on its own scope with the shape keys,
//! Range and Rate; and the Source and Copy strips (Pan, Drive, Level,
//! Mute and polarity).
//!
//! Picking a kind starts it from settings that suit it ([`START`]), set
//! in the same frame as the kind so it is one undoable step.
//!
//! Original artwork for AudiForm 2.

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke};

use af2_fx::effects::modulation::{ADT_MS, KINDS};

use super::layout::{self, GAP, GAP_S, KNOB};
use super::parts;
use super::space::{self, Look};
use super::{Env, Fx};
use crate::i18n::{mark, tr};
use crate::theme::{c, ca, lerp, Theme};
use crate::widgets;

/// Double Track's place in [`KINDS`].
const ADT: usize = 3;

/// The tiles' tips.
const TIPS: [&str; 4] = [
    mark("A few copies drifting in time and pitch: thicker, wider, shimmering"),
    mark("A short swept delay fed back on itself: the jet sweep"),
    mark("Moving notches from a chain of all-pass filters: the swirling sweep"),
    mark("A second take on a second tape machine: the source and its copy each panned, driven and leveled, the copy up to 20 ms early or late and swaying"),
];

/// Each kind's second scope: its heading.
const SCOPES: [&str; 4] = [
    mark("Voices on the delay line"),
    mark("Comb response"),
    mark("Notch response"),
    mark("Copy against source"),
];

/// The shared settings each kind starts from when its tile is picked.
const START: [&[(&str, f64)]; 4] = [
    &[
        ("rate", 0.6),
        ("depth", 50.0),
        ("feedback", 0.0),
        ("wet", 50.0),
    ],
    &[
        ("rate", 0.25),
        ("depth", 70.0),
        ("feedback", 50.0),
        ("wet", 50.0),
    ],
    &[
        ("rate", 0.4),
        ("depth", 60.0),
        ("feedback", 30.0),
        ("wet", 100.0),
    ],
    &[("adt_offset", 12.0), ("lfo_range", 1.0), ("lfo_rate", 0.4)],
];

/// The dials under each sweeping kind's scope, with their short names.
const OWN: [&[(&str, &str)]; 3] = [
    &[("voices", mark("Voices")), ("chorus_delay", mark("Delay"))],
    &[("flange_delay", mark("Delay"))],
    &[("stages", mark("Stages")), ("center", mark("Center"))],
];

const MOVEMENT: [(&str, &str); 3] = [
    ("feedback", mark("Feedback")),
    ("width", mark("Width")),
    ("spread", mark("Spread")),
];
const OUTPUT: [(&str, &str); 2] = [("dry", mark("Dry")), ("wet", mark("Wet"))];

/// Double Track's strips: their heading and key prefix.
const STRIPS: [(&str, &str); 2] = [(mark("Source"), "src"), (mark("Copy"), "adt")];
const INPUTS: [&str; 3] = [mark("Left"), "L + R", mark("Right")];

/// Controls that take whole steps, put on one when let go.
const STEPPED: [&str; 3] = ["voices", "stages", "lfo_shape"];

/// Each kind's light: face, lower face, ink, glow.
const LOOKS: [Look; 4] = [
    Look {
        face: [0x17, 0x27, 0x2a],
        face2: [0x0b, 0x15, 0x17],
        ink: [0xd6, 0xf1, 0xf0],
        glow: [0x46, 0xdc, 0xd0],
    },
    Look {
        face: [0x26, 0x1c, 0x31],
        face2: [0x13, 0x0d, 0x1b],
        ink: [0xec, 0xdf, 0xf7],
        glow: [0xcf, 0x86, 0xff],
    },
    Look {
        face: [0x31, 0x22, 0x15],
        face2: [0x1a, 0x11, 0x0a],
        ink: [0xf6, 0xe5, 0xd0],
        glow: [0xff, 0xa2, 0x45],
    },
    Look {
        face: [0x1c, 0x29, 0x1a],
        face2: [0x0e, 0x17, 0x0d],
        ink: [0xdf, 0xf2, 0xd8],
        glow: [0xa2, 0xe0, 0x5e],
    },
];

/// The module's width, its rack ears, the two halves, the scopes'
/// height, the big dials.
const W: f32 = 640.0;
const EAR: f32 = 18.0;
const LEFT: f32 = 300.0;
const RIGHT: f32 = W - LEFT - GAP;
const SCOPE_H: f32 = 116.0;
const BIG: f32 = 76.0;

// ------------------------------------------------------------ text

/// A control's value as its dial shows it.
fn show(key: &str, v: f64, unit: &str, choices: &[String]) -> String {
    if !choices.is_empty() {
        let i = (v.round().max(0.0) as usize).min(choices.len() - 1);
        return tr(&choices[i]).to_string();
    }
    match key {
        "rate" | "lfo_rate" if v < 10.0 => format!("{v:.2} Hz"),
        "rate" | "lfo_rate" => format!("{v:.1} Hz"),
        "chorus_delay" => format!("{v:.1} ms"),
        "flange_delay" | "lfo_range" => format!("{v:.2} ms"),
        "adt_offset" => offset_text(v),
        "voices" => format!("{v:.0}"),
        "src_pan" | "adt_pan" => pan_text(v),
        _ => widgets::fmt_unit(v, unit),
    }
}

/// A pan: C, or the side and how far.
fn pan_text(v: f64) -> String {
    let n = v.round();
    if n < 0.0 {
        format!("L{:.0}", -n)
    } else if n > 0.0 {
        format!("R{n:.0}")
    } else {
        "C".into()
    }
}

/// Double Track's offset, signed.
fn offset_text(v: f64) -> String {
    format!("{}{v:.2} ms", if v > 0.0 { "+" } else { "" })
}

/// Where the copy sits, in words.
fn offset_words(v: f64) -> &'static str {
    if v < 0.0 {
        mark("copy early")
    } else if v > 0.0 {
        mark("copy late")
    } else {
        mark("together")
    }
}

/// How long one turn of the sweep takes.
fn period_text(hz: f64) -> String {
    let s = 1.0 / hz.max(1e-6);
    if s >= 1.0 {
        tr!("{0} s per turn", format!("{s:.2}"))
    } else {
        tr!("{0} ms per turn", format!("{:.0}", s * 1000.0))
    }
}

// ------------------------------------------------------------ sums

/// The sweep at turn `t` (0..1 a turn), -1..1, for an LFO shape (0 sine,
/// 1 triangle, 2 a smooth wander that never repeats exactly).
fn lfo(shape: usize, t: f64) -> f64 {
    use std::f64::consts::TAU;
    match shape {
        0 => (t * TAU).sin(),
        1 => 1.0 - 2.0 * (2.0 * t.rem_euclid(1.0) - 1.0).abs(),
        _ => {
            (t * TAU * 1.0 + 0.4).sin() * 0.55
                + (t * TAU * 2.3 + 1.0).sin() * 0.3
                + (t * TAU * 4.7 + 2.0).sin() * 0.15
        }
    }
}

/// The chorus voices' delays (ms) at sweep phase `ph` (turns): each
/// voice's delay now, and the span all of them swing over.
fn chorus_taps(base: f64, depth: f64, voices: usize, ph: f64) -> (Vec<f64>, (f64, f64)) {
    let swing = base.min(12.0) * 0.45 * depth;
    let n = voices.max(1);
    let taps = (0..n)
        .map(|v| base + swing * ((ph + v as f64 / n as f64) * std::f64::consts::TAU).sin())
        .collect();
    (taps, (base - swing, base + swing))
}

/// The flanger's level (dB) at `f` Hz with its delay at `ms`: the dry
/// sound plus the copy fed back through the delay.
fn comb_db(f: f64, ms: f64, fb: f64, dry: f64, wet: f64) -> f64 {
    let w = std::f64::consts::TAU * f * ms / 1000.0;
    let (er, ei) = (w.cos(), -w.sin());
    // e / (1 - fb e)
    let (dr, di) = (1.0 - fb * er, -fb * ei);
    let d2 = dr * dr + di * di;
    let (qr, qi) = ((er * dr + ei * di) / d2, (ei * dr - er * di) / d2);
    let (hr, hi) = (dry + wet * qr, wet * qi);
    10.0 * (hr * hr + hi * hi).max(1e-12).log10()
}

/// The phaser's level (dB) at `f` Hz with its all-passes turning at
/// `fc`: `n` first-order stages, fed back, mixed with the dry sound.
fn notch_db(f: f64, fc: f64, n: usize, fb: f64, dry: f64, wet: f64, rate: f64) -> f64 {
    use std::f64::consts::PI;
    let t = (PI * fc.min(rate * 0.45) / rate).tan();
    let a = (t - 1.0) / (t + 1.0);
    let w = 2.0 * PI * f / rate;
    // (a + z^-1) / (1 + a z^-1) at z = e^{jw}: magnitude 1, so only its
    // angle matters.
    let num = (a + w.cos(), -w.sin());
    let den = (1.0 + a * w.cos(), -a * w.sin());
    let ang = num.1.atan2(num.0) - den.1.atan2(den.0);
    let total = ang * n as f64;
    let (er, ei) = (total.cos(), total.sin());
    let (dr, di) = (1.0 - fb * er, -fb * ei);
    let d2 = dr * dr + di * di;
    let (qr, qi) = ((er * dr + ei * di) / d2, (ei * dr - er * di) / d2);
    let (hr, hi) = (dry + wet * qr, wet * qi);
    10.0 * (hr * hr + hi * hi).max(1e-12).log10()
}

/// Where the sweep is now (turns), moving at `hz` while sound plays.
fn now_phase(ui: &egui::Ui, env: &Env, hz: f64) -> f64 {
    if env.playing {
        (ui.input(|i| i.time) * hz).rem_euclid(1.0)
    } else {
        0.0
    }
}

// ------------------------------------------------------------ pieces

/// A strip `w` by `h`: `add(ui, 0)` laid out from its left end and
/// `add(ui, 1)` from its right end, both centred down it.
fn ends(ui: &mut egui::Ui, w: f32, h: f32, mut add: impl FnMut(&mut egui::Ui, usize)) {
    let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    for (side, layout) in [
        egui::Layout::left_to_right(egui::Align::Center),
        egui::Layout::right_to_left(egui::Align::Center),
    ]
    .into_iter()
    .enumerate()
    {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("ends", side))
                .max_rect(r)
                .layout(layout),
        );
        add(&mut child, side);
    }
}


/// A dial for `key`, its value shown as [`show`] has it.
fn dial(ui: &mut egui::Ui, fx: &mut Fx, key: &str, size: f32, label: &str, marks: &[f64]) {
    let Some(ctl) = fx.ctl(key) else { return };
    let (unit, choices) = (ctl.unit.clone(), ctl.choices.clone());
    fx.knob_fmt(ui, key, size, label, marks, &|v| show(key, v, &unit, &choices));
}

/// A lit line with a soft glow under it.
fn glow_line(p: &egui::Painter, pts: Vec<Pos2>, light: Color32, width: f32) {
    p.add(Shape::line(
        pts.clone(),
        Stroke::new(width + 3.0, light.gamma_multiply(0.18)),
    ));
    p.add(Shape::line(pts, Stroke::new(width, light)));
}

/// A scope's glass.
fn glass(th: &Theme) -> Color32 {
    lerp(th.wave_background, [0, 0, 0], if th.dark { 0.3 } else { 0.0 })
}

/// Words on a scope's glass: the theme's text where it reads there.
fn scope_ink(th: &Theme) -> Color32 {
    c(crate::theme::readable(
        &[crate::theme::rgb(glass(th))],
        &[th.text, th.text_dim],
        crate::theme::READ_TEXT,
    ))
}

/// A scope: dark glass with a dotted grid, a heading in small capitals
/// and a readout across its top, and a picture drawn by `draw` in the
/// light over the area under them.
fn scope(
    ui: &mut egui::Ui,
    th: &Theme,
    size: egui::Vec2,
    title: &str,
    readout: &str,
    draw: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    let square = th.bevel.is_some();
    let rr = Rounding::same(if square { 0.0 } else { 6.0 });
    let glass = glass(th);
    let ground = crate::theme::rgb(glass);
    // The light, the theme's own where it reads on the glass.
    let light = c(crate::theme::readable(&[ground], &[th.accent, th.accent_alt, th.text], 3.0));
    let ink = scope_ink(th);
    p.rect_filled(rect, rr, glass);
    let pic = Rect::from_min_max(
        pos2(rect.left() + 8.0, rect.top() + 24.0),
        rect.max - vec2(8.0, 8.0),
    );
    // The grid: eight across, four down, in dots.
    let dot = ink.gamma_multiply(if th.dark { 0.25 } else { 0.35 });
    let mut dots = Vec::new();
    for i in 0..=8 {
        let x = pic.left() + pic.width() * i as f32 / 8.0;
        for j in 0..=16 {
            let y = pic.top() + pic.height() * j as f32 / 16.0;
            dots.push(Shape::rect_filled(
                Rect::from_center_size(pos2(x, y), vec2(1.0, 1.0)),
                0.0,
                dot,
            ));
        }
    }
    for j in 0..=4 {
        let y = pic.top() + pic.height() * j as f32 / 4.0;
        for i in 0..=32 {
            let x = pic.left() + pic.width() * i as f32 / 32.0;
            dots.push(Shape::rect_filled(
                Rect::from_center_size(pos2(x, y), vec2(1.0, 1.0)),
                0.0,
                dot,
            ));
        }
    }
    p.extend(dots);
    // A sheen across the top of the glass, under the words.
    p.add(Shape::mesh(parts::blend(
        Rect::from_min_max(rect.min + vec2(1.0, 1.0), pos2(rect.right() - 1.0, rect.top() + 18.0)),
        Color32::from_white_alpha(if th.dark { 8 } else { 14 }),
        Color32::TRANSPARENT,
    )));
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &tr(title).to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(9.5),
            color: ink.gamma_multiply(0.85),
            extra_letter_spacing: 1.4,
            ..Default::default()
        },
    );
    let g = p.layout_job(job);
    p.galley(rect.left_top() + vec2(9.0, 7.0), g, ink);
    p.text(
        rect.right_top() + vec2(-9.0, 5.0),
        Align2::RIGHT_TOP,
        readout,
        FontId::monospace(12.5),
        light,
    );
    draw(&p, pic, light);
    if square {
        crate::skin::bevel(&p, rect, th, true);
    } else {
        p.rect_stroke(rect.shrink(0.5), rr, Stroke::new(1.0_f32, ca(th.border, 230)));
    }
    resp
}

/// A rubber pad key with a lamp: lit in the light when on.
fn pad_key(ui: &mut egui::Ui, th: &Theme, label: &str, lit: bool) -> egui::Response {
    let font = FontId::proportional(10.5);
    let text = tr(label).to_uppercase();
    let tw = ui.fonts(|f| f.layout_no_wrap(text.clone(), font.clone(), Color32::WHITE).size().x);
    let (r, resp) = ui.allocate_exact_size(vec2(tw + 30.0, 24.0), Sense::click());
    let p = ui.painter();
    let square = th.bevel.is_some();
    let rad = if square { 0.0 } else { 5.0 };
    let hot = resp.hovered();
    let top = lerp(th.panel_raised, [255, 255, 255], if hot { 0.16 } else { 0.08 });
    let bottom = lerp(th.background, [0, 0, 0], 0.18);
    p.rect_filled(r.translate(vec2(0.0, 1.5)), rad, Color32::from_black_alpha(70));
    p.extend(parts::vgrad(r, rad, top, bottom));
    if square {
        crate::skin::bevel(p, r, th, lit);
    } else {
        p.rect_stroke(
            r,
            rad,
            Stroke::new(1.0_f32, if lit { c(th.accent) } else if th.dark { Color32::from_black_alpha(220) } else { ca(th.border, 230) }),
        );
    }
    let lamp = pos2(r.left() + 11.0, r.center().y);
    if lit {
        p.circle_filled(lamp, 5.5, ca(th.accent, 60));
        p.circle_filled(lamp, 3.0, c(th.accent));
    } else {
        p.circle_filled(lamp, 3.0, lerp(th.accent, th.background, 0.78));
    }
    p.text(
        pos2(r.left() + 19.0, r.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        if hot { c(th.accent) } else { c(th.text) },
    );
    resp
}

/// A small picture of a kind for its tile.
fn kind_icon(p: &egui::Painter, r: Rect, kind: usize, col: Color32) {
    let s = Stroke::new(1.5_f32, col);
    let n = 24;
    let x = |i: usize| r.left() + r.width() * i as f32 / n as f32;
    match kind {
        0 => {
            for v in 0..3 {
                let off = v as f32 * 0.9;
                let pts = (0..=n)
                    .map(|i| {
                        let t = i as f32 / n as f32 * std::f32::consts::TAU * 1.5 + off;
                        pos2(x(i), r.center().y + t.sin() * r.height() * 0.32 + (v as f32 - 1.0) * 2.0)
                    })
                    .collect();
                p.add(Shape::line(pts, Stroke::new(1.2_f32, col.gamma_multiply(1.0 - v as f32 * 0.3))));
            }
        }
        1 => {
            let pts = (0..=n)
                .map(|i| {
                    let t = i as f32 / n as f32 * std::f32::consts::TAU * 4.0;
                    pos2(x(i), r.top() + r.height() * (0.25 + 0.5 * (0.5 + 0.5 * t.cos()).powf(3.0)))
                })
                .collect();
            p.add(Shape::line(pts, s));
        }
        2 => {
            let pts = (0..=n)
                .map(|i| {
                    let u = i as f32 / n as f32;
                    let d = (-((u - 0.33) * 10.0).powi(2)).exp() + (-((u - 0.7) * 10.0).powi(2)).exp();
                    pos2(x(i), r.top() + r.height() * (0.25 + 0.55 * d))
                })
                .collect();
            p.add(Shape::line(pts, s));
        }
        _ => {
            let a = Rect::from_min_size(r.left_top() + vec2(0.0, 3.0), vec2(r.width() * 0.6, r.height() * 0.38));
            let b = a.translate(vec2(r.width() * 0.4, r.height() * 0.38));
            p.rect_stroke(a, 2.0, s);
            p.rect_filled(b, 2.0, col.gamma_multiply(0.35));
            p.rect_stroke(b, 2.0, s);
        }
    }
}

/// The kind tiles across the top. Returns a tile clicked (never the lit
/// one).
fn tiles(ui: &mut egui::Ui, th: &Theme, lit: usize) -> Option<usize> {
    let mut picked = None;
    let tw = (W - 3.0 * GAP_S) / 4.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP_S;
        for (i, name) in KINDS.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(tw, 38.0), Sense::click());
            let p = ui.painter();
            let on = i == lit;
            let hot = resp.hovered();
            let square = th.bevel.is_some();
            let rad = if square { 0.0 } else { 6.0 };
            let glow = c(th.accent);
            let (top, bottom, ink) = if on {
                (
                    lerp(th.accent, [255, 255, 255], 0.14),
                    glow,
                    if th.dark { Color32::from_gray(16) } else { Color32::WHITE },
                )
            } else {
                (
                    lerp(th.panel_raised, [255, 255, 255], if hot { 0.14 } else { 0.07 }),
                    lerp(th.background, [0, 0, 0], 0.2),
                    if hot { glow } else { c(th.text) },
                )
            };
            if on && !square {
                p.rect_stroke(r.expand(2.0), rad + 2.0, Stroke::new(2.0_f32, ca(th.accent, 70)));
            }
            p.extend(parts::vgrad(r, rad, top, bottom));
            if square {
                crate::skin::bevel(p, r, th, on);
            } else {
                p.rect_stroke(r, rad, Stroke::new(1.0_f32, if th.dark { Color32::from_black_alpha(230) } else { ca(th.border, 230) }));
            }
            let icon = Rect::from_min_size(pos2(r.left() + 10.0, r.center().y - 9.0), vec2(30.0, 18.0));
            kind_icon(p, icon, i, ink);
            p.text(
                pos2(icon.right() + 9.0, r.center().y),
                Align2::LEFT_CENTER,
                tr(name).to_uppercase(),
                FontId::proportional(11.0),
                ink,
            );
            if resp.on_hover_text(tr(TIPS[i])).clicked() && !on {
                picked = Some(i);
            }
        }
    });
    picked
}

/// The rack module: the face blended top to bottom in the kind's light,
/// a rack ear down each side with its screws, `W` wide between them.
fn module(ui: &mut egui::Ui, th: &Theme, add: impl FnOnce(&mut egui::Ui)) {
    let back = ui.painter().add(Shape::Noop);
    let rect = egui::Frame::none()
        .inner_margin(egui::Margin {
            left: EAR + GAP,
            right: EAR + GAP,
            top: GAP + 2.0,
            bottom: GAP + 2.0,
        })
        .show(ui, |ui| {
            ui.set_width(W);
            ui.vertical(add);
        })
        .response
        .rect;
    let square = th.bevel.is_some();
    let rad = if square { 0.0 } else { 6.0 };
    let mut shapes = parts::vgrad(rect, rad, c(th.panel_raised), c(th.background));
    shapes.push(Shape::mesh(parts::blend(
        Rect::from_min_max(
            pos2(rect.left() + EAR, rect.top() + 1.0),
            pos2(rect.right() - EAR, rect.top() + rect.height() * 0.5),
        ),
        ca(th.accent, if th.dark { 24 } else { 16 }),
        Color32::TRANSPARENT,
    )));
    for left in [true, false] {
        let ear = if left {
            Rect::from_min_max(rect.min, pos2(rect.left() + EAR, rect.bottom()))
        } else {
            Rect::from_min_max(pos2(rect.right() - EAR, rect.top()), rect.max)
        };
        shapes.push(Shape::rect_filled(
            ear,
            Rounding {
                nw: if left { rad } else { 0.0 },
                sw: if left { rad } else { 0.0 },
                ne: if left { 0.0 } else { rad },
                se: if left { 0.0 } else { rad },
            },
            lerp(th.background, [0, 0, 0], if th.dark { 0.35 } else { 0.08 }),
        ));
        let edge = if left { ear.right() } else { ear.left() };
        shapes.push(Shape::line_segment(
            [pos2(edge, ear.top()), pos2(edge, ear.bottom())],
            Stroke::new(1.0_f32, Color32::from_black_alpha(if th.dark { 160 } else { 50 })),
        ));
        for y in [ear.top() + 16.0, ear.bottom() - 16.0] {
            let ctr = pos2(ear.center().x, y);
            let slot = Rect::from_center_size(ctr, vec2(8.0, 12.0));
            shapes.push(Shape::rect_filled(slot, 4.0, Color32::from_black_alpha(if th.dark { 200 } else { 90 })));
            shapes.push(Shape::circle_filled(ctr, 3.6, lerp([0xa0, 0xa4, 0xaa], th.text, 0.1)));
            shapes.push(Shape::line_segment(
                [ctr + vec2(-2.2, -1.2), ctr + vec2(2.2, 1.2)],
                Stroke::new(1.0_f32, Color32::from_black_alpha(160)),
            ));
        }
    }
    shapes.push(Shape::rect_stroke(
        rect,
        rad,
        Stroke::new(1.0_f32, if th.dark { Color32::from_black_alpha(230) } else { ca(th.border, 230) }),
    ));
    ui.painter().set(back, Shape::Vec(shapes));
    if square {
        crate::skin::bevel(ui.painter(), rect, th, false);
    }
}

// ------------------------------------------------------------ panel

pub fn panel(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let kind = (fx.get("kind").round().max(0.0) as usize).min(KINDS.len() - 1);
    let th = space::tinted(&env.th, &LOOKS[kind]);
    space::with_theme(ui, &th, |ui| {
        module(ui, &th, |ui| {
            if let Some(i) = tiles(ui, &th, kind) {
                // The kind and its start, in one frame: one undo step.
                fx.set("kind", i as f64);
                for (k, v) in START[i] {
                    fx.set(k, *v);
                }
            }
            ui.add_space(GAP);
            if kind == ADT {
                double_track(ui, fx, env, &th);
            } else {
                sweeps(ui, fx, env, &th, kind);
                if env.spatial {
                    ui.add_space(GAP_S);
                    layout::note(
                        ui,
                        W,
                        RichText::new(tr(
                            "On the speaker bed: every speaker has its own moving copy, each a step further round the turn, so the movement travels round the room; Spread feeds each copy its neighbours' sound.",
                        ))
                        .size(10.5)
                        .color(c(th.accent_alt)),
                    );
                }
            }
        });
    });
    // Whole-step controls land on a step when let go.
    if fx.released {
        for key in STEPPED {
            let v = fx.get(key);
            if v != v.round() {
                fx.set(key, v.round());
            }
        }
    }
}

/// Chorus, Flanger and Phaser: the LFO and the kind's scope side by
/// side, then the movement and the mix.
fn sweeps(ui: &mut egui::Ui, fx: &mut Fx, env: &Env, th: &Theme, kind: usize) {
    let rate = fx.get("rate");
    let depth = fx.get("depth") / 100.0;
    let width = fx.get("width") / 100.0;
    let ph = now_phase(ui, env, rate);
    layout::groups(ui, th, W, &[(mark("LFO"), LEFT), (KINDS[kind], RIGHT)], |ui, g| {
        let iw = ui.available_width();
        if g == 0 {
            // The right side runs behind by the width (half a turn at
            // most for chorus, a quarter for the others).
            let lag = width * if kind == 0 { 0.5 } else { 0.25 };
            let light_r = c(th.accent_alt);
            scope(ui, th, vec2(iw, SCOPE_H), mark("Sweep"), &show("rate", rate, "Hz", &[]), |p, r, light| {
                let mid = r.center().y;
                let half = r.height() / 2.0 - 4.0;
                let at = |x: f64, lag: f64| {
                    let t = x * 2.0 + ph - lag;
                    pos2(
                        r.left() + r.width() * x as f32,
                        mid - (lfo(0, t) * depth) as f32 * half,
                    )
                };
                let line = |lag: f64| (0..=120).map(|i| at(i as f64 / 120.0, lag)).collect::<Vec<_>>();
                glow_line(p, line(lag), light_r.gamma_multiply(0.75), 1.3);
                glow_line(p, line(0.0), light, 1.8);
                // The dot where the sweep is now: the left edge.
                let now = at(0.0, 0.0);
                p.circle_filled(now, 5.0, light.gamma_multiply(0.3));
                p.circle_filled(now, 3.0, light);
                p.text(
                    r.right_bottom() + vec2(-2.0, -2.0),
                    Align2::RIGHT_BOTTOM,
                    period_text(rate),
                    FontId::proportional(9.5),
                    light.gamma_multiply(0.8),
                );
                p.text(r.left_bottom() + vec2(2.0, -2.0), Align2::LEFT_BOTTOM, "L", FontId::proportional(9.0), light);
                p.text(r.left_bottom() + vec2(14.0, -2.0), Align2::LEFT_BOTTOM, "R", FontId::proportional(9.0), light_r);
            })
            .on_hover_text(tr("The sweep over two turns: the left side bright, the right behind it by the width"));
            ui.add_space(GAP_S);
            layout::cells(ui, iw, 2, |ui, k| match k {
                0 => dial(ui, fx, "rate", BIG, "Rate", &[0.1, 1.0, 10.0]),
                _ => dial(ui, fx, "depth", BIG, "Depth", &[0.0, 50.0, 100.0]),
            });
        } else {
            kind_scope(ui, fx, env, th, kind, iw, ph);
            ui.add_space(GAP_S);
            let own = OWN[kind];
            layout::cells(ui, iw, own.len(), |ui, k| {
                let (key, name) = own[k];
                dial(ui, fx, key, BIG, name, &[]);
            });
        }
    });
    ui.add_space(GAP);
    let bars = 2.0 * 30.0;
    layout::groups(
        ui,
        th,
        W,
        &[(mark("Movement"), 3.0 * layout::CELL), (mark("Mix"), 2.0 * layout::CELL + bars)],
        |ui, g| {
            let iw = ui.available_width();
            if g == 0 {
                layout::cells(ui, iw, MOVEMENT.len(), |ui, k| {
                    let (key, name) = MOVEMENT[k];
                    if key == "spread" {
                        ui.scope(|ui| dial(ui, fx, key, KNOB, name, &[]))
                            .response
                            .on_hover_text(tr(
                                "On a surround bed or a 3D Space master: how much of each speaker's neighbours its moving copy takes in, so the movement spreads round the room. Stereo ignores it.",
                            ));
                    } else {
                        dial(ui, fx, key, KNOB, name, &[]);
                    }
                });
            } else {
                layout::row(ui, iw, &[30.0, layout::CELL, layout::CELL, 30.0], |ui, k| match k {
                    0 => parts::level_bar(ui, env, false, KNOB + 14.0),
                    1 | 2 => {
                        let (key, name) = OUTPUT[k - 1];
                        dial(ui, fx, key, KNOB, name, &[]);
                    }
                    _ => parts::level_bar(ui, env, true, KNOB + 14.0),
                });
            }
        },
    );
}

/// The sweeping kind's own scope: the chorus taps, or the flanger's or
/// phaser's response.
fn kind_scope(ui: &mut egui::Ui, fx: &Fx, env: &Env, th: &Theme, kind: usize, iw: f32, ph: f64) {
    let depth = fx.get("depth") / 100.0;
    let fb = fx.get("feedback") / 100.0;
    let (dry, wet) = (fx.get("dry") / 100.0, fx.get("wet") / 100.0);
    let sweep = lfo(0, ph);
    let text = |k: &str| {
        let v = fx.get(k);
        fx.ctl(k).map_or_else(String::new, |c| show(k, v, &c.unit, &c.choices))
    };
    match kind {
        0 => {
            let voices = fx.get("voices").round().max(1.0) as usize;
            let base = fx.get("chorus_delay");
            let (taps, (lo, hi)) = chorus_taps(base, depth, voices, ph);
            let readout = tr!("{0} voices", voices);
            scope(ui, th, vec2(iw, SCOPE_H), SCOPES[0], &readout, |p, r, light| {
                let span = 50.0;
                let x = |ms: f64| r.left() + r.width() * (ms / span).clamp(0.0, 1.0) as f32;
                let base_y = r.bottom() - 12.0;
                p.line_segment([pos2(r.left(), base_y), pos2(r.right(), base_y)], Stroke::new(1.0_f32, light.gamma_multiply(0.4)));
                for ms in [0.0, 10.0, 20.0, 30.0, 40.0, 50.0] {
                    p.text(
                        pos2(x(ms), r.bottom()),
                        if ms == 0.0 { Align2::LEFT_BOTTOM } else if ms == 50.0 { Align2::RIGHT_BOTTOM } else { Align2::CENTER_BOTTOM },
                        format!("{ms:.0}"),
                        FontId::proportional(8.5),
                        light.gamma_multiply(0.6),
                    );
                }
                // The span the voices swing over.
                p.rect_filled(
                    Rect::from_min_max(pos2(x(lo), r.top() + 4.0), pos2(x(hi).max(x(lo) + 1.0), base_y)),
                    Rounding::ZERO,
                    light.gamma_multiply(0.14),
                );
                // The dry sound at no delay, then each voice.
                p.line_segment([pos2(x(0.0) + 1.0, r.top() + 10.0), pos2(x(0.0) + 1.0, base_y)], Stroke::new(2.0_f32, ca(th.text, 150)));
                let n = taps.len().max(1);
                for (v, d) in taps.iter().enumerate() {
                    let h = (base_y - r.top() - 8.0) * (1.0 - 0.5 * v as f32 / n as f32);
                    let tx = x(*d);
                    glow_line(p, vec![pos2(tx, base_y), pos2(tx, base_y - h)], light, 1.8);
                    p.circle_filled(pos2(tx, base_y - h), 3.0, light);
                }
                p.text(r.right_top() + vec2(-2.0, 2.0), Align2::RIGHT_TOP, "ms", FontId::proportional(9.0), light.gamma_multiply(0.6));
            })
            .on_hover_text(tr("Each voice is a copy read off a delay line, its delay swinging with the sweep: the shaded span"));
        }
        _ => {
            let flanger = kind == 1;
            let readout = if flanger {
                text("flange_delay")
            } else {
                format!("{} · {}", tr!("{0} stages", text("stages")), text("center"))
            };
            let rate = f64::from(env.rate.max(8000));
            // The level at f with the sweep at s (-1..1).
            let level = |f: f64, s: f64| {
                if flanger {
                    let ms = fx.get("flange_delay") * (1.0 + 0.95 * depth * s) + 1000.0 / rate;
                    comb_db(f, ms, fb.clamp(-0.95, 0.95), dry, wet)
                } else {
                    let fc = fx.get("center") * 2f64.powf(depth * 3.0 * s);
                    let n = (fx.get("stages").round().max(0.0) as usize + 1) * 2;
                    notch_db(f, fc, n, fb.clamp(-0.95, 0.95), dry, wet, rate)
                }
            };
            let title = SCOPES[kind];
            scope(ui, th, vec2(iw, SCOPE_H), title, &readout, |p, r, light| {
                let (lo_db, hi_db) = (-24.0, 12.0);
                let fx_ = |i: usize, n: usize| 20.0 * 1000f64.powf(i as f64 / n as f64);
                let y = |db: f64| r.bottom() - r.height() * ((db - lo_db) / (hi_db - lo_db)).clamp(0.0, 1.0) as f32;
                let x = |f: f64| r.left() + r.width() * ((f / 20.0).log10() / 3.0) as f32;
                p.line_segment([pos2(r.left(), y(0.0)), pos2(r.right(), y(0.0))], Stroke::new(1.0_f32, light.gamma_multiply(0.35)));
                for (f, t) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
                    p.text(pos2(x(f), r.bottom()), Align2::CENTER_BOTTOM, t, FontId::proportional(8.5), light.gamma_multiply(0.6));
                }
                let n = 320;
                let curve = |s: f64| (0..=n).map(|i| {
                    let f = fx_(i, n);
                    pos2(x(f), y(level(f, s)))
                }).collect::<Vec<_>>();
                // The sweep's two ends, faint, then where it is now.
                p.add(Shape::line(curve(-1.0), Stroke::new(1.0_f32, light.gamma_multiply(0.3))));
                p.add(Shape::line(curve(1.0), Stroke::new(1.0_f32, light.gamma_multiply(0.3))));
                glow_line(p, curve(sweep), light, 1.8);
                p.text(pos2(r.right() - 2.0, y(0.0) - 2.0), Align2::RIGHT_BOTTOM, "0 dB", FontId::proportional(9.0), light.gamma_multiply(0.6));
            })
            .on_hover_text(if flanger {
                tr("The comb the flanger makes: bright where the sweep is now, faint at the two ends it sweeps between")
            } else {
                tr("The notches the phaser makes: bright where the sweep is now, faint at the two ends it sweeps between")
            });
        }
    }
}

/// Double Track: the input keys and Mono, the copy's place over the
/// Offset dial beside the LFO, then the Source and Copy strips.
fn double_track(ui: &mut egui::Ui, fx: &mut Fx, env: &Env, th: &Theme) {
    ends(
        ui,
        W,
        26.0,
        |ui, side| {
            if side == 1 {
                let mono = fx.on("adt_mono");
                if pad_key(ui, th, mark("Mono"), mono)
                    .on_hover_text(tr("Hear the source and copy folded to mono, to check how they sit together"))
                    .clicked()
                {
                    fx.set("adt_mono", if mono { 0.0 } else { 1.0 });
                }
                return;
            }
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new(tr("Input").to_uppercase()).size(9.5).color(c(th.text_dim)));
            ui.add_space(4.0);
            let input = fx.get("adt_input").round() as usize;
            for (k, name) in INPUTS.iter().enumerate() {
                if pad_key(ui, th, name, input == k)
                    .on_hover_text(tr("What the source is: the left side, both, or the right side"))
                    .clicked()
                {
                    fx.set("adt_input", k as f64);
                }
            }
        },
    );
    ui.add_space(GAP_S);
    let off = fx.get("adt_offset");
    let range = fx.get("lfo_range");
    let shape = (fx.get("lfo_shape").round().max(0.0) as usize).min(2);
    let lfo_hz = fx.get("lfo_rate");
    let ph = now_phase(ui, env, lfo_hz);
    layout::groups(ui, th, W, &[(mark("Offset"), LEFT), (mark("LFO"), RIGHT)], |ui, g| {
        let iw = ui.available_width();
        if g == 0 {
            let ink = scope_ink(th).gamma_multiply(0.8);
            let sway = lfo(shape, ph) * range;
            let readout = offset_text(off);
            scope(ui, th, vec2(iw, SCOPE_H), SCOPES[ADT], &readout, |p, r, light| {
                let x = |ms: f64| r.center().x + (ms / ADT_MS) as f32 * (r.width() / 2.0 - 6.0);
                let axis = r.bottom() - 13.0;
                p.text(
                    r.right_top() + vec2(-2.0, 2.0),
                    Align2::RIGHT_TOP,
                    tr(offset_words(off)),
                    FontId::proportional(9.5),
                    light.gamma_multiply(0.85),
                );
                p.line_segment([pos2(r.left(), axis), pos2(r.right(), axis)], Stroke::new(1.0_f32, light.gamma_multiply(0.35)));
                for t in (-4..=4).map(|i| f64::from(i) * 5.0) {
                    let tx = x(t);
                    p.line_segment([pos2(tx, axis - 3.0), pos2(tx, axis + 3.0)], Stroke::new(1.0_f32, light.gamma_multiply(0.45)));
                    p.text(pos2(tx, r.bottom() + 1.0), Align2::CENTER_BOTTOM, format!("{t:.0}"), FontId::proportional(8.5), light.gamma_multiply(0.6));
                }
                // The source and the copy as two takes, the copy's sway
                // shaded.
                let lane = (axis - r.top() - 8.0) / 2.0;
                let src = Rect::from_min_max(pos2(x(0.0) - 2.0, r.top() + 2.0), pos2(x(0.0) + 2.0, r.top() + 2.0 + lane));
                p.rect_filled(src, 1.0, ink);
                p.text(src.right_center() + vec2(5.0, 0.0), Align2::LEFT_CENTER, tr("Source"), FontId::proportional(9.5), ink);
                let top = r.top() + 6.0 + lane;
                let (a, b) = (x(off - range), x(off + range));
                p.rect_filled(Rect::from_min_max(pos2(a, top), pos2(b.max(a + 1.0), axis - 3.0)), Rounding::ZERO, light.gamma_multiply(0.18));
                let cx = x(off + sway);
                p.rect_filled(Rect::from_min_max(pos2(cx - 2.0, top), pos2(cx + 2.0, axis - 3.0)), 1.0, light);
                let right = cx < r.center().x + r.width() * 0.25;
                p.text(
                    pos2(if right { cx + 6.0 } else { cx - 6.0 }, top + lane / 2.0),
                    if right { Align2::LEFT_CENTER } else { Align2::RIGHT_CENTER },
                    tr("Copy"),
                    FontId::proportional(9.5),
                    light,
                );
            })
            .on_hover_text(tr("Where the copy plays against the source, -20 to +20 ms; the shaded span is its sway"));
            ui.add_space(GAP_S);
            layout::centred(ui, iw, |ui| dial(ui, fx, "adt_offset", BIG, "Offset", &[-ADT_MS, 0.0, ADT_MS]));
        } else {
            scope(ui, th, vec2(iw, SCOPE_H), mark("LFO shape"), &show("lfo_rate", lfo_hz, "Hz", &[]), |p, r, light| {
                let mid = r.center().y;
                let half = r.height() / 2.0 - 4.0;
                let amp = (0.25 + 0.75 * range / 5.0) as f32;
                let at = |x: f64| pos2(r.left() + r.width() * x as f32, mid - lfo(shape, x * 2.0 + ph) as f32 * half * amp);
                glow_line(p, (0..=120).map(|i| at(i as f64 / 120.0)).collect(), light, 1.8);
                let now = at(0.0);
                p.circle_filled(now, 5.0, light.gamma_multiply(0.3));
                p.circle_filled(now, 3.0, light);
                p.text(r.right_bottom() + vec2(-2.0, -2.0), Align2::RIGHT_BOTTOM, period_text(lfo_hz), FontId::proportional(9.5), light.gamma_multiply(0.8));
            })
            .on_hover_text(tr("How the copy's time sways: its shape over two turns, taller with more range"));
            ui.add_space(GAP_S);
            let shapes = fx.ctl("lfo_shape").map(|c| c.choices.clone()).unwrap_or_default();
            layout::centred(ui, iw, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (k, n) in shapes.iter().enumerate() {
                        if pad_key(ui, th, n, k == shape).clicked() && k != shape {
                            fx.set("lfo_shape", k as f64);
                        }
                    }
                });
            });
            ui.add_space(GAP_S / 2.0);
            layout::cells(ui, iw, 2, |ui, k| match k {
                0 => dial(ui, fx, "lfo_range", KNOB, "Range", &[]),
                _ => dial(ui, fx, "lfo_rate", KNOB, "Rate", &[]),
            });
        }
    });
    ui.add_space(GAP);
    let half = (W - GAP) / 2.0;
    layout::groups(ui, th, W, &[(STRIPS[0].0, half), (STRIPS[1].0, half)], |ui, g| {
        let iw = ui.available_width();
        let k = STRIPS[g].1;
        let tips = if g == 0 {
            [tr("Mute the source"), tr("Flip the source's polarity")]
        } else {
            [tr("Mute the copy"), tr("Flip the copy's polarity")]
        };
        layout::row(ui, iw, &[1.0, 1.0, 1.0, 1.1], |ui, i| {
            if i < 3 {
                let (part, label) = [("pan", mark("Pan")), ("drive", mark("Drive")), ("level", mark("Level"))][i];
                let key = format!("{k}_{part}");
                let marks: &[f64] = if part == "pan" { &[-100.0, 0.0, 100.0] } else { &[] };
                dial(ui, fx, &key, KNOB, label, marks);
            } else {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for (part, label, tip) in [("mute", mark("Mute"), tips[0]), ("invert", "Ø", tips[1])] {
                        let key = format!("{k}_{part}");
                        let on = fx.on(&key);
                        if pad_key(ui, th, label, on).on_hover_text(tip).clicked() {
                            fx.set(&key, if on { 0.0 } else { 1.0 });
                        }
                    }
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_the_window_uses_is_a_control() {
        let info = af2_fx::effects::modulation::modulation_info();
        let has = |k: &str| info.params.iter().any(|p| p.key == k);
        let range = |k: &str| {
            info.params
                .iter()
                .find(|p| p.key == k)
                .map(|p| (f64::from(p.min), f64::from(p.max)))
                .unwrap()
        };
        assert_eq!(KINDS.len(), TIPS.len());
        assert_eq!(KINDS.len(), LOOKS.len());
        assert_eq!(KINDS.len(), SCOPES.len());
        for own in OWN {
            for (k, _) in own {
                assert!(has(k), "no {k}");
            }
        }
        for (k, _) in MOVEMENT.iter().chain(&OUTPUT) {
            assert!(has(k), "no {k}");
        }
        for (_, s) in STRIPS {
            for part in ["pan", "drive", "level", "mute", "invert"] {
                assert!(has(&format!("{s}_{part}")), "no {s}_{part}");
            }
        }
        for k in [
            "kind", "rate", "depth", "adt_input", "adt_mono", "adt_offset", "lfo_range", "lfo_rate",
        ]
        .iter()
        .chain(&STEPPED)
        {
            assert!(has(k), "no {k}");
        }
        // Each kind's start is within its controls' ranges.
        for start in START {
            for (k, v) in start {
                let (lo, hi) = range(k);
                assert!(has(k) && (lo..=hi).contains(v), "{k} = {v}");
            }
        }
    }

    #[test]
    fn readouts_and_pictures() {
        assert_eq!(pan_text(0.0), "C");
        assert_eq!(pan_text(-40.0), "L40");
        assert_eq!(pan_text(25.0), "R25");
        assert_eq!(offset_text(12.0), "+12.00 ms");
        assert_eq!(offset_text(-3.5), "-3.50 ms");
        assert_eq!(offset_words(0.0), "together");
        assert_eq!(show("rate", 0.6, "Hz", &[]), "0.60 Hz");
        assert_eq!(period_text(0.5), "2.00 s per turn");
        assert_eq!(period_text(4.0), "250 ms per turn");
        // Every shape stays within -1..1.
        for s in 0..3 {
            for i in 0..=200 {
                assert!(lfo(s, i as f64 / 50.0).abs() <= 1.0 + 1e-9);
            }
        }
        // The chorus voices swing about their delay, one tap each.
        let (taps, (lo, hi)) = chorus_taps(18.0, 1.0, 4, 0.0);
        assert_eq!(taps.len(), 4);
        assert!(taps.iter().all(|t| (lo - 1e-9..=hi + 1e-9).contains(t)));
        assert!(lo < 18.0 && hi > 18.0);
        // A dry-and-wet comb: a notch where the delay is half a cycle,
        // a peak where it is a whole one.
        let notch = comb_db(500.0, 1.0, 0.0, 1.0, 1.0);
        let peak = comb_db(1000.0, 1.0, 0.0, 1.0, 1.0);
        assert!(notch < -30.0 && (peak - 6.02).abs() < 0.1, "{notch} {peak}");
        // The phaser passes the far ends and notches near its centre.
        let n = |f: f64| notch_db(f, 1000.0, 2, 0.0, 1.0, 1.0, 48_000.0);
        assert!(n(1000.0) < -30.0, "{}", n(1000.0));
        assert!(n(20.0) > 5.0);
    }
}
