// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! The host side of the C ABI: a plug-in's descriptor read into owned,
//! checked data ([`Loaded`]) and safe calls into its instances
//! ([`Instance`]). AudiForm 2 uses this; other hosts and tests may too.
//!
//! Loading the library itself (and keeping it loaded while anything from
//! it lives) is the caller's job: this module starts from the entry
//! point.

use std::ffi::c_void;
use std::fmt;

use crate::abi::{self, Status};
use crate::param::{Kind, Layout, Param, Tail};

/// The most channels one call passes.
pub const MAX_CHANNELS: usize = 16;

/// A plug-in's description, owned and checked.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub category: String,
    pub kind: Kind,
    pub layout: Layout,
    pub takes_pedal: bool,
    /// It draws a panel of its own ([`Instance::create_editor`]).
    pub has_editor: bool,
    pub params: Vec<Param>,
    /// The third-party plug-ins it stands in for (empty for most).
    pub stands_in: Vec<StandsIn>,
}

/// One third-party plug-in a native one stands in for (see
/// [`crate::StandIn`]), owned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandsIn {
    /// `vst3:<32 hex>`, `vst2:<id>`, `clap:<id>` or "".
    pub id: String,
    pub name: String,
    pub vendor: String,
}

impl StandsIn {
    /// How the lists name it: "Name (Maker)", else the id.
    pub fn label(&self) -> String {
        match (self.name.is_empty(), self.vendor.is_empty()) {
            (false, false) => format!("{} ({})", self.name, self.vendor),
            (false, true) => self.name.clone(),
            _ => self.id.clone(),
        }
    }

    /// A stable key for this pair's switch: its id, else its name and
    /// maker.
    pub fn key(&self) -> String {
        if self.id.is_empty() {
            format!("name:{}/{}", self.vendor, self.name)
        } else {
            self.id.clone()
        }
    }
}

impl PluginInfo {
    pub fn is_instrument(&self) -> bool {
        self.kind == Kind::Instrument
    }

    pub fn param(&self, id: u32) -> Option<&Param> {
        self.params.iter().find(|p| p.id == id)
    }
}

