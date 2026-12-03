// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A clip's own automation, drawn over the clip in the Multitrack. Each
//! audio clip shows the lines picked in the small menu at the right of
//! its title bar (or under Clip Automation in its right-click menu, the
//! same list): its volume and pan (on unless switched off), any value of
//! its own effects, and its effects rack's input, output, mix and power.
//! Which lines show is not saved; showing one adds nothing to the
//! session. A press on a line adds a point and keeps dragging it (the
//! first makes the clip's lane, so an untouched clip saves nothing new);
//! a press within 8 px of a point picks and grabs it at once (inside the
//! clip, passing the other points, its value shown beside it, snapping
//! to the line's default unless Alt is held; Shift+click picks a run of
//! points, Ctrl+click one more, and a picked point drags the whole pick;
//! Delete removes the pick); right-click removes it and
//! double-click switches it between a ramp and a hold. Each gesture is
//! one undo step, taken on release. The lanes count
//! from the clip's left edge, so they move with the clip.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use af2_core::automation::{Curve, Lane, LanePoint, LaneTarget, RackParam};
use af2_core::{ClipId, Session};
use egui::{pos2, vec2, Color32, CursorIcon, Rect, Sense, Stroke};

use crate::i18n::tr;
use crate::mixing::{drag_value, draw_readout, lane_label_in, lane_value_text_in, SelLane};
use crate::state::{State, View};
use crate::waveform::{time_to_x, x_to_time};

/// Which lines each clip shows (UI only, not saved).
#[derive(Default)]
pub struct ClipLanesUi {
    /// The lines of clips whose list was changed from the default (see
    /// [`State::clip_lines_shown`]).
    pub shown: HashMap<ClipId, Vec<LaneTarget>>,
}

impl State {
    /// The lines clip `id` shows: as picked, or by default its volume and
    /// pan (while Volume and Pan Lines on All Clips is on) and any other
    /// lane it has points on. No pan in a 3D Space session.
    pub fn clip_lines_shown(&self, id: ClipId) -> Vec<LaneTarget> {
        let mut out = match self.clip_lanes.shown.get(&id) {
            Some(v) => v.clone(),
            None => {
                let mut v = Vec::new();
                if self.prefs.clip_lines {
                    v.push(LaneTarget::Volume);
                    v.push(LaneTarget::Pan);
                }
                if let Some((ti, ci)) = self.session.find_clip(id) {
                    for l in &self.session.tracks[ti].clips[ci].props.lanes {
                        if !l.points.is_empty() && !v.contains(&l.target) {
                            v.push(l.target.clone());
                        }
                    }
                }
                v
            }
        };
        if self.session.space.is_some() {
            out.retain(|t| *t != LaneTarget::Pan);
        }
        out
    }

    /// Shows or hides line `target` on clip `id`.
    pub fn toggle_clip_line(&mut self, id: ClipId, target: LaneTarget) {
        let mut v = self.clip_lines_shown(id);
        match v.iter().position(|t| *t == target) {
            Some(k) => {
                v.remove(k);
            }
            None => v.push(target),
        }
        self.clip_lanes.shown.insert(id, v);
    }
}

/// The short name a line goes by in the title bar's menu button.
fn short_name(c: &af2_core::Clip, target: &LaneTarget) -> String {
    match target {
        LaneTarget::Volume => "Vol".into(),
        LaneTarget::Pan => "Pan".into(),
        LaneTarget::Rack(RackParam::Input) => "In".into(),
        LaneTarget::Rack(RackParam::Output) => "Out".into(),
        LaneTarget::Rack(RackParam::Mix) => "Mix".into(),
        LaneTarget::Rack(RackParam::Power) => "Power".into(),
        _ => {
            let name = lane_label_in(&c.props.chain, target);
            if name.chars().count() > 10 {
                format!("{}.", name.chars().take(9).collect::<String>())
            } else {
                name
            }
        }
    }
}

/// The menu button's label: the lines shown ("Vol/Pan", "Mix", "Vol/Pan+2").
fn button_label(c: &af2_core::Clip, shown: &[LaneTarget]) -> String {
    let names: Vec<String> = shown.iter().map(|t| short_name(c, t)).collect();
    match names.len() {
        0 => "Lanes".into(),
        1 | 2 => names.join("/"),
        n => format!("{}/{}+{}", names[0], names[1], n - 2),
    }
}

