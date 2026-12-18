// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Mixing rules the track headers and the Mixer share: solo, mute and arm
//! clicks with their modifiers, automation writing while playing, and
//! the automation lane drawn over a track's clips.
//!
//! Solo: a click solos or unsolos; with Exclusive Solo on (Settings), or
//! Ctrl+click whatever the setting ("Solo Track Only"), every other track
//! and bus is unsoloed in the same step. Soloing a bus solos everything
//! whose output reaches it. Ctrl+Shift+click on M, S or R sets it on
//! every track.
//!
//! Automation: while playing, moving a track's volume or pan on a track
//! in Write, Latch or Touch writes into its lane (see
//! `af2_core::automation::AutoWriter`). The lanes being written play
//! from the live control, so nothing is rebuilt while writing; the
//! written points go into the session when play stops, as one undo step
//! with the moves that made them.

use std::collections::HashMap;

use af2_core::automation::{
    AutoWriter, AutomationMode, Curve, Lane, LanePoint, LaneTarget, Owner, Written,
};
use af2_core::{Session, TrackId, TrackKind};
use egui::{pos2, vec2, Color32, Modifiers, Rect, Sense, Stroke};

use crate::i18n::tr;
use crate::state::State;
use crate::state::View;
use crate::waveform::{time_to_x, x_to_time};

/// The app's mixing state that is not saved with the session.
#[derive(Default)]
pub struct Mixing {
    pub writer: AutoWriter,
    /// The session before the current writing pass (its undo step).
    pass_before: Option<Session>,
    /// Stretches finished during the pass (Touch let go), applied at stop.
    done: Vec<Written>,
    /// Lanes the engine plays from their live control.
    live: Vec<(Owner, LaneTarget)>,
    /// Which lane each track shows over its clips (index into its lanes).
    pub shown: HashMap<TrackId, usize>,
    /// The automation points picked on a track or clip lane.
    pub points: PointSel,
}

/// A lane whose points can be picked: track `TrackId`'s lane `usize`,
/// or clip `ClipId`'s lane `usize` (indexes into their lanes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelLane {
    Track(TrackId, usize),
    Clip(af2_core::ClipId, usize),
}

/// The id the Master's lanes go by where a track's would (shown lane,
/// picked points): never a real track's.
pub const MASTER_LANES: TrackId = u64::MAX;

/// The picked points of one lane (indexes into its points, in order).
/// A click on a point picks it; Shift+click picks every point from the
/// last one clicked to this one; Ctrl+click adds or takes away one. A
/// press anywhere else drops the pick, and so does any change to how
/// many points the lane has (an undo, a point added or removed).
#[derive(Debug, Clone, Default)]
pub struct PointSel {
    pub lane: Option<SelLane>,
    pub picked: Vec<usize>,
    /// The point Shift+click counts from.
    pub anchor: Option<usize>,
    /// How many points the lane had when they were picked.
    n: usize,
    /// When the pick was made, and the latest and the one before the
    /// latest press anywhere a lane is drawn (input times).
    at: f64,
    last_press: f64,
    before_press: f64,
}

impl PointSel {
    /// Notes a primary press at input time `t` (once per frame, from
    /// whichever lane sees it first).
    pub fn note_press(&mut self, t: f64) {
        if t > self.last_press {
            self.before_press = self.last_press;
            self.last_press = t;
        }
    }

    /// Picks `picked` of `lane` (which has `n` points) at input time `t`.
    pub fn set(
        &mut self,
        lane: SelLane,
        picked: Vec<usize>,
        anchor: Option<usize>,
        n: usize,
        t: f64,
    ) {
        self.lane = Some(lane);
        self.picked = picked;
        self.anchor = anchor;
        self.n = n;
        self.at = t;
    }

    pub fn clear(&mut self) {
        self.lane = None;
        self.picked.clear();
        self.anchor = None;
    }

    fn of(&self, lane: SelLane, n: usize, since: f64) -> (&[usize], Option<usize>) {
        if self.lane == Some(lane) && self.n == n && self.at >= since {
            (&self.picked, self.anchor)
        } else {
            (&[], None)
        }
    }

    /// The points picked on `lane`, which has `n` points now.
    pub fn picked(&self, lane: SelLane, n: usize) -> &[usize] {
        self.of(lane, n, self.last_press).0
    }

    /// The pick (and its anchor) as it stood before this frame's press.
    fn before_this_press(&self, lane: SelLane, n: usize) -> (Vec<usize>, Option<usize>) {
        let (p, a) = self.of(lane, n, self.before_press);
        (p.to_vec(), a)
    }

    /// The lane picked, if its pick still stands.
    fn live_lane(&self) -> Option<SelLane> {
        self.lane
            .filter(|_| !self.picked.is_empty() && self.at >= self.last_press)
    }
}

/// The points picked after a click on point `i`: just it (plain), every
/// point from `anchor` (the last one clicked) to it (Shift; with Ctrl
/// too, added to `sel`), or `sel` with it added or taken away (Ctrl).
/// Returns the pick, in order, and the new anchor.
pub fn pick_points(
    sel: &[usize],
    anchor: Option<usize>,
    i: usize,
    shift: bool,
    ctrl: bool,
) -> (Vec<usize>, Option<usize>) {
    if shift {
        let a = anchor.unwrap_or(i);
        let mut out: Vec<usize> = if ctrl { sel.to_vec() } else { Vec::new() };
        out.extend(a.min(i)..=a.max(i));
        out.sort_unstable();
        out.dedup();
        (out, Some(a))
    } else if ctrl {
        let mut out = sel.to_vec();
        if let Some(k) = out.iter().position(|&x| x == i) {
            out.remove(k);
        } else {
            out.push(i);
            out.sort_unstable();
        }
        (out, Some(i))
    } else {
        (vec![i], Some(i))
    }
}

/// Moves the points `sel` of `orig` (a lane's points as the drag began)
/// by `dt` seconds and `dv`: in time as a group, kept inside `t_range`
/// (the earliest and latest of them stop at its ends), each value kept
/// inside `v_range`. They pass the points not moving freely: the lane
/// comes back sorted by time, a moved point landing on a still one's
/// time going after it when moving later and before it when moving
/// earlier. Returns the points and, for each point of `orig`, where it
/// is now.
pub fn move_points(
    orig: &[LanePoint],
    sel: &[usize],
    dt: f64,
    dv: f64,
    t_range: (f64, f64),
    v_range: (f64, f64),
) -> (Vec<LanePoint>, Vec<usize>) {
    let (mut a, mut b) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in sel.iter().filter_map(|&i| orig.get(i)) {
        a = a.min(p.time);
        b = b.max(p.time);
    }
    let dt = if a.is_finite() && dt.is_finite() {
        dt.clamp((t_range.0 - a).min(0.0), (t_range.1 - b).max(0.0))
    } else {
        0.0
    };
    let dv = if dv.is_finite() { dv } else { 0.0 };
    let (vlo, vhi) = (v_range.0.min(v_range.1), v_range.0.max(v_range.1));
    let side = if dt > 0.0 {
        1
    } else if dt < 0.0 {
        -1
    } else {
        0
    };
    let mut order: Vec<(i32, usize, LanePoint)> = orig
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if sel.contains(&i) {
                let q = LanePoint {
                    time: p.time + dt,
                    value: (p.value + dv).clamp(vlo, vhi),
                    curve: p.curve,
                };
                (side, i, q)
            } else {
                (0, i, *p)
            }
        })
        .collect();
    order.sort_by(|x, y| {
        x.2.time
            .total_cmp(&y.2.time)
            .then(x.0.cmp(&y.0))
            .then(x.1.cmp(&y.1))
    });
    let mut map = vec![0; orig.len()];
    for (new, e) in order.iter().enumerate() {
        map[e.1] = new;
    }
    (order.into_iter().map(|e| e.2).collect(), map)
}

/// Removes the picked points (Delete), as one undo step. False when no
/// pick stands on a lane that is shown, so Delete does its usual work.
pub fn delete_picked_points(st: &mut State) -> bool {
    let Some(lane) = st.mixing.points.live_lane() else {
        return false;
    };
    let mut picked = st.mixing.points.picked.clone();
    picked.sort_unstable();
    picked.dedup();
    let n = st.mixing.points.n;
    let before = st.session.clone();
    let label = match lane {
        SelLane::Track(tid, k) => {
            let l = if tid == MASTER_LANES {
                if st.shown_master_lane() != Some(k) {
                    return false;
                }
                st.session.master_lanes.get_mut(k)
            } else {
                let Some(ti) = st.session.track_index(tid) else {
                    return false;
                };
                if st.shown_lane(ti) != Some(k) {
                    return false;
                }
                st.session.tracks[ti].lanes.get_mut(k)
            };
            let Some(l) = l else {
                return false;
            };
            if l.points.len() != n {
                return false;
            }
            for &i in picked.iter().rev() {
                if i < l.points.len() {
                    l.points.remove(i);
                }
            }
            if picked.len() > 1 {
                "Remove Automation Points"
            } else {
                "Remove Automation Point"
            }
        }
        SelLane::Clip(id, k) => {
            if !crate::clip_lanes::shows_lane(st, id, k) {
                return false;
            }
            let Some((ti, ci)) = st.session.find_clip(id) else {
                return false;
            };
            let Some(l) = st.session.tracks[ti].clips[ci].props.lanes.get_mut(k) else {
                return false;
            };
            if l.points.len() != n {
                return false;
            }
            for &i in picked.iter().rev() {
                if i < l.points.len() {
                    l.points.remove(i);
                }
            }
            if picked.len() > 1 {
                "Remove Clip Automation Points"
            } else {
                "Remove Clip Automation Point"
            }
        }
    };
    st.mixing.points.clear();
    st.commit_session(label, before);
    true
}

impl Mixing {
    /// A writing pass is open: control moves belong to its undo step.
    pub fn pass_open(&self) -> bool {
        self.pass_before.is_some()
    }
}

