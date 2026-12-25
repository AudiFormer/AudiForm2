// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Faces for AudiForm's own dynamics effects, each with a look of its own
//! (original designs, see docs/clean-room.md):
//!
//! * **Dynamics** ("Slate"): steel blue with a cyan light; a large
//!   transfer curve (drag its threshold line) with the knee shaded and a
//!   gain-reduction column beside it, Threshold and Ratio either side,
//!   the timing and makeup dials on a rail under them.
//! * **Limiter** ("Brick"): black and crimson under a band of bricks; a
//!   wall display where the recent peaks (after the boost) run into the
//!   ceiling, the part the limiter shaves off lit red.
//! * **De-Esser** ("Lilac"): deep indigo with a lilac light; the cut drawn
//!   over the frequencies (drag the corner), a level strip with the
//!   threshold on it (drag it), and three dials.
//! * **Breath Gate** ("Phosphor"): an oscilloscope green; the gate's
//!   envelope (attack, hold, release, depth) drawn to scale, an
//!   open / shut lamp and a level strip with the threshold.
//! * **Speech Leveler** ("Walnut"): warm brown with amber; a rider chart
//!   that shows where each input level ends up (the voice level marked,
//!   the pauses left alone) and a centre-zero gain meter.
//! * **Gain** ("Alloy"): a brushed grey plate lit white, a long fader, its dB
//!   scale, a large readout, step buttons and the input and output bars.
//!
//! The meters follow the reduction worked out from the rack's input level
//! and each unit's own curve and timing (the effects do not report their
//! own reduction to the app).

use std::collections::VecDeque;

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Rounding, Sense, Shape, Stroke};

use super::layout::{self, GAP, GAP_S, HERO, KNOB, SIDE};
use super::parts::{self, comp_gr};
use super::{Env, Fx};
use crate::i18n::tr;
use crate::theme::{c, ca, lerp, Rgb, Theme};
use crate::widgets;

// ------------------------------------------------------------ looks

/// A faceplate's colours: face (top, bottom), ink, light and trim.
struct Look {
    face: Rgb,
    face2: Rgb,
    ink: Rgb,
    glow: Rgb,
    trim: Rgb,
}

/// Dynamics: steel blue, cyan light.
const SLATE: Look = Look {
    face: [0x2a, 0x31, 0x3a],
    face2: [0x1b, 0x20, 0x27],
    ink: [0xdc, 0xe6, 0xef],
    glow: [0x4f, 0xc8, 0xe8],
    trim: [0x46, 0x55, 0x66],
};

/// Limiter: black with a hot crimson.
const BRICK: Look = Look {
    face: [0x2a, 0x22, 0x22],
    face2: [0x17, 0x12, 0x12],
    ink: [0xf0, 0xe2, 0xdc],
    glow: [0xf0, 0x4a, 0x3a],
    trim: [0x6e, 0x2c, 0x26],
};

/// De-Esser: deep indigo with a lilac light.
const LILAC: Look = Look {
    face: [0x2a, 0x26, 0x3c],
    face2: [0x18, 0x16, 0x26],
    ink: [0xee, 0xea, 0xfa],
    glow: [0xc4, 0xa8, 0xff],
    trim: [0x5e, 0x52, 0x86],
};

/// Breath Gate: oscilloscope green on black.
const PHOSPHOR: Look = Look {
    face: [0x1f, 0x28, 0x22],
    face2: [0x11, 0x17, 0x13],
    ink: [0xd8, 0xf0, 0xdc],
    glow: [0x5c, 0xf0, 0x7a],
    trim: [0x34, 0x52, 0x3c],
};

/// Speech Leveler: warm walnut with amber.
const WALNUT: Look = Look {
    face: [0x36, 0x2a, 0x22],
    face2: [0x22, 0x19, 0x14],
    ink: [0xf2, 0xe4, 0xd0],
    glow: [0xf2, 0xa6, 0x3a],
    trim: [0x7a, 0x58, 0x3a],
};

/// Gain: brushed grey, lit white.
const ALLOY: Look = Look {
    face: [0x3a, 0x3c, 0x40],
    face2: [0x26, 0x27, 0x2a],
    ink: [0xee, 0xef, 0xf1],
    glow: [0xf4, 0xf4, 0xf6],
    trim: [0x5c, 0x5f, 0x64],
};

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = lerp(a, b, t);
    [m.r(), m.g(), m.b()]
}

/// The theme with a faceplate's colours blended in: mostly the plate's on
/// a dark theme, a tint on a light one.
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
        t.panel_raised = mix(th.panel_raised, look.glow, 0.08);
        t.background = mix(th.background, look.glow, 0.06);
        t.panel = mix(th.panel, look.glow, 0.05);
        t.accent = mix(mix(look.glow, [0, 0, 0], 0.45), th.accent, 0.2);
        t.accent_alt = mix(th.accent_alt, t.accent, 0.5);
        if crate::mall_life::contrast(th.text, th.wave_background) < 4.5 {
            // Dark text over a black display ground (classic themes): the
            // screens and boxes take a light well, so their words read.
            t.wave_background = mix(t.panel_raised, [255, 255, 255], 0.75);
        }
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

/// A faceplate `w` wide inside its margin, its face blended top to
/// bottom with an inset trim line; `top` leaves room for a band that
/// `deco` paints over the plate afterwards.
fn plate(
    ui: &mut egui::Ui,
    th: &Theme,
    look: &Look,
    w: f32,
    top: f32,
    add: impl FnOnce(&mut egui::Ui),
    deco: impl FnOnce(&egui::Painter, Rect),
) {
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
    let rad = if th.bevel.is_some() { 0.0 } else { 6.0 };
    let mut shapes = parts::vgrad(rect, rad, c(th.panel_raised), c(th.background));
    let trim = if th.dark {
        c(look.trim)
    } else {
        ca(look.trim, 110)
    };
    shapes.push(Shape::rect_stroke(
        rect.shrink(1.5),
        rad,
        Stroke::new(1.5_f32, trim),
    ));
    shapes.push(Shape::rect_stroke(
        rect,
        rad,
        Stroke::new(
            1.0_f32,
            Color32::from_black_alpha(if th.dark { 200 } else { 90 }),
        ),
    ));
    ui.painter().set(back, Shape::Vec(shapes));
    deco(&ui.painter().clone(), rect);
}

/// A heading `w` wide: the name in spaced capitals in the light, a line
/// about it, and a readout chip on the right (none when `chip` is empty).
fn heading(ui: &mut egui::Ui, th: &Theme, w: f32, title: &str, sub: &str, chip: &str, mono: bool) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
    let p = ui.painter();
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &title.to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: if mono {
                FontId::monospace(14.0)
            } else {
                FontId::proportional(14.0)
            },
            color: c(th.accent),
            extra_letter_spacing: if mono { 1.0 } else { 3.0 },
            ..Default::default()
        },
    );
    let g = p.layout_job(job);
    let tw = g.size().x;
    p.galley(
        pos2(r.left(), r.center().y - g.size().y / 2.0),
        g,
        c(th.accent),
    );
    if !sub.is_empty() {
        p.text(
            pos2(r.left() + tw + 10.0, r.center().y + 1.0),
            Align2::LEFT_CENTER,
            sub,
            FontId::proportional(10.5),
            c(th.text_dim),
        );
    }
    if !chip.is_empty() {
        let g = p.layout_no_wrap(chip.to_string(), FontId::monospace(11.0), c(th.text));
        let box_ = Rect::from_min_size(
            pos2(r.right() - g.size().x - 14.0, r.center().y - 9.0),
            vec2(g.size().x + 14.0, 18.0),
        );
        p.rect_filled(box_, Rounding::same(3.0), screen_fill(th));
        p.rect_stroke(
            box_,
            Rounding::same(3.0),
            Stroke::new(1.0_f32, ca(th.accent, 90)),
        );
        p.galley(box_.min + vec2(7.0, 9.0 - g.size().y / 2.0), g, c(th.text));
    }
    let y = r.bottom() + 3.0;
    p.line_segment(
        [pos2(r.left(), y), pos2(r.right(), y)],
        Stroke::new(1.0_f32, ca(th.accent, 60)),
    );
    ui.add_space(GAP_S + 2.0);
}

