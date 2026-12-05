// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The built-in synth's full set of controls, and its models.
//!
//! [`crate::midi::Instrument`] keeps its first nine fields (wave, detune,
//! amp ADSR, cutoff, resonance, gain) as they always were; everything a
//! real synth adds lives in [`SynthControls`], saved only when it is not
//! the default, so older sessions read, sound and save exactly as before.
//!
//! A model is a starting point: picking one sets every control. Their
//! names are our own; each is only inspired by a kind of classic
//! instrument.

use serde::{Deserialize, Serialize};

use crate::midi::{Instrument, Wave};

/// The synth's models (presets that set every control).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum SynthModel {
    /// The original tone, unchanged.
    #[default]
    Default,
    /// A fat monophonic bass and lead through a driven 4-pole ladder.
    MonoLadder,
    /// A warm 80s polysynth: saw, pulse with slow width sweep, sub and chorus.
    PolyChorus,
    /// A squelchy acid bass: resonant ladder, accents on loud notes,
    /// slides between overlapping notes.
    AcidLine,
    /// A bright brassy polysynth with a swelling filter.
    BrassPoly,
    /// A 2-operator FM electric piano.
    FmKeys,
    /// A string ensemble: stacked saws and a deep ensemble chorus.
    StringMachine,
    /// A hard-sync lead whose second oscillator sweeps on each note.
    SyncLead,
    /// An FM chime: two carriers an octave apart on one modulator at 4x,
    /// and a three-voice ensemble, with no echo of its own.
    GlassVerseLead,
    /// Two beating sines with a faint partial three octaves up that
    /// fades as the note decays.
    DuskPad,
    /// A glassy lead: a sine plus an inharmonic partial about 5.37 times
    /// the note, slow to swell.
    PrairieLead,
    /// Soft, steady background chords with a bit-crushed edge.
    GritDrone,
    /// A crystal bell lead: a bright FM attack over a sine and a glassy
    /// inharmonic partial.
    FrostBell,
    /// A short, hollow pulse-wave pluck: a filter
    /// that snaps shut on every note.
    PulsePluck,
    /// A five-voice analog poly that pulses in time: one falling-ramp
    /// LFO on the filter, the level and a little on the pitch.
    WobblePoly,
    /// A dark, wide saw pad: stereo chorus over two lightly spread
    /// unison voices.
    WidePad,
}

/// Read by name. A name this build doesn't know (a model from a newer
/// build, or one since renamed) opens as Default; the controls are saved
/// alongside, so the sound is kept.
impl<'de> Deserialize<'de> for SynthModel {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        Ok(SynthModel::ALL
            .into_iter()
            .find(|m| format!("{m:?}") == name)
            .unwrap_or_default())
    }
}

