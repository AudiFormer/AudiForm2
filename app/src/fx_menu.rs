// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Effects menu's category submenus, named as long-time editors name
//! them, and which of our effects goes in each.

use af2_dsp::Effect;

/// One entry in a category submenu.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A built-in effect (`af2-dsp`).
    Builtin(Effect),
    /// A ported Audiform effect (`af2-fx`): (id, name).
    Fx(String, String),
    /// AI Stem Separation, in its own tab.
    Stems,
    /// Spatialize to Surround, in its own window.
    Spatialize,
    /// A Diagnostics scan, in the Diagnostics panel.
    Diagnose(crate::diagnostics::Kind),
    /// A plug-in, VST3 or native: (id, name). Only among Favorite
    /// Effects; the menu lists plug-ins under VST 3 and Native (Rust).
    Plugin(String, String),
}

impl Item {
    pub fn name(&self) -> String {
        match self {
            Item::Builtin(e) => e.name().to_string(),
            Item::Fx(_, n) => n.clone(),
            Item::Stems => "AI Stem Separation...".to_string(),
            Item::Spatialize => "Spatialize to Surround...".to_string(),
            Item::Diagnose(k) => k.name().to_string(),
            Item::Plugin(_, n) => n.clone(),
        }
    }

    /// What Favorite Effects keeps it as (with its name).
    pub fn key(&self) -> String {
        match self {
            Item::Builtin(e) => format!("dsp:{}", e.id()),
            Item::Fx(id, _) | Item::Plugin(id, _) => id.clone(),
            Item::Stems => "af2:stems".into(),
            Item::Spatialize => "af2:spatialize".into(),
            Item::Diagnose(k) => format!("diag:{}", k.name()),
        }
    }

    /// The item kept as `key`; None for one no longer offered.
    pub fn from_key(key: &str, name: &str) -> Option<Item> {
        if let Some(id) = key.strip_prefix("dsp:") {
            return Effect::from_id(id).map(Item::Builtin);
        }
        if let Some(k) = key.strip_prefix("diag:") {
            return crate::diagnostics::Kind::ALL
                .into_iter()
                .find(|x| x.name() == k)
                .map(Item::Diagnose);
        }
        if key.starts_with(af2_vst3::PREFIX) || af2_core::plugin::is_native(key) {
            return Some(Item::Plugin(key.to_string(), name.to_string()));
        }
        match key {
            "af2:stems" => Some(Item::Stems),
            "af2:spatialize" => Some(Item::Spatialize),
            _ => af2_fx::info(key).map(|i| Item::Fx(key.to_string(), i.name.to_string())),
        }
    }
}

pub const CATEGORIES: [&str; 10] = [
    "Amplitude and Compression",
    "Delay and Echo",
    "Diagnostics",
    "Filter and EQ",
    "Modulation",
    "Noise Reduction / Restoration",
    "Reverb",
    "Special",
    "Stereo Imagery",
    "Time and Pitch",
];

/// The effects with their own items at the top of the menu.
pub const TOP_LEVEL: [Effect; 6] = [
    Effect::Invert,
    Effect::Reverse,
    Effect::Silence,
    Effect::FadeIn,
    Effect::FadeOut,
    Effect::MatchLoudness,
];

/// Built-in effects kept for the sessions that use them but no longer
/// offered: the Reverb and Stereo Width, whose places are taken by
/// Audiform's Reverb (`af.reverb`) and Stereo Width (`af.stereo_width`); the Echo, whose place is taken by Delay and Echo (`af.echo`),
/// and the 3-Band EQ, whose place is taken by Band EQ (`af.band_eq`).
/// Compressor, Limiter, Noise Gate, De-Esser and Amplify give their places
/// to Audiform's Dynamics, Limiter, Breath Gate, De-Esser and Gain.
/// High-Pass, Low-Pass, Notch, Hum Remover and Remove DC Offset give
/// theirs to Audiform's Precision Filter, Notch Filter, Hum Cut and DC
/// Offset Fix, and Noise Reduction to the Noise Reducer.
pub const RETIRED: [Effect; 15] = [
    Effect::NoiseReduction,
    Effect::Echo,
    Effect::ParametricEq,
    Effect::Compressor,
    Effect::Limiter,
    Effect::NoiseGate,
    Effect::DeEsser,
    Effect::Amplify,
    Effect::Reverb,
    Effect::StereoWidth,
    Effect::HighPass,
    Effect::LowPass,
    Effect::Notch,
    Effect::HumRemover,
    Effect::DcOffset,
];

