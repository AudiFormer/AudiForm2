// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The plug-ins found on this computer (`plugins.json` in the settings
//! folder) and the scanner that finds them.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::protocol::{
    cid_other_order, parse_scan_output, ClassInfo, ScanLine, ScanResult, SCAN_PREFIX,
};

/// Bumped when older scans must be redone. 2 (Linux only): plug-in
/// windows open there now, so plug-ins scanned as having none are
/// scanned again; Windows scans stand.
pub const SCHEMA_VERSION: u32 = if cfg!(target_os = "linux") { 2 } else { 1 };
/// Bundles scanned side by side.
pub const SCAN_THREADS: usize = 4;
/// One bundle's scan.
pub const SCAN_TIMEOUT: Duration = Duration::from_secs(60);
/// After a scan process ends, how long its pipes may stay open (helper
/// programs it started can hold them).
const PIPE_GRACE: Duration = Duration::from_secs(2);

/// A plug-in and the bundle it is in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub bundle: PathBuf,
    pub info: ClassInfo,
}

impl Found {
    /// The category for menus: the first sub-category after `Fx`, or
    /// "Other".
    pub fn category(&self) -> String {
        let parts: Vec<&str> = self
            .info
            .sub_categories
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("fx"))
            .collect();
        match parts.first() {
            Some(c) if !c.eq_ignore_ascii_case("instrument") => (*c).to_string(),
            _ => "Other".to_string(),
        }
    }

    /// An instrument's kind from its sub-categories (`Instrument|Synth`
    /// is "Synth", `Instrument|Drum` "Drum"), or None when it says none.
    pub fn instrument_kind(&self) -> Option<String> {
        self.info
            .sub_categories
            .split('|')
            .map(str::trim)
            .find(|s| {
                !s.is_empty()
                    && !s.eq_ignore_ascii_case("instrument")
                    && !s.eq_ignore_ascii_case("fx")
                    && !s.eq_ignore_ascii_case("mono")
                    && !s.eq_ignore_ascii_case("stereo")
            })
            .map(str::to_string)
    }

    /// A VST 2 plug-in (see [`crate::vst2`]).
    pub fn is_vst2(&self) -> bool {
        self.info.format == "VST2"
    }

    /// A CLAP plug-in (see [`crate::clap`]).
    pub fn is_clap(&self) -> bool {
        self.info.format == crate::clap::FORMAT
    }

    /// The format's name for lists and badges.
    pub fn format_name(&self) -> &'static str {
        if self.is_clap() {
            "CLAP"
        } else if self.is_vst2() {
            "VST2"
        } else {
            "VST3"
        }
    }

    /// The name for lists: VST 2 and CLAP plug-ins are marked.
    pub fn label(&self) -> String {
        if self.is_vst2() {
            format!("{} (VST2)", self.info.name)
        } else if self.is_clap() {
            format!("{} (CLAP)", self.info.name)
        } else {
            self.info.name.clone()
        }
    }

    pub fn maker(&self) -> String {
        let v = self.info.vendor.trim();
        if v.is_empty() {
            "Unknown maker".into()
        } else {
            v.to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub bundle: PathBuf,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Registry {
    pub schema_version: u32,
    /// Folders the user added.
    pub folders: Vec<PathBuf>,
    /// Standard folders the user turned off.
    pub skipped: Vec<PathBuf>,
    pub plugins: Vec<Found>,
    pub failed: Vec<Failed>,
    /// Each scanned bundle's modified time (seconds), so a rescan skips
    /// bundles that did not change.
    pub stamps: BTreeMap<PathBuf, u64>,
    /// Makers whose plug-ins each run in a process of their own (lower
    /// case). Every other maker's plug-ins share one process.
    pub separate_makers: Vec<String>,
    /// Plug-ins (class ids) the user turned off: not offered in menus.
    pub disabled: Vec<String>,
    /// Windows plug-ins found in the scanned folders that this system
    /// can't load (off Windows; empty on Windows), as of the last scan,
    /// leaving out ones a bridge such as yabridge already offers.
    pub windows_only: Vec<PathBuf>,
    /// Set when the file was from an older scanner (a rescan is due).
    #[serde(skip)]
    pub stale: bool,
}

impl Default for Registry {
    fn default() -> Self {
        Registry {
            schema_version: SCHEMA_VERSION,
            folders: Vec::new(),
            skipped: Vec::new(),
            plugins: Vec::new(),
            failed: Vec::new(),
            stamps: BTreeMap::new(),
            separate_makers: Vec::new(),
            disabled: Vec::new(),
            windows_only: Vec::new(),
            stale: false,
        }
    }
}

/// The standard VST3 folders of this system, then the CLAP ones (and
/// those `CLAP_PATH` names), then the usual VST 2 folders.
pub fn standard_folders() -> Vec<PathBuf> {
    let mut out = vst3_folders();
    for f in crate::clap::folders().into_iter().chain(vst2_folders()) {
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// The usual VST 2 folders on Windows: the ones hosts and installers
/// default to, and the folder named in the registry (`HKLM\SOFTWARE\VST`,
/// `VSTPluginsPath`), when they exist. Only 64-bit DLLs in them are used
/// (32-bit ones are often installed under Program Files (x86) too).
pub fn vst2_folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "linux") {
        return linux_vst2_folders(
            std::env::var_os("VST_PATH").as_deref(),
            std::env::var_os("HOME").as_deref(),
        )
        .into_iter()
        .filter(|f| f.is_dir())
        .collect();
    }
    if !cfg!(windows) {
        return out;
    }
    let env = |k: &str, d: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(d))
    };
    let pf = env("ProgramFiles", r"C:\Program Files");
    let pf86 = env("ProgramFiles(x86)", r"C:\Program Files (x86)");
    let common = env("CommonProgramFiles", r"C:\Program Files\Common Files");
    let mut all = vec![
        pf.join("VSTPlugins"),
        pf.join("Steinberg").join("VSTPlugins"),
        pf.join("Common Files").join("VST2"),
        common.join("VST2"),
        common.join("Steinberg").join("VST2"),
        pf86.join("Steinberg").join("VstPlugins"),
        pf86.join("VstPlugins"),
    ];
    all.extend(registry_vst2_path());
    for f in all {
        let known = out.iter().any(|o| {
            o.to_string_lossy()
                .eq_ignore_ascii_case(&f.to_string_lossy())
        });
        if !known && f.is_dir() {
            out.push(f);
        }
    }
    out
}