impl SynthModel {
    pub const ALL: [SynthModel; 16] = [
        SynthModel::Default,
        SynthModel::MonoLadder,
        SynthModel::PolyChorus,
        SynthModel::AcidLine,
        SynthModel::BrassPoly,
        SynthModel::FmKeys,
        SynthModel::StringMachine,
        SynthModel::SyncLead,
        SynthModel::GlassVerseLead,
        SynthModel::DuskPad,
        SynthModel::PrairieLead,
        SynthModel::GritDrone,
        SynthModel::FrostBell,
        SynthModel::PulsePluck,
        SynthModel::WobblePoly,
        SynthModel::WidePad,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SynthModel::Default => "Default",
            SynthModel::MonoLadder => "Mono Ladder",
            SynthModel::PolyChorus => "Poly Chorus",
            SynthModel::AcidLine => "Acid Line",
            SynthModel::BrassPoly => "Brass Poly",
            SynthModel::FmKeys => "FM Keys",
            SynthModel::StringMachine => "String Machine",
            SynthModel::SyncLead => "Sync Lead",
            SynthModel::GlassVerseLead => "Glass Verse Lead",
            SynthModel::DuskPad => "Dusk Pad",
            SynthModel::PrairieLead => "Prairie Lead",
            SynthModel::GritDrone => "Grit Drone",
            SynthModel::FrostBell => "Frost Bell",
            SynthModel::PulsePluck => "Pulse Pluck",
            SynthModel::WobblePoly => "Wobble Poly",
            SynthModel::WidePad => "Wide Pad",
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            SynthModel::Default => "The original built-in tone: two detuned saws, gentle low-pass",
            SynthModel::MonoLadder => {
                "Fat mono bass and lead through a driven 4-pole ladder filter"
            }
            SynthModel::PolyChorus => {
                "Warm 80s poly: saw, swept pulse and sub through a lush chorus"
            }
            SynthModel::AcidLine => {
                "Squelchy acid bass: loud notes accent, overlapping notes slide"
            }
            SynthModel::BrassPoly => "Bright brassy poly with a filter that swells on each chord",
            SynthModel::FmKeys => "2-operator FM electric piano: bright bell attack, mellow body",
            SynthModel::StringMachine => "String ensemble: stacked saws in a deep ensemble chorus",
            SynthModel::SyncLead => "Hard-sync lead whose second oscillator sweeps on every note",
            SynthModel::GlassVerseLead => {
                "FM chime: two carriers on one modulator, ensemble shimmer"
            }
            SynthModel::DuskPad => {
                "Beating sines with a faint high partial and an airy shimmer on top"
            }
            SynthModel::PrairieLead => "Glassy lead: sine plus an inharmonic partial, slow swell",
            SynthModel::GritDrone => "Soft, steady background chords with a bit-crushed edge",
            SynthModel::FrostBell => "Crystal bell lead: bright FM strike over a glassy partial",
            SynthModel::PulsePluck => {
                "Hollow pulse pluck: a bright snap whose filter closes within each note"
            }
            SynthModel::WobblePoly => {
                "Five-voice analog poly that pulses in eighths; set the LFO rate to BPM / 30"
            }
            SynthModel::WidePad => "Dark, wide saw pad: stereo chorus over spread unison voices",
        }
    }

    /// The instrument this model starts from.
    pub fn preset(self) -> Instrument {
        let mut i = Instrument::default();
        let x = &mut i.ext;
        x.model = self;
        match self {
            SynthModel::Default => {}
            SynthModel::MonoLadder => {
                i.wave = Wave::Saw;
                i.detune = 6.0;
                i.attack = 0.003;
                i.decay = 0.3;
                i.sustain = 0.85;
                i.release = 0.15;
                i.cutoff = 700.0;
                i.resonance = 0.35;
                i.gain_db = -9.0;
                x.osc2_wave = Some(Wave::Square);
                x.osc2_octave = -1;
                x.osc2_level = 0.8;
                x.sub = 0.3;
                x.filter_kind = FilterKind::Ladder;
                x.drive = 0.45;
                x.key_track = 0.5;
                x.filter_env = 3.2;
                x.f_attack = 0.002;
                x.f_decay = 0.35;
                x.f_sustain = 0.25;
                x.f_release = 0.2;
                x.mode = VoiceMode::Mono;
                x.glide = 0.06;
                x.velocity = 0.5;
            }
            SynthModel::PolyChorus => {
                i.wave = Wave::Saw;
                i.detune = 0.0;
                i.attack = 0.01;
                i.decay = 0.6;
                i.sustain = 0.8;
                i.release = 0.5;
                i.cutoff = 2200.0;
                i.resonance = 0.2;
                i.gain_db = -12.0;
                x.osc2_wave = Some(Wave::Pulse);
                x.osc2_level = 0.8;
                x.pw = 0.5;
                x.sub = 0.35;
                x.filter_env = 1.5;
                x.f_attack = 0.005;
                x.f_decay = 0.7;
                x.f_sustain = 0.35;
                x.f_release = 0.5;
                x.lfo_shape = LfoShape::Triangle;
                x.lfo_rate = 0.8;
                x.lfo_depth = 0.7;
                // Vibrato at 30% of the shared default (0.5 st): the warble
                // was too strong. The chorus stays as it was.
                x.lfo_pitch = 0.15;
                x.lfo_pwm = 0.3;
                x.voices = 8;
                x.velocity = 0.6;
                x.chorus = 0.6;
                x.chorus_rate = 0.5;
                x.chorus_depth = 0.5;
            }
            SynthModel::AcidLine => {
                i.wave = Wave::Saw;
                i.detune = 0.0;
                i.attack = 0.002;
                i.decay = 1.2;
                i.sustain = 0.55;
                i.release = 0.06;
                i.cutoff = 320.0;
                i.resonance = 0.82;
                i.gain_db = -10.0;
                x.osc2_level = 0.0;
                x.filter_kind = FilterKind::Ladder;
                x.drive = 0.5;
                x.key_track = 0.3;
                x.filter_env = 4.0;
                x.f_attack = 0.001;
                x.f_decay = 0.2;
                x.f_sustain = 0.0;
                x.f_release = 0.1;
                x.mode = VoiceMode::Legato;
                x.glide = 0.06;
                x.accent = 0.7;
                x.velocity = 0.3;
            }
            SynthModel::BrassPoly => {
                i.wave = Wave::Saw;
                i.detune = 9.0;
                i.attack = 0.05;
                i.decay = 0.3;
                i.sustain = 0.85;
                i.release = 0.3;
                i.cutoff = 650.0;
                i.resonance = 0.15;
                i.gain_db = -13.0;
                x.filter_kind = FilterKind::Ladder;
                x.drive = 0.15;
                x.filter_env = 3.0;
                x.vel_filter = 1.0;
                x.f_attack = 0.09;
                x.f_decay = 0.5;
                x.f_sustain = 0.5;
                x.f_release = 0.3;
                x.unison = 2;
                x.spread = 12.0;
                x.width = 0.6;
                x.voices = 8;
                x.velocity = 0.6;
            }
            SynthModel::FmKeys => {
                i.wave = Wave::Sine;
                i.detune = 3.0;
                i.attack = 0.002;
                i.decay = 1.8;
                i.sustain = 0.2;
                i.release = 0.5;
                i.cutoff = 16_000.0;
                i.resonance = 0.0;
                i.gain_db = -7.0;
                x.osc2_wave = Some(Wave::Sine);
                x.osc2_octave = 1;
                x.osc2_level = 0.25;
                x.fm = 1.8;
                x.fm_ratio = 1.0;
                x.fm_decay = 0.7;
                x.velocity = 0.8;
                x.chorus = 0.25;
                x.chorus_rate = 0.6;
                x.chorus_depth = 0.35;
            }
            SynthModel::StringMachine => {
                i.wave = Wave::Saw;
                i.detune = 4.0;
                i.attack = 0.35;
                i.decay = 0.5;
                i.sustain = 1.0;
                i.release = 0.9;
                i.cutoff = 4500.0;
                i.resonance = 0.05;
                i.gain_db = -13.0;
                x.osc2_octave = 1;
                x.osc2_level = 0.6;
                x.velocity = 0.2;
                x.chorus = 1.0;
                x.chorus_rate = 0.7;
                x.chorus_depth = 0.9;
            }
            SynthModel::SyncLead => {
                i.wave = Wave::Saw;
                i.detune = 0.0;
                i.attack = 0.003;
                i.decay = 0.3;
                i.sustain = 0.9;
                i.release = 0.2;
                i.cutoff = 5000.0;
                i.resonance = 0.25;
                i.gain_db = -13.0;
                x.osc1_level = 0.35;
                x.osc2_semi = 7;
                x.osc2_level = 1.0;
                x.sync = true;
                x.osc2_env = 14.0;
                x.filter_env = 1.0;
                x.f_attack = 0.002;
                x.f_decay = 0.6;
                x.f_sustain = 0.2;
                x.f_release = 0.3;
                x.mode = VoiceMode::Mono;
                x.glide = 0.04;
                x.velocity = 0.5;
            }
            SynthModel::GlassVerseLead => {
                // Two
                // FM carriers, at the note and an octave up, sharing one
                // modulator at 4x the note. The lower carrier, lightly
                // modulated, gives the odd harmonics 1-9 (none past); the
                // upper, driven hard, gives 2, 6, 10, 14 and 18; every
                // fourth harmonic is missing. Each harmonic is split three
                // ways about 10 cents apart (an ensemble shimmer). Notes
                // are short, ~50 ms to speak. The repeat heard about 0.49 s
                // later was not part of the patch, so no echo here.
                i.wave = Wave::Sine;
                i.detune = 0.0;
                i.attack = 0.04;
                i.decay = 0.8;
                i.sustain = 0.6;
                i.release = 0.25;
                i.cutoff = 16_000.0;
                i.resonance = 0.0;
                i.gain_db = -16.3;
                x.osc2_wave = Some(Wave::Sine);
                x.osc2_octave = 1;
                x.osc2_level = 0.6;
                x.fm = 1.0;
                x.fm2 = 4.0;
                x.fm_ratio = 4.0;
                x.fm_decay = 1.2;
                x.unison = 3;
                x.spread = 20.0;
                x.width = 0.5;
                x.voices = 8;
                x.velocity = 0.5;
            }
            SynthModel::DuskPad => {
                // Nearly a pure sine, the 2nd harmonic 11-23 dB
                // down, the 8th 21-26 dB down; the note beats about 3.4
                // times a second (two copies some 10 cents apart); 60 ms
                // in, ~3 s to fade; over it an airy shimmer, flat from 2
                // to 16 kHz, with chorused partials round 8-9 kHz.
                i.wave = Wave::Sine;
                i.detune = 0.0;
                i.attack = 0.05;
                i.decay = 3.5;
                i.sustain = 0.25;
                i.release = 0.6;
                i.cutoff = 16_000.0;
                i.resonance = 0.0;
                i.gain_db = -16.0;
                x.osc2_wave = Some(Wave::Sine);
                x.osc2_octave = 3;
                x.osc2_level = 0.1;
                x.fm = 0.5;
                x.fm_ratio = 1.0;
                x.fm_decay = 2.5;
                x.air = 0.12;
                x.unison = 2;
                x.spread = 10.0;
                x.width = 0.25;
                x.voices = 8;
                x.velocity = 0.6;
                x.chorus = 0.5;
                x.chorus_rate = 0.45;
                x.chorus_depth = 0.65;
            }
            SynthModel::PrairieLead => {
                // A sine with a partial at 5.37 times it (not a
                // harmonic: a glassy, bell-like edge) about 9 dB down and
                // the 2nd harmonic about 19 dB down; ~250 ms to swell.
                // Oscillator 2 sits 2 octaves, 5 semitones and 12 cents up
                // (x5.37).
                i.wave = Wave::Sine;
                i.detune = 12.0;
                i.attack = 0.22;
                i.decay = 0.5;
                i.sustain = 0.85;
                i.release = 0.35;
                i.cutoff = 16_000.0;
                i.resonance = 0.0;
                i.gain_db = -9.0;
                x.osc2_wave = Some(Wave::Sine);
                x.osc2_octave = 2;
                x.osc2_semi = 5;
                x.osc2_level = 0.35;
                x.fm = 0.25;
                x.fm_ratio = 1.0;
                x.fm_decay = 5.0;
                x.voices = 8;
                x.velocity = 0.4;
                x.chorus = 0.4;
                x.chorus_rate = 0.6;
                x.chorus_depth = 0.35;
            }
            SynthModel::GritDrone => {
                // Background chords (e.g. an A major chord with
                // the 7th, spread over two octaves), each note soft (few
                // harmonics), held steady, with a gritty crushed edge. By
                // ear the level does not pulse or waver, so no LFO on the
                // amp (an eighth-note tremolo was tried and sounded wrong).
                i.wave = Wave::Triangle;
                i.detune = 0.0;
                i.attack = 0.01;
                i.decay = 0.4;
                i.sustain = 0.9;
                i.release = 0.3;
                i.cutoff = 1800.0;
                i.resonance = 0.1;
                i.gain_db = -21.9;
                x.osc2_wave = Some(Wave::Sine);
                x.osc2_octave = 1;
                x.osc2_level = 0.2;
                x.voices = 12;
                x.velocity = 0.5;
                x.crush_bits = 7.0;
                x.crush_down = 4.0;
                x.chorus = 0.3;
                x.chorus_rate = 0.5;
                x.chorus_depth = 0.4;
            }
            SynthModel::FrostBell => {
                // A sine with the same glassy x5.37 partial, struck
                // brighter: an FM edge that rings off quickly; short notes
                // with a hardware warmth (Analog) built in.
                i.wave = Wave::Sine;
                i.detune = 12.0;
                i.attack = 0.006;
                i.decay = 0.45;
                i.sustain = 0.12;
                i.release = 0.25;
                i.cutoff = 16_000.0;
                i.resonance = 0.0;
                i.gain_db = -9.0;
                x.osc2_wave = Some(Wave::Sine);
                x.osc2_octave = 2;
                x.osc2_semi = 5;
                x.osc2_level = 0.45;
                x.fm = 1.2;
                x.fm_ratio = 1.0;
                x.fm_decay = 0.35;
                x.voices = 8;
                x.velocity = 0.6;
                x.chorus = 0.3;
                x.chorus_rate = 0.5;
                x.chorus_depth = 0.3;
                x.analog = 0.7;
            }
            SynthModel::PulsePluck => {
                // Matched to a recorded sixteenth-note arpeggio (about
                // 132 BPM, notes gated some 95 ms). Every note shows the
                // same harmonic pattern whatever its pitch, so it is the
                // wave, not the filter: a pulse near 44% (the 7th and
                // 14th harmonics dip out, the 3rd and 8th stand up) with
                // a saw under it filling in the 2nd. The low harmonics are
                // thin: up to about 2 kHz they come out nearly level
                // rather than falling as a pulse's do, so a low cut
                // (6 dB/oct, 2.3 kHz) leans them back. Then a 2-pole
                // low-pass opens to about 3.6 kHz on each note and closes
                // to 150 Hz over 100 ms without following the key (fitted
                // at 2.8 kHz 0-16 ms in, 1.7 kHz at 32-48 ms, under 1 kHz
                // by 80 ms on every note): high notes fade to near a sine,
                // low ones keep a buzz. Attack under 2 ms, the level a few
                // dB down by the end of a note, release about 25 ms. Dry
                // and mono: no echo, chorus, unison or noise.
                i.wave = Wave::Pulse;
                i.detune = 0.0;
                i.attack = 0.002;
                i.decay = 0.5;
                i.sustain = 0.55;
                i.release = 0.025;
                i.cutoff = 150.0;
                i.resonance = 0.15;
                i.gain_db = -1.1;
                x.pw = 0.435;
                x.osc2_wave = Some(Wave::Saw);
                x.osc2_level = 0.41;
                x.low_cut = 2300.0;
                x.filter_env = 4.6;
                x.f_attack = 0.0005;
                x.f_decay = 0.1;
                x.f_sustain = 0.0;
                x.f_release = 0.03;
                x.voices = 8;
                x.velocity = 0.5;
            }
            SynthModel::WobblePoly => {
                // Matched to a recorded intro (held low notes, about 94
                // BPM). A saw and a narrow pulse a few cents apart through
                // the 2-pole filter, fairly open: the long-term spectrum
                // is level to about 1 kHz and falls gently above. One
                // shared, free-running falling-ramp LFO at eighth notes
                // (3.125 Hz; BPM / 30 for other tempos) works three ways
                // at once, as measured cycle by cycle: each pulse starts
                // brightest and loudest, the filter closing about an
                // octave and the level dipping some 9 dB by the end, and
                // the pitch sags about 0.4 semitone before it snaps back.
                // Five voices, a touch of analog drift.
                i.wave = Wave::Saw;
                i.detune = 7.0;
                i.attack = 0.004;
                i.decay = 0.4;
                i.sustain = 1.0;
                i.release = 0.18;
                i.cutoff = 3000.0;
                i.resonance = 0.2;
                i.gain_db = -12.0;
                x.osc2_wave = Some(Wave::Pulse);
                x.osc2_level = 0.75;
                x.pw = 0.3;
                x.key_track = 0.3;
                x.lfo_shape = LfoShape::Saw;
                x.lfo_rate = 3.125;
                x.lfo_depth = 1.0;
                x.lfo_pitch = 0.2;
                x.lfo_filter = 1.0;
                x.lfo_amp = 0.65;
                x.voices = 5;
                x.velocity = 0.4;
                x.analog = 0.4;
            }
            SynthModel::WidePad => {
                // Matched to a recorded intro (low chords). Dark: against
                // the 125-250 Hz octave, 250-500 Hz is level, 500 Hz-1 kHz
                // about 6 dB down, 1-2 kHz some 22 dB and 2-4 kHz near
                // 38 dB down, so a saw through a 4-pole low-pass near
                // 1.1 kHz. Wide but not split: the two sides only partly
                // agree (coherence about 0.25-0.45 across the range, the
                // side about 3-4 dB under the middle), and each harmonic's
                // left/right phase wanders slowly rather than spinning, as
                // a stereo chorus makes. Two unison voices a few cents
                // apart, spread a little, add the rest. Holds while held,
                // about 40 ms to speak. The bends heard were played, not
                // part of the patch.
                i.wave = Wave::Saw;
                i.detune = 0.0;
                i.attack = 0.04;
                i.decay = 0.5;
                i.sustain = 1.0;
                i.release = 0.3;
                i.cutoff = 1100.0;
                i.resonance = 0.1;
                i.gain_db = -14.0;
                x.osc2_level = 0.0;
                x.filter_kind = FilterKind::Ladder;
                x.key_track = 0.5;
                x.unison = 2;
                x.spread = 6.0;
                x.width = 0.4;
                x.voices = 8;
                x.velocity = 0.5;
                x.lfo_pitch = 0.0;
                x.chorus = 0.8;
                x.chorus_rate = 0.4;
                x.chorus_depth = 0.6;
            }
        }
        i
    }
}

