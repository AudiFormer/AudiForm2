// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! AI stem separation.
//!
//! The neural network runs in the separation engine 1.0
//! (`audiform-separate`), a separate, privately licensed program. AudiForm
//! 2 talks to it through `audiform-separate-client` (protocol 2): one
//! engine is started on the first Separate and kept for the session, the
//! model is loaded once and reused for every file until another is
//! loaded, and Cancel stops a run between chunks with the engine still
//! ready. The engine accepts only programs named `audiform2…` (this one is
//! `audiform2.exe`) whose handshake says version 2 or later.
//!
//! Where things live: Audiform2 keeps its own folder, and also finds the
//! engine and models an existing Audiform install already downloaded, so
//! nothing is fetched twice. `AUDIFORM_SEPARATE` points at a local engine
//! build for development.
//!
//! The model list grouping and score text, the engine checksum check and
//! update check, and removal are ported from Audiform's Audio Separation
//! (`src-tauri/src/separation/`, `src/app/separation.ts`; the project
//! lead's own files, see docs/clean-room.md).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use af2_core::AudioBuffer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const MIN_ENGINE: (u32, u32, u32) = (1, 0, 0);
/// The GitHub release that publishes engine 1.0 and its manifest.
pub const ENGINE_TAG: &str = "engine-v1.0.0";
/// What the handshake says AudiForm 2's version is.
pub const HOST_VERSION: &str = env!("CARGO_PKG_VERSION");

use audiform_separate_client as client;

