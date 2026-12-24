// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Amp Model window, drawn as an amp head sitting on its cabinet.
//!
//! * **The head**: a strap handle on a pebbled covering, a lit control
//!   panel inside it with the name and a jewel pilot lamp, the capture in
//!   a dark window (Load and Clear), and the controls in four engraved
//!   groups from the input bar to the output bar: Gate (a bat switch and
//!   its threshold), Preamp (Input, Boost, Tight), Tone (Bass, Middle,
//!   Treble) and Power (Output).
//! * **The cabinet**: its switches (Cabinet, the built-in cabinet, Use IR,
//!   Level Match) and the loaded impulse response along the top; in the
//!   middle the cabinet's front, its grille cloth over the speakers of
//!   the chosen cabinet, with both mics drawn on the speaker they face:
//!   each mic where Position puts it (centre to edge) and a ring that
//!   widens with Distance. Each mic's column beside it picks its kind by
//!   picture and sets Position, Distance and Pan; Blend sits under the
//!   front. Room, Size and Double close the cabinet.
//!
//! The covering keeps its dark colours in every theme (it is the box);
//! the panels inside take the theme, tinted with the head's amber light.
//! Original artwork for AudiForm 2.

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke};

use super::layout::{self, GAP};
use super::parts;
use super::space::{self, Look};
use super::{Env, Fx};
use crate::i18n::{mark, tr};
use crate::theme::{c, ca, lerp, Theme};
use crate::widgets;

/// The panels' colours: warm charcoal with an amber light.
const LOOK: Look = Look {
    face: [0x2e, 0x2a, 0x26],
    face2: [0x1c, 0x1a, 0x18],
    ink: [0xf0, 0xe6, 0xd6],
    glow: [0xf2, 0x9a, 0x3a],
};

/// The covering's colours (the same in every theme).
const COVER: Color32 = Color32::from_rgb(0x1d, 0x1b, 0x1a);
const COVER_EDGE: Color32 = Color32::from_rgb(0x0b, 0x0a, 0x0a);
/// The capture window's light, which reads on its dark glass in every
/// theme.
const WINDOW_INK: Color32 = Color32::from_rgb(0xff, 0xb5, 0x5c);

/// The width the panels lay out across.
const W: f32 = 640.0;
/// The name's column on the head.
const NAME_W: f32 = 150.0;
/// The covering's border round each panel.
const RIM: f32 = 11.0;
/// Room above the head for its handle.
const HANDLE_H: f32 = 12.0;
/// The cabinet's front between the mic columns.
const FRONT: Rect = Rect {
    min: Pos2 { x: 0.0, y: 0.0 },
    max: Pos2 { x: 212.0, y: 140.0 },
};
const MIC_COL: f32 = (W - 212.0 - 2.0 * GAP) / 2.0;

/// Mic B's colour: a cool blue against A's amber, in every theme.
fn mic_b(th: &Theme) -> Color32 {
    if th.dark {
        Color32::from_rgb(0x5c, 0xc4, 0xe6)
    } else {
        Color32::from_rgb(0x1f, 0x74, 0x9a)
    }
}

/// The mics' tips, in the order of the Mic choices.
const MIC_TIPS: [&str; 3] = [
    mark("Dynamic: a forward presence peak, tight lows"),
    mark("Ribbon: dark and round, more proximity bass"),
    mark("Condenser: open and airy, most detail"),
];

// ------------------------------------------------------------ the box

/// A panel set into the covering: `W` wide inside, the covering `RIM`
/// round it (`top` more above), the inside blended in the theme with a
/// fine piping round its edge. Returns (the covering's rect, the
/// panel's).
fn boxed(
    ui: &mut egui::Ui,
    th: &Theme,
    top: f32,
    add: impl FnOnce(&mut egui::Ui),
) -> (Rect, Rect) {
    let back = ui.painter().add(Shape::Noop);
    let pad = GAP;
    let outer = egui::Frame::none()
        .inner_margin(egui::Margin {
            left: RIM + pad,
            right: RIM + pad,
            top: top + RIM + pad - 2.0,
            bottom: RIM + pad,
        })
        .show(ui, |ui| {
            ui.set_width(W);
            ui.vertical(add);
        })
        .response
        .rect;
    let square = th.bevel.is_some();
    let rad = if square { 0.0 } else { 9.0 };
    let shell = Rect::from_min_max(pos2(outer.left(), outer.top() + top), outer.max);
    let panel = shell.shrink(RIM);
    covering_into(ui, back, shell, rad, panel, th);
    (shell, panel)
}

