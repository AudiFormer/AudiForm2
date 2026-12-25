// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.
// The faces below are AudiForm 2's own designs (Dec 2026), drawn fresh in
// Rust/egui. The response curves come from the effects' own sections
// (`af2_fx::effects::filters::response_db`).

//! The filters' faces, each with a look of its own.
//!
//! - **Notch Filter**: six coloured pins on the response, one per notch.
//!   Drag a pin left and right for its frequency, up and down for its
//!   depth; double-click it to switch that notch on or off. Under the
//!   graph, a card per notch in the same colour (its switch, frequency and
//!   depth), and the Width dial all of them share, with how wide that is
//!   in hertz.
//! - **Precision Filter**: a lab instrument. Type and slope across the
//!   top; the response with the passband lit, the ripple band and the
//!   stopband floor marked, and a handle per cutoff edge to drag; a
//!   readout line; then four design cards (each with a small sketch of
//!   its shape) beside the dials, the ones the design does not use dimmed.
//! - **Hum Cut**: a mains box. A close-up of 20 Hz to 1 kHz with every
//!   tooth of the comb labelled; the 60 / 50 Hz switch, a strip of lamps
//!   for the overtones (click one to cut up to it) and the Narrowness dial.
//! - **Curve EQ**: the curve big, boosts and cuts lit in two colours, the
//!   eight numbered points dragged on it; under it a strip with each
//!   point's frequency and gain, and Flat.
//! - **DC Offset Fix** (no controls): a small plate showing the wave
//!   brought back to the centre line, and what it passes.
//!
//! Every drag is one undo step; the curves are worked out again only
//! when a value changes.

use std::sync::Arc;

use egui::{
    pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke,
};

use af2_fx::effects::curve_eq::{FREQ_KEYS, GAIN_KEYS, START};
use af2_fx::effects::filters::{notch_keys, response_db, DESIGNS, HUM, MODES, NOTCH, ORDERS};

use super::layout::{self, GAP, GAP_S, KNOB};
use super::{parts, Env, Fx};
use crate::graph::Plot;
use crate::i18n::{mark, tr};
use crate::theme::{c, ca, lerp, readable, Rgb, Theme};
use crate::widgets;

const LOW: f64 = 20.0;
const HIGH: f64 = 20_000.0;

/// The frequencies a full-range graph labels.
const FULL_TICKS: [f64; 10] = [
    20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0,
];

/// "940 Hz", "1.25 kHz", "12.5 kHz".
pub fn hz_text(hz: f64) -> String {
    if hz >= 1000.0 {
        let k = hz / 1000.0;
        let s = if hz >= 10_000.0 {
            format!("{k:.1}")
        } else {
            format!("{k:.2}")
        };
        let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
        format!("{s} kHz")
    } else {
        format!("{} Hz", hz.round())
    }
}

/// A tick label: "50", "1k", "20k".
fn tick_text(f: f64) -> String {
    if f >= 1000.0 {
        format!("{}k", f / 1000.0)
    } else {
        format!("{f}")
    }
}

/// `want` where it reads on the graph's ground, else nearer to it the
/// theme's accent or a lighter or darker shade of it.
fn ink(th: &Theme, want: Rgb, min: f32) -> Rgb {
    readable(&[th.wave_background], &[want, th.accent], min)
}

/// The theme as these faces draw with it: where the theme's own text
/// would not read on the faceplate (light themes whose plate stays dark),
/// lighter text and a dark ground for the buttons and boxes.
fn face_theme(th: &Theme) -> Theme {
    use crate::mall_life::contrast;
    let face = crate::theme::over(th.background, lerp(th.panel_raised, th.background, 0.35));
    let mut t = th.clone();
    if contrast(th.text, face) < 4.5 {
        t.text = readable(
            &[face, th.wave_background],
            &[th.text, [0xec, 0xee, 0xf2]],
            4.5,
        );
        t.text_dim = readable(&[face], &[th.text_dim, [0xa8, 0xb0, 0xbe]], 3.5);
        if contrast(t.text, th.wave_background) < 4.5 {
            let f = face;
            t.wave_background = [f[0] / 2, f[1] / 2, f[2] / 2];
        }
        t.dark = true;
    } else if contrast(th.text, th.wave_background) < 4.5 {
        // Dark text on a light plate, but a dark ground under it (classic
        // themes with black displays): the boxes, cards and graphs take a
        // light well instead, so the words on them read.
        t.wave_background = crate::theme::rgb(lerp(face, [255, 255, 255], 0.75));
    }
    t
}

/// Draws `add` with `th` as the theme the dials and boxes read, then
/// puts the window's own back.
fn with_theme(ui: &mut egui::Ui, th: &Theme, add: impl FnOnce(&mut egui::Ui)) {
    let was = widgets::theme(ui);
    widgets::set_theme(ui.ctx(), th);
    add(ui);
    widgets::set_theme(ui.ctx(), &was);
}

/// Black or white, whichever reads on `fill`.
fn text_on(fill: Color32) -> Color32 {
    let l = 0.299 * f32::from(fill.r()) + 0.587 * f32::from(fill.g()) + 0.114 * f32::from(fill.b());
    if l > 150.0 {
        Color32::from_gray(16)
    } else {
        Color32::WHITE
    }
}

/// The effect's response at `n` frequencies evenly in pitch from `lo` to
/// `hi` (and on each notch's own frequency, so a narrow one shows its
/// full depth), kept until a value changes.
fn sampled(ui: &egui::Ui, fx: &Fx, env: &Env, n: usize, lo: f64, hi: f64) -> Arc<Vec<(f64, f64)>> {
    let mut h: u64 = n as u64 ^ u64::from(env.rate) ^ lo.to_bits().rotate_left(7) ^ hi.to_bits();
    for v in &fx.vals {
        h = h
            .wrapping_mul(0x100_0000_01b3)
            .wrapping_add(u64::from(v.to_bits()));
    }
    let id = fx.uid.with("filter-response");
    if let Some((k, v)) = ui
        .ctx()
        .data(|d| d.get_temp::<(u64, Arc<Vec<(f64, f64)>>)>(id))
    {
        if k == h {
            return v;
        }
    }
    let saved: Vec<(String, f64)> = fx
        .ctls
        .iter()
        .zip(&fx.vals)
        .map(|(c, v)| (c.key.clone(), f64::from(*v)))
        .collect();
    let rate = env.rate.max(8_000);
    let mut freqs: Vec<f64> = (0..n)
        .map(|i| lo * (hi / lo).powf(i as f64 / (n - 1) as f64))
        .collect();
    freqs.extend(centres(fx).into_iter().filter(|f| (lo..=hi).contains(f)));
    freqs.sort_by(f64::total_cmp);
    let v: Vec<(f64, f64)> = match af2_fx::params_from(&fx.id, &saved) {
        Some(p) => freqs
            .into_iter()
            .map(|hz| {
                (
                    hz,
                    response_db(&fx.id, &p, rate, hz)
                        .unwrap_or(0.0)
                        .clamp(-140.0, 40.0),
                )
            })
            .collect(),
        None => Vec::new(),
    };
    let v = Arc::new(v);
    ui.ctx().data_mut(|d| d.insert_temp(id, (h, v.clone())));
    v
}

