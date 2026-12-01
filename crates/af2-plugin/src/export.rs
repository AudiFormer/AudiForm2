// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! The plug-in side of the C ABI: a [`Plugin`] behind a [`abi::Vtable`].
//! [`crate::export!`] calls [`entry`]; nothing else here needs calling by
//! hand.
//!
//! Every function catches panics. A panic marks the instance failed: its
//! message is kept for the host, `process` writes silence from then on,
//! and no other call reaches the plug-in again.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock};

use crate::abi::{self, Str};
use crate::editor::{Canvas, Editor, Input, Params};
use crate::param::{Kind, Layout, Param, Tail};
use crate::process::{Context, Transport};
use crate::Plugin;

/// Everything a descriptor points at, kept for the library's life.
struct Built {
    desc: abi::Descriptor,
    _params: Vec<abi::ParamDesc>,
    _choices: Vec<Vec<Str>>,
    _list: Vec<Param>,
    stand_ins: Vec<abi::StandInDesc>,
    _vtable: Box<abi::Vtable>,
}

// SAFETY: written once, then only read; its pointers point into itself
// and into 'static strings.
unsafe impl Send for Built {}
unsafe impl Sync for Built {}

fn table() -> &'static Mutex<HashMap<TypeId, &'static Built>> {
    static T: OnceLock<Mutex<HashMap<TypeId, &'static Built>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn build<P: Plugin>() -> Built {
    let info = P::INFO;
    let list = P::params();
    let mut choices: Vec<Vec<Str>> = list
        .iter()
        .map(|p| p.choices.iter().map(|c| Str::new(c)).collect())
        .collect();
    let params: Vec<abi::ParamDesc> = list
        .iter()
        .zip(choices.iter_mut())
        .map(|(p, ch)| abi::ParamDesc {
            id: p.id,
            name: Str::new(&p.name),
            group: Str::new(&p.group),
            unit: Str::new(&p.unit),
            min: p.min,
            max: p.max,
            default: p.default,
            steps: p.steps,
            flags: (if p.log { abi::PARAM_LOG } else { 0 })
                | (if p.hidden { abi::PARAM_HIDDEN } else { 0 }),
            choices: if ch.is_empty() {
                std::ptr::null()
            } else {
                ch.as_ptr()
            },
            choice_count: ch.len() as u32,
        })
        .collect();
    let stand_ins: Vec<abi::StandInDesc> = info
        .stands_in
        .iter()
        .map(|o| abi::StandInDesc {
            id: Str::new(o.id),
            name: Str::new(o.name),
            vendor: Str::new(o.vendor),
        })
        .collect();
    let vtable = Box::new(vtable::<P>());
    let desc = abi::Descriptor {
        abi_version: abi::ABI_VERSION,
        size: std::mem::size_of::<abi::Descriptor>() as u32,
        id: Str::new(info.id),
        name: Str::new(info.name),
        vendor: Str::new(info.vendor),
        version: Str::new(info.version),
        category: Str::new(info.category),
        kind: match info.kind {
            Kind::Effect => abi::KIND_EFFECT,
            Kind::Instrument => abi::KIND_INSTRUMENT,
        },
        layout: match info.layout {
            Layout::Any => abi::LAYOUT_ANY,
            Layout::Mono => abi::LAYOUT_MONO,
            Layout::Stereo => abi::LAYOUT_STEREO,
        },
        flags: (if info.takes_pedal {
            abi::FLAG_TAKES_PEDAL
        } else {
            0
        }) | (if info.has_editor {
            abi::FLAG_HAS_EDITOR
        } else {
            0
        }),
        params: if params.is_empty() {
            std::ptr::null()
        } else {
            params.as_ptr()
        },
        param_count: params.len() as u32,
        vtable: &*vtable,
    };
    Built {
        desc,
        _params: params,
        _choices: choices,
        _list: list,
        stand_ins,
        _vtable: vtable,
    }
}

/// The descriptor of plug-in `P`: what `af2_plugin_entry` returns. Built
/// on the first call and kept. Null when building it panicked.
///
/// Hosts and tests may call it directly to reach a plug-in through the C
/// ABI without a library.
pub fn entry<P: Plugin>(_host_abi: u32) -> *const abi::Descriptor {
    // The host checks the version: a descriptor is always given, so the
    // host can say which version the plug-in needs.
    built::<P>().map_or(std::ptr::null(), |b| &b.desc as *const abi::Descriptor)
}

