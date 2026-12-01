// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Stand-ins end to end: a `.sesx` that uses a (made-up) VST3 plug-in
//! opens with the native stand-in, its settings carried over; saving to
//! `.sesx` writes the original back unchanged, `.audfrm` keeps both; with
//! the stand-in turned off or missing the original stays; sessions from
//! before stand-ins load as they were.

use std::path::Path;
use std::sync::Arc;

use af2_core::plugin::PluginData;
use af2_core::Session;
use af2_native::stand_in::{self, allow_all, Resolved};
use af2_native::Lib;
use af2_plugin::foreign::vst3_component_state;
use af2_plugin::host::StandsIn;
use af2_plugin::{abi, Context, Foreign, Imported, Info, Param, Plugin, StandIn};

/// The made-up original: "Old Echo" by "Nobody Audio", class id
/// `3:4f6c6445 63686f21 00000000 0000beef` as a `.sesx` writes it.
const COMPONENT: &str = "3:4f6c6445 63686f21 00000000 0000beef";

/// The original's class id as a slot names it on this system.
fn original_effect() -> String {
    af2_interop::sesx::vst3_effect(COMPONENT, cfg!(windows)).unwrap()
}

/// A native stand-in for Old Echo. The original keeps its time in its
/// component state's first byte (10 ms steps) and its feedback in the
/// second (percent); one byte of state that is 0xFF it cannot read.
struct Echo;

impl Plugin for Echo {
    const INFO: Info = Info::new("org.example.echo", "Echo")
        .vendor("Example")
        .category("Delay")
        // Not Old Echo's id: matched by name alone.
        .stands_in_for(&[
            StandIn::id("vst3:4F6C6445636821210000000000000000").named("Old Echo", "Nobody Audio")
        ]);

    fn params() -> Vec<Param> {
        vec![
            Param::new(0, "Time", 0.0, 2550.0, 250.0).unit("ms"),
            Param::new(1, "Feedback", 0.0, 100.0, 30.0).unit("%"),
        ]
    }
    fn new() -> Self {
        Echo
    }
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, _: &mut Context<'_>) {}

    fn import_foreign(o: &Foreign<'_>) -> Option<Imported> {
        let comp = vst3_component_state(o.state?)?;
        let (&time, &fb) = (comp.first()?, comp.get(1)?);
        if time == 0xFF {
            return None;
        }
        Some(Imported {
            params: vec![(0, time as f32 * 10.0), (1, fb as f32)],
            state: Some(b"echo".to_vec()),
        })
    }
}

unsafe extern "C" fn echo_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Echo>(v)
}

/// Echo with Old Echo's real id (in the plain byte order; a slot on
/// Windows has the other, and either matches). [`Echo`] has a wrong one,
/// for the name match.
struct RightEcho;

impl Plugin for RightEcho {
    const INFO: Info = Info::new("org.example.echo", "Echo")
        .vendor("Example")
        .category("Delay")
        .stands_in_for(&[
            StandIn::id("vst3:4F6C644563686F21000000000000BEEF").named("Old Echo", "Nobody Audio")
        ]);
    fn params() -> Vec<Param> {
        Echo::params()
    }
    fn new() -> Self {
        RightEcho
    }
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, _: &mut Context<'_>) {}
    fn import_foreign(o: &Foreign<'_>) -> Option<Imported> {
        Echo::import_foreign(o)
    }
}

unsafe extern "C" fn right_echo_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<RightEcho>(v)
}

fn lib(entry: abi::EntryFn) -> Arc<Lib> {
    af2_native::library::from_entry(entry, "test".into()).unwrap()
}

/// The VST3 chunk a `.sesx` keeps: u64 lengths, component, controller.
fn chunk(comp: &[u8], ctl: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend((comp.len() as u64).to_le_bytes());
    v.extend((ctl.len() as u64).to_le_bytes());
    v.extend(comp);
    v.extend(ctl);
    v
}

fn b64(data: &[u8]) -> String {
    af2_native::base64::encode(data)
}

