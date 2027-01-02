// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Settings window (Edit > Settings...) and the Keyboard Shortcuts
//! window. Settings shows a list of pages on the left and the chosen
//! page on the right; nothing changes until Apply or OK, and Cancel
//! leaves everything as it was. Only settings that really do something
//! are shown: a page with none yet says what is coming.

use egui::{pos2, vec2, Align2, FontId, Rect, RichText, Sense};
use serde::{Deserialize, Serialize};

use crate::state::{data_dir, State};
use crate::theme::{c, ca, Hues, Rgb, Theme};
use crate::workspace::Workspace;

// ------------------------------------------------------------ preferences

/// How the window is drawn (read at start-up by `main.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Renderer {
    #[default]
    Wgpu,
    Glow,
}

/// The user's own colours laid over the theme's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorOverrides {
    pub waveform: Option<Rgb>,
    pub playhead: Option<Rgb>,
    pub accent: Option<Rgb>,
    pub selection: Option<Rgb>,
}

impl ColorOverrides {
    /// Puts the colours on `theme`; where there is no override the colour
    /// comes back from `fresh` (the theme as made, with the user's hues).
    pub fn apply(&self, theme: &mut Theme, fresh: &Theme) {
        theme.wave_peak = self.waveform.unwrap_or(fresh.wave_peak);
        theme.wave_centre = match self.waveform {
            Some(w) => [
                (w[0] as f32 * 0.55) as u8,
                (w[1] as f32 * 0.55) as u8,
                (w[2] as f32 * 0.55) as u8,
            ],
            None => fresh.wave_centre,
        };
        theme.playhead = self.playhead.unwrap_or(fresh.playhead);
        theme.accent = self.accent.unwrap_or(fresh.accent);
        theme.selection = self.selection.unwrap_or(fresh.selection);
    }
}

/// The editor AudiForm 2 opens in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StartView {
    #[default]
    Waveform,
    Multitrack,
}

/// The start-up jingle's default level: about 30% of the first default
/// (-12 dB), so launching is never loud.
pub const JINGLE_DB: f32 = -22.5;

/// Settings saved in `prefs.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub renderer: Renderer,
    /// Return to Start on Stop: Stop sends the playhead back to where
    /// playback began (true) or leaves it where playback reached (false).
    /// Mirrors `State::return_on_stop`.
    pub space_returns: bool,
    /// Normal, Loop Playback or Skip Selection.
    pub play_mode: crate::transport::PlayMode,
    /// How the clock, the rulers and typed times show time.
    pub time_format: crate::transport::TimeFormat,
    /// Clicks and selection edges near a ruler mark land on it.
    pub snap_ruler: bool,
    /// Dragged edges also snap to clip edges, markers and the playhead.
    pub snap_objects: bool,
    /// How far snapping reaches.
    pub snap_strength: SnapStrength,
    /// Scroll the view along with the playhead while playing.
    pub follow_playhead: bool,
    /// The Waveform editor shows the time under the mouse beside it, in
    /// the ruler's format.
    pub hover_time: bool,
    /// ...and, over the spectrum, the frequency under it.
    pub hover_freq: bool,
    /// How the Waveform editor plays a file of more than two channels
    /// (also the button on the transport).
    pub surround_play: SurroundMode,
    pub autosave: bool,
    pub autosave_minutes: u32,
    /// Each save first copies the previous file into Backups.
    pub backups: bool,
    /// How many backups of each session to keep (1 to 50).
    pub backups_keep: u32,
    /// Backups have been switched on once for a prefs file from before
    /// they were on for everyone (its "off" was usually Audiform 1's
    /// default, carried over by the import). From then on an "off" chosen
    /// in Settings stays off.
    #[serde(default)]
    pub backups_on_once: bool,
    /// What happens to audio from elsewhere imported into a saved folder
    /// session (one-file sessions always take it inside).
    pub media_policy: crate::sessions::MediaPolicy,
    /// The session's media subfolder.
    pub media_folder: String,
    /// When saving, copy in new audio that is still outside the session's
    /// folder.
    pub copy_on_save: bool,
    /// The format new sessions save as (Save As starts with it): audio in
    /// the session's folder, or everything in one file.
    pub session_storage: crate::sessions::StoragePref,
    /// The Files panel's optional columns and their widths, in order
    /// (empty: chosen by the panel's width).
    pub files_columns: Vec<(String, f32)>,
    /// Bring the Effects panel up when an effect is picked from the menu.
    pub show_effects_on_pick: bool,
    /// Spectral Repair's settings, as last set in its window (the Spot
    /// Healing Brush and Auto Heal Selection use them).
    pub spectral_repair: crate::spectral_repair::RepairPrefs,
    /// Native stand-ins (docs/native-plugins.md): a native plug-in that
    /// declares it replaces a third-party one loads in its place.
    pub stand_ins: bool,
    /// Stand-in pairs turned off in the Plug-In Manager
    /// (`native_plugins::pair_key`).
    pub stand_ins_off: Vec<String>,
    /// Frames a second for a theme's own animation while nothing else is
    /// moving (0: as fast as the screen shows them).
    pub anim_fps: u16,
    /// A theme's moving backdrop (wind, waves, drifting light); off holds it
    /// still. Splash screens animate either way.
    pub theme_motion: bool,
    /// Play the theme's splash screen or the boot sequence at start-up.
    pub splashes: bool,
    /// Play the theme's jingle with its splash (off: no jingle, ever).
    pub jingle: bool,
    /// The jingle's level, dB.
    pub jingle_db: f32,
    /// The jingle level has been moved from the first default (-12 dB) to
    /// the quieter one: kept so a level chosen later is never moved again.
    #[serde(default)]
    pub jingle_quieter: bool,
    /// Where the Live themes work out sunrise and sunset for (latitude,
    /// longitude); None: the time zone's place.
    pub live_place: Option<[f64; 2]>,
    /// The phase Mall Pastel '95 is held at ("day", "dusk", "night"...;
    /// see `mall_life::PHASES`).
    pub mall_phase: String,
    /// Text in the desktop's own UI font (KDE, GNOME, Windows, macOS)
    /// instead of the theme's.
    pub system_font: bool,
    pub colors: ColorOverrides,
    pub audio: AudioPrefs,
    /// What the Multitrack's track headers show.
    pub header_view: crate::track_views::HeaderView,
    /// The Multitrack's track headers' width in points (drag the line
    /// between headers and lanes).
    pub header_w: f32,
    /// The Getting Started tour was skipped or finished: it does not open
    /// at start-up (Help > Getting Started has it, and a box there brings
    /// it back at start-up).
    pub guide_seen: bool,
    /// Stretch handles on clip corners.
    pub stretch_handles: bool,
    /// Every audio clip shows its volume and pan lines.
    pub clip_lines: bool,
    /// MIDI clips show their notes' velocities over them in the
    /// Multitrack (View > MIDI Velocity on Clips). Off by default.
    pub midi_velocity_lines: bool,
    /// A move or trim that makes clips overlap partly on a track makes a
    /// crossfade across the overlap.
    pub auto_crossfade: bool,
    /// Bending or reshaping one half of a crossfade bends the other half
    /// the opposite way.
    pub link_crossfades: bool,
    /// The metronome's sound and level (kept here, not in sessions).
    pub metronome: af2_core::midi::MetronomeSettings,
    /// What New Audio File and New Multitrack Session start with.
    pub new_file: crate::new_dialogs::NewFileDefaults,
    pub new_session: crate::new_dialogs::NewSessionDefaults,
    /// Mix Paste as it was last used.
    pub mix_paste: crate::mix_paste::Settings,
    /// The start-up offer to import from Audiform 1 was made.
    pub af1_import_asked: bool,
    /// The editor AudiForm 2 opens in.
    pub start_view: StartView,
    /// The Favorites bar's effects and plug-ins, in order (also the
    /// Favorites menu).
    pub favorites: Vec<crate::favorites::Favorite>,
    /// Draw without waiting for the screen's refresh (less lag between the
    /// pointer and what follows it; frames capped at 240 a second).
    pub low_latency: bool,
    /// Interface Size: everything drawn this many times its usual size
    /// (Ctrl+Plus, Ctrl+Minus and Ctrl+0 change it too).
    pub ui_scale: f32,
    /// Normal playback started inside the time selection stops at its
    /// end (Transport > Stop at End of Selection, Shift+V).
    pub stop_at_sel_end: bool,
    /// Save in the Waveform editor asks before writing over the file.
    pub ask_before_save: bool,
    /// The folder a session was last saved to (Save Session As starts there).
    pub session_folder: Option<std::path::PathBuf>,
    /// Folders sessions were saved to lately, the latest first.
    pub session_recent: Vec<std::path::PathBuf>,
    /// The Windows firewall choice made in Settings (Some(true) allow,
    /// Some(false) block), applied again for each new copy of the app.
    pub firewall: Option<bool>,
    /// The program files the firewall rules cover.
    pub firewall_paths: Vec<String>,
    /// Soloing a track or bus unsolos every other (Ctrl+click always
    /// does, whatever this says).
    pub solo_exclusive: bool,
    /// Effects in a clip's own rack ring on past the clip's end (a reverb
    /// or echo tail); off, they stop at the end, so a clip fade controls
    /// all of it.
    pub clip_tails: bool,
    /// The MIDI input played on armed MIDI tracks is heard through their
    /// instrument.
    pub midi_monitor: bool,
    /// The old single velocity curve (-1 hard .. 1 soft); read from older
    /// prefs files into midi_velocity_map, then 0.
    pub midi_velocity_curve: f32,
    /// What a MIDI keyboard's touch plays: Preferences > Multitrack > MIDI's
    /// note on velocity mapping.
    pub midi_velocity_map: af2_core::midi_live::VelocityMap,
    /// Look for a newer release a few seconds after start.
    pub check_updates: bool,
    /// A release the user chose to skip (its version), not offered again.
    pub skip_update_version: String,
    /// The Piano Roll's lane height in pixels (dragged on the bar above it).
    pub piano_lane_h: f32,
    /// The Piano Roll's snap (its magnet's list).
    pub piano_snap: crate::piano_snap::Snap,
    /// The level meters' range, response, hold, type and clip lights.
    pub meters: crate::meters::MeterPrefs,
    /// Linux: the AppImage's menu entry and the theme's icon in the
    /// taskbar may be written to ~/.local/share (`linux_desktop.rs`).
    /// Turning it off takes them out.
    #[cfg(target_os = "linux")]
    pub desktop_integration: bool,
    /// Linux: errors and long jobs finishing while the window isn't in
    /// front go out as desktop notifications.
    #[cfg(target_os = "linux")]
    pub desktop_notifications: bool,
    /// The interface language's code ("de", "ja", ...); None follows the
    /// system's language (Settings > Appearance > Language).
    pub language: Option<String>,
}

/// Settings > Audio Devices and Settings > Channel Routing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioPrefs {
    /// The system's own driver, or ASIO.
    pub host: af2_engine::HostKind,
    /// The ASIO driver (None: the best guess among those installed).
    pub asio_driver: Option<String>,
    /// Play through this device (None: the system default). System
    /// driver only: on ASIO the driver is the device.
    pub output: Option<String>,
    /// Record from this device (None: the system default).
    pub input: Option<String>,
    /// Frames per audio buffer (None: the driver's own).
    pub buffer: Option<u32>,
    /// Sample rate to run the device at (None: the device's own).
    pub rate: Option<u32>,
    /// Which outputs the stereo mix and 3D speakers play on.
    pub map: af2_engine::OutputMap,
}

impl AudioPrefs {
    pub fn choice(&self) -> af2_engine::DeviceChoice {
        af2_engine::DeviceChoice {
            host: self.host,
            asio_driver: self.asio_driver.clone(),
            output: self.output.clone(),
            input: self.input.clone(),
            buffer: self.buffer,
            rate: self.rate,
            map: self.map.clone(),
        }
    }
}

/// What a device listing is for: the driver, the ASIO driver, and the
/// output whose rates and buffer sizes are shown.
type ScanKey = (af2_engine::HostKind, Option<String>, Option<String>);

fn scan_key(a: &AudioPrefs) -> ScanKey {
    match a.host {
        af2_engine::HostKind::System => (a.host, None, a.output.clone()),
        af2_engine::HostKind::Asio => (a.host, a.asio_driver.clone(), None),
    }
}

/// The devices found for one driver choice: listed when the page opens,
/// again whenever the driver changes (the lists follow it), and on
/// Refresh.
#[derive(Clone)]
struct Scan {
    key: ScanKey,
    list: af2_engine::DeviceList,
    /// The newest listing came back empty for the same driver (one busy
    /// for a moment, or just restarted); this is the last one that had
    /// devices.
    stale: bool,
}

fn has_devices(l: &af2_engine::DeviceList) -> bool {
    !l.outputs.is_empty() || !l.inputs.is_empty()
}

