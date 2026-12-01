// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! Stand-ins through the C ABI: the list of originals and the import of
//! their settings, as a host sees them; an older plug-in without the
//! entries still loads, as no stand-in.

use std::collections::BTreeMap;

use af2_plugin::abi;
use af2_plugin::foreign::vst3_component_state;
use af2_plugin::host::{Loaded, StandsIn};
use af2_plugin::{Context, Foreign, Imported, Info, Param, Plugin, StandIn};

/// A made-up stand-in for a made-up "Old Echo" by "Nobody Audio".
struct Echo;

impl Plugin for Echo {
    const INFO: Info = Info::new("org.test.echo", "Echo")
        .vendor("Tests")
        .stands_in_for(&[
            StandIn::id("vst3:00112233445566778899AABBCCDDEEFF").named("Old Echo", "Nobody Audio"),
            StandIn::name("Older Echo", ""),
        ]);

    fn params() -> Vec<Param> {
        vec![
            Param::new(0, "Time", 1.0, 2000.0, 250.0).unit("ms"),
            Param::new(1, "Feedback", 0.0, 100.0, 30.0).unit("%"),
        ]
    }
    fn new() -> Self {
        Echo
    }
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, _: &mut Context<'_>) {}

    fn import_foreign(o: &Foreign<'_>) -> Option<Imported> {
        // The original keeps its time in its component state's first
        // byte (in 10 ms steps) and its feedback as parameter 7.
        let comp = vst3_component_state(o.state?)?;
        let time = *comp.first()? as f32 * 10.0;
        let fb = o.params.get(&7).copied().unwrap_or(0.3) as f32 * 100.0;
        Some(Imported {
            // 99 is no parameter of Echo's: dropped by the host. 5000 ms is
            // out of range: clamped.
            params: vec![(0, time), (1, fb), (99, 1.0)],
            state: Some(o.id.as_bytes().to_vec()),
        })
    }
}

unsafe extern "C" fn echo_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Echo>(v)
}

#[test]
fn a_stand_in_lists_its_originals_and_imports_their_settings() {
    let p = unsafe { Loaded::from_entry(echo_entry) }.unwrap();
    assert_eq!(
        p.info().stands_in,
        vec![
            StandsIn {
                id: "vst3:00112233445566778899AABBCCDDEEFF".into(),
                name: "Old Echo".into(),
                vendor: "Nobody Audio".into(),
            },
            StandsIn {
                id: String::new(),
                name: "Older Echo".into(),
                vendor: String::new(),
            },
        ]
    );
    assert_eq!(p.info().stands_in[0].label(), "Old Echo (Nobody Audio)");
    assert_eq!(p.info().stands_in[1].key(), "name:/Older Echo");

    let mut params = BTreeMap::new();
    params.insert(7u32, 0.5f64);
    // A VST3 state: component (one byte, 12 -> 120 ms), then controller.
    let state = [1u8, 0, 0, 0, 12, 0xEE];
    let o = Foreign {
        id: "vst3:00112233445566778899AABBCCDDEEFF",
        name: "Old Echo",
        vendor: "",
        state: Some(&state),
        params: &params,
    };
    let got = p.import_foreign(&o).expect("imported");
    assert_eq!(got.params, vec![(0, 120.0), (1, 50.0)]);
    assert_eq!(got.state.as_deref(), Some(o.id.as_bytes()));

    // Out of range: clamped to the parameter's range.
    let state = [1u8, 0, 0, 0, 255];
    let got = p
        .import_foreign(&Foreign {
            state: Some(&state),
            ..o
        })
        .unwrap();
    assert_eq!(got.params[0], (0, 2000.0));

    // No state: the plug-in declines.
    assert!(p.import_foreign(&Foreign { state: None, ..o }).is_none());
}

/// A plug-in that stands in for nothing, with the default import.
struct Plain;

impl Plugin for Plain {
    const INFO: Info = Info::new("org.test.plain", "Plain");
    fn new() -> Self {
        Plain
    }
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, _: &mut Context<'_>) {}
}

unsafe extern "C" fn plain_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Plain>(v)
}

#[test]
fn the_default_import_takes_the_defaults_and_most_plug_ins_stand_in_for_nothing() {
    let p = unsafe { Loaded::from_entry(plain_entry) }.unwrap();
    assert!(p.info().stands_in.is_empty());
    let params = BTreeMap::new();
    let got = p.import_foreign(&Foreign {
        id: "vst3:00000000000000000000000000000000",
        name: "",
        vendor: "",
        state: None,
        params: &params,
    });
    assert_eq!(got, Some(Imported::default()));
}

/// The vtable as ABI-1 SDKs built it with the editor entries and before
/// the stand-in ones.
#[repr(C)]
struct VtableEditors {
    size: u32,
    fns: [usize; 15],
}

#[test]
fn an_older_plug_in_without_the_stand_in_entries_loads_as_no_stand_in() {
    let d = unsafe { &*echo_entry(abi::ABI_VERSION) };
    let full = unsafe { &*d.vtable };
    let old = Box::leak(Box::new(VtableEditors {
        size: std::mem::size_of::<VtableEditors>() as u32,
        fns: [
            full.create as usize,
            full.destroy as usize,
            full.prepare as usize,
            full.reset as usize,
            full.process as usize,
            full.latency as usize,
            full.tail as usize,
            full.save_state as usize,
            full.load_state as usize,
            full.param_text as usize,
            full.error as usize,
            full.editor_create.map_or(0, |f| f as usize),
            full.editor_destroy.map_or(0, |f| f as usize),
            full.editor_size.map_or(0, |f| f as usize),
            full.editor_draw.map_or(0, |f| f as usize),
        ],
    }));
    let mut desc = unsafe { std::ptr::read(d) };
    desc.vtable = old as *const VtableEditors as *const abi::Vtable;
    let p = unsafe { Loaded::from_descriptor(&desc) }.expect("an older plug-in loads");
    assert!(p.info().stands_in.is_empty());
    let params = BTreeMap::new();
    assert!(p
        .import_foreign(&Foreign {
            id: "vst3:00112233445566778899AABBCCDDEEFF",
            name: "",
            vendor: "",
            state: Some(&[]),
            params: &params,
        })
        .is_none());
    assert!(p.create().is_ok());
}
