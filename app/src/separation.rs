// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The AI Stems panel (Audio Separation): the engine and the models to
//! pick from, in Vocals, Instruments and Denoise tabs, each model with its
//! published quality score (SDR), size and whether it is downloaded;
//! Download, Remove and Update for the engine and every model; and
//! Separate, for the file in front, the selected clip or the file picked
//! in the Files panel. Separation runs on this computer.
//!
//! Behaviour ported from Audiform's Audio Separation panel
//! (`SeparationPanel.svelte`, `separation-tools.svelte.ts` and the Audio
//! Separation settings page; the project lead's own files, see
//! docs/clean-room.md), rewritten for egui.
//!
//! Files with more than two channels, and files with channels switched
//! off in the Waveform editor: only the channels switched on are
//! separated, speaker pairs (L+R, Ls+Rs...) through the stereo model as
//! stereo and single speakers (C, LFE...) alone, and each stem file keeps
//! the source's channels and layout with the channels not separated
//! silent (see [`af2_separation::multichannel`]).
//!
//! Results always go into the Files panel, written to a `Separated`
//! folder beside the saved session (for clips) or beside the source file.
//! For clips, the panel then offers new tracks under each clip's track,
//! copying that track's effects and settings, with copies of the clips
//! playing the results. One undo removes them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use af2_core::{AudioBuffer, ClipId, MediaId, Session};
use af2_separation::{self as sep, Model, Shared};
use egui::{Align2, RichText, Stroke};
use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::state::{data_dir, Job, Mode, State};
use crate::theme::c;

/// The wording shown wherever something is downloaded.
pub const CONSENT: &str = crate::i18n::mark("It only pulls the necessary model for demixing; audio separation is handled locally on user hardware and speeds / results depend on that hardware.");

/// What Separate works on.
#[derive(Clone)]
pub struct Source {
    /// "song.wav", or "\"Clip 3\"".
    pub label: String,
    /// The base of the result file names.
    pub name: String,
    pub buf: Arc<AudioBuffer>,
    pub out_dir: PathBuf,
    /// The clips it came from (their whole file is separated), and the
    /// media they play.
    pub clips: Vec<ClipId>,
    pub media: Option<MediaId>,
    /// The channels switched on in the Waveform editor and the file's
    /// speaker layout: only those channels are separated, speaker pairs
    /// as stereo and single speakers alone, and each stem keeps the
    /// file's channels (see [`sep::multichannel`]).
    pub channels: sep::Channels,
}

#[derive(Clone)]
pub struct Request {
    pub model: Model,
    pub source: Source,
    pub gpu: bool,
}

/// One background job.
#[derive(Clone)]
enum Step {
    InstallEngine,
    CheckEngine,
    DownloadModel(Model),
    CheckModel(Model),
    Separate(Request),
    /// Copies a model the user picked into the models folder and lists it.
    Import(Model, PathBuf),
}

/// A question waiting for the user.
enum Ask {
    /// Download what is missing, then separate.
    DownloadFirst {
        req: Request,
        engine: bool,
        model: bool,
        /// The drum kit splitter, when it runs afterwards and is missing.
        drums: Option<Model>,
    },
    /// A Download button in the list.
    Download(Step),
    /// The graphics card failed: try the processor.
    UseCpu(Request),
    AddTracks {
        clips: Vec<ClipId>,
        media: MediaId,
        outputs: Vec<(String, PathBuf)>,
    },
    RemoveModel(Model),
    RemoveEngine,
}

#[derive(Clone, Copy, PartialEq)]
enum EngineUpdate {
    Unknown,
    Current,
    Available,
}

/// Saved between runs, in `<data>/Audiform2/separation.json`.
#[derive(Serialize, Deserialize)]
struct Prefs {
    tab: String,
    model: Option<String>,
    gpu: bool,
    overlap: u32,
    /// Super-resolution models' input cutoff, Hz; None measures each file.
    #[serde(default)]
    cutoff: Option<f32>,
    /// Diffusion models' steps; None is the model's usual.
    #[serde(default)]
    steps: Option<u32>,
    /// Parts splitters' part count; None is Auto.
    #[serde(default)]
    parts: Option<usize>,
    /// Split a model's Drums stem into the kit pieces afterwards.
    #[serde(default)]
    split_drums: bool,
    /// Stems the user doesn't want, by model id.
    #[serde(default)]
    stems_off: HashMap<String, Vec<String>>,
    /// With some stems off: also the rest of the recording as one file.
    #[serde(default)]
    everything_else: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            tab: sep::TABS[0].into(),
            model: None,
            gpu: true,
            overlap: 2,
            cutoff: None,
            steps: None,
            parts: None,
            split_drums: false,
            stems_off: HashMap::new(),
            everything_else: false,
        }
    }
}

pub struct SeparationUi {
    tab: String,
    model: Option<String>,
    gpu: bool,
    overlap: u32,
    /// Super-resolution models' input cutoff, Hz; None measures each file.
    cutoff: Option<f32>,
    /// Diffusion models' steps; None is the model's usual.
    steps: Option<u32>,
    /// Parts splitters' part count; None is Auto.
    parts: Option<usize>,
    /// Split a model's Drums stem into the kit pieces afterwards.
    split_drums: bool,
    /// Stems the user doesn't want, by model id.
    stems_off: HashMap<String, Vec<String>>,
    /// With some stems off: also the rest of the recording as one file.
    everything_else: bool,
    /// The current file's measured cutoff, by its id and version.
    measured: Option<((crate::state::DocId, u64), Option<f32>)>,
    /// The running download, check or separation (the window keeps
    /// repainting while it is set).
    pub job: Option<Shared>,
    job_title: String,
    step: Option<Step>,
    /// What runs after the current job succeeds.
    queue: Vec<Step>,
    cancel: Arc<AtomicBool>,
    engine_version: Option<String>,
    engine_update: EngineUpdate,
    /// Models whose file no longer matches the pinned checksum.
    stale: HashSet<String>,
    ask: Option<Ask>,
    catalog: Option<Vec<Model>>,
    /// Model id to its downloaded copies, refreshed after every job.
    installed: Option<HashMap<String, Vec<PathBuf>>>,
    /// The Import Model form, while open.
    importing: Option<ImportForm>,
}

/// A model the user is importing: its files, what its settings say, and
/// the names they give it.
struct ImportForm {
    ckpt: PathBuf,
    yaml: PathBuf,
    draft: sep::import::Draft,
    name: String,
    category: String,
    outputs: Vec<String>,
    /// Its results are vocal parts in pitch order (see `sep::parts`).
    parts_splitter: bool,
}

fn prefs_path() -> PathBuf {
    data_dir().join("separation.json")
}

