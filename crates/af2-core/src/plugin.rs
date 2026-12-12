// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! What an effect slot holding a VST3 plug-in keeps (in `EffectSlot.data`,
//! as JSON): which running copy it is, the plug-in's name for when it is
//! missing, its control values (keys `p<param id>`, normalized 0..1, as
//! Audiform sessions store them) and its settings blob (base64, the form
//! Audiform sessions keep in `plugin_state`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// The effect id prefix of a plug-in slot: `vst3:<32 hex class id>`.
pub const PREFIX: &str = "vst3:";

/// The effect id prefix of a native (Rust) plug-in slot:
/// `native:<the plug-in's own id>`. Its slot data is the same
/// [`PluginData`] (values normalized 0..1 by parameter id).
pub const NATIVE_PREFIX: &str = "native:";

/// A plug-in slot, VST3/VST2 or native: its settings are [`PluginData`].
pub fn is_plugin(effect: &str) -> bool {
    effect.starts_with(PREFIX) || is_native(effect)
}

/// A native (Rust) plug-in slot.
pub fn is_native(effect: &str) -> bool {
    effect.starts_with(NATIVE_PREFIX)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginData {
    /// This slot's running copy (unique per slot; copies of a slot get a
    /// new one).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub inst: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vendor: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// A track instrument: its notes show in the Piano Roll's drum roll.
    /// None follows the plug-in's name (see [`PluginData::plays_drums`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drum_roll: Option<bool>,
    /// A track instrument: the drum key map its notes are named by in
    /// the Piano Roll ("gm", "ad2"). None follows the plug-in's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_map: Option<String>,
    /// A native stand-in's slot: the third-party plug-in it replaced, as
    /// the session had it (see [`Original`]). None everywhere else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stands_in: Option<Box<Original>>,
    /// A third-party slot the user switched back from its stand-in ("Use
    /// the original"): no stand-in replaces it again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_original: bool,
    /// An ARA-capable plug-in on an audio track that the user switched to
    /// ARA: it reads the track's clips and plays them itself. Off, it is a
    /// plain effect on the track's sound.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_ara: bool,
    /// An ARA plug-in on a track: its maker's ARA document as the plug-in
    /// stored it (base64), what it did to the session's clips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ara_doc: Option<String>,
}

/// The third-party plug-in a native stand-in replaced in a slot, kept as
/// the session had it, so saving to another program's format, switching
/// back, or opening the session where the stand-in is missing gives the
/// original exactly.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Original {
    /// Its effect id (`vst3:<32 hex>`).
    pub effect: String,
    /// Its running copy's id, given back when it returns.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub inst: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vendor: String,
    /// Its control values (keys `p<id>`, normalized 0..1).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, f64>,
    /// Its settings blob (base64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// The rest of its slot data (a drum map, the drum roll switch), as
    /// JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
}

pub fn param_key(id: u32) -> String {
    format!("p{id}")
}

pub fn param_id(key: &str) -> Option<u32> {
    key.strip_prefix('p')?.parse().ok()
}

/// A fresh id for a running copy.
pub fn new_inst() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!("{:016x}{:08x}{:04x}", t, std::process::id(), n & 0xffff)
}

impl PluginData {
    /// Whether an instrument plug-in's notes are drum hits (the drum
    /// roll): as the user set it, else when its name says "drum"
    /// (Addictive Drums, Superior Drummer...).
    pub fn plays_drums(&self) -> bool {
        self.drum_roll
            .unwrap_or_else(|| self.name.to_lowercase().contains("drum"))
    }

