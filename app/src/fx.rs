// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! One view of every effect a chain can hold: Audiform2's built-in
//! effects (`af2-dsp`) and the ported Audiform effects (`af2-fx`), plus
//! the adapter that runs an `af2-fx` processor inside a live chain.

use af2_core::EffectSlot;
use af2_dsp::live::Live;

/// One control as the Inspector draws it.
pub struct Control {
    pub name: String,
    pub unit: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub log: bool,
    pub choices: Vec<String>,
    pub toggle: bool,
    pub hidden: bool,
    pub group: String,
}

/// The effects a chain can add, grouped for the Add Effect menu: (group,
/// [(id, name)]). The same categories as the Effects menu (built-in and
/// Audiform effects side by side), keeping only what runs live. Retired
/// built-ins (the old Echo) still run in the sessions that have them but
/// are not offered. The menus themselves draw `fx_menu::effect_list`;
/// this is what the tests check the live effects against.
#[cfg(test)]
pub fn catalog() -> Vec<(String, Vec<(String, String)>)> {
    use crate::fx_menu::Item;
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut placed = std::collections::HashSet::new();
    for (cat, items) in crate::fx_menu::categories() {
        let list: Vec<(String, String)> = items
            .iter()
            .filter_map(|it| match it {
                Item::Builtin(e) if e.realtime() => {
                    Some((e.id().to_string(), e.name().to_string()))
                }
                Item::Fx(id, name) => Some((id.clone(), name.clone())),
                _ => None,
            })
            .collect();
        placed.extend(list.iter().map(|(id, _)| id.clone()));
        if !list.is_empty() {
            out.push((cat.to_string(), list));
        }
    }
    // Live built-ins the menu keeps at its top level (Invert...).
    let rest: Vec<(String, String)> = af2_dsp::Effect::all()
        .into_iter()
        .filter(|e| e.realtime() && !crate::fx_menu::RETIRED.contains(e))
        .filter(|e| !placed.contains(e.id()))
        .map(|e| (e.id().to_string(), e.name().to_string()))
        .collect();
    if !rest.is_empty() {
        match out.iter_mut().find(|(c, _)| c == "Special") {
            Some((_, v)) => v.extend(rest),
            None => out.push(("Special".to_string(), rest)),
        }
    }
    out
}

pub fn name(id: &str) -> String {
    if af2_core::plugin::is_plugin(id) {
        return crate::plugins::name(id);
    }
    if let Some(e) = af2_dsp::Effect::from_id(id) {
        return e.name().to_string();
    }
    af2_fx::info(id).map_or_else(|| id.to_string(), |i| i.name.to_string())
}

pub fn controls(id: &str) -> Vec<Control> {
    if let Some(e) = af2_dsp::Effect::from_id(id) {
        return e
            .params()
            .iter()
            .map(|p| Control {
                name: p.name.into(),
                unit: p.unit.into(),
                min: p.min,
                max: p.max,
                default: p.default,
                log: p.log,
                choices: Vec::new(),
                toggle: false,
                hidden: false,
                group: String::new(),
            })
            .collect();
    }
    af2_fx::info(id).map_or_else(Vec::new, |i| {
        i.params
            .iter()
            .map(|p| Control {
                name: p.name.into(),
                unit: p.unit.into(),
                min: p.min as f32,
                max: p.max as f32,
                default: p.default as f32,
                log: p.log,
                choices: p.choices.iter().map(|c| c.to_string()).collect(),
                toggle: p.toggle,
                hidden: p.hidden,
                group: p.group.into(),
            })
            .collect()
    })
}

pub fn defaults(id: &str) -> Vec<f32> {
    controls(id).iter().map(|c| c.default).collect()
}

fn params_for(id: &str, values: &[f32]) -> Option<af2_fx::Params> {
    let info = af2_fx::info(id)?;
    let pairs: Vec<(String, f64)> = info
        .params
        .iter()
        .zip(values)
        .map(|(p, v)| (p.key.to_string(), *v as f64))
        .collect();
    Some(af2_fx::Params::from_pairs(&info, &pairs))
}