/// A new listing, keeping the previous one's devices when the new one is
/// empty for the same driver.
fn merge_scan(prev: Option<&Scan>, key: ScanKey, list: af2_engine::DeviceList) -> Scan {
    match prev {
        Some(p)
            if p.key.0 == key.0
                && p.key.1 == key.1
                && !has_devices(&list)
                && has_devices(&p.list) =>
        {
            let mut kept = p.list.clone();
            kept.error = list.error;
            Scan {
                key,
                list: kept,
                stale: true,
            }
        }
        _ => Scan {
            key,
            list,
            stale: false,
        },
    }
}

/// Something a page asks the window to do with the app.
#[derive(Clone, Copy, PartialEq)]
enum PageAct {
    RefreshDevices,
    ReloadThemes,
    ImportAf1,
    /// Play the chosen theme's jingle at the volume set.
    TryJingle,
}

/// The Interface Size choices.
pub const UI_SCALES: [f32; 9] = [0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5];

/// How far snapping reaches: how near (on screen) an edge has to come to
/// a mark before it jumps there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SnapStrength {
    Weak,
    #[default]
    Normal,
    Strong,
}

impl SnapStrength {
    pub const ALL: [SnapStrength; 3] = [SnapStrength::Weak, SnapStrength::Normal, SnapStrength::Strong];

    /// Times the usual reach (Normal is how it always was).
    pub fn scale(self) -> f32 {
        match self {
            SnapStrength::Weak => 0.5,
            SnapStrength::Normal => 1.0,
            SnapStrength::Strong => 2.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SnapStrength::Weak => crate::i18n::mark("Weak"),
            SnapStrength::Normal => crate::i18n::mark("Normal"),
            SnapStrength::Strong => crate::i18n::mark("Strong"),
        }
    }
}

/// How a file of more than two channels plays in the Waveform editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SurroundMode {
    /// Straight to the speaker outputs when Channel Routing has them set
    /// up and the device has enough; else headphones.
    #[default]
    Auto,
    /// Plain stereo fold-down: no spatial processing.
    Fold,
    /// Binaural, for headphones.
    Headphones,
    /// Binaural for a pair of bookshelf speakers or monitors (crosstalk
    /// cancelled).
    Speakers,
    /// Each channel to its own device output.
    Direct,
}

impl SurroundMode {
    pub const ALL: [SurroundMode; 5] = [
        SurroundMode::Auto,
        SurroundMode::Fold,
        SurroundMode::Headphones,
        SurroundMode::Speakers,
        SurroundMode::Direct,
    ];

    /// Short, for the transport button.
    pub fn label(self) -> &'static str {
        match self {
            SurroundMode::Auto => "Auto",
            SurroundMode::Fold => "Stereo fold",
            SurroundMode::Headphones => "Headphones",
            SurroundMode::Speakers => "Speakers",
            SurroundMode::Direct => "Direct outs",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            SurroundMode::Auto => {
                "Auto: to your speaker outputs when Channel Routing has them, else headphones"
            }
            SurroundMode::Fold => "Stereo fold-down: plain stereo, no spatial processing",
            SurroundMode::Headphones => {
                "Headphones: every channel placed around your head (binaural)"
            }
            SurroundMode::Speakers => {
                "Bookshelf speakers / monitors: binaural with crosstalk cancelled"
            }
            SurroundMode::Direct => {
                "Direct outputs: each channel to its own output (Channel Routing)"
            }
        }
    }
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs {
            renderer: Renderer::Wgpu,
            space_returns: false,
            play_mode: crate::transport::PlayMode::Normal,
            time_format: crate::transport::TimeFormat::MinSec,
            snap_ruler: true,
            snap_objects: true,
            snap_strength: SnapStrength::Normal,
            follow_playhead: true,
            hover_time: true,
            hover_freq: true,
            surround_play: SurroundMode::Auto,
            autosave: true,
            autosave_minutes: 2,
            backups: true,
            backups_keep: 10,
            backups_on_once: true,
            media_policy: crate::sessions::MediaPolicy::Copy,
            media_folder: "Audio".into(),
            copy_on_save: true,
            session_storage: Default::default(),
            files_columns: Vec::new(),
            show_effects_on_pick: true,
            spectral_repair: Default::default(),
            stand_ins: true,
            stand_ins_off: Vec::new(),
            anim_fps: 30,
            theme_motion: true,
            splashes: true,
            jingle: true,
            jingle_db: JINGLE_DB,
            jingle_quieter: true,
            live_place: None,
            mall_phase: "day".into(),
            system_font: false,
            colors: ColorOverrides::default(),
            audio: AudioPrefs::default(),
            header_view: Default::default(),
            header_w: 210.0,
            guide_seen: false,
            stretch_handles: false,
            clip_lines: true,
            midi_velocity_lines: false,
            auto_crossfade: true,
            link_crossfades: true,
            metronome: Default::default(),
            new_file: Default::default(),
            new_session: Default::default(),
            mix_paste: Default::default(),
            af1_import_asked: false,
            start_view: StartView::Waveform,
            favorites: Vec::new(),
            low_latency: true,
            ui_scale: 1.0,
            stop_at_sel_end: true,
            ask_before_save: false,
            session_folder: None,
            session_recent: Vec::new(),
            firewall: None,
            firewall_paths: Vec::new(),
            solo_exclusive: false,
            clip_tails: true,
            midi_monitor: true,
            midi_velocity_curve: 0.0,
            midi_velocity_map: Default::default(),
            check_updates: true,
            skip_update_version: String::new(),
            piano_lane_h: crate::pianoroll::LANE_H,
            piano_snap: Default::default(),
            meters: Default::default(),
            #[cfg(target_os = "linux")]
            desktop_integration: true,
            #[cfg(target_os = "linux")]
            desktop_notifications: true,
            language: None,
        }
    }
}

impl Prefs {
    fn path() -> std::path::PathBuf {
        data_dir().join("prefs.json")
    }

    pub fn load() -> Prefs {
        let mut p: Prefs = std::fs::read_to_string(Prefs::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        p.carry_old_velocity_curve();
        p.carry_backups_on();
        // The first jingle default (-12 dB) was too loud at launch: a level
        // left there drops to the quieter default, once.
        if !p.jingle_quieter {
            if (p.jingle_db + 12.0).abs() < 1e-3 {
                p.jingle_db = JINGLE_DB;
            }
            p.jingle_quieter = true;
        }
        crate::skin::set_system_font(p.system_font);
        p
    }

    /// Backups come on, once, for a prefs file saved before they were on
    /// for everyone (see `backups_on_once`).
    pub fn carry_backups_on(&mut self) {
        if !self.backups_on_once {
            self.backups = true;
            self.backups_on_once = true;
        }
    }

    /// A velocity curve set before the velocity map existed becomes the
    /// map (one bent stretch, the same values).
    pub fn carry_old_velocity_curve(&mut self) {
        if self.midi_velocity_curve.abs() > 1e-3
            && self.midi_velocity_map == af2_core::midi_live::VelocityMap::linear()
        {
            self.midi_velocity_map =
                af2_core::midi_live::VelocityMap::from_curve(self.midi_velocity_curve);
        }
        self.midi_velocity_curve = 0.0;
        self.midi_velocity_map.tidy();
    }

    pub fn save(&self) {
        crate::skin::set_system_font(self.system_font);
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Prefs::path(), s);
        }
    }
}

use crate::i18n::{mark, tr};
use crate::zoom::{WheelAnchor, ZoomPrefs};

// ------------------------------------------------------------ the window

pub(crate) const PAGES: [&str; 18] = [
    "General",
    "Appearance",
    "Audio Devices",
    "Channel Routing",
    "Autosave",
    "Session Media",
    "Editing",
    "Effects",
    "Audio Separation",
    "Cache and Files",
    "Markers",
    "Multitrack",
    "Clips",
    "Playback and Recording",
    "Spectrum Views",
    "Time Display",
    "Loudness",
    "Privacy",
];

/// What each page will hold that AudiForm 2 cannot do yet.
fn coming(page: &str) -> &'static [&'static str] {
    match page {
        "Editing" => {
            const {
                &[mark(
                    "The shape new fades start as: straight, or a curve smooth at both ends.",
                )]
            }
        }
        "Playback and Recording" => {
            const {
                &[
                    mark("Meter yellow and red levels."),
                    mark("Recording latency offset, punch-in and pre-roll."),
                ]
            }
        }
        "Time Display" => {
            const {
                &[mark(
                    "The time format (decimal, samples, bars and beats, SMPTE).",
                )]
            }
        }
        "Loudness" => const { &[mark("The loudness region and target.")] },
        "Cache and Files" => {
            const {
                &[mark(
                    "Cache sizes, and clearing the waveform drawings (they are rebuilt on demand).",
                )]
            }
        }
        _ => &[],
    }
}

/// The dialog's working copy: what Apply or OK will set.
#[derive(Clone)]
struct Draft {
    prefs: Prefs,
    zoom: ZoomPrefs,
    theme: String,
    hues: Option<Hues>,
    visuals: u8,
    intro: bool,
    realistic: bool,
    workspace: Workspace,
    devices: Option<Scan>,
    /// The layout Channel Routing shows speakers for.
    routing_layout: Option<af2_core::space::SpaceLayout>,
    act: Option<PageAct>,
}

impl Draft {
    fn from(st: &State, zoom: ZoomPrefs) -> Draft {
        let mut prefs = st.prefs.clone();
        prefs.space_returns = st.return_on_stop;
        Draft {
            prefs,
            zoom,
            theme: st.theme_base.name.clone(),
            hues: st.hues,
            visuals: st.visuals_mode,
            intro: st.theme.intro,
            realistic: st.theme.realistic,
            workspace: st.workspace,
            devices: None,
            routing_layout: None,
            act: None,
        }
    }

    /// Back to the defaults, for one page.
    fn reset_page(&mut self, page: &str, st: &State) {
        let d = Prefs::default();
        match page {
            "General" => {
                self.prefs.start_view = d.start_view;
                self.prefs.check_updates = d.check_updates;
                self.zoom = ZoomPrefs::default();
                self.workspace = Workspace::from_key("");
                #[cfg(target_os = "linux")]
                {
                    self.prefs.desktop_integration = d.desktop_integration;
                    self.prefs.desktop_notifications = d.desktop_notifications;
                }
            }
            "Appearance" => {
                self.hues = None;
                self.visuals = 0;
                let base = st.themes.iter().find(|t| t.name == self.theme);
                self.intro = base.is_none_or(|t| t.intro);
                self.realistic = base.is_none_or(|t| t.realistic);
                self.prefs.colors = d.colors;
                self.prefs.system_font = d.system_font;
                self.prefs.language = d.language;
                self.prefs.anim_fps = d.anim_fps;
                self.prefs.theme_motion = d.theme_motion;
                self.prefs.splashes = d.splashes;
                self.prefs.jingle = d.jingle;
                self.prefs.jingle_db = d.jingle_db;
                self.prefs.live_place = d.live_place;
                self.prefs.mall_phase = d.mall_phase.clone();
                self.prefs.renderer = d.renderer;
                self.prefs.low_latency = d.low_latency;
                self.prefs.ui_scale = d.ui_scale;
            }
            "Autosave" => {
                self.prefs.autosave = d.autosave;
                self.prefs.autosave_minutes = d.autosave_minutes;
                self.prefs.backups = d.backups;
                self.prefs.backups_keep = d.backups_keep;
                self.prefs.ask_before_save = d.ask_before_save;
            }
            "Session Media" => {
                self.prefs.media_policy = d.media_policy;
                self.prefs.media_folder = d.media_folder.clone();
                self.prefs.copy_on_save = d.copy_on_save;
                self.prefs.session_storage = d.session_storage;
            }
            "Effects" => self.prefs.show_effects_on_pick = d.show_effects_on_pick,
            "Multitrack" => {
                self.prefs.solo_exclusive = d.solo_exclusive;
                self.prefs.clip_tails = d.clip_tails;
                self.prefs.midi_monitor = d.midi_monitor;
                self.prefs.midi_velocity_map = d.midi_velocity_map.clone();
            }
            "Clips" => {
                self.prefs.auto_crossfade = d.auto_crossfade;
                self.prefs.link_crossfades = d.link_crossfades;
            }
            "Audio Devices" => {
                // The channel map has its own page.
                let map = self.prefs.audio.map.clone();
                self.prefs.audio = d.audio.clone();
                self.prefs.audio.map = map;
            }
            "Channel Routing" => self.prefs.audio.map = d.audio.map.clone(),
            "Playback and Recording" => {
                self.prefs.space_returns = d.space_returns;
                self.prefs.follow_playhead = d.follow_playhead;
                self.prefs.stop_at_sel_end = d.stop_at_sel_end;
                self.prefs.hover_time = d.hover_time;
                self.prefs.hover_freq = d.hover_freq;
                self.prefs.surround_play = d.surround_play;
            }
            _ => {}
        }
    }

