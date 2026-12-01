// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Multitrack's overview strip, above the time ruler: the whole
//! session in miniature (one thin row per track) with the part in view
//! as a window. Drag the window to scroll, drag one of its ends to zoom
//! with the other end held, click beside it to bring that time into the
//! middle (and keep dragging), double-click for Zoom to Session. The
//! wheel over it zooms at the time under the pointer (see
//! [`crate::zoom::wheel_action`]). The button at its right end is Zoom
//! Out Full (every track fitted, the whole session in view).

use egui::{pos2, vec2, Rect, Rounding, Sense, Stroke};

use crate::i18n::tr;
use crate::state::{State, View};
use crate::theme::{c, ca};

/// The strip's height.
pub const STRIP_H: f32 = 16.0;
/// How close to a window end a press grabs the end.
const EDGE_PX: f32 = 10.0;

/// What a drag on the strip holds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Grab {
    /// The window, grabbed this many seconds after its start.
    Body(f64),
    /// The window's left end (the right end stays).
    Left,
    /// The window's right end (the left end stays).
    Right,
}

/// The time the strip spans: the session (with a little room) or the
/// view, whichever reaches further.
pub fn span(st: &State) -> f64 {
    let v = st.session_view;
    (st.session.duration() * 1.05).max(v.start + v.len).max(1.0)
}

/// The session time under `x` on the strip `r`.
pub fn time_at(st: &State, r: Rect, x: f32) -> f64 {
    ((x - r.left()) / r.width().max(1.0)).clamp(0.0, 1.0) as f64 * span(st)
}

/// Where the strip's view of `t` sits in screen x.
fn x_of(r: Rect, total: f64, t: f64) -> f32 {
    r.left() + (t / total) as f32 * r.width()
}

/// The time under `x` while a drag on the strip `r` goes on: on the span
/// the strip had when the drag began (`span0`), never the span the drag
/// itself widens (that fed back and zoomed out faster and faster), and
/// held to the strip's ends: past either end the time stops at the
/// session's bounds. Linear in `x`.
pub fn drag_time(r: Rect, span0: f64, x: f32) -> f64 {
    ((x - r.left()) / r.width().max(1.0)).clamp(0.0, 1.0) as f64 * span0
}

/// A drag that moves one end of the window, the other held: the view
/// from `start` to the time `t` under the pointer, within the limits.
pub fn drag_end(v: &View, left: bool, t: f64, lim: &crate::zoom::TimeLimits) -> View {
    let end = v.start + v.len;
    let mut out = if left {
        let start = t.min(end - lim.min_len).max(0.0);
        let len = (end - start).clamp(lim.min_len, lim.max_len);
        View {
            start: end - len,
            len,
        }
    } else {
        let len = (t - v.start).clamp(lim.min_len, lim.max_len);
        View {
            start: v.start,
            len,
        }
    };
    out.limit(lim);
    out
}

/// Clicks, drags and double-clicks on the strip `r`, and the Zoom Out
/// Full button `button`.
pub fn input(ui: &egui::Ui, st: &mut State, r: Rect, button: Rect) {
    let id = ui.id().with("af2-overview");
    let resp = ui.interact(r, id, Sense::click_and_drag());
    let total = span(st);
    let v = st.session_view;
    let (x0, x1) = (x_of(r, total, v.start), x_of(r, total, v.start + v.len));
    // The window's ends as drawn (clamped to the strip, so a window that
    // fills it still has ends to grab).
    let (x0, x1) = (x0.max(r.left()), x1.min(r.right()));
    let near = |x: f32| -> Option<Grab> {
        if (x - x0).abs() <= EDGE_PX && (x - x0).abs() <= (x - x1).abs() {
            Some(Grab::Left)
        } else if (x - x1).abs() <= EDGE_PX {
            Some(Grab::Right)
        } else if x > x0 && x < x1 {
            Some(Grab::Body(0.0))
        } else {
            None
        }
    };
    if let Some(hp) = resp.hover_pos() {
        let icon = match near(hp.x) {
            Some(Grab::Left | Grab::Right) => egui::CursorIcon::ResizeHorizontal,
            Some(Grab::Body(_)) if resp.dragged() => egui::CursorIcon::Grabbing,
            Some(Grab::Body(_)) => egui::CursorIcon::Grab,
            None => egui::CursorIcon::Default,
        };
        ui.ctx().set_cursor_icon(icon);
    }
    let lim = st.session_limits();
    let grab_id = id.with("grab");
    if resp.double_clicked() {
        crate::ui::zoom_session(st);
        return;
    }
    if resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked() {
        // Where the press began, not where the pointer is once the drag is
        // recognised (a few pixels on, often past an end's grab zone).
        let origin = ui.input(|i| i.pointer.press_origin());
        if let Some(pp) = origin
            .filter(|o| r.contains(*o))
            .or_else(|| resp.interact_pointer_pos())
        {
            let t = time_at(st, r, pp.x);
            let grab = match near(pp.x) {
                Some(Grab::Body(_)) => Grab::Body(t - v.start),
                Some(g) => g,
                None => {
                    // Beside the window: centre it there, then drag it.
                    st.session_view.start = t - v.len / 2.0;
                    st.session_view.limit(&lim);
                    st.hand_moved_view();
                    Grab::Body(t - st.session_view.start)
                }
            };
            // The span the strip had when the drag began goes with it.
            ui.data_mut(|d| d.insert_temp(grab_id, (grab, total)));
        }
    }
    if resp.dragged_by(egui::PointerButton::Primary) {
        let grab: Option<(Grab, f64)> = ui.data(|d| d.get_temp(grab_id));
        if let (Some((g, span0)), Some(pp)) = (grab, resp.interact_pointer_pos()) {
            let t = drag_time(r, span0, pp.x);
            let nv = match g {
                Grab::Body(off) => {
                    let mut n = View {
                        start: t - off,
                        len: v.len,
                    };
                    n.limit(&lim);
                    n
                }
                Grab::Left => drag_end(&v, true, t, &lim),
                Grab::Right => drag_end(&v, false, t, &lim),
            };
            if nv.start != v.start || nv.len != v.len {
                st.session_view = nv;
                st.hand_moved_view();
            }
        }
    }
    if resp.drag_stopped() {
        ui.data_mut(|d| d.remove::<(Grab, f64)>(grab_id));
    }
    let b = ui
        .interact(button, id.with("full"), Sense::click())
        .on_hover_text(tr(
            "Zoom Out Full: every track fitted, the whole session in view (Shift+\\)",
        ));
    if b.clicked() {
        crate::ui::zoom_out_full(st);
    }
}

