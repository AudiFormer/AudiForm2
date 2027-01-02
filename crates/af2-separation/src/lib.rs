// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! AI stem separation.
//!
//! The neural networks run in AudiForm 2's own AI engine
//! (`audiform2-enhance`, see [`enhance_engine`]): the listed models and the
//! ones the user imports alike. It is started on the first Separate and
//! kept for the session, with the model it loaded last.
//!
//! Where things live: Audiform2 keeps its own folder, and also finds the
//! models an existing Audiform install already downloaded, so nothing is
//! fetched twice.
//!
//! The model list grouping and score text, the checksum check, and removal
//! are ported from Audiform's Audio Separation
//! (`src-tauri/src/separation/`, `src/app/separation.ts`; see
//! docs/clean-room.md).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use af2_core::AudioBuffer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub mod enhance_engine;
pub mod import;
pub mod multichannel;
pub mod parts;
pub mod upmix;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Stem {
    pub name: String,
    /// Its published score, if there is one.
    #[serde(default)]
    pub sdr: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub category: String,
    pub sdr: Option<f32>,
    #[serde(default)]
    pub sdr_note: String,
    pub target_name: String,
    pub rest_name: String,
    #[serde(default)]
    pub stems: Vec<Stem>,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub page: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub licence: String,
    /// Super-resolution models: the input cutoffs they can work from
    /// (where the recording's sound stops; they rebuild what is above).
    /// AudiForm 2 measures it or takes the user's, and sends it in the
    /// job as `spec.input_cutoff_hz`.
    #[serde(default)]
    pub cutoff: Option<CutoffRange>,
    /// "native": AudiForm 2's engine runs it (`af2-enhance`, kind
    /// `spec.arch`); "plugin": a plug-in does (see [`Model::plugin`]).
    #[serde(default)]
    pub runner: String,
    /// Not listed: one of another entry's [`Model::variants`].
    #[serde(default)]
    pub hidden: bool,
    /// Versions of this model trained for other input cutoffs (their ids;
    /// see [`pick_variant`]).
    #[serde(default)]
    pub variants: Vec<String>,
    /// The cutoff this file was trained to rebuild from, in Hz.
    #[serde(default)]
    pub input_cutoff_hz: Option<f32>,
    /// Diffusion models: the step counts offered (fewer is faster, more a
    /// little finer); the middle one is the usual. Sent as `spec.steps`.
    #[serde(default)]
    pub steps: Vec<u32>,
    /// Imported by the user (see [`import`]): listed under its own heading,
    /// and Remove also takes it off the list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
    /// The kind (of [`KINDS`]) the user listed an imported model under;
    /// empty for [`IMPORTED`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// A vocal-parts splitter: its outputs are the parts it hears in pitch
    /// order, highest first, the unused ones near-silent. The user picks
    /// how many parts come back (see [`parts`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parts_splitter: bool,
    /// For a parts splitter, the parts the user asked for this run (None
    /// is Auto: every part heard). Not part of the catalog.
    #[serde(skip)]
    pub parts: Option<usize>,
    /// The drum kit splitter to run on this model's Drums stem afterwards
    /// (the user's choice for this run). Not part of the catalog.
    #[serde(skip)]
    pub then_drums: Option<Box<Model>>,
    /// The stems wanted this run, by number (the user's choice; None is
    /// all). Not part of the catalog. See [`Model::with_stems`].
    #[serde(skip)]
    pub keep: Option<Vec<usize>>,
    /// With [`Model::keep`]: also what the kept stems leave of the
    /// recording, as one file. Not part of the catalog.
    #[serde(skip)]
    pub everything_else: bool,
    /// For a center and wide model, one 5.1 file instead of the two (see
    /// [`upmix`]). Not part of the catalog.
    #[serde(skip)]
    pub surround: bool,
    /// With [`Model::surround`], for a center and wide model: another model
    /// whose surrounds and LFE go in the file. Not part of the catalog.
    #[serde(skip)]
    pub surrounds_by: Option<Box<Model>>,
    pub spec: Value,
}

/// The input cutoffs a model takes, in Hz.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CutoffRange {
    pub min_hz: f32,
    pub max_hz: f32,
}

impl CutoffRange {
    pub fn clamp(&self, hz: f32) -> f32 {
        hz.clamp(self.min_hz, self.max_hz)
    }
}

/// The version of `m` to run for a recording whose sound stops at
/// `cutoff` Hz: the one trained for the highest cutoff not above it (so
/// it rebuilds everything missing), or the lowest when it is below them
/// all. `m` itself when it has no versions or nothing is known.
pub fn pick_variant(catalog: &[Model], m: &Model, cutoff: Option<f32>) -> Model {
    let Some(hz) = cutoff else { return m.clone() };
    let mut all: Vec<&Model> = std::iter::once(m)
        .chain(m.variants.iter().filter_map(|id| catalog.iter().find(|x| &x.id == id)))
        .filter(|x| x.input_cutoff_hz.is_some())
        .collect();
    if all.is_empty() {
        return m.clone();
    }
    all.sort_by(|a, b| a.input_cutoff_hz.partial_cmp(&b.input_cutoff_hz).unwrap());
    let best = all
        .iter()
        .rev()
        .find(|x| x.input_cutoff_hz.unwrap() <= hz * 1.02)
        .unwrap_or(&all[0]);
    (*best).clone()
}

impl Model {
    pub fn native(&self) -> bool {
        self.runner == "native"
    }

    /// A model AudiForm 2 runs itself that splits stems (a stereo pair in,
    /// several stereo stems out) rather than enhancing.
    pub fn splits(&self) -> bool {
        self.native() && !self.stems.is_empty() && !self.makes_midi()
    }

    /// A model that writes down the notes it hears: its result is a MIDI
    /// file, not sound (`spec.midi`).
    pub fn makes_midi(&self) -> bool {
        self.spec["midi"] == json!(true)
    }

    /// The native plug-in that runs it (runner "plugin", `spec.plugin`):
    /// such a model has no file of its own; installing the plug-in is its
    /// download.
    pub fn plugin(&self) -> Option<&str> {
        (self.runner == "plugin").then(|| self.spec["plugin"].as_str()).flatten()
    }

    /// An imported model as the list describes its own: those saved before
    /// AudiForm 2's engine ran them name their kind "mel" or "bs", and a
    /// two-way one has no stems, only a target and the rest.
    pub(crate) fn brought_up_to_date(mut self) -> Model {
        // (One instrument and the rest: that instrument's tab, if any.)
        self.category = match self.output_names().as_slice() {
            [first, _] if self.category == "Instruments" && TABS.contains(&first.as_str()) => first.clone(),
            _ => tab_named(&self.category).into(),
        };
        if !self.runner.is_empty() {
            return self;
        }
        let arch = match self.spec["arch"].as_str() {
            Some("mel") => "mel-roformer",
            Some("bs") => "bs-roformer",
            _ => return self,
        };
        self.runner = "native".into();
        self.spec["arch"] = json!(arch);
        if self.stems.is_empty() {
            self.stems = [&self.target_name, &self.rest_name].map(|n| Stem { name: n.clone(), sdr: None }).into();
            self.spec["rest"] = json!(true);
            self.spec["keep"] = json!([0]);
        }
        self
    }

    /// Names of the results, in output order.
    pub fn output_names(&self) -> Vec<String> {
        if self.stems.is_empty() {
            vec![self.target_name.clone(), self.rest_name.clone()]
        } else {
            let mut names: Vec<String> = match &self.keep {
                Some(k) => k.iter().filter_map(|&i| self.stems.get(i)).map(|s| s.name.clone()).collect(),
                None => self.stems.iter().map(|s| s.name.clone()).collect(),
            };
            if self.keep.is_some() && self.everything_else {
                names.push(EVERYTHING_ELSE.into());
            }
            names
        }
    }

    /// Whether the user can pick which of its stems to make: AudiForm 2's
    /// own splitters with more than a stem and the rest.
    pub fn picks_stems(&self) -> bool {
        self.splits() && !self.parts_splitter && self.stems.len() > 2
    }

    /// This model making all its stems but those named in `off`, and with
    /// `everything_else` what they leave of the recording as one more file
    /// (models with stems to pick only).
    pub fn with_stems(&self, off: &[String], everything_else: bool) -> Model {
        let mut m = self.clone();
        if self.picks_stems() {
            let keep: Vec<usize> = (0..self.stems.len()).filter(|&i| !off.contains(&self.stems[i].name)).collect();
            if keep.len() < self.stems.len() {
                m.keep = Some(keep);
                m.everything_else = everything_else;
            }
        }
        m
    }

    /// This model with the input cutoff `hz` in its job (models without a
    /// cutoff setting are left as they are). The value is kept to what
    /// the model takes.
    pub fn with_cutoff(&self, hz: Option<f32>) -> Model {
        let mut m = self.clone();
        if let (Some(r), Some(hz)) = (self.cutoff, hz) {
            m.spec["input_cutoff_hz"] = json!(r.clamp(hz).round());
        }
        m
    }

    /// This model with `steps` diffusion steps in its job (one of those it
    /// offers; others are left as they are).
    pub fn with_steps(&self, steps: Option<u32>) -> Model {
        let mut m = self.clone();
        if let Some(n) = steps.filter(|n| self.steps.contains(n)) {
            m.spec["steps"] = json!(n);
        }
        m
    }

    /// This model asking for `n` parts (parts splitters only; None is
    /// Auto).
    pub fn with_parts(&self, n: Option<usize>) -> Model {
        let mut m = self.clone();
        if self.parts_splitter {
            m.parts = n.filter(|n| (1..=self.output_names().len()).contains(n));
        }
        m
    }

    /// Whether a 5.1 file can be made from its stems: a stereo mix's center
    /// and wide, or its speakers.
    pub fn upmixes(&self) -> bool {
        self.splits() && (self.stems.iter().map(|s| s.name.as_str()).eq(["Center", "Wide"]) || self.gives_speakers())
    }

    /// Whether its stems are the speakers of a 5.1 mix, each as a stereo
    /// pair.
    pub fn gives_speakers(&self) -> bool {
        self.stems.iter().map(|s| s.name.as_str()).eq(upmix::SPEAKERS)
    }

    /// This model making one 5.1 file of its stems (others are left as
    /// they are).
    pub fn with_surround(&self, on: bool) -> Model {
        let mut m = self.clone();
        m.surround = on && self.upmixes();
        if m.surround && self.gives_speakers() {
            // The file needs every speaker, picked or not.
            (m.keep, m.everything_else) = (None, false);
        }
        m
    }

    /// This model's 5.1 file with the surrounds and the LFE `by` finds
    /// (center and wide models making one only; others are left as they
    /// are).
    pub fn with_surrounds_by(&self, by: Option<Model>) -> Model {
        let mut m = self.clone();
        m.surrounds_by = by.filter(|b| self.surround && !self.gives_speakers() && b.gives_speakers()).map(Box::new);
        m
    }

    /// Whether one of its results is a drums stem the drum kit splitter
    /// can take apart.
    pub fn has_drums_stem(&self) -> bool {
        self.id != DRUM_SPLITTER && self.output_names().iter().any(|n| n.eq_ignore_ascii_case("drums"))
    }

    /// This model, then `drums` run on its Drums stem (models with one
    /// only; None runs it alone).
    pub fn with_drum_split(&self, drums: Option<Model>) -> Model {
        let mut m = self.clone();
        m.then_drums = drums.filter(|_| self.has_drums_stem()).map(Box::new);
        m
    }

    pub fn sample_rate(&self) -> u32 {
        self.spec["sample_rate"].as_u64().unwrap_or(44_100) as u32
    }
}

/// The built-in model list plus any user additions in
/// `<data>/separation/models.json` (same format; entries with an
/// existing id replace the built-in one). That file is how models an
/// older or newer Audiform downloaded can be described to Audiform2.
pub fn catalog(dirs: &Dirs) -> Vec<Model> {
    let mut list: Vec<Model> =
        serde_json::from_str(include_str!("models.json")).expect("built-in catalog parses");
    for extra in dirs.search_roots().iter().map(|r| r.join("models.json")) {
        if let Ok(text) = std::fs::read_to_string(&extra) {
            if let Ok(more) = serde_json::from_str::<Vec<Model>>(&text) {
                for m in more.into_iter().map(Model::brought_up_to_date) {
                    match list.iter_mut().find(|x| x.id == m.id) {
                        Some(slot) => *slot = m,
                        None => list.push(m),
                    }
                }
            }
        }
    }
    list
}

/// Folders the separation files may live in.
#[derive(Debug, Clone)]
pub struct Dirs {
    /// The app's own: `<data>/Audiform2/separation`.
    pub own: PathBuf,
    /// Audiform's, when installed: `<data>/io.github.nwh212.audiform/separation`.
    pub legacy: Option<PathBuf>,
}

/// The per-user application data folder for this platform.
pub fn data_root() -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }
    .unwrap_or_else(std::env::temp_dir)
}

/// The app's data folder's name.
pub const APP_DIR: &str = "Audiform2";
/// What it was called before 2.0.4; moved to [`APP_DIR`] on first use.
const OLD_APP_DIR: &str = "Audiform27";

/// The app's own data folder, `<data>/Audiform2`. The first time it is
/// asked for, a folder left from before (`<data>/Audiform2`) is renamed
/// to it, settings, themes, presets and all. If that cannot be done (a
/// file in it is open elsewhere, say), the old folder is used this run and
/// the move is tried again next time. A new folder that already exists
/// always wins.
pub fn app_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| app_dir_in(&data_root())).clone()
}

/// [`app_dir`] under `root` (separate for the tests).
pub fn app_dir_in(root: &Path) -> PathBuf {
    let new = root.join(APP_DIR);
    let old = root.join(OLD_APP_DIR);
    if new.exists() || !old.is_dir() {
        return new;
    }
    match std::fs::rename(&old, &new) {
        Ok(()) => new,
        Err(_) => old,
    }
}

impl Dirs {
    pub fn detect() -> Dirs {
        let root = data_root();
        let legacy = root.join("io.github.nwh212.audiform").join("separation");
        Dirs {
            own: app_dir().join("separation"),
            legacy: legacy.is_dir().then_some(legacy),
        }
    }

    pub fn search_roots(&self) -> Vec<PathBuf> {
        let mut v = vec![self.own.clone()];
        v.extend(self.legacy.clone());
        v
    }

