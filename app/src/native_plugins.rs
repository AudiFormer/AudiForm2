// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Native (Rust) plug-ins in the app (the host is `af2-native`, the SDK
//! `af2-plugin`; see docs/native-plugins.md): the plug-ins folder, the
//! Native (Rust) menus, a slot's device panel and presets, an
//! instrument's window, telling the user about a crash, and reloading
//! plug-ins whose library changed on disk.
//!
//! Native slots are plug-in slots (`af2_core::plugin::is_plugin`) with
//! the same slot data as VST3 ones; `plugins.rs` hands them here where
//! they differ.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::RichText;

use af2_core::plugin::PluginData;
use af2_core::{EffectSlot, TrackId};
use af2_native::stand_in::{self, Resolved};
use af2_native::{manager, Instance, Lib};
use af2_plugin::host::StandsIn;
use af2_vst3::live::Status;
use af2_vst3::protocol::{ClassInfo, ParamInfo};
use af2_vst3::Found;

use crate::i18n::tr;
use crate::state::{data_dir, State};
use crate::theme::{c, Theme};

/// The format name lists and badges show.
pub const FORMAT: &str = "Native";
/// The menus' name for it.
pub const MENU: &str = "Native (Rust)";

#[derive(Default)]
struct Ui {
    /// Instrument windows open (tracks).
    windows: Vec<TrackId>,
    last_poll: Option<Instant>,
    last_disk: Option<Instant>,
    /// Load problems already told about.
    told: Vec<(PathBuf, String)>,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::default());
}

/// Where native plug-ins go: `<profile>/plugins`.
pub fn folder() -> PathBuf {
    af2_native::plugins_folder(&data_dir())
}

/// Loads the plug-ins folder. Called once at start.
pub fn init() {
    let f = folder();
    let _ = std::fs::create_dir_all(&f);
    manager().set_folders(f, std::env::temp_dir().join("af2-native-plugins"));
    manager().refresh();
    UI.with(|u| u.borrow_mut().told = manager().errors());
}

pub fn is_native(effect: &str) -> bool {
    af2_native::is_native(effect)
}

/// A native plug-in's parameters as the generic panel and lanes take
/// them (values 0..1).
pub fn param_infos(lib: &Lib) -> Vec<ParamInfo> {
    lib.info()
        .params
        .iter()
        .map(|p| ParamInfo {
            id: p.id,
            title: p.name.clone(),
            units: p.unit.clone(),
            steps: p.steps.min(i32::MAX as u32) as i32,
            default: p.default_normalized(),
            hidden: p.hidden,
            module: String::new(),
        })
        .collect()
}

/// A loaded native plug-in as the plug-in lists know plug-ins.
pub fn found_lib(lib: &Lib) -> Found {
    let i = lib.info();
    let cat = if i.category.is_empty() {
        "Other"
    } else {
        i.category.as_str()
    };
    Found {
        bundle: lib.path.clone(),
        info: ClassInfo {
            cid: af2_native::effect_id(&i.id),
            name: i.name.clone(),
            vendor: i.vendor.clone(),
            version: i.version.clone(),
            sub_categories: if i.is_instrument() {
                format!("Instrument|{cat}")
            } else {
                format!("Fx|{cat}")
            },
            params: param_infos(lib),
            latency: 0,
            has_editor: false,
            instrument: i.is_instrument(),
            sidechain: false,
            note: None,
            format: FORMAT.into(),
            ara: false,
        },
    }
}

/// The plug-in a native effect id names, when it is loaded.
pub fn found(effect: &str) -> Option<Found> {
    manager().find_effect(effect).map(|l| found_lib(&l))
}

/// A native slot's control `id` at `v` (0..1) as the plug-in words it
/// (None for other slots, or a plug-in not loaded).
pub fn value_text(slot: &EffectSlot, id: u32, v: f64) -> Option<String> {
    if !is_native(&slot.effect) {
        return None;
    }
    let lib = manager().find_effect(&slot.effect)?;
    let p = lib.info().param(id)?;
    Some(lib.loaded.param_text(id, p.plain(v.clamp(0.0, 1.0))))
}

/// A running copy's state for the slot labels and panels.
pub fn status(key: &str) -> Option<Status> {
    let i = manager().get(key)?;
    Some(if i.is_failed() {
        Status::Stopped(i.failure().unwrap_or_default())
    } else {
        Status::Running
    })
}

/// Forgets a running copy: the next build of the mix starts it afresh
/// with its slot's saved settings.
pub fn restart(key: &str) {
    manager().restart(key);
}

fn rate_of(st: &State) -> u32 {
    st.engine.as_ref().map_or(st.session.rate, |e| e.rate)
}

/// A slot's running copy, started if need be.
pub fn instance(st: &State, slot: &EffectSlot) -> Option<Arc<Instance>> {
    manager()
        .get(&slot.plugin_data().inst)
        .or_else(|| manager().live(slot, rate_of(st)))
}

/// Disabled in the Plug-In Manager (it keeps the list for every format).
fn disabled(effect: &str) -> bool {
    af2_vst3::manager().registry().is_disabled(effect)
}

// ------------------------------------------------------------ menus

/// The Native (Rust) menu's inside: effects by group. Returns the effect
/// id picked.
/// Every native effect the menus offer, as (id, name, group), for the
/// effects lists' search.
pub fn effect_entries() -> Vec<(String, String, &'static str)> {
    manager()
        .plugins()
        .iter()
        .filter_map(|l| {
            let i = l.info();
            let id = af2_native::effect_id(&i.id);
            (!i.is_instrument() && !disabled(&id)).then(|| (id, i.name.clone(), crate::plugins::menu_group(&i.category)))
        })
        .collect()
}

pub fn picker_items(ui: &mut egui::Ui) -> Option<String> {
    let mut picked = None;
    let mut tree: BTreeMap<&'static str, Vec<(String, String)>> = BTreeMap::new();
    for l in manager().plugins() {
        let i = l.info();
        let id = af2_native::effect_id(&i.id);
        if i.is_instrument() || disabled(&id) {
            continue;
        }
        tree.entry(crate::plugins::menu_group(&i.category))
            .or_default()
            .push((id, i.name.clone()));
    }
    if tree.is_empty() {
        ui.label(tr("No native plug-ins yet."));
    }
    for (group, mut list) in tree {
        list.sort_by_key(|(_, n)| n.to_lowercase());
        ui.menu_button(tr(group), |ui| {
            for (id, name) in &list {
                if ui.button(name).clicked() {
                    picked = Some(id.clone());
                    ui.close_menu();
                }
            }
        });
    }
    ui.separator();
    folder_buttons(ui);
    picked
}