/// Audiform effects kept for the sessions that use them but not offered
/// in the menus or the rack: the Studio Reverb and the Convolution
/// Reverb (the Reverb's Studio and Impulse Response tabs), and Phase
/// Rotate and the Center Remover (retired in Audiform too: Phase Curve
/// and the Center Channel Extractor do what they did), and the Hiss
/// Reducer (the Noise Reducer with a range).
pub const HIDDEN_FX: &[&str] = &[
    "af.studio_reverb",
    "af.convolution_reverb",
    "af.phase_rotate",
    "af.center_remover",
    af2_fx::effects::restore::HISS,
];

/// Where a built-in effect goes.
fn builtin_category(e: Effect) -> Option<&'static str> {
    use Effect as E;
    if RETIRED.contains(&e) {
        return None;
    }
    Some(match e {
        E::Amplify
        | E::Normalize
        | E::GainEnvelope
        | E::Compressor
        | E::Limiter
        | E::NoiseGate
        | E::DeEsser => "Amplitude and Compression",
        E::Echo => "Delay and Echo",
        E::ParametricEq | E::HighPass | E::LowPass | E::Notch => "Filter and EQ",
        E::NoiseReduction | E::HumRemover | E::DcOffset => {
            "Noise Reduction / Restoration"
        }
        E::Reverb => "Reverb",
        E::StereoWidth => "Stereo Imagery",
        E::Speed => "Time and Pitch",
        // Functions with their own menu items, not effects.
        E::Invert
        | E::Reverse
        | E::Silence
        | E::MatchLoudness
        | E::FadeIn
        | E::FadeOut => return None,
    })
}

/// Where an Audiform effect goes, by the category it was filed under
/// (Delay and Echo by name: it is filed with the reverbs).
fn fx_category(id: &str, category: &str) -> &'static str {
    if id == af2_fx::effects::echo::ID {
        return "Delay and Echo";
    }
    match category {
        "Amplitude" | "Dynamics" => "Amplitude and Compression",
        "Delay and Reverb" | "Reverb" => "Reverb",
        "Delay" | "Echo" => "Delay and Echo",
        "Modulation" => "Modulation",
        "Stereo" => "Stereo Imagery",
        "Filter" | "EQ" => "Filter and EQ",
        "Restoration" => "Noise Reduction / Restoration",
        "Time" | "Pitch" => "Time and Pitch",
        _ => "Special",
    }
}

