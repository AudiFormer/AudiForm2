// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! The stable C ABI between AudiForm 2 and a plug-in library.
//!
//! Rust promises no layout across compiler versions, so nothing Rust-only
//! crosses the boundary: only `#[repr(C)]` structs, plain numbers, raw
//! pointers and `extern "C"` functions. A plug-in built with one Rust
//! loads in an AudiForm 2 built with another.
//!
//! A library exports one symbol, [`ENTRY_SYMBOL`] (`af2_plugin_entry`),
//! of type [`EntryFn`]. AudiForm 2 calls it with its own
//! [`ABI_VERSION`]; the library answers with a [`Descriptor`] that says
//! which ABI version it was built for, and AudiForm 2 refuses a library
//! whose version differs. [`crate::export!`] writes the entry point.
//!
//! Every pointer a descriptor holds (strings, parameter lists, the
//! vtable) stays valid for as long as the library is loaded. Strings are
//! UTF-8, given as pointer and length (no terminating zero).
//!
//! You never need this module to write a plug-in; it is public for hosts
//! and for anyone who wants to write a plug-in in another language.

use std::ffi::c_void;

/// The ABI this crate speaks. Bumped only by a change that breaks
/// existing plug-ins or hosts (see `docs/native-plugins.md`).
pub const ABI_VERSION: u32 = 1;

/// The name of the entry point a library exports (with its trailing NUL,
/// ready for a symbol lookup).
pub const ENTRY_SYMBOL: &[u8] = b"af2_plugin_entry\0";

/// The entry point: takes the host's ABI version, returns the plug-in's
/// descriptor (null when it cannot describe itself).
pub type EntryFn = unsafe extern "C" fn(host_abi: u32) -> *const Descriptor;

/// What a call into the plug-in came to.
pub type Status = i32;
/// The call did what it should.
pub const STATUS_OK: Status = 0;
/// The plug-in panicked. Its instance is failed from now on: every later
/// call does nothing and `process` writes silence.
pub const STATUS_PANICKED: Status = 1;
/// The instance had already failed; nothing was done.
pub const STATUS_FAILED: Status = 2;
/// The plug-in declined (`import_foreign`: it cannot read the original's
/// settings).
pub const STATUS_DECLINED: Status = 3;

/// A UTF-8 string slice owned by the library.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Str {
    pub ptr: *const u8,
    pub len: usize,
}

impl Str {
    pub const EMPTY: Str = Str {
        ptr: std::ptr::null(),
        len: 0,
    };

    pub fn new(s: &str) -> Str {
        Str {
            ptr: s.as_ptr(),
            len: s.len(),
        }
    }

    /// The text, or "" when the pointer is null or the bytes are not UTF-8.
    ///
    /// # Safety
    /// `ptr` must be null or point at `len` readable bytes that outlive `'a`.
    pub unsafe fn to_str<'a>(self) -> &'a str {
        if self.ptr.is_null() || self.len == 0 {
            return "";
        }
        std::str::from_utf8(std::slice::from_raw_parts(self.ptr, self.len)).unwrap_or("")
    }
}

/// [`Descriptor::kind`]: an effect (audio in, audio out).
pub const KIND_EFFECT: u32 = 0;
/// [`Descriptor::kind`]: an instrument (notes in, audio out).
pub const KIND_INSTRUMENT: u32 = 1;

/// [`Descriptor::layout`]: any number of channels (AudiForm 2 gives two).
pub const LAYOUT_ANY: u32 = 0;
/// [`Descriptor::layout`]: one channel.
pub const LAYOUT_MONO: u32 = 1;
/// [`Descriptor::layout`]: two channels, left and right.
pub const LAYOUT_STEREO: u32 = 2;

/// [`Descriptor::flags`]: an instrument that takes the sustain pedal
/// (controller 64) itself. Without it the host holds notes for it.
pub const FLAG_TAKES_PEDAL: u32 = 1;
/// [`Descriptor::flags`]: the plug-in draws a panel of its own (the
/// `editor_*` entries of its [`Vtable`]). Without it the host shows its
/// generic device panel.
pub const FLAG_HAS_EDITOR: u32 = 2;

/// [`ParamDesc::flags`]: the range maps logarithmically (frequencies);
/// needs `min > 0`.
pub const PARAM_LOG: u32 = 1;
/// [`ParamDesc::flags`]: not shown as a control (still saved and
/// automatable by id).
pub const PARAM_HIDDEN: u32 = 2;

/// One parameter.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ParamDesc {
    /// Stable for the life of the plug-in: saved sessions and automation
    /// name parameters by id.
    pub id: u32,
    pub name: Str,
    /// The section the control sits in on the device panel ("" for none).
    pub group: Str,
    pub unit: Str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// 0: continuous. Otherwise the number of steps between `min` and
    /// `max` (1 = a switch, `choice_count - 1` for a list of choices).
    pub steps: u32,
    pub flags: u32,
    /// Labels for the positions of a stepped parameter (or null).
    pub choices: *const Str,
    pub choice_count: u32,
}