    /// A downloaded checkpoint for `m`, wherever it is.
    pub fn model(&self, m: &Model) -> Option<PathBuf> {
        self.search_roots()
            .into_iter()
            .map(|r| r.join("models").join(format!("{}.ckpt", m.id)))
            .find(|p| p.is_file())
    }

    pub fn own_model_path(&self, m: &Model) -> PathBuf {
        self.own.join("models").join(format!("{}.ckpt", m.id))
    }
}

/// Live state of a job, shared with the UI.
#[derive(Debug, Default)]
pub struct Progress {
    pub fraction: f32,
    /// The size is not known yet (the engine download): show a busy bar.
    pub indeterminate: bool,
    pub status: String,
    pub done: bool,
    pub error: Option<String>,
    /// A yes or no answer from a check (a model file no longer matches
    /// its pinned checksum).
    pub flag: bool,
    /// (stem name, file) once finished.
    pub outputs: Vec<(String, PathBuf)>,
    /// Lines worth showing beside the status: the pass under way, and
    /// once finished what was left out (a silent channel not separated).
    pub notes: Vec<String>,
    /// How far the loudest result goes over full scale, in dB (0 when none
    /// does): such a result is kept as a float WAV.
    pub over_db: f32,
}

pub type Shared = Arc<Mutex<Progress>>;

fn set(p: &Shared, f: impl FnOnce(&mut Progress)) {
    // A job that panicked while holding the lock still reports.
    f(&mut p.lock().unwrap_or_else(|e| e.into_inner()));
}

/// Runs a job's work, turning a panic into an error, so a job that panics
/// still finishes (with what went wrong) instead of staying busy for good.
pub fn catch_panic<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|p| {
        let why = p
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown error".into());
        Err(format!("The job stopped on an internal error: {why}"))
    })
}

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let _ = cmd;
}

/// Runs a whole separation on a background thread: resample `source` to
/// the model's rate, run the engine, bring every result back to the
/// source's own rate and exact length, and write them beside
/// `out_dir/<name> (<stem>).wav`.
#[allow(clippy::too_many_arguments)]
pub fn spawn(
    dirs: Dirs,
    model: Model,
    source: Arc<AudioBuffer>,
    source_name: String,
    out_dir: PathBuf,
    gpu: bool,
    overlap: Option<u32>,
    cancel: Arc<AtomicBool>,
) -> Shared {
    spawn_channels(
        dirs,
        model,
        source,
        source_name,
        out_dir,
        gpu,
        overlap,
        cancel,
        Channels::default(),
    )
}

/// Which of the source's channels are separated, and how they are laid
/// out (see [`multichannel`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Channels {
    /// The source's WAVE speaker mask, when known.
    pub mask: Option<u32>,
    /// `enabled[k]`: channel `k` is separated (missing ones count as on).
    pub enabled: Vec<bool>,
}

/// [`spawn`] for the channels `channels` picks: each speaker pair goes
/// through the model as stereo and each single speaker alone, and every
/// stem comes back with the source's channels (those not separated
/// silent).
#[allow(clippy::too_many_arguments)]
pub fn spawn_channels(
    dirs: Dirs,
    model: Model,
    source: Arc<AudioBuffer>,
    source_name: String,
    out_dir: PathBuf,
    gpu: bool,
    overlap: Option<u32>,
    cancel: Arc<AtomicBool>,
    channels: Channels,
) -> Shared {
    let progress: Shared = Arc::new(Mutex::new(Progress {
        status: "Preparing".into(),
        ..Default::default()
    }));
    let p = progress.clone();
    // A model that makes stereo out of mono gives a pair whatever comes in.
    let (source, channels) = if model.spec["mono_in"] == json!(true) && source.num_channels() == 1 {
        let one = source.channels[0].clone();
        let both = AudioBuffer { rate: source.rate, channels: vec![one.clone(), one] };
        (Arc::new(both), Channels { mask: None, enabled: Vec::new() })
    } else {
        (source, channels)
    };
    std::thread::spawn(move || {
        let r = catch_panic(|| {
            run(
                &dirs,
                &model,
                &source,
                &source_name,
                &out_dir,
                gpu,
                overlap,
                &cancel,
                &p,
                &channels,
            )
        });
        let r = unless_cancelled(r, &cancel);
        set(&p, |g| match r {
            Ok(outs) => {
                g.outputs = outs;
                g.fraction = 1.0;
                g.status = "Finished".into();
                g.done = true;
            }
            Err(e) => {
                g.error = Some(e);
                g.done = true;
            }
        });
    });
    progress
}

/// A run's result, or that it was cancelled: also when that came while the
/// results were being written (they go again).
fn unless_cancelled(
    r: Result<Vec<(String, PathBuf)>, String>,
    cancel: &AtomicBool,
) -> Result<Vec<(String, PathBuf)>, String> {
    if !cancel.load(Ordering::Relaxed) {
        return r;
    }
    for (_, file) in r.unwrap_or_default() {
        let _ = std::fs::remove_file(file);
    }
    Err("Separation cancelled.".into())
}

/// One pass of a model AudiForm 2 runs in its own process: the stereo
/// (or single-channel) `input` of a channel group, at the source's rate,
/// into the model's stems. `cancel` stops it; `progress` takes how far
/// along the pass is, 0 to 1.
pub type InProcess = Box<
    dyn FnMut(&AudioBuffer, &AtomicBool, &mut dyn FnMut(f32)) -> Result<Vec<AudioBuffer>, String>
        + Send,
>;

/// [`spawn_channels`] for a model run by `pass` in this process (the Voice
/// Denoise plug-in, say): no engine and no model file; the results are
/// written and reported the same way.
pub fn spawn_in_process(
    model: Model,
    source: Arc<AudioBuffer>,
    source_name: String,
    out_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    channels: Channels,
    mut pass: InProcess,
) -> Shared {
    let progress: Shared = Arc::new(Mutex::new(Progress {
        status: "Preparing".into(),
        ..Default::default()
    }));
    let p = progress.clone();
    std::thread::spawn(move || {
        let r = catch_panic(|| {
            let groups = multichannel::channel_groups(
                source.num_channels(),
                channels.mask,
                &channels.enabled,
            );
            if groups.is_empty() {
                return Err("No channels are switched on to separate.".to_string());
            }
            let names = model.output_names();
            let total = groups.len();
            let grouped = multichannel::separate_grouped(&source, &groups, names.len(), |k, input| {
                let line = format!("Pass {} of {total}: {}", k + 1, groups[k].label);
                set(&p, |g| {
                    g.status = "Processing".into();
                    g.indeterminate = false;
                    g.notes = if total > 1 { vec![line] } else { Vec::new() };
                });
                let mut tick = |f: f32| {
                    set(&p, |g| g.fraction = (k as f32 + f.clamp(0.0, 1.0)) / total as f32)
                };
                let r = pass(input, &cancel, &mut tick);
                if cancel.load(Ordering::Relaxed) {
                    return Err("Separation cancelled.".to_string());
                }
                r
            })?;
            let (names, grouped, notes) = arrange_parts(&model, names, grouped);
            write_stems(&names, &grouped, &source_name, &out_dir, &channels, source_depth(&source), &p, notes)
        });
        let r = unless_cancelled(r, &cancel);
        set(&p, |g| match r {
            Ok(outs) => {
                g.outputs = outs;
                g.fraction = 1.0;
                g.status = "Finished".into();
                g.done = true;
            }
            Err(e) => {
                g.error = Some(e);
                g.done = true;
            }
        });
    });
    progress
}

/// The name of what the stems picked leave (see [`Model::with_stems`]).
pub const EVERYTHING_ELSE: &str = "Everything else";

/// The name of the 5.1 file made of a center and wide (see [`upmix`]).
pub const SURROUND: &str = "5.1";

/// The built-in model whose surrounds can go with another's center.
pub const SURROUND_MODEL: &str = "scnet-surround-jazzpear";

/// The built-in drum kit splitter (see [`Model::with_drum_split`]).
pub const DRUM_SPLITTER: &str = "drumsep-mdx23c-5";

/// Runs `m`, then the drum kit splitter on its Drums stem if asked: both
/// sets of results, the kit pieces named "<name> (Drums) (Kick)" and so on.
#[allow(clippy::too_many_arguments)]
fn run(
    dirs: &Dirs,
    m: &Model,
    source: &AudioBuffer,
    name: &str,
    out_dir: &Path,
    gpu: bool,
    overlap: Option<u32>,
    cancel: &AtomicBool,
    p: &Shared,
    channels: &Channels,
) -> Result<Vec<(String, PathBuf)>, String> {
    let mut outs = run_one(dirs, m, source, name, out_dir, gpu, overlap, cancel, p, channels)?;
    let Some(d) = m.then_drums.as_deref() else { return Ok(outs) };
    let Some((_, drums)) = outs.iter().find(|(n, _)| n.eq_ignore_ascii_case("drums")) else {
        return Ok(outs);
    };
    let buf = af2_io::decode_file(drums)?;
    set(p, |g| {
        g.status = "Splitting the drums".into();
        g.fraction = 0.0;
        g.notes.clear();
    });
    let more = run_one(dirs, d, &buf, &format!("{name} (Drums)"), out_dir, gpu, overlap, cancel, p, channels)?;
    outs.extend(more);
    Ok(outs)
}

#[allow(clippy::too_many_arguments)]
fn run_one(
    dirs: &Dirs,
    m: &Model,
    source: &AudioBuffer,
    name: &str,
    out_dir: &Path,
    gpu: bool,
    overlap: Option<u32>,
    cancel: &AtomicBool,
    p: &Shared,
    channels: &Channels,
) -> Result<Vec<(String, PathBuf)>, String> {
    let ckpt = dirs
        .model(m)
        .ok_or_else(|| format!("{} is not downloaded yet.", m.name))?;
    if m.native() && m.makes_midi() {
        return transcribe(dirs, m, &ckpt, source, name, out_dir, gpu, cancel, p, channels);
    }
    if m.native() && m.splits() {
        return run_native_split(dirs, m, &ckpt, source, name, out_dir, gpu, overlap, cancel, p, channels);
    }
    if m.native() {
        return run_native(dirs, m, &ckpt, source, name, out_dir, gpu, cancel, p, channels);
    }
    Err(format!("AudiForm 2 can't run {}.", m.name))
}

/// For a parts splitter, the parts the user asked for (see [`parts`]);
/// other models' results as they are.
fn arrange_parts(
    m: &Model,
    names: Vec<String>,
    grouped: multichannel::Grouped,
) -> (Vec<String>, multichannel::Grouped, Vec<String>) {
    if !m.parts_splitter {
        return (names, grouped, Vec::new());
    }
    let (names, stems, notes) = parts::arrange(grouped.stems, m.parts);
    (names, multichannel::Grouped { stems, skipped: grouped.skipped }, notes)
}

/// Writes the stems of a finished separation beside each other in
/// `out_dir`, as "<name> (<stem>)". `notes` are shown with the results.
fn write_stems(
    names: &[String],
    grouped: &multichannel::Grouped,
    name: &str,
    out_dir: &Path,
    channels: &Channels,
    depth: af2_io::export::SampleFormat,
    p: &Shared,
    notes: Vec<String>,
) -> Result<Vec<(String, PathBuf)>, String> {
    set(p, |g| {
        g.status = "Writing results".into();
        g.notes = grouped
            .skipped
            .iter()
            .map(|l| format!("{l} was silent, so it was not separated (silent in every stem)."))
            .chain(notes)
            .collect();
    });
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let peak = grouped.stems.iter().map(peak_of).fold(0.0f32, f32::max);
    set(p, |g| g.over_db = if peak > 1.0 { 20.0 * peak.log10() } else { 0.0 });
    let mut outs = Vec::new();
    for (stem, buf) in names.iter().zip(&grouped.stems) {
        let dest = write_result(out_dir, &format!("{name} ({stem})"), buf, depth, channels.mask)?;
        outs.push((stem.clone(), dest));
    }
    Ok(outs)
}

/// A model AudiForm 2 runs itself: every channel switched on, one at a
/// time, at the model's rate; the result keeps that rate (a
/// super-resolution model's whole point is the higher one).
#[allow(clippy::too_many_arguments)]
fn run_native(
    dirs: &Dirs,
    m: &Model,
    ckpt: &Path,
    source: &AudioBuffer,
    name: &str,
    out_dir: &Path,
    gpu: bool,
    cancel: &AtomicBool,
    p: &Shared,
    channels: &Channels,
) -> Result<Vec<(String, PathBuf)>, String> {
    let engine = enhance_engine::ensure(dirs, cancel, p)?;
    set(p, |g| {
        g.status = "Loading the model".into();
        g.indeterminate = false;
        g.fraction = 0.0;
    });
    let arch = m.spec["arch"].as_str().unwrap_or_default();
    let job = enhance_engine::Job {
        arch,
        weights: ckpt,
        gpu,
        cutoff_hz: m.spec["input_cutoff_hz"].as_f64().map(|v| v as f32),
        steps: m.spec["steps"].as_u64().map(|v| v as usize),
        stems: None,
        keep: None,
        spec: None,
    };
    let rate = m.sample_rate();
    let mut input = af2_dsp::resample::resample(source, rate);
    // Trained on sound cut off at its input cutoff: cut it there too, so
    // it rebuilds from where it learned to.
    if let Some(hz) = m.input_cutoff_hz {
        let low = (hz * 2.0).round() as u32;
        if low < rate {
            let frames = input.frames();
            input = af2_dsp::resample::resample(&af2_dsp::resample::resample(&input, low), rate);
            for c in &mut input.channels {
                c.resize(frames, 0.0);
            }
        }
    }
    let on: Vec<usize> = (0..input.num_channels())
        .filter(|&k| channels.enabled.get(k).copied().unwrap_or(true))
        .collect();
    if on.is_empty() {
        return Err("No channels are switched on to enhance.".into());
    }
    // A model that rebuilds each channel on its own gives the two sides of
    // a stereo pair top ends that don't line up (it sounds phasey): such a
    // model works on the middle and the side instead, then back to left
    // and right.
    let mid_side = m.spec["mid_side"].as_bool() == Some(true) && input.num_channels() == 2 && on == [0, 1];
    if mid_side {
        let (l, r) = (&input.channels[0], &input.channels[1]);
        let mid: Vec<f32> = l.iter().zip(r).map(|(a, b)| (a + b) * 0.5).collect();
        let side: Vec<f32> = l.iter().zip(r).map(|(a, b)| (a - b) * 0.5).collect();
        input.channels = vec![af2_core::Chan::from(mid), af2_core::Chan::from(side)];
    }
    let mut out = input.clone();
    set(p, |g| {
        g.status = "Enhancing".into();
        g.notes = if mid_side {
            vec!["Middle and side".into()]
        } else if on.len() > 1 {
            vec![format!("{} channels", on.len())]
        } else {
            Vec::new()
        };
    });
    let parts: Vec<Vec<f32>> = on.iter().map(|&k| input.channels[k].clone()).map(af2_core::Chan::into_vec).collect();
    let work = std::env::temp_dir().join("audiform2-enhance");
    let done = enhance_engine::run(&engine, &job, &parts, &work, cancel, &|f| set(p, |g| g.fraction = f));
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    for (&k, c) in on.iter().zip(done?) {
        out.channels[k] = af2_core::Chan::from(c);
    }
    if mid_side {
        let (mid, side) = (&out.channels[0], &out.channels[1]);
        let l: Vec<f32> = mid.iter().zip(side).map(|(a, b)| a + b).collect();
        let r: Vec<f32> = mid.iter().zip(side).map(|(a, b)| a - b).collect();
        out.channels = vec![af2_core::Chan::from(l), af2_core::Chan::from(r)];
    }
    set(p, |g| {
        g.status = "Writing results".into();
        g.notes.clear();
    });
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let stem = m.output_names().into_iter().next().unwrap_or_else(|| "Enhanced".into());
    let dest = write_result(out_dir, &format!("{name} ({stem})"), &out, source_depth(source), channels.mask)?;
    Ok(vec![(stem, dest)])
}

