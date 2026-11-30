// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Built-in drum kits and the General MIDI percussion map.
//!
//! AF2 Drums is a choice of the built-in instrument: a MIDI track whose
//! [`Instrument::kit`] is set plays its notes through the drum instrument
//! (synthesized in `af2-engine`'s `drums` module) instead of the synth,
//! with the synth's own settings kept underneath, so going back to the
//! synth restores them. `kit` is the kit preset; [`Instrument::kit_mix`]
//! lets each piece group ([`DrumPart`]: kick, snare, hats, toms, cymbals,
//! percussion) come from another kit, with its own level and tuning, so
//! kits can be mixed and matched. Both fields are saved only when set:
//! older sessions read and save exactly as before, and an older session's
//! kit plays every piece from that kit, as it always did.
//!
//! Notes follow the General MIDI percussion map, keys 35 to 81
//! ([`GM_DRUM_FIRST`]..=[`GM_DRUM_LAST`]); [`gm_drum_name`] names them for
//! the piano roll's key labels and the drum roll.

use serde::{Deserialize, Serialize};

use crate::midi::Instrument;
use crate::session::{Track, TrackKind};

/// The first and last keys of the General MIDI percussion map.
pub const GM_DRUM_FIRST: u8 = 35;
pub const GM_DRUM_LAST: u8 = 81;

/// The built-in drum kits. Both are synthesized (no samples).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
pub enum DrumKit {
    /// Soft, warm, close-miked home recording: a muted, slightly boomy
    /// kick, a snare with a short room and a little rattle, tight hats.
    #[default]
    BedroomPop,
    /// Dusty, sampled-from-vinyl: a punchy saturated kick, a crunchy
    /// snare, tape-saturated and band-limited, with a faint tape wow,
    /// hiss and crackle on the kit.
    LofiPop,
}

/// Read by name. A kit this build doesn't know (one from a newer build)
/// opens as the first kit, so the track still plays drums.
impl<'de> Deserialize<'de> for DrumKit {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        Ok(DrumKit::ALL
            .into_iter()
            .find(|k| format!("{k:?}") == name)
            .unwrap_or_default())
    }
}

impl DrumKit {
    pub const ALL: [DrumKit; 2] = [DrumKit::BedroomPop, DrumKit::LofiPop];

    pub fn name(self) -> &'static str {
        match self {
            DrumKit::BedroomPop => "Bedroom Pop Kit",
            DrumKit::LofiPop => "Lo-fi Pop Kit",
        }
    }

    /// The kit's name without "Kit", for AF2 Drums' preset and piece
    /// choices.
    pub fn short(self) -> &'static str {
        match self {
            DrumKit::BedroomPop => "Bedroom Pop",
            DrumKit::LofiPop => "Lo-fi Pop",
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            DrumKit::BedroomPop => {
                "Soft, warm, close-miked home kit: muted kick, roomy snare, tight hats"
            }
            DrumKit::LofiPop => {
                "Dusty sampled-from-vinyl kit: punchy saturated kick, crunchy snare, tape and crackle"
            }
        }
    }
}

/// The piece groups of a kit. Each can come from any kit (see
/// [`DrumMix`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrumPart {
    Kick,
    /// Snares, side stick and clap.
    Snare,
    HiHats,
    Toms,
    /// Crashes, rides, china and splash.
    Cymbals,
    /// Hand percussion, tambourine, shakers, cowbell...
    Percussion,
}

impl DrumPart {
    pub const ALL: [DrumPart; 6] = [
        DrumPart::Kick,
        DrumPart::Snare,
        DrumPart::HiHats,
        DrumPart::Toms,
        DrumPart::Cymbals,
        DrumPart::Percussion,
    ];

