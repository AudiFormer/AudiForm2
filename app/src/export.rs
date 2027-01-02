// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The export dialog (File > Save Audio As, Export > Multitrack Mixdown,
//! Track Stems and the 3D speaker bed) and the background jobs that write
//! the files, plus Bounce Selected Track to New Track. Settings are kept
//! per format in `export.json` in the data folder.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};

use af2_core::{AudioBuffer, Range, Session, TrackKind};
use af2_io::export::{
    self as ex, ChannelChoice, Container, LoudnessTarget, MarkerOut, Meta, Options, Report,
    SampleFormat, Tag,
};
use egui::RichText;
use serde::{Deserialize, Serialize};

use crate::i18n::{mark, tr};
use crate::state::{data_dir, DocId, Mode, State};

/// The settings one format remembers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormatPrefs {
    pub rate: Option<u32>,
    pub channels: ChannelChoice,
    pub format: SampleFormat,
    pub dither: bool,
    pub flac_level: u8,
    /// MP3 only: CBR or VBR, and the bitrate or quality.
    pub mp3: ex::mp3::Mp3Settings,
    /// AAC and Opus: the bitrate, kbps.
    pub kbps: u32,
}

impl Default for FormatPrefs {
    fn default() -> Self {
        FormatPrefs {
            rate: None,
            channels: ChannelChoice::Keep,
            format: SampleFormat::I24,
            dither: true,
            // The smallest files: every level is lossless.
            flac_level: 8,
            mp3: ex::mp3::Mp3Settings::default(),
            kbps: 192,
        }
    }
}

/// What a mixdown takes from the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MixRange {
    #[default]
    Session,
    Selection,
    SelectedClips,
}

/// The loudness option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Loudness {
    #[default]
    Off,
    Preset(usize),
    Custom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPrefs {
    pub container: Container,
    pub wav: FormatPrefs,
    pub flac: FormatPrefs,
    pub mp3: FormatPrefs,
    pub aiff: FormatPrefs,
    pub alac: FormatPrefs,
    pub aac: FormatPrefs,
    pub opus: FormatPrefs,
    pub caf: FormatPrefs,
    pub w64: FormatPrefs,
    pub au: FormatPrefs,
    pub loudness: Loudness,
    pub custom: LoudnessTarget,
    pub range: MixRange,
    pub folder: Option<PathBuf>,
    /// Folders saved or exported to lately, the latest first.
    pub recent: Vec<PathBuf>,
}

/// How many recent folders the Location list keeps.
const RECENT_FOLDERS: usize = 8;

impl Default for ExportPrefs {
    fn default() -> Self {
        ExportPrefs {
            container: Container::Flac,
            wav: FormatPrefs::default(),
            flac: FormatPrefs {
                format: SampleFormat::I16,
                ..FormatPrefs::default()
            },
            mp3: FormatPrefs {
                format: SampleFormat::I16,
                dither: false,
                ..FormatPrefs::default()
            },
            aiff: FormatPrefs::default(),
            alac: FormatPrefs {
                format: SampleFormat::I16,
                ..FormatPrefs::default()
            },
            aac: FormatPrefs {
                format: SampleFormat::I16,
                dither: false,
                kbps: 256,
                ..FormatPrefs::default()
            },
            opus: FormatPrefs {
                format: SampleFormat::I16,
                dither: false,
                kbps: 160,
                ..FormatPrefs::default()
            },
            caf: FormatPrefs::default(),
            w64: FormatPrefs::default(),
            au: FormatPrefs::default(),
            loudness: Loudness::Off,
            custom: LoudnessTarget {
                lufs: -16.0,
                true_peak_db: -1.0,
            },
            range: MixRange::Session,
            folder: None,
            recent: Vec::new(),
        }
    }
}

impl ExportPrefs {
    /// Save As and Save keep their own settings (saveas.json), apart from
    /// the exports' (export.json).
    pub(crate) fn path(save: bool) -> PathBuf {
        let name = if save { "saveas.json" } else { "export.json" };
        // Tests run side by side: each test thread keeps its own copy, so
        // one test saving never changes what another reads back.
        #[cfg(test)]
        let name = format!("{:?}-{name}", std::thread::current().id()).replace(
            |c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-',
            "",
        );
        data_dir().join(name)
    }

    fn read(save: bool) -> Option<ExportPrefs> {
        std::fs::read_to_string(Self::path(save))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    /// The settings last used, and whether there were any: Save As starts
    /// from the export settings until it has its own.
    pub fn load_for(save: bool) -> (ExportPrefs, bool) {
        match Self::read(save) {
            Some(p) => (p, true),
            None if save => (Self::read(false).unwrap_or_default(), false),
            None => (ExportPrefs::default(), false),
        }
    }

    pub fn save_for(&self, save: bool) {
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(save), s);
        }
    }

    /// `folder` used now: it goes first in the recent list.
    pub fn used_folder(&mut self, folder: &Path) {
        self.folder = Some(folder.to_path_buf());
        self.recent.retain(|f| f != folder);
        self.recent.insert(0, folder.to_path_buf());
        self.recent.truncate(RECENT_FOLDERS);
    }

    pub fn fmt(&self, c: Container) -> &FormatPrefs {
        match c {
            Container::Wav => &self.wav,
            Container::Flac => &self.flac,
            Container::Mp3 => &self.mp3,
            Container::Aiff => &self.aiff,
            Container::Alac => &self.alac,
            Container::Aac => &self.aac,
            Container::Opus => &self.opus,
            Container::Caf => &self.caf,
            Container::W64 => &self.w64,
            Container::Au => &self.au,
        }
    }

    pub fn fmt_mut(&mut self, c: Container) -> &mut FormatPrefs {
        match c {
            Container::Wav => &mut self.wav,
            Container::Flac => &mut self.flac,
            Container::Mp3 => &mut self.mp3,
            Container::Aiff => &mut self.aiff,
            Container::Alac => &mut self.alac,
            Container::Aac => &mut self.aac,
            Container::Opus => &mut self.opus,
            Container::Caf => &mut self.caf,
            Container::W64 => &mut self.w64,
            Container::Au => &mut self.au,
        }
    }

    pub fn loudness_target(&self) -> Option<LoudnessTarget> {
        match self.loudness {
            Loudness::Off => None,
            Loudness::Preset(i) => ex::LOUDNESS_PRESETS.get(i).map(|p| p.1),
            Loudness::Custom => Some(self.custom),
        }
    }

    pub fn options(&self) -> Options {
        let f = self.fmt(self.container);
        Options {
            container: self.container,
            rate: f.rate,
            channels: f.channels,
            format: f.format,
            dither: f.dither,
            flac_level: f.flac_level,
            mp3: f.mp3,
            kbps: f.kbps,
            loudness: self.loudness_target(),
            channel_mask: None,
        }
    }
}

/// What the dialog is writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    SaveDoc(DocId),
    /// The frames `.1..2` of a file, as a new file (the open one stays).
    SaveSelection(DocId, usize, usize),
    Mixdown,
    Bed,
    Stems,
}

/// What happens when a job is done.
enum Then {
    SaveDoc {
        doc: DocId,
        path: PathBuf,
        /// The file's version that is being written.
        version: u64,
    },
    Files,
    /// A mixdown: when written, it opens in the Waveform editor.
    Mixdown(PathBuf),
    Bounce {
        name: String,
        at: f64,
    },
    /// A session archive; `note` says what went in.
    Archive(PathBuf),
    /// A fast capture: `note` says what went through what.
    Captured,
    /// A mixdown into a new file in the Waveform editor (Mixdown Session to
    /// New File): `reload` is its audio, named `name`.
    NewDoc(String, Option<u32>),
}

struct Done {
    reports: Vec<Report>,
    /// What to tell the user when it's done, in place of the reports'.
    note: Option<String>,
    /// The file as written, when the editor should take it (Save As with
    /// a conversion; a bounce).
    reload: Option<AudioBuffer>,
}

/// A file (or files) being written in the background.
pub struct Job {
    label: String,
    rx: mpsc::Receiver<Result<Done, String>>,
    done: Arc<AtomicU64>,
    total: u64,
    cancel: Arc<AtomicBool>,
    then: Then,
    float: bool,
}

#[derive(Default)]
pub struct ExportUi {
    pub open: bool,
    purpose: Option<Purpose>,
    name: String,
    folder: PathBuf,
    prefs: Option<ExportPrefs>,
    /// Files that exist, waiting for "Replace".
    confirm: Option<Vec<PathBuf>>,
    pub job: Option<Job>,
    /// 3D Space: what the speaker bed export writes.
    pub bed: crate::space_export::BedOptions,
    /// 3D Space: what the mixdown and the stems write (None: stereo).
    pub mix: Option<crate::space_export::BedOptions>,
}

impl ExportUi {
    /// The speakers `purpose` writes in a session in 3D Space.
    fn speakers(&self, purpose: Purpose) -> crate::space_export::BedOptions {
        match purpose {
            Purpose::Bed => self.bed,
            _ => self.mix.unwrap_or(crate::space_export::BedOptions::STEREO),
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn stem_of(name: &str) -> String {
    Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string())
}

fn with_ext(name: &str, c: Container) -> String {
    // Only an audio extension comes off: "Song v1.2 Mixdown" keeps its
    // whole name (its ".2 Mixdown" is not an extension).
    let stem = if Container::from_path(Path::new(name)).is_some() {
        stem_of(name)
    } else {
        name.to_string()
    };
    format!("{stem}.{}", c.extension())
}

// ------------------------------------------------------------ opening

/// A long path cut in the middle to about `max` characters.
fn short_path(p: &str, max: usize) -> String {
    let n = p.chars().count();
    if n <= max {
        return p.to_string();
    }
    let keep = max.saturating_sub(1) / 2;
    let head: String = p.chars().take(keep).collect();
    let tail: String = p.chars().skip(n - keep).collect();
    format!("{head}\u{2026}{tail}")
}

/// Saving the open file (Save As, Save Selection As) rather than exporting.
fn is_save(p: Purpose) -> bool {
    matches!(p, Purpose::SaveDoc(_) | Purpose::SaveSelection(..))
}

/// Opens the dialog with the settings last used for this kind of job: the
/// last folder saved or exported to comes first, then `folder` (the file's
/// or session's own). True when there were settings to remember.
fn open_with(st: &mut State, purpose: Purpose, name: String, folder: Option<PathBuf>) -> bool {
    let (prefs, remembered) = ExportPrefs::load_for(is_save(purpose));
    let folder = prefs
        .folder
        .clone()
        .filter(|f| f.is_dir())
        .or(folder)
        .unwrap_or_else(home);
    let ui = &mut st.export;
    ui.name = with_ext(&ex::safe_file_name(&name), prefs.container);
    ui.folder = folder;
    ui.prefs = Some(prefs);
    ui.purpose = Some(purpose);
    ui.confirm = None;
    ui.open = true;
    remembered
}

/// File > Export > Multitrack Session (.sesx): a copy of the session for
/// the other editor. The session itself is not changed and stays tied to
/// its own file.
pub fn export_sesx(st: &mut State) {
    let folder = st
        .session_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .or_else(|| {
            st.sessions
                .source
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        })
        .unwrap_or_else(home);
    let name = format!("{}.sesx", ex::safe_file_name(&st.session.name));
    let Some(path) = crate::file_dialog::FileDialog::new()
        .set_title("Export Multitrack Session")
        .set_directory(&folder)
        .set_file_name(name)
        .add_filter("Multitrack session (.sesx)", &["sesx"])
        .save_file()
    else {
        return;
    };
    let path = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sesx"))
    {
        path
    } else {
        let mut p = path.into_os_string();
        p.push(".sesx");
        PathBuf::from(p)
    };
    crate::plugins::capture_all(st);
    match af2_interop::sesx_out::export(&st.session, &path) {
        Ok(report) => {
            st.toast(format!(
                "Exported {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
            if let Some(n) = report.notice() {
                st.toast(n);
            }
        }
        Err(e) => st.error(e),
    }
}

/// File > Save Audio As.
pub fn open_save_as(st: &mut State) {
    let Some(d) = st.doc() else {
        st.error(tr("Open a file in the Waveform editor first."));
        return;
    };
    let (id, name, folder) = (
        d.id,
        stem_of(&d.name),
        // (Not AudiForm 2's own folder: what is there goes on closing.)
        d.path
            .as_ref()
            .filter(|p| !crate::ai_results::holds(p))
            .and_then(|p| p.parent().map(Path::to_path_buf)),
    );
    let remembered = open_with(st, Purpose::SaveDoc(id), name, folder);
    // A file already in FLAC, WAV or MP3 keeps its format; one never saved
    // starts with the format last saved in, or else as FLAC (lossless and
    // compressed) at the depth it was made.
    let (ext, new_bits) = st.doc().map_or((None, None), |d| {
        (d.path.as_deref().and_then(Container::from_path), d.new_bits)
    });
    let unsaved = st.doc().is_some_and(|d| d.path.is_none());
    let c = ext.or((unsaved && !remembered).then_some(Container::Flac));
    if let (Some(c), Some(p)) = (c, st.export.prefs.as_mut()) {
        p.container = c;
        if c == Container::Flac && !remembered {
            if let Some(b) = new_bits {
                p.flac.format = if b == 16 {
                    SampleFormat::I16
                } else {
                    SampleFormat::I24
                };
            }
        }
        st.export.name = with_ext(&st.export.name, c);
    }
}

/// For screenshots: the open dialog set to format `c`.
pub fn shot_format(st: &mut State, c: Container) {
    if let Some(p) = st.export.prefs.as_mut() {
        p.container = c;
    }
    st.export.name = with_ext(&st.export.name, c);
}

/// File > Save Selection As (Ctrl+Alt+S): just the selected part of the
/// open file, as a new file. The open file is left as it is.
pub fn open_save_selection(st: &mut State) {
    let Some(d) = st.doc() else {
        st.error(tr("Open a file in the Waveform editor first."));
        return;
    };
    let Some(sel) = d.sel.filter(|s| s.1 - s.0 > 1e-6) else {
        st.error(tr("Select the part to save first."));
        return;
    };
    let r = d.frames_of(sel);
    let (id, name, folder) = (
        d.id,
        format!("{} part", stem_of(&d.name)),
        d.path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf)),
    );
    let ext = d.path.as_deref().and_then(Container::from_path);
    let _ = open_with(st, Purpose::SaveSelection(id, r.start, r.end), name, folder);
    if let (Some(c), Some(p)) = (ext, st.export.prefs.as_ref()) {
        if p.container != c {
            if let Some(p) = st.export.prefs.as_mut() {
                p.container = c;
            }
            st.export.name = with_ext(&st.export.name, c);
        }
    }
}

pub fn open_mixdown(st: &mut State) {
    let name = format!("{} Mixdown", st.session.name);
    let folder = st
        .session_path
        .as_ref()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let _ = open_with(st, Purpose::Mixdown, name, folder);
}

pub fn open_bed(st: &mut State) {
    let name = format!("{} Bed", st.session.name);
    let folder = st
        .session_path
        .as_ref()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let _ = open_with(st, Purpose::Bed, name, folder);
}

pub fn open_stems(st: &mut State) {
    if stem_tracks(&st.session).is_empty() {
        st.error(tr("No unmuted track has clips to export."));
        return;
    }
    let folder = st
        .session_path
        .as_ref()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let name = st.session.name.clone();
    let _ = open_with(st, Purpose::Stems, name, folder);
}

/// File > Save in the Waveform editor: writes over the file as it was
/// written: its format, its sample format (WAV's 8-bit, 16, 24 or float;
/// FLAC's depth) or MP3's mode and bitrate, read from the file itself, at
/// its rate and with its channels. A file AudiForm 2 has no writer for
/// (Ogg, AAC and the like), or one never saved, goes through Save Audio As.
pub fn save_in_place(st: &mut State) {
    if crate::edit_job::refuse(st) {
        return;
    }
    let Some(d) = st.doc() else { return };
    // (An AI result not kept yet needs a place of its own.)
    let Some(path) = d.path.clone().filter(|p| !crate::ai_results::holds(p)) else {
        open_save_as(st);
        return;
    };
    let source = af2_io::export::source::source(&path);
    let Some(c) = source
        .map(|s| s.container)
        .or_else(|| Container::from_path(&path))
    else {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_uppercase())
            .unwrap_or_default();
        st.toast(&format!(
            "AudiForm 2 can't write {ext} files yet: choose a format to save in."
        ));
        open_save_as(st);
        return;
    };
    if st.prefs.ask_before_save {
        let text = format!(
            "Save writes over {}. Write over the original audio file?",
            path.display()
        );
        let r = crate::file_dialog::ask("AudiForm 2", &text, &["Save", "Cancel"], false, true);
        if r != crate::file_dialog::Reply::Yes {
            return;
        }
    }
    let (prefs, _) = ExportPrefs::load_for(true);
    let f = prefs.fmt(c);
    let opts = Options {
        container: c,
        format: source.map_or(f.format, |s| s.format),
        dither: f.dither,
        flac_level: f.flac_level,
        mp3: source.and_then(|s| s.mp3).unwrap_or(f.mp3),
        kbps: f.kbps,
        ..Options::default()
    };
    let Some(id) = st.doc().map(|d| d.id) else {
        return;
    };
    start_save_doc(st, id, path, opts);
}

// ------------------------------------------------------------ tracks

fn has_clips(t: &af2_core::Track) -> bool {
    !t.clips.is_empty() || !t.midi.is_empty()
}

/// Tracks that become stems: unmuted, not buses, with clips.
pub fn stem_tracks(s: &Session) -> Vec<usize> {
    s.tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.mute && t.kind != TrackKind::Bus && has_clips(t))
        .map(|(i, _)| i)
        .collect()
}

