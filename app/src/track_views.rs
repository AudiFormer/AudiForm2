// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Multitrack's track headers and the strip above them.
//!
//! The strip switches what every header shows (Mix: level, pan, input and
//! output; Routing: input, output, sends and sidechain keys; Effects: each
//! track's rack) and turns on the metronome row, snapping and the stretch
//! handles. The metronome row sits under the ruler while it is on: it is
//! not a track, so track numbers and drops never shift. The Master row
//! closes the list.

use egui::{pos2, vec2, Align2, FontId, Rect, Response, RichText, Rounding, Sense, Stroke};
use std::ops::RangeInclusive;

use af2_core::automation::{AutomationMode, LaneTarget};
use af2_core::midi::{ClickSound, Subdivide};
use af2_core::{Send, TrackId, TrackKind};

use crate::i18n::{mark, tr};
use crate::state::State;
use crate::theme::{c, ca, lerp, Theme};

/// What the track headers show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum HeaderView {
    #[default]
    Mix,
    Routing,
    Effects,
}

/// One header row (a control line and its spacing).
const ROW_H: f32 = 22.0;

/// Height of the metronome row.
pub const METRO_H: f32 = 62.0;
/// Height of the Master row at the end of the list.
pub const MASTER_H: f32 = 76.0;

// ------------------------------------------------------------ the dial

/// A small lit-arc dial with its value beside it. Drag up/down (or
/// sideways) to turn, Shift for fine steps, double-click for `default`.
/// Where `v` sits on a dial's turn, 0 to 1, with `default` at the top (0.5).
pub fn dial_pos(v: f32, lo: f32, hi: f32, default: f32) -> f32 {
    let d = default.clamp(lo, hi);
    if v <= d {
        if d - lo < 1e-9 {
            0.5
        } else {
            0.5 * ((v - lo) / (d - lo)).clamp(0.0, 1.0)
        }
    } else if hi - d < 1e-9 {
        0.5
    } else {
        0.5 + 0.5 * ((v - d) / (hi - d)).clamp(0.0, 1.0)
    }
}

/// The value at turn `f` (0 to 1) of a dial: the inverse of [`dial_pos`].
pub fn dial_value(f: f32, lo: f32, hi: f32, default: f32) -> f32 {
    let d = default.clamp(lo, hi);
    let f = f.clamp(0.0, 1.0);
    if f <= 0.5 {
        lo + (d - lo) * (f / 0.5)
    } else {
        d + (hi - d) * ((f - 0.5) / 0.5)
    }
}

pub fn dial(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    fmt: impl Fn(f32) -> String,
    th: &Theme,
) -> Response {
    dial_sized(ui, value, range, default, fmt, th, 18.0, true)
}

/// Width a [`dial`] of knob size `d` takes, with its value beside it or not.
pub fn dial_width(d: f32, text: bool) -> f32 {
    if text {
        d + 4.0 + 28.0
    } else {
        d
    }
}

/// A [`dial`] with a knob `d` points across, its value beside it when
/// `text` (else only in the tooltip the caller gives it): the small form
/// for narrow and short track headers.
#[allow(clippy::too_many_arguments)]
pub fn dial_sized(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    fmt: impl Fn(f32) -> String,
    th: &Theme,
    d: f32,
    text: bool,
) -> Response {
    dial_in(ui, value, range, default, fmt, th, d, text, None)
}

/// Several tracks' volume (kind 0) or pan (kind 1) typed at once: while one
/// header's value is being typed, Shift-double-click other tracks' values
/// of the same kind to type into them too (again to take one out); they
/// show the same text, and Enter sets them all in one step.
#[derive(Clone)]
struct TypeGroup {
    kind: u8,
    /// The dial being typed into.
    owner: egui::Id,
    tracks: Vec<TrackId>,
    /// What is typed so far, shown in every member.
    text: String,
    /// All of it selected (as when typing starts): shown highlighted.
    selected: bool,
    /// The last track added or taken out, and when: the second click of
    /// a Shift-double-click does not take it out again.
    last: Option<(TrackId, f64)>,
    /// The typed value, once entered, for [`apply_type_group`].
    done: Option<f32>,
}

fn type_group_id() -> egui::Id {
    egui::Id::new("header-type-group")
}

/// A value typed for several tracks at once, entered last frame: set on
/// them all as one undo step.
fn apply_type_group(ui: &egui::Ui, st: &mut State) {
    let Some(g) = ui.ctx().data(|m| m.get_temp::<TypeGroup>(type_group_id())) else {
        return;
    };
    let Some(v) = g.done else {
        return;
    };
    ui.ctx().data_mut(|m| m.remove::<TypeGroup>(type_group_id()));
    let before = st.session.clone();
    for id in &g.tracks {
        if let Some(t) = st.session.track_mut(*id) {
            if g.kind == 0 {
                t.volume_db = v;
            } else {
                t.pan = v / 100.0;
            }
        }
    }
    st.commit_session("Track settings", before);
    st.live_all_tracks();
}

/// [`dial_sized`] on a track header: `group` is its kind (0 volume, 1
/// pan) and track, for typing a value into several tracks at once.
#[allow(clippy::too_many_arguments)]
fn dial_in(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    default: f32,
    fmt: impl Fn(f32) -> String,
    th: &Theme,
    d: f32,
    text: bool,
    group: Option<(u8, TrackId)>,
) -> Response {
    let (lo, hi) = (*range.start(), *range.end());
    let label = if text { fmt(*value) } else { String::new() };
    let galley = ui
        .painter()
        .layout_no_wrap(label, FontId::proportional(11.0), c(th.accent));
    let w = if text {
        d + 4.0 + galley.size().x.max(28.0)
    } else {
        d
    };
    let (rect, mut resp) =
        ui.allocate_exact_size(vec2(w, d.max(14.0) + 2.0), Sense::click_and_drag());
    let knob = Rect::from_center_size(pos2(rect.left() + d / 2.0, rect.center().y), vec2(d, d));
    // Double-click the value beside the knob to type one in (Enter or
    // clicking away keeps it, Escape leaves it); on the knob, the default.
    let typing_id = resp.id.with("typed");
    let mut typing = ui.ctx().data(|m| m.get_temp::<String>(typing_id));
    let shift = ui.input(|i| i.modifiers.shift);
    let open_group = ui
        .ctx()
        .data(|m| m.get_temp::<TypeGroup>(type_group_id()))
        .filter(|g| g.done.is_none());
    // Shift-double-clicked while another track's value of this kind is
    // being typed: typed into too (or taken out again).
    let mut joined = false;
    let mut mirror: Option<(String, bool)> = None;
    if let (Some((kind, me)), Some(mut g)) = (group, open_group.clone()) {
        if g.kind == kind && g.owner != resp.id {
            // Each Shift-click counts on its own (egui's double-click
            // count runs on across tracks clicked in quick succession, so
            // a fast second pair would read as a triple-click): the first
            // click joins, a second straight after is the same gesture.
            let now = ui.input(|i| i.time);
            let echo = g.last.is_some_and(|(t, at)| t == me && now - at < 0.5);
            if resp.clicked() && shift {
                joined = true;
                if !echo {
                    if let Some(i) = g.tracks.iter().position(|t| *t == me) {
                        g.tracks.remove(i);
                    } else {
                        g.tracks.push(me);
                    }
                    g.last = Some((me, now));
                    ui.ctx().data_mut(|m| m.insert_temp(type_group_id(), g.clone()));
                }
            }
            if g.tracks.contains(&me) {
                mirror = Some((g.text.clone(), g.selected));
            }
        }
    }
    let on_text = text
        && resp
            .interact_pointer_pos()
            .is_some_and(|p| p.x > knob.right() + 1.0);
    if joined {
    } else if resp.double_clicked() && on_text {
        let t = fmt(*value);
        typing = Some(t.trim_start_matches('+').to_string());
        ui.ctx().data_mut(|m| m.insert_temp(typing_id, typing.clone().unwrap()));
        ui.ctx().memory_mut(|m| m.request_focus(typing_id));
        // The whole value starts selected, so typing replaces it.
        let n = typing.as_ref().map_or(0, |t| t.chars().count());
        let mut state = egui::text_edit::TextEditState::load(ui.ctx(), typing_id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(n),
        )));
        state.store(ui.ctx(), typing_id);
        if let Some((kind, me)) = group {
            let g = TypeGroup {
                kind,
                owner: resp.id,
                tracks: vec![me],
                text: typing.clone().unwrap_or_default(),
                selected: true,
                last: None,
                done: None,
            };
            ui.ctx().data_mut(|m| m.insert_temp(type_group_id(), g));
        }
    } else if resp.double_clicked() {
        *value = default;
        resp.mark_changed();
    } else if resp.dragged() && typing.is_none() {
        let fine = ui.input(|i| i.modifiers.shift);
        let dv = resp.drag_delta();
        let px = dv.x - dv.y;
        if px != 0.0 {
            // Dragged along the knob's turn, so each half (below and above
            // the default) takes the same travel.
            let step = 1.0 / if fine { 900.0 } else { 180.0 };
            let nv = dial_value(
                dial_pos(*value, lo, hi, default) + px * step,
                lo,
                hi,
                default,
            );
            if nv != *value {
                *value = nv;
                resp.mark_changed();
            }
        }
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let p = ui.painter().clone();
    let hot = resp.hovered() || resp.dragged();
    let ctr = knob.center();
    let rad = d * 0.42;
    let a0 = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    // The default sits at 12 o'clock: below it fills the left half of the
    // turn, above it the right half.
    let f = dial_pos(*value, lo, hi, default);
    let fd = dial_pos(default, lo, hi, default);
    let arc = |from: f32, to: f32| -> Vec<egui::Pos2> {
        let n = 24;
        (0..=n)
            .map(|k| {
                let a = a0 + sweep * (from + (to - from) * k as f32 / n as f32);
                ctr + vec2(a.cos(), a.sin()) * rad
            })
            .collect()
    };
    p.circle_filled(ctr, rad - 1.5, c(th.wave_background));
    p.add(egui::Shape::line(
        arc(0.0, 1.0),
        Stroke::new(2.0_f32, ca(th.border, 230)),
    ));
    // Lit from the default (unity, centre) to the value.
    let (a, b) = if f >= fd { (fd, f) } else { (f, fd) };
    if b - a > 1e-3 {
        p.add(egui::Shape::line(
            arc(a, b),
            Stroke::new(2.0_f32, c(th.accent)),
        ));
    }
    let ang = a0 + sweep * f;
    p.line_segment(
        [ctr, ctr + vec2(ang.cos(), ang.sin()) * (rad - 1.0)],
        Stroke::new(
            1.6_f32,
            if hot {
                c(th.text)
            } else {
                lerp(th.text, th.text_dim, 0.4)
            },
        ),
    );
    if hot && th.glow > 0.0 {
        p.circle_stroke(
            ctr,
            rad + 2.0,
            Stroke::new(2.0_f32, ca(th.accent, (40.0 * th.glow) as u8)),
        );
    }
    if mirror.is_some() {
        p.circle_stroke(ctr, rad + 2.5, Stroke::new(1.5_f32, c(th.accent)));
    }
    if let (Some((t, selected)), true, None) = (&mirror, text, &typing) {
        // Typed into along with another track: its text, as in a box.
        let box_r = Rect::from_min_max(pos2(knob.right() + 2.0, rect.top()), rect.max);
        let vis = ui.visuals();
        p.rect(
            box_r,
            vis.widgets.inactive.rounding,
            vis.extreme_bg_color,
            vis.selection.stroke,
        );
        let g = p.layout_no_wrap(t.clone(), FontId::proportional(11.0), vis.text_color());
        let at = pos2(box_r.left() + 2.0, box_r.center().y - g.size().y / 2.0);
        if *selected {
            p.rect_filled(
                Rect::from_min_size(at, g.size()),
                Rounding::ZERO,
                vis.selection.bg_fill,
            );
        }
        p.galley(at, g, vis.text_color());
    } else if let Some(mut t) = typing {
        let box_r = Rect::from_min_max(pos2(knob.right() + 2.0, rect.top()), rect.max);
        let te = ui.put(
            box_r,
            egui::TextEdit::singleline(&mut t)
                .id(typing_id)
                .font(FontId::proportional(11.0))
                .margin(vec2(2.0, 0.0)),
        );
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let ours = open_group.filter(|g| g.owner == resp.id);
        if te.lost_focus() && shift && !escape && ours.is_some() {
            // A Shift-click on another track's knob: still typing.
            ui.ctx().data_mut(|m| m.insert_temp(typing_id, t));
            ui.ctx().memory_mut(|m| m.request_focus(typing_id));
        } else if te.lost_focus() || escape {
            ui.ctx().data_mut(|m| m.remove::<String>(typing_id));
            // Enter or clicking away keeps what was typed; Escape drops it.
            let typed = if escape { None } else { typed_value(&t).map(|v| v.clamp(lo, hi)) };
            match (ours, typed) {
                // Several tracks: all set together next frame.
                (Some(mut g), Some(v)) if g.tracks.len() > 1 => {
                    g.done = Some(v);
                    ui.ctx().data_mut(|m| m.insert_temp(type_group_id(), g));
                }
                (ours, typed) => {
                    if ours.is_some() {
                        ui.ctx().data_mut(|m| m.remove::<TypeGroup>(type_group_id()));
                    }
                    if let Some(v) = typed {
                        if v != *value {
                            *value = v;
                            resp.mark_changed();
                        }
                    }
                }
            }
        } else {
            // The other tracks typed into show the same text.
            if let Some(mut g) = ours {
                let n = t.chars().count();
                g.selected = n > 0
                    && egui::text_edit::TextEditState::load(ui.ctx(), typing_id)
                        .and_then(|s| s.cursor.char_range())
                        .is_some_and(|r| r.primary.index.abs_diff(r.secondary.index) == n);
                g.text = t.clone();
                ui.ctx().data_mut(|m| m.insert_temp(type_group_id(), g));
            }
            ui.ctx().data_mut(|m| m.insert_temp(typing_id, t));
        }
    } else if text {
        p.galley(
            pos2(knob.right() + 4.0, rect.center().y - galley.size().y / 2.0),
            galley,
            c(th.accent),
        );
    }
    resp
}