    pub fn name(self) -> &'static str {
        match self {
            DrumPart::Kick => "Kick",
            DrumPart::Snare => "Snare",
            DrumPart::HiHats => "Hi-hats",
            DrumPart::Toms => "Toms",
            DrumPart::Cymbals => "Cymbals",
            DrumPart::Percussion => "Percussion",
        }
    }

    /// The name it is saved under.
    fn tag(self) -> &'static str {
        match self {
            DrumPart::Kick => "Kick",
            DrumPart::Snare => "Snare",
            DrumPart::HiHats => "HiHats",
            DrumPart::Toms => "Toms",
            DrumPart::Cymbals => "Cymbals",
            DrumPart::Percussion => "Percussion",
        }
    }

    /// The group General MIDI drum `key` belongs to (None off the map).
    pub fn of(key: u8) -> Option<DrumPart> {
        Some(match key {
            35 | 36 => DrumPart::Kick,
            37..=40 => DrumPart::Snare,
            42 | 44 | 46 => DrumPart::HiHats,
            41 | 43 | 45 | 47 | 48 | 50 => DrumPart::Toms,
            49 | 51 | 52 | 53 | 55 | 57 | 59 => DrumPart::Cymbals,
            54 | 56 | 58 | 60..=81 => DrumPart::Percussion,
            _ => return None,
        })
    }
}

/// One piece group's settings: which kit it comes from (None = the kit
/// preset's), its level and its tuning.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PartSetup {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<DrumKit>,
    /// dB, [`PartSetup::LEVEL_MIN`]..=[`PartSetup::LEVEL_MAX`].
    #[serde(skip_serializing_if = "is_zero")]
    pub level_db: f32,
    /// Semitones, -[`PartSetup::TUNE_MAX`]..=[`PartSetup::TUNE_MAX`].
    #[serde(skip_serializing_if = "is_zero")]
    pub tune: f32,
}

fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

fn finite_in(x: f32, lo: f32, hi: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        0.0
    }
}

impl PartSetup {
    pub const LEVEL_MIN: f32 = -24.0;
    pub const LEVEL_MAX: f32 = 12.0;
    pub const TUNE_MAX: f32 = 12.0;

    /// The level, kept in range (and 0 for a damaged value).
    pub fn level(&self) -> f32 {
        finite_in(self.level_db, Self::LEVEL_MIN, Self::LEVEL_MAX)
    }

    /// The tuning in semitones, kept in range.
    pub fn semitones(&self) -> f32 {
        finite_in(self.tune, -Self::TUNE_MAX, Self::TUNE_MAX)
    }
}

/// AF2 Drums' mix and match: for each [`DrumPart`], the kit it comes from
/// and its level and tuning. The default plays every piece from the kit
/// preset, untouched (an older session's kit).
///
/// Saved as a map from piece group to its settings, with only what was
/// changed written; a group or value this build doesn't know is skipped,
/// and a damaged one reads as the default, so a session always opens.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DrumMix {
    pub parts: [PartSetup; 6],
}

impl DrumMix {
    pub fn is_default(&self) -> bool {
        *self == DrumMix::default()
    }

    pub fn part(&self, p: DrumPart) -> &PartSetup {
        &self.parts[p as usize]
    }

    pub fn part_mut(&mut self, p: DrumPart) -> &mut PartSetup {
        &mut self.parts[p as usize]
    }

    /// The kit `p` comes from when the preset is `kit`.
    pub fn source(&self, p: DrumPart, kit: DrumKit) -> DrumKit {
        self.part(p).source.unwrap_or(kit)
    }

    /// The piece group, kit, level (dB) and tuning (semitones) that
    /// `key` plays with the preset `kit` (None off the drum map).
    pub fn route(&self, kit: DrumKit, key: u8) -> Option<(DrumPart, DrumKit, f32, f32)> {
        let p = DrumPart::of(key)?;
        let s = self.part(p);
        Some((p, s.source.unwrap_or(kit), s.level(), s.semitones()))
    }
}

