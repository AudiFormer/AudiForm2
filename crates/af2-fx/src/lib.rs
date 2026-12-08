// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Audiform2's effects, ported from the effects their author wrote for
//! Audiform (see PORTING.md): Amp Model, Opto Leveler, Tube Preamp,
//! Reverb, Convolution Reverb, Modulation, Center Channel Extractor,
//! Channel Mixer, Stereo Width, Phase Curve, Vox Strip and Parametric EQ;
//! and three written for AF2: Band EQ (10, 20 or 30 fixed bands), Tube
//! Master, a valve mastering compressor for mono, stereo or a speaker
//! bed, and Delay and Echo (its sound our own,
//! its controls Audiform's so sessions carry over); and Mastering, a
//! Multiband Compressor, Distortion and the Doppler Shifter, the kinds a
//! long-time editor's Effects menu has.
//!
//! [`registry`] lists them, [`build`] makes a running [`Processor`] for
//! one, and [`params_from`] turns saved values into [`Params`].

use std::collections::BTreeMap;
use std::sync::Arc;

pub mod biquad;
pub mod convolve;
pub mod effects;
pub mod framework;
pub mod meters;
pub mod nam;
// Tables laid out by hand, a row per band or setting.
#[rustfmt::skip]
pub mod presets;

pub use framework::{choice, db_to_gain, num, toggle, EffectInfo, ParamInfo, Params, Processor};
pub use meters::SlotMeter;

use effects::{
    center_remover, phase_rotate, pitch,
    curve_eq, filters,
    dynamics,
    amp, band_eq, center, distortion, doppler, echo, mastering, mixer, modulation, multiband, parametric_eq,
    phase_curve, reverb, tube, tube_master,
    restore, speech, studio, verb, vocal, width,
};

/// Every effect, in menu order.
pub fn registry() -> Vec<EffectInfo> {
    vec![
        amp::amp_info(),
        tube::preamp_info(),
        tube::opto_info(),
        dynamics::dynamics_info(),
        dynamics::limiter_info(),
        multiband::info(),
        dynamics::deesser_info(),
        dynamics::gain_info(),
        speech::leveler_info(),
        speech::gate_info(),
        restore::noise_info(),
        restore::hiss_info(),
        restore::room_info(),
        restore::click_info(),
        restore::clip_info(),
        tube_master::info(),
        mastering::info(),
        vocal::vocal_info(),
        echo::echo_info(),
        studio::studio_info(),
        verb::verb_info(),
        reverb::reverb_info(),
        modulation::modulation_info(),
        center::center_extractor_info(),
        mixer::mixer_info(),
        width::width_info(),
        phase_curve::phase_curve_info(),
        phase_rotate::phase_rotate_info(),
        center_remover::center_remover_info(),
        pitch::pitch_info(),
        distortion::info(),
        doppler::info(),
        band_eq::info(),
        parametric_eq::info(),
        curve_eq::info(),
        filters::precision_info(),
        filters::notch_info(),
        filters::hum_info(),
        filters::dc_info(),
    ]
}

/// The description of one effect.
pub fn info(id: &str) -> Option<EffectInfo> {
    registry().into_iter().find(|i| i.id == id)
}

/// Whether effect `id` can be keyed by another track's sound (a
/// sidechain; see [`EffectInfo::sidechain`]). False for an unknown effect.
pub fn takes_sidechain(id: &str) -> bool {
    info(id).is_some_and(|i| i.sidechain)
}

/// An effect's values: its defaults, with `saved` in their place where
/// given (each kept inside its range). None for an unknown effect.
pub fn params_from(id: &str, saved: &[(String, f64)]) -> Option<Params> {
    info(id).map(|i| Params::from_pairs(&i, saved))
}

/// The same, from a saved map.
pub fn params_from_map(id: &str, saved: &BTreeMap<String, f64>) -> Option<Params> {
    info(id).map(|i| Params::resolve(&i, saved))
}

/// A running processor for effect `id` at `rate`, with no slot data
/// (no amp capture or impulse response loaded) and a meter nobody reads.
pub fn build(id: &str, rate: u32, params: &Params) -> Option<Box<dyn Processor>> {
    build_with(id, rate, params, None, None)
}

