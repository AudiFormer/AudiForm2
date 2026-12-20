// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! VST 2 plug-ins inside a host or scan process: loading the DLL, the
//! host callback, the main-thread half ([`Vst2Plugin`]: settings, window)
//! and the audio half ([`Vst2Audio`]). The binary interface itself is in
//! [`crate::vst2`].

use std::cell::{Cell, UnsafeCell};
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::com::{Edit, Edits};
use crate::protocol::{ClassInfo, Loaded, ParamInfo, Timed, MAX_BLOCK};
use crate::vst2::{self, am, eff, flags, AEffect, ERect, EventBlock, VstTimeInfo};

/// Settings blobs: a chunk the plug-in gave (`V2CK`, then the program
/// number `u32` LE, then the chunk), or its control values (`V2PM`, the
/// program, a count `u32` LE, then that many `f32` LE).
const CHUNK_MAGIC: &[u8; 4] = b"V2CK";
const PARAMS_MAGIC: &[u8; 4] = b"V2PM";
/// One program's chunk (from a `.fxp`), loaded into the program on.
const PROGRAM_CHUNK_MAGIC: &[u8; 4] = b"V2PC";
/// A Params program meaning "the one on" (a `.fxp` names none).
pub const KEEP_PROGRAM: u32 = u32::MAX;

/// How often a plug-in's "my display changed" turns into a fetch of its
/// settings by the app.
const DIRTY_EVERY: Duration = Duration::from_millis(1500);

thread_local! {
    /// The rate of the plug-in being created (its callback may ask before
    /// it has a context).
    static LOAD_RATE: Cell<f64> = const { Cell::new(48_000.0) };
    /// This thread is the audio thread.
    static IN_AUDIO: Cell<bool> = const { Cell::new(false) };
    /// The host is setting controls: the plug-in's echo of them as edits
    /// is not passed on.
    static SETTING: Cell<bool> = const { Cell::new(false) };
}

/// What the host callback needs to know about one plug-in, kept where
/// `AEffect.resvd1` points.
pub struct Ctx {
    edits: Edits,
    rate: f64,
    time: UnsafeCell<VstTimeInfo>,
    dirty: AtomicBool,
}

fn push(ctx: &Ctx, e: Edit) {
    if let Ok(mut v) = ctx.edits.lock() {
        v.push(e);
    }
}

unsafe fn copy_c(ptr: *mut c_void, text: &str, max: usize) {
    if ptr.is_null() {
        return;
    }
    let b = text.as_bytes();
    let n = b.len().min(max - 1);
    std::ptr::copy_nonoverlapping(b.as_ptr(), ptr as *mut u8, n);
    *(ptr as *mut u8).add(n) = 0;
}