impl SeparationUi {
    pub fn load() -> SeparationUi {
        let p: Prefs = std::fs::read_to_string(prefs_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        SeparationUi {
            tab: if sep::TABS.contains(&p.tab.as_str()) {
                p.tab
            } else {
                sep::TABS[0].into()
            },
            model: p.model,
            gpu: p.gpu,
            overlap: p.overlap.clamp(1, 8),
            cutoff: p.cutoff,
            steps: p.steps,
            parts: p.parts,
            split_drums: p.split_drums,
            stems_off: p.stems_off,
            everything_else: p.everything_else,
            measured: None,
            job: None,
            job_title: String::new(),
            step: None,
            queue: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            engine_version: None,
            engine_update: EngineUpdate::Unknown,
            stale: HashSet::new(),
            ask: None,
            catalog: None,
            installed: None,
            importing: None,
        }
    }

    fn save(&self) {
        let p = Prefs {
            tab: self.tab.clone(),
            model: self.model.clone(),
            gpu: self.gpu,
            overlap: self.overlap,
            cutoff: self.cutoff,
            steps: self.steps,
            parts: self.parts,
            split_drums: self.split_drums,
            stems_off: self.stems_off.clone(),
            everything_else: self.everything_else,
        };
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(t) = serde_json::to_string_pretty(&p) {
            let _ = std::fs::write(prefs_path(), t);
        }
    }

    /// `m` making only the stems the user ticked for it.
    fn picked(&self, m: &Model) -> Model {
        let off = self.stems_off.get(&m.id).map(Vec::as_slice).unwrap_or_default();
        m.with_stems(off, self.everything_else)
    }

    /// The six-stem model with only its piano ticked (for the pictures).
    #[cfg(test)]
    pub(crate) fn picking_for_picture(&mut self) {
        self.tab = "Instruments".into();
        self.model = Some("bs-roformer-sw".into());
        let off = ["Bass", "Drums", "Other", "Vocals", "Guitar"].map(String::from).to_vec();
        self.stems_off.insert("bs-roformer-sw".into(), off);
    }

    fn refresh(&mut self) {
        self.installed = None;
        self.engine_version = None;
    }
}

// ------------------------------------------------------------ the source

fn base_name(name: &str) -> String {
    name.rsplit_once('.').map_or(name, |(a, _)| a).to_string()
}

/// What Separate would work on: the file in the Waveform editor; in the
/// Multitrack editor the selected clip; else the file picked in Files.
pub fn source(st: &State) -> Option<Source> {
    source_for(st, true)
}

/// What Separate would work on, without its audio (the label and names
/// only; `buf` is the file as it is): cheap enough to ask every frame, as
/// the panel does. The audio itself (a slice, or a spectral selection's
/// sounds, a full spectral pass) is made once, when Separate is pressed.
pub fn describe(st: &State) -> Option<Source> {
    source_for(st, false)
}

fn source_for(st: &State, audio: bool) -> Option<Source> {
    if st.mode == Mode::Multitrack {
        if let Some((ti, ci)) = st.selected_clip.and_then(|id| st.session.find_clip(id)) {
            let clip = &st.session.tracks[ti].clips[ci];
            let media = st.session.media(clip.media)?;
            let buf = st.media_buffer(clip.media)?;
            let out_dir = st
                .session_path
                .as_ref()
                .and_then(|p| p.parent())
                .or_else(|| media.path.as_ref().and_then(|p| p.parent()))
                .map(|d| d.join("Separated"))
                .unwrap_or_else(|| data_dir().join("Separated"));
            return Some(Source {
                label: format!("\"{}\" (its whole file)", clip.name),
                name: base_name(&media.name),
                buf,
                out_dir,
                clips: vec![clip.id],
                media: Some(clip.media),
                channels: sep::Channels::default(),
            });
        }
    }
    let d = st.doc()?;
    let fft = crate::spectral_select::edit_fft(st);
    // A spectral selection: only its sounds are separated, over its
    // stretch of time.
    let spectral = d.spectral_area().map(|regions| {
        let r = d.fx_target(fft);
        if !audio {
            return (r, d.buf.clone());
        }
        let only = crate::spectral_select::isolate(&d.buf, regions, fft, &d.chans.on());
        (r, Arc::new(only.slice(r)))
    });
    // A highlighted part of the file: only that part is separated, and the
    // stems are just as long as it.
    let rate = d.buf.rate.max(1) as f64;
    let part = d.sel.and_then(|(a, b)| {
        let (a, b) = (a.min(b).max(0.0), a.max(b));
        let r = af2_core::buffer::Range {
            start: (a * rate).round() as usize,
            end: ((b * rate).round() as usize).min(d.buf.frames()),
        };
        (r.end > r.start + 1).then_some((r, a, b))
    });
    let (label, name, buf) = match part {
        Some((r, a, b)) => (
            format!(
                "{} ({} to {})",
                d.name,
                af2_core::time::format_time(a),
                af2_core::time::format_time(b)
            ),
            format!("{} (selection)", base_name(&d.name)),
            if audio && spectral.is_none() {
                Arc::new(d.buf.slice(r))
            } else {
                d.buf.clone()
            },
        ),
        None => (d.name.clone(), base_name(&d.name), d.buf.clone()),
    };
    let (mut label, mut name, buf) = match spectral {
        Some((r, only)) => (
            format!(
                "{} (spectral selection, {} to {})",
                d.name,
                af2_core::time::format_time(r.start as f64 / rate),
                af2_core::time::format_time(r.end as f64 / rate)
            ),
            format!("{} (spectral selection)", base_name(&d.name)),
            only,
        ),
        None => (label, name, buf),
    };
    // Channels switched off are not separated (silent in the stems); the
    // names say which were.
    let n = d.buf.num_channels();
    let mask = d.speaker_mask();
    let enabled: Vec<bool> = (0..n).map(|k| d.chans.is_on(k)).collect();
    if enabled.iter().any(|on| !on) {
        let on: Vec<&str> = (0..n)
            .filter(|&k| enabled[k])
            .map(|k| crate::waveform::channel_name_in(n, mask, k))
            .collect();
        let on = on.join(", ");
        label = format!("{label}, channels {on}");
        name = format!("{name} ({on})");
    }
    Some(Source {
        label,
        name,
        buf,
        out_dir: d
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.join("Separated"))
            .unwrap_or_else(|| data_dir().join("Separated")),
        clips: Vec::new(),
        media: None,
        channels: sep::Channels { mask, enabled },
    })
}

// ------------------------------------------------------- separated tracks

/// Adds, under each track holding one of `clips`, one new track per result
/// in `outputs`: a copy of that track (effects, levels, routing, sends)
/// whose clips are copies of the selected ones playing the result file.
/// New media items are made for the results (they are at the source's
/// rate and exact length). Returns the media made, with their files.
pub fn add_separated_tracks(
    s: &mut Session,
    clips: &[ClipId],
    source_media: MediaId,
    outputs: &[(String, PathBuf)],
) -> Vec<(MediaId, PathBuf)> {
    let Some(src) = s.media(source_media).cloned() else {
        return Vec::new();
    };
    let media: Vec<(MediaId, PathBuf)> = outputs
        .iter()
        .map(|(_, path)| {
            let id = s.alloc_id();
            s.media.push(af2_core::session::MediaItem {
                id,
                name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                path: Some(path.clone()),
                duration: src.duration,
                rate: src.rate,
                channels: src.channels.max(1),
                ext_id: None,
            });
            (id, path.clone())
        })
        .collect();
    // Track indexes holding the clips, bottom first so the ones above
    // keep their places.
    let mut tracks: Vec<usize> = clips
        .iter()
        .filter_map(|&id| s.find_clip(id).map(|(ti, _)| ti))
        .collect();
    tracks.sort_unstable();
    tracks.dedup();
    for &ti in tracks.iter().rev() {
        let original = s.tracks[ti].clone();
        let picked: Vec<_> = original
            .clips
            .iter()
            .filter(|c| clips.contains(&c.id) && c.media == source_media)
            .cloned()
            .collect();
        if picked.is_empty() {
            continue;
        }
        for (k, ((stem, _), (mid, _))) in outputs.iter().zip(&media).enumerate() {
            let mut t = original.clone();
            t.id = s.alloc_id();
            t.name = format!("{} {}", original.name, stem);
            t.solo = false;
            t.armed = false;
            t.ext_id = None;
            t.midi.clear();
            for send in &mut t.sends {
                send.ext_id = None;
            }
            for slot in &mut t.chain {
                slot.ext_id = None;
            }
            t.clips = picked
                .iter()
                .map(|c| {
                    let mut c = c.clone();
                    c.id = s.alloc_id();
                    c.media = *mid;
                    c.ext_id = None;
                    c.renew_chain_ids();
                    c
                })
                .collect();
            s.tracks.insert(ti + 1 + k, t);
        }
    }
    media
}

// ------------------------------------------------------------- jobs

fn background(shared: &Shared, f: impl FnOnce() -> Result<(), String> + Send + 'static) {
    let p = shared.clone();
    std::thread::spawn(move || {
        let r = f();
        if let Ok(mut g) = p.lock() {
            g.done = true;
            if let Err(e) = r {
                g.error = Some(e);
            }
        }
    });
}

fn start(st: &mut State, step: Step) {
    let dirs = st.sep_dirs.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let shared: Shared = Arc::new(Mutex::new(sep::Progress {
        indeterminate: true,
        status: tr("Starting").into(),
        ..Default::default()
    }));
    let ui = &mut st.separation;
    ui.cancel = cancel.clone();
    let shared = match &step {
        Step::InstallEngine => {
            ui.job_title = tr("Downloading the separation engine").into();
            let p = shared.clone();
            background(&shared, move || sep::install_engine(&dirs, &cancel, &p));
            shared
        }
        Step::CheckEngine => {
            ui.job_title = tr("Checking for an engine update").into();
            let p = shared.clone();
            background(&shared, move || {
                sep::check_engine_update(&dirs, &cancel, &p).map(|_| ())
            });
            shared
        }
        Step::DownloadModel(m) => {
            ui.job_title = tr!("Downloading {0}", m.name);
            let (p, m) = (shared.clone(), m.clone());
            background(&shared, move || {
                let dest = dirs.own_model_path(&m);
                sep::download(&m.url, &dest, &m.sha256, &cancel, &p, m.bytes)
            });
            shared
        }
        Step::CheckModel(m) => {
            ui.job_title = tr!("Checking {0}", m.name);
            let (p, m) = (shared.clone(), m.clone());
            background(&shared, move || sep::check_model(&dirs, &m, &p).map(|_| ()));
            shared
        }
        Step::Import(m, ckpt) => {
            ui.job_title = tr!("Importing {0}", m.name);
            let (m, ckpt) = (m.clone(), ckpt.clone());
            background(&shared, move || sep::import::import(&dirs, &ckpt, m).map(|_| ()));
            shared
        }
        Step::Separate(req) if req.model.plugin().is_some() => {
            ui.job_title = tr!("Separating {0} with {1}", req.source.label, req.model.name);
            sep::spawn_in_process(
                req.model.clone(),
                req.source.buf.clone(),
                req.source.name.clone(),
                req.source.out_dir.clone(),
                cancel,
                req.source.channels.clone(),
                crate::voice_denoise::pass(),
            )
        }
        Step::Separate(req) => {
            ui.job_title = if req.gpu {
                tr!("Separating {0} with {1}", req.source.label, req.model.name)
            } else {
                tr!(
                    "Separating {0} with {1} (processor)",
                    req.source.label,
                    req.model.name
                )
            };
            // Super-resolution: where the sound stops, the user's or measured.
            let model = if req.model.cutoff.is_some() {
                let hz = ui.cutoff.or_else(|| Some(measured_cutoff(&req.source.buf)));
                req.model.with_cutoff(hz)
            } else {
                req.model.clone()
            };
            let model = model.with_steps(ui.steps).with_parts(ui.parts);
            sep::spawn_channels(
                dirs,
                model,
                req.source.buf.clone(),
                req.source.name.clone(),
                req.source.out_dir.clone(),
                req.gpu,
                Some(ui.overlap),
                cancel,
                req.source.channels.clone(),
            )
        }
    };
    ui.job = Some(shared);
    ui.step = Some(step);
}

