// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! CLAP end to end: the test plug-in file (crates/af2-clap-testplug,
//! "AF2 CLAP Gain" and "AF2 CLAP Synth" in one `.clap`) built, scanned in
//! a scan process, hosted in real host processes, played note by note
//! and in exports, and crashed on purpose.
// Plug-ins are hosted on Windows and Linux, so these run there (the
// window test on Windows only).
#![cfg(any(windows, target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use af2_core::midi::{MidiClip, MidiNote};
use af2_core::plugin::{new_inst, PluginData};
use af2_core::{EffectSlot, Session, TrackKind};
use af2_dsp::instrument::{Instrument, NoteEvent, Timed, Use};
use af2_dsp::live::Live;
use af2_vst3::client::{Conn, Event, Plug};
use af2_vst3::live::{Notice, Status, VstEffect, VstInstrument};
use af2_vst3::protocol::{ClassInfo, ScanResult};
use af2_vst3::registry::scan_bundle;
use af2_vst3::{build_instrument, build_live, manager};

const RATE: u32 = 48_000;

fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn host() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_af2-plughost"))
}

/// Builds the test plug-in (in a target folder of its own) as a `.clap`.
fn bundle() -> PathBuf {
    static B: OnceLock<PathBuf> = OnceLock::new();
    B.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("target"))
            .join("testplug");
        let cargo = option_env!("CARGO").unwrap_or("cargo");
        let st = std::process::Command::new(cargo)
            .args(["build", "--offline", "-q", "-p", "af2-clap-testplug"])
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .status()
            .expect("cargo runs");
        assert!(st.success(), "the test plug-in builds");
        let lib = target.join("debug").join(if cfg!(windows) {
            "af2_clap_testplug.dll"
        } else {
            "libaf2_clap_testplug.so"
        });
        let dir = target.join("bundles");
        std::fs::create_dir_all(&dir).unwrap();
        let b = dir.join("AF2 Test.clap");
        std::fs::copy(&lib, &b).unwrap();
        b
    })
    .clone()
}

fn scan() -> ScanResult {
    scan_bundle(
        &host(),
        &bundle(),
        Duration::from_secs(60),
        &AtomicBool::new(false),
    )
}

fn class(r: &ScanResult, name: &str) -> ClassInfo {
    r.classes
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("{name} in {r:?}"))
        .clone()
}

/// The manager set up with the test file in its registry (once).
fn setup() -> ScanResult {
    static R: OnceLock<ScanResult> = OnceLock::new();
    R.get_or_init(|| {
        let r = scan();
        assert!(r.done && r.error.is_none(), "{r:?}");
        manager().set_host_exe(host());
        manager().registry().take_scan(&bundle(), r.clone());
        af2_dsp::live::register_factory(build_live);
        af2_dsp::instrument::register_instrument_factory(build_instrument);
        r
    })
    .clone()
}

fn slot(cid: &str) -> EffectSlot {
    EffectSlot {
        position: None,
        effect: format!("vst3:{cid}"),
        values: Vec::new(),
        bypass: false,
        sidechain: None,
        data: Some(
            PluginData {
                inst: new_inst(),
                ..Default::default()
            }
            .to_json(),
        ),
        ext_id: None,
    }
}

fn impulse(n: usize, at: usize) -> Vec<f32> {
    let mut v = vec![0.0; n * 2];
    v[at * 2] = 1.0;
    v[at * 2 + 1] = 1.0;
    v
}

fn peak_at(v: &[f32]) -> (usize, f32) {
    let (i, x) = v
        .iter()
        .step_by(2)
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .unwrap();
    (i, *x)
}

fn wait_running(i: &af2_vst3::live::Instance) {
    let t = Instant::now();
    while !i.running() && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(i.running(), "{:?}", i.status());
}

/// Normalized value of a Gain in dB (-24..+12).
fn db(v: f64) -> f64 {
    (v + 24.0) / 36.0
}

