// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Pitch Shift window: a lacquered faceplate with an ivory keyboard.
//!
//! Across the middle, the big Semitones and Fine tune dials either side
//! of a lit display: the shift as a big readout with its pitch ratio and
//! the interval's name, over two octaves of keys with the home key
//! marked and the key the sound moves to lit (cents slide the marker
//! between keys). A click on a key jumps to it. The rack's input and
//! output bars stand at the ends. Under it, keycaps for the usual
//! intervals (octaves, fifths, fourths and back to unison).
//!
//! Original artwork for AudiForm 2.

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke};

use super::layout::{self, GAP, GAP_S, HERO, SIDE};
use super::parts;
use super::space::{self, Look};
use super::{Env, Fx};
use crate::i18n::{mark, tr};
use crate::theme::{c, ca, lerp, Theme};

/// The faceplate: blue-black lacquer, ice-blue light.
const LOOK: Look = Look {
    face: [0x1c, 0x22, 0x30],
    face2: [0x0e, 0x11, 0x19],
    ink: [0xdc, 0xe6, 0xf5],
    glow: [0x7c, 0xc4, 0xff],
};

/// The level bars' column, the display between the dials, the face.
const BAR: f32 = 34.0;
const DISPLAY: f32 = 300.0;
const W: f32 = 2.0 * BAR + 2.0 * SIDE + DISPLAY + 2.0 * GAP;
const DISPLAY_H: f32 = 168.0;

/// The intervals' names, a semitone apart.
const INTERVALS: [&str; 13] = [
    mark("Unison"),
    mark("Minor second"),
    mark("Major second"),
    mark("Minor third"),
    mark("Major third"),
    mark("Perfect fourth"),
    mark("Tritone"),
    mark("Perfect fifth"),
    mark("Minor sixth"),
    mark("Major sixth"),
    mark("Minor seventh"),
    mark("Major seventh"),
    mark("Octave"),
];

/// The keycaps under the display (semitones).
const JUMPS: [i32; 7] = [-12, -7, -5, 0, 5, 7, 12];

/// The pitch ratio of a shift (2 is an octave up), kept to an octave
/// either way as the effect keeps it.
fn ratio(st: f64) -> f64 {
    2f64.powf(st / 12.0).clamp(0.5, 2.0)
}

/// A signed amount without decimals when it is whole.
fn signed(v: f64) -> String {
    if (v - v.round()).abs() < 0.005 {
        let n = v.round();
        if n > 0.0 {
            format!("+{n:.0}")
        } else if n < 0.0 {
            format!("−{:.0}", -n)
        } else {
            "0".into()
        }
    } else if v > 0.0 {
        format!("+{v:.2}")
    } else {
        format!("−{:.2}", -v)
    }
}

/// The interval nearest a shift, in words ("Perfect fifth up").
fn interval(st: f64) -> String {
    let n = st.round();
    let i = (n.abs() as usize).min(12);
    let name = tr(INTERVALS[i]);
    let near = if (st - n).abs() > 0.05 { "≈ " } else { "" };
    if n > 0.0 {
        format!("{near}{}", tr!("{0} up", name))
    } else if n < 0.0 {
        format!("{near}{}", tr!("{0} down", name))
    } else {
        format!("{near}{name}")
    }
}

/// Whether semitone `n` (0 the home key) is a white key.
fn white(n: i32) -> bool {
    matches!(n.rem_euclid(12), 0 | 2 | 4 | 5 | 7 | 9 | 11)
}

/// The keyboard: two octaves either side of home, laid across `r`.
struct Keys {
    r: Rect,
    wk: f32,
}

impl Keys {
    const LO: i32 = -12;
    const HI: i32 = 12;

    fn new(r: Rect) -> Self {
        let whites = (Self::LO..=Self::HI).filter(|n| white(*n)).count() as f32;
        Self {
            r,
            wk: r.width() / whites,
        }
    }

    /// White keys before `n` (its slot).
    fn slot(n: i32) -> usize {
        (Self::LO..n).filter(|k| white(*k)).count()
    }

    /// Key `n`'s rect (black keys shorter and narrower, on the seam).
    fn rect(&self, n: i32) -> Rect {
        let s = Self::slot(n) as f32;
        if white(n) {
            Rect::from_min_size(
                pos2(self.r.left() + s * self.wk, self.r.top()),
                vec2(self.wk, self.r.height()),
            )
        } else {
            let bw = self.wk * 0.62;
            let x = self.r.left() + s * self.wk;
            Rect::from_min_size(
                pos2(x - bw / 2.0, self.r.top()),
                vec2(bw, self.r.height() * 0.6),
            )
        }
    }

