// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Tests of the stopped engine's quiet path: while nothing can sound the
//! device callback writes silence without mixing, and it goes back to the
//! full render within the same callback that anything could sound in.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::Arc;
use std::time::Instant;

use af2_core::{AudioBuffer, Session, TrackId, TrackKind};
use af2_dsp::instrument::{Instrument, NoteEvent, Timed};

use crate::health::{CallbackStats, Hush};
use crate::monitor::{self, Feed, FeedLane};
use crate::plugin_inst::KeysPlayer;
use crate::stream::Core;
use crate::transport::{Plan, Region};
use crate::{mix_program, routing::Routes, Cmd, Garbage, LiveNote, Program, Shared};

const RATE: u32 = 48_000;

fn core() -> (Core, rtrb::Producer<Cmd>) {
    let (tx, rx) = rtrb::RingBuffer::<Cmd>::new(256);
    let (trash_tx, trash_rx) = rtrb::RingBuffer::<Garbage>::new(4096);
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

fn session() -> Session {
    let mut s = Session::new("quiet", RATE, 0);
    for _ in 0..8 {
        s.add_track_of(TrackKind::Audio);
    }
    s.add_track_of(TrackKind::Midi);
    s
}

/// Microseconds per 480-frame callback (10 ms at 48 kHz), stopped.
fn bench(c: &mut Core, calls: usize) -> f64 {
    let (hush, fault, stats) = (
        Hush::default(),
        AtomicBool::new(false),
        CallbackStats::default(),
    );
    let mut out = vec![0.0f32; 480 * 2];
    for _ in 0..200 {
        c.callback(&mut out, &hush, &fault, &stats);
    }
    let t = Instant::now();
    for _ in 0..calls {
        c.callback(&mut out, &hush, &fault, &stats);
    }
    t.elapsed().as_secs_f64() * 1e6 / calls as f64
}

/// `cargo test -p af2-engine --release -- --ignored --nocapture quiet_bench`
#[test]
#[ignore = "a measurement, not a check"]
fn quiet_bench() {
    let n = 20_000;
    let (mut c, _tx) = core();
    println!(
        "stopped, nothing loaded: {:.3} us/callback",
        bench(&mut c, n)
    );
    let (mut c, mut tx) = core();
    let a = crate::soundfont::Audition::synth(af2_core::midi::Instrument::default(), RATE);
    let _ = tx.push(Cmd::Audition(Box::new(a)));
    println!(
        "stopped, synth audition: {:.3} us/callback",
        bench(&mut c, n)
    );
    let _ = tx.push(Cmd::Program(Box::new(mix_program(
        &session(),
        &|_| None,
        RATE,
    ))));
    println!(
        "stopped, 9-track mix + synth audition: {:.3} us/callback",
        bench(&mut c, n)
    );
}

/// Frames per callback: 10 ms at 48 kHz.
const FRAMES: usize = 480;

/// A steady tone while any note is on.
struct Tone(usize);

impl Instrument for Tone {
    fn render(&mut self, events: &[Timed], l: &mut [f32], r: &mut [f32]) {
        for e in events {
            match e.event {
                NoteEvent::On { .. } => self.0 += 1,
                NoteEvent::Off { .. } => self.0 = self.0.saturating_sub(1),
                NoteEvent::Control { .. } => {}
            }
        }
        let v = if self.0 > 0 { 0.25 } else { 0.0 };
        l.fill(v);
        r.fill(v);
    }
}

fn tone(secs: f64, hz: f64) -> AudioBuffer {
    let n = (RATE as f64 * secs) as usize;
    let s: Vec<f32> = (0..n)
        .map(|i| (std::f64::consts::TAU * hz * i as f64 / RATE as f64).sin() as f32 * 0.5)
        .collect();
    AudioBuffer {
        rate: RATE,
        channels: vec![af2_core::Chan::from(s.clone()), af2_core::Chan::from(s)],
    }
}

/// One audio track, to monitor.
fn mon_session() -> (Session, TrackId) {
    let mut s = Session::new("quiet", RATE, 0);
    let id = s.add_track_of(TrackKind::Audio);
    (s, id)
}

/// An input feeding `level` to `track`.
fn monitor_feed(track: TrackId, level: f32) -> Box<Feed> {
    let (mut ring, rx) = monitor::ring(RATE, 1);
    while ring.push(level).is_ok() {}
    std::mem::forget(ring);
    Box::new(Feed::new(
        vec![(rx, 1)],
        vec![FeedLane {
            track,
            dev: 0,
            pick: [0, 0],
        }],
    ))
}

fn keys_player() -> Box<KeysPlayer> {
    let chain = af2_dsp::live::build_chain(&[], RATE, crate::BLOCK);
    Box::new(KeysPlayer::new(Box::new(Tone(0)), chain, [1.0, 1.0]))
}

fn send(tx: &mut rtrb::Producer<Cmd>, c: Cmd) {
    assert!(tx.push(c).is_ok());
}

/// What happens at callback `i` of the script, the same for every core.
fn script(i: usize, tx: &mut rtrb::Producer<Cmd>, notes: &mut rtrb::Producer<LiveNote>) {
    let (s, track) = mon_session();
    match i {
        0 => {
            let a = crate::soundfont::Audition::synth(af2_core::midi::Instrument::default(), RATE);
            send(tx, Cmd::Audition(Box::new(a)));
            send(tx, Cmd::Program(Box::new(mix_program(&s, &|_| None, RATE))));
        }
        50 => send(
            tx,
            Cmd::NoteOn {
                pitch: 60,
                velocity: 100,
                pan: 0.0,
            },
        ),
        60 => send(tx, Cmd::NoteOff(60)),
        150 => {
            let _ = notes.push(LiveNote::On {
                pitch: 64,
                velocity: 100,
                pan: 0.0,
            });
        }
        160 => {
            let _ = notes.push(LiveNote::Off(64));
        }
        250 => send(
            tx,
            Cmd::Chime(Box::new(crate::chime::Chime::new(
                &tone(0.2, 700.0),
                RATE,
                0.5,
            ))),
        ),
        350 => send(tx, Cmd::Monitor(Some(monitor_feed(track, 0.25)))),
        380 => send(tx, Cmd::Monitor(None)),
        450 => {
            send(
                tx,
                Cmd::Program(Box::new(Program::Buffer {
                    buf: Arc::new(tone(2.0, 440.0)),
                    channel_mask: 0b11,
                    head: None,
                })),
            );
            send(
                tx,
                Cmd::Play {
                    from: 0.0,
                    plan: Plan::new(2.0, Region::None),
                },
            );
        }
        500 => send(tx, Cmd::Stop),
        600 => {
            send(tx, Cmd::Keys(Some(keys_player())));
            send(
                tx,
                Cmd::KeysEvent(NoteEvent::On {
                    pitch: 62,
                    velocity: 0.8,
                    channel: 0,
                    tuning: 0.0,
                }),
            );
        }
        620 => send(
            tx,
            Cmd::KeysEvent(NoteEvent::Off {
                pitch: 62,
                channel: 0,
            }),
        ),
        650 => send(tx, Cmd::Keys(None)),
        _ => {}
    }
}

/// Where the script makes sound start: heard in that very callback.
const WAKES: [usize; 6] = [50, 150, 250, 350, 450, 600];
/// Well after each stretch's last sound: resting by then.
const RESTS: [usize; 7] = [45, 145, 245, 345, 445, 595, 790];

struct Run {
    out: Vec<Vec<f32>>,
    resting: Vec<bool>,
}

fn run_script(never_rest: bool) -> Run {
    let (mut c, mut tx) = core();
    c.never_rest = never_rest;
    let (mut notes, rx) = rtrb::RingBuffer::<LiveNote>::new(64);
    c.set_notes(rx);
    let (hush, fault, stats) = (
        Hush::default(),
        AtomicBool::new(false),
        CallbackStats::default(),
    );
    let mut run = Run {
        out: Vec::new(),
        resting: Vec::new(),
    };
    for i in 0..800 {
        script(i, &mut tx, &mut notes);
        let mut out = vec![1.0f32; FRAMES * 2];
        c.callback(&mut out, &hush, &fault, &stats);
        run.out.push(out);
        run.resting.push(c.resting);
    }
    run
}

#[test]
fn the_quiet_path_rests_only_when_nothing_can_sound_and_sounds_the_same() {
    let quiet = run_script(false);
    let full = run_script(true);
    assert!(full.resting.iter().all(|r| !r));
    for &i in &RESTS {
        assert!(quiet.resting[i], "not resting at callback {i}");
    }
    for &i in &WAKES {
        assert!(!quiet.resting[i], "still resting at callback {i}");
        assert!(
            quiet.out[i].iter().any(|v| v.abs() > 1e-4),
            "nothing heard in the first callback at {i}"
        );
    }
    for (i, o) in quiet.out.iter().enumerate() {
        if o.iter().any(|v| *v != 0.0) {
            assert!(!quiet.resting[i], "rested while sounding at {i}");
        }
    }
    // Bit for bit what the full render plays, all the way through.
    for (i, (a, b)) in quiet.out.iter().zip(&full.out).enumerate() {
        let same = a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
        assert!(same, "callback {i} differs from the full render");
    }
    let rested = quiet.resting.iter().filter(|r| **r).count();
    assert!(rested > 400, "{rested}");
}

#[test]
fn a_held_or_releasing_note_keeps_it_rendering_and_the_meters_settle() {
    let (mut c, mut tx) = core();
    let sh = c.shared_for_tests();
    let a = crate::soundfont::Audition::synth(af2_core::midi::Instrument::default(), RATE);
    send(&mut tx, Cmd::Audition(Box::new(a)));
    let mut out = vec![0.0f32; FRAMES * 2];
    for _ in 0..30 {
        c.process(&mut out);
    }
    assert!(c.resting);
    // Resting, the RMS meters still see silent frames go by.
    sh.mean_square.take();
    c.process(&mut out);
    assert_eq!(sh.mean_square.take(), Some((0.0, 0.0)));
    // A key held a long time: never resting.
    send(
        &mut tx,
        Cmd::NoteOn {
            pitch: 60,
            velocity: 100,
            pan: 0.0,
        },
    );
    for _ in 0..200 {
        c.process(&mut out);
        assert!(!c.resting);
    }
    // Let go: rendered through the release, then a quarter second of
    // silence, then resting.
    send(&mut tx, Cmd::NoteOff(60));
    let mut calls = 0;
    loop {
        c.process(&mut out);
        if c.resting {
            break;
        }
        calls += 1;
        assert!(calls < 1000, "never rests after the release");
    }
    let rest_frames = (crate::stream::REST_AFTER_SECS * RATE as f64) as usize;
    assert!(calls * FRAMES >= rest_frames, "{calls}");
}

#[test]
fn monitoring_recording_or_a_keys_instrument_never_rest() {
    let (s, track) = mon_session();
    let mut out = vec![0.0f32; FRAMES * 2];
    // Monitoring a silent input.
    let (mut c, mut tx) = core();
    send(
        &mut tx,
        Cmd::Program(Box::new(mix_program(&s, &|_| None, RATE))),
    );
    send(&mut tx, Cmd::Monitor(Some(monitor_feed(track, 0.0))));
    for _ in 0..100 {
        c.process(&mut out);
        assert!(!c.resting);
    }
    // Recording, stopped.
    let (mut c, mut tx) = core();
    send(&mut tx, Cmd::Recording(true));
    for _ in 0..100 {
        c.process(&mut out);
        assert!(!c.resting);
    }
    // A plug-in instrument on the keys, silent.
    let (mut c, mut tx) = core();
    send(&mut tx, Cmd::Keys(Some(keys_player())));
    for _ in 0..100 {
        c.process(&mut out);
        assert!(!c.resting);
    }
    send(&mut tx, Cmd::Keys(None));
    for _ in 0..30 {
        c.process(&mut out);
    }
    assert!(c.resting);
}

/// On real hardware, silent: how long the default output takes to call
/// back again after a pause, to weigh pausing the stream when idle.
/// `cargo test -p af2-engine --release -- --ignored --nocapture device_pause`
#[test]
#[ignore = "needs an audio device"]
fn device_pause_resume_latency() {
    use cpal::traits::StreamTrait;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    crate::health::SILENT_OUTPUT.store(true, Ordering::Relaxed);
    let e = crate::Engine::open(&crate::DeviceChoice::default()).expect("open");
    std::thread::sleep(Duration::from_millis(500));
    let calls = |e: &crate::Engine| e.stats.calls.load(Ordering::Relaxed);
    let t0 = calls(&e);
    std::thread::sleep(Duration::from_secs(2));
    println!(
        "{}: buffer {:?}, {:.1} callbacks/s",
        crate::driver_name(),
        e.stats.buffer(),
        (calls(&e) - t0) as f64 / 2.0
    );
    let s = e.stream.as_ref().expect("stream");
    let mut worst = 0.0f64;
    for _ in 0..10 {
        let t = Instant::now();
        s.pause().expect("pause");
        let paused = t.elapsed();
        std::thread::sleep(Duration::from_millis(300));
        let before = calls(&e);
        let t = Instant::now();
        s.play().expect("play");
        while calls(&e) == before && t.elapsed() < Duration::from_secs(2) {
            std::hint::spin_loop();
        }
        let ms = t.elapsed().as_secs_f64() * 1e3;
        worst = worst.max(ms);
        println!(
            "pause {:.2} ms, first callback after play {ms:.2} ms",
            paused.as_secs_f64() * 1e3
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("worst {worst:.2} ms");
}

#[test]
fn an_empty_session_plays_its_metronome_for_as_long_as_it_is_left() {
    let mut s = session();
    s.tempo.metronome = true;
    let (mut c, mut tx) = core();
    let _ = tx.push(Cmd::Program(Box::new(mix_program(&s, &|_| None, RATE))));
    let _ = tx.push(Cmd::Play { from: 0.0, plan: Plan::default() });
    let (hush, fault, stats) = (Hush::default(), AtomicBool::new(false), CallbackStats::default());
    let mut out = vec![0.0f32; 480 * 2];
    // Two minutes; every ten seconds of them has clicks.
    for part in 0..12 {
        let mut top = 0.0f32;
        for _ in 0..1000 {
            c.callback(&mut out, &hush, &fault, &stats);
            top = out.iter().fold(top, |t, v| t.max(v.abs()));
        }
        assert!(top > 0.01, "silent in part {part}");
    }
}
