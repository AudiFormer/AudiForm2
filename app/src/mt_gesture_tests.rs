// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Multitrack gestures driven by real pointer events through headless
//! frames: dragging Files panel rows onto tracks (with every theme,
//! the live ones too), and automation points and clips with lanes shown.

use egui::{pos2, vec2, Event, PointerButton, Pos2, Rect};

use super::{editor, VBAR_W};
use crate::state::{Mode, State, View};
use crate::theme::Theme;
use crate::ui::Caches;

const W: f32 = 1600.0;
const H: f32 = 900.0;
/// The Files panel's width, left of the editor, in the drop tests.
const FILES_W: f32 = 420.0;

fn press(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    }
}

fn press2(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Default::default(),
    }
}

/// A headless window drawing the Multitrack (beside the Files panel when
/// `files`), the theme kept up as the app does each frame (a live theme
/// blended by the clock and applied when it changes).
struct Win {
    ctx: egui::Context,
    caches: Caches,
    live: crate::mall_life::Live,
    files: bool,
    /// Apply the theme on every frame (as when a live theme moves on).
    reapply: bool,
    /// The texts drawn last frame and where.
    texts: Vec<(String, Rect)>,
    t: f64,
    /// The keys held (Shift, Ctrl) in every frame.
    mods: egui::Modifiers,
    /// The shapes drawn last frame, flattened, each with its clip rect.
    shapes: Vec<(Rect, egui::Shape)>,
    /// Files being dragged in from the file manager.
    hovered: Vec<std::path::PathBuf>,
}

impl Win {
    fn new(files: bool) -> Win {
        Win {
            ctx: egui::Context::default(),
            caches: Caches::default(),
            live: Default::default(),
            files,
            reapply: false,
            texts: Vec::new(),
            t: 0.0,
            mods: Default::default(),
            shapes: Vec::new(),
            hovered: Vec::new(),
        }
    }