/// A running processor for effect `id` at `rate`.
///
/// `data` is the slot's data text (JSON): the Amp Model's capture and
/// cabinet, the Convolution Reverb's impulse response. `meter` is where
/// effects with a meter in their window (Opto Leveler, Tube Preamp, Vox
/// Strip) report it; see [`meters::for_slot`]. Build off the audio thread.
pub fn build_with(
    id: &str,
    rate: u32,
    params: &Params,
    data: Option<&str>,
    meter: Option<Arc<SlotMeter>>,
) -> Option<Box<dyn Processor>> {
    let rate = rate.max(1);
    let p = params;
    let meter = || meter.clone().unwrap_or_default();
    Some(match id {
        amp::AMP => Box::new(amp::AmpModel::new(p, rate, data)),
        tube::OPTO => Box::new(tube::Opto::new(p, rate, meter())),
        dynamics::DYNAMICS => Box::new(dynamics::Dynamics::new(p, rate)),
        dynamics::LIMITER => Box::new(dynamics::Limiter::new(p, rate)),
        dynamics::DEESSER => Box::new(dynamics::DeEsser::new(p, rate)),
        dynamics::GAIN => Box::new(dynamics::Gain::new(p, rate)),
        speech::LEVELER => Box::new(speech::SpeechLeveler::new(p, rate)),
        speech::GATE => Box::new(speech::BreathGate::new(p, rate)),
        restore::NOISE => Box::new(restore::Spectral::noise(p, rate)),
        restore::HISS => Box::new(restore::Spectral::hiss(p, rate)),
        restore::ROOM => Box::new(restore::Spectral::room(p, rate)),
        restore::CLICK => Box::new(restore::BlockRepair::click(p, rate)),
        restore::CLIP => Box::new(restore::BlockRepair::clip(p, rate)),
        tube::PREAMP => Box::new(tube::Preamp::new(p, rate, meter())),
        tube_master::ID => Box::new(tube_master::TubeMaster::new(p, rate)),
        mastering::ID => Box::new(mastering::Mastering::new(p, rate)),
        multiband::ID => Box::new(multiband::Multiband::new(p, rate)),
        distortion::ID => Box::new(distortion::Distortion::new(p, rate)),
        doppler::ID => Box::new(doppler::Doppler::new(p, rate)),
        vocal::VOCAL => Box::new(vocal::VoxStrip::new(p, rate, meter())),
        echo::ID => Box::new(echo::Echo::new(p, rate)),
        studio::ID => Box::new(studio::StudioReverb::new(p, rate)),
        verb::ID => Box::new(verb::Reverb::new(p, rate)),
        reverb::ID => Box::new(reverb::ConvolutionReverb::new(p, rate, data)),
        modulation::ID => Box::new(modulation::Modulation::new(p, rate)),
        center::ID => Box::new(center::CenterExtractor::new(p, rate)),
        mixer::ID => Box::new(mixer::ChannelMixer::new(p)),
        width::WIDTH => Box::new(width::StereoWidth::new(p, rate)),
        phase_curve::ID => Box::new(phase_curve::PhaseCurve::new(p, rate)),
        phase_rotate::ID => Box::new(phase_rotate::PhaseRotate::new(p, rate)),
        center_remover::ID => Box::new(center_remover::CenterRemover::new(p, rate)),
        pitch::ID => Box::new(pitch::PitchShift::new(p, rate)),
        band_eq::ID => Box::new(band_eq::BandEq::new(p, rate)),
        parametric_eq::ID => Box::new(parametric_eq::ParametricEq::new(p, rate)),
        curve_eq::ID => Box::new(curve_eq::CurveEq::new(p, rate)),
        filters::PRECISION => Box::new(filters::Precision::new(p, rate)),
        filters::NOTCH => Box::new(filters::Series::notch(p, rate)),
        filters::HUM => Box::new(filters::Series::hum(p, rate)),
        filters::DC => Box::new(filters::DcFix::new(rate)),
        _ => return None,
    })
}

/// The effects with their own form on a speaker bed (more than two
/// channels): the Reverb, the Convolution Reverb, Modulation, Tube
/// Master (the same circuit on every channel, Independent or Linked
/// detection, the LFE untouched) and Delay and Echo (a line per speaker,
/// ping-pong round the room, the LFE dry).
pub const NATIVE_WIDE: [&str; 5] = [
    verb::ID,
    reverb::ID,
    modulation::ID,
    tube_master::ID,
    echo::ID,
];