/// An effect slot's title in the menus.
fn slot_title(s: &af2_core::EffectSlot) -> String {
    af2_dsp::Effect::from_id(&s.effect)
        .map(|e| e.name().to_string())
        .or_else(|| af2_fx::info(&s.effect).map(|i| i.name.to_string()))
        .unwrap_or_else(|| s.effect.clone())
}

/// An effect slot's value names.
fn slot_params(s: &af2_core::EffectSlot) -> Vec<String> {
    match af2_dsp::Effect::from_id(&s.effect) {
        Some(e) => e.params().iter().map(|p| p.name.to_string()).collect(),
        None => af2_fx::info(&s.effect)
            .map(|i| i.params.iter().map(|p| p.name.to_string()).collect())
            .unwrap_or_default(),
    }
}

/// The target of value `pi` of slot `si` of `chain`: by the slot's id, or
/// `pending-<si>` while it has none (it is given one with the line's
/// first point, so showing a line changes nothing saved).
fn effect_target(chain: &[af2_core::EffectSlot], si: usize, pi: usize) -> LaneTarget {
    let s = &chain[si];
    LaneTarget::Effect {
        slot: s.ext_id.clone().unwrap_or_else(|| format!("pending-{si}")),
        param: pi,
        key: af2_fx::info(&s.effect).and_then(|i| i.params.get(pi).map(|p| p.key.to_string())),
    }
}

/// `target` with a `pending-` slot named by the slot's id once it has one.
fn resolved(chain: &[af2_core::EffectSlot], target: &LaneTarget) -> LaneTarget {
    if let LaneTarget::Effect { slot, param, key } = target {
        if let Some(id) = slot
            .strip_prefix("pending-")
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|i| chain.get(i))
            .and_then(|s| s.ext_id.clone())
        {
            return LaneTarget::Effect {
                slot: id,
                param: *param,
                key: key.clone(),
            };
        }
    }
    target.clone()
}

/// The value an empty lane of `target` draws at: the clip's rack as set,
/// the effect value as set, or unity and centre.
fn resting(c: &af2_core::Clip, target: &LaneTarget) -> f64 {
    match target {
        LaneTarget::Effect { slot, param, .. } => {
            let by_id = c
                .props
                .chain
                .iter()
                .find(|s| s.ext_id.as_deref() == Some(slot.as_str()));
            let pending = || {
                slot.strip_prefix("pending-")
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|i| c.props.chain.get(i))
            };
            let s = by_id.or_else(pending);
            // A plug-in control: its value now (0..1).
            if let Some(s) = s.filter(|s| af2_core::plugin::is_plugin(&s.effect)) {
                return crate::mixing::plugin_value(s, *param as u32);
            }
            s.and_then(|s| s.values.get(*param))
                .map_or(0.0, |v| *v as f64)
        }
        LaneTarget::Rack(p) => p.value_in(&c.props.rack),
        _ => 0.0,
    }
}

/// One line drawn over a clip: its target, the lane holding it (None
/// while the clip has no lane for it yet: the line rests where its
/// control is, and the lane is made by the first point) and its colour.
struct Line {
    target: LaneTarget,
    lane: Option<usize>,
    col: Color32,
}

/// The lines clip `c` shows (see [`State::clip_lines_shown`]).
fn lines(st: &State, c: &af2_core::Clip) -> Vec<Line> {
    let th = &st.theme;
    let rgb = |x: [u8; 3]| Color32::from_rgb(x[0], x[1], x[2]);
    // Lines other than volume and pan take these in turn.
    let others = [
        rgb(th.marker),
        Color32::from_rgb(120, 205, 160),
        Color32::from_rgb(215, 140, 230),
        Color32::from_rgb(235, 175, 80),
    ];
    let mut n = 0;
    st.clip_lines_shown(c.id)
        .iter()
        .map(|t| {
            let target = resolved(&c.props.chain, t);
            let lane = c.props.lanes.iter().position(|l| l.target == target);
            let col = match target {
                LaneTarget::Volume => rgb(th.accent_alt),
                LaneTarget::Pan => rgb(th.accent),
                _ => {
                    n += 1;
                    others[(n - 1) % others.len()]
                }
            };
            Line { target, lane, col }
        })
        .collect()
}

