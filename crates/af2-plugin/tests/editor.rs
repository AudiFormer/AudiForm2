// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! A plug-in's own panel through the C ABI and back: the display list
//! and the gestures as a host sees them, an older plug-in without the
//! editor entries, and a panel that panics.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use af2_plugin::abi;
use af2_plugin::editor::*;
use af2_plugin::host::Loaded;
use af2_plugin::{Context, Info, Param, Plugin};

/// Counts its blocks into an atomic its panel reads (the documented way
/// to share state with the audio side).
struct Lamp {
    blocks: Arc<AtomicU32>,
}

struct LampFace {
    blocks: Arc<AtomicU32>,
}

impl Plugin for Lamp {
    const INFO: Info = Info::new("org.test.lamp", "Lamp").editor();

    fn params() -> Vec<Param> {
        vec![
            Param::new(1, "Level", 0.0, 10.0, 2.0).unit("dB"),
            Param::toggle(2, "Boom", false),
        ]
    }

    fn param_text(id: u32, value: f32) -> Option<String> {
        (id == 1).then(|| format!("level {value:.1}"))
    }

    fn new() -> Self {
        Lamp {
            blocks: Arc::new(AtomicU32::new(0)),
        }
    }

    fn prepare(&mut self, _: f32, _: usize) {}

    fn process(&mut self, ctx: &mut Context<'_>) {
        self.blocks.fetch_add(1, Ordering::Relaxed);
        ctx.for_each_segment(|seg| seg.for_each_channel(|_, ch| ch.fill(0.25)));
    }

    fn editor(&mut self) -> Option<Box<dyn Editor>> {
        Some(Box::new(LampFace {
            blocks: self.blocks.clone(),
        }))
    }
}

impl Editor for LampFace {
    fn size(&self) -> (f32, f32) {
        (300.0, 100.0)
    }

    fn scale(&self) -> f32 {
        2.0
    }

    fn draw(&mut self, c: &mut Canvas, input: &Input, params: &mut Params<'_>) {
        if params.get(2) >= 0.5 {
            panic!("the lamp blew");
        }
        let all = Rect::from_xyxy(0.0, 0.0, 300.0, 100.0);
        c.vgradient(all, Color32::from_rgb(50, 50, 50), Color32::BLACK);
        let knob = Rect::from_center_size(pos2(50.0, 50.0), vec2(40.0, 40.0));
        controls::knob(input, params, 1, knob, 0.01);
        c.circle_filled(knob.center(), 18.0, Color32::WHITE);
        c.text(
            pos2(150.0, 50.0),
            Align2::CENTER_CENTER,
            format!("{} / {}", params.text(1), self.blocks.load(Ordering::Relaxed)),
            FontId::proportional(10.0),
            Color32::WHITE,
        );
        let w = input.text_width("abc", FontId::proportional(10.0));
        c.line_segment([pos2(0.0, 99.0), pos2(w, 99.0)], Stroke::new(1.0, Color32::RED));
        if input.clicked(Rect::from_xyxy(200.0, 0.0, 300.0, 100.0)) {
            params.set_bypassed(!params.bypassed());
        }
    }
}

unsafe extern "C" fn lamp_entry(v: u32) -> *const abi::Descriptor {
    af2_plugin::export::entry::<Lamp>(v)
}

unsafe extern "C" fn measure(host: *mut c_void, _font: u32, size: f32, text: abi::Str) -> f32 {
    *(host as *mut u32) += 1;
    text.to_str().len() as f32 * size
}

fn input(values: &[f32], flags: u32, pointer: Pos2, press: Pos2, drag: Vec2, host: &mut u32) -> abi::EditorInput {
    abi::EditorInput {
        size: 0,
        flags: flags | abi::INPUT_HAS_PRESS,
        pointer_x: pointer.x,
        pointer_y: pointer.y,
        press_x: press.x,
        press_y: press.y,
        drag_x: drag.x,
        drag_y: drag.y,
        wheel_x: 0.0,
        wheel_y: 0.0,
        scale: 2.0,
        time: 0.0,
        values: values.as_ptr(),
        value_count: values.len() as u32,
        host: host as *mut u32 as *mut c_void,
        measure_text: Some(measure),
    }
}

