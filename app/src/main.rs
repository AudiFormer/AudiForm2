// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod af1_import;
mod app_icon;
mod ara_tracks;
mod archive;
mod backlit;
mod caustics;
mod chapters;
mod classic_themes;
mod clip_lanes;
mod clip_ops;
mod clip_props;
mod corners;
mod crash_report;
mod desktop_entry;
mod diagnostics;
mod dir_cache;
mod dropouts;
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
mod guide;
mod hud;
mod hwcursor;
mod inspector;
mod instrument_picker;
mod instruments;
mod jingles;
mod keymap;
mod lane_menu;
mod layers;
mod level_hud;
mod linked;
mod linux_desktop;
mod loudness_meter;
mod mall_life;
mod marker;
mod mem_bench;
mod memstat;
mod meters;
mod midi_in;
mod midi_lanes;
mod mixing;
mod multitrack;
mod native_plugins;
mod new_dialogs;
mod noise_print;
mod overlap;
mod overview;
mod panels;
mod perf_bench;
mod phasewheel;
mod piano_snap;
mod piano_tune;
mod pianoroll;
mod pictures;
mod pitch_editor;
mod plugin_editor;
mod plugin_face;
mod plugin_manager;
mod plugin_view;
mod plugins;
mod podcast_tools;
mod pointers;
mod prerender;
mod preset_picker;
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
mod shortcuts_ui;
mod skin;
#[cfg(test)]
mod snapshot;
mod space;
mod space_export;
mod spatialize_ui;
mod speakers;
mod spectral_repair;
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
mod undo_audio;
mod updater;
mod video;
mod visualizer;
mod voice_denoise;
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
    let _ = STARTED.set(std::time::Instant::now());
    // Started again as a VST3 plug-in host or scanner (see af2-vst3).
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some(code) = af2_vst3::main_with_args(&args) {
        af2_vst3::exit_now(code);
    }
    // Settings from before 2.0.4 move from <data>/Audiform2 to
    // <data>/Audiform2 before anything reads or writes them.
    let data = state::data_dir();
    // Crash reports: what the last run left behind, and a mark for this one.
    crash_report::start(&data);
    // The interface language: AF2_LANG (a code such as "de"), when set,
    // wins over Settings > Appearance > Language.
    i18n::set(
        std::env::var("AF2_LANG")
            .ok()
            .or(settings::Prefs::load().language)
            .as_deref(),
    );
    fx::register();
    plugins::init();
    native_plugins::init();
    let files: Vec<std::path::PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    let r = run_any(renderers(), files);
    // Reaching here is not a crash.
    crash_report::finish();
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

/// One way to draw the window: OpenGL (glow) or wgpu over these backends.
type Way = (eframe::Renderer, eframe::wgpu::Backends);

/// The ways to try, best first. AF2_RENDERER (`glow`, `dx12`, `vulkan`,
/// `wgpu-gl` or `wgpu`), or else WGPU_BACKEND, wins over the choice in
/// Preferences. OpenGL always comes last, for machines whose driver has no
/// DirectX 12 or Vulkan (old or virtual machines).
fn renderers() -> Vec<Way> {
    use eframe::wgpu::Backends;
    use eframe::Renderer::{Glow, Wgpu};
    let wgpu_auto = || {
        if let Some(b) = eframe::wgpu::util::backend_bits_from_env() {
            vec![(Wgpu, b)]
        } else if cfg!(windows) {
            // Vulkan first: on an RTX 4070 SUPER it commits about 150 MB
            // where DirectX 12 commits about 240 MB (the driver's), with
            // the same pixels and pace. DirectX 12 next, for machines with
            // no Vulkan driver. Only the one tried is started: wgpu's GL
            // started alongside, as before, cost about 30 MB more.
            vec![(Wgpu, Backends::VULKAN), (Wgpu, Backends::DX12)]
        } else {
            vec![(Wgpu, Backends::PRIMARY | Backends::GL)]
        }
    };
    let mut ways = match std::env::var("AF2_RENDERER").map(|v| v.to_ascii_lowercase()) {
        Ok(v) if v == "glow" => vec![],
        Ok(v) if v == "dx12" => vec![(Wgpu, Backends::DX12)],
        Ok(v) if v == "vulkan" => vec![(Wgpu, Backends::VULKAN)],
        Ok(v) if v == "wgpu-gl" => vec![(Wgpu, Backends::GL)],
        Ok(_) => wgpu_auto(),
        Err(_) if settings::Prefs::load().renderer == settings::Renderer::Glow => vec![],
        Err(_) => wgpu_auto(),
    };
    ways.push((Glow, Backends::empty()));
    ways
}

fn run_any(ways: Vec<Way>, files: Vec<std::path::PathBuf>) -> eframe::Result<()> {
    let mut r = Ok(());
    for (i, &way) in ways.iter().enumerate() {
        if i > 0 {
            if let Err(e) = &r {
                let name = |w: Way| match w.0 {
                    eframe::Renderer::Glow => "OpenGL".to_string(),
                    _ => format!("wgpu {:?}", w.1),
                };
                eprintln!(
                    "{} could not start ({e}); trying {}",
                    name(ways[i - 1]),
                    name(way)
                );
            }
        }
        r = run(way, files.clone());
        if r.is_ok() {
            break;
        }
    }
    r
}