/// A value typed into a dial: a number, with "dB" and the like ignored;
/// "L 30" / "30L" is -30 and "R 30" is 30 (pan), "C" is 0, and "-inf"
/// the bottom of the range.
pub fn typed_value(t: &str) -> Option<f32> {
    let t = t.trim().to_ascii_lowercase();
    if t == "c" || t == "centre" || t == "center" {
        return Some(0.0);
    }
    if t.starts_with("-inf") {
        return Some(f32::NEG_INFINITY);
    }
    let left = t.starts_with('l') || t.ends_with('l');
    let right = t.starts_with('r') || t.ends_with('r');
    let num: String = t
        .chars()
        .filter(|ch| ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+' | ','))
        .map(|ch| if ch == ',' { '.' } else { ch })
        .collect();
    let v: f32 = num.parse().ok()?;
    Some(if left { -v.abs() } else if right { v.abs() } else { v })
}

/// `text` cut to fit `max_w` points in `font`, ending in "…" when cut.
pub fn elide(ui: &egui::Ui, text: &str, font: &FontId, max_w: f32) -> String {
    let fits = |t: &str| {
        ui.painter()
            .layout_no_wrap(t.to_string(), font.clone(), egui::Color32::WHITE)
            .size()
            .x
            <= max_w
    };
    if fits(text) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    // The longest start that fits with the ellipsis.
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect::<String>() + "\u{2026}";
        if fits(&t) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo]
        .iter()
        .collect::<String>()
        .trim_end()
        .to_string()
        + "\u{2026}"
}

/// Draws the symbol for a toggle button's label in `r`, in `col`: a
/// slashed ring for polarity ("Ø"). Mono and Monitor Input ("I") are
/// always spelled out: as pictures they were hard to tell apart.
/// Mute, Solo and Record ("M", "S", "R") show their letters, unless the
/// theme asks for pictures (`symbols`: a speaker struck out, headphones,
/// a dot). False when the label is to be drawn as text.
pub fn button_symbol(
    p: &egui::Painter,
    r: Rect,
    label: &str,
    col: egui::Color32,
    symbols: bool,
) -> bool {
    if !symbols && matches!(label, "M" | "S" | "R") {
        return false;
    }
    let s = r.height().min(r.width()) * 0.7;
    let m = r.center();
    let at = |x: f32, y: f32| pos2(m.x + x * s, m.y + y * s);
    let line = Stroke::new((s * 0.11).max(1.2), col);
    match label {
        "M" => {
            // A speaker with a cross beside it.
            p.rect_filled(
                Rect::from_min_max(at(-0.46, -0.16), at(-0.24, 0.16)),
                Rounding::ZERO,
                col,
            );
            p.add(egui::Shape::convex_polygon(
                vec![
                    at(-0.24, -0.16),
                    at(0.02, -0.4),
                    at(0.02, 0.4),
                    at(-0.24, 0.16),
                ],
                col,
                Stroke::NONE,
            ));
            p.line_segment([at(0.17, -0.17), at(0.47, 0.17)], line);
            p.line_segment([at(0.17, 0.17), at(0.47, -0.17)], line);
        }
        "S" => {
            // Headphones: the band and two ear cups.
            let pts: Vec<_> = (0..=16)
                .map(|k| {
                    let a = std::f32::consts::PI * (1.0 + k as f32 / 16.0);
                    at(0.36 * a.cos(), 0.1 + 0.42 * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, line));
            for x in [-0.5, 0.22] {
                p.rect_filled(
                    Rect::from_min_max(at(x, 0.02), at(x + 0.28, 0.44)),
                    Rounding::same(s * 0.08),
                    col,
                );
            }
        }
        "R" => {
            p.circle_filled(m, s * 0.3, col);
        }
        "Ø" => {
            p.circle_stroke(m, s * 0.3, line);
            p.line_segment([at(-0.36, 0.36), at(0.36, -0.36)], line);
        }
        "Gather" => {
            // A bus with its tracks tucked under it: a stem and three
            // branches.
            p.line_segment([at(-0.5, -0.4), at(-0.5, 0.34)], line);
            for y in [-0.34, 0.0, 0.34] {
                p.line_segment([at(-0.5, y), at(0.55, y)], line);
            }
        }
        "Shrink" => {
            // Two arrows pressing in on a line: made shorter.
            p.line_segment([at(-0.5, 0.0), at(0.5, 0.0)], line);
            for d in [-1.0f32, 1.0] {
                p.line_segment([at(0.0, 0.5 * d), at(0.0, 0.16 * d)], line);
                p.line_segment([at(-0.2, 0.34 * d), at(0.0, 0.16 * d)], line);
                p.line_segment([at(0.2, 0.34 * d), at(0.0, 0.16 * d)], line);
            }
        }
        _ => return false,
    }
    true
}

fn letter(ui: &mut egui::Ui, on: bool, label: &str, col: [u8; 3], tip: &str, th: &Theme) -> bool {
    letter_resp(ui, on, label, col, tip, th).clicked()
}

/// [`letter`], giving its response (for a right-click menu on it).
fn letter_resp(
    ui: &mut egui::Ui,
    on: bool,
    label: &str,
    col: [u8; 3],
    tip: &str,
    th: &Theme,
) -> Response {
    let w = match label {
        "Mono" => MONO_W,
        _ if label.chars().count() > 1 => 22.0,
        _ => KEY_W,
    };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 16.0), Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    if th.bevel.is_some() {
        p.rect_filled(r, 0.0, if on { c(col) } else { c(th.panel_raised) });
        crate::skin::bevel(p, r, th, on);
    } else {
        p.rect_filled(
            r,
            Rounding::same(2.0),
            if on { c(col) } else { ca(th.background, 140) },
        );
        p.rect_stroke(
            r,
            Rounding::same(2.0),
            Stroke::new(
                1.0_f32,
                if hot {
                    c(th.text)
                } else {
                    ca(th.text_dim, 150)
                },
            ),
        );
    }
    let ink = if on {
        c(th.background)
    } else if hot {
        c(th.text)
    } else {
        c(th.text_dim)
    };
    if !button_symbol(p, r, label, ink, th.key_symbols) {
        key_letter(p, r, label, ink);
    }
    resp.on_hover_text(tr(tip))
}

/// A key's letter, centred in `r` and sized to it. A single capital
/// (M, S, R, I) is drawn a touch heavier so it reads at a glance.
pub fn key_letter(p: &egui::Painter, r: Rect, label: &str, ink: egui::Color32) {
    let one = label.chars().count() == 1;
    let size = if one {
        (r.height() * 0.7).clamp(9.0, 14.0)
    } else {
        10.0
    };
    let font = FontId::proportional(size);
    let at = r.center() + vec2(0.0, 0.5);
    p.text(at, Align2::CENTER_CENTER, label, font.clone(), ink);
    if one && label.chars().all(|ch| ch.is_ascii_uppercase()) {
        p.text(
            at + vec2(0.45, 0.0),
            Align2::CENTER_CENTER,
            label,
            font,
            ink,
        );
    }
}

/// The pre-render button on a track's header, beside polarity: "Pre",
/// outlined while off; filling with amber as the render goes; filled
/// green (pressed) once the rendered track is what plays. Any change to
/// the track takes the green away and the render runs again.
fn prerender_key(
    ui: &mut egui::Ui,
    status: Option<crate::prerender::Status>,
    progress: Option<f32>,
    th: &Theme,
) -> bool {
    use crate::prerender::Status;
    let (r, resp) = ui.allocate_exact_size(vec2(PRE_W, 16.0), Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    let rgb = crate::prerender::status_rgb(status).unwrap_or(th.accent);
    let round = if th.bevel.is_some() {
        Rounding::ZERO
    } else {
        Rounding::same(2.0)
    };
    if th.bevel.is_some() {
        p.rect_filled(r, 0.0, c(th.panel_raised));
        crate::skin::bevel(p, r, th, status == Some(Status::Ready));
    } else {
        p.rect_filled(r, round, ca(th.background, 140));
    }
    let ink = match status {
        Some(Status::Ready) => {
            p.rect_filled(r, round, c(rgb));
            c(th.background)
        }
        Some(Status::Rendering) => {
            // Fills left to right as the render goes.
            let f = progress.unwrap_or(0.0).clamp(0.0, 1.0);
            let mut fill = r;
            fill.set_right(r.left() + r.width() * f);
            p.rect_filled(fill, round, ca(rgb, 170));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(150));
            if hot {
                c(th.text)
            } else {
                c(rgb)
            }
        }
        Some(Status::Waiting) => c(rgb),
        None if hot => c(th.text),
        None => c(th.text_dim),
    };
    if th.bevel.is_none() {
        let edge = match status {
            Some(_) => c(rgb),
            None if hot => c(th.text),
            None => ca(th.text_dim, 150),
        };
        p.rect_stroke(r, round, Stroke::new(1.0_f32, edge));
    }
    key_letter(p, r, "Pre", ink);
    resp.on_hover_text(prerender_tip(status, progress))
        .clicked()
}

/// The pre-render button's tooltip, in its state.
fn prerender_tip(status: Option<crate::prerender::Status>, progress: Option<f32>) -> String {
    use crate::prerender::Status;
    match (status, progress) {
        (Some(Status::Rendering), Some(f)) => format!(
            "Pre-render: rendering, {:.0}% done. The live track plays until it is ready. \
             Click to stop pre-rendering.",
            f * 100.0
        ),
        (Some(s), _) => format!("{} Click to stop pre-rendering.", s.words()),
        (None, _) => "Pre-render: render this track's clips and effects ahead, so heavy plug-ins \
                      rest during playback. Renders again after any change."
            .to_string(),
    }
}

/// The input monitoring button, "I", after M, S and R. Lit when the input is heard; outlined in the same colour when it is on
/// but waits for the track to be armed.
fn monitor_key(ui: &mut egui::Ui, on: bool, armed: bool, th: &Theme) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(KEY_W, 16.0), Sense::click());
    let p = ui.painter();
    let hot = resp.hovered();
    let col = th.meter_low;
    let lit = on && armed;
    if th.bevel.is_some() {
        p.rect_filled(r, 0.0, if lit { c(col) } else { c(th.panel_raised) });
        crate::skin::bevel(p, r, th, lit);
    } else {
        p.rect_filled(
            r,
            Rounding::same(2.0),
            if lit { c(col) } else { ca(th.background, 140) },
        );
    }
    let edge = if on && !armed {
        Stroke::new(1.5_f32, c(col))
    } else if hot {
        Stroke::new(1.0_f32, c(th.text))
    } else {
        Stroke::new(1.0_f32, ca(th.text_dim, 150))
    };
    if th.bevel.is_none() || (on && !armed) {
        p.rect_stroke(r, Rounding::same(2.0), edge);
    }
    let ink = if lit {
        c(th.background)
    } else if on {
        c(col)
    } else if hot {
        c(th.text)
    } else {
        c(th.text_dim)
    };
    key_letter(p, r, "I", ink);
    let tip = match (on, armed) {
        (false, _) => {
            mark("Monitor input: off. Click to hear this track's input live through its effects, fader and pan while it is armed (R). Recordings stay dry. Use headphones: speakers feed back into the microphone. (Ctrl+Shift: every audio track)")
        }
        (true, true) => mark("Monitor input: on, heard through the track's effects. Click to turn it off."),
        (true, false) => mark("Monitor input: on, heard once the track is armed (R). Click to turn it off."),
    };
    resp.on_hover_text(tr(tip)).clicked()
}

/// A click on a track's monitor button (Ctrl+Shift: every audio track).
/// Turning it on warns once about speakers feeding back.
fn click_monitor(ui: &egui::Ui, st: &mut State, ti: usize, mods: egui::Modifiers) {
    let Some(t) = st.session.tracks.get(ti) else {
        return;
    };
    let on = !t.monitor;
    let before = st.session.clone();
    if mods.command && mods.shift {
        for t in st
            .session
            .tracks
            .iter_mut()
            .filter(|t| t.kind == TrackKind::Audio)
        {
            t.monitor = on;
        }
    } else {
        st.session.tracks[ti].monitor = on;
    }
    st.commit_live(
        if on {
            "Monitor Input On"
        } else {
            "Monitor Input Off"
        },
        before,
    );
    let warned = egui::Id::new("monitor-feedback-warned");
    if on
        && !ui
            .ctx()
            .data(|d| d.get_temp::<bool>(warned).unwrap_or(false))
    {
        ui.ctx().data_mut(|d| d.insert_temp(warned, true));
        st.toast(
            "Monitoring plays the input straight back out: use headphones, and keep them away \
             from the microphone, or it will howl."
                .to_string(),
        );
    }
}

/// Small drawn icons for the header rows.
#[derive(Clone, Copy)]
enum HeadIcon {
    Wave,
    Bus,
    Midi,
}

/// The names down the left of a header's rows, in one column.
fn row_names() -> [&'static str; 4] {
    [tr("Vol"), tr("Pan"), tr("In"), tr("Out")]
}

/// How wide `text` is as a row's name.
fn row_name_w(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_string(), FontId::proportional(10.0), egui::Color32::WHITE)
        .size()
        .x
        .ceil()
}

/// The left column's width: its widest name, so what follows lines up.
fn name_column_w(ui: &egui::Ui) -> f32 {
    let [vol, _, inp, out] = row_names();
    [vol, inp, out].iter().map(|t| row_name_w(ui, t)).fold(0.0, f32::max)
}

/// A row's name, `w` wide, as bright as reads on the header.
fn row_name(ui: &mut egui::Ui, text: &str, w: f32, th: &Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
    let ink = crate::theme::readable(
        &[th.panel, th.panel_raised],
        &[th.text_dim, th.text],
        crate::theme::READ_TEXT,
    );
    ui.painter().text(
        pos2(r.left(), r.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(10.0),
        c(ink),
    );
}

fn head_icon(ui: &mut egui::Ui, icon: HeadIcon, th: &Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    let p = ui.painter();
    let col = c(th.text_dim);
    let s = Stroke::new(1.2_f32, col);
    let m = r.center();
    match icon {
        HeadIcon::Wave => {
            for (k, h) in [2.0f32, 5.0, 3.0, 6.5, 4.0, 2.0].iter().enumerate() {
                let x = r.left() + 3.0 + k as f32 * 2.2;
                p.line_segment([pos2(x, m.y - h), pos2(x, m.y + h)], s);
            }
        }
        HeadIcon::Bus => {
            p.line_segment([pos2(r.left() + 2.0, m.y - 4.0), pos2(m.x, m.y)], s);
            p.line_segment([pos2(r.left() + 2.0, m.y + 4.0), pos2(m.x, m.y)], s);
            p.line_segment([pos2(m.x, m.y), pos2(r.right() - 2.0, m.y)], s);
        }
        HeadIcon::Midi => {
            for k in 0..4 {
                let x = r.left() + 3.0 + k as f32 * 3.0;
                p.rect_stroke(
                    Rect::from_min_size(pos2(x, m.y - 5.0), vec2(2.6, 10.0)),
                    Rounding::ZERO,
                    s,
                );
            }
        }
    }
}

/// "+0", "-3.5": a level as the leading editor shows it.
fn level_text(v: f32) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{:+.0}", v)
    } else {
        format!("{v:+.1}")
    }
}

