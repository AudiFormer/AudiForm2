// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! MIDI input: armed MIDI tracks listen to one input or all of them, what
//! is played is heard through the first armed track's instrument (on the
//! MIDI thread, straight to the audio thread), and recording turns what
//! each track heard into a bar-aligned MIDI clip.
//!
//! Timing: each event is stamped when it arrives and placed on the
//! timeline through the playhead the audio device reports, sampled every
//! frame while recording, so a slow start of playback does not shift the
//! take.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use af2_core::midi_live::{curve_event, KeyEvent, Keys, Take};
use af2_core::{TrackId, TrackKind};
use af2_engine::LiveNote;

use crate::i18n::tr;
use crate::state::State;

const CLIENT: &str = "Audiform";
/// How often the list of inputs is read again (new devices).
const RESCAN: Duration = Duration::from_secs(2);
/// After a MIDI keyboard plays a note, the computer keyboard leaves
/// notes to it (and goes back to its shortcuts) for this long.
pub const DEVICE_HOLD: Duration = Duration::from_secs(10 * 60);

struct Route {
    track: TrackId,
    /// None: every input.
    input: Option<String>,
    keys: Keys,
}

#[derive(Default)]
struct Shared {
    routes: Vec<Route>,
    /// The track whose instrument plays what is heard.
    monitor: Option<TrackId>,
    sender: Option<rtrb::Producer<LiveNote>>,
    /// Recording: (arrival, track, event).
    capture: Option<Vec<(Instant, TrackId, KeyEvent)>>,
    /// VST3 instruments (crate::instruments): the monitored track plays
    /// one, through the engine's keys player and this sender.
    keys_on: bool,
    keys: Option<rtrb::Producer<af2_dsp::instrument::NoteEvent>>,
    /// Preferences > Multitrack > MIDI's note on velocity mapping.
    velocity: af2_core::midi_live::VelocityMap,
    /// When a MIDI keyboard last played a note (see [`DEVICE_HOLD`]).
    device_note: Option<Instant>,
}

impl Shared {
    fn take_in(&mut self, port: &str, msg: &[u8]) {
        let now = Instant::now();
        if is_note_on(msg) {
            self.device_note = Some(now);
        }
        let mut events = Vec::new();
        let Shared {
            routes,
            monitor,
            sender,
            capture,
            keys_on,
            keys,
            velocity,
            ..
        } = self;
        for r in routes.iter_mut() {
            if r.input.as_deref().is_some_and(|p| p != port) {
                continue;
            }
            events.clear();
            r.keys.feed(msg, &mut events);
            // What is heard and what is recorded both go through the
            // velocity curve.
            for e in events.iter_mut() {
                *e = curve_event(*e, velocity);
            }
            for e in &events {
                // A VST3 instrument plays it (crate::instruments).
                if *monitor == Some(r.track) && *keys_on {
                    if let Some(k) = keys.as_mut() {
                        let _ = k.push(crate::instruments::note_event(e));
                    }
                }
                if *monitor == Some(r.track) && !*keys_on {
                    if let Some(s) = sender.as_mut() {
                        let n = match *e {
                            KeyEvent::On {
                                pitch, velocity, ..
                            } => Some(LiveNote::On {
                                pitch,
                                velocity: (velocity * 127.0).round().clamp(1.0, 127.0) as u8,
                                pan: 0.0,
                            }),
                            KeyEvent::Off { pitch, .. } => Some(LiveNote::Off(pitch)),
                            KeyEvent::Control {
                                controller, value, ..
                            } => Some(LiveNote::Control { controller, value }),
                        };
                        if let Some(n) = n {
                            let _ = s.push(n);
                        }
                    }
                }
                if let Some(c) = capture.as_mut() {
                    c.push((now, r.track, *e));
                }
            }
        }
    }
}

/// The MIDI input's state in the app.
pub struct MidiIn {
    shared: Arc<Mutex<Shared>>,
    conns: Vec<(String, midir::MidiInputConnection<String>)>,
    ports: Vec<String>,
    scanned: Option<Instant>,
    /// While recording: (when, playhead) pairs from the device clock.
    clock: Vec<(Instant, f64)>,
    pub recording: bool,
    error_shown: bool,
    /// Inputs that would not open (said once each), and what to tell.
    failed: Vec<String>,
    notices: Vec<String>,
    /// The MIDI track the computer keyboard plays in the Multitrack this
    /// frame (shown on the transport); see [`State::session_keys`].
    pub keys_track: Option<TrackId>,
    /// The octave of its bottom letter row (Z is C of it; 4: middle C).
    /// One octave for the computer keyboard everywhere: the Piano Roll's
    /// keys use it too, so Page Up there carries over to the Multitrack.
    pub kb_octave: i32,
    /// Keys held: (key, pitch played, pitch heard, channel).
    kb_held: Vec<(egui::Key, u8, u8, u8)>,
}