/// Open Plug-ins Folder and Reload Native Plug-ins, as menu items.
fn folder_buttons(ui: &mut egui::Ui) {
    if ui
        .button(tr("Open Plug-ins Folder"))
        .on_hover_text(folder().display().to_string())
        .clicked()
    {
        open_folder();
        ui.close_menu();
    }
    if ui
        .button(tr("Reload Native Plug-ins"))
        .on_hover_text(tr(
            "Load plug-ins added or rebuilt since; running ones keep their settings",
        ))
        .clicked()
    {
        ask_reload();
        ui.close_menu();
    }
}

pub fn open_folder() {
    let f = folder();
    let _ = std::fs::create_dir_all(&f);
    crate::sessions::reveal_dir(&f);
}

thread_local! {
    static RELOAD_ASKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STAND_INS_MOVED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Asks for a reload with the next tick (from places with no `State`).
pub fn ask_reload() {
    RELOAD_ASKED.with(|r| r.set(true));
}

/// The native instruments for the instrument menu: (effect id, name,
/// maker, kind).
pub fn instruments() -> Vec<(String, String, String, String)> {
    manager()
        .plugins()
        .iter()
        .filter(|l| l.info().is_instrument())
        .map(|l| {
            let i = l.info();
            (
                af2_native::effect_id(&i.id),
                i.name.clone(),
                if i.vendor.is_empty() {
                    "Unknown maker".to_string()
                } else {
                    i.vendor.clone()
                },
                if i.category.is_empty() {
                    "Instrument".to_string()
                } else {
                    i.category.clone()
                },
            )
        })
        .filter(|(id, ..)| !disabled(id))
        .collect()
}

// ------------------------------------------------------------ stand-ins

/// The key of one stand-in pair's switch in `Prefs::stand_ins_off`.
pub fn pair_key(native_id: &str, e: &StandsIn) -> String {
    format!("{native_id}|{}", e.key())
}

/// Whether native plug-in `lib` may stand in for `e`: stand-ins are on,
/// this pair is not turned off, and the plug-in itself is not.
pub fn stand_in_on(prefs: &crate::settings::Prefs, lib: &Lib, e: &StandsIn) -> bool {
    prefs.stand_ins
        && !prefs.stand_ins_off.contains(&pair_key(lib.id(), e))
        && !disabled(&af2_native::effect_id(lib.id()))
}

/// The settings or the plug-ins changed: the next frame reads every slot
/// again (from places with no `State`).
pub fn stand_ins_moved() {
    STAND_INS_MOVED.with(|r| r.set(true));
}

/// Gives every third-party slot whose plug-in has an allowed native
/// stand-in that stand-in, and every stand-in slot whose plug-in is gone
/// or turned off its original back (af2_native::stand_in). Runs before
/// the mix is built, so whatever put the slot there (a session opened in
/// any format, a pack, a preset, a template, the effects menu) is
/// covered. Not an undo step: the slot keeps the original, and saving to
/// another program's format writes it.
pub fn resolve_stand_ins(st: &mut State) -> Resolved {
    let libs = manager().plugins();
    let prefs = &st.prefs;
    let allowed = |l: &Lib, e: &StandsIn| stand_in_on(prefs, l, e);
    let mut r = stand_in::resolve(&mut st.session, &libs, &allowed);
    let f = stand_in::resolve_chain(&mut st.file_chain, &libs, &allowed);
    let m = stand_in::resolve_chain(&mut st.menu_fx, &libs, &allowed);
    r.swapped += f.swapped + m.swapped;
    r.restored += f.restored + m.restored;
    if r.swapped > 0 {
        st.toast(tr!("{0} plug-in slot(s) now run a native stand-in.", r.swapped));
    }
    if r.restored > 0 {
        st.toast(tr!(
            "{0} slot(s) went back to the original plug-in (its native stand-in is missing or turned off).",
            r.restored
        ));
    }
    r
}

/// The stand-in a third-party slot could have now (installed and
/// allowed), with the original as its list names it.
pub fn stand_in_for(st: &State, slot: &EffectSlot) -> Option<(Arc<Lib>, StandsIn)> {
    if !slot.effect.starts_with(af2_core::plugin::PREFIX) {
        return None;
    }
    let d = slot.plugin_data();
    let libs = manager().plugins();
    let allowed = |l: &Lib, e: &StandsIn| stand_in_on(&st.prefs, l, e);
    stand_in::find(&slot.effect, &d.name, &d.vendor, &libs, &allowed)
}

/// How a slot's original is named: its name, else its id.
fn original_label(o: &af2_core::plugin::Original) -> String {
    match (o.name.is_empty(), o.vendor.is_empty()) {
        (false, false) => format!("{} ({})", o.name, o.vendor),
        (false, true) => o.name.clone(),
        _ => crate::plugins::name(&o.effect),
    }
}

/// Puts the original back in stand-in slot `i` of `target` (and keeps it
/// there), or lets the slot take its stand-in again.
pub fn switch_stand_in(st: &mut State, target: u16, i: usize, stand_in: bool) {
    crate::plugins::capture_all(st);
    let before = st.session.clone();
    let Some(s) = crate::rack::chain_of(st, target).and_then(|c| c.get_mut(i)) else {
        return;
    };
    let label = if stand_in {
        let mut d = s.plugin_data();
        if !d.keep_original {
            return;
        }
        d.keep_original = false;
        s.set_plugin_data(&d);
        "Use the Stand-In"
    } else {
        if !s.use_original(true) {
            return;
        }
        "Use the Original"
    };
    if crate::rack::in_file(target) {
        st.session_version += 1;
    } else {
        st.commit_session(label, before);
    }
    st.rebuild_program();
}

/// A slot's stand-in line for its effect window: on a stand-in's slot,
/// what it stands in for and Use the Original; on a third-party slot the
/// user switched back, Use the Stand-In.
pub fn stand_in_row(ui: &mut egui::Ui, st: &mut State, target: u16, i: usize, th: &Theme, slot: &EffectSlot) {
    if let Some(o) = slot.stand_in_original() {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr!("Native stand-in for {0}", original_label(&o)))
                    .size(11.0)
                    .color(c(th.text_dim)),
            )
            .on_hover_text(tr(
                "This native plug-in runs in place of the plug-in the session asked for. Saving to another program's format writes the original back as it was.",
            ));
            if ui
                .small_button(tr("Use the Original"))
                .on_hover_text(tr("Put the original plug-in back in this slot, with its settings as the session had them"))
                .clicked()
            {
                switch_stand_in(st, target, i, false);
            }
        });
        ui.add_space(2.0);
    } else if slot.plugin_data().keep_original {
        if let Some((lib, _)) = stand_in_for(st, slot) {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr!("{0} can stand in for this plug-in.", lib.info().name.clone()))
                        .size(11.0)
                        .color(c(th.text_dim)),
                );
                if ui
                    .small_button(tr("Use the Stand-In"))
                    .on_hover_text(tr("Run the native stand-in in this slot instead, with these settings carried over"))
                    .clicked()
                {
                    switch_stand_in(st, target, i, true);
                }
            });
            ui.add_space(2.0);
        }
    }
}