/// Runs the next queued step, if nothing is running.
fn next(st: &mut State) {
    if st.separation.job.is_none() && !st.separation.queue.is_empty() {
        let step = st.separation.queue.remove(0);
        start(st, step);
    }
}

/// Picks up a finished job. Called every frame (from `State::tick`), so a
/// job finishes even while the panel is behind another tab.
pub fn poll(st: &mut State) {
    let Some(job) = st.separation.job.clone() else {
        return;
    };
    let (error, gpu_error, flag, outputs, notes) = {
        let Ok(g) = job.lock() else { return };
        if !g.done {
            return;
        }
        (
            g.error.clone(),
            g.gpu_error,
            g.flag,
            g.outputs.clone(),
            g.notes.clone(),
        )
    };
    st.separation.job = None;
    let step = st.separation.step.take();
    st.separation.refresh();
    match (step, error) {
        (Some(Step::Separate(req)), Some(_)) if gpu_error && req.gpu => {
            st.separation.queue.clear();
            st.separation.ask = Some(Ask::UseCpu(req));
        }
        (_, Some(e)) => {
            st.separation.queue.clear();
            if e.contains("cancelled") {
                st.toast(e);
            } else {
                st.error(e);
            }
        }
        (Some(Step::InstallEngine), None) => {
            st.separation.engine_update = EngineUpdate::Current;
            st.toast(tr("The separation engine is installed."));
        }
        (Some(Step::CheckEngine), None) => {
            if flag {
                st.separation.engine_update = EngineUpdate::Available;
                st.toast(tr("A newer separation engine is published."));
            } else {
                st.separation.engine_update = EngineUpdate::Current;
                st.toast(tr("The separation engine is up to date."));
            }
        }
        (Some(Step::DownloadModel(m)), None) => {
            st.separation.stale.remove(&m.id);
            st.toast(tr!("{0} is downloaded.", m.name));
        }
        (Some(Step::CheckModel(m)), None) => {
            if flag {
                st.separation.stale.insert(m.id.clone());
                st.toast(tr!(
                    "{0} does not match its published file. Update downloads it again.",
                    m.name
                ));
            } else {
                st.separation.stale.remove(&m.id);
                st.toast(tr!("{0} matches its published file.", m.name));
            }
        }
        (Some(Step::Separate(req)), None) => finished(st, req, outputs, &notes),
        (Some(Step::Import(m, _)), None) => {
            st.separation.catalog = None;
            st.separation.tab = m.category.clone();
            st.separation.model = Some(m.id.clone());
            st.separation.save();
            st.toast(tr!("{0} is imported.", m.name));
        }
        (None, None) => {}
    }
    next(st);
}

fn finished(st: &mut State, req: Request, outputs: Vec<(String, PathBuf)>, notes: &[String]) {
    if outputs.is_empty() {
        return;
    }
    for (_, p) in &outputs {
        st.load_file(p.clone(), None);
    }
    let names: Vec<&str> = outputs.iter().map(|(n, _)| n.as_str()).collect();
    let mut msg = tr!(
        "Separated {0} into {1}; the results are in the Files panel.",
        req.source.label,
        names.join(", ")
    );
    for n in notes {
        msg.push(' ');
        msg.push_str(n);
    }
    crate::linux_desktop::job_done(&msg);
    st.toast(msg);
    if let (false, Some(media)) = (req.source.clips.is_empty(), req.source.media) {
        st.separation.ask = Some(Ask::AddTracks {
            clips: req.source.clips,
            media,
            outputs,
        });
    }
}

fn add_tracks(st: &mut State, clips: &[ClipId], media: MediaId, outputs: &[(String, PathBuf)]) {
    let before = st.session.clone();
    let made = add_separated_tracks(&mut st.session, clips, media, outputs);
    if made.is_empty() {
        return;
    }
    for (m, path) in made {
        let doc = st
            .docs
            .iter()
            .find(|d| d.path.as_deref() == Some(path.as_path()))
            .map(|d| d.id);
        match doc {
            Some(d) => st.link_media(m, d),
            None => {
                let pending = st
                    .jobs
                    .iter()
                    .any(|j| matches!(j, Job::Load { path: p, .. } if *p == path));
                if !pending {
                    st.load_file(path, None);
                }
            }
        }
    }
    st.commit_session("Add Separated Tracks", before);
    st.mode = Mode::Multitrack;
}

/// Separate pressed: asks to download what is missing first.
fn separate(st: &mut State, model: Model) {
    let Some(source) = source(st) else { return };
    // A model trained in versions for different cutoffs: the one for this
    // recording (the user's cutoff, or where its sound is measured to stop).
    let model = if model.variants.is_empty() {
        model
    } else {
        let hz = st.separation.cutoff.or_else(|| Some(measured_cutoff(&source.buf)));
        let catalog = st.separation.catalog.clone().unwrap_or_default();
        sep::pick_variant(&catalog, &model, hz)
    };
    let model = st.separation.picked(&model);
    // The drum kit splitter afterwards, when asked for and the model
    // gives a Drums stem.
    let drums = (st.separation.split_drums && model.has_drums_stem())
        .then(|| {
            st.separation
                .catalog
                .as_ref()
                .and_then(|c| c.iter().find(|m| m.id == sep::DRUM_SPLITTER).cloned())
        })
        .flatten();
    let missing_drums = drums.clone().filter(|d| st.sep_dirs.model(d).is_none());
    let model = model.with_drum_split(drums);
    let req = Request {
        model: model.clone(),
        source,
        gpu: st.separation.gpu,
    };
    if model.plugin().is_some() {
        // Runs on the Voice Denoise plug-in: installing it is the download.
        if crate::voice_denoise::installed().is_some() {
            start(st, Step::Separate(req));
        } else {
            crate::voice_denoise::ask();
        }
        return;
    }
    let engine = !model.native() && st.sep_dirs.engine().is_none();
    let missing_model = st.sep_dirs.model(&model).is_none();
    if engine && sep::engine_asset().is_none() {
        st.error(tr(
            "Imported models can't run on this computer yet.",
        ));
        return;
    }
    if engine || missing_model || missing_drums.is_some() {
        st.separation.ask = Some(Ask::DownloadFirst {
            req,
            engine,
            model: missing_model,
            drums: missing_drums,
        });
    } else {
        start(st, Step::Separate(req));
    }
}

// ------------------------------------------------------------- drawing

/// Something a button asks for, run once drawing is done.
type Action = Box<dyn FnOnce(&mut State)>;

