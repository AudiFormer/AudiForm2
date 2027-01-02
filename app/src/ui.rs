// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The window: menu bar, tool strip, the dockable panel area, transport
//! and status bar. Every panel lives in the dock and can be dragged to a
//! new place, tabbed with others, split, or floated in its own window.

use egui::{RichText, Rounding};
use egui_dock::{DockArea, DockState, Style, TabViewer};
use serde::{Deserialize, Serialize};

use crate::i18n::{mark, tr};
use crate::keymap::{Cmd, Keymap};
use crate::state::{data_dir, Mode, State, Tool};
use crate::theme::c;
use af2_core::time::{format_time, gain_to_db};
use af2_dsp::Effect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub enum Tab {
    Files,
    Markers,
    Effects,
    AiSeparation,
    History,
    Editor,
    Mixer,
    Levels,
    Phase,
    Statistics,
    Spectrum,
    Selection,
    Inspector,
    Space,
    PianoRoll,
    Visualizer,
    Properties,
    Diagnostics,
    Loudness,
    Video,
    Favorites,
    Pitch,
}

impl Tab {
    pub const ALL: [Tab; 22] = [
        Tab::Properties,
        Tab::Visualizer,
        Tab::Inspector,
        Tab::Space,
        Tab::PianoRoll,
        Tab::Editor,
        Tab::Mixer,
        Tab::Files,
        Tab::Markers,
        Tab::Effects,
        Tab::AiSeparation,
        Tab::History,
        Tab::Levels,
        Tab::Phase,
        Tab::Statistics,
        Tab::Spectrum,
        Tab::Selection,
        Tab::Diagnostics,
        Tab::Loudness,
        Tab::Video,
        Tab::Favorites,
        Tab::Pitch,
    ];
    /// The title for a crowded tab bar.
    pub fn short_title(self) -> &'static str {
        match self {
            Tab::Statistics => "Statistics",
            Tab::Phase => "Phase",
            Tab::PianoRoll => "Piano",
            Tab::AiSeparation => "Stems",
            Tab::Visualizer => "Visuals",
            Tab::Inspector => "Track",
            Tab::Properties => "Props",
            t => t.title(),
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Tab::Files => "Files",
            Tab::Markers => "Markers",
            Tab::Effects => "Effects",
            Tab::AiSeparation => "AI Stems",
            Tab::History => "History",
            Tab::Editor => "Editor",
            Tab::Mixer => "Mixer",
            Tab::Levels => "Levels",
            Tab::Phase => "Phase Wheel",
            Tab::Statistics => "Level Statistics",
            Tab::Spectrum => "Spectrum",
            Tab::Selection => "Range",
            Tab::Inspector => "Inspector",
            Tab::Properties => "Properties",
            Tab::Space => "3D Space",
            Tab::PianoRoll => "Piano Roll",
            Tab::Visualizer => "Visualizer",
            Tab::Diagnostics => "Diagnostics",
            Tab::Loudness => "Loudness",
            Tab::Video => "Video",
            Tab::Favorites => "Favorites",
            Tab::Pitch => "Edit Pitch",
        }
    }
}

/// A tab's title: spaced capitals, or tighter and smaller when its panel
/// is crowded.
fn tab_text(t: &str, compact: bool, plain: bool) -> egui::WidgetText {
    if plain {
        // As a 1995 program titled its tabs: as written, unspaced.
        return RichText::new(t)
            .size(if compact { 10.0 } else { 11.0 })
            .into();
    }
    let (size, spacing) = if compact { (10.5, 0.3) } else { (11.5, 1.2) };
    RichText::new(t.to_uppercase())
        .size(size)
        .extra_letter_spacing(spacing)
        .into()
}

/// About how wide a full-size tab is: its spaced title, padding and close
/// button.
fn full_tab_width(ctx: &egui::Context, title: &str) -> f32 {
    let up = title.to_uppercase();
    let w = ctx.fonts(|f| {
        f.layout_no_wrap(
            up.clone(),
            egui::FontId::proportional(11.5),
            egui::Color32::WHITE,
        )
        .size()
        .x
    });
    w + up.chars().count() as f32 * 1.2 + 44.0
}

pub struct App {
    /// A live theme's blend for the time of day.
    live: crate::mall_life::Live,
    /// When the last frame started (the low-latency frame cap).
    frame_started: Option<std::time::Instant>,
    /// The window's size and place, kept for next time.
    window: crate::window_memory::Tracker,
    /// What is open (file, session, how many files), to bring the Editor
    /// forward when that changes while the Piano Roll is in front.
    opened: Option<(
        Option<crate::state::DocId>,
        Option<std::path::PathBuf>,
        usize,
    )>,
    /// Closing with unsaved work: the prompts in progress.
    quit: Option<crate::quit_flow::QuitFlow>,
    /// Everything answered and saved: the window may close.
    quit_ok: bool,
    pub st: State,
    dock: DockState<Tab>,
    pub viewer: Caches,
    /// The docked cards as drawn last frame: their glass goes under them.
    cards: Vec<egui::Rect>,
    crowded: std::collections::HashSet<Tab>,
    shown_env_tab: bool,
    showing: std::collections::HashSet<Tab>,
    boot_skipped: Option<f32>,
    /// The theme's start-up jingle (played once, with the splash).
    jingle: crate::jingles::Startup,
    /// Frame pacing for Auto visual effects.
    last_frame: f64,
    pace: f32,
    paced_frames: u32,
    frame_cpu_ms: f32,
    /// The keyboard shortcuts, and the windows of Edit > Keyboard
    /// Shortcuts and Edit > Preferences.
    pub keymap: Keymap,
    shortcuts: crate::settings::ShortcutsUi,
    settings: crate::settings::SettingsUi,
}

/// What a cached spectrogram was drawn from.
/// (document, its version, view start, view length, columns, rows, look).
pub type SpectroKey = (u64, u64, i64, i64, usize, usize, String);

/// Per-panel drawing caches (textures and the like) kept between frames.
#[derive(Default)]
pub struct Caches {
    pub spectro: Option<(egui::TextureHandle, SpectroKey)>,
    /// Per row of the spectrogram picture, the colour under its frequency
    /// scale (so the scale's words take a colour that reads on it).
    pub spectro_edge: Vec<[u8; 3]>,
    /// The spectrogram of a take being recorded.
    pub live_spectro: Option<crate::waveform::LivePicture>,
    pub drag: crate::multitrack::Drag,
    pub wave_drag: Option<crate::waveform::WaveDrag>,
    pub marker_edit: Option<usize>,
    pub wheel: crate::phasewheel::WheelCache,
    pub space_drag: Option<usize>,
    pub piano: crate::pianoroll::PianoState,
}

/// Each workspace keeps its own arrangement, as the user left it.
fn layout_path(w: crate::workspace::Workspace) -> std::path::PathBuf {
    data_dir().join(crate::workspace::layout_file(w, w.version()))
}

/// Puts the Edit Pitch panel beside the session (the Editor), taking a
/// third of its width. False when the Editor isn't in the main area.
fn dock_pitch(dock: &mut DockState<Tab>) -> bool {
    match dock.find_tab(&Tab::Editor) {
        Some((s, n, _)) if s == egui_dock::SurfaceIndex::main() => {
            dock.main_surface_mut()
                .split_right(n, 0.62, vec![Tab::Pitch]);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod pitch_dock_tests {
    use super::*;

    #[test]
    fn edit_pitch_is_a_window_until_docked_and_then_sits_beside_the_session() {
        use crate::workspace::Workspace::*;
        for w in [Music, Mixing, FocusedEdit, Mastering, SpokenWord] {
            let mut d = w.build();
            assert!(d.find_tab(&Tab::Pitch).is_none(), "{w:?} starts without it");
            assert!(dock_pitch(&mut d), "{w:?}");
            let (s, _, _) = d.find_tab(&Tab::Pitch).unwrap();
            assert_eq!(s, egui_dock::SurfaceIndex::main());
            assert!(d.find_tab(&Tab::Editor).is_some());
        }
    }
}

fn load_layout(w: crate::workspace::Workspace) -> DockState<Tab> {
    // This version's file, or the one before it carried over.
    match crate::workspace::read_saved(&data_dir(), w) {
        Some(mut d) => {
            // Once: the Video panel joins an arrangement saved before it
            // existed, behind History (closing it later is kept).
            let mark = data_dir().join(format!("layout-video-{}", w.key()));
            if !mark.exists() {
                crate::workspace::add_behind(&mut d, Tab::History, Tab::Video);
                let _ = std::fs::write(&mark, b"");
            }
            // Likewise Favorites, behind Levels.
            let mark = data_dir().join(format!("layout-favorites-{}", w.key()));
            if !mark.exists() {
                crate::workspace::add_behind(&mut d, Tab::Levels, Tab::Favorites);
                let _ = std::fs::write(&mark, b"");
            }
            d
        }
        None => w.build(),
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext, files: Vec<std::path::PathBuf>) -> App {
        let mut st = State::new();
        st.live_metronome();
        // Takes are copied to disk as they record; any a crash left come back.
        crate::record_input::guard_takes(&mut st);
        // Once, after an install: offer to bring Audiform 1's setup over.
        crate::af1_import::ask_once(&mut st);
        // A firewall choice made in Settings follows to a new copy of the
        // app (not during a self-screenshot run).
        if std::env::var_os("AF2_SCREENSHOT").is_none() {
            crate::settings::firewall_follow(&mut st.prefs);
        }
        crate::hwcursor::install(cc);
        crate::wayland_dnd::install(cc);
        crate::caustics::install(cc);
        crate::app_icon::install(cc);
        lay_colors(&mut st);
        st.theme.apply(&cc.egui_ctx);
        crate::app_icon::apply(&cc.egui_ctx, &st.theme);
        st.theme_changed = false;
        st.open_paths(files);
        // The first time AudiForm 2 starts: the Getting Started tour.
        crate::guide::on_start(&mut st);
        // The last run went down: show its report and offer to send it.
        st.report.after_crash();
        let dock = load_layout(st.workspace);
        App {
            live: Default::default(),
            frame_started: None,
            window: crate::window_memory::Tracker::new(),
            opened: None,
            quit: None,
            quit_ok: false,
            st,
            dock,
            viewer: Caches::default(),
            cards: Vec::new(),
            crowded: Default::default(),
            shown_env_tab: false,
            showing: Default::default(),
            boot_skipped: None,
            jingle: Default::default(),
            last_frame: 0.0,
            pace: 1.0 / 30.0,
            paced_frames: 0,
            frame_cpu_ms: 0.0,
            keymap: Keymap::load(),
            shortcuts: Default::default(),
            settings: Default::default(),
        }
    }

    /// The app without a native window, for headless tests of whole frames
    /// (`update_ui`): `st` as given, the workspace's arrangement.
    #[cfg(test)]
    pub(crate) fn headless(st: State) -> App {
        let dock = st.workspace.build();
        App {
            live: Default::default(),
            frame_started: None,
            window: crate::window_memory::Tracker::new(),
            opened: None,
            quit: None,
            quit_ok: false,
            st,
            dock,
            viewer: Caches::default(),
            cards: Vec::new(),
            crowded: Default::default(),
            shown_env_tab: true,
            showing: Default::default(),
            boot_skipped: None,
            jingle: Default::default(),
            last_frame: 0.0,
            pace: 1.0 / 30.0,
            paced_frames: 0,
            frame_cpu_ms: 0.0,
            keymap: Keymap::default(),
            shortcuts: Default::default(),
            settings: Default::default(),
        }
    }

    fn save_layout(&self) {
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(s) = serde_json::to_string(&self.dock) {
            let _ = std::fs::write(layout_path(self.st.workspace), s);
        }
    }

    /// Keeps the current workspace's arrangement and shows another's.
    fn switch_workspace(&mut self, w: crate::workspace::Workspace) {
        if w == self.st.workspace {
            return;
        }
        self.save_layout();
        self.st.workspace = w;
        self.dock = load_layout(w);
        let _ = std::fs::write(data_dir().join("workspace.txt"), w.key());
    }

    /// A file or session opened (or switched to) while the Piano Roll is the
    /// tab in front of its panel: the Editor comes forward to show it.
    fn editor_on_open(&mut self) {
        let now = (
            self.st.current,
            self.st.session_path.clone(),
            self.st.docs.len(),
        );
        let was = self.opened.replace(now.clone());
        let Some(was) = was else { return };
        if was == now {
            return;
        }
        let piano_in_front = self.dock.find_tab(&Tab::PianoRoll).is_some_and(|(s, n, t)| {
            matches!(&self.dock[s][n], egui_dock::Node::Leaf { active, .. } if *active == t)
        });
        if piano_in_front {
            self.show_tab(Tab::Editor);
        }
    }

    fn show_tab(&mut self, tab: Tab) {
        if let Some(found) = self.dock.find_tab(&tab) {
            self.dock.set_active_tab(found);
        } else if let Some((s, n, _)) = self
            .dock
            .find_tab(&Tab::Editor)
            .filter(|_| matches!(tab, Tab::PianoRoll | Tab::Mixer))
        {
            // Closed: back beside the Editor, not in a window of its own.
            self.dock.set_focused_node_and_surface((s, n));
            self.dock.push_to_focused_leaf(tab);
        } else {
            self.dock.add_window(vec![tab]);
        }
    }
}

/// Lays the user's colour overrides (Preferences > Appearance) over the
/// theme as made with the user's hues.
fn lay_colors(st: &mut State) {
    let fresh = match &st.hues {
        Some(h) => st.theme_base.with_hues(h),
        None => st.theme_base.clone(),
    };
    let o = st.prefs.colors;
    o.apply(&mut st.theme, &fresh);
}

impl Drop for App {
    fn drop(&mut self) {
        self.save_layout();
    }
}

struct Viewer<'a> {
    st: &'a mut State,
    caches: &'a mut Caches,
    open_tab: &'a mut Option<Tab>,
    tab_rects: &'a mut Vec<(Tab, egui::Rect)>,
    /// Tabs in panels too narrow for their full titles, and the tabs
    /// on show in each panel (as of the last frame).
    crowded: &'a std::collections::HashSet<Tab>,
    showing: &'a std::collections::HashSet<Tab>,
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        let t = tab.title();
        let plain = crate::retro::on(&self.st.theme);
        if *tab == Tab::Editor {
            let name = match self.st.mode {
                Mode::Waveform => self
                    .st
                    .doc()
                    .map(|d| format!("{}{}", d.name, if d.dirty { " *" } else { "" }))
                    .unwrap_or_else(|| "no file".into()),
                Mode::Multitrack if self.st.no_session() => "(none)".into(),
                Mode::Multitrack => format!(
                    "{}{}",
                    self.st.session.name,
                    if self.st.session_dirty { " *" } else { "" }
                ),
            };
            return tab_text(&format!("{}: {name}", t), self.crowded.contains(tab), plain);
        }
        if self.crowded.contains(tab) {
            return tab_text(tab.short_title(), true, plain);
        }
        tab_text(t, false, plain)
    }

    fn on_tab_button(&mut self, tab: &mut Tab, response: &egui::Response) {
        self.tab_rects.push((*tab, response.rect));
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        let tt = std::time::Instant::now();
        self.ui_inner(ui, tab);
        if std::env::var_os("AF2_TRACE").is_some() && tt.elapsed().as_millis() > 20 {
            eprintln!("tab {:?} {:.1} ms", tab, tt.elapsed().as_secs_f64() * 1e3);
        }
    }

    fn closeable(&mut self, tab: &mut Tab) -> bool {
        // In a crowded panel only the tab on show keeps its close button.
        !self.crowded.contains(tab) || self.showing.contains(tab)
    }

    fn scroll_bars(&self, tab: &Tab) -> [bool; 2] {
        match tab {
            Tab::Editor
            | Tab::Levels
            | Tab::Phase
            | Tab::Spectrum
            | Tab::PianoRoll
            | Tab::Visualizer
            | Tab::Space
            | Tab::Pitch
            // The rack fills the panel's height exactly and scrolls its own
            // rows; an outer bar would come and go every frame on the
            // rounding (Grey Desktop '95's solid bars made it shake).
            | Tab::Effects => [false, false],
            _ => [false, true],
        }
    }
}

impl Viewer<'_> {
    fn ui_inner(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Editor => {
                // The time display and transport sit along the bottom of
                // the Editor panel, as in the leading editor.
                egui::TopBottomPanel::bottom("editor-transport")
                    .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(4.0, 4.0)))
                    .show_separator_line(false)
                    .show_inside(ui, |ui| transport(ui, self.st));
                match self.st.mode {
                    Mode::Waveform => crate::waveform::editor(ui, self.st, self.caches),
                    Mode::Multitrack => crate::multitrack::editor(ui, self.st, self.caches),
                }
            }
            Tab::Mixer => crate::multitrack::mixer(ui, self.st),
            Tab::Files => crate::panels::files(ui, self.st, self.open_tab),
            Tab::Markers => crate::panels::markers(ui, self.st, self.caches),
            Tab::Effects => crate::rack::panel(ui, self.st),
            Tab::AiSeparation => crate::separation::show(ui, self.st),
            Tab::History => crate::panels::history(ui, self.st),
            Tab::Levels => crate::panels::levels(ui, self.st),
            Tab::Phase => crate::phasewheel::panel(ui, self.st, &mut self.caches.wheel),
            Tab::Statistics => crate::panels::statistics(ui, self.st),
            Tab::Spectrum => crate::panels::spectrum(ui, self.st),
            Tab::Selection => crate::panels::range(ui, self.st),
            Tab::Inspector => crate::inspector::panel(ui, self.st),
            Tab::Properties => crate::clip_props::panel(ui, self.st),
            Tab::Space => crate::space::panel(ui, self.st, &mut self.caches.space_drag),
            Tab::PianoRoll => crate::pianoroll::panel(ui, self.st, &mut self.caches.piano),
            Tab::Visualizer => crate::visualizer::show(ui, self.st),
            Tab::Diagnostics => crate::diagnostics::panel(ui, self.st),
            Tab::Loudness => crate::loudness_meter::panel(ui, self.st),
            Tab::Video => crate::video::panel(ui, self.st),
            Tab::Favorites => crate::favorites::panel(ui, self.st, self.open_tab),
            Tab::Pitch => crate::pitch_editor::panel(ui, self.st),
        }
    }
}

