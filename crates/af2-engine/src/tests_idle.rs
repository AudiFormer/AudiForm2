// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Tests that a stopped engine keeps plug-in instruments quiet: while the
//! transport is stopped and nothing is played, no note reaches a MIDI
//! track's instrument and nothing comes out, through mix rebuilds, jumps
//! of the playhead and input monitoring; and a note an instrument kept
//! through a reset (as many plug-ins do) never sounds again later.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex, MutexGuard};

use af2_core::midi::{MidiClip, MidiNote};
use af2_core::{EffectSlot, Session, TrackKind};
use af2_dsp::instrument::{Instrument, NoteEvent, Timed, Use};

use crate::monitor::{self, Feed, FeedLane};
use crate::plugin_inst::KeysPlayer;
use crate::stream::{Core, CHUNK};
use crate::transport::{Plan, Region};
use crate::{mix_program, routing::Routes, Cmd, Garbage, Program, Shared};

const RATE: u32 = 48_000;

/// What a spy instrument heard and holds. The state is one per use, as
/// a plug-in's live copy is one, whichever build of the mix plays it.
#[derive(Default)]
struct Heard {
    events: Vec<NoteEvent>,
    held: HashSet<(u8, u8)>,
}

static PLAYBACK: Mutex<Option<Heard>> = Mutex::new(None);
static KEYS: Mutex<Option<Heard>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());

fn heard(u: Use) -> MutexGuard<'static, Option<Heard>> {
    let m = match u {
        Use::Playback => &PLAYBACK,
        Use::Keys => &KEYS,
    };
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// An instrument like many plug-ins: a steady tone while any note is on,
/// and a reset that does not let go of its notes.
struct Spy(Use);

impl Instrument for Spy {
    fn render(&mut self, events: &[Timed], l: &mut [f32], r: &mut [f32]) {
        let mut g = heard(self.0);
        let h = g.get_or_insert_with(Heard::default);
        for e in events {
            h.events.push(e.event);
            match e.event {
                NoteEvent::On { pitch, channel, .. } => {
                    h.held.insert((pitch, channel));
                }
                NoteEvent::Off { pitch, channel } => {
                    h.held.remove(&(pitch, channel));
                }
                NoteEvent::Control { .. } => {}
            }
        }
        let v = if h.held.is_empty() { 0.0 } else { 0.25 };
        l.fill(v);
        r.fill(v);
    }
}

fn spy_factory(_slot: &EffectSlot, _rate: u32, u: Use) -> Option<Box<dyn Instrument>> {
    Some(Box::new(Spy(u)))
}

fn setup() -> MutexGuard<'static, ()> {
    let g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    af2_dsp::instrument::register_instrument_factory(spy_factory);
    *heard(Use::Playback) = Some(Heard::default());
    *heard(Use::Keys) = Some(Heard::default());
    g
}

fn take_events(u: Use) -> Vec<NoteEvent> {
    std::mem::take(&mut heard(u).get_or_insert_with(Heard::default).events)
}

fn held(u: Use) -> HashSet<(u8, u8)> {
    heard(u).get_or_insert_with(Heard::default).held.clone()
}

fn core() -> (Core, rtrb::Producer<Cmd>) {
    let (tx, rx) = rtrb::RingBuffer::<Cmd>::new(256);
    let (trash_tx, trash_rx) = rtrb::RingBuffer::<Garbage>::new(4096);
    // What the audio thread hands back is freed here, as the UI does.
    std::mem::forget(trash_rx);
    let shared = Arc::new(Shared {
        playing: AtomicBool::new(false),
        pos: AtomicU64::new(0),
        peak_l: AtomicU32::new(0),
        peak_r: AtomicU32::new(0),
        mean_square: Default::default(),
        bed_peaks: std::array::from_fn(|_| AtomicU32::new(0)),
        bed_count: AtomicU32::new(0),
        src_peaks: std::array::from_fn(|_| AtomicU32::new(0)),
        src_count: AtomicU32::new(0),
    });
    (
        Core::new(rx, trash_tx, shared, RATE, 2, Routes::default()),
        tx,
    )
}

/// A MIDI track playing a plug-in instrument: C4 from 0 s to 8 s and E4
/// from 10 s to 11 s (120 BPM), and an audio track to monitor.
fn session() -> (Session, af2_core::TrackId) {
    let mut s = Session::new("idle", RATE, 0);
    let midi = s.add_track_of(TrackKind::Midi);
    let audio = s.add_track_of(TrackKind::Audio);
    let cid = s.alloc_id();
    let t = s.track_mut(midi).unwrap();
    t.instrument_plugin = Some(EffectSlot {
        position: None,
        sidechain: None,
        effect: "vst3:00112233445566778899AABBCCDDEEFF".into(),
        values: Vec::new(),
        bypass: false,
        data: None,
        ext_id: Some("spy".into()),
    });
    let mut c = MidiClip::new(cid, "c", 0.0, 32.0);
    for (pitch, start, length) in [(60u8, 0.0, 16.0), (64, 20.0, 2.0)] {
        c.notes.push(MidiNote {
            pitch,
            start,
            length,
            velocity: 100,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        });
    }
    t.midi.push(c);
    (s, audio)
}

fn program(s: &Session) -> Box<Program> {
    Box::new(mix_program(s, &|_| None, RATE))
}

