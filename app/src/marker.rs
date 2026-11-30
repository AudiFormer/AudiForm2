// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The `marker` chrome: buttons drawn with felt-tip pens on paper. A
//! button is a slightly crooked box, coloured in with diagonal pen
//! strokes, its outline gone over by hand (the line swelling and thinning,
//! its corners overshooting a little). Off, it's the paper colour with a
//! dark outline; on, it's coloured in with the theme's accent and its
//! label in the paper colour, like hand-lettered signs. Each button keeps
//! its own wobble (seeded by where it is), so nothing jitters.

use egui::epaint::ClippedShape;
use egui::layers::ShapeIdx;
use egui::{pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke};

use crate::theme::{c, Rgb, Theme};

/// The chrome is on for this theme.
pub fn on(th: &Theme) -> bool {
    th.chrome == "marker"
}

fn hash(a: u32) -> f32 {
    let mut x = a.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

fn seed_of(r: Rect) -> u32 {
    (r.left() as i32 as u32).wrapping_mul(73_856_093)
        ^ (r.top() as i32 as u32).wrapping_mul(19_349_663)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2]))
}

/// The box's corners, each a little off.
fn corners(r: Rect, s: u32) -> [Pos2; 4] {
    let j = |k: u32| (hash(s.wrapping_add(k)) - 0.5) * 2.4;
    [
        pos2(r.left() + j(1), r.top() + j(2)),
        pos2(r.right() + j(3), r.top() + j(4)),
        pos2(r.right() + j(5), r.bottom() + j(6)),
        pos2(r.left() + j(7), r.bottom() + j(8)),
    ]
}

/// One hand-drawn line from `a` to `b`: a felt-tip stroke that swells and
/// thins, and runs a little past each end.
fn pen_line(p: &Painter, a: Pos2, b: Pos2, w: f32, col: Color32, s: u32) {
    let d = b - a;
    let len = d.length().max(1.0);
    let dir = d / len;
    let n = vec2(-dir.y, dir.x);
    let over = 1.5 + hash(s) * 2.0;
    let steps = ((len / 3.0) as usize).clamp(4, 60);
    let ph = hash(s.wrapping_add(9)) * 6.28;
    let bow = (hash(s.wrapping_add(5)) - 0.5) * 1.6;
    let mut prev: Option<(Pos2, f32)> = None;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let along = -over + t * (len + 2.0 * over);
        let sway = (t * std::f32::consts::PI).sin() * bow;
        let pt = a + dir * along + n * sway;
        let wt = w
            * (0.75 + 0.35 * (t * 5.0 + ph).sin().abs())
            * (0.55 + 0.45 * (t * std::f32::consts::PI).sin().max(0.35));
        if let Some((q, qw)) = prev {
            p.line_segment([q, pt], Stroke::new((qw + wt) * 0.5, col));
        }
        prev = Some((pt, wt));
    }
}

/// A felt-tip box over `rect`: coloured in (`fill`, None: paper only) and
/// outlined by hand.
pub fn pen_box(p: &Painter, rect: Rect, fill: Option<Rgb>, paper: Rgb, ink: Rgb, hover: f32) {
    let s = seed_of(rect);
    let k = corners(rect, s);
    let base = match fill {
        Some(f) => mix(f, paper, 0.08 * hover),
        None => mix(paper, ink, 0.06 * hover),
    };
    p.add(Shape::convex_polygon(k.to_vec(), base, Stroke::NONE));
    // Coloured in with diagonal strokes, a shade apart, inside the box.
    if let Some(f) = fill {
        let clip = p.with_clip_rect(rect.shrink(1.0).intersect(p.clip_rect()));
        let dark = mix(f, [0, 0, 0], 0.16);
        let lite = mix(f, [255, 255, 255], 0.14);
        let step = 2.4;
        let mut x = rect.left() - rect.height();
        let mut i = 0u32;
        while x < rect.right() {
            let col = if hash(s.wrapping_add(100 + i)) > 0.5 {
                dark
            } else {
                lite
            };
            let col = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 24);
            clip.line_segment(
                [
                    pos2(x, rect.bottom() + 1.0),
                    pos2(x + rect.height() * 0.9, rect.top() - 1.0),
                ],
                Stroke::new(1.2 + hash(s.wrapping_add(200 + i)) * 1.0, col),
            );
            x += step + hash(s.wrapping_add(300 + i)) * 2.0;
            i += 1;
        }
    }
    let ink = c(ink);
    for e in 0..4u32 {
        pen_line(
            p,
            k[e as usize],
            k[((e + 1) % 4) as usize],
            1.7,
            ink,
            s.wrapping_add(e * 17),
        );
    }
}

