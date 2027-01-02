// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The restoration tools' faces, each with a picture of what it acts on,
//! drawn from the effect's own rules so the picture follows the dials:
//!
//! * **Noise Reducer** and **Hiss Reducer**: the sound as it plays, before
//!   and after, over the noise they take out (learned or followed). On the
//!   Noise Reducer the reduction curve and the range are dragged there, on
//!   the Hiss Reducer the split frequency.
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
use crate::i18n::{mark, tr};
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

// ------------------------------------------------------------ Noise and Hiss Reducer

/// The threshold as shown: how far over the noise still counts as noise.
fn threshold(v: f64) -> String {
    format!("{:+.1} dB", 10.0 * (v / 2.0).log10())
}

pub fn noise_reducer(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = env.th.clone();
    parts::faceplate(ui, &th, "Noise Reducer", "Takes the noise out and leaves the sound", W, |ui| {
        noise_graph(ui, &th, fx, env, W, false);
        ui.add_space(GAP_S);
        profile_row(ui, fx, W);
        ui.add_space(GAP_S);
        layout::row(ui, W, &[BAR, 120.0, 100.0, 90.0, 90.0, BAR], |ui, i| match i {
            0 => parts::level_bar(ui, env, false, 92.0),
            1 => fx.knob(ui, "reduction", 78.0, "", &[0.0, 10.0, 20.0, 30.0, 40.0]),
            2 => fx.knob_fmt(ui, "strength", KNOB, "", &[], &threshold),
            3 => {
                let on = !fx.on("tonal_link");
                ui.add_enabled_ui(on, |ui| fx.knob(ui, "tonal_reduction", KNOB, "", &[]))
                    .response
                    .on_hover_text(tr("Hum, whine and whistles in the noise, turned down on their own. Switch Link Tonal off to set it."));
            }
            4 => {
                let on = !fx.on("tonal_link");
                ui.add_enabled_ui(on, |ui| fx.knob_fmt(ui, "tonal_strength", KNOB, "", &[], &threshold));
            }
            _ => parts::level_bar(ui, env, true, 92.0),
        });
        ui.add_space(GAP_S);
        // (How long it looks back only matters while it follows slowly.)
        let follows = !fx.on("profile");
        let slow = follows && !fx.on("tracking");
        layout::cells(ui, W, if slow { 5 } else { 4 }, |ui, i| match i {
            0 => fx.knob(ui, "smoothing", KNOB, "", &[]),
            1 => fx.knob(ui, "release", KNOB, "", &[]),
            2 => fx.knob(ui, "knee", KNOB, "", &[]),
            3 => fx.knob(ui, "whitening", KNOB, "", &[]),
            _ => fx.knob(ui, "learn", KNOB, "", &[]),
        });
        ui.add_space(GAP_S);
        layout::centred(ui, W, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP_S;
                ui.label(egui::RichText::new(tr("FFT Size")).size(11.0).color(c(th.text_dim)));
                fx.choice(
                    ui,
                    "fft",
                    &[
                        "Keeps attacks crisper",
                        "Best for most sounds",
                        "Tells notes and hum apart better, and softens attacks",
                    ],
                );
                if follows {
                    ui.label(egui::RichText::new(tr("Tracking")).size(11.0).color(c(th.text_dim)));
                    fx.choice(
                        ui,
                        "tracking",
                        &[
                            "Looks for the quietest moments over the learn time. For noise that hardly changes.",
                            "Starts from the learned noise and keeps up as its level and colour change.",
                        ],
                    );
                }
            });
        });
        ui.add_space(GAP_S);
        layout::centred(ui, W, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP_S;
                ui.label(egui::RichText::new(tr("Quality")).size(11.0).color(c(th.text_dim)));
                fx.choice(
                    ui,
                    "quality",
                    &[
                        "For most sounds",
                        "Judges every level once more: a little more noise goes and what is left is steadier",
                    ],
                );
                fx.toggle(ui, "tonal_link", "");
                fx.toggle(ui, "stereo_link", "");
            });
        });
    });
}