/// The VST 2 folders Linux plug-ins install to and hosts read: those
/// `VST_PATH` names first, then `~/.vst`, `~/.lxvst` and the system's
/// `vst` and `lxvst` folders (whether they exist or not).
pub fn linux_vst2_folders(
    vst_path: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = vst_path
        .map(|p| {
            std::env::split_paths(p)
                .filter(|f| !f.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default();
    if let Some(h) = home {
        all.push(Path::new(h).join(".vst"));
        all.push(Path::new(h).join(".lxvst"));
    }
    for root in ["/usr/lib", "/usr/local/lib"] {
        all.push(Path::new(root).join("vst"));
        all.push(Path::new(root).join("lxvst"));
    }
    let mut out = Vec::new();
    for f in all {
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// `VSTPluginsPath` under `HKLM\SOFTWARE\VST`, where many installers
/// put VST 2 plug-ins.
fn registry_vst2_path() -> Option<PathBuf> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::{
            RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
        };
        let key: Vec<u16> = "SOFTWARE\\VST\0".encode_utf16().collect();
        let name: Vec<u16> = "VSTPluginsPath\0".encode_utf16().collect();
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let r = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        );
        if r != 0 {
            return None;
        }
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..n]);
        let s = s.trim();
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
    #[cfg(not(windows))]
    None
}

fn vst3_folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        let common = std::env::var_os("CommonProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\Common Files"));
        out.push(common.join("VST3"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            out.push(
                PathBuf::from(local)
                    .join("Programs")
                    .join("Common")
                    .join("VST3"),
            );
        }
    } else if cfg!(target_os = "macos") {
        out.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
        if let Some(h) = std::env::var_os("HOME") {
            out.push(PathBuf::from(h).join("Library/Audio/Plug-Ins/VST3"));
        }
    } else {
        if let Some(h) = std::env::var_os("HOME") {
            out.push(PathBuf::from(h).join(".vst3"));
        }
        out.push(PathBuf::from("/usr/lib/vst3"));
        out.push(PathBuf::from("/usr/local/lib/vst3"));
        // In a Flatpak the system's own folders are under /run/host.
        if std::env::var_os("FLATPAK_ID").is_some() {
            out.push(PathBuf::from("/run/host/usr/lib/vst3"));
            out.push(PathBuf::from("/run/host/usr/local/lib/vst3"));
        }
        // And the ones `VST3_PATH` names, as for `CLAP_PATH`.
        if let Some(p) = std::env::var_os("VST3_PATH") {
            for f in std::env::split_paths(&p) {
                if !f.as_os_str().is_empty() && !out.contains(&f) {
                    out.push(f);
                }
            }
        }
    }
    out
}

