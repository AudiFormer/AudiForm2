// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Native plug-ins in AudiForm 2's host: plug-ins written in this file
//! reached through the C ABI (no library), in chains and in the engine's
//! mix; and an example plug-in built by cargo, loaded from a folder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use af2_core::automation::{Curve, Lane, LanePoint, LaneTarget};
use af2_core::plugin::{new_inst, PluginData};
use af2_core::session::{Clip, MediaItem};
use af2_core::{AudioBuffer, EffectSlot, MediaId, Session, TrackKind};
use af2_dsp::instrument::{NoteEvent as DspNote, Timed, Use};
use af2_dsp::live::{Live, Transport};
use af2_native::{build_instrument, build_live, manager};
use af2_plugin::{abi, Context, EventKind, Info, Layout, NoteEvent, Param, Plugin};

const RATE: u32 = 48_000;

/// Writes its Level as a constant (sample-accurately), counts blocks as
/// its state, panics when Boom goes on, and reports the tempo it hears
/// through its Tempo Seen value... as its output when Show Tempo is on.
struct Level {
    level: f32,
    boom: bool,
    show_tempo: bool,
    blocks: u32,
}

impl Plugin for Level {
    const INFO: Info = Info::new("org.test.level", "Level")
        .vendor("Tests")
        .category("Tools")
        .layout(Layout::Stereo);

    fn params() -> Vec<Param> {
        vec![
            Param::new(0, "Level", 0.0, 2.0, 1.0).group("Main"),
            Param::toggle(1, "Boom", false),
            Param::toggle(2, "Show Tempo", false),
        ]
    }

    fn new() -> Self {
        Level {
            level: 1.0,
            boom: false,
            show_tempo: false,
            blocks: 0,
        }
    }

    fn prepare(&mut self, _: f32, _: usize) {}

    fn process(&mut self, ctx: &mut Context<'_>) {
        self.blocks += 1;
        let tempo = ctx.transport().tempo as f32;
        ctx.for_each_segment(|seg| {
            for e in seg.events() {
                match e.kind {
                    EventKind::Param { id: 0, value } => self.level = value,
                    EventKind::Param { id: 1, value } => self.boom = value >= 0.5,
                    EventKind::Param { id: 2, value } => self.show_tempo = value >= 0.5,
                    _ => {}
                }
            }
            if self.boom {
                panic!("the level blew up");
            }
            let v = if self.show_tempo { tempo } else { self.level };
            seg.for_each_channel(|_, c| c.fill(v));
        });
    }

    fn save_state(&self) -> Vec<u8> {
        self.blocks.to_le_bytes().to_vec()
    }

    fn load_state(&mut self, d: &[u8]) {
        if let Ok(b) = <[u8; 4]>::try_from(d) {
            self.blocks = u32::from_le_bytes(b);
        }
    }
}

/// Mono: doubles its one channel.
struct Twice;

impl Plugin for Twice {
    const INFO: Info = Info::new("org.test.twice", "Twice").layout(Layout::Mono);
    fn new() -> Self {
        Twice
    }
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, ctx: &mut Context<'_>) {
        assert_eq!(ctx.channel_count(), 1);
        ctx.channel(0).iter_mut().for_each(|x| *x *= 2.0);
    }
}

/// An instrument: a held note sounds at its velocity.
struct Organ {
    on: Option<f32>,
}

impl Plugin for Organ {
    const INFO: Info = Info::new("org.test.organ", "Organ").instrument();
    fn new() -> Self {
        Organ { on: None }
    }
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, ctx: &mut Context<'_>) {
        ctx.for_each_segment(|seg| {
            for e in seg.events() {
                match e.kind {
                    EventKind::Note(NoteEvent::On { velocity, .. }) => self.on = Some(velocity),
                    EventKind::Note(NoteEvent::Off { .. }) => self.on = None,
                    _ => {}
                }
            }
            let v = self.on.unwrap_or(0.0);
            seg.for_each_channel(|_, c| c.fill(v));
        });
    }
}

/// Holds its input back by 100 frames, and says so.
struct Late {
    buf: Vec<[f32; 2]>,
    at: usize,
}