#[cfg(test)]
thread_local! {
    /// Tests: plug-in moves are written as if the transport played (no
    /// audio device needed).
    pub(crate) static FAKE_PLAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn now(st: &State) -> f64 {
    st.clock()
}

fn kind_of(target: &LaneTarget) -> Option<af2_engine::mix::LaneKind> {
    match target {
        LaneTarget::Volume => Some(af2_engine::mix::LaneKind::Volume),
        LaneTarget::Pan => Some(af2_engine::mix::LaneKind::Pan),
        _ => None,
    }
}

impl State {
    /// A click on a track's S, with the keys held.
    pub fn click_solo(&mut self, ti: usize, mods: Modifiers) {
        let Some(t) = self.session.tracks.get(ti) else {
            return;
        };
        let (id, on) = (t.id, !t.solo);
        let before = self.session.clone();
        if mods.command && mods.shift {
            for t in &mut self.session.tracks {
                t.solo = on;
            }
        } else {
            let exclusive = mods.command || self.prefs.solo_exclusive;
            self.session.set_solo(id, on, exclusive);
        }
        self.commit_live("Solo", before);
        self.live_all_tracks();
    }

    /// The Master row's S: unsolos every track when any is soloed (its
    /// light is on), else solos them all.
    pub fn click_master_solo(&mut self) {
        if self.session.tracks.is_empty() {
            return;
        }
        let on = !self.any_soloed();
        let before = self.session.clone();
        for t in &mut self.session.tracks {
            t.solo = on;
        }
        self.commit_live("Solo", before);
        self.live_all_tracks();
    }

    /// At least one track is soloed.
    pub fn any_soloed(&self) -> bool {
        self.session.tracks.iter().any(|t| t.solo)
    }

    /// Every track is soloed (and there is at least one).
    #[cfg(test)]
    pub fn all_soloed(&self) -> bool {
        !self.session.tracks.is_empty() && self.session.tracks.iter().all(|t| t.solo)
    }

    /// A click on a track's M (Ctrl+Shift: every track).
    pub fn click_mute(&mut self, ti: usize, mods: Modifiers) {
        let Some(t) = self.session.tracks.get(ti) else {
            return;
        };
        let on = !t.mute;
        let before = self.session.clone();
        if mods.command && mods.shift {
            for t in &mut self.session.tracks {
                t.mute = on;
            }
        } else {
            self.session.tracks[ti].mute = on;
        }
        self.commit_live("Mute", before);
        self.live_all_tracks();
    }

    /// A click on a track's R (Ctrl+Shift: every audio and MIDI track).
    pub fn click_arm(&mut self, ti: usize, mods: Modifiers) {
        let Some(t) = self.session.tracks.get(ti) else {
            return;
        };
        let on = !t.armed;
        let before = self.session.clone();
        if mods.command && mods.shift {
            for t in self
                .session
                .tracks
                .iter_mut()
                .filter(|t| t.kind != TrackKind::Bus)
            {
                t.armed = on;
            }
        } else {
            self.session.tracks[ti].armed = on;
        }
        // While recording onto tracks, R punches that track in or out.
        let changed: Vec<_> = self
            .session
            .tracks
            .iter()
            .zip(&before.tracks)
            .filter(|(t, b)| t.id == b.id && t.armed != b.armed && t.kind != TrackKind::Midi)
            .map(|(t, _)| (t.id, t.armed))
            .collect();
        for (id, on) in changed {
            crate::record_input::punch(self, id, on);
        }
        self.commit_live("Arm", before);
    }

    /// Sends every track's levels and whether it is heard to the mix.
    pub fn live_all_tracks(&mut self) {
        for ti in 0..self.session.tracks.len() {
            self.live_track(ti);
        }
    }

    /// A track's volume or pan moved to `value` (dB, or -1..1). While
    /// playing on a track in a writing mode, it is written.
    pub fn auto_moved(&mut self, ti: usize, target: LaneTarget, value: f64) {
        if !self.transport_playing() {
            return;
        }
        let Some(t) = self.session.tracks.get(ti) else {
            return;
        };
        let mode = t.automation;
        if !mode.writes() {
            return;
        }
        let owner = Owner::Track(t.id);
        if self.mixing.pass_before.is_none() {
            self.mixing.pass_before = Some(self.session.clone());
        }
        let (pos, clock) = (self.position(), now(self));
        self.mixing
            .writer
            .moved(owner, target, mode, value, pos, clock);
        self.auto_live();
    }

    /// Control `id` of a plug-in on track `ti` moved to `value` (0..1):
    /// chain slot `slot`, or the track's instrument (None). While playing
    /// on a track in a writing mode, it is written into that control's
    /// lane (the device panel and a native plug-in's own panel both come
    /// here).
    pub fn plugin_moved(&mut self, ti: usize, slot: Option<usize>, id: u32, value: f64) {
        let playing = self.transport_playing();
        #[cfg(test)]
        let playing = playing || FAKE_PLAY.with(|f| f.get());
        if !playing {
            return;
        }
        let Some(t) = self.session.tracks.get(ti) else {
            return;
        };
        let mode = t.automation;
        if !mode.writes() {
            return;
        }
        let target = match slot {
            None => match t.instrument_plugin.as_ref() {
                Some(s) => plugin_target(s, id, PENDING_INSTRUMENT),
                None => return,
            },
            Some(si) => match t.chain.get(si) {
                Some(s) => plugin_target(s, id, &format!("pending-{si}")),
                None => return,
            },
        };
        let owner = Owner::Track(t.id);
        if self.mixing.pass_before.is_none() {
            self.mixing.pass_before = Some(self.session.clone());
        }
        let (pos, clock) = (self.position(), now(self));
        self.mixing
            .writer
            .moved(owner, target, mode, value.clamp(0.0, 1.0), pos, clock);
    }

    /// Play started at `from`: tracks in Write start writing every lane
    /// they write (volume and pan).
    pub fn auto_start(&mut self, from: f64) {
        let mut write = Vec::new();
        for t in &self.session.tracks {
            if t.automation == AutomationMode::Write {
                let o = Owner::Track(t.id);
                write.push((o, LaneTarget::Volume, t.volume_db as f64));
                if self.session.space.is_none() {
                    write.push((o, LaneTarget::Pan, t.pan as f64));
                }
            }
        }
        self.mixing.done.clear();
        self.mixing.pass_before = (!write.is_empty()).then(|| self.session.clone());
        let clock = now(self);
        self.mixing.writer.start(from, clock, &write);
        self.auto_live();
    }

    /// Each frame while playing: held values move on with the playhead,
    /// Touch lanes let go.
    pub fn auto_tick(&mut self) {
        if !self.mixing.writer.is_active() || !self.transport_playing() {
            return;
        }
        let (pos, clock) = (self.position(), now(self));
        let done = self.mixing.writer.tick(pos, clock);
        if !done.is_empty() {
            self.mixing.done.extend(done);
            self.auto_live();
        }
    }

    /// Play stopped at `t`: what was written goes into the lanes as one
    /// undo step, and the lanes play from their points again.
    pub fn auto_stop(&mut self, t: f64) {
        let mut done = std::mem::take(&mut self.mixing.done);
        done.extend(self.mixing.writer.stop(t));
        self.auto_live();
        let Some(before) = self.mixing.pass_before.take() else {
            return;
        };
        if done.is_empty() {
            return;
        }
        // Lanes on slots that had none get the effect's slot id.
        af2_core::automation::apply(&mut self.session, &done);
        self.commit_session("Write Automation", before);
    }

    /// Tells the mix which lanes play from their live control now.
    fn auto_live(&mut self) {
        let now_live = self.mixing.writer.live();
        let old = std::mem::take(&mut self.mixing.live);
        let index = |s: &Session, o: &Owner| match o {
            Owner::Track(id) => s.track_index(*id).map(Some),
            Owner::Master => Some(None),
        };
        if let Some(e) = &mut self.engine {
            for (o, tg) in old.iter().filter(|x| !now_live.contains(x)) {
                if let (Some(ti), Some(k)) = (index(&self.session, o), kind_of(tg)) {
                    e.set_lane_live(ti, k, false);
                }
            }
            for (o, tg) in now_live.iter().filter(|x| !old.contains(x)) {
                if let (Some(ti), Some(k)) = (index(&self.session, o), kind_of(tg)) {
                    e.set_lane_live(ti, k, true);
                }
            }
        }
        self.mixing.live = now_live;
        // A lane stepping aside hands its control the current value.
        for ti in 0..self.session.tracks.len() {
            self.live_track(ti);
        }
    }

    /// The lane track `ti` shows over its clips, if any.
    pub fn shown_lane(&self, ti: usize) -> Option<usize> {
        let t = self.session.tracks.get(ti)?;
        if !t.show_lanes || t.lanes.is_empty() {
            return None;
        }
        let k = self.mixing.shown.get(&t.id).copied().unwrap_or(0);
        Some(k.min(t.lanes.len() - 1))
    }

    /// The lane the Master row shows, if any.
    pub fn shown_master_lane(&self) -> Option<usize> {
        let s = &self.session;
        if !s.master_show_lanes || s.master_lanes.is_empty() {
            return None;
        }
        let k = self.mixing.shown.get(&MASTER_LANES).copied().unwrap_or(0);
        Some(k.min(s.master_lanes.len() - 1))
    }

    /// Shows or hides the Master's lanes (a volume lane first when it has
    /// none). Showing them makes a standard-height Master row taller.
    pub fn toggle_master_lanes(&mut self) {
        let before = self.session.clone();
        let s = &mut self.session;
        if s.master_lanes.is_empty() {
            s.master_lanes.push(Lane::new(LaneTarget::Volume));
            s.master_show_lanes = true;
        } else {
            s.master_show_lanes = !s.master_show_lanes;
        }
        if s.master_show_lanes && s.master_height <= 0.0 {
            s.master_height = 150.0;
        }
        let on = s.master_show_lanes;
        self.commit_session(if on { "Show Lanes" } else { "Hide Lanes" }, before);
    }

    /// Adds (or shows) a lane for `target` on the Master.
    pub fn add_master_lane(&mut self, target: LaneTarget) {
        let before = self.session.clone();
        let s = &mut self.session;
        let k = match s.master_lanes.iter().position(|l| l.target == target) {
            Some(k) => k,
            None => {
                s.master_lanes.push(Lane::new(target));
                s.master_lanes.len() - 1
            }
        };
        s.master_show_lanes = true;
        if s.master_height <= 0.0 {
            s.master_height = 150.0;
        }
        self.mixing.shown.insert(MASTER_LANES, k);
        self.commit_session("Add Automation Lane", before);
    }

    /// Adds (or shows) a lane for `target` on track `ti`.
    pub fn add_lane(&mut self, ti: usize, target: LaneTarget) {
        let before = self.session.clone();
        let Some(t) = self.session.tracks.get_mut(ti) else {
            return;
        };
        let k = match t.lanes.iter().position(|l| l.target == target) {
            Some(k) => k,
            None => {
                t.lanes.push(Lane::new(target));
                t.lanes.len() - 1
            }
        };
        t.show_lanes = true;
        let id = t.id;
        self.mixing.shown.insert(id, k);
        self.commit_session("Add Automation Lane", before);
    }

    /// Shows or hides track `ti`'s lanes over its clips. A track with no
    /// lane yet gets a volume lane, shown.
    pub fn toggle_lanes(&mut self, ti: usize) {
        let Some(t) = self.session.tracks.get(ti) else {
            return;
        };
        if t.lanes.is_empty() {
            self.add_lane(ti, LaneTarget::Volume);
            return;
        }
        let before = self.session.clone();
        let on = !t.show_lanes;
        self.session.tracks[ti].show_lanes = on;
        self.commit_session(if on { "Show Lanes" } else { "Hide Lanes" }, before);
    }

    /// Whether any track shows its lanes.
    pub fn any_lanes_shown(&self) -> bool {
        (0..self.session.tracks.len()).any(|ti| self.shown_lane(ti).is_some())
    }

    /// Lanes on every track (tracks with none get a volume lane) or off
    /// on every track, as one step.
    pub fn set_all_lanes(&mut self, on: bool) {
        let before = self.session.clone();
        for t in &mut self.session.tracks {
            if on && t.lanes.is_empty() {
                t.lanes.push(Lane::new(LaneTarget::Volume));
            }
            t.show_lanes = on;
        }
        if self.session.tracks != before.tracks {
            self.commit_session(
                if on {
                    "Show All Lanes"
                } else {
                    "Hide All Lanes"
                },
                before,
            );
        }
    }

    /// Show/Hide Lanes (L): the selected track's, else every track's.
    pub fn toggle_selected_lanes(&mut self) {
        match self
            .selected_track
            .and_then(|id| self.session.track_index(id))
        {
            Some(ti) => self.toggle_lanes(ti),
            None => self.toggle_all_lanes(),
        }
    }

    /// Show/Hide Lanes on All Tracks (Alt+L): off if any track shows its
    /// lanes, else on everywhere.
    pub fn toggle_all_lanes(&mut self) {
        let on = !self.any_lanes_shown();
        self.set_all_lanes(on);
    }
}

/// The View menu's Multitrack lane items: lanes on the selected track
/// and on all tracks, and MIDI clips' velocity.
pub fn view_items(
    ui: &mut egui::Ui,
    st: &mut State,
    km: &crate::keymap::Keymap,
    cmd: &mut Option<crate::keymap::Cmd>,
) {
    use crate::keymap::Cmd;
    let mt = st.mode == crate::state::Mode::Multitrack;
    ui.separator();
    for c in [Cmd::ToggleLanes, Cmd::ToggleAllLanes] {
        if ui
            .add_enabled(mt, egui::Button::new(c.label()).shortcut_text(km.text(c)))
            .clicked()
        {
            *cmd = Some(c);
            ui.close_menu();
        }
    }
    let mut vel = st.prefs.midi_velocity_lines;
    if ui
        .checkbox(&mut vel, tr("MIDI Velocity on Clips"))
        .on_hover_text(tr("Show each MIDI clip's note velocities over it in the Multitrack, to drag (a clip's own lanes menu can still show or hide it)"))
        .changed()
    {
        st.prefs.midi_velocity_lines = vel;
        st.prefs.save();
    }
}

/// The value a lane of `target` holds for track `t` now (its control).
pub fn control_value(t: &af2_core::Track, target: &LaneTarget) -> f64 {
    match target {
        LaneTarget::Volume => t.volume_db as f64,
        LaneTarget::Pan => t.pan as f64,
        LaneTarget::Effect { slot, param, .. } => {
            if let Some(s) = plugin_slot_of(t, slot) {
                return plugin_value(s, *param as u32);
            }
            t.chain
                .iter()
                .find(|s| s.ext_id.as_deref() == Some(slot.as_str()))
                .and_then(|s| s.values.get(*param))
                .map_or(0.0, |v| *v as f64)
        }
        LaneTarget::Space(_) => 0.0,
        LaneTarget::Mute => t.mute as u8 as f64,
        LaneTarget::SendLevel(id) => t
            .sends
            .iter()
            .find(|s| s.ext_id.as_deref() == Some(id.as_str()))
            .map_or(0.0, |s| s.level_db as f64),
        LaneTarget::SendPan(id) => t
            .sends
            .iter()
            .find(|s| s.ext_id.as_deref() == Some(id.as_str()))
            .map_or(0.0, |s| s.pan as f64),
        LaneTarget::Rack(p) => p.value_in(&t.rack),
    }
}

/// The range a lane is drawn over: its target's, widened for effect
/// values to the effect's own range when known.
fn lane_range(t: &af2_core::Track, target: &LaneTarget) -> (f64, f64) {
    lane_range_in(&t.chain, target)
}

/// Lanes drawn upside down: pan (and send pan) puts left at the top and
/// right at the bottom, as multitrack editors draw it.
pub fn drawn_flipped(target: &LaneTarget) -> bool {
    matches!(target, LaneTarget::Pan | LaneTarget::SendPan(_))
}

/// [`lane_range`] for a lane on the owner of `chain` (a track or a clip).
pub fn lane_range_in(chain: &[af2_core::EffectSlot], target: &LaneTarget) -> (f64, f64) {
    if let LaneTarget::Effect { slot, param, .. } = target {
        if let Some(s) = chain
            .iter()
            .find(|s| s.ext_id.as_deref() == Some(slot.as_str()))
        {
            if let Some(p) = af2_dsp::Effect::from_id(&s.effect)
                .map(|e| e.params())
                .and_then(|ps| ps.get(*param).map(|p| (p.min as f64, p.max as f64)))
            {
                return p;
            }
            if let Some(p) =
                af2_fx::info(&s.effect).and_then(|i| i.params.get(*param).map(|p| (p.min, p.max)))
            {
                return p;
            }
        }
    }
    target.range()
}

/// An effect lane's value as its effect has it: (name, unit, default),
/// when the effect is known.
fn effect_param(
    chain: &[af2_core::EffectSlot],
    target: &LaneTarget,
) -> Option<(String, &'static str, f64)> {
    let LaneTarget::Effect { slot, param, .. } = target else {
        return None;
    };
    let s = chain
        .iter()
        .find(|s| s.ext_id.as_deref() == Some(slot.as_str()))
        .or_else(|| {
            // A slot not yet given an id (see `pending-` targets).
            slot.strip_prefix("pending-")
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|i| chain.get(i))
        })?;
    if af2_core::plugin::is_plugin(&s.effect) {
        let p = plugin_param(s, *param as u32);
        let name = p
            .as_ref()
            .map_or_else(|| format!("Control {param}"), |p| p.title.clone());
        return Some((name, "", p.map_or(0.0, |p| p.default)));
    }
    if let Some(p) =
        af2_dsp::Effect::from_id(&s.effect).and_then(|e| e.params().get(*param).cloned())
    {
        return Some((p.name.to_string(), p.unit, p.default as f64));
    }
    af2_fx::info(&s.effect).and_then(|i| {
        i.params
            .get(*param)
            .map(|p| (p.name.to_string(), p.unit, p.default))
    })
}