/// The header's level meter: a slim vertical bar down the right edge.
pub fn header_meter(p: &egui::Painter, r: Rect, level: f32, th: &Theme) {
    p.rect_filled(r, Rounding::ZERO, c(th.wave_background));
    p.rect_stroke(r, Rounding::ZERO, Stroke::new(1.0_f32, ca(th.border, 200)));
    let db = 20.0 * level.max(1e-9).log10();
    let f = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    if f > 0.0 {
        let lit = Rect::from_min_max(
            pos2(r.left() + 1.0, r.bottom() - r.height() * f),
            pos2(r.right() - 1.0, r.bottom() - 1.0),
        );
        p.rect_filled(
            lit,
            Rounding::ZERO,
            if db > -0.1 {
                c(th.meter_high)
            } else if db > -12.0 {
                c(th.meter_mid)
            } else {
                c(th.meter_low)
            },
        );
    }
    // A short mark at the bottom, like the leading editor's idle meters.
    p.line_segment(
        [
            pos2(r.left() + 1.0, r.bottom() - 2.0),
            pos2(r.right() - 1.0, r.bottom() - 2.0),
        ],
        Stroke::new(1.0_f32, c(th.meter_mid)),
    );
}

// ------------------------------------------------------------ the strip

#[derive(Clone, Copy, PartialEq)]
enum Glyph {
    Mix,
    Routing,
    Effects,
    Metronome,
    Video,
    Snap,
    Stretch,
}

/// The Snapping magnet, in `r` (as on the Multitrack's strip).
pub(crate) fn magnet(p: &egui::Painter, r: Rect, col: egui::Color32) {
    glyph(p, Glyph::Snap, r, col);
}

fn glyph(p: &egui::Painter, g: Glyph, r: Rect, col: egui::Color32) {
    let s = Stroke::new(1.5_f32, col);
    let ctr = r.center();
    match g {
        Glyph::Mix => {
            // Three faders.
            for (k, h) in [(-5.0f32, 0.3f32), (0.0, -0.25), (5.0, 0.1)] {
                let x = ctr.x + k;
                p.line_segment([pos2(x, ctr.y - 6.0), pos2(x, ctr.y + 6.0)], s);
                p.rect_filled(
                    Rect::from_center_size(pos2(x, ctr.y + h * 10.0), vec2(4.0, 2.5)),
                    Rounding::ZERO,
                    col,
                );
            }
        }
        Glyph::Routing => {
            // Two arrows, one each way.
            p.line_segment(
                [
                    pos2(ctr.x - 7.0, ctr.y - 3.0),
                    pos2(ctr.x + 7.0, ctr.y - 3.0),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(ctr.x + 7.0, ctr.y - 3.0),
                    pos2(ctr.x + 4.0, ctr.y - 6.0),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(ctr.x - 7.0, ctr.y + 3.0),
                    pos2(ctr.x + 7.0, ctr.y + 3.0),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(ctr.x - 7.0, ctr.y + 3.0),
                    pos2(ctr.x - 4.0, ctr.y + 6.0),
                ],
                s,
            );
        }
        Glyph::Effects => {
            p.text(
                ctr,
                Align2::CENTER_CENTER,
                "fx",
                FontId::new(13.0, egui::FontFamily::Proportional),
                col,
            );
        }
        Glyph::Metronome => {
            let pts = vec![
                pos2(ctr.x - 5.5, ctr.y + 6.5),
                pos2(ctr.x - 2.0, ctr.y - 6.5),
                pos2(ctr.x + 2.0, ctr.y - 6.5),
                pos2(ctr.x + 5.5, ctr.y + 6.5),
            ];
            p.add(egui::Shape::closed_line(pts, s));
            p.line_segment(
                [pos2(ctr.x, ctr.y + 4.0), pos2(ctr.x + 5.0, ctr.y - 5.0)],
                s,
            );
        }
        Glyph::Video => {
            // A strip of film.
            let f = Rect::from_center_size(ctr, vec2(13.0, 10.0));
            p.rect_stroke(f, Rounding::same(1.5), s);
            for k in 0..3 {
                let x = f.left() + 3.0 + k as f32 * 3.5;
                p.line_segment([pos2(x, f.top()), pos2(x, f.top() + 2.0)], s);
                p.line_segment([pos2(x, f.bottom() - 2.0), pos2(x, f.bottom())], s);
            }
        }
        Glyph::Snap => {
            // A magnet.
            let n = 12;
            let pts: Vec<egui::Pos2> = (0..=n)
                .map(|k| {
                    let a = std::f32::consts::PI * k as f32 / n as f32;
                    pos2(ctr.x + 5.0 * a.cos(), ctr.y + 1.0 + 5.0 * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(3.0_f32, col)));
            p.line_segment(
                [
                    pos2(ctr.x - 5.0, ctr.y + 1.0),
                    pos2(ctr.x - 5.0, ctr.y - 6.0),
                ],
                Stroke::new(3.0_f32, col),
            );
            p.line_segment(
                [
                    pos2(ctr.x + 5.0, ctr.y + 1.0),
                    pos2(ctr.x + 5.0, ctr.y - 6.0),
                ],
                Stroke::new(3.0_f32, col),
            );
        }
        Glyph::Stretch => {
            // A clip corner with the stretch triangle.
            p.rect_stroke(
                Rect::from_center_size(ctr, vec2(14.0, 10.0)),
                Rounding::same(1.0),
                s,
            );
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(ctr.x + 7.0, ctr.y - 5.0),
                    pos2(ctr.x + 1.0, ctr.y - 5.0),
                    pos2(ctr.x + 7.0, ctr.y + 1.0),
                ],
                col,
                Stroke::NONE,
            ));
        }
    }
}

fn strip_button(ui: &mut egui::Ui, g: Glyph, on: bool, tip: &str, th: &Theme) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 20.0), Sense::click());
    let resp = resp.on_hover_text(tr(tip));
    let p = ui.painter_at(rect.expand(1.0));
    let hover = resp.hovered();
    if th.bevel.is_some() {
        p.rect_filled(
            rect,
            0.0,
            if on {
                lerp(th.panel_raised, th.accent, 0.25)
            } else {
                c(th.panel_raised)
            },
        );
        crate::skin::bevel(&p, rect, th, on || resp.is_pointer_button_down_on());
    } else if on || hover {
        p.rect_filled(
            rect,
            Rounding::same(3.0),
            if on {
                ca(th.accent, 46)
            } else {
                ca(th.text, 14)
            },
        );
        if on {
            p.rect_stroke(
                rect,
                Rounding::same(3.0),
                Stroke::new(1.0_f32, ca(th.accent, 160)),
            );
        }
    }
    glyph(
        &p,
        g,
        rect,
        if on {
            c(th.accent)
        } else if hover {
            c(th.text)
        } else {
            c(th.text_dim)
        },
    );
    resp
}

/// The strip above the track headers.
pub fn strip(ui: &mut egui::Ui, st: &mut State, rect: Rect) {
    let th = st.theme.clone();
    ui.allocate_new_ui(
        egui::UiBuilder::new().max_rect(rect.shrink2(vec2(4.0, 1.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (v, g, tip) in [
                    (
                        HeaderView::Mix,
                        Glyph::Mix,
                        mark("Mix: level, pan, input and output"),
                    ),
                    (
                        HeaderView::Routing,
                        Glyph::Routing,
                        mark("Routing: inputs, outputs, sends and sidechains"),
                    ),
                    (
                        HeaderView::Effects,
                        Glyph::Effects,
                        mark("Effects: every track's rack"),
                    ),
                ] {
                    if strip_button(ui, g, st.prefs.header_view == v, tip, &th).clicked() {
                        st.prefs.header_view = v;
                        st.prefs.save();
                    }
                }
                ui.add_space(8.0);
                let m = st.session.tempo.metronome;
                if strip_button(
                    ui,
                    Glyph::Metronome,
                    m,
                    mark("Metronome (shows its row above the tracks)"),
                    &th,
                )
                .clicked()
                {
                    st.session.tempo.metronome = !m;
                    st.live_metronome();
                }
                if let Some(shown) = st.session.video.as_ref().map(|v| v.shown) {
                    if strip_button(
                        ui,
                        Glyph::Video,
                        shown,
                        mark("Video track (shows its row above the tracks; the Video panel plays it either way)"),
                        &th,
                    )
                    .clicked()
                    {
                        let before = st.session.clone();
                        if let Some(v) = &mut st.session.video {
                            v.shown = !shown;
                        }
                        st.commit_session(if shown { "Hide Video Track" } else { "Show Video Track" }, before);
                    }
                }
                // Right-click: what it snaps to, and how strongly.
                let snap = strip_button(ui, Glyph::Snap, st.prefs.snap_ruler, mark("Snapping"), &th);
                if snap.clicked() {
                    st.prefs.snap_ruler = !st.prefs.snap_ruler;
                    st.prefs.save();
                }
                snap.context_menu(|ui| crate::ruler::snap_items(ui, st));
                if strip_button(
                    ui,
                    Glyph::Stretch,
                    st.prefs.stretch_handles,
                    mark("Stretch handles on clips"),
                    &th,
                )
                .clicked()
                {
                    st.prefs.stretch_handles = !st.prefs.stretch_handles;
                    st.prefs.save();
                }
            });
        },
    );
}

// ------------------------------------------------------------ headers

/// How a track header lays itself out in the room it has: what gives way
/// first as it narrows or shortens, so nothing overlaps and the level and
/// pan stay in reach at any size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeaderFit {
    /// The track-kind icon before the name.
    pub icon: bool,
    /// Width of what sits right of the name on the top row.
    pub top_right_w: f32,
    /// Only one row fits: level and pan as small dials on the top row.
    pub mini_dials: bool,
    /// The pan dial is shown (not in 3D Space, where the track's spot pans).
    pub pan: bool,
    /// The words Vol and Pan on their row.
    pub row_names: bool,
    /// The values beside the level and pan dials.
    pub values: bool,
    /// The dials' knob size.
    pub knob: f32,
    /// Mono sits on the top row: a header without the level and pan row,
    /// when the name keeps enough room. (Otherwise it is beside pan.)
    pub mono_on_top: bool,
}

/// What a header holds that changes the room it needs.
#[derive(Debug, Clone, Copy)]
pub struct HeaderHas {
    pub kind: TrackKind,
    pub view: HeaderView,
    /// The pan dial (not in 3D Space).
    pub pan: bool,
    /// The Layers key.
    pub layers: bool,
    /// Width of the bus-only keys (Gather, Shrink) with their gaps.
    pub bus_keys_w: f32,
    /// Widths of the words Vol and Pan.
    pub names_w: [f32; 2],
}

/// The width of a header letter key and the gap between keys.
const KEY_W: f32 = 17.0;
const KEY_GAP: f32 = 2.0;
/// The keys spelled out: Mono and Pre (pre-render).
const MONO_W: f32 = 32.0;
const PRE_W: f32 = 24.0;
/// The Layers key and the gap before it.
const LAYERS_W: f32 = 24.0;
/// The least room for the name that leaves space for Mono on the top row.
const NAME_WITH_MONO: f32 = 48.0;
/// The small dials of a one-row header.
const MINI_KNOB: f32 = 14.0;

impl HeaderFit {
    /// For a header's inner `rect`.
    pub fn new(rect: Rect, has: HeaderHas) -> HeaderFit {
        let HeaderHas {
            kind,
            view,
            pan,
            layers,
            bus_keys_w,
            names_w,
        } = has;
        let w = rect.width();
        // M and S; R; I (audio tracks).
        let keys = match kind {
            TrackKind::Bus => 2.0,
            TrackKind::Midi => 3.0,
            _ => 4.0,
        };
        let keys_w = keys * KEY_W + (keys - 1.0) * KEY_GAP + bus_keys_w;
        // A second row needs the top row (about 20) and a gap.
        let mini_dials = view == HeaderView::Mix && rect.height() < 20.0 + 3.0 + ROW_H - 4.0;
        let dials = if pan { 2.0 } else { 1.0 };
        let mini_w = if mini_dials {
            4.0 + dials * MINI_KNOB + (dials - 1.0) * KEY_GAP + KEY_GAP
        } else {
            0.0
        };
        let mut top_right_w = keys_w + mini_w;
        let mono_on_top = (mini_dials || view != HeaderView::Mix)
            && w - top_right_w - MONO_W - KEY_GAP - 4.0 >= NAME_WITH_MONO;
        if mono_on_top {
            top_right_w += MONO_W + KEY_GAP;
        }
        // The icon goes once the name would have less than 60 points.
        let icon = w - top_right_w - 20.0 >= 60.0;
        // The level/pan row, left of Mono (and Layers): the words go
        // first, then the values, leaving bare dials.
        let row_w = w - MONO_W - 4.0 - if layers { LAYERS_W } else { 0.0 };
        let full = |names: bool, values: bool| {
            let words = if names {
                names_w[0] + 4.0 + if pan { names_w[1] + 4.0 } else { 0.0 }
            } else {
                0.0
            };
            dial_width(18.0, values) * dials + words + if pan { 10.0 } else { 0.0 }
        };
        let row_names = full(true, true) <= row_w;
        let values = full(false, true) <= row_w;
        HeaderFit {
            icon,
            top_right_w,
            mini_dials,
            pan,
            row_names,
            values,
            knob: 18.0,
            mono_on_top,
        }
    }
}

fn tr_volume_tip() -> String {
    tr("Volume (dB). Double-click the knob for 0 dB, or the number to type one; while typing, Shift-double-click other tracks' values to type into them too.").to_string()
}

fn tr_pan_tip() -> String {
    tr("Pan. Double-click the knob for centre, or the number to type one (L30, R30, C); while typing, Shift-double-click other tracks' values to type into them too.").to_string()
}

/// A pan of -100..100 as the header shows it: "L67", "C", "R91".
fn pan_text(v: f32) -> String {
    if v.abs() < 0.5 {
        "C".to_string()
    } else if v < 0.0 {
        format!("L{:.0}", -v)
    } else {
        format!("R{v:.0}")
    }
}