/// Why a library could not be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// The entry point gave nothing.
    NoDescriptor,
    /// Built for another ABI version.
    AbiMismatch { plugin: u32, host: u32 },
    /// The descriptor is not usable; why.
    Invalid(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::NoDescriptor => write!(f, "The plug-in did not describe itself (its entry point gave nothing)."),
            LoadError::AbiMismatch { plugin, host } if plugin > host => write!(
                f,
                "Built for native plug-in ABI version {plugin}, newer than this AudiForm 2 (version {host}). Update AudiForm 2, or build the plug-in with an af2-plugin for ABI version {host}."
            ),
            LoadError::AbiMismatch { plugin, host } => write!(
                f,
                "Built for native plug-in ABI version {plugin}; this AudiForm 2 needs version {host}. Rebuild the plug-in with a current af2-plugin."
            ),
            LoadError::Invalid(why) => write!(f, "Not a usable plug-in: {why}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// A plug-in whose descriptor was read and checked: makes instances.
pub struct Loaded {
    vt: abi::Vtable,
    info: PluginInfo,
}

// SAFETY: a descriptor is immutable while its library is loaded, and the
// only instance-free call (`param_text`) may be made from any thread.
unsafe impl Send for Loaded {}
unsafe impl Sync for Loaded {}

unsafe extern "C" fn collect(ctx: *mut c_void, data: *const u8, len: usize) {
    if ctx.is_null() || data.is_null() || len == 0 {
        return;
    }
    let v = &mut *(ctx as *mut Vec<u8>);
    v.extend_from_slice(std::slice::from_raw_parts(data, len));
}

/// Reads one parameter description.
unsafe fn param_of(p: &abi::ParamDesc) -> Param {
    let choices: Vec<String> = if p.choices.is_null() || p.choice_count == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(p.choices, p.choice_count as usize)
            .iter()
            .map(|s| s.to_str().to_string())
            .collect()
    };
    let (min, max) = if p.min.is_finite() && p.max.is_finite() {
        (p.min, p.max)
    } else {
        (0.0, 1.0)
    };
    let default = if p.default.is_finite() { p.default } else { min };
    Param {
        id: p.id,
        name: p.name.to_str().to_string(),
        group: p.group.to_str().to_string(),
        unit: p.unit.to_str().to_string(),
        min,
        max,
        default: default.clamp(min.min(max), max.max(min)),
        steps: p.steps,
        choices,
        log: p.flags & abi::PARAM_LOG != 0,
        hidden: p.flags & abi::PARAM_HIDDEN != 0,
    }
}

/// Copies a plug-in's vtable, however long: one built before the editor
/// entries were added has them null. None when it is shorter than the
/// first ABI-1 vtable.
///
/// # Safety
/// `vt` must point at a vtable of the length its `size` says.
unsafe fn read_vtable(vt: *const abi::Vtable) -> Option<abi::Vtable> {
    let size = std::ptr::read(vt as *const u32) as usize;
    if size < abi::VTABLE_BASE_SIZE {
        return None;
    }
    let n = size.min(std::mem::size_of::<abi::Vtable>());
    let mut out = std::mem::MaybeUninit::<abi::Vtable>::zeroed();
    std::ptr::copy_nonoverlapping(vt as *const u8, out.as_mut_ptr() as *mut u8, n);
    // SAFETY: the first VTABLE_BASE_SIZE bytes (every required function)
    // came from the plug-in; the rest are `Option`s, None when zero.
    Some(out.assume_init())
}

impl Loaded {
    /// Calls a library's entry point and checks what it says.
    ///
    /// # Safety
    /// `entry` must be a plug-in entry point, and its library must stay
    /// loaded for as long as this and every instance it makes live.
    pub unsafe fn from_entry(entry: abi::EntryFn) -> Result<Loaded, LoadError> {
        let d = entry(abi::ABI_VERSION);
        Loaded::from_descriptor(d)
    }

    /// Checks a descriptor.
    ///
    /// # Safety
    /// As [`Loaded::from_entry`]; `d` null or a plug-in's descriptor.
    pub unsafe fn from_descriptor(d: *const abi::Descriptor) -> Result<Loaded, LoadError> {
        if d.is_null() {
            return Err(LoadError::NoDescriptor);
        }
        // The version is the first field in every ABI version.
        let version = std::ptr::read(d as *const u32);
        if version != abi::ABI_VERSION {
            return Err(LoadError::AbiMismatch {
                plugin: version,
                host: abi::ABI_VERSION,
            });
        }
        let d = &*d;
        if (d.size as usize) < std::mem::size_of::<abi::Descriptor>() {
            return Err(LoadError::Invalid("its descriptor is too short".into()));
        }
        if d.vtable.is_null() {
            return Err(LoadError::Invalid("it has no functions".into()));
        }
        let Some(vt) = read_vtable(d.vtable) else {
            return Err(LoadError::Invalid("its function table is too short".into()));
        };
        let id = d.id.to_str().trim().to_string();
        if id.is_empty() {
            return Err(LoadError::Invalid("it has no id".into()));
        }
        let params: Vec<Param> = if d.params.is_null() || d.param_count == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(d.params, d.param_count as usize)
                .iter()
                .map(|p| param_of(p))
                .collect()
        };
        let mut ids: Vec<u32> = params.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return Err(LoadError::Invalid("two parameters share an id".into()));
        }
        let mut stands_in = Vec::new();
        if let Some(f) = vt.stand_ins {
            let mut n = 0u32;
            let list = f(&mut n);
            if !list.is_null() {
                for o in std::slice::from_raw_parts(list, n.min(256) as usize) {
                    let e = StandsIn {
                        id: o.id.to_str().trim().to_string(),
                        name: o.name.to_str().trim().to_string(),
                        vendor: o.vendor.to_str().trim().to_string(),
                    };
                    if !(e.id.is_empty() && e.name.is_empty()) && !stands_in.contains(&e) {
                        stands_in.push(e);
                    }
                }
            }
        }
        let name = d.name.to_str().trim();
        let info = PluginInfo {
            name: if name.is_empty() { id.clone() } else { name.to_string() },
            id,
            vendor: d.vendor.to_str().trim().to_string(),
            version: d.version.to_str().trim().to_string(),
            category: d.category.to_str().trim().to_string(),
            kind: if d.kind == abi::KIND_INSTRUMENT {
                Kind::Instrument
            } else {
                Kind::Effect
            },
            layout: match d.layout {
                abi::LAYOUT_MONO => Layout::Mono,
                abi::LAYOUT_STEREO => Layout::Stereo,
                _ => Layout::Any,
            },
            takes_pedal: d.flags & abi::FLAG_TAKES_PEDAL != 0,
            has_editor: d.flags & abi::FLAG_HAS_EDITOR != 0
                && vt.editor_create.is_some()
                && vt.editor_destroy.is_some()
                && vt.editor_size.is_some()
                && vt.editor_draw.is_some(),
            params,
            stands_in,
        };
        Ok(Loaded { vt, info })
    }

    pub fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// A new instance (not prepared yet).
    pub fn create(&self) -> Result<Instance, String> {
        // SAFETY: the vtable is the plug-in's, checked above.
        let ptr = unsafe { (self.vt.create)() };
        if ptr.is_null() {
            return Err("The plug-in panicked while starting.".into());
        }
        Ok(Instance {
            ptr,
            vt: self.vt,
            failed: false,
            why: None,
        })
    }

    /// A stand-in: the original plug-in's settings as this plug-in's (see
    /// `af2_plugin::foreign`). None when the plug-in declined, panicked or
    /// has no such entry (an older plug-in: then it is no stand-in).
    /// Values come back in each parameter's own units, for known ids only.
    pub fn import_foreign(&self, original: &crate::foreign::Foreign<'_>) -> Option<crate::foreign::Imported> {
        let f = self.vt.import_foreign?;
        struct Out {
            params: Vec<(u32, f32)>,
            state: Option<Vec<u8>>,
        }
        unsafe extern "C" fn param(ctx: *mut c_void, id: u32, value: f32) {
            if let Some(o) = (ctx as *mut Out).as_mut() {
                o.params.push((id, value));
            }
        }
        unsafe extern "C" fn state(ctx: *mut c_void, data: *const u8, len: usize) {
            if let Some(o) = (ctx as *mut Out).as_mut() {
                let s = o.state.get_or_insert_with(Vec::new);
                if !data.is_null() && len > 0 {
                    s.extend_from_slice(std::slice::from_raw_parts(data, len));
                }
            }
        }
        let params: Vec<abi::ForeignParam> = original
            .params
            .iter()
            .map(|(&id, &value)| abi::ForeignParam { id, value })
            .collect();
        let input = abi::ForeignInput {
            size: std::mem::size_of::<abi::ForeignInput>() as u32,
            has_state: original.state.is_some() as u32,
            id: abi::Str::new(original.id),
            name: abi::Str::new(original.name),
            vendor: abi::Str::new(original.vendor),
            state: original.state.map_or(std::ptr::null(), |s| s.as_ptr()),
            state_len: original.state.map_or(0, |s| s.len()),
            params: if params.is_empty() {
                std::ptr::null()
            } else {
                params.as_ptr()
            },
            param_count: params.len() as u32,
        };
        let mut o = Out {
            params: Vec::new(),
            state: None,
        };
        let out = abi::ForeignOutput {
            ctx: &mut o as *mut Out as *mut c_void,
            param,
            state,
        };
        // SAFETY: the plug-in's own entry; every pointer lives across it.
        let r = unsafe { f(&input, &out) };
        if r != abi::STATUS_OK {
            return None;
        }
        let mut params: Vec<(u32, f32)> = Vec::new();
        for (id, v) in o.params {
            if let Some(p) = self.info.param(id) {
                if v.is_finite() {
                    params.retain(|(i, _)| *i != id);
                    params.push((id, v.clamp(p.min.min(p.max), p.max.max(p.min))));
                }
            }
        }
        Some(crate::foreign::Imported {
            params,
            state: o.state,
        })
    }

    /// Parameter `id` at `value` (own units) as the plug-in words it, or
    /// the host's wording when it leaves that to the host. Allocates.
    pub fn param_text(&self, id: u32, value: f32) -> String {
        let mut buf: Vec<u8> = Vec::new();
        // SAFETY: `param_text` takes no instance; `collect` copies.
        let r = unsafe {
            (self.vt.param_text)(id, value, &mut buf as *mut Vec<u8> as *mut c_void, collect)
        };
        if r == abi::STATUS_OK {
            if let Ok(s) = String::from_utf8(buf) {
                return s;
            }
        }
        self.info
            .param(id)
            .map_or_else(|| format!("{value}"), |p| p.text(value))
    }
}

