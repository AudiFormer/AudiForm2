// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Stereo Width, on a phosphor-green scope faceplate. On the left, a
//! vectorscope: a typical stereo mix (made up, the same every time) put
//! through the settings and drawn as a cloud of dots, mid up and the
//! sides across, so a mono sound is an upright line, a wide one a broad
//! cloud and a panned one leans toward its side; while playing it
//! shimmers and swells with the output level. Under it, the correlation
//! that mix would have (+1 mono, below 0 it starts to cancel when summed
//! to mono). On the right, the two settings as big readouts and the
//! picture between the speakers. Below, two sliders across the window,
//! each with a notch dead in the middle where it leaves the sound alone:
//! Center Pan runs left to right with the center at the notch; Width
//! runs from mono (0%) on the left through 100% at the notch to 300% on
//! the right. Near the notch the thumb settles onto it; double-click a
//! slider to go back to the notch.

use egui::{
    pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke,
};

use super::layout::{GAP, GAP_S};
use super::parts;
use super::space::{self, Look};
use super::{Env, Fx};
use crate::i18n::tr;
use crate::theme::{c, ca, lerp, Theme};

/// Graphite with a green phosphor light: a scope's bezel.
const LOOK: Look = Look {
    face: [0x1b, 0x23, 0x1f],
    face2: [0x0d, 0x12, 0x0f],
    ink: [0xdc, 0xf5, 0xe4],
    glow: [0x4c, 0xee, 0x8a],
};

/// The face's width inside the plate.
const FACE_W: f32 = 448.0;
/// The scope's screen (square).
const SCOPE: f32 = 196.0;

/// How near the notch (as a share of the slider) the thumb settles on it.
const DETENT: f32 = 0.025;

/// Where a value sits on its slider (0 left, 1 right), and back.
struct Scale {
    to_pos: fn(f64) -> f32,
    to_val: fn(f32) -> f64,
    notch: f64,
}

/// Center Pan: -100 (left) .. 100 (right), the center in the middle.
const PAN: Scale = Scale {
    to_pos: |v| ((v + 100.0) / 200.0) as f32,
    to_val: |p| f64::from(p) * 200.0 - 100.0,
    notch: 0.0,
};

/// Width: 0% .. 100% across the left half, 100% .. 300% across the right.
const WIDTH: Scale = Scale {
    to_pos: |v| {
        if v <= 100.0 {
            (v / 200.0) as f32
        } else {
            (0.5 + (v - 100.0) / 400.0) as f32
        }
    },
    to_val: |p| {
        if p <= 0.5 {
            f64::from(p) * 200.0
        } else {
            100.0 + (f64::from(p) - 0.5) * 400.0
        }
    },
    notch: 100.0,
};

fn pan_text(v: f64) -> String {
    let n = v.round();
    if n.abs() < 0.5 {
        "C".into()
    } else if n < 0.0 {
        format!("L{}", -n)
    } else {
        format!("R{n}")
    }
}

fn width_text(v: f64) -> String {
    match v.round() {
        w if w <= 0.0 => tr("Mono").into(),
        w => format!("{w}%"),
    }
}

/// The width in a word.
fn width_word(v: f64) -> &'static str {
    let v = v.round();
    if v <= 0.0 {
        crate::i18n::mark("mono")
    } else if v < 100.0 {
        crate::i18n::mark("narrower")
    } else if v == 100.0 {
        crate::i18n::mark("as recorded")
    } else if v <= 200.0 {
        crate::i18n::mark("wider")
    } else {
        crate::i18n::mark("very wide")
    }
}

/// The pan in a few words.
fn pan_word(v: f64) -> &'static str {
    let v = v.round();
    if v == 0.0 {
        crate::i18n::mark("centered")
    } else if v < 0.0 {
        crate::i18n::mark("center moved left")
    } else {
        crate::i18n::mark("center moved right")
    }
}

/// The left and right gains on the mid and the gain on the side, as the
/// effect works them out.
fn gains(pan: f64, width: f64) -> (f32, f32, f32) {
    let theta = ((pan as f32 / 100.0 + 1.0) * std::f32::consts::FRAC_PI_4)
        .clamp(0.0, std::f32::consts::FRAC_PI_2);
    let s2 = std::f32::consts::SQRT_2;
    (theta.cos() * s2, theta.sin() * s2, (width / 100.0) as f32)
}

