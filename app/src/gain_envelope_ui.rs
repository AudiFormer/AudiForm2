// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Gain Envelope's editor in the Effect panel: the selection's sound
//! with a gain line over it. Click to add a point, drag points to shape
//! the line, double-click or right-click a point to remove it. The sound
//! is drawn twice, as it is (dim) and as it will be (bright), so the
//! effect of the line shows before Apply.

use egui::{pos2, vec2, Color32, Pos2, Rect, RichText, Sense, Stroke};

use af2_dsp::Envelope;

use crate::i18n::tr;
use crate::state::State;
use crate::theme::c;

/// Height of the drawing, in points.
const HEIGHT: f32 = 190.0;
/// Point handles: drawn radius, and how close a click must be to take one.
const DOT: f32 = 5.0;
const GRAB: f32 = 9.0;
/// The gain lines with labels.
const MARKS: [f32; 5] = [12.0, 0.0, -12.0, -24.0, -48.0];

/// Where a gain sits, 0 (bottom, -60 dB) to 1 (top, +20 dB).
fn level(db: f32) -> f32 {
    (db - Envelope::MIN_DB) / (Envelope::MAX_DB - Envelope::MIN_DB)
}

fn db_of(level: f32) -> f32 {
    Envelope::MIN_DB + level.clamp(0.0, 1.0) * (Envelope::MAX_DB - Envelope::MIN_DB)
}

/// The peak of each of `cols` columns across the selection, all channels
/// together. Reads at most a few hundred samples a column, enough for a
/// picture.
fn columns(st: &State, cols: usize) -> Vec<f32> {
    let Some(d) = st.doc() else {
        return Vec::new();
    };
    let r = d.target();
    let len = r.end.saturating_sub(r.start);
    if len == 0 || cols == 0 {
        return Vec::new();
    }
    let mut out = vec![0.0f32; cols];
    let mut buf = vec![0.0f32; 384];
    for ch in &d.buf.channels {
        for (k, peak) in out.iter_mut().enumerate() {
            let a = r.start + len * k / cols;
            let b = (r.start + len * (k + 1) / cols).max(a + 1).min(r.end);
            let n = (b - a).min(buf.len());
            ch.read(a, &mut buf[..n]);
            for s in &buf[..n] {
                *peak = peak.max(s.abs());
            }
        }
    }
    out
}