/// The fill of a display screen.
fn screen_fill(th: &Theme) -> Color32 {
    if th.dark {
        lerp(th.background, [0, 0, 0], 0.45)
    } else {
        c(th.wave_background)
    }
}

/// A recessed display screen.
fn screen(p: &egui::Painter, th: &Theme, rect: Rect) {
    let rad = if th.bevel.is_some() { 0.0 } else { 4.0 };
    p.rect_filled(rect, Rounding::same(rad), screen_fill(th));
    // A soft light from the top of the glass.
    p.add(Shape::mesh(parts::blend(
        Rect::from_min_max(
            rect.min,
            pos2(rect.right(), rect.top() + rect.height() * 0.4),
        ),
        ca(th.accent, if th.dark { 14 } else { 8 }),
        Color32::TRANSPARENT,
    )));
    if th.bevel.is_some() {
        crate::skin::bevel(p, rect, th, true);
    } else {
        p.rect_stroke(
            rect,
            Rounding::same(rad),
            Stroke::new(
                1.0_f32,
                Color32::from_black_alpha(if th.dark { 220 } else { 70 }),
            ),
        );
    }
}

/// A dB figure to one place, signed, never "-0.0".
fn db1(v: f64) -> String {
    if v.abs() < 0.05 {
        "0.0".into()
    } else if v > 0.0 {
        format!("+{v:.1}")
    } else {
        format!("{v:.1}")
    }
}

fn small(p: &egui::Painter, at: Pos2, align: Align2, text: impl ToString, col: Color32) {
    p.text(at, align, text.to_string(), FontId::proportional(9.0), col);
}

/// A line with a glow under it on dark themes.
fn glow_line(p: &egui::Painter, th: &Theme, pts: Vec<Pos2>, w: f32, col: Color32) {
    if th.dark {
        p.add(Shape::line(
            pts.clone(),
            Stroke::new(w + 4.0, col.gamma_multiply(0.18)),
        ));
    }
    p.add(Shape::line(pts, Stroke::new(w, col)));
}

