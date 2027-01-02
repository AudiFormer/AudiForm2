// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Standard MIDI Files (`.mid`), read and written with `midly`
//! (Unlicense).
//!
//! Reading (types 0 and 1): every SMF track's notes, split by channel (one
//! Audiform2 track per track and channel that has notes), so a file's
//! instruments come apart and its drums are drums. Notes carry velocity and pan
//! (controller 10, applied to the channel's later notes); controller moves
//! (the pedals among them), aftertouch and pitch bend come along, and a
//! part's program picks its sound (see [`set_sound`]). Tempo and time
//! signature meta events become the session's tempo map. The map's
//! changes sit on bar lines, so an event partway through a bar moves to
//! the nearest bar line (counted, so the caller can say so). Notes are in
//! quarter notes either way and keep their exact places.
//!
//! Writing: format 1 at 960 ticks per quarter note. Track 0 holds the
//! tempo map (a tempo and a time signature at each stretch), then one
//! track per MIDI track with the notes of its unmuted clips as they play
//! (cut at the clip's end; through each clip's timing, stretch and whole
//! semitones of pitch), pan as controller 10 when it changes, and the
//! clips' pedals.

use std::collections::HashMap;

use af2_core::midi::{
    ControlEvent, MidiClip, MidiNote, Tempo, TempoKind, AFTERTOUCH, PITCH_BEND, SOSTENUTO, SUSTAIN,
    TICKS_PER_BEAT,
};
use af2_core::synth_model::SynthModel;
use af2_core::{ClipId, Session, Track, TrackId, TrackKind};
use midly::num::{u15, u24, u28, u4, u7};
use midly::{Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};

/// One track's worth of notes from a file, in quarter notes from the start.
#[derive(Debug, Clone, PartialEq)]
pub struct SmfTrack {
    pub name: String,
    /// Its notes' channel.
    pub channel: u8,
    pub notes: Vec<MidiNote>,
    /// Controller moves, aftertouch and pitch bend, in time order.
    pub controls: Vec<ControlEvent>,
    /// The General MIDI program its channel has at its first note.
    pub program: Option<u8>,
    /// Changes to another program after that: a track plays one
    /// instrument, so they are only counted.
    pub later_programs: usize,
    /// The pitch bend range the file asks for, in semitones.
    pub bend_range: Option<f32>,
}

/// The controllers written: sustain, sostenuto and soft pedal.
const PEDALS: [u8; 3] = [SUSTAIN, SOSTENUTO, 67];

#[derive(Debug, Clone)]
pub struct SmfImport {
    pub tracks: Vec<SmfTrack>,
    pub tempo: Tempo,
    /// The file had tempo or time signature events.
    pub has_tempo: bool,
    /// Events that were partway through a bar and moved to a bar line.
    pub moved: usize,
}

fn pan_of(v: u8) -> f32 {
    ((v as f32 - 64.0) / 63.0).clamp(-1.0, 1.0)
}

fn pan_value(p: f32) -> u8 {
    (64.0 + p.clamp(-1.0, 1.0) * 63.0).round().clamp(0.0, 127.0) as u8
}

/// Controllers that set a synth up instead of moving a sound: bank select,
/// data entry, (N)RPN numbers and the channel mode messages. The bank and
/// the bend range are read here; the rest mean nothing out of sequence.
fn is_setup(controller: u8) -> bool {
    matches!(controller, 0 | 32 | 6 | 38 | 96..=101 | 120..=127)
}

/// A note being held: start tick, velocity, pan.
type Held = (u64, u8, f32);

enum MapEvent {
    Tempo(f64),
    Meter(u32, u32),
    /// A glide arriving at this tempo, from the event's tick given.
    Ramp(u64, f64),
}

/// Quarter notes between the tempo events a glide is written as.
const RAMP_STEP: f64 = 0.25;

/// Runs of at least this many evenly spaced tempo events (a beat or less
/// apart) moving one way are read as one glide.
const RAMP_MIN_EVENTS: usize = 4;