    fn frame(&mut self, st: &mut State, events: Vec<Event>) {
        // Frames a sixtieth of a second apart, as on screen.
        self.t += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(W, H))),
            events,
            time: Some(self.t),
            modifiers: self.mods,
            hovered_files: self
                .hovered
                .iter()
                .map(|p| egui::HoveredFile {
                    path: Some(p.clone()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let files = self.files;
        let reapply = self.reapply;
        let caches = &mut self.caches;
        let live = &mut self.live;
        let out = self.ctx.run(input, |ctx| {
            if st.theme_changed {
                st.theme.apply(ctx);
                st.theme_changed = false;
            }
            let themes = std::mem::take(&mut st.themes);
            if live.step(&mut st.theme, &themes) || reapply {
                st.theme.apply(ctx);
            }
            st.themes = themes;
            if files {
                egui::SidePanel::left("files")
                    .exact_width(FILES_W)
                    .resizable(false)
                    .frame(egui::Frame::none())
                    .show(ctx, |ui| crate::files_panel::files(ui, st));
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| editor(ui, st, caches));
        });
        let mut texts = Vec::new();
        fn walk(s: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match s {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        for c in &out.shapes {
            walk(&c.shape, &mut texts);
        }
        self.texts = texts;
        fn flat(clip: Rect, s: &egui::Shape, out: &mut Vec<(Rect, egui::Shape)>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| flat(clip, s, out)),
                s => out.push((clip, s.clone())),
            }
        }
        let mut shapes = Vec::new();
        for c in &out.shapes {
            flat(c.clip_rect, &c.shape, &mut shapes);
        }
        self.shapes = shapes;
    }

    fn find(&self, t: &str) -> Option<Pos2> {
        self.texts.iter().find(|x| x.0 == t).map(|x| x.1.center())
    }

    /// Presses at `from`, moves there in `steps` steps and lets go.
    fn drag(&mut self, st: &mut State, from: Pos2, to: Pos2, steps: usize) {
        self.frame(st, vec![Event::PointerMoved(from)]);
        self.frame(st, vec![press(from, true)]);
        for k in 1..=steps {
            let p = from + (to - from) * (k as f32 / steps as f32);
            self.frame(st, vec![Event::PointerMoved(p)]);
        }
        self.frame(st, vec![press(to, false)]);
        self.frame(st, vec![]);
    }

    /// The lanes' left edge, width and top.
    fn lanes(&self, st: &State) -> (f32, f32, f32) {
        let left = if self.files { FILES_W } else { 0.0 } + st.prefs.header_w;
        let metro = if st.session.tempo.metronome {
            crate::track_views::METRO_H
        } else {
            0.0
        };
        (
            left,
            W - left - VBAR_W,
            crate::overview::STRIP_H + 22.0 + metro,
        )
    }
}

/// A Multitrack state with a session open and a 4 s file open.
fn mt_state() -> State {
    let mut st = State::new();
    st.mode = Mode::Multitrack;
    // (Not the one in the test profile, which another test may just have
    // changed.)
    st.theme = Theme::builtins().remove(0);
    st.prefs.snap_ruler = false;
    st.session_view = View {
        start: 0.0,
        len: 10.0,
    };
    st
}

fn add_file(st: &mut State, name: &str, secs: usize) -> crate::state::DocId {
    let mut b = af2_core::AudioBuffer::new(8_000, 1, 8_000 * secs);
    for (i, s) in b.channels[0].iter_mut().enumerate() {
        *s = ((i % 50) as f32 / 50.0 - 0.5) * 0.3;
    }
    st.add_doc(name.into(), None, b)
}

/// Drags the Files panel row of a file onto the lanes, with `theme`
/// applied (and, when `reapply`, the theme applied again on every frame,
/// as a live theme does when the sun moves on mid-drag); returns how many
/// clips the session has after.
fn drop_file_with(theme: Theme, reapply: bool) -> usize {
    let mut st = mt_state();
    add_file(&mut st, "drop-me.wav", 2);
    let name = theme.name.clone();
    st.theme = theme;
    st.theme_changed = true;
    let mut w = Win::new(true);
    w.reapply = reapply;
    for _ in 0..3 {
        w.frame(&mut st, vec![]);
    }
    let row = w
        .find("drop-me.wav")
        .unwrap_or_else(|| panic!("{name}: the file's row is listed"));
    let (left, width, top) = w.lanes(&st);
    let to = pos2(left + width * 0.3, top + st.session.tracks[0].height * 0.5);
    w.drag(&mut st, row, to, 12);
    for _ in 0..3 {
        st.finish_batches();
        w.frame(&mut st, vec![]);
    }
    st.session.tracks.iter().map(|t| t.clips.len()).sum()
}

#[test]
fn a_files_panel_row_dropped_on_a_track_lands_as_a_clip_with_every_theme() {
    let mut themes = vec![Theme::mall_pastel_95_live()];
    themes.extend(State::new().themes.iter().cloned());
    let mut failed = Vec::new();
    for th in themes {
        let name = th.name.clone();
        if drop_file_with(th.clone(), false) != 1 {
            failed.push(name.clone());
        }
        if drop_file_with(th, true) != 1 {
            failed.push(format!("{name} (applied mid-drag)"));
        }
    }
    assert!(failed.is_empty(), "no clip landed with: {failed:?}");
}

// ------------------------------------------------------------ automation lanes

/// One audio track, 120 high, playing a 4 s clip from 2 s (of a 10 s
/// view); its volume lane shown over its clips when `lanes`.
fn lane_state(lanes: bool) -> (State, af2_core::ClipId) {
    let mut st = mt_state();
    let doc = add_file(&mut st, "take.wav", 8);
    let t = st.add_track_kind(af2_core::TrackKind::Audio);
    st.session.tracks.retain(|x| x.id == t);
    st.place_doc(doc, t, 2.0);
    let id = st.session.tracks[0].clips[0].id;
    {
        let c = &mut st.session.tracks[0].clips[0];
        c.length = 4.0;
        c.fade_in = 0.0;
        c.fade_out = 0.0;
    }
    st.session.tracks[0].height = 120.0;
    st.selected_track = Some(t);
    if lanes {
        st.add_lane(0, af2_core::automation::LaneTarget::Volume);
    }
    st.selected_clip = None;
    (st, id)
}

/// Where the track lane draws (seconds, fraction of its range up) on the
/// first row.
fn lane_at(w: &Win, st: &State, t: f64, frac: f32) -> Pos2 {
    let (left, width, top) = w.lanes(st);
    let (a, b) = (top + 6.0, top + 120.0 - 6.0);
    pos2(left + width * (t / 10.0) as f32, b - frac * (b - a))
}

fn volume_of(frac: f32) -> f64 {
    let (lo, hi) = af2_core::automation::LaneTarget::Volume.range();
    lo + (hi - lo) * frac as f64
}

fn ready(st: &mut State) -> Win {
    let mut w = Win::new(false);
    for _ in 0..3 {
        w.frame(st, vec![]);
    }
    w
}

fn clip_start(st: &State, id: af2_core::ClipId) -> f64 {
    let (ti, ci) = st.session.find_clip(id).unwrap();
    st.session.tracks[ti].clips[ci].start
}

#[test]
fn a_press_and_drag_on_empty_lane_space_adds_a_point_and_drags_it_as_one_step() {
    let (mut st, _) = lane_state(true);
    let mut w = ready(&mut st);
    let v0 = st.session_version;
    // Past the clip's end (6 s): empty lane space.
    let from = lane_at(&w, &st, 7.0, 0.2);
    let to = lane_at(&w, &st, 8.0, 0.55);
    w.frame(&mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut st, vec![press(from, true)]);
    assert_eq!(
        st.session.tracks[0].lanes[0].points.len(),
        1,
        "the press itself adds the point"
    );
    for k in 1..=8 {
        let p = from + (to - from) * (k as f32 / 8.0);
        w.frame(&mut st, vec![Event::PointerMoved(p)]);
        assert_eq!(st.session_version, v0, "nothing rebuilt while dragging");
    }
    w.frame(&mut st, vec![press(to, false)]);
    w.frame(&mut st, vec![]);
    let pts = &st.session.tracks[0].lanes[0].points;
    assert_eq!(pts.len(), 1, "{pts:?}");
    assert!((pts[0].time - 8.0).abs() < 0.03, "{pts:?}");
    assert!((pts[0].value - volume_of(0.55)).abs() < 0.8, "{pts:?}");
    assert_eq!(st.session_version, v0 + 1, "one step, on release");
    assert_eq!(
        st.session_history.undo_label(),
        Some("Add Automation Point")
    );
}

#[test]
fn a_point_is_grabbed_a_few_pixels_off_and_follows_without_jumping() {
    let (mut st, id) = lane_state(true);
    st.session.tracks[0].lanes[0]
        .points
        .push(af2_core::automation::LanePoint {
            time: 4.0,
            value: volume_of(0.3),
            curve: af2_core::automation::Curve::Linear,
        });
    let mut w = ready(&mut st);
    let v0 = st.session_version;
    // 6 px left of the point, over the clip's body.
    let at = lane_at(&w, &st, 4.0, 0.3);
    let from = at - vec2(6.0, 0.0);
    let to = from + vec2(40.0, -20.0);
    w.drag(&mut st, from, to, 8);
    let pts = &st.session.tracks[0].lanes[0].points;
    assert_eq!(pts.len(), 1, "moved, not added: {pts:?}");
    let (left, width, _) = w.lanes(&st);
    let want_t = ((at.x + 40.0 - left) / width * 10.0) as f64;
    assert!(
        (pts[0].time - want_t).abs() < 0.02,
        "{} vs {want_t}",
        pts[0].time
    );
    assert!(pts[0].value > volume_of(0.3), "{pts:?}");
    assert_eq!(st.session_version, v0 + 1);
    assert_eq!(
        st.session_history.undo_label(),
        Some("Move Automation Point")
    );
    assert_eq!(clip_start(&st, id), 2.0, "the clip stays");
}

#[test]
fn a_point_at_the_top_edge_wins_over_the_clip_title_bar() {
    let (mut st, id) = lane_state(true);
    st.session.tracks[0].lanes[0]
        .points
        .push(af2_core::automation::LanePoint {
            time: 4.0,
            value: volume_of(1.0),
            curve: af2_core::automation::Curve::Linear,
        });
    let mut w = ready(&mut st);
    // On the clip's title bar, 3 px above the point's centre.
    let at = lane_at(&w, &st, 4.0, 1.0);
    let from = at - vec2(0.0, 3.0);
    let to = lane_at(&w, &st, 4.0, 0.3) - vec2(0.0, 3.0);
    w.drag(&mut st, from, to, 8);
    let p = st.session.tracks[0].lanes[0].points[0];
    assert!((p.value - volume_of(0.3)).abs() < 1.0, "{p:?}");
    assert_eq!(clip_start(&st, id), 2.0, "the clip stays");
}

#[test]
fn with_lanes_shown_a_clip_moves_by_its_title_bar_and_its_body() {
    let (mut st, id) = lane_state(true);
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let x_of = |t: f64| left + width * (t / 10.0) as f32;
    // By the title bar: 3 s to 4 s.
    w.drag(
        &mut st,
        pos2(x_of(3.0), top + 8.0),
        pos2(x_of(4.0), top + 8.0),
        8,
    );
    let s = clip_start(&st, id);
    assert!((s - 3.0).abs() < 0.03, "by the title: {s}");
    // By the body, low down, away from the lane's line (at 0 dB).
    w.drag(
        &mut st,
        pos2(x_of(5.0), top + 95.0),
        pos2(x_of(4.0), top + 95.0),
        8,
    );
    let s = clip_start(&st, id);
    assert!((s - 2.0).abs() < 0.03, "by the body: {s}");
    assert!(
        st.session.tracks[0].lanes[0].points.is_empty(),
        "no point was added"
    );
}

/// The clip body's height for `db` on the first row (clip lines).
fn clip_y(top: f32, db: f64) -> f32 {
    let (b0, b1) = (top + 21.0, top + 120.0 - 7.0);
    let (lo, hi) = af2_core::automation::LaneTarget::Volume.range();
    b1 - ((db - lo) / (hi - lo)) as f32 * (b1 - b0)
}

#[test]
fn a_press_on_a_clip_line_adds_a_point_and_drags_it_without_rebuilding_each_frame() {
    let (mut st, id) = lane_state(false);
    st.prefs.clip_lines = true;
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let x_of = |t: f64| left + width * (t / 10.0) as f32;
    // The clip's volume line rests at 0 dB, in its body under the title.
    let from = pos2(x_of(3.0), clip_y(top, 0.0));
    let to = pos2(x_of(4.0), clip_y(top, -30.0));
    let v0 = st.session_version;
    w.frame(&mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut st, vec![press(from, true)]);
    for k in 1..=8 {
        let p = from + (to - from) * (k as f32 / 8.0);
        w.frame(&mut st, vec![Event::PointerMoved(p)]);
        assert_eq!(st.session_version, v0, "nothing rebuilt while dragging");
    }
    w.frame(&mut st, vec![press(to, false)]);
    w.frame(&mut st, vec![]);
    assert_eq!(clip_start(&st, id), 2.0, "the clip stays");
    let (ti, ci) = st.session.find_clip(id).unwrap();
    let c = &st.session.tracks[ti].clips[ci];
    let lane = c
        .props
        .lanes
        .iter()
        .find(|l| l.target == af2_core::automation::LaneTarget::Volume)
        .expect("the first point made the clip's volume lane");
    assert_eq!(lane.points.len(), 1, "{:?}", lane.points);
    assert!(
        (lane.points[0].time - 2.0).abs() < 0.03,
        "{:?}",
        lane.points
    );
    assert!(
        (lane.points[0].value + 30.0).abs() < 1.0,
        "{:?}",
        lane.points
    );
    assert_eq!(st.session_version, v0 + 1);
    assert_eq!(
        st.session_history.undo_label(),
        Some("Add Clip Automation Point")
    );
}

#[test]
fn a_clip_point_drags_from_a_press_beside_it() {
    let (mut st, id) = lane_state(false);
    st.prefs.clip_lines = true;
    {
        let c = &mut st.session.tracks[0].clips[0];
        let mut l = af2_core::automation::Lane::new(af2_core::automation::LaneTarget::Volume);
        l.points.push(af2_core::automation::LanePoint {
            time: 1.0,
            value: -20.0,
            curve: af2_core::automation::Curve::Linear,
        });
        c.props.lanes.push(l);
    }
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let x_of = |t: f64| left + width * (t / 10.0) as f32;
    // 7 px off the point (at 3 s on the timeline).
    let from = pos2(x_of(3.0) + 5.0, clip_y(top, -20.0) + 5.0);
    w.drag(&mut st, from, from + vec2(0.0, 30.0), 6);
    assert_eq!(clip_start(&st, id), 2.0, "the clip stays");
    let (ti, ci) = st.session.find_clip(id).unwrap();
    let p = st.session.tracks[ti].clips[ci].props.lanes[0]
        .points
        .clone();
    assert_eq!(p.len(), 1, "{p:?}");
    assert!((p[0].time - 1.0).abs() < 0.01, "{p:?}");
    assert!(p[0].value < -25.0, "{p:?}");
}

#[test]
fn lanes_toggle_per_track_and_on_all_tracks() {
    let mut st = mt_state();
    let a = st.add_track_kind(af2_core::TrackKind::Audio);
    let b = st.add_track_kind(af2_core::TrackKind::Midi);
    st.session.tracks.retain(|x| x.id == a || x.id == b);
    // No lane yet: the toggle makes a volume lane, shown.
    st.toggle_lanes(0);
    assert!(st.shown_lane(0).is_some());
    assert_eq!(
        st.session.tracks[0].lanes[0].target,
        af2_core::automation::LaneTarget::Volume
    );
    st.toggle_lanes(0);
    assert!(st.shown_lane(0).is_none());
    assert_eq!(st.session.tracks[0].lanes.len(), 1, "hidden, kept");
    // All tracks: on everywhere, then (one showing) off everywhere.
    st.toggle_all_lanes();
    assert!(st.shown_lane(0).is_some() && st.shown_lane(1).is_some());
    st.toggle_all_lanes();
    assert!(!st.any_lanes_shown());
    // L: the selected track's.
    st.selected_track = Some(b);
    st.toggle_selected_lanes();
    assert!(st.shown_lane(1).is_some() && st.shown_lane(0).is_none());
    use crate::keymap::{Binding, Cmd};
    assert_eq!(
        Cmd::ToggleLanes.defaults(),
        vec![Binding::plain(egui::Key::L)]
    );
    assert!(Cmd::ToggleAllLanes.defaults()[0].alt);
}

#[test]
fn the_header_lanes_button_toggles_the_lanes() {
    let (mut st, _) = lane_state(false);
    let mut w = ready(&mut st);
    // Hidden it reads "Lanes"; shown, the lane's own name.
    for (label, want) in [("Lanes", true), ("Volume", false)] {
        let at = w.find(label).expect("the header's lane picker");
        w.frame(&mut st, vec![Event::PointerMoved(at)]);
        w.frame(&mut st, vec![press(at, true)]);
        w.frame(&mut st, vec![press(at, false)]);
        w.frame(&mut st, vec![]);
        assert_eq!(st.shown_lane(0).is_some(), want);
    }
}

// ------------------------------------------------------------ MIDI velocity, stereo, mono

#[test]
fn midi_velocity_is_hidden_on_clips_unless_switched_on() {
    let st = State::new();
    assert!(!st.prefs.midi_velocity_lines, "off by default");
    let c = af2_core::midi::MidiClip::new(1, "m", 0.0, 4.0);
    assert!(crate::midi_lanes::default_lines(&c, st.prefs.midi_velocity_lines).is_empty());
    assert_eq!(
        crate::midi_lanes::default_lines(&c, true),
        vec![crate::midi_lanes::MidiLine::Velocity]
    );
}

#[test]
fn the_stereo_items_say_why_they_are_off_in_their_own_text() {
    use crate::lane_menu::stereo_note;
    assert!(stereo_note(0, 2).contains("needs a stereo clip"));
    assert!(stereo_note(0, 0).contains("needs a stereo clip"));
    assert_eq!(stereo_note(1, 3), " (1 of 3 clips are stereo)");
    assert_eq!(stereo_note(2, 2), "");
}

#[test]
fn mono_input_sums_the_stereo_clips_and_comes_off_again() {
    let mut st = mt_state();
    let mono = add_file(&mut st, "mono.wav", 2);
    let stereo = st.add_doc(
        "st.wav".into(),
        None,
        af2_core::AudioBuffer::new(8_000, 2, 16_000),
    );
    let t = st.add_track_kind(af2_core::TrackKind::Audio);
    st.session.tracks.retain(|x| x.id == t);
    st.place_doc(mono, t, 0.0);
    let mono_in = |st: &State| crate::track_views::mono_input(&st.session, &st.session.tracks[0]);
    assert_eq!(mono_in(&st), None, "nothing to sum on a mono-only track");
    st.place_doc(stereo, t, 3.0);
    assert_eq!(mono_in(&st), Some(false));
    assert!(crate::track_views::set_mono_input(&mut st.session, 0, true));
    assert_eq!(mono_in(&st), Some(true));
    // The mono clip is left alone.
    assert!(st.session.tracks[0].clips[0].props.channel_map.is_none());
    assert!(crate::track_views::set_mono_input(
        &mut st.session,
        0,
        false
    ));
    assert!(st.session.tracks[0]
        .clips
        .iter()
        .all(|c| c.props.channel_map.is_none()));
}

#[test]
fn a_right_click_on_a_lane_point_removes_it() {
    let (mut st, _) = lane_state(true);
    st.session.tracks[0].lanes[0]
        .points
        .push(af2_core::automation::LanePoint {
            time: 7.0,
            value: volume_of(0.3),
            curve: af2_core::automation::Curve::Linear,
        });
    let mut w = ready(&mut st);
    let at = lane_at(&w, &st, 7.0, 0.3) + vec2(4.0, 3.0);
    w.frame(&mut st, vec![Event::PointerMoved(at)]);
    w.frame(&mut st, vec![press2(at, true)]);
    w.frame(&mut st, vec![press2(at, false)]);
    w.frame(&mut st, vec![]);
    assert!(st.session.tracks[0].lanes[0].points.is_empty());
}

// ------------------------------------------------------------ picking points

/// Puts points at `times` (seconds) on the first track's lane, at
/// `frac` of its range.
fn put_points(st: &mut State, times: &[f64], frac: f32) {
    for &t in times {
        st.session.tracks[0].lanes[0]
            .points
            .push(af2_core::automation::LanePoint {
                time: t,
                value: volume_of(frac),
                curve: af2_core::automation::Curve::Linear,
            });
    }
}

/// A click at `at` with `mods` held, then long enough for the next
/// click not to make a double-click.
fn click_with(w: &mut Win, st: &mut State, at: Pos2, mods: egui::Modifiers) {
    w.mods = mods;
    w.frame(st, vec![Event::PointerMoved(at)]);
    w.frame(st, vec![press(at, true)]);
    w.frame(st, vec![press(at, false)]);
    w.mods = Default::default();
    for _ in 0..30 {
        w.frame(st, vec![]);
    }
}

/// [`click_with`] on the track lane at `t` seconds, `frac` of its range.
fn click_lane(w: &mut Win, st: &mut State, t: f64, frac: f32, mods: egui::Modifiers) {
    let at = lane_at(w, st, t, frac);
    click_with(w, st, at, mods);
}

fn lane_times(st: &State) -> Vec<f64> {
    st.session.tracks[0].lanes[0]
        .points
        .iter()
        .map(|p| p.time)
        .collect()
}

fn track_pick(st: &State) -> Vec<usize> {
    let n = st.session.tracks[0].lanes[0].points.len();
    let lane = crate::mixing::SelLane::Track(st.session.tracks[0].id, 0);
    st.mixing.points.picked(lane, n).to_vec()
}

fn near(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.03)
}