/// A one-track `.sesx` with Old Echo in its rack, its state `comp`.
fn sesx(comp: &[u8]) -> String {
    let state = b64(&chunk(comp, b"CTL"));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\" ?>\n<!DOCTYPE sesx>\n<sesx version=\"1.9\"><session audioChannelType=\"stereo\" bitDepth=\"24\" duration=\"96000\" sampleRate=\"48000\"><tracks>\
<audioTrack id=\"10001\" index=\"1\"><trackParameters><name>Voice</name></trackParameters>\
<trackAudioParameters audioChannelType=\"stereo\"><trackOutput outputID=\"10000\" type=\"trackID\"/></trackAudioParameters>\
<effectsRack preFader=\"true\"><slot powered=\"true\" slotIndex=\"0\"><component componentID=\"{COMPONENT}\" name=\"Old Echo\"><presetChunkData><![CDATA[{state}]]></presetChunkData></component></slot></effectsRack>\
</audioTrack><masterTrack id=\"10000\" index=\"2\"/></tracks><sessionState ctiPosition=\"0\" smpteStart=\"0\"/></session><files/></sesx>"
    )
}

fn read(text: &str) -> Session {
    af2_interop::sesx::read_report(
        text,
        Path::new("."),
        "Test",
        af2_interop::sesx::Surrounds::Behind,
    )
    .unwrap()
    .0
}

#[test]
fn a_sesx_with_the_original_opens_with_the_stand_in_and_saves_the_original_back() {
    let libs = vec![lib(right_echo_entry)];
    let text = sesx(&[12, 40]);
    let mut s = read(&text);
    let before = s.clone();
    let slot = &s.tracks[0].chain[0];
    assert_eq!(slot.effect, original_effect());

    let r = stand_in::resolve(&mut s, &libs, &allow_all);
    assert_eq!(
        r,
        Resolved {
            swapped: 1,
            restored: 0
        }
    );
    let slot = &s.tracks[0].chain[0];
    assert_eq!(slot.effect, "native:org.example.echo");
    assert!(!slot.bypass);
    let d = slot.plugin_data();
    // 12 -> 120 ms of 0..2550; 40 %.
    assert!((d.param(0).unwrap() - 120.0 / 2550.0).abs() < 1e-6);
    assert!((d.param(1).unwrap() - 0.40).abs() < 1e-6);
    assert_eq!(d.state.as_deref(), Some(b64(b"echo").as_str()));
    assert_eq!(d.name, "Echo");
    let o = d.stands_in.as_deref().unwrap();
    assert_eq!(
        (o.effect.as_str(), o.name.as_str()),
        (original_effect().as_str(), "Old Echo")
    );

    // Resolving again changes nothing.
    assert!(!stand_in::resolve(&mut s, &libs, &allow_all).any());

    // To .sesx: the original, as it came (id, name and state).
    let (out, _) = af2_interop::sesx_out::to_sesx(&s, None);
    assert!(
        out.contains(&format!("componentID=\"{COMPONENT}\"")),
        "{out}"
    );
    assert!(
        out.contains(&b64(&chunk(&[12, 40], b"CTL"))),
        "the state goes back as it was"
    );
    assert!(!out.contains("org.example.echo"));
    // ...and reads back as the same original slot.
    let again = read(&out);
    let (a, b) = (&again.tracks[0].chain[0], &before.tracks[0].chain[0]);
    assert_eq!(a.effect, b.effect);
    assert_eq!(a.plugin_data().state, b.plugin_data().state);

    // To .audfrm: the original in the slot (for Audiform), the stand-in
    // beside it; both come back.
    let mut s2 = s.clone();
    let doc = af2_interop::audfrm::export(&mut s2, None);
    let slot_v = &doc["tracks"][0]["effects"]["slots"][0];
    let text = doc.to_string();
    assert!(text.contains(&original_effect()), "{slot_v}");
    assert!(text.contains("af2_stand_in"));
    let back = af2_interop::audfrm::import(&text, Path::new("."))
        .unwrap()
        .session;
    let got = &back.tracks[0].chain[0];
    assert_eq!(got.effect, "native:org.example.echo");
    assert_eq!(got.plugin_data().param(1), d.param(1));
    let go = got.stand_in_original().unwrap();
    assert_eq!(go.effect, original_effect());
    assert_eq!(go.state, o.state);
}

#[test]
fn turned_off_missing_or_declining_stand_ins_leave_the_original() {
    let libs = vec![lib(right_echo_entry)];
    // Turned off for this pair.
    let mut s = read(&sesx(&[12, 40]));
    let before = s.clone();
    let off = |_: &Lib, e: &StandsIn| e.name != "Old Echo";
    assert!(!stand_in::resolve(&mut s, &libs, &off).any());
    assert_eq!(s, before);
    // Not installed.
    assert!(!stand_in::resolve(&mut s, &[], &allow_all).any());
    assert_eq!(s, before);
    // A stand-in for something else (a different id, no name match).
    let mut other = s.clone();
    let renamed = PluginData {
        name: "Another Echo".into(),
        ..other.tracks[0].chain[0].plugin_data()
    };
    other.tracks[0].chain[0].set_plugin_data(&renamed);
    let wrong = vec![lib(echo_entry)];
    assert!(!stand_in::resolve(&mut other, &wrong, &allow_all).any());
    // The plug-in declines this state: the original stays.
    let mut s = read(&sesx(&[0xFF, 0]));
    let before = s.clone();
    assert!(!stand_in::resolve(&mut s, &libs, &allow_all).any());
    assert_eq!(s, before);
}