pub fn show(ui: &mut egui::Ui, st: &mut State) {
    poll(st);
    let th = st.theme.clone();
    if st.separation.catalog.is_none() {
        st.separation.catalog = Some(sep::catalog(&st.sep_dirs));
    }
    let catalog = st.separation.catalog.clone().unwrap_or_default();
    if st.separation.installed.is_none() {
        st.separation.installed = Some(
            catalog
                .iter()
                .map(|m| (m.id.clone(), st.sep_dirs.model_copies(m)))
                .collect(),
        );
    }
    let installed = st.separation.installed.clone().unwrap_or_default();
    let busy = st.separation.job.is_some();
    let dirs = st.sep_dirs.clone();
    let engine = dirs.engine();
    if let (Some(p), None) = (&engine, &st.separation.engine_version) {
        st.separation.engine_version = Some(sep::engine_version(p).unwrap_or_else(|e| e));
    }
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    let tab = st.separation.tab.clone();
    let model = catalog
        .iter()
        .filter(|m| m.category == tab && !m.hidden)
        .find(|m| st.separation.model.as_deref() == Some(m.id.as_str()))
        .or_else(|| {
            sep::by_mode(catalog.iter().filter(|m| m.category == tab && !m.hidden))
                .first()
                .and_then(|g| g.1.first().copied())
        })
        .cloned();
    let mut action: Option<Action> = None;

    // ---- Footer: the job, or Separate.
    egui::TopBottomPanel::bottom("separation_footer")
        .frame(
            egui::Frame::none()
                .fill(c(th.panel_raised))
                .stroke(Stroke::new(1.0_f32, c(th.border)))
                .inner_margin(8.0),
        )
        .show_inside(ui, |ui| {
            if let Some(job) = st.separation.job.clone() {
                let (f, ind, status, notes) = job
                    .lock()
                    .map(|g| (g.fraction, g.indeterminate, g.status.clone(), g.notes.clone()))
                    .unwrap_or_default();
                ui.label(RichText::new(&st.separation.job_title).color(c(th.text)));
                ui.horizontal(|ui| {
                    if ui.button(tr("Cancel")).clicked() {
                        st.separation.cancel.store(true, Ordering::Relaxed);
                        st.separation.queue.clear();
                    }
                    let bar = egui::ProgressBar::new(if ind { 0.0 } else { f })
                        .fill(c(th.accent))
                        .animate(true);
                    ui.add(if ind { bar } else { bar.show_percentage() });
                });
                ui.label(dim(&status));
                for n in &notes {
                    ui.label(dim(n));
                }
            } else {
                let src = describe(st);
                let native = model.as_ref().is_some_and(|m| m.native() && !m.splits());
                let in_plugin = model.as_ref().is_some_and(|m| m.plugin().is_some());
                let none_picked = model
                    .as_ref()
                    .is_some_and(|m| st.separation.picked(m).keep.is_some_and(|k| k.is_empty()));
                ui.label(match &src {
                    Some(s) if native => tr!("Enhances {0}.", s.label),
                    Some(s) => tr!("Separates {0}.", s.label),
                    None => tr("Open a file in the Waveform editor, or select a clip or a file, to separate it.")
                        .into(),
                });
                ui.horizontal_wrapped(|ui| {
                    let b = egui::Button::new(
                        RichText::new(if native { tr("Enhance") } else { tr("Separate") })
                            .strong()
                            .color(th.on_accent()),
                    )
                    .fill(c(th.accent));
                    if ui
                        .add_enabled(src.is_some() && model.is_some() && !none_picked, b)
                        .clicked()
                    {
                        if let Some(m) = model.clone() {
                            action = Some(Box::new(move |st| separate(st, m)));
                        }
                    }
                    ui.label(dim(if in_plugin {
                        tr("Inside AudiForm 2, on the processor. A song takes a few seconds.")
                    } else if native && st.separation.gpu {
                        tr("Inside AudiForm 2, on the graphics card when it can be used (else the processor). A song takes from under a minute to a few minutes, by your computer.")
                    } else if native {
                        tr("Inside AudiForm 2, on the processor. Speed depends on your computer; a song can take a few minutes.")
                    } else if st.separation.gpu {
                        tr("On the graphics card when it can be used. Runs on this computer; speed and results depend on your hardware.")
                    } else {
                        tr("On the processor. Runs on this computer; speed and results depend on your hardware.")
                    }));
                });
            }
        });

    // ---- The list.
    egui::CentralPanel::default()
        .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(6.0, 4.0)))
        .show_inside(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                // The separation engine runs only imported models now: AudiForm 2
                // runs the listed ones itself.
                let imported = catalog.iter().any(|m| m.custom);
                if engine.is_some() || imported {
                    ui.label(RichText::new(tr("Separation engine")).strong().color(c(th.text_dim)));
                    card(ui, &th, false, |ui| {
                        ui.label(RichText::new(tr("Engine (runs imported models)")).strong());
                        ui.horizontal_wrapped(|ui| match &engine {
                            Some(p) => {
                                let v = st.separation.engine_version.clone().unwrap_or_default();
                                let ok = sep::engine_is_new_enough(&v);
                                if let Ok(meta) = std::fs::metadata(p) {
                                    ui.label(dim(&sep::size_text(meta.len())));
                                }
                                ui.label(RichText::new(tr!("Downloaded, version {0}", v)).color(c(
                                    if ok { th.accent } else { th.accent_alt },
                                )));
                                if dirs.is_shared(p) {
                                    ui.label(dim(tr("shared with Audiform")));
                                }
                                let up = st.separation.engine_update;
                                if !ok || up == EngineUpdate::Available {
                                    ui.label(RichText::new(if ok {
                                        tr("Update available")
                                    } else {
                                        tr("Too old for this version")
                                    })
                                    .color(c(th.accent_alt)));
                                    if ui.add_enabled(!busy, egui::Button::new(tr("Update"))).clicked() {
                                        action = Some(Box::new(|st| {
                                            st.separation.ask =
                                                Some(Ask::Download(Step::InstallEngine))
                                        }));
                                    }
                                } else {
                                    let label = if up == EngineUpdate::Current {
                                        tr("Up to date. Check again")
                                    } else {
                                        tr("Check for Update")
                                    };
                                    if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                                        action = Some(Box::new(|st| start(st, Step::CheckEngine)));
                                    }
                                }
                                if std::env::var_os("AUDIFORM_SEPARATE").is_none()
                                    && ui.add_enabled(!busy, egui::Button::new(tr("Remove"))).clicked()
                                {
                                    action = Some(Box::new(|st| {
                                        st.separation.ask = Some(Ask::RemoveEngine)
                                    }));
                                }
                            }
                            None => {
                                ui.label(dim(tr("About 10 MB")));
                                let can = !busy && sep::engine_asset().is_some();
                                if ui.add_enabled(can, egui::Button::new(tr("Download"))).clicked() {
                                    action = Some(Box::new(|st| {
                                        st.separation.ask = Some(Ask::Download(Step::InstallEngine))
                                    }));
                                }
                            }
                        });
                    });
                    ui.add_space(6.0);
                }

                // Tabs.
                ui.horizontal(|ui| {
                    for t in sep::TABS {
                        let on = tab == t;
                        // Chosen: the text the theme's selection uses (a
                        // marker theme's paper yellow on its accent).
                        let col = if !on {
                            c(th.text_dim)
                        } else {
                            ui.visuals().selection.stroke.color
                        };
                        let r = ui.add(egui::SelectableLabel::new(on, RichText::new(t).color(col)));
                        if r.clicked() && !on {
                            st.separation.tab = t.into();
                            st.separation.save();
                        }
                    }
                });
                ui.separator();

                for (mode, models) in sep::by_mode(catalog.iter().filter(|m| m.category == tab && !m.hidden)) {
                    ui.label(RichText::new(mode).size(11.0).strong().color(c(th.text_dim)));
                    for m in models {
                        let copies = installed.get(&m.id).cloned().unwrap_or_default();
                        let on = model.as_ref().is_some_and(|x| x.id == m.id);
                        card(ui, &th, on, |ui| {
                            ui.horizontal(|ui| {
                                let r = ui.radio(on, RichText::new(&m.name).strong());
                                if r.clicked() {
                                    st.separation.model = Some(m.id.clone());
                                    st.separation.save();
                                }
                                r.on_hover_text(hover(m));
                            });
                            ui.horizontal_wrapped(|ui| {
                                // With its stems to pick below, each has its
                                // score there.
                                if !(on && m.picks_stems()) {
                                    ui.label(
                                        RichText::new(sep::sdr_text(m))
                                            .monospace()
                                            .size(10.0)
                                            .color(c(th.accent)),
                                    );
                                }
                                ui.label(dim(&sep::size_text(m.bytes)));
                                if m.plugin().is_some() {
                                    // The Voice Denoise plug-in; no file of its own.
                                    if crate::voice_denoise::installed().is_some() {
                                        ui.label(RichText::new(tr("Downloaded")).size(11.0).color(c(th.accent)));
                                        ui.label(dim(tr("also in Effects, to run live")));
                                    } else if crate::voice_denoise::asset().is_some()
                                        && ui
                                            .add_enabled(!busy, egui::Button::new(tr("Download")).small())
                                            .clicked()
                                    {
                                        action = Some(Box::new(|_| crate::voice_denoise::ask()));
                                    }
                                } else if copies.is_empty() && m.custom {
                                    ui.label(RichText::new(tr("File missing")).size(11.0).color(c(th.accent_alt)));
                                    if ui
                                        .add_enabled(!busy, egui::Button::new(tr("Remove")).small())
                                        .clicked()
                                    {
                                        let m = m.clone();
                                        action = Some(Box::new(move |st| {
                                            st.separation.ask = Some(Ask::RemoveModel(m))
                                        }));
                                    }
                                } else if copies.is_empty() {
                                    let can = !busy && (m.native() || sep::engine_asset().is_some());
                                    if ui
                                        .add_enabled(can, egui::Button::new(tr("Download")).small())
                                        .clicked()
                                    {
                                        let m = m.clone();
                                        action = Some(Box::new(move |st| {
                                            st.separation.ask =
                                                Some(Ask::Download(Step::DownloadModel(m)))
                                        }));
                                    }
                                } else {
                                    ui.label(RichText::new(tr("Downloaded")).size(11.0).color(c(th.accent)));
                                    if copies.iter().any(|p| dirs.is_shared(p)) {
                                        ui.label(dim(tr("shared with Audiform")));
                                    }
                                    if st.separation.stale.contains(&m.id) {
                                        if ui
                                            .add_enabled(!busy, egui::Button::new(tr("Update")).small())
                                            .clicked()
                                        {
                                            let m = m.clone();
                                            action = Some(Box::new(move |st| {
                                                st.separation.ask =
                                                    Some(Ask::Download(Step::DownloadModel(m)))
                                            }));
                                        }
                                    } else if ui
                                        .add_enabled(!busy, egui::Button::new(tr("Check")).small())
                                        .on_hover_text(tr("Check the file against its published checksum; offers Update when it no longer matches"))
                                        .clicked()
                                    {
                                        let m = m.clone();
                                        action = Some(Box::new(move |st| start(st, Step::CheckModel(m))));
                                    }
                                    if ui
                                        .add_enabled(!busy, egui::Button::new(tr("Remove")).small())
                                        .clicked()
                                    {
                                        let m = m.clone();
                                        action = Some(Box::new(move |st| {
                                            st.separation.ask = Some(Ask::RemoveModel(m))
                                        }));
                                    }
                                }
                            });
                            if on && m.picks_stems() {
                                stems_setting(ui, st, m);
                            }
                        });
                    }
                    ui.add_space(4.0);
                }
                if tab != "Enhance"
                    && ui
                        .add_enabled(!busy, egui::Button::new(tr("Import Model…")))
                        .on_hover_text(tr("Add a Mel-Band or BS-Roformer model you have: its .ckpt file and the .yaml settings file published with it"))
                        .clicked()
                {
                    let tab = tab.clone();
                    action = Some(Box::new(move |st| pick_import(st, &tab)));
                }
                if imported && sep::engine_asset().is_none() {
                    ui.label(dim(tr("Imported models can't run on this computer yet.")));
                }

                ui.add_space(4.0);
                egui::CollapsingHeader::new(tr("Settings"))
                    .id_salt("separation_settings")
                    .show(ui, |ui| {
                        ui.label(dim(tr("Run separation on")));
                        let mut gpu = st.separation.gpu;
                        ui.radio_value(&mut gpu, true, tr("The graphics card (GPU) when one can be used"));
                        ui.radio_value(&mut gpu, false, tr("The processor (CPU) only"));
                        let mut overlap = st.separation.overlap;
                        egui::ComboBox::new("separation_overlap", tr("Overlap"))
                            .selected_text(overlap_text(overlap))
                            .show_ui(ui, |ui| {
                                for o in [1, 2, 4, 8] {
                                    ui.selectable_value(&mut overlap, o, overlap_text(o));
                                }
                            });
                        if gpu != st.separation.gpu || overlap != st.separation.overlap {
                            st.separation.gpu = gpu;
                            st.separation.overlap = overlap;
                            st.separation.save();
                        }
                        ui.label(dim(tr("Each moment is separated this many times in overlapping pieces and blended, which hides the seams between pieces. 2 is what the models were measured with.")));
                        ui.label(dim(tr("A graphics card is usually many times faster. If it cannot be used, AudiForm 2 offers the processor instead.")));
                        cutoff_setting(ui, st);
                        steps_setting(ui, st);
                        parts_setting(ui, st);
                        drums_setting(ui, st);
                    });
                ui.add_space(4.0);
                ui.label(dim(tr(CONSENT)));
            });
        });

    if let Some(f) = action {
        f(st);
    }
    dialogs(ui.ctx(), st);
    import_form(ui.ctx(), st);
}

