// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The restoration tools' faces, each with a picture of what it acts on,
//! drawn from the effect's own rules so the picture follows the dials:
//!
//! * **Noise Reducer**: its gain law (how far a sound sits above the
//!   learned noise floor against how far it is turned down), with the
//!   cleanup dials and the listening window in their own frames.
//! * **Hiss Reducer**: a spectrum of a voice over hiss, before and after;
//!   the split frequency is a line to drag.
//! * **Room Reducer**: a word and its room tail in time, the tail as heard
//!   after the cut, between its two big dials.
//! * **Click Repair**: an oscilloscope trace with clicks of several sizes
//!   and lengths, the ones the dials would catch ringed and redrawn.
//! * **Clip Repair**: a too-hot waveform flattened at the clip threshold,
//!   the peaks it would rebuild and where they land at the output level.
//!
//! Every picture is a few dozen lines and shapes, drawn each frame.

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Rounding, Sense, Shape, Stroke};

use super::layout::{self, GAP, GAP_S, HERO, KNOB, SIDE};
use super::parts;
use super::{Env, Fx};
use crate::i18n::tr;
use crate::theme::{c, ca, Theme};

/// The faces' width (as the other units).
const W: f32 = 2.0 * SIDE + 256.0;
/// A level bar's column.
const BAR: f32 = 40.0;

// ------------------------------------------------------------ helpers