/// Plug-in `P`'s descriptor and what it points at, built once.
fn built<P: Plugin>() -> Option<&'static Built> {
    catch_unwind(|| {
        let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
        let b: &'static Built = t
            .entry(TypeId::of::<P>())
            .or_insert_with(|| Box::leak(Box::new(build::<P>())));
        b
    })
    .ok()
}

/// An instance as the host holds it.
struct Wrapper<P> {
    plugin: P,
    failed: bool,
    error: String,
}

fn panic_text(e: &(dyn Any + Send)) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else {
        "the plug-in panicked".to_string()
    }
}

/// Runs `f` on a live instance, catching a panic (which fails it).
///
/// # Safety
/// `inst` must be a pointer `create::<P>` returned and not yet destroyed,
/// used by one thread at a time.
unsafe fn with<P: Plugin, R>(
    inst: *mut c_void,
    f: impl FnOnce(&mut P) -> R,
) -> Result<R, abi::Status> {
    if inst.is_null() {
        return Err(abi::STATUS_FAILED);
    }
    let w = &mut *(inst as *mut Wrapper<P>);
    if w.failed {
        return Err(abi::STATUS_FAILED);
    }
    match catch_unwind(AssertUnwindSafe(|| f(&mut w.plugin))) {
        Ok(r) => Ok(r),
        Err(e) => {
            w.failed = true;
            w.error = panic_text(e.as_ref());
            Err(abi::STATUS_PANICKED)
        }
    }
}

fn status<R>(r: Result<R, abi::Status>) -> abi::Status {
    match r {
        Ok(_) => abi::STATUS_OK,
        Err(s) => s,
    }
}

unsafe extern "C" fn create<P: Plugin>() -> *mut c_void {
    catch_unwind(|| {
        Box::into_raw(Box::new(Wrapper {
            plugin: P::new(),
            failed: false,
            error: String::new(),
        })) as *mut c_void
    })
    .unwrap_or(std::ptr::null_mut())
}

unsafe extern "C" fn destroy<P: Plugin>(inst: *mut c_void) {
    if inst.is_null() {
        return;
    }
    // A panic in the plug-in's Drop is caught and the instance leaked.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(Box::from_raw(inst as *mut Wrapper<P>));
    }));
}

unsafe extern "C" fn prepare<P: Plugin>(inst: *mut c_void, rate: f64, max_block: u32) -> abi::Status {
    status(with::<P, _>(inst, |p| p.prepare(rate as f32, max_block as usize)))
}

unsafe extern "C" fn reset<P: Plugin>(inst: *mut c_void) -> abi::Status {
    status(with::<P, _>(inst, |p| p.reset()))
}

/// Writes silence over every channel of `d`.
unsafe fn silence(d: &abi::ProcessData) {
    if d.channels.is_null() {
        return;
    }
    for k in 0..d.channel_count as usize {
        let p = *d.channels.add(k);
        if !p.is_null() {
            std::ptr::write_bytes(p, 0, d.frames as usize);
        }
    }
}

unsafe extern "C" fn process<P: Plugin>(inst: *mut c_void, data: *const abi::ProcessData) -> abi::Status {
    let Some(d) = data.as_ref() else {
        return abi::STATUS_OK;
    };
    let channels: &[*mut f32] = if d.channels.is_null() || d.channel_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(d.channels, d.channel_count as usize)
    };
    let events: &[abi::Event] = if d.events.is_null() || d.event_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(d.events, d.event_count as usize)
    };
    let transport = d
        .transport
        .as_ref()
        .map(Transport::from_raw)
        .unwrap_or_default();
    let r = with::<P, _>(inst, |p| {
        let mut ctx = Context::from_raw_parts(channels, d.frames as usize, events, transport);
        p.process(&mut ctx);
    });
    if r.is_err() {
        // Failed now or before: silence, never half a block of whatever
        // was there.
        silence(d);
    }
    status(r)
}

unsafe extern "C" fn latency<P: Plugin>(inst: *mut c_void) -> u32 {
    with::<P, _>(inst, |p| p.latency()).unwrap_or(0)
}

unsafe extern "C" fn tail<P: Plugin>(inst: *mut c_void) -> u32 {
    match with::<P, _>(inst, |p| p.tail()) {
        Ok(Tail::Samples(n)) => n.min(abi::TAIL_INFINITE - 1),
        Ok(Tail::Infinite) => abi::TAIL_INFINITE,
        Err(_) => 0,
    }
}