/// The frequencies of the notches the effect cuts, if any.
fn centres(fx: &Fx) -> Vec<f64> {
    if fx.id == HUM {
        let base = hum_base(fx);
        (1..=hum_count(fx))
            .map(|k| base * k as f64)
            .filter(|f| *f <= HIGH)
            .collect()
    } else if fx.id == NOTCH {
        notch_keys()
            .filter(|(_, k)| fx.on(k[0]))
            .map(|(_, k)| fx.get(k[1]))
            .collect()
    } else {
        Vec::new()
    }
}

// ------------------------------------------------------------ the graph

/// Room for the dB labels left of a plot, and the frequency labels under.
const GUTTER: f32 = 30.0;
const UNDER: f32 = 15.0;

/// A graph `w` × `h`: its whole area and the plot inside it.
fn graph_area(ui: &mut egui::Ui, w: f32, h: f32) -> (Rect, Rect) {
    let (area, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let plot = Rect::from_min_max(area.min + vec2(GUTTER, 2.0), area.max - vec2(4.0, UNDER));
    (area, plot)
}

/// The recess, the frequency lines at `ticks` (labelled under the plot)
/// and the level lines at `levels` (labelled at the left).
fn grid(p: &egui::Painter, plot: &Plot, th: &Theme, ticks: &[f64], levels: &[f64]) {
    let r = plot.rect;
    crate::graph::backdrop(p, r, th);
    let faint = Stroke::new(1.0_f32, ca(th.grid, 55));
    let strong = Stroke::new(1.0_f32, ca(th.grid, 130));
    let font = FontId::proportional(9.0);
    let dim = c(th.text_dim);
    for &f in ticks {
        let x = plot.x(f);
        let major = [100.0, 1000.0, 10_000.0].contains(&f);
        if x > r.left() + 1.0 && x < r.right() - 1.0 {
            p.line_segment(
                [pos2(x, r.top()), pos2(x, r.bottom())],
                if major { strong } else { faint },
            );
        }
        let align = if x <= r.left() + 6.0 {
            Align2::LEFT_TOP
        } else if x >= r.right() - 6.0 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        p.text(
            pos2(x, r.bottom() + 3.0),
            align,
            tick_text(f),
            font.clone(),
            dim,
        );
    }
    for &d in levels {
        let y = plot.y(d);
        if d.abs() < 1e-9 {
            p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], strong);
        } else {
            p.add(Shape::dashed_line(
                &[pos2(r.left(), y), pos2(r.right(), y)],
                faint,
                3.0,
                3.0,
            ));
        }
        let text = if d > 0.0 {
            format!("+{d}")
        } else if d < 0.0 {
            format!("\u{2212}{}", -d)
        } else {
            "0".into()
        };
        p.text(
            pos2(r.left() - 5.0, y),
            Align2::RIGHT_CENTER,
            text,
            font.clone(),
            dim,
        );
    }
    p.text(
        pos2(r.left() - 5.0, r.bottom() + 3.0),
        Align2::RIGHT_TOP,
        "dB",
        font,
        dim,
    );
}

/// The curve's points on the plot.
fn points(plot: &Plot, curve: &[(f64, f64)]) -> Vec<Pos2> {
    curve
        .iter()
        .filter(|(hz, _)| *hz >= plot.f_lo && *hz <= plot.f_hi)
        .map(|(hz, db)| pos2(plot.x(*hz), plot.y(*db)))
        .collect()
}

/// The area between the curve and the 0 dB line, cuts in `cut` and
/// boosts in `boost`, fading toward the line.
fn carve(p: &egui::Painter, plot: &Plot, pts: &[Pos2], cut: Color32, boost: Color32) {
    if pts.len() < 2 {
        return;
    }
    let zero = plot.y(0.0);
    let mut m = egui::Mesh::default();
    for (k, q) in pts.iter().enumerate() {
        let col = if q.y > zero { cut } else { boost };
        m.colored_vertex(*q, col);
        m.colored_vertex(pos2(q.x, zero), col.gamma_multiply(0.25));
        if k > 0 {
            let i = (k * 2) as u32;
            m.add_triangle(i - 2, i - 1, i);
            m.add_triangle(i - 1, i + 1, i);
        }
    }
    p.add(Shape::mesh(m));
}

/// The area under the curve down to the plot's floor, lit at the top.
fn lit_under(p: &egui::Painter, plot: &Plot, pts: &[Pos2], col: Color32) {
    if pts.len() < 2 {
        return;
    }
    let base = plot.rect.bottom();
    let mut m = egui::Mesh::default();
    for (k, q) in pts.iter().enumerate() {
        m.colored_vertex(*q, col);
        m.colored_vertex(pos2(q.x, base), col.gamma_multiply(0.1));
        if k > 0 {
            let i = (k * 2) as u32;
            m.add_triangle(i - 2, i - 1, i);
            m.add_triangle(i - 1, i + 1, i);
        }
    }
    p.add(Shape::mesh(m));
}

/// The curve's line, with a soft halo on themes that glow.
fn stroke(p: &egui::Painter, th: &Theme, pts: &[Pos2], col: Rgb, width: f32) {
    if pts.len() < 2 {
        return;
    }
    if th.dark && th.glow > 0.0 {
        p.add(Shape::line(
            pts.to_vec(),
            Stroke::new(width + 4.0, ca(col, (40.0 * th.glow) as u8)),
        ));
    }
    p.add(Shape::line(pts.to_vec(), Stroke::new(width, c(col))));
}

/// A value box for control `key`.
fn vbox(ui: &mut egui::Ui, fx: &mut Fx, key: &str, width: f32) {
    let Some(k) = fx.k(key) else { return };
    let ctl = fx.ctls[k].clone();
    let mut v = f64::from(fx.vals[k]);
    let unit = ctl.unit.clone();
    let r = widgets::value_box(
        ui,
        fx.uid.with(("vbox", k)),
        &mut v,
        ctl.min,
        ctl.max,
        ctl.log,
        width,
        &|v| {
            if unit == "Hz" {
                hz_text(v)
            } else if unit.is_empty() && ctl.key == "harmonics" {
                format!("{}", v.round())
            } else {
                widgets::fmt_unit(v, &unit)
            }
        },
    );
    if r.changed() {
        fx.vals[k] = v as f32;
    }
    fx.track(&r);
}

/// A small caption in the faceplate's heading style.
fn caption(p: &egui::Painter, at: Pos2, align: Align2, text: &str, col: Color32) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &text.to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(9.5),
            color: col,
            extra_letter_spacing: 1.5,
            ..Default::default()
        },
    );
    let g = p.layout_job(job);
    let r = align.anchor_size(at, g.size());
    p.galley(r.min, g, col);
}

/// Text at `at`, made smaller (down to 8 px) and then shortened with an
/// ellipsis until it fits in `room`.
#[allow(clippy::too_many_arguments)]
fn fit_text(
    p: &egui::Painter,
    at: Pos2,
    align: Align2,
    text: &str,
    size: f32,
    room: f32,
    col: Color32,
) {
    let mut size = size;
    let mut t = text.to_string();
    loop {
        let g = p.layout_no_wrap(t.clone(), FontId::proportional(size), col);
        if g.size().x <= room || t.chars().count() <= 2 {
            let r = align.anchor_size(at, g.size());
            p.galley(r.min, g, col);
            return;
        }
        if size > 8.0 {
            size -= 0.5;
        } else {
            let mut cs: Vec<char> = t.trim_end_matches('\u{2026}').chars().collect();
            cs.pop();
            t = cs.into_iter().collect::<String>().trim_end().to_string() + "\u{2026}";
        }
    }
}

