// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Multitrack editor (tracks of clips on a timeline) and the Mixer.
//!
//! Move tool: drag clips in time and between tracks, drag a clip's ends
//! to trim it. Razor: click a clip to split it there. Time Selection:
//! drag to select a range. Drop files from the Files panel onto a track.
//!
//! Wheel (the full table is [`crate::zoom::wheel_action`]): over the
//! ruler and the overview strip it zooms in time at the pointer; over the
//! lanes it scrolls the tracks and Ctrl+wheel zooms in time at the pointer
//! as the ruler does; over the track headers it makes every track taller or
//! shorter evenly; Shift+wheel scrolls in time; Alt+wheel resizes the
//! track under the pointer; Alt+Shift+wheel zooms the waveforms'
//! amplitude (display only), or over the headers scales every track.
//! Height changes by wheel become one undo step once the wheel rests.
//! The bar on the right of the lanes scrolls the tracks; dragging its
//! ends or the wheel over it zooms the track heights (every track the
//! same height); double-click it to fit every track in view. The overview
//! strip above the ruler is in [`crate::overview`]. Drag a track header's
//! bottom edge up or down to resize that track (double-click: the usual
//! height).

use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Rounding, Sense, Stroke};

use crate::i18n::tr;
use crate::state::{State, Tool, View};
use crate::theme::{c, ca, lerp};
use crate::ui::Caches;
use crate::waveform::{draw_channel_gained, playhead, time_to_x, x_to_time};
use af2_core::{ClipId, Session};

/// How far the tracks scroll per point the wheel moves.
const TRACK_SCROLL: f32 = 1.6;
/// Narrowest and widest the track headers go.
const HEADER_MIN: f32 = 170.0;
const HEADER_MAX: f32 = 560.0;
/// Width of the vertical zoom bar on the right of the lanes.
const VBAR_W: f32 = 12.0;
/// Track height limits for the wheel and the zoom bar.
const MIN_TRACK_H: f32 = crate::zoom::TRACK_MIN_H;
const MAX_TRACK_H: f32 = crate::zoom::TRACK_MAX_H;
/// A new track's height (double-click a header's bottom edge for it).
const TRACK_DEFAULT_H: f32 = 84.0;
/// Room under the last track (the Add Track row and the Master row).
pub(crate) const TAIL_H: f32 = 40.0;

/// What a drag on the vertical zoom bar holds.
#[derive(Debug, Clone, Copy)]
pub enum VGrab {
    /// The thumb, grabbed this far below its top.
    Body(f32),
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy)]
pub enum DragKind {
    Move {
        clip: ClipId,
        grab: f64,
    },
    TrimLeft {
        clip: ClipId,
    },
    TrimRight {
        clip: ClipId,
    },
    Select {
        anchor: f64,
    },
    /// The selected clips together (audio and MIDI), or copies of them
    /// (Alt); `grab` is how far into the grabbed clip it was taken, in
    /// seconds. The rest is in [`Drag::group`].
    MoveGroup {
        grab: f64,
    },
    /// A fade handle: sideways sets the length, up and down the curve.
    Fade {
        clip: ClipId,
        fade_in: bool,
        y0: f32,
        skew0: f32,
        /// The other half of a linked crossfade, bent the opposite way.
        partner: Option<ClipId>,
    },
    /// The clip-gain handle: up or right is louder.
    Gain {
        clip: ClipId,
        p0: egui::Pos2,
        db0: f32,
    },
    /// A stretch handle on a clip corner.
    Stretch {
        clip: ClipId,
        left: bool,
    },
    /// A stretch handle on a MIDI clip corner.
    StretchMidi {
        clip: ClipId,
        left: bool,
    },
    /// A MIDI clip's edge: the clip gets longer or shorter, its notes stay
    /// where they sound.
    TrimMidi {
        clip: ClipId,
        left: bool,
    },
    /// The Move tool on empty space: a box that selects every clip it
    /// touches (Audition's marquee). `t0` and `y0` are where it began, in
    /// time and in the rows (pixels from the first track's top, so it
    /// holds while the tracks scroll); Ctrl or Shift add to the clips
    /// selected before (kept in [`Drag::marquee_base`]).
    Marquee {
        t0: f64,
        y0: f32,
    },
}

/// A handle on a clip, under the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Handle {
    Fade(bool),
    Gain,
    Stretch(bool),
}

#[derive(Default)]
pub struct Drag {
    pub kind: Option<DragKind>,
    pub before: Option<Session>,
    pub scroll_y: f32,
    pub vgrab: Option<VGrab>,
    /// Where the right-click menu was opened.
    pub menu: crate::lane_menu::MenuAt,
    /// A track being moved by its colour tab.
    pub track_move: Option<af2_core::TrackId>,
    /// While a clip is dragged: the clips on its track it was tucked
    /// under when the drag began, and still overlaps (it stays under
    /// them; see [`crate::overlap::restack`]).
    pub tucked: Vec<ClipId>,
    /// Where the clip being dragged snapped this frame (a line shows it).
    pub snap_line: Option<f64>,
    /// The clips a [`DragKind::MoveGroup`] drag moves.
    pub group: Option<crate::clip_ops::GroupDrag>,
    /// The clips selected before a Ctrl/Shift marquee (it adds to them).
    pub marquee_base: Vec<ClipId>,
    /// The marquee box this frame, on screen, to draw.
    pub marquee: Option<Rect>,
}

/// Every clip (audio and MIDI) that the box from `t0..t1` across the
/// rows `y0..y1` (pixels from the first track's top) touches.
fn clips_in_box(st: &State, t0: f64, t1: f64, y0: f32, y1: f32) -> Vec<ClipId> {
    let (t0, t1) = (t0.min(t1), t0.max(t1));
    let (y0, y1) = (y0.min(y1), y0.max(y1));
    let tempo = &st.session.tempo;
    let mut out = Vec::new();
    let mut top = 0.0;
    for tr in &st.session.tracks {
        let bottom = top + tr.height;
        if bottom > y0 && top < y1 {
            for c in &tr.clips {
                if c.start < t1 && c.end() > t0 {
                    out.push(c.id);
                }
            }
            for c in &tr.midi {
                if tempo.secs(c.start) < t1 && c.end_secs(tempo) > t0 {
                    out.push(c.id);
                }
            }
        }
        top = bottom;
    }
    out
}

/// The rectangle a clip fills in its row.
/// A pre-rendered bus's render drawn as a soft outline across its lane
/// (one column per pixel, from the overview's low/high points).
#[allow(clippy::too_many_arguments)]
fn draw_overview(
    p: &egui::Painter,
    row: Rect,
    lanes: Rect,
    v: &View,
    rate: u32,
    ov: &[(f32, f32)],
    color: [u8; 3],
) {
    let block = crate::prerender::OVERVIEW_BLOCK as f64 / rate.max(1) as f64;
    let mid = row.center().y;
    let half = (row.height() * 0.42).max(1.0);
    let x0 = row.left().max(lanes.left()).floor() as i32;
    let x1 = row.right().min(lanes.right()).ceil() as i32;
    let fill = ca(color, 70);
    let mut mesh = egui::epaint::Mesh::default();
    for x in x0..x1 {
        let t0 = x_to_time(v, lanes, x as f32);
        let t1 = x_to_time(v, lanes, x as f32 + 1.0);
        let a = (t0 / block).floor().max(0.0) as usize;
        let b = ((t1 / block).ceil().max(0.0) as usize).max(a + 1);
        if a >= ov.len() {
            break;
        }
        let (mut lo, mut hi) = (0.0f32, 0.0f32);
        for &(l, h) in &ov[a..b.min(ov.len())] {
            lo = lo.min(l);
            hi = hi.max(h);
        }
        let yt = mid - hi.clamp(-1.0, 1.0) * half - 0.5;
        let yb = mid - lo.clamp(-1.0, 1.0) * half + 0.5;
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(x as f32, yt), pos2(x as f32 + 1.0, yb)),
            fill,
        );
    }
    p.add(mesh);
}

fn clip_rect(row_top: f32, row_h: f32, x0: f32, x1: f32) -> Rect {
    Rect::from_min_max(
        pos2(x0, row_top + 2.0),
        pos2(x1.max(x0 + 2.0), row_top + row_h - 2.0),
    )
}

/// The fade handle's square, the gain box and the stretch triangles.
fn fade_handle(cr: Rect, x: f32) -> Rect {
    Rect::from_center_size(
        pos2(x.clamp(cr.left() + 5.0, cr.right() - 5.0), cr.top() + 20.0),
        vec2(9.0, 9.0),
    )
}
fn gain_handle(cr: Rect) -> Rect {
    Rect::from_min_size(pos2(cr.left() + 3.0, cr.bottom() - 15.0), vec2(16.0, 12.0))
}
/// A clip gain as its readout shows it: "+1.2", "-3.4", "0.0".
fn gain_text(db: f32) -> String {
    let r = (db * 10.0).round() / 10.0;
    if r == 0.0 {
        "0.0".into()
    } else {
        format!("{r:+.1}")
    }
}
fn stretch_handle(cr: Rect, left: bool) -> Rect {
    if left {
        Rect::from_min_size(cr.min, vec2(11.0, 11.0))
    } else {
        Rect::from_min_size(pos2(cr.right() - 11.0, cr.top()), vec2(11.0, 11.0))
    }
}

/// The lanes' height left for full-size tracks once shrunk ones take
/// their thin rows, and how many full-size tracks there are.
pub fn fit_room(st: &State, lanes_h: f32) -> (f32, usize) {
    let shrunk: f32 = st.session.tracks.iter().filter(|t| t.is_shrunk()).map(|t| t.height).sum();
    let full = st.session.tracks.iter().filter(|t| !t.is_shrunk()).count();
    ((lanes_h - shrunk).max(crate::zoom::TRACK_MIN_H), full.max(1))
}

/// The uniform track height at which `share` (0..1] of the session's
/// height fits in a view `view_h` tall with `n` tracks.
pub fn height_for_share(share: f32, view_h: f32, n: usize) -> f32 {
    let content = view_h / share.clamp(0.01, 1.0);
    ((content - TAIL_H) / n.max(1) as f32).clamp(MIN_TRACK_H, MAX_TRACK_H)
}



/// The razor at `t` on clip `id`: cuts it, and every other selected clip
/// that `t` falls inside when `id` is one of the selection. One undo step.
/// The razor's pointer: a craft-knife blade with its tip on the point,
/// and the line it would cut down the clip under it.
fn draw_razor(ui: &egui::Ui, st: &State, at: egui::Pos2, clip: Option<egui::Rect>) {
    use egui::{pos2, Stroke};
    let th = &st.theme;
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("razor-pointer"));
    let p = ui.ctx().layer_painter(layer);
    if let Some(r) = clip {
        p.line_segment(
            [pos2(at.x, r.top()), pos2(at.x, r.bottom())],
            Stroke::new(1.5_f32, crate::theme::ca(th.accent, 220)),
        );
    }
    let (x, y) = (at.x, at.y);
    let blade = vec![
        pos2(x, y),
        pos2(x + 4.5, y - 7.0),
        pos2(x + 4.5, y - 17.0),
        pos2(x - 4.5, y - 17.0),
        pos2(x - 4.5, y - 7.0),
    ];
    let edge = Stroke::new(1.0_f32, egui::Color32::from_black_alpha(200));
    p.add(egui::Shape::convex_polygon(blade, egui::Color32::from_gray(225), edge));
    let grip = egui::Rect::from_min_max(pos2(x - 3.5, y - 27.0), pos2(x + 3.5, y - 17.0));
    p.rect_filled(grip, 1.5, crate::theme::c(th.accent));
    p.rect_stroke(grip, 1.5, edge);
}

fn razor_cut(st: &mut State, id: ClipId, t: f64) {
    let sel = crate::clip_ops::selected(st);
    let ids = if sel.len() > 1 && sel.contains(&id) { sel } else { vec![id] };
    let before = st.session.clone();
    let mut any = false;
    for c in ids {
        any |= st.session.split_clip(c, t).is_some();
    }
    if any {
        st.commit_session("Split", before);
    }
}

/// Trims clip `id` so its left (or right) edge sits at `t`, from how it
/// was (`from`) when the drag began: no further than its audio reaches,
/// never shorter than 10 ms. Lanes, offset and fades follow.
fn trim_clip_edge(st: &mut State, id: ClipId, from: &af2_core::Clip, t: f64, left: bool) {
    let Some((ti, ci)) = st.session.find_clip(id) else {
        return;
    };
    let media_len = st.session.media(from.media).map_or(f64::MAX, |m| {
        if m.duration > 0.0 {
            m.duration
        } else {
            f64::MAX
        }
    });
    let c = &mut st.session.tracks[ti].clips[ci];
    let lanes_at = c.start;
    let ratio = from.props.stretch.applied_ratio();
    let rev = from.props.reversed;
    // Source room before the clip's audio and after it, in timeline seconds.
    let before_room = from.offset * ratio;
    let after_room = (media_len - from.offset - from.length / ratio).max(0.0) * ratio;
    let (room_l, room_r) = if rev { (after_room, before_room) } else { (before_room, after_room) };
    c.start = from.start;
    c.length = from.length;
    c.offset = from.offset;
    if left {
        let end = from.end();
        let new_start = t.clamp(from.start - room_l, end - 0.01).max(0.0);
        let d = new_start - from.start;
        c.start = new_start;
        c.length = from.length - d;
        if !rev {
            c.offset = (from.offset + d / ratio).max(0.0);
        }
    } else {
        let new_len = (t - from.start).clamp(0.01, from.length + room_r);
        let d = from.length - new_len;
        c.length = new_len;
        if rev {
            c.offset = (from.offset + d / ratio).max(0.0);
        }
    }
    // The clip's lanes (its volume points) stay where they were in time;
    // those now outside the clip are not heard.
    c.shift_lanes(-(c.start - lanes_at));
    // A fade at the moved edge stays where it was in time: cropping into
    // it shortens it, past it removes it. Pulled out, it keeps its length.
    let (cut_l, cut_r) = (c.start - from.start, from.end() - c.end());
    c.fade_in = (from.fade_in - cut_l.max(0.0)).max(0.0).min(c.length);
    c.fade_out = (from.fade_out - cut_r.max(0.0)).max(0.0).min(c.length - c.fade_in);
}

#[cfg(test)]
mod vzoom_tests {
    use super::*;

    #[test]
    fn the_gain_readout_is_signed_with_one_decimal() {
        assert_eq!(gain_text(1.2), "+1.2");
        assert_eq!(gain_text(-3.44), "-3.4");
        assert_eq!(gain_text(0.0), "0.0");
        assert_eq!(gain_text(-0.04), "0.0");
        assert_eq!(gain_text(12.0), "+12.0");
    }