/// Whether a bundle found in a folder is one this system can load. On
/// Windows every one is tried (a failure is listed). Elsewhere a bundle
/// holding no library for this system (a Windows-only `.vst3`, a Windows
/// `.clap` copied over) is passed over quietly.
fn loadable_here(p: &Path) -> bool {
    if cfg!(windows) {
        return true;
    }
    let lib = crate::host::module::library_path(p);
    if crate::clap::is_clap_path(p) {
        // A `.clap` is the library itself.
        return lib.is_file() && crate::elf::is_elf(&lib);
    }
    // A VST3 bundle: a folder holding `Contents/<arch>-linux/<name>.so`
    // (a single-file `.vst3` is a Windows plug-in).
    p.is_dir() && lib.is_file() && crate::elf::is_elf(&lib)
}

/// Whether `path` starts like a Windows executable or DLL.
fn is_pe(path: &Path) -> bool {
    let mut head = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))
        .is_ok()
        && &head == b"MZ"
}

/// Whether a plug-in found in a folder is a Windows one that this system
/// can't load: a `.vst3` (folder or single file) or `.clap` holding only
/// a Windows library, or a 64- or 32-bit Windows VST 2 DLL. Never on
/// Windows itself.
fn windows_only(p: &Path) -> bool {
    if cfg!(windows) {
        return false;
    }
    let ext = p
        .extension()
        .map(|x| x.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "vst3" | "clap" if loadable_here(p) => false,
        "vst3" if p.is_dir() => ["x86_64-win", "arm64-win", "arm64ec-win", "x86-win"]
            .iter()
            .filter_map(|arch| std::fs::read_dir(p.join("Contents").join(arch)).ok())
            .flat_map(|rd| rd.flatten())
            .any(|e| e.path().is_file() && is_pe(&e.path())),
        "vst3" | "clap" => p.is_file() && is_pe(p),
        "dll" => std::fs::File::open(p)
            .ok()
            .and_then(|mut f| crate::vst2::read_pe(&mut f))
            .is_some_and(|i| {
                i.exports
                    .iter()
                    .any(|e| e == "VSTPluginMain" || e == "main" || e == "MAIN")
            }),
        _ => false,
    }
}