#[test]
fn shift_click_picks_a_run_of_lane_points_that_drag_and_delete_as_one() {
    let (mut st, _) = lane_state(true);
    put_points(&mut st, &[6.5, 7.0, 7.5, 8.0, 8.5], 0.3);
    let mut w = ready(&mut st);
    click_lane(&mut w, &mut st, 7.0, 0.3, Default::default());
    assert_eq!(track_pick(&st), vec![1]);
    click_lane(&mut w, &mut st, 8.0, 0.3, egui::Modifiers::SHIFT);
    assert_eq!(track_pick(&st), vec![1, 2, 3], "both ends and between");
    // Dragging the middle one moves all three, past the point at 8.5.
    let v0 = st.session_version;
    let from = lane_at(&w, &st, 7.5, 0.3);
    let to = lane_at(&w, &st, 8.75, 0.4);
    w.frame(&mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut st, vec![press(from, true)]);
    for k in 1..=10 {
        let p = from + (to - from) * (k as f32 / 10.0);
        w.frame(&mut st, vec![Event::PointerMoved(p)]);
        assert_eq!(st.session_version, v0, "nothing rebuilt while dragging");
    }
    w.frame(&mut st, vec![press(to, false)]);
    w.frame(&mut st, vec![]);
    let t = lane_times(&st);
    assert!(near(&t, &[6.5, 8.25, 8.5, 8.75, 9.25]), "{t:?}");
    let pts = &st.session.tracks[0].lanes[0].points;
    assert!(pts[1].value > volume_of(0.35), "{pts:?}");
    assert!(
        (pts[2].value - volume_of(0.3)).abs() < 1e-9,
        "the still one stays"
    );
    assert_eq!(st.session_version, v0 + 1, "one step, on release");
    assert_eq!(
        st.session_history.undo_label(),
        Some("Move Automation Points")
    );
    assert_eq!(
        track_pick(&st),
        vec![1, 3, 4],
        "the pick follows the points"
    );
    // Delete removes the picked points, not the clip.
    let clips = st.session.tracks[0].clips.len();
    st.edit_delete("Delete");
    assert!(near(&lane_times(&st), &[6.5, 8.5]), "{:?}", lane_times(&st));
    assert_eq!(st.session.tracks[0].clips.len(), clips);
    assert_eq!(
        st.session_history.undo_label(),
        Some("Remove Automation Points")
    );
}

#[test]
fn ctrl_click_picks_and_drops_points_and_a_press_on_empty_space_starts_afresh() {
    let (mut st, _) = lane_state(true);
    put_points(&mut st, &[7.0, 7.5, 8.0], 0.3);
    let mut w = ready(&mut st);
    let ctrl = egui::Modifiers::COMMAND;
    click_lane(&mut w, &mut st, 7.0, 0.3, Default::default());
    click_lane(&mut w, &mut st, 8.0, 0.3, ctrl);
    assert_eq!(track_pick(&st), vec![0, 2]);
    click_lane(&mut w, &mut st, 7.0, 0.3, ctrl);
    assert_eq!(track_pick(&st), vec![2]);
    click_lane(&mut w, &mut st, 7.0, 0.3, ctrl);
    assert_eq!(track_pick(&st), vec![0, 2]);
    // A plain click on a picked point among others picks just it.
    click_lane(&mut w, &mut st, 8.0, 0.3, Default::default());
    assert_eq!(track_pick(&st), vec![2]);
    // A press on empty lane space still adds a point, picked alone.
    click_lane(&mut w, &mut st, 9.5, 0.7, Default::default());
    assert_eq!(st.session.tracks[0].lanes[0].points.len(), 4);
    assert_eq!(track_pick(&st), vec![3]);
    // A press elsewhere (the clip's title bar) drops the pick.
    let (left, width, top) = w.lanes(&st);
    click_with(
        &mut w,
        &mut st,
        pos2(left + width * 0.3, top + 8.0),
        Default::default(),
    );
    assert!(track_pick(&st).is_empty());
}

#[test]
fn one_lane_point_dragged_past_another_lands_on_its_far_side() {
    let (mut st, _) = lane_state(true);
    put_points(&mut st, &[7.0, 8.0], 0.3);
    let mut w = ready(&mut st);
    let from = lane_at(&w, &st, 7.0, 0.3);
    let to = lane_at(&w, &st, 8.5, 0.3);
    w.drag(&mut st, from, to, 10);
    let t = lane_times(&st);
    assert!(near(&t, &[8.0, 8.5]), "not stopped at its neighbour: {t:?}");
    assert_eq!(track_pick(&st), vec![1]);
    assert_eq!(
        st.session_history.undo_label(),
        Some("Move Automation Point")
    );
}

#[test]
fn clip_lane_points_pick_as_a_run_drag_past_others_and_delete() {
    let (mut st, id) = lane_state(false);
    st.prefs.clip_lines = true;
    {
        let c = &mut st.session.tracks[0].clips[0];
        let mut l = af2_core::automation::Lane::new(af2_core::automation::LaneTarget::Volume);
        for t in [0.5, 1.0, 1.5, 2.0] {
            l.points.push(af2_core::automation::LanePoint {
                time: t,
                value: -20.0,
                curve: af2_core::automation::Curve::Linear,
            });
        }
        c.props.lanes.push(l);
    }
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let x_of = |t: f64| left + width * (t / 10.0) as f32;
    let y = clip_y(top, -20.0);
    click_with(&mut w, &mut st, pos2(x_of(2.5), y), Default::default());
    click_with(&mut w, &mut st, pos2(x_of(3.0), y), egui::Modifiers::SHIFT);
    let lane_k = crate::mixing::SelLane::Clip(id, 0);
    assert_eq!(st.mixing.points.picked(lane_k, 4), &[0, 1]);
    let v0 = st.session_version;
    w.drag(&mut st, pos2(x_of(3.0), y), pos2(x_of(3.75), y), 10);
    let (ti, ci) = st.session.find_clip(id).unwrap();
    let t: Vec<f64> = st.session.tracks[ti].clips[ci].props.lanes[0]
        .points
        .iter()
        .map(|p| p.time)
        .collect();
    assert!(near(&t, &[1.25, 1.5, 1.75, 2.0]), "{t:?}");
    assert_eq!(st.mixing.points.picked(lane_k, 4), &[0, 2]);
    assert_eq!(st.session_version, v0 + 1);
    assert_eq!(
        st.session_history.undo_label(),
        Some("Move Clip Automation Points")
    );
    assert_eq!(clip_start(&st, id), 2.0, "the clip stays");
    st.edit_delete("Delete");
    let (ti, ci) = st.session.find_clip(id).expect("the clip is kept");
    let t: Vec<f64> = st.session.tracks[ti].clips[ci].props.lanes[0]
        .points
        .iter()
        .map(|p| p.time)
        .collect();
    assert!(near(&t, &[1.5, 2.0]), "{t:?}");
}

// ------------------------------------------------------------ header Mono