    #[test]
    fn double_clicking_a_clip_opens_the_part_of_its_file_it_plays() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        let doc = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 10),
        );
        let m = st.media_for_doc(doc).unwrap();
        let tid = st.session.tracks[0].id;
        let id = st.session.add_clip(tid, m, 3.0).unwrap();
        {
            let (ti, ci) = st.session.find_clip(id).unwrap();
            let c = &mut st.session.tracks[ti].clips[ci];
            c.offset = 1.5;
            c.length = 4.0;
            c.props.stretch.mode = af2_core::StretchMode::Live;
            c.props.stretch.ratio = 2.0; // two timeline seconds per source second
        }
        open_clip_source(&mut st, id);
        assert_eq!(st.mode, crate::state::Mode::Waveform);
        assert_eq!(st.current, Some(doc));
        let d = st.doc().unwrap();
        let (a, b) = d.sel.unwrap();
        assert!((a - 1.5).abs() < 1e-9 && (b - 3.5).abs() < 1e-9, "{a} {b}");
        assert!(d.view.start <= a && d.view.start + d.view.len >= b);
    }

    /// Runs the editor for one frame with `events`, full screen.
    fn frame(ctx: &egui::Context, st: &mut State, caches: &mut Caches, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| editor(ui, st, caches));
        });
    }

    /// Presses at `from`, drags in steps to `to` and lets go.
    fn drag(
        ctx: &egui::Context,
        st: &mut State,
        caches: &mut Caches,
        from: egui::Pos2,
        to: egui::Pos2,
    ) {
        use egui::{Event, PointerButton};
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(ctx, st, caches, vec![Event::PointerMoved(from)]);
        frame(ctx, st, caches, vec![press(from, true)]);
        for k in 1..=10 {
            let p = from + (to - from) * (k as f32 / 10.0);
            frame(ctx, st, caches, vec![Event::PointerMoved(p)]);
        }
        frame(ctx, st, caches, vec![press(to, false)]);
        frame(ctx, st, caches, vec![]);
    }

    /// The lanes' left, width and top for a 1600 x 900 editor.
    fn lanes_geom(st: &State) -> (f32, f32, f32) {
        let metro = if st.session.tempo.metronome {
            crate::track_views::METRO_H
        } else {
            0.0
        };
        let video = if crate::video::row_shown(st) {
            crate::video::ROW_H
        } else {
            0.0
        };
        (
            st.prefs.header_w,
            1600.0 - st.prefs.header_w - VBAR_W,
            crate::overview::STRIP_H + 22.0 + metro + video,
        )
    }

    #[test]
    fn move_moves_clips_again_after_a_time_selection() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.prefs.snap_ruler = false;
        let doc = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 20),
        );
        let m = st.media_for_doc(doc).unwrap();
        let tid = st.session.tracks[0].id;
        let id = st.session.add_clip(tid, m, 2.0).unwrap();
        {
            let (ti, ci) = st.session.find_clip(id).unwrap();
            st.session.tracks[ti].clips[ci].length = 4.0;
        }
        st.session_view = View { start: 0.0, len: 10.0 };
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        let (left, width, top) = lanes_geom(&st);
        let x_of = |t: f64| left + width * (t / 10.0) as f32;
        let y = top + st.session.tracks[0].height * 0.5;
        st.tool = Tool::TimeSelect;
        drag(&ctx, &mut st, &mut caches, pos2(x_of(3.0), y), pos2(x_of(5.0), y));
        eprintln!("sel {:?}", st.session_sel);
        st.tool = Tool::Move;
        drag(&ctx, &mut st, &mut caches, pos2(x_of(4.0), y), pos2(x_of(5.0), y));
        let (ti, ci) = st.session.find_clip(id).unwrap();
        let c = &st.session.tracks[ti].clips[ci];
        assert!((c.start - 3.0).abs() < 0.05, "moved: {} sel {:?}", c.start, st.session_sel);
    }

    #[test]
    fn the_metronome_row_zooms_and_scrolls_like_the_ruler() {
        let wheel_at = |y_of: &dyn Fn(&State) -> f32| {
            let mut st = State::new();
            st.mode = crate::state::Mode::Multitrack;
            st.session.tempo.metronome = true;
            let doc = st.add_doc(
                "t.wav".into(),
                None,
                af2_core::AudioBuffer::new(8_000, 1, 8_000 * 60),
            );
            let m = st.media_for_doc(doc).unwrap();
            let tid = st.session.tracks[0].id;
            st.session.add_clip(tid, m, 0.0).unwrap();
            st.session_view = View { start: 10.0, len: 20.0 };
            let ctx = egui::Context::default();
            let mut caches = Caches::default();
            frame(&ctx, &mut st, &mut caches, vec![]);
            let p = pos2(800.0, y_of(&st));
            frame(&ctx, &mut st, &mut caches, vec![egui::Event::PointerMoved(p)]);
            frame(&ctx, &mut st, &mut caches, vec![egui::Event::PointerMoved(p)]);
            frame(
                &ctx,
                &mut st,
                &mut caches,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, 40.0),
                    modifiers: Default::default(),
                }],
            );
            for _ in 0..30 {
                frame(&ctx, &mut st, &mut caches, vec![]);
            }
            st.session_view
        };
        let ruler_y = |_: &State| crate::overview::STRIP_H + 11.0;
        let metro_y = |_: &State| crate::overview::STRIP_H + 22.0 + crate::track_views::METRO_H / 2.0;
        {
            let (r, m) = (wheel_at(&ruler_y), wheel_at(&metro_y));
            assert!(r.len != 20.0 || r.start != 10.0, "the ruler did something: {r:?}");
            assert!((r.len - m.len).abs() < 1e-9 && (r.start - m.start).abs() < 1e-9, "{r:?} {m:?}");
        }
    }

    #[test]
    fn a_clip_being_dragged_plays_where_it_was_until_dropped() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.prefs.snap_ruler = false;
        let doc = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 20),
        );
        let m = st.media_for_doc(doc).unwrap();
        let tid = st.session.tracks[0].id;
        let id = st.session.add_clip(tid, m, 2.0).unwrap();
        {
            let (ti, ci) = st.session.find_clip(id).unwrap();
            st.session.tracks[ti].clips[ci].length = 1.0;
        }
        st.session_view = View { start: 0.0, len: 10.0 };
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        st.sync_program();
        let key0 = st.program_key;
        let (left, width, top) = lanes_geom(&st);
        let x_of = |t: f64| left + width * (t / 10.0) as f32;
        let y = top + st.session.tracks[0].height * 0.5;
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut st, &mut caches, vec![egui::Event::PointerMoved(pos2(x_of(2.5), y))]);
        frame(&ctx, &mut st, &mut caches, vec![press(pos2(x_of(2.5), y), true)]);
        for k in 1..=10 {
            let x = x_of(2.5 + 3.0 * k as f64 / 10.0);
            frame(&ctx, &mut st, &mut caches, vec![egui::Event::PointerMoved(pos2(x, y))]);
        }
        let (ti, ci) = st.session.find_clip(id).unwrap();
        assert!(st.session.tracks[ti].clips[ci].start > 4.0, "it moves on screen");
        assert!(st.clip_drag_held);
        st.sync_program();
        assert_eq!(st.program_key, key0, "but plays where it was");
        frame(&ctx, &mut st, &mut caches, vec![press(pos2(x_of(5.5), y), false)]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        assert!(!st.clip_drag_held);
        st.sync_program();
        assert_ne!(st.program_key, key0, "dropped: heard in its new place");
    }

    #[test]
    fn each_editor_keeps_its_own_tool_and_sessions_start_on_move() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Waveform;
        st.tool_for_mode();
        // The Waveform editor: Move for the waveform and Box Select for
        // the spectrum, both on from the start.
        assert_eq!((st.tool, st.spec_tool()), (Tool::Move, Some(Tool::BoxSelect)));
        st.tool = Tool::TimeSelect;
        st.choose_tool(Tool::LassoSelect);
        assert_eq!((st.tool, st.spec_tool()), (Tool::TimeSelect, Some(Tool::LassoSelect)));
        st.mode = crate::state::Mode::Multitrack;
        st.tool_for_mode();
        assert_eq!(st.tool, Tool::Move, "a session starts on Move");
        st.tool = Tool::Razor;
        st.mode = crate::state::Mode::Waveform;
        st.tool_for_mode();
        assert_eq!(st.tool, Tool::TimeSelect, "the Waveform editor gets its tool back");
        assert_eq!(st.spec_tool(), Some(Tool::LassoSelect));
        st.mode = crate::state::Mode::Multitrack;
        st.tool_for_mode();
        assert_eq!(st.tool, Tool::Razor);
        // A spectral tool picked from the Multitrack goes to the Waveform
        // editor with it, and the Multitrack keeps its own.
        st.choose_tool(Tool::BrushSelect);
        assert_eq!((st.mode, st.spec_tool()), (crate::state::Mode::Waveform, Some(Tool::BrushSelect)));
        st.mode = crate::state::Mode::Multitrack;
        st.tool_for_mode();
        assert_eq!(st.tool, Tool::Razor);
        // Turned off, the spectrum selects time like the waveform.
        st.spectral_tool_off();
        assert_eq!(st.spec_tool(), None);
    }

    #[test]
    fn double_click_reset_takes_a_fade_away_and_gain_to_zero() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        let doc = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 20),
        );
        let m = st.media_for_doc(doc).unwrap();
        let tid = st.session.tracks[0].id;
        let id = st.session.add_clip(tid, m, 2.0).unwrap();
        let (ti, ci) = st.session.find_clip(id).unwrap();
        {
            let c = &mut st.session.tracks[ti].clips[ci];
            c.length = 4.0;
            c.fade_in = 1.0;
            c.fade_out = 0.5;
            c.props.fade_in_skew = 40.0;
            c.props.fade_in_bell = true;
            c.gain_db = -6.0;
        }
        super::reset_handle(&mut st, id, Handle::Fade(true));
        let c = &st.session.tracks[ti].clips[ci];
        assert_eq!((c.fade_in, c.props.fade_in_skew, c.props.fade_in_bell), (0.0, 0.0, false));
        assert_eq!(c.fade_out, 0.5, "the other fade stays");
        super::reset_handle(&mut st, id, Handle::Gain);
        assert_eq!(st.session.tracks[ti].clips[ci].gain_db, 0.0);
        // Each was one step: undo brings the gain, then the fade, back.
        st.undo();
        assert_eq!(st.session.tracks[ti].clips[ci].gain_db, -6.0);
        st.undo();
        assert_eq!(st.session.tracks[ti].clips[ci].fade_in, 1.0);
    }

    /// Where a 1 s clip at 2 s lands when dragged to start `to` beside a
    /// clip ending at 6 s, with these snapping choices.
    fn dragged_beside(to: f64, objects: bool, strength: crate::settings::SnapStrength) -> f64 {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.prefs.snap_ruler = false;
        st.prefs.snap_objects = objects;
        st.prefs.snap_strength = strength;
        let doc = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 20),
        );
        let m = st.media_for_doc(doc).unwrap();
        let tid = st.session.tracks[0].id;
        let a = st.session.add_clip(tid, m, 2.0).unwrap();
        let b = st.session.add_clip(tid, m, 5.0).unwrap();
        for id in [a, b] {
            let (ti, ci) = st.session.find_clip(id).unwrap();
            st.session.tracks[ti].clips[ci].length = 1.0;
        }
        st.session_cursor = 9.5;
        st.session_view = View { start: 0.0, len: 10.0 };
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        let (left, width, top) = lanes_geom(&st);
        let x_of = |t: f64| left + width * (t / 10.0) as f32;
        let y = top + st.session.tracks[0].height * 0.5;
        drag(&ctx, &mut st, &mut caches, pos2(x_of(2.5), y), pos2(x_of(to + 0.5), y));
        let (ti, ci) = st.session.find_clip(a).unwrap();
        st.session.tracks[ti].clips[ci].start
    }

    #[test]
    fn snapping_choices_change_what_and_how_far_edges_snap() {
        use crate::settings::SnapStrength::*;
        // About 1400 px for 10 s: 8 px is about 0.057 s, 0.1 s is 14 px.
        assert!((dragged_beside(6.03, true, Normal) - 6.0).abs() < 1e-9, "snaps to the edge");
        assert!((dragged_beside(6.1, true, Normal) - 6.0).abs() > 0.05, "too far for Normal");
        assert!((dragged_beside(6.1, true, Strong) - 6.0).abs() < 1e-9, "Strong reaches it");
        assert!((dragged_beside(6.03, true, Weak) - 6.0).abs() > 0.01, "Weak does not");
        assert!((dragged_beside(6.03, false, Normal) - 6.0).abs() > 0.01, "clips off: free");
    }

    #[test]
    fn the_move_tool_boxes_clips_and_leaves_time_alone() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.prefs.snap_ruler = false;
        let doc = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 20),
        );
        let m = st.media_for_doc(doc).unwrap();
        let tid = st.session.tracks[0].id;
        let a = st.session.add_clip(tid, m, 2.0).unwrap();
        let b = st.session.add_clip(tid, m, 6.0).unwrap();
        let far = st.session.add_clip(tid, m, 8.5).unwrap();
        for id in [a, b, far] {
            let (ti, ci) = st.session.find_clip(id).unwrap();
            st.session.tracks[ti].clips[ci].length = 1.0;
        }
        st.session_view = View { start: 0.0, len: 10.0 };
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        let (left, width, top) = lanes_geom(&st);
        let x_of = |t: f64| left + width * (t / 10.0) as f32;
        let y = top + st.session.tracks[0].height * 0.5;
        assert_eq!(st.tool, Tool::Move);
        // From empty space at 1 s across to 6.5 s: the first two clips.
        drag(&ctx, &mut st, &mut caches, pos2(x_of(1.0), y), pos2(x_of(6.5), y + 4.0));
        let mut sel = crate::clip_ops::selected(&st);
        sel.sort();
        let mut want = vec![a, b];
        want.sort();
        assert_eq!(sel, want);
        assert_eq!(st.session_sel, None, "no time selection");
    }

    #[test]
    fn dragging_a_clip_edge_trims_it_even_after_the_pointer_left_the_edge() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.prefs.snap_ruler = false;
        let doc = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 20),
        );
        let m = st.media_for_doc(doc).unwrap();
        let tid = st.session.tracks[0].id;
        let id = st.session.add_clip(tid, m, 2.0).unwrap();
        {
            let (ti, ci) = st.session.find_clip(id).unwrap();
            st.session.tracks[ti].clips[ci].length = 4.0;
            st.session.tracks[ti].clips[ci].fade_in = 0.0;
            st.session.tracks[ti].clips[ci].fade_out = 0.0;
        }
        st.session_view = View {
            start: 0.0,
            len: 10.0,
        };
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        let (left, width, top) = lanes_geom(&st);
        let x_of = |t: f64| left + width * (t / 10.0) as f32;
        let y = top + st.session.tracks[0].height * 0.7;
        // Grab 3 px inside the right edge (6 s) and pull out to 7.5 s.
        drag(
            &ctx,
            &mut st,
            &mut caches,
            pos2(x_of(6.0) - 3.0, y),
            pos2(x_of(7.5), y),
        );
        let (ti, ci) = st.session.find_clip(id).unwrap();
        let c = &st.session.tracks[ti].clips[ci];
        assert!((c.start - 2.0).abs() < 1e-6, "start stays: {}", c.start);
        assert!((c.end() - 7.5).abs() < 0.05, "end follows: {}", c.end());
        // And the left edge in.
        drag(
            &ctx,
            &mut st,
            &mut caches,
            pos2(x_of(2.0) + 3.0, y),
            pos2(x_of(3.0), y),
        );
        let c = &st.session.tracks[ti].clips[ci];
        assert!((c.start - 3.0).abs() < 0.05, "left edge in: {}", c.start);
        assert!((c.end() - 7.5).abs() < 0.05);
    }

    #[test]
    fn dragging_a_midi_clip_edge_trims_it_and_keeps_its_notes_in_place() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        let ti = st.session.tracks.iter().position(|x| x.id == t).unwrap();
        let mut clip = af2_core::midi::MidiClip::new(77, "m", 4.0, 8.0);
        clip.notes.push(af2_core::midi::MidiNote {
            pitch: 60,
            start: 2.0,
            length: 1.0,
            velocity: 100,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        });
        st.session.tracks[ti].midi.push(clip);
        st.session_view = View {
            start: 0.0,
            len: 20.0,
        };
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        let tempo = st.session.tempo.clone();
        let (left, width, top) = lanes_geom(&st);
        let x_of = |secs: f64| left + width * (secs / 20.0) as f32;
        let row_top = top
            + st.session.tracks[..ti]
                .iter()
                .map(|t| t.height)
                .sum::<f32>();
        let y = row_top + st.session.tracks[ti].height * 0.7;
        let end = tempo.secs(12.0);
        drag(
            &ctx,
            &mut st,
            &mut caches,
            pos2(x_of(end) - 3.0, y),
            pos2(x_of(tempo.secs(16.0)), y),
        );
        let c = &st.session.tracks[ti].midi[0];
        assert!(
            (c.end_beats(&tempo) - 16.0).abs() < 1e-6,
            "end {}",
            c.end_beats(&tempo)
        );
        // Left edge in by two beats: the note stays where it sounds.
        let note_at = c.start + c.notes[0].start;
        drag(
            &ctx,
            &mut st,
            &mut caches,
            pos2(x_of(tempo.secs(4.0)) + 3.0, y),
            pos2(x_of(tempo.secs(6.0)), y),
        );
        let c = &st.session.tracks[ti].midi[0];
        assert!((c.start - 6.0).abs() < 1e-6, "start {}", c.start);
        assert!((c.start + c.notes[0].start - note_at).abs() < 1e-9);
        assert!((c.end_beats(&tempo) - 16.0).abs() < 1e-6);
    }

    /// Runs one frame with modifier keys held.
    fn frame_mods(
        ctx: &egui::Context,
        st: &mut State,
        caches: &mut Caches,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0))),
            events,
            modifiers,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| editor(ui, st, caches));
        });
    }

    /// A click (or a drag, when `to` differs) with modifiers held.
    fn gesture(
        ctx: &egui::Context,
        st: &mut State,
        caches: &mut Caches,
        from: egui::Pos2,
        to: egui::Pos2,
        m: egui::Modifiers,
    ) {
        use egui::{Event, PointerButton};
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: m,
        };
        frame_mods(ctx, st, caches, vec![Event::PointerMoved(from)], m);
        frame_mods(ctx, st, caches, vec![press(from, true)], m);
        if to != from {
            for k in 1..=10 {
                let p = from + (to - from) * (k as f32 / 10.0);
                frame_mods(ctx, st, caches, vec![Event::PointerMoved(p)], m);
            }
        }
        frame_mods(ctx, st, caches, vec![press(to, false)], m);
        frame_mods(ctx, st, caches, vec![], m);
    }

    /// An audio track with a clip at 2..4 s and a MIDI track under it
    /// with a clip at beat 4 (2 s), in a 20 s view.
    fn two_clips() -> (State, ClipId, ClipId) {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.prefs.snap_ruler = false;
        st.session.tracks.truncate(1);
        let doc = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 2),
        );
        let m = st.media_for_doc(doc).unwrap();
        let tid = st.session.tracks[0].id;
        let a = st.session.add_clip(tid, m, 2.0).unwrap();
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        let ti = st.session.tracks.iter().position(|x| x.id == t).unwrap();
        let mut clip = af2_core::midi::MidiClip::new(9001, "m", 4.0, 4.0);
        clip.notes.push(af2_core::midi::MidiNote {
            pitch: 60,
            start: 0.0,
            length: 1.0,
            velocity: 100,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        });
        st.session.tracks[ti].midi.push(clip);
        for t in &mut st.session.tracks {
            t.height = 100.0;
        }
        st.session_view = View {
            start: 0.0,
            len: 20.0,
        };
        (st, a, 9001)
    }

    #[test]
    fn ctrl_click_then_drag_moves_audio_and_midi_clips_together_onto_new_tracks() {
        let (mut st, a, mid) = two_clips();
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        let (left, width, top) = lanes_geom(&st);
        let x_of = |t: f64| left + width * (t / 20.0) as f32;
        let tempo = st.session.tempo.clone();
        let mid_x = x_of(tempo.secs(5.0));
        let audio_y = top + 50.0;
        let midi_y = top + 150.0;
        let none = egui::Modifiers::default();
        let ctrl = egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        gesture(
            &ctx,
            &mut st,
            &mut caches,
            pos2(x_of(3.0), audio_y),
            pos2(x_of(3.0), audio_y),
            none,
        );
        assert_eq!(crate::clip_ops::selected(&st), vec![a]);
        gesture(
            &ctx,
            &mut st,
            &mut caches,
            pos2(mid_x, midi_y),
            pos2(mid_x, midi_y),
            ctrl,
        );
        let sel = crate::clip_ops::selected(&st);
        assert!(sel.contains(&a) && sel.contains(&mid), "{sel:?}");
        // Drag the audio clip two tracks down (past the last track) and
        // 2 s later: both go, each onto a new track of its kind.
        gesture(
            &ctx,
            &mut st,
            &mut caches,
            pos2(x_of(3.0), audio_y),
            pos2(x_of(5.0), audio_y + 200.0),
            none,
        );
        assert_eq!(st.session.tracks.len(), 4, "two new tracks");
        let (ati, aci) = st.session.find_clip(a).unwrap();
        assert_eq!(ati, 2);
        assert!((st.session.tracks[ati].clips[aci].start - 4.0).abs() < 0.05);
        let (mti, mci) = st.session.find_midi(mid).unwrap();
        assert_eq!(mti, 3);
        assert_eq!(st.session.tracks[mti].kind, af2_core::TrackKind::Midi);
        assert_eq!(
            st.session.tracks[mti].midi[mci].start,
            tempo.beats(tempo.secs(4.0) + 2.0).round()
        );
        // One undo puts everything back.
        st.undo();
        assert_eq!(st.session.tracks.len(), 2);
        assert_eq!(st.session.find_clip(a).unwrap().0, 0);
    }

    #[test]
    fn alt_dragging_a_midi_clip_copies_it() {
        let (mut st, _a, mid) = two_clips();
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        let (left, width, top) = lanes_geom(&st);
        let x_of = |t: f64| left + width * (t / 20.0) as f32;
        let tempo = st.session.tempo.clone();
        let y = top + 150.0;
        let alt = egui::Modifiers {
            alt: true,
            ..Default::default()
        };
        let from = x_of(tempo.secs(5.0));
        gesture(
            &ctx,
            &mut st,
            &mut caches,
            pos2(from, y),
            pos2(from + (x_of(4.0) - x_of(0.0)), y),
            alt,
        );
        let m = &st.session.tracks[1].midi;
        assert_eq!(m.len(), 2, "the original stays and a copy is made");
        assert_eq!(m[0].id, mid);
        assert_eq!(m[0].start, 4.0);
        assert_eq!(m[1].start, tempo.beats(tempo.secs(4.0) + 4.0).round());
        assert_eq!(crate::clip_ops::selected(&st), vec![m[1].id]);
    }

    #[test]
    fn alt_dragging_an_audio_clip_copies_it() {
        let (mut st, a, _mid) = two_clips();
        let ctx = egui::Context::default();
        let mut caches = Caches::default();
        frame(&ctx, &mut st, &mut caches, vec![]);
        frame(&ctx, &mut st, &mut caches, vec![]);
        let (left, width, top) = lanes_geom(&st);
        let x_of = |t: f64| left + width * (t / 20.0) as f32;
        let alt = egui::Modifiers {
            alt: true,
            ..Default::default()
        };
        gesture(
            &ctx,
            &mut st,
            &mut caches,
            pos2(x_of(3.0), top + 50.0),
            pos2(x_of(9.0), top + 50.0),
            alt,
        );
        let c = &st.session.tracks[0].clips;
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].id, a);
        assert!((c[0].start - 2.0).abs() < 1e-9);
        assert!((c[1].start - 8.0).abs() < 0.05, "{}", c[1].start);
    }

    #[test]
    fn the_thumb_share_sets_one_height_for_every_track() {
        // Half the session in a 400 px view with 4 tracks: 800 px in all.
        let h = height_for_share(0.5, 400.0, 4);
        assert!((h * 4.0 + TAIL_H - 800.0).abs() < 1e-3);
        // Limits.
        assert_eq!(height_for_share(1.0, 100.0, 50), MIN_TRACK_H);
        assert_eq!(height_for_share(0.01, 4000.0, 1), MAX_TRACK_H);
    }
}

pub(crate) fn track_at(st: &State, lanes_top: f32, scroll: f32, y: f32) -> Option<usize> {
    let mut top = lanes_top - scroll;
    for (i, t) in st.session.tracks.iter().enumerate() {
        if y >= top && y < top + t.height {
            return Some(i);
        }
        top += t.height;
    }
    None
}