/// The Windows plug-ins under `dir` (as [`find_bundles`] looks) that this
/// system can't load. Always empty on Windows.
pub fn find_windows_only(dir: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else {
            return;
        };
        let mut items: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        items.sort();
        for p in items {
            let bundle = p.extension().is_some_and(|x| {
                x.eq_ignore_ascii_case("vst3") || x.eq_ignore_ascii_case("clap")
            });
            if bundle || p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")) {
                if windows_only(&p) {
                    out.push(p);
                }
            } else if p.is_dir() && depth > 0 {
                walk(&p, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    if !cfg!(windows) {
        walk(dir, 4, &mut out);
    }
    out
}

/// The Windows plug-ins in `folders` that this system can't load, leaving
/// out each one a loadable plug-in of the same name stands in for (what
/// yabridge makes of it). Always empty on Windows.
pub fn windows_only_in(folders: &[PathBuf]) -> Vec<PathBuf> {
    if cfg!(windows) {
        return Vec::new();
    }
    let stem = |p: &Path| {
        p.file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let bridged: std::collections::HashSet<String> = folders
        .iter()
        .flat_map(|f| find_bundles(f))
        .map(|b| stem(&b))
        .collect();
    let mut out: Vec<PathBuf> = Vec::new();
    for f in folders {
        for w in find_windows_only(f) {
            if !bridged.contains(&stem(&w)) && !out.contains(&w) {
                out.push(w);
            }
        }
    }
    out
}

/// Every `.vst3` bundle (folder or file) and `.clap` under `dir`, four
/// levels deep, sorted, and every VST 2 plug-in library (a DLL on
/// Windows, a `.so` on Linux; 64-bit, exporting its entry point; read
/// from the file, not loaded). Off Windows, bundles with no library for
/// this system are left out.
pub fn find_bundles(dir: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else {
            return;
        };
        let mut items: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        items.sort();
        for p in items {
            let is_vst3 = p
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("vst3"));
            if is_vst3 || crate::clap::is_clap_path(&p) {
                if loadable_here(&p) {
                    out.push(p);
                }
            } else if (cfg!(windows) || cfg!(target_os = "linux")) && crate::vst2::is_vst2_dll(&p) {
                out.push(p);
            } else if p.is_dir() && depth > 0 {
                walk(&p, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 4, &mut out);
    out
}

fn stamp(p: &Path) -> u64 {
    // A bundle folder's own time rarely changes on update; its library
    // does.
    let lib = crate::host::module::library_path(p);
    std::fs::metadata(&lib)
        .or_else(|_| std::fs::metadata(p))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

impl Registry {
    pub fn load(path: &Path) -> Registry {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Registry::default();
        };
        let mut r: Registry = serde_json::from_str(&text).unwrap_or_default();
        if r.schema_version != SCHEMA_VERSION {
            r.stamps.clear();
            r.stale = true;
            r.schema_version = SCHEMA_VERSION;
        }
        r.dedupe();
        r
    }

    /// Saves atomically (a temporary file renamed over the old one).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    /// The folders a scan looks in.
    pub fn scan_folders(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = standard_folders()
            .into_iter()
            .filter(|f| !self.skipped.contains(f))
            .collect();
        for f in &self.folders {
            if !out.contains(f) {
                out.push(f.clone());
            }
        }
        out
    }

    /// One entry per class id (in either byte order), preferring a copy
    /// read in full. Two copies of one plug-in confused the menus.
    pub fn dedupe(&mut self) {
        let mut out: Vec<Found> = Vec::new();
        for f in std::mem::take(&mut self.plugins) {
            let id = f.info.cid.to_ascii_uppercase();
            match out
                .iter_mut()
                .find(|o| o.info.cid.eq_ignore_ascii_case(&id))
            {
                Some(o) => {
                    if o.info.note.is_some() && f.info.note.is_none() {
                        *o = f;
                    }
                }
                None => out.push(f),
            }
        }
        self.plugins = out;
    }

    /// A plug-in by class id (either byte order, any case).
    pub fn find(&self, cid: &str) -> Option<&Found> {
        let other = cid_other_order(cid).unwrap_or_default();
        self.plugins.iter().find(|f| {
            f.info.cid.eq_ignore_ascii_case(cid) || f.info.cid.eq_ignore_ascii_case(&other)
        })
    }

    pub fn is_disabled(&self, cid: &str) -> bool {
        self.disabled.iter().any(|d| d.eq_ignore_ascii_case(cid))
    }

    pub fn set_disabled(&mut self, cid: &str, off: bool) {
        self.disabled.retain(|d| !d.eq_ignore_ascii_case(cid));
        if off {
            self.disabled.push(cid.to_ascii_uppercase());
        }
    }

    /// Effects (not instruments) the user has not turned off.
    pub fn effects(&self) -> Vec<&Found> {
        let mut v: Vec<&Found> = self
            .plugins
            .iter()
            .filter(|f| !f.info.instrument && !self.is_disabled(&f.info.cid))
            .collect();
        v.sort_by_key(|f| {
            (
                f.category().to_lowercase(),
                f.maker().to_lowercase(),
                f.info.name.to_lowercase(),
            )
        });
        v
    }

    /// Instruments the user has not turned off, by maker, then name.
    pub fn instruments(&self) -> Vec<&Found> {
        let mut v: Vec<&Found> = self
            .plugins
            .iter()
            .filter(|f| f.info.instrument && !self.is_disabled(&f.info.cid))
            .collect();
        v.sort_by_key(|f| (f.maker().to_lowercase(), f.info.name.to_lowercase()));
        v
    }

    /// Every maker with plug-ins here, sorted.
    pub fn makers(&self) -> Vec<String> {
        let mut m: Vec<String> = self.plugins.iter().map(Found::maker).collect();
        m.sort_by_key(|s| s.to_lowercase());
        m.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        m
    }

    pub fn runs_separately(&self, maker: &str) -> bool {
        let m = maker.trim().to_lowercase();
        self.separate_makers.contains(&m)
    }

    pub fn set_separate(&mut self, maker: &str, separate: bool) {
        let m = maker.trim().to_lowercase();
        self.separate_makers.retain(|s| *s != m);
        if separate {
            self.separate_makers.push(m);
        }
    }

    /// Takes one bundle's scan into the registry.
    pub fn take_scan(&mut self, bundle: &Path, r: ScanResult) {
        self.plugins.retain(|f| f.bundle != bundle);
        self.failed.retain(|f| f.bundle != bundle);
        let complete = r.error.is_none() && r.classes.iter().all(|c| c.note.is_none());
        if let Some(error) = r.error {
            self.failed.push(Failed {
                bundle: bundle.to_path_buf(),
                error,
            });
        }
        for c in r.classes {
            self.plugins.push(Found {
                bundle: bundle.to_path_buf(),
                info: c,
            });
        }
        // Failed and partly read bundles are tried again next time.
        if complete {
            self.stamps.insert(bundle.to_path_buf(), stamp(bundle));
        } else {
            self.stamps.remove(bundle);
        }
        self.dedupe();
    }

    /// The bundles a scan should read: all, or only new and changed ones.
    pub fn due(&self, all: bool) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for folder in self.scan_folders() {
            for b in find_bundles(&folder) {
                if out.contains(&b) {
                    continue;
                }
                let fresh = self.stamps.get(&b).is_some_and(|s| *s == stamp(&b));
                if all || !fresh {
                    out.push(b);
                }
            }
        }
        out
    }

    /// Notes the Windows plug-ins in the scanned folders that this system
    /// can't load (see [`windows_only_in`]). Reads the folders, so a scan
    /// runs it off the interface thread.
    pub fn note_windows_only(&mut self) {
        self.windows_only = windows_only_in(&self.scan_folders());
    }

    /// Forgets plug-ins whose bundles are gone.
    pub fn forget_missing(&mut self) {
        self.plugins.retain(|f| f.bundle.exists());
        self.failed.retain(|f| f.bundle.exists());
        self.stamps.retain(|b, _| b.exists());
    }
}

/// Progress of a running scan, shared with the interface.
#[derive(Default)]
pub struct ScanProgress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub current: Mutex<String>,
    pub stop: AtomicBool,
    pub finished: AtomicBool,
}

/// Reads a pipe on a thread while the process runs (a pipe holds only a
/// few KB; a scan of a plug-in with many controls prints far more).
fn drain<R: Read + Send + 'static>(
    r: R,
    done_flag: Option<Arc<AtomicBool>>,
) -> (Arc<Mutex<String>>, std::sync::mpsc::Receiver<()>) {
    let text = Arc::new(Mutex::new(String::new()));
    let (tx, rx) = std::sync::mpsc::channel();
    let t = text.clone();
    std::thread::spawn(move || {
        let mut br = BufReader::new(r);
        let mut line = Vec::new();
        while let Ok(n) = br.read_until(b'\n', &mut line) {
            if n == 0 {
                break;
            }
            let s = String::from_utf8_lossy(&line).into_owned();
            if let Some(f) = &done_flag {
                if s.trim_end().strip_prefix(SCAN_PREFIX).is_some_and(|j| {
                    matches!(serde_json::from_str::<ScanLine>(j), Ok(ScanLine::Done))
                }) {
                    f.store(true, Ordering::SeqCst);
                }
            }
            t.lock().unwrap().push_str(&s);
            line.clear();
        }
        let _ = tx.send(());
    });
    (text, rx)
}

/// Scans one bundle in a scan process (`exe --plugin-scan <bundle>`).
pub fn scan_bundle(exe: &Path, bundle: &Path, timeout: Duration, stop: &AtomicBool) -> ScanResult {
    let mut cmd = Command::new(exe);
    cmd.arg("--plugin-scan")
        .arg(bundle)
        .arg("--parent")
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => {
            crate::bind_to_app(&c);
            c
        }
        Err(e) => {
            return ScanResult {
                error: Some(format!("The scanner could not start: {e}")),
                ..Default::default()
            }
        }
    };
    let said_done = Arc::new(AtomicBool::new(false));
    let (out, out_end) = drain(child.stdout.take().unwrap(), Some(said_done.clone()));
    let (err, err_end) = drain(child.stderr.take().unwrap(), None);
    let start = Instant::now();
    let mut exit = None;
    let mut stopped = false;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => {
                exit = s.code();
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        // A scan that said "done" is finished, even if it hangs on exit.
        if said_done.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
            exit = Some(0);
            break;
        }
        if start.elapsed() > timeout || stop.load(Ordering::SeqCst) {
            stopped = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    // Helper programs may keep the pipes open: wait a little, no more.
    let _ = out_end.recv_timeout(PIPE_GRACE);
    let _ = err_end.recv_timeout(Duration::from_millis(200));
    let stdout = out.lock().unwrap().clone();
    let stderr = err.lock().unwrap().clone();
    let mut r = parse_scan_output(&stdout, &stderr, exit);
    if stopped && !r.done {
        let why = if stop.load(Ordering::SeqCst) {
            "The scan was stopped before it finished."
        } else {
            "It took too long to read (over a minute), so it was skipped."
        };
        if r.classes.is_empty() {
            r.error = Some(why.into());
        }
    }
    r
}

/// Scans `bundles` (four at a time) into `reg`, reporting to `progress`.
pub fn scan_into(
    reg: &Mutex<Registry>,
    exe: &Path,
    bundles: Vec<PathBuf>,
    progress: &ScanProgress,
) {
    progress.total.store(bundles.len(), Ordering::SeqCst);
    progress.done.store(0, Ordering::SeqCst);
    let queue = Mutex::new(bundles.into_iter());
    std::thread::scope(|s| {
        for _ in 0..SCAN_THREADS {
            s.spawn(|| loop {
                if progress.stop.load(Ordering::SeqCst) {
                    return;
                }
                let Some(b) = queue.lock().unwrap().next() else {
                    return;
                };
                *progress.current.lock().unwrap() = b
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let r = scan_bundle(exe, &b, SCAN_TIMEOUT, &progress.stop);
                // A stopped bundle stays unstamped, to be read next time.
                if !(progress.stop.load(Ordering::SeqCst) && !r.done) {
                    reg.lock().unwrap().take_scan(&b, r);
                }
                progress.done.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    progress.finished.store(true, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(cid: &str, note: Option<&str>) -> Found {
        Found {
            bundle: PathBuf::from(format!("{cid}.vst3")),
            info: ClassInfo {
                cid: cid.into(),
                name: cid.into(),
                sub_categories: "Fx|Dynamics".into(),
                note: note.map(str::to_string),
                ..Default::default()
            },
        }
    }

    #[test]
    fn duplicate_ids_are_listed_once_preferring_a_full_read() {
        let mut r = Registry::default();
        let id = "0123456789ABCDEF0123456789ABCDEF";
        r.plugins = vec![
            found(id, Some("partly")),
            found(&id.to_lowercase(), None),
            found("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF", None),
        ];
        r.dedupe();
        assert_eq!(r.plugins.len(), 2);
        assert!(r.plugins[0].info.note.is_none());
        // Found by either byte order.
        let other = cid_other_order(id).unwrap();
        assert!(r.find(&other).is_some());
        assert!(r.find(id).is_some());
    }

    #[test]
    fn categories_makers_and_switches() {
        let mut f = found("A", None);
        assert_eq!(f.category(), "Dynamics");
        f.info.sub_categories = "Fx".into();
        assert_eq!(f.category(), "Other");
        assert_eq!(f.maker(), "Unknown maker");
        let mut r = Registry::default();
        r.set_separate(" Waves ", true);
        assert!(r.runs_separately("WAVES"));
        r.set_separate("waves", false);
        assert!(!r.runs_separately("Waves"));
        r.plugins.push(found("B", None));
        r.set_disabled("b", true);
        assert!(r.effects().is_empty());
        r.set_disabled("B", false);
        assert_eq!(r.effects().len(), 1);
    }

    // `VST_PATH` is split as the system splits paths (`:` here).
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_vst2_folders_follow_vst_path_then_the_usual_ones() {
        use std::ffi::OsStr;
        let f = linux_vst2_folders(
            Some(OsStr::new("/opt/a:/opt/b::/usr/lib/vst")),
            Some(OsStr::new("/home/x")),
        );
        let want: Vec<PathBuf> = [
            "/opt/a",
            "/opt/b",
            "/usr/lib/vst",
            "/home/x/.vst",
            "/home/x/.lxvst",
            "/usr/lib/lxvst",
            "/usr/local/lib/vst",
            "/usr/local/lib/lxvst",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(f, want, "in order, once each, empty entries left out");
        assert_eq!(linux_vst2_folders(None, None).len(), 4);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_folders_and_bundles() {
        let v3 = vst3_folders();
        for f in ["/usr/lib/vst3", "/usr/local/lib/vst3"] {
            assert!(v3.contains(&PathBuf::from(f)), "{v3:?}");
        }
        let cl = crate::clap::folders();
        for f in ["/usr/lib/clap", "/usr/local/lib/clap"] {
            assert!(cl.contains(&PathBuf::from(f)), "{cl:?}");
        }
        if let Some(h) = std::env::var_os("HOME") {
            assert!(v3.contains(&Path::new(&h).join(".vst3")));
            assert!(cl.contains(&Path::new(&h).join(".clap")));
        }

        use crate::elf::{host_machine, tests::fake_so};
        let dir = std::env::temp_dir().join(format!("af2-bundles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mk = |rel: &str, bytes: &[u8]| {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        };
        let elf = fake_so(true, host_machine(), &["GetPluginFactory", "ModuleEntry"]);
        let arch = if cfg!(target_arch = "aarch64") {
            "aarch64-linux"
        } else {
            "x86_64-linux"
        };
        mk(&format!("Good.vst3/Contents/{arch}/Good.so"), &elf);
        mk(
            "WinOnly.vst3/Contents/x86_64-win/WinOnly.vst3",
            b"MZ windows",
        );
        mk("Single.vst3", b"MZ a single-file Windows VST3");
        mk(
            "Synth.clap",
            &fake_so(true, host_machine(), &["clap_entry"]),
        );
        mk("Win.clap", b"MZ a Windows CLAP");
        mk(
            "deep/er/Fx.so",
            &fake_so(true, host_machine(), &["VSTPluginMain"]),
        );
        mk(
            "helper.so",
            &fake_so(true, host_machine(), &["helper_init"]),
        );
        mk("Win.dll", b"MZ a Windows VST2");
        let found: Vec<String> = find_bundles(&dir)
            .iter()
            .map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(found, ["Good.vst3", "Synth.clap", "deep/er/Fx.so"]);
        let lib = crate::host::module::library_path(&dir.join("Good.vst3"));
        assert!(lib.ends_with(format!("Contents/{arch}/Good.so")));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Windows plug-ins in a scanned folder are noted (not scanned), except
    /// those a loadable plug-in of the same name stands in for.
    #[cfg(target_os = "linux")]
    #[test]
    fn windows_plugins_are_noted_unless_bridged() {
        use crate::elf::{host_machine, tests::fake_so};
        let dir = std::env::temp_dir().join(format!("af2-winonly-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mk = |rel: &str, bytes: &[u8]| {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        };
        mk("Synth V/x64/Synth V.vst3", b"MZ a single-file Windows VST3");
        mk("Bundle.vst3/Contents/x86_64-win/Bundle.vst3", b"MZ windows");
        mk("Win.clap", b"MZ a Windows CLAP");
        mk("helper.dll", b"MZ not a plug-in");
        mk("notes.vst3", b"not a plug-in at all");
        // What yabridge makes of a Windows plug-in: a Linux bundle of the
        // same name, with the Windows library beside it.
        let so = fake_so(true, host_machine(), &["GetPluginFactory", "ModuleEntry"]);
        mk("Bridged.vst3/Contents/x86_64-linux/Bridged.so", &so);
        mk("Bridged.vst3/Contents/x86_64-win/Bridged.vst3", b"MZ windows");
        mk("win/Bridged.vst3", b"MZ the original");
        let rel = |v: Vec<PathBuf>| -> Vec<String> {
            v.iter()
                .map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            rel(find_windows_only(&dir)),
            ["Bundle.vst3", "Synth V/x64/Synth V.vst3", "Win.clap", "win/Bridged.vst3"]
        );
        let mut r = Registry {
            folders: vec![dir.clone()],
            skipped: standard_folders(),
            ..Registry::default()
        };
        r.note_windows_only();
        assert_eq!(
            rel(r.windows_only.clone()),
            ["Bundle.vst3", "Synth V/x64/Synth V.vst3", "Win.clap"]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saves_atomically_and_old_files_ask_for_a_rescan() {
        let dir = std::env::temp_dir().join(format!("af2-reg-{}", std::process::id()));
        let p = dir.join("plugins.json");
        let mut r = Registry::default();
        r.plugins.push(found("A", None));
        r.stamps.insert("A.vst3".into(), 5);
        r.save(&p).unwrap();
        let back = Registry::load(&p);
        assert_eq!(back.plugins, r.plugins);
        assert!(!back.stale);
        std::fs::write(&p, r#"{"schema_version":0,"stamps":{"x":1}}"#).unwrap();
        let old = Registry::load(&p);
        assert!(old.stale && old.stamps.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