/// The track's name, `w` points wide: shown cut short with "…" when it
/// does not fit (in full in its tooltip); a click edits it.
fn track_name(ui: &mut egui::Ui, st: &mut State, ti: usize, w: f32) -> Response {
    let id = st.session.tracks[ti].id;
    let edit_id = egui::Id::new(("track-name-edit", id));
    let editing = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(edit_id).unwrap_or(false));
    let tr = &mut st.session.tracks[ti];
    if editing {
        let r = ui.add(
            egui::TextEdit::singleline(&mut tr.name)
                .id(edit_id.with("text"))
                .desired_width(w)
                .frame(false)
                .font(egui::TextStyle::Body),
        );
        // Focus can take a frame to land, so editing ends once it has
        // left (Enter, Escape or a click elsewhere), not before it came.
        let asked = ui
            .ctx()
            .data(|d| d.get_temp::<u64>(edit_id.with("asked")).unwrap_or(0));
        if r.lost_focus() || (!r.has_focus() && ui.ctx().cumulative_pass_nr() > asked + 2) {
            ui.ctx().data_mut(|d| d.insert_temp(edit_id, false));
        }
        return r;
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let shown = elide(ui, &tr.name, &font, w);
    let cut = shown != tr.name;
    let (r, resp) = ui.allocate_exact_size(vec2(w, 18.0), Sense::click());
    ui.painter().with_clip_rect(r).text(
        pos2(r.left() + 2.0, r.center().y),
        Align2::LEFT_CENTER,
        &shown,
        font,
        ui.visuals().text_color(),
    );
    let resp = if cut {
        resp.on_hover_text(tr.name.clone())
    } else {
        resp
    };
    if resp.clicked() {
        let now = ui.ctx().cumulative_pass_nr();
        ui.ctx().data_mut(|d| {
            d.insert_temp(edit_id, true);
            d.insert_temp(edit_id.with("asked"), now);
        });
        ui.memory_mut(|m| m.request_focus(edit_id.with("text")));
        ui.ctx().request_repaint();
    }
    resp
}

/// One track's header, as the strip's view says.
pub fn header(ui: &mut egui::Ui, st: &mut State, ti: usize, rect: Rect) {
    apply_type_group(ui, st);
    let th = st.theme.clone();
    let before = crate::state::Before::take(ui, st);
    let mut live = false;
    let mut structural = false;
    let mut clicked: Option<char> = None;
    let mut gather_click = false;
    let mut shrink_click = false;
    let mut moved: Vec<(LaneTarget, f64)> = Vec::new();
    let mods = ui.input(|i| i.modifiers);
    let kind = st.session.tracks[ti].kind;
    let id = st.session.tracks[ti].id;
    let h = st.session.tracks[ti].height;
    let mut name_r: Option<Response> = None;
    let [vol_name, pan_name, _, _] = row_names();
    let name_col = name_column_w(ui);
    let bus_keys_w = {
        let t = &st.session.tracks[ti];
        match (kind == TrackKind::Bus, t.gather) {
            (false, _) => 0.0,
            (true, false) => 22.0 + KEY_GAP,
            (true, true) => 2.0 * (22.0 + KEY_GAP),
        }
    };
    let fit = HeaderFit::new(
        rect,
        HeaderHas {
            kind,
            view: st.prefs.header_view,
            pan: st.session.space.is_none(),
            layers: crate::layers::has_header_key(st, ti),
            bus_keys_w,
            names_w: [name_col, row_name_w(ui, pan_name)],
        },
    );
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
        // Name and the letters, in every view.
        ui.horizontal(|ui| {
            if fit.icon {
                head_icon(
                    ui,
                    match kind {
                        TrackKind::Bus => HeadIcon::Bus,
                        TrackKind::Midi => HeadIcon::Midi,
                        _ => HeadIcon::Wave,
                    },
                    &th,
                );
            }
            // The name takes what the buttons (and, in a one-row header,
            // the small dials) leave, cut short with "…" rather than
            // running under them.
            let mut name_w = (ui.available_width() - fit.top_right_w - 4.0).max(12.0);
            // 3D Space: "5.1" on a track that plays from its speakers,
            // "3D Bus" on one, where the name keeps some room.
            let t = &st.session.tracks[ti];
            if let Some(b) = crate::surround::badge(&st.session, t) {
                let font = FontId::proportional(10.0);
                let g = ui.painter().layout_no_wrap(b, font, c(th.accent));
                let w = g.size().x + 8.0;
                if name_w - w - 4.0 >= 30.0 {
                    let (r, resp) = ui.allocate_exact_size(vec2(w, 14.0), Sense::hover());
                    ui.painter().rect_stroke(r, 3.0, Stroke::new(1.0_f32, ca(th.accent, 150)));
                    ui.painter().galley(r.center() - g.size() / 2.0, g, c(th.accent));
                    resp.on_hover_text(crate::surround::badge_tip(t));
                    name_w -= w + 4.0;
                }
            }
            let r = track_name(ui, st, ti, name_w);
            structural |= r.lost_focus()
                && before.session().is_some_and(|b| b.tracks[ti].name != st.session.tracks[ti].name);
            name_r = Some(r);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // Mute, Solo, Arm and (audio tracks) Monitor Input, at
                // every header height and in every view.
                if kind == TrackKind::Audio {
                    let (on, armed) = (st.session.tracks[ti].monitor, st.session.tracks[ti].armed);
                    if monitor_key(ui, on, armed, &th) {
                        clicked = Some('I');
                    }
                }
                let tr = &st.session.tracks[ti];
                // Buses: Gather keeps what is routed in right under it.
                if kind == TrackKind::Bus
                    && letter(
                        ui,
                        tr.gather,
                        "Gather",
                        th.accent,
                        mark("Gather: keep the tracks routed into this bus together right under it, in their track order"),
                        &th,
                    )
                {
                    gather_click = true;
                }
                // With Gather on: Shrink shows the gathered tracks at the
                // smallest height (their own comes back when it is off).
                if kind == TrackKind::Bus
                    && tr.gather
                    && letter(
                        ui,
                        tr.gather_shrink,
                        "Shrink",
                        th.accent,
                        mark("Shrink the gathered tracks to the smallest height (click again for their own)"),
                        &th,
                    )
                {
                    shrink_click = true;
                }
                if kind != TrackKind::Bus
                    && letter(
                        ui,
                        tr.armed,
                        "R",
                        th.arm_key(),
                        mark("Arm for recording (Ctrl+Shift: every track)"),
                        &th,
                    )
                {
                    clicked = Some('R');
                }
                if letter(
                    ui,
                    tr.solo,
                    "S",
                    th.solo_key(),
                    mark("Solo (Ctrl: this one only; Ctrl+Shift: every track)"),
                    &th,
                ) {
                    clicked = Some('S');
                }
                if letter(
                    ui,
                    tr.mute,
                    "M",
                    th.mute_key(),
                    mark("Mute (Ctrl+Shift: every track)"),
                    &th,
                ) {
                    clicked = Some('M');
                }
                // (Pre-render sits beside polarity, on the input row.)
                // A header one row high keeps its level and pan as two
                // small dials beside the letters.
                if fit.mini_dials {
                    ui.add_space(4.0);
                    let tr = &mut st.session.tracks[ti];
                    if fit.pan {
                        let mut pan = tr.pan * 100.0;
                        let tip = format!("{} {}", tr_pan_tip(), pan_text(pan));
                        if dial_in(
                            ui,
                            &mut pan,
                            -100.0..=100.0,
                            0.0,
                            pan_text,
                            &th,
                            14.0,
                            false,
                            Some((1, tr.id)),
                        )
                        .on_hover_text(tip)
                        .changed()
                        {
                            tr.pan = pan / 100.0;
                            live = true;
                            moved.push((LaneTarget::Pan, tr.pan as f64));
                        }
                    }
                    let tip = format!("{} {} dB", tr_volume_tip(), level_text(tr.volume_db));
                    if dial_in(
                        ui,
                        &mut tr.volume_db,
                        -60.0..=12.0,
                        0.0,
                        level_text,
                        &th,
                        14.0,
                        false,
                            Some((0, tr.id)),
                        )
                    .on_hover_text(tip)
                    .changed()
                    {
                        live = true;
                        moved.push((LaneTarget::Volume, tr.volume_db as f64));
                    }
                }
                // Without a level and pan row, Mono comes up here.
                if fit.mono_on_top {
                    mono_button(ui, st, ti, &th);
                }
            });
        });
        // A right-click on the name: the track's menu, as on the rest of
        // the header.
        if let Some(r) = name_r.take() {
            crate::lane_menu::header_menu(&r, st, ti, rect);
        }
        // Nothing draws past the header's own rows (a point more on the
        // right, for the outline of the last key).
        let rows = Rect::from_min_max(rect.min, rect.max + vec2(1.0, 0.0));
        ui.set_clip_rect(rows.intersect(ui.clip_rect()));
        match st.prefs.header_view {
            HeaderView::Mix if fit.mini_dials || ui.available_height() < ROW_H - 4.0 => {}
            HeaderView::Mix => {
                ui.horizontal(|ui| {
                    let tr = &mut st.session.tracks[ti];
                    // The words, then the values beside the dials, give
                    // way first in a narrow header; the dials stay.
                    if fit.row_names {
                        row_name(ui, vol_name, name_col, &th);
                    }
                    let tip = format!("{} {} dB", tr_volume_tip(), level_text(tr.volume_db));
                    if dial_in(
                        ui,
                        &mut tr.volume_db,
                        -60.0..=12.0,
                        0.0,
                        level_text,
                        &th,
                        fit.knob,
                        fit.values,
                            Some((0, tr.id)),
                        )
                    .on_hover_text(tip)
                    .changed()
                    {
                        live = true;
                        moved.push((LaneTarget::Volume, tr.volume_db as f64));
                    }
                    if fit.pan {
                        ui.add_space(if fit.row_names { 6.0 } else { 2.0 });
                        if fit.row_names {
                            row_name(ui, pan_name, row_name_w(ui, pan_name), &th);
                        }
                        let mut pan = tr.pan * 100.0;
                        let tip = format!("{} {}", tr_pan_tip(), pan_text(pan));
                        if dial_in(
                            ui,
                            &mut pan,
                            -100.0..=100.0,
                            0.0,
                            pan_text,
                            &th,
                            fit.knob,
                            fit.values,
                            Some((1, tr.id)),
                        )
                        .on_hover_text(tip)
                        .changed()
                        {
                            tr.pan = pan / 100.0;
                            live = true;
                            moved.push((LaneTarget::Pan, tr.pan as f64));
                        }
                    }
                    // At the row's right end: Mono, and Layers before it
                    // on a track whose clips overlap.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = KEY_GAP;
                        mono_button(ui, st, ti, &th);
                        crate::layers::header_key(ui, st, ti, &th);
                    });
                });
                // Rows come and go with the track's height, in order of
                // use, only when a whole row fits (none is ever cut off).
                let fits = |ui: &egui::Ui| ui.available_height() >= ROW_H;
                if kind == TrackKind::Midi && fits(ui) {
                    instrument_row(ui, st, ti, &th);
                }
                if kind != TrackKind::Bus && fits(ui) {
                    input_row(ui, st, id, &th);
                }
                if fits(ui) {
                    structural |= output_row(ui, st, ti, &th);
                }
                if fits(ui) {
                    structural |= strip_options_row(ui, st, ti, &th);
                }
                let room = (ui.available_height() / ROW_H).floor() as usize;
                if room >= 2 {
                    structural |= sends_rows(ui, st, ti, &th, room - 1);
                }
            }
            HeaderView::Routing => {
                if kind == TrackKind::Midi {
                    instrument_row(ui, st, ti, &th);
                }
                if kind != TrackKind::Bus {
                    input_row(ui, st, id, &th);
                }
                structural |= output_row(ui, st, ti, &th);
                let room = ((h - 70.0) / 21.0).max(0.0) as usize;
                structural |= sends_rows(ui, st, ti, &th, room.max(1));
                structural |= key_rows(ui, st, ti, &th);
            }
            HeaderView::Effects => {
                rack_rows(ui, st, ti as u16, h, &th);
            }
        }
    });
    if live {
        let down = ui.input(|i| i.pointer.any_down());
        if !st.gesture {
            st.commit_live("Track settings", before.get(st));
            st.gesture = down;
        }
        st.live_track(ti);
        for (target, value) in moved {
            st.auto_moved(ti, target, value);
        }
    }
    if gather_click {
        let before = st.session.clone();
        let t = &mut st.session.tracks[ti];
        t.gather = !t.gather;
        st.commit_session("Gather Routed Tracks", before);
    }
    if shrink_click {
        let before = st.session.clone();
        let t = &mut st.session.tracks[ti];
        t.gather_shrink = !t.gather_shrink;
        st.commit_session("Shrink Gathered Tracks", before);
    }
    match clicked {
        Some('S') => st.click_solo(ti, mods),
        Some('M') => st.click_mute(ti, mods),
        Some('R') => st.click_arm(ti, mods),
        Some('I') => click_monitor(ui, st, ti, mods),
        _ => {}
    }
    if structural {
        st.commit_session("Routing", before.get(st));
    }
}