/// What a lane's value rests at by default (where a dragged point snaps
/// to): 0 dB, centre, the rack's 0 dB, full mix and on, or the effect
/// value's default.
pub fn lane_default_in(chain: &[af2_core::EffectSlot], target: &LaneTarget) -> f64 {
    match target {
        LaneTarget::Rack(p) => p.default_value(),
        LaneTarget::Effect { .. } => effect_param(chain, target).map_or(0.0, |p| p.2),
        _ => 0.0,
    }
}

/// A lane's own colour, the same on the header, in the lane picker and
/// on its curve, so it is clear which lane is which: volume amber, pan
/// teal, sends green, rack controls violet, mute red, and each effect
/// value a hue of its own (steady for that slot and value).
pub fn lane_rgb(target: &LaneTarget) -> Color32 {
    use af2_core::automation::RackParam;
    match target {
        LaneTarget::Volume => Color32::from_rgb(240, 180, 60),
        LaneTarget::Pan => Color32::from_rgb(70, 200, 205),
        LaneTarget::SendLevel(_) => Color32::from_rgb(110, 205, 110),
        LaneTarget::SendPan(_) => Color32::from_rgb(160, 225, 140),
        LaneTarget::Rack(RackParam::Power) => Color32::from_rgb(205, 150, 235),
        LaneTarget::Rack(_) => Color32::from_rgb(170, 140, 240),
        LaneTarget::Mute => Color32::from_rgb(235, 95, 95),
        LaneTarget::Space(_) => Color32::from_rgb(140, 170, 220),
        LaneTarget::Effect { slot, param, .. } => {
            // Hues kept clear of volume's amber and pan's teal.
            const HUES: [(u8, u8, u8); 6] = [
                (240, 120, 170),
                (120, 160, 250),
                (250, 140, 90),
                (190, 220, 80),
                (225, 110, 230),
                (90, 210, 160),
            ];
            let mut h: u32 = 2166136261;
            for b in slot.bytes().chain(param.to_le_bytes()) {
                h = (h ^ b as u32).wrapping_mul(16777619);
            }
            let (r, g, b) = HUES[(h % HUES.len() as u32) as usize];
            Color32::from_rgb(r, g, b)
        }
    }
}

/// A lane's name for its label: the effect value's own name when known.
pub fn lane_label_in(chain: &[af2_core::EffectSlot], target: &LaneTarget) -> String {
    effect_param(chain, target).map_or_else(|| target.label(), |p| p.0)
}