/// What a library says about the one plug-in it holds.
#[repr(C)]
#[derive(Debug)]
pub struct Descriptor {
    /// The ABI the library was built for ([`ABI_VERSION`] of its SDK).
    pub abi_version: u32,
    /// `size_of::<Descriptor>()` as built, so fields can be added at the
    /// end without breaking older hosts.
    pub size: u32,
    /// A stable, unique id, reverse-domain style (`com.example.drive`).
    pub id: Str,
    pub name: Str,
    pub vendor: Str,
    pub version: Str,
    /// For menus: "Distortion", "Delay", "Synth"...
    pub category: Str,
    /// [`KIND_EFFECT`] or [`KIND_INSTRUMENT`].
    pub kind: u32,
    /// [`LAYOUT_ANY`], [`LAYOUT_MONO`] or [`LAYOUT_STEREO`].
    pub layout: u32,
    /// [`FLAG_TAKES_PEDAL`]...
    pub flags: u32,
    pub params: *const ParamDesc,
    pub param_count: u32,
    pub vtable: *const Vtable,
}

/// One timed event in a block.
///
/// `kind` says how to read the rest: see the `EVENT_*` constants. Hosts
/// sort events by `offset`, and every offset is inside the block.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Event {
    /// The frame in the block where it happens.
    pub offset: u32,
    pub kind: u32,
    /// Param: its id. Note on and off: the key (0..127). Control: the
    /// controller number.
    pub id: u32,
    /// The MIDI channel, 0..15 (notes and controls).
    pub channel: u32,
    /// Param: the new value, in the parameter's own units (`min..=max`).
    /// Note on: velocity 0..1. Control: 0..1 (pitch bend: 0.5 is the
    /// middle).
    pub value: f32,
    /// Note on: tuning in cents off the key (within half a semitone).
    pub extra: f32,
}

/// [`Event::kind`]: a parameter moved.
pub const EVENT_PARAM: u32 = 0;
/// [`Event::kind`]: a note starts.
pub const EVENT_NOTE_ON: u32 = 1;
/// [`Event::kind`]: a note ends.
pub const EVENT_NOTE_OFF: u32 = 2;
/// [`Event::kind`]: a controller moved. 0..127 as in MIDI, 128 channel
/// aftertouch, 129 pitch bend.
pub const EVENT_CONTROL: u32 = 3;

/// Where the session is.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transport {
    /// Quarter notes per minute (0 when unknown).
    pub tempo: f64,
    /// Timeline seconds at the block's first frame.
    pub seconds: f64,
    /// Quarter notes from the session start at the block's first frame.
    pub beats: f64,
    /// 1 while the session plays (or renders), 0 when stopped.
    pub playing: u32,
    /// The time signature (4 and 4 in 4/4; 0 when unknown).
    pub sig_num: u32,
    pub sig_den: u32,
    pub reserved: u32,
}

/// One block for `process`.
#[repr(C)]
#[derive(Debug)]
pub struct ProcessData {
    /// One pointer per channel, each to `frames` samples, processed in
    /// place. Instruments find them zeroed.
    pub channels: *const *mut f32,
    pub channel_count: u32,
    pub frames: u32,
    pub events: *const Event,
    pub event_count: u32,
    pub transport: *const Transport,
}

/// A host callback the plug-in hands bytes to (state, text); the host
/// copies them before it returns.
pub type WriteFn = unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize);

/// [`Vtable::tail`]: the sound never dies away by itself (an oscillator).
pub const TAIL_INFINITE: u32 = u32::MAX;

