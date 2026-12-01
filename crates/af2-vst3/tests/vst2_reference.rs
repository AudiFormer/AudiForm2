// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Every VST 2 value AudiForm 2 uses (`src/vst2.rs`) is the same in one of
//! the two open-source clean-room headers kept in `vst2-reference/`
//! (VeSTige from LMMS, FST from IEM), so each one is traceable to a public
//! source and none to Steinberg's SDK. See `vst2-reference/README.md`.

use std::collections::HashMap;

const OURS: &str = include_str!("../src/vst2.rs");
const VESTIGE: &str = include_str!("../vst2-reference/vestige-aeffectx.h");
const FST: &str = include_str!("../vst2-reference/fst.h");

/// "1 << 9", "0x56737450", "12", CCONST( 'V', 's', 't', 'P' ).
fn value(expr: &str) -> Option<i64> {
    let e = expr.trim();
    if let Some(rest) = e.strip_prefix("CCONST") {
        let chars: Vec<u8> = rest
            .split('\'')
            .skip(1)
            .step_by(2)
            .filter_map(|c| c.bytes().next())
            .collect();
        if chars.len() == 4 {
            return Some(i64::from(i32::from_be_bytes([
                chars[0], chars[1], chars[2], chars[3],
            ])));
        }
        return None;
    }
    let e = e.trim_matches(|c| c == '(' || c == ')').trim();
    if let Some((a, b)) = e.split_once("<<") {
        return Some(value(a)? << value(b)?);
    }
    if let Some(h) = e.strip_prefix("0x") {
        return i64::from_str_radix(h, 16).ok();
    }
    e.parse().ok()
}

/// VeSTige: `constexpr int name = value;`.
fn vestige() -> HashMap<String, i64> {
    let mut m = HashMap::new();
    for line in VESTIGE.lines() {
        let Some(rest) = line.trim().strip_prefix("constexpr int ") else {
            continue;
        };
        let Some((name, v)) = rest.split_once('=') else {
            continue;
        };
        let v = v.split(';').next().unwrap_or("");
        if let Some(v) = value(v) {
            m.insert(name.trim().to_string(), v);
        }
    }
    m
}

/// FST: `FST_EFFECT_OPCODE(Name, 12)` and its kin, under the names its
/// macros give them (`effName`, `audioMasterName`, `kVstName`...).
fn fst() -> HashMap<String, i64> {
    let kinds: &[(&str, &str, bool)] = &[
        ("FST_HOST_OPCODE", "audioMaster", false),
        ("FST_EFFECT_OPCODE", "eff", false),
        ("FST_EFFECT_CATEGORY", "kPlugCateg", false),
        ("FST_EFFECT_FLAG", "effFlags", true),
        ("FST_CONSTANT", "kVst", false),
        ("FST_FLAG", "kVst", true),
        ("FST_CONST", "k", false),
    ];
    let mut m = HashMap::new();
    for line in FST.lines() {
        let t = line.trim().trim_start_matches("const int ");
        for &(mac, prefix, shift) in kinds {
            let Some(rest) = t.strip_prefix(mac) else {
                continue;
            };
            let rest = rest.strip_prefix("_EXPERIMENTAL").unwrap_or(rest);
            let Some(args) = rest.strip_prefix('(').and_then(|r| r.split(')').next()) else {
                continue;
            };
            let Some((name, v)) = args.split_once(',') else {
                continue;
            };
            if let Some(v) = value(v) {
                let v = if shift { 1 << v } else { v };
                m.insert(format!("{prefix}{}", name.trim()), v);
            }
            break;
        }
    }
    m
}

