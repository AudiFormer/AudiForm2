// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Channel Mixer's window: a mixer for each output channel, with a
//! slider from nothing to all of it for every input channel. A stereo
//! file shows both outputs, one under the other; a surround file has a
//! tab for each. Drag a slider or click along it (Ctrl or Shift for fine
//! moves), turn the wheel over it, double-click it for its default; the
//! box takes a typed value, and Invert flips that part's polarity. The
//! title line names what a stereo pair's settings do (straight through,
//! swapped, mono...).

use af2_fx::effects::mixer::{amount_key, invert_key, CHANNELS};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Rounding, Sense, Stroke};

use super::layout::GAP_S;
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

/// The face's width inside the plate.
const FACE_W: f32 = 452.0;
/// A route's row, and its parts.
const ROW_H: f32 = 26.0;
const NAME_W: f32 = 44.0;
const DB_W: f32 = 54.0;
const BOX_W: f32 = 66.0;
const KEY_W: f32 = 62.0;
/// An output's heading, and the tabs of a surround file's.
const HEAD_H: f32 = 22.0;
const TAB_H: f32 = 28.0;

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
    // (A mono file runs through as two alike.)
    let names: Vec<String> = if env.channels.len() > 2 {
        env.channels.iter().take(CHANNELS).cloned().collect()
    } else {
        vec!["L".into(), "R".into()]
    };
    let n = names.len();
    space::with_theme(ui, &th, |ui| {
        space::plate(ui, &th, w, |ui| {
            // The title and what the routes do.
            let says = if n == 2 {
                let m = [0, 1].map(|o| [0, 1].map(|i| fx.get(amount_key(o, i))));
                let flip = [0, 1].map(|o| [0, 1].map(|i| fx.on(invert_key(o, i))));
                tr(summary(m, flip)).to_string()
            } else {
                String::new()
            };
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr("Channel Mixer").to_uppercase())
                        .size(14.0)
                        .strong()
                        .extra_letter_spacing(1.6)
                        .color(c(th.accent)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(says).size(11.0).italics().color(ca(th.text, 190)));
                });
            });
            let (rule, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
            ui.painter().line_segment(
                [rule.left_center(), rule.right_center()],
                Stroke::new(1.0_f32, ca(th.accent, 80)),
            );
            ui.add_space(GAP_S);
            if n == 2 {
                for o in 0..n {
                    output(ui, fx, &th, w, o, &names);
                    ui.add_space(GAP_S);
                }
            } else {
                let id = fx.uid.with("mixer-output");
                let mut o: usize = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(0).min(n - 1);
                tabs(ui, fx, &th, w, &mut o, &names);
                ui.ctx().data_mut(|d| d.insert_temp(id, o));
                ui.add_space(GAP_S);
                output(ui, fx, &th, w, o, &names);
            }
        });
    });
}

/// Whether output `o` is anything but its own channel, as it was.
fn mixed(fx: &Fx, o: usize, n: usize) -> bool {
    (0..n).any(|i| {
        let all = if i == o { 100.0 } else { 0.0 };
        (fx.get(amount_key(o, i)) - all).abs() > 0.05 || fx.on(invert_key(o, i))
    })
}

/// A surround file's outputs, one tab each; a dot marks a changed one.
fn tabs(ui: &mut egui::Ui, fx: &Fx, th: &Theme, w: f32, at: &mut usize, names: &[String]) {
    let n = names.len();
    let (area, _) = ui.allocate_exact_size(vec2(w, TAB_H), Sense::hover());
    let gap = 4.0;
    let tw = (w - gap * (n - 1) as f32) / n as f32;
    let round = Rounding::same(if th.bevel.is_some() { 0.0 } else { 4.0 });
    for (o, name) in names.iter().enumerate() {
        let r = Rect::from_min_size(pos2(area.left() + o as f32 * (tw + gap), area.top()), vec2(tw, TAB_H));
        let resp = ui
            .interact(r, fx.uid.with(("mixer-tab", o)), Sense::click())
            .on_hover_text(format!("{} {name}", tr("Output")));
        if resp.clicked() {
            *at = o;
        }
        let on = *at == o;
        let fill = if on {
            c(th.accent)
        } else if resp.hovered() {
            lerp(th.panel_raised, th.text, 0.15)
        } else {
            c(th.wave_background)
        };
        let ground = [fill.r(), fill.g(), fill.b()];
        let ink = c(crate::theme::readable(&[ground], &[th.text, [255, 255, 255], [0, 0, 0]], 4.0));
        let p = ui.painter();
        p.rect(r, round, fill, Stroke::new(1.0_f32, ca(th.border, 220)));
        p.text(r.center(), Align2::CENTER_CENTER, name, FontId::proportional(13.0), ink);
        if mixed(fx, o, n) {
            p.circle_filled(r.right_top() + vec2(-6.0, 6.0), 2.2, ink);
        }
    }
}