impl Default for MidiIn {
    fn default() -> Self {
        MidiIn {
            shared: Arc::new(Mutex::new(Shared::default())),
            conns: Vec::new(),
            ports: Vec::new(),
            scanned: None,
            clock: Vec::new(),
            recording: false,
            error_shown: false,
            failed: Vec::new(),
            notices: Vec::new(),
            keys_track: None,
            kb_octave: 4,
            kb_held: Vec::new(),
        }
    }
}

/// The MIDI inputs present now, by name.
pub fn inputs() -> Vec<String> {
    let Ok(m) = midir::MidiInput::new(CLIENT) else {
        return Vec::new();
    };
    m.ports()
        .iter()
        .filter_map(|p| m.port_name(p).ok())
        .collect()
}

impl MidiIn {
    /// The input names last seen.
    pub fn ports(&self) -> &[String] {
        &self.ports
    }

    /// A MIDI keyboard is in use: it played a note within [`DEVICE_HOLD`].
    pub fn device_playing(&self) -> bool {
        self.lock()
            .device_note
            .is_some_and(|t| t.elapsed() < DEVICE_HOLD)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens exactly the inputs `wanted` names (None in it: every input).
    fn open(&mut self, wanted: &[Option<String>]) {
        let all = wanted.iter().any(Option::is_none);
        let want: Vec<String> = if all {
            self.ports.clone()
        } else {
            wanted.iter().flatten().cloned().collect()
        };
        self.conns.retain(|(name, _)| want.contains(name));
        for name in want {
            if self.conns.iter().any(|(n, _)| *n == name) || !self.ports.contains(&name) {
                continue;
            }
            let Ok(mut input) = midir::MidiInput::new(CLIENT) else {
                continue;
            };
            input.ignore(midir::Ignore::SysexAndTime);
            let Some(port) = input
                .ports()
                .into_iter()
                .find(|p| input.port_name(p).ok().as_deref() == Some(name.as_str()))
            else {
                continue;
            };
            let shared = self.shared.clone();
            match input.connect(
                &port,
                "Audiform input",
                move |_stamp, msg, port_name: &mut String| {
                    if let Ok(mut s) = shared.lock() {
                        s.take_in(port_name, msg);
                    }
                },
                name.clone(),
            ) {
                Ok(c) => {
                    self.failed.retain(|f| *f != name);
                    self.conns.push((name, c));
                }
                Err(e) => {
                    // Said once per input: often another program holds it
                    // (Windows lets only one program have a MIDI input).
                    if !self.failed.contains(&name) {
                        self.failed.push(name.clone());
                        self.notices.push(format!(
                            "The MIDI input \"{name}\" could not be opened ({e}). If another program is using it, close that program."
                        ));
                    }
                }
            }
        }
    }
}

/// A take's notes and controller moves put into `target` (both in beats,
/// shifted to its start); what starts before the clip is left out, and the
/// clip grows to the end of the bar of its last note.
fn merge_take(
    target: &mut af2_core::midi::MidiClip,
    take: af2_core::midi::MidiClip,
    tempo: &af2_core::midi::Tempo,
    replace: Option<(f64, f64)>,
) {
    // Replace: the notes starting in the span recorded over (clip beats)
    // go first, and the controller moves in it.
    if let Some((a, b)) = replace {
        target.notes.retain(|n| n.start < a || n.start >= b);
        target.controls.retain(|e| e.at < a || e.at >= b);
    }
    let off = take.start - target.start;
    let mut end = target.length;
    for mut n in take.notes {
        n.start += off;
        if n.start < 0.0 {
            continue;
        }
        end = end.max(n.start + n.length);
        target.notes.push(n);
    }
    for mut e in take.controls {
        e.at += off;
        if e.at >= 0.0 {
            target.controls.push(e);
        }
    }
    target.notes.sort_by(|a, b| a.start.total_cmp(&b.start));
    target.controls.sort_by(|a, b| a.at.total_cmp(&b.at));
    if end > target.length + 1e-9 {
        let (bar, into, _) = tempo.bar_at(target.start + end);
        let bar = if into < 1e-6 { bar } else { bar + 1 };
        target.length = tempo.bar_start(bar) - target.start;
    }
}

impl State {
    /// Each frame: armed MIDI tracks get their inputs, the monitored
    /// track its instrument, and a recording its clock.
    pub fn midi_tick(&mut self) {
        let armed: Vec<(usize, TrackId, Option<String>)> = self
            .session
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == TrackKind::Midi && t.armed)
            .filter(|(_, t)| t.midi_in.as_deref() != Some("none"))
            .map(|(i, t)| (i, t.id, t.midi_in.clone()))
            .collect();
        // The inputs are listed only for MIDI tracks (their input menus
        // and arming): a session without one never scans (a scan takes
        // milliseconds on this thread).
        let has_midi = self
            .session
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Midi);
        let rescan = has_midi
            && match self.midi.scanned {
                Some(t) => t.elapsed() > RESCAN,
                None => true,
            };
        if armed.is_empty() && self.midi.conns.is_empty() && !rescan {
            return;
        }
        if rescan {
            self.midi.ports = inputs();
            self.midi.scanned = Some(Instant::now());
        }
        // The instrument that plays what is heard.
        let monitor = armed.first().filter(|_| self.prefs.midi_monitor).cloned();
        if let Some((ti, _, _)) = &monitor {
            self.audition_for(*ti);
        }
        let sender = {
            let s = self.midi.lock();
            match s.sender.as_ref() {
                Some(p) => p.is_abandoned(),
                None => true,
            }
        };
        let fresh = if sender {
            self.engine.as_mut().and_then(|e| e.take_note_sender())
        } else {
            None
        };
        // VST3 instruments (crate::instruments): the keys player and its
        // sender, and whether each armed track's instrument takes the
        // sustain pedal itself.
        let keys_on = match &monitor {
            Some((ti, _, _)) => crate::instruments::keys_for(self, *ti),
            None => {
                crate::instruments::keys_stop(self);
                false
            }
        };
        let keys_gone = self
            .midi
            .lock()
            .keys
            .as_ref()
            .is_none_or(|p| p.is_abandoned());
        let fresh_keys = if keys_gone {
            self.engine.as_mut().and_then(|e| e.take_keys_sender())
        } else {
            None
        };
        if fresh_keys.is_some() {
            crate::instruments::keys_forget();
        }
        let pedals: Vec<(TrackId, bool)> = armed
            .iter()
            .filter_map(|(_, id, _)| Some((*id, crate::instruments::pass_pedal(self, *id)?)))
            .collect();
        {
            let mut s = self.midi.lock();
            if fresh.is_some() {
                s.sender = fresh;
            }
            if fresh_keys.is_some() {
                s.keys = fresh_keys;
            }
            s.keys_on = keys_on;
            if s.velocity != self.prefs.midi_velocity_map {
                s.velocity = self.prefs.midi_velocity_map.clone();
            }
            let old_monitor = s.monitor;
            s.monitor = monitor.map(|m| m.1);
            if old_monitor != s.monitor {
                if let Some(p) = s.sender.as_mut() {
                    let _ = p.push(LiveNote::AllOff);
                }
            }
            // Keep each route's keys while its track and input stay.
            let mut old = std::mem::take(&mut s.routes);
            for (_, id, input) in &armed {
                let keys = match old.iter().position(|r| r.track == *id && r.input == *input) {
                    Some(k) => old.remove(k).keys,
                    // The pedals go on to the instrument (which holds
                    // notes while they are down), and a recording keeps
                    // them as controller moves with the keys' own lengths.
                    None => {
                        let mut k = Keys::default();
                        k.pass_pedal = true;
                        k
                    }
                };
                s.routes.push(Route {
                    track: *id,
                    input: input.clone(),
                    keys,
                });
                if let Some(&(_, pass)) = pedals.iter().find(|p| p.0 == *id) {
                    if let Some(r) = s.routes.last_mut() {
                        r.keys.pass_pedal = pass;
                    }
                }
            }
        }
        let wanted: Vec<Option<String>> = armed.iter().map(|a| a.2.clone()).collect();
        self.midi.open(&wanted);
        for n in std::mem::take(&mut self.midi.notices) {
            self.error(n);
        }
        // A track set to an input that is not there now.
        for (_, _, input) in &armed {
            if let Some(name) = input {
                if !self.midi.ports.contains(name) && !self.midi.failed.contains(name) {
                    self.midi.failed.push(name.clone());
                    self.error(format!(
                        "The MIDI input \"{name}\" set on an armed track is not connected. Pick another in the track's input menu."
                    ));
                }
            }
        }
        if !armed.is_empty() && self.midi.ports.is_empty() && !self.midi.error_shown {
            self.midi.error_shown = true;
            self.error(tr(
                "No MIDI input was found. Plug in a MIDI keyboard to play armed MIDI tracks.",
            ));
        }
        if self.midi.recording {
            let pos = self.position();
            self.midi.clock.push((Instant::now(), pos));
            self.replace_as_it_goes(pos);
        }
    }

    /// Recording into the Piano Roll's clip with Replace on: from the first
    /// key played, the clip's notes (and controller moves) are cleared as
    /// the playhead passes them, so what is replaced shows as it goes.
    fn replace_as_it_goes(&mut self, now: f64) {
        let Some(clip) = self.piano_rec_clip.filter(|_| self.piano_rec_replace) else {
            return;
        };
        if self.piano_rec_from.is_none() {
            // The first key down so far, placed by the clock.
            let first = self.midi.lock().capture.as_ref().and_then(|c| {
                c.iter()
                    .find(|e| {
                        e.1 == self.track_of_clip(clip).unwrap_or(e.1)
                            && matches!(e.2, KeyEvent::On { .. })
                    })
                    .map(|e| e.0)
            });
            if let Some(at) = first {
                let k = self.midi.clock.partition_point(|c| c.0 <= at);
                let (inst, pos) = if k > 0 {
                    self.midi.clock[k - 1]
                } else {
                    self.midi.clock[0]
                };
                let t = if at >= inst {
                    pos + (at - inst).as_secs_f64()
                } else {
                    pos - (inst - at).as_secs_f64()
                };
                self.piano_rec_from = Some(t.max(0.0));
            }
        }
        let Some(from) = self.piano_rec_from else {
            return;
        };
        let tempo = self.session.tempo.clone();
        if let Some(c) = self
            .session
            .tracks
            .iter_mut()
            .flat_map(|t| t.midi.iter_mut())
            .find(|m| m.id == clip)
        {
            // From a hair before the first key: a note starting right where
            // it was pressed goes too.
            let (a, b) = (
                tempo.beats(from) - c.start - 0.02,
                tempo.beats(now) - c.start,
            );
            let n0 = c.notes.len() + c.controls.len();
            c.notes.retain(|n| n.start < a || n.start >= b);
            c.controls.retain(|e| e.at < a || e.at >= b);
            if c.notes.len() + c.controls.len() != n0 {
                self.session_version += 1;
                self.session_dirty = true;
            }
        }
    }

    fn track_of_clip(&self, clip: af2_core::ClipId) -> Option<TrackId> {
        self.session
            .tracks
            .iter()
            .find(|t| t.midi.iter().any(|m| m.id == clip))
            .map(|t| t.id)
    }

    /// Any armed MIDI track will record.
    pub fn midi_armed(&self) -> bool {
        self.session
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Midi && t.armed)
    }

    /// A note played on the computer keyboard (the Piano Roll), kept by a
    /// recording as if a MIDI keyboard on `track` played it.
    pub fn midi_capture(&mut self, track: TrackId, e: KeyEvent) {
        if let Some(c) = self.midi.lock().capture.as_mut() {
            c.push((Instant::now(), track, e));
        }
    }

    /// Records into the Piano Roll's clip: what the computer keyboard (and
    /// any MIDI keyboard on armed MIDI tracks) plays, from the playhead.
    pub fn piano_record_start(&mut self, clip: af2_core::ClipId) {
        if self.is_recording() {
            return;
        }
        self.mode = crate::state::Mode::Multitrack;
        self.piano_rec_clip = Some(clip);
        self.piano_rec_from = None;
        self.piano_rec_before = Some(self.session.clone());
        self.midi_record_start();
        self.play();
    }

    /// Starts capturing what armed MIDI tracks hear.
    pub fn midi_record_start(&mut self) {
        self.midi.clock.clear();
        self.midi.recording = true;
        self.midi.lock().capture = Some(Vec::new());
    }

    /// Stops capturing: each track's take becomes a clip on it (one undo
    /// step). Existing clips stay (MIDI records over them, overdub).
    pub fn midi_record_stop(&mut self, stop: f64) {
        if !self.midi.recording {
            return;
        }
        self.midi.recording = false;
        let into = self.piano_rec_clip.take();
        if into.is_some() {
            // Catch up the clearing to the end of the take.
            self.piano_rec_clip = into;
            self.replace_as_it_goes(stop);
            self.piano_rec_clip = None;
        }
        let from = self.piano_rec_from.take();
        let started_as = self.piano_rec_before.take();
        let events = self.midi.lock().capture.take().unwrap_or_default();
        let clock = std::mem::take(&mut self.midi.clock);
        let place = |at: Instant| -> f64 {
            // The latest clock sample at or before the event, else the first.
            let k = clock.partition_point(|c| c.0 <= at);
            let (inst, pos) = if k > 0 {
                clock[k - 1]
            } else {
                clock.first().copied().unwrap_or((at, stop))
            };
            if at >= inst {
                pos + (at - inst).as_secs_f64()
            } else {
                pos - (inst - at).as_secs_f64()
            }
        };
        let mut tracks: Vec<TrackId> = events.iter().map(|e| e.1).collect();
        tracks.dedup();
        tracks.sort_unstable();
        tracks.dedup();
        let before = started_as.clone().unwrap_or_else(|| self.session.clone());
        let mut added = 0;
        for id in tracks {
            // Played into a drum track: on channel 10, General MIDI's drums.
            let drums = self
                .session
                .tracks
                .iter()
                .any(|t| t.id == id && t.is_drums());
            let take = Take {
                events: events
                    .iter()
                    .filter(|e| e.1 == id)
                    .map(|e| {
                        let ev = if drums { drum_channel(e.2) } else { e.2 };
                        (place(e.0).max(0.0), ev)
                    })
                    .collect(),
            };
            let cid = self.session.alloc_id();
            let n = self
                .session
                .tracks
                .iter()
                .map(|t| t.midi.len())
                .sum::<usize>()
                + 1;
            let Some(clip) =
                take.to_clip(&self.session.tempo, stop, None, cid, &format!("Take {n}"))
            else {
                continue;
            };
            // Recorded from the Piano Roll: into its clip, on its track.
            let tempo = self.session.tempo.clone();
            // Replace clears from the first key played (already cleared as
            // the playhead went; the take's own notes go in after).
            let began = from.unwrap_or(stop);
            let replace = self.piano_rec_replace && from.is_some();
            if let Some(target) = into.and_then(|c| {
                self.session
                    .track_mut(id)
                    .and_then(|t| t.midi.iter_mut().find(|m| m.id == c))
            }) {
                let span = replace.then(|| {
                    (
                        tempo.beats(began) - target.start,
                        tempo.beats(stop) - target.start,
                    )
                });
                merge_take(target, clip, &tempo, span);
                added += 1;
                continue;
            }
            if let Some(t) = self.session.track_mut(id) {
                t.midi.push(clip);
                added += 1;
            }
        }
        if added > 0 || (started_as.is_some() && before != self.session) {
            self.commit_session("Record MIDI", before);
        }
    }
}

