// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The keyboard shortcuts: every command a key can run, its default keys,
//! and the user's own map (saved as `keymap.json` in the data folder).
//! The window's key handling and the menus' shortcut text both read from
//! here, so a key rebound in Keyboard Shortcuts works everywhere at once.

use std::collections::BTreeMap;

use egui::{Key, Modifiers};
use serde::{Deserialize, Serialize};

/// A command a shortcut can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Cmd {
    NewFile,
    Open,
    Save,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Crop,
    SelectAll,
    Delete,
    AddMarker,
    ClearSelection,
    KeyboardShortcuts,
    Preferences,
    SplitAtPlayhead,
    DuplicateClips,
    CopyClipsUp,
    CopyClipsDown,
    Invert,
    Reverse,
    Silence,
    FadeIn,
    FadeOut,
    MatchLoudness,
    AutoHeal,
    PlayStop,
    Pause,
    Record,
    Loop,
    ReturnOnStop,
    ToStart,
    ToEnd,
    WaveformView,
    MultitrackView,
    ZoomIn,
    ZoomOut,
    ZoomFull,
    ZoomSession,
    ZoomSelection,
    ZoomInVertical,
    ZoomOutVertical,
    MoveTool,
    RazorTool,
    TimeSelectTool,
    SaveAs,
    ExportMixdown,
    ExportStems,
    BounceTrack,
    RepeatEffect,
    RepeatEffectAdjust,
    SaveSelectionAs,
    SelStartLeft,
    SelStartRight,
    SelEndLeft,
    SelEndRight,
    Clipboard1,
    Clipboard2,
    Clipboard3,
    Clipboard4,
    Clipboard5,
    NudgeLeft,
    NudgeRight,
    NudgeLeft5,
    NudgeRight5,
    StopAtSelectionEnd,
    ToggleLanes,
    ToggleAllLanes,
    ToggleLevelHud,
    PluginManager,
    ExportSessionAudio,
    CheckForUpdates,
    Prerender,
    NewSession,
    Close,
    CloseFile,
    CloseAllFiles,
    CloseSession,
    CloseAllSessions,
    SaveAll,
    ImportFiles,
    ImportMidi,
    RestoreBackup,
    SessionProperties,
    ShowInFileManager,
    ExportOtio,
    ExportMidi,
    Exit,
    PasteToNew,
    MixPaste,
    CaptureNoisePrint,
    ReduceNoise,
    GenerateNoise,
    GenerateTones,
    GenerateSilence,
    ConvertToMono,
    InsertSessionClip,
    SyncRecordings,
    ResetLayout,
    ReportProblem,
    About,
    ToggleEditors,
    ToggleSpectral,
    PrevMarker,
    NextMarker,
    PlayheadToSelStart,
    PlayheadToSelEnd,
    RippleDeleteClips,
    RippleDeleteTime,
    ToggleSnapping,
    FollowPlayhead,
    AddAudioTrack,
    AddBusTrack,
    AddMidiTrack,
    DuplicateTrack,
    MuteClip,
    ResetMeters,
    ShowEditor,
    ShowMixer,
    ShowProperties,
    ShowLoudness,
    ShowRange,
    ShowLevels,
    ShowMarkers,
    ShowFiles,
    ShowEffects,
    ShowPhase,
    ShowSpectrum,
    ShowStatistics,
    BoxSelectTool,
    LassoTool,
    BrushTool,
    SpotHealTool,
}

