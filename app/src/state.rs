// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Everything the app knows that is not drawing: open files, the
//! multitrack session, undo histories, the transport and background jobs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use af2_core::session::{Marker, MediaItem};
use af2_core::{AudioBuffer, History, MediaId, Range, Session};
use af2_dsp::{Effect, Peaks};
use af2_engine::Engine;

use crate::i18n::tr;
use crate::theme::Theme;

pub type DocId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    Waveform,
    Multitrack,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub start: f64,
    pub len: f64,
}

impl View {
    pub fn fit(dur: f64) -> View {
        View {
            start: 0.0,
            len: dur.max(0.0005),
        }
    }
    /// Keeps the view inside the file: never wider than it, never
    /// scrolled past either end, as in the leading editor.
    pub fn clamp_to(&mut self, total: f64) {
        let total = total.max(1e-7);
        if !self.len.is_finite() || self.len <= 0.0 {
            self.len = total;
        }
        self.len = self.len.min(total);
        self.start = self.start.clamp(0.0, total - self.len);
    }
}

/// One audio file open for editing.
pub struct Doc {
    pub id: DocId,
    pub name: String,
    pub path: Option<PathBuf>,
    pub buf: Arc<AudioBuffer>,
    pub peaks: Arc<Peaks>,
    /// Undo steps: the audio and the markers as they were before each
    /// (the audio as only the part an edit changed, when that is small).
    /// Undo steps: the audio, the markers and the speaker layout as they
    /// were before each.
    pub history: History<(crate::undo_audio::Before, Vec<Marker>, Option<u32>)>,
    pub dirty: bool,
    pub view: View,
    /// Time selection in seconds.
    pub sel: Option<(f64, f64)>,
    pub cursor: f64,
    pub markers: Vec<Marker>,
    /// Bumps on every change, for caches (peaks, spectrogram, program).
    pub version: u64,
    /// Spectral display open under the waveform.
    pub spectral: bool,
    /// Display-only amplitude zoom of the waveform (about 0.25, +12 dB of
    /// headroom shown, to 16).
    pub amp: f32,
    /// The spectral selection (time x frequency shapes).
    pub spec_sel: crate::spectral_select::SpecSel,
    /// Tags and the markers/chapters found in the file when it was opened.
    pub info: af2_io::meta::FileInfo,
    /// Made with New Audio File at this bit depth (Save As starts there).
    pub new_bits: Option<u16>,
    /// Which channels are switched on in the Waveform editor (heard and
    /// edited). A view setting: never saved into the file.
    pub chans: crate::wave_channels::ChannelSet,
    /// The WAV speaker mask of the file's channels when it is known
    /// (Spatialize to Surround sets it). Only used while it names as many
    /// channels as the file has.
    pub channel_mask: Option<u32>,
    /// Takes recorded into it that are not saved yet: their copies on disk
    /// (gone once the file is saved or closed).
    pub copies: Vec<Arc<af2_engine::safety::SafetyCopy>>,
}

/// `clip` at `rate` with `channels` channels, ready to put into a file.
fn fitted(clip: &AudioBuffer, rate: u32, channels: usize) -> AudioBuffer {
    if clip.rate == rate {
        af2_dsp::resample::remix(clip, channels)
    } else {
        af2_dsp::resample::remix(&af2_dsp::resample::resample(clip, rate), channels)
    }
}

impl Doc {
    #[cfg(test)]
    pub fn new(id: DocId, name: String, path: Option<PathBuf>, buf: AudioBuffer) -> Doc {
        let peaks = Peaks::build(&buf);
        Doc::with_peaks(id, name, path, buf, peaks)
    }

    /// [`Doc::new`] with `buf`'s peaks already made.
    pub fn with_peaks(
        id: DocId,
        name: String,
        path: Option<PathBuf>,
        buf: AudioBuffer,
        peaks: Peaks,
    ) -> Doc {
        let peaks = Arc::new(peaks);
        let dur = buf.duration_secs();
        let chans = crate::wave_channels::ChannelSet::all(buf.num_channels());
        Doc {
            chans,
            channel_mask: None,
            copies: Vec::new(),
            id,
            name,
            path,
            buf: Arc::new(buf),
            peaks,
            history: History::new(100),
            new_bits: None,
            dirty: false,
            view: View::fit(dur),
            sel: None,
            cursor: 0.0,
            markers: Vec::new(),
            version: 1,
            spectral: true,
            amp: 1.0,
            spec_sel: Default::default(),
            info: Default::default(),
        }
    }

    pub fn duration(&self) -> f64 {
        self.buf.duration_secs()
    }

    /// [`Doc::channel_mask`] when it fits the channels the file has now.
    pub fn speaker_mask(&self) -> Option<u32> {
        let n = self.buf.num_channels();
        self.channel_mask
            .filter(|m| n > 2 && m.count_ones() as usize == n)
    }

    pub fn frames_of(&self, (a, b): (f64, f64)) -> Range {
        let r = self.buf.rate as f64;
        Range::new(
            (a * r).round().max(0.0) as usize,
            (b * r).round().max(0.0) as usize,
        )
        .clamp(self.buf.frames())
    }

    /// The selection, or the whole file when nothing is selected.
    pub fn target(&self) -> Range {
        match self.sel {
            Some(s) if (s.1 - s.0).abs() > 1e-6 => self.frames_of(s),
            _ => Range::new(0, self.buf.frames()),
        }
    }

    /// Replaces the audio, keeping the old version (and the markers as
    /// they were) for undo.
    pub fn set_buffer(&mut self, label: &str, buf: AudioBuffer) {
        let peaks = Peaks::build(&buf);
        self.set_buffer_peaks(label, buf, peaks);
    }

    /// [`Doc::set_buffer`] with `buf`'s peaks already made.
    pub fn set_buffer_peaks(&mut self, label: &str, buf: AudioBuffer, peaks: Peaks) {
        let buf = Arc::new(buf);
        let before = crate::undo_audio::Before::of(&self.buf, &buf);
        self.set_ready(label, buf, peaks, before);
    }

    /// [`Doc::set_buffer`] with everything already made: `before` is what
    /// undo keeps of the audio there is now.
    pub fn set_ready(
        &mut self,
        label: &str,
        buf: Arc<AudioBuffer>,
        peaks: Peaks,
        before: crate::undo_audio::Before,
    ) {
        self.history
            .push(label, (before, self.markers.clone(), self.channel_mask));
        self.trim_history();
        self.buf = buf;
        self.peaks = Arc::new(peaks);
        self.changed();
    }

    /// Forgets the oldest undo steps while the history holds more audio
    /// than [`crate::memstat::undo_budget`] (the newest is always kept).
    fn trim_history(&mut self) {
        self.trim_history_to(crate::memstat::undo_budget());
    }

    pub(crate) fn trim_history_to(&mut self, budget: usize) {
        let weigh = |h: &History<(crate::undo_audio::Before, Vec<Marker>, Option<u32>)>| {
            h.states().map(|(b, ..)| b.bytes()).sum::<usize>()
        };
        while self.history.undo_len() > 1 && weigh(&self.history) > budget {
            self.history.drop_oldest();
        }
    }

    /// [`Doc::set_buffer`] for an edit that put `new_len` frames in place
    /// of the frames `r`: the markers move with the audio (see
    /// [`Doc::markers_follow`]), and undo brings them back with it.
    pub fn set_buffer_moving(&mut self, label: &str, buf: AudioBuffer, r: Range, new_len: usize) {
        let before = self.markers.clone();
        self.markers_follow(r, new_len);
        let moved = std::mem::replace(&mut self.markers, before);
        self.set_buffer(label, buf);
        self.markers = moved;
    }

    /// Changes the markers as one undo step (they are saved in the file,
    /// so the file then has unsaved changes).
    pub fn edit_markers(&mut self, label: &str, f: impl FnOnce(&mut Vec<Marker>)) {
        let before = self.markers.clone();
        f(&mut self.markers);
        if self.markers != before {
            self.history
                .push(label, (crate::undo_audio::Before::Same, before, self.channel_mask));
            self.dirty = true;
            self.version += 1;
        }
    }

    /// The markers after an edit that put `new_len` frames in place of the
    /// frames `r` (at the rate the file has before it): those after it
    /// move with the audio, those inside stay with it (squeezed or
    /// stretched), and cues in a part taken out go with it.
    pub fn markers_follow(&mut self, r: Range, new_len: usize) {
        let rate = f64::from(self.buf.rate.max(1));
        let (a, b) = (r.start as f64 / rate, r.end as f64 / rate);
        let n = new_len as f64 / rate;
        if (n - (b - a)).abs() < 1e-12 {
            return;
        }
        let map = |t: f64| {
            if t < a {
                t
            } else if t >= b {
                t + n - (b - a)
            } else {
                a + (t - a) * n / (b - a)
            }
        };
        self.markers.retain_mut(|m| {
            let gone = n == 0.0 && m.time >= a && m.time < b;
            let end = map(m.time + m.length);
            m.time = map(m.time);
            m.length = (end - m.time).max(0.0);
            // A range keeps what is left of it.
            !(gone && m.length <= 1e-9)
        });
    }

    /// [`Doc::set_buffer`] for an edit of the channels that are on: the
    /// channels switched off keep their audio, and the history names the
    /// channels edited.
    pub fn set_buffer_on(&mut self, label: &str, buf: AudioBuffer) {
        let buf = self.chans.merge(&self.buf, buf);
        let label = format!("{label}{}", self.chans.edit_suffix());
        self.set_buffer(&label, buf);
    }

    fn after_change(&mut self) {
        self.peaks = Arc::new(Peaks::build(&self.buf));
        self.changed();
    }

    fn changed(&mut self) {
        self.chans = self.chans.fit(self.buf.num_channels());
        self.dirty = true;
        self.version += 1;
        let d = self.duration();
        self.cursor = self.cursor.min(d);
        if let Some((a, b)) = self.sel {
            self.sel = Some((a.min(d), b.min(d)));
        }
    }

    pub fn undo(&mut self) -> bool {
        let (now, marks, mask) = (self.buf.clone(), self.markers.clone(), self.channel_mask);
        let step = self.history.undo_with(|(before, m, k)| {
            let (b, keep) = before.restore(&now);
            ((keep, marks, mask), (b, m, k))
        });
        match step {
            Some((b, m, k)) => {
                self.buf = b;
                self.markers = m;
                self.channel_mask = k;
                self.after_change();
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        let (now, marks, mask) = (self.buf.clone(), self.markers.clone(), self.channel_mask);
        let step = self.history.redo_with(|(after, m, k)| {
            let (b, keep) = after.restore(&now);
            ((keep, marks, mask), (b, m, k))
        });
        match step {
            Some((b, m, k)) => {
                self.buf = b;
                self.markers = m;
                self.channel_mask = k;
                self.after_change();
                true
            }
            None => false,
        }
    }
}

pub enum Job {
    /// A file decoding in the background (copied into the session folder
    /// first when it is going into a saved session). The result carries
    /// the path it was opened from.
    Load {
        path: PathBuf,
        rx: Receiver<(PathBuf, Result<af2_io::Opened, String>)>,
        /// Put it on this track at this time when done.
        place: Option<(af2_core::TrackId, f64)>,
        /// The import batch and slot it belongs to.
        batch: Option<(u64, usize)>,
    },
}

impl Job {
    pub fn path(&self) -> &Path {
        match self {
            Job::Load { path, .. } => path,
        }
    }
}

pub struct Toast {
    pub text: String,
    pub at: Instant,
    pub error: bool,
    /// A finished file: the message offers to show it.
    pub reveal: Option<PathBuf>,
    /// Something the message offers to do, as a button beside it.
    pub action: Option<ToastAction>,
}

/// What a message's button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastAction {
    TurnOn3d,
}

/// How often the playing mix is rebuilt while notes are dragged.
pub const DRAG_REBUILD: Duration = Duration::from_millis(100);

pub struct State {
    pub mode: Mode,
    pub docs: Vec<Doc>,
    pub current: Option<DocId>,
    next_doc: DocId,
    pub jobs: Vec<Job>,

    pub session: Session,
    pub session_history: History<Session>,
    pub session_path: Option<PathBuf>,
    pub session_dirty: bool,
    pub session_version: u64,
    pub session_view: View,
    pub session_sel: Option<(f64, f64)>,
    pub session_cursor: f64,
    pub selected_clip: Option<af2_core::ClipId>,
    /// Every selected clip, while there are several (see `clip_ops`).
    pub clip_sel: Vec<af2_core::ClipId>,
    /// Clips copied in the Multitrack editor.
    pub clip_board: Option<crate::clip_ops::ClipBoard>,
    pub selected_track: Option<af2_core::TrackId>,
    /// Session media id to open document.
    pub media_docs: HashMap<MediaId, DocId>,

    pub engine: Option<Engine>,
    pub engine_error: Option<String>,
    /// Waits between attempts to open the audio device again after it
    /// went away or would not open.
    pub audio_retry: af2_engine::health::Backoff,
    pub(crate) program_key: (Mode, DocId, u64, u64, u64),
    /// The session the playing mix was built from, less what does not
    /// change the sound (see `audio_view`).
    program_session: Option<Session>,
    program_docs: u64,
    /// The Waveform editor's rack as the playing program last took it
    /// (see [`State::file_fx_key`]); held still while a control is dragged.
    file_fx_key: u64,
    /// The Waveform editor plays through the file's rack (a one-track mix
    /// of the file), so slot changes can go to it live.
    pub file_live: bool,
    /// Pre-rendered tracks (see `prerender`).
    pub prerender: crate::prerender::Prerender,
    /// Where playback began, shown on the ruler while playing or paused;
    /// Stop folds it into the playhead.
    pub start_marker: Option<f64>,
    /// Paused: the playhead and the start marker stay; Play continues.
    pub paused: bool,
    /// Playback this side started and has not yet seen stop (the audio
    /// thread may stop on its own at the end).
    transport_live: bool,
    /// Automation writing and lane display (see `mixing`).
    pub mixing: crate::mixing::Mixing,
    /// Tracks unfolded into their layers (see `layers`).
    pub layers: crate::layers::LayersUi,
    /// MIDI input for armed MIDI tracks (see `midi_in`).
    pub midi: crate::midi_in::MidiIn,
    /// The MIDI track whose built-in synth's settings window is open.
    pub synth_editor: Option<af2_core::TrackId>,
    /// A new selection taking over the loop while playing.
    loop_watch: crate::transport::Settle,
    /// The Waveform editor's heads-up level knob.
    pub level_hud: crate::level_hud::LevelHud,
    /// Seconds of held Left/Right since playback last skipped along.
    scrub_clock: f64,
    /// When the app started (the clock for settling a new loop).
    born: Instant,
    /// `born` seconds at the last tick.
    last_tick: f64,
    pub return_on_stop: bool,
    /// The main meter's shown peaks (linear, after its ballistics): what
    /// the HUD, the master fader and the master rack follow.
    pub meter: (f32, f32),
    /// The main meter's ballistics (peak, RMS, hold lines, clip latches).
    pub levels: crate::meters::Stereo,
    /// A surround file in the Waveform editor: one meter per channel,
    /// before the fold (empty otherwise).
    pub src_levels: Vec<crate::meters::Channel>,
    /// When the meters last moved on, for their per-second fall.
    meter_at: Option<Instant>,
    /// Motion and music state for the HUD chrome.
    pub fx: crate::hud::Fx,
    /// The workspace on screen, and one the toolbar asked to switch to.
    pub workspace: crate::workspace::Workspace,
    pub want_workspace: Option<crate::workspace::Workspace>,
    /// What is being typed into the time display, while it is.
    pub time_edit: Option<String>,
    pub reset_workspace: bool,
    /// Visual effects: 0 Auto (cut back when frames are slow), 1 Full, 2 Lite.
    pub visuals_mode: u8,
    /// Auto mode decided this device needs the lighter look.
    pub visuals_lite: bool,

    /// The Waveform editor's five clipboards (Ctrl+1 to Ctrl+5 pick one),
    /// and the one Copy and Paste use now.
    pub clipboards: [Option<AudioBuffer>; 5],
    pub clip_slot: usize,
    /// Counts copies (audio or clips), so the window can mark each on the
    /// system clipboard: Windows only reports Ctrl+V while that holds text.
    pub copies: u64,
    /// The export dialog and any export running.
    pub export: crate::export::ExportUi,
    /// File > Export Session Audio (the archive is one of its choices).
    pub archive: crate::archive::ArchiveUi,
    /// Session clips: renders running and what was said.
    pub linked: crate::linked::LinkedUi,
    /// The Video panel and the video track's pictures.
    pub video: crate::video::VideoUi,
    /// The last effect applied and its settings, for Repeat Last Effect.
    pub last_effect: Option<(Effect, Vec<f32>)>,
    /// Set when the last effect was a Spectral Repair heal (the brush,
    /// Auto Heal or the window's Render), with its settings: Repeat Last
    /// Effect heals again with them. Cleared by any other effect.
    pub last_heal: Option<crate::spectral_repair::RepairPrefs>,
    /// The last effects applied from an effect window or the file's
    /// rack, for Repeat Last Effect: the chain, the rack's levels, and
    /// whether it came from the rack (else an effect window).
    pub last_chain: Option<(Vec<af2_core::EffectSlot>, af2_core::Rack, bool)>,
    /// The Spectral Repair window.
    pub repair_ui: crate::spectral_repair::RepairUi,
    pub effect: Effect,
    pub effect_values: HashMap<Effect, Vec<f32>>,
    pub separation: crate::separation::SeparationUi,
    pub sep_dirs: af2_separation::Dirs,
    pub generate: crate::generate_ui::GenerateUi,