    fn apply(&self, st: &mut State) {
        if self.theme != st.theme_base.name {
            if let Some(t) = st.themes.iter().find(|t| t.name == self.theme).cloned() {
                st.set_theme(t);
                let _ = std::fs::create_dir_all(data_dir());
                let _ = std::fs::write(data_dir().join("theme.txt"), &self.theme);
            }
        }
        if self.hues != st.hues {
            st.set_hues(self.hues);
        }
        for t in [&mut st.theme, &mut st.theme_base] {
            t.intro = self.intro;
            t.realistic = self.realistic;
        }
        if self.visuals != st.visuals_mode {
            st.visuals_mode = self.visuals;
            st.visuals_lite = false;
            let _ = std::fs::create_dir_all(data_dir());
            let _ = std::fs::write(data_dir().join("visuals.txt"), self.visuals.to_string());
        }
        if self.workspace != st.workspace {
            st.want_workspace = Some(self.workspace);
        }
        if self.prefs.language != st.prefs.language {
            crate::i18n::set(self.prefs.language.as_deref());
            // Fonts for the new language's script (read only for CJK).
            st.theme_changed = true;
        }
        st.return_on_stop = self.prefs.space_returns;
        crate::settings::apply_clip_tails(&self.prefs);
        // The transport's own choices may have changed while the window
        // was open (they are not on its pages): keep them.
        let mut prefs = self.prefs.clone();
        prefs.play_mode = st.prefs.play_mode;
        prefs.time_format = st.prefs.time_format;
        prefs.snap_ruler = st.prefs.snap_ruler;
        prefs.snap_objects = st.prefs.snap_objects;
        prefs.snap_strength = st.prefs.snap_strength;
        prefs.header_view = st.prefs.header_view;
        prefs.header_w = st.prefs.header_w;
        prefs.guide_seen = st.prefs.guide_seen;
        prefs.stretch_handles = st.prefs.stretch_handles;
        prefs.clip_lines = st.prefs.clip_lines;
        prefs.midi_velocity_lines = st.prefs.midi_velocity_lines;
        prefs.metronome = st.prefs.metronome;
        prefs.new_file = st.prefs.new_file.clone();
        prefs.new_session = st.prefs.new_session.clone();
        prefs.af1_import_asked = st.prefs.af1_import_asked;
        prefs.favorites = st.prefs.favorites.clone();
        prefs.session_folder = st.prefs.session_folder.clone();
        prefs.session_recent = st.prefs.session_recent.clone();
        // Nor are these (the meters' menu, the Piano Roll's lane bar,
        // Skip This Version in the update window).
        prefs.meters = st.prefs.meters;
        prefs.piano_lane_h = st.prefs.piano_lane_h;
        prefs.skip_update_version = st.prefs.skip_update_version.clone();
        prefs.files_columns = st.prefs.files_columns.clone();
        if prefs != st.prefs {
            let reopen = prefs.audio != st.prefs.audio;
            st.prefs = prefs;
            st.prefs.save();
            if reopen {
                st.reopen_audio();
            }
        }
        st.theme_changed = true;
    }
}

#[derive(Default)]
pub struct SettingsUi {
    pub open: bool,
    page: usize,
    draft: Option<Draft>,
}

impl SettingsUi {
    pub fn open(&mut self) {
        self.open = true;
        self.draft = None;
    }

    pub fn show(&mut self, ctx: &egui::Context, st: &mut State) {
        if !self.open {
            self.draft = None;
            return;
        }
        let th = st.theme.clone();
        let mut draft = self
            .draft
            .take()
            .unwrap_or_else(|| Draft::from(st, st.zoom));
        let mut window_open = true;
        let mut close = false;
        let mut apply = false;
        let size = vec2(820.0, 540.0)
            .min(ctx.screen_rect().size() - vec2(40.0, 60.0))
            .max(vec2(520.0, 360.0));
        crate::ui::popup(
            ctx,
            egui::Id::new(("af2-popup", "settings.rs", 0)),
            tr("Settings"),
        )
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .fixed_size(size)
        .pivot(Align2::CENTER_CENTER)
        .default_pos(ctx.screen_rect().center())
        .show(ctx, |ui| {
            egui::TopBottomPanel::bottom("settings-foot")
                .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(0.0, 8.0)))
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    hairline(ui, &th);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Reset This Page")).clicked() {
                            draft.reset_page(PAGES[self.page], st);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let ok = egui::Button::new(
                                RichText::new(format!("   {}   ", tr("OK")))
                                    .strong()
                                    .color(th.on_accent()),
                            )
                            .fill(c(th.accent));
                            if ui.add(ok).clicked() {
                                apply = true;
                                close = true;
                            }
                            if ui.button(tr("Apply")).clicked() {
                                apply = true;
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                close = true;
                            }
                        });
                    });
                });
            egui::SidePanel::left("settings-nav")
                .resizable(false)
                .exact_width(196.0)
                .frame(egui::Frame::none())
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("settings-nav-scroll")
                        .show(ui, |ui| {
                            for (i, name) in PAGES.iter().enumerate() {
                                if nav_item(ui, name, i == self.page, &th) {
                                    self.page = i;
                                }
                            }
                        });
                });
            egui::CentralPanel::default()
                .frame(egui::Frame::none().inner_margin(egui::Margin {
                    left: 18.0,
                    right: 6.0,
                    top: 2.0,
                    bottom: 0.0,
                }))
                .show_inside(ui, |ui| {
                    let name = PAGES[self.page];
                    ui.label(RichText::new(tr(name)).size(19.0).color(c(th.text)));
                    ui.add_space(4.0);
                    hairline(ui, &th);
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .id_salt("settings-page-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            page(ui, name, &mut draft, st, &th);
                            let todo = coming(name);
                            if !todo.is_empty() {
                                ui.add_space(10.0);
                                for t in todo {
                                    note(ui, &th, &tr!("Coming: {0}", tr(t)));
                                }
                            }
                        });
                });
        });
        match draft.act.take() {
            Some(PageAct::RefreshDevices) => {
                ensure_scan(&mut draft, st, true);
            }
            Some(PageAct::ReloadThemes) => {
                st.themes = crate::theme::load_all(&crate::theme::user_dir());
            }
            Some(PageAct::TryJingle) => {
                let name = st
                    .themes
                    .iter()
                    .find(|t| t.name == draft.theme)
                    .map_or_else(|| st.theme.jingle.clone(), |t| t.jingle.clone());
                let gain = crate::jingles::gain(draft.prefs.jingle_db);
                if let (Some(buf), Some(e)) = (crate::jingles::decode(&name), st.engine.as_mut()) {
                    e.play_chime(&buf, gain);
                }
            }
            Some(PageAct::ImportAf1) => {
                // The import changes settings under the open dialog: close
                // it so its copy does not write the old ones back.
                if crate::af1_import::open(st) {
                    self.open = false;
                    self.draft = None;
                    return;
                }
            }
            None => {}
        }
        if apply {
            draft.apply(st);
            st.zoom = draft.zoom;
            st.zoom.save();
        }
        if close || !window_open {
            self.open = false;
            self.draft = None;
        } else {
            self.draft = Some(draft);
        }
    }
}