/// The same switch, as right-click items.
pub fn stand_in_menu(ui: &mut egui::Ui, st: &mut State, target: u16, i: usize, slot: &EffectSlot) {
    if let Some(o) = slot.stand_in_original() {
        ui.separator();
        if ui
            .button(tr("Use the Original"))
            .on_hover_text(tr!("Native stand-in for {0}", original_label(&o)))
            .clicked()
        {
            ui.close_menu();
            switch_stand_in(st, target, i, false);
        }
    } else if slot.plugin_data().keep_original && stand_in_for(st, slot).is_some() {
        ui.separator();
        if ui.button(tr("Use the Stand-In")).clicked() {
            ui.close_menu();
            switch_stand_in(st, target, i, true);
        }
    }
}

/// The Plug-In Manager's stand-in block for native plug-in `lib`: what it
/// stands in for, each with its own switch.
pub fn manager_stand_ins(ui: &mut egui::Ui, st: &mut State, th: &Theme, lib: &Lib) {
    let list = &lib.info().stands_in;
    if list.is_empty() {
        return;
    }
    ui.add_space(4.0);
    for e in list {
        let key = pair_key(lib.id(), e);
        let mut on = !st.prefs.stand_ins_off.contains(&key);
        let r = ui
            .add_enabled(
                st.prefs.stand_ins,
                egui::Checkbox::new(&mut on, tr!("Stands in for {0}", e.label())),
            )
            .on_hover_text(if e.id.is_empty() {
                tr("Matched by name and maker").to_string()
            } else {
                e.id.clone()
            });
        if r.changed() {
            st.prefs.stand_ins_off.retain(|k| *k != key);
            if !on {
                st.prefs.stand_ins_off.push(key);
            }
            st.prefs.save();
            stand_ins_moved();
        }
    }
    if !st.prefs.stand_ins {
        ui.label(
            RichText::new(tr("Native stand-ins are turned off (Native (Rust) plug-ins, on the Folders page)."))
                .size(11.0)
                .color(c(th.text_dim)),
        );
    }
}

/// The global switch, for the Plug-In Manager.
pub fn stand_ins_switch(ui: &mut egui::Ui, st: &mut State) {
    if ui
        .checkbox(&mut st.prefs.stand_ins, tr("Load native stand-ins in place of the plug-ins they replace"))
        .on_hover_text(tr(
            "A native plug-in can declare that it stands in for a VST3, VST 2 or CLAP plug-in. Sessions that use the original then run the native one; saving to another program's format still writes the original.",
        ))
        .changed()
    {
        st.prefs.save();
        stand_ins_moved();
    }
}

// ------------------------------------------------------------ reloading

/// Loads plug-ins added or rebuilt since the last look. Running copies
/// of a rebuilt one hand their settings to their slots first, and start
/// again from them in the new library. Returns how many plug-ins were
/// loaded afresh.
pub fn reload(st: &mut State) -> usize {
    // The new libraries load beside the old ones; the old copies still
    // run, and hand their settings to their slots before they go.
    let changed = manager().refresh();
    if !changed.is_empty() {
        crate::plugins::capture_all(st);
    }
    for id in &changed {
        manager().forget_plugin(id);
    }
    let errors = manager().errors();
    let fresh: Vec<(PathBuf, String)> = UI.with(|u| {
        let mut u = u.borrow_mut();
        let new = errors
            .iter()
            .filter(|e| !u.told.contains(e))
            .cloned()
            .collect();
        u.told = errors.clone();
        new
    });
    for (path, why) in fresh {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        af2_engine::health::log(&format!(
            "native plug-in {} not loaded: {why}",
            path.display()
        ));
        st.error(format!(
            "The native plug-in {name} could not be loaded. {why}"
        ));
    }
    if !changed.is_empty() {
        let names: Vec<String> = changed
            .iter()
            .filter_map(|id| manager().find(id).map(|l| l.info().name.clone()))
            .collect();
        st.session_version += 1;
        st.rebuild_program();
        st.toast(format!("Loaded {}.", names.join(", ")));
    }
    changed.len()
}

/// Every frame: tells about a crash once, lines the mix up again when a
/// plug-in's delay changed, and (every two seconds, while nothing plays)
/// reloads plug-ins whose library changed on disk.
pub fn tick(st: &mut State) {
    if STAND_INS_MOVED.with(|r| r.replace(false)) {
        // Read the session again (see resolve_stand_ins).
        st.session_version += 1;
    }
    if RELOAD_ASKED.with(|r| r.replace(false)) {
        if reload(st) == 0 && manager().errors().is_empty() {
            st.toast(tr("No native plug-in changed."));
        }
        return;
    }
    let now = Instant::now();
    let (poll, disk) = UI.with(|u| {
        let mut u = u.borrow_mut();
        let poll = u
            .last_poll
            .is_none_or(|t| now - t >= Duration::from_millis(200));
        if poll {
            u.last_poll = Some(now);
        }
        let disk = u
            .last_disk
            .is_none_or(|t| now - t >= Duration::from_secs(2));
        if disk {
            u.last_disk = Some(now);
        }
        (poll, disk)
    });
    if poll {
        let mut rebuild = false;
        for i in manager().instances() {
            if i.take_crash_report() {
                let why = i.failure().unwrap_or_default();
                af2_engine::health::log(&format!(
                    "native plug-in {} ({}) failed: {why}",
                    i.lib.info().name,
                    i.lib.path.display()
                ));
                st.toast(format!(
                    "{} crashed and is silent: {why} Click it to reload it.",
                    i.lib.info().name
                ));
            }
            if i.take_latency_moved() && !i.key.ends_with(af2_vst3::live::KEYS) {
                rebuild = true;
            }
        }
        if rebuild {
            st.rebuild_program();
        }
    }
    if disk && !st.is_playing() && !st.is_recording() && manager().changed_on_disk() {
        reload(st);
    }
}

// ------------------------------------------------------------ panels

/// The panel's value text and sections for a running copy.
fn extra_fns(
    lib: &Lib,
) -> (
    impl Fn(&ParamInfo, f64) -> Option<String> + '_,
    impl Fn(&ParamInfo) -> String + '_,
) {
    let text = move |p: &ParamInfo, v: f64| {
        let q = lib.info().param(p.id)?;
        Some(lib.loaded.param_text(p.id, q.plain(v)))
    };
    let sections = move |p: &ParamInfo| {
        lib.info()
            .param(p.id)
            .map(|q| q.group.clone())
            .unwrap_or_default()
    };
    (text, sections)
}

