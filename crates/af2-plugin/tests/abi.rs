// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! A plug-in through the C ABI and back, without a library: the trait
//! behind the vtable, as a host sees it.

use af2_plugin::abi;
use af2_plugin::host::{LoadError, Loaded};
use af2_plugin::{Context, EventKind, Info, Kind, Layout, NoteEvent, Param, Plugin, Tail};

/// Writes its "level" parameter as a constant, sample-accurately; panics
/// when "boom" goes to 1; keeps a counter as its state.
struct Probe {
    level: f32,
    boom: bool,
    blocks: u32,
    rate: f32,
    notes: u32,
}

impl Plugin for Probe {
    const INFO: Info = Info::new("org.test.probe", "Probe")
        .vendor("Tests")
        .version("0.1")
        .category("Tools")
        .layout(Layout::Stereo);

    fn params() -> Vec<Param> {
        vec![
            Param::new(10, "Level", 0.0, 2.0, 1.0).unit("x").group("Main"),
            Param::toggle(11, "Boom", false),
            Param::choice(12, "Shape", &["Sine", "Saw"], 0),
        ]
    }

    fn param_text(id: u32, value: f32) -> Option<String> {
        (id == 10).then(|| format!("{:.0} percent", value * 100.0))
    }

    fn new() -> Self {
        Probe {
            level: 1.0,
            boom: false,
            blocks: 0,
            rate: 0.0,
            notes: 0,
        }
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.rate = sample_rate;
    }

    fn process(&mut self, ctx: &mut Context<'_>) {
        self.blocks += 1;
        ctx.for_each_segment(|seg| {
            for e in seg.events() {
                match e.kind {
                    EventKind::Param { id: 10, value } => self.level = value,
                    EventKind::Param { id: 11, value } => self.boom = value >= 0.5,
                    EventKind::Note(NoteEvent::On { pitch, .. }) => {
                        self.notes += 1;
                        self.level = pitch as f32;
                    }
                    _ => {}
                }
            }
            if self.boom {
                panic!("boom went the probe");
            }
            let v = self.level;
            seg.for_each_channel(|_, ch| ch.fill(v));
        });
    }

    fn latency(&self) -> u32 {
        7
    }

    fn tail(&self) -> Tail {
        Tail::Infinite
    }

    fn save_state(&self) -> Vec<u8> {
        self.blocks.to_le_bytes().to_vec()
    }

    fn load_state(&mut self, data: &[u8]) {
        if let Ok(b) = <[u8; 4]>::try_from(data) {
            self.blocks = u32::from_le_bytes(b);
        }
    }
}

unsafe extern "C" fn probe_entry(abi_version: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Probe>(abi_version)
}

fn loaded() -> Loaded {
    unsafe { Loaded::from_entry(probe_entry) }.expect("loads")
}

fn param(offset: u32, id: u32, value: f32) -> abi::Event {
    af2_plugin::Event {
        offset,
        kind: EventKind::Param { id, value },
    }
    .to_raw()
}

fn run(inst: &mut af2_plugin::host::Instance, n: usize, events: &[abi::Event]) -> (Vec<f32>, Vec<f32>, bool) {
    let mut l = vec![0.5f32; n];
    let mut r = vec![0.5f32; n];
    let ok = inst.process(&mut [&mut l, &mut r], events, &abi::Transport::default());
    (l, r, ok)
}

#[test]
fn the_descriptor_says_what_the_trait_says() {
    let p = loaded();
    let i = p.info();
    assert_eq!(i.id, "org.test.probe");
    assert_eq!(i.name, "Probe");
    assert_eq!(i.vendor, "Tests");
    assert_eq!(i.version, "0.1");
    assert_eq!(i.category, "Tools");
    assert_eq!(i.kind, Kind::Effect);
    assert_eq!(i.layout, Layout::Stereo);
    assert_eq!(i.params, Probe::params());
    assert_eq!(i.params[0].group, "Main");
    assert_eq!(i.params[2].choices, vec!["Sine", "Saw"]);
    // Value text: the plug-in's own, else the host's from the list.
    assert_eq!(p.param_text(10, 0.5), "50 percent");
    assert_eq!(p.param_text(12, 1.0), "Saw");
    assert_eq!(p.param_text(11, 1.0), "On");
    // The same descriptor every call.
    let a = unsafe { probe_entry(abi::ABI_VERSION) };
    let b = unsafe { probe_entry(abi::ABI_VERSION) };
    assert_eq!(a, b);
}