/// Fills slot `back` with the drop shadow, the covering over `shell` and
/// the theme's panel over `panel`.
fn covering_into(ui: &egui::Ui, back: egui::layers::ShapeIdx, shell: Rect, rad: f32, panel: Rect, th: &Theme) {
    let square = th.bevel.is_some();
    let prad = if square { 0.0 } else { 5.0 };
    let mut shapes = vec![Shape::rect_filled(
        shell.translate(vec2(0.0, 3.0)),
        rad,
        Color32::from_black_alpha(70),
    )];
    shapes.push(Shape::rect_filled(shell, rad, COVER));
    let mut seed: u32 = 0x9e37_79b9 ^ (shell.height() as u32);
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let n = (shell.area() / 26.0) as usize;
    for _ in 0..n {
        let x = shell.left() + 2.0 + (next() % 10_000) as f32 / 10_000.0 * (shell.width() - 4.0);
        let y = shell.top() + 2.0 + (next() % 10_000) as f32 / 10_000.0 * (shell.height() - 4.0);
        if panel.expand(1.0).contains(pos2(x, y)) {
            continue;
        }
        let col = if next() % 3 == 0 {
            Color32::from_white_alpha(12)
        } else {
            Color32::from_black_alpha(70)
        };
        shapes.push(Shape::rect_filled(
            Rect::from_min_size(pos2(x, y), vec2(1.6, 1.6)),
            0.0,
            col,
        ));
    }
    shapes.push(Shape::rect_stroke(shell, rad, Stroke::new(1.0_f32, COVER_EDGE)));
    shapes.push(Shape::line_segment(
        [
            pos2(shell.left() + rad, shell.top() + 1.0),
            pos2(shell.right() - rad, shell.top() + 1.0),
        ],
        Stroke::new(1.0_f32, Color32::from_white_alpha(26)),
    ));
    // The panel: the theme's face, lit from the top in the amber.
    shapes.push(Shape::rect_filled(panel.translate(vec2(0.0, -1.0)), prad, Color32::from_black_alpha(160)));
    shapes.extend(parts::vgrad(panel, prad, c(th.panel_raised), c(th.background)));
    shapes.push(Shape::mesh(parts::blend(
        Rect::from_min_max(
            pos2(panel.left() + prad, panel.top() + 1.0),
            pos2(panel.right() - prad, panel.top() + panel.height().min(90.0)),
        ),
        ca(th.accent, if th.dark { 22 } else { 16 }),
        Color32::TRANSPARENT,
    )));
    // The piping round the panel.
    shapes.push(Shape::rect_stroke(
        panel.expand(2.5),
        prad + 2.5,
        Stroke::new(1.5_f32, Color32::from_rgb(0x8c, 0x7a, 0x5c)),
    ));
    ui.painter().set(back, Shape::Vec(shapes));
    if square {
        crate::skin::bevel(ui.painter(), panel, th, false);
    }
}

/// The strap handle on top of the head.
fn handle(p: &egui::Painter, shell: Rect) {
    let w = 132.0;
    let x0 = shell.center().x - w / 2.0;
    let y = shell.top();
    let strap = Rect::from_min_max(pos2(x0 + 12.0, y - HANDLE_H + 2.0), pos2(x0 + w - 12.0, y - 2.0));
    p.rect_filled(strap.translate(vec2(0.0, 2.0)), 4.0, Color32::from_black_alpha(80));
    p.rect_filled(strap, 4.0, Color32::from_rgb(0x2a, 0x26, 0x22));
    p.rect_stroke(strap, 4.0, Stroke::new(1.0_f32, COVER_EDGE));
    p.line_segment(
        [pos2(strap.left() + 4.0, strap.top() + 2.0), pos2(strap.right() - 4.0, strap.top() + 2.0)],
        Stroke::new(1.0_f32, Color32::from_white_alpha(30)),
    );
    for x in [x0 + 4.0, x0 + w - 18.0] {
        let cap = Rect::from_min_size(pos2(x, y - 5.0), vec2(14.0, 8.0));
        p.rect_filled(cap, 2.0, Color32::from_rgb(0x9a, 0x9c, 0xa0));
        p.rect_stroke(cap, 2.0, Stroke::new(1.0_f32, COVER_EDGE));
        p.circle_filled(cap.center(), 1.6, Color32::from_rgb(0x44, 0x46, 0x4a));
    }
}

/// Metal corners on the cabinet's covering.
fn corners(p: &egui::Painter, shell: Rect) {
    let s = 15.0;
    let metal = Color32::from_rgb(0x8f, 0x92, 0x96);
    for (cx, cy, dx, dy) in [
        (shell.left(), shell.top(), 1.0, 1.0),
        (shell.right(), shell.top(), -1.0, 1.0),
        (shell.left(), shell.bottom(), 1.0, -1.0),
        (shell.right(), shell.bottom(), -1.0, -1.0),
    ] {
        let pts = vec![
            pos2(cx, cy),
            pos2(cx + dx * s, cy),
            pos2(cx + dx * s * 0.45, cy + dy * s * 0.45),
            pos2(cx, cy + dy * s),
        ];
        p.add(Shape::convex_polygon(pts.clone(), metal, Stroke::new(1.0_f32, COVER_EDGE)));
        p.circle_filled(pos2(cx + dx * 4.5, cy + dy * 4.5), 1.4, Color32::from_rgb(0x3a, 0x3c, 0x40));
    }
}

// ------------------------------------------------------------ pieces

/// A small heading: spaced capitals in the theme's dim ink.
fn heading(ui: &mut egui::Ui, th: &Theme, text: &str) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &tr(text).to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(9.5),
            color: c(th.text_dim),
            extra_letter_spacing: 1.6,
            ..Default::default()
        },
    );
    ui.label(job);
}