    /// Where pitch `st` falls across (between key centres for cents).
    fn x(&self, st: f64) -> f32 {
        let st = st.clamp(f64::from(Self::LO), f64::from(Self::HI));
        let a = st.floor() as i32;
        let b = (a + 1).min(Self::HI);
        let t = (st - f64::from(a)) as f32;
        let ca = self.rect(a).center().x;
        let cb = self.rect(b).center().x;
        ca + (cb - ca) * t
    }

    /// The key under `p` (black keys first: they lie on top).
    fn at(&self, p: Pos2) -> Option<i32> {
        if !self.r.contains(p) {
            return None;
        }
        (Self::LO..=Self::HI)
            .filter(|n| !white(*n))
            .chain((Self::LO..=Self::HI).filter(|n| white(*n)))
            .find(|n| self.rect(*n).contains(p))
    }
}

/// The faceplate: lacquer blended top to bottom with a fine pinstripe
/// inset in the light.
fn plate(ui: &mut egui::Ui, th: &Theme, add: impl FnOnce(&mut egui::Ui)) {
    let back = ui.painter().add(Shape::Noop);
    let rect = egui::Frame::none()
        .inner_margin(egui::Margin::same(GAP + 4.0))
        .show(ui, |ui| {
            ui.set_width(W);
            ui.vertical(add);
        })
        .response
        .rect;
    let square = th.bevel.is_some();
    let rad = if square { 0.0 } else { 10.0 };
    let mut shapes = parts::vgrad(rect, rad, c(th.panel_raised), c(th.background));
    shapes.push(Shape::rect_stroke(
        rect.shrink(5.0),
        (rad - 4.0).max(0.0),
        Stroke::new(1.0_f32, ca(th.accent, if th.dark { 70 } else { 90 })),
    ));
    shapes.push(Shape::rect_stroke(
        rect,
        rad,
        Stroke::new(
            1.0_f32,
            if th.dark {
                Color32::from_black_alpha(230)
            } else {
                ca(th.border, 230)
            },
        ),
    ));
    ui.painter().set(back, Shape::Vec(shapes));
    if square {
        crate::skin::bevel(ui.painter(), rect, th, false);
    }
}

/// The name across the top: spaced capitals in the light, a line under
/// the face's purpose.
fn title(ui: &mut egui::Ui, th: &Theme) {
    ends(
        ui,
        W,
        22.0,
        |ui, side| {
            if side == 0 {
                ui.label(
                    RichText::new(tr("Pitch Shift").to_uppercase())
                        .size(14.0)
                        .strong()
                        .extra_letter_spacing(4.0)
                        .color(c(th.accent)),
                );
                return;
            }
            ui.label(
                RichText::new(tr("Changes pitch, keeps the speed"))
                    .size(10.5)
                    .italics()
                    .color(c(th.text_dim)),
            );
        },
    );
}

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