#[test]
fn the_name_finds_the_stand_in_when_the_id_does_not() {
    // Echo's id is not the session's, but the name is.
    let libs = vec![lib(echo_entry)];
    let mut s = read(&sesx(&[5, 10]));
    let r = stand_in::resolve(&mut s, &libs, &allow_all);
    assert_eq!(r.swapped, 1);
    assert_eq!(s.tracks[0].chain[0].effect, "native:org.example.echo");
}

#[test]
fn where_the_stand_in_is_missing_or_turned_off_the_session_opens_with_the_original() {
    let libs = vec![lib(right_echo_entry)];
    let original = read(&sesx(&[12, 40]));
    let mut s = original.clone();
    stand_in::resolve(&mut s, &libs, &allow_all);
    // Saved as Audiform2's own session (the stand-in and its original)...
    let json = s.to_json();
    let mut there = Session::from_json(&json).unwrap();
    assert_eq!(there, s);
    // ...opened on a machine without it: the original, as it was.
    let r = stand_in::resolve(&mut there, &[], &allow_all);
    assert_eq!(
        r,
        Resolved {
            swapped: 0,
            restored: 1
        }
    );
    let (a, b) = (&there.tracks[0].chain[0], &original.tracks[0].chain[0]);
    assert_eq!(a.effect, b.effect);
    assert_eq!(a.plugin_data(), b.plugin_data());
    // Turned off later: the same.
    let mut s2 = s.clone();
    let off = |_: &Lib, _: &StandsIn| false;
    assert_eq!(stand_in::resolve(&mut s2, &libs, &off).restored, 1);
    assert_eq!(s2.tracks[0].chain[0].plugin_data(), b.plugin_data());
}

#[test]
fn a_slot_switched_back_by_the_user_keeps_the_original() {
    let libs = vec![lib(right_echo_entry)];
    let mut s = read(&sesx(&[12, 40]));
    stand_in::resolve(&mut s, &libs, &allow_all);
    assert!(s.tracks[0].chain[0].use_original(true));
    assert_eq!(s.tracks[0].chain[0].effect, original_effect());
    assert!(!stand_in::resolve(&mut s, &libs, &allow_all).any());
    // Kept through an .audfrm save too.
    let doc = af2_interop::audfrm::export(&mut s, None);
    let mut back = af2_interop::audfrm::import(&doc.to_string(), Path::new("."))
        .unwrap()
        .session;
    assert!(back.tracks[0].chain[0].plugin_data().keep_original);
    assert!(!stand_in::resolve(&mut back, &libs, &allow_all).any());
    // "Use the stand-in" again: the flag goes, the stand-in comes.
    let slot = &mut back.tracks[0].chain[0];
    let mut d = slot.plugin_data();
    d.keep_original = false;
    slot.set_plugin_data(&d);
    assert_eq!(stand_in::resolve(&mut back, &libs, &allow_all).swapped, 1);
}

#[test]
fn sessions_from_before_stand_ins_load_unchanged() {
    // An ordinary plug-in slot and a native one, as older versions saved
    // them: no new keys, nothing moves.
    let libs = vec![lib(right_echo_entry)];
    let mut s = read(&sesx(&[12, 40]));
    s.tracks[0].chain[0].effect = "vst3:0123456789ABCDEF0123456789ABCDEF".into();
    let other = PluginData {
        name: "Some Compressor".into(),
        ..s.tracks[0].chain[0].plugin_data()
    };
    s.tracks[0].chain[0].set_plugin_data(&other);
    let mut native = s.tracks[0].chain[0].clone();
    native.effect = "native:org.example.echo".into();
    s.tracks[0].chain.push(native);
    let json = s.to_json();
    assert!(!json.contains("stands_in") && !json.contains("keep_original"));
    let mut back = Session::from_json(&json).unwrap();
    assert!(!stand_in::resolve(&mut back, &libs, &allow_all).any());
    assert_eq!(back, s);
}