impl App {
    /// Runs the commands whose keys were pressed this frame.
    fn keys(&mut self, ctx: &egui::Context) {
        // A key being set in Keyboard Shortcuts is not a command.
        if self.shortcuts.capture.is_some() {
            return;
        }
        let typing = ctx.wants_keyboard_input();
        // Ctrl+D in the Piano Roll (pointer over it, or clicked last)
        // duplicates the picked notes, whatever the key does elsewhere.
        if !typing
            && self.st.piano_hover
            && self.st.piano_clip.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::D))
        {
            self.st.piano_cmd = Some(crate::pianoroll::PianoCmd::Duplicate);
        }
        // Ctrl+G (Ctrl+Shift+G back) there steps through its snap values.
        if !typing && self.st.piano_hover && self.st.piano_clip.is_some() {
            use crate::pianoroll::PianoCmd;
            let back = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
            if ctx.input_mut(|i| i.consume_key(back, egui::Key::G)) {
                self.st.piano_cmd = Some(PianoCmd::SnapPrev);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::G)) {
                self.st.piano_cmd = Some(PianoCmd::SnapNext);
            }
        }
        // The Piano Roll, or in the Multitrack a selected MIDI clip (or an
        // armed MIDI track), has the keys: its note keys play notes rather
        // than run shortcuts (with no Ctrl, Alt or Command held).
        crate::midi_in::take_note_keys(&mut self.st, ctx, typing);
        for cmd in self.keymap.pressed(ctx, typing) {
            self.run_cmd(ctx, cmd);
        }
        // Held Left / Right scrub at 4x (not while typing).
        if !typing {
            let (dir, dt) = ctx.input(|i| {
                let plain = !(i.modifiers.ctrl || i.modifiers.alt || i.modifiers.command);
                let l = plain && i.key_down(egui::Key::ArrowLeft);
                let r = plain && i.key_down(egui::Key::ArrowRight);
                (r as i32 - l as i32, i.stable_dt.min(0.1) as f64)
            });
            if dir != 0 {
                self.st.scrub_arrows(dir as f64, dt);
                ctx.request_repaint();
            }
        }
    }

    /// Does what a command does, from a key or a menu.
    pub(crate) fn run_cmd(&mut self, ctx: &egui::Context, cmd: Cmd) {
        crate::crash::did(cmd.label());
        if cmd == Cmd::ResetLayout {
            self.dock = self.st.workspace.build();
            return;
        }
        let tab = match cmd {
            Cmd::ShowEditor => Some(Tab::Editor),
            Cmd::ShowMixer => Some(Tab::Mixer),
            Cmd::ShowProperties => Some(Tab::Properties),
            Cmd::ShowLoudness => Some(Tab::Loudness),
            Cmd::ShowRange => Some(Tab::Selection),
            Cmd::ShowLevels => Some(Tab::Levels),
            Cmd::ShowMarkers => Some(Tab::Markers),
            Cmd::ShowFiles => Some(Tab::Files),
            Cmd::ShowEffects => Some(Tab::Effects),
            Cmd::ShowPhase => Some(Tab::Phase),
            Cmd::ShowSpectrum => Some(Tab::Spectrum),
            Cmd::ShowStatistics => Some(Tab::Statistics),
            _ => None,
        };
        if let Some(t) = tab {
            self.show_tab(t);
            return;
        }
        let st = &mut self.st;
        match cmd {
            Cmd::ResetLayout => {}
            Cmd::NewSession => crate::new_dialogs::open_new_session(st, None),
            Cmd::Close => match st.mode {
                Mode::Waveform => close_current_file(st),
                Mode::Multitrack => {
                    if !st.front_is_blank() {
                        st.close_front();
                    }
                }
            },
            Cmd::CloseFile => close_current_file(st),
            Cmd::CloseAllFiles => {
                let ids: Vec<_> = st.docs.iter().map(|d| d.id).collect();
                let (used, free): (Vec<_>, Vec<_>) = ids.into_iter().partition(|&d| st.doc_used(d));
                if !free.is_empty() {
                    crate::files_panel::close_files(st, free);
                }
                if !used.is_empty() {
                    st.toast(tr("Files an open session plays stay open"));
                }
            }
            Cmd::CloseSession => {
                if !st.front_is_blank() {
                    st.close_front();
                }
            }
            Cmd::CloseAllSessions => {
                st.close_all_sessions();
            }
            Cmd::SaveAll => st.save_all(),
            Cmd::ImportFiles => insert_files_as_tracks(st),
            Cmd::ImportMidi => import_midi_file(st),
            Cmd::RestoreBackup => {
                if st.session_path.is_some() {
                    crate::sessions::open_restore(st);
                } else {
                    st.toast(tr("Save the session first"));
                }
            }
            Cmd::SessionProperties => open_props(st),
            Cmd::ShowInFileManager => {
                let shown = match st.mode {
                    Mode::Multitrack => st.session_path.clone(),
                    Mode::Waveform => st.doc().and_then(|d| d.path.clone()),
                };
                match shown {
                    Some(p) => crate::sessions::reveal(&p),
                    None => st.toast(tr("Not saved yet")),
                }
            }
            Cmd::ExportOtio => crate::session_save::open_as(st, crate::session_save::Format::Otio),
            Cmd::ExportMidi => export_midi_file(st),
            Cmd::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Cmd::PasteToNew => {
                st.paste_to_new();
            }
            Cmd::MixPaste => crate::mix_paste::open(st),
            Cmd::CaptureNoisePrint => {
                if st.doc().is_some() {
                    crate::noise_print::capture(st);
                }
            }
            Cmd::ReduceNoise => {
                let item = crate::fx_menu::Item::Fx(af2_fx::effects::restore::NOISE.into(), String::new());
                let mut tab = None;
                pick_effect(st, item, true, &mut tab, &mut None);
            }
            Cmd::GenerateNoise => st.generate.noise_open = true,
            Cmd::GenerateTones => st.generate.tones_open = true,
            Cmd::GenerateSilence => generate_silence(st),
            Cmd::ConvertToMono => convert_to_mono(st),
            Cmd::InsertSessionClip => crate::linked::insert_dialog(st),
            Cmd::SyncRecordings => crate::sync_recordings::open(st),
            Cmd::ReportProblem => st.report.feedback(),
            Cmd::About => st.show_about = true,
            Cmd::NewFile => crate::new_dialogs::open_new_file(st),
            Cmd::Open => open_dialog(st),
            Cmd::Save => save(st),
            Cmd::Undo => st.undo(),
            Cmd::Redo => st.redo(),
            // Over the Piano Roll these act on its notes.
            Cmd::Cut | Cmd::Copy | Cmd::Paste | Cmd::SelectAll | Cmd::Delete
                if st.piano_hover && st.piano_clip.is_some() =>
            {
                use crate::pianoroll::PianoCmd;
                st.piano_cmd = Some(match cmd {
                    Cmd::Cut => PianoCmd::Cut,
                    Cmd::Copy => PianoCmd::Copy,
                    Cmd::Paste => PianoCmd::Paste,
                    Cmd::SelectAll => PianoCmd::SelectAll,
                    _ => PianoCmd::Delete,
                });
            }
            // After a click in the Files panel, Delete closes the picked
            // files (as their menu's Close does).
            Cmd::Delete if st.files_focus && st.files_ui.any_picked() => {
                crate::files_panel::close_picked(st);
            }
            // After a click on an effect in the rack, Delete removes it.
            Cmd::Delete if st.rack_focus && crate::rack::delete_picked(st) => {}
            // ...and Ctrl+A picks everything it lists.
            Cmd::SelectAll if st.files_focus => st.files_ui.select_all = true,
            Cmd::Cut | Cmd::Copy => {
                let before = st.copies;
                if cmd == Cmd::Cut {
                    st.edit_cut();
                } else {
                    st.edit_copy();
                }
                if st.copies != before {
                    // Windows only hands Ctrl+V to the window while the
                    // system clipboard holds text, so a copy leaves a note
                    // there; otherwise a file or picture copied elsewhere
                    // would make Paste do nothing in any file.
                    ctx.copy_text(clip_note(st));
                }
            }
            Cmd::Paste => st.edit_paste(),
            Cmd::Crop => st.edit_crop(),
            Cmd::SelectAll => st.select_all(),
            Cmd::Delete => {
                if !crate::spectral_select::delete_key(st) {
                    st.edit_delete("Delete")
                }
            }
            Cmd::AddMarker => st.add_marker(),
            Cmd::ClearSelection => match st.mode {
                Mode::Waveform => {
                    if let Some(d) = st.doc_mut() {
                        d.sel = None;
                    }
                }
                Mode::Multitrack => {
                    st.session_sel = None;
                    st.selected_clip = None;
                }
            },
            Cmd::KeyboardShortcuts => self.shortcuts.open = true,
            Cmd::Preferences => self.settings.open(),
            Cmd::SplitAtPlayhead => st.split_at_playhead(),
            Cmd::DuplicateClips => {
                if st.mode == Mode::Multitrack && !crate::clip_ops::duplicate(st) {
                    st.toast(tr("Select clips to duplicate first"));
                }
            }
            Cmd::CopyClipsUp | Cmd::CopyClipsDown if st.mode == Mode::Multitrack => {
                match crate::clip_ops::copy_to_next_track(st, cmd == Cmd::CopyClipsDown) {
                    None => st.toast(tr("Select clips to copy first")),
                    Some(false) => st.toast(tr("There's no track above to copy to")),
                    Some(true) => {}
                }
            }
            Cmd::CopyClipsUp | Cmd::CopyClipsDown => {}
            Cmd::Invert => apply_now(st, Effect::Invert),
            Cmd::Reverse => apply_now(st, Effect::Reverse),
            Cmd::Silence => apply_now(st, Effect::Silence),
            // Functions, not effects: the selection fades at once, in the
            // shape last picked from the menu.
            Cmd::FadeIn => apply_now(st, Effect::FadeIn),
            Cmd::FadeOut => apply_now(st, Effect::FadeOut),
            Cmd::MatchLoudness => {
                // It has a target to set, so it opens in the Effects panel.
                st.effect = Effect::MatchLoudness;
                st.fx_pick = None;
                st.effect_dialog = true;
            }
            // With the Spectral Repair window's last settings, no dialog.
            Cmd::AutoHeal => crate::spectral_repair::auto_heal(st),
            Cmd::PlayStop => st.toggle_play(),
            Cmd::Pause => st.toggle_pause(),
            Cmd::ReturnOnStop => {
                let on = !st.return_on_stop;
                st.set_return_on_stop(on);
            }
            Cmd::Record => {
                if st.is_recording() {
                    st.stop_recording();
                } else if let Some(clip) =
                    st.piano_clip.filter(|_| st.piano_hover || st.piano_typing)
                {
                    // The Piano Roll has the pointer or the keys: record
                    // into its clip, as its own Record button does.
                    st.piano_record_start(clip);
                } else {
                    st.start_recording();
                }
            }
            Cmd::Loop => {
                let m = st.play_mode().toggle_loop();
                st.set_play_mode(m);
            }
            Cmd::ToStart => st.jump_to(0.0),
            Cmd::ToEnd => {
                let l = st.program_len();
                st.jump_to(l);
            }
            Cmd::ShowEditor
            | Cmd::ShowMixer
            | Cmd::ShowProperties
            | Cmd::ShowLoudness
            | Cmd::ShowRange
            | Cmd::ShowLevels
            | Cmd::ShowMarkers
            | Cmd::ShowFiles
            | Cmd::ShowEffects
            | Cmd::ShowPhase
            | Cmd::ShowSpectrum
            | Cmd::ShowStatistics => {}
            Cmd::ToggleEditors => {
                st.mode = match st.mode {
                    Mode::Waveform => Mode::Multitrack,
                    Mode::Multitrack => Mode::Waveform,
                }
            }
            Cmd::ToggleSpectral => {
                if st.mode == Mode::Waveform {
                    if let Some(d) = st.doc_mut() {
                        d.spectral = !d.spectral;
                    }
                }
            }
            Cmd::PrevMarker | Cmd::NextMarker => {
                let now = st.position();
                let marks = marker_times(st);
                let t = if cmd == Cmd::PrevMarker {
                    marks.iter().rev().copied().find(|&m| m < now - 1e-3)
                } else {
                    marks.iter().copied().find(|&m| m > now + 1e-3)
                };
                if let Some(t) = t {
                    st.jump_to(t);
                }
            }
            Cmd::PlayheadToSelStart | Cmd::PlayheadToSelEnd => {
                if let Some((a, b)) = st.selection() {
                    st.jump_to(if cmd == Cmd::PlayheadToSelStart { a } else { b });
                }
            }
            Cmd::RippleDeleteClips => {
                if st.mode == Mode::Multitrack {
                    if let Some(c) = st.selected_clip.take() {
                        crate::lane_menu::edit(st, "Ripple delete", |s| {
                            crate::overlap::forget_crossfades(s, &[c]);
                            s.ripple_delete_clips(&[c]);
                            true
                        });
                    }
                }
            }
            Cmd::RippleDeleteTime => {
                if st.mode == Mode::Multitrack {
                    if let Some((a, b)) = st.session_sel {
                        crate::lane_menu::edit(st, "Ripple delete", |s| {
                            s.ripple_delete_time(a, b, None);
                            true
                        });
                        st.session_sel = None;
                    }
                }
            }
            Cmd::ToggleSnapping => {
                st.prefs.snap_ruler = !st.prefs.snap_ruler;
                st.prefs.save();
                st.toast(if st.prefs.snap_ruler {
                    tr("Snapping on")
                } else {
                    tr("Snapping off")
                });
            }
            Cmd::FollowPlayhead => {
                let f = !st.prefs.follow_playhead;
                st.prefs.follow_playhead = f;
                st.follow.set_on(f);
                st.prefs.save();
                st.toast(if f {
                    tr("Follow Playhead on")
                } else {
                    tr("Follow Playhead off")
                });
            }
            Cmd::AddAudioTrack | Cmd::AddBusTrack | Cmd::AddMidiTrack => {
                st.mode = Mode::Multitrack;
                st.add_track_here(match cmd {
                    Cmd::AddBusTrack => af2_core::TrackKind::Bus,
                    Cmd::AddMidiTrack => af2_core::TrackKind::Midi,
                    _ => af2_core::TrackKind::Audio,
                });
            }
            Cmd::DuplicateTrack => {
                if let Some(t) = st.selected_track.filter(|_| st.mode == Mode::Multitrack) {
                    crate::lane_menu::edit(st, "Duplicate track", |s| {
                        s.duplicate_track(t).is_some()
                    });
                }
            }
            Cmd::MuteClip => {
                if let Some(clip) = st.selected_clip.filter(|_| st.mode == Mode::Multitrack) {
                    crate::lane_menu::edit(st, "Mute clip", |s| {
                        let Some((ti, ci)) = s.find_clip(clip) else {
                            return false;
                        };
                        let c = &mut s.tracks[ti].clips[ci];
                        c.muted = !c.muted;
                        true
                    });
                }
            }
            Cmd::ResetMeters => {
                st.levels.clear_clips();
                for k in crate::meters::MeterKind::ALL {
                    st.levels.reset_holds(k);
                }
            }
            Cmd::BoxSelectTool | Cmd::LassoTool | Cmd::BrushTool | Cmd::SpotHealTool => {
                if st.mode == Mode::Waveform {
                    st.choose_tool(match cmd {
                        Cmd::BoxSelectTool => Tool::BoxSelect,
                        Cmd::LassoTool => Tool::LassoSelect,
                        Cmd::BrushTool => Tool::BrushSelect,
                        _ => Tool::SpotRepair,
                    });
                }
            }
            Cmd::WaveformView => st.mode = Mode::Waveform,
            Cmd::MultitrackView => st.mode = Mode::Multitrack,
            Cmd::ZoomIn => zoom(st, 0.5),
            Cmd::ZoomOut => zoom(st, 2.0),
            Cmd::ZoomFull => zoom_out_full(st),
            Cmd::ZoomSession => zoom_session(st),
            Cmd::ZoomSelection => zoom_selection(st),
            Cmd::ZoomInVertical => zoom_tracks(st, crate::zoom::TRACK_KEY_STEP),
            Cmd::ZoomOutVertical => zoom_tracks(st, 1.0 / crate::zoom::TRACK_KEY_STEP),
            Cmd::MoveTool => st.tool = Tool::Move,
            Cmd::RazorTool => st.tool = Tool::Razor,
            Cmd::TimeSelectTool => st.tool = Tool::TimeSelect,
            Cmd::SaveAs => save_as(st),
            Cmd::ExportMixdown => crate::export::open_mixdown(st),
            Cmd::ExportStems => crate::export::open_stems(st),
            Cmd::BounceTrack => crate::export::bounce_track(st),
            Cmd::RepeatEffect => repeat_effect(st),
            Cmd::RepeatEffectAdjust => repeat_effect_adjust(st),
            Cmd::SaveSelectionAs => crate::export::open_save_selection(st),
            Cmd::SelStartLeft => st.adjust_selection(false, -1.0),
            Cmd::SelStartRight => st.adjust_selection(false, 1.0),
            Cmd::SelEndLeft => st.adjust_selection(true, -1.0),
            Cmd::SelEndRight => st.adjust_selection(true, 1.0),
            Cmd::Clipboard1
            | Cmd::Clipboard2
            | Cmd::Clipboard3
            | Cmd::Clipboard4
            | Cmd::Clipboard5 => {
                let n = match cmd {
                    Cmd::Clipboard1 => 0,
                    Cmd::Clipboard2 => 1,
                    Cmd::Clipboard3 => 2,
                    Cmd::Clipboard4 => 3,
                    _ => 4,
                };
                st.clip_slot = n;
                st.toast(format!("Clipboard {}", n + 1));
            }
            Cmd::NudgeLeft | Cmd::NudgeRight | Cmd::NudgeLeft5 | Cmd::NudgeRight5 => {
                let steps = match cmd {
                    Cmd::NudgeLeft => -1.0,
                    Cmd::NudgeRight => 1.0,
                    Cmd::NudgeLeft5 => -5.0,
                    _ => 5.0,
                };
                if st.mode == Mode::Multitrack {
                    crate::clip_ops::nudge(st, steps);
                }
            }
            Cmd::StopAtSelectionEnd => {
                st.prefs.stop_at_sel_end = !st.prefs.stop_at_sel_end;
                st.prefs.save();
                st.toast(if st.prefs.stop_at_sel_end {
                    "Stop at End of Selection: on"
                } else {
                    "Stop at End of Selection: off (plays on to the end)"
                });
            }
            Cmd::ToggleLanes if st.mode == Mode::Multitrack => st.toggle_selected_lanes(),
            Cmd::ToggleAllLanes if st.mode == Mode::Multitrack => st.toggle_all_lanes(),
            Cmd::ToggleLanes | Cmd::ToggleAllLanes => {}
            Cmd::ToggleLevelHud => {
                let on = !st.level_hud.prefs.shown;
                st.level_hud.set_shown(on);
            }
            Cmd::PluginManager => crate::plugins::open_manager(),
            Cmd::ExportSessionAudio => st.archive.open = true,
            Cmd::CheckForUpdates => st.updater.check(true),
            Cmd::Prerender => toggle_prerender(st),
        }
    }
}

/// Pre-render (Selected Track): switches pre-rendering on the selected
/// track, as its R button and its menu do (buses have none).
fn toggle_prerender(st: &mut State) {
    let ti = st
        .selected_track
        .and_then(|id| st.session.track_index(id))
        .filter(|&i| st.session.tracks[i].kind != af2_core::TrackKind::Bus);
    let Some(ti) = ti else {
        st.toast(tr("Select an audio or MIDI track to pre-render first"));
        return;
    };
    let before = st.session.clone();
    let t = &mut st.session.tracks[ti];
    t.prerender = !t.prerender;
    st.commit_session("Pre-render", before);
}

/// Effects > Repeat Last Effect with Changes (Ctrl+R): the last
/// effect's window, holding the settings it was applied with.
pub fn repeat_effect_adjust(st: &mut State) {
    match st.last_effect.clone() {
        // The last effect was a heal: Spectral Repair, with its settings.
        _ if st.last_heal.is_some() => {
            let p = st.last_heal;
            crate::spectral_repair::open(st, p);
        }
        Some((e, vals)) => {
            st.effect_values.insert(e, vals);
            st.effect = e;
            st.fx_pick = None;
            st.effect_dialog = true;
        }
        None => match st.last_chain.clone() {
            // One effect from an effect window: that window, its settings in.
            Some((chain, _, false)) if chain.len() == 1 => {
                let slot = &chain[0];
                if file_hears_rack(st) {
                    let slot = slot.clone();
                    if st.doc().is_some() {
                        st.mode = Mode::Waveform;
                    }
                    crate::rack::open_slot_from_menu(st, slot);
                    return;
                }
                st.fx_values
                    .insert(slot.effect.clone(), (slot.values.clone(), slot.data.clone()));
                st.fx_pick = Some(slot.effect.clone());
                st.effect_dialog = true;
            }
            // The file's rack: its effects back in the rack, as applied.
            Some((chain, rack, _)) => {
                let one = chain.len() == 1;
                st.file_chain = chain;
                st.file_rack = rack;
                if st.doc().is_some() {
                    st.mode = Mode::Waveform;
                }
                st.want_effects = true;
                if one {
                    crate::rack::open_window(st, crate::rack::FILE, 0);
                }
                st.toast(tr(
                    "The rack holds the effects last applied: change them and press Apply.",
                ));
            }
            None => st.toast(tr("No effect to repeat yet")),
        },
    }
}

/// Effects > Repeat Last Effect (Shift+R): the last effect, with the
/// settings it was applied with, on the selection (or the whole file).
/// After a heal, it heals the selection again with the same settings.
pub fn repeat_effect(st: &mut State) {
    if let Some(p) = st.last_heal {
        crate::spectral_repair::repeat(st, p);
        return;
    }
    match st.last_effect.clone() {
        Some((e, vals)) => {
            st.effect_values.insert(e, vals);
            apply_now(st, e);
        }
        None => match st.last_chain.clone() {
            Some((chain, rack, _)) => {
                if st.doc().is_none() {
                    st.error(tr("Open a file in the Waveform editor first."));
                    return;
                }
                st.mode = Mode::Waveform;
                let label = crate::rack::chain_label(&chain);
                crate::rack::run_chain(st, &chain, rack, &label, |_| {});
            }
            None => st.toast(tr("No effect to repeat yet")),
        },
    }
}

/// Runs a no-settings effect on the selection (or the whole file) at once.
/// Fade In / Fade Out in the Effects menu: a shape to pick, applied to
/// the selection at once (the shortcut repeats the last shape).
fn fade_menu(
    ui: &mut egui::Ui,
    st: &mut State,
    km: &crate::keymap::Keymap,
    c: Cmd,
    e: Effect,
    enabled: bool,
    cmd: &mut Option<Cmd>,
) {
    let keys = km.text(c);
    let label = if keys.is_empty() {
        tr(c.label()).to_string()
    } else {
        format!("{}    {keys}", tr(c.label()))
    };
    ui.add_enabled_ui(enabled, |ui| {
        ui.menu_button(label, |ui| {
            let now = st.effect_values(e).first().copied().unwrap_or(0.0);
            for (name, curve) in [
                ("Linear", 0.0_f32),
                ("Logarithmic (fast start)", -0.6),
                ("Exponential (slow start)", 0.6),
            ] {
                let on = (now - curve).abs() < 1e-3;
                if ui.selectable_label(on, tr(name)).clicked() {
                    st.effect_values.insert(e, vec![curve]);
                    *cmd = Some(c);
                    ui.close_menu();
                }
            }
        });
    })
    .response
    .on_disabled_hover_text(tr("Open a file in the Waveform editor first"));
}

pub fn apply_now(st: &mut State, e: Effect) {
    if st.doc().is_some() {
        st.mode = Mode::Waveform;
    }
    st.apply_effect(e);
}

/// Zoom In / Zoom Out (keys, menu, buttons; twice or half the time per
/// press): the playhead keeps its place, or the middle of the view when
/// the playhead is out of view.
pub fn zoom(st: &mut State, f: f64) {
    let pos = st.position();
    st.hand_moved_view();
    match st.mode {
        Mode::Waveform => {
            let lim = st.doc_limits();
            if let Some(d) = st.doc_mut() {
                let anchor = crate::zoom::button_anchor(&d.view, pos);
                d.view.zoom_at(f, anchor, &lim);
            }
        }
        Mode::Multitrack => {
            let lim = st.session_limits();
            let anchor = crate::zoom::button_anchor(&st.session_view, pos);
            st.session_view.zoom_at(f, anchor, &lim);
        }
    }
}

/// Zoom to Selection: the selection fills the view (a little room on
/// each side in the Multitrack, 5 % before it in the Waveform editor).
pub fn zoom_selection(st: &mut State) {
    let Some((a, b)) = st.selection() else { return };
    st.hand_moved_view();
    match st.mode {
        Mode::Waveform => {
            let lim = st.doc_limits();
            if let Some(d) = st.doc_mut() {
                d.view = crate::state::View::show_range(a, b, 0.05, &lim);
            }
        }
        Mode::Multitrack => {
            let lim = st.session_limits();
            st.session_view = crate::state::View::show_range(a, b, 0.025, &lim);
        }
    }
}

/// Zoom to Session: the whole session in view with 5 % room after it, or
/// in the Waveform editor exactly the whole file.
pub fn zoom_session(st: &mut State) {
    st.hand_moved_view();
    match st.mode {
        Mode::Waveform => {
            let lim = st.doc_limits();
            if let Some(d) = st.doc_mut() {
                d.view = crate::state::View::fit_room(d.duration(), 1.0, &lim);
            }
        }
        Mode::Multitrack => {
            let lim = st.session_limits();
            let end = st.session.duration();
            st.session_view = crate::state::View::fit_room(end.max(10.0), 1.05, &lim);
        }
    }
}

/// Zoom Out Full: in the Multitrack every track fitted into the lanes at
/// one height (one undo step), then Zoom to Session; in the Waveform
/// editor the whole file.
pub fn zoom_out_full(st: &mut State) {
    if st.mode == Mode::Multitrack {
        let n = st.session.tracks.len();
        if n > 0 {
            let (room, full) = crate::multitrack::fit_room(st, st.session_lanes_h);
            let h = crate::zoom::fit_height(room, crate::multitrack::TAIL_H, full);
            let before = st.session.clone();
            for t in &mut st.session.tracks {
                t.zoom_height(h);
            }
            if before != st.session {
                st.commit_session("Track Height", before);
            }
        }
    }
    zoom_session(st);
}

/// Taller Tracks / Shorter Tracks: every track times `f`, each keeping
/// its own size, as one undo step.
pub fn zoom_tracks(st: &mut State, f: f32) {
    let before = st.session.clone();
    for t in &mut st.session.tracks {
        let h = t.unshrunk_height.unwrap_or(t.height);
        t.zoom_height((h * f).clamp(crate::zoom::TRACK_MIN_H, crate::zoom::TRACK_MAX_H));
    }
    if before != st.session {
        st.commit_session("Track Height", before);
    }
}

/// Amplitude In / Out (display only): twice or half as tall.
pub fn zoom_amp(st: &mut State, notches: f64) {
    match st.mode {
        Mode::Waveform => {
            if let Some(d) = st.doc_mut() {
                d.amp = crate::zoom::wheel_amp(d.amp, notches);
            }
        }
        Mode::Multitrack => st.session_amp = crate::zoom::wheel_amp(st.session_amp, notches),
    }
}

