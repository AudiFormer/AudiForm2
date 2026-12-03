// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Piano Roll's Drums view: for a drum track (see
//! `af2_core::Track::is_drums`), the kit's General MIDI drums as named
//! rows in place of the 128 piano keys, grouped like a drum editor (kick
//! and snare at the bottom, then hats, toms, cymbals and percussion).
//!
//! It is only a different way of drawing the same notes: every row is a
//! GM key, so a hit drawn on the Snare row is key 38, and switching views,
//! undo, copy and paste and .mid export see the same note data.
//!
//! The roll works in "row pitches": row `r` of `n` sits where pitch
//! `128 - n + r` would, so the roll's scrolling and zoom carry on
//! unchanged and the rows fill from the top.
//!
//! Which drum a key plays depends on the instrument: a [`KeyMap`] names
//! and orders the rows. General MIDI for the built-in kits and
//! SoundFonts; Addictive Drums 2's own default map (articulations and
//! Flexi pieces on keys GM uses for other drums) picked by the plug-in's
//! name, switchable in the roll (AD2 can be set to a GM map itself).
//! Any track playing a plug-in or SoundFont can show the Drums view; a
//! detected drum track opens in it.

use af2_core::drums::gm_drum_name;
use af2_core::midi::{note_name, MidiNote};

/// How the Piano Roll shows a clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollView {
    Keys,
    Drums,
}

/// Whether a clip on `track` can switch between Keys and Drums: a drum
/// track, or any MIDI track playing a plug-in or a SoundFont (which may
/// be drums whatever its name says). The built-in synths are not drums.
pub fn can_switch(track: &af2_core::Track) -> bool {
    track.is_drums()
        || (track.kind == af2_core::TrackKind::Midi
            && (track.instrument_plugin.is_some() || track.soundfont.is_some()))
}

/// The view a clip on `track` shows: as picked where it can switch,
/// Drums by default on a drum track and Keys otherwise.
pub fn view_for(track: &af2_core::Track, chosen: Option<RollView>) -> RollView {
    if !can_switch(track) {
        return RollView::Keys;
    }
    let default = if track.is_drums() {
        RollView::Drums
    } else {
        RollView::Keys
    };
    chosen.unwrap_or(default)
}

/// Which drum each key plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMap {
    /// General MIDI drums (35 to 81).
    Gm,
    /// Addictive Drums 2's default ("AD2 Default") map.
    Ad2,
}

impl KeyMap {
    pub const ALL: [KeyMap; 2] = [KeyMap::Gm, KeyMap::Ad2];

    pub fn title(self) -> &'static str {
        match self {
            KeyMap::Gm => "GM",
            KeyMap::Ad2 => "AD2 Default",
        }
    }

    /// As saved in a plug-in slot's data.
    pub fn id(self) -> &'static str {
        match self {
            KeyMap::Gm => "gm",
            KeyMap::Ad2 => "ad2",
        }
    }

    pub fn from_id(id: &str) -> Option<KeyMap> {
        KeyMap::ALL.into_iter().find(|m| m.id() == id)
    }

    /// The map a plug-in of this name uses by default.
    pub fn for_name(name: &str) -> KeyMap {
        if name.to_lowercase().contains("addictive drums") {
            KeyMap::Ad2
        } else {
            KeyMap::Gm
        }
    }

    /// The map for `track`'s clips: the one picked for its plug-in, else
    /// by the plug-in's name; GM for everything else.
    pub fn for_track(track: &af2_core::Track) -> KeyMap {
        match &track.instrument_plugin {
            Some(s) => {
                let d = s.plugin_data();
                d.key_map
                    .as_deref()
                    .and_then(KeyMap::from_id)
                    .unwrap_or_else(|| KeyMap::for_name(&d.name))
            }
            None => KeyMap::Gm,
        }
    }

    /// The drum `key` plays ("" off the map).
    pub fn name(self, key: u8) -> &'static str {
        match self {
            KeyMap::Gm => gm_drum_name(key),
            KeyMap::Ad2 => AD2.iter().find(|e| e.0 == key).map_or("", |e| e.1),
        }
    }

    /// Its drums as rows, bottom first, in groups.
    pub fn order(self) -> Vec<u8> {
        match self {
            KeyMap::Gm => ORDER.to_vec(),
            KeyMap::Ad2 => AD2
                .iter()
                .filter(|e| e.2 < AD2_OFF_ROWS)
                .map(|e| e.0)
                .collect(),
        }
    }

    /// Always shown, even with unused drums hidden: the core kit.
    pub fn core(self) -> &'static [u8] {
        match self {
            KeyMap::Gm => &CORE,
            KeyMap::Ad2 => &AD2_CORE,
        }
    }

    /// Which group a key's row is in (rows change group at a divider).
    pub fn group(self, key: u8) -> u8 {
        match self {
            KeyMap::Gm => group(key),
            KeyMap::Ad2 => AD2.iter().find(|e| e.0 == key).map_or(8, |e| e.2),
        }
    }

    /// A row's name: the drum, or the note's name off the map.
    pub fn label(self, key: u8) -> String {
        match self.name(key) {
            "" => note_name(key),
            n => n.to_string(),
        }
    }
}