/// An `af2-fx` processor (interleaved stereo) inside a live chain.
struct FxLive {
    p: Box<dyn af2_fx::Processor>,
    buf: Vec<f32>,
    /// The sidechain key, interleaved (empty for effects without one).
    key: Vec<f32>,
    info: af2_fx::EffectInfo,
    /// The current values, every key present, so a new setting replaces
    /// a value in place and never allocates on the audio thread.
    params: af2_fx::Params,
}

/// Takes new values into `params` (in place) and hands them to `p`.
fn take(
    p: &mut dyn af2_fx::Processor,
    info: &af2_fx::EffectInfo,
    params: &mut af2_fx::Params,
    vals: &[f32],
) {
    for (c, v) in info.params.iter().zip(vals) {
        params.set(c.key, c.clamp(*v as f64));
    }
    let _ = p.update(params);
}

impl Live for FxLive {
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        // Blocks longer than the buffer go through in parts.
        let len = l.len().min(r.len());
        let step = (self.buf.len() / 2).max(1);
        let mut at = 0;
        while at < len {
            let n = (len - at).min(step);
            for i in 0..n {
                self.buf[i * 2] = l[at + i];
                self.buf[i * 2 + 1] = r[at + i];
            }
            self.p.process(&mut self.buf[..n * 2]);
            for i in 0..n {
                l[at + i] = self.buf[i * 2];
                r[at + i] = self.buf[i * 2 + 1];
            }
            at += n;
        }
    }

    fn takes_key(&self) -> bool {
        !self.key.is_empty()
    }

    fn process_sidechain(&mut self, l: &mut [f32], r: &mut [f32], kl: &[f32], kr: &[f32]) {
        if self.key.is_empty() {
            return self.process(l, r);
        }
        let len = l.len().min(r.len()).min(kl.len()).min(kr.len());
        let step = (self.buf.len() / 2).min(self.key.len() / 2).max(1);
        let mut at = 0;
        while at < len {
            let n = (len - at).min(step);
            for i in 0..n {
                self.buf[i * 2] = l[at + i];
                self.buf[i * 2 + 1] = r[at + i];
                self.key[i * 2] = kl[at + i];
                self.key[i * 2 + 1] = kr[at + i];
            }
            self.p
                .process_keyed(&mut self.buf[..n * 2], &self.key[..n * 2]);
            for i in 0..n {
                l[at + i] = self.buf[i * 2];
                r[at + i] = self.buf[i * 2 + 1];
            }
            at += n;
        }
    }

    fn set(&mut self, vals: &[f32]) {
        take(self.p.as_mut(), &self.info, &mut self.params, vals);
    }

    fn reset(&mut self) {
        self.p.reset();
    }

    fn latency(&self) -> usize {
        self.p.latency()
    }

    fn vary(&mut self, k: usize) {
        self.p.vary(k);
    }

    fn automated(&mut self) {
        self.p.automated();
    }
}

fn factory(slot: &EffectSlot, rate: u32) -> Option<Box<dyn Live>> {
    if af2_native::is_native(&slot.effect) {
        return af2_native::build_live(slot, rate);
    }
    if af2_core::plugin::is_plugin(&slot.effect) {
        return af2_vst3::build_live(slot, rate);
    }
    let info = af2_fx::info(&slot.effect)?;
    let params = params_for(&slot.effect, &slot.values)?;
    let p = af2_fx::build_with(&slot.effect, rate, &params, slot.data.as_deref(), None)?;
    let key = if info.sidechain {
        vec![0.0; af2_engine::BLOCK * 2]
    } else {
        Vec::new()
    };
    Some(Box::new(FxLive {
        p,
        buf: vec![0.0; af2_engine::BLOCK * 2],
        key,
        info,
        params,
    }))
}

/// An `af2-fx` effect's own form on a speaker bed (the Reverb, the
/// Convolution Reverb, Modulation): interleaved frames of every channel.
struct FxWide {
    p: Box<dyn af2_fx::Processor>,
    info: af2_fx::EffectInfo,
    params: af2_fx::Params,
}

impl af2_dsp::wide::Wide for FxWide {
    fn process(&mut self, buf: &mut [f32]) {
        self.p.process(buf);
    }

    fn set(&mut self, vals: &[f32]) {
        take(self.p.as_mut(), &self.info, &mut self.params, vals);
    }

    fn reset(&mut self) {
        self.p.reset();
    }

    fn latency(&self) -> usize {
        self.p.latency()
    }
}