/// A line of text centred across `w`.
fn centred_text(ui: &mut egui::Ui, w: f32, text: RichText) {
    layout::centred(ui, w, |ui| {
        ui.label(text);
    });
}

// ------------------------------------------------------------ Notch Filter

/// The Notch Filter's face width.
const NOTCH_W: f32 = 588.0;

/// Each notch's colour, before it is made to read on the theme.
const NOTCH_COLOURS: [Rgb; 6] = [
    [0xff, 0x6b, 0x6b],
    [0xff, 0xa9, 0x3d],
    [0xe6, 0xd3, 0x3c],
    [0x4f, 0xd1, 0x84],
    [0x4a, 0xb3, 0xff],
    [0xb2, 0x8a, 0xff],
];

fn notch_colour(th: &Theme, i: usize) -> Rgb {
    readable(&[th.wave_background], &[NOTCH_COLOURS[i % 6]], 2.6)
}

pub fn notch(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = face_theme(&env.th);
    let face = th.clone();
    with_theme(ui, &face, |ui| {
        parts::faceplate(
            ui,
            &th,
            "Notch Filter",
            "six narrow cuts, one shared width",
            NOTCH_W,
            |ui| {
                notch_graph(ui, fx, env, &th);
                ui.add_space(GAP);
                notch_cards(ui, fx, &th);
                ui.add_space(GAP);
                notch_width(ui, fx, &th);
            },
        )
    });
}

fn notch_graph(ui: &mut egui::Ui, fx: &mut Fx, env: &Env, th: &Theme) {
    let (area, rect) = graph_area(ui, NOTCH_W, 220.0);
    let plot = Plot {
        rect: rect.shrink2(vec2(0.0, 6.0)),
        f_lo: LOW,
        f_hi: HIGH,
        linear: false,
        y_lo: -66.0,
        y_hi: 6.0,
    };
    let notches: Vec<(usize, &str, [&str; 3])> = notch_keys()
        .enumerate()
        .map(|(i, (g, k))| (i, g, k))
        .collect();
    let at = |fx: &Fx, k: &[&str; 3]| {
        let on = fx.on(k[0]);
        pos2(
            plot.x(fx.get(k[1])),
            plot.y(if on { fx.get(k[2]) } else { 0.0 }),
        )
    };
    let active_id = fx.uid.with("notch-active");
    let mut active: Option<usize> = ui.ctx().data(|d| d.get_temp(active_id));
    let mut hover = None;
    // Later notches on top, as they are drawn.
    for (i, _, k) in notches.iter().rev() {
        let r = ui.interact(
            Rect::from_center_size(at(fx, k), vec2(22.0, 22.0)),
            fx.uid.with(("notch", *i)),
            Sense::click_and_drag(),
        );
        if r.hovered() && hover.is_none() {
            hover = Some(*i);
        }
        if r.double_clicked() {
            let on = fx.on(k[0]);
            fx.set(k[0], if on { 0.0 } else { 1.0 });
        }
        if r.drag_started() {
            active = Some(*i);
        }
        if r.dragged() {
            if let Some(q) = r.interact_pointer_pos() {
                let hz = plot.hz(q.x).round();
                let db = plot.value(q.y).min(0.0);
                fx.set_live(k[1], hz);
                if fx.on(k[0]) {
                    fx.set_live(k[2], (db * 2.0).round() / 2.0);
                }
            }
        }
        if r.drag_stopped() {
            fx.released = true;
            active = None;
        }
    }
    ui.ctx().data_mut(|d| match active {
        Some(a) => d.insert_temp(active_id, a),
        None => d.remove::<usize>(active_id),
    });

    let p = ui.painter_at(area);
    grid(
        &p,
        &plot,
        th,
        &FULL_TICKS,
        &[0.0, -12.0, -24.0, -36.0, -48.0, -60.0],
    );
    let curve = sampled(ui, fx, env, 420, LOW, HIGH);
    let pts = points(&plot, &curve);
    let main = ink(th, th.text, 3.0);
    carve(&p, &plot, &pts, ca(main, 40), ca(main, 40));
    stroke(&p, th, &pts, main, 1.6);

    let hot = active.or(hover);
    for (i, _, k) in &notches {
        let on = fx.on(k[0]);
        let q = at(fx, k);
        let col = notch_colour(th, *i);
        let zero = plot.y(0.0);
        if on {
            p.line_segment(
                [pos2(q.x, zero), q],
                Stroke::new(if hot == Some(*i) { 2.5_f32 } else { 1.5 }, c(col)),
            );
            // The notch's foot on the 0 dB line.
            p.line_segment(
                [pos2(q.x - 5.0, zero), pos2(q.x + 5.0, zero)],
                Stroke::new(2.0_f32, c(col)),
            );
        }
        let rad = if hot == Some(*i) { 9.5 } else { 8.0 };
        if on {
            if th.glow > 0.0 && th.dark {
                p.circle_filled(q, rad + 4.0, ca(col, (45.0 * th.glow) as u8));
            }
            p.circle_filled(q, rad, c(col));
            p.circle_stroke(q, rad, Stroke::new(1.0_f32, Color32::from_black_alpha(150)));
            p.text(
                q,
                Align2::CENTER_CENTER,
                format!("{}", i + 1),
                FontId::proportional(11.0),
                text_on(c(col)),
            );
        } else {
            p.circle_filled(q, rad, c(th.wave_background));
            p.circle_stroke(q, rad, Stroke::new(1.2_f32, ca(col, 170)));
            p.text(
                q,
                Align2::CENTER_CENTER,
                format!("{}", i + 1),
                FontId::proportional(10.0),
                ca(col, 200),
            );
        }
    }
    if let Some((_, g, k)) = hot.and_then(|h| notches.iter().find(|n| n.0 == h)) {
        let mut parts = vec![
            tr(g).to_string(),
            hz_text(fx.get(k[1])),
            format!("{:.1} dB", fx.get(k[2])),
        ];
        if !fx.on(k[0]) {
            parts.push(tr("Off").to_string());
        }
        crate::graph::tag(&p, at(fx, k), &parts.join(" \u{b7} "), th, plot.rect);
        ui.ctx().set_cursor_icon(if active.is_some() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        });
    }
}