/// The session with only track `ti` playing (solo ignored); buses stay
/// as they are so a track routed through one still reaches the master.
pub fn only_track(s: &Session, ti: usize) -> Session {
    let mut s = s.clone();
    for (i, t) in s.tracks.iter_mut().enumerate() {
        t.solo = false;
        if i == ti {
            t.mute = false;
        } else if t.kind != TrackKind::Bus {
            t.mute = true;
        }
    }
    s
}

/// The session with only what plays through bus `id`: the tracks feeding
/// it (and the sends into it of others), and the buses it goes on to.
pub fn only_bus(s: &Session, id: af2_core::TrackId) -> Session {
    use af2_core::TrackId;
    let mut group = crate::prerender::feeders(s, id);
    group.push(id);
    let mut after = vec![id];
    let mut k = 0;
    while k < after.len() {
        if let Some(t) = s.tracks.iter().find(|t| t.id == after[k]) {
            for b in t.output.into_iter().chain(t.sends.iter().map(|x| x.bus)) {
                if !after.contains(&b) {
                    after.push(b);
                }
            }
        }
        k += 1;
    }
    let senders: Vec<TrackId> = s
        .tracks
        .iter()
        .filter(|t| !group.contains(&t.id) && t.sends.iter().any(|x| group.contains(&x.bus)))
        .map(|t| t.id)
        .collect();
    let mut out = s.clone();
    // What keys an effect here must stay to be heard by it, silent itself.
    let keys: Vec<TrackId> = s
        .tracks
        .iter()
        .filter(|t| group.contains(&t.id) || after.contains(&t.id))
        .flat_map(|t| t.chain.iter().filter_map(|c| c.sidechain))
        .collect();
    let used = |t: TrackId| group.contains(&t) || after.contains(&t) || senders.contains(&t);
    out.tracks.retain(|t| used(t.id) || keys.contains(&t.id));
    let sink = out.add_track_of(TrackKind::Bus);
    out.track_mut(sink).expect("just made").mute = true;
    for t in &mut out.tracks {
        t.solo = false;
        if t.id == id {
            t.mute = false;
        } else if t.id == sink || after.contains(&t.id) {
            // As it is.
        } else {
            if !group.contains(&t.id) {
                t.output = Some(sink);
            }
            t.sends.retain(|x| group.contains(&x.bus));
        }
    }
    out
}

/// The session with only the selected clip(s) left, and their span.
fn only_clips(s: &Session, keep: &[af2_core::ClipId]) -> (Session, f64, f64) {
    let mut s = s.clone();
    let (mut a, mut b) = (f64::MAX, 0.0f64);
    for t in &mut s.tracks {
        t.clips.retain(|c| keep.contains(&c.id));
        t.midi.clear();
        for c in &t.clips {
            a = a.min(c.start);
            b = b.max(c.end());
        }
    }
    if a > b {
        a = 0.0;
        b = 0.0;
    }
    (s, a, b)
}

fn session_meta(s: &Session, from: f64, to: f64, title: &str) -> Meta {
    Meta {
        markers: s
            .markers
            .iter()
            .filter(|m| m.time >= from && m.time <= to)
            .map(|m| MarkerOut {
                name: m.name.clone(),
                time: m.time - from,
                length: m.length.min(to - m.time),
                chapter: m.kind == af2_core::session::MarkerKind::Chapter,
            })
            .collect(),
        tags: tags(title),
    }
}

fn tags(title: &str) -> Vec<(Tag, String)> {
    vec![
        (Tag::Title, title.to_string()),
        (Tag::Software, "AudiForm 2".to_string()),
    ]
}

/// The mix range a mixdown covers, and the session to render.
pub fn mix_source(st: &State, range: MixRange) -> (Session, f64, f64) {
    match range {
        MixRange::Selection => {
            if let Some((a, b)) = st.session_sel {
                return (st.session.clone(), a.min(b), a.max(b));
            }
        }
        MixRange::SelectedClips => {
            if let Some(c) = st.selected_clip {
                return only_clips(&st.session, &[c]);
            }
        }
        MixRange::Session => {}
    }
    (st.session.clone(), 0.0, st.session.duration())
}

/// Whether a mixdown of `range` rings on past its end: the whole session
/// (or the selected clips) lets reverb, echo and instrument tails finish,
/// as professional editors do; a time selection is exported exactly.
pub fn rings_on(st: &State, range: MixRange) -> bool {
    match range {
        MixRange::Selection => st.session_sel.is_none(),
        MixRange::SelectedClips | MixRange::Session => true,
    }
}

/// The tail a mixdown gets when it rings on.
fn tail_if(on: bool) -> Option<af2_engine::Tail> {
    on.then_some(af2_engine::Tail::MIXDOWN)
}

// ------------------------------------------------------------ jobs

/// Renders `program` from `from` to `to` into a file. Written as it
/// renders unless the options need the whole mix first. With a `tail`
/// the render goes on past `to` until the effects have rung out.
#[allow(clippy::too_many_arguments)]
fn render_to_file(
    program: af2_engine::Program,
    rate: u32,
    from: f64,
    to: f64,
    bed: bool,
    tail: Option<af2_engine::Tail>,
    path: &Path,
    opts: &Options,
    meta: &Meta,
    done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Report, String> {
    let ch = af2_engine::render_channels(&program, bed);
    let stopped = || "Cancelled.".to_string();
    if opts.needs_whole(rate) || opts.channels.count(ch) != ch {
        let mut inter = Vec::new();
        af2_engine::render_each_tail(program, rate, from, to, bed, tail, |b| {
            inter.extend_from_slice(b);
            done.fetch_add((b.len() / ch) as u64 / 2, Ordering::Relaxed);
            !cancel.load(Ordering::Relaxed)
        });
        if cancel.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let buf = AudioBuffer::from_interleaved(rate, ch, &inter);
        drop(inter);
        // The second half of the bar.
        let (from, half) = (done.load(Ordering::Relaxed), buf.frames() as f64 / 2.0);
        return ex::export_buffer_with(path, &buf, opts, meta, &mut |f| {
            done.store(from + (f * half) as u64, Ordering::Relaxed);
            !cancel.load(Ordering::Relaxed)
        });
    }
    let mut w = ex::Exporter::create(
        path,
        opts.container,
        opts.effective_format(),
        rate,
        ch,
        opts,
        meta,
    )?;
    let mut err = None;
    af2_engine::render_each_tail(program, rate, from, to, bed, tail, |b| {
        if let Err(e) = w.push(b) {
            err = Some(e);
            return false;
        }
        done.fetch_add((b.len() / ch) as u64, Ordering::Relaxed);
        !cancel.load(Ordering::Relaxed)
    });
    if let Some(e) = err {
        return Err(e);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(stopped());
    }
    let rep = w.finish()?;
    ex::readback_check(path, rep.frames, rep.channels)?;
    Ok(rep)
}

/// Where `target` is written before it takes the target's place: a hidden
/// file in the same folder (so the rename stays on one disk) that keeps
/// the extension, as the writers and the check after saving read the
/// format from it.
fn staging_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = target
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    target.with_file_name(format!(".{name}.saving-{}{ext}", std::process::id()))
}

/// The file a save to `target` replaces: a link's own file, so saving
/// through a link keeps the link.
fn real_target(target: &Path) -> PathBuf {
    let link = std::fs::symlink_metadata(target).is_ok_and(|m| m.file_type().is_symlink());
    if link {
        if let Ok(p) = std::fs::canonicalize(target) {
            return p;
        }
    }
    target.to_path_buf()
}

/// Writes `targets` through staging files beside them. `write` gets the
/// staging paths, in the same order, and writes and checks every one;
/// only then is each renamed over its target. On an error (a full disk,
/// an encoder error, a failed check, Cancel) the staging files are
/// removed and the targets are left as they were, so a failed save never
/// costs the file it was saving over. Errors name the targets.
fn write_staged<T>(
    targets: &[PathBuf],
    write: impl FnOnce(&[PathBuf]) -> Result<T, String>,
) -> Result<T, String> {
    let real: Vec<PathBuf> = targets.iter().map(|t| real_target(t)).collect();
    // A read-only file stays read-only: the rename would replace it
    // where writing into it was refused.
    for t in &real {
        if std::fs::metadata(t).is_ok_and(|m| m.permissions().readonly()) {
            return Err(format!(
                "Could not write {}: the file is read-only",
                t.display()
            ));
        }
    }
    let staged: Vec<PathBuf> = real.iter().map(|t| staging_path(t)).collect();
    let mut r = write(&staged);
    if r.is_ok() {
        for (tmp, target) in staged.iter().zip(&real) {
            // The new file keeps the old one's permissions.
            if let Ok(m) = std::fs::metadata(target) {
                let _ = std::fs::set_permissions(tmp, m.permissions());
            }
            if let Err(e) = std::fs::rename(tmp, target) {
                r = Err(format!("Could not replace {}: {e}", target.display()));
                break;
            }
        }
    }
    r.map_err(|mut e| {
        for (tmp, target) in staged.iter().zip(targets) {
            let _ = std::fs::remove_file(tmp);
            e = e.replace(&tmp.display().to_string(), &target.display().to_string());
        }
        e
    })
}

fn spawn(
    st: &mut State,
    label: String,
    total: u64,
    then: Then,
    float: bool,
    work: impl FnOnce(&AtomicU64, &AtomicBool) -> Result<Done, String> + Send + 'static,
    cleanup: Vec<PathBuf>,
) {
    let (tx, rx) = mpsc::channel();
    let done = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let (d2, c2) = (done.clone(), cancel.clone());
    std::thread::spawn(move || {
        let r = work(&d2, &c2);
        if r.is_err() {
            // A cancelled or failed export leaves no partial file. Only
            // files the job makes new are listed here: one that writes
            // over a file goes through write_staged instead.
            for p in &cleanup {
                let _ = std::fs::remove_file(p);
            }
        }
        let _ = tx.send(r);
    });
    st.export.job = Some(Job {
        label,
        rx,
        done,
        total: total.max(1),
        cancel,
        then,
        float,
    });
}

/// Mixes `program` from `from` to `to` (seconds, ringing on by `tail`)
/// into a new file in the Waveform editor named `name`, as the export job:
/// in the background, with the progress window and Cancel. Cancelled, no
/// file is added and nothing else changes.
#[allow(clippy::too_many_arguments)]
pub fn spawn_mix_to_new(
    st: &mut State,
    program: af2_engine::Program,
    rate: u32,
    from: f64,
    to: f64,
    tail: Option<af2_engine::Tail>,
    name: String,
    bed: bool,
    mask: Option<u32>,
) {
    let total = ((to - from).max(0.0) * rate as f64) as u64;
    spawn(
        st,
        format!("Mixing down {name}"),
        total,
        Then::NewDoc(name, mask),
        true,
        move |done, cancel| {
            let mut inter = Vec::new();
            let wide = program_width(&program, bed);
            let ch = af2_engine::render_each_tail(program, rate, from, to, bed, tail, |b| {
                inter.extend_from_slice(b);
                done.fetch_add((b.len() / wide) as u64, Ordering::Relaxed);
                !cancel.load(Ordering::Relaxed)
            });
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled.".into());
            }
            Ok(Done {
                note: None,
                reports: Vec::new(),
                reload: Some(AudioBuffer::from_interleaved(rate, ch, &inter)),
            })
        },
        Vec::new(),
    );
}