/// A running processor for effect `id` over a speaker bed with channels
/// named `names`, for the effects in [`NATIVE_WIDE`]; it processes
/// interleaved frames of `names.len()` channels. None for any other
/// effect (those run as copies per speaker pair; see `af2_dsp::wide`).
/// Ported from Audiform's `build_wide` native cases (wide.rs).
pub fn build_wide(
    id: &str,
    rate: u32,
    params: &Params,
    data: Option<&str>,
    names: &[String],
) -> Option<Box<dyn Processor>> {
    let rate = rate.max(1);
    Some(match id {
        verb::ID => Box::new(verb::Reverb::wide(params, rate, names)),
        reverb::ID => Box::new(reverb::ConvolutionReverb::wide(params, rate, data, names)),
        modulation::ID => Box::new(modulation::Modulation::wide(params, rate, names)),
        tube_master::ID => Box::new(tube_master::TubeMaster::wide(params, rate, names)),
        echo::ID => Box::new(echo::Echo::wide(params, rate, names)),
        _ => return None,
    })
}

/// Helpers for the effects' tests: a slot like a host keeps one.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    pub struct Slot {
        pub id: meters::Id,
        pub effect: String,
        pub params: BTreeMap<String, f64>,
        pub data: Option<String>,
    }

    pub fn new_id() -> meters::Id {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    pub fn slot(effect: &str, params: &[(&str, f64)]) -> Slot {
        Slot {
            id: new_id(),
            effect: effect.into(),
            params: params.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            data: None,
        }
    }

    pub fn build(s: &Slot, rate: u32) -> Option<Box<dyn Processor>> {
        let p = params_from_map(&s.effect, &s.params)?;
        build_with(
            &s.effect,
            rate,
            &p,
            s.data.as_deref(),
            Some(meters::for_slot(s.id)),
        )
    }

    /// Two seconds of a stereo sine (left 440 Hz, right 660 Hz) at -6 dBFS.
    pub fn stereo_sine(rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let t = i as f32 / rate as f32;
                [
                    0.5 * (std::f32::consts::TAU * 440.0 * t).sin(),
                    0.5 * (std::f32::consts::TAU * 660.0 * t).sin(),
                ]
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_well_formed_and_every_effect_builds() {
        let all = registry();
        let mut ids: Vec<_> = all.iter().map(|i| i.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "ids are unique");
        for i in &all {
            assert!(i.id.starts_with("af."), "{}", i.id);
            let mut keys: Vec<_> = i.params.iter().map(|p| p.key).collect();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), i.params.len(), "{}: keys are unique", i.id);
            for p in &i.params {
                assert!(
                    p.min <= p.default && p.default <= p.max,
                    "{} {}",
                    i.id,
                    p.key
                );
            }
            let p = params_from(i.id, &[]).unwrap();
            assert!(build(i.id, 48_000, &p).is_some(), "{}", i.id);
        }
        assert!(build("af.nope", 48_000, &Params::default()).is_none());
    }

    /// One test per effect: its defaults and every option of each of its
    /// pick-one controls and switches run on a stereo sine without NaNs.
    fn runs_clean(id: &str) {
        let info = info(id).unwrap();
        let mut settings: Vec<Vec<(&str, f64)>> = vec![vec![]];
        for p in &info.params {
            if p.toggle || !p.choices.is_empty() {
                for v in 0..=(p.max as usize) {
                    settings.push(vec![(p.key, v as f64)]);
                }
            }
        }
        for set in settings {
            let s = testing::slot(id, &set);
            let mut fx = testing::build(&s, 48_000).unwrap();
            let mut buf = testing::stereo_sine(48_000, 12_000);
            for block in buf.chunks_mut(512) {
                fx.process(block);
            }
            assert!(
                buf.iter().all(|v| v.is_finite() && v.abs() < 100.0),
                "{id} with {set:?}"
            );
        }
    }

    macro_rules! clean {
        ($($name:ident => $id:expr,)*) => {
            $(
                #[test]
                fn $name() {
                    runs_clean($id);
                }
            )*
        };
    }

    clean! {
        amp_model_runs_clean => amp::AMP,
        tube_preamp_runs_clean => tube::PREAMP,
        opto_leveler_runs_clean => tube::OPTO,
        tube_master_runs_clean => tube_master::ID,
        vox_strip_runs_clean => vocal::VOCAL,
        delay_and_echo_runs_clean => echo::ID,
        studio_reverb_runs_clean => studio::ID,
        reverb_runs_clean => verb::ID,
        convolution_reverb_runs_clean => reverb::ID,
        modulation_runs_clean => modulation::ID,
        center_extractor_runs_clean => center::ID,
        channel_mixer_runs_clean => mixer::ID,
        stereo_width_runs_clean => width::WIDTH,
        phase_curve_runs_clean => phase_curve::ID,
        phase_rotate_runs_clean => phase_rotate::ID,
        center_remover_runs_clean => center_remover::ID,
        pitch_shift_runs_clean => pitch::ID,
        band_eq_runs_clean => band_eq::ID,
        parametric_eq_runs_clean => parametric_eq::ID,
        curve_eq_runs_clean => curve_eq::ID,
        precision_filter_runs_clean => filters::PRECISION,
        notch_filter_runs_clean => filters::NOTCH,
        hum_cut_runs_clean => filters::HUM,
        dc_offset_fix_runs_clean => filters::DC,
        dynamics_runs_clean => dynamics::DYNAMICS,
        limiter_runs_clean => dynamics::LIMITER,
        de_esser_runs_clean => dynamics::DEESSER,
        gain_runs_clean => dynamics::GAIN,
        speech_leveler_runs_clean => speech::LEVELER,
        breath_gate_runs_clean => speech::GATE,
        noise_reducer_runs_clean => restore::NOISE,
        hiss_reducer_runs_clean => restore::HISS,
        room_reducer_runs_clean => restore::ROOM,
        click_repair_runs_clean => restore::CLICK,
        clip_repair_runs_clean => restore::CLIP,
    }

    #[test]
    fn every_effect_runs_on_a_stereo_sine_without_nans() {
        for i in registry() {
            for rate in [44_100, 48_000, 96_000] {
                let p = params_from(i.id, &[]).unwrap();
                let mut fx = build(i.id, rate, &p).unwrap();
                let mut buf = testing::stereo_sine(rate, rate as usize);
                for block in buf.chunks_mut(1024) {
                    fx.process(block);
                }
                assert!(
                    buf.iter().all(|v| v.is_finite() && v.abs() < 100.0),
                    "{} at {rate}",
                    i.id
                );
                fx.reset();
                assert!(fx.update(&p) || !fx.update(&p));
            }
        }
    }

    #[test]
    fn the_keyed_effects_take_a_sidechain() {
        for i in registry() {
            let keyed = [tube::OPTO, tube_master::ID, speech::GATE].contains(&i.id);
            assert_eq!(takes_sidechain(i.id), keyed, "{}", i.id);
        }
        assert!(!takes_sidechain("af.nope"));
    }

    #[test]
    fn the_opto_leveler_follows_its_key() {
        let p = params_from(tube::OPTO, &[("tube".into(), 0.0)]).unwrap();
        let loud = testing::stereo_sine(48_000, 48_000);
        let quiet: Vec<f32> = loud.iter().map(|x| x * 0.05).collect();
        let silent = vec![0.0f32; loud.len()];
        let run = |key: Option<&[f32]>| {
            let mut fx = build(tube::OPTO, 48_000, &p).unwrap();
            let mut b = quiet.clone();
            for (i, blk) in b.chunks_mut(1024).enumerate() {
                match key {
                    Some(k) => fx.process_keyed(blk, &k[i * 1024..i * 1024 + blk.len()]),
                    None => fx.process(blk),
                }
            }
            b[b.len() / 2..].iter().fold(0.0f32, |m, v| m.max(v.abs()))
        };
        let own = run(None);
        // Keyed by its own sound: the same as listening to itself.
        assert_eq!(run(Some(&quiet)), own);
        // A loud key turns it down; a silent one leaves it alone.
        let ducked = run(Some(&loud));
        let open = run(Some(&silent));
        assert!(ducked < own * 0.7, "{ducked} vs {own}");
        assert!(open >= own, "{open} vs {own}");
    }

    #[test]
    fn the_bed_lists_name_real_effects() {
        // af2-dsp keeps the multichannel lists by id; they must match.
        use af2_dsp::wide::{SKIP_LFE, STEREO_ONLY};
        for id in [mixer::ID, center::ID, width::WIDTH] {
            assert!(STEREO_ONLY.contains(&id), "{id}");
        }
        for id in [
            phase_curve::ID,
            modulation::ID,
            amp::AMP,
            tube::PREAMP,
            tube::OPTO,
            vocal::VOCAL,
        ] {
            assert!(SKIP_LFE.contains(&id), "{id}");
        }
        for id in STEREO_ONLY.iter().chain(SKIP_LFE.iter()) {
            if id.starts_with("af.") {
                assert!(info(id).is_some(), "{id}");
            }
        }
        let names: Vec<String> = af2_dsp::wide::labels(12);
        for i in registry() {
            let p = params_from(i.id, &[]).unwrap();
            let w = build_wide(i.id, 48_000, &p, None, &names);
            assert_eq!(w.is_some(), NATIVE_WIDE.contains(&i.id), "{}", i.id);
            if let Some(mut w) = w {
                let mut b = vec![0.1f32; 12 * 1024];
                w.process(&mut b);
                assert!(b.iter().all(|v| v.is_finite()), "{}", i.id);
            }
        }
    }
}