/// A model that hears notes: every channel switched on, together, to one
/// MIDI file beside where stems would go.
#[allow(clippy::too_many_arguments)]
fn transcribe(
    dirs: &Dirs,
    m: &Model,
    ckpt: &Path,
    source: &AudioBuffer,
    name: &str,
    out_dir: &Path,
    gpu: bool,
    cancel: &AtomicBool,
    p: &Shared,
    channels: &Channels,
) -> Result<Vec<(String, PathBuf)>, String> {
    let on: Vec<Vec<f32>> = af2_dsp::resample::resample(source, m.sample_rate())
        .channels
        .into_iter()
        .enumerate()
        .filter(|(k, _)| channels.enabled.get(*k).copied().unwrap_or(true))
        .map(|(_, c)| af2_core::Chan::into_vec(c))
        .collect();
    if on.is_empty() {
        return Err("No channels are switched on to transcribe.".into());
    }
    let engine = enhance_engine::ensure(dirs, cancel, p)?;
    set(p, |g| {
        g.status = "Listening for notes".into();
        g.indeterminate = false;
        g.fraction = 0.0;
    });
    let job = enhance_engine::Job {
        arch: m.spec["arch"].as_str().unwrap_or_default(),
        weights: ckpt,
        gpu,
        cutoff_hz: None,
        steps: None,
        stems: None,
        keep: None,
        spec: None,
    };
    let work = std::env::temp_dir().join("audiform2-enhance");
    let heard = enhance_engine::notes(&engine, &job, &on, &work, cancel, &|f| set(p, |g| g.fraction = f));
    if cancel.load(Ordering::Relaxed) {
        return Err("Separation cancelled.".into());
    }
    let heard = heard?;
    if !heard.iter().any(|n| n.2 >= 0) {
        return Err("No notes were heard.".into());
    }
    let stem = m.output_names().swap_remove(0);
    let bytes = notes_to_midi(&heard, name, &stem)?;
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let dest = unique(out_dir, &format!("{name} ({stem})"), "mid");
    std::fs::write(&dest, bytes).map_err(|e| format!("Could not write {}: {e}", dest.display()))?;
    Ok(vec![(stem, dest)])
}

/// `heard` as a MIDI file at 120 beats a minute, which keeps each note at
/// its time in the recording (to a quarter of a millisecond).
fn notes_to_midi(heard: &[enhance_engine::Heard], name: &str, track: &str) -> Result<Vec<u8>, String> {
    use af2_core::midi::{ControlEvent, MidiClip, MidiNote, Tempo};
    let mut s = af2_core::Session { name: name.into(), tempo: Tempo::constant(120.0, 4, 4), ..Default::default() };
    let beats = |secs: f64| secs * 2.0;
    let end = heard.iter().map(|n| beats(n.1)).fold(1.0, f64::max);
    // (Past the end, so that a last pedal's coming up is in it.)
    let mut clip = MidiClip::new(s.alloc_id(), track, 0.0, end + 1.0);
    for &(a, b, key, velocity) in heard {
        if key >= 0 {
            clip.notes.push(MidiNote {
                pitch: key.min(127) as u8,
                start: beats(a),
                length: beats(b - a),
                velocity: velocity.clamp(1, 127),
                channel: 0,
                pan: 0.0,
                cents: 0.0,
            });
        } else {
            for (at, value) in [(a, 1.0), (b, 0.0)] {
                clip.controls.push(ControlEvent { at: beats(at), controller: -key as u8, value, channel: 0 });
            }
        }
    }
    let id = s.add_track_of(af2_core::TrackKind::Midi);
    let t = s.track_mut(id).ok_or("The MIDI track could not be made.")?;
    t.name = track.into();
    t.midi.push(clip);
    af2_interop::smf::write(&s)
}

/// A stem splitter AudiForm 2 runs itself (the multi-drum models): each
/// channel pair switched on, through the AI enhancement engine, then
/// written like any other separation's stems.
#[allow(clippy::too_many_arguments)]
fn run_native_split(
    dirs: &Dirs,
    m: &Model,
    ckpt: &Path,
    source: &AudioBuffer,
    name: &str,
    out_dir: &Path,
    gpu: bool,
    overlap: Option<u32>,
    cancel: &AtomicBool,
    p: &Shared,
    channels: &Channels,
) -> Result<Vec<(String, PathBuf)>, String> {
    let engine = enhance_engine::ensure(dirs, cancel, p)?;
    let groups =
        multichannel::channel_groups(source.num_channels(), channels.mask, &channels.enabled);
    if groups.is_empty() {
        return Err("No channels are switched on to separate.".into());
    }
    // (5.1 needs only the center: the rest is the recording less it.)
    let upmix = m.surround && source.num_channels() <= 2;
    let center_only = (upmix && !m.gives_speakers()).then(|| {
        let mut m = Model { keep: Some(vec![0]), ..m.clone() };
        m.spec["rest"] = json!(false);
        m
    });
    let m = center_only.as_ref().unwrap_or(m);
    if m.keep.as_ref().is_some_and(Vec::is_empty) {
        return Err("No stems are picked to separate.".into());
    }
    let names = m.output_names();
    // The Overlap setting.
    let mut spec = m.spec.clone();
    if let Some(o) = overlap {
        spec["num_overlap"] = json!(o.clamp(1, 8));
    }
    let job = enhance_engine::Job {
        arch: m.spec["arch"].as_str().unwrap_or_default(),
        weights: ckpt,
        gpu,
        cutoff_hz: None,
        steps: None,
        stems: Some(m.stems.len()),
        keep: m.keep.as_deref(),
        spec: Some(&spec),
    };
    let work = std::env::temp_dir().join("audiform2-enhance");
    let total = groups.len();
    // The model the surrounds come from, when it is another one.
    let second = m.surrounds_by.as_deref().filter(|_| upmix);
    let second = match second {
        Some(d) => Some((d, dirs.model(d).ok_or_else(|| format!("{} is not downloaded yet.", d.name))?)),
        None => None,
    };
    let rate = m.sample_rate();
    let grouped = multichannel::separate_grouped(source, &groups, names.len(), |k, input| {
        set(p, |g| {
            g.status = "Separating".into();
            g.indeterminate = false;
            g.notes = if total > 1 { vec![format!("Pass {} of {total}: {}", k + 1, groups[k].label)] } else { Vec::new() };
        });
        let whole = if second.is_some() { 0.55 } else { 0.95 };
        let span = (k as f32 / total as f32 * whole, (k + 1) as f32 / total as f32 * whole);
        let mut stems = split_pair(&engine, &job, input, rate, &work, cancel, p, span)?;
        if m.keep.is_some() && m.everything_else {
            stems.push(what_is_left(input, &stems));
        }
        Ok(stems)
    })?;
    let (names, grouped, mut notes) = arrange_parts(m, names, grouped);
    if m.surround && !upmix {
        notes.push("This recording is surround already, so its parts were made as files of their own.".into());
    }
    if upmix {
        set(p, |g| g.status = "Making the 5.1 file".into());
        let pair = |b: &AudioBuffer| {
            let on = &groups[0].channels;
            [on[0], on[on.len() - 1]].map(|k| b.channels[k].to_vec())
        };
        let mix = pair(source);
        let stems: Vec<_> = grouped.stems.iter().map(pair).collect();
        let file = if let Some((d, weights)) = second {
            set(p, |g| g.status = "Finding the surrounds".into());
            let mut spec = d.spec.clone();
            if let Some(o) = overlap {
                spec["num_overlap"] = json!(o.clamp(1, 8));
            }
            let job = enhance_engine::Job {
                arch: d.spec["arch"].as_str().unwrap_or_default(),
                weights: &weights,
                gpu,
                cutoff_hz: None,
                steps: None,
                stems: Some(d.stems.len()),
                keep: None,
                spec: Some(&spec),
            };
            // (It hears the whole song: without the center there is no LFE
            // to be found.)
            let song = AudioBuffer { rate: source.rate, channels: af2_core::chans(mix.to_vec()) };
            let parts = split_pair(&engine, &job, &song, d.sample_rate(), &work, cancel, p, (0.55, 0.95))?;
            let parts: Vec<[Vec<f32>; 2]> = parts.iter().map(|b| [0, 1].map(|k| b.channels[k].to_vec())).collect();
            set(p, |g| g.status = "Making the 5.1 file".into());
            upmix::from_both(&mix, &stems[0], &parts, source.rate)
        } else if m.gives_speakers() {
            upmix::from_speakers(&mix, &stems, source.rate)
        } else {
            upmix::to_surround([&mix[0], &mix[1]], [&stems[0][0], &stems[0][1]], source.rate)
        };
        let file = multichannel::Grouped {
            stems: vec![file],
            skipped: Vec::new(),
        };
        // (Finer than a 16-bit source, so the fold-down stays exact.)
        let depth = af2_io::export::SampleFormat::I24;
        return write_stems(&[SURROUND.into()], &file, name, out_dir, &Channels::default(), depth, p, notes);
    }
    write_stems(&names, &grouped, name, out_dir, channels, source_depth(source), p, notes)
}

/// A stereo (or single-channel) `input` through a stem splitter in the
/// engine, each stem back at the input's rate and length. The bar goes
/// over `span` of its length meanwhile.
#[allow(clippy::too_many_arguments)]
fn split_pair(
    engine: &Path,
    job: &enhance_engine::Job,
    input: &AudioBuffer,
    rate: u32,
    work: &Path,
    cancel: &AtomicBool,
    p: &Shared,
    span: (f32, f32),
) -> Result<Vec<AudioBuffer>, String> {
    let model_in = af2_dsp::resample::resample(input, rate);
    let pair: Vec<Vec<f32>> = match model_in.num_channels() {
        0 => return Err("Nothing to separate.".into()),
        1 => vec![af2_core::Chan::into_vec(model_in.channels[0].clone()), af2_core::Chan::into_vec(model_in.channels[0].clone())],
        _ => model_in.channels[..2].iter().map(|c| c.to_vec()).collect(),
    };
    drop(model_in);
    let done = enhance_engine::run(engine, job, &pair, work, cancel, &|f| {
        set(p, |g| g.fraction = span.0 + (span.1 - span.0) * f)
    });
    if cancel.load(Ordering::Relaxed) {
        return Err("Separation cancelled.".into());
    }
    let outs = done?;
    let mut stems = Vec::with_capacity(outs.len() / 2);
    for lr in outs.chunks(2) {
        let b = AudioBuffer { rate, channels: af2_core::chans(lr.to_vec() )};
        let mut back = af2_dsp::resample::resample(&b, input.rate);
        for c in &mut back.channels {
            c.resize(input.frames(), 0.0);
        }
        stems.push(back);
    }
    Ok(stems)
}

/// `input` less every one of `stems` (stereo; a single-channel input counts
/// as both sides).
fn what_is_left(input: &AudioBuffer, stems: &[AudioBuffer]) -> AudioBuffer {
    let last = input.num_channels().saturating_sub(1);
    let sides: Vec<Vec<f32>> = (0..2)
        .map(|k| {
            let mut v = input.channels[k.min(last)].to_vec();
            for s in stems {
                for (a, b) in v.iter_mut().zip(s.channels[k.min(s.num_channels() - 1)].iter()) {
                    *a -= *b;
                }
            }
            v
        })
        .collect();
    AudioBuffer { rate: input.rate, channels: af2_core::chans(sides) }
}

/// When the engine last started or finished a job.
static LAST_USED: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// How long the engine may sit unused before it is stopped. It holds its
/// model and working memory on the graphics card (gigabytes) for as long as
/// it runs; the next job starts it again in a few seconds.
const IDLE_STOP: std::time::Duration = std::time::Duration::from_secs(120);

/// Marks the engine as just used, and on first use starts the watcher that
/// stops it once it has been idle `IDLE_STOP`.
pub(crate) fn touch() {
    *LAST_USED.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    static WATCHER: std::sync::Once = std::sync::Once::new();
    WATCHER.call_once(|| {
        let _ = std::thread::Builder::new().name("af2-engine-idle".into()).spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(15));
            stop_idle_engines(IDLE_STOP);
        });
    });
}

/// Stops the engine if it is not running a job and the last job ended at
/// least `after` ago. True if it was stopped.
pub fn stop_idle_engines(after: std::time::Duration) -> bool {
    let mut last = LAST_USED.lock().unwrap_or_else(|e| e.into_inner());
    if !last.is_some_and(|t| t.elapsed() >= after) {
        return false;
    }
    // A job holds the engine's lock from start to end: busy, so wait.
    let Ok(mut enh) = enhance_engine::ENGINE.try_lock() else { return false };
    enhance_engine::clear(&mut enh);
    *last = None;
    true
}

/// Touches the engine's clock when a job ends, however it ends.
struct Using;

impl Drop for Using {
    fn drop(&mut self) {
        touch();
    }
}

/// Stops the session's engine (when the app closes).
pub fn stop_engine() {
    enhance_engine::stop();
}