/// The plug-in's functions. `inst` is what `create` returned.
///
/// Every function catches panics inside the library: none ever unwinds
/// into the host. The host never calls one instance from two threads at
/// once; `param_text` takes no instance and may be called any time.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Vtable {
    /// `size_of::<Vtable>()` as built.
    pub size: u32,
    /// A new instance (null when it panicked).
    pub create: unsafe extern "C" fn() -> *mut c_void,
    pub destroy: unsafe extern "C" fn(inst: *mut c_void),
    /// Before the first block, and again when the rate or the largest
    /// block changes. May allocate.
    pub prepare: unsafe extern "C" fn(inst: *mut c_void, sample_rate: f64, max_block: u32) -> Status,
    /// Clears tails and voices (a jump, a stop). Must not allocate.
    pub reset: unsafe extern "C" fn(inst: *mut c_void) -> Status,
    /// One block, at most `max_block` frames. Must not allocate, lock or
    /// wait.
    pub process: unsafe extern "C" fn(inst: *mut c_void, data: *const ProcessData) -> Status,
    /// Samples the output is late by.
    pub latency: unsafe extern "C" fn(inst: *mut c_void) -> u32,
    /// Samples the sound rings on after the input stops
    /// ([`TAIL_INFINITE`] for never).
    pub tail: unsafe extern "C" fn(inst: *mut c_void) -> u32,
    /// Hands the instance's settings to `write` (once).
    pub save_state: unsafe extern "C" fn(inst: *mut c_void, ctx: *mut c_void, write: WriteFn) -> Status,
    pub load_state: unsafe extern "C" fn(inst: *mut c_void, data: *const u8, len: usize) -> Status,
    /// A parameter value as the plug-in words it ("440 Hz", "Sawtooth"),
    /// handed to `write`. Returns 0 when it wrote text, 1 when the plug-in
    /// leaves it to the host.
    pub param_text:
        unsafe extern "C" fn(id: u32, value: f32, ctx: *mut c_void, write: WriteFn) -> Status,
    /// Why the instance failed (a panic's message), handed to `write`.
    pub error: unsafe extern "C" fn(inst: *mut c_void, ctx: *mut c_void, write: WriteFn),

    // ---- Added within ABI 1: a vtable whose `size` stops before here
    // ---- ([`VTABLE_BASE_SIZE`]) has none of these. All may be null.
    /// The plug-in's own panel for instance `inst` (null: none, or it
    /// panicked). Called on the interface thread while the audio thread
    /// is kept out of `inst`; the editor it returns is a separate object
    /// and never touches `inst` again (it shares state through atomics).
    pub editor_create: Option<unsafe extern "C" fn(inst: *mut c_void) -> *mut c_void>,
    /// Frees an editor (before or after its instance).
    pub editor_destroy: Option<unsafe extern "C" fn(ed: *mut c_void)>,
    /// The editor's design size and preferred zoom.
    pub editor_size: Option<unsafe extern "C" fn(ed: *mut c_void, out: *mut EditorSize) -> Status>,
    /// Draws one frame: reads `input`, fills `frame` with pointers into
    /// the editor's own buffers, valid until the next call on `ed`.
    pub editor_draw: Option<
        unsafe extern "C" fn(ed: *mut c_void, input: *const EditorInput, frame: *mut EditorFrame) -> Status,
    >,

    // ---- Added within ABI 1 after the editor entries (stand-ins): a
    // ---- vtable whose `size` stops before here has none. May be null.
    /// The third-party plug-ins this one stands in for: writes how many
    /// to `count` and returns the list (valid while the library is
    /// loaded). Takes no instance.
    pub stand_ins: Option<unsafe extern "C" fn(count: *mut u32) -> *const StandInDesc>,
    /// Turns an original's settings into this plug-in's (see
    /// `af2_plugin::foreign`): calls `out.param` for each value and
    /// `out.state` once with the state (or not at all for none), then
    /// returns [`STATUS_OK`]; [`STATUS_DECLINED`] when it cannot. Takes
    /// no instance; called off the audio thread.
    pub import_foreign:
        Option<unsafe extern "C" fn(input: *const ForeignInput, out: *const ForeignOutput) -> Status>,
}

/// One plug-in a stand-in replaces (see `af2_plugin::StandIn`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct StandInDesc {
    /// `vst3:<32 hex>`, `vst2:<id>`, `clap:<id>` or empty.
    pub id: Str,
    pub name: Str,
    pub vendor: Str,
}

/// One of the original's parameter values (normalized 0..1).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ForeignParam {
    pub id: u32,
    pub value: f64,
}

/// The original's settings, for [`Vtable::import_foreign`]. Strings and
/// arrays are the host's, valid during the call.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ForeignInput {
    /// `size_of::<ForeignInput>()` as the host built it.
    pub size: u32,
    /// 1 when `state` holds a state (perhaps empty), 0 for none.
    pub has_state: u32,
    pub id: Str,
    pub name: Str,
    pub vendor: Str,
    pub state: *const u8,
    pub state_len: usize,
    pub params: *const ForeignParam,
    pub param_count: u32,
}

/// Where [`Vtable::import_foreign`] writes its answer.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ForeignOutput {
    pub ctx: *mut c_void,
    /// One of the stand-in's values, in the parameter's own units.
    pub param: unsafe extern "C" fn(ctx: *mut c_void, id: u32, value: f32),
    /// The stand-in's state (the host copies it).
    pub state: WriteFn,
}

/// How many bytes of [`Vtable`] come before the editor entries: the size
/// of every ABI-1 vtable built before they were added. Hosts accept any
/// vtable at least this long and treat missing entries as null.
pub const VTABLE_BASE_SIZE: usize = 12 * std::mem::size_of::<usize>();