/// A card per notch: its switch, frequency and depth.
fn notch_cards(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme) {
    let n = 6;
    let gap = GAP_S;
    let cw = (NOTCH_W - gap * (n - 1) as f32) / n as f32;
    let ch = 84.0;
    let (row, _) = ui.allocate_exact_size(vec2(NOTCH_W, ch), Sense::hover());
    let square = th.bevel.is_some();
    let rr = if square { 0.0 } else { 5.0 };
    for (i, (g, k)) in notch_keys().enumerate() {
        let on = fx.on(k[0]);
        let col = notch_colour(th, i);
        let card = Rect::from_min_size(
            pos2(row.left() + i as f32 * (cw + gap), row.top()),
            vec2(cw, ch),
        );
        let p = ui.painter().clone();
        p.rect_filled(card, rr, ca(th.background, if on { 90 } else { 45 }));
        p.rect_stroke(
            card,
            rr,
            Stroke::new(1.0_f32, if on { ca(col, 150) } else { ca(th.border, 150) }),
        );
        // The switch: the whole heading.
        let head = Rect::from_min_size(card.min, vec2(cw, 24.0));
        let r = ui
            .interact(head, fx.uid.with(("notch-card", i)), Sense::click())
            .on_hover_text(tr("Click to switch this notch on or off"));
        if r.clicked() {
            fx.set(k[0], if on { 0.0 } else { 1.0 });
        }
        if on {
            p.rect_filled(
                Rect::from_min_size(card.min, vec2(cw, 3.0)),
                Rounding {
                    nw: rr,
                    ne: rr,
                    sw: 0.0,
                    se: 0.0,
                },
                c(col),
            );
        }
        let dot = pos2(head.left() + 14.0, head.center().y + 1.0);
        if on {
            p.circle_filled(dot, 7.0, c(col));
            p.text(
                dot,
                Align2::CENTER_CENTER,
                format!("{}", i + 1),
                FontId::proportional(10.0),
                text_on(c(col)),
            );
        } else {
            p.circle_stroke(dot, 7.0, Stroke::new(1.2_f32, ca(col, 170)));
            p.text(
                dot,
                Align2::CENTER_CENTER,
                format!("{}", i + 1),
                FontId::proportional(10.0),
                ca(col, 200),
            );
        }
        let state = if on { tr("On") } else { tr("Off") };
        p.text(
            pos2(head.right() - 8.0, head.center().y + 1.0),
            Align2::RIGHT_CENTER,
            state,
            FontId::proportional(10.5),
            if on || r.hovered() {
                c(th.text)
            } else {
                c(th.text_dim)
            },
        );
        let _ = g;
        // Frequency and depth.
        let inner = Rect::from_min_max(
            pos2(card.left() + 6.0, head.bottom() + 4.0),
            pos2(card.right() - 6.0, card.bottom() - 4.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("notch-card-ui", i))
                .max_rect(inner)
                .layout(egui::Layout::top_down(egui::Align::Center)),
        );
        child.spacing_mut().item_spacing.y = 6.0;
        if !on {
            child.multiply_opacity(0.5);
        }
        vbox(&mut child, fx, k[1], inner.width());
        vbox(&mut child, fx, k[2], inner.width());
    }
}

/// The width every notch shares: its dial, and how wide that is.
fn notch_width(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme) {
    layout::groups(ui, th, NOTCH_W, &[(mark("Width (Q)"), 1.0)], |ui, _| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            fx.knob(ui, "width", KNOB, "", &[]);
            ui.vertical(|ui| {
                ui.add_space(6.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(
                    RichText::new(tr("Shared by every notch. Higher is narrower."))
                        .size(12.0)
                        .color(c(th.text)),
                );
                let q = fx.get("width").max(0.1);
                let first = notch_keys()
                    .find(|(_, k)| fx.on(k[0]))
                    .map(|(_, k)| fx.get(k[1]));
                if let Some(f) = first {
                    ui.label(
                        RichText::new(crate::i18n::fill(
                            tr("At {0} each cut is about {1} wide."),
                            &[&hz_text(f), &hz_text(f / q)],
                        ))
                        .size(11.0)
                        .color(c(th.text_dim)),
                    );
                }
                ui.label(
                    RichText::new(tr(
                        "Drag a pin on the graph; double-click it to switch it on or off.",
                    ))
                    .size(11.0)
                    .color(c(th.text_dim)),
                );
            });
        });
    });
}

// ------------------------------------------------------------ Precision Filter

const PREC_W: f32 = 660.0;
/// The Precision Filter's own light.
const PREC_INK: Rgb = [0x38, 0xd6, 0xc4];

/// Short names of the designs, and what each is good for.
const DESIGN_NAMES: [&str; 4] = [
    mark("Butterworth"),
    mark("Chebyshev"),
    mark("Bessel"),
    mark("Elliptic"),
];
const DESIGN_TRAITS: [&str; 4] = [
    mark("flattest"),
    mark("steeper, some ripple"),
    mark("gentlest, cleanest timing"),
    mark("steepest of all"),
];

fn pick(fx: &Fx, key: &str, n: usize) -> usize {
    (fx.get(key).round().max(0.0) as usize).min(n - 1)
}

pub fn precision(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = face_theme(&env.th);
    let face = th.clone();
    with_theme(ui, &face, |ui| {
        parts::faceplate(ui, &th, "Precision Filter", "", PREC_W, |ui| {
            let design = pick(fx, "design", DESIGNS.len());
            let mode = pick(fx, "mode", MODES.len());
            let order = pick(fx, "order", ORDERS.len());
            precision_top(ui, fx, &th, mode, order);
            ui.add_space(GAP_S);
            precision_graph(ui, fx, env, &th, design, mode);
            ui.add_space(4.0);
            let lit = ink(&th, PREC_INK, 3.0);
            let slope = (order + 1) * 12;
            let line = format!(
                "{}  \u{b7}  {}  \u{b7}  {slope} dB/oct  \u{b7}  {}",
                tr(DESIGN_NAMES[design]),
                fx.ctl("mode")
                    .and_then(|c| c.choices.get(mode).cloned())
                    .unwrap_or_default(),
                if mode >= 2 {
                    let (a, b) = (fx.get("freq"), fx.get("freq2"));
                    format!("{} \u{2013} {}", hz_text(a.min(b)), hz_text(a.max(b)))
                } else {
                    hz_text(fx.get("freq"))
                }
            );
            centred_text(
                ui,
                PREC_W,
                RichText::new(line.to_uppercase())
                    .size(11.0)
                    .strong()
                    .extra_letter_spacing(1.5)
                    .color(c(lit)),
            );
            ui.add_space(GAP_S);
            precision_bottom(ui, fx, &th, design, mode);
        })
    });
}

/// Type and slope.
fn precision_top(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme, mode: usize, order: usize) {
    layout::groups(
        ui,
        th,
        PREC_W,
        &[(mark("Type"), 3.0), (mark("Slope (dB per octave)"), 2.0)],
        |ui, i| {
            if i == 0 {
                let names: Vec<String> = fx
                    .ctl("mode")
                    .map(|c| c.choices.clone())
                    .unwrap_or_default();
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                let mut cur = mode;
                if widgets::segmented(ui, &mut cur, &names, &[]).changed() {
                    fx.set("mode", cur as f64);
                }
            } else {
                let tips: Vec<String> = fx
                    .ctl("order")
                    .map(|c| c.choices.clone())
                    .unwrap_or_default();
                let tips: Vec<&str> = tips.iter().map(String::as_str).collect();
                let mut cur = order;
                if widgets::segmented(ui, &mut cur, &["12", "24", "36", "48"], &tips).changed() {
                    fx.set("order", cur as f64);
                }
            }
        },
    );
}