pub fn editor(ui: &mut egui::Ui, st: &mut State, caches: &mut Caches) {
    if st.no_session() {
        no_session(ui, st);
        return;
    }
    let th = st.theme.clone();
    let full = ui.available_rect_before_wrap();
    #[allow(non_snake_case)]
    let HEADER_W = st.prefs.header_w.clamp(
        HEADER_MIN,
        HEADER_MAX.min(full.width() * 0.6).max(HEADER_MIN),
    );
    let (rect, resp) = ui.allocate_exact_size(full.size(), Sense::click_and_drag());
    st.sessions.mt_area = Some(rect);
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::ZERO, c(th.wave_background));
    // The theme's art behind the lanes and clips.
    crate::skin::editor_art(&p, rect, &th, false);
    // The overview strip, then the ruler, over the lanes.
    let overview = Rect::from_min_size(
        pos2(rect.left() + HEADER_W, rect.top()),
        vec2(rect.width() - HEADER_W - VBAR_W, crate::overview::STRIP_H),
    );
    let full_btn = Rect::from_min_max(
        pos2(overview.right(), overview.top()),
        pos2(rect.right(), overview.bottom()),
    );
    let ruler = Rect::from_min_size(
        pos2(rect.left() + HEADER_W, overview.bottom()),
        vec2(rect.width() - HEADER_W - VBAR_W, 22.0),
    );
    // The metronome row, while it is on, sits between the ruler and the
    // tracks (it is not a track).
    let metro_h = if st.session.tempo.metronome {
        crate::track_views::METRO_H
    } else {
        0.0
    };
    let metro = Rect::from_min_max(
        pos2(rect.left(), ruler.bottom()),
        pos2(ruler.right(), ruler.bottom() + metro_h),
    );
    // The video row, when the session has a video: under the metronome,
    // over the tracks (it is not a track either).
    let video_h = if crate::video::row_shown(st) {
        crate::video::ROW_H
    } else {
        0.0
    };
    let video_row = Rect::from_min_max(
        pos2(rect.left(), metro.bottom()),
        pos2(ruler.right(), metro.bottom() + video_h),
    );
    // The Master row is pinned to the bottom of the editor; its top edge
    // drags to make it taller (for its lanes).
    let master_h = if st.session.master_height > 0.0 {
        st.session
            .master_height
            .clamp(crate::track_views::MASTER_H, (rect.height() * 0.6).max(crate::track_views::MASTER_H))
    } else {
        crate::track_views::MASTER_H
    };
    let master_band = Rect::from_min_max(
        pos2(rect.left(), rect.bottom() - master_h),
        pos2(ruler.right(), rect.bottom()),
    );
    let lanes = Rect::from_min_max(
        pos2(ruler.left(), video_row.bottom()),
        pos2(ruler.right(), master_band.top()),
    );
    let vbar = Rect::from_min_max(
        pos2(lanes.right(), lanes.top()),
        pos2(rect.right(), lanes.bottom()),
    );
    st.session_px = lanes.width();
    st.session_lanes_h = lanes.height();
    let headers = Rect::from_min_max(
        pos2(rect.left(), video_row.bottom()),
        pos2(ruler.left(), master_band.top()),
    );
    // The line between the headers and the lanes: drag it to make every
    // header wider or narrower (double-click: back to the usual width).
    {
        let grip = Rect::from_min_max(
            // Inside the headers only: the lanes' first pixels are clip
            // edges to trim.
            pos2(headers.right() - 6.0, headers.top()),
            pos2(headers.right(), headers.bottom()),
        );
        let g = ui.interact(
            grip,
            ui.id().with("af2-header-grip"),
            Sense::click_and_drag(),
        );
        if g.hovered() || g.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            p.line_segment(
                [
                    pos2(headers.right(), headers.top()),
                    pos2(headers.right(), headers.bottom()),
                ],
                Stroke::new(2.0_f32, ca(th.accent, 200)),
            );
        }
        if g.dragged() {
            st.prefs.header_w = (HEADER_W + g.drag_delta().x).clamp(HEADER_MIN, HEADER_MAX);
        }
        if g.double_clicked() {
            st.prefs.header_w = 210.0;
        }
        if g.drag_stopped() || g.double_clicked() {
            st.prefs.save();
        }
    }
    let vresp = ui.interact(vbar, ui.id().with("af2-vzoom"), Sense::click_and_drag());
    // The ruler is its own widget on top: it moves the playhead.
    let rresp = ui.interact(ruler, ui.id().with("af2-mt-ruler"), Sense::click_and_drag());
    let drag = &mut caches.drag;

    // Wheel. The pointer is read directly so the header widgets on top
    // do not hide it.
    let pointer = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|p| rect.contains(*p) && ui.rect_contains_pointer(rect));
    if let Some(hp) = pointer {
        let input = ui.input(|i| {
            crate::zoom::WheelInput::read(
                i.raw_scroll_delta.into(),
                i.zoom_delta(),
                i.modifiers.command || i.modifiers.ctrl,
                i.modifiers.shift,
                i.modifiers.alt,
            )
        });
        if let Some(input) = input {
            // The metronome row's lane reads the wheel as the ruler does
            // (it shows the same time, in beats).
            let metro_lane = Rect::from_min_max(
                pos2(ruler.left(), metro.top()),
                pos2(ruler.right(), metro.bottom()),
            );
            let areas = Areas {
                overview,
                ruler: if metro_h > 0.0 { ruler.union(metro_lane) } else { ruler },
                lanes,
                headers,
                vbar,
            };
            wheel(st, drag, &areas, hp, input);
        }
    }
    if st.height_commit.is_pending() {
        // Wake up to keep the resting wheel gesture as an undo step.
        let quiet = crate::zoom::HEIGHT_COMMIT_QUIET as f32 + 0.02;
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f32(quiet));
    }
    crate::overview::input(ui, st, overview, full_btn);
    vzoom_bar(ui, st, drag, &vresp, lanes, vbar);
    let total_h: f32 = st.session.tracks.iter().map(|t| t.height).sum();
    // Tracks that all fit never scroll (the tail below them alone is no
    // reason to).
    let max_scroll = if total_h > lanes.height() {
        total_h - lanes.height() + TAIL_H
    } else {
        0.0
    };
    drag.scroll_y = drag.scroll_y.clamp(0.0, max_scroll);
    let lim = st.session_limits();
    st.session_view.limit(&lim);
    let v = st.session_view;

    // Ruler clicks and drags position the playhead.
    let marker_times: Vec<f64> = st.session.markers.iter().map(|m| m.time).collect();
    let ghost = crate::ruler::input(ui, st, &rresp, lanes, &v, f64::MAX, &marker_times, true);
    crate::tempo::markers_input(ui, st, ruler, &|t| time_to_x(&v, ruler, t), &|x| {
        x_to_time(&v, ruler, x)
    });
    // Middle-button drag anywhere but the track headers pans: sideways in
    // time, up and down through the tracks.
    let from_headers = ui
        .input(|i| i.pointer.press_origin())
        .is_some_and(|p| headers.contains(p));
    if !from_headers {
        if let Some(dv) = crate::ruler::pan_delta(ui, &resp).or(crate::ruler::pan_delta(ui, &rresp))
        {
            st.session_view
                .pan_px(-dv.x as f64, lanes.width() as f64, &lim);
            drag.scroll_y = (drag.scroll_y - dv.y).clamp(0.0, max_scroll);
            st.hand_moved_view();
        }
    }
    let scroll = drag.scroll_y;
    let playing = st.transport_playing();
    // Selection edges snap to ruler marks, markers, clip edges and the playhead.
    let mut snap_marks = marker_times.clone();
    // Not to the playhead while selecting: it sits on the selection start.
    if !matches!(drag.kind, Some(DragKind::Select { .. })) {
        snap_marks.push(st.session_cursor);
    }
    for tr in &st.session.tracks {
        for c in &tr.clips {
            snap_marks.push(c.start);
            snap_marks.push(c.end());
        }
    }
    let snapped = |st: &State, x: f32| {
        crate::ruler::snap(st, x_to_time(&v, lanes, x), &v, lanes, &snap_marks).max(0.0)
    };
    let on_edge = crate::waveform::held_at(ui)
        .or(resp.interact_pointer_pos())
        .or(resp.hover_pos())
        .filter(|pp| lanes.contains(*pp) && st.tool != Tool::Razor)
        .and_then(|pp| crate::ruler::edge_at(st.session_sel, &v, lanes, pp.x));
    // A plain left click anywhere in the lanes (on a clip, its line or
    // title, a lane point, or empty space) clears the time selection,
    // unless it was on one of the selection's edges or under a menu or
    // window. Widgets on the clips take some clicks for themselves, so
    // this is read from the pointer, not from the lanes' own response.
    if st.session_sel.is_some() {
        let click_at = ui.input(|i| {
            (i.pointer.primary_released()
                && i.pointer.could_any_button_be_click()
                && !i.modifiers.shift
                && !i.modifiers.command)
                // (Where it was let go: a click has not moved far.)
                .then(|| i.pointer.interact_pos())
                .flatten()
        });
        if let Some(q) = click_at {
            let ours = ui.ctx().layer_id_at(q).map_or(true, |l| l == ui.layer_id());
            let edge = crate::ruler::edge_at(st.session_sel, &v, lanes, q.x);
                if lanes.contains(q) && ui.clip_rect().contains(q) && ours && edge.is_none() {
                st.session_sel = None;
            }
        }
    }

    // Hit-test clips under a point: (track index, clip id, near left edge, near right edge).
    // Unfolded tracks' layer bands, as the frame began.
    let bands = crate::layers::Bands::of(st);
    let row_of = |st: &State, ti: usize| -> Rect {
        let top = lanes.top() - scroll
            + st.session.tracks[..ti]
                .iter()
                .map(|t| t.height)
                .sum::<f32>();
        Rect::from_min_size(pos2(lanes.left(), top), vec2(lanes.width(), st.session.tracks[ti].height))
    };
    let hit = |st: &State, pp: egui::Pos2| -> Option<(usize, ClipId, bool, bool)> {
        let ti = track_at(st, lanes.top(), scroll, pp.y)?;
        let t = x_to_time(&v, lanes, pp.x);
        let tr = &st.session.tracks[ti];
        let row = row_of(st, ti);
        let in_band = |c: &&af2_core::Clip| {
            let b = bands.row(row, c.id);
            pp.y >= b.top() && pp.y < b.bottom()
        };
        let edges = |c: &af2_core::Clip| {
            let x0 = time_to_x(&v, lanes, c.start);
            let x1 = time_to_x(&v, lanes, c.end());
            // 8 px in from an edge (less on a narrow clip, so its middle
            // still moves it), or up to 6 px outside it.
            let zone = (8.0_f32).min((x1 - x0) / 3.0).max(3.0);
            let l = pp.x > x0 - 6.0 && pp.x < x0 + zone;
            let r = pp.x < x1 + 6.0 && pp.x > x1 - zone;
            (ti, c.id, l && !(r && (pp.x - x1).abs() < (pp.x - x0).abs()), r && !(l && (pp.x - x0).abs() <= (pp.x - x1).abs()))
        };
        tr.clips
            .iter()
            .rev()
            .filter(in_band)
            .find(|c| t >= c.start && t <= c.end())
            .map(edges)
            // Just outside a clip, on empty lane: its edge.
            .or_else(|| {
                tr.clips.iter().rev().filter(in_band).map(edges).find(|h| h.2 || h.3)
            })
    };

    // On the title bar of the clip under a point: there the Razor works as
    // the Move tool (a click picks the clip, a drag moves it, the fade
    // handles bend); it cuts below.
    let on_title = |st: &State, pp: egui::Pos2| -> bool {
        let Some((ti, id, _, _)) = hit(st, pp) else {
            return false;
        };
        let Some(c) = st.session.tracks[ti].clips.iter().find(|c| c.id == id) else {
            return false;
        };
        let b = bands.row(row_of(st, ti), id);
        let cr = clip_rect(b.top(), b.height(), time_to_x(&v, lanes, c.start), time_to_x(&v, lanes, c.end()));
        pp.y < cr.top() + 15.0
    };

    // A handle on the clip under a point (only on clips wide and tall
    // enough to show them).
    let stretch_on = st.prefs.stretch_handles;
    let handle_at = |st: &State, pp: egui::Pos2| -> Option<(usize, ClipId, Handle)> {
        let ti = track_at(st, lanes.top(), scroll, pp.y)?;
        let row_top = lanes.top() - scroll
            + st.session.tracks[..ti]
                .iter()
                .map(|t| t.height)
                .sum::<f32>();
        let tr = &st.session.tracks[ti];
        let row = Rect::from_min_size(pos2(lanes.left(), row_top), vec2(lanes.width(), tr.height));
        for c in tr.clips.iter().rev() {
            let x0 = time_to_x(&v, lanes, c.start);
            let x1 = time_to_x(&v, lanes, c.end());
            let b = bands.row(row, c.id);
            let cr = clip_rect(b.top(), b.height(), x0, x1);
            if !cr.expand(4.0).contains(pp) || cr.width() < 24.0 || cr.height() < 34.0 {
                continue;
            }
            if stretch_on {
                for left in [true, false] {
                    if stretch_handle(cr, left).expand(2.0).contains(pp) {
                        return Some((ti, c.id, Handle::Stretch(left)));
                    }
                }
            }
            let fi = fade_handle(cr, time_to_x(&v, lanes, c.start + c.fade_in));
            let fo = fade_handle(cr, time_to_x(&v, lanes, c.end() - c.fade_out));
            let (on_in, on_out) = (fi.expand(3.0).contains(pp), fo.expand(3.0).contains(pp));
            // Where the two handles meet (a fade across the whole clip),
            // the one with length: an empty fade there has no room to grow.
            if on_in && on_out {
                return Some((ti, c.id, Handle::Fade(c.fade_in >= c.fade_out)));
            }
            if on_in {
                return Some((ti, c.id, Handle::Fade(true)));
            }
            if on_out {
                return Some((ti, c.id, Handle::Fade(false)));
            }
            if gain_handle(cr).expand(2.0).contains(pp) {
                return Some((ti, c.id, Handle::Gain));
            }
            if cr.contains(pp) {
                return None;
            }
        }
        None
    };
    // A hidden edge (a lower clip's end or start under a clip on top)
    // under a point in the lower part of a lane, below the fade handles:
    // (track index, the edge). The top clip's own edges come first.
    let hidden_at = |st: &State, pp: egui::Pos2| -> Option<(usize, crate::overlap::HiddenEdge)> {
        if st.tool != Tool::Move || !lanes.contains(pp) {
            return None;
        }
        let ti = track_at(st, lanes.top(), scroll, pp.y)?;
        if st.unfolded(ti) {
            return None;
        }
        let row_top = lanes.top() - scroll
            + st.session.tracks[..ti]
                .iter()
                .map(|t| t.height)
                .sum::<f32>();
        let tr = &st.session.tracks[ti];
        let body_top = row_top + 2.0;
        let low = if tr.height - 4.0 >= 34.0 {
            body_top + 28.0
        } else {
            body_top + 15.0
        };
        if pp.y < low || pp.y > row_top + tr.height - 2.0 {
            return None;
        }
        let edges = crate::overlap::hidden_edges(&tr.clips);
        crate::overlap::hidden_edge_near(&edges, pp.x, 5.0, |t| time_to_x(&v, lanes, t))
            .map(|e| (ti, e))
    };

    // Right-click: remember where, select what is there; the menu opens
    // from the lanes' response below.
    if resp.secondary_clicked() {
        if let Some(pp) = resp
            .interact_pointer_pos()
            .filter(|pp| lanes.contains(*pp) || headers.contains(*pp))
        {
            let t = x_to_time(&v, lanes, pp.x).max(0.0);
            let track = track_at(st, lanes.top(), scroll, pp.y);
            // Which half of the track: new tracks go above or below it.
            let below = track.is_some_and(|ti| {
                let top_y = lanes.top() - scroll
                    + st.session.tracks[..ti]
                        .iter()
                        .map(|t| t.height)
                        .sum::<f32>();
                pp.y > top_y + st.session.tracks[ti].height / 2.0
            });
            let mut at = crate::lane_menu::MenuAt {
                below,
                t,
                track,
                clip: None,
                fade: None,
            };
            if let Some((_, id, Handle::Fade(fin))) = handle_at(st, pp) {
                at.fade = Some((id, fin));
            } else if let Some((_, id, _, _)) = hit(st, pp) {
                at.clip = Some(id);
                st.selected_clip = Some(id);
            }
            if let Some(ti) = track {
                st.selected_track = Some(st.session.tracks[ti].id);
            }
            drag.menu = at;
        }
    }

    // MIDI clips: (track index, clip id) under a point.
    let tempo = st.session.tempo.clone();
    let hit_midi = |st: &State, pp: egui::Pos2| -> Option<(usize, ClipId)> {
        let ti = track_at(st, lanes.top(), scroll, pp.y)?;
        let t = tempo.beats(x_to_time(&v, lanes, pp.x));
        st.session.tracks[ti]
            .midi
            .iter()
            .rev()
            .find(|c| t >= c.start && t <= c.end_beats(&tempo))
            .map(|c| (ti, c.id))
    };
    // The Move tool's grips also work under the Razor.
    let grips = |st: &State| matches!(st.tool, Tool::Move | Tool::Razor);
    // A MIDI clip's stretch handle under a point (Stretch Handles on).
    let midi_stretch_at = |st: &State, pp: egui::Pos2| -> Option<(usize, ClipId, bool)> {
        if !stretch_on || !grips(st) {
            return None;
        }
        let ti = track_at(st, lanes.top(), scroll, pp.y)?;
        let row_top = lanes.top() - scroll
            + st.session.tracks[..ti]
                .iter()
                .map(|t| t.height)
                .sum::<f32>();
        let tr = &st.session.tracks[ti];
        for c in tr.midi.iter().rev() {
            let x0 = time_to_x(&v, lanes, tempo.secs(c.start));
            let x1 = time_to_x(&v, lanes, c.end_secs(&tempo));
            let cr = clip_rect(row_top, tr.height, x0, x1);
            if cr.width() < 24.0 || cr.height() < 34.0 || !cr.expand(4.0).contains(pp) {
                continue;
            }
            for left in [true, false] {
                if stretch_handle(cr, left).expand(2.0).contains(pp) {
                    return Some((ti, c.id, left));
                }
            }
        }
        None
    };
    // A MIDI clip's edge under a point: within 6 px inside it, not on a
    // stretch handle.
    let midi_edge_at = |st: &State, pp: egui::Pos2| -> Option<(usize, ClipId, bool)> {
        if !grips(st) || midi_stretch_at(st, pp).is_some() {
            return None;
        }
        let ti = track_at(st, lanes.top(), scroll, pp.y)?;
        let tr = &st.session.tracks[ti];
        for c in tr.midi.iter().rev() {
            let x0 = time_to_x(&v, lanes, tempo.secs(c.start));
            let x1 = time_to_x(&v, lanes, c.end_secs(&tempo));
            if pp.x < x0 - 1.0 || pp.x > x1 + 1.0 || x1 - x0 < 14.0 {
                continue;
            }
            if pp.x - x0 < 6.0 {
                return Some((ti, c.id, true));
            }
            if x1 - pp.x < 6.0 {
                return Some((ti, c.id, false));
            }
            return None;
        }
        None
    };

    // The tool a press at `pp` works as. The razor cuts only in a clip's
    // body: on its title bar, an edge, or a fade, gain or stretch handle
    // it picks, trims and drags as the Move tool does.
    let tool_at = |st: &State, pp: egui::Pos2| -> Tool {
        if st.tool != Tool::Razor {
            return st.tool;
        }
        let on_edge = matches!(hit(st, pp), Some((_, _, true, _)) | Some((_, _, _, true)));
        let on_midi = midi_stretch_at(st, pp).is_some()
            || midi_edge_at(st, pp).is_some()
            || hit_midi(st, pp).is_some_and(|(ti, _)| pp.y < row_of(st, ti).top() + 17.0);
        if on_title(st, pp) || on_edge || on_midi || handle_at(st, pp).is_some() {
            Tool::Move
        } else {
            Tool::Razor
        }
    };
    if resp.double_clicked() {
        if let Some(pp) = resp.interact_pointer_pos() {
            if let Some((_, id, h @ (Handle::Fade(_) | Handle::Gain))) = handle_at(st, pp) {
                reset_handle(st, id, h);
            } else if let Some((_, id)) = hit_midi(st, pp) {
                // Two quick cuts with the Razor are not a double-click.
                if tool_at(st, pp) != Tool::Razor {
                    st.piano_clip = Some(id);
                    st.want_piano = true;
                }
            } else if let Some((_, id, false, false)) = (st.tool != Tool::Razor
                && lanes.contains(pp)
                && handle_at(st, pp).is_none()
                && hidden_at(st, pp).is_none())
            .then(|| hit(st, pp))
            .flatten()
            {
                let media = st
                    .session
                    .find_clip(id)
                    .map(|(ti, ci)| st.session.tracks[ti].clips[ci].media);
                match media.filter(|m| st.session.linked.contains_key(m)) {
                    Some(m) => crate::linked::open(st, m),
                    None => open_clip_source(st, id),
                }
            } else if let Some(ti) = track_at(st, lanes.top(), scroll, pp.y) {
                if st.session.tracks[ti].kind == af2_core::TrackKind::Midi && lanes.contains(pp) {
                    let b = tempo.bar_floor(tempo.beats(x_to_time(&v, lanes, pp.x)).max(0.0));
                    let id = st.session.tracks[ti].id;
                    crate::pianoroll::new_clip(st, id, b);
                }
            }
        }
    }

    // Pointer. A drag only begins once the pointer has moved a few
    // pixels, so what was grabbed is found where the button went down.
    if let Some(pp_now) = resp.interact_pointer_pos() {
        let pp = if resp.drag_started_by(egui::PointerButton::Primary) {
            ui.input(|i| i.pointer.press_origin()).unwrap_or(pp_now)
        } else {
            pp_now
        };
        if resp.drag_started_by(egui::PointerButton::Primary)
            && lanes.contains(pp)
            && tool_at(st, pp) == Tool::Move
            && on_edge.is_none()
        {
            if let Some((ti, id, left)) = midi_stretch_at(st, pp) {
                st.selected_clip = Some(id);
                st.selected_track = Some(st.session.tracks[ti].id);
                drag.before = Some(st.session.clone());
                drag.kind = Some(DragKind::StretchMidi { clip: id, left });
            } else if let Some((ti, id, left)) = midi_edge_at(st, pp) {
                st.selected_clip = Some(id);
                st.selected_track = Some(st.session.tracks[ti].id);
                drag.before = Some(st.session.clone());
                drag.kind = Some(DragKind::TrimMidi { clip: id, left });
            } else if let Some((ti, id)) = hit_midi(st, pp) {
                // With the other selected clips, across tracks too; Alt
                // copies.
                st.selected_clip = Some(id);
                st.selected_track = Some(st.session.tracks[ti].id);
                let mut before = st.session.clone();
                let alt = ui.input(|i| i.modifiers.alt);
                let sel = crate::clip_ops::selected(st);
                if let Some(g) = crate::clip_ops::GroupDrag::begin(&mut before, sel, alt) {
                    let grab = x_to_time(&v, lanes, pp.x) - g.start0;
                    drag.group = Some(g);
                    drag.kind = Some(DragKind::MoveGroup { grab });
                    drag.before = Some(before);
                }
            }
        }
        if resp.drag_started_by(egui::PointerButton::Primary)
            && lanes.contains(pp)
            && drag.kind.is_none()
        {
            let t = x_to_time(&v, lanes, pp.x).max(0.0);
            let tool = tool_at(st, pp);
            let handle = (tool == Tool::Move).then(|| handle_at(st, pp)).flatten();
            let hidden = hidden_at(st, pp);
            let locked = |st: &State, id: ClipId| {
                st.session
                    .find_clip(id)
                    .is_some_and(|(ti, ci)| st.session.tracks[ti].clips[ci].props.locked)
            };
            let kind = match (tool, hit(st, pp)) {
                _ if handle.is_some() => {
                    let (ti, id, h) = handle.unwrap();
                    st.selected_clip = Some(id);
                    st.selected_track = Some(st.session.tracks[ti].id);
                    let (cti, ci) = st.session.find_clip(id).unwrap();
                    let c = &st.session.tracks[cti].clips[ci];
                    match h {
                        Handle::Fade(fade_in) => Some(DragKind::Fade {
                            clip: id,
                            fade_in,
                            y0: pp.y,
                            skew0: if fade_in {
                                c.props.fade_in_skew
                            } else {
                                c.props.fade_out_skew
                            },
                            partner: if st.prefs.link_crossfades {
                                crate::overlap::crossfade_partner(
                                    &st.session.tracks[cti].clips,
                                    id,
                                    fade_in,
                                )
                            } else {
                                None
                            },
                        }),
                        Handle::Gain => Some(DragKind::Gain {
                            clip: id,
                            p0: pp,
                            db0: c.gain_db,
                        }),
                        Handle::Stretch(_) if c.props.locked => None,
                        Handle::Stretch(left) => Some(DragKind::Stretch { clip: id, left }),
                    }
                }
                // On a selection edge: drag that edge, the other stays.
                (Tool::Move | Tool::TimeSelect, _) if on_edge.is_some() => {
                    on_edge.map(|(_, other)| DragKind::Select { anchor: other })
                }
                // A lower clip's hidden edge, low in the lane: trims it
                // (the top clip's own edges come first).
                (Tool::Move, h) if hidden.is_some() && !h.is_some_and(|h| h.2 || h.3) => {
                    let (ti, e) = hidden.unwrap();
                    st.selected_clip = Some(e.clip);
                    st.selected_track = Some(st.session.tracks[ti].id);
                    if locked(st, e.clip) {
                        st.toast(tr(
                            "This clip's position is locked (right-click > Unlock Position).",
                        ));
                        None
                    } else if e.end {
                        Some(DragKind::TrimRight { clip: e.clip })
                    } else {
                        Some(DragKind::TrimLeft { clip: e.clip })
                    }
                }
                (Tool::Move, Some((ti, id, _, _))) if locked(st, id) => {
                    st.selected_clip = Some(id);
                    st.selected_track = Some(st.session.tracks[ti].id);
                    st.toast(tr(
                        "This clip's position is locked (right-click > Unlock Position).",
                    ));
                    None
                }
                (Tool::Move, Some((ti, id, l, r))) => {
                    st.selected_clip = Some(id);
                    st.selected_track = Some(st.session.tracks[ti].id);
                    let (cti, ci) = st.session.find_clip(id).unwrap();
                    let clip = &st.session.tracks[cti].clips[ci];
                    let alt = ui.input(|i| i.modifiers.alt);
                    Some(if l {
                        DragKind::TrimLeft { clip: id }
                    } else if r {
                        DragKind::TrimRight { clip: id }
                    } else if alt || crate::clip_ops::selected(st).len() > 1 {
                        // Several clips together, or a copy (Alt).
                        DragKind::MoveGroup {
                            grab: t - clip.start,
                        }
                    } else {
                        DragKind::Move {
                            clip: id,
                            grab: t - clip.start,
                        }
                    })
                }
                // A press that moved before letting go still cuts, where
                // it went down (a click cuts on release, below); the clip
                // stays put.
                (Tool::Razor, Some((_, id, _, _))) => {
                    razor_cut(st, id, t);
                    None
                }
                (Tool::Razor, _) => {
                    if let Some((_, id)) = hit_midi(st, pp) {
                        razor_cut(st, id, t);
                    }
                    None
                }
                // The Move tool selects clips with a box; time is the
                // Time Selection tool's.
                (Tool::Move, None) => {
                    let add = ui.input(|i| i.modifiers.command || i.modifiers.ctrl || i.modifiers.shift);
                    drag.marquee_base = if add {
                        crate::clip_ops::selected(st)
                    } else {
                        Vec::new()
                    };
                    // A box drawn elsewhere leaves the time selection.
                    st.session_sel = None;
                    Some(DragKind::Marquee {
                        t0: t,
                        y0: pp.y - lanes.top() + scroll,
                    })
                }
                _ => Some(DragKind::Select {
                    anchor: snapped(st, pp.x),
                }),
            };
            if kind.is_some() {
                drag.before = Some(st.session.clone());
            }
            if let (Some(DragKind::MoveGroup { .. }), Some(before)) = (kind, drag.before.as_mut()) {
                let alt = ui.input(|i| i.modifiers.alt);
                drag.group =
                    crate::clip_ops::GroupDrag::begin(before, crate::clip_ops::selected(st), alt);
            }
            drag.tucked.clear();
            if let Some(DragKind::Move { clip, .. }) = kind {
                if let Some((ti, _)) = st.session.find_clip(clip) {
                    drag.tucked = crate::overlap::tucked_under(&st.session.tracks[ti].clips, clip);
                }
            }
            drag.kind = kind;
        }
        if resp.dragged_by(egui::PointerButton::Primary) {
            let pp = pp_now;
            let t = x_to_time(&v, lanes, pp.x).max(0.0);
            drag.snap_line = None;
            match drag.kind {
                Some(DragKind::Move { clip, grab }) => {
                    let target = track_at(st, lanes.top(), scroll, pp.y);
                    if let Some((ti, ci)) = st.session.find_clip(clip) {
                        let mut new_start = (t - grab).max(0.0);
                        // The nearer of its start or end snaps, within 8 px.
                        let len = st.session.tracks[ti].clips[ci].length;
                        let edges = snap_edges(st, clip, &marker_times);
                        let tol = crate::ruler::reach(st, 8.0) as f64 * v.len / lanes.width() as f64;
                        let a = snap_time(st, new_start, &edges, tol, &v, lanes);
                        let b = snap_time(st, new_start + len, &edges, tol, &v, lanes);
                        match (a, b) {
                            (Some(x), Some(y))
                                if (x - new_start).abs() <= (y - new_start - len).abs() =>
                            {
                                new_start = x;
                                drag.snap_line = Some(x);
                            }
                            (_, Some(y)) => {
                                new_start = y - len;
                                drag.snap_line = Some(y);
                            }
                            (Some(x), None) => {
                                new_start = x;
                                drag.snap_line = Some(x);
                            }
                            (None, None) => {}
                        }
                        st.session.tracks[ti].clips[ci].start = new_start.max(0.0);
                        if let Some(to) = target.filter(|&to| to != ti) {
                            let c = st.session.tracks[ti].clips.remove(ci);
                            st.session.tracks[to].clips.push(c);
                            st.selected_track = Some(st.session.tracks[to].id);
                        }
                        // On top of what it now overlaps, unless it was
                        // tucked under it; then the automatic crossfades,
                        // from where the drag began.
                        if let Some((ti, _)) = st.session.find_clip(clip) {
                            if st.unfolded(ti) {
                                // Unfolded: the band under the pointer is
                                // the layer it goes to.
                                let row = row_of(st, ti);
                                let n = crate::layers::count(&st.session.tracks[ti].clips);
                                let to = crate::layers::layer_at(row.top(), row.height(), n, pp.y);
                                crate::layers::move_to_layer(&mut st.session.tracks[ti].clips, clip, to);
                            } else {
                                let clips = &mut st.session.tracks[ti].clips;
                                crate::overlap::prune_tucked(clips, clip, &mut drag.tucked);
                                crate::overlap::restack(clips, clip, &drag.tucked);
                            }
                        }
                        if st.prefs.auto_crossfade {
                            if let Some(before) = &drag.before {
                                crate::overlap::auto_crossfade_drag(&mut st.session, before, clip);
                            }
                        }
                        st.session_version += 1;
                    }
                }
                Some(DragKind::TrimLeft { clip }) | Some(DragKind::TrimRight { clip }) => {
                    let left = matches!(drag.kind, Some(DragKind::TrimLeft { .. }));
                    let edges = snap_edges(st, clip, &marker_times);
                    let tol = crate::ruler::reach(st, 8.0) as f64 * v.len / lanes.width() as f64;
                    let t = match snap_time(st, t, &edges, tol, &v, lanes) {
                        Some(x) => {
                            drag.snap_line = Some(x);
                            x
                        }
                        None => t,
                    };
                    // The grabbed clip's edge goes to `t`. Every other
                    // selected clip's same edge waits until the dragged
                    // edge passes it, then goes with it (as Audition does),
                    // each as far as its own audio allows, from where it
                    // was when the drag began.
                    let mut ids = crate::clip_ops::selected(st);
                    if !ids.contains(&clip) {
                        ids = vec![clip];
                    }
                    // Each clip as it was when the drag began, and its edge.
                    let plan: Vec<(ClipId, f64, af2_core::Clip)> = {
                        let b = drag.before.as_ref().unwrap_or(&st.session);
                        ids.iter()
                            .filter_map(|&id| {
                                let (ti, ci) = b.find_clip(id)?;
                                let c = b.tracks[ti].clips[ci].clone();
                                if id != clip && c.props.locked {
                                    return None;
                                }
                                let edge = if left { c.start } else { c.end() };
                                Some((id, edge, c))
                            })
                            .collect()
                    };
                    let Some(grab_edge) = plan.iter().find(|p| p.0 == clip).map(|p| p.1) else {
                        return;
                    };
                    let outward = if left { t < grab_edge } else { t > grab_edge };
                    for (id, edge, from) in plan {
                        let to = if id == clip {
                            t
                        } else if outward == left {
                            edge.min(t)
                        } else {
                            edge.max(t)
                        };
                        trim_clip_edge(st, id, &from, to, left);
                        if st.prefs.auto_crossfade {
                            if let Some(before) = &drag.before {
                                crate::overlap::auto_crossfade_drag(&mut st.session, before, id);
                            }
                        }
                    }
                    st.session_version += 1;
                }
                Some(DragKind::Fade {
                    clip,
                    fade_in,
                    y0,
                    skew0,
                    partner,
                }) => {
                    if let Some((ti, ci)) = st.session.find_clip(clip) {
                        let c = &mut st.session.tracks[ti].clips[ci];
                        let skew = (skew0 + (y0 - pp.y) * 1.0).clamp(-100.0, 100.0);
                        let skew = if skew.abs() < 4.0 { 0.0 } else { skew };
                        if fade_in {
                            c.fade_in = (t - c.start).clamp(0.0, c.length - c.fade_out);
                            c.props.fade_in_skew = skew;
                        } else {
                            c.fade_out = (c.end() - t).clamp(0.0, c.length - c.fade_in);
                            c.props.fade_out_skew = skew;
                        }
                        // The clip under a crossfade follows the handle: its
                        // edge moves to where the fade now ends (as far as
                        // its audio reaches), and both fades cover the overlap.
                        let under = partner.and_then(|p| {
                            drag.before.as_ref()?.find_clip(p).map(|(a, b)| {
                                drag.before.as_ref().unwrap().tracks[a].clips[b].clone()
                            })
                        });
                        if let Some(from) = under {
                            let (start, end, fi, fo) = {
                                let c = &st.session.tracks[ti].clips[ci];
                                (c.start, c.end(), c.fade_in, c.fade_out)
                            };
                            if fade_in {
                                trim_clip_edge(st, from.id, &from, start + fi, false);
                            } else {
                                trim_clip_edge(st, from.id, &from, end - fo, true);
                            }
                            if let Some((pti, pci)) = st.session.find_clip(from.id) {
                                let (ps, pe) = {
                                    let q = &st.session.tracks[pti].clips[pci];
                                    (q.start, q.end())
                                };
                                let over = if fade_in { pe - start } else { end - ps }.max(0.0);
                                let c = &mut st.session.tracks[ti].clips[ci];
                                if fade_in {
                                    c.fade_in = over.min(c.length - c.fade_out).max(0.0);
                                } else {
                                    c.fade_out = over.min(c.length - c.fade_in).max(0.0);
                                }
                                let q = &mut st.session.tracks[pti].clips[pci];
                                if fade_in {
                                    q.fade_out = over.min(q.length - q.fade_in).max(0.0);
                                } else {
                                    q.fade_in = over.min(q.length - q.fade_out).max(0.0);
                                }
                            }
                        }
                        // The other half of a linked crossfade bends the
                        // opposite way.
                        if let Some((pti, pci)) = partner.and_then(|p| st.session.find_clip(p)) {
                            let p = &mut st.session.tracks[pti].clips[pci];
                            let mirrored = if skew == 0.0 { 0.0 } else { -skew };
                            if fade_in {
                                p.props.fade_out_skew = mirrored;
                            } else {
                                p.props.fade_in_skew = mirrored;
                            }
                        }
                        // Every other selected clip takes the same fade
                        // length and bend (as Audition does), each as long
                        // as it has room for.
                        let (len, sk) = st.session.find_clip(clip).map_or((0.0, skew), |(ti, ci)| {
                            let c = &st.session.tracks[ti].clips[ci];
                            (if fade_in { c.fade_in } else { c.fade_out }, skew)
                        });
                        let sel = crate::clip_ops::selected(st);
                        if sel.len() > 1 && sel.contains(&clip) {
                            for id in sel {
                                if id == clip || Some(id) == partner {
                                    continue;
                                }
                                if let Some((ti, ci)) = st.session.find_clip(id) {
                                    let c = &mut st.session.tracks[ti].clips[ci];
                                    if fade_in {
                                        c.fade_in = len.min(c.length - c.fade_out).max(0.0);
                                        c.props.fade_in_skew = sk;
                                    } else {
                                        c.fade_out = len.min(c.length - c.fade_in).max(0.0);
                                        c.props.fade_out_skew = sk;
                                    }
                                }
                            }
                        }
                        st.session_version += 1;
                    }
                }
                Some(DragKind::Gain { clip, p0, db0 }) => {
                    if let Some((ti, ci)) = st.session.find_clip(clip) {
                        let fine = ui.input(|i| i.modifiers.shift);
                        let px = (pp.x - p0.x) + (p0.y - pp.y);
                        let db = (db0 + px * if fine { 0.02 } else { 0.1 }).clamp(-96.0, 24.0);
                        st.session.tracks[ti].clips[ci].gain_db = (db * 10.0).round() / 10.0;
                        st.session_version += 1;
                    }
                }
                Some(DragKind::Stretch { clip, left }) => {
                    if let Some((ti, ci)) = st.session.find_clip(clip) {
                        let c = &mut st.session.tracks[ti].clips[ci];
                        let src = c.length / c.props.stretch.applied_ratio();
                        let end = c.end();
                        let new_len = if left { end - t } else { t - c.start };
                        let new_len = new_len.clamp(src * 0.25, src * 4.0);
                        if c.props.stretch.mode == af2_core::StretchMode::Off {
                            c.props.stretch.mode = af2_core::StretchMode::Live;
                        }
                        c.props.stretch.ratio = new_len / src;
                        if left {
                            c.start = (end - new_len).max(0.0);
                        }
                        // The clip's lanes stretch with it.
                        c.scale_lanes(new_len / c.length);
                        c.length = new_len;
                        c.fade_in = c.fade_in.min(c.length);
                        c.fade_out = c.fade_out.min(c.length - c.fade_in);
                        st.session_version += 1;
                    }
                }
                Some(DragKind::Marquee { t0, y0 }) => {
                    let y = pp.y - lanes.top() + drag.scroll_y;
                    let mut ids = drag.marquee_base.clone();
                    for id in clips_in_box(st, t0, t, y0, y) {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                    if let Some(&first) = ids.first() {
                        if let Some(ti) = st
                            .session
                            .find_clip(first)
                            .map(|p| p.0)
                            .or(st.session.find_midi(first).map(|p| p.0))
                        {
                            st.selected_track = Some(st.session.tracks[ti].id);
                        }
                    }
                    crate::clip_ops::select(st, ids);
                    let x0 = time_to_x(&v, lanes, t0);
                    let sy0 = y0 + lanes.top() - drag.scroll_y;
                    drag.marquee = Some(Rect::from_two_pos(pos2(x0, sy0), pp));
                }
                Some(DragKind::Select { anchor }) => {
                    let t = snapped(st, pp.x);
                    st.session_sel = Some((anchor.min(t), anchor.max(t)));
                    st.session_cursor = anchor.min(t);
                }
                Some(DragKind::StretchMidi { clip, left }) => {
                    if let Some((ti, ci)) = st.session.find_midi(clip) {
                        st.session.tracks[ti].midi[ci].stretch_edge(left, tempo.beats(t), &tempo);
                        st.session_version += 1;
                    }
                }
                Some(DragKind::TrimMidi { clip, left }) => {
                    if let Some((ti, ci)) = st.session.find_midi(clip) {
                        // Edges land on whole beats, as MIDI clips move.
                        let b = tempo.beats(t).round().max(0.0);
                        let c = &mut st.session.tracks[ti].midi[ci];
                        trim_midi(c, left, b, &tempo);
                        drag.snap_line = Some(tempo.secs(b));
                        st.session_version += 1;
                    }
                }
                Some(DragKind::MoveGroup { grab }) => {
                    if let (Some(g), Some(before)) = (drag.group.as_ref(), drag.before.as_ref()) {
                        let mut new_start = (t - grab).max(0.0);
                        // An audio clip grabbed: its start or end snaps
                        // to what stays put, within 8 px (MIDI clips land
                        // on whole beats).
                        if let Some((ti, ci)) = before.find_clip(g.ids[0]) {
                            let len = before.tracks[ti].clips[ci].length;
                            let mut edges = vec![0.0, st.session_cursor];
                            edges.extend_from_slice(&marker_times);
                            for tr in &before.tracks {
                                for c in tr.clips.iter().filter(|c| !g.ids.contains(&c.id)) {
                                    edges.push(c.start);
                                    edges.push(c.end());
                                }
                            }
                            let tol = crate::ruler::reach(st, 8.0) as f64 * v.len / lanes.width() as f64;
                            let a = snap_time(st, new_start, &edges, tol, &v, lanes);
                            let b = snap_time(st, new_start + len, &edges, tol, &v, lanes);
                            match (a, b) {
                                (Some(x), Some(y))
                                    if (x - new_start).abs() <= (y - new_start - len).abs() =>
                                {
                                    new_start = x;
                                    drag.snap_line = Some(x);
                                }
                                (_, Some(y)) => {
                                    new_start = y - len;
                                    drag.snap_line = Some(y);
                                }
                                (Some(x), None) => {
                                    new_start = x;
                                    drag.snap_line = Some(x);
                                }
                                (None, None) => {}
                            }
                        }
                        // The track under the pointer, or rows past the
                        // last one (new tracks).
                        let mut top = lanes.top() - scroll;
                        let mut row = None;
                        for (i, tr) in before.tracks.iter().enumerate() {
                            if pp.y < top + tr.height {
                                row = Some(i);
                                break;
                            }
                            top += tr.height;
                        }
                        let row = row.unwrap_or_else(|| {
                            let h = before.tracks.last().map_or(90.0, |t| t.height).max(20.0);
                            before.tracks.len() + ((pp.y - top) / h).max(0.0) as usize
                        });
                        crate::clip_ops::drag_to(st, before, g, new_start.max(0.0), row);
                    }
                }
                None => {}
            }
        }
    }
    st.clip_drag_held = matches!(drag.kind, Some(DragKind::Move { .. } | DragKind::MoveGroup { .. }))
        && !resp.drag_stopped()
        && ui.input(|i| i.pointer.primary_down());
    if resp.drag_stopped() {
        drag.snap_line = None;
        drag.marquee = None;
        // A click that moved a pixel or two (read as a drag) leaves no
        // sliver of a selection behind: it clears like a click.
        if matches!(drag.kind, Some(DragKind::Select { .. })) {
            if let Some((a, b)) = st.session_sel {
                let w = time_to_x(&v, lanes, b) - time_to_x(&v, lanes, a);
                if w < 3.0 {
                    st.session_sel = None;
                }
            }
        }
        if let (Some(kind), Some(before)) = (drag.kind.take(), drag.before.take()) {
            if before != st.session && !matches!(kind, DragKind::Select { .. }) {
                let label = match kind {
                    DragKind::Move { .. } => crate::i18n::mark("Move clip"),
                    DragKind::TrimLeft { .. } | DragKind::TrimRight { .. } => {
                        crate::i18n::mark("Trim clip")
                    }
                    DragKind::Select { .. } | DragKind::Marquee { .. } => "Select",
                    DragKind::MoveGroup { .. } => {
                        let g = drag.group.as_ref();
                        let n = g.map_or(1, |g| g.ids.len());
                        match (g.is_some_and(|g| g.copies.is_some()), n > 1) {
                            (true, true) => crate::i18n::mark("Copy clips"),
                            (true, false) => crate::i18n::mark("Copy clip"),
                            (false, true) => crate::i18n::mark("Move clips"),
                            (false, false) => crate::i18n::mark("Move clip"),
                        }
                    }
                    DragKind::TrimMidi { .. } => crate::i18n::mark("Trim MIDI clip"),
                    DragKind::Fade { .. } => crate::i18n::mark("Fade"),
                    DragKind::Gain { .. } => "Clip gain",
                    DragKind::Stretch { .. } => "Stretch clip",
                    DragKind::StretchMidi { .. } => "Stretch MIDI clip",
                };
                st.commit_session(label, before);
            }
        }
    }
    if resp.clicked() {
        let ctrl_click = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        if let Some(pp) = resp.interact_pointer_pos() {
            // A click on a selection edge keeps the selection. While
            // playing, a click in the lanes leaves the playhead alone.
            if lanes.contains(pp) && on_edge.is_none() {
                let t = x_to_time(&v, lanes, pp.x).max(0.0);
                match (tool_at(st, pp), hit(st, pp)) {
                    (Tool::Razor, Some((_, id, _, _))) => {
                        razor_cut(st, id, t);
                    }
                    (Tool::Razor, None) if hit_midi(st, pp).is_some() => {
                        let (_, id) = hit_midi(st, pp).unwrap();
                        razor_cut(st, id, t);
                    }
                    (_, Some((ti, id, _, _))) if lanes.contains(pp) && ctrl_click => {
                        // Ctrl+click adds the clip to the selection or
                        // takes it away.
                        crate::clip_ops::toggle(st, id);
                        st.selected_track = Some(st.session.tracks[ti].id);
                    }
                    (_, Some((ti, id, _, _))) if lanes.contains(pp) => {
                        st.selected_clip = Some(id);
                        st.clip_sel.clear();
                        // Clicking away from the time selection, on a
                        // clip, clears it too.
                        st.session_sel = None;
                        st.selected_track = Some(st.session.tracks[ti].id);
                        if !playing {
                            st.set_cursor(t);
                        }
                    }
                    _ => {
                        // A MIDI clip is selected by a click too (its
                        // Properties then show); Ctrl+click adds it to
                        // the selection or takes it away.
                        let m = hit_midi(st, pp).map(|(_, id)| id);
                        match m {
                            Some(id) if ctrl_click => crate::clip_ops::toggle(st, id),
                            _ => {
                                st.selected_clip = m;
                                st.clip_sel.clear();
                            }
                        }
                        st.session_sel = None;
                        if !playing {
                            st.set_cursor(t);
                        }
                        if let Some(ti) = track_at(st, lanes.top(), scroll, pp.y) {
                            st.selected_track = Some(st.session.tracks[ti].id);
                        }
                    }
                }
            }
        }
    }
    let hover_handle = resp
        .hover_pos()
        .filter(|hp| tool_at(st, *hp) == Tool::Move)
        .and_then(|hp| handle_at(st, hp));
    let hover_midi_stretch = resp.hover_pos().and_then(|hp| midi_stretch_at(st, hp));
    if let Some(hp) = resp.hover_pos() {
        let icon = match (tool_at(st, hp), hit(st, hp)) {
            _ if hover_midi_stretch.is_some() => egui::CursorIcon::ResizeHorizontal,
            _ if midi_edge_at(st, hp).is_some() => egui::CursorIcon::ResizeHorizontal,
            _ if hover_handle.is_some() => match hover_handle.unwrap().2 {
                Handle::Fade(_) => egui::CursorIcon::Move,
                Handle::Gain => egui::CursorIcon::ResizeVertical,
                Handle::Stretch(_) => egui::CursorIcon::ResizeHorizontal,
            },
            (Tool::Razor, _) => egui::CursorIcon::None,
            _ if on_edge.is_some() => egui::CursorIcon::ResizeHorizontal,
            _ if hidden_at(st, hp).is_some() => egui::CursorIcon::ResizeHorizontal,
            (Tool::Move, Some((_, _, true, _))) | (Tool::Move, Some((_, _, _, true))) => {
                egui::CursorIcon::ResizeHorizontal
            }
            (Tool::Move, Some(_)) => egui::CursorIcon::Grab,
            (Tool::Move, None) => egui::CursorIcon::Default,
            _ => egui::CursorIcon::Text,
        };
        if lanes.contains(hp) {
            ui.ctx().set_cursor_icon(icon);
            if icon == egui::CursorIcon::None {
                let midi = hit_midi(st, hp).and_then(|(ti, id)| {
                    let (_, ci) = st.session.find_midi(id)?;
                    let c = &st.session.tracks[ti].midi[ci];
                    let b = row_of(st, ti);
                    Some(clip_rect(
                        b.top(),
                        b.height(),
                        time_to_x(&v, lanes, tempo.secs(c.start)),
                        time_to_x(&v, lanes, c.end_secs(&tempo)),
                    ))
                });
                draw_razor(ui, st, hp, midi.or_else(|| hit(st, hp).and_then(|(ti, id, _, _)| {
                    let (_, ci) = st.session.find_clip(id)?;
                    let c = &st.session.tracks[ti].clips[ci];
                    let b = bands.row(row_of(st, ti), id);
                    Some(clip_rect(
                        b.top(),
                        b.height(),
                        time_to_x(&v, lanes, c.start),
                        time_to_x(&v, lanes, c.end()),
                    ))
                })));
            }
        }
    }
    // The clip-gain readout while it is dragged.
    if let Some(DragKind::Gain { clip, .. }) = drag.kind {
        if let (Some((ti, ci)), Some(hp)) =
            (st.session.find_clip(clip), resp.interact_pointer_pos())
        {
            let db = st.session.tracks[ti].clips[ci].gain_db;
            egui::show_tooltip_at(
                ui.ctx(),
                ui.layer_id(),
                ui.id().with("af2-gain-tip"),
                hp + vec2(14.0, -18.0),
                |ui| {
                    ui.label(format!("{db:+.1} dB"));
                },
            );
        }
    }
    let menu_at = drag.menu;
    resp.context_menu(|ui| crate::lane_menu::show(ui, st, menu_at));

    // Drawing.
    let tc = st.time_ctx();
    crate::ruler::draw_ruler(&p, ruler, &v, &th, &st.session.markers, &tc);
    crate::overview::draw(&p, st, overview, full_btn, &th);
    if st.session.tempo.metronome
        || st.session.tempo.has_changes()
        || st
            .session
            .tracks
            .iter()
            .any(|t| t.kind == af2_core::TrackKind::Midi)
    {
        crate::tempo::draw_grid(
            &ui.painter_at(ruler),
            Some(ruler),
            ruler,
            &tempo,
            &|t| time_to_x(&v, ruler, t),
            &|x| x_to_time(&v, ruler, x),
            &th,
        );
    }
    crate::tempo::draw_markers(
        &ui.painter_at(ruler),
        ruler,
        &tempo,
        &|t| time_to_x(&v, ruler, t),
        &th,
        st.tempo_ui.hot,
    );
    let corner = Rect::from_min_max(rect.min, pos2(ruler.left(), ruler.bottom()));
    p.rect_filled(corner, Rounding::ZERO, c(th.panel));
    p.line_segment(
        [corner.left_bottom(), corner.right_bottom()],
        Stroke::new(1.0_f32, c(th.border)),
    );
    crate::track_views::strip(ui, st, corner);
    if metro_h > 0.0 {
        let mlane = Rect::from_min_max(
            pos2(lanes.left(), metro.top()),
            pos2(lanes.right(), metro.bottom()),
        );
        crate::track_views::metronome_lane(
            &ui.painter_at(mlane),
            st,
            mlane,
            &|t| time_to_x(&v, lanes, t),
            &|x| x_to_time(&v, lanes, x),
        );
        let mhead = Rect::from_min_max(metro.min, pos2(lanes.left(), metro.bottom()));
        p.rect_filled(mhead, Rounding::ZERO, c(th.panel));
        p.rect_filled(
            Rect::from_min_size(mhead.min, vec2(4.0, mhead.height())),
            Rounding::ZERO,
            c(th.accent),
        );
        p.line_segment(
            [mhead.left_bottom(), mhead.right_bottom()],
            Stroke::new(1.0_f32, c(th.border)),
        );
        crate::track_views::metronome_header(ui, st, mhead.shrink2(vec2(8.0, 4.0)));
        let mr = ui.interact(mlane, ui.id().with("af2-metro-lane"), Sense::click_and_drag());
        // A middle-button drag scrolls through time, as on the ruler.
        if let Some(dv) = crate::ruler::pan_delta(ui, &mr) {
            let lim = st.session_limits();
            st.session_view.pan_px(-dv.x as f64, lanes.width() as f64, &lim);
        }
        mr.context_menu(|ui| {
            let mut m = st.prefs.metronome;
            let mut ch = false;
            crate::track_views::metronome_menu(ui, st, &mut m, &mut ch);
            if ch {
                st.prefs.metronome = m;
                st.prefs.save();
                st.live_metronome();
            }
        });
    }
    if video_h > 0.0 {
        let vhead = Rect::from_min_max(video_row.min, pos2(lanes.left(), video_row.bottom()));
        let vlane = Rect::from_min_max(
            pos2(lanes.left(), video_row.top()),
            pos2(lanes.right(), video_row.bottom()),
        );
        crate::video::row(ui, st, vhead, vlane, &|t| time_to_x(&v, lanes, t), &|x| {
            x_to_time(&v, lanes, x)
        });
    }
    let lane_p = ui.painter_at(lanes);
    let head_p = ui.painter_at(headers);
    // Bars and beats under the clips, from the tempo map, when there is
    // music to line up with.
    let show_grid = st.session.tempo.metronome
        || st.session.tempo.has_changes()
        || st
            .session
            .tracks
            .iter()
            .any(|t| t.kind == af2_core::TrackKind::Midi);
    let mut top = lanes.top() - scroll;
    let heard_all = st.session.heard();
    let tracks = st.session.tracks.clone();
    let bands = crate::layers::Bands::of(st);
    let sel_ids = crate::clip_ops::selected(st);
    // Pre-rendered lanes, labelled over their clips once every lane is drawn.
    let mut pre_rows: Vec<(Rect, crate::prerender::Status)> = Vec::new();
    for (ti, tr) in tracks.iter().enumerate() {
        let row = Rect::from_min_size(pos2(lanes.left(), top), vec2(lanes.width(), tr.height));
        let head = Rect::from_min_size(pos2(headers.left(), top), vec2(HEADER_W, tr.height));
        top += tr.height;
        if row.bottom() < lanes.top() || row.top() > lanes.bottom() {
            continue;
        }
        let selected = st.selected_track == Some(tr.id);
        // The ground (and the theme's art on it) is already drawn under
        // every row; a picked track only tints its row.
        if selected {
            lane_p.rect_filled(row, Rounding::ZERO, ca(tr.color, 10));
        }
        lane_p.line_segment(
            [row.left_bottom(), row.right_bottom()],
            Stroke::new(1.0_f32, c(th.grid)),
        );
        // Bar and beat lines only on MIDI tracks; audio lanes stay clean.
        if show_grid && tr.kind == af2_core::TrackKind::Midi {
            crate::tempo::draw_grid(
                &lane_p,
                None,
                row,
                &tempo,
                &|t| time_to_x(&v, lanes, t),
                &|x| x_to_time(&v, lanes, x),
                &th,
            );
        }
        let heard = heard_all.get(ti).copied().unwrap_or(true);
        if let Some(ps) = st.prerender_status(tr.id) {
            pre_rows.push((row, ps));
        }
        // A pre-rendered bus: its render's outline in the lane.
        if tr.kind == af2_core::TrackKind::Bus {
            if let Some(ov) = st.prerender_overview(tr.id) {
                draw_overview(&lane_p, row, lanes, &v, st.session.rate, ov, tr.color);
            }
        }
        // Unfolded: a band per layer, the top layer at the top.
        let unfolded = st.unfolded(ti);
        if unfolded {
            crate::layers::draw_bands(&lane_p, row, crate::layers::count(&tr.clips), &th);
        }
        // Clips draw in stacking order (list order, later on top), so a
        // clip on top is drawn last, over the ones under it.
        for (ci, clip) in tr.clips.iter().enumerate() {
            let x0 = time_to_x(&v, lanes, clip.start);
            let x1 = time_to_x(&v, lanes, clip.end());
            if x1 < lanes.left() || x0 > lanes.right() {
                continue;
            }
            let band = bands.row(row, clip.id);
            let cr = Rect::from_min_max(
                pos2(x0, band.top() + 2.0),
                pos2(x1.max(x0 + 2.0), band.bottom() - 2.0),
            );
            let sel = sel_ids.contains(&clip.id);
            let alpha = if heard && !clip.muted { 255 } else { 90 };
            let rnd = Rounding::same(th.rounding.min(cr.height() / 3.0));
            let ccol = clip.props.color.unwrap_or(tr.color);
            // A clip lying over others hides them (they come through only
            // under its fades, drawn below as their dashed fade lines).
            let covers = !unfolded
                && tr.clips[..ci].iter().any(|u| {
                    crate::overlap::overlaps(crate::overlap::span(u), (clip.start, clip.end()))
                });
            if covers {
                // The lane's own ground again, theme art and all, so the
                // clips under it are hidden but the art still shows
                // through this clip as through any other.
                lane_p.rect_filled(cr, rnd, c(th.wave_background));
                crate::skin::editor_art(
                    &lane_p.with_clip_rect(cr.intersect(lane_p.clip_rect())),
                    rect,
                    &th,
                    false,
                );
                if selected {
                    lane_p.rect_filled(cr, rnd, ca(tr.color, 10));
                }
            }
            lane_p.rect_filled(cr, rnd, ca(ccol, (alpha as f32 * 0.16) as u8));
            let linked = st.session.linked.contains_key(&clip.media);
            let title = Rect::from_min_size(cr.min, vec2(cr.width(), 15.0));
            // A session clip: hatched behind its waveform.
            if linked {
                let body = cr.intersect(lane_p.clip_rect());
                let hp = lane_p.with_clip_rect(body);
                // Dark lines read on every clip colour.
                let col = Color32::from_black_alpha((alpha as f32 * 0.30) as u8);
                let rise = cr.height();
                let mut x = (body.left() - rise).max(cr.left() - rise);
                // Lines on a fixed grid, so they don't crawl while scrolling.
                x = x - (x - lanes.left()).rem_euclid(9.0);
                while x < body.right() {
                    hp.line_segment(
                        [pos2(x, cr.bottom()), pos2(x + rise, cr.top())],
                        egui::Stroke::new(1.0_f32, col),
                    );
                    x += 9.0;
                }
            }
            lane_p.rect_filled(
                title,
                Rounding {
                    nw: rnd.nw,
                    ne: rnd.ne,
                    sw: 0.0,
                    se: 0.0,
                },
                ca(ccol, (alpha as f32 * 0.55) as u8),
            );
            let mut badges = String::new();
            if clip.props.locked {
                badges.push_str("LOCK ");
            }
            if clip.props.reversed {
                badges.push_str("REV ");
            }
            if clip.props.inverted {
                badges.push_str("INV ");
            }
            if !clip.props.chain.is_empty() {
                badges.push_str("FX ");
            }
            if clip.props.channel_map.is_some() {
                badges.push_str("CH ");
            }
            let s = &clip.props.stretch;
            if s.is_on() {
                if (s.applied_ratio() - 1.0).abs() > 1e-6 {
                    badges.push_str(&format!("{:.0}% ", s.applied_ratio() * 100.0));
                }
                if s.applied_pitch().abs() > 1e-3 {
                    badges.push_str(&format!("{:+.1}st ", s.applied_pitch()));
                }
            }
            // The name's colour, once per clip: the theme's background
            // where it reads on the title bar (and on the clip's waveform,
            // which runs under it), else its text, and so on.
            let name_col = {
                use crate::theme::{over, readable, READ_TEXT};
                let body = over(th.wave_background, ca(ccol, (alpha as f32 * 0.16) as u8));
                let bar = over(body, ca(ccol, (alpha as f32 * 0.55) as u8));
                c(readable(
                    &[bar, over(body, ca(ccol, alpha as u8))],
                    &[th.background, th.text, th.wave_background, th.panel],
                    READ_TEXT,
                ))
            };
            let mut text_x = title.left() + if stretch_on { 13.0 } else { 5.0 };
            if linked {
                let tp = lane_p.with_clip_rect(title.intersect(lane_p.clip_rect()));
                // Striped title bar.
                let dark = Color32::from_black_alpha((alpha as f32 * 0.28) as u8);
                // Only across the part on screen (a long clip zoomed in is
                // millions of pixels wide), on the lanes' 10 px grid.
                let mut x = (title.left() - title.height()).max(lanes.left() - title.height() - 10.0);
                x = x - (x - lanes.left()).rem_euclid(10.0);
                let end = title.right().min(lanes.right() + 10.0);
                while x < end {
                    tp.add(egui::Shape::convex_polygon(
                        vec![
                            pos2(x, title.bottom()),
                            pos2(x + 4.0, title.bottom()),
                            pos2(x + 4.0 + title.height(), title.top()),
                            pos2(x + title.height(), title.top()),
                        ],
                        dark,
                        egui::Stroke::NONE,
                    ));
                    x += 10.0;
                }
                // A stack of tracks, then a SESSION tag in the accent.
                let y = title.center().y;
                for (k, w) in [10.0_f32, 8.0, 6.0].iter().enumerate() {
                    let yy = y - 4.0 + k as f32 * 3.5;
                    tp.rect_filled(
                        Rect::from_min_size(pos2(text_x, yy - 1.0), vec2(*w, 2.2)),
                        Rounding::same(1.0),
                        Color32::WHITE.gamma_multiply(alpha as f32 / 255.0),
                    );
                }
                text_x += 14.0;
                // Dark with white letters: clear on any clip colour.
                let white = Color32::WHITE.gamma_multiply(alpha as f32 / 255.0);
                let tag = tp.layout_no_wrap("SESSION".into(), FontId::proportional(9.0), white);
                let pill = Rect::from_min_size(
                    pos2(text_x, y - tag.size().y / 2.0 - 1.0),
                    tag.size() + vec2(8.0, 2.0),
                );
                tp.rect_filled(
                    pill,
                    Rounding::same(3.0),
                    Color32::from_black_alpha((alpha as f32 * 0.78) as u8),
                );
                tp.galley(pill.min + vec2(4.0, 1.0), tag, white);
                text_x = pill.right() + 5.0;
            }
            lane_p.text(
                pos2(text_x, title.center().y),
                Align2::LEFT_CENTER,
                format!("{badges}{}", clip.name),
                FontId::proportional(10.0),
                name_col,
            );
            if linked {
                // A black and white dashed frame (like a marquee), clear on
                // any clip colour and theme: a whole session stands here.
                // Only the part on screen: zoomed in, a long session clip
                // is millions of pixels wide, and dashing all of it each
                // frame stalled drawing (and could ask for gigabytes).
                // The dashes start on a 10 px grid from the clip's left, so
                // they stay put as the view scrolls.
                let full = cr.shrink(1.0);
                let left = if full.left() < lanes.left() - 10.0 {
                    full.left() + ((lanes.left() - 10.0 - full.left()) / 10.0).floor() * 10.0
                } else {
                    full.left()
                };
                let right = full.right().min(lanes.right() + 10.0);
                let r = Rect::from_min_max(pos2(left, full.top()), pos2(right.max(left), full.bottom()));
                let dark = egui::Stroke::new(
                    2.0_f32,
                    Color32::from_black_alpha((alpha as f32 * 0.85) as u8),
                );
                let light = egui::Stroke::new(
                    2.0_f32,
                    Color32::WHITE.gamma_multiply(alpha as f32 / 255.0 * 0.9),
                );
                // Ends that are off screen get no side.
                let mut sides = vec![(r.left_top(), r.right_top()), (r.left_bottom(), r.right_bottom())];
                if full.right() <= r.right() {
                    sides.push((r.right_top(), r.right_bottom()));
                }
                if full.left() >= r.left() {
                    sides.push((r.left_top(), r.left_bottom()));
                }
                for (a, b) in sides {
                    lane_p.line_segment([a, b], dark);
                    lane_p.extend(egui::Shape::dashed_line(&[a, b], light, 5.0, 5.0));
                }
            }
            // Waveform of the visible part.
            if let Some(buf) = st.media_buffer(clip.media) {
                let doc_peaks = st
                    .media_docs
                    .get(&clip.media)
                    .and_then(|d| st.doc_by_id(*d))
                    .map(|d| d.peaks.clone());
                if let Some(peaks) = doc_peaks {
                    let vis0 = x0.max(lanes.left());
                    let vis1 = x1.min(lanes.right());
                    let t0 = x_to_time(&v, lanes, vis0);
                    let t1 = x_to_time(&v, lanes, vis1);
                    let ratio = clip.props.stretch.applied_ratio();
                    let src = View {
                        start: clip.offset + (t0 - clip.start) / ratio,
                        len: ((t1 - t0) / ratio).max(1e-6),
                    };
                    let wave =
                        Rect::from_min_max(pos2(vis0, title.bottom()), pos2(vis1, cr.bottom()));
                    // Every channel, stacked (a four-input take shows all
                    // four), up to eight.
                    let n = buf.num_channels().clamp(1, 8);
                    let h = wave.height() / n as f32;
                    let tint = if alpha == 255 { ccol } else { [90, 90, 100] };
                    // Channels that aren't heard are dimmed: those its
                    // Source Channels mix leaves out, or (a wide file
                    // folded as a surround bed) the fourth, the LFE.
                    let heard = |k: usize| -> bool {
                        match &clip.props.channel_map {
                            Some(map) => map.get(k).is_none_or(|m| m.left != 0.0 || m.right != 0.0),
                            None => !(buf.num_channels() >= 4 && k == 3),
                        }
                    };
                    // Drawn at the clip's gain and along its volume line,
                    // as it plays (+6 dB twice as tall, -12 dB a quarter).
                    let level = af2_core::time::db_to_gain(clip.gain_db);
                    let vol = clip
                        .playing_lane(&af2_core::automation::LaneTarget::Volume)
                        .map(|l| l.points.as_slice());
                    // And through its fades, on the curve playback uses.
                    let faded = clip.fade_in > 0.0 || clip.fade_out > 0.0;
                    let gain = |x: f32| -> f32 {
                        let fade = if faded {
                            crate::overlap::fade_level(clip, x_to_time(&v, lanes, x)) as f32
                        } else {
                            1.0
                        };
                        match vol {
                            Some(pts) => {
                                let t = x_to_time(&v, lanes, x) - clip.start;
                                let db = af2_core::automation::value_at(pts, t).unwrap_or(0.0);
                                fade * level * af2_core::time::db_to_gain(db as f32)
                            }
                            None => fade * level,
                        }
                    };
                    for ch in 0..n {
                        let lane = Rect::from_min_size(
                            pos2(wave.left(), wave.top() + h * ch as f32),
                            vec2(wave.width(), h),
                        );
                        let on = heard(ch);
                        let tint = if on { tint } else { [70, 70, 78] };
                        draw_channel_gained(
                            &lane_p,
                            lane,
                            &buf.channels[ch],
                            &peaks,
                            ch,
                            buf.rate,
                            &src,
                            &th,
                            Some(tint),
                            st.session_amp,
                            Some(&gain),
                        );
                        if n > 2 && h >= 12.0 {
                            if ch > 0 {
                                lane_p.line_segment(
                                    [lane.left_top(), lane.right_top()],
                                    egui::Stroke::new(1.0_f32, Color32::from_black_alpha(70)),
                                );
                            }
                            let label = if on {
                                format!("{}", ch + 1)
                            } else {
                                format!("{} (silent)", ch + 1)
                            };
                            lane_p.text(
                                pos2(x0.max(lanes.left()) + 4.0, lane.top() + 1.0),
                                Align2::LEFT_TOP,
                                label,
                                FontId::proportional(9.0),
                                Color32::from_white_alpha(if on { 150 } else { 110 }),
                            );
                        }
                    }
                }
            } else {
                let path = st.session.media(clip.media).and_then(|m| m.path.clone());
                let loading = path.as_ref().is_some_and(|p| p.exists());
                let msg = match (loading, &path) {
                    (true, _) => crate::i18n::tr("Loading…").to_string(),
                    (false, Some(p)) => tr!("Missing: {0}", p.display()),
                    (false, None) => crate::i18n::tr("Missing media").to_string(),
                };
                lane_p.text(
                    cr.center(),
                    Align2::CENTER_CENTER,
                    msg,
                    FontId::proportional(10.0),
                    if loading {
                        c(th.text_dim)
                    } else {
                        c(th.accent_alt)
                    },
                );
            }
            // Fades, drawn from the clip's own gain curve (so the shape is
            // what plays).
            let body_top = cr.top() + 15.0;
            for (on, a, b) in [
                (clip.fade_in > 0.0, clip.start, clip.start + clip.fade_in),
                (clip.fade_out > 0.0, clip.end() - clip.fade_out, clip.end()),
            ] {
                if !on {
                    continue;
                }
                let n = 24;
                let pts: Vec<egui::Pos2> = (0..=n)
                    .map(|k| {
                        let t = a + (b - a) * k as f64 / n as f64;
                        let g = crate::overlap::fade_level(clip, t) as f32;
                        pos2(
                            time_to_x(&v, lanes, t),
                            cr.bottom() - (cr.bottom() - body_top) * g,
                        )
                    })
                    .collect();
                let mut shade = pts.clone();
                if a == clip.start {
                    shade.push(pos2(time_to_x(&v, lanes, b), body_top));
                    shade.push(pos2(time_to_x(&v, lanes, a), body_top));
                } else {
                    shade.push(pos2(time_to_x(&v, lanes, b), body_top));
                    shade.insert(0, pos2(time_to_x(&v, lanes, a), body_top));
                }
                lane_p.add(egui::Shape::Path(egui::epaint::PathShape {
                    points: shade,
                    closed: true,
                    // Lighter now that the waveform tapers too.
                    fill: Color32::from_black_alpha(36),
                    stroke: egui::epaint::PathStroke::NONE,
                }));
                lane_p.add(egui::Shape::line(pts, Stroke::new(1.5_f32, c(th.text))));
            }
            let stroke = if sel {
                Stroke::new(2.0_f32, c(th.accent))
            } else {
                Stroke::new(1.0_f32, ca(ccol, 200))
            };
            lane_p.rect_stroke(cr, rnd, stroke);
            if sel {
                th.glow_rect(&lane_p, cr, th.accent, 0.8);
            }
            // Handles: shown on the selected clip and the one under the
            // pointer, on clips big enough for them.
            let hovered = resp
                .hover_pos()
                .is_some_and(|hp| cr.expand(4.0).contains(hp));
            if (sel || hovered) && cr.width() >= 24.0 && cr.height() >= 34.0 {
                let hot = hover_handle.filter(|h| h.1 == clip.id).map(|h| h.2);
                let hcol = |h: Handle| {
                    if hot == Some(h) {
                        c(th.accent)
                    } else {
                        c(th.text)
                    }
                };
                for (fin, x) in [
                    (true, time_to_x(&v, lanes, clip.start + clip.fade_in)),
                    (false, time_to_x(&v, lanes, clip.end() - clip.fade_out)),
                ] {
                    let r = fade_handle(cr, x);
                    lane_p.rect_filled(r, Rounding::same(1.0), ca(th.background, 200));
                    lane_p.rect_stroke(
                        r,
                        Rounding::same(1.0),
                        Stroke::new(1.2_f32, hcol(Handle::Fade(fin))),
                    );
                }
                let g = gain_handle(cr);
                lane_p.rect_filled(g, Rounding::same(2.0), ca(th.background, 190));
                lane_p.rect_stroke(
                    g,
                    Rounding::same(2.0),
                    Stroke::new(1.0_f32, hcol(Handle::Gain)),
                );
                for k in 0..4 {
                    let bx = g.left() + 3.0 + k as f32 * 3.0;
                    let bh = 2.0 + k as f32 * 2.0;
                    lane_p.line_segment(
                        [pos2(bx, g.bottom() - 2.0), pos2(bx, g.bottom() - 2.0 - bh)],
                        Stroke::new(1.5_f32, hcol(Handle::Gain)),
                    );
                }
                // Trim grips on the edges.
                for x in [cr.left() + 1.5, cr.right() - 1.5] {
                    lane_p.line_segment(
                        [pos2(x, cr.center().y - 8.0), pos2(x, cr.center().y + 8.0)],
                        Stroke::new(2.0_f32, ca(th.text, 150)),
                    );
                }
            }
            // The clip's gain beside its handle, always (clips big
            // enough for the handle and the text).
            if cr.width() >= 56.0 && cr.height() >= 34.0 {
                let g = gain_handle(cr);
                let hot = hover_handle.is_some_and(|h| h.1 == clip.id && h.2 == Handle::Gain)
                    || matches!(caches.drag.kind, Some(DragKind::Gain { clip: id, .. }) if id == clip.id);
                let galley = lane_p.layout_no_wrap(
                    gain_text(clip.gain_db),
                    FontId::monospace(9.5),
                    if hot { c(th.accent) } else { c(th.text) },
                );
                let at = pos2(g.right() + 3.0, g.center().y - galley.size().y / 2.0);
                let back = Rect::from_min_size(at, galley.size()).expand2(vec2(2.0, 0.5));
                if back.right() < cr.right() - 2.0 {
                    lane_p.rect_filled(back, Rounding::same(2.0), ca(th.background, 170));
                    lane_p.galley(at, galley, c(th.text));
                }
            }
            if stretch_on && cr.width() >= 24.0 && cr.height() >= 34.0 {
                let hot = hover_handle.filter(|h| h.1 == clip.id).map(|h| h.2);
                for left in [true, false] {
                    let r = stretch_handle(cr, left);
                    let pts = if left {
                        vec![r.left_top(), r.right_top(), r.left_bottom()]
                    } else {
                        vec![r.left_top(), r.right_top(), r.right_bottom()]
                    };
                    let col = if hot == Some(Handle::Stretch(left)) {
                        c(th.accent)
                    } else {
                        ca(th.background, 230)
                    };
                    lane_p.add(egui::Shape::convex_polygon(
                        pts,
                        col,
                        Stroke::new(1.0_f32, ca(th.text, 200)),
                    ));
                }
            }
        }
        // Both halves of a crossfade: where a clip lies under another, its
        // own fade line across the overlap, dashed in its colour, beside
        // the top clip's solid one. And a thin line at each of its edges
        // hidden under a clip on top (they can be grabbed low in the lane).
        // Unfolded, nothing lies under anything.
        if !unfolded {
            let cr_top = row.top() + 2.0;
            let cr_bottom = row.bottom() - 2.0;
            let body_top = cr_top + 15.0;
            let y_of = |g: f64| cr_bottom - (cr_bottom - body_top) * g as f32;
            for (i, lower) in tr.clips.iter().enumerate() {
                if crate::overlap::wholly_covered(&tr.clips, i) {
                    continue;
                }
                let col = lower.props.color.unwrap_or(tr.color);
                for upper in &tr.clips[i + 1..] {
                    let (lo, hi) = (lower.start.max(upper.start), lower.end().min(upper.end()));
                    if hi <= lo {
                        continue;
                    }
                    for (a, b) in [
                        (lower.start, lower.start + lower.fade_in),
                        (lower.end() - lower.fade_out, lower.end()),
                    ] {
                        let (a, b) = (a.max(lo), b.min(hi));
                        if b <= a {
                            continue;
                        }
                        let (xa, xb) = (time_to_x(&v, lanes, a), time_to_x(&v, lanes, b));
                        if xb < lanes.left() || xa > lanes.right() || xb - xa < 1.0 {
                            continue;
                        }
                        let n = ((xb - xa) / 4.0).clamp(4.0, 48.0) as usize;
                        let pts: Vec<egui::Pos2> = (0..=n)
                            .map(|k| {
                                let t = a + (b - a) * k as f64 / n as f64;
                                pos2(
                                    time_to_x(&v, lanes, t),
                                    y_of(crate::overlap::fade_level(lower, t)),
                                )
                            })
                            .collect();
                        lane_p.extend(egui::Shape::dashed_line(
                            &pts,
                            Stroke::new(1.5_f32, c(col)),
                            5.0,
                            3.0,
                        ));
                    }
                }
            }
            for e in crate::overlap::hidden_edges(&tr.clips) {
                let x = time_to_x(&v, lanes, e.t);
                if x < lanes.left() || x > lanes.right() {
                    continue;
                }
                let col = tr
                    .clips
                    .iter()
                    .find(|c| c.id == e.clip)
                    .and_then(|c| c.props.color)
                    .unwrap_or(tr.color);
                lane_p.line_segment(
                    [pos2(x, body_top), pos2(x, cr_bottom)],
                    Stroke::new(1.0_f32, ca(col, 230)),
                );
            }
        }
        for mc in &tr.midi {
            let x0 = time_to_x(&v, lanes, tempo.secs(mc.start));
            let x1 = time_to_x(&v, lanes, mc.end_secs(&tempo));
            if x1 < lanes.left() || x0 > lanes.right() {
                continue;
            }
            let cr = Rect::from_min_max(
                pos2(x0, row.top() + 2.0),
                pos2(x1.max(x0 + 2.0), row.bottom() - 2.0),
            );
            let sel = sel_ids.contains(&mc.id);
            let rnd = Rounding::same(th.rounding.min(cr.height() / 3.0));
            lane_p.rect_filled(
                cr,
                rnd,
                ca(tr.color, if heard && !mc.muted { 40 } else { 15 }),
            );
            let title = Rect::from_min_size(cr.min, vec2(cr.width(), 15.0));
            lane_p.rect_filled(
                title,
                Rounding {
                    nw: rnd.nw,
                    ne: rnd.ne,
                    sw: 0.0,
                    se: 0.0,
                },
                ca(tr.color, 150),
            );
            lane_p.text(
                title.left_center() + vec2(5.0, 0.0),
                Align2::LEFT_CENTER,
                format!("♪ {}", mc.name),
                FontId::proportional(10.0),
                c(th.background),
            );
            // Kept speed, stretch and pitch, like an audio clip's badges.
            let badge = mc.badge();
            if !badge.is_empty() && cr.width() > 90.0 {
                lane_p.text(
                    title.right_center() - vec2(5.0, 0.0),
                    Align2::RIGHT_CENTER,
                    badge,
                    FontId::proportional(9.0),
                    c(th.background),
                );
            }
            if !mc.notes.is_empty() {
                let (lo, hi) = mc
                    .notes
                    .iter()
                    .fold((127u8, 0u8), |(a, b), n| (a.min(n.pitch), b.max(n.pitch)));
                let span = (hi.saturating_sub(lo) as f32).max(12.0);
                let body = Rect::from_min_max(
                    pos2(cr.left(), title.bottom() + 2.0),
                    pos2(cr.right(), cr.bottom() - 2.0),
                );
                // Through the clip's timing and stretch, so notes squeeze
                // and spread across tempo changes and glides as they play.
                for n in mc.notes.iter().filter(|n| n.start < mc.length) {
                    let nx0 = time_to_x(&v, lanes, mc.secs_at(n.start, &tempo));
                    let nx1 = time_to_x(
                        &v,
                        lanes,
                        mc.secs_at((n.start + n.length).min(mc.length), &tempo),
                    );
                    let y =
                        body.bottom() - (n.pitch - lo) as f32 / span * (body.height() - 3.0) - 3.0;
                    lane_p.rect_filled(
                        Rect::from_min_max(pos2(nx0, y), pos2(nx1.max(nx0 + 1.5), y + 3.0)),
                        Rounding::same(1.0),
                        crate::pianoroll::note_color(
                            Color32::from_rgb(tr.color[0], tr.color[1], tr.color[2]),
                            n.channel,
                        ),
                    );
                }
            }
            lane_p.rect_stroke(
                cr,
                rnd,
                if sel {
                    Stroke::new(2.0_f32, c(th.accent))
                } else {
                    Stroke::new(1.0_f32, ca(tr.color, 200))
                },
            );
            if stretch_on && cr.width() >= 24.0 && cr.height() >= 34.0 {
                let hot = hover_midi_stretch.filter(|h| h.1 == mc.id).map(|h| h.2);
                for left in [true, false] {
                    let r = stretch_handle(cr, left);
                    let pts = if left {
                        vec![r.left_top(), r.right_top(), r.left_bottom()]
                    } else {
                        vec![r.left_top(), r.right_top(), r.right_bottom()]
                    };
                    let col = if hot == Some(left) {
                        c(th.accent)
                    } else {
                        ca(th.background, 230)
                    };
                    lane_p.add(egui::Shape::convex_polygon(
                        pts,
                        col,
                        Stroke::new(1.0_f32, ca(th.text, 200)),
                    ));
                }
            }
        }
        // Each clip's own automation over it (the track's lane, when
        // shown, covers the row instead).
        if st.shown_lane(ti).is_none() {
            // The lines leave the pointer to the clip's handles and edges,
            // to other tools and to drags already under way.
            let hp = ui.input(|i| i.pointer.hover_pos());
            // Points within reach win even over handles and edges.
            let idle = st.tool == Tool::Move && caches.drag.kind.is_none() && on_edge.is_none();
            for clip in &tr.clips {
                let free = idle
                    && hp.is_some_and(|hp| {
                        handle_at(st, hp).is_none()
                            && !hit(st, hp).is_some_and(|h| h.1 == clip.id && (h.2 || h.3))
                            && hidden_at(st, hp).is_none()
                    });
                let band = bands.row(row, clip.id);
                crate::clip_lanes::overlay(ui, st, clip.id, band, &v, lanes, idle, free);
            }
            // The lines menu at the right of each clip's title bar (on
            // rows tall enough to show lines).
            if row.height() >= 40.0 {
                for (ci, clip) in tr.clips.iter().enumerate() {
                    // Not on a clip whose end lies under a clip on top
                    // (the button would sit on the top clip's title).
                    let end = clip.end();
                    if !unfolded
                        && tr.clips[ci + 1..]
                            .iter()
                            .any(|u| u.start < end && end <= u.end())
                    {
                        continue;
                    }
                    let x0 = time_to_x(&v, lanes, clip.start);
                    let x1 = time_to_x(&v, lanes, clip.end());
                    let band = bands.row(row, clip.id);
                    let cr = clip_rect(band.top(), band.height(), x0, x1);
                    let title = Rect::from_min_size(cr.min, vec2(cr.width(), 15.0));
                    // Clear of the stretch handle in the corner.
                    let pad = if stretch_on && cr.width() >= 24.0 && cr.height() >= 34.0 {
                        13.0
                    } else {
                        3.0
                    };
                    crate::clip_lanes::title_button(ui, st, clip.id, title, pad, lanes);
                }
            }
            // MIDI clips' velocity and controller lanes, and their menus.
            if row.height() >= 40.0 {
                for mc in &tr.midi {
                    let free = st.tool == Tool::Move
                        && caches.drag.kind.is_none()
                        && on_edge.is_none()
                        && hp.is_some_and(|hp| {
                            midi_stretch_at(st, hp).is_none() && midi_edge_at(st, hp).is_none()
                        });
                    crate::midi_lanes::overlay(ui, st, mc.id, row, &v, lanes, free);
                    let x0 = time_to_x(&v, lanes, tempo.secs(mc.start));
                    let x1 = time_to_x(&v, lanes, mc.end_secs(&tempo));
                    let cr = clip_rect(row.top(), row.height(), x0, x1.max(x0 + 2.0));
                    let title = Rect::from_min_size(cr.min, vec2(cr.width(), 15.0));
                    // Clear of the stretch handle and the badge.
                    let mut pad = if stretch_on && cr.width() >= 24.0 && cr.height() >= 34.0 {
                        13.0
                    } else {
                        3.0
                    };
                    let badge = mc.badge();
                    if !badge.is_empty() && cr.width() > 90.0 {
                        pad += ui
                            .painter()
                            .layout_no_wrap(badge, FontId::proportional(9.0), Color32::WHITE)
                            .size()
                            .x
                            + 6.0;
                    }
                    crate::midi_lanes::title_button(ui, st, mc.id, title, pad, lanes);
                }
            }
        }
        // The automation lane shown over the clips.
        crate::mixing::lane_overlay(ui, st, ti, row, &v, lanes);
        // Header.
        head_p.rect_filled(
            head,
            Rounding::ZERO,
            if selected {
                lerp(th.panel, tr.color, 0.12)
            } else {
                c(th.panel)
            },
        );
        // The colour tab: bright when selected; drag it to move the track.
        let tab = Rect::from_min_size(head.min, vec2(11.0, head.height()));
        head_p.rect_filled(
            tab,
            Rounding::ZERO,
            if selected {
                c(tr.color)
            } else {
                lerp(th.panel, tr.color, 0.55)
            },
        );
        let tab_r = ui.interact(
            tab,
            ui.id().with(("track-tab", tr.id)),
            Sense::click_and_drag(),
        );
        if tab_r.hovered() || tab_r.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if tab_r.clicked() {
            st.selected_track = Some(tr.id);
        }
        // Double-click: the track's colour menu (theme swatches, custom).
        if tab_r.double_clicked() {
            let at = tab_r.interact_pointer_pos().unwrap_or(tab.center());
            crate::track_views::open_colour_menu(ui, tr.id, at + vec2(6.0, 0.0));
        }
        // Pre-render: a dot on the colour tab (green ready, amber
        // rendering, hollow waiting).
        if let Some(ps) = st.prerender_status(tr.id) {
            let at = pos2(tab.center().x, tab.top() + 9.0);
            let (fill, ring) = match ps {
                crate::prerender::Status::Ready => (Some(Color32::from_rgb(90, 220, 120)), None),
                crate::prerender::Status::Rendering => {
                    (Some(Color32::from_rgb(240, 180, 60)), None)
                }
                crate::prerender::Status::Waiting => (None, Some(Color32::from_gray(220))),
            };
            if let Some(f) = fill {
                head_p.circle_filled(at, 3.0, f);
            }
            if let Some(r) = ring {
                head_p.circle_stroke(at, 2.5, Stroke::new(1.0_f32, r));
            }
            tab_r.clone().on_hover_text(ps.words());
        } else {
            tab_r.clone().on_hover_text(crate::i18n::tr(
                "Drag to move the track. Double-click for its colour.",
            ));
        }
        if tab_r.drag_started() {
            caches.drag.track_move = Some(tr.id);
        }
        head_p.line_segment(
            [head.left_bottom(), head.right_bottom()],
            Stroke::new(1.0_f32, c(th.border)),
        );
        // The level meter down the header's right edge.
        let meter_r = Rect::from_min_max(
            pos2(head.right() - 11.0, head.top() + 4.0),
            pos2(head.right() - 4.0, head.bottom() - 4.0),
        );
        let lvl =
            st.track_levels.get(ti).map_or(0.0, |l| l.1) * af2_core::time::db_to_gain(tr.volume_db);
        crate::track_views::header_meter(&head_p, meter_r, lvl, &th);
        // Gathered under a bus: a line in the bus's colour beside the
        // colour tab for each bus it sits under, and the header indented.
        let depth = st.session.gather_depth(tr.id).min(4);
        let mut by = st.session.gathered_by(tr.id);
        for k in (0..depth).rev() {
            let Some(b) = by else { break };
            let col = st.session.tracks.iter().find(|t| t.id == b).map_or(th.accent, |b| b.color);
            let x = head.left() + 10.0 + k as f32 * 5.0;
            head_p.line_segment(
                [pos2(x, head.top()), pos2(x, head.bottom())],
                Stroke::new(2.0_f32, c(col)),
            );
            by = st.session.gathered_by(b);
        }
        // A gathering bus: the same line starts at its bottom half.
        if tr.kind == af2_core::TrackKind::Bus && tr.gather && st.session.tracks.iter().any(|t| t.output == Some(tr.id)) {
            let x = head.left() + 10.0 + depth as f32 * 5.0;
            head_p.line_segment(
                [pos2(x, head.center().y), pos2(x, head.bottom())],
                Stroke::new(2.0_f32, c(tr.color)),
            );
        }
        // A thin (shrunk) row keeps almost all its height for the one row
        // of controls.
        let pad = if head.height() < 34.0 { 1.0 } else { 4.0 };
        let inner = Rect::from_min_max(
            pos2(head.left() + 12.0 + depth as f32 * 5.0, head.top() + pad),
            pos2(head.right() - 15.0, head.bottom() - pad),
        );
        // Clipped to the header column, so a track scrolled up under the
        // header toolbar does not draw (or take clicks) over it.
        let clip = ui.clip_rect();
        ui.set_clip_rect(clip.intersect(headers));
        // Under the header's controls (they keep their own clicks): a
        // right-click anywhere else on the header opens the track's menu,
        // Swap Stereo and the rest. Clicks only, so drags pass through.
        let head_r = ui.interact(
            Rect::from_min_max(pos2(tab.right(), head.top()), head.max).intersect(headers),
            ui.id().with(("track-head", tr.id)),
            Sense::click(),
        );
        crate::track_views::header(ui, st, ti, inner);
        // The header's bottom edge: drag it up or down to make this track
        // shorter or taller; double-click it for the usual height. One
        // drag is one undo step.
        let grip_r = {
            let grip = Rect::from_min_max(
                pos2(tab.right(), head.bottom() - 5.0),
                pos2(head.right(), head.bottom() + 1.0),
            )
            .intersect(headers);
            let g = ui.interact(
                grip,
                ui.id().with(("track-height-grip", tr.id)),
                Sense::click_and_drag(),
            );
            if g.hovered() || g.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                head_p.line_segment(
                    [head.left_bottom(), head.right_bottom()],
                    Stroke::new(2.0_f32, ca(th.accent, 200)),
                );
            }
            let want = if g.double_clicked() {
                Some(TRACK_DEFAULT_H)
            } else if g.dragged() {
                g.interact_pointer_pos()
                    .map(|p| (p.y - head.top()).clamp(MIN_TRACK_H, MAX_TRACK_H))
            } else {
                None
            };
            if let Some(h) = want {
                // Kept pending while the button is down, so a pause mid-drag
                // does not split it into two undo steps.
                st.touch_track_heights();
                st.session.tracks[ti].height = h;
            }
            if g.drag_stopped() || g.double_clicked() {
                st.settle_track_heights(true);
            }
            g
        };
        ui.set_clip_rect(clip);
        for r in [&head_r, &tab_r, &grip_r] {
            crate::lane_menu::header_menu(r, st, ti, head);
        }
        crate::track_views::colour_menu(ui, st, ti);
        // A click anywhere on the header (its controls included) selects
        // the track.
        let pressed = ui.input(|i| i.pointer.primary_pressed() || i.pointer.secondary_pressed());
        if pressed {
            let at = ui.input(|i| i.pointer.press_origin());
            if at.is_some_and(|p| {
                head.contains(p) && headers.contains(p) && crate::widgets::press_is_here(ui, p)
            }) {
                st.selected_track = Some(st.session.tracks[ti].id);
            }
        }
    }
    // Pre-render states on the lanes: a label at the lane's top left and a
    // line along its top, green when the render plays, amber with a light
    // running along it while rendering, grey while waiting.
    if !pre_rows.is_empty() {
        let clip = lane_p.clip_rect();
        let t = ui.input(|i| i.time) as f32;
        let mut animating = false;
        for (row, ps) in &pre_rows {
            let rgb = crate::prerender::status_rgb(Some(*ps)).unwrap_or([200, 200, 200]);
            let col = c(rgb);
            let top = Rect::from_min_size(row.left_top(), vec2(row.width(), 2.0)).intersect(clip);
            if top.width() <= 0.0 || top.height() <= 0.0 {
                continue;
            }
            match ps {
                crate::prerender::Status::Rendering => {
                    animating = true;
                    lane_p.rect_filled(top, Rounding::ZERO, ca(rgb, 70));
                    // A bright run sweeping left to right, about a second a pass.
                    let w = (top.width() * 0.18).clamp(40.0, 220.0);
                    let x = top.left() - w + (t * 0.9).fract() * (top.width() + w);
                    let run = Rect::from_min_size(pos2(x, top.top()), vec2(w, top.height()))
                        .intersect(top);
                    if run.width() > 0.0 {
                        lane_p.rect_filled(run, Rounding::ZERO, col);
                    }
                }
                crate::prerender::Status::Ready => {
                    lane_p.rect_filled(top, Rounding::ZERO, col);
                }
                crate::prerender::Status::Waiting => {
                    lane_p.rect_filled(top, Rounding::ZERO, ca(rgb, 120));
                }
            }
            // The label, on a dark chip so it reads over any clip.
            let text = crate::prerender::status_label(*ps);
            let font = egui::FontId::proportional(10.0);
            let galley = lane_p.layout_no_wrap(text.to_string(), font, col);
            let pad = vec2(5.0, 2.0);
            let at = pos2(row.left() + 6.0, row.top() + 5.0);
            let chip = Rect::from_min_size(at, galley.size() + pad * 2.0 + vec2(9.0, 0.0));
            if chip.bottom() > row.bottom() || !clip.intersects(chip) {
                continue;
            }
            lane_p.rect_filled(chip, Rounding::same(3.0), Color32::from_black_alpha(170));
            let dot = pos2(chip.left() + pad.x + 3.0, chip.center().y);
            if *ps == crate::prerender::Status::Rendering {
                // A pulsing dot while it works.
                let a = 0.45 + 0.55 * (t * 4.0).sin().abs();
                lane_p.circle_filled(dot, 3.0, col.gamma_multiply(a));
            } else {
                lane_p.circle_filled(dot, 3.0, col);
            }
            lane_p.galley(pos2(dot.x + 6.0, chip.top() + pad.y), galley, col);
        }
        if animating {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    }
    // A track moved by its colour tab: a line where it would land.
    if let Some(moving) = caches.drag.track_move {
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let down = ui.input(|i| i.pointer.primary_down());
        if let Some(pp) = pointer {
            // The gap nearest the pointer, 0 (above all) ..= n (below all).
            let mut y = lanes.top() - scroll;
            let mut gap = 0;
            let mut gap_y = y;
            for (k, t) in st.session.tracks.iter().enumerate() {
                if pp.y > y + t.height / 2.0 {
                    gap = k + 1;
                    gap_y = y + t.height;
                } else if k == gap {
                    gap_y = y;
                }
                y += t.height;
            }
            p.line_segment(
                [pos2(headers.left(), gap_y), pos2(lanes.right(), gap_y)],
                Stroke::new(2.0_f32, c(th.accent)),
            );
            if !down {
                if let Some(from) = st.session.track_index(moving) {
                    let to = if gap > from { gap - 1 } else { gap };
                    if to != from {
                        let before = st.session.clone();
                        st.session.move_track(moving, to);
                        st.commit_session("Move track", before);
                    }
                }
                caches.drag.track_move = None;
            }
        } else if !down {
            caches.drag.track_move = None;
        }
    }
    // Add-track hint row.
    let add_row = Rect::from_min_size(pos2(headers.left(), top), vec2(HEADER_W, 26.0));
    if add_row.top() < headers.bottom() {
        let r = ui.put(
            add_row.shrink(3.0),
            egui::Button::new(RichText::new(tr("+ Add Track")).color(c(th.text_dim))),
        );
        if r.clicked() {
            st.add_track();
        }
    }
    // The Master row, pinned to the bottom of the frame.
    {
        let master_row =
            Rect::from_min_max(master_band.min, pos2(headers.right(), master_band.bottom()));
        let mlane = Rect::from_min_max(pos2(lanes.left(), master_band.top()), master_band.max);
        p.rect_filled(
            mlane,
            Rounding::ZERO,
            lerp(th.wave_background, th.panel, 0.4),
        );
        // Picked like a track header: a click on its ground makes the
        // Master the active track (its effects in the Effects panel).
        if st.selected_track.is_some() {
            st.master_row_picked = false;
        }
        let picked = st.master_picked();
        p.rect_filled(
            master_row,
            Rounding::ZERO,
            lerp(th.panel, th.accent, if picked { 0.2 } else { 0.06 }),
        );
        if picked {
            lane_p.rect_filled(mlane, Rounding::ZERO, ca(th.accent, 14));
        }
        p.rect_filled(
            Rect::from_min_size(master_row.min, vec2(4.0, master_row.height())),
            Rounding::ZERO,
            if picked { c(th.accent) } else { c(th.text_dim) },
        );
        if ui.interact(master_row, ui.id().with("master-row-pick"), Sense::click()).clicked() {
            st.pick_master();
        }
        p.line_segment(
            [master_band.left_top(), master_band.right_top()],
            Stroke::new(1.0_f32, c(th.border)),
        );
        // In the tracks' own columns, with its level down the right edge.
        let meter_r = Rect::from_min_max(
            pos2(master_row.right() - 11.0, master_row.top() + 4.0),
            pos2(master_row.right() - 4.0, master_row.bottom() - 4.0),
        );
        crate::track_views::header_meter(&p, meter_r, st.meter.0.max(st.meter.1), &th);
        let inner = Rect::from_min_max(
            pos2(master_row.left() + 12.0, master_row.top() + 4.0),
            pos2(master_row.right() - 15.0, master_row.bottom() - 4.0),
        );
        crate::track_views::master_header(ui, st, inner);
        // The Master's shown lane, over its row as a track's is.
        let span = Rect::from_min_max(lanes.min, pos2(lanes.right(), master_band.bottom()));
        crate::mixing::master_lane_overlay(ui, st, mlane, &v, span);
        // Its top edge: drag up for a taller row, double-click for the
        // standard height.
        let edge = Rect::from_center_size(
            pos2(master_band.center().x, master_band.top()),
            vec2(master_band.width(), 6.0),
        );
        let er = ui.interact(edge, ui.id().with("master-row-edge"), Sense::click_and_drag());
        if er.hovered() || er.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if er.dragged() {
            st.session.master_height = (master_h - er.drag_delta().y).max(crate::track_views::MASTER_H);
        }
        if er.double_clicked() {
            st.session.master_height = 0.0;
        }
    }
    // Selection, markers, playhead.
    if let Some((a, b)) = st.session_sel {
        let x0 = time_to_x(&v, lanes, a).max(lanes.left());
        let x1 = time_to_x(&v, lanes, b).min(lanes.right());
        if x1 > x0 {
            lane_p.rect_filled(
                Rect::from_min_max(pos2(x0, lanes.top()), pos2(x1, lanes.bottom())),
                Rounding::ZERO,
                ca(th.selection, th.selection_alpha),
            );
        }
    }
    for m in &st.session.markers {
        let x = time_to_x(&v, lanes, m.time);
        if x >= lanes.left() && x <= lanes.right() {
            crate::waveform::dashed_v(&lane_p, x, lanes.top(), lanes.bottom(), c(th.marker));
        }
    }
    if let Some(s) = st.start_marker {
        let x = time_to_x(&v, lanes, s);
        if x >= lanes.left() && x <= lanes.right() {
            crate::ruler::start_marker(&p, x, ruler, lanes.bottom(), &th);
        }
    }
    if let Some(g) = ghost {
        let x = time_to_x(&v, lanes, g);
        if x >= lanes.left() && x <= lanes.right() {
            crate::ruler::ghost(&p, x, ruler.top(), lanes.bottom(), &th);
        }
    }
    live_takes(&lane_p, st, lanes, scroll, &|t| time_to_x(&v, lanes, t));
    if let Some(t) = caches.drag.snap_line.filter(|_| caches.drag.kind.is_some()) {
        let x = time_to_x(&v, lanes, t);
        if x >= lanes.left() && x <= lanes.right() {
            lane_p.line_segment(
                [pos2(x, lanes.top()), pos2(x, lanes.bottom())],
                Stroke::new(1.0_f32, egui::Color32::from_white_alpha(220)),
            );
        }
    }
    if let Some(r) = caches
        .drag
        .marquee
        .filter(|_| matches!(caches.drag.kind, Some(DragKind::Marquee { .. })))
    {
        let r = r.intersect(lanes);
        lane_p.rect_filled(r, 0.0, ca(th.accent, 28));
        lane_p.rect_stroke(r, 0.0, Stroke::new(1.0_f32, ca(th.accent, 200)));
    }
    let x = time_to_x(&v, lanes, st.position());
    if x >= lanes.left() && x <= lanes.right() {
        playhead(&p, x, ruler.top(), lanes.bottom(), &th);
    }
    draw_vbar(&p, st, drag_scroll(caches), lanes, vbar, &th);
    if st
        .session
        .tracks
        .iter()
        .all(|t| t.clips.is_empty() && t.midi.is_empty())
    {
        p.text(
            lanes.center(),
            Align2::CENTER_CENTER,
            "Drag files here from the Files panel or the file manager, or open a .sesx / .audfrm / .af2 session",
            FontId::proportional(14.0),
            c(th.text_dim),
        );
    }
    file_drop(ui, st, &p, lanes, scroll, &v, &snap_marks);
}

