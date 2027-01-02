// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Enhance models run in `audiform2-enhance`, a program of AudiForm
//! 2's own built from `crates/af2-enhance`, so the graphics-card and model
//! code isn't in AudiForm 2 itself. It is looked for beside AudiForm 2,
//! then in the data folder, and downloaded from this version's GitHub
//! release (checked against its published SHA-256) the first time it is
//! needed. One copy is kept running between jobs, so a large model stays
//! loaded.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde_json::json;

use crate::{download, hide_window, parse_sha256, set, Dirs, Shared};

/// What this AudiForm 2 speaks to the engine. Raised too when the engine
/// learns a new kind of model, or an update would go on with the engine
/// downloaded before it.
pub const PROTOCOL: u32 = 4;

/// The engine's file name on this system.
pub const EXE: &str = if cfg!(windows) { "audiform2-enhance.exe" } else { "audiform2-enhance" };

/// The engine's file on the release, for this system (None: not built
/// for it). Never ends `-windows-x64.exe`: that is what in-app updates
/// install.
pub fn asset() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("audiform2-enhance-windows-x64-engine.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("audiform2-enhance-linux-x64-engine")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("audiform2-enhance-macos-arm64-engine")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("audiform2-enhance-macos-x64-engine")
    } else {
        None
    }
}

/// Where this version's engine is published.
pub fn asset_url(asset: &str) -> String {
    format!(
        "https://github.com/AudiFormer/AudiForm2/releases/download/v{}/{asset}",
        env!("CARGO_PKG_VERSION")
    )
}

/// The downloaded copy's place: `<data>/Audiform2/enhance/`.
pub fn own_path(dirs: &Dirs) -> PathBuf {
    dirs.own.parent().unwrap_or(&dirs.own).join("enhance").join(EXE)
}

/// Whether `exe` is an engine this AudiForm 2 can talk to.
fn speaks(exe: &Path) -> bool {
    let mut cmd = Command::new(exe);
    cmd.arg("--version").stdin(Stdio::null()).stderr(Stdio::null());
    hide_window(&mut cmd);
    cmd.output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim_end().ends_with(&format!("protocol {PROTOCOL}")))
        .unwrap_or(false)
}

/// The engine to run: `AF2_ENHANCE_ENGINE`, one beside AudiForm 2, or the
/// downloaded copy, whichever speaks this protocol first.
pub fn find(dirs: &Dirs) -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("AF2_ENHANCE_ENGINE") {
        c.push(p.into());
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        c.push(d.join(EXE));
    }
    c.push(own_path(dirs));
    c.into_iter().find(|p| p.is_file() && speaks(p))
}

/// The engine, downloading it first if there is none.
pub fn ensure(dirs: &Dirs, cancel: &AtomicBool, p: &Shared) -> Result<PathBuf, String> {
    if let Some(e) = find(dirs) {
        return Ok(e);
    }
    let asset = asset().ok_or("The AI enhancement engine isn't made for this system.")?;
    let dest = own_path(dirs);
    let tmp = dest.with_file_name("engine.sha256");
    set(p, |g| g.status = "Downloading the AI enhancement engine".into());
    download(&asset_url(&format!("{asset}.sha256")), &tmp, "", cancel, p, 0)?;
    let sha = std::fs::read_to_string(&tmp)
        .ok()
        .and_then(|t| parse_sha256(&t))
        .ok_or("The AI enhancement engine's checksum could not be read.")?;
    let _ = std::fs::remove_file(&tmp);
    set(p, |g| g.status = "Downloading the AI enhancement engine".into());
    download(&asset_url(asset), &dest, &sha, cancel, p, 0)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
    }
    if !speaks(&dest) {
        return Err("The downloaded AI enhancement engine doesn't work with this AudiForm 2.".into());
    }
    Ok(dest)
}

pub(crate) struct Running {
    exe: PathBuf,
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

/// Stops the running engine, if any.
pub(crate) fn clear(g: &mut Option<Running>) {
    if let Some(mut r) = g.take() {
        let _ = r.child.kill();
        let _ = r.child.wait();
    }
}

pub(crate) static ENGINE: Mutex<Option<Running>> = Mutex::new(None);

fn start(exe: &Path) -> Result<Running, String> {
    let mut cmd = Command::new(exe);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    hide_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start the AI enhancement engine: {e}"))?;
    let input = child.stdin.take().ok_or("The AI enhancement engine has no input.")?;
    let mut output = BufReader::new(child.stdout.take().ok_or("The AI enhancement engine has no output.")?);
    let mut line = String::new();
    output.read_line(&mut line).map_err(|e| e.to_string())?;
    if !line.starts_with("ready ") {
        let _ = child.kill();
        return Err("The AI enhancement engine didn't start properly.".into());
    }
    Ok(Running { exe: exe.to_path_buf(), child, input, output })
}

/// One job's settings.
pub struct Job<'a> {
    pub arch: &'a str,
    pub weights: &'a Path,
    pub gpu: bool,
    pub cutoff_hz: Option<f32>,
    pub steps: Option<usize>,
    /// A stem splitter's stem count: it takes one stereo pair and gives
    /// each stem's left and right, stem after stem.
    pub stems: Option<usize>,
    /// The stems wanted, by number, when not all of them.
    pub keep: Option<&'a [usize]>,
    /// The model list's settings for the model (a RoFormer's bands, an
    /// SCNet's layout), for the models that need them.
    pub spec: Option<&'a serde_json::Value>,
}

