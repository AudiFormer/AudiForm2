// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Linux hosting against real plug-ins installed from the system's
//! packages (ignored by default; each plug-in that is not installed is
//! skipped):
//! `cargo test -p af2-vst3 --test linux -- --ignored --nocapture`
//!
//! Surge XT and Dragonfly Reverb in VST3, VST 2 and CLAP, and amsynth
//! (VST 2), where Arch, Debian and Fedora put them. Each is scanned in a
//! scan process and run in a host process as the app runs it: an effect
//! must ring on after an impulse, an instrument must sound for a note,
//! a control set must change the sound and survive a settings round
//! trip.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use af2_vst3::client::{Conn, Plug};
use af2_vst3::protocol::{ClassInfo, NoteEvent, Request, Timed};
use af2_vst3::registry::{find_bundles, scan_bundle, standard_folders};

const RATE: u32 = 48_000;
const BLOCK: usize = 512;
const WAIT: Duration = Duration::from_secs(10);

fn host() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_af2-plughost"))
}

/// The first of `paths` that is installed.
fn installed(paths: &[&str]) -> Option<PathBuf> {
    let p = paths.iter().map(PathBuf::from).find(|p| p.exists());
    if p.is_none() {
        eprintln!("skipped (not installed): {}", paths[0]);
    }
    p
}

fn vst3(name: &str) -> Vec<String> {
    ["/usr/lib/vst3", "/usr/lib64/vst3", "/usr/local/lib/vst3"]
        .iter()
        .map(|d| format!("{d}/{name}.vst3"))
        .collect()
}

fn vst2(name: &str) -> Vec<String> {
    [
        "/usr/lib/vst",
        "/usr/lib64/vst",
        "/usr/lib/lxvst",
        "/usr/local/lib/vst",
    ]
    .iter()
    .map(|d| format!("{d}/{name}.so"))
    .collect()
}

fn clap(name: &str) -> Vec<String> {
    ["/usr/lib/clap", "/usr/lib64/clap", "/usr/local/lib/clap"]
        .iter()
        .map(|d| format!("{d}/{name}.clap"))
        .collect()
}