/// Addictive Drums 2's groups from this one on are not rows unless a
/// clip uses their keys.
const AD2_OFF_ROWS: u8 = 7;

/// Addictive Drums 2's default key map: (key, name, group), bottom row
/// first. From XLN Audio's "Addictive Drums 2 Keymap" sheet (support
/// article 16925247222045, PDF dated 2 June 2021; the same sheet opens
/// from the menu at the top right of AD2), where C1 is key 36. Names join
/// the sheet's kit piece and stroke; "(dbl)" is the sheet's own mark for
/// a second key playing the same sound. Groups: 0 kick and snare, 1
/// hi-hat, 2 toms, 3 cymbals, 4 rides, 5 Flexi, 7 the snare's brush-only
/// sweeps (silent with sticks, so a row only when a clip uses them). Keys
/// 3 to 9 move positional and hi-hat controllers rather than play a
/// sound, so they are left off.
const AD2: [(u8, &str, u8); 73] = [
    (36, "Kick", 0),
    (38, "Snare Open Hit", 0),
    (37, "Snare Rimshot", 0),
    (43, "Snare Shallow Hit", 0),
    (41, "Snare Shallow Rimshot", 0),
    (42, "Snare SideStick", 0),
    (44, "Snare RimClick", 0),
    (75, "Snare Sticks", 0),
    (40, "Snare Open Hit (dbl)", 0),
    (39, "Snare Rimshot (dbl)", 0),
    (48, "HiHat Pedal Closed", 1),
    (59, "HiHat Pedal Open", 1),
    (49, "HiHat Closed 1 Tip", 1),
    (50, "HiHat Closed 1 Shaft", 1),
    (51, "HiHat Closed 2 Tip", 1),
    (52, "HiHat Closed 2 Shaft", 1),
    (53, "HiHat Closed Bell", 1),
    (54, "HiHat Open A", 1),
    (55, "HiHat Open B", 1),
    (56, "HiHat Open C", 1),
    (57, "HiHat Open D", 1),
    (58, "HiHat Open Bell", 1),
    (65, "Tom 4 Open Hit", 2),
    (66, "Tom 4 Rimshot", 2),
    (67, "Tom 3 Open Hit", 2),
    (68, "Tom 3 Rimshot", 2),
    (69, "Tom 2 Open Hit", 2),
    (70, "Tom 2 Rimshot", 2),
    (71, "Tom 1 Open Hit", 2),
    (72, "Tom 1 Rimshot", 2),
    (77, "Cymbal 1 Hit", 3),
    (78, "Cymbal 1 Choke", 3),
    (46, "Cymbal 1 Hit (dbl)", 3),
    (79, "Cymbal 2 Hit", 3),
    (80, "Cymbal 2 Choke", 3),
    (81, "Cymbal 3 Hit", 3),
    (82, "Cymbal 3 Choke", 3),
    (89, "Cymbal 4 Hit", 3),
    (90, "Cymbal 4 Choke", 3),
    (91, "Cymbal 5 Hit", 3),
    (92, "Cymbal 5 Choke", 3),
    (93, "Cymbal 6 Hit", 3),
    (94, "Cymbal 6 Choke", 3),
    (60, "Ride 1 Tip", 4),
    (61, "Ride 1 Bell", 4),
    (62, "Ride 1 Shaft", 4),
    (63, "Ride 1 Choke", 4),
    (45, "Ride 1 Tip (dbl)", 4),
    (84, "Ride 2 Tip", 4),
    (85, "Ride 2 Bell", 4),
    (86, "Ride 2 Shaft", 4),
    (87, "Ride 2 Choke", 4),
    (47, "Flexi 1 Hit A", 5),
    (73, "Flexi 1 Hit B", 5),
    (74, "Flexi 1 Hit C", 5),
    (76, "Flexi 1 Hit D", 5),
    (96, "Flexi 2 Hit A", 5),
    (97, "Flexi 2 Hit B", 5),
    (98, "Flexi 2 Hit C", 5),
    (99, "Flexi 2 Hit D", 5),
    (100, "Flexi 3 Hit A", 5),
    (101, "Flexi 3 Hit B", 5),
    (102, "Flexi 3 Hit C", 5),
    (103, "Flexi 3 Hit D", 5),
    (26, "Snare Brush Sweep Short 1", 7),
    (28, "Snare Brush Sweep Short 2", 7),
    (29, "Snare Brush Sweep No Accent", 7),
    (30, "Snare Brush Sweep Fast Bright", 7),
    (31, "Snare Brush Sweep Slow Bright", 7),
    (32, "Snare Brush Sweep Fast Dark", 7),
    (33, "Snare Brush Sweep Slow Dark", 7),
    (34, "Snare Brush Sweep Mute", 7),
    (35, "Snare Brush Closed Soft Tap", 7),
];