const AUDIO_FILTER: &[&str] = af2_io::EXTENSIONS;

pub fn open_dialog(st: &mut State) {
    let mut all: Vec<&str> = AUDIO_FILTER.to_vec();
    all.extend(crate::sessions::MIDI_EXTENSIONS);
    all.extend([
        "af2",
        "af27",
        "sesx",
        "audfrm",
        "altaudio",
        "altemplate",
        "aup3",
        "otio",
        crate::archive::EXT,
        crate::sessions::pack::EXT,
    ]);
    if let Some(paths) = crate::file_dialog::FileDialog::new()
        .add_filter(tr("Audio and sessions"), &all)
        .add_filter(tr("Audio"), AUDIO_FILTER)
        .add_filter(
            tr("Sessions"),
            &[
                "af2",
                "af27",
                "sesx",
                "audfrm",
                "altaudio",
                "altemplate",
                "aup3",
                "otio",
                crate::archive::EXT,
                crate::sessions::pack::EXT,
            ],
        )
        .pick_files()
    {
        st.open_paths(paths);
    }
}

fn save(st: &mut State) {
    match st.mode {
        Mode::Waveform => crate::export::save_in_place(st),
        Mode::Multitrack => {
            st.save_front(false);
        }
    }
}

/// File > Save As: the open file's Save As in the Waveform editor, the
/// session's in the Multitrack.
fn save_as(st: &mut State) {
    match st.mode {
        Mode::Waveform => crate::export::open_save_as(st),
        Mode::Multitrack => {
            st.save_front(true);
        }
    }
}

/// Multitrack > Insert Files as Tracks.
fn insert_files_as_tracks(st: &mut State) {
    if let Some(paths) = crate::file_dialog::FileDialog::new()
        .add_filter(tr("Audio"), AUDIO_FILTER)
        .pick_files()
    {
        st.import_paths(paths, crate::sessions::Layout::AsTracks);
    }
}

fn open_props(st: &mut State) {
    st.sessions.props = Some(crate::sessions::PropsDraft {
        name: st.session.name.clone(),
        rate: st.session.rate,
    });
}

/// A menu item for a command, its key shown at the right.
fn cmd_item(
    ui: &mut egui::Ui,
    km: &Keymap,
    cmd: Cmd,
    label: &str,
    enabled: bool,
    out: &mut Option<Cmd>,
) -> egui::Response {
    let r = ui.add_enabled(
        enabled,
        egui::Button::new(tr(label)).shortcut_text(km.text(cmd)),
    );
    if r.clicked() {
        *out = Some(cmd);
        ui.close_menu();
    }
    r
}

/// Closes the file open in the Waveform editor, asking to save its edits.
fn close_current_file(st: &mut State) {
    if let Some(id) = st.current {
        crate::files_panel::close_files(st, vec![id]);
    }
}

/// File > Import > MIDI File.
fn import_midi_file(st: &mut State) {
    if let Some(p) = crate::file_dialog::FileDialog::new()
        .add_filter("MIDI files", crate::sessions::MIDI_EXTENSIONS)
        .pick_file()
    {
        crate::tempo::import_midi(st, p);
    }
}

/// Effects > Generate > Silence (5 s), at the cursor.
fn generate_silence(st: &mut State) {
    let (rate, ch) = st
        .doc()
        .map_or((48_000, 2), |d| (d.buf.rate, d.buf.num_channels()));
    st.insert_buffer(
        mark("Insert silence"),
        af2_dsp::generate::silence(rate, ch, 5.0),
    );
}

/// File > Export and Multitrack > Export: the session's MIDI tracks as a
/// MIDI file, picked in a save dialog.
fn export_midi_file(st: &mut State) {
    if let Some(p) = crate::file_dialog::FileDialog::new()
        .set_file_name(format!("{}.mid", st.session.name))
        .add_filter("MIDI file", &["mid"])
        .save_file()
    {
        crate::tempo::export_midi(st, p);
    }
}

/// AudiForm's Discord server (Help > Join the Discord, and the top row).
pub const DISCORD_URL: &str = "https://discord.gg/HKqn2yk3AY";

fn menus(app: &mut App, ui: &mut egui::Ui) {
    let st = &mut app.st;
    let km = &app.keymap;
    let mut open_tab = None;
    let mut cmd: Option<Cmd> = None;
    egui::menu::bar(ui, |ui| {
        ui.menu_button(tr("File"), |ui| {
            cmd_item(ui, km, Cmd::NewFile, "New Audio File", true, &mut cmd);
            cmd_item(ui, km, Cmd::NewSession, "New Multitrack Session...", true, &mut cmd)
                .on_hover_text(tr("The session open now is set aside, not closed"));
            ui.menu_button(tr("New Session from Template"), |ui| {
                let templates = crate::sessions::list_templates();
                if templates.is_empty() {
                    ui.label(tr("No templates yet: File > Save as Session Template."));
                }
                for t in templates {
                    let name = t
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    if ui.button(name).clicked() {
                        crate::new_dialogs::open_new_session(st, Some(t.clone()));
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui.button(tr("Open Templates Folder")).clicked() {
                    let dir = crate::sessions::templates_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    crate::sessions::reveal(&dir);
                    ui.close_menu();
                }
            });
            cmd_item(ui, km, Cmd::Open, "Open...", true, &mut cmd);
            ui.menu_button(tr("Open Recent"), |ui| {
                let recent = st.sessions.recent.clone();
                if recent.is_empty() {
                    ui.label(tr("No sessions yet."));
                }
                let mut gone = None;
                for (i, p) in recent.iter().enumerate() {
                    let name = p
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    if ui
                        .button(format!("{}  {name}", i + 1))
                        .on_hover_text(p.display().to_string())
                        .clicked()
                    {
                        ui.close_menu();
                        if p.exists() {
                            st.open_paths(vec![p.clone()]);
                        } else {
                            st.error(format!("{} is no longer there.", p.display()));
                            gone = Some(i);
                        }
                    }
                }
                if let Some(i) = gone {
                    st.sessions.recent.remove(i);
                    crate::sessions::save_recent(&st.sessions.recent);
                }
                if !recent.is_empty() {
                    ui.separator();
                    if ui.button(tr("Clear Recent")).clicked() {
                        st.sessions.recent.clear();
                        crate::sessions::save_recent(&st.sessions.recent);
                        ui.close_menu();
                    }
                }
            });
            ui.menu_button(tr("Import"), |ui| {
                cmd_item(ui, km, Cmd::ImportFiles, "Files as Tracks...", true, &mut cmd)
                    .on_hover_text(tr("Each file on its own new track at the start, named without a leading speaker number"));
                cmd_item(ui, km, Cmd::ImportMidi, "MIDI File...", true, &mut cmd);
            });
            ui.separator();
            cmd_item(ui, km, Cmd::Save, "Save", true, &mut cmd);
            // One Save As: the open file in the Waveform editor, the
            // session in the Multitrack.
            let can = st.mode == Mode::Multitrack || st.doc().is_some();
            let what = if st.mode == Mode::Multitrack { "Saves the session under a new name" } else { "Saves the open file under a new name or format" };
            cmd_item(ui, km, Cmd::SaveAs, "Save As...", can, &mut cmd).on_hover_text(what);
            let has_sel = st.mode == Mode::Waveform && st.doc().is_some_and(|d| d.sel.is_some());
            cmd_item(ui, km, Cmd::SaveSelectionAs, "Save Selection As...", has_sel, &mut cmd);
            cmd_item(ui, km, Cmd::SaveAll, "Save All", true, &mut cmd)
                .on_hover_text(tr("Every open session with unsaved changes"));
            if ui.button(tr("Save as Session Template...")).clicked() {
                ui.close_menu();
                st.save_template();
            }
            cmd_item(ui, km, Cmd::RestoreBackup, "Restore From Backup...", st.session_path.is_some(), &mut cmd)
                .on_hover_text(tr("Open one of the session's backups as a new session"))
                .on_disabled_hover_text(tr("Save the session first"));
            ui.separator();
            cmd_item(ui, km, Cmd::Close, "Close", true, &mut cmd)
                .on_hover_text(tr("The file in the Waveform editor, or the session in the Multitrack"));
            cmd_item(ui, km, Cmd::CloseFile, "Close File", st.current.is_some(), &mut cmd);
            cmd_item(ui, km, Cmd::CloseAllFiles, "Close All Files", !st.docs.is_empty(), &mut cmd)
                .on_hover_text(tr("Every open file no open session plays; asks to save edited ones"));
            let blank = st.front_is_blank();
            cmd_item(ui, km, Cmd::CloseSession, "Close Session", !blank, &mut cmd);
            cmd_item(ui, km, Cmd::CloseAllSessions, "Close All Sessions", true, &mut cmd);
            ui.separator();
            if ui
                .button(tr("Remove Unused Files"))
                .on_hover_text(tr("Close every file no clip in an open session plays"))
                .clicked()
            {
                ui.close_menu();
                st.remove_unused_files();
            }
            if ui
                .add_enabled(
                    st.session_path.is_some(),
                    egui::Button::new(tr("Collect Session Media")),
                )
                .on_hover_text(tr("Copy every file the session uses into its folder"))
                .on_disabled_hover_text(tr("Save the session first"))
                .clicked()
            {
                ui.close_menu();
                st.collect_media();
            }
            if ui
                .button(tr("Export Session Audio..."))
                .on_hover_text(tr("The recordings and imported files, and each track with or without effects, as files; or a small one-file copy to send"))
                .clicked()
            {
                ui.close_menu();
                st.archive.open = true;
            }
            cmd_item(ui, km, Cmd::SessionProperties, "Session Properties...", true, &mut cmd);
            let shown = match st.mode {
                Mode::Multitrack => st.session_path.clone(),
                Mode::Waveform => st.doc().and_then(|d| d.path.clone()),
            };
            cmd_item(ui, km, Cmd::ShowInFileManager, "Show in File Manager", shown.is_some(), &mut cmd);
            ui.separator();
            ui.menu_button(tr("Export"), |ui| {
                cmd_item(
                    ui,
                    km,
                    Cmd::ExportMixdown,
                    "Multitrack Mixdown...",
                    true,
                    &mut cmd,
                );
                cmd_item(ui, km, Cmd::ExportStems, "Track Stems...", true, &mut cmd);
                if ui.button(tr("Multitrack Session (.sesx)...")).clicked() {
                    crate::export::export_sesx(st);
                    ui.close_menu();
                }
                // The same copy Save As makes as OpenTimelineIO.
                cmd_item(ui, km, Cmd::ExportOtio, "Timeline for Video Editors (.otio)...", true, &mut cmd)
                    .on_hover_text(tr("A copy of the session for Kdenlive, Resolve and other video editors: clips, gaps and markers"));
                cmd_item(ui, km, Cmd::ExportMidi, "MIDI File...", true, &mut cmd);
                if st.session.space.is_some()
                    && ui.button(tr("3D Speaker Bed (multichannel)...")).clicked()
                {
                    crate::export::open_bed(st);
                    ui.close_menu();
                }
            });
            ui.separator();
            cmd_item(ui, km, Cmd::Exit, "Exit", true, &mut cmd);
        });
        ui.menu_button(tr("Edit"), |ui| {
            let ul = match st.mode {
                Mode::Waveform => st
                    .doc()
                    .and_then(|d| d.history.undo_label().map(str::to_string)),
                Mode::Multitrack => st.session_history.undo_label().map(str::to_string),
            };
            let undo = match &ul {
                Some(l) => tr!("Undo {0}", tr(l)),
                None => tr("Undo").to_string(),
            };
            cmd_item(ui, km, Cmd::Undo, &undo, ul.is_some(), &mut cmd);
            cmd_item(ui, km, Cmd::Redo, "Redo", true, &mut cmd);
            ui.separator();
            for c in [
                Cmd::Cut,
                Cmd::Copy,
                Cmd::Paste,
                Cmd::PasteToNew,
                Cmd::MixPaste,
                Cmd::Crop,
                Cmd::Delete,
                Cmd::SelectAll,
                Cmd::ConvertToMono,
                Cmd::AddMarker,
            ] {
                cmd_item(ui, km, c, c.label(), true, &mut cmd);
            }
            ui.menu_button(tr("Set Current Clipboard"), |ui| {
                for (n, c) in [
                    Cmd::Clipboard1,
                    Cmd::Clipboard2,
                    Cmd::Clipboard3,
                    Cmd::Clipboard4,
                    Cmd::Clipboard5,
                ]
                .into_iter()
                .enumerate()
                {
                    let what = match &st.clipboards[n] {
                        Some(b) => format!("Clipboard {} ({:.2} s)", n + 1, b.duration_secs()),
                        None => format!("Clipboard {} (empty)", n + 1),
                    };
                    let b = egui::Button::new(what)
                        .selected(st.clip_slot == n)
                        .shortcut_text(km.text(c));
                    if ui
                        .add(b)
                        .on_hover_text(tr("Copy and Paste in the Waveform editor use this one"))
                        .clicked()
                    {
                        cmd = Some(c);
                        ui.close_menu();
                    }
                }
            });
            ui.menu_button(tr("Adjust Selection"), |ui| {
                for c in [
                    Cmd::SelStartLeft,
                    Cmd::SelStartRight,
                    Cmd::SelEndLeft,
                    Cmd::SelEndRight,
                ] {
                    cmd_item(ui, km, c, c.label(), true, &mut cmd)
                        .on_hover_text(tr("One pixel at the zoom on screen"));
                }
            });
            ui.separator();
            cmd_item(
                ui,
                km,
                Cmd::KeyboardShortcuts,
                "Keyboard Shortcuts...",
                true,
                &mut cmd,
            );
            cmd_item(
                ui,
                km,
                Cmd::Preferences,
                Cmd::Preferences.label(),
                true,
                &mut cmd,
            );
        });
        ui.menu_button(tr("Multitrack"), |ui| {
            crate::lane_menu::multitrack_menu_top(ui, st);
            cmd_item(ui, km, Cmd::InsertSessionClip, "Insert Session as Clip...", true, &mut cmd)
                .on_hover_text(tr("Another session's whole mix as one clip, at the playhead on the picked track. It follows that session's saves."));
            cmd_item(ui, km, Cmd::SyncRecordings, "Sync Recordings...", true, &mut cmd)
                .on_hover_text(tr("Two versions of one recording, from different tapes: makes a copy of one that keeps in step with the other"));
            let has_clips = !crate::clip_ops::selected(st).is_empty();
            ui.menu_button(tr("Nudge"), |ui| {
                for c in [Cmd::NudgeLeft, Cmd::NudgeRight, Cmd::NudgeLeft5, Cmd::NudgeRight5] {
                    cmd_item(ui, km, c, c.label(), has_clips, &mut cmd)
                        .on_hover_text(tr("Selected clips, audio and MIDI: in Bars and Beats a 1/16 note (big step: a beat); otherwise one pixel at the zoom on screen (big step: five)"));
                }
            });
            playback_menu_items(ui, st, km, &mut cmd);
            ui.menu_button(tr("Spoken Word"), |ui| {
                if ui
                    .button(tr("Add Podcast Tracks"))
                    .on_hover_text(tr("Host and Guest tracks with a voice clean-up chain, plus Music Bed and Sound Effects"))
                    .clicked()
                {
                    crate::podcast_tools::add_podcast_tracks(st);
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(tr("Auto Duck..."))
                    .on_hover_text(tr("Dip music and effects tracks under the talking with volume automation"))
                    .clicked()
                {
                    st.podcast.duck_open = true;
                    ui.close_menu();
                }
                if ui
                    .button(tr("Strip Silence..."))
                    .on_hover_text(tr("Split clips where they go quiet and take the quiet parts out"))
                    .clicked()
                {
                    st.podcast.strip_open = true;
                    ui.close_menu();
                }
                if ui
                    .button(tr("Speaker Balance..."))
                    .on_hover_text(tr("Bring every voice track to the same loudness with clip gain"))
                    .clicked()
                {
                    st.podcast.balance_open = true;
                    ui.close_menu();
                }
            });
            ui.menu_button(tr("Export"), |ui| {
                if ui.button(tr("MIDI File...")).clicked() {
                    ui.close_menu();
                    export_midi_file(st);
                }
            });
            ui.separator();
            cmd_item(
                ui,
                km,
                Cmd::SplitAtPlayhead,
                "Split at Playhead",
                true,
                &mut cmd,
            );
            cmd_item(
                ui,
                km,
                Cmd::DuplicateClips,
                "Duplicate Selected Clips",
                st.selected_clip.is_some(),
                &mut cmd,
            );
            if ui.button(tr("Delete Selected Clip")).clicked() {
                st.delete_clip();
                ui.close_menu();
            }
            ui.separator();
            if ui
                .button(tr("Insert Files as Tracks..."))
                .on_hover_text(tr("Each file on its own new track at the start, named without a leading speaker number"))
                .clicked()
            {
                ui.close_menu();
                insert_files_as_tracks(st);
            }
            let picked = st.files_ui.selected.len();
            if ui
                .add_enabled(picked > 0, egui::Button::new(tr("Insert Selected Files as Tracks")))
                .on_disabled_hover_text(tr("Pick files in the Files panel first"))
                .clicked()
            {
                let order: Vec<_> = st.docs.iter().map(|d| d.id).collect();
                let docs = st.files_ui.picked_in(&order);
                st.import_docs(docs, crate::sessions::Layout::AsTracks);
                ui.close_menu();
            }
            if ui.button(tr("Insert Current File at Playhead")).clicked() {
                if let (Some(d), Some(t)) = (
                    st.current,
                    st.selected_track
                        .or(st.session.tracks.first().map(|t| t.id)),
                ) {
                    let at = st.session_cursor;
                    st.place_doc(d, t, at);
                }
                ui.close_menu();
            }
            ui.separator();
            if ui.button(tr("Session Properties...")).clicked() {
                open_props(st);
                ui.close_menu();
            }
        });
        ui.menu_button(tr("Effects"), |ui| {
            effects_menu(ui, st, km, &mut cmd, &mut open_tab);
        });
        ui.menu_button(tr("Favorites"), |ui| {
            let mut asked = crate::favorites::Asked::default();
            crate::favorites::menu(ui, st, &mut asked);
            cmd = cmd.or(asked.cmd);
            open_tab = open_tab.or(asked.tab);
        });
        ui.menu_button(tr("View"), |ui| {
            for (c, m) in [
                (Cmd::WaveformView, Mode::Waveform),
                (Cmd::MultitrackView, Mode::Multitrack),
            ] {
                let b = egui::Button::new(tr(c.label()))
                    .selected(st.mode == m)
                    .shortcut_text(km.text(c));
                if ui.add(b).clicked() {
                    cmd = Some(c);
                    ui.close_menu();
                }
            }
            ui.separator();
            if let Some(d) = st.doc_mut() {
                ui.checkbox(&mut d.spectral, tr("Spectral Display"));
            }
            let mut hud = st.level_hud.prefs.shown;
            if ui
                .checkbox(&mut hud, tr("Show HUD"))
                .on_hover_text(tr("The level knob floating over the Waveform editor"))
                .changed()
            {
                st.level_hud.set_shown(hud);
            }
            for c in [
                Cmd::ZoomIn,
                Cmd::ZoomOut,
                Cmd::ZoomSession,
                Cmd::ZoomSelection,
                Cmd::ZoomFull,
                Cmd::ZoomInVertical,
                Cmd::ZoomOutVertical,
            ] {
                let enabled = match c {
                    Cmd::ZoomSelection => st.selection().is_some(),
                    Cmd::ZoomInVertical | Cmd::ZoomOutVertical => st.mode == Mode::Multitrack,
                    _ => true,
                };
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(tr(c.label())).shortcut_text(km.text(c)),
                    )
                    .clicked()
                {
                    cmd = Some(c);
                }
            }
            crate::mixing::view_items(ui, st, km, &mut cmd);
            ui.menu_button(tr("Time Display"), |ui| time_display_items(ui, st));
            let mut follow = st.prefs.follow_playhead;
            if ui.checkbox(&mut follow, tr("Follow Playhead")).changed() {
                st.prefs.follow_playhead = follow;
                st.follow.set_on(follow);
                st.prefs.save();
            }
            ui.separator();
            ui.menu_button(tr("Visual Effects"), |ui| {
                for (m, label, tip) in [
                    (0u8, mark("Auto"), mark("Full effects, cut back on their own if this device draws slowly")),
                    (1, mark("Full"), mark("Every effect, always")),
                    (2, mark("Lite"), mark("No moving backdrop, glow or scan lines: lightest on slow or battery-powered devices")),
                ] {
                    if ui.radio(st.visuals_mode == m, tr(label)).on_hover_text(tr(tip)).clicked() {
                        st.visuals_mode = m;
                        st.visuals_lite = false;
                        let _ = std::fs::create_dir_all(data_dir());
                        let _ = std::fs::write(data_dir().join("visuals.txt"), m.to_string());
                        ui.close_menu();
                    }
                }
                if st.visuals_mode == 0 && st.visuals_lite {
                    ui.label(RichText::new(tr("Auto chose Lite for this device")).small().color(c(st.theme.text_dim)));
                }
            });
            crate::pointers::menu_toggle(ui);
            ui.menu_button(tr("Theme Colors"), |ui| {
                ui.label(
                    RichText::new(tr!("Your own hues for {0}", st.theme_base.name))
                        .small()
                        .color(c(st.theme.text_dim)),
                );
                let mut h = st.hues.unwrap_or_else(|| st.theme_base.hues());
                let mut changed = false;
                for (label, value, sat, val) in [
                    (mark("Main light"), &mut h.primary, 1.0, 1.0),
                    (mark("Second light"), &mut h.secondary, 0.82, 1.0),
                    (mark("Base tint"), &mut h.surface, 0.6, 0.35),
                ] {
                    ui.horizontal(|ui| {
                        let sw = crate::theme::from_hsv(*value, sat, val);
                        let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 2.0, c(sw));
                        changed |= ui
                            .add(crate::widgets::Slider::new(value, 0.0..=359.0).suffix("°").text(tr(label)))
                            .changed();
                    });
                }
                if changed {
                    st.set_hues(Some(h));
                }
                ui.horizontal(|ui| {
                    for (name, p, s, u) in [
                        (mark("Ice"), 187.0, 325.0, 228.0),
                        (mark("Toxic"), 105.0, 285.0, 150.0),
                        (mark("Ember"), 22.0, 350.0, 15.0),
                        (mark("Ultraviolet"), 275.0, 190.0, 260.0),
                        (mark("Gold"), 45.0, 200.0, 220.0),
                    ] {
                        if ui.small_button(tr(name)).clicked() {
                            st.set_hues(Some(crate::theme::Hues { primary: p, secondary: s, surface: u }));
                        }
                    }
                });
                if ui.button(tr("Back to the theme's own colors")).clicked() {
                    st.set_hues(None);
                    ui.close_menu();
                }
            });
            ui.menu_button(tr("Theme"), |ui| {
                for (head, idx) in crate::theme::grouped(&st.themes) {
                    // A hidden theme is listed only while it is in use.
                    let shown: Vec<usize> = idx
                        .into_iter()
                        .filter(|&i| !st.themes[i].hidden || st.theme_base.name == st.themes[i].name)
                        .collect();
                    if shown.is_empty() {
                        continue;
                    }
                    if let Some(h) = head {
                        ui.separator();
                        ui.label(RichText::new(h).small().color(c(st.theme.text_dim)));
                    }
                    for i in shown {
                        let n = st.themes[i].name.clone();
                        let on = st.theme_base.name == n;
                        let label = if st.themes[i].hidden { tr("Secret Theme") } else { n.as_str() };
                        let mut r = ui.radio(on, label);
                        if crate::theme::is_system(&st.themes[i]) {
                            r = r.on_hover_text(tr("Your desktop's colors, light or dark, following its settings as they change"));
                        } else if st.themes[i].author == "Audiform" && !st.themes[i].hidden {
                            r = r.on_hover_text(tr("From the original Audiform"));
                        }
                        if r.clicked() {
                            let t = st.themes[i].clone();
                            st.set_theme(t);
                            let _ = std::fs::create_dir_all(data_dir());
                            let _ = std::fs::write(data_dir().join("theme.txt"), &n);
                            ui.close_menu();
                        }
                    }
                }
                if crate::mall_life::takes_phase(&st.theme_base.name) {
                    ui.menu_button(
                        format!("Phase: {}", crate::mall_life::phase_name(&st.prefs.mall_phase)),
                        |ui| {
                            for (key, name, _) in crate::mall_life::PHASES {
                                if ui.radio(st.prefs.mall_phase == key, name).clicked() {
                                    st.prefs.mall_phase = key.to_string();
                                    st.prefs.save();
                                    ui.close_menu();
                                }
                            }
                        },
                    );
                }
                ui.separator();
                if ui.button(tr("Save Current Theme As...")).clicked() {
                    let dir = data_dir().join("themes");
                    let _ = std::fs::create_dir_all(&dir);
                    if let Some(p) = crate::file_dialog::FileDialog::new()
                        .set_directory(&dir)
                        .set_file_name(format!("{}.af2theme", st.theme.name))
                        .add_filter(tr("AudiForm 2 theme"), &["af2theme"])
                        .save_file()
                    {
                        let mut t = st.theme.clone();
                        t.name = p
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or(t.name);
                        let _ = std::fs::write(&p, serde_json::to_string_pretty(&t).unwrap());
                        st.themes = crate::theme::load_all(&dir);
                    }
                    ui.close_menu();
                }
                if ui.button(tr("Reload Themes")).clicked() {
                    st.themes = crate::theme::load_all(&data_dir().join("themes"));
                    ui.close_menu();
                }
                ui.add(crate::widgets::Slider::new(&mut st.theme.glow, 0.0..=2.0).text(tr("Glow")));
                if ui
                    .add(crate::widgets::Slider::new(&mut st.theme.rounding, 0.0..=14.0).text(tr("Rounding")))
                    .changed()
                {
                    st.theme_changed = true;
                }
                if ui
                    .add(crate::widgets::Slider::new(&mut st.theme.font_scale, 0.8..=1.4).text(tr("Text size")))
                    .changed()
                {
                    st.theme_changed = true;
                }
                ui.separator();
                ui.label(RichText::new(tr("HUD")).small().color(c(st.theme.text_dim)));
                ui.horizontal(|ui| {
                    for g in [mark("perspective"), mark("hex"), mark("dots"), mark("lines"), mark("none")] {
                        if ui.selectable_label(st.theme.grid_style == g, tr(g)).clicked() {
                            st.theme.grid_style = g.into();
                        }
                    }
                });
                ui.add(crate::widgets::Slider::new(&mut st.theme.grid_strength, 0.0..=2.0).text(tr("Grid")));
                ui.add(crate::widgets::Slider::new(&mut st.theme.glass, 0.3..=1.0).text(tr("Glass")));
                ui.add(crate::widgets::Slider::new(&mut st.theme.chamfer, 0.0..=20.0).text(tr("Corner cut")));
                ui.add(crate::widgets::Slider::new(&mut st.theme.scanlines, 0.0..=0.6).text(tr("Scan lines")));
                ui.add(crate::widgets::Slider::new(&mut st.theme.motion, 0.0..=2.0).text(tr("Motion")));
                ui.add(crate::widgets::Slider::new(&mut st.theme.reactive, 0.0..=1.5).text(tr("Reacts to music")));
                ui.checkbox(&mut st.theme.brackets, tr("Corner brackets"));
                ui.checkbox(&mut st.theme.intro, tr("Boot sequence"));
                if !st.theme.columns.is_empty() {
                    ui.checkbox(&mut st.theme.realistic, tr("Realistic marble and tile"));
                }
            });
        });
        ui.menu_button(tr("Window"), |ui| {
            let mut tabs = Tab::ALL;
            tabs.sort_by_key(|t| tr(t.title()).to_lowercase());
            for t in tabs {
                if ui.button(tr(t.title())).clicked() {
                    open_tab = Some(t);
                    ui.close_menu();
                }
            }
            ui.separator();
            cmd_item(ui, km, Cmd::ResetLayout, "Reset Layout", true, &mut cmd);
        });
        ui.menu_button(tr("Help"), |ui| {
            if ui
                .button(tr("Getting Started..."))
                .on_hover_text(tr("Short guides to AudiForm 2's editors, tracks, recording, effects, MIDI, 3D Space and AI Stems"))
                .clicked()
            {
                st.guide.open_guide();
                ui.close_menu();
            }
            ui.separator();
            cmd_item(
                ui,
                km,
                Cmd::ReportProblem,
                "Report a Problem...",
                true,
                &mut cmd,
            );
            cmd_item(
                ui,
                km,
                Cmd::CheckForUpdates,
                "Check for Updates...",
                true,
                &mut cmd,
            );
            if ui
                .button(tr("Join the Discord..."))
                .on_hover_text(tr("AudiForm's Discord server: help, ideas and news"))
                .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(DISCORD_URL));
                ui.close_menu();
            }
            crate::desktop_entry::menu_item(ui, st);
            cmd_item(ui, km, Cmd::About, "About AudiForm 2", true, &mut cmd);
        });
        // The community, a click away at the right end of the top row, in
        // Discord's own colour so it doesn't pass for one more menu.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let discord = egui::Button::new(
                egui::RichText::new(tr("Discord"))
                    .color(egui::Color32::WHITE)
                    .strong(),
            )
            .fill(egui::Color32::from_rgb(88, 101, 242))
            .rounding(10.0);
            ui.add_space(4.0);
            if ui
                .add(discord)
                .on_hover_text(tr("AudiForm's Discord server: help, ideas and news"))
                .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(DISCORD_URL));
            }
        });
    });
    if let Some(t) = open_tab {
        app.show_tab(t);
    }
    if let Some(c) = cmd {
        app.run_cmd(ui.ctx(), c);
    }
}