/// The device panel for a native plug-in's slot (or instrument): its
/// controls with their own value text and sections. Returns a moved
/// control (id, value 0..1) and whether the gesture ended.
pub(crate) fn face(
    ui: &mut egui::Ui,
    th: &Theme,
    lib: &Lib,
    inst: Option<&Arc<Instance>>,
    d: &PluginData,
) -> crate::plugin_face::Out {
    let key = format!("native#{}", d.inst);
    let sig = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        lib.generation.hash(&mut h);
        inst.map(|i| Arc::as_ptr(i) as usize).hash(&mut h);
        h.finish()
    };
    let fetch = || param_infos(lib);
    let value = |p: &ParamInfo| {
        inst.and_then(|i| i.value(p.id))
            .or_else(|| d.param(p.id))
            .unwrap_or(p.default)
    };
    let src = crate::plugin_face::Source {
        key: &key,
        sig,
        fetch: &fetch,
        value: &value,
    };
    let (text, sections) = extra_fns(lib);
    crate::plugin_face::panel_with(
        ui,
        th,
        &src,
        crate::plugin_face::Extra {
            text: Some(&text),
            sections: Some(&sections),
        },
    )
}

/// A native slot's presets, for the effect window's top row.
pub fn top_presets(ui: &mut egui::Ui, st: &mut State, target: u16, i: usize, slot: &EffectSlot) {
    if let Some(lib) = manager().find_effect(&slot.effect) {
        let inst = instance(st, slot);
        presets_row(ui, st, target, i, slot, &lib, inst.as_ref());
    }
}

/// A native slot's effect window: the header, a reload for a crashed
/// one and its device panel (its presets sit in the window's top row).
pub fn slot_controls(
    ui: &mut egui::Ui,
    st: &mut State,
    target: u16,
    i: usize,
    th: &Theme,
    slot: &EffectSlot,
) {
    let Some(lib) = manager().find_effect(&slot.effect) else {
        ui.label(
            RichText::new(tr(
                "This native plug-in is not in the plug-ins folder. It stays in the chain with its settings and is skipped when playing.",
            ))
            .color(c(th.text_dim)),
        );
        if ui.button(tr("Open Plug-ins Folder")).clicked() {
            open_folder();
        }
        return;
    };
    let inst = instance(st, slot);
    let failed = inst.as_ref().is_some_and(|i| i.is_failed());
    let run = if failed {
        crate::plugin_face::Run::Stopped
    } else {
        crate::plugin_face::Run::Running
    };
    let details = crate::plugin_face::info_shown(ui.ctx(), target, i);
    crate::plugin_face::header_details(ui, th, &found_lib(&lib), run, details);
    stand_in_row(ui, st, target, i, th, slot);
    if failed {
        let why = inst.as_ref().and_then(|i| i.failure()).unwrap_or_default();
        ui.label(RichText::new(why).color(c(th.text_dim)));
        if ui
            .button(RichText::new(tr("Crashed: Click to Reload")).strong())
            .on_hover_text(tr("Starts the plug-in again with its saved settings"))
            .clicked()
        {
            crate::plugins::reload_slot(st, target, i);
        }
    }
    let d = slot.plugin_data();
    if let Some(inst) = inst.as_ref().filter(|_| details) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Delay: {} samples", inst.latency()))
                    .size(10.5)
                    .color(c(th.text_dim)),
            );
            crate::plugin_editor::generic_toggle(ui, &d.inst, inst);
        });
    }
    stopped_panel_note(ui, th, &d.inst);
    ui.add_space(4.0);
    let to = To::Slot(target, i);
    if let Some(inst) = inst
        .as_ref()
        .filter(|x| crate::plugin_editor::showing(&d.inst, x))
    {
        let edits = crate::plugin_editor::show(ui, &d.inst, inst, slot.bypass);
        apply_edits(ui, st, to, &lib, Some(inst), &edits);
        return;
    }
    let out = face(ui, th, &lib, inst.as_ref(), &d);
    if let Some((id, v)) = out.changed {
        let edits = [crate::plugin_editor::Edit::Set(id, v)];
        let down = ui.input(|i| i.pointer.any_down());
        moved(st, to, &lib, inst.as_ref(), &edits, down);
    }
    if out.released {
        st.gesture = false;
    }
}

/// Says that a plug-in's own panel stopped (it panicked) and the device
/// panel shows instead.
fn stopped_panel_note(ui: &mut egui::Ui, th: &Theme, key: &str) {
    if let Some(why) = crate::plugin_editor::failure(key) {
        ui.label(
            RichText::new(format!(
                "{} {why}",
                tr("The plug-in's own panel stopped, so its generic controls show instead. The sound is not affected.")
            ))
            .size(10.5)
            .color(c(th.text_dim)),
        );
    }
}

/// Where a native plug-in's controls live: chain slot `i` of rack
/// `target`, or track `ti`'s instrument.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum To {
    Slot(u16, usize),
    Instrument(usize),
}

/// The window's size at first for a slot showing its plug-in's own
/// panel (None: the device panel, sized to fit as before).
pub fn panel_window_size(ctx: &egui::Context, st: &State, slot: &EffectSlot) -> Option<egui::Vec2> {
    if !is_native(&slot.effect) || !manager().find_effect(&slot.effect)?.info().has_editor {
        return None;
    }
    let key = slot.plugin_data().inst;
    let inst = instance(st, slot)?;
    crate::plugin_editor::window_size(ctx, &key, &inst)
}

/// Takes a plug-in panel's gestures into the session: the running copy
/// and the slot's saved values move, a gesture is one undo step, and on
/// a track in a writing mode the moves are written as automation.
pub fn apply_edits(
    ui: &egui::Ui,
    st: &mut State,
    to: To,
    lib: &Lib,
    inst: Option<&Arc<Instance>>,
    edits: &[crate::plugin_editor::Edit],
) {
    if edits.is_empty() {
        return;
    }
    // A gesture is open from its Begin to its End (or the release).
    let down = ui.input(|i| i.pointer.primary_down());
    moved(st, to, lib, inst, edits, down);
}