unsafe extern "C" fn save_state<P: Plugin>(
    inst: *mut c_void,
    ctx: *mut c_void,
    write: abi::WriteFn,
) -> abi::Status {
    match with::<P, _>(inst, |p| p.save_state()) {
        Ok(bytes) => {
            write(ctx, bytes.as_ptr(), bytes.len());
            abi::STATUS_OK
        }
        Err(s) => s,
    }
}

unsafe extern "C" fn load_state<P: Plugin>(inst: *mut c_void, data: *const u8, len: usize) -> abi::Status {
    let bytes: &[u8] = if data.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(data, len)
    };
    status(with::<P, _>(inst, |p| p.load_state(bytes)))
}

unsafe extern "C" fn param_text<P: Plugin>(
    id: u32,
    value: f32,
    ctx: *mut c_void,
    write: abi::WriteFn,
) -> abi::Status {
    match catch_unwind(|| P::param_text(id, value)) {
        Ok(Some(s)) => {
            write(ctx, s.as_ptr(), s.len());
            abi::STATUS_OK
        }
        _ => 1,
    }
}

unsafe extern "C" fn error<P: Plugin>(inst: *mut c_void, ctx: *mut c_void, write: abi::WriteFn) {
    if inst.is_null() {
        return;
    }
    let w = &*(inst as *const Wrapper<P>);
    if w.failed {
        write(ctx, w.error.as_ptr(), w.error.len());
    }
}

fn vtable<P: Plugin>() -> abi::Vtable {
    abi::Vtable {
        size: std::mem::size_of::<abi::Vtable>() as u32,
        create: create::<P>,
        destroy: destroy::<P>,
        prepare: prepare::<P>,
        reset: reset::<P>,
        process: process::<P>,
        latency: latency::<P>,
        tail: tail::<P>,
        save_state: save_state::<P>,
        load_state: load_state::<P>,
        param_text: param_text::<P>,
        error: error::<P>,
        editor_create: Some(editor_create::<P>),
        editor_destroy: Some(editor_destroy),
        editor_size: Some(editor_size),
        editor_draw: Some(editor_draw::<P>),
        stand_ins: Some(stand_ins::<P>),
        import_foreign: Some(import_foreign::<P>),
    }
}

// ------------------------------------------------------------ stand-ins

unsafe extern "C" fn stand_ins<P: Plugin>(count: *mut u32) -> *const abi::StandInDesc {
    let list: &[abi::StandInDesc] = built::<P>().map_or(&[], |b| &b.stand_ins);
    if let Some(c) = count.as_mut() {
        *c = list.len() as u32;
    }
    if list.is_empty() {
        std::ptr::null()
    } else {
        list.as_ptr()
    }
}

unsafe extern "C" fn import_foreign<P: Plugin>(
    input: *const abi::ForeignInput,
    out: *const abi::ForeignOutput,
) -> abi::Status {
    let (Some(i), Some(out)) = (input.as_ref(), out.as_ref()) else {
        return abi::STATUS_FAILED;
    };
    let params: std::collections::BTreeMap<u32, f64> = if i.params.is_null() || i.param_count == 0 {
        Default::default()
    } else {
        std::slice::from_raw_parts(i.params, i.param_count as usize)
            .iter()
            .map(|p| (p.id, p.value))
            .collect()
    };
    let state: Option<&[u8]> = match (i.has_state != 0, i.state.is_null() || i.state_len == 0) {
        (false, _) => None,
        (true, true) => Some(&[]),
        (true, false) => Some(std::slice::from_raw_parts(i.state, i.state_len)),
    };
    let foreign = crate::foreign::Foreign {
        id: i.id.to_str(),
        name: i.name.to_str(),
        vendor: i.vendor.to_str(),
        state,
        params: &params,
    };
    match catch_unwind(AssertUnwindSafe(|| P::import_foreign(&foreign))) {
        Ok(Some(imp)) => {
            for (id, v) in imp.params {
                (out.param)(out.ctx, id, v);
            }
            if let Some(s) = imp.state {
                (out.state)(out.ctx, s.as_ptr(), s.len());
            }
            abi::STATUS_OK
        }
        Ok(None) => abi::STATUS_DECLINED,
        Err(_) => abi::STATUS_PANICKED,
    }
}