fn unique(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let clean: String = stem
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let mut p = dir.join(format!("{clean}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{clean} {n}.{ext}"));
        n += 1;
    }
    p
}

/// The integer depth that holds `source` exactly: 16 when every sample
/// sits on the 16-bit grid (a CD-style file), else 24 (24-bit and float
/// sources alike; FLAC holds no float).
pub fn source_depth(source: &AudioBuffer) -> af2_io::export::SampleFormat {
    use af2_io::export::SampleFormat;
    let on16 = source
        .channels
        .iter()
        .flat_map(|c| c.iter())
        .all(|&s| (s * 32768.0).fract() == 0.0);
    if on16 {
        SampleFormat::I16
    } else {
        SampleFormat::I24
    }
}

/// The loudest sample.
fn peak_of(buf: &AudioBuffer) -> f32 {
    buf.channels.iter().flat_map(|c| c.iter()).fold(0.0f32, |m, s| m.max(s.abs()))
}

/// Writes one result beside the others: FLAC at the source's depth and
/// the result's rate. A result that peaks above full scale (integer
/// FLAC would clip it), or has more channels or a speaker layout FLAC
/// can't keep, goes to a 32-bit float WAV instead, so nothing is lost.
fn write_result(
    dir: &Path,
    stem: &str,
    buf: &AudioBuffer,
    format: af2_io::export::SampleFormat,
    mask: Option<u32>,
) -> Result<PathBuf, String> {
    use af2_io::export::{Container, Options, SampleFormat};
    let n = buf.num_channels();
    let mask = mask.filter(|mk| mk.count_ones() as usize == n);
    let peak = peak_of(buf);
    let flac_ok = peak <= 1.0 && (n <= 2 || (n <= 8 && mask.is_none()));
    if flac_ok {
        let dest = unique(dir, stem, "flac");
        let opts = Options {
            container: Container::Flac,
            format,
            // 16-bit results get triangular dither, as any 16-bit export.
            dither: format == SampleFormat::I16,
            ..Default::default()
        };
        af2_io::export::export_buffer(&dest, buf, &opts, &Default::default())?;
        return Ok(dest);
    }
    let dest = unique(dir, stem, "wav");
    if n > 2 {
        // Kept in the source's speaker layout.
        let opts = Options {
            format: SampleFormat::F32,
            dither: false,
            channel_mask: mask,
            ..Default::default()
        };
        af2_io::export::export_buffer(&dest, buf, &opts, &Default::default())?;
    } else {
        af2_io::write_wav(&dest, buf, af2_io::WavFormat::Float32)?;
    }
    Ok(dest)
}

/// A download gives up when it can't connect within this many seconds...
const CONNECT_TIMEOUT_SECS: u32 = 20;
/// ...or when it gets fewer than this many bytes a second...
const LOW_SPEED_BYTES: u32 = 1024;
/// ...for this many seconds in a row (a stalled connection).
const LOW_SPEED_SECS: u32 = 60;

/// What to say when curl fails with exit status `code` and `stderr`.
fn download_error(code: Option<i32>, stderr: &str) -> String {
    let stderr = stderr.trim();
    // 28 is curl's "operation timed out", for both limits above.
    if code == Some(28) {
        let low = stderr.to_ascii_lowercase();
        return if low.contains("too slow") {
            format!(
                "The download stalled (less than {} KB a second for {LOW_SPEED_SECS} seconds), \
                 so it was stopped. Check the connection and try again.",
                LOW_SPEED_BYTES / 1024
            )
        } else if low.contains("connect") {
            format!(
                "Could not reach the download site within {CONNECT_TIMEOUT_SECS} seconds. \
                 Check the connection and try again."
            )
        } else {
            format!("The download timed out: {stderr}")
        };
    }
    if stderr.contains("404") {
        return "The file is no longer at its download address (404).".into();
    }
    format!("Download failed: {stderr}")
}

/// Downloads `url` to `dest` with the system `curl` (HTTPS only, from
/// github.com or huggingface.co), checks the SHA-256 when one is given,
/// and moves the file into place only when it is complete and correct.
/// A connection that can't be made, or one that stalls, ends the download
/// with an error rather than leaving it waiting for good.
pub fn download(
    url: &str,
    dest: &Path,
    sha256: &str,
    cancel: &AtomicBool,
    p: &Shared,
    total: u64,
) -> Result<(), String> {
    if !allowed(url) {
        return Err("That download is not from an allowed site.".into());
    }
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let part = dest.with_extension("part");
    let _ = std::fs::remove_file(&part);
    let curl = if cfg!(windows) {
        std::env::var_os("SystemRoot")
            .map(|r| PathBuf::from(r).join("System32").join("curl.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("curl"))
    } else {
        PathBuf::from("curl")
    };
    let mut cmd = Command::new(curl);
    cmd.args([
        "--location",
        "--fail",
        "--silent",
        "--show-error",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
    ])
    .arg("--connect-timeout")
    .arg(CONNECT_TIMEOUT_SECS.to_string())
    .arg("--speed-limit")
    .arg(LOW_SPEED_BYTES.to_string())
    .arg("--speed-time")
    .arg(LOW_SPEED_SECS.to_string())
    .arg("--output")
    .arg(&part)
    .arg(url)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    hide_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| {
        format!("Could not start the download ({e}). The system curl program is needed.")
    })?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&part);
            return Err("Download cancelled.".into());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if !status.success() {
                let mut err = String::new();
                if let Some(mut s) = child.stderr.take() {
                    let _ = s.read_to_string(&mut err);
                }
                let _ = std::fs::remove_file(&part);
                return Err(download_error(status.code(), &err));
            }
            break;
        }
        let got = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        set(p, |g| {
            g.indeterminate = total == 0;
            g.fraction = if total > 0 {
                (got as f32 / total as f32).min(1.0)
            } else {
                0.0
            };
            g.status = if total > 0 {
                format!("{} of {}", size_text(got), size_text(total))
            } else {
                size_text(got)
            };
        });
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    if !sha256.is_empty() {
        set(p, |g| g.status = "Checking the download".into());
        let actual = sha256_until(&part, cancel)?;
        if cancel.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&part);
            return Err("Download cancelled.".into());
        }
        if !actual.eq_ignore_ascii_case(sha256) {
            let _ = std::fs::remove_file(&part);
            return Err(
                "The download did not match its expected checksum, so it was discarded.".into(),
            );
        }
    }
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    sha256_until(path, &AtomicBool::new(false))
}

/// [`sha256_file`], given up (with a wrong answer) once `cancel` is set.
fn sha256_until(path: &Path, cancel: &AtomicBool) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 || cancel.load(Ordering::Relaxed) {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Where downloads may come from: Audiform's own releases (the engine)
/// and the model authors' own pages.
pub fn allowed(url: &str) -> bool {
    const HOSTS: [&str; 2] = ["https://github.com/", "https://huggingface.co/"];
    HOSTS.iter().any(|h| url.starts_with(h))
}

/// The checksum in a published `.sha256` file (`<hex>` or `<hex>  name`),
/// lowercased. None unless it is 64 hex digits.
pub fn parse_sha256(text: &str) -> Option<String> {
    let first = text.split_whitespace().next()?;
    (first.len() == 64 && first.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| first.to_ascii_lowercase())
}

/// Human file sizes: "102 MB", "1.2 GB".
pub fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else if mb >= 1.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{} KB", (bytes / 1000).max(1))
    }
}

/// The sections of the model list, in order. Every model's category is one.
pub const TABS: [&str; 14] = [
    "Vocals", "All Stems", "Drums", "Percussion", "Bass", "Guitar", "Piano", "Keys", "Synth", "Strings", "Plucked", "Wind",
    "Enhancement", "Stereo",
];

/// The tab for a category or saved tab by its name now or before 2.6.3
/// ("Instruments", "Denoise", "Enhance").
pub fn tab_named(name: &str) -> &'static str {
    match TABS.iter().find(|t| **t == name) {
        Some(t) => t,
        None => match name {
            "Instruments" => "All Stems",
            "Denoise" | "Enhance" => "Enhancement",
            _ => TABS[0],
        },
    }
}

/// The kind the models the user imported are listed under.
pub const IMPORTED: &str = "Your imported models";

/// The kind that writes a piano's notes down.
pub const PIANO_TO_MIDI: &str = "Piano to MIDI";

/// The kinds of model in the sections, in the order their lists come.
pub const KINDS: [&str; 29] = [
    "Vocals and instrumental",
    "Several voices",
    "Six stems",
    "Drums",
    "Drum kit pieces",
    "Percussion",
    "Hand percussion",
    "Tuned percussion and bells",
    "Bass",
    "Double bass",
    "Guitar",
    "Acoustic and electric",
    "Lead and rhythm",
    "Piano",
    PIANO_TO_MIDI,
    "Keyboards",
    "Synthesizer",
    "Bowed strings",
    "Orchestra",
    "Plucked strings",
    "Woodwind",
    "Brass",
    "Denoise",
    "Reverb, echo and effects",
    "Breaths and crowd noise",
    "Restore damaged or compressed sound",
    "Super-resolution (rebuild the missing top end)",
    "Center, width and mono to stereo",
    IMPORTED,
];

/// The headings inside a kind's list, in order.
pub const PARTS: [&str; 7] = [
    "",
    "Scored on the vocals",
    "Fuller instrumentals, scored on the instrumental",
    "Lead and backing (karaoke)",
    "Duets",
    "Choir: soprano, alto, tenor, bass",
    IMPORTED,
];

/// The stem `m` is listed for in `tab`: a several-stem model is also in the
/// tab of each instrument it gives, where it makes that one only.
pub fn stem_for<'a>(m: &'a Model, tab: &str) -> Option<&'a str> {
    if m.custom || m.category != "All Stems" || !["Drums", "Bass", "Guitar", "Piano"].contains(&tab) {
        return None;
    }
    m.stems.iter().map(|s| s.name.as_str()).find(|n| *n == tab)
}

/// Its kind, and the heading inside that kind's list, in its own tab.
fn kind_of(m: &Model) -> (&'static str, &'static str) {
    if m.custom {
        return match KINDS.iter().find(|k| **k == m.kind && **k != IMPORTED) {
            Some(k) => (k, IMPORTED),
            None => (IMPORTED, ""),
        };
    }
    let plain = |k| (k, "");
    match (m.category.as_str(), m.target_name.as_str()) {
        ("All Stems", _) => plain("Six stems"),
        ("Drums", _) if m.spec["arch"] == "mdx23c" => plain("Drum kit pieces"),
        ("Drums", _) => plain("Drums"),
        ("Bass", "Double bass") => plain("Double bass"),
        ("Bass", _) => plain("Bass"),
        ("Guitar", "Acoustic guitar" | "Electric guitar") => plain("Acoustic and electric"),
        ("Guitar", "Lead guitar") => plain("Lead and rhythm"),
        ("Guitar", _) => plain("Guitar"),
        ("Keys", _) => plain("Keyboards"),
        ("Plucked", _) => plain("Plucked strings"),
        ("Stereo", _) => plain("Center, width and mono to stereo"),
        ("Piano", _) if m.makes_midi() => plain(PIANO_TO_MIDI),
        ("Piano", _) => plain("Piano"),
        ("Synth", _) => plain("Synthesizer"),
        ("Strings", "Orchestra") => plain("Orchestra"),
        ("Strings", _) => plain("Bowed strings"),
        ("Wind", "Brass" | "Trumpet" | "Trombone" | "French horn" | "Tuba") => plain("Brass"),
        ("Wind", _) => plain("Woodwind"),
        ("Percussion", "Congas" | "Tambourine" | "Triangle") => plain("Hand percussion"),
        ("Percussion", "Percussion") => plain("Percussion"),
        ("Percussion", _) => plain("Tuned percussion and bells"),
        ("Enhancement", _) if m.cutoff.is_some() => plain("Super-resolution (rebuild the missing top end)"),
        ("Enhancement", "Dry vocals") => plain("Reverb, echo and effects"),
        ("Enhancement", "Breaths" | "Crowd noise") => plain("Breaths and crowd noise"),
        ("Enhancement", "Restored" | "De-limited") => plain("Restore damaged or compressed sound"),
        ("Enhancement", _) => plain("Denoise"),
        // Voices split from each other, not from the band.
        (_, "Lead vocals") => ("Several voices", PARTS[3]),
        (_, "Singer 1") => ("Several voices", PARTS[4]),
        _ if m.output_names().iter().any(|n| n == "Soprano") => ("Several voices", PARTS[5]),
        // Trained for a full instrumental and scored on it: apart, so
        // instrumental scores aren't ranked against vocal ones.
        (_, "Instrumental") => ("Vocals and instrumental", PARTS[2]),
        _ => ("Vocals and instrumental", PARTS[1]),
    }
}

/// The models of one kind in a tab, under the headings in its list.
pub struct Group<'a> {
    pub kind: &'static str,
    pub parts: Vec<(&'static str, Vec<&'a Model>)>,
}

impl<'a> Group<'a> {
    pub fn models(&self) -> impl Iterator<Item = &'a Model> + '_ {
        self.parts.iter().flat_map(|p| p.1.iter().copied())
    }
}

/// The published score that counts in `tab`.
pub fn score_in(m: &Model, tab: &str) -> Option<f32> {
    match stem_for(m, tab) {
        Some(n) => m.stems.iter().find(|s| s.name == n).and_then(|s| s.sdr),
        None => m.sdr,
    }
}

/// How many models `tab` lists.
pub fn count_in(models: &[Model], tab: &str) -> usize {
    groups(models, tab).iter().map(|g| g.models().count()).sum()
}

/// Whether `m` answers a search for `words`: each is somewhere in its
/// name, its section or what it makes.
pub fn matches(m: &Model, words: &str) -> bool {
    let all = format!("{} {} {} {}", m.name, m.category, m.output_names().join(" "), kind_of(m).0).to_lowercase();
    words.to_lowercase().split_whitespace().all(|w| all.contains(w))
}

/// The kinds of model `tab` has of its own, in order: where an imported
/// one can be listed.
pub fn kinds_in(models: &[Model], tab: &str) -> Vec<&'static str> {
    let has = |k: &str| {
        models
            .iter()
            .any(|m| !m.hidden && !m.custom && tab_named(&m.category) == tab && kind_of(m).0 == k)
    };
    KINDS.into_iter().filter(|k| has(k)).collect()
}

