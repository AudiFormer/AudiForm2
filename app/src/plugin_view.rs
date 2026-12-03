// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! How plug-ins are offered in menus, apart from the scan itself: copies
//! of plug-ins also installed in a preferred format (CLAP over VST3 over
//! VST2; hidden unless the user asks for all), the instrument categories (worked out from each plug-in, or
//! the user's own), saved in `plugin_view.json` in the profile.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use af2_vst3::Found;

use crate::state::data_dir;

/// The settings saved in `plugin_view.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewPrefs {
    /// Menus list a plug-in's every format even when a preferred one is
    /// installed (VST2 next to VST3, VST3 next to CLAP).
    pub show_vst2_twins: bool,
    /// Instruments the user put in a category of their own: class id
    /// (upper case) to the category's name.
    pub instrument_groups: BTreeMap<String, String>,
}

thread_local! {
    static PREFS: RefCell<Option<ViewPrefs>> = const { RefCell::new(None) };
}

fn path() -> std::path::PathBuf {
    data_dir().join("plugin_view.json")
}

/// The settings (read from the profile the first time).
pub fn prefs() -> ViewPrefs {
    PREFS.with(|p| {
        p.borrow_mut()
            .get_or_insert_with(|| {
                std::fs::read_to_string(path())
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default()
            })
            .clone()
    })
}

/// Changes the settings and saves them.
pub fn edit(f: impl FnOnce(&mut ViewPrefs)) {
    let mut p = prefs();
    f(&mut p);
    if let Ok(text) = serde_json::to_string_pretty(&p) {
        let _ = std::fs::write(path(), text);
    }
    PREFS.with(|x| *x.borrow_mut() = Some(p));
}

/// Forgets the settings read, so the next use reads the file again.
#[cfg(test)]
pub fn reload() {
    PREFS.with(|x| *x.borrow_mut() = None);
}

// ------------------------------------------------------------ VST2 twins

/// Words in a plug-in's file or display name that say how it was built,
/// not what it is.
const BUILD_WORDS: &[&str] = &[
    "x64", "x86", "x32", "64", "32", "64bit", "32bit", "bit", "win64", "win32", "amd64", "vst",
    "vst2", "vst3", "vsti", "vst24",
];

/// Words after a maker's name that are only its company form.
const COMPANY_WORDS: &[&str] = &[
    "inc",
    "ltd",
    "llc",
    "gmbh",
    "co",
    "corp",
    "corporation",
    "limited",
    "sa",
    "bv",
    "ab",
    "oy",
    "srl",
    "sarl",
    "pty",
    "kg",
    "plc",
    "ag",
];

/// Lower-case words of `s`, bracketed parts left out, cut at anything not
/// a letter or digit.
fn words(s: &str) -> Vec<String> {
    let mut plain = String::new();
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            c if c.is_alphanumeric() => plain.extend(c.to_lowercase()),
            _ => plain.push(' '),
        }
    }
    plain.split_whitespace().map(str::to_string).collect()
}

/// A plug-in's name for matching its VST2 and VST3 copies: lower case,
/// no punctuation, no bitness or format words ("Pro-Q 3 (x64)",
/// "pro_q_3_x64" and "Pro-Q 3 VST" are all "proq3").
pub fn norm_name(name: &str) -> String {
    words(name)
        .into_iter()
        .filter(|w| !BUILD_WORDS.contains(&w.as_str()))
        .collect()
}

/// A maker's name for matching: lower case, no punctuation, no company
/// form ("Native Instruments GmbH" is "nativeinstruments").
pub fn norm_maker(maker: &str) -> String {
    words(maker)
        .into_iter()
        .filter(|w| !COMPANY_WORDS.contains(&w.as_str()))
        .collect()
}

/// Two makers' normalised names are the same company ("fabfilter" and
/// "fabfiltersoftwareinstruments").
fn same_maker(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a.starts_with(b) || b.starts_with(a))
}

/// A format's place in the order menus prefer: CLAP, then VST3, then
/// VST2.
fn rank(f: &Found) -> u8 {
    if f.is_clap() {
        0
    } else if f.is_vst2() {
        2
    } else {
        1
    }
}