/// How near (points, up or down) to a clip's line a press adds a point:
/// as near as on a track's lane, on both sides of a line run along the
/// top or bottom of the clip's body too.
const LINE_HIT: f32 = crate::mixing::LINE_HIT;

/// Clip lane points being dragged: their lane (index in the clip's
/// lanes), the point pressed (`i` in `orig`; `cur`, where it is now),
/// the pointer's offset from it, whether it moved and whether the press
/// made it; the lane's points as the press found them, the picked points
/// moving with it and the pick's anchor; and whether a release without a
/// drag narrows the pick to the point pressed.
#[derive(Debug, Clone)]
struct ClipGrab {
    k: usize,
    i: usize,
    cur: usize,
    off: egui::Vec2,
    moved: bool,
    added: bool,
    orig: Vec<LanePoint>,
    sel: Vec<usize>,
    anchor: Option<usize>,
    narrow: bool,
}

/// A line's height in `body` for `val` (lane range `lo..hi`, upside down
/// when `flip`).
fn y_in(body: Rect, (lo, hi, flip): (f64, f64, bool), val: f64) -> f32 {
    let mut x = ((val - lo) / (hi - lo).max(1e-9)).clamp(0.0, 1.0);
    if flip {
        x = 1.0 - x;
    }
    body.bottom() - x as f32 * body.height()
}

/// The value at height `y` in `body` (see [`y_in`]).
fn val_in(body: Rect, (lo, hi, flip): (f64, f64, bool), y: f32) -> f64 {
    let mut x = ((body.bottom() - y) / body.height().max(1.0)).clamp(0.0, 1.0) as f64;
    if flip {
        x = 1.0 - x;
    }
    lo + (hi - lo) * x
}