/// The host callback (`audioMaster`).
unsafe extern "C" fn host_callback(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    ptr: *mut c_void,
    opt: f32,
) -> isize {
    let ctx: Option<&Ctx> = if effect.is_null() {
        None
    } else {
        ((*effect).resvd1 as *const Ctx).as_ref()
    };
    match opcode {
        am::VERSION => vst2::HOST_VERSION,
        am::CURRENT_ID => 0,
        am::AUTOMATE => {
            if let Some(c) = ctx {
                if !SETTING.with(Cell::get) {
                    push(c, Edit::Param(index.max(0) as u32, f64::from(opt)));
                }
            }
            0
        }
        am::BEGIN_EDIT => {
            if let Some(c) = ctx {
                push(c, Edit::Begin(index.max(0) as u32));
            }
            1
        }
        am::END_EDIT => {
            if let Some(c) = ctx {
                push(c, Edit::End(index.max(0) as u32));
            }
            1
        }
        am::IDLE => 0,
        am::WANT_MIDI => 1,
        am::NEED_IDLE => 1,
        am::GET_TIME => match ctx {
            Some(c) => c.time.get() as isize,
            None => 0,
        },
        am::PROCESS_EVENTS => 0,
        am::IO_CHANGED => {
            if let Some(c) = ctx {
                push(c, Edit::Latency);
            }
            1
        }
        am::SIZE_WINDOW => {
            if let Some(c) = ctx {
                push(c, Edit::Resize(index, value as i32));
            }
            1
        }
        am::GET_SAMPLE_RATE => ctx.map_or_else(|| LOAD_RATE.with(Cell::get), |c| c.rate) as isize,
        am::GET_BLOCK_SIZE => MAX_BLOCK as isize,
        am::GET_INPUT_LATENCY | am::GET_OUTPUT_LATENCY => 0,
        am::WILL_REPLACE_OR_ACCUMULATE => 1,
        // 1: the user interface thread; 2: the audio thread.
        am::GET_CURRENT_PROCESS_LEVEL => {
            if IN_AUDIO.with(Cell::get) {
                2
            } else {
                1
            }
        }
        // Off: AudiForm writes automation from the edits itself.
        am::GET_AUTOMATION_STATE => 1,
        am::GET_VENDOR_STRING => {
            copy_c(ptr, "AudiForm", 64);
            1
        }
        am::GET_PRODUCT_STRING => {
            copy_c(ptr, "AudiForm 2", 64);
            1
        }
        am::GET_VENDOR_VERSION => 2200,
        am::GET_LANGUAGE => 1,
        am::CAN_DO => {
            if ptr.is_null() {
                return 0;
            }
            let what = std::ffi::CStr::from_ptr(ptr as *const std::ffi::c_char).to_string_lossy();
            match what.as_ref() {
                "sendVstEvents" | "sendVstMidiEvent" | "sendVstTimeInfo" | "sizeWindow"
                | "startStopProcess" | "supplyIdle" => 1,
                _ => 0,
            }
        }
        am::UPDATE_DISPLAY => {
            if let Some(c) = ctx {
                c.dirty.store(true, Ordering::Relaxed);
            }
            1
        }
        am::GET_DIRECTORY => 0,
        _ => 0,
    }
}

/// One loaded VST 2 plug-in object, shared by its two halves. Dropping
/// the last copy switches it off and closes it; the DLL is never
/// unloaded (plug-ins leave threads behind).
pub struct Effect {
    ptr: *mut AEffect,
    ctx: Box<Ctx>,
}

// The plug-in object is used from the host's main and audio threads, as
// VST 2 plug-ins are written to be.
unsafe impl Send for Effect {}
unsafe impl Sync for Effect {}

impl Effect {
    fn dispatch(&self, op: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32) -> isize {
        unsafe {
            match (*self.ptr).dispatcher {
                Some(d) => d(self.ptr, op, index, value, ptr, opt),
                None => 0,
            }
        }
    }

    fn fx(&self) -> &AEffect {
        unsafe { &*self.ptr }
    }

    pub fn flags(&self) -> i32 {
        self.fx().flags
    }

    pub fn num_params(&self) -> i32 {
        self.fx().num_params.max(0)
    }

    pub fn get_param(&self, i: i32) -> f32 {
        match self.fx().get_parameter {
            Some(g) if i >= 0 && i < self.num_params() => unsafe { g(self.ptr, i) },
            _ => 0.0,
        }
    }

    pub fn set_param(&self, i: i32, v: f32) {
        if let Some(s) = self.fx().set_parameter {
            if i >= 0 && i < self.num_params() {
                SETTING.with(|f| f.set(true));
                unsafe { s(self.ptr, i, v.clamp(0.0, 1.0)) };
                SETTING.with(|f| f.set(false));
            }
        }
    }

    fn text(&self, op: i32, index: i32) -> String {
        let mut buf = [0u8; 256];
        self.dispatch(op, index, 0, buf.as_mut_ptr().cast(), 0.0);
        vst2::c_text(&buf)
    }

    pub fn can_do(&self, what: &str) -> bool {
        let c = std::ffi::CString::new(what).unwrap_or_default();
        self.dispatch(eff::CAN_DO, 0, 0, c.as_ptr() as *mut c_void, 0.0) > 0
    }