/// A bat-handle toggle: a nut with its lever up (on) or down (off), a
/// small lamp, and its name in capitals.
fn bat_switch(ui: &mut egui::Ui, th: &Theme, on: bool, label: &str, tip: &str) -> egui::Response {
    let font = FontId::proportional(10.0);
    let text = tr(label).to_uppercase();
    let tw = ui.fonts(|f| f.layout_no_wrap(text.clone(), font.clone(), Color32::WHITE).size().x);
    let (rect, resp) = ui.allocate_exact_size(vec2(tw + 36.0, 28.0), Sense::click());
    let p = ui.painter_at(rect.expand(3.0));
    let hot = resp.hovered();
    let nut = pos2(rect.left() + 11.0, rect.center().y);
    let metal = |k: f32| lerp([0x9a, 0x9d, 0xa2], [0xe8, 0xea, 0xee], k);
    // The plate washer and the nut.
    p.circle_filled(nut + vec2(0.0, 1.0), 8.5, Color32::from_black_alpha(90));
    p.circle_filled(nut, 8.0, metal(0.15));
    p.circle_stroke(nut, 8.0, Stroke::new(1.0_f32, Color32::from_black_alpha(200)));
    let hex: Vec<Pos2> = (0..6)
        .map(|k| {
            let a = std::f32::consts::TAU * k as f32 / 6.0 + 0.52;
            nut + vec2(a.cos(), a.sin()) * 5.2
        })
        .collect();
    p.add(Shape::convex_polygon(hex, metal(0.45), Stroke::new(1.0_f32, Color32::from_black_alpha(160))));
    // The lever, thicker at its tip.
    let dir = if on { -1.0 } else { 1.0 };
    let end = nut + vec2(0.0, dir * 12.0);
    p.line_segment([nut, end], Stroke::new(3.0_f32, metal(if hot { 0.9 } else { 0.7 })));
    p.circle_filled(end, 3.0, metal(if hot { 1.0 } else { 0.8 }));
    p.circle_stroke(end, 3.0, Stroke::new(1.0_f32, Color32::from_black_alpha(150)));
    // The lamp.
    let lamp = pos2(rect.left() + 25.0, rect.center().y);
    if on {
        p.circle_filled(lamp, 5.0, ca(th.accent, 60));
        p.circle_filled(lamp, 2.8, c(th.accent));
    } else {
        p.circle_filled(lamp, 2.8, lerp(th.accent, th.background, 0.8));
        p.circle_stroke(lamp, 2.8, Stroke::new(1.0_f32, Color32::from_black_alpha(140)));
    }
    p.text(
        pos2(rect.left() + 32.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        if hot { c(th.accent) } else { c(th.text) },
    );
    resp.on_hover_text(tip)
}

/// A switch control drawn as [`bat_switch`].
fn toggle(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx, key: &str, label: &str) {
    let on = fx.on(key);
    let name = fx.ctl(key).map(|c| tr(&c.name).to_string()).unwrap_or_default();
    let tip = format!("{name}: {}", if on { tr("On") } else { tr("Off") });
    if bat_switch(ui, th, on, label, &tip).clicked() {
        fx.set(key, if on { 0.0 } else { 1.0 });
    }
}

/// The jewel pilot lamp, brighter with the output's level.
fn pilot(ui: &mut egui::Ui, env: &Env) {
    let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
    let p = ui.painter();
    let level = env.levels.map_or(0.0, |(_, o)| ((Env::db(o) + 48.0) / 48.0).clamp(0.0, 1.0)) as f32;
    let k = if env.playing { 0.55 + 0.45 * level } else { 0.55 };
    let ctr = r.center();
    p.circle_filled(ctr, 11.0, Color32::from_rgb(0x8f, 0x92, 0x96));
    p.circle_stroke(ctr, 11.0, Stroke::new(1.0_f32, COVER_EDGE));
    p.circle_filled(ctr, 8.0, Color32::from_rgb(0x2a, 0x08, 0x06));
    let red = |a: f32| Color32::from_rgba_unmultiplied(0xff, 0x3a, 0x22, (a * 255.0) as u8);
    p.circle_filled(ctr, 7.5, red(0.55 * k));
    p.circle_filled(ctr, 4.5, red(0.9 * k));
    // The jewel's facets.
    for a in 0..6 {
        let a = std::f32::consts::TAU * a as f32 / 6.0;
        p.line_segment(
            [ctr, ctr + vec2(a.cos(), a.sin()) * 7.5],
            Stroke::new(1.0_f32, Color32::from_black_alpha(50)),
        );
    }
    p.circle_filled(ctr + vec2(-2.5, -2.5), 1.8, Color32::from_white_alpha(170));
    resp.on_hover_text(tr("Pilot lamp: brighter with the output's level"));
}

/// One file in a dark window: what it is, its name (or what happens
/// without it) and a line about it, with Load and Clear. Returns (load,
/// clear) clicks.
fn window(
    ui: &mut egui::Ui,
    th: &Theme,
    w: f32,
    what: &str,
    name: Option<(&str, &str, &str)>,
    empty: &str,
) -> (bool, bool) {
    let mut out = (false, false);
    let square = th.bevel.is_some();
    egui::Frame::none()
        .fill(Color32::from_rgb(0x0d, 0x0b, 0x09))
        .stroke(Stroke::new(1.0_f32, Color32::from_black_alpha(240)))
        .rounding(if square { 0.0 } else { 4.0 })
        .inner_margin(egui::Margin::symmetric(10.0, 6.0))
        .show(ui, |ui| {
            let inner = w - 20.0;
            ui.set_width(inner);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (r, _) = ui.allocate_exact_size(vec2(70.0, 30.0), Sense::hover());
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    &tr(what).to_uppercase(),
                    0.0,
                    egui::TextFormat {
                        font_id: FontId::proportional(10.0),
                        color: WINDOW_INK.gamma_multiply(0.8),
                        extra_letter_spacing: 1.2,
                        ..Default::default()
                    },
                );
                let g = ui.painter().layout_job(job);
                ui.painter().galley(
                    pos2(r.left(), r.center().y - g.size().y / 2.0),
                    g,
                    WINDOW_INK,
                );
                let btn_w = 118.0;
                let name_w = (inner - 70.0 - btn_w - 16.0).max(60.0);
                ui.allocate_ui(vec2(name_w, 30.0), |ui| {
                    ui.set_width(name_w);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        match name {
                            Some((n, meta, tip)) => {
                                let l = ui.add(
                                    egui::Label::new(
                                        RichText::new(n).size(12.5).monospace().color(WINDOW_INK),
                                    )
                                    .truncate(),
                                );
                                if !tip.is_empty() {
                                    l.on_hover_text(tip);
                                }
                                ui.label(
                                    RichText::new(meta)
                                        .size(10.0)
                                        .color(WINDOW_INK.gamma_multiply(0.7)),
                                );
                            }
                            None => {
                                ui.add_space(7.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(tr(empty))
                                            .size(11.0)
                                            .color(WINDOW_INK.gamma_multiply(0.65)),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(tr(empty));
                            }
                        }
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if name.is_some() && window_button(ui, tr("Clear")).clicked() {
                        out.1 = true;
                    }
                    if window_button(ui, tr("Load...")).clicked() {
                        out.0 = true;
                    }
                });
            });
        });
    out
}