/// The Effects menu, laid out as in the leading editor.
fn effects_menu(
    ui: &mut egui::Ui,
    st: &mut State,
    km: &Keymap,
    cmd: &mut Option<Cmd>,
    open_tab: &mut Option<Tab>,
) {
    let last = match st.last_heal {
        Some(_) => Some(crate::spectral_repair::LABEL.to_string()),
        None => st
            .last_effect
            .as_ref()
            .map(|(e, _)| e.name().to_string())
            .or_else(|| {
                st.last_chain
                    .as_ref()
                    .map(|(c, _, _)| crate::rack::chain_label(c))
            }),
    };
    let (repeat, adjust) = match &last {
        Some(n) => (
            tr!("Repeat {0}", tr(n)),
            tr!("Repeat {0} with Changes...", tr(n)),
        ),
        None => (
            tr("Repeat Last Effect").to_string(),
            tr("Repeat Last Effect with Changes...").to_string(),
        ),
    };
    cmd_item(ui, km, Cmd::RepeatEffect, &repeat, last.is_some(), cmd);
    cmd_item(
        ui,
        km,
        Cmd::RepeatEffectAdjust,
        &adjust,
        last.is_some(),
        cmd,
    );
    ui.separator();
    let multi = st.mode == Mode::Multitrack;
    // The selected clip's own rack, in the Effects panel's Clip tab.
    let clip_track = st
        .selected_clip
        .and_then(|id| st.session.find_clip(id))
        .map(|(ti, _)| st.session.tracks[ti].id);
    if ui
        .add_enabled(
            multi && clip_track.is_some(),
            egui::Button::new(tr("Edit Clip Effects in Effects Rack")),
        )
        .on_hover_text(tr("The clip's own effects, which run before its track's"))
        .on_disabled_hover_text(tr("Select a clip in the Multitrack editor"))
        .clicked()
    {
        st.selected_track = clip_track;
        st.rack_tab = crate::rack::RackTab::Clip;
        *open_tab = Some(Tab::Effects);
        ui.close_menu();
    }
    if ui
        .add_enabled(
            multi && st.selected_track.is_some(),
            egui::Button::new(tr("Edit Track Effects in Effects Rack")),
        )
        .on_disabled_hover_text(tr("Select a track in the Multitrack editor"))
        .clicked()
    {
        *open_tab = Some(Tab::Inspector);
        ui.close_menu();
    }
    ui.separator();
    let has_doc = st.doc().is_some();
    let no_doc = tr("Open a file in the Waveform editor first");
    for c in [Cmd::Invert, Cmd::Reverse, Cmd::Silence] {
        cmd_item(ui, km, c, c.label(), has_doc, cmd).on_disabled_hover_text(no_doc);
    }
    for (c, e) in [(Cmd::FadeIn, Effect::FadeIn), (Cmd::FadeOut, Effect::FadeOut)] {
        fade_menu(ui, st, km, c, e, has_doc, cmd);
    }
    ui.menu_button(tr("Generate"), |ui| {
        cmd_item(ui, km, Cmd::GenerateNoise, "Noise...", true, cmd);
        cmd_item(ui, km, Cmd::GenerateTones, "Tones...", true, cmd);
        cmd_item(ui, km, Cmd::GenerateSilence, "Silence (5 s)", true, cmd);
    });
    ui.menu_button(tr("Spectrum"), |ui| {
        crate::spectral_select::effects_submenu(ui, st);
        cmd_item(ui, km, Cmd::AutoHeal, "Auto Heal Selection", has_doc, cmd)
            .on_hover_text(tr(
                "Repairs the spectral selection, or the time selection at every frequency, with the Spectral Repair settings",
            ))
            .on_disabled_hover_text(no_doc);
    });
    ui.separator();
    cmd_item(ui, km, Cmd::MatchLoudness, "Match Loudness", true, cmd);
    cmd_item(ui, km, Cmd::SyncRecordings, "Sync Recordings...", true, cmd)
        .on_hover_text(tr("Two versions of one recording, from different tapes: makes a copy of one that keeps in step with the other"));
    cmd_item(
        ui,
        km,
        Cmd::CaptureNoisePrint,
        "Capture Noise Print",
        has_doc,
        cmd,
    )
    .on_hover_text(tr(
        "Opens the Noise Reducer with the noise learned from the selection (select only noise)",
    ))
    .on_disabled_hover_text(no_doc);
    ui.separator();
    let show = st.prefs.show_effects_on_pick;
    if let Some(item) = crate::fx_menu::effect_list(ui, false) {
        pick_effect(st, item, show, open_tab, cmd);
    }
}

/// What picking an Effects menu item (or a favorite) does. `show` brings
/// the effect's window up in the Waveform editor.
pub(crate) fn pick_effect(
    st: &mut State,
    item: crate::fx_menu::Item,
    show: bool,
    open_tab: &mut Option<Tab>,
    cmd: &mut Option<Cmd>,
) {
    use crate::fx_menu::Item;
    match &item {
        Item::Builtin(e) => crate::crash::did(&format!("Effect {}", e.id())),
        Item::Fx(id, _) | Item::Plugin(id, _) => crate::crash::did(&format!("Effect {id}")),
        _ => {}
    }
    match item {
        Item::Builtin(e) => {
            // The ones with their own menu items do what those do.
            let own = match e {
                af2_dsp::Effect::Invert => Some(Cmd::Invert),
                af2_dsp::Effect::Reverse => Some(Cmd::Reverse),
                af2_dsp::Effect::Silence => Some(Cmd::Silence),
                af2_dsp::Effect::FadeIn => Some(Cmd::FadeIn),
                af2_dsp::Effect::FadeOut => Some(Cmd::FadeOut),
                af2_dsp::Effect::MatchLoudness => Some(Cmd::MatchLoudness),
                _ => None,
            };
            if let Some(c) = own {
                *cmd = Some(c);
            } else if add_to_track_rack(st, e.realtime().then(|| e.id().to_string())) {
            } else if e.realtime() && file_hears_rack(st) {
                open_on_file(st, e.id(), show);
            } else {
                st.effect = e;
                st.fx_pick = None;
                // (Its line is drawn on the waveform, so it always opens.)
                let line = e == af2_dsp::Effect::GainEnvelope;
                if line && st.doc().is_some() {
                    st.mode = Mode::Waveform;
                }
                if show || line {
                    st.effect_dialog = true;
                }
            }
        }
        Item::Fx(id, _) => {
            if add_to_track_rack(st, Some(id.clone())) {
            } else if file_hears_rack(st) {
                open_on_file(st, &id, show);
            } else {
                st.fx_pick = Some(id);
                if show {
                    st.effect_dialog = true;
                }
            }
        }
        Item::Plugin(id, _) => {
            if !add_to_track_rack(st, Some(id.clone())) {
                open_on_file(st, &id, true);
            }
        }
        Item::Stems => *open_tab = Some(Tab::AiSeparation),
        Item::Spatialize => st.spatialize.open = true,
        Item::Diagnose(k) => {
            if st.diag.kind != k {
                st.diag.kind = k;
                st.diag.found.clear();
                st.diag.scanned = None;
            }
            st.diag.window = true;
        }
    }
}

/// Folds the open file down to one channel, the average of the ones it
/// has (two the same come out as they were), as one undo step.
pub(crate) fn convert_to_mono(st: &mut State) {
    match st.doc().map(|d| d.buf.num_channels()) {
        None => st.toast(tr("Open a file in the Waveform editor first")),
        Some(0 | 1) => st.toast(tr("This file is already mono")),
        Some(_) => {
            crate::edit_job::on_file(
                st,
                "Convert to Mono",
                |b| af2_dsp::resample::remix(b, 1),
                |st| {
                    if let Some(d) = st.doc_mut() {
                        d.channel_mask = None;
                    }
                },
            );
        }
    }
}

/// Whether the Waveform editor plays the open file through its rack
/// (a surround file it plays as it is, so effects there have a Preview).
pub(crate) fn file_hears_rack(st: &State) -> bool {
    st.doc().is_none_or(|d| d.buf.num_channels() <= 2)
}

/// The Waveform editor: an effect picked from the menu, on and heard from
/// the start, in a window of its own and not in the rack. With windows
/// switched off (`show`), the rack is where it can be seen, so it goes
/// there (once: picked again, it is the one there).
fn open_on_file(st: &mut State, id: &str, show: bool) {
    if show {
        crate::rack::open_from_menu(st, id);
        return;
    }
    if st.file_chain.iter().any(|s| s.effect == id) {
        return;
    }
    if st.file_chain.len() >= af2_core::session::CHAIN_SLOTS {
        st.toast(tr("The file's rack is full (16 effects)."));
        return;
    }
    // An empty rack left switched off would keep it from being heard.
    if st.file_chain.is_empty() {
        st.file_rack.bypass = false;
    }
    let slot = crate::rack::slot_as_used(st, id);
    st.file_chain.push(slot);
}

/// In the Multitrack, an effect picked from the Effects menu goes into the
/// selected track's rack (and opens). False when it did not (Waveform, no
/// track, or an effect that cannot run live).
fn add_to_track_rack(st: &mut State, id: Option<String>) -> bool {
    let Some(id) = id else { return false };
    if st.mode != Mode::Multitrack {
        return false;
    }
    let Some(ti) = st.selected_track.and_then(|t| st.session.track_index(t)) else {
        return false;
    };
    if st.session.tracks[ti].chain.len() >= af2_core::session::CHAIN_SLOTS {
        st.toast(tr("This track's rack is full (16 effects)."));
        return true;
    }
    let before = st.session.clone();
    st.session.tracks[ti].chain.push(crate::rack::new_slot(&id));
    let at = st.session.tracks[ti].chain.len() - 1;
    crate::rack::open_window(st, ti as u16, at);
    st.commit_session("Add effect", before);
    true
}

/// The Effects menu's own window: one effect applied to the file.
pub(crate) fn effect_dialog(ctx: &egui::Context, st: &mut State) {
    if !st.effect_dialog {
        return;
    }
    let mut open = true;
    let (key, name) = match &st.fx_pick {
        Some(id) => (id.clone(), crate::fx::name(id)),
        None => (st.effect.id().to_string(), st.effect.name().to_string()),
    };
    // As in a rack window: held to the width its face took last frame.
    let eq = crate::eq_editor::is_eq(&key);
    let fit_id = egui::Id::new(("effect-dialog-fit", &key));
    let fit: f32 = ctx.data(|d| d.get_temp(fit_id)).unwrap_or(360.0);
    let id = egui::Id::new(("af2-popup", "ui.rs", 0));
    let opening = ctx.data(|d| d.get_temp::<u64>(id)).is_none_or(|l| l + 1 < ctx.cumulative_pass_nr());
    let mut window = crate::ui::popup(ctx, id, RichText::new(tr(&name)).strong())
    .id(egui::Id::new((if eq { "effect-dialog-eq" } else { "effect-dialog" }, &key)))
    .open(&mut open)
    .resizable(eq)
    .collapsible(false);
    window = if eq {
        window.default_size(crate::eq_editor::DEFAULT_SIZE)
    } else {
        window.default_width(320.0).max_width(fit.max(200.0))
    };
    if opening && crate::gain_envelope_ui::active(st).is_some() {
        // Low down, clear of the waveform its line is drawn on.
        let r = ctx.screen_rect();
        window = window.current_pos(egui::pos2(r.center().x, r.top() + r.height() * 0.76));
    }
    window.show(ctx, |ui| {
        crate::panels::effects(ui, st);
        if eq {
            crate::eq_editor::settle(ui);
        } else {
            let w = ui.min_rect().width().ceil();
            if (w - fit).abs() > 0.5 {
                ui.ctx().data_mut(|d| d.insert_temp(fit_id, w));
                ui.ctx().request_repaint();
            }
        }
    });
    st.effect_dialog = open;
}

/// A tool button with a drawn icon: Move (a four-way arrow), Razor (a
/// blade over a dashed cut line) and Time Selection (an I-beam).
fn tool_button(
    ui: &mut egui::Ui,
    tool: Tool,
    on: bool,
    th: &crate::theme::Theme,
) -> egui::Response {
    use egui::{pos2, vec2, Stroke};
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 24.0), egui::Sense::click());
    let p = ui.painter_at(rect.expand(1.0));
    let hot = resp.hovered();
    if th.bevel.is_some() {
        p.rect_filled(
            rect,
            0.0,
            if on {
                crate::theme::lerp(th.panel_raised, th.accent, 0.25)
            } else {
                c(th.panel_raised)
            },
        );
        crate::skin::bevel(&p, rect, th, on || resp.is_pointer_button_down_on());
    } else if on || hot {
        p.rect_filled(
            rect,
            3.0,
            if on {
                crate::theme::ca(th.accent, 60)
            } else {
                crate::theme::ca(th.text, 16)
            },
        );
    }
    let col = if on {
        c(th.accent)
    } else if hot {
        c(th.text)
    } else {
        crate::theme::lerp(th.text, th.text_dim, 0.3)
    };
    let s = Stroke::new(1.6_f32, col);
    let m = rect.center();
    match tool {
        Tool::Move => {
            for (dx, dy) in [(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                let tip = m + vec2(dx, dy) * 7.5;
                p.line_segment([m + vec2(dx, dy) * 1.5, tip], s);
                let side = vec2(-dy, dx) * 2.6;
                let back = tip - vec2(dx, dy) * 2.8;
                p.add(egui::Shape::convex_polygon(
                    vec![tip, back + side, back - side],
                    col,
                    Stroke::NONE,
                ));
            }
        }
        Tool::Razor => {
            // The cut: a dashed vertical line.
            let mut y = rect.top() + 3.0;
            while y < rect.bottom() - 3.0 {
                p.line_segment(
                    [pos2(m.x, y), pos2(m.x, (y + 2.5).min(rect.bottom() - 3.0))],
                    Stroke::new(1.0_f32, col),
                );
                y += 4.5;
            }
            // The blade, tilted across it: a slim parallelogram with its
            // sharp edge lit.
            let a = pos2(m.x - 8.0, m.y + 3.0);
            let b = pos2(m.x + 6.0, m.y - 5.0);
            let up = vec2(1.6, 2.8);
            let blade = vec![a, b, b + up, a + up];
            p.add(egui::Shape::convex_polygon(
                blade,
                crate::theme::ca(th.background, 200),
                s,
            ));
            p.line_segment([a, b], Stroke::new(2.0_f32, col));
        }
        Tool::BoxSelect => {
            // A dashed rectangle.
            let r = egui::Rect::from_center_size(m, vec2(17.0, 13.0));
            let thin = Stroke::new(1.4_f32, col);
            let corners = [
                r.left_top(),
                r.right_top(),
                r.right_bottom(),
                r.left_bottom(),
            ];
            for i in 0..4 {
                let (a, b) = (corners[i], corners[(i + 1) % 4]);
                let len = (b - a).length();
                let dir = (b - a) / len;
                let mut d = 0.0;
                while d < len {
                    p.line_segment([a + dir * d, a + dir * (d + 3.0).min(len)], thin);
                    d += 5.0;
                }
            }
        }
        Tool::LassoSelect => {
            // A freeform loop with a tail hanging from it.
            let c0 = m + vec2(1.5, -2.5);
            let pts: Vec<egui::Pos2> = (0..=40)
                .map(|i| {
                    let a = i as f32 / 40.0 * std::f32::consts::TAU;
                    let wob = 1.0 + 0.12 * (a * 3.0).sin();
                    c0 + vec2(a.cos() * 8.0, a.sin() * 5.0) * wob
                })
                .collect();
            p.add(egui::Shape::line(pts, s));
            let tail = [
                c0 + vec2(-5.5, 3.6),
                m + vec2(-6.5, 4.5),
                m + vec2(-4.5, 7.0),
                m + vec2(-7.5, 8.5),
            ];
            p.add(egui::Shape::line(tail.to_vec(), s));
            p.circle_filled(tail[3], 1.5, col);
        }
        Tool::BrushSelect => {
            // A brush: handle, ferrule and a soft tip.
            let dir = vec2(1.0, -1.0).normalized();
            let side = vec2(-dir.y, dir.x);
            let tip = m + vec2(-7.0, 7.0);
            let neck = tip + dir * 6.0;
            let top = m + vec2(8.0, -8.0);
            p.line_segment([neck + dir * 3.0, top], Stroke::new(2.2_f32, col));
            p.add(egui::Shape::convex_polygon(
                vec![
                    neck + side * 2.2,
                    neck + dir * 3.0 + side * 1.6,
                    neck + dir * 3.0 - side * 1.6,
                    neck - side * 2.2,
                ],
                col,
                Stroke::NONE,
            ));
            p.add(egui::Shape::convex_polygon(
                vec![
                    neck + side * 2.4,
                    neck - side * 2.4,
                    tip - side * 0.6 - dir * 0.5,
                    tip + side * 0.8,
                ],
                crate::theme::ca(th.background, 120),
                s,
            ));
        }
        Tool::SpotRepair => {
            // A spot healer: a ring with a centre dot.
            p.circle_stroke(m, 7.5, s);
            p.circle_filled(m, 2.0, col);
            for (dx, dy) in [(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                let d = vec2(dx, dy);
                p.line_segment([m + d * 7.5, m + d * 10.0], Stroke::new(1.2_f32, col));
            }
        }
        _ => {
            // I-beam.
            p.line_segment([pos2(m.x, m.y - 7.0), pos2(m.x, m.y + 7.0)], s);
            for y in [m.y - 7.0, m.y + 7.0] {
                p.line_segment([pos2(m.x - 3.5, y), pos2(m.x + 3.5, y)], s);
            }
        }
    }
    resp
}

/// A popup window that opens dead centre every time it opens (and can be
/// dragged while open). `key` tells one popup from another: a window not
/// drawn last frame has just opened, so it is put back in the middle.
pub fn popup<'a>(
    ctx: &egui::Context,
    key: egui::Id,
    title: impl Into<egui::WidgetText>,
) -> egui::Window<'a> {
    let frame = ctx.cumulative_pass_nr();
    let last: Option<u64> = ctx.data(|d| d.get_temp(key));
    ctx.data_mut(|d| d.insert_temp(key, frame));
    let centre = ctx.screen_rect().center();
    let w = egui::Window::new(title)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(centre);
    if last.is_none_or(|l| l + 1 < frame) {
        w.current_pos(centre)
    } else {
        w
    }
}