    /// The editor's size, when it says.
    pub fn editor_size(&self) -> Option<(i32, i32)> {
        let mut r: *mut ERect = std::ptr::null_mut();
        self.dispatch(
            eff::EDIT_GET_RECT,
            0,
            0,
            (&mut r as *mut *mut ERect).cast(),
            0.0,
        );
        if r.is_null() {
            return None;
        }
        let r = unsafe { *r };
        let (w, h) = (
            i32::from(r.right) - i32::from(r.left),
            i32::from(r.bottom) - i32::from(r.top),
        );
        (w > 0 && h > 0).then_some((w, h))
    }

    fn resume(&self) {
        self.dispatch(eff::MAINS_CHANGED, 0, 1, std::ptr::null_mut(), 0.0);
        self.dispatch(eff::START_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
    }

    fn suspend(&self) {
        self.dispatch(eff::STOP_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
        self.dispatch(eff::MAINS_CHANGED, 0, 0, std::ptr::null_mut(), 0.0);
    }

    /// Loads plug-in DLL `path` and opens it at `rate` (not yet switched
    /// on).
    pub fn open(path: &Path, rate: f64, edits: Edits) -> Result<Arc<Effect>, String> {
        let main = entry(path)?;
        LOAD_RATE.with(|r| r.set(rate));
        // SAFETY: calling the plug-in's entry point with our callback is
        // what a host does; it runs in a process of its own.
        let ptr = unsafe { main(host_callback) };
        if ptr.is_null() {
            return Err("It refused to start.".into());
        }
        if unsafe { (*ptr).magic } != vst2::MAGIC {
            return Err("It is not a VST 2 plug-in (its object is damaged).".into());
        }
        let ctx = Box::new(Ctx {
            edits,
            rate,
            time: UnsafeCell::new(VstTimeInfo::default()),
            dirty: AtomicBool::new(false),
        });
        unsafe { (*ptr).resvd1 = &*ctx as *const Ctx as isize };
        let e = Effect { ptr, ctx };
        e.dispatch(eff::OPEN, 0, 0, std::ptr::null_mut(), 0.0);
        e.dispatch(
            eff::SET_SAMPLE_RATE,
            0,
            0,
            std::ptr::null_mut(),
            rate as f32,
        );
        e.dispatch(
            eff::SET_BLOCK_SIZE,
            0,
            MAX_BLOCK as isize,
            std::ptr::null_mut(),
            0.0,
        );
        Ok(Arc::new(e))
    }

    pub fn name(&self, path: &Path) -> String {
        let mut n = self.text(eff::GET_EFFECT_NAME, 0);
        if n.is_empty() {
            n = self.text(eff::GET_PRODUCT_STRING, 0);
        }
        if n.is_empty() {
            n = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        n
    }

    /// What a scan records: the class info, read in full.
    pub fn class_info(&self, path: &Path) -> ClassInfo {
        let name = self.name(path);
        let vendor = self.text(eff::GET_VENDOR_STRING, 0);
        let v = self.dispatch(eff::GET_VENDOR_VERSION, 0, 0, std::ptr::null_mut(), 0.0);
        // Makers write it many ways (1200, 0x010200, 2); shown as given.
        let version = if v > 0 { v.to_string() } else { String::new() };
        let cat = self.dispatch(eff::GET_PLUG_CATEGORY, 0, 0, std::ptr::null_mut(), 0.0);
        let synth = self.flags() & flags::IS_SYNTH != 0;
        let sub = vst2::sub_categories(cat, synth, &name);
        let info = self.loaded_info();
        ClassInfo {
            cid: vst2::cid_for(self.fx().unique_id, &name),
            name,
            vendor,
            version,
            instrument: crate::protocol::named_instrument(&sub),
            sub_categories: sub,
            params: info.params,
            latency: info.latency,
            has_editor: info.has_editor,
            sidechain: false,
            note: None,
            format: "VST2".into(),
            ara: false,
        }
    }

    fn is_instrument(&self) -> bool {
        self.flags() & flags::IS_SYNTH != 0
            || self.dispatch(eff::GET_PLUG_CATEGORY, 0, 0, std::ptr::null_mut(), 0.0)
                == vst2::category::SYNTH
    }

    fn params(&self) -> Vec<ParamInfo> {
        (0..self.num_params())
            .map(|i| {
                let mut title = self.text(eff::GET_PARAM_NAME, i);
                if title.is_empty() {
                    title = format!("Control {}", i + 1);
                }
                ParamInfo {
                    id: i as u32,
                    title,
                    units: self.text(eff::GET_PARAM_LABEL, i),
                    steps: 0,
                    default: f64::from(self.get_param(i)),
                    hidden: false,
                    module: String::new(),
                }
            })
            .collect()
    }

    fn loaded_info(&self) -> Loaded {
        let params = self.params();
        let values = params
            .iter()
            .map(|p| (p.id, f64::from(self.get_param(p.id as i32))))
            .collect();
        let instrument = self.is_instrument();
        let events =
            instrument || self.can_do("receiveVstMidiEvent") || self.can_do("receiveVstEvents");
        let tail = self.dispatch(eff::GET_TAIL_SIZE, 0, 0, std::ptr::null_mut(), 0.0);
        Loaded {
            ara: false,
            latency: self.fx().initial_delay.max(0) as u32,
            keyed_latency: None,
            tail: tail.clamp(0, u32::MAX as isize) as u32,
            params,
            has_editor: self.flags() & flags::HAS_EDITOR != 0,
            sidechain: false,
            instrument,
            values,
            events,
            // Every MIDI controller goes to the plug-in as MIDI.
            controllers: if events {
                (0..130).collect()
            } else {
                Vec::new()
            },
            texts: false,
        }
    }

    /// The settings blob.
    pub fn state(&self) -> Vec<u8> {
        let program = self.dispatch(eff::GET_PROGRAM, 0, 0, std::ptr::null_mut(), 0.0) as u32;
        if self.flags() & flags::PROGRAM_CHUNKS != 0 {
            let mut p: *mut c_void = std::ptr::null_mut();
            let n = self.dispatch(
                eff::GET_CHUNK,
                0,
                0,
                (&mut p as *mut *mut c_void).cast(),
                0.0,
            );
            if n > 0 && !p.is_null() {
                let chunk = unsafe { std::slice::from_raw_parts(p as *const u8, n as usize) };
                let mut out = Vec::with_capacity(8 + chunk.len());
                out.extend_from_slice(CHUNK_MAGIC);
                out.extend_from_slice(&program.to_le_bytes());
                out.extend_from_slice(chunk);
                return out;
            }
        }
        let n = self.num_params();
        let mut out = Vec::with_capacity(12 + n as usize * 4);
        out.extend_from_slice(PARAMS_MAGIC);
        out.extend_from_slice(&program.to_le_bytes());
        out.extend_from_slice(&(n as u32).to_le_bytes());
        for i in 0..n {
            out.extend_from_slice(&self.get_param(i).to_le_bytes());
        }
        out
    }

    pub fn set_state(&self, blob: &[u8]) -> Result<(), String> {
        match parse_state(blob).ok_or("The settings are damaged.")? {
            State::Chunk { program, chunk } => {
                if self.flags() & flags::PROGRAM_CHUNKS == 0 {
                    return Err("It does not take its settings as a whole (no chunks).".into());
                }
                self.dispatch(
                    eff::SET_PROGRAM,
                    0,
                    program as isize,
                    std::ptr::null_mut(),
                    0.0,
                );
                self.dispatch(
                    eff::SET_CHUNK,
                    0,
                    chunk.len() as isize,
                    chunk.as_ptr() as *mut c_void,
                    0.0,
                );
            }
            State::ProgramChunk { chunk } => {
                if self.flags() & flags::PROGRAM_CHUNKS == 0 {
                    return Err("It does not take its settings as a whole (no chunks).".into());
                }
                // Index 1: one program's chunk, not the bank's.
                self.dispatch(
                    eff::SET_CHUNK,
                    1,
                    chunk.len() as isize,
                    chunk.as_ptr() as *mut c_void,
                    0.0,
                );
            }
            State::Params { program, values } => {
                if program != KEEP_PROGRAM
                    && self.dispatch(eff::GET_PROGRAM, 0, 0, std::ptr::null_mut(), 0.0)
                        != program as isize
                {
                    self.dispatch(
                        eff::SET_PROGRAM,
                        0,
                        program as isize,
                        std::ptr::null_mut(),
                        0.0,
                    );
                }
                // Only the controls that differ: setting every one of a
                // plug-in's thousands (Arturia's) to the value it already
                // has left it silent until its window was opened.
                for (i, v) in values.into_iter().enumerate() {
                    if (self.get_param(i as i32) - v).abs() > 1e-6 {
                        self.set_param(i as i32, v);
                    }
                }
            }
        }
        Ok(())
    }
}

impl Drop for Effect {
    fn drop(&mut self) {
        self.dispatch(eff::CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
        // The context goes with self; the plug-in is closed by now.
        let _ = &self.ctx;
    }
}

/// A settings blob, read.
#[derive(Debug, PartialEq)]
pub enum State<'a> {
    Chunk { program: u32, chunk: &'a [u8] },
    Params { program: u32, values: Vec<f32> },
    ProgramChunk { chunk: &'a [u8] },
}

/// Reads a settings blob from [`Effect::state`]. Anything else is taken
/// as a bare chunk (from another host).
pub fn parse_state(blob: &[u8]) -> Option<State<'_>> {
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(blob.get(at..at + 4)?.try_into().ok()?))
    };
    match blob.get(..4) {
        Some(m) if m == CHUNK_MAGIC => Some(State::Chunk {
            program: u32_at(4)?,
            chunk: blob.get(8..)?,
        }),
        Some(m) if m == PROGRAM_CHUNK_MAGIC => Some(State::ProgramChunk {
            chunk: blob.get(4..)?,
        }),
        Some(m) if m == PARAMS_MAGIC => {
            let program = u32_at(4)?;
            let n = u32_at(8)? as usize;
            let raw = blob.get(12..12 + n.checked_mul(4)?)?;
            Some(State::Params {
                program,
                values: raw
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| f32::from_le_bytes(*c))
                    .collect(),
            })
        }
        _ if blob.is_empty() => None,
        _ => Some(State::Chunk {
            program: 0,
            chunk: blob,
        }),
    }
}

#[cfg(windows)]
fn entry(path: &Path) -> Result<vst2::MainFn, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };
    if !path.is_file() {
        return Err(format!("Its file was not found ({}).", path.display()));
    }
    vst2::probe_dll(path)?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: loading a library runs its initialisers; that is what a
    // host does, and it happens in a process of its own.
    let lib = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    };
    if lib.is_null() {
        let err = std::io::Error::last_os_error();
        return Err(format!("Its library could not be loaded: {err}"));
    }
    unsafe {
        let f = GetProcAddress(lib, c"VSTPluginMain".as_ptr().cast())
            .or_else(|| GetProcAddress(lib, c"main".as_ptr().cast()))
            .or_else(|| GetProcAddress(lib, c"MAIN".as_ptr().cast()))
            .ok_or("It is not a VST 2 plug-in (no VSTPluginMain).")?;
        Ok(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            vst2::MainFn,
        >(f))
    }
}