/// Folds dense runs of tempo events into glides: each run becomes one
/// `Ramp` at its last event, from its first. Events in tick order.
fn fold_ramps(events: Vec<(u64, usize, MapEvent)>, ppq: f64) -> Vec<(u64, usize, MapEvent)> {
    let bpm_of = |e: &MapEvent| match e {
        MapEvent::Tempo(b) => Some(*b),
        _ => None,
    };
    // (first, last) index of each run.
    let mut ramps: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < events.len() {
        let Some(b0) = bpm_of(&events[i].2) else {
            i += 1;
            continue;
        };
        // Extend over tempo events, evenly spaced, one direction.
        let mut end = i;
        let mut step = 0u64;
        let mut dir = 0.0f64;
        let mut prev = (events[i].0, b0);
        let mut j = i + 1;
        while j < events.len() {
            // A time signature inside (at the glide's last bar) is kept.
            let Some(b) = bpm_of(&events[j].2) else {
                j += 1;
                continue;
            };
            let gap = events[j].0 - prev.0;
            if gap == 0 || gap as f64 > ppq || (step != 0 && gap != step) {
                break;
            }
            let d = b - prev.1;
            if d * dir < 0.0 {
                break;
            }
            if d != 0.0 {
                dir = d.signum();
            }
            step = gap;
            prev = (events[j].0, b);
            end = j;
            j += 1;
        }
        if end + 1 - i >= RAMP_MIN_EVENTS && prev.1 != b0 {
            ramps.push((i, end));
            i = end + 1;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(events.len());
    let mut runs = ramps.into_iter().peekable();
    let mut from = 0u64;
    for (k, ev) in events.into_iter().enumerate() {
        match runs.peek() {
            Some(&(a, _)) if k == a => from = ev.0,
            _ => {}
        }
        match runs.peek() {
            Some(&(_, e)) if k == e => {
                let bpm = bpm_of(&ev.2).unwrap_or(120.0);
                out.push((ev.0, ev.1, MapEvent::Ramp(from, bpm)));
                runs.next();
            }
            Some(&(a, _)) if k >= a && bpm_of(&ev.2).is_some() => {}
            _ => out.push(ev),
        }
    }
    out
}

/// [`read`]'s words for a type 2 file (separate patterns, not one song).
pub const TYPE_2: &str = "MIDI files of type 2 are not supported.";

/// Reads a `.mid` file.
pub fn read(bytes: &[u8]) -> Result<SmfImport, String> {
    let smf = Smf::parse(bytes).map_err(|e| format!("Not a MIDI file: {e}"))?;
    if smf.header.format == Format::Sequential {
        return Err(TYPE_2.into());
    }
    let ppq = match smf.header.timing {
        Timing::Metrical(t) => t.as_int().max(1) as f64,
        Timing::Timecode(..) => {
            return Err("MIDI files timed in SMPTE frames are not supported.".into())
        }
    };
    let mut map: Vec<(u64, usize, MapEvent)> = Vec::new();
    let mut tracks = Vec::new();
    let mut serial = 0usize;
    for (ti, events) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        let mut name = String::new();
        let mut pan = [0f32; 16];
        // Held notes per (channel, key): start tick, velocity, pan; first in, first out.
        let mut held: HashMap<(u8, u8), Vec<Held>> = HashMap::new();
        let mut by_channel: Vec<Vec<MidiNote>> = vec![Vec::new(); 16];
        let mut controls: Vec<ControlEvent> = Vec::new();
        // (channel, tick, program), in time order.
        let mut programs: Vec<(u8, u64, u8)> = Vec::new();
        // The registered parameter each channel's data entry sets.
        let mut rpn = [(127u8, 127u8); 16];
        let mut bend_range = [None::<f32>; 16];
        let close = |by_channel: &mut Vec<Vec<MidiNote>>,
                     ch: u8,
                     key: u8,
                     start: u64,
                     vel: u8,
                     p: f32,
                     end: u64| {
            by_channel[ch as usize].push(MidiNote {
                pitch: key,
                start: start as f64 / ppq,
                length: (end.max(start + 1) - start) as f64 / ppq,
                velocity: vel.clamp(1, 127),
                channel: ch,
                pan: p,
                cents: 0.0,
            });
        };
        for ev in events {
            tick += ev.delta.as_int() as u64;
            match ev.kind {
                TrackEventKind::Meta(MetaMessage::TrackName(n)) if name.is_empty() => {
                    name = String::from_utf8_lossy(n).trim().to_string();
                }
                TrackEventKind::Meta(MetaMessage::Tempo(us)) => {
                    let bpm = 60_000_000.0 / us.as_int().max(1) as f64;
                    serial += 1;
                    map.push((
                        tick,
                        serial,
                        MapEvent::Tempo((bpm * 1000.0).round() / 1000.0),
                    ));
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, pow, _, _)) => {
                    serial += 1;
                    map.push((
                        tick,
                        serial,
                        MapEvent::Meter(num.max(1) as u32, 1u32 << pow.min(5)),
                    ));
                }
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            held.entry((ch, key.as_int())).or_default().push((
                                tick,
                                vel.as_int(),
                                pan[ch as usize],
                            ));
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            if let Some(v) = held.get_mut(&(ch, key.as_int())) {
                                if !v.is_empty() {
                                    let (s, vel, p) = v.remove(0);
                                    close(&mut by_channel, ch, key.as_int(), s, vel, p, tick);
                                }
                            }
                        }
                        MidiMessage::Controller { controller, value } => {
                            let (n, v) = (controller.as_int(), value.as_int());
                            let c = ch as usize;
                            match n {
                                10 => pan[c] = pan_of(v),
                                101 => rpn[c].0 = v,
                                100 => rpn[c].1 = v,
                                // An NRPN takes data entry over.
                                98 | 99 => rpn[c] = (127, 127),
                                6 if rpn[c] == (0, 0) && v > 0 => bend_range[c] = Some(v as f32),
                                _ => {}
                            }
                            if !is_setup(n) {
                                controls.push(ControlEvent {
                                    at: tick as f64 / ppq,
                                    controller: n,
                                    value: v as f32 / 127.0,
                                    channel: ch,
                                });
                            }
                        }
                        MidiMessage::PitchBend { bend } => controls.push(ControlEvent {
                            at: tick as f64 / ppq,
                            controller: PITCH_BEND,
                            value: bend.0.as_int() as f32 / 16383.0,
                            channel: ch,
                        }),
                        MidiMessage::ChannelAftertouch { vel } => controls.push(ControlEvent {
                            at: tick as f64 / ppq,
                            controller: AFTERTOUCH,
                            value: vel.as_int() as f32 / 127.0,
                            channel: ch,
                        }),
                        MidiMessage::ProgramChange { program } => {
                            programs.push((ch, tick, program.as_int()));
                        }
                        MidiMessage::Aftertouch { .. } => {}
                    }
                }
                _ => {}
            }
        }
        // Notes never let go of end with the track.
        let mut rest: Vec<_> = held.into_iter().collect();
        rest.sort_by_key(|((c, k), _)| (*c, *k));
        for ((ch, key), v) in rest {
            for (s, vel, p) in v {
                close(&mut by_channel, ch, key, s, vel, p, tick);
            }
        }
        let used: Vec<usize> = (0..16).filter(|&c| !by_channel[c].is_empty()).collect();
        if used.is_empty() {
            continue;
        }
        let base = if name.is_empty() {
            format!("Track {}", ti + 1)
        } else {
            name
        };
        for &c in &used {
            let mut notes = std::mem::take(&mut by_channel[c]);
            notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
            let ch = c as u8;
            let first = (notes[0].start * ppq).round() as u64;
            // The last program by the first note, or else the first one.
            let mine = || programs.iter().filter(|p| p.0 == ch);
            let program = mine()
                .take_while(|p| p.1 <= first)
                .last()
                .or_else(|| mine().next())
                .map(|p| p.2);
            let mut now = program;
            let later_programs = mine()
                .filter(|p| p.1 > first && now.replace(p.2) != Some(p.2))
                .count();
            tracks.push(SmfTrack {
                name: if used.len() > 1 {
                    format!("{base} (Ch {})", ch + 1)
                } else {
                    base.clone()
                },
                channel: ch,
                notes,
                controls: controls.iter().filter(|e| e.channel == ch).copied().collect(),
                program,
                later_programs,
                bend_range: bend_range[c],
            });
        }
    }
    map.sort_by_key(|(t, s, _)| (*t, *s));
    let map = fold_ramps(map, ppq);
    let (tempo, moved) = tempo_from(&map, ppq);
    Ok(SmfImport {
        tracks,
        tempo,
        has_tempo: !map.is_empty(),
        moved,
    })
}