impl Cmd {
    pub const ALL: &'static [Cmd] = &[
        Cmd::NewFile,
        Cmd::Open,
        Cmd::Save,
        Cmd::Undo,
        Cmd::Redo,
        Cmd::Cut,
        Cmd::Copy,
        Cmd::Paste,
        Cmd::Crop,
        Cmd::SelectAll,
        Cmd::Delete,
        Cmd::AddMarker,
        Cmd::ClearSelection,
        Cmd::KeyboardShortcuts,
        Cmd::Preferences,
        Cmd::SplitAtPlayhead,
        Cmd::DuplicateClips,
        Cmd::CopyClipsUp,
        Cmd::CopyClipsDown,
        Cmd::Invert,
        Cmd::Reverse,
        Cmd::Silence,
        Cmd::FadeIn,
        Cmd::FadeOut,
        Cmd::MatchLoudness,
        Cmd::AutoHeal,
        Cmd::PlayStop,
        Cmd::Pause,
        Cmd::Record,
        Cmd::Loop,
        Cmd::ReturnOnStop,
        Cmd::ToStart,
        Cmd::ToEnd,
        Cmd::WaveformView,
        Cmd::MultitrackView,
        Cmd::ZoomIn,
        Cmd::ZoomOut,
        Cmd::ZoomFull,
        Cmd::ZoomSession,
        Cmd::ZoomSelection,
        Cmd::ZoomInVertical,
        Cmd::ZoomOutVertical,
        Cmd::MoveTool,
        Cmd::RazorTool,
        Cmd::TimeSelectTool,
        Cmd::SaveAs,
        Cmd::ExportMixdown,
        Cmd::ExportStems,
        Cmd::ExportSessionAudio,
        Cmd::BounceTrack,
        Cmd::Prerender,
        Cmd::RepeatEffect,
        Cmd::RepeatEffectAdjust,
        Cmd::PluginManager,
        Cmd::SaveSelectionAs,
        Cmd::SelStartLeft,
        Cmd::SelStartRight,
        Cmd::SelEndLeft,
        Cmd::SelEndRight,
        Cmd::Clipboard1,
        Cmd::Clipboard2,
        Cmd::Clipboard3,
        Cmd::Clipboard4,
        Cmd::Clipboard5,
        Cmd::NudgeLeft,
        Cmd::NudgeRight,
        Cmd::NudgeLeft5,
        Cmd::NudgeRight5,
        Cmd::StopAtSelectionEnd,
        Cmd::ToggleLanes,
        Cmd::ToggleAllLanes,
        Cmd::ToggleLevelHud,
        Cmd::CheckForUpdates,
        Cmd::NewSession,
        Cmd::Close,
        Cmd::CloseFile,
        Cmd::CloseAllFiles,
        Cmd::CloseSession,
        Cmd::CloseAllSessions,
        Cmd::SaveAll,
        Cmd::ImportFiles,
        Cmd::ImportMidi,
        Cmd::RestoreBackup,
        Cmd::SessionProperties,
        Cmd::ShowInFileManager,
        Cmd::ExportOtio,
        Cmd::ExportMidi,
        Cmd::Exit,
        Cmd::PasteToNew,
        Cmd::MixPaste,
        Cmd::CaptureNoisePrint,
        Cmd::ReduceNoise,
        Cmd::GenerateNoise,
        Cmd::GenerateTones,
        Cmd::GenerateSilence,
        Cmd::ConvertToMono,
        Cmd::InsertSessionClip,
        Cmd::SyncRecordings,
        Cmd::ResetLayout,
        Cmd::ReportProblem,
        Cmd::About,
        Cmd::ToggleEditors,
        Cmd::ToggleSpectral,
        Cmd::PrevMarker,
        Cmd::NextMarker,
        Cmd::PlayheadToSelStart,
        Cmd::PlayheadToSelEnd,
        Cmd::RippleDeleteClips,
        Cmd::RippleDeleteTime,
        Cmd::ToggleSnapping,
        Cmd::FollowPlayhead,
        Cmd::AddAudioTrack,
        Cmd::AddBusTrack,
        Cmd::AddMidiTrack,
        Cmd::DuplicateTrack,
        Cmd::MuteClip,
        Cmd::ResetMeters,
        Cmd::ShowEditor,
        Cmd::ShowMixer,
        Cmd::ShowProperties,
        Cmd::ShowLoudness,
        Cmd::ShowRange,
        Cmd::ShowLevels,
        Cmd::ShowMarkers,
        Cmd::ShowFiles,
        Cmd::ShowEffects,
        Cmd::ShowPhase,
        Cmd::ShowSpectrum,
        Cmd::ShowStatistics,
        Cmd::BoxSelectTool,
        Cmd::LassoTool,
        Cmd::BrushTool,
        Cmd::SpotHealTool,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Cmd::NewFile => "New Audio File",
            Cmd::Open => "Open...",
            Cmd::Save => "Save",
            Cmd::Undo => "Undo",
            Cmd::Redo => "Redo",
            Cmd::Cut => "Cut",
            Cmd::Copy => "Copy",
            Cmd::Paste => "Paste",
            Cmd::Crop => "Crop",
            Cmd::SelectAll => "Select All",
            Cmd::Delete => "Delete",
            Cmd::AddMarker => "Add Marker",
            Cmd::ClearSelection => "Deselect",
            Cmd::KeyboardShortcuts => "Keyboard Shortcuts...",
            Cmd::Preferences => "Settings...",
            Cmd::SplitAtPlayhead => "Split at Playhead",
            Cmd::DuplicateClips => "Duplicate Selected Clips",
            Cmd::CopyClipsUp => "Copy Clips to Track Above",
            Cmd::CopyClipsDown => "Copy Clips to Track Below",
            Cmd::Invert => "Invert",
            Cmd::Reverse => "Reverse",
            Cmd::Silence => "Silence",
            Cmd::FadeIn => "Fade In",
            Cmd::FadeOut => "Fade Out",
            Cmd::MatchLoudness => "Match Loudness",
            Cmd::AutoHeal => "Auto Heal Selection",
            Cmd::PlayStop => "Play / Stop",
            Cmd::Pause => "Pause",
            Cmd::Record => "Record",
            Cmd::Loop => "Loop Playback",
            Cmd::ReturnOnStop => "Return to Start on Stop",
            Cmd::ToStart => "Move Playhead to Start",
            Cmd::ToEnd => "Move Playhead to End",
            Cmd::WaveformView => "Waveform Editor",
            Cmd::MultitrackView => "Multitrack Editor",
            Cmd::ZoomIn => "Zoom In",
            Cmd::ZoomOut => "Zoom Out",
            Cmd::ZoomFull => "Zoom Out Full",
            Cmd::ZoomSession => "Zoom to Session",
            Cmd::ZoomSelection => "Zoom to Selection",
            Cmd::ZoomInVertical => "Taller Tracks",
            Cmd::ZoomOutVertical => "Shorter Tracks",
            Cmd::MoveTool => "Move Tool",
            Cmd::RazorTool => "Razor Tool",
            Cmd::TimeSelectTool => "Time Selection Tool",
            Cmd::SaveAs => "Save As...",
            Cmd::ExportMixdown => "Export Multitrack Mixdown...",
            Cmd::ExportStems => "Export Track Stems...",
            Cmd::BounceTrack => "Bounce Selected Track to New Track",
            Cmd::RepeatEffect => "Repeat Last Effect",
            Cmd::RepeatEffectAdjust => "Repeat Last Effect with Changes...",
            Cmd::SaveSelectionAs => "Save Selection As...",
            Cmd::SelStartLeft => "Move Selection Start Left",
            Cmd::SelStartRight => "Move Selection Start Right",
            Cmd::SelEndLeft => "Move Selection End Left",
            Cmd::SelEndRight => "Move Selection End Right",
            Cmd::Clipboard1 => "Clipboard 1",
            Cmd::Clipboard2 => "Clipboard 2",
            Cmd::Clipboard3 => "Clipboard 3",
            Cmd::Clipboard4 => "Clipboard 4",
            Cmd::Clipboard5 => "Clipboard 5",
            Cmd::NudgeLeft => "Nudge Clips Left",
            Cmd::NudgeRight => "Nudge Clips Right",
            Cmd::NudgeLeft5 => "Nudge Clips Left (Big Step)",
            Cmd::NudgeRight5 => "Nudge Clips Right (Big Step)",
            Cmd::StopAtSelectionEnd => "Stop at End of Selection",
            Cmd::ToggleLanes => "Show/Hide Lanes (Selected Track)",
            Cmd::ToggleAllLanes => "Show/Hide Lanes (All Tracks)",
            Cmd::ToggleLevelHud => "Show/Hide Level HUD",
            Cmd::PluginManager => "Audio Plug-In Manager...",
            Cmd::ExportSessionAudio => "Export Session Audio...",
            Cmd::CheckForUpdates => "Check for Updates...",
            Cmd::Prerender => "Pre-render (Selected Track)",
            Cmd::NewSession => "New Multitrack Session...",
            Cmd::Close => "Close (File or Session)",
            Cmd::CloseFile => "Close File",
            Cmd::CloseAllFiles => "Close All Files",
            Cmd::CloseSession => "Close Session",
            Cmd::CloseAllSessions => "Close All Sessions",
            Cmd::SaveAll => "Save All",
            Cmd::ImportFiles => "Import Files as Tracks...",
            Cmd::ImportMidi => "Import MIDI File...",
            Cmd::RestoreBackup => "Restore From Backup...",
            Cmd::SessionProperties => "Session Properties...",
            Cmd::ShowInFileManager => "Show in File Manager",
            Cmd::ExportOtio => "Export Timeline for Video Editors (.otio)...",
            Cmd::ExportMidi => "Export MIDI File...",
            Cmd::Exit => "Exit",
            Cmd::PasteToNew => "Paste to New File",
            Cmd::MixPaste => "Mix Paste...",
            Cmd::CaptureNoisePrint => "Capture Noise Print",
            Cmd::ReduceNoise => "Noise Reducer",
            Cmd::GenerateNoise => "Generate Noise...",
            Cmd::GenerateTones => "Generate Tones...",
            Cmd::GenerateSilence => "Generate Silence (5 s)",
            Cmd::ConvertToMono => "Convert to Mono",
            Cmd::InsertSessionClip => "Insert Session as Clip...",
            Cmd::SyncRecordings => "Sync Recordings...",
            Cmd::ResetLayout => "Reset Layout",
            Cmd::ReportProblem => "Report a Problem...",
            Cmd::About => "About AudiForm 2",
            Cmd::ToggleEditors => "Switch Waveform / Multitrack",
            Cmd::ToggleSpectral => "Show/Hide Spectral Display",
            Cmd::PrevMarker => "Move Playhead to Previous Marker",
            Cmd::NextMarker => "Move Playhead to Next Marker",
            Cmd::PlayheadToSelStart => "Move Playhead to Selection Start",
            Cmd::PlayheadToSelEnd => "Move Playhead to Selection End",
            Cmd::RippleDeleteClips => "Ripple Delete Selected Clips",
            Cmd::RippleDeleteTime => "Ripple Delete Time Selection in All Tracks",
            Cmd::ToggleSnapping => "Snapping On/Off",
            Cmd::FollowPlayhead => "Follow Playhead On/Off",
            Cmd::AddAudioTrack => "Add Audio Track",
            Cmd::AddBusTrack => "Add Bus Track",
            Cmd::AddMidiTrack => "Add MIDI Track",
            Cmd::DuplicateTrack => "Duplicate Selected Track",
            Cmd::MuteClip => "Mute/Unmute Selected Clip",
            Cmd::ResetMeters => "Reset Peak Hold and Clip Lights",
            Cmd::ShowEditor => "Editor Panel",
            Cmd::ShowMixer => "Mixer Panel",
            Cmd::ShowProperties => "Properties Panel",
            Cmd::ShowLoudness => "Loudness Meter",
            Cmd::ShowRange => "Range Panel",
            Cmd::ShowLevels => "Levels Panel",
            Cmd::ShowMarkers => "Markers Panel",
            Cmd::ShowFiles => "Files Panel",
            Cmd::ShowEffects => "Effects Rack Panel",
            Cmd::ShowPhase => "Phase Meter Panel",
            Cmd::ShowSpectrum => "Frequency Analysis Panel",
            Cmd::ShowStatistics => "Level Statistics Panel",
            Cmd::BoxSelectTool => "Spectral Box Selection Tool",
            Cmd::LassoTool => "Spectral Lasso Tool",
            Cmd::BrushTool => "Spectral Brush Tool",
            Cmd::SpotHealTool => "Spot Healing Brush Tool",
        }
    }

    pub fn group(self) -> &'static str {
        match self {
            Cmd::NewFile
            | Cmd::Open
            | Cmd::Save
            | Cmd::SaveAs
            | Cmd::SaveSelectionAs
            | Cmd::ExportMixdown
            | Cmd::ExportStems
            | Cmd::ExportSessionAudio => "File",
            Cmd::Undo
            | Cmd::Redo
            | Cmd::Cut
            | Cmd::Copy
            | Cmd::Paste
            | Cmd::Crop
            | Cmd::SelectAll
            | Cmd::Delete
            | Cmd::AddMarker
            | Cmd::ClearSelection
            | Cmd::KeyboardShortcuts
            | Cmd::Preferences
            | Cmd::SelStartLeft
            | Cmd::SelStartRight
            | Cmd::SelEndLeft
            | Cmd::SelEndRight
            | Cmd::Clipboard1
            | Cmd::Clipboard2
            | Cmd::Clipboard3
            | Cmd::Clipboard4
            | Cmd::Clipboard5 => "Edit",
            Cmd::SplitAtPlayhead
            | Cmd::DuplicateClips
            | Cmd::CopyClipsUp
            | Cmd::CopyClipsDown
            | Cmd::BounceTrack
            | Cmd::NudgeLeft
            | Cmd::NudgeRight
            | Cmd::NudgeLeft5
            | Cmd::NudgeRight5
            | Cmd::Prerender => "Multitrack",
            Cmd::Invert
            | Cmd::Reverse
            | Cmd::Silence
            | Cmd::FadeIn
            | Cmd::FadeOut
            | Cmd::MatchLoudness
            | Cmd::AutoHeal
            | Cmd::RepeatEffect
            | Cmd::RepeatEffectAdjust
            | Cmd::PluginManager => "Effects",
            Cmd::PlayStop
            | Cmd::Pause
            | Cmd::Record
            | Cmd::Loop
            | Cmd::ReturnOnStop
            | Cmd::ToStart
            | Cmd::ToEnd
            | Cmd::StopAtSelectionEnd => "Transport",
            Cmd::WaveformView
            | Cmd::MultitrackView
            | Cmd::ZoomIn
            | Cmd::ZoomOut
            | Cmd::ZoomFull
            | Cmd::ZoomSession
            | Cmd::ZoomSelection
            | Cmd::ZoomInVertical
            | Cmd::ZoomOutVertical
            | Cmd::ToggleLanes
            | Cmd::ToggleAllLanes
            | Cmd::ToggleLevelHud => "View",
            Cmd::MoveTool | Cmd::RazorTool | Cmd::TimeSelectTool => "Tools",
            Cmd::CheckForUpdates => "Help",
            Cmd::NewSession => "File",
            Cmd::Close => "File",
            Cmd::CloseFile => "File",
            Cmd::CloseAllFiles => "File",
            Cmd::CloseSession => "File",
            Cmd::CloseAllSessions => "File",
            Cmd::SaveAll => "File",
            Cmd::ImportFiles => "File",
            Cmd::ImportMidi => "File",
            Cmd::RestoreBackup => "File",
            Cmd::SessionProperties => "File",
            Cmd::ShowInFileManager => "File",
            Cmd::ExportOtio => "File",
            Cmd::ExportMidi => "File",
            Cmd::Exit => "File",
            Cmd::PasteToNew => "Edit",
            Cmd::MixPaste => "Edit",
            Cmd::CaptureNoisePrint => "Effects",
            Cmd::ReduceNoise => "Effects",
            Cmd::GenerateNoise => "Effects",
            Cmd::GenerateTones => "Effects",
            Cmd::GenerateSilence => "Effects",
            Cmd::ConvertToMono => "Edit",
            Cmd::InsertSessionClip => "Multitrack",
            Cmd::SyncRecordings => "Multitrack",
            Cmd::ResetLayout => "View",
            Cmd::ReportProblem => "Help",
            Cmd::About => "Help",
            Cmd::ToggleEditors => "View",
            Cmd::ToggleSpectral => "View",
            Cmd::PrevMarker => "Transport",
            Cmd::NextMarker => "Transport",
            Cmd::PlayheadToSelStart => "Transport",
            Cmd::PlayheadToSelEnd => "Transport",
            Cmd::RippleDeleteClips => "Multitrack",
            Cmd::RippleDeleteTime => "Multitrack",
            Cmd::ToggleSnapping => "Multitrack",
            Cmd::FollowPlayhead => "View",
            Cmd::AddAudioTrack => "Multitrack",
            Cmd::AddBusTrack => "Multitrack",
            Cmd::AddMidiTrack => "Multitrack",
            Cmd::DuplicateTrack => "Multitrack",
            Cmd::MuteClip => "Multitrack",
            Cmd::ResetMeters => "View",
            Cmd::ShowEditor => "Window",
            Cmd::ShowMixer => "Window",
            Cmd::ShowProperties => "Window",
            Cmd::ShowLoudness => "Window",
            Cmd::ShowRange => "Window",
            Cmd::ShowLevels => "Window",
            Cmd::ShowMarkers => "Window",
            Cmd::ShowFiles => "Window",
            Cmd::ShowEffects => "Window",
            Cmd::ShowPhase => "Window",
            Cmd::ShowSpectrum => "Window",
            Cmd::ShowStatistics => "Window",
            Cmd::BoxSelectTool => "Tools",
            Cmd::LassoTool => "Tools",
            Cmd::BrushTool => "Tools",
            Cmd::SpotHealTool => "Tools",
        }
    }

    /// Runs even while a text box has the keyboard (Save, Undo...).
    pub fn global(self) -> bool {
        matches!(
            self,
            Cmd::NewFile
                | Cmd::Open
                | Cmd::Save
                | Cmd::SaveAs
                | Cmd::Undo
                | Cmd::Redo
                | Cmd::Close
                | Cmd::Exit
        )
    }

    pub fn defaults(self) -> Vec<Binding> {
        use Key as K;
        let c = |k| Binding::ctrl(k);
        let p = |k| Binding::plain(k);
        let s = |k| Binding {
            shift: true,
            ..Binding::plain(k)
        };
        match self {
            Cmd::NewFile => vec![c(K::N)],
            Cmd::Open => vec![c(K::O)],
            Cmd::Save => vec![c(K::S)],
            Cmd::Undo => vec![c(K::Z)],
            Cmd::Redo => vec![
                Binding {
                    shift: true,
                    ..c(K::Z)
                },
                c(K::Y),
            ],
            Cmd::Cut => vec![c(K::X)],
            Cmd::Copy => vec![c(K::C)],
            Cmd::Paste => vec![c(K::V)],
            Cmd::Crop => vec![c(K::T)],
            Cmd::SelectAll => vec![c(K::A)],
            Cmd::Delete => vec![p(K::Delete), p(K::Backspace)],
            Cmd::AddMarker => vec![p(K::M)],
            Cmd::ClearSelection => vec![p(K::Escape)],
            Cmd::KeyboardShortcuts => vec![Binding {
                alt: true,
                ..p(K::K)
            }],
            Cmd::SplitAtPlayhead => vec![c(K::K)],
            Cmd::DuplicateClips => vec![c(K::D)],
            Cmd::CopyClipsUp => vec![Binding {
                alt: true,
                ..p(K::ArrowUp)
            }],
            Cmd::CopyClipsDown => vec![Binding {
                alt: true,
                ..p(K::ArrowDown)
            }],
            Cmd::AutoHeal => vec![c(K::U)],
            Cmd::PlayStop => vec![p(K::Space)],
            Cmd::Record => vec![Binding {
                shift: true,
                ..p(K::Space)
            }],
            Cmd::Loop => vec![c(K::L)],
            Cmd::ReturnOnStop => vec![Binding {
                shift: true,
                ..p(K::X)
            }],
            Cmd::ToStart => vec![p(K::Home)],
            Cmd::ToEnd => vec![p(K::End)],
            Cmd::WaveformView => vec![p(K::Num9)],
            Cmd::MultitrackView => vec![p(K::Num0)],
            Cmd::ZoomIn => vec![p(K::Equals), p(K::Plus)],
            Cmd::ZoomOut => vec![p(K::Minus)],
            Cmd::ZoomSession => vec![p(K::Backslash)],
            // Shift+\ (the key gives "|").
            Cmd::ZoomFull => vec![p(K::Pipe)],
            Cmd::ZoomInVertical => vec![Binding {
                alt: true,
                ..p(K::Equals)
            }],
            Cmd::ZoomOutVertical => vec![Binding {
                alt: true,
                ..p(K::Minus)
            }],
            Cmd::MoveTool => vec![p(K::V)],
            Cmd::RazorTool => vec![p(K::R)],
            Cmd::TimeSelectTool => vec![p(K::T)],
            Cmd::SaveAs => vec![Binding {
                shift: true,
                ..c(K::S)
            }],
            Cmd::RepeatEffect => vec![
                Binding {
                    shift: true,
                    ..p(K::R)
                },
                Binding {
                    shift: true,
                    ..c(K::R)
                },
            ],
            Cmd::RepeatEffectAdjust => vec![c(K::R)],
            Cmd::SaveSelectionAs => vec![Binding {
                alt: true,
                ..c(K::S)
            }],
            Cmd::SelStartLeft => vec![s(K::H)],
            Cmd::SelStartRight => vec![s(K::J)],
            Cmd::SelEndLeft => vec![s(K::K)],
            Cmd::SelEndRight => vec![s(K::L)],
            Cmd::Clipboard1 => vec![c(K::Num1)],
            Cmd::Clipboard2 => vec![c(K::Num2)],
            Cmd::Clipboard3 => vec![c(K::Num3)],
            Cmd::Clipboard4 => vec![c(K::Num4)],
            Cmd::Clipboard5 => vec![c(K::Num5)],
            Cmd::NudgeLeft => vec![Binding {
                alt: true,
                ..p(K::Comma)
            }],
            Cmd::NudgeRight => vec![Binding {
                alt: true,
                ..p(K::Period)
            }],
            Cmd::NudgeLeft5 => vec![Binding {
                alt: true,
                ..s(K::Comma)
            }],
            Cmd::NudgeRight5 => vec![Binding {
                alt: true,
                ..s(K::Period)
            }],
            Cmd::StopAtSelectionEnd => vec![s(K::V)],
            Cmd::ToggleLanes => vec![p(K::L)],
            Cmd::ToggleAllLanes => vec![Binding {
                alt: true,
                ..p(K::L)
            }],
            Cmd::NewSession => vec![Binding { shift: true, ..c(K::N) }],
            Cmd::Close => vec![c(K::W)],
            Cmd::CloseAllFiles => vec![Binding { shift: true, ..c(K::W) }],
            Cmd::ImportFiles => vec![c(K::I)],
            Cmd::Exit => vec![c(K::Q)],
            Cmd::PasteToNew => vec![Binding { shift: true, ..c(K::V) }],
            Cmd::MixPaste => vec![Binding { alt: true, ..c(K::V) }],
            Cmd::CaptureNoisePrint => vec![s(K::P)],
            Cmd::ReduceNoise => vec![Binding { shift: true, ..c(K::P) }],
            Cmd::PrevMarker => vec![Binding { alt: true, ..c(K::ArrowLeft) }],
            Cmd::NextMarker => vec![Binding { alt: true, ..c(K::ArrowRight) }],
            Cmd::RippleDeleteClips => vec![s(K::Delete)],
            Cmd::RippleDeleteTime => vec![Binding { shift: true, ..c(K::Delete) }],
            Cmd::AddAudioTrack => vec![Binding { shift: true, ..c(K::T) }],
            Cmd::AddBusTrack => vec![Binding { shift: true, ..c(K::B) }],
            Cmd::AddMidiTrack => vec![Binding { shift: true, ..c(K::M) }],
            Cmd::Preferences
            | Cmd::ToggleEditors
            | Cmd::ToggleSpectral
            | Cmd::PlayheadToSelStart
            | Cmd::PlayheadToSelEnd
            | Cmd::ToggleSnapping
            | Cmd::FollowPlayhead
            | Cmd::DuplicateTrack
            | Cmd::MuteClip
            | Cmd::ResetMeters
            | Cmd::ShowEditor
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
            | Cmd::ShowStatistics
            | Cmd::BoxSelectTool
            | Cmd::LassoTool
            | Cmd::BrushTool
            | Cmd::SpotHealTool
            | Cmd::CloseFile
            | Cmd::CloseSession
            | Cmd::CloseAllSessions
            | Cmd::SaveAll
            | Cmd::ImportMidi
            | Cmd::RestoreBackup
            | Cmd::SessionProperties
            | Cmd::ShowInFileManager
            | Cmd::ExportOtio
            | Cmd::ExportMidi
            | Cmd::GenerateNoise
            | Cmd::GenerateTones
            | Cmd::GenerateSilence
            | Cmd::ConvertToMono
            | Cmd::InsertSessionClip
            | Cmd::SyncRecordings
            | Cmd::ResetLayout
            | Cmd::ReportProblem
            | Cmd::About
            | Cmd::Pause
            | Cmd::Invert
            | Cmd::Reverse
            | Cmd::Silence
            | Cmd::FadeIn
            | Cmd::FadeOut
            | Cmd::MatchLoudness
            | Cmd::ZoomSelection
            | Cmd::ExportMixdown
            | Cmd::ExportStems
            | Cmd::BounceTrack
            // Left for the user to bind: plain letters play notes while the
            // Piano Roll has the keys, and the free Ctrl keys are kept for
            // the editing commands.
            | Cmd::ToggleLevelHud
            | Cmd::PluginManager
            | Cmd::ExportSessionAudio
            | Cmd::CheckForUpdates
            | Cmd::Prerender => Vec::new(),
        }
    }
}