/// Every node of the main dock surface, to adjust tab bar scrolls.
fn viewer_dock_nodes(dock: &mut DockState<Tab>) -> impl Iterator<Item = &mut egui_dock::Node<Tab>> {
    dock.main_surface_mut().iter_mut()
}

/// The Harmonics setting, applied at once to the selection there is.
fn set_harmonics(st: &mut State, set: crate::spectral_select::HarmSet) {
    use crate::spectral_select::{HARM_ALL, HARM_OFF};
    // Never none at all: unticking the last one leaves the shape itself.
    let set = if set & HARM_ALL == 0 { HARM_OFF } else { set };
    st.harmonics = set;
    if let Some(d) = st.doc_mut() {
        let ny = d.buf.rate as f64 / 2.0;
        d.spec_sel.set_harmonics(set, ny);
    }
}

/// The toolbar's name for a Harmonics set: "off", "all", "1, 3, 5".
fn harmonics_label(set: crate::spectral_select::HarmSet) -> String {
    use crate::spectral_select::{HARM_ALL, HARM_OFF};
    if set == HARM_OFF {
        return "Harmonics: off".into();
    }
    if set & HARM_ALL == HARM_ALL {
        return "Harmonics: all".into();
    }
    let odd: u64 = (1..64).step_by(2).map(|k| 1u64 << k).sum();
    let even: u64 = (2..64).step_by(2).map(|k| 1u64 << k).sum();
    if set == odd {
        return "Harmonics: odd".into();
    }
    if set == even {
        return "Harmonics: even".into();
    }
    let ks: Vec<String> = (1..=10)
        .filter(|k| set & (1u64 << k) != 0)
        .map(|k| k.to_string())
        .collect();
    let more = if set >> 11 != 0 { ", ..." } else { "" };
    format!("Harmonics: {}{more}", ks.join(", "))
}

/// The spectral selection tools (Waveform editor only) and the brush size.
fn spectral_tools(ui: &mut egui::Ui, st: &mut State) {
    ui.separator();
    let wave = st.mode == Mode::Waveform;
    let th = st.theme.clone();
    for (tool, tip) in [
        (
            Tool::BoxSelect,
            "Box Select: drag a rectangle in the spectrum (Shift adds)",
        ),
        (
            Tool::LassoSelect,
            "Lasso Select: draw around a sound in the spectrum (Shift adds)",
        ),
        (
            Tool::BrushSelect,
            "Brush Select: paint over a sound in the spectrum (Shift adds, Alt erases, the wheel sizes the brush)",
        ),
        (
            Tool::SpotRepair,
            mark("Spot Repair: paint over a sound; it is repaired when you let go, with the Spectral Repair settings (double-click or Alt+click for them)"),
        ),
    ] {
        // The spectrum's tool, lit beside the waveform's own; a click on
        // the lit one turns it off (the spectrum then selects time).
        let on = wave && st.spec_tool() == Some(tool);
        let resp = ui
            .add_enabled_ui(wave, |ui| tool_button(ui, tool, on, &th))
            .inner
            .on_hover_text(tr(tip))
            .on_disabled_hover_text(tr("Spectral tools work in the Waveform editor"));
        // The Spot Healing Brush: a double-click or Alt/Ctrl+click opens
        // Spectral Repair, whose settings it heals with.
        if wave && crate::spectral_repair::tool_button_extra(st, &resp, tool) {
            continue;
        }
        if resp.clicked() {
            if on {
                st.spectral_tool_off();
            } else {
                st.choose_tool(tool);
            }
        }
    }
    // Harmonic selection: each shape also copied to whole multiples of its
    // frequency, whichever of them are ticked.
    {
        use crate::spectral_select::{HARM_ALL, HARM_OFF};
        let label = harmonics_label(st.harmonics);
        ui.add_enabled_ui(wave, |ui| {
            egui::menu::menu_custom_button(
                ui,
                egui::Button::new(RichText::new(label).small()).selected(st.harmonics != HARM_OFF),
                |ui| {
                    ui.label(
                        RichText::new(tr("Copies of each selection at whole multiples of its frequency"))
                            .small()
                            .color(c(th.text_dim)),
                    );
                    let mut set = st.harmonics;
                    for k in 1..=10u32 {
                        let mut on = set & (1u64 << k) != 0;
                        let text = match k {
                            1 => "1  (the shape you draw)".to_string(),
                            2 => "2  (an octave up)".to_string(),
                            k => format!("{k}"),
                        };
                        if ui.checkbox(&mut on, text).changed() {
                            set = if on { set | (1u64 << k) } else { set & !(1u64 << k) };
                        }
                    }
                    ui.separator();
                    let odd: u64 = (1..64).step_by(2).map(|k| 1u64 << k).sum();
                    let even: u64 = (2..64).step_by(2).map(|k| 1u64 << k).sum();
                    ui.horizontal(|ui| {
                        if ui.button(tr("All")).on_hover_text(tr("Every harmonic up to the top of the spectrum")).clicked() {
                            set = HARM_ALL;
                        }
                        if ui.button(tr("Odd")).on_hover_text(tr("1, 3, 5, 7... (as a clarinet's)")).clicked() {
                            set = odd;
                        }
                        if ui.button(tr("Even")).on_hover_text(tr("2, 4, 6, 8... (leaving out the shape itself)")).clicked() {
                            set = even;
                        }
                        if ui.button(tr("Off")).on_hover_text(tr("Just the shape you draw")).clicked() {
                            set = HARM_OFF;
                        }
                    });
                    if set != st.harmonics {
                        set_harmonics(st, set);
                    }
                },
            )
            .response
            .on_hover_text(
                "Harmonic selection: copies of each shape you draw with Box, Lasso or Brush Select, the same size, \
                 moved to 2, 3, 4... times its frequency, to take a sound's overtones with it. Tick the ones you want; \
                 changing them updates the selection there is",
            )
        });
    }
    if wave && matches!(st.spec_tool(), Some(Tool::BrushSelect | Tool::SpotRepair)) {
        ui.add(
            crate::widgets::Slider::new(&mut st.brush_px, 4.0..=120.0)
                .integer()
                .suffix(" px"),
        )
        .on_hover_text(tr("Brush size"));
    }
}

fn toolbar(ui: &mut egui::Ui, st: &mut State) {
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        let fx = st.fx.clone();
        let th = st.theme.clone();
        let cur = if st.mode == Mode::Waveform { 0 } else { 1 };
        match crate::hud::segmented(
            ui,
            "af2-mode",
            &[tr("Waveform"), tr("Multitrack")],
            cur,
            &th,
            &fx,
        ) {
            Some(0) => st.mode = Mode::Waveform,
            Some(1) => st.mode = Mode::Multitrack,
            _ => {}
        }
        ui.add_space(14.0);
        for (tool, tip) in [
            (Tool::Move, mark("Move (V)")),
            (Tool::Razor, mark("Razor (R)")),
            (Tool::TimeSelect, mark("Time Selection (T)")),
        ] {
            if tool_button(ui, tool, st.tool == tool, &th)
                .on_hover_text(tr(tip))
                .clicked()
            {
                st.tool = tool;
            }
        }
        // Box, lasso, brush and spot repair work on an audio file's
        // spectrum: only shown in the Waveform editor.
        if st.mode == Mode::Waveform {
            spectral_tools(ui, st);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            // A theme with its own title shows it in the menu bar instead.
            if th.title_text.is_empty() && th.title_picture.is_empty() {
                crate::hud::wordmark(ui, &th, &fx);
            }
            ui.add_space(18.0);
            // The workspace, chosen from one drop-down in the top right.
            let mut pick = st.workspace;
            let mut reset = false;
            egui::ComboBox::from_id_salt("af2-workspace")
                .selected_text(if crate::retro::on(&th) {
                    RichText::new(tr(st.workspace.name()))
                } else {
                    RichText::new(tr(st.workspace.name()).to_uppercase())
                        .size(11.0)
                        .extra_letter_spacing(1.2)
                        .color(c(th.accent))
                })
                .width(150.0)
                .show_ui(ui, |ui| {
                    for w in crate::workspace::Workspace::ALL {
                        ui.selectable_value(&mut pick, w, tr(w.name()))
                            .on_hover_text(tr(w.about()));
                    }
                    ui.separator();
                    if ui.button(tr("Reset to Saved Layout")).clicked() {
                        reset = true;
                    }
                })
                .response
                .on_hover_text(tr("Workspace"));
            if crate::retro::on(&th) {
                ui.label(tr("Workspace:"));
            } else {
                ui.label(
                    RichText::new(tr("WORKSPACE"))
                        .size(9.5)
                        .extra_letter_spacing(1.5)
                        .color(c(th.text_dim)),
                );
            }
            if pick != st.workspace {
                st.want_workspace = Some(pick);
            }
            if reset {
                st.reset_workspace = true;
            }
        });
    });
}

/// Reads a typed time: `h:mm:ss.mmm`, `m:ss.mmm` or plain seconds.
#[cfg(test)]
pub fn parse_time(text: &str) -> Option<f64> {
    crate::transport::parse_plain(text)
}

/// The hidden theme a phrase opens, if it is one. As in Audiform, only
/// letters are ever hashed, so ordinary times never are.
pub fn theme_for_phrase<'a>(
    themes: &'a [crate::theme::Theme],
    text: &str,
) -> Option<&'a crate::theme::Theme> {
    use sha2::{Digest, Sha256};
    let t = text.trim().to_lowercase();
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let hash: String = Sha256::digest(t.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    themes.iter().find(|th| th.hidden && th.unlock == hash)
}

/// What Enter in the time display does: open a hidden theme for its
/// phrase, or move the playhead to the time typed.
fn enter_time(st: &mut State, text: &str) {
    if let Some(t) = theme_for_phrase(&st.themes, text).cloned() {
        let _ = std::fs::create_dir_all(data_dir());
        let _ = std::fs::write(data_dir().join("theme.txt"), &t.name);
        st.set_theme(t);
        st.toast(tr("Secret Theme found"));
    } else if let Some(t) = st.time_ctx().parse(text) {
        st.jump_to(t);
    }
}

/// The markers of what the editor shows, in time order.
fn marker_times(st: &State) -> Vec<f64> {
    let mut v: Vec<f64> = match st.mode {
        Mode::Waveform => st
            .doc()
            .map(|d| d.markers.iter().map(|m| m.time).collect())
            .unwrap_or_default(),
        Mode::Multitrack => st.session.markers.iter().map(|m| m.time).collect(),
    };
    v.sort_by(|a, b| a.total_cmp(b));
    v
}

/// The Time Display choices (View menu, the ruler's and the clock's
/// right-click menus).
pub fn time_display_items(ui: &mut egui::Ui, st: &mut State) {
    for f in crate::transport::TimeFormat::ALL {
        if ui.radio(st.prefs.time_format == f, tr(f.label())).clicked() {
            st.prefs.time_format = f;
            st.prefs.save();
            ui.close_menu();
        }
    }
}

/// Pause, the Loop / Skip mode and Return to Start on Stop (Multitrack menu).
fn playback_menu_items(ui: &mut egui::Ui, st: &mut State, km: &Keymap, cmd: &mut Option<Cmd>) {
    ui.separator();
    let pause = egui::Button::new(tr("Pause"))
        .selected(st.paused)
        .shortcut_text(km.text(Cmd::Pause));
    if ui
        .add_enabled(st.transport_playing() || st.paused, pause)
        .clicked()
    {
        *cmd = Some(Cmd::Pause);
        ui.close_menu();
    }
    play_mode_items(ui, st, km);
    let stop = egui::Button::new(tr("Stop at End of Selection"))
        .selected(st.prefs.stop_at_sel_end)
        .shortcut_text(km.text(Cmd::StopAtSelectionEnd));
    if ui
        .add(stop)
        .on_hover_text(tr(
            "Normal playback started inside the selection stops at its end",
        ))
        .clicked()
    {
        *cmd = Some(Cmd::StopAtSelectionEnd);
        ui.close_menu();
    }
    let ret = egui::Button::new(tr("Return to Start on Stop"))
        .selected(st.return_on_stop)
        .shortcut_text(km.text(Cmd::ReturnOnStop));
    if ui.add(ret).clicked() {
        *cmd = Some(Cmd::ReturnOnStop);
        ui.close_menu();
    }
}

/// Normal / Loop Playback / Skip Selection, as radio items.
fn play_mode_items(ui: &mut egui::Ui, st: &mut State, km: &Keymap) {
    use crate::transport::PlayMode;
    for m in PlayMode::ALL {
        let key = if m == PlayMode::Loop {
            km.text(Cmd::Loop)
        } else {
            String::new()
        };
        let b = egui::Button::new(tr(m.label()))
            .selected(st.play_mode() == m)
            .shortcut_text(key);
        if ui.add(b).clicked() {
            st.set_play_mode(m);
            ui.close_menu();
        }
    }
}

fn transport(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    ui.horizontal(|ui| {
        // Big timecode, in the chosen time format.
        let fx = st.fx.clone();
        let tc = st.time_ctx();
        let t = tc.format(st.position());
        let caption = if st.is_recording() {
            "REC // TIME"
        } else if st.transport_playing() {
            "PLAY // TIME"
        } else if st.paused {
            "PAUSED // TIME"
        } else {
            "TIME"
        };
        // Click the time to type one; Enter moves the playhead there.
        if let Some(mut text) = st.time_edit.take() {
            let r = ui.add_sized(
                crate::hud::READOUT,
                egui::TextEdit::singleline(&mut text)
                    .font(egui::FontId::monospace(15.0))
                    .text_color(c(th.accent))
                    .vertical_align(egui::Align::Center),
            );
            if !r.has_focus() && !r.lost_focus() {
                r.request_focus();
            }
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if r.lost_focus() || escape {
                if enter {
                    enter_time(st, &text);
                }
            } else {
                st.time_edit = Some(text);
            }
        } else {
            let r = crate::hud::readout(ui, &t, caption, &th, &fx, st.meter)
                .on_hover_text(tr("Click to type a time; right-click for the time display"));
            if r.clicked() {
                st.time_edit = Some(tc.format(st.cursor()));
            }
            r.context_menu(|ui| time_display_items(ui, st));
        }
        // The time display format: click for the next one.
        let f = st.prefs.time_format;
        if ui
            .add_sized(
                egui::vec2(34.0, 26.0),
                egui::Button::new(RichText::new(f.short()).monospace().small()),
            )
            .on_hover_text(tr!(
                "Time Display: {0} (click for the next format)",
                tr(f.label())
            ))
            .clicked()
        {
            st.prefs.time_format = f.next();
            st.prefs.save();
        }
        ui.add_space(6.0);
        // Bars and beats, the tempo and the metronome, all on the one row
        // and as tall as the buttons.
        ui.add_sized(
            egui::vec2(64.0, 26.0),
            egui::Label::new(
                egui::RichText::new(st.session.tempo.format(st.position()))
                    .monospace()
                    .color(c(th.text_dim)),
            ),
        );
        // The tempo and time signature of the stretch the playhead is in.
        // In a glide it shows the tempo there and is edited in the Tempo
        // window instead.
        let seg = st.session.tempo.seg_at_secs(st.position().max(0.0));
        let (mut bpm, glide) = crate::tempo::playhead_bpm(st);
        let r = ui
            .add_enabled_ui(!glide, |ui| {
                ui.add_sized(
                    egui::vec2(78.0, 26.0),
                    egui::DragValue::new(&mut bpm)
                        .range(af2_core::midi::BPM_MIN..=af2_core::midi::BPM_MAX)
                        .speed(0.5)
                        .suffix(" BPM")
                        .max_decimals(if glide { 1 } else { 2 }),
                )
            })
            .inner;
        let r = if glide {
            r.on_disabled_hover_text(crate::tempo::glide_text(st))
        } else {
            r.on_hover_text(tr("Tempo where the playhead is: drag, or double-click to type"))
        };
        if r.drag_started() {
            st.gesture_before = Some(st.session.clone());
        }
        if r.changed() {
            let before = st.session.clone();
            st.session
                .tempo
                .set_values(seg.change, bpm, seg.beats_per_bar, seg.beat_unit);
            st.session_version += 1;
            st.live_metronome();
            if !r.dragged() && st.gesture_before.is_none() {
                st.commit_session("Tempo", before);
            }
        }
        if r.drag_stopped() || (r.lost_focus() && st.gesture_before.is_some()) {
            if let Some(b) = st.gesture_before.take() {
                if b != st.session {
                    st.commit_session("Tempo", b);
                }
            }
        }
        if ui
            .add_sized(
                egui::vec2(36.0, 26.0),
                egui::Button::new(seg.meter_text()).frame(false),
            )
            .on_hover_text(
                tr("Time signature where the playhead is (Multitrack > Tempo and Time Signature...)"),
            )
            .clicked()
        {
            st.tempo_ui.open = true;
        }
        // The metronome is switched on above the track list (it shows as
        // its own row there).
        // The transport sits in the middle of the bar (its width measured
        // last frame), never closer than 14 points to what is left of it.
        let group_id = egui::Id::new("af2-transport-group-w");
        let group_w: f32 = ui.data(|d| d.get_temp(group_id)).unwrap_or(330.0);
        let bar = ui.max_rect();
        let want = bar.center().x - group_w / 2.0;
        ui.add_space((want - ui.cursor().left()).max(14.0));
        let group_start = ui.cursor().left();
        // The transport, in the order and style long-time editors expect:
        // Stop, Play, Pause, previous, Rewind, Fast Forward, next, Record,
        // Loop.
        use crate::hud::{transport_button as tb, Icon};
        let playing = st.transport_playing();
        let rec = st.is_recording();
        if tb(ui, Icon::Stop, tr("Stop (Space)"), false, th.text, &th).clicked() {
            if rec {
                st.stop_recording();
            } else {
                st.stop();
            }
        }
        if tb(ui, Icon::Play, tr("Play (Space)"), playing, th.accent, &th).clicked() && !playing {
            st.play();
        }
        if tb(
            ui,
            Icon::Pause,
            tr("Pause: the playhead and start marker stay; Pause or Play continues"),
            st.paused,
            th.accent,
            &th,
        )
        .clicked()
        {
            st.toggle_pause();
        }
        let marks = marker_times(st);
        if tb(
            ui,
            Icon::ToStart,
            tr("Move Playhead to Previous (marker, or the start)"),
            false,
            th.text,
            &th,
        )
        .clicked()
        {
            let now = st.position();
            let t = marks
                .iter()
                .rev()
                .copied()
                .find(|&m| m < now - 1e-3)
                .unwrap_or(0.0);
            st.jump_to(t);
        }
        // Rewind and Fast Forward: 5 s a click, 1 s with Shift.
        let step = if ui.input(|i| i.modifiers.shift) {
            1.0
        } else {
            5.0
        };
        if tb(
            ui,
            Icon::Rewind,
            tr("Rewind 5 s (1 s with Shift)"),
            false,
            th.text,
            &th,
        )
        .clicked()
        {
            let now = st.position();
            st.jump_to(now - step);
        }
        if tb(
            ui,
            Icon::FastForward,
            tr("Fast Forward 5 s (1 s with Shift)"),
            false,
            th.text,
            &th,
        )
        .clicked()
        {
            let now = st.position();
            st.jump_to(now + step);
        }
        if tb(
            ui,
            Icon::ToEnd,
            tr("Move Playhead to Next (marker, or the end)"),
            false,
            th.text,
            &th,
        )
        .clicked()
        {
            let now = st.position();
            let end = st.program_len();
            let t = marks
                .iter()
                .copied()
                .find(|&m| m > now + 1e-3)
                .unwrap_or(end);
            st.jump_to(t);
        }
        if tb(
            ui,
            Icon::Record,
            tr("Record (Shift+Space)"),
            rec,
            th.accent_alt,
            &th,
        )
        .clicked()
        {
            if rec {
                st.stop_recording();
            } else {
                st.start_recording();
            }
        }
        crate::record_input::default_input(ui, &mut st.rec_inputs);
        // Loop / Skip: one mode, the time selection is the range.
        use crate::transport::PlayMode;
        let mode = st.play_mode();
        let col = if mode == PlayMode::Skip {
            th.accent_alt
        } else {
            th.accent
        };
        let tip = tr!(
            "{0} (click: Normal, Loop, Skip Selection; right-click to pick; Ctrl+L loops)",
            tr(mode.label())
        );
        let r = tb(ui, Icon::Loop, &tip, mode != PlayMode::Normal, col, &th);
        if r.clicked() {
            st.set_play_mode(mode.next());
        }
        r.context_menu(|ui| {
            for m in PlayMode::ALL {
                if ui.radio(st.play_mode() == m, tr(m.label())).clicked() {
                    st.set_play_mode(m);
                    ui.close_menu();
                }
            }
        });
        let measured = ui.cursor().left() - group_start;
        if (measured - group_w).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(group_id, measured));
            ui.ctx().request_repaint();
        }
        // A surround file: how it is heard (also Settings > Playback and Recording).
        if st.mode == Mode::Waveform {
            surround_button(ui, st);
        }
        // The computer keyboard plays a MIDI track: its note keys are not
        // shortcuts now.
        if let Some(name) = st.session_keys_name() {
            ui.add_space(10.0);
            ui.label(
                RichText::new(tr!("Keys play {0}", name))
                    .small()
                    .color(c(th.text_dim)),
            )
            .on_hover_text(
                tr("The letter and number keys play this MIDI track's instrument, as in the Piano Roll \
                 (Z is middle C; Page Down and Page Up change the octave), so their shortcuts are off. \
                 Click empty space or another clip to give them back."),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Drawn right to left, so they read left to right: taller and
            // shorter tracks (Multitrack), amplitude in and out, time in
            // and out, Zoom Out Full, Zoom to Selection.
            let multitrack = st.mode == Mode::Multitrack;
            for (z, tip) in [
                (ZoomGlyph::Selection, mark("Zoom to Selection")),
                (ZoomGlyph::Full, mark("Zoom Out Full (|)")),
                (ZoomGlyph::TimeOut, mark("Zoom Out (-)")),
                (ZoomGlyph::TimeIn, mark("Zoom In (=)")),
                (ZoomGlyph::AmpOut, mark("Amplitude Out (display only)")),
                (ZoomGlyph::AmpIn, mark("Amplitude In (display only)")),
                (ZoomGlyph::TracksOut, mark("Shorter Tracks (Alt+-)")),
                (ZoomGlyph::TracksIn, mark("Taller Tracks (Alt+=)")),
            ] {
                if matches!(z, ZoomGlyph::TracksIn | ZoomGlyph::TracksOut) && !multitrack {
                    continue;
                }
                let r = ui
                    .add(egui::Button::new("").min_size(egui::vec2(28.0, 22.0)))
                    .on_hover_text(tr(tip));
                let col = ui.style().interact(&r).fg_stroke.color;
                zoom_glyph(ui.painter(), r.rect.center(), z, col);
                if r.clicked() {
                    match z {
                        ZoomGlyph::Full => zoom_out_full(st),
                        ZoomGlyph::Selection => zoom_selection(st),
                        ZoomGlyph::TimeOut => zoom(st, 2.0),
                        ZoomGlyph::TimeIn => zoom(st, 0.5),
                        ZoomGlyph::AmpOut => zoom_amp(st, -1.0),
                        ZoomGlyph::AmpIn => zoom_amp(st, 1.0),
                        ZoomGlyph::TracksOut => zoom_tracks(st, 1.0 / crate::zoom::TRACK_KEY_STEP),
                        ZoomGlyph::TracksIn => zoom_tracks(st, crate::zoom::TRACK_KEY_STEP),
                    }
                }
            }
        });
    });
}