impl Plugin for Late {
    const INFO: Info = Info::new("org.test.late", "Late");
    fn new() -> Self {
        Late {
            buf: vec![[0.0; 2]; 100],
            at: 0,
        }
    }
    fn prepare(&mut self, _: f32, _: usize) {}
    fn latency(&self) -> u32 {
        100
    }
    fn process(&mut self, ctx: &mut Context<'_>) {
        let Some((l, r)) = ctx.stereo() else {
            return;
        };
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let old = std::mem::replace(&mut self.buf[self.at], [*a, *b]);
            *a = old[0];
            *b = old[1];
            self.at = (self.at + 1) % 100;
        }
    }
}

unsafe extern "C" fn late_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Late>(v)
}

unsafe extern "C" fn level_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Level>(v)
}
unsafe extern "C" fn twice_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Twice>(v)
}
unsafe extern "C" fn organ_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Organ>(v)
}

/// Level's descriptor as a newer SDK would give it.
unsafe extern "C" fn future_entry(v: u32) -> *const abi::Descriptor {
    struct D(abi::Descriptor);
    unsafe impl Send for D {}
    unsafe impl Sync for D {}
    static F: OnceLock<D> = OnceLock::new();
    let d = F.get_or_init(|| {
        let mut d = std::ptr::read(af2_plugin::export::entry::<Level>(v));
        d.abi_version = abi::ABI_VERSION + 1;
        D(d)
    });
    &d.0
}

fn setup() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let m = manager();
        m.add_entry(level_entry, "level").unwrap();
        m.add_entry(twice_entry, "twice").unwrap();
        m.add_entry(organ_entry, "organ").unwrap();
        m.add_entry(late_entry, "late").unwrap();
        af2_dsp::live::register_factory(build_live);
        af2_dsp::instrument::register_instrument_factory(build_instrument);
    });
}

fn slot(id: &str, params: &[(u32, f64)]) -> EffectSlot {
    let mut d = PluginData {
        inst: new_inst(),
        ..Default::default()
    };
    for &(k, v) in params {
        d.set_param(k, v);
    }
    EffectSlot {
        position: None,
        effect: format!("native:{id}"),
        values: Vec::new(),
        bypass: false,
        sidechain: None,
        data: Some(d.to_json()),
        ext_id: None,
    }
}

fn block(fx: &mut dyn Live, n: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.25f32; n], vec![0.25f32; n]);
    fx.process(&mut l, &mut r);
    (l, r)
}

#[test]
fn an_effect_runs_in_place_and_follows_its_values() {
    setup();
    // Level 0.25 of its travel: 0.5.
    let s = slot("org.test.level", &[(0, 0.25)]);
    let mut fx = build_live(&s, RATE).unwrap();
    let (l, r) = block(fx.as_mut(), 64);
    assert!(l.iter().chain(&r).all(|v| *v == 0.5), "{l:?}");
    let inst = manager().get(&s.plugin_data().inst).unwrap();
    assert_eq!(inst.value(0), Some(0.25));
    assert_eq!(inst.text(0, 0.25).as_deref(), Some("0.50"));
    assert_eq!(inst.text(1, 1.0).as_deref(), Some("On"));
    // The interface moves it: heard from the next block.
    inst.set_param(0, 1.0);
    let (l, _) = block(fx.as_mut(), 8);
    assert_eq!(l, vec![2.0; 8]);
    // Automation lands on its frame, and shows in the interface.
    fx.set_plugin_param_at(0, 0.5, 5);
    let (l, _) = block(fx.as_mut(), 8);
    assert_eq!(l, vec![2.0, 2.0, 2.0, 2.0, 2.0, 1.0, 1.0, 1.0]);
    assert_eq!(inst.value(0), Some(0.5));
    // Longer than the largest block: in parts, still in place.
    let (l, _) = block(fx.as_mut(), 5000);
    assert!(l.iter().all(|v| *v == 1.0));
    // A rebuilt chain gets the same running copy.
    let again = build_live(&s, RATE).unwrap();
    assert_eq!(again.runs(), fx.runs());
}