/// Drags `key` from a display: `to_value` turns the pointer into a value.
/// Double-click resets it.
fn drag_value(fx: &mut Fx, resp: &egui::Response, key: &str, to_value: impl Fn(Pos2) -> f64) {
    if resp.double_clicked() {
        if let Some(d) = fx.ctl(key).map(|c| c.default) {
            fx.set(key, d);
        }
    } else if resp.dragged() {
        if let Some(pt) = resp.interact_pointer_pos() {
            fx.set_live(key, to_value(pt));
        }
    }
    if resp.drag_stopped() {
        fx.released = true;
    }
    if resp.hovered() || resp.dragged() {
        resp.ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
}

/// A lit push switch for a toggle: an LED and its name.
fn led_toggle(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx, key: &str) {
    let Some(name) = fx.ctl(key).map(|c| c.name.clone()) else {
        return;
    };
    let on = fx.on(key);
    let font = FontId::proportional(10.5);
    let text = tr(&name).to_string();
    let tw = ui.fonts(|f| {
        f.layout_no_wrap(text.clone(), font.clone(), Color32::WHITE)
            .size()
            .x
    });
    let (rect, resp) = ui.allocate_exact_size(vec2(tw + 30.0, 22.0), Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    p.add(Shape::mesh(parts::blend(
        rect,
        lerp(th.panel_raised, th.text, if hot { 0.16 } else { 0.08 }),
        lerp(th.panel_raised, th.background, 0.6),
    )));
    p.rect_stroke(
        rect,
        Rounding::same(3.0),
        Stroke::new(1.0_f32, ca(th.border, 230)),
    );
    let led = pos2(rect.left() + 12.0, rect.center().y);
    if on {
        p.circle_filled(led, 6.0, ca(th.accent, 50));
        p.circle_filled(led, 3.5, c(th.accent));
    } else {
        p.circle_filled(led, 3.5, lerp(th.accent, th.background, 0.8));
        p.circle_stroke(led, 3.5, Stroke::new(1.0_f32, ca(th.border, 200)));
    }
    p.text(
        pos2(rect.left() + 21.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        c(th.text),
    );
    if resp.clicked() {
        fx.set(key, if on { 0.0 } else { 1.0 });
    }
}

/// A vertical gain-reduction column `h` tall: lit down from the top by
/// `gr` dB (0 to `max`), with its scale on the right.
fn gr_column(ui: &mut egui::Ui, th: &Theme, gr: f64, max: f64, h: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(34.0, h), Sense::hover());
    let bar = Rect::from_min_size(rect.min + vec2(0.0, 12.0), vec2(12.0, h - 12.0));
    let p = ui.painter();
    small(
        p,
        pos2(bar.center().x, rect.top()),
        Align2::CENTER_TOP,
        "GR",
        c(th.text_dim),
    );
    p.rect_filled(bar, Rounding::same(2.0), screen_fill(th));
    let y = |db: f64| bar.top() + bar.height() * (db / max).clamp(0.0, 1.0) as f32;
    if gr > 0.05 {
        p.add(Shape::mesh(parts::blend(
            Rect::from_min_max(bar.min + vec2(2.0, 1.0), pos2(bar.right() - 2.0, y(gr))),
            c(th.accent),
            lerp(th.accent, th.meter_high, 0.6),
        )));
    }
    for m in [3.0, 6.0, 12.0, 18.0, 24.0, 40.0, 60.0] {
        if m > max {
            continue;
        }
        let yy = y(m);
        p.line_segment(
            [pos2(bar.right(), yy), pos2(bar.right() + 3.0, yy)],
            Stroke::new(1.0_f32, ca(th.text_dim, 160)),
        );
        small(
            p,
            pos2(bar.right() + 5.0, yy),
            Align2::LEFT_CENTER,
            m,
            c(th.text_dim),
        );
    }
    p.rect_stroke(
        bar,
        Rounding::same(2.0),
        Stroke::new(1.0_f32, ca(th.border, 220)),
    );
}

/// A horizontal level strip `w` wide: the rack's input level from `lo` to
/// 0 dB, the threshold `key` as a handle on it (drag it; double-click
/// resets), the level over the threshold lit hot.
#[allow(clippy::too_many_arguments)]
fn threshold_strip(
    ui: &mut egui::Ui,
    th: &Theme,
    fx: &mut Fx,
    key: &str,
    input: Option<f64>,
    lo: f64,
    w: f32,
    caption: &str,
) {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click_and_drag());
    let bar = Rect::from_min_max(
        pos2(rect.left() + 46.0, rect.top() + 3.0),
        pos2(rect.right() - 4.0, rect.top() + 15.0),
    );
    let x = |db: f64| bar.left() + bar.width() * ((db - lo) / -lo).clamp(0.0, 1.0) as f32;
    let thr = fx.get(key);
    drag_value(fx, &resp, key, |pt| {
        lo + f64::from((pt.x - bar.left()) / bar.width()) * -lo
    });
    let p = ui.painter();
    small(
        p,
        pos2(rect.left(), bar.center().y),
        Align2::LEFT_CENTER,
        caption.to_uppercase(),
        c(th.text_dim),
    );
    p.rect_filled(bar, Rounding::same(2.0), screen_fill(th));
    if let Some(i) = input.filter(|i| *i > lo) {
        let under = Rect::from_min_max(
            bar.min + vec2(1.0, 2.0),
            pos2(x(i.min(thr)), bar.bottom() - 2.0),
        );
        p.rect_filled(under, Rounding::same(1.0), ca(th.accent, 150));
        if i > thr {
            let over = Rect::from_min_max(
                pos2(x(thr), bar.top() + 2.0),
                pos2(x(i), bar.bottom() - 2.0),
            );
            p.rect_filled(over, Rounding::same(1.0), c(th.meter_high));
        }
    }
    for m in [-80.0, -60.0, -48.0, -36.0, -24.0, -12.0, 0.0] {
        if m < lo {
            continue;
        }
        let xx = x(m);
        p.line_segment(
            [pos2(xx, bar.bottom()), pos2(xx, bar.bottom() + 3.0)],
            Stroke::new(1.0_f32, ca(th.text_dim, 150)),
        );
        small(
            p,
            pos2(xx, bar.bottom() + 4.0),
            Align2::CENTER_TOP,
            m,
            c(th.text_dim),
        );
    }
    p.rect_stroke(
        bar,
        Rounding::same(2.0),
        Stroke::new(1.0_f32, ca(th.border, 220)),
    );
    // The handle: a wedge over the bar and a line through it.
    let hx = x(thr);
    let hot = resp.hovered() || resp.dragged();
    let col = if hot { c(th.text) } else { c(th.accent) };
    p.line_segment(
        [pos2(hx, bar.top() - 2.0), pos2(hx, bar.bottom() + 2.0)],
        Stroke::new(2.0_f32, col),
    );
    p.add(Shape::convex_polygon(
        vec![
            pos2(hx - 5.0, bar.top() - 4.0),
            pos2(hx + 5.0, bar.top() - 4.0),
            pos2(hx, bar.top() + 2.0),
        ],
        col,
        Stroke::NONE,
    ));
    resp.on_hover_text(tr("Drag to set the threshold; double-click resets it"));
}

/// The rack's input level in dB while playing.
fn input_db(env: &Env) -> Option<f64> {
    env.playing.then_some(())?;
    env.levels.map(|(i, _)| Env::db(i))
}

/// A row of small dials, each in an equal cell.
fn dial_row(ui: &mut egui::Ui, fx: &mut Fx, w: f32, keys: &[&str], size: f32) {
    layout::cells(ui, w, keys.len(), |ui, i| {
        fx.knob(ui, keys[i], size, "", &[])
    });
}

/// A strip recessed into the plate, for a row of small dials.
fn rail(ui: &mut egui::Ui, th: &Theme, w: f32, add: impl FnOnce(&mut egui::Ui)) {
    let back = ui.painter().add(Shape::Noop);
    let top = ui.cursor().min;
    ui.add_space(6.0);
    add(ui);
    ui.add_space(6.0);
    let r = Rect::from_min_max(top, pos2(top.x + w, ui.cursor().min.y));
    let rad = if th.bevel.is_some() { 0.0 } else { 5.0 };
    ui.painter().set(
        back,
        Shape::Vec(vec![
            Shape::rect_filled(
                r,
                rad,
                lerp(th.background, [0, 0, 0], if th.dark { 0.25 } else { 0.04 }),
            ),
            Shape::rect_stroke(r, rad, Stroke::new(1.0_f32, ca(th.border, 160))),
        ]),
    );
}

// ------------------------------------------------------------ Dynamics

const W: f32 = 2.0 * SIDE + 272.0;

/// The compressor curve: input across, output up (-60 to 0 dB), the knee
/// shaded, the part over the threshold tinted, the threshold line (drag
/// it) and the input's dot on the curve.
fn comp_graph(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx, size: f32, input: Option<f64>) {
    let (thr, ratio, knee, mk) = (
        fx.get("threshold"),
        fx.get("ratio"),
        fx.get("knee"),
        fx.get("makeup"),
    );
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click_and_drag());
    let (lo, hi) = (-60.0f64, 0.0f64);
    drag_value(fx, &resp, "threshold", |pt| {
        lo + f64::from((pt.x - rect.left()) / rect.width()) * (hi - lo)
    });
    let p = ui.painter_at(rect.expand(2.0));
    screen(&p, th, rect);
    let x = |db: f64| rect.left() + rect.width() * ((db - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
    let y =
        |db: f64| rect.bottom() - rect.height() * ((db - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
    // Over the threshold, and the knee.
    p.rect_filled(
        Rect::from_min_max(pos2(x(thr), rect.top()), rect.max),
        Rounding::ZERO,
        ca(th.accent, if th.dark { 16 } else { 22 }),
    );
    if knee > 0.0 {
        p.rect_filled(
            Rect::from_x_y_ranges(x(thr - knee / 2.0)..=x(thr + knee / 2.0), rect.y_range()),
            Rounding::ZERO,
            ca(th.accent_alt, if th.dark { 18 } else { 26 }),
        );
    }
    for g in [-48.0, -36.0, -24.0, -12.0] {
        let s = Stroke::new(1.0_f32, ca(th.grid, 80));
        p.line_segment([pos2(x(g), rect.top()), pos2(x(g), rect.bottom())], s);
        p.line_segment([pos2(rect.left(), y(g)), pos2(rect.right(), y(g))], s);
        small(
            &p,
            pos2(x(g), rect.bottom() - 2.0),
            Align2::CENTER_BOTTOM,
            g,
            ca(th.text_dim, 200),
        );
        small(
            &p,
            pos2(rect.left() + 3.0, y(g)),
            Align2::LEFT_CENTER,
            g,
            ca(th.text_dim, 200),
        );
    }
    p.extend(Shape::dashed_line(
        &[pos2(x(lo), y(lo)), pos2(x(hi), y(hi))],
        Stroke::new(1.0_f32, ca(th.text_dim, 90)),
        4.0,
        4.0,
    ));
    let curve = |i: f64| i - comp_gr(i, thr, ratio, knee) + mk;
    let pts: Vec<Pos2> = (0..=120)
        .map(|k| {
            let i = lo + k as f64 * 0.5;
            pos2(x(i), y(curve(i)))
        })
        .collect();
    glow_line(&p, th, pts, 2.2, c(th.accent));
    // The threshold line and its tab at the top.
    let hot = resp.hovered() || resp.dragged();
    let tc = if hot {
        c(th.text)
    } else {
        ca(th.accent_alt, 200)
    };
    p.line_segment(
        [pos2(x(thr), rect.top()), pos2(x(thr), rect.bottom())],
        Stroke::new(if hot { 1.6_f32 } else { 1.0 }, tc),
    );
    let tab = Rect::from_center_size(pos2(x(thr), rect.top() + 7.0), vec2(30.0, 13.0));
    p.rect_filled(tab, Rounding::same(2.0), tc);
    p.text(
        tab.center(),
        Align2::CENTER_CENTER,
        format!("{thr:.0}"),
        FontId::monospace(9.5),
        screen_fill(th),
    );
    if let Some(i) = input.filter(|i| *i > lo) {
        let at = pos2(x(i), y(curve(i)));
        p.circle_filled(at, 6.0, ca(th.text, 50));
        p.circle_filled(at, 3.5, c(th.text));
    }
    small(
        &p,
        rect.left_top() + vec2(4.0, 3.0),
        Align2::LEFT_TOP,
        tr("out"),
        c(th.text_dim),
    );
    small(
        &p,
        rect.right_bottom() - vec2(4.0, 12.0),
        Align2::RIGHT_BOTTOM,
        tr("in"),
        c(th.text_dim),
    );
    resp.on_hover_text(tr("Drag to set the threshold; double-click resets it"));
}

pub fn dynamics(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = tinted(&env.th, &SLATE);
    let (thr, ratio, knee) = (fx.get("threshold"), fx.get("ratio"), fx.get("knee"));
    let input = input_db(env);
    let target = input.map_or(0.0, |i| comp_gr(i, thr, ratio, knee));
    let gr = parts::est_gr(
        ui,
        env.key.with("gr"),
        target,
        fx.get("attack"),
        fx.get("release"),
    );
    with_theme(ui, &th, |ui| {
        plate(
            ui,
            &th,
            &SLATE,
            W,
            0.0,
            |ui| {
                heading(
                    ui,
                    &th,
                    W,
                    tr("Dynamics"),
                    tr("compressor"),
                    &format!("GR {} dB", db1(-gr)),
                    false,
                );
                layout::hero(ui, W, SIDE, |ui, i| match i {
                    0 => fx.knob(ui, "threshold", HERO, "", &[-60.0, -40.0, -20.0, 0.0]),
                    1 => {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            comp_graph(ui, &th, fx, 200.0, input);
                            gr_column(ui, &th, gr, 24.0, 200.0);
                        });
                    }
                    _ => fx.knob_fmt(ui, "ratio", HERO, "", &[1.0, 2.0, 4.0, 10.0, 20.0], &|v| {
                        format!("{v:.1}:1")
                    }),
                });
                ui.add_space(GAP);
                rail(ui, &th, W, |ui| {
                    layout::row(ui, W, &[1.0, 1.0, 1.0, 1.0, 1.3], |ui, i| match i {
                        0 => fx.knob(ui, "attack", KNOB, "", &[]),
                        1 => fx.knob(ui, "release", KNOB, "", &[]),
                        2 => fx.knob(ui, "knee", KNOB, "", &[]),
                        3 => fx.knob(ui, "makeup", KNOB, "", &[]),
                        _ => led_toggle(ui, &th, fx, "linked"),
                    });
                });
            },
            |_, _| {},
        );
    });
}

// ------------------------------------------------------------ Limiter

const WALL_N: usize = 150;

/// The recent peaks (after the boost), about 30 a second, kept under the
/// window's id.
fn wall_history(ui: &egui::Ui, env: &Env, boost: f64) -> VecDeque<f32> {
    let id = env.key.with("wall");
    let now = ui.input(|i| i.time);
    let (mut h, last): (VecDeque<f32>, f64) = ui
        .ctx()
        .data(|d| d.get_temp(id))
        .unwrap_or_else(|| (VecDeque::from(vec![-120.0; WALL_N]), now));
    let level = input_db(env).map_or(-120.0, |i| (i + boost) as f32);
    let steps = ((now - last) * 30.0).floor() as usize;
    if steps > 0 {
        for _ in 0..steps.min(WALL_N) {
            h.pop_front();
            h.push_back(level);
        }
        ui.ctx().data_mut(|d| d.insert_temp(id, (h.clone(), now)));
    } else if !h.is_empty() {
        // Keep the newest column current between steps.
        let n = h.len();
        h[n - 1] = h[n - 1].max(level);
    }
    if env.playing || h.iter().any(|v| *v > -100.0) {
        ui.ctx().request_repaint();
    }
    h
}

/// The wall: the recent peaks as columns against the ceiling, the part
/// over it (what the limiter takes off) lit hot; the ceiling a course of
/// bricks.
fn wall(ui: &mut egui::Ui, th: &Theme, hist: &VecDeque<f32>, ceil: f64, size: egui::Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect.expand(1.0));
    screen(&p, th, rect);
    let (lo, hi) = (-48.0f64, 6.0f64);
    let inner = rect.shrink2(vec2(30.0, 6.0));
    let y =
        |db: f64| inner.bottom() - inner.height() * ((db - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
    for g in [-36.0, -24.0, -12.0, 0.0] {
        p.line_segment(
            [pos2(inner.left(), y(g)), pos2(inner.right(), y(g))],
            Stroke::new(1.0_f32, ca(th.grid, if g == 0.0 { 140 } else { 70 })),
        );
        small(
            &p,
            pos2(rect.left() + 26.0, y(g)),
            Align2::RIGHT_CENTER,
            g,
            c(th.text_dim),
        );
    }
    let cw = inner.width() / hist.len().max(1) as f32;
    let yc = y(ceil);
    let mut any = false;
    for (k, v) in hist.iter().enumerate() {
        let v = f64::from(*v);
        if v <= lo {
            continue;
        }
        any = true;
        let x0 = inner.left() + k as f32 * cw;
        let x1 = x0 + (cw - 1.0).max(1.0);
        let top = y(v);
        let fresh = k as f32 / hist.len() as f32;
        p.rect_filled(
            Rect::from_min_max(pos2(x0, top.max(yc)), pos2(x1, inner.bottom())),
            Rounding::ZERO,
            ca(th.accent, (60.0 + 120.0 * fresh) as u8),
        );
        if top < yc {
            p.rect_filled(
                Rect::from_min_max(pos2(x0, top), pos2(x1, yc)),
                Rounding::ZERO,
                c(th.meter_high),
            );
        }
    }
    // The ceiling: a course of bricks along it.
    let bh = 6.0;
    let course = Rect::from_min_max(pos2(inner.left(), yc - bh), pos2(inner.right(), yc));
    let brick = 16.0;
    let mut x = course.left();
    let mut k = 0;
    while x < course.right() {
        let r = Rect::from_min_max(
            pos2(x + 0.5, course.top()),
            pos2((x + brick - 0.5).min(course.right()), course.bottom()),
        );
        let col = if k % 2 == 0 {
            lerp(th.accent, th.background, 0.25)
        } else {
            lerp(th.accent, th.background, 0.45)
        };
        p.rect_filled(r, Rounding::same(1.0), col);
        x += brick;
        k += 1;
    }
    p.line_segment(
        [pos2(inner.left(), yc), pos2(inner.right(), yc)],
        Stroke::new(1.5_f32, c(th.accent)),
    );
    p.text(
        pos2(inner.right() - 2.0, yc - bh - 2.0),
        Align2::RIGHT_BOTTOM,
        format!("{} {ceil:.1} dB", tr("Ceiling")),
        FontId::proportional(10.0),
        c(th.text),
    );
    if !any {
        p.text(
            pos2(inner.center().x, (yc + inner.bottom()) / 2.0),
            Align2::CENTER_CENTER,
            tr("Play to see the peaks meet the wall"),
            FontId::proportional(10.5),
            ca(th.text_dim, 200),
        );
    }
}

/// AudiForm's Limiter (`af.limiter`).
pub fn limiter(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = tinted(&env.th, &BRICK);
    let (ceil, boost) = (fx.get("ceiling"), fx.get("input_boost"));
    let target = input_db(env).map_or(0.0, |i| (i + boost - ceil).max(0.0));
    let gr = parts::est_gr(
        ui,
        env.key.with("gr"),
        target,
        fx.get("lookahead").max(0.5),
        fx.get("release"),
    );
    let hist = wall_history(ui, env, boost);
    let band = 12.0;
    with_theme(ui, &th, |ui| {
        plate(
            ui,
            &th,
            &BRICK,
            W,
            band,
            |ui| {
                heading(
                    ui,
                    &th,
                    W,
                    tr("Limiter"),
                    tr("a brick wall at the ceiling"),
                    &format!("GR {} dB", db1(-gr)),
                    false,
                );
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    wall(ui, &th, &hist, ceil, vec2(W - 40.0, 150.0));
                    gr_column(ui, &th, gr, 24.0, 150.0);
                });
                ui.add_space(GAP);
                layout::row(ui, W, &[1.3, 1.0, 1.0, 1.3], |ui, i| match i {
                    0 => fx.knob(
                        ui,
                        "input_boost",
                        HERO - 8.0,
                        "",
                        &[-24.0, -12.0, 0.0, 12.0, 24.0],
                    ),
                    1 => fx.knob(ui, "lookahead", KNOB, "", &[]),
                    2 => fx.knob(ui, "release", KNOB, "", &[]),
                    _ => fx.knob(ui, "ceiling", HERO - 8.0, "", &[-60.0, -40.0, -20.0, 0.0]),
                });
                ui.add_space(GAP_S);
                rail(ui, &th, W, |ui| {
                    layout::centred(ui, W, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP_S;
                            let name = fx.ctl("detect").map(|c| tr(&c.name).to_string()).unwrap_or_default();
                            let g = ui.painter().layout_no_wrap(name, FontId::proportional(10.0), c(th.text_dim));
                            let (r, _) = ui.allocate_exact_size(vec2(g.size().x, 22.0), Sense::hover());
                            ui.painter().galley(pos2(r.left(), r.center().y - g.size().y / 2.0), g, c(th.text_dim));
                            fx.choice(
                                ui,
                                "detect",
                                &[
                                    tr("Holds every sample under the ceiling"),
                                    tr("Also holds the level a player draws between samples, so the file never goes over once it is played or converted"),
                                ],
                            );
                            ui.add_space(GAP);
                            led_toggle(ui, &th, fx, "linked");
                        });
                    });
                });
            },
            |p, r| {
                // The band of bricks across the top of the plate.
                let b = Rect::from_min_max(
                    r.min + vec2(2.0, 2.0),
                    pos2(r.right() - 2.0, r.top() + 2.0 + band),
                );
                let p = p.with_clip_rect(b);
                p.rect_filled(
                    b,
                    Rounding::ZERO,
                    lerp(BRICK.trim, th.background, if th.dark { 0.35 } else { 0.55 }),
                );
                let (bw, bh) = (22.0, band / 2.0);
                for row in 0..2 {
                    let off = if row == 0 { 0.0 } else { bw / 2.0 };
                    let yy = b.top() + row as f32 * bh;
                    let mut x = b.left() - off;
                    while x < b.right() {
                        p.rect_stroke(
                            Rect::from_min_size(pos2(x, yy), vec2(bw, bh)),
                            Rounding::ZERO,
                            Stroke::new(1.0_f32, Color32::from_black_alpha(110)),
                        );
                        x += bw;
                    }
                }
            },
        );
    });
}

