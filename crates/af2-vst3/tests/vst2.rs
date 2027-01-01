// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! VST 2 plug-ins against real installed ones (ignored by default; they
//! are not on every computer):
//!
//! `cargo test -p af2-vst3 --test vst2 -- --ignored --nocapture`
//!
//! `AF2_VST2_SYNTH` names an instrument DLL (default: Addictive Drums 2)
//! and `AF2_VST2_PITCH` the key its timing tests play (default 36),
//! `AF2_VST2_FX` an effect DLL (default: iZotope Vinyl), `AF2_TEST_HOST`
//! another host program (an app build). The window test opens Addictive
//! Drums 2, Addictive Keys and Augmented STRINGS where installed. Run with
//! `APPDATA` pointing at a scratch folder.
#![cfg(windows)]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use af2_vst3::client::{Conn, Plug};
use af2_vst3::protocol::{NoteEvent, Request, Timed};
use af2_vst3::registry::scan_bundle;

const AD2: &str = r"C:\Program Files (x86)\Steinberg\VstPlugins\XLN Audio\Addictive Drums 2\Addictive Drums 2 x64.dll";
const FX: &str = r"C:\Program Files\Steinberg\VSTPlugins\iZotope Vinyl.dll";

/// The host program: this crate's, or `AF2_TEST_HOST` (the app itself,
/// which hosts with `--plugin-host`, to try a build as users run it).
fn host() -> PathBuf {
    std::env::var_os("AF2_TEST_HOST")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_af2-plughost")), PathBuf::from)
}

fn dll(var: &str, default: &str) -> Option<PathBuf> {
    let p = std::env::var_os(var).map_or_else(|| PathBuf::from(default), PathBuf::from);
    if p.is_file() {
        Some(p)
    } else {
        eprintln!("skipped: {} is not here", p.display());
        None
    }
}

