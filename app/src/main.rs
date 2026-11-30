// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod af1_import;
mod app_icon;
mod archive;
mod backlit;
mod caustics;
mod chapters;
mod classic_themes;
mod clip_lanes;
mod clip_ops;
mod clip_props;
mod corners;
mod desktop_entry;
mod diagnostics;
mod dir_cache;
mod drum_roll;
mod drums_ui;
mod eq_editor;
mod export;
mod favorites;
#[cfg(test)]
mod feature_tests;
mod file_dialog;
mod files_panel;
mod fx;
mod fx_menu;
mod fx_windows;
mod generate_ui;
mod graph;
mod hud;
mod hwcursor;
mod inspector;
mod instrument_picker;
mod instruments;
mod jingles;
mod keymap;
mod lane_menu;
mod level_hud;
mod linked;
mod linux_desktop;
mod loudness_meter;
mod mall_life;
mod marker;
mod memstat;
mod meters;
mod midi_in;
mod midi_lanes;
mod mixing;
mod multitrack;
mod new_dialogs;
mod noise_print;
mod overlap;
mod overview;
mod panels;
mod phasewheel;
mod piano_snap;
mod piano_tune;
mod pianoroll;
mod pictures;
mod plugin_manager;
mod plugin_view;
mod plugins;
mod preset_picker;
mod podcast_tools;
mod pointers;
mod prerender;
mod quit_flow;
mod rack;
mod rack_builtins;
mod record_input;
mod retro;
mod ruler;
mod selfshot;
mod separation;
mod session_save;
mod sessions;
mod settings;
mod skin;
mod space;
mod space_export;
mod spatialize_ui;
mod spectral_select;
mod splash;
mod state;
mod sun;
mod synth_ui;
mod system_look;
mod tempo;
mod theme;
mod track_views;
mod transport;
mod tube_master_ui;
mod ui;
mod updater;
mod video;
mod visualizer;
mod wave_channels;
mod waveform;
mod wayland_dnd;
mod widgets;
mod wind;
mod window_memory;
mod workspace;
mod zoom;
mod zoom_bench;

fn main() -> eframe::Result<()> {
    // Started again as a VST3 plug-in host or scanner (see af2-vst3).
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some(code) = af2_vst3::main_with_args(&args) {
        af2_vst3::exit_now(code);
    }
    // Settings from before 2.0.4 move from <data>/Audiform2 to
    // <data>/Audiform2 before anything reads or writes them.
    let _ = state::data_dir();
    fx::register();
    plugins::init();
    let files: Vec<std::path::PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    // AF2_RENDERER, when set, wins over the choice in Preferences.
    let glow_first = match std::env::var("AF2_RENDERER") {
        Ok(v) => v.eq_ignore_ascii_case("glow"),
        Err(_) => settings::Prefs::load().renderer == settings::Renderer::Glow,
    };
    let first = if glow_first {
        eframe::Renderer::Glow
    } else {
        eframe::Renderer::Wgpu
    };
    let r = run_any(first, glow_first, files);
    // Closed and everything saved: end at once. Left to itself, Windows
    // then unloads every DLL, and an ASIO driver can take seconds over
    // that (the window gone, the app still running).
    if r.is_ok() {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        af2_vst3::exit_now(0);
    }
    r
}

fn run_any(
    first: eframe::Renderer,
    glow_first: bool,
    files: Vec<std::path::PathBuf>,
) -> eframe::Result<()> {
    match run(first, files.clone()) {
        // A machine whose graphics driver has no DirectX 12 / Vulkan (old
        // or virtual machines) still gets a window, through OpenGL.
        Err(e) if !glow_first => {
            eprintln!("wgpu could not start ({e}); using OpenGL");
            run(eframe::Renderer::Glow, files)
        }
        r => r,
    }
}

fn run(renderer: eframe::Renderer, files: Vec<std::path::PathBuf>) -> eframe::Result<()> {
    // The app ID matches the desktop entry, so Linux desktops show its icon.
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("AudiForm 2")
        .with_app_id("io.github.audiformer.AudiForm2");
    // The Zero Point icon until the theme's own is put up (app_icon.rs).
    if let Some(icon) = app_icon::default_icon_data() {
        viewport = viewport.with_icon(icon);
    }
    // The window as it was left last time (a screenshot run sets its own).
    match (selfshot::window_size(), window_memory::WindowMemory::load()) {
        (Some(size), _) => viewport = viewport.with_inner_size(size),
        (None, Some(m)) => {
            viewport = viewport
                .with_inner_size(m.size())
                .with_position([m.x, m.y])
                .with_maximized(m.maximized);
        }
        (None, None) => viewport = viewport.with_inner_size([1600.0, 940.0]),
    }
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_min_inner_size(window_memory::MIN)
            .with_drag_and_drop(true),
        // wgpu (DirectX 12, Vulkan or Metal) presents reliably on more
        // machines than OpenGL; AF2_RENDERER=glow switches back.
        renderer,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            desired_maximum_frame_latency: Some(1),
            // Low-latency drawing: present at once instead of waiting for
            // the refresh (the app caps the frame rate itself, ui.rs).
            present_mode: if settings::Prefs::load().low_latency {
                eframe::wgpu::PresentMode::AutoNoVsync
            } else {
                eframe::wgpu::PresentMode::AutoVsync
            },
            ..Default::default()
        },
        vsync: !settings::Prefs::load().low_latency,
        ..Default::default()
    };
    eframe::run_native(
        "Audiform2",
        options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, files)))),
    )
}