/// The copy of a plug-in menus offer in its place: its name and format.
#[derive(Debug, Clone, PartialEq)]
pub struct Twin {
    pub name: String,
    pub format: &'static str,
}

/// Plug-ins also installed in a format menus prefer (CLAP over VST3 over
/// VST2): the class id (upper case) to the preferred copy. A pair is the
/// same normalised name, the same kind (effect or instrument) and the
/// same maker; only a VST2 that names no maker pairs with the one VST3 of
/// its name. CLAP copies pair by maker only (no guessing).
pub fn twins<'a>(plugins: impl IntoIterator<Item = &'a Found>) -> HashMap<String, Twin> {
    let all: Vec<&Found> = plugins.into_iter().collect();
    let mut by_name: HashMap<String, Vec<&Found>> = HashMap::new();
    for f in all.iter().filter(|f| rank(f) < 2) {
        let n = norm_name(&f.info.name);
        if !n.is_empty() {
            by_name.entry(n).or_default().push(f);
        }
    }
    let mut out = HashMap::new();
    for f in all.iter().filter(|f| rank(f) > 0) {
        let Some(cands) = by_name.get(&norm_name(&f.info.name)) else {
            continue;
        };
        let cands: Vec<&Found> = cands
            .iter()
            .filter(|c| c.info.instrument == f.info.instrument && rank(c) < rank(f))
            .copied()
            .collect();
        let maker = norm_maker(&f.info.vendor);
        let mut twin = cands
            .iter()
            .filter(|c| same_maker(&maker, &norm_maker(&c.info.vendor)))
            .min_by_key(|c| rank(c))
            .copied();
        if twin.is_none() && maker.is_empty() && f.is_vst2() {
            let vst3: Vec<&Found> = cands.iter().filter(|c| rank(c) == 1).copied().collect();
            twin = (vst3.len() == 1).then(|| vst3[0]);
        }
        if let Some(t) = twin {
            out.insert(
                f.info.cid.to_ascii_uppercase(),
                Twin {
                    name: t.info.name.clone(),
                    format: t.format_name(),
                },
            );
        }
    }
    out
}

/// [`twins`] by name only: the hidden copy's class id to the offered
/// copy's name.
#[cfg(test)]
pub fn vst2_twins<'a>(plugins: impl IntoIterator<Item = &'a Found>) -> HashMap<String, String> {
    twins(plugins)
        .into_iter()
        .map(|(k, t)| (k, t.name))
        .collect()
}

/// The class ids (upper case) menus leave out as copies of plug-ins in a
/// preferred format, by the user's setting (none when they asked for
/// every format).
pub fn hidden_in_menus<'a>(plugins: impl IntoIterator<Item = &'a Found>) -> HashSet<String> {
    if prefs().show_vst2_twins {
        return HashSet::new();
    }
    twins(plugins).into_keys().collect()
}

// ------------------------------------------------------------ instrument categories

/// The plug-in instrument categories worked out from plug-ins, in menu
/// order.
pub const AUTO_GROUPS: [&str; 5] = ["Synths", "Drums", "Pianos and Keys", "Samplers", "Other"];

/// The category an instrument goes in by itself: from its VST3
/// sub-categories (`Instrument|Drum`, `Instrument|Piano`,
/// `Instrument|Sampler`, `Instrument|Synth`), helped by its name (VST2
/// plug-ins all say "Synth").
pub fn auto_group(f: &Found) -> &'static str {
    let sub = f.info.sub_categories.to_lowercase();
    let name = f.info.name.to_lowercase();
    let has = |s: &str, w: &[&str]| w.iter().any(|x| s.contains(x));
    if has(&sub, &["drum"]) || has(&name, &["drum", "beat", "808", "909", "percussion"]) {
        "Drums"
    } else if has(&sub, &["piano"])
        || has(
            &name,
            &["piano", "rhodes", "organ", "wurli", "clavinet", "e-keys"],
        )
    {
        "Pianos and Keys"
    } else if has(&sub, &["sampler"]) || has(&name, &["sampler", "kontakt", "sfz"]) {
        "Samplers"
    } else if has(&sub, &["synth"]) {
        "Synths"
    } else {
        "Other"
    }
}