/// Builds a tempo map from tempo and meter events in tick order.
fn tempo_from(events: &[(u64, usize, MapEvent)], ppq: f64) -> (Tempo, usize) {
    let mut t = Tempo::default();
    let mut moved = 0;
    for (tick, _, e) in events {
        let beats = *tick as f64 / ppq;
        let (bar, into, _) = t.bar_at(beats);
        let on_line = into < 1e-6;
        if !on_line {
            moved += 1;
        }
        let bar = if on_line { bar } else { t.nearest_bar(beats) };
        if let (MapEvent::Ramp(from, bpm), true) = (e, bar > 0) {
            let fb = *from as f64 / ppq;
            let (from_bar, into, _) = t.bar_at(fb);
            let from_bar = if into < 1e-6 {
                from_bar
            } else {
                moved += 1;
                t.nearest_bar(fb)
            };
            t.add_ramp(from_bar, bar, Some(*bpm));
            continue;
        }
        let at = (bar > 0).then(|| t.add_change(bar));
        let seg = match at {
            Some(i) => {
                let c = &t.changes[i];
                (c.bpm, c.beats_per_bar, c.beat_unit)
            }
            None => (t.bpm, t.beats_per_bar, t.beat_unit),
        };
        let (bpm, top, unit) = match e {
            MapEvent::Tempo(b) | MapEvent::Ramp(_, b) => (*b, seg.1, seg.2),
            MapEvent::Meter(top, unit) => (seg.0, *top, *unit),
        };
        t.set_values(at, bpm, top, unit);
    }
    // Changes that change nothing go.
    let mut prev = (t.bpm, t.beats_per_bar, t.beat_unit);
    t.changes.retain(|c| {
        let v = (c.bpm, c.beats_per_bar, c.beat_unit);
        let keep = v != prev || !c.kind.is_immediate();
        prev = v;
        keep
    });
    (t, moved)
}

impl SmfTrack {
    /// Its pedals' moves, of its controllers'.
    pub fn pedals(&self) -> impl Iterator<Item = &ControlEvent> {
        self.controls
            .iter()
            .filter(|e| PEDALS.contains(&e.controller))
    }

    /// Beats from the file's start to its last note's end.
    fn end(&self) -> f64 {
        self.notes
            .iter()
            .map(|n| n.start + n.length)
            .fold(0.0, f64::max)
    }

    /// Its notes and moves as a clip at session beat `start`, `length`
    /// beats long, its own start `from` beats into the file. A controller
    /// moved before that starts the clip at its last value.
    fn clip(&self, id: ClipId, name: &str, start: f64, from: f64, length: f64) -> MidiClip {
        let mut c = MidiClip::new(id, name, start, length);
        c.notes = self
            .notes
            .iter()
            .map(|n| MidiNote {
                start: n.start - from,
                ..*n
            })
            .collect();
        let cut = self.controls.partition_point(|e| e.at < from);
        let (before, after) = self.controls.split_at(cut);
        c.controls = af2_core::midi::standing(before);
        c.controls.extend(after.iter().map(|e| ControlEvent {
            at: e.at - from,
            ..*e
        }));
        c
    }
}

/// The bar line at or after `beat`.
fn bar_ceil(tempo: &Tempo, beat: f64) -> f64 {
    let (bar, into, _) = tempo.bar_at(beat);
    tempo.bar_start(if into < 1e-9 { bar } else { bar + 1 })
}

impl SmfImport {
    /// How long the file is in beats: to the end of its last note's bar.
    pub fn beats(&self) -> f64 {
        let last = self.tracks.iter().map(SmfTrack::end).fold(0.0, f64::max);
        bar_ceil(&self.tempo, last).max(1.0)
    }

    /// Program changes partway through its parts (left out).
    pub fn later_programs(&self) -> usize {
        self.tracks.iter().map(|t| t.later_programs).sum()
    }

    /// Whether it plays at another tempo, or in other bars, than `tempo`.
    pub fn tempo_differs(&self, tempo: &Tempo) -> bool {
        self.has_tempo && self.tempo.segments().ne(tempo.segments())
    }
}

/// Gives a new track the sound a part asks for: a drum kit on channel 10
/// (General MIDI's drums, where export puts a drum track's notes, so it
/// opens in the Drums view too), else the built-in synth model nearest its
/// program. No program, or none near: the synth as it is.
pub fn set_sound(t: &mut Track, part: &SmfTrack) {
    if part.channel == 9 {
        t.instrument.kit = Some(af2_core::drums::DrumKit::default());
        return;
    }
    if let Some(m) = part.program.and_then(model_for) {
        t.instrument = m.preset();
    }
    if let Some(r) = part.bend_range {
        t.instrument.ext.bend_range = r.clamp(0.0, 24.0);
    }
}

/// The built-in synth model nearest a General MIDI program, by family.
/// Only models that play chords, so no note of a file goes missing.
fn model_for(program: u8) -> Option<SynthModel> {
    Some(match program {
        0..=7 => SynthModel::FmKeys,
        8..=15 => SynthModel::FrostBell,
        24..=31 => SynthModel::PulsePluck,
        40..=55 => SynthModel::StringMachine,
        56..=63 => SynthModel::BrassPoly,
        88..=95 => SynthModel::WidePad,
        _ => return None,
    })
}

/// The file's tempo map as a session's, from `at` seconds on, and the
/// session beat there. The file's first tempo also covers the
/// time before it. With tempo or meter changes in the file, the place
/// moves to the nearest bar line, since that is where changes sit.
pub fn tempo_from_file(file: &Tempo, metronome: bool, at: f64) -> (Tempo, f64) {
    let start = Tempo {
        changes: Vec::new(),
        ..file.clone()
    };
    let beat = start.beats(at.max(0.0));
    let mut tempo = file.clone();
    tempo.metronome = metronome;
    let beat = if file.changes.is_empty() {
        beat.round()
    } else {
        let bar = start.nearest_bar(beat);
        for c in &mut tempo.changes {
            c.bar += bar;
            if let TempoKind::Ramp { from_bar } = &mut c.kind {
                *from_bar += bar;
            }
        }
        start.bar_start(bar)
    };
    (tempo, beat)
}

/// Makes the file's tempo map the session's ([`tempo_from_file`]), and
/// returns the session beat at `at` seconds.
pub fn adopt_tempo(session: &mut Session, file: &Tempo, at: f64) -> f64 {
    let (tempo, beat) = tempo_from_file(file, session.tempo.metronome, at);
    session.tempo = tempo;
    beat
}