/// Draws clip `id`'s lines over it (in track row `row`) and edits them:
/// a press on a point picks it (Shift: a run; Ctrl: one more or less)
/// and grabs the pick at once; a press on a line adds a point
/// there (the clip's first point on a line makes its lane) and keeps
/// dragging it in the same gesture; right-click removes a point,
/// double-click holds. `idle` is false while something else is being
/// dragged or another tool is on: the lines then leave the pointer alone
/// (a point already held carries on). `free` is false besides while the
/// pointer is on one of the clip's handles or edges: no point is added
/// there, though a point within reach still wins. Each gesture is one
/// undo step, taken on release; nothing is rebuilt while dragging.
#[allow(clippy::too_many_arguments)]
pub fn overlay(
    ui: &mut egui::Ui,
    st: &mut State,
    id: ClipId,
    row: Rect,
    v: &View,
    lanes: Rect,
    idle: bool,
    free: bool,
) {
    // A press anywhere drops the picked points, unless it lands on one.
    let (pressed_now, now_t) = ui.input(|i| (i.pointer.primary_pressed(), i.time));
    if pressed_now {
        st.mixing.points.note_press(now_t);
    }
    let Some((ti, ci)) = st.session.find_clip(id) else {
        return;
    };
    let clip = st.session.tracks[ti].clips[ci].clone();
    let shown = lines(st, &clip);
    if shown.is_empty() {
        return;
    }
    let th = st.theme.clone();
    let chain = &clip.props.chain;
    let x0 = time_to_x(v, lanes, clip.start);
    let x1 = time_to_x(v, lanes, clip.end());
    // Under the clip's title bar, clear of its bottom edge.
    let body = Rect::from_min_max(pos2(x0, row.top() + 21.0), pos2(x1, row.bottom() - 7.0));
    if body.width() < 10.0 || body.height() < 12.0 {
        return;
    }
    let len = clip.length;
    let x_of = |t: f64| time_to_x(v, lanes, clip.start + t);
    let t_of = |x: f32| (x_to_time(v, lanes, x) - clip.start).clamp(0.0, len);
    let painter = ui.painter_at(lanes.intersect(body.expand(5.0)));
    // The readout may sit a little outside the clip.
    let readout_area = lanes.intersect(row.expand2(vec2(80.0, 0.0)));
    let readout_painter = ui.painter_at(readout_area);
    let hover = ui.input(|i| i.pointer.hover_pos());
    // Each line's lane (an empty one while the clip has none for it), its
    // range and its resting value.
    let geo: Vec<(Lane, (f64, f64, bool), f64)> = shown
        .iter()
        .map(|line| {
            let lane = line.lane.map_or_else(
                || Lane::new(line.target.clone()),
                |k| clip.props.lanes[k].clone(),
            );
            let (lo, hi) = crate::mixing::lane_range_in(chain, &lane.target);
            let flip = crate::mixing::drawn_flipped(&lane.target);
            let rest = resting(&clip, &lane.target);
            (lane, (lo, hi, flip), rest)
        })
        .collect();
    // Every point inside the clip: (line, lane index, point, where).
    let mut points: Vec<(usize, usize, usize, egui::Pos2)> = Vec::new();
    let mut named = 0;
    for (li, line) in shown.iter().enumerate() {
        let (lane, g, rest) = &geo[li];
        let y_of = |val: f64| y_in(body, *g, val);
        let pts = &lane.points;
        // A line with no points yet is drawn quieter.
        let col = if !lane.enabled {
            Color32::from_gray(130)
        } else if pts.is_empty() {
            line.col.gamma_multiply(0.6)
        } else {
            line.col
        };
        // The line across the clip: the value at each edge, the points
        // inside, and the steps of held points.
        let at = |t: f64| lane.value_at(t).unwrap_or(*rest);
        let inside: Vec<(usize, LanePoint)> = pts
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, p)| p.time >= 0.0 && p.time <= len)
            .collect();
        let mut path = vec![pos2(x0, y_of(at(0.0)))];
        for (i, p) in &inside {
            if *i > 0 && pts[i - 1].curve == Curve::Hold {
                path.push(pos2(x_of(p.time), y_of(pts[i - 1].value)));
            }
            path.push(pos2(x_of(p.time), y_of(p.value)));
        }
        path.push(pos2(x1, y_of(at(len))));
        let width = if pts.is_empty() { 1.0_f32 } else { 1.5 };
        painter.add(egui::Shape::line(path, Stroke::new(width, col)));
        for (i, p) in &inside {
            let pt = pos2(x_of(p.time), y_of(p.value));
            crate::mixing::draw_point(&painter, pt, p.curve, col);
            if let Some(k) = line.lane {
                points.push((li, k, *i, pt));
            }
        }
        // Lines other than volume and pan say what they are.
        if body.width() > 60.0 && !matches!(lane.target, LaneTarget::Volume | LaneTarget::Pan) {
            painter.text(
                body.left_top() + vec2(4.0, 1.0 + 11.0 * named as f32),
                egui::Align2::LEFT_TOP,
                lane_label_in(chain, &lane.target),
                egui::FontId::proportional(9.5),
                col,
            );
            named += 1;
        }
    }

    // Editing.
    let eid = egui::Id::new(("af2-clip-lanes-edit", id));
    let grab_key = eid.with("grab");
    let before_key = eid.with("before");
    let near_point = |pos: egui::Pos2| {
        points
            .iter()
            .map(|p| (*p, p.3.distance(pos)))
            .filter(|(_, d)| *d <= crate::mixing::POINT_HIT)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(p, _)| p)
    };
    // The line nearest `pos` within reach: (line, the value there).
    let near_line = |pos: egui::Pos2| -> Option<(usize, f64)> {
        if !body.expand2(vec2(0.0, LINE_HIT)).contains(pos) || !lanes.contains(pos) {
            return None;
        }
        let t = t_of(pos.x);
        geo.iter()
            .enumerate()
            .map(|(li, (lane, g, rest))| {
                let val = lane.value_at(t).unwrap_or(*rest);
                (li, val, (pos.y - y_in(body, *g, val)).abs())
            })
            .filter(|x| x.2 <= LINE_HIT)
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(li, val, _)| (li, val))
    };
    // The picked points, ringed.
    let sel_col = Color32::from_rgb(th.text[0], th.text[1], th.text[2]);
    for (_, k, i, at) in &points {
        let n = clip.props.lanes[*k].points.len();
        if st
            .mixing
            .points
            .picked(SelLane::Clip(id, *k), n)
            .contains(i)
        {
            painter.circle_stroke(*at, 4.5, Stroke::new(1.5_f32, sel_col));
        }
    }
    let mut grab: Option<ClipGrab> = ui.data(|d| d.get_temp(grab_key));
    let wants = |pos: egui::Pos2| {
        lanes.contains(pos)
            && idle
            && (near_point(pos).is_some() || (free && near_line(pos).is_some()))
    };
    let claim = grab.is_some() || hover.is_some_and(wants);
    if !claim {
        return;
    }
    let (down, origin, latest, pressed) = ui.input(|i| {
        (
            i.pointer.primary_down(),
            i.pointer.press_origin(),
            i.pointer.latest_pos(),
            i.pointer.primary_pressed(),
        )
    });
    let edit_rect = lanes.intersect(body.expand(crate::mixing::POINT_HIT));
    let resp = ui.interact(edit_rect, eid, Sense::click_and_drag());
    // Pressed: pick the point there and grab the pick, or add a point on
    // the line (picked alone) and grab it.
    if pressed && resp.is_pointer_button_down_on() && grab.is_none() {
        let pos = origin.or(hover).unwrap_or_default();
        let before = st.session.clone();
        let g = if let Some((_, k, i, at)) = near_point(pos) {
            let orig = clip.props.lanes[k].points.clone();
            let mods = crate::mixing::pick_mods(ui);
            let (sel, anchor, narrow) = crate::mixing::press_pick(
                &mut st.mixing.points,
                SelLane::Clip(id, k),
                orig.len(),
                i,
                mods,
                now_t,
            );
            // A Ctrl+click that takes a point away grabs nothing.
            sel.contains(&i).then(|| ClipGrab {
                k,
                i,
                cur: i,
                off: at - pos,
                moved: false,
                added: false,
                orig,
                sel,
                anchor,
                narrow,
            })
        } else if let Some((li, value)) = near_line(pos).filter(|_| free) {
            let (k, i) = add_point(st, id, ti, ci, &shown[li].target, t_of(pos.x), value);
            crate::mixing::mark_added(ui, eid);
            let orig = st.session.tracks[ti].clips[ci].props.lanes[k]
                .points
                .clone();
            st.mixing
                .points
                .set(SelLane::Clip(id, k), vec![i], Some(i), orig.len(), now_t);
            Some(ClipGrab {
                k,
                i,
                cur: i,
                off: egui::Vec2::ZERO,
                moved: false,
                added: true,
                orig,
                sel: vec![i],
                anchor: Some(i),
                narrow: false,
            })
        } else {
            None
        };
        if let Some(g) = g {
            st.selected_clip = Some(id);
            ui.data_mut(|d| {
                d.insert_temp(before_key, before);
                d.insert_temp(grab_key, g.clone());
            });
            grab = Some(g);
        }
    }
    // Held: the pick follows the pointer from its first move (inside the
    // clip), passing the points not picked.
    let mut readout: Option<(egui::Pos2, String)> = None;
    if let (Some(g), true, Some(pos)) = (grab.as_mut(), down, latest) {
        if g.moved || origin.is_some_and(|o| o != pos) {
            g.moved = true;
            let c = &st.session.tracks[ti].clips[ci];
            let chain_now = c.props.chain.clone();
            if let Some(lane) = c.props.lanes.get(g.k) {
                let target = lane.target.clone();
                let (lo, hi) = crate::mixing::lane_range_in(&chain_now, &target);
                let gm = (lo, hi, crate::mixing::drawn_flipped(&target));
                let at = pos + g.off;
                let px_per_unit = body.height() as f64 / (hi - lo).max(1e-9);
                let value =
                    drag_value(ui, &chain_now, &target, val_in(body, gm, at.y), px_per_unit);
                let o = g.orig[g.i];
                let (moved, map) = crate::mixing::move_points(
                    &g.orig,
                    &g.sel,
                    t_of(at.x) - o.time,
                    value - o.value,
                    (0.0, len),
                    (lo, hi),
                );
                g.cur = map[g.i];
                let p = moved[g.cur];
                readout = Some((
                    pos2(x_of(p.time), y_in(body, gm, p.value)),
                    lane_value_text_in(&chain_now, &target, p.value),
                ));
                let n = moved.len();
                st.session.tracks[ti].clips[ci].props.lanes[g.k].points = moved;
                let sel = g.sel.iter().map(|&i| map[i]).collect();
                let anchor = g.anchor.and_then(|a| map.get(a).copied());
                st.mixing
                    .points
                    .set(SelLane::Clip(id, g.k), sel, anchor, n, now_t);
            }
            let g = g.clone();
            ui.data_mut(|d| d.insert_temp(grab_key, g));
        }
    }
    // Let go: one undo step for the whole gesture.
    if let (Some(g), false) = (grab.clone(), down) {
        ui.data_mut(|d| d.remove::<ClipGrab>(grab_key));
        let before: Option<Session> = ui.data_mut(|d| d.remove_temp(before_key));
        if g.narrow && !g.moved {
            let n = g.orig.len();
            st.mixing
                .points
                .set(SelLane::Clip(id, g.k), vec![g.i], Some(g.i), n, now_t);
        }
        if let Some(b) = before {
            if g.added {
                st.commit_session("Add Clip Automation Point", b);
            } else if g.moved {
                st.commit_session(
                    if g.sel.len() > 1 {
                        "Move Clip Automation Points"
                    } else {
                        "Move Clip Automation Point"
                    },
                    b,
                );
            }
        }
        grab = None;
    }
    let mut removed = false;
    if grab.is_none() && resp.secondary_clicked() {
        if let Some((_, k, i, _)) = resp.interact_pointer_pos().and_then(near_point) {
            let before = st.session.clone();
            st.session.tracks[ti].clips[ci].props.lanes[k]
                .points
                .remove(i);
            st.commit_session("Remove Clip Automation Point", before);
            removed = true;
        }
    }
    // The second click of a double-click that added a point leaves it a
    // ramp.
    if !removed && grab.is_none() && resp.double_clicked() && !crate::mixing::just_added(ui, eid) {
        if let Some((_, k, i, _)) = resp.interact_pointer_pos().and_then(near_point) {
            let before = st.session.clone();
            let pm = &mut st.session.tracks[ti].clips[ci].props.lanes[k].points[i];
            pm.curve = match pm.curve {
                Curve::Linear => Curve::Hold,
                _ => Curve::Linear,
            };
            st.commit_session("Edit Clip Automation", before);
            removed = true;
        }
    }
    // Under the pointer: a point ringed (Grab), or where a point would go
    // on the line (Crosshair).
    let hot_point = if removed || grab.is_some() {
        None
    } else {
        hover.and_then(near_point)
    };
    if let Some((li, k, i, at)) = hot_point {
        painter.circle_stroke(at, 5.0, Stroke::new(1.5_f32, shown[li].col));
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
        let target = &geo[li].0.target;
        let value = clip.props.lanes[k].points[i].value;
        resp.on_hover_text(format!(
            "{} {}. Drag to move (snaps to the default; hold Alt to move freely), Shift+click to pick every point from the last one clicked, Ctrl+click to pick or drop one (a picked point drags them all; Delete removes them), right-click to remove, double-click for a hold.",
            lane_label_in(chain, target),
            lane_value_text_in(chain, target, value)
        ));
    } else if grab.is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if let Some((li, value)) = hover.and_then(near_line).filter(|_| free) {
        let hp = hover.unwrap_or_default();
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        painter.circle_stroke(hp, 3.5, Stroke::new(1.0_f32, shown[li].col));
        resp.on_hover_text(format!(
            "{}: {}. Press to add a point (drag to place it).",
            lane_label_in(chain, &shown[li].target),
            lane_value_text_in(chain, &shown[li].target, value)
        ));
    }
    if let Some((at, text)) = readout {
        draw_readout(&readout_painter, &th, at, text, readout_area);
    }
}