/// A button on the dark window, in its light.
fn window_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let font = FontId::proportional(11.5);
    let tw = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE).size().x);
    let (r, resp) = ui.allocate_exact_size(vec2(tw + 18.0, 22.0), Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    p.rect_filled(r, 3.0, WINDOW_INK.gamma_multiply(if hot { 0.22 } else { 0.10 }));
    p.rect_stroke(r, 3.0, Stroke::new(1.0_f32, WINDOW_INK.gamma_multiply(if hot { 0.9 } else { 0.5 })));
    p.text(r.center(), Align2::CENTER_CENTER, label, font, WINDOW_INK);
    resp
}

fn khz(rate: f64) -> String {
    let k = rate / 1000.0;
    if (k - k.round()).abs() < 1e-6 {
        format!("{k:.0}")
    } else {
        format!("{k}")
    }
}

/// The amp slot's summary, read again only when its data changes: the
/// data holds the whole capture (often hundreds of KB of JSON), too much
/// to parse every frame. The data is told apart by its length and ends.
fn summary(data: Option<&str>) -> af2_fx::effects::amp::Summary {
    use std::hash::{Hash, Hasher};
    thread_local! {
        static LAST: std::cell::RefCell<Option<(u64, af2_fx::effects::amp::Summary)>> =
            const { std::cell::RefCell::new(None) };
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(d) = data {
        let b = d.as_bytes();
        b.len().hash(&mut h);
        b[..b.len().min(4096)].hash(&mut h);
        b[b.len().saturating_sub(4096)..].hash(&mut h);
    }
    let key = h.finish();
    LAST.with(|l| {
        let mut l = l.borrow_mut();
        match &*l {
            Some((k, s)) if *k == key => s.clone(),
            _ => {
                let s = af2_fx::effects::amp::summary(data);
                *l = Some((key, s.clone()));
                s
            }
        }
    })
}

fn pan_text(v: f64) -> String {
    if v.abs() < 1.0 {
        "C".into()
    } else if v < 0.0 {
        format!("L{:.0}", -v)
    } else {
        format!("R{v:.0}")
    }
}

// ------------------------------------------------------------ the head

/// The head's groups across the panel: (heading, weight).
const HEAD: [(&str, f32); 6] = [
    ("", 26.0),
    (mark("Gate"), 96.0),
    (mark("Preamp"), 216.0),
    (mark("Tone"), 204.0),
    (mark("Power"), 72.0),
    ("", 26.0),
];

fn head(ui: &mut egui::Ui, fx: &mut Fx, env: &Env, th: &Theme, sum: &af2_fx::effects::amp::Summary) {
    use af2_fx::effects::amp;
    let failed_id = env.key.with("amp-failed");
    let failed: Option<String> = ui.ctx().data(|d| d.get_temp(failed_id));
    let (shell, panel) = boxed(ui, th, HANDLE_H, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        // The name and the pilot lamp.
        // The capture.
        let meta = sum.model.as_ref().map(|m| {
            let mut s = m.kind.clone();
            if let Some(r) = m.rate {
                s += &format!(" · {} kHz", khz(r));
            }
            if !m.gear.is_empty() {
                s += &format!(" · {}", m.gear);
            }
            s
        });
        // The name, the capture's window and the pilot lamp in one row.
        let mut clicks = (false, false);
        let win_w = W - NAME_W - 34.0 - 2.0 * GAP;
        layout::row(ui, W, &[NAME_W, win_w + 2.0 * GAP, 34.0], |ui, i| match i {
            0 => {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(
                        RichText::new(tr("Amp Model").to_uppercase())
                            .size(15.0)
                            .strong()
                            .italics()
                            .extra_letter_spacing(3.0)
                            .color(c(th.accent)),
                    );
                    ui.label(
                        RichText::new(tr("capture rig"))
                            .size(10.5)
                            .italics()
                            .color(c(th.text_dim)),
                    );
                });
            }
            1 => {
                clicks = window(
                    ui,
                    th,
                    win_w,
                    mark("Capture"),
                    sum.model
                        .as_ref()
                        .map(|m| (m.name.as_str(), meta.as_deref().unwrap_or(""), m.detail.as_str())),
                    mark("None loaded: the rig plays without an amp in it."),
                );
            }
            _ => pilot(ui, env),
        });
        let (load_m, clear_m) = clicks;
        let warn = |ui: &mut egui::Ui, t: &str| {
            ui.add(
                egui::Label::new(RichText::new(t).size(10.5).color(c(th.meter_high))).wrap(),
            );
        };
        if let Some(f) = &failed {
            warn(ui, f);
        }
        if let Some(p) = &sum.problem {
            warn(ui, p);
        }
        if let Some(r) = sum.model.as_ref().and_then(|m| m.rate) {
            let here = f64::from(env.rate);
            if (r - here).abs() > 1.0 {
                warn(
                    ui,
                    &tr!(
                        "This capture was made at {0} kHz and plays here at {1} kHz, so its tone shifts a little. A session at {0} kHz plays it exactly.",
                        khz(r),
                        khz(here)
                    ),
                );
            }
        }
        if sum.model.as_ref().is_some_and(|m| m.has_cab) && fx.on("cab") {
            warn(
                ui,
                tr("This capture already has a cabinet in it: turn Cabinet off below, or it plays through two."),
            );
        }
        if load_m {
            if let Some(path) = crate::file_dialog::FileDialog::new()
                .add_filter("Amp capture", &["nam"])
                .pick_file()
            {
                match amp::with_model(fx.data.as_deref(), &path) {
                    Ok(d) => {
                        ui.ctx().data_mut(|d| d.remove::<String>(failed_id));
                        fx.new_data = Some(d);
                    }
                    Err(e) => {
                        let m = tr!("That capture did not load: {0}", e);
                        ui.ctx().data_mut(|d| d.insert_temp(failed_id, m));
                    }
                }
            }
        }
        if clear_m {
            fx.new_data = Some(amp::without(fx.data.as_deref(), true));
        }
        ui.add_space(2.0);
        // The groups' headings, then their controls, engraved lines
        // between them.
        let weights: Vec<f32> = HEAD.iter().map(|h| h.1).collect();
        layout::row(ui, W, &weights, |ui, i| {
            if !HEAD[i].0.is_empty() {
                heading(ui, th, HEAD[i].0);
            }
        });
        let top = ui.cursor().top();
        let h = layout::row(ui, W, &weights, |ui, i| match i {
            0 => parts::level_bar(ui, env, false, 82.0),
            1 => {
                ui.vertical_centered(|ui| {
                    toggle(ui, th, fx, "gate", mark("On"));
                    ui.add_space(2.0);
                    fx.knob(ui, "gate_db", 42.0, "Threshold", &[]);
                });
            }
            2 => {
                let iw = HEAD[2].1 * W / weights.iter().sum::<f32>();
                layout::row(ui, iw, &[1.1, 1.0, 1.0], |ui, k| match k {
                    0 => fx.knob(ui, "input", 58.0, "", &[]),
                    1 => fx.knob(ui, "boost", 50.0, "", &[]),
                    _ => fx.knob(ui, "tight", 50.0, "", &[]),
                });
            }
            3 => {
                let iw = HEAD[3].1 * W / weights.iter().sum::<f32>();
                layout::cells(ui, iw, 3, |ui, k| {
                    let key = ["bass", "middle", "treble"][k];
                    fx.knob(ui, key, 50.0, "", &[0.0]);
                });
            }
            4 => fx.knob(ui, "output", 58.0, "", &[]),
            _ => parts::level_bar(ui, env, true, 82.0),
        });
        let total: f32 = weights.iter().sum();
        let left = ui.min_rect().left();
        let mut x = left;
        for (k, wt) in weights.iter().enumerate() {
            x += W * wt / total;
            if (1..4).contains(&k) {
                let p = ui.painter();
                let (y0, y1) = (top - 16.0, top + h - 4.0);
                p.line_segment([pos2(x, y0), pos2(x, y1)], Stroke::new(1.0_f32, Color32::from_black_alpha(if th.dark { 120 } else { 50 })));
                p.line_segment(
                    [pos2(x + 1.0, y0), pos2(x + 1.0, y1)],
                    Stroke::new(1.0_f32, Color32::from_white_alpha(if th.dark { 16 } else { 90 })),
                );
            }
        }
    });
    let _ = panel;
    handle(ui.painter(), shell);
}