/// One running instance. Not shared between threads at once (it is
/// `Send`, not `Sync`).
pub struct Instance {
    ptr: *mut c_void,
    vt: abi::Vtable,
    failed: bool,
    why: Option<String>,
}

// SAFETY: the ABI lets an instance move between threads; `&mut self` on
// every call keeps it to one thread at a time.
unsafe impl Send for Instance {}

impl Instance {
    fn check(&mut self, s: Status) -> bool {
        if s == abi::STATUS_OK {
            return true;
        }
        self.failed = true;
        false
    }

    /// The plug-in has failed (panicked): it is silent from now on.
    pub fn is_failed(&self) -> bool {
        self.failed
    }

    /// Why it failed: its panic's message. Allocates; call off the audio
    /// thread.
    pub fn failure(&mut self) -> Option<String> {
        if !self.failed {
            return None;
        }
        if self.why.is_none() {
            let mut buf: Vec<u8> = Vec::new();
            // SAFETY: a live instance; `collect` copies.
            unsafe { (self.vt.error)(self.ptr, &mut buf as *mut Vec<u8> as *mut c_void, collect) };
            let s = String::from_utf8_lossy(&buf).trim().to_string();
            self.why = Some(if s.is_empty() {
                "The plug-in panicked.".to_string()
            } else {
                format!("The plug-in panicked: {s}")
            });
        }
        self.why.clone()
    }