/// Double-click on a clip: its file in the Waveform editor, with the part
/// the clip plays selected and zoomed to fit.
pub(crate) fn open_clip_source(st: &mut State, id: ClipId) {
    let Some((ti, ci)) = st.session.find_clip(id) else {
        return;
    };
    let clip = st.session.tracks[ti].clips[ci].clone();
    let Some(doc) = st.media_docs.get(&clip.media).copied() else {
        st.toast(tr("This clip's file is not loaded"));
        return;
    };
    let Some(len) = st.doc_by_id(doc).map(|d| d.duration()) else {
        st.toast(tr("This clip's file is not loaded"));
        return;
    };
    let (a, b) = crate::overlap::source_range(&clip, len);
    st.current = Some(doc);
    st.mode = crate::state::Mode::Waveform;
    st.hand_moved_view();
    let lim = st.doc_limits();
    if let Some(d) = st.doc_mut() {
        d.sel = (b > a).then_some((a, b));
        d.cursor = a;
        if b > a {
            d.view = View::show_range(a, b, 0.05, &lim);
        }
    }
}

/// While recording onto tracks: each take so far, drawn as a clip that
/// grows behind the playhead on every track it goes to.
fn live_takes(p: &egui::Painter, st: &State, lanes: Rect, scroll: f32, x_of: &dyn Fn(f64) -> f32) {
    let Some(crate::state::RecordTarget::Track(_, at)) = st.recording_target else {
        return;
    };
    let Some(e) = st.engine.as_ref() else { return };
    if !e.is_recording() {
        return;
    }
    let th = &st.theme;
    let rec = Color32::from_rgb(230, 70, 70);
    let mut tops = std::collections::HashMap::new();
    let mut y = lanes.top() - scroll;
    for t in &st.session.tracks {
        tops.insert(t.id, (y, t.height));
        y += t.height;
    }
    e.recording_live(|i, rate, chans| {
        let bins = chans.first().map_or(0, Vec::len);
        if bins == 0 || rate == 0 {
            return;
        }
        let bin = af2_engine::RECORD_LIVE_BIN as f64 / rate as f64;
        let len = bins as f64 * bin;
        // The take's start and end on screen; each track draws its stretch
        // of it (all of it, or from and to where R punched it in and out).
        let x0 = x_of(at);
        let x1 = x_of(at + len);
        for (tid, from, to) in st.rec_inputs.spans_of_take(i) {
            let Some(&(top, h)) = tops.get(&tid) else {
                continue;
            };
            let end = to.unwrap_or(len).min(len);
            if end <= from {
                continue;
            }
            let (s0, s1) = (x_of(at + from), x_of(at + end));
            let r = clip_rect(top, h, s0, s1.max(s0 + 1.0));
            if !r.intersects(lanes) {
                continue;
            }
            p.rect_filled(r, Rounding::same(4.0), ca(th.panel, 220));
            p.rect_filled(r, Rounding::same(4.0), rec.gamma_multiply(0.18));
            p.rect_stroke(r, Rounding::same(4.0), Stroke::new(1.0_f32, rec));
            let body = r.shrink2(vec2(0.0, 4.0));
            // Every channel, stacked, as the clip will be (up to eight).
            let rows: Vec<Vec<&[[f32; 2]]>> = chans.iter().take(8).map(|c| vec![c.as_slice()]).collect();
            let seen = body.intersect(Rect::from_x_y_ranges(lanes.x_range(), body.y_range()));
            let wave = Stroke::new(1.0_f32, c(th.wave_centre));
            crate::waveform::draw_live(p, seen, (x0, x1), (len, bin), &rows, 0.5, wave);
            p.text(
                r.left_top() + vec2(6.0, 3.0),
                Align2::LEFT_TOP,
                "Recording",
                FontId::proportional(11.0),
                rec,
            );
        }
    });
}