/// The moves of one frame (`held`: the gesture goes on after it).
fn moved(
    st: &mut State,
    to: To,
    lib: &Lib,
    inst: Option<&Arc<Instance>>,
    edits: &[crate::plugin_editor::Edit],
    held: bool,
) {
    use crate::plugin_editor::Edit;
    let live = match to {
        To::Slot(target, _) => !crate::rack::in_file(target),
        To::Instrument(_) => true,
    };
    let mut open = false;
    for e in edits {
        match *e {
            Edit::Begin(_) => open = true,
            Edit::End(_) => {
                open = false;
                st.gesture = false;
            }
            Edit::Set(id, v) => {
                let before = (live && !st.gesture).then(|| st.session.clone());
                if let Some(inst) = inst {
                    inst.set_param(id, v);
                }
                match to {
                    To::Slot(target, i) => {
                        if let Some(s) =
                            crate::rack::chain_of(st, target).and_then(|c| c.get_mut(i))
                        {
                            let mut d = s.plugin_data();
                            d.set_param(id, v);
                            s.set_plugin_data(&d);
                        }
                    }
                    To::Instrument(ti) => crate::instruments::edit(st, ti, |d| d.set_param(id, v)),
                }
                if let Some(before) = before {
                    st.commit_live(&lib.info().name, before);
                    st.gesture = open || held;
                }
                // Written as automation while playing in a writing mode.
                match to {
                    To::Slot(target, i)
                        if target < crate::rack::CLIP_BASE
                            && (target as usize) < st.session.tracks.len() =>
                    {
                        st.plugin_moved(target as usize, Some(i), id, v);
                    }
                    To::Instrument(ti) => st.plugin_moved(ti, None, id, v),
                    _ => {}
                }
            }
            Edit::Bypass(on) => {
                let To::Slot(target, i) = to else {
                    continue;
                };
                let before = st.session.clone();
                let mut changed = false;
                if let Some(s) = crate::rack::chain_of(st, target).and_then(|c| c.get_mut(i)) {
                    changed = s.bypass != on;
                    s.bypass = on;
                }
                if changed && !crate::rack::in_file(target) {
                    st.live_slot(target, i);
                    st.commit_live("Bypass", before);
                }
            }
        }
    }
}

// ------------------------------------------------------------ presets

/// A native preset: the slot's values and state, as JSON
/// (`<plug-ins folder>/presets/<plug-in id>/<name>.af2preset`).
fn preset_folder(lib: &Lib) -> PathBuf {
    let safe: String = lib
        .id()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    folder().join("presets").join(safe)
}

fn preset_list(lib: &Lib) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(preset_folder(lib))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "af2preset"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// The preset file's text for slot data `d`.
pub fn preset_text(lib: &Lib, d: &PluginData) -> String {
    let only = PluginData {
        params: d.params.clone(),
        state: d.state.clone(),
        name: lib.info().name.clone(),
        ..Default::default()
    };
    let mut v: serde_json::Value = serde_json::from_str(&only.to_json()).unwrap_or_default();
    v["plugin"] = serde_json::Value::String(lib.id().to_string());
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// A preset file's values and state, when it is for `lib`.
pub fn preset_read(lib: &Lib, text: &str) -> Result<PluginData, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|_| "It is not a native plug-in preset.".to_string())?;
    if v["plugin"].as_str() != Some(lib.id()) {
        return Err("That preset is for another plug-in.".into());
    }
    Ok(PluginData::parse(Some(text)))
}

fn load_preset(st: &mut State, target: u16, i: usize, lib: &Lib, path: &std::path::Path) {
    let read = std::fs::read_to_string(path)
        .map_err(|e| format!("The preset could not be read: {e}"))
        .and_then(|t| preset_read(lib, &t));
    let p = match read {
        Ok(p) => p,
        Err(e) => {
            st.toast(e);
            return;
        }
    };
    let before = st.session.clone();
    let mut synced = None;
    if let Some(s) = crate::rack::chain_of(st, target).and_then(|c| c.get_mut(i)) {
        let mut d = s.plugin_data();
        for (k, v) in &p.params {
            d.params.insert(k.clone(), *v);
        }
        d.state = p.state.clone();
        s.set_plugin_data(&d);
        synced = Some(d);
    }
    if let Some(d) = synced {
        if let Some(inst) = manager().get(&d.inst) {
            inst.sync(&d);
        }
        if !crate::rack::in_file(target) {
            st.commit_live("Load Preset", before);
        }
    }
}

fn save_preset(st: &mut State, slot: &EffectSlot, lib: &Lib, inst: Option<&Arc<Instance>>) {
    let mut d = slot.plugin_data();
    if let Some(s) = inst.and_then(|i| i.state_now()) {
        d.state = Some(s);
    }
    if let Some(inst) = inst {
        for p in inst.params() {
            if let Some(v) = inst.value(p.id) {
                d.set_param(p.id, v);
            }
        }
    }
    let dir = preset_folder(lib);
    let _ = std::fs::create_dir_all(&dir);
    let dlg = crate::file_dialog::FileDialog::new()
        .add_filter("AudiForm 2 native preset", &["af2preset"])
        .set_file_name(format!("{}.af2preset", lib.info().name))
        .set_directory(dir);
    if let Some(p) = dlg.save_file() {
        if let Err(e) = std::fs::write(&p, preset_text(lib, &d)) {
            st.toast(format!("The preset could not be saved: {e}"));
        }
    }
}

fn presets_row(
    ui: &mut egui::Ui,
    st: &mut State,
    target: u16,
    i: usize,
    slot: &EffectSlot,
    lib: &Lib,
    inst: Option<&Arc<Instance>>,
) {
    let list = preset_list(lib);
    let mut load: Option<PathBuf> = None;
    ui.horizontal(|ui| {
        let entries: Vec<crate::preset_picker::Entry> = list
            .iter()
            .map(|p| {
                let name = p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                crate::preset_picker::Entry::new(name, String::new()).hover(p.display().to_string())
            })
            .collect();
        let th = st.theme.clone();
        let label = if list.is_empty() {
            "No presets yet"
        } else {
            "Presets"
        };
        if let Some(crate::preset_picker::Picked::Pick(k)) = crate::preset_picker::show(
            ui,
            ("native-preset", target, i),
            RichText::new(label),
            150.0,
            &entries,
            &th,
        ) {
            load = Some(list[k].clone());
        }
        if ui.small_button(tr("Load...")).clicked() {
            load = crate::file_dialog::FileDialog::new()
                .add_filter("AudiForm 2 native preset", &["af2preset"])
                .set_directory(preset_folder(lib))
                .pick_file();
        }
        if ui
            .small_button(tr("Save..."))
            .on_hover_text(tr("Save the plug-in's settings as a preset"))
            .clicked()
        {
            save_preset(st, slot, lib, inst);
        }
    });
    if let Some(p) = load {
        load_preset(st, target, i, lib, &p);
    }
}