/// A page's settings.
fn page(ui: &mut egui::Ui, name: &str, d: &mut Draft, st: &mut State, th: &Theme) {
    match name {
        "General" => {
            group(ui, th, "Updates", |ui| {
                ui.checkbox(
                    &mut d.prefs.check_updates,
                    tr("Check for a newer version when AudiForm 2 starts"),
                );
                note(ui, th, "Only GitHub's list of releases is asked; nothing about you or your work is sent. Help > Check for Updates looks any time.");
                if !st.prefs.skip_update_version.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "Ignoring version {}.",
                            st.prefs.skip_update_version
                        ));
                        if ui.button(tr("Ask Again")).clicked() {
                            st.prefs.skip_update_version.clear();
                            st.prefs.save();
                            st.update_shown = false;
                        }
                    });
                }
            });
            #[cfg(target_os = "linux")]
            group(ui, th, "Desktop", |ui| {
                ui.checkbox(
                    &mut d.prefs.desktop_notifications,
                    tr("Notify me of errors and finished exports, bounces, archives and stem separations while AudiForm 2 isn't in front"),
                );
                note(ui, th, "Through your desktop's notifications. Other messages (\"Saved ...\") stay in the window.");
                ui.add_space(6.0);
                ui.checkbox(
                    &mut d.prefs.desktop_integration,
                    tr("Desktop integration: the AppImage's applications menu entry, and the theme's icon in the taskbar"),
                );
                note(ui, th, "Writes a menu entry and icons to ~/.local/share, only for an AppImage. On Wayland the taskbar shows the icon the entry names; the title bar picks up a new theme's icon the next time AudiForm 2 starts. Turning this off takes out everything AudiForm 2 wrote there.");
            });
            group(ui, th, "Windows network prompts", |ui| {
                note(ui, th, "Windows asks \"Allow access to the network?\" when a program listens for connections. In AudiForm 2 that is usually a plug-in checking its licence, since plug-ins run inside AudiForm 2's plug-in host. A firewall rule for AudiForm 2 stops the question for good, on every kind of network. Plug-ins run from one fixed copy of the plug-in host, so the rule (or your answer to Windows' own question) covers every build of AudiForm 2, and Windows asks for permission to add it only once.");
                ui.horizontal(|ui| {
                    if ui
                        .button(tr("Allow network access"))
                        .on_hover_text(tr("Plug-ins that check their licence online keep working (recommended)"))
                        .clicked()
                    {
                        d.prefs.firewall = Some(true);
                        d.prefs.firewall_paths = firewall_rule(true, &d.prefs.firewall_paths);
                    }
                    if ui
                        .button(tr("Block network access"))
                        .on_hover_text(tr("No prompts and no network use; plug-ins that need to authorise online may stop working"))
                        .clicked()
                    {
                        d.prefs.firewall = Some(false);
                        d.prefs.firewall_paths = firewall_rule(false, &d.prefs.firewall_paths);
                    }
                });
                match d.prefs.firewall {
                    Some(true) => note(ui, th, "Set to allow."),
                    Some(false) => note(ui, th, "Set to block."),
                    None => {}
                }
            });
            group(ui, th, "Audiform 1", |ui| {
                ui.horizontal(|ui| {
                    if ui.button(tr("Import from Audiform 1...")).clicked() {
                        d.act = Some(PageAct::ImportAf1);
                    }
                    note(ui, th, "Settings and the VST3 plug-in scan.");
                });
            });
            group(ui, th, "Start-up", |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Open in"));
                    ui.radio_value(
                        &mut d.prefs.start_view,
                        StartView::Waveform,
                        tr("Waveform Editor"),
                    );
                    ui.radio_value(
                        &mut d.prefs.start_view,
                        StartView::Multitrack,
                        tr("Multitrack Editor"),
                    );
                });
                note(ui, th, "The editor in front when AudiForm 2 starts. Opening a session still brings up the Multitrack.");
            });
            group(ui, th, "Workspace", |ui| {
                egui::ComboBox::from_id_salt("settings-workspace")
                    .selected_text(d.workspace.name())
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for w in Workspace::ALL {
                            ui.selectable_value(&mut d.workspace, w, w.name())
                                .on_hover_text(w.about());
                        }
                    });
                note(ui, th, "The arrangement of panels the window opens with. Each workspace keeps its own layout as you leave it.");
            });
            group(ui, th, "Mouse wheel", |ui| {
                ui.checkbox(
                    &mut d.zoom.wheel_zooms_waveform,
                    tr("The mouse wheel over the waveform zooms in time (Waveform editor; in the Multitrack the wheel zooms over the ruler and scrolls over the tracks)"),
                );
                ui.horizontal(|ui| {
                    ui.label(tr("Each wheel step zooms by"));
                    ui.add(
                        egui::DragValue::new(&mut d.zoom.step_percent)
                            .range(2.0..=100.0)
                            .speed(0.5)
                            .max_decimals(0),
                    );
                    ui.label(tr("% a step"));
                });
            });
            group(ui, th, "Wheel zoom centers on", |ui| {
                for (a, label) in [
                    (
                        WheelAnchor::Pointer,
                        mark("The mouse pointer (as over the time ruler)"),
                    ),
                    (WheelAnchor::Playhead, mark("The playhead")),
                ] {
                    ui.radio_value(&mut d.zoom.wheel_anchor, a, tr(label));
                }
            });
        }
        "Appearance" => appearance(ui, d, st, th),
        "Audio Devices" => audio_devices(ui, d, st, th),
        "Channel Routing" => channel_routing(ui, d, st, th),
        "Autosave" => {
            group(ui, th, "Autosave", |ui| {
                ui.checkbox(
                    &mut d.prefs.autosave,
                    tr("Save a copy of an unsaved Multitrack session on its own"),
                );
                ui.add_enabled_ui(d.prefs.autosave, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(tr("Every"));
                        ui.add(
                            egui::DragValue::new(&mut d.prefs.autosave_minutes)
                                .range(1..=60)
                                .speed(0.2),
                        );
                        ui.label(if d.prefs.autosave_minutes == 1 {
                            tr("minute")
                        } else {
                            tr("minutes")
                        });
                    });
                });
                let p = data_dir().join("autosave");
                note(
                    ui,
                    th,
                    &format!(
                        "Every open session with unsaved changes gets its own copy in {}; your own files are never touched. Saving or closing a session deletes its copy. Copies left when AudiForm 2 did not close normally are offered at the next start.",
                        p.display()
                    ),
                );
            });
            group(ui, th, "Saving in the Waveform editor", |ui| {
                ui.checkbox(
                    &mut d.prefs.ask_before_save,
                    tr("Ask before Save writes over the original audio file"),
                );
                note(
                    ui,
                    th,
                    "Save As and Save Selection As always ask for a name instead.",
                );
            });
            group(ui, th, "Backups", |ui| {
                ui.checkbox(
                    &mut d.prefs.backups,
                    tr("Before each save, copy the session file as it was into a Backups folder beside it"),
                );
                ui.add_enabled_ui(d.prefs.backups, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(tr("Keep the newest"));
                        ui.add(
                            egui::DragValue::new(&mut d.prefs.backups_keep)
                                .range(1..=50)
                                .speed(0.2),
                        );
                        ui.label(tr("backups of each session"));
                    });
                });
                note(ui, th, "Backups are named after the session and the time it was saved (UTC). Only these are ever deleted.");
                note(ui, th, "A one-file session's backup holds only its session part, a few KB: its audio stays in the session file, and audio a later save leaves out is kept beside the backups while one still needs it. File > Restore From Backup... opens one as a new session.");
                let dir = st.session_path.as_deref().map(crate::sessions::backups_dir);
                let has = dir.as_deref().is_some_and(std::path::Path::is_dir);
                if ui
                    .add_enabled(has, egui::Button::new(tr("Show Backups Folder")))
                    .on_hover_text(tr("The Backups folder beside the session in front"))
                    .on_disabled_hover_text(tr("The session in front has no backups yet"))
                    .clicked()
                {
                    if let Some(d) = dir {
                        crate::sessions::reveal_dir(&d);
                    }
                }
            });
        }
        "Session Media" => session_media(ui, d, th),
        "Multitrack" => {
            group(ui, th, "Solo", |ui| {
                ui.checkbox(
                    &mut d.prefs.solo_exclusive,
                    tr("Exclusive solo: soloing a track or bus un-solos the others"),
                );
                note(
                    ui,
                    th,
                    "Ctrl+click on S always solos that track only. Ctrl+Shift+click on M, S \
                     or R sets it on every track. Soloing a bus solos what feeds it.",
                );
            });
            group(ui, th, "Clip effects", |ui| {
                ui.checkbox(
                    &mut d.prefs.clip_tails,
                    tr(
                        "Clip effects ring past the clip: a reverb or echo in a clip's own \
                     effects keeps its tail after the clip ends",
                    ),
                );
                note(
                    ui,
                    th,
                    "Off, a clip's effects stop at its end, so the clip's fade-out also \
                     fades a feedback echo or reverb. Effects on the track always ring on.",
                );
            });
            group(ui, th, "MIDI", |ui| {
                ui.checkbox(
                    &mut d.prefs.midi_monitor,
                    tr("Hear what you play on armed MIDI tracks through their instrument"),
                );
                ui.add_space(6.0);
                velocity_map_ui(ui, th, &mut d.prefs.midi_velocity_map);
            });
        }
        "Clips" => {
            group(ui, th, "Overlapping clips", |ui| {
                ui.checkbox(
                    &mut d.prefs.auto_crossfade,
                    tr("Automatic crossfades: clips moved or trimmed to overlap crossfade across the overlap"),
                );
                note(
                    ui,
                    th,
                    "The earlier clip fades out and the later one fades in across exactly the \
                     overlap. A clip wholly inside another gets none: the clip on top covers \
                     the one under it. An automatic crossfade goes when the overlap does; \
                     fades you set yourself stay.",
                );
                ui.checkbox(
                    &mut d.prefs.link_crossfades,
                    tr("Link crossfades: bending one half of a crossfade bends the other the opposite way"),
                );
                note(
                    ui,
                    th,
                    "Dragging a fade handle up or down, picking Straight, Curve or Bell, or \
                     Reset Skew on one clip of a crossfade sets its partner's fade too.",
                );
            });
        }
        "Effects" => {
            group(ui, th, "Effects menu", |ui| {
                ui.checkbox(
                    &mut d.prefs.show_effects_on_pick,
                    tr("Bring up the Effects panel when you pick an effect from the Effects menu"),
                );
                note(
                    ui,
                    th,
                    "Off: the effect is chosen in the Effects panel, ready for when you go to it.",
                );
            });
        }
        "Audio Separation" => {
            group(ui, th, "Model folders", |ui| {
                info(ui, th, "AudiForm 2", &st.sep_dirs.own.display().to_string());
                if let Some(l) = &st.sep_dirs.legacy {
                    info(ui, th, "Audiform", &l.display().to_string());
                }
                note(
                    ui,
                    th,
                    "Stem separation models are looked for in these folders.",
                );
            });
        }
        "Cache and Files" => {
            group(ui, th, "Data folder", |ui| {
                let dir = data_dir();
                ui.label(RichText::new(dir.display().to_string()).monospace());
                note(ui, th, "Themes, layouts, keyboard shortcuts, these settings and autosaves are kept here.");
                ui.horizontal(|ui| {
                    if ui.button(tr("Copy Path")).clicked() {
                        ui.ctx().copy_text(dir.display().to_string());
                    }
                    if ui.button(tr("Open Folder")).clicked() {
                        let _ = std::fs::create_dir_all(&dir);
                        let opener = if cfg!(windows) {
                            "explorer"
                        } else if cfg!(target_os = "macos") {
                            "open"
                        } else {
                            "xdg-open"
                        };
                        let _ = std::process::Command::new(opener).arg(&dir).spawn();
                    }
                });
            });
        }
        "Playback and Recording" => {
            group(ui, th, "Stop (Space while playing)", |ui| {
                ui.radio_value(
                    &mut d.prefs.space_returns,
                    false,
                    tr("Leaves the playhead where playback reached"),
                );
                ui.radio_value(
                    &mut d.prefs.space_returns,
                    true,
                    tr("Returns to where playback started (Return to Start on Stop, Shift+X)"),
                );
            });
            group(ui, th, "While playing", |ui| {
                ui.checkbox(
                    &mut d.prefs.follow_playhead,
                    tr("Follow the playhead: the view scrolls along when it reaches the edge"),
                );
                ui.checkbox(
                    &mut d.prefs.stop_at_sel_end,
                    tr("Stop at the end of the selection when playback starts inside it (Shift+V)"),
                );
            });
            group(ui, th, "Beside the mouse (Waveform editor)", |ui| {
                ui.checkbox(
                    &mut d.prefs.hover_time,
                    tr("The time under the mouse, as the ruler shows time"),
                );
                ui.checkbox(
                    &mut d.prefs.hover_freq,
                    tr("Over the spectrum, the frequency under the mouse"),
                );
            });
            group(ui, th, "Surround files (Waveform editor)", |ui| {
                for m in SurroundMode::ALL {
                    ui.radio_value(&mut d.prefs.surround_play, m, m.describe());
                }
            });
        }
        _ => {
            if coming(name).is_empty() {
                note(
                    ui,
                    th,
                    &format!("Settings for {} are coming.", name.to_lowercase()),
                );
            }
        }
    }
}

/// The device listing for the draft's driver choice, listing again when
/// the choice changed (or `force`). An ASIO driver other than the one
/// playing is not loaded just to list it (a process can hold one driver):
/// it is listed once Apply has switched to it.
fn ensure_scan(d: &mut Draft, st: &State, force: bool) -> Scan {
    use af2_engine::HostKind;
    let key = scan_key(&d.prefs.audio);
    let fresh = d.devices.as_ref().is_some_and(|s| s.key == key);
    if force || !fresh {
        let busy_with = st
            .engine
            .as_ref()
            .filter(|e| e.host == HostKind::Asio && key.0 == HostKind::Asio)
            .map(|e| e.device.clone());
        let wanted = (key.0 == HostKind::Asio)
            .then(|| {
                af2_engine::devices::pick_driver(
                    &af2_engine::devices::asio_drivers(),
                    key.1.as_deref(),
                )
            })
            .flatten();
        let list = match (busy_with, wanted) {
            (Some(open), Some(w)) if open != w => af2_engine::DeviceList {
                host: HostKind::Asio,
                driver: format!("ASIO ({w})"),
                asio_drivers: af2_engine::devices::asio_drivers(),
                asio_driver: Some(w.clone()),
                error: Some(format!(
                    "{open} is in use. Press Apply to switch to {w}; its inputs and outputs \
                     are listed once it is open."
                )),
                ..Default::default()
            },
            _ => af2_engine::devices::list(key.0, key.1.as_deref(), key.2.as_deref()),
        };
        d.devices = Some(merge_scan(d.devices.as_ref(), key, list));
    }
    d.devices.clone().unwrap_or(Scan {
        key: scan_key(&d.prefs.audio),
        list: Default::default(),
        stale: false,
    })
}

/// Every copy of AudiForm 2 a firewall rule should cover: this one, the
/// ones next to it (test builds side by side) and those covered before
/// that still exist.
fn firewall_programs(before: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut add = |p: String| {
        let p = p.replace('"', "");
        if !v.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
            v.push(p);
        }
    };
    // Where plug-ins really run: the fixed host copy (see af2-vst3's
    // `stable`), the same path for every build.
    if let Some(h) = af2_vst3::stable::stable_host_path() {
        add(h.display().to_string());
    }
    if let Ok(exe) = std::env::current_exe() {
        add(exe.display().to_string());
        if let Some(dir) = exe.parent() {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with("audiform2") && name.ends_with(".exe") {
                    add(e.path().display().to_string());
                }
            }
        }
    }
    for p in before {
        if std::path::Path::new(p).exists() {
            add(p.clone());
        }
    }
    v
}

/// Replaces the "AudiForm 2" firewall rules (in and out, every network
/// kind) with ones that allow or block every copy of the app. Windows
/// shows its own permission prompt (UAC) first, and no console window
/// shows. Returns the programs covered.
fn firewall_rule(allow: bool, before: &[String]) -> Vec<String> {
    let programs = firewall_programs(before);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let action = if allow { "allow" } else { "block" };
        let mut cmd = String::from("netsh advfirewall firewall delete rule name=\"AudiForm 2\"");
        for exe in &programs {
            for dir in ["in", "out"] {
                cmd.push_str(&format!(
                    " & netsh advfirewall firewall add rule name=\"AudiForm 2\" dir={dir} action={action} program=\"{exe}\" profile=any enable=yes"
                ));
            }
        }
        let ps = format!(
            "Start-Process cmd -Verb RunAs -WindowStyle Hidden -ArgumentList '/c {}'",
            cmd.replace('\'', "''")
        );
        let _ = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &ps,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    let _ = allow;
    programs
}

/// At start: a firewall choice made earlier is applied to this copy of the
/// app when its rule does not cover it yet (a new test build), so its
/// plug-ins do not bring the network question back.
/// Tells the engine whether clip effects ring past their clip.
pub fn apply_clip_tails(prefs: &Prefs) {
    af2_engine::mix::CLIP_TAILS.store(prefs.clip_tails, std::sync::atomic::Ordering::Relaxed);
}

pub fn firewall_follow(prefs: &mut Prefs) {
    let Some(allow) = prefs.firewall else { return };
    // Plug-ins run from the fixed host copy; once the rule covers it, a
    // new build needs no new rule (and no new permission prompt).
    let Some(exe) = af2_vst3::stable::stable_host_path().or_else(|| std::env::current_exe().ok())
    else {
        return;
    };
    let exe = exe.display().to_string();
    if prefs
        .firewall_paths
        .iter()
        .any(|p| p.eq_ignore_ascii_case(&exe))
    {
        return;
    }
    prefs.firewall_paths = firewall_rule(allow, &prefs.firewall_paths);
    prefs.save();
}