#[test]
fn state_and_values_survive_a_save_and_a_fresh_copy() {
    setup();
    let mut s = slot("org.test.level", &[(0, 0.75)]);
    let mut fx = build_live(&s, RATE).unwrap();
    for _ in 0..5 {
        block(fx.as_mut(), 16);
    }
    let key = s.plugin_data().inst;
    let inst = manager().get(&key).unwrap();
    let st = inst.state_now().unwrap();
    assert_eq!(af2_native::base64::decode(&st).unwrap(), 5u32.to_le_bytes());
    // Into the slot, as saving a session does; then a fresh copy.
    let mut d = s.plugin_data();
    d.state = Some(st);
    s.set_plugin_data(&d);
    manager().restart(&key);
    let mut fx = build_live(&s, RATE).unwrap();
    let (l, _) = block(fx.as_mut(), 4);
    assert_eq!(l, vec![1.5; 4], "its value came back");
    let inst = manager().get(&key).unwrap();
    let st = inst.state_now().unwrap();
    assert_eq!(af2_native::base64::decode(&st).unwrap(), 6u32.to_le_bytes());
    // An undo: the slot's older settings reach the running copy.
    let mut old = s.plugin_data();
    old.set_param(0, 0.25);
    old.state = Some(af2_native::base64::encode(&1u32.to_le_bytes()));
    inst.sync(&old);
    let (l, _) = block(fx.as_mut(), 4);
    assert_eq!(l, vec![0.5; 4]);
    assert_eq!(
        af2_native::base64::decode(&inst.state_now().unwrap()).unwrap(),
        2u32.to_le_bytes()
    );
}

#[test]
fn a_panicking_plug_in_goes_silent_says_why_and_reloads_clean() {
    setup();
    let s = slot("org.test.level", &[]);
    let key = s.plugin_data().inst;
    let mut fx = build_live(&s, RATE).unwrap();
    assert_eq!(block(fx.as_mut(), 8).0, vec![1.0; 8]);
    let inst = manager().get(&key).unwrap();
    inst.set_param(1, 1.0);
    let (l, r) = block(fx.as_mut(), 8);
    assert!(l.iter().chain(&r).all(|v| *v == 0.0), "silent: {l:?}");
    assert!(inst.is_failed());
    let why = inst.failure().unwrap();
    assert!(why.contains("the level blew up"), "{why}");
    assert!(inst.take_crash_report());
    assert!(!inst.take_crash_report(), "told once");
    assert!(block(fx.as_mut(), 8).0.iter().all(|v| *v == 0.0), "stays silent");
    // A reload: a fresh copy with the slot's saved settings.
    manager().restart(&key);
    let mut fx = build_live(&s, RATE).unwrap();
    assert_eq!(block(fx.as_mut(), 8).0, vec![1.0; 8]);
    assert!(!manager().get(&key).unwrap().is_failed());
}

#[test]
fn a_plug_in_for_another_abi_is_refused_with_a_clear_message() {
    let e = manager().add_entry(future_entry, "future").err().unwrap();
    assert!(e.contains("ABI version 2") && e.contains("Update AudiForm 2"), "{e}");
}

#[test]
fn a_mono_plug_in_hears_both_sides_mixed_and_plays_on_both() {
    setup();
    let s = slot("org.test.twice", &[]);
    let mut fx = build_live(&s, RATE).unwrap();
    let (mut l, mut r) = (vec![0.2f32; 4], vec![0.4f32; 4]);
    fx.process(&mut l, &mut r);
    for v in l.iter().chain(&r) {
        assert!((v - 0.6).abs() < 1e-6, "{v}");
    }
}