/// The reduction curve's colour: the theme's marker, or its text where
/// the marker would pass for the output's line.
fn curve_col(th: &Theme) -> [u8; 3] {
    let far = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).map(|(x, y)| x.abs_diff(y) as u32).sum::<u32>();
    if far(th.marker, th.accent).min(far(th.marker, th.accent_alt)) > 130 { th.marker } else { th.text }
}

/// What is being dragged on the noise graph.
#[derive(Clone, Copy, PartialEq)]
enum Grip {
    Point(usize),
    Low,
    High,
}

/// How near (in points) the pointer takes a point of the curve, and the
/// closest two points may come (times the frequency).
const REACH: f32 = 24.0;
const APART: f64 = 1.06;

/// Point `k` of the curve moved to `hz` and `db`, kept between the points
/// beside it.
fn move_point(fx: &mut Fx, k: usize, hz: f64, db: f64, lowest: f64) {
    use af2_fx::effects::restore::{CURVE_HZ_KEYS, CURVE_KEYS};
    let lo = if k == 0 { lowest } else { fx.get(CURVE_HZ_KEYS[k - 1]) * APART };
    let hi = CURVE_HZ_KEYS.get(k + 1).map_or(20_000.0, |n| fx.get(n) / APART);
    if lo <= hi {
        fx.set_live(CURVE_HZ_KEYS[k], hz.clamp(lo, hi).round());
    }
    fx.set_live(CURVE_KEYS[k], (db * 2.0).round() / 2.0);
}

/// Puts the points of the curve back where they began (`only`: one).
fn reset_curve(fx: &mut Fx, only: Option<usize>) {
    use af2_fx::effects::restore::{CURVE_HZ_KEYS, CURVE_KEYS};
    for k in (0..CURVE_KEYS.len()).filter(|k| only.is_none_or(|o| o == *k)) {
        for key in [CURVE_HZ_KEYS[k], CURVE_KEYS[k]] {
            let d = fx.ctl(key).map_or(0.0, |c| c.default);
            fx.set(key, d);
        }
    }
}

fn curve_moved(fx: &Fx) -> bool {
    use af2_fx::effects::restore::{CURVE_HZ_KEYS, CURVE_KEYS};
    let off = |k: &&str| fx.ctl(k).is_some_and(|c| (c.default - fx.get(k)).abs() > 0.05);
    CURVE_KEYS.iter().chain(&CURVE_HZ_KEYS).any(|k| off(&k))
}