/// A lane value as the readout shows it: "-3.4 dB", "L 20", "Centre",
/// "80 % wet", "On", or the effect value in its unit.
pub fn lane_value_text_in(chain: &[af2_core::EffectSlot], target: &LaneTarget, v: f64) -> String {
    use af2_core::automation::RackParam;
    let db = |v: f64| {
        let r = (v * 10.0).round() / 10.0;
        if r == 0.0 {
            "0.0 dB".to_string()
        } else {
            format!("{r:+.1} dB")
        }
    };
    match target {
        LaneTarget::Volume | LaneTarget::SendLevel(_) => {
            if v <= af2_core::automation::SILENT_DB {
                "-inf dB".into()
            } else {
                db(v)
            }
        }
        LaneTarget::Rack(RackParam::Input | RackParam::Output) => db(v),
        LaneTarget::Pan | LaneTarget::SendPan(_) => {
            let p = (v * 100.0).round();
            if p == 0.0 {
                "Centre".into()
            } else if p < 0.0 {
                format!("L {:.0}", -p)
            } else {
                format!("R {p:.0}")
            }
        }
        LaneTarget::Rack(RackParam::Mix) => format!("{:.0} % wet", v.clamp(0.0, 1.0) * 100.0),
        LaneTarget::Rack(RackParam::Power) => if v >= 0.5 { "On" } else { "Off" }.into(),
        LaneTarget::Mute => if v >= 0.5 { "Muted" } else { "Heard" }.into(),
        LaneTarget::Effect { slot, param, .. } if plugin_in(chain, slot).is_some() => {
            let s = plugin_in(chain, slot).unwrap();
            // A native plug-in words its own values ("440 Hz").
            crate::native_plugins::value_text(s, *param as u32, v)
                .or_else(|| crate::plugins::value_text(s, *param as u32, v))
                .unwrap_or_else(|| plugin_value_text(plugin_param(s, *param as u32).as_ref(), v))
        }
        _ => match effect_param(chain, target) {
            Some((_, unit, _)) => {
                let digits = if v.abs() >= 100.0 {
                    0
                } else if v.abs() >= 10.0 {
                    1
                } else {
                    2
                };
                if unit.is_empty() {
                    format!("{v:.digits$}")
                } else {
                    format!("{v:.digits$} {unit}")
                }
            }
            None => format!("{v:.2}"),
        },
    }
}

/// A dragged point's value: snapped onto the lane's default when within
/// [`af2_core::automation::SNAP_PX`] of it (not while Alt is held), and
/// on or off for a power lane. `px_per_unit` is the lane's drawn scale.
pub fn drag_value(
    ui: &egui::Ui,
    chain: &[af2_core::EffectSlot],
    target: &LaneTarget,
    raw: f64,
    px_per_unit: f64,
) -> f64 {
    if matches!(
        target,
        LaneTarget::Rack(af2_core::automation::RackParam::Power) | LaneTarget::Mute
    ) {
        return if raw >= 0.5 { 1.0 } else { 0.0 };
    }
    if let Some(v) = plugin_snap(chain, target, raw) {
        return v;
    }
    if ui.input(|i| i.modifiers.alt) {
        return raw;
    }
    af2_core::automation::snap_to(
        raw,
        lane_default_in(chain, target),
        px_per_unit,
        af2_core::automation::SNAP_PX,
    )
}

/// The value label drawn beside a point being dragged, kept inside
/// `inside`.
pub fn draw_readout(
    painter: &egui::Painter,
    th: &crate::theme::Theme,
    at: egui::Pos2,
    text: String,
    inside: Rect,
) {
    let galley = painter.layout_no_wrap(
        text,
        egui::FontId::monospace(10.0),
        Color32::from_rgb(th.text[0], th.text[1], th.text[2]),
    );
    let size = galley.size() + vec2(6.0, 2.0);
    // Up and to the right of the point, or to its left near the edge.
    let mut min = at + vec2(8.0, -size.y - 4.0);
    if min.x + size.x > inside.right() {
        min.x = at.x - 8.0 - size.x;
    }
    if min.y < inside.top() {
        min.y = at.y + 6.0;
    }
    let back = Rect::from_min_size(min, size);
    painter.rect_filled(back, 3.0, crate::theme::ca(th.background, 225));
    painter.rect_stroke(
        back,
        3.0,
        Stroke::new(1.0_f32, crate::theme::ca(th.accent, 200)),
    );
    painter.galley(back.min + vec2(3.0, 1.0), galley, Color32::WHITE);
}

/// How near (points) the pointer must be to a lane point to grab it.
/// Points win over everything else under them within this radius (the
/// clip's title bar, its handles, the row's edges).
pub const POINT_HIT: f32 = 8.0;
/// How near (points, up or down) to a lane's line a press adds a point
/// at the line's value (anywhere along it, over a clip's title bar too);
/// on empty lane space a press adds one anywhere.
pub const LINE_HIT: f32 = 6.0;

/// Lane points being dragged: the one pressed (`i`, in `orig`; `cur`,
/// where it is now), the pointer's offset from it (so it does not jump
/// to the pointer), whether it moved and whether the press made it; the
/// lane's points as the press found them, the picked points moving with
/// it (in `orig`) and the pick's anchor; and whether a plain click on a
/// point already picked narrows the pick to it on release (not when it
/// was dragged).
#[derive(Debug, Clone)]
pub struct PointGrab {
    pub i: usize,
    pub cur: usize,
    pub off: egui::Vec2,
    pub moved: bool,
    pub added: bool,
    pub orig: Vec<LanePoint>,
    pub sel: Vec<usize>,
    pub anchor: Option<usize>,
    pub narrow: bool,
}

/// The pointer's Shift and Ctrl (Command on a Mac) for picking points.
pub fn pick_mods(ui: &egui::Ui) -> (bool, bool) {
    ui.input(|i| (i.modifiers.shift, i.modifiers.command || i.modifiers.ctrl))
}

/// What a primary press on point `i` of `lane` (which has `n` points)
/// picks, given the pick before the press and Shift / Ctrl: the pick,
/// its anchor, and whether a release without a drag narrows it to `i`
/// (a plain press on a point already picked keeps the pick, so the
/// whole pick drags). Stores the pick at input time `t`.
pub fn press_pick(
    sel: &mut PointSel,
    lane: SelLane,
    n: usize,
    i: usize,
    (shift, ctrl): (bool, bool),
    t: f64,
) -> (Vec<usize>, Option<usize>, bool) {
    let (was, anchor) = sel.before_this_press(lane, n);
    let (picked, anchor, narrow) = if !shift && !ctrl && was.contains(&i) {
        (was, Some(i), true)
    } else {
        let (p, a) = pick_points(&was, anchor, i, shift, ctrl);
        (p, a, false)
    };
    sel.set(lane, picked.clone(), anchor, n, t);
    (picked, anchor, narrow)
}