/// A recessed display `size` big; its rect, a painter clipped to it and
/// its response (clicks and drags only when `drag`).
fn screen(ui: &mut egui::Ui, th: &Theme, size: egui::Vec2, drag: bool) -> (Rect, egui::Painter, egui::Response) {
    let sense = if drag {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    crate::graph::backdrop(ui.painter(), rect, th);
    let p = ui.painter_at(rect.shrink(1.0));
    (rect, p, resp)
}

/// A colour's relative luminance (WCAG).
fn luma(rgb: [u8; 3]) -> f32 {
    let ch = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(rgb[0]) + 0.7152 * ch(rgb[1]) + 0.0722 * ch(rgb[2])
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let (x, y) = (luma(a), luma(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `rgb` moved toward white or black (whichever `bg` is not) until it
/// stands out from `bg` by `min`, its hue kept.
fn readable(rgb: [u8; 3], bg: [u8; 3], min: f32) -> [u8; 3] {
    let to = if luma(bg) < 0.25 { 255.0 } else { 0.0 };
    let mut out = rgb;
    let mut t = 0.0;
    while contrast(out, bg) < min && t < 1.0 {
        t += 0.1;
        out = rgb.map(|v| (f32::from(v) + (to - f32::from(v)) * t).round() as u8);
    }
    out
}

/// The theme as the displays use it: every colour drawn on the display's
/// background made to stand out from it (a theme whose panels are light
/// can still have a black display).
fn on_screen(th: &Theme) -> Theme {
    let bg = th.wave_background;
    let mut t = th.clone();
    t.text = readable(th.text, bg, 7.0);
    t.text_dim = readable(th.text_dim, bg, 4.5);
    for col in [
        &mut t.accent,
        &mut t.accent_alt,
        &mut t.marker,
        &mut t.playhead,
        &mut t.meter_low,
        &mut t.meter_high,
    ] {
        *col = readable(*col, bg, 3.0);
    }
    t
}

fn text(p: &egui::Painter, at: Pos2, align: Align2, s: &str, size: f32, col: Color32) -> Rect {
    p.text(at, align, s, FontId::proportional(size), col)
}

/// Small capitals with letter spacing, as the faceplate headings.
fn caps(p: &egui::Painter, at: Pos2, align: Align2, s: &str, col: Color32) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &s.to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(9.0),
            color: col,
            extra_letter_spacing: 1.2,
            ..Default::default()
        },
    );
    let g = p.layout_job(job);
    let r = align.anchor_size(at, g.size());
    p.galley(r.min, g, col);
}

/// The band between two lines of points (same x's) filled with `col`.
fn band(p: &egui::Painter, top: &[Pos2], bottom: &[Pos2], col: Color32) {
    let n = top.len().min(bottom.len());
    if n < 2 {
        return;
    }
    let mut m = egui::Mesh::default();
    for i in 0..n {
        m.colored_vertex(top[i], col);
        m.colored_vertex(bottom[i], col);
    }
    for i in 0..n as u32 - 1 {
        let k = 2 * i;
        m.add_triangle(k, k + 1, k + 2);
        m.add_triangle(k + 1, k + 3, k + 2);
    }
    p.add(Shape::mesh(m));
}

/// The band under `top` down to `y`, fading from `col` at the line to
/// clear at `y`.
fn glow_under(p: &egui::Painter, top: &[Pos2], y: f32, col: Color32) {
    if top.len() < 2 {
        return;
    }
    let mut m = egui::Mesh::default();
    for q in top {
        m.colored_vertex(*q, col);
        m.colored_vertex(pos2(q.x, y), Color32::TRANSPARENT);
    }
    for i in 0..top.len() as u32 - 1 {
        let k = 2 * i;
        m.add_triangle(k, k + 1, k + 2);
        m.add_triangle(k + 1, k + 3, k + 2);
    }
    p.add(Shape::mesh(m));
}

fn dashed(p: &egui::Painter, a: Pos2, b: Pos2, col: Color32) {
    p.extend(Shape::dashed_line(&[a, b], Stroke::new(1.0_f32, col), 4.0, 3.0));
}

/// A number in a small lit window: the caption above, the value under.
fn readout(ui: &mut egui::Ui, th: &Theme, w: f32, caption: &str, value: &str, col: [u8; 3]) {
    let th = &on_screen(th);
    let col = c(readable(col, th.wave_background, 3.0));
    let (rect, _) = ui.allocate_exact_size(vec2(w, 46.0), Sense::hover());
    let square = th.bevel.is_some();
    let p = ui.painter();
    p.rect_filled(
        rect,
        Rounding::same(if square { 0.0 } else { 4.0 }),
        c(th.wave_background),
    );
    p.rect_stroke(
        rect,
        Rounding::same(if square { 0.0 } else { 4.0 }),
        Stroke::new(1.0_f32, ca(th.border, 200)),
    );
    caps(p, rect.center_top() + vec2(0.0, 6.0), Align2::CENTER_TOP, caption, c(th.text_dim));
    p.text(
        rect.center_bottom() - vec2(0.0, 6.0),
        Align2::CENTER_BOTTOM,
        value,
        FontId::monospace(16.0),
        col,
    );
}

fn lin(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

fn db(lin: f64) -> f64 {
    20.0 * lin.max(1e-9).log10()
}

/// The input level for a live picture: dBFS while sound plays, else None.
fn live_in(env: &Env) -> Option<f64> {
    env.levels
        .filter(|_| env.playing)
        .map(|(i, _)| Env::db(i))
        .filter(|d| *d > -89.0)
}

/// A steady 0..1 hash of `i`, for speckles.
fn hash01(i: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

// ------------------------------------------------------------ Noise Reducer

/// The Noise Reducer's gain at `above` dB over the noise floor, in dB: the
/// effect's own rule, 1 - strength x noise / power, never under the
/// reduction.
fn noise_gain_db(above: f64, strength: f64, reduction_db: f64) -> f64 {
    let g = (1.0 - strength * 10f64.powf(-above / 10.0)).max(lin(-reduction_db));
    db(g)
}

pub fn noise_reducer(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = env.th.clone();
    let (red, strength) = (fx.get("reduction"), fx.get("strength"));
    parts::faceplate(
        ui,
        &th,
        "Noise Reducer",
        "Learns the steady floor and sinks it",
        W,
        |ui| {
            layout::row(ui, W, &[BAR, W - 2.0 * BAR, BAR], |ui, i| match i {
                0 => parts::level_bar(ui, env, false, 150.0),
                2 => parts::level_bar(ui, env, true, 150.0),
                _ => noise_graph(ui, &th, red, strength, W - 2.0 * BAR - 8.0),
            });
            ui.add_space(GAP);
            let learn = fx.get("learn");
            layout::groups(ui, &th, W, &[("Cleanup", 1.0), ("Listening", 1.0)], |ui, g| {
                let gw = (W - GAP) / 2.0 - 2.0 * layout::PAD;
                if g == 0 {
                    layout::cells(ui, gw, 2, |ui, k| {
                        let key = ["reduction", "strength"][k];
                        if key == "strength" {
                            fx.knob_fmt(ui, key, 64.0, "", &[1.0, 2.0, 3.0, 4.0], &|v| format!("{v:.1}×"));
                        } else {
                            fx.knob(ui, key, 64.0, "", &[0.0, 10.0, 20.0, 30.0, 40.0]);
                        }
                    });
                } else {
                    layout::cells(ui, gw, 2, |ui, k| {
                        fx.knob(ui, ["learn", "smoothing"][k], KNOB, "", &[]);
                    });
                    ui.add_space(GAP_S);
                    layout::centred(ui, gw, |ui| learn_strip(ui, &th, env, learn, gw - 16.0));
                }
            });
        },
    );
}

/// The gain law: across, how far over the floor (0 to +30 dB); down, the
/// gain (0 to under the reduction). The noise zone is shaded, the cut
/// filled.
fn noise_graph(ui: &mut egui::Ui, th: &Theme, red: f64, strength: f64, w: f32) {
    let th = &on_screen(th);
    let (rect, p, _) = screen(ui, th, vec2(w, 176.0), false);
    let plot = Rect::from_min_max(rect.min + vec2(30.0, 18.0), rect.max - vec2(12.0, 32.0));
    let (x_hi, y_lo) = (30.0f64, -42.0f64);
    let x = |v: f64| plot.left() + plot.width() * (v / x_hi) as f32;
    let y = |v: f64| plot.top() + plot.height() * (v / y_lo).clamp(0.0, 1.0) as f32;
    let spec = &th.spectrum;
    let fog = spec.get(spec.len() / 3).copied().unwrap_or(th.accent_alt);
    // Where the noise lives: a fog fading out from the floor.
    let edge = x(8.0);
    let mut m = egui::Mesh::default();
    let (a, b) = (ca(fog, if th.dark { 70 } else { 55 }), Color32::TRANSPARENT);
    m.colored_vertex(pos2(plot.left(), plot.top()), a);
    m.colored_vertex(pos2(edge, plot.top()), b);
    m.colored_vertex(pos2(edge, plot.bottom()), b);
    m.colored_vertex(pos2(plot.left(), plot.bottom()), a);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(Shape::mesh(m));
    // Grid.
    let faint = Stroke::new(1.0_f32, ca(th.grid, 80));
    for v in [0.0, 10.0, 20.0, 30.0] {
        p.line_segment([pos2(x(v), plot.top()), pos2(x(v), plot.bottom())], faint);
        let s = if v == 0.0 {
            "0".to_string()
        } else {
            format!("+{v:.0}")
        };
        text(&p, pos2(x(v), plot.bottom() + 2.0), Align2::CENTER_TOP, &s, 9.0, c(th.text_dim));
    }
    for v in [0.0, -12.0, -24.0, -36.0] {
        p.line_segment([pos2(plot.left(), y(v)), pos2(plot.right(), y(v))], faint);
        text(&p, pos2(plot.left() - 4.0, y(v)), Align2::RIGHT_CENTER, &format!("{v:.0}"), 9.0, c(th.text_dim));
    }
    caps(&p, pos2(plot.left() + 4.0, plot.top() - 4.0), Align2::LEFT_BOTTOM, tr("Noise"), c(th.text_dim));
    caps(&p, pos2(plot.right() - 2.0, plot.top() - 4.0), Align2::RIGHT_BOTTOM, tr("Voice"), c(th.text_dim));
    caps(
        &p,
        pos2(plot.center().x, rect.bottom() - 3.0),
        Align2::CENTER_BOTTOM,
        tr("Above the noise floor"),
        c(th.text_dim),
    );
    // The law, the cut it makes filled between it and 0 dB.
    let pts: Vec<Pos2> = (0..=90)
        .map(|k| {
            let v = x_hi * k as f64 / 90.0;
            pos2(x(v), y(noise_gain_db(v, strength, red)))
        })
        .collect();
    let zero: Vec<Pos2> = pts.iter().map(|q| pos2(q.x, plot.top())).collect();
    band(&p, &zero, &pts, ca(th.accent, if th.dark { 60 } else { 45 }));
    // The reduction's floor.
    let fy = y(-red);
    dashed(&p, pos2(plot.left(), fy), pos2(plot.right(), fy), ca(th.accent, 170));
    p.add(Shape::line(pts, Stroke::new(2.0_f32, c(th.accent))));
    let tag = format!("−{red:.1} dB");
    let at = pos2(plot.right() - 4.0, (fy + 3.0).min(plot.bottom() - 12.0));
    text(&p, at, Align2::RIGHT_TOP, &tag, 10.0, c(th.accent));
}

/// The listening window: the last ten seconds, the learn time lit back
/// from now (the right end), a slow sweep while sound plays.
fn learn_strip(ui: &mut egui::Ui, th: &Theme, env: &Env, learn: f64, w: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
    let p = ui.painter();
    let bar = Rect::from_min_size(rect.min, vec2(w, 10.0));
    p.rect_filled(bar, Rounding::same(2.0), c(th.wave_background));
    let f = (learn / 10.0).clamp(0.0, 1.0) as f32;
    let lit = Rect::from_min_max(pos2(bar.right() - bar.width() * f, bar.top()), bar.max);
    p.add(Shape::mesh(parts::blend(lit, ca(th.accent_alt, 200), ca(th.accent_alt, 110))));
    if env.playing && env.levels.is_some() {
        let t = ui.input(|i| i.time) as f32;
        let sx = lit.left() + lit.width() * ((t / learn.max(0.5) as f32).fract());
        p.line_segment([pos2(sx, bar.top()), pos2(sx, bar.bottom())], Stroke::new(2.0_f32, c(th.text)));
    }
    for s in 0..=10 {
        let xs = bar.left() + bar.width() * s as f32 / 10.0;
        p.line_segment([pos2(xs, bar.bottom()), pos2(xs, bar.bottom() + 3.0)], Stroke::new(1.0_f32, ca(th.text_dim, 150)));
    }
    p.rect_stroke(bar, Rounding::same(2.0), Stroke::new(1.0_f32, ca(th.border, 200)));
    text(p, pos2(bar.left(), rect.bottom()), Align2::LEFT_BOTTOM, "−10 s", 9.0, c(th.text_dim));
    text(
        p,
        pos2(lit.left().max(bar.left() + 34.0), rect.bottom()),
        Align2::CENTER_BOTTOM,
        &format!("{learn:.1} s"),
        9.0,
        c(th.accent_alt),
    );
    text(p, pos2(bar.right(), rect.bottom()), Align2::RIGHT_BOTTOM, "0", 9.0, c(th.text_dim));
}

// ------------------------------------------------------------ Hiss Reducer

pub fn hiss_reducer(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = env.th.clone();
    parts::faceplate(
        ui,
        &th,
        "Hiss Reducer",
        "Quiets the air above the voice",
        W,
        |ui| {
            hiss_graph(ui, &th, fx, env, W);
            ui.add_space(GAP);
            layout::row(ui, W, &[BAR, 112.0, 112.0, 90.0, 90.0, BAR], |ui, i| match i {
                0 => parts::level_bar(ui, env, false, 92.0),
                1 => fx.knob(ui, "freq", 78.0, "", &[1000.0, 3000.0, 6000.0, 12_000.0]),
                2 => fx.knob(ui, "reduction", 78.0, "", &[0.0, 10.0, 20.0, 30.0, 40.0]),
                3 => fx.knob_fmt(ui, "strength", KNOB, "", &[], &|v| format!("{v:.1}×")),
                4 => fx.knob(ui, "learn", KNOB, "", &[]),
                _ => parts::level_bar(ui, env, true, 92.0),
            });
        },
    );
}

/// A voice over hiss, 50 Hz to 20 kHz: the sound before (dim), after
/// (lit), the hiss floor speckled; under the split nothing changes. Drag
/// the split line to move it; double-click puts it back.
fn hiss_graph(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx, env: &Env, w: f32) {
    let th = &on_screen(th);
    let (red, strength, above) = (fx.get("reduction"), fx.get("strength"), fx.get("freq"));
    let (rect, p, resp) = screen(ui, th, vec2(w, 176.0), true);
    let plot = crate::graph::Plot {
        rect: Rect::from_min_max(rect.min + vec2(6.0, 18.0), rect.max - vec2(34.0, 16.0)),
        f_lo: 50.0,
        f_hi: 20_000.0,
        linear: false,
        y_lo: -96.0,
        y_hi: -6.0,
    };
    crate::graph::grid(&p, &plot, th, &[-24.0, -48.0, -72.0], "");
    // Dragging the split.
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
        let hz = (plot.hz(pos.x) / 10.0).round() * 10.0;
        fx.set_live("freq", hz);
    }
    if resp.drag_stopped() {
        fx.released = true;
    }
    if resp.double_clicked() {
        let d = fx.ctl("freq").map_or(3000.0, |c| c.default);
        fx.set("freq", d);
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let above = if resp.dragged() { fx.get("freq") } else { above };
    let sx = plot.x(above);
    let col = c(th.accent_alt);
    // The voice follows the input while sound plays.
    let lift = live_in(env).map_or(0.0, |d| (d + 12.0).clamp(-30.0, 6.0));
    let voice = |f: f64| {
        let o = (f / 400.0).log2();
        // Harmonics of a 140 Hz voice: peaks that blur together up top.
        let h = (f / 140.0 * std::f64::consts::TAU).cos();
        let comb = 5.0 * h.max(0.0).powi(3) / (1.0 + f / 2500.0) - 3.0;
        (-24.0 - 2.1 * o * o + comb).max(-120.0) + lift
    };
    let hiss = |f: f64| -70.0 + 3.0 * (f / 1000.0).log2();
    let n = 360;
    let mut before = Vec::with_capacity(n + 1);
    let mut after = Vec::with_capacity(n + 1);
    let mut floor_b = Vec::with_capacity(n + 1);
    let mut floor_a = Vec::with_capacity(n + 1);
    for k in 0..=n {
        let f = plot.f_lo * (plot.f_hi / plot.f_lo).powf(k as f64 / n as f64);
        let (pv, pn) = (10f64.powf(voice(f) / 10.0), 10f64.powf(hiss(f) / 10.0));
        let tot = pv + pn;
        let g = if f < above {
            1.0
        } else {
            (1.0 - strength * pn / tot).max(lin(-red))
        };
        let xx = plot.x(f);
        before.push(pos2(xx, plot.y(10.0 * tot.log10())));
        after.push(pos2(xx, plot.y(10.0 * tot.log10() + db(g))));
        let gn = if f < above { 0.0 } else { (db(g)).max(-red) };
        floor_b.push(pos2(xx, plot.y(hiss(f))));
        floor_a.push(pos2(xx, plot.y(hiss(f) + gn)));
    }
    // The untouched side, lightly washed.
    p.rect_filled(
        Rect::from_min_max(plot.rect.min, pos2(sx, plot.rect.bottom())),
        0.0,
        ca(th.text_dim, if th.dark { 10 } else { 14 }),
    );
    // Hiss speckles over the top end: as many as the reduction leaves.
    let keep = (1.0 - (red / 40.0) as f32 * 0.85).clamp(0.1, 1.0);
    for i in 0..420u32 {
        let fx01 = hash01(i);
        let xx = plot.rect.left() + plot.rect.width() * fx01;
        let f = plot.hz(xx);
        let on = f >= above;
        let cut = if on { -red * 0.8 } else { 0.0 };
        let yy = plot.y(hiss(f) + cut + 5.0 - 20.0 * f64::from(hash01(i + 7919)).powf(0.7));
        if on && hash01(i + 31) > keep {
            continue;
        }
        let a = if on { 150 } else { 70 };
        p.circle_filled(pos2(xx, yy), 0.9, ca(th.accent_alt, a));
    }
    // The hiss floor, before and after.
    band(&p, &floor_b, &floor_a, ca(th.accent_alt, 40));
    p.add(Shape::line(floor_b, Stroke::new(1.0_f32, ca(th.accent_alt, 110))));
    p.add(Shape::line(before, Stroke::new(1.0_f32, ca(th.text_dim, 170))));
    glow_under(&p, &after, plot.rect.bottom(), ca(th.accent_alt, if th.dark { 70 } else { 50 }));
    p.add(Shape::line(after, Stroke::new(2.0_f32, col)));
    // The split, with its handle.
    p.line_segment([pos2(sx, plot.rect.top()), pos2(sx, plot.rect.bottom())], Stroke::new(1.5_f32, col));
    let knob = Rect::from_center_size(pos2(sx, plot.rect.top() + 4.0), vec2(10.0, 10.0));
    p.rect_filled(knob, Rounding::same(2.0), col);
    let hz = if above >= 1000.0 {
        format!("{:.1} kHz", above / 1000.0)
    } else {
        format!("{above:.0} Hz")
    };
    let right = sx < plot.rect.right() - 70.0;
    text(
        &p,
        pos2(if right { sx + 8.0 } else { sx - 8.0 }, plot.rect.top() + 2.0),
        if right { Align2::LEFT_TOP } else { Align2::RIGHT_TOP },
        &hz,
        10.0,
        col,
    );
    caps(&p, pos2(plot.rect.left() + 4.0, rect.top() + 4.0), Align2::LEFT_TOP, tr("Untouched"), c(th.text_dim));
    caps(&p, pos2(plot.rect.right() - 2.0, rect.top() + 4.0), Align2::RIGHT_TOP, tr("Hiss"), col);
}

// ------------------------------------------------------------ Room Reducer

/// How far the Room Reducer turns down a pure room tail (dB, positive):
/// the effect takes `amount` of the tail it predicts, never past the limit.
fn room_cut(amount_pc: f64, limit_db: f64) -> f64 {
    (-db((1.0 - amount_pc / 100.0).max(lin(-limit_db)))).min(limit_db)
}

pub fn room_reducer(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = env.th.clone();
    let (amount, decay, limit) = (fx.get("amount"), fx.get("decay"), fx.get("reduction"));
    let cut = room_cut(amount, limit);
    parts::faceplate(
        ui,
        &th,
        "Room Reducer",
        "Pulls in the ring after each word",
        W,
        |ui| {
            layout::hero(ui, W, SIDE, |ui, i| match i {
                0 => fx.knob(ui, "amount", HERO, "", &[0.0, 25.0, 50.0, 75.0, 100.0]),
                1 => room_graph(ui, &th, decay, cut, W - 2.0 * SIDE),
                _ => fx.knob(ui, "decay", HERO, "", &[0.1, 0.5, 1.0, 2.0, 3.0]),
            });
            ui.add_space(GAP);
            layout::row(ui, W, &[BAR, SIDE, 256.0, SIDE, BAR], |ui, i| match i {
                0 => parts::level_bar(ui, env, false, 70.0),
                1 => fx.knob(ui, "reduction", KNOB, "", &[]),
                2 => readout(
                    ui,
                    &th,
                    200.0,
                    tr("Room tail"),
                    &format!("−{cut:.1} dB"),
                    th.marker,
                ),
                3 => {
                    // The decay a listener now hears: the tail reaches
                    // -60 dB sooner by the cut's share.
                    let t = decay * (60.0 - cut).max(0.0) / 60.0;
                    readout(ui, &th, 96.0, "RT60", &format!("{t:.2} s"), th.text);
                }
                _ => parts::level_bar(ui, env, true, 70.0),
            });
        },
    );
}

/// A word and the room after it, level (0 to -72 dB) against time: the
/// tail as recorded (dim) and as heard after the cut (lit), the part
/// taken away shaded.
fn room_graph(ui: &mut egui::Ui, th: &Theme, decay: f64, cut: f64, w: f32) {
    let th = &on_screen(th);
    let (rect, p, _) = screen(ui, th, vec2(w - 8.0, 150.0), false);
    let plot = Rect::from_min_max(rect.min + vec2(8.0, 16.0), rect.max - vec2(26.0, 16.0));
    let span = (decay * 1.5 + 0.3).clamp(0.6, 4.8);
    let (w0, w1) = (span * 0.05, span * 0.05 + span * 0.18);
    let x = |t: f64| plot.left() + plot.width() * (t / span) as f32;
    let y = |d: f64| plot.top() + plot.height() * (d / -72.0).clamp(0.0, 1.0) as f32;
    let faint = Stroke::new(1.0_f32, ca(th.grid, 80));
    for d in [-24.0, -48.0, -72.0] {
        p.line_segment([pos2(plot.left(), y(d)), pos2(plot.right(), y(d))], faint);
        text(&p, pos2(plot.right() + 3.0, y(d)), Align2::LEFT_CENTER, &format!("{d:.0}"), 9.0, c(th.text_dim));
    }
    let step = if span > 2.5 { 1.0 } else if span > 1.2 { 0.5 } else { 0.2 };
    let mut t = step;
    while t < span {
        p.line_segment([pos2(x(t), plot.top()), pos2(x(t), plot.bottom())], faint);
        text(&p, pos2(x(t), plot.bottom() + 2.0), Align2::CENTER_TOP, &format!("{t:.1}s"), 9.0, c(th.text_dim));
        t += step;
    }
    let col = c(th.marker);
    // The word: a lumpy burst.
    let word: Vec<Pos2> = (0..=24)
        .map(|k| {
            let u = k as f64 / 24.0;
            let rise = (u / 0.08).min(1.0);
            let lump = 2.5 * (u * 19.0).sin() + 1.5 * (u * 7.0).cos();
            let d = if rise < 1.0 { -72.0 * (1.0 - rise) - 6.0 * rise } else { -7.0 + lump };
            pos2(x(w0 + (w1 - w0) * u), y(d))
        })
        .collect();
    let floor_y = plot.bottom();
    glow_under(&p, &word, floor_y, ca(th.marker, if th.dark { 90 } else { 70 }));
    p.add(Shape::line(word.clone(), Stroke::new(2.0_f32, col)));
    // The tail, from where the word ends.
    let start = word.last().map_or(0.0, |q| q.y);
    let start_db = -72.0 * f64::from((start - plot.top()) / plot.height());
    let n = 60;
    let mut orig = Vec::with_capacity(n + 1);
    let mut heard = Vec::with_capacity(n + 1);
    for k in 0..=n {
        let t = w1 + (span - w1) * k as f64 / n as f64;
        // Shimmer, as a real tail has.
        let wob = 1.5 * ((t * 53.0).sin() * (t * 11.0).cos());
        let d = start_db - 60.0 * (t - w1) / decay + wob;
        let ramp = ((t - w1) / (span * 0.04)).min(1.0);
        orig.push(pos2(x(t), y(d)));
        heard.push(pos2(x(t), y(d - cut * ramp)));
    }
    band(&p, &orig, &heard, ca(th.marker, if th.dark { 45 } else { 35 }));
    p.extend(Shape::dashed_line(&orig, Stroke::new(1.0_f32, ca(th.text_dim, 200)), 4.0, 3.0));
    glow_under(&p, &heard, floor_y, ca(th.marker, if th.dark { 55 } else { 40 }));
    p.add(Shape::line(heard, Stroke::new(2.0_f32, col)));
    caps(&p, pos2(x(w0), rect.top() + 4.0), Align2::LEFT_TOP, tr("Word"), c(th.text_dim));
    caps(&p, pos2(plot.right(), rect.top() + 4.0), Align2::RIGHT_TOP, tr("Room tail"), c(th.text_dim));
}

// ------------------------------------------------------------ Click Repair

/// The clicks the scope shows: (strength against the sound around it,
/// length in ms, where across 0..1).
const CLICKS: [(f32, f64, f32); 5] = [
    (10.0, 0.4, 0.12),
    (14.0, 2.6, 0.32),
    (19.0, 0.8, 0.5),
    (24.0, 1.6, 0.7),
    (28.5, 0.3, 0.88),
];

/// Whether Click Repair would take a click: stronger than the finder's
/// factor at this sensitivity, and no longer than the longest it redraws.
fn caught(strength: f32, len_ms: f64, sensitivity: f64, longest: f64) -> bool {
    strength > af2_dsp::repair::click_factor(sensitivity as f32) && len_ms <= longest
}

pub fn click_repair(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = env.th.clone();
    let (sens, longest) = (fx.get("sensitivity"), fx.get("width"));
    let n = CLICKS
        .iter()
        .filter(|k| caught(k.0, k.1, sens, longest))
        .count();
    parts::faceplate(
        ui,
        &th,
        "Click Repair",
        "Finds tiny jumps and redraws them",
        W,
        |ui| {
            click_scope(ui, &th, env, sens, longest, W);
            ui.add_space(GAP);
            layout::row(ui, W, &[BAR, SIDE, 1.0 * 112.0, SIDE, BAR], |ui, i| match i {
                0 => parts::level_bar(ui, env, false, HERO),
                1 => fx.knob(ui, "sensitivity", HERO, "", &[0.0, 25.0, 50.0, 75.0, 100.0]),
                2 => readout(ui, &th, 104.0, tr("Caught"), &format!("{n} / {}", CLICKS.len()), th.playhead),
                3 => fx.knob(ui, "width", HERO, "", &[0.1, 1.0, 2.0, 3.0]),
                _ => parts::level_bar(ui, env, true, HERO),
            });
        },
    );
}

/// An oscilloscope trace, 30 ms across, with five clicks: the caught ones
/// ringed, their spike ghosted and the wave drawn through; the missed
/// ones left standing. The dashed lines are how tall a click must stand
/// to be found; the bracket is the longest one redrawn.
fn click_scope(ui: &mut egui::Ui, th: &Theme, env: &Env, sens: f64, longest: f64, w: f32) {
    let th = &on_screen(th);
    let (rect, p, _) = screen(ui, th, vec2(w, 156.0), false);
    let area = rect.shrink2(vec2(8.0, 14.0));
    // A scope's graticule.
    let faint = Stroke::new(1.0_f32, ca(th.grid, 60));
    for k in 0..=10 {
        let xx = area.left() + area.width() * k as f32 / 10.0;
        p.line_segment([pos2(xx, area.top()), pos2(xx, area.bottom())], faint);
    }
    for k in 0..=6 {
        let yy = area.top() + area.height() * k as f32 / 6.0;
        p.line_segment([pos2(area.left(), yy), pos2(area.right(), yy)], faint);
    }
    let mid = area.center().y;
    p.line_segment([pos2(area.left(), mid), pos2(area.right(), mid)], Stroke::new(1.0_f32, ca(th.grid, 130)));
    let span_ms = 30.0_f32;
    let amp = area.height() * 0.2;
    // The trace drifts while sound plays.
    let phase = if env.playing && env.levels.is_some() {
        ui.input(|i| i.time) as f32 * 0.6
    } else {
        0.0
    };
    let wave = |u: f32| {
        let t = u * 6.0 + phase;
        -amp * ((t * 2.1).sin() * 0.8 + (t * 5.3 + 1.0).sin() * 0.25)
    };
    let col = c(th.playhead);
    let miss = c(th.meter_high);
    // How tall a click must stand to be found (strength 30 fills the
    // display's half height).
    let k_thr = af2_dsp::repair::click_factor(sens as f32);
    let unit = (area.height() * 0.46) / 30.0;
    let thr = k_thr * unit;
    dashed(&p, pos2(area.left(), mid - thr), pos2(area.right(), mid - thr), ca(th.text_dim, 170));
    dashed(&p, pos2(area.left(), mid + thr), pos2(area.right(), mid + thr), ca(th.text_dim, 170));
    let n = 900;
    let mut clean = Vec::with_capacity(n + 1);
    let mut raw = Vec::with_capacity(n + 1);
    for k in 0..=n {
        let u = k as f32 / n as f32;
        let xx = area.left() + area.width() * u;
        let base = mid + wave(u);
        let mut spike = 0.0;
        let mut fixed = true;
        for (i, &(s, len, at)) in CLICKS.iter().enumerate() {
            let half = ((len as f32 / span_ms) * 0.5).max(2.5 / area.width());
            let d = (u - at).abs();
            if d < half.max(0.002) {
                let t = (u - at) / half.max(0.002);
                let ring = (-3.0 * t.abs()).exp() * (t * 4.5 * std::f32::consts::PI).cos();
                let sign = if i % 2 == 0 { -1.0 } else { 1.0 };
                spike = sign * s * unit * ring * (1.0 - t.abs()).min(1.0);
                fixed = caught(s, len, sens, longest);
            }
        }
        raw.push(pos2(xx, base + spike));
        clean.push(pos2(xx, if fixed { base } else { base + spike }));
    }
    p.add(Shape::line(raw, Stroke::new(1.0_f32, ca(th.text_dim, 120))));
    // A phosphor glow under the clean trace.
    p.add(Shape::line(clean.clone(), Stroke::new(4.0_f32, ca(th.playhead, 40))));
    p.add(Shape::line(clean, Stroke::new(1.6_f32, col)));
    for (i, &(s, len, at)) in CLICKS.iter().enumerate() {
        let xx = area.left() + area.width() * at;
        let sign = if i % 2 == 0 { -1.0 } else { 1.0 };
        let tip = pos2(xx, mid + wave(at) + sign * s * unit);
        if caught(s, len, sens, longest) {
            p.circle_stroke(pos2(xx, mid + wave(at)), 7.0, Stroke::new(1.5_f32, col));
        } else {
            let d = 4.0 * -sign;
            p.add(Shape::convex_polygon(
                vec![
                    pos2(tip.x, tip.y - d * 0.2),
                    pos2(tip.x - 4.0, tip.y - d * 1.6),
                    pos2(tip.x + 4.0, tip.y - d * 1.6),
                ],
                miss,
                Stroke::NONE,
            ));
        }
    }
    // The longest click redrawn, as a bracket on the time scale.
    let bw = area.width() * longest as f32 / span_ms;
    let by = rect.bottom() - 6.0;
    let bx = rect.left() + 10.0;
    let st = Stroke::new(1.5_f32, col);
    p.line_segment([pos2(bx, by), pos2(bx + bw, by)], st);
    p.line_segment([pos2(bx, by - 4.0), pos2(bx, by + 1.0)], st);
    p.line_segment([pos2(bx + bw, by - 4.0), pos2(bx + bw, by + 1.0)], st);
    text(&p, pos2(bx + bw + 6.0, by), Align2::LEFT_CENTER, &format!("{longest:.1} ms"), 9.0, col);
    // Legend.
    let lx = rect.right() - 10.0;
    let r = text(&p, pos2(lx, rect.top() + 3.0), Align2::RIGHT_TOP, tr("Missed"), 9.5, c(th.text_dim));
    p.add(Shape::convex_polygon(
        vec![
            pos2(r.left() - 9.0, r.center().y + 3.0),
            pos2(r.left() - 13.0, r.center().y - 3.0),
            pos2(r.left() - 5.0, r.center().y - 3.0),
        ],
        miss,
        Stroke::NONE,
    ));
    let r2 = text(&p, pos2(r.left() - 22.0, rect.top() + 3.0), Align2::RIGHT_TOP, tr("Caught"), 9.5, c(th.text_dim));
    p.circle_stroke(pos2(r2.left() - 8.0, r2.center().y), 3.5, Stroke::new(1.5_f32, col));
}

// ------------------------------------------------------------ Clip Repair

/// The peaks the picture shows, as a part of full scale.
const PEAKS: [f64; 6] = [1.08, 1.45, 0.82, 1.22, 1.7, 1.02];
/// The picture's tone: one cycle every this many ms.
const PERIOD_MS: f64 = 4.0;

/// How long a peak of `a` stays flat at `thr` (ms), for one half cycle.
fn flat_ms(a: f64, thr: f64) -> f64 {
    if a <= thr {
        0.0
    } else {
        PERIOD_MS / 2.0 * (1.0 - 2.0 / std::f64::consts::PI * (thr / a).asin())
    }
}

pub fn clip_repair(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = env.th.clone();
    let (level, longest, output) = (fx.get("level"), fx.get("longest"), fx.get("output"));
    let left = 150.0;
    let right = W - left - GAP;
    parts::faceplate(
        ui,
        &th,
        "Clip Repair",
        "Rebuilds the peaks a hot take flattened",
        W,
        |ui| {
            layout::columns(ui, &[left, right], GAP, |ui, col| {
                if col == 0 {
                    for (k, key) in ["level", "longest", "output"].into_iter().enumerate() {
                        if k > 0 {
                            ui.add_space(GAP_S);
                        }
                        layout::centred(ui, left, |ui| fx.knob(ui, key, KNOB + 6.0, "", &[]));
                    }
                } else {
                    let h = 290.0;
                    layout::row(ui, right, &[right - 2.0 * 26.0, 26.0, 26.0], |ui, i| match i {
                        0 => clip_graph(ui, &th, level, longest, output, right - 2.0 * 26.0 - 6.0, h),
                        1 => parts::level_bar(ui, env, false, h - 30.0),
                        _ => parts::level_bar(ui, env, true, h - 30.0),
                    });
                }
            });
        },
    );
}

/// The waveform full scale up and down: as recorded, flattened at the clip
/// threshold (dim); as put out, the short flats rebuilt and the whole
/// brought down to the output level (lit). Rebuilt peaks that would still
/// pass 0 dB are marked.
fn clip_graph(ui: &mut egui::Ui, th: &Theme, level: f64, longest: f64, output: f64, w: f32, h: f32) {
    let th = &on_screen(th);
    let (rect, p, _) = screen(ui, th, vec2(w, h), false);
    let area = Rect::from_min_max(rect.min + vec2(8.0, 22.0), rect.max - vec2(8.0, 22.0));
    let mid = area.center().y;
    let scale = area.height() / 2.0 / 1.25;
    let y = |v: f64| mid - scale * v as f32;
    let thr = lin(level);
    let gain = lin(output);
    let warn = c(th.meter_high);
    let good = c(th.meter_low);
    // Full scale and the threshold.
    let faint = Stroke::new(1.0_f32, ca(th.grid, 90));
    for v in [1.0, -1.0] {
        p.line_segment([pos2(area.left(), y(v)), pos2(area.right(), y(v))], faint);
    }
    p.line_segment([pos2(area.left(), mid), pos2(area.right(), mid)], faint);
    text(&p, pos2(area.right(), y(1.0) - 2.0), Align2::RIGHT_BOTTOM, "0 dBFS", 9.0, c(th.text_dim));
    for v in [thr, -thr] {
        dashed(&p, pos2(area.left(), y(v)), pos2(area.right(), y(v)), ca(th.meter_high, 200));
    }
    let n = 300;
    let cycles = PEAKS.len() as f64 / 2.0;
    let mut recorded = Vec::with_capacity(n + 1);
    let mut out = Vec::with_capacity(n + 1);
    let mut overs = Vec::new();
    let mut rebuilt = 0;
    for (i, a) in PEAKS.iter().enumerate() {
        let f = flat_ms(*a, thr);
        if f > 0.0 && f <= longest {
            rebuilt += 1;
            let u = (i as f64 + 0.5) / PEAKS.len() as f64;
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            if a * gain > 1.0 {
                overs.push((u, sign * a * gain));
            }
        }
    }
    for k in 0..=n {
        let u = k as f64 / n as f64;
        let half = ((u * PEAKS.len() as f64) as usize).min(PEAKS.len() - 1);
        let a = PEAKS[half];
        let s = (u * cycles * std::f64::consts::TAU).sin() * a;
        let clipped = s.clamp(-thr, thr);
        let f = flat_ms(a, thr);
        let fix = f > 0.0 && f <= longest;
        let xx = area.left() + area.width() * u as f32;
        recorded.push(pos2(xx, y(clipped)));
        out.push(pos2(xx, y(if fix { s } else { clipped } * gain)));
    }
    p.add(Shape::line(recorded, Stroke::new(1.5_f32, ca(th.text_dim, 190))));
    glow_under(&p, &out, mid, ca(th.meter_low, if th.dark { 60 } else { 45 }));
    p.add(Shape::line(out, Stroke::new(2.0_f32, good)));
    for (u, v) in overs {
        let xx = area.left() + area.width() * u as f32;
        p.circle_stroke(pos2(xx, y(v)), 6.0, Stroke::new(1.5_f32, warn));
    }
    caps(&p, pos2(area.left(), rect.top() + 4.0), Align2::LEFT_TOP, tr("Clip threshold"), warn);
    text(
        &p,
        pos2(area.left(), rect.bottom() - 4.0),
        Align2::LEFT_BOTTOM,
        &format!("{} {rebuilt} / {}", tr("Rebuilt"), PEAKS.iter().filter(|a| **a > thr).count()),
        10.0,
        good,
    );
    let over = PEAKS.iter().any(|a| a * gain > 1.0 && flat_ms(*a, thr) <= longest && *a > thr);
    if over {
        text(&p, pos2(area.right(), rect.bottom() - 4.0), Align2::RIGHT_BOTTOM, tr("Over 0 dB"), 10.0, warn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pictures_follow_the_effects_rules() {
        // Far over the floor nothing is cut; at the floor the full
        // reduction is.
        assert!(noise_gain_db(30.0, 2.0, 12.0) > -0.1);
        assert!((noise_gain_db(0.0, 2.0, 12.0) + 12.0).abs() < 1e-9);
        // Half the tail taken is 6 dB; all of it stops at the limit.
        assert!((room_cut(50.0, 12.0) - 6.02).abs() < 0.01);
        assert!((room_cut(100.0, 12.0) - 12.0).abs() < 1e-9);
        // More sensitivity catches more; a long click is never caught.
        let at = |s| CLICKS.iter().filter(|k| caught(k.0, k.1, s, 3.0)).count();
        assert!(at(100.0) > at(0.0));
        assert!(!caught(29.0, 2.0, 100.0, 1.0));
        // A peak under the threshold is not flat at all.
        assert_eq!(flat_ms(0.5, 0.9), 0.0);
        assert!(flat_ms(1.7, 0.9) > flat_ms(1.1, 0.9));
    }
}