/// egui's own widgets in paper and ink: flat paper buttons with a dark
/// edge; selected ones in the accent.
pub fn visuals(th: &Theme, v: &mut egui::Visuals) {
    let ink = Stroke::new(1.4_f32, c(th.border));
    let w = &mut v.widgets;
    for (st, k) in [
        (&mut w.inactive, 0.0),
        (&mut w.hovered, 0.18),
        (&mut w.active, 0.35),
        (&mut w.open, 0.25),
    ] {
        let fill = mix(th.panel, th.panel_raised, k);
        st.bg_fill = fill;
        st.weak_bg_fill = fill;
        st.bg_stroke = ink;
        st.rounding = egui::Rounding::ZERO;
    }
    w.noninteractive.bg_stroke = ink;
    w.noninteractive.rounding = egui::Rounding::ZERO;
    v.selection.bg_fill = c(th.accent);
    v.selection.stroke = Stroke::new(1.0_f32, c(th.meander_bg.unwrap_or(th.panel)));
}

/// One hand-drawn line as shapes (see [`pen_line`]).
fn pen_shapes(out: &mut Vec<Shape>, a: Pos2, b: Pos2, w: f32, col: Color32, s: u32) {
    let d = b - a;
    let len = d.length().max(1.0);
    let dir = d / len;
    let n = vec2(-dir.y, dir.x);
    let over = 1.0 + hash(s) * 2.0;
    let steps = ((len / 4.0) as usize).clamp(4, 80);
    let ph = hash(s.wrapping_add(9)) * 6.28;
    let bow = (hash(s.wrapping_add(5)) - 0.5) * (1.0 + len * 0.004).min(3.0);
    let mut prev: Option<(Pos2, f32)> = None;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let along = -over + t * (len + 2.0 * over);
        let pt = a + dir * along + n * ((t * std::f32::consts::PI).sin() * bow);
        let wt = w
            * (0.7 + 0.4 * (t * 5.0 + ph).sin().abs())
            * (0.55 + 0.45 * (t * std::f32::consts::PI).sin().max(0.35));
        if let Some((q, qw)) = prev {
            out.push(Shape::line_segment(
                [q, pt],
                Stroke::new((qw + wt) * 0.5, col),
            ));
        }
        prev = Some((pt, wt));
    }
}

