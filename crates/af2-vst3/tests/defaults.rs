// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Default settings and preset files against real installed plug-ins, one
//! per format (ignored by default; they are not on every computer):
//!
//! `cargo test -p af2-vst3 --test defaults -- --ignored --nocapture`
//!
//! `AF2_DEF_VST2` (default: iZotope Vinyl), `AF2_DEF_VST3` (Krush) and
//! `AF2_DEF_CLAP` (u-he Diva) pick the plug-ins.
#![cfg(windows)]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use af2_vst3::client::{Conn, Plug};
use af2_vst3::presets::Kind;
use af2_vst3::protocol::{base64_decode, Request};
use af2_vst3::registry::scan_bundle;

fn host() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_af2-plughost"))
}

fn pick(var: &str, default: &str) -> Option<PathBuf> {
    let p = std::env::var_os(var).map_or_else(|| PathBuf::from(default), PathBuf::from);
    if p.exists() {
        Some(p)
    } else {
        eprintln!("skipped: {} is not here", p.display());
        None
    }
}

/// Loads `path` fresh, moves a control, and checks that Default (from a
/// copy that was fresh, and from one loaded with settings, which reads a
/// fresh copy) brings the control back, and that its settings go through
/// a preset file unchanged.
fn check(path: &PathBuf) {
    let r = scan_bundle(
        &host(),
        path,
        Duration::from_secs(120),
        &AtomicBool::new(false),
    );
    assert!(r.error.is_none(), "{:?}", r.error);
    let c = r.classes.first().expect("one plug-in").clone();
    let kind = Kind::of(&c.cid);
    eprintln!("{} ({}) as {kind:?}", c.name, c.format);
    let p = c
        .params
        .iter()
        .find(|p| {
            !p.hidden
                && p.steps != 1
                && !p.title.is_empty()
                && !p.title.to_lowercase().contains("bypass")
                && !p.title.starts_with("MIDI CC")
        })
        .expect("a control to move")
        .clone();
    let moved = if p.default > 0.5 { 0.1 } else { 0.9 };

    let conn = Conn::spawn(&host()).unwrap();
    let fresh = Plug::load(&conn, path, &c.cid, 48_000, None, vec![]).unwrap();
    let defaults = fresh.default_state().unwrap();
    fresh
        .request(&Request::SetParams {
            changes: vec![(p.id, moved)],
        })
        .unwrap();
    let changed = fresh.state().unwrap();
    assert_ne!(changed, defaults, "moving {} changed nothing", p.title);

    // A preset file keeps the settings as they are.
    let dir = std::env::temp_dir().join(format!("af2-def-{}", std::process::id()));
    let blob = base64_decode(&changed).unwrap();
    let file = kind
        .save(&dir.join(format!("Probe.{}", kind.exts()[0])), &blob)
        .unwrap();
    assert!(kind.list_in(&dir).contains(&file), "{file:?} not listed");
    assert_eq!(kind.read(&file).unwrap(), blob);

    // The control's value in a copy loaded with settings `b64`.
    let value = |b64: &str| -> f64 {
        let q = Plug::load(&conn, path, &c.cid, 48_000, Some(b64.to_string()), vec![]).unwrap();
        q.info
            .values
            .iter()
            .find(|(id, _)| *id == p.id)
            .map(|v| v.1)
            .expect("the control's value")
    };
    let start = value(&defaults);
    eprintln!("{}: starts at {start:.3}, moved to {moved}", p.title);
    assert!((value(&changed) - moved).abs() < 0.02, "the moved settings");

    // A copy loaded with settings: its defaults come from a fresh copy.
    let second = Plug::load(&conn, path, &c.cid, 48_000, Some(changed.clone()), vec![]).unwrap();
    let defaults2 = second.default_state().unwrap();
    assert!(
        (value(&defaults2) - start).abs() < 0.02,
        "defaults read from a fresh copy"
    );
    second.set_state(&defaults2).unwrap();
    assert!(
        (value(&second.state().unwrap()) - start).abs() < 0.02,
        "reset in place"
    );
    // The preset file, loaded, gives the moved settings back.
    let from_file = af2_vst3::protocol::base64_encode(&kind.read(&file).unwrap());
    second.set_state(&from_file).unwrap();
    assert!(
        (value(&second.state().unwrap()) - moved).abs() < 0.02,
        "the preset file"
    );
    let _ = std::fs::remove_dir_all(&dir);
    eprintln!(
        "ok: {} defaults {} bytes",
        c.name,
        base64_decode(&defaults).unwrap().len()
    );
}

#[test]
#[ignore]
fn vst2_defaults_and_presets() {
    if let Some(p) = pick(
        "AF2_DEF_VST2",
        r"C:\Program Files\Steinberg\VSTPlugins\iZotope Vinyl.dll",
    ) {
        check(&p);
    }
}

#[test]
#[ignore]
fn vst3_defaults_and_presets() {
    if let Some(p) = pick(
        "AF2_DEF_VST3",
        r"C:\Program Files\Common Files\VST3\Krush.vst3",
    ) {
        check(&p);
    }
}

#[test]
#[ignore]
fn clap_defaults_and_presets() {
    if let Some(p) = pick(
        "AF2_DEF_CLAP",
        r"C:\Program Files\Common Files\CLAP\u-he\Diva.clap",
    ) {
        check(&p);
    }
}