/// The automation mode and the lanes shown. True when
/// the mix changes shape (rebuilt).
fn strip_options_row(ui: &mut egui::Ui, st: &mut State, ti: usize, th: &Theme) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let tr = &st.session.tracks[ti];
        let mode = tr.automation;
        let id = tr.id;
        egui::ComboBox::from_id_salt(("auto-mode", id))
            .selected_text(RichText::new(mode.label()).size(10.0))
            .width(50.0)
            .show_ui(ui, |ui| {
                for m in AutomationMode::ALL {
                    if ui.selectable_label(m == mode, m.label()).clicked() {
                        st.session.tracks[ti].automation = m;
                        changed = true;
                    }
                }
            })
            .response
            .on_hover_text(crate::i18n::tr(
                "Automation: Read plays the lanes; Write, Latch and Touch record \
                 the volume and pan you move while playing.",
            ));
        let tr = &st.session.tracks[ti];
        let shown = st.shown_lane(ti).is_some();
        let slots = crate::mixing::lane_slots(tr);
        let lanes: Vec<(String, egui::Color32)> = tr
            .lanes
            .iter()
            .map(|l| (crate::mixing::lane_label_in(&slots, &l.target), crate::mixing::lane_rgb(&l.target)))
            .collect();
        let cur = st.shown_lane(ti);
        let bus = tr.kind == TrackKind::Bus;
        // The lane picker: the shown lane's colour and name (the curve
        // over the clips has the same colour), "2/3" when the track has
        // more; a click shows or hides the lanes. The arrow beside it
        // picks one, adds one, or shows them on all tracks.
        let keys = if bus { PRE_W + KEY_GAP } else { 0.0 };
        let w = (ui.available_width() - keys - 20.0).max(44.0);
        let (r, toggle) = ui.allocate_exact_size(vec2(w, 16.0), Sense::click());
        {
            let p = ui.painter();
            let hot = toggle.hovered();
            let fill = if shown { ca(th.accent, 46) } else { ca(th.background, 140) };
            p.rect_filled(r, 3.0, fill);
            let edge = if hot { c(th.text) } else if shown { ca(th.accent, 200) } else { ca(th.text_dim, 120) };
            p.rect_stroke(r, 3.0, Stroke::new(1.0_f32, edge));
            let dot = pos2(r.left() + 8.0, r.center().y);
            let (name, col) = match cur.and_then(|k| lanes.get(k)) {
                Some((n, col)) => (n.clone(), *col),
                None => (crate::i18n::tr("Lanes").to_string(), c(th.text_dim)),
            };
            if shown {
                p.circle_filled(dot, 3.5, col);
            } else {
                p.circle_stroke(dot, 3.0, Stroke::new(1.2_f32, col));
            }
            let count = match (cur, lanes.len()) {
                (Some(k), n) if n > 1 => format!("{}/{n}", k + 1),
                (None, n) if n > 0 => format!("{n}"),
                _ => String::new(),
            };
            let cg = p.layout_no_wrap(count, egui::FontId::proportional(9.5), c(th.text_dim));
            let room = (r.width() - 18.0 - cg.size().x - 6.0).max(8.0);
            let ink = if shown { col } else { c(th.text_dim) };
            let ng = p.layout(name, egui::FontId::proportional(10.5), ink, f32::INFINITY);
            let clip_r = Rect::from_min_max(pos2(r.left() + 14.0, r.top()), pos2(r.left() + 14.0 + room, r.bottom()));
            p.with_clip_rect(clip_r).galley(pos2(clip_r.left(), r.center().y - ng.size().y / 2.0), ng, ink);
            p.galley(pos2(r.right() - 4.0 - cg.size().x, r.center().y - cg.size().y / 2.0), cg, c(th.text_dim));
        }
        let toggle = toggle.on_hover_text(crate::i18n::tr(
            "Show or hide this track's automation lanes over its clips (L; Alt+L: every \
             track). The arrow picks which lane, adds one, or shows them on all tracks.",
        ));
        if toggle.clicked() {
            st.toggle_lanes(ti);
        }
        ui.menu_button(RichText::new("\u{25BE}").size(10.0), |ui| {
            // Adding a lane comes first.
            ui.menu_button(crate::i18n::tr("Add Lane"), |ui| {
                crate::mixing::lanes_menu(ui, st, ti)
            });
            ui.separator();
            if ui
                .selectable_label(shown, crate::i18n::tr("Show Lanes over the Clips"))
                .clicked()
            {
                st.toggle_lanes(ti);
                ui.close_menu();
            }
            let all_on = !st.session.tracks.is_empty()
                && (0..st.session.tracks.len()).all(|t| st.shown_lane(t).is_some());
            if ui
                .selectable_label(all_on, crate::i18n::tr("Show Lanes on All Tracks"))
                .clicked()
            {
                st.set_all_lanes(!all_on);
                ui.close_menu();
            }
            if !lanes.is_empty() {
                ui.separator();
            }
            for (k, (name, col)) in lanes.iter().enumerate() {
                let text = RichText::new(format!("\u{25CF}  {name}")).color(*col);
                if ui.selectable_label(cur == Some(k), text).clicked() {
                    st.mixing.shown.insert(id, k);
                    st.session.tracks[ti].show_lanes = true;
                    changed = true;
                    ui.close_menu();
                }
            }
        });
        // A bus has no input row: its Pre-render key sits here.
        if bus {
            prerender_button(ui, st, id, th);
        }
    });
    changed
}

/// Whether the clips of track `t` that play a two-channel file all play
/// it summed to the middle (Mono Input): None when it has no such clip.
pub fn mono_input(s: &af2_core::Session, t: &af2_core::Track) -> Option<bool> {
    let stereo: Vec<&af2_core::Clip> = t
        .clips
        .iter()
        .filter(|c| s.media(c.media).is_some_and(|m| m.channels == 2))
        .collect();
    if stereo.is_empty() {
        return None;
    }
    Some(stereo.iter().all(|c| {
        c.props
            .channel_map
            .as_ref()
            .is_some_and(|m| m.len() == 2 && m.iter().all(|x| x.left == 0.5 && x.right == 0.5))
    }))
}

/// Sets Mono Input on track `ti`: every stereo clip plays both channels
/// at half to both sides (Source Channels; no audio is rewritten), or,
/// off, plays as recorded again. True when anything changed.
pub fn set_mono_input(s: &mut af2_core::Session, ti: usize, on: bool) -> bool {
    use af2_core::session::ChannelSend;
    let centre = vec![
        ChannelSend {
            left: 0.5,
            right: 0.5
        };
        2
    ];
    let stereo: Vec<bool> = s.tracks[ti]
        .clips
        .iter()
        .map(|c| s.media(c.media).is_some_and(|m| m.channels == 2))
        .collect();
    let mut changed = false;
    for (c, two) in s.tracks[ti].clips.iter_mut().zip(stereo) {
        if !two {
            continue;
        }
        let want = if on {
            Some(centre.clone())
        } else if c.props.channel_map.as_ref() == Some(&centre) {
            None
        } else {
            continue;
        };
        if c.props.channel_map != want {
            c.props.channel_map = want;
            changed = true;
        }
    }
    changed
}

/// The track's one Mono button. A click switches mono on (folded
/// after the effects) or, when any mono is on, off. Right-click picks
/// which: Mono Input (each stereo clip summed before the effects; audio
/// tracks) and Fold to Mono after Effects (the track's whole signal,
/// after its effects or instrument, before fader and pan).
fn mono_button(ui: &mut egui::Ui, st: &mut State, ti: usize, th: &Theme) {
    let t = &st.session.tracks[ti];
    let fold = t.mono;
    let t_mono_input = t.mono_input;
    let input = mono_input(&st.session, t);
    let audio = t.kind == TrackKind::Audio;
    let t_kind = t.kind;
    // A MIDI track's Mono Input is its own switch (it has no clips to
    // sum); it lights the button as an audio track's summed clips do.
    let input_on = if t_kind == TrackKind::Midi {
        t_mono_input
    } else {
        input == Some(true)
    };
    let on = fold || input_on;
    if let Some(why) = crate::surround::no_mono(&st.session, t) {
        ui.add_enabled_ui(false, |ui| letter_resp(ui, false, "Mono", th.accent, "", th))
            .inner
            .on_disabled_hover_text(why);
        return;
    }
    let tip = match (fold, input_on) {
        (true, true) => mark("Mono: input summed and folded after the effects. Click: off. Right-click: options"),
        (true, false) => mark("Mono: folded after the effects. Click: off. Right-click: options"),
        (false, true) => mark("Mono: input summed (before the effects). Click: off. Right-click: options"),
        (false, false) => mark("Mono: click to fold left and right together after the effects. Right-click: Mono Input or Fold after Effects"),
    };
    let r = letter_resp(ui, on, "Mono", th.accent, tip, th);
    let mut act: Option<(&str, Box<dyn FnOnce(&mut af2_core::Session) -> bool>)> = None;
    if r.clicked() {
        act = Some(if on {
            (
                "Mono Off",
                Box::new(move |s: &mut af2_core::Session| {
                    let a = std::mem::replace(&mut s.tracks[ti].mono, false);
                    let b = std::mem::replace(&mut s.tracks[ti].mono_input, false);
                    set_mono_input(s, ti, false) || a || b
                }),
            )
        } else {
            (
                "Mono",
                Box::new(move |s: &mut af2_core::Session| {
                    s.tracks[ti].mono = true;
                    true
                }),
            )
        });
    }
    r.context_menu(|ui| {
        ui.set_min_width(240.0);
        if audio {
            let (label, enabled) = match input {
                None => ("Mono Input \u{2014} needs a stereo clip".to_string(), false),
                Some(_) => ("Mono Input (before Effects)".to_string(), true),
            };
            let mut v = input == Some(true);
            if ui
                .add_enabled(enabled, egui::Checkbox::new(&mut v, label))
                .on_hover_text(tr("Each stereo clip plays both its channels, at half, to both sides (Source Channels; no audio is rewritten)"))
                .clicked()
            {
                act = Some((
                    "Mono Input",
                    Box::new(move |s: &mut af2_core::Session| set_mono_input(s, ti, v)),
                ));
                ui.close_menu();
            }
        } else if t_kind == TrackKind::Midi {
            let mut v = t_mono_input;
            if ui
                .checkbox(&mut v, tr("Mono Input (before Effects)"))
                .on_hover_text(tr("The instrument's left and right folded into one centred signal before the track's effects"))
                .clicked()
            {
                act = Some((
                    "Mono Input",
                    Box::new(move |s: &mut af2_core::Session| {
                        s.tracks[ti].mono_input = v;
                        true
                    }),
                ));
                ui.close_menu();
            }
        }
        let mut f = fold;
        if ui
            .checkbox(&mut f, tr("Fold to Mono after Effects"))
            .on_hover_text(tr("Left and right folded into one centred signal after the track's effects (and a MIDI track's instrument), before fader and pan"))
            .clicked()
        {
            act = Some((
                "Fold to Mono",
                Box::new(move |s: &mut af2_core::Session| {
                    s.tracks[ti].mono = f;
                    true
                }),
            ));
            ui.close_menu();
        }
    });
    if let Some((label, f)) = act {
        let before = st.session.clone();
        if f(&mut st.session) {
            st.session_version += 1;
            st.commit_session(label, before);
        }
    }
}

/// A MIDI track's instrument: the built-in synth, a SoundFont (and its
/// preset) or a VST3 instrument. The name opens its settings (the
/// synth's window, the SoundFont's presets, the plug-in's own window);
/// the arrow next to it picks another.
pub fn instrument_row(ui: &mut egui::Ui, st: &mut State, ti: usize, th: &Theme) {
    // The name narrows with the header (the ♪ and ▾ beside it keep theirs).
    let w = (ui.available_width() - 44.0).clamp(30.0, 260.0);
    instrument_control(ui, st, ti, th, w, true);
}

/// The instrument control: its name (`name_w` wide; a click opens its
/// settings: the synth's window, AF2 Drums' window, a SoundFont's
/// presets, a plug-in's own window) and ▾ for the instrument menu, after
/// a ♪ when `glyph`.
pub fn instrument_control(
    ui: &mut egui::Ui,
    st: &mut State,
    ti: usize,
    th: &Theme,
    name_w: f32,
    glyph: bool,
) {
    use crate::instrument_picker::{Choice, Current};
    let sf = st.session.tracks[ti].soundfont.clone();
    let plug = crate::instruments::slot_of(st, ti).cloned();
    let kit = st.session.tracks[ti].drum_kit();
    let model = st.session.tracks[ti].instrument.ext.model;
    let track_id = st.session.tracks[ti].id;
    let stopped = plug
        .as_ref()
        .and_then(|_| crate::instruments::stopped(st, ti));
    let (shown, hover) = match (&plug, &sf) {
        (Some(p), _) => {
            let n = crate::instruments::name(p);
            let hover = match &stopped {
                Some(why) => format!("{n}. Click to start it again with its settings. ({why})"),
                None => format!("{n}: click to open its window"),
            };
            (n, hover)
        }
        (None, Some(f)) => {
            let n = if f.preset_name.is_empty() {
                f.path
                    .file_stem()
                    .map_or("SoundFont".into(), |s| s.to_string_lossy().to_string())
            } else {
                f.preset_name.clone()
            };
            (n, "SoundFont: click for its presets".to_string())
        }
        (None, None) => match kit {
            Some(k) => (
                crate::instruments::drums_label(k, &st.session.tracks[ti].instrument.kit_mix),
                format!(
                    "AF2 Drums, {}: {}. Click to open its window (kit, pieces, levels and tuning)",
                    k.name(),
                    k.blurb()
                ),
            ),
            None => (
                if model == af2_core::synth_model::SynthModel::Default {
                    "Built-in Synth".to_string()
                } else {
                    format!("Synth: {}", model.name())
                },
                "Built-in Synth: click for its settings".to_string(),
            ),
        },
    };
    let builtin = plug.is_none() && sf.is_none();
    let cur = Current {
        model: (builtin && kit.is_none()).then_some(model),
        kit: kit.filter(|_| builtin),
        soundfont: sf.is_some() && plug.is_none(),
        plugin: plug.as_ref().map(|p| p.effect.clone()),
        stopped: stopped.is_some(),
        drum_roll: plug.as_ref().map(|p| p.plugin_data().plays_drums()),
    };
    let mut font = false;
    let mut preset: Option<af2_engine::soundfont::Preset> = None;
    let mut settings = false;
    let mut choice: Option<Choice> = None;
    // Its own popup wherever it is drawn (track header, Effects rack).
    let popup = egui::Id::new(("instrument-presets", ti)).with(ui.id());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if glyph {
            ui.label(RichText::new("♪").color(c(th.text_dim)))
                .on_hover_text(tr("Instrument"));
        }
        let mut text = RichText::new(&shown).size(11.0);
        if stopped.is_some() {
            text = text.color(egui::Color32::from_rgb(230, 90, 80));
        }
        let name = ui
            .add_sized(
                [name_w, 18.0],
                egui::Button::new(text).wrap_mode(egui::TextWrapMode::Truncate),
            )
            .on_hover_text(hover);
        if name.clicked() {
            settings = true;
        }
        // A SoundFont's presets drop down under its name.
        if let Some(f) = &sf {
            egui::popup::popup_below_widget(
                ui,
                popup,
                &name,
                egui::PopupCloseBehavior::CloseOnClickOutside,
                |ui| {
                    ui.set_min_width(220.0);
                    match af2_engine::soundfont::load(&f.path) {
                        Ok(loaded) => {
                            egui::ScrollArea::vertical()
                                .max_height(300.0)
                                .show(ui, |ui| {
                                    for p in af2_engine::soundfont::presets(&loaded) {
                                        let on = p.bank == f.bank && p.program == f.program;
                                        let label =
                                            format!("{:03}:{:03} {}", p.bank, p.program, p.name);
                                        if ui.selectable_label(on, label).clicked() {
                                            preset = Some(p);
                                            ui.memory_mut(|m| m.close_popup());
                                        }
                                    }
                                });
                        }
                        Err(e) => {
                            ui.label(e);
                        }
                    }
                    ui.separator();
                    if ui.button(tr("Another SoundFont...")).clicked() {
                        font = true;
                        ui.memory_mut(|m| m.close_popup());
                    }
                },
            );
        }
        // The instrument menu: built-ins by kind, plug-ins by category.
        choice = crate::instrument_picker::button(ui, ("instrument-pick", ti), th, &cur);
    });
    if settings {
        match (&plug, &sf) {
            (Some(_), _) => crate::instruments::open_editor(st, ti),
            (None, Some(f)) => {
                if af2_engine::soundfont::load(&f.path).is_ok() {
                    ui.memory_mut(|m| m.toggle_popup(popup));
                } else {
                    font = true;
                }
            }
            (None, None) if kit.is_some() => crate::drums_ui::toggle(track_id),
            (None, None) => st.synth_editor = Some(track_id),
        }
    }
    match choice {
        Some(Choice::Synth(m)) => crate::instruments::choose_synth(st, ti, m),
        Some(Choice::Kit(k)) => crate::instruments::choose_kit(st, ti, Some(k)),
        Some(Choice::SoundFont) => font = true,
        Some(Choice::Plugin(id)) => crate::instruments::choose(st, ti, &id),
        Some(Choice::Manager) => crate::plugins::open_manager(),
        Some(Choice::ShowWindow) => crate::instruments::open_editor(st, ti),
        Some(Choice::Restart) => crate::instruments::restart(st, ti),
        Some(Choice::FlipDrumRoll) => crate::instruments::flip_drum_roll(st, ti),
        None => {}
    }
    if font {
        if let Some(p) = crate::inspector::pick_soundfont() {
            crate::inspector::set_soundfont(st, ti, p);
        }
    }
    if let (Some(p), Some(_)) = (preset, sf) {
        let before = st.session.clone();
        if let Some(f) = st.session.tracks[ti].soundfont.as_mut() {
            f.bank = p.bank;
            f.program = p.program;
            f.preset_name = p.name.clone();
        }
        st.commit_session("Instrument preset", before);
    }
}