/// The transport's zoom buttons.
#[derive(Clone, Copy, PartialEq)]
enum ZoomGlyph {
    AmpIn,
    AmpOut,
    TimeIn,
    TimeOut,
    Full,
    Selection,
    TracksIn,
    TracksOut,
}

/// A zoom button's picture, about 22 x 16 around `c`: a magnifier (with +
/// or − in it), and beside or over it what it zooms: an up-down arrow for
/// the amplitude, a left-right one for time, corners for the whole, braces
/// for the selection, lanes for the track heights.
fn zoom_glyph(p: &egui::Painter, c: egui::Pos2, z: ZoomGlyph, col: egui::Color32) {
    use egui::{pos2, vec2, Stroke};
    let thin = Stroke::new(1.3_f32, col);
    let arrow = |a: egui::Pos2, b: egui::Pos2| {
        p.line_segment([a, b], thin);
        let d = (b - a).normalized() * 3.0;
        let n = vec2(-d.y, d.x);
        for (tip, back) in [(b, -d), (a, d)] {
            p.line_segment([tip, tip + back + n], thin);
            p.line_segment([tip, tip + back - n], thin);
        }
    };
    // Where the lens sits, and what is in it.
    let (lens, sign) = match z {
        ZoomGlyph::AmpIn | ZoomGlyph::TracksIn => (c + vec2(3.0, 0.0), Some(true)),
        ZoomGlyph::AmpOut | ZoomGlyph::TracksOut => (c + vec2(3.0, 0.0), Some(false)),
        ZoomGlyph::TimeIn => (c + vec2(0.0, 3.0), Some(true)),
        ZoomGlyph::TimeOut => (c + vec2(0.0, 3.0), Some(false)),
        ZoomGlyph::Full | ZoomGlyph::Selection => (c + vec2(0.0, 0.0), None),
    };
    let r = 4.2;
    p.circle_stroke(lens, r, thin);
    let h0 = lens + vec2(r, r) * std::f32::consts::FRAC_1_SQRT_2;
    p.line_segment([h0, h0 + vec2(3.2, 3.2)], Stroke::new(2.0_f32, col));
    if let Some(plus) = sign {
        p.line_segment([lens - vec2(2.2, 0.0), lens + vec2(2.2, 0.0)], thin);
        if plus {
            p.line_segment([lens - vec2(0.0, 2.2), lens + vec2(0.0, 2.2)], thin);
        }
    }
    match z {
        ZoomGlyph::AmpIn | ZoomGlyph::AmpOut => arrow(c + vec2(-7.0, -7.0), c + vec2(-7.0, 7.0)),
        ZoomGlyph::TimeIn | ZoomGlyph::TimeOut => arrow(c + vec2(-8.0, -6.5), c + vec2(8.0, -6.5)),
        ZoomGlyph::TracksIn | ZoomGlyph::TracksOut => {
            for y in [-5.0, 0.0, 5.0] {
                p.line_segment([c + vec2(-10.0, y), c + vec2(-4.0, y)], thin);
            }
        }
        ZoomGlyph::Full => {
            // Four corners pointing out.
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let k = c + vec2(10.0 * sx, 7.0 * sy);
                p.line_segment([k, k - vec2(3.5 * sx, 0.0)], thin);
                p.line_segment([k, k - vec2(0.0, 3.5 * sy)], thin);
            }
        }
        ZoomGlyph::Selection => {
            // Braces either side: tips toward the lens, points away.
            for sx in [-1.0f32, 1.0] {
                let x = c.x + 10.0 * sx;
                let (tip, point) = (x - 2.0 * sx, x + 1.5 * sx);
                let pts = vec![
                    pos2(tip, c.y - 7.0),
                    pos2(x, c.y - 5.0),
                    pos2(x, c.y - 1.5),
                    pos2(point, c.y),
                    pos2(x, c.y + 1.5),
                    pos2(x, c.y + 5.0),
                    pos2(tip, c.y + 7.0),
                ];
                p.add(egui::Shape::line(pts, thin));
            }
        }
    }
}

/// The playback mode of a file of more than two channels, on the
/// transport: a menu of the modes, Auto showing what it chose.
fn surround_button(ui: &mut egui::Ui, st: &mut State) {
    use crate::settings::SurroundMode;
    use af2_engine::SurroundPlay;
    let Some(n) = st.doc().map(|d| d.buf.num_channels()).filter(|n| *n > 2) else {
        return;
    };
    let fits = st.surround_direct_fits();
    let now = st.surround_play();
    let heard = match now {
        SurroundPlay::Fold => "Stereo fold",
        SurroundPlay::Headphones => "Headphones",
        SurroundPlay::Speakers => "Speakers",
        SurroundPlay::Direct if fits => "Direct outs",
        SurroundPlay::Direct => "Direct (folded)",
    };
    let mode = st.prefs.surround_play;
    let text = if mode == SurroundMode::Auto {
        format!("{n} ch · Auto: {heard}")
    } else {
        format!("{n} ch · {heard}")
    };
    ui.add_space(10.0);
    let r = ui
        .menu_button(RichText::new(text).small(), |ui| {
            for m in SurroundMode::ALL {
                let tip = if m == SurroundMode::Direct && !fits {
                    "Needs Settings > Channel Routing's speaker outputs on, and a device with                      enough outputs; until then it plays folded to stereo"
                } else {
                    m.describe()
                };
                if ui
                    .radio(st.prefs.surround_play == m, m.label())
                    .on_hover_text(tip)
                    .clicked()
                {
                    st.prefs.surround_play = m;
                    st.prefs.save();
                    ui.close_menu();
                }
            }
        })
        .response;
    r.on_hover_text(format!(
        "How this {n}-channel file plays: {} (Settings > Playback and Recording)",
        mode.describe()
    ));
}

/// A panel's caption under the `win95` chrome: its shown tab's title, with
/// the file or session name for the editor.
fn caption_title(st: &State, tab: Tab) -> String {
    if tab != Tab::Editor {
        return tab.title().to_string();
    }
    let name = match st.mode {
        Mode::Waveform => st
            .doc()
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "(Untitled)".into()),
        Mode::Multitrack => st.session.name.clone(),
    };
    format!("{name} - {}", tab.title())
}

/// Where a click on a message's button waits for [`toast_clicked`].
fn toast_click_id() -> egui::Id {
    egui::Id::new("af2-toast-action")
}

/// Does what the clicked message's button says.
fn toast_clicked(ctx: &egui::Context, st: &mut State) {
    if ctx.data_mut(|d| d.remove_temp::<bool>(toast_click_id())).is_some() {
        st.toasts.retain(|t| t.action.is_none());
        crate::surround::turn_on(st);
    }
}

fn status(ui: &mut egui::Ui, st: &State) {
    ui.horizontal(|ui| {
        let th = &st.theme;
        // The dim words: the theme's dim colour where it reads on the bar
        // (its background, or under a bar picture its raised panel), else
        // its text.
        let dim = c(crate::theme::readable(
            &[crate::dropouts::bar_ground(th)],
            &[th.text_dim, th.text],
            crate::theme::READ_TEXT,
        ));
        if let Some(t) = st.toasts.last() {
            let col = if t.error {
                c(crate::dropouts::bar_warning(th))
            } else {
                c(th.text)
            };
            ui.label(RichText::new(&t.text).color(col));
            if let Some(p) = &t.reveal {
                if ui
                    .small_button(tr("Show File"))
                    .on_hover_text(tr("Show it in the file manager"))
                    .clicked()
                {
                    crate::sessions::reveal(p);
                }
            }
            if let Some(crate::state::ToastAction::TurnOn3d) = t.action {
                let b = ui.small_button(tr("Turn On 3D Space")).on_hover_text(tr(
                    "Each channel of the clip plays from its own speaker instead",
                ));
                if b.clicked() {
                    ui.data_mut(|d| d.insert_temp(toast_click_id(), true));
                }
            }
        } else if let Some(p) = crate::spectral_select::progress(st) {
            ui.spinner();
            ui.label(format!("Spectral edit {:.0}%", p * 100.0));
        } else if !st.loading().is_empty() {
            ui.spinner();
            ui.label(format!("Opening {}", st.loading().join(", ")));
        } else if let Some(e) = &st.engine_error {
            ui.label(RichText::new(e).color(c(crate::dropouts::bar_warning(th))));
        } else {
            ui.label(RichText::new(tr("Ready")).color(dim));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            crate::skin::status_line(ui, th);
            if let Some(e) = &st.engine {
                ui.label(RichText::new(tr!("Out: {0} @ {1} Hz", e.device, e.rate)).color(dim));
            }
            ui.separator();
            match st.mode {
                Mode::Waveform => {
                    if let Some(d) = st.doc() {
                        let ch = match d.buf.num_channels() {
                            1 => tr("Mono").to_string(),
                            2 => tr("Stereo").to_string(),
                            6 => "5.1".to_string(),
                            8 => "7.1".to_string(),
                            n => tr!("{0} ch", n),
                        };
                        let mb = (d.buf.frames() * d.buf.num_channels() * 4) as f64 / 1_048_576.0;
                        ui.label(
                            RichText::new(tr!(
                                "{0} Hz • 32-bit float • {1} • {2} • {3} MB",
                                d.buf.rate,
                                ch,
                                format_time(d.duration()),
                                format!("{mb:.1}")
                            ))
                            .color(dim),
                        );
                    }
                }
                Mode::Multitrack => {
                    ui.label(
                        RichText::new(tr!(
                            "{0} Hz session • {1} tracks • {2}",
                            st.session.rate,
                            st.session.tracks.len(),
                            format_time(st.session.duration())
                        ))
                        .color(dim),
                    );
                }
            }
            // Dropped sound, for a few seconds after it happens: left of
            // the file or session info.
            if let Some((list, left)) = st.dropouts.showing(std::time::Instant::now()) {
                ui.separator();
                let tip = list
                    .iter()
                    .map(|(c, n)| format!("{} ({n})", tr(c.meaning())))
                    .collect::<Vec<_>>()
                    .join(
                        "

",
                    );
                ui.label(
                    RichText::new(crate::dropouts::label(&list))
                        .color(c(crate::dropouts::bar_warning(th)))
                        .strong(),
                )
                .on_hover_text(format!(
                    "{}

{tip}",
                    tr("Sound dropped just now:")
                ));
                ui.ctx().request_repaint_after(left);
            }
        });
    });
}

fn about_window(ctx: &egui::Context, st: &mut State) {
    let mut open = st.show_about;
    crate::ui::popup(ctx, egui::Id::new(("af2-popup", "ui.rs", 2)), tr("About AudiForm 2")).id(egui::Id::new("af2-about")).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(120.0, 120.0), egui::Sense::hover());
        crate::hud::logo_mark(ui.painter(), r, &st.theme, &st.fx, 1.0);
        ui.label(RichText::new("AUDIFORM 2").size(28.0).strong().extra_letter_spacing(6.0).color(c(st.theme.accent)));
        ui.label(tr!("Version {0}", env!("CARGO_PKG_VERSION")));
        ui.hyperlink_to(tr("Report a problem (GitHub Issues)"), "https://github.com/AudiFormer/AudiForm2/issues");
        ui.label(tr("A fast, themeable audio editor written entirely in Rust."));
        ui.label(tr("Free software under the GNU General Public License, version 3 or later (see LICENSE and COPYING). The DTS decoder (af2-dts) is LGPL-2.1-or-later, ported from FFmpeg."));
        ui.label(tr("The sequel to Audiform, by the same project lead."));
        if let Some(credit) = af2_engine::ASIO_CREDIT {
            ui.label(credit);
        }
    });
    st.show_about = open;
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.window.flush();
        crate::wayland_dnd::stop();
        crate::ai_results::clear();
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        crate::plugins::remember_window(frame);
        crate::pace_gpu(frame);
        self.update_ui(ctx);
    }
}