/// No session open (all were closed, or none made yet): say so, offer New
/// and Open, and start a session for files dropped here.
fn no_session(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::hover());
    ui.painter()
        .rect_filled(rect, Rounding::ZERO, c(th.wave_background));
    crate::skin::editor_art(&ui.painter_at(rect), rect, &th, true);
    // Dropped here: a new session takes them, one track each.
    let alt = ui.input(|i| i.modifiers.alt);
    if let Some((files, _)) = released_on::<crate::files_panel::DragFiles>(ui, rect) {
        st.new_session(None);
        st.import_docs(
            files.0.clone(),
            crate::sessions::Layout::Drop {
                track: None,
                at: 0.0,
                alt,
            },
        );
        return;
    }
    let os = st
        .sessions
        .os_drop
        .as_ref()
        .and_then(|d| d.pos)
        .is_some_and(|pp| rect.contains(pp));
    if os {
        if let Some(d) = st.sessions.os_drop.take() {
            st.new_session(None);
            st.import_paths(
                d.paths,
                crate::sessions::Layout::Drop {
                    track: None,
                    at: 0.0,
                    alt: d.alt,
                },
            );
            return;
        }
    }
    let hovering =
        egui::DragAndDrop::has_payload_of_type::<crate::files_panel::DragFiles>(ui.ctx())
            && resp.contains_pointer();
    if hovering {
        ui.painter().rect_stroke(
            rect.shrink(6.0),
            Rounding::same(6.0),
            Stroke::new(2.0_f32, c(th.accent)),
        );
    }
    let col = Rect::from_center_size(rect.center(), vec2(360.0, 150.0));
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(col), |ui| {
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(tr("No session open"))
                    .size(18.0)
                    .color(c(th.text)),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr(
                    "Make a new session, open one, or drop audio here to start a session with it.",
                ))
                .color(c(th.text_dim)),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(70.0);
                if ui.button(tr("New Multitrack Session...")).clicked() {
                    crate::new_dialogs::open_new_session(st, None);
                }
                if ui.button(tr("Open...")).clicked() {
                    crate::ui::open_dialog(st);
                }
            });
        });
    });
}