fn peak(v: &[f32]) -> f32 {
    v.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

#[test]
#[ignore]
fn a_vst2_drum_instrument_plays_a_kick_and_keeps_its_settings() {
    let Some(path) = dll("AF2_VST2_SYNTH", AD2) else {
        return;
    };
    af2_vst3::vst2::probe_dll(&path).expect("a 64-bit VST 2 DLL");
    let t = Instant::now();
    let r = scan_bundle(
        &host(),
        &path,
        Duration::from_secs(120),
        &AtomicBool::new(false),
    );
    eprintln!("scan took {:?}: {:?}", t.elapsed(), r.error);
    assert!(r.error.is_none(), "{:?}", r.error);
    let c = r.classes.first().expect("one plug-in").clone();
    eprintln!(
        "{} by {} ({}), {}, {} controls, editor {}, cid {}",
        c.name,
        c.vendor,
        c.version,
        c.sub_categories,
        c.params.len(),
        c.has_editor,
        c.cid
    );
    assert!(c.note.is_none(), "{:?}", c.note);
    assert_eq!(c.format, "VST2");
    assert!(c.instrument, "an instrument");
    assert!(af2_vst3::vst2::is_vst2_cid(&c.cid));

    let conn = Conn::spawn(&host()).unwrap();
    let t = Instant::now();
    let p = Plug::load(&conn, &path, &c.cid, 48_000, None, vec![]).unwrap();
    eprintln!("load took {:?}", t.elapsed());
    assert!(p.info.instrument && p.info.events);
    let block = 512;
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    // Samplers often load their sounds in the background after starting:
    // a kick every half second until one is heard (up to 30 s).
    let start = Instant::now();
    let mut heard = None;
    let mut n = 0usize;
    while start.elapsed() < Duration::from_secs(30) {
        let mut events = Vec::new();
        if n.is_multiple_of(47) {
            events.push(Timed {
                offset: 0,
                event: NoteEvent::On {
                    pitch: 36,
                    velocity: 1.0,
                    channel: 9,
                    tuning: 0.0,
                },
            });
        } else if n % 47 == 10 {
            events.push(Timed {
                offset: 0,
                event: NoteEvent::Off {
                    pitch: 36,
                    channel: 9,
                },
            });
        }
        let ok = p
            .process_events(
                block,
                None,
                None,
                &[],
                &events,
                &mut out,
                &mut bytes,
                Duration::from_secs(10),
                None,
            )
            .expect("an answer");
        assert!(ok, "it ran");
        assert!(out.iter().all(|v| v.is_finite()));
        let pk = peak(&out);
        if pk > 1e-3 {
            heard = Some((start.elapsed(), pk));
            break;
        }
        n += 1;
        if n % 47 == 46 {
            // Real time-ish pacing so background loading can finish.
            std::thread::sleep(Duration::from_millis(400));
        }
    }
    let (when, pk) = heard.expect("the kick is heard");
    eprintln!("kick heard after {when:?}, peak {pk:.3}");

    // Settings out, and into a second copy.
    let state = p.state().expect("settings");
    eprintln!("settings: {} bytes (base64)", state.len());
    assert!(!state.is_empty());
    let p2 = Plug::load(&conn, &path, &c.cid, 48_000, Some(state.clone()), vec![]).unwrap();
    p2.set_state(&state).expect("takes its settings back");
    if c.has_editor && std::env::var_os("AF2_REAL_EDITORS").is_some() {
        let m = p.request(&Request::OpenEditor {
            title: "VST2 test".into(),
            owner: 0,
            bypassed: false,
            keys: 0,
        });
        eprintln!("editor: {m:?}");
        std::thread::sleep(Duration::from_secs(3));
        let _ = p.request(&Request::CloseEditor);
    }
    drop(p2);
    drop(p);

    // As the app plays it: from the registry, as a track's instrument.
    use af2_dsp::instrument::{Instrument, Use};
    af2_vst3::manager().set_host_exe(host());
    af2_vst3::manager().registry().take_scan(&path, r.clone());
    let found = af2_vst3::manager().find(&c.cid).expect("in the registry");
    assert_eq!(found.label(), format!("{} (VST2)", c.name));
    assert!(af2_vst3::manager()
        .registry()
        .instruments()
        .iter()
        .any(|f| f.info.cid == c.cid));
    let slot = af2_core::EffectSlot {
        position: None,
        effect: format!("vst3:{}", c.cid),
        values: Vec::new(),
        bypass: false,
        sidechain: None,
        data: Some(
            af2_core::plugin::PluginData {
                inst: af2_core::plugin::new_inst(),
                name: c.name.clone(),
                ..Default::default()
            }
            .to_json(),
        ),
        ext_id: None,
    };
    let mut inst = af2_vst3::live::VstInstrument::new(&slot, 48_000, Use::Playback).unwrap();
    inst.set_offline(true);
    assert!(inst.takes(64), "MIDI controllers go to it");
    // Paced near real time: the sampler loads its sounds in the background.
    let mut best = 0.0f32;
    for k in 0..600 {
        std::thread::sleep(Duration::from_millis(20));
        let ev = if k % 25 == 0 {
            vec![Timed {
                offset: 10,
                event: NoteEvent::On {
                    pitch: 38,
                    velocity: 0.9,
                    channel: 9,
                    tuning: 0.0,
                },
            }]
        } else {
            Vec::new()
        };
        let (mut l, mut rr) = (vec![0.0f32; 1024], vec![0.0f32; 1024]);
        inst.render(&ev, &mut l, &mut rr);
        best = best.max(peak(&l)).max(peak(&rr));
        if best > 1e-3 {
            break;
        }
    }
    eprintln!("snare through the instrument path: peak {best:.3}");
    assert!(best > 1e-3, "the snare is heard as a track instrument");
}

#[test]
#[ignore]
fn a_vst2_effect_processes_noise() {
    let Some(path) = dll("AF2_VST2_FX", FX) else {
        return;
    };
    let r = scan_bundle(
        &host(),
        &path,
        Duration::from_secs(60),
        &AtomicBool::new(false),
    );
    assert!(r.error.is_none(), "{:?}", r.error);
    let c = r.classes.first().expect("one plug-in").clone();
    eprintln!(
        "{} ({}), {} controls",
        c.name,
        c.sub_categories,
        c.params.len()
    );
    assert!(!c.instrument);
    let conn = Conn::spawn(&host()).unwrap();
    let p = Plug::load(&conn, &path, &c.cid, 48_000, None, vec![]).unwrap();
    let mut seed = 7u32;
    let noise: Vec<f32> = (0..4096 * 2)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.5
        })
        .collect();
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    let mut energy = 0.0f64;
    for _ in 0..8 {
        let ok = p
            .process(
                &noise,
                None,
                &[],
                &mut out,
                &mut bytes,
                Duration::from_secs(10),
            )
            .unwrap();
        assert!(ok);
        energy += out.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
    }
    assert!(energy > 0.0, "sound comes out");
    // A control change while playing is taken.
    if let Some(first) = c.params.first() {
        p.process(
            &noise,
            None,
            &[(first.id, 0.9)],
            &mut out,
            &mut bytes,
            Duration::from_secs(10),
        )
        .unwrap();
    }
    let s = p.state().unwrap();
    p.set_state(&s).unwrap();
}