/// Each frame, before the shortcuts: when the Piano Roll has the keys, or
/// in the Multitrack a selected MIDI clip or an armed MIDI track does, the
/// note keys (no Ctrl, Alt or Command held) are taken out of the input so
/// they play notes instead of running shortcuts. `typing`: a text field
/// has the keys, and nothing is taken.
pub fn take_note_keys(st: &mut State, ctx: &egui::Context, typing: bool) {
    let piano = !typing && st.piano_typing && st.piano_clip.is_some();
    let session = !typing && !piano && st.session_keys_target().is_some();
    let mut typed = Vec::new();
    if piano || session {
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } if !(modifiers.ctrl || modifiers.alt || modifiers.command)
                    && crate::pianoroll::typed_key(*key).is_some() =>
                {
                    if !*repeat {
                        typed.push((*key, *pressed));
                    }
                    false
                }
                _ => true,
            })
        });
    }
    if piano {
        st.piano_keys.extend(std::mem::take(&mut typed));
    }
    st.session_keys(typed, session);
}

/// A note-on with a velocity (a note-on at velocity 0 is a note-off).
fn is_note_on(msg: &[u8]) -> bool {
    msg.len() >= 3 && msg[0] & 0xF0 == 0x90 && msg[2] > 0
}

/// Velocity of notes played on the computer keyboard in the Multitrack.
const KB_VELOCITY: u8 = 100;

