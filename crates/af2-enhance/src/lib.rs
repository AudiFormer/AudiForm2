// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! AI audio enhancement run inside AudiForm 2 (on the processor, through
//! `candle`): audio super-resolution, which rebuilds the top end a
//! recording lost (an MP3's low-pass, a phone line, a low sample rate),
//! and restoration. The models' weights are not part of AudiForm 2: each
//! is downloaded from its authors' or a mirror's page the first time it
//! is used, checked against a pinned checksum.

pub mod apbwe;
pub mod apollo;
pub mod audiosr;
pub mod gpu;
mod kern;
pub mod mel;
pub mod stft;

use std::collections::HashMap;
use std::path::Path;

use candle_core::{Device, Tensor};

/// A loaded enhancement model.
pub trait Enhancer: Send + Sync {
    /// The rate it works at.
    fn rate(&self) -> u32;
    /// Enhances `x`, mono at [`Enhancer::rate`]; same length back.
    /// `progress` hears 0..1 and answers false to stop.
    fn run(&self, x: &[f32], progress: &dyn Fn(f32) -> bool) -> Result<Vec<f32>, String>;
}

impl Enhancer for apbwe::ApBwe {
    fn rate(&self) -> u32 {
        48_000
    }
    fn run(&self, x: &[f32], progress: &dyn Fn(f32) -> bool) -> Result<Vec<f32>, String> {
        apbwe::ApBwe::run(self, x, progress).map_err(|e| e.to_string())
    }
}

impl Enhancer for apollo::Apollo {
    fn rate(&self) -> u32 {
        apollo::RATE
    }
    fn run(&self, x: &[f32], progress: &dyn Fn(f32) -> bool) -> Result<Vec<f32>, String> {
        apollo::Apollo::run(self, x, progress).map_err(|e| e.to_string())
    }
}

/// AudioSR, loaded once and kept: its weights fill several gigabytes of the
/// card's memory, which loading it again would need twice over.
fn cached_audiosr(path: &Path) -> Result<std::sync::Arc<audiosr::AudioSr>, String> {
    use std::sync::{Arc, Mutex};
    static CACHE: Mutex<Option<(std::path::PathBuf, Arc<audiosr::AudioSr>)>> = Mutex::new(None);
    let mut c = CACHE.lock().map_err(|_| "AudioSR is busy.".to_string())?;
    if let Some((p, m)) = c.as_ref() {
        if p == path {
            return Ok(m.clone());
        }
    }
    *c = None;
    let m = Arc::new(audiosr::AudioSr::load(path)?);
    *c = Some((path.to_path_buf(), m.clone()));
    Ok(m)
}

/// AudioSR with the recording's cutoff and its settings.
pub struct AudioSrRun {
    pub model: std::sync::Arc<audiosr::AudioSr>,
    pub cutoff_hz: f32,
    pub settings: audiosr::Settings,
}

impl Enhancer for AudioSrRun {
    fn rate(&self) -> u32 {
        audiosr::RATE
    }
    fn run(&self, x: &[f32], progress: &dyn Fn(f32) -> bool) -> Result<Vec<f32>, String> {
        self.model.run(x, self.cutoff_hz, self.settings, progress)
    }
}

/// Loads the model `arch` names ("apollo", "ap-bwe", "audiosr") from
/// `path`, on the graphics card if `gpu` and one can be used, else the
/// processor (AudioSR needs the card). `cutoff_hz` is where the
/// recording's sound stops, for the models that rebuild from there.
pub fn load(
    arch: &str,
    path: &Path,
    gpu: bool,
    cutoff_hz: Option<f32>,
    steps: Option<usize>,
) -> Result<Box<dyn Enhancer>, String> {
    let e = |e: candle_core::Error| format!("Could not load the model: {e}");
    Ok(match arch {
        "audiosr" => {
            if !gpu {
                return Err("AudioSR needs the graphics card: set Audio Separation to run on it.".into());
            }
            Box::new(AudioSrRun {
                model: cached_audiosr(path)?,
                cutoff_hz: cutoff_hz.unwrap_or(8_000.0),
                settings: audiosr::Settings {
                    steps: steps.unwrap_or(audiosr::Settings::default().steps).clamp(10, 200),
                    ..Default::default()
                },
            })
        }
        "apollo" => Box::new(apollo::Apollo::load_with(path, gpu).map_err(e)?),
        "ap-bwe" => Box::new(apbwe::ApBwe::load_with(path, gpu).map_err(e)?),
        other => return Err(format!("AudiForm 2 can't run models of the kind \"{other}\".")),
    })
}

/// Reads a weights file: PyTorch's own (a zip: only the tensors under
/// `key` are read, nothing in it is run) or safetensors, told apart by
/// their first bytes rather than the name.
pub(crate) fn read_weights(path: &Path, key: Option<&str>) -> candle_core::Result<HashMap<String, Tensor>> {
    let mut magic = [0u8; 2];
    {
        use std::io::Read;
        let mut f = std::fs::File::open(path)?;
        let _ = f.read(&mut magic)?;
    }
    if &magic == b"PK" {
        Ok(candle_core::pickle::read_all_with_key(path, key)?.into_iter().collect())
    } else {
        candle_core::safetensors::load(path, &Device::Cpu)
    }
}

#[cfg(test)]
mod fixture_tests;
