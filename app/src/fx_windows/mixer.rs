// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Channel Mixer's window: a patch bay. On the left, the routing
//! drawn as cords from the two inputs to the two outputs, each as thick
//! and as bright as the share it carries (a ghost when off), in a second
//! colour with a Ø where its polarity is flipped; while playing, the
//! jacks light with the levels and light runs along the cords. On the
//! right, the same four routes as a matrix: one row per output, one
//! column per input. Each cell fills to its share: drag it up or right
//! for more (Ctrl or Shift for fine moves), turn the wheel over it,
//! double-click it for its default; its value box takes a typed value
//! and the Ø key beside it flips that route's polarity. The title line
//! names what the settings do (straight through, swapped, mono...).

use egui::{
    pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke,
};

use super::layout::{GAP, GAP_S};
use super::parts;
use super::space::{self, Look};
use super::{Env, Fx};
use crate::i18n::tr;
use crate::theme::{c, ca, lerp, Theme};
use crate::widgets;

/// Slate with an electric-blue light: a patch bay's jack field.
const LOOK: Look = Look {
    face: [0x1a, 0x21, 0x2c],
    face2: [0x0d, 0x11, 0x18],
    ink: [0xe4, 0xee, 0xfa],
    glow: [0x58, 0xb4, 0xff],
};

/// The sides: key letter and the letter shown.
const SIDES: [(&str, &str); 2] = [("l", "L"), ("r", "R")];

/// The face's width inside the plate.
const FACE_W: f32 = 452.0;
/// The cords' picture.
const DIAG_W: f32 = 132.0;
/// The row names' column.
const NAME_W: f32 = 40.0;
/// The column heads' height.
const HEAD_H: f32 = 34.0;
/// A cell: its pad and the strip under it (value box and Ø key).
const PAD_H: f32 = 60.0;
const STRIP_H: f32 = 22.0;
const CELL_GAP: f32 = 8.0;

/// The amount key for output `out` from input `inp` ("lr": left from right).
fn amount_key(out: &str, inp: &str) -> String {
    format!("{out}{inp}")
}

fn invert_key(out: &str, inp: &str) -> String {
    format!("{out}{inp}_inv")
}

/// A share (0..100 %) as gain in dB; "off" at nothing.
fn db_text(v: f64) -> String {
    if v < 0.5 {
        tr("off").into()
    } else {
        let db = 20.0 * (v / 100.0).log10();
        if db.abs() < 0.05 {
            "0.0 dB".into()
        } else {
            format!("{db:.1} dB")
        }
    }
}

/// What the routes do, in a few words: `m[out][in]` shares, `flip[out][in]`.
fn summary(m: [[f64; 2]; 2], flip: [[bool; 2]; 2]) -> &'static str {
    let is =
        |want: [[f64; 2]; 2]| (0..2).all(|o| (0..2).all(|i| (m[o][i] - want[o][i]).abs() < 0.5));
    let any_flip = flip.iter().flatten().any(|&f| f);
    let what = if is([[100.0, 0.0], [0.0, 100.0]]) {
        crate::i18n::mark("Straight through")
    } else if is([[0.0, 100.0], [100.0, 0.0]]) {
        crate::i18n::mark("Left and right swapped")
    } else if is([[50.0, 50.0], [50.0, 50.0]]) {
        if flip == [[false, false], [true, false]] || flip == [[false, true], [false, false]] {
            // One side's sum turned into the difference: mid and side.
            return crate::i18n::mark("Mid and side");
        }
        crate::i18n::mark("Folded to mono")
    } else if is([[100.0, 0.0], [100.0, 0.0]]) {
        crate::i18n::mark("Left on both sides")
    } else if is([[0.0, 100.0], [0.0, 100.0]]) {
        crate::i18n::mark("Right on both sides")
    } else if m.iter().flatten().all(|v| *v < 0.5) {
        crate::i18n::mark("Silent")
    } else {
        crate::i18n::mark("A mix of your own")
    };
    if any_flip && what == "Straight through" {
        return crate::i18n::mark("Straight through, polarity flipped");
    }
    what
}