/// The settings file for `ckpt`: one beside it with the same name, else
/// the only .yaml in its folder.
fn yaml_beside(ckpt: &std::path::Path) -> Option<PathBuf> {
    for ext in ["yaml", "yml"] {
        let p = ckpt.with_extension(ext);
        if p.is_file() {
            return Some(p);
        }
    }
    let dir = ckpt.parent()?;
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml")))
        .collect();
    (found.len() == 1).then(|| found.remove(0))
}

/// Import Model: picks the checkpoint and its settings file, reads them
/// and opens the form (or says why the model can't be used).
fn pick_import(st: &mut State, tab: &str) {
    let Some(ckpt) = crate::file_dialog::FileDialog::new()
        .set_title(tr("Pick the model file"))
        .add_filter(tr("Model"), &["ckpt", "pth", "pt"])
        .pick_file()
    else {
        return;
    };
    let yaml = match yaml_beside(&ckpt) {
        Some(y) => y,
        None => {
            let mut d = crate::file_dialog::FileDialog::new()
                .set_title(tr("Pick the model's settings file (.yaml)"))
                .add_filter(tr("Settings"), &["yaml", "yml"]);
            if let Some(dir) = ckpt.parent() {
                d = d.set_directory(dir);
            }
            match d.pick_file() {
                Some(y) => y,
                None => return,
            }
        }
    };
    let text = match std::fs::read_to_string(&yaml) {
        Ok(t) => t,
        Err(e) => return st.error(format!("{}: {e}", yaml.display())),
    };
    match sep::import::read_config(&text) {
        Ok(draft) => {
            let name = ckpt.file_stem().map(|s| s.to_string_lossy().replace('_', " ")).unwrap_or_default();
            st.separation.importing = Some(ImportForm {
                outputs: draft.outputs(),
                ckpt,
                yaml,
                draft,
                name,
                category: if tab == "Enhance" { "Vocals".into() } else { tab.into() },
                parts_splitter: false,
            });
        }
        Err(e) => st.error(e),
    }
}

/// The Import Model form: what the settings say, the name, the tab and
/// the results' names; Import copies the file in the background.
fn import_form(ctx: &egui::Context, st: &mut State) {
    let Some(mut f) = st.separation.importing.take() else {
        return;
    };
    let th = st.theme.clone();
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    let mut answer = None;
    crate::ui::popup(ctx, egui::Id::new(("af2-popup", "separation.rs", 1)), tr("Import Model"))
        .id(egui::Id::new("separation_import"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(400.0);
            let file = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            ui.label(dim(&format!("{}  +  {}", file(&f.ckpt), file(&f.yaml))));
            ui.label(tr!(
                "{0}, {1} Hz, {2} results",
                f.draft.kind(),
                f.draft.spec["sample_rate"].as_u64().unwrap_or(44_100),
                f.outputs.len()
            ));
            ui.add_space(4.0);
            egui::Grid::new("separation_import_grid").num_columns(2).show(ui, |ui| {
                ui.label(tr("Name"));
                ui.text_edit_singleline(&mut f.name);
                ui.end_row();
                ui.label(tr("Tab"));
                egui::ComboBox::from_id_salt("separation_import_tab")
                    .selected_text(tr(&f.category))
                    .show_ui(ui, |ui| {
                        for t in sep::TABS.iter().filter(|t| **t != "Enhance") {
                            ui.selectable_value(&mut f.category, t.to_string(), tr(t));
                        }
                    });
                ui.end_row();
                let rest = f.draft.target.is_some();
                for (k, o) in f.outputs.iter_mut().enumerate() {
                    ui.label(if rest && k == 1 { tr("The rest").to_string() } else { tr!("Result {0}", k + 1) });
                    ui.text_edit_singleline(o);
                    ui.end_row();
                }
            });
            if f.draft.target.is_none() && f.outputs.len() >= 3 {
                ui.checkbox(&mut f.parts_splitter, tr("Its results are vocal parts by pitch, highest first"));
                ui.label(dim(tr("Then a Parts setting picks how many come back: silent ones are left out and the closest in pitch added together.")));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(tr("Only import models from people you trust: a model file can run code on this computer when it loads."))
                    .size(11.0)
                    .color(c(th.accent_alt)),
            );
            ui.label(dim(tr("The file is copied into AudiForm 2's models folder; Remove deletes the copy.")));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ok = !f.name.trim().is_empty() && st.separation.job.is_none();
                if ui.add_enabled(ok, egui::Button::new(RichText::new(tr("Import")).strong())).clicked() {
                    answer = Some(true);
                }
                if ui.button(tr("Cancel")).clicked() {
                    answer = Some(false);
                }
            });
        });
    match answer {
        None => st.separation.importing = Some(f),
        Some(false) => {}
        Some(true) => {
            let catalog = st.separation.catalog.clone().unwrap_or_else(|| sep::catalog(&st.sep_dirs));
            let id = sep::import::new_id(&f.name, &catalog);
            let mut m = sep::import::entry(&f.draft, &id, &f.name, &f.category, &f.outputs, "", 0);
            m.parts_splitter = f.parts_splitter && f.draft.target.is_none() && f.outputs.len() >= 3;
            start(st, Step::Import(m, f.ckpt));
        }
    }
}