/// Addictive Drums 2's core kit: kick, snare hit and rimshot, side
/// stick, the closed, pedal and open hats, a tom each, two cymbals, the
/// ride.
const AD2_CORE: [u8; 13] = [36, 38, 37, 42, 48, 49, 56, 71, 69, 65, 77, 79, 60];

/// Every General MIDI drum, bottom row first, in groups.
pub const ORDER: [u8; 47] = [
    // Kicks and snares.
    36, 35, 37, 38, 40, 39, // Hats.
    42, 44, 46, // Toms, low to high.
    41, 43, 45, 47, 48, 50, // Cymbals.
    49, 57, 55, 52, 51, 59, 53, // Percussion.
    54, 56, 58, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80,
    81,
];

/// Always shown, even with unused drums hidden: the core kit.
pub const CORE: [u8; 12] = [36, 37, 38, 39, 42, 44, 46, 43, 47, 50, 49, 51];

/// Which group a key's row is in (rows change group at a divider).
pub fn group(key: u8) -> u8 {
    match key {
        35..=40 => 0,
        42 | 44 | 46 => 1,
        41 | 43 | 45 | 47 | 48 | 50 => 2,
        49 | 51 | 52 | 53 | 55 | 57 | 59 => 3,
        54 | 56 | 58 | 60..=81 => 4,
        _ => 5,
    }
}

/// The rows shown: the map's drums (and any other key a clip's notes are
/// on, at the top, so no note is ever out of sight), bottom first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrumRows {
    keys: Vec<u8>,
    map: KeyMap,
}

impl DrumRows {
    /// The GM rows for a clip's `notes`; `hide_unused` keeps only the
    /// drums they use and the core kit.
    #[cfg(test)]
    pub fn new(notes: &[MidiNote], hide_unused: bool) -> DrumRows {
        DrumRows::with_map(KeyMap::Gm, notes, hide_unused)
    }

    /// The rows of key map `map` for a clip's `notes`.
    pub fn with_map(map: KeyMap, notes: &[MidiNote], hide_unused: bool) -> DrumRows {
        let used = |k: u8| notes.iter().any(|n| n.pitch == k);
        let order = map.order();
        let core = map.core();
        let mut keys: Vec<u8> = order
            .iter()
            .copied()
            .filter(|&k| !hide_unused || core.contains(&k) || used(k))
            .collect();
        let mut other: Vec<u8> = notes
            .iter()
            .map(|n| n.pitch)
            .filter(|p| !order.contains(p))
            .collect();
        other.sort_unstable();
        other.dedup();
        keys.extend(other);
        DrumRows { keys, map }
    }