/// How many channels `program` renders.
fn program_width(program: &af2_engine::Program, bed: bool) -> usize {
    match program {
        af2_engine::Program::Mix(m) if bed => m.channels_out(),
        _ => 2,
    }
}

/// Runs an archive build as the export job (one at a time, with the same
/// progress window and Cancel).
pub fn spawn_archive(
    st: &mut State,
    total: u64,
    out: PathBuf,
    work: impl FnOnce(&AtomicU64, &AtomicBool) -> Result<crate::archive::Summary, String>
        + Send
        + 'static,
) {
    let name = prefs_name(&out);
    spawn(
        st,
        format!("Archiving {name}"),
        total,
        Then::Archive(out.clone()),
        false,
        move |d, c| {
            let s = work(d, c)?;
            let mut note = format!(
                "Archived to {} ({}",
                out.display(),
                ex::human_bytes(s.bytes)
            );
            if s.source_bytes > 0 {
                note.push_str(&format!(
                    ", from {} of audio",
                    ex::human_bytes(s.source_bytes)
                ));
            }
            note.push(')');
            if s.committed > 0 {
                note.push_str(&format!("; {} tracks rendered", s.committed));
            }
            if s.bounced > 0 {
                note.push_str(&format!("; {} buses bounced", s.bounced));
            }
            let _ = s.files;
            Ok(Done {
                reports: Vec::new(),
                reload: None,
                note: Some(note),
            })
        },
        Vec::new(),
    );
}

/// Writes `buf` to `path` with the bar moving and Cancel working, through
/// [`write_staged`]: a save over a file that is cancelled or fails leaves
/// that file as it was.
fn write_buffer(
    path: &Path,
    buf: &AudioBuffer,
    opts: &Options,
    meta: &Meta,
    total: u64,
    done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Report, String> {
    write_staged(&[path.to_path_buf()], |tmp| {
        let mut rep = ex::export_buffer_with(&tmp[0], buf, opts, meta, &mut |f| {
            done.store((f * total as f64) as u64, Ordering::Relaxed);
            !cancel.load(Ordering::Relaxed)
        })?;
        rep.path = path.to_path_buf();
        Ok(rep)
    })
}

fn start_save_doc(st: &mut State, id: DocId, path: PathBuf, mut opts: Options) {
    if st.export.job.is_some() {
        st.error(tr("An export is still running."));
        return;
    }
    let Some(d) = st.doc_by_id(id) else { return };
    let version = d.version;
    let buf = d.buf.clone();
    // The file's own speaker layout (5.1.2 and 7.1 both have eight
    // channels), while its channels are kept.
    if opts.channels.count(buf.num_channels()) == buf.num_channels() {
        opts.channel_mask = opts.channel_mask.or(d.speaker_mask());
    }
    let meta = Meta {
        markers: d
            .markers
            .iter()
            .map(|m| MarkerOut {
                name: m.name.clone(),
                time: m.time,
                length: m.length,
                chapter: m.kind == af2_core::session::MarkerKind::Chapter,
            })
            .collect(),
        tags: tags(&stem_of(
            &path.file_name().unwrap_or_default().to_string_lossy(),
        )),
    };
    let changes = opts.loudness.is_some()
        || opts.out_rate(buf.rate) != buf.rate
        || opts.out_channels(buf.num_channels()) != buf.num_channels();
    let total = buf.frames() as u64;
    let p2 = path.clone();
    let float = opts.effective_format() == SampleFormat::F32;
    spawn(
        st,
        format!("Saving {}", path.display()),
        total,
        Then::SaveDoc {
            doc: id,
            path: path.clone(),
            version,
        },
        float,
        move |done, cancel| {
            let rep = write_buffer(&p2, &buf, &opts, &meta, total, done, cancel)?;
            done.store(total, Ordering::Relaxed);
            let reload = if changes {
                Some(af2_io::decode_file(&p2)?)
            } else {
                None
            };
            Ok(Done {
                note: None,
                reports: vec![rep],
                reload,
            })
        },
        // `write_buffer` clears up after itself; `path` may hold an older
        // file, which stays if this one does not get done.
        Vec::new(),
    );
}

/// Save Selection As: frames `r` of file `id` written to `path`, with the
/// markers inside them; the open file and its name stay as they are.
fn start_save_part(st: &mut State, id: DocId, r: Range, path: PathBuf, mut opts: Options) {
    if st.export.job.is_some() {
        st.error(tr("An export is still running."));
        return;
    }
    let Some(d) = st.doc_by_id(id) else { return };
    if d.path.as_deref() == Some(path.as_path()) {
        st.error(tr(
            "Save Selection As will not write over the open file. Pick another name.",
        ));
        return;
    }
    let r = r.clamp(d.buf.frames());
    let buf = d.buf.slice(r);
    if opts.channels.count(buf.num_channels()) == buf.num_channels() {
        opts.channel_mask = opts.channel_mask.or(d.speaker_mask());
    }
    let rate = d.buf.rate as f64;
    let (a, b) = (r.start as f64 / rate, r.end as f64 / rate);
    let meta = Meta {
        markers: d
            .markers
            .iter()
            .filter(|m| m.time >= a && m.time < b)
            .map(|m| MarkerOut {
                name: m.name.clone(),
                time: m.time - a,
                length: m.length.min(b - m.time),
                chapter: m.kind == af2_core::session::MarkerKind::Chapter,
            })
            .collect(),
        tags: tags(&stem_of(
            &path.file_name().unwrap_or_default().to_string_lossy(),
        )),
    };
    let total = buf.frames() as u64;
    let p2 = path.clone();
    let float = opts.effective_format() == SampleFormat::F32;
    spawn(
        st,
        format!("Saving {}", path.display()),
        total,
        Then::Files,
        float,
        move |done, cancel| {
            let rep = write_buffer(&p2, &buf, &opts, &meta, total, done, cancel)?;
            done.store(total, Ordering::Relaxed);
            Ok(Done {
                note: None,
                reports: vec![rep],
                reload: None,
            })
        },
        // `write_buffer` clears up after itself; `path` may hold an older
        // file, which stays if this one does not get done.
        Vec::new(),
    );
}

/// Multitrack > Bounce Selected Track to New Track: the selected track
/// alone (its effects, fader and pan, the master) over the time
/// selection or the whole session, onto a new track.
pub fn bounce_track(st: &mut State) {
    bounce(st, true);
}

/// The selected track (or bus, with all that feeds it) alone, onto a new
/// track. In 3D Space: on every speaker (`bed`), so it plays from the same
/// speakers there, or folded to stereo.
pub fn bounce(st: &mut State, bed: bool) {
    if st.export.job.is_some() {
        st.error(tr("An export is still running."));
        return;
    }
    let Some(ti) = st
        .selected_track
        .and_then(|id| st.session.tracks.iter().position(|t| t.id == id))
    else {
        st.error(tr("Select a track to bounce."));
        return;
    };
    let bus = st.session.tracks[ti].kind == TrackKind::Bus;
    if !bus && !has_clips(&st.session.tracks[ti]) {
        st.error(tr("The selected track has no clips."));
        return;
    }
    let (from, to) = st
        .session_sel
        .map(|(a, b)| (a.min(b), a.max(b)))
        .unwrap_or((0.0, st.session.duration()));
    if to - from <= 0.0 {
        return;
    }
    let tail = tail_if(st.session_sel.is_none());
    let mut s = if bus {
        only_bus(&st.session, st.session.tracks[ti].id)
    } else {
        only_track(&st.session, ti)
    };
    let (mut bed, mut mask) = (bed && s.space.is_some(), None);
    if s.space.is_some() {
        let o = if bed {
            crate::space_export::BedOptions::default()
        } else {
            crate::space_export::BedOptions::STEREO
        };
        (bed, mask, _) = o.prepare(&mut s);
    }
    let rate = st.session.rate;
    let program = af2_engine::mix_program(&s, &|m| st.media_buffer(m), rate);
    let name = format!("{} Bounce", st.session.tracks[ti].name);
    let dir = data_dir().join("bounces");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("{} {stamp}.wav", ex::safe_file_name(&name)));
    let total = ((to - from) * rate as f64) as u64;
    let p2 = path.clone();
    spawn(
        st,
        format!("Bouncing {name}"),
        total,
        Then::Bounce { name, at: from },
        true,
        move |done, cancel| {
            let opts = Options {
                format: SampleFormat::F32,
                channel_mask: mask,
                ..Options::default()
            };
            let rep = render_to_file(
                program,
                rate,
                from,
                to,
                bed,
                tail,
                &p2,
                &opts,
                &Meta::default(),
                done,
                cancel,
            )?;
            let buf = af2_io::decode_file(&p2)?;
            Ok(Done {
                note: None,
                reports: vec![rep],
                reload: Some(buf),
            })
        },
        vec![path],
    );
}

/// A plug-in slot's Fast Capture: the track's sound as it reaches slot
/// `i` (its unmuted clips through the effects before the slot; no fader,
/// pan, sends or master) fed through the slot's live copy far faster than
/// real time, with the transport running at the clips' own timeline
/// positions. A plug-in that learns by listening (a pitch tracker's graph
/// mode with tracking armed, an aligner capturing) takes the whole track
/// in at once, where it would otherwise need it played through.
pub fn fast_capture(st: &mut State, ti: usize, i: usize) {
    if st.export.job.is_some() {
        st.error(tr("An export is still running."));
        return;
    }
    let Some(track) = st.session.tracks.get(ti) else {
        return;
    };
    let Some(slot) = track.chain.get(i).cloned() else {
        return;
    };
    let Some(inst) = crate::plugins::instance(st, &slot) else {
        st.error(tr("The plug-in isn't running."));
        return;
    };
    let (mut from, mut to) = (f64::MAX, 0.0f64);
    for c in track.clips.iter().filter(|c| !c.muted) {
        from = from.min(c.start);
        to = to.max(c.end());
    }
    if from >= to {
        st.error(tr("The track has no clips."));
        return;
    }
    let track_name = track.name.clone();
    if st.is_playing() {
        st.stop();
    }
    let mut s = only_track(&st.session, ti);
    {
        let t = &mut s.tracks[ti];
        t.chain.truncate(i);
        t.rack = Default::default();
        t.volume_db = 0.0;
        t.pan = 0.0;
        t.output = None;
        t.sends.clear();
    }
    s.master_chain.clear();
    s.master_rack = Default::default();
    s.master_db = 0.0;
    s.master_pan = 0.0;
    s.master_mono = false;
    s.master_invert = false;
    s.master_lanes.clear();
    let rate = inst.rate;
    let program = af2_engine::mix_program(&s, &|m| st.media_buffer(m), rate);
    let total = ((to - from) * rate as f64) as u64;
    let name = inst.name.clone();
    spawn(
        st,
        format!("Fast capture: {track_name} into {name}"),
        total,
        Then::Captured,
        false,
        move |done, cancel| {
            const PIECE: usize = 1 << 17;
            let start = (from * rate as f64).round() as u64;
            let mut sent = 0u64;
            let mut piece: Vec<f32> = Vec::with_capacity(PIECE + 4096);
            let mut failed = None;
            let began = std::time::Instant::now();
            af2_engine::render_each_tail(program, rate, from, to, false, None, |b| {
                if cancel.load(Ordering::Relaxed) {
                    return false;
                }
                piece.extend_from_slice(b);
                if piece.len() >= PIECE {
                    if let Err(e) = inst.capture(start + sent, &piece, false) {
                        failed = Some(e);
                        return false;
                    }
                    sent += (piece.len() / 2) as u64;
                    done.store(sent, Ordering::Relaxed);
                    piece.clear();
                }
                true
            });
            if let Some(e) = failed {
                return Err(e);
            }
            // The take ends (and the transport stops) even when cancelled.
            inst.capture(start + sent, &piece, true)?;
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled.".into());
            }
            let secs = to - from;
            Ok(Done {
                reports: Vec::new(),
                note: Some(format!(
                    "Fed {secs:.0} s of {track_name} through {name} in {:.1} s",
                    began.elapsed().as_secs_f64()
                )),
                reload: None,
            })
        },
        Vec::new(),
    );
}