// ------------------------------------------------------------ the cabinet

/// The speakers of cabinet `cab` (by its name's "NxSS"): their centres
/// and radius inside `r`.
fn speakers(cab: &str, r: Rect) -> (Vec<Pos2>, f32) {
    let n: usize = cab
        .split('x')
        .next()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(1);
    let small = cab.contains("x10");
    let inner = r.shrink(10.0);
    match n {
        1 => (vec![inner.center()], inner.height().min(inner.width()) * 0.42),
        2 => {
            let rad = (inner.width() / 4.0).min(inner.height() / 2.0) * 0.9;
            let y = inner.center().y;
            (
                vec![
                    pos2(inner.center().x - inner.width() / 4.0, y),
                    pos2(inner.center().x + inner.width() / 4.0, y),
                ],
                rad,
            )
        }
        _ => {
            let rad = (inner.width() / 4.0).min(inner.height() / 4.0) * if small { 0.82 } else { 0.94 };
            let (cx, cy) = (inner.center().x, inner.center().y);
            let (dx, dy) = (inner.width() / 4.0, inner.height() / 4.0);
            (
                vec![
                    pos2(cx - dx, cy - dy),
                    pos2(cx + dx, cy - dy),
                    pos2(cx - dx, cy + dy),
                    pos2(cx + dx, cy + dy),
                ],
                rad,
            )
        }
    }
}

/// Where a mic sits on its speaker: `pos` 0..100 from the centre to the
/// edge, A to the left of centre and B to the right (a little apart so
/// both show at the centre).
fn mic_at(ctr: Pos2, rad: f32, pos: f64, b: bool) -> Pos2 {
    let f = (pos / 100.0).clamp(0.0, 1.0) as f32;
    let a = if b { -0.35f32 } else { std::f32::consts::PI + 0.35 };
    let d = 4.0 + f * (rad - 4.0);
    ctr + vec2(a.cos(), a.sin()) * d
}