impl Serialize for DrumMix {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let set: Vec<DrumPart> = DrumPart::ALL
            .into_iter()
            .filter(|p| *self.part(*p) != PartSetup::default())
            .collect();
        let mut m = s.serialize_map(Some(set.len()))?;
        for p in set {
            m.serialize_entry(p.tag(), self.part(p))?;
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for DrumMix {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Lenient<T> {
            Ok(T),
            #[allow(dead_code)]
            Bad(serde::de::IgnoredAny),
        }
        let mut mix = DrumMix::default();
        let Lenient::Ok(map) =
            Lenient::<std::collections::BTreeMap<String, Lenient<PartSetup>>>::deserialize(d)?
        else {
            return Ok(mix);
        };
        for (k, v) in map {
            let part = DrumPart::ALL.into_iter().find(|p| p.tag() == k);
            if let (Some(p), Lenient::Ok(s)) = (part, v) {
                *mix.part_mut(p) = s;
            }
        }
        Ok(mix)
    }
}

/// Whether `key` is on the General MIDI percussion map.
pub fn is_gm_drum(key: u8) -> bool {
    (GM_DRUM_FIRST..=GM_DRUM_LAST).contains(&key)
}

/// The General MIDI percussion name of `key` ("Kick", "Snare", "Closed
/// Hat"...), or "" for a key off the map.
pub fn gm_drum_name(key: u8) -> &'static str {
    match key {
        35 => "Kick 2",
        36 => "Kick",
        37 => "Side Stick",
        38 => "Snare",
        39 => "Clap",
        40 => "Snare 2",
        41 => "Low Floor Tom",
        42 => "Closed Hat",
        43 => "High Floor Tom",
        44 => "Pedal Hat",
        45 => "Low Tom",
        46 => "Open Hat",
        47 => "Low-Mid Tom",
        48 => "High-Mid Tom",
        49 => "Crash",
        50 => "High Tom",
        51 => "Ride",
        52 => "China",
        53 => "Ride Bell",
        54 => "Tambourine",
        55 => "Splash",
        56 => "Cowbell",
        57 => "Crash 2",
        58 => "Vibraslap",
        59 => "Ride 2",
        60 => "High Bongo",
        61 => "Low Bongo",
        62 => "Mute High Conga",
        63 => "Open High Conga",
        64 => "Low Conga",
        65 => "High Timbale",
        66 => "Low Timbale",
        67 => "High Agogo",
        68 => "Low Agogo",
        69 => "Cabasa",
        70 => "Maracas",
        71 => "Short Whistle",
        72 => "Long Whistle",
        73 => "Short Guiro",
        74 => "Long Guiro",
        75 => "Claves",
        76 => "High Wood Block",
        77 => "Low Wood Block",
        78 => "Mute Cuica",
        79 => "Open Cuica",
        80 => "Mute Triangle",
        81 => "Open Triangle",
        _ => "",
    }
}

/// The choke group of `key` (0 = none). A hit cuts off whatever else in
/// its group is still sounding: the closed and pedal hats cut the open
/// hat, the mute cuica, triangle and short whistle their open versions.
pub fn choke_group(key: u8) -> u8 {
    match key {
        42 | 44 | 46 => 1,
        78 | 79 => 2,
        80 | 81 => 3,
        71 | 72 => 4,
        _ => 0,
    }
}

impl Instrument {
    /// Plays AF2 Drums (the synth's settings are kept, unused).
    pub fn is_drums(&self) -> bool {
        self.kit.is_some()
    }
}

impl Track {
    /// The built-in drum kit this track plays, if it plays one (a MIDI
    /// track with no SoundFont or plug-in instrument over its kit).
    pub fn drum_kit(&self) -> Option<DrumKit> {
        if self.kind == TrackKind::Midi
            && self.soundfont.is_none()
            && self.instrument_plugin.is_none()
        {
            self.instrument.kit
        } else {
            None
        }
    }