fn input_row(ui: &mut egui::Ui, st: &mut State, id: TrackId, th: &Theme) {
    ui.horizontal(|ui| {
        // The row's name gives way first in a narrow header.
        let name_w = name_column_w(ui);
        if ui.available_width() >= 126.0 + name_w {
            row_name(ui, row_names()[2], name_w, th);
        }
        let midi = st
            .session
            .tracks
            .iter()
            .any(|t| t.id == id && t.kind == TrackKind::Midi);
        if midi {
            // Pre-render at the row's right, the input picker in the rest.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                prerender_button(ui, st, id, th);
                ui.add_space(2.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    midi_input_pick(ui, st, id);
                });
            });
        } else if let Some(ti) = st.session.track_index(id) {
            // Polarity at the row's right and pre-render beside it, laid
            // out first; the input takes the rest, cut
            // short to fit rather than running under them.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                {
                    let on = st.session.tracks[ti].polarity;
                    if letter(ui, on, "Ø", th.accent, mark("Invert polarity"), th) {
                        let before = st.session.clone();
                        st.session.tracks[ti].polarity = !on;
                        st.commit_session("Polarity", before);
                    }
                    prerender_button(ui, st, id, th);
                }
                ui.add_space(2.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    crate::record_input::track_input(ui, st, id);
                });
            });
        }
    });
}

/// The pre-render button of track `id`, switching pre-rendering.
fn prerender_button(ui: &mut egui::Ui, st: &mut State, id: TrackId, th: &Theme) {
    let Some(ti) = st.session.track_index(id) else {
        return;
    };
    let (pre, done) = (st.prerender_status(id), st.prerender_progress(id));
    if prerender_key(ui, pre, done, th) {
        let before = st.session.clone();
        let t = &mut st.session.tracks[ti];
        t.prerender = !t.prerender;
        st.commit_session("Pre-render", before);
    }
}

/// A MIDI track's input: every MIDI input, none, or one by name.
fn midi_input_pick(ui: &mut egui::Ui, st: &mut State, id: TrackId) {
    let Some(ti) = st.session.track_index(id) else {
        return;
    };
    let cur = st.session.tracks[ti].midi_in.clone();
    let shown = match cur.as_deref() {
        None => "All MIDI inputs".to_string(),
        Some("none") => "No MIDI input".to_string(),
        Some(p) => p.to_string(),
    };
    let ports = st.midi.ports().to_vec();
    let mut pick: Option<Option<String>> = None;
    egui::ComboBox::from_id_salt(("midi-in", id))
        .selected_text(RichText::new(shown).size(11.0))
        .width((ui.available_width() - 6.0).clamp(24.0, 420.0))
        .truncate()
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(cur.is_none(), tr("All MIDI inputs"))
                .clicked()
            {
                pick = Some(None);
            }
            if ui
                .selectable_label(cur.as_deref() == Some("none"), "No MIDI input")
                .clicked()
            {
                pick = Some(Some("none".into()));
            }
            for p in &ports {
                if ui
                    .selectable_label(cur.as_deref() == Some(p.as_str()), p)
                    .clicked()
                {
                    pick = Some(Some(p.clone()));
                }
            }
        });
    if let Some(p) = pick.filter(|p| *p != cur) {
        let before = st.session.clone();
        st.session.tracks[ti].midi_in = p;
        st.commit_live("MIDI input", before);
    }
}

/// Master or a bus that does not feed back. True when changed.
fn output_row(ui: &mut egui::Ui, st: &mut State, ti: usize, th: &Theme) -> bool {
    let me = st.session.tracks[ti].id;
    let cur = st.session.tracks[ti].output;
    let buses: Vec<(TrackId, String, bool)> = st
        .session
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Bus && t.id != me)
        .map(|t| (t.id, crate::surround::bus_label(&st.session, t), st.session.can_route(me, t.id)))
        .collect();
    let shown = cur
        .and_then(|o| buses.iter().find(|b| b.0 == o))
        .map_or("Master".to_string(), |b| b.1.clone());
    let mut pick = None;
    ui.horizontal(|ui| {
        let name_w = name_column_w(ui);
        row_name(ui, row_names()[3], name_w, th);
        egui::ComboBox::from_id_salt(("track-out", me))
            .selected_text(RichText::new(shown).size(11.0))
            .width(ui.available_width().clamp(24.0, 420.0))
            .truncate()
            .show_ui(ui, |ui| {
                if ui.selectable_label(cur.is_none(), tr("Master")).clicked() {
                    pick = Some(None);
                }
                for (id, name, ok) in &buses {
                    let r = ui
                        .add_enabled(*ok, egui::SelectableLabel::new(cur == Some(*id), name))
                        .on_disabled_hover_text(tr("It would feed back into this track"));
                    if r.clicked() {
                        pick = Some(Some(*id));
                    }
                }
            });
    });
    if let Some(p) = pick {
        st.session.tracks[ti].output = p;
        return p != cur;
    }
    false
}

/// Sends to buses, up to `room` rows, then "Add Send". True when changed.
fn sends_rows(ui: &mut egui::Ui, st: &mut State, ti: usize, th: &Theme, room: usize) -> bool {
    let me = st.session.tracks[ti].id;
    let mut changed = false;
    let mut live = false;
    let before = crate::state::Before::take(ui, st);
    let mut remove = None;
    let names: Vec<(TrackId, String)> = st
        .session
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Bus)
        .map(|t| (t.id, crate::surround::bus_label(&st.session, t)))
        .collect();
    let n = st.session.tracks[ti].sends.len();
    for (k, s) in st.session.tracks[ti].sends.iter_mut().enumerate() {
        if k >= room {
            ui.label(
                RichText::new(format!("+{} more sends", n - room))
                    .size(10.0)
                    .color(c(th.text_dim)),
            );
            break;
        }
        let name = names
            .iter()
            .find(|b| b.0 == s.bus)
            .map_or("(gone)".to_string(), |b| b.1.clone());
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Send")).size(9.5).color(c(th.text_dim)));
            ui.add_sized(
                vec2(34.0, 18.0),
                egui::Label::new(RichText::new(&name).size(10.5)).truncate(),
            )
            .on_hover_text(&name);
            if letter(
                ui,
                s.enabled,
                "On",
                th.accent,
                mark("Send on or off (off still counts for routing)"),
                th,
            ) {
                s.enabled = !s.enabled;
                live = true;
            }
            live |= dial(
                ui,
                &mut s.level_db,
                -60.0..=12.0,
                0.0,
                |v| format!("{v:+.0}"),
                th,
            )
            .on_hover_text(tr("Send level (dB). Double-click for 0 dB."))
            .changed();
            let mut pan = s.pan * 100.0;
            if dial(
                ui,
                &mut pan,
                -100.0..=100.0,
                0.0,
                |v| {
                    if v.abs() < 0.5 {
                        "C".into()
                    } else if v < 0.0 {
                        format!("L{:.0}", -v)
                    } else {
                        format!("R{v:.0}")
                    }
                },
                th,
            )
            .on_hover_text(tr("Send pan (its own; the track's pan does not move it)"))
            .changed()
            {
                s.pan = pan / 100.0;
                live = true;
            }
            let pre = egui::Button::new(RichText::new(tr("P")).size(10.0).color(if s.pre_fader {
                c(th.background)
            } else {
                c(th.text_dim)
            }))
            .fill(if s.pre_fader {
                c(th.accent)
            } else {
                c(th.panel_raised)
            })
            .min_size(vec2(16.0, 16.0));
            if ui
                .add(pre)
                .on_hover_text(tr("Pre-fader: before the volume"))
                .clicked()
            {
                s.pre_fader = !s.pre_fader;
                changed = true;
            }
            if ui
                .small_button("✕")
                .on_hover_text(tr("Remove send"))
                .clicked()
            {
                remove = Some(k);
            }
        });
    }
    if let Some(k) = remove {
        st.session.tracks[ti].sends.remove(k);
        changed = true;
    }
    if live && !changed {
        let down = ui.input(|i| i.pointer.any_down());
        if !st.gesture {
            st.commit_live("Send", before.get(st));
            st.gesture = down;
        }
        st.live_track(ti);
    }
    let free: Vec<(TrackId, String)> = names
        .iter()
        .filter(|(id, _)| {
            *id != me
                && st.session.can_route(me, *id)
                && !st.session.tracks[ti].sends.iter().any(|s| s.bus == *id)
        })
        .cloned()
        .collect();
    if n < room + 1 {
        ui.horizontal(|ui| {
            ui.menu_button(
                RichText::new(tr("+ Send")).size(10.5).color(c(th.text_dim)),
                |ui| {
                    if free.is_empty() {
                        ui.label(tr("Add a bus track first (right-click the tracks)."));
                    }
                    for (id, name) in &free {
                        if ui.button(name).clicked() {
                            st.session.tracks[ti].sends.push(Send {
                                bus: *id,
                                level_db: 0.0,
                                pre_fader: false,
                                pan: 0.0,
                                enabled: true,
                                ext_id: None,
                            });
                            changed = true;
                            ui.close_menu();
                        }
                    }
                },
            );
        });
    }
    changed
}

/// Sidechain keys: this track's effects that listen to another, and the
/// effects elsewhere this track keys.
fn key_rows(ui: &mut egui::Ui, st: &mut State, ti: usize, th: &Theme) -> bool {
    let me = st.session.tracks[ti].id;
    let mut changed = false;
    let name_of = |st: &State, id: TrackId| {
        st.session
            .tracks
            .iter()
            .find(|t| t.id == id)
            .map_or("(gone)".into(), |t| t.name.clone())
    };
    // Listener side.
    let slots: Vec<(usize, String, Option<TrackId>)> = st.session.tracks[ti]
        .chain
        .iter()
        .enumerate()
        .filter(|(_, s)| crate::fx::takes_key(&s.effect))
        .map(|(i, s)| (i, crate::fx::name(&s.effect), s.sidechain))
        .collect();
    for (i, name, cur) in slots {
        let shown = cur.map_or("own input".into(), |id| name_of(st, id));
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Key")).size(9.5).color(c(th.text_dim)))
                .on_hover_text(tr("Sidechain key"));
            egui::ComboBox::from_id_salt(("key-in", me, i))
                .selected_text(RichText::new(format!("{name}: {shown}")).size(10.5))
                .width((ui.available_width() - 6.0).clamp(24.0, 420.0))
                .truncate()
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(cur.is_none(), tr("Own input"))
                        .clicked()
                    {
                        pick = Some(None);
                    }
                    let ids: Vec<TrackId> = st
                        .session
                        .tracks
                        .iter()
                        .map(|t| t.id)
                        .filter(|id| *id != me)
                        .collect();
                    for id in ids {
                        let ok = st.session.can_route(id, me);
                        if ui
                            .add_enabled(
                                ok,
                                egui::SelectableLabel::new(cur == Some(id), name_of(st, id)),
                            )
                            .clicked()
                        {
                            pick = Some(Some(id));
                        }
                    }
                });
        });
        if let Some(p) = pick {
            st.session.tracks[ti].chain[i].sidechain = p;
            changed = true;
        }
    }
    // Source side: what this track keys, and keying something new.
    let mut keyed: Vec<(usize, usize, String)> = Vec::new();
    let mut can_key: Vec<(usize, usize, String)> = Vec::new();
    for (oi, t) in st.session.tracks.iter().enumerate() {
        if t.id == me {
            continue;
        }
        for (si, s) in t.chain.iter().enumerate() {
            if !crate::fx::takes_key(&s.effect) {
                continue;
            }
            let label = format!("{} › {}", t.name, crate::fx::name(&s.effect));
            if s.sidechain == Some(me) {
                keyed.push((oi, si, label));
            } else if st.session.can_route(me, t.id) {
                can_key.push((oi, si, label));
            }
        }
    }
    let mut unkey = None;
    for (oi, si, label) in &keyed {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Sidechain: {label}"))
                    .size(10.5)
                    .color(c(th.accent_alt)),
            );
            if ui.small_button("✕").clicked() {
                unkey = Some((*oi, *si));
            }
        });
    }
    if let Some((oi, si)) = unkey {
        st.session.tracks[oi].chain[si].sidechain = None;
        changed = true;
    }
    if !can_key.is_empty() {
        ui.menu_button(
            RichText::new(tr("Sidechain to…"))
                .size(10.5)
                .color(c(th.text_dim)),
            |ui| {
                for (oi, si, label) in &can_key {
                    if ui.button(label).clicked() {
                        st.session.tracks[*oi].chain[*si].sidechain = Some(me);
                        changed = true;
                        ui.close_menu();
                    }
                }
            },
        );
    }
    changed
}