    pub fn parse(data: Option<&str>) -> PluginData {
        data.and_then(|d| serde_json::from_str(d).ok())
            .unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn param(&self, id: u32) -> Option<f64> {
        self.params.get(&param_key(id)).copied()
    }

    pub fn set_param(&mut self, id: u32, v: f64) {
        self.params.insert(param_key(id), v);
    }

    /// The control values as (id, value).
    pub fn pairs(&self) -> Vec<(u32, f64)> {
        self.params
            .iter()
            .filter_map(|(k, v)| Some((param_id(k)?, *v)))
            .collect()
    }
}

impl crate::session::EffectSlot {
    /// A plug-in slot's data (empty for other effects).
    pub fn plugin_data(&self) -> PluginData {
        PluginData::parse(self.data.as_deref())
    }

    pub fn set_plugin_data(&mut self, d: &PluginData) {
        self.data = Some(d.to_json());
    }

    /// A native stand-in's slot: the plug-in it replaced.
    pub fn stand_in_original(&self) -> Option<Original> {
        if !is_native(&self.effect)
            || !self
                .data
                .as_deref()
                .is_some_and(|d| d.contains("\"stands_in\""))
        {
            return None;
        }
        self.plugin_data().stands_in.map(|b| *b)
    }

    /// Whether this is a native stand-in's slot.
    pub fn is_stand_in(&self) -> bool {
        self.stand_in_original().is_some()
    }

    /// A third-party plug-in slot (`vst3:`) that a stand-in may replace:
    /// not one the user switched back to.
    pub fn may_take_stand_in(&self) -> bool {
        self.effect.starts_with(PREFIX)
            && !self.data.as_deref().is_some_and(|d| {
                d.contains("\"keep_original\"") && PluginData::parse(Some(d)).keep_original
            })
    }

    /// The slot as the original plug-in had it: itself for any slot but a
    /// stand-in's. For writing other programs' formats.
    pub fn as_original(&self) -> std::borrow::Cow<'_, crate::session::EffectSlot> {
        match self.stand_in_original() {
            Some(o) => {
                let mut s = self.clone();
                s.set_original(o, false);
                std::borrow::Cow::Owned(s)
            }
            None => std::borrow::Cow::Borrowed(self),
        }
    }

    /// Puts the original back in a stand-in's slot (the stand-in's own
    /// settings are dropped). `keep`: the user chose it, so no stand-in
    /// replaces it again. False when this is no stand-in's slot.
    pub fn use_original(&mut self, keep: bool) -> bool {
        match self.stand_in_original() {
            Some(o) => {
                self.set_original(o, keep);
                true
            }
            None => false,
        }
    }

    fn set_original(&mut self, o: Original, keep: bool) {
        let mut d = o
            .extra
            .as_deref()
            .map(|e| PluginData::parse(Some(e)))
            .unwrap_or_default();
        d.inst = if o.inst.is_empty() {
            new_inst()
        } else {
            o.inst
        };
        d.name = o.name;
        d.vendor = o.vendor;
        d.params = o.params;
        d.state = o.state;
        d.stands_in = None;
        d.keep_original = keep;
        self.effect = o.effect;
        self.values.clear();
        self.set_plugin_data(&d);
    }

    /// Replaces a third-party plug-in slot with native stand-in `effect`
    /// (`native:<id>`) and its settings `stand_in` (made from the
    /// original's). The original is kept in the slot's data; the slot's
    /// place, power and sidechain stay.
    pub fn use_stand_in(&mut self, effect: &str, mut stand_in: PluginData) {
        let mut d = self.plugin_data();
        let extra = PluginData {
            drum_roll: d.drum_roll,
            key_map: d.key_map.clone(),
            ..Default::default()
        };
        let o = Original {
            effect: std::mem::take(&mut self.effect),
            inst: std::mem::take(&mut d.inst),
            name: std::mem::take(&mut d.name),
            vendor: std::mem::take(&mut d.vendor),
            params: std::mem::take(&mut d.params),
            state: d.state.take(),
            extra: (extra != PluginData::default()).then(|| extra.to_json()),
        };
        if stand_in.inst.is_empty() {
            stand_in.inst = new_inst();
        }
        stand_in.drum_roll = stand_in.drum_roll.or(d.drum_roll);
        stand_in.key_map = stand_in.key_map.or(d.key_map);
        stand_in.keep_original = false;
        stand_in.stands_in = Some(Box::new(o));
        self.effect = effect.to_string();
        self.values.clear();
        self.set_plugin_data(&stand_in);
    }
}