/// Each category and what is in it, in menu order.
pub fn categories() -> Vec<(&'static str, Vec<Item>)> {
    let mut out: Vec<(&'static str, Vec<Item>)> =
        CATEGORIES.iter().map(|c| (*c, Vec::new())).collect();
    let mut put = |cat: &str, item: Item| {
        if let Some((_, v)) = out.iter_mut().find(|(c, _)| *c == cat) {
            v.push(item);
        }
    };
    for e in Effect::all() {
        if let Some(cat) = builtin_category(e) {
            put(cat, Item::Builtin(e));
        }
    }
    for info in af2_fx::registry() {
        if HIDDEN_FX.contains(&info.id) {
            continue;
        }
        put(
            fx_category(info.id, info.category),
            Item::Fx(info.id.to_string(), info.name.to_string()),
        );
    }
    put("Special", Item::Stems);
    put("Stereo Imagery", Item::Spatialize);
    for k in crate::diagnostics::Kind::ALL {
        put(if k.repairs() { "Noise Reduction / Restoration" } else { "Diagnostics" }, Item::Diagnose(k));
    }
    out
}

/// Whether an item can sit in a rack (run live). Stems, Spatialize, the
/// Diagnostics scans and offline built-ins work on the selection only.
pub fn runs_live(item: &Item) -> bool {
    match item {
        Item::Builtin(e) => e.realtime(),
        Item::Fx(..) | Item::Plugin(..) => true,
        Item::Stems | Item::Spatialize | Item::Diagnose(_) => false,
    }
}

/// The one effect list, drawn the same in the Effects menu and in every
/// Add Effect menu (rack, mixer strip, track header, Inspector): the
/// categories, then CLAP, VST3 and VST2, then Native (Rust), then the
/// Plug-In Manager. `live` is for a rack: what cannot run live stays in
/// its place, greyed out, and the live built-ins the Effects menu keeps at
/// its top level (Invert...) join Special.
pub fn effect_list(ui: &mut egui::Ui, live: bool) -> Option<Item> {
    use crate::i18n::tr;
    let mut picked = None;
    // The search box: typing lists every effect and plug-in whose name,
    // maker or category has the words, in place of the categories.
    let key = egui::Id::new(("af2-fx-search", live));
    let mut q: String = ui.data_mut(|d| d.get_temp(key).unwrap_or_default());
    let r = ui.add(
        egui::TextEdit::singleline(&mut q)
            .hint_text(tr("Search effects and plug-ins"))
            .desired_width(230.0),
    );
    if ui.memory(|m| m.focused().is_none()) {
        r.request_focus();
    }
    if r.changed() {
        ui.data_mut(|d| d.insert_temp(key, q.clone()));
    }
    let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
    if !words.is_empty() {
        let hits = search(&words, live);
        if hits.is_empty() {
            ui.label(tr("Nothing matches."));
        }
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            for (item, label, ok) in hits {
                let r = ui
                    .add_enabled(ok, egui::Button::new(label))
                    .on_disabled_hover_text(tr(
                        "Works on the selection only; it can't run in a rack. Use it from the Effects menu.",
                    ));
                if r.clicked() {
                    picked = Some(item);
                    ui.data_mut(|d| d.remove::<String>(key));
                    ui.close_menu();
                }
            }
        });
        return picked;
    }
    ui.separator();
    for (cat, mut items) in categories() {
        if live && cat == "Special" {
            items.extend(
                TOP_LEVEL
                    .iter()
                    .filter(|e| e.realtime())
                    .map(|e| Item::Builtin(*e)),
            );
        }
        if items.is_empty() {
            ui.add_enabled_ui(false, |ui| {
                ui.menu_button(tr(cat), |_| {})
                    .response
                    .on_disabled_hover_text(tr("Nothing here yet"));
            });
            continue;
        }
        ui.menu_button(tr(cat), |ui| {
            for item in items {
                let ok = !live || runs_live(&item);
                let r = ui
                    .add_enabled(ok, egui::Button::new(tr(&item.name())))
                    .on_disabled_hover_text(tr(
                        "Works on the selection only; it can't run in a rack. Use it from the Effects menu.",
                    ));
                if r.clicked() {
                    picked = Some(item);
                    ui.close_menu();
                }
            }
            if cat == crate::voice_denoise::CATEGORY {
                // Voice Denoise, once downloaded (the Demix panel's Denoise
                // tab offers the download).
                use crate::voice_denoise as vd;
                if let Some(id) = vd::installed() {
                    if ui.button(tr(vd::NAME)).clicked() {
                        picked = Some(Item::Plugin(id, vd::NAME.to_string()));
                        ui.close_menu();
                    }
                }
            }
        });
    }
    ui.separator();
    ui.menu_button(tr("CLAP, VST3 and VST2"), |ui| {
        if let Some(id) = crate::plugins::picker_items(ui) {
            let name = crate::plugins::name(&id);
            picked = Some(Item::Plugin(id, name));
        }
    });
    ui.menu_button(tr(crate::native_plugins::MENU), |ui| {
        if let Some(id) = crate::native_plugins::picker_items(ui) {
            let name = crate::plugins::name(&id);
            picked = Some(Item::Plugin(id, name));
        }
    });
    if ui.button(tr("Audio Plug-In Manager...")).clicked() {
        crate::plugins::open_manager();
        ui.close_menu();
    }
    picked
}

/// What the search finds for `words` (lowercase; every one must match
/// the name, maker or category): (item, its label, whether it can be
/// picked here).
fn search(words: &[String], live: bool) -> Vec<(Item, String, bool)> {
    use crate::i18n::tr;
    let has = |hay: &str| {
        let hay = hay.to_lowercase();
        words.iter().all(|w| hay.contains(w.as_str()))
    };
    let mut out = Vec::new();
    let mut builtins: Vec<(&str, Item)> = categories()
        .into_iter()
        .flat_map(|(cat, items)| items.into_iter().map(move |i| (cat, i)))
        .collect();
    builtins.extend(TOP_LEVEL.iter().map(|e| ("Special", Item::Builtin(*e))));
    for (cat, item) in builtins {
        let name = tr(&item.name()).to_string();
        if has(&format!("{name} {} {} {}", item.name(), tr(cat), cat)) {
            let ok = !live || runs_live(&item);
            out.push((item, name, ok));
        }
    }
    for (id, name, maker, group) in crate::plugins::effect_entries() {
        if has(&format!("{name} {maker} {group} {}", tr(group))) {
            out.push((Item::Plugin(id, name.clone()), format!("{name} ({maker})"), true));
        }
    }
    for (id, name, group) in crate::native_plugins::effect_entries() {
        if has(&format!("{name} {group} {} native", tr(group))) {
            out.push((Item::Plugin(id, name.clone()), name, true));
        }
    }
    out
}