#[test]
fn an_instrument_plays_notes_on_their_frames() {
    setup();
    let s = slot("org.test.organ", &[]);
    assert!(build_live(&s, RATE).is_none(), "not an effect");
    let mut inst = build_instrument(&s, RATE, Use::Playback).unwrap();
    assert!(!inst.takes(64), "the host holds the pedal for it");
    assert!(inst.takes(1));
    let ev = [
        Timed {
            offset: 3,
            event: DspNote::On {
                pitch: 60,
                velocity: 0.5,
                channel: 0,
                tuning: 0.0,
            },
        },
        Timed {
            offset: 6,
            event: DspNote::Off {
                pitch: 60,
                channel: 0,
            },
        },
    ];
    let (mut l, mut r) = (vec![9.0f32; 8], vec![9.0f32; 8]);
    inst.render(&ev, &mut l, &mut r);
    assert_eq!(l, vec![0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 0.0, 0.0]);
    assert_eq!(l, r);
}

// ------------------------------------------------------------ in the mix

fn session_with(slot: EffectSlot) -> (Session, HashMap<MediaId, Arc<AudioBuffer>>) {
    session_playing(slot, vec![0.0; RATE as usize])
}

/// A session of one track playing `audio` (one second, mono) through
/// `slot`.
fn session_playing(
    slot: EffectSlot,
    audio: Vec<f32>,
) -> (Session, HashMap<MediaId, Arc<AudioBuffer>>) {
    let mut s = Session::new("native", RATE, 0);
    let id = s.add_track_of(TrackKind::Audio);
    let m = s.alloc_id();
    s.media.push(MediaItem {
        id: m,
        name: "m".into(),
        path: None,
        duration: 1.0,
        rate: RATE,
        channels: 1,
        ext_id: None,
    });
    let mut bufs = HashMap::new();
    bufs.insert(
        m,
        Arc::new(AudioBuffer {
            rate: RATE,
            channels: vec![af2_core::Chan::from(audio)],
        }),
    );
    let cid = s.alloc_id();
    let t = s.track_mut(id).unwrap();
    t.clips.push(Clip {
        props: Default::default(),
        id: cid,
        media: m,
        name: "c".into(),
        start: 0.0,
        offset: 0.0,
        length: 1.0,
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        muted: false,
        ext_id: None,
    });
    t.chain.push(slot);
    (s, bufs)
}

fn render(s: &Session, bufs: &HashMap<MediaId, Arc<AudioBuffer>>, to: f64) -> Vec<f32> {
    let bufs = bufs.clone();
    let p = af2_engine::mix_program(s, &move |m| bufs.get(&m).cloned(), RATE);
    af2_core::Chan::into_vec(af2_engine::render(p, RATE, 0.0, to).channels[0].clone())
}

#[test]
fn automation_reaches_the_plug_in_on_its_own_sample_in_an_export() {
    setup();
    let mut sl = slot("org.test.level", &[(0, 0.5)]);
    sl.ext_id = Some("lv".into());
    let (mut s, bufs) = session_with(sl);
    // Level 0.25 (0.5) until frame 4807, then 0.75 (1.5): not on a block
    // or a 32-frame step.
    let at = 4807usize;
    let mut lane = Lane::new(LaneTarget::Effect {
        slot: "lv".into(),
        param: 0,
        key: Some("p0".into()),
    });
    lane.points = vec![
        LanePoint {
            time: 0.0,
            value: 0.25,
            curve: Curve::Hold,
        },
        LanePoint {
            time: at as f64 / RATE as f64,
            value: 0.75,
            curve: Curve::Hold,
        },
    ];
    s.tracks[0].lanes.push(lane);
    let out = render(&s, &bufs, 0.2);
    let first = out[100];
    assert!(first > 0.0);
    let k = out.iter().position(|v| (v - first).abs() > 1e-6).unwrap();
    assert_eq!(k, at, "the change lands on its own frame");
    assert!((out[at] / first - 3.0).abs() < 1e-4, "{} {}", out[at], first);
    // An export is the same every time.
    assert_eq!(render(&s, &bufs, 0.2), out);
}

#[test]
fn the_mix_makes_up_for_a_plug_ins_latency() {
    setup();
    let mut audio = vec![0.0f32; RATE as usize];
    audio[4800] = 0.5;
    let (s, bufs) = session_playing(slot("org.test.late", &[]), audio);
    let out = render(&s, &bufs, 0.5);
    let hits: Vec<usize> = (0..out.len()).filter(|&i| out[i].abs() > 1e-4).collect();
    assert_eq!(hits, vec![4800], "on time, though the plug-in is 100 late");
}