#[test]
fn processing_follows_parameter_changes_to_the_sample() {
    let p = loaded();
    let mut inst = p.create().unwrap();
    assert!(inst.prepare(48_000.0, 64));
    assert_eq!(inst.latency(), 7);
    assert_eq!(inst.tail(), Tail::Infinite);
    let (l, r, ok) = run(&mut inst, 16, &[param(0, 10, 0.25), param(9, 10, 1.5)]);
    assert!(ok);
    assert!(l[..9].iter().all(|v| *v == 0.25), "{l:?}");
    assert!(l[9..].iter().all(|v| *v == 1.5), "{l:?}");
    assert_eq!(l, r);
    // The value holds into the next block.
    let (l, _, _) = run(&mut inst, 4, &[]);
    assert_eq!(l, vec![1.5; 4]);
}

#[test]
fn a_panic_is_contained_reported_and_silent_after() {
    let p = loaded();
    let mut inst = p.create().unwrap();
    inst.prepare(48_000.0, 64);
    let (l, _, ok) = run(&mut inst, 8, &[param(4, 11, 1.0)]);
    assert!(!ok, "the panic is reported");
    assert!(l.iter().all(|v| *v == 0.0), "silence, not half a block: {l:?}");
    assert!(inst.is_failed());
    let why = inst.failure().unwrap();
    assert!(why.contains("boom went the probe"), "{why}");
    // Every later call does nothing; process stays silent.
    let (l, _, ok) = run(&mut inst, 8, &[]);
    assert!(!ok && l.iter().all(|v| *v == 0.0));
    assert_eq!(inst.save_state(), None);
    assert!(!inst.reset());
    // Other instances are untouched.
    let mut other = p.create().unwrap();
    other.prepare(48_000.0, 64);
    let (l, _, ok) = run(&mut other, 4, &[]);
    assert!(ok);
    assert_eq!(l, vec![1.0; 4]);
}

#[test]
fn state_saves_and_loads() {
    let p = loaded();
    let mut a = p.create().unwrap();
    a.prepare(44_100.0, 32);
    for _ in 0..3 {
        run(&mut a, 4, &[]);
    }
    let st = a.save_state().unwrap();
    assert_eq!(st, 3u32.to_le_bytes());
    let mut b = p.create().unwrap();
    b.prepare(44_100.0, 32);
    assert!(b.load_state(&st));
    run(&mut b, 4, &[]);
    assert_eq!(b.save_state().unwrap(), 4u32.to_le_bytes());
}

#[test]
fn another_abi_version_is_refused_with_a_clear_message() {
    // A descriptor from a "future" SDK: only its first field is read.
    let mut d = unsafe { std::ptr::read(probe_entry(abi::ABI_VERSION)) };
    d.abi_version = abi::ABI_VERSION + 1;
    let r = unsafe { Loaded::from_descriptor(&d) };
    let e = r.err().unwrap();
    assert_eq!(
        e,
        LoadError::AbiMismatch {
            plugin: abi::ABI_VERSION + 1,
            host: abi::ABI_VERSION
        }
    );
    let text = e.to_string();
    assert!(text.contains("version 2") && text.contains("Update AudiForm 2"), "{text}");
    d.abi_version = 0;
    let old = unsafe { Loaded::from_descriptor(&d) }.err().unwrap().to_string();
    assert!(old.contains("Rebuild the plug-in"), "{old}");
    assert_eq!(
        unsafe { Loaded::from_descriptor(std::ptr::null()) }.err(),
        Some(LoadError::NoDescriptor)
    );
}

/// An instrument that panics while starting.
struct Broken;

impl Plugin for Broken {
    const INFO: Info = Info::new("org.test.broken", "Broken").instrument();
    fn new() -> Self {
        panic!("no")
    }
    fn prepare(&mut self, _: f32, _: usize) {}
    fn process(&mut self, _: &mut Context<'_>) {}
}

#[test]
fn a_plug_in_that_panics_while_starting_is_refused() {
    unsafe extern "C" fn e(v: u32) -> *const abi::Descriptor {
        af2_plugin::export::entry::<Broken>(v)
    }
    let p = unsafe { Loaded::from_entry(e) }.unwrap();
    assert!(p.info().is_instrument());
    assert!(p.create().is_err());
}

#[test]
fn notes_reach_an_instrument_as_events() {
    let p = loaded();
    let mut inst = p.create().unwrap();
    inst.prepare(48_000.0, 64);
    let on = af2_plugin::Event {
        offset: 2,
        kind: EventKind::Note(NoteEvent::On {
            pitch: 60,
            velocity: 1.0,
            channel: 0,
            tuning: 0.0,
        }),
    }
    .to_raw();
    let (l, _, ok) = run(&mut inst, 8, &[on]);
    assert!(ok);
    assert_eq!(&l[..2], &[1.0, 1.0]);
    assert!(l[2..].iter().all(|v| *v == 60.0), "{l:?}");
}
