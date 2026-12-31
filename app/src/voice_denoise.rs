// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! **Voice Denoise**, an optional download: DeepFilterNet3 takes the noise
//! out from under a voice as it plays. It is a native plug-in of our own
//! (`plugins/voice-denoise`), kept out of AudiForm 2 itself because its
//! model weighs about 8.5 MB. The Effects menu offers it under Noise
//! Reduction / Restoration; the first pick asks, then downloads it from
//! this version's GitHub release (checked against its published SHA-256)
//! into the plug-ins folder, where it loads like any native plug-in.
//!
//! The AI Stems panel (Demix) lists it too, in its Enhancement section: there it runs over a
//! whole file in this process ([`pass`]) and gives the clean voice and the
//! noise it took out, like the other denoise models.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use af2_core::AudioBuffer;
use af2_separation::{InProcess, Progress, Shared};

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

/// The block the offline pass feeds the plug-in.
const BLOCK: usize = 2048;

/// The Demix panel's run of it: each channel group (stereo, or one
/// channel) through a fresh copy of the plug-in at the file's rate, its
/// delay taken off, into "Clean" and "Removed noise" (what it took out:
/// the input less the clean sound).
pub fn pass() -> InProcess {
    pass_with(af2_native::manager().find(PLUGIN), Vec::new())
}