#[test]
fn a_midi_track_shows_mono_and_its_menu_at_every_header_height_and_view() {
    use crate::track_views::HeaderView;
    let mut missing = Vec::new();
    for view in [HeaderView::Mix, HeaderView::Routing, HeaderView::Effects] {
        for h in [40.0, 70.0, 120.0, 220.0] {
            let mut st = mt_state();
            let t = st.add_track_kind(af2_core::TrackKind::Midi);
            st.session.tracks.retain(|x| x.id == t);
            st.session.tracks[0].name = "Synthy".into();
            st.session.tracks[0].height = h;
            st.prefs.header_view = view;
            let mut w = ready(&mut st);
            w.find("Synthy").expect("the track's name");
            let hw = st.prefs.header_w;
            // A right-click on Mono offers Fold to Mono with the MIDI
            // track's Mono Input note.
            let mono = w.texts.iter().find(|x| x.0 == "Mono" && x.1.center().x < hw);
            let mut found = false;
            if let Some(at) = mono.map(|x| x.1.center()) {
                w.frame(&mut st, vec![Event::PointerMoved(at)]);
                w.frame(&mut st, vec![press2(at, true)]);
                w.frame(&mut st, vec![press2(at, false)]);
                w.frame(&mut st, vec![]);
                found = w.find("Fold to Mono after Effects").is_some()
                    && w.find("Mono Input (before Effects)").is_some();
            }
            if !found {
                missing.push(format!("{view:?} at {h}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "no Mono on the MIDI header: {missing:?}"
    );
}

#[test]
fn the_lanes_dropdown_offers_add_lane_first() {
    let (mut st, _) = lane_state(true);
    let mut w = ready(&mut st);
    let at = w.find("\u{25BE}").expect("the Lanes arrow");
    w.frame(&mut st, vec![Event::PointerMoved(at)]);
    w.frame(&mut st, vec![press(at, true)]);
    w.frame(&mut st, vec![press(at, false)]);
    w.frame(&mut st, vec![]);
    let add = w.find("Add Lane").expect("Add Lane in the dropdown");
    let show = w
        .find("Show Lanes over the Clips")
        .expect("Show Lanes in the dropdown");
    assert!(add.y < show.y, "Add Lane {add:?} above Show Lanes {show:?}");
}

// ------------------------------------------------------------ lines at the edge

/// A press `dy` points off the track lane's line at `t` seconds, the
/// line run flat at `frac` (0: bottom, 1: top) of the lane, then dragged
/// `drag` points down: the lane's points after, and the clip's start.
fn press_flat_track_line(t: f64, frac: f32, dy: f32, drag: f32) -> (Vec<(f64, f64)>, f64) {
    let (mut st, id) = lane_state(true);
    put_points(&mut st, &[0.5, 9.5], frac);
    let mut w = ready(&mut st);
    let from = lane_at(&w, &st, t, frac) + vec2(0.0, dy);
    if drag == 0.0 {
        click_with(&mut w, &mut st, from, Default::default());
    } else {
        w.drag(&mut st, from, from + vec2(0.0, drag), 8);
    }
    let pts = st.session.tracks[0].lanes[0]
        .points
        .iter()
        .map(|p| (p.time, p.value))
        .collect();
    (pts, clip_start(&st, id))
}

#[test]
fn a_press_on_a_track_line_run_along_the_top_or_bottom_adds_a_point_on_it() {
    let (lo, hi) = af2_core::automation::LaneTarget::Volume.range();
    let mut failed = Vec::new();
    // Over the clip (its title bar lies under a line at the top) and on
    // empty lane space; on the line, just above it and just below it.
    for (frac, want) in [(1.0, hi), (0.0, lo)] {
        for t in [4.0, 7.5] {
            for dy in [-4.0, 0.0, 4.0] {
                let (pts, start) = press_flat_track_line(t, frac, dy, 0.0);
                let ok = pts.len() == 3
                    && (pts[1].0 - t).abs() < 0.03
                    && (pts[1].1 - want).abs() < 1e-9
                    && start == 2.0;
                if !ok {
                    failed.push(format!("at {frac} t {t} dy {dy}: {pts:?}, clip at {start}"));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn a_press_drag_on_a_topped_out_track_line_adds_a_point_and_drags_it() {
    let (lo, hi) = af2_core::automation::LaneTarget::Volume.range();
    // From the top, over the clip's title bar, down to the middle.
    let (pts, start) = press_flat_track_line(4.0, 1.0, 0.0, 54.0);
    assert_eq!(pts.len(), 3, "{pts:?}");
    assert!((pts[1].1 - (lo + hi) / 2.0).abs() < 2.0, "{pts:?}");
    assert_eq!(start, 2.0, "the clip stays");
    // From the bottom, up to the middle.
    let (pts, start) = press_flat_track_line(4.0, 0.0, 0.0, -54.0);
    assert_eq!(pts.len(), 3, "{pts:?}");
    assert!((pts[1].1 - (lo + hi) / 2.0).abs() < 2.0, "{pts:?}");
    assert_eq!(start, 2.0, "the clip stays");
}

#[test]
fn a_point_on_a_topped_out_line_still_wins_over_adding() {
    let (mut st, _) = lane_state(true);
    put_points(&mut st, &[0.5, 4.0, 9.5], 1.0);
    let mut w = ready(&mut st);
    let at = lane_at(&w, &st, 4.0, 1.0) + vec2(4.0, 0.0);
    w.drag(&mut st, at, at + vec2(0.0, 54.0), 8);
    let pts = &st.session.tracks[0].lanes[0].points;
    assert_eq!(pts.len(), 3, "moved, not added: {pts:?}");
    assert!((pts[1].time - 4.0).abs() < 0.01, "{pts:?}");
    assert!(pts[1].value < volume_of(0.6), "{pts:?}");
}

/// [`press_flat_track_line`] for the clip's own volume line (clip lines
/// on), run flat at `value` dB: the clip lane's points after.
fn press_flat_clip_line(value: f64, dy: f32, drag: f32) -> (Vec<(f64, f64)>, f64) {
    let (mut st, id) = lane_state(false);
    st.prefs.clip_lines = true;
    {
        let c = &mut st.session.tracks[0].clips[0];
        let mut l = af2_core::automation::Lane::new(af2_core::automation::LaneTarget::Volume);
        for t in [0.5, 3.5] {
            l.points.push(af2_core::automation::LanePoint {
                time: t,
                value,
                curve: af2_core::automation::Curve::Linear,
            });
        }
        c.props.lanes.push(l);
    }
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let from = pos2(left + width * 0.4, clip_y(top, value) + dy);
    if drag == 0.0 {
        click_with(&mut w, &mut st, from, Default::default());
    } else {
        w.drag(&mut st, from, from + vec2(0.0, drag), 8);
    }
    let (ti, ci) = st.session.find_clip(id).unwrap();
    let pts = st.session.tracks[ti].clips[ci].props.lanes[0]
        .points
        .iter()
        .map(|p| (p.time, p.value))
        .collect();
    (pts, clip_start(&st, id))
}

#[test]
fn a_press_on_a_clip_line_run_along_the_top_or_bottom_adds_a_point_on_it() {
    let (lo, hi) = af2_core::automation::LaneTarget::Volume.range();
    let mut failed = Vec::new();
    for want in [hi, lo] {
        for dy in [-5.0, 0.0, 5.0] {
            let (pts, start) = press_flat_clip_line(want, dy, 0.0);
            let ok = pts.len() == 3
                && (pts[1].0 - 2.0).abs() < 0.03
                && (pts[1].1 - want).abs() < 1e-9
                && start == 2.0;
            if !ok {
                failed.push(format!("at {want} dy {dy}: {pts:?}, clip at {start}"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
    // Press-drag from the top down, and from the bottom up.
    for (want, drag) in [(hi, 46.0), (lo, -46.0)] {
        let (pts, start) = press_flat_clip_line(want, 0.0, drag);
        assert_eq!(pts.len(), 3, "{pts:?}");
        assert!((pts[1].1 - (lo + hi) / 2.0).abs() < 2.0, "{pts:?}");
        assert_eq!(start, 2.0, "the clip stays");
    }
}

// ------------------------------------------------------------ header Mono look

/// The word Mono drawn in a header: its centre, colour, whether its whole
/// button shows inside its clip, and the button's size.
#[derive(Debug)]
struct MonoLook {
    at: Pos2,
    col: egui::Color32,
    whole: bool,
    size: egui::Vec2,
}

fn mono_symbols(w: &Win, hw: f32) -> Vec<MonoLook> {
    let mut out = Vec::new();
    for (clip, s) in &w.shapes {
        let egui::Shape::Text(t) = s else {
            continue;
        };
        let at = t.visual_bounding_rect().center();
        if t.galley.text() != "Mono" || at.x > hw {
            continue;
        }
        // The button: the smallest rect drawn around the word.
        let button = w
            .shapes
            .iter()
            .filter_map(|(_, b)| match b {
                egui::Shape::Rect(r) if r.rect.contains(at) && r.rect.width() < 40.0 => {
                    Some(r.rect)
                }
                _ => None,
            })
            .min_by(|a, b| a.area().total_cmp(&b.area()));
        let Some(button) = button else {
            continue;
        };
        out.push(MonoLook {
            at,
            col: t.galley.job.sections[0].format.color,
            whole: clip.contains_rect(button),
            size: button.size(),
        });
    }
    out
}

#[test]
fn the_midi_mono_button_looks_like_the_audio_one_at_every_height() {
    // (on, look, height, MIDI)
    let mut looks: Vec<(bool, MonoLook, f32, bool)> = Vec::new();
    for h in [40.0, 70.0, 120.0, 220.0] {
        for on in [false, true] {
            let mut st = mt_state();
            let a = st.add_track_kind(af2_core::TrackKind::Audio);
            let m = st.add_track_kind(af2_core::TrackKind::Midi);
            st.session.tracks.retain(|x| x.id == a || x.id == m);
            for t in &mut st.session.tracks {
                t.height = h;
                t.mono = on;
            }
            let w = ready(&mut st);
            let (_, _, top) = w.lanes(&st);
            let found = mono_symbols(&w, st.prefs.header_w);
            let midi_rows = top + h..top + 2.0 * h;
            let n_midi = found.iter().filter(|f| midi_rows.contains(&f.at.y)).count();
            assert_eq!(n_midi, 1, "one Mono on the MIDI header at {h}: {found:?}");
            // The two headers' (not the master's).
            for f in found
                .into_iter()
                .filter(|f| f.at.y >= top && f.at.y < top + 2.0 * h)
            {
                assert!(f.whole, "the whole Mono button shows at {h}: {f:?}");
                let midi = midi_rows.contains(&f.at.y);
                looks.push((on, f, h, midi));
            }
        }
    }
    assert!(
        looks.iter().any(|l| !l.3),
        "the audio header's Mono was found"
    );
    for on in [false, true] {
        let audio = looks.iter().find(|l| l.0 == on && !l.3).unwrap();
        for l in looks.iter().filter(|l| l.0 == on) {
            let same = (l.1.col, l.1.size) == (audio.1.col, audio.1.size);
            assert!(
                same,
                "Mono looks the same everywhere (on: {on}): {l:?} vs audio {audio:?}"
            );
        }
    }
    // A MIDI track's Mono Input lights it as Fold to Mono does.
    let mut st = mt_state();
    let m = st.add_track_kind(af2_core::TrackKind::Midi);
    st.session.tracks.retain(|x| x.id == m);
    st.session.tracks[0].height = 70.0;
    st.session.tracks[0].mono_input = true;
    let w = ready(&mut st);
    let lit = looks.iter().find(|l| l.0).unwrap().1.col;
    let (_, _, top) = w.lanes(&st);
    let found: Vec<_> = mono_symbols(&w, st.prefs.header_w)
        .into_iter()
        .filter(|f| f.at.y >= top && f.at.y < top + 70.0)
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].col, lit, "Mono Input lights the MIDI Mono");
}

/// Turning a track header's knobs and clicking its keys, with a long Files
/// list beside it, never picks files in the list.
#[test]
fn header_knobs_and_keys_never_pick_files() {
    let mut st = mt_state();
    for k in 0..60 {
        add_file(&mut st, &format!("stem {k}.wav"), 1);
    }
    let t = st.add_track_kind(af2_core::TrackKind::Audio);
    st.session.tracks.retain(|x| x.id == t);
    st.session.tracks[0].height = 120.0;
    st.files_ui.set_picked([]);
    let mut w = Win::new(true);
    for _ in 0..3 {
        w.frame(&mut st, vec![]);
    }
    let vol = w.find("+0").expect("the volume value shows");
    // The knob is just left of its value.
    let knob = vol - vec2(14.0, 0.0);
    w.drag(&mut st, knob, knob - vec2(0.0, 40.0), 8);
    assert!(st.session.tracks[0].volume_db > 0.0, "the knob turned");
    assert!(st.files_ui.picked_items().is_empty(), "turning a knob picked files");
    let m = w.find("M").expect("Mute key");
    w.frame(&mut st, vec![Event::PointerMoved(m)]);
    w.frame(&mut st, vec![press(m, true)]);
    w.frame(&mut st, vec![press(m, false)]);
    w.frame(&mut st, vec![]);
    assert!(st.session.tracks[0].mute);
    assert!(st.files_ui.picked_items().is_empty(), "clicking Mute picked files");
}

fn click(w: &mut Win, st: &mut State, at: Pos2) {
    w.frame(st, vec![Event::PointerMoved(at)]);
    w.frame(st, vec![press(at, true)]);
    w.frame(st, vec![press(at, false)]);
}

/// Double-clicking the volume or pan number in a header types a value in.
#[test]
fn a_header_value_double_clicked_takes_a_typed_value() {
    let mut st = mt_state();
    let t = st.add_track_kind(af2_core::TrackKind::Audio);
    st.session.tracks.retain(|x| x.id == t);
    st.session.tracks[0].height = 120.0;
    let mut w = Win::new(false);
    for _ in 0..3 {
        w.frame(&mut st, vec![]);
    }
    let vol = w.find("+0").expect("the volume value shows");
    click(&mut w, &mut st, vol);
    click(&mut w, &mut st, vol);
    w.frame(&mut st, vec![]);
    w.frame(
        &mut st,
        vec![
            Event::Text("-6.5 dB".into()),
        ],
    );
    w.frame(
        &mut st,
        vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    w.frame(&mut st, vec![]);
    assert_eq!(st.session.tracks[0].volume_db, -6.5);
    // The pan takes "L30".
    let pan = w
        .texts
        .iter()
        .filter(|x| x.0 == "C" && (x.1.center().y - vol.y).abs() < 4.0 && x.1.center().x > vol.x)
        .map(|x| x.1.center())
        .next()
        .expect("the pan value shows");
    // Long enough after the volume clicks that these are a fresh pair.
    for _ in 0..40 {
        w.frame(&mut st, vec![]);
    }
    click(&mut w, &mut st, pan);
    click(&mut w, &mut st, pan);
    w.frame(&mut st, vec![]);
    w.frame(
        &mut st,
        vec![
            Event::Text("L30".into()),
        ],
    );
    w.frame(
        &mut st,
        vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    w.frame(&mut st, vec![]);
    assert!((st.session.tracks[0].pan + 0.3).abs() < 1e-6, "pan {}", st.session.tracks[0].pan);
    // Undo takes it back.
    st.undo();
    assert_eq!(st.session.tracks[0].pan, 0.0);
    // Clicking away keeps a typed value; Escape drops one.
    let type_in = |w: &mut Win, st: &mut State, at: Pos2, text: &str| {
        for _ in 0..40 {
            w.frame(st, vec![]);
        }
        click(w, st, at);
        click(w, st, at);
        w.frame(st, vec![]);
        w.frame(st, vec![Event::Text(text.into())]);
    };
    let vol = w.texts.iter().find(|x| x.0 == "-6.5").expect("volume shows").1.center();
    type_in(&mut w, &mut st, vol, "-3");
    click(&mut w, &mut st, pos2(vol.x + 500.0, vol.y + 300.0));
    w.frame(&mut st, vec![]);
    assert_eq!(st.session.tracks[0].volume_db, -3.0);
    let vol = w.texts.iter().find(|x| x.0 == "-3.0" || x.0 == "-3").expect("volume shows").1.center();
    type_in(&mut w, &mut st, vol, "-9");
    w.frame(
        &mut st,
        vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    w.frame(&mut st, vec![]);
    assert_eq!(st.session.tracks[0].volume_db, -3.0);
}

/// Double-click one header's volume, Shift-double-click another's: both
/// are typed into at once (same text, both highlighted at first), and
/// Enter sets them all in one undo step.
#[test]
fn shift_double_clicked_values_are_typed_into_together() {
    let mut st = mt_state();
    let a = st.add_track_kind(af2_core::TrackKind::Audio);
    let b = st.add_track_kind(af2_core::TrackKind::Audio);
    let c = st.add_track_kind(af2_core::TrackKind::Audio);
    st.session.tracks.retain(|x| [a, b, c].contains(&x.id));
    for t in &mut st.session.tracks {
        t.height = 120.0;
    }
    st.session.tracks[2].volume_db = -2.0;
    let mut w = Win::new(false);
    for _ in 0..3 {
        w.frame(&mut st, vec![]);
    }
    let mut vols: Vec<Pos2> = w
        .texts
        .iter()
        .filter(|x| x.0 == "+0" || x.0 == "-2.0" || x.0 == "-2")
        .map(|x| x.1.center())
        .collect();
    vols.sort_by(|p, q| p.y.total_cmp(&q.y));
    assert_eq!(vols.pop().map(|_| vols.len()), Some(3), "three tracks' volume values, then the Master's");
    click(&mut w, &mut st, vols[0]);
    click(&mut w, &mut st, vols[0]);
    w.frame(&mut st, vec![]);
    for _ in 0..40 {
        w.frame(&mut st, vec![]);
    }
    // Shift-double-click the third track's value.
    w.mods = egui::Modifiers::SHIFT;
    click(&mut w, &mut st, vols[2]);
    click(&mut w, &mut st, vols[2]);
    w.mods = Default::default();
    w.frame(&mut st, vec![]);
    w.frame(&mut st, vec![]);
    // Both show the first one's text, highlighted, ready to be replaced.
    let col = vols[0].x;
    let shown = |w: &Win, t: &str| {
        w.texts.iter().filter(|x| x.0 == t && (x.1.center().x - col).abs() < 20.0).count()
    };
    assert_eq!(shown(&w, "0"), 2, "both show the value being typed");
    w.frame(&mut st, vec![Event::Text("-45".into())]);
    w.frame(
        &mut st,
        vec![Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    w.frame(&mut st, vec![]);
    assert_eq!(shown(&w, "-4"), 2, "typing and Backspace show in both");
    w.frame(
        &mut st,
        vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    w.frame(&mut st, vec![]);
    w.frame(&mut st, vec![]);
    let v = |st: &State| st.session.tracks.iter().map(|t| t.volume_db).collect::<Vec<_>>();
    assert_eq!(v(&st), [-4.0, 0.0, -4.0]);
    st.undo();
    assert_eq!(v(&st), [0.0, 0.0, -2.0]);
}

/// Four tracks typed into together, then a click away somewhere: every
/// one of them takes the typed value.
#[test]
fn a_click_away_sets_every_track_typed_into() {
    for (name, away) in [
        ("lane", vec2(700.0, 0.0)),
        ("clip", vec2(450.0, 0.0)),
        ("header gap", vec2(60.0, 40.0)),
        ("toolbar", vec2(400.0, -1.0)),
    ] {
        let mut st = mt_state();
        let doc = add_file(&mut st, "take.wav", 8);
        let ids: Vec<_> = (0..4).map(|_| st.add_track_kind(af2_core::TrackKind::Audio)).collect();
        st.session.tracks.retain(|x| ids.contains(&x.id));
        for (k, t) in ids.iter().enumerate() {
            st.place_doc(doc, *t, 2.0);
            st.session.tracks[k].height = 120.0;
        }
        let mut w = Win::new(false);
        for _ in 0..3 {
            w.frame(&mut st, vec![]);
        }
        let mut vols: Vec<Pos2> = w.texts.iter().filter(|x| x.0 == "+0").map(|x| x.1.center()).collect();
        vols.sort_by(|p, q| p.y.total_cmp(&q.y));
        assert_eq!(vols.pop().map(|_| vols.len()), Some(4), "four tracks' volume values, then the Master's");
        let gap = |w: &mut Win, st: &mut State| {
            for _ in 0..40 {
                w.frame(st, vec![]);
            }
        };
        click(&mut w, &mut st, vols[3]);
        click(&mut w, &mut st, vols[3]);
        // Shift-double-clicked one after another, quickly.
        gap(&mut w, &mut st);
        for v in &vols[..3] {
            w.mods = egui::Modifiers::SHIFT;
            click(&mut w, &mut st, *v);
            click(&mut w, &mut st, *v);
            w.mods = Default::default();
        }
        w.frame(&mut st, vec![]);
        w.frame(&mut st, vec![Event::Text("-7.5".into())]);
        w.frame(&mut st, vec![]);
        let at = if away.y < 0.0 {
            pos2(away.x, 20.0)
        } else {
            pos2(vols[1].x + away.x - 60.0 + 60.0 * (away.y > 0.0) as u8 as f32 * 0.0, vols[1].y + away.y)
        };
        gap(&mut w, &mut st);
        click(&mut w, &mut st, at);
        gap(&mut w, &mut st);
        let v: Vec<f32> = st.session.tracks.iter().map(|t| t.volume_db).collect();
        assert_eq!(v, [-7.5; 4], "clicked away on the {name}");
    }
}

/// The Razor cuts a clip below its title bar, also on a press that moves
/// before letting go; on the title bar it works as the Move tool: a
/// click picks the clip, a drag moves it, and nothing is cut.
#[test]
fn the_razor_cuts_below_the_title_bar_and_moves_by_it() {
    // (where, how far down the clip, how far the press moves, cuts)
    for (name, dy, wobble, cuts) in [
        ("body", 60.0, 0.0, true),
        ("body, moved a little", 60.0, 6.0, true),
        ("body, dragged", 60.0, 25.0, true),
        ("title", 9.0, 0.0, false),
        ("title, dragged", 9.0, 40.0, false),
    ] {
        let (mut st, id) = lane_state(false);
        st.tool = crate::state::Tool::Razor;
        st.selected_clip = None;
        let mut w = ready(&mut st);
        let (left, width, top) = w.lanes(&st);
        // The clip runs 2..6 s of a 10 s view; at 4 s.
        let x = left + width * 0.4;
        let at = pos2(x, top + dy);
        w.frame(&mut st, vec![Event::PointerMoved(at)]);
        w.frame(&mut st, vec![press(at, true)]);
        if wobble > 0.0 {
            for k in 1..=4 {
                w.frame(&mut st, vec![Event::PointerMoved(at + vec2(wobble * k as f32 / 4.0, 0.0))]);
            }
        }
        let end = at + vec2(wobble, 0.0);
        w.frame(&mut st, vec![press(end, false)]);
        for _ in 0..3 {
            w.frame(&mut st, vec![]);
        }
        let n = st.session.tracks[0].clips.len();
        if cuts {
            assert_eq!(n, 2, "cut on the {name}");
            assert_eq!(clip_start(&st, id), 2.0, "not moved ({name})");
        } else {
            assert_eq!(n, 1, "not cut on the {name}");
            assert_eq!(st.selected_clip, Some(id), "picked ({name})");
            let moved = clip_start(&st, id) - 2.0;
            if wobble > 0.0 {
                assert!(moved > 0.1, "moved by its title ({name}): {moved}");
            } else {
                assert_eq!(moved, 0.0, "a click leaves it ({name})");
            }
        }
    }
}

/// On a clip's edge the Razor trims as the Move tool does: a drag in
/// from the right edge shortens the clip and nothing is cut.
#[test]
fn the_razor_trims_by_a_clip_edge_and_does_not_cut() {
    let (mut st, id) = lane_state(false);
    st.tool = crate::state::Tool::Razor;
    st.selected_clip = None;
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    // The clip runs 2..6 s of a 10 s view: its right edge, then 1 s in.
    let at = pos2(left + width * 0.6 - 2.0, top + 60.0);
    let to = pos2(left + width * 0.5, top + 60.0);
    w.frame(&mut st, vec![Event::PointerMoved(at)]);
    w.frame(&mut st, vec![press(at, true)]);
    for k in 1..=6 {
        w.frame(&mut st, vec![Event::PointerMoved(at + (to - at) * (k as f32 / 6.0))]);
    }
    w.frame(&mut st, vec![press(to, false)]);
    for _ in 0..3 {
        w.frame(&mut st, vec![]);
    }
    assert_eq!(st.session.tracks[0].clips.len(), 1, "not cut");
    let c = &st.session.tracks[0].clips[0];
    assert_eq!(c.id, id);
    assert!((c.end() - 5.0).abs() < 0.1, "trimmed to about 5 s: {}", c.end());
}

/// A click away from a time selection clears it, on a clip too, and a
/// click that moved a pixel leaves no sliver behind.
#[test]
fn clicking_away_clears_the_time_selection() {
    let (mut st, _) = lane_state(false);
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let x = |t: f32| left + width * t / 10.0;
    // On the clip (2..6 s): a clip click clears the selection.
    st.session_sel = Some((1.0, 8.0));
    click(&mut w, &mut st, pos2(x(4.0), top + 70.0));
    w.frame(&mut st, vec![]);
    assert_eq!(st.session_sel, None, "a click on a clip");
    // A wobbly click on empty space (Time Selection tool).
    st.tool = crate::state::Tool::TimeSelect;
    st.session_sel = Some((1.0, 8.0));
    let at = pos2(x(8.5), top + 70.0);
    w.drag(&mut st, at, at + vec2(1.5, 0.0), 2);
    assert_eq!(st.session_sel, None, "a click that moved a pixel");
}

/// The header FX view lists a track's effects by their rack rows and
/// names; a name dragged onto another track's header copies the effect.
#[test]
fn header_fx_rows_match_the_rack_and_drag_copy_to_another_track() {
    let mut st = mt_state();
    st.prefs.header_view = crate::track_views::HeaderView::Effects;
    let a = st.add_track_kind(af2_core::TrackKind::Audio);
    let b = st.add_track_kind(af2_core::TrackKind::Audio);
    st.session.tracks.retain(|x| x.id == a || x.id == b);
    for t in &mut st.session.tracks {
        t.height = 120.0;
    }
    let mut slot = crate::rack::new_slot("compressor");
    slot.position = Some(2);
    st.session.tracks[0].chain.push(slot);
    let name = crate::rack::slot_name(&st.session.tracks[0].chain[0]);
    let mut w = Win::new(false);
    for _ in 0..3 {
        w.frame(&mut st, vec![]);
    }
    // Row 3, as the Track Effects rack numbers it.
    let from = w.find(&name).unwrap_or_else(|| panic!("{name} shows"));
    assert!(
        w.texts.iter().any(|x| x.0 == "3" && (x.1.center().y - from.y).abs() < 3.0 && x.1.center().x < from.x),
        "numbered 3, in its own column"
    );
    let to = pos2(from.x, from.y + 120.0);
    w.drag(&mut st, from, to, 10);
    let copied: Vec<_> = st.session.tracks[1].chain.iter().map(|s| s.effect.clone()).collect();
    assert_eq!(copied, ["compressor"]);
    assert_eq!(st.session.tracks[0].chain.len(), 1, "the original stays");
    st.undo();
    assert!(st.session.tracks[1].chain.is_empty());
}

/// Delete after clicking an effect in the rack removes that effect.
#[test]
fn delete_removes_the_picked_rack_effect() {
    let mut st = mt_state();
    let a = st.add_track_kind(af2_core::TrackKind::Audio);
    st.session.tracks.retain(|x| x.id == a);
    st.session.tracks[0].chain.push(crate::rack::new_slot("compressor"));
    st.session.tracks[0].chain.push(crate::rack::new_slot("compressor"));
    st.rack_row = Some((0, 1));
    assert!(crate::rack::delete_picked(&mut st));
    assert_eq!(st.session.tracks[0].chain.len(), 1);
    // An empty row: nothing to delete.
    st.rack_row = Some((0, 5));
    assert!(!crate::rack::delete_picked(&mut st));
    st.undo();
    assert_eq!(st.session.tracks[0].chain.len(), 2);
}

/// A long session clip zoomed right in: its hatching, striped title and
/// dashed frame are drawn only where they show (a whole six-minute clip
/// dashed every 10 px at this zoom is millions of shapes a frame).
#[test]
fn a_long_session_clip_zoomed_in_draws_only_what_shows() {
    let mut st = mt_state();
    let doc = add_file(&mut st, "drums.wav", 360);
    let t = st.session.tracks[0].id;
    st.place_doc(doc, t, 0.0);
    let m = st.session.tracks[0].clips[0].media;
    st.session.linked.insert(
        m,
        af2_core::session::LinkedSession {
            path: "C:/nowhere/drums.af2".into(),
            stamp: String::new(),
        },
    );
    st.session_view = View {
        start: 120.0,
        len: 0.05,
    };
    let mut w = Win::new(false);
    w.frame(&mut st, vec![]);
    w.frame(&mut st, vec![]);
    assert!(w.shapes.len() < 20_000, "{} shapes", w.shapes.len());
}

/// Two selected clips on two tracks: A (2..6 s, on top) and B (2..5 s,
/// a 0.5 s fade out), with the drag on A's right edge to `to` seconds.
fn group_trim(to: f64) -> (f64, f64, f64) {
    let (mut st, a) = lane_state(false);
    let doc = add_file(&mut st, "b.wav", 8);
    let t2 = st.add_track_kind(af2_core::TrackKind::Audio);
    st.place_doc(doc, t2, 2.0);
    let k2 = st.session.tracks.iter().position(|t| t.id == t2).unwrap();
    st.session.tracks[k2].height = 120.0;
    let b = st.session.tracks[k2].clips[0].id;
    {
        let c = &mut st.session.tracks[k2].clips[0];
        c.length = 3.0;
        c.fade_in = 0.0;
        c.fade_out = 0.5;
    }
    st.selected_clip = Some(a);
    st.clip_sel = vec![a, b];
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let x = |s: f64| left + width * (s / 10.0) as f32;
    w.drag(&mut st, pos2(x(6.0) - 2.0, top + 60.0), pos2(x(to), top + 60.0), 8);
    let end = |id| {
        let (ti, ci) = st.session.find_clip(id).unwrap();
        st.session.tracks[ti].clips[ci].end()
    };
    let (ti, ci) = st.session.find_clip(b).unwrap();
    (end(a), end(b), st.session.tracks[ti].clips[ci].fade_out)
}

#[test]
fn a_group_edge_drag_waits_for_each_edge_then_takes_it_along() {
    // In to 5.5 s: B's end (5 s) is not reached; it waits.
    let (a, b, fade) = group_trim(5.5);
    assert!((a - 5.5).abs() < 0.05, "A follows the pointer: {a}");
    assert!((b - 5.0).abs() < 1e-9, "B waits: {b}");
    assert!((fade - 0.5).abs() < 1e-9);
    // In to 4.7 s: past B's end, B comes along; its fade stays put in
    // time, so it is cut short.
    let (a, b, fade) = group_trim(4.7);
    assert!((a - 4.7).abs() < 0.05 && (b - a).abs() < 1e-9, "{a} {b}");
    assert!((fade - (0.5 - (5.0 - b))).abs() < 1e-9, "fade cut short: {fade}");
    // In to 4.2 s: past B's whole fade, the fade is gone.
    let (_, _, fade) = group_trim(4.2);
    assert_eq!(fade, 0.0, "cropped past, the fade is off");
    // Out to 7 s: B's end was passed on the way, so it goes all the way out.
    let (a, b, fade) = group_trim(7.0);
    assert!((a - 7.0).abs() < 0.05 && (b - a).abs() < 1e-9, "{a} {b}");
    assert!((fade - 0.5).abs() < 1e-9, "pulled out, the fade keeps its length");
}

/// A crossfade: A (2..6 s) under B (5..8 s), crossing over 5..6 s. B's
/// fade-in handle dragged from 6 s to `to`: where A ends and both fades.
fn crossfade_drag(to: f64) -> (f64, f64, f64) {
    let (mut st, a) = lane_state(false);
    let doc = add_file(&mut st, "b.wav", 8);
    let t = st.session.tracks[0].id;
    st.place_doc(doc, t, 5.0);
    let b = st.session.tracks[0].clips.iter().find(|c| c.id != a).unwrap().id;
    for c in &mut st.session.tracks[0].clips {
        if c.id == a {
            c.fade_out = 1.0;
        } else {
            c.length = 3.0;
            c.fade_in = 1.0;
            c.fade_out = 0.0;
        }
    }
    let _ = b;
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let x = |s: f64| left + width * (s / 10.0) as f32;
    w.drag(&mut st, pos2(x(6.0), top + 22.0), pos2(x(to), top + 22.0), 8);
    let get = |id| {
        let (ti, ci) = st.session.find_clip(id).unwrap();
        st.session.tracks[ti].clips[ci].clone()
    };
    let (ca, cb) = (get(a), get(b));
    (ca.end(), ca.fade_out, cb.fade_in)
}

#[test]
fn a_crossfade_handle_takes_the_clip_under_it_along() {
    // Out to 7 s: A reaches on to 7 s and both fades cover 5..7 s.
    let (end, out, inn) = crossfade_drag(7.0);
    assert!((end - 7.0).abs() < 0.05, "A's end follows the handle: {end}");
    assert!((out - inn).abs() < 1e-9 && (out - (end - 5.0)).abs() < 1e-9, "{out} {inn}");
    // In to 5.5 s: A is cut back to 5.5 s.
    let (end, out, inn) = crossfade_drag(5.5);
    assert!((end - 5.5).abs() < 0.05, "A's end follows the handle in: {end}");
    assert!((out - inn).abs() < 1e-9 && (out - 0.5).abs() < 0.05, "{out} {inn}");
}

#[test]
fn the_razor_cuts_through_every_selected_clip() {
    let (mut st, a) = lane_state(false);
    let doc = add_file(&mut st, "b.wav", 8);
    let t2 = st.add_track_kind(af2_core::TrackKind::Audio);
    st.place_doc(doc, t2, 2.0);
    let k2 = st.session.tracks.iter().position(|t| t.id == t2).unwrap();
    let b = st.session.tracks[k2].clips[0].id;
    st.selected_clip = Some(a);
    st.clip_sel = vec![a, b];
    st.tool = crate::state::Tool::Razor;
    let mut w = ready(&mut st);
    let (left, width, top) = w.lanes(&st);
    let at = pos2(left + width * 0.4, top + 60.0);
    w.frame(&mut st, vec![Event::PointerMoved(at)]);
    w.frame(&mut st, vec![press(at, true)]);
    w.frame(&mut st, vec![press(at, false)]);
    w.frame(&mut st, vec![]);
    assert_eq!(st.session.tracks[0].clips.len(), 2);
    assert_eq!(st.session.tracks[k2].clips.len(), 2, "the other selected clip is cut too");
}

// ------------------------------------------------------------ adding tracks by right-click

/// A right-click at `at`, then a click on the menu's item `item` (through
/// its submenu `sub` when given).
fn pick_from_menu(w: &mut Win, st: &mut State, at: Pos2, sub: Option<&str>, item: &str) {
    w.frame(st, vec![Event::PointerMoved(at)]);
    w.frame(st, vec![press2(at, true)]);
    w.frame(st, vec![press2(at, false)]);
    for _ in 0..3 {
        w.frame(st, vec![]);
    }
    for name in sub.into_iter().chain([item]) {
        // (A submenu's text ends in its arrow.)
        let p = w
            .texts
            .iter()
            .rfind(|t| t.0 == name)
            .unwrap_or_else(|| panic!("no {name:?} from {at:?}: {:?}", w.texts))
            .1
            .center();
        w.frame(st, vec![Event::PointerMoved(p)]);
        w.frame(st, vec![press(p, true)]);
        w.frame(st, vec![press(p, false)]);
        for _ in 0..3 {
            w.frame(st, vec![]);
        }
    }
}

#[test]
fn a_right_click_adds_a_track_on_the_side_of_the_nearest_edge() {
    use af2_core::TrackKind;
    let count = 12;
    for h in [super::MIN_TRACK_H, 48.0, 80.0, 200.0] {
        for scroll in [0.0f32, 37.0] {
            for (x, lower) in [
                // The colour tab, the lane, and the header's bottom edge.
                (4.0, false),
                (4.0, true),
                (900.0, false),
                (900.0, true),
                (100.0, true),
            ] {
                let mut st = mt_state();
                st.session.tracks.clear();
                for _ in 0..count {
                    st.add_track_kind(TrackKind::Audio);
                }
                for t in &mut st.session.tracks {
                    t.height = h;
                }
                let before: Vec<_> = st.session.tracks.iter().map(|t| t.id).collect();
                let mut w = ready(&mut st);
                // Scrolled only when there is more than fits.
                w.caches.drag.scroll_y = scroll;
                w.frame(&mut st, vec![]);
                let scroll = w.caches.drag.scroll_y;
                let (_, _, top) = w.lanes(&st);
                let k = 1;
                let y = top - scroll + h * k as f32;
                let y = match (x == 100.0, lower) {
                    (true, _) => y + h - 2.0,
                    (_, true) => y + h * 0.5 + 2.0,
                    (_, false) => y + h * 0.5 - 2.0,
                };
                let side = if lower { "Below" } else { "Above" };
                let item = format!("Add MIDI Track {side}");
                pick_from_menu(&mut w, &mut st, pos2(x, y), None, &item);
                let now: Vec<_> = st.session.tracks.iter().map(|t| t.id).collect();
                assert_eq!(now.len(), count + 1, "{h} {scroll} {x} {lower}");
                let at = k + lower as usize;
                assert_eq!(st.session.tracks[at].kind, TrackKind::Midi, "{h} {scroll} {x} {lower}");
                assert_eq!(st.selected_track, Some(now[at]));
                st.undo();
                let back: Vec<_> = st.session.tracks.iter().map(|t| t.id).collect();
                assert_eq!(back, before, "one step");
            }
        }
    }
}

#[test]
fn a_right_click_under_the_last_track_adds_at_the_end() {
    use af2_core::TrackKind;
    for x in [60.0, 900.0] {
        let mut st = mt_state();
        st.session.tracks.clear();
        for _ in 0..3 {
            st.add_track_kind(TrackKind::Audio);
        }
        for t in &mut st.session.tracks {
            t.height = 60.0;
        }
        // (The first is selected: it does not matter here.)
        st.selected_track = Some(st.session.tracks[0].id);
        let mut w = ready(&mut st);
        let (_, _, top) = w.lanes(&st);
        let at = pos2(x, top + 3.0 * 60.0 + 200.0);
        pick_from_menu(&mut w, &mut st, at, Some("Track"), "Add Bus Track");
        let kinds: Vec<_> = st.session.tracks.iter().map(|t| t.kind).collect();
        assert_eq!(kinds.len(), 4);
        assert_eq!(kinds[3], TrackKind::Bus);
    }
}

// ------------------------------------------------------------ dragging files in

/// What dragging files over the session costs: each frame's time (drawn
/// and turned into triangles) with no drag, and with 1, 10 and 64 files,
/// the first one long; and the time a playing mix takes for a block
/// meanwhile. `AF2_DRAG=<folder of audio> cargo test --release -p audiform2
/// -- --ignored dragging_files_costs --nocapture`
#[test]
#[ignore]
fn dragging_files_costs() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let dir = std::env::var("AF2_DRAG").expect("AF2_DRAG");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| !p.extension().is_some_and(|e| e == "mp4" || e == "mkv"))
        .collect();
    files.sort();
    use crate::memstat::private_mb as memory;
    let pick = |v: &mut Vec<f64>| -> String {
        v.sort_by(f64::total_cmp);
        let at = |q: f64| v[((v.len() - 1) as f64 * q) as usize];
        format!("median {:.2} ms, 99% {:.2} ms, worst {:.2} ms", at(0.5), at(0.99), at(1.0))
    };
    for row_h in [80.0, 24.0] {
        for n in [0usize, 1, 10, 64] {
            let mut st = mt_state();
            let doc = add_file(&mut st, "take.wav", 30);
            st.session.tracks.clear();
            for _ in 0..12 {
                let t = st.add_track_kind(af2_core::TrackKind::Audio);
                st.place_doc(doc, t, 1.0);
            }
            for t in &mut st.session.tracks {
                t.height = row_h;
            }
            // An hour in view, as after a long file came in.
            st.session_view = View {
                start: 0.0,
                len: 600.0,
            };
            // A mix playing at its own pace beside it: a
            // block every 5 ms.
            let program = af2_engine::mix_program(&st.session, &|m| st.heard_media(m), 48_000);
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let halt = stop.clone();
            let player = std::thread::spawn(move || {
                let mut blocks = Vec::new();
                let (mut due, mut from) = (Instant::now(), Instant::now());
                af2_engine::render_each(program, 48_000, 0.0, 30.0, false, |_| {
                    blocks.push(from.elapsed().as_secs_f64() * 1e3);
                    due += Duration::from_millis(5);
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    from = Instant::now();
                    !halt.load(Ordering::Relaxed)
                });
                blocks
            });
            let ctx = egui::Context::default();
            let mut caches = Caches::default();
            let mut times = Vec::new();
            let (mut first, mut drawn) = (0.0, 0);
            let mut before = 0.0;
            let began = Instant::now();
            // (A moment without the drag first, then about 6 s of it.)
            for k in 0..430 {
                let here = k >= 60 && n > 0;
                if k == 60 {
                    before = memory();
                }
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(W, H))),
                    events: vec![Event::PointerMoved(pos2(
                        400.0 + (k as f32 * 0.05).sin() * 60.0,
                        90.0 + (k % 200) as f32,
                    ))],
                    time: Some(k as f64 / 60.0),
                    hovered_files: files
                        .iter()
                        .take(if here { n } else { 0 })
                        .map(|p| egui::HoveredFile {
                            path: Some(p.clone()),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                };
                let t = Instant::now();
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none())
                        .show(ctx, |ui| editor(ui, &mut st, &mut caches));
                });
                let tris = ctx.tessellate(out.shapes, 1.0);
                let ms = t.elapsed().as_secs_f64() * 1e3;
                drawn = tris
                    .iter()
                    .map(|p| match &p.primitive {
                        egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                        _ => 0,
                    })
                    .sum::<usize>();
                if k == 60 {
                    first = ms;
                }
                if k >= 60 {
                    times.push(ms);
                }
                let due = Duration::from_secs_f64((k + 1) as f64 / 60.0);
                std::thread::sleep(due.saturating_sub(began.elapsed()));
            }
            let more = memory() - before;
            stop.store(true, Ordering::Relaxed);
            let mut blocks = player.join().unwrap();
            blocks.drain(..blocks.len().min(200));
            eprintln!(
                "{n:2} files, rows {row_h}: first frame {first:.2} ms; frames {}; playback blocks {}; {more:+.1} MB; {drawn} vertices",
                pick(&mut times),
                pick(&mut blocks),
            );
        }
    }
}

// ------------------------------------------------------------ MIDI file drops

mod midi_drops {
    use super::*;
    use crate::sessions::{OsDrop, TempoPick};
    use af2_core::midi::{MidiNote, Tempo};
    use af2_core::{Session, TrackKind};
    use std::path::{Path, PathBuf};

    /// A folder of its own for a test, gone with it.
    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("af2-midi-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        }
        /// A `.mid` with a track for each of `parts`: a note a beat long on
        /// its first beat and another on its third, at 120 BPM in 4/4.
        fn mid(&self, name: &str, parts: &[&str]) -> PathBuf {
            self.mid_at(name, parts, Tempo::default())
        }
        fn mid_at(&self, name: &str, parts: &[&str], tempo: Tempo) -> PathBuf {
            let mut s = Session::new("x", 48_000, 0);
            s.tempo = tempo;
            for (k, part) in parts.iter().enumerate() {
                let t = s.add_track_of(TrackKind::Midi);
                let id = s.alloc_id();
                let mut c = af2_core::midi::MidiClip::new(id, "c", 0.0, 4.0);
                for start in [0.0, 2.0] {
                    c.notes.push(MidiNote {
                        pitch: 60 + k as u8,
                        start,
                        length: 1.0,
                        velocity: 100,
                        channel: 0,
                        pan: 0.0,
                        cents: 0.0,
                    });
                }
                let t = s.track_mut(t).unwrap();
                t.name = part.to_string();
                t.midi.push(c);
            }
            self.put(name, &af2_interop::smf::write(&s).unwrap())
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An audio track and a MIDI track under it, 10 s in view.
    fn state() -> State {
        let mut st = mt_state();
        st.add_track_kind(TrackKind::Audio);
        st.add_track_kind(TrackKind::Midi);
        let n = st.session.tracks.len();
        st.session.tracks.drain(..n - 2);
        for t in &mut st.session.tracks {
            t.height = 80.0;
        }
        st.session_history = Default::default();
        st
    }

    const AUDIO: usize = 0;
    const MIDI: usize = 1;
    const BELOW: usize = 3;

    /// Where `t` seconds on row `row` is (rows 80 high).
    fn at(w: &Win, st: &State, row: usize, t: f64) -> Pos2 {
        let (left, width, top) = w.lanes(st);
        pos2(left + width * (t / 10.0) as f32, top + row as f32 * 80.0 + 40.0)
    }

    /// Lets go of `paths` from the file manager over `row` at `t`, and
    /// waits for any audio among them.
    fn let_go(w: &mut Win, st: &mut State, paths: &[PathBuf], row: usize, t: f64) {
        st.sessions.os_drop = Some(OsDrop {
            paths: paths.to_vec(),
            pos: Some(at(w, st, row, t)),
            alt: w.mods.alt,
        });
        w.frame(st, vec![]);
        for _ in 0..2000 {
            st.poll_jobs();
            st.finish_batches();
            if st.jobs.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        w.frame(st, vec![]);
    }

    fn errors(st: &State) -> Vec<&str> {
        st.toasts
            .iter()
            .filter(|t| t.error)
            .map(|t| t.text.as_str())
            .collect()
    }

    /// (name, kind, [(clip name, start, notes)]) of each track.
    type Row = (String, TrackKind, Vec<(String, f64, usize)>);
    fn rows(st: &State) -> Vec<Row> {
        st.session
            .tracks
            .iter()
            .map(|t| {
                let clips = t.midi.iter().map(|c| (c.name.clone(), c.start, c.notes.len()));
                (t.name.clone(), t.kind, clips.collect())
            })
            .collect()
    }

    #[test]
    fn a_file_on_an_audio_track_or_below_makes_a_midi_track_named_after_it() {
        let d = Dir::new("new");
        let p = d.mid("My Tune.mid", &["Lead"]);
        for row in [AUDIO, BELOW] {
            let mut st = state();
            let before = st.session.clone();
            let mut w = ready(&mut st);
            // 3.1 s is beat 6.2: the clip starts on beat 6.
            let_go(&mut w, &mut st, &[p.clone()], row, 3.1);
            assert_eq!(errors(&st), [""; 0]);
            let r = rows(&st);
            assert_eq!(r.len(), 3);
            let clip = ("My Tune".to_string(), 6.0, 2);
            assert_eq!(r[2], ("My Tune".into(), TrackKind::Midi, vec![clip]));
            assert_eq!(st.session.tracks[..2], before.tracks[..], "the others are as they were");
            assert_eq!(st.selected_clip, Some(st.session.tracks[2].midi[0].id));
            // One undo step, and back.
            let after = st.session.clone();
            st.undo();
            assert_eq!(st.session.tracks, before.tracks);
            assert!(st.session_history.undo_label().is_none(), "a single step");
            st.redo();
            assert_eq!(st.session.tracks, after.tracks);
        }
    }

    #[test]
    fn a_file_on_a_midi_track_adds_its_clip_there() {
        let d = Dir::new("on");
        let p = d.mid("a.midi", &["Lead"]);
        let mut st = state();
        let name = st.session.tracks[MIDI].name.clone();
        let sound = st.session.tracks[MIDI].instrument;
        let mut w = ready(&mut st);
        let_go(&mut w, &mut st, &[p.clone()], MIDI, 2.0);
        // (The first clip of an empty session fits the view to it.)
        st.session_view = View { start: 0.0, len: 10.0 };
        let_go(&mut w, &mut st, &[p], MIDI, 6.0);
        let r = rows(&st);
        assert_eq!(r.len(), 2, "no new track");
        assert_eq!(r[MIDI].2, [("a".to_string(), 4.0, 2), ("a".to_string(), 12.0, 2)]);
        assert_eq!(r[MIDI].0, name);
        assert_eq!(st.session.tracks[MIDI].instrument, sound);
    }

    #[test]
    fn each_part_of_a_file_gets_a_track_in_one_step() {
        let d = Dir::new("parts");
        let p = d.mid("Band.mid", &["Bass", "Keys", "Lead"]);
        let mut st = state();
        let before = st.session.clone();
        let mut w = ready(&mut st);
        let_go(&mut w, &mut st, &[p], MIDI, 1.0);
        let r = rows(&st);
        assert_eq!(st.session.tracks[..2], before.tracks[..], "not on the MIDI track itself");
        let names: Vec<&str> = r[2..].iter().map(|r| r.0.as_str()).collect();
        assert_eq!(names, ["Band - Bass", "Band - Keys", "Band - Lead"]);
        assert!(r[2..].iter().all(|r| r.2.len() == 1 && r.2[0].1 == 2.0));
        st.undo();
        assert_eq!(st.session.tracks, before.tracks);
    }

    #[test]
    fn midi_mixed_with_audio_lands_by_kind_in_one_step() {
        let d = Dir::new("mixed");
        let wav = d.0.join("take.wav");
        let b = af2_core::AudioBuffer::new(8_000, 1, 16_000);
        af2_io::write_wav(&wav, &b, af2_io::WavFormat::Float32).unwrap();
        let files = [d.mid("one.mid", &["A"]), wav, d.mid("two.mid", &["A"]), d.put("x.mid", b"junk")];
        let mut st = state();
        let before = st.session.clone();
        let mut w = ready(&mut st);
        let_go(&mut w, &mut st, &files, AUDIO, 2.0);
        let s = &st.session;
        assert_eq!(s.tracks[AUDIO].clips.len(), 1);
        assert!((s.tracks[AUDIO].clips[0].start - 2.0).abs() < 1e-6);
        assert!(s.tracks[AUDIO].midi.is_empty() && s.tracks[MIDI].midi.is_empty());
        let names: Vec<&str> = s.tracks[2..].iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["one", "two"]);
        // The bad one is said and holds nothing up.
        assert_eq!(errors(&st).len(), 1);
        assert!(errors(&st)[0].contains("x.mid"));
        st.undo();
        assert_eq!(st.session.tracks, before.tracks, "all of it");
        assert!(st.session_history.undo_label().is_none());
    }

    #[test]
    fn bad_and_empty_files_say_so_and_change_nothing() {
        let d = Dir::new("bad");
        let files = [
            d.put("junk.mid", b"not a midi file at all"),
            d.put("nothing.mid", b""),
            d.mid("silent.mid", &[]),
            d.0.join("gone.mid"),
        ];
        let mut st = state();
        let before = st.session.clone();
        let mut w = ready(&mut st);
        for (k, p) in files.iter().enumerate() {
            let_go(&mut w, &mut st, std::slice::from_ref(p), BELOW, 1.0);
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            assert_eq!(errors(&st).len(), k + 1, "{name}");
            assert!(errors(&st)[k].contains(&name), "{:?}", errors(&st));
        }
        assert!(errors(&st)[2].contains("no notes"));
        assert_eq!(st.session, before);
        assert!(st.session_history.undo_label().is_none());
    }

    #[test]
    fn the_preview_shows_the_boxes_where_the_clips_land() {
        let d = Dir::new("preview");
        let p = d.mid("Band.mid", &["Bass", "Keys"]);
        let one = d.mid("Solo.mid", &["A"]);
        let mut st = state();
        let mut w = ready(&mut st);
        w.hovered = vec![p.clone(), one.clone(), d.put("bad.mid", b"junk")];
        let over = at(&w, &st, MIDI, 3.1);
        w.frame(&mut st, vec![Event::PointerMoved(over)]);
        w.frame(&mut st, vec![]);
        let accent = crate::theme::c(st.theme.accent);
        let boxes: Vec<Rect> = w
            .shapes
            .iter()
            .filter_map(|(_, s)| match s {
                egui::Shape::Rect(r) if r.stroke.color == accent && r.stroke.width == 1.5 => {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        let labels: Vec<&str> = w.texts.iter().map(|t| t.0.as_str()).collect();
        for l in ["Band.mid - Bass  ", "Band.mid - Keys  ", "Solo.mid  "] {
            assert!(labels.iter().any(|t| t.starts_with(l)), "{l}: {labels:?}");
        }
        assert!(!labels.iter().any(|t| t.contains("bad.mid")));
        assert_eq!(boxes.len(), 3);
        assert!(rows(&st).iter().all(|r| r.2.is_empty()), "only shown");
        // Let go there: a clip under each box.
        w.hovered.clear();
        let_go(&mut w, &mut st, &[p, one], MIDI, 3.1);
        let (left, width, top) = w.lanes(&st);
        let mut landed: Vec<(f32, f32, f32)> = Vec::new();
        let mut y = top;
        for t in &st.session.tracks {
            for c in &t.midi {
                let x = |s: f64| left + width * (s / 10.0) as f32;
                let tempo = &st.session.tempo;
                landed.push((x(tempo.secs(c.start)), x(c.end_secs(tempo)), y + 3.0));
            }
            y += t.height;
        }
        assert_eq!(landed.len(), 3);
        for (x0, x1, y) in landed {
            // New tracks preview as tall as the last one, so lower rows
            // may be a few pixels off.
            let hit = |r: &Rect| {
                (r.left() - x0).abs() < 0.5 && (r.right() - x1).abs() < 0.5 && (r.top() - y).abs() < 12.0
            };
            assert!(boxes.iter().any(hit), "{x0} {x1} {y}: {boxes:?}");
        }
    }

    /// [`state`] with a MIDI clip on its MIDI track, so a file at another
    /// tempo is asked about.
    fn state_with_a_clip() -> State {
        let mut st = state();
        let id = st.session.alloc_id();
        let c = af2_core::midi::MidiClip::new(id, "here", 0.0, 2.0);
        st.session.tracks[MIDI].midi.push(c);
        st
    }

    /// Clicks `button` in the real tempo question. False when nothing is
    /// asked.
    fn answer(st: &mut State, button: &str) -> bool {
        let ctx = egui::Context::default();
        let mut t = 0.0;
        let mut draw = |st: &mut State, events: Vec<Event>| {
            t += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(W, H))),
                events,
                time: Some(t),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| crate::tempo::midi_tempo_prompt(ctx, st));
            fn walk(s: &egui::Shape, want: &str, spot: &mut Option<Pos2>) {
                match s {
                    egui::Shape::Text(t) if t.galley.text() == want => {
                        *spot = Some(t.galley.rect.translate(t.pos.to_vec2()).center());
                    }
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, want, spot)),
                    _ => {}
                }
            }
            let mut spot = None;
            for c in &out.shapes {
                walk(&c.shape, button, &mut spot);
            }
            spot
        };
        for _ in 0..3 {
            draw(st, vec![]);
        }
        let Some(b) = draw(st, vec![]) else {
            return false;
        };
        draw(st, vec![Event::PointerMoved(b)]);
        draw(st, vec![press(b, true)]);
        draw(st, vec![press(b, false)]);
        true
    }

    fn tone(d: &Dir, name: &str) -> PathBuf {
        let wav = d.0.join(name);
        let b = af2_core::AudioBuffer::new(8_000, 1, 16_000);
        af2_io::write_wav(&wav, &b, af2_io::WavFormat::Float32).unwrap();
        wav
    }

    #[test]
    fn an_empty_session_takes_the_files_tempo_without_asking() {
        let d = Dir::new("empty");
        let p = d.mid_at("slow.mid", &["A"], Tempo::constant(60.0, 3, 4));
        let mut st = state();
        let before = st.session.clone();
        let mut w = ready(&mut st);
        // The box shows the clip at that tempo too: 4 beats are 4 s.
        w.hovered = vec![p.clone()];
        let over = at(&w, &st, BELOW, 4.0);
        w.frame(&mut st, vec![Event::PointerMoved(over)]);
        w.frame(&mut st, vec![]);
        let accent = crate::theme::c(st.theme.accent);
        let (left, width, _) = w.lanes(&st);
        let shown = w.shapes.iter().find_map(|(_, s)| match s {
            egui::Shape::Rect(r) if r.stroke.color == accent && r.stroke.width == 1.5 => Some(r.rect),
            _ => None,
        });
        let shown = shown.expect("a box");
        w.hovered.clear();
        let_go(&mut w, &mut st, &[p], BELOW, 4.0);
        assert!(!answer(&mut st, "Cancel"), "nothing asked");
        assert_eq!((st.session.tempo.bpm, st.session.tempo.beats_per_bar), (60.0, 3));
        let c = &st.session.tracks[2].midi[0];
        let tempo = &st.session.tempo;
        assert_eq!(tempo.secs(c.start), 4.0);
        let x = |s: f64| left + width * (s / 10.0) as f32;
        assert!((shown.left() - x(4.0)).abs() < 0.5, "{shown:?}");
        assert!((shown.right() - x(c.end_secs(tempo))).abs() < 0.5, "{shown:?}");
        st.undo();
        assert_eq!((&st.session.tempo, &st.session.tracks), (&before.tempo, &before.tracks));
    }

    #[test]
    fn the_tempo_question_stays_with_its_session() {
        let d = Dir::new("session");
        let p = d.mid_at("slow.mid", &["A"], Tempo::constant(60.0, 3, 4));
        let mut st = state_with_a_clip();
        let first = st.sessions.key;
        let mut w = ready(&mut st);
        let_go(&mut w, &mut st, &[p], BELOW, 4.0);
        // Another session in front: not asked, and nothing comes into it.
        st.new_session(None);
        let other = st.session.clone();
        assert!(!answer(&mut st, "Keep Session Tempo"));
        st.finish_batches();
        assert_eq!(st.session, other);
        // Back: asked, and placed there.
        let i = st.sessions.parked.iter().position(|s| s.key == first).unwrap();
        st.switch_session(i);
        assert_eq!(st.session.tracks.len(), 2);
        assert!(answer(&mut st, "Keep Session Tempo"));
        assert_eq!(st.session.tracks[2].midi[0].start, 8.0);
        // Closed while it waits: the question goes with it.
        let_go(&mut w, &mut st, &[d.mid_at("b.mid", &["A"], Tempo::constant(70.0, 4, 4))], BELOW, 4.0);
        assert_eq!(st.sessions.batches.len(), 1);
        st.session_dirty = false;
        assert!(st.close_front());
        assert!(st.sessions.batches.is_empty());
    }

    #[test]
    fn cancelling_the_tempo_question_still_brings_the_audio() {
        let d = Dir::new("cancel");
        let p = d.mid_at("slow.mid", &["A"], Tempo::constant(60.0, 3, 4));
        let wav = tone(&d, "take.wav");
        let mut st = state_with_a_clip();
        let mut w = ready(&mut st);
        let_go(&mut w, &mut st, &[p, wav], AUDIO, 2.0);
        assert!(st.session.tracks[AUDIO].clips.is_empty());
        assert!(answer(&mut st, "Cancel"));
        assert_eq!(st.session.tracks[AUDIO].clips.len(), 1);
        assert_eq!(st.session.tracks.len(), 2, "no MIDI");
        assert_eq!(st.session.tempo.bpm, 120.0);
    }

    #[test]
    fn midis_new_tracks_come_under_the_drops_sessions_and_audio() {
        let d = Dir::new("under");
        // A session with a second of sound in it.
        let inner = d.0.join("Inner.audfrm");
        {
            let mut s = state();
            let wav = tone(&d, "inside.wav");
            s.session.tracks.truncate(1);
            let doc = s.add_doc("inside".into(), Some(wav), af2_core::AudioBuffer::new(8_000, 1, 8_000));
            let t = s.session.tracks[0].id;
            s.place_doc(doc, t, 0.0);
            s.save_session_to(inner.clone());
        }
        let files = [d.mid("one.mid", &["A"]), tone(&d, "take.wav"), inner];
        let mut st = state();
        let mut w = ready(&mut st);
        let_go(&mut w, &mut st, &files, BELOW, 1.0);
        let ctx = egui::Context::default();
        for _ in 0..2000 {
            let _ = ctx.run(Default::default(), |ctx| crate::linked::frame(ctx, &mut st));
            if st.session.tracks.len() == 5 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let names: Vec<&str> = st.session.tracks[2..].iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Inner", "take", "one"]);
    }

    #[test]
    fn another_tempo_is_offered_and_the_answer_is_part_of_the_one_step() {
        let d = Dir::new("tempo");
        let p = d.mid_at("slow.mid", &["A"], Tempo::constant(60.0, 3, 4));
        let waiting = |st: &State| st.sessions.batches.iter().any(|b| b.tempo == TempoPick::Ask);
        for (button, bpm, start) in [
            ("Keep Session Tempo", 120.0, Some(8.0)),
            ("Use the File's Tempo", 60.0, Some(4.0)),
            ("Cancel", 120.0, None),
        ] {
            let mut st = state_with_a_clip();
            let before = st.session.clone();
            let mut w = ready(&mut st);
            let_go(&mut w, &mut st, &[p.clone()], BELOW, 4.0);
            assert!(waiting(&st));
            assert_eq!(st.session, before, "nothing placed before the answer");
            assert!(answer(&mut st, button));
            assert!(!waiting(&st), "{button}");
            assert_eq!(st.session.tempo.bpm, bpm, "{button}");
            let got = st.session.tracks.get(2).map(|t| t.midi[0].start);
            assert_eq!(got, start, "{button}");
            if start.is_some() {
                // At the 4 s it was dropped at, either way.
                assert_eq!(st.session.tempo.secs(start.unwrap()), 4.0);
                st.undo();
            }
            assert_eq!(st.session.tracks, before.tracks, "{button}");
            assert_eq!(st.session.tempo, before.tempo, "{button}");
            assert!(st.session_history.undo_label().is_none(), "{button}");
        }
    }

    #[test]
    fn a_dropped_file_saves_reloads_and_sounds_in_the_mix_where_it_was_dropped() {
        crate::fx::register();
        let d = Dir::new("save");
        // Type 0, one track: strings with a bend and a level, and drums.
        let track: &[u8] = &[
            0x00, 0xC0, 48, // program: strings
            0x00, 0xB0, 7, 100, 0x00, 0x90, 60, 100, 0x00, 0x99, 36, 110, //
            0x60, 0xE0, 0x00, 0x60, // bend up at beat 1
            0x60, 0x80, 60, 0, 0x00, 0x89, 36, 0, //
            0x00, 0xFF, 0x2F, 0x00,
        ];
        let mut bytes = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk".to_vec();
        bytes.extend((track.len() as u32).to_be_bytes());
        bytes.extend(track);
        let p = d.put("Type0.mid", &bytes);
        for ext in ["audfrm", "af2"] {
            let mut st = state();
            let mut w = ready(&mut st);
            let_go(&mut w, &mut st, &[p.clone()], BELOW, 2.0);
            assert_eq!(errors(&st), [""; 0]);
            let model = af2_core::synth_model::SynthModel::StringMachine;
            let check = |s: &Session| {
                assert_eq!(s.tracks.len(), 4);
                let (a, b) = (&s.tracks[2], &s.tracks[3]);
                assert_eq!((a.name.as_str(), b.name.as_str()), ("Type0 - Track 1 (Ch 1)", "Type0 - Track 1 (Ch 10)"));
                assert_eq!(a.instrument.ext.model, model);
                assert!(b.is_drums() && !a.is_drums());
                assert_eq!(a.midi[0].controls.len(), 2);
                assert_eq!((a.midi[0].start, a.midi[0].notes[0].length), (4.0, 2.0));
            };
            check(&st.session);
            let file = d.0.join(format!("Song.{ext}"));
            st.save_session_to(file.clone());
            assert!(!st.session_dirty, "{:?}", errors(&st));
            let saved = st.session.clone();
            let mut back = State::new();
            back.open_session(&file);
            check(&back.session);
            let midi = |s: &Session| -> Vec<(Vec<MidiNote>, Vec<af2_core::midi::ControlEvent>)> {
                s.tracks.iter().flat_map(|t| &t.midi).map(|c| (c.notes.clone(), c.controls.clone())).collect()
            };
            assert_eq!(midi(&back.session), midi(&saved), "{ext}");

            // The mix, as export renders it: silent, then the notes.
            let peak = |s: &Session, a: f64, b: f64| {
                let p = af2_engine::mix_program(s, &|_| None, 48_000);
                let out = af2_engine::render(p, 48_000, a, b);
                out.channels.iter().flatten().fold(0f32, |m, x| m.max(x.abs()))
            };
            let s = &mut back.session;
            assert_eq!(peak(s, 0.0, 1.9), 0.0);
            let full = peak(s, 2.0, 3.0);
            assert!(full > 0.01, "{full}");
            // Mute, solo and the fader act on it.
            s.tracks[3].mute = true;
            let strings = peak(s, 2.0, 3.0);
            assert!(strings > 0.001);
            s.tracks[2].volume_db = -20.0;
            let quiet = peak(s, 2.0, 3.0);
            assert!((quiet / strings - 0.1).abs() < 0.03, "{quiet} {strings}");
            s.tracks[2].mute = true;
            assert_eq!(peak(s, 2.0, 3.0), 0.0);
            s.tracks[2].mute = false;
            s.tracks[0].solo = true;
            assert_eq!(peak(s, 2.0, 3.0), 0.0);
        }
    }

    #[test]
    fn exporting_the_mixdown_writes_the_dropped_midi_to_the_file() {
        crate::fx::register();
        let d = Dir::new("export");
        let p = d.mid("a.mid", &["Lead"]);
        let mut st = state();
        let mut w = ready(&mut st);
        let_go(&mut w, &mut st, &[p], BELOW, 1.0);
        let out = d.0.join("Mix.wav");
        crate::export::mixdown_to(&mut st, out.clone());
        let ctx = egui::Context::default();
        for _ in 0..4000 {
            crate::export::poll(&mut st, &ctx);
            st.poll_jobs();
            if st.export.job.is_none() && st.jobs.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let b = af2_io::open_file(Path::new(&out)).expect("the mixdown opens").buf;
        let rate = b.rate as usize;
        let peak = |a: usize, z: usize| b.channels[0][a..z].iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(peak(0, rate * 9 / 10) < 1e-3, "quiet before the clip");
        assert!(peak(rate, rate * 3 / 2) > 0.01, "the first note");
    }

    #[test]
    fn the_razor_and_split_at_playhead_cut_midi_clips() {
        let d = Dir::new("split");
        let p = d.mid("a.mid", &["Lead"]);
        let mut st = state();
        let mut w = ready(&mut st);
        // Beats 4..8, 2 to 4 s.
        let_go(&mut w, &mut st, &[p], MIDI, 2.0);
        st.selected_clip = None;
        st.session_view = View { start: 0.0, len: 10.0 };
        st.tool = crate::state::Tool::Razor;
        let body = at(&w, &st, MIDI, 2.5) + vec2(0.0, 20.0);
        // On the title bar it picks, as for audio; in the body it cuts.
        let title = pos2(body.x, body.y - 51.0);
        for (pos, clips) in [(title, 1), (body, 2)] {
            w.frame(&mut st, vec![Event::PointerMoved(pos)]);
            w.frame(&mut st, vec![press(pos, true)]);
            w.frame(&mut st, vec![press(pos, false)]);
            w.frame(&mut st, vec![]);
            assert_eq!(st.session.tracks[MIDI].midi.len(), clips);
        }
        let ends: Vec<f64> = st.session.tracks[MIDI].midi.iter().map(|c| c.end()).collect();
        assert!((ends[0] - 5.0).abs() < 0.02 && (ends[1] - 8.0).abs() < 1e-9, "{ends:?}");
        st.undo();
        assert_eq!(st.session.tracks[MIDI].midi.len(), 1);
        st.selected_clip = None;
        st.session_cursor = 3.0;
        st.split_at_playhead();
        let m = &st.session.tracks[MIDI].midi;
        assert_eq!((m.len(), m[0].length, m[1].start), (2, 2.0, 6.0));
    }
}