/// The nearest of `pts` (drawn at `at`) within [`POINT_HIT`] of `pos`.
pub fn nearest_point(
    pts: &[LanePoint],
    at: impl Fn(&LanePoint) -> egui::Pos2,
    pos: egui::Pos2,
) -> Option<usize> {
    pts.iter()
        .enumerate()
        .map(|(i, p)| (i, at(p).distance(pos)))
        .filter(|(_, d)| *d <= POINT_HIT)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Draws track `ti`'s shown lane over its row, and edits it. A press on
/// a point grabs it at once and drags it; a press on empty lane space,
/// or near the line over a clip, adds a point there and keeps dragging
/// it in the same gesture. Right-click removes a point, double-click
/// switches it between a ramp and a hold. The clips under the lane stay
/// movable: by their title bar, and by their body away from the line and
/// the points. Each gesture is one undo step, taken on release; nothing
/// is cloned or rebuilt while dragging.
pub fn lane_overlay(
    ui: &mut egui::Ui,
    st: &mut State,
    ti: usize,
    row: Rect,
    v: &View,
    lanes: Rect,
) {
    lane_overlay_on(ui, st, Some(ti), row, v, lanes);
}

/// The Master's shown lane over the Master row, edited as a track's is.
pub fn master_lane_overlay(ui: &mut egui::Ui, st: &mut State, row: Rect, v: &View, lanes: Rect) {
    lane_overlay_on(ui, st, None, row, v, lanes);
}

/// The lanes of track `host` (None: the Master's).
fn host_lanes(st: &mut State, host: Option<usize>) -> &mut Vec<Lane> {
    match host {
        Some(ti) => &mut st.session.tracks[ti].lanes,
        None => &mut st.session.master_lanes,
    }
}

fn lane_overlay_on(
    ui: &mut egui::Ui,
    st: &mut State,
    host: Option<usize>,
    row: Rect,
    v: &View,
    lanes: Rect,
) {
    let shown = match host {
        Some(ti) => st.shown_lane(ti),
        None => st.shown_master_lane(),
    };
    let Some(k) = shown else {
        return;
    };
    let th = st.theme.clone();
    // What the lane needs of its track (never the clips themselves).
    let (lane, slots, shown_value, (lo, hi), tid, auto_label, spans) = if let Some(ti) = host {
        let t = &st.session.tracks[ti];
        let tempo = &st.session.tempo;
        let spans: Vec<(f32, f32)> = t
            .clips
            .iter()
            .map(|c| (time_to_x(v, lanes, c.start), time_to_x(v, lanes, c.end())))
            .chain(t.midi.iter().map(|c| {
                (
                    time_to_x(v, lanes, tempo.secs(c.start)),
                    time_to_x(v, lanes, c.end_secs(tempo)),
                )
            }))
            .collect();
        let lane = t.lanes[k].clone();
        let shown = control_value(t, &lane.target);
        let range = lane_range(t, &lane.target);
        (
            lane,
            lane_slots(t),
            shown,
            range,
            t.id,
            t.automation.label(),
            spans,
        )
    } else {
        let s = &st.session;
        let lane = s.master_lanes[k].clone();
        let shown = match &lane.target {
            LaneTarget::Volume => s.master_db as f64,
            LaneTarget::Pan => s.master_pan as f64,
            LaneTarget::Effect { slot, param, .. } => s
                .master_chain
                .iter()
                .find(|x| x.ext_id.as_deref() == Some(slot.as_str()))
                .map_or(0.0, |x| {
                    if is_plugin(&x.effect) {
                        plugin_value(x, *param as u32)
                    } else {
                        x.values.get(*param).map_or(0.0, |v| *v as f64)
                    }
                }),
            _ => 0.0,
        };
        let range = lane_range_in(&s.master_chain, &lane.target);
        (
            lane,
            s.master_chain.clone(),
            shown,
            range,
            MASTER_LANES,
            af2_core::automation::AutomationMode::Read.label(),
            Vec::new(),
        )
    };
    let area = row.shrink2(vec2(0.0, 6.0));
    // Pan runs left at the top, right at the bottom.
    let flip = drawn_flipped(&lane.target);
    let y_of = |val: f64| {
        let mut x = ((val - lo) / (hi - lo).max(1e-9)).clamp(0.0, 1.0);
        if flip {
            x = 1.0 - x;
        }
        area.bottom() - x as f32 * area.height()
    };
    let val_of = |y: f32| {
        let mut x = ((area.bottom() - y) / area.height().max(1.0)).clamp(0.0, 1.0) as f64;
        if flip {
            x = 1.0 - x;
        }
        lo + (hi - lo) * x
    };
    let painter = ui.painter_at(lanes.intersect(row));
    let col = if lane.enabled {
        lane_rgb(&lane.target)
    } else {
        Color32::from_gray(120)
    };
    // A shade of the theme's own words, not black: black over a pastel
    // ground turned it brown.
    painter.rect_filled(area, 0.0, crate::theme::ca(th.text, 24));
    let pts = &lane.points;
    let point_at = |p: &LanePoint| pos2(time_to_x(v, lanes, p.time), y_of(p.value));
    let mut line: Vec<egui::Pos2> = Vec::new();
    if pts.is_empty() {
        let y = y_of(shown_value);
        line.push(pos2(lanes.left(), y));
        line.push(pos2(lanes.right(), y));
    } else {
        line.push(pos2(lanes.left(), y_of(pts[0].value)));
        for (i, p) in pts.iter().enumerate() {
            let x = time_to_x(v, lanes, p.time);
            if i > 0 && pts[i - 1].curve == Curve::Hold {
                line.push(pos2(x, y_of(pts[i - 1].value)));
            }
            line.push(pos2(x, y_of(p.value)));
        }
        line.push(pos2(lanes.right(), y_of(pts[pts.len() - 1].value)));
    }
    painter.add(egui::Shape::line(line, Stroke::new(1.5_f32, col)));
    for p in pts {
        draw_point(&painter, point_at(p), p.curve, col);
    }
    // What is being written now.
    let owner = if host.is_some() { Owner::Track(tid) } else { Owner::Master };
    for (o, tg, draft) in st.mixing.writer.drafts() {
        if o == owner && *tg == lane.target && draft.len() >= 2 {
            let line = draft
                .iter()
                .map(|p| pos2(time_to_x(v, lanes, p.time), y_of(p.value)))
                .collect();
            painter.add(egui::Shape::line(line, Stroke::new(2.0_f32, Color32::RED)));
        }
    }
    // The lane's name on a chip of its own (readable over any clip): a
    // click on the name goes to the track's next lane, the cross hides
    // the lanes.
    let chip = {
        let n_lanes = host_lanes(st, host).len();
        let name = format!("{} ({})", lane_label_in(&slots, &lane.target), auto_label);
        let g = ui.painter().layout_no_wrap(name, egui::FontId::proportional(10.5), col);
        let h = 16.0;
        let name_r = Rect::from_min_size(area.left_top() + vec2(3.0, 2.0), vec2(g.size().x + 10.0, h));
        let x_r = Rect::from_min_size(name_r.right_top(), vec2(h, h));
        let chip = name_r.union(x_r);
        let bg = crate::theme::ca(th.panel, 225);
        painter.rect_filled(chip, 4.0, bg);
        painter.rect_stroke(chip, 4.0, Stroke::new(1.0_f32, col.gamma_multiply(0.7)));
        painter.galley(pos2(name_r.left() + 5.0, name_r.center().y - g.size().y / 2.0), g, col);
        let nr = ui.interact(name_r, egui::Id::new(("af2-lane-chip", tid)), Sense::click());
        let xr = ui.interact(x_r, egui::Id::new(("af2-lane-hide", tid)), Sense::click());
        let hot = |r: &egui::Response| r.hovered();
        if hot(&nr) {
            painter.rect_filled(name_r.shrink(1.0), 3.0, col.gamma_multiply(0.15));
        }
        painter.text(
            x_r.center(),
            egui::Align2::CENTER_CENTER,
            "\u{2715}",
            egui::FontId::proportional(10.0),
            if hot(&xr) { Color32::from_rgb(th.text[0], th.text[1], th.text[2]) } else { col },
        );
        let nr = nr.on_hover_text(if n_lanes > 1 {
            crate::i18n::tr("Next lane on this track (L hides them)")
        } else {
            crate::i18n::tr("This track's automation lane (L hides it)")
        });
        let xr = xr.on_hover_text(crate::i18n::tr("Hide this track's lanes"));
        if nr.clicked() && n_lanes > 1 {
            st.mixing.shown.insert(tid, (k + 1) % n_lanes);
        }
        if xr.clicked() {
            match host {
                Some(ti) => st.toggle_lanes(ti),
                None => st.toggle_master_lanes(),
            }
            return;
        }
        chip
    };

    // Editing.
    let id = egui::Id::new(("af2-lane", tid, k));
    let grab_key = id.with("grab");
    let before_key = id.with("before");
    let me = SelLane::Track(tid, k);
    let near = |pos: egui::Pos2| nearest_point(pts, point_at, pos);
    // Where a press would land: on a point (always), on the line (always,
    // over a clip's title bar too, so a line run along the top or bottom
    // of the lane takes points), or anywhere on lane space with no clip;
    // never on a clip's title bar or its body away from the line (those
    // move the clip).
    let edit_rect = lanes.intersect(row);
    // The line's value under `pos` when `pos` is within reach of it.
    let on_line = |pos: egui::Pos2| -> Option<f64> {
        if !edit_rect.contains(pos) {
            return None;
        }
        let t = x_to_time(v, lanes, pos.x);
        let at = lane.value_at(t).unwrap_or(shown_value).clamp(lo, hi);
        ((pos.y - y_of(at)).abs() <= LINE_HIT).then_some(at)
    };
    let wants = |pos: egui::Pos2| -> bool {
        if !edit_rect.contains(pos) || chip.contains(pos) {
            return false;
        }
        if near(pos).is_some() || on_line(pos).is_some() {
            return true;
        }
        if !area.contains(pos) {
            return false;
        }
        !spans
            .iter()
            .any(|(x0, x1)| pos.x >= *x0 && pos.x <= x1.max(x0 + 2.0))
    };
    let mut grab: Option<PointGrab> = ui.data(|d| d.get_temp(grab_key));
    let (hover, down, origin, latest, primary_pressed, now_t) = ui.input(|i| {
        (
            i.pointer.hover_pos(),
            i.pointer.primary_down(),
            i.pointer.press_origin(),
            i.pointer.latest_pos(),
            i.pointer.primary_pressed(),
            i.time,
        )
    });
    // A press anywhere drops the pick, unless it lands on a point.
    if primary_pressed {
        st.mixing.points.note_press(now_t);
    }
    // The picked points, ringed.
    let sel_col = Color32::from_rgb(th.text[0], th.text[1], th.text[2]);
    for &i in st.mixing.points.picked(me, pts.len()) {
        if let Some(p) = pts.get(i) {
            painter.circle_stroke(point_at(p), 4.5, Stroke::new(1.5_f32, sel_col));
        }
    }
    // The lane takes the pointer only where it edits (and only with the
    // Move tool), so the clips under it can be grabbed everywhere else.
    let claim = grab.is_some()
        || ui.ctx().is_being_dragged(id)
        || (st.tool == crate::state::Tool::Move && hover.is_some_and(|hp| wants(hp)));
    if !claim {
        return;
    }
    let resp = ui.interact(edit_rect, id, Sense::click_and_drag());
    // Pressed: pick the point there and grab the pick, or add a point
    // (picked alone) and grab it.
    if primary_pressed && resp.is_pointer_button_down_on() && grab.is_none() {
        if let Some(pos) = origin.or(hover) {
            let before = st.session.clone();
            let g = match near(pos) {
                Some(i) => {
                    let mods = pick_mods(ui);
                    let (sel, anchor, narrow) =
                        press_pick(&mut st.mixing.points, me, pts.len(), i, mods, now_t);
                    // A Ctrl+click that takes a point away grabs nothing.
                    sel.contains(&i).then(|| PointGrab {
                        i,
                        cur: i,
                        off: point_at(&pts[i]) - pos,
                        moved: false,
                        added: false,
                        orig: pts.clone(),
                        sel,
                        anchor,
                        narrow,
                    })
                }
                None => {
                    // On the line: at the line's value (so a press beside a
                    // line at the top or bottom does not nudge it).
                    let p = LanePoint {
                        time: x_to_time(v, lanes, pos.x).max(0.0),
                        value: on_line(pos).unwrap_or_else(|| val_of(pos.y)),
                        curve: Curve::Linear,
                    };
                    let lane = &mut host_lanes(st, host)[k];
                    lane.points.push(p);
                    lane.sort();
                    let i = lane
                        .points
                        .iter()
                        .position(|q| q.time == p.time && q.value == p.value)
                        .unwrap_or(0);
                    let orig = lane.points.clone();
                    st.mixing
                        .points
                        .set(me, vec![i], Some(i), orig.len(), now_t);
                    mark_added(ui, id);
                    Some(PointGrab {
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
                }
            };
            if host.is_some() {
                st.selected_track = Some(tid);
            }
            if let Some(g) = g {
                ui.data_mut(|d| {
                    d.insert_temp(before_key, before);
                    d.insert_temp(grab_key, g.clone());
                });
                grab = Some(g);
            }
        }
    }
    // Held: the pick follows the pointer from its first move, passing
    // the points not picked.
    let mut readout: Option<(egui::Pos2, f64)> = None;
    if let (Some(g), true, Some(pos)) = (grab.as_mut(), down, latest) {
        if g.moved || origin.is_some_and(|o| o != pos) {
            g.moved = true;
            let at = pos + g.off;
            let value = drag_value(
                ui,
                &slots,
                &lane.target,
                val_of(at.y),
                area.height() as f64 / (hi - lo).max(1e-9),
            );
            let o = g.orig[g.i];
            let t = x_to_time(v, lanes, at.x).max(0.0);
            let (moved, map) = move_points(
                &g.orig,
                &g.sel,
                t - o.time,
                value - o.value,
                (0.0, f64::INFINITY),
                (lo, hi),
            );
            g.cur = map[g.i];
            let p = moved[g.cur];
            readout = Some((point_at(&p), p.value));
            let n = moved.len();
            host_lanes(st, host)[k].points = moved;
            let sel = g.sel.iter().map(|&i| map[i]).collect();
            let anchor = g.anchor.and_then(|a| map.get(a).copied());
            st.mixing.points.set(me, sel, anchor, n, now_t);
            ui.data_mut(|d| d.insert_temp(grab_key, g.clone()));
        }
    }
    // Let go: one undo step for the whole gesture.
    if let (Some(g), false) = (grab.clone(), down) {
        ui.data_mut(|d| d.remove::<PointGrab>(grab_key));
        let before: Option<Session> = ui.data_mut(|d| d.remove_temp(before_key));
        if g.narrow && !g.moved {
            let n = host_lanes(st, host)[k].points.len();
            st.mixing.points.set(me, vec![g.i], Some(g.i), n, now_t);
        }
        if let Some(b) = before {
            let was = match host {
                Some(ti) => b.tracks.get(ti).map(|t| t.lanes.clone()),
                None => Some(b.master_lanes.clone()),
            };
            let changed = was.as_ref() != Some(&*host_lanes(st, host));
            if g.added {
                st.commit_session("Add Automation Point", b);
            } else if g.moved && changed {
                st.commit_session(
                    if g.sel.len() > 1 {
                        "Move Automation Points"
                    } else {
                        "Move Automation Point"
                    },
                    b,
                );
            }
        }
        grab = None;
    }
    let now = host_lanes(st, host)[k].points.clone();
    let near_now = |pos: egui::Pos2| nearest_point(&now, point_at, pos);
    let mut removed = false;
    if grab.is_none() && resp.secondary_clicked() {
        if let Some(i) = resp.interact_pointer_pos().and_then(near_now) {
            let before = st.session.clone();
            host_lanes(st, host)[k].points.remove(i);
            st.commit_session("Remove Automation Point", before);
            removed = true;
        }
    }
    // The second click of a double-click that added a point lands on that
    // new point: it stays a ramp (only a double-click on a point already
    // there makes it hold).
    if !removed && resp.double_clicked() && !just_added(ui, id) {
        if let Some(i) = resp.interact_pointer_pos().and_then(near_now) {
            let before = st.session.clone();
            let p = &mut host_lanes(st, host)[k].points[i];
            p.curve = match p.curve {
                Curve::Linear => Curve::Hold,
                _ => Curve::Linear,
            };
            st.commit_session("Edit Automation", before);
        }
    }
    // The point under the pointer (or held), ringed, and a held point's
    // value beside it.
    let hot = if removed {
        None
    } else {
        grab.as_ref()
            .map(|g| g.cur)
            .or_else(|| hover.and_then(near_now))
    };
    if let Some(p) = hot.and_then(|i| now.get(i)) {
        painter.circle_stroke(point_at(p), 5.5, Stroke::new(1.5_f32, col));
    }
    if let Some((at, value)) = readout {
        draw_readout(
            &painter,
            &th,
            at,
            lane_value_text_in(&slots, &lane.target, value),
            lanes.intersect(row),
        );
    }
    if resp.hovered() || grab.is_some() {
        ui.ctx().set_cursor_icon(if grab.is_some() {
            egui::CursorIcon::Grabbing
        } else if hot.is_some() {
            egui::CursorIcon::Grab
        } else {
            egui::CursorIcon::Crosshair
        });
    }
    if grab.is_none() {
        resp.on_hover_text(
            "Press on a point to pick and drag it (it snaps to the default; hold Alt to move \
             freely). Shift+click picks every point from the last one clicked; Ctrl+click picks \
             or drops one; dragging a picked point moves them all, and Delete removes them. \
             Press on the line anywhere, or on empty lane space, to add a point and drag it. \
             Right-click: remove. Double-click: hold or ramp. Clips move by their title bar or \
             their body away from the line.",
        );
    }
}

/// How long after a click adds a point a double-click still counts as the
/// same gesture (seconds).
const ADD_GESTURE_SECS: f64 = 0.6;

/// Notes that a click on lane `id` has just added a point.
pub fn mark_added(ui: &egui::Ui, id: egui::Id) {
    let now = ui.input(|i| i.time);
    ui.data_mut(|d| d.insert_temp(id.with("added-at"), now));
}

/// Whether lane `id` added a point in the click just before this one (a
/// double-click meant to add a point, not to make it hold). Forgets it.
pub fn just_added(ui: &egui::Ui, id: egui::Id) -> bool {
    let now = ui.input(|i| i.time);
    let at: Option<f64> = ui.data_mut(|d| d.remove_temp(id.with("added-at")));
    at.is_some_and(|t| now - t <= ADD_GESTURE_SECS)
}

/// A lane point: a dot that ramps to the next point, or a square that
/// holds its value until the next point (so a hold never hides).
pub fn draw_point(painter: &egui::Painter, at: egui::Pos2, curve: Curve, col: Color32) {
    if curve == Curve::Hold {
        painter.rect_filled(egui::Rect::from_center_size(at, vec2(6.0, 6.0)), 0.0, col);
    } else {
        painter.circle_filled(at, 3.0, col);
    }
}

/// Menu entries to add and show lanes for track `ti`: volume, pan, and
/// every value of the effects in its chain.
pub fn lanes_menu(ui: &mut egui::Ui, st: &mut State, ti: usize) {
    let Some(t) = st.session.tracks.get(ti) else {
        return;
    };
    let mut pick: Option<LaneTarget> = None;
    let has = |tg: &LaneTarget| t.lanes.iter().any(|l| &l.target == tg);
    let mut targets = vec![LaneTarget::Volume];
    if st.session.space.is_none() {
        targets.push(LaneTarget::Pan);
    }
    for tg in targets {
        let label = format!("{}{}", tg.label(), if has(&tg) { " (shown)" } else { "" });
        if ui.button(label).clicked() {
            pick = Some(tg);
            ui.close_menu();
        }
    }
    for p in af2_core::automation::RackParam::ALL {
        let tg = LaneTarget::Rack(p);
        let label = format!("{}{}", tg.label(), if has(&tg) { " (shown)" } else { "" });
        if ui.button(label).clicked() {
            pick = Some(tg);
            ui.close_menu();
        }
    }
    // A MIDI track's instrument plug-in, then each plug-in in the chain:
    // their own controls, by the names the plug-in gives them.
    if t.kind == TrackKind::Midi {
        if let Some(s) = t
            .instrument_plugin
            .as_ref()
            .filter(|s| is_plugin(&s.effect))
        {
            let title = format!("Instrument: {}", crate::plugins::slot_name(s));
            if let Some(id) = plugin_lane_menu(ui, &title, s, ti, &has) {
                pick = Some(plugin_target(s, id, PENDING_INSTRUMENT));
            }
        }
    }
    for (si, s) in t.chain.iter().enumerate() {
        if is_plugin(&s.effect) {
            let title = format!("{} {}", si + 1, crate::plugins::slot_name(s));
            if let Some(id) = plugin_lane_menu(ui, &title, s, ti, &has) {
                pick = Some(plugin_target(s, id, &format!("pending-{si}")));
            }
            continue;
        }
        let names: Vec<String> = match af2_dsp::Effect::from_id(&s.effect) {
            Some(e) => e.params().iter().map(|p| p.name.to_string()).collect(),
            None => af2_fx::info(&s.effect)
                .map(|i| i.params.iter().map(|p| p.name.to_string()).collect())
                .unwrap_or_default(),
        };
        if names.is_empty() {
            continue;
        }
        let title = af2_dsp::Effect::from_id(&s.effect)
            .map(|e| e.name().to_string())
            .or_else(|| af2_fx::info(&s.effect).map(|i| i.name.to_string()))
            .unwrap_or_else(|| s.effect.clone());
        ui.menu_button(format!("{} {}", si + 1, title), |ui| {
            for (pi, name) in names.iter().enumerate() {
                if ui.button(name).clicked() {
                    pick = Some(LaneTarget::Effect {
                        slot: s.ext_id.clone().unwrap_or_else(|| format!("pending-{si}")),
                        param: pi,
                        key: af2_fx::info(&s.effect)
                            .and_then(|i| i.params.get(pi).map(|p| p.key.to_string())),
                    });
                    ui.close_menu();
                }
            }
        });
    }
    if let Some(mut tg) = pick {
        // An effect lane names its slot by id: give the slot one.
        if let LaneTarget::Effect { slot, .. } = &mut tg {
            if let Some(si) = slot
                .strip_prefix("pending-")
                .and_then(|n| n.parse::<usize>().ok())
            {
                let id = af2_interop::audfrm::new_uuid();
                st.session.tracks[ti].chain[si].ext_id = Some(id.clone());
                *slot = id;
            } else if slot == PENDING_INSTRUMENT {
                let id = af2_interop::audfrm::new_uuid();
                if let Some(s) = st.session.tracks[ti].instrument_plugin.as_mut() {
                    s.ext_id = Some(id.clone());
                }
                *slot = id;
            }
        }
        st.add_lane(ti, tg);
    }
}

// ------------------------------------------------------------ plug-in lanes
//
// Lanes on a VST3 plug-in's controls are effect lanes whose slot is a
// plug-in (the MIDI track's instrument or one in the chain) and whose
// value is the control's VST3 id; they hold the control's normalized
// value (0..1), as Audiform saves them (`effect_param`, key `p<id>`).

/// An instrument lane picked before the instrument slot has an id.
const PENDING_INSTRUMENT: &str = "pending-instrument";

fn is_plugin(effect: &str) -> bool {
    af2_core::plugin::is_plugin(effect)
}

/// The slots a track's effect lanes can name: its chain, then (a MIDI
/// track) its instrument plug-in.
pub fn lane_slots(t: &af2_core::Track) -> Vec<af2_core::EffectSlot> {
    let mut v = t.chain.clone();
    if t.kind == TrackKind::Midi {
        v.extend(t.instrument_plugin.clone());
    }
    v
}

/// The plug-in slot with id `slot` among `slots`.
fn plugin_in<'a>(
    slots: &'a [af2_core::EffectSlot],
    slot: &str,
) -> Option<&'a af2_core::EffectSlot> {
    slots
        .iter()
        .find(|s| is_plugin(&s.effect) && s.ext_id.as_deref() == Some(slot))
}

/// The plug-in slot with id `slot` on track `t` (chain or instrument).
fn plugin_slot_of<'a>(t: &'a af2_core::Track, slot: &str) -> Option<&'a af2_core::EffectSlot> {
    let inst = t
        .instrument_plugin
        .iter()
        .filter(|_| t.kind == TrackKind::Midi);
    t.chain
        .iter()
        .chain(inst)
        .find(|s| is_plugin(&s.effect) && s.ext_id.as_deref() == Some(slot))
}