/// Where a model being imported likely belongs (its tab and kind), by what
/// it gives, else by the words of its name; None when neither says.
pub fn place_for(models: &[Model], outputs: &[String], name: &str) -> Option<(&'static str, &'static str)> {
    let own = || models.iter().filter(|m| !m.hidden && !m.custom);
    let place = |m: &Model| (tab_named(&m.category), kind_of(m).0);
    if outputs.len() >= 4 {
        let all = |m: &&Model| m.stems.len() >= 4 && outputs.iter().all(|o| m.stems.iter().any(|s| s.name.eq_ignore_ascii_case(o)));
        if let Some(m) = own().find(all) {
            return Some(place(m));
        }
    }
    let first = outputs.first()?;
    if let Some(m) = own().find(|m| m.target_name.eq_ignore_ascii_case(first)) {
        return Some(place(m));
    }
    let asks = |w: &str| own().find(|m| m.target_name.to_lowercase().split_whitespace().any(|t| t == w)).map(place);
    let words = format!("{first} {name}").to_lowercase();
    let mut words = words.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 4);
    words.find_map(|w| match w {
        "denoise" | "denoiser" | "noise" => Some(("Enhancement", "Denoise")),
        "dereverb" | "deecho" | "reverb" | "echo" => Some(("Enhancement", "Reverb, echo and effects")),
        "karaoke" | "duet" | "choir" | "satb" => Some(("Vocals", "Several voices")),
        "vocal" | "voice" | "inst" | "instrumental" => Some(("Vocals", "Vocals and instrumental")),
        w => asks(w),
    })
}

/// What people look for, and the results that come nearest to it, best
/// first. (Where no model is made for an instrument, one made for its
/// relatives often catches it.)
const NEAREST: [(&str, &[&str]); 24] = [
    ("xylophone vibraphone vibes celesta celeste mallet mallets metallophone kalimba", &["Marimba", "Glockenspiel", "Bells"]),
    ("chimes carillon tubular triangle", &["Wind chimes", "Bells", "Triangle", "Glockenspiel"]),
    ("cowbell claps clap snaps shaker maracas bongos conga cabasa woodblock claves guiro", &["Percussion", "Congas", "Tambourine"]),
    ("kick snare hihat hi-hat cymbal cymbals toms ride crash", &["Kick", "Snare", "Drums"]),
    ("timpani timpanis kettledrum", &["Timpani", "Percussion", "Orchestra"]),
    ("rhodes wurlitzer clavinet electric-piano epiano keyboard", &["Keys", "Digital piano", "Piano"]),
    ("hammond organ harmonium accordion mellotron", &["Organ", "Accordion", "Keys"]),
    ("harpsichord clavichord", &["Harpsichord", "Piano", "Keys"]),
    ("ukulele uke banjo mandolin bouzouki lute sitar dobro lap-steel", &["Ukulele", "Banjo", "Mandolin", "Acoustic guitar"]),
    ("fiddle violins", &["Violin", "Strings"]),
    ("upright contrabass standup", &["Double bass", "Bass"]),
    ("sax saxophones", &["Saxophone", "Woodwind"]),
    ("horn horns cornet flugelhorn bugle", &["Trumpet", "Brass", "French horn"]),
    ("oboe recorder piccolo whistle panpipe ocarina", &["Flute", "Oboe", "Woodwind"]),
    ("bagpipe bagpipes", &["Bagpipes", "Accordion", "Woodwind"]),
    ("harmonica melodica", &["Harmonica", "Accordion"]),
    ("moog pad lead arp theremin", &["Synth"]),
    ("singer singing voice acapella acappella choir choral", &["Vocals", "Soprano"]),
    ("karaoke backing harmony harmonies", &["Lead vocals", "Instrumental"]),
    ("hiss noise hum crackle clean cleanup", &["Denoised", "Clean"]),
    ("echo delay dereverb room wet dry", &["Dry vocals", "No reverb"]),
    ("loud loudness brickwall clipped limiter declip", &["De-limited", "Restored"]),
    ("mp3 upscale hires hi-res treble bandwidth", &["Restored", "Super-resolution"]),
    ("surround 5.1 upmix widen mono", &["Center"]),
];

/// The models nearest to what was looked for, when none has it in its
/// name: by related instruments, then by a misspelling.
pub fn closest<'a>(models: &'a [Model], words: &str) -> Vec<&'a Model> {
    let words = words.to_lowercase();
    let words: Vec<&str> = words.split_whitespace().filter(|w| w.chars().count() >= 3).collect();
    let mut out: Vec<&Model> = Vec::new();
    let mut add = |name: &str| {
        // (Made for exactly that first, then what mentions it.)
        let made = |m: &&Model| m.target_name.eq_ignore_ascii_case(name);
        let shown = || models.iter().filter(|m| !m.hidden);
        for m in shown().filter(made).chain(shown().filter(|m| matches(m, name))) {
            if !out.iter().any(|o| o.id == m.id) {
                out.push(m);
            }
        }
    };
    for w in &words {
        for (asked, near) in NEAREST {
            if asked.split(' ').any(|a| a.starts_with(w) || (a.len() >= 4 && w.starts_with(a)) || off_by(a, w)) {
                near.iter().for_each(|n| add(n));
            }
        }
    }
    let names: std::collections::BTreeSet<String> = models
        .iter()
        .filter(|m| !m.hidden)
        .flat_map(|m| m.output_names())
        .flat_map(|n| n.to_lowercase().split_whitespace().map(str::to_string).collect::<Vec<_>>())
        .collect();
    for n in names.iter().filter(|n| words.iter().any(|w| off_by(n, w))) {
        add(n);
    }
    out.truncate(8);
    out
}

/// The same word but for a slip or two of the keys.
fn off_by(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().min(b.len()) < 4 || a.len().abs_diff(b.len()) > 2 {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let sub = corner + usize::from(x != y);
            corner = row[j + 1];
            row[j + 1] = sub.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()] <= if a.len() >= 7 { 2 } else { 1 }
}

/// The kind a model is listed under in its own section.
pub fn kind_name(m: &Model) -> &'static str {
    kind_of(m).0
}

/// What `tab` lists: its kinds of model in order, the best published score
/// first under each heading, unscored last.
pub fn groups<'a>(models: &'a [Model], tab: &str) -> Vec<Group<'a>> {
    let mut out: Vec<Group> = Vec::new();
    for m in models.iter().filter(|m| !m.hidden) {
        let (kind, part) = if tab_named(&m.category) == tab {
            kind_of(m)
        } else if stem_for(m, tab).is_some() {
            (tab_named(tab), "")
        } else {
            continue;
        };
        let g = match out.iter().position(|g| g.kind == kind) {
            Some(i) => &mut out[i],
            None => {
                out.push(Group { kind, parts: Vec::new() });
                out.last_mut().unwrap()
            }
        };
        match g.parts.iter_mut().find(|p| p.0 == part) {
            Some(p) => p.1.push(m),
            None => g.parts.push((part, vec![m])),
        }
    }
    let at = |all: &[&str], x: &str| all.iter().position(|k| *k == x);
    out.sort_by_key(|g| at(&KINDS, g.kind));
    for g in &mut out {
        g.parts.sort_by_key(|p| at(&PARTS, p.0));
        for (_, v) in &mut g.parts {
            let score = |m: &Model| score_in(m, tab).unwrap_or(-1.0);
            v.sort_by(|a, b| score(b).total_cmp(&score(a)));
        }
    }
    out
}

/// "SDR 11.00 dB", or "SDR not published". A several-stem model lists
/// each stem's score.
pub fn sdr_text(m: &Model) -> String {
    if m.custom {
        return "Imported".into();
    }
    if (m.native() && !m.splits()) || m.plugin().is_some() {
        // No separation score: what it is for (its note), or where it runs.
        if !m.sdr_note.is_empty() {
            return m.sdr_note.clone();
        }
        return "Runs inside AudiForm 2".into();
    }
    let parts: Vec<String> = m
        .stems
        .iter()
        .filter_map(|s| s.sdr.map(|v| format!("{} {v:.1}", s.name.to_lowercase())))
        .collect();
    if !parts.is_empty() {
        return format!("SDR {} dB", parts.join(", "));
    }
    match m.sdr {
        Some(v) => format!("SDR {v:.2} dB"),
        // (Rebuilt or remade sound has no separation score to publish.)
        None if m.rest_name.is_empty() && m.stems.len() == 1 => String::new(),
        None => "SDR not published".into(),
    }
}

impl Dirs {
    /// Every downloaded copy of `m` (Audiform2's own and Audiform's).
    pub fn model_copies(&self, m: &Model) -> Vec<PathBuf> {
        self.search_roots()
            .into_iter()
            .map(|r| r.join("models").join(format!("{}.ckpt", m.id)))
            .filter(|p| p.is_file())
            .collect()
    }

    /// Whether `path` is in Audiform's folder (so removing it affects
    /// Audiform too).
    pub fn is_shared(&self, path: &Path) -> bool {
        self.legacy.as_ref().is_some_and(|l| path.starts_with(l))
    }

}

/// Removes every downloaded copy of a model.
pub fn remove_model(dirs: &Dirs, m: &Model) -> Result<(), String> {
    for p in dirs.model_copies(m) {
        std::fs::remove_file(&p).map_err(|e| format!("Could not remove {}: {e}", p.display()))?;
    }
    Ok(())
}