#[cfg(not(windows))]
fn entry(_path: &Path) -> Result<vst2::MainFn, String> {
    Err("VST 2 plug-ins are hosted on Windows for now.".into())
}

// ---- The two halves --------------------------------------------------------

/// The main-thread half.
pub struct Vst2Plugin {
    pub effect: Arc<Effect>,
    pub window: Option<super::editor::Window>,
    pub edits: Edits,
    last_dirty: Mutex<Option<Instant>>,
}

/// The audio-thread half.
pub struct Vst2Audio {
    effect: Arc<Effect>,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    in_ptrs: Vec<*const f32>,
    out_ptrs: Vec<*mut f32>,
    events: Box<EventBlock>,
    takes_events: bool,
    rate: f64,
    time: i64,
}

unsafe impl Send for Vst2Audio {}

impl Vst2Plugin {
    /// Loads, sets up and switches on the plug-in in DLL `path`.
    pub fn load(
        path: &Path,
        rate: f64,
        state: Option<&[u8]>,
        params: &[(u32, f64)],
        stage: &dyn Fn(&str),
    ) -> Result<(Vst2Plugin, Vst2Audio, Loaded), String> {
        let edits: Edits = Arc::new(Mutex::new(Vec::new()));
        stage("creating it");
        let effect = Effect::open(path, rate, edits.clone())?;
        if effect.dispatch(eff::GET_PLUG_CATEGORY, 0, 0, std::ptr::null_mut(), 0.0)
            == vst2::category::SHELL
        {
            return Err("It holds several plug-ins in one file (a shell), which AudiForm 2 does not open yet.".into());
        }
        stage("reading its settings");
        if let Some(blob) = state {
            let _ = effect.set_state(blob);
        }
        for &(id, v) in params {
            effect.set_param(id as i32, v as f32);
        }
        stage("switching it on");
        effect.resume();
        stage("reading its controls");
        let info = effect.loaded_info();
        let fx = effect.fx();
        let n_in = fx.num_inputs.clamp(0, 64) as usize;
        let n_out = fx.num_outputs.clamp(0, 64) as usize;
        let mut audio = Vst2Audio {
            effect: effect.clone(),
            ins: vec![vec![0.0; MAX_BLOCK]; n_in],
            outs: vec![vec![0.0; MAX_BLOCK]; n_out],
            in_ptrs: Vec::new(),
            out_ptrs: Vec::new(),
            events: EventBlock::new(),
            takes_events: info.events,
            rate,
            time: 0,
        };
        audio.in_ptrs = audio.ins.iter().map(|c| c.as_ptr()).collect();
        audio.out_ptrs = audio.outs.iter_mut().map(|c| c.as_mut_ptr()).collect();
        let plugin = Vst2Plugin {
            effect,
            window: None,
            edits,
            last_dirty: Mutex::new(None),
        };
        Ok((plugin, audio, info))
    }