/// Starts the dialog's export.
fn start(st: &mut State, paths: Vec<PathBuf>) {
    let Some(purpose) = st.export.purpose else {
        return;
    };
    let prefs = st.export.prefs.clone().unwrap_or_default();
    prefs.save_for(is_save(purpose));
    let opts = prefs.options();
    let float = opts.effective_format() == SampleFormat::F32;
    let rate = st.session.rate;
    match purpose {
        Purpose::SaveDoc(id) => {
            start_save_doc(st, id, paths[0].clone(), opts);
        }
        Purpose::SaveSelection(id, a, b) => {
            start_save_part(st, id, Range::new(a, b), paths[0].clone(), opts);
        }
        Purpose::Mixdown | Purpose::Bed => {
            let bed = purpose == Purpose::Bed;
            let tail = tail_if(if bed {
                st.session_sel.is_none()
            } else {
                rings_on(st, prefs.range)
            });
            let (mut s, from, to) =
                mix_source(st, if bed { MixRange::Session } else { prefs.range });
            let (from, to) = if bed {
                st.session_sel.unwrap_or((from, to))
            } else {
                (from, to)
            };
            if to - from <= 0.0 {
                st.error(tr("There is nothing to mix in that range."));
                return;
            }
            let mut opts = opts;
            // 3D Space: the bed in the layout chosen for this export (or a
            // binaural file); a stereo mixdown is the plain fold, whatever
            // the session is listened to on.
            let (bed, order) = if bed || s.space.is_some() {
                let speakers = st.export.speakers(purpose);
                if let Some(why) = speakers.refuse(s.space, opts.container) {
                    st.error(why);
                    return;
                }
                let (bed, mask, order) = speakers.prepare(&mut s);
                if bed && opts.channels == ChannelChoice::Keep {
                    opts.channel_mask = mask;
                }
                (bed, order)
            } else {
                (false, None)
            };
            let mut program = af2_engine::mix_program(&s, &|m| st.media_buffer(m), rate);
            if let af2_engine::Program::Mix(m) = &mut program {
                m.set_bed_order(order);
            }
            let path = paths[0].clone();
            let meta = session_meta(&s, from, to, &stem_of(&prefs_name(&path)));
            let total = ((to - from) * rate as f64) as u64;
            let p2 = path.clone();
            // Exported over a file the editor has open (a second mixdown
            // to the same name): read it back here, as opening it again
            // would only bring the old copy to the front.
            let read_back = st.doc_for_path(&path).is_some();
            spawn(
                st,
                format!("Exporting {}", path.display()),
                total,
                Then::Mixdown(path.clone()),
                float,
                move |done, cancel| {
                    write_staged(std::slice::from_ref(&p2), |tmp| {
                        let mut r = render_to_file(
                            program, rate, from, to, bed, tail, &tmp[0], &opts, &meta, done, cancel,
                        )?;
                        r.path = p2.clone();
                        let reload = if read_back {
                            Some(af2_io::open_file(&tmp[0])?.buf)
                        } else {
                            None
                        };
                        Ok(Done {
                            note: None,
                            reports: vec![r],
                            reload,
                        })
                    })
                },
                Vec::new(),
            );
        }
        Purpose::Stems => {
            let tracks = stem_tracks(&st.session);
            let to = st.session.duration();
            let mut jobs = Vec::new();
            // 3D Space: each stem on the speakers picked, as a mixdown.
            let speakers = st.session.space.map(|_| st.export.speakers(purpose));
            if let Some(why) = speakers.and_then(|o| o.refuse(st.session.space, opts.container)) {
                st.error(why);
                return;
            }
            let mut opts = opts;
            let mut bed = false;
            for (ti, path) in tracks.iter().zip(&paths) {
                let mut s = only_track(&st.session, *ti);
                let mut order = None;
                if let Some(o) = speakers {
                    let mask;
                    (bed, mask, order) = o.prepare(&mut s);
                    if bed && opts.channels == ChannelChoice::Keep {
                        opts.channel_mask = mask;
                    }
                }
                let mut program = af2_engine::mix_program(&s, &|m| st.media_buffer(m), rate);
                if let af2_engine::Program::Mix(m) = &mut program {
                    m.set_bed_order(order);
                }
                let meta = session_meta(&s, 0.0, to, &st.session.tracks[*ti].name);
                jobs.push((program, path.clone(), meta));
            }
            let total = (to * rate as f64) as u64 * jobs.len() as u64;
            // Each stem rings out on its own, like a whole-session mix.
            let tail = tail_if(true);
            let targets: Vec<PathBuf> = jobs.iter().map(|(_, p, _)| p.clone()).collect();
            spawn(
                st,
                format!("Exporting {} stems", jobs.len()),
                total,
                Then::Files,
                float,
                move |done, cancel| {
                    // Every stem is written before any replaces a file of
                    // the same name, so a failed export changes none.
                    write_staged(&targets, |tmp| {
                        let mut reports = Vec::new();
                        for ((program, path, meta), tmp) in jobs.into_iter().zip(tmp) {
                            let mut r = render_to_file(
                                program, rate, 0.0, to, bed, tail, tmp, &opts, &meta, done,
                                cancel,
                            )?;
                            r.path = path;
                            reports.push(r);
                        }
                        Ok(Done {
                            reports,
                            reload: None,
                            note: None,
                        })
                    })
                },
                Vec::new(),
            );
        }
    }
}

fn prefs_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Export Speaker Bed to `path`, in 32-bit, as its dialog starts it.
#[cfg(test)]
pub fn bed_to(st: &mut State, path: PathBuf) {
    st.export.purpose = Some(Purpose::Bed);
    let mut p = ExportPrefs { container: Container::Wav, ..Default::default() };
    p.wav.format = SampleFormat::F32;
    st.export.prefs = Some(p);
    start(st, vec![path]);
}

/// Export Mixdown to `path` with the usual settings, as its dialog starts it.
#[cfg(test)]
pub fn mixdown_to(st: &mut State, path: PathBuf) {
    st.export.purpose = Some(Purpose::Mixdown);
    st.export.prefs = Some(ExportPrefs::default());
    start(st, vec![path]);
}

/// Picks up a finished job.
pub fn poll(st: &mut State, ctx: &egui::Context) {
    let Some(job) = &st.export.job else { return };
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    let r = match job.rx.try_recv() {
        Ok(r) => r,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => Err("The export stopped unexpectedly.".into()),
    };
    let job = st.export.job.take().unwrap();
    let done = match r {
        Ok(d) => d,
        Err(e) => {
            if e == "Cancelled." {
                st.toast(tr("Export cancelled"));
            } else {
                st.error(e);
            }
            return;
        }
    };
    let mut notes = Vec::new();
    for rep in &done.reports {
        if let Some(n) = rep.clip_note(job.float) {
            notes.push(format!("{}: {n}", prefs_name(&rep.path)));
        }
        if let Some(l) = rep.loudness {
            let mut s = match l.result_lufs {
                Some(v) => format!(
                    "{}: {v:.1} LUFS, true peak {:.1} dBTP",
                    prefs_name(&rep.path),
                    l.true_peak_db
                ),
                None => format!("{}: too quiet to measure loudness", prefs_name(&rep.path)),
            };
            if l.peak_limited {
                s.push_str(" (held back by the true-peak ceiling)");
            }
            notes.push(s);
        }
    }
    match job.then {
        Then::SaveDoc { doc, path, version } => {
            if let Some(d) = st.docs.iter_mut().find(|d| d.id == doc) {
                d.path = Some(path.clone());
                d.name = prefs_name(&path);
                // Edited while it was being written: those edits stay, and
                // still need saving.
                if d.version == version {
                    if let Some(b) = done.reload {
                        d.set_buffer("Save As conversion", b);
                    }
                    d.dirty = false;
                    // On disk now: the copies made while recording can go.
                    d.copies.clear();
                }
            }
            st.toast(format!("Saved {}", prefs_name(&path)));
        }
        Then::Files => {
            let n = done.reports.len();
            let bytes: u64 = done.reports.iter().map(|r| r.bytes).sum();
            let text = if n == 1 {
                format!(
                    "Exported {} ({})",
                    done.reports[0].path.display(),
                    ex::human_bytes(bytes)
                )
            } else {
                format!("Exported {n} files ({})", ex::human_bytes(bytes))
            };
            crate::linux_desktop::job_done(&text);
            match done.reports.first() {
                Some(r) => st.toast_file(text, r.path.clone()),
                None => st.toast(text),
            }
        }
        Then::Mixdown(path) => {
            let bytes: u64 = done.reports.iter().map(|r| r.bytes).sum();
            let text = format!("Exported {} ({})", path.display(), ex::human_bytes(bytes));
            crate::linux_desktop::job_done(&text);
            st.toast_file(text, path.clone());
            // The mixdown comes up in the Waveform editor to listen to.
            match (st.doc_for_path(&path), done.reload) {
                (Some(id), Some(buf)) => {
                    if let Some(d) = st.docs.iter_mut().find(|d| d.id == id) {
                        d.set_buffer("Mixdown exported again", buf);
                        d.dirty = false;
                    }
                    st.current = Some(id);
                }
                (Some(id), None) => st.current = Some(id),
                (None, _) => {
                    // The editor shows the mixdown once it's read, not
                    // whichever file was open (or loads in the meantime).
                    st.focus_on_load = Some(path.clone());
                    st.current = None;
                    st.load_file(path, None);
                }
            }
            st.mode = Mode::Waveform;
        }
        Then::NewDoc(name, mask) => {
            if let Some(buf) = done.reload {
                let id = st.add_doc(name, None, buf);
                // Not saved anywhere yet: closing it asks first.
                if let Some(d) = st.docs.iter_mut().find(|d| d.id == id) {
                    d.dirty = true;
                    // A speaker bed: which speaker each channel is.
                    d.channel_mask = mask.or(d.channel_mask);
                }
                st.current = Some(id);
                st.mode = Mode::Waveform;
            }
        }
        Then::Archive(path) => {
            let text = done
                .note
                .unwrap_or_else(|| format!("Archived to {}", path.display()));
            crate::linux_desktop::job_done(&text);
            st.toast_file(text, path);
        }
        Then::Captured => {
            if let Some(n) = done.note {
                st.toast(n);
            }
        }
        Then::Bounce { name, at } => {
            if let (Some(buf), Some(rep)) = (done.reload, done.reports.first()) {
                let id = st.add_doc(name.clone(), Some(rep.path.clone()), buf);
                let t = st.add_track_kind(TrackKind::Audio);
                if let Some(tr) = st.session.track_mut(t) {
                    tr.name = name.clone();
                }
                st.place_doc(id, t, at);
                st.mode = Mode::Multitrack;
                let msg = format!("Bounced to new track {name}");
                crate::linux_desktop::job_done(&msg);
                st.toast(msg);
            }
        }
    }
    for n in notes {
        if n.contains("Clipped") {
            st.error(n);
        } else {
            st.toast(n);
        }
    }
}

// ------------------------------------------------------------ dialog

fn title(p: Purpose) -> &'static str {
    match p {
        Purpose::SaveDoc(_) => mark("Save Audio As"),
        Purpose::SaveSelection(..) => mark("Save Selection As"),
        Purpose::Mixdown => mark("Export Multitrack Mixdown"),
        Purpose::Bed => mark("Export 3D Speaker Bed"),
        Purpose::Stems => mark("Export Track Stems"),
    }
}

/// The paths the dialog would write.
fn targets(st: &State, purpose: Purpose, c: Container) -> Vec<PathBuf> {
    let ui = &st.export;
    match purpose {
        Purpose::Stems => stem_tracks(&st.session)
            .iter()
            .enumerate()
            .map(|(n, &ti)| {
                ui.folder.join(ex::stem_file_name(
                    &st.session.name,
                    n + 1,
                    &st.session.tracks[ti].name,
                    c,
                ))
            })
            .collect(),
        _ => vec![ui.folder.join(with_ext(&ex::safe_file_name(&ui.name), c))],
    }
}

/// How many channels a mixdown or a stem has.
fn mix_channels(st: &State, purpose: Purpose) -> usize {
    st.session.space.map_or(2, |l| {
        st.export.speakers(purpose).channels(Some(l))
    })
}

/// Source length (seconds), channels and rate, for the summary.
fn source_shape(st: &State, purpose: Purpose, range: MixRange) -> (f64, usize, u32, usize) {
    match purpose {
        Purpose::SaveDoc(id) => st.doc_by_id(id).map_or((0.0, 2, 48_000, 1), |d| {
            (d.duration(), d.buf.num_channels(), d.buf.rate, 1)
        }),
        Purpose::SaveSelection(id, a, b) => st.doc_by_id(id).map_or((0.0, 2, 48_000, 1), |d| {
            let rate = d.buf.rate.max(1);
            (
                b.saturating_sub(a) as f64 / rate as f64,
                d.buf.num_channels(),
                rate,
                1,
            )
        }),
        Purpose::Mixdown => {
            let (_, a, b) = mix_source(st, range);
            (b - a, mix_channels(st, purpose), st.session.rate, 1)
        }
        Purpose::Bed => {
            let ch = st.export.bed.channels(st.session.space);
            let (a, b) = st.session_sel.unwrap_or((0.0, st.session.duration()));
            (b - a, ch, st.session.rate, 1)
        }
        Purpose::Stems => (
            st.session.duration(),
            mix_channels(st, purpose),
            st.session.rate,
            stem_tracks(&st.session).len(),
        ),
    }
}

/// The rates offered for MP3 (Keep turns a higher rate into the nearest
/// one MP3 holds).
const MP3_RATES: [Option<u32>; 4] = [None, Some(32_000), Some(44_100), Some(48_000)];

fn rate_label(r: Option<u32>) -> String {
    match r {
        None => "Keep".into(),
        Some(r) if r % 1000 == 0 => format!("{} kHz", r / 1000),
        Some(r) => format!("{:.1} kHz", r as f64 / 1000.0),
    }
}