// ------------------------------------------------------------ De-Esser

/// How much of the cut a frequency gets (0 below the split, 1 well over
/// it): the high band of a fourth-order split.
fn split_share(f: f64, fc: f64) -> f64 {
    let r = (f / fc).powi(4);
    r / (1.0 + r)
}

/// The cut over the frequencies: flat below the split, down by the
/// reduction now (solid) and at most (dashed) above it; drag the split.
fn sibilance_view(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx, gr: f64, size: egui::Vec2) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let (flo, fhi) = (500.0f64, 20_000.0f64);
    let inner = rect.shrink2(vec2(4.0, 8.0));
    let fx_of = |f: f64| {
        inner.left() + inner.width() * ((f / flo).ln() / (fhi / flo).ln()).clamp(0.0, 1.0) as f32
    };
    drag_value(fx, &resp, "freq", |pt| {
        flo * (fhi / flo).powf(f64::from((pt.x - inner.left()) / inner.width()))
    });
    let (fc, red) = (fx.get("freq"), fx.get("reduction"));
    let (dlo, dhi) = (-27.0f64, 3.0f64);
    let y = |db: f64| {
        inner.bottom() - inner.height() * ((db - dlo) / (dhi - dlo)).clamp(0.0, 1.0) as f32
    };
    let p = ui.painter_at(rect.expand(1.0));
    screen(&p, th, rect);
    // The sibilant zone, lit.
    let xs = fx_of(fc);
    p.add(Shape::mesh(parts::blend(
        Rect::from_min_max(
            pos2(xs, rect.top() + 1.0),
            pos2(rect.right() - 1.0, rect.bottom() - 1.0),
        ),
        ca(th.accent, if th.dark { 34 } else { 40 }),
        ca(th.accent, 4),
    )));
    for f in [1000.0, 2000.0, 5000.0, 10_000.0] {
        let xx = fx_of(f);
        p.line_segment(
            [pos2(xx, rect.top()), pos2(xx, rect.bottom())],
            Stroke::new(1.0_f32, ca(th.grid, 70)),
        );
        small(
            &p,
            pos2(xx + 3.0, rect.bottom() - 2.0),
            Align2::LEFT_BOTTOM,
            format!("{}k", f / 1000.0),
            c(th.text_dim),
        );
    }
    for d in [0.0, -12.0, -24.0] {
        p.line_segment(
            [pos2(rect.left(), y(d)), pos2(rect.right(), y(d))],
            Stroke::new(1.0_f32, ca(th.grid, if d == 0.0 { 130 } else { 60 })),
        );
        small(
            &p,
            pos2(rect.left() + 4.0, y(d) + 2.0),
            Align2::LEFT_TOP,
            format!("{d:.0}"),
            c(th.text_dim),
        );
    }
    let curve = |amt: f64| -> Vec<Pos2> {
        (0..=160)
            .map(|k| {
                let f = flo * (fhi / flo).powf(k as f64 / 160.0);
                pos2(fx_of(f), y(-amt * split_share(f, fc)))
            })
            .collect()
    };
    p.extend(Shape::dashed_line(
        &curve(red),
        Stroke::new(1.2_f32, ca(th.accent, 170)),
        5.0,
        4.0,
    ));
    glow_line(&p, th, curve(gr.min(red)), 2.2, c(th.text));
    // The split's handle.
    let hot = resp.hovered() || resp.dragged();
    let hc = if hot { c(th.text) } else { c(th.accent) };
    p.line_segment(
        [pos2(xs, rect.top()), pos2(xs, rect.bottom())],
        Stroke::new(1.0_f32, hc),
    );
    let knob = pos2(xs, y(0.0));
    p.circle_filled(knob, if hot { 6.5 } else { 5.5 }, hc);
    p.circle_stroke(knob, 5.5, Stroke::new(1.0_f32, screen_fill(th)));
    p.text(
        pos2(xs + 8.0, rect.top() + 5.0),
        Align2::LEFT_TOP,
        widgets::fmt_unit(fc, "Hz"),
        FontId::monospace(10.0),
        c(th.text),
    );
    p.text(
        pos2(rect.right() - 6.0, y(-red) + 3.0),
        Align2::RIGHT_TOP,
        tr("limit"),
        FontId::proportional(9.5),
        ca(th.accent, 220),
    );
    resp.on_hover_text(tr("Drag to set the frequency; double-click resets it"));
}