    pub fn latency(&self) -> u32 {
        self.effect.fx().initial_delay.max(0) as u32
    }

    pub fn state(&self) -> Result<Vec<u8>, String> {
        Ok(self.effect.state())
    }

    pub fn set_state(&self, blob: &[u8]) -> Result<(), String> {
        self.effect.set_state(blob)
    }

    /// Its maker and name (for its preset folder).
    pub fn who(&self, path: &Path) -> (String, String) {
        (
            self.effect.text(eff::GET_VENDOR_STRING, 0),
            self.effect.name(path),
        )
    }

    pub fn set_params(&self, changes: &[(u32, f64)]) {
        for &(id, v) in changes {
            self.effect.set_param(id as i32, v as f32);
        }
    }

    /// What the plug-in did since last time. Window size requests are
    /// handled here; "the display changed" becomes [`Edit::Dirty`] at
    /// most every [`DIRTY_EVERY`].
    pub fn take_edits(&self) -> Vec<Edit> {
        let mut v = self
            .edits
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default();
        v.retain(|e| match *e {
            Edit::Resize(w, h) => {
                #[cfg(windows)]
                if let Some(win) = &self.window {
                    win.resize(w, h);
                }
                #[cfg(not(windows))]
                let _ = (w, h);
                false
            }
            _ => true,
        });
        if self.effect.ctx.dirty.load(Ordering::Relaxed) {
            let mut last = self.last_dirty.lock().unwrap();
            if last.is_none_or(|t| t.elapsed() >= DIRTY_EVERY) {
                self.effect.ctx.dirty.store(false, Ordering::Relaxed);
                *last = Some(Instant::now());
                v.push(Edit::Dirty);
            }
        }
        v
    }