fn wide_factory(
    slot: &EffectSlot,
    rate: u32,
    names: &[String],
    _block: usize,
) -> Option<Box<dyn af2_dsp::wide::Wide>> {
    let info = af2_fx::info(&slot.effect)?;
    let params = params_for(&slot.effect, &slot.values)?;
    let p = af2_fx::build_wide(&slot.effect, rate, &params, slot.data.as_deref(), names)?;
    Some(Box::new(FxWide { p, info, params }))
}

/// A MIDI track's plug-in instrument: native or VST3.
fn instrument_factory(
    slot: &EffectSlot,
    rate: u32,
    use_: af2_dsp::instrument::Use,
) -> Option<Box<dyn af2_dsp::instrument::Instrument>> {
    if af2_native::is_native(&slot.effect) {
        return af2_native::build_instrument(slot, rate, use_);
    }
    af2_vst3::build_instrument(slot, rate, use_)
}

/// Lets every chain build the ported Audiform effects, on stereo and on
/// a speaker bed, and plug-ins (native and VST3), and MIDI tracks play
/// plug-in instruments.
pub fn register() {
    af2_dsp::live::register_factory(factory);
    af2_dsp::wide::register_wide_factory(wide_factory);
    af2_dsp::instrument::register_instrument_factory(instrument_factory);
}

/// Whether an effect can be keyed by another track or bus (a sidechain),
/// built-in (Compressor, Limiter, Noise Gate) or Audiform's (Opto Leveler).
/// For the Inspector's sidechain picker.
#[allow(dead_code)]
pub fn takes_key(effect_id: &str) -> bool {
    if af2_core::plugin::is_plugin(effect_id) {
        return crate::plugins::takes_key(effect_id);
    }
    af2_dsp::Effect::from_id(effect_id).is_some_and(|e| e.takes_key())
        || af2_fx::takes_sidechain(effect_id)
}

/// Whether an effect takes new settings while playing; others are rebuilt
/// when a drag ends.
pub fn is_fx(id: &str) -> bool {
    af2_fx::info(id).is_some()
}