/// A native slot's right-click items: its presets.
pub fn slot_menu(ui: &mut egui::Ui, st: &mut State, target: u16, i: usize, slot: &EffectSlot) {
    stand_in_menu(ui, st, target, i, slot);
    let Some(lib) = manager().find_effect(&slot.effect) else {
        return;
    };
    let mut load: Option<PathBuf> = None;
    ui.menu_button(tr("Presets"), |ui| {
        let list = preset_list(&lib);
        if list.is_empty() {
            ui.label(tr("No presets yet."));
        }
        for p in &list {
            let name = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if ui.button(name).clicked() {
                load = Some(p.clone());
                ui.close_menu();
            }
        }
    });
    if ui.button(tr("Save Preset...")).clicked() {
        ui.close_menu();
        let inst = manager().get(&slot.plugin_data().inst);
        save_preset(st, slot, &lib, inst.as_ref());
    }
    if let Some(p) = load {
        load_preset(st, target, i, &lib, &p);
    }
}

// ------------------------------------------------------------ instruments

/// Opens the window of track `id`'s native instrument.
pub fn open_instrument(id: TrackId) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if !u.windows.contains(&id) {
            u.windows.push(id);
        }
    });
}

/// Native instruments' windows: the device panel of each one open.
pub fn windows(ctx: &egui::Context, st: &mut State) {
    // With native plug-ins in the folder, a frame every two seconds even
    // when idle, so a rebuilt one is noticed and reloaded (see `tick`).
    if !manager().registry().libs.is_empty() {
        ctx.request_repaint_after(Duration::from_secs(2));
    }
    let open: Vec<TrackId> = UI.with(|u| u.borrow().windows.clone());
    if open.is_empty() {
        return;
    }
    let th = st.theme.clone();
    let mut closed = Vec::new();
    for id in open {
        let Some(ti) = st.session.track_index(id) else {
            closed.push(id);
            continue;
        };
        let Some(slot) = crate::instruments::slot_of(st, ti)
            .filter(|s| is_native(&s.effect))
            .cloned()
        else {
            closed.push(id);
            continue;
        };
        let Some(lib) = manager().find_effect(&slot.effect) else {
            closed.push(id);
            continue;
        };
        let title = format!("{}: {}", st.session.tracks[ti].name, lib.info().name);
        let mut keep = true;
        let own = panel_window_size(ctx, st, &slot);
        let mut win = crate::ui::popup(
            ctx,
            egui::Id::new(("native-inst", id)),
            RichText::new(title).strong(),
        )
        .open(&mut keep)
        .collapsible(false);
        win = match own {
            // The plug-in's own panel: resizable, the panel scaled to fit.
            Some(size) => win
                .id(egui::Id::new(("native-inst-panel", id)))
                .resizable(true)
                .default_size(size)
                .min_size(egui::vec2(200.0, 120.0)),
            None => win
                .id(egui::Id::new(("native-inst-win", id)))
                .resizable(false),
        };
        win.show(ctx, |ui| {
            let inst = instance(st, &slot);
            let failed = inst.as_ref().is_some_and(|i| i.is_failed());
            crate::plugin_face::header(
                ui,
                &th,
                &found_lib(&lib),
                if failed {
                    crate::plugin_face::Run::Stopped
                } else {
                    crate::plugin_face::Run::Running
                },
            );
            if failed {
                let why = inst.as_ref().and_then(|i| i.failure()).unwrap_or_default();
                ui.label(RichText::new(why).color(c(th.text_dim)));
                if ui
                    .button(RichText::new(tr("Crashed: Click to Reload")).strong())
                    .clicked()
                {
                    crate::instruments::restart(st, ti);
                }
            }
            let d = slot.plugin_data();
            if let Some(inst) = &inst {
                ui.horizontal(|ui| crate::plugin_editor::generic_toggle(ui, &d.inst, inst));
            }
            stopped_panel_note(ui, &th, &d.inst);
            let to = To::Instrument(ti);
            if let Some(inst) = inst
                .as_ref()
                .filter(|x| crate::plugin_editor::showing(&d.inst, x))
            {
                let edits = crate::plugin_editor::show(ui, &d.inst, inst, false);
                apply_edits(ui, st, to, &lib, Some(inst), &edits);
                return;
            }
            let out = face(ui, &th, &lib, inst.as_ref(), &d);
            if let Some((pid, v)) = out.changed {
                let edits = [crate::plugin_editor::Edit::Set(pid, v)];
                let down = ui.input(|i| i.pointer.any_down());
                moved(st, to, &lib, inst.as_ref(), &edits, down);
            }
            if out.released {
                st.gesture = false;
            }
        });
        if !keep {
            closed.push(id);
        }
    }
    if !closed.is_empty() {
        UI.with(|u| u.borrow_mut().windows.retain(|w| !closed.contains(w)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_plugin::{abi, Context, Info, Param, Plugin};

    struct Tone;

    impl Plugin for Tone {
        const INFO: Info = Info::new("org.test.app-tone", "Tone Test").category("Filter");
        fn params() -> Vec<Param> {
            vec![
                Param::new(0, "Frequency", 20.0, 20_000.0, 440.0)
                    .unit("Hz")
                    .log()
                    .group("Pitch"),
                Param::choice(1, "Wave", &["Sine", "Sawtooth"], 1).group("Shape"),
            ]
        }
        fn new() -> Self {
            Tone
        }
        fn prepare(&mut self, _: f32, _: usize) {}
        fn process(&mut self, _: &mut Context<'_>) {}
    }

    unsafe extern "C" fn tone_entry(v: u32) -> *const abi::Descriptor {
        af2_plugin::export::entry::<Tone>(v)
    }

    fn tone() -> Arc<Lib> {
        manager().add_entry(tone_entry, "tone").unwrap()
    }

    #[test]
    fn the_device_panel_shows_the_plug_ins_own_value_text_and_sections() {
        let lib = tone();
        let th = crate::theme::Theme::default();
        let d = af2_native::fresh_data(&lib);
        let mut ui = crate::feature_tests::Ui::new(1200.0, 900.0);
        for _ in 0..2 {
            ui.frame(vec![], |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    face(ui, &th, &lib, None, &d);
                });
            });
        }
        let t = ui.texts();
        assert!(t.iter().any(|x| x == "440 Hz"), "{t:?}");
        // Two choices worded otherwise than off and on: labelled buttons.
        assert!(t.iter().any(|x| x == "Sawtooth"), "{t:?}");
        assert!(
            t.iter().any(|x| x == "PITCH") && t.iter().any(|x| x == "SHAPE"),
            "{t:?}"
        );
    }

    #[test]
    fn a_native_plug_in_lists_like_any_other_and_its_presets_round_trip() {
        let lib = tone();
        let id = af2_native::effect_id(lib.id());
        let f = found(&id).unwrap();
        assert_eq!(f.info.name, "Tone Test");
        assert_eq!(f.info.format, FORMAT);
        assert_eq!(f.info.params.len(), 2);
        assert!(
            (f.info.params[0].default - lib.info().params[0].default_normalized()).abs() < 1e-12
        );
        assert_eq!(f.info.params[1].steps, 1);
        assert_eq!(crate::plugins::name(&id), "Tone Test");
        let slot = crate::plugins::new_slot(&id);
        assert!(af2_core::plugin::is_plugin(&slot.effect));
        assert_eq!(slot.plugin_data().name, "Tone Test");
        let mut d = af2_native::fresh_data(&lib);
        d.set_param(0, 0.75);
        d.state = Some("AQID".into());
        let text = preset_text(&lib, &d);
        let back = preset_read(&lib, &text).unwrap();
        assert_eq!(back.param(0), Some(0.75));
        assert_eq!(back.state.as_deref(), Some("AQID"));
        assert!(preset_read(&lib, "{\"plugin\":\"other\"}").is_err());
    }

    /// A plug-in with a panel of its own: one knob for "Gain"; the panel
    /// panics while "Boom" is on.
    struct Knobby;

    struct KnobbyFace;

    impl Plugin for Knobby {
        const INFO: Info = Info::new("org.test.app-knobby", "Knobby").editor();
        fn params() -> Vec<Param> {
            vec![
                Param::new(0, "Gain", 0.0, 10.0, 5.0),
                Param::toggle(1, "Boom", false),
            ]
        }
        fn new() -> Self {
            Knobby
        }
        fn prepare(&mut self, _: f32, _: usize) {}
        fn process(&mut self, _: &mut Context<'_>) {}
        fn editor(&mut self) -> Option<Box<dyn af2_plugin::editor::Editor>> {
            Some(Box::new(KnobbyFace))
        }
    }

    impl af2_plugin::editor::Editor for KnobbyFace {
        fn size(&self) -> (f32, f32) {
            (100.0, 100.0)
        }
        fn draw(
            &mut self,
            c: &mut af2_plugin::editor::Canvas,
            input: &af2_plugin::editor::Input,
            params: &mut af2_plugin::editor::Params<'_>,
        ) {
            use af2_plugin::editor::*;
            if params.get(1) >= 0.5 {
                panic!("boom in the panel");
            }
            let r = Rect::from_center_size(pos2(50.0, 50.0), vec2(40.0, 40.0));
            controls::knob(input, params, 0, r, 0.01);
            c.circle_filled(r.center(), 20.0, Color32::WHITE);
            c.text(
                pos2(50.0, 90.0),
                Align2::CENTER_CENTER,
                params.text(0),
                FontId::proportional(8.0),
                Color32::WHITE,
            );
        }
    }

    unsafe extern "C" fn knobby_entry(v: u32) -> *const abi::Descriptor {
        af2_plugin::export::entry::<Knobby>(v)
    }

    /// Knobby, registered once (a second registration would restart the
    /// copies other tests are using).
    fn knobby() -> Arc<Lib> {
        static L: std::sync::OnceLock<Arc<Lib>> = std::sync::OnceLock::new();
        L.get_or_init(|| manager().add_entry(knobby_entry, "knobby").unwrap())
            .clone()
    }

    /// A state with one audio track whose chain holds plug-in `lib`.
    fn track_with(lib: &Lib) -> State {
        let mut st = State::new();
        st.engine = None;
        st.session = af2_core::Session::new("t", 48_000, 0);
        st.mode = crate::state::Mode::Multitrack;
        st.add_track_kind(af2_core::TrackKind::Audio);
        let id = af2_native::effect_id(lib.id());
        st.session.tracks[0]
            .chain
            .push(crate::plugins::new_slot(&id));
        st
    }

    fn gain_of(st: &State) -> f64 {
        st.session.tracks[0].chain[0]
            .plugin_data()
            .param(0)
            .unwrap_or(0.5)
    }

    /// Drags the panel's knob up (the panel fills a 300 x 300 screen: the
    /// knob is at its centre), taking every frame's gestures into `st`.
    fn drag_knob(st: &mut State, ui: &mut crate::feature_tests::Ui) {
        use crate::feature_tests::Ui as T;
        let lib = knobby();
        let at = egui::pos2(150.0, 150.0);
        let up = egui::pos2(150.0, 120.0);
        let frames = vec![
            vec![egui::Event::PointerMoved(at)],
            vec![T::press(at, true)],
            vec![egui::Event::PointerMoved(up)],
            vec![T::press(up, false)],
            vec![],
        ];
        for events in frames {
            ui.frame(events, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let slot = st.session.tracks[0].chain[0].clone();
                    let inst = instance(st, &slot).unwrap();
                    let key = slot.plugin_data().inst;
                    assert!(crate::plugin_editor::showing(&key, &inst));
                    let edits = crate::plugin_editor::show(ui, &key, &inst, false);
                    apply_edits(ui, st, To::Slot(0, 0), &lib, Some(&inst), &edits);
                });
            });
        }
    }

    #[test]
    fn a_plug_in_without_a_panel_of_its_own_gets_the_device_panel() {
        let lib = tone();
        assert!(!lib.info().has_editor);
        let st = track_with(&lib);
        let slot = st.session.tracks[0].chain[0].clone();
        let inst = instance(&st, &slot).unwrap();
        let key = slot.plugin_data().inst;
        assert!(!crate::plugin_editor::available(&key, &inst));
        let ctx = egui::Context::default();
        assert!(panel_window_size(&ctx, &st, &slot).is_none());
    }

    #[test]
    fn a_panel_gesture_is_one_undo_step_and_is_written_as_automation() {
        let lib = knobby();
        let mut st = track_with(&lib);
        let label = |st: &State| st.session_history.undo_label().map(str::to_string);
        let before = label(&st);
        let mut ui = crate::feature_tests::Ui::new(300.0, 300.0);
        drag_knob(&mut st, &mut ui);
        let g = gain_of(&st);
        assert!(g > 0.55, "the drag raised Gain: {g}");
        let slot = st.session.tracks[0].chain[0].clone();
        let inst = instance(&st, &slot).unwrap();
        assert_eq!(inst.value(0), Some(g), "the running copy follows");
        assert_eq!(label(&st).as_deref(), Some("Knobby"));
        assert!(!st.gesture, "the gesture ended with the release");
        st.undo();
        assert!(
            (gain_of(&st) - 0.5).abs() < 1e-9,
            "one undo takes the whole drag back"
        );
        assert_eq!(label(&st), before);

        // Playing on a track in Write: the drag goes into Gain's lane.
        st.session.tracks[0].automation = af2_core::automation::AutomationMode::Write;
        crate::mixing::FAKE_PLAY.with(|f| f.set(true));
        drag_knob(&mut st, &mut ui);
        crate::mixing::FAKE_PLAY.with(|f| f.set(false));
        assert!(st.mixing.pass_open());
        st.auto_stop(1.0);
        assert_eq!(label(&st).as_deref(), Some("Write Automation"));
        let key = af2_core::plugin::param_key(0);
        let lane = st.session.tracks[0]
            .lanes
            .iter()
            .find(|l| matches!(&l.target, af2_core::automation::LaneTarget::Effect { key: Some(k), .. } if *k == key))
            .expect("a lane for Gain");
        assert!(
            lane.points.iter().any(|p| p.value > 0.55),
            "{:?}",
            lane.points
        );
    }

    #[test]
    fn a_panel_that_panics_gives_way_to_the_device_panel_and_the_sound_goes_on() {
        let lib = knobby();
        let mut st = track_with(&lib);
        let slot = st.session.tracks[0].chain[0].clone();
        let inst = instance(&st, &slot).unwrap();
        let key = slot.plugin_data().inst;
        // Boom on, in the running copy and the slot (a copy started afresh
        // meanwhile has it too).
        inst.set_param(1, 1.0);
        let mut d = slot.plugin_data();
        d.set_param(1, 1.0);
        st.session.tracks[0].chain[0].set_plugin_data(&d);
        let th = crate::theme::Theme::default();
        let mut ui = crate::feature_tests::Ui::new(800.0, 700.0);
        // The panel stops in some frame, and the device panel shows from
        // the frame after; a slower machine can take a few more frames.
        for k in 0..40 {
            ui.frame(vec![], |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let slot = st.session.tracks[0].chain[0].clone();
                    slot_controls(ui, &mut st, 0, 0, &th, &slot);
                });
            });
            if k >= 2 && ui.texts().iter().any(|x| x == "5.00") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let why = crate::plugin_editor::failure(&key).expect("the panel stopped");
        assert!(why.contains("boom in the panel"), "{why}");
        // The copy the window used last (other tests can restart copies).
        let slot = st.session.tracks[0].chain[0].clone();
        let now = instance(&st, &slot).unwrap();
        if Arc::ptr_eq(&now, &inst) {
            assert!(!crate::plugin_editor::showing(&key, &now));
        }
        assert!(!now.is_failed(), "the instance plays on");
        let t = ui.texts();
        assert!(t.iter().any(|x| x.contains("own panel stopped")), "{t:?}");
        // The device panel: Gain's knob reads its value.
        assert!(t.iter().any(|x| x == "5.00"), "{t:?}");
    }

    /// A made-up stand-in for a made-up VST3 plug-in: its Amount (0..10)
    /// is the original's control 2 (0..1).
    struct StandInTest;

    impl Plugin for StandInTest {
        const INFO: Info = Info::new("org.test.app-stand-in", "Stand-In Test")
            .stands_in_for(&[af2_plugin::StandIn::id("vst3:7E57A55A000000000000000000000001")]);
        fn params() -> Vec<Param> {
            vec![Param::new(0, "Amount", 0.0, 10.0, 5.0)]
        }
        fn new() -> Self {
            StandInTest
        }
        fn prepare(&mut self, _: f32, _: usize) {}
        fn process(&mut self, _: &mut Context<'_>) {}
        fn import_foreign(o: &af2_plugin::Foreign<'_>) -> Option<af2_plugin::Imported> {
            Some(af2_plugin::Imported {
                params: vec![(0, *o.params.get(&2)? as f32 * 10.0)],
                state: None,
            })
        }
    }

    unsafe extern "C" fn stand_in_entry(v: u32) -> *const abi::Descriptor {
        af2_plugin::export::entry::<StandInTest>(v)
    }

    const ORIGINAL: &str = "vst3:7E57A55A000000000000000000000001";

    #[test]
    fn a_third_party_slot_takes_its_stand_in_and_switches_back_on_request() {
        let lib = manager().add_entry(stand_in_entry, "stand-in test").unwrap();
        let mut st = State::new();
        st.engine = None;
        st.session = af2_core::Session::new("t", 48_000, 0);
        st.mode = crate::state::Mode::Multitrack;
        st.prefs.stand_ins = true;
        st.prefs.stand_ins_off.clear();
        st.add_track_kind(af2_core::TrackKind::Audio);
        let mut slot = crate::plugins::new_slot(ORIGINAL);
        let mut d = slot.plugin_data();
        d.name = "Made-Up Original".into();
        d.set_param(2, 0.3);
        slot.set_plugin_data(&d);
        st.session.tracks[0].chain.push(slot.clone());
        st.session_version += 1;
        st.sync_program();
        let effect = |st: &State| st.session.tracks[0].chain[0].effect.clone();
        // Taken before anything plays, the value carried over.
        assert_eq!(effect(&st), "native:org.test.app-stand-in");
        let got = st.session.tracks[0].chain[0].plugin_data();
        assert!((got.param(0).unwrap() - 0.3).abs() < 1e-6, "{got:?}");
        assert_eq!(got.stands_in.as_ref().unwrap().name, "Made-Up Original");
        // Exported: the original.
        let (sesx, _) = af2_interop::sesx_out::to_sesx(&st.session, None);
        assert!(!sesx.contains("app-stand-in"));

        // Use the Original: an undo step, kept from then on.
        switch_stand_in(&mut st, 0, 0, false);
        st.sync_program();
        assert_eq!(effect(&st), ORIGINAL);
        let back = st.session.tracks[0].chain[0].clone();
        assert!(back.plugin_data().keep_original);
        assert_eq!(back.plugin_data().params, d.params);
        assert!(stand_in_for(&st, &back).is_some());
        st.undo();
        st.sync_program();
        assert_eq!(effect(&st), "native:org.test.app-stand-in", "undone");
        switch_stand_in(&mut st, 0, 0, false);
        st.sync_program();
        // Use the Stand-In.
        switch_stand_in(&mut st, 0, 0, true);
        st.sync_program();
        assert_eq!(effect(&st), "native:org.test.app-stand-in");

        // Turned off for this pair: the original comes back.
        st.prefs.stand_ins_off.push(pair_key(lib.id(), &lib.info().stands_in[0]));
        st.session_version += 1;
        st.sync_program();
        assert_eq!(effect(&st), ORIGINAL);
        assert!(stand_in_for(&st, &st.session.tracks[0].chain[0]).is_none());
        // On again, then all stand-ins off.
        st.prefs.stand_ins_off.clear();
        st.session_version += 1;
        st.sync_program();
        assert_eq!(effect(&st), "native:org.test.app-stand-in");
        st.prefs.stand_ins = false;
        st.session_version += 1;
        st.sync_program();
        assert_eq!(effect(&st), ORIGINAL);
        assert_eq!(st.session.tracks[0].chain[0].plugin_data().params, d.params);
    }

    #[test]
    fn stand_ins_name_clap_plug_ins_as_the_plug_in_host_does() {
        for id in ["org.example.verb", "com.somemaker.plate", ""] {
            assert_eq!(af2_native::stand_in::clap_cid(id), af2_vst3::clap::cid_for(id));
        }
    }
}