/// How many diffusion steps, shown while a model offering a choice is
/// picked: fewer is faster, more a little finer.
fn steps_setting(ui: &mut egui::Ui, st: &mut State) {
    let picked = st.separation.model.clone();
    let offered = st
        .separation
        .catalog
        .as_ref()
        .and_then(|c| c.iter().find(|m| Some(&m.id) == picked.as_ref()))
        .map(|m| m.steps.clone())
        .unwrap_or_default();
    if offered.len() < 2 {
        return;
    }
    let th = st.theme.clone();
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    let usual = offered[offered.len() / 2];
    let mut now = st.separation.steps.filter(|n| offered.contains(n)).unwrap_or(usual);
    let name = |n: u32| -> String {
        let kind = if n < usual {
            tr("Fast")
        } else if n > usual {
            tr("Fine")
        } else {
            tr("Standard")
        };
        tr!("{0} ({1} steps)", kind, n)
    };
    ui.add_space(6.0);
    egui::ComboBox::new("separation_steps", tr("Detail"))
        .selected_text(name(now))
        .show_ui(ui, |ui| {
            for &n in &offered {
                ui.selectable_value(&mut now, n, name(n));
            }
        });
    let next = (now != usual).then_some(now);
    if next != st.separation.steps {
        st.separation.steps = next;
        st.separation.save();
    }
    ui.label(dim(tr("How many times the model refines the sound. Fast takes half the time; Fine twice as long, a little cleaner.")));
}

/// How many parts a vocal-parts splitter hands back, shown while one is
/// picked: Auto keeps every part it hears; fewer adds the parts closest
/// in pitch together.
fn parts_setting(ui: &mut egui::Ui, st: &mut State) {
    let picked = st.separation.model.clone();
    let most = st
        .separation
        .catalog
        .as_ref()
        .and_then(|c| c.iter().find(|m| Some(&m.id) == picked.as_ref()))
        .filter(|m| m.parts_splitter)
        .map(|m| m.output_names().len());
    let Some(most) = most else { return };
    let th = st.theme.clone();
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    let name = |n: Option<usize>| match n {
        None => tr("Auto").to_string(),
        Some(n) => n.to_string(),
    };
    let offered: Vec<Option<usize>> = sep::parts::CHOICES
        .into_iter()
        .filter(|n| n.is_none_or(|n| n <= most))
        .collect();
    let mut now = st.separation.parts.filter(|&n| n <= most);
    ui.add_space(6.0);
    egui::ComboBox::new("separation_parts", tr("Parts"))
        .selected_text(name(now))
        .show_ui(ui, |ui| {
            for &n in &offered {
                ui.selectable_value(&mut now, n, name(n));
            }
        });
    if now != st.separation.parts {
        st.separation.parts = now;
        st.separation.save();
    }
    ui.label(dim(tr("Auto gives every part the model hears. Fewer adds together the parts closest in pitch.")));
}

/// Which of a model's stems to make, on its card while it is picked: a
/// tick for each, and (with some off) one for the rest as a single file.
fn stems_setting(ui: &mut egui::Ui, st: &mut State, m: &Model) {
    let th = st.theme.clone();
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    let mut off = st.separation.stems_off.get(&m.id).cloned().unwrap_or_default();
    let mut rest = st.separation.everything_else;
    let was = (off.clone(), rest);
    ui.horizontal_wrapped(|ui| {
        for s in &m.stems {
            let mut on = !off.contains(&s.name);
            // Its published score beside it (higher is better).
            let label = match s.sdr {
                Some(v) if v > 0.0 => format!("{} ({v:.1} dB)", s.name),
                _ => s.name.clone(),
            };
            if ui.checkbox(&mut on, label).changed() {
                off.retain(|n| n != &s.name);
                if !on {
                    off.push(s.name.clone());
                }
            }
        }
        if ui.small_button(tr("All")).clicked() {
            off.clear();
        }
        if ui.small_button(tr("None")).clicked() {
            off = m.stems.iter().map(|s| s.name.clone()).collect();
        }
    });
    if off.len() >= m.stems.len() {
        ui.label(dim(tr("Tick at least one to separate.")));
    } else if !off.is_empty() {
        ui.checkbox(&mut rest, tr("Also everything else, as one file"));
    }
    if (&off, rest) != (&was.0, was.1) {
        if off.is_empty() {
            st.separation.stems_off.remove(&m.id);
        } else {
            st.separation.stems_off.insert(m.id.clone(), off);
        }
        st.separation.everything_else = rest;
        st.separation.save();
    }
}

/// Whether a model's Drums stem is split into the kit pieces afterwards,
/// shown while a model with a Drums stem is picked.
fn drums_setting(ui: &mut egui::Ui, st: &mut State) {
    let picked = st.separation.model.clone();
    let has = st
        .separation
        .catalog
        .as_ref()
        .and_then(|c| c.iter().find(|m| Some(&m.id) == picked.as_ref()))
        .is_some_and(|m| st.separation.picked(m).has_drums_stem());
    if !has {
        return;
    }
    let th = st.theme.clone();
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    ui.add_space(6.0);
    let mut on = st.separation.split_drums;
    ui.checkbox(&mut on, tr("Also split the drums into kick, snare, toms, hi-hat and cymbals"));
    if on != st.separation.split_drums {
        st.separation.split_drums = on;
        st.separation.save();
    }
    ui.label(dim(tr("Runs the drum kit splitter on the Drums stem afterwards; its five stems come back beside the others.")));
}

/// Where `buf`'s sound stops: measured, or the top its sample rate allows
/// when it reaches that.
fn measured_cutoff(buf: &af2_core::AudioBuffer) -> f32 {
    af2_dsp::bandwidth::cutoff(buf).unwrap_or(buf.rate as f32 / 2.0)
}

/// The input cutoff, shown while a super-resolution model is picked:
/// Auto (measured on each file) or a frequency of the user's.
fn cutoff_setting(ui: &mut egui::Ui, st: &mut State) {
    let picked = st.separation.model.clone();
    let range = st
        .separation
        .catalog
        .as_ref()
        .and_then(|c| c.iter().find(|m| Some(&m.id) == picked.as_ref()))
        .and_then(|m| m.cutoff);
    let Some(range) = range else { return };
    let th = st.theme.clone();
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    ui.add_space(6.0);
    ui.label(tr("Input cutoff"));
    let mut auto = st.separation.cutoff.is_none();
    let mut hz = st.separation.cutoff.unwrap_or(range.max_hz.min(16_000.0));
    ui.horizontal(|ui| {
        ui.checkbox(&mut auto, tr("Auto"))
            .on_hover_text(tr("Measure where each file's sound stops"));
        if !auto {
            let mut khz = hz / 1000.0;
            ui.add(
                egui::Slider::new(&mut khz, range.min_hz / 1000.0..=range.max_hz / 1000.0)
                    .suffix(" kHz")
                    .fixed_decimals(1),
            );
            hz = khz * 1000.0;
        }
    });
    if auto {
        if let Some(d) = st.doc() {
            let key = (d.id, d.version);
            let top = d.buf.rate as f32 / 2000.0;
            if st.separation.measured.as_ref().map(|m| m.0) != Some(key) {
                let m = af2_dsp::bandwidth::cutoff(&d.buf);
                st.separation.measured = Some((key, m));
            }
            let text = match st.separation.measured.as_ref().and_then(|m| m.1) {
                Some(c) => tr!("This file's sound stops at {0} kHz.", format!("{:.1}", c / 1000.0)),
                None => tr!(
                    "This file's sound reaches the top its sample rate allows ({0} kHz).",
                    format!("{:.1}", top)
                ),
            };
            ui.label(dim(&text));
        }
    }
    let next = (!auto).then_some(range.clamp(hz));
    if next != st.separation.cutoff {
        st.separation.cutoff = next;
        st.separation.save();
    }
    ui.label(dim(tr("Where the recording's sound stops: an MP3's low-pass, a phone call's top. The model rebuilds what is above it. Set it by hand when Auto guesses wrong, such as on a dull-sounding file.")));
}

fn overlap_text(o: u32) -> &'static str {
    match o {
        1 => tr("1: fastest"),
        2 => tr("2: standard"),
        4 => tr("4: smoother, twice as long"),
        _ => tr("8: smoothest, four times as long"),
    }
}

fn hover(m: &Model) -> String {
    format!(
        "{}\n{}\n{}\n{} {}\n{}\n{}",
        m.name,
        if m.stems.is_empty() {
            tr!("{0} and {1}", m.target_name, m.rest_name)
        } else {
            m.output_names().join(", ")
        },
        sep::size_text(m.bytes),
        if m.custom { tr("Imported by you.").to_string() } else { tr!("By {0}.", m.author) },
        m.licence,
        if m.sdr_note.is_empty() || (m.native() && !m.splits()) || m.plugin().is_some() {
            String::new()
        } else {
            tr!("Score: {0}. Higher is better.", m.sdr_note)
        },
        m.page
    )
}

fn card(ui: &mut egui::Ui, th: &crate::theme::Theme, on: bool, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(c(th.panel))
        .stroke(Stroke::new(
            1.0_f32,
            c(if on { th.accent } else { th.border }),
        ))
        .rounding(th.rounding)
        .inner_margin(egui::Margin::symmetric(6.0, 4.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui)
        });
    ui.add_space(3.0);
}