/// The filter's response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FilterType {
    #[default]
    LowPass,
    HighPass,
    BandPass,
}

/// How the filter is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FilterKind {
    /// The original 2-pole (12 dB/oct) state-variable filter.
    #[default]
    Classic,
    /// A 4-pole (24 dB/oct) ladder with drive.
    Ladder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LfoShape {
    #[default]
    Sine,
    Triangle,
    Square,
    Saw,
    /// A new random level each cycle.
    SampleHold,
}

/// How notes take voices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VoiceMode {
    /// Every note its own voice (up to the voice count).
    #[default]
    Poly,
    /// One voice; each note starts the envelopes again, glide always.
    Mono,
    /// One voice; a note played while another is held keeps the
    /// envelopes going and glides to it (slide); others start afresh.
    Legato,
}

/// Most voices the synth plays at once, and most unison voices per note.
pub const MAX_VOICES: u8 = 16;
pub const MAX_UNISON: u8 = 5;

/// Everything the built-in synth has beyond its original controls. The
/// default is the original tone.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SynthControls {
    /// The model these settings started from (a label; the sound is the
    /// controls).
    pub model: SynthModel,
    // Oscillator 1 (its wave is `Instrument::wave`).
    pub osc1_octave: i8,
    pub osc1_semi: i8,
    /// Cents.
    pub osc1_fine: f32,
    /// 0..1.
    pub osc1_level: f32,
    // Oscillator 2 (its fine tune is `Instrument::detune`).
    /// None: the same wave as oscillator 1.
    pub osc2_wave: Option<Wave>,
    pub osc2_octave: i8,
    pub osc2_semi: i8,
    pub osc2_level: f32,
    /// Semitones the filter envelope raises oscillator 2 (a sync sweep).
    pub osc2_env: f32,
    /// Oscillator 2 restarts with each cycle of oscillator 1.
    pub sync: bool,
    /// Pulse width, 0.05..0.95.
    pub pw: f32,
    /// A square an octave under oscillator 1, 0..1.
    pub sub: f32,
    /// White noise, 0..1.
    pub noise: f32,
    /// Air: a high, airy hiss on each note (above about 5 kHz, after the
    /// filter, wide), following the note's envelope, 0..1.
    pub air: f32,
    /// Low cut: a gentle (6 dB/oct) high-pass on the oscillators before
    /// the filter, its corner in Hz (0 = off). Thins the low harmonics
    /// and leaves the upper ones, for a hollow, nasal tone.
    pub low_cut: f32,
    /// FM: how hard a sine modulator bends oscillator 1 (0 = off).
    pub fm: f32,
    /// The modulator's frequency over oscillator 1's.
    pub fm_ratio: f32,
    /// FM on oscillator 2 from the same modulator (0 = off): two
    /// carriers sharing one modulator, as on classic FM chimes.
    pub fm2: f32,
    /// Seconds for the FM amount to fall to about a third.
    pub fm_decay: f32,
    // Filter (cutoff and resonance are the instrument's).
    pub filter_type: FilterType,
    pub filter_kind: FilterKind,
    /// 0..1.
    pub drive: f32,
    /// How far the cutoff follows the key (1 = one octave per octave).
    pub key_track: f32,
    /// Octaves the filter envelope moves the cutoff (-6..6).
    pub filter_env: f32,
    /// Octaves a full-velocity note opens the filter.
    pub vel_filter: f32,
    pub f_attack: f32,
    pub f_decay: f32,
    pub f_sustain: f32,
    pub f_release: f32,
    // LFO.
    pub lfo_shape: LfoShape,
    /// Hz.
    pub lfo_rate: f32,
    /// How much LFO is always applied, 0..1.
    pub lfo_depth: f32,
    /// How much the mod wheel adds to that, 0..1.
    pub wheel_depth: f32,
    /// Semitones at full depth (vibrato).
    pub lfo_pitch: f32,
    /// Octaves at full depth.
    pub lfo_filter: f32,
    /// Pulse width swing at full depth, 0..0.45.
    pub lfo_pwm: f32,
    /// How far the LFO dips the level at full depth (tremolo), 0..1.
    pub lfo_amp: f32,
    // Voice.
    /// Glide time in seconds.
    pub glide: f32,
    pub mode: VoiceMode,
    /// Voices in Poly, 1..=16.
    pub voices: u8,
    /// Stacked copies of each note, 1..=5.
    pub unison: u8,
    /// Cents between the outer unison voices.
    pub spread: f32,
    /// Unison stereo width, 0..1.
    pub width: f32,
    /// How much velocity changes loudness, 0..1.
    pub velocity: f32,
    /// How the amp envelope's decay and release fall, 0..1: 0 a straight
    /// line (the original), up to a steep curve that drops fast and then
    /// tails off, like a struck or plucked note.
    pub env_curve: f32,
    /// Accent on loud notes (velocity 100 and up): louder and brighter.
    pub accent: f32,
    /// Pitch bend range in semitones.
    pub bend_range: f32,
    // Effects.
    /// Chorus mix, 0..1 (0 = off).
    pub chorus: f32,
    /// Hz.
    pub chorus_rate: f32,
    /// 0..1.
    pub chorus_depth: f32,
    /// Hardware imperfection, 0..1 (0 = off): each note a little off
    /// pitch and brightness, oscillators drifting, free-running phases,
    /// a soft saturation and a faint noise floor.
    pub analog: f32,
    /// Bit-crusher depth in bits, 1..16 (0 = off).
    pub crush_bits: f32,
    /// Echo mix, 0..1 (0 = off).
    pub echo: f32,
    /// Seconds between repeats, 0.02..2.
    pub echo_time: f32,
    /// How much each repeat feeds the next, 0..0.9.
    pub echo_feedback: f32,
    /// Bit-crusher sample-rate reduction: hold every sample this many
    /// times, 1..32 (1 = off).
    pub crush_down: f32,
}