impl Cmd {
    /// The key Adobe Audition (2023, Windows) gives the same command, from
    /// its default shortcut set; None when Audition has no such command.
    /// Tool letters (V, R, T) are the ones Audition's tool tips show.
    pub fn audition(self) -> Option<Vec<Binding>> {
        use Key as K;
        let b = |ctrl, alt, shift, key| Binding {
            ctrl,
            alt,
            shift,
            key,
        };
        let p = |k| Binding::plain(k);
        let c = |k| Binding::ctrl(k);
        let s = |k| b(false, false, true, k);
        let a = |k| b(false, true, false, k);
        let cs = |k| b(true, false, true, k);
        let ca = |k| b(true, true, false, k);
        let sa = |k| b(false, true, true, k);
        let csa = |k| b(true, true, true, k);
        Some(match self {
            Cmd::NewFile => vec![cs(K::N)],
            Cmd::NewSession => vec![c(K::N)],
            Cmd::Open => vec![c(K::O)],
            Cmd::Save => vec![c(K::S)],
            Cmd::SaveAs => vec![cs(K::S)],
            Cmd::SaveSelectionAs => vec![ca(K::S)],
            Cmd::SaveAll => vec![csa(K::S)],
            Cmd::Close => vec![c(K::W)],
            Cmd::CloseSession => vec![cs(K::W)],
            Cmd::ImportFiles => vec![c(K::I)],
            Cmd::ExportMixdown => vec![ca(K::B)],
            Cmd::Exit => vec![c(K::Q)],
            Cmd::Undo => vec![c(K::Z)],
            Cmd::Redo => vec![c(K::Y), cs(K::Z)],
            Cmd::Cut => vec![c(K::X)],
            Cmd::Copy => vec![c(K::C)],
            Cmd::Paste => vec![c(K::V)],
            Cmd::PasteToNew => vec![ca(K::V)],
            Cmd::MixPaste => vec![cs(K::V)],
            Cmd::Crop => vec![c(K::T)],
            Cmd::SelectAll => vec![c(K::A)],
            Cmd::ClearSelection => vec![cs(K::A), c(K::D), p(K::G)],
            Cmd::Delete => vec![p(K::Delete), p(K::Backspace)],
            Cmd::AddMarker => vec![p(K::M)],
            Cmd::KeyboardShortcuts => vec![a(K::K)],
            Cmd::Preferences => vec![c(K::Comma), p(K::F4)],
            Cmd::RepeatEffect => vec![s(K::R), cs(K::R), p(K::F3)],
            Cmd::RepeatEffectAdjust => vec![c(K::R), p(K::F2)],
            Cmd::SelStartLeft => vec![s(K::H)],
            Cmd::SelStartRight => vec![s(K::J)],
            Cmd::SelEndLeft => vec![s(K::K)],
            Cmd::SelEndRight => vec![s(K::L)],
            Cmd::Clipboard1 => vec![c(K::Num1)],
            Cmd::Clipboard2 => vec![c(K::Num2)],
            Cmd::Clipboard3 => vec![c(K::Num3)],
            Cmd::Clipboard4 => vec![c(K::Num4)],
            Cmd::Clipboard5 => vec![c(K::Num5)],
            Cmd::SplitAtPlayhead => vec![c(K::K), c(K::E)],
            Cmd::NudgeLeft => vec![a(K::Comma)],
            Cmd::NudgeRight => vec![a(K::Period)],
            Cmd::NudgeLeft5 => vec![sa(K::Comma)],
            Cmd::NudgeRight5 => vec![sa(K::Period)],
            Cmd::CopyClipsUp => vec![a(K::ArrowUp)],
            Cmd::CopyClipsDown => vec![a(K::ArrowDown)],
            Cmd::AutoHeal => vec![c(K::U)],
            Cmd::CaptureNoisePrint => vec![s(K::P)],
            Cmd::ReduceNoise => vec![cs(K::P)],
            Cmd::PlayStop => vec![p(K::Space)],
            Cmd::Record => vec![s(K::Space), c(K::Space)],
            Cmd::Pause => vec![cs(K::Space)],
            Cmd::Loop => vec![c(K::L)],
            Cmd::ReturnOnStop => vec![s(K::X)],
            Cmd::StopAtSelectionEnd => vec![s(K::V)],
            Cmd::ToStart => vec![p(K::Home)],
            Cmd::ToEnd => vec![p(K::End)],
            Cmd::WaveformView => vec![p(K::Num9)],
            Cmd::MultitrackView => vec![p(K::Num0)],
            Cmd::ZoomIn => vec![p(K::Equals), p(K::Plus)],
            Cmd::ZoomOut => vec![p(K::Minus)],
            Cmd::ZoomSession => vec![p(K::Backslash)],
            Cmd::ZoomFull => vec![c(K::Backslash)],
            Cmd::ZoomSelection => vec![s(K::S)],
            Cmd::ZoomInVertical => vec![a(K::Equals)],
            Cmd::ZoomOutVertical => vec![a(K::Minus)],
            Cmd::ToggleLevelHud => vec![s(K::U)],
            Cmd::MoveTool => vec![p(K::V)],
            Cmd::RazorTool => vec![p(K::R)],
            Cmd::TimeSelectTool => vec![p(K::T)],
            Cmd::DuplicateClips => vec![],
            Cmd::ToggleEditors => vec![p(K::Num1)],
            Cmd::ToggleSpectral => vec![s(K::D), p(K::F9)],
            Cmd::PrevMarker => vec![ca(K::ArrowLeft)],
            Cmd::NextMarker => vec![ca(K::ArrowRight)],
            Cmd::PlayheadToSelStart => vec![p(K::Q)],
            Cmd::PlayheadToSelEnd => vec![p(K::W)],
            Cmd::RippleDeleteClips => vec![s(K::Delete), s(K::Backspace)],
            Cmd::RippleDeleteTime => vec![cs(K::Delete), cs(K::Backspace)],
            Cmd::ToggleSnapping => vec![p(K::S)],
            Cmd::FollowPlayhead => vec![p(K::A)],
            Cmd::AddAudioTrack => vec![a(K::A)],
            Cmd::AddBusTrack => vec![a(K::B)],
            Cmd::AddMidiTrack => vec![a(K::M)],
            Cmd::DuplicateTrack => vec![sa(K::D)],
            Cmd::MuteClip => vec![c(K::M)],
            Cmd::ResetMeters => vec![a(K::C)],
            Cmd::ShowEditor => vec![a(K::Num1)],
            Cmd::ShowMixer => vec![a(K::Num2)],
            Cmd::ShowProperties => vec![a(K::Num3)],
            Cmd::ShowLoudness => vec![a(K::Num5)],
            Cmd::ShowRange => vec![a(K::Num6)],
            Cmd::ShowLevels => vec![a(K::Num7)],
            Cmd::ShowMarkers => vec![a(K::Num8)],
            Cmd::ShowFiles => vec![a(K::Num9)],
            Cmd::ShowEffects => vec![a(K::Num0)],
            Cmd::ShowPhase => vec![a(K::X)],
            Cmd::ShowSpectrum => vec![a(K::Z)],
            Cmd::ShowStatistics => vec![ca(K::A)],
            Cmd::BoxSelectTool => vec![p(K::E)],
            Cmd::LassoTool => vec![p(K::D)],
            Cmd::BrushTool => vec![p(K::P)],
            Cmd::SpotHealTool => vec![p(K::B)],
            _ => return None,
        })
    }
}