/// Runs a slot over a whole buffer (Waveform editor Apply). A file of
/// more than two channels is processed on every channel by its speaker
/// (pairs by name, lone speakers alone, the LFE left alone by delays and
/// tone shapers, Width and the mixer on L and R only; see
/// `af2_dsp::wide`).
pub fn process_offline(
    slot: &EffectSlot,
    input: &af2_core::AudioBuffer,
) -> Option<af2_core::AudioBuffer> {
    if input.num_channels() > 2 {
        return af2_dsp::wide::process_buffer(slot, input, af2_engine::BLOCK);
    }
    let mut p = af2_dsp::live::build_slot(slot, input.rate)?;
    // Plug-ins start a copy of their own that waits for every block.
    p.set_offline(true);
    let mut out = input.clone();
    let frames = out.frames();
    let lat = p.latency();
    let n = out.num_channels();
    let mut c = 0;
    while c < n {
        let mut l = out.channels[c].clone();
        let mut r = if c + 1 < n {
            out.channels[c + 1].clone()
        } else {
            l.clone()
        };
        l.resize(frames + lat, 0.0);
        r.resize(frames + lat, 0.0);
        for (x, y) in l
            .chunks_mut(af2_engine::BLOCK)
            .zip(r.chunks_mut(af2_engine::BLOCK))
        {
            p.process(x, y);
        }
        out.channels[c].copy_from_slice(&l[lat..lat + frames]);
        if c + 1 < n {
            out.channels[c + 1].copy_from_slice(&r[lat..lat + frames]);
        }
        c += 2;
        if c < n {
            p = af2_dsp::live::build_slot(slot, input.rate)?;
            p.set_offline(true);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(id: &str) -> EffectSlot {
        EffectSlot {
            position: None,
            sidechain: None,
            effect: id.into(),
            values: defaults(id),
            bypass: false,
            data: None,
            ext_id: None,
        }
    }

    fn noise(frames: usize, ch: usize) -> af2_core::AudioBuffer {
        let mut seed = 1u32;
        let mut b = af2_core::AudioBuffer::new(48_000, ch, frames);
        for c in &mut b.channels {
            for s in c.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *s = (seed as f32 / u32::MAX as f32 - 0.5) * 0.5;
            }
        }
        b
    }

    /// Every effect's settings fit in one live update: values past the
    /// engine's limit would be dropped, so dragging (say) the Parametric
    /// EQ's upper bands changed nothing until playback started again.
    #[test]
    fn every_effect_fits_one_live_update() {
        register();
        let mut most = (0, String::new());
        for (_, list) in catalog() {
            for (id, _) in list {
                let n = defaults(&id).len();
                if n > most.0 {
                    most = (n, id);
                }
            }
        }
        assert!(
            most.0 <= af2_engine::MAX_VALUES,
            "{} takes {} values, more than {}",
            most.1,
            most.0,
            af2_engine::MAX_VALUES
        );
    }

    /// Every effect a chain can hold, built-in and Audiform's, runs on a
    /// 7.1.4 bed (a live wide chain and a Waveform Apply) and stays finite.
    #[test]
    fn every_effect_runs_finite_on_a_7_1_4_bed() {
        register();
        let names = af2_dsp::wide::labels(12);
        let input = noise(4800, 12);
        let inter = input.to_interleaved();
        let mut count = 0;
        for (_, list) in catalog() {
            for (id, _) in list {
                let s = slot(&id);
                let mut w = af2_dsp::wide::build_wide(&s, 48_000, &names, af2_engine::BLOCK)
                    .unwrap_or_else(|| panic!("{id} has a multichannel form"));
                let mut b = inter.clone();
                for c in b.chunks_mut(af2_engine::BLOCK * 12) {
                    w.process(c);
                }
                assert!(b.iter().all(|v| v.is_finite()), "{id} stays finite");
                w.set(&defaults(&id));
                w.reset();
                let out = process_offline(&s, &input).unwrap();
                assert_eq!(out.num_channels(), 12, "{id}");
                assert_eq!(out.frames(), 4800, "{id}");
                assert!(
                    out.channels.iter().flatten().all(|v| v.is_finite()),
                    "{id} applied stays finite"
                );
                count += 1;
            }
        }
        assert!(count >= 25, "{count}");
    }

    #[test]
    fn an_automated_pitch_shift_set_at_no_shift_still_follows_its_lane() {
        register();
        let id = af2_fx::effects::pitch::ID;
        let mut s = slot(id);
        s.values = vec![0.0, 0.0];
        // Zero crossings a second of 440 Hz through it, after the shift
        // moves to an octave up the way automation moves it.
        let run = |automated: &[usize]| {
            let mut c = af2_dsp::live::build_chain_automated(std::slice::from_ref(&s), 48_000, 512, automated);
            c.set(0, &[12.0, 0.0]);
            let tone: Vec<f32> = (0..96_000)
                .map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
                .collect();
            let (mut l, mut r) = (tone.clone(), tone);
            for (a, b) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                c.process(a, b);
            }
            let tail = &l[48_000..];
            tail.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
        };
        let plain = run(&[]);
        let moved = run(&[0]);
        assert!((430..=450).contains(&plain), "not built to shift: unchanged ({plain})");
        assert!((860..=900).contains(&moved), "automated: an octave up ({moved})");
    }

    #[test]
    fn takes_key_covers_both_families_and_the_opto_runs_keyed() {
        register();
        for id in [
            "compressor",
            "limiter",
            "noise-gate",
            af2_fx::effects::tube::OPTO,
        ] {
            assert!(takes_key(id), "{id}");
        }
        for id in ["echo", "amplify", af2_fx::effects::verb::ID, "nope"] {
            assert!(!takes_key(id), "{id}");
        }
        let mut s = slot(af2_fx::effects::tube::OPTO);
        s.values[4] = 0.0; // no tube color
        let quiet = vec![0.02f32; 9600];
        let loud = vec![0.9f32; 9600];
        let run = |key: &[f32]| {
            let mut p = af2_dsp::live::build_slot(&s, 48_000).unwrap();
            assert!(p.takes_key());
            let (mut l, mut r) = (quiet.clone(), quiet.clone());
            for (i, (a, b)) in l.chunks_mut(4096).zip(r.chunks_mut(4096)).enumerate() {
                let k = &key[i * 4096..i * 4096 + a.len()];
                p.process_sidechain(a, b, k, k);
            }
            l[9000].abs()
        };
        assert!(run(&loud) < run(&quiet) * 0.7);
    }

    #[test]
    fn applying_on_a_surround_file_reaches_every_channel_but_mono_still_works() {
        register();
        let input = noise(4800, 6);
        // The Tube Preamp (a tone shaper) works on every speaker but the LFE.
        let out = process_offline(&slot(af2_fx::effects::tube::PREAMP), &input).unwrap();
        for c in 0..6 {
            let same = out.channels[c] == input.channels[c];
            assert_eq!(same, c == 3, "channel {c}");
        }
        // Stereo Width stays on L and R.
        let mut s = slot(af2_fx::effects::width::WIDTH);
        s.values = vec![0.0; s.values.len()];
        let out = process_offline(&s, &input).unwrap();
        for c in 2..6 {
            assert_eq!(out.channels[c], input.channels[c], "channel {c}");
        }
        // The Reverb fills the room but leaves the LFE alone.
        let out = process_offline(&slot(af2_fx::effects::verb::ID), &input).unwrap();
        assert_eq!(out.channels[3], input.channels[3]);
        assert_ne!(out.channels[4], input.channels[4]);
        // Mono: run as one side fed to both.
        let mono = noise(4800, 1);
        let out = process_offline(&slot(af2_fx::effects::tube::PREAMP), &mono).unwrap();
        assert_eq!(out.num_channels(), 1);
        assert!(out.channels[0].iter().all(|v| v.is_finite()));
        assert_ne!(out.channels[0], mono.channels[0]);
    }

    /// The space effects the new windows drive keep every channel of a
    /// 5.1 and a 7.1.4 bed: nothing dropped, every speaker still sounding.
    #[test]
    fn space_effects_keep_every_channel_of_a_bed() {
        register();
        for n in [6usize, 12] {
            let input = noise(9600, n);
            for id in [
                "echo",
                af2_fx::effects::echo::ID,
                "reverb",
                af2_fx::effects::verb::ID,
                af2_fx::effects::reverb::ID,
                af2_fx::effects::phase_curve::ID,
                af2_fx::effects::modulation::ID,
            ] {
                let out = process_offline(&slot(id), &input).unwrap();
                assert_eq!(out.num_channels(), n, "{id} on {n}");
                assert_eq!(out.frames(), input.frames(), "{id} on {n}");
                for (c, ch) in out.channels.iter().enumerate() {
                    let e: f32 = ch[4800..].iter().map(|v| v * v).sum();
                    assert!(e > 1e-3, "{id} on {n}: channel {c} went quiet");
                }
            }
        }
    }
}