pub fn deesser(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = tinted(&env.th, &LILAC);
    let (thr, red) = (fx.get("threshold"), fx.get("reduction"));
    let input = input_db(env);
    let target = input.map_or(0.0, |i| (i - thr).clamp(0.0, red));
    let gr = parts::est_gr(ui, env.key.with("gr"), target, 2.0, 60.0);
    with_theme(ui, &th, |ui| {
        plate(
            ui,
            &th,
            &LILAC,
            W,
            0.0,
            |ui| {
                heading(
                    ui,
                    &th,
                    W,
                    tr("De-Esser"),
                    tr("softens the s sounds"),
                    &format!("{} dB", db1(-gr)),
                    false,
                );
                sibilance_view(ui, &th, fx, gr, vec2(W, 140.0));
                ui.add_space(GAP_S);
                threshold_strip(ui, &th, fx, "threshold", input, -60.0, W, tr("Level"));
                ui.add_space(GAP_S);
                layout::cells(ui, W, 3, |ui, i| match i {
                    0 => fx.knob(ui, "freq", 84.0, "", &[2000.0, 4000.0, 8000.0, 12_000.0]),
                    1 => fx.knob(ui, "threshold", 84.0, "", &[-60.0, -40.0, -20.0, 0.0]),
                    _ => fx.knob(ui, "reduction", 84.0, "", &[0.0, 6.0, 12.0, 18.0, 24.0]),
                });
            },
            |p, r| {
                // Fine rays from the plate's top corners.
                for (k, a) in [(0.0f32, 30u8), (1.0, 30)] {
                    let corner = if k == 0.0 {
                        r.left_top()
                    } else {
                        r.right_top()
                    };
                    let dir = if k == 0.0 { 1.0 } else { -1.0 };
                    for n in 0..4 {
                        let d = 10.0 + n as f32 * 7.0;
                        p.line_segment(
                            [corner + vec2(dir * d, 2.0), corner + vec2(dir * 2.0, d)],
                            Stroke::new(1.0_f32, ca(th.accent, a)),
                        );
                    }
                }
            },
        );
    });
}

// ------------------------------------------------------------ Breath Gate