impl App {
    /// One frame of the whole window (everything `update` does but note
    /// the native window for plug-ins): headless tests run this too.
    pub(crate) fn update_ui(&mut self, ctx: &egui::Context) {
        ui_scale(ctx, &mut self.st.prefs);
        self.st.tool_for_mode();
        // Without vsync, frames are capped at 240 a second so steady
        // animation does not run the graphics card flat out.
        if self.st.prefs.low_latency {
            const MIN: std::time::Duration = std::time::Duration::from_micros(4_166);
            if let Some(t) = self.frame_started {
                let e = t.elapsed();
                if e < MIN {
                    std::thread::sleep(MIN - e);
                }
            }
            self.frame_started = Some(std::time::Instant::now());
        }
        crate::selfshot::tick(ctx, ctx.input(|i| i.time));
        let pt = std::time::Instant::now();
        crate::plugins::tick(&mut self.st);
        crate::instruments::tick(&mut self.st);
        if std::env::var_os("AF2_TRACE").is_some() {
            eprintln!("plugins tick {:.1} ms", pt.elapsed().as_secs_f64() * 1e3);
        }
        // For documentation shots: AF2_SHOW_TAB=Inspector (etc.) opens that
        // panel once at start.
        if !self.shown_env_tab {
            self.shown_env_tab = true;
            // AF2_OPEN=new-file | new-session | multitrack | favorites | shortcuts | generate-noise |
            // generate-tones | overlap-demo | archive | spatialize | fx:<effect id>[?key=value&...] |
            // master-fx:<effect id>, for shots. AF2_FX_SET=key=value,... sets
            // the opened effect's controls (by key; `session_tempo` sets the
            // session's tempo); AF2_OPEN_DATA sets the slot's data (such as
            // an impulse response's file as JSON).
            match std::env::var("AF2_OPEN").as_deref() {
                Ok("new-file") => crate::new_dialogs::open_new_file(&mut self.st),
                Ok("new-session") => crate::new_dialogs::open_new_session(&mut self.st, None),
                Ok("multitrack") => self.st.mode = Mode::Multitrack,
                Ok("favorites") => self.show_tab(Tab::Favorites),
                Ok("shortcuts") => self.shortcuts.open = true,
                Ok("overlap-demo") => crate::overlap::demo(&mut self.st),
                Ok(v) if v.starts_with("video:") => {
                    // A session with this video dropped on its first track,
                    // and the Video panel in front, for shots.
                    let path = std::path::PathBuf::from(&v["video:".len()..]);
                    self.st.new_session(None);
                    self.st.mode = Mode::Multitrack;
                    if let Some(t) = self.st.session.tracks.first().map(|t| t.id) {
                        self.st.load_file(path, Some((t, 0.0)));
                    }
                    self.show_tab(Tab::Video);
                }
                Ok("session-clip") => {
                    // The first clip as a session clip, for shots.
                    crate::overlap::demo(&mut self.st);
                    if let Some(c) = self
                        .st
                        .session
                        .tracks
                        .iter()
                        .flat_map(|t| t.clips.first())
                        .next()
                    {
                        let m = c.media;
                        self.st.session.linked.insert(
                            m,
                            af2_core::session::LinkedSession {
                                path: "Overdub base.audfrm".into(),
                                stamp: String::new(),
                            },
                        );
                    }
                }
                Ok("archive") => {
                    crate::overlap::demo(&mut self.st);
                    self.st.archive.open = true;
                }
                Ok(v) if v.starts_with("instrument-menu") => {
                    crate::instruments::shot(&mut self.st, v)
                }
                Ok("generate-noise") => self.st.generate.noise_open = true,
                Ok("spatialize") => self.st.spatialize.open = true,
                // spatialize:<layout>: the open file made into that layout.
                Ok(v) if v.starts_with("spatialize:") => {
                    if let Some(l) = af2_core::space::SpaceLayout::from_label(&v[11..]) {
                        self.st.spatialize.layout = l;
                        self.st.spatialize.apply_when_open = true;
                    }
                }
                Ok("generate-tones") => self.st.generate.tones_open = true,
                // synth: the built-in synth's window on the first MIDI
                // track (one is added when there is none);
                // AF2_SYNTH_MODEL=<model name> picks its model.
                // piano: a MIDI clip with a few notes open in the Piano
                // Roll, the metronome on (for shots of both rulers).
                Ok("piano") => {
                    self.st.mode = Mode::Multitrack;
                    self.st.session.tempo.metronome = true;
                    let t = self.st.add_track_kind(af2_core::TrackKind::Midi);
                    crate::pianoroll::new_clip(&mut self.st, t, 0.0);
                    self.st.selected_track = Some(t);
                    self.st.rack_tab = crate::rack::RackTab::Track;
                    if let Some((ti, ci)) = self
                        .st
                        .piano_clip
                        .and_then(|id| self.st.session.find_midi(id))
                    {
                        let notes = &mut self.st.session.tracks[ti].midi[ci].notes;
                        for (k, p) in [60u8, 64, 67, 72, 67, 64, 62, 65].into_iter().enumerate() {
                            notes.push(af2_core::midi::MidiNote {
                                pitch: p,
                                start: k as f64,
                                length: 0.9,
                                velocity: 100,
                                channel: 0,
                                pan: 0.0,
                                cents: 0.0,
                            });
                        }
                    }
                    if std::env::var_os("AF2_SHOW_TAB").is_none() {
                        self.show_tab(Tab::PianoRoll);
                    } else {
                        self.st.piano_clip = None;
                    }
                    self.st.session_dirty = false;
                }
                // Shots of the session's Save As and of the close prompt.
                Ok("session-save") => {
                    self.st.mode = Mode::Multitrack;
                    crate::session_save::open(&mut self.st);
                }
                // A shot of Save Audio As set to MP3.
                Ok("save-as-mp3") => {
                    let id = self.st.add_doc(
                        "Tone".into(),
                        None,
                        af2_core::AudioBuffer::new(48_000, 2, 48_000 * 5),
                    );
                    self.st.current = Some(id);
                    crate::export::open_save_as(&mut self.st);
                    crate::export::shot_format(&mut self.st, af2_io::export::Container::Mp3);
                }
                Ok("quit-ask") => {
                    let id = self.st.add_doc(
                        "Untitled 2".into(),
                        None,
                        af2_core::AudioBuffer::new(48_000, 2, 48_000),
                    );
                    self.st.current = Some(id);
                    if let Some(d) = self.st.docs.iter_mut().find(|d| d.id == id) {
                        d.dirty = true;
                    }
                    self.st.session_dirty = true;
                    self.st.session.name = "Mix Session".into();
                    let t = self.st.add_track_kind(af2_core::TrackKind::Audio);
                    let _ = t;
                    self.quit = crate::quit_flow::QuitFlow::start(&self.st);
                }
                Ok("synth") => {
                    self.st.mode = Mode::Multitrack;
                    let id = match self
                        .st
                        .session
                        .tracks
                        .iter()
                        .find(|t| t.kind == af2_core::TrackKind::Midi)
                    {
                        Some(t) => t.id,
                        None => self.st.add_track_kind(af2_core::TrackKind::Midi),
                    };
                    if let Ok(m) = std::env::var("AF2_SYNTH_MODEL") {
                        if let Some(m) = af2_core::synth_model::SynthModel::ALL
                            .into_iter()
                            .find(|x| x.name().eq_ignore_ascii_case(m.trim()))
                        {
                            if let Some(t) = self.st.session.track_mut(id) {
                                t.instrument = m.preset();
                            }
                        }
                    }
                    self.st.synth_editor = Some(id);
                    // A shot's own setup: nothing to ask about on quit.
                    self.st.session_dirty = false;
                }
                // fx:<effect id>: that effect in the file's rack, open.
                Ok(v) if v.starts_with("fx:") => {
                    let (id, rest) = v[3..].split_once('?').unwrap_or((&v[3..], ""));
                    let mut slot = shot_slot(&mut self.st, id);
                    let carry: Vec<(String, f64)> = rest
                        .split('&')
                        .filter_map(|kv| {
                            let (k, x) = kv.split_once('=')?;
                            Some((k.to_string(), x.parse().ok()?))
                        })
                        .collect();
                    if !carry.is_empty() {
                        slot.values = crate::fx_windows::values_for(id, &carry);
                    }
                    if let Some(d) = std::env::var("AF2_OPEN_DATA")
                        .ok()
                        .filter(|d| !d.is_empty())
                    {
                        slot.data = Some(d);
                    }
                    self.st.file_chain.push(slot);
                    let at = self.st.file_chain.len() - 1;
                    crate::rack::open_window(&mut self.st, crate::rack::FILE, at);
                }
                // master-fx:<effect id>: in the Multitrack's master rack.
                Ok(v) if v.starts_with("master-fx:") => {
                    self.st.mode = Mode::Multitrack;
                    let slot = shot_slot(&mut self.st, &v[10..]);
                    self.st.session.master_chain.push(slot);
                    let at = self.st.session.master_chain.len() - 1;
                    crate::rack::open_window(&mut self.st, af2_engine::MASTER, at);
                }
                _ => {}
            }
            if let Ok(name) = std::env::var("AF2_SHOW_TAB") {
                if let Some(t) = Tab::ALL
                    .iter()
                    .find(|t| format!("{t:?}").eq_ignore_ascii_case(name.trim()))
                {
                    self.show_tab(*t);
                }
            }
        }
        shot_setup(&mut self.st);
        // For shots: AF2_SELECT_CLIP=n selects the session's nth clip (from
        // 1, across tracks) once there is one; a stretched one when n is 0.
        if let Ok(v) = std::env::var("AF2_SELECT_CLIP") {
            if self.st.selected_clip.is_none() {
                let n: usize = v.trim().parse().unwrap_or(1);
                let all: Vec<&af2_core::Clip> = self
                    .st
                    .session
                    .tracks
                    .iter()
                    .flat_map(|t| &t.clips)
                    .collect();
                let pick = if n == 0 {
                    all.iter().find(|c| c.props.stretch.is_on()).copied()
                } else {
                    all.get(n - 1).copied()
                };
                if let Some(c) = pick {
                    self.st.selected_clip = Some(c.id);
                }
            }
        }
        // For shots: AF2_SELECT=a,b selects a..b seconds in the open file
        // (until it is set by hand).
        if let Ok(v) = std::env::var("AF2_SELECT") {
            if let Some((a, b)) = v
                .split_once(',')
                .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
            {
                if let Some(d) = self.st.doc_mut().filter(|d| d.sel.is_none()) {
                    d.sel = Some((a, b));
                }
            }
        }
        let __t0 = std::time::Instant::now();
        struct TraceGuard(std::time::Instant, egui::Rect);
        impl Drop for TraceGuard {
            fn drop(&mut self) {
                if std::env::var_os("AF2_TRACE").is_some() {
                    eprintln!(
                        "frame {:?} {:.2} ms",
                        self.1,
                        self.0.elapsed().as_secs_f64() * 1000.0
                    );
                }
            }
        }
        let _trace = TraceGuard(__t0, ctx.screen_rect());
        // The System theme follows the desktop's colours as they change
        // (read on a background thread; only a finished reading lands here).
        if crate::theme::is_system(&self.st.theme_base) {
            crate::system_look::watch(ctx);
            if let Some(c) = crate::system_look::take_change() {
                let t = crate::theme::Theme::system_from(&c);
                if let Some(e) = self
                    .st
                    .themes
                    .iter_mut()
                    .find(|e| crate::theme::is_system(e))
                {
                    *e = t.clone();
                }
                self.st.show_theme(t);
            }
        }
        if self.st.theme_changed {
            lay_colors(&mut self.st);
            self.st.theme.apply(ctx);
            crate::app_icon::apply(ctx, &self.st.theme);
            self.st.theme_changed = false;
        }
        // A live theme: day or night (or between) by the clock. It moves
        // on between gestures, never while a button is held or something
        // is dragged (a drag from the Files panel, a lane point, a clip):
        // the restyle waits for the release.
        let gesture = ctx.input(|i| i.pointer.any_down())
            || ctx.dragged_id().is_some()
            || egui::DragAndDrop::has_any_payload(ctx);
        if !gesture {
            let themes = std::mem::take(&mut self.st.themes);
            self.live.place = self.st.prefs.live_place;
            // Mall Pastel '95 Night is now Mall Pastel '95's Night phase.
            let night = crate::theme::Theme::mall_pastel_95_night().name;
            if self.st.theme_base.name == night && self.st.theme.name == night {
                if let Some(day) = themes
                    .iter()
                    .find(|t| crate::mall_life::takes_phase(&t.name))
                {
                    self.st.prefs.mall_phase = "night".into();
                    self.st.prefs.save();
                    let day = day.clone();
                    let _ = std::fs::write(data_dir().join("theme.txt"), &day.name);
                    self.st.set_theme(day);
                }
            }
            self.live.phase = crate::mall_life::phase_elevation(&self.st.prefs.mall_phase);
            if self.live.step(&mut self.st.theme, &themes) {
                self.st.theme.apply(ctx);
            }
            self.st.themes = themes;
        }
        crate::app_icon::frame();
        crate::linux_desktop::frame(ctx, &self.st);
        crate::wayland_dnd::frame(ctx);
        // No files dragged over the window (any more): stop reading them.
        if ctx.input(|i| i.raw.hovered_files.is_empty()) {
            self.st.sessions.drag_peek.stop();
        }
        let dropped: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            // Files from the file manager: the Multitrack takes them if
            // they landed on its lanes (where the pointer and Alt are read
            // from the system: the window heard neither during the drag);
            // anywhere else they open.
            let ppp = ctx.pixels_per_point();
            let pos = crate::hwcursor::system_pointer()
                .map(|(x, y)| egui::pos2(x / ppp, y / ppp))
                .or(ctx.input(|i| i.pointer.hover_pos()));
            let alt = crate::hwcursor::alt_down() || ctx.input(|i| i.modifiers.alt);
            if std::env::var_os("AF2_TRACE").is_some() {
                eprintln!("drop: {dropped:?} at {pos:?}");
            }
            self.st.sessions.os_drop = Some(crate::sessions::OsDrop {
                paths: dropped,
                pos,
                alt,
            });
        }
        // Closing: with unsaved files or sessions, ask about each first
        // (crate::quit_flow); the window closes once that is done.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit_ok {
            if self.quit.is_none() {
                match crate::quit_flow::QuitFlow::start(&self.st) {
                    Some(flow) => {
                        self.quit = Some(flow);
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    }
                    None => {
                        crate::record_input::before_exit(&mut self.st);
                        crate::sessions::clean_exit();
                        self.quit_ok = true;
                    }
                }
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        let tick_t = std::time::Instant::now();
        self.st.tick();
        if std::env::var_os("AF2_TRACE").is_some() {
            eprintln!("tick total {:.1} ms", tick_t.elapsed().as_secs_f64() * 1e3);
        }
        self.window.tick(ctx);
        self.editor_on_open();
        self.keys(ctx);
        // The Piano Roll says again this frame whether the pointer is on it
        // and whether it has the keys.
        self.st.piano_hover = false;
        self.st.piano_typing = false;
        // How fast frames really arrive (CPU and GPU together). In Auto, a
        // device that keeps missing the HUD's pace gets the lighter look.
        let now = ctx.input(|i| i.time);
        let gap = (now - self.last_frame).clamp(0.0, 1.0) as f32;
        self.last_frame = now;
        let busy_ms = self.frame_cpu_ms;
        let animating = (self.st.theme.motion > 0.0
            || self.st.theme.wind > 0.0
            || self.st.theme.neon_life > 0.0
            || self.st.theme.confetti > 0.0
            || self.st.theme.fountain > 0.0)
            && self.st.prefs.theme_motion
            && self.st.visuals_mode != 2;
        if animating && gap < 0.5 {
            self.pace = self.pace * 0.97 + gap.max(busy_ms / 1000.0) * 0.03;
            self.paced_frames += 1;
        }
        if self.st.visuals_mode == 0
            && !self.st.visuals_lite
            && self.paced_frames > 120
            // Slow next to the frame rate asked for (a low one is no sign
            // of a slow device).
            && self.pace
                > 0.055_f32.max(
                    1.25 * anim_gap(self.st.prefs.anim_fps, self.st.prefs.low_latency)
                        .as_secs_f32(),
                )
        {
            self.st.visuals_lite = true;
            self.st.toast(tr(
                "Visual effects reduced for this device (View > Visual Effects)",
            ));
        }
        let lite = self.st.visuals_mode == 2 || (self.st.visuals_mode == 0 && self.st.visuals_lite);
        let mut th = self.st.theme.clone();
        if lite {
            th.grid_strength = 0.0;
            th.scanlines = 0.0;
            th.motion = 0.0;
            th.caustics = 0.0;
            th.wind = 0.0;
            th.neon_life = 0.0;
            th.confetti = 0.0;
            th.fountain = 0.0;
            th.glow = th.glow.min(0.6);
        }
        // The splash keeps its animation whatever the backdrop does; with
        // splashes off, there is none.
        let mut th_splash = th.clone();
        if !self.st.prefs.splashes {
            th_splash.intro = false;
        }
        if !self.st.prefs.theme_motion {
            th.motion = 0.0;
            th.wind = 0.0;
            th.neon_life = 0.0;
            th.confetti = 0.0;
            th.fountain = 0.0;
        }
        crate::widgets::set_theme(ctx, &th);
        let peak = self.st.meter.0.max(self.st.meter.1);
        self.st.fx.update(ctx, &th, peak);
        let fx = self.st.fx.clone();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("af2-fx"), fx.clone()));
        let screen = ctx.screen_rect();
        // The living backdrop, then last frame's cards as glass on top of it.
        {
            let bg = ctx.layer_painter(egui::LayerId::background());
            crate::hud::backdrop(&bg, screen, &th, &fx);
            for r in &self.cards {
                crate::hud::glass(&bg, *r, &th);
                // Tab strips on the theme's marble.
                let strip = egui::Rect::from_min_max(r.min, egui::pos2(r.right(), r.top() + 26.0));
                crate::skin::bar(&bg, strip, &th);
            }
        }
        let retro = crate::retro::on(&th);
        let frame = |fill: [u8; 3]| {
            egui::Frame::none()
                .fill(if retro {
                    c(th.panel)
                } else {
                    crate::theme::ca(fill, (th.glass * 200.0) as u8)
                })
                .inner_margin(egui::Margin::symmetric(6.0, 4.0))
        };

        // The theme's columns run the full height, so they come first
        // (or, for a theme whose bars span the window, after the bars).
        if !th.bars_full_width {
            crate::skin::columns(ctx, &th);
        }
        if th.checker.is_some() {
            egui::TopBottomPanel::top("skin-checker")
                .exact_height(crate::skin::checker_height(&th))
                .show_separator_line(false)
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    crate::skin::checker(ui.painter(), ui.max_rect(), &th)
                });
        }
        let under = egui::vec2(6.0, 4.0);
        egui::TopBottomPanel::top("menu")
            .frame(frame(th.background))
            .show(ctx, |ui| {
                crate::skin::bar(ui.painter(), ui.max_rect().expand2(under), &th);
                ui.horizontal(|ui| {
                    crate::skin::title(ui, &th);
                    menus(self, ui);
                });
            });
        if !th.columns.is_empty() {
            egui::TopBottomPanel::top("skin-meander")
                .exact_height(crate::skin::band_height(&th))
                .show_separator_line(false)
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    crate::skin::meander(ui.painter(), ui.max_rect(), &th)
                });
        }
        egui::TopBottomPanel::top("tools")
            .frame(frame(th.background))
            .show(ctx, |ui| {
                crate::skin::bar(ui.painter(), ui.max_rect().expand2(under), &th);
                if retro {
                    // A raised tool bar under an etched line.
                    crate::retro::panel(
                        ui.painter(),
                        ui.max_rect().expand2(under),
                        None,
                        crate::retro::Edge::ThinRaised,
                    );
                }
                toolbar(ui, &mut self.st)
            });
        egui::TopBottomPanel::bottom("status")
            .frame(frame(th.background))
            .show(ctx, |ui| {
                crate::skin::bar(ui.painter(), ui.max_rect().expand2(under), &th);
                if retro {
                    // The status line in a sunken field.
                    crate::retro::panel(
                        ui.painter(),
                        ui.max_rect().expand2(egui::vec2(3.0, 2.0)),
                        None,
                        crate::retro::Edge::ThinSunken,
                    );
                }
                status(ui, &self.st)
            });
        toast_clicked(ctx, &mut self.st);
        if th.bars_full_width {
            crate::skin::columns(ctx, &th);
        }

        let mut style = Style::from_egui(ctx.style().as_ref());
        let clear = egui::Color32::TRANSPARENT;
        style.dock_area_padding = Some(egui::Margin::same(4.0));
        style.main_surface_border_stroke = egui::Stroke::NONE;
        style.tab_bar.bg_fill = clear;
        style.tab_bar.height = 26.0;
        style.tab_bar.rounding = Rounding::ZERO;
        style.tab_bar.hline_color = crate::theme::ca(th.border, 120);
        for t in [
            &mut style.tab.active,
            &mut style.tab.inactive,
            &mut style.tab.focused,
            &mut style.tab.hovered,
            &mut style.tab.active_with_kb_focus,
            &mut style.tab.inactive_with_kb_focus,
            &mut style.tab.focused_with_kb_focus,
        ] {
            t.bg_fill = clear;
            t.outline_color = clear;
            t.rounding = Rounding::ZERO;
        }
        style.tab.active.bg_fill = crate::theme::ca(th.accent, 14);
        style.tab.focused.bg_fill = crate::theme::ca(th.accent, 24);
        style.tab.active.text_color = c(th.text);
        style.tab.focused.text_color = crate::theme::lerp(th.accent, [255, 255, 255], 0.3);
        style.tab.inactive.text_color = c(th.text_dim);
        style.tab.hovered.text_color = c(th.text);
        style.tab.hovered.bg_fill = crate::theme::ca(th.accent, 10);
        if let Some(t) = th.tab_active {
            style.tab.active.text_color = c(t);
            style.tab.focused.text_color = c(t);
        }
        if retro {
            // Grey tabs under each window's caption, black titles.
            style.tab_bar.height = crate::retro::TAB_BAR;
            style.tab_bar.hline_color = clear;
            for t in [
                &mut style.tab.active,
                &mut style.tab.inactive,
                &mut style.tab.focused,
                &mut style.tab.hovered,
                &mut style.tab.active_with_kb_focus,
                &mut style.tab.inactive_with_kb_focus,
                &mut style.tab.focused_with_kb_focus,
            ] {
                t.bg_fill = clear;
                t.text_color = crate::retro::DARK;
            }
            style.buttons.close_tab_color = crate::retro::DARK;
            style.buttons.close_tab_active_color = crate::retro::DARK;
            style.buttons.add_tab_bg_fill = crate::retro::LIGHT;
        }
        style.tab.tab_body.bg_fill = clear;
        style.tab.tab_body.stroke = egui::Stroke::NONE;
        style.tab.tab_body.rounding = Rounding::ZERO;
        style.separator.color_idle = clear;
        style.separator.color_hovered = crate::theme::ca(th.accent, 160);
        style.separator.color_dragged = c(th.accent_alt);
        style.separator.width = 6.0;
        // A panel goes down to its tab bar and a strip (egui_dock's own
        // floor is 175 points, which kept Levels tall).
        style.separator.extra = crate::corners::PANEL_MIN;
        style.overlay.selection_color = crate::theme::ca(th.accent, 60);

        let mut open_tab = None;
        let mut tab_rects = Vec::new();
        let mut tab_shift = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show(ctx, |ui| {
                let dock_from = crate::retro::next_shape(ui.ctx(), ui.layer_id());
                let mut viewer = Viewer {
                    st: &mut self.st,
                    caches: &mut self.viewer,
                    open_tab: &mut open_tab,
                    tab_rects: &mut tab_rects,
                    crowded: &self.crowded,
                    showing: &self.showing,
                };
                // The wheel over a tab bar slides its tabs sideways (the
                // dock only listens on the bar's empty part, which a
                // crowded bar has none of).
                let bar_h = style.tab_bar.height;
                let (hover, wheel) = ui.input(|i| (i.pointer.hover_pos(), i.smooth_scroll_delta));
                if let (Some(hp), true) = (hover, wheel != egui::Vec2::ZERO) {
                    for node in viewer_dock_nodes(&mut self.dock) {
                        if let egui_dock::Node::Leaf { rect, scroll, .. } = node {
                            let bar = egui::Rect::from_min_size(
                                rect.min,
                                egui::vec2(rect.width(), bar_h),
                            );
                            if bar.contains(hp) {
                                *scroll += wheel.y + wheel.x;
                                ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
                                break;
                            }
                        }
                    }
                }
                let dt = std::time::Instant::now();
                DockArea::new(&mut self.dock)
                    .style(style)
                    .show_inside(ui, &mut viewer);
                if std::env::var_os("AF2_TRACE").is_some() {
                    eprintln!("dock {:.1} ms", dt.elapsed().as_secs_f64() * 1e3);
                }
                let dock_to = crate::retro::next_shape(ui.ctx(), ui.layer_id());
                // Where dividers meet, drag both at once.
                crate::corners::corners(ui, &mut self.dock);
                // The HUD over the cards: edges, brackets, the running light
                // on the focused card and the light under each active tab.
                let p = ui.painter();
                let focused = self.dock.focused_leaf().map(|(_, n)| n.0);
                self.cards.clear();
                self.crowded.clear();
                self.showing.clear();
                let mut serial = 0;
                for (i, node) in self.dock.main_surface().iter().enumerate() {
                    if let egui_dock::Node::Leaf {
                        rect, tabs, active, ..
                    } = node
                    {
                        serial += 1;
                        let on = focused == Some(i);
                        self.cards.push(*rect);
                        // Would the full titles fit? If not, this panel's
                        // tabs go compact next frame.
                        let need: f32 = tabs
                            .iter()
                            .map(|t| {
                                let title = if *t == Tab::Editor {
                                    "Editor: a file name.wav"
                                } else {
                                    t.title()
                                };
                                full_tab_width(ui.ctx(), title)
                            })
                            .sum();
                        if need > rect.width() - 8.0 {
                            self.crowded.extend(tabs.iter().copied());
                        }
                        if let Some(t) = tabs.get(active.0) {
                            self.showing.insert(*t);
                        }
                        // The Visuals picture fills its card: no serial over it.
                        let tag = if tabs.get(active.0) == Some(&Tab::Visualizer) {
                            0
                        } else {
                            serial
                        };
                        crate::hud::frame(p, *rect, &th, &fx, on, tag);
                        if retro {
                            let mine: Vec<egui::Rect> = tabs
                                .iter()
                                .filter_map(|t| {
                                    tab_rects.iter().find(|(x, _)| x == t).map(|(_, r)| *r)
                                })
                                .collect();
                            let shown = tabs.get(active.0);
                            let title = shown.map(|t| caption_title(&self.st, *t));
                            crate::retro::window(
                                p,
                                *rect,
                                &mine,
                                shown.and_then(|t| {
                                    tab_rects.iter().find(|(x, _)| x == t).map(|(_, r)| *r)
                                }),
                                title.as_deref().unwrap_or(""),
                                on,
                            );
                        }
                        // The editor's art (sun, moon, confetti) behind its
                        // lanes; a theme file's own art, or a marker theme's
                        // (bold drawings), only while the editor is empty,
                        // never over a waveform.
                        // (The editor draws its art itself, behind its
                        // waveform and clips: skin::editor_art.)
                        if let Some(t) = tabs.get(active.0) {
                            if let Some((_, r)) = tab_rects.iter().find(|(x, _)| x == t) {
                                let r = r.intersect(rect.shrink2(egui::vec2(1.0, 0.0)));
                                if r.width() > 2.0 {
                                    crate::hud::tab_light(p, r, &th, &fx, on);
                                }
                            }
                        }
                    }
                }
                if retro {
                    tab_shift = Some(crate::retro::TabShift {
                        layer: ui.layer_id(),
                        from: dock_from,
                        to: dock_to,
                        bars: self
                            .cards
                            .iter()
                            .map(|r| {
                                egui::Rect::from_min_size(
                                    r.min,
                                    egui::vec2(r.width(), crate::retro::TAB_BAR),
                                )
                            })
                            .collect(),
                    });
                }
            });
        if let Some(t) = open_tab {
            self.show_tab(t);
        }
        // Dropped files the Multitrack did not take open (folders searched).
        let mt_area = self.st.sessions.mt_area.take();
        if self.st.sessions.os_drop.is_some() && std::env::var_os("AF2_TRACE").is_some() {
            eprintln!("drop not taken by the Multitrack; its area {mt_area:?}");
        }
        if let Some(d) = self.st.sessions.os_drop.take() {
            let crate::sessions::Found {
                audio,
                midi,
                sessions,
            } = crate::sessions::expand_paths(&d.paths);
            self.st.say_unreadable(&d.paths);
            // On the Multitrack, outside its lanes: session clips still.
            let on_mt = d.pos.zip(mt_area).is_some_and(|(p, r)| r.contains(p));
            let mut order = None;
            let sessions = if on_mt {
                let at = self.st.session_cursor;
                let (rest, _, after) =
                    crate::linked::take_dropped(&mut self.st, sessions, None, at);
                order = Some(after);
                rest
            } else {
                sessions
            };
            for s in sessions {
                self.st.open_session(&s);
            }
            for a in audio {
                self.st.load_file(a, None);
            }
            // MIDI has no editor of its own to open in: into the session,
            // at the cursor when it was let go over the Multitrack.
            if !midi.is_empty() {
                let layout = if on_mt {
                    crate::sessions::Layout::Drop {
                        track: None,
                        at: self.st.session_cursor,
                        alt: false,
                    }
                } else {
                    crate::sessions::Layout::AsTracks
                };
                self.st.import_paths_from(midi, layout, order);
            }
        }
        crate::sessions::windows(ctx, &mut self.st);
        if std::mem::take(&mut self.st.reset_workspace) {
            self.dock = self.st.workspace.build();
        }
        if let Some(w) = self.st.want_workspace.take() {
            self.switch_workspace(w);
        }
        if self.st.want_piano {
            self.st.want_piano = false;
            self.show_tab(Tab::PianoRoll);
        }
        // Stretched clips render in the background: keep drawing until
        // they are in.
        if af2_engine::stretch::pending() > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if std::mem::take(&mut self.st.want_properties) {
            self.show_tab(Tab::Properties);
        }
        if std::mem::take(&mut self.st.want_loudness) {
            self.show_tab(Tab::Loudness);
        }
        if std::mem::take(&mut self.st.want_stems) {
            self.show_tab(Tab::AiSeparation);
        }
        if std::mem::take(&mut self.st.want_effects) {
            self.show_tab(Tab::Effects);
        }
        crate::rack::windows(ctx, &mut self.st);
        crate::diagnostics::show_window(ctx, &mut self.st);
        crate::files_panel::in_use_window(ctx, &mut self.st);
        crate::new_dialogs::show(ctx, &mut self.st);
        crate::mix_paste::show(ctx, &mut self.st);
        crate::podcast_tools::show(ctx, &mut self.st);
        crate::crash::show(ctx, &mut self.st);
        crate::crash::test_crash(ctx);
        crate::sync_recordings::show(ctx, &mut self.st);
        crate::voice_denoise::show(ctx, &mut self.st);
        crate::separation::windows(ctx, &mut self.st);
        crate::noise_print::tend(&mut self.st);
        crate::edit_job::show(ctx, &self.st);
        crate::spectral_repair::show(ctx, &mut self.st);
        let docked_now = self.dock.find_tab(&Tab::Pitch).is_some();
        if self.st.pitch_editor.docked && !docked_now && !self.st.pitch_editor.want_undock {
            // The panel's tab was closed: the editor closes too (it doesn't
            // pop back up as a window).
            self.st.pitch_editor.clip = None;
        }
        self.st.pitch_editor.docked = docked_now;
        if std::mem::take(&mut self.st.pitch_editor.want_dock) && !self.st.pitch_editor.docked {
            if !dock_pitch(&mut self.dock) {
                self.show_tab(Tab::Pitch);
            }
            self.st.pitch_editor.docked = true;
        }
        if std::mem::take(&mut self.st.pitch_editor.want_undock) {
            if let Some(found) = self.dock.find_tab(&Tab::Pitch) {
                self.dock.remove_tab(found);
            }
            self.st.pitch_editor.docked = false;
        }
        if std::mem::take(&mut self.st.pitch_editor.want_focus) && self.st.pitch_editor.docked {
            self.show_tab(Tab::Pitch);
        }
        crate::pitch_editor::show(ctx, &mut self.st);
        crate::spatialize_ui::show(ctx, &mut self.st);
        crate::af1_import::window(ctx, &mut self.st);
        crate::plugins::windows(ctx, &mut self.st);
        if let Some(c) = self.st.favorites_cmd.take() {
            self.run_cmd(ctx, c);
        }
        effect_dialog(ctx, &mut self.st);
        crate::generate_ui::windows(ctx, &mut self.st);
        crate::export::poll(&mut self.st, ctx);
        crate::export::show(ctx, &mut self.st);
        crate::archive::show(ctx, &mut self.st);
        crate::linked::frame(ctx, &mut self.st);
        crate::video::frame(ctx, &mut self.st);
        crate::tempo::window(ctx, &mut self.st);
        crate::tempo::edit_popup(ctx, &mut self.st);
        crate::tempo::midi_tempo_prompt(ctx, &mut self.st);
        crate::synth_ui::window(ctx, &mut self.st);
        about_window(ctx, &mut self.st);
        crate::guide::window(ctx, &mut self.st);
        crate::updater::ui(ctx, &mut self.st);
        crate::desktop_entry::ui(ctx, &mut self.st);
        self.settings.show(ctx, &mut self.st);
        crate::session_save::show(ctx, &mut self.st);
        // Closing with unsaved work: one question at a time, then close.
        if let Some(mut flow) = self.quit.take() {
            use crate::quit_flow::Outcome;
            match crate::quit_flow::run(ctx, &mut self.st, &mut flow) {
                Outcome::Asking => self.quit = Some(flow),
                Outcome::Cancelled => {}
                Outcome::Done => {
                    crate::record_input::before_exit(&mut self.st);
                    crate::sessions::clean_exit();
                    self.quit_ok = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            ctx.request_repaint();
        }
        let th_now = self.st.theme.clone();
        self.shortcuts.show(ctx, &mut self.keymap, &th_now);
        {
            let top = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("af2-scan"),
            ));
            crate::hud::scanlines(&top, screen, &th, &fx);
        }
        crate::hud::boot(ctx, &th_splash, &fx, &mut self.boot_skipped);
        // On the splash's first frame: its jingle (faded if it is skipped).
        self.jingle
            .frame(&mut self.st, &th_splash, self.boot_skipped.is_some());
        crate::pointers::draw(ctx, &self.st.theme.pointers);
        if crate::retro::on(&self.st.theme) {
            crate::retro::restyle(ctx, tab_shift.as_ref());
        }
        crate::marker::sketch_frame(ctx, &self.st.theme);
        self.frame_cpu_ms = __t0.elapsed().as_secs_f32() * 1000.0;
        if self.st.is_playing()
            || self.st.is_recording()
            || !self.st.jobs.is_empty()
            || self.st.separation.active()
            || self.st.spectral_job.is_some()
            || self.st.edit_job.is_some()
            || self.st.sync_rec.running()
            || self.st.levels.active(&self.st.prefs.meters)
        {
            ctx.request_repaint();
        } else if fx.animating(&th)
            && ctx.input(|i| {
                i.viewport().focused.unwrap_or(true) && !i.viewport().minimized.unwrap_or(false)
            })
        {
            // The theme keeps moving at the frame rate chosen in Settings
            // when idle, only while the window has focus: in the background
            // it rests. egui takes its predicted frame time (1/60 s) off
            // every delay, so a gap under that came out as "now" and the
            // theme ran at the 240 a second cap (and 30 fps at about 60):
            // it is added back.
            let gap = anim_gap(self.st.prefs.anim_fps, self.st.prefs.low_latency);
            if gap.is_zero() {
                ctx.request_repaint();
            } else {
                let dt = ctx.input(|i| i.predicted_dt).clamp(0.0, 0.1);
                ctx.request_repaint_after(gap + std::time::Duration::from_secs_f32(dt));
            }
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

/// The time between frames of a theme's animation at `fps` (0: the
/// screen's own pace).
/// The gap between theme animation frames. "Match the screen" (0) leaves
/// the pace to vsync; with low-latency drawing there is no vsync, so it
/// takes the screen's refresh rate instead (it ran at the 240 a second cap,
/// redrawing three or four times as often as the screen shows).
fn anim_gap(fps: u16, low_latency: bool) -> std::time::Duration {
    if fps == 0 && !low_latency {
        std::time::Duration::ZERO
    } else {
        let fps = if fps == 0 { screen_hz() } else { f64::from(fps) };
        std::time::Duration::from_secs_f64(1.0 / fps)
    }
}

#[cfg(test)]
#[test]
fn match_the_screen_without_vsync_runs_at_the_screen_rate() {
    assert_eq!(anim_gap(0, false), std::time::Duration::ZERO);
    let g = anim_gap(0, true).as_secs_f64();
    assert!((1.0 / 500.0..=1.0 / 24.0).contains(&g), "{g}");
    assert!((anim_gap(30, true).as_secs_f64() - 1.0 / 30.0).abs() < 1e-9);
}

/// The main screen's refresh rate (60 where it can't be read).
fn screen_hz() -> f64 {
    static HZ: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *HZ.get_or_init(|| {
        #[cfg(windows)]
        {
            #[link(name = "user32")]
            extern "system" {
                fn GetDC(hwnd: isize) -> isize;
                fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
            }
            #[link(name = "gdi32")]
            extern "system" {
                fn GetDeviceCaps(hdc: isize, index: i32) -> i32;
            }
            const VREFRESH: i32 = 116;
            // SAFETY: the screen's device context, read and given back.
            let hz = unsafe {
                let dc = GetDC(0);
                let hz = if dc != 0 { GetDeviceCaps(dc, VREFRESH) } else { 0 };
                if dc != 0 {
                    ReleaseDC(0, dc);
                }
                hz
            };
            // 0 and 1 mean "the hardware's default".
            if (24..=500).contains(&hz) {
                return f64::from(hz);
            }
        }
        60.0
    })
}

/// Shared helpers for panels.
pub fn meter_db(x: f32) -> f32 {
    gain_to_db(x).max(-90.0)
}

/// For documentation shots, once the first file is open:
/// `AF2_CHANNELS_OFF=2,5` switches those channels off (counting from 1),
/// and `AF2_SPECTRAL_BOX=t0,t1,hz0,hz1` draws a Box selection.
/// A new slot of `id` for a documentation shot, with the controls named
/// in `AF2_FX_SET` (key=value, comma separated) set.
fn shot_slot(st: &mut State, id: &str) -> af2_core::EffectSlot {
    let mut slot = crate::rack::new_slot(id);
    let keys: Vec<&str> =
        af2_fx::info(id).map_or_else(Vec::new, |i| i.params.iter().map(|p| p.key).collect());
    for pair in std::env::var("AF2_FX_SET").unwrap_or_default().split(',') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let Ok(v) = v.trim().parse::<f64>() else {
            continue;
        };
        if k.trim() == "session_tempo" {
            st.session.tempo.bpm = v;
        } else if let Some(i) = keys.iter().position(|x| *x == k.trim()) {
            if let Some(x) = slot.values.get_mut(i) {
                *x = v as f32;
            }
        }
    }
    slot
}