/// SET_PROGRAM -> SetProgram (IO stays upper case, as the headers write it).
fn camel(s: &str) -> String {
    s.split('_')
        .map(|w| {
            if w == "IO" {
                return w.to_string();
            }
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_string() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect()
}

/// Our constants, read from the `eff`, `am`, `flags`, `category` and
/// `time` modules: (our name, the references' name, value).
fn ours() -> Vec<(String, String, i64)> {
    let modules = [
        ("eff", "eff"),
        ("am", "audioMaster"),
        ("flags", "effFlags"),
        ("category", "kPlugCateg"),
        ("time", "kVst"),
    ];
    let mut out = Vec::new();
    let mut module: Option<&str> = None;
    for line in OURS.lines() {
        let t = line.trim();
        if let Some(m) = t.strip_prefix("pub mod ").and_then(|r| r.strip_suffix(" {")) {
            module = modules.iter().find(|x| x.0 == m).map(|x| x.1);
            continue;
        }
        if t == "}" {
            module = None;
            continue;
        }
        let Some(prefix) = module else {
            continue;
        };
        let Some(rest) = t.strip_prefix("pub const ") else {
            continue;
        };
        let (name, rest) = rest.split_once(':').unwrap();
        let v = value(rest.split('=').nth(1).unwrap().trim_end_matches(';')).unwrap();
        let reference = match (prefix, name) {
            // FST's own name for it.
            ("kPlugCateg", "SURROUND_FX") => "kPlugSurroundFx".to_string(),
            _ => format!("{prefix}{}", camel(name)),
        };
        out.push((name.to_string(), reference, v));
    }
    out
}

#[test]
fn every_vst2_value_we_use_is_in_vestige_or_fst() {
    let (v, f) = (vestige(), fst());
    assert!(v.len() > 100 && f.len() > 100, "headers read: {} {}", v.len(), f.len());
    let ours = ours();
    assert!(ours.len() >= 60, "our constants read: {}", ours.len());
    let mut missing = Vec::new();
    for (name, reference, val) in &ours {
        let found = [v.get(reference), f.get(reference)];
        // Where a header gives a value, it agrees with ours.
        for x in found.iter().flatten() {
            assert_eq!(**x, *val, "{name} ({reference}) differs from a reference");
        }
        if found.iter().flatten().next().is_none() {
            missing.push(format!("{name} = {val} ({reference})"));
        }
    }
    assert!(missing.is_empty(), "not in VeSTige or FST: {missing:?}");
}

#[test]
fn the_magic_event_type_and_version_match_the_references() {
    let (v, f) = (vestige(), fst());
    let magic = i64::from(af2_vst3::vst2::MAGIC);
    assert_eq!(v["kEffectMagic"], magic);
    assert_eq!(f["kEffectMagic"], magic);
    let midi = i64::from(af2_vst3::vst2::MIDI_TYPE);
    assert_eq!(v["kVstMidiType"], midi);
    assert_eq!(f["kVstMidiType"], midi);
    // The version a host answers: FST documents audioMasterVersion as
    // "return 2400".
    assert!(FST
        .lines()
        .any(|l| l.contains("HOST_OPCODE(Version") && l.contains("2400")));
    assert_eq!(af2_vst3::vst2::HOST_VERSION, 2400);
}

#[test]
fn the_parsed_constants_are_the_ones_the_code_uses() {
    // Reading src/vst2.rs gives the compiled values.
    use af2_vst3::vst2::{am, category, eff, flags, time};
    let ours: HashMap<String, i64> = ours().into_iter().map(|(n, _, v)| (n, v)).collect();
    assert_eq!(ours["EDIT_OPEN"], i64::from(eff::EDIT_OPEN));
    assert_eq!(ours["START_PROCESS"], i64::from(eff::START_PROCESS));
    assert_eq!(ours["BEGIN_EDIT"], i64::from(am::BEGIN_EDIT));
    assert_eq!(ours["CAN_DOUBLE_REPLACING"], i64::from(flags::CAN_DOUBLE_REPLACING));
    assert_eq!(ours["SHELL"], category::SHELL as i64);
    assert_eq!(ours["TEMPO_VALID"], i64::from(time::TEMPO_VALID));
}