/// A drag-and-drop payload let go of over `area` this frame, with where.
///
/// Read from the pointer's own place, not from what egui says is hovered:
/// the hover goes to the topmost layer with a widget under the pointer,
/// which need not be this one (the row's picture following the pointer,
/// a theme's moving decorations, anything drawn over the lanes), and then
/// a drop would be lost. Only a window lying over the spot (a dialog, a
/// floating panel) keeps it.
fn released_on<P: std::any::Any + Send + Sync>(
    ui: &egui::Ui,
    area: Rect,
) -> Option<(std::sync::Arc<P>, egui::Pos2)> {
    let (released, pos) = ui.input(|i| {
        (
            i.pointer.any_released(),
            i.pointer.interact_pos().or(i.pointer.latest_pos()),
        )
    });
    let pos = pos?;
    if !released || !area.contains(pos) || !ui.clip_rect().contains(pos) {
        return None;
    }
    egui::DragAndDrop::payload::<P>(ui.ctx())?;
    let covered = ui
        .ctx()
        .layer_id_at(pos)
        .is_some_and(|l| l != ui.layer_id() && l.order == egui::Order::Middle);
    if covered {
        return None;
    }
    egui::DragAndDrop::take_payload::<P>(ui.ctx()).map(|p| (p, pos))
}