#[test]
fn a_panel_draws_and_moves_parameters_through_the_c_abi() {
    let p = unsafe { Loaded::from_entry(lamp_entry) }.unwrap();
    assert!(p.info().has_editor);
    let mut inst = p.create().unwrap();
    assert!(inst.prepare(48_000.0, 64));
    let mut ed = inst.create_editor().expect("an editor");
    let size = ed.size().unwrap();
    assert_eq!((size.width, size.height, size.scale), (300.0, 100.0, 2.0));
    // The audio side runs; the panel sees it through the atomic.
    let mut l = vec![0.0f32; 16];
    let mut r = vec![0.0f32; 16];
    assert!(inst.process(&mut [&mut l, &mut r], &[], &abi::Transport::default()));
    let mut calls = 0u32;
    let values = [4.0f32, 0.0];
    let at = pos2(50.0, 50.0);
    let f = ed
        .draw(&input(&values, abi::INPUT_HOVER, at, at, Vec2::ZERO, &mut calls))
        .unwrap();
    let cmds: Vec<Command> = commands(f.commands).collect();
    assert!(f.edits.is_empty());
    assert!(matches!(cmds[0], Command::Gradient { horizontal: false, .. }));
    assert!(matches!(cmds[1], Command::CircleFill { radius, .. } if radius == 18.0));
    match cmds[2] {
        Command::Text { text, .. } => assert_eq!(text, "level 4.0 / 1"),
        ref o => panic!("{o:?}"),
    }
    match cmds[3] {
        Command::Line { points, .. } => assert_eq!(points.get(1).0, pos2(30.0, 99.0), "measured by the host"),
        ref o => panic!("{o:?}"),
    }
    assert_eq!(calls, 1);
    // A drag: press, move up 20 units, let go: begin, set, end.
    let down = abi::INPUT_HOVER | abi::INPUT_DOWN;
    let e1 = ed
        .draw(&input(&values, down | abi::INPUT_PRESSED, at, at, Vec2::ZERO, &mut calls))
        .unwrap()
        .edits
        .to_vec();
    let e2 = ed
        .draw(&input(&values, down, at, at, vec2(0.0, -20.0), &mut calls))
        .unwrap()
        .edits
        .to_vec();
    let e3 = ed
        .draw(&input(&values, abi::INPUT_HOVER | abi::INPUT_RELEASED, at, at, Vec2::ZERO, &mut calls))
        .unwrap()
        .edits
        .to_vec();
    assert_eq!(e1, vec![abi::EditEvent { kind: abi::EDIT_BEGIN, id: 1, value: 0.0 }]);
    assert_eq!(e2.len(), 1);
    assert_eq!(e2[0].kind, abi::EDIT_SET);
    assert!((e2[0].value - 6.0).abs() < 1e-4, "{:?}", e2[0]);
    assert_eq!(e3, vec![abi::EditEvent { kind: abi::EDIT_END, id: 1, value: 0.0 }]);
    // A click on the right half asks for a bypass.
    let right = pos2(250.0, 50.0);
    let e4 = ed
        .draw(&input(&values, abi::INPUT_HOVER | abi::INPUT_RELEASED, right, right, Vec2::ZERO, &mut calls))
        .unwrap()
        .edits
        .to_vec();
    assert_eq!(e4, vec![abi::EditEvent { kind: abi::EDIT_BYPASS, id: 0, value: 1.0 }]);
    // The editor outlives its instance.
    drop(inst);
    assert!(ed.draw(&input(&values, 0, at, at, Vec2::ZERO, &mut calls)).is_ok());
}

#[test]
fn a_panic_in_the_panel_stops_the_panel_and_not_the_sound() {
    let p = unsafe { Loaded::from_entry(lamp_entry) }.unwrap();
    let mut inst = p.create().unwrap();
    assert!(inst.prepare(48_000.0, 64));
    let mut ed = inst.create_editor().unwrap();
    let mut calls = 0;
    let boom = [2.0f32, 1.0];
    let why = ed
        .draw(&input(&boom, 0, Pos2::ZERO, Pos2::ZERO, Vec2::ZERO, &mut calls))
        .err()
        .expect("it panicked");
    assert!(why.contains("the lamp blew"), "{why}");
    assert_eq!(ed.failure(), Some(why.as_str()));
    // It stays stopped, even with harmless values...
    let fine = [2.0f32, 0.0];
    assert!(ed.draw(&input(&fine, 0, Pos2::ZERO, Pos2::ZERO, Vec2::ZERO, &mut calls)).is_err());
    assert!(ed.size().is_err());
    // ...and the instance plays on.
    let mut l = vec![0.0f32; 8];
    let mut r = vec![0.0f32; 8];
    assert!(inst.process(&mut [&mut l, &mut r], &[], &abi::Transport::default()));
    assert!(!inst.is_failed());
    assert_eq!(l[0], 0.25);
    // A fresh editor works again.
    let mut again = inst.create_editor().unwrap();
    assert!(again.draw(&input(&fine, 0, Pos2::ZERO, Pos2::ZERO, Vec2::ZERO, &mut calls)).is_ok());
}

/// The vtable as every ABI-1 SDK built it before the editor entries.
#[repr(C)]
struct VtableV1 {
    size: u32,
    fns: [usize; 11],
}

#[test]
fn an_older_abi_1_plug_in_without_the_editor_entries_still_loads() {
    assert_eq!(std::mem::size_of::<VtableV1>(), abi::VTABLE_BASE_SIZE);
    // Lamp's own functions in an old, short table, and its flags as an
    // older SDK wrote them (no editor flag).
    let d = unsafe { &*lamp_entry(abi::ABI_VERSION) };
    let full = unsafe { &*d.vtable };
    let old = Box::leak(Box::new(VtableV1 {
        size: abi::VTABLE_BASE_SIZE as u32,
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
        ],
    }));
    let mut desc = unsafe { std::ptr::read(d) };
    desc.vtable = old as *const VtableV1 as *const abi::Vtable;
    desc.flags = 0;
    let p = unsafe { Loaded::from_descriptor(&desc) }.expect("an old plug-in loads");
    assert!(!p.info().has_editor);
    assert_eq!(p.param_text(1, 3.0), "level 3.0");
    let mut inst = p.create().unwrap();
    assert!(inst.prepare(48_000.0, 64));
    assert!(inst.create_editor().is_none(), "no editor: the generic panel");
    let mut l = vec![0.0f32; 8];
    let mut r = vec![0.0f32; 8];
    assert!(inst.process(&mut [&mut l, &mut r], &[], &abi::Transport::default()));
    // Shorter than any ABI-1 table: refused.
    old.size = 8;
    let e = unsafe { Loaded::from_descriptor(&desc) }.err().unwrap().to_string();
    assert!(e.contains("too short"), "{e}");
}
