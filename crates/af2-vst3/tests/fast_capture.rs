//! Fast capture: feeds a plug-in that learns by listening (a pitch
//! tracker's graph mode, an aligner without ARA) a whole take much faster
//! than real time, with the transport running at the take's own positions.
//!
//! Ignored: needs a real plug-in (`AF2_FC_VST3`). With its window open,
//! there is `AF2_FC_ARM_SECS` (default 30) to arm the plug-in's capture
//! before the take is fed at `AF2_FC_SPEED` times real time (0: flat out),
//! then `AF2_FC_LOOK_SECS` (default 40) to look at what it learned.

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use af2_vst3::host::module::Module;
use af2_vst3::host::plugin::Plugin;

fn secs(var: &str, default: f64) -> f64 {
    std::env::var(var).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// A sung-like take: five held notes with vibrato and gaps, rich in
/// harmonics so a pitch tracker locks on.
fn take(rate: f64) -> Vec<f32> {
    let notes = [130.81, 146.83, 164.81, 174.61, 196.0];
    let note_len = 1.6;
    let n = (rate * note_len * notes.len() as f64) as usize;
    let mut phase = 0.0f64;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate;
            let k = (t / note_len) as usize;
            let local = t - k as f64 * note_len;
            if local > 1.3 {
                return 0.0;
            }
            let f = notes[k.min(notes.len() - 1)] * (1.0 + 0.006 * (2.0 * std::f64::consts::PI * 5.5 * t).sin());
            phase += 2.0 * std::f64::consts::PI * f / rate;
            let env = (local / 0.05).min(1.0) * ((1.3 - local) / 0.08).min(1.0);
            let s: f64 = (1..=8).map(|h| (phase * h as f64).sin() / h as f64).sum();
            (0.25 * env * s) as f32
        })
        .collect()
}

#[test]
#[ignore]
fn a_listening_plugin_captures_a_take_faster_than_real_time() {
    let Some(b) = std::env::var_os("AF2_FC_VST3") else {
        return;
    };
    af2_vst3::host::init_com();
    let module = Arc::new(Module::open(&PathBuf::from(b)).expect("opens"));
    let cid = module.audio_classes()[0].cid;
    let rate = 48_000.0;
    let (plugin, mut audio, _loaded) = Plugin::load(&module, &cid, rate, None, &[], &|s| println!("  {s}")).expect("loads");
    audio.follows = true;
    let c = plugin.controller.clone().expect("controller");
    let _window = af2_vst3::host::editor::Window::open(&c, "Fast capture probe", 0, false, plugin.edits.clone()).expect("window");

    let block = 512usize;
    let quiet = vec![0.0f32; block * 2];
    let mut out = vec![0.0f32; block * 2];
    let pump = |audio: &mut af2_vst3::host::plugin::Audio, out: &mut Vec<f32>, until: Instant| {
        while Instant::now() < until {
            audio.transport(0.0, false);
            audio.process(&quiet, None, &[], &[], out);
            af2_vst3::host::editor::pump_messages();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    println!("ARM NOW: {} s to arm capture", secs("AF2_FC_ARM_SECS", 30.0));
    pump(&mut audio, &mut out, Instant::now() + Duration::from_secs_f64(secs("AF2_FC_ARM_SECS", 30.0)));

    let voice = take(rate);
    let speed = secs("AF2_FC_SPEED", 0.0);
    let start = Instant::now();
    let mut energy = 0.0f64;
    let mut t = 0usize;
    while t < voice.len() {
        let len = block.min(voice.len() - t);
        let mut input = vec![0.0f32; block * 2];
        for i in 0..len {
            input[2 * i] = voice[t + i];
            input[2 * i + 1] = voice[t + i];
        }
        audio.transport(t as f64 / rate, true);
        audio.process(&input, None, &[], &[], &mut out);
        energy += out.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
        t += block;
        af2_vst3::host::editor::pump_messages();
        if speed > 0.0 {
            let due = start + Duration::from_secs_f64(t as f64 / rate / speed);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
    }
    let took = start.elapsed().as_secs_f64();
    println!(
        "FED {:.1} s of take in {:.2} s ({:.0}x real time), out RMS {:.4}",
        voice.len() as f64 / rate,
        took,
        voice.len() as f64 / rate / took,
        (energy / (voice.len() * 2) as f64).sqrt()
    );
    // Stopped at the end, as a host would be after playing.
    println!("LOOK NOW");
    pump(&mut audio, &mut out, Instant::now() + Duration::from_secs_f64(secs("AF2_FC_LOOK_SECS", 40.0)));
}