/// A number from 0 to 1 for `i`, the same every time.
fn hash01(i: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9e37_79b9) ^ 0x85eb_ca6b;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

/// About normally spread, mean 0, spread 1 (four uniforms summed).
fn gauss(i: u32) -> f32 {
    let s: f32 = (0..4)
        .map(|k| hash01(i.wrapping_mul(4).wrapping_add(k)))
        .sum();
    (s - 2.0) * 1.732
}

/// The made-up mix's samples after the settings, as (left, right):
/// `n` of them starting at `seed`.
fn samples(pan: f64, width: f64, seed: u32, n: u32) -> Vec<(f32, f32)> {
    let (gl, gr, gs) = gains(pan, width);
    (0..n)
        .map(|k| {
            let i = seed.wrapping_add(k).wrapping_mul(2);
            let mid = gauss(i) * 0.30;
            let side = gauss(i + 1) * 0.14;
            let s = side * gs;
            (mid * gl + s, mid * gr - s)
        })
        .collect()
}

/// How alike the two sides are: +1 the same, 0 unrelated, -1 opposite.
fn correlation(pts: &[(f32, f32)]) -> f32 {
    let (mut lr, mut ll, mut rr) = (0.0f64, 0.0f64, 0.0f64);
    for &(l, r) in pts {
        lr += f64::from(l * r);
        ll += f64::from(l * l);
        rr += f64::from(r * r);
    }
    let d = (ll * rr).sqrt();
    if d < 1e-12 {
        1.0
    } else {
        (lr / d) as f32
    }
}

/// The theme with its accent and text picked to read on `ground` (a
/// display's dark glass on a light theme, say): the panels' lit drawings
/// use it so they show on every theme.
/// A display's ground: the waveform's, darkened by `k`; on a light theme
/// whose waveform ground is light, the faceplate's own deep colour, so the
/// lit drawings glow on dark glass there too.
pub(super) fn glass(th: &Theme, face2: crate::theme::Rgb, k: f32) -> Color32 {
    let light = crate::mall_life::contrast(th.wave_background, [0, 0, 0]) > 7.0;
    if !th.dark && light {
        lerp(face2, th.wave_background, 0.06)
    } else {
        lerp(th.wave_background, [0, 0, 0], k)
    }
}

pub(super) fn on_ground(th: &Theme, ground: Color32, glow: crate::theme::Rgb) -> Theme {
    use crate::theme::{readable, rgb};
    let g = [rgb(ground)];
    let mut t = th.clone();
    let pale = rgb(lerp(th.accent, [255, 255, 255], 0.45));
    let paler = rgb(lerp(th.accent, [255, 255, 255], 0.65));
    let deep = rgb(lerp(th.accent, [0, 0, 0], 0.45));
    t.accent = if th.dark {
        readable(&g, &[th.accent, pale, paler, deep], 4.5)
    } else {
        // A light theme's accent is darkened for its pale face; on dark
        // glass the faceplate's own light reads better.
        readable(&g, &[glow, th.accent, pale, paler, deep], 4.5)
    };
    t.text = readable(&g, &[th.text, [255, 255, 255], [0, 0, 0]], 4.5);
    let mid = rgb(lerp(t.text, g[0], 0.3));
    t.text_dim = readable(&g, &[th.text_dim, mid], 3.0);
    t
}