    /// Which group `key`'s row is in, by the rows' map.
    pub fn group(&self, key: u8) -> u8 {
        self.map.group(key)
    }

    /// A row's name, by the rows' map.
    pub fn label(&self, key: u8) -> String {
        self.map.label(key)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The keys, bottom row first.
    pub fn keys(&self) -> &[u8] {
        &self.keys
    }

    pub fn row_of(&self, key: u8) -> Option<usize> {
        self.keys.iter().position(|&k| k == key)
    }

    /// The row pitch of `key`'s row (None when it has no row).
    pub fn row_pitch(&self, key: u8) -> Option<i32> {
        self.row_of(key).map(|r| self.base() + r as i32)
    }

    /// The key on the row at row pitch `p` (the nearest row past either
    /// end).
    pub fn key_at(&self, p: i32) -> u8 {
        if self.is_empty() {
            return 36;
        }
        let r = (p - self.base()).clamp(0, self.keys.len() as i32 - 1);
        self.keys[r as usize]
    }

    /// The row pitch of the bottom row.
    fn base(&self) -> i32 {
        128 - self.keys.len() as i32
    }

    /// The highest row pitch (the top row's).
    pub fn top(&self) -> f32 {
        127.0
    }

    /// The lowest row pitch (the bottom row's).
    pub fn bottom(&self) -> f32 {
        self.base() as f32
    }

    /// The rows (from the bottom, 0 the kick's) where a new drum group
    /// begins: kicks and snares, hats, toms, cymbals, percussion, others.
    pub fn group_starts(&self) -> Vec<usize> {
        (1..self.keys.len())
            .filter(|&i| self.group(self.keys[i]) != self.group(self.keys[i - 1]))
            .collect()
    }

    /// Moves the picked notes `rows` rows from where they were in `orig`
    /// (a drag up or down in the Drums view), each staying on a row.
    pub fn move_rows(&self, ns: &mut [MidiNote], orig: &[MidiNote], sel: &[usize], rows: i32) {
        for &i in sel {
            let (Some(o), Some(n)) = (orig.get(i), ns.get_mut(i)) else {
                continue;
            };
            if let Some(p) = self.row_pitch(o.pitch) {
                n.pitch = self.key_at(p + rows);
            }
        }
    }

    /// The notes from beat `b0` to `b1` on rows from row pitch `p0` to
    /// `p1` (a box in the Drums view).
    pub fn in_box(&self, notes: &[MidiNote], b0: f64, b1: f64, p0: i32, p1: i32) -> Vec<usize> {
        let (b0, b1) = (b0.min(b1), b0.max(b1));
        let (lo, hi) = (p0.min(p1), p0.max(p1));
        notes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                n.start < b1
                    && n.start + n.length.max(0.0) > b0
                    && self.row_pitch(n.pitch).is_some_and(|p| p >= lo && p <= hi)
            })
            .map(|(i, _)| i)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(start: f64, pitch: u8) -> MidiNote {
        MidiNote {
            pitch,
            start,
            length: 0.25,
            velocity: 100,
            channel: 9,
            pan: 0.0,
            cents: 0.0,
        }
    }

    #[test]
    fn every_gm_drum_has_one_row_with_kick_and_snare_at_the_bottom() {
        let mut all: Vec<u8> = ORDER.to_vec();
        all.sort_unstable();
        assert_eq!(all, (35..=81).collect::<Vec<u8>>());
        let rows = DrumRows::new(&[], false);
        assert_eq!(rows.len(), 47);
        assert_eq!(rows.keys()[0], 36);
        assert!(rows.row_of(38).unwrap() < rows.row_of(42).unwrap());
        assert!(rows.row_of(42).unwrap() < rows.row_of(41).unwrap());
        // The row pitch and key map both ways.
        for &k in rows.keys() {
            assert_eq!(rows.key_at(rows.row_pitch(k).unwrap()), k);
        }
        assert_eq!(rows.row_pitch(81), Some(127));
        assert_eq!(rows.key_at(rows.row_pitch(38).unwrap()), 38);
        assert_eq!(KeyMap::Gm.label(38), "Snare");
        assert_eq!(KeyMap::Gm.label(90), "F#6");
        // Past either end: the end rows.
        assert_eq!(rows.key_at(0), 36);
        assert_eq!(rows.key_at(500), *rows.keys().last().unwrap());
    }