/// Enhances each of `channels` (all the same length, at the model's rate)
/// in the engine, or for a stem splitter (`job.stems`) splits the stereo
/// pair into each stem's left and right. `progress` hears 0..1.
/// Cancelling stops the engine.
pub fn run(
    exe: &Path,
    job: &Job,
    channels: &[Vec<f32>],
    work: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<Vec<Vec<f32>>, String> {
    let frames = channels.first().map_or(0, Vec::len);
    let b = exchange(exe, job, channels, work, cancel, progress)?;
    let outs = channels.len() * job.stems.unwrap_or(1);
    let size = |outs: usize| frames * outs * 4;
    // Only the stems asked for, or (an engine from before `keep`, or a kind
    // of model that works all of them out at once) all, to pick from.
    let pick = job.keep.filter(|_| b.len() == size(outs));
    let outs = match job.keep {
        Some(k) if pick.is_none() => channels.len() * k.len(),
        _ => outs,
    };
    if b.len() != size(outs) {
        return Err("The AI enhancement engine's result is the wrong length.".into());
    }
    let all: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let got: Vec<&[f32]> = all.chunks(frames.max(1)).take(outs).collect();
    let per = channels.len();
    Ok(match pick {
        Some(k) => k.iter().flat_map(|&s| got.iter().skip(s * per).take(per)).map(|c| c.to_vec()).collect(),
        None => got.into_iter().map(<[f32]>::to_vec).collect(),
    })
}

/// A note a transcription heard: start and end in seconds, its key (or
/// minus a pedal's controller number) and velocity.
pub type Heard = (f64, f64, i32, u8);

/// The notes in `channels` (at the model's rate), in order.
pub fn notes(
    exe: &Path,
    job: &Job,
    channels: &[Vec<f32>],
    work: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<Vec<Heard>, String> {
    let b = exchange(exe, job, channels, work, cancel, progress)?;
    serde_json::from_slice(&b).map_err(|e| format!("The AI enhancement engine's notes can't be read: {e}"))
}

/// Gives the engine `channels` and `job`, and waits for its result file.
fn exchange(
    exe: &Path,
    job: &Job,
    channels: &[Vec<f32>],
    work: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<Vec<u8>, String> {
    let frames = channels.first().map_or(0, Vec::len);
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let (inp, outp) = (work.join("enhance-in.f32"), work.join("enhance-out.f32"));
    let mut bytes = Vec::with_capacity(frames * channels.len() * 4);
    for c in channels {
        for v in c {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    std::fs::write(&inp, &bytes).map_err(|e| e.to_string())?;
    drop(bytes);
    let _ = std::fs::remove_file(&outp);
    let mut spec = job.spec.cloned();
    if let (Some(s), Some(k)) = (spec.as_mut(), job.keep) {
        s["keep"] = json!(k);
    }
    let line = json!({
        "arch": job.arch,
        "weights": job.weights,
        "gpu": job.gpu,
        "cutoff_hz": job.cutoff_hz,
        "steps": job.steps,
        "spec": spec,
        "input": inp,
        "output": outp,
        "channels": channels.len(),
        "frames": frames,
    })
    .to_string();
    let mut guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    crate::touch();
    let _using = crate::Using;
    if guard.as_ref().is_some_and(|r| r.exe != exe) {
        clear(&mut guard);
    }
    let mut result = Err(String::new());
    for attempt in 0..2 {
        if guard.is_none() {
            *guard = Some(start(exe)?);
        }
        let r = guard.as_mut().unwrap();
        if writeln!(r.input, "{line}").and_then(|_| r.input.flush()).is_err() {
            // It had stopped: start it again, once.
            clear(&mut guard);
            if attempt == 0 {
                continue;
            }
            result = Err("The AI enhancement engine stopped.".into());
            break;
        }
        result = answer(&mut guard, cancel, progress);
        break;
    }
    let _ = std::fs::remove_file(&inp);
    result?;
    let b = std::fs::read(&outp).map_err(|e| format!("The AI enhancement engine's result is missing: {e}"))?;
    let _ = std::fs::remove_file(&outp);
    Ok(b)
}

/// Reads the engine's lines to the end of a job. The reading happens on a
/// thread of its own, so a cancel is seen at once (it stops the engine).
fn answer(guard: &mut Option<Running>, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
    let r = guard.take().unwrap();
    let Running { exe, child, input, mut output } = r;
    let reader = std::thread::spawn(move || {
        loop {
            let mut line = String::new();
            match output.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(None);
                    return None;
                }
                Ok(_) => {
                    let end = line.starts_with("done") || line.starts_with("error");
                    let _ = tx.send(Some(line.trim_end().to_string()));
                    if end {
                        return Some(output);
                    }
                }
            }
        }
    });
    let mut child = child;
    let outcome = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err("Cancelled".into());
        }
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(Some(l)) => {
                if let Some(f) = l.strip_prefix("progress ") {
                    if let Ok(f) = f.trim().parse::<f32>() {
                        progress(f.clamp(0.0, 1.0));
                    }
                } else if l == "done" {
                    break Ok(());
                } else if let Some(e) = l.strip_prefix("error ") {
                    break Err(e.to_string());
                }
            }
            Ok(None) => break Err("The AI enhancement engine stopped (it may have run out of memory).".into()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                break Err("The AI enhancement engine stopped.".into())
            }
        }
    };
    match reader.join().ok().flatten() {
        // Still running: kept for the next job.
        Some(output) => *guard = Some(Running { exe, child, input, output }),
        None => {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    outcome
}

/// Stops the engine, freeing the memory its model holds (when idle a
/// while, and when AudiForm 2 closes).
pub fn stop() {
    if let Ok(mut g) = ENGINE.lock() {
        clear(&mut g);
    }
}