#[test]
fn plug_ins_hear_the_session_tempo() {
    setup();
    let (mut s, bufs) = session_with(slot("org.test.level", &[(2, 1.0)]));
    s.tempo.bpm = 96.0;
    let out = render(&s, &bufs, 0.1);
    // 96 as the plug-in heard it, through the master (fader and pan).
    let ratio = out[200] / 96.0;
    assert!(ratio > 0.3 && ratio <= 1.0, "{}", out[200]);
    s.tempo.bpm = 120.0;
    let out2 = render(&s, &bufs, 0.1);
    assert!((out2[200] / out[200] - 120.0 / 96.0).abs() < 1e-4);
    let t = Transport {
        tempo: 120.0,
        seconds: 1.0,
        beats: 2.0,
        ..Default::default()
    };
    assert_eq!(t.at(2.0).beats, 4.0);
}

// ------------------------------------------------------------ a real library

/// Builds the Drive example (plugins/drive) into a target folder of its
/// own and returns the library.
fn built_drive() -> PathBuf {
    static B: OnceLock<PathBuf> = OnceLock::new();
    B.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(|t| root.join(t))
            .unwrap_or_else(|| root.join("target"))
            .join("native-examples");
        let cargo = option_env!("CARGO").unwrap_or("cargo");
        let st = std::process::Command::new(cargo)
            .args(["build", "--offline", "-q", "-p", "af2-drive"])
            .current_dir(root.join("plugins"))
            .env("CARGO_TARGET_DIR", &target)
            .status()
            .expect("cargo runs");
        assert!(st.success());
        let name = if cfg!(windows) {
            "af2_drive.dll"
        } else if cfg!(target_os = "macos") {
            "libaf2_drive.dylib"
        } else {
            "libaf2_drive.so"
        };
        target.join("debug").join(name)
    })
    .clone()
}

#[test]
fn the_drive_example_loads_from_a_folder_unlocked_and_reloads_when_rebuilt() {
    let built = built_drive();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("native-host");
    let _ = std::fs::remove_dir_all(&tmp);
    let folder = tmp.join("plugins");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join(built.file_name().unwrap());
    std::fs::copy(&built, &file).unwrap();
    // Not a plug-in: refused, and says so.
    std::fs::write(folder.join(format!("junk.{}", af2_native::library::EXT)), b"nope").unwrap();
    let mut reg = af2_native::Registry::new(folder.clone(), tmp.join("copies"));
    let ids = reg.refresh();
    assert_eq!(ids, vec!["org.audiform.examples.drive".to_string()]);
    assert_eq!(reg.errors.len(), 1, "{:?}", reg.errors);
    let lib = reg.find("org.audiform.examples.drive").unwrap();
    assert_eq!(lib.info().name, "Drive");
    assert_eq!(lib.info().params.len(), 5);
    assert_eq!(lib.loaded.param_text(1, 3.0), "Fold");
    assert_eq!(lib.loaded.param_text(0, 6.0), "+6.0 dB");
    // It plays.
    let mut i = lib.loaded.create().unwrap();
    assert!(i.prepare(RATE as f64, 256));
    let mut l: Vec<f32> = (0..256).map(|k| (k as f32 * 0.1).sin() * 0.5).collect();
    let mut r = l.clone();
    assert!(i.process(&mut [&mut l, &mut r], &[], &abi::Transport::default()));
    assert!(l.iter().any(|v| v.abs() > 0.01));
    // The original is not locked: a rebuild can write over it...
    assert!(!reg.changed_on_disk());
    let bytes = std::fs::read(&built).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(&file, &bytes).expect("the original can be written while loaded");
    // ...and the next look loads the new one beside the old.
    assert!(reg.changed_on_disk());
    let ids = reg.refresh();
    assert_eq!(ids, vec!["org.audiform.examples.drive".to_string()]);
    let lib2 = reg.find("org.audiform.examples.drive").unwrap();
    assert!(lib2.generation > lib.generation);
    assert!(!reg.changed_on_disk());
    assert!(reg.refresh().is_empty(), "nothing changed");
    // The old copy plays on until it is let go.
    assert!(i.process(&mut [&mut l, &mut r], &[], &abi::Transport::default()));
    // A removed file is forgotten.
    std::fs::remove_file(&file).expect("not locked");
    reg.refresh();
    assert!(reg.find("org.audiform.examples.drive").is_none());
}

