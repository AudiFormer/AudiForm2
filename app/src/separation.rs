// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The AI Stems panel (Audio Separation): the models to pick from, in a tab for each instrument and one for enhancement, with a list to pick from for each kind of model, each with its
//! published quality score (SDR), size and whether it is downloaded;
//! Download, Remove and Update for every model; and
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
//! Results open in the Files panel from a folder of this run's own (see
//! [`crate::ai_results`]) until they are saved; with Save results beside
//! the original on, they are written to a `Separated` folder beside the
//! saved session (for clips) or the source file instead.
//! For clips, the panel then offers new tracks under each clip's track,
//! copying that track's effects and settings, with copies of the clips
//! playing the results. One undo removes them.
//!
//! Several files queue up: Choose Files, the files picked in the Files
//! panel, or Separate again while one runs. Each keeps the model and
//! settings it was queued with; one that fails or is cancelled does not
//! stop the rest. Downloads run beside a separation, and only the files
//! that need that model wait for it.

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
    set: Set,
}

/// The panel's settings as they were when Separate was pressed (a queued
/// file keeps them, whatever is changed for the next one).
#[derive(Clone, Copy)]
struct Set {
    gpu: bool,
    overlap: u32,
    /// The input cutoff, Hz: the user's, or once read, the file's own.
    cutoff: Option<f32>,
    steps: Option<u32>,
    parts: Option<usize>,
}

/// Where a queued separation's sound comes from.
#[derive(Clone)]
enum Origin {
    /// Open already, as it was when it was queued.
    Open(Source),
    /// A file on disk, read when its turn comes.
    Disk(PathBuf),
}

/// One separation waiting its turn.
#[derive(Clone)]
struct Want {
    id: u64,
    label: String,
    from: Origin,
    model: Model,
    set: Set,
    /// Downloading what is missing for it was agreed to.
    agreed: bool,
}

/// A download (or check, or import) under way: they have a lane of their
/// own, so they run beside a separation.
struct Load {
    step: Step,
    title: String,
    shared: Shared,
    cancel: Arc<AtomicBool>,
}

/// How a queued separation ended: its first file, or why there are none.
struct Done {
    label: String,
    model: String,
    result: Result<PathBuf, String>,
}

/// A file read for its turn, and where its sound stops (when wanted).
type ReadSlot = Arc<Mutex<Option<(Arc<AudioBuffer>, Option<f32>)>>>;

/// One background job.
#[derive(Clone)]
enum Step {
    DownloadModel(Model),
    CheckModel(Model),
    /// Reads a queued file from disk, and measures it when its model asks.
    Read(Want, ReadSlot),
    Separate(Request),
    /// Copies a model the user picked into the models folder and lists it.
    Import(Model, PathBuf),
}

/// A question waiting for the user.
enum Ask {
    /// Download what these need, then separate them; `front` puts them
    /// ahead of what is waiting (it was their turn).
    DownloadFirst { wants: Vec<Want>, front: bool },
    /// A Download button in the list.
    Download(Step),
    AddTracks {
        clips: Vec<ClipId>,
        media: MediaId,
        outputs: Vec<(String, PathBuf)>,
    },
    /// A transcription's MIDI file: its notes on a new track (under those
    /// of the clips it was made from, if any).
    AddNotes {
        clips: Vec<ClipId>,
        media: Option<MediaId>,
        path: PathBuf,
    },
    RemoveModel(Model),
}

/// Saved between runs, in `<data>/Audiform2/separation.json`.
#[derive(Serialize, Deserialize)]
struct Prefs {
    tab: String,
    /// The grid of sections is showing, not one of them.
    #[serde(default)]
    home: bool,
    model: Option<String>,
    /// The kind of model picked in each tab, by tab.
    #[serde(default)]
    kinds: HashMap<String, String>,
    /// The model picked for each kind, by "tab/kind".
    #[serde(default)]
    picks: HashMap<String, String>,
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
    /// A center and wide model makes one 5.1 file instead.
    #[serde(default)]
    surround: bool,
    /// ...with another model's surrounds and LFE.
    #[serde(default)]
    surround_both: bool,
    /// Results are written to a Separated folder beside the original
    /// instead of AudiForm 2's own, which is cleared on closing.
    #[serde(default)]
    keep_beside: bool,
}

/// The grid's last box, after the sections.
const IMPORT: &str = "Import Model";

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            tab: sep::TABS[0].into(),
            home: true,
            model: None,
            kinds: HashMap::new(),
            picks: HashMap::new(),
            gpu: true,
            overlap: 2,
            cutoff: None,
            steps: None,
            parts: None,
            split_drums: false,
            stems_off: HashMap::new(),
            everything_else: false,
            surround: false,
            surround_both: false,
            keep_beside: false,
        }
    }
}

pub struct SeparationUi {
    tab: String,
    /// The grid of sections is showing, not one of them.
    home: bool,
    /// What is typed in the grid's search.
    find: String,
    /// The model the panel would run now.
    model: Option<String>,
    /// The kind of model picked in each tab, by tab.
    kinds: HashMap<String, String>,
    /// The model picked for each kind, by "tab/kind".
    picks: HashMap<String, String>,
    /// The first list is held open (for the pictures).
    #[cfg(test)]
    pub(crate) list_open: bool,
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
    /// A center and wide model makes one 5.1 file instead.
    surround: bool,
    /// ...with another model's surrounds and LFE.
    surround_both: bool,
    /// Results go beside the original, not to AudiForm 2's own folder.
    keep_beside: bool,
    /// Separations waiting their turn, first one next.
    waiting: Vec<Want>,
    /// The one whose turn it is.
    now: Option<(u64, String, String)>,
    /// How the ones before it ended (until cleared).
    done: Vec<Done>,
    /// Done and failed since the queue last ran empty.
    tally: (usize, usize),
    next_id: u64,
    /// Tracks to offer, once nothing else is being asked.
    offers: Vec<Ask>,
    /// The current file's measured cutoff, by its id and version.
    measured: Option<((crate::state::DocId, u64), Option<f32>)>,
    /// The download under way, and the ones after it.
    load: Option<Load>,
    loads: Vec<Step>,
    /// The running separation.
    pub job: Option<Shared>,
    job_title: String,
    step: Option<Step>,
    /// What runs after the current job succeeds (one separation's own
    /// steps: reading its file, then itself).
    queue: Vec<Step>,
    cancel: Arc<AtomicBool>,
    /// Models whose file no longer matches the pinned checksum.
    stale: HashSet<String>,
    ask: Option<Ask>,
    catalog: Option<Vec<Model>>,
    /// Model id to its downloaded copies, refreshed after every job.
    installed: Option<HashMap<String, Vec<PathBuf>>>,
    /// The Import Model form, while open.
    importing: Option<ImportForm>,
    /// The models folder, watched for a model put there since the grid's
    /// Import Model opened it.
    watch: Option<Watch>,
}

/// What is known of the models folder while it is watched.
struct Watch {
    /// There already, or offered since.
    known: HashSet<PathBuf>,
    /// Sizes at the last look: a file still being copied grows.
    sizes: HashMap<PathBuf, u64>,
    /// Told that its settings file is missing.
    told: HashSet<PathBuf>,
    looked: std::time::Instant,
    since: std::time::Instant,
}