    pub theme: Theme,
    /// The chosen theme as made, before the user's own hues.
    pub theme_base: Theme,
    /// The user's hues for the current theme, if they changed any.
    pub hues: Option<crate::theme::Hues>,
    pub themes: Vec<Theme>,
    pub theme_changed: bool,
    pub toasts: Vec<Toast>,
    pub stats: Option<(String, af2_dsp::loudness::Stats)>,
    /// The Diagnostics panel (scan and repair).
    pub diag: crate::diagnostics::Diagnostics,
    /// The Loudness panel's live meter.
    pub loudness: crate::loudness_meter::Meter,
    /// Auto Duck and Speaker Balance (Multitrack > Spoken Word).
    pub podcast: crate::podcast_tools::Dialogs,
    pub sync_rec: crate::sync_recordings::Dialog,
    /// The kind new markers get (Markers panel).
    pub marker_kind: af2_core::session::MarkerKind,
    /// Capture Noise Print / Reduce Noise with Print.
    pub noise_print: crate::noise_print::NoisePrintUi,
    pub pitch_editor: crate::pitch_editor::PitchEditorUi,
    pub spatialize: crate::spatialize_ui::SpatializeUi,
    pub tool: Tool,
    pub show_about: bool,
    /// Help > Report a Problem, and the report of a crash.
    pub report: crate::crash::Window,
    /// Window > Add-ons: the ones running.
    pub addons: crate::addons::Addons,
    /// Getting Started: the first-run tour and Help's guide.
    pub guide: crate::guide::GuideUi,
    /// Updates: the background check and its window.
    pub updater: crate::updater::Updater,
    pub desktop_entry: crate::desktop_entry::Ui,
    /// The check at start has been made (once a run).
    pub update_checked: bool,
    /// An available update's window has been shown once this run.
    pub update_shown: bool,
    pub last_autosave: Instant,
    pub recording_target: Option<RecordTarget>,
    /// Takes being written to disk in the background: (file, its path,
    /// the result when done: the take at the session's rate, if it had to
    /// be converted).
    pub take_saves: Vec<(
        DocId,
        PathBuf,
        std::sync::mpsc::Receiver<Result<Option<AudioBuffer>, String>>,
    )>,
    /// Takes on their way into an open file (see
    /// [`crate::record_input::FileTake`]).
    pub file_takes: Vec<crate::record_input::FileTake>,
    /// Takes a crash left behind, being saved.
    pub lost_takes: Option<std::sync::mpsc::Receiver<Result<PathBuf, String>>>,
    /// Where recordings come from, per track.
    pub rec_inputs: crate::record_input::RecordInputs,
    /// The MIDI clip open in the Piano Roll.
    pub piano_clip: Option<af2_core::ClipId>,
    pub phase: crate::phasewheel::PhasePrefs,
    /// The Visualizer panel: its choices and its picture.
    pub viz: crate::visualizer::Visualizer,
    /// The last analysis window taken while stopped, and what it was taken at.
    /// The most frames any scope has asked for (see [`State::scope_frames`]).
    pub scope_want: usize,
    pub scope_cache: Option<((u64, u64, i64), Vec<[f32; 2]>)>,
    /// A stopped-playback scope mix being made in the background.
    pub scope_job: Option<((u64, u64, i64), std::sync::mpsc::Receiver<Vec<[f32; 2]>>)>,
    /// Effect windows open: (rack, slot).
    pub fx_windows: Vec<(u16, usize)>,
    /// The Waveform editor's rack (applied to the file).
    pub file_chain: Vec<af2_core::EffectSlot>,
    pub file_rack: af2_core::Rack,
    /// The effect opened on the file from the Effects menu, in no rack
    /// (none or one; see [`crate::rack::MENU`]).
    pub menu_fx: Vec<af2_core::EffectSlot>,
    /// The clip that stands for the file in the mix it is heard through.
    file_clip: Option<af2_core::ClipId>,
    /// The file rack as it was before each Apply on a file (undo, redo), so
    /// undoing an Apply brings its effects back to the rack.
    pub file_rack_undo: HashMap<
        DocId,
        (
            Vec<(Vec<af2_core::EffectSlot>, af2_core::Rack)>,
            Vec<(Vec<af2_core::EffectSlot>, af2_core::Rack)>,
        ),
    >,
    /// Track or master rack in the Effects panel (the Master is shown
    /// while it is picked: no track picked since).
    pub rack_tab: crate::rack::RackTab,
    /// The Master row was picked last (cleared when a track is picked).
    pub master_row_picked: bool,
    /// A rack preset being named.
    pub rack_preset_name: Option<String>,
    /// Bring the Effects panel to the front.
    pub want_effects: bool,
    /// Bring up the AI Stems panel.
    pub want_stems: bool,
    /// Files loading that stay out of the editor (see
    /// [`State::load_quietly`]).
    pub quiet_loads: Vec<PathBuf>,
    /// Bring the Loudness panel to the front.
    pub want_loudness: bool,
    /// The Effects menu's apply window is open.
    pub effect_dialog: bool,
    /// A command a click in the Favorites panel asked for.
    pub favorites_cmd: Option<crate::keymap::Cmd>,
    /// File > New Audio File / New Multitrack Session dialogs.
    pub new_file_ui: Option<crate::new_dialogs::NewFileDraft>,
    pub new_session_ui: Option<crate::new_dialogs::NewSessionDraft>,
    /// The rack row last clicked: (rack, row).
    pub rack_row: Option<(u16, usize)>,
    /// The last click was in the effects rack: Delete removes the effect
    /// in its picked row.
    pub rack_focus: bool,
    /// Each track's rack meters (from the mix the engine plays), and the
    /// levels shown (falling back slowly).
    pub rack_meters: Vec<std::sync::Arc<af2_engine::mix::RackMeter>>,
    /// Each clip rack's meters in the playing mix.
    pub clip_meters: HashMap<af2_core::ClipId, std::sync::Arc<af2_engine::mix::RackMeter>>,
    /// Which clip each clip-rack target names (see `rack::clip_target`).
    pub clip_targets: std::cell::RefCell<Vec<af2_core::ClipId>>,
    /// Each rack's shown levels and when they were last moved on.
    pub rack_shown: HashMap<u16, (f32, f32, Instant)>,
    /// Each track's rack input and output peaks this frame, falling back
    /// slowly (read once a frame from the engine).
    pub track_levels: Vec<(f32, f32)>,
    /// The Import from Audiform 1 window.
    pub af1_prompt: Option<crate::af1_import::Prompt>,
    /// The clip whose Properties show, and a floating window for them.
    pub want_properties: bool,
    /// Which clip lanes show over their clips.
    pub clip_lanes: crate::clip_lanes::ClipLanesUi,
    /// A live-edit drag is under way (one undo step per drag).
    pub gesture: bool,
    /// Each editor keeps its own tool: the other editor's, and the editor
    /// the current one belongs to (see [`State::tool_for_mode`]).
    pub tool_other: Tool,
    pub tool_mode: Mode,
    /// The spectrum's own tool in the Waveform editor, on beside the
    /// waveform's (Box Select to begin with); None: the spectrum selects
    /// time as the waveform does. See [`State::spec_tool`].
    pub spec_tool: Option<Tool>,
    /// Clips are being dragged to a new place in the Multitrack: playback
    /// keeps them where they were until they are dropped.
    pub clip_drag_held: bool,
    /// Notes are being dragged in the Piano Roll (set each frame by it):
    /// the playing mix is rebuilt at most every [`DRAG_REBUILD`] then, not
    /// on every frame, so a heavy instrument is not kept busy by the drag.
    pub note_dragging: bool,
    /// When the last new program went to the engine.
    pub program_sent_at: Option<Instant>,
    /// Plug-in late blocks already looked at, and when they were last
    /// written to the audio log.
    pub plug_late_seen: u64,
    pub plug_late_logged: Option<Instant>,
    /// Dropped sound, for the status bar's short note.
    pub dropouts: crate::dropouts::Watch,
    /// Bring the Piano Roll to the front.
    pub want_piano: bool,
    /// A file being loaded that must become the open file when it
    /// arrives (a mixdown just exported), whatever else loads meanwhile.
    pub focus_on_load: Option<PathBuf>,
    /// The Audiform document the session was opened from (or last saved
    /// as), so saving keeps everything Audiform2 does not use.
    pub session_base: Option<serde_json::Value>,
    /// The Audiform effect picked in the Effects panel, and its settings.
    pub fx_pick: Option<String>,
    /// Each Audiform effect's settings (and data) in the Effects menu's
    /// window.
    pub fx_values: HashMap<String, (Vec<f32>, Option<String>)>,
    /// Edit > Preferences: the settings saved in `prefs.json`.
    pub prefs: crate::settings::Prefs,
    /// Zoom preferences (saved as zoom.json).
    pub zoom: crate::zoom::ZoomPrefs,
    /// Follow Playhead, and whether a hand-made move let go of it.
    pub follow: crate::zoom::Follow,
    /// The spectral display's frequency view, for the run of the app.
    pub spec: crate::zoom::SpecView,
    /// Widths in pixels of the Waveform editor's and the Multitrack's
    /// time areas last frame (for the 32 px per sample zoom limit).
    pub wave_px: f32,
    pub session_px: f32,
    /// Height in pixels of the Multitrack's lanes last frame (for fitting
    /// the tracks).
    pub session_lanes_h: f32,
    /// Display-only amplitude zoom of the Multitrack's waveforms (1 to 16).
    pub session_amp: f32,
    /// Brush Select and Spot Repair brush diameter, in pixels.
    pub brush_px: f32,
    /// Harmonic selection: which copies of each spectral selection shape
    /// are taken, at whole multiples of its frequency (bit k: the kth;
    /// bit 1 the shape as drawn). See `spectral_select::HarmSet`.
    pub harmonics: crate::spectral_select::HarmSet,
    /// The waveform's share of the Waveform editor's height when the
    /// spectrum shows (the divider between them).
    pub spec_split: f32,
    /// The spectrogram's two colours (quiet, loud), blended around the
    /// colour wheel; None uses the theme's gradient.
    pub spec_colors: Option<[[u8; 3]; 2]>,
    /// A spectral edit running in the background.
    pub spectral_job: Option<crate::spectral_select::SpecJob>,
    /// A long edit being made in the background.
    pub edit_job: Option<crate::edit_job::EditJob>,
    /// The Mix Paste window, when open.
    pub mix_paste: Option<crate::mix_paste::Window>,
    /// The spectral selection's sounds alone, for playback.
    pub spec_play: Option<crate::spectral_select::SpecPlay>,
    /// The tempo window and a `.mid` import waiting for an answer.
    pub tempo_ui: crate::tempo::TempoUi,
    /// The pointer is over the Piano Roll: Cut, Copy, Paste, Delete and
    /// Select All go to its notes.
    pub piano_hover: bool,
    /// The last click was in the Files panel: Delete closes its picked
    /// files.
    pub files_focus: bool,
    pub piano_cmd: Option<crate::pianoroll::PianoCmd>,
    /// The Piano Roll plays notes from the computer keyboard this frame
    /// (it has the keys); its note keys then skip the shortcuts.
    pub piano_typing: bool,
    /// Note keys typed for the Piano Roll: (key, down).
    pub piano_keys: Vec<(egui::Key, bool)>,
    /// Recording started from the Piano Roll: the take goes into this clip.
    pub piano_rec_clip: Option<af2_core::ClipId>,
    /// Recording into the Piano Roll's clip replaces the notes in the span
    /// recorded over (false: adds to them, overdub).
    pub piano_rec_replace: bool,
    /// Replace: where (seconds) the first key was played; notes in the clip
    /// from there to the playhead are cleared as it goes.
    pub piano_rec_from: Option<f64>,
    /// The session as recording began (the take and anything Replace
    /// cleared undo as one step).
    pub piano_rec_before: Option<af2_core::Session>,
    /// The session's Save As dialog, while open.
    pub session_save: Option<crate::session_save::SessionSave>,
    /// What the engine's audition plays through (a track and its settings).
    pub audition_key: Option<String>,
    /// The session before a drag on a transport field began.
    pub gesture_before: Option<Session>,
    /// A wheel gesture on track heights, kept as one undo step once the
    /// wheel rests.
    pub height_commit: crate::zoom::Debounced<Session>,
    /// Sessions set aside, the recent list, imports on their way in,
    /// recovery copies.
    pub sessions: crate::sessions::Sessions,
    /// The Files panel's selection, sort and filter.
    pub files_ui: crate::files_panel::FilesUi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Move,
    Razor,
    TimeSelect,
    /// Spectral selection tools (Waveform editor, spectrum).
    BoxSelect,
    LassoSelect,
    BrushSelect,
    SpotRepair,
}

impl Tool {
    /// Works in the spectral display.
    pub fn is_spectral(self) -> bool {
        matches!(
            self,
            Tool::BoxSelect | Tool::LassoSelect | Tool::BrushSelect | Tool::SpotRepair
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub enum RecordTarget {
    /// Into the file open in the Waveform editor, from this many seconds
    /// (an empty file takes the whole take).
    File(DocId, f64),
    Track(af2_core::TrackId, f64),
}

fn hues_path(theme: &str) -> std::path::PathBuf {
    let safe: String = theme
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    data_dir().join("hues").join(format!("{safe}.json"))
}

/// The user's saved hues for theme `name`.
pub fn load_hues(name: &str) -> Option<crate::theme::Hues> {
    serde_json::from_str(&std::fs::read_to_string(hues_path(name)).ok()?).ok()
}

impl State {
    /// Shows theme `t` with the user's saved hues for it.
    /// The System theme is read from the desktop here.
    pub fn set_theme(&mut self, t: Theme) {
        self.show_theme(crate::theme::resolve(t));
    }

    /// Shows theme `t` as it is (with the user's saved hues for it).
    pub fn show_theme(&mut self, t: Theme) {
        self.hues = load_hues(&t.name);
        self.theme = match &self.hues {
            Some(h) => t.with_hues(h),
            None => t.clone(),
        };
        self.theme_base = t;
        self.theme_changed = true;
    }

    /// New hues for the current theme (None: back to the theme's own),
    /// shown at once and saved.
    pub fn set_hues(&mut self, h: Option<crate::theme::Hues>) {
        self.hues = h;
        self.theme = match &h {
            Some(h) => self.theme_base.with_hues(h),
            None => self.theme_base.clone(),
        };
        self.theme_changed = true;
        let p = hues_path(&self.theme_base.name);
        match h {
            Some(h) => {
                let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
                let _ = std::fs::write(&p, serde_json::to_string(&h).unwrap_or_default());
            }
            None => {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// The app's data folder, `<data>/Audiform2` (moved there from
/// `<data>/Audiform2` the first time it is asked for).
pub fn data_dir() -> PathBuf {
    // A test run never touches the real profile (settings, autosaves,
    // recovery copies), whatever APPDATA says: its own folder in temp,
    // one per test process.
    #[cfg(test)]
    {
        static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        return DIR
            .get_or_init(|| {
                let d = std::env::temp_dir()
                    .join("af2-test-profile")
                    .join(std::process::id().to_string());
                let _ = std::fs::create_dir_all(&d);
                d
            })
            .clone();
    }
    #[allow(unreachable_code)]
    af2_separation::app_dir()
}

impl State {
    pub fn new() -> State {
        af2_engine::health::set_log_path(data_dir().join("audio.log"));
        af2_engine::health::install_panic_log();
        // Tests run the real engine but never sound on the machine running
        // them (they preview notes, play and tap pads).
        #[cfg(test)]
        af2_engine::health::SILENT_OUTPUT.store(true, std::sync::atomic::Ordering::Relaxed);
        let audio = crate::settings::Prefs::load().audio.choice();
        let (engine, engine_error) = match Engine::open(&audio) {
            Ok(e) => (Some(e), None),
            Err(e) => (None, Some(e)),
        };
        let themes = crate::theme::load_all(&crate::theme::user_dir());
        let saved_theme = std::fs::read_to_string(data_dir().join("theme.txt")).unwrap_or_default();
        // The System theme reads the desktop only when it is the one shown.
        let theme_base = crate::theme::resolve(
            themes
                .iter()
                .find(|t| t.name == saved_theme.trim())
                .cloned()
                .unwrap_or_default(),
        );
        let hues = load_hues(&theme_base.name);
        let theme = match &hues {
            Some(h) => theme_base.with_hues(h),
            None => theme_base.clone(),
        };
        let prefs = crate::settings::Prefs::load();
        crate::settings::apply_clip_tails(&prefs);
        let mut session = Session::default();
        for (i, t) in session.tracks.iter_mut().enumerate() {
            t.color = theme.track_colors[i % theme.track_colors.len().max(1)];
        }
        State {
            mode: match prefs.start_view {
                crate::settings::StartView::Waveform => Mode::Waveform,
                crate::settings::StartView::Multitrack => Mode::Multitrack,
            },
            docs: Vec::new(),
            current: None,
            next_doc: 1,
            jobs: Vec::new(),
            session,
            session_history: History::new(200),
            session_path: None,
            session_dirty: false,
            session_version: 1,
            session_view: View::fit(60.0),
            session_sel: None,
            session_cursor: 0.0,
            selected_clip: None,
            clip_sel: Vec::new(),
            clip_board: None,
            selected_track: None,
            media_docs: HashMap::new(),
            engine,
            engine_error,
            audio_retry: Default::default(),
            program_key: (Mode::Waveform, 0, 0, 0, 0),
            program_session: None,
            program_docs: 0,
            file_fx_key: 0,
            file_live: false,
            prerender: Default::default(),
            start_marker: None,
            paused: false,
            transport_live: false,
            mixing: Default::default(),
            layers: Default::default(),
            midi: Default::default(),
            synth_editor: None,
            loop_watch: Default::default(),
            level_hud: crate::level_hud::LevelHud::load(),
            scrub_clock: 0.0,
            born: Instant::now(),
            last_tick: 0.0,
            return_on_stop: prefs.space_returns,
            meter: (0.0, 0.0),
            fx: crate::hud::Fx::default(),
            workspace: crate::workspace::Workspace::from_key(
                &std::fs::read_to_string(data_dir().join("workspace.txt")).unwrap_or_default(),
            ),
            want_workspace: None,
            time_edit: None,
            reset_workspace: false,
            visuals_mode: std::fs::read_to_string(data_dir().join("visuals.txt"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .filter(|m: &u8| *m <= 2)
                .unwrap_or(0),
            visuals_lite: false,
            levels: Default::default(),
            src_levels: Vec::new(),
            meter_at: None,
            clipboards: Default::default(),
            clip_slot: 0,
            copies: 0,
            export: Default::default(),
            archive: Default::default(),
            linked: Default::default(),
            video: Default::default(),
            last_chain: None,
            last_effect: None,
            last_heal: None,
            repair_ui: Default::default(),
            effect: Effect::Amplify,
            effect_values: HashMap::new(),
            separation: crate::separation::SeparationUi::load(),
            sep_dirs: af2_separation::Dirs::detect(),
            generate: crate::generate_ui::GenerateUi::default(),
            theme,
            theme_base,
            hues,
            themes,
            theme_changed: true,
            toasts: Vec::new(),
            stats: None,
            diag: Default::default(),
            loudness: Default::default(),
            podcast: Default::default(),
            sync_rec: Default::default(),
            marker_kind: Default::default(),
            noise_print: Default::default(),
            pitch_editor: Default::default(),
            spatialize: Default::default(),
            tool: Tool::Move,
            show_about: false,
            report: Default::default(),
            addons: Default::default(),
            guide: Default::default(),
            updater: Default::default(),
            desktop_entry: Default::default(),
            update_checked: false,
            update_shown: false,
            last_autosave: Instant::now(),
            recording_target: None,
            take_saves: Vec::new(),
            file_takes: Vec::new(),
            lost_takes: None,
            rec_inputs: Default::default(),
            piano_clip: None,
            phase: crate::phasewheel::PhasePrefs::load(),
            viz: crate::visualizer::Visualizer::load(),
            scope_cache: None,
            scope_want: 0,
            scope_job: None,
            fx_windows: Vec::new(),
            file_chain: Vec::new(),
            menu_fx: Vec::new(),
            file_clip: None,
            file_rack_undo: HashMap::new(),
            file_rack: Default::default(),
            rack_tab: Default::default(),
            master_row_picked: false,
            rack_preset_name: None,
            want_effects: false,
            want_stems: false,
            quiet_loads: Vec::new(),
            want_loudness: false,
            effect_dialog: false,
            favorites_cmd: None,
            new_file_ui: None,
            new_session_ui: None,
            af1_prompt: None,
            rack_row: None,
            rack_focus: false,
            rack_meters: Vec::new(),
            clip_meters: HashMap::new(),
            clip_targets: Default::default(),
            rack_shown: HashMap::new(),
            track_levels: Vec::new(),
            want_properties: false,
            clip_lanes: Default::default(),
            gesture: false,
            clip_drag_held: false,
            tool_other: Tool::Move,
            tool_mode: Mode::Waveform,
            spec_tool: Some(Tool::BoxSelect),
            note_dragging: false,
            program_sent_at: None,
            plug_late_seen: 0,
            plug_late_logged: None,
            dropouts: Default::default(),
            want_piano: false,
            focus_on_load: None,
            session_base: None,
            fx_pick: None,
            fx_values: HashMap::new(),
            prefs,
            zoom: crate::zoom::ZoomPrefs::load(),
            follow: crate::zoom::Follow::default(),
            spec: crate::zoom::SpecView::default(),
            wave_px: 1000.0,
            session_px: 1000.0,
            session_lanes_h: 400.0,
            session_amp: 1.0,
            tempo_ui: Default::default(),
            piano_hover: false,
            files_focus: false,
            piano_cmd: None,
            piano_typing: false,
            piano_keys: Vec::new(),
            piano_rec_clip: None,
            piano_rec_replace: false,
            piano_rec_from: None,
            piano_rec_before: None,
            session_save: None,
            audition_key: None,
            gesture_before: None,
            height_commit: Default::default(),
            brush_px: 24.0,
            harmonics: crate::spectral_select::HARM_OFF,
            spec_split: 0.5,
            spec_colors: None,
            spectral_job: None,
            edit_job: None,
            mix_paste: None,
            spec_play: None,
            sessions: crate::sessions::Sessions::load(),
            files_ui: Default::default(),
        }
    }

    /// On a switch between the editors, each gets back the tool it last
    /// had (a session starts with Move, whatever the Waveform editor
    /// uses); the Multitrack never keeps a spectral tool.
    pub fn tool_for_mode(&mut self) {
        if self.mode != self.tool_mode {
            std::mem::swap(&mut self.tool, &mut self.tool_other);
            self.tool_mode = self.mode;
        }
        if self.mode == Mode::Multitrack && self.tool.is_spectral() {
            self.tool = Tool::Move;
        }
    }

    /// The tool the spectrum works with: a spectral tool picked as the
    /// main tool, else the spectrum's own (Box Select unless turned off).
    pub fn spec_tool(&self) -> Option<Tool> {
        if self.tool.is_spectral() {
            Some(self.tool)
        } else {
            self.spec_tool
        }
    }

    /// The spectrum's tool turned off: it selects time like the waveform.
    pub fn spectral_tool_off(&mut self) {
        self.spec_tool = None;
        if self.tool.is_spectral() {
            self.tool = Tool::Move;
        }
    }

    /// Picks a tool. A spectral tool becomes the spectrum's (the waveform
    /// keeps its own) and turns the spectrum on.
    pub fn choose_tool(&mut self, tool: Tool) {
        if tool.is_spectral() {
            // To the Waveform editor first, so it is that editor's tool.
            self.mode = Mode::Waveform;
            self.tool_for_mode();
            self.spec_tool = Some(tool);
            if self.tool.is_spectral() {
                self.tool = Tool::Move;
            }
        } else {
            self.tool = tool;
        }
        if tool.is_spectral() {
            if let Some(d) = self.doc_mut() {
                d.spectral = true;
            }
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast {
            text: text.into(),
            at: Instant::now(),
            error: false,
            reveal: None,
            action: None,
        });
    }

    /// A message with a button (left up longer, so there is time to click).
    pub fn toast_action(&mut self, text: impl Into<String>, action: ToastAction) {
        self.toasts.push(Toast {
            text: text.into(),
            at: Instant::now(),
            error: false,
            reveal: None,
            action: Some(action),
        });
    }

    /// A message about a file just written, with Show File beside it
    /// (left up longer, so there is time to click).
    pub fn toast_file(&mut self, text: impl Into<String>, path: PathBuf) {
        self.toasts.push(Toast {
            text: text.into(),
            at: Instant::now(),
            error: false,
            reveal: Some(path),
            action: None,
        });
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast {
            text: text.into(),
            at: Instant::now(),
            error: true,
            reveal: None,
            action: None,
        });
    }

    pub fn doc(&self) -> Option<&Doc> {
        let id = self.current?;
        self.docs.iter().find(|d| d.id == id)
    }

    pub fn doc_mut(&mut self) -> Option<&mut Doc> {
        let id = self.current?;
        self.docs.iter_mut().find(|d| d.id == id)
    }

    pub fn doc_by_id(&self, id: DocId) -> Option<&Doc> {
        self.docs.iter().find(|d| d.id == id)
    }

    pub fn add_doc(&mut self, name: String, path: Option<PathBuf>, buf: AudioBuffer) -> DocId {
        let peaks = Peaks::build(&buf);
        self.add_doc_peaks(name, path, buf, peaks)
    }

    /// [`State::add_doc`] with `buf`'s peaks already made.
    pub fn add_doc_peaks(
        &mut self,
        name: String,
        path: Option<PathBuf>,
        buf: AudioBuffer,
        peaks: Peaks,
    ) -> DocId {
        let id = self.next_doc;
        self.next_doc += 1;
        let mut d = Doc::with_peaks(id, name, path, buf, peaks);
        // A surround WAV's own speaker mask (so 5.1.2 is not taken for 7.1).
        if d.buf.num_channels() > 2 {
            if let Some(p) = &d.path {
                d.channel_mask = af2_io::export::wav::inspect(p)
                    .ok()
                    .and_then(|i| i.channel_mask)
                    .filter(|m| *m != 0);
            }
        }
        self.docs.push(d);
        id
    }

    // ------------------------------------------------------------ files

    pub fn open_paths(&mut self, paths: Vec<PathBuf>) {
        let mut midi = Vec::new();
        for p in paths {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == crate::archive::EXT {
                match crate::archive::unpack(&p) {
                    Ok(session) => self.open_session(&session),
                    Err(e) => self.error(e),
                }
            } else if crate::sessions::is_session_ext(&ext) {
                self.open_session(&p);
            } else if crate::sessions::is_midi_ext(&ext) {
                midi.push(p);
            } else {
                self.load_file(p, None);
            }
        }
        if !midi.is_empty() {
            self.import_paths(midi, crate::sessions::Layout::AsTracks);
        }
    }

    /// Decodes a file in the background; it opens when ready.
    pub fn load_file(&mut self, path: PathBuf, place: Option<(af2_core::TrackId, f64)>) {
        if let Some(d) = self.docs.iter().find(|d| d.path.as_deref() == Some(&path)) {
            let id = d.id;
            if let Some((track, at)) = place {
                self.place_doc(id, track, at);
            } else {
                self.current = Some(id);
            }
            return;
        }
        let (tx, rx) = channel();
        let p = path.clone();
        std::thread::spawn(move || {
            // A few files decode at once: a big session's dozens of files
            // all at once ran slower and left the memory scattered.
            let _turn = decode_turn();
            let _ = tx.send((p.clone(), af2_io::open_file(&p)));
        });
        self.jobs.push(Job::Load {
            path,
            rx,
            place,
            batch: None,
        });
    }

    /// [`State::load_file`] for a file that must not take the editor from
    /// what is in front.
    pub fn load_quietly(&mut self, path: PathBuf) {
        self.quiet_loads.push(path.clone());
        let front = self.current;
        self.load_file(path, None);
        self.current = front;
    }

    /// Decodes a file for an import batch, copying it into the session
    /// folder first when `copy` says so (on the loading thread).
    pub fn load_into(
        &mut self,
        path: PathBuf,
        batch: Option<(u64, usize)>,
        copy: Option<crate::sessions::CopyTo>,
    ) {
        let (tx, rx) = channel();
        let p = path.clone();
        std::thread::spawn(move || {
            let (from, note) = match copy.map(|c| c.place(&p)) {
                Some(Ok(q)) => (q, None),
                Some(Err(e)) => (p.clone(), Some(e)),
                None => (p.clone(), None),
            };
            let r = af2_io::open_file(&from);
            // A failed copy still opens the original; say so.
            let r = match (r, note) {
                (Ok(o), Some(e)) => {
                    eprintln!("{e}");
                    Ok(o)
                }
                (r, _) => r,
            };
            let _ = tx.send((from, r));
        });
        self.jobs.push(Job::Load {
            path,
            rx,
            place: None,
            batch,
        });
    }

    /// Picks up finished background loads.
    pub fn poll_jobs(&mut self) {
        let mut done = Vec::new();
        self.jobs.retain(|j| match j {
            Job::Load {
                rx, place, batch, ..
            } => match rx.try_recv() {
                Ok((from, r)) => {
                    done.push((from, r, *place, *batch));
                    false
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => true,
                Err(_) => false,
            },
        });
        let any = !done.is_empty();
        for (path, r, place, batch) in done {
            let quiet = self.quiet_loads.iter().position(|p| *p == path);
            let quiet = quiet.map(|i| self.quiet_loads.remove(i)).is_some();
            match r {
                Ok(opened) => {
                    // Opened before (a copy found again, or a second drop).
                    if let Some(id) = self.doc_for_path(&path) {
                        if self
                            .focus_on_load
                            .as_deref()
                            .is_some_and(|p| crate::sessions::same_path(p, &path))
                        {
                            self.focus_on_load = None;
                            self.current = Some(id);
                        }
                        if let Some(b) = batch {
                            self.batch_loaded(b, Some(id));
                        } else if let Some((track, at)) = place {
                            self.place_doc(id, track, at);
                        }
                        continue;
                    }
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("Audio")
                        .to_string();
                    if let Some(n) = opened.notice() {
                        self.toast(format!("{name}: {n}."));
                    }
                    let af2_io::Opened { buf, info, .. } = opened;
                    let id = self.add_doc(name, Some(path.clone()), buf);
                    if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                        d.markers = file_markers(&info, d.duration());
                        d.info = info;
                    }
                    // Session media waiting on this file, in every open
                    // session.
                    let same = |m: &MediaItem| {
                        m.path
                            .as_deref()
                            .is_some_and(|p| crate::sessions::same_path(p, &path))
                    };
                    let waiting: Vec<MediaId> = self
                        .session
                        .media
                        .iter()
                        .filter(|m| same(m))
                        .map(|m| m.id)
                        .collect();
                    // Audio a session uses loads quietly: it never takes the
                    // editor from what's open (or from a mixdown on its way).
                    let session_media = !waiting.is_empty()
                        || self
                            .sessions
                            .parked
                            .iter()
                            .any(|p| p.session.media.iter().any(same));
                    for m in waiting {
                        self.link_media(m, id);
                    }
                    let (dur, rate, ch) = self
                        .doc_by_id(id)
                        .map(|d| (d.duration(), d.buf.rate, d.buf.num_channels() as u16))
                        .unwrap_or_default();
                    for p in &mut self.sessions.parked {
                        for m in p.session.media.iter_mut().filter(|m| same(m)) {
                            m.duration = dur;
                            m.rate = rate;
                            m.channels = ch;
                            p.media_docs.insert(m.id, id);
                        }
                    }
                    let wanted = self
                        .focus_on_load
                        .as_deref()
                        .is_some_and(|p| crate::sessions::same_path(p, &path));
                    if wanted {
                        self.focus_on_load = None;
                        self.current = Some(id);
                        self.mode = Mode::Waveform;
                    } else if let Some(b) = batch {
                        self.batch_loaded(b, Some(id));
                    } else if let Some((track, at)) = place {
                        self.place_doc(id, track, at);
                    } else if self.focus_on_load.is_none()
                        && !session_media
                        && !quiet
                        && (self.current.is_none() || self.mode == Mode::Waveform)
                    {
                        self.current = Some(id);
                    }
                }
                Err(e) => {
                    if self
                        .focus_on_load
                        .as_deref()
                        .is_some_and(|p| crate::sessions::same_path(p, &path))
                    {
                        self.focus_on_load = None;
                    }
                    if let Some(b) = batch {
                        self.batch_loaded(b, None);
                    }
                    self.error(e)
                }
            }
        }
        if any {
            self.finish_batches();
        }
    }

    pub fn loading(&self) -> Vec<String> {
        self.jobs
            .iter()
            .map(|j| {
                j.path()
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            })
            .collect()
    }

    pub fn link_media(&mut self, media: MediaId, doc: DocId) {
        let Some(d) = self.doc_by_id(doc) else { return };
        let (dur, rate, ch) = (d.duration(), d.buf.rate, d.buf.num_channels() as u16);
        if let Some(m) = self.session.media.iter_mut().find(|m| m.id == media) {
            m.duration = dur;
            m.rate = rate;
            m.channels = ch;
        }
        self.media_docs.insert(media, doc);
        self.session_version += 1;
    }

    /// The session media item for a document, adding one if needed.
    pub fn media_for_doc(&mut self, doc: DocId) -> Option<MediaId> {
        if let Some((&m, _)) = self.media_docs.iter().find(|(_, &d)| d == doc) {
            return Some(m);
        }
        let d = self.doc_by_id(doc)?;
        let item = MediaItem {
            id: 0,
            name: d.name.clone(),
            path: d.path.clone(),
            duration: d.duration(),
            rate: d.buf.rate,
            channels: d.buf.num_channels() as u16,
            ext_id: None,
        };
        let id = self.session.alloc_id();
        self.session.media.push(MediaItem { id, ..item });
        self.media_docs.insert(id, doc);
        Some(id)
    }

    pub fn place_doc(&mut self, doc: DocId, track: af2_core::TrackId, at: f64) {
        let old = self.selected_clip;
        self.place_take(doc, track, at);
        if let Some(c) = self.selected_clip.filter(|c| Some(*c) != old) {
            crate::surround::offer(self, &[c]);
        }
    }

    /// [`State::place_doc`] for a recording (its channels are inputs, not
    /// speakers: 3D Space is not offered for it).
    pub fn place_take(&mut self, doc: DocId, track: af2_core::TrackId, at: f64) {
        let before = self.session.clone();
        if let Some(m) = self.media_for_doc(doc) {
            // A video's picture goes on the video track, its sound here.
            if let Some(p) = self.doc_by_id(doc).and_then(|d| d.path.clone()) {
                crate::video::take_from_placed(self, &p, at);
            }
            if let Some(c) = self.session.add_clip(track, m, at) {
                self.selected_clip = Some(c);
                crate::surround::settle(self, &[c]);
                self.commit_session("Add clip", before);
            }
        }
    }

    /// While recording onto tracks: the tracks recorded onto (the armed
    /// audio tracks, and the one recorded into) and where the recording
    /// began. Their clips from there on are not heard until it stops, so
    /// what is recorded over never plays under the new recording.
    pub fn recording_cut(&self) -> Option<(Vec<af2_core::TrackId>, f64)> {
        let Some(RecordTarget::Track(target, at)) = self.recording_target else {
            return None;
        };
        let mut tracks: Vec<af2_core::TrackId> = self
            .session
            .tracks
            .iter()
            .filter(|t| t.armed && t.kind == af2_core::TrackKind::Audio)
            .map(|t| t.id)
            .collect();
        if !tracks.contains(&target) {
            tracks.push(target);
        }
        Some((tracks, at))
    }

    /// Closes a file. A file a clip plays, in any open session, stays.
    /// Its waveform leaves the editor (and stops playing) with it.
    pub fn close_doc(&mut self, id: DocId) {
        if self.doc_used(id) {
            self.files_ui.in_use = vec![id];
            return;
        }
        if crate::edit_job::refuse_doc(self, id) {
            return;
        }
        if self.current == Some(id) && self.mode == Mode::Waveform && self.is_playing() {
            self.stop();
        }
        self.docs.retain(|d| d.id != id);
        self.media_docs.retain(|_, d| *d != id);
        for p in &mut self.sessions.parked {
            p.media_docs.retain(|_, d| *d != id);
        }
        self.files_ui.forget(id);
        if self.current == Some(id) {
            self.current = self.docs.last().map(|d| d.id);
        }
    }

    // ---------------------------------------------------------- session

    /// Records `before` as an undo step for the session.
    pub fn commit_session(&mut self, label: &str, before: Session) {
        // A track height wheel gesture still resting becomes its own step
        // first.
        if let Some(h) = self.height_commit.take() {
            self.session_history.push("Track Height", h);
        }
        self.session_history.push(label, before);
        // Buses with Gather on keep what is routed to them under them,
        // in the same undo step as the edit that moved or rerouted it.
        self.session.tidy_gathered();
        self.session.fit_shrunk();
        self.session_dirty = true;
        self.session_version += 1;
    }

    /// Opens a session. One already open comes to the front instead; the
    /// session in front is set aside, not closed.
    pub fn open_session(&mut self, path: &Path) {
        match self.find_open(path) {
            Some(None) => {
                self.mode = Mode::Multitrack;
                return;
            }
            Some(Some(i)) => {
                self.switch_session(i);
                return;
            }
            None => {}
        }
        // A one-file session (crate::sessions).
        if crate::sessions::pack::is_pack_path(path) {
            self.open_pack(path);
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let result = if ext == "af2" || ext == "af27" {
            std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|t| Session::from_json(&t))
                .map(|s| (s, Vec::new(), None))
        } else {
            match crate::sessions::import_session(path) {
                // Another program's effects: converted (after a copy of
                // the file is kept), or the session is not opened.
                Ok(mut i) => match crate::sessions::convert_foreign(path, &mut i.session) {
                    Ok(notes) => {
                        i.notices.extend(notes);
                        Ok((i.session, i.notices, i.base))
                    }
                    Err(crate::sessions::NotOpened::Cancelled) => {
                        self.toast(format!(
                            "Did not open {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        return;
                    }
                    Err(crate::sessions::NotOpened::Failed(e)) => Err(e),
                },
                Err(e) => Err(e),
            }
        };
        match result {
            Ok((session, notices, base)) => {
                self.park_front();
                self.session = session;
                self.session_base = if ext == "af2" || ext == "af27" || ext == "sesx" {
                    None
                } else {
                    base
                };
                self.session_history.clear();
                // Audiform sessions save back to themselves; a .sesx import
                // asks for a name on first save.
                self.session_path = matches!(ext.as_str(), "af2" | "af27" | "audfrm" | "altaudio")
                    .then(|| {
                        if ext == "altaudio" {
                            path.with_extension("audfrm")
                        } else {
                            path.to_path_buf()
                        }
                    });
                self.sessions.source = Some(path.to_path_buf());
                self.session_dirty = false;
                self.session_version += 1;
                self.media_docs.clear();
                self.selected_clip = None;
                self.session_view = View::fit(self.session.duration().max(30.0));
                self.session_cursor = self.session.playhead.max(0.0);
                self.mode = Mode::Multitrack;
                let missing = self.link_session_media();
                self.remember_recent(path);
                self.toast(format!(
                    "Opened {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
                if missing > 0 {
                    self.error(format!("{missing} media file(s) could not be found."));
                }
                for n in notices {
                    self.toast(n);
                }
            }
            Err(e) => self.error(e),
        }
    }

    /// Saves the session. `.audfrm` (the default) is Audiform's own format,
    /// written losslessly over what was opened; `.af2` is a plain dump of
    /// Audiform2's model.
    ///
    /// Before writing: unsaved Waveform edits to files the session uses are
    /// kept, files that came in this run are copied into the session
    /// folder (Session Media), media no clip uses that was never saved is
    /// left out, and the file as it was goes into Backups.
    pub fn save_session_to(&mut self, path: PathBuf) {
        // Everything in one file, or (switching from that) its audio out
        // into the folder (crate::sessions).
        if crate::sessions::pack::is_pack_path(&path) {
            self.save_pack_to(path);
            return;
        }
        self.leave_pack_cache(&path);
        self.keep_playhead();
        crate::plugins::capture_all(self);
        let is_dump = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("af2") || e.eq_ignore_ascii_case("af27"));
        // Save As, or the first save, names the session after its file.
        let new_file = !self
            .session_path
            .as_deref()
            .is_some_and(|p| crate::sessions::same_path(p, &path));
        if new_file {
            if let Some(stem) = path.file_stem() {
                self.session.name = stem.to_string_lossy().to_string();
            }
        }
        self.keep_waveform_edits(&path);
        self.write_unsaved_media(&path);
        self.copy_new_media_on_save(&path);
        self.prune_unsaved_media();
        if self.prefs.backups {
            if let Err(e) = crate::sessions::back_up(&path, self.prefs.backups_keep as usize) {
                self.error(format!("Could not back up the session first: {e}"));
            }
        }
        let result = if is_dump {
            std::fs::write(&path, self.session.to_json()).map_err(|e| e.to_string())
        } else {
            af2_interop::audfrm::save(&mut self.session, self.session_base.as_ref(), &path).map(
                |doc| {
                    self.session_base = Some(doc);
                },
            )
        };
        match result {
            Ok(()) => {
                self.session_path = Some(path.clone());
                self.sessions.source = Some(path.clone());
                self.session_dirty = false;
                crate::sessions::delete_autosave(self.sessions.key);
                self.remember_recent(&path);
                self.toast(format!("Saved {}", path.display()));
            }
            Err(e) => self.error(format!("Could not save the session: {e}")),
        }
    }

    pub fn media_buffer(&self, m: MediaId) -> Option<Arc<AudioBuffer>> {
        let d = self.media_docs.get(&m)?;
        self.doc_by_id(*d).map(|d| d.buf.clone())
    }

    // -------------------------------------------------------- transport

    pub fn cursor(&self) -> f64 {
        match self.mode {
            Mode::Waveform => self.doc().map_or(0.0, |d| d.cursor),
            Mode::Multitrack => self.session_cursor,
        }
    }

    pub fn set_cursor(&mut self, t: f64) {
        self.follow.resume();
        self.put_cursor(t);
        if !self.transport_live && !self.paused {
            self.keep_playhead();
        }
    }

    /// Moves the playhead with nothing else (no follow, nothing saved).
    fn put_cursor(&mut self, t: f64) {
        match self.mode {
            Mode::Waveform => {
                if let Some(d) = self.doc_mut() {
                    d.cursor = t.clamp(0.0, d.duration());
                }
            }
            Mode::Multitrack => self.session_cursor = t.max(0.0),
        }
    }

    /// The stopped playhead goes into the session (saved with it, but
    /// never marking it changed).
    pub fn keep_playhead(&mut self) {
        if !self.transport_live && !self.paused {
            self.session.playhead = self.session_cursor;
        }
    }

    pub fn selection(&self) -> Option<(f64, f64)> {
        match self.mode {
            // A spectral selection plays (and loops) over its time span.
            Mode::Waveform => {
                crate::spectral_select::time_span(self).or(self.doc().and_then(|d| d.sel))
            }
            Mode::Multitrack => self.session_sel,
        }
        .filter(|s| (s.1 - s.0).abs() > 1e-6)
    }

    /// The selection as playback sees it: in Normal playback with Stop at
    /// End of Selection off, none (it plays on to the end).
    pub(crate) fn play_selection(&self) -> Option<(f64, f64)> {
        let through =
            self.play_mode() == crate::transport::PlayMode::Normal && !self.prefs.stop_at_sel_end;
        self.selection().filter(|_| !through)
    }

    /// The time selection as it is kept (the file's, or the session's).
    fn raw_selection(&self) -> Option<(f64, f64)> {
        match self.mode {
            Mode::Waveform => self.doc().and_then(|d| d.sel),
            Mode::Multitrack => self.session_sel,
        }
    }

    fn set_raw_selection(&mut self, sel: Option<(f64, f64)>) {
        match self.mode {
            Mode::Waveform => {
                if let Some(d) = self.doc_mut() {
                    d.sel = sel;
                }
            }
            Mode::Multitrack => self.session_sel = sel,
        }
    }

    /// Edit > Adjust Selection: one edge of the time selection moves one
    /// pixel at the zoom on screen (`dir` -1 left, 1 right).
    pub fn adjust_selection(&mut self, end: bool, dir: f64) {
        let Some(sel) = self.raw_selection() else {
            return;
        };
        let (len, px) = match self.mode {
            Mode::Waveform => (self.doc().map_or(0.0, |d| d.view.len), self.wave_px),
            Mode::Multitrack => (self.session_view.len, self.session_px),
        };
        let max = match self.mode {
            Mode::Waveform => self.program_len(),
            Mode::Multitrack => f64::MAX,
        };
        let step = len / px.max(1.0) as f64;
        let (a, b) = crate::transport::adjust_edge(sel, end, dir * step, max);
        self.set_raw_selection(Some((a, b)));
        if self.mode == Mode::Waveform {
            if let Some(d) = self.doc_mut() {
                d.cursor = a;
            }
        }
    }

    /// A marker picked in the Markers list or on a ruler: a range marker
    /// selects its span (to play or loop it), a plain one clears the
    /// selection so Play starts there. The view scrolls to it when it is
    /// off screen.
    pub fn go_to_marker(&mut self, time: f64, length: f64) {
        self.set_raw_selection((length > 1e-6).then_some((time, time + length)));
        self.jump_to(time);
        self.reveal_time(time);
    }

    /// Scrolls the view in front so `t` shows, when it does not already.
    pub fn reveal_time(&mut self, t: f64) {
        match self.mode {
            Mode::Waveform => {
                if let Some(d) = self.doc_mut() {
                    if t < d.view.start || t > d.view.start + d.view.len {
                        d.view.start = t - d.view.len * 0.1;
                        d.view.clamp_to(d.duration());
                    }
                }
            }
            Mode::Multitrack => {
                let lim = self.session_limits();
                let v = &mut self.session_view;
                if t < v.start || t > v.start + v.len {
                    v.start = (t - v.len * 0.1).max(0.0);
                    v.limit(&lim);
                }
            }
        }
    }

    pub fn program_len(&self) -> f64 {
        match self.mode {
            Mode::Waveform => self.doc().map_or(0.0, |d| d.duration()),
            Mode::Multitrack => self.session.duration(),
        }
    }

    /// Where playback ends: the program's length, or never for a session
    /// with nothing in it (played to hear the metronome).
    fn play_len(&self) -> f64 {
        let len = self.program_len();
        if self.mode == Mode::Multitrack && len <= 0.0 && !self.no_session() {
            f64::INFINITY
        } else {
            len
        }
    }

    /// Hands the audio thread a fresh program when what would play changed.
    /// Builds the playing program afresh on the next sync even though
    /// the session looks the same (a plug-in finished starting with
    /// another latency than its scan said, or a stopped one restarts).
    pub fn rebuild_program(&mut self) {
        self.program_key.4 = !self.program_key.4;
        self.program_session = None;
    }

    pub fn sync_program(&mut self) {
        use crate::spectral_select::Audition;
        let audition = match self.mode {
            Mode::Waveform => crate::spectral_select::audition(self),
            Mode::Multitrack => Audition::None,
        };
        let heard = match &audition {
            Audition::None => 0,
            Audition::Pending => 1,
            Audition::Ready(_, v) => (v << 1) | 1,
        };
        // The file's rack, when the Waveform editor plays through it. While
        // a control is dragged the change goes to the playing rack live,
        // and the mix is rebuilt (keeping the running effects) on release.
        if self.mode == Mode::Waveform && !self.gesture {
            self.file_fx_key = self.file_fx_key();
        }
        let file_fx = if self.mode == Mode::Waveform {
            self.file_fx_key
        } else {
            0
        };
        let key = (
            self.mode,
            self.current.unwrap_or(0),
            self.doc().map_or(0, |d| d.version) ^ file_fx,
            self.session_version
                + self.docs.iter().map(|d| d.version).sum::<u64>()
                + (self.prerender.version << 32),
            // Channels switched off in the Waveform editor are silent.
            // and a spectral selection plays its sounds alone.
            // (and surround files on headphones or folded, a change of
            // which plays again).
            self.doc().map_or(0, |d| d.chans.on_mask())
                ^ heard.rotate_left(20)
                ^ ((self.surround_play() as u64) << 60),
        );
        if key == self.program_key {
            return;
        }
        // Clips on the move are heard where they were until dropped:
        // no new mix every frame of the drag.
        if self.clip_drag_held && self.mode == Mode::Multitrack {
            return;
        }
        // Third-party plug-ins with a native stand-in take it (and
        // stand-ins whose plug-in went get their original back) before
        // anything plays: sessions of every format, presets, templates
        // and plug-ins picked from the menus all pass here.
        crate::native_plugins::resolve_stand_ins(self);
        // A change that leaves the sound alone (track heights from a zoom,
        // names, colours, markers) keeps the playing mix: a new one starts
        // every effect afresh and catches up on the audio thread, which
        // is heard as a stutter.
        // The open files and which session media they stand for: a file
        // that finished loading changes what plays without a session edit.
        let docs = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for d in &self.docs {
                (d.id, d.version).hash(&mut h);
            }
            let mut m: Vec<_> = self.media_docs.iter().collect();
            m.sort();
            m.hash(&mut h);
            self.prerender.version.hash(&mut h);
            h.finish()
        };
        let same_docs = key.0 == self.program_key.0
            && key.1 == self.program_key.1
            && key.2 == self.program_key.2
            && self.program_docs == docs;
        self.program_key = key;
        self.program_docs = docs;
        if self.mode == Mode::Multitrack {
            let view = audio_view(&self.session);
            if same_docs && self.program_session.as_ref() == Some(&view) {
                return;
            }
            self.program_session = Some(view);
        } else {
            self.program_session = None;
        }
        self.file_live = false;
        let program = match self.mode {
            Mode::Waveform => match self.doc() {
                Some(_) if !matches!(audition, Audition::None) => {
                    af2_engine::buffer_program(match audition {
                        Audition::Ready(b, _) => b,
                        // Rendering (a moment): silence, not the whole file.
                        _ => Arc::new(AudioBuffer::new(self.session.rate, 2, 0)),
                    })
                }
                // Through the file's rack, live (a surround file as 3D Space
                // plays one, then heard as Preferences say).
                Some(d) if self.file_fx_heard() => {
                    let rate = self.engine.as_ref().map_or(d.buf.rate, |e| e.rate);
                    let buf = d
                        .chans
                        .audible(&d.buf)
                        .map_or_else(|| d.buf.clone(), Arc::new);
                    let surround = (d.speaker_mask(), self.surround_play());
                    let (p, clip) = file_mix_program(buf, &self.menu_fx, &self.file_chain, self.file_rack, crate::gain_envelope_ui::lane(self), rate, surround);
                    self.file_clip = Some(clip);
                    if let af2_engine::Program::Mix(m) = &p {
                        self.rack_meters = m.tracks.iter().map(|t| t.meter.clone()).collect();
                        self.clip_meters = m.clip_meters().into_iter().collect();
                    }
                    self.file_live = true;
                    p
                }
                // A surround file is heard around the head on headphones
                // (Preferences > Playback), else folded to stereo.
                Some(d) => af2_engine::buffer_program_for(
                    d.chans
                        .audible(&d.buf)
                        .map_or_else(|| d.buf.clone(), Arc::new),
                    d.speaker_mask(),
                    self.surround_play(),
                    self.engine.as_ref().map_or(d.buf.rate, |e| e.rate),
                ),
                // No file open: nothing plays (not the file just closed).
                None => {
                    af2_engine::buffer_program(Arc::new(AudioBuffer::new(self.session.rate, 2, 0)))
                }
            },
            Mode::Multitrack => {
                let rate = self.engine.as_ref().map_or(self.session.rate, |e| e.rate);
                let heard = self.heard_session();
                // While recording, what is being recorded over is not heard.
                let heard = match self.recording_cut() {
                    Some((tracks, at)) => {
                        std::borrow::Cow::Owned(silence_under_recording(&heard, &tracks, at))
                    }
                    None => heard,
                };
                let p = af2_engine::mix_program(&heard, &|m| self.heard_media(m), rate);
                if let af2_engine::Program::Mix(m) = &p {
                    self.rack_meters = m.tracks.iter().map(|t| t.meter.clone()).collect();
                    self.clip_meters = m.clip_meters().into_iter().collect();
                }
                p
            }
        };
        if let Some(e) = &mut self.engine {
            e.set_program(program);
        }
        self.program_sent_at = Some(Instant::now());
    }

    pub fn is_playing(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| e.is_playing())
    }

    /// Whether the file's rack changes what the Waveform editor plays: on,
    /// with at least one effect switched on.
    pub fn file_rack_heard(&self) -> bool {
        !self.file_rack.bypass && self.file_chain.iter().any(|s| !s.bypass)
    }

    /// Whether anything changes what the Waveform editor plays: the file's
    /// rack, or the effect open from the Effects menu.
    pub fn file_fx_heard(&self) -> bool {
        self.file_rack_heard() || self.menu_fx.iter().any(|s| !s.bypass) || crate::gain_envelope_ui::key(self) != 0
    }

    /// A fingerprint of the file's rack and the effect open from the menu:
    /// the slots (effect, values, power, data) and the rack's power and
    /// levels. 0 when neither is heard. Slot data (an
    /// amp capture, an impulse response) can be large, so only its length
    /// and its ends are taken.
    fn file_fx_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        if !self.file_fx_heard() {
            return 0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.menu_fx.len(), self.file_rack.bypass, crate::gain_envelope_ui::key(self)).hash(&mut h);
        for s in self.menu_fx.iter().chain(&self.file_chain) {
            s.effect.hash(&mut h);
            s.bypass.hash(&mut h);
            for v in &s.values {
                v.to_bits().hash(&mut h);
            }
            if let Some(d) = &s.data {
                let b = d.as_bytes();
                b.len().hash(&mut h);
                b[..b.len().min(4096)].hash(&mut h);
                b[b.len().saturating_sub(4096)..].hash(&mut h);
            }
        }
        let r = self.file_rack;
        (r.input_db.to_bits(), r.output_db.to_bits(), r.mix.to_bits()).hash(&mut h);
        h.finish() | 1
    }

    /// A slot of the file's rack (or the effect open from the menu) changed
    /// while the Waveform editor plays through it: what is playing takes
    /// the new settings.
    pub fn live_file_slot(&mut self, target: u16, slot: usize) {
        if !self.file_live {
            return;
        }
        let Some(s) = crate::rack::chain_of(self, target).and_then(|c| c.get(slot)).cloned() else {
            return;
        };
        if target == crate::rack::MENU {
            if let (Some(e), Some(id)) = (&mut self.engine, self.file_clip) {
                e.set_clip_param(id, slot, &s.values);
                e.set_clip_bypass(id, slot, s.bypass);
            }
            return;
        }
        if let Some(e) = &mut self.engine {
            e.set_param(0, slot, &s.values);
            e.set_bypass(0, slot, s.bypass);
        }
    }

    /// The file rack's levels or mix changed: the playing rack takes them.
    pub fn live_file_rack(&mut self) {
        if !self.file_live {
            return;
        }
        let r = self.file_rack;
        if let Some(e) = &mut self.engine {
            e.set_rack(0, r);
        }
    }

    /// The time display format with this editor's rate and tempo.
    pub fn time_ctx(&self) -> crate::transport::TimeCtx {
        let rate = match self.mode {
            Mode::Waveform => self.doc().map_or(self.session.rate, |d| d.buf.rate),
            Mode::Multitrack => self.session.rate,
        };
        crate::transport::TimeCtx {
            format: self.prefs.time_format,
            rate,
            tempo: self.session.tempo.clone(),
        }
    }

    pub fn play_mode(&self) -> crate::transport::PlayMode {
        self.prefs.play_mode
    }

    /// Normal / Loop / Skip (saved). While playing, playback carries on
    /// from the same spot under the new mode.
    pub fn set_play_mode(&mut self, m: crate::transport::PlayMode) {
        if self.prefs.play_mode == m {
            return;
        }
        self.prefs.play_mode = m;
        self.prefs.save();
        if self.transport_live && self.is_playing() && !self.is_recording() {
            let pos = self.position();
            self.jump_to(pos);
            self.loop_watch.start(self.selection());
        }
    }

    pub fn set_return_on_stop(&mut self, on: bool) {
        self.return_on_stop = on;
        self.prefs.space_returns = on;
        self.prefs.save();
    }

    /// Plug-ins that fell behind while playing (each such block is heard
    /// as a gap: dry sound, or silence from an instrument) go in the audio
    /// log, at most once a second, with how many blocks.
    fn log_plugin_lateness(&mut self, now: Instant, dragging: bool) {
        let late = af2_vst3::live::LATE_BLOCKS.load(std::sync::atomic::Ordering::Relaxed);
        if late == self.plug_late_seen {
            return;
        }
        if self.plug_late_logged.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
            return;
        }
        let n = late - self.plug_late_seen;
        self.plug_late_seen = late;
        self.plug_late_logged = Some(now);
        if self.is_playing() {
            af2_engine::health::log(&format!(
                "plug-in late: {n} block(s) given dry or silent{}",
                if dragging { " (notes being dragged)" } else { "" }
            ));
        }
    }

    /// Plays from the playhead (or continues from Pause).
    pub fn play(&mut self) {
        // Notes left sounding by the piano roll stop here.
        self.audition_all_off();
        self.sync_program();
        let len = self.play_len();
        let rec = self.is_recording();
        let cursor = if self.paused || rec {
            self.cursor()
        } else {
            crate::transport::fresh_start(self.cursor(), len)
        };
        let sel = self.play_selection();
        let (from, plan) = crate::transport::plan_for(self.play_mode(), sel, cursor, len, rec);
        // Continuing from Pause keeps the marker of where playback began.
        if !(self.paused && self.start_marker.is_some()) {
            self.start_marker = Some(from);
        }
        self.paused = false;
        self.follow.resume();
        self.loop_watch.start(sel);
        self.scrub_clock = 0.0;
        if let Some(e) = &mut self.engine {
            e.play_plan(from, plan);
            self.transport_live = true;
            self.put_cursor(from);
            if self.mode == Mode::Multitrack {
                self.auto_start(from);
            }
        } else if let Some(err) = self.engine_error.clone() {
            self.start_marker = None;
            self.error(err);
        }
    }

    /// Stops: the start marker folds into the playhead, which stays where
    /// playback reached (or goes back to the marker with Return to Start
    /// on Stop).
    pub fn stop(&mut self) {
        self.audition_all_off();
        let reached = if self.transport_live {
            self.engine.as_ref().map_or(0.0, |e| e.position())
        } else {
            self.cursor()
        };
        if let Some(e) = &mut self.engine {
            e.stop();
        }
        self.finish(reached);
    }

    /// Playback is over (stopped, or ran to its end) at `reached`.
    fn finish(&mut self, reached: f64) {
        self.auto_stop(reached);
        let t = crate::transport::stop_position(reached, self.start_marker, self.return_on_stop);
        self.start_marker = None;
        self.paused = false;
        self.transport_live = false;
        self.set_cursor(t);
    }

    /// Pause: the playhead stays and so does the start marker; Pause or
    /// Play again continues.
    pub fn toggle_pause(&mut self) {
        if self.is_recording() {
            return;
        }
        if self.paused {
            self.play();
        } else if self.transport_live && self.is_playing() {
            let pos = self.engine.as_ref().map_or(0.0, |e| e.position());
            if let Some(e) = &mut self.engine {
                e.stop();
            }
            self.transport_live = false;
            self.paused = true;
            self.put_cursor(pos);
        }
    }

    /// Playing (and not paused), as the transport sees it.
    pub fn transport_playing(&self) -> bool {
        self.transport_live && self.is_playing()
    }

    /// Space: plays, or stops when playing or recording.
    pub fn toggle_play(&mut self) {
        if self.is_recording() {
            self.stop_recording();
        } else if self.transport_playing() {
            self.stop();
        } else {
            self.play();
        }
    }

    /// Moves the playhead; while playing, playback carries on from there
    /// (without a gap or an effects reset). Ignored while recording.
    pub fn jump_to(&mut self, t: f64) {
        if self.is_recording() {
            return;
        }
        let t = t.max(0.0);
        if self.transport_playing() {
            let len = self.play_len();
            let (from, plan) =
                crate::transport::plan_for(self.play_mode(), self.play_selection(), t, len, false);
            if let Some(e) = &mut self.engine {
                e.retarget(Some(from), plan);
            }
            self.follow.resume();
            self.put_cursor(from);
        } else {
            self.set_cursor(t);
        }
    }

    /// Held Left (`dir` -1) or Right (1) for `dt` seconds: stopped, the
    /// playhead glides silently at 4x; playing, playback skips along.
    pub fn scrub_arrows(&mut self, dir: f64, dt: f64) {
        use crate::transport::{scrub_jump, scrub_step, SCRUB_SPEED};
        if self.is_recording() {
            return;
        }
        if self.transport_playing() {
            self.scrub_clock += dt;
            let step = scrub_step(dir);
            if self.scrub_clock >= step {
                self.scrub_clock = (self.scrub_clock - step).min(step);
                let pos = self.position();
                self.jump_to(pos + scrub_jump(dir));
            }
        } else {
            let now = self.cursor();
            self.jump_to(now + dir * dt * SCRUB_SPEED);
        }
    }

    /// While playing: the session's (or file's) end moved, so a loop of
    /// the whole thing, or the stop at its end, moves with it. A plan
    /// change only; the playing mix is left alone.
    fn follow_end(&mut self) {
        if self.is_recording() {
            return;
        }
        let len = self.program_len();
        let Some(old) = self.loop_watch.end_moved(len) else {
            return;
        };
        if self.play_len().is_infinite() {
            // The last clip went: play on, as an empty session does.
            if self.loop_watch.whole() {
                if let Some(e) = &mut self.engine {
                    e.retarget(None, af2_engine::transport::Plan::default());
                }
            }
            return;
        }
        let whole = self.loop_watch.whole();
        if let Some(e) = &mut self.engine {
            e.follow_end(old, len, whole);
        }
    }

    /// While looping: a new selection becomes the loop once it settles.
    fn follow_new_loop(&mut self) {
        use crate::transport::{plan_for, takeover, PlayMode};
        if self.play_mode() != PlayMode::Loop || self.is_recording() {
            return;
        }
        let now = self.born.elapsed().as_secs_f64();
        let sel = self.selection();
        let Some(new) = self.loop_watch.update(sel, now) else {
            return;
        };
        let len = self.play_len();
        let (a, b) = new.unwrap_or((0.0, len));
        let pos = self.position();
        let jump = takeover(pos, a, b);
        let (_, plan) = plan_for(PlayMode::Loop, new, jump.unwrap_or(pos), len, false);
        if let Some(e) = &mut self.engine {
            e.retarget(jump, plan);
        }
    }

    /// Called every frame: follow the playhead, meters, jobs.
    /// Opens the output again with the devices in Settings (the system
    /// default where the chosen one is missing). Stops playback.
    pub fn reopen_audio(&mut self) {
        if self.is_playing() || self.is_recording() {
            self.stop();
        }
        // The old stream closes (on silence) before the new one opens: an
        // ASIO driver serves one set of buffers.
        self.engine = None;
        match af2_engine::Engine::open(&self.prefs.audio.choice()) {
            Ok(e) => {
                if let Some(n) = &e.note {
                    let n = n.clone();
                    self.error(n);
                }
                self.engine = Some(e);
                self.engine_error = None;
                self.audio_retry.reset();
            }
            Err(e) => self.engine_error = Some(e),
        }
        // Hand the new stream everything again.
        self.program_key = (
            Mode::Waveform,
            u64::MAX as DocId,
            u64::MAX,
            u64::MAX,
            u64::MAX,
        );
        self.program_session = None;
        self.sync_program();
        self.live_metronome();
    }

    /// Keeps the output healthy, called every frame: a device that went
    /// away, failed or stopped calling back is opened again (the system
    /// default where the chosen one is gone), and with no output at all
    /// it keeps trying, waiting longer each time. Also hands the engine
    /// the 3D layout (for speakers to their own outputs) and the track
    /// input menus the ASIO driver's inputs.
    fn watch_audio(&mut self, now: Instant) {
        let why = self.engine.as_mut().and_then(|e| e.check(now));
        if let Some(why) = why {
            self.reopen_audio();
            let text = match &self.engine {
                Some(e) => format!("{why} Playing through {}.", e.device),
                None => format!("{why} Trying again…"),
            };
            self.error(text);
        } else if self.engine.is_none() && self.audio_retry.due(now) && self.audio_retry.tries() > 1
        {
            // (The first `due` only starts the clock: the failure was just
            // reported.)
            self.reopen_audio();
            if let Some(e) = &self.engine {
                let text = format!("Audio is back: playing through {}.", e.device);
                self.toast(text);
            }
        }
        let layout = match self.mode {
            Mode::Multitrack => self.session.space,
            // A surround file straight to the speaker outputs.
            Mode::Waveform => self.surround_layout(),
        };
        if let Some(e) = &mut self.engine {
            e.set_layout(layout);
        }
        let asio = self.engine.as_ref().and_then(|e| e.asio_inputs.as_ref());
        self.rec_inputs.follow_driver(asio);
    }

    /// The surround file open in the Waveform editor (more than two
    /// channels): its speaker layout.
    pub fn surround_file_layout(&self) -> Option<af2_space::SpaceLayout> {
        let d = self.doc()?;
        let n = d.buf.num_channels();
        (n > 2).then(|| af2_engine::file_layout(n, d.speaker_mask()))
    }

    /// Whether the open surround file could go straight to the speaker
    /// outputs on this device.
    pub fn surround_direct_fits(&self) -> bool {
        match (self.surround_file_layout(), &self.engine) {
            (Some(l), Some(e)) => e.speakers_fit(l),
            _ => false,
        }
    }

    /// How the open surround file plays now (Auto resolved).
    pub fn surround_play(&self) -> af2_engine::SurroundPlay {
        use crate::settings::SurroundMode as M;
        use af2_engine::SurroundPlay as P;
        match self.prefs.surround_play {
            M::Auto if self.surround_direct_fits() => P::Direct,
            M::Auto | M::Headphones => P::Headphones,
            M::Fold => P::Fold,
            M::Speakers => P::Speakers,
            M::Direct => P::Direct,
        }
    }

    /// The layout the engine routes to the speaker outputs in the
    /// Waveform editor: the surround file's, when it goes out direct.
    fn surround_layout(&self) -> Option<af2_space::SpaceLayout> {
        (self.surround_play() == af2_engine::SurroundPlay::Direct && self.surround_direct_fits())
            .then(|| self.surround_file_layout())
            .flatten()
    }

    pub fn tick(&mut self) {
        crate::record_input::poll_saves(self);
        let now = Instant::now();
        if std::env::var_os("AF2_MEMLOG").is_some() {
            thread_local!(static LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) });
            let due = LAST.with(|l| l.get().map_or(true, |t| now - t > Duration::from_secs(2)));
            if due {
                LAST.with(|l| l.set(Some(now)));
                let held: usize = self
                    .docs
                    .iter()
                    .map(|d| d.buf.frames() * d.buf.num_channels() * 4)
                    .sum();
                eprintln!(
                    "mem: private {:.0} MB; {} files holding {:.0} MB; {} loading; stretched clips {:.0} MB; {} tracks pre-rendered holding {:.0} MB",
                    crate::memstat::private_mb(),
                    self.docs.len(),
                    held as f64 / 1048576.0,
                    self.jobs.len(),
                    af2_engine::stretch::cache_bytes().0 as f64 / 1048576.0,
                    self.session.tracks.iter().filter(|t| t.prerender).count(),
                    self.prerender_bytes() as f64 / 1048576.0
                );
            }
        }
        self.watch_audio(now);
        // How long since the meters last moved: they fall by the second.
        let meter_dt = self
            .meter_at
            .map_or(0.0, |t| now.duration_since(t).as_secs_f32());
        self.meter_at = Some(now);
        let fall = self.prefs.meters.response.fall_db_per_s();
        // Track meters: every rack's peaks, once a frame.
        let n = self.rack_meters.len();
        self.track_levels.resize(n, (0.0, 0.0));
        for (i, m) in self.rack_meters.iter().enumerate() {
            let (a, b) = m.take();
            let e = &mut self.track_levels[i];
            e.0 = crate::meters::fall_lin(e.0, a, meter_dt, fall);
            e.1 = crate::meters::fall_lin(e.1, b, meter_dt, fall);
        }
        let tr = std::env::var_os("AF2_TRACE").is_some();
        let t0 = Instant::now();
        self.poll_jobs();
        let t1 = Instant::now();
        crate::separation::poll(self);
        crate::spectral_select::poll(self);
        crate::edit_job::poll(self);
        crate::sync_recordings::poll(self);
        crate::addons::poll(self);
        self.prerender_poll();
        // While notes are dragged: a new mix a few times a second, not
        // every frame (the last one follows the moment the drag rests).
        let dragging = std::mem::take(&mut self.note_dragging);
        let wait = dragging
            && self.is_playing()
            && self
                .program_sent_at
                .is_some_and(|t| now.duration_since(t) < DRAG_REBUILD);
        if !wait {
            self.sync_program();
        }
        self.log_plugin_lateness(now, dragging);
        self.dropouts.poll(now);
        if tr {
            eprintln!(
                "tick: jobs {:.1} ms, program {:.1} ms",
                (t1 - t0).as_secs_f64() * 1e3,
                t1.elapsed().as_secs_f64() * 1e3
            );
        }
        crate::record_input::sync_monitor(self);
        // Loudness is measured all the time, so the Levels readout and
        // the Loudness panel agree whether or not the panel is open.
        let playing = self.is_playing();
        self.loudness.poll(playing);
        if let Some(e) = &mut self.engine {
            e.collect();
            for text in e.take_recording_errors() {
                let at = Instant::now();
                self.toasts.push(Toast {
                    text,
                    at,
                    error: true,
                    reveal: None,
                    action: None,
                });
            }
            // Everything played (or taken in) since the last frame, not
            // just the latest block.
            let (l, r) = e.take_peaks();
            let ms = e.take_mean_squares();
            let rec = e.recording_level();
            let rec_ms = e.recording_mean_square();
            let ((l, r), ms) = if e.is_recording() {
                ((rec, rec), rec_ms.map(|m| (m, m)))
            } else {
                ((l, r), ms)
            };
            self.levels.step((l, r), ms, meter_dt, &self.prefs.meters);
            self.meter = self.levels.peaks();
            // A surround file: each channel before the fold.
            let src = e.take_source_peaks();
            let n = match self.mode {
                Mode::Waveform if !e.is_recording() => self
                    .doc()
                    .map_or(0, |d| d.buf.num_channels())
                    .min(af2_engine::MAX_SPEAKERS),
                _ => 0,
            };
            let n = if n > 2 { n } else { 0 };
            self.src_levels.resize_with(n, Default::default);
            for (k, ch) in self.src_levels.iter_mut().enumerate() {
                let pk = src.get(k).copied().unwrap_or(0.0);
                ch.step(pk, None, meter_dt, &self.prefs.meters);
            }
        }
        if self.transport_live && !self.is_playing() {
            // The audio thread reached the end (or the selection's end).
            let reached = self.engine.as_ref().map_or(0.0, |e| e.position());
            self.finish(reached);
        }
        if self.transport_live && self.is_playing() {
            self.follow_new_loop();
            self.follow_end();
            self.auto_tick();
        }
        // MIDI keys play armed tracks whichever editor is in front.
        self.midi_tick();
        let now = self.born.elapsed().as_secs_f64();
        let dt = (now - self.last_tick).clamp(0.0, 1.0);
        self.last_tick = now;
        if self.is_playing() {
            let pos = self.engine.as_ref().map_or(0.0, |e| e.position());
            // Following picks up again once the view is left alone with
            // the playhead in it.
            let v = match self.mode {
                Mode::Waveform => self.doc().map(|d| d.view),
                Mode::Multitrack => Some(self.session_view),
            };
            let in_view = v.is_some_and(|v| pos >= v.start && pos <= v.start + v.len);
            // The Multitrack picks following up again on its own; the
            // Waveform editor waits for playback to restart or the
            // playhead to move.
            if self.mode == Mode::Multitrack {
                self.follow.idle(dt, in_view);
            }
            // The setting, and not let go of by a hand-made move.
            let follow = self.prefs.follow_playhead && self.follow.active();
            match self.mode {
                Mode::Waveform => {
                    let px = self.wave_px as f64;
                    if let Some(d) = self.doc_mut() {
                        d.cursor = pos;
                        if follow {
                            if let Some(s) = crate::zoom::follow_page(&d.view, pos, px, false) {
                                d.view.start = s;
                                d.view.clamp_to(d.duration());
                            }
                        }
                    }
                }
                Mode::Multitrack => {
                    self.session_cursor = pos;
                    if follow {
                        let lim = self.session_limits();
                        let v = &mut self.session_view;
                        let px = self.session_px as f64;
                        if let Some(s) = crate::zoom::follow_page(v, pos, px, true) {
                            v.start = s;
                            v.limit(&lim);
                        }
                    }
                }
            }
        }
        self.settle_track_heights(false);
        self.toasts.retain(|t| {
            t.at.elapsed().as_secs_f32()
                < if t.error {
                    8.0
                } else if t.reveal.is_some() || t.action.is_some() {
                    12.0
                } else {
                    4.0
                }
        });
        self.autosave();
    }

    /// The view was scrolled or zoomed by hand: during playback that
    /// stops Follow Playhead until playback restarts or the playhead moves.
    pub fn hand_moved_view(&mut self) {
        let playing = self.is_playing();
        self.follow.hand_moved(playing);
    }

    /// How far the Multitrack's view zooms and scrolls: 32 pixels per
    /// sample in, four hours (or the content plus a tenth) out, from 0 on.
    pub fn session_limits(&self) -> crate::zoom::TimeLimits {
        let min = crate::zoom::min_len(self.session_px, self.session.rate.max(1) as f64);
        let mut lim = crate::zoom::TimeLimits::session(self.session.duration(), min);
        // The Range panel's End caps the zoom out.
        if let Some(e) = self.session.view_end {
            lim.max_len = e.max(min);
        }
        lim
    }

    /// How far the Waveform editor's view of the open file zooms and
    /// scrolls: 32 pixels per sample in, the whole file out.
    pub fn doc_limits(&self) -> crate::zoom::TimeLimits {
        match self.doc() {
            Some(d) => crate::zoom::TimeLimits::file(
                d.duration(),
                crate::zoom::min_len(self.wave_px, d.buf.rate as f64),
            ),
            None => crate::zoom::TimeLimits::file(1.0, 0.0005),
        }
    }

    /// Ends a wheel gesture on the track heights once the wheel rests,
    /// as one undo step.
    pub fn settle_track_heights(&mut self, force: bool) {
        let now = self.born.elapsed().as_secs_f64();
        let before = if force {
            self.height_commit.take()
        } else {
            self.height_commit
                .due(now, crate::zoom::HEIGHT_COMMIT_QUIET)
        };
        if let Some(before) = before {
            let changed = before.tracks.iter().map(|t| t.height).ne(self
                .session
                .tracks
                .iter()
                .map(|t| t.height));
            if changed {
                self.commit_session("Track Height", before);
            }
        }
    }

    /// A wheel movement changed track heights: the first of a gesture
    /// keeps the session from before it for the undo step.
    pub fn touch_track_heights(&mut self) {
        let now = self.born.elapsed().as_secs_f64();
        let session = &self.session;
        self.height_commit.touch(now, || session.clone());
    }

    pub fn position(&self) -> f64 {
        if self.is_playing() {
            self.engine.as_ref().map_or(0.0, |e| e.position())
        } else if self.is_recording() {
            self.cursor() + self.engine.as_ref().map_or(0.0, |e| e.recording_len_secs())
        } else {
            self.cursor()
        }
    }

    // -------------------------------------------------------- recording

    pub fn is_recording(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| e.is_recording()) || self.midi.recording
    }

    pub fn start_recording(&mut self) {
        // Only MIDI tracks armed: record what they hear while playing.
        let audio_armed = self
            .session
            .tracks
            .iter()
            .any(|t| t.armed && t.kind == af2_core::TrackKind::Audio);
        if self.mode == Mode::Multitrack && self.midi_armed() && !audio_armed {
            self.midi_record_start();
            self.play();
            return;
        }
        let target = match self.mode {
            // Into the open file at the playhead (File > New Audio File
            // makes one to record into); a new file when none is open.
            Mode::Waveform => match self.doc() {
                Some(d) => RecordTarget::File(d.id, self.cursor()),
                // No file yet: ask for its format, then record into it.
                None => {
                    crate::new_dialogs::open_new_file_to_record(self);
                    return;
                }
            },
            Mode::Multitrack => {
                let armed = self
                    .session
                    .tracks
                    .iter()
                    .find(|t| t.armed && t.kind != af2_core::TrackKind::Midi)
                    .map(|t| t.id);
                // A selected MIDI track takes no audio: it records once armed.
                let selected = self.selected_track.filter(|&id| {
                    self.session
                        .tracks
                        .iter()
                        .any(|t| t.id == id && t.kind != af2_core::TrackKind::Midi)
                });
                match armed.or(selected) {
                    Some(t) => RecordTarget::Track(t, self.session_cursor),
                    None => {
                        self.error(tr("Arm a track (R) to record onto it."));
                        return;
                    }
                }
            }
        };
        let sources = crate::record_input::begin(self, target);
        let Some(e) = &mut self.engine else { return };
        match e.start_recording_from(&sources) {
            Ok(()) => {
                if matches!(target, RecordTarget::File(..)) {
                    e.watch_recording_spectrum();
                }
                self.recording_target = Some(target);
                // The clips being recorded over fall silent (see
                // `recording_cut`): the mix is built again.
                self.rebuild_program();
                if matches!(target, RecordTarget::Track(..)) {
                    if self.midi_armed() {
                        self.midi_record_start();
                    }
                    self.play();
                }
            }
            Err(err) => self.error(err),
        }
    }

    pub fn stop_recording(&mut self) {
        if self.midi.recording {
            let reached = self.position();
            self.midi_record_stop(reached);
            let audio = self.engine.as_ref().is_some_and(|e| e.is_recording());
            if !audio {
                self.stop();
                return;
            }
        }
        let Some(e) = &mut self.engine else { return };
        let takes = e.stop_recording_all();
        if takes.is_empty() {
            return;
        }
        let reached = e.position();
        e.stop();
        if self.transport_live {
            self.finish(reached);
        }
        let target = self.recording_target.take();
        // What was recorded over is heard again.
        self.rebuild_program();
        crate::record_input::finish(self, takes, target);
    }

    // ------------------------------------------------- waveform editing

    pub fn effect_values(&self, e: Effect) -> Vec<f32> {
        self.effect_values
            .get(&e)
            .cloned()
            .unwrap_or_else(|| e.defaults())
    }

    pub fn apply_effect(&mut self, e: Effect) {
        let vals = self.effect_values(e);
        if self.doc().is_some() {
            self.last_effect = Some((e, vals.clone()));
            self.last_heal = None;
            self.last_chain = None;
        }
        if self.doc().is_none() {
            self.error(tr("Open a file in the Waveform editor first."));
            return;
        }
        // (With a spectral selection, over its stretch of time.)
        let fft = crate::spectral_select::edit_fft(self);
        let Some(doc) = self.doc() else { return };
        let r = doc.fx_target(fft);
        let total = e.work(r.len() * doc.buf.num_channels());
        let run = move |seg, _: &AudioBuffer, watch: &_| e.process_with(seg, &vals, watch);
        crate::edit_job::on_range(self, e.name(), r, total, run, |_| {});
    }

    pub fn edit_copy(&mut self) {
        if self.mode == Mode::Multitrack {
            if crate::clip_ops::copy(self) {
                self.copies += 1;
            }
            return;
        }
        if let Some(d) = self.doc() {
            if d.sel.is_some() {
                // Only the channels switched on.
                let c = d.chans.pick(d.buf.slice(d.target()));
                self.clipboards[self.clip_slot] = Some(c);
                self.copies += 1;
            }
        }
    }

    pub fn edit_delete(&mut self, label: &str) {
        if self.mode == Mode::Multitrack {
            // Picked automation points go before any clip.
            if !crate::mixing::delete_picked_points(self) {
                self.delete_clip();
            }
            return;
        }
        if crate::edit_job::refuse(self) {
            return;
        }
        if let Some(d) = self.doc_mut() {
            if d.sel.is_none() {
                return;
            }
            let r = d.target();
            if d.chans.some_off() {
                let mut b = (*d.buf).clone();
                // Channels switched off keep their audio, so the length
                // stays: the channels on fall silent there instead.
                d.chans.silence(&mut b, r);
                d.set_buffer_on(label, b);
                return;
            }
            let b = d.buf.replaced(r, AudioBuffer::new(d.buf.rate, 1, 0));
            d.set_buffer_moving(label, b, r, 0);
            d.cursor = r.start as f64 / d.buf.rate as f64;
            d.sel = None;
        }
    }

    pub fn edit_cut(&mut self) {
        if self.mode == Mode::Multitrack {
            crate::clip_ops::cut(self);
            return;
        }
        self.edit_copy();
        self.edit_delete("Cut");
    }

    pub fn edit_paste(&mut self) {
        if self.mode == Mode::Multitrack {
            crate::clip_ops::paste(self);
            return;
        }
        if crate::edit_job::refuse(self) {
            return;
        }
        // (Taken out while it is pasted, not copied.)
        let slot = self.clip_slot;
        if let Some(clip) = self.clipboards[slot].take() {
            self.paste_clip(&clip);
            self.clipboards[slot] = Some(clip);
        }
    }

    fn paste_clip(&mut self, clip: &AudioBuffer) {
        let Some(d) = self.doc_mut() else { return };
        // The playhead moved away from the selection (a click on the
        // ruler keeps it): paste at the playhead, as a fresh insert,
        // rather than over the selection somewhere else.
        if let Some((a, b)) = d.sel {
            let eps = 0.5 / d.buf.rate.max(1) as f64;
            if d.cursor < a - eps || d.cursor > b + eps {
                d.sel = None;
            }
        }
        if d.chans.some_off() {
            let mut c = af2_dsp::resample::resample(clip, d.buf.rate);
            // Over the channels switched on, from the selection's start
            // (or the cursor); the others keep their audio.
            let on = d.chans.on().len();
            if c.num_channels() != 1 {
                c = af2_dsp::resample::remix(&c, on);
            }
            let at = match d.sel {
                Some(_) => d.target().start,
                None => ((d.cursor * d.buf.rate as f64) as usize).min(d.buf.frames()),
            };
            let mut b = (*d.buf).clone();
            d.chans.overwrite(&mut b, at, &c);
            let rate = b.rate as f64;
            d.set_buffer_on("Paste", b);
            d.sel = Some((at as f64 / rate, (at + c.frames()) as f64 / rate));
            return;
        }
        let c = fitted(clip, d.buf.rate, d.buf.num_channels());
        let len = c.frames();
        let over = match d.sel {
            Some(_) => d.target(),
            None => {
                let at = ((d.cursor * d.buf.rate as f64) as usize).min(d.buf.frames());
                Range::new(at, at)
            }
        };
        let at = over.start;
        let was_empty = d.buf.frames() == 0;
        let b = d.buf.replaced(over, c);
        let rate = b.rate as f64;
        d.set_buffer_moving("Paste", b, over, len);
        if was_empty {
            d.view = View::fit(d.duration());
        }
        d.sel = Some((at as f64 / rate, (at + len) as f64 / rate));
    }

    pub fn edit_crop(&mut self) {
        if crate::edit_job::refuse(self) {
            return;
        }
        if let Some(d) = self.doc_mut() {
            if d.sel.is_some() && d.chans.some_off() {
                // The channels switched off keep their audio, so the
                // length stays: the channels on fall silent around it.
                let mut b = (*d.buf).clone();
                let r = d.target();
                d.chans.silence_outside(&mut b, r);
                d.set_buffer_on("Crop", b);
            } else if d.sel.is_some() {
                let r = d.target();
                let b = d.buf.slice(r);
                let before = d.markers.clone();
                d.markers_follow(Range::new(r.end, d.buf.frames()), 0);
                d.markers_follow(Range::new(0, r.start), 0);
                let moved = std::mem::replace(&mut d.markers, before);
                d.set_buffer("Crop", b);
                d.markers = moved;
                d.sel = None;
                d.cursor = 0.0;
                d.view = View::fit(d.duration());
            }
        }
    }

    pub fn insert_buffer(&mut self, label: &str, buf: AudioBuffer) {
        if self.doc().is_none() {
            let n = self.docs.len() + 1;
            let id = self.add_doc(
                format!("Untitled {n}"),
                None,
                AudioBuffer::new(buf.rate, buf.num_channels(), 0),
            );
            self.current = Some(id);
        }
        if crate::edit_job::refuse(self) {
            return;
        }
        let d = self.doc_mut().unwrap();
        let c = fitted(&buf, d.buf.rate, d.buf.num_channels());
        let len = c.frames();
        let at = ((d.cursor * d.buf.rate as f64) as usize).min(d.buf.frames());
        let b = d.buf.replaced(Range::new(at, at), c);
        let rate = b.rate as f64;
        d.set_buffer_moving(label, b, Range::new(at, at), len);
        d.sel = Some((at as f64 / rate, (at + len) as f64 / rate));
        d.view = View::fit(d.duration());
    }

    /// Edit > Paste to New File (Ctrl+Shift+V): the current clipboard's
    /// audio as a new untitled file, opened in the Waveform editor.
    pub fn paste_to_new(&mut self) -> bool {
        let Some(clip) = self.clipboards[self.clip_slot].clone() else {
            self.toast(tr("Nothing copied yet: select audio and Copy first"));
            return false;
        };
        let n = self.docs.len() + 1;
        let id = self.add_doc(format!("Untitled {n}"), None, clip);
        if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
            d.dirty = true;
            d.view = View::fit(d.duration());
        }
        self.current = Some(id);
        self.mode = Mode::Waveform;
        true
    }

    pub fn new_file(&mut self, rate: u32, channels: usize) {
        let n = self.docs.len() + 1;
        let id = self.add_doc(
            format!("Untitled {n}"),
            None,
            AudioBuffer::new(rate, channels, 0),
        );
        self.current = Some(id);
        self.mode = Mode::Waveform;
    }

    pub fn undo(&mut self) {
        match self.mode {
            Mode::Waveform => {
                if crate::edit_job::refuse(self) {
                    return;
                }
                if let Some(d) = self.doc_mut() {
                    let applied = d
                        .history
                        .undo_label()
                        .is_some_and(|l| l.starts_with(crate::rack::APPLIED));
                    let id = d.id;
                    if d.undo() && applied {
                        // The rack's effects come back with the dry sound.
                        let now = (std::mem::take(&mut self.file_chain), self.file_rack);
                        if let Some((undo, redo)) = self.file_rack_undo.get_mut(&id) {
                            if let Some((chain, rack)) = undo.pop() {
                                redo.push(now);
                                self.file_chain = chain;
                                self.file_rack = rack;
                            } else {
                                self.file_chain = now.0;
                            }
                        } else {
                            self.file_chain = now.0;
                        }
                    }
                }
            }
            Mode::Multitrack => {
                self.settle_track_heights(true);
                if let Some(s) = self.session_history.undo(self.session.clone()) {
                    self.session = s;
                    self.session_version += 1;
                    self.session_dirty = true;
                }
            }
        }
    }

    pub fn redo(&mut self) {
        match self.mode {
            Mode::Waveform => {
                if crate::edit_job::refuse(self) {
                    return;
                }
                if let Some(d) = self.doc_mut() {
                    let applied = d
                        .history
                        .redo_label()
                        .is_some_and(|l| l.starts_with(crate::rack::APPLIED));
                    let id = d.id;
                    if d.redo() && applied {
                        // Applied again: the effects leave the rack again.
                        if let Some((undo, redo)) = self.file_rack_undo.get_mut(&id) {
                            if let Some((chain, rack)) = redo.pop() {
                                undo.push((std::mem::take(&mut self.file_chain), self.file_rack));
                                self.file_chain = chain;
                                self.file_rack = rack;
                            }
                        }
                    }
                }
            }
            Mode::Multitrack => {
                if let Some(s) = self.session_history.redo(self.session.clone()) {
                    self.session = s;
                    self.session_version += 1;
                    self.session_dirty = true;
                }
            }
        }
    }

    pub fn select_all(&mut self) {
        match self.mode {
            Mode::Waveform => {
                if let Some(d) = self.doc_mut() {
                    d.sel = Some((0.0, d.duration()));
                }
            }
            Mode::Multitrack => self.session_sel = Some((0.0, self.session.duration())),
        }
    }

    pub fn add_marker(&mut self) {
        let t = self.position();
        self.add_marker_at(t);
    }

    pub fn add_marker_at(&mut self, t: f64) {
        let kind = self.marker_kind.clone();
        let base = match kind {
            af2_core::session::MarkerKind::Cue => "Marker".to_string(),
            ref k => k.label().to_string(),
        };
        match self.mode {
            Mode::Waveform => {
                if let Some(d) = self.doc_mut() {
                    d.edit_markers("Add marker", |ms| {
                        let n = ms.len() + 1;
                        ms.push(Marker {
                            name: format!("{} {n:02}", base),
                            time: t,
                            length: 0.0,
                            ext_id: None,
                            kind: kind.clone(),
                        });
                        ms.sort_by(|a, b| a.time.total_cmp(&b.time));
                    });
                }
            }
            Mode::Multitrack => {
                let before = self.session.clone();
                let n = self.session.markers.len() + 1;
                self.session.markers.push(Marker {
                    name: format!("{} {n:02}", base),
                    time: t,
                    length: 0.0,
                    ext_id: None,
                    kind: kind.clone(),
                });
                self.session
                    .markers
                    .sort_by(|a, b| a.time.total_cmp(&b.time));
                self.commit_session("Add marker", before);
            }
        }
    }

    // ----------------------------------------------- multitrack editing

    pub fn split_at_playhead(&mut self) {
        let t = self.session_cursor;
        let before = self.session.clone();
        let targets: Vec<_> = match self.selected_clip {
            Some(c) => vec![c],
            None => self
                .session
                .tracks
                .iter()
                .flat_map(|tr| {
                    let midi = tr.midi.iter().filter(|c| {
                        let tempo = &self.session.tempo;
                        tempo.secs(c.start) < t && c.end_secs(tempo) > t
                    });
                    tr.clips
                        .iter()
                        .filter(|c| c.start < t && c.end() > t)
                        .map(|c| c.id)
                        .chain(midi.map(|c| c.id))
                })
                .collect(),
        };
        let mut any = false;
        for c in targets {
            any |= self.session.split_clip(c, t).is_some();
        }
        if any {
            self.commit_session("Split", before);
        }
    }

    pub fn delete_clip(&mut self) {
        if crate::clip_ops::selected(self).len() > 1 {
            crate::clip_ops::delete_selected(self, "Delete clips");
            return;
        }
        if let Some(c) = self.selected_clip.take() {
            let before = self.session.clone();
            crate::overlap::forget_crossfades(&mut self.session, &[c]);
            if self.session.remove_clip(c).is_some() {
                self.commit_session("Delete clip", before);
            } else if let Some((ti, ci)) = self.session.find_midi(c) {
                self.session.tracks[ti].midi.remove(ci);
                if self.piano_clip == Some(c) {
                    self.piano_clip = None;
                }
                self.commit_session("Delete MIDI clip", before);
            }
        }
    }

    pub fn add_track(&mut self) {
        let before = self.session.clone();
        let id = self.session.add_track();
        let n = self.session.tracks.len() - 1;
        if let Some(t) = self.session.track_mut(id) {
            t.color = self.theme.track_colors[n % self.theme.track_colors.len().max(1)];
        }
        self.commit_session("Add track", before);
    }

    // ------------------------------------------------------- live edits

    /// Records an undo step for an edit the audio thread already has
    /// (fader, pan, effect settings, 3D position, instrument): the mix is
    /// not rebuilt, so effect tails and the playhead carry on.
    pub fn commit_live(&mut self, label: &str, before: Session) {
        // While automation is written, the moves belong to its one step.
        if !self.mixing.pass_open() {
            self.session_history.push(label, before);
        }
        self.session.tidy_gathered();
        self.session.fit_shrunk();
        self.session_dirty = true;
    }

    /// Seconds since the app started (a wall clock for UI timing).
    pub fn clock(&self) -> f64 {
        self.born.elapsed().as_secs_f64()
    }

    /// Sends a track's fader, pan and mute or solo state to the mix.
    pub fn live_track(&mut self, ti: usize) {
        let audible = self.session.heard();
        let Some(t) = self.session.tracks.get(ti) else {
            return;
        };
        let fader = af2_core::session::fader_gain(t.volume_db);
        let pan = t.pan;
        let sends: Vec<(f32, f32, bool)> = t
            .sends
            .iter()
            .filter(|s| self.session.track_index(s.bus).is_some())
            .map(|s| {
                let level = af2_core::time::db_to_gain(s.level_db.clamp(-96.0, 12.0));
                (level, s.pan, s.enabled)
            })
            .collect();
        if let Some(e) = &mut self.engine {
            e.set_strip(ti, fader, pan);
            for (k, (level, pan, on)) in sends.into_iter().enumerate() {
                e.set_send(ti, k, level, pan, on);
            }
            // Solo on one track changes what every track does.
            for (i, a) in audible.into_iter().enumerate() {
                e.set_audible(i, a);
            }
        }
    }

    pub fn live_master(&mut self) {
        let g = af2_core::time::db_to_gain(self.session.master_db);
        let s = &self.session;
        let (pan, mono, invert) = (s.master_pan, s.master_mono, s.master_invert);
        if let Some(e) = &mut self.engine {
            e.set_master(g);
            e.set_master_opts(pan, mono, invert);
        }
    }

    /// The effect chain for a track index, or the master chain for MASTER,
    /// or a clip's (see `rack::clip_target`).
    pub fn chain_mut(&mut self, track: u16) -> Option<&mut Vec<af2_core::EffectSlot>> {
        if crate::rack::is_clip(track) {
            return crate::rack::clip_mut(self, track).map(|c| &mut c.props.chain);
        }
        if track == af2_engine::MASTER {
            Some(&mut self.session.master_chain)
        } else {
            self.session
                .tracks
                .get_mut(track as usize)
                .map(|t| &mut t.chain)
        }
    }

    /// A rack's input and output levels to show (linear), falling back
    /// slowly between peaks. The master's output is the main meter.
    pub fn rack_levels(&mut self, target: u16) -> (f32, f32) {
        let fresh = if target == af2_engine::MASTER {
            (
                self.meter.0.max(self.meter.1),
                self.meter.0.max(self.meter.1),
            )
        } else if crate::rack::is_clip(target) {
            crate::rack::clip_of(self, target)
                .and_then(|id| self.clip_meters.get(&id))
                .map_or((0.0, 0.0), |m| m.take())
        } else if target == crate::rack::MENU {
            let m = self.file_clip.filter(|_| self.file_live).and_then(|id| self.clip_meters.get(&id));
            m.map_or((0.0, 0.0), |m| m.take())
        } else if target == crate::rack::FILE {
            // The Waveform editor's one-track mix, while it plays through
            // the file's rack.
            if self.file_live {
                self.track_levels.first().copied().unwrap_or((0.0, 0.0))
            } else {
                (0.0, 0.0)
            }
        } else {
            self.track_levels
                .get(target as usize)
                .copied()
                .unwrap_or((0.0, 0.0))
        };
        let now = Instant::now();
        let fall = self.prefs.meters.response.fall_db_per_s();
        let e = self.rack_shown.entry(target).or_insert((0.0, 0.0, now));
        let dt = now.duration_since(e.2).as_secs_f32();
        e.0 = crate::meters::fall_lin(e.0, fresh.0, dt, fall);
        e.1 = crate::meters::fall_lin(e.1, fresh.1, dt, fall);
        e.2 = now;
        (e.0, e.1)
    }

    /// A rack's power, levels or mix changed.
    pub fn live_rack(&mut self, track: u16) {
        if crate::rack::is_clip(track) {
            let Some(c) = crate::rack::clip_mut(self, track) else {
                return;
            };
            let (id, rack) = (c.id, c.props.rack);
            if let Some(e) = &mut self.engine {
                e.set_clip_rack(id, rack);
            }
            return;
        }
        let rack = if track == af2_engine::MASTER {
            Some(self.session.master_rack)
        } else {
            self.session.tracks.get(track as usize).map(|t| t.rack)
        };
        if let (Some(r), Some(e)) = (rack, &mut self.engine) {
            e.set_rack(track, r);
        }
    }

    /// Picks the Master row as the active track: its effects show in the
    /// Effects panel until a track is picked.
    pub fn pick_master(&mut self) {
        self.selected_track = None;
        self.master_row_picked = true;
        self.rack_tab = crate::rack::RackTab::Master;
    }

    /// Whether the Master row is the picked track now.
    pub fn master_picked(&self) -> bool {
        self.master_row_picked && self.selected_track.is_none()
    }

    pub fn live_slot(&mut self, track: u16, slot: usize) {
        let Some(s) = self.chain_mut(track).and_then(|c| c.get(slot)).cloned() else {
            return;
        };
        if let Some(id) = crate::rack::clip_of(self, track) {
            if let Some(e) = &mut self.engine {
                e.set_clip_param(id, slot, &s.values);
                e.set_clip_bypass(id, slot, s.bypass);
            }
            return;
        }
        if let Some(e) = &mut self.engine {
            e.set_param(track, slot, &s.values);
            e.set_bypass(track, slot, s.bypass);
        }
    }

    pub fn live_space(&mut self, ti: usize) {
        if self.session.space.is_none() {
            return;
        }
        let Some(pos) = self.session.tracks.get(ti).map(|t| t.pos) else {
            return;
        };
        if let Some(e) = &mut self.engine {
            e.set_space(ti, pos);
        }
    }

    pub fn live_instrument(&mut self, ti: usize) {
        let Some(t) = self.session.tracks.get(ti) else {
            return;
        };
        let inst = t.instrument;
        let font_db = t.soundfont.as_ref().map(|f| f.gain_db);
        // The audition playing this track's built-in synth takes the new
        // settings too, without letting go of held keys.
        let builtin = t.soundfont.is_none();
        let key = Self::audition_key(t);
        let mine = builtin
            && self
                .audition_key
                .as_deref()
                .is_some_and(|k| k.split('|').next() == key.split('|').next());
        if let Some(e) = &mut self.engine {
            e.set_instrument(ti, inst);
            if let Some(db) = font_db {
                e.set_font_gain(ti, db);
            }
            if mine {
                e.set_audition_instrument(inst);
                self.audition_key = Some(key);
            }
        }
    }

    /// What the audition was built from (track, instrument, font).
    fn audition_key(t: &af2_core::Track) -> String {
        format!(
            "{}|{:?}|{:?}",
            t.id,
            t.instrument,
            t.soundfont
                .as_ref()
                .map(|f| (&f.path, f.bank, f.program, f.gain_db))
        )
    }

    pub fn live_metronome(&mut self) {
        let on = self.session.tempo.metronome;
        let m = self.prefs.metronome;
        if let Some(e) = &mut self.engine {
            e.set_metronome(on);
            e.set_metronome_settings(m);
        }
    }

    /// Points the engine's audition at track `ti`'s instrument, building
    /// it only when the track or its settings changed.
    pub fn audition_for(&mut self, ti: usize) -> bool {
        let Some(t) = self.session.tracks.get(ti) else {
            return false;
        };
        let key = Self::audition_key(t);
        if self.audition_key.as_deref() == Some(key.as_str()) {
            return self.engine.is_some();
        }
        let Some(e) = &mut self.engine else {
            return false;
        };
        let a = match &t.soundfont {
            Some(sf) => match af2_engine::soundfont::Audition::font(sf, e.rate) {
                Ok(a) => a,
                Err(_) => return false,
            },
            None => af2_engine::soundfont::Audition::synth(t.instrument, e.rate),
        };
        e.set_audition(a);
        self.audition_key = Some(key);
        true
    }

    /// Starts a note on track `ti`'s instrument (the piano roll).
    pub fn audition_on(&mut self, ti: usize, pitch: u8, velocity: u8, pan: f32, channel: u8) {
        // A VST3 instrument plays it through the keys player, on the
        // note's MIDI channel.
        if crate::instruments::audition_on(self, ti, pitch, velocity, channel) {
            return;
        }
        if self.audition_for(ti) {
            if let Some(e) = &mut self.engine {
                e.note_on(pitch, velocity, pan);
            }
        }
    }

    pub fn audition_off(&mut self, pitch: u8, channel: u8) {
        crate::instruments::audition_off(self, pitch, channel);
        if let Some(e) = &mut self.engine {
            e.note_off(pitch);
        }
    }

    pub fn audition_all_off(&mut self) {
        crate::instruments::audition_all_off(self);
        if let Some(e) = &mut self.engine {
            e.all_notes_off();
        }
    }

    pub fn add_track_kind(&mut self, kind: af2_core::TrackKind) -> af2_core::TrackId {
        let before = self.session.clone();
        let id = self.session.add_track_of(kind);
        let n = self.session.tracks.len() - 1;
        if let Some(t) = self.session.track_mut(id) {
            t.color = self.theme.track_colors[n % self.theme.track_colors.len().max(1)];
        }
        self.commit_session("Add track", before);
        self.selected_track = Some(id);
        id
    }

    /// A new track right below the one you're on (the selected track),
    /// else at the bottom, selected; one undo step. What the Add Track
    /// keys and Multitrack > Tracks do.
    pub fn add_track_here(&mut self, kind: af2_core::TrackKind) -> af2_core::TrackId {
        let at = self
            .selected_track
            .and_then(|t| self.session.track_index(t))
            .map(|i| i + 1);
        let id = self.add_track_kind(kind);
        if let Some(i) = at {
            // The add's undo snapshot is from before the add.
            self.session.move_track(id, i);
            self.session_version += 1;
        }
        id
    }

    /// Renders the session offline at its own rate: stereo as heard, or
    /// (3D sessions, `bed`) one channel per speaker.
    pub fn render_mix(&self, from: f64, to: f64, bed: bool) -> AudioBuffer {
        let heard = self.heard_session();
        let program = af2_engine::mix_program(&heard, &|m| self.heard_media(m), self.session.rate);
        if bed {
            af2_engine::render_bed(program, self.session.rate, from, to)
        } else {
            af2_engine::render(program, self.session.rate, from, to)
        }
    }

    /// The newest stereo frames heard: the output ring while playing;
    /// while stopped, the audio just before the playhead (cached).
    ///
    /// While stopped, one stretch as long as the longest asked for serves
    /// every scope: were each length its own, two scopes side by side would
    /// throw out each other's mix and render again for ever.
    pub fn scope_frames(&mut self, n: usize) -> (Vec<[f32; 2]>, u32) {
        if self.is_playing() {
            return (af2_engine::scope::latest(n), af2_engine::scope::rate());
        }
        self.scope_want = self.scope_want.max(n);
        let want = self.scope_want;
        let t = self.cursor();
        let key = (
            self.session_version
                + self.docs.iter().map(|d| d.version).sum::<u64>()
                + self.mode as u64 * 1_000_000,
            want as u64,
            (t * 1000.0) as i64,
        );
        let rate = match self.mode {
            Mode::Waveform => self.doc().map_or(48_000, |d| d.buf.rate),
            Mode::Multitrack => self.session.rate,
        };
        // The `n` frames before the playhead (from the start, when it is
        // nearer than that) within the `want` kept.
        let end = (t * rate as f64) as usize;
        let skip = end.saturating_sub(n) - end.saturating_sub(want);
        let part = move |f: &[[f32; 2]]| {
            f.get(skip..skip + n).map_or_else(|| vec![[0.0; 2]; n], <[_]>::to_vec)
        };
        if let Some((k, frames)) = &self.scope_cache {
            if *k == key {
                return (part(frames), rate);
            }
        }
        let frames: Vec<[f32; 2]> = match self.mode {
            Mode::Waveform => match self.doc() {
                Some(d) => {
                    let start = end.saturating_sub(want);
                    (start..start + want)
                        .map(|i| {
                            let (l, r) = d.buf.stereo_at(i);
                            [l, r]
                        })
                        .collect()
                }
                None => vec![[0.0; 2]; want],
            },
            Mode::Multitrack => {
                // Mixed in the background (never on the drawing thread),
                // without VST3 plug-ins: starting dozens of plug-ins for a
                // scope preview froze large sessions. Until it is ready the
                // last result shows.
                if let Some((k, rx)) = &self.scope_job {
                    match rx.try_recv() {
                        Ok(frames) => {
                            let k = *k;
                            self.scope_job = None;
                            self.scope_cache = Some((k, frames.clone()));
                            if k == key {
                                return (part(&frames), rate);
                            }
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => self.scope_job = None,
                        Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    }
                }
                if self.scope_job.is_none() {
                    self.start_scope_job(key, t, want, rate);
                }
                return match &self.scope_cache {
                    Some((_, f)) => (part(f), rate),
                    _ => (vec![[0.0; 2]; n], rate),
                };
            }
        };
        let out = part(&frames);
        self.scope_cache = Some((key, frames));
        (out, rate)
    }

    /// Mixes the `n` frames before `t` on a background thread for the
    /// stopped-playback scopes, VST3 plug-ins left out.
    fn start_scope_job(&mut self, key: (u64, u64, i64), t: f64, n: usize, rate: u32) {
        let mut session = self.session.clone();
        let keep = |c: &mut Vec<af2_core::EffectSlot>| {
            c.retain(|s| !af2_core::plugin::is_plugin(&s.effect))
        };
        for tr in &mut session.tracks {
            keep(&mut tr.chain);
            // A plug-in instrument too: its notes would start a copy of
            // it and play probe notes into it (the export's warm-up) at
            // every playhead move or edit while stopped.
            if tr.instrument_plugin.take().is_some() {
                tr.midi.clear();
            }
        }
        keep(&mut session.master_chain);
        let media: HashMap<MediaId, Arc<AudioBuffer>> = session
            .media
            .iter()
            .filter_map(|m| self.media_buffer(m.id).map(|b| (m.id, b)))
            .collect();
        let (tx, rx) = std::sync::mpsc::channel();
        self.scope_job = Some((key, rx));
        std::thread::spawn(move || {
            let span = n as f64 / rate as f64;
            let from = (t - span).max(0.0);
            let program = af2_engine::mix_program(&session, &|m| media.get(&m).cloned(), rate);
            let b = af2_engine::render(program, rate, from, from + span);
            let frames: Vec<[f32; 2]> = (0..n.min(b.frames()))
                .map(|i| {
                    [
                        b.channels[0][i],
                        b.channels.get(1).map_or(b.channels[0][i], |c| c[i]),
                    ]
                })
                .collect();
            let mut frames = frames;
            frames.resize(n, [0.0; 2]);
            let _ = tx.send(frames);
        });
    }

    /// Levels in dBFS of `out.len()` bands, 20 Hz to 20 kHz evenly in
    /// pitch, from the newest frames heard (while stopped, the audio just
    /// before the playhead), as the Visualizer reads them.
    pub fn scope_spectrum(&mut self, sp: &mut crate::visualizer::Spectrum, out: &mut [f32]) {
        let (frames, rate) = self.scope_frames(sp.size());
        sp.bands(&frames, rate, out);
    }
}

/// The markers and chapters read from a file, as document markers
/// (ranges keep their length, clipped to the file; chapters stay chapters).
fn file_markers(info: &af2_io::meta::FileInfo, dur: f64) -> Vec<Marker> {
    let mut out: Vec<Marker> = info
        .markers
        .iter()
        .filter(|m| m.time.is_finite() && m.time <= dur + 1e-6)
        .map(|m| Marker {
            name: m.name.clone(),
            time: m.time,
            length: m.length.min((dur - m.time).max(0.0)),
            ext_id: None,
            kind: match m.kind {
                af2_io::meta::MarkerKind::Cue => af2_core::session::MarkerKind::Cue,
                af2_io::meta::MarkerKind::Range => af2_core::session::MarkerKind::Range,
                af2_io::meta::MarkerKind::Chapter => af2_core::session::MarkerKind::Chapter,
            },
        })
        .collect();
    out.sort_by(|a, b| a.time.total_cmp(&b.time));
    out
}

#[cfg(test)]
mod view_tests {
    use super::View;

    #[test]
    fn the_view_never_runs_past_the_file() {
        let mut v = View::fit(4.12);
        assert_eq!((v.start, v.len), (0.0, 4.12));
        let lim = crate::zoom::TimeLimits::file(4.12, 0.0005);
        v.zoom_at(3.0, 2.0, &lim);
        assert!(v.start >= 0.0 && v.start + v.len <= 4.12 + 1e-9);
        v.zoom_at(0.25, 4.0, &lim);
        v.start = 99.0;
        v.clamp_to(4.12);
        assert!((v.start + v.len - 4.12).abs() < 1e-9, "{v:?}");
    }
}

/// The Waveform editor's file as a mix of one track carrying the file's
/// rack: the effects run live, as a Multitrack track's do. The track and
/// master are left at unity (fader 0 dB, centred), so with the rack
/// bypassed this plays the file as it is.
/// (With `first`, heard before the rack: it sits on the clip, which is
/// returned to change it by. `line` is the Volume Curve being shaped.
/// `surround` says what a file of more than two channels has on each and
/// how it is listened to.)
fn file_mix_program(
    buf: Arc<AudioBuffer>,
    first: &[af2_core::EffectSlot],
    chain: &[af2_core::EffectSlot],
    rack: af2_core::Rack,
    line: Option<af2_core::automation::Lane>,
    rate: u32,
    surround: (Option<u32>, af2_engine::SurroundPlay),
) -> (af2_engine::Program, af2_core::ClipId) {
    let (n, (mask, play)) = (buf.num_channels(), surround);
    let mut s = Session::new("file", rate, 0);
    if n > 2 {
        s.space = Some(af2_engine::file_layout(n, mask));
        if play == af2_engine::SurroundPlay::Direct {
            s.monitor = af2_core::space::Monitor::Speakers;
        }
    }
    let tid = s.add_track_of(af2_core::TrackKind::Audio);
    let media = s.alloc_id();
    let length = buf.frames() as f64 / f64::from(buf.rate.max(1));
    s.media.push(af2_core::MediaItem {
        id: media,
        name: "file".into(),
        path: None,
        duration: length,
        rate: buf.rate,
        channels: buf.num_channels() as u16,
        ext_id: None,
    });
    let clip = s.alloc_id();
    if let Some(t) = s.track_mut(tid) {
        t.chain = chain.to_vec();
        t.rack = rack;
        t.clips.push(af2_core::Clip {
            props: af2_core::ClipProps {
                chain: first.to_vec(),
                lanes: line.into_iter().collect(),
                lfe_direct: true,
                speakers: (n > 2).then(|| {
                    af2_space::channels::names(n, mask)
                        .into_iter()
                        .map(|to| af2_core::session::SpeakerSend { to, level: 1.0 })
                        .collect()
                }),
                ..Default::default()
            },
            id: clip,
            media,
            name: "file".into(),
            start: 0.0,
            offset: 0.0,
            length,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            muted: false,
            ext_id: None,
        });
    }
    let media = |m| (m == media).then(|| buf.clone());
    let program = if n > 2 {
        af2_engine::file_mix_program_for(&s, &media, (n, mask), play, rate)
    } else {
        af2_engine::mix_program(&s, &media, rate)
    };
    (program, clip)
}

/// The session with everything that does not change the sound cleared, to
/// tell whether an edit needs a new mix.
fn audio_view(s: &Session) -> Session {
    let mut s = s.clone();
    s.name.clear();
    s.playhead = 0.0;
    s.markers.clear();
    for t in &mut s.tracks {
        t.height = 0.0;
        t.color = [0; 3];
        t.name.clear();
    }
    s
}

/// Waits for one of a few decoding turns; the turn ends when dropped.
fn decode_turn() -> impl Drop {
    use std::sync::{Condvar, Mutex, OnceLock};
    struct Turn(&'static (Mutex<usize>, Condvar));
    impl Drop for Turn {
        fn drop(&mut self) {
            *self.0 .0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
            self.0 .1.notify_one();
        }
    }
    static GATE: OnceLock<(Mutex<usize>, Condvar)> = OnceLock::new();
    let gate = GATE.get_or_init(|| (Mutex::new(0), Condvar::new()));
    let most = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(2, 6);
    let mut busy = gate.0.lock().unwrap_or_else(|e| e.into_inner());
    while *busy >= most {
        busy = gate.1.wait(busy).unwrap_or_else(|e| e.into_inner());
    }
    *busy += 1;
    Turn(gate)
}

#[cfg(test)]
mod file_rack_tests {
    use super::*;

    fn file(frames: usize, rate: u32) -> Arc<AudioBuffer> {
        let l: Vec<f32> = (0..frames)
            .map(|i| ((i as f32) * 0.01).sin() * 0.5)
            .collect();
        let r: Vec<f32> = l.iter().map(|v| -v).collect();
        Arc::new(AudioBuffer {
            rate,
            channels: vec![af2_core::Chan::from(l), af2_core::Chan::from(r)],
        })
    }

    fn render(
        buf: &Arc<AudioBuffer>,
        chain: &[af2_core::EffectSlot],
        rack: af2_core::Rack,
    ) -> AudioBuffer {
        // As at startup: chains can build the Audiform effects.
        crate::fx::register();
        let rate = buf.rate;
        let secs = buf.frames() as f64 / f64::from(rate);
        af2_engine::render(
            file_mix_program(buf.clone(), &[], chain, rack, None, rate, (None, af2_engine::SurroundPlay::Fold)).0,
            rate,
            0.0,
            secs,
        )
    }

    #[test]
    fn the_file_mix_plays_the_file_as_it_is_without_effects() {
        let buf = file(4_800, 48_000);
        let mut off = crate::rack::new_slot(af2_fx::effects::dynamics::GAIN);
        off.bypass = true;
        let out = render(&buf, &[off], Default::default());
        for c in 0..2 {
            for (a, b) in out.channels[c]
                .iter()
                .zip(&buf.channels[c])
                .skip(10)
                .take(4_000)
            {
                assert!((a - b).abs() < 1e-3, "{a} vs {b}");
            }
        }
    }

    #[test]
    fn the_file_mix_runs_the_rack() {
        let buf = file(4_800, 48_000);
        let mut gain = crate::rack::new_slot(af2_fx::effects::dynamics::GAIN);
        gain.values =
            crate::fx_windows::values_for(gain.effect.as_str(), &[("gain".into(), -6.0206)]);
        let out = render(&buf, &[gain], Default::default());
        for (a, b) in out.channels[0]
            .iter()
            .zip(&buf.channels[0])
            .skip(100)
            .take(4_000)
        {
            assert!((a - b * 0.5).abs() < 2e-3, "{a} vs {}", b * 0.5);
        }
    }
}

#[cfg(test)]
mod apply_rack_tests {
    use super::*;

    fn tone_file() -> State {
        crate::fx::register();
        let mut st = State::new();
        st.mode = Mode::Waveform;
        let mut b = AudioBuffer::new(48_000, 2, 48_000);
        for ch in &mut b.channels {
            for (i, s) in ch.iter_mut().enumerate() {
                *s = (i as f32 * 0.13).sin() * 0.5;
            }
        }
        st.current = Some(st.add_doc("a.wav".into(), None, b));
        st
    }

    fn pick(st: &mut State, id: &str) {
        let item = crate::fx_menu::Item::Fx(id.into(), id.into());
        crate::ui::pick_effect(st, item, true, &mut None, &mut None);
    }

    /// What the Waveform editor plays.
    fn heard(st: &State) -> AudioBuffer {
        let buf = st.doc().unwrap().buf.clone();
        let (p, _) = file_mix_program(buf, &st.menu_fx, &st.file_chain, st.file_rack, crate::gain_envelope_ui::lane(st), 48_000, (None, af2_engine::SurroundPlay::Fold));
        af2_engine::render(p, 48_000, 0.0, 1.0)
    }

    fn peak(b: &AudioBuffer) -> f32 {
        b.channels[0][12_000..36_000].iter().fold(0f32, |a, s| a.max(s.abs()))
    }

    /// Any effect picked from the menu in the Waveform editor is on and
    /// heard at once, and the rack is left alone; closed, it is gone, and
    /// it comes back with the settings it had.
    #[test]
    fn a_picked_effect_is_heard_at_once_and_not_in_the_rack() {
        use crate::rack::MENU;
        let mut st = tone_file();
        let items: Vec<_> = crate::fx_menu::categories().into_iter().flat_map(|(_, v)| v).collect();
        let (mut tab, mut cmd) = (None, None);
        let mut seen = 0;
        st.file_rack.bypass = true;
        for item in items {
            let Some(id) = crate::fx_menu::live_id(&item) else { continue };
            crate::ui::pick_effect(&mut st, item, true, &mut tab, &mut cmd);
            if cmd.take().is_some() {
                continue; // (Invert, which just happens.)
            }
            assert!(st.file_chain.is_empty() && !st.effect_dialog, "{id}");
            assert_eq!(st.menu_fx.len(), 1, "{id}: one at a time");
            assert_eq!(st.menu_fx[0].effect, id);
            assert!(st.file_fx_heard(), "{id} is heard");
            assert_eq!(st.fx_windows, [(MENU, 0)], "{id}");
            seen += 1;
        }
        assert!(seen > 25, "{seen}");
        pick(&mut st, "af.gain");
        st.menu_fx[0].bypass = true;
        assert!(!st.file_fx_heard(), "the power button cuts it");
        st.menu_fx[0].bypass = false;
        st.menu_fx[0].values[0] = -6.0;
        crate::rack::close_from_menu(&mut st);
        assert!(st.menu_fx.is_empty() && st.fx_windows.is_empty() && !st.file_fx_heard());
        assert!(peak(&st.doc().unwrap().buf) > 0.49, "closing it changes nothing");
        pick(&mut st, "af.gain");
        assert!((st.menu_fx[0].values[0] + 6.0).abs() < 1e-6, "as last used");
    }

    /// A surround file plays through its effects too: as it does without
    /// any, apart from what they do, on headphones, folded and straight to
    /// the speakers.
    #[test]
    fn a_surround_file_is_heard_through_its_effects() {
        use af2_engine::SurroundPlay as P;
        let rate = 48_000;
        let mut b = AudioBuffer::new(rate, 6, rate as usize);
        for (k, ch) in b.channels.iter_mut().enumerate() {
            for (i, v) in ch.iter_mut().enumerate() {
                *v = 0.1 * (i as f32 * 0.01 * (k as f32 + 1.3)).sin();
            }
        }
        let b = Arc::new(b);
        let mut gain = crate::rack::new_slot("af.gain");
        gain.values = crate::fx_windows::values_for("af.gain", &[("gain".into(), -6.0206)]);
        let eq = crate::rack::new_slot("af.parametric_eq");
        for play in [P::Headphones, P::Fold, P::Speakers, P::Direct] {
            let direct = play == P::Direct;
            let out = |p| if direct { af2_engine::render_bed(p, rate, 0.0, 1.0) } else { af2_engine::render(p, rate, 0.0, 1.0) };
            let plain = out(af2_engine::buffer_program_for(b.clone(), None, play, rate));
            for (first, chain, line) in [
                (vec![gain.clone()], vec![], None),
                (vec![], vec![gain.clone()], None),
                (vec![eq.clone()], vec![gain.clone()], None),
            ] {
                let (p, _) = file_mix_program(b.clone(), &first, &chain, Default::default(), line, rate, (None, play));
                let fx = out(p);
                assert_eq!(fx.num_channels(), plain.num_channels());
                for (c, (x, y)) in fx.channels.iter().zip(&plain.channels).enumerate() {
                    for i in (12_000..36_000).step_by(7) {
                        assert!((x[i] - y[i] * 0.5).abs() < 2e-3, "{play:?} channel {c} at {i}: {} {}", x[i], y[i] * 0.5);
                    }
                }
            }
        }
        // And the editor plays it so, with the effect's window open.
        let mut st = State::new();
        st.engine = None;
        let id = st.add_doc("surround.wav".into(), None, (*b).clone());
        st.current = Some(id);
        pick(&mut st, "af.parametric_eq");
        assert_eq!(st.menu_fx.len(), 1);
        assert!(st.file_fx_heard() && !st.effect_dialog);
        st.sync_program();
        assert!(st.file_live, "its settings reach what is playing");
    }

    /// Heard before anything is applied; Apply puts just that in the file
    /// and closes it, with the rack's own effects still waiting.
    #[test]
    fn what_is_open_from_the_menu_is_heard_then_applied() {
        use af2_fx::effects::center::ID;
        let mut st = tone_file();
        let mut gain = crate::rack::new_slot("af.gain");
        gain.values = crate::fx_windows::values_for("af.gain", &[("gain".into(), -6.0206)]);
        st.file_chain.push(gain.clone());
        st.file_rack.input_db = 1.0;
        for _ in 0..2 {
            pick(&mut st, "af.gain"); // (Picked again: the one there.)
        }
        st.menu_fx[0].values = gain.values.clone();
        let before = heard(&st);
        assert!((peak(&before) - 0.125 * 1.122).abs() < 2e-3, "both are heard: {}", peak(&before));
        st.menu_fx[0].bypass = true; // (Switched off to compare.)
        crate::rack::apply_from_menu(&mut st);
        assert!((peak(&st.doc().unwrap().buf) - 0.25).abs() < 1e-3, "only its own change");
        assert!(st.menu_fx.is_empty() && st.fx_windows.is_empty());
        assert_eq!(st.file_chain.len(), 1, "the rack is as it was");
        let after = heard(&st);
        for (a, b) in before.channels[0][12_000..36_000].iter().zip(&after.channels[0][12_000..]) {
            assert!((a - b).abs() < 1e-4, "Apply does not change what is heard: {a} {b}");
        }
        st.undo();
        assert!(peak(&st.doc().unwrap().buf) > 0.49);
        assert_eq!(st.file_chain.len(), 1, "undo leaves the rack alone too");
        // Repeat Last Effect with Changes opens it again as applied.
        crate::ui::repeat_effect_adjust(&mut st);
        assert_eq!(st.menu_fx[0].values, gain.values);
        st.file_chain.clear();
        pick(&mut st, ID);
        st.menu_fx[0].values = crate::fx_windows::values_for(ID, &[("center".into(), -48.0)]);
        assert!(peak(&heard(&st)) < 1e-3);
    }

    /// Add to Rack moves it there, window and all.
    #[test]
    fn add_to_rack_moves_it_into_the_rack() {
        use crate::rack::FILE;
        let mut st = tone_file();
        st.file_rack.bypass = true;
        pick(&mut st, "af.gain");
        st.menu_fx[0].values[0] = -3.0;
        crate::rack::menu_to_rack(&mut st);
        assert!(st.menu_fx.is_empty() && st.want_effects && st.file_rack_heard());
        assert_eq!(st.file_chain[0].values[0], -3.0);
        assert_eq!(st.fx_windows, [(FILE, 0)]);
        // The same effect from the menu is a second one, out of the rack.
        pick(&mut st, "af.gain");
        assert_eq!((st.file_chain.len(), st.menu_fx.len()), (1, 1));
        st.file_chain = vec![st.file_chain[0].clone(); 16];
        crate::rack::menu_to_rack(&mut st);
        assert_eq!((st.file_chain.len(), st.menu_fx.len()), (16, 1), "a full rack takes no more");
    }

    #[test]
    fn apply_empties_the_rack_and_undo_brings_it_back() {
        crate::fx::register();
        let mut st = State::new();
        st.mode = Mode::Waveform;
        let mut b = AudioBuffer::new(48_000, 1, 4_800);
        b.channels[0].iter_mut().for_each(|s| *s = 0.5);
        let doc = st.add_doc("a.wav".into(), None, b);
        st.current = Some(doc);
        let mut gain = crate::rack::new_slot(af2_fx::effects::dynamics::GAIN);
        gain.values =
            crate::fx_windows::values_for(gain.effect.as_str(), &[("gain".into(), -6.0206)]);
        st.file_chain.push(gain);
        let level = |st: &State| st.doc().unwrap().buf.channels[0][2_000];
        crate::rack::apply_file_rack(&mut st);
        assert!((level(&st) - 0.25).abs() < 1e-3, "applied: {}", level(&st));
        assert!(st.file_chain.is_empty(), "applied effects leave the rack");
        st.undo();
        assert!((level(&st) - 0.5).abs() < 1e-6);
        assert_eq!(st.file_chain.len(), 1, "undo puts the effect back");
        st.redo();
        assert!((level(&st) - 0.25).abs() < 1e-3);
        assert!(st.file_chain.is_empty(), "redo takes it out again");
        st.undo();
        assert_eq!(st.file_chain.len(), 1);
    }
}

#[cfg(test)]
mod video_drop_tests {
    use super::*;

    /// `AF2_VIDEO=<file> cargo test -p audiform2 -- --ignored a_dropped_video --nocapture`
    #[test]
    #[ignore]
    fn a_dropped_video_lands_with_its_picture() {
        let path = PathBuf::from(std::env::var("AF2_VIDEO").expect("AF2_VIDEO"));
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        let track = st.session.tracks.first().map(|t| t.id);
        st.import_paths(
            vec![path],
            crate::sessions::Layout::Drop {
                track,
                at: 0.0,
                alt: false,
            },
        );
        for _ in 0..600 {
            st.poll_jobs();
            if st.jobs.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let clips: usize = st.session.tracks.iter().map(|t| t.clips.len()).sum();
        let msgs: Vec<String> = st.toasts.iter().map(|t| t.text.clone()).collect();
        eprintln!(
            "clips {clips}, video {:?}, docs {}, messages {msgs:?}",
            st.session.video,
            st.docs.len()
        );
        assert_eq!(clips, 1, "{msgs:?}");
        assert!(st.session.video.is_some());
    }
}

/// `s` as heard while recording from `at` onto `tracks`: on those tracks,
/// clips from `at` on are silent and a clip running into `at` ends there
/// (its fade-out shortened to fit), so only what came before the
/// recording plays.
pub fn silence_under_recording(
    s: &Session,
    tracks: &[af2_core::TrackId],
    at: f64,
) -> Session {
    let mut out = s.clone();
    for t in out.tracks.iter_mut().filter(|t| tracks.contains(&t.id)) {
        for c in &mut t.clips {
            if c.start >= at - 1e-9 {
                c.muted = true;
            } else if c.end() > at {
                let cut = c.end() - at;
                // A reversed clip's right end is the start of its span in
                // the file: what is left keeps playing the same audio.
                if c.props.reversed {
                    c.offset += cut / c.props.stretch.applied_ratio();
                }
                c.length = at - c.start;
                c.fade_in = c.fade_in.min(c.length);
                c.fade_out = c.fade_out.min(c.length - c.fade_in);
            }
        }
    }
    out
}

/// The session as a panel found it this frame, for the undo step of an
/// edit made in it. Copying a whole session every frame costs (clips,
/// notes, plug-in settings), so it is only taken on frames with input:
/// a widget can only change something when a key, click, drag, scroll
/// or text came in. (If something changed anyway, the step falls back
/// to the session as it is.)
pub struct Before(Option<Session>);

impl Before {
    pub fn take(ui: &egui::Ui, st: &State) -> Self {
        let quiet = ui.input(|i| {
            !i.pointer.any_down()
                && i.events
                    .iter()
                    .all(|e| matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerGone))
        });
        Before((!quiet).then(|| st.session.clone()))
    }

    pub fn of(s: Session) -> Self {
        Before(Some(s))
    }

    /// The session before this frame's edits.
    pub fn get(&self, st: &State) -> Session {
        self.0.clone().unwrap_or_else(|| st.session.clone())
    }

    pub fn session(&self) -> Option<&Session> {
        self.0.as_ref()
    }
}

#[cfg(test)]
mod add_track_tests {
    use super::*;
    use af2_core::TrackKind;

    #[test]
    fn a_new_track_goes_right_below_the_one_youre_on() {
        let mut st = State::new();
        st.session = af2_core::Session::new("Tracks", 48_000, 0);
        st.mode = Mode::Multitrack;
        let a = st.add_track_kind(TrackKind::Audio);
        let b = st.add_track_kind(TrackKind::Audio);
        let c = st.add_track_kind(TrackKind::Audio);
        // On the first track: the new one goes between it and the second,
        // selected, so the next goes under that.
        st.selected_track = Some(a);
        let n = st.add_track_here(TrackKind::Bus);
        let order = |st: &State| st.session.tracks.iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(order(&st), vec![a, n, b, c]);
        assert_eq!(st.selected_track, Some(n));
        let m = st.add_track_here(TrackKind::Midi);
        assert_eq!(order(&st), vec![a, n, m, b, c]);
        // One undo step each.
        st.undo();
        assert_eq!(order(&st), vec![a, n, b, c]);
        // None selected: at the bottom.
        st.selected_track = None;
        let z = st.add_track_here(TrackKind::Audio);
        assert_eq!(*order(&st).last().unwrap(), z);
    }
}