/// Checks a downloaded model against its pinned checksum. Sets `flag` when
/// it no longer matches (the catalog moved to a new file, or it was
/// damaged), so the panel offers Update.
pub fn check_model(dirs: &Dirs, m: &Model, p: &Shared) -> Result<bool, String> {
    let path = dirs
        .model(m)
        .ok_or_else(|| format!("{} is not downloaded.", m.name))?;
    if m.sha256.is_empty() {
        return Ok(false);
    }
    set(p, |g| {
        g.indeterminate = true;
        g.status = "Checking the file".into();
    });
    let stale = !sha256_file(&path)?.eq_ignore_ascii_case(&m.sha256);
    set(p, |g| g.flag = stale);
    Ok(stale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A panic in a job's work comes back as an error, and progress can
    /// still be set after a panic poisoned its lock.
    #[test]
    fn a_panicking_job_still_reports() {
        let r: Result<(), String> = catch_panic(|| panic!("out of bounds"));
        assert!(r.unwrap_err().contains("out of bounds"));
        let n = 3;
        let r: Result<(), String> = catch_panic(|| panic!("{n} stems"));
        assert!(r.unwrap_err().contains("3 stems"));
        assert_eq!(catch_panic(|| Ok(7)), Ok(7));
        let p: Shared = Arc::new(Mutex::new(Progress::default()));
        let p2 = p.clone();
        let _ = std::thread::spawn(move || {
            let _g = p2.lock().unwrap();
            panic!("while holding the lock");
        })
        .join();
        assert!(p.is_poisoned());
        set(&p, |g| g.done = true);
        assert!(p.lock().unwrap_or_else(|e| e.into_inner()).done);
    }

    /// curl's own messages for each way a download fails.
    #[test]
    fn download_errors_say_what_happened() {
        let e = download_error(
            Some(28),
            "curl: (28) Operation too slow. Less than 1024 bytes/sec transferred the last 60 seconds",
        );
        assert!(e.contains("stalled") && e.contains("60 seconds"), "{e}");
        let e = download_error(
            Some(28),
            "curl: (28) Connection timed out after 20404 milliseconds",
        );
        assert!(e.contains("within 20 seconds"), "{e}");
        let e = download_error(
            Some(28),
            "curl: (28) Failed to connect to github.com port 443 after 20001 ms: Timeout was reached",
        );
        assert!(e.contains("within 20 seconds"), "{e}");
        let e = download_error(
            Some(22),
            "curl: (22) The requested URL returned error: 404\n",
        );
        assert!(e.contains("(404)"), "{e}");
        let e = download_error(Some(6), "curl: (6) Could not resolve host: github.com\n");
        assert_eq!(
            e,
            "Download failed: curl: (6) Could not resolve host: github.com"
        );
    }

    #[test]
    fn heard_notes_keep_their_times_in_the_midi_file() {
        // (A pedal down again the moment it came up, and one past the last note.)
        let heard = [(0.0123, 0.5, 60, 0), (1.5, 300.25, 21, 127), (0.1, 2.0, -64, 127), (2.0, 301.0, -64, 127)];
        let imp = af2_interop::smf::read(&notes_to_midi(&heard, "Song", "Piano notes").unwrap()).unwrap();
        let t = &imp.tracks[0];
        assert_eq!((imp.tracks.len(), t.name.as_str(), t.notes.len()), (1, "Piano notes", 2));
        let near = |beats: f64, secs: f64| assert!((imp.tempo.secs(beats) - secs).abs() < 0.0003, "{beats} {secs}");
        for (n, h) in t.notes.iter().zip(&heard) {
            assert_eq!((n.pitch as i32, n.velocity), (h.2, h.3.max(1)));
            near(n.start, h.0);
            near(n.start + n.length, h.1);
        }
        let pedal: Vec<bool> = t.controls.iter().map(|e| e.value >= 0.5).collect();
        assert_eq!(pedal, [true, false, true, false]);
        near(t.controls[3].at, 301.0);
    }

    #[test]
    fn a_model_run_in_process_writes_its_results_per_channel_pair() {
        let m = catalog(&Dirs { own: std::env::temp_dir(), legacy: None })
            .into_iter()
            .find(|m| m.id == "voice-denoise")
            .unwrap();
        assert_eq!(m.plugin(), Some("org.audiform.voice-denoise"));
        assert!(!m.native());
        let out = std::env::temp_dir().join(format!("af2-inproc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        // Four channels: two stereo pairs go through the pass apiece.
        let mut src = AudioBuffer::new(48_000, 4, 1000);
        for (c, ch) in src.channels.iter_mut().enumerate() {
            ch.fill(0.1 * (c + 1) as f32);
        }
        let calls = Arc::new(Mutex::new(0));
        let n = calls.clone();
        let pass: InProcess = Box::new(move |input, _cancel, progress| {
            *n.lock().unwrap() += 1;
            progress(1.0);
            let mut half = input.clone();
            for ch in &mut half.channels {
                ch.iter_mut().for_each(|x| *x *= 0.5);
            }
            Ok(vec![half.clone(), half])
        });
        let channels = Channels { mask: None, enabled: vec![true; 4] };
        let p = spawn_in_process(
            m,
            Arc::new(src),
            "take".into(),
            out.clone(),
            Arc::new(AtomicBool::new(false)),
            channels,
            pass,
        );
        let outs = loop {
            let g = p.lock().unwrap();
            if g.done {
                assert!(g.error.is_none(), "{:?}", g.error);
                break g.outputs.clone();
            }
            drop(g);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(*calls.lock().unwrap(), 2);
        let names: Vec<&str> = outs.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Clean", "Removed noise"]);
        assert!(outs[0].1.ends_with("take (Clean).flac"));
        assert!(outs.iter().all(|(_, f)| f.is_file()));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn idle_engines_are_stopped_but_never_mid_job() {
        use std::time::{Duration, Instant};
        let set = |ago: u64| {
            *LAST_USED.lock().unwrap() = Some(Instant::now() - Duration::from_secs(ago));
        };
        // Recently used: kept.
        set(10);
        assert!(!stop_idle_engines(Duration::from_secs(120)));
        // A job running (its engine locked): kept, however long ago.
        set(600);
        {
            let _busy = enhance_engine::ENGINE.lock().unwrap();
            assert!(!stop_idle_engines(Duration::from_secs(120)));
        }
        // Idle long enough: stopped, and the clock cleared.
        assert!(stop_idle_engines(Duration::from_secs(120)));
        assert!(LAST_USED.lock().unwrap().is_none());
        // Nothing used since: nothing to stop.
        assert!(!stop_idle_engines(Duration::ZERO));
    }

    /// `AF2_MONO` (a mono recording) through the mono-to-stereo model as the
    /// app runs it: the result is a stereo file, its sides different.
    #[test]
    #[ignore]
    fn a_mono_recording_comes_back_stereo() {
        let Some(f) = std::env::var_os("AF2_MONO") else { return };
        let mut b = af2_io::decode_file(Path::new(&f)).unwrap();
        b.channels.truncate(1);
        let n = b.frames().min(b.rate as usize * 25);
        b.channels = vec![af2_core::Chan::from(b.channels[0][..n].to_vec())];
        let dirs = Dirs::detect();
        let m = catalog(&dirs).into_iter().find(|m| m.id == "stereoize-gilliaan").unwrap();
        let out = std::env::temp_dir().join("af2-mono-test");
        std::fs::create_dir_all(&out).unwrap();
        let p = spawn_channels(dirs, m, Arc::new(b), "mono".into(), out, true, None, Default::default(), Default::default());
        while !p.lock().unwrap().done {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let g = p.lock().unwrap();
        assert!(g.error.is_none(), "{:?}", g.error);
        assert_eq!(g.outputs.len(), 1);
        let y = af2_io::decode_file(&g.outputs[0].1).unwrap();
        assert_eq!((y.num_channels(), y.frames()), (2, n));
        let apart: f32 = y.channels[0].iter().zip(y.channels[1].iter()).map(|(a, b)| (a - b).powi(2)).sum();
        assert!(apart > 1.0, "the sides are the same");
        // Folded down, it is the recording again, at its own level (at
        // another rate than the model's, but for the rate conversion).
        let x = af2_io::decode_file(Path::new(&f)).unwrap();
        let (mut off, mut all) = (0.0f64, 0.0f64);
        for i in 0..n {
            let v = x.channels[0][i];
            off += (0.5 * (y.channels[0][i] + y.channels[1][i]) - v).powi(2) as f64;
            all += v.powi(2) as f64;
        }
        let db = 10.0 * (off / all).log10();
        eprintln!("fold-down off by {db:.1} dB, sides apart {apart:.1}");
        assert!(db < if x.rate == 44_100 { -60.0 } else { -30.0 }, "fold-down off by {db:.1} dB");
        let _ = std::fs::remove_file(&g.outputs[0].1);
    }

    #[test]
    fn results_are_flac_at_the_source_depth_unless_that_would_lose_something() {
        use af2_io::export::SampleFormat;
        let dir = std::env::temp_dir().join(format!("af2-results-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tone = |amp: f32, step: f32| {
            let s: Vec<f32> = (0..4410)
                .map(|i| ((i as f32 * 0.05).sin() * amp / step).round() * step)
                .collect();
            AudioBuffer { rate: 44_100, channels: vec![s.clone().into(), s.into()] }
        };
        // A 16-bit source is found as one; a 24-bit or float one is not.
        assert_eq!(source_depth(&tone(0.5, 1.0 / 32768.0)), SampleFormat::I16);
        assert_eq!(source_depth(&tone(0.5, 1.0 / 8_388_608.0)), SampleFormat::I24);
        let quiet = tone(0.5, 1.0 / 8_388_608.0);
        let f = write_result(&dir, "song (Vocals)", &quiet, SampleFormat::I24, None).unwrap();
        assert!(f.ends_with("song (Vocals).flac"));
        let back = af2_io::decode_file(&f).unwrap();
        assert_eq!(back.rate, 44_100);
        let err = back.channels[0].iter().zip(quiet.channels[0].iter()).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err < 1e-6, "24-bit FLAC round trip off by {err}");
        // Over full scale: float WAV, so nothing clips.
        let hot = tone(1.3, 1.0 / 8_388_608.0);
        let f = write_result(&dir, "song (Instrumental)", &hot, SampleFormat::I24, None).unwrap();
        assert!(f.ends_with("song (Instrumental).wav"));
        let peak = af2_io::decode_file(&f).unwrap().channels[0].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 1.2);
        // And the job says by how much (1.3 is 2.28 dB over); not when nothing is.
        for (buf, want) in [(&hot, 2.28), (&quiet, 0.0)] {
            let p = Shared::default();
            let g = multichannel::Grouped { stems: vec![buf.clone()], skipped: Vec::new() };
            let any = Channels { mask: None, enabled: Vec::new() };
            write_stems(&["Vocals".into()], &g, "over", &dir, &any, SampleFormat::I24, &p, Vec::new()).unwrap();
            let over = p.lock().unwrap().over_db;
            assert!((over - want).abs() < 0.01, "{over} against {want}");
        }
        // A speaker layout FLAC can't carry: float WAV.
        let mut six = quiet.clone();
        six.channels = vec![quiet.channels[0].clone(); 6];
        let f = write_result(&dir, "film (Dialogue)", &six, SampleFormat::I24, Some(0x60f)).unwrap();
        assert!(f.ends_with("film (Dialogue).wav"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_data_folder_moves_to_the_new_name() {
        let root = std::env::temp_dir().join(format!("af2-appdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // A fresh install: the new name, nothing made.
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(app_dir_in(&root), root.join(APP_DIR));
        assert!(!root.join(APP_DIR).exists());
        // An old folder: moved, with what was in it.
        std::fs::create_dir_all(root.join("Audiform27").join("themes")).unwrap();
        std::fs::write(root.join("Audiform27").join("prefs.json"), "{}").unwrap();
        assert_eq!(app_dir_in(&root), root.join(APP_DIR));
        assert!(root.join(APP_DIR).join("prefs.json").is_file());
        assert!(root.join(APP_DIR).join("themes").is_dir());
        assert!(!root.join("Audiform27").exists());
        // Both there (an old copy came back): the new one wins, the old is left alone.
        std::fs::create_dir_all(root.join("Audiform27")).unwrap();
        assert_eq!(app_dir_in(&root), root.join(APP_DIR));
        assert!(root.join("Audiform27").is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_super_resolution_model_gets_its_cutoff_in_the_job() {
        let entry = r#"[{"id": "sr", "name": "SR", "category": "Enhancement", "sdr": null,
            "target_name": "Restored", "rest_name": "", "stems": [{"name": "Restored", "sdr": 0}],
            "cutoff": {"min_hz": 2000, "max_hz": 16000},
            "spec": {"sample_rate": 48000}}]"#;
        let m = &serde_json::from_str::<Vec<Model>>(entry).unwrap()[0];
        let j = |hz| json!({ "spec": m.with_cutoff(hz).spec });
        assert_eq!(j(Some(11_025.4))["spec"]["input_cutoff_hz"], 11_025.0);
        assert_eq!(j(Some(22_050.0))["spec"]["input_cutoff_hz"], 16_000.0, "kept to what it takes");
        assert!(j(None)["spec"].get("input_cutoff_hz").is_none());
        // A separation model has no such setting.
        let dirs = Dirs { own: std::env::temp_dir().join("af2-none"), legacy: None };
        let sep = catalog(&dirs).into_iter().find(|m| m.id == "bs-roformer-sw").unwrap();
        assert!(sep.cutoff.is_none());
        assert_eq!(sep.with_cutoff(Some(8000.0)), sep);
    }

    /// The enhancement models through the whole job, with their real
    /// weights (large, not in the repository: set `AF2_ENHANCE_REF` to the
    /// folder holding `apollo.bin`, `apollo_uni.ckpt` and
    /// `g_16kto48k.safetensors`), in the engine program
    /// (`AF2_ENHANCE_ENGINE`, else one beside the test).
    #[test]
    #[ignore]
    fn enhancement_models_run_as_a_job() {
        let Some(refdir) = std::env::var_os("AF2_ENHANCE_REF").map(PathBuf::from) else { return };
        let own = std::env::temp_dir().join(format!("af2-enhance-job-{}", std::process::id()));
        std::fs::create_dir_all(own.join("models")).unwrap();
        std::fs::copy(refdir.join("apollo.bin"), own.join("models/apollo.ckpt")).unwrap();
        std::fs::copy(refdir.join("g_16kto48k.safetensors"), own.join("models/ap-bwe.ckpt")).unwrap();
        std::fs::copy(refdir.join("apollo_uni.ckpt"), own.join("models/apollo-uni.ckpt")).unwrap();
        // 6 GB: linked, not copied.
        let big = refdir.join("audiosr_basic.bin");
        let with_audiosr = big.is_file() && std::fs::hard_link(&big, own.join("models/audiosr.ckpt")).is_ok();
        let dirs = Dirs { own: own.clone(), legacy: None };
        let c = catalog(&dirs);
        // A voice-like buzz recorded at 16 kHz (nothing above 8 kHz), stereo.
        let rate = 16_000;
        let n = rate as usize * 2;
        let ch: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                (0..30).map(|h| ((h + 1) as f32 * 2.0 * std::f32::consts::PI * 140.0 * t).sin() / (h + 1) as f32).sum::<f32>() * 0.1
            })
            .collect();
        let src = Arc::new(AudioBuffer { rate, channels: vec![af2_core::Chan::from(ch.clone()), af2_core::Chan::from(ch)] });
        let mut runs = vec![("ap-bwe", Some(8_000.0)), ("apollo", None), ("apollo-uni", None)];
        if with_audiosr && std::env::var_os("AF2_SKIP_AUDIOSR").is_none() {
            runs.push(("audiosr", Some(8_000.0)));
        }
        for (id, cutoff) in runs {
            let m = pick_variant(&c, c.iter().find(|m| m.id == id).unwrap(), cutoff).with_cutoff(cutoff);
            assert_eq!(m.id, id);
            let out_dir = own.join("out");
            let p = spawn_channels(
                dirs.clone(), m.clone(), src.clone(), "voice".into(), out_dir.clone(), id == "audiosr", None,
                Arc::new(AtomicBool::new(false)), Channels { mask: None, enabled: vec![true, true] },
            );
            let t = std::time::Instant::now();
            loop {
                let g = p.lock().unwrap();
                if g.done {
                    assert!(g.error.is_none(), "{id}: {:?}", g.error);
                    let (stem, file) = &g.outputs[0];
                    let b = af2_io::decode_file(file).unwrap();
                    eprintln!("{id}: {stem} at {} Hz, {} frames, took {:?}", b.rate, b.frames(), t.elapsed());
                    assert_eq!(b.rate, m.sample_rate());
                    assert_eq!(b.num_channels(), 2);
                    // The result has sound above the old 8 kHz top.
                    let above = af2_dsp::bandwidth::cutoff(&b).unwrap_or(b.rate as f32 / 2.0);
                    eprintln!("{id}: sound now reaches {above} Hz");
                    if !id.starts_with("apollo") {
                        assert!(above > 12_000.0, "{id} rebuilt nothing above 8 kHz");
                    }
                    break;
                }
                drop(g);
                assert!(t.elapsed().as_secs() < 300);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        // Cancelled partway: stops at once, and the next job still runs.
        let m = c.iter().find(|m| m.id == "apollo-uni").unwrap().clone();
        let long = Arc::new(AudioBuffer { rate: 44_100, channels: vec![af2_core::Chan::from(vec![0.1; 44_100 * 120])] });
        let cancel = Arc::new(AtomicBool::new(false));
        let p = spawn_channels(
            dirs.clone(), m.clone(), long, "long".into(), own.join("out"), false, None,
            cancel.clone(), Channels { mask: None, enabled: vec![true] },
        );
        while p.lock().unwrap().status != "Enhancing" {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let t = std::time::Instant::now();
        cancel.store(true, Ordering::Relaxed);
        while !p.lock().unwrap().done {
            assert!(t.elapsed().as_secs() < 5, "cancel is prompt");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        eprintln!("cancelled in {:?}: {:?}", t.elapsed(), p.lock().unwrap().error);
        let p = spawn_channels(
            dirs.clone(), m, src.clone(), "again".into(), own.join("out"), false, None,
            Arc::new(AtomicBool::new(false)), Channels { mask: None, enabled: vec![true, true] },
        );
        while !p.lock().unwrap().done {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(p.lock().unwrap().error.is_none(), "{:?}", p.lock().unwrap().error);
        let _ = std::fs::remove_dir_all(&own);
    }

    #[test]
    fn audiosr_takes_its_steps_in_the_job() {
        let dirs = Dirs { own: std::env::temp_dir().join("af2-none"), legacy: None };
        let c = catalog(&dirs);
        let m = c.iter().find(|m| m.id == "audiosr").unwrap();
        assert_eq!(m.steps, vec![25, 50, 100]);
        assert_eq!(m.with_steps(Some(25)).spec["steps"], 25);
        assert!(m.with_steps(Some(7)).spec.get("steps").is_none(), "only what it offers");
        assert!(m.with_steps(None).spec.get("steps").is_none());
        assert!(c.iter().find(|m| m.id == "apollo").unwrap().steps.is_empty());
    }

    #[test]
    fn the_ap_bwe_file_is_picked_by_where_the_sound_stops() {
        let dirs = Dirs { own: std::env::temp_dir().join("af2-none"), legacy: None };
        let c = catalog(&dirs);
        let m = c.iter().find(|m| m.id == "ap-bwe").unwrap();
        assert!(m.native() && !m.hidden && m.cutoff.is_some());
        let pick = |hz| pick_variant(&c, m, hz).id;
        assert_eq!(pick(None), "ap-bwe");
        assert_eq!(pick(Some(3_400.0)), "ap-bwe-8k", "a phone call: the lowest there is");
        assert_eq!(pick(Some(4_000.0)), "ap-bwe-8k");
        assert_eq!(pick(Some(5_512.0)), "ap-bwe-8k");
        assert_eq!(pick(Some(6_100.0)), "ap-bwe-12k");
        assert_eq!(pick(Some(8_000.0)), "ap-bwe");
        assert_eq!(pick(Some(11_025.0)), "ap-bwe");
        assert_eq!(pick(Some(16_000.0)), "ap-bwe-24k");
        // Every version is in the list, hidden, with its own file.
        for id in &m.variants {
            let v = c.iter().find(|x| &x.id == id).unwrap();
            assert!(v.hidden && v.native() && v.sha256.len() == 64 && v.input_cutoff_hz.is_some());
        }
        let apollo = c.iter().find(|m| m.id == "apollo").unwrap();
        assert_eq!(apollo.sample_rate(), 44_100);
        assert_eq!(pick_variant(&c, apollo, Some(16_000.0)).id, "apollo");
    }

    #[test]
    fn catalog_parses_and_ids_are_unique() {
        let dirs = Dirs {
            own: std::env::temp_dir().join("af2-none"),
            legacy: None,
        };
        let c = catalog(&dirs);
        assert!(c.len() >= 10);
        let mut ids: Vec<_> = c.iter().map(|m| m.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), c.len());
        let six = c.iter().find(|m| m.id == "bs-roformer-sw").unwrap();
        assert_eq!(six.output_names().len(), 6);
        assert_eq!(six.sample_rate(), 44_100);
    }

    #[test]
    fn models_imported_before_run_on_our_engine() {
        let entry = |stems: &str, arch: &str| {
            let t = format!(
                r#"{{"id": "custom-x", "name": "X", "category": "Vocals", "sdr": null, "custom": true,
                "target_name": "Vocals", "rest_name": "Instrumental", "stems": {stems},
                "spec": {{"arch": "{arch}", "sample_rate": 44100}}}}"#
            );
            serde_json::from_str::<Model>(&t).unwrap().brought_up_to_date()
        };
        let two = entry("[]", "mel");
        assert!(two.native() && two.splits() && two.spec["arch"] == "mel-roformer");
        assert_eq!(two.output_names(), ["Vocals", "Instrumental"]);
        assert!(two.spec["rest"] == true && two.spec["keep"] == json!([0]));
        let parts = entry(r#"[{"name": "High"}, {"name": "Mid"}, {"name": "Low"}]"#, "bs");
        assert!(parts.native() && parts.spec["arch"] == "bs-roformer" && parts.spec.get("rest").is_none());
        assert_eq!(parts.output_names(), ["High", "Mid", "Low"]);
        assert_eq!(two.clone().brought_up_to_date(), two);
    }

    #[test]
    fn a_search_with_no_model_gives_its_relatives() {
        let all = catalog(&Dirs { own: std::env::temp_dir().join("af2-none"), legacy: None });
        let gives = |w: &str| {
            assert!(!all.iter().any(|m| !m.hidden && matches(m, w)), "{w} has a model");
            closest(&all, w).iter().map(|m| m.target_name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(gives("xylophone")[..3], ["Marimba", "Glockenspiel", "Bells"]);
        assert!(gives("vibraphone").contains(&"Marimba".into()));
        assert!(gives("bagpipes").contains(&"Accordion".into()));
        assert!(gives("saxaphone").contains(&"Saxophone".into()), "{:?}", gives("saxaphone"));
        assert!(gives("qqqqqq").is_empty());
        // Every relative named is one some model has.
        for (asked, near) in NEAREST {
            assert!(near.iter().any(|n| all.iter().any(|m| !m.hidden && matches(m, n))), "{asked}");
        }
    }

    #[test]
    fn an_import_is_placed_by_what_it_gives() {
        let all = catalog(&Dirs { own: std::env::temp_dir().join("af2-none"), legacy: None });
        let at = |o: &[&str], n: &str| place_for(&all, &o.iter().map(|s| s.to_string()).collect::<Vec<_>>(), n);
        assert_eq!(at(&["Saxophone", "Other"], "x"), Some(("Wind", "Woodwind")));
        assert_eq!(at(&["target", "other"], "mbr violin v2"), Some(("Strings", "Bowed strings")));
        assert_eq!(at(&["dry", "other"], "big dereverb"), Some(("Enhancement", "Reverb, echo and effects")));
        assert_eq!(at(&["target", "other"], "mbr 01"), None);
        // Listed there, under its own heading.
        let mut m = all.iter().find(|m| m.target_name == "Saxophone").unwrap().clone();
        (m.id, m.custom, m.kind) = ("mine".into(), true, "Woodwind".into());
        let list = [all.clone(), vec![m]].concat();
        let g = groups(&list, "Wind");
        let wood = g.iter().find(|g| g.kind == "Woodwind").unwrap();
        assert!(wood.parts.iter().any(|p| p.0 == IMPORTED && p.1[0].id == "mine"));
    }

    fn test_catalog() -> Vec<Model> {
        catalog(&Dirs {
            own: std::env::temp_dir().join("af2-none"),
            legacy: None,
        })
    }

    #[test]
    fn every_model_has_a_pinned_download_on_an_allowed_host() {
        for m in test_catalog() {
            assert!(TABS.contains(&m.category.as_str()), "{}", m.id);
            if m.plugin().is_some() {
                // Its download is the plug-in's, pinned by its own .sha256.
                assert!(m.url.is_empty() && m.bytes > 0, "{}", m.id);
                continue;
            }
            assert!(allowed(&m.url), "{}", m.id);
            assert!(parse_sha256(&m.sha256).is_some(), "{}", m.id);
            assert!(m.bytes > 0 && m.spec["arch"].is_string(), "{}", m.id);
            assert!(TABS.contains(&m.category.as_str()), "{}", m.id);
        }
        assert!(allowed("https://huggingface.co/a/b/resolve/main/m.ckpt"));
        assert!(!allowed("http://github.com/x"));
        assert!(!allowed("https://github.com.evil.example/x"));
    }

    #[test]
    fn every_model_is_listed_with_its_kind_in_its_tab() {
        let c = test_catalog();
        let kinds = |t: &str| groups(&c, t).iter().map(|g| g.kind).collect::<Vec<_>>();
        assert_eq!(kinds("Vocals"), ["Vocals and instrumental", "Several voices"]);
        assert_eq!(kinds("All Stems"), ["Six stems"]);
        assert_eq!(kinds("Drums"), ["Drums", "Drum kit pieces"]);
        assert_eq!(kinds("Strings"), ["Bowed strings", "Orchestra"]);
        assert_eq!(kinds("Wind"), ["Woodwind", "Brass"]);
        assert_eq!(kinds("Percussion"), ["Percussion", "Hand percussion", "Tuned percussion and bells"]);
        assert_eq!(kinds("Guitar"), ["Guitar", "Acoustic and electric", "Lead and rhythm"]);
        assert_eq!(kinds("Stereo"), ["Center, width and mono to stereo"]);
        // The search finds a model by its instrument, its kind or its name.
        let found = |w: &str| c.iter().filter(|m| matches(m, w)).map(|m| m.id.as_str()).collect::<Vec<_>>();
        assert_eq!(found("TROMBONE"), ["mega53-trombone"]);
        assert!(found("brass").contains(&"mega53-tuba") && found("reverb").contains(&"deeffect-gilliaan"));
        assert!(found("xylophone").is_empty());
        assert_eq!(
            kinds("Enhancement"),
            [
                "Denoise",
                "Reverb, echo and effects",
                "Breaths and crowd noise",
                "Restore damaged or compressed sound",
                "Super-resolution (rebuild the missing top end)"
            ]
        );
        for t in TABS {
            assert!(!kinds(t).is_empty(), "{t} is empty");
            for g in groups(&c, t) {
                assert!(KINDS.contains(&g.kind) && g.parts.iter().all(|p| PARTS.contains(&p.0)), "{}", g.kind);
            }
        }
        for m in c.iter().filter(|m| !m.hidden) {
            let n = groups(&c, &m.category).iter().flat_map(|g| g.models()).filter(|x| x.id == m.id).count();
            assert_eq!(n, 1, "{}", m.id);
        }
        // Best score first; instrumental scores apart from vocal ones.
        let vocals = groups(&c, "Vocals");
        assert_eq!(vocals[0].parts[0].1[0].id, "unwa-hyperace-v2-voc");
        assert_eq!(vocals[0].parts[0].1[1].id, "mel-roformer-deux");
        assert_eq!(vocals[0].parts[1].1[0].id, "unwa-large-v2-inst");
        assert!(vocals[0].parts[1].1.iter().all(|m| m.target_name == "Instrumental"));
        let heads: Vec<_> = vocals[1].parts.iter().map(|p| p.0).collect();
        assert_eq!(heads, PARTS[3..6]);
        let ids = |t: &str, k: usize| groups(&c, t)[k].models().map(|m| m.id.as_str()).collect::<Vec<_>>();
        assert!(ids("Enhancement", 0).contains(&"voice-denoise"));
        assert_eq!(ids("Enhancement", 1).len(), 5);
    }

    #[test]
    fn the_six_stem_model_is_in_its_instruments_tabs_for_that_one() {
        let c = test_catalog();
        for t in ["Drums", "Bass", "Guitar", "Piano"] {
            let g = &groups(&c, t)[0];
            assert_eq!(g.kind, t);
            let six = g.models().find(|m| m.id == "bs-roformer-sw").unwrap();
            assert_eq!(stem_for(six, t), Some(t));
            assert!(score_in(six, t).is_some() && score_in(six, t) != score_in(six, "All Stems"), "{t}");
        }
        let six = c.iter().find(|m| m.id == "bs-roformer-sw").unwrap();
        assert!(stem_for(six, "All Stems").is_none() && stem_for(six, "Vocals").is_none());
    }

    #[test]
    fn old_tab_names_lead_to_the_new_tabs() {
        for (old, now) in [("Vocals", "Vocals"), ("Instruments", "All Stems"), ("Denoise", "Enhancement"), ("Enhance", "Enhancement"), ("?", "Vocals")] {
            assert_eq!(tab_named(old), now);
        }
        let mine = |category: &str, first: &str| {
            let t = format!(
                r#"{{"id": "custom-x", "name": "X", "category": "{category}", "sdr": null, "custom": true, "runner": "native",
                "target_name": "{first}", "rest_name": "The rest", "stems": [{{"name": "{first}"}}, {{"name": "The rest"}}],
                "spec": {{"arch": "bs-roformer"}}}}"#
            );
            serde_json::from_str::<Model>(&t).unwrap().brought_up_to_date()
        };
        assert_eq!(mine("Instruments", "Guitar").category, "Guitar");
        assert_eq!(mine("Instruments", "Banjo").category, "All Stems");
        let list = [mine("Denoise", "Clean")];
        assert_eq!(groups(&list, "Enhancement")[0].kind, IMPORTED);
    }

    #[test]
    fn the_engine_run_splitters_are_listed_with_their_settings() {
        let c = test_catalog();
        let get = |id: &str| c.iter().find(|m| m.id == id).unwrap_or_else(|| panic!("{id} listed"));
        for id in [
            "gabox-voc-fv7",
            "gabox-inst-flowers-v10",
            "unwa-hyperace-v2-voc",
            "unwa-hyperace-v2-inst",
            "unwa-large-v2-inst",
            "unwa-fno-inst",
            "anvuew-karaoke",
            "mel-denoise",
            "mel-denoise-aggressive",
            "bs-polarformer",
            "mel-roformer-kim",
            "xlance-synth",
            "xlance-percussion",
            "xlance-orchestra",
            "bs-resurrection-inst",
            "bs-resurrection-vocals",
            "gabox-inst-fv9",
            "gabox-inst-fvx",
            "becruily-inst",
            "mel-karaoke-becruily",
            "bs-karaoke-becruily",
            "dereverb-bs-anvuew",
            "dereverb-mel-anvuew",
            "dereverb-echo-sucial",
            "xlance-denoise",
            "xlance-dereverb",
            "aspiration-sucial",
            "mel-crowd-aufr33-viperx",
            "guitar-becruily",
        ] {
            let m = get(id);
            assert!(m.native() && m.splits(), "{id}");
            assert_eq!(m.output_names(), [m.target_name.clone(), m.rest_name.clone()], "{id}");
            // One mask estimator; the engine gives the mix less it as the rest.
            assert_eq!(m.spec["rest"], true, "{id}");
            assert!(matches!(m.spec["arch"].as_str(), Some("bs-roformer" | "mel-roformer")), "{id}");
            assert!(m.spec["chunk_size"].as_u64().is_some() && m.sha256.len() == 64, "{id}");
        }
        // Two mask estimators in the file: only the first is used, and the rest is the mix less it.
        for id in ["mel-karaoke-becruily", "aspiration-sucial", "centerwide-bs-v3"] {
            assert_eq!(get(id).spec["keep"], json!([0]), "{id}");
        }
        // Deux gives its instrumental itself.
        let deux = get("mel-roformer-deux");
        assert!(deux.native() && deux.stems.len() == 2 && deux.spec.get("rest").is_none());
        assert!(c.iter().all(|m| m.native() || m.plugin().is_some()));
        assert_eq!(get("gabox-inst-flowers-v10").spec["stft_normalized"], true);
        assert_eq!(sdr_text(get("mel-denoise")), "SDR 28.00 dB");
        assert_eq!(get("unwa-fno-inst").spec["zero_dc"], true);
        let choir = get("scnet-choir-satb");
        assert!(choir.splits() && choir.spec["arch"] == "scnet-masked");
        assert_eq!(choir.output_names(), ["Soprano", "Alto", "Tenor", "Bass"]);
        assert!(!choir.has_drums_stem());
    }

    #[test]
    fn the_drum_kit_splitter_runs_after_a_drums_stem() {
        let c = test_catalog();
        let d = c.iter().find(|m| m.id == DRUM_SPLITTER).expect("drum splitter listed");
        assert!(d.native() && d.splits() && d.spec["arch"] == "mdx23c");
        assert_eq!(d.output_names(), ["Kick", "Snare", "Toms", "Hi-hat", "Cymbals"]);
        assert!(sdr_text(d).contains("16.66") || sdr_text(d).contains("16.7"), "{}", sdr_text(d));
        // Offered after models with a Drums stem, not after others or itself.
        let six = c.iter().find(|m| m.id == "bs-roformer-sw").unwrap();
        assert!(six.has_drums_stem());
        assert!(six.with_drum_split(Some(d.clone())).then_drums.is_some());
        let vocals = c.iter().find(|m| m.id == "mel-roformer-kim").unwrap();
        assert!(vocals.with_drum_split(Some(d.clone())).then_drums.is_none());
        assert!(!d.has_drums_stem());
        // Not written into the catalog.
        let j = serde_json::to_value(six.with_drum_split(Some(d.clone()))).unwrap();
        assert!(j.get("then_drums").is_none());
    }

    /// `AF2_UPMIX` (a stereo recording) made into 5.1 as the app does it,
    /// into `AF2_UPMIX_OUT`; `AF2_UPMIX_SECS` seconds from `AF2_UPMIX_FROM`,
    /// or all of it. It folds down to the recording.
    #[test]
    #[ignore]
    fn a_stereo_recording_comes_back_in_surround() {
        let Some(f) = std::env::var_os("AF2_UPMIX").map(PathBuf::from) else { return };
        let number = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<f32>().ok());
        let mut b = af2_io::decode_file(&f).unwrap();
        let from = (number("AF2_UPMIX_FROM").unwrap_or(0.0) * b.rate as f32) as usize;
        let to = number("AF2_UPMIX_SECS").map_or(b.frames(), |s| b.frames().min(from + (s * b.rate as f32) as usize));
        b.channels = b.channels.iter().map(|c| af2_core::Chan::from(c[from..to].to_vec())).collect();
        let dirs = Dirs::detect();
        let m = catalog(&dirs).into_iter().find(|m| m.id == std::env::var("AF2_UPMIX_MODEL").as_deref().unwrap_or("centerwide-bs-v3")).unwrap().with_surround(true);
        let both = std::env::var_os("AF2_UPMIX_BOTH").is_some();
        let m = m.with_surrounds_by(catalog(&dirs).into_iter().find(|m| both && m.id == SURROUND_MODEL));
        let out = std::env::var_os("AF2_UPMIX_OUT").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("af2-upmix-test"));
        let name = f.file_stem().unwrap().to_string_lossy().to_string();
        let clock = std::time::Instant::now();
        let p = spawn_channels(dirs, m, Arc::new(b.clone()), name, out, true, None, Default::default(), Default::default());
        while !p.lock().unwrap().done {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let g = p.lock().unwrap();
        assert!(g.error.is_none(), "{:?}", g.error);
        assert_eq!(g.outputs.len(), 1);
        eprintln!("{:.1} s for {:.1} s: {:?}", clock.elapsed().as_secs_f32(), b.frames() as f32 / b.rate as f32, g.outputs);
        let y = af2_io::decode_file(&g.outputs[0].1).unwrap();
        assert_eq!((y.num_channels(), y.frames()), (6, b.frames()));
        let power = |v: &[f32]| v.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
        for (k, f) in upmix::fold(&y).iter().enumerate() {
            let m = &b.channels[k.min(b.num_channels() - 1)];
            let off: Vec<f32> = f.iter().zip(m.iter()).map(|(a, b)| a - b).collect();
            let off = 10.0 * (power(&off) / power(m)).log10();
            eprintln!("fold-down side {k}: {off:.1} dB off the recording");
            assert!(off < -80.0);
        }
    }

    #[test]
    fn only_center_and_wide_or_speaker_models_make_surround() {
        let c = test_catalog();
        let m = c.iter().find(|m| m.id == "centerwide-bs-v3").unwrap();
        assert!(m.upmixes() && !m.surround && m.with_surround(true).surround);
        assert!(!m.with_surround(false).surround);
        assert_eq!(c.iter().filter(|m| m.with_surround(true).surround).count(), 2);
        // One that gives the speakers makes the file from all of them.
        let m = c.iter().find(|m| m.id == "scnet-surround-jazzpear").unwrap();
        let some = m.with_stems(&["LFE".into()], true);
        assert!(m.gives_speakers() && some.keep.is_some() && some.everything_else);
        let all = some.with_surround(true);
        assert!(all.surround && all.keep.is_none() && !all.everything_else);
        // The two together: only on the center one, and only for the file.
        let wide = c.iter().find(|m| m.id == "centerwide-bs-v3").unwrap();
        let by = |x: &Model| x.with_surrounds_by(Some(m.clone())).surrounds_by.is_some();
        assert!(by(&wide.with_surround(true)) && !by(wide) && !by(&all));
        assert!(wide.with_surround(true).with_surrounds_by(Some(wide.clone())).surrounds_by.is_none());
        assert!(serde_json::to_value(m.with_surround(true)).unwrap().get("surround").is_none());
    }

    #[test]
    fn stems_can_be_picked_from_the_six() {
        let c = test_catalog();
        let six = c.iter().find(|m| m.id == "bs-roformer-sw").unwrap();
        assert!(six.picks_stems());
        assert!(!c.iter().find(|m| m.id == "duet-drypaintman").unwrap().picks_stems());
        let off = |keep: &[&str]| -> Vec<String> {
            six.output_names().into_iter().filter(|n| !keep.contains(&n.as_str())).collect()
        };
        // Everything ticked is the model as it is, with nothing left over.
        assert_eq!(&six.with_stems(&[], true), six);
        let piano = six.with_stems(&off(&["Piano"]), false);
        assert_eq!((piano.keep.as_deref(), piano.output_names()), (Some(&[5][..]), vec!["Piano".to_string()]));
        assert!(!piano.has_drums_stem());
        let two = six.with_stems(&off(&["Drums", "Bass"]), true);
        assert_eq!(two.output_names(), ["Bass", "Drums", EVERYTHING_ELSE]);
        assert!(two.has_drums_stem());
        assert!(serde_json::to_value(&two).unwrap().get("keep").is_none());
        // What is left and the stems add back up to the recording.
        let input = AudioBuffer { rate: 8_000, channels: af2_core::chans(vec![vec![0.5, -0.25, 0.75]]) };
        let stem = AudioBuffer { rate: 8_000, channels: af2_core::chans(vec![vec![0.25, 0.25, 0.0], vec![0.5, 0.0, 0.25]]) };
        let left = what_is_left(&input, &[stem]);
        assert_eq!(left.channels[0].to_vec(), [0.25, -0.5, 0.75]);
        assert_eq!(left.channels[1].to_vec(), [0.0, -0.25, 0.5]);
    }

    #[test]
    fn scores_read_as_published() {
        let c = test_catalog();
        let get = |id: &str| c.iter().find(|m| m.id == id).unwrap();
        assert_eq!(sdr_text(get("bs-polarformer")), "SDR 11.00 dB");
        assert_eq!(sdr_text(get("xlance-synth")), "SDR not published");
        assert!(sdr_text(get("bs-roformer-sw")).starts_with("SDR bass 14.6, drums 14.1"));
        assert_eq!(size_text(102_410_301), "102 MB");
        assert_eq!(size_text(913_106_900), "913 MB");
        assert_eq!(size_text(1_500_000_000), "1.5 GB");
    }

    #[test]
    fn checksum_files() {
        let h = "668559afdb7760fa72298cc5052e73923c7df753f900112cfc76b5524348364f";
        assert_eq!(
            parse_sha256(&format!("{}  x.zip\n", h.to_uppercase())),
            Some(h.into())
        );
        assert_eq!(parse_sha256("nope"), None);
        assert_eq!(parse_sha256(""), None);
    }

    #[test]
    fn the_six_stem_model_names_its_stems_in_order() {
        let c = test_catalog();
        let m = c.iter().find(|m| m.id == "bs-roformer-sw").unwrap();
        assert_eq!(
            m.output_names(),
            ["Bass", "Drums", "Other", "Vocals", "Guitar", "Piano"]
        );
    }

    #[test]
    fn remove_finds_every_copy() {
        let root = std::env::temp_dir().join(format!("af2-sep-test-{}", std::process::id()));
        let dirs = Dirs {
            own: root.join("own"),
            legacy: Some(root.join("legacy")),
        };
        let c = test_catalog();
        let m = &c[0];
        for r in dirs.search_roots() {
            std::fs::create_dir_all(r.join("models")).unwrap();
            std::fs::write(r.join("models").join(format!("{}.ckpt", m.id)), b"x").unwrap();
        }
        let copies = dirs.model_copies(m);
        assert_eq!(copies.len(), 2);
        assert!(dirs.is_shared(&copies[1]) && !dirs.is_shared(&copies[0]));
        remove_model(&dirs, m).unwrap();
        assert!(dirs.model(m).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Runs a real separation of a few seconds of tones with the installed
    /// engine and the first catalog model already downloaded, on the
    /// processor. Needs an installed engine and model; downloads nothing:
    /// `cargo test -p af2-separation -- --ignored live`.
    ///
    /// As of engine 0.2.0 (2026-11-19) this fails on purpose: the engine
    /// answers "This engine works only with Audiform: it is not compatible
    /// with the program that started it." Audiform2 surfaces that message
    /// as is; an engine build that accepts Audiform2 is the project
    /// lead's call.
    #[test]
    #[ignore]
    fn live_separation_with_the_installed_engine() {
        let dirs = Dirs::detect();
        let c = catalog(&dirs);
        let m = c
            .iter()
            .find(|m| dirs.model(m).is_some())
            .expect("a downloaded model")
            .clone();
        let rate = 44_100;
        let frames = rate as usize * 4;
        let mut buf = AudioBuffer::new(rate, 2, frames);
        for (i, s) in buf.channels[0].iter_mut().enumerate() {
            *s = 0.2 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin();
        }
        buf.channels[1] = buf.channels[0].clone();
        let out = std::env::temp_dir().join(format!("af2-live-{}", std::process::id()));
        let p = spawn(
            dirs,
            m.clone(),
            Arc::new(buf),
            "tone".into(),
            out.clone(),
            false,
            Some(1),
            Arc::new(AtomicBool::new(false)),
        );
        loop {
            std::thread::sleep(std::time::Duration::from_millis(200));
            if p.lock().unwrap().done {
                break;
            }
        }
        let g = p.lock().unwrap();
        assert!(g.error.is_none(), "{:?}", g.error);
        assert_eq!(g.outputs.len(), m.output_names().len());
        for (_, f) in &g.outputs {
            let b = af2_io::decode_file(f).unwrap();
            assert_eq!(b.frames(), frames);
            assert_eq!(b.rate, rate);
        }
        eprintln!("separated with {}: {:?}", m.id, g.outputs);
        let _ = std::fs::remove_dir_all(&out);
    }

    /// Tries catalogue models on a real recording with the installed engine:
    /// `AF2_TRY_INPUT=song.mp3 AF2_TRY_MODELS=id1,id2 cargo test -p
    /// af2-separation -- --ignored try_models --nocapture`. Each model's
    /// results go to `AF2_TRY_OUT` (default: the temp folder), and their
    /// levels and how well they add back up to the input are printed.
    #[test]
    #[ignore]
    fn try_models_on_a_recording() {
        let input = PathBuf::from(std::env::var("AF2_TRY_INPUT").expect("AF2_TRY_INPUT"));
        let ids = std::env::var("AF2_TRY_MODELS").expect("AF2_TRY_MODELS");
        let out_root = std::env::var_os("AF2_TRY_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("af2-try"));
        let src = Arc::new(af2_io::decode_file(&input).unwrap());
        let rms = |b: &AudioBuffer| {
            let n: usize = b.channels.iter().map(|c| c.frames()).sum();
            (b.channels.iter().flatten().map(|s| (*s as f64).powi(2)).sum::<f64>() / n.max(1) as f64).sqrt()
        };
        let db = |x: f64| 20.0 * x.max(1e-12).log10();
        let mut failed = Vec::new();
        for id in ids.split(',').map(str::trim) {
            let dirs = Dirs::detect();
            let m = catalog(&dirs).into_iter().find(|m| m.id == id).expect(id);
            // `AF2_TRY_STEMS`: only these stems (comma-separated), and the rest.
            let m = match std::env::var("AF2_TRY_STEMS") {
                Ok(want) => {
                    let off: Vec<String> =
                        m.output_names().into_iter().filter(|n| !want.split(',').any(|w| w.trim() == n)).collect();
                    m.with_stems(&off, true)
                }
                Err(_) => m,
            };
            let out = out_root.join(id);
            let t = std::time::Instant::now();
            let p = spawn(dirs, m.clone(), src.clone(), "song".into(), out, true, None, Arc::new(AtomicBool::new(false)));
            while !p.lock().unwrap().done {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            let g = p.lock().unwrap();
            if let Some(e) = &g.error {
                eprintln!("{id}: FAILED: {e}");
                failed.push(id.to_string());
                continue;
            }
            let outs: Vec<AudioBuffer> = g.outputs.iter().map(|(_, f)| af2_io::decode_file(f).unwrap()).collect();
            let finite = outs.iter().all(|b| b.channels.iter().flatten().all(|s| s.is_finite()));
            // How far the results' sum is from the input, against the input.
            let mut resid = 0.0f64;
            let mut n = 0usize;
            for (c, ch) in src.channels.iter().enumerate() {
                for (i, s) in ch.iter().enumerate() {
                    let sum: f32 = outs.iter().map(|b| b.channels[c.min(b.channels.len() - 1)].get(i).copied().unwrap_or(0.0)).sum();
                    resid += ((sum - s) as f64).powi(2);
                    n += 1;
                }
            }
            let levels: Vec<String> = g
                .outputs
                .iter()
                .zip(&outs)
                .map(|((name, _), b)| format!("{name} {:.1} dB", db(rms(b))))
                .collect();
            eprintln!(
                "{id}: {:.0} s, finite {finite}, input {:.1} dB, {}, sum off by {:.1} dB",
                t.elapsed().as_secs_f32(),
                db(rms(&src)),
                levels.join(", "),
                db((resid / n.max(1) as f64).sqrt()),
            );
            if !finite {
                failed.push(id.to_string());
            }
        }
        assert!(failed.is_empty(), "failed: {failed:?}");
    }

    #[test]
    fn finds_an_existing_audiform_install() {
        let d = Dirs::detect();
        // Only meaningful on a machine with Audiform installed; never fails.
        if let Some(legacy) = &d.legacy {
            assert!(legacy.ends_with("separation"));
        }
    }
}