/// A model the user is importing: its files, what its settings say, and
/// the names they give it.
struct ImportForm {
    ckpt: PathBuf,
    yaml: PathBuf,
    draft: sep::import::Draft,
    name: String,
    category: String,
    /// The kind it is listed under there.
    kind: String,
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
            tab: sep::tab_named(&p.tab).into(),
            home: p.home,
            find: String::new(),
            model: p.model,
            kinds: p.kinds,
            picks: p.picks,
            #[cfg(test)]
            list_open: false,
            gpu: p.gpu,
            overlap: p.overlap.clamp(1, 8),
            cutoff: p.cutoff,
            steps: p.steps,
            parts: p.parts,
            split_drums: p.split_drums,
            stems_off: p.stems_off,
            everything_else: p.everything_else,
            surround: p.surround,
            surround_both: p.surround_both,
            keep_beside: p.keep_beside,
            waiting: Vec::new(),
            now: None,
            done: Vec::new(),
            tally: (0, 0),
            next_id: 1,
            offers: Vec::new(),
            measured: None,
            load: None,
            loads: Vec::new(),
            job: None,
            job_title: String::new(),
            step: None,
            queue: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            stale: HashSet::new(),
            ask: None,
            catalog: None,
            installed: None,
            importing: None,
            watch: None,
        }
    }

    fn save(&self) {
        let p = Prefs {
            tab: self.tab.clone(),
            home: self.home,
            model: self.model.clone(),
            kinds: self.kinds.clone(),
            picks: self.picks.clone(),
            gpu: self.gpu,
            overlap: self.overlap,
            cutoff: self.cutoff,
            steps: self.steps,
            parts: self.parts,
            split_drums: self.split_drums,
            stems_off: self.stems_off.clone(),
            everything_else: self.everything_else,
            surround: self.surround,
            surround_both: self.surround_both,
            keep_beside: self.keep_beside,
        };
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(t) = serde_json::to_string_pretty(&p) {
            let _ = std::fs::write(prefs_path(), t);
        }
    }

    /// Makes `id`, of the kind `kind`, the model `tab` runs.
    fn pick(&mut self, tab: &str, kind: &str, id: &str) {
        self.kinds.insert(tab.into(), kind.into());
        self.picks.insert(format!("{tab}/{kind}"), id.into());
        self.model = Some(id.into());
        self.save();
    }

    /// The model `g`'s list in `tab` stands at: the one picked there, else
    /// the one last run, else the best.
    fn shown<'a>(&self, tab: &str, g: &sep::Group<'a>) -> Option<&'a Model> {
        let find = |id: Option<&String>| id.and_then(|id| g.models().find(|m| &m.id == id));
        find(self.picks.get(&format!("{tab}/{}", g.kind)))
            .or_else(|| find(self.model.as_ref()))
            .or_else(|| g.models().next())
    }

    /// Which of `tab`'s kinds is the one to run.
    fn kind_in(&self, tab: &str, groups: &[sep::Group]) -> Option<&'static str> {
        let has = |g: &&sep::Group| g.models().any(|m| Some(&m.id) == self.model.as_ref());
        self.kinds
            .get(tab)
            .and_then(|k| groups.iter().find(|g| g.kind == k))
            .or_else(|| groups.iter().find(has))
            .or_else(|| groups.first())
            .map(|g| g.kind)
    }

    /// `m` making only the stems the user ticked for it, or in one
    /// instrument's tab that instrument's.
    fn picked(&self, m: &Model) -> Model {
        if let Some(stem) = sep::stem_for(m, &self.tab) {
            let off: Vec<String> = m.stems.iter().map(|s| s.name.clone()).filter(|n| n != stem).collect();
            return m.with_stems(&off, self.everything_else);
        }
        let off = self.stems_off.get(&m.id).map(Vec::as_slice).unwrap_or_default();
        let by = self.catalog.as_ref().filter(|_| self.surround_both);
        let by = by.and_then(|c| c.iter().find(|m| m.id == sep::SURROUND_MODEL).cloned());
        m.with_stems(off, self.everything_else).with_surround(self.surround).with_surrounds_by(by)
    }

    /// A queue under way (for the pictures).
    #[cfg(test)]
    pub(crate) fn queue_for_picture(&mut self, dirs: &sep::Dirs) {
        let all = sep::catalog(dirs);
        let six = all.iter().find(|m| m.id == "bs-roformer-sw").unwrap().clone();
        let done = |label: &str, result| Done { label: label.into(), model: six.name.clone(), result };
        self.done = vec![
            done("01 Opening.flac", Ok(PathBuf::from("a.flac"))),
            done("02 Interlude.mp3", Err("The file could not be read".into())),
        ];
        self.job = Some(Arc::new(Mutex::new(sep::Progress {
            fraction: 0.4,
            status: "Separating".into(),
            ..Default::default()
        })));
        self.job_title = format!("Separating 03 Harbour.flac with {}", six.name);
        for (i, name) in ["04 A Rather Long Title That Has To Be Cut Short Somewhere.flac", "05 Lamp.wav"].iter().enumerate() {
            self.waiting.push(Want {
                id: i as u64,
                label: name.to_string(),
                from: Origin::Disk(PathBuf::from(name)),
                model: six.clone(),
                set: self.set(),
                agreed: true,
            });
        }
    }

    /// Another tab in front (for the pictures).
    #[cfg(test)]
    pub(crate) fn tab_for_picture(&mut self, tab: &str) {
        self.tab = tab.into();
        self.home = false;
        self.surround = tab == "Stereo";
        (self.kinds, self.picks, self.model) = Default::default();
    }

    /// Whether there is a queue to list: some waiting, or several (or a
    /// failed one) finished and not cleared yet.
    fn lists_queue(&self) -> bool {
        !self.waiting.is_empty() || self.done.len() > 1 || self.done.iter().any(|d| d.result.is_err())
    }

    /// The grid, with `find` typed (for the pictures).
    #[cfg(test)]
    pub(crate) fn home_for_picture(&mut self, find: &str) {
        self.home = true;
        self.find = find.into();
    }

    /// The six-stem model with only its piano ticked (for the pictures).
    #[cfg(test)]
    pub(crate) fn picking_for_picture(&mut self) {
        self.tab = "All Stems".into();
        self.home = false;
        self.model = Some("bs-roformer-sw".into());
        let off = ["Bass", "Drums", "Other", "Vocals", "Guitar"].map(String::from).to_vec();
        self.stems_off.insert("bs-roformer-sw".into(), off);
    }

    /// Piano to MIDI picked in its section (for the pictures).
    #[cfg(test)]
    pub(crate) fn notes_for_picture(&mut self) {
        self.tab_for_picture("Piano");
        self.model = Some("transkun".into());
    }

    fn set(&self) -> Set {
        Set {
            gpu: self.gpu,
            overlap: self.overlap,
            cutoff: self.cutoff,
            steps: self.steps,
            parts: self.parts,
        }
    }

    /// Anything under way, downloads too (the window keeps repainting).
    pub fn active(&self) -> bool {
        self.busy() || self.load.is_some() || !self.loads.is_empty()
    }

    /// `m` is downloading, or about to.
    fn loading(&self, m: &Model) -> bool {
        let is = |s: &Step| matches!(s, Step::DownloadModel(x) if x.id == m.id);
        self.load.as_ref().is_some_and(|l| is(&l.step)) || self.loads.iter().any(is)
    }

    /// Downloads what is missing, once.
    fn fetch(&mut self, models: Vec<Model>) {
        for m in models {
            if !self.loading(&m) {
                self.loads.push(Step::DownloadModel(m));
            }
        }
    }

    /// How many files are being separated or waiting to be.
    pub fn unfinished(&self) -> usize {
        usize::from(self.job.is_some()) + self.waiting.len()
    }

    /// Stops everything (AudiForm 2 is closing).
    pub fn cancel_all(&mut self) {
        self.waiting.clear();
        self.queue.clear();
        self.loads.clear();
        self.ask = None;
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(l) = &self.load {
            l.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// A separation is running or waiting to.
    pub fn busy(&self) -> bool {
        self.job.is_some() || !self.waiting.is_empty()
    }

    /// Asks `ask`; tracks being offered wait for their answer until later.
    fn put(&mut self, ask: Ask) {
        if let Some(old @ (Ask::AddTracks { .. } | Ask::AddNotes { .. })) = self.ask.replace(ask) {
            self.offers.insert(0, old);
        }
    }

    fn refresh(&mut self) {
        self.installed = None;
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
        .map(|(stem, path)| {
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
                channels: if stem == sep::SURROUND { 6 } else { src.channels.max(1) },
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

/// Puts the notes of a transcription (`imp`, its times those of the whole
/// source) on new MIDI tracks: one under each track holding some of
/// `clips` of `source_media`, with a MIDI clip under each of them that
/// sounds where it does, or without any, one track at the session's start.
/// The clips keep their own speed, as the audio does, so a tempo change
/// doesn't pull the two apart. Returns the clips made.
pub fn add_note_tracks(
    s: &mut Session,
    clips: &[ClipId],
    source_media: Option<MediaId>,
    imp: &af2_interop::smf::SmfImport,
) -> Vec<ClipId> {
    use af2_core::midi::{ClipTiming, ControlEvent, MidiClip, MidiNote, SUSTAIN};
    let Some(heard) = imp.tracks.first() else { return Vec::new() };
    let secs = |beats: f64| imp.tempo.secs(beats);
    // A stretch of the source (from, to) at `start`, `ratio` times as long.
    let make = |s: &mut Session, name: &str, start: f64, (from, to): (f64, f64), ratio: f64, reversed: bool| {
        let first = s.tempo.beats(start);
        let bpm = s.tempo.bpm_at(first);
        let beat = |t: f64| {
            let t = t.clamp(from, to);
            (if reversed { to - t } else { t - from }) * ratio * bpm / 60.0
        };
        let mut c = MidiClip::new(s.alloc_id(), name, first, (to - from) * ratio * bpm / 60.0);
        c.timing = ClipTiming::KeepSpeed { bpm };
        for n in &heard.notes {
            let (a, b) = (beat(secs(n.start)), beat(secs(n.start + n.length)));
            let (a, b) = (a.min(b), a.max(b));
            // (Those cut away with the audio, or all but, aren't there.)
            if (b - a) * 60.0 / bpm > 0.01 {
                c.notes.push(MidiNote { start: a, length: b - a, ..*n });
            }
        }
        c.notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
        for pedal in [SUSTAIN, 67] {
            let mut down = None;
            for e in heard.pedals().filter(|e| e.controller == pedal) {
                match (e.value >= 0.5, down) {
                    (true, None) => down = Some(e.at),
                    (false, Some(d)) => {
                        down = None;
                        let (a, b) = (beat(secs(d)), beat(secs(e.at)));
                        if a != b {
                            let at = |at, value| ControlEvent { at, controller: pedal, value, channel: 0 };
                            c.controls.extend([at(a.min(b), 1.0), at(a.max(b), 0.0)]);
                        }
                    }
                    _ => {}
                }
            }
        }
        c.controls.sort_by(|a, b| a.at.total_cmp(&b.at));
        c
    };
    let mut tracks: Vec<usize> = clips.iter().filter_map(|&id| s.find_clip(id).map(|(ti, _)| ti)).collect();
    tracks.sort_unstable();
    tracks.dedup();
    let mut made = Vec::new();
    // Bottom first, so the ones above keep their places.
    for &ti in tracks.iter().rev() {
        let (name, color) = (s.tracks[ti].name.clone(), s.tracks[ti].color);
        let picked: Vec<_> = s.tracks[ti]
            .clips
            .iter()
            .filter(|c| clips.contains(&c.id) && Some(c.media) == source_media)
            .cloned()
            .collect();
        let new: Vec<MidiClip> = picked
            .iter()
            .map(|c| {
                let span = (c.offset, c.offset + c.source_len());
                let mut m = make(s, &c.name, c.start, span, c.props.stretch.applied_ratio(), c.props.reversed);
                m.pitch = c.props.stretch.applied_pitch();
                m.muted = c.muted;
                m
            })
            .collect();
        if new.is_empty() {
            continue;
        }
        made.extend(new.iter().map(|c| c.id));
        s.add_track_of(af2_core::TrackKind::Midi);
        if let Some(mut t) = s.tracks.pop() {
            t.name = format!("{name} {}", heard.name);
            t.color = color;
            t.midi = new;
            s.tracks.insert(ti + 1, t);
        }
    }
    if clips.is_empty() {
        let end = heard.notes.iter().map(|n| n.start + n.length).chain(heard.pedals().map(|e| e.at));
        let end = secs(end.fold(0.0, f64::max));
        let c = make(s, &heard.name, 0.0, (0.0, end + 0.01), 1.0, false);
        made.push(c.id);
        let id = s.add_track_of(af2_core::TrackKind::Midi);
        if let Some(t) = s.track_mut(id) {
            t.name = heard.name.clone();
            t.midi.push(c);
        }
    }
    made
}

// ------------------------------------------------------------- jobs

fn background(shared: &Shared, f: impl FnOnce() -> Result<(), String> + Send + 'static) {
    let p = shared.clone();
    std::thread::spawn(move || {
        // A panic ends the job with an error rather than leaving the panel
        // busy, and a lock it poisoned is still taken.
        let r = sep::catch_panic(f);
        let mut g = p.lock().unwrap_or_else(|e| e.into_inner());
        g.done = true;
        if let Err(e) = r {
            g.error = Some(e);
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
    let lane = !matches!(step, Step::Read(..) | Step::Separate(_));
    let stop = cancel.clone();
    let running = ui.job_title.clone();
    let shared = match &step {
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
        Step::Read(want, slot) => {
            ui.job_title = tr!("Reading {0}", want.label);
            let (want, slot) = (want.clone(), slot.clone());
            background(&shared, move || {
                let buf = match &want.from {
                    Origin::Open(s) => s.buf.clone(),
                    Origin::Disk(p) => Arc::new(af2_io::open_file(p)?.buf),
                };
                let hz = want.wants_cutoff().then(|| measured_cutoff(&buf));
                if cancel.load(Ordering::Relaxed) {
                    return Err(tr("Separation cancelled.").into());
                }
                if let Ok(mut s) = slot.lock() {
                    *s = Some((buf, hz));
                }
                Ok(())
            });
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
            ui.job_title = if req.set.gpu {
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
                let hz = req.set.cutoff.or_else(|| Some(measured_cutoff(&req.source.buf)));
                req.model.with_cutoff(hz)
            } else {
                req.model.clone()
            };
            let model = model.with_steps(req.set.steps).with_parts(req.set.parts);
            sep::spawn_channels(
                dirs,
                model,
                req.source.buf.clone(),
                req.source.name.clone(),
                req.source.out_dir.clone(),
                req.set.gpu,
                Some(req.set.overlap),
                cancel,
                req.source.channels.clone(),
            )
        }
    };
    if lane {
        let title = std::mem::replace(&mut ui.job_title, running);
        ui.load = Some(Load { step, title, shared, cancel: stop });
    } else {
        ui.cancel = stop;
        ui.job = Some(shared);
        ui.step = Some(step);
    }
}

/// Runs the next step, if nothing is running: the rest of the separation
/// whose turn it is, or the next one waiting.
fn next(st: &mut State) {
    loop {
        let s = &mut st.separation;
        if s.job.is_some() {
            return;
        }
        if !s.queue.is_empty() {
            let step = s.queue.remove(0);
            return start(st, step);
        }
        // (A question about the one whose turn it is holds the rest.)
        if matches!(s.ask, Some(Ask::DownloadFirst { front: true, .. })) {
            return;
        }
        if s.now.is_some() {
            // Its steps were taken away.
            ended(st, Err(tr("Cancelled").into()));
            continue;
        }
        if s.waiting.is_empty() {
            let (ok, bad) = std::mem::take(&mut s.tally);
            if ok + bad > 1 {
                let msg = if bad == 0 {
                    tr!("The queue is finished: {0} files separated.", ok)
                } else {
                    tr!("The queue is finished: {0} separated, {1} not.", ok, bad)
                };
                crate::linux_desktop::job_done(&msg);
                st.toast(msg);
            }
            return;
        }
        let Some(i) = ready(st) else { return };
        let want = st.separation.waiting.remove(i);
        launch(st, want);
    }
}

/// The first one waiting that can have its turn. One whose model is still
/// downloading lets the others go first.
fn ready(st: &mut State) -> Option<usize> {
    for i in 0..st.separation.waiting.len() {
        let w = &st.separation.waiting[i];
        // (Which of a model's versions it needs is known once it is read.)
        if !w.agreed || !w.model.variants.is_empty() {
            return Some(i);
        }
        let models = missing(st, &w.model);
        if models.is_empty() {
            return Some(i);
        }
        st.separation.fetch(models);
    }
    None
}

/// Looks after the downloads: ends the one that is through, starts the next.
fn poll_loads(st: &mut State) {
    let over = st.separation.load.as_ref().and_then(|l| {
        let g = l.shared.lock().unwrap_or_else(|e| e.into_inner());
        g.done.then(|| (g.error.clone(), g.flag))
    });
    if let Some((error, flag)) = over {
        let Some(Load { step, .. }) = st.separation.load.take() else { return };
        st.separation.refresh();
        match error {
            None => loaded(st, step, flag),
            Some(e) => {
                // Those waiting for it can't have their turn.
                let gone = e.contains("cancelled");
                let why = if gone { tr("Cancelled").to_string() } else { e.clone() };
                let waiting = std::mem::take(&mut st.separation.waiting);
                for w in waiting {
                    let models = missing(st, &w.model);
                    let stuck = w.agreed
                        && match &step {
                            Step::DownloadModel(m) => models.iter().any(|x| x.id == m.id),
                            _ => false,
                        };
                    let s = &mut st.separation;
                    if stuck {
                        // (What else it needed is asked for again by any
                        // other one that needs it.)
                        s.loads.retain(|l| match l {
                            Step::DownloadModel(m) => models.iter().all(|x| x.id != m.id),
                            _ => true,
                        });
                        s.tally.1 += 1;
                        s.done.push(Done {
                            label: w.label,
                            model: w.model.name,
                            result: Err(why.clone()),
                        });
                    } else {
                        s.waiting.push(w);
                    }
                }
                if gone {
                    st.toast(e);
                } else {
                    st.error(e);
                }
            }
        }
    }
    if st.separation.load.is_none() && !st.separation.loads.is_empty() {
        let step = st.separation.loads.remove(0);
        start(st, step);
    }
}

/// A download, check or import went well.
fn loaded(st: &mut State, step: Step, flag: bool) {
    match step {
        Step::DownloadModel(m) => {
            st.separation.stale.remove(&m.id);
            st.toast(tr!("{0} is downloaded.", m.name));
        }
        Step::CheckModel(m) => {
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
        Step::Import(m, _) => {
            st.separation.catalog = None;
            st.separation.tab = m.category.clone();
            st.separation.home = false;
            st.separation.pick(&m.category, sep::kind_name(&m), &m.id);
            st.toast(tr!("{0} is imported.", m.name));
        }
        Step::Read(..) | Step::Separate(_) => {}
    }
}

/// The separation whose turn it was is over.
fn ended(st: &mut State, result: Result<PathBuf, String>) {
    let s = &mut st.separation;
    if let Some((_, label, model)) = s.now.take() {
        match result {
            Ok(_) => s.tally.0 += 1,
            Err(_) => s.tally.1 += 1,
        }
        s.done.push(Done {
            label,
            model,
            result,
        });
    }
}

impl Want {
    /// The model has to know where this sound stops, and nobody said.
    fn wants_cutoff(&self) -> bool {
        self.set.cutoff.is_none() && (self.model.cutoff.is_some() || !self.model.variants.is_empty())
    }
}

/// The turn of `want`: straight to its steps, or read (and measured) first.
fn launch(st: &mut State, want: Want) {
    st.separation.now = Some((want.id, want.label.clone(), want.model.name.clone()));
    match &want.from {
        Origin::Open(source) if !want.wants_cutoff() => {
            let (source, set) = (source.clone(), want.set);
            prepare(st, want, source, set);
        }
        _ => st.separation.queue.push(Step::Read(want, ReadSlot::default())),
    }
}

/// Queues what `want` still needs, then itself.
fn prepare(st: &mut State, mut want: Want, source: Source, set: Set) {
    // A model trained in versions for different cutoffs: the one for this
    // recording (the user's cutoff, or where its sound is measured to stop).
    if !want.model.variants.is_empty() {
        let catalog = st.separation.catalog.clone().unwrap_or_default();
        want.model = sep::pick_variant(&catalog, &want.model, set.cutoff);
        want.model.variants.clear();
        want.set = set;
    }
    want.from = Origin::Open(source.clone());
    let mut source = source;
    // (Notes are a file to take elsewhere, never opened as one: they stay.)
    if !st.separation.keep_beside && !want.model.makes_midi() {
        source.out_dir = crate::ai_results::dir();
    }
    let models = missing(st, &want.model);
    if !models.is_empty() && !want.agreed {
        let wants = vec![want];
        return st.separation.put(Ask::DownloadFirst { wants, front: true });
    }
    if !models.is_empty() {
        // Back in the line until that is here.
        st.separation.fetch(models);
        st.separation.now = None;
        st.separation.waiting.insert(0, want);
        return;
    }
    let q = &mut st.separation.queue;
    q.push(Step::Separate(Request {
        model: want.model,
        source,
        set,
    }));
}

/// The models to download before `m` can run: itself, the drum kit
/// splitter it runs afterwards.
fn missing(st: &State, m: &Model) -> Vec<Model> {
    if m.plugin().is_some() {
        return Vec::new();
    }
    std::iter::once(m)
        .chain(m.then_drums.as_deref())
        .chain(m.surrounds_by.as_deref())
        .filter(|m| st.sep_dirs.model(m).is_none())
        .cloned()
        .collect()
}

/// Picks up a finished job. Called every frame (from `State::tick`), so a
/// job finishes even while the panel is behind another tab.
pub fn poll(st: &mut State) {
    poll_loads(st);
    let Some(job) = st.separation.job.clone() else {
        return next(st);
    };
    let (error, outputs, notes, over_db) = {
        let g = job.lock().unwrap_or_else(|e| e.into_inner());
        if !g.done {
            return;
        }
        (
            g.error.clone(),
            g.outputs.clone(),
            g.notes.clone(),
            g.over_db,
        )
    };
    st.separation.job = None;
    let step = st.separation.step.take();
    st.separation.refresh();
    match (step, error) {
        (_, Some(e)) => {
            st.separation.queue.clear();
            if e.contains("cancelled") {
                ended(st, Err(tr("Cancelled").into()));
                st.toast(e);
            } else {
                ended(st, Err(e.clone()));
                st.error(e);
            }
        }
        (Some(Step::Read(want, slot)), None) => {
            let read = slot.lock().ok().and_then(|mut s| s.take());
            if let Some((buf, hz)) = read {
                let mut set = want.set;
                set.cutoff = set.cutoff.or(hz);
                let source = match &want.from {
                    Origin::Open(s) => s.clone(),
                    Origin::Disk(p) => disk_source(p, buf),
                };
                prepare(st, want, source, set);
            }
        }
        (Some(Step::Separate(req)), None) => finished(st, req, outputs, &notes, over_db),
        (_, None) => {}
    }
    next(st);
}

fn finished(st: &mut State, req: Request, outputs: Vec<(String, PathBuf)>, notes: &[String], over_db: f32) {
    // One of several: its results come in quietly, not to the front.
    let several = !st.separation.waiting.is_empty() || st.separation.tally != (0, 0);
    let first = outputs.first().map(|(_, p)| p);
    ended(st, Ok(first.unwrap_or(&req.source.out_dir).clone()));
    if outputs.is_empty() {
        return;
    }
    if req.model.makes_midi() {
        let (_, path) = outputs[0].clone();
        let msg = tr!("Wrote the notes of {0} to {1}.", req.source.label, path.display());
        if !several {
            crate::linux_desktop::job_done(&msg);
        }
        st.toast(msg);
        if !several || !req.source.clips.is_empty() {
            st.separation.offers.push(Ask::AddNotes { clips: req.source.clips, media: req.source.media, path });
        }
        return;
    }
    for (_, p) in &outputs {
        if several {
            st.load_quietly(p.clone());
        } else {
            st.load_file(p.clone(), None);
        }
    }
    let names: Vec<&str> = outputs.iter().map(|(n, _)| n.as_str()).collect();
    let names = names.join(", ");
    let mut msg = tr!("Separated {0} into {1}; the results are in the Files panel.", req.source.label, names);
    for n in notes {
        msg.push(' ');
        msg.push_str(n);
    }
    // A de-limited song: played or saved as it is, its peaks clip again.
    if over_db >= 1.0 {
        msg.push(' ');
        msg.push_str(&tr!("It peaks {0} dB over full scale (kept as a float WAV): turn it down by that much, or it clips when played or saved in 16 or 24 bits.", format!("{over_db:.1}")));
    }
    if !several {
        crate::linux_desktop::job_done(&msg);
    }
    st.toast(msg);
    if let (false, Some(media)) = (req.source.clips.is_empty(), req.source.media) {
        st.separation.offers.push(Ask::AddTracks {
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

fn add_notes(st: &mut State, clips: &[ClipId], media: Option<MediaId>, path: &std::path::Path) {
    let imp = match std::fs::read(path)
        .map_err(|e| format!("Could not open {}: {e}", path.display()))
        .and_then(|b| af2_interop::smf::read(&b))
    {
        Ok(i) => i,
        Err(e) => return st.error(e),
    };
    let before = st.session.clone();
    let made = add_note_tracks(&mut st.session, clips, media, &imp);
    let Some(&first) = made.first() else { return };
    st.commit_session("Add Transcribed Notes", before);
    st.mode = Mode::Multitrack;
    st.selected_clip = Some(first);
    st.piano_clip = Some(first);
    st.want_piano = true;
}

/// Separate pressed, for what is in front.
fn separate(st: &mut State, model: Model) {
    if let Some(s) = source(st) {
        add(st, vec![(s.label.clone(), Origin::Open(s))], &model);
    }
}

/// The whole of each of the open files `ids`.
fn separate_docs(st: &mut State, ids: &[crate::state::DocId], model: &Model) {
    let all = ids
        .iter()
        .filter_map(|id| st.doc_by_id(*id))
        .map(|d| {
            let s = Source {
                label: d.name.clone(),
                name: base_name(&d.name),
                buf: d.buf.clone(),
                out_dir: beside(d.path.as_deref()),
                clips: Vec::new(),
                media: None,
                channels: sep::Channels {
                    mask: d.speaker_mask(),
                    enabled: vec![true; d.buf.num_channels()],
                },
            };
            (s.label.clone(), Origin::Open(s))
        })
        .collect();
    add(st, all, model);
}

/// Files from disk: they are read one at a time, when their turn comes,
/// and never opened themselves.
fn separate_paths(st: &mut State, paths: Vec<PathBuf>, model: &Model) {
    let all = paths
        .into_iter()
        .map(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string());
            (name.unwrap_or_default(), Origin::Disk(p))
        })
        .collect();
    add(st, all, model);
}

/// The `Separated` folder beside `path`.
fn beside(path: Option<&std::path::Path>) -> PathBuf {
    path.and_then(|p| p.parent())
        .map(|p| p.join("Separated"))
        .unwrap_or_else(|| data_dir().join("Separated"))
}

fn disk_source(p: &std::path::Path, buf: Arc<AudioBuffer>) -> Source {
    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    Source {
        name: base_name(&name),
        label: name,
        buf,
        out_dir: beside(Some(p)),
        clips: Vec::new(),
        media: None,
        channels: sep::Channels::default(),
    }
}

/// Puts separations at the end of the queue (the first starts at once when
/// nothing is running), asking first to download what they need.
fn add(st: &mut State, all: Vec<(String, Origin)>, model: &Model) {
    if all.is_empty() {
        return;
    }
    let ui = &st.separation;
    let model = ui.picked(model);
    // The drum kit splitter afterwards, when asked for and the model
    // gives a Drums stem.
    let drums = (ui.split_drums && model.has_drums_stem())
        .then(|| {
            let c = ui.catalog.as_ref()?;
            c.iter().find(|m| m.id == sep::DRUM_SPLITTER).cloned()
        })
        .flatten();
    let model = model.with_drum_split(drums);
    if model.plugin().is_some() && crate::voice_denoise::installed().is_none() {
        // Runs on the Voice Denoise plug-in: installing it is the download.
        crate::voice_denoise::ask();
        return;
    }
    let models = missing(st, &model);
    let set = st.separation.set();
    let mut wants = Vec::new();
    for (label, from) in all {
        let id = st.separation.next_id;
        st.separation.next_id += 1;
        wants.push(Want {
            id,
            label,
            from,
            model: model.clone(),
            set,
            agreed: false,
        });
    }
    // (Which of a model's versions a file needs is known once it is read.)
    if model.variants.is_empty() && !models.is_empty() {
        st.separation.put(Ask::DownloadFirst {
            wants,
            front: false,
        });
        return;
    }
    if !st.separation.busy() && st.separation.now.is_none() {
        st.separation.done.clear();
    }
    st.separation.waiting.extend(wants);
    next(st);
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
    let busy = st.separation.busy();
    // (Files in use, or being written, are left alone.)
    let active = st.separation.active();
    let dirs = st.sep_dirs.clone();
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    let tab = st.separation.tab.clone();
    let groups = sep::groups(&catalog, &tab);
    let kind = st.separation.kind_in(&tab, &groups);
    // What each kind's list stands at, before a new pick this frame.
    let shown: Vec<Option<&Model>> = groups.iter().map(|g| st.separation.shown(&tab, g)).collect();
    let model = groups.iter().position(|g| Some(g.kind) == kind).and_then(|i| shown[i]).cloned();
    // (The settings below ask it what the model can do.)
    st.separation.model = model.as_ref().map(|m| m.id.clone());
    let mut action: Option<Action> = None;

    // ---- Footer: the job and the queue, and inside a section Separate.
    let home = st.separation.home;
    let under_way = st.separation.load.is_some() || st.separation.job.is_some() || st.separation.lists_queue();
    if !home || under_way {
        egui::TopBottomPanel::bottom("separation_footer")
            .frame(
                egui::Frame::none()
                    .fill(c(th.panel_raised))
                    .stroke(Stroke::new(1.0_f32, c(th.border)))
                    .inner_margin(8.0),
            )
            .show_inside(ui, |ui| {
                if let Some(l) = &st.separation.load {
                    let after = st.separation.loads.len();
                    let title = if after > 0 {
                        format!("{} ({})", l.title, tr!("{0} more after it", after))
                    } else {
                        l.title.clone()
                    };
                    job_bar(ui, &th, &title, &l.shared, &l.cancel, |_| {});
                }
                if let Some(job) = st.separation.job.clone() {
                    let more = !st.separation.waiting.is_empty();
                    let mut all = false;
                    let cancel = st.separation.cancel.clone();
                    job_bar(ui, &th, &st.separation.job_title, &job, &cancel, |ui| {
                        all = more
                            && ui
                                .button(tr("Cancel All"))
                                .on_hover_text(tr("The ones waiting too"))
                                .clicked();
                    });
                    if all {
                        st.separation.waiting.clear();
                        cancel.store(true, Ordering::Relaxed);
                    }
                    if cancel.load(Ordering::Relaxed) {
                        st.separation.queue.clear();
                    }
                }
                queue_list(ui, st, &th);
                let unsaved = crate::ai_results::unsaved(st).len();
                if unsaved > 0 {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(tr("Save Results…"))
                            .on_hover_text(tr("Saves every result not saved yet to a folder you choose"))
                            .clicked()
                        {
                            action = Some(Box::new(|st| {
                                crate::ai_results::save_all(st);
                            }));
                        }
                        ui.label(dim(&tr!("{0} unsaved results, deleted when AudiForm 2 closes.", unsaved)));
                    });
                }
                if !home {
                    let src = describe(st);
                    let native = model.as_ref().is_some_and(|m| m.native() && !m.splits());
                    let notes = model.as_ref().is_some_and(|m| m.makes_midi());
                    let in_plugin = model.as_ref().is_some_and(|m| m.plugin().is_some());
                    let none_picked = model
                        .as_ref()
                        .is_some_and(|m| st.separation.picked(m).keep.is_some_and(|k| k.is_empty()));
                    if let Some(m) = &model {
                        ui.label(dim(&tr!("Model: {0}", m.name)));
                    }
                    // Several files picked in the Files panel: all of them,
                    // in order.
                    let picked = st.files_ui.selected.clone();
                    let many = picked.len() > 1;
                    ui.label(match &src {
                        _ if many => tr!("{0} files picked in the Files panel, one after another.", picked.len()),
                        Some(s) if busy => tr!("Next: {0}.", s.label),
                        Some(s) if notes => tr!("Writes the notes of {0} to a MIDI file.", s.label),
                        Some(s) if native => tr!("Enhances {0}.", s.label),
                        Some(s) => tr!("Separates {0}.", s.label),
                        None => tr("Open a file in the Waveform editor, or select a clip or a file, to separate it.")
                            .into(),
                    });
                    ui.horizontal_wrapped(|ui| {
                        let b = egui::Button::new(
                            RichText::new(if busy {
                                tr("Add to Queue")
                            } else if notes {
                                tr("Transcribe")
                            } else if native {
                                tr("Enhance")
                            } else {
                                tr("Separate")
                            })
                                .strong()
                                .color(th.on_accent()),
                        )
                        .fill(c(th.accent));
                        if ui
                            .add_enabled((many || src.is_some()) && model.is_some() && !none_picked, b)
                            .on_hover_text(tr("Pick several files in the Files panel to run them all, one after another"))
                            .clicked()
                        {
                            if let Some(m) = model.clone() {
                                action = Some(Box::new(move |st| {
                                    if many {
                                        separate_docs(st, &picked, &m);
                                    } else {
                                        separate(st, m);
                                    }
                                }));
                            }
                        }
                        let ready = model.is_some() && !none_picked;
                        if ui
                            .add_enabled(ready, egui::Button::new(tr("Choose Files…")))
                            .on_hover_text(tr("Files on this computer, one after another with this model. The results open in the Files panel."))
                            .clicked()
                        {
                            if let Some(m) = model.clone() {
                                action = Some(Box::new(move |st| pick_paths(st, &m)));
                            }
                        }
                        if busy {
                            return;
                        }
                        ui.label(dim(if in_plugin {
                            tr("Inside AudiForm 2, on the processor. A song takes a few seconds.")
                        } else if notes {
                            tr("Inside AudiForm 2. Made for a piano playing alone: separate it from a band first. A song takes seconds on a graphics card, a minute or so on the processor.")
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
    }

    // ---- The way back, always in view above the list.
    if !home {
        egui::TopBottomPanel::top("separation_section")
            .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(6.0, 5.0)))
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button(format!("\u{2039} {}", tr("All Sections"))).clicked() {
                        st.separation.home = true;
                        st.separation.save();
                    }
                    let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                    section_icon(ui.painter(), r, &tab, c(th.accent));
                    ui.label(RichText::new(tr(&tab)).size(15.0).strong());
                });
            });
    }

    // ---- The list.
    egui::CentralPanel::default()
        .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(6.0, 4.0)))
        .show_inside(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if home {
                    sections(ui, st, &th, &catalog, &installed);
                    ui.add_space(6.0);
                    ui.label(dim(tr(CONSENT)));
                    return;
                }
                for (g, m) in groups.iter().zip(&shown) {
                    let Some(m) = *m else { continue };
                        let copies = installed.get(&m.id).cloned().unwrap_or_default();
                        let on = kind == Some(g.kind);
                        let stem = sep::stem_for(m, &tab);
                        card(ui, &th, on, |ui| {
                            if ui.radio(on, RichText::new(tr(g.kind)).strong()).clicked() {
                                st.separation.pick(&tab, g.kind, &m.id);
                            }
                            if let Some(id) = model_list(ui, st, &th, &tab, g, m, &installed) {
                                st.separation.pick(&tab, g.kind, &id);
                            }
                            ui.horizontal_wrapped(|ui| {
                                // With its stems to pick below, each has its
                                // score there.
                                if stem.is_some() || !(on && m.picks_stems()) {
                                    let score = match stem {
                                        Some(_) => score_text(m, &tab),
                                        None => sep::sdr_text(m),
                                    };
                                    ui.label(
                                        RichText::new(score)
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
                                            .add_enabled(!active, egui::Button::new(tr("Download")).small())
                                            .clicked()
                                    {
                                        action = Some(Box::new(|_| crate::voice_denoise::ask()));
                                    }
                                } else if copies.is_empty() && m.custom {
                                    ui.label(RichText::new(tr("File missing")).size(11.0).color(c(th.accent_alt)));
                                    if ui
                                        .add_enabled(!active, egui::Button::new(tr("Remove")).small())
                                        .clicked()
                                    {
                                        let m = m.clone();
                                        action = Some(Box::new(move |st| {
                                            st.separation.ask = Some(Ask::RemoveModel(m))
                                        }));
                                    }
                                } else if copies.is_empty() {
                                    let waits = st.separation.loading(m);
                                    let can = !waits;
                                    if ui
                                        .add_enabled(can, egui::Button::new(if waits { tr("Downloading") } else { tr("Download") }).small())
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
                                            .add_enabled(!active, egui::Button::new(tr("Update")).small())
                                            .clicked()
                                        {
                                            let m = m.clone();
                                            action = Some(Box::new(move |st| {
                                                st.separation.ask =
                                                    Some(Ask::Download(Step::DownloadModel(m)))
                                            }));
                                        }
                                    } else if ui
                                        .add_enabled(!active, egui::Button::new(tr("Check")).small())
                                        .on_hover_text(tr("Check the file against its published checksum; offers Update when it no longer matches"))
                                        .clicked()
                                    {
                                        let m = m.clone();
                                        action = Some(Box::new(move |st| st.separation.loads.push(Step::CheckModel(m))));
                                    }
                                    if ui
                                        .add_enabled(!active, egui::Button::new(tr("Remove")).small())
                                        .clicked()
                                    {
                                        let m = m.clone();
                                        action = Some(Box::new(move |st| {
                                            st.separation.ask = Some(Ask::RemoveModel(m))
                                        }));
                                    }
                                }
                            });
                            if m.custom && stem.is_none() {
                                ui.horizontal(|ui| {
                                    ui.label(dim(tr("Your import")));
                                    let now = (sep::tab_named(&m.category), sep::kind_name(m));
                                    if let Some((t, k)) = place_menu(ui, &catalog, tr("Move To"), now) {
                                        let id = m.id.clone();
                                        action = Some(Box::new(move |st| move_import(st, &id, t, k)));
                                    }
                                });
                            }
                            if on && m.picks_stems() && !(m.upmixes() && st.separation.surround) {
                                match stem {
                                    Some(n) => one_stem_setting(ui, st, n),
                                    None => stems_setting(ui, st, m),
                                }
                            }
                            if on && m.upmixes() {
                                surround_setting(ui, st, m.gives_speakers());
                            }
                        });
                }
                if ui
                    .add_enabled(!active, egui::Button::new(tr("Import Model…")))
                    .on_hover_text(tr("Add a Mel-Band or BS-Roformer model you have: its .ckpt file and the .yaml settings file published with it"))
                    .clicked()
                {
                    let tab = tab.clone();
                    action = Some(Box::new(move |st| pick_import(st, &tab)));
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
                        ui.label(dim(tr("A graphics card is usually many times faster. If it cannot be used, the processor is used instead.")));
                        let mut keep = st.separation.keep_beside;
                        ui.checkbox(&mut keep, tr("Save results beside the original file"))
                            .on_hover_text(tr("In a folder named Separated. Off, results stay inside AudiForm 2 until you save them, and the ones you don't are deleted when it closes."));
                        if keep != st.separation.keep_beside {
                            st.separation.keep_beside = keep;
                            st.separation.save();
                        }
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
}

/// The panel's questions, drawn whether or not it is in front (a queue can
/// need an answer while something else is).
pub fn windows(ctx: &egui::Context, st: &mut State) {
    if st.separation.ask.is_none() && !st.separation.offers.is_empty() {
        st.separation.ask = Some(st.separation.offers.remove(0));
    }
    dialogs(ctx, st);
    if st.separation.watch.is_some() {
        look_in_folder(st);
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
    import_form(ctx, st);
}

/// A job's title, Cancel, bar and status. Cancel says it was heard.
fn job_bar(
    ui: &mut egui::Ui,
    th: &crate::theme::Theme,
    title: &str,
    job: &Shared,
    cancel: &AtomicBool,
    beside: impl FnOnce(&mut egui::Ui),
) {
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    let (f, ind, status, notes) = job
        .lock()
        .map(|g| (g.fraction, g.indeterminate, g.status.clone(), g.notes.clone()))
        .unwrap_or_default();
    ui.label(RichText::new(title).color(c(th.text)));
    ui.horizontal(|ui| {
        if cancel.load(Ordering::Relaxed) {
            ui.add_enabled(false, egui::Button::new(tr("Cancelling…")));
        } else {
            if ui.button(tr("Cancel")).clicked() {
                cancel.store(true, Ordering::Relaxed);
            }
            beside(ui);
        }
        let bar = egui::ProgressBar::new(if ind { 0.0 } else { f }).fill(c(th.accent)).animate(true);
        ui.add(bar);
    });
    // (Beside the bar's words: on the bar it can't be read in most themes.)
    ui.label(dim(&if ind { status } else { format!("{:.0}%  {status}", f * 100.0) }));
    for n in &notes {
        ui.label(dim(n));
    }
    ui.add_space(4.0);
}

/// Lists the imported model `id` in another section, and goes there.
fn move_import(st: &mut State, id: &str, tab: &str, kind: &str) {
    let kept = if kind == sep::IMPORTED { "" } else { kind };
    if let Err(e) = sep::import::place(&st.sep_dirs, id, tab, kept) {
        return st.error(e);
    }
    st.separation.catalog = None;
    st.separation.tab = tab.into();
    st.separation.pick(tab, kind, id);
    st.separation.save();
}

/// The system's dialog for the files to queue.
fn pick_paths(st: &mut State, model: &Model) {
    let picked = crate::file_dialog::FileDialog::new()
        .add_filter(tr("Audio"), af2_io::EXTENSIONS)
        .set_title(tr("Files to Separate"))
        .pick_files();
    if let Some(paths) = picked {
        separate_paths(st, paths, model);
    }
}

/// What is waiting, in order, and how the ones before went.
fn queue_list(ui: &mut egui::Ui, st: &mut State, th: &crate::theme::Theme) {
    let s = &mut st.separation;
    let n = s.waiting.len();
    if !s.lists_queue() {
        return;
    }
    let small = |t: String, col| RichText::new(t).size(11.0).color(c(col));
    let mut clear = false;
    ui.horizontal(|ui| {
        let ok = s.done.iter().filter(|d| d.result.is_ok()).count();
        let mut t = tr!("Queue: {0} waiting, {1} done", n, ok);
        if s.done.len() > ok {
            t = format!("{t}, {}", tr!("{0} not separated", s.done.len() - ok));
        }
        ui.label(RichText::new(t).strong().color(c(th.text)));
        if !s.done.is_empty() {
            clear = ui
                .small_button(tr("Clear Finished"))
                .on_hover_text(tr("Takes the finished ones off this list. Their files stay."))
                .clicked();
        }
    });
    let mut change: Option<(usize, i32)> = None;
    egui::ScrollArea::vertical()
        .id_salt("separation_queue")
        .max_height(130.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let row = |ui: &mut egui::Ui, buttons: &mut dyn FnMut(&mut egui::Ui), text: RichText, tip: String| {
                let size = egui::vec2(ui.available_width(), 18.0);
                ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    buttons(ui);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(text).truncate()).on_hover_text(tip);
                    });
                });
            };
            for d in &s.done {
                let line = format!("{}  ({})", d.label, d.model);
                match &d.result {
                    Ok(file) => row(
                        ui,
                        &mut |ui| {
                            if ui.small_button(tr("Show")).on_hover_text(tr("Show it in the file manager")).clicked() {
                                crate::sessions::reveal(file);
                            }
                        },
                        small(format!("✔ {line}"), th.text_dim),
                        line.clone(),
                    ),
                    Err(e) => row(ui, &mut |_| {}, small(format!("✖ {line}: {e}"), th.text), format!("{line}
{e}")),
                }
            }
            for (i, w) in s.waiting.iter().enumerate() {
                let mut line = format!("{}. {}  ({})", i + 1, w.label, w.model.name);
                if s.loading(&w.model) {
                    line = format!("{line}: {}", tr("waits for its download"));
                }
                let tip = match &w.from {
                    Origin::Disk(p) => format!("{}
{}", p.display(), w.model.name),
                    Origin::Open(_) => line.clone(),
                };
                row(
                    ui,
                    &mut |ui| {
                        if ui.small_button("×").on_hover_text(tr("Take it out of the queue")).clicked() {
                            change = Some((i, 0));
                        }
                        if ui.add_enabled(i + 1 < n, egui::Button::new("⏷").small()).on_hover_text(tr("Later")).clicked() {
                            change = Some((i, 1));
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("⏶").small()).on_hover_text(tr("Sooner")).clicked() {
                            change = Some((i, -1));
                        }
                    },
                    small(line, th.text),
                    tip,
                );
            }
        });
    match change {
        Some((i, 0)) => {
            s.waiting.remove(i);
        }
        Some((i, by)) => s.waiting.swap(i, i.saturating_add_signed(by as isize).min(n - 1)),
        None => {}
    }
    if clear {
        s.done.clear();
    }
    if !s.home {
        ui.separator();
    }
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
    open_import(st, ckpt, yaml, tab);
}

/// The files in the models folder that may be a model's (none if it can't
/// be read).
fn folder_files(st: &State) -> Vec<PathBuf> {
    std::fs::read_dir(st.sep_dirs.own.join("models"))
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect())
        .unwrap_or_default()
}

/// The grid's Import Model: opens the models folder, and from then on a
/// model put in it is offered for import.
fn open_models_folder(st: &mut State) {
    let dir = st.sep_dirs.own.join("models");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return st.error(format!("{}: {e}", dir.display()));
    }
    watch_folder(st);
    crate::sessions::reveal_dir(&dir);
}

fn watch_folder(st: &mut State) {
    let now = std::time::Instant::now();
    match &mut st.separation.watch {
        Some(w) => w.since = now,
        None => {
            let known = folder_files(st).into_iter().collect();
            st.separation.watch =
                Some(Watch { known, sizes: HashMap::new(), told: HashSet::new(), looked: now, since: now });
        }
    }
}

/// Once a second: a model that has been put in the models folder, and has
/// stopped growing, gets the Import Model form.
fn look_in_folder(st: &mut State) {
    let Some(w) = &st.separation.watch else { return };
    if w.since.elapsed().as_secs() > 30 * 60 {
        st.separation.watch = None;
        return;
    }
    // (Our own downloads and imports write there too.)
    if w.looked.elapsed().as_millis() < 900 || st.separation.importing.is_some() || st.separation.active() {
        return;
    }
    let is = |p: &PathBuf, all: &[&str]| {
        p.extension().is_some_and(|e| all.iter().any(|x| e.eq_ignore_ascii_case(x)))
    };
    let files = folder_files(st);
    let ours: HashSet<String> = sep::catalog(&st.sep_dirs).into_iter().map(|m| m.id).collect();
    let Some(w) = &mut st.separation.watch else { return };
    w.looked = std::time::Instant::now();
    let new: Vec<PathBuf> = files.into_iter().filter(|p| !w.known.contains(p)).collect();
    let yamls: Vec<&PathBuf> = new.iter().filter(|p| is(p, &["yaml", "yml"])).collect();
    let (mut found, mut lacking) = (None, None);
    for p in new.iter().filter(|p| is(p, &["ckpt", "pth", "pt"])) {
        if p.file_stem().is_some_and(|s| ours.contains(&*s.to_string_lossy())) {
            w.known.insert(p.clone());
            continue;
        }
        let size = std::fs::metadata(p).map_or(0, |m| m.len());
        if w.sizes.insert(p.clone(), size) != Some(size) || size == 0 {
            continue;
        }
        let named = ["yaml", "yml"].iter().map(|e| p.with_extension(e)).find(|y| y.is_file());
        match named.or_else(|| (yamls.len() == 1).then(|| yamls[0].clone())) {
            Some(y) => {
                w.known.extend([p.clone(), y.clone()]);
                found = Some((p.clone(), y));
                break;
            }
            None if w.told.insert(p.clone()) => lacking = p.file_name().map(|n| n.to_string_lossy().into_owned()),
            None => {}
        }
    }
    if let Some((ckpt, yaml)) = found {
        let tab = st.separation.tab.clone();
        open_import(st, ckpt, yaml, &tab);
    } else if let Some(name) = lacking {
        st.toast(tr!("{0} also needs its .yaml settings file in the models folder, with the same name.", name));
    }
}

/// Reads a model's settings file and opens the form for it.
fn open_import(st: &mut State, ckpt: PathBuf, yaml: PathBuf, tab: &str) {
    let text = match std::fs::read_to_string(&yaml) {
        Ok(t) => t,
        Err(e) => return st.error(format!("{}: {e}", yaml.display())),
    };
    match sep::import::read_config(&text) {
        Ok(draft) => {
            let name = ckpt.file_stem().map(|s| s.to_string_lossy().replace('_', " ")).unwrap_or_default();
            // Where it likely belongs; else the section it is added from.
            let catalog = st.separation.catalog.clone().unwrap_or_else(|| sep::catalog(&st.sep_dirs));
            let (category, kind) = sep::place_for(&catalog, &draft.outputs(), &name).unwrap_or((sep::tab_named(tab), sep::IMPORTED));
            st.separation.importing = Some(ImportForm {
                outputs: draft.outputs(),
                ckpt,
                yaml,
                draft,
                name,
                category: category.into(),
                kind: kind.into(),
                parts_splitter: false,
            });
        }
        Err(e) => st.error(e),
    }
}

/// A menu of the sections, and in each the kinds of model it lists, to
/// pick where an imported model goes.
fn place_menu(ui: &mut egui::Ui, catalog: &[Model], text: &str, now: (&str, &str)) -> Option<(&'static str, &'static str)> {
    let mut picked = None;
    ui.menu_button(text, |ui| {
        for t in sep::TABS {
            ui.menu_button(tr(t), |ui| {
                for k in sep::kinds_in(catalog, t).into_iter().chain([sep::IMPORTED]) {
                    if ui.selectable_label(now == (t, k), tr(k)).clicked() {
                        picked = Some((t, k));
                        ui.close_menu();
                    }
                }
            });
        }
    });
    picked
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
                ui.label(tr("Section"));
                let catalog = st.separation.catalog.as_deref().unwrap_or_default();
                let now = format!("{} \u{203a} {}", tr(&f.category), tr(&f.kind));
                if let Some((t, k)) = place_menu(ui, catalog, &now, (&f.category, &f.kind)) {
                    (f.category, f.kind) = (t.into(), k.into());
                }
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
            ui.label(dim(if sep::import::in_folder(&st.sep_dirs, &f.ckpt) {
                tr("The file stays in AudiForm 2's models folder under a new name; Remove deletes it.")
            } else {
                tr("The file is copied into AudiForm 2's models folder; Remove deletes the copy.")
            }));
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
            m.kind = if f.kind == sep::IMPORTED { String::new() } else { f.kind.clone() };
            m.parts_splitter = f.parts_splitter && f.draft.target.is_none() && f.outputs.len() >= 3;
            st.separation.loads.push(Step::Import(m, f.ckpt));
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

/// The score that counts in `tab`, for the lists: "11.4 dB".
fn score_text(m: &Model, tab: &str) -> String {
    match sep::score_in(m, tab) {
        Some(v) => format!("SDR {v:.2} dB"),
        None => tr("no published score").into(),
    }
}

/// The list to pick one of `g`'s models from, `now` showing; the id of one
/// picked.
#[cfg_attr(not(test), allow(unused_variables))]
fn model_list(
    ui: &mut egui::Ui,
    st: &State,
    th: &crate::theme::Theme,
    tab: &str,
    g: &sep::Group,
    now: &Model,
    installed: &HashMap<String, Vec<PathBuf>>,
) -> Option<String> {
    let mut picked = None;
    let salt = ("separation_list", tab, g.kind);
    #[cfg(test)]
    if st.separation.list_open && st.separation.kind_in(tab, std::slice::from_ref(g)) == Some(sep::KINDS[0]) {
        let id = ui.make_persistent_id(egui::Id::new(egui::Id::new(salt))).with("popup");
        ui.memory_mut(|m| m.open_popup(id));
    }
    let r = egui::ComboBox::from_id_salt(egui::Id::new(salt))
        .width(ui.available_width())
        .height(460.0)
        .truncate()
        .selected_text(&now.name)
        .show_ui(ui, |ui| {
            for (part, models) in &g.parts {
                if g.parts.len() > 1 && !part.is_empty() {
                    ui.label(RichText::new(tr(part)).size(11.0).strong().color(c(th.text_dim)));
                }
                for m in models {
                    let here = match m.plugin() {
                        Some(_) => crate::voice_denoise::installed().is_some(),
                        None => installed.get(&m.id).is_some_and(|c| !c.is_empty()),
                    };
                    let mut text = m.name.clone();
                    if let Some(v) = sep::score_in(m, tab) {
                        text += &format!("  ·  {v:.1} dB");
                    }
                    if here {
                        text += &format!("  ·  {}", tr("Downloaded"));
                    }
                    // Chosen: the text the theme's selection uses (a marker
                    // theme's paper yellow on its accent).
                    let on = m.id == now.id;
                    let col = if on { ui.visuals().selection.stroke.color } else { c(th.text) };
                    if ui.selectable_label(on, RichText::new(text).color(col)).on_hover_text(hover(m)).clicked() {
                        picked = Some(m.id.clone());
                    }
                }
            }
        });
    r.response.on_hover_text(hover(now));
    picked
}

/// Under a several-stem model in one instrument's tab: it makes that stem
/// only, and if asked the rest.
fn one_stem_setting(ui: &mut egui::Ui, st: &mut State, stem: &str) {
    let dim = c(st.theme.text_dim);
    ui.label(RichText::new(tr!("Makes only the {0} stem here. All its stems are in the All Stems section.", tr(stem))).size(11.0).color(dim));
    let mut rest = st.separation.everything_else;
    if ui.checkbox(&mut rest, tr("Also everything else, as one file")).changed() {
        st.separation.everything_else = rest;
        st.separation.save();
    }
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

/// What a stereo to 5.1 model makes: its stems as files, or a 5.1 one.
fn surround_setting(ui: &mut egui::Ui, st: &mut State, speakers: bool) {
    let dim = c(st.theme.text_dim);
    let was = (st.separation.surround, st.separation.surround_both && !speakers);
    let mut to = was;
    ui.horizontal_wrapped(|ui| {
        let parts = if speakers { tr("Separate files") } else { tr("Center and wide, as two files") };
        if ui.radio(!to.0, parts).clicked() {
            to.0 = false;
        }
        if ui.radio(to.0 && !to.1, tr("5.1 surround, as one file")).clicked() {
            to = (true, false);
        }
        if !speakers && ui.radio(to.0 && to.1, tr("5.1 surround, with Jazzpear's surrounds")).clicked() {
            to = (true, true);
        }
    });
    if to != was {
        st.separation.surround = to.0;
        if !speakers {
            st.separation.surround_both = to.1;
        }
        st.separation.save();
    }
    if to.0 {
        let how = if to.1 {
            tr("This model's center, with the surrounds and LFE of Stereo to 5.1 (Jazzpear). Both models run, so it takes longer. Played in stereo, it is the original mix again.")
        } else if speakers {
            tr("The model chooses what goes to the center, the surrounds and the LFE. Played in stereo, it is the original mix again.")
        } else {
            tr("The middle goes mostly to the center speaker, the sides to the front and softly to the surrounds. Played in stereo, it is the original mix again.")
        };
        ui.label(RichText::new(how).size(11.0).color(dim));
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

/// What a model is for, or its score. A note that is a sentence is the
/// first; the others say what a score was measured on.
fn about(m: &Model) -> String {
    let note = &m.sdr_note;
    if note.ends_with('.') {
        return note.clone();
    }
    if note.is_empty() || (m.native() && !m.splits()) || m.plugin().is_some() {
        return String::new();
    }
    match m.sdr {
        // (Some notes hold the numbers themselves.)
        Some(_) if note.contains(|c: char| c.is_ascii_digit()) => tr!("Score: {0}. Higher is better.", note),
        Some(v) => tr!("Score: {0}. Higher is better.", format!("{v:.2} ({note})")),
        None => note.clone(),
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
        about(m),
        m.page
    )
}

/// The grid of sections, or with something typed the models it finds.
fn sections(
    ui: &mut egui::Ui,
    st: &mut State,
    th: &crate::theme::Theme,
    catalog: &[Model],
    installed: &HashMap<String, Vec<PathBuf>>,
) {
    let here = |m: &Model| match m.plugin() {
        Some(_) => crate::voice_denoise::installed().is_some(),
        None => installed.get(&m.id).is_some_and(|c| !c.is_empty()),
    };
    let dim = |t: &str| RichText::new(t).size(11.0).color(c(th.text_dim));
    let mut find = st.separation.find.clone();
    ui.add(
        egui::TextEdit::singleline(&mut find)
            .hint_text(tr("Find an instrument or a model"))
            .desired_width(f32::INFINITY),
    );
    st.separation.find = find.clone();
    ui.add_space(4.0);
    if !find.trim().is_empty() {
        let mut found: Vec<&Model> = catalog.iter().filter(|m| !m.hidden && sep::matches(m, &find)).collect();
        found.sort_by_key(|m| !here(m));
        if found.is_empty() {
            found = sep::closest(catalog, &find);
            ui.label(dim(if found.is_empty() {
                tr("No model has that in its name.")
            } else {
                tr("No model for exactly that. The closest:")
            }));
        }
        for m in found {
            let mut text = format!("{}  \u{b7}  {}", m.name, tr(&m.category));
            if here(m) {
                text += &format!("  \u{b7}  {}", tr("Downloaded"));
            }
            if ui.selectable_label(false, text).on_hover_text(hover(m)).clicked() {
                let tab = sep::tab_named(&m.category);
                st.separation.tab = tab.into();
                st.separation.home = false;
                st.separation.find.clear();
                st.separation.pick(tab, sep::kind_name(m), &m.id);
            }
        }
        return;
    }
    let gap = 6.0;
    let across = ui.available_width();
    let columns = ((across + gap) / (140.0 + gap)).floor().clamp(2.0, 6.0);
    let size = egui::vec2(((across - gap * (columns - 1.0)) / columns).floor(), 54.0);
    let now = st.separation.tab.clone();
    let boxes: Vec<&str> = sep::TABS.iter().copied().chain([IMPORT]).collect();
    for row in boxes.chunks(columns as usize) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for t in row {
                let (r, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tr(t)));
                let hot = resp.hovered() || resp.has_focus();
                let edge = if hot || *t == now { th.accent } else { th.border };
                let p = ui.painter();
                p.rect(r, th.rounding, c(if hot { th.panel_raised } else { th.panel }), Stroke::new(1.0_f32, c(edge)));
                let icon = egui::Rect::from_center_size(r.left_center() + egui::vec2(24.0, 0.0), egui::vec2(28.0, 28.0));
                section_icon(p, icon, t, c(if hot { th.accent } else { th.text }));
                let p = p.with_clip_rect(r.shrink(3.0));
                let x = icon.right() + 8.0;
                p.text(egui::pos2(x, r.center().y - 8.0), egui::Align2::LEFT_CENTER, tr(t), egui::FontId::proportional(14.0), c(th.text));
                if *t == IMPORT {
                    p.text(egui::pos2(x, r.center().y + 9.0), egui::Align2::LEFT_CENTER, tr("Models folder"), egui::FontId::proportional(11.0), c(th.text_dim));
                    if resp
                        .on_hover_text(tr("Put a Mel-Band or BS-Roformer model's .ckpt file and its .yaml settings file in the folder, and AudiForm offers to add it."))
                        .clicked()
                    {
                        open_models_folder(st);
                    }
                    continue;
                }
                let groups = sep::groups(catalog, t);
                let have = groups.iter().flat_map(|g| g.models()).filter(|m| here(m)).count();
                let count = sep::count_in(catalog, t);
                let line = if have > 0 { tr!("{0} of {1} here", have, count) } else { tr!("{0} to download", count) };
                p.text(egui::pos2(x, r.center().y + 9.0), egui::Align2::LEFT_CENTER, line, egui::FontId::proportional(11.0), c(th.text_dim));
                let names: Vec<&str> = groups.iter().map(|g| tr(g.kind)).collect();
                if resp.on_hover_text(names.join("\n")).clicked() {
                    st.separation.tab = t.to_string();
                    st.separation.home = false;
                    st.separation.save();
                }
            }
        });
        ui.add_space(gap - ui.spacing().item_spacing.y.min(gap));
    }
}

/// A section's little line drawing, in `r`.
fn section_icon(p: &egui::Painter, r: egui::Rect, tab: &str, col: egui::Color32) {
    let k = r.width() / 24.0;
    let s = Stroke::new((1.5 * k).max(1.0), col);
    let at = |x: f32, y: f32| r.min + egui::vec2(x, y) * k;
    let path = |pts: &[(f32, f32)]| {
        p.add(egui::Shape::line(pts.iter().map(|q| at(q.0, q.1)).collect(), s));
    };
    let ring = |x: f32, y: f32, rad: f32| {
        p.circle_stroke(at(x, y), rad * k, s);
    };
    let dot = |x: f32, y: f32, rad: f32| {
        p.circle_filled(at(x, y), rad * k, col);
    };
    let oval = |x: f32, y: f32, w: f32, h: f32| {
        p.add(egui::Shape::ellipse_stroke(at(x, y), egui::vec2(w, h) * k, s));
    };
    let frame = |x0: f32, y0: f32, x1: f32, y1: f32| {
        p.rect_stroke(egui::Rect::from_min_max(at(x0, y0), at(x1, y1)), 1.5 * k, s);
    };
    match tab {
        // A microphone.
        "Vocals" => {
            p.rect_stroke(egui::Rect::from_min_max(at(8.5, 2.0), at(15.5, 14.0)), 3.5 * k, s);
            path(&[(5.0, 11.0), (5.6, 14.5), (8.2, 17.0), (12.0, 18.0), (15.8, 17.0), (18.4, 14.5), (19.0, 11.0)]);
            path(&[(12.0, 18.0), (12.0, 22.0)]);
            path(&[(8.0, 22.0), (16.0, 22.0)]);
        }
        // Layers.
        "All Stems" => {
            path(&[(12.0, 3.0), (21.0, 8.0), (12.0, 13.0), (3.0, 8.0), (12.0, 3.0)]);
            path(&[(3.0, 12.0), (12.0, 17.0), (21.0, 12.0)]);
            path(&[(3.0, 16.0), (12.0, 21.0), (21.0, 16.0)]);
        }
        // A drum and sticks.
        "Drums" => {
            oval(12.0, 11.0, 9.0, 3.0);
            path(&[(3.0, 11.0), (3.0, 18.0), (6.5, 20.4), (12.0, 21.0), (17.5, 20.4), (21.0, 18.0), (21.0, 11.0)]);
            path(&[(3.0, 2.0), (10.5, 9.5)]);
            path(&[(21.0, 2.0), (13.5, 9.5)]);
        }
        // A tambourine.
        "Percussion" => {
            ring(12.0, 12.0, 9.0);
            ring(12.0, 12.0, 5.5);
            for (x, y) in [(12.0, 4.7), (19.3, 12.0), (12.0, 19.3), (4.7, 12.0)] {
                dot(x, y, 1.6);
            }
        }
        // The bass clef.
        "Bass" => {
            dot(7.5, 9.0, 2.0);
            path(&[(5.6, 9.0), (6.2, 5.5), (9.0, 3.5), (12.4, 4.0), (14.6, 7.0), (14.4, 11.5), (11.8, 16.5), (6.0, 21.0)]);
            dot(18.5, 6.5, 1.4);
            dot(18.5, 11.5, 1.4);
        }
        // A guitar.
        "Guitar" => {
            ring(8.0, 16.0, 5.5);
            ring(8.0, 16.0, 1.6);
            path(&[(11.8, 12.2), (19.0, 5.0)]);
            path(&[(17.0, 3.0), (21.0, 7.0)]);
        }
        // Keys.
        "Piano" => {
            frame(2.5, 5.0, 21.5, 19.0);
            for x in [8.8, 15.2] {
                path(&[(x, 13.0), (x, 19.0)]);
                p.rect_filled(egui::Rect::from_min_max(at(x - 1.7, 5.0), at(x + 1.7, 13.0)), 0.0, col);
            }
        }
        // Two manuals on a stand.
        "Keys" => {
            frame(4.0, 4.0, 20.0, 8.5);
            frame(2.5, 11.0, 21.5, 15.5);
            for i in 1..4 {
                let x = 4.0 + 4.0 * i as f32;
                path(&[(x, 4.0), (x, 8.5)]);
                path(&[(x, 11.0), (x, 15.5)]);
            }
            path(&[(6.0, 15.5), (6.0, 21.0)]);
            path(&[(18.0, 15.5), (18.0, 21.0)]);
        }
        // A sawtooth.
        "Synth" => path(&[(2.0, 17.0), (9.0, 6.0), (9.0, 17.0), (16.0, 6.0), (16.0, 17.0), (22.0, 7.5)]),
        // A violin and its bow.
        "Strings" => {
            ring(9.0, 17.0, 4.5);
            ring(9.0, 10.5, 3.2);
            path(&[(9.0, 14.0), (9.0, 2.0)]);
            path(&[(7.0, 3.5), (11.0, 3.5)]);
            path(&[(20.0, 2.0), (15.0, 22.0)]);
        }
        // A harp.
        "Plucked" => {
            path(&[(5.0, 3.0), (5.0, 21.0), (17.0, 21.0), (20.0, 8.0), (15.0, 9.5), (10.0, 6.0), (5.0, 3.0)]);
            path(&[(9.0, 6.0), (9.0, 21.0)]);
            path(&[(13.0, 8.7), (13.0, 21.0)]);
        }
        // A trumpet.
        "Wind" => {
            path(&[(2.0, 9.0), (16.0, 9.0), (21.5, 4.5), (21.5, 13.5), (16.0, 9.0)]);
            p.rect_stroke(egui::Rect::from_min_max(at(6.0, 9.0), at(14.5, 16.5)), 3.0 * k, s);
            for x in [8.0, 10.3, 12.6] {
                path(&[(x, 9.0), (x, 5.5)]);
            }
        }
        // A spark.
        "Enhancement" => {
            path(&[(10.0, 4.0), (12.0, 11.0), (19.0, 13.0), (12.0, 15.0), (10.0, 22.0), (8.0, 15.0), (1.5, 13.0), (8.0, 11.0), (10.0, 4.0)]);
            path(&[(19.0, 2.0), (19.0, 8.0)]);
            path(&[(16.0, 5.0), (22.0, 5.0)]);
        }
        // An arrow into a tray.
        IMPORT => {
            path(&[(12.0, 3.0), (12.0, 15.0)]);
            path(&[(7.0, 10.0), (12.0, 15.0), (17.0, 10.0)]);
            path(&[(3.0, 14.0), (3.0, 21.0), (21.0, 21.0), (21.0, 14.0)]);
        }
        // Two overlapping speakers' fields.
        _ => {
            ring(8.5, 12.0, 6.5);
            ring(15.5, 12.0, 6.5);
        }
    }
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

enum Answer {
    Yes,
    /// Download, and leave it at that.
    Only,
    No,
}

fn dialogs(ctx: &egui::Context, st: &mut State) {
    let Some(ask) = st.separation.ask.take() else {
        return;
    };
    let size = |b: u64| sep::size_text(b);
    let (title, text, yes, no) = match &ask {
        Ask::DownloadFirst { wants, .. } => {
            let mut models = Vec::<Model>::new();
            for w in wants {
                for m in missing(st, &w.model) {
                    if models.iter().all(|x| x.id != m.id) {
                        models.push(m);
                    }
                }
            }
            let mut parts: Vec<String> =
                models.iter().map(|m| format!("{} ({})", m.name, size(m.bytes))).collect();
            let both = match parts.pop() {
                Some(last) if !parts.is_empty() => tr!("{0} and {1}", parts.join(", "), last),
                last => last.unwrap_or_default(),
            };
            let name = wants.first().map(|w| w.model.name.clone()).unwrap_or_default();
            (
                tr("Download first?").to_string(),
                tr!(
                    "To separate with {0}, AudiForm 2 needs to download {1} into its own files, where it is kept for next time.\n\n{2}",
                    name,
                    both,
                    tr(CONSENT)
                ),
                tr("Download, Then Separate"),
                tr("Cancel"),
            )
        }
        Ask::Download(step) => {
            let what = match step {
                Step::DownloadModel(m) => format!("{} ({})", m.name, size(m.bytes)),
                _ => String::new(),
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
        Ask::AddNotes { clips, .. } => (
            tr("Add the notes to the session?").to_string(),
            if clips.is_empty() {
                tr("Put the notes on a new MIDI track in the Multitrack editor?").to_string()
            } else {
                tr("Put the notes on a new MIDI track below the clip's track, in time with it?").to_string()
            },
            tr("Add MIDI Track"),
            tr("File Only"),
        ),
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
                    answer = Some(Answer::Yes);
                }
                if matches!(ask, Ask::DownloadFirst { .. })
                    && ui
                        .button(tr("Download Only"))
                        .on_hover_text(tr("Nothing is separated afterwards"))
                        .clicked()
                {
                    answer = Some(Answer::Only);
                }
                if ui.button(no).clicked() {
                    answer = Some(Answer::No);
                }
            });
        });
    match answer {
        None => st.separation.ask = Some(ask),
        Some(Answer::No) => {}
        Some(Answer::Only) => {
            if let Ask::DownloadFirst { wants, .. } = ask {
                for w in wants {
                    let models = missing(st, &w.model);
                    st.separation.fetch(models);
                }
                poll(st);
            }
        }
        Some(Answer::Yes) => match ask {
            Ask::DownloadFirst { mut wants, front } => {
                for w in &mut wants {
                    w.agreed = true;
                }
                let s = &mut st.separation;
                // (The same for files already waiting for that model.)
                for w in &mut s.waiting {
                    w.agreed |= wants.iter().any(|x| x.model.id == w.model.id);
                }
                if front {
                    s.now = None;
                    s.waiting.splice(0..0, wants);
                } else {
                    if !s.busy() && s.now.is_none() {
                        s.done.clear();
                    }
                    s.waiting.extend(wants);
                }
                next(st);
            }
            Ask::Download(step) => {
                st.separation.loads.push(step);
                poll(st);
            }
            Ask::AddTracks {
                clips,
                media,
                outputs,
            } => add_tracks(st, &clips, media, &outputs),
            Ask::AddNotes { clips, media, path } => add_notes(st, &clips, media, &path),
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
        },
    }
}

#[cfg(test)]
mod tests {
    /// Two notes and a pedal, at the times given in seconds.
    fn heard() -> af2_interop::smf::SmfImport {
        use af2_core::midi::{ControlEvent, MidiNote, Tempo};
        let note = |pitch, start: f64, end: f64| MidiNote {
            pitch,
            start: start * 2.0,
            length: (end - start) * 2.0,
            velocity: 90,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        };
        let pedal = |at: f64, value| ControlEvent { at: at * 2.0, controller: 64, value, channel: 0 };
        af2_interop::smf::SmfImport {
            tracks: vec![af2_interop::smf::SmfTrack {
                name: "Piano notes".into(),
                channel: 0,
                notes: vec![note(60, 1.0, 2.0), note(64, 5.0, 6.0)],
                controls: vec![pedal(0.5, 1.0), pedal(5.5, 0.0)],
                program: None,
                later_programs: 0,
                bend_range: None,
            }],
            tempo: Tempo::constant(120.0, 4, 4),
            has_tempo: true,
            moved: 0,
        }
    }

    #[test]
    fn transcribed_notes_sit_under_the_clip_they_came_from() {
        let mut s = Session::new("t", 44_100, 2);
        s.tempo = af2_core::midi::Tempo::constant(93.0, 4, 4);
        let media = s.alloc_id();
        s.media.push(af2_core::session::MediaItem {
            id: media,
            name: "piano.wav".into(),
            path: None,
            duration: 10.0,
            rate: 44_100,
            channels: 2,
            ext_id: None,
        });
        let first = s.tracks[0].id;
        let id = s.add_clip(first, media, 10.0).unwrap();
        // The clip starts 1.5 s into the recording, at 10 s, at half speed.
        let c = &mut s.tracks[0].clips[0];
        (c.offset, c.length) = (1.5, 8.0);
        c.props.stretch.mode = af2_core::session::StretchMode::Live;
        c.props.stretch.ratio = 2.0;
        let made = add_note_tracks(&mut s, &[id], Some(media), &heard());
        assert_eq!((made.len(), s.tracks.len()), (1, 3));
        let t = &s.tracks[1];
        assert_eq!((t.kind, t.midi[0].id), (af2_core::TrackKind::Midi, made[0]));
        let times = |s: &Session| -> Vec<(u8, f64, f64)> {
            let c = s.tracks.iter().flat_map(|t| &t.midi).next().unwrap();
            let at = |b: f64| (c.secs_at(b, &s.tempo) * 1000.0).round() / 1000.0;
            c.notes.iter().map(|n| (n.pitch, at(n.start), at(n.start + n.length))).collect()
        };
        // The first note's start is cut away; the second is at 10 + 3.5 · 2.
        let want = [(60, 10.0, 11.0), (64, 17.0, 18.0)];
        assert_eq!(times(&s), want);
        let c = &t.midi[0];
        assert!((c.end_secs(&s.tempo) - 18.0).abs() < 1e-6);
        assert_eq!(c.controls.iter().map(|e| (c.secs_at(e.at, &s.tempo) * 100.0).round() / 100.0).collect::<Vec<_>>(), [10.0, 18.0]);
        // A tempo change later on leaves the notes with the audio.
        let bar = s.tempo.bar_at(s.tempo.beats(14.0)).0;
        let k = s.tempo.add_change(bar);
        s.tempo.changes[k].bpm = 180.0;
        assert_eq!(times(&s), want);
    }

    /// A clip of a real recording, transcribed by the real engine with the
    /// model on this computer, onto a track under it. `AF2_PIANO`: the
    /// recording; `AF2_PIANO_OUT`: where its MIDI file goes; `AF2_TEST_GPU`
    /// runs it on the card. (`-- --ignored`.)
    #[test]
    #[ignore]
    fn a_real_piano_clip_becomes_notes_under_it() {
        let path = PathBuf::from(std::env::var("AF2_PIANO").expect("AF2_PIANO"));
        let out = PathBuf::from(std::env::var("AF2_PIANO_OUT").expect("AF2_PIANO_OUT"));
        let mut st = State::new();
        st.engine = None;
        st.separation.gpu = std::env::var_os("AF2_TEST_GPU").is_some();
        let buf = af2_io::decode_file(&path).unwrap();
        let secs = buf.duration_secs();
        let doc = st.add_doc("piano.wav".into(), None, buf);
        let media = st.session.alloc_id();
        st.session.media.push(af2_core::session::MediaItem {
            id: media,
            name: "piano.wav".into(),
            path: Some(out.join("piano.wav")),
            duration: secs,
            rate: 44_100,
            channels: 2,
            ext_id: None,
        });
        st.media_docs.insert(media, doc);
        let first = st.session.tracks[0].id;
        let clip = st.session.add_clip(first, media, 3.0).unwrap();
        st.mode = Mode::Multitrack;
        st.selected_clip = Some(clip);
        let m = sep::catalog(&st.sep_dirs).into_iter().find(|m| m.id == "transkun").unwrap();
        let t = std::time::Instant::now();
        separate(&mut st, m);
        assert!(!matches!(st.separation.ask, Some(Ask::Download(_) | Ask::DownloadFirst { .. })), "the model is not on this computer");
        while st.separation.offers.is_empty() {
            assert!(t.elapsed().as_secs() < 300 && !st.toasts.iter().any(|t| t.error), "{:?}", st.toasts.last().map(|t| t.text.clone()));
            st.poll_jobs();
            poll(&mut st);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        eprintln!("transcribed {secs:.1} s in {:?}", t.elapsed());
        let Some(Ask::AddNotes { clips, media, path }) = st.separation.offers.pop() else { panic!("no notes offered") };
        assert_eq!(path.parent(), Some(out.join("Separated").as_path()));
        let docs = st.docs.len();
        add_notes(&mut st, &clips, media, &path);
        assert_eq!(st.docs.len(), docs, "the MIDI file isn't opened as sound");
        let track = &st.session.tracks[1];
        assert_eq!(track.kind, af2_core::TrackKind::Midi);
        let c = &track.midi[0];
        eprintln!("{}: {} notes, {} pedal moves, {}", track.name, c.notes.len(), c.controls.len(), path.display());
        assert!(!c.notes.is_empty() && st.piano_clip == Some(c.id));
        // The clip lies exactly under the recording's.
        assert!((c.secs_at(0.0, &st.session.tempo) - 3.0).abs() < 1e-6);
        assert!((c.end_secs(&st.session.tempo) - 3.0 - secs).abs() < 1e-6);
        st.undo();
        assert_eq!(st.session.tracks.iter().filter(|t| !t.midi.is_empty()).count(), 0);
    }

    #[test]
    fn a_file_s_notes_go_on_a_track_of_their_own() {
        let mut s = Session::new("t", 44_100, 1);
        let made = add_note_tracks(&mut s, &[], None, &heard());
        assert_eq!((made.len(), s.tracks.len()), (1, 2));
        let c = &s.tracks[1].midi[0];
        assert_eq!(c.notes.len(), 2);
        assert!((c.secs_at(c.notes[1].start, &s.tempo) - 5.0).abs() < 1e-6);
    }

    use super::*;

    #[test]
    fn only_a_score_is_called_one() {
        for m in sep::catalog(&sep::Dirs { own: std::env::temp_dir().join("af2-none"), legacy: None }) {
            let a = about(&m);
            assert_eq!(a.starts_with("Score: "), a.contains("Higher is better"), "{}: {a}", m.id);
            if a.starts_with("Score: ") {
                assert!(m.sdr.is_some() && a.contains(|c: char| c.is_ascii_digit()), "{}: {a}", m.id);
            }
            if m.sdr_note.ends_with('.') {
                assert_eq!(a, m.sdr_note);
            }
        }
    }

    /// A state with two short open files and one downloaded-looking model.
    fn two_files(tag: &str) -> (State, Vec<crate::state::DocId>, Model, PathBuf) {
        let root = std::env::temp_dir().join(format!("af2-sep-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut st = State::new();
        st.sep_dirs = sep::Dirs { own: root.join("separation"), legacy: None };
        let catalog = sep::catalog(&st.sep_dirs);
        let m = catalog.iter().find(|m| m.id == "mel-roformer-kim").unwrap().clone();
        st.separation.catalog = Some(catalog);
        let ids = ["one.wav", "two.wav"]
            .map(|n| st.add_doc(n.into(), Some(root.join(n)), AudioBuffer::new(44_100, 2, 4_410)))
            .to_vec();
        (st, ids, m, root)
    }

    /// The running job, ended as said.
    fn end(st: &mut State, error: Option<&str>) {
        st.separation.job = Some(Arc::new(Mutex::new(sep::Progress {
            done: true,
            error: error.map(String::from),
            ..Default::default()
        })));
        poll(st);
    }

    #[test]
    fn a_queue_goes_on_past_a_file_that_fails_and_one_that_is_cancelled() {
        let (mut st, ids, m, root) = two_files("queue");
        let mut all = ids.clone();
        all.extend(&ids);
        separate_docs(&mut st, &all, &m);
        // The model is missing: asked once, for all of them.
        let Some(Ask::DownloadFirst { wants, front: false }) = st.separation.ask.take() else {
            panic!("expected one download question");
        };
        assert_eq!(wants.len(), 4);
        assert!(!st.separation.busy());
        // Now a file is there (not a model: a run that starts fails at
        // once, and nothing is downloaded).
        let file = st.sep_dirs.own_model_path(&m);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"no model").unwrap();
        assert_eq!(missing(&st, &m).len(), 0);
        st.separation.waiting = wants;
        let turn = |st: &mut State| {
            assert!(matches!(st.separation.step, Some(Step::Separate(_))));
            st.separation.cancel.store(true, Ordering::Relaxed);
            st.separation.now.clone().unwrap().1
        };
        poll(&mut st);
        assert_eq!(turn(&mut st), "one.wav");
        end(&mut st, Some("broken"));
        assert_eq!(turn(&mut st), "two.wav");
        end(&mut st, Some("Separation cancelled."));
        assert_eq!(turn(&mut st), "one.wav");
        end(&mut st, None);
        assert_eq!(turn(&mut st), "two.wav");
        assert_eq!(st.separation.tally, (1, 2));
        end(&mut st, None);
        assert!(!st.separation.busy() && st.separation.now.is_none());
        let ok: Vec<bool> = st.separation.done.iter().map(|d| d.result.is_ok()).collect();
        assert_eq!(ok, [false, false, true, true]);
        assert_eq!(st.separation.tally, (0, 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_download_lets_the_others_go_first_and_takes_its_own_down_with_it() {
        let (mut st, ids, m, root) = two_files("lane");
        let other = st.separation.catalog.as_ref().unwrap().iter();
        let other = other.filter(|x| x.native() && x.variants.is_empty()).find(|x| x.id != m.id).unwrap().clone();
        let file = st.sep_dirs.own_model_path(&m);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"no model").unwrap();
        // A download under way (never a real one: it only says it is).
        let slow = Shared::default();
        st.separation.load = Some(Load {
            step: Step::DownloadModel(other.clone()),
            title: String::new(),
            shared: slow.clone(),
            cancel: Arc::default(),
        });
        separate_docs(&mut st, &ids[..1], &other);
        let Some(Ask::DownloadFirst { mut wants, .. }) = st.separation.ask.take() else { panic!() };
        wants[0].agreed = true;
        st.separation.waiting = wants;
        separate_docs(&mut st, &ids[1..], &m);
        // The one whose model is here runs, beside the download.
        assert_eq!(st.separation.now.clone().unwrap().1, "two.wav");
        assert!(st.separation.loads.is_empty(), "downloaded once");
        end(&mut st, None);
        assert!(st.separation.job.is_none() && st.separation.waiting.len() == 1);
        {
            let mut g = slow.lock().unwrap();
            g.done = true;
            g.error = Some("Download cancelled.".into());
        }
        poll(&mut st);
        assert!(!st.separation.active());
        let ok: Vec<bool> = st.separation.done.iter().map(|d| d.result.is_ok()).collect();
        assert_eq!(ok, [true, false]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Cancel at several moments of a real separation: how long until it
    /// is over, and that nothing is left behind (by hand, as below).
    #[test]
    #[ignore]
    fn a_real_cancel_is_prompt() {
        let dir = PathBuf::from(std::env::var("AF2_QUEUE_DIR").expect("AF2_QUEUE_DIR"));
        for (id, at) in [("mel-roformer-kim", 0.0), ("mel-roformer-kim", 0.3), ("mel-roformer-kim", 0.9), ("mel-roformer-kim", 9.0), ("ap-bwe", 0.2)] {
            let mut st = State::new();
            st.engine = None;
            let catalog = sep::catalog(&st.sep_dirs);
            let m = catalog.iter().find(|m| m.id == id).unwrap().clone();
            st.separation.catalog = Some(catalog);
            let out = dir.join("Separated");
            let count = || std::fs::read_dir(&out).map_or(0, |d| d.count());
            let before = count();
            // (Given, so the version already here is the one that runs.)
            st.separation.cutoff = Some(8_000.0);
            separate_paths(&mut st, vec![dir.join("long.wav")], &m);
            assert!(st.separation.ask.is_none(), "the model is not on this computer");
            let t = std::time::Instant::now();
            let mut pressed = None;
            while st.separation.busy() || st.separation.now.is_some() {
                assert!(t.elapsed().as_secs() < 120);
                poll(&mut st);
                let g = st.separation.job.as_ref().map(|j| j.lock().map(|g| (g.fraction, g.status.clone())).unwrap());
                if let (None, Some((f, s))) = (pressed, g) {
                    // (9: while the results are written.)
                    if if at > 1.0 { s.starts_with("Writing") } else { f >= at && s != "Preparing" } {
                        st.separation.cancel.store(true, Ordering::Relaxed);
                        pressed = Some(std::time::Instant::now());
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            eprintln!("{id} at {at}: over after {:?}, {:?}", pressed.map(|p| p.elapsed()), st.separation.done.last().map(|d| &d.result));
            assert_eq!(count(), before, "left files behind");
            assert!(pressed.is_some() && st.separation.done.last().unwrap().result.is_err());
        }
    }

    /// Three real files (one of them not audio) through a real model, from
    /// disk (by hand: `AF2_QUEUE_DIR=<folder>`, `-- --ignored`).
    #[test]
    #[ignore]
    fn a_real_queue_from_disk() {
        let dir = PathBuf::from(std::env::var("AF2_QUEUE_DIR").expect("AF2_QUEUE_DIR"));
        let mut st = State::new();
        st.engine = None;
        let catalog = sep::catalog(&st.sep_dirs);
        let m = catalog.iter().find(|m| m.id == "mel-roformer-kim").unwrap().clone();
        st.separation.catalog = Some(catalog);
        let front = st.add_doc("front.wav".into(), None, AudioBuffer::new(44_100, 2, 4_410));
        st.current = Some(front);
        separate_paths(&mut st, ["a.wav", "bad.wav", "b.wav"].map(|n| dir.join(n)).to_vec(), &m);
        assert!(st.separation.ask.is_none(), "the model is not on this computer");
        let t = std::time::Instant::now();
        while st.separation.busy() || st.separation.now.is_some() || !st.jobs.is_empty() {
            assert!(t.elapsed().as_secs() < 300);
            st.poll_jobs();
            poll(&mut st);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        for d in &st.separation.done {
            eprintln!("{} {:?}", d.label, d.result);
        }
        eprintln!("{:?}, {} files open", t.elapsed(), st.docs.len());
        let ok: Vec<bool> = st.separation.done.iter().map(|d| d.result.is_ok()).collect();
        assert_eq!(ok, [true, false, true]);
        assert_eq!(st.current, Some(front));
        assert!(st.docs.len() > 3);
    }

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
            Some(Ask::DownloadFirst { mut wants, front: false }) => {
                let w = wants.pop().unwrap();
                let need = missing(st, &w.model);
                assert!(wants.is_empty());
                let drums = need.iter().find(|m| m.id == sep::DRUM_SPLITTER).cloned();
                (w.clone(), need.iter().any(|m| m.id == w.model.id), drums)
            }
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
        let m = sep::import::entry(&draft, "custom-choir", "Choir", "All Stems", &outputs, "", 0);
        start(&mut st, Step::Import(m, ckpt.clone()));
        let t = std::time::Instant::now();
        while st.separation.active() && t.elapsed().as_secs() < 10 {
            poll(&mut st);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!st.separation.active());
        assert_eq!(st.separation.tab, "All Stems");
        assert_eq!(st.separation.model.as_deref(), Some("custom-choir"));
        let catalog = sep::catalog(&st.sep_dirs);
        let got = catalog.iter().find(|m| m.id == "custom-choir").unwrap().clone();
        assert_eq!(got.output_names(), vec!["Sopranos", "Alto", "Tenor", "Bass"]);
        assert_eq!(got.bytes, 7);
        let groups = sep::groups(&catalog, "All Stems");
        assert!(groups.iter().any(|g| g.kind == sep::IMPORTED && g.models().any(|m| m.id == "custom-choir")));
        assert_eq!(st.separation.kind_in("All Stems", &groups), Some(sep::IMPORTED));
        assert!(ckpt.is_file(), "the user's own file stays");
        sep::import::forget(&st.sep_dirs, &got).unwrap();
        assert!(!sep::catalog(&st.sep_dirs).iter().any(|m| m.id == "custom-choir"));
        assert!(ckpt.is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_model_put_in_the_models_folder_is_offered_once_with_its_settings() {
        let root = std::env::temp_dir().join(format!("af2-sep-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let models = root.join("separation").join("models");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("old.ckpt"), b"there before").unwrap();
        std::fs::write(models.join("old.yaml"), "x").unwrap();
        let mut st = State::new();
        st.sep_dirs = sep::Dirs { own: root.join("separation"), legacy: None };
        // A second later, as the timer would have it.
        let look = |st: &mut State| {
            if let Some(w) = &mut st.separation.watch {
                w.looked -= std::time::Duration::from_secs(1);
            }
            look_in_folder(st);
        };
        watch_folder(&mut st);
        look(&mut st);
        look(&mut st);
        assert!(st.separation.importing.is_none(), "what was there already is left alone");

        let ckpt = models.join("choir.ckpt");
        std::fs::write(&ckpt, b"wei").unwrap();
        look(&mut st);
        std::fs::write(&ckpt, b"weights").unwrap();
        std::fs::write(models.join("config_choir.yaml"), "model:\n  num_bands: 60\ntraining:\n  instruments: [vocals, other]\n  target_instrument: null\n").unwrap();
        look(&mut st);
        assert!(st.separation.importing.is_none(), "still being copied");
        look(&mut st);
        let f = st.separation.importing.take().expect("offered");
        assert_eq!((f.ckpt.clone(), f.yaml), (ckpt.clone(), models.join("config_choir.yaml")));
        look(&mut st);
        look(&mut st);
        assert!(st.separation.importing.is_none(), "asked once");

        // Imported from there it is renamed, not kept twice.
        let m = sep::import::entry(&f.draft, "custom-choir", "Choir", "Vocals", &f.outputs, "", 0);
        sep::import::import(&st.sep_dirs, &ckpt, m).unwrap();
        assert!(!ckpt.exists());
        assert_eq!(std::fs::read(models.join("custom-choir.ckpt")).unwrap(), b"weights");
        look(&mut st);
        look(&mut st);
        assert!(st.separation.importing.is_none(), "an imported one is not offered again");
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

    /// A job that panics ends (done, with an error) and the panel lets go
    /// of it, even when the panic poisoned the progress lock.
    #[test]
    fn a_job_that_panics_ends_with_an_error() {
        let shared: Shared = Arc::new(Mutex::new(sep::Progress::default()));
        let p = shared.clone();
        background(&shared, move || {
            let _g = p.lock().unwrap();
            panic!("model file truncated");
        });
        let t = std::time::Instant::now();
        while !shared.lock().unwrap_or_else(|e| e.into_inner()).done {
            assert!(t.elapsed().as_secs() < 10, "the job never ended");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let error = shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .error
            .clone();
        assert!(error.unwrap().contains("model file truncated"));
        let mut st = State::new();
        st.separation.job = Some(shared);
        poll(&mut st);
        assert!(st.separation.job.is_none(), "the panel is no longer busy");
    }

    #[test]
    fn nothing_is_added_for_unknown_media() {
        let mut s = Session::new("t", 48_000, 1);
        assert!(add_separated_tracks(&mut s, &[1], 99, &[]).is_empty());
        assert_eq!(s.tracks.len(), 1);
    }

    #[test]
    fn each_kind_keeps_its_model_and_an_instrument_s_tab_makes_that_one() {
        let mut st = State::new();
        st.sep_dirs = sep::Dirs { own: std::env::temp_dir().join("af2-none"), legacy: None };
        let all = sep::catalog(&st.sep_dirs);
        let s = &mut st.separation;
        (s.kinds, s.picks, s.model) = Default::default();
        let now = |s: &SeparationUi, tab: &str| {
            let g = sep::groups(&all, tab);
            let k = s.kind_in(tab, &g);
            let g = g.iter().find(|g| Some(g.kind) == k).unwrap();
            s.shown(tab, g).unwrap().id.clone()
        };
        // The best one until something is picked; each tab its own.
        assert_eq!(now(s, "Vocals"), "unwa-hyperace-v2-voc");
        s.pick("Enhancement", "Reverb, echo and effects", "dereverb-mel-anvuew");
        s.pick("Vocals", "Several voices", "duet-drypaintman");
        assert_eq!(now(s, "Vocals"), "duet-drypaintman");
        assert_eq!(now(s, "Enhancement"), "dereverb-mel-anvuew");
        s.pick("Vocals", "Vocals and instrumental", "mel-roformer-kim");
        assert_eq!(now(s, "Vocals"), "mel-roformer-kim");
        // The model saved before there were lists is still the one.
        (s.kinds, s.picks) = Default::default();
        s.model = Some("mel-denoise-aggressive".into());
        assert_eq!(now(s, "Enhancement"), "mel-denoise-aggressive");
        // Bass tab: only the bass, whatever is ticked in All Stems.
        let six = all.iter().find(|m| m.id == "bs-roformer-sw").unwrap();
        s.stems_off.insert(six.id.clone(), vec!["Bass".into()]);
        s.everything_else = false;
        s.tab = "Bass".into();
        assert_eq!(s.picked(six).output_names(), ["Bass"]);
        s.tab = "All Stems".into();
        assert_eq!(s.picked(six).output_names().len(), 5);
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
        let sr: Vec<Model> = serde_json::from_str(r#"[{"id": "sr", "name": "SR", "category": "Enhancement",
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
