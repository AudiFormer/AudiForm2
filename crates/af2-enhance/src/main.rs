// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! `audiform2-enhance`: AudiForm 2's AI enhancement engine, a program of
//! its own so the graphics-card and model code isn't part of AudiForm 2
//! itself (it is downloaded the first time an Enhance model runs).
//!
//! It talks over its standard input and output, one line at a time:
//! - it starts by printing `ready <version> protocol 4`;
//! - each job is one line of JSON: `arch`, `weights` (path), `gpu`,
//!   `cutoff_hz`, `steps` (both optional), `spec` (the model list's
//!   settings for the model, optional), `input` and `output` (paths of
//!   raw little-endian 32-bit floats, one channel after another),
//!   `channels` and `frames`;
//! - a stem splitter (`arch` "mdx23c", "bs-roformer", "mel-roformer" or
//!   "scnet", "scnet-masked") takes one stereo pair (`channels` 2) and writes each
//!   stem's left and right, stem after stem. A RoFormer whose `spec` has
//!   `keep` (stem numbers) works out and writes only those, in that order;
//! - a transcriber (`arch` "transkun") hears all the channels together and
//!   writes JSON instead: a list of [start, end, key, velocity], times in
//!   seconds, a pedal's key being minus its controller number;
//! - while it works it prints `progress <0..1>`, and at the end `done` or
//!   `error <message>`.
//!
//! The last model loaded is kept for the next job. `--version` prints the
//! version line and stops.

use std::io::{BufRead, Read, Write};
use std::path::PathBuf;

use serde::Deserialize;

pub const PROTOCOL: u32 = 4;

#[derive(Deserialize)]
struct Job {
    arch: String,
    weights: PathBuf,
    #[serde(default)]
    gpu: bool,
    cutoff_hz: Option<f32>,
    steps: Option<usize>,
    #[serde(default)]
    spec: serde_json::Value,
    input: PathBuf,
    output: PathBuf,
    channels: usize,
    frames: usize,
}

fn version_line() -> String {
    format!("audiform2-enhance {} protocol {PROTOCOL}", env!("CARGO_PKG_VERSION"))
}

fn read_f32s(path: &PathBuf, n: usize) -> Result<Vec<f32>, String> {
    let mut b = Vec::with_capacity(n * 4);
    std::fs::File::open(path)
        .and_then(|mut f| f.read_to_end(&mut b))
        .map_err(|e| format!("Could not read the audio to enhance: {e}"))?;
    if b.len() != n * 4 {
        return Err("The audio to enhance is not the length the job says.".into());
    }
    Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

/// A stem splitter's job: the stereo pair in, every stem's pair out.
fn split(job: &Job) -> Result<(), String> {
    if job.channels != 2 {
        return Err("A stem splitter takes one stereo pair.".into());
    }
    let model = af2_enhance::cached_separator(&job.arch, &job.weights, job.gpu, &job.spec)?;
    let all = read_f32s(&job.input, 2 * job.frames)?;
    let (l, r) = all.split_at(job.frames);
    let stems = model.run(l, r, &|f| {
        let _ = writeln!(std::io::stdout().lock(), "progress {f}");
        true
    })?;
    let mut result = Vec::with_capacity(stems.len() * 2 * job.frames * 4);
    for pair in stems {
        for mut side in pair {
            side.resize(job.frames, 0.0);
            for v in side {
                result.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    std::fs::write(&job.output, &result).map_err(|e| format!("Could not write the result: {e}"))
}

fn run(job: &Job, out: &mut dyn Write) -> Result<(), String> {
    if af2_enhance::is_separator(&job.arch) {
        split(job)?;
        let _ = out.flush();
        return Ok(());
    }
    if job.arch == "transkun" {
        let model = af2_enhance::cached_transkun(&job.weights, job.gpu)?;
        let all = read_f32s(&job.input, job.channels * job.frames)?;
        let x: Vec<Vec<f32>> = all.chunks(job.frames.max(1)).map(<[f32]>::to_vec).collect();
        let notes = model.run(&x, &|f| {
            let _ = writeln!(std::io::stdout().lock(), "progress {f}");
            true
        })?;
        let notes: Vec<_> = notes.iter().map(|n| (n.start, n.end, n.pitch, n.velocity)).collect();
        let text = serde_json::to_vec(&notes).map_err(|e| e.to_string())?;
        std::fs::write(&job.output, text).map_err(|e| format!("Could not write the result: {e}"))?;
        let _ = out.flush();
        return Ok(());
    }
    let model = af2_enhance::load(&job.arch, &job.weights, job.gpu, job.cutoff_hz, job.steps)?;
    let all = read_f32s(&job.input, job.channels * job.frames)?;
    let mut result = Vec::with_capacity(all.len() * 4);
    let n = job.channels.max(1) as f32;
    for (i, x) in all.chunks(job.frames.max(1)).enumerate().take(job.channels) {
        let mut y = model.run(x, &|f| {
            let _ = writeln!(std::io::stdout().lock(), "progress {}", (i as f32 + f) / n);
            true
        })?;
        y.resize(job.frames, 0.0);
        for v in y {
            result.extend_from_slice(&v.to_le_bytes());
        }
    }
    std::fs::write(&job.output, &result).map_err(|e| format!("Could not write the result: {e}"))?;
    let _ = out.flush();
    Ok(())
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{}", version_line());
        return;
    }
    println!("ready {}", version_line());
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let mut out = std::io::stdout();
        let reply = match serde_json::from_str::<Job>(&line) {
            Ok(job) => run(&job, &mut out),
            Err(e) => Err(format!("A job the engine can't read: {e}")),
        };
        let mut o = out.lock();
        match reply {
            Ok(()) => {
                let _ = writeln!(o, "done");
            }
            // One line: the message's own line breaks become spaces.
            Err(e) => {
                let _ = writeln!(o, "error {}", e.replace(['\r', '\n'], " "));
            }
        }
        let _ = o.flush();
    }
}