/// The FX view of a track header: the track's effects as its Track
/// Effects rack lists them (same row numbers and names). Click the power
/// to bypass, double-click a name to open it, drag a name onto another
/// track's header or into the Effects rack to copy the effect there
/// (Alt-drag within this list: a copy here).
fn rack_rows(ui: &mut egui::Ui, st: &mut State, target: u16, h: f32, th: &Theme) {
    // Tracks key their ids by track id (stable while rows move), the
    // master by its target number.
    let me = if target == af2_engine::MASTER {
        u64::MAX
    } else {
        st.session.tracks[target as usize].id as u64
    };
    let before = crate::state::Before::take(ui, st);
    let area = ui.available_rect_before_wrap();
    let list = st.chain_mut(target).map(|c| c.clone()).unwrap_or_default();
    let filled: Vec<(usize, usize)> = crate::rack::rows(&list)
        .iter()
        .enumerate()
        .filter_map(|(r, i)| i.map(|i| (r, i)))
        .collect();
    let n = filled.len();
    // Rows as in the Effects rack: number, power, name and an open arrow,
    // shaded every other row, in one frame.
    let row_h = 18.0;
    // Only whole rows: a header too short for one shows none.
    let fit = ((ui.available_height().min(h) - 2.0) / row_h).floor().max(0.0) as usize;
    if fit == 0 {
        return;
    }
    // The last row says how many more there are when they do not all fit.
    let room = if n > fit { fit - 1 } else { fit };
    let mut toggle = None;
    let mut open = None;
    let mut removed = None;
    let mut add = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    let w = ui.available_width();
    let shown = n.min(room);
    let more = n > room;
    let add_row = !more && n < af2_core::session::CHAIN_SLOTS && n < fit;
    let rows_n = shown + (more || add_row) as usize;
    let frame = Rect::from_min_size(area.min, vec2(w, row_h * rows_n as f32));
    let line = |a: u8| Stroke::new(1.0_f32, ca(th.border, a));
    let cells = |rect: Rect| {
        let num = Rect::from_min_size(rect.min, vec2(18.0, row_h));
        let pow = Rect::from_min_size(pos2(num.right(), rect.top()), vec2(20.0, row_h));
        let arrow = Rect::from_min_max(pos2(rect.right() - 18.0, rect.top()), rect.max);
        (num, pow, arrow)
    };
    let shade = |p: &egui::Painter, rect: Rect, k: usize| {
        p.rect_filled(
            rect,
            Rounding::ZERO,
            if k % 2 == 1 {
                ca(th.panel_raised, 110)
            } else {
                ca(th.panel_raised, 55)
            },
        );
        p.line_segment([rect.left_bottom(), rect.right_bottom()], line(90));
        let (num, pow, arrow) = cells(rect);
        for x in [num.right(), pow.right(), arrow.left()] {
            p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], line(120));
        }
    };
    for (k, &(row, i)) in filled.iter().take(shown).enumerate() {
        let s = &list[i];
        let (rect, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
        let p = ui.painter_at(rect);
        shade(&p, rect, k);
        let (num, pow, arrow) = cells(rect);
        p.text(
            num.center(),
            Align2::CENTER_CENTER,
            format!("{}", row + 1),
            FontId::proportional(10.5),
            c(th.text_dim),
        );
        let resp = ui.interact(pow, ui.id().with(("header-fx-pow", me, i)), Sense::click());
        crate::rack::power_icon(&p, pow.shrink(2.0), !s.bypass, resp.hovered(), th);
        if resp.on_hover_text(tr("On or bypassed")).clicked() {
            toggle = Some(i);
        }
        let name_r = Rect::from_min_max(
            pos2(pow.right() + 5.0, rect.top()),
            pos2(arrow.left() - 3.0, rect.bottom()),
        );
        let r = ui.interact(name_r, ui.id().with(("header-fx-name", me, i)), Sense::click_and_drag());
        let name = crate::rack::slot_name(s);
        let font = FontId::proportional(11.5);
        let short = elide(ui, &name, &font, name_r.width());
        p.text(
            name_r.left_center(),
            Align2::LEFT_CENTER,
            short,
            font,
            if s.bypass { c(th.text_dim) } else { c(th.text) },
        );
        let a = ui.interact(arrow, ui.id().with(("header-fx-open", me, i)), Sense::click());
        p.text(
            arrow.center(),
            Align2::CENTER_CENTER,
            "▶",
            FontId::proportional(9.0),
            if a.hovered() { c(th.accent) } else { c(th.text) },
        );
        if a.on_hover_text(tr("Open")).clicked() {
            open = Some(i);
        }
        if r.drag_started() {
            egui::DragAndDrop::set_payload(ui.ctx(), crate::rack::FxDrag { target, slot: i });
        }
        if r.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(q) = ui.input(|inp| inp.pointer.interact_pos()) {
                let layer = egui::LayerId::new(egui::Order::Tooltip, ui.id().with("header-fx-carry"));
                let pp = ui.ctx().layer_painter(layer);
                let g = Rect::from_min_size(q + vec2(8.0, -10.0), vec2(140.0, 20.0));
                pp.rect_filled(g, 3.0, ca(th.panel, 230));
                pp.rect_stroke(g, 3.0, Stroke::new(1.0_f32, c(th.accent)));
                pp.text(
                    g.left_center() + vec2(6.0, 0.0),
                    Align2::LEFT_CENTER,
                    name.clone(),
                    FontId::proportional(11.5),
                    c(th.text),
                );
            }
        }
        // The Effects rack's own right-click menu: power, presets, ARA,
        // Fast Capture, remove and the rest.
        r.context_menu(|ui| {
            crate::rack::slot_actions(ui, st, target, i, &mut toggle, &mut open, &mut removed);
        });
        if r.double_clicked() {
            open = Some(i);
        }
        r.on_hover_text(tr(
            "Double-click to open it. Drag onto another track's header to copy it there.",
        ));
    }
    if more || add_row {
        // The last row: how many more there are, or an empty slot that adds
        // an effect, as in the rack.
        let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click());
        let p = ui.painter_at(rect);
        shade(&p, rect, shown);
        let (num, pow, arrow) = cells(rect);
        if more {
            p.text(
                pow.right_center() + vec2(5.0, 0.0),
                Align2::LEFT_CENTER,
                format!("+{} more", n - room),
                FontId::proportional(10.5),
                c(th.text_dim),
            );
        } else {
            p.text(
                num.center(),
                Align2::CENTER_CENTER,
                format!("{}", filled.last().map_or(0, |f| f.0 + 1) + 1),
                FontId::proportional(10.5),
                c(th.text_dim),
            );
            let dim = Theme {
                accent: th.text_dim,
                ..th.clone()
            };
            crate::rack::power_icon(&p, pow.shrink(3.0), false, false, &dim);
            p.text(
                pow.right_center() + vec2(5.0, 0.0),
                Align2::LEFT_CENTER,
                tr("+ Add effect"),
                FontId::proportional(10.5),
                if resp.hovered() { c(th.accent) } else { c(th.text_dim) },
            );
            p.text(
                arrow.center(),
                Align2::CENTER_CENTER,
                "▶",
                FontId::proportional(9.0),
                c(th.text_dim),
            );
            let pop = ui.id().with(("header-fx-add", me));
            if resp.clicked() {
                ui.memory_mut(|m| m.toggle_popup(pop));
            }
            egui::popup_below_widget(
                ui,
                pop,
                &resp,
                egui::PopupCloseBehavior::CloseOnClickOutside,
                |ui| {
                    ui.set_min_width(180.0);
                    if let Some(id) = crate::rack::effect_picker(ui) {
                        add = Some(id);
                        ui.memory_mut(|m| m.close_popup());
                    }
                },
            );
        }
    }
    if rows_n > 0 {
        ui.painter().rect_stroke(frame, Rounding::ZERO, line(200));
    }
    // An effect dragged from another rack (another track's header, the
    // Effects panel) lands here as a copy; from this one with Alt, too.
    let drop = ui.interact(area, ui.id().with(("header-fx-drop", me)), Sense::hover());
    let takes = |p: &crate::rack::FxDrag| p.target != target || crate::rack::cloning(ui);
    if let Some(p) = drop.dnd_hover_payload::<crate::rack::FxDrag>() {
        if takes(&p) {
            ui.painter().rect_stroke(area.shrink(1.0), 2.0, Stroke::new(1.5_f32, c(th.accent)));
        }
    }
    let mut copied = None;
    if let Some(p) = drop.dnd_release_payload::<crate::rack::FxDrag>() {
        if takes(&p) {
            copied = Some(*p);
        }
    }
    if let Some(i) = toggle {
        let s = &mut crate::rack::chain_of(st, target).expect("rack target")[i];
        s.bypass = !s.bypass;
        st.live_slot(target, i);
        st.commit_live("Bypass", before.get(st));
    }
    if let Some(i) = removed {
        let b = st.session.clone();
        let gone = crate::rack::chain_of(st, target).is_some_and(|c| {
            if i < c.len() {
                c.remove(i);
                true
            } else {
                false
            }
        });
        if gone {
            crate::rack::remap_windows(st, target, i, None);
            st.commit_session("Remove effect", b);
        }
    }
    if let Some(i) = open {
        crate::rack::open_window(st, target, i);
    }
    if let Some(id) = add {
        crate::rack::chain_of(st, target).expect("rack target").push(crate::rack::new_slot(&id));
        let at = crate::rack::chain_of(st, target).expect("rack target").len() - 1;
        crate::rack::open_window(st, target, at);
        st.commit_session("Add effect", before.get(st));
    }
    if let Some(p) = copied {
        // A plug-in's settings as they are now, not as last saved.
        if let Some(slot) = crate::rack::slot_copy(st, p) {
            if crate::rack::chain_of(st, target).expect("rack target").len() >= af2_core::session::CHAIN_SLOTS {
                st.toast(tr("That track's rack is full"));
            } else {
                let b = st.session.clone();
                crate::rack::chain_of(st, target).expect("rack target").push(slot);
                st.commit_session("Copy effect", b);
            }
        }
    }
}

// ------------------------------------------------------------ master row

/// The Master row closing the track list.
pub fn master_header(ui: &mut egui::Ui, st: &mut State, rect: Rect) {
    let th = st.theme.clone();
    let before = crate::state::Before::take(ui, st);
    let mut changed = false;
    let mut solo_all = false;
    let [vol_name, pan_name, _, out_name] = row_names();
    let name_col = name_column_w(ui);
    // Laid out as a bus's header is, so its rows line up with the tracks'.
    let fit = HeaderFit::new(
        rect,
        HeaderHas {
            kind: TrackKind::Bus,
            view: HeaderView::Mix,
            pan: true,
            layers: false,
            bus_keys_w: 0.0,
            names_w: [name_col, row_name_w(ui, pan_name)],
        },
    );
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Master")).strong().color(c(th.text)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if letter(
                    ui,
                    st.any_soloed(),
                    "S",
                    th.solo_key(),
                    mark("Lit while any track is soloed. Click to unsolo them all (or, with none soloed, solo every track)"),
                    &th,
                ) {
                    solo_all = true;
                }
                let n = st.session.master_chain.len();
                if ui
                    .add(
                        egui::Button::new(RichText::new(format!("fx {n}")).size(10.5))
                            .min_size(vec2(30.0, 17.0)),
                    )
                    .on_hover_text(tr("The master effects rack"))
                    .clicked()
                {
                    st.pick_master();
                    st.rack_tab = crate::rack::RackTab::Master;
                    st.want_effects = true;
                }
                // The Master's automation lanes, over its row.
                let on = st.shown_master_lane().is_some();
                let r = ui
                    .add(
                        egui::Button::new(RichText::new(tr("Lanes")).size(10.5))
                            .selected(on)
                            .min_size(vec2(36.0, 17.0)),
                    )
                    .on_hover_text(tr("Show or hide the Master's automation lanes (right-click to add one). Drag the row's top edge to make it taller."));
                if r.clicked() {
                    st.toggle_master_lanes();
                }
                r.context_menu(|ui| {
                    for (label, target) in [
                        (tr("Volume"), af2_core::automation::LaneTarget::Volume),
                        (tr("Pan"), af2_core::automation::LaneTarget::Pan),
                    ] {
                        if ui.button(label).clicked() {
                            st.add_master_lane(target);
                            ui.close_menu();
                        }
                    }
                });
            });
        });
        // The FX view shows the master's rack as the tracks show theirs.
        if st.prefs.header_view == HeaderView::Effects {
            let h = ui.available_height();
            rack_rows(ui, st, af2_engine::MASTER, h, &th);
            return;
        }
        ui.horizontal(|ui| {
            if fit.row_names {
                row_name(ui, vol_name, name_col, &th);
            }
            changed |= dial_sized(
                ui,
                &mut st.session.master_db,
                -60.0..=12.0,
                0.0,
                level_text,
                &th,
                fit.knob,
                fit.values,
            )
            .on_hover_text(level_text(st.session.master_db) + " dB")
            .changed();
            ui.add_space(if fit.row_names { 6.0 } else { 2.0 });
            if fit.row_names {
                row_name(ui, pan_name, row_name_w(ui, pan_name), &th);
            }
            let mut pan = st.session.master_pan * 100.0;
            if dial_sized(
                ui,
                &mut pan,
                -100.0..=100.0,
                0.0,
                pan_text,
                &th,
                fit.knob,
                fit.values,
            )
            .on_hover_text(pan_text(pan))
            .changed()
            {
                st.session.master_pan = pan / 100.0;
                changed = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mono = st.session.master_mono;
                if letter(
                    ui,
                    mono,
                    "Mono",
                    th.accent,
                    mark("Mono: sum the master to mono"),
                    &th,
                ) {
                    st.session.master_mono = !mono;
                    changed = true;
                }
            });
        });
        ui.horizontal(|ui| {
            row_name(ui, out_name, name_col, &th);
            let out = st
                .engine
                .as_ref()
                .map_or("No output".to_string(), |e| e.device.clone());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let inv = st.session.master_invert;
                if letter(
                    ui,
                    inv,
                    "Ø",
                    th.accent,
                    mark("Invert the master's polarity"),
                    &th,
                ) {
                    st.session.master_invert = !inv;
                    changed = true;
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(out).size(10.5).color(c(th.text_dim)))
                            .truncate(),
                    );
                });
            });
        });
    });
    if solo_all {
        st.click_master_solo();
    }
    if changed {
        st.live_master();
        let down = ui.input(|i| i.pointer.any_down());
        if !st.gesture {
            st.commit_live("Master", before.get(st));
            st.gesture = down;
        }
    }
}