/// [`Vtable::editor_size`]'s answer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EditorSize {
    /// The design space: every coordinate the editor draws with is in it.
    pub width: f32,
    pub height: f32,
    /// Screen points per design unit at the window's default size (the
    /// host multiplies by the user's interface scale).
    pub scale: f32,
}

/// [`EditorInput::flags`]: the pointer is over the editor.
pub const INPUT_HOVER: u32 = 1;
/// The primary button is down (and went down over the editor).
pub const INPUT_DOWN: u32 = 1 << 1;
/// The primary button went down this frame.
pub const INPUT_PRESSED: u32 = 1 << 2;
/// The primary button came up this frame.
pub const INPUT_RELEASED: u32 = 1 << 3;
/// This frame's release finished a double click.
pub const INPUT_DOUBLE_CLICKED: u32 = 1 << 4;
/// The secondary (right) button was clicked this frame.
pub const INPUT_SECONDARY_CLICKED: u32 = 1 << 5;
pub const INPUT_SHIFT: u32 = 1 << 6;
pub const INPUT_CTRL: u32 = 1 << 7;
pub const INPUT_ALT: u32 = 1 << 8;
/// Ctrl, or Cmd on a Mac.
pub const INPUT_COMMAND: u32 = 1 << 9;
/// The slot is bypassed (its power is off).
pub const INPUT_BYPASSED: u32 = 1 << 10;
/// [`EditorInput::press_x`] holds where the primary button last went down.
pub const INPUT_HAS_PRESS: u32 = 1 << 11;

/// The font of [`EditorInput::measure_text`] and of text in the display
/// list: proportional.
pub const FONT_PROPORTIONAL: u32 = 0;
/// Monospace.
pub const FONT_MONOSPACE: u32 = 1;

/// What the host tells an editor each frame. Positions and distances are
/// in the design space. Fields may be added at the end: read `size`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct EditorInput {
    /// `size_of::<EditorInput>()` as the host built it.
    pub size: u32,
    /// `INPUT_*` bits.
    pub flags: u32,
    /// The pointer (meaningful with [`INPUT_HOVER`] or [`INPUT_DOWN`]).
    pub pointer_x: f32,
    pub pointer_y: f32,
    /// Where the primary button last went down ([`INPUT_HAS_PRESS`]).
    pub press_x: f32,
    pub press_y: f32,
    /// How far the pointer moved since the last frame while the primary
    /// button is down.
    pub drag_x: f32,
    pub drag_y: f32,
    /// Wheel movement this frame, in notches (one click of a wheel is 1;
    /// up and right positive).
    pub wheel_x: f32,
    pub wheel_y: f32,
    /// Screen points per design unit now (for hairlines).
    pub scale: f32,
    /// Seconds, from a clock that only goes forward.
    pub time: f64,
    /// Every parameter's value now, in its own units, in the order of the
    /// descriptor's list.
    pub values: *const f32,
    pub value_count: u32,
    /// For `measure_text`.
    pub host: *mut c_void,
    /// The width `text` takes at `size` (design units) in font
    /// [`FONT_PROPORTIONAL`] or [`FONT_MONOSPACE`], as the host lays it
    /// out. May be null.
    pub measure_text: Option<unsafe extern "C" fn(host: *mut c_void, font: u32, size: f32, text: Str) -> f32>,
}

/// What an editor drew and did in a frame (pointers into the editor's
/// buffers, valid until the next call on it).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct EditorFrame {
    /// The display list (see `af2_plugin::editor` for its encoding).
    pub commands: *const u8,
    pub commands_len: usize,
    /// Parameter gestures, in order.
    pub edits: *const EditEvent,
    pub edit_count: u32,
    /// After a panic: its message.
    pub error: Str,
}

impl Default for EditorFrame {
    fn default() -> Self {
        EditorFrame {
            commands: std::ptr::null(),
            commands_len: 0,
            edits: std::ptr::null(),
            edit_count: 0,
            error: Str::EMPTY,
        }
    }
}

/// One step of a parameter gesture from an editor.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EditEvent {
    /// `EDIT_*`.
    pub kind: u32,
    /// The parameter (unused for [`EDIT_BYPASS`]).
    pub id: u32,
    /// [`EDIT_SET`]: the value in the parameter's own units.
    /// [`EDIT_BYPASS`]: 1 to bypass, 0 to turn on.
    pub value: f32,
}

/// [`EditEvent::kind`]: a gesture on a parameter starts (a press).
pub const EDIT_BEGIN: u32 = 0;
/// The parameter takes a value. Outside a gesture it is one undo step by
/// itself.
pub const EDIT_SET: u32 = 1;
/// The gesture ends (a release): one undo step for all of it.
pub const EDIT_END: u32 = 2;
/// Bypass the slot (or turn it back on).
pub const EDIT_BYPASS: u32 = 3;