fn dialogs(ctx: &egui::Context, st: &mut State) {
    let Some(ask) = st.separation.ask.take() else {
        return;
    };
    let size = |b: u64| sep::size_text(b);
    let (title, text, yes, no) = match &ask {
        Ask::DownloadFirst { req, engine, model, drums } => {
            let mut parts = Vec::new();
            if *model {
                parts.push(format!("{} ({})", req.model.name, size(req.model.bytes)));
            }
            if let Some(d) = drums {
                parts.push(format!("{} ({})", d.name, size(d.bytes)));
            }
            if *engine {
                parts.push(tr("the separation engine (about 10 MB, once)").into());
            }
            let both = match parts.len() {
                2 => tr!("{0} and {1}", parts[0], parts[1]),
                3 => tr!("{0} and {1}", format!("{}, {}", parts[0], parts[1]), parts[2]),
                _ => parts.join(""),
            };
            (
                tr("Download first?").to_string(),
                tr!(
                    "To separate with {0}, AudiForm 2 needs to download {1} into its own files, where it is kept for next time.\n\n{2}",
                    req.model.name,
                    both,
                    tr(CONSENT)
                ),
                tr("Download"),
                tr("Cancel"),
            )
        }
        Ask::Download(step) => {
            let what = match step {
                Step::DownloadModel(m) => format!("{} ({})", m.name, size(m.bytes)),
                _ => tr("the separation engine (about 10 MB)").into(),
            };
            (
                tr("Download?").to_string(),
                tr!(
                    "AudiForm 2 downloads {0} into its own files, where it is kept for next time.\n\n{1}",
                    what,
                    tr(CONSENT)
                ),
                tr("Download"),
                tr("Cancel"),
            )
        }
        Ask::UseCpu(_) => (
            tr("Use the processor?").to_string(),
            tr("The graphics card could not be used on this computer. Separate on the processor instead? It is slower. (Settings in this panel can turn the graphics card off.)").to_string(),
            tr("Use the Processor"),
            tr("Cancel"),
        ),
        Ask::AddTracks { outputs, .. } => {
            let names: Vec<String> = outputs.iter().map(|(n, _)| n.to_lowercase()).collect();
            let text = if names.len() == 2 {
                tr!("Put the {0} and {1} on two new tracks below the clip's track? They copy that track's effects and settings.", names[0], names[1])
            } else {
                tr!("Put the {0} results on {0} new tracks below the clip's track? They copy that track's effects and settings.", names.len())
            };
            (
                tr("Add as new tracks?").to_string(),
                text,
                tr("Add Tracks"),
                tr("Files Only"),
            )
        }
        Ask::RemoveModel(m) => {
            let shared = st.sep_dirs.model_copies(m).iter().any(|p| st.sep_dirs.is_shared(p));
            (
                tr!("Remove {0}?", m.name),
                format!(
                    "{}{}",
                    if m.custom {
                        tr!("This deletes AudiForm 2's copy of the imported model ({0}) and takes it off the list. Your own file stays where it was.", size(m.bytes))
                    } else {
                        tr!("This deletes the downloaded model ({0}). You can download it again any time.", size(m.bytes))
                    },
                    if shared {
                        format!(" {}", tr("It is in Audiform's folder, so Audiform loses it too."))
                    } else {
                        String::new()
                    }
                ),
                tr("Remove"),
                tr("Cancel"),
            )
        }
        Ask::RemoveEngine => {
            let shared = st.sep_dirs.engine().is_some_and(|p| st.sep_dirs.is_shared(&p));
            (
                tr("Remove the separation engine?").to_string(),
                format!(
                    "{}{}",
                    tr("This deletes the downloaded separation engine. Your models stay. It is downloaded again when you next separate."),
                    if shared {
                        format!(" {}", tr("It is in Audiform's folder, so Audiform loses it too."))
                    } else {
                        String::new()
                    }
                ),
                tr("Remove"),
                tr("Cancel"),
            )
        }
    };
    let mut answer = None;
    crate::ui::popup(ctx, egui::Id::new(("af2-popup", "separation.rs", 0)), title)
        .id(egui::Id::new("separation_ask"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.label(text);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new(yes).strong()).clicked() {
                    answer = Some(true);
                }
                if ui.button(no).clicked() {
                    answer = Some(false);
                }
            });
        });
    match answer {
        None => st.separation.ask = Some(ask),
        Some(false) => {}
        Some(true) => match ask {
            Ask::DownloadFirst { req, engine, model, drums } => {
                let q = &mut st.separation.queue;
                q.clear();
                if engine {
                    q.push(Step::InstallEngine);
                }
                if model {
                    q.push(Step::DownloadModel(req.model.clone()));
                }
                if let Some(d) = drums {
                    q.push(Step::DownloadModel(d));
                }
                q.push(Step::Separate(req));
                next(st);
            }
            Ask::Download(step) => start(st, step),
            Ask::UseCpu(mut req) => {
                req.gpu = false;
                start(st, Step::Separate(req));
            }
            Ask::AddTracks {
                clips,
                media,
                outputs,
            } => add_tracks(st, &clips, media, &outputs),
            Ask::RemoveModel(m) => {
                let done = if m.custom {
                    st.separation.catalog = None;
                    sep::import::forget(&st.sep_dirs, &m)
                } else {
                    sep::remove_model(&st.sep_dirs, &m)
                };
                match done {
                    Ok(()) => st.toast(tr!("Removed {0}.", m.name)),
                    Err(e) => st.error(e),
                }
                st.separation.refresh();
            }
            Ask::RemoveEngine => {
                match sep::remove_engine(&st.sep_dirs) {
                    Ok(()) => st.toast(tr("Removed the separation engine.")),
                    Err(e) => st.error(e),
                }
                st.separation.engine_update = EngineUpdate::Unknown;
                st.separation.refresh();
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting_the_drums_downloads_and_queues_the_kit_splitter() {
        let root = std::env::temp_dir().join(format!("af2-sep-drums-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut st = State::new();
        st.sep_dirs = sep::Dirs { own: root.join("separation"), legacy: None };
        let catalog = sep::catalog(&st.sep_dirs);
        st.separation.catalog = Some(catalog.clone());
        let id = st.add_doc("song.wav".into(), None, af2_core::AudioBuffer::new(44_100, 2, 4_410));
        st.current = Some(id);
        st.mode = Mode::Waveform;
        let six = catalog.iter().find(|m| m.id == "bs-roformer-sw").unwrap().clone();
        let ask = |st: &mut State| match st.separation.ask.take() {
            Some(Ask::DownloadFirst { req, model, drums, .. }) => (req, model, drums),
            _ => panic!("expected a download question"),
        };
        // Off: the model alone.
        separate(&mut st, six.clone());
        let (req, model, drums) = ask(&mut st);
        assert!(model && drums.is_none() && req.model.then_drums.is_none());
        // On: the kit splitter is downloaded too and runs on the Drums stem.
        st.separation.split_drums = true;
        separate(&mut st, six.clone());
        let (req, _, drums) = ask(&mut st);
        assert_eq!(drums.map(|d| d.id).as_deref(), Some(sep::DRUM_SPLITTER));
        assert_eq!(req.model.then_drums.as_deref().map(|d| d.id.as_str()), Some(sep::DRUM_SPLITTER));
        // With the drums unticked there is nothing for it to split.
        let all_but = |keep: &str| six.output_names().into_iter().filter(|n| n != keep).collect::<Vec<_>>();
        st.separation.stems_off.insert(six.id.clone(), all_but("Piano"));
        separate(&mut st, six.clone());
        let (req, _, drums) = ask(&mut st);
        assert!(drums.is_none() && req.model.then_drums.is_none());
        assert_eq!(req.model.output_names(), ["Piano"]);
        st.separation.stems_off.insert(six.id.clone(), all_but("Drums"));
        separate(&mut st, six.clone());
        assert!(ask(&mut st).2.is_some());
        // A model without a Drums stem ignores it.
        let vocals = catalog.iter().find(|m| m.id == "mel-roformer-kim").unwrap().clone();
        separate(&mut st, vocals);
        let (req, _, drums) = ask(&mut st);
        assert!(drums.is_none() && req.model.then_drums.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_imported_model_is_found_with_its_settings_listed_picked_and_removed() {
        let root = std::env::temp_dir().join(format!("af2-sep-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mine = root.join("mine");
        std::fs::create_dir_all(&mine).unwrap();
        let ckpt = mine.join("choir_satb.ckpt");
        std::fs::write(&ckpt, b"weights").unwrap();
        std::fs::write(
            mine.join("config_choir.yaml"),
            "audio:
  chunk_size: 352800
model:
  num_bands: 60
training:
  instruments: [soprano, alto, tenor, bass]
  target_instrument: null
",
        )
        .unwrap();
        // The only .yaml in the folder is taken; a same-named one wins.
        assert_eq!(yaml_beside(&ckpt), Some(mine.join("config_choir.yaml")));
        std::fs::write(mine.join("choir_satb.yaml"), "x").unwrap();
        assert_eq!(yaml_beside(&ckpt), Some(mine.join("choir_satb.yaml")));

        let mut st = State::new();
        st.sep_dirs = sep::Dirs { own: root.join("separation"), legacy: None };
        st.separation.tab = "Vocals".into();
        let draft = sep::import::read_config(&std::fs::read_to_string(mine.join("config_choir.yaml")).unwrap()).unwrap();
        let mut outputs = draft.outputs();
        outputs[0] = "Sopranos".into();
        let m = sep::import::entry(&draft, "custom-choir", "Choir", "Instruments", &outputs, "", 0);
        start(&mut st, Step::Import(m, ckpt.clone()));
        let t = std::time::Instant::now();
        while st.separation.job.is_some() && t.elapsed().as_secs() < 10 {
            poll(&mut st);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(st.separation.job.is_none());
        assert_eq!(st.separation.tab, "Instruments");
        assert_eq!(st.separation.model.as_deref(), Some("custom-choir"));
        let catalog = sep::catalog(&st.sep_dirs);
        let got = catalog.iter().find(|m| m.id == "custom-choir").unwrap().clone();
        assert_eq!(got.output_names(), vec!["Sopranos", "Alto", "Tenor", "Bass"]);
        assert_eq!(got.bytes, 7);
        let groups = sep::by_mode(catalog.iter().filter(|m| m.category == "Instruments"));
        assert!(groups.iter().any(|(l, ms)| *l == "Your imported models" && ms.iter().any(|m| m.id == "custom-choir")));
        assert!(ckpt.is_file(), "the user's own file stays");
        sep::import::forget(&st.sep_dirs, &got).unwrap();
        assert!(!sep::catalog(&st.sep_dirs).iter().any(|m| m.id == "custom-choir"));
        assert!(ckpt.is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn separated_tracks_copy_the_track_under_it() {
        let mut s = Session::new("t", 48_000, 2);
        let mid = s.alloc_id();
        s.media.push(af2_core::session::MediaItem {
            id: mid,
            name: "song.wav".into(),
            path: Some(PathBuf::from("song.wav")),
            duration: 10.0,
            rate: 44_100,
            channels: 2,
            ext_id: None,
        });
        let t0 = s.tracks[0].id;
        let clip = s.add_clip(t0, mid, 2.0).unwrap();
        s.tracks[0].volume_db = -3.0;
        s.tracks[0].solo = true;
        s.tracks[0].chain.push(af2_core::EffectSlot {
            position: None,
            sidechain: None,
            effect: "gain".into(),
            values: vec![1.0],
            bypass: false,
            data: None,
            ext_id: None,
        });
        let outs = vec![
            ("Vocals".to_string(), PathBuf::from("song (Vocals).wav")),
            (
                "Instrumental".to_string(),
                PathBuf::from("song (Instrumental).wav"),
            ),
        ];
        let made = add_separated_tracks(&mut s, &[clip], mid, &outs);
        assert_eq!(made.len(), 2);
        assert_eq!(s.tracks.len(), 4);
        assert_eq!(s.tracks[1].name, "Track 1 Vocals");
        assert_eq!(s.tracks[2].name, "Track 1 Instrumental");
        assert_eq!(s.tracks[3].name, "Track 2");
        let v = &s.tracks[1];
        assert_eq!(v.volume_db, -3.0);
        assert!(!v.solo);
        assert_eq!(v.chain.len(), 1);
        assert_eq!(v.clips.len(), 1);
        assert_eq!(v.clips[0].start, 2.0);
        assert_eq!(v.clips[0].media, made[0].0);
        assert_ne!(v.clips[0].id, clip);
        assert_eq!(s.media(made[1].0).unwrap().rate, 44_100);
        // The original is untouched.
        assert_eq!(s.tracks[0].clips[0].media, mid);
    }

    #[test]
    fn nothing_is_added_for_unknown_media() {
        let mut s = Session::new("t", 48_000, 1);
        assert!(add_separated_tracks(&mut s, &[1], 99, &[]).is_empty());
        assert_eq!(s.tracks.len(), 1);
    }

    /// Runs `cutoff_setting` for one headless frame.
    fn cutoff_row(st: &mut State) {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| cutoff_setting(ui, st));
        });
    }

    #[test]
    fn a_super_resolution_model_shows_the_input_cutoff_and_measures_the_file() {
        let mut st = State::new();
        // Noise recorded at 16 kHz (nothing above 8 kHz), opened at 48 kHz.
        let mut seed = 3u32;
        let n = 1 << 17;
        let x: Vec<f32> = (0..n / 3)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect();
        let up = af2_dsp::resample::resample(&af2_core::AudioBuffer { rate: 16_000, channels: vec![af2_core::Chan::from(x)] }, 48_000);
        let id = st.add_doc("phone.wav".into(), None, up);
        st.current = Some(id);
        st.mode = Mode::Waveform;
        let sr: Vec<Model> = serde_json::from_str(r#"[{"id": "sr", "name": "SR", "category": "Enhance",
            "sdr": null, "target_name": "Restored", "rest_name": "",
            "cutoff": {"min_hz": 2000, "max_hz": 16000}, "spec": {"sample_rate": 48000}}]"#).unwrap();
        st.separation.catalog = Some(sr);
        st.separation.cutoff = None;
        // A separation model picked: no row, nothing measured.
        st.separation.model = Some("bs-roformer-sw".into());
        cutoff_row(&mut st);
        assert!(st.separation.measured.is_none());
        st.separation.model = Some("sr".into());
        cutoff_row(&mut st);
        let m = st.separation.measured.as_ref().and_then(|m| m.1).expect("measured");
        // The resampler's slope fades out a little above 8 kHz.
        assert!((7_500.0..9_000.0).contains(&m), "{m}");
    }

    #[test]
    fn the_panel_s_description_makes_no_audio() {
        // The panel asks every frame: with a time or a spectral selection
        // it must not copy or process the audio (Separate does that once).
        let mut st = State::new();
        let buf = af2_core::AudioBuffer::new(48_000, 2, 48_000 * 4);
        let id = st.add_doc("song.wav".into(), None, buf);
        st.current = Some(id);
        st.mode = Mode::Waveform;
        st.doc_mut().unwrap().sel = Some((1.0, 3.0));
        let d = describe(&st).unwrap();
        assert!(Arc::ptr_eq(&d.buf, &st.doc().unwrap().buf));
        assert_eq!(d.label, source(&st).unwrap().label);
        let doc = st.doc_mut().unwrap();
        doc.sel = None;
        doc.spectral = true;
        doc.spec_sel.push(crate::spectral_select::Region::Box {
            a: crate::spectral_select::SPoint { t: 1.0, u: 1.0 },
            b: crate::spectral_select::SPoint { t: 2.0, u: 3.0 },
        });
        let d = describe(&st).unwrap();
        assert!(Arc::ptr_eq(&d.buf, &st.doc().unwrap().buf));
        assert!(d.label.contains("spectral selection"), "{}", d.label);
        let full = source(&st).unwrap();
        assert_eq!(full.label, d.label);
        assert!(full.buf.frames() < 48_000 * 4, "Separate gets the selection's span");
    }

    #[test]
    fn a_highlighted_part_is_all_that_gets_separated() {
        let mut st = State::new();
        let mut buf = af2_core::AudioBuffer::new(48_000, 2, 48_000 * 4);
        buf.channels[0][48_000 * 2] = 0.5;
        let id = st.add_doc("song.wav".into(), None, buf);
        st.current = Some(id);
        st.mode = Mode::Waveform;
        // Nothing highlighted: the whole file.
        let whole = source(&st).unwrap();
        assert_eq!(whole.buf.frames(), 48_000 * 4);
        assert_eq!(whole.name, "song");
        // One second to three: only those two seconds, named for it.
        st.doc_mut().unwrap().sel = Some((1.0, 3.0));
        let part = source(&st).unwrap();
        assert_eq!(part.buf.frames(), 48_000 * 2);
        assert_eq!(
            part.buf.channels[0][48_000], 0.5,
            "the audio from the highlighted part"
        );
        assert_eq!(part.name, "song (selection)");
        assert!(part.label.contains("to"), "{}", part.label);
        assert_eq!(part.channels.enabled, vec![true, true]);
    }

    #[test]
    fn only_the_channels_switched_on_are_separated() {
        let mut st = State::new();
        let buf = af2_core::AudioBuffer::new(48_000, 6, 48_000);
        let id = st.add_doc("film.wav".into(), None, buf);
        st.current = Some(id);
        st.mode = Mode::Waveform;
        let all = source(&st).unwrap();
        assert_eq!(all.name, "film");
        assert_eq!(all.channels.enabled, vec![true; 6]);
        assert_eq!(all.buf.num_channels(), 6, "the whole file, every channel");
        // LFE and the surrounds off: L, R and C only.
        let d = st.doc_mut().unwrap();
        d.chans = d.chans.toggle(3).toggle(4).toggle(5);
        let s = source(&st).unwrap();
        assert_eq!(
            s.channels.enabled,
            vec![true, true, true, false, false, false]
        );
        assert_eq!(s.name, "film (L, R, C)");
        let groups = sep::multichannel::channel_groups(6, s.channels.mask, &s.channels.enabled);
        let labels: Vec<&str> = groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, vec!["L+R", "C"]);
        // With a selection too.
        st.doc_mut().unwrap().sel = Some((0.25, 0.75));
        assert_eq!(source(&st).unwrap().name, "film (selection) (L, R, C)");
    }
}