    #[test]
    fn group_starts_are_where_the_drum_group_changes() {
        let rows = DrumRows::new(&[], false);
        // Kicks and snares are 6 rows, hats 3, toms 6, cymbals 7.
        assert_eq!(rows.group_starts(), vec![6, 9, 15, 22]);
    }

    #[test]
    fn hiding_unused_keeps_the_core_kit_and_what_the_clip_uses() {
        let notes = [hit(0.0, 36), hit(1.0, 56), hit(2.0, 56), hit(3.0, 100)];
        let rows = DrumRows::new(&notes, true);
        for k in CORE {
            assert!(rows.row_of(k).is_some(), "core {k}");
        }
        assert!(rows.row_of(56).is_some(), "the cowbell is used");
        assert!(rows.row_of(81).is_none(), "the triangle is not");
        assert!(rows.row_of(100).is_some(), "a note off the map still shows");
        assert_eq!(rows.len(), CORE.len() + 2);
        // In drum-editor order still.
        let at = |k| rows.row_of(k).unwrap();
        assert!(at(36) < at(38) && at(38) < at(42) && at(42) < at(43) && at(49) < at(56));
        // Off the map keys go on top.
        assert_eq!(*rows.keys().last().unwrap(), 100);
    }

    #[test]
    fn moving_and_boxing_go_by_rows() {
        let rows = DrumRows::new(&[], false);
        let orig = vec![hit(0.0, 38), hit(1.0, 36)];
        let mut ns = orig.clone();
        // Up two rows from the snare: Snare 2 then Clap.
        rows.move_rows(&mut ns, &orig, &[0], 2);
        assert_eq!(ns[0].pitch, 39);
        assert_eq!(ns[1].pitch, 36, "not picked");
        // Down past the bottom stays on the kick.
        rows.move_rows(&mut ns, &orig, &[1], -5);
        assert_eq!(ns[1].pitch, 36);
        let p = |k| rows.row_pitch(k).unwrap();
        assert_eq!(rows.in_box(&orig, -1.0, 5.0, p(36), p(37)), vec![1]);
        assert_eq!(rows.in_box(&orig, -1.0, 5.0, p(36), p(38)), vec![0, 1]);
    }

    #[test]
    fn only_drum_tracks_have_a_drums_view() {
        let mut s = af2_core::Session::new("t", 48_000, 2);
        let id = s.add_track_of(af2_core::TrackKind::Midi);
        let t = s.track_mut(id).unwrap();
        assert_eq!(view_for(t, Some(RollView::Drums)), RollView::Keys);
        t.instrument.kit = Some(af2_core::drums::DrumKit::BedroomPop);
        assert_eq!(view_for(t, None), RollView::Drums);
        assert_eq!(view_for(t, Some(RollView::Keys)), RollView::Keys);
    }

    fn plugin_slot(name: &str, key_map: Option<&str>) -> af2_core::EffectSlot {
        af2_core::EffectSlot {
            position: None,
            effect: "vst3:00".into(),
            values: Vec::new(),
            bypass: false,
            sidechain: None,
            data: Some(
                af2_core::plugin::PluginData {
                    name: name.into(),
                    key_map: key_map.map(str::to_string),
                    ..Default::default()
                }
                .to_json(),
            ),
            ext_id: None,
        }
    }