#[test]
#[ignore]
fn lists_the_vst2_plugins_a_scan_would_read() {
    for f in af2_vst3::registry::vst2_folders() {
        eprintln!("{}", f.display());
        for b in af2_vst3::registry::find_bundles(&f) {
            eprintln!("    {}", b.display());
        }
    }
}

/// The note the timing tests play (`AF2_VST2_PITCH`, default 36: a kick).
fn test_pitch() -> u8 {
    std::env::var("AF2_VST2_PITCH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(36)
}

/// Kicks at about playback's pace until one is heard: how long it took.
fn time_to_kick(p: &Plug, limit: Duration) -> Option<Duration> {
    let pitch = test_pitch();
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    let start = Instant::now();
    let mut n = 0usize;
    while start.elapsed() < limit {
        let events = match n % 20 {
            0 => vec![Timed {
                offset: 0,
                event: NoteEvent::On {
                    pitch,
                    velocity: 1.0,
                    channel: 0,
                    tuning: 0.0,
                },
            }],
            5 => vec![Timed {
                offset: 0,
                event: NoteEvent::Off {
                    pitch,
                    channel: 9,
                },
            }],
            _ => Vec::new(),
        };
        p.process_events(512, None, None, &[], &events, &mut out, &mut bytes, Duration::from_secs(10), None)
            .ok()?;
        if peak(&out) > 1e-3 {
            return Some(start.elapsed());
        }
        n += 1;
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

/// An instrument plays with no window: after loading, after a reset,
/// loaded with its settings (as a saved session is), and given its
/// settings while running (as the keys' copy is). Augmented STRINGS went
/// silent with its settings until its window was opened. Set
/// `AF2_VST2_SYNTH` and `AF2_VST2_PITCH` (e.g. 60) for other instruments.
#[test]
#[ignore]
fn a_vst2_instrument_plays_with_its_settings_and_no_window() {
    let Some(path) = dll("AF2_VST2_SYNTH", AD2) else {
        return;
    };
    let r = scan_bundle(&host(), &path, Duration::from_secs(120), &AtomicBool::new(false));
    let c = r.classes.first().expect("one plug-in").clone();
    let conn = Conn::spawn(&host()).unwrap();
    let p = Plug::load(&conn, &path, &c.cid, 48_000, None, vec![]).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let limit = Duration::from_secs(15);
    let a = time_to_kick(&p, limit);
    eprintln!("loaded, idle 3 s, then notes: heard after {a:?}");
    p.tell(&Request::Reset);
    let b = time_to_kick(&p, limit);
    eprintln!("after a reset: {b:?}");
    let state = p.state().unwrap();
    let conn2 = Conn::spawn(&host()).unwrap();
    let p2 = Plug::load(&conn2, &path, &c.cid, 48_000, Some(state.clone()), vec![]).unwrap();
    let c2 = time_to_kick(&p2, limit);
    eprintln!("loaded with its settings: {c2:?}");
    p.set_state(&state).unwrap();
    let d = time_to_kick(&p, limit);
    eprintln!("given its settings while running: {d:?}");
    // The keys' copy takes playback's settings as soon as both run, while
    // both may still be loading their sounds.
    let p3 = Plug::load(&conn, &path, &c.cid, 48_000, None, vec![]).unwrap();
    let p4 = Plug::load(&conn, &path, &c.cid, 48_000, None, vec![]).unwrap();
    p4.set_state(&p3.state().unwrap()).unwrap();
    let e = time_to_kick(&p4, limit);
    eprintln!("given another copy's settings at once: {e:?}");
    assert!(a.is_some() && b.is_some() && c2.is_some() && d.is_some() && e.is_some());
}

/// AD2 (or `AF2_VST2_SYNTH`) as a MIDI track's instrument in a session
/// whose clip plays `pitches` on the beats (120 BPM) from beat 1.
fn ad2_session(pitches: &[u8]) -> Option<af2_core::Session> {
    use af2_core::midi::{MidiClip, MidiNote};
    use af2_core::{Session, TrackKind};
    let path = dll("AF2_VST2_SYNTH", AD2)?;
    let r = scan_bundle(&host(), &path, Duration::from_secs(120), &AtomicBool::new(false));
    assert!(r.error.is_none(), "{:?}", r.error);
    let c = r.classes.first().expect("one plug-in").clone();
    af2_vst3::manager().set_host_exe(host());
    af2_vst3::manager().registry().take_scan(&path, r.clone());
    af2_dsp::live::register_factory(af2_vst3::build_live);
    af2_dsp::instrument::register_instrument_factory(af2_vst3::build_instrument);
    let mut s = Session::new("ad2", 48_000, 0);
    let t = s.add_track_of(TrackKind::Midi);
    let id = s.alloc_id();
    let mut clip = MidiClip::new(id, "c", 0.0, 16.0);
    for (k, &pitch) in pitches.iter().enumerate() {
        clip.notes.push(MidiNote {
            pitch,
            start: 1.0 + k as f64,
            length: 0.5,
            velocity: 110,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        });
    }
    let tr = s.track_mut(t).unwrap();
    tr.midi.push(clip);
    tr.instrument_plugin = Some(af2_core::EffectSlot {
        position: None,
        effect: format!("vst3:{}", c.cid),
        values: Vec::new(),
        bypass: false,
        sidechain: None,
        data: Some(
            af2_core::plugin::PluginData {
                inst: af2_core::plugin::new_inst(),
                name: c.name.clone(),
                ..Default::default()
            }
            .to_json(),
        ),
        ext_id: None,
    });
    Some(s)
}

/// An export (offline render) of a MIDI clip through AD2 has the drums in
/// it: the sampler is given time to load its sounds first.
#[test]
#[ignore]
fn an_export_through_a_vst2_drum_instrument_is_not_silent() {
    let Some(s) = ad2_session(&[36, 38, 36, 38, 42, 42]) else {
        return;
    };
    let t = Instant::now();
    let p = af2_engine::mix_program(&s, &|_| None, 48_000);
    let out = af2_engine::render(p, 48_000, 0.0, 4.0);
    let l = &out.channels[0];
    eprintln!("export took {:?}", t.elapsed());
    // Beat k at 0.5 s * k: a hit on every one.
    for k in 1..=6usize {
        let at = k * 24_000;
        let pk = peak(&l[at..at + 12_000]);
        eprintln!("beat {k}: peak {pk:.3}");
        assert!(pk > 1e-3, "beat {k} is heard");
    }
    assert!(peak(&l[..23_000]) < 1e-3, "nothing before beat 1");
}

/// Playback (live, paced as the sound card would) of a session whose
/// track plays AD2: heard from the first hits after it loaded, with no
/// window ever opened.
#[test]
#[ignore]
fn playback_through_a_vst2_drum_instrument_needs_no_window() {
    let Some(s) = ad2_session(&[test_pitch(); 24]) else {
        return;
    };
    let af2_engine::Program::Mix(mut m) = af2_engine::mix_program(&s, &|_| None, 48_000) else {
        panic!("a mix");
    };
    // As the app: the track's copy starts loading when the session opens;
    // playing begins a few seconds later.
    std::thread::sleep(Duration::from_secs(5));
    let rate = 48_000.0;
    let n = af2_engine::BLOCK;
    let mut out = vec![0.0f32; n * 2];
    let start = Instant::now();
    m.start(0.0);
    let mut t = 0.0f64;
    let mut first = None;
    while t < 12.0 {
        m.render(t, 1.0 / rate, n, &mut out, false);
        if first.is_none() && peak(&out) > 1e-3 {
            first = Some(t);
        }
        t += n as f64 / rate;
        // Paced as playback: a block's worth of time per block.
        let due = Duration::from_secs_f64(t);
        if let Some(w) = due.checked_sub(start.elapsed()) {
            std::thread::sleep(w);
        }
    }
    eprintln!("first heard at {first:?} s of playback");
    let at = first.expect("the drums are heard");
    assert!(at < 2.0, "heard from the first beats, not after {at} s");
}

/// A note placed while playing (the app rebuilds the mix on every edit):
/// no block takes longer than it plays. Plays a held chord paced as the
/// sound card would, swaps in a rebuilt mix with one note more every
/// second, and prints each block's level around the swaps;
/// `AF2_TRY_KEYS=1` also starts the Piano Roll's keys copy midway. Set `AF2_VST2_SYNTH`
/// to a sustained instrument (Augmented STRINGS).
#[test]
#[ignore]
fn a_note_placed_while_playing_does_not_dip() {
    let Some(mut s) = ad2_session(&[]) else {
        return;
    };
    let tid = s.tracks[0].id;
    let chord = |s: &mut af2_core::Session, extra: usize| {
        let c = &mut s.track_mut(tid).unwrap().midi[0];
        c.notes.clear();
        for p in [48u8, 55, 60, 64] {
            c.notes.push(af2_core::midi::MidiNote {
                pitch: p, start: 0.5, length: 15.0, velocity: 100, channel: 0, pan: 0.0, cents: 0.0,
            });
        }
        for k in 0..extra {
            c.notes.push(af2_core::midi::MidiNote {
                pitch: 72, start: 14.0 + k as f64 * 0.1, length: 0.05, velocity: 90, channel: 0, pan: 0.0, cents: 0.0,
            });
        }
    };
    chord(&mut s, 0);
    let build = |s: &af2_core::Session| match af2_engine::mix_program(s, &|_| None, 48_000) {
        af2_engine::Program::Mix(m) => m,
        _ => panic!("a mix"),
    };
    let mut m = build(&s);
    std::thread::sleep(Duration::from_secs(8));
    let rate = 48_000.0;
    let n = af2_engine::BLOCK;
    let mut out = vec![0.0f32; n * 2];
    let start = Instant::now();
    m.start(0.0);
    let mut t = 0.0f64;
    let mut levels: Vec<(f64, f32, bool)> = Vec::new();
    let mut next_swap = 3.0;
    let mut extra = 0;
    let mut swapped = false;
    let mut keys: Option<Box<dyn af2_dsp::instrument::Instrument>> = None;
    let mut late = 0;
    let mut gaps = 0u64;
    let mut seen_late = af2_vst3::live::LATE_BLOCKS.load(std::sync::atomic::Ordering::Relaxed);
    while t < 9.0 {
        if t >= next_swap {
            extra += 1;
            chord(&mut s, extra);
            let mut new = build(&s);
            let kept = new.adopt(&mut m);
            if !kept {
                new.inherit_notes(&mut m);
                new.prime(t);
            }
            if !kept { eprintln!("swap at {t:.3}: not adopted"); }
            m = new;
            next_swap += std::env::var("AF2_SWAP_EVERY").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0);
            swapped = true;
        }
        let b0 = Instant::now();
        m.render(t, 1.0 / rate, n, &mut out, false);
        let took = b0.elapsed().as_secs_f64();
        if took > n as f64 / rate * 0.8 {
            eprintln!("late block at {t:.3}: {:.1} ms (a block is {:.1} ms)", took * 1e3, n as f64 / rate * 1e3);
            if t > 1.0 {
                late += 1;
            }
        }
        if t >= 4.5 && keys.is_none() && std::env::var_os("AF2_TRY_KEYS").is_some() {
            // The Piano Roll's keys copy starting, as placing a note does.
            let slot = s.tracks[0].instrument_plugin.clone().unwrap();
            let k = af2_dsp::instrument::build_instrument(&slot, 48_000, af2_dsp::instrument::Use::Keys);
            eprintln!("keys copy started at {t:.3}: {}", k.is_some());
            keys = k;
        }
        if let Some(k) = keys.as_mut() {
            let mut kl = vec![0.0f32; n];
            let mut kr = vec![0.0f32; n];
            // A drag up and down: the previous pitch off, the next on,
            // every `AF2_KEYS_EVERY` blocks (default 40).
            let every = std::env::var("AF2_KEYS_EVERY").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(40);
            let ev = if levels.len() % every == 0 {
                let step = (levels.len() / every) % 12;
                let pitch = 66 + if step < 6 { step } else { 12 - step } as u8;
                let prev = 66 + { let s = (levels.len() / every + 11) % 12; if s < 6 { s } else { 12 - s } } as u8;
                vec![
                    af2_dsp::instrument::Timed { offset: 0, event: af2_dsp::instrument::NoteEvent::Off { pitch: prev, channel: 0 } },
                    af2_dsp::instrument::Timed { offset: 0, event: af2_dsp::instrument::NoteEvent::On { pitch, velocity: 0.7, channel: 0, tuning: 0.0 } },
                ]
            } else { Vec::new() };
            let k0 = Instant::now();
            k.render(&ev, &mut kl, &mut kr);
            let kt = k0.elapsed().as_secs_f64();
            if kt > 0.003 { eprintln!("keys block at {t:.3}: {:.1} ms", kt * 1e3); }
        }
        let now_late = af2_vst3::live::LATE_BLOCKS.load(std::sync::atomic::Ordering::Relaxed);
        if now_late != seen_late {
            eprintln!("plug-in late (silence) at {t:.3}: {} block(s)", now_late - seen_late);
            if t > 1.0 {
                gaps += now_late - seen_late;
            }
            seen_late = now_late;
        }
        let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
        levels.push((t, rms, std::mem::take(&mut swapped)));
        t += n as f64 / rate;
        let due = Duration::from_secs_f64(t);
        if let Some(w) = due.checked_sub(start.elapsed()) {
            std::thread::sleep(w);
        }
    }
    // Levels around each rebuild, to read by ear-ish (a swelling patch
    // moves on its own, so they are printed, not judged).
    for i in 0..levels.len() {
        if levels[i].2 {
            let before = levels[i.saturating_sub(4)..i].iter().map(|l| l.1).fold(0.0, f32::max);
            let after = levels[i..(i + 6).min(levels.len())].iter().map(|l| l.1).fold(f32::MAX, f32::min);
            let ratio = if before > 0.0 { after / before } else { 1.0 };
            eprintln!("t {:.3}: before {before:.4} lowest after {after:.4} ({ratio:.2})", levels[i].0);
        }
    }
    assert_eq!(late, 0, "blocks rendered slower than they play");
    // Paced by sleeping, this loop is less steady than a sound card, so
    // the pump runs late now and then even with no edits: printed to
    // compare runs (with and without rebuilds or the keys copy), not judged.
    eprintln!("plug-in late blocks after the first second: {gaps}");
}

/// Windows of the plug-in window titled `title`: (what, awareness, dpi,
/// rect in physical pixels, x/y/w/h), and a screenshot of it as a BMP.
mod geometry {
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::HiDpi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    pub unsafe fn describe(hwnd: HWND, depth: usize, out: &mut Vec<String>) {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut r);
        let mut c: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut c);
        let aw = GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd));
        let mut cls = [0u16; 128];
        let n = GetClassNameW(hwnd, cls.as_mut_ptr(), 128);
        let vis = IsWindowVisible(hwnd) != 0;
        out.push(format!(
            "{}{} aware={aw} dpi={} visible={vis} window=({},{} {}x{}) client={}x{}",
            "  ".repeat(depth),
            String::from_utf16_lossy(&cls[..n as usize]),
            GetDpiForWindow(hwnd),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            c.right,
            c.bottom
        ));
        if depth < 4 {
            let mut ch = GetWindow(hwnd, GW_CHILD);
            while !ch.is_null() {
                describe(ch, depth + 1, out);
                ch = GetWindow(ch, GW_HWNDNEXT);
            }
        }
    }

    /// A DPI-aware window of this process, as the app's main window is.
    pub fn aware_owner() -> isize {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let cls = wide("STATIC");
            let t = wide("owner");
            let h = CreateWindowExW(0, cls.as_ptr(), t.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 300, 200,
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            tx.send(h as isize).unwrap();
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        rx.recv().unwrap()
    }

    /// Whether the plug-in's own window is the view's size.
    pub unsafe fn fits(top: HWND) -> bool {
        let view = GetWindow(top, GW_CHILD);
        let plug = GetWindow(view, GW_CHILD);
        if view.is_null() || plug.is_null() {
            return false;
        }
        let (mut v, mut p): (RECT, RECT) = (std::mem::zeroed(), std::mem::zeroed());
        GetClientRect(view, &mut v);
        GetWindowRect(plug, &mut p);
        // A stretched window's sizes round a pixel either way.
        (v.right - (p.right - p.left)).abs() <= 2 && (v.bottom - (p.bottom - p.top)).abs() <= 2
    }

    /// Grows the plug-in's own window by `dw` x `dh` (as a plug-in does
    /// switching to a bigger view without asking), then says whether ours
    /// followed.
    pub fn grow_plugin(title: &str, dw: i32, dh: i32) -> bool {
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let cls = wide("AudiForm2PluginWindow");
            let t = wide(title);
            let top = FindWindowW(cls.as_ptr(), t.as_ptr());
            let plug = GetWindow(GetWindow(top, GW_CHILD), GW_CHILD);
            if plug.is_null() {
                return false;
            }
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(plug, &mut r);
            SetWindowPos(
                plug,
                std::ptr::null_mut(),
                0,
                0,
                r.right - r.left + dw,
                r.bottom - r.top + dh,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            std::thread::sleep(std::time::Duration::from_millis(800));
            fits(top)
        }
    }

    pub fn inspect(title: &str, bmp: &std::path::Path) -> (Vec<String>, bool) {
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let cls = wide("AudiForm2PluginWindow");
            let t = wide(title);
            let top = FindWindowW(cls.as_ptr(), t.as_ptr());
            if top.is_null() {
                return (vec!["no window".into()], false);
            }
            let mut out = Vec::new();
            describe(top, 0, &mut out);
            let mut c: RECT = std::mem::zeroed();
            GetClientRect(top, &mut c);
            let (w, h) = (c.right, c.bottom);
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let bm = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(dc, bm);
            // What is on screen (a plug-in drawing with the GPU is often
            // blank to PrintWindow).
            let mut o = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
            ClientToScreen(top, &mut o);
            SetForegroundWindow(top);
            std::thread::sleep(std::time::Duration::from_millis(300));
            BitBlt(dc, 0, 0, w, h, screen, o.x, o.y, SRCCOPY);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut px = vec![0u8; (w * h * 4) as usize];
            GetDIBits(dc, bm, 0, h as u32, px.as_mut_ptr().cast(), &mut bi, DIB_RGB_COLORS);
            SelectObject(dc, old);
            DeleteObject(bm);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            let mut f = Vec::new();
            f.extend_from_slice(b"BM");
            f.extend_from_slice(&(54 + px.len() as u32).to_le_bytes());
            f.extend_from_slice(&[0; 4]);
            f.extend_from_slice(&54u32.to_le_bytes());
            f.extend_from_slice(&40u32.to_le_bytes());
            f.extend_from_slice(&w.to_le_bytes());
            f.extend_from_slice(&h.to_le_bytes());
            f.extend_from_slice(&1u16.to_le_bytes());
            f.extend_from_slice(&32u16.to_le_bytes());
            f.extend_from_slice(&[0; 24]);
            f.extend_from_slice(&px);
            let _ = std::fs::write(bmp, f);
            (out, fits(top))
        }
    }
}