/// A lane target on control `id` of plug-in slot `s` (`pending` names
/// the slot until it has an id).
pub(crate) fn plugin_target(s: &af2_core::EffectSlot, id: u32, pending: &str) -> LaneTarget {
    LaneTarget::Effect {
        slot: s.ext_id.clone().unwrap_or_else(|| pending.to_string()),
        param: id as usize,
        key: Some(af2_core::plugin::param_key(id)),
    }
}

type ParamList = std::rc::Rc<Vec<af2_vst3::protocol::ParamInfo>>;

thread_local! {
    /// Each plug-in copy's controls, fetched at most once a second (a
    /// plug-in can have thousands).
    static PARAMS: std::cell::RefCell<HashMap<String, (std::time::Instant, ParamList)>> =
        Default::default();
}

/// A plug-in slot's controls: as its running copy reported them, else as
/// the scan read them (empty when it is not installed).
pub fn plugin_params(s: &af2_core::EffectSlot) -> ParamList {
    let inst = s.plugin_data().inst;
    let key = format!("{}#{}", s.effect, inst);
    PARAMS.with(|m| {
        let mut m = m.borrow_mut();
        if let Some((at, list)) = m.get(&key) {
            if at.elapsed().as_secs_f64() < 1.0 {
                return list.clone();
            }
        }
        let list: ParamList = std::rc::Rc::new(
            af2_vst3::manager()
                .get(&inst)
                .map(|i| i.params())
                .filter(|p| !p.is_empty())
                .or_else(|| crate::plugins::found(&s.effect).map(|f| f.info.params))
                .unwrap_or_default(),
        );
        m.insert(key, (std::time::Instant::now(), list.clone()));
        list
    })
}