/// The cabinet's front: grille cloth over the speakers, the mics on the
/// first speaker (`a`, `b`: position and distance), dimmed with a word
/// when a loaded response stands in for it.
fn front(ui: &mut egui::Ui, th: &Theme, fx: &Fx, cab: &str, ir_used: bool, cab_on: bool) {
    let (r, resp) = ui.allocate_exact_size(FRONT.size(), Sense::hover());
    let p = ui.painter_at(r);
    let square = th.bevel.is_some();
    let rad = if square { 0.0 } else { 4.0 };
    let tweed = cab.contains("Tweed");
    let vintage = cab.contains("Vintage") || cab.contains("Open");
    let (cloth, thread) = if tweed {
        ([0x8a, 0x76, 0x52], [0xb8, 0xa2, 0x76])
    } else if vintage {
        ([0x3a, 0x33, 0x2b], [0x6e, 0x62, 0x50])
    } else {
        ([0x24, 0x25, 0x27], [0x55, 0x58, 0x5c])
    };
    p.rect_filled(r, rad, c(cloth));
    // The weave: fine threads both ways.
    let step = 3.0;
    let mut x = r.left();
    while x < r.right() {
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0_f32, ca(thread, 50)));
        x += step;
    }
    let mut y = r.top();
    while y < r.bottom() {
        p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0_f32, Color32::from_black_alpha(45)));
        y += step;
    }
    // The speakers behind the cloth.
    let (cones, cr) = speakers(cab, r);
    for (k, ctr) in cones.iter().enumerate() {
        p.circle_filled(*ctr, cr, Color32::from_black_alpha(55));
        p.circle_stroke(*ctr, cr, Stroke::new(1.5_f32, Color32::from_black_alpha(90)));
        p.circle_stroke(*ctr, cr * 0.82, Stroke::new(1.0_f32, Color32::from_black_alpha(50)));
        p.circle_filled(*ctr, cr * 0.28, Color32::from_black_alpha(70));
        p.circle_stroke(*ctr, cr * 0.28, Stroke::new(1.0_f32, ca(thread, 60)));
        if k == 0 && cab_on && !ir_used {
            p.circle_stroke(*ctr, cr + 2.0, Stroke::new(1.5_f32, ca(th.accent, 150)));
        }
    }
    // The mics on the first speaker.
    if cab_on && !ir_used {
        let (ctr, cr) = (cones[0], cr);
        let max_d = fx.ctl("dist_a").map_or(30.0, |c| c.max);
        for (b, key) in [(false, "a"), (true, "b")] {
            let at = mic_at(ctr, cr, fx.get(&format!("pos_{key}")), b);
            let d = (fx.get(&format!("dist_{key}")) / max_d).clamp(0.0, 1.0) as f32;
            let col = if b { mic_b(th) } else { c(th.accent) };
            // The ring it hears: wider the further back it stands.
            let ring = 6.0 + d * cr * 0.9;
            p.circle_filled(at, ring, col.gamma_multiply(0.10));
            p.circle_stroke(at, ring, Stroke::new(1.0_f32, col.gamma_multiply(0.6)));
            p.circle_filled(at + vec2(1.0, 1.5), 5.5, Color32::from_black_alpha(120));
            p.circle_filled(at, 5.5, Color32::from_rgb(0x2b, 0x2c, 0x30));
            p.circle_stroke(at, 5.5, Stroke::new(1.5_f32, col));
            p.text(
                at + vec2(0.0, -ring - 7.0),
                Align2::CENTER_CENTER,
                if b { "B" } else { "A" },
                FontId::proportional(10.0),
                col,
            );
        }
    }
    if ir_used || !cab_on {
        p.rect_filled(r, rad, Color32::from_black_alpha(130));
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            if ir_used { tr("Loaded IR in use") } else { tr("Cabinet off") },
            FontId::proportional(12.0),
            Color32::from_gray(230),
        );
    }
    p.rect_stroke(r, rad, Stroke::new(2.0_f32, Color32::from_black_alpha(200)));
    resp.on_hover_text(tr(
        "The mics on the cabinet: Position moves each from the speaker's centre (bright) to its edge (dark); the ring widens as Distance takes it back",
    ));
}

/// A small picture of a mic: a dynamic's round head, a ribbon's long
/// grille, a condenser's big capsule on a body.
fn mic_icon(p: &egui::Painter, r: Rect, kind: usize, col: Color32) {
    let s = Stroke::new(1.4_f32, col);
    let ctr = r.center();
    match kind {
        0 => {
            p.circle_stroke(ctr + vec2(0.0, -4.0), 6.0, s);
            p.line_segment([ctr + vec2(-3.0, -4.0), ctr + vec2(3.0, -4.0)], s);
            p.line_segment([ctr + vec2(0.0, 2.0), ctr + vec2(0.0, 10.0)], Stroke::new(3.0_f32, col));
        }
        1 => {
            let body = Rect::from_center_size(ctr + vec2(0.0, -2.0), vec2(10.0, 18.0));
            p.rect_stroke(body, 4.0, s);
            for k in 0..4 {
                let y = body.top() + 4.0 + k as f32 * 3.4;
                p.line_segment([pos2(body.left() + 2.0, y), pos2(body.right() - 2.0, y)], Stroke::new(1.0_f32, col));
            }
            p.line_segment([pos2(ctr.x, body.bottom()), pos2(ctr.x, body.bottom() + 4.0)], s);
        }
        _ => {
            p.circle_stroke(ctr + vec2(0.0, -6.0), 5.0, s);
            let body = Rect::from_min_max(ctr + vec2(-3.5, -1.0), ctr + vec2(3.5, 11.0));
            p.rect_stroke(body, 1.5, s);
        }
    }
}