pub fn panel(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = space::tinted(&env.th, &LOOK);
    let w = FACE_W.max(super::layout::MIN_W);
    space::with_theme(ui, &th, |ui| {
        space::plate(ui, &th, w, |ui| {
            let pan = fx.get("pan");
            let width = fx.get("width");
            // The title and the settings in words.
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr("Stereo Width").to_uppercase())
                        .size(14.0)
                        .strong()
                        .extra_letter_spacing(1.8)
                        .color(c(th.accent)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} · {}", tr(width_word(width)), tr(pan_word(pan))))
                            .size(11.0)
                            .italics()
                            .color(ca(th.text, 190)),
                    );
                });
            });
            let (rule, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
            ui.painter().line_segment(
                [rule.left_center(), rule.right_center()],
                Stroke::new(1.0_f32, ca(th.accent, 80)),
            );
            ui.add_space(GAP_S);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    let corr = scope(ui, env, &th, pan, width);
                    ui.add_space(6.0);
                    corr_bar(ui, &th, SCOPE, corr);
                });
                ui.add_space(GAP);
                let side_w = w - SCOPE - GAP;
                ui.vertical(|ui| {
                    ui.set_width(side_w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    readouts(ui, &th, side_w, pan, width);
                    ui.add_space(GAP_S);
                    speakers(ui, &th, side_w, SCOPE + 32.0 - 64.0 - GAP_S, pan, width);
                });
            });
            ui.add_space(GAP);
            slider(
                ui,
                fx,
                &th,
                "pan",
                crate::i18n::mark("Center Pan"),
                &[
                    (0.0, "L"),
                    (0.25, "50"),
                    (0.5, "C"),
                    (0.75, "50"),
                    (1.0, "R"),
                ],
                &PAN,
                pan_text,
                "Moves what both sides share left or right. The notch is the center.",
            );
            ui.add_space(GAP_S);
            slider(
                ui,
                fx,
                &th,
                "width",
                crate::i18n::mark("Width"),
                &[
                    (0.0, crate::i18n::mark("Mono")),
                    (0.25, "50%"),
                    (0.5, "100%"),
                    (0.75, "200%"),
                    (1.0, "300%"),
                ],
                &WIDTH,
                width_text,
                "Narrower to the left (down to mono), wider to the right. The notch is 100%: unchanged.",
            );
        });
    });
}

/// The scope: the mix after the settings as a cloud of dots, mid up and
/// the sides across. Gives the cloud's correlation.
fn scope(ui: &mut egui::Ui, env: &Env, th: &Theme, pan: f64, width: f64) -> f32 {
    let (rect, resp) = ui.allocate_exact_size(vec2(SCOPE, SCOPE), Sense::hover());
    resp.on_hover_text(tr(
        "A typical mix through these settings: mid up, the sides across. Mono is an upright line; wider spreads the dots out; a moved center leans toward its side.",
    ));
    let p = ui.painter_at(rect);
    let square = th.bevel.is_some();
    let round = Rounding::same(if square { 0.0 } else { 10.0 });
    // The screen: dark glass, a touch lighter in the middle.
    let glass = glass(th, LOOK.face2, 0.45);
    let th = &on_ground(th, glass, LOOK.glow);
    p.rect_filled(rect, round, glass);
    let ctr = rect.center();
    let r = SCOPE / 2.0 - 16.0;
    p.add(halo(
        ctr,
        r * 1.25,
        ca(th.accent, if th.dark { 22 } else { 16 }),
    ));

    // The graticule: the diamond, the axes and the L and R diagonals.
    let faint = Stroke::new(1.0_f32, ca(th.accent, 46));
    let dim = Stroke::new(1.0_f32, ca(th.accent, 90));
    let dia = [
        pos2(ctr.x, ctr.y - r),
        pos2(ctr.x + r, ctr.y),
        pos2(ctr.x, ctr.y + r),
        pos2(ctr.x - r, ctr.y),
    ];
    p.add(Shape::closed_line(dia.to_vec(), dim));
    let half: Vec<Pos2> = dia.iter().map(|q| ctr + (*q - ctr) * 0.5).collect();
    p.add(Shape::closed_line(half, faint));
    p.line_segment([dia[0], dia[2]], faint);
    p.line_segment([dia[1], dia[3]], faint);
    let d = r * std::f32::consts::FRAC_1_SQRT_2;
    p.line_segment([ctr + vec2(-d, -d), ctr + vec2(d, d)], faint);
    p.line_segment([ctr + vec2(d, -d), ctr + vec2(-d, d)], faint);
    let font = FontId::proportional(10.0);
    let lab = ca(th.text, 170);
    p.text(
        dia[0] - vec2(0.0, 3.0),
        Align2::CENTER_BOTTOM,
        "M",
        font.clone(),
        lab,
    );
    p.text(
        ctr + vec2(-d - 3.0, -d - 3.0),
        Align2::RIGHT_BOTTOM,
        "L",
        font.clone(),
        lab,
    );
    p.text(
        ctr + vec2(d + 3.0, -d - 3.0),
        Align2::LEFT_BOTTOM,
        "R",
        font.clone(),
        lab,
    );
    p.text(
        dia[3] - vec2(3.0, 0.0),
        Align2::RIGHT_CENTER,
        "S",
        font.clone(),
        ca(th.text, 110),
    );
    p.text(
        dia[1] + vec2(3.0, 0.0),
        Align2::LEFT_CENTER,
        "S",
        font,
        ca(th.text, 110),
    );

    // The cloud. While playing it moves on and swells with the output.
    let playing = env.playing && env.levels.is_some();
    let (seed, size) = if playing {
        let out = env.levels.map_or(0.0, |l| l.1);
        let lv = ((Env::db(out) + 42.0) / 42.0).clamp(0.08, 1.0) as f32;
        let swell = parts::ballistic(ui, ui.id().with("width-swell"), f64::from(lv), 0.12) as f32;
        let frame = (ui.input(|i| i.time) * 24.0) as u32;
        ui.ctx().request_repaint();
        (frame.wrapping_mul(97), 0.35 + 0.75 * swell)
    } else {
        (0, 1.0)
    };
    let pts = samples(pan, width, seed, 460);
    let k = r * size * 0.62;
    let dot = ca(th.accent, if th.dark { 170 } else { 200 });
    let bloom = ca(th.accent, if th.dark { 9 } else { 8 });
    let mut shapes = Vec::with_capacity(pts.len() * 2);
    for &(l, rr) in &pts {
        let q = pos2(ctr.x + (rr - l) * k, ctr.y - (l + rr) * k);
        shapes.push(Shape::circle_filled(q, 2.6, bloom));
        shapes.push(Shape::rect_filled(
            Rect::from_center_size(q, vec2(1.5, 1.5)),
            Rounding::ZERO,
            dot,
        ));
    }
    p.extend(shapes);
    // The bezel.
    if square {
        crate::skin::bevel(&p, rect, th, true);
    } else {
        p.rect_stroke(
            rect.shrink(0.5),
            round,
            Stroke::new(
                1.5_f32,
                Color32::from_black_alpha(if th.dark { 200 } else { 60 }),
            ),
        );
        p.rect_stroke(
            rect.shrink(2.0),
            round,
            Stroke::new(1.0_f32, ca(th.accent, 40)),
        );
    }
    correlation(&pts)
}