/// Control `id` of plug-in slot `s`, when it is known.
fn plugin_param(s: &af2_core::EffectSlot, id: u32) -> Option<af2_vst3::protocol::ParamInfo> {
    plugin_params(s).iter().find(|p| p.id == id).cloned()
}

/// Control `id` of plug-in slot `s` now (0..1): the running copy's, the
/// saved one, or the control's default.
pub(crate) fn plugin_value(s: &af2_core::EffectSlot, id: u32) -> f64 {
    let d = s.plugin_data();
    af2_vst3::manager()
        .get(&d.inst)
        .and_then(|i| i.value(id))
        .or_else(|| af2_native::manager().get(&d.inst).and_then(|i| i.value(id)))
        .or_else(|| d.param(id))
        .or_else(|| plugin_param(s, id).map(|p| p.default))
        .unwrap_or(0.0)
}

/// A plug-in control's normalized value as the readout shows it: on or
/// off for a switch, the step for a stepped control, else a percentage.
pub fn plugin_value_text(p: Option<&af2_vst3::protocol::ParamInfo>, v: f64) -> String {
    let v = v.clamp(0.0, 1.0);
    match p.map_or(0, |p| p.steps) {
        1 => if v >= 0.5 { "On" } else { "Off" }.into(),
        n if n > 1 => format!(
            "Step {} of {}",
            (v * n as f64).round() as i64 + 1,
            n as i64 + 1
        ),
        _ => format!("{:.1} %", v * 100.0),
    }
}

/// A value on a stepped plug-in control's nearest step (others as they
/// are).
fn plugin_snap(chain: &[af2_core::EffectSlot], target: &LaneTarget, raw: f64) -> Option<f64> {
    let LaneTarget::Effect { slot, param, .. } = target else {
        return None;
    };
    let s = plugin_in(chain, slot)?;
    let n = plugin_param(s, *param as u32)?.steps;
    (n > 0).then(|| (raw.clamp(0.0, 1.0) * n as f64).round() / n as f64)
}

/// The control of plug-in copy `inst` last moved in its own window, if
/// that was in the last two minutes.
fn last_touched(inst: &str) -> Option<u32> {
    let (id, at) = af2_vst3::manager().get(inst)?.last_turned()?;
    (at.elapsed().as_secs() < 120).then_some(id)
}

/// One plug-in's controls as a submenu: the control last moved in its
/// own window first, a search box for long lists. Returns the id picked.
pub(crate) fn plugin_lane_menu(
    ui: &mut egui::Ui,
    title: &str,
    s: &af2_core::EffectSlot,
    ti: usize,
    has: &dyn Fn(&LaneTarget) -> bool,
) -> Option<u32> {
    let mut picked = None;
    ui.menu_button(title, |ui| {
        let all = plugin_params(s);
        let params: Vec<&af2_vst3::protocol::ParamInfo> =
            all.iter().filter(|p| !p.hidden).collect();
        if params.is_empty() {
            ui.label(tr("No controls to automate (the plug-in is not running or not installed)."));
            return;
        }
        let shown = |id: u32| {
            if has(&plugin_target(s, id, "")) {
                " (shown)"
            } else {
                ""
            }
        };
        let inst = s.plugin_data().inst;
        let touched = last_touched(&inst).and_then(|id| params.iter().find(|p| p.id == id));
        match touched {
            Some(p) => {
                if ui
                    .button(format!("Last touched: {}{}", p.title, shown(p.id)))
                    .on_hover_text(tr("The control you last moved in the plug-in's own window."))
                    .clicked()
                {
                    picked = Some(p.id);
                    ui.close_menu();
                }
            }
            None => {
                ui.label(
                    egui::RichText::new(
                        tr("Move a control in the plug-in's window, then open this menu again to pick it."),
                    )
                    .small()
                    .weak(),
                );
            }
        }
        ui.separator();
        let fid = egui::Id::new(("af2-plugin-lane-find", ti, inst.as_str()));
        let mut find: String = ui.data(|d| d.get_temp(fid)).unwrap_or_default();
        if params.len() > 12 {
            ui.add(
                egui::TextEdit::singleline(&mut find)
                    .hint_text(tr("Find a control"))
                    .desired_width(180.0),
            );
            ui.data_mut(|d| d.insert_temp(fid, find.clone()));
        }
        let needle = find.to_lowercase();
        crate::plugins::tall_list(ui, fid.with("list"), |ui| {
            for p in params
                .iter()
                .filter(|p| needle.is_empty() || p.title.to_lowercase().contains(&needle))
            {
                let name = if p.title.is_empty() {
                    format!("Control {}", p.id)
                } else {
                    p.title.clone()
                };
                if ui.button(format!("{name}{}", shown(p.id))).clicked() {
                    picked = Some(p.id);
                    ui.close_menu();
                }
            }
        });
    });
    picked
}

#[cfg(test)]
mod plugin_lane_tests {
    use super::*;
    use af2_vst3::protocol::ParamInfo;

    fn plug(id: &str, params: &[(u32, f64)]) -> af2_core::EffectSlot {
        let mut d = af2_core::plugin::PluginData {
            inst: format!("test-{id}"),
            ..Default::default()
        };
        for &(k, v) in params {
            d.set_param(k, v);
        }
        af2_core::EffectSlot {
            position: None,
            effect: "vst3:00000000000000000000000000000000".into(),
            values: Vec::new(),
            bypass: false,
            sidechain: None,
            data: Some(d.to_json()),
            ext_id: Some(id.into()),
        }
    }

    #[test]
    fn instrument_and_chain_plugin_lanes_read_their_controls() {
        let mut s = Session::new("t", 48_000, 0);
        let tid = s.add_track_of(TrackKind::Midi);
        let t = s.track_mut(tid).unwrap();
        t.instrument_plugin = Some(plug("inst", &[(42, 0.3)]));
        t.chain.push(plug("fx", &[(7, 0.8)]));
        let t = t.clone();
        let inst = plugin_target(t.instrument_plugin.as_ref().unwrap(), 42, "x");
        let fx = plugin_target(&t.chain[0], 7, "x");
        assert_eq!(
            inst,
            LaneTarget::Effect {
                slot: "inst".into(),
                param: 42,
                key: Some("p42".into())
            }
        );
        // The saved values (no running copy in tests).
        assert!((control_value(&t, &inst) - 0.3).abs() < 1e-9);
        assert!((control_value(&t, &fx) - 0.8).abs() < 1e-9);
        let slots = lane_slots(&t);
        assert_eq!(lane_range_in(&slots, &inst), (0.0, 1.0));
        assert_eq!(lane_range_in(&slots, &fx), (0.0, 1.0));
        // Not installed here: named by id, resting at 0.
        assert_eq!(lane_label_in(&slots, &inst), "Control 42");
        assert_eq!(lane_default_in(&slots, &inst), 0.0);
        assert_eq!(lane_value_text_in(&slots, &fx, 0.25), "25.0 %");
        // An audio track's instrument slot is not a lane target.
        let mut a = t.clone();
        a.kind = TrackKind::Audio;
        assert_eq!(lane_slots(&a).len(), 1);
        assert_eq!(control_value(&a, &inst), 0.0);
    }

