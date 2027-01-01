// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Gain Envelope. Its line is drawn and edited on the waveform itself,
//! over the selection (or the whole file): click the line to add a point,
//! drag points to shape it, double-click or right-click a point to remove
//! it. The waveform is drawn as it will be, and a playing file is heard
//! through it, until Apply. The window holds the shape in miniature, the
//! ready-made shapes, Smooth curves, Apply and Reset.

use egui::{pos2, vec2, Color32, Pos2, Rect, RichText, Sense, Stroke};

use af2_core::automation::{Curve, Lane, LanePoint, LaneTarget};
use af2_dsp::Effect;

use af2_dsp::Envelope;

use crate::i18n::tr;
use crate::state::{Mode, State};
use crate::theme::c;

/// Height of the window's miniature, in points.
const HEIGHT: f32 = 64.0;
/// Point handles: drawn radius, and how close a click must be to take one.
const DOT: f32 = 5.0;
const GRAB: f32 = 10.0;
/// How close to the line the pointer takes it rather than the waveform.
const LINE_GRAB: f32 = 7.0;
/// The gain lines with labels.
const MARKS: [f32; 5] = [12.0, 0.0, -12.0, -24.0, -48.0];

/// Where a gain sits, 0 (bottom, -60 dB) to 1 (top, +20 dB).
fn level(db: f32) -> f32 {
    (db - Envelope::MIN_DB) / (Envelope::MAX_DB - Envelope::MIN_DB)
}

fn db_of(level: f32) -> f32 {
    Envelope::MIN_DB + level.clamp(0.0, 1.0) * (Envelope::MAX_DB - Envelope::MIN_DB)
}

/// The line being edited, when the Gain Envelope's window is open on the
/// file in the Waveform editor, and the stretch of the file (seconds) it
/// runs across.
pub fn active(st: &State) -> Option<(Envelope, (f64, f64))> {
    if !st.effect_dialog || st.fx_pick.is_some() || st.effect != Effect::GainEnvelope || st.mode != Mode::Waveform {
        return None;
    }
    let d = st.doc()?;
    let r = d.target();
    if r.end <= r.start {
        return None;
    }
    let rate = f64::from(d.buf.rate.max(1));
    let env = Envelope::from_values(&st.effect_values(Effect::GainEnvelope));
    Some((env, (r.start as f64 / rate, r.end as f64 / rate)))
}

/// A line that changes nothing (every point at 0 dB).
fn flat(env: &Envelope) -> bool {
    env.points.iter().all(|p| p.1.abs() < 1e-3)
}

/// The gain the line gives at `t` seconds of the file (1 outside it).
pub fn gain_at(env: &Envelope, span: (f64, f64), t: f64) -> f32 {
    if t < span.0 || t > span.1 {
        return 1.0;
    }
    af2_core::time::db_to_gain(env.db_at(((t - span.0) / (span.1 - span.0).max(1e-9)) as f32))
}

/// The line as a clip's volume lane, to play the file through it.
pub fn lane(st: &State) -> Option<Lane> {
    let (env, span) = active(st).filter(|(e, _)| !flat(e))?;
    let len = span.1 - span.0;
    let at = |t: f32| LanePoint { time: span.0 + f64::from(t) * len, value: f64::from(env.db_at(t)), curve: Curve::Linear };
    let mut lane = Lane::new(LaneTarget::Volume);
    let end = st.doc().map_or(0.0, |d| d.duration());
    // Outside a selection the file plays as it is.
    if span.0 > 1e-6 {
        lane.points.push(LanePoint { time: (span.0 - 1e-4).max(0.0), value: 0.0, curve: Curve::Linear });
    }
    let mut ts: Vec<f32> = vec![0.0, 1.0];
    ts.extend(env.points.iter().map(|p| p.0));
    if env.smooth {
        for w in env.points.windows(2) {
            ts.extend((1..24).map(|k| w[0].0 + (w[1].0 - w[0].0) * k as f32 / 24.0));
        }
    }
    ts.sort_by(f32::total_cmp);
    ts.dedup();
    lane.points.extend(ts.into_iter().map(at));
    if span.1 < end - 1e-6 {
        lane.points.push(LanePoint { time: span.1 + 1e-4, value: 0.0, curve: Curve::Linear });
    }
    Some(lane)
}