/// One key combination. Ctrl is the command key (Cmd on a Mac).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Binding {
    pub fn plain(key: Key) -> Binding {
        Binding {
            ctrl: false,
            shift: false,
            alt: false,
            key,
        }
    }

    pub fn ctrl(key: Key) -> Binding {
        Binding {
            ctrl: true,
            ..Binding::plain(key)
        }
    }

    pub fn from_event(key: Key, m: Modifiers) -> Binding {
        Binding {
            ctrl: m.command || m.ctrl,
            shift: m.shift,
            alt: m.alt,
            key,
        }
    }

    pub fn modifiers(self) -> Modifiers {
        let mut m = if self.ctrl {
            Modifiers::COMMAND
        } else {
            Modifiers::NONE
        };
        m.shift = self.shift;
        m.alt = self.alt;
        m
    }

    /// How many modifiers it needs: the more, the sooner it is tried, so
    /// Ctrl+Shift+Z is never taken for Ctrl+Z.
    fn weight(self) -> u8 {
        self.ctrl as u8 + self.shift as u8 + self.alt as u8
    }

    /// Reads "Ctrl+Shift+Z" and the like.
    pub fn parse(s: &str) -> Option<Binding> {
        let mut b = Binding::plain(Key::Space);
        let mut key = None;
        for part in s.split('+') {
            let part = part.trim();
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "cmd" | "command" => b.ctrl = true,
                "shift" => b.shift = true,
                "alt" | "option" => b.alt = true,
                "" => key = Some(Key::Plus),
                _ => key = Some(Key::from_name(part)?),
            }
        }
        b.key = key?;
        Some(b)
    }
}