/// The reduction curve's points and the range's two edges, drawn on the
/// graph and dragged there. The curve has the graph's whole height to
/// itself: most reduction at the top, least at the bottom.
fn shape(ui: &egui::Ui, p: &egui::Painter, th: &Theme, fx: &mut Fx, plot: &crate::graph::Plot, resp: &egui::Response) {
    use af2_dsp::denoise::curve_at;
    use af2_fx::effects::restore::{curve_points, CURVE_HZ_KEYS, CURVE_KEYS};
    let amount = crate::graph::Plot { y_lo: -20.0, y_hi: 20.0, ..*plot };
    let r = plot.rect;
    let point = |fx: &Fx, k: usize| pos2(plot.x(fx.get(CURVE_HZ_KEYS[k])), amount.y(fx.get(CURVE_KEYS[k])));
    let edge = |fx: &Fx, g: Grip| match g {
        Grip::Low => plot.x(fx.get("low").max(plot.f_lo)),
        _ => plot.x(fx.get("high").min(plot.f_hi)),
    };
    let near = |fx: &Fx, at: Pos2| {
        let dots = (0..CURVE_KEYS.len())
            .map(|k| (Grip::Point(k), point(fx, k).distance(at)))
            .filter(|(_, d)| *d < REACH);
        // (The edges are taken by their tabs at the top.)
        let tab = |g| (g, pos2(edge(fx, g), r.top() + 5.0).distance(at));
        dots.chain([tab(Grip::Low), tab(Grip::High)].into_iter().filter(|(_, d)| *d < 14.0))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(g, _)| g)
    };
    let id = fx.uid.with("noise-grip");
    // (And how far off the point's middle it was taken, so that it does
    // not jump to the pointer.)
    let mut held: Option<(Grip, egui::Vec2)> = ui.data(|d| d.get_temp(id));
    if resp.drag_started() {
        held = ui.input(|i| i.pointer.press_origin()).and_then(|at| {
            let g = near(fx, at)?;
            Some((g, if let Grip::Point(k) = g { at - point(fx, k) } else { egui::Vec2::ZERO }))
        });
    }
    if let (Some((g, off)), Some(at)) = (held, resp.interact_pointer_pos().filter(|_| resp.dragged())) {
        match g {
            Grip::Point(k) => {
                let to = at - off;
                move_point(fx, k, plot.hz(to.x), amount.value(to.y), plot.f_lo);
            }
            Grip::Low => {
                let hz = if at.x <= r.left() + 2.0 { 20.0 } else { plot.hz(at.x).round() };
                fx.set_live("low", hz.min(fx.get("high") * 0.8));
            }
            Grip::High => {
                let hz = if at.x >= r.right() - 2.0 { 20_000.0 } else { plot.hz(at.x).round() };
                fx.set_live("high", hz.max(fx.get("low") * 1.25));
            }
        }
    }
    if resp.drag_stopped() {
        fx.released = true;
        held = None;
    }
    let over = held.map(|h| h.0).or_else(|| resp.hover_pos().and_then(|at| near(fx, at)));
    if resp.double_clicked() {
        match over {
            Some(Grip::Point(k)) => reset_curve(fx, Some(k)),
            Some(Grip::Low) => fx.set("low", 20.0),
            Some(Grip::High) => fx.set("high", 20_000.0),
            None => {}
        }
    }
    ui.data_mut(|d| match held {
        Some(g) => d.insert_temp(id, g),
        None => d.remove::<(Grip, egui::Vec2)>(id),
    });
    match over {
        Some(Grip::Point(_)) => ui.ctx().set_cursor_icon(egui::CursorIcon::Move),
        Some(_) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal),
        None => {}
    }
    // Outside the range, nothing is touched.
    let (x0, x1) = (edge(fx, Grip::Low), edge(fx, Grip::High));
    let shade = ca(th.text_dim, if th.dark { 26 } else { 34 });
    p.rect_filled(Rect::from_min_max(r.min, pos2(x0, r.bottom())), 0.0, shade);
    p.rect_filled(Rect::from_min_max(pos2(x1, r.top()), r.max), 0.0, shade);
    let kilo = |hz: f64| if hz >= 1000.0 { format!("{:.1} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") };
    for (g, x, key, align) in [(Grip::Low, x0, "low", Align2::LEFT_TOP), (Grip::High, x1, "high", Align2::RIGHT_TOP)] {
        let lit = over == Some(g);
        let col = if lit { c(th.text) } else { ca(th.text, 170) };
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0_f32, ca(th.text, if lit { 200 } else { 90 })));
        p.rect_filled(Rect::from_center_size(pos2(x, r.top() + 5.0), vec2(8.0, 10.0)), Rounding::same(2.0), col);
        let name = tr(if key == "low" { "From" } else { "To" });
        let dx = if key == "low" { 8.0 } else { -8.0 };
        text(p, pos2(x + dx, r.top()), align, &format!("{name} {}", kilo(fx.get(key))), 9.5, col);
    }
    // Its own scale, at the left.
    let own = curve_col(th);
    for d in [20.0, 10.0, 0.0, -10.0, -20.0] {
        let t = if d == 0.0 { "0 dB".to_string() } else { format!("{d:+.0}") };
        text(p, pos2(r.left() - 4.0, amount.y(d)), Align2::RIGHT_CENTER, &t, 9.5, ca(own, 230));
    }
    let zero = amount.y(0.0);
    dashed(p, pos2(x0, zero), pos2(x1, zero), ca(own, 110));
    // The curve, and how far it is from doing nothing.
    let (hz, v) = curve_points(|k| Some(fx.get(k)));
    let flat = v.iter().all(|d| d.abs() < 0.05);
    let line: Vec<Pos2> = (0..=160)
        .map(|k| x0 + (x1 - x0) * k as f32 / 160.0)
        .map(|x| pos2(x, amount.y(f64::from(curve_at(&hz, &v, plot.hz(x) as f32)))))
        .collect();
    let base: Vec<Pos2> = line.iter().map(|q| pos2(q.x, zero)).collect();
    band(p, &line, &base, ca(own, if th.dark { 30 } else { 40 }));
    p.add(Shape::line(line, Stroke::new(2.0_f32, ca(own, if flat { 150 } else { 240 }))));
    for k in 0..CURVE_KEYS.len() {
        let lit = over == Some(Grip::Point(k));
        p.circle(point(fx, k), if lit { 7.0 } else { 5.5 }, c(own), Stroke::new(1.0_f32, c(th.background)));
    }
    if let Some(Grip::Point(k)) = over {
        let d = fx.get(CURVE_KEYS[k]);
        let all = (fx.get("reduction") + d).clamp(0.0, 80.0);
        let t = format!("{}   {d:+.1} dB   {} {all:.1} dB", kilo(fx.get(CURVE_HZ_KEYS[k])), tr("Reduction"));
        crate::graph::tag(p, point(fx, k), &t, th, r);
    }
}