/// The colour of a route whose polarity is flipped: a hot orange against
/// the blue, dark enough to read on a light theme.
fn flip_col(th: &Theme) -> Color32 {
    let ground = crate::theme::rgb(super::width::glass(th, LOOK.face2, 0.2));
    c(crate::theme::readable(
        &[ground],
        &[
            if th.dark {
                [0xff, 0xa4, 0x4a]
            } else {
                [0xb4, 0x56, 0x00]
            },
            [0xff, 0xa4, 0x4a],
            [0xb4, 0x56, 0x00],
        ],
        3.0,
    ))
}

pub fn panel(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = space::tinted(&env.th, &LOOK);
    let w = FACE_W.max(super::layout::MIN_W);
    space::with_theme(ui, &th, |ui| {
        space::plate(ui, &th, w, |ui| {
            let mut m = [[0.0; 2]; 2];
            let mut flip = [[false; 2]; 2];
            for (o, (out, _)) in SIDES.iter().enumerate() {
                for (i, (inp, _)) in SIDES.iter().enumerate() {
                    m[o][i] = fx.get(&amount_key(out, inp));
                    flip[o][i] = fx.on(&invert_key(out, inp));
                }
            }
            // The title and what the routes do.
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr("Channel Mixer").to_uppercase())
                        .size(14.0)
                        .strong()
                        .extra_letter_spacing(1.6)
                        .color(c(th.accent)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(tr(summary(m, flip)))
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

            let h = HEAD_H + 2.0 * (PAD_H + STRIP_H) + CELL_GAP;
            let (area, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            let row_y = |o: usize| area.top() + HEAD_H + o as f32 * (PAD_H + STRIP_H + CELL_GAP);
            let diag = Rect::from_min_size(area.min, vec2(DIAG_W, h));
            let grid_x = diag.right() + GAP;
            let cell_w = (area.right() - grid_x - NAME_W - CELL_GAP) / 2.0;
            let col_x = |i: usize| grid_x + NAME_W + i as f32 * (cell_w + CELL_GAP);

            cords(ui, env, &th, diag, |o| row_y(o) + PAD_H / 2.0, m, flip);

            let p = ui.painter().clone();
            // The column heads: the inputs.
            for (i, (_, name)) in SIDES.iter().enumerate() {
                let x = col_x(i) + cell_w / 2.0;
                p.text(
                    pos2(x, area.top() + 1.0),
                    Align2::CENTER_TOP,
                    tr("Input").to_uppercase(),
                    FontId::proportional(9.0),
                    c(th.text_dim),
                );
                p.text(
                    pos2(x, area.top() + 12.0),
                    Align2::CENTER_TOP,
                    *name,
                    FontId::proportional(17.0),
                    c(th.text),
                );
            }
            for (o, (out, oname)) in SIDES.iter().enumerate() {
                let y = row_y(o);
                // The row's name: the output.
                p.text(
                    pos2(grid_x + NAME_W / 2.0 - 2.0, y + PAD_H / 2.0 - 4.0),
                    Align2::CENTER_CENTER,
                    *oname,
                    FontId::proportional(17.0),
                    c(th.text),
                );
                p.text(
                    pos2(grid_x + NAME_W / 2.0 - 2.0, y + PAD_H / 2.0 + 11.0),
                    Align2::CENTER_CENTER,
                    tr("Output").to_uppercase(),
                    FontId::proportional(8.5),
                    c(th.text_dim),
                );
                for (i, (inp, _)) in SIDES.iter().enumerate() {
                    let pad_r = Rect::from_min_size(pos2(col_x(i), y), vec2(cell_w, PAD_H));
                    let strip = Rect::from_min_size(
                        pos2(col_x(i), pad_r.bottom() + 3.0),
                        vec2(cell_w, STRIP_H - 3.0),
                    );
                    cell(ui, fx, &th, pad_r, strip, out, inp);
                }
            }
            ui.add_space(2.0);
        });
    });
}

/// The routes as cords from the inputs (left) to the outputs (right):
/// thick and bright with their share, flipped ones in their own colour.
fn cords(
    ui: &mut egui::Ui,
    env: &Env,
    th: &Theme,
    r: Rect,
    jack_y: impl Fn(usize) -> f32,
    m: [[f64; 2]; 2],
    flip: [[bool; 2]; 2],
) {
    let p = ui.painter_at(r.expand(4.0));
    // The heads over the jacks sit on the face, not in the well.
    let head_col = c(th.text_dim);
    let well_col = super::width::glass(th, LOOK.face2, 0.25);
    let th = &super::width::on_ground(th, well_col, LOOK.glow);
    let square = th.bevel.is_some();
    let round = Rounding::same(if square { 0.0 } else { 5.0 });
    let well = Rect::from_min_max(pos2(r.left(), r.top() + HEAD_H - 6.0), r.max);
    p.rect_filled(well, round, well_col);
    if square {
        crate::skin::bevel(&p, well, th, true);
    } else {
        p.rect_stroke(well, round, Stroke::new(1.0_f32, ca(th.border, 200)));
    }
    let x0 = well.left() + 20.0;
    let x1 = well.right() - 20.0;
    // The heads over the jacks.
    let font = FontId::proportional(9.0);
    p.text(
        pos2(well.left() + 4.0, r.top() + 12.0),
        Align2::LEFT_TOP,
        tr("Input").to_uppercase(),
        font.clone(),
        head_col,
    );
    p.text(
        pos2(well.right() - 4.0, r.top() + 12.0),
        Align2::RIGHT_TOP,
        tr("Output").to_uppercase(),
        font,
        head_col,
    );
    let lit = c(th.accent);
    let cold = flip_col(th);
    let ys = [jack_y(0), jack_y(1)];
    let t_now = ui.input(|i| i.time) as f32;
    let flowing = env.playing && env.levels.is_some();
    // Quiet routes first, so the loud ones lie on top.
    let mut order: Vec<(usize, usize)> = (0..2).flat_map(|o| (0..2).map(move |i| (o, i))).collect();
    order.sort_by(|a, b| m[a.0][a.1].total_cmp(&m[b.0][b.1]));
    for (o, i) in order {
        let share = (m[o][i] / 100.0).clamp(0.0, 1.0) as f32;
        let a = pos2(x0 + 7.0, ys[i]);
        let b = pos2(x1 - 7.0, ys[o]);
        let pts = cord_pts(a, b);
        let col = if flip[o][i] { cold } else { lit };
        if share < 0.005 {
            // Off: a faint dotted ghost of the route.
            for q in pts.iter().step_by(2) {
                p.circle_filled(*q, 1.0, ca(th.text_dim, 130));
            }
            continue;
        }
        let wdt = 1.2 + share * 4.8;
        // A dark sheath under the cord, then the cord.
        p.add(Shape::line(
            pts.clone(),
            Stroke::new(
                wdt + 2.0,
                Color32::from_black_alpha(if th.dark { 110 } else { 40 }),
            ),
        ));
        p.add(Shape::line(
            pts.clone(),
            Stroke::new(wdt, col.gamma_multiply(0.35 + 0.65 * share)),
        ));
        if flowing {
            // Light running along the cord, quicker the more it carries.
            let n = pts.len() as f32;
            for k in 0..3 {
                let f = ((t_now * (0.35 + 0.5 * share) + k as f32 / 3.0) % 1.0) * (n - 1.0);
                let q = pts[f as usize];
                p.circle_filled(
                    q,
                    wdt * 0.5 + 1.0,
                    lerp(parts_rgb(col), [255, 255, 255], 0.5),
                );
            }
        }
        if flip[o][i] {
            // The Ø badge, a little off the crossing so two never meet.
            let t = if o == i {
                0.5
            } else if o == 0 {
                0.32
            } else {
                0.68
            };
            let q = pts[((pts.len() - 1) as f32 * t) as usize];
            p.circle_filled(q, 7.5, well_col);
            p.circle_stroke(q, 7.5, Stroke::new(1.2_f32, cold));
            p.text(
                q,
                Align2::CENTER_CENTER,
                "Ø",
                FontId::proportional(10.0),
                cold,
            );
        }
    }
    if flowing {
        ui.ctx().request_repaint();
    }
    // The jacks, lit with the levels while playing.
    let (lvl_in, lvl_out) = env.levels.unwrap_or((0.0, 0.0));
    let glow = |v: f32| ((Env::db(v) + 48.0) / 48.0).clamp(0.0, 1.0) as f32;
    for (k, (_, name)) in SIDES.iter().enumerate() {
        for (x, lv, left) in [(x0, glow(lvl_in), true), (x1, glow(lvl_out), false)] {
            let q = pos2(x, ys[k]);
            if lv > 0.0 {
                p.circle_filled(q, 9.0 + 3.0 * lv, ca(th.accent, (lv * 70.0) as u8));
            }
            p.circle_filled(q, 7.5, lerp(th.panel_raised, th.text, 0.25));
            p.circle_stroke(q, 7.5, Stroke::new(1.0_f32, ca(th.border, 230)));
            p.circle_filled(q, 3.2, Color32::from_black_alpha(200));
            p.text(
                pos2(if left { x - 11.0 } else { x + 11.0 }, q.y),
                if left {
                    Align2::RIGHT_CENTER
                } else {
                    Align2::LEFT_CENTER
                },
                *name,
                FontId::proportional(10.0),
                c(th.text_dim),
            );
        }
    }
}

fn parts_rgb(col: Color32) -> crate::theme::Rgb {
    [col.r(), col.g(), col.b()]
}

/// A cord's points: an S from `a` to `b` that sags a little, as a cord
/// hung between two jacks does.
fn cord_pts(a: Pos2, b: Pos2) -> Vec<Pos2> {
    let dx = (b.x - a.x) * 0.5;
    let sag = 6.0;
    let c1 = pos2(a.x + dx, a.y + sag);
    let c2 = pos2(b.x - dx, b.y + sag);
    (0..=32)
        .map(|k| {
            let t = k as f32 / 32.0;
            let u = 1.0 - t;
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            pos2(
                w[0] * a.x + w[1] * c1.x + w[2] * c2.x + w[3] * b.x,
                w[0] * a.y + w[1] * c1.y + w[2] * c2.y + w[3] * b.y,
            )
        })
        .collect()
}

/// One route's cell: a pad that fills to its share, and under it the
/// value box and the Ø key.
fn cell(
    ui: &mut egui::Ui,
    fx: &mut Fx,
    th: &Theme,
    pad_r: Rect,
    strip: Rect,
    out: &str,
    inp: &str,
) {
    let key = amount_key(out, inp);
    let inv = invert_key(out, inp);
    let Some(ctl) = fx.ctl(&key).cloned() else {
        return;
    };
    let flipped = fx.on(&inv);
    let face_th = th;
    let pad_col = super::width::glass(th, LOOK.face2, 0.2);
    let th = &super::width::on_ground(th, pad_col, LOOK.glow);
    let id = fx.uid.with(("mixer-pad", &key));
    let resp = ui
        .interact(pad_r, id, Sense::click_and_drag())
        .on_hover_text(format!(
            "{}\n{}",
            tr(&ctl.name),
            tr("Drag up or right for more, down or left for less (Ctrl or Shift: fine); wheel; double-click for the default.")
        ));
    let v = fx.get(&key);
    let span = (ctl.max - ctl.min).max(1e-9);
    let acc_id = id.with("acc");
    if resp.double_clicked() {
        fx.set(&key, ctl.default);
    } else if resp.dragged() {
        let fine = ui.input(|i| i.modifiers.ctrl || i.modifiers.shift);
        let d = resp.drag_delta();
        let step = f64::from(d.x - d.y) / 150.0 * span * if fine { 0.1 } else { 1.0 };
        // Kept unrounded while dragging, so fine moves add up.
        let mut acc: f64 = ui.ctx().data(|dd| dd.get_temp(acc_id)).unwrap_or(v);
        acc = (acc + step).clamp(ctl.min, ctl.max);
        ui.ctx().data_mut(|dd| dd.insert_temp(acc_id, acc));
        fx.set_live(&key, acc.round());
    }
    if resp.drag_stopped() {
        ui.ctx().data_mut(|dd| dd.remove::<f64>(acc_id));
        fx.released = true;
    }
    if resp.hovered() && !resp.dragged() {
        let nv = widgets::wheel(ui, v, ctl.min, ctl.max, false);
        if (nv - v).abs() > 1e-9 {
            let nv = if nv > v { nv.ceil() } else { nv.floor() };
            fx.set(&key, nv);
        }
    }
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let v = fx.get(&key);
    let share = ((v - ctl.min) / span).clamp(0.0, 1.0) as f32;
    let col = if flipped { flip_col(th) } else { c(th.accent) };

    let p = ui.painter_at(pad_r.expand(1.0));
    let square = th.bevel.is_some();
    let round = Rounding::same(if square { 0.0 } else { 4.0 });
    p.rect_filled(pad_r, round, pad_col);
    // The fill, rising with the share.
    let top = pad_r.bottom() - pad_r.height() * share;
    if share > 0.0 {
        let fill = Rect::from_min_max(pos2(pad_r.left(), top), pad_r.max).shrink2(vec2(1.0, 0.0));
        p.add(Shape::mesh(parts::blend(
            fill,
            col.gamma_multiply(if th.dark { 0.55 } else { 0.45 }),
            col.gamma_multiply(0.12),
        )));
        p.line_segment(
            [pos2(fill.left(), top), pos2(fill.right(), top)],
            Stroke::new(2.0_f32, col),
        );
    }
    // Quarter marks down the right edge.
    for q in [0.25_f32, 0.5, 0.75] {
        let y = pad_r.bottom() - pad_r.height() * q;
        let len = if q == 0.5 { 8.0 } else { 4.0 };
        p.line_segment(
            [
                pos2(pad_r.right() - len - 2.0, y),
                pos2(pad_r.right() - 2.0, y),
            ],
            Stroke::new(1.0_f32, ca(th.text_dim, 120)),
        );
    }
    // The share, big, and the gain it means.
    let ink = if share > 0.0 || hot {
        c(th.text)
    } else {
        c(th.text_dim)
    };
    p.text(
        pad_r.center() - vec2(0.0, 7.0),
        Align2::CENTER_CENTER,
        format!("{}%", v.round()),
        FontId::monospace(18.0),
        ink,
    );
    p.text(
        pad_r.center() + vec2(0.0, 13.0),
        Align2::CENTER_CENTER,
        db_text(v),
        FontId::proportional(10.0),
        ca(th.text, 170),
    );
    if flipped {
        p.text(
            pad_r.left_top() + vec2(6.0, 4.0),
            Align2::LEFT_TOP,
            "Ø",
            FontId::proportional(12.0),
            col,
        );
    }
    if square {
        crate::skin::bevel(&p, pad_r, th, true);
    } else {
        let edge = if hot {
            c(th.accent)
        } else {
            ca(th.border, 220)
        };
        p.rect_stroke(pad_r, round, Stroke::new(1.0_f32, edge));
    }

    // The strip: the value box, then the Ø key.
    let th = face_th;
    let key_w = 30.0;
    let box_w = (strip.width() - key_w - 6.0).min(70.0);
    let well = Rect::from_min_size(strip.min, vec2(box_w, 18.0));
    let mut bv = v;
    let unit = ctl.unit.clone();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(well));
    let b = widgets::value_box(
        &mut child,
        fx.uid.with(("mixer-box", &key)),
        &mut bv,
        ctl.min,
        ctl.max,
        false,
        box_w,
        &|x| widgets::fmt_unit(x, &unit),
    );
    if b.changed() {
        fx.set_live(&key, bv);
    }
    fx.track(&b);
    let kr = Rect::from_min_size(pos2(strip.right() - key_w, strip.top()), vec2(key_w, 18.0));
    let kresp = ui
        .interact(kr, fx.uid.with(("mixer-inv", &key)), Sense::click())
        .on_hover_text(
            tr(fx.ctl(&inv).map_or("", |c| c.name.as_str())).to_string()
                + "\n"
                + &tr("Flips this route's polarity."),
        );
    if kresp.clicked() {
        fx.set(&inv, if flipped { 0.0 } else { 1.0 });
    }
    let khot = kresp.hovered();
    if khot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let kround = Rounding::same(if square { 0.0 } else { 9.0 });
    let cold = flip_col(th);
    p.rect_filled(
        kr,
        kround,
        if flipped {
            cold.gamma_multiply(if th.dark { 0.9 } else { 1.0 })
        } else if khot {
            lerp(th.panel_raised, th.text, 0.15)
        } else {
            c(th.wave_background)
        },
    );
    if square {
        crate::skin::bevel(p, kr, th, !flipped);
    } else {
        p.rect_stroke(
            kr,
            kround,
            Stroke::new(
                1.0_f32,
                if flipped || khot {
                    cold
                } else {
                    ca(th.border, 220)
                },
            ),
        );
    }
    let glyph = if flipped {
        if th.dark {
            Color32::from_rgb(0x08, 0x10, 0x1c)
        } else {
            Color32::WHITE
        }
    } else {
        c(crate::theme::readable(
            &[th.wave_background],
            &[th.text_dim, th.text, [255, 255, 255], [0, 0, 0]],
            3.0,
        ))
    };
    p.text(
        kr.center(),
        Align2::CENTER_CENTER,
        "Ø",
        FontId::proportional(12.0),
        glyph,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_used_is_the_effects() {
        let info = af2_fx::effects::mixer::mixer_info();
        let has = |k: &str| info.params.iter().any(|p| p.key == k);
        for (out, _) in SIDES {
            for (inp, _) in SIDES {
                assert!(has(&amount_key(out, inp)), "{out}{inp}");
                assert!(has(&invert_key(out, inp)), "{out}{inp}_inv");
            }
        }
        let p = info.params.iter().find(|p| p.key == "ll").unwrap();
        assert_eq!((p.min, p.max), (0.0, 100.0));
    }

    #[test]
    fn the_summary_names_the_common_setups() {
        let no = [[false; 2]; 2];
        assert_eq!(
            summary([[100.0, 0.0], [0.0, 100.0]], no),
            "Straight through"
        );
        assert_eq!(
            summary([[0.0, 100.0], [100.0, 0.0]], no),
            "Left and right swapped"
        );
        assert_eq!(summary([[50.0; 2]; 2], no), "Folded to mono");
        assert_eq!(
            summary([[50.0; 2]; 2], [[false, false], [true, false]]),
            "Mid and side"
        );
        assert_eq!(
            summary([[100.0, 0.0], [100.0, 0.0]], no),
            "Left on both sides"
        );
        assert_eq!(summary([[0.0; 2]; 2], no), "Silent");
        assert_eq!(
            summary([[80.0, 10.0], [0.0, 100.0]], no),
            "A mix of your own"
        );
        assert_eq!(db_text(100.0), "0.0 dB");
        assert_eq!(db_text(50.0), "-6.0 dB");
    }

    #[test]
    fn cords_run_from_jack_to_jack() {
        let pts = cord_pts(pos2(0.0, 10.0), pos2(100.0, 50.0));
        assert_eq!(pts[0], pos2(0.0, 10.0));
        assert!((pts[32] - pos2(100.0, 50.0)).length() < 1e-3);
    }
}