impl crate::session::Session {
    /// Every effect slot in the session: clip, track and master chains,
    /// and track instruments.
    pub fn for_each_slot_mut(&mut self, mut f: impl FnMut(&mut crate::session::EffectSlot)) {
        for t in &mut self.tracks {
            for c in &mut t.clips {
                c.props.chain.iter_mut().for_each(&mut f);
            }
            t.chain.iter_mut().for_each(&mut f);
            if let Some(s) = &mut t.instrument_plugin {
                f(s);
            }
        }
        self.master_chain.iter_mut().for_each(&mut f);
    }

    /// Whether any slot is a native stand-in's.
    pub fn has_stand_ins(&self) -> bool {
        let any = |c: &[crate::session::EffectSlot]| c.iter().any(|s| s.is_stand_in());
        any(&self.master_chain)
            || self.tracks.iter().any(|t| {
                any(&t.chain)
                    || t.instrument_plugin
                        .as_ref()
                        .is_some_and(|s| s.is_stand_in())
                    || t.clips.iter().any(|c| any(&c.props.chain))
            })
    }

    /// The session with every stand-in's slot holding its original again
    /// (for writing other programs' formats).
    pub fn with_originals(&self) -> std::borrow::Cow<'_, crate::session::Session> {
        if !self.has_stand_ins() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut s = self.clone();
        s.for_each_slot_mut(|slot| {
            slot.use_original(false);
        });
        std::borrow::Cow::Owned(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_data_round_trips_and_ids_are_unique() {
        let mut d = PluginData {
            inst: new_inst(),
            name: "Gain".into(),
            ..Default::default()
        };
        d.set_param(7, 0.25);
        d.state = Some("AAAA".into());
        let back = PluginData::parse(Some(&d.to_json()));
        assert_eq!(back, d);
        assert_eq!(back.pairs(), vec![(7, 0.25)]);
        assert_eq!(param_id("p42"), Some(42));
        assert_eq!(param_id("x"), None);
        assert_ne!(new_inst(), new_inst());
        assert_eq!(PluginData::parse(Some("not json")), PluginData::default());
    }

    #[test]
    fn a_stand_in_keeps_its_original_and_gives_it_back() {
        let original = PluginData {
            inst: "abc".into(),
            name: "Old Echo".into(),
            vendor: "Nobody Audio".into(),
            state: Some("AQID".into()),
            key_map: Some("gm".into()),
            params: [("p7".to_string(), 0.5)].into_iter().collect(),
            ..Default::default()
        };
        let mut slot = crate::EffectSlot {
            position: Some(3),
            effect: "vst3:00112233445566778899AABBCCDDEEFF".into(),
            values: Vec::new(),
            bypass: true,
            sidechain: None,
            data: Some(original.to_json()),
            ext_id: Some("x1".into()),
        };
        let before = slot.clone();
        // Old slot data reads as before: no new keys.
        assert!(!original.to_json().contains("stands_in"));
        assert!(!original.to_json().contains("keep_original"));
        assert!(slot.may_take_stand_in() && !slot.is_stand_in());
        assert!(!slot.use_original(true), "no stand-in here");

        let mut mine = PluginData::default();
        mine.set_param(0, 0.25);
        slot.use_stand_in("native:org.example.echo", mine);
        assert_eq!(slot.effect, "native:org.example.echo");
        assert!(slot.is_stand_in() && !slot.may_take_stand_in());
        assert_eq!(
            (slot.position, slot.bypass, slot.ext_id.as_deref()),
            (Some(3), true, Some("x1"))
        );
        let d = slot.plugin_data();
        assert_eq!(d.param(0), Some(0.25));
        assert_eq!(d.key_map.as_deref(), Some("gm"));
        assert!(!d.inst.is_empty() && d.inst != "abc");
        let o = slot.stand_in_original().unwrap();
        assert_eq!(
            (o.effect.as_str(), o.name.as_str()),
            ("vst3:00112233445566778899AABBCCDDEEFF", "Old Echo")
        );
        // Survives a save.
        let json = serde_json::to_string(&slot).unwrap();
        let back: crate::EffectSlot = serde_json::from_str(&json).unwrap();
        assert_eq!(back, slot);

        // Written to other formats as the original, unchanged.
        assert_eq!(*slot.as_original(), before);
        // Switched back by the user: kept from then on.
        let mut s2 = slot.clone();
        assert!(s2.use_original(true));
        assert_eq!(s2.effect, before.effect);
        assert_eq!(s2.plugin_data().params, original.params);
        assert!(s2.plugin_data().keep_original && !s2.may_take_stand_in());
        // Put back without keeping: exactly as it was.
        assert!(slot.use_original(false));
        assert_eq!(slot, before);
    }

    #[test]
    fn a_session_lists_every_slot_and_writes_originals() {
        let mut s = crate::Session::default();
        let id = s.add_track_of(crate::TrackKind::Midi);
        let mk = |e: &str| crate::EffectSlot {
            position: None,
            effect: e.into(),
            values: Vec::new(),
            bypass: false,
            sidechain: None,
            data: Some(
                PluginData {
                    inst: new_inst(),
                    ..Default::default()
                }
                .to_json(),
            ),
            ext_id: None,
        };
        let t = s.track_mut(id).unwrap();
        t.chain.push(mk("vst3:00000000000000000000000000000001"));
        t.instrument_plugin = Some(mk("vst3:00000000000000000000000000000002"));
        s.master_chain.push(mk("gain"));
        let mut n = 0;
        s.for_each_slot_mut(|_| n += 1);
        assert_eq!(n, 3);
        assert!(!s.has_stand_ins());
        assert!(matches!(s.with_originals(), std::borrow::Cow::Borrowed(_)));
        let plain = s.clone();
        s.track_mut(id).unwrap().chain[0]
            .use_stand_in("native:org.example.a", PluginData::default());
        assert!(s.has_stand_ins());
        assert_ne!(s, plain);
        assert_eq!(*s.with_originals(), plain);
    }

    #[test]
    fn drum_plugins_get_the_drum_roll_unless_switched_off() {
        let mut s = crate::Session::default();
        let id = s.add_track_of(crate::TrackKind::Midi);
        let t = s.track_mut(id).unwrap();
        let slot = |d: PluginData| crate::EffectSlot {
            position: None,
            effect: "vst3:56535432000000000000000000000000".into(),
            values: Vec::new(),
            bypass: false,
            sidechain: None,
            data: Some(d.to_json()),
            ext_id: None,
        };
        let mut d = PluginData {
            name: "Addictive Drums 2".into(),
            ..Default::default()
        };
        // Old files (no switch) read as before; the name decides.
        assert!(!d.to_json().contains("drum_roll"));
        t.instrument_plugin = Some(slot(d.clone()));
        assert!(t.is_drums());
        d.drum_roll = Some(false);
        t.instrument_plugin = Some(slot(d.clone()));
        assert!(!t.is_drums());
        let synth = PluginData {
            name: "Pianoteq 8".into(),
            ..Default::default()
        };
        t.instrument_plugin = Some(slot(synth.clone()));
        assert!(!t.is_drums());
        t.instrument_plugin = Some(slot(PluginData {
            drum_roll: Some(true),
            ..synth
        }));
        assert!(t.is_drums());
        assert_eq!(
            PluginData::parse(Some(r#"{"drum_roll":true}"#)).drum_roll,
            Some(true)
        );
    }
}