impl Default for SynthControls {
    fn default() -> Self {
        SynthControls {
            model: SynthModel::Default,
            osc1_octave: 0,
            osc1_semi: 0,
            osc1_fine: 0.0,
            osc1_level: 1.0,
            osc2_wave: None,
            osc2_octave: 0,
            osc2_semi: 0,
            osc2_level: 1.0,
            osc2_env: 0.0,
            sync: false,
            pw: 0.5,
            sub: 0.0,
            noise: 0.0,
            air: 0.0,
            low_cut: 0.0,
            fm: 0.0,
            fm_ratio: 1.0,
            fm2: 0.0,
            fm_decay: 1.0,
            filter_type: FilterType::LowPass,
            filter_kind: FilterKind::Classic,
            drive: 0.0,
            key_track: 0.0,
            filter_env: 0.0,
            vel_filter: 0.0,
            f_attack: 0.005,
            f_decay: 0.4,
            f_sustain: 0.0,
            f_release: 0.3,
            lfo_shape: LfoShape::Sine,
            lfo_rate: 5.0,
            lfo_depth: 0.0,
            wheel_depth: 1.0,
            lfo_pitch: 0.5,
            lfo_filter: 0.0,
            lfo_pwm: 0.0,
            lfo_amp: 0.0,
            glide: 0.0,
            mode: VoiceMode::Poly,
            voices: MAX_VOICES,
            unison: 1,
            spread: 15.0,
            width: 0.5,
            velocity: 1.0,
            env_curve: 0.0,
            accent: 0.0,
            bend_range: 2.0,
            chorus: 0.0,
            chorus_rate: 0.5,
            chorus_depth: 0.5,
            analog: 0.0,
            crush_bits: 0.0,
            crush_down: 1.0,
            echo: 0.0,
            echo_time: 0.375,
            echo_feedback: 0.35,
        }
    }
}