impl std::fmt::Display for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.ctrl {
            f.write_str(if cfg!(target_os = "macos") {
                "Cmd+"
            } else {
                "Ctrl+"
            })?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        f.write_str(self.key.name())
    }
}

/// A built-in set of keys a preset starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum KeySet {
    #[default]
    AudiForm,
    Audition,
}

impl KeySet {
    pub const ALL: [KeySet; 2] = [KeySet::AudiForm, KeySet::Audition];

    /// The preset's name in the list (read-only presets).
    pub fn name(self) -> &'static str {
        match self {
            KeySet::AudiForm => "AudiForm 2 Default",
            KeySet::Audition => "Audition Style",
        }
    }

    pub fn keys(self, cmd: Cmd) -> Vec<Binding> {
        match self {
            KeySet::AudiForm => cmd.defaults(),
            KeySet::Audition => match cmd.audition() {
                Some(v) => v,
                // No Audition key for it: AudiForm 2's own, where Audition
                // doesn't use that key for something else.
                None => {
                    let taken: Vec<Binding> =
                        Cmd::ALL.iter().filter_map(|c| c.audition()).flatten().collect();
                    cmd.defaults()
                        .into_iter()
                        .filter(|b| !taken.contains(b))
                        .collect()
                }
            },
        }
    }

    fn map(self) -> BTreeMap<Cmd, Vec<Binding>> {
        Cmd::ALL.iter().map(|&c| (c, self.keys(c))).collect()
    }
}

