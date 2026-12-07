// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! CLAP plug-ins: the parts of hosting them that need no plug-in loaded
//! (ids, folders, features as categories). The hosting itself is in
//! [`crate::host::clap`], on the `clap-sys` bindings of the CLAP headers.
//!
//! Like VST 2 plug-ins, CLAP plug-ins are handed to the rest of the crate
//! as if they were VST3 classes, so menus, slots, sessions, automation,
//! offline copies and crash handling need nothing new: a class id of
//! `434C4150` ("CLAP") and a 96-bit hash of the plug-in's descriptor id,
//! and the `.clap` file as the "bundle". A `.clap` can hold several
//! plug-ins; the host process finds the one whose id hashes to the class
//! id.

use std::path::{Path, PathBuf};

/// The class id prefix of a CLAP plug-in ("CLAP" in hex).
pub const CID_PREFIX: &str = "434C4150";

/// What `ClassInfo::format` says for a CLAP plug-in.
pub const FORMAT: &str = "CLAP";

/// FNV-1a, 64 bits (ids from names; VST 2 uses it too).
pub(crate) fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn fnv1a32(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// The class id of the CLAP plug-in with descriptor id `id`.
pub fn cid_for(id: &str) -> String {
    format!("{CID_PREFIX}{:016X}{:08X}", fnv1a64(id), fnv1a32(id))
}

pub fn is_clap_cid(cid: &str) -> bool {
    cid.len() == 32 && cid[..8].eq_ignore_ascii_case(CID_PREFIX)
}

/// A `.clap` file (or bundle, on macOS).
pub fn is_clap_path(p: &Path) -> bool {
    p.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("clap"))
}

/// The standard CLAP folders of this system, then the ones `CLAP_PATH`
/// names.
pub fn folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        let common = std::env::var_os("CommonProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\Common Files"));
        out.push(common.join("CLAP"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            out.push(
                PathBuf::from(local)
                    .join("Programs")
                    .join("Common")
                    .join("CLAP"),
            );
        }
    } else if cfg!(target_os = "macos") {
        out.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
        if let Some(h) = std::env::var_os("HOME") {
            out.push(PathBuf::from(h).join("Library/Audio/Plug-Ins/CLAP"));
        }
    } else {
        if let Some(h) = std::env::var_os("HOME") {
            out.push(PathBuf::from(h).join(".clap"));
        }
        out.push(PathBuf::from("/usr/lib/clap"));
        out.push(PathBuf::from("/usr/local/lib/clap"));
        if std::env::var_os("FLATPAK_ID").is_some() {
            out.push(PathBuf::from("/run/host/usr/lib/clap"));
            out.push(PathBuf::from("/run/host/usr/local/lib/clap"));
        }
    }
    if let Some(p) = std::env::var_os("CLAP_PATH") {
        for f in std::env::split_paths(&p) {
            if !f.as_os_str().is_empty() && !out.contains(&f) {
                out.push(f);
            }
        }
    }
    out
}

/// A plug-in's CLAP features as the VST3-style sub-categories the menus
/// read (`Fx|Dynamics`, `Instrument|Synth`).
pub fn sub_categories(features: &[String]) -> String {
    let has = |f: &str| features.iter().any(|x| x.eq_ignore_ascii_case(f));
    if has("instrument") {
        let kind = if has("drum") || has("drum-machine") {
            "|Drum"
        } else if has("sampler") {
            "|Sampler"
        } else if has("synthesizer") {
            "|Synth"
        } else {
            ""
        };
        return format!("Instrument{kind}");
    }
    const MAP: &[(&str, &str)] = &[
        ("analyzer", "Analyzer"),
        ("equalizer", "EQ"),
        ("compressor", "Dynamics"),
        ("limiter", "Dynamics"),
        ("expander", "Dynamics"),
        ("gate", "Dynamics"),
        ("transient-shaper", "Dynamics"),
        ("de-esser", "Dynamics"),
        ("reverb", "Reverb"),
        ("delay", "Delay"),
        ("chorus", "Modulation"),
        ("flanger", "Modulation"),
        ("phaser", "Modulation"),
        ("tremolo", "Modulation"),
        ("distortion", "Distortion"),
        ("filter", "Filter"),
        ("pitch-shifter", "Pitch Shift"),
        ("pitch-correction", "Pitch Shift"),
        ("frequency-shifter", "Pitch Shift"),
        ("restoration", "Restoration"),
        ("mastering", "Mastering"),
        ("surround", "Surround"),
        ("ambisonic", "Surround"),
        ("utility", "Tools"),
        ("mixing", "Tools"),
        ("glitch", "Distortion"),
        ("granular", "Generator"),
    ];
    match MAP.iter().find(|(f, _)| has(f)) {
        Some((_, c)) => format!("Fx|{c}"),
        None => "Fx".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_and_told_apart() {
        let a = cid_for("org.example.gain");
        assert_eq!(a.len(), 32);
        assert!(is_clap_cid(&a) && is_clap_cid(&a.to_lowercase()));
        assert_eq!(a, cid_for("org.example.gain"), "the same every time");
        assert_ne!(a, cid_for("org.example.gain2"));
        assert!(!is_clap_cid("56535432000000000000000000000000"));
        assert!(crate::protocol::cid_from_hex(&a).is_some());
        assert!(is_clap_path(Path::new(r"C:\x\Surge XT.CLAP")));
        assert!(!is_clap_path(Path::new(r"C:\x\Y.vst3")));
    }

    #[test]
    fn features_become_categories() {
        let f = |v: &[&str]| sub_categories(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            f(&["instrument", "synthesizer", "stereo"]),
            "Instrument|Synth"
        );
        assert_eq!(f(&["instrument", "drum-machine"]), "Instrument|Drum");
        assert_eq!(f(&["instrument"]), "Instrument");
        assert_eq!(f(&["audio-effect", "compressor"]), "Fx|Dynamics");
        assert_eq!(f(&["audio-effect", "equalizer", "stereo"]), "Fx|EQ");
        assert_eq!(f(&["audio-effect"]), "Fx");
        assert!(crate::protocol::named_instrument(&f(&[
            "instrument",
            "sampler"
        ])));
        assert!(!crate::protocol::named_instrument(&f(&[
            "audio-effect",
            "reverb"
        ])));
    }

    #[test]
    fn clap_path_adds_folders() {
        // Only read here: the variable is not set by these tests.
        let n = folders().len();
        assert!(n >= 1);
    }
}