/// What the line does to the sound, as a number for
/// [`State::file_fx_key`] (0: nothing).
pub fn key(st: &State) -> u64 {
    use std::hash::{Hash, Hasher};
    let Some((env, span)) = active(st).filter(|(e, _)| !flat(e)) else { return 0 };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (env.smooth, span.0.to_bits(), span.1.to_bits()).hash(&mut h);
    for p in &env.points {
        (p.0.to_bits(), p.1.to_bits()).hash(&mut h);
    }
    h.finish() | 1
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

/// Where gains sit in the waveform's area: 20 dB at its top, -60 at its
/// bottom, with room for a point's handle at both.
fn plot_of(wave: Rect) -> Rect {
    wave.shrink2(vec2(0.0, 9.0))
}

fn y_of(plot: Rect, db: f32) -> f32 {
    plot.bottom() - level(db) * plot.height()
}

/// The pointer on the line over the waveform. Away from it the waveform
/// has the pointer as usual (to select, to move the cursor).
pub fn input(ui: &egui::Ui, st: &mut State, wave: Rect) {
    let drag_id = egui::Id::new("gain-env-drag");
    let Some((mut env, span)) = active(st) else {
        if ui.data_mut(|d| d.remove_temp::<usize>(drag_id)).is_some() {
            st.gesture = false;
        }
        return;
    };
    let Some(view) = st.doc().map(|d| d.view) else { return };
    let plot = plot_of(wave);
    let len = (span.1 - span.0).max(1e-9);
    let to_screen = |t: f32, db: f32| {
        pos2(crate::waveform::time_to_x(&view, wave, span.0 + f64::from(t) * len), y_of(plot, db))
    };
    let from_screen = |p: Pos2| {
        (
            (((crate::waveform::x_to_time(&view, wave, p.x) - span.0) / len) as f32).clamp(0.0, 1.0),
            db_of((plot.bottom() - p.y) / plot.height().max(1.0)),
        )
    };
    let near = |p: Pos2, env: &Envelope| {
        env.points
            .iter()
            .enumerate()
            .map(|(i, &(t, db))| (i, to_screen(t, db).distance(p)))
            .filter(|&(_, d)| d <= GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    // (Measured along the line a little to both sides: a steep stretch is
    // as easy to take as a level one.)
    let on_line = |p: Pos2, env: &Envelope| {
        let (x0, x1) = (to_screen(0.0, 0.0).x, to_screen(1.0, 0.0).x);
        p.x >= x0 - 2.0
            && p.x <= x1 + 2.0
            && (-6..=6).any(|k| {
                let q = pos2(p.x + k as f32, p.y);
                let (t, _) = from_screen(q);
                to_screen(t, env.db_at(t)).distance(p) <= LINE_GRAB
            })
    };
    let mut dragging: Option<usize> = ui.data(|d| d.get_temp(drag_id));
    let free = ui.input(|i| !i.pointer.any_down());
    let hover = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|p| wave.contains(*p) && crate::widgets::press_is_here(ui, *p));
    let taken = hover.is_some_and(|p| near(p, &env).is_some() || on_line(p, &env));
    // The line keeps the pointer from a press on it until it is let go.
    let held_id = egui::Id::new("gain-env-held");
    let held = ui.data(|d| d.get_temp::<bool>(held_id)).unwrap_or(false);
    let own = dragging.is_some() || if free { taken } else { held };
    ui.data_mut(|d| d.insert_temp(held_id, own));
    if !own {
        return;
    }
    let resp = ui.interact(wave, egui::Id::new("gain-env-line"), Sense::click_and_drag());
    let was = env.clone();
    let add = |env: &mut Envelope, p: Pos2| {
        let (t, _) = from_screen(p);
        // (On the line where it is, so adding a point changes nothing.)
        let at = (t, env.db_at(t));
        env.points.push(at);
        env.points.sort_by(|a, b| a.0.total_cmp(&b.0));
        env.points.iter().position(|&q| q == at)
    };
    if resp.drag_started_by(egui::PointerButton::Primary) {
        let p = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
        dragging = p.and_then(|p| near(p, &env).or_else(|| add(&mut env, p)));
    }
    if resp.dragged_by(egui::PointerButton::Primary) {
        if let (Some(i), Some(p)) = (dragging.filter(|&i| i < env.points.len()), resp.interact_pointer_pos()) {
            let (t, db) = from_screen(p);
            // A point stays between its neighbours, and lands on 0 dB when
            // it is close to it (Alt: no snapping).
            let lo = if i == 0 { 0.0 } else { env.points[i - 1].0 + 1e-6 };
            let hi = env.points.get(i + 1).map_or(1.0, |q| q.0 - 1e-6);
            let snap = !ui.input(|i| i.modifiers.alt) && (p.y - y_of(plot, 0.0)).abs() < 4.0;
            env.points[i] = (t.clamp(lo, hi.max(lo)), if snap { 0.0 } else { db });
        }
    }
    if resp.drag_stopped() {
        dragging = None;
    }
    let on_point = resp.interact_pointer_pos().and_then(|p| near(p, &env));
    if resp.double_clicked() || resp.secondary_clicked() {
        if let Some(i) = on_point.filter(|_| env.points.len() > 2) {
            env.points.remove(i);
            dragging = None;
        }
    } else if resp.clicked() {
        if let (None, Some(p)) = (on_point, resp.interact_pointer_pos()) {
            add(&mut env, p);
        }
    }
    ui.data_mut(|d| match dragging {
        Some(i) => d.insert_temp(drag_id, i),
        None => d.remove::<usize>(drag_id),
    });
    st.gesture = dragging.is_some();
    if env != was {
        st.effect_values.insert(Effect::GainEnvelope, env.to_values());
        ui.ctx().request_repaint();
    }
    ui.ctx().set_cursor_icon(if dragging.is_some() {
        egui::CursorIcon::Grabbing
    } else if hover.is_some_and(|p| near(p, &env).is_some()) {
        egui::CursorIcon::Grab
    } else {
        egui::CursorIcon::Crosshair
    });
}

/// The line and its points over the waveform, drawn in `wave`.
pub fn draw(ui: &egui::Ui, p: &egui::Painter, st: &State, wave: Rect) {
    let Some((env, span)) = active(st) else { return };
    let Some(view) = st.doc().map(|d| d.view) else { return };
    let th = &st.theme;
    let p = &p.with_clip_rect(wave.intersect(p.clip_rect()));
    let plot = plot_of(wave);
    let len = (span.1 - span.0).max(1e-9);
    let x_of = |t: f32| crate::waveform::time_to_x(&view, wave, span.0 + f64::from(t) * len);
    let (x0, x1) = (x_of(0.0).max(wave.left()), x_of(1.0).min(wave.right()));
    if x1 <= x0 {
        return;
    }
    // A colour that reads over the waveform as well as beside it, with a
    // dark (or light) edge under it.
    let ground = [th.wave_background, th.wave_peak, th.wave_centre];
    let ink = crate::theme::readable(&ground, &[th.accent_alt, th.marker, th.text, [255, 255, 255], [0, 0, 0]], 3.0);
    let edge = crate::theme::readable(&[ink], &[[0, 0, 0], [255, 255, 255]], 3.0);
    // 0 dB and the other marks, short ticks with their gains at the left.
    for db in MARKS {
        let y = y_of(plot, db);
        let words = if db > 0.0 { format!("+{db:.0} dB") } else { format!("{db:.0} dB") };
        if db == 0.0 {
            let mut x = x0;
            while x < x1 {
                p.line_segment([pos2(x, y), pos2((x + 4.0).min(x1), y)], Stroke::new(1.0_f32, crate::theme::ca(ink, 110)));
                x += 9.0;
            }
        }
        let g = p.layout_no_wrap(words, egui::FontId::proportional(9.0), c(ink));
        let r = Rect::from_min_size(pos2(x0 + 6.0, y - g.size().y / 2.0), g.size());
        p.rect_filled(r.expand2(vec2(3.0, 0.0)), 2.0, crate::theme::ca(edge, 130));
        p.galley(r.min, g, c(ink));
    }
    let n = ((x1 - x0) / 2.0).ceil().max(1.0) as usize;
    let mut line: Vec<Pos2> = (0..=n)
        .map(|k| {
            let x = x0 + (x1 - x0) * k as f32 / n as f32;
            let t = ((crate::waveform::x_to_time(&view, wave, x) - span.0) / len) as f32;
            pos2(x, y_of(plot, env.db_at(t)))
        })
        .collect();
    // (A corner between two of those still shows as one.)
    line.extend(env.points.iter().map(|&(t, db)| pos2(x_of(t), y_of(plot, db))).filter(|q| q.x >= x0 && q.x <= x1));
    line.sort_by(|a, b| a.x.total_cmp(&b.x));
    p.add(egui::Shape::line(line.clone(), Stroke::new(4.0_f32, crate::theme::ca(edge, 150))));
    p.add(egui::Shape::line(line, Stroke::new(2.0_f32, c(ink))));
    let dragging: Option<usize> = ui.data(|d| d.get_temp(egui::Id::new("gain-env-drag")));
    let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|q| wave.contains(*q));
    let mut told = None;
    for (i, &(t, db)) in env.points.iter().enumerate() {
        let q = pos2(x_of(t), y_of(plot, db));
        if q.x < wave.left() - DOT || q.x > wave.right() + DOT {
            continue;
        }
        let hot = dragging == Some(i) || (dragging.is_none() && pointer.is_some_and(|m| m.distance(q) <= GRAB));
        p.circle(q, if hot { DOT + 2.0 } else { DOT }, c(ink), Stroke::new(1.5_f32, c(edge)));
        if hot {
            told = Some((q, t, db));
        }
    }
    // The point held or under the pointer: its time and gain.
    if let Some((q, t, db)) = told {
        let time = st.time_ctx().format(span.0 + f64::from(t) * len);
        let text = format!("{time}   {}{db:.1} dB", if db > 0.0 { "+" } else { "" });
        let g = p.layout_no_wrap(text, egui::FontId::monospace(11.0), c(th.text));
        let size = g.size() + vec2(10.0, 6.0);
        let x = if q.x + 12.0 + size.x > wave.right() { q.x - 12.0 - size.x } else { q.x + 12.0 };
        let y = (q.y - size.y - 8.0).max(wave.top() + 2.0);
        let r = Rect::from_min_size(pos2(x, y), size);
        p.rect_filled(r, 3.0, c(th.panel_raised));
        p.rect_stroke(r, 3.0, Stroke::new(1.0_f32, c(th.border)));
        p.galley(r.min + vec2(5.0, 3.0), g, Color32::WHITE);
    }
}

/// The window's own part: the shape in miniature, the ready-made shapes
/// and Smooth curves. Edits `vals` (the effect's stored values).
pub fn editor(ui: &mut egui::Ui, st: &State, vals: &mut Vec<f32>) {
    let th = st.theme.clone();
    let mut env = Envelope::from_values(vals);
    let (rect, _) = ui.allocate_exact_size(vec2(340.0, HEIGHT), Sense::hover());
    let plot = rect.shrink2(vec2(8.0, 6.0));
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, c(th.wave_background));
    let zero = y_of(plot, 0.0);
    p.line_segment([pos2(plot.left(), zero), pos2(plot.right(), zero)], Stroke::new(1.0_f32, c(th.grid)));
    let line = (0..=160)
        .map(|i| {
            let t = i as f32 / 160.0;
            pos2(plot.left() + t * plot.width(), y_of(plot, env.db_at(t)))
        })
        .collect();
    p.add(egui::Shape::line(line, Stroke::new(1.8_f32, c(th.accent))));
    p.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, c(th.border)));
    ui.add_space(4.0);
    ui.label(
        RichText::new(if st.doc().is_some() {
            tr("Shape the line on the waveform: click it to add a point, drag to move one, double-click or right-click to remove it.")
        } else {
            tr("Open a file in the Waveform editor first.")
        })
        .size(11.0)
        .color(c(th.text_dim)),
    );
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
    *vals = env.to_values();
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_core::AudioBuffer;

    fn open() -> State {
        let mut st = State::new();
        st.engine = None;
        let buf = AudioBuffer { rate: 1000, channels: af2_core::chans(vec![vec![0.5; 4000]]) };
        let id = st.add_doc("a.wav".into(), None, buf);
        st.current = Some(id);
        st.mode = Mode::Waveform;
        st.effect = Effect::GainEnvelope;
        st.effect_dialog = true;
        st
    }

    /// One frame of the waveform editor with the pointer doing `events`.
    fn frame(ctx: &egui::Context, st: &mut State, caches: &mut crate::ui::Caches, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| crate::waveform::editor(ui, st, caches));
        });
    }

    #[test]
    fn a_drag_on_the_line_shapes_it_and_away_from_it_selects() {
        let mut st = open();
        let ctx = egui::Context::default();
        let mut caches = crate::ui::Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        // Where the line is: found by where the pointer takes hold of it.
        let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let drag = |ctx: &egui::Context, st: &mut State, caches: &mut crate::ui::Caches, a: Pos2, b: Pos2| {
            for ev in [vec![egui::Event::PointerMoved(a)], vec![], vec![press(a, true)], vec![egui::Event::PointerMoved(a.lerp(b, 0.5))], vec![egui::Event::PointerMoved(b)], vec![press(b, false)], vec![]] {
                frame(ctx, st, caches, ev);
            }
        };
        let was = st.effect_values(Effect::GainEnvelope);
        let mut hit = None;
        for y in (30..380).step_by(6) {
            let a = pos2(400.0, y as f32);
            drag(&ctx, &mut st, &mut caches, a, a + vec2(0.0, 60.0));
            if st.effect_values(Effect::GainEnvelope) != was {
                hit = Some(y);
                break;
            }
            assert!(!st.gesture);
        }
        assert!(hit.is_some(), "the line can be taken");
        let env = Envelope::from_values(&st.effect_values(Effect::GainEnvelope));
        assert_eq!(env.points.len(), Envelope::from_values(&was).points.len() + 1);
        assert!(env.points.iter().any(|p| p.1 < -3.0), "{:?}", env.points);
        assert!(!st.gesture, "let go");
        // Far from the line the waveform still selects.
        let before = st.effect_values(Effect::GainEnvelope);
        let y = hit.unwrap() as f32 + 100.0;
        drag(&ctx, &mut st, &mut caches, pos2(150.0, y), pos2(250.0, y));
        assert_eq!(st.effect_values(Effect::GainEnvelope), before);
        assert!(st.doc().unwrap().sel.is_some());
    }

    #[test]
    fn it_is_heard_only_while_it_does_something_and_only_over_its_stretch() {
        let mut st = open();
        assert_eq!(key(&st), 0);
        assert!(lane(&st).is_none() && !st.file_fx_heard());
        st.effect_values.insert(Effect::GainEnvelope, vec![0.0, 0.0, -12.0, 1.0, -12.0]);
        st.doc_mut().unwrap().sel = Some((1.0, 2.0));
        assert!(key(&st) != 0 && st.file_fx_heard());
        let l = lane(&st).unwrap();
        let first = l.points.first().unwrap();
        assert!(first.value == 0.0 && first.time < 1.0);
        assert!(l.points.iter().filter(|p| (1.0..=2.0).contains(&p.time)).all(|p| (p.value + 12.0).abs() < 1e-3));
        assert!(l.points.last().unwrap().value == 0.0);
        let (env, span) = active(&st).unwrap();
        assert!((gain_at(&env, span, 1.5) - 0.2512).abs() < 1e-3);
        assert_eq!(gain_at(&env, span, 0.5), 1.0);
        st.effect_dialog = false;
        assert_eq!(key(&st), 0);
    }
}