/// One output: its heading and a row for each input.
fn output(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme, w: f32, o: usize, names: &[String]) {
    let h = HEAD_H + names.len() as f32 * ROW_H;
    let (area, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let p = ui.painter();
    let head = area.top() + HEAD_H / 2.0 - 2.0;
    let r = p.text(
        pos2(area.left(), head),
        Align2::LEFT_CENTER,
        format!("{}  {}", tr("Output").to_uppercase(), names[o]),
        FontId::proportional(12.0),
        c(th.accent),
    );
    p.line_segment(
        [pos2(r.right() + 8.0, head), pos2(area.right(), head)],
        Stroke::new(1.0_f32, ca(th.border, 160)),
    );
    for (i, name) in names.iter().enumerate() {
        let row = Rect::from_min_size(
            pos2(area.left(), area.top() + HEAD_H + i as f32 * ROW_H),
            vec2(w, ROW_H),
        );
        route(ui, fx, th, row, o, i, name, &names[o]);
    }
}

/// One route's row: the input's name, its slider, the gain it means, the
/// value box and Invert.
#[allow(clippy::too_many_arguments)]
fn route(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme, row: Rect, o: usize, i: usize, inp: &str, out: &str) {
    let (key, inv) = (amount_key(o, i), invert_key(o, i));
    let Some(ctl) = fx.ctl(key).cloned() else { return };
    let flipped = fx.on(inv);
    let square = th.bevel.is_some();
    let mid = row.center().y;
    let track = Rect::from_min_max(
        pos2(row.left() + NAME_W, mid - 9.0),
        pos2(row.right() - DB_W - BOX_W - KEY_W - 12.0, mid + 9.0),
    );
    let id = fx.uid.with(("mixer-route", key));
    let resp = ui.interact(track, id, Sense::click_and_drag()).on_hover_text(format!(
        "{inp} \u{2192} {out}\n{}",
        tr("Drag or click along it (Ctrl or Shift: fine); wheel; double-click for the default.")
    ));
    // Half the handle's width in from each end.
    let (x0, x1) = (track.left() + 6.0, track.right() - 6.0);
    let v = fx.get(key);
    let acc_id = id.with("acc");
    if resp.double_clicked() {
        fx.set(key, ctl.default);
    } else if resp.dragged() || resp.clicked() {
        let fine = ui.input(|i| i.modifiers.ctrl || i.modifiers.shift);
        if fine {
            // Kept unrounded while dragging, so fine moves add up.
            let mut acc: f64 = ui.ctx().data(|d| d.get_temp(acc_id)).unwrap_or(v);
            acc = (acc + f64::from(resp.drag_delta().x / (x1 - x0)) * 10.0).clamp(0.0, 100.0);
            ui.ctx().data_mut(|d| d.insert_temp(acc_id, acc));
            fx.set_live(key, (acc * 10.0).round() / 10.0);
        } else if let Some(at) = resp.interact_pointer_pos() {
            ui.ctx().data_mut(|d| d.remove::<f64>(acc_id));
            fx.set_live(key, f64::from(((at.x - x0) / (x1 - x0)).clamp(0.0, 1.0) * 100.0).round());
        }
        if resp.clicked() {
            fx.released = true;
        }
    }
    if resp.drag_stopped() {
        ui.ctx().data_mut(|d| d.remove::<f64>(acc_id));
        fx.released = true;
    }
    if resp.hovered() && !resp.dragged() {
        let nv = widgets::wheel(ui, v, ctl.min, ctl.max, false);
        if (nv - v).abs() > 1e-9 {
            fx.set(key, if nv > v { nv.ceil() } else { nv.floor() });
        }
    }
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let v = fx.get(key);
    let share = (v / 100.0).clamp(0.0, 1.0) as f32;
    let col = if flipped { flip_col(th) } else { c(th.accent) };

    let p = ui.painter();
    p.text(
        pos2(row.left() + 2.0, mid),
        Align2::LEFT_CENTER,
        inp,
        FontId::proportional(14.0),
        if share > 0.0 { c(th.text) } else { c(th.text_dim) },
    );
    // The groove with its quarter marks, lit up to the handle.
    let groove = Rect::from_min_max(pos2(track.left(), mid - 3.0), pos2(track.right(), mid + 3.0));
    let round = Rounding::same(if square { 0.0 } else { 3.0 });
    p.rect(groove, round, c(th.wave_background), Stroke::new(1.0_f32, ca(th.border, 200)));
    let x = x0 + (x1 - x0) * share;
    if share > 0.0 {
        p.rect_filled(Rect::from_min_max(groove.min, pos2(x, groove.bottom())), round, col);
    }
    for q in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
        let at = x0 + (x1 - x0) * q;
        p.line_segment(
            [pos2(at, mid + 6.0), pos2(at, mid + 9.0)],
            Stroke::new(1.0_f32, ca(th.text_dim, 120)),
        );
    }
    let handle = Rect::from_center_size(pos2(x, mid), vec2(9.0, 17.0));
    p.rect(
        handle,
        Rounding::same(if square { 0.0 } else { 2.5 }),
        lerp(th.panel_raised, th.text, if hot { 0.55 } else { 0.35 }),
        Stroke::new(1.0_f32, ca(th.border, 230)),
    );
    if square {
        crate::skin::bevel(p, handle, th, false);
    }
    p.line_segment([pos2(x, mid - 5.0), pos2(x, mid + 5.0)], Stroke::new(2.0_f32, col));
    p.text(
        pos2(track.right() + DB_W, mid),
        Align2::RIGHT_CENTER,
        db_text(v),
        FontId::proportional(11.0),
        c(th.text_dim),
    );

    // The value box, then Invert.
    let well = Rect::from_min_size(pos2(track.right() + DB_W + 8.0, mid - 9.0), vec2(BOX_W, 18.0));
    let mut bv = v;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(well));
    let b = widgets::value_box(
        &mut child,
        fx.uid.with(("mixer-box", key)),
        &mut bv,
        ctl.min,
        ctl.max,
        false,
        BOX_W,
        &|x| widgets::fmt_unit(x, "%"),
    );
    if b.changed() {
        fx.set_live(key, bv);
    }
    fx.track(&b);
    let kr = Rect::from_min_size(pos2(row.right() - KEY_W, mid - 9.0), vec2(KEY_W, 18.0));
    let kresp = ui
        .interact(kr, fx.uid.with(("mixer-inv", key)), Sense::click())
        .on_hover_text(tr("Flips this route's polarity."));
    if kresp.clicked() {
        fx.set(inv, if flipped { 0.0 } else { 1.0 });
    }
    let khot = kresp.hovered();
    if khot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let cold = flip_col(th);
    let fill = if flipped {
        cold
    } else if khot {
        lerp(th.panel_raised, th.text, 0.15)
    } else {
        c(th.wave_background)
    };
    let p = ui.painter();
    let kround = Rounding::same(if square { 0.0 } else { 4.0 });
    p.rect_filled(kr, kround, fill);
    if square {
        crate::skin::bevel(p, kr, th, !flipped);
    } else {
        p.rect_stroke(
            kr,
            kround,
            Stroke::new(1.0_f32, if flipped || khot { cold } else { ca(th.border, 220) }),
        );
    }
    let ground = [fill.r(), fill.g(), fill.b()];
    let ink: Color32 = c(crate::theme::readable(
        &[ground],
        &[th.text_dim, th.text, [255, 255, 255], [0, 0, 0]],
        4.0,
    ));
    p.with_clip_rect(kr.shrink(2.0))
        .text(kr.center(), Align2::CENTER_CENTER, tr("Invert"), FontId::proportional(11.0), ink);
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