/// One mic's column: its heading, the kind by picture, Position,
/// Distance and Pan.
fn mic_column(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx, which: &str) {
    let b = which == "b";
    let col = if b { mic_b(th) } else { c(th.accent) };
    ui.vertical(|ui| {
        ui.set_width(MIC_COL);
        ui.spacing_mut().item_spacing.y = 4.0;
        let key = format!("mic_{which}");
        let choices = fx.ctl(&key).map(|c| c.choices.clone()).unwrap_or_default();
        let cur = (fx.get(&key).round().max(0.0) as usize).min(choices.len().saturating_sub(1));
        layout::centred(ui, MIC_COL, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (chip, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(chip.center(), 4.5, col);
                let name = if b { tr("Mic B") } else { tr("Mic A") };
                ui.label(RichText::new(name.to_uppercase()).size(10.5).strong().color(c(th.text)));
                if let Some(n) = choices.get(cur) {
                    ui.label(RichText::new(tr(n)).size(10.5).color(c(th.text_dim)));
                }
            });
        });
        layout::centred(ui, MIC_COL, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (k, n) in choices.iter().enumerate() {
                    let (r, resp) = ui.allocate_exact_size(vec2(40.0, 30.0), Sense::click());
                    let p = ui.painter();
                    let on = k == cur;
                    let hot = resp.hovered();
                    let square = th.bevel.is_some();
                    let rad = if square { 0.0 } else { 4.0 };
                    p.rect_filled(
                        r,
                        rad,
                        if on {
                            col.gamma_multiply(0.22)
                        } else if hot {
                            lerp(th.panel_raised, th.text, 0.14)
                        } else {
                            lerp(th.panel_raised, th.text, 0.05)
                        },
                    );
                    if square {
                        crate::skin::bevel(p, r, th, on);
                    } else {
                        p.rect_stroke(r, rad, Stroke::new(1.0_f32, if on { col } else { ca(th.border, 220) }));
                    }
                    mic_icon(p, r, k, if on || hot { col } else { c(th.text_dim) });
                    let tip = MIC_TIPS.get(k).map_or_else(|| tr(n).to_string(), |t| tr(t).to_string());
                    if resp.on_hover_text(tip).clicked() && !on {
                        fx.set(&key, k as f64);
                    }
                }
            });
        });
        let pos = format!("pos_{which}");
        let dist = format!("dist_{which}");
        let pan = format!("pan_{which}");
        layout::cells(ui, MIC_COL, 3, |ui, i| match i {
            0 => fx.knob_fmt(ui, &pos, 40.0, "Position", &[], &|v| {
                if v < 1.0 {
                    tr("Centre").to_string()
                } else if v > 99.0 {
                    tr("Edge").to_string()
                } else {
                    format!("{v:.0}%")
                }
            }),
            1 => fx.knob(ui, &dist, 40.0, "Distance", &[]),
            _ => fx.knob_fmt(ui, &pan, 40.0, "Pan", &[0.0], &|v| pan_text(v)),
        });
    });
}

/// Blend between the mics: a track from A's colour to B's with a thumb
/// (drag, wheel, double-click for the default) and a value box to type
/// in, its name under it.
fn blend(ui: &mut egui::Ui, th: &Theme, fx: &mut Fx) {
    let Some(k) = fx.k("mic_blend") else { return };
    let ctl = fx.ctls[k].clone();
    let fmt = |v: f64| {
        if v < 1.0 {
            "A".to_string()
        } else if v > 99.0 {
            "B".to_string()
        } else {
            format!("{:.0}/{v:.0}", 100.0 - v)
        }
    };
    let enabled = ui.is_enabled();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (r, mut resp) = ui.allocate_exact_size(vec2(FRONT.width() - 72.0, 22.0), Sense::click_and_drag());
        let mut v = f64::from(fx.vals[k]);
        let track = r.shrink2(vec2(8.0, 0.0));
        let span = ctl.max - ctl.min;
        if resp.double_clicked() {
            v = ctl.default;
        } else if resp.dragged() {
            let fine = ui.input(|i| i.modifiers.shift);
            v += f64::from(resp.drag_delta().x / track.width()) * span * if fine { 0.1 } else { 1.0 };
        }
        if resp.hovered() {
            v = widgets::wheel(ui, v, ctl.min, ctl.max, false);
        }
        let v = v.clamp(ctl.min, ctl.max);
        if v != f64::from(fx.vals[k]) {
            fx.vals[k] = v as f32;
            resp.mark_changed();
        }
        fx.track(&resp);
        let p = ui.painter();
        let (ca_, cb_) = (c(th.accent), mic_b(th));
        let fade = |col: Color32| if enabled { col } else { col.gamma_multiply(0.4) };
        let groove = Rect::from_center_size(track.center(), vec2(track.width(), 6.0));
        let mut m = egui::Mesh::default();
        m.colored_vertex(groove.left_top(), fade(ca_));
        m.colored_vertex(groove.right_top(), fade(cb_));
        m.colored_vertex(groove.right_bottom(), fade(cb_));
        m.colored_vertex(groove.left_bottom(), fade(ca_));
        m.add_triangle(0, 1, 2);
        m.add_triangle(0, 2, 3);
        p.add(Shape::mesh(m));
        p.rect_stroke(groove, 3.0, Stroke::new(1.0_f32, Color32::from_black_alpha(160)));
        p.text(r.left_center(), Align2::LEFT_CENTER, "A", FontId::proportional(9.0), fade(ca_));
        p.text(r.right_center(), Align2::RIGHT_CENTER, "B", FontId::proportional(9.0), fade(cb_));
        let x = track.left() + track.width() * ((v - ctl.min) / span) as f32;
        let thumb = Rect::from_center_size(pos2(x, r.center().y), vec2(10.0, 18.0));
        let hot = resp.hovered() || resp.dragged();
        p.rect_filled(thumb.translate(vec2(0.0, 1.5)), 3.0, Color32::from_black_alpha(90));
        p.rect_filled(thumb, 3.0, lerp(th.panel_raised, th.text, if hot { 0.45 } else { 0.3 }));
        p.rect_stroke(thumb, 3.0, Stroke::new(1.0_f32, Color32::from_black_alpha(200)));
        p.line_segment(
            [pos2(x, thumb.top() + 4.0), pos2(x, thumb.bottom() - 4.0)],
            Stroke::new(1.5_f32, fade(c(th.text))),
        );
        resp.on_hover_text(tr("Mic Blend"));
        let mut bv = f64::from(fx.vals[k]);
        let b = widgets::value_box(ui, fx.uid.with(("blend-box", k)), &mut bv, ctl.min, ctl.max, false, 60.0, &fmt);
        if b.changed() {
            fx.vals[k] = bv.clamp(ctl.min, ctl.max) as f32;
        }
        fx.track(&b);
    });
    ui.label(RichText::new(tr("Blend")).size(10.5).color(c(th.text)));
}