/// Settings > Audio Devices: the driver, what plays and records, the
/// sample rate and buffer, what is open now, and the audio log.
fn audio_devices(ui: &mut egui::Ui, d: &mut Draft, st: &mut State, th: &Theme) {
    use af2_engine::HostKind;
    let scan = ensure_scan(d, st, false);
    let list = &scan.list;
    let a = &mut d.prefs.audio;
    let row = |ui: &mut egui::Ui, label: &str| {
        let label = tr(label);
        ui.add_sized(
            vec2(crate::i18n::fit_width(ui, label, 118.0), 20.0),
            egui::Label::new(label),
        );
    };
    let pick = |ui: &mut egui::Ui,
                id: &str,
                label: &str,
                cur: &mut Option<String>,
                all: &[af2_engine::DeviceInfo],
                default: &Option<String>,
                dir: &str| {
        let dflt = format!(
            "System default ({})",
            default.clone().unwrap_or_else(|| "none".into())
        );
        let shown = match cur {
            None => dflt.clone(),
            Some(n) if all.iter().any(|x| &x.name == n) => n.clone(),
            Some(n) => format!("{n} (not connected)"),
        };
        ui.horizontal(|ui| {
            row(ui, label);
            egui::ComboBox::from_id_salt(id)
                .selected_text(shown)
                .width(380.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(cur, None, dflt);
                    for x in all {
                        let text = format!("{}  ({} {dir})", x.name, x.channels);
                        ui.selectable_value(cur, Some(x.name.clone()), text);
                    }
                });
        });
    };
    let mut refresh = false;
    group(ui, th, "Audio hardware", |ui| {
        let system = format!("System ({})", af2_engine::driver_name());
        ui.horizontal(|ui| {
            row(ui, "Driver");
            let shown = match a.host {
                HostKind::System => system.clone(),
                HostKind::Asio if af2_engine::ASIO_BUILT => "ASIO".to_string(),
                HostKind::Asio => "ASIO (not in this build)".to_string(),
            };
            egui::ComboBox::from_id_salt("settings-driver")
                .selected_text(shown)
                .width(380.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut a.host, HostKind::System, system.as_str());
                    if af2_engine::ASIO_BUILT {
                        ui.selectable_value(&mut a.host, HostKind::Asio, tr("ASIO"));
                    } else {
                        ui.add_enabled(
                            false,
                            egui::SelectableLabel::new(false, "ASIO (not in this build)"),
                        )
                        .on_disabled_hover_text(af2_engine::devices::NO_ASIO);
                    }
                });
        });
        if !af2_engine::ASIO_BUILT {
            let names = &list.asio_drivers;
            if !names.is_empty() {
                note(
                    ui,
                    th,
                    &format!(
                        "ASIO drivers on this computer: {}. This build of AudiForm 2 was made \
                         without ASIO, so it plays and records through {} instead.",
                        names.join(", "),
                        af2_engine::driver_name()
                    ),
                );
            }
        }
        if a.host == HostKind::Asio {
            ui.horizontal(|ui| {
                row(ui, "ASIO driver");
                let guess = af2_engine::devices::pick_driver(&list.asio_drivers, None);
                let auto = format!(
                    "Automatic ({})",
                    guess.unwrap_or_else(|| "none installed".into())
                );
                let shown = match &a.asio_driver {
                    None => auto.clone(),
                    Some(n) if list.asio_drivers.contains(n) => n.clone(),
                    Some(n) => format!("{n} (not installed)"),
                };
                egui::ComboBox::from_id_salt("settings-asio-driver")
                    .selected_text(shown)
                    .width(380.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut a.asio_driver, None, auto)
                            .on_hover_text(tr("The interface's own driver, passing over wrappers such as ASIO4ALL and virtual cables"));
                        for n in &list.asio_drivers {
                            ui.selectable_value(&mut a.asio_driver, Some(n.clone()), n);
                        }
                    });
            });
            match (list.outputs.first(), list.inputs.first()) {
                (None, None) => {}
                (o, i) => info(
                    ui,
                    th,
                    "Plays and records through",
                    &format!(
                        "{} ({} out, {} in)",
                        list.asio_driver.clone().unwrap_or_default(),
                        o.map_or(0, |x| x.channels),
                        i.map_or(0, |x| x.channels)
                    ),
                ),
            }
        } else {
            pick(
                ui,
                "settings-out",
                "Default output",
                &mut a.output,
                &list.outputs,
                &list.default_out,
                "out",
            );
            pick(
                ui,
                "settings-in",
                "Default input",
                &mut a.input,
                &list.inputs,
                &list.default_in,
                "in",
            );
        }
        ui.horizontal(|ui| {
            row(ui, "Record from");
            crate::record_input::settings_default_input(ui, &mut st.rec_inputs);
        });
        ui.horizontal(|ui| {
            row(ui, "Sample rate");
            let own = format!(
                "Device's own{}",
                list.rate.map_or(String::new(), |r| format!(" ({r} Hz)"))
            );
            let shown = match a.rate {
                None => own.clone(),
                Some(r) if list.rates.is_empty() || list.rates.contains(&r) => format!("{r} Hz"),
                Some(r) => format!("{r} Hz (not offered)"),
            };
            egui::ComboBox::from_id_salt("settings-rate")
                .selected_text(shown)
                .width(160.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut a.rate, None, own);
                    for &r in &list.rates {
                        ui.selectable_value(&mut a.rate, Some(r), format!("{r} Hz"));
                    }
                });
        });
        ui.horizontal(|ui| {
            row(ui, "Buffer size");
            let shown = match a.buffer {
                None => "Driver's own".to_string(),
                Some(n) => format!("{n} samples"),
            };
            egui::ComboBox::from_id_salt("settings-buffer")
                .selected_text(shown)
                .width(160.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut a.buffer, None, tr("Driver's own"));
                    for n in af2_engine::devices::buffer_choices(list.buffer_range) {
                        ui.selectable_value(&mut a.buffer, Some(n), format!("{n} samples"));
                    }
                });
            let rate = a.rate.or(st.engine.as_ref().map(|e| e.rate)).or(list.rate);
            if let (Some(n), Some(r)) = (a.buffer, rate) {
                ui.label(
                    RichText::new(format!("{:.1} ms", af2_engine::devices::latency_ms(n, r)))
                        .color(c(th.text_dim)),
                );
            }
        });
        if let Some((lo, hi)) = list.buffer_range {
            note(
                ui,
                th,
                &format!("The device takes buffers from {lo} to {hi} samples."),
            );
        }
        if let Some(e) = &list.error {
            ui.label(RichText::new(e).color(c(th.accent_alt)));
        }
        if scan.stale {
            note(ui, th, "The device list came back empty just now (a driver busy for a moment?), so the last list found is shown. Press Refresh Devices to look again.");
        }
        note(ui, th, match a.host {
            HostKind::System => "If a chosen device is unplugged, the system default plays instead, and the chosen one is used again once it is back and you press Apply. Which inputs new tracks record from (say input 1 alone, for one mic) is set once with the ⏷ beside the Record button, and kept; a track can still pick its own in its header.",
            HostKind::Asio => "Only the chosen ASIO driver is loaded. Most drivers serve one program at a time: if the driver is busy, AudiForm 2 plays through the system driver and says so. Which of the driver's inputs new tracks record from (say input 1 alone, for one mic) is set once with the ⏷ beside the Record button, and kept; a track can still pick its own in its header.",
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button(tr("Refresh Devices")).clicked() {
                refresh = true;
            }
            if ui.button(tr("Open System Sound Settings")).clicked() {
                let _ = std::process::Command::new("explorer")
                    .arg("ms-settings:sound")
                    .spawn();
            }
        });
    });
    if refresh {
        d.act = Some(PageAct::RefreshDevices);
    }
    group(ui, th, "Open now", |ui| {
        match (&st.engine, &st.engine_error) {
            (Some(e), _) => {
                info(ui, th, "Playing through", &e.device);
                info(ui, th, "Driver", &e.driver);
                info(
                    ui,
                    th,
                    "Format",
                    &format!("{} Hz, {} channels, {:?}", e.rate, e.channels, e.format),
                );
                let asked = e
                    .buffer
                    .map_or("driver's own".to_string(), |n| format!("{n} samples"));
                let real = e.real_buffer().map_or(String::new(), |n| {
                    format!(
                        "; the device asks for {n} ({:.1} ms)",
                        af2_engine::devices::latency_ms(n, e.rate)
                    )
                });
                info(ui, th, "Buffer", &format!("{asked}{real}"));
                let session = st.session.rate;
                if session > 0 && session != e.rate {
                    note(ui, th, &format!("This session is {session} Hz and the device runs at {} Hz: playback is converted as it plays, and recordings are converted to the session's rate. Pick {session} Hz above to play it unconverted, if the device offers it.", e.rate));
                }
                if let Some(n) = &e.note {
                    ui.label(RichText::new(n).color(c(th.accent_alt)));
                }
                let lost = e.unplayable();
                if !lost.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "This device has no output for: {}. See Channel Routing.",
                            lost.join(", ")
                        ))
                        .color(c(th.accent_alt)),
                    );
                }
            }
            (None, Some(err)) => {
                ui.label(RichText::new(err).color(c(th.accent_alt)));
            }
            _ => note(ui, th, "No audio output is open."),
        }
    });
    group(ui, th, "Audio log", |ui| {
        let p = af2_engine::health::log_path().unwrap_or_else(|| data_dir().join("audio.log"));
        ui.label(RichText::new(p.display().to_string()).monospace());
        note(ui, th, "Each stream opened (driver, device, rate, channels, buffer), device errors and restarts are written here. Attach it when reporting an audio problem.");
        if ui.button(tr("Copy Path")).clicked() {
            ui.ctx().copy_text(p.display().to_string());
        }
    });
}

/// Settings > Channel Routing: which device outputs the stereo mix plays
/// on, and where each speaker of a 3D Space session goes.
fn channel_routing(ui: &mut egui::Ui, d: &mut Draft, st: &State, th: &Theme) {
    use af2_core::space::SpaceLayout;
    let scan = ensure_scan(d, st, false);
    let a = &d.prefs.audio;
    // Outputs the device offers: the chosen output's widest config.
    let listed = match a.host {
        af2_engine::HostKind::Asio => scan.list.outputs.first(),
        af2_engine::HostKind::System => a
            .output
            .as_deref()
            .and_then(|n| scan.list.output(n))
            .or_else(|| {
                scan.list
                    .default_out
                    .as_deref()
                    .and_then(|n| scan.list.output(n))
            }),
    };
    let width = listed
        .map(|x| usize::from(x.channels))
        .or(st.engine.as_ref().map(|e| e.channels))
        .unwrap_or(2)
        .max(1);
    let layout = *d
        .routing_layout
        .get_or_insert(st.session.space.unwrap_or(SpaceLayout::Surround714));
    let m = &mut d.prefs.audio.map;
    let out_name = |o: usize| format!("Output {}", o + 1);
    let output_box = |ui: &mut egui::Ui, id: String, cur: &mut u16| {
        let shown = if usize::from(*cur) < width {
            out_name(usize::from(*cur))
        } else {
            format!("{} (not on this device)", out_name(usize::from(*cur)))
        };
        egui::ComboBox::from_id_salt(id)
            .selected_text(shown)
            .width(170.0)
            .show_ui(ui, |ui| {
                for o in 0..width.max(usize::from(*cur) + 1) {
                    ui.selectable_value(cur, o as u16, out_name(o));
                }
            });
    };
    group(ui, th, "Stereo output", |ui| {
        for (side, k) in [("Left", 0), ("Right", 1)] {
            ui.horizontal(|ui| {
                ui.add_sized(vec2(118.0, 20.0), egui::Label::new(side));
                output_box(ui, format!("route-stereo-{k}"), &mut m.stereo[k]);
            });
        }
        ui.horizontal(|ui| {
            ui.add_sized(vec2(118.0, 20.0), egui::Label::new(""));
            let mut p = 0;
            while p + 1 < width.min(16) {
                if ui
                    .small_button(format!("{}-{}", p + 1, p + 2))
                    .on_hover_text(tr("Both sides to this pair"))
                    .clicked()
                {
                    m.stereo = [p as u16, p as u16 + 1];
                }
                p += 2;
            }
        });
        note(ui, th, &format!(
            "Playback, hand-played notes and the metronome play on this pair. The device has {width} output{} as listed; outputs nothing is sent to stay silent. A mono device gets left and right summed.",
            if width == 1 { "" } else { "s" }
        ));
    });
    group(ui, th, "3D Space speakers", |ui| {
        ui.checkbox(
            &mut m.speakers_out,
            tr("Send each speaker of a 3D Space session to its own output (for a speaker rig)"),
        );
        note(ui, th, "Off: 3D sessions are heard on the stereo pair, binaurally or folded (as chosen in the 3D Space panel). On: the device opens with all its outputs; meters and the Phase Wheel still show left and right.");
        ui.add_enabled_ui(m.speakers_out, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized(vec2(118.0, 20.0), egui::Label::new(tr("Layout")));
                egui::ComboBox::from_id_salt("route-layout")
                    .selected_text(layout.label())
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for l in SpaceLayout::ALL {
                            ui.selectable_value(&mut d.routing_layout, Some(l), l.label());
                        }
                    });
                if st.session.space == Some(layout) {
                    ui.label(RichText::new(tr("(this session's)")).color(c(th.text_dim)));
                }
            });
            let names: Vec<&str> = af2_space::speakers(layout).iter().map(|s| s.name).collect();
            egui::Grid::new("route-speakers")
                .num_columns(2)
                .spacing(vec2(10.0, 4.0))
                .show(ui, |ui| {
                    for (k, name) in names.iter().enumerate() {
                        ui.label(*name);
                        let cur = m.speakers.get(*name).copied();
                        let by_place = format!("By place ({})", out_name(k));
                        let shown = match cur {
                            None => by_place.clone(),
                            Some(o) if usize::from(o) < width => out_name(usize::from(o)),
                            Some(o) => format!("{} (not on this device)", out_name(usize::from(o))),
                        };
                        let mut pick = cur;
                        egui::ComboBox::from_id_salt(format!("route-spk-{name}"))
                            .selected_text(shown)
                            .width(170.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut pick, None, by_place);
                                for o in 0..width {
                                    ui.selectable_value(&mut pick, Some(o as u16), out_name(o));
                                }
                            });
                        if pick != cur {
                            match pick {
                                Some(o) => m.speakers.insert(name.to_string(), o),
                                None => m.speakers.remove(*name),
                            };
                        }
                        ui.end_row();
                    }
                });
            let lost = m.unplayable(Some(&names), width);
            if !lost.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Not heard on this device ({width} outputs): {}.",
                        lost.join(", ")
                    ))
                    .color(c(th.accent_alt)),
                );
            }
            if ui.button(tr("Every speaker by place")).clicked() {
                m.speakers.clear();
            }
        });
    });
}