/// The user's category for an instrument, if they gave it one.
pub fn user_group(p: &ViewPrefs, cid: &str) -> Option<String> {
    p.instrument_groups.get(&cid.to_ascii_uppercase()).cloned()
}

/// The category an instrument is listed under.
pub fn instrument_group(p: &ViewPrefs, f: &Found) -> String {
    user_group(p, &f.info.cid).unwrap_or_else(|| auto_group(f).to_string())
}

/// Puts an instrument in category `group`, or (None, or a blank name) back
/// in the one worked out for it. Saved at once.
pub fn set_instrument_group(cid: &str, group: Option<&str>) {
    let key = cid.to_ascii_uppercase();
    let group = group
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(str::to_string);
    edit(|p| match group {
        Some(g) => {
            p.instrument_groups.insert(key, g);
        }
        None => {
            p.instrument_groups.remove(&key);
        }
    });
}

/// The user's own categories (names they typed), sorted.
pub fn user_groups(p: &ViewPrefs) -> Vec<String> {
    let mut v: Vec<String> = p
        .instrument_groups
        .values()
        .filter(|g| !AUTO_GROUPS.contains(&g.as_str()))
        .cloned()
        .collect();
    v.sort_by_key(|g| g.to_lowercase());
    v.dedup();
    v
}

