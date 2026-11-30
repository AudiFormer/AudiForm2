// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Opens real sessions and reports what came across. Never runs in CI:
//!
//! ```text
//! AF2_REAL_SESSIONS="a.sesx;b.sesx" cargo test --release -p af2-interop \
//!     --test real_sessions -- --ignored --nocapture
//! ```
//!
//! The sessions are only read. `AF2_REAL_OUT` (a folder) also saves each
//! back as `.audfrm` and `.sesx` there, opens those again and compares.

use std::path::{Path, PathBuf};
use std::time::Instant;

use af2_core::Session;

fn sessions() -> Vec<PathBuf> {
    std::env::var("AF2_REAL_SESSIONS")
        .expect("AF2_REAL_SESSIONS")
        .split(';')
        .filter(|s| !s.trim().is_empty())
        .map(|s| PathBuf::from(s.trim()))
        .collect()
}

fn summary(s: &Session) {
    let clips: usize = s.tracks.iter().map(|t| t.clips.len()).sum();
    let missing = s
        .media
        .iter()
        .filter(|m| m.path.as_ref().is_none_or(|p| !p.is_file()))
        .count();
    let mut rates: Vec<u32> = s.media.iter().map(|m| m.rate).collect();
    rates.sort();
    rates.dedup();
    eprintln!(
        "  {} tracks, {clips} clips, {} media ({missing} missing), session {} Hz, media rates {rates:?}, {:.1} s long, master {:.1} dB, {} master fx",
        s.tracks.len(),
        s.media.len(),
        s.rate,
        s.duration(),
        s.master_db,
        s.master_chain.len()
    );
    for t in &s.tracks {
        let fx: Vec<String> = t
            .chain
            .iter()
            .map(|c| format!("{}{}", c.effect, if c.bypass { "(byp)" } else { "" }))
            .collect();
        eprintln!(
            "    {:?} {:<28} clips {:>3} vol {:>6.1} pan {:>5.2} {}{}{} out {:?} sends {} lanes {} fx {:?}",
            t.kind,
            t.name,
            t.clips.len(),
            t.volume_db,
            t.pan,
            if t.mute { "M" } else { "-" },
            if t.solo { "S" } else { "-" },
            if t.prerender { "P" } else { "-" },
            t.output,
            t.sends.len(),
            t.lanes.len(),
            fx
        );
    }
}

/// Clip placement, as (track, start, offset, length, gain), for comparing.
fn layout(s: &Session) -> Vec<(String, Vec<(f64, f64, f64, f32, f64, f64)>)> {
    s.tracks
        .iter()
        .map(|t| {
            let mut c: Vec<_> = t
                .clips
                .iter()
                .map(|c| (c.start, c.offset, c.length, c.gain_db, c.fade_in, c.fade_out))
                .collect();
            c.sort_by(|a, b| a.0.total_cmp(&b.0));
            (t.name.clone(), c)
        })
        .collect()
}