/// [`pass`] with `lib` as the plug-in and its parameters set to
/// `settings` (id, value) at the start; the rest keep their defaults.
fn pass_with(lib: Option<Arc<af2_native::Lib>>, settings: Vec<(u32, f32)>) -> InProcess {
    Box::new(move |input: &AudioBuffer, cancel: &AtomicBool, progress: &mut dyn FnMut(f32)| {
        let lib = lib
            .clone()
            .ok_or_else(|| tr("Voice Denoise is not installed.").to_string())?;
        let mut p = lib.loaded.create()?;
        if !p.prepare(input.rate as f64, BLOCK) {
            return Err(p.failure().unwrap_or_else(|| tr("Voice Denoise could not start.").into()));
        }
        let frames = input.frames();
        let delay = p.latency() as usize;
        let n = input.num_channels().clamp(1, 2);
        let side = |c: usize| &input.channels[c.min(n - 1)];
        let mut clean = AudioBuffer::new(input.rate, n, frames);
        let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]);
        let total = frames + delay;
        let events: Vec<af2_plugin::abi::Event> = settings
            .iter()
            .map(|&(id, value)| af2_plugin::abi::Event {
                offset: 0,
                kind: af2_plugin::abi::EVENT_PARAM,
                id,
                channel: 0,
                value,
                extra: 0.0,
            })
            .collect();
        let mut at = 0;
        while at < total {
            if cancel.load(Ordering::Relaxed) {
                return Err("Separation cancelled.".into());
            }
            let len = BLOCK.min(total - at);
            for (k, (a, b)) in l[..len].iter_mut().zip(&mut r[..len]).enumerate() {
                let i = at + k;
                *a = side(0).get(i).copied().unwrap_or(0.0);
                *b = side(1).get(i).copied().unwrap_or(0.0);
            }
            let ok = p.process(
                &mut [&mut l[..len], &mut r[..len]],
                if at == 0 { &events } else { &[] },
                &af2_plugin::abi::Transport::default(),
            );
            if !ok {
                return Err(p.failure().unwrap_or_else(|| tr("Voice Denoise stopped working.").into()));
            }
            // Output sample `at + k` belongs to input sample `at + k - delay`.
            for k in 0..len {
                let Some(i) = (at + k).checked_sub(delay) else { continue };
                if i < frames {
                    clean.channels[0][i] = l[k];
                    if n == 2 {
                        clean.channels[1][i] = r[k];
                    }
                }
            }
            at += len;
            progress(at as f32 / total as f32);
        }
        let mut removed = AudioBuffer::new(input.rate, n, frames);
        for c in 0..n {
            for (o, (x, y)) in removed.channels[c].iter_mut().zip(side(c).iter().zip(&clean.channels[c])) {
                *o = x - y;
            }
        }
        Ok(vec![clean, removed])
    })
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
                        ui.label(tr("It is an optional download of about 10 MB from AudiForm 2's GitHub release, so it is only on computers that want it. Once installed it is in the AI Stems panel's Enhancement section, and in Effects to run live in a rack."));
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
                    st.toast(tr("Voice Denoise is installed: in AI Stems > Enhancement, and in Effects > Noise Reduction / Restoration."));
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

    /// The plug-in, built from `plugins/` (as the host's tests do).
    fn built() -> PathBuf {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(|t| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(t))
            .unwrap_or_else(|| root.join("target"))
            .join("native-examples");
        let cargo = option_env!("CARGO").unwrap_or("cargo");
        let ok = std::process::Command::new(cargo)
            .args(["build", "--release", "--offline", "-q", "-p", "af2-voice-denoise"])
            .current_dir(root.join("plugins"))
            .env("CARGO_TARGET_DIR", &target)
            .status()
            .expect("cargo runs")
            .success();
        assert!(ok);
        target.join("release").join(file_name())
    }

    fn noisy(rate: u32, channels: usize, secs: f32, noise: f32) -> AudioBuffer {
        let frames = (rate as f32 * secs) as usize;
        let mut s = 0x2545_f491u32;
        let mut buf = AudioBuffer::new(rate, channels, frames);
        for c in 0..channels {
            for (i, x) in buf.channels[c].iter_mut().enumerate() {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                let t = i as f32 / rate as f32;
                let tone = (t * (330.0 + 110.0 * c as f32) * std::f32::consts::TAU).sin();
                *x = tone * 0.2 + (s as f32 / u32::MAX as f32 - 0.5) * noise;
            }
        }
        buf
    }

    #[test]
    fn in_demix_it_runs_over_a_whole_file_in_line_and_takes_noise_out() {
        let tmp = std::env::temp_dir().join(format!("af2-vd-demix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let folder = tmp.join("plugins");
        std::fs::create_dir_all(folder.join("voice-denoise")).unwrap();
        std::fs::copy(built(), folder.join("voice-denoise").join(file_name())).unwrap();
        let mut reg = af2_native::Registry::new(folder, tmp.join("copies"));
        reg.refresh();
        let lib = reg.find(PLUGIN);
        assert!(lib.is_some());
        let no = AtomicBool::new(false);

        // Reduction off: the clean result is the input, lined up to the
        // sample (its delay taken off), and nothing is removed. Stereo
        // and mono files, at 48 and 44.1 kHz (there only tones: its rate
        // converter trims the very top of noise, a little).
        for (rate, ch, noise) in [(48_000, 2, 0.05), (44_100, 1, 0.0)] {
            let buf = noisy(rate, ch, 2.0, noise);
            let mut last = 0.0;
            let out = pass_with(lib.clone(), vec![(0, 0.0)])(&buf, &no, &mut |f| last = f).unwrap();
            assert_eq!(last, 1.0);
            let [clean, removed] = &out[..] else { panic!("two results") };
            assert_eq!(clean.num_channels(), ch);
            assert_eq!(clean.frames(), buf.frames());
            let n = buf.frames();
            for c in 0..ch {
                let mut worst = 0f32;
                for i in n / 4..n - n / 4 {
                    worst = worst.max((clean.channels[c][i] - buf.channels[c][i]).abs());
                    // Together they are the input.
                    let sum = clean.channels[c][i] + removed.channels[c][i];
                    assert!((sum - buf.channels[c][i]).abs() < 1e-5);
                }
                assert!(worst < 0.02, "{rate} Hz, channel {c}: off by {worst}");
            }
        }

        // Full reduction: the steady noise comes down a long way.
        let rate = 44_100;
        let mut s = 7u32;
        let mut buf = AudioBuffer::new(rate, 1, rate as usize * 2);
        for x in buf.channels[0].iter_mut() {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            *x = (s as f32 / u32::MAX as f32 - 0.5) * 0.2;
        }
        let out = pass()(&buf, &no, &mut |_| {});
        assert!(out.is_err() || af2_native::manager().find(PLUGIN).is_some());
        let out = pass_with(lib, Vec::new())(&buf, &no, &mut |_| {}).unwrap();
        let e = |v: &[f32]| v[v.len() / 2..].iter().map(|x| x * x).sum::<f32>();
        assert!(e(&out[0].channels[0]) < e(&buf.channels[0]) / 100.0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn the_download_is_named_apart_from_the_program() {
        // In-app updates install the asset ending `-windows-x64.exe`.
        let a = asset().unwrap();
        assert!(!a.ends_with("-windows-x64.exe"));
        assert!(url(a).starts_with("https://github.com/AudiFormer/AudiForm2/releases/download/v"));
        assert!(af2_separation::allowed(&url(a)));
    }
}