fn precision_graph(
    ui: &mut egui::Ui,
    fx: &mut Fx,
    env: &Env,
    th: &Theme,
    design: usize,
    mode: usize,
) {
    let stop = fx.get("stop");
    let floor = if design == 3 {
        -((stop + 18.0) / 12.0).ceil() * 12.0
    } else {
        -84.0
    };
    let (area, rect) = graph_area(ui, PREC_W, 210.0);
    let plot = Plot {
        rect: rect.shrink2(vec2(0.0, 4.0)),
        f_lo: 10.0,
        f_hi: HIGH,
        linear: false,
        y_lo: floor.max(-132.0),
        y_hi: 12.0,
    };
    let lit = ink(th, PREC_INK, 3.0);
    // The cutoff handles: drag across, double-click for the default.
    let keys: &[&str] = if mode >= 2 {
        &["freq", "freq2"]
    } else {
        &["freq"]
    };
    let mut hot: Option<usize> = None;
    for (n, key) in keys.iter().enumerate() {
        let x = plot.x(fx.get(key));
        let r = ui.interact(
            Rect::from_x_y_ranges(x - 7.0..=x + 7.0, plot.rect.y_range()),
            fx.uid.with(("prec-edge", n)),
            Sense::click_and_drag(),
        );
        if r.dragged() {
            if let Some(q) = r.interact_pointer_pos() {
                fx.set_live(key, plot.hz(q.x).round());
            }
        }
        if r.drag_stopped() {
            fx.released = true;
        }
        if r.double_clicked() {
            if let Some(d) = fx.ctl(key).map(|c| c.default) {
                fx.set(key, d);
            }
        }
        if r.hovered() || r.dragged() {
            hot = Some(n);
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
    }

    let p = ui.painter_at(area);
    let mut levels = vec![12.0, 0.0];
    let mut d = -12.0;
    while d >= plot.y_lo + 1.0 {
        levels.push(d);
        d -= if plot.y_lo < -100.0 { 24.0 } else { 12.0 };
    }
    grid(
        &p,
        &plot,
        th,
        &[
            10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0,
        ],
        &levels,
    );
    // The ripple band for the designs that have one.
    if design == 1 || design == 3 {
        let rip = fx.get("ripple");
        let (a, b) = if design == 1 { (0.0, rip) } else { (-rip, 0.0) };
        p.rect_filled(
            Rect::from_x_y_ranges(plot.rect.x_range(), plot.y(b)..=plot.y(a)),
            0.0,
            ca(lit, 40),
        );
    }
    // The stopband floor of the elliptic design.
    if design == 3 {
        let y = plot.y(-stop);
        p.add(Shape::dashed_line(
            &[pos2(plot.rect.left(), y), pos2(plot.rect.right(), y)],
            Stroke::new(1.0_f32, ca(lit, 170)),
            5.0,
            3.0,
        ));
        caption(
            &p,
            pos2(plot.rect.right() - 6.0, y - 3.0),
            Align2::RIGHT_BOTTOM,
            tr("Stopband floor"),
            ca(lit, 220),
        );
    }
    let curve = sampled(ui, fx, env, 420, 10.0, HIGH);
    let pts = points(&plot, &curve);
    lit_under(&p, &plot, &pts, ca(lit, 70));
    stroke(&p, th, &pts, lit, 2.0);
    // The handles.
    for (n, key) in keys.iter().enumerate() {
        let hz = fx.get(key);
        let x = plot.x(hz);
        let on = hot == Some(n);
        p.add(Shape::dashed_line(
            &[pos2(x, plot.rect.top() + 12.0), pos2(x, plot.rect.bottom())],
            Stroke::new(1.0_f32, ca(th.text, if on { 200 } else { 110 })),
            3.0,
            3.0,
        ));
        let top = plot.rect.top() + 1.0;
        let tri = vec![pos2(x - 6.0, top), pos2(x + 6.0, top), pos2(x, top + 10.0)];
        p.add(Shape::convex_polygon(
            tri,
            if on { c(lit) } else { c(th.text) },
            Stroke::new(1.0_f32, Color32::from_black_alpha(140)),
        ));
        let right = x < plot.rect.right() - 70.0;
        p.text(
            pos2(if right { x + 8.0 } else { x - 8.0 }, top + 2.0),
            if right {
                Align2::LEFT_TOP
            } else {
                Align2::RIGHT_TOP
            },
            hz_text(hz),
            FontId::proportional(10.5),
            if on { c(lit) } else { c(th.text) },
        );
    }
}

/// A small sketch of a design's low-pass shape in `r`.
fn sketch(p: &egui::Painter, r: Rect, design: usize, col: Color32) {
    let n = 40;
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            // 0 = flat top, 1 = floor.
            let knee = 0.55;
            let v = match design {
                0 => {
                    let x = ((t - knee) / 0.3).max(0.0);
                    (x * x).min(1.0) * 0.95
                }
                1 => {
                    if t < knee {
                        0.08 * (1.0 - (t / knee * 9.0).cos()) * 0.5
                    } else {
                        ((t - knee) / 0.18).min(1.0) * 0.95
                    }
                }
                2 => {
                    let x = ((t - 0.3) / 0.7).max(0.0);
                    (x.powf(1.3)).min(1.0) * 0.8
                }
                _ => {
                    if t < knee {
                        0.1 * (1.0 - (t / knee * 9.42).cos()) * 0.5
                    } else if t < knee + 0.08 {
                        (t - knee) / 0.08 * 0.95
                    } else {
                        0.95 - 0.18 * ((t - knee - 0.08) / 0.37 * 6.28).sin().abs()
                    }
                }
            };
            pos2(r.left() + t * r.width(), r.top() + v * r.height())
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(1.5_f32, col)));
}

/// The design cards and the dials.
fn precision_bottom(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme, design: usize, mode: usize) {
    let lit = ink(th, PREC_INK, 3.0);
    layout::groups(
        ui,
        th,
        PREC_W,
        &[(mark("Design"), 6.0), (mark("Shape"), 5.0)],
        |ui, i| {
            if i == 0 {
                let tips: Vec<String> = fx
                    .ctl("design")
                    .map(|c| c.choices.clone())
                    .unwrap_or_default();
                let cw = ((ui.available_width() - 6.0) / 2.0).floor().max(120.0);
                let chh = 40.0;
                let gap = 6.0;
                let (grid_r, _) =
                    ui.allocate_exact_size(vec2(cw * 2.0 + gap, chh * 2.0 + gap), Sense::hover());
                let square = th.bevel.is_some();
                for d in 0..4 {
                    let card = Rect::from_min_size(
                        grid_r.min
                            + vec2((d % 2) as f32 * (cw + gap), (d / 2) as f32 * (chh + gap)),
                        vec2(cw, chh),
                    );
                    let mut r = ui.interact(card, fx.uid.with(("design-card", d)), Sense::click());
                    if let Some(t) = tips.get(d) {
                        r = r.on_hover_text(t.as_str());
                    }
                    if r.clicked() {
                        fx.set("design", d as f64);
                    }
                    let on = d == design;
                    let p = ui.painter();
                    let rr = if square { 0.0 } else { 4.0 };
                    p.rect_filled(
                        card,
                        rr,
                        if on {
                            ca(lit, 40)
                        } else if r.hovered() {
                            lerp(th.wave_background, th.text, 0.08)
                        } else {
                            c(th.wave_background)
                        },
                    );
                    p.rect_stroke(
                        card,
                        rr,
                        Stroke::new(
                            if on { 1.5_f32 } else { 1.0 },
                            if on { c(lit) } else { ca(th.border, 200) },
                        ),
                    );
                    let sk = Rect::from_min_size(
                        pos2(card.left() + 7.0, card.top() + 9.0),
                        vec2(26.0, chh - 18.0),
                    );
                    sketch(p, sk, d, if on { c(lit) } else { c(th.text_dim) });
                    let room = card.right() - sk.right() - 12.0;
                    fit_text(
                        p,
                        pos2(sk.right() + 7.0, card.top() + 7.0),
                        Align2::LEFT_TOP,
                        tr(DESIGN_NAMES[d]),
                        12.0,
                        room,
                        if on {
                            c(th.text)
                        } else {
                            lerp(th.text, th.text_dim, 0.4)
                        },
                    );
                    fit_text(
                        p,
                        pos2(sk.right() + 7.0, card.bottom() - 6.0),
                        Align2::LEFT_BOTTOM,
                        tr(DESIGN_TRAITS[d]),
                        9.5,
                        room,
                        c(th.text_dim),
                    );
                }
            } else {
                let band = mode >= 2;
                let uses = [true, band, design == 1 || design == 3, design == 3];
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (k, used) in uses.iter().enumerate() {
                        ui.scope(|ui| {
                            if !used {
                                ui.multiply_opacity(0.4);
                            }
                            match k {
                                0 if band => fx.knob(ui, "freq", KNOB, "Edge 1", &[]),
                                0 => fx.knob(ui, "freq", KNOB, "Cutoff", &[]),
                                1 => fx.knob(ui, "freq2", KNOB, "Edge 2", &[]),
                                2 => fx.knob(ui, "ripple", KNOB, "Ripple", &[]),
                                _ => fx.knob(ui, "stop", KNOB, "Stopband", &[]),
                            }
                        });
                    }
                });
            }
        },
    );
}