pub mod enhance_engine;
pub mod import;
pub mod multichannel;
pub mod parts;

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
    /// "native": AudiForm 2 runs it itself (`af2-enhance`, kind
    /// `spec.arch`); otherwise the separation engine does.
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
        self.native() && !self.stems.is_empty()
    }

    /// The native plug-in that runs it (runner "plugin", `spec.plugin`):
    /// such a model has no file of its own; installing the plug-in is its
    /// download.
    pub fn plugin(&self) -> Option<&str> {
        (self.runner == "plugin").then(|| self.spec["plugin"].as_str()).flatten()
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
                for m in more {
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

    fn engine_file() -> &'static str {
        client::install::EXE
    }

    /// The engine to run: the env override, then ours (`engine2`). Audiform
    /// 1's engine 0.2 does not serve AudiForm 2, so it is not used; its
    /// downloaded models are.
    pub fn engine(&self) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("AUDIFORM_SEPARATE") {
            return Some(PathBuf::from(p));
        }
        Some(self.own_engine_path()).filter(|p| p.is_file())
    }

    pub fn own_engine_path(&self) -> PathBuf {
        client::engine::engine_dir(&self.own).join(Self::engine_file())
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

/// Parses `0.2.0`-style versions and checks them against [`MIN_ENGINE`].
pub fn engine_is_new_enough(version: &str) -> bool {
    let mut parts = version.trim().split('.').map(|p| p.trim().parse::<u32>());
    match (parts.next(), parts.next()) {
        (Some(Ok(a)), Some(Ok(b))) => {
            let c = parts.next().and_then(Result::ok).unwrap_or(0);
            (a, b, c) >= MIN_ENGINE
        }
        _ => false,
    }
}

pub fn engine_version(engine: &Path) -> Result<String, String> {
    let mut cmd = Command::new(engine);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("Could not start the separation engine: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn engine_asset() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("audiform-separate-windows-x64.zip")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("audiform-separate-linux-x64.zip")
    } else {
        None
    }
}

/// The engine release's manifest (version, protocol, each build's file,
/// size and SHA-256).
pub fn manifest_url() -> String {
    engine_url(client::MANIFEST_FILE)
}

pub fn engine_url(asset: &str) -> String {
    format!("https://github.com/AudiFormer/Audiform/releases/download/{ENGINE_TAG}/{asset}")
}

/// The job file for one run. `outputs` are the raw result files in
/// [`Model::output_names`] order.
pub fn job(
    m: &Model,
    checkpoint: &Path,
    input: &Path,
    outputs: &[PathBuf],
    gpu: bool,
    overlap: Option<u32>,
) -> Value {
    let mut spec = m.spec.clone();
    if let Some(o) = overlap {
        spec["num_overlap"] = json!(o.clamp(1, 8));
    }
    let files: Vec<Value> = if m.stems.is_empty() {
        vec![
            json!({ "path": outputs[0], "stems": [0] }),
            json!({ "path": outputs[1], "stems": [0], "rest": true }),
        ]
    } else {
        outputs
            .iter()
            .enumerate()
            .map(|(k, p)| json!({ "path": p, "stems": [k] }))
            .collect()
    };
    json!({
        "spec": spec,
        "checkpoint": checkpoint,
        "input": input,
        "outputs": files,
        "device": if gpu { "gpu" } else { "cpu" },
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Progress(f32),
    Done,
    Error { gpu: bool, message: String },
    Other(String),
}

pub fn parse_line(line: &str) -> Line {
    let line = line.trim();
    if let Some(p) = line.strip_prefix("progress ") {
        if let Ok(v) = p.trim().parse() {
            return Line::Progress(v);
        }
    }
    if line == "done" {
        return Line::Done;
    }
    if let Some(rest) = line.strip_prefix("error ") {
        return match rest.strip_prefix("gpu ") {
            Some(m) => Line::Error {
                gpu: true,
                message: m.into(),
            },
            None => Line::Error {
                gpu: false,
                message: rest.into(),
            },
        };
    }
    Line::Other(line.into())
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
    /// The engine said `error gpu`: the graphics card could not be used,
    /// so the caller can offer the processor instead.
    pub gpu_error: bool,
    /// A yes or no answer from a check (an engine update is published, a
    /// model file no longer matches its pinned checksum).
    pub flag: bool,
    /// (stem name, file) once finished.
    pub outputs: Vec<(String, PathBuf)>,
    /// Lines worth showing beside the status: the pass under way, and
    /// once finished what was left out (a silent channel not separated).
    pub notes: Vec<String>,
}

pub type Shared = Arc<Mutex<Progress>>;

fn set(p: &Shared, f: impl FnOnce(&mut Progress)) {
    if let Ok(mut g) = p.lock() {
        f(&mut g);
    }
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
    std::thread::spawn(move || {
        let r = run(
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
        );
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
        let r = (|| {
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
        })();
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
    if m.native() && m.splits() {
        return run_native_split(dirs, m, &ckpt, source, name, out_dir, gpu, overlap, cancel, p, channels);
    }
    if m.native() {
        return run_native(dirs, m, &ckpt, source, name, out_dir, gpu, cancel, p, channels);
    }
    let engine = dirs
        .engine()
        .ok_or("The separation engine is not installed. Use Download Engine first.")?;
    let groups =
        multichannel::channel_groups(source.num_channels(), channels.mask, &channels.enabled);
    if groups.is_empty() {
        return Err("No channels are switched on to separate.".into());
    }
    let work = std::env::temp_dir().join(format!("af2-separate-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let names = m.output_names();
    let total = groups.len();
    // Each pass through the model, as stereo; the results come back at
    // the source's rate.
    let result = multichannel::separate_grouped(source, &groups, names.len(), |k, input| {
        if total > 1 {
            let line = format!("Pass {} of {total}: {}", k + 1, groups[k].label);
            set(p, |g| g.notes = vec![line]);
        }
        let span = (k as f32 / total as f32, (k + 1) as f32 / total as f32);
        let pass = Pass {
            engine: &engine,
            m,
            ckpt: &ckpt,
            gpu,
            overlap,
            cancel,
            p,
            work: &work,
            names: &names,
        };
        let r = pass.run(input, span);
        if total > 1 {
            set(p, |g| g.notes.clear());
        }
        r
    });
    let _ = std::fs::remove_dir_all(&work);
    let grouped = result?;
    let (names, grouped, notes) = arrange_parts(m, names, grouped);
    write_stems(&names, &grouped, name, out_dir, channels, source_depth(source), p, notes)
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
    if m.keep.as_ref().is_some_and(Vec::is_empty) {
        return Err("No stems are picked to separate.".into());
    }
    let names = m.output_names();
    // The Overlap setting, as the separation engine takes it.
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
    let rate = m.sample_rate();
    let grouped = multichannel::separate_grouped(source, &groups, names.len(), |k, input| {
        set(p, |g| {
            g.status = "Separating".into();
            g.indeterminate = false;
            g.notes = if total > 1 { vec![format!("Pass {} of {total}: {}", k + 1, groups[k].label)] } else { Vec::new() };
        });
        let model_in = af2_dsp::resample::resample(input, rate);
        let pair: Vec<Vec<f32>> = match model_in.num_channels() {
            0 => return Err("Nothing to separate.".into()),
            1 => vec![af2_core::Chan::into_vec(model_in.channels[0].clone()), af2_core::Chan::into_vec(model_in.channels[0].clone())],
            _ => model_in.channels[..2].iter().map(|c| c.to_vec()).collect(),
        };
        drop(model_in);
        let span = (k as f32 / total as f32, (k + 1) as f32 / total as f32);
        let done = enhance_engine::run(&engine, &job, &pair, &work, cancel, &|f| {
            set(p, |g| g.fraction = (span.0 + (span.1 - span.0) * f) * 0.95)
        });
        if cancel.load(Ordering::Relaxed) {
            return Err("Separation cancelled.".into());
        }
        let outs = done?;
        let mut stems = Vec::with_capacity(names.len());
        for lr in outs.chunks(2) {
            let b = AudioBuffer { rate, channels: af2_core::chans(lr.to_vec() )};
            let mut back = af2_dsp::resample::resample(&b, input.rate);
            for c in &mut back.channels {
                c.resize(input.frames(), 0.0);
            }
            stems.push(back);
        }
        if m.keep.is_some() && m.everything_else {
            stems.push(what_is_left(input, &stems));
        }
        Ok(stems)
    })?;
    write_stems(&names, &grouped, name, out_dir, channels, source_depth(source), p, Vec::new())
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

/// What one run of the model needs.
struct Pass<'a> {
    engine: &'a Path,
    m: &'a Model,
    ckpt: &'a Path,
    gpu: bool,
    overlap: Option<u32>,
    cancel: &'a AtomicBool,
    p: &'a Shared,
    work: &'a Path,
    names: &'a [String],
}

impl Pass<'_> {
    /// One run of the model over the stereo `input`: its stems at the
    /// input's rate and length. Progress moves through `span` of the bar.
    fn run(&self, input: &AudioBuffer, span: (f32, f32)) -> Result<Vec<AudioBuffer>, String> {
        let (m, p) = (self.m, self.p);
        let model_in = af2_dsp::resample::resample(input, m.sample_rate());
        let input_file = self.work.join("input.wav");
        af2_io::write_wav(&input_file, &model_in, af2_io::WavFormat::Float32)?;
        drop(model_in);
        let raw: Vec<PathBuf> = (0..self.names.len())
            .map(|k| self.work.join(format!("out{k}.wav")))
            .collect();
        let outputs: Vec<client::Output> = if m.stems.is_empty() {
            vec![
                client::Output::stems(&raw[0], &[0]),
                client::Output::without(&raw[1], &[0]),
            ]
        } else {
            raw.iter()
                .enumerate()
                .map(|(k, f)| client::Output::stems(f, &[k]))
                .collect()
        };
        let result = with_engine(self.engine, |eng| {
            let device = if self.gpu { "gpu" } else { "cpu" };
            let ready = eng
                .loaded()
                .is_some_and(|l| l.model == m.id && l.device == device);
            if !ready {
                set(p, |g| {
                    g.status = "Loading the model".into();
                    g.indeterminate = true;
                });
                eng.load(&m.id, &m.spec, self.ckpt, self.gpu)?;
            }
            set(p, |g| {
                g.status = "Separating".into();
                g.indeterminate = false;
            });
            eng.run(
                &input_file,
                &outputs,
                self.overlap.map(|o| o.clamp(1, 8) as usize),
                |f| {
                    let f = span.0 + (span.1 - span.0) * f.clamp(0.0, 1.0);
                    set(p, |g| g.fraction = f * 0.95)
                },
                self.cancel,
            )
        });
        match result {
            Ok(client::RunEnd::Done { .. }) => {}
            Ok(client::RunEnd::Cancelled) => return Err("Separation cancelled.".into()),
            Err(client::Error::Gpu(message)) => {
                set(p, |g| g.gpu_error = true);
                return Err(format!("The graphics card could not be used ({message})."));
            }
            Err(e) => return Err(e.to_string()),
        }
        let mut stems = Vec::with_capacity(raw.len());
        for file in &raw {
            let buf = af2_io::decode_file(file)?;
            let mut back = af2_dsp::resample::resample(&buf, input.rate);
            for c in &mut back.channels {
                c.resize(input.frames(), 0.0);
            }
            stems.push(back);
        }
        Ok(stems)
    }
}

/// The engine kept for the session (started on first use).
static ENGINE: Mutex<Option<client::Engine>> = Mutex::new(None);

/// When either engine last started or finished a job.
static LAST_USED: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// How long both engines may sit unused before they are stopped. Each
/// holds its model and working memory on the graphics card (gigabytes)
/// for as long as it runs; the next job starts it again in a few seconds.
const IDLE_STOP: std::time::Duration = std::time::Duration::from_secs(120);

/// Marks the engines as just used, and on first use starts the watcher
/// that stops them once they have been idle `IDLE_STOP`.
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

/// Stops both engines if neither is running a job and the last job ended
/// at least `after` ago. True if they were stopped.
pub fn stop_idle_engines(after: std::time::Duration) -> bool {
    let mut last = LAST_USED.lock().unwrap_or_else(|e| e.into_inner());
    if !last.is_some_and(|t| t.elapsed() >= after) {
        return false;
    }
    // A job holds its engine's lock from start to end: busy, so wait.
    let Ok(mut sep) = ENGINE.try_lock() else { return false };
    let Ok(mut enh) = enhance_engine::ENGINE.try_lock() else { return false };
    *sep = None;
    enhance_engine::clear(&mut enh);
    *last = None;
    true
}

/// Touches the engines' clock when a job ends, however it ends.
struct Using;

impl Drop for Using {
    fn drop(&mut self) {
        touch();
    }
}

/// Runs `f` with the session's engine, starting it first if it is not
/// running. An engine that went away is started again once.
fn with_engine<T>(
    exe: &Path,
    mut f: impl FnMut(&mut client::Engine) -> Result<T, client::Error>,
) -> Result<T, client::Error> {
    let mut guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    touch();
    let _using = Using;
    for attempt in 0..2 {
        let alive = guard.as_mut().is_some_and(|e| e.alive());
        if !alive {
            *guard = Some(client::Engine::start(exe, HOST_VERSION)?);
        }
        match f(guard.as_mut().unwrap()) {
            Err(client::Error::Stopped(m)) => {
                *guard = None;
                if attempt == 1 {
                    return Err(client::Error::Stopped(m));
                }
            }
            other => return other,
        }
    }
    unreachable!()
}

/// Frees the loaded model's memory (after a while idle); the engine keeps
/// running for the next Separate.
pub fn unload_engine_model() {
    enhance_engine::stop();
    if let Ok(mut g) = ENGINE.lock() {
        if let Some(e) = g.as_mut() {
            if e.loaded().is_some() {
                let _ = e.unload();
            }
        }
    }
}

/// Stops the session's engine (when the app closes).
pub fn stop_engine() {
    if let Ok(mut g) = ENGINE.lock() {
        *g = None;
    }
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
    let peak = buf.channels.iter().flat_map(|c| c.iter()).fold(0.0f32, |m, s| m.max(s.abs()));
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

/// Downloads `url` to `dest` with the system `curl` (HTTPS only, from
/// github.com or huggingface.co), checks the SHA-256 when one is given,
/// and moves the file into place only when it is complete and correct.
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
        "--output",
    ])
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
                return Err(if err.contains("404") {
                    "The file is no longer at its download address (404).".into()
                } else {
                    format!("Download failed: {}", err.trim())
                });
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

/// Whether the published engine differs from the installed one, from the
/// installed record (`engine.sha256`, written at install) and the
/// published checksum file. An engine with no record counts as out of
/// date, as in Audiform.
pub fn engine_update_available(installed_record: &str, published: &str) -> bool {
    match parse_sha256(published) {
        Some(latest) => parse_sha256(installed_record).as_deref() != Some(latest.as_str()),
        None => false,
    }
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

/// The tabs of the model list, in order. Every catalog category is one.
pub const TABS: [&str; 4] = ["Vocals", "Instruments", "Denoise", "Enhance"];

/// What a model gives, for the headings in the list.
pub fn mode_label(m: &Model) -> &'static str {
    if m.custom {
        return "Your imported models";
    }
    match m.category.as_str() {
        "Denoise" => "Clean and removed noise",
        "Enhance" if m.cutoff.is_some() => "Rebuild the missing top end (super-resolution)",
        "Enhance" => "Restore damaged or compressed sound",
        _ if m.splits() && m.spec["arch"] == "mdx23c" => "Drum kit pieces (run on a drums stem)",
        _ if m.output_names().iter().any(|n| n == "Soprano") => "Choir voices: soprano, alto, tenor, bass",
        _ if m.stems.len() > 2 => "Six stems: vocals, drums, bass, guitar, piano, other",
        "Instruments" => "Single instrument and the rest",
        // Trained for a full instrumental and scored on it: a group of
        // their own, so instrumental scores aren't ranked against vocal ones.
        "Vocals" if m.target_name == "Instrumental" => "Fuller instrumentals (scored on the instrumental)",
        // Voices split from each other, not from the band.
        "Vocals" if m.target_name == "Lead vocals" || m.target_name == "Singer 1" => {
            "Vocal parts: lead and backing (karaoke), duets"
        }
        _ => "Vocals and instrumental",
    }
}

/// Models grouped by mode in first-seen order, best published score first
/// within each, unscored last (as Audiform's list).
pub fn by_mode<'a>(
    models: impl IntoIterator<Item = &'a Model>,
) -> Vec<(&'static str, Vec<&'a Model>)> {
    let mut groups: Vec<(&'static str, Vec<&'a Model>)> = Vec::new();
    for m in models {
        let label = mode_label(m);
        match groups.iter_mut().find(|(l, _)| *l == label) {
            Some((_, v)) => v.push(m),
            None => groups.push((label, vec![m])),
        }
    }
    for (_, v) in &mut groups {
        v.sort_by(|a, b| {
            b.sdr
                .unwrap_or(-1.0)
                .partial_cmp(&a.sdr.unwrap_or(-1.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    groups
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

    /// The installed record beside an engine.
    pub fn engine_record(engine: &Path) -> PathBuf {
        engine.with_file_name("engine.sha256")
    }
}

/// Removes every downloaded copy of a model.
pub fn remove_model(dirs: &Dirs, m: &Model) -> Result<(), String> {
    for p in dirs.model_copies(m) {
        std::fs::remove_file(&p).map_err(|e| format!("Could not remove {}: {e}", p.display()))?;
    }
    Ok(())
}

/// Removes the installed engine (every copy found, not a development
/// build named by `AUDIFORM_SEPARATE`) and its install records.
pub fn remove_engine(dirs: &Dirs) -> Result<(), String> {
    for r in dirs.search_roots() {
        let exe = r.join("engine").join(Dirs::engine_file());
        if exe.is_file() {
            std::fs::remove_file(&exe)
                .map_err(|e| format!("Could not remove {}: {e}", exe.display()))?;
        }
        let _ = std::fs::remove_file(Dirs::engine_record(&exe));
    }
    Ok(())
}

/// Asks whether a newer engine is published: reads the small manifest and
/// compares its version with the installed engine's. Sets `flag` on the
/// progress when one is.
pub fn check_engine_update(dirs: &Dirs, cancel: &AtomicBool, p: &Shared) -> Result<bool, String> {
    let engine = dirs
        .engine()
        .ok_or("The separation engine is not installed.")?;
    let manifest = fetch_manifest(dirs, cancel, p)?;
    let installed = engine_version(&engine)?;
    let newer = manifest.is_newer_than(&installed);
    set(p, |g| g.flag = newer);
    Ok(newer)
}

fn fetch_manifest(
    dirs: &Dirs,
    cancel: &AtomicBool,
    p: &Shared,
) -> Result<client::Manifest, String> {
    let tmp = dirs.own.join("engine2-manifest.json");
    download(&manifest_url(), &tmp, "", cancel, p, 0)?;
    let bytes = std::fs::read(&tmp).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tmp);
    client::Manifest::parse(&bytes).map_err(|e| e.to_string())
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

/// Downloads and installs engine 1.0 into `separation/engine2`: the
/// manifest names this computer's build, its size and SHA-256; the zip is
/// checked against it and unpacked by the client.
pub fn install_engine(dirs: &Dirs, cancel: &AtomicBool, p: &Shared) -> Result<(), String> {
    let manifest = fetch_manifest(dirs, cancel, p)?;
    let asset = manifest.asset().map_err(|e| e.to_string())?.clone();
    let zip = dirs.own.join(&asset.file);
    download(
        &engine_url(&asset.file),
        &zip,
        &asset.sha256,
        cancel,
        p,
        asset.bytes,
    )?;
    set(p, |g| g.status = "Checking the engine".into());
    client::install::verify(&zip, &asset.sha256).map_err(|e| e.to_string())?;
    set(p, |g| g.status = "Unpacking the engine".into());
    // A running engine holds its program open: stop it first.
    stop_engine();
    let dir = client::engine::engine_dir(&dirs.own);
    let r = client::install::unpack(&zip, &dir).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&zip);
    r?;
    let _ = std::fs::write(Dirs::engine_record(&dirs.own_engine_path()), &asset.sha256);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let entry = r#"[{"id": "sr", "name": "SR", "category": "Enhance", "sdr": null,
            "target_name": "Restored", "rest_name": "", "stems": [{"name": "Restored", "sdr": 0}],
            "cutoff": {"min_hz": 2000, "max_hz": 16000},
            "spec": {"sample_rate": 48000}}]"#;
        let m = &serde_json::from_str::<Vec<Model>>(entry).unwrap()[0];
        let j = |hz| job(&m.with_cutoff(hz), Path::new("c"), Path::new("i"), &[PathBuf::from("o")], true, None);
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
    fn job_shape_matches_the_engine_interface() {
        let dirs = Dirs {
            own: std::env::temp_dir().join("af2-none"),
            legacy: None,
        };
        let c = catalog(&dirs);
        // An imported two-way model, which the separation engine still runs.
        let mut kim = c.iter().find(|m| m.id == "mel-roformer-kim").unwrap().clone();
        (kim.runner, kim.stems, kim.custom) = (String::new(), Vec::new(), true);
        let outs = vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")];
        let j = job(
            &kim,
            Path::new("k.ckpt"),
            Path::new("in.wav"),
            &outs,
            true,
            Some(12),
        );
        assert_eq!(j["device"], "gpu");
        assert_eq!(j["spec"]["num_overlap"], 8);
        assert_eq!(j["outputs"][1]["rest"], true);
        assert_eq!(j["outputs"][0]["stems"][0], 0);
    }

    #[test]
    fn engine_lines_and_versions() {
        assert_eq!(parse_line("progress 0.5"), Line::Progress(0.5));
        assert_eq!(parse_line("done\r\n"), Line::Done);
        assert_eq!(
            parse_line("error gpu no CUDA"),
            Line::Error {
                gpu: true,
                message: "no CUDA".into()
            }
        );
        assert!(
            !engine_is_new_enough("0.2.0\n"),
            "engine 0.2 does not serve AudiForm 2"
        );
        assert!(engine_is_new_enough("1.0"));
        assert!(engine_is_new_enough("1.0.0\n"));
        assert!(!engine_is_new_enough("junk"));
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
    fn tabs_hold_the_three_modes() {
        let c = test_catalog();
        let tab = |t: &str| by_mode(c.iter().filter(|m| m.category == t));
        let vocals = tab("Vocals");
        assert_eq!(vocals.len(), 4);
        assert!(vocals[2].0.starts_with("Vocal parts"));
        assert_eq!(vocals[2].1.len(), 4);
        assert!(vocals[2].1.iter().any(|m| m.id == "duet-drypaintman"));
        assert!(vocals[3].0.starts_with("Choir voices"));
        assert_eq!(vocals[0].0, "Vocals and instrumental");
        // Best score first.
        assert_eq!(vocals[0].1[0].id, "unwa-hyperace-v2-voc");
        assert_eq!(vocals[0].1[1].id, "mel-roformer-deux");
        // Instrumental-first models in a group of their own.
        assert!(vocals[1].0.starts_with("Fuller instrumentals"));
        assert_eq!(vocals[1].1.len(), 8);
        assert_eq!(vocals[1].1[0].id, "unwa-large-v2-inst");
        assert!(vocals[1].1.iter().all(|m| m.target_name == "Instrumental"));
        let inst = tab("Instruments");
        let labels: Vec<_> = inst.iter().map(|g| g.0).collect();
        assert!(labels[0].starts_with("Six stems"));
        assert!(labels[1].starts_with("Single instrument"));
        let singles: Vec<_> = inst[1].1.iter().map(|m| m.target_name.as_str()).collect();
        for want in ["Strings", "Wind", "Brass", "Synthesizer", "Percussion", "Orchestra"] {
            assert!(singles.contains(&want), "{want}");
        }
        // What the six-stem model gives as well or better isn't listed twice.
        for gone in ["Bass", "Drums", "Piano and keys", "Vocals"] {
            assert!(!singles.contains(&gone), "{gone}");
        }
        let six = &inst[0].1[0];
        let mut names = six.output_names();
        names.sort();
        assert_eq!(
            names,
            ["Bass", "Drums", "Guitar", "Other", "Piano", "Vocals"]
        );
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
            assert!(!mode_label(m).starts_with("Drum kit"), "{id}");
        }
        // Two mask estimators in the file: only the first is used, as the
        // separation engine did, and the rest is the mix less it.
        for id in ["mel-karaoke-becruily", "aspiration-sucial"] {
            assert_eq!(get(id).spec["keep"], json!([0]), "{id}");
        }
        // Deux gives its instrumental itself.
        let deux = get("mel-roformer-deux");
        assert!(deux.native() && deux.stems.len() == 2 && deux.spec.get("rest").is_none());
        // Nothing listed needs the separation engine: only imported models do.
        assert!(c.iter().all(|m| m.native() || m.plugin().is_some()));
        assert_eq!(get("gabox-inst-flowers-v10").spec["stft_normalized"], true);
        assert_eq!(mode_label(get("mel-denoise")), "Clean and removed noise");
        assert_eq!(sdr_text(get("mel-denoise")), "SDR 28.00 dB");
        assert_eq!(get("unwa-fno-inst").spec["zero_dc"], true);
        assert_eq!(mode_label(get("anvuew-karaoke")), "Vocal parts: lead and backing (karaoke), duets");
        assert_eq!(mode_label(get("duet-drypaintman")), mode_label(get("anvuew-karaoke")));
        assert_eq!(mode_label(get("unwa-large-v2-inst")), "Fuller instrumentals (scored on the instrumental)");
        let choir = get("scnet-choir-satb");
        assert!(choir.splits() && choir.spec["arch"] == "scnet-masked");
        assert_eq!(choir.output_names(), ["Soprano", "Alto", "Tenor", "Bass"]);
        assert!(mode_label(choir).starts_with("Choir voices"));
        assert!(!choir.has_drums_stem());
    }

    #[test]
    fn the_drum_kit_splitter_runs_after_a_drums_stem() {
        let c = test_catalog();
        let d = c.iter().find(|m| m.id == DRUM_SPLITTER).expect("drum splitter listed");
        assert!(d.native() && d.splits() && d.spec["arch"] == "mdx23c");
        assert_eq!(d.output_names(), ["Kick", "Snare", "Toms", "Hi-hat", "Cymbals"]);
        assert!(mode_label(d).starts_with("Drum kit pieces"));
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
    fn checksum_files_and_engine_updates() {
        let h = "668559afdb7760fa72298cc5052e73923c7df753f900112cfc76b5524348364f";
        assert_eq!(
            parse_sha256(&format!("{}  x.zip\n", h.to_uppercase())),
            Some(h.into())
        );
        assert_eq!(parse_sha256("nope"), None);
        assert_eq!(parse_sha256(""), None);
        assert!(!engine_update_available(h, h));
        assert!(engine_update_available(h, &"0".repeat(64)));
        // No record: out of date. Unreadable published file: no claim.
        assert!(engine_update_available("", h));
        assert!(!engine_update_available(h, "<html>"));
    }

    #[test]
    fn six_stem_job_writes_one_file_per_stem_in_model_order() {
        let c = test_catalog();
        let m = c.iter().find(|m| m.id == "bs-roformer-sw").unwrap();
        let outs: Vec<PathBuf> = (0..6).map(|k| PathBuf::from(format!("o{k}.wav"))).collect();
        let j = job(
            m,
            Path::new("m.ckpt"),
            Path::new("in.wav"),
            &outs,
            false,
            None,
        );
        let files = j["outputs"].as_array().unwrap();
        assert_eq!(files.len(), 6);
        assert_eq!(files[3]["stems"], json!([3]));
        assert!(files[3].get("rest").is_none());
        assert_eq!(j["device"], "cpu");
        assert_eq!(
            m.output_names(),
            ["Bass", "Drums", "Other", "Vocals", "Guitar", "Piano"]
        );
        assert_eq!(
            parse_line("error bad file"),
            Line::Error {
                gpu: false,
                message: "bad file".into()
            }
        );
        assert_eq!(parse_line("progress x"), Line::Other("progress x".into()));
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