fn appearance(ui: &mut egui::Ui, d: &mut Draft, st: &State, th: &Theme) {
    language_group(ui, d, th);
    group(ui, th, "Interface Size", |ui| {
        let pct = |z: f32| format!("{:.0}%", z * 100.0);
        egui::ComboBox::from_id_salt("settings-ui-scale")
            .selected_text(pct(d.prefs.ui_scale))
            .width(90.0)
            .show_ui(ui, |ui| {
                for z in UI_SCALES {
                    ui.selectable_value(&mut d.prefs.ui_scale, z, pct(z));
                }
            });
        note(ui, th, "Makes everything in the window bigger or smaller. Ctrl+Plus, Ctrl+Minus and Ctrl+0 change it too.");
    });
    group(ui, th, "Theme", |ui| {
        let shown = st
            .themes
            .iter()
            .find(|t| t.name == d.theme)
            .map_or(d.theme.clone(), |t| {
                if t.hidden {
                    "Secret Theme".into()
                } else {
                    t.name.clone()
                }
            });
        let before = d.theme.clone();
        egui::ComboBox::from_id_salt("settings-theme")
            .selected_text(shown)
            .width(240.0)
            .show_ui(ui, |ui| {
                for (head, idx) in crate::theme::grouped(&st.themes) {
                    let shown: Vec<&crate::theme::Theme> = idx
                        .into_iter()
                        .map(|i| &st.themes[i])
                        .filter(|t| !t.hidden || t.name == d.theme)
                        .collect();
                    if shown.is_empty() {
                        continue;
                    }
                    if let Some(h) = head {
                        ui.separator();
                        ui.label(RichText::new(h).small().color(c(th.text_dim)));
                    }
                    for t in shown {
                        let label = if t.hidden { "Secret Theme" } else { &t.name };
                        ui.selectable_value(&mut d.theme, t.name.clone(), label);
                    }
                }
            });
        ui.horizontal(|ui| {
            if ui
                .button(tr("Open Themes Folder"))
                .on_hover_text(tr("Put .af2theme files here to add them to the list"))
                .clicked()
            {
                let dir = crate::theme::user_dir();
                let _ = std::fs::create_dir_all(&dir);
                crate::sessions::reveal_dir(&dir);
            }
            if ui.button(tr("Reload Themes")).clicked() {
                d.act = Some(PageAct::ReloadThemes);
            }
        });
        if crate::mall_life::takes_phase(&d.theme) {
            ui.horizontal(|ui| {
                ui.label(tr("Phase"));
                egui::ComboBox::from_id_salt("settings-mall-phase")
                    .selected_text(crate::mall_life::phase_name(&d.prefs.mall_phase))
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        for (key, name, _) in crate::mall_life::PHASES {
                            ui.selectable_value(&mut d.prefs.mall_phase, key.to_string(), name);
                        }
                    })
                    .response
                    .on_hover_text(tr("The plaza at one time of day, held there. Mall Pastel '95 Live moves through them with the real sun."));
            });
        }
        note(ui, th, "Your own themes: .af2theme files in the themes folder join this list. A file with the same name as a built-in theme replaces it.");
        if d.theme != before {
            // A new theme brings its own saved hues and looks.
            d.hues = crate::state::load_hues(&d.theme);
            if let Some(t) = st.themes.iter().find(|t| t.name == d.theme) {
                d.intro = t.intro;
                d.realistic = t.realistic;
            }
        }
    });
    let base = st
        .themes
        .iter()
        .find(|t| t.name == d.theme)
        .cloned()
        .unwrap_or_else(|| st.theme_base.clone());
    group(ui, th, "Theme performance", |ui| {
        note(
            ui,
            th,
            "How much the theme draws, and how the window is drawn.",
        );
        ui.label(RichText::new(tr("Visual effects")).strong());
        for (m, label) in [
            (0u8, mark("Auto: every effect, cut back on its own if this device draws slowly")),
            (1, mark("Full: every effect, always")),
            (2, mark("Lite: no moving backdrop, glow or scan lines (lightest on slow or battery-powered devices)")),
        ] {
            ui.radio_value(&mut d.visuals, m, tr(label));
        }
        if d.visuals == 0 && st.visuals_lite {
            note(ui, th, "Auto chose Lite for this device.");
        }
        ui.add_space(4.0);
        ui.checkbox(
            &mut d.prefs.theme_motion,
            tr("Animate theme backgrounds (wind in the trees, moving water and light)"),
        );
        ui.add_enabled_ui(d.prefs.theme_motion, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Theme animation frame rate"));
                let label = |f: u16| {
                    if f == 0 {
                        "Match the screen".to_string()
                    } else {
                        format!("{f} fps")
                    }
                };
                egui::ComboBox::from_id_salt("anim-fps")
                    .selected_text(label(d.prefs.anim_fps))
                    .show_ui(ui, |ui| {
                        for f in [15u16, 24, 30, 60, 0] {
                            ui.selectable_value(&mut d.prefs.anim_fps, f, label(f));
                        }
                    });
            });
        });
        note(
            ui,
            th,
            "While nothing else is moving. Lower rates save power; playing, recording and using the app run at full speed.",
        );
        if !base.columns.is_empty() {
            ui.checkbox(
                &mut d.realistic,
                tr("Draw the columns and tiles as real marble and glazed ceramic (heavier)"),
            );
        }
        ui.add_space(4.0);
        ui.checkbox(
            &mut d.prefs.low_latency,
            tr("Low-latency drawing: the playhead, rulers and drags follow the pointer with less lag"),
        );
        note(ui, th, "Draws without waiting for the screen's refresh, at most 240 frames a second. Turn it off if you see tearing. Takes effect the next time AudiForm 2 starts.");
        ui.add_space(4.0);
        ui.label(RichText::new(tr("Draw the window with")).strong());
        ui.radio_value(
            &mut d.prefs.renderer,
            Renderer::Wgpu,
            tr("The graphics card, modern way (DirectX 12, Vulkan or Metal)"),
        );
        ui.radio_value(
            &mut d.prefs.renderer,
            Renderer::Glow,
            tr("OpenGL (for older or virtual graphics drivers)"),
        );
        note(ui, th, "Takes effect the next time AudiForm 2 starts. If the modern way cannot start, OpenGL is used on its own.");
    });
    group(ui, th, "Theme colours", |ui| {
        note(
            ui,
            th,
            &format!("Turn the colours of {} to your own hues.", base.name),
        );
        let mut own = d.hues.is_some();
        if ui.checkbox(&mut own, tr("Use my own hues")).changed() {
            d.hues = own.then(|| base.hues());
        }
        if let Some(h) = &mut d.hues {
            for (label, value, sat, val) in [
                ("Main light", &mut h.primary, 1.0, 1.0),
                ("Second light", &mut h.secondary, 0.82, 1.0),
                ("Base tint", &mut h.surface, 0.6, 0.35),
            ] {
                ui.horizontal(|ui| {
                    let sw = crate::theme::from_hsv(*value, sat, val);
                    let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                    ui.painter().rect_filled(r, 2.0, c(sw));
                    ui.add(
                        crate::widgets::Slider::new(value, 0.0..=359.0)
                            .suffix("°")
                            .text(label),
                    );
                });
            }
            ui.horizontal(|ui| {
                for (name, p, s, u) in [
                    ("Ice", 187.0, 325.0, 228.0),
                    ("Toxic", 105.0, 285.0, 150.0),
                    ("Ember", 22.0, 350.0, 15.0),
                    ("Ultraviolet", 275.0, 190.0, 260.0),
                    ("Gold", 45.0, 200.0, 220.0),
                ] {
                    if ui.small_button(name).clicked() {
                        *h = Hues {
                            primary: p,
                            secondary: s,
                            surface: u,
                        };
                    }
                }
            });
        }
    });
    group(ui, th, "Colour overrides", |ui| {
        note(
            ui,
            th,
            "Single colours of your own, laid over whichever theme is on.",
        );
        let fresh = match &d.hues {
            Some(h) => base.with_hues(h),
            None => base.clone(),
        };
        let o = &mut d.prefs.colors;
        for (label, slot, theirs) in [
            (mark("Waveform"), &mut o.waveform, fresh.wave_peak),
            (mark("Playhead"), &mut o.playhead, fresh.playhead),
            (mark("Accent"), &mut o.accent, fresh.accent),
            (mark("Selection"), &mut o.selection, fresh.selection),
        ] {
            ui.horizontal(|ui| {
                let mut on = slot.is_some();
                if ui.checkbox(&mut on, tr(label)).changed() {
                    *slot = on.then_some(theirs);
                }
                if let Some(col) = slot {
                    ui.color_edit_button_srgb(col);
                } else {
                    let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                    ui.painter().rect_filled(r, 2.0, c(theirs));
                    ui.label(
                        RichText::new(tr("the theme's"))
                            .small()
                            .color(c(th.text_dim)),
                    );
                }
            });
        }
    });
    group(ui, th, "Live themes", |ui| {
        let mut custom = d.prefs.live_place.is_some();
        let local = f64::from(crate::mall_life::local_minutes());
        let now = crate::sun::now_unix();
        let offset = crate::sun::utc_offset_minutes(local, now);
        let zone = crate::sun::place(None, offset);
        ui.radio_value(
            &mut custom,
            false,
            format!("Follow the sun where {}", zone.2.replace("your ", "my ")),
        );
        ui.radio_value(&mut custom, true, tr("Follow the sun at these coordinates"));
        if custom && d.prefs.live_place.is_none() {
            d.prefs.live_place = Some([zone.0, zone.1]);
        }
        if !custom {
            d.prefs.live_place = None;
        }
        if let Some(p) = d.prefs.live_place.as_mut() {
            ui.horizontal(|ui| {
                ui.label(tr("Latitude"));
                ui.add(
                    egui::DragValue::new(&mut p[0])
                        .range(-90.0..=90.0)
                        .speed(0.05)
                        .fixed_decimals(2)
                        .suffix("°"),
                );
                ui.label(tr("Longitude"));
                ui.add(
                    egui::DragValue::new(&mut p[1])
                        .range(-180.0..=180.0)
                        .speed(0.05)
                        .fixed_decimals(2)
                        .suffix("°"),
                );
            });
            note(
                ui,
                th,
                "North and east are positive: Denver is 39.74, -104.99.",
            );
        }
        let (lat, lon, _) = crate::sun::place(d.prefs.live_place, offset);
        let text = match crate::sun::rise_and_set(lat, lon, now, offset) {
            (Some(r), Some(s)) => format!(
                "Today there: sunrise {}, sunset {}.",
                crate::sun::clock_text(r),
                crate::sun::clock_text(s)
            ),
            (None, None) if crate::sun::elevation(lat, lon, now) > 0.0 => {
                "Today there: the sun doesn't set.".into()
            }
            (None, None) => "Today there: the sun doesn't rise.".into(),
            (Some(r), None) => format!(
                "Today there: sunrise {}, no sunset.",
                crate::sun::clock_text(r)
            ),
            (None, Some(s)) => format!(
                "Today there: no sunrise, sunset {}.",
                crate::sun::clock_text(s)
            ),
        };
        note(
            ui,
            th,
            &format!("{text} Mall Pastel '95 Live turns from day to night as the sun goes from 4° up to 9° below the horizon, so dusk and dawn last as long as they do there, on this date. This stays on your computer."),
        );
    });
    group(ui, th, "Font", |ui| {
        ui.checkbox(&mut d.prefs.system_font, tr("Use my desktop's font"));
        let name = crate::skin::system_font_name();
        note(
            ui,
            th,
            &match name {
                Some(n) => format!("Your desktop's font is {n}. Off: each theme's own font."),
                None => "Your desktop's font could not be found, so the theme's own is used."
                    .to_string(),
            },
        );
    });
    group(ui, th, "Start-up", |ui| {
        ui.checkbox(
            &mut d.intro,
            tr("Play the boot sequence when AudiForm 2 starts"),
        );
        ui.checkbox(&mut d.prefs.splashes, tr("Play splash screens at start-up"));
        note(
            ui,
            th,
            "Off: AudiForm 2 opens straight away, whatever the theme.",
        );
        ui.add_space(2.0);
        ui.checkbox(&mut d.prefs.jingle, tr("Play a jingle with the splash"));
        ui.add_enabled_ui(d.prefs.jingle, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Jingle volume"));
                ui.add(
                    egui::Slider::new(&mut d.prefs.jingle_db, -40.0..=0.0)
                        .step_by(0.5)
                        .suffix(" dB"),
                );
                if ui
                    .button(tr("Play"))
                    .on_hover_text(tr("Hear the chosen theme's jingle at this volume"))
                    .clicked()
                {
                    d.act = Some(PageAct::TryJingle);
                }
            });
        });
        note(
            ui,
            th,
            "Each theme's own short tune, on the output device, as its splash starts. Off: no jingle, ever. Skipping the splash fades it out.",
        );
    });
}