// ------------------------------------------------------------ Hum Cut

const HUM_W: f32 = 580.0;
/// The mains lamp's colour.
const HUM_INK: Rgb = [0xff, 0xae, 0x3a];
/// The close-up's range.
const HUM_HI: f64 = 1000.0;

fn hum_base(fx: &Fx) -> f64 {
    if fx.get("mains").round() as i64 == 1 {
        50.0
    } else {
        60.0
    }
}

fn hum_count(fx: &Fx) -> usize {
    fx.get("harmonics").round().clamp(1.0, 10.0) as usize
}

pub fn hum(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = face_theme(&env.th);
    let face = th.clone();
    with_theme(ui, &face, |ui| {
        parts::faceplate(
            ui,
            &th,
            "Hum Cut",
            "mains hum and its overtones",
            HUM_W,
            |ui| {
                hum_graph(ui, fx, env, &th);
                ui.add_space(GAP);
                hum_controls(ui, fx, &th);
            },
        )
    });
}

fn hum_graph(ui: &mut egui::Ui, fx: &mut Fx, env: &Env, th: &Theme) {
    let (area, rect) = graph_area(ui, HUM_W, 190.0);
    let plot = Plot {
        rect: rect.shrink2(vec2(0.0, 4.0)),
        f_lo: LOW,
        f_hi: HUM_HI,
        linear: false,
        y_lo: -54.0,
        y_hi: 15.0,
    };
    let lamp = ink(th, HUM_INK, 3.0);
    let p = ui.painter_at(area);
    grid(
        &p,
        &plot,
        th,
        &[20.0, 30.0, 50.0, 100.0, 200.0, 300.0, 500.0, 1000.0],
        &[0.0, -12.0, -24.0, -36.0, -48.0],
    );
    let curve = sampled(ui, fx, env, 500, LOW, HUM_HI);
    let pts = points(&plot, &curve);
    carve(&p, &plot, &pts, ca(lamp, 70), ca(lamp, 70));
    stroke(&p, th, &pts, lamp, 1.6);
    // Each tooth's frequency over it, above the 0 dB line.
    let base = hum_base(fx);
    let mut last = f32::NEG_INFINITY;
    for k in 1..=hum_count(fx) {
        let f = base * k as f64;
        if f > HUM_HI {
            break;
        }
        let x = plot.x(f);
        let top = plot.rect.top() + 4.0;
        // Where the teeth crowd together, only every other one is named.
        if x - last >= 26.0 {
            p.text(
                pos2(x, top),
                Align2::CENTER_TOP,
                format!("{}", f.round()),
                FontId::proportional(9.5),
                c(th.text),
            );
            last = x;
        }
        p.line_segment(
            [pos2(x, top + 13.0), pos2(x, plot.y(0.0) - 3.0)],
            Stroke::new(1.0_f32, ca(lamp, 120)),
        );
    }
}

fn hum_controls(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme) {
    let lamp = ink(th, HUM_INK, 3.0);
    layout::groups_min(
        ui,
        th,
        HUM_W,
        &[
            (mark("Mains"), 2.0),
            (mark("Overtones"), 4.2),
            (mark("Narrowness"), 1.4),
        ],
        96.0,
        |ui, i| match i {
            0 => {
                let cur = fx.get("mains").round() as usize;
                for (k, (hz, place)) in [
                    ("60 Hz", mark("Americas")),
                    ("50 Hz", mark("Most other places")),
                ]
                .iter()
                .enumerate()
                {
                    let (r, resp) = ui.allocate_exact_size(vec2(118.0, 30.0), Sense::click());
                    let resp = resp.on_hover_text(
                        fx.ctl("mains")
                            .and_then(|c| c.choices.get(k).cloned())
                            .unwrap_or_default(),
                    );
                    if resp.clicked() {
                        fx.set("mains", k as f64);
                    }
                    let on = cur == k;
                    let p = ui.painter();
                    let rr = if th.bevel.is_some() { 0.0 } else { 4.0 };
                    p.rect_filled(
                        r,
                        rr,
                        if on {
                            ca(lamp, 45)
                        } else if resp.hovered() {
                            lerp(th.wave_background, th.text, 0.08)
                        } else {
                            c(th.wave_background)
                        },
                    );
                    p.rect_stroke(
                        r,
                        rr,
                        Stroke::new(1.0_f32, if on { c(lamp) } else { ca(th.border, 200) }),
                    );
                    let led = pos2(r.left() + 10.0, r.center().y);
                    p.circle_filled(led, 4.0, if on { c(lamp) } else { ca(th.text_dim, 90) });
                    if on && th.glow > 0.0 {
                        p.circle_filled(led, 7.0, ca(lamp, (50.0 * th.glow) as u8));
                    }
                    p.text(
                        pos2(r.left() + 20.0, r.top() + 3.0),
                        Align2::LEFT_TOP,
                        *hz,
                        FontId::proportional(12.5),
                        if on { c(th.text) } else { c(th.text_dim) },
                    );
                    p.text(
                        pos2(r.left() + 20.0, r.bottom() - 3.0),
                        Align2::LEFT_BOTTOM,
                        tr(place),
                        FontId::proportional(9.0),
                        if on { c(th.text) } else { c(th.text_dim) },
                    );
                    ui.add_space(2.0);
                }
            }
            1 => {
                let n = hum_count(fx);
                let base = hum_base(fx);
                let cell = 27.0;
                let (strip, _) = ui.allocate_exact_size(vec2(cell * 10.0, 40.0), Sense::hover());
                for k in 1..=10usize {
                    let r = Rect::from_min_size(
                        pos2(strip.left() + (k - 1) as f32 * cell, strip.top()),
                        vec2(cell, 40.0),
                    );
                    let resp = ui.interact(r, fx.uid.with(("hum-lamp", k)), Sense::click());
                    if resp.double_clicked() {
                        if let Some(d) = fx.ctl("harmonics").map(|c| c.default) {
                            fx.set("harmonics", d);
                        }
                    } else if resp.clicked() {
                        fx.set("harmonics", k as f64);
                    }
                    let on = k <= n;
                    let p = ui.painter();
                    let bulb = Rect::from_center_size(
                        pos2(r.center().x, r.top() + 10.0),
                        vec2(cell - 7.0, 16.0),
                    );
                    let rr = if th.bevel.is_some() { 0.0 } else { 3.0 };
                    p.rect_filled(
                        bulb,
                        rr,
                        if on {
                            c(lamp)
                        } else if resp.hovered() {
                            ca(lamp, 70)
                        } else {
                            c(th.wave_background)
                        },
                    );
                    p.rect_stroke(
                        bulb,
                        rr,
                        Stroke::new(1.0_f32, if on { c(lamp) } else { ca(th.border, 200) }),
                    );
                    p.text(
                        bulb.center(),
                        Align2::CENTER_CENTER,
                        format!("{k}"),
                        FontId::proportional(9.5),
                        if on { text_on(c(lamp)) } else { c(th.text_dim) },
                    );
                    p.text(
                        pos2(r.center().x, r.bottom() - 1.0),
                        Align2::CENTER_BOTTOM,
                        format!("{}", (base * k as f64).round()),
                        FontId::proportional(8.5),
                        if on { c(th.text) } else { c(th.text_dim) },
                    );
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        RichText::new(tr("Cut up to"))
                            .size(11.0)
                            .color(c(th.text_dim)),
                    );
                    vbox(ui, fx, "harmonics", 44.0);
                    ui.label(
                        RichText::new(format!("= {}", hz_text(base * n as f64)))
                            .size(11.0)
                            .color(c(th.text_dim)),
                    );
                });
            }
            _ => fx.knob(ui, "q", KNOB, "", &[]),
        },
    );
}