// ------------------------------------------------------------ editors

/// An editor as the host holds it, with the buffers its frames point
/// into (kept between frames: drawing does not allocate once they grew).
struct EditorBox {
    ed: Box<dyn Editor>,
    canvas: Canvas,
    edits: Vec<abi::EditEvent>,
    values: Vec<f32>,
    list: &'static [Param],
    text: fn(u32, f32) -> Option<String>,
    failed: bool,
    error: String,
}

unsafe extern "C" fn editor_create<P: Plugin>(inst: *mut c_void) -> *mut c_void {
    if inst.is_null() {
        return std::ptr::null_mut();
    }
    let w = &mut *(inst as *mut Wrapper<P>);
    if w.failed {
        return std::ptr::null_mut();
    }
    let Some(b) = built::<P>() else {
        return std::ptr::null_mut();
    };
    // A panic here costs the editor, not the instance (the host falls back
    // to its generic panel and the sound carries on).
    match catch_unwind(AssertUnwindSafe(|| w.plugin.editor())) {
        Ok(Some(ed)) => Box::into_raw(Box::new(EditorBox {
            ed,
            canvas: Canvas::new(),
            edits: Vec::new(),
            values: Vec::with_capacity(b._list.len()),
            list: &b._list,
            text: P::param_text,
            failed: false,
            error: String::new(),
        })) as *mut c_void,
        _ => std::ptr::null_mut(),
    }
}

unsafe extern "C" fn editor_destroy(ed: *mut c_void) {
    if ed.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(Box::from_raw(ed as *mut EditorBox));
    }));
}

unsafe extern "C" fn editor_size(ed: *mut c_void, out: *mut abi::EditorSize) -> abi::Status {
    let (Some(e), Some(out)) = ((ed as *mut EditorBox).as_mut(), out.as_mut()) else {
        return abi::STATUS_FAILED;
    };
    if e.failed {
        return abi::STATUS_FAILED;
    }
    match catch_unwind(AssertUnwindSafe(|| (e.ed.size(), e.ed.scale()))) {
        Ok(((w, h), s)) => {
            *out = abi::EditorSize {
                width: w,
                height: h,
                scale: s,
            };
            abi::STATUS_OK
        }
        Err(p) => {
            e.failed = true;
            e.error = panic_text(p.as_ref());
            abi::STATUS_PANICKED
        }
    }
}

unsafe extern "C" fn editor_draw<P: Plugin>(
    ed: *mut c_void,
    input: *const abi::EditorInput,
    frame: *mut abi::EditorFrame,
) -> abi::Status {
    let (Some(e), Some(frame)) = ((ed as *mut EditorBox).as_mut(), frame.as_mut()) else {
        return abi::STATUS_FAILED;
    };
    *frame = abi::EditorFrame::default();
    if e.failed {
        frame.error = Str::new(&e.error);
        return abi::STATUS_FAILED;
    }
    let input = Input::from_raw(input);
    let raw = input.raw();
    e.values.clear();
    for (i, p) in e.list.iter().enumerate() {
        let v = if !raw.values.is_null() && i < raw.value_count as usize {
            *raw.values.add(i)
        } else {
            p.default
        };
        e.values.push(if v.is_finite() { v } else { p.default });
    }
    e.canvas.clear();
    e.edits.clear();
    let bypassed = raw.flags & abi::INPUT_BYPASSED != 0;
    let r = catch_unwind(AssertUnwindSafe(|| {
        let text = e.text;
        let text = move |id: u32, v: f32| text(id, v);
        let mut params = Params::new(e.list, &mut e.values, &text, &mut e.edits, bypassed);
        e.ed.draw(&mut e.canvas, &input, &mut params);
        e.canvas.finish();
    }));
    match r {
        Ok(()) => {
            let bytes = e.canvas.bytes();
            frame.commands = bytes.as_ptr();
            frame.commands_len = bytes.len();
            frame.edits = e.edits.as_ptr();
            frame.edit_count = e.edits.len() as u32;
            abi::STATUS_OK
        }
        Err(p) => {
            e.failed = true;
            e.error = panic_text(p.as_ref());
            e.canvas.clear();
            e.edits.clear();
            frame.error = Str::new(&e.error);
            abi::STATUS_PANICKED
        }
    }
}