/// Draws the dialog, or the progress of a running job.
pub fn show(ctx: &egui::Context, st: &mut State) {
    if let Some(job) = &st.export.job {
        let frac = job.done.load(Ordering::Relaxed) as f32 / job.total as f32;
        let mut cancel = false;
        crate::ui::popup(
            ctx,
            egui::Id::new(("af2-popup", "export.rs", 0)),
            "Exporting",
        )
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(&job.label);
            ui.add(egui::ProgressBar::new(frac.min(1.0)).show_percentage());
            cancel = ui.button(tr("Cancel")).clicked();
        });
        if cancel {
            job.cancel.store(true, Ordering::Relaxed);
        }
        return;
    }
    if !st.export.open {
        return;
    }
    let Some(purpose) = st.export.purpose else {
        st.export.open = false;
        return;
    };
    let mut open = true;
    let mut go = false;
    let mut close = false;
    let mut replace = false;
    let has_sel = st.session_sel.is_some_and(|(a, b)| (b - a).abs() > 1e-6);
    let has_clip = st.selected_clip.is_some();
    let mut prefs = st.export.prefs.clone().unwrap_or_default();
    let (secs, src_ch, src_rate, files) = source_shape(st, purpose, prefs.range);
    let confirm = st.export.confirm.clone();
    let session_name = st.session.name.clone();
    let session_layout = st.session.space;
    // The file's or session's own folder, offered in the Location list.
    let own_folder: Option<PathBuf> = match purpose {
        Purpose::SaveDoc(id) | Purpose::SaveSelection(id, ..) => st
            .docs
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| d.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf),
        _ => st
            .session_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf),
    };
    crate::ui::popup(ctx, egui::Id::new(("af2-popup", "export.rs", 1)), tr(title(purpose)))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            let ex_ui = &mut st.export;
            // File name and Location across the top; the short settings in two
            // columns of label and control; Loudness across the bottom.
            egui::Grid::new("export-grid")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    if purpose == Purpose::Stems {
                        ui.label(tr("Names"));
                        ui.label(ex::stem_file_name(&session_name, 1, "Track", prefs.container));
                        ui.end_row();
                    } else {
                        ui.label(tr("File name"));
                        let r = ui.add(egui::TextEdit::singleline(&mut ex_ui.name).desired_width(260.0));
                        if r.changed() {
                            // Typing ".flac" or ".wav" picks the format.
                            if let Some(c) = Container::from_path_keeping(Path::new(&ex_ui.name), prefs.container) {
                                prefs.container = c;
                            }
                        }
                        ui.end_row();
                    }
                    ui.label(tr("Location"));
                    ui.horizontal(|ui| {
                        // The folder, and the ones saved or exported to lately.
                        let shown = ex_ui.folder.display().to_string();
                        egui::ComboBox::from_id_salt("export-folder")
                            .selected_text(short_path(&shown, 44))
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                let mut list = vec![ex_ui.folder.clone()];
                                for f in prefs.recent.iter().chain(own_folder.iter()) {
                                    if !list.contains(f) {
                                        list.push(f.clone());
                                    }
                                }
                                for f in list {
                                    let text = f.display().to_string();
                                    let on = f == ex_ui.folder;
                                    if ui.selectable_label(on, short_path(&text, 60)).on_hover_text(&text).clicked() {
                                        ex_ui.folder = f;
                                    }
                                }
                            })
                            .response
                            .on_hover_text(&shown);
                        if ui.button(tr("Browse...")).clicked() {
                            if purpose == Purpose::Stems {
                                if let Some(d) = crate::file_dialog::FileDialog::new()
                                    .set_directory(&ex_ui.folder)
                                    .pick_folder()
                                {
                                    ex_ui.folder = d;
                                }
                            } else if let Some(p) = crate::file_dialog::FileDialog::new()
                                .set_directory(&ex_ui.folder)
                                .set_file_name(&ex_ui.name)
                                .add_filter("WAV", &["wav"])
                                .add_filter("FLAC", &["flac"])
                                .add_filter("MP3", &["mp3"])
                                .add_filter("AIFF", &["aiff", "aif"])
                                .add_filter("M4A (ALAC, AAC)", &["m4a"])
                                .add_filter("Ogg Opus", &["opus"])
                                .add_filter("CAF", &["caf"])
                                .add_filter("Wave64", &["w64"])
                                .add_filter("AU", &["au"])
                                .save_file()
                            {
                                if let Some(c) = Container::from_path_keeping(&p, prefs.container) {
                                    prefs.container = c;
                                }
                                if let Some(d) = p.parent() {
                                    ex_ui.folder = d.to_path_buf();
                                }
                                ex_ui.name = prefs_name(&p);
                            }
                        }
                    });
                    ui.end_row();
                });
            egui::Grid::new("export-grid-settings")
                .num_columns(4)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    let mut k = 0usize;

                    ui.label(tr("Format"));
                    let before = prefs.container;
                    egui::ComboBox::from_id_salt("export-format")
                        .selected_text(prefs.container.label())
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            for c in Container::ALL {
                                let r = ui.selectable_value(&mut prefs.container, c, c.label());
                                match c {
                                    Container::Mp3 => {
                                        r.on_hover_text(tr("Lossy, made with the LAME encoder. Keep a WAV or FLAC master."));
                                    }
                                    Container::Aac | Container::Opus => {
                                        r.on_hover_text(tr("Lossy. Keep a WAV or FLAC master."));
                                    }
                                    Container::Alac => {
                                        r.on_hover_text(tr("Lossless, in an .m4a file, for Apple devices and iTunes"));
                                    }
                                    Container::W64 | Container::Caf => {
                                        r.on_hover_text(tr("Uncompressed, with no 4 GB limit"));
                                    }
                                    _ => {}
                                }
                            }
                        });
                    if prefs.container != before {
                        ex_ui.name = with_ext(&ex_ui.name, prefs.container);
                    }
                    k += 1;
                    if k % 2 == 0 {
                        ui.end_row();
                    }
                    let container = prefs.container;
                    let f = prefs.fmt_mut(container);
                    let mp3 = container == Container::Mp3;
                    // MP3 holds 48 kHz at most: its own short list. Opus
                    // is always 48 kHz.
                    let rates: &[Option<u32>] = match container {
                        Container::Mp3 => &MP3_RATES,
                        Container::Opus => &[None],
                        _ => &ex::RATES,
                    };
                    if !rates.contains(&f.rate) {
                        f.rate = None;
                    }
                    ui.label(tr("Sample rate"));
                    let r = egui::ComboBox::from_id_salt("export-rate")
                        .selected_text(rate_label(f.rate))
                        .show_ui(ui, |ui| {
                            for r in rates {
                                ui.selectable_value(&mut f.rate, *r, rate_label(*r));
                            }
                        })
                        .response;
                    if mp3 {
                        r.on_hover_text(tr("MP3 holds up to 48 kHz: Keep converts higher rates to 44.1 or 48 kHz."));
                    } else if container == Container::Opus {
                        r.on_hover_text(tr("Opus is always 48 kHz: other rates are converted."));
                    }
                    k += 1;
                    if k % 2 == 0 {
                        ui.end_row();
                    }
                    ui.label(tr("Channels"));
                    egui::ComboBox::from_id_salt("export-ch")
                        .selected_text(f.channels.label())
                        .show_ui(ui, |ui| {
                            for c in ChannelChoice::ALL {
                                ui.selectable_value(&mut f.channels, c, c.label());
                            }
                        });
                    k += 1;
                    if k % 2 == 0 {
                        ui.end_row();
                    }
                    if !container.formats().contains(&f.format) {
                        f.format = SampleFormat::I16;
                    }
                    if mp3 {
                        // Lossy: a bitrate, not a bit depth (and no dither).
                        let m = &mut f.mp3;
                        ui.label(tr("Mode"));
                        egui::ComboBox::from_id_salt("export-mp3-mode")
                            .selected_text(m.mode.label())
                            .show_ui(ui, |ui| {
                                for md in ex::mp3::Mp3Mode::ALL {
                                    ui.selectable_value(&mut m.mode, md, md.label());
                                }
                            });
                        k += 1;
                        if k % 2 == 0 {
                            ui.end_row();
                        }
                        match m.mode {
                            ex::mp3::Mp3Mode::Cbr => {
                                if !ex::mp3::CBR_KBPS.contains(&m.kbps) {
                                    m.kbps = 320;
                                }
                                ui.label(tr("Bitrate"));
                                egui::ComboBox::from_id_salt("export-mp3-kbps")
                                    .selected_text(format!("{} kbps", m.kbps))
                                    .show_ui(ui, |ui| {
                                        for k in ex::mp3::CBR_KBPS {
                                            ui.selectable_value(&mut m.kbps, k, format!("{k} kbps"));
                                        }
                                    });
                                k += 1;
                                if k % 2 == 0 {
                                    ui.end_row();
                                }
                            }
                            ex::mp3::Mp3Mode::Vbr => {
                                ui.label(tr("Quality"));
                                ui.horizontal(|ui| {
                                    ui.add(crate::widgets::Slider::new(&mut m.vbr_quality, 0..=9).show_value(false))
                                        .on_hover_text(tr("V0 is the best and largest, V9 the smallest; V2 is near transparent for most music"));
                                    ui.label(format!("V{}", m.vbr_quality));
                                });
                                k += 1;
                                if k % 2 == 0 {
                                    ui.end_row();
                                }
                            }
                        }
                    } else if container.has_kbps() {
                        // AAC and Opus: a bitrate, no depth or dither.
                        let choices = container.kbps_choices();
                        if !choices.contains(&f.kbps) {
                            f.kbps = choices[choices.len() / 2];
                        }
                        ui.label(tr("Bitrate"));
                        egui::ComboBox::from_id_salt("export-kbps")
                            .selected_text(format!("{} kbps", f.kbps))
                            .show_ui(ui, |ui| {
                                for &k in choices {
                                    ui.selectable_value(&mut f.kbps, k, format!("{k} kbps"));
                                }
                            });
                        k += 1;
                        if k % 2 == 0 {
                            ui.end_row();
                        }
                    } else {
                        ui.label(tr("Bit depth"));
                        egui::ComboBox::from_id_salt("export-bits")
                            .selected_text(f.format.label())
                            .show_ui(ui, |ui| {
                                for b in container.formats() {
                                    ui.selectable_value(&mut f.format, *b, b.label());
                                }
                            });
                        k += 1;
                        if k % 2 == 0 {
                            ui.end_row();
                        }
                        ui.label(tr("Dither"));
                        ui.add_enabled(f.format.is_int(), egui::Checkbox::new(&mut f.dither, "Triangular (TPDF)"))
                            .on_disabled_hover_text(tr("Float files need no dither"));
                        k += 1;
                        if k % 2 == 0 {
                            ui.end_row();
                        }
                    }
                    if container == Container::Flac {
                        ui.label(tr("Compression"));
                        ui.add(crate::widgets::Slider::new(&mut f.flac_level, 0..=8))
                            .on_hover_text(tr("0 is fastest, 8 smallest; every level is lossless"));
                        k += 1;
                        if k % 2 == 0 {
                            ui.end_row();
                        }
                    }

                    if k % 2 == 1 {
                        ui.end_row();
                    }
                });
            egui::Grid::new("export-grid-more")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    if purpose == Purpose::Bed {
                        ex_ui.bed.ui(ui, session_layout, false);
                    }
                    if session_layout.is_some() && matches!(purpose, Purpose::Mixdown | Purpose::Stems) {
                        let mut o = ex_ui.speakers(purpose);
                        o.ui(ui, session_layout, true);
                        ex_ui.mix = Some(o);
                    }

                    if purpose == Purpose::Mixdown {
                        ui.label(tr("Mix"));
                        ui.vertical(|ui| {
                            ui.radio_value(&mut prefs.range, MixRange::Session, tr("Whole session"));
                            ui.add_enabled_ui(has_sel, |ui| {
                                ui.radio_value(&mut prefs.range, MixRange::Selection, tr("Time selection"))
                                    .on_disabled_hover_text(tr("Make a time selection first"));
                            });
                            ui.add_enabled_ui(has_clip, |ui| {
                                ui.radio_value(&mut prefs.range, MixRange::SelectedClips, tr("Selected clips"))
                                    .on_disabled_hover_text(tr("Select a clip first"));
                            });
                        });
                        ui.end_row();
                    }

                    ui.label(tr("Loudness"));
                    ui.vertical(|ui| {
                        let label = |l: Loudness| match l {
                            Loudness::Off => "Off".to_string(),
                            Loudness::Preset(i) => ex::LOUDNESS_PRESETS
                                .get(i)
                                .map_or("?".into(), |p| p.0.to_string()),
                            Loudness::Custom => "Custom".to_string(),
                        };
                        egui::ComboBox::from_id_salt("export-loud")
                            .selected_text(label(prefs.loudness))
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut prefs.loudness, Loudness::Off, tr("Off"));
                                for i in 0..ex::LOUDNESS_PRESETS.len() {
                                    let l = Loudness::Preset(i);
                                    ui.selectable_value(&mut prefs.loudness, l, label(l));
                                }
                                ui.selectable_value(&mut prefs.loudness, Loudness::Custom, tr("Custom"));
                            });
                        if prefs.loudness == Loudness::Custom {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut prefs.custom.lufs)
                                        .range(-40.0..=-5.0)
                                        .speed(0.1)
                                        .suffix(" LUFS"),
                                );
                                ui.add(
                                    egui::DragValue::new(&mut prefs.custom.true_peak_db)
                                        .range(-9.0..=0.0)
                                        .speed(0.1)
                                        .suffix(" dBTP"),
                                );
                            });
                        }
                        if prefs.loudness != Loudness::Off {
                            ui.small("Gain only: the level moves to the target unless the true peak would pass the ceiling.");
                        }
                    });
                    ui.end_row();
                });

            // Summary.
            let opts = prefs.options();
            let out_rate = opts.out_rate(src_rate);
            let out_ch = opts.out_channels(src_ch);
            let frames = (secs.max(0.0) * out_rate as f64).round() as u64;
            let bytes = ex::estimate_bytes_at(&opts, frames, out_rate, src_ch) * files as u64;
            let coding = if opts.container == Container::Mp3 {
                opts.mp3.label()
            } else if opts.container.has_kbps() {
                format!("{} kbps", opts.kbps)
            } else {
                opts.effective_format().label().to_string()
            };
            let ch_name = match out_ch {
                1 => "mono".to_string(),
                2 => "stereo".to_string(),
                n => format!("{n} channels"),
            };
            ui.separator();
            ui.label(format!(
                "{} Hz, {ch_name}, {} {}, {}{}; about {}",
                out_rate,
                coding,
                opts.container.label(),
                af2_core::time::format_time(secs.max(0.0)),
                if files > 1 {
                    format!(", {files} files")
                } else {
                    String::new()
                },
                ex::human_bytes(bytes)
            ));
            if purpose == Purpose::Bed
                || (session_layout.is_some() && matches!(purpose, Purpose::Mixdown | Purpose::Stems))
            {
                if let Some(why) = ex_ui.speakers(purpose).refuse(session_layout, opts.container) {
                    ui.colored_label(egui::Color32::from_rgb(230, 120, 90), why);
                }
            }
            if opts.container == Container::Flac && out_ch > ex::flac::MAX_CHANNELS {
                ui.colored_label(egui::Color32::from_rgb(230, 120, 90), "FLAC holds at most 8 channels: choose WAV.");
            }
            if let Some(m) = opts.container.max_channels() {
                if opts.channels.count(src_ch) > m {
                    ui.small(format!(
                        "{} holds {} channels at most: the audio is folded to stereo.",
                        opts.container.label(),
                        m
                    ));
                }
            }

            ui.add_space(4.0);
            if let Some(list) = &confirm {
                let what = if list.len() == 1 {
                    format!("{} already exists. Replace it?", prefs_name(&list[0]))
                } else {
                    format!("{} of these files already exist. Replace them?", list.len())
                };
                ui.label(RichText::new(what).strong());
                ui.horizontal(|ui| {
                    replace = ui.button(tr("Replace")).clicked();
                    if ui.button(tr("Cancel")).clicked() {
                        ex_ui.confirm = None;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    let label = if matches!(purpose, Purpose::SaveDoc(_) | Purpose::SaveSelection(..)) { "Save" } else { "Export" };
                    go = ui.button(RichText::new(label).strong()).clicked();
                    close = ui.button(tr("Cancel")).clicked();
                });
            }
        });
    st.export.prefs = Some(prefs.clone());
    if !open || close {
        st.export.open = false;
        st.export.confirm = None;
        return;
    }
    if go || replace {
        let paths = targets(st, purpose, prefs.container);
        if go {
            let existing: Vec<PathBuf> = paths.iter().filter(|p| p.exists()).cloned().collect();
            if !existing.is_empty() {
                st.export.confirm = Some(existing);
                return;
            }
        }
        let folder = st.export.folder.clone();
        if let Some(p) = st.export.prefs.as_mut() {
            p.used_folder(&folder);
        }
        st.export.open = false;
        st.export.confirm = None;
        start(st, paths);
    }
}

#[cfg(test)]
pub(crate) mod real {
    //! Opens a real session the way the app does (a `State` with its
    //! files decoded), for the env-gated harnesses below and in
    //! `prerender.rs`. Never runs in CI.

    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use crate::state::{Mode, State};