    /// Gives the plug-in's window its time (many VST 2 editors redraw
    /// only then).
    pub fn idle(&self) {
        #[cfg(windows)]
        if let Some(w) = self.window.as_ref().filter(|w| w.visible()) {
            self.effect
                .dispatch(eff::EDIT_IDLE, 0, 0, std::ptr::null_mut(), 0.0);
            w.follow_plugin();
        }
    }

    #[cfg(windows)]
    pub fn open_editor(
        &self,
        title: &str,
        owner: u64,
        bypassed: bool,
    ) -> Result<super::editor::Window, String> {
        if self.effect.flags() & flags::HAS_EDITOR == 0 {
            return Err("This plug-in has no window of its own.".into());
        }
        struct View(Arc<Effect>);
        impl super::editor::View for View {
            unsafe fn on_size(&self, _w: i32, _h: i32) {}
            // Keys reach the plug-in's own window from Windows directly;
            // none are passed on through the dispatcher.
            unsafe fn key(&self, _down: bool, _ch: u16, _code: i16, _mods: i16) -> bool {
                false
            }
            unsafe fn removed(&self) {
                self.0
                    .dispatch(eff::EDIT_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
            }
        }
        let size = self.effect.editor_size().unwrap_or((400, 300));
        let fx = self.effect.clone();
        super::editor::Window::open_with(
            Box::new(View(self.effect.clone())),
            size,
            false,
            title,
            owner,
            bypassed,
            self.edits.clone(),
            &mut |hwnd| {
                // What it answers varies by plug-in; its size after is
                // what counts.
                fx.dispatch(eff::EDIT_OPEN, 0, 0, hwnd as *mut c_void, 0.0);
                Some(fx.editor_size().unwrap_or(size))
            },
        )
    }
}

impl Drop for Vst2Plugin {
    fn drop(&mut self) {
        // The window closes the editor first.
        self.window = None;
    }
}

impl Vst2Audio {
    /// Clears tails and held notes: switched off and on.
    pub fn reset(&mut self) {
        self.effect.suspend();
        self.effect.resume();
    }