#[test]
fn a_scan_reads_every_plug_in_in_the_file_with_its_features() {
    let _g = serial();
    let r = scan();
    assert!(r.done && r.error.is_none(), "{r:?}");
    assert_eq!(r.classes.len(), 2, "both plug-ins of the factory");
    let gain = class(&r, "AF2 CLAP Gain");
    assert_eq!(gain.format, "CLAP");
    assert!(af2_vst3::clap::is_clap_cid(&gain.cid));
    assert_eq!(gain.cid, af2_vst3::clap::cid_for("org.audiform.test.gain"));
    assert_eq!(gain.vendor, "AudiForm Tests");
    assert_eq!(gain.version, "1.2.0");
    assert_eq!(gain.sub_categories, "Fx|Tools");
    assert_eq!(gain.latency, 16);
    assert!(!gain.instrument && !gain.has_editor && !gain.sidechain);
    assert_eq!(gain.params.len(), 5);
    assert_eq!(gain.params[0].title, "Gain");
    assert_eq!(gain.params[0].module, "Main");
    assert_eq!(gain.params[1].module, "Main/Extra");
    assert_eq!(gain.params[1].steps, 1, "a switch");
    assert!((gain.params[0].default - db(0.0)).abs() < 1e-9);
    assert!(gain.params[4].hidden, "the plug-in's own bypass is hidden");
    let synth = class(&r, "AF2 CLAP Synth");
    assert!(synth.instrument);
    assert_eq!(
        synth.has_editor,
        cfg!(windows),
        "a window (win32 only, so none on Linux)"
    );
    assert_eq!(synth.sub_categories, "Instrument|Synth");
    let none = scan_bundle(
        &host(),
        Path::new("C:/nowhere/Nothing.clap"),
        Duration::from_secs(20),
        &AtomicBool::new(false),
    );
    assert!(none.classes.is_empty());
    assert!(none.error.is_some());
}

#[test]
fn processes_with_latency_values_texts_long_blocks_and_settings() {
    let _g = serial();
    let r = scan();
    let gain = class(&r, "AF2 CLAP Gain");
    let conn = Conn::spawn(&host()).unwrap();
    // Controls given at load count at once: -6 dB.
    let p = Plug::load(&conn, &bundle(), &gain.cid, RATE, None, vec![(0, db(-6.0))]).unwrap();
    assert_eq!(p.info.latency, 16);
    assert!(p.info.texts, "it words its values");
    let six = 10f32.powf(-6.0 / 20.0);
    let v0 = p.info.values.iter().find(|v| v.0 == 0).unwrap().1;
    assert!((v0 - db(-6.0)).abs() < 1e-9, "values read back: {v0}");
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    let t = Duration::from_secs(10);
    assert!(p
        .process(&impulse(256, 10), None, &[], &mut out, &mut bytes, t)
        .unwrap());
    let (at, v) = peak_at(&out);
    assert_eq!(at, 26, "16 samples late");
    assert!((v - six).abs() < 1e-5, "{v}");
    // A change applies within the block it comes with; a switch too.
    p.process(
        &impulse(256, 10),
        None,
        &[(0, db(12.0)), (1, 1.0)],
        &mut out,
        &mut bytes,
        t,
    )
    .unwrap();
    let big = 10f32.powf(12.0 / 20.0);
    assert!((peak_at(&out).1 + big).abs() < 1e-4, "{:?}", peak_at(&out));
    // The plug-in's own words for values.
    let texts = p.texts(&[(0, 0.0), (0, 1.0), (1, 1.0), (1, 0.0)]).unwrap();
    assert_eq!(texts, ["-24.0 dB", "+12.0 dB", "Inverted", "Normal"]);
    // A block over the host's largest is split, seamlessly.
    let n = 20_000;
    let ramp: Vec<f32> = (0..n * 2).map(|i| (i / 2) as f32 * 1e-4).collect();
    p.process(
        &ramp,
        None,
        &[(0, db(0.0)), (1, 0.0)],
        &mut out,
        &mut bytes,
        t,
    )
    .unwrap();
    for i in 1000..n {
        let want = (i - 16) as f32 * 1e-4;
        assert!((out[i * 2] - want).abs() < 1e-5, "frame {i}");
    }
    // Settings carry over into a new copy.
    p.process(
        &impulse(64, 0),
        None,
        &[(0, db(-12.0))],
        &mut out,
        &mut bytes,
        t,
    )
    .unwrap();
    let state = p.state().unwrap();
    drop(p);
    let q = Plug::load(&conn, &bundle(), &gain.cid, RATE, Some(state), vec![]).unwrap();
    q.process(&impulse(256, 10), None, &[], &mut out, &mut bytes, t)
        .unwrap();
    let twelve = 10f32.powf(-12.0 / 20.0);
    assert!((peak_at(&out).1 - twelve).abs() < 1e-5, "restored -12 dB");
    // Values set while no audio flows reach it at once.
    q.tell(&af2_vst3::protocol::Request::SetParams {
        changes: vec![(0, db(0.0))],
    });
    let s2 = q.state().unwrap();
    let blob = af2_vst3::protocol::base64_decode(&s2).unwrap();
    let g = f64::from_le_bytes(blob[..8].try_into().unwrap());
    assert!(g.abs() < 1e-9, "flushed: {g}");
}