    /// The folder everything goes in (never the E: drive), from
    /// `AF2_REAL_OUT`. Points the app's data folder (`APPDATA`) and the
    /// temp folder there too, before anything reads them.
    pub fn scratch() -> PathBuf {
        let out =
            PathBuf::from(std::env::var("AF2_REAL_OUT").expect("AF2_REAL_OUT (a scratch folder)"));
        let lower = out.to_string_lossy().to_ascii_lowercase();
        assert!(
            !lower.starts_with("e:") && !lower.starts_with("/e/"),
            "never write to E:"
        );
        std::fs::create_dir_all(out.join("appdata")).unwrap();
        std::fs::create_dir_all(out.join("tmp")).unwrap();
        // SAFETY: set before any thread of this test reads them.
        unsafe {
            std::env::set_var("APPDATA", out.join("appdata"));
            std::env::set_var("TMP", out.join("tmp"));
            std::env::set_var("TEMP", out.join("tmp"));
        }
        out
    }

    /// Imports `path` into a fresh `State` and decodes its media as the
    /// app does, timing both.
    pub fn open(path: &Path) -> State {
        crate::fx::register();
        let t = Instant::now();
        let im = af2_interop::import(path).expect("import");
        eprintln!("imported in {:.3} s", t.elapsed().as_secs_f64());
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        st.session = im.session;
        st.session_base = im.base;
        let s = &st.session;
        eprintln!(
            "{} tracks ({} pre-rendered), {} clips, {} media, {} Hz, {:.1} s",
            s.tracks.len(),
            s.tracks.iter().filter(|t| t.prerender).count(),
            s.tracks.iter().map(|t| t.clips.len()).sum::<usize>(),
            s.media.len(),
            s.rate,
            s.duration()
        );
        let t = Instant::now();
        let missing = st.link_session_media();
        while !st.jobs.is_empty() {
            st.poll_jobs();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let loaded = st
            .session
            .media
            .iter()
            .filter(|m| st.media_buffer(m.id).is_some())
            .count();
        let bytes: usize = st
            .docs
            .iter()
            .map(|d| d.buf.frames() * d.buf.num_channels() * 4)
            .sum();
        eprintln!(
            "decoded {loaded} of {} media ({missing} missing) in {:.2} s, {:.0} MB",
            st.session.media.len(),
            t.elapsed().as_secs_f64(),
            bytes as f64 / 1e6
        );
        st
    }

    /// Peak, NaN/inf count, samples over full scale and the loudest
    /// second's RMS (dBFS) of interleaved audio.
    pub fn level(inter: &[f32], ch: usize, rate: u32) -> (f32, usize, usize, f64) {
        let mut peak = 0f32;
        let (mut bad, mut over) = (0, 0);
        let mut loudest = 0f64;
        for sec in inter.chunks(rate as usize * ch) {
            let mut sum = 0f64;
            for &v in sec {
                if !v.is_finite() {
                    bad += 1;
                    continue;
                }
                peak = peak.max(v.abs());
                over += (v.abs() > 1.0) as usize;
                sum += (v as f64) * (v as f64);
            }
            loudest = loudest.max(sum / sec.len().max(1) as f64);
        }
        (peak, bad, over, 10.0 * loudest.max(1e-20).log10())
    }

    /// The whole seconds the mix is silent while an audible clip plays.
    pub fn silent_seconds(
        inter: &[f32],
        ch: usize,
        rate: u32,
        s: &af2_core::Session,
    ) -> Vec<usize> {
        let soloed = s.tracks.iter().any(|t| t.solo);
        let heard: Vec<(f64, f64)> = s
            .tracks
            .iter()
            .filter(|t| !t.mute && (!soloed || t.solo))
            .flat_map(|t| {
                t.clips
                    .iter()
                    .filter(|c| !c.muted)
                    .map(|c| (c.start, c.start + c.length))
            })
            .collect();
        inter
            .chunks(rate as usize * ch)
            .enumerate()
            .filter(|(k, sec)| {
                let (a, b) = (*k as f64, *k as f64 + 1.0);
                heard.iter().any(|&(x, y)| x <= a && y >= b) && sec.iter().all(|v| v.abs() < 1e-6)
            })
            .map(|(k, _)| k)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mixes a real session, exports it in every format and reads each
    /// back, saves it as `.audfrm` and `.sesx` and opens those again,
    /// and archives it and opens the archive. Everything goes in
    /// `AF2_REAL_OUT`; the session is only read:
    ///
    /// `AF2_REAL_SESSION=<file> AF2_REAL_OUT=<scratch folder> cargo test
    /// --release -p audiform2 -- --ignored export_a_real_session --nocapture`
    #[test]
    #[ignore]
    fn export_a_real_session() {
        use std::time::Instant;
        let out = super::real::scratch();
        let path = PathBuf::from(std::env::var("AF2_REAL_SESSION").expect("AF2_REAL_SESSION"));
        let mut st = super::real::open(&path);
        if std::env::var("AF2_REAL_STOP").is_ok_and(|v| v == "decode") {
            return;
        }
        let s = st.session.clone();
        let rate = s.rate;
        let to = s.duration();

        // The mixdown, as Export > Multitrack Mixdown renders it.
        let t = Instant::now();
        let program = af2_engine::mix_program(&s, &|m| st.media_buffer(m), rate);
        eprintln!("mix built in {:.2} s", t.elapsed().as_secs_f64());
        let t = Instant::now();
        let mut inter = Vec::new();
        let ch = af2_engine::render_each(program, rate, 0.0, to, false, |b| {
            inter.extend_from_slice(b);
            true
        });
        let took = t.elapsed().as_secs_f64();
        let (peak, bad, over, loud) = super::real::level(&inter, ch, rate);
        let quiet = super::real::silent_seconds(&inter, ch, rate, &s);
        eprintln!(
            "rendered {to:.1} s in {took:.2} s ({:.1}x real time): peak {:.2} dBFS, {bad} NaN/inf, {over} over full scale, loudest second {loud:.1} dBFS, silent where clips play: {quiet:?}",
            to / took,
            20.0 * peak.max(1e-9).log10()
        );
        assert_eq!(bad, 0, "no NaN");
        let mix = AudioBuffer::from_interleaved(rate, ch, &inter);
        drop(inter);

        // The streamed export path, as the dialog runs it.
        let program = af2_engine::mix_program(&s, &|m| st.media_buffer(m), rate);
        let p = out.join("streamed.wav");
        let t = Instant::now();
        let r = render_to_file(
            program,
            rate,
            0.0,
            to,
            false,
            None,
            &p,
            &Options::default(),
            &Meta::default(),
            &AtomicU64::new(0),
            &AtomicBool::new(false),
        )
        .expect("streamed export");
        eprintln!(
            "render + write 24-bit WAV streamed: {:.2} s, {} frames",
            t.elapsed().as_secs_f64(),
            r.frames
        );
        let _ = std::fs::remove_file(&p);

        let quick = std::env::var("AF2_REAL_ARCHIVE").is_ok();
        let mp3 = |mode, kbps| ex::mp3::Mp3Settings {
            mode,
            kbps,
            vbr_quality: 2,
        };
        let formats: Vec<(&str, Options)> = vec![
            (
                "wav16.wav",
                Options {
                    format: SampleFormat::I16,
                    ..Options::default()
                },
            ),
            ("wav24.wav", Options::default()),
            (
                "wav32f.wav",
                Options {
                    format: SampleFormat::F32,
                    ..Options::default()
                },
            ),
            (
                "flac24.flac",
                Options {
                    container: Container::Flac,
                    ..Options::default()
                },
            ),
            (
                "cbr320.mp3",
                Options {
                    container: Container::Mp3,
                    mp3: mp3(ex::mp3::Mp3Mode::Cbr, 320),
                    ..Options::default()
                },
            ),
            (
                "vbr2.mp3",
                Options {
                    container: Container::Mp3,
                    mp3: mp3(ex::mp3::Mp3Mode::Vbr, 320),
                    ..Options::default()
                },
            ),
        ];
        let want = mix.frames();
        let rms_of = |b: &AudioBuffer| {
            let n = b.frames().max(1) as f64 * b.num_channels() as f64;
            (b.channels
                .iter()
                .flatten()
                .map(|&v| (v as f64) * (v as f64))
                .sum::<f64>()
                / n)
                .sqrt()
        };
        let rms0 = rms_of(&mix);
        for (name, o) in formats.into_iter().filter(|_| !quick) {
            let p = out.join(name);
            let t = Instant::now();
            let r = ex::export_buffer(&p, &mix, &o, &Meta::default()).expect(name);
            let wrote = t.elapsed().as_secs_f64();
            let t = Instant::now();
            let back = af2_io::decode_file(&p).expect("reads back");
            let read = t.elapsed().as_secs_f64();
            let diff_db = 20.0 * (rms_of(&back) / rms0.max(1e-12)).log10();
            let peak_back = back
                .channels
                .iter()
                .flatten()
                .fold(0f32, |a, &v| a.max(v.abs()));
            eprintln!(
                "{name}: wrote in {wrote:.2} s ({:.1} MB, {} clipped), read back in {read:.2} s: {} frames ({:+} vs {want}), {} Hz, {} ch, peak {:.2} dBFS, level {diff_db:+.3} dB",
                r.bytes as f64 / 1e6,
                r.clipped,
                back.frames(),
                back.frames() as i64 - want as i64,
                back.rate,
                back.num_channels(),
                20.0 * peak_back.max(1e-9).log10()
            );
            if o.container != Container::Mp3 {
                assert_eq!(back.frames(), want, "{name}: length");
            } else {
                // At the nearest rate MP3 holds.
                let at_rate = (want as f64 * back.rate as f64 / rate as f64).round() as i64;
                assert!(
                    (back.frames() as i64 - at_rate).abs() <= 2 * 1152,
                    "{name}: length"
                );
            }
            assert!(diff_db.abs() < 0.2, "{name}: level");
            let _ = std::fs::remove_file(&p);
        }
        drop(mix);

        // Saved back and opened again.
        let count = |s: &Session| s.tracks.iter().map(|t| t.clips.len()).sum::<usize>();
        let clips = |s: &Session| {
            let mut v: Vec<(String, i64, i64, i64, i32)> = s
                .tracks
                .iter()
                .flat_map(|t| {
                    t.clips.iter().map(move |c| {
                        let ms = |x: f64| (x * 1000.0).round() as i64;
                        (
                            t.name.clone(),
                            ms(c.start),
                            ms(c.offset),
                            ms(c.length),
                            (c.gain_db * 100.0).round() as i32,
                        )
                    })
                })
                .collect();
            v.sort();
            v
        };
        // Within a millisecond (a .sesx keeps whole samples, so a time
        // can move by one sample and round the other way).
        let same = |a: &Session, b: &Session| {
            let (x, y) = (clips(a), clips(b));
            x.len() == y.len()
                && x.iter().zip(&y).all(|(p, q)| {
                    p.0 == q.0
                        && (p.1 - q.1).abs() <= 1
                        && (p.2 - q.2).abs() <= 1
                        && (p.3 - q.3).abs() <= 1
                        && p.4 == q.4
                })
        };
        let a = out.join("saved.audfrm");
        let t = Instant::now();
        af2_interop::audfrm::save(&mut st.session.clone(), st.session_base.as_ref(), &a)
            .expect("save .audfrm");
        let back = af2_interop::import(&a).expect("open .audfrm").session;
        // Does it mix the same? Its media are found by file.
        let by_path = |b: &Session| {
            let mut m = std::collections::HashMap::new();
            for x in &b.media {
                let p = x.path.as_ref();
                if let Some(o) = s
                    .media
                    .iter()
                    .find(|o| o.path.is_some() && o.path.as_ref() == p)
                {
                    if let Some(buf) = st.media_buffer(o.id) {
                        m.insert(x.id, buf);
                    }
                }
            }
            m
        };
        let null =
            |b: &Session, bufs: &std::collections::HashMap<af2_core::MediaId, Arc<AudioBuffer>>| {
                // `AF2_REAL_NOSTRETCH`: both without clip stretching.
                let flat = |s: &Session| {
                    let mut s = s.clone();
                    if std::env::var("AF2_REAL_NOSTRETCH").is_ok() {
                        s.tracks
                            .iter_mut()
                            .flat_map(|t| &mut t.clips)
                            .for_each(|c| c.props.stretch = Default::default());
                    }
                    s
                };
                let x = af2_engine::render(
                    af2_engine::mix_program(&flat(&s), &|m| st.media_buffer(m), rate),
                    rate,
                    0.0,
                    to,
                );
                let y = af2_engine::render(
                    af2_engine::mix_program(&flat(b), &|m| bufs.get(&m).cloned(), rate),
                    rate,
                    0.0,
                    to,
                );
                let (mut diff, mut energy) = (0f64, 0f64);
                for (p, q) in x.channels.iter().zip(&y.channels) {
                    for (u, v) in p.iter().zip(q) {
                        diff += ((u - v) as f64).powi(2);
                        energy += (*u as f64).powi(2);
                    }
                }
                10.0 * (energy / diff.max(1e-30)).log10()
            };
        eprintln!(
            "the reopened .audfrm mixes {:.1} dB below the session in difference",
            null(&back, &by_path(&back))
        );
        eprintln!(
            "saved and reopened .audfrm in {:.2} s: {} clips (was {})",
            t.elapsed().as_secs_f64(),
            count(&back),
            count(&s)
        );
        assert!(same(&back, &s));
        let x = out.join("saved.sesx");
        let t = Instant::now();
        af2_interop::sesx_out::export(&s, &x).expect("save .sesx");
        let back = af2_interop::import(&x).expect("open .sesx").session;
        eprintln!(
            "the reopened .sesx mixes {:.1} dB below the session in difference",
            null(&back, &by_path(&back))
        );
        eprintln!(
            "the session mixes {:.1} dB below itself in difference",
            null(&s, &by_path(&s))
        );
        eprintln!(
            "saved and reopened .sesx in {:.2} s: {} clips (was {})",
            t.elapsed().as_secs_f64(),
            count(&back),
            count(&s)
        );
        assert!(same(&back, &s));

        // Archive Session, then open the archive.
        let arc = out.join("archived.audarc");
        let ctx = egui::Context::default();
        let t = Instant::now();
        // `AF2_REAL_ARCHIVE` takes options away by name, to find what
        // changes the sound: notrim, keephidden, nobounce, float.
        let mut ao = crate::archive::Options::default();
        let take = std::env::var("AF2_REAL_ARCHIVE").unwrap_or_default();
        ao.trim &= !take.contains("notrim");
        ao.drop_hidden &= !take.contains("keephidden");
        ao.bounce_buses &= !take.contains("nobounce");
        ao.exact_float |= take.contains("float");
        eprintln!("archive options {ao:?}");
        crate::archive::start(&mut st, ao, arc.clone());
        while st.export.job.is_some() {
            poll(&mut st, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let size = std::fs::metadata(&arc).map(|m| m.len()).unwrap_or(0);
        eprintln!(
            "archived in {:.2} s: {:.0} MB",
            t.elapsed().as_secs_f64(),
            size as f64 / 1e6
        );
        let t = Instant::now();
        let opened = crate::archive::unpack(&arc).expect("unpack");
        let back = af2_interop::import(&opened).expect("open archive").session;
        let found = back
            .media
            .iter()
            .filter(|m| m.path.as_ref().is_some_and(|p| p.is_file()))
            .count();
        eprintln!(
            "unpacked and opened in {:.2} s: {} tracks, {} clips (was {} / {}), {found} of {} media files there",
            t.elapsed().as_secs_f64(),
            back.tracks.len(),
            count(&back),
            s.tracks.len(),
            count(&s),
            back.media.len()
        );
        assert!(opened.starts_with(&out), "unpacked in the scratch folder");
        assert_eq!(found, back.media.len());
        // The archive mixes like the session.
        let bufs: std::collections::HashMap<af2_core::MediaId, Arc<AudioBuffer>> = back
            .media
            .iter()
            .filter_map(|m| Some((m.id, Arc::new(af2_io::decode_file(m.path.as_ref()?).ok()?))))
            .collect();
        let a = af2_engine::render(
            af2_engine::mix_program(&s, &|m| st.media_buffer(m), rate),
            rate,
            0.0,
            to,
        );
        let b = af2_engine::render(
            af2_engine::mix_program(&back, &|m| bufs.get(&m).cloned(), rate),
            rate,
            0.0,
            to,
        );
        let (mut diff, mut energy) = (0f64, 0f64);
        for (x, y) in a.channels.iter().zip(&b.channels) {
            for (p, q) in x.iter().zip(y) {
                diff += ((p - q) as f64).powi(2);
                energy += (*p as f64).powi(2);
            }
        }
        eprintln!(
            "the archive's mix is {:.1} dB below the session's in difference",
            10.0 * (energy / diff.max(1e-30)).log10()
        );
    }

    /// Where a real session's mixdown time goes: the whole mix, then
    /// without effects, without stretching, and with neither.
    #[test]
    #[ignore]
    fn profile_the_mix_of_a_real_session() {
        use std::collections::HashMap;
        use std::time::Instant;
        let _ = super::real::scratch();
        let path = PathBuf::from(std::env::var("AF2_REAL_SESSION").expect("AF2_REAL_SESSION"));
        let st = super::real::open(&path);
        let s = st.session.clone();
        let media: HashMap<af2_core::MediaId, Arc<AudioBuffer>> = s
            .media
            .iter()
            .filter_map(|m| Some((m.id, st.media_buffer(m.id)?)))
            .collect();
        let rate = s.rate;
        let to = s.duration();
        let time = |what: &str, s: &Session| {
            let t = Instant::now();
            let p = af2_engine::mix_program(s, &|m| media.get(&m).cloned(), rate);
            let built = t.elapsed().as_secs_f64();
            let t = Instant::now();
            let mut sum = 0f64;
            af2_engine::render_each(p, rate, 0.0, to, false, |b| {
                sum += b.iter().map(|&v| v.abs() as f64).sum::<f64>();
                true
            });
            let took = t.elapsed().as_secs_f64();
            eprintln!("{what:<34} built {built:.2} s, rendered in {took:.2} s ({:.1}x real time), sum {sum:.3}", to / took);
        };
        time("as it is", &s);
        if let Ok(n) = std::env::var("AF2_REAL_REPEAT") {
            for _ in 1..n.parse::<usize>().unwrap_or(1) {
                time("as it is, again", &s);
            }
            return;
        }
        let mut dry = s.clone();
        dry.master_chain.clear();
        for t in &mut dry.tracks {
            t.chain.clear();
            for c in &mut t.clips {
                c.props.chain.clear();
            }
        }
        time("no effects", &dry);
        let mut flat = s.clone();
        for t in &mut flat.tracks {
            for c in &mut t.clips {
                c.props.stretch = Default::default();
            }
        }
        time("no stretching", &flat);
        for t in &mut dry.tracks {
            for c in &mut t.clips {
                c.props.stretch = Default::default();
            }
        }
        time("neither", &dry);
        let mut one = s.clone();
        for t in &mut one.tracks {
            t.lanes.clear();
            for c in &mut t.clips {
                c.props.lanes.clear();
            }
        }
        one.master_lanes.clear();
        time("no automation", &one);
        // Each kind of effect's share: the mix with that kind left out.
        let mut kinds: Vec<String> = s
            .tracks
            .iter()
            .flat_map(|t| {
                t.chain
                    .iter()
                    .chain(t.clips.iter().flat_map(|c| c.props.chain.iter()))
            })
            .chain(s.master_chain.iter())
            .filter(|e| !e.bypass)
            .map(|e| e.effect.clone())
            .collect();
        kinds.sort();
        kinds.dedup();
        for k in kinds {
            let mut w = s.clone();
            w.master_chain.retain(|e| e.effect != k);
            for t in &mut w.tracks {
                t.chain.retain(|e| e.effect != k);
                for c in &mut t.clips {
                    c.props.chain.retain(|e| e.effect != k);
                }
            }
            time(&format!("without {k}"), &w);
        }
    }

    /// Each track's peak in the mix (alone, through its buses and the
    /// master), with and without its own effects, to find what makes a
    /// real session's mix loud. `AF2_REAL_SESSION`, `AF2_REAL_OUT` as for
    /// `export_a_real_session`.
    #[test]
    #[ignore]
    fn track_levels_of_a_real_session() {
        use std::collections::HashMap;
        let _ = super::real::scratch();
        let path = PathBuf::from(std::env::var("AF2_REAL_SESSION").expect("AF2_REAL_SESSION"));
        let st = super::real::open(&path);
        let s = st.session.clone();
        let media: HashMap<af2_core::MediaId, Arc<AudioBuffer>> = s
            .media
            .iter()
            .filter_map(|m| Some((m.id, st.media_buffer(m.id)?)))
            .collect();
        let rate = s.rate;
        let peak = |s: &Session| {
            let b = af2_engine::render(
                af2_engine::mix_program(s, &|m| media.get(&m).cloned(), rate),
                rate,
                0.0,
                s.duration(),
            );
            let mut best = (0f32, 0usize);
            for c in &b.channels {
                for (i, &v) in c.iter().enumerate() {
                    if v.abs() > best.0 {
                        best = (v.abs(), i);
                    }
                }
            }
            (20.0 * best.0.max(1e-9).log10(), best.1 as f64 / rate as f64)
        };
        // One track looked at closely: each clip alone, straight to the
        // master and through its bus, with no effects anywhere.
        if let Ok(name) = std::env::var("AF2_REAL_TRACK") {
            let ti = s
                .tracks
                .iter()
                .position(|t| t.name == name)
                .expect("AF2_REAL_TRACK");
            let mut bare = only_track(&s, ti);
            bare.master_chain.clear();
            for t in &mut bare.tracks {
                t.chain.clear();
                t.lanes.clear();
            }
            for k in 0..bare.tracks[ti].clips.len() {
                let mut one = bare.clone();
                let c = one.tracks[ti].clips[k].clone();
                one.tracks[ti].clips = vec![c.clone()];
                let (p, at) = peak(&one);
                one.tracks[ti].output = None;
                let (pd, _) = peak(&one);
                // Only this track and its bus in the session.
                let mut two = bare.clone();
                two.tracks[ti].clips = vec![c.clone()];
                let keep = [two.tracks[ti].id, two.tracks[ti].output.unwrap_or(u64::MAX)];
                two.tracks.retain(|t| keep.contains(&t.id));
                let (p2, _) = peak(&two);
                let bus = two.tracks.iter().find(|t| t.kind == TrackKind::Bus).map(|b| {
                    format!("bus {} vol {} pan {} mute {} out {:?} sends {} lanes {} mono {} pol {} rack {:?}", b.name, b.volume_db, b.pan, b.mute, b.output, b.sends.len(), b.lanes.len(), b.mono, b.polarity, b.rack)
                });
                eprintln!("  just the track and its bus: {p2:+.2} dB; {bus:?}");
                let src = media.get(&c.media).map(|b| {
                    let a = (c.offset * b.rate as f64) as usize;
                    let e = ((c.offset + c.source_len()) * b.rate as f64) as usize;
                    let m = b
                        .channels
                        .iter()
                        .flat_map(|ch| ch[a.min(ch.len())..e.min(ch.len())].iter())
                        .fold(0f32, |m, &v| m.max(v.abs()));
                    20.0 * m.max(1e-9).log10()
                });
                eprintln!(
                    "clip {k} at {:.3} s: through its bus {p:+.2} dB at {at:.3} s, to the master {pd:+.2} dB; source peak {src:?} dB, gain {:+.2} dB, props {:?}",
                    c.start, c.gain_db, c.props
                );
            }
            return;
        }
        let tracks = stem_tracks(&s);
        let rows: Vec<String> = std::thread::scope(|sc| {
            let hs: Vec<_> = tracks
                .iter()
                .map(|&ti| {
                    let (s, peak) = (&s, &peak);
                    sc.spawn(move || {
                        let alone = only_track(s, ti);
                        let (p, at) = peak(&alone);
                        let mut dry = alone.clone();
                        dry.tracks[ti].chain.clear();
                        let (pd, _) = peak(&dry);
                        let mut bare = alone;
                        bare.master_chain.clear();
                        for t in &mut bare.tracks {
                            t.chain.clear();
                        }
                        let (pb, _) = peak(&bare);
                        let t = &s.tracks[ti];
                        format!(
                            "{:<24} peak {p:+6.2} dB at {at:6.2} s | without its effects {pd:+6.2} | with no effects anywhere {pb:+6.2} | vol {:+.1} out {:?} fx {:?}",
                            t.name,
                            t.volume_db,
                            t.output.and_then(|o| s.tracks.iter().find(|b| b.id == o)).map(|b| b.name.clone()),
                            t.chain.iter().map(|c| format!("{}{}", c.effect, if c.bypass { "(off)" } else { "" })).collect::<Vec<_>>()
                        )
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for r in rows {
            eprintln!("{r}");
        }
        eprintln!(
            "master fx {:?}",
            s.master_chain.iter().map(|c| &c.effect).collect::<Vec<_>>()
        );
    }

    #[test]
    fn recent_folders_keep_the_latest_first_without_repeats() {
        let mut p = ExportPrefs::default();
        for f in ["a", "b", "a", "c"] {
            p.used_folder(Path::new(f));
        }
        assert_eq!(
            p.recent,
            vec![PathBuf::from("c"), PathBuf::from("a"), PathBuf::from("b")]
        );
        assert_eq!(p.folder, Some(PathBuf::from("c")));
        for i in 0..20 {
            p.used_folder(&PathBuf::from(format!("f{i}")));
        }
        assert_eq!(p.recent.len(), RECENT_FOLDERS);
        // Old settings files without the list still load.
        let old: ExportPrefs = serde_json::from_str(r#"{"folder":"x"}"#).unwrap();
        assert!(old.recent.is_empty());
        assert!(is_save(Purpose::SaveDoc(1)) && !is_save(Purpose::Mixdown));
    }

    #[test]
    fn a_long_path_is_cut_in_the_middle() {
        assert_eq!(short_path("C:/a", 10), "C:/a");
        let s = short_path("B:/NASH/Documents/Projects/Untitled Session 1630", 21);
        assert_eq!(s.chars().count(), 21);
        assert!(s.starts_with("B:/NASH") && s.ends_with("1630"));
    }

    #[test]
    fn stems_take_unmuted_tracks_with_clips_and_ignore_solo() {
        let mut s = Session::default();
        let m = s.alloc_id();
        s.media.push(af2_core::MediaItem {
            id: m,
            name: "a".into(),
            path: None,
            duration: 1.0,
            rate: 48_000,
            channels: 2,
            ext_id: None,
        });
        let ids: Vec<_> = s.tracks.iter().map(|t| t.id).collect();
        s.add_clip(ids[0], m, 0.0);
        s.add_clip(ids[1], m, 1.0);
        s.add_clip(ids[2], m, 2.0);
        s.tracks[1].mute = true;
        s.tracks[2].solo = true;
        assert_eq!(stem_tracks(&s), vec![0, 2]);
        let only = only_track(&s, 0);
        assert!(!only.tracks[0].mute);
        assert!(only.tracks[2].mute);
        assert!(only.tracks.iter().all(|t| !t.solo));
        assert!(only.audible(&only.tracks[0]));
        assert!(!only.audible(&only.tracks[2]));
    }

    #[test]
    fn prefs_round_trip_per_format() {
        let mut p = ExportPrefs {
            container: Container::Flac,
            ..Default::default()
        };
        p.flac.flac_level = 8;
        p.wav.format = SampleFormat::F32;
        p.loudness = Loudness::Preset(2);
        let back: ExportPrefs = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        let o = back.options();
        assert_eq!(o.container, Container::Flac);
        assert_eq!(o.flac_level, 8);
        assert_eq!(o.loudness.unwrap().lufs, -16.0);
        // Old or partial files still load.
        let partial: ExportPrefs = serde_json::from_str(r#"{"container":"Wav"}"#).unwrap();
        assert_eq!(partial.flac.flac_level, 8);
        assert_eq!(partial.mp3.mp3, ex::mp3::Mp3Settings::default());
        // MP3 keeps its own mode and bitrate.
        let mut m = ExportPrefs {
            container: Container::Mp3,
            ..Default::default()
        };
        m.mp3.mp3.mode = ex::mp3::Mp3Mode::Vbr;
        m.mp3.mp3.vbr_quality = 0;
        let back: ExportPrefs = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        let o = back.options();
        assert_eq!(
            (o.container, o.mp3.mode, o.mp3.vbr_quality),
            (Container::Mp3, ex::mp3::Mp3Mode::Vbr, 0)
        );
        assert_eq!(back.flac.mp3, ex::mp3::Mp3Settings::default());
    }

    #[test]
    fn typed_extension_names() {
        assert_eq!(with_ext("Take 1.wav", Container::Flac), "Take 1.flac");
        assert_eq!(with_ext("Take", Container::Wav), "Take.wav");
        assert_eq!(
            with_ext("Song v1.2 Mixdown", Container::Wav),
            "Song v1.2 Mixdown.wav"
        );
        assert_eq!(
            with_ext("Song v1.2 Mixdown.wav", Container::Flac),
            "Song v1.2 Mixdown.flac"
        );
        assert_eq!(with_ext("Take 1.flac", Container::Mp3), "Take 1.mp3");
        assert_eq!(with_ext("Take 1.mp3", Container::Wav), "Take 1.wav");
    }

    /// Runs a mixdown job to its end the way the app does each frame.
    #[test]
    fn a_cancelled_or_failed_save_leaves_the_file_it_was_going_over() {
        let dir = std::env::temp_dir().join(format!("af2-over-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("song.flac");
        std::fs::write(&p, b"the one from before").unwrap();
        let buf = AudioBuffer::new(48_000, 2, 480_000);
        let (done, cancel) = (AtomicU64::new(0), AtomicBool::new(true));
        let save = |done: &AtomicU64, cancel: &AtomicBool| {
            let o = Options { container: Container::Flac, ..Options::default() };
            write_buffer(&p, &buf, &o, &Meta::default(), 480_000, done, cancel)
        };
        assert_eq!(save(&done, &cancel).err().as_deref(), Some("Cancelled."));
        assert_eq!(std::fs::read(&p).unwrap(), b"the one from before");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing left behind");
        cancel.store(false, Ordering::Relaxed);
        let rep = save(&done, &cancel).unwrap();
        assert_eq!(rep.path, p);
        assert_eq!(done.load(Ordering::Relaxed), 480_000);
        assert_eq!(af2_io::decode_file(&p).unwrap().frames(), 480_000);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn finish_mixdown(st: &mut State, path: &Path, secs: usize) {
        let ctx = egui::Context::default();
        let p2 = path.to_path_buf();
        let read_back = st.doc_for_path(path).is_some();
        spawn(
            st,
            "Exporting".into(),
            1,
            Then::Mixdown(path.to_path_buf()),
            false,
            move |_, _| {
                let buf = AudioBuffer::new(48_000, 2, 48_000 * secs);
                let r = ex::export_buffer(&p2, &buf, &Options::default(), &Meta::default())?;
                let reload = read_back.then(|| af2_io::open_file(&p2).unwrap().buf);
                Ok(Done {
                    reports: vec![r],
                    reload,
                    note: None,
                })
            },
            vec![],
        );
        for _ in 0..500 {
            poll(st, &ctx);
            st.poll_jobs();
            if st.export.job.is_none() && st.jobs.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A write that fails partway leaves the file it was to replace as it
    /// was, and no staging file behind; one that works replaces it.
    #[test]
    fn a_failed_staged_write_leaves_the_target_as_it_was() {
        let dir = std::env::temp_dir().join(format!("af2-staged-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("Take.wav");
        std::fs::write(&target, b"the original").unwrap();
        let r: Result<(), String> = write_staged(std::slice::from_ref(&target), |tmp| {
            std::fs::write(&tmp[0], b"half").unwrap();
            Err(format!("Could not write {}: disk full", tmp[0].display()))
        });
        let e = r.unwrap_err();
        assert!(e.contains("Take.wav") && !e.contains(".saving-"), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"the original");
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("Take.wav")]);
        write_staged(std::slice::from_ref(&target), |tmp| {
            std::fs::write(&tmp[0], b"the new take").map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"the new take");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// File > Save over a file whose write fails (here the staging file
    /// can't be made): the file on disk is byte for byte what it was.
    #[test]
    fn a_failed_save_keeps_the_original_file() {
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("af2-save-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Take.wav");
        let old = AudioBuffer::new(48_000, 2, 4_800);
        ex::export_buffer(&path, &old, &Options::default(), &Meta::default()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let mut st = State::new();
        let id = st.add_doc(
            "Take.wav".into(),
            Some(path.clone()),
            AudioBuffer::new(48_000, 2, 48_000),
        );
        let save = |st: &mut State| {
            start_save_doc(st, id, path.clone(), Options::default());
            for _ in 0..500 {
                poll(st, &ctx);
                if st.export.job.is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(st.export.job.is_none());
        };
        let blocker = staging_path(&path);
        std::fs::create_dir_all(&blocker).unwrap();
        save(&mut st);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_dir(&blocker).unwrap();
        // With nothing in the way the save goes through.
        save(&mut st);
        assert_ne!(std::fs::read(&path).unwrap(), before);
        assert_eq!(af2_io::decode_file(&path).unwrap().frames(), 48_000);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_mixdown_opens_in_the_waveform_editor_even_when_exported_again() {
        let dir = std::env::temp_dir().join(format!("af2-mixdown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Song v1.2 Mixdown.wav");
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        finish_mixdown(&mut st, &path, 1);
        assert_eq!(st.mode, Mode::Waveform);
        let d = st.doc().expect("the mixdown is the file in front");
        assert_eq!(d.path.as_deref(), Some(path.as_path()));
        assert!((d.duration() - 1.0).abs() < 1e-3);
        // Exported again over the same file (the session changed): the
        // editor shows the new file, not the one it had open.
        st.mode = Mode::Multitrack;
        finish_mixdown(&mut st, &path, 2);
        assert_eq!(st.mode, Mode::Waveform);
        let d = st.doc().unwrap();
        assert_eq!(d.path.as_deref(), Some(path.as_path()));
        assert!((d.duration() - 2.0).abs() < 1e-3, "{}", d.duration());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod mixdown_focus_tests {
    use super::*;

    /// A session with one audio clip (its file on disk) and one MIDI clip,
    /// mixed down through the dialog's own start: the Waveform editor
    /// ends up showing the mixdown, never an empty editor.
    #[test]
    fn a_mixdown_of_a_session_clip_and_a_midi_clip_opens_in_the_editor() {
        crate::fx::register();
        let dir = std::env::temp_dir().join(format!("af2-mixfocus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clip_file = dir.join("clip.wav");
        let mut buf = AudioBuffer::new(48_000, 2, 24_000);
        for ch in &mut buf.channels {
            for (i, s) in ch.iter_mut().enumerate() {
                *s = ((i as f32) * 0.05).sin() * 0.2;
            }
        }
        af2_io::write_wav(&clip_file, &buf, af2_io::WavFormat::Float32).unwrap();
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        let doc = st.add_doc("clip.wav".into(), Some(clip_file.clone()), buf);
        let t = st.add_track_kind(TrackKind::Audio);
        st.place_doc(doc, t, 0.0);
        let m = st.add_track_kind(TrackKind::Midi);
        let id = st.session.alloc_id();
        let mut clip = af2_core::midi::MidiClip::new(id, "Riff", 0.0, 1.0);
        clip.notes.push(af2_core::midi::MidiNote {
            pitch: 60,
            start: 0.0,
            length: 0.5,
            velocity: 100,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        });
        st.session.track_mut(m).unwrap().midi.push(clip);
        st.current = Some(doc);
        // A long, fully wet reverb on the audio track rings past the end.
        let mut verb = crate::rack::new_slot(af2_fx::effects::studio::ID);
        verb.values = vec![
            100.0, 10_000.0, 20.0, 100.0, 20_000.0, 20.0, 0.0, 50.0, 100.0, 100.0,
        ];
        st.session.track_mut(t).unwrap().chain.push(verb);
        // Mixdown Session to New File (the Multitrack menus): the new file
        // is the one the editor shows, with no file open before.
        st.current = None;
        // Cancelled: nothing is added and nothing else changes.
        let docs_before = st.docs.len();
        crate::lane_menu::mixdown_new(&mut st, MixRange::Session, false);
        assert!(st.export.job.is_some(), "it mixes in the background");
        st.export.job.as_ref().unwrap().cancel.store(true, Ordering::Relaxed);
        let ctx0 = egui::Context::default();
        for _ in 0..2000 {
            poll(&mut st, &ctx0);
            if st.export.job.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(st.export.job.is_none(), "a cancelled mixdown stops");
        assert_eq!(st.docs.len(), docs_before, "a cancelled mixdown adds no file");
        assert_eq!(st.mode, Mode::Multitrack);
        // Run to the end: the new file is in front.
        crate::lane_menu::mixdown_new(&mut st, MixRange::Session, false);
        for _ in 0..4000 {
            poll(&mut st, &ctx0);
            if st.export.job.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(st.mode, Mode::Waveform);
        let d = st.doc().expect("the new mixdown is in front");
        assert!(
            d.name.ends_with("Mixdown") && d.path.is_none(),
            "{}",
            d.name
        );
        assert!(d.dirty, "not saved yet: closing it asks to save");
        let end = st.session.duration();
        let d = st.doc().unwrap();
        assert!(
            end > 0.4 && d.duration() > end + 3.0 && d.duration() < end + 30.0,
            "the whole session rings out: {} of {end} s",
            d.duration()
        );
        st.mode = Mode::Multitrack;
        st.current = Some(doc);

        // Export Mixdown (to a file, through the dialog).
        let out = dir.join("Session Mixdown.wav");
        st.export.purpose = Some(Purpose::Mixdown);
        st.export.prefs = Some(ExportPrefs::default());
        // Cancelled while going over older files, the mix and the stems
        // alike: they stay as they were, with nothing left beside them.
        std::fs::write(&out, b"the older mix").unwrap();
        let files = || std::fs::read_dir(&dir).unwrap().count();
        let before = files();
        for purpose in [Purpose::Mixdown, Purpose::Stems] {
            st.export.purpose = Some(purpose);
            start(&mut st, vec![out.clone()]);
            st.export.job.as_ref().unwrap().cancel.store(true, Ordering::Relaxed);
            for _ in 0..2000 {
                poll(&mut st, &ctx0);
                if st.export.job.is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(st.export.job.is_none());
            assert_eq!(std::fs::read(&out).unwrap(), b"the older mix");
            assert_eq!(files(), before);
            st.export.prefs = Some(ExportPrefs::default());
        }
        st.mode = Mode::Multitrack;
        st.export.purpose = Some(Purpose::Mixdown);
        start(&mut st, vec![out.clone()]);
        let ctx = egui::Context::default();
        for _ in 0..2000 {
            poll(&mut st, &ctx);
            st.poll_jobs();
            if st.export.job.is_none() && st.jobs.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(st.mode, Mode::Waveform);
        let shown = st.doc().and_then(|d| d.path.clone());
        assert_eq!(
            shown.as_deref(),
            Some(out.as_path()),
            "toasts: {:?}",
            st.toasts.iter().map(|t| t.text.clone()).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Studio Reverb at its longest decay, fully wet, on the last
    /// clip's track, on a bus it feeds, on the master or in the clip's own
    /// rack: the mixdown's tail lasts until the output really falls under
    /// the floor (about -90 dBFS), the point a long plain render finds.
    #[test]
    fn a_long_studio_reverb_tail_is_kept_until_it_falls_under_the_floor() {
        use af2_core::session::{Clip, MediaItem};
        crate::fx::register();
        const RATE: u32 = 8000;
        let verb = || af2_core::EffectSlot {
            position: None,
            sidechain: None,
            effect: af2_fx::effects::studio::ID.into(),
            values: vec![
                100.0, 10_000.0, 20.0, 100.0, 20_000.0, 20.0, 0.0, 50.0, 100.0, 100.0,
            ],
            bypass: false,
            data: None,
            ext_id: None,
        };
        let tail = af2_engine::Tail::MIXDOWN;
        // (A clip's own rack stops at the clip's end, live and mixed down,
        // as clip effects do in the leading editor: not tested here.)
        for place in ["track", "bus", "master"] {
            let mut s = af2_core::Session::new("tail", RATE, 0);
            let t = s.add_track_of(TrackKind::Audio);
            let n = RATE as usize / 5;
            let sig: Vec<f32> = (0..n)
                .map(|i| (((i as f32 * 12.9898).sin() * 43758.547).fract() - 0.5) * 0.9)
                .collect();
            let m = s.alloc_id();
            s.media.push(MediaItem {
                id: m,
                name: "m".into(),
                path: None,
                duration: n as f64 / RATE as f64,
                rate: RATE,
                channels: 2,
                ext_id: None,
            });
            let buf = std::sync::Arc::new(AudioBuffer {
                rate: RATE,
                channels: vec![af2_core::Chan::from(sig.clone()), af2_core::Chan::from(sig)],
            });
            let cid = s.alloc_id();
            s.track_mut(t).unwrap().clips.push(Clip {
                props: Default::default(),
                id: cid,
                media: m,
                name: "c".into(),
                start: 0.0,
                offset: 0.0,
                length: n as f64 / RATE as f64,
                gain_db: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
                muted: false,
                ext_id: None,
            });
            match place {
                "track" => s.track_mut(t).unwrap().chain.push(verb()),
                "bus" => {
                    let b = s.add_track_of(TrackKind::Bus);
                    s.track_mut(b).unwrap().chain.push(verb());
                    s.track_mut(t).unwrap().output = Some(b);
                }
                _ => s.master_chain.push(verb()),
            }
            let end = s.duration();
            let render = |to: f64, tail: Option<af2_engine::Tail>| {
                let b = buf.clone();
                let p = af2_engine::mix_program(&s, &move |_| Some(b.clone()), RATE);
                let mut out = Vec::new();
                af2_engine::render_each_tail(p, RATE, 0.0, to, false, tail, |x| {
                    out.extend_from_slice(x);
                    true
                });
                out
            };
            // Where the sound really ends: the last frame over the floor in
            // a plain render that runs on to the cap.
            let long = render(end + tail.max, None);
            let last = long
                .chunks(2)
                .rposition(|fr| fr.iter().any(|x| x.abs() > tail.floor))
                .map_or(0, |i| i + 1);
            let out = render(end, Some(tail));
            let frames = out.len() / 2;
            let rings = last as f64 / RATE as f64 - end;
            assert!(
                rings > 3.0,
                "{place}: the reverb rings for seconds: {rings}"
            );
            assert!(
                frames + 1 >= last,
                "{place}: tail cut at {:.2} s, the sound lasts to {:.2} s",
                frames as f64 / RATE as f64,
                last as f64 / RATE as f64
            );
            assert!(
                (frames as f64 / RATE as f64) < end + tail.max,
                "{place}: it ends when silent, not at the cap"
            );
        }
    }
}