/// The rack id of an item that runs live.
pub fn live_id(item: &Item) -> Option<String> {
    match item {
        Item::Builtin(e) if e.realtime() => Some(e.id().to_string()),
        Item::Fx(id, _) | Item::Plugin(id, _) => Some(id.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_comes_back_from_its_key() {
        let mut all: Vec<Item> = categories().into_iter().flat_map(|(_, v)| v).collect();
        all.extend(TOP_LEVEL.map(Item::Builtin));
        all.push(Item::Plugin(
            format!("{}0123", af2_vst3::PREFIX),
            "Some Plug-In".into(),
        ));
        for item in all {
            assert_eq!(
                Item::from_key(&item.key(), &item.name()),
                Some(item.clone()),
                "{}",
                item.name()
            );
        }
        assert_eq!(Item::from_key("af.no_such_effect", "Gone"), None);
    }

    #[test]
    fn every_effect_has_a_place() {
        let cats = categories();
        let items: Vec<&Item> = cats.iter().flat_map(|(_, v)| v.iter()).collect();
        for e in Effect::all() {
            let offered = items.contains(&&Item::Builtin(e));
            assert!(
                TOP_LEVEL.contains(&e) || offered || RETIRED.contains(&e),
                "{} is in no menu",
                e.name()
            );
            assert!(!(offered && RETIRED.contains(&e)), "{}", e.name());
        }
        for info in af2_fx::registry() {
            let offered = items
                .iter()
                .any(|i| matches!(i, Item::Fx(id, _) if id == info.id));
            assert_eq!(offered, !HIDDEN_FX.contains(&info.id), "{}", info.id);
        }
        assert!(cats
            .iter()
            .any(|(c, v)| *c == "Special" && v.contains(&Item::Stems)));
        // The scans that repair are with the repairs.
        for k in crate::diagnostics::Kind::ALL {
            let at = if k.repairs() { "Noise Reduction / Restoration" } else { "Diagnostics" };
            let (_, v) = cats.iter().find(|(c, _)| *c == at).unwrap();
            assert!(v.contains(&Item::Diagnose(k)), "{}", k.name());
        }
    }

    #[test]
    fn delay_and_echo_is_the_echo_offered() {
        let cats = categories();
        let (_, delays) = cats.iter().find(|(c, _)| *c == "Delay and Echo").unwrap();
        assert_eq!(
            delays,
            &vec![Item::Fx("af.echo".into(), "Delay and Echo".into())]
        );
    }

    #[test]
    fn the_rack_and_the_effects_menu_draw_one_list() {
        // Everything the Effects menu offers is in the rack's list too:
        // live ones pickable, the rest greyed out in the same place.
        for (_, items) in categories() {
            for item in items {
                assert_eq!(
                    live_id(&item).is_some(),
                    runs_live(&item),
                    "{}",
                    item.name()
                );
            }
        }
        let live: std::collections::HashSet<String> = crate::fx::catalog()
            .into_iter()
            .flat_map(|(_, l)| l.into_iter().map(|(id, _)| id))
            .collect();
        let offered: std::collections::HashSet<String> = categories()
            .into_iter()
            .flat_map(|(_, v)| v)
            .chain(TOP_LEVEL.map(Item::Builtin))
            .filter_map(|i| live_id(&i))
            .collect();
        assert_eq!(live, offered);
        for id in ["af2.vst3:0123", "native:x"] {
            assert!(live_id(&Item::Plugin(id.into(), "P".into())).is_some());
        }
    }

    #[test]
    fn the_rack_offers_the_menus_categories() {
        let groups: Vec<String> = crate::fx::catalog().into_iter().map(|(g, _)| g).collect();
        assert!(
            groups.iter().all(|g| CATEGORIES.contains(&g.as_str())),
            "{groups:?}"
        );
        assert!(groups.iter().all(|g| !g.contains("(Audiform)")));
        let amp = crate::fx::catalog()
            .into_iter()
            .find(|(g, _)| g == "Amplitude and Compression")
            .unwrap()
            .1;
        assert!(
            amp.iter().any(|(id, _)| id.starts_with("af.")),
            "Audiform effects sit with the built-in ones"
        );
    }
}