    /// Runs `input` (interleaved stereo) through the plug-in into `out`,
    /// with `changes` to its controls and note `events`. Returns false
    /// when it did not run (the input passes).
    pub fn process(
        &mut self,
        input: &[f32],
        changes: &[(u32, f64)],
        events: &[Timed],
        out: &mut [f32],
    ) -> bool {
        IN_AUDIO.with(|f| f.set(true));
        let frames = input.len() / 2;
        out[..frames * 2].copy_from_slice(&input[..frames * 2]);
        for &(id, v) in changes {
            self.effect.set_param(id as i32, v as f32);
        }
        let fx = self.effect.fx();
        // Replacing when it says it can; otherwise the old accumulating
        // call, into outputs cleared first, comes to the same.
        let replacing = if fx.flags & flags::CAN_REPLACING != 0 {
            fx.process_replacing
        } else {
            None
        };
        let Some(run) = replacing.or(fx.process).or(fx.process_replacing) else {
            return false;
        };
        if self.outs.is_empty() {
            return false;
        }
        let mut at = 0;
        while at < frames {
            let n = (frames - at).min(MAX_BLOCK);
            if self.takes_events {
                self.events.fill(events, at, n);
                if !self.events.is_empty() {
                    self.effect
                        .dispatch(eff::PROCESS_EVENTS, 0, 0, self.events.as_ptr(), 0.0);
                }
            }
            let inp = &input[at * 2..(at + n) * 2];
            match self.ins.len() {
                0 => {}
                1 => {
                    for i in 0..n {
                        self.ins[0][i] = (inp[i * 2] + inp[i * 2 + 1]) * 0.5;
                    }
                }
                _ => {
                    for i in 0..n {
                        self.ins[0][i] = inp[i * 2];
                        self.ins[1][i] = inp[i * 2 + 1];
                    }
                    for c in &mut self.ins[2..] {
                        c[..n].fill(0.0);
                    }
                }
            }
            for c in &mut self.outs {
                c[..n].fill(0.0);
            }
            self.fill_time();
            unsafe {
                run(
                    self.effect.ptr,
                    self.in_ptrs.as_ptr(),
                    self.out_ptrs.as_ptr(),
                    n as i32,
                )
            };
            self.time += n as i64;
            // Stereo from the first two outputs (a drum plug-in's other
            // outputs are its separate pieces, mixed into the first pair
            // by default); a mono plug-in on both sides.
            let o = &mut out[at * 2..(at + n) * 2];
            if self.outs.len() == 1 {
                for i in 0..n {
                    o[i * 2] = self.outs[0][i];
                    o[i * 2 + 1] = self.outs[0][i];
                }
            } else {
                for i in 0..n {
                    o[i * 2] = self.outs[0][i];
                    o[i * 2 + 1] = self.outs[1][i];
                }
            }
            at += n;
        }
        true
    }