fn compare(what: &str, a: &Session, b: &Session) {
    let (la, lb) = (layout(a), layout(b));
    let ca: usize = la.iter().map(|t| t.1.len()).sum();
    let cb: usize = lb.iter().map(|t| t.1.len()).sum();
    eprintln!("  {what}: {} tracks / {} clips (was {} / {})", lb.len(), cb, la.len(), ca);
    let mut bad = 0;
    for (ta, tb) in la.iter().zip(lb.iter()) {
        if ta.1.len() != tb.1.len() {
            eprintln!("    track {} clips {} -> {}", ta.0, ta.1.len(), tb.1.len());
            bad += 1;
            continue;
        }
        for (x, y) in ta.1.iter().zip(tb.1.iter()) {
            let close = (x.0 - y.0).abs() < 1e-4
                && (x.1 - y.1).abs() < 1e-4
                && (x.2 - y.2).abs() < 1e-4
                && (x.3 - y.3).abs() < 0.01
                && (x.4 - y.4).abs() < 1e-3
                && (x.5 - y.5).abs() < 1e-3;
            if !close {
                if bad < 12 {
                    eprintln!("    track {}: {x:?} -> {y:?}", ta.0);
                }
                bad += 1;
            }
        }
    }
    for (ta, tb) in a.tracks.iter().zip(b.tracks.iter()) {
        if (ta.volume_db - tb.volume_db).abs() > 0.01
            || (ta.pan - tb.pan).abs() > 0.001
            || ta.mute != tb.mute
            || ta.solo != tb.solo
            || ta.prerender != tb.prerender
            || ta.chain.len() != tb.chain.len()
            || ta.lanes.len() != tb.lanes.len()
        {
            eprintln!(
                "    track {}: vol {} -> {}, pan {} -> {}, mute {} -> {}, solo {} -> {}, prerender {} -> {}, fx {} -> {}, lanes {} -> {}",
                ta.name, ta.volume_db, tb.volume_db, ta.pan, tb.pan, ta.mute, tb.mute, ta.solo, tb.solo,
                ta.prerender, tb.prerender, ta.chain.len(), tb.chain.len(), ta.lanes.len(), tb.lanes.len()
            );
            bad += 1;
        }
    }
    let lanes = |s: &Session| {
        let mut v: Vec<String> = Vec::new();
        for l in &s.master_lanes {
            v.push(format!("master {:?} {}", l.target, l.points.len()));
        }
        for t in &s.tracks {
            for l in &t.lanes {
                v.push(format!("{} {:?} {}", t.name, l.target, l.points.len()));
            }
            for c in &t.clips {
                for l in &c.props.lanes {
                    v.push(format!("{} clip@{:.3} {:?} {}", t.name, c.start, l.target, l.points.len()));
                }
            }
        }
        v
    };
    let (xa, xb) = (lanes(a), lanes(b));
    if xa.len() != xb.len() {
        eprintln!("    lanes {} -> {}", xa.len(), xb.len());
        for l in xb.iter().filter(|l| !xa.contains(l)).take(10) {
            eprintln!("      new/changed: {l}");
        }
        for l in xa.iter().filter(|l| !xb.contains(l)).take(10) {
            eprintln!("      lost/changed: {l}");
        }
        bad += 1;
    }
    // Every other field, by track and clip, as JSON (ids aside).
    fn strip(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                for k in ["id", "ext_id", "media", "next_id", "output", "bus", "sidechain", "slot"] {
                    m.remove(k);
                }
                m.values_mut().for_each(strip);
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    fn diff(at: &str, x: &serde_json::Value, y: &serde_json::Value, out: &mut Vec<String>) {
        if x == y {
            return;
        }
        match (x, y) {
            (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
                for k in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
                    let n = serde_json::Value::Null;
                    diff(&format!("{at}.{k}"), a.get(k).unwrap_or(&n), b.get(k).unwrap_or(&n), out);
                }
            }
            (serde_json::Value::Array(a), serde_json::Value::Array(b)) if a.len() == b.len() => {
                for (i, (p, q)) in a.iter().zip(b).enumerate() {
                    diff(&format!("{at}[{i}]"), p, q, out);
                }
            }
            _ => out.push(format!("{at}: {} -> {}", short(x), short(y))),
        }
    }
    fn short(v: &serde_json::Value) -> String {
        let s = v.to_string();
        if s.len() > 120 { format!("{}...", &s[..120]) } else { s }
    }
    let mut out = Vec::new();
    for (ta, tb) in a.tracks.iter().zip(&b.tracks) {
        let (mut x, mut y) = (serde_json::to_value(ta).unwrap(), serde_json::to_value(tb).unwrap());
        strip(&mut x);
        strip(&mut y);
        diff(&ta.name, &x, &y, &mut out);
    }
    let mut kinds: std::collections::BTreeMap<String, usize> = Default::default();
    for d in &out {
        let k: String = d.split(':').next().unwrap().chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
        let k = k.split('.').skip(1).collect::<Vec<_>>().join(".");
        *kinds.entry(k).or_default() += 1;
    }
    for (k, n) in &kinds {
        eprintln!("    field {k}: {n} differ");
    }
    for d in out.iter().filter(|d| std::env::var("AF2_REAL_FIELD").map_or(true, |f| d.contains(&f))).take(8) {
        eprintln!("      {d}");
    }
    eprintln!("    {bad} differences");
}

#[test]
#[ignore]
fn open_real_sessions() {
    let out = std::env::var("AF2_REAL_OUT").ok().map(PathBuf::from);
    for path in sessions() {
        eprintln!("== {}", path.display());
        let t = Instant::now();
        let im = af2_interop::import(&path).expect("import");
        eprintln!("  imported in {:.3} s", t.elapsed().as_secs_f64());
        for n in &im.notices {
            eprintln!("  notice: {n}");
        }
        let mut s = im.session;
        summary(&s);
        let census = af2_interop::closest::census(&s);
        eprintln!("  effects {}, silent {:?}", census.effects, census.silent);
        let Some(dir) = out.as_deref() else { continue };
        assert!(!dir.to_string_lossy().to_ascii_lowercase().starts_with("e:"), "never write to E:");
        std::fs::create_dir_all(dir).unwrap();
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        round_trip(&mut s, dir, &stem);
    }
}

fn round_trip(s: &mut Session, dir: &Path, stem: &str) {
    let a = dir.join(format!("{stem}.audfrm"));
    let t = Instant::now();
    let mut copy = s.clone();
    af2_interop::audfrm::save(&mut copy, None, &a).expect("save audfrm");
    eprintln!("  saved .audfrm in {:.3} s ({} KB)", t.elapsed().as_secs_f64(), std::fs::metadata(&a).unwrap().len() / 1024);
    let t = Instant::now();
    let back = af2_interop::import(&a).expect("open audfrm");
    eprintln!("  reopened .audfrm in {:.3} s", t.elapsed().as_secs_f64());
    for n in &back.notices {
        eprintln!("  notice: {n}");
    }
    compare(".audfrm", s, &back.session);

    let x = dir.join(format!("{stem}.sesx"));
    let t = Instant::now();
    let rep = af2_interop::sesx_out::export(s, &x).expect("save sesx");
    eprintln!("  saved .sesx in {:.3} s: {rep:?}", t.elapsed().as_secs_f64());
    let t = Instant::now();
    let back = af2_interop::import(&x).expect("open sesx");
    eprintln!("  reopened .sesx in {:.3} s", t.elapsed().as_secs_f64());
    for n in &back.notices {
        eprintln!("  notice: {n}");
    }
    compare(".sesx", s, &back.session);
}