/// The display: readout, ratio, interval and the keyboard. Returns a key
/// clicked.
fn display(ui: &mut egui::Ui, th: &Theme, st: f64, cents: f64) -> Option<i32> {
    let (rect, resp) = ui.allocate_exact_size(vec2(DISPLAY, DISPLAY_H), Sense::click());
    let p = ui.painter_at(rect);
    let square = th.bevel.is_some();
    let rr = Rounding::same(if square { 0.0 } else { 6.0 });
    let glass = lerp(th.wave_background, [0, 0, 0], if th.dark { 0.35 } else { 0.05 });
    let light = c(crate::theme::readable(
        &[crate::theme::rgb(glass)],
        &[th.accent, LOOK.glow, th.text],
        crate::theme::READ_TEXT,
    ));
    p.rect_filled(rect, rr, glass);
    p.add(Shape::mesh(parts::blend(
        rect.shrink(1.0),
        light.gamma_multiply(0.10),
        Color32::TRANSPARENT,
    )));
    let ink = |a: f32| light.gamma_multiply(a);
    // The readout.
    let whole = st + cents / 100.0;
    let g = p.layout_no_wrap(signed(st), FontId::monospace(26.0), light);
    let big_w = g.size().x;
    p.galley(rect.left_top() + vec2(12.0, 8.0), g, light);
    p.text(
        rect.left_top() + vec2(16.0 + big_w, 26.0),
        Align2::LEFT_CENTER,
        "st",
        FontId::proportional(11.0),
        ink(0.8),
    );
    p.text(
        rect.left_top() + vec2(12.0, 44.0),
        Align2::LEFT_TOP,
        format!("{} ct", signed(cents)),
        FontId::monospace(12.0),
        ink(0.85),
    );
    p.text(
        rect.right_top() + vec2(-12.0, 10.0),
        Align2::RIGHT_TOP,
        format!("× {:.4}", ratio(whole)),
        FontId::monospace(15.0),
        light,
    );
    p.text(
        rect.right_top() + vec2(-12.0, 32.0),
        Align2::RIGHT_TOP,
        interval(whole),
        FontId::proportional(11.0),
        ink(0.85),
    );
    // A centre-zero bar for the whole shift, an octave either way.
    let bar = Rect::from_min_max(
        pos2(rect.left() + 12.0, rect.top() + 66.0),
        pos2(rect.right() - 12.0, rect.top() + 70.0),
    );
    p.rect_filled(bar, Rounding::same(2.0), ink(0.15));
    let bx = |v: f64| bar.center().x + (v / 12.0).clamp(-1.0, 1.0) as f32 * bar.width() / 2.0;
    let (a, b) = (bx(0.0), bx(whole));
    p.rect_filled(
        Rect::from_min_max(pos2(a.min(b), bar.top()), pos2(a.max(b), bar.bottom())),
        Rounding::same(2.0),
        light,
    );
    p.line_segment(
        [pos2(a, bar.top() - 3.0), pos2(a, bar.bottom() + 3.0)],
        Stroke::new(1.0_f32, ink(0.6)),
    );
    // The keyboard.
    let kb = Rect::from_min_max(
        pos2(rect.left() + 10.0, rect.top() + 80.0),
        pos2(rect.right() - 10.0, rect.bottom() - 18.0),
    );
    let keys = Keys::new(kb);
    let target = whole.round().clamp(f64::from(Keys::LO), f64::from(Keys::HI)) as i32;
    let hover = resp
        .hover_pos()
        .and_then(|h| keys.at(h))
        .filter(|_| resp.hovered());
    let ivory = Color32::from_rgb(0xf3, 0xee, 0xe0);
    let ebony = Color32::from_rgb(0x17, 0x18, 0x1d);
    for n in (Keys::LO..=Keys::HI).filter(|n| white(*n)) {
        let r = keys.rect(n).shrink2(vec2(0.5, 0.0));
        let fill = if n == target {
            lerp(th.accent, [255, 255, 255], 0.25)
        } else if hover == Some(n) {
            lerp([0xf3, 0xee, 0xe0], th.accent, 0.25)
        } else {
            ivory
        };
        p.rect_filled(r, Rounding { nw: 0.0, ne: 0.0, sw: 2.0, se: 2.0 }, fill);
        p.rect_stroke(r, Rounding { nw: 0.0, ne: 0.0, sw: 2.0, se: 2.0 }, Stroke::new(1.0_f32, Color32::from_black_alpha(150)));
    }
    for n in (Keys::LO..=Keys::HI).filter(|n| !white(*n)) {
        let r = keys.rect(n);
        let fill = if n == target {
            c(th.accent)
        } else if hover == Some(n) {
            lerp([0x17, 0x18, 0x1d], th.accent, 0.45)
        } else {
            ebony
        };
        p.rect_filled(r.translate(vec2(0.8, 1.2)), Rounding::same(1.5), Color32::from_black_alpha(90));
        p.rect_filled(r, Rounding { nw: 0.0, ne: 0.0, sw: 1.5, se: 1.5 }, fill);
        p.line_segment(
            [pos2(r.left() + 2.0, r.bottom() - 3.0), pos2(r.right() - 2.0, r.bottom() - 3.0)],
            Stroke::new(1.0_f32, Color32::from_white_alpha(40)),
        );
    }
    // The home key's dot, and where the sound lands (cents between keys).
    let home = keys.rect(0);
    p.circle_filled(pos2(home.center().x, home.bottom() - 7.0), 3.0, Color32::from_rgb(0x55, 0x58, 0x60));
    let x = keys.x(whole);
    p.add(Shape::line(
        vec![pos2(x, kb.top() - 4.0), pos2(x, kb.bottom())],
        Stroke::new(4.0_f32, light.gamma_multiply(0.25)),
    ));
    p.line_segment([pos2(x, kb.top() - 4.0), pos2(x, kb.bottom())], Stroke::new(1.5_f32, light));
    p.add(Shape::convex_polygon(
        vec![pos2(x - 5.0, kb.top() - 9.0), pos2(x + 5.0, kb.top() - 9.0), pos2(x, kb.top() - 3.0)],
        light,
        Stroke::NONE,
    ));
    for n in [-12, -7, -5, 0, 5, 7, 12] {
        p.text(
            pos2(keys.rect(n).center().x, rect.bottom() - 9.0),
            Align2::CENTER_CENTER,
            signed(f64::from(n)),
            FontId::proportional(9.0),
            if n == 0 { ink(0.9) } else { ink(0.6) },
        );
    }
    if square {
        crate::skin::bevel(&p, rect, th, true);
    } else {
        p.rect_stroke(rect.shrink(0.5), rr, Stroke::new(1.0_f32, ca(th.border, 230)));
    }
    let picked = if resp.clicked() {
        resp.interact_pointer_pos().and_then(|h| keys.at(h))
    } else {
        None
    };
    resp.on_hover_text(tr("Click a key to shift to it"));
    picked
}