    #[test]
    fn plugin_values_read_as_switches_steps_or_percent() {
        let info = |steps| ParamInfo {
            id: 1,
            title: "Cutoff".into(),
            units: String::new(),
            steps,
            default: 0.5,
            hidden: false,
            module: String::new(),
        };
        assert_eq!(plugin_value_text(Some(&info(1)), 0.7), "On");
        assert_eq!(plugin_value_text(Some(&info(1)), 0.2), "Off");
        assert_eq!(plugin_value_text(Some(&info(3)), 2.0 / 3.0), "Step 3 of 4");
        assert_eq!(plugin_value_text(Some(&info(0)), 0.5), "50.0 %");
        assert_eq!(plugin_value_text(None, 1.5), "100.0 %");
    }
}

#[cfg(test)]
mod automation_tests {
    use super::*;

    fn one_track() -> (State, TrackId) {
        let mut st = State::new();
        st.session = Session::new("t", 48_000, 0);
        st.mode = crate::state::Mode::Multitrack;
        let id = st.add_track_kind(TrackKind::Audio);
        (st, id)
    }

    #[test]
    fn lanes_are_added_once_and_the_one_added_shows() {
        let (mut st, _) = one_track();
        assert_eq!(st.shown_lane(0), None);
        st.add_lane(0, LaneTarget::Volume);
        assert_eq!(st.shown_lane(0), Some(0));
        st.add_lane(0, LaneTarget::Pan);
        assert_eq!(st.shown_lane(0), Some(1));
        // Volume again: shown, not added twice.
        st.add_lane(0, LaneTarget::Volume);
        assert_eq!(st.session.tracks[0].lanes.len(), 2);
        assert_eq!(st.shown_lane(0), Some(0));
        st.undo();
        st.undo();
        assert_eq!(st.session.tracks[0].lanes.len(), 1);
        // A lane index left from before a lane went: the last one shows.
        st.mixing.shown.insert(st.session.tracks[0].id, 5);
        assert_eq!(st.shown_lane(0), Some(0));
        // Hidden lanes, or a track that is not there.
        st.session.tracks[0].show_lanes = false;
        assert_eq!(st.shown_lane(0), None);
        assert_eq!(st.shown_lane(9), None);
        st.add_lane(9, LaneTarget::Volume);
    }

    #[test]
    fn a_write_pass_goes_into_the_lane_as_one_undo_step() {
        let (mut st, id) = one_track();
        st.session.tracks[0].automation = AutomationMode::Write;
        st.session.tracks[0].volume_db = -3.0;
        let steps = |st: &State| st.session_history.undo_label().map(str::to_string);
        let before_label = steps(&st);
        // Play from 1 s: Write takes every lane from the start.
        st.auto_start(1.0);
        assert!(st.mixing.pass_open());
        // Moves while writing (as the fader would make them).
        let o = Owner::Track(id);
        st.mixing.writer.moved(
            o,
            LaneTarget::Volume,
            AutomationMode::Write,
            -10.0,
            2.0,
            0.1,
        );
        st.mixing
            .writer
            .moved(o, LaneTarget::Volume, AutomationMode::Write, -6.0, 3.0, 0.2);
        // A fader moved meanwhile joins the pass's step rather than its own.
        let b = st.session.clone();
        st.session.tracks[0].pan = 0.5;
        st.commit_live("Pan", b);
        assert_eq!(steps(&st), before_label, "no step of its own");
        st.auto_stop(4.0);
        assert!(!st.mixing.pass_open());
        assert_eq!(steps(&st).as_deref(), Some("Write Automation"));
        let vol = st.session.tracks[0]
            .lanes
            .iter()
            .find(|l| l.target == LaneTarget::Volume)
            .expect("a volume lane");
        assert_eq!(vol.value_at(1.0), Some(-3.0));
        assert!((vol.value_at(2.0).unwrap() + 10.0).abs() < 1e-9);
        assert!((vol.value_at(3.5).unwrap() + 6.0).abs() < 1e-9);
        assert!(
            st.session.tracks[0]
                .lanes
                .iter()
                .any(|l| l.target == LaneTarget::Pan),
            "Write writes pan too"
        );
        st.undo();
        assert!(
            st.session.tracks[0].lanes.is_empty(),
            "one undo takes the pass back"
        );
        // Read mode: nothing is written.
        st.session.tracks[0].automation = AutomationMode::Read;
        st.auto_start(0.0);
        assert!(!st.mixing.pass_open());
        st.auto_stop(2.0);
        assert!(st.session.tracks[0].lanes.is_empty());
    }
}

#[cfg(test)]
mod point_pick_tests {
    use super::*;

    fn pts(times: &[f64]) -> Vec<LanePoint> {
        times
            .iter()
            .map(|&t| LanePoint {
                time: t,
                value: t * 10.0,
                curve: Curve::Linear,
            })
            .collect()
    }

    fn times(p: &[LanePoint]) -> Vec<f64> {
        p.iter().map(|p| p.time).collect()
    }

    #[test]
    fn shift_picks_a_run_and_ctrl_picks_or_drops_one() {
        // A plain click: just that point.
        let (s, a) = pick_points(&[1, 2], Some(1), 4, false, false);
        assert_eq!((s, a), (vec![4], Some(4)));
        // Shift: every point from the last one clicked, both ends in,
        // either way round; the anchor stays.
        let (s, a) = pick_points(&[1], Some(1), 4, true, false);
        assert_eq!((s, a), (vec![1, 2, 3, 4], Some(1)));
        let (s, a) = pick_points(&[5], Some(5), 2, true, false);
        assert_eq!((s, a), (vec![2, 3, 4, 5], Some(5)));
        // Shift again from the same anchor replaces the run.
        let (s, _) = pick_points(&[1, 2, 3, 4], Some(1), 2, true, false);
        assert_eq!(s, vec![1, 2]);
        // Shift with nothing clicked yet: just the point.
        assert_eq!(pick_points(&[], None, 3, true, false).0, vec![3]);
        // Ctrl: one more, or one fewer.
        let (s, a) = pick_points(&[1, 4], Some(4), 2, false, true);
        assert_eq!((s, a), (vec![1, 2, 4], Some(2)));
        let (s, _) = pick_points(&[1, 2, 4], Some(2), 2, false, true);
        assert_eq!(s, vec![1, 4]);
        // Ctrl+Shift adds the run to the pick.
        let (s, _) = pick_points(&[0], Some(3), 5, true, true);
        assert_eq!(s, vec![0, 3, 4, 5]);
    }

    #[test]
    fn a_press_on_a_picked_point_keeps_the_pick_to_drag_it() {
        let mut sel = PointSel::default();
        let lane = SelLane::Track(1, 0);
        sel.note_press(1.0);
        press_pick(&mut sel, lane, 6, 1, (false, false), 1.0);
        sel.note_press(2.0);
        let (p, _, narrow) = press_pick(&mut sel, lane, 6, 4, (true, false), 2.0);
        assert_eq!((p, narrow), (vec![1, 2, 3, 4], false));
        // A plain press on a picked point keeps them all (narrowed to it
        // on a release without a drag).
        sel.note_press(3.0);
        let (p, a, narrow) = press_pick(&mut sel, lane, 6, 2, (false, false), 3.0);
        assert_eq!((p, a, narrow), (vec![1, 2, 3, 4], Some(2), true));
        assert_eq!(sel.picked(lane, 6), &[1, 2, 3, 4]);
        // A press elsewhere drops the pick, as does a change in how many
        // points the lane has.
        assert!(sel.picked(lane, 7).is_empty());
        sel.note_press(4.0);
        assert!(sel.picked(lane, 6).is_empty());
        // And for Shift on the next press on a point.
        sel.note_press(5.0);
        let (p, _, _) = press_pick(&mut sel, lane, 6, 5, (true, false), 5.0);
        assert_eq!(p, vec![5]);
    }

    #[test]
    fn dragged_points_pass_still_ones_and_the_lane_stays_sorted() {
        let orig = pts(&[1.0, 2.0, 3.0, 4.0]);
        // Point 0 dragged past points 1 and 2.
        let (p, map) = move_points(&orig, &[0], 2.5, 0.0, (0.0, 10.0), (-100.0, 100.0));
        assert_eq!(times(&p), vec![2.0, 3.0, 3.5, 4.0]);
        assert_eq!(map, vec![2, 0, 1, 3]);
        assert_eq!(p[map[0]].value, 10.0, "the moved point is the one at 3.5");
        // Dragged back, it lands where it was (from the drag's start).
        let (p, map) = move_points(&orig, &[0], 0.0, 0.0, (0.0, 10.0), (-100.0, 100.0));
        assert_eq!((times(&p), map), (times(&orig), vec![0, 1, 2, 3]));
        // Two picked points move as one, past the one between and after.
        let (p, map) = move_points(&orig, &[0, 2], 1.6, 5.0, (0.0, 10.0), (-100.0, 100.0));
        assert_eq!(times(&p), vec![2.0, 2.6, 4.0, 4.6]);
        assert_eq!((map[0], map[2]), (1, 3));
        assert_eq!((p[1].value, p[3].value), (15.0, 35.0));
        // Landing on a still point's time: after it moving later, before
        // it moving earlier.
        let (_, map) = move_points(&orig, &[0], 1.0, 0.0, (0.0, 10.0), (-100.0, 100.0));
        assert_eq!(map[0], 1);
        let (_, map) = move_points(&orig, &[3], -1.0, 0.0, (0.0, 10.0), (-100.0, 100.0));
        assert_eq!(map[3], 2);
    }

    #[test]
    fn a_dragged_pick_stops_at_the_ends_as_a_group_and_values_stay_in_range() {
        let orig = pts(&[1.0, 2.0, 3.0, 4.0]);
        // Earlier than 0 stops with the earliest picked point at 0.
        let (p, map) = move_points(&orig, &[1, 2], -5.0, 0.0, (0.0, 10.0), (-100.0, 100.0));
        assert_eq!((p[map[1]].time, p[map[2]].time), (0.0, 1.0));
        // Later than the end stops with the latest at the end.
        let (p, map) = move_points(&orig, &[1, 2], 50.0, 0.0, (0.0, 5.0), (-100.0, 100.0));
        assert_eq!((p[map[1]].time, p[map[2]].time), (4.0, 5.0));
        // Each value is kept in range by itself.
        let (p, map) = move_points(&orig, &[0, 3], 0.0, 70.0, (0.0, 10.0), (0.0, 100.0));
        assert_eq!((p[map[0]].value, p[map[3]].value), (80.0, 100.0));
    }
}