    /// A drum track: its notes are General MIDI drum hits (a built-in
    /// kit, or a SoundFont's drum bank 128), for the drum roll and key
    /// labels.
    pub fn is_drums(&self) -> bool {
        self.drum_kit().is_some()
            || (self.kind == TrackKind::Midi
                && self.instrument_plugin.is_none()
                && self.soundfont.as_ref().is_some_and(|f| f.bank == 128))
            // A plug-in drum instrument (see `PluginData::plays_drums`).
            || (self.kind == TrackKind::Midi
                && self
                    .instrument_plugin
                    .as_ref()
                    .is_some_and(|s| s.plugin_data().plays_drums()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_gm_key_is_named_and_others_are_not() {
        for k in 0..=127u8 {
            assert_eq!(!gm_drum_name(k).is_empty(), is_gm_drum(k), "{k}");
        }
        assert_eq!(gm_drum_name(36), "Kick");
        assert_eq!(gm_drum_name(38), "Snare");
        assert_eq!(gm_drum_name(42), "Closed Hat");
        assert_eq!(gm_drum_name(81), "Open Triangle");
    }

    #[test]
    fn kits_save_by_name_and_an_unknown_kit_is_still_drums() {
        for k in DrumKit::ALL {
            let j = serde_json::to_string(&k).unwrap();
            assert_eq!(serde_json::from_str::<DrumKit>(&j).unwrap(), k);
        }
        let k: DrumKit = serde_json::from_str("\"SomeNewerKit\"").unwrap();
        assert_eq!(k, DrumKit::BedroomPop);
    }

    #[test]
    fn an_instrument_with_a_kit_round_trips_and_one_without_saves_as_before() {
        let old = r#"{"wave":"Saw","detune":7.0,"attack":0.005,"decay":0.25,"sustain":0.7,"release":0.25,"cutoff":6000.0,"resonance":0.15,"gain_db":-10.0}"#;
        let i: Instrument = serde_json::from_str(old).unwrap();
        assert!(!i.is_drums());
        assert_eq!(serde_json::to_string(&i).unwrap(), old);
        for k in DrumKit::ALL {
            let d = Instrument {
                kit: Some(k),
                ..Instrument::default()
            };
            let j = serde_json::to_string(&d).unwrap();
            let back: Instrument = serde_json::from_str(&j).unwrap();
            assert_eq!(back, d);
            assert!(back.is_drums());
        }
    }

    #[test]
    fn a_track_is_drums_only_when_its_kit_plays() {
        let mut s = crate::Session::default();
        let id = s.add_track_of(TrackKind::Midi);
        let t = s.track_mut(id).unwrap();
        assert!(!t.is_drums());
        t.instrument.kit = Some(DrumKit::LofiPop);
        assert_eq!(t.drum_kit(), Some(DrumKit::LofiPop));
        assert!(t.is_drums());
        // A SoundFont plays over it: the kit is kept but not heard.
        t.soundfont = Some(crate::midi::SoundFontRef {
            path: "x.sf2".into(),
            bank: 0,
            program: 0,
            preset_name: String::new(),
            gain_db: 0.0,
        });
        assert_eq!(t.drum_kit(), None);
        assert!(!t.is_drums());
        t.soundfont.as_mut().unwrap().bank = 128;
        assert!(t.is_drums());
    }

    #[test]
    fn a_session_with_a_drum_track_round_trips() {
        let mut s = crate::Session::new("drums", 48_000, 2);
        let id = s.add_track_of(TrackKind::Midi);
        s.track_mut(id).unwrap().instrument.kit = Some(DrumKit::LofiPop);
        let j = s.to_json();
        assert!(j.contains("\"kit\": \"LofiPop\""), "{j}");
        let back = crate::Session::from_json(&j).unwrap();
        assert_eq!(back, s);
        let t = back.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(t.drum_kit(), Some(DrumKit::LofiPop));
        assert_eq!(back.to_json(), j);
    }

    #[test]
    fn an_older_session_without_a_kit_is_unchanged() {
        let mut s = crate::Session::new("synth", 48_000, 2);
        s.add_track_of(TrackKind::Midi);
        s.add_track_of(TrackKind::Audio);
        let j = s.to_json();
        // Nothing new is written for a track that plays the synth.
        assert!(!j.contains("\"kit\""));
        let back = crate::Session::from_json(&j).unwrap();
        assert_eq!(back, s);
        assert!(back.tracks.iter().all(|t| !t.is_drums()));
        assert_eq!(back.to_json(), j);
    }

    #[test]
    fn every_gm_key_has_a_piece_group_and_others_do_not() {
        for k in 0..=127u8 {
            assert_eq!(DrumPart::of(k).is_some(), is_gm_drum(k), "{k}");
        }
        assert_eq!(DrumPart::of(36), Some(DrumPart::Kick));
        assert_eq!(DrumPart::of(39), Some(DrumPart::Snare));
        assert_eq!(DrumPart::of(46), Some(DrumPart::HiHats));
        assert_eq!(DrumPart::of(49), Some(DrumPart::Cymbals));
    }

    #[test]
    fn an_old_kit_only_session_loads_with_every_piece_from_its_kit() {
        // As an older build saved it: just the kit, no mix.
        let old = r#"{"wave":"Saw","detune":7.0,"attack":0.005,"decay":0.25,"sustain":0.7,"release":0.25,"cutoff":6000.0,"resonance":0.15,"gain_db":-10.0,"kit":"LofiPop"}"#;
        let i: Instrument = serde_json::from_str(old).unwrap();
        assert!(i.is_drums());
        assert_eq!(i.kit, Some(DrumKit::LofiPop));
        assert!(i.kit_mix.is_default());
        for key in GM_DRUM_FIRST..=GM_DRUM_LAST {
            let (_, src, lvl, tune) = i.kit_mix.route(DrumKit::LofiPop, key).unwrap();
            assert_eq!((src, lvl, tune), (DrumKit::LofiPop, 0.0, 0.0), "{key}");
        }
        // And it saves exactly as it was.
        assert_eq!(serde_json::to_string(&i).unwrap(), old);
    }

    #[test]
    fn a_mixed_kit_round_trips_and_saves_only_what_changed() {
        let mut i = Instrument {
            kit: Some(DrumKit::BedroomPop),
            ..Instrument::default()
        };
        i.kit_mix.part_mut(DrumPart::HiHats).source = Some(DrumKit::LofiPop);
        i.kit_mix.part_mut(DrumPart::Snare).level_db = -3.0;
        i.kit_mix.part_mut(DrumPart::Toms).tune = 2.0;
        let j = serde_json::to_string(&i).unwrap();
        assert!(
            j.contains(r#""kit_mix":{"Snare":{"level_db":-3.0},"HiHats":{"source":"LofiPop"},"Toms":{"tune":2.0}}"#),
            "{j}"
        );
        let back: Instrument = serde_json::from_str(&j).unwrap();
        assert_eq!(back, i);
        assert!(back.is_drums());
        assert_eq!(
            back.kit_mix.route(DrumKit::BedroomPop, 42).unwrap().1,
            DrumKit::LofiPop
        );
        assert_eq!(
            back.kit_mix.route(DrumKit::BedroomPop, 36).unwrap().1,
            DrumKit::BedroomPop
        );
        // In a whole session too.
        let mut s = crate::Session::new("mixed", 48_000, 2);
        let id = s.add_track_of(TrackKind::Midi);
        s.track_mut(id).unwrap().instrument = i;
        let j = s.to_json();
        let back = crate::Session::from_json(&j).unwrap();
        assert_eq!(back, s);
        assert!(back.tracks.iter().find(|t| t.id == id).unwrap().is_drums());
    }

    #[test]
    fn a_damaged_or_newer_mix_still_opens() {
        let j = r#"{"kit":"BedroomPop","kit_mix":{"Kick":{"source":"FutureKit","level_db":-2.0},"Cowbells":{"tune":3.0},"Snare":{"level_db":"loud"},"Toms":{"tune":1e9}}}"#;
        let i: Instrument = serde_json::from_str(j).unwrap();
        assert!(i.is_drums());
        // An unknown kit plays the first; an unknown group is skipped.
        assert_eq!(
            i.kit_mix.part(DrumPart::Kick).source,
            Some(DrumKit::BedroomPop)
        );
        assert_eq!(i.kit_mix.part(DrumPart::Kick).level_db, -2.0);
        assert_eq!(*i.kit_mix.part(DrumPart::Snare), PartSetup::default());
        assert_eq!(
            i.kit_mix.part(DrumPart::Toms).semitones(),
            PartSetup::TUNE_MAX
        );
        let i: Instrument = serde_json::from_str(r#"{"kit":"LofiPop","kit_mix":7}"#).unwrap();
        assert!(i.kit_mix.is_default());
    }

    #[test]
    fn hats_cuica_triangle_and_whistle_share_choke_groups() {
        assert_eq!(choke_group(42), choke_group(46));
        assert_eq!(choke_group(44), choke_group(46));
        assert_eq!(choke_group(78), choke_group(79));
        assert_eq!(choke_group(80), choke_group(81));
        assert_eq!(choke_group(71), choke_group(72));
        assert_eq!(choke_group(36), 0);
        assert_ne!(choke_group(42), choke_group(80));
    }
}