/// Whether clip `id` shows its lane `k` (so Delete may remove its picked
/// points).
pub fn shows_lane(st: &State, id: ClipId, k: usize) -> bool {
    let Some((ti, ci)) = st.session.find_clip(id) else {
        return false;
    };
    if st.shown_lane(ti).is_some() {
        return false;
    }
    lines(st, &st.session.tracks[ti].clips[ci])
        .iter()
        .any(|l| l.lane == Some(k))
}

/// Adds a point at `t` (seconds into the clip) with `value` to the clip's
/// line `target` (the clip at `ti`, `ci`), making its lane (and naming an
/// effect slot by id) if this is the line's first point. Returns the
/// lane's index and the new point's.
fn add_point(
    st: &mut State,
    id: ClipId,
    ti: usize,
    ci: usize,
    target: &LaneTarget,
    t: f64,
    value: f64,
) -> (usize, usize) {
    let was = target.clone();
    let mut target = target.clone();
    // An effect value names its slot by id: give the slot one (with this
    // first point, never just for showing it).
    let mut renamed = false;
    if let LaneTarget::Effect { slot, .. } = &mut target {
        if let Some(si) = slot
            .strip_prefix("pending-")
            .and_then(|n| n.parse::<usize>().ok())
        {
            let new = af2_core::session::new_uuid();
            st.session.tracks[ti].clips[ci].props.chain[si].ext_id = Some(new.clone());
            *slot = new;
            renamed = true;
        }
    }
    if renamed {
        let mut v = st.clip_lines_shown(id);
        for x in v.iter_mut().filter(|x| **x == was) {
            *x = target.clone();
        }
        st.clip_lanes.shown.insert(id, v);
    }
    let hold = matches!(target, LaneTarget::Rack(RackParam::Power));
    let ls = &mut st.session.tracks[ti].clips[ci].props.lanes;
    // The clip's first point on this line makes its lane.
    let k = match ls.iter().position(|l| l.target == target) {
        Some(k) => k,
        None => {
            ls.push(Lane::new(target.clone()));
            ls.len() - 1
        }
    };
    let p = LanePoint {
        time: t,
        value: if hold {
            (value >= 0.5) as u8 as f64
        } else {
            value
        },
        curve: if hold { Curve::Hold } else { Curve::Linear },
    };
    ls[k].points.push(p);
    ls[k].sort();
    let i = ls[k]
        .points
        .iter()
        .position(|q| q.time == p.time && q.value == p.value)
        .unwrap_or(0);
    (k, i)
}