/// The gate's envelope to scale: shut at the depth, opening over the
/// attack, open while the voice lasts, held, then closing over the
/// release. Times are spread on a log scale so short ones still show.
fn envelope(ui: &mut egui::Ui, th: &Theme, fx: &Fx, open_now: bool, size: egui::Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect.expand(1.0));
    screen(&p, th, rect);
    let inner = Rect::from_min_max(rect.min + vec2(10.0, 16.0), rect.max - vec2(10.0, 30.0));
    // Scope graticule.
    for k in 1..10 {
        let xx = inner.left() + inner.width() * k as f32 / 10.0;
        p.line_segment(
            [pos2(xx, rect.top()), pos2(xx, rect.bottom())],
            Stroke::new(1.0_f32, ca(th.grid, 45)),
        );
    }
    for k in 1..4 {
        let yy = inner.top() + inner.height() * k as f32 / 4.0;
        p.line_segment(
            [pos2(rect.left(), yy), pos2(rect.right(), yy)],
            Stroke::new(1.0_f32, ca(th.grid, 45)),
        );
    }
    let (a, h, r, depth) = (
        fx.get("attack"),
        fx.get("hold"),
        fx.get("release"),
        fx.get("range"),
    );
    let span = |ms: f64, most: f64| (ms.max(0.0) + 1.0).ln() / (most + 1.0).ln();
    // Widths: lead, attack, voice, hold, release, tail (in shares).
    let wa = 0.04 + 0.16 * span(a, 100.0);
    let wh = 0.02 + 0.16 * span(h, 1000.0);
    let wr = 0.04 + 0.22 * span(r, 2000.0);
    let fixed = 1.0 - wa - wh - wr;
    let (lead, voice) = (fixed * 0.25, fixed * 0.45);
    let xs = {
        let mut v = vec![0.0f64];
        for w in [lead, wa, voice, wh, wr] {
            let last = *v.last().unwrap();
            v.push(last + w);
        }
        v.push(1.0);
        v
    };
    let x = |u: f64| inner.left() + inner.width() * u as f32;
    let top = inner.top();
    let bot = inner.top() + inner.height() * (-depth / 100.0).clamp(0.0, 1.0) as f32;
    let pts = vec![
        pos2(x(0.0), bot),
        pos2(x(xs[1]), bot),
        pos2(x(xs[2]), top),
        pos2(x(xs[3]), top),
        pos2(x(xs[4]), top),
        pos2(x(xs[5]), bot),
        pos2(x(1.0), bot),
    ];
    let mut fill = pts.clone();
    fill.push(pos2(x(1.0), inner.bottom()));
    fill.push(pos2(x(0.0), inner.bottom()));
    // The area under the envelope, as a strip of quads (it is not convex).
    let mut m = egui::Mesh::default();
    for w in pts.windows(2) {
        let i = m.vertices.len() as u32;
        let fc = ca(th.accent, if th.dark { 40 } else { 50 });
        m.colored_vertex(w[0], fc);
        m.colored_vertex(w[1], fc);
        m.colored_vertex(pos2(w[1].x, inner.bottom()), ca(th.accent, 6));
        m.colored_vertex(pos2(w[0].x, inner.bottom()), ca(th.accent, 6));
        m.add_triangle(i, i + 1, i + 2);
        m.add_triangle(i, i + 2, i + 3);
    }
    p.add(Shape::mesh(m));
    glow_line(&p, th, pts, 2.0, c(th.accent));
    // Segment names under, the hold and voice spans marked.
    let names = [
        (xs[1], xs[2], "A", a),
        (xs[3], xs[4], "H", h),
        (xs[4], xs[5], "R", r),
    ];
    for (k, (u0, u1, n, ms)) in names.into_iter().enumerate() {
        let cx = x((u0 + u1) / 2.0);
        // The hold's name a row lower, clear of its neighbours.
        let base = rect.bottom() - if k == 1 { 3.0 } else { 16.0 };
        p.line_segment(
            [
                pos2(x(u0), inner.bottom() + 3.0),
                pos2(x(u1), inner.bottom() + 3.0),
            ],
            Stroke::new(1.0_f32, ca(th.text_dim, 160)),
        );
        p.line_segment(
            [pos2(cx, inner.bottom() + 3.0), pos2(cx, base - 10.0)],
            Stroke::new(1.0_f32, ca(th.text_dim, 90)),
        );
        p.text(
            pos2(cx, base),
            Align2::CENTER_BOTTOM,
            format!("{n} {}", widgets::fmt_unit(ms, "ms")),
            FontId::monospace(9.0),
            c(th.text_dim),
        );
    }
    p.text(
        pos2(x((xs[2] + xs[3]) / 2.0), top - 3.0),
        Align2::CENTER_BOTTOM,
        tr("voice"),
        FontId::proportional(9.5),
        c(th.text_dim),
    );
    p.text(
        pos2(x(0.0) + 2.0, bot - 3.0),
        Align2::LEFT_BOTTOM,
        format!("{depth:.0} dB"),
        FontId::monospace(9.5),
        c(th.text),
    );
    p.text(
        pos2(x(0.0) + 2.0, top + 2.0),
        Align2::LEFT_TOP,
        "0 dB",
        FontId::monospace(9.5),
        c(th.text_dim),
    );
    // The lamp: open or shut.
    let lamp = pos2(rect.right() - 54.0, rect.top() + 12.0);
    let (col, word) = if open_now {
        (c(th.accent), tr("OPEN"))
    } else {
        (lerp(th.meter_high, th.background, 0.2), tr("SHUT"))
    };
    p.circle_filled(lamp, 7.0, col.gamma_multiply(0.3));
    p.circle_filled(lamp, 4.0, col);
    p.text(
        lamp + vec2(9.0, 0.0),
        Align2::LEFT_CENTER,
        word,
        FontId::monospace(10.0),
        col,
    );
}

pub fn breath_gate(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = tinted(&env.th, &PHOSPHOR);
    let (thr, depth) = (fx.get("threshold"), fx.get("range"));
    let input = input_db(env);
    let target = input.map_or(0.0, |i| if i < thr { -depth } else { 0.0 });
    let gr = parts::est_gr(
        ui,
        env.key.with("gr"),
        target,
        fx.get("attack"),
        fx.get("release"),
    );
    let open_now = input.is_some_and(|_| gr < -depth / 2.0);
    with_theme(ui, &th, |ui| {
        plate(
            ui,
            &th,
            &PHOSPHOR,
            W,
            0.0,
            |ui| {
                heading(
                    ui,
                    &th,
                    W,
                    tr("Breath Gate"),
                    tr("quiets the breaths between phrases"),
                    "",
                    true,
                );
                layout::hero(ui, W, SIDE, |ui, i| match i {
                    0 => fx.knob(
                        ui,
                        "threshold",
                        HERO,
                        "",
                        &[-80.0, -60.0, -40.0, -20.0, 0.0],
                    ),
                    1 => envelope(ui, &th, fx, open_now, vec2(W - 2.0 * SIDE, 164.0)),
                    _ => fx.knob(ui, "range", HERO, "", &[-100.0, -60.0, -30.0, 0.0]),
                });
                ui.add_space(GAP_S);
                threshold_strip(ui, &th, fx, "threshold", input, -80.0, W, tr("Level"));
                ui.add_space(GAP_S);
                rail(ui, &th, W, |ui| {
                    dial_row(ui, fx, W, &["attack", "hold", "release"], KNOB)
                });
            },
            |p, r| {
                // Scan lines across the plate's heading.
                let band = Rect::from_min_max(
                    r.min + vec2(2.0, 2.0),
                    pos2(r.right() - 2.0, r.top() + 34.0),
                );
                let mut yy = band.top();
                while yy < band.bottom() {
                    p.line_segment(
                        [pos2(band.left(), yy), pos2(band.right(), yy)],
                        Stroke::new(1.0_f32, ca(th.accent, if th.dark { 7 } else { 10 })),
                    );
                    yy += 3.0;
                }
            },
        );
    });
}

// ------------------------------------------------------------ Speech Leveler