/// Runs the callback for about `secs` seconds; the loudest sample out.
fn run(c: &mut Core, secs: f64) -> f32 {
    let mut out = vec![0.0f32; CHUNK * 2];
    let calls = ((secs * RATE as f64) / CHUNK as f64).ceil() as usize;
    let mut peak = 0.0f32;
    for _ in 0..calls {
        c.process(&mut out);
        peak = out.iter().fold(peak, |m, v| m.max(v.abs()));
    }
    peak
}

fn play(tx: &mut rtrb::Producer<Cmd>, from: f64) {
    let _ = tx.push(Cmd::Play {
        from,
        plan: Plan::new(30.0, Region::None),
    });
}

#[test]
fn a_stopped_engine_sends_no_notes_and_plays_nothing_through_rebuilds() {
    let _g = setup();
    let (s, audio) = session();
    let (mut c, mut tx) = core();
    let _ = tx.push(Cmd::Program(program(&s)));
    // Playing from inside C4: it sounds.
    play(&mut tx, 0.5);
    assert!(run(&mut c, 0.5) > 0.1, "the instrument plays");
    assert!(take_events(Use::Playback)
        .iter()
        .any(|e| matches!(e, NoteEvent::On { pitch: 60, .. })));
    // Stopped mid-note, then left alone a while: the mix is rebuilt now
    // and then (an autosave's catch-up, a plug-in reporting its settings,
    // a pre-render finishing), the playhead is put back inside the note,
    // and an input is monitored for part of it.
    let _ = tx.push(Cmd::Stop);
    run(&mut c, 0.1);
    take_events(Use::Playback);
    let mut peak = 0.0f32;
    for k in 0..12 {
        let _ = tx.push(Cmd::Program(program(&s)));
        if k % 3 == 1 {
            let _ = tx.push(Cmd::Retarget {
                to: Some(1.0 + k as f64 * 0.25),
                plan: Plan::new(30.0, Region::None),
            });
        }
        if k == 4 {
            let (mut ring, rx) = monitor::ring(RATE, 1);
            for _ in 0..RATE {
                let _ = ring.push(0.0);
            }
            std::mem::forget(ring);
            let feed = Feed::new(
                vec![(rx, 1)],
                vec![FeedLane {
                    track: audio,
                    dev: 0,
                    pick: [0, 0],
                }],
            );
            let _ = tx.push(Cmd::Monitor(Some(Box::new(feed))));
        }
        if k == 9 {
            let _ = tx.push(Cmd::Monitor(None));
        }
        peak = peak.max(run(&mut c, 0.5));
    }
    let late = take_events(Use::Playback);
    assert!(late.is_empty(), "notes reached the instrument while stopped: {late:?}");
    assert_eq!(peak, 0.0, "sound came out while stopped");
    // Playing again from after C4 (before E4): the C4 the instrument kept
    // through its reset is let go of, so nothing sounds until E4.
    play(&mut tx, 9.0);
    let quiet = run(&mut c, 0.5);
    assert!(
        !held(Use::Playback).contains(&(60, 0)),
        "C4 still held: {:?}",
        held(Use::Playback)
    );
    assert_eq!(quiet, 0.0, "a note left from before sounds");
    assert!(run(&mut c, 1.2) > 0.1, "E4 plays");
}

#[test]
fn the_keys_let_go_of_their_notes_even_when_released_and_stopped_together() {
    let _g = setup();
    let (s, _) = session();
    let (mut c, mut tx) = core();
    let _ = tx.push(Cmd::Program(program(&s)));
    let chain = af2_dsp::live::build_chain(&[], RATE, crate::BLOCK);
    let keys = KeysPlayer::new(Box::new(Spy(Use::Keys)), chain, [1.0, 1.0]);
    let _ = tx.push(Cmd::Keys(Some(Box::new(keys))));
    // Nothing played: nothing heard, nothing sent.
    assert_eq!(run(&mut c, 0.5), 0.0);
    assert!(take_events(Use::Keys).is_empty());
    let on = |pitch| NoteEvent::On {
        pitch,
        velocity: 0.8,
        channel: 0,
        tuning: 0.0,
    };
    let _ = tx.push(Cmd::KeysEvent(on(62)));
    assert!(run(&mut c, 0.1) > 0.1, "a key played is heard");
    // The Piano Roll's key let go and every note stopped in one frame
    // (as Play or Stop does right after a click): the release must not be
    // lost, though the instrument ignores the reset.
    let _ = tx.push(Cmd::KeysEvent(NoteEvent::Off {
        pitch: 62,
        channel: 0,
    }));
    let _ = tx.push(Cmd::KeysAllOff);
    run(&mut c, 0.1);
    assert!(held(Use::Keys).is_empty(), "{:?}", held(Use::Keys));
    // A key held with the pedal down, then everything stopped.
    let _ = tx.push(Cmd::KeysEvent(NoteEvent::Control {
        controller: af2_core::midi::SUSTAIN,
        value: 1.0,
        channel: 0,
    }));
    let _ = tx.push(Cmd::KeysEvent(on(65)));
    run(&mut c, 0.1);
    let _ = tx.push(Cmd::KeysAllOff);
    run(&mut c, 0.1);
    take_events(Use::Keys);
    assert!(held(Use::Keys).is_empty());
    // Left alone: silence.
    assert_eq!(run(&mut c, 1.0), 0.0);
    assert!(take_events(Use::Keys).is_empty());
}