/// Every command's keys, and the preset they came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    binds: BTreeMap<Cmd, Vec<Binding>>,
    /// The built-in set commands fall back to (and Reset goes back to).
    pub base: KeySet,
    /// The chosen preset: a built-in set's name or one the user saved.
    pub preset: String,
    /// The preset's own keys, to tell when they have been changed.
    pristine: BTreeMap<Cmd, Vec<Binding>>,
}

impl Default for Keymap {
    fn default() -> Keymap {
        Keymap::of(KeySet::AudiForm)
    }
}

/// The saved form of the keys: command name to its keys as text.
type Saved = BTreeMap<Cmd, Vec<String>>;

#[derive(Serialize, Deserialize)]
struct SavedFile {
    #[serde(default)]
    preset: String,
    #[serde(default)]
    base: KeySet,
    keys: BTreeMap<String, Vec<String>>,
    /// The preset's own keys, when they have been changed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pristine: Option<BTreeMap<String, Vec<String>>>,
}

fn read_keys(base: KeySet, raw: &BTreeMap<String, Vec<String>>) -> BTreeMap<Cmd, Vec<Binding>> {
    let mut binds = base.map();
    // Read loosely: an unknown command (from a later version) is skipped
    // rather than losing the whole file.
    for (name, keys) in raw {
        let Ok(cmd) = serde_json::from_value::<Cmd>(serde_json::Value::String(name.clone())) else {
            continue;
        };
        binds.insert(cmd, keys.iter().filter_map(|k| Binding::parse(k)).collect());
    }
    binds
}

fn write_keys(binds: &BTreeMap<Cmd, Vec<Binding>>) -> Saved {
    binds
        .iter()
        .map(|(c, v)| (*c, v.iter().map(|b| b.to_string()).collect()))
        .collect()
}

impl Keymap {
    /// A built-in set, unchanged.
    pub fn of(set: KeySet) -> Keymap {
        let binds = set.map();
        Keymap {
            pristine: binds.clone(),
            binds,
            base: set,
            preset: set.name().to_string(),
        }
    }

    pub fn path() -> std::path::PathBuf {
        crate::state::data_dir().join("keymap.json")
    }

    /// The folder of the presets the user saved.
    pub fn presets_dir() -> std::path::PathBuf {
        crate::state::data_dir().join("keymaps")
    }

