// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Windows plug-ins on Linux through Wine, end to end: the Windows build
//! of the host (`af2-plughost.exe`) scans and runs the Windows builds of
//! the test plug-ins, from a folder with a space in its name (as on a
//! mounted Windows drive's `Program Files`).
//!
//! Needs Wine and a folder of Windows builds, named by
//! `AF2_WINE_TEST_DIR`: `af2-plughost.exe`, `af2_vst3_testplug.dll` and
//! `af2_clap_testplug.dll` (`scripts/build-wine-host.sh --tests` makes
//! it). Without it these tests pass without checking anything.

#![cfg(not(windows))]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use af2_vst3::client::{Conn, Plug};
use af2_vst3::protocol::ScanResult;
use af2_vst3::registry::scan_bundle;

fn dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var_os("AF2_WINE_TEST_DIR")?);
    if af2_vst3::wine::wine_program().is_none() {
        eprintln!("no Wine: skipped");
        return None;
    }
    Some(d)
}

/// A drive-like tree: `<tmp>/Program Files/Common Files/VST3/...`.
fn plugins(d: &Path) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir()
        .join("af2-wine-test")
        .join("Program Files")
        .join("Common Files");
    let vst3 = root.join("VST3").join("AF2 Test.vst3");
    let lib = vst3.join("Contents").join("x86_64-win");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::copy(d.join("af2_vst3_testplug.dll"), lib.join("AF2 Test.vst3")).unwrap();
    let clap_dir = root.join("CLAP");
    std::fs::create_dir_all(&clap_dir).unwrap();
    let clap = clap_dir.join("AF2 Test.clap");
    std::fs::copy(d.join("af2_clap_testplug.dll"), &clap).unwrap();
    (vst3, clap)
}

fn scan(host: &Path, bundle: &Path) -> ScanResult {
    scan_bundle(
        host,
        bundle,
        Duration::from_secs(120),
        &AtomicBool::new(false),
    )
}

#[test]
fn windows_plug_ins_scan_and_play_through_wine() {
    let Some(d) = dir() else { return };
    let host = d.join("af2-plughost.exe");
    let (vst3, clap) = plugins(&d);

    // The bundle folders are found where a Windows drive keeps them.
    let found = af2_vst3::registry::find_bundles(vst3.parent().unwrap().parent().unwrap());
    assert!(found.contains(&vst3) && found.contains(&clap), "{found:?}");

    let r = scan(&host, &vst3);
    assert!(r.done && r.error.is_none(), "{r:?}");
    let gain = r
        .classes
        .iter()
        .find(|c| c.name == "AF2 Test Gain")
        .unwrap_or_else(|| panic!("{r:?}"))
        .clone();
    assert_eq!(gain.latency, 32);

    let rc = scan(&host, &clap);
    assert!(rc.done && !rc.classes.is_empty(), "{rc:?}");

    let conn = Conn::spawn(&host).unwrap();
    let p = Plug::load(&conn, &vst3, &gain.cid, 48_000, None, vec![(0, 0.25)]).unwrap();
    let mut input = vec![0.0f32; 256 * 2];
    input[20] = 1.0;
    input[21] = 1.0;
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    let t = Duration::from_secs(10);
    assert!(p
        .process(&input, None, &[], &mut out, &mut bytes, t)
        .unwrap());
    let (at, v) = out
        .iter()
        .step_by(2)
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map(|(i, v)| (i, *v))
        .unwrap();
    assert_eq!(at, 42, "32 samples late, as on Windows");
    assert!((v - 0.5).abs() < 1e-6, "{v}");

    // What one block costs through the pipe and Wine, there and back.
    for block in [64usize, 256, 1024] {
        let input = vec![0.1f32; block * 2];
        let n = 2000;
        let mut worst = Duration::ZERO;
        let start = Instant::now();
        for _ in 0..n {
            let s = Instant::now();
            p.process(&input, None, &[], &mut out, &mut bytes, t)
                .unwrap();
            worst = worst.max(s.elapsed());
        }
        let avg = start.elapsed() / n;
        let budget = Duration::from_secs_f64(block as f64 / 48_000.0);
        eprintln!(
            "{block:>5} frames: {avg:?} a block on average, worst {worst:?} \
             (the block lasts {budget:?})"
        );
    }
}