    #[test]
    fn any_plug_in_or_soundfont_track_can_show_drums_and_drums_open_in_them() {
        let mut s = af2_core::Session::new("t", 48_000, 2);
        let id = s.add_track_of(af2_core::TrackKind::Midi);
        let t = s.track_mut(id).unwrap();
        // A synth whose name says nothing of drums: Keys, but switchable.
        t.instrument_plugin = Some(plugin_slot("Big Synth", None));
        assert!(can_switch(t));
        assert_eq!(view_for(t, None), RollView::Keys);
        assert_eq!(view_for(t, Some(RollView::Drums)), RollView::Drums);
        // Detected as drums: opens in Drums.
        t.instrument_plugin = Some(plugin_slot("Addictive Drums 2", None));
        assert_eq!(view_for(t, None), RollView::Drums);
        assert_eq!(view_for(t, Some(RollView::Keys)), RollView::Keys);
        // A SoundFont (melodic bank): switchable too.
        t.instrument_plugin = None;
        t.soundfont = Some(af2_core::midi::SoundFontRef {
            path: "x.sf2".into(),
            bank: 0,
            program: 0,
            preset_name: String::new(),
            gain_db: 0.0,
        });
        assert!(can_switch(t));
        assert_eq!(view_for(t, None), RollView::Keys);
        assert_eq!(view_for(t, Some(RollView::Drums)), RollView::Drums);
    }

    #[test]
    fn addictive_drums_gets_its_own_key_map_unless_gm_is_picked() {
        let mut s = af2_core::Session::new("t", 48_000, 2);
        let id = s.add_track_of(af2_core::TrackKind::Midi);
        let t = s.track_mut(id).unwrap();
        assert_eq!(KeyMap::for_track(t), KeyMap::Gm);
        t.instrument_plugin = Some(plugin_slot("Addictive Drums 2", None));
        assert_eq!(KeyMap::for_track(t), KeyMap::Ad2);
        t.instrument_plugin = Some(plugin_slot("Addictive Drums 2", Some("gm")));
        assert_eq!(KeyMap::for_track(t), KeyMap::Gm);
        t.instrument_plugin = Some(plugin_slot("Superior Drummer 3", None));
        assert_eq!(KeyMap::for_track(t), KeyMap::Gm);
        t.instrument_plugin = Some(plugin_slot("Big Synth", Some("ad2")));
        assert_eq!(KeyMap::for_track(t), KeyMap::Ad2);
        for m in KeyMap::ALL {
            assert_eq!(KeyMap::from_id(m.id()), Some(m));
        }
    }

    #[test]
    fn the_ad2_map_names_its_articulations_and_flexi_keys() {
        let m = KeyMap::Ad2;
        assert_eq!(m.name(36), "Kick");
        assert_eq!(m.name(38), "Snare Open Hit");
        assert_eq!(m.name(37), "Snare Rimshot");
        assert_eq!(m.name(42), "Snare SideStick");
        assert_eq!(m.name(48), "HiHat Pedal Closed");
        assert_eq!(m.name(49), "HiHat Closed 1 Tip");
        assert_eq!(m.name(56), "HiHat Open C");
        assert_eq!(m.name(60), "Ride 1 Tip");
        assert_eq!(m.name(71), "Tom 1 Open Hit");
        assert_eq!(m.name(77), "Cymbal 1 Hit");
        assert_eq!(m.name(47), "Flexi 1 Hit A");
        assert_eq!(m.name(103), "Flexi 3 Hit D");
        // Unused on AD2's map: the note's name.
        assert_eq!(m.label(64), note_name(64));
        assert_eq!(m.label(120), note_name(120));
        // Each key once; the core kit is in the rows.
        let mut keys: Vec<u8> = AD2.iter().map(|e| e.0).collect();
        keys.sort_unstable();
        let n = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), n);
        let order = m.order();
        assert_eq!(order.len(), 64, "every sticks key is a row");
        assert_eq!(order[0], 36);
        for k in m.core() {
            assert!(order.contains(k), "{k}");
        }
        // Brush sweeps only show when used.
        let rows = DrumRows::with_map(m, &[hit(0.0, 29)], true);
        assert!(rows.row_of(29).is_some());
        assert_eq!(rows.label(29), "Snare Brush Sweep No Accent");
        assert!(DrumRows::with_map(m, &[], false).row_of(29).is_none());
        // Groups: kick and snare, hats, toms, cymbals, rides, Flexi.
        assert_eq!(
            DrumRows::with_map(m, &[], false).group_starts(),
            vec![10, 22, 30, 43, 52]
        );
    }
}