// ------------------------------------------------------------ Curve EQ

const CURVE_W: f32 = 620.0;
/// Boosts and cuts.
const BOOST_INK: Rgb = [0xff, 0x9f, 0x5a];
const CUT_INK: Rgb = [0x7a, 0xa8, 0xff];
const LINE_INK: Rgb = [0xd9, 0x8c, 0xff];

pub fn curve_eq(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = face_theme(&env.th);
    let face = th.clone();
    with_theme(ui, &face, |ui| {
        parts::faceplate(
            ui,
            &th,
            "Curve EQ",
            "eight points, a smooth curve through them",
            CURVE_W,
            |ui| {
                curve_graph(ui, fx, env, &th);
                ui.add_space(GAP);
                curve_strip(ui, fx, &th);
                ui.add_space(GAP_S);
                ui.allocate_ui_with_layout(
                    vec2(CURVE_W, 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(CURVE_W);
                        ui.label(
                            RichText::new(tr(
                                "Drag a point: across for its frequency, up and down for its gain.",
                            ))
                            .size(10.5)
                            .color(c(th.text_dim)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let flat = GAIN_KEYS.iter().all(|k| fx.get(k).abs() < 1e-6);
                            let spread = FREQ_KEYS
                                .iter()
                                .zip(START)
                                .all(|(k, f)| (fx.get(k) - f).abs() < 0.5);
                            let r = ui
                                .add_enabled_ui(!spread, |ui| widgets::button(ui, "Spread", false));
                            if r.inner
                                .on_hover_text(tr("Every point back to its starting frequency"))
                                .clicked()
                            {
                                for (k, f) in FREQ_KEYS.iter().zip(START) {
                                    fx.set(k, f);
                                }
                            }
                            let r =
                                ui.add_enabled_ui(!flat, |ui| widgets::button(ui, "Flat", false));
                            if r.inner
                                .on_hover_text(tr("Every point back to 0 dB"))
                                .clicked()
                            {
                                for k in GAIN_KEYS {
                                    fx.set(k, 0.0);
                                }
                            }
                        });
                    },
                );
            },
        )
    });
}

fn curve_graph(ui: &mut egui::Ui, fx: &mut Fx, env: &Env, th: &Theme) {
    let (area, rect) = graph_area(ui, CURVE_W, 240.0);
    let plot = Plot {
        rect: rect.shrink2(vec2(0.0, 8.0)),
        f_lo: LOW,
        f_hi: HIGH,
        linear: false,
        y_lo: -42.0,
        y_hi: 24.0,
    };
    let line = ink(th, LINE_INK, 3.0);
    let boost = ink(th, BOOST_INK, 2.0);
    let cut = ink(th, CUT_INK, 2.0);
    // Drag before drawing so the curve follows.
    let mut grabbed: Option<usize> = None;
    let mut pointed: Option<usize> = None;
    for (n, (fk, gk)) in FREQ_KEYS.iter().zip(GAIN_KEYS.iter()).enumerate().rev() {
        let spot = pos2(plot.x(fx.get(fk)), plot.y(fx.get(gk)));
        let r = ui.interact(
            Rect::from_center_size(spot, vec2(18.0, 18.0)),
            fx.uid.with(("curve-point", n)),
            Sense::click_and_drag(),
        );
        if r.dragged() {
            if let Some(q) = r.interact_pointer_pos() {
                fx.set_live(fk, plot.hz(q.x).round());
                fx.set_live(gk, (plot.value(q.y) * 10.0).round() / 10.0);
            }
            grabbed = Some(n);
        } else if r.hovered() && pointed.is_none() {
            pointed = Some(n);
        }
        if r.double_clicked() {
            fx.set(gk, 0.0);
        }
        if r.drag_stopped() {
            fx.released = true;
        }
    }

    let p = ui.painter_at(area);
    grid(
        &p,
        &plot,
        th,
        &FULL_TICKS,
        &[24.0, 12.0, 0.0, -12.0, -24.0, -36.0],
    );
    let curve = sampled(ui, fx, env, 360, LOW, HIGH);
    let pts = points(&plot, &curve);
    carve(&p, &plot, &pts, ca(cut, 90), ca(boost, 90));
    stroke(&p, th, &pts, line, 2.2);
    let hot = grabbed.or(pointed);
    for (n, (fk, gk)) in FREQ_KEYS.iter().zip(GAIN_KEYS.iter()).enumerate() {
        let spot = pos2(plot.x(fx.get(fk)), plot.y(fx.get(gk)));
        let on = hot == Some(n);
        let rad = if on { 8.5 } else { 7.0 };
        if on {
            p.circle_filled(spot, rad, c(line));
        } else {
            p.circle_filled(spot, rad, c(th.wave_background));
        }
        p.circle_stroke(spot, rad, Stroke::new(1.5_f32, c(line)));
        p.text(
            spot,
            Align2::CENTER_CENTER,
            format!("{}", n + 1),
            FontId::proportional(9.5),
            if on { text_on(c(line)) } else { c(th.text) },
        );
    }
    if let Some(n) = hot {
        let hz = fx.get(FREQ_KEYS[n]);
        let db = fx.get(GAIN_KEYS[n]);
        let text = format!(
            "{} \u{b7} {} \u{b7} {db:+.1} dB",
            crate::i18n::fill(tr("Point {0}"), &[&(n + 1)]),
            hz_text(hz)
        );
        crate::graph::tag(&p, pos2(plot.x(hz), plot.y(db)), &text, th, plot.rect);
        ui.ctx().set_cursor_icon(if grabbed.is_some() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        });
    }
}