/// Opens the first clip's lines menu once (`AF2_OPEN_CLIP_LANES=1`, for
/// screenshots).
static OPEN_FOR_SHOT: AtomicBool = AtomicBool::new(false);

/// The menu button at the right of clip `id`'s title bar (`title`), when
/// the clip is wide enough: it names the lines shown and its menu picks
/// them. `right_pad` keeps it clear of a corner handle. Returns whether it
/// was drawn.
pub fn title_button(
    ui: &mut egui::Ui,
    st: &mut State,
    id: ClipId,
    title: Rect,
    right_pad: f32,
    lanes: Rect,
) -> bool {
    let Some((ti, ci)) = st.session.find_clip(id) else {
        return false;
    };
    let c = &st.session.tracks[ti].clips[ci];
    let label = format!("{} \u{25BE}", button_label(c, &st.clip_lines_shown(id)));
    let font = egui::FontId::proportional(9.5);
    let w = ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
        .size()
        .x
        + 8.0;
    let r = Rect::from_min_size(
        pos2(title.right() - right_pad - w, title.top() + 1.0),
        vec2(w, title.height() - 2.0),
    );
    // Room for the clip's name beside it, and wholly in view.
    if title.width() < w + right_pad + 64.0 || !lanes.contains_rect(r) {
        return false;
    }
    let th = st.theme.clone();
    // A press on the button never starts a clip drag underneath: this
    // catches the drag, under the button (on top of it, egui gives it
    // the click too and the button never opens).
    let _ = ui.interact(
        r,
        egui::Id::new(("af2-clip-lanes-block", id)),
        Sense::drag(),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("af2-clip-lanes-button", id))
            .max_rect(r)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.spacing_mut().button_padding = vec2(4.0, 0.0);
    child.spacing_mut().interact_size.y = r.height();
    let button = egui::Button::new(
        egui::RichText::new(label)
            .font(font)
            .color(Color32::from_rgb(th.text[0], th.text[1], th.text[2])),
    )
    .fill(crate::theme::ca(th.background, 190))
    .stroke(Stroke::NONE)
    .rounding(3.0)
    .min_size(r.size());
    let inner = egui::menu::menu_custom_button(&mut child, button, |ui| menu(ui, st, id));
    let resp = inner.response;
    let button_id = resp.id;
    resp.on_hover_text(tr("The lines shown on this clip: volume, pan, its effects' values and its effects rack's controls"));
    if std::env::var_os("AF2_OPEN_CLIP_LANES").is_some()
        && !OPEN_FOR_SHOT.swap(true, Ordering::Relaxed)
    {
        let bar_id = child.id();
        let mut bs = egui::menu::BarState::load(ui.ctx(), bar_id);
        **bs = Some(egui::menu::MenuRoot::new(r.left_bottom(), button_id));
        bs.store(ui.ctx(), bar_id);
        ui.ctx().request_repaint();
    }
    true
}