/// The gain the Speech Leveler works toward for a voice at `i` dB: up or
/// down to the voice level within its limits, none in the pauses.
pub(super) fn leveler_gain(i: f64, target: f64, boost: f64, cut: f64, floor: f64) -> f64 {
    if i < floor {
        0.0
    } else {
        (target - i).clamp(-cut, boost)
    }
}

/// The rider chart: the input scale on top, the output scale under it,
/// a line from each input level to where it comes out; the pauses (left
/// alone) greyed, the voice level marked, the input now lit.
fn rider(ui: &mut egui::Ui, th: &Theme, fx: &Fx, input: Option<f64>, size: egui::Vec2) {
    let (target, boost, cut, floor) = (
        fx.get("target"),
        fx.get("max_gain"),
        fx.get("max_cut"),
        fx.get("floor"),
    );
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect.expand(1.0));
    screen(&p, th, rect);
    let (lo, hi) = (-80.0f64, 0.0f64);
    let inner = rect.shrink2(vec2(30.0, 0.0));
    let x = |db: f64| inner.left() + inner.width() * ((db - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
    let (yi, yo) = (rect.top() + 26.0, rect.bottom() - 26.0);
    // The pause zone on the input scale.
    p.rect_filled(
        Rect::from_min_max(pos2(x(lo), rect.top() + 1.0), pos2(x(floor), yi)),
        Rounding::ZERO,
        ca(th.text_dim, 30),
    );
    let gain = |i: f64| leveler_gain(i, target, boost, cut, floor);
    let mut i = lo;
    while i <= hi + 1e-9 {
        let g = gain(i);
        let o = i + g;
        let col = if i < floor {
            ca(th.text_dim, 90)
        } else if g > 0.05 {
            ca(th.accent, 170)
        } else if g < -0.05 {
            lerp(th.accent, th.text, 0.65).gamma_multiply(0.67)
        } else {
            ca(th.text, 150)
        };
        p.line_segment([pos2(x(i), yi), pos2(x(o), yo)], Stroke::new(1.0_f32, col));
        i += 2.5;
    }
    for (y, name, down) in [(yi, tr("IN"), false), (yo, tr("OUT"), true)] {
        p.line_segment(
            [pos2(inner.left(), y), pos2(inner.right(), y)],
            Stroke::new(1.5_f32, c(th.text_dim)),
        );
        small(
            &p,
            pos2(rect.left() + 5.0, y),
            Align2::LEFT_CENTER,
            name,
            c(th.text),
        );
        for m in [-80.0, -60.0, -40.0, -20.0, 0.0] {
            let xx = x(m);
            let (a, b) = if down { (y, y + 4.0) } else { (y - 4.0, y) };
            p.line_segment(
                [pos2(xx, a), pos2(xx, b)],
                Stroke::new(1.0_f32, c(th.text_dim)),
            );
            let at = if down {
                pos2(xx, y + 5.0)
            } else {
                pos2(xx, y - 5.0)
            };
            let al = if down {
                Align2::CENTER_TOP
            } else {
                Align2::CENTER_BOTTOM
            };
            small(&p, at, al, m, c(th.text_dim));
        }
    }
    // The pauses' name on a chip over their lines.
    if floor > lo + 8.0 {
        let at = pos2((x(lo) + x(floor)) / 2.0, (yi + yo) / 2.0);
        let g = p.layout_no_wrap(
            tr("pauses").to_string(),
            FontId::proportional(9.5),
            c(th.text_dim),
        );
        let r = Rect::from_center_size(at, g.size() + vec2(8.0, 4.0));
        p.rect_filled(r, Rounding::same(3.0), screen_fill(th));
        p.galley(r.min + vec2(4.0, 2.0), g, c(th.text_dim));
    }
    // The voice level on the output scale.
    let xt = x(target);
    p.add(Shape::convex_polygon(
        vec![
            pos2(xt, yo - 6.0),
            pos2(xt - 5.0, yo - 14.0),
            pos2(xt + 5.0, yo - 14.0),
        ],
        c(th.accent),
        Stroke::NONE,
    ));
    small(
        &p,
        pos2(xt + 7.0, yo - 11.0),
        Align2::LEFT_CENTER,
        tr("voice"),
        c(th.accent),
    );
    if let Some(i) = input.filter(|i| *i > lo) {
        let o = i + gain(i);
        let pts = [pos2(x(i), yi), pos2(x(o), yo)];
        p.line_segment(pts, Stroke::new(2.5_f32, c(th.text)));
        p.circle_filled(pts[0], 3.5, c(th.text));
        p.circle_filled(pts[1], 3.5, c(th.text));
    }
}

/// A centre-zero gain meter, `h` tall: lit up from the middle for boost,
/// down for cut, ±30 dB.
fn gain_meter(ui: &mut egui::Ui, th: &Theme, g: f64, h: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(40.0, h), Sense::hover());
    let bar = Rect::from_min_size(rect.min + vec2(0.0, 12.0), vec2(14.0, h - 14.0));
    let p = ui.painter();
    small(
        p,
        pos2(bar.center().x, rect.top()),
        Align2::CENTER_TOP,
        tr("GAIN"),
        c(th.text_dim),
    );
    p.rect_filled(bar, Rounding::same(2.0), screen_fill(th));
    let y = |db: f64| bar.center().y - bar.height() / 2.0 * (db / 30.0).clamp(-1.0, 1.0) as f32;
    if g.abs() > 0.05 {
        let col = if g > 0.0 {
            c(th.accent)
        } else {
            lerp(th.accent, th.text, 0.65)
        };
        let (a, b) = (y(0.0), y(g));
        p.rect_filled(
            Rect::from_min_max(
                pos2(bar.left() + 2.0, a.min(b)),
                pos2(bar.right() - 2.0, a.max(b)),
            ),
            Rounding::same(1.0),
            col,
        );
    }
    for m in [30.0, 20.0, 10.0, 0.0, -10.0, -20.0, -30.0] {
        let yy = y(m);
        p.line_segment(
            [pos2(bar.right(), yy), pos2(bar.right() + 3.0, yy)],
            Stroke::new(1.0_f32, ca(th.text_dim, 160)),
        );
        let t = if m > 0.0 {
            format!("+{m}")
        } else {
            format!("{m}")
        };
        small(
            p,
            pos2(bar.right() + 5.0, yy),
            Align2::LEFT_CENTER,
            t,
            c(th.text_dim),
        );
    }
    p.line_segment(
        [
            pos2(bar.left() - 2.0, y(0.0)),
            pos2(bar.right() + 2.0, y(0.0)),
        ],
        Stroke::new(1.5_f32, c(th.text)),
    );
    p.rect_stroke(
        bar,
        Rounding::same(2.0),
        Stroke::new(1.0_f32, ca(th.border, 220)),
    );
}

pub fn speech_leveler(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = tinted(&env.th, &WALNUT);
    let (target, boost, cut, floor) = (
        fx.get("target"),
        fx.get("max_gain"),
        fx.get("max_cut"),
        fx.get("floor"),
    );
    let speed = fx.get("speed");
    let input = input_db(env);
    let want = input.map_or(0.0, |i| -leveler_gain(i, target, boost, cut, floor));
    let gr = parts::est_gr(ui, env.key.with("gr"), want, speed * 0.5, speed);
    with_theme(ui, &th, |ui| {
        plate(
            ui,
            &th,
            &WALNUT,
            W,
            0.0,
            |ui| {
                let g = -gr;
                let chip = format!("{} dB", db1(g));
                heading(
                    ui,
                    &th,
                    W,
                    tr("Speech Leveler"),
                    tr("rides the voice to one level"),
                    &chip,
                    false,
                );
                layout::row(ui, W, &[SIDE, W - SIDE - 52.0, 52.0], |ui, i| match i {
                    0 => fx.knob(ui, "target", HERO, "", &[-40.0, -30.0, -20.0, -10.0]),
                    1 => rider(ui, &th, fx, input, vec2(W - SIDE - 60.0, 150.0)),
                    _ => gain_meter(ui, &th, g, 150.0),
                });
                ui.add_space(GAP);
                rail(ui, &th, W, |ui| {
                    dial_row(ui, fx, W, &["max_gain", "max_cut", "speed", "floor"], KNOB);
                });
            },
            |p, r| {
                // Wood grain along the plate's top edge.
                for k in 0..5 {
                    let yy = r.top() + 3.0 + k as f32 * 2.0;
                    let pts: Vec<Pos2> = (0..=40)
                        .map(|s| {
                            let xx = r.left() + 3.0 + (r.width() - 6.0) * s as f32 / 40.0;
                            pos2(xx, yy + ((s as f32 * 0.7 + k as f32 * 1.9).sin()) * 0.8)
                        })
                        .collect();
                    p.add(Shape::line(
                        pts,
                        Stroke::new(1.0_f32, ca(WALNUT.trim, if th.dark { 70 } else { 40 })),
                    ));
                }
            },
        );
    });
}