/// Every category in menu order: the user's own first, then the ones
/// worked out.
pub fn all_groups(p: &ViewPrefs) -> Vec<String> {
    let mut v = user_groups(p);
    v.extend(AUTO_GROUPS.iter().map(|s| s.to_string()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_vst3::protocol::ClassInfo;

    fn clap(cid: &str, name: &str, vendor: &str, inst: bool) -> Found {
        let mut f = plug(cid, name, vendor, false, inst);
        f.info.format = "CLAP".into();
        f
    }

    #[test]
    fn clap_comes_before_vst3_and_vst2_by_maker_only() {
        let list = vec![
            clap("SC", "Surge XT", "Surge Synth Team", true),
            plug("S3", "Surge XT", "Surge Synth Team", false, true),
            plug("S2", "Surge XT (x64)", "Surge Synth Team", true, true),
            // A VST2 naming no maker: kept, since a CLAP pairs by maker.
            clap("VC", "Vintage Verb", "Valhalla DSP", false),
            plug("V2", "VintageVerb", "", true, false),
            // Same name, another maker's CLAP: kept.
            clap("OC", "Compressor", "Other", false),
            plug("O3", "Compressor", "Big Maker", false, false),
        ];
        let t = twins(&list);
        let s3 = t.get("S3").unwrap();
        assert_eq!((s3.name.as_str(), s3.format), ("Surge XT", "CLAP"));
        assert_eq!(
            t.get("S2").unwrap().format,
            "CLAP",
            "the VST2 points at the CLAP"
        );
        for k in ["SC", "VC", "V2", "OC", "O3"] {
            assert!(!t.contains_key(k), "{k} stays");
        }
        assert_eq!(t.len(), 2);
    }

    fn plug(cid: &str, name: &str, vendor: &str, vst2: bool, inst: bool) -> Found {
        Found {
            bundle: format!("{name}.vst3").into(),
            info: ClassInfo {
                cid: cid.into(),
                name: name.into(),
                vendor: vendor.into(),
                sub_categories: if inst { "Instrument|Synth" } else { "Fx|EQ" }.into(),
                instrument: inst,
                format: if vst2 { "VST2".into() } else { String::new() },
                ..Default::default()
            },
        }
    }

    #[test]
    fn names_lose_bitness_format_and_punctuation() {
        for n in [
            "Pro-Q 3",
            "Pro-Q 3 (x64)",
            "pro_q_3_x64",
            "Pro-Q 3 VST",
            "PRO-Q 3 64-bit",
        ] {
            assert_eq!(norm_name(n), "proq3", "{n}");
        }
        assert_eq!(norm_name("Serum_x64"), "serum");
        assert_eq!(norm_name("Kontakt 7"), "kontakt7");
        assert_ne!(norm_name("Kontakt 7"), norm_name("Kontakt 6"));
        assert_eq!(norm_maker("Native Instruments GmbH"), "nativeinstruments");
        assert_eq!(norm_maker("Xfer Records"), "xferrecords");
    }

    #[test]
    fn a_vst2_with_a_vst3_copy_is_a_twin_and_others_are_not() {
        let list = vec![
            plug("A3", "Pro-Q 3", "FabFilter", false, false),
            plug(
                "A2",
                "Pro-Q 3 x64",
                "FabFilter Software Instruments",
                true,
                false,
            ),
            plug("B3", "Serum", "Xfer Records", false, true),
            plug("B2", "Serum_x64", "Xfer Records", true, true),
            // Same name, another maker: kept.
            plug("C2", "Compressor", "Someone Else", true, false),
            plug("C3", "Compressor", "Big Maker", false, false),
            // Same maker and name, but the VST2 is an instrument.
            plug("D3", "Thing", "Maker", false, false),
            plug("D2", "Thing", "Maker", true, true),
            // A VST2 alone.
            plug("E2", "Old Delay", "Maker", true, false),
            // No maker named: one VST3 by that name is enough.
            plug("F3", "Vintage Verb", "Valhalla DSP", false, false),
            plug("F2", "VintageVerb (x64)", "", true, false),
        ];
        let t = vst2_twins(&list);
        assert_eq!(t.get("A2").map(String::as_str), Some("Pro-Q 3"));
        assert_eq!(t.get("B2").map(String::as_str), Some("Serum"));
        assert_eq!(t.get("F2").map(String::as_str), Some("Vintage Verb"));
        for k in ["C2", "D2", "E2", "A3", "B3"] {
            assert!(!t.contains_key(k), "{k} is not a hidden twin");
        }
        assert_eq!(t.len(), 3);
    }

    #[test]
    fn instruments_fall_in_categories_by_kind_and_name() {
        let mut f = plug("1", "Dexed", "Digital Suburban", false, true);
        assert_eq!(auto_group(&f), "Synths");
        f.info.sub_categories = "Instrument|Drum".into();
        assert_eq!(auto_group(&f), "Drums");
        f.info.sub_categories = "Instrument|Synth|Sampler".into();
        assert_eq!(auto_group(&f), "Samplers");
        f.info.sub_categories = "Instrument|Piano".into();
        assert_eq!(auto_group(&f), "Pianos and Keys");
        // VST2s all say Synth: the name helps.
        let g = plug("2", "Addictive Drums 2", "XLN Audio", true, true);
        assert_eq!(auto_group(&g), "Drums");
        let g = plug("3", "Pianoteq 8", "Modartt", true, true);
        assert_eq!(auto_group(&g), "Pianos and Keys");
        let mut g = plug("4", "Mystery", "X", false, true);
        g.info.sub_categories = "Instrument".into();
        assert_eq!(auto_group(&g), "Other");
    }

    #[test]
    fn a_users_category_is_kept_in_the_profile() {
        crate::feature_tests::with_data_file("plugin_view.json", || {
            let _ = std::fs::remove_file(path());
            reload();
            let f = plug("abcd", "Dexed", "Digital Suburban", false, true);
            assert_eq!(instrument_group(&prefs(), &f), "Synths");
            set_instrument_group("abcd", Some("  My FM  "));
            edit(|p| p.show_vst2_twins = true);
            // Read back from the file.
            reload();
            let p = prefs();
            assert_eq!(instrument_group(&p, &f), "My FM");
            assert!(p.show_vst2_twins);
            assert_eq!(user_groups(&p), vec!["My FM".to_string()]);
            assert_eq!(all_groups(&p)[0], "My FM");
            // Showing both: nothing hidden.
            let list = [
                plug("A3", "Serum", "Xfer", false, true),
                plug("A2", "Serum", "Xfer", true, true),
            ];
            assert!(hidden_in_menus(&list).is_empty());
            edit(|p| p.show_vst2_twins = false);
            assert!(hidden_in_menus(&list).contains("A2"));
            // Back to automatic.
            set_instrument_group("ABCD", None);
            reload();
            assert_eq!(instrument_group(&prefs(), &f), "Synths");
            reload();
        });
    }
}
