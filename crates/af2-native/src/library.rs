// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Plug-in libraries: found in the plug-ins folder, copied to a private
//! file before loading (so the original is never locked and `cargo build`
//! can write over it), checked, and loaded again when they change.
//!
//! A loaded library is never unloaded: a hot reload loads a fresh copy
//! beside the old one, and instances of the old one finish with it. Rust
//! libraries do not always unload cleanly (thread-local destructors), and
//! a crash on unload is worse than a few megabytes kept.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use af2_plugin::abi;
use af2_plugin::host::{Loaded, PluginInfo};

/// The file name ending of a plug-in library on this system.
pub const EXT: &str = if cfg!(windows) {
    "dll"
} else if cfg!(target_os = "macos") {
    "dylib"
} else {
    "so"
};

/// Whether `path` names a plug-in library for this system.
pub fn is_library(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(EXT))
}

/// When a file was last written, and its size.
pub type Stamp = (SystemTime, u64);

pub fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// One loaded plug-in.
pub struct Lib {
    /// The file in the plug-ins folder (or a name for a built-in one).
    pub path: PathBuf,
    pub loaded: Loaded,
    /// The file's stamp when it was loaded (None: not from a file).
    pub stamp: Option<Stamp>,
    /// Counts loads, so a reloaded plug-in is told from the old one.
    pub generation: u64,
}

impl Lib {
    pub fn info(&self) -> &PluginInfo {
        self.loaded.info()
    }

    pub fn id(&self) -> &str {
        &self.loaded.info().id
    }
}

static GENERATION: AtomicU64 = AtomicU64::new(1);

/// A plug-in from an entry point in this program (tests, or plug-ins
/// built into the app).
pub fn from_entry(entry: abi::EntryFn, path: PathBuf) -> Result<Arc<Lib>, String> {
    // SAFETY: an entry point in this program lives as long as it does.
    let loaded = unsafe { Loaded::from_entry(entry) }.map_err(|e| e.to_string())?;
    Ok(Arc::new(Lib {
        path,
        loaded,
        stamp: None,
        generation: GENERATION.fetch_add(1, Ordering::Relaxed),
    }))
}

/// Copies `path` into `shadow` under a name of its own and loads the
/// copy.
pub fn load(path: &Path, shadow: &Path) -> Result<Arc<Lib>, String> {
    static COPY: AtomicU64 = AtomicU64::new(0);
    let stamp = stamp(path).ok_or_else(|| "The file could not be read.".to_string())?;
    std::fs::create_dir_all(shadow)
        .map_err(|e| format!("The plug-in could not be copied for loading: {e}"))?;
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "plugin".into());
    let copy = shadow.join(format!(
        "{stem}-{}-{}.{EXT}",
        std::process::id(),
        COPY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::copy(path, &copy)
        .map_err(|e| format!("The plug-in could not be copied for loading: {e}"))?;
    // SAFETY: loading a library runs its initialisers; this is what
    // loading a plug-in means. Libraries are never unloaded (see above).
    let lib = unsafe { libloading::Library::new(&copy) }.map_err(|e| {
        let _ = std::fs::remove_file(&copy);
        format!("The library could not be loaded: {e}")
    })?;
    // SAFETY: the symbol is looked up by the name and type the ABI fixes.
    let entry: Option<abi::EntryFn> =
        unsafe { lib.get::<abi::EntryFn>(abi::ENTRY_SYMBOL) }.ok().map(|f| *f);
    let loaded = match entry {
        // SAFETY: on success the library stays loaded for good (below).
        Some(entry) => unsafe { Loaded::from_entry(entry) }.map_err(|e| e.to_string()),
        None => Err(
            "Not an AudiForm 2 plug-in: it has no af2_plugin_entry (add af2_plugin::export!)."
                .to_string(),
        ),
    };
    let loaded = match loaded {
        Ok(l) => l,
        Err(e) => {
            drop(lib);
            let _ = std::fs::remove_file(&copy);
            return Err(e);
        }
    };
    std::mem::forget(lib);
    Ok(Arc::new(Lib {
        path: path.to_path_buf(),
        loaded,
        stamp: Some(stamp),
        generation: GENERATION.fetch_add(1, Ordering::Relaxed),
    }))
}

/// Removes copies earlier runs left behind (copies a running AudiForm 2
/// still has loaded cannot be removed, and stay).
pub fn clean_shadow(shadow: &Path) {
    let mine = format!("-{}-", std::process::id());
    let Ok(rd) = std::fs::read_dir(shadow) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if is_library(&p) && !name.contains(&mine) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// The libraries in `folder` (and in the folders directly inside it, so
/// each plug-in may keep a folder of its own), sorted.
pub fn files(folder: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(folder) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Ok(inner) = std::fs::read_dir(&p) {
                out.extend(inner.flatten().map(|e| e.path()).filter(|p| is_library(p)));
            }
        } else if is_library(&p) {
            out.push(p);
        }
    }
    out.sort();
    out
}