/// Ready-made shapes.
fn presets() -> [(&'static str, Envelope); 5] {
    let e = |pts: &[(f32, f32)], smooth| Envelope {
        smooth,
        points: pts.to_vec(),
    };
    [
        ("Flat", e(&[(0.0, 0.0), (1.0, 0.0)], false)),
        ("Swell", e(&[(0.0, -24.0), (0.6, -3.0), (1.0, 0.0)], true)),
        ("Dip", e(&[(0.0, 0.0), (0.3, -12.0), (0.7, -12.0), (1.0, 0.0)], true)),
        (
            "Fade In and Out",
            e(&[(0.0, -60.0), (0.15, 0.0), (0.85, 0.0), (1.0, -60.0)], true),
        ),
        ("Ramp Down", e(&[(0.0, 0.0), (1.0, -18.0)], false)),
    ]
}

/// Draws the editor and edits `vals` (the effect's stored values).
pub fn editor(ui: &mut egui::Ui, st: &State, vals: &mut Vec<f32>) {
    let th = st.theme.clone();
    let mut env = Envelope::from_values(vals);
    let w = ui.available_width().max(240.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, HEIGHT), Sense::click_and_drag());
    let plot = rect.shrink2(vec2(30.0, 8.0)).translate(vec2(12.0, 0.0));
    let to_screen = |t: f32, db: f32| {
        pos2(
            plot.left() + t * plot.width(),
            plot.bottom() - level(db) * plot.height(),
        )
    };
    let from_screen = |p: Pos2| {
        (
            ((p.x - plot.left()) / plot.width()).clamp(0.0, 1.0),
            db_of((plot.bottom() - p.y) / plot.height()),
        )
    };

    // Which point a press lands on, kept while the drag lasts.
    let drag_id = ui.id().with("gain-env-drag");
    let mut dragging: Option<usize> = ui.data(|d| d.get_temp(drag_id));
    let near = |p: Pos2, env: &Envelope| {
        env.points
            .iter()
            .enumerate()
            .map(|(i, &(t, db))| (i, to_screen(t, db).distance(p)))
            .filter(|&(_, d)| d <= GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    let hover = resp.hover_pos();
    let hovered = hover.and_then(|p| near(p, &env));

    if resp.drag_started() {
        if let Some(p) = resp.interact_pointer_pos() {
            dragging = near(p, &env).or_else(|| {
                // A press on empty space puts a point there and takes it.
                let (t, db) = from_screen(p);
                env.points.push((t, db));
                env.points.sort_by(|a, b| a.0.total_cmp(&b.0));
                env.points.iter().position(|&q| q == (t, db))
            });
        }
    }
    if resp.dragged() {
        if let (Some(i), Some(p)) = (dragging, resp.interact_pointer_pos()) {
            if i < env.points.len() {
                let (mut t, db) = from_screen(p);
                // A point stays between its neighbours.
                let lo = if i == 0 { 0.0 } else { env.points[i - 1].0 + 1e-4 };
                let hi = env.points.get(i + 1).map_or(1.0, |q| q.0 - 1e-4);
                t = t.clamp(lo, hi.max(lo));
                env.points[i] = (t, db);
            }
        }
    }
    if resp.drag_stopped() {
        dragging = None;
    }
    if resp.clicked() && dragging.is_none() {
        if let Some(p) = resp.interact_pointer_pos() {
            if near(p, &env).is_none() {
                let (t, db) = from_screen(p);
                env.points.push((t, db));
                env.points.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
    }
    if (resp.double_clicked() || resp.secondary_clicked()) && env.points.len() > 2 {
        if let Some(i) = resp.interact_pointer_pos().and_then(|p| near(p, &env)) {
            env.points.remove(i);
            dragging = None;
        }
    }
    ui.data_mut(|d| match dragging {
        Some(i) => d.insert_temp(drag_id, i),
        None => d.remove::<usize>(drag_id),
    });

    // ---- drawing
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, c(th.wave_background));
    let grid = c(th.grid);
    let dim = c(th.text_dim);
    for db in MARKS {
        let y = to_screen(0.0, db).y;
        let stroke = if db == 0.0 {
            Stroke::new(1.0_f32, dim.gamma_multiply(0.8))
        } else {
            Stroke::new(1.0_f32, grid)
        };
        painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], stroke);
        painter.text(
            pos2(rect.left() + 6.0, y),
            egui::Align2::LEFT_CENTER,
            if db > 0.0 { format!("+{db:.0}") } else { format!("{db:.0}") },
            egui::FontId::proportional(10.0),
            dim,
        );
    }
    // The sound, before (dim) and after (bright), mirrored about the middle.
    let cols = (plot.width() / 2.0).max(1.0) as usize;
    let peaks = columns(st, cols);
    let mid = plot.center().y;
    let half = plot.height() * 0.42;
    let before = c(th.wave_peak).gamma_multiply(0.28);
    let after = c(th.wave_peak);
    for (k, &pk) in peaks.iter().enumerate() {
        let t = (k as f32 + 0.5) / cols as f32;
        let x = plot.left() + t * plot.width();
        let a = pk.min(1.0) * half;
        let g = af2_core::time::db_to_gain(env.db_at(t));
        let b = (pk * g).min(1.5) * half;
        painter.line_segment([pos2(x, mid - a), pos2(x, mid + a)], Stroke::new(1.6_f32, before));
        painter.line_segment([pos2(x, mid - b), pos2(x, mid + b)], Stroke::new(1.6_f32, after));
    }
    if peaks.is_empty() {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            tr("Open a file to see its sound here"),
            egui::FontId::proportional(11.0),
            dim,
        );
    }
    // The gain line, with a soft band under it.
    let accent = c(th.accent);
    let line: Vec<Pos2> = (0..=160)
        .map(|i| {
            let t = i as f32 / 160.0;
            to_screen(t, env.db_at(t))
        })
        .collect();
    let floor = plot.bottom();
    for pair in line.windows(2) {
        let quad = vec![pair[0], pair[1], pos2(pair[1].x, floor), pos2(pair[0].x, floor)];
        painter.add(egui::Shape::convex_polygon(
            quad,
            accent.gamma_multiply(0.07),
            Stroke::NONE,
        ));
    }
    painter.add(egui::Shape::line(line, Stroke::new(2.2_f32, accent)));
    for (i, &(t, db)) in env.points.iter().enumerate() {
        let p = to_screen(t, db);
        let hot = Some(i) == hovered || Some(i) == dragging;
        painter.circle(
            p,
            if hot { DOT + 1.5 } else { DOT },
            if hot { accent } else { c(th.wave_background) },
            Stroke::new(2.0_f32, accent),
        );
    }
    // What the pointer is over: the point's place and gain, else the line's.
    if let Some(p) = hover.filter(|p| plot.expand(4.0).contains(*p)) {
        let (t, db) = match dragging.or(hovered) {
            Some(i) => env.points[i],
            None => {
                let (t, _) = from_screen(p);
                (t, env.db_at(t))
            }
        };
        let text = format!("{:.0}%   {}{:.1} dB", t * 100.0, if db > 0.0 { "+" } else { "" }, db);
        let tag = painter.layout_no_wrap(text, egui::FontId::monospace(11.0), c(th.text));
        let at = pos2(
            (rect.right() - tag.size().x - 10.0).max(rect.left()),
            rect.top() + 6.0,
        );
        painter.rect_filled(
            Rect::from_min_size(at - vec2(4.0, 2.0), tag.size() + vec2(8.0, 4.0)),
            3.0,
            c(th.panel_raised).gamma_multiply(0.92),
        );
        painter.galley(at, tag, Color32::WHITE);
    }
    painter.rect_stroke(rect, 6.0, Stroke::new(1.0_f32, c(th.border)));
    if hovered.is_some() || dragging.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }

    // ---- under the drawing
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut env.smooth, tr("Smooth curves"))
            .on_hover_text(tr("Join the points with a curve instead of straight lines"));
        ui.separator();
        for (name, shape) in presets() {
            if ui.small_button(tr(name)).clicked() {
                env = shape;
            }
        }
    });
    ui.label(
        RichText::new(tr(
            "Click to add a point, drag to move it, double-click or right-click to remove it.",
        ))
        .size(10.0)
        .color(dim),
    );
    *vals = env.to_values();
}