// ------------------------------------------------------- shared drawing

/// A page-list entry: a thin accent bar and brighter text when chosen.
fn nav_item(ui: &mut egui::Ui, label: &str, on: bool, th: &Theme) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::click());
    let p = ui.painter();
    if on {
        p.rect_filled(r, 0.0, ca(th.accent, 16));
        p.rect_filled(
            Rect::from_min_size(r.min, vec2(2.5, r.height())),
            0.0,
            c(th.accent),
        );
    } else if resp.hovered() {
        p.rect_filled(r, 0.0, ca(th.accent, 8));
    }
    let col = if on || resp.hovered() {
        c(th.text)
    } else {
        c(th.text_dim)
    };
    // A long translation is set smaller to fit the list's width.
    let label = tr(label);
    let mut size = 13.0;
    if !crate::i18n::is_english() {
        let room = r.width() - 18.0;
        let w = ui.fonts(|f| {
            f.layout_no_wrap(label.to_string(), FontId::proportional(size), col)
                .size()
                .x
        });
        if w > room {
            size = (size * room / w).max(9.0);
        }
    }
    p.text(
        pos2(r.left() + 14.0, r.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(size),
        col,
    );
    resp.clicked()
}

fn hairline(ui: &mut egui::Ui, th: &Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, ca(th.border, 170));
}

/// Settings > Session Media: one group, "Saving sessions". The format new
/// sessions save as (Save As starts there), then, only for the folder
/// format, what happens to audio brought in from elsewhere.
fn session_media(ui: &mut egui::Ui, d: &mut Draft, th: &Theme) {
    use crate::sessions::{MediaPolicy, StoragePref};
    group(ui, th, "Saving sessions", |ui| {
        ui.label(tr("New sessions save as:"));
        ui.radio_value(
            &mut d.prefs.session_storage,
            StoragePref::Folder,
            tr("Audio in the session's folder (.audfrm)"),
        );
        ui.radio_value(
            &mut d.prefs.session_storage,
            StoragePref::OneFile,
            tr("Everything in one file (.audpack)"),
        );
        if d.prefs.session_storage == StoragePref::Folder {
            let name = match d.prefs.media_folder.trim() {
                "" => tr("Audio").to_string(),
                f => f.to_string(),
            };
            ui.add_space(6.0);
            ui.indent("af2-audio-from-elsewhere", |ui| {
                ui.label(RichText::new(tr("Audio from elsewhere")).strong());
                note(
                    ui,
                    th,
                    "For folder sessions. One-file sessions always keep their audio inside.",
                );
                ui.radio_value(
                    &mut d.prefs.media_policy,
                    MediaPolicy::Copy,
                    format!("Copy it into the session's {name} folder"),
                );
                ui.radio_value(&mut d.prefs.media_policy, MediaPolicy::Ask, tr("Ask each time"));
                ui.radio_value(
                    &mut d.prefs.media_policy,
                    MediaPolicy::Leave,
                    tr("Use it where it is (the session points to it)"),
                );
                ui.horizontal(|ui| {
                    ui.label(tr("Audio folder name"));
                    ui.add(
                        egui::TextEdit::singleline(&mut d.prefs.media_folder).desired_width(140.0),
                    );
                });
                ui.checkbox(
                    &mut d.prefs.copy_on_save,
                    tr("When saving, also copy in new audio that is still outside the session's folder"),
                );
            });
        }
        ui.add_space(4.0);
        note(ui, th, "Save As starts with this format and can pick the other. Each session keeps the way it was saved; File > Session Properties can switch it. Your original files are never moved or changed.");
    });
}

/// Settings > Appearance > Language. The list is read once (a language
/// file added to the data folder's `lang` folder shows after a restart).
fn language_group(ui: &mut egui::Ui, d: &mut Draft, th: &Theme) {
    static LANGS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    let langs = LANGS.get_or_init(crate::i18n::languages);
    // The names are in their own scripts: Korean and Chinese need their
    // system fonts here even in an English interface.
    crate::skin::show_every_script(ui.ctx(), &th.font);
    group(ui, th, "Language", |ui| {
        let name_of = |code: &str| {
            langs
                .iter()
                .find(|(c, _)| c == code)
                .map_or(code.to_string(), |(_, n)| n.clone())
        };
        let system = tr!(
            "System default ({0})",
            name_of(&crate::i18n::system_language())
        );
        let shown = match &d.prefs.language {
            Some(code) => name_of(code),
            None => system.clone(),
        };
        egui::ComboBox::from_id_salt("settings-language")
            .selected_text(shown)
            .width(240.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut d.prefs.language, None, system);
                for (code, name) in langs {
                    ui.selectable_value(&mut d.prefs.language, Some(code.clone()), name);
                }
            });
        note(
            ui,
            th,
            "The language of menus, panels and messages. Shortcut keys stay the same.",
        );
    });
}

/// A titled group of settings. The title is translated here (and kept
/// in English as the indent's id).
fn group(ui: &mut egui::Ui, th: &Theme, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(4.0);
    ui.label(
        RichText::new(tr(title).to_uppercase())
            .size(10.5)
            .extra_letter_spacing(1.2)
            .color(c(th.text_dim)),
    );
    ui.add_space(2.0);
    ui.indent(title, add);
    ui.add_space(8.0);
}

/// A dim note under a setting, translated here.
fn note(ui: &mut egui::Ui, th: &Theme, text: &str) {
    ui.add(egui::Label::new(RichText::new(tr(text)).size(11.0).color(c(th.text_dim))).wrap());
}

fn info(ui: &mut egui::Ui, th: &Theme, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{}:", tr(label))).color(c(th.text_dim)));
        ui.label(value);
    });
}

// ------------------------------------------------------ keyboard shortcuts

pub use crate::shortcuts_ui::ShortcutsUi;

#[cfg(test)]
mod tests {
    use super::*;
    use af2_engine::{DeviceInfo, DeviceList, HostKind};

    fn listing(outs: &[&str]) -> DeviceList {
        DeviceList {
            outputs: outs
                .iter()
                .map(|n| DeviceInfo {
                    name: n.to_string(),
                    channels: 2,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_list_that_has_items_is_kept_when_the_driver_comes_back_empty() {
        let key: ScanKey = (HostKind::Asio, Some("SSL ASIO Driver".into()), None);
        let first = merge_scan(None, key.clone(), listing(&["SSL ASIO Driver"]));
        assert!(!first.stale);
        let mut empty = listing(&[]);
        empty.error = Some("busy".into());
        let again = merge_scan(Some(&first), key.clone(), empty.clone());
        assert!(again.stale);
        assert_eq!(again.list.outputs.len(), 1);
        assert_eq!(again.list.error.as_deref(), Some("busy"));
        // Another driver: its own (empty) list, not the old one.
        let other: ScanKey = (HostKind::Asio, Some("Focusrite USB ASIO".into()), None);
        let switched = merge_scan(Some(&first), other, empty);
        assert!(!switched.stale);
        assert!(switched.list.outputs.is_empty());
        // A fresh list with devices replaces the old one.
        let fresh = merge_scan(Some(&again), key, listing(&["A", "B"]));
        assert!(!fresh.stale);
        assert_eq!(fresh.list.outputs.len(), 2);
    }

    #[test]
    fn device_lists_follow_the_driver() {
        let mut a = AudioPrefs {
            output: Some("Speakers".into()),
            asio_driver: Some("SSL ASIO Driver".into()),
            ..Default::default()
        };
        // The system driver lists by output; the ASIO driver name is moot.
        assert_eq!(
            scan_key(&a),
            (HostKind::System, None, Some("Speakers".into()))
        );
        a.host = HostKind::Asio;
        assert_eq!(
            scan_key(&a),
            (HostKind::Asio, Some("SSL ASIO Driver".into()), None)
        );
    }

    #[test]
    fn reset_this_page_covers_every_setting_on_the_page() {
        let st = State::new();
        let mut d = Draft::from(&st, st.zoom);
        let def = Prefs::default();
        let p = &mut d.prefs;
        p.check_updates = !def.check_updates;
        p.mall_phase = "night".into();
        p.solo_exclusive = !def.solo_exclusive;
        p.clip_tails = !def.clip_tails;
        p.midi_monitor = !def.midi_monitor;
        p.midi_velocity_map = af2_core::midi_live::VelocityMap::from_curve(0.5);
        p.auto_crossfade = !def.auto_crossfade;
        p.link_crossfades = !def.link_crossfades;
        p.hover_time = !def.hover_time;
        p.hover_freq = !def.hover_freq;
        p.surround_play = if def.surround_play == SurroundMode::Fold {
            SurroundMode::Headphones
        } else {
            SurroundMode::Fold
        };
        assert_ne!(d.prefs.midi_velocity_map, def.midi_velocity_map);
        for page in [
            "General",
            "Appearance",
            "Multitrack",
            "Clips",
            "Playback and Recording",
        ] {
            d.reset_page(page, &st);
        }
        let p = &d.prefs;
        assert_eq!(p.check_updates, def.check_updates);
        assert_eq!(p.mall_phase, def.mall_phase);
        assert_eq!(p.solo_exclusive, def.solo_exclusive);
        assert_eq!(p.clip_tails, def.clip_tails);
        assert_eq!(p.midi_monitor, def.midi_monitor);
        assert_eq!(p.midi_velocity_map, def.midi_velocity_map);
        assert_eq!(p.auto_crossfade, def.auto_crossfade);
        assert_eq!(p.link_crossfades, def.link_crossfades);
        assert_eq!(p.hover_time, def.hover_time);
        assert_eq!(p.hover_freq, def.hover_freq);
        assert_eq!(p.surround_play, def.surround_play);
    }

    #[test]
    fn apply_keeps_what_changed_outside_the_window_while_it_was_open() {
        crate::feature_tests::with_data_files(&["prefs.json", "zoom.json"], || {
            let mut st = State::new();
            let mut d = Draft::from(&st, st.zoom);
            // Meanwhile, elsewhere: the meters' menu, the Piano Roll's lane
            // bar, the update window, the transport and the track headers.
            st.prefs.meters.clip = !st.prefs.meters.clip;
            st.prefs.piano_lane_h += 33.0;
            st.prefs.skip_update_version = "9.9.9".into();
            st.prefs.time_format = st.prefs.time_format.next();
            st.prefs.header_w += 20.0;
            let outside = st.prefs.clone();
            // A change on a page, then Apply.
            d.prefs.autosave_minutes = outside.autosave_minutes + 3;
            d.apply(&mut st);
            assert_eq!(
                st.prefs.autosave_minutes,
                outside.autosave_minutes + 3,
                "the page's change"
            );
            assert_eq!(st.prefs.meters, outside.meters);
            assert_eq!(st.prefs.piano_lane_h, outside.piano_lane_h);
            assert_eq!(st.prefs.skip_update_version, "9.9.9");
            assert_eq!(st.prefs.time_format, outside.time_format);
            assert_eq!(st.prefs.header_w, outside.header_w);
            // And it went to prefs.json.
            assert_eq!(Prefs::load().autosave_minutes, outside.autosave_minutes + 3);
        });
    }

    #[test]
    fn jingle_prefs_round_trip_and_older_prefs_still_load() {
        let d = Prefs::default();
        assert!(d.jingle, "on by default");
        assert_eq!(d.jingle_db, JINGLE_DB);
        let mut p = Prefs::default();
        p.jingle = false;
        p.jingle_db = -20.5;
        let back: Prefs = serde_json::from_str(&serde_json::to_string_pretty(&p).unwrap()).unwrap();
        assert!(!back.jingle);
        assert_eq!(back.jingle_db, -20.5);
        assert_eq!(back, p);
        // A prefs.json from before jingles: they come on, at the default.
        let mut old = serde_json::to_value(Prefs::default()).unwrap();
        let o = old.as_object_mut().unwrap();
        o.remove("jingle");
        o.remove("jingle_db");
        o.insert("splashes".into(), serde_json::Value::Bool(false));
        let loaded: Prefs = serde_json::from_value(old).unwrap();
        assert!(loaded.jingle && loaded.jingle_db == JINGLE_DB && !loaded.splashes);
        // Saved at the first default (-12 dB) before it was lowered: the
        // loader moves it to the quieter one, once.
        let mut first = serde_json::to_value(Prefs::default()).unwrap();
        let f = first.as_object_mut().unwrap();
        f.insert("jingle_db".into(), serde_json::json!(-12.0));
        f.remove("jingle_quieter");
        let mut was: Prefs = serde_json::from_value(first).unwrap();
        assert!(!was.jingle_quieter);
        if !was.jingle_quieter {
            if (was.jingle_db + 12.0).abs() < 1e-3 {
                was.jingle_db = JINGLE_DB;
            }
            was.jingle_quieter = true;
        }
        assert_eq!(was.jingle_db, JINGLE_DB);
    }

    #[test]
    fn audio_from_elsewhere_shows_only_when_new_sessions_save_in_a_folder() {
        crate::feature_tests::with_data_files(&["prefs.json", "zoom.json"], || {
            let mut st = State::new();
            let th = st.theme.clone();
            let mut d = Draft::from(&st, st.zoom);
            let draw = |d: &mut Draft, st: &mut State| {
                let mut ui = crate::feature_tests::Ui::new(900.0, 900.0);
                for _ in 0..2 {
                    ui.frame(vec![], |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            page(ui, "Session Media", d, st, &th);
                        });
                    });
                }
                ui.texts()
            };
            d.prefs.session_storage = crate::sessions::StoragePref::Folder;
            d.prefs.media_folder = "Audio".into();
            let t = draw(&mut d, &mut st);
            assert!(t.iter().any(|x| x == "SAVING SESSIONS"), "{t:?}");
            assert!(t.iter().any(|x| x == "New sessions save as:"));
            assert!(t
                .iter()
                .any(|x| x == "Audio in the session's folder (.audfrm)"));
            assert!(t.iter().any(|x| x == "Everything in one file (.audpack)"));
            assert!(t.iter().any(|x| x == "Audio from elsewhere"), "{t:?}");
            assert!(t
                .iter()
                .any(|x| x == "Copy it into the session's Audio folder"));
            assert!(t
                .iter()
                .any(|x| x == "Use it where it is (the session points to it)"));
            assert!(t.iter().any(|x| x == "Audio folder name"));
            // The two old groups are gone.
            assert!(!t.iter().any(|x| x.contains("SESSION AUDIO")
                || x.contains("IMPORTED INTO A SAVED SESSION")
                || x.contains("Ask every time")));
            // One file by default: the imported-audio options go away.
            d.prefs.session_storage = crate::sessions::StoragePref::OneFile;
            let t = draw(&mut d, &mut st);
            assert!(t.iter().any(|x| x == "Everything in one file (.audpack)"));
            assert!(!t.iter().any(|x| x == "Audio from elsewhere"), "{t:?}");
            assert!(!t
                .iter()
                .any(|x| x == "Ask each time" || x == "Audio folder name"));
        });
    }

    #[test]
    fn old_audio_prefs_still_load() {
        let old = r#"{"output":"Speakers","input":null,"buffer":256}"#;
        let a: AudioPrefs = serde_json::from_str(old).unwrap();
        assert_eq!(a.host, HostKind::System);
        assert_eq!(a.buffer, Some(256));
        assert_eq!(a.map, af2_engine::OutputMap::default());
        let back: AudioPrefs = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
        let c = a.choice();
        assert_eq!(c.output.as_deref(), Some("Speakers"));
        assert_eq!(c.rate, None);
    }
}

/// What a drag on the velocity map editor holds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum VelGrab {
    Point(usize),
    /// The tension handle of the stretch from this point to the next.
    Tension(usize),
}