impl SynthControls {
    pub fn is_default(&self) -> bool {
        *self == SynthControls::default()
    }
}

impl Instrument {
    /// Plays through the original engine, bit for bit as it always did:
    /// none of the newer controls has been touched.
    pub fn is_classic(&self) -> bool {
        self.ext.is_default()
    }

    /// The model this instrument started from, and whether it has been
    /// changed since.
    pub fn model_edited(&self) -> bool {
        // A drum kit over the synth does not edit it.
        self.ext.model.preset()
            != Instrument {
                kit: None,
                kit_mix: Default::default(),
                ..*self
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_model_is_the_original_instrument() {
        assert_eq!(SynthModel::Default.preset(), Instrument::default());
        assert!(Instrument::default().is_classic());
        for m in SynthModel::ALL {
            assert_eq!(m.preset().ext.model, m);
            assert!(!m.preset().model_edited());
            if m != SynthModel::Default {
                assert!(!m.preset().is_classic(), "{m:?}");
            }
        }
    }

    #[test]
    fn old_instruments_read_and_write_as_before() {
        // What the instrument always saved.
        let old = r#"{"wave":"Saw","detune":7.0,"attack":0.005,"decay":0.25,"sustain":0.7,"release":0.25,"cutoff":6000.0,"resonance":0.15,"gain_db":-10.0}"#;
        assert_eq!(serde_json::to_string(&Instrument::default()).unwrap(), old);
        let back: Instrument = serde_json::from_str(old).unwrap();
        assert_eq!(back, Instrument::default());
        let sq = r#"{"wave":"Square","detune":0.0,"attack":0.1,"decay":0.25,"sustain":0.7,"release":0.25,"cutoff":900.0,"resonance":0.5,"gain_db":-4.0}"#;
        let i: Instrument = serde_json::from_str(sq).unwrap();
        assert!(i.is_classic());
        assert_eq!(serde_json::to_string(&i).unwrap(), sq);
        // New controls round-trip.
        for m in SynthModel::ALL {
            let p = m.preset();
            let j = serde_json::to_string(&p).unwrap();
            assert_eq!(serde_json::from_str::<Instrument>(&j).unwrap(), p);
        }
        // A file with only some of the new controls.
        let part: Instrument =
            serde_json::from_str(r#"{"wave":"Saw","ext":{"model":"AcidLine","glide":0.1}}"#)
                .unwrap();
        assert_eq!(part.ext.model, SynthModel::AcidLine);
        assert_eq!(part.ext.glide, 0.1);
        assert_eq!(part.ext.voices, MAX_VOICES);
        assert_eq!(part.cutoff, 6000.0);
    }

    #[test]
    fn a_model_name_this_build_does_not_know_opens_as_default() {
        let m: SynthModel = serde_json::from_str("\"SomethingNewer\"").unwrap();
        assert_eq!(m, SynthModel::Default);
        for m in SynthModel::ALL {
            let j = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<SynthModel>(&j).unwrap(), m);
        }
    }
}