pub fn hiss_reducer(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = env.th.clone();
    parts::faceplate(ui, &th, "Hiss Reducer", "Quiets the air above the voice", W, |ui| {
        noise_graph(ui, &th, fx, env, W, true);
        ui.add_space(GAP_S);
        profile_row(ui, fx, W);
        ui.add_space(GAP_S);
        layout::row(ui, W, &[BAR, 112.0, 112.0, 90.0, 90.0, BAR], |ui, i| match i {
            0 => parts::level_bar(ui, env, false, 92.0),
            1 => fx.knob(ui, "freq", 78.0, "", &[1000.0, 3000.0, 6000.0, 12_000.0]),
            2 => fx.knob(ui, "reduction", 78.0, "", &[0.0, 10.0, 20.0, 30.0, 40.0]),
            3 => fx.knob_fmt(ui, "strength", KNOB, "", &[], &threshold),
            4 => fx.knob(ui, "learn", KNOB, "", &[]),
            _ => parts::level_bar(ui, env, true, 92.0),
        });
    });
}

/// Where the noise comes from, and hearing what is taken.
fn profile_row(ui: &mut egui::Ui, fx: &mut Fx, w: f32) {
    layout::centred(ui, w, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP_S;
            fx.choice(
                ui,
                "profile",
                &[
                    "Follows the noise as it plays. Best for speech and sounds with pauses.",
                    "Uses the noise it learned from this recording. Best for music.",
                ],
            );
            let has = fx.data.as_deref().is_some_and(|d| d != crate::noise_print::AUTO);
            let name = if has { tr("Learn Again") } else { tr("Learn") };
            let b = ui
                .add_enabled(!fx.learning, egui::Button::new(name))
                .on_hover_text(tr("Learns the noise from the time you selected: a stretch with nothing but noise. With nothing selected, it uses the quietest moments of the whole file, clip or track."));
            if b.clicked() {
                fx.learn = true;
            }
            if fx.learning {
                ui.add(egui::Spinner::new().size(14.0));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            }
            fx.toggle(ui, "removed", "");
        });
    });
}