impl State {
    /// The MIDI track the computer keyboard plays in the Multitrack, as the
    /// Piano Roll's keys do: a selected MIDI clip's track (with the clip),
    /// else the first armed MIDI track's. None outside the Multitrack, or
    /// while the Piano Roll has the keys.
    pub fn session_keys_target(&self) -> Option<(usize, Option<usize>)> {
        if self.mode != crate::state::Mode::Multitrack
            || (self.piano_typing && self.piano_clip.is_some())
            // A MIDI keyboard is being played: the keys stay shortcuts.
            || self.midi.device_playing()
        {
            return None;
        }
        if let Some((ti, ci)) = self.selected_clip.and_then(|c| self.session.find_midi(c)) {
            return Some((ti, Some(ci)));
        }
        // Nothing selected: only while recording does an armed MIDI track
        // keep the keys (so they can be recorded); stopped, clicking away
        // gives them back to the shortcuts.
        if !(self.is_recording() || self.midi.recording) {
            return None;
        }
        self.session
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Midi && t.armed)
            .map(|ti| (ti, None))
    }

    /// Every frame: the computer keyboard's note keys (`typed`, (key,
    /// down)) play the target track's instrument, and an armed track being
    /// recorded keeps them. `has_keys` false (a text field has them):
    /// nothing plays. Held notes are let go when the target goes or moves.
    pub fn session_keys(&mut self, typed: Vec<(egui::Key, bool)>, has_keys: bool) {
        use crate::pianoroll::{typed_key, typed_pitch, Typed};
        let target = if has_keys {
            self.session_keys_target()
        } else {
            None
        };
        let track = target.map(|(ti, _)| self.session.tracks[ti].id);
        if self.midi.keys_track != track {
            self.session_keys_release();
            self.midi.keys_track = track;
        }
        let (Some((ti, ci)), Some(track)) = (target, track) else {
            return;
        };
        let t = &self.session.tracks[ti];
        let channel = if t.is_drums() { 9 } else { 0 };
        // Heard at the clip's pitch, kept as played (as in the Piano Roll).
        let shift = ci.map_or(0, |ci| t.midi[ci].pitch.round() as i32);
        let armed = t.armed;
        for (key, down) in typed {
            match typed_key(key) {
                Some(Typed::OctaveDown) if down => {
                    self.midi.kb_octave = (self.midi.kb_octave - 1).max(-1)
                }
                Some(Typed::OctaveUp) if down => {
                    self.midi.kb_octave = (self.midi.kb_octave + 1).min(8)
                }
                Some(Typed::Note(n)) if down => {
                    if self.midi.kb_held.iter().any(|h| h.0 == key) {
                        continue;
                    }
                    let pitch = typed_pitch(self.midi.kb_octave, n);
                    let heard = (pitch as i32 + shift).clamp(0, 127) as u8;
                    self.audition_on(ti, heard, KB_VELOCITY, 0.0, channel);
                    self.midi.kb_held.push((key, pitch, heard, channel));
                    if armed {
                        self.midi_capture(
                            track,
                            KeyEvent::On {
                                pitch,
                                velocity: KB_VELOCITY as f32 / 127.0,
                                channel,
                            },
                        );
                    }
                }
                Some(Typed::Note(_)) => {
                    let Some(k) = self.midi.kb_held.iter().position(|h| h.0 == key) else {
                        continue;
                    };
                    let (_, pitch, heard, ch) = self.midi.kb_held.remove(k);
                    // Another key may still hold the same note.
                    if !self.midi.kb_held.iter().any(|h| h.2 == heard) {
                        self.audition_off(heard, ch);
                    }
                    if armed {
                        self.midi_capture(track, KeyEvent::Off { pitch, channel: ch });
                    }
                }
                _ => {}
            }
        }
    }

    /// Lets go of every note held on the computer keyboard (kept as let go
    /// by a recording of an armed track).
    fn session_keys_release(&mut self) {
        let held = std::mem::take(&mut self.midi.kb_held);
        let track = self.midi.keys_track;
        let armed =
            track.is_some_and(|id| self.session.tracks.iter().any(|t| t.id == id && t.armed));
        for (_, pitch, heard, ch) in held {
            self.audition_off(heard, ch);
            if let (true, Some(id)) = (armed, track) {
                self.midi_capture(id, KeyEvent::Off { pitch, channel: ch });
            }
        }
    }

    /// The name of the track the computer keyboard plays, for the transport.
    pub fn session_keys_name(&self) -> Option<&str> {
        let id = self.midi.keys_track?;
        self.session
            .tracks
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.name.as_str())
    }
}