/// The Voice Denoise plug-in (plugins/voice-denoise), built in release
/// (its networks run about ten times slower in a debug build).
fn built_voice_denoise() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // A relative target folder is the workspace's (the build below runs
    // from plugins/, this test from its crate).
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(|t| root.join(t))
        .unwrap_or_else(|| root.join("target"))
        .join("native-examples");
    let cargo = option_env!("CARGO").unwrap_or("cargo");
    let st = std::process::Command::new(cargo)
        .args(["build", "--release", "--offline", "-q", "-p", "af2-voice-denoise"])
        .current_dir(root.join("plugins"))
        .env("CARGO_TARGET_DIR", &target)
        .status()
        .expect("cargo runs");
    assert!(st.success());
    let name = if cfg!(windows) {
        "af2_voice_denoise.dll"
    } else if cfg!(target_os = "macos") {
        "libaf2_voice_denoise.dylib"
    } else {
        "libaf2_voice_denoise.so"
    };
    target.join("release").join(name)
}

#[test]
fn the_voice_denoise_plugin_loads_from_its_folder_and_quiets_noise() {
    let built = built_voice_denoise();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("native-voice-denoise");
    let _ = std::fs::remove_dir_all(&tmp);
    // Where AudiForm 2 downloads it: a folder of its own in the plug-ins folder.
    let folder = tmp.join("plugins");
    std::fs::create_dir_all(folder.join("voice-denoise")).unwrap();
    std::fs::copy(&built, folder.join("voice-denoise").join(built.file_name().unwrap())).unwrap();
    let mut reg = af2_native::Registry::new(folder, tmp.join("copies"));
    assert_eq!(reg.refresh(), vec!["org.audiform.voice-denoise".to_string()]);
    let lib = reg.find("org.audiform.voice-denoise").unwrap();
    assert_eq!(lib.info().name, "Voice Denoise");
    assert_eq!(lib.info().category, "Restoration");
    let mut i = lib.loaded.create().unwrap();
    assert!(i.prepare(44_100.0, 512));
    // Its delay is reported, so the track is lined up.
    assert!(i.latency() > 1_700, "{}", i.latency());
    let mut s = 0x9e37_79b9u32;
    let mut noise = || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        (s as f32 / u32::MAX as f32 - 0.5) * 0.2
    };
    let mut out = 0.0f64;
    let mut inp = 0.0f64;
    for block in 0..200 {
        let mut l: Vec<f32> = (0..512).map(|_| noise()).collect();
        let mut r = l.clone();
        if block >= 100 {
            inp += l.iter().map(|v| (v * v) as f64).sum::<f64>();
        }
        assert!(i.process(&mut [&mut l, &mut r], &[], &abi::Transport::default()));
        if block >= 100 {
            out += l.iter().map(|v| (v * v) as f64).sum::<f64>();
        }
    }
    assert!(out < inp / 100.0, "noise only down from {inp} to {out}");
}

#[test]
fn a_native_slot_saves_and_opens_in_an_audfrm_session() {
    let mut sl = slot("org.test.level", &[(0, 0.75)]);
    let mut d = sl.plugin_data();
    d.state = Some(af2_native::base64::encode(&7u32.to_le_bytes()));
    sl.set_plugin_data(&d);
    sl.ext_id = Some("lv".into());
    let (mut s, _) = session_with(sl);
    let doc = af2_interop::audfrm::export(&mut s, None);
    let text = doc.to_string();
    let back = af2_interop::audfrm::import(&text, Path::new(".")).unwrap().session;
    let got = &back.tracks[0].chain[0];
    assert_eq!(got.effect, "native:org.test.level");
    let gd = got.plugin_data();
    assert_eq!(gd.param(0), Some(0.75));
    assert_eq!(gd.state, d.state);
}