/// Each point's frequency and gain, in a recessed strip.
fn curve_strip(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme) {
    let line = ink(th, LINE_INK, 3.0);
    let head = 34.0;
    let n = FREQ_KEYS.len();
    let cw = (CURVE_W - head) / n as f32;
    let h = 72.0;
    let (r, _) = ui.allocate_exact_size(vec2(CURVE_W, h), Sense::hover());
    let p = ui.painter().clone();
    crate::graph::backdrop(&p, r, th);
    let rows = [r.top() + 12.0, r.top() + 34.0, r.top() + 56.0];
    for (y, t) in rows.iter().zip(["#", "Hz", "dB"]) {
        p.text(
            pos2(r.left() + head - 8.0, *y),
            Align2::RIGHT_CENTER,
            t,
            FontId::proportional(9.5),
            c(th.text_dim),
        );
    }
    for i in 0..n {
        let x0 = r.left() + head + i as f32 * cw;
        if i > 0 {
            p.line_segment(
                [pos2(x0, r.top() + 4.0), pos2(x0, r.bottom() - 4.0)],
                Stroke::new(1.0_f32, ca(th.grid, 60)),
            );
        }
        let g = fx.get(GAIN_KEYS[i]);
        let badge = pos2(x0 + cw / 2.0, rows[0]);
        let col = if g > 0.05 {
            ink(th, BOOST_INK, 2.0)
        } else if g < -0.05 {
            ink(th, CUT_INK, 2.0)
        } else {
            line
        };
        p.circle_stroke(badge, 7.0, Stroke::new(1.3_f32, c(col)));
        p.text(
            badge,
            Align2::CENTER_CENTER,
            format!("{}", i + 1),
            FontId::proportional(9.5),
            c(th.text),
        );
        for (row, key) in [(1, FREQ_KEYS[i]), (2, GAIN_KEYS[i])] {
            let cell = Rect::from_center_size(pos2(x0 + cw / 2.0, rows[row]), vec2(cw - 8.0, 18.0));
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("curve-cell", i, row))
                    .max_rect(cell)
                    .layout(egui::Layout::top_down(egui::Align::Center)),
            );
            vbox(&mut child, fx, key, cell.width());
        }
    }
}

// ------------------------------------------------------------ DC Offset Fix

const DC_W: f32 = 360.0;
const DC_INK: Rgb = [0x6c, 0xd6, 0x8f];

pub fn dc_offset(ui: &mut egui::Ui, _fx: &mut Fx, env: &Env) {
    let th = face_theme(&env.th);
    let face = th.clone();
    with_theme(ui, &face, |ui| {
        parts::faceplate(
            ui,
            &th,
            "DC Offset Fix",
            "back to the centre line",
            DC_W,
            |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(DC_W, 110.0), Sense::hover());
                let p = ui.painter_at(r);
                crate::graph::backdrop(&p, r, &th);
                let good = ink(&th, DC_INK, 3.0);
                let dim = c(th.text_dim);
                let mid = r.center().y + 10.0;
                let amp = 22.0;
                let half = (r.width() - 40.0) / 2.0;
                let left =
                    Rect::from_min_size(pos2(r.left() + 10.0, r.top()), vec2(half, r.height()));
                let right = Rect::from_min_size(
                    pos2(r.right() - 10.0 - half, r.top()),
                    vec2(half, r.height()),
                );
                for side in [left, right] {
                    p.line_segment(
                        [pos2(side.left(), mid), pos2(side.right(), mid)],
                        Stroke::new(1.0_f32, ca(th.grid, 150)),
                    );
                }
                let wave = |side: Rect, lift: f32| -> Vec<Pos2> {
                    (0..=80)
                        .map(|i| {
                            let t = i as f32 / 80.0;
                            pos2(
                                side.left() + t * side.width(),
                                mid - lift - amp * (t * std::f32::consts::TAU * 2.0).sin(),
                            )
                        })
                        .collect()
                };
                let lift = 14.0;
                p.add(Shape::dashed_line(
                    &[
                        pos2(left.left(), mid - lift),
                        pos2(left.right(), mid - lift),
                    ],
                    Stroke::new(1.0_f32, ca(th.text, 120)),
                    3.0,
                    3.0,
                ));
                p.add(Shape::line(wave(left, lift), Stroke::new(1.6_f32, dim)));
                stroke(&p, &th, &wave(right, 0.0), good, 1.8);
                // The arrow between.
                let ax = r.center().x;
                p.add(Shape::convex_polygon(
                    vec![
                        pos2(ax - 5.0, mid - 7.0),
                        pos2(ax + 6.0, mid),
                        pos2(ax - 5.0, mid + 7.0),
                    ],
                    c(good),
                    Stroke::NONE,
                ));
                caption(
                    &p,
                    pos2(left.center().x, r.top() + 6.0),
                    Align2::CENTER_TOP,
                    tr("Before"),
                    dim,
                );
                caption(
                    &p,
                    pos2(right.center().x, r.top() + 6.0),
                    Align2::CENTER_TOP,
                    tr("After"),
                    c(good),
                );
                ui.add_space(GAP_S);
                let chips = [
                    (mark("Below 5 Hz"), mark("removed")),
                    (mark("Above 5 Hz"), mark("untouched")),
                    (mark("Settings"), mark("none needed")),
                ];
                layout::cells(ui, DC_W, chips.len(), |ui, i| {
                    let (a, b) = chips[i];
                    ui.vertical_centered(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            RichText::new(tr(a).to_uppercase())
                                .size(9.5)
                                .extra_letter_spacing(1.2)
                                .color(c(th.text_dim)),
                        );
                        ui.label(RichText::new(tr(b)).size(12.5).color(if i == 0 {
                            c(good)
                        } else {
                            c(th.text)
                        }));
                    });
                });
                ui.add_space(GAP_S);
                layout::note(
            ui,
            DC_W,
            RichText::new(tr(
                "Takes out any constant offset so the wave sits on the centre line, and leaves the sound as it was.",
            ))
            .size(11.0)
            .color(c(th.text_dim)),
        );
            },
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hz_reads_as_audiform_wrote_it() {
        assert_eq!(hz_text(940.4), "940 Hz");
        assert_eq!(hz_text(1000.0), "1 kHz");
        assert_eq!(hz_text(1250.0), "1.25 kHz");
        assert_eq!(hz_text(12_500.0), "12.5 kHz");
    }

    #[test]
    fn ticks_read_short() {
        assert_eq!(tick_text(50.0), "50");
        assert_eq!(tick_text(1000.0), "1k");
        assert_eq!(tick_text(20_000.0), "20k");
    }

    #[test]
    fn labels_read_on_their_fills() {
        assert_eq!(
            text_on(Color32::from_rgb(0xe6, 0xd3, 0x3c)),
            Color32::from_gray(16)
        );
        assert_eq!(text_on(Color32::from_rgb(0x20, 0x20, 0x60)), Color32::WHITE);
    }
}