/// Puts one part on `track` as a clip at session beat `at`, the file's own
/// start there, so the parts of a file stay together.
pub fn add_part(
    session: &mut Session,
    track: TrackId,
    part: &SmfTrack,
    name: &str,
    at: f64,
    length: f64,
) -> Option<ClipId> {
    session.track_index(track)?;
    let id = session.alloc_id();
    let clip = part.clip(id, name, at, 0.0, length);
    let t = session.track_mut(track)?;
    t.midi.push(clip);
    if let Some(r) = part.bend_range {
        fit_bends(t, id, r);
    }
    Some(id)
}

/// Makes the clip just added to `t` bend as far as its file asks, `range`
/// semitones each way: the track takes that range, or, when other clips on
/// it bend already (they must sound as they did) or it can't go so far, the
/// clip's moves are made larger or smaller to match.
fn fit_bends(t: &mut Track, clip: ClipId, range: f32) {
    let bends = |c: &MidiClip| c.controls.iter().any(|e| e.controller == PITCH_BEND);
    if !t.midi.iter().any(|c| c.id == clip && bends(c)) {
        return;
    }
    let have = &mut t.instrument.ext.bend_range;
    if !t.midi.iter().any(|c| c.id != clip && bends(c)) {
        *have = range.clamp(0.0, 24.0);
    }
    let by = range / have.max(0.01);
    if (by - 1.0).abs() < 1e-4 {
        return;
    }
    for e in t.midi.iter_mut().filter(|c| c.id == clip).flat_map(|c| &mut c.controls) {
        if e.controller == PITCH_BEND {
            e.value = (0.5 + (e.value - 0.5) * by).clamp(0.0, 1.0);
        }
    }
}

/// Puts imported tracks into `session` as new MIDI tracks, each with one
/// clip from the bar its first note is in to the bar after its last note
/// ends. With `replace_tempo`, the file's tempo map replaces the
/// session's (before the clips are placed, so bars come out right).
pub fn add_to_session(session: &mut Session, imp: &SmfImport, replace_tempo: bool) -> Vec<TrackId> {
    if replace_tempo {
        adopt_tempo(session, &imp.tempo, 0.0);
    }
    let mut ids = Vec::new();
    for tr in &imp.tracks {
        let id = session.add_track_of(TrackKind::Midi);
        let first = tr.notes.iter().map(|n| n.start).fold(f64::MAX, f64::min);
        let tempo = &session.tempo;
        let start = tempo.bar_floor(first.max(0.0));
        let end = bar_ceil(tempo, tr.end());
        let clip_id = session.alloc_id();
        let t = session.track_mut(id).expect("just added");
        t.name = tr.name.clone();
        set_sound(t, tr);
        t.midi
            .push(tr.clip(clip_id, &tr.name, start, start, (end - start).max(1.0)));
        ids.push(id);
    }
    ids
}

fn tick(beats: f64) -> u64 {
    (beats * TICKS_PER_BEAT as f64).round().max(0.0) as u64
}

/// Turns (tick, order, event) into delta-timed events, ending the track.
fn finish<'a>(mut evs: Vec<(u64, u8, TrackEventKind<'a>)>) -> Vec<TrackEvent<'a>> {
    evs.sort_by_key(|(t, o, _)| (*t, *o));
    let mut out = Vec::with_capacity(evs.len() + 1);
    let mut last = 0u64;
    for (t, _, kind) in evs {
        out.push(TrackEvent {
            delta: u28::new((t - last).min(0x0FFF_FFFF) as u32),
            kind,
        });
        last = t;
    }
    out.push(TrackEvent {
        delta: u28::new(0),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });
    out
}