fn cabinet(ui: &mut egui::Ui, fx: &mut Fx, env: &Env, th: &Theme, sum: &af2_fx::effects::amp::Summary) {
    use af2_fx::effects::{amp, amp_rig};
    let failed_id = env.key.with("amp-failed");
    let ir_used = fx.on("cab") && fx.on("use_ir") && sum.ir.is_some();
    let cur = (fx.get("cab_type").round().max(0.0) as usize).min(amp_rig::CABS.len() - 1);
    let (shell, _) = boxed(ui, th, 0.0, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        // The cabinet's switches.
        layout::centred(ui, W, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                toggle(ui, th, fx, "cab", mark("Cabinet"));
                ui.add_enabled_ui(fx.on("cab") && !ir_used, |ui| {
                    egui::ComboBox::from_id_salt(fx.uid.with("cab-type"))
                        .selected_text(amp_rig::CABS[cur])
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            for (k, n) in amp_rig::CABS.iter().enumerate() {
                                if ui.selectable_label(k == cur, *n).clicked() {
                                    fx.set("cab_type", k as f64);
                                }
                            }
                        })
                        .response
                        .on_hover_text(tr("The built-in cabinet the mics are on"));
                });
                if sum.ir.is_some() {
                    toggle(ui, th, fx, "use_ir", mark("Use IR"));
                }
                toggle(ui, th, fx, "level", mark("Level Match"));
            });
        });
        let ir_meta = sum
            .ir
            .as_ref()
            .map(|(_, ms, rate)| format!("{ms} ms · {} kHz", khz(f64::from(*rate))));
        let (load_c, clear_c) = window(
            ui,
            th,
            W,
            mark("Cab IR"),
            sum.ir
                .as_ref()
                .map(|(n, _, _)| (n.as_str(), ir_meta.as_deref().unwrap_or(""), "")),
            mark("Optional: load your own cabinet impulse response (.wav)."),
        );
        if load_c {
            if let Some(path) = crate::file_dialog::FileDialog::new()
                .add_filter("Audio", &["wav", "flac", "aif", "aiff", "mp3", "ogg"])
                .pick_file()
            {
                match amp::with_ir(fx.data.as_deref(), &path) {
                    Ok(d) => {
                        ui.ctx().data_mut(|d| d.remove::<String>(failed_id));
                        fx.new_data = Some(d);
                    }
                    Err(e) => {
                        let m = tr!("That cabinet did not load: {0}", e);
                        ui.ctx().data_mut(|d| d.insert_temp(failed_id, m));
                    }
                }
            }
        }
        if clear_c {
            fx.new_data = Some(amp::without(fx.data.as_deref(), false));
        }
        ui.add_space(4.0);
        // The mics either side of the cabinet's front, Blend under it.
        let mics_on = fx.on("cab") && !ir_used;
        let cab_on = fx.on("cab");
        layout::row(ui, W, &[MIC_COL, FRONT.width() + 2.0 * GAP, MIC_COL], |ui, i| match i {
            1 => {
                ui.vertical_centered(|ui| {
                    front(ui, th, fx, amp_rig::CABS[cur], ir_used, cab_on);
                    ui.add_space(6.0);
                    ui.add_enabled_ui(mics_on, |ui| blend(ui, th, fx));
                });
            }
            k => {
                ui.add_enabled_ui(mics_on, |ui| {
                    mic_column(ui, th, fx, if k == 0 { "a" } else { "b" });
                });
            }
        });
        ui.add_space(2.0);
        // The room, and a word on the rig.
        let room_w = 3.0 * layout::CELL + 2.0 * layout::PAD;
        layout::row(ui, W, &[room_w, GAP, W - room_w - GAP], |ui, i| match i {
            0 => {
                layout::groups(ui, th, room_w, &[(mark("Room"), 1.0)], |ui, _| {
                    let iw = ui.available_width();
                    layout::cells(ui, iw, 3, |ui, k| match k {
                        0 => fx.knob(ui, "room", 42.0, "Room", &[]),
                        1 => fx.knob(ui, "room_size", 42.0, "Size", &[]),
                        _ => fx.knob(ui, "double", 42.0, "Double", &[]),
                    });
                });
            }
            2 => {
                let iw = W - room_w - GAP;
                layout::note(
                    ui,
                    iw,
                    RichText::new(tr(if ir_used {
                        "Your loaded IR stands in for the built-in cabinet and mics (Use IR off to hear them). Boost and Tight push and tighten the amp; Room and Double make it stereo."
                    } else {
                        "Boost and Tight push the amp harder and tighten its lows, like a pedal in front. Blend mixes the two mics. Room and Double make it stereo."
                    }))
                    .size(10.5)
                    .italics()
                    .color(c(th.text_dim)),
                );
            }
            _ => {}
        });
    });
    corners(ui.painter(), shell);
}

pub fn panel(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = space::tinted(&env.th, &LOOK);
    let sum = summary(fx.data.as_deref());
    space::with_theme(ui, &th, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        head(ui, fx, env, &th, &sum);
        ui.add_space(3.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        cabinet(ui, fx, env, &th, &sum);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cabinets_and_mics_are_placed() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), FRONT.size());
        for cab in af2_fx::effects::amp_rig::CABS {
            let (cones, rad) = speakers(cab, r);
            let want = cab.split('x').next().unwrap().parse::<usize>().unwrap();
            assert_eq!(cones.len(), want, "{cab}");
            for c in &cones {
                assert!(r.contains_rect(Rect::from_center_size(*c, vec2(rad, rad) * 2.0)), "{cab}");
            }
        }
        let ctr = pos2(100.0, 100.0);
        // Centre to edge, A on the left and B on the right.
        assert!((mic_at(ctr, 50.0, 100.0, false) - ctr).length() > 49.0);
        assert!(mic_at(ctr, 50.0, 50.0, false).x < ctr.x);
        assert!(mic_at(ctr, 50.0, 50.0, true).x > ctr.x);
        assert_eq!(pan_text(-30.0), "L30");
        assert_eq!(khz(44_100.0), "44.1");
    }
}