/// Files dragged onto the lanes, from the Files panel or the file manager.
/// Several go one per track from the drop time (the track under the
/// pointer, then the audio tracks below it, then new tracks); with Alt
/// held they go one after another on one track. MIDI files do the same on
/// the MIDI tracks. While they hover, a box shows where each would land, at
/// its length and with its waveform (a file not open yet is read meanwhile:
/// [`crate::drag_peek`]), following Alt as it goes down and up.
#[allow(clippy::too_many_arguments)]
fn file_drop(
    ui: &egui::Ui,
    st: &mut State,
    p: &egui::Painter,
    lanes: Rect,
    scroll: f32,
    v: &View,
    snap_marks: &[f64],
) {
    use crate::files_panel::DragFiles;
    use crate::sessions::{layout_drop, split_drop, Lane, Layout, Placement};
    let land = |st: &State, pos: egui::Pos2| {
        let track = track_at(st, lanes.top(), scroll, pos.y).map(|i| st.session.tracks[i].id);
        let t = x_to_time(v, lanes, pos.x).max(0.0);
        let t = crate::ruler::snap(st, t, v, lanes, snap_marks).max(0.0);
        let px_per_sec = lanes.width() as f64 / v.len.max(1e-9);
        let at = crate::sessions::snap_drop_start(t, px_per_sec, crate::ruler::EDGE_PX as f64);
        (track, at)
    };

    // A set-aside session from the Files panel.
    if let Some((s, pos)) = released_on::<crate::files_panel::DragSession>(ui, lanes) {
        let (track, at) = land(st, pos);
        crate::linked::insert_parked(st, s.0, track, at);
        return;
    }
    // Let go of Files panel rows.
    if let Some((files, pos)) = released_on::<DragFiles>(ui, lanes) {
        let alt = ui.input(|i| i.modifiers.alt);
        let (track, at) = land(st, pos);
        st.import_docs(files.0.clone(), Layout::Drop { track, at, alt });
        return;
    }
    // MIDI clips from the Files panel: copies where they are let go.
    if let Some((m, pos)) = released_on::<crate::files_panel::DragMidi>(ui, lanes) {
        let (track, at) = land(st, pos);
        crate::files_panel::drop_midi(st, &m.0, track, at);
        return;
    }
    // Dropped from the file manager this frame.
    let on_lanes = st
        .sessions
        .os_drop
        .as_ref()
        .and_then(|d| d.pos)
        .is_some_and(|pp| lanes.contains(pp));
    if on_lanes {
        if let Some(d) = st.sessions.os_drop.take() {
            let (track, at) = land(st, d.pos.unwrap_or_default());
            // Session files first, then the audio from the lane after them.
            let (paths, track, order) = crate::linked::take_dropped(st, d.paths, track, at);
            if paths.is_empty() {
                return;
            }
            st.import_paths_from(
                paths,
                Layout::Drop {
                    track,
                    at,
                    alt: d.alt,
                },
                Some(order),
            );
        }
        return;
    }

    // Hovering: what is coming, where the pointer is, and Alt.
    let th = st.theme.clone();
    let ppp = ui.ctx().pixels_per_point();
    let modifiers_alt = ui.input(|i| i.modifiers.alt);
    // (name, length when known, its sound) for each file coming in, and
    // how many of them (the first) are session files. MIDI files come
    // apart from them.
    let mut coming_midi: Option<std::sync::Arc<crate::drag_peek::Coming>> = None;
    type Items = Vec<(String, Option<f64>, GhostWave)>;
    let (items, n_sessions, pos, alt): (Items, usize, Option<egui::Pos2>, bool) = if let Some(d) =
        egui::DragAndDrop::payload::<crate::files_panel::DragSession>(ui.ctx())
    {
        let item = st.sessions.parked.get(d.0).map(|p| {
            let len = Some(p.session.duration().max(0.1));
            (p.session.name.clone(), len, GhostWave::None)
        });
        (
            item.into_iter().collect(),
            0,
            ui.input(|i| i.pointer.hover_pos()),
            false,
        )
    } else if let Some(f) = egui::DragAndDrop::payload::<DragFiles>(ui.ctx()) {
        let items =
            f.0.iter()
                .filter_map(|d| st.doc_by_id(*d))
                .map(|d| (d.name.clone(), Some(d.duration()), GhostWave::Doc(d.id)))
                .collect();
        (items, 0, ui.input(|i| i.pointer.hover_pos()), modifiers_alt)
    } else {
        let hovered: Vec<std::path::PathBuf> = ui.input(|i| {
            i.raw
                .hovered_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if hovered.is_empty() {
            return;
        }
        // Sorted out once for the drag, not each frame.
        let coming = match st.sessions.drag_peek.coming(&hovered) {
            Some(c) => c,
            None => {
                let c = crate::drag_peek::Coming::of(st, hovered);
                // Files not open yet: their length and sound are read
                // meanwhile.
                let unread: Vec<std::path::PathBuf> = c
                    .files
                    .iter()
                    .filter(|f| f.doc.is_none() && !f.session)
                    .map(|f| f.path.clone())
                    .collect();
                let peek = &mut st.sessions.drag_peek;
                peek.want(ui.ctx(), &unread);
                peek.set_coming(c)
            }
        };
        coming_midi = Some(coming.clone());
        // Session files go in as session clips: shown landing too.
        let n_sessions = coming.files.iter().filter(|f| f.session).count();
        let items = coming
            .files
            .iter()
            .map(|f| {
                let name = f.name.clone();
                if let Some(d) = f.doc.and_then(|d| st.doc_by_id(d)) {
                    return (name, Some(d.duration()), GhostWave::Doc(d.id));
                }
                match st.sessions.drag_peek.get(&f.path) {
                    Some(pk) if !pk.peaks.is_empty() => {
                        (name, pk.seconds, GhostWave::Peaks(pk.peaks))
                    }
                    Some(pk) => (name, pk.seconds, GhostWave::None),
                    None => (name, None, GhostWave::None),
                }
            })
            .collect();
        let pos = crate::hwcursor::system_pointer()
            .map(|(x, y)| egui::pos2(x / ppp, y / ppp))
            .or(ui.input(|i| i.pointer.hover_pos()));
        (
            items,
            n_sessions,
            pos,
            modifiers_alt || crate::hwcursor::alt_down(),
        )
    };
    let Some(pos) = pos.filter(|pp| lanes.contains(*pp)) else {
        return;
    };
    let midi = coming_midi.as_ref().map_or(&[][..], |c| &c.midi);
    if items.is_empty() && midi.is_empty() {
        return;
    }
    let (track, at) = land(st, pos);
    // Files not read yet show at a nominal width.
    let unknown = v.len * 120.0 / lanes.width().max(1.0) as f64;
    let lengths: Vec<f64> = items.iter().map(|(_, l, _)| l.unwrap_or(unknown)).collect();
    let audio: Vec<bool> = st
        .session
        .tracks
        .iter()
        .map(|t| t.kind == af2_core::TrackKind::Audio)
        .collect();
    let target = track.and_then(|id| st.session.track_index(id));
    // Laid out as the drop places them: session files first, one per
    // track, then the audio from the lane after them.
    let (session_lanes, next) = split_drop(n_sessions, &audio, target);
    let taken = session_lanes
        .iter()
        .filter(|l| matches!(l, Lane::New(_)))
        .count();
    let placements: Vec<Placement> = session_lanes
        .into_iter()
        .map(|lane| Placement {
            lane,
            start: at.max(0.0),
        })
        .chain(
            layout_drop(&lengths[n_sessions..], &audio, next, at, alt)
                .into_iter()
                .map(|p| match p.lane {
                    Lane::New(k) => Placement {
                        lane: Lane::New(k + taken),
                        ..p
                    },
                    _ => p,
                }),
        )
        .collect();
    let mut tops = Vec::with_capacity(st.session.tracks.len());
    let mut y = lanes.top() - scroll;
    for t in &st.session.tracks {
        tops.push(y);
        y += t.height;
    }
    let new_h = st.session.tracks.last().map_or(80.0, |t| t.height);
    let lp = p.with_clip_rect(lanes);
    // The sound inside: the accent where it reads on the box, softened so
    // the name stays on top.
    let ground = crate::theme::over(th.wave_background, ca(th.accent, 46));
    let ink = ca(
        crate::theme::readable(&[ground], &[th.accent, th.wave_centre, th.text], 3.0),
        190,
    );
    let many = items.len() + midi.len() > 1;
    // A box for each clip to come: (label, length when known, its sound,
    // lane, from, to), in seconds.
    let mut boxes: Vec<(String, Option<f64>, GhostWave, Lane, f64, f64)> = items
        .into_iter()
        .zip(&lengths)
        .zip(&placements)
        .map(|(((name, known, wave), len), pl)| {
            (name, known, wave, pl.lane, pl.start, pl.start + len)
        })
        .collect();
    // MIDI's new tracks come under the audio's.
    let below = placements
        .iter()
        .map(|pl| match pl.lane {
            Lane::New(k) => k + 1,
            Lane::Track(_) => 0,
        })
        .max()
        .unwrap_or(0);
    let takes: Vec<bool> = st
        .session
        .tracks
        .iter()
        .map(|t| t.kind == af2_core::TrackKind::Midi)
        .collect();
    let sizes: Vec<(usize, f64)> = midi.iter().map(|m| (m.smf.tracks.len(), m.beats)).collect();
    // An empty session takes the first tempo that differs from its own.
    let theirs = midi
        .iter()
        .find(|m| st.takes_file_tempo() && m.smf.tempo_differs(&st.session.tempo))
        .map(|m| af2_interop::smf::tempo_from_file(&m.smf.tempo, false, at));
    let (tempo, beat) = match &theirs {
        Some((t, beat)) => (t, *beat),
        None => (
            &st.session.tempo,
            crate::sessions::midi_beat(&st.session.tempo, at),
        ),
    };
    let places = crate::sessions::layout_midi(&sizes, &takes, target, beat, alt);
    for (m, places) in midi.iter().zip(places) {
        for (part, pl) in m.smf.tracks.iter().zip(&places) {
            let (a, b) = (tempo.secs(pl.start), tempo.secs(pl.start + m.beats));
            let label = if places.len() == 1 {
                m.name.clone()
            } else {
                format!("{} - {}", m.name, part.name)
            };
            let lane = match pl.lane {
                Lane::New(k) => Lane::New(below + k),
                lane => lane,
            };
            boxes.push((label, Some(b - a), GhostWave::None, lane, a, b));
        }
    }
    for (name, known, wave, lane, from, to) in &boxes {
        let (y0, h) = match *lane {
            Lane::Track(i) => (tops[i], st.session.tracks[i].height),
            Lane::New(k) => (y + k as f32 * new_h, new_h),
        };
        let x0 = time_to_x(v, lanes, *from);
        let x1 = time_to_x(v, lanes, *to).max(x0 + 24.0);
        let r = Rect::from_min_max(pos2(x0, y0 + 3.0), pos2(x1, y0 + h - 3.0));
        // Scrolled out, or past the bottom: nothing to draw.
        if !lanes.intersects(r) {
            continue;
        }
        lp.rect_filled(r, Rounding::same(4.0), ca(th.accent, 46));
        // Under the name when there is room for both.
        let top = if r.height() >= 34.0 { 18.0 } else { 2.0 };
        let body = Rect::from_min_max(r.min + vec2(2.0, top), r.max - vec2(2.0, 3.0));
        ghost_wave(st, &lp, r, body, wave, ink);
        lp.rect_stroke(r, Rounding::same(4.0), Stroke::new(1.5_f32, c(th.accent)));
        let label = match known {
            Some(l) => format!("{name}  {}", af2_core::time::format_time(*l)),
            None => name.clone(),
        };
        lp.with_clip_rect(r.intersect(lanes)).text(
            r.left_top() + vec2(6.0, 4.0),
            Align2::LEFT_TOP,
            label,
            FontId::proportional(12.0),
            c(th.text),
        );
    }
    if many {
        let hint = if alt {
            "One after another on one track (Alt)"
        } else {
            "One per track from here; hold Alt for one after another"
        };
        lp.text(
            pos + vec2(14.0, -18.0),
            Align2::LEFT_BOTTOM,
            hint,
            FontId::proportional(12.0),
            c(th.accent),
        );
    }
    ui.ctx().request_repaint();
}

/// What a dragged file's box draws its sound from.
enum GhostWave {
    None,
    /// An open file: its own buffer.
    Doc(crate::state::DocId),
    /// A file not open: what [`crate::drag_peek`] read of it so far.
    Peaks(std::sync::Arc<Vec<f32>>),
}

/// A dragged file's sound in `body`, inside its box `r` (which spans the
/// whole file): its channels together, a (min, max) bar per pixel column.
fn ghost_wave(st: &State, p: &egui::Painter, r: Rect, body: Rect, wave: &GhostWave, ink: Color32) {
    if body.height() <= 4.0 || body.width() <= 1.0 || r.width() <= 0.0 {
        return;
    }
    let doc = match wave {
        GhostWave::None => return,
        GhostWave::Doc(d) => match st.doc_by_id(*d) {
            Some(d) if d.buf.frames() > 0 => Some(d),
            _ => return,
        },
        GhostWave::Peaks(_) => None,
    };
    // (min, max) over a share of the file (0 to 1); None where unread.
    let range = |a: f64, b: f64| -> Option<(f32, f32)> {
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        match (doc, wave) {
            (Some(d), _) => {
                let n = d.buf.frames();
                let s0 = ((a * n as f64) as usize).min(n - 1);
                let s1 = ((b * n as f64) as usize).clamp(s0 + 1, n);
                for (ch, data) in d.buf.channels.iter().enumerate() {
                    let (l, h) = d.peaks.range(data, ch, s0, s1);
                    lo = lo.min(l);
                    hi = hi.max(h);
                }
            }
            (None, GhostWave::Peaks(pk)) => {
                let n = pk.len() / 2;
                let b0 = ((a * n as f64) as usize).min(n.saturating_sub(1));
                let b1 = ((b * n as f64) as usize).clamp(b0 + 1, n.max(b0 + 1));
                for &[l, h] in pk[2 * b0..2 * b1.min(n)].as_chunks::<2>().0 {
                    if !l.is_nan() {
                        lo = lo.min(l);
                        hi = hi.max(h);
                    }
                }
            }
            _ => {}
        }
        (lo <= hi).then_some((lo, hi))
    };
    let clip = p.clip_rect();
    let left = body.left().max(clip.left()).floor();
    let right = body.right().min(clip.right()).ceil();
    let mid = body.center().y;
    let half = body.height() / 2.0;
    let mut mesh = egui::Mesh::default();
    let mut x = left;
    while x < right {
        let a = ((x - r.left()) / r.width()) as f64;
        let b = ((x + 1.0 - r.left()) / r.width()) as f64;
        if let Some((lo, hi)) = range(a.max(0.0), b.min(1.0)) {
            let y0 = mid - hi.clamp(-1.0, 1.0) * half;
            let y1 = (mid - lo.clamp(-1.0, 1.0) * half).max(y0 + 1.0);
            mesh.add_colored_rect(Rect::from_min_max(pos2(x, y0), pos2(x + 1.0, y1)), ink);
        }
        x += 1.0;
    }
    p.add(egui::Shape::mesh(mesh));
}

fn drag_scroll(caches: &Caches) -> f32 {
    caches.drag.scroll_y
}

/// The Multitrack's parts, for the wheel.
struct Areas {
    overview: Rect,
    ruler: Rect,
    lanes: Rect,
    headers: Rect,
    vbar: Rect,
}

/// The mouse wheel over the Multitrack: the table in
/// [`crate::zoom::wheel_action`] picks what it does.
fn wheel(st: &mut State, drag: &mut Drag, a: &Areas, hp: egui::Pos2, w: crate::zoom::WheelInput) {
    use crate::zoom::{Anchor, Region, WheelAction};
    let region = if a.overview.contains(hp) {
        Region::Overview
    } else if a.ruler.contains(hp) {
        Region::Ruler
    } else if a.vbar.contains(hp) {
        Region::TrackBar
    } else if a.lanes.contains(hp) {
        Region::Lanes
    } else if a.headers.contains(hp) {
        Region::Headers
    } else {
        return;
    };
    let notches = w.notches();
    let lim = st.session_limits();
    // The spot the track height changes keep in place: the pointer's
    // place in the rows (read through the bar over the track bar).
    let rows_y = |st: &State, scroll: f32| -> f32 {
        if region == Region::TrackBar {
            let (_, _, content) = vbar_thumb(st, scroll, a.lanes, a.vbar);
            let share = ((hp.y - a.vbar.top()) / a.vbar.height().max(1.0)).clamp(0.0, 1.0);
            (share * content - scroll).clamp(0.0, a.lanes.height())
        } else {
            (hp.y - a.lanes.top()).clamp(0.0, a.lanes.height())
        }
    };
    match crate::zoom::wheel_action(region, w.mods, w.sideways, true) {
        WheelAction::ZoomTime(anchor) => {
            let v = st.session_view;
            let pointer_t = if region == Region::Overview {
                crate::overview::time_at(st, a.overview, hp.x).clamp(v.start, v.start + v.len)
            } else {
                x_to_time(&v, a.lanes, hp.x)
            };
            let t = match anchor {
                Anchor::Pointer => pointer_t,
                Anchor::Setting => {
                    crate::zoom::anchor_time(st.zoom.wheel_anchor, pointer_t, &v, st.position())
                }
                Anchor::Center => v.start + v.len / 2.0,
            };
            st.session_view
                .zoom_at(st.zoom.wheel_factor(w.points), t, &lim);
            st.hand_moved_view();
        }
        WheelAction::ScrollTime => {
            st.session_view
                .pan_px(-w.scroll[0] as f64, a.lanes.width() as f64, &lim);
            st.hand_moved_view();
        }
        // A notch moves the tracks about 64 points (Windows reports 40 a
        // notch at its default of three lines; 40 felt slow).
        WheelAction::ScrollTracks => drag.scroll_y -= w.scroll[1] * TRACK_SCROLL,
        WheelAction::ZoomTracksEven | WheelAction::ScaleAllTracks | WheelAction::ResizeOneTrack => {
            let old: Vec<f32> = st.session.tracks.iter().map(|t| t.height).collect();
            // Shrunk tracks stay thin; the first full one sets the even zoom.
            let Some(first) = st.session.tracks.iter().find(|t| !t.is_shrunk()).map(|t| t.height) else { return };
            let new: Vec<f32> = match crate::zoom::wheel_action(region, w.mods, w.sideways, true) {
                WheelAction::ZoomTracksEven => {
                    // Every track takes the first one's height, stepped.
                    vec![crate::zoom::wheel_height(first, notches); old.len()]
                }
                WheelAction::ScaleAllTracks => old
                    .iter()
                    .map(|&h| crate::zoom::wheel_height(h, notches))
                    .collect(),
                _ => {
                    let Some(ti) = track_at(st, a.lanes.top(), drag.scroll_y, hp.y) else {
                        return;
                    };
                    let mut n = old.clone();
                    n[ti] = crate::zoom::alt_wheel_height(old[ti], notches);
                    n
                }
            };
            // Shrunk tracks keep their thin rows on screen (the zoom goes
            // to the height they come back to), so the scroll is kept
            // against the rows as they will be drawn.
            let drawn: Vec<f32> = st
                .session
                .tracks
                .iter()
                .zip(&new)
                .map(|(t, &h)| if t.is_shrunk() { t.height } else { h })
                .collect();
            if drawn == old && new.iter().zip(&st.session.tracks).all(|(&h, t)| !t.is_shrunk() || t.unshrunk_height == Some(h)) {
                return;
            }
            let y = rows_y(st, drag.scroll_y);
            st.touch_track_heights();
            drag.scroll_y = crate::zoom::scroll_keeping_rows(&old, &drawn, drag.scroll_y, y);
            if matches!(
                crate::zoom::wheel_action(region, w.mods, w.sideways, true),
                WheelAction::ResizeOneTrack
            ) {
                // Alt+wheel: the spot under the pointer also drifts toward
                // the middle of the view, so the track being zoomed comes
                // into the centre (the editor keeps the scroll in range).
                let to = crate::zoom::toward_middle(y, a.lanes.height(), notches);
                drag.scroll_y = (drag.scroll_y + (y - to)).max(0.0);
            }
            for (t, h) in st.session.tracks.iter_mut().zip(new) {
                t.zoom_height(h);
            }
        }
        WheelAction::ZoomAmp => {
            st.session_amp = crate::zoom::wheel_amp(st.session_amp, notches);
        }
        WheelAction::ZoomFreq | WheelAction::None => {}
    }
}

/// The thumb of the vertical zoom bar: (top, bottom) in screen y, and the
/// session's full height (tracks plus the tail row).
fn vbar_thumb(st: &State, scroll: f32, lanes: Rect, vbar: Rect) -> (f32, f32, f32) {
    let content = st.session.tracks.iter().map(|t| t.height).sum::<f32>() + TAIL_H;
    let content = content.max(lanes.height());
    let h = vbar.height();
    let top = vbar.top() + scroll / content * h;
    let bottom = (top + lanes.height() / content * h).min(vbar.bottom());
    (top, bottom, content)
}

/// Drags and double-clicks on the vertical zoom bar.
fn vzoom_bar(
    ui: &egui::Ui,
    st: &mut State,
    drag: &mut Drag,
    resp: &egui::Response,
    lanes: Rect,
    vbar: Rect,
) {
    let n = st.session.tracks.len();
    if n == 0 {
        return;
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if resp.double_clicked() {
        // Fit every track in view at one height.
        let before = st.session.clone();
        let (room, full) = fit_room(st, lanes.height());
        let h = crate::zoom::fit_height(room, TAIL_H, full);
        for t in &mut st.session.tracks {
            t.zoom_height(h);
        }
        drag.scroll_y = 0.0;
        if before != st.session {
            st.commit_session("Fit tracks", before);
        }
        return;
    }
    let (top, bottom, content) = vbar_thumb(st, drag.scroll_y, lanes, vbar);
    if resp.drag_started() {
        // Where the press began: by the time a drag is seen the pointer has
        // already moved off a narrow end.
        let origin = ui.input(|i| i.pointer.press_origin());
        if let Some(p) = origin.or(resp.interact_pointer_pos()) {
            let grip = ((bottom - top) * 0.2).clamp(8.0, 16.0);
            drag.vgrab = Some(if (p.y - top).abs() < grip {
                VGrab::Top
            } else if (p.y - bottom).abs() < grip {
                VGrab::Bottom
            } else if p.y > top && p.y < bottom {
                VGrab::Body(p.y - top)
            } else {
                // Off the thumb: jump there, then drag it.
                let half = (bottom - top) / 2.0;
                drag.scroll_y = ((p.y - half - vbar.top()) / vbar.height() * content).max(0.0);
                VGrab::Body(half)
            });
            if !matches!(drag.vgrab, Some(VGrab::Body(_))) {
                drag.before = Some(st.session.clone());
            }
        }
    }
    if let (Some(g), Some(p)) = (drag.vgrab, resp.interact_pointer_pos()) {
        if resp.dragged() {
            let bh = vbar.height().max(1.0);
            match g {
                VGrab::Body(off) => {
                    drag.scroll_y = ((p.y - off - vbar.top()) / bh * content).max(0.0);
                }
                VGrab::Top | VGrab::Bottom => {
                    // Keep the other end in place; the thumb's share sets
                    // every track's height.
                    let (t, b) = match g {
                        VGrab::Top => (p.y.clamp(vbar.top(), bottom - 8.0), bottom),
                        _ => (top, p.y.clamp(top + 8.0, vbar.bottom())),
                    };
                    let share = (b - t) / bh;
                    let h = height_for_share(share, lanes.height(), n);
                    for tr in &mut st.session.tracks {
                        tr.zoom_height(h);
                    }
                    let new_content = (h * n as f32 + TAIL_H).max(lanes.height());
                    drag.scroll_y = match g {
                        VGrab::Top => (b - vbar.top()) / bh * new_content - lanes.height(),
                        _ => (t - vbar.top()) / bh * new_content,
                    }
                    .max(0.0);
                }
            }
        }
    }
    if resp.drag_stopped() {
        drag.vgrab = None;
        if let Some(before) = drag.before.take() {
            if before != st.session {
                st.commit_session("Track height", before);
            }
        }
    }
}

fn draw_vbar(
    p: &egui::Painter,
    st: &State,
    scroll: f32,
    lanes: Rect,
    vbar: Rect,
    th: &crate::theme::Theme,
) {
    p.rect_filled(vbar, Rounding::ZERO, c(th.panel));
    let (top, bottom, content) = vbar_thumb(st, scroll, lanes, vbar);
    // A coloured segment per track, sized by its share of the rows.
    let k = vbar.height() / content.max(1.0);
    let mut y = vbar.top();
    for t in &st.session.tracks {
        let h = t.height * k;
        if h >= 1.0 {
            p.rect_filled(
                Rect::from_min_max(
                    pos2(vbar.left() + 4.0, y + 0.5),
                    pos2(vbar.right() - 4.0, y + h - 0.5),
                ),
                Rounding::ZERO,
                ca(t.color, 110),
            );
        }
        y += h;
    }
    let thumb = Rect::from_min_max(
        pos2(vbar.left() + 2.0, top.max(vbar.top())),
        pos2(vbar.right() - 2.0, bottom.max(top + 8.0)),
    );
    p.rect_filled(thumb, Rounding::same(3.0), ca(th.accent, 70));
    p.rect_stroke(
        thumb,
        Rounding::same(3.0),
        Stroke::new(1.0_f32, c(th.accent)),
    );
    // Grips on both ends.
    for y in [thumb.top() + 3.0, thumb.bottom() - 3.0] {
        p.line_segment(
            [pos2(thumb.left() + 2.0, y), pos2(thumb.right() - 2.0, y)],
            Stroke::new(1.0_f32, c(th.text)),
        );
    }
}

/// Fader travel for a level: 0 at -inf (the bottom), 1 at +12 dB, with
/// more room around unity where mixing happens, as on a desk.
fn fader_pos(db: f32) -> f32 {
    const MAP: [(f32, f32); 8] = [
        (-90.0, 0.0),
        (-60.0, 0.04),
        (-48.0, 0.12),
        (-24.0, 0.34),
        (-12.0, 0.52),
        (-6.0, 0.64),
        (0.0, 0.78),
        (12.0, 1.0),
    ];
    let db = db.clamp(-90.0, 12.0);
    for w in MAP.windows(2) {
        let ((d0, p0), (d1, p1)) = (w[0], w[1]);
        if db <= d1 {
            return p0 + (p1 - p0) * (db - d0) / (d1 - d0);
        }
    }
    1.0
}

fn fader_db(pos: f32) -> f32 {
    // Invert by bisection: the map is monotonic.
    let (mut lo, mut hi) = (-90.0f32, 12.0f32);
    for _ in 0..30 {
        let mid = 0.5 * (lo + hi);
        if fader_pos(mid) < pos {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// A tall fader with a dB scale and, if `meter` is given, a stereo meter
/// beside it. Drag to move (Shift for fine), double-click for 0 dB.
fn fader(
    ui: &mut egui::Ui,
    id: egui::Id,
    db: &mut f32,
    rect: Rect,
    th: &crate::theme::Theme,
    meter: Option<(f32, f32)>,
) -> bool {
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let p = ui.painter_at(rect.expand(24.0));
    let track = Rect::from_min_max(
        pos2(rect.center().x - 2.0, rect.top() + 8.0),
        pos2(rect.center().x + 2.0, rect.bottom() - 8.0),
    );
    let y_of = |d: f32| track.bottom() - fader_pos(d) * track.height();
    let mut changed = false;
    if resp.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        let dy = resp.drag_delta().y * if fine { 0.2 } else { 1.0 };
        let pos = (fader_pos(*db) - dy / track.height()).clamp(0.0, 1.0);
        *db = (fader_db(pos) * 10.0).round() / 10.0;
        changed = true;
    }
    if resp.double_clicked() {
        *db = 0.0;
        changed = true;
    }
    // Scale.
    for (d, label) in [
        (12.0, "+12"),
        (6.0, "+6"),
        (0.0, "0"),
        (-6.0, "-6"),
        (-12.0, "-12"),
        (-24.0, "-24"),
        (-48.0, "-48"),
    ] {
        let y = y_of(d);
        let strong = d == 0.0;
        p.line_segment(
            [pos2(track.left() - 9.0, y), pos2(track.left() - 3.0, y)],
            Stroke::new(1.0_f32, ca(th.text_dim, if strong { 220 } else { 120 })),
        );
        p.text(
            pos2(track.left() - 11.0, y),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(8.5),
            ca(th.text_dim, if strong { 230 } else { 150 }),
        );
    }
    p.rect_filled(track, Rounding::same(2.0), c(th.wave_background));
    p.rect_stroke(
        track,
        Rounding::same(2.0),
        Stroke::new(1.0_f32, ca(th.border, 200)),
    );
    // Meter to the right of the groove.
    if let Some((l, r)) = meter {
        for (k, v) in [l, r].into_iter().enumerate() {
            let mdb = crate::ui::meter_db(v);
            let col = Rect::from_min_max(
                pos2(track.right() + 8.0 + k as f32 * 6.0, track.top()),
                pos2(track.right() + 12.0 + k as f32 * 6.0, track.bottom()),
            );
            p.rect_filled(col, Rounding::same(1.0), c(th.wave_background));
            let top = y_of(mdb);
            let mut y = col.bottom();
            while y > top {
                let seg_db = fader_db(((track.bottom() - y) / track.height()).clamp(0.0, 1.0));
                let y0 = (y - 2.0).max(top);
                p.rect_filled(
                    Rect::from_min_max(pos2(col.left(), y0), pos2(col.right(), y)),
                    Rounding::ZERO,
                    th.meter_color(seg_db),
                );
                y -= 3.0;
            }
        }
    }
    // The cap.
    let cy = y_of(*db);
    let cap = Rect::from_center_size(pos2(track.center().x, cy), vec2(28.0, 14.0));
    let hot = resp.hovered() || resp.dragged();
    let square = th.bevel.is_some();
    p.rect_filled(
        cap.translate(vec2(1.0, 2.0)),
        Rounding::same(2.0),
        Color32::from_black_alpha(90),
    );
    p.rect_filled(
        cap,
        Rounding::same(if square { 0.0 } else { 2.0 }),
        lerp(th.panel_raised, th.text, if hot { 0.28 } else { 0.18 }),
    );
    if square {
        crate::skin::bevel(&p, cap, th, false);
    } else {
        p.rect_stroke(
            cap,
            Rounding::same(2.0),
            Stroke::new(
                1.0_f32,
                if hot {
                    c(th.accent)
                } else {
                    ca(th.border, 230)
                },
            ),
        );
    }
    p.line_segment(
        [pos2(cap.left() + 4.0, cy), pos2(cap.right() - 4.0, cy)],
        Stroke::new(2.0_f32, c(th.accent)),
    );
    resp.on_hover_text(tr("Drag; Shift for fine steps; double-click for 0 dB"));
    changed
}

/// A pan knob: drag up/down or left/right, double-click to centre.
fn pan_knob(ui: &mut egui::Ui, pan: &mut f32, th: &crate::theme::Theme) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click_and_drag());
    let mut changed = false;
    if resp.dragged() {
        let d = resp.drag_delta();
        *pan = (*pan + (d.x - d.y) * 0.01).clamp(-1.0, 1.0);
        changed = true;
    }
    if resp.double_clicked() {
        *pan = 0.0;
        changed = true;
    }
    let p = ui.painter();
    let cen = rect.center();
    let r = 13.0;
    p.circle_filled(cen, r, lerp(th.panel_raised, th.text, 0.12));
    p.circle_stroke(cen, r, Stroke::new(1.0_f32, ca(th.border, 230)));
    // Arc from the top (centre) to the pan position.
    let to = *pan * 135.0f32.to_radians();
    let n = 16;
    let pts: Vec<_> = (0..=n)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + to * i as f32 / n as f32;
            cen + vec2(a.cos(), a.sin()) * (r + 3.0)
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(2.0_f32, c(th.accent))));
    let a = -std::f32::consts::FRAC_PI_2 + to;
    p.line_segment(
        [
            cen + vec2(a.cos(), a.sin()) * 4.0,
            cen + vec2(a.cos(), a.sin()) * (r - 2.0),
        ],
        Stroke::new(2.0_f32, c(th.text)),
    );
    let label = if pan.abs() < 0.005 {
        "C".to_string()
    } else if *pan < 0.0 {
        format!("L{:.0}", -*pan * 100.0)
    } else {
        format!("R{:.0}", *pan * 100.0)
    };
    resp.on_hover_text(format!("Pan {label} (drag; double-click to centre)"));
    changed
}

/// A square mixer key (Mute, Solo, Arm).
fn key(
    ui: &mut egui::Ui,
    on: &mut bool,
    label: &str,
    col: [u8; 3],
    tip: &str,
    th: &crate::theme::Theme,
) -> bool {
    let w = if label == "Mono" { 36.0 } else { 22.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click());
    let p = ui.painter();
    let square = th.bevel.is_some();
    let face = if *on {
        c(col)
    } else {
        lerp(
            th.panel_raised,
            th.text,
            if resp.hovered() { 0.12 } else { 0.06 },
        )
    };
    p.rect_filled(rect, Rounding::same(if square { 0.0 } else { 3.0 }), face);
    if square {
        crate::skin::bevel(p, rect, th, *on);
    } else {
        p.rect_stroke(
            rect,
            Rounding::same(3.0),
            Stroke::new(1.0_f32, ca(th.border, 220)),
        );
    }
    let tc = if *on { c(th.background) } else { c(th.text) };
    if !crate::track_views::button_symbol(p, rect, label, tc, th.key_symbols) {
        crate::track_views::key_letter(p, rect, label, tc);
    }
    if resp.on_hover_text(tip).clicked() {
        *on = !*on;
        return true;
    }
    false
}

/// The card behind a strip: solid enough to read over any backdrop.
fn strip_card(ui: &egui::Ui, rect: Rect, th: &crate::theme::Theme, master: bool) {
    let p = ui.painter();
    let fill = if master {
        lerp(th.panel_raised, th.accent, 0.07)
    } else {
        c(th.panel_raised)
    };
    let rounding = Rounding::same(if th.bevel.is_some() {
        0.0
    } else {
        th.rounding.min(6.0)
    });
    p.rect_filled(
        rect,
        rounding,
        Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), 242),
    );
    if th.bevel.is_some() {
        crate::skin::panel(p, rect, th);
    } else {
        p.rect_stroke(rect, rounding, Stroke::new(1.0_f32, ca(th.border, 200)));
    }
}