    /// The saved map, or the defaults. Commands the file does not name
    /// keep their preset's keys.
    pub fn load() -> Keymap {
        std::fs::read_to_string(Keymap::path())
            .ok()
            .and_then(|s| Keymap::from_json(&s))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let p = Keymap::path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, self.to_json());
    }

    pub fn to_json(&self) -> String {
        let to_strings = |m: &BTreeMap<Cmd, Vec<Binding>>| -> BTreeMap<String, Vec<String>> {
            write_keys(m)
                .into_iter()
                .map(|(c, v)| (format!("{c:?}"), v))
                .collect()
        };
        let file = SavedFile {
            preset: self.preset.clone(),
            base: self.base,
            keys: to_strings(&self.binds),
            pristine: self.is_custom().then(|| to_strings(&self.pristine)),
        };
        serde_json::to_string_pretty(&file).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Option<Keymap> {
        if let Ok(f) = serde_json::from_str::<SavedFile>(s) {
            let binds = read_keys(f.base, &f.keys);
            let pristine = match &f.pristine {
                Some(p) => read_keys(f.base, p),
                None => binds.clone(),
            };
            let preset = if f.preset.is_empty() {
                f.base.name().to_string()
            } else {
                f.preset
            };
            return Some(Keymap {
                binds,
                base: f.base,
                preset,
                pristine,
            });
        }
        // The first versions saved only the keys, over AudiForm 2's own.
        let raw: BTreeMap<String, Vec<String>> = serde_json::from_str(s).ok()?;
        let mut km = Keymap::default();
        km.binds = read_keys(KeySet::AudiForm, &raw);
        Some(km)
    }

    /// True once a key differs from the chosen preset's.
    pub fn is_custom(&self) -> bool {
        self.binds != self.pristine
    }

    /// The presets the user saved, by name.
    pub fn user_presets() -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(Keymap::presets_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                (p.extension()? == "json").then(|| p.file_stem()?.to_str().map(String::from))?
            })
            .collect();
        v.sort_by_key(|s| s.to_lowercase());
        v
    }

    fn preset_file(name: &str) -> std::path::PathBuf {
        let safe: String = name
            .chars()
            .map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c })
            .collect();
        Keymap::presets_dir().join(format!("{}.json", safe.trim()))
    }

    /// Saves the keys as a preset of the user's, which becomes the chosen one.
    pub fn save_as(&mut self, name: &str) -> std::io::Result<()> {
        let name = name.trim();
        self.preset = name.to_string();
        self.pristine = self.binds.clone();
        std::fs::create_dir_all(Keymap::presets_dir())?;
        std::fs::write(Keymap::preset_file(name), self.to_json())
    }

    /// Switches to a preset: a built-in set's name or a saved one.
    pub fn choose(&mut self, name: &str) -> bool {
        if let Some(set) = KeySet::ALL.into_iter().find(|s| s.name() == name) {
            *self = Keymap::of(set);
            return true;
        }
        let Some(mut km) = std::fs::read_to_string(Keymap::preset_file(name))
            .ok()
            .and_then(|s| Keymap::from_json(&s))
        else {
            return false;
        };
        km.preset = name.to_string();
        km.pristine = km.binds.clone();
        *self = km;
        true
    }

    /// Deletes a saved preset (never a built-in one). The keys in use stay
    /// as they are, now counted as changes to the set it started from.
    pub fn delete_preset(&mut self, name: &str) {
        if KeySet::ALL.iter().any(|s| s.name() == name) {
            return;
        }
        let _ = std::fs::remove_file(Keymap::preset_file(name));
        if self.preset == name {
            self.preset = self.base.name().to_string();
            self.pristine = self.base.map();
        }
    }

    /// Every command and its keys as text, for the clipboard.
    pub fn listing(&self, label: impl Fn(&str) -> String) -> String {
        let mut out = String::new();
        let mut group = "";
        for &c in Cmd::ALL {
            if c.group() != group {
                group = c.group();
                out.push_str(&format!("\n{}\n", label(group)));
            }
            let keys: Vec<String> = self.get(c).iter().map(|b| b.to_string()).collect();
            out.push_str(&format!("{}\t{}\n", label(c.label()), keys.join(", ")));
        }
        out.trim_start().to_string()
    }

    /// Takes a key off every command (Clear on the keyboard).
    pub fn clear_binding(&mut self, b: Binding) {
        for v in self.binds.values_mut() {
            v.retain(|x| *x != b);
        }
    }

    /// Gives `cmd` the key, taking it off any command that had it.
    pub fn transfer(&mut self, cmd: Cmd, slot: usize, b: Binding) {
        for (c, v) in self.binds.iter_mut() {
            if *c != cmd {
                v.retain(|x| *x != b);
            }
        }
        self.set(cmd, slot, b);
    }

    pub fn get(&self, cmd: Cmd) -> &[Binding] {
        self.binds.get(&cmd).map_or(&[], Vec::as_slice)
    }

    /// The first key, as menus show it.
    pub fn text(&self, cmd: Cmd) -> String {
        self.get(cmd)
            .first()
            .map(|b| b.to_string())
            .unwrap_or_default()
    }

    /// The command a key runs.
    pub fn lookup(&self, b: Binding) -> Option<Cmd> {
        self.binds
            .iter()
            .find(|(_, v)| v.contains(&b))
            .map(|(c, _)| *c)
    }

    /// Other commands using the same key as `cmd`'s binding `b`.
    pub fn clashes(&self, cmd: Cmd, b: Binding) -> Vec<Cmd> {
        self.binds
            .iter()
            .filter(|(c, v)| **c != cmd && v.contains(&b))
            .map(|(c, _)| *c)
            .collect()
    }

    /// Every key used by more than one command.
    pub fn conflicts(&self) -> Vec<(Binding, Vec<Cmd>)> {
        let mut seen: Vec<(Binding, Vec<Cmd>)> = Vec::new();
        for (c, v) in &self.binds {
            for b in v {
                match seen.iter_mut().find(|(x, _)| x == b) {
                    Some((_, cmds)) => cmds.push(*c),
                    None => seen.push((*b, vec![*c])),
                }
            }
        }
        seen.retain(|(_, cmds)| cmds.len() > 1);
        seen
    }

    /// Sets `cmd`'s binding number `slot` (or adds one past the end).
    pub fn set(&mut self, cmd: Cmd, slot: usize, b: Binding) {
        let v = self.binds.entry(cmd).or_default();
        if slot < v.len() {
            v[slot] = b;
        } else if !v.contains(&b) {
            v.push(b);
        }
    }

    pub fn remove(&mut self, cmd: Cmd, slot: usize) {
        if let Some(v) = self.binds.get_mut(&cmd) {
            if slot < v.len() {
                v.remove(slot);
            }
        }
    }

    /// Back to the chosen preset's keys for `cmd`.
    pub fn reset(&mut self, cmd: Cmd) {
        let v = self.preset_keys(cmd).to_vec();
        self.binds.insert(cmd, v);
    }

    /// The chosen preset's own keys for `cmd`.
    pub fn preset_keys(&self, cmd: Cmd) -> &[Binding] {
        self.pristine.get(&cmd).map_or(&[], Vec::as_slice)
    }

    /// Every key back to the chosen preset's.
    pub fn reset_all(&mut self) {
        self.binds = self.pristine.clone();
    }

    /// Every (key, command), the keys needing the most modifiers first.
    pub fn dispatch_order(&self) -> Vec<(Binding, Cmd)> {
        let mut v: Vec<(Binding, Cmd)> = self
            .binds
            .iter()
            .flat_map(|(c, bs)| bs.iter().map(move |b| (*b, *c)))
            .collect();
        v.sort_by_key(|(b, _)| std::cmp::Reverse(b.weight()));
        v
    }

    /// The commands pressed this frame (their keys are consumed). With
    /// `typing`, only the global ones (Save, Undo...) are taken.
    pub fn pressed(&self, ctx: &egui::Context, typing: bool) -> Vec<Cmd> {
        let mut out = Vec::new();
        ctx.input_mut(|i| {
            for (b, c) in self.dispatch_order() {
                if typing && !c.global() {
                    continue;
                }
                if i.consume_key(b.modifiers(), b.key) {
                    out.push(c);
                }
            }
            // egui hands Ctrl+X / C / V over as Cut / Copy / Paste events,
            // never as key presses: they run what those keys are bound to.
            if typing {
                return;
            }
            let mut found = Vec::new();
            i.events.retain(|e| {
                let key = match e {
                    egui::Event::Cut => Key::X,
                    egui::Event::Copy => Key::C,
                    egui::Event::Paste(_) => Key::V,
                    _ => return true,
                };
                match self.lookup(Binding::ctrl(key)) {
                    Some(c) => {
                        found.push(c);
                        false
                    }
                    None => true,
                }
            });
            for c in found {
                if !out.contains(&c) {
                    out.push(c);
                }
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_and_paste_events_run_what_ctrl_c_and_v_are_bound_to() {
        let ctx = egui::Context::default();
        let run = |typing: bool, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                events,
                ..Default::default()
            };
            ctx.begin_pass(raw);
            let out = Keymap::default().pressed(&ctx, typing);
            let _ = ctx.end_pass();
            out
        };
        let got = run(
            false,
            vec![
                egui::Event::Copy,
                egui::Event::Cut,
                egui::Event::Paste("x".into()),
            ],
        );
        assert_eq!(got, vec![Cmd::Copy, Cmd::Cut, Cmd::Paste]);
        // A text field being typed in keeps them.
        assert!(run(true, vec![egui::Event::Copy]).is_empty());
    }

    #[test]
    fn close_and_paste_to_new_have_the_usual_keys() {
        let km = Keymap::default();
        let shift = |b: Binding| Binding { shift: true, ..b };
        assert_eq!(km.lookup(Binding::ctrl(Key::W)), Some(Cmd::Close));
        assert_eq!(
            km.lookup(shift(Binding::ctrl(Key::W))),
            Some(Cmd::CloseAllFiles)
        );
        assert_eq!(
            km.lookup(shift(Binding::ctrl(Key::V))),
            Some(Cmd::PasteToNew)
        );
        assert_eq!(km.lookup(Binding::ctrl(Key::Q)), Some(Cmd::Exit));
        // Every command is in the list, so every one can be bound.
        for c in [
            Cmd::CloseFile,
            Cmd::CloseSession,
            Cmd::CloseAllSessions,
            Cmd::SaveAll,
        ] {
            assert!(Cmd::ALL.contains(&c));
        }
    }

    #[test]
    fn the_defaults_have_no_conflicts() {
        assert!(Keymap::default().conflicts().is_empty());
    }

    /// Each kind of track has a key of its own, in both sets.
    #[test]
    fn adding_a_track_has_a_key() {
        let ctrl_shift = |k| Binding { shift: true, ..Binding::ctrl(k) };
        let alt = |k| Binding { alt: true, ..Binding::plain(k) };
        let km = Keymap::default();
        assert_eq!(km.lookup(ctrl_shift(Key::T)), Some(Cmd::AddAudioTrack));
        assert_eq!(km.lookup(ctrl_shift(Key::B)), Some(Cmd::AddBusTrack));
        assert_eq!(km.lookup(ctrl_shift(Key::M)), Some(Cmd::AddMidiTrack));
        let km = Keymap::of(KeySet::Audition);
        assert_eq!(km.lookup(alt(Key::A)), Some(Cmd::AddAudioTrack));
        assert_eq!(km.lookup(alt(Key::B)), Some(Cmd::AddBusTrack));
        assert_eq!(km.lookup(alt(Key::M)), Some(Cmd::AddMidiTrack));
    }

    #[test]
    fn the_audition_set_has_no_conflicts_and_audition_keys() {
        let km = Keymap::of(KeySet::Audition);
        assert!(km.conflicts().is_empty(), "{:?}", km.conflicts());
        let alt = |k| Binding { alt: true, ..Binding::plain(k) };
        let ctrl_alt = |k| Binding { alt: true, ..Binding::ctrl(k) };
        assert_eq!(km.lookup(Binding::plain(Key::Num1)), Some(Cmd::ToggleEditors));
        assert_eq!(km.lookup(Binding::ctrl(Key::N)), Some(Cmd::NewSession));
        assert_eq!(km.lookup(ctrl_alt(Key::V)), Some(Cmd::PasteToNew));
        assert_eq!(km.lookup(Binding { shift: true, ..Binding::ctrl(Key::V) }), Some(Cmd::MixPaste));
        assert_eq!(km.lookup(alt(Key::Num2)), Some(Cmd::ShowMixer));
        assert_eq!(km.lookup(Binding::plain(Key::S)), Some(Cmd::ToggleSnapping));
        // Commands Audition lacks keep AudiForm 2's key where it is free.
        assert_eq!(km.get(Cmd::ToggleLanes), Cmd::ToggleLanes.defaults().as_slice());
        assert!(km.get(Cmd::DuplicateClips).is_empty());
    }

    #[test]
    fn a_preset_remembers_its_set_and_tells_changes_apart() {
        let mut km = Keymap::of(KeySet::Audition);
        assert!(!km.is_custom());
        km.set(Cmd::Invert, 0, Binding::ctrl(Key::F5));
        assert!(km.is_custom());
        let back = Keymap::from_json(&km.to_json()).unwrap();
        assert_eq!(back, km);
        assert_eq!(back.base, KeySet::Audition);
        back.clone().reset_all();
        km.reset_all();
        assert!(!km.is_custom());
        assert_eq!(km, Keymap::of(KeySet::Audition));
    }

    #[test]
    fn the_first_saved_format_still_loads() {
        let km = Keymap::from_json(r#"{"Save":["Ctrl+W"]}"#).unwrap();
        assert_eq!(km.base, KeySet::AudiForm);
        assert_eq!(km.get(Cmd::Save), &[Binding::ctrl(Key::W)]);
        assert!(km.is_custom());
    }

    #[test]
    fn moving_a_key_takes_it_off_the_other_command() {
        let mut km = Keymap::default();
        km.transfer(Cmd::Invert, 0, Binding::ctrl(Key::S));
        assert_eq!(km.lookup(Binding::ctrl(Key::S)), Some(Cmd::Invert));
        assert!(km.get(Cmd::Save).is_empty());
        km.clear_binding(Binding::ctrl(Key::S));
        assert_eq!(km.lookup(Binding::ctrl(Key::S)), None);
        assert!(km.listing(|s| s.to_string()).contains("Invert	
"));
    }

    #[test]
    fn every_binding_reads_back_from_its_text() {
        for c in Cmd::ALL {
            for b in c.defaults().into_iter().chain(c.audition().unwrap_or_default()) {
                assert_eq!(Binding::parse(&b.to_string()), Some(b), "{b}");
            }
        }
    }

    #[test]
    fn a_saved_map_loads_back_the_same() {
        let mut km = Keymap::default();
        km.set(Cmd::Invert, 0, Binding::ctrl(Key::I));
        km.remove(Cmd::Delete, 1);
        let back = Keymap::from_json(&km.to_json()).unwrap();
        assert_eq!(back, km);
    }

    #[test]
    fn unknown_commands_in_the_file_are_skipped() {
        let km = Keymap::from_json(r#"{"NoSuchThing":["Ctrl+Q"],"Save":["Ctrl+W"]}"#).unwrap();
        assert_eq!(km.get(Cmd::Save), &[Binding::ctrl(Key::W)]);
        assert_eq!(km.get(Cmd::Open), &[Binding::ctrl(Key::O)]);
    }

    #[test]
    fn rebinding_changes_what_a_key_runs() {
        let mut km = Keymap::default();
        assert_eq!(km.lookup(Binding::ctrl(Key::S)), Some(Cmd::Save));
        km.set(Cmd::Save, 0, Binding::ctrl(Key::W));
        assert_eq!(km.lookup(Binding::ctrl(Key::W)), Some(Cmd::Save));
        assert_eq!(km.lookup(Binding::ctrl(Key::S)), None);
        assert_eq!(km.text(Cmd::Save), Binding::ctrl(Key::W).to_string());
    }

    #[test]
    fn a_clash_is_reported() {
        let mut km = Keymap::default();
        km.set(Cmd::Invert, 0, Binding::ctrl(Key::S));
        assert_eq!(
            km.clashes(Cmd::Invert, Binding::ctrl(Key::S)),
            vec![Cmd::Save]
        );
        assert_eq!(km.conflicts().len(), 1);
        km.reset(Cmd::Invert);
        assert!(km.conflicts().is_empty());
    }

    #[test]
    fn more_specific_keys_are_tried_first() {
        let order = Keymap::default().dispatch_order();
        let redo = order
            .iter()
            .position(|(b, _)| b.ctrl && b.shift && b.key == Key::Z)
            .unwrap();
        let undo = order
            .iter()
            .position(|(b, _)| *b == Binding::ctrl(Key::Z))
            .unwrap();
        assert!(redo < undo);
    }
}