/// What is loaded from the plug-ins folder.
#[derive(Default)]
pub struct Registry {
    pub folder: PathBuf,
    pub shadow: PathBuf,
    pub libs: Vec<Arc<Lib>>,
    /// Files that could not be used, and why.
    pub errors: Vec<(PathBuf, String)>,
    /// Plug-ins added from entry points (kept through rescans).
    pub fixed: Vec<Arc<Lib>>,
    /// Each file's stamp when last looked at (loaded or failed).
    seen: Vec<(PathBuf, Option<Stamp>)>,
}

impl Registry {
    /// Plug-ins from `folder`, copied into `shadow` to load.
    pub fn new(folder: PathBuf, shadow: PathBuf) -> Registry {
        Registry {
            folder,
            shadow,
            ..Default::default()
        }
    }

    /// Every plug-in, fixed ones first.
    pub fn all(&self) -> impl Iterator<Item = &Arc<Lib>> {
        self.fixed.iter().chain(self.libs.iter())
    }

    pub fn find(&self, id: &str) -> Option<Arc<Lib>> {
        self.all().find(|l| l.id() == id).cloned()
    }

    /// Whether a file in the folder was added, removed or written since
    /// it was last looked at. Cheap (directory listing and stamps).
    pub fn changed_on_disk(&self) -> bool {
        let now: Vec<(PathBuf, Option<Stamp>)> = files(&self.folder)
            .into_iter()
            .map(|p| {
                let s = stamp(&p);
                (p, s)
            })
            .collect();
        now != self.seen
    }

    /// Loads what is new or changed in the folder and forgets what is
    /// gone. Returns the ids of plug-ins that were loaded afresh (new or
    /// changed). A changed file that fails to load keeps its old copy
    /// running and says why in `errors`.
    pub fn refresh(&mut self) -> Vec<String> {
        let mut changed = Vec::new();
        let list = files(&self.folder);
        let mut libs: Vec<Arc<Lib>> = Vec::new();
        let mut errors = Vec::new();
        let mut seen = Vec::new();
        for path in list {
            let st = stamp(&path);
            seen.push((path.clone(), st));
            let old = self.libs.iter().find(|l| l.path == path).cloned();
            if let Some(o) = &old {
                if o.stamp == st {
                    libs.push(o.clone());
                    continue;
                }
            }
            // This very file was looked at before and is not the one
            // loaded: it failed then and would fail again.
            if self.seen.iter().any(|(p, s)| *p == path && *s == st) {
                if let Some(e) = self.errors.iter().find(|e| e.0 == path) {
                    errors.push(e.clone());
                }
                if let Some(o) = old {
                    libs.push(o);
                }
                continue;
            }
            match load(&path, &self.shadow) {
                Ok(lib) => {
                    let id = lib.id().to_string();
                    let taken = self.fixed.iter().chain(libs.iter()).any(|l| l.id() == id);
                    if taken {
                        errors.push((
                            path.clone(),
                            format!("Another plug-in already has the id \"{id}\"; this one is left out."),
                        ));
                        if let Some(o) = old {
                            libs.push(o);
                        }
                        continue;
                    }
                    changed.push(id);
                    libs.push(lib);
                }
                Err(e) => {
                    errors.push((path.clone(), e));
                    if let Some(o) = old {
                        libs.push(o);
                    }
                }
            }
        }
        self.libs = libs;
        self.errors = errors;
        self.seen = seen;
        changed
    }
}
