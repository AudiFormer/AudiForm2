// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Native (Rust) plug-ins in AudiForm 2: libraries built with the
//! `af2-plugin` SDK, loaded from the plug-ins folder and run inside the
//! engine's chains on the audio thread, like the built-in effects.
//!
//! - [`library`]: finding, copying and loading libraries, and reloading
//!   them when they change on disk.
//! - [`instance`]: a slot's running copy, shared by the audio thread and
//!   the interface without either waiting on the other.
//! - [`live`]: the effect and the instrument the engine plays.
//! - [`stand_in`]: native plug-ins that take a third-party plug-in's
//!   place in sessions.
//!
//! A slot's effect id is `native:<the plug-in's id>`; its settings are
//! the same `PluginData` VST3 slots keep (values normalized 0..1 by
//! parameter id, the state as base64), so sessions, automation, presets
//! and undo treat both alike.
//!
//! A plug-in that panics is caught at the boundary (see `af2-plugin`):
//! it goes silent and reports itself failed; [`Manager::restart`] gives
//! the slot a fresh copy with its saved settings.

pub mod base64;
pub mod instance;
pub mod library;
pub mod live;
pub mod stand_in;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use af2_core::plugin::{PluginData, NATIVE_PREFIX};
use af2_core::EffectSlot;

pub use instance::Instance;
pub use library::{Lib, Registry};
pub use live::{build_instrument, build_live, NativeEffect, NativeInstrument};

/// The ABI version this AudiForm 2 loads.
pub const ABI_VERSION: u32 = af2_plugin::abi::ABI_VERSION;

/// Whether an effect id names a native plug-in.
pub fn is_native(effect: &str) -> bool {
    af2_core::plugin::is_native(effect)
}

/// The plug-in id in a native effect id.
pub fn id_of(effect: &str) -> Option<&str> {
    effect.strip_prefix(NATIVE_PREFIX)
}

/// The effect id of plug-in `id`.
pub fn effect_id(id: &str) -> String {
    format!("{NATIVE_PREFIX}{id}")
}

/// The loaded plug-ins and their running copies.
#[derive(Default)]
pub struct Manager {
    reg: Mutex<Registry>,
    insts: Mutex<HashMap<String, Arc<Instance>>>,
}

pub fn manager() -> &'static Manager {
    static M: OnceLock<Manager> = OnceLock::new();
    M.get_or_init(Manager::default)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Manager {
    /// Where plug-ins are looked for (`folder`) and where their private
    /// copies go (`shadow`). Copies left by earlier runs are removed.
    pub fn set_folders(&self, folder: PathBuf, shadow: PathBuf) {
        library::clean_shadow(&shadow);
        let mut r = lock(&self.reg);
        r.folder = folder;
        r.shadow = shadow;
    }

    pub fn folder(&self) -> PathBuf {
        lock(&self.reg).folder.clone()
    }

    pub fn registry(&self) -> MutexGuard<'_, Registry> {
        lock(&self.reg)
    }

    /// Loads what is new or changed in the folder (all of it the first
    /// time). Returns the ids loaded afresh.
    pub fn refresh(&self) -> Vec<String> {
        lock(&self.reg).refresh()
    }

    /// Whether the folder changed since it was last read (cheap).
    pub fn changed_on_disk(&self) -> bool {
        lock(&self.reg).changed_on_disk()
    }

    /// Adds a plug-in from an entry point in this program (tests).
    pub fn add_entry(
        &self,
        entry: af2_plugin::abi::EntryFn,
        name: &str,
    ) -> Result<Arc<Lib>, String> {
        let lib = library::from_entry(entry, PathBuf::from(name))?;
        let mut r = lock(&self.reg);
        r.fixed.retain(|l| l.id() != lib.id());
        r.fixed.push(lib.clone());
        Ok(lib)
    }

    pub fn find(&self, id: &str) -> Option<Arc<Lib>> {
        lock(&self.reg).find(id)
    }

    /// The plug-in a slot's effect id names, when loaded.
    pub fn find_effect(&self, effect: &str) -> Option<Arc<Lib>> {
        id_of(effect).and_then(|id| self.find(id))
    }

    /// Every loaded plug-in.
    pub fn plugins(&self) -> Vec<Arc<Lib>> {
        lock(&self.reg).all().cloned().collect()
    }

    /// Files that could not be used, and why.
    pub fn errors(&self) -> Vec<(PathBuf, String)> {
        lock(&self.reg).errors.clone()
    }

    /// The running copy of a slot, started (with the slot's settings)
    /// when it has none, or when its plug-in was reloaded or the rate
    /// changed since. None when the plug-in is not loaded.
    pub fn live(&self, slot: &EffectSlot, rate: u32) -> Option<Arc<Instance>> {
        let lib = self.find_effect(&slot.effect)?;
        let d = slot.plugin_data();
        let key = if d.inst.is_empty() {
            af2_core::plugin::new_inst()
        } else {
            d.inst.clone()
        };
        let mut insts = lock(&self.insts);
        let old = insts.get(&key).cloned();
        if let Some(o) = &old {
            if Arc::ptr_eq(&o.lib, &lib) && o.rate == rate {
                return Some(o.clone());
            }
        }
        // Another rate (the same plug-in): carries on with the old copy's
        // settings as they are now.
        let mut d = d;
        if let Some(o) = old.filter(|o| Arc::ptr_eq(&o.lib, &lib) && !o.is_failed()) {
            if let Some(s) = o.state_now() {
                d.state = Some(s);
            }
            for p in o.params() {
                if let Some(v) = o.value(p.id) {
                    d.set_param(p.id, v);
                }
            }
        }
        let inst = Arc::new(Instance::start(&key, lib, rate, &d));
        insts.insert(key, inst.clone());
        Some(inst)
    }

    pub fn get(&self, key: &str) -> Option<Arc<Instance>> {
        lock(&self.insts).get(key).cloned()
    }

    pub fn instances(&self) -> Vec<Arc<Instance>> {
        lock(&self.insts).values().cloned().collect()
    }

    /// Forgets a running copy: the next build of the mix starts a fresh
    /// one with the slot's saved settings (a reload after a crash).
    pub fn restart(&self, key: &str) {
        lock(&self.insts).remove(key);
    }

    /// Forgets every running copy of plug-in `id` (it was reloaded).
    pub fn forget_plugin(&self, id: &str) {
        lock(&self.insts).retain(|_, i| i.plugin_id() != id);
    }

    /// Keeps only the running copies named in `keep`.
    pub fn retain(&self, keep: &HashSet<String>) {
        lock(&self.insts).retain(|k, _| keep.contains(k));
    }
}

/// The default plug-ins folder under a profile folder.
pub fn plugins_folder(profile: &Path) -> PathBuf {
    profile.join("plugins")
}

/// A slot's settings for a fresh slot of plug-in `lib`: every value at
/// its default.
pub fn fresh_data(lib: &Lib) -> PluginData {
    let mut d = PluginData {
        inst: af2_core::plugin::new_inst(),
        name: lib.info().name.clone(),
        vendor: lib.info().vendor.clone(),
        ..Default::default()
    };
    for p in &lib.info().params {
        d.set_param(p.id, p.default_normalized());
    }
    d
}