#[cfg(test)]
mod live_set_tests {
    use super::*;

    /// A Reverb of every kind and size takes Dry and Wet while it plays.
    #[test]
    fn a_playing_reverb_takes_dry_and_wet() {
        register();
        let id = af2_fx::effects::verb::ID;
        let keys: Vec<&str> = af2_fx::info(id).unwrap().params.iter().map(|p| p.key).collect();
        let at = |k: &str| keys.iter().position(|x| *x == k).unwrap();
        for kind in 0..6 {
            for size in [0.0f32, 37.0, 50.0, 83.0, 100.0] {
                let mut vals = defaults(id);
                vals[at("kind")] = kind as f32;
                vals[at("size")] = size;
                vals[at("dry")] = 100.0;
                vals[at("wet")] = 0.0;
                let slot = EffectSlot {
                    effect: id.into(),
                    values: vals.clone(),
                    bypass: false,
                    position: None,
                    sidechain: None,
                    data: None,
                    ext_id: None,
                };
                let mut fx = factory(&slot, 48_000).unwrap();
                let (mut l, mut r) = (vec![0.25f32; 256], vec![0.25f32; 256]);
                fx.process(&mut l, &mut r);
                assert!((l[255] - 0.25).abs() < 1e-4, "kind {kind} size {size}: dry passes ({})", l[255]);
                vals[at("dry")] = 0.0;
                fx.set(&vals);
                let (mut l, mut r) = (vec![0.25f32; 256], vec![0.25f32; 256]);
                fx.process(&mut l, &mut r);
                assert!(l[255].abs() < 1e-4, "kind {kind} size {size}: Dry 0 still plays {}", l[255]);
            }
        }
    }
}