    pub fn prepare(&mut self, sample_rate: f64, max_block: usize) -> bool {
        if self.failed {
            return false;
        }
        // SAFETY: a live instance.
        let s = unsafe { (self.vt.prepare)(self.ptr, sample_rate, max_block as u32) };
        self.check(s)
    }

    pub fn reset(&mut self) -> bool {
        if self.failed {
            return false;
        }
        // SAFETY: a live instance.
        let s = unsafe { (self.vt.reset)(self.ptr) };
        self.check(s)
    }

    /// One block in place: `channels` (the same length each, at most
    /// `max_block` and [`MAX_CHANNELS`]), `events` sorted by offset.
    /// False when the plug-in has failed: the channels are then silent.
    /// Does not allocate.
    pub fn process(
        &mut self,
        channels: &mut [&mut [f32]],
        events: &[abi::Event],
        transport: &abi::Transport,
    ) -> bool {
        if self.failed {
            for c in channels.iter_mut() {
                c.fill(0.0);
            }
            return false;
        }
        let n = channels.len().min(MAX_CHANNELS);
        let frames = channels[..n].iter().map(|c| c.len()).min().unwrap_or(0);
        let mut ptrs = [std::ptr::null_mut::<f32>(); MAX_CHANNELS];
        for (p, c) in ptrs.iter_mut().zip(channels.iter_mut()) {
            *p = c.as_mut_ptr();
        }
        let data = abi::ProcessData {
            channels: ptrs.as_ptr(),
            channel_count: n as u32,
            frames: frames as u32,
            events: if events.is_empty() {
                std::ptr::null()
            } else {
                events.as_ptr()
            },
            event_count: events.len() as u32,
            transport,
        };
        // SAFETY: the pointers cover `frames` samples of distinct slices.
        let s = unsafe { (self.vt.process)(self.ptr, &data) };
        if !self.check(s) {
            for c in channels.iter_mut() {
                c.fill(0.0);
            }
            return false;
        }
        true
    }

    pub fn latency(&mut self) -> u32 {
        if self.failed {
            return 0;
        }
        // SAFETY: a live instance.
        unsafe { (self.vt.latency)(self.ptr) }
    }

    pub fn tail(&mut self) -> Tail {
        if self.failed {
            return Tail::Samples(0);
        }
        // SAFETY: a live instance.
        match unsafe { (self.vt.tail)(self.ptr) } {
            abi::TAIL_INFINITE => Tail::Infinite,
            n => Tail::Samples(n),
        }
    }

    /// The instance's settings; None when it has failed.
    pub fn save_state(&mut self) -> Option<Vec<u8>> {
        if self.failed {
            return None;
        }
        let mut buf: Vec<u8> = Vec::new();
        // SAFETY: a live instance; `collect` copies.
        let s = unsafe {
            (self.vt.save_state)(self.ptr, &mut buf as *mut Vec<u8> as *mut c_void, collect)
        };
        self.check(s).then_some(buf)
    }

    pub fn load_state(&mut self, data: &[u8]) -> bool {
        if self.failed {
            return false;
        }
        // SAFETY: a live instance; the plug-in only reads `data`.
        let s = unsafe { (self.vt.load_state)(self.ptr, data.as_ptr(), data.len()) };
        self.check(s)
    }
}