// ------------------------------------------------------------ metronome

/// The metronome row's header.
pub fn metronome_header(ui: &mut egui::Ui, st: &mut State, rect: Rect) {
    let th = st.theme.clone();
    let mut m = st.prefs.metronome;
    let mut changed = false;
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
        ui.horizontal(|ui| {
            let (gr, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
            glyph(ui.painter(), Glyph::Metronome, gr, c(th.accent));
            ui.label(RichText::new(tr("Metronome")).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.menu_button("…", |ui| metronome_menu(ui, st, &mut m, &mut changed));
                if letter(ui, m.muted, "M", th.mute_key(), mark("Mute the click"), &th) {
                    m.muted = !m.muted;
                    changed = true;
                }
            });
        });
        ui.horizontal(|ui| {
            changed |= dial(
                ui,
                &mut m.level_db,
                -40.0..=6.0,
                -6.0,
                |v| format!("{v:+.0} dB"),
                &th,
            )
            .on_hover_text(tr("Click level"))
            .changed();
            egui::ComboBox::from_id_salt("metro-sound")
                .selected_text(RichText::new(sound_name(m.sound)).size(11.0))
                .width(70.0)
                .show_ui(ui, |ui| {
                    for s in [
                        ClickSound::Tick,
                        ClickSound::Wood,
                        ClickSound::Beep,
                        ClickSound::Shaker,
                    ] {
                        changed |= ui
                            .selectable_value(&mut m.sound, s, sound_name(s))
                            .changed();
                    }
                });
            // The tempo and time signature under the playhead.
            let seg = st.session.tempo.seg_at_secs(st.position().max(0.0));
            let (mut bpm, glide) = crate::tempo::playhead_bpm(st);
            let r = ui.add_enabled(
                !glide,
                egui::DragValue::new(&mut bpm)
                    .range(af2_core::midi::BPM_MIN..=af2_core::midi::BPM_MAX)
                    .speed(0.5)
                    .suffix(" BPM")
                    .max_decimals(1),
            );
            let r = if glide {
                r.on_disabled_hover_text(crate::tempo::glide_text(st))
            } else {
                r
            };
            if r.drag_started() {
                st.gesture_before = Some(st.session.clone());
            }
            if r.changed() {
                let before = st.session.clone();
                st.session
                    .tempo
                    .set_values(seg.change, bpm, seg.beats_per_bar, seg.beat_unit);
                st.session_version += 1;
                st.live_metronome();
                if !r.dragged() && st.gesture_before.is_none() {
                    st.commit_session("Tempo", before);
                }
            }
            if r.drag_stopped() {
                if let Some(b) = st.gesture_before.take() {
                    if b != st.session {
                        st.commit_session("Tempo", b);
                    }
                }
            }
            if ui
                .add(egui::Button::new(RichText::new(seg.meter_text()).size(11.0)).frame(false))
                .on_hover_text(tr("Time signature (opens Tempo and Time Signature)"))
                .clicked()
            {
                st.tempo_ui.open = true;
            }
        });
    });
    if changed {
        st.prefs.metronome = m;
        st.prefs.save();
        st.live_metronome();
    }
}

fn sound_name(s: ClickSound) -> &'static str {
    match s {
        ClickSound::Tick => "Tick",
        ClickSound::Wood => "Wood",
        ClickSound::Beep => "Beep",
        ClickSound::Shaker => "Shaker",
    }
}

/// The metronome's … menu (also its right-click menu).
pub fn metronome_menu(
    ui: &mut egui::Ui,
    st: &mut State,
    m: &mut af2_core::midi::MetronomeSettings,
    changed: &mut bool,
) {
    ui.label(RichText::new(tr("Click")).small());
    *changed |= ui
        .radio_value(&mut m.recording_only, false, tr("Playback and recording"))
        .changed();
    *changed |= ui
        .radio_value(&mut m.recording_only, true, tr("Recording only"))
        .changed();
    ui.separator();
    ui.label(RichText::new(tr("Between beats")).small());
    for (s, n) in [
        (Subdivide::None, "Beats only"),
        (Subdivide::Halves, "Halves"),
        (Subdivide::Triplets, "Triplets"),
        (Subdivide::Quarters, "Quarters"),
    ] {
        *changed |= ui.radio_value(&mut m.subdivide, s, n).changed();
    }
    ui.separator();
    *changed |= ui
        .checkbox(
            &mut m.accent,
            tr("Higher click on the first beat of each bar"),
        )
        .changed();
    ui.separator();
    if ui.button(tr("Add Tempo Change at Nearest Bar")).clicked() {
        let before = st.session.clone();
        let t = &st.session.tempo;
        let bar = t.nearest_bar(t.beats(st.position().max(0.0)));
        st.session.tempo.add_change(bar);
        st.session_version += 1;
        st.commit_session("Add tempo change", before);
        st.tempo_ui.open = true;
        ui.close_menu();
    }
    if ui.button(tr("Turn Off Metronome")).clicked() {
        st.session.tempo.metronome = false;
        st.live_metronome();
        ui.close_menu();
    }
}

/// The metronome row's background: the panel tinted toward the text, so
/// the row stands apart from the ruler above it (drawn in the panel colour)
/// in every theme, light or dark.
pub fn metro_bg(th: &Theme) -> egui::Color32 {
    lerp(th.panel, th.text, 0.12)
}

/// The beat after `b` the metronome row draws a line at: the next beat,
/// or while beats would crowd under 4 pixels apart, the next bar line
/// (every second, fourth... bar when bars crowd too), so a view zoomed out
/// over a long session is lined all the way across.
fn next_metronome_line(tempo: &af2_core::midi::Tempo, b: f64, to_x: &dyn Fn(f64) -> f32) -> f64 {
    const MIN_PX: f32 = 4.0;
    let (bar, _, seg) = tempo.bar_at(b);
    let x = to_x(tempo.secs(b));
    let beat = b + seg.unit_beats().max(1e-3);
    if to_x(tempo.secs(beat)) - x >= MIN_PX {
        return beat;
    }
    let mut k: u32 = 1;
    while k < 1 << 20 && to_x(tempo.secs(tempo.bar_start(bar.saturating_add(k)))) - x < MIN_PX {
        k *= 2;
    }
    let next = tempo.bar_start(bar.saturating_add(k));
    if next > b {
        next
    } else {
        beat
    }
}

/// The metronome row's lane: bar and beat lines (bars brighter).
pub fn metronome_lane(
    p: &egui::Painter,
    st: &State,
    row: Rect,
    to_x: &dyn Fn(f64) -> f32,
    to_t: &dyn Fn(f32) -> f64,
) {
    let th = &st.theme;
    let muted = st.prefs.metronome.muted;
    p.rect_filled(row, Rounding::ZERO, metro_bg(th));
    let tempo = &st.session.tempo;
    let t0 = to_t(row.left()).max(0.0);
    let t1 = to_t(row.right());
    let mut b = tempo.bar_floor(tempo.beats(t0));
    let alpha = if muted { 70 } else { 200 };
    let mut guard = 0;
    loop {
        let t = tempo.secs(b);
        if t > t1 || guard > 4000 {
            break;
        }
        guard += 1;
        let x = to_x(t);
        let (_, into, _) = tempo.bar_at(b);
        let bar = into < 1e-6;
        let (top, col, w) = if bar {
            (row.top() + 6.0, ca(th.accent, alpha), 2.0_f32)
        } else {
            (
                row.top() + row.height() * 0.45,
                ca(th.text_dim, alpha / 2 + 30),
                1.0,
            )
        };
        if x >= row.left() && x <= row.right() {
            p.line_segment(
                [pos2(x, top), pos2(x, row.bottom() - 6.0)],
                Stroke::new(w, col),
            );
        }
        b = next_metronome_line(tempo, b, to_x);
    }
    p.line_segment(
        [row.left_bottom(), row.right_bottom()],
        Stroke::new(1.0_f32, c(th.border)),
    );
}

// ------------------------------------------------------------ track colour

/// Where track `id`'s colour menu is open (opened by a double-click on its
/// colour bar).
fn colour_key(id: TrackId) -> egui::Id {
    egui::Id::new(("af2-track-colour", id))
}

/// Opens track `id`'s colour menu at `at`.
pub fn open_colour_menu(ui: &egui::Ui, id: TrackId, at: egui::Pos2) {
    ui.data_mut(|d| d.insert_temp(colour_key(id), at));
}

/// Track `ti`'s colour menu, when open: the theme's track colours as
/// swatches and a custom colour. A pick is one undoable step; a click
/// outside (or Escape) closes it.
pub fn colour_menu(ui: &egui::Ui, st: &mut State, ti: usize) {
    let Some(t) = st.session.tracks.get(ti) else {
        return;
    };
    let id = t.id;
    let Some(at) = ui.data(|d| d.get_temp::<egui::Pos2>(colour_key(id))) else {
        return;
    };
    let now = t.color;
    let swatches = st.theme.track_colors.clone();
    let mut pick: Option<[u8; 3]> = None;
    let mut close = false;
    let area = egui::Area::new(colour_key(id).with("area"))
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(RichText::new(tr("Track Colour")).small().strong());
                let per_row = 6;
                for row in swatches.chunks(per_row) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for col in row {
                            let (r, resp) =
                                ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                            let p = ui.painter();
                            p.rect_filled(r, Rounding::same(2.0), c(*col));
                            let edge = if *col == now || resp.hovered() {
                                Stroke::new(2.0_f32, ui.visuals().strong_text_color())
                            } else {
                                Stroke::new(1.0_f32, ui.visuals().weak_text_color())
                            };
                            p.rect_stroke(r, Rounding::same(2.0), edge);
                            if resp.clicked() {
                                pick = Some(*col);
                                close = true;
                            }
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("Custom")).small());
                    let mut rgb = egui::Color32::from_rgb(now[0], now[1], now[2]);
                    if ui
                        .color_edit_button_srgba(&mut rgb)
                        .on_hover_text(tr("Any colour"))
                        .changed()
                    {
                        pick = Some([rgb.r(), rgb.g(), rgb.b()]);
                    }
                });
            });
        });
    // A press outside (not in the custom colour's own picker) closes it.
    let outside = ui.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !area.response.rect.contains(p))
    }) && !ui.memory(|m| m.any_popup_open());
    if outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    if let Some(col) = pick.filter(|c| *c != now) {
        let before = st.session.clone();
        st.session.tracks[ti].color = col;
        st.commit_session("Track colour", before);
    }
    if close {
        ui.data_mut(|d| d.remove::<egui::Pos2>(colour_key(id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_metronome_row_stands_apart_from_the_ruler_in_every_theme() {
        let lum = |c: egui::Color32| {
            0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32
        };
        for th in Theme::builtins() {
            let d = (lum(metro_bg(&th)) - lum(c(th.panel))).abs();
            assert!(d >= 12.0, "{}: only {d:.1} apart", th.name);
        }
    }

    /// The lines the metronome row draws over `secs` seconds in 1000 px.
    fn metronome_lines(st: &State, secs: f64) -> Vec<f32> {
        let ctx = egui::Context::default();
        let row = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 30.0));
        let mut xs = Vec::new();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let p = ui.painter().clone();
                let to_x = |t: f64| (t / secs * 1000.0) as f32;
                let to_t = |x: f32| f64::from(x) / 1000.0 * secs;
                metronome_lane(&p, st, row, &to_x, &to_t);
            });
        });
        for s in &out.shapes {
            if let egui::Shape::LineSegment { points, .. } = &s.shape {
                if points[0].x == points[1].x {
                    xs.push(points[0].x);
                }
            }
        }
        xs
    }

    #[test]
    fn the_metronome_row_lines_every_beat_and_thins_out_zoomed_out() {
        let mut st = State::new();
        st.session.tempo = af2_core::midi::Tempo::default();
        // 120 BPM in 4/4 over 4 s: 8 beats, the bars at 0 and 2 s (and 4 s).
        let xs = metronome_lines(&st, 4.0);
        assert_eq!(xs.len(), 9, "{xs:?}");
        assert!(xs.iter().any(|x| (x - 500.0).abs() < 0.5));
        // Four hours in view: lined all the way across, never crowded.
        let xs = metronome_lines(&st, 4.0 * 3600.0);
        assert!(xs.len() > 20, "{} lines", xs.len());
        assert!(
            xs.iter().cloned().fold(0.0, f32::max) > 950.0,
            "to the right edge: {:?}",
            xs.last()
        );
        for w in xs.windows(2) {
            assert!(w[1] - w[0] >= 3.9, "{} {}", w[0], w[1]);
        }
    }

    #[test]
    fn the_pre_render_tip_says_how_far_it_is() {
        use crate::prerender::Status;
        assert!(prerender_tip(Some(Status::Rendering), Some(0.42)).contains("42%"));
        assert!(prerender_tip(Some(Status::Ready), None).contains("Pre-rendered"));
        assert!(prerender_tip(None, None).starts_with("Pre-render:"));
    }

    #[test]
    fn a_dial_puts_its_default_at_twelve_o_clock() {
        // Track volume: -60 to +12 dB, 0 dB at the top.
        assert!((super::dial_pos(0.0, -60.0, 12.0, 0.0) - 0.5).abs() < 1e-6);
        assert_eq!(super::dial_pos(-60.0, -60.0, 12.0, 0.0), 0.0);
        assert_eq!(super::dial_pos(12.0, -60.0, 12.0, 0.0), 1.0);
        for v in [-60.0, -30.0, -6.0, 0.0, 3.0, 12.0] {
            let back = super::dial_value(super::dial_pos(v, -60.0, 12.0, 0.0), -60.0, 12.0, 0.0);
            assert!((back - v).abs() < 1e-4, "{v} -> {back}");
        }
    }
}