/// The sound now (dim) and what is left of it (lit), 30 Hz to 20 kHz,
/// over the noise. `split`: the Hiss Reducer's frequency, a line to drag.
fn noise_graph(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx, env: &Env, w: f32, split: bool) {
    use af2_fx::effects::restore::{band_hz, profile_of, view, BANDS};
    let th = &on_screen(th);
    let (rect, p, resp) = screen(ui, th, vec2(w, if split { 190.0 } else { 250.0 }), true);
    let plot = crate::graph::Plot {
        rect: Rect::from_min_max(rect.min + vec2(if split { 6.0 } else { 32.0 }, if split { 20.0 } else { 24.0 }), rect.max - vec2(34.0, 16.0)),
        f_lo: 30.0,
        f_hi: 20_000.0,
        linear: false,
        y_lo: -130.0,
        y_hi: -10.0,
    };
    crate::graph::grid(&p, &plot, th, &[-30.0, -50.0, -70.0, -90.0, -110.0], "");
    if split {
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
            fx.set_live("freq", (plot.hz(pos.x) / 10.0).round() * 10.0);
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
    }
    let line = |v: &[f32]| -> Vec<Pos2> {
        v.iter()
            .enumerate()
            .map(|(k, d)| pos2(plot.x(band_hz(k as f64)), plot.y(f64::from(*d)).clamp(plot.rect.top(), plot.rect.bottom())))
            .collect()
    };
    let lift = 10.0 * (fx.get("strength") / 2.0).log10() as f32;
    let raised = |v: &[f32]| v.iter().map(|d| d + lift).collect::<Vec<_>>();
    let now = view(fx.get("meter").round().max(0.0) as usize).read();
    let seen = now.beat > 0 && fx.get("meter") > 0.0;
    let learned = fx.on("profile").then(|| profile_line(ui, fx, env.rate, &profile_of)).flatten();
    // The noise: what was learned, or what it follows.
    let noise = learned.as_ref().map(|l| raised(l)).or_else(|| seen.then(|| raised(&now.noise)));
    if let Some(v) = &noise {
        let pts = line(v);
        glow_under(&p, &pts, plot.rect.bottom(), ca(th.accent_alt, 45));
        p.add(Shape::line(pts, Stroke::new(1.5_f32, c(th.accent_alt))));
    }
    if seen {
        // Falls back gently, so it can be read while it plays.
        let id = fx.uid.with("noise-view");
        let dt = ui.input(|i| i.stable_dt).min(0.2);
        type Held = (Vec<f32>, Vec<f32>);
        let (mut a, mut b): Held = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| (now.before.to_vec(), now.after.to_vec()));
        for (held, new) in [(&mut a, &now.before), (&mut b, &now.after)] {
            for (h, n) in held.iter_mut().zip(new.iter()) {
                *h = if env.playing { n.max(*h - 60.0 * dt) } else { *n };
            }
        }
        let (whole, after) = (line(&a), line(&b));
        // (Hearing only what is taken: that is what lies between them.)
        if fx.on("removed") {
            band(&p, &whole, &after, ca(th.accent, 50));
        }
        p.add(Shape::line(whole, Stroke::new(1.0_f32, ca(th.text_dim, 200))));
        p.add(Shape::line(after, Stroke::new(1.5_f32, c(th.accent))));
        ui.data_mut(|d| d.insert_temp(id, (a, b)));
    } else if noise.is_none() {
        text(&p, plot.rect.center(), Align2::CENTER_CENTER, tr("Play to see the sound and its noise"), 11.0, c(th.text_dim));
    }
    debug_assert_eq!(now.before.len(), BANDS);
    // The key, or on the Hiss Reducer the two sides of the split.
    let y = rect.top() + 5.0;
    if split {
        let hz = fx.get("freq");
        let sx = plot.x(hz);
        let col = c(th.accent_alt);
        p.rect_filled(
            Rect::from_min_max(plot.rect.min, pos2(sx, plot.rect.bottom())),
            0.0,
            ca(th.text_dim, if th.dark { 14 } else { 18 }),
        );
        p.line_segment([pos2(sx, plot.rect.top()), pos2(sx, plot.rect.bottom())], Stroke::new(1.5_f32, col));
        p.rect_filled(Rect::from_center_size(pos2(sx, plot.rect.top() + 4.0), vec2(10.0, 10.0)), Rounding::same(2.0), col);
        let t = if hz >= 1000.0 { format!("{:.1} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") };
        let right = sx < plot.rect.right() - 70.0;
        text(
            &p,
            pos2(if right { sx + 8.0 } else { sx - 8.0 }, plot.rect.top() + 2.0),
            if right { Align2::LEFT_TOP } else { Align2::RIGHT_TOP },
            &t,
            10.0,
            col,
        );
        caps(&p, pos2(plot.rect.left() + 4.0, y), Align2::LEFT_TOP, tr("Untouched"), c(th.text_dim));
        caps(&p, pos2(plot.rect.right() - 2.0, y), Align2::RIGHT_TOP, tr("Hiss"), col);
    } else {
        shape(ui, &p, th, fx, &plot, &resp);
        let mut x = rect.left() + 10.0;
        let kept = if fx.on("removed") { mark("Kept") } else { "Output" };
        let keys = [("Input", th.text_dim), (kept, th.accent), ("Noise", th.accent_alt), ("Reduction Curve", curve_col(th))];
        for (name, col) in keys {
            p.line_segment([pos2(x, y + 5.0), pos2(x + 12.0, y + 5.0)], Stroke::new(2.0_f32, c(col)));
            let t = text(&p, pos2(x + 16.0, y - 1.0), Align2::LEFT_TOP, tr(name), 10.0, c(th.text_dim));
            x = t.right() + 12.0;
        }
        let at = Rect::from_min_max(pos2(x.min(rect.right() - 90.0), rect.top() + 2.0), pos2(rect.right() - 4.0, rect.top() + 20.0));
        let mut corner = ui.new_child(
            egui::UiBuilder::new().max_rect(at).layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        corner.spacing_mut().button_padding = vec2(6.0, 1.0);
        corner.spacing_mut().interact_size.y = 16.0;
        let b = egui::Button::new(egui::RichText::new(tr("Reset Curve")).size(10.0)).truncate();
        let b = corner
            .add_enabled(curve_moved(fx), b)
            .on_hover_text(tr("Puts every point of the reduction curve back where it began. Double-click a point to reset only that one."));
        if b.clicked() {
            reset_curve(fx, None);
        }
    }
}