impl Instance {
    /// The plug-in's own panel, when it has one (None also when it has
    /// failed, or panicked making it). The editor is an object of its own
    /// and may outlive this instance.
    pub fn create_editor(&mut self) -> Option<Editor> {
        if self.failed {
            return None;
        }
        let (Some(create), Some(destroy), Some(size), Some(draw)) = (
            self.vt.editor_create,
            self.vt.editor_destroy,
            self.vt.editor_size,
            self.vt.editor_draw,
        ) else {
            return None;
        };
        // SAFETY: a live instance; the call catches its own panics.
        let ptr = unsafe { create(self.ptr) };
        (!ptr.is_null()).then_some(Editor {
            ptr,
            destroy,
            size,
            draw,
            failed: None,
        })
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: made by `create`, destroyed once.
        unsafe { (self.vt.destroy)(self.ptr) };
    }
}

/// A plug-in's own panel, as the host holds it. Drawn on one thread at a
/// time (it is `Send`, not `Sync`).
pub struct Editor {
    ptr: *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
    size: unsafe extern "C" fn(*mut c_void, *mut abi::EditorSize) -> Status,
    draw: unsafe extern "C" fn(*mut c_void, *const abi::EditorInput, *mut abi::EditorFrame) -> Status,
    failed: Option<String>,
}

// SAFETY: the ABI lets an editor move between threads; `&mut self` keeps
// it to one at a time.
unsafe impl Send for Editor {}

/// One frame an editor drew: its display list (decode it with
/// [`crate::editor::commands`]) and its parameter gestures.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub commands: &'a [u8],
    pub edits: &'a [abi::EditEvent],
}

impl Editor {
    /// Why it stopped (it panicked); None while it works.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    fn fail(&mut self, error: abi::Str) -> String {
        // SAFETY: the plug-in's message, valid until the next call.
        let s = unsafe { error.to_str() }.trim().to_string();
        let why = if s.is_empty() {
            "Its panel panicked.".to_string()
        } else {
            format!("Its panel panicked: {s}")
        };
        self.failed = Some(why.clone());
        why
    }

    /// The design size and preferred zoom (kept within sane bounds).
    pub fn size(&mut self) -> Result<abi::EditorSize, String> {
        if let Some(f) = &self.failed {
            return Err(f.clone());
        }
        let mut out = abi::EditorSize::default();
        // SAFETY: a live editor; the call catches its own panics.
        let s = unsafe { (self.size)(self.ptr, &mut out) };
        if s != abi::STATUS_OK {
            return Err(self.fail(abi::Str::EMPTY));
        }
        let ok = |v: f32, lo: f32, hi: f32, d: f32| {
            if v.is_finite() && v > 0.0 {
                v.clamp(lo, hi)
            } else {
                d
            }
        };
        Ok(abi::EditorSize {
            width: ok(out.width, 1.0, 100_000.0, 400.0),
            height: ok(out.height, 1.0, 100_000.0, 300.0),
            scale: ok(out.scale, 0.05, 20.0, 1.0),
        })
    }

    /// Draws one frame (`input.size` is set here). Err (why) when the
    /// editor panicked, now or before: it draws no more.
    pub fn draw(&mut self, input: &abi::EditorInput) -> Result<Frame<'_>, String> {
        if let Some(f) = &self.failed {
            return Err(f.clone());
        }
        let mut input = *input;
        input.size = std::mem::size_of::<abi::EditorInput>() as u32;
        let mut frame = abi::EditorFrame::default();
        // SAFETY: a live editor; the call catches its own panics.
        let s = unsafe { (self.draw)(self.ptr, &input, &mut frame) };
        if s != abi::STATUS_OK {
            return Err(self.fail(frame.error));
        }
        // SAFETY: the editor's buffers, valid until the next call on it
        // (which takes `&mut self`, so not while `Frame` lives).
        unsafe {
            let commands = if frame.commands.is_null() || frame.commands_len == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(frame.commands, frame.commands_len)
            };
            let edits = if frame.edits.is_null() || frame.edit_count == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(frame.edits, frame.edit_count as usize)
            };
            Ok(Frame { commands, edits })
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // SAFETY: made by `editor_create`, destroyed once.
        unsafe { (self.destroy)(self.ptr) };
    }
}