// ------------------------------------------------------------ Gain

const GAIN_W: f32 = 380.0;

/// A key of a fixed size with a label, lit when `on`.
fn step_key(
    ui: &mut egui::Ui,
    th: &Theme,
    label: &str,
    size: egui::Vec2,
    on: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    let (top, bottom) = if on {
        (
            lerp(th.accent, th.panel_raised, 0.15),
            lerp(th.accent, th.background, 0.35),
        )
    } else {
        (
            lerp(th.panel_raised, th.text, if hot { 0.18 } else { 0.10 }),
            lerp(th.panel_raised, th.background, 0.6),
        )
    };
    let rad = if th.bevel.is_some() { 0.0 } else { 3.0 };
    p.rect_filled(
        rect.translate(vec2(0.0, 1.0)),
        rad,
        Color32::from_black_alpha(60),
    );
    p.add(Shape::mesh(parts::blend(rect.shrink(0.5), top, bottom)));
    p.rect_stroke(rect, rad, Stroke::new(1.0_f32, ca(th.border, 230)));
    let ink = if on {
        if th.dark {
            c(th.background)
        } else {
            c(th.panel_raised)
        }
    } else {
        c(th.text)
    };
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.0),
        ink,
    );
    resp
}

/// The fader's scale: a dB mark's height on the fader's travel.
fn fader_y(travel: Rect, db: f64, lo: f64, hi: f64) -> f32 {
    travel.bottom() - travel.height() * ((db - lo) / (hi - lo)).clamp(0.0, 1.0) as f32
}

pub fn gain(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = tinted(&env.th, &ALLOY);
    let Some(k) = fx.k("gain") else { return };
    let ctl = fx.ctls[k].clone();
    let fh = 230.0;
    with_theme(ui, &th, |ui| {
        plate(
            ui,
            &th,
            &ALLOY,
            GAIN_W,
            0.0,
            |ui| {
                heading(ui, &th, GAIN_W, tr("Gain"), "", "", true);
                layout::row(ui, GAIN_W, &[40.0, 90.0, 190.0, 40.0], |ui, i| match i {
                    0 => parts::level_bar(ui, env, false, fh - 20.0),
                    1 => {
                        // The fader with its scale on the left.
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let (sr, _) = ui.allocate_exact_size(vec2(30.0, fh), Sense::hover());
                            let mut v = fx.get("gain");
                            let r = parts::vfader(
                                ui,
                                &th,
                                &mut v,
                                ctl.min,
                                ctl.max,
                                ctl.default,
                                vec2(34.0, fh),
                                c(th.accent),
                            );
                            if r.changed() {
                                fx.set_live("gain", v);
                            }
                            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                fx.released = true;
                            }
                            let travel = r.rect.shrink2(vec2(0.0, 5.0));
                            let p = ui.painter();
                            for m in [24.0, 12.0, 6.0, 0.0, -6.0, -12.0, -24.0, -36.0, -48.0] {
                                let yy = fader_y(travel, m, ctl.min, ctl.max);
                                let col = if m == 0.0 { c(th.text) } else { c(th.text_dim) };
                                p.line_segment(
                                    [pos2(sr.right() - 6.0, yy), pos2(sr.right(), yy)],
                                    Stroke::new(1.0_f32, col),
                                );
                                let t = if m > 0.0 {
                                    format!("+{m}")
                                } else {
                                    format!("{m}")
                                };
                                small(p, pos2(sr.right() - 8.0, yy), Align2::RIGHT_CENTER, t, col);
                            }
                        });
                    }
                    2 => {
                        ui.vertical_centered(|ui| {
                            ui.spacing_mut().item_spacing.y = GAP_S;
                            let v = fx.get("gain");
                            let big = if v > 0.05 {
                                format!("+{v:.1}")
                            } else {
                                format!("{v:.1}")
                            };
                            ui.label(
                                egui::RichText::new(big)
                                    .monospace()
                                    .size(40.0)
                                    .color(c(th.text)),
                            );
                            let mut val = v;
                            let r = widgets::value_box(
                                ui,
                                fx.uid.with("gain-box"),
                                &mut val,
                                ctl.min,
                                ctl.max,
                                false,
                                86.0,
                                &|v| widgets::fmt_unit(v, "dB"),
                            );
                            if r.changed() {
                                fx.set("gain", val);
                            }
                            ui.label(
                                egui::RichText::new(tr(&ctl.name))
                                    .size(11.0)
                                    .color(c(th.text_dim)),
                            );
                            ui.add_space(GAP_S);
                            for row in [[-12.0, -6.0, -3.0], [3.0, 6.0, 12.0]] {
                                ui.allocate_ui_with_layout(
                                    vec2(3.0 * 42.0 + 8.0, 22.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        for step in row {
                                            let t = if step > 0.0 {
                                                format!("+{step:.0}")
                                            } else {
                                                format!("{step:.0}")
                                            };
                                            if step_key(ui, &th, &t, vec2(42.0, 22.0), false)
                                                .on_hover_text(tr("Add this many dB"))
                                                .clicked()
                                            {
                                                fx.set("gain", fx.get("gain") + step);
                                            }
                                        }
                                    },
                                );
                            }
                            if step_key(
                                ui,
                                &th,
                                tr("Unity"),
                                vec2(3.0 * 42.0 + 8.0, 22.0),
                                v.abs() < 0.05,
                            )
                            .on_hover_text(tr("Back to 0 dB"))
                            .clicked()
                            {
                                fx.set("gain", 0.0);
                            }
                        });
                    }
                    _ => parts::level_bar(ui, env, true, fh - 20.0),
                });
            },
            |p, r| {
                // Brushed lines across the plate.
                let inner = r.shrink(3.0);
                let mut yy = inner.top();
                let mut k = 0u32;
                while yy < inner.bottom() {
                    let a = 4 + (k * 7 % 5) as u8;
                    p.line_segment(
                        [pos2(inner.left(), yy), pos2(inner.right(), yy)],
                        Stroke::new(
                            1.0_f32,
                            if th.dark {
                                Color32::from_white_alpha(a)
                            } else {
                                Color32::from_black_alpha(a)
                            },
                        ),
                    );
                    yy += 2.0;
                    k += 1;
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::{leveler_gain, split_share};

    #[test]
    fn the_leveler_lifts_quiet_speech_cuts_loud_and_leaves_pauses() {
        // Voice level -20, at most +10 / -6, pauses below -50.
        assert_eq!(leveler_gain(-35.0, -20.0, 10.0, 6.0, -50.0), 10.0);
        assert_eq!(leveler_gain(-24.0, -20.0, 10.0, 6.0, -50.0), 4.0);
        assert_eq!(leveler_gain(-5.0, -20.0, 10.0, 6.0, -50.0), -6.0);
        assert_eq!(leveler_gain(-60.0, -20.0, 10.0, 6.0, -50.0), 0.0);
    }

    #[test]
    fn the_split_takes_the_highs() {
        assert!(split_share(500.0, 6000.0) < 0.001);
        assert!((split_share(6000.0, 6000.0) - 0.5).abs() < 1e-9);
        assert!(split_share(16_000.0, 6000.0) > 0.97);
    }
}