/// The learned noise in dBFS per band, as the live picture measures it
/// (kept between frames: the slot's text is long).
fn profile_line(
    ui: &egui::Ui,
    fx: &Fx,
    rate: u32,
    read: &dyn Fn(Option<&str>) -> Vec<af2_dsp::denoise::Profile>,
) -> Option<Vec<f32>> {
    use af2_fx::effects::restore::{band_hz, BANDS};
    use std::hash::{Hash, Hasher};
    let data = fx.data.as_deref()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let fft = fx.k("fft").map_or(1.0, |_| af2_fx::effects::restore::fft_times(fx.get("fft")));
    (data, rate, fft.to_bits()).hash(&mut h);
    let id = fx.uid.with("profile-line");
    let key = h.finish();
    if let Some((k, v)) = ui.data(|d| d.get_temp::<(u64, Vec<f32>)>(id)) {
        if k == key {
            return Some(v);
        }
    }
    let all = read(Some(data));
    if all.is_empty() {
        return None;
    }
    let size = (af2_dsp::denoise::size_for(rate) as f64 * fft) as f32;
    let scale = rate as f32 * size * 0.5 / (size / std::f32::consts::PI).powi(2);
    let most = |lo: f64, hi: f64| {
        let of = |p: &af2_dsp::denoise::Profile| {
            let at = |hz: f64| (hz * 2.0 * (p.density.len() - 1) as f64 / f64::from(p.rate)).round() as usize;
            let (a, b) = (at(lo), at(hi).max(at(lo) + 1));
            p.density.iter().take(b).skip(a).fold(0.0f32, |m, v| m.max(*v))
        };
        all.iter().map(of).fold(0.0, f32::max)
    };
    let v: Vec<f32> = (0..BANDS)
        .map(|k| most(band_hz(k as f64 - 0.5), band_hz(k as f64 + 0.5)))
        .map(|d| 10.0 * (d * scale).max(1e-20).log10())
        .collect();
    ui.data_mut(|d| d.insert_temp(id, (key, v.clone())));
    Some(v)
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

    fn noise_fx() -> Fx {
        let ctls = super::super::ctls(af2_fx::effects::restore::NOISE);
        Fx {
            id: af2_fx::effects::restore::NOISE.into(),
            vals: ctls.iter().map(|c| c.default as f32).collect(),
            ctls,
            data: None,
            new_data: None,
            new_effect: None,
            learn: false,
            learning: false,
            changed: false,
            released: false,
            uid: egui::Id::new("t"),
        }
    }

    #[test]
    fn a_curve_point_moves_both_ways_but_not_past_its_neighbours() {
        let mut fx = noise_fx();
        assert!(!curve_moved(&fx));
        move_point(&mut fx, 3, 1700.0, 20.0, 30.0);
        assert_eq!((fx.get("curve4_hz"), fx.get("curve4")), (1700.0, 20.0));
        move_point(&mut fx, 3, 9000.0, -40.0, 30.0);
        assert!(fx.get("curve4_hz") < 2500.0 && fx.get("curve4") == -20.0);
        move_point(&mut fx, 3, 20.0, 0.0, 30.0);
        assert!(fx.get("curve4_hz") > 400.0);
        move_point(&mut fx, 0, 1.0, 0.0, 30.0);
        move_point(&mut fx, 7, 99_000.0, 0.0, 30.0);
        assert_eq!((fx.get("curve1_hz"), fx.get("curve8_hz")), (30.0, 20_000.0));
        fx.set("reduction", 30.0);
        reset_curve(&mut fx, Some(3));
        assert_eq!((fx.get("curve4_hz"), fx.get("curve1_hz")), (1000.0, 30.0));
        reset_curve(&mut fx, None);
        assert!(!curve_moved(&fx));
        assert_eq!(fx.get("reduction"), 30.0);
    }

    /// With the pointer: a point goes to the very top at another
    /// frequency, a double click puts it back, and so does Reset Curve.
    #[test]
    fn the_curve_is_dragged_on_the_graph() {
        let th = Theme::analog();
        let env = Env {
            th: th.clone(),
            levels: None,
            playing: false,
            spatial: false,
            channels: Vec::new(),
            rate: 48_000,
            tempo: None,
            key: egui::Id::new("e"),
            heard: None,
        };
        let mut fx = noise_fx();
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut go = |fx: &mut Fx, step: f64, events: Vec<egui::Event>| {
            time += step;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none())
                    .show(ctx, |ui| noise_graph(ui, &th, fx, &env, W, false));
            });
        };
        let to = egui::Event::PointerMoved;
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let plot = crate::graph::Plot {
            rect: Rect::from_min_max(pos2(32.0, 24.0), pos2(W - 34.0, 234.0)),
            f_lo: 30.0,
            f_hi: 20_000.0,
            linear: false,
            y_lo: -20.0,
            y_hi: 20.0,
        };
        // Taken 10 points off its middle.
        let off = vec2(6.0, 8.0);
        let from = pos2(plot.x(1000.0), plot.y(0.0)) + off;
        let end = pos2(plot.x(1600.0), plot.y(20.0)) + off;
        go(&mut fx, 0.1, vec![to(from)]);
        go(&mut fx, 0.1, vec![press(from, true)]);
        for k in 1..=5 {
            go(&mut fx, 0.1, vec![to(from + (end - from) * k as f32 / 5.0)]);
        }
        go(&mut fx, 0.1, vec![press(end, false)]);
        assert_eq!(fx.get("curve4"), 20.0);
        assert!((fx.get("curve4_hz") - 1600.0).abs() < 20.0, "{}", fx.get("curve4_hz"));
        assert!(fx.released);
        let moved = fx.vals.clone();
        let click = |fx: &mut Fx, go: &mut dyn FnMut(&mut Fx, f64, Vec<egui::Event>), at: Pos2, times: usize| {
            go(fx, 1.0, vec![to(at)]);
            for _ in 0..times {
                go(fx, 0.05, vec![press(at, true)]);
                go(fx, 0.05, vec![press(at, false)]);
            }
        };
        click(&mut fx, &mut go, end - off, 2);
        assert!(!curve_moved(&fx), "double click");
        fx.vals = moved;
        fx.set("reduction", 25.0);
        go(&mut fx, 0.1, vec![]);
        click(&mut fx, &mut go, pos2(W - 20.0, 11.0), 1);
        assert!(!curve_moved(&fx), "Reset Curve");
        assert_eq!(fx.get("reduction"), 25.0);
    }

    #[test]
    fn the_pictures_follow_the_effects_rules() {
        // The threshold's middle is the noise as it is.
        assert_eq!(threshold(2.0), "+0.0 dB");
        assert_eq!(threshold(8.0), "+6.0 dB");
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