/// The Mixer: one full-height strip per track (colour, name, Mute, Solo,
/// Arm, pan knob, fader with scale, level box) and the master with its
/// meter, in the leading editor's arrangement.
pub fn mixer(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    let before = crate::state::Before::take(ui, st);
    let mut changed = false;
    // Mono or polarity: the mix changes shape.
    let mut reshaped = false;
    let mut clicked: Option<(char, usize)> = None;
    let mut moved: Vec<(usize, af2_core::automation::LaneTarget, f64)> = Vec::new();
    let avail = ui.available_rect_before_wrap();
    let h = avail.height().max(260.0);
    const W: f32 = 92.0;
    egui::ScrollArea::horizontal().show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let n = st.session.tracks.len();
            for ti in 0..n {
                let (rect, _) = ui.allocate_exact_size(vec2(W, h - 4.0), Sense::hover());
                strip_card(ui, rect, &th, false);
                let badge = crate::surround::badge(&st.session, &st.session.tracks[ti]);
                let no_mono = crate::surround::no_mono(&st.session, &st.session.tracks[ti]);
                let in_3d = st.session.space.is_some();
                let tr = &mut st.session.tracks[ti];
                let id = egui::Id::new(("mixer-strip", tr.id));
                let mut cui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink(6.0))
                        .layout(egui::Layout::top_down(egui::Align::Center)),
                );
                let (cap, _) = cui.allocate_exact_size(vec2(W - 12.0, 4.0), Sense::hover());
                cui.painter()
                    .rect_filled(cap, Rounding::same(2.0), c(tr.color));
                cui.add(egui::Label::new(RichText::new(&tr.name).strong().size(11.0)).truncate());
                if in_3d {
                    // A line of its own on every strip, so they line up.
                    let text = badge.unwrap_or_default();
                    let r = cui.add(egui::Label::new(RichText::new(&text).size(10.0).color(c(th.accent))));
                    if !text.is_empty() {
                        r.on_hover_text(crate::surround::badge_tip(tr));
                    }
                }
                cui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.add_space(((W - 12.0) - 3.0 * 22.0 - 6.0) / 2.0);
                    let (mut m, mut s, mut r) = (tr.mute, tr.solo, tr.armed);
                    if key(
                        ui,
                        &mut m,
                        "M",
                        th.mute_key(),
                        "Mute (Ctrl+Shift: every track)",
                        &th,
                    ) {
                        clicked = Some(('M', ti));
                    }
                    if key(
                        ui,
                        &mut s,
                        "S",
                        th.solo_key(),
                        "Solo (Ctrl: this one only; Ctrl+Shift: every track)",
                        &th,
                    ) {
                        clicked = Some(('S', ti));
                    }
                    if tr.kind != af2_core::TrackKind::Bus
                        && key(
                            ui,
                            &mut r,
                            "R",
                            th.arm_key(),
                            "Arm for recording (Ctrl+Shift: every track)",
                            &th,
                        )
                    {
                        clicked = Some(('R', ti));
                    }
                });
                cui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.add_space(((W - 12.0) - 36.0 - 22.0 - 3.0) / 2.0);
                    if let Some(why) = no_mono {
                        // Greyed out: it would do nothing here.
                        ui.add_enabled_ui(false, |ui| key(ui, &mut false, "Mono", th.accent, "", &th))
                            .response
                            .on_hover_text(why);
                    } else if key(
                        ui,
                        &mut tr.mono,
                        "Mono",
                        th.accent,
                        "Mono: fold left and right together after the effects",
                        &th,
                    ) {
                        reshaped = true;
                    }
                    if key(ui, &mut tr.polarity, "Ø", th.accent, "Invert polarity", &th) {
                        reshaped = true;
                    }
                });
                if in_3d {
                    let mut pan = tr.pan;
                    cui.add_enabled_ui(false, |ui| pan_knob(ui, &mut pan, &th))
                        .response
                        .on_hover_text(crate::surround::pan_tip());
                } else if pan_knob(&mut cui, &mut tr.pan, &th) {
                    changed = true;
                    moved.push((ti, af2_core::automation::LaneTarget::Pan, tr.pan as f64));
                }
                let vol_before = tr.volume_db;
                // The fader takes the rest, above the level box.
                let top = cui.cursor().top() + 4.0;
                let fr = Rect::from_center_size(
                    pos2(rect.center().x + 6.0, (top + rect.bottom() - 34.0) / 2.0),
                    vec2(36.0, (rect.bottom() - 34.0 - top).max(40.0)),
                );
                changed |= fader(ui, id.with("fader"), &mut tr.volume_db, fr, &th, None);
                let boxr = Rect::from_min_size(
                    pos2(rect.center().x - 32.0, rect.bottom() - 28.0),
                    vec2(64.0, 20.0),
                );
                changed |= ui
                    .put(
                        boxr,
                        egui::DragValue::new(&mut tr.volume_db)
                            .range(-90.0..=12.0)
                            .speed(0.1)
                            .suffix(" dB")
                            .max_decimals(1),
                    )
                    .changed();
                if tr.volume_db != vol_before {
                    moved.push((
                        ti,
                        af2_core::automation::LaneTarget::Volume,
                        tr.volume_db as f64,
                    ));
                }
            }
            // Master.
            let (rect, _) = ui.allocate_exact_size(vec2(W + 10.0, h - 4.0), Sense::hover());
            strip_card(ui, rect, &th, true);
            ui.painter().text(
                pos2(rect.center().x, rect.top() + 14.0),
                Align2::CENTER_CENTER,
                "MASTER",
                FontId::proportional(12.0),
                c(th.accent),
            );
            // Mono and polarity, as on the tracks' strips.
            let keys = Rect::from_center_size(
                pos2(rect.center().x, rect.top() + 40.0),
                vec2(36.0 + 3.0 + 22.0, 20.0),
            );
            let mut kui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(keys)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            kui.spacing_mut().item_spacing.x = 3.0;
            changed |= key(
                &mut kui,
                &mut st.session.master_mono,
                "Mono",
                th.accent,
                "Mono: sum the master to mono",
                &th,
            );
            changed |= key(
                &mut kui,
                &mut st.session.master_invert,
                "Ø",
                th.accent,
                "Invert the master's polarity",
                &th,
            );
            let fr = Rect::from_center_size(
                pos2(
                    rect.center().x + 2.0,
                    (rect.top() + 60.0 + rect.bottom() - 34.0) / 2.0,
                ),
                vec2(36.0, (rect.height() - 94.0).max(40.0)),
            );
            changed |= fader(
                ui,
                egui::Id::new("mixer-master"),
                &mut st.session.master_db,
                fr,
                &th,
                Some(st.meter),
            );
            let boxr = Rect::from_min_size(
                pos2(rect.center().x - 32.0, rect.bottom() - 28.0),
                vec2(64.0, 20.0),
            );
            changed |= ui
                .put(
                    boxr,
                    egui::DragValue::new(&mut st.session.master_db)
                        .range(-90.0..=12.0)
                        .speed(0.1)
                        .suffix(" dB")
                        .max_decimals(1),
                )
                .changed();
        });
    });
    if reshaped {
        st.commit_session("Mixer", before.get(st));
        return;
    }
    if changed {
        let down = ui.input(|i| i.pointer.any_down());
        if !st.gesture {
            st.commit_live("Mixer", before.get(st));
            st.gesture = down;
        }
        for ti in 0..st.session.tracks.len() {
            st.live_track(ti);
        }
        st.live_master();
        for (ti, target, value) in moved {
            st.auto_moved(ti, target, value);
        }
    }
    let mods = ui.input(|i| i.modifiers);
    match clicked {
        Some(('S', ti)) => st.click_solo(ti, mods),
        Some(('M', ti)) => st.click_mute(ti, mods),
        Some(('R', ti)) => st.click_arm(ti, mods),
        _ => {}
    }
}

#[cfg(test)]
mod mixer_tests {
    #[test]
    fn fader_law_round_trips_and_is_monotonic() {
        let mut last = -1.0;
        for d in [-90.0f32, -60.0, -30.0, -12.0, -3.0, 0.0, 6.0, 12.0] {
            let p = super::fader_pos(d);
            assert!(p > last);
            last = p;
            assert!((super::fader_db(p) - d).abs() < 0.05, "{d}");
        }
        assert_eq!(super::fader_pos(0.0), 0.78);
    }
}

/// A double-clicked handle back to how a new clip has it: a fade handle
/// takes its fade (and curve) away, the gain handle goes back to 0 dB.
/// One undoable step, and none when there is nothing to reset.
fn reset_handle(st: &mut State, clip: ClipId, h: Handle) {
    let Some((ti, ci)) = st.session.find_clip(clip) else {
        return;
    };
    let c = &st.session.tracks[ti].clips[ci];
    let (label, changed) = match h {
        Handle::Fade(true) => (
            "Fade",
            c.fade_in > 0.0 || c.props.fade_in_skew != 0.0 || c.props.fade_in_bell,
        ),
        Handle::Fade(false) => (
            "Fade",
            c.fade_out > 0.0 || c.props.fade_out_skew != 0.0 || c.props.fade_out_bell,
        ),
        Handle::Gain => ("Clip gain", c.gain_db != 0.0),
        Handle::Stretch(_) => return,
    };
    if !changed {
        return;
    }
    crate::lane_menu::edit(st, label, |s| {
        let c = &mut s.tracks[ti].clips[ci];
        match h {
            Handle::Fade(true) => {
                c.fade_in = 0.0;
                c.props.fade_in_skew = 0.0;
                c.props.fade_in_bell = false;
            }
            Handle::Fade(false) => {
                c.fade_out = 0.0;
                c.props.fade_out_skew = 0.0;
                c.props.fade_out_bell = false;
            }
            _ => c.gain_db = 0.0,
        }
        true
    });
}

/// Where a dragged clip's edges can snap: every other clip's edges, the
/// playhead, the markers and the session start.
fn snap_edges(st: &State, moving: ClipId, markers: &[f64]) -> Vec<f64> {
    let mut e = vec![0.0, st.session_cursor];
    e.extend_from_slice(markers);
    for tr in &st.session.tracks {
        for c in tr.clips.iter().filter(|c| c.id != moving) {
            e.push(c.start);
            e.push(c.end());
        }
    }
    e
}

/// `t` snapped to the nearest of `edges` within `tol` seconds, else to a
/// ruler mark when Snap to Ruler is on; None when nothing is near.
fn snap_time(st: &State, t: f64, edges: &[f64], tol: f64, v: &View, lanes: Rect) -> Option<f64> {
    let edges = if st.prefs.snap_objects { edges } else { &[] };
    let near = edges
        .iter()
        .copied()
        .filter(|e| (e - t).abs() < tol)
        .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()));
    if near.is_some() {
        return near;
    }
    if st.prefs.snap_ruler {
        let step = st.time_ctx().ruler_step(v.len, lanes.width());
        let m = crate::transport::snap_to_marks(t, step, tol);
        if (m - t).abs() > 1e-12 {
            return Some(m);
        }
    }
    None
}

/// Moves a MIDI clip's `left` or right edge to beat `b`. Its notes and
/// controller moves stay where they sound; notes outside the clip are
/// kept (they come back if the edge goes back) but do not play.
pub(crate) fn trim_midi(
    c: &mut af2_core::midi::MidiClip,
    left: bool,
    b: f64,
    tempo: &af2_core::midi::Tempo,
) {
    let end = c.end_beats(tempo);
    if left {
        let new_start = b.min(end - 0.25).max(0.0);
        // The clip's own beats per timeline beat at its start.
        let own = c.length / (end - c.start).max(1e-9);
        let d = (new_start - c.start) * own;
        if d.abs() < 1e-12 {
            return;
        }
        c.start = new_start;
        c.length = (c.length - d).max(0.25 * own);
        for n in &mut c.notes {
            n.start -= d;
        }
        for e in &mut c.controls {
            e.at -= d;
        }
    } else {
        let target = b.max(c.start + 0.25);
        // The length whose end lands on `target` (end grows with length).
        let (mut lo, mut hi) = (0.0f64, (c.length * 4.0).max(target - c.start) * 4.0 + 4.0);
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            let mut probe = c.clone();
            probe.length = mid;
            if probe.end_beats(tempo) < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        c.length = hi.max(0.0625);
    }
}

#[cfg(test)]
#[path = "mt_gesture_tests.rs"]
mod gesture_tests;