/// The clip's lines menu (the title bar's menu button and Clip
/// Automation in the clip's right-click menu): which lines show, each a
/// tick; the clip's effects rack; removing a lane.
pub fn menu(ui: &mut egui::Ui, st: &mut State, id: ClipId) {
    let Some((ti, ci)) = st.session.find_clip(id) else {
        return;
    };
    let c = st.session.tracks[ti].clips[ci].clone();
    let shown = st.clip_lines_shown(id);
    let is_shown = |t: &LaneTarget| shown.iter().any(|s| resolved(&c.props.chain, s) == *t);
    let mut toggle: Option<LaneTarget> = None;
    let mut tick =
        |ui: &mut egui::Ui, target: LaneTarget, label: &str, enabled: bool, hint: &str| {
            let mut on = is_shown(&target);
            let r = ui.add_enabled(enabled, egui::Checkbox::new(&mut on, label));
            let r = if hint.is_empty() {
                r
            } else {
                r.on_hover_text(hint)
            };
            if r.clicked() {
                toggle = Some(target);
            }
        };
    if ui.button(tr("Add/Remove Effects\u{2026}")).clicked() {
        st.selected_clip = Some(id);
        st.rack_tab = crate::rack::RackTab::Clip;
        st.want_effects = true;
        ui.close_menu();
    }
    ui.separator();
    tick(ui, LaneTarget::Volume, "Volume", true, "");
    if st.session.space.is_none() {
        tick(ui, LaneTarget::Pan, "Pan", true, "");
    }
    ui.separator();
    let has_fx = !c.props.chain.is_empty();
    for p in RackParam::ALL {
        tick(
            ui,
            LaneTarget::Rack(p),
            p.label(),
            true,
            if has_fx {
                ""
            } else {
                "Plays once the clip has effects"
            },
        );
    }
    if has_fx {
        ui.separator();
    }
    let mut plug_pick: Option<LaneTarget> = None;
    for (si, s) in c.props.chain.iter().enumerate() {
        // A VST3 plug-in: its controls (as in a track's lane menu).
        if af2_core::plugin::is_plugin(&s.effect) {
            let title = format!("{} {}", si + 1, crate::plugins::slot_name(s));
            let has = |t: &LaneTarget| is_shown(t);
            if let Some(pid) = crate::mixing::plugin_lane_menu(ui, &title, s, id as usize, &has) {
                plug_pick = Some(crate::mixing::plugin_target(
                    s,
                    pid,
                    &format!("pending-{si}"),
                ));
            }
            continue;
        }
        let names = slot_params(s);
        if names.is_empty() {
            continue;
        }
        ui.menu_button(format!("{} {}", si + 1, slot_title(s)), |ui| {
            for (pi, name) in names.iter().enumerate() {
                let t = effect_target(&c.props.chain, si, pi);
                tick(ui, t, name, true, "");
            }
        });
    }
    if let Some(t) = toggle.or(plug_pick) {
        st.toggle_clip_line(id, t);
    }
    ui.separator();
    if ui
        .selectable_label(st.prefs.clip_lines, tr("Volume and Pan Lines on All Clips"))
        .on_hover_text(tr(
            "Whether clips show their volume and pan lines unless picked otherwise",
        ))
        .clicked()
    {
        st.prefs.clip_lines = !st.prefs.clip_lines;
        st.prefs.save();
        ui.close_menu();
    }
    if c.props.lanes.is_empty() {
        return;
    }
    ui.menu_button(tr("Remove Lane"), |ui| {
        for (k, l) in c.props.lanes.iter().enumerate() {
            if ui
                .button(lane_label_in(&c.props.chain, &l.target))
                .clicked()
            {
                let before = st.session.clone();
                if let Some((ti, ci)) = st.session.find_clip(id) {
                    st.session.tracks[ti].clips[ci].props.lanes.remove(k);
                    st.commit_session("Remove Clip Automation", before);
                }
                ui.close_menu();
            }
        }
    });
}