/// Preferences > Multitrack > MIDI's note on velocity mapping: presets,
/// and the map drawn as touch (left to right) against the velocity played
/// (up). Drag a point to move it (the end points only up and down); drag
/// the hollow handle in a stretch up or down to bend it (double-click it:
/// straight again); double-click empty space for a new point; right-click
/// a point to remove it.
fn velocity_map_ui(
    ui: &mut egui::Ui,
    th: &crate::theme::Theme,
    map: &mut af2_core::midi_live::VelocityMap,
) {
    use crate::theme::c;
    use af2_core::midi_live::{VelPoint, VelocityMap, VELOCITY_PRESETS};
    use egui::{pos2, vec2, Align2, FontId, Rounding, Sense, Stroke};
    map.tidy();
    ui.label(tr(
        "Note on velocity mapping (what your keyboard's touch plays)",
    ));
    note(
        ui,
        th,
        "For keyboards with odd velocities. Applies to what you hear and what is recorded.",
    );
    ui.horizontal_wrapped(|ui| {
        let now = map.preset_name();
        for name in VELOCITY_PRESETS {
            let tip = match name {
                "Linear" => "As played",
                "Soft" => "Light touches already play loud",
                "Hard" => "A firm touch for loud notes",
                "S-curve" => "Quiet and loud harder to reach, the middle spread out",
                "Narrow" => {
                    "For keyboards that only send about 25 to 100: that span plays the whole range"
                }
                _ => "Every key plays at one velocity, however hard you play",
            };
            if ui
                .selectable_label(now == Some(name), name)
                .on_hover_text(tip)
                .clicked()
            {
                if let Some(m) = VelocityMap::preset(name) {
                    *map = m;
                }
            }
        }
        if ui
            .button(tr("Reset"))
            .on_hover_text(tr("Back to linear"))
            .clicked()
        {
            *map = VelocityMap::linear();
        }
    });
    if let Some(mut v) = map.fixed_velocity() {
        ui.horizontal(|ui| {
            ui.label(tr("Fixed velocity"));
            if ui.add(egui::Slider::new(&mut v, 1..=127)).changed() {
                *map = VelocityMap::fixed(v);
            }
        });
    }

    let (r, resp) = ui.allocate_exact_size(vec2(280.0, 190.0), Sense::click_and_drag());
    let inner = r.shrink(10.0);
    let to_px = |x: f32, y: f32| {
        pos2(
            inner.left() + x * inner.width(),
            inner.bottom() - y * inner.height(),
        )
    };
    let from_px = |q: egui::Pos2| {
        (
            ((q.x - inner.left()) / inner.width()).clamp(0.0, 1.0),
            ((inner.bottom() - q.y) / inner.height()).clamp(0.0, 1.0),
        )
    };
    // Where each stretch's tension handle sits: half way across, on the curve.
    let handle = |map: &VelocityMap, k: usize| {
        let (a, b) = (map.points[k], map.points[k + 1]);
        let x = (a.x + b.x) * 0.5;
        to_px(x, map.apply(x))
    };
    let near = |map: &VelocityMap, q: egui::Pos2| -> Option<VelGrab> {
        let reach = 9.0;
        let pt = map
            .points
            .iter()
            .enumerate()
            .map(|(k, p)| (k, to_px(p.x, p.y).distance(q)))
            .filter(|(_, d)| *d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((k, _)) = pt {
            return Some(VelGrab::Point(k));
        }
        (0..map.points.len() - 1)
            .map(|k| (k, handle(map, k).distance(q)))
            .filter(|(_, d)| *d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| VelGrab::Tension(k))
    };

    let grab_id = resp.id.with("vel-grab");
    if resp.drag_started() {
        let at = ui.input(|i| i.pointer.press_origin());
        let g = at.and_then(|q| near(map, q));
        ui.data_mut(|d| d.insert_temp(grab_id, g));
    }
    let grab: Option<VelGrab> = ui.data(|d| d.get_temp(grab_id)).flatten();
    if resp.dragged() {
        if let (Some(g), Some(q)) = (grab, resp.interact_pointer_pos()) {
            let (x, y) = from_px(q);
            let n = map.points.len();
            match g {
                VelGrab::Point(k) if k < n => {
                    map.points[k].y = y;
                    if k > 0 && k + 1 < n {
                        let lo = map.points[k - 1].x + 0.01;
                        let hi = map.points[k + 1].x - 0.01;
                        map.points[k].x = x.clamp(lo, hi.max(lo));
                    }
                }
                VelGrab::Tension(k) if k + 1 < n => {
                    // Up bends the stretch up, whichever way it runs.
                    let dir = if map.points[k + 1].y >= map.points[k].y {
                        1.0
                    } else {
                        -1.0
                    };
                    let t = &mut map.points[k].tension;
                    *t = (*t - dir * resp.drag_delta().y / 50.0).clamp(-1.0, 1.0);
                }
                _ => {}
            }
        }
    }
    if resp.drag_stopped() {
        ui.data_mut(|d| d.remove::<Option<VelGrab>>(grab_id));
    }
    if let Some(q) = resp.interact_pointer_pos().or(resp.hover_pos()) {
        if resp.double_clicked() {
            match near(map, q) {
                Some(VelGrab::Tension(k)) => map.points[k].tension = 0.0,
                Some(VelGrab::Point(_)) => {}
                None => {
                    let (x, y) = from_px(q);
                    if x > 0.005 && x < 0.995 && map.points.iter().all(|p| (p.x - x).abs() > 0.01) {
                        map.points.push(VelPoint { x, y, tension: 0.0 });
                        map.tidy();
                    }
                }
            }
        }
        if resp.secondary_clicked() {
            if let Some(VelGrab::Point(k)) = near(map, q) {
                if k > 0 && k + 1 < map.points.len() {
                    map.points.remove(k);
                }
            }
        }
    }

    // Drawing.
    let p = ui.painter_at(r);
    p.rect_filled(r, Rounding::same(3.0), c(th.panel));
    p.rect_stroke(r, Rounding::same(3.0), Stroke::new(1.0_f32, c(th.border)));
    for k in 0..=4 {
        let f = k as f32 / 4.0;
        let faint = Stroke::new(1.0_f32, c(th.border).gamma_multiply(0.5));
        p.line_segment([to_px(f, 0.0), to_px(f, 1.0)], faint);
        p.line_segment([to_px(0.0, f), to_px(1.0, f)], faint);
    }
    p.line_segment(
        [to_px(0.0, 0.0), to_px(1.0, 1.0)],
        Stroke::new(1.0_f32, c(th.border)),
    );
    let pts: Vec<egui::Pos2> = (0..=120)
        .map(|k| {
            let x = k as f32 / 120.0;
            to_px(x, map.apply(x))
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(2.0_f32, c(th.accent))));
    let hover = resp.hover_pos().and_then(|q| near(map, q));
    for k in 0..map.points.len() - 1 {
        let hot = hover == Some(VelGrab::Tension(k)) || grab == Some(VelGrab::Tension(k));
        p.circle_stroke(
            handle(map, k),
            if hot { 5.0 } else { 3.5 },
            Stroke::new(1.5_f32, c(th.accent)),
        );
    }
    for (k, pt) in map.points.iter().enumerate() {
        let hot = hover == Some(VelGrab::Point(k)) || grab == Some(VelGrab::Point(k));
        p.circle_filled(to_px(pt.x, pt.y), if hot { 6.0 } else { 4.5 }, c(th.accent));
        p.circle_stroke(
            to_px(pt.x, pt.y),
            if hot { 6.0 } else { 4.5 },
            Stroke::new(1.0_f32, c(th.text)),
        );
    }
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "played",
        FontId::proportional(9.0),
        c(th.text_dim),
    );
    p.text(
        inner.right_bottom(),
        Align2::RIGHT_BOTTOM,
        "touch",
        FontId::proportional(9.0),
        c(th.text_dim),
    );
    if hover.is_some() || grab.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    // The readout: what the touch under the pointer plays.
    let readout = resp.hover_pos().or(resp.interact_pointer_pos()).map(|q| {
        let touch = (from_px(q).0 * 127.0).round() as u8;
        format!("touch {touch} → {}", map.apply_midi(touch))
    });
    ui.label(
        egui::RichText::new(readout.unwrap_or_else(|| {
            "Drag points · drag a hollow handle to bend · double-click to add · right-click to remove"
                .to_string()
        }))
        .small()
        .color(c(th.text_dim)),
    );
}