/// A key event moved to channel 10 (index 9), where General MIDI keeps
/// the drums.
pub fn drum_channel(e: KeyEvent) -> KeyEvent {
    match e {
        KeyEvent::On {
            pitch, velocity, ..
        } => KeyEvent::On {
            pitch,
            velocity,
            channel: 9,
        },
        KeyEvent::Off { pitch, .. } => KeyEvent::Off { pitch, channel: 9 },
        KeyEvent::Control {
            controller, value, ..
        } => KeyEvent::Control {
            controller,
            value,
            channel: 9,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Mode, RecordTarget};
    use af2_core::AudioBuffer;

    #[test]
    fn inputs_are_scanned_only_with_a_midi_track() {
        let mut st = State::new();
        st.session.tracks.retain(|t| t.kind != TrackKind::Midi);
        st.midi_tick();
        assert!(st.midi.scanned.is_none(), "no MIDI track: no scan");
        st.session.add_track_of(TrackKind::Midi);
        st.midi_tick();
        assert!(st.midi.scanned.is_some(), "a MIDI track lists the inputs");
    }

    /// A MIDI keyboard on every input played into `track`.
    fn listen(st: &State, track: TrackId) {
        st.midi.lock().routes.push(Route {
            track,
            input: None,
            keys: Keys::default(),
        });
    }

    fn play(st: &State, msgs: &[[u8; 3]]) {
        let mut s = st.midi.lock();
        for m in msgs {
            s.take_in("Keyboard", m);
        }
    }

    #[test]
    fn an_armed_midi_track_records_notes_while_an_armed_audio_track_records_audio() {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        st.session.tracks.clear();
        let a = st.session.add_track_of(TrackKind::Audio);
        let m = st.session.add_track_of(TrackKind::Midi);
        let d = st.session.add_track_of(TrackKind::Midi);
        st.session.track_mut(d).unwrap().instrument.kit = Some(Default::default());
        for id in [a, m, d] {
            st.session.track_mut(id).unwrap().armed = true;
        }
        // Only the audio track takes an audio input.
        let sources = crate::record_input::begin(&mut st, RecordTarget::Track(a, 0.0));
        assert_eq!(sources.len(), 1);
        st.midi_record_start();
        st.midi.clock.push((Instant::now(), 0.0));
        listen(&st, m);
        listen(&st, d);
        play(&st, &[[0x90, 60, 100], [0x90, 64, 90]]);
        std::thread::sleep(Duration::from_millis(40));
        play(&st, &[[0x80, 60, 0], [0x80, 64, 0]]);
        st.midi_record_stop(1.0);
        let take = af2_engine::Take {
            source: af2_engine::RecordSource::Input,
            buf: AudioBuffer::new(st.session.rate.max(1), 1, 4_800),
            note: None, ready: None, copy: None,
        };
        crate::record_input::finish(&mut st, vec![take], Some(RecordTarget::Track(a, 0.0)));

        let mt = st.session.tracks.iter().find(|t| t.id == m).unwrap();
        assert!(mt.clips.is_empty(), "no audio take on the MIDI track");
        assert_eq!(mt.midi.len(), 1, "one MIDI clip");
        let mut pitches: Vec<u8> = mt.midi[0].notes.iter().map(|n| n.pitch).collect();
        pitches.sort_unstable();
        assert_eq!(pitches, [60, 64]);
        assert!(mt.midi[0].notes.iter().all(|n| n.channel == 0));
        // The drum track keeps General MIDI's drum channel.
        let dt = st.session.tracks.iter().find(|t| t.id == d).unwrap();
        assert!(dt.clips.is_empty());
        assert_eq!(dt.midi.len(), 1);
        assert!(dt.midi[0].notes.iter().all(|n| n.channel == 9));
        let at = st.session.tracks.iter().find(|t| t.id == a).unwrap();
        assert_eq!(at.clips.len(), 1, "the audio track still gets its take");
        assert!(at.midi.is_empty());
    }

    #[test]
    fn a_selected_midi_track_alone_is_no_audio_target() {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        st.session.tracks.clear();
        let m = st.session.add_track_of(TrackKind::Midi);
        st.selected_track = Some(m);
        st.start_recording();
        assert!(!st.is_recording(), "nothing armed: nothing records");
        assert!(st.recording_target.is_none());
    }

    fn keys_session() -> (State, af2_core::ClipId, af2_core::ClipId) {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        st.session.tracks.clear();
        let a = st.session.add_track_of(TrackKind::Audio);
        let m = st.session.add_track_of(TrackKind::Midi);
        let mid = st.session.alloc_id();
        let clip = af2_core::midi::MidiClip::new(mid, "Clip", 0.0, 4.0);
        st.session.track_mut(m).unwrap().midi.push(clip);
        let buf = AudioBuffer::new(48_000, 1, 48_000);
        let doc = st.add_doc("Audio".into(), None, buf);
        st.place_doc(doc, a, 0.0);
        let aid = st.session.tracks[0].clips[0].id;
        (st, mid, aid)
    }

    #[test]
    fn a_selected_midi_clip_gives_the_computer_keyboard_to_its_track() {
        use egui::Key;
        let (mut st, mid, aid) = keys_session();
        let m = st.session.tracks[1].id;
        st.selected_clip = None;
        assert_eq!(st.session_keys_target(), None, "nothing selected");
        st.session_keys(vec![], true);
        assert_eq!(st.session_keys_name(), None);

        st.selected_clip = Some(mid);
        assert_eq!(st.session_keys_target(), Some((1, Some(0))));
        st.session_keys(vec![(Key::Z, true), (Key::E, true)], true);
        assert_eq!(st.midi.keys_track, Some(m));
        assert_eq!(
            st.session_keys_name(),
            Some(st.session.tracks[1].name.as_str())
        );
        let held: Vec<u8> = st.midi.kb_held.iter().map(|h| h.1).collect();
        assert_eq!(held, [60, 76], "Z is middle C, E the E above the next C");
        st.session_keys(vec![(Key::Z, false), (Key::PageUp, true)], true);
        assert_eq!(st.midi.kb_held.len(), 1);
        assert_eq!(st.midi.kb_octave, 5);

        // An audio clip clicked: the keys go back, held notes let go.
        st.selected_clip = Some(aid);
        assert_eq!(st.session_keys_target(), None);
        st.session_keys(vec![], false);
        assert!(st.midi.kb_held.is_empty());
        assert_eq!(st.session_keys_name(), None);

        // Empty space clicked (nothing selected), and leaving the Multitrack.
        st.selected_clip = Some(mid);
        assert!(st.session_keys_target().is_some());
        st.selected_clip = None;
        assert_eq!(st.session_keys_target(), None);
        st.selected_clip = Some(mid);
        st.mode = Mode::Waveform;
        assert_eq!(st.session_keys_target(), None);
        st.mode = Mode::Multitrack;
        // The Piano Roll keeps the keys when it has them.
        st.piano_clip = Some(mid);
        st.piano_typing = true;
        assert_eq!(st.session_keys_target(), None);
        st.piano_typing = false;

        // An armed MIDI track with nothing selected: stopped, clicking
        // away still gives the keys back; recording, it keeps them.
        st.selected_clip = None;
        st.session.tracks[1].armed = true;
        assert_eq!(st.session_keys_target(), None, "armed but stopped");
        st.midi.recording = true;
        assert_eq!(st.session_keys_target(), Some((1, None)));
        st.midi.recording = false;
    }

    #[test]
    fn a_midi_keyboard_being_played_turns_the_computer_keys_off() {
        let (mut st, mid, _aid) = keys_session();
        st.selected_clip = Some(mid);
        assert!(st.session_keys_target().is_some());
        // A note-on from the device (velocity 0 is a note-off: ignored).
        st.midi.lock().take_in("SSL 2+ MIDI", &[0x90, 60, 0]);
        assert!(!st.midi.device_playing());
        st.midi.lock().take_in("SSL 2+ MIDI", &[0x90, 60, 90]);
        assert!(st.midi.device_playing());
        assert_eq!(st.session_keys_target(), None, "the keyboard has the notes");
        // Long after its last note, the computer keys come back.
        st.midi.lock().device_note = Some(Instant::now() - DEVICE_HOLD - Duration::from_secs(1));
        assert!(st.session_keys_target().is_some());
    }

    /// One frame with `key` pressed: the commands its shortcut runs.
    fn press(st: &mut State, key: egui::Key) -> Vec<crate::keymap::Cmd> {
        let km = crate::keymap::Keymap::default();
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            ..Default::default()
        };
        let mut out = Vec::new();
        let _ = ctx.run(raw, |ctx| {
            take_note_keys(st, ctx, false);
            out = km.pressed(ctx, false);
        });
        out
    }

    #[test]
    fn note_keys_skip_their_shortcuts_only_while_a_midi_clip_is_selected() {
        use crate::keymap::Cmd;
        use egui::Key;
        let (mut st, mid, _aid) = keys_session();
        st.selected_clip = Some(mid);
        // 9 (Waveform View) plays a note instead.
        assert!(press(&mut st, Key::Num9).is_empty());
        assert_eq!(st.midi.kb_held.len(), 1);
        assert_eq!(st.mode, Mode::Multitrack);
        // Space is no note key: it still plays.
        assert_eq!(press(&mut st, Key::Space), [Cmd::PlayStop]);
        // Clicked away: the shortcut is back and the note let go.
        st.selected_clip = None;
        assert_eq!(press(&mut st, Key::Num9), [Cmd::WaveformView]);
        assert!(st.midi.kb_held.is_empty());
        assert_eq!(st.midi.keys_track, None);
    }

    #[test]
    fn keys_played_on_an_armed_track_are_recorded() {
        use egui::Key;
        let (mut st, _mid, _aid) = keys_session();
        st.session.tracks[1].armed = true;
        st.selected_clip = None;
        st.midi_record_start();
        st.midi.clock.push((Instant::now(), 0.0));
        st.session_keys(vec![(Key::Z, true)], true);
        std::thread::sleep(Duration::from_millis(40));
        st.session_keys(vec![(Key::Z, false)], true);
        st.midi_record_stop(1.0);
        let t = &st.session.tracks[1];
        assert_eq!(t.midi.len(), 2, "a take beside the clip that was there");
        assert_eq!(t.midi[1].notes.len(), 1);
        assert_eq!(t.midi[1].notes[0].pitch, 60);
    }
}