    fn fill_time(&mut self) {
        // Only this thread writes it; plug-ins read it while processing.
        let t = unsafe { &mut *self.effect.ctx.time.get() };
        let secs = self.time as f64 / self.rate;
        let ppq = secs * 2.0; // 120 beats a minute
        *t = VstTimeInfo {
            sample_pos: self.time as f64,
            sample_rate: self.rate,
            nano_seconds: secs * 1e9,
            ppq_pos: ppq,
            tempo: 120.0,
            bar_start_pos: (ppq / 4.0).floor() * 4.0,
            time_sig_numerator: 4,
            time_sig_denominator: 4,
            flags: vst2::time::TRANSPORT_PLAYING
                | vst2::time::PPQ_POS_VALID
                | vst2::time::TEMPO_VALID
                | vst2::time::BARS_VALID
                | vst2::time::TIME_SIG_VALID,
            ..Default::default()
        };
    }
}

impl Drop for Vst2Audio {
    fn drop(&mut self) {
        self.effect.suspend();
    }
}

/// The scan of one VST 2 DLL (see [`super::scan`]).
pub fn scan(path: &Path, say: &dyn Fn(&crate::protocol::ScanLine), stage: &dyn Fn(&str)) {
    use crate::protocol::ScanLine;
    stage("loading its file");
    let edits: Edits = Arc::new(Mutex::new(Vec::new()));
    let effect = match Effect::open(path, 48_000.0, edits) {
        Ok(e) => e,
        Err(message) => {
            say(&ScanLine::Error { message });
            return;
        }
    };
    if effect.dispatch(eff::GET_PLUG_CATEGORY, 0, 0, std::ptr::null_mut(), 0.0)
        == vst2::category::SHELL
    {
        say(&ScanLine::Error {
            message: "It holds several plug-ins in one file (a shell), which AudiForm 2 does not open yet.".into(),
        });
        std::mem::forget(effect);
        return;
    }
    stage("reading it");
    let name = effect.name(path);
    let named = ClassInfo {
        cid: vst2::cid_for(effect.fx().unique_id, &name),
        name,
        format: "VST2".into(),
        ..Default::default()
    };
    say(&ScanLine::Found {
        classes: vec![named],
    });
    stage("switching it on");
    effect.resume();
    stage("reading its controls");
    let class = effect.class_info(path);
    say(&ScanLine::Read { class });
    // Never closed: closing some plug-ins before the process ends crashes
    // in them.
    std::mem::forget(effect);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_blobs_read_back() {
        let mut chunk = CHUNK_MAGIC.to_vec();
        chunk.extend_from_slice(&3u32.to_le_bytes());
        chunk.extend_from_slice(b"opaque");
        assert_eq!(
            parse_state(&chunk),
            Some(State::Chunk {
                program: 3,
                chunk: b"opaque"
            })
        );
        let mut p = PARAMS_MAGIC.to_vec();
        p.extend_from_slice(&1u32.to_le_bytes());
        p.extend_from_slice(&2u32.to_le_bytes());
        p.extend_from_slice(&0.25f32.to_le_bytes());
        p.extend_from_slice(&1.0f32.to_le_bytes());
        assert_eq!(
            parse_state(&p),
            Some(State::Params {
                program: 1,
                values: vec![0.25, 1.0]
            })
        );
        // Cut short: refused, not read past the end.
        assert_eq!(parse_state(&p[..15]), None);
        // From another host: a bare chunk.
        assert_eq!(
            parse_state(b"xyz"),
            Some(State::Chunk {
                program: 0,
                chunk: b"xyz"
            })
        );
        assert_eq!(parse_state(b""), None);
    }
}