fn shot_setup(st: &mut State) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.load(Ordering::Relaxed) || st.doc().is_none() {
        return;
    }
    DONE.store(true, Ordering::Relaxed);
    let nums =
        |v: &str| -> Vec<f64> { v.split(',').filter_map(|x| x.trim().parse().ok()).collect() };
    if let Ok(v) = std::env::var("AF2_CHANNELS_OFF") {
        if let Some(d) = st.doc_mut() {
            for k in nums(&v) {
                d.chans = d.chans.toggle((k as usize).saturating_sub(1));
            }
        }
    }
    // AF2_SPEC_VIEW=lo,hi,log_step: the spectrum's frequency range and scale.
    if let Ok(v) = std::env::var("AF2_SPEC_VIEW") {
        if let &[lo, hi, step] = &nums(&v)[..] {
            st.spec.range = Some((lo, hi));
            st.spec.log_step = step as u8;
        }
    }
    // AF2_HARMONICS=1,3,5 or all: the Harmonics setting (applies to the
    // boxes below).
    if let Ok(v) = std::env::var("AF2_HARMONICS") {
        st.harmonics = if v.trim().eq_ignore_ascii_case("all") {
            crate::spectral_select::HARM_ALL
        } else {
            v.split(',')
                .filter_map(|k| k.trim().parse::<u32>().ok())
                .filter(|k| (1..64).contains(k))
                .fold(0u64, |s, k| s | (1u64 << k))
        };
        if st.harmonics == 0 {
            st.harmonics = crate::spectral_select::HARM_OFF;
        }
    }
    // Several boxes: separated by ';'.
    for v in std::env::var("AF2_SPECTRAL_BOX")
        .unwrap_or_default()
        .split(';')
    {
        let ny = st.doc().map_or(24_000.0, |d| d.buf.rate as f64 / 2.0);
        let harmonics = st.harmonics;
        if let (&[t0, t1, f0, f1], Some(d)) = (&nums(v)[..], st.doc_mut()) {
            use crate::spectral_select::{harmonics_of, hz_to_u, Region, SPoint};
            let base = Region::Box {
                a: SPoint {
                    t: t0,
                    u: hz_to_u(f0),
                },
                b: SPoint {
                    t: t1,
                    u: hz_to_u(f1),
                },
            };
            let _ = harmonics_of;
            d.spec_sel.push(base);
            d.spec_sel.set_harmonics(harmonics, ny);
            st.choose_tool(Tool::BoxSelect);
        }
    }
}

#[cfg(test)]
mod panel_edge_tests {
    use super::*;
    use af2_core::{AudioBuffer, TrackKind};

    /// The odd cases a panel must draw without panicking.
    fn cases() -> Vec<(&'static str, State)> {
        let mut out = Vec::new();
        out.push(("nothing open", State::new()));
        let doc = |buf: AudioBuffer| {
            let mut st = State::new();
            let id = st.add_doc("t.wav".into(), None, buf);
            st.current = Some(id);
            st.mode = Mode::Waveform;
            st
        };
        out.push(("an empty file", doc(AudioBuffer::new(48_000, 2, 0))));
        out.push(("a 0 Hz file", doc(AudioBuffer::new(0, 1, 1000))));
        let mut st = doc(AudioBuffer::new(48_000, 8, 4800));
        if let Some(d) = st.doc_mut() {
            d.view.len = 0.0;
            d.sel = Some((0.05, 0.05));
            d.markers.push(af2_core::session::Marker {
                name: "m".into(),
                time: 99.0,
                length: 5.0,
                kind: Default::default(),
                ext_id: None,
            });
        }
        st.wave_px = 0.0;
        out.push(("eight channels at no zoom", st));
        let mut st = State::new();
        st.session = af2_core::Session::new("Empty", 48_000, 0);
        st.mode = Mode::Multitrack;
        st.selected_track = Some(12345);
        st.selected_clip = Some(6789);
        st.piano_clip = Some(6789);
        out.push(("an empty session with stale picks", st));
        let mut st = State::new();
        st.session = af2_core::Session::new("Odd", 48_000, 0);
        st.mode = Mode::Multitrack;
        let a = st.add_track_kind(TrackKind::Audio);
        let m = st.add_track_kind(TrackKind::Midi);
        st.add_track_kind(TrackKind::Bus);
        let d = st.add_doc("z.wav".into(), None, AudioBuffer::new(48_000, 2, 0));
        let media = st.media_for_doc(d).unwrap();
        let c = st.session.add_clip(a, media, 1.0).unwrap();
        // A clip whose file is not loaded (offline).
        let gone = st.session.alloc_id();
        st.session.media.push(af2_core::MediaItem {
            id: gone,
            name: "gone".into(),
            path: Some("C:/nowhere/x.wav".into()),
            duration: 3.0,
            rate: 44_100,
            channels: 2,
            ext_id: None,
        });
        st.session.add_clip(a, gone, 5.0);
        let id = st.session.alloc_id();
        st.session
            .track_mut(m)
            .unwrap()
            .midi
            .push(af2_core::midi::MidiClip::new(id, "m", 0.0, 0.0));
        st.piano_clip = Some(id);
        st.selected_clip = Some(c);
        st.selected_track = Some(m);
        st.session_view.len = 0.0;
        st.session_px = 0.0;
        st.session_lanes_h = 0.0;
        st.session.tracks[0].height = 0.0;
        st.add_lane(0, af2_core::automation::LaneTarget::Volume);
        out.push(("a session of empty and missing clips", st));
        // A 3D session, and a file with a spectral selection showing.
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        st.session.space = Some(af2_core::space::SpaceLayout::Surround714);
        out.push(("a 3D session", st));
        let mut st = doc(AudioBuffer::new(48_000, 2, 48_000));
        if let Some(d) = st.doc_mut() {
            d.spectral = true;
            d.spec_sel.push(crate::spectral_select::Region::Box {
                a: crate::spectral_select::SPoint { t: 0.2, u: 0.1 },
                b: crate::spectral_select::SPoint { t: 0.2, u: 0.1 },
            });
        }
        st.tool = Tool::BrushSelect;
        out.push(("a spectral selection of no size", st));
        out
    }

    #[test]
    fn every_panel_draws_the_odd_cases() {
        let mut failed = Vec::new();
        for (name, mut st) in cases() {
            for mut tab in Tab::ALL {
                let mut caches = Caches::default();
                let ctx = egui::Context::default();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    for size in [
                        egui::vec2(800.0, 600.0),
                        egui::vec2(10.0, 10.0),
                        egui::vec2(0.0, 0.0),
                        egui::vec2(90.0, 45.0),
                        egui::vec2(2600.0, 120.0),
                    ] {
                        for events in [
                            vec![],
                            vec![egui::Event::PointerMoved(egui::pos2(400.0, 300.0))],
                            vec![egui::Event::PointerButton {
                                pos: egui::pos2(400.0, 300.0),
                                button: egui::PointerButton::Primary,
                                pressed: true,
                                modifiers: Default::default(),
                            }],
                            vec![egui::Event::PointerButton {
                                pos: egui::pos2(400.0, 300.0),
                                button: egui::PointerButton::Primary,
                                pressed: false,
                                modifiers: Default::default(),
                            }],
                            vec![egui::Event::MouseWheel {
                                unit: egui::MouseWheelUnit::Line,
                                delta: egui::vec2(0.0, 3.0),
                                modifiers: Default::default(),
                            }],
                        ] {
                            // What runs every frame before the panels.
                            st.tick();
                            let input = egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    size,
                                )),
                                events,
                                ..Default::default()
                            };
                            let _ = ctx.run(input, |ctx| {
                                egui::CentralPanel::default().show(ctx, |ui| {
                                    let mut open_tab = None;
                                    let mut rects = Vec::new();
                                    let none = std::collections::HashSet::new();
                                    let mut v = Viewer {
                                        st: &mut st,
                                        caches: &mut caches,
                                        open_tab: &mut open_tab,
                                        tab_rects: &mut rects,
                                        crowded: &none,
                                        showing: &none,
                                    };
                                    v.ui_inner(ui, &mut tab);
                                });
                            });
                        }
                    }
                }));
                if r.is_err() {
                    failed.push(format!("{tab:?} with {name}"));
                }
            }
        }
        assert!(failed.is_empty(), "panicked: {failed:?}");
    }
}

/// Interface Size: the window drawn at the setting's scale. egui's own
/// Ctrl+Plus, Ctrl+Minus and Ctrl+0 change the scale too; a change made
/// that way is kept in the setting, so it lasts.
fn ui_scale(ctx: &egui::Context, prefs: &mut crate::settings::Prefs) {
    let id = egui::Id::new("af2-ui-scale");
    let now = ctx.zoom_factor();
    let last = ctx.data(|d| d.get_temp::<f32>(id));
    if last.is_some_and(|l| (now - l).abs() > 1e-4) {
        prefs.ui_scale = now;
        prefs.save();
    }
    let want = if prefs.ui_scale.is_finite() {
        prefs.ui_scale.clamp(0.5, 3.0)
    } else {
        1.0
    };
    if (now - want).abs() > 1e-4 {
        ctx.set_zoom_factor(want);
    }
    ctx.data_mut(|d| d.insert_temp(id, want));
}

/// The text a copy leaves on the system clipboard: what was copied.
fn clip_note(st: &State) -> String {
    if st.mode == crate::state::Mode::Multitrack {
        let n = st.clip_board.as_ref().map_or(0, |b| b.items.len());
        return format!("AudiForm 2: {n} clip(s) copied");
    }
    match &st.clipboards[st.clip_slot] {
        Some(b) => format!(
            "AudiForm 2: {:.3} s of audio copied",
            b.frames() as f64 / b.rate.max(1) as f64
        ),
        None => "AudiForm 2".into(),
    }
}

#[cfg(test)]
mod steady_windows {
    use super::*;

    /// The Parametric EQ's windows keep the size they open at.
    #[test]
    fn the_eq_windows_do_not_grow() {
        crate::fx::register();
        let eq = af2_fx::effects::parametric_eq::ID;
        for th in crate::theme::Theme::builtins() {
            for dialog in [false, true] {
                let mut st = State::new();
                st.engine = None;
                st.theme = th.clone();
                st.session = af2_core::Session::new("t", 48_000, 0);
                if dialog {
                    st.fx_pick = Some(eq.to_string());
                    st.effect_dialog = true;
                } else {
                    st.mode = Mode::Multitrack;
                    st.add_track_kind(af2_core::TrackKind::Audio);
                    st.session.tracks[0].chain.push(crate::rack::new_slot(eq));
                    st.fx_windows.push((0, 0));
                }
                let id = if dialog {
                    egui::Id::new(("effect-dialog-eq", eq))
                } else {
                    egui::Id::new(("fx-window-eq", 0u16, 0usize))
                };
                let ctx = egui::Context::default();
                th.apply(&ctx);
                ctx.style_mut(|s| s.animation_time = 0.0);
                let mut sizes = Vec::new();
                for n in 0..200 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1400.0))),
                        time: Some(f64::from(n) / 60.0),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        crate::widgets::set_theme(ctx, &th);
                        if dialog {
                            effect_dialog(ctx, &mut st);
                        } else {
                            crate::rack::windows(ctx, &mut st);
                        }
                    });
                    sizes.push(ctx.memory(|m| m.area_rect(id)).expect("the window shows").size());
                }
                let (early, late) = (sizes[4], sizes[199]);
                assert!((late - early).length() < 1.0, "{} dialog {dialog}: {early:?} grew to {late:?}", th.name);
                assert!(late.y < 640.0, "{} dialog {dialog}: opens {late:?}", th.name);
            }
        }
    }
    /// So do a native plug-in's, whose panel takes the room there is.
    #[test]
    fn native_plug_in_windows_do_not_grow() {
        unsafe extern "C" fn drive_entry(v: u32) -> *const af2_plugin::abi::Descriptor {
            af2_plugin::export::entry::<af2_drive::Drive>(v)
        }
        let lib = af2_native::manager().add_entry(drive_entry, "drive-steady").expect("the example loads");
        let effect = format!("{}{}", af2_core::plugin::NATIVE_PREFIX, lib.id());
        for target in [crate::rack::MENU, crate::rack::FILE, 0] {
            let mut st = State::new();
            st.engine = None;
            st.session = af2_core::Session::new("t", 48_000, 0);
            st.add_track_kind(af2_core::TrackKind::Audio);
            let slot = crate::rack::new_slot(&effect);
            crate::rack::chain_of(&mut st, target).unwrap().push(slot);
            st.fx_windows.push((target, 0));
            let ctx = egui::Context::default();
            ctx.style_mut(|s| s.animation_time = 0.0);
            let id = egui::Id::new(("fx-window-panel", target, 0usize));
            let mut sizes = Vec::new();
            for n in 0..200 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1400.0))),
                    time: Some(f64::from(n) / 60.0),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| crate::rack::windows(ctx, &mut st));
                sizes.extend(ctx.memory(|m| m.area_rect(id)).map(|r| r.size()));
            }
            assert!(sizes.len() > 150, "its own panel shows: {}", sizes.len());
            let (early, late) = (sizes[4], sizes[sizes.len() - 1]);
            assert!((late - early).length() < 1.0, "{target}: {early:?} grew to {late:?}");
        }
    }

    /// So does the Plug-In Manager, which shares its height out likewise.
    #[test]
    fn the_plugin_manager_does_not_grow() {
        let mut st = State::new();
        st.engine = None;
        crate::plugin_manager::open();
        let ctx = egui::Context::default();
        let mut sizes = Vec::new();
        for _ in 0..200 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1400.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| crate::plugin_manager::window(ctx, &mut st));
            sizes.push(ctx.memory(|m| m.area_rect("plugin-manager")).expect("the window shows").size());
        }
        assert!((sizes[199] - sizes[4]).length() < 1.0, "{:?} grew to {:?}", sizes[4], sizes[199]);
    }
}