fn run((renderer, backends): Way, files: Vec<std::path::PathBuf>) -> eframe::Result<()> {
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
        wgpu_options: wgpu_config(backends),
        vsync: !settings::Prefs::load().low_latency,
        ..Default::default()
    };
    eframe::run_native(
        "Audiform2",
        options,
        Box::new(move |cc| {
            // AF2_GPU_INFO=1 prints what draws the window, for comparing
            // backends.
            if std::env::var_os("AF2_GPU_INFO").is_some() {
                match &cc.wgpu_render_state {
                    Some(rs) => eprintln!(
                        "gpu: wgpu {}, format {:?}, ready after {:.0} ms",
                        eframe::egui_wgpu::adapter_info_summary(&rs.adapter.get_info()),
                        rs.target_format,
                        STARTED
                            .get()
                            .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1e3)
                    ),
                    None => eprintln!(
                        "gpu: OpenGL (glow), ready after {:.0} ms",
                        STARTED
                            .get()
                            .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1e3)
                    ),
                }
            }
            if let Some(rs) = &cc.wgpu_render_state {
                crash_report::note(
                    "graphics",
                    &format!("wgpu {}", eframe::egui_wgpu::adapter_info_summary(&rs.adapter.get_info())),
                );
            } else {
                crash_report::note("graphics", "OpenGL (glow)");
            }
            Ok(Box::new(ui::App::new(cc, files)))
        }),
    )
}

/// How wgpu draws the window.
fn wgpu_config(backends: eframe::wgpu::Backends) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::wgpu;
    let base = eframe::egui_wgpu::WgpuConfiguration::default();
    let egui_device = base.device_descriptor.clone();
    // Small memory blocks: wgpu's default ("performance") reserves blocks of
    // 128 MB and more of mapped system memory for uploads, far beyond what
    // the window's textures need. AF2_GPU_MEMORY=performance puts them back.
    let hints =
        if std::env::var("AF2_GPU_MEMORY").is_ok_and(|v| v.eq_ignore_ascii_case("performance")) {
            wgpu::MemoryHints::Performance
        } else {
            wgpu::MemoryHints::MemoryUsage
        };
    eframe::egui_wgpu::WgpuConfiguration {
        supported_backends: backends,
        device_descriptor: std::sync::Arc::new(move |adapter| wgpu::DeviceDescriptor {
            memory_hints: hints.clone(),
            ..egui_device(adapter)
        }),
        desired_maximum_frame_latency: Some(1),
        // Low-latency drawing: present at once instead of waiting for
        // the refresh (the app caps the frame rate itself, ui.rs).
        present_mode: if settings::Prefs::load().low_latency {
            wgpu::PresentMode::AutoNoVsync
        } else {
            wgpu::PresentMode::AutoVsync
        },
        // A frame the window can't show (covered, timed out) is skipped by
        // egui after its vertices were already queued for upload; it is
        // logged once; the next frame sends them on (see `pace_gpu`).
        on_surface_error: {
            let base_err = base.on_surface_error.clone();
            std::sync::Arc::new(move |err| {
                let n = SKIPPED_FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if n == 0 {
                    af2_engine::health::log(&format!("graphics: a frame was skipped ({err:?})"));
                }
                base_err(err)
            })
        },
        ..base
    }
}

/// Frames egui skipped because the window's surface wasn't ready.
pub static SKIPPED_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Keeps the graphics card from falling far behind, and sends on uploads
/// a skipped frame left waiting. Called once a frame, before the window
/// is drawn.
///
/// Every frame egui writes its vertex and index buffers through the queue
/// (staging memory wgpu frees once the card has drawn that frame). Without
/// vsync (low-latency drawing) nothing made the app wait for the card, so
/// if the card fell behind, frame after frame of staging memory could pile
/// up until wgpu ran out ("Not enough memory left"). And when the window
/// can't give egui a picture (covered, timed out), egui skips the frame
/// after its writes were queued, without submitting them.
///
/// Each frame: an empty submit (sends on any waiting writes), a note
/// when the card has finished everything so far, and a poll that frees
/// what is done, none of which waits. Only with more than [`IN_FLIGHT_MAX`]
/// frames unfinished does the app wait for the card to catch up.
pub fn pace_gpu(frame: &eframe::Frame) {
    use std::sync::atomic::Ordering::Relaxed;
    let Some(rs) = frame.wgpu_render_state() else {
        return;
    };
    rs.queue.submit(std::iter::empty());
    IN_FLIGHT.fetch_add(1, Relaxed);
    rs.queue.on_submitted_work_done(|| {
        IN_FLIGHT.fetch_sub(1, Relaxed);
    });
    rs.device.poll(eframe::wgpu::Maintain::Poll);
    if IN_FLIGHT.load(Relaxed) > IN_FLIGHT_MAX {
        if !WAITED.swap(true, Relaxed) {
            af2_engine::health::log("graphics: the card fell behind; waiting for it");
        }
        rs.device.poll(eframe::wgpu::Maintain::Wait);
    }
}

/// Frames the card may be behind before the app waits for it.
const IN_FLIGHT_MAX: usize = 3;
/// Frames handed to the card and not yet finished (see [`pace_gpu`]).
static IN_FLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static WAITED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// When `main` began, for start-up timings (AF2_GPU_INFO, AF2_FRAME_STATS).
pub static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