/// A soft round glow, bright in the middle and gone at `r`.
fn halo(ctr: Pos2, r: f32, col: Color32) -> Shape {
    let mut m = egui::Mesh::default();
    m.colored_vertex(ctr, col);
    let n = 40u32;
    for i in 0..n {
        let a = std::f32::consts::TAU * i as f32 / n as f32;
        m.colored_vertex(ctr + vec2(a.cos(), a.sin()) * r, Color32::TRANSPARENT);
    }
    for i in 0..n {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    Shape::mesh(m)
}

/// The correlation bar: -1 to +1, lit from the middle to the value, in
/// the warning colour below zero.
fn corr_bar(ui: &mut egui::Ui, th: &Theme, w: f32, corr: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
    resp.on_hover_text(tr(
        "How alike the two sides would be: +1 is mono; near 0 is very wide; below 0 the sides start to cancel when played in mono.",
    ));
    let p = ui.painter_at(rect.expand(1.0));
    p.text(
        rect.left_top(),
        Align2::LEFT_TOP,
        tr("Correlation").to_uppercase(),
        FontId::proportional(9.0),
        c(th.text_dim),
    );
    p.text(
        rect.right_top(),
        Align2::RIGHT_TOP,
        format!("{corr:+.2}"),
        FontId::monospace(10.0),
        c(th.text),
    );
    let track = Rect::from_min_max(
        pos2(rect.left(), rect.bottom() - 9.0),
        pos2(rect.right(), rect.bottom() - 3.0),
    );
    p.rect_filled(
        track,
        Rounding::same(3.0),
        lerp(th.wave_background, [0, 0, 0], 0.2),
    );
    let x = |v: f32| track.center().x + v.clamp(-1.0, 1.0) * track.width() / 2.0;
    let col = if corr < 0.0 {
        c(th.meter_high)
    } else {
        c(th.accent)
    };
    let (a, b) = (x(0.0).min(x(corr)), x(0.0).max(x(corr)));
    p.rect_filled(
        Rect::from_min_max(pos2(a, track.top()), pos2(b.max(a + 2.0), track.bottom())),
        Rounding::same(2.0),
        col,
    );
    for v in [-1.0, -0.5, 0.0, 0.5, 1.0] {
        p.line_segment(
            [pos2(x(v), track.top() - 3.0), pos2(x(v), track.top() - 1.0)],
            Stroke::new(1.0_f32, ca(th.text_dim, 150)),
        );
    }
}

/// The two settings as big readouts, side by side.
fn readouts(ui: &mut egui::Ui, th: &Theme, w: f32, pan: f64, width: f64) {
    let (rect, _) = ui.allocate_exact_size(vec2(w, 64.0), Sense::hover());
    let p = ui.painter_at(rect);
    let well = glass(th, LOOK.face2, 0.35);
    let th = &on_ground(th, well, LOOK.glow);
    let half = (w - GAP_S) / 2.0;
    for (k, (name, value)) in [
        (crate::i18n::mark("Width"), width_text(width)),
        (crate::i18n::mark("Center"), pan_text(pan)),
    ]
    .into_iter()
    .enumerate()
    {
        let r = Rect::from_min_size(
            pos2(rect.left() + k as f32 * (half + GAP_S), rect.top()),
            vec2(half, rect.height()),
        );
        let square = th.bevel.is_some();
        let round = Rounding::same(if square { 0.0 } else { 6.0 });
        p.rect_filled(r, round, well);
        if square {
            crate::skin::bevel(&p, r, th, true);
        } else {
            p.rect_stroke(r, round, Stroke::new(1.0_f32, ca(th.border, 200)));
        }
        p.text(
            r.left_top() + vec2(9.0, 6.0),
            Align2::LEFT_TOP,
            tr(name).to_uppercase(),
            FontId::proportional(9.5),
            c(th.text_dim),
        );
        p.text(
            pos2(r.right() - 10.0, r.bottom() - 6.0),
            Align2::RIGHT_BOTTOM,
            value,
            FontId::monospace(26.0),
            c(th.accent),
        );
    }
}

/// Between the speakers: where the sound lies, from one speaker to the
/// other at 100%, past them (in a hatch) wider than that, a dot in mono.
fn speakers(ui: &mut egui::Ui, th: &Theme, w: f32, h: f32, pan: f64, width: f64) {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    resp.on_hover_text(tr(
        "Where the sound sits between the speakers: from one to the other at 100%, a single point in mono; past them it only seems wider.",
    ));
    let p = ui.painter_at(rect);
    let well = glass(th, LOOK.face2, 0.35);
    let th = &on_ground(th, well, LOOK.glow);
    let square = th.bevel.is_some();
    let round = Rounding::same(if square { 0.0 } else { 6.0 });
    p.rect_filled(rect, round, well);
    if square {
        crate::skin::bevel(&p, rect, th, true);
    } else {
        p.rect_stroke(rect, round, Stroke::new(1.0_f32, ca(th.border, 200)));
    }
    let (xl, xr) = (rect.left() + w * 0.2, rect.right() - w * 0.2);
    let y = rect.top() + rect.height() * 0.46;
    // The listener, below the middle, and faint lines to the speakers.
    let head = pos2(rect.center().x, rect.bottom() - 16.0);
    for x in [xl, xr] {
        p.line_segment(
            [head, pos2(x, rect.top() + 36.0)],
            Stroke::new(1.0_f32, ca(th.accent, 36)),
        );
    }
    p.circle_filled(head, 6.0, lerp(th.panel_raised, th.text, 0.2));
    p.circle_stroke(head, 6.0, Stroke::new(1.0_f32, ca(th.text, 120)));
    // The speakers.
    for x in [xl, xr] {
        let cab = Rect::from_center_size(pos2(x, rect.top() + 24.0), vec2(18.0, 22.0));
        p.rect_filled(
            cab,
            Rounding::same(2.0),
            lerp(th.panel_raised, th.text, 0.12),
        );
        p.rect_stroke(
            cab,
            Rounding::same(2.0),
            Stroke::new(1.0_f32, ca(th.border, 230)),
        );
        p.circle_stroke(
            cab.center() + vec2(0.0, 3.0),
            5.5,
            Stroke::new(1.2_f32, ca(th.text, 150)),
        );
        p.circle_filled(cab.center() - vec2(0.0, 6.5), 1.8, ca(th.text, 150));
    }
    // The sound: its middle at the pan, spread with the width.
    let span = (xr - xl) / 2.0;
    let mid = rect.center().x + (pan / 100.0) as f32 * span;
    let half = (width / 100.0) as f32 * span;
    let (a, b) = (mid - half, mid + half);
    let lit = c(th.accent);
    let band = |x0: f32, x1: f32, alpha: f32| {
        if x1 - x0 > 0.5 {
            p.rect_filled(
                Rect::from_min_max(pos2(x0, y - 5.0), pos2(x1, y + 5.0)),
                Rounding::same(5.0),
                lit.gamma_multiply(alpha),
            );
        }
    };
    // Inside the speakers solid, past them faint.
    band(a.max(xl), b.min(xr), 0.75);
    band(a, a.min(xl), 0.22);
    band(b.max(xr), b, 0.22);
    if half < 1.0 {
        p.circle_filled(pos2(mid, y), 5.0, lit);
    }
    p.line_segment(
        [pos2(mid, y - 10.0), pos2(mid, y + 10.0)],
        Stroke::new(2.0_f32, lerp(th.accent, [255, 255, 255], 0.4)),
    );
}

#[allow(clippy::too_many_arguments)]
fn slider(
    ui: &mut egui::Ui,
    fx: &mut Fx,
    th: &Theme,
    key: &str,
    name: &str,
    marks: &[(f32, &str)],
    sc: &Scale,
    text: fn(f64) -> String,
    tip: &str,
) {
    let v = fx.get(key);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(name).to_uppercase())
                .size(11.0)
                .extra_letter_spacing(1.0)
                .color(c(th.text)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // A value box: drag it, or double-click it to type a value.
            if let Some(ctl) = fx.ctl(key).cloned() {
                let mut bv = v;
                let b = crate::widgets::value_box(
                    ui,
                    fx.uid.with(("width-box", key)),
                    &mut bv,
                    ctl.min,
                    ctl.max,
                    false,
                    76.0,
                    &|x| text(x),
                );
                if b.changed() {
                    fx.set_live(key, bv);
                }
                fx.track(&b);
            }
        });
    });
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 40.0), Sense::click_and_drag());
    let resp = resp.on_hover_text(tr(tip));
    let cy = rect.top() + 14.0;
    let track = Rect::from_min_max(
        pos2(rect.left() + 12.0, cy - 3.0),
        pos2(rect.right() - 12.0, cy + 3.0),
    );
    let x_of = |p: f32| track.left() + p.clamp(0.0, 1.0) * track.width();
    let p = ui.painter_at(rect.expand(2.0));
    // The slot, sunk into the face, lit from the notch to the thumb.
    p.rect_filled(
        track.expand(1.0),
        Rounding::same(4.0),
        Color32::from_black_alpha(if th.dark { 120 } else { 40 }),
    );
    p.rect_filled(
        track,
        Rounding::same(3.0),
        lerp(th.wave_background, [0, 0, 0], 0.2),
    );
    let mid = x_of(0.5);
    let at = x_of((sc.to_pos)(v));
    let lit = Rect::from_min_max(
        pos2(mid.min(at), track.top()),
        pos2(mid.max(at), track.bottom()),
    );
    if lit.width() > 0.5 {
        p.rect_filled(lit.expand(2.0), Rounding::same(5.0), ca(th.accent, 40));
        p.rect_filled(lit, Rounding::same(3.0), ca(th.accent, 220));
    }
    // The scale under the slot; the notch marked above and below.
    let font = FontId::proportional(9.5);
    for (q, label) in marks {
        let x = x_of(*q);
        let notch = (*q - 0.5).abs() < 1e-3;
        p.line_segment(
            [
                pos2(x, track.bottom() + 3.0),
                pos2(x, track.bottom() + if notch { 9.0 } else { 6.0 }),
            ],
            Stroke::new(
                if notch { 2.0_f32 } else { 1.0 },
                if notch {
                    c(th.text)
                } else {
                    ca(th.text_dim, 160)
                },
            ),
        );
        let align = if *q <= 0.0 {
            Align2::LEFT_TOP
        } else if *q >= 1.0 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        let lx = if *q <= 0.0 {
            track.left() - 4.0
        } else if *q >= 1.0 {
            track.right() + 4.0
        } else {
            x
        };
        p.text(
            pos2(lx, track.bottom() + 11.0),
            align,
            tr(label),
            font.clone(),
            if notch { c(th.text) } else { c(th.text_dim) },
        );
    }
    p.add(Shape::convex_polygon(
        vec![
            pos2(mid - 4.0, track.top() - 9.0),
            pos2(mid + 4.0, track.top() - 9.0),
            pos2(mid, track.top() - 4.0),
        ],
        c(th.text),
        Stroke::NONE,
    ));
    // The thumb: a pill with a lit line down its middle.
    let hot = resp.hovered() || resp.dragged();
    let thumb = Rect::from_center_size(pos2(at, cy), vec2(12.0, 22.0));
    p.rect_filled(
        thumb.translate(vec2(0.0, 1.5)),
        Rounding::same(4.0),
        Color32::from_black_alpha(90),
    );
    p.rect_filled(
        thumb,
        Rounding::same(4.0),
        lerp(th.panel_raised, th.text, if hot { 0.45 } else { 0.3 }),
    );
    p.rect_stroke(
        thumb,
        Rounding::same(4.0),
        Stroke::new(1.0_f32, ca(th.border, 230)),
    );
    p.line_segment(
        [pos2(at, thumb.top() + 4.0), pos2(at, thumb.bottom() - 4.0)],
        Stroke::new(2.0_f32, c(th.accent)),
    );

    if resp.double_clicked() {
        fx.set(key, sc.notch);
        return;
    }
    if let Some(pp) = resp
        .interact_pointer_pos()
        .filter(|_| resp.dragged() || resp.clicked())
    {
        let mut pos = (pp.x - track.left()) / track.width().max(1.0);
        // Fine control with Ctrl or Shift held: a tenth of the movement.
        let fine = ui.input(|i| i.modifiers.ctrl || i.modifiers.shift);
        if fine && resp.dragged() {
            pos = (sc.to_pos)(v) + resp.drag_delta().x / track.width().max(1.0) * 0.1;
        }
        let pos = pos.clamp(0.0, 1.0);
        let pos = if !fine && (pos - 0.5).abs() < DETENT {
            0.5
        } else {
            pos
        };
        let nv = (sc.to_val)(pos);
        if resp.clicked() {
            fx.set(key, nv);
        } else {
            fx.set_live(key, nv);
        }
    }
    if resp.drag_stopped() {
        fx.released = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notch_is_dead_middle_and_the_scales_round_trip() {
        assert_eq!((PAN.to_pos)(0.0), 0.5);
        assert_eq!((WIDTH.to_pos)(100.0), 0.5);
        assert_eq!((WIDTH.to_pos)(0.0), 0.0);
        assert_eq!((WIDTH.to_pos)(300.0), 1.0);
        for v in [0.0, 25.0, 100.0, 180.0, 300.0] {
            assert!(((WIDTH.to_val)((WIDTH.to_pos)(v)) - v).abs() < 1e-3, "{v}");
        }
        for v in [-100.0, -40.0, 0.0, 40.0, 100.0] {
            assert!(((PAN.to_val)((PAN.to_pos)(v)) - v).abs() < 1e-3, "{v}");
        }
        assert_eq!(pan_text(-40.0), "L40");
        assert_eq!(pan_text(0.2), "C");
        assert_eq!(width_text(0.0), "Mono");
    }

    #[test]
    fn the_scope_follows_the_settings() {
        // Mono: both sides the same, correlation 1.
        let mono = samples(0.0, 0.0, 0, 400);
        assert!(mono.iter().all(|(l, r)| (l - r).abs() < 1e-6));
        assert!((correlation(&mono) - 1.0).abs() < 1e-4);
        // Wider is less alike; very wide goes below zero.
        let c100 = correlation(&samples(0.0, 100.0, 0, 400));
        let c300 = correlation(&samples(0.0, 300.0, 0, 400));
        assert!(c100 > 0.4 && c100 < 0.95, "{c100}");
        assert!(c300 < c100, "{c300}");
        // Panned left: the left side carries more.
        let left = samples(-80.0, 100.0, 0, 400);
        let (el, er) = left
            .iter()
            .fold((0.0, 0.0), |(a, b), (l, r)| (a + l * l, b + r * r));
        assert!(el > 4.0 * er);
        assert_eq!(width_word(100.0), "as recorded");
        assert_eq!(pan_word(-3.0), "center moved left");
    }
}