/// A keycap for one interval: lit when the shift is exactly it.
fn keycap(ui: &mut egui::Ui, th: &Theme, n: i32, lit: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(52.0, 26.0), Sense::click());
    let p = ui.painter();
    let square = th.bevel.is_some();
    let rad = if square { 0.0 } else { 5.0 };
    let hot = resp.hovered();
    let (top, bottom, ink) = if lit {
        (
            lerp(th.accent, [255, 255, 255], 0.2),
            c(th.accent),
            if th.dark { Color32::from_gray(14) } else { Color32::WHITE },
        )
    } else {
        (
            lerp(th.panel_raised, [255, 255, 255], if hot { 0.2 } else { 0.1 }),
            lerp(th.background, [0, 0, 0], 0.2),
            if hot { c(th.accent) } else { c(th.text) },
        )
    };
    p.rect_filled(r.translate(vec2(0.0, 2.0)), rad, Color32::from_black_alpha(80));
    p.extend(parts::vgrad(r, rad, top, bottom));
    if square {
        crate::skin::bevel(p, r, th, lit);
    } else {
        p.rect_stroke(r, rad, Stroke::new(1.0_f32, if th.dark { Color32::from_black_alpha(220) } else { ca(th.border, 230) }));
    }
    p.text(r.center(), Align2::CENTER_CENTER, signed(f64::from(n)), FontId::monospace(12.5), ink);
    let i = (n.unsigned_abs() as usize).min(12);
    let tip = match n.signum() {
        1 => tr!("{0} up", tr(INTERVALS[i])),
        -1 => tr!("{0} down", tr(INTERVALS[i])),
        _ => tr(INTERVALS[0]).to_string(),
    };
    resp.on_hover_text(tip)
}

pub fn panel(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = space::tinted(&env.th, &LOOK);
    space::with_theme(ui, &th, |ui| {
        plate(ui, &th, |ui| {
            title(ui, &th);
            ui.add_space(GAP_S);
            let (st, cents) = (fx.get("semitones"), fx.get("cents"));
            let mut jump = None;
            layout::row(ui, W, &[BAR, SIDE, DISPLAY + 2.0 * GAP, SIDE, BAR], |ui, i| match i {
                0 => parts::level_bar(ui, env, false, DISPLAY_H - 28.0),
                1 => fx.knob_fmt(ui, "semitones", HERO, "", &[-12.0, 0.0, 12.0], &|v| {
                    format!("{} st", signed(v))
                }),
                2 => jump = display(ui, &th, st, cents),
                3 => fx.knob_fmt(ui, "cents", HERO, "", &[-100.0, 0.0, 100.0], &|v| {
                    format!("{} ct", signed(v))
                }),
                _ => parts::level_bar(ui, env, true, DISPLAY_H - 28.0),
            });
            ui.add_space(GAP);
            layout::centred(ui, W, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for n in JUMPS {
                        let lit = (st - f64::from(n)).abs() < 0.005 && cents.abs() < 0.5;
                        if keycap(ui, &th, n, lit).clicked() {
                            jump = Some(n);
                        }
                    }
                });
            });
            if let Some(n) = jump {
                // Both in one frame: one undo step.
                fx.set("semitones", f64::from(n));
                fx.set("cents", 0.0);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readouts_and_keys() {
        assert_eq!(signed(7.0), "+7");
        assert_eq!(signed(-5.0), "−5");
        assert_eq!(signed(0.0), "0");
        assert_eq!(signed(0.5), "+0.50");
        assert!((ratio(12.0) - 2.0).abs() < 1e-12);
        assert!((ratio(-12.0) - 0.5).abs() < 1e-12);
        assert_eq!(interval(7.0), "Perfect fifth up");
        assert_eq!(interval(-12.0), "Octave down");
        assert_eq!(interval(0.0), "Unison");
        // Fifteen white keys over two octaves either side of home.
        assert_eq!(Keys::slot(Keys::HI + 1), 15);
        let k = Keys::new(Rect::from_min_size(pos2(0.0, 0.0), vec2(150.0, 60.0)));
        assert!((k.rect(0).center().x - 75.0).abs() < 1e-3, "home is in the middle");
        assert!(k.x(0.5) > k.x(0.0) && k.x(0.5) < k.x(1.0));
        assert_eq!(k.at(k.rect(1).center()), Some(1), "a black key over the whites");
        assert_eq!(k.at(pos2(75.0, 55.0)), Some(0));
    }
}
