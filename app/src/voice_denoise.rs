// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! **Voice Denoise**, an optional download: DeepFilterNet3 takes the noise
//! out from under a voice as it plays. It is a native plug-in of our own
//! (`plugins/voice-denoise`), kept out of AudiForm 2 itself because its
//! model weighs about 8.5 MB. The Effects menu offers it under Noise
//! Reduction / Restoration; the first pick asks, then downloads it from
//! this version's GitHub release (checked against its published SHA-256)
//! into the plug-ins folder, where it loads like any native plug-in.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use af2_separation::{Progress, Shared};

use crate::i18n::tr;
use crate::state::State;

/// The plug-in's id (its `Info`).
pub const PLUGIN: &str = "org.audiform.voice-denoise";
pub const NAME: &str = "Voice Denoise";
/// Where the Effects menu lists it.
pub const CATEGORY: &str = "Noise Reduction / Restoration";

/// The plug-in's file on the release, for this system.
pub fn asset() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("af2-voice-denoise-windows-x64.dll")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("af2-voice-denoise-linux-x64.so")
    } else if cfg!(target_os = "macos") {
        Some("af2-voice-denoise-macos-universal.dylib")
    } else {
        None
    }
}

/// Its name in the plug-ins folder.
fn file_name() -> &'static str {
    if cfg!(windows) {
        "af2_voice_denoise.dll"
    } else if cfg!(target_os = "macos") {
        "libaf2_voice_denoise.dylib"
    } else {
        "libaf2_voice_denoise.so"
    }
}

fn url(asset: &str) -> String {
    format!(
        "https://github.com/AudiFormer/AudiForm2/releases/download/v{}/{asset}",
        env!("CARGO_PKG_VERSION")
    )
}

/// The effect id of the installed plug-in; None when it isn't installed.
pub fn installed() -> Option<String> {
    af2_native::manager()
        .find(PLUGIN)
        .map(|l| af2_native::effect_id(&l.info().id))
}

enum Phase {
    Idle,
    Ask,
    Busy {
        progress: Shared,
        cancel: Arc<AtomicBool>,
        result: Arc<Mutex<Option<Result<(), String>>>>,
    },
}

thread_local! {
    static PHASE: RefCell<Phase> = const { RefCell::new(Phase::Idle) };
}

/// Opens the offer to download it.
pub fn ask() {
    PHASE.with(|p| {
        let mut p = p.borrow_mut();
        if matches!(*p, Phase::Idle) {
            *p = Phase::Ask;
        }
    });
}

/// Downloads the plug-in into `<plug-ins folder>/voice-denoise/`.
fn fetch(p: &Shared, cancel: &AtomicBool) -> Result<(), String> {
    let asset = asset().ok_or_else(|| tr("Voice Denoise isn't made for this system.").to_string())?;
    let dir: PathBuf = crate::native_plugins::folder().join("voice-denoise");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let sum = dir.join("download.sha256");
    af2_separation::download(&url(&format!("{asset}.sha256")), &sum, "", cancel, p, 0)?;
    let sha = std::fs::read_to_string(&sum)
        .ok()
        .and_then(|t| af2_separation::parse_sha256(&t))
        .ok_or_else(|| tr("Voice Denoise's checksum could not be read.").to_string())?;
    let _ = std::fs::remove_file(&sum);
    af2_separation::download(&url(asset), &dir.join(file_name()), &sha, cancel, p, 0)
}

/// The offer and the download's progress, while either is up.
pub fn show(ctx: &egui::Context, st: &mut State) {
    let mut close = false;
    let mut start = false;
    let mut finished = None;
    PHASE.with(|ph| {
        let ph = ph.borrow();
        match &*ph {
            Phase::Idle => {}
            Phase::Ask => {
                egui::Window::new(tr(NAME))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.set_max_width(380.0);
                        ui.label(tr("Voice Denoise takes the noise out from under a voice as it plays: fans, hum, traffic, a busy room, even noise that changes. It is a neural network trained on speech (DeepFilterNet3), so it is made for talking, not singing."));
                        ui.add_space(6.0);
                        ui.label(tr("It is an optional download of about 10 MB from AudiForm 2's GitHub release, so it is only on computers that want it. It runs live in a rack like any effect."));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button(tr("Download")).clicked() {
                                start = true;
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                close = true;
                            }
                        });
                    });
            }
            Phase::Busy { progress, cancel, result } => {
                if let Some(r) = result.lock().ok().and_then(|mut g| g.take()) {
                    finished = Some(r);
                    return;
                }
                let (frac, status) = progress
                    .lock()
                    .map(|g| (g.fraction, g.status.clone()))
                    .unwrap_or_default();
                egui::Window::new(tr(NAME))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(tr("Downloading Voice Denoise"));
                        ui.add(egui::ProgressBar::new(frac).text(status).desired_width(300.0));
                        if ui.button(tr("Cancel")).clicked() {
                            cancel.store(true, Ordering::Relaxed);
                        }
                    });
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    });
    if close {
        PHASE.with(|p| *p.borrow_mut() = Phase::Idle);
    }
    if start {
        let progress: Shared = Arc::new(Mutex::new(Progress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(None));
        let (p, c, r) = (progress.clone(), cancel.clone(), result.clone());
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let out = fetch(&p, &c);
            if let Ok(mut g) = r.lock() {
                *g = Some(out);
            }
            ctx2.request_repaint();
        });
        PHASE.with(|ph| *ph.borrow_mut() = Phase::Busy { progress, cancel, result });
    }
    if let Some(r) = finished {
        PHASE.with(|p| *p.borrow_mut() = Phase::Idle);
        match r {
            Ok(()) => {
                crate::native_plugins::reload(st);
                if installed().is_some() {
                    st.toast(tr("Voice Denoise is installed: Effects > Noise Reduction / Restoration."));
                } else {
                    st.error(tr("Voice Denoise was downloaded but could not be loaded."));
                }
            }
            Err(e) if e == "Download cancelled." => {}
            Err(e) => st.error(format!("{}: {e}", tr("Voice Denoise could not be downloaded"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_download_is_named_apart_from_the_program() {
        // In-app updates install the asset ending `-windows-x64.exe`.
        let a = asset().unwrap();
        assert!(!a.ends_with("-windows-x64.exe"));
        assert!(url(a).starts_with("https://github.com/AudiFormer/AudiForm2/releases/download/v"));
        assert!(af2_separation::allowed(&url(a)));
    }
}