/// Writes every MIDI track of `session` as a format 1 `.mid` file.
pub fn write(session: &Session) -> Result<Vec<u8>, String> {
    let names: Vec<Vec<u8>> = std::iter::once(session.name.clone().into_bytes())
        .chain(
            session
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Midi || !t.midi.is_empty())
                .map(|t| t.name.clone().into_bytes()),
        )
        .collect();
    let mut smf = Smf::new(Header::new(
        Format::Parallel,
        Timing::Metrical(u15::new(TICKS_PER_BEAT as u16)),
    ));
    // Track 0: the tempo map.
    let mut evs = vec![(
        0,
        0,
        TrackEventKind::Meta(MetaMessage::TrackName(&names[0])),
    )];
    let us = |bpm: f64| (60_000_000.0 / bpm).round().clamp(1.0, 16_777_215.0) as u32;
    for s in session.tempo.segments() {
        let t = tick(s.beat);
        if s.is_ramp() {
            // A glide as a run of tempo events, one every sixteenth, each
            // the steady tempo that lasts that step's exact time.
            let steps = (s.ramp_beats / RAMP_STEP).round().max(1.0) as u32;
            let h = s.ramp_beats / steps as f64;
            for k in 0..steps {
                let b = s.beat + k as f64 * h;
                let secs = s.secs_at(b + h) - s.secs_at(b);
                let bpm = 60.0 * h / secs;
                evs.push((
                    tick(b),
                    2,
                    TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us(bpm)))),
                ));
            }
            continue;
        }
        let pow = s.beat_unit.max(1).trailing_zeros() as u8;
        evs.push((
            t,
            1,
            TrackEventKind::Meta(MetaMessage::TimeSignature(
                s.beats_per_bar.min(255) as u8,
                pow,
                24,
                8,
            )),
        ));
        evs.push((
            t,
            2,
            TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us(s.bpm)))),
        ));
    }
    smf.tracks.push(finish(evs));

    let midi_tracks = session
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Midi || !t.midi.is_empty());
    for (k, tr) in midi_tracks.enumerate() {
        // The notes as they play: through each clip's timing and stretch,
        // transposed by its whole semitones of pitch shift and each note
        // to the nearest semitone of its own tuning (a fraction of a
        // semitone has no place in a MIDI 1.0 note number and is left
        // out: per-note microtuning would need a channel and pitch bend
        // per note).
        // A drum track's notes all go on channel 10, General MIDI's drums.
        let drums = tr.is_drums();
        let tempo = &session.tempo;
        let mut notes: Vec<(u64, u64, MidiNote)> = Vec::new();
        for c in tr.midi.iter().filter(|c| !c.muted) {
            for n in c.notes.iter().filter(|n| n.start < c.length) {
                let s = tick(c.beats_at(n.start, tempo));
                let end = (n.start + n.length).min(c.length);
                let e = tick(c.beats_at(end, tempo)).max(s + 1);
                let pitch = c.key_of(n);
                notes.push((
                    s,
                    e,
                    MidiNote {
                        pitch,
                        cents: 0.0,
                        channel: if drums { 9 } else { n.channel },
                        ..*n
                    },
                ));
            }
        }
        notes.sort_by_key(|(s, _, n)| (*s, n.channel, n.pitch));
        let mut evs = vec![(
            0,
            0,
            TrackEventKind::Meta(MetaMessage::TrackName(&names[k + 1])),
        )];
        let mut pan = [64u8; 16];
        for (s, e, n) in notes {
            let ch = u4::new(n.channel.min(15));
            let p = pan_value(n.pan);
            if pan[n.channel.min(15) as usize] != p {
                pan[n.channel.min(15) as usize] = p;
                evs.push((
                    s,
                    2,
                    TrackEventKind::Midi {
                        channel: ch,
                        message: MidiMessage::Controller {
                            controller: u7::new(10),
                            value: u7::new(p),
                        },
                    },
                ));
            }
            evs.push((
                s,
                3,
                TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::NoteOn {
                        key: u7::new(n.pitch.min(127)),
                        vel: u7::new(n.velocity.clamp(1, 127)),
                    },
                },
            ));
            evs.push((
                e,
                1,
                TrackEventKind::Midi {
                    channel: ch,
                    message: MidiMessage::NoteOff {
                        key: u7::new(n.pitch.min(127)),
                        vel: u7::new(64),
                    },
                },
            ));
        }
        for c in tr.midi.iter().filter(|c| !c.muted) {
            let mut moves: Vec<&ControlEvent> =
                c.controls.iter().filter(|e| PEDALS.contains(&e.controller) && e.at < c.length).collect();
            moves.sort_by(|a, b| a.at.total_cmp(&b.at));
            let mut put = |at: f64, e: &ControlEvent, value: f32| {
                evs.push((
                    tick(c.beats_at(at, tempo)),
                    2,
                    TrackEventKind::Midi {
                        channel: u4::new(if drums { 9 } else { e.channel.min(15) }),
                        message: MidiMessage::Controller {
                            controller: u7::new(e.controller),
                            value: u7::new((value.clamp(0.0, 1.0) * 127.0).round() as u8),
                        },
                    },
                ));
            };
            for (i, e) in moves.iter().enumerate() {
                put(e.at, e, e.value);
                // One still down at the clip's end comes up there.
                let more = moves[i + 1..].iter().any(|n| (n.controller, n.channel) == (e.controller, e.channel));
                if !more && e.value >= 0.5 {
                    put(c.length, e, 0.0);
                }
            }
        }
        smf.tracks.push(finish(evs));
    }
    let mut out = Vec::new();
    smf.write_std(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_core::midi::TempoChange;

    #[test]
    fn pedals_are_kept_there_and_back() {
        let mut s = Session::default();
        let t = s.add_track_of(TrackKind::Midi);
        let id = s.alloc_id();
        let mut c = MidiClip::new(id, "Piano", 0.0, 8.0);
        c.notes.push(note(60, 0.5, 1.0, 90, 0, 0.0));
        let e = |at, controller, value| ControlEvent { at, controller, value, channel: 0 };
        // (The mod wheel is not a pedal; the soft pedal is never let go.)
        c.controls = vec![e(0.25, 64, 1.0), e(2.5, 64, 0.0), e(3.0, 1, 0.7), e(4.0, 67, 1.0)];
        s.track_mut(t).unwrap().midi.push(c);
        let imp = read(&write(&s).unwrap()).unwrap();
        assert_eq!(imp.tracks[0].controls, [e(0.25, 64, 1.0), e(2.5, 64, 0.0), e(4.0, 67, 1.0), e(8.0, 67, 0.0)]);
        let mut back = Session::default();
        add_to_session(&mut back, &imp, true);
        let c = &back.tracks.iter().find(|t| !t.midi.is_empty()).unwrap().midi[0];
        assert_eq!(c.controls[..3], [e(0.25, 64, 1.0), e(2.5, 64, 0.0), e(4.0, 67, 1.0)]);
    }

    fn note(pitch: u8, start: f64, length: f64, velocity: u8, channel: u8, pan: f32) -> MidiNote {
        MidiNote {
            pitch,
            start,
            length,
            velocity,
            channel,
            pan,
            cents: 0.0,
        }
    }

    fn session() -> Session {
        let mut s = Session::new("Song", 48_000, 0);
        s.tempo = Tempo::constant(96.0, 3, 4);
        s.tempo.changes.push(TempoChange::new(2, 140.0, 6, 8));
        s.tempo.changes.push(TempoChange::new(4, 90.0, 4, 4));
        let a = s.add_track_of(TrackKind::Midi);
        let b = s.add_track_of(TrackKind::Midi);
        let clip = |id, start, notes| MidiClip {
            id,
            name: "c".into(),
            start,
            length: 32.0,
            notes,
            timing: Default::default(),
            stretch: 1.0,
            pitch: 0.0,
            muted: false,
            gain_db: 0.0,
            controls: Vec::new(),
            ext_id: None,
        };
        let ta = s.track_mut(a).unwrap();
        ta.name = "Lead".into();
        ta.midi.push(clip(
            100,
            3.0,
            vec![
                note(60, 0.0, 1.0, 100, 0, 0.0),
                note(64, 0.5, 0.25, 90, 0, -1.0),
                note(67, 1.0 + 1.0 / 960.0, 2.5, 127, 0, 21.0 / 63.0),
                note(60, 4.0, 1.0, 1, 0, 1.0),
            ],
        ));
        let tb = s.track_mut(b).unwrap();
        tb.name = "Drums".into();
        tb.midi.push(clip(
            101,
            0.0,
            vec![
                note(36, 0.0, 0.5, 110, 9, 0.0),
                note(38, 1.0, 0.5, 80, 9, 0.0),
            ],
        ));
        s
    }

    /// Absolute notes per track.
    fn abs(s: &Session) -> Vec<(String, Vec<MidiNote>)> {
        s.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Midi)
            .map(|t| {
                let mut v: Vec<MidiNote> = t
                    .midi
                    .iter()
                    .flat_map(|c| {
                        c.notes.iter().map(move |n| MidiNote {
                            start: c.start + n.start,
                            ..*n
                        })
                    })
                    .collect();
                v.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
                (t.name.clone(), v)
            })
            .collect()
    }

    fn same_notes(a: &[MidiNote], b: &[MidiNote]) {
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            assert_eq!(
                (x.pitch, x.velocity, x.channel),
                (y.pitch, y.velocity, y.channel)
            );
            assert!((x.start - y.start).abs() < 1e-9, "{x:?} {y:?}");
            assert!((x.length - y.length).abs() < 1e-9, "{x:?} {y:?}");
            assert!((x.pan - y.pan).abs() < 1e-6, "{x:?} {y:?}");
        }
    }

    #[test]
    fn a_drum_tracks_notes_are_written_on_channel_10() {
        let mut s = session();
        // Track b ("Drums") plays a kit; its notes were drawn on channel 1.
        let b = &mut s.tracks[1];
        b.instrument.kit = Some(af2_core::drums::DrumKit::BedroomPop);
        for n in &mut b.midi[0].notes {
            n.channel = 0;
        }
        let imp = read(&write(&s).unwrap()).unwrap();
        let drums: Vec<_> = imp.tracks.iter().filter(|t| t.channel == 9).collect();
        assert_eq!(drums.len(), 1);
        assert!(drums[0].notes.iter().all(|n| n.channel == 9));
        // The plain track keeps its own channel.
        assert!(imp.tracks.iter().any(|t| t.channel == 0));
        // Imported again, the drum track plays drums (the Drums view) and
        // the other doesn't.
        let mut back = Session::new("Song", 48_000, 0);
        let ids = add_to_session(&mut back, &imp, true);
        let drums: Vec<bool> = ids
            .iter()
            .map(|id| back.tracks.iter().find(|t| t.id == *id).unwrap().is_drums())
            .collect();
        assert_eq!(drums.iter().filter(|d| **d).count(), 1, "{drums:?}");
        assert_eq!(drums.len(), 2);
    }

    #[test]
    fn export_then_import_is_the_same() {
        let s = session();
        let bytes = write(&s).unwrap();
        let imp = read(&bytes).unwrap();
        assert!(imp.has_tempo);
        assert_eq!(imp.moved, 0);
        assert_eq!(imp.tempo, s.tempo);
        assert_eq!(imp.tracks.len(), 2);
        let mut back = Session::new("Song", 48_000, 0);
        add_to_session(&mut back, &imp, true);
        assert_eq!(back.tempo, s.tempo);
        let (want, got) = (abs(&s), abs(&back));
        for ((wn, w), (gn, g)) in want.iter().zip(&got) {
            assert_eq!(wn, gn);
            same_notes(w, g);
        }
        // Clips start on the bar of their first note.
        let lead = &back.tracks[0].midi[0];
        assert_eq!(lead.start, 3.0);
        assert!(lead.end() >= 3.0 + 5.0);
        // And it writes the same bytes again.
        assert_eq!(write(&back).unwrap()[..], bytes[..]);
    }

    #[test]
    fn glides_are_written_as_tempo_runs_and_read_back_as_glides() {
        use af2_core::midi::TempoKind;
        let mut s = session();
        s.tempo = Tempo::default();
        s.tempo.add_ramp(2, 6, Some(80.0));
        s.tempo.changes.push(TempoChange::new(8, 100.0, 3, 4));
        let i = s.tempo.add_ramp(9, 11, Some(150.0));
        s.tempo.changes[i].beats_per_bar = 5;
        s.tempo.normalize();
        let bytes = write(&s).unwrap();
        let imp = read(&bytes).unwrap();
        assert_eq!(imp.moved, 0);
        let (a, b) = (&imp.tempo, &s.tempo);
        assert_eq!(a.changes.len(), b.changes.len(), "{a:?}");
        for (x, y) in a.changes.iter().zip(&b.changes) {
            assert_eq!(
                (x.bar, x.kind, x.beats_per_bar),
                (y.bar, y.kind, y.beats_per_bar)
            );
            assert!((x.bpm - y.bpm).abs() < 1e-3);
        }
        assert_eq!(a.changes[0].kind, TempoKind::Ramp { from_bar: 2 });
        // The run keeps each step's time, so seconds agree closely.
        for k in 0..60 {
            let q = k as f64;
            assert!((a.secs(q) - b.secs(q)).abs() < 1e-3, "at {q}");
        }
        // A tempo every sixteenth across the glides.
        let smf = Smf::parse(&bytes).unwrap();
        let tempos = smf.tracks[0]
            .iter()
            .filter(|e| matches!(e.kind, TrackEventKind::Meta(MetaMessage::Tempo(_))))
            .count();
        assert_eq!(tempos, 1 + 64 + 1 + 1 + 24 + 1);
    }

    #[test]
    fn export_writes_the_notes_as_they_play() {
        use af2_core::midi::ClipTiming;
        let mut s = Session::new("Song", 48_000, 0);
        s.tempo.changes.push(TempoChange::new(1, 60.0, 4, 4));
        let a = s.add_track_of(TrackKind::Midi);
        let mut c = MidiClip::new(5, "c", 0.0, 8.0);
        c.notes.push(note(60, 1.0, 1.0, 100, 0, 0.0));
        c.notes.push(note(64, 6.0, 1.0, 100, 0, 0.0));
        c.stretch = 0.5;
        c.pitch = 3.4;
        s.track_mut(a).unwrap().midi.push(c.clone());
        // A kept-speed copy at 120 BPM on its own track.
        let b = s.add_track_of(TrackKind::Midi);
        let mut k = MidiClip::new(6, "k", 0.0, 8.0);
        k.notes.push(note(60, 6.0, 1.0, 100, 0, 0.0));
        k.timing = ClipTiming::KeepSpeed { bpm: 120.0 };
        s.track_mut(b).unwrap().midi.push(k);
        let imp = read(&write(&s).unwrap()).unwrap();
        let n = &imp.tracks[0].notes;
        // At 50% beat 1 is half a beat in, transposed up three.
        assert_eq!((n[0].pitch, n[0].start, n[0].length), (63, 0.5, 0.5));
        assert_eq!((n[1].pitch, n[1].start), (67, 3.0));
        // Kept at 120: 6 of its beats are 3 s, which is bar 1 (2 s at
        // 120) plus one beat at 60: session beat 5.
        let kn = &imp.tracks[1].notes;
        assert!((kn[0].start - 5.0).abs() < 1e-3, "{kn:?}");
        assert!((kn[0].length - 0.5).abs() < 1e-3, "{kn:?}");
    }

    #[test]
    fn a_tuned_note_exports_at_its_nearest_semitone_and_imports_untuned() {
        let mut s = Session::new("Song", 48_000, 0);
        let a = s.add_track_of(TrackKind::Midi);
        let mut c = MidiClip::new(5, "c", 0.0, 8.0);
        c.notes.push(MidiNote {
            cents: 160.0,
            ..note(60, 0.0, 1.0, 100, 0, 0.0)
        });
        c.notes.push(MidiNote {
            cents: -49.0,
            ..note(64, 1.0, 1.0, 100, 0, 0.0)
        });
        s.track_mut(a).unwrap().midi.push(c);
        let imp = read(&write(&s).unwrap()).unwrap();
        let n = &imp.tracks[0].notes;
        assert_eq!((n[0].pitch, n[1].pitch), (62, 64));
        assert!(n.iter().all(|n| n.cents == 0.0));
    }

    #[test]
    fn events_inside_a_bar_move_to_a_bar_line() {
        // A tempo change at beat 5 of 4/4 (bar 2 starts at 4): nearest bar 1.
        let ev = vec![
            (0u64, 0usize, MapEvent::Tempo(100.0)),
            (5 * 480, 1, MapEvent::Tempo(150.0)),
            (8 * 480, 2, MapEvent::Meter(3, 4)),
            (8 * 480, 3, MapEvent::Tempo(150.0)),
        ];
        let (t, moved) = tempo_from(&ev, 480.0);
        assert_eq!(moved, 1);
        assert_eq!(t.bpm, 100.0);
        assert_eq!(t.changes.len(), 2);
        assert_eq!((t.changes[0].bar, t.changes[0].bpm), (1, 150.0));
        assert_eq!((t.changes[1].bar, t.changes[1].beats_per_bar), (2, 3));
    }

    /// One track's events as (delta ticks, event).
    type Evs<'a> = Vec<(u32, TrackEventKind<'a>)>;

    fn midi<'a>(ch: u8, message: MidiMessage) -> TrackEventKind<'a> {
        TrackEventKind::Midi {
            channel: u4::new(ch),
            message,
        }
    }
    fn on<'a>(ch: u8, key: u8) -> TrackEventKind<'a> {
        let (key, vel) = (u7::new(key), u7::new(100));
        midi(ch, MidiMessage::NoteOn { key, vel })
    }
    fn off<'a>(ch: u8, key: u8) -> TrackEventKind<'a> {
        let (key, vel) = (u7::new(key), u7::new(0));
        midi(ch, MidiMessage::NoteOff { key, vel })
    }
    fn cc<'a>(ch: u8, n: u8, v: u8) -> TrackEventKind<'a> {
        let (controller, value) = (u7::new(n), u7::new(v));
        midi(ch, MidiMessage::Controller { controller, value })
    }
    fn prog<'a>(ch: u8, p: u8) -> TrackEventKind<'a> {
        let program = u7::new(p);
        midi(ch, MidiMessage::ProgramChange { program })
    }
    fn name(n: &str) -> TrackEventKind<'_> {
        TrackEventKind::Meta(MetaMessage::TrackName(n.as_bytes()))
    }

    /// A file of 480 ticks a beat.
    fn file(format: Format, tracks: Vec<Evs>) -> Vec<u8> {
        let mut smf = Smf::new(Header::new(format, Timing::Metrical(u15::new(480))));
        for t in tracks {
            let mut v: Vec<TrackEvent> = t
                .into_iter()
                .map(|(d, kind)| TrackEvent {
                    delta: u28::new(d),
                    kind,
                })
                .collect();
            v.push(TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            });
            smf.tracks.push(v);
        }
        let mut out = Vec::new();
        smf.write_std(&mut out).unwrap();
        out
    }

    #[test]
    fn a_type_0_file_comes_apart_by_channel_with_its_moves_and_sounds() {
        let bend = midly::PitchBend(midly::num::u14::new(16383));
        let bytes = file(
            Format::SingleTrack,
            vec![vec![
                (0, name("Song")),
                (0, prog(0, 48)),
                (0, cc(0, 7, 127)),
                // Bend range 12, then a plain data entry that is no RPN's.
                (0, cc(0, 101, 0)),
                (0, cc(0, 100, 0)),
                (0, cc(0, 6, 12)),
                (0, cc(0, 101, 127)),
                (0, cc(0, 100, 127)),
                (0, cc(0, 6, 5)),
                (0, on(0, 60)),
                (0, on(9, 36)),
                (240, midi(0, MidiMessage::PitchBend { bend })),
                (0, midi(0, MidiMessage::ChannelAftertouch { vel: u7::new(127) })),
                (240, off(0, 60)),
                (0, off(9, 36)),
                // The same program again is no change; another is.
                (0, prog(0, 48)),
                (0, prog(0, 5)),
            ]],
        );
        let imp = read(&bytes).unwrap();
        assert_eq!(imp.tracks.len(), 2);
        let (a, d) = (&imp.tracks[0], &imp.tracks[1]);
        assert_eq!((a.name.as_str(), d.name.as_str()), ("Song (Ch 1)", "Song (Ch 10)"));
        assert_eq!((a.program, a.later_programs, a.bend_range), (Some(48), 1, Some(12.0)));
        assert_eq!((d.program, d.later_programs), (None, 0));
        let moves: Vec<_> = a.controls.iter().map(|e| (e.at, e.controller, e.value)).collect();
        assert_eq!(
            moves,
            [(0.0, 7, 1.0), (0.5, PITCH_BEND, 1.0), (0.5, AFTERTOUCH, 1.0)]
        );
        assert!(d.controls.is_empty());
        assert!(!imp.has_tempo && imp.beats() == 4.0);

        let mut s = Session::new("t", 48_000, 0);
        add_to_session(&mut s, &imp, false);
        assert_eq!(s.tracks[0].instrument.ext.model, SynthModel::StringMachine);
        assert_eq!(s.tracks[0].instrument.ext.bend_range, 12.0);
        assert!(s.tracks[1].is_drums());
        assert_eq!(s.tracks[0].midi[0].controls.len(), 3);
    }

    #[test]
    fn a_type_1_file_gives_a_part_per_track_and_channel_with_notes() {
        let tempo = TrackEventKind::Meta(MetaMessage::Tempo(u24::new(600_000)));
        let bytes = file(
            Format::Parallel,
            vec![
                vec![(0, name("Conductor")), (0, tempo)],
                vec![(0, name("Keys")), (0, on(0, 60)), (0, on(1, 64)), (480, off(0, 60)), (0, off(1, 64))],
                vec![(0, name("Empty")), (0, cc(2, 7, 90))],
                vec![(0, on(3, 50)), (480, off(3, 50))],
            ],
        );
        let imp = read(&bytes).unwrap();
        let got: Vec<_> = imp.tracks.iter().map(|t| (t.name.as_str(), t.notes.len())).collect();
        assert_eq!(got, [("Keys (Ch 1)", 1), ("Keys (Ch 2)", 1), ("Track 4", 1)]);
        assert_eq!(imp.tempo.bpm, 100.0);
    }

    #[test]
    fn drums_in_a_track_with_other_channels_play_as_drums() {
        let bytes = file(
            Format::Parallel,
            vec![
                vec![
                    (0, name("All")),
                    (0, prog(1, 48)),
                    (0, on(1, 60)),
                    (0, on(9, 36)),
                    (480, off(1, 60)),
                    (0, off(9, 36)),
                ],
                vec![(0, name("Lead")), (0, on(2, 72)), (480, off(2, 72))],
            ],
        );
        let imp = read(&bytes).unwrap();
        let mut s = Session::new("t", 48_000, 0);
        add_to_session(&mut s, &imp, false);
        let got: Vec<_> = s
            .tracks
            .iter()
            .map(|t| (t.name.as_str(), t.is_drums(), t.midi[0].notes[0].pitch))
            .collect();
        assert_eq!(
            got,
            [("All (Ch 2)", false, 60), ("All (Ch 10)", true, 36), ("Lead", false, 72)]
        );
        assert_eq!(s.tracks[0].instrument.ext.model, SynthModel::StringMachine);
    }

    #[test]
    fn a_file_on_a_track_that_bends_already_bends_as_far_as_it_asks() {
        let bend = |v| MidiMessage::PitchBend {
            bend: midly::PitchBend(midly::num::u14::new(v)),
        };
        // Bends of up to 12 semitones: half way up, then right up.
        let bytes = file(
            Format::SingleTrack,
            vec![vec![
                (0, cc(0, 101, 0)),
                (0, cc(0, 100, 0)),
                (0, cc(0, 6, 12)),
                (0, on(0, 60)),
                (240, midi(0, bend(12288))),
                (240, off(0, 60)),
            ]],
        );
        let part = &read(&bytes).unwrap().tracks[0];
        let mut s = Session::new("t", 48_000, 0);
        let t = s.add_track_of(TrackKind::Midi);
        let semis = |s: &Session, k: usize| {
            let t = &s.tracks[0];
            let e = t.midi[k].controls.iter().find(|e| e.controller == PITCH_BEND).unwrap();
            (e.value - 0.5) * 2.0 * t.instrument.ext.bend_range
        };
        // Nothing bends there yet: the track takes the file's range.
        add_part(&mut s, t, part, "a", 0.0, 4.0).unwrap();
        assert_eq!(s.tracks[0].instrument.ext.bend_range, 12.0);
        assert!((semis(&s, 0) - 6.0).abs() < 0.01);
        // Its clips bend at 24: they keep that, and the new one fits in.
        s.track_mut(t).unwrap().instrument.ext.bend_range = 24.0;
        let before = s.tracks[0].midi[0].clone();
        add_part(&mut s, t, part, "b", 4.0, 4.0).unwrap();
        assert_eq!(s.tracks[0].instrument.ext.bend_range, 24.0);
        assert_eq!(s.tracks[0].midi[0], before);
        assert!((semis(&s, 1) - 6.0).abs() < 0.01);
    }

    #[test]
    fn a_clip_starting_late_starts_from_where_its_controllers_stand() {
        // Notes from bar 3; the level is set twice before them.
        let bytes = file(
            Format::Parallel,
            vec![vec![(0, cc(0, 7, 10)), (480, cc(0, 7, 127)), (3360, on(0, 60)), (480, off(0, 60))]],
        );
        let imp = read(&bytes).unwrap();
        let mut s = Session::new("t", 48_000, 0);
        let id = add_to_session(&mut s, &imp, false)[0];
        let c = &s.track_mut(id).unwrap().midi[0];
        assert_eq!((c.start, c.notes[0].start), (8.0, 0.0));
        assert_eq!(c.controls.len(), 1);
        assert_eq!((c.controls[0].at, c.controls[0].value), (0.0, 1.0));
    }

    #[test]
    fn a_files_tempo_map_moves_to_the_bar_it_is_dropped_at() {
        let mut map = Tempo::constant(60.0, 3, 4);
        map.add_ramp(2, 4, Some(90.0));
        let mut s = Session::new("t", 48_000, 0);
        s.tempo.metronome = true;
        // 7 s is beat 7 at 60: bar 3 of 3/4 (beat 6) is nearest.
        assert_eq!(adopt_tempo(&mut s, &map, 7.0), 6.0);
        assert!(s.tempo.metronome, "the metronome switch is the session's");
        let c = &s.tempo.changes[0];
        assert_eq!((c.bar, c.kind), (6, TempoKind::Ramp { from_bar: 4 }));
        // Without changes any beat will do.
        assert_eq!(adopt_tempo(&mut s, &Tempo::constant(60.0, 3, 4), 7.2), 7.0);
    }

    #[test]
    fn bad_files_are_errors_and_damaged_ones_never_panic() {
        assert!(read(b"").is_err());
        assert!(read(b"RIFF....WAVEfmt ").is_err());
        let one = |f| file(f, vec![vec![(0, on(0, 60)), (480, off(0, 60))]]);
        assert_eq!(read(&one(Format::Sequential)).unwrap_err(), TYPE_2);
        assert!(read(&file(Format::Parallel, vec![vec![]])).unwrap().tracks.is_empty());
        let good = write(&session()).unwrap();
        let place = |bytes: &[u8]| {
            if let Ok(imp) = read(bytes) {
                let mut s = Session::new("t", 48_000, 0);
                add_to_session(&mut s, &imp, true);
                assert!(imp.beats().is_finite() && s.duration().is_finite());
            }
        };
        for n in 0..good.len() {
            place(&good[..n]);
        }
        // Every byte changed a few ways.
        for i in 0..good.len() {
            for x in [0x01u8, 0x40, 0x80, 0xFF] {
                let mut b = good.clone();
                b[i] ^= x;
                place(&b);
            }
        }
    }
}