#[test]
fn a_restart_it_asks_for_brings_its_new_latency() {
    let _g = serial();
    let r = scan();
    let gain = class(&r, "AF2 CLAP Gain");
    let conn = Conn::spawn(&host()).unwrap();
    let p = Plug::load(&conn, &bundle(), &gain.cid, RATE, None, vec![]).unwrap();
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    let t = Duration::from_secs(10);
    p.process(
        &impulse(256, 10),
        None,
        &[(3, 1.0)],
        &mut out,
        &mut bytes,
        t,
    )
    .unwrap();
    let start = Instant::now();
    let mut got = None;
    while got.is_none() && start.elapsed() < Duration::from_secs(10) {
        for e in p.take_events() {
            if let Event::LatencyChanged(l) = e {
                got = Some(l);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(got, Some(64), "restarted with its new latency");
    // Running again, at the new latency.
    let start = Instant::now();
    loop {
        let ok = p
            .process(&impulse(512, 10), None, &[], &mut out, &mut bytes, t)
            .unwrap();
        if ok {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "never ran again");
    }
    let mut seen = None;
    for _ in 0..3 {
        p.process(&impulse(512, 10), None, &[], &mut out, &mut bytes, t)
            .unwrap();
        seen = Some(peak_at(&out));
    }
    assert_eq!(seen.unwrap().0, 74, "64 samples late now");
}

#[test]
fn a_crash_in_the_plug_in_leaves_the_chain_playing_dry_and_in_time() {
    let _g = serial();
    let r = setup();
    let gain = class(&r, "AF2 CLAP Gain");
    let s = slot(&gain.cid);
    let mut fx = VstEffect::new(&s, RATE).expect("installed");
    fx.set_offline(true);
    assert_eq!(fx.latency(), 16, "offline: no buffer");
    let inst = fx.instance().unwrap().clone();
    assert!(inst.running(), "{:?}", inst.status());
    let n = 256;
    let mut run = |at: usize| {
        let mut l = vec![0.0f32; n];
        l[at] = 1.0;
        let mut r = l.clone();
        fx.process(&mut l, &mut r);
        let (i, v) = l
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap();
        (i, *v)
    };
    assert_eq!(run(10), (26, 1.0));
    inst.set_param(1, 1.0);
    assert_eq!(run(10), (26, -1.0), "inverted");
    // The magic control aborts its process: the sound carries on dry,
    // still 16 late, and this process is untouched.
    inst.set_param(2, 1.0);
    assert_eq!(run(10), (26, 1.0), "dry, in time");
    assert_eq!(run(100), (116, 1.0));
    let _ = inst.take_notices();
    assert!(matches!(inst.status(), Status::Stopped(_)));
}

#[test]
fn a_live_copy_words_its_values_and_tells_of_edits() {
    let _g = serial();
    let r = setup();
    let gain = class(&r, "AF2 CLAP Gain");
    let s = slot(&gain.cid);
    let inst = manager().live(&s, RATE).unwrap();
    wait_running(&inst);
    assert!(inst.words_values());
    let t = Instant::now();
    let mut text = None;
    while text.is_none() && t.elapsed() < Duration::from_secs(10) {
        text = inst.value_text(0, db(-3.0));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(text.as_deref(), Some("-3.0 dB"));
    assert!(inst.value_text(1, 1.0).is_none(), "asked for, not yet said");
    let t = Instant::now();
    while inst.value_text(1, 1.0).is_none() && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(inst.value_text(1, 1.0).as_deref(), Some("Inverted"));
    // Its sections, from the module paths.
    let modules: Vec<String> = inst.params().iter().map(|p| p.module.clone()).collect();
    assert_eq!(modules[..3], ["Main", "Main/Extra", "Debug"]);
    let _ = inst.take_notices();
    manager().retain(&Default::default());
}

fn on(offset: u32, pitch: u8, velocity: f32) -> Timed {
    Timed {
        offset,
        event: NoteEvent::On {
            pitch,
            velocity,
            channel: 0,
            tuning: 0.0,
        },
    }
}

fn off(offset: u32, pitch: u8) -> Timed {
    Timed {
        offset,
        event: NoteEvent::Off { pitch, channel: 0 },
    }
}

#[test]
fn notes_sound_on_their_own_frame_and_end_on_theirs() {
    let _g = serial();
    let r = setup();
    let synth = class(&r, "AF2 CLAP Synth");
    let mut i = VstInstrument::new(&slot(&synth.cid), RATE, Use::Playback).unwrap();
    i.set_offline(true);
    let inst = i.instance().unwrap().clone();
    wait_running(&inst);
    assert_eq!(i.latency(), 0);
    let n = 512;
    let mut l = vec![1.0f32; n];
    let mut rr = vec![1.0f32; n];
    i.render(&[on(100, 69, 0.5), off(300, 69)], &mut l, &mut rr);
    assert_eq!(l, rr, "the same on both sides");
    assert!(l[..100].iter().all(|v| *v == 0.0), "silent before the note");
    assert!(
        (l[100] - 0.25).abs() < 1e-6,
        "full height on its frame: {}",
        l[100]
    );
    assert!(l[101..300].iter().any(|v| v.abs() > 0.2));
    assert!(l[300..].iter().all(|v| *v == 0.0), "ends on its frame");
    // The Volume control (normalized) doubles it.
    inst.set_param(0, 1.0);
    let mut l = vec![0.0f32; n];
    let mut rr = vec![0.0f32; n];
    i.render(&[on(7, 60, 1.0)], &mut l, &mut rr);
    assert!(l[..7].iter().all(|v| *v == 0.0));
    assert!((l[7] - 1.0).abs() < 1e-6, "{}", l[7]);
}

fn session(cid: &str, notes: &[(u8, f64, f64)]) -> Session {
    let mut s = Session::new("clap", RATE, 0);
    let t = s.add_track_of(TrackKind::Midi);
    let id = s.alloc_id();
    let mut c = MidiClip::new(id, "c", 0.0, 8.0);
    for &(pitch, start, length) in notes {
        c.notes.push(MidiNote {
            pitch,
            start,
            length,
            velocity: 127,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        });
    }
    let tr = s.track_mut(t).unwrap();
    tr.midi.push(c);
    tr.instrument_plugin = Some(slot(cid));
    s
}

fn export(s: &Session, secs: f64) -> Vec<f32> {
    let p = af2_engine::mix_program(s, &|_| None, RATE);
    af2_engine::render(p, RATE, 0.0, secs).channels[0].clone()
}

#[test]
fn exports_play_the_instrument_in_time_and_come_out_the_same_each_time() {
    let _g = serial();
    let r = setup();
    let synth = class(&r, "AF2 CLAP Synth");
    let gain = class(&r, "AF2 CLAP Gain");
    // A4 from beat 1 for a beat (0.5 s to 1 s at 120 BPM), through the
    // gain on the track (its 16 samples compensated).
    let mut s = session(&synth.cid, &[(69, 1.0, 1.0)]);
    let dry = export(&s, 1.25);
    let dry_first = dry.iter().position(|v| v.abs() > 1e-4).unwrap();
    let mut g = slot(&gain.cid);
    let mut d = g.plugin_data();
    d.set_param(0, db(-6.0));
    g.set_plugin_data(&d);
    s.tracks[0].chain.push(g);
    let a = export(&s, 1.25);
    let b = export(&s, 1.25);
    assert_eq!(a.len(), b.len());
    assert!(a == b, "the same both times");
    let first = a.iter().position(|v| v.abs() > 1e-4).unwrap();
    // The engine starts a note at 0.5 s on frame 23,999 or 24,000 (its
    // own rounding; the synth sounds on the very frame it is given).
    assert!((23_999..=24_001).contains(&first), "note on time: {first}");
    assert_eq!(first, dry_first, "the gain's 16 samples are compensated");
    let peak = a.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let want = 0.5 * 10f32.powf(-6.0 / 20.0);
    assert!(
        (peak - want).abs() < 0.02,
        "through the gain: {peak} vs {want}"
    );
    assert!(a[48_200..].iter().all(|v| v.abs() < 1e-6), "ends at 1 s");
}

#[test]
fn edits_and_states_from_a_running_copy_reach_the_app() {
    let _g = serial();
    let r = setup();
    let gain = class(&r, "AF2 CLAP Gain");
    let s = slot(&gain.cid);
    let inst = manager().live(&s, RATE).unwrap();
    wait_running(&inst);
    inst.set_param(0, db(-9.0));
    // Give the pump a moment to flush it in (no audio is flowing).
    std::thread::sleep(Duration::from_millis(200));
    let state = inst.state_now().unwrap();
    let blob = af2_vst3::protocol::base64_decode(&state).unwrap();
    let g = f64::from_le_bytes(blob[..8].try_into().unwrap());
    assert!((g + 9.0).abs() < 1e-9, "{g}");
    // A slot's saved settings go into a fresh copy (a session reopened).
    let mut s2 = slot(&gain.cid);
    let mut d = s2.plugin_data();
    d.state = Some(state);
    s2.set_plugin_data(&d);
    let mut fx = VstEffect::new(&s2, RATE).unwrap();
    fx.set_offline(true);
    let n = 128;
    let mut l = vec![0.0f32; n];
    l[0] = 1.0;
    let mut rr = l.clone();
    fx.process(&mut l, &mut rr);
    let want = 10f32.powf(-9.0 / 20.0);
    assert!((l[16] - want).abs() < 1e-5, "{}", l[16]);
    let notices: Vec<Notice> = inst.take_notices();
    assert!(!notices.iter().any(|n| matches!(n, Notice::Stopped(_))));
    manager().retain(&Default::default());
}

/// Opens the synth's window in a host process: it is embedded in
/// AudiForm 2's plug-in window, and its request to grow (to 400 x 260)
/// resizes ours and then its own. Shows a window for a moment, so it
/// runs only when `AF2_CLAP_EDITOR_TEST` is set.
#[cfg(windows)]
#[test]
fn its_window_is_embedded_and_grows_when_it_asks() {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, GetClientRect};
    if std::env::var_os("AF2_CLAP_EDITOR_TEST").is_none() {
        return;
    }
    let _g = serial();
    let r = scan();
    let synth = class(&r, "AF2 CLAP Synth");
    let conn = Conn::spawn(&host()).unwrap();
    let p = Plug::load(&conn, &bundle(), &synth.cid, RATE, None, vec![]).unwrap();
    assert!(p.info.has_editor);
    let title = format!("AF2 CLAP window test {}", std::process::id());
    let m = p.request(&af2_vst3::protocol::Request::OpenEditor {
        title: title.clone(),
        owner: 0,
        bypassed: false,
    });
    assert!(m.is_ok(), "{m:?}");
    std::thread::sleep(Duration::from_millis(600));
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let size = |h| unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(h, &mut rc);
        (rc.right - rc.left, rc.bottom - rc.top)
    };
    unsafe {
        let top = FindWindowW(
            wide("AudiForm2PluginWindow").as_ptr(),
            wide(&title).as_ptr(),
        );
        assert!(!top.is_null(), "our window");
        let view = FindWindowExW(
            top,
            std::ptr::null_mut(),
            wide("AudiForm2PluginView").as_ptr(),
            std::ptr::null(),
        );
        assert!(!view.is_null(), "its view");
        let own = FindWindowExW(
            view,
            std::ptr::null_mut(),
            wide("Static").as_ptr(),
            std::ptr::null(),
        );
        assert!(!own.is_null(), "the plug-in's own window inside");
        let (vw, vh) = size(view);
        let (ow, oh) = size(own);
        assert_eq!((vw, vh), (ow, oh), "it fills the view");
        let ratio = ow as f64 / oh as f64;
        assert!(
            (ratio - 400.0 / 260.0).abs() < 0.03,
            "grew to 400 x 260: {ow} x {oh}"
        );
    }
    let _ = p.request(&af2_vst3::protocol::Request::CloseEditor);
}