fn find(paths: &[String]) -> Option<PathBuf> {
    installed(&paths.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Scans `bundle` and returns the class named `name`, read in full.
fn scanned(bundle: &Path, name: &str) -> ClassInfo {
    let r = scan_bundle(
        &host(),
        bundle,
        Duration::from_secs(60),
        &AtomicBool::new(false),
    );
    assert!(r.done && r.error.is_none(), "{}: {r:?}", bundle.display());
    let c = r
        .classes
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("{name} in {}: {:?}", bundle.display(), r.classes))
        .clone();
    assert!(c.note.is_none(), "{name} read in full: {:?}", c.note);
    assert!(!c.params.is_empty(), "{name} has controls");
    // No plug-in window on Linux yet: the app shows generic controls.
    assert!(!c.has_editor, "{name}");
    c
}

fn energy(v: &[f32]) -> f64 {
    v.iter().map(|x| f64::from(*x).powi(2)).sum()
}

fn impulse() -> Vec<f32> {
    let mut v = vec![0.0; BLOCK * 2];
    v[0] = 1.0;
    v[1] = 1.0;
    v
}

/// The impulse, then silence: every block's output, joined.
fn ring(p: &Plug, blocks: usize) -> Vec<f32> {
    let silence = vec![0.0; BLOCK * 2];
    let (mut out, mut bytes, mut all) = (Vec::new(), Vec::new(), Vec::new());
    for k in 0..blocks {
        let input = if k == 0 { impulse() } else { silence.clone() };
        let ran = p.process(&input, None, &[], &mut out, &mut bytes, WAIT);
        assert_eq!(ran, Ok(true), "block {k} ran");
        assert!(out.iter().all(|v| v.is_finite()), "block {k} finite");
        all.extend_from_slice(&out);
    }
    all
}

/// The formats of Dragonfly Room Reverb that are installed.
fn room_reverbs() -> Vec<(PathBuf, &'static str)> {
    [
        (find(&vst3("DragonflyRoomReverb")), "VST3"),
        (find(&vst2("DragonflyRoomReverb-vst")), "VST2"),
        (find(&clap("DragonflyRoomReverb")), "CLAP"),
    ]
    .into_iter()
    .filter_map(|(p, f)| Some((p?, f)))
    .collect()
}

#[test]
#[ignore]
fn standard_folders_and_bundles_are_found() {
    let folders = standard_folders();
    for f in ["/usr/lib/vst3", "/usr/local/lib/vst3", "/usr/lib/clap"] {
        assert!(folders.contains(&PathBuf::from(f)), "{f} in {folders:?}");
    }
    if Path::new("/usr/lib/vst").is_dir() {
        assert!(folders.contains(&PathBuf::from("/usr/lib/vst")));
        let found = find_bundles(Path::new("/usr/lib/vst"));
        for p in &found {
            assert_eq!(p.extension().unwrap(), "so", "{}", p.display());
        }
        if let Some(a) = find(&vst2("amsynth_vst")) {
            assert!(found.contains(&a), "{found:?}");
        }
    }
    for dir in ["/usr/lib/vst3", "/usr/lib/clap"] {
        for b in find_bundles(Path::new(dir)) {
            let lib = af2_vst3::host::module::library_path(&b);
            assert!(
                af2_vst3::elf::is_elf(&lib),
                "{} has a Linux library",
                b.display()
            );
        }
    }
}

#[test]
#[ignore]
fn installed_plugins_scan_with_names_and_kinds() {
    let all: Vec<(Vec<String>, &str, bool, &str)> = vec![
        (vst3("Surge XT"), "Surge XT", true, ""),
        (vst3("Surge XT Effects"), "Surge XT Effects", false, ""),
        (
            vst3("DragonflyRoomReverb"),
            "Dragonfly Room Reverb",
            false,
            "",
        ),
        (
            vst3("DragonflyHallReverb"),
            "Dragonfly Hall Reverb",
            false,
            "",
        ),
        (
            vst3("DragonflyPlateReverb"),
            "Dragonfly Plate Reverb",
            false,
            "",
        ),
        (vst2("amsynth_vst"), "amsynth", true, "VST2"),
        (
            vst2("DragonflyRoomReverb-vst"),
            "Dragonfly Room Reverb",
            false,
            "VST2",
        ),
        (
            vst2("DragonflyHallReverb-vst"),
            "Dragonfly Hall Reverb",
            false,
            "VST2",
        ),
        (clap("Surge XT"), "Surge XT", true, "CLAP"),
        (clap("Surge XT Effects"), "Surge XT Effects", false, "CLAP"),
        (
            clap("DragonflyRoomReverb"),
            "Dragonfly Room Reverb",
            false,
            "CLAP",
        ),
        (
            clap("DragonflyPlateReverb"),
            "Dragonfly Plate Reverb",
            false,
            "CLAP",
        ),
    ];
    for (paths, name, instrument, format) in all {
        let Some(b) = find(&paths) else { continue };
        let c = scanned(&b, name);
        assert_eq!(c.instrument, instrument, "{name} ({format}) instrument");
        assert_eq!(c.format, format, "{name} format");
        if !instrument {
            assert!(
                c.sub_categories.starts_with("Fx"),
                "{name}: {}",
                c.sub_categories
            );
        }
        println!(
            "{format:4} {name}: {} controls, {}",
            c.params.len(),
            c.sub_categories
        );
    }
}

#[test]
#[ignore]
fn a_reverb_rings_after_an_impulse_in_every_format() {
    for (b, format) in room_reverbs() {
        let c = scanned(&b, "Dragonfly Room Reverb");
        let conn = Conn::spawn(&host()).unwrap();
        let p = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
        let out = ring(&p, 40);
        // Well after the dry impulse (and any latency): the tail.
        let tail = energy(&out[BLOCK * 2 * 8..]);
        println!("{format}: tail energy {tail:.4}");
        assert!(tail > 1e-4, "{format}: it rings on ({tail})");
        assert!(out.iter().all(|v| v.abs() < 4.0), "{format}: no blow-up");
    }
}

#[test]
#[ignore]
fn a_control_changes_the_sound_and_survives_a_settings_round_trip() {
    for (b, format) in room_reverbs() {
        let c = scanned(&b, "Dragonfly Room Reverb");
        let dry = c
            .params
            .iter()
            .find(|p| p.title == "Dry Level")
            .unwrap_or_else(|| panic!("{format}: {:?}", c.params));
        let late = c.params.iter().find(|p| p.title == "Late Level").unwrap();
        let conn = Conn::spawn(&host()).unwrap();
        let plain = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
        let set = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
        // Read: the controls and their defaults came with the load.
        assert_eq!(set.info.params.len(), c.params.len(), "{format}");
        // Set: no dry signal, the most reverb.
        set.request(&Request::SetParams {
            changes: vec![(dry.id, 0.0), (late.id, 1.0)],
        })
        .unwrap();
        let a = ring(&plain, 12);
        let s = ring(&set, 12);
        // The first frames: the dry impulse is there in one, gone in the
        // other.
        assert!(a[0].abs() > 0.3, "{format}: dry impulse ({})", a[0]);
        assert!(s[0].abs() < 0.05, "{format}: dry turned off ({})", s[0]);
        assert!(
            energy(&s[BLOCK * 2 * 4..]) > energy(&a[BLOCK * 2 * 4..]),
            "{format}: more tail"
        );
        // Its settings, into a fresh copy: it sounds as the one set.
        let state = set.state().unwrap();
        assert!(!state.is_empty(), "{format}: settings");
        let back = Plug::load(&conn, &b, &c.cid, RATE, Some(state.clone()), vec![]).unwrap();
        let r = ring(&back, 12);
        assert!(
            r[0].abs() < 0.05,
            "{format}: dry still off after reload ({})",
            r[0]
        );
        let (es, er) = (energy(&s), energy(&r));
        assert!(
            (es - er).abs() <= es * 0.05 + 1e-6,
            "{format}: same sound ({es} vs {er})"
        );
        // And settings set on a running copy take too.
        plain.set_state(&state).unwrap();
        plain.request(&Request::Reset).unwrap();
        let p2 = ring(&plain, 2);
        assert!(p2[0].abs() < 0.05, "{format}: set_state took ({})", p2[0]);
        if format == "CLAP" {
            // CLAP plug-ins word their own values.
            let t = back.texts(&[(dry.id, 0.5)]).unwrap();
            assert!(!t[0].is_empty(), "{format}: a value in words");
        }
        println!("{format}: settings {} bytes round-tripped", state.len());
    }
}

/// A note held for half a second, then let go: the output's energy.
fn play_note(p: &Plug, pitch: u8) -> (f64, f64) {
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    let blocks = RATE as usize / 2 / BLOCK;
    let (mut held, mut after) = (0.0, 0.0);
    for k in 0..blocks * 2 {
        let mut events = Vec::new();
        if k == 0 {
            events.push(Timed {
                offset: 0,
                event: NoteEvent::On {
                    pitch,
                    velocity: 0.9,
                    channel: 0,
                    tuning: 0.0,
                },
            });
        }
        if k == blocks {
            events.push(Timed {
                offset: 0,
                event: NoteEvent::Off { pitch, channel: 0 },
            });
        }
        let ran = p.process_events(BLOCK, None, None, &[], &events, &mut out, &mut bytes, WAIT);
        assert_eq!(ran, Ok(true), "block {k} ran");
        assert!(out.iter().all(|v| v.is_finite()));
        if k < blocks {
            held += energy(&out);
        } else {
            after += energy(&out);
        }
    }
    (held, after)
}

#[test]
#[ignore]
fn instruments_sound_for_a_note() {
    let all = [
        (find(&vst3("Surge XT")), "Surge XT", "VST3"),
        (find(&clap("Surge XT")), "Surge XT", "CLAP"),
        (find(&vst2("amsynth_vst")), "amsynth", "VST2"),
    ];
    for (b, name, format) in all {
        let Some(b) = b else { continue };
        let c = scanned(&b, name);
        assert!(c.instrument, "{name} ({format})");
        let conn = Conn::spawn(&host()).unwrap();
        let p = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
        // Silence before any note.
        let (mut out, mut bytes) = (Vec::new(), Vec::new());
        p.process_events(BLOCK, None, None, &[], &[], &mut out, &mut bytes, WAIT)
            .unwrap();
        let (held, after) = play_note(&p, 60);
        println!("{format} {name}: {held:.2} held, {after:.2} after release");
        assert!(held > 1.0, "{name} ({format}) sounds for a note ({held})");
        // Its settings round-trip too.
        let state = p.state().unwrap();
        let q = Plug::load(&conn, &b, &c.cid, RATE, Some(state), vec![]).unwrap();
        let (held2, _) = play_note(&q, 60);
        assert!(held2 > 1.0, "{name} ({format}) after reload ({held2})");
    }
}

/// Needs no plug-in, so it runs by default.
#[test]
fn a_host_ends_when_its_app_does() {
    // The host is started by a shell that then ends; the host must go too
    // (the app may be killed outright, so nothing tells the host). Its
    // input stays open, so it is not the pipe closing that ends it.
    let mut middle = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "sleep 30 | \"{}\" --plugin-host --parent $$ >/dev/null & echo $!",
            host().display()
        ))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(middle.stdout.take().unwrap()),
        &mut line,
    )
    .unwrap();
    let pid: i32 = line.trim().parse().unwrap();
    let _ = middle.wait();
    let alive = |pid: i32| {
        Path::new(&format!("/proc/{pid}")).exists() && {
            // A zombie waiting to be reaped counts as gone.
            let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            !s.contains(") Z ")
        }
    };
    let t = std::time::Instant::now();
    while alive(pid) && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(pid), "the host ended with its parent");
}