/// Draws the strip `r` and the Zoom Out Full button `button`.
pub fn draw(p: &egui::Painter, st: &State, r: Rect, button: Rect, th: &crate::theme::Theme) {
    p.rect_filled(r, Rounding::ZERO, c(th.panel));
    let total = span(st);
    let n = st.session.tracks.len().max(1);
    let inner = r.shrink2(vec2(0.0, 2.0));
    let row_h = (inner.height() / n as f32).max(1.0);
    for (i, tr) in st.session.tracks.iter().enumerate() {
        let y = inner.top() + (i as f32 * inner.height() / n as f32).floor();
        if y >= inner.bottom() {
            break;
        }
        for clip in &tr.clips {
            let a = x_of(r, total, clip.start);
            let b = x_of(r, total, clip.end()).max(a + 1.0);
            p.rect_filled(
                Rect::from_min_max(pos2(a, y), pos2(b, (y + row_h).min(inner.bottom()))),
                Rounding::ZERO,
                ca(clip.props.color.unwrap_or(tr.color), 150),
            );
        }
        for clip in &tr.midi {
            let a = x_of(r, total, st.session.tempo.secs(clip.start));
            let b = x_of(r, total, clip.end_secs(&st.session.tempo)).max(a + 1.0);
            p.rect_filled(
                Rect::from_min_max(pos2(a, y), pos2(b, (y + row_h).min(inner.bottom()))),
                Rounding::ZERO,
                ca(tr.color, 150),
            );
        }
    }
    let v = st.session_view;
    let win = Rect::from_min_max(
        pos2(x_of(r, total, v.start).max(r.left()), r.top()),
        pos2(
            x_of(r, total, v.start + v.len)
                .min(r.right())
                .max(x_of(r, total, v.start) + 3.0),
            r.bottom(),
        ),
    );
    p.rect_filled(win, Rounding::same(2.0), ca(th.accent, 40));
    p.rect_stroke(win, Rounding::same(2.0), Stroke::new(1.0_f32, c(th.accent)));
    // Grips at both ends: drag them to zoom.
    for x in [win.left() + 3.0, win.right() - 3.0] {
        let g = Rect::from_center_size(
            pos2(x, win.center().y),
            vec2(3.0, (win.height() - 6.0).max(4.0)),
        );
        p.rect_filled(g, Rounding::same(1.0), c(th.accent));
    }
    let x = x_of(r, total, st.position());
    if x >= r.left() && x <= r.right() {
        p.line_segment(
            [pos2(x, r.top()), pos2(x, r.bottom())],
            Stroke::new(1.0_f32, c(th.playhead)),
        );
    }
    p.line_segment(
        [r.left_bottom(), r.right_bottom()],
        Stroke::new(1.0_f32, c(th.border)),
    );
    // Zoom Out Full: a frame with arrows out to its corners.
    p.rect_filled(button, Rounding::ZERO, c(th.panel));
    let g = button.shrink(3.0);
    let s = Stroke::new(1.0_f32, c(th.text_dim));
    p.rect_stroke(g, Rounding::ZERO, s);
    let m = g.center();
    p.line_segment([m - vec2(2.0, 0.0), m + vec2(2.0, 0.0)], s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zoom::TimeLimits;

    #[test]
    fn dragging_one_end_keeps_the_other() {
        let lim = TimeLimits::session(60.0, 0.001);
        let v = View {
            start: 10.0,
            len: 20.0,
        };
        let l = drag_end(&v, true, 5.0, &lim);
        assert!((l.start - 5.0).abs() < 1e-9 && (l.start + l.len - 30.0).abs() < 1e-9);
        let r = drag_end(&v, false, 50.0, &lim);
        assert!((r.start - 10.0).abs() < 1e-9 && (r.len - 40.0).abs() < 1e-9);
        // Past the other end: stops at the closest zoom.
        let l = drag_end(&v, true, 40.0, &lim);
        assert!((l.start + l.len - 30.0).abs() < 1e-9 && (l.len - 0.001).abs() < 1e-9);
        // Never before zero.
        let l = drag_end(&v, true, -5.0, &lim);
        assert_eq!(l.start, 0.0);
    }

    #[test]
    fn dragging_an_end_from_a_press_on_it_zooms() {
        use crate::feature_tests::Ui;
        use egui::{pos2, Event};
        let mut st = State::new();
        // The whole session (about 60 s) in view: the window fills the strip.
        st.session_view = View {
            start: 0.0,
            len: 60.0,
        };
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, STRIP_H));
        let btn = Rect::from_min_size(pos2(600.0, 0.0), vec2(16.0, STRIP_H));
        let mut ui = Ui::new(640.0, 100.0);
        let total = span(&st);
        let right_end = x_of(r, total, 60.0).min(r.right()) - 2.0;
        let y = STRIP_H / 2.0;
        // Press on the right end, then drag well left (past the grab zone
        // before the drag is even recognised).
        // A first frame lays the strip out (egui hit-tests last frame's widgets).
        let mut events = vec![
            vec![Event::PointerMoved(pos2(right_end, y))],
            vec![
                Event::PointerMoved(pos2(right_end, y)),
                Ui::press(pos2(right_end, y), true),
            ],
        ];
        for k in 1..=10 {
            events.push(vec![Event::PointerMoved(pos2(
                right_end - 30.0 * k as f32,
                y,
            ))]);
        }
        events.push(vec![Ui::press(pos2(right_end - 300.0, y), false)]);
        for ev in events {
            ui.panel(ev, |u| input(u, &mut st, r, btn));
        }
        let v = st.session_view;
        assert!(v.start.abs() < 1e-6, "the left end stays: {v:?}");
        assert!(v.len < 40.0, "zoomed in by dragging the right end: {v:?}");
    }

    #[test]
    fn dragging_an_end_past_the_strip_zooms_out_linearly_and_stops_at_the_session() {
        use crate::feature_tests::Ui;
        use egui::{pos2, Event};
        let mut st = State::new();
        st.session_view = View {
            start: 10.0,
            len: 20.0,
        };
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, STRIP_H));
        let btn = Rect::from_min_size(pos2(600.0, 0.0), vec2(16.0, STRIP_H));
        let total = span(&st);
        let right_end = x_of(r, total, 30.0);
        let y = STRIP_H / 2.0;
        let mut ui = Ui::new(640.0, 100.0);
        let frame = |ui: &mut Ui, st: &mut State, ev: Vec<Event>| {
            ui.panel(ev, |u| input(u, st, r, btn));
        };
        frame(
            &mut ui,
            &mut st,
            vec![Event::PointerMoved(pos2(right_end, y))],
        );
        frame(&mut ui, &mut st, vec![Ui::press(pos2(right_end, y), true)]);
        // Halfway to the strip's end: the right end follows the pointer.
        let mut ends = Vec::new();
        for k in 1..=10 {
            let x = right_end + (r.right() - right_end) * k as f32 / 10.0;
            frame(&mut ui, &mut st, vec![Event::PointerMoved(pos2(x, y))]);
            ends.push(st.session_view.start + st.session_view.len);
        }
        // Even steps (linear), the last at the strip's end of the span.
        let steps: Vec<f64> = ends.windows(2).map(|w| w[1] - w[0]).collect();
        for d in &steps {
            assert!((d - steps[0]).abs() < 1e-3 * total, "linear: {steps:?}");
        }
        assert!((ends[9] - total).abs() < 1e-3 * total, "{ends:?} {total}");
        // Held far past the strip for many frames: it stays put.
        for _ in 0..30 {
            frame(
                &mut ui,
                &mut st,
                vec![Event::PointerMoved(pos2(5_000.0, y))],
            );
        }
        let v = st.session_view;
        assert!((v.start - 10.0).abs() < 1e-9, "{v:?}");
        assert!(
            (v.start + v.len - total).abs() < 1e-3 * total,
            "{v:?} {total}"
        );
        frame(&mut ui, &mut st, vec![Ui::press(pos2(5_000.0, y), false)]);
    }
}