/// A rectangle egui painted, redrawn by hand: its fill on a slightly
/// crooked box, coloured-in strokes if it's the accent, a felt-tip edge
/// if it had one.
fn sketched(r: Rect, fill: Color32, outline: Option<Color32>, accent: bool) -> Shape {
    let s = seed_of(r);
    let k = corners(r, s);
    let mut out = Vec::new();
    if fill.a() > 0 {
        out.push(Shape::convex_polygon(k.to_vec(), fill, Stroke::NONE));
    }
    if accent {
        // Diagonal pen strokes, clipped to the box by hand (each segment
        // cut to the rectangle).
        let mut x = r.left() - r.height();
        let mut i = 0u32;
        while x < r.right() {
            let (mut p0, mut p1) = (pos2(x, r.bottom()), pos2(x + r.height(), r.top()));
            // Clip to [left, right].
            if p0.x < r.left() {
                p0 = pos2(r.left(), r.bottom() - (r.left() - p0.x));
            }
            if p1.x > r.right() {
                p1 = pos2(r.right(), r.top() + (p1.x - r.right()));
            }
            if p1.x > p0.x {
                let lite = hash(s.wrapping_add(100 + i)) > 0.5;
                let col = if lite {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 13)
                } else {
                    Color32::from_rgba_unmultiplied(0, 0, 0, 12)
                };
                out.push(Shape::line_segment(
                    [p0, p1],
                    Stroke::new(1.2 + hash(s.wrapping_add(200 + i)) * 1.0, col),
                ));
            }
            x += 2.2 + hash(s.wrapping_add(300 + i)) * 1.4;
            i += 1;
        }
    }
    if let Some(ink) = outline {
        for e in 0..4u32 {
            pen_shapes(
                &mut out,
                k[e as usize],
                k[((e + 1) % 4) as usize],
                1.6,
                ink,
                s.wrapping_add(e * 17),
            );
        }
    }
    Shape::Vec(out)
}

/// After the frame is laid out: every box egui drew with the theme's ink
/// edge (buttons, fields, groups) and every small accent-filled one
/// (a selected tab or toggle) is redrawn by hand.
pub fn sketch_frame(ctx: &egui::Context, th: &Theme) {
    if !on(th) {
        return;
    }
    let ink = c(th.border);
    let accent = c(th.accent);
    let mut layers: Vec<egui::LayerId> = ctx.memory(|m| m.layer_ids().collect());
    if !layers.contains(&egui::LayerId::background()) {
        layers.insert(0, egui::LayerId::background());
    }
    let paper = c(th.meander_bg.unwrap_or(th.panel));
    let darks = [c(th.text), c(th.text_dim), ink];
    ctx.graphics_mut(|g| {
        for id in layers {
            let Some(list) = g.get_mut(id) else { continue };
            // Purple boxes seen so far in this layer: what's drawn on them
            // afterwards (labels, icons) turns paper yellow.
            let mut purple: Vec<Rect> = Vec::new();
            for i in 0..list.next_idx().0 {
                list.mutate_shape(ShapeIdx(i), |cs: &mut ClippedShape| match &mut cs.shape {
                    Shape::Rect(rs) => {
                        let r = rs.rect;
                        if r.width() < 8.0 || r.height() < 8.0 {
                            return;
                        }
                        let edged = rs.stroke.width >= 0.5 && rs.stroke.color == ink;
                        let filled = rs.fill == accent;
                        let chosen = filled
                            && rs.stroke.width < 0.5
                            && r.height() < 60.0
                            && r.width() < 500.0;
                        if filled && r.height() < 60.0 && r.width() < 500.0 {
                            purple.push(r);
                        }
                        if edged || chosen {
                            cs.shape = sketched(r, rs.fill, Some(ink), filled);
                        }
                    }
                    Shape::Text(ts) => {
                        let at = ts.visual_bounding_rect().center();
                        if purple.iter().any(|r| r.contains(at)) {
                            ts.override_text_color = Some(paper);
                        }
                    }
                    Shape::LineSegment { points, stroke } => {
                        let at = points[0].lerp(points[1], 0.5);
                        if let egui::epaint::ColorMode::Solid(col) = stroke.color {
                            if darks.contains(&col) && purple.iter().any(|r| r.contains(at)) {
                                stroke.color = egui::epaint::ColorMode::Solid(paper);
                            }
                        }
                    }
                    Shape::Path(ps) => {
                        let at = ps.visual_bounding_rect().center();
                        if purple.iter().any(|r| r.contains(at)) {
                            if let egui::epaint::ColorMode::Solid(col) = ps.stroke.color {
                                if darks.contains(&col) {
                                    ps.stroke.color = egui::epaint::ColorMode::Solid(paper);
                                }
                            }
                            if darks.contains(&ps.fill) {
                                ps.fill = paper;
                            }
                        }
                    }
                    _ => {}
                });
            }
        }
    });
}