/// Opens each VST 2 instrument's window, prints its windows' sizes and
/// DPI awareness, and checks the plug-in's window fills ours (`AF2_SHOTS`
/// names a folder for screenshots; `AF2_AWARE_OWNER` owns them by a DPI
/// aware window, as the app's is; `AF2_PLUGIN_DPI=aware|stretch` picks the
/// mode). Nothing checks what it drew: look at the screenshots.
#[test]
#[ignore]
fn vst2_editor_geometry() {
    let shots = std::env::var_os("AF2_SHOTS").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let owner = if std::env::var_os("AF2_AWARE_OWNER").is_some() { geometry::aware_owner() as u64 } else { 0 };
    for (tag, dll) in [
        ("ad2", AD2),
        ("keys", r"C:\Program Files (x86)\Steinberg\VstPlugins\XLN Audio\Addictive Keys\Addictive Keys x64.dll"),
        ("strings", r"C:\Program Files\VSTPlugins\Augmented STRINGS.dll"),
    ] {
        let path = PathBuf::from(dll);
        let only = std::env::var("AF2_GEOMETRY_ONLY").unwrap_or_default();
        if !path.is_file() || !(only.is_empty() || only == tag) {
            continue;
        }
        let c = scan_bundle(&host(), &path, Duration::from_secs(120), &AtomicBool::new(false)).classes[0].clone();
        let conn = Conn::spawn(&host()).unwrap();
        let p = Plug::load(&conn, &path, &c.cid, 48_000, None, vec![]).unwrap();
        let title = format!("geometry {tag}");
        conn.allow_foreground();
        let m = p.request(&Request::OpenEditor { title: title.clone(), owner, bypassed: false, keys: 0 });
        eprintln!("== {tag}: {m:?}");
        // Time to draw (some paint white while their window loads).
        std::thread::sleep(Duration::from_secs(7));
        let (lines, fits) = geometry::inspect(&title, &shots.join(format!("{tag}.bmp")));
        for l in lines {
            eprintln!("{l}");
        }
        let followed = geometry::grow_plugin(&title, 120, 60);
        eprintln!("ours follows its window grown 120 x 60: {followed}");
        let _ = p.request(&Request::CloseEditor);
        assert!(fits, "{tag}: its window fills the view");
        assert!(followed, "{tag}: ours follows its window's size");
    }
}
