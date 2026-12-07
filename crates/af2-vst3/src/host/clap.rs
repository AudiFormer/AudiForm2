// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! CLAP plug-ins inside a host or scan process, on the `clap-sys`
//! bindings of the CLAP headers.
//!
//! Threads, as CLAP asks: everything marked main-thread (creating,
//! activating, settings, values as text, the window, timers, callbacks)
//! runs on the host's main thread; `process`, `reset`, `start_processing`,
//! `stop_processing` and (while active) `params.flush` run in the audio
//! role. That role is held by the process's stdin thread while audio
//! flows, and by a small helper thread per plug-in for the plug-in's own
//! flush requests and for stopping before a restart; one lock per plug-in
//! makes sure only one of them is ever in the plug-in at a time.
//!
//! Values cross the pipe normalized (0..1), as for VST3; the plug-in's own
//! ranges are applied here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicPtr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::{Thread, ThreadId};
use std::time::{Duration, Instant};

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::*;
use clap_sys::ext::audio_ports::*;
use clap_sys::ext::gui::*;
use clap_sys::ext::latency::*;
use clap_sys::ext::log::*;
use clap_sys::ext::note_ports::*;
use clap_sys::ext::params::*;
#[cfg(target_os = "linux")]
use clap_sys::ext::posix_fd_support::*;
use clap_sys::ext::state::*;
use clap_sys::ext::tail::*;
use clap_sys::ext::thread_check::*;
use clap_sys::ext::timer_support::*;
use clap_sys::factory::plugin_factory::*;
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::*;
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::{clap_version_is_compatible, CLAP_VERSION};

use super::com::{Edit, Edits};
use crate::protocol::{ClassInfo, Loaded, NoteEvent, ParamInfo, ScanLine, Timed, MAX_BLOCK};

/// The kind of window plug-ins are asked to open in: a Win32 window, or
/// an X11 one on Linux.
#[cfg(not(target_os = "linux"))]
const WINDOW_API: &CStr = CLAP_WINDOW_API_WIN32;
#[cfg(target_os = "linux")]
const WINDOW_API: &CStr = CLAP_WINDOW_API_X11;

/// "The settings changed" goes to the app at most this often.
const DIRTY_EVERY: Duration = Duration::from_millis(1500);
/// Longest wait for the audio role to stop processing before a restart.
const STOP_WAIT: Duration = Duration::from_secs(2);

// ---- Threads -----------------------------------------------------------------

static MAIN: OnceLock<ThreadId> = OnceLock::new();

thread_local! {
    static IN_AUDIO: Cell<bool> = const { Cell::new(false) };
}

fn mark_main() {
    let _ = MAIN.get_or_init(|| std::thread::current().id());
}

fn is_main() -> bool {
    MAIN.get() == Some(&std::thread::current().id())
}

/// Holds the audio role on this thread while alive.
struct AudioRole(bool);

impl AudioRole {
    fn enter() -> AudioRole {
        AudioRole(IN_AUDIO.with(|f| f.replace(true)))
    }
}

impl Drop for AudioRole {
    fn drop(&mut self) {
        IN_AUDIO.with(|f| f.set(self.0));
    }
}

// ---- Strings -----------------------------------------------------------------

unsafe fn cs(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    CStr::from_ptr(p).to_string_lossy().trim().to_string()
}

fn arr(b: &[c_char]) -> String {
    let bytes: Vec<u8> = b
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

// ---- Libraries -----------------------------------------------------------------

/// A loaded `.clap` and its plug-in factory. Never unloaded: the process
/// ends instead (closing some libraries before then crashes in them).
pub struct Library {
    factory: *const clap_plugin_factory,
}

unsafe impl Send for Library {}
unsafe impl Sync for Library {}

/// One plug-in a `.clap` offers.
#[derive(Debug, Clone)]
pub struct Desc {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub features: Vec<String>,
}

impl Desc {
    pub fn cid(&self) -> String {
        crate::clap::cid_for(&self.id)
    }

    /// What a scan records before the plug-in is started.
    pub fn class(&self) -> ClassInfo {
        let sub = crate::clap::sub_categories(&self.features);
        ClassInfo {
            cid: self.cid(),
            name: if self.name.is_empty() {
                self.id.clone()
            } else {
                self.name.clone()
            },
            vendor: self.vendor.clone(),
            version: self.version.clone(),
            instrument: crate::protocol::named_instrument(&sub),
            sub_categories: sub,
            format: crate::clap::FORMAT.into(),
            ..Default::default()
        }
    }
}

unsafe fn read_desc(d: *const clap_plugin_descriptor) -> Option<Desc> {
    let d = d.as_ref()?;
    if !clap_version_is_compatible(d.clap_version) || d.id.is_null() {
        return None;
    }
    let mut features = Vec::new();
    if !d.features.is_null() {
        let mut k = 0;
        while k < 256 {
            let f = *d.features.add(k);
            if f.is_null() {
                break;
            }
            features.push(cs(f));
            k += 1;
        }
    }
    Some(Desc {
        id: cs(d.id),
        name: cs(d.name),
        vendor: cs(d.vendor),
        version: cs(d.version),
        features,
    })
}

impl Library {
    /// The library at `path`, loaded once per process.
    pub fn open(path: &Path) -> Result<Arc<Library>, String> {
        static LIBS: OnceLock<Mutex<HashMap<PathBuf, Arc<Library>>>> = OnceLock::new();
        let libs = LIBS.get_or_init(Default::default);
        if let Some(l) = libs.lock().unwrap().get(path) {
            return Ok(l.clone());
        }
        let l = Arc::new(Self::load(path)?);
        libs.lock().unwrap().insert(path.to_path_buf(), l.clone());
        Ok(l)
    }

    #[cfg(windows)]
    fn load(path: &Path) -> Result<Library, String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::LibraryLoader::{
            GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        };
        if !path.is_file() {
            return Err(format!("Its file was not found ({}).", path.display()));
        }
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
            let sym = GetProcAddress(lib, c"clap_entry".as_ptr().cast())
                .ok_or("It is not a CLAP plug-in (no clap_entry).")?;
            // `clap_entry` is a structure, not a function.
            let entry = (sym as usize as *const clap_plugin_entry)
                .as_ref()
                .ok_or("It is not a CLAP plug-in (no clap_entry).")?;
            if !clap_version_is_compatible(entry.clap_version) {
                return Err("It is made for a CLAP version AudiForm 2 does not know.".into());
            }
            let p = CString::new(path.to_string_lossy().into_owned()).unwrap_or_default();
            if let Some(init) = entry.init {
                if !init(p.as_ptr()) {
                    return Err("It refused to start (its entry would not initialise).".into());
                }
            }
            let factory = entry
                .get_factory
                .map_or(std::ptr::null(), |g| g(CLAP_PLUGIN_FACTORY_ID.as_ptr()))
                as *const clap_plugin_factory;
            if factory.is_null() {
                return Err("It gave no plug-in factory.".into());
            }
            Ok(Library { factory })
        }
    }

    #[cfg(target_os = "linux")]
    fn load(path: &Path) -> Result<Library, String> {
        if !path.is_file() {
            return Err(format!("Its file was not found ({}).", path.display()));
        }
        crate::elf::probe_library(path)?;
        let lib = super::dylib::Lib::open(path)?;
        // Never closed (see `Library`): the entry's `deinit` is not called.
        unsafe {
            let sym = lib
                .sym(c"clap_entry")
                .ok_or("It is not a CLAP plug-in (no clap_entry).")?;
            // `clap_entry` is a structure, not a function.
            let entry = (sym as *const clap_plugin_entry)
                .as_ref()
                .ok_or("It is not a CLAP plug-in (no clap_entry).")?;
            if !clap_version_is_compatible(entry.clap_version) {
                return Err("It is made for a CLAP version AudiForm 2 does not know.".into());
            }
            let p = CString::new(path.to_string_lossy().into_owned()).unwrap_or_default();
            if let Some(init) = entry.init {
                if !init(p.as_ptr()) {
                    return Err("It refused to start (its entry would not initialise).".into());
                }
            }
            let factory = entry
                .get_factory
                .map_or(std::ptr::null(), |g| g(CLAP_PLUGIN_FACTORY_ID.as_ptr()))
                as *const clap_plugin_factory;
            if factory.is_null() {
                return Err("It gave no plug-in factory.".into());
            }
            Ok(Library { factory })
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn load(_path: &Path) -> Result<Library, String> {
        Err("CLAP plug-ins are hosted on Windows and Linux for now.".into())
    }

    /// Every plug-in the library offers.
    pub fn descriptors(&self) -> Vec<Desc> {
        unsafe {
            let f = &*self.factory;
            let n = f.get_plugin_count.map_or(0, |c| c(self.factory));
            (0..n.min(4096))
                .filter_map(|i| {
                    let d = f.get_plugin_descriptor?(self.factory, i);
                    read_desc(d)
                })
                .collect()
        }
    }
}

// ---- The host side the plug-in sees -------------------------------------------

struct Timer {
    id: clap_id,
    period: Duration,
    next: Instant,
}

/// What `clap_host.host_data` points at: requests the plug-in made,
/// handled by the main loop or the helper thread.
struct Shared {
    host: clap_host,
    edits: Edits,
    callback: AtomicBool,
    restart: AtomicBool,
    flush: AtomicBool,
    dirty: AtomicBool,
    timers: Mutex<Vec<Timer>>,
    next_timer: AtomicU32,
    helper: OnceLock<Thread>,
    /// The plug-in and its `posix-fd-support`, for the file descriptors
    /// it gives the host (set once both are known).
    #[cfg(target_os = "linux")]
    fd_plugin: AtomicPtr<clap_plugin>,
    #[cfg(target_os = "linux")]
    fd_ext: AtomicPtr<c_void>,
}

impl Shared {
    fn new(edits: Edits) -> Box<Shared> {
        let mut b = Box::new(Shared {
            host: clap_host {
                clap_version: CLAP_VERSION,
                host_data: std::ptr::null_mut(),
                name: c"AudiForm 2".as_ptr(),
                vendor: c"The Audiform2 contributors".as_ptr(),
                url: c"https://github.com/AudiFormer/AudiForm2".as_ptr(),
                version: c"2".as_ptr(),
                get_extension: Some(host_get_extension),
                request_restart: Some(host_request_restart),
                request_process: Some(host_request_process),
                request_callback: Some(host_request_callback),
            },
            edits,
            callback: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            flush: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            timers: Mutex::new(Vec::new()),
            next_timer: AtomicU32::new(1),
            helper: OnceLock::new(),
            #[cfg(target_os = "linux")]
            fd_plugin: AtomicPtr::new(std::ptr::null_mut()),
            #[cfg(target_os = "linux")]
            fd_ext: AtomicPtr::new(std::ptr::null_mut()),
        });
        let me = &mut *b as *mut Shared;
        b.host.host_data = me.cast();
        b
    }

    fn push(&self, e: Edit) {
        if let Ok(mut v) = self.edits.lock() {
            v.push(e);
        }
    }

    fn wake_helper(&self) {
        if let Some(t) = self.helper.get() {
            t.unpark();
        }
    }
}

unsafe fn shared<'a>(host: *const clap_host) -> Option<&'a Shared> {
    host.as_ref()
        .and_then(|h| (h.host_data as *const Shared).as_ref())
}

unsafe extern "C" fn host_request_restart(host: *const clap_host) {
    if let Some(s) = shared(host) {
        s.restart.store(true, Ordering::SeqCst);
    }
}

/// Audio runs whenever the app sends it, so there is nothing to wake.
unsafe extern "C" fn host_request_process(_host: *const clap_host) {}

unsafe extern "C" fn host_request_callback(host: *const clap_host) {
    if let Some(s) = shared(host) {
        s.callback.store(true, Ordering::SeqCst);
    }
}

unsafe extern "C" fn log_log(
    _host: *const clap_host,
    severity: clap_log_severity,
    msg: *const c_char,
) {
    // Only problems, and never from the audio role (writing can block).
    if severity >= CLAP_LOG_ERROR && !IN_AUDIO.with(Cell::get) {
        eprintln!("[clap] {}", cs(msg));
    }
}

unsafe extern "C" fn tc_is_main(_host: *const clap_host) -> bool {
    is_main()
}

unsafe extern "C" fn tc_is_audio(_host: *const clap_host) -> bool {
    IN_AUDIO.with(Cell::get)
}

unsafe extern "C" fn params_rescan(host: *const clap_host, flags: clap_param_rescan_flags) {
    // New values or texts: the settings are fetched again (as for a VST3
    // plug-in's restart). A changed list takes a reload of the slot.
    if flags != 0 {
        if let Some(s) = shared(host) {
            s.dirty.store(true, Ordering::SeqCst);
        }
    }
}

unsafe extern "C" fn params_clear(
    _host: *const clap_host,
    _id: clap_id,
    _flags: clap_param_clear_flags,
) {
}

unsafe extern "C" fn params_request_flush(host: *const clap_host) {
    if let Some(s) = shared(host) {
        s.flush.store(true, Ordering::SeqCst);
        s.wake_helper();
    }
}

unsafe extern "C" fn state_mark_dirty(host: *const clap_host) {
    if let Some(s) = shared(host) {
        s.dirty.store(true, Ordering::SeqCst);
    }
}

/// Latency changes only while deactivated; it is read again after each
/// activation.
unsafe extern "C" fn latency_changed(_host: *const clap_host) {}

unsafe extern "C" fn tail_changed(_host: *const clap_host) {}

unsafe extern "C" fn ports_flag_supported(_host: *const clap_host, _flag: u32) -> bool {
    true
}

unsafe extern "C" fn ports_rescan(host: *const clap_host, _flags: u32) {
    if let Some(s) = shared(host) {
        s.restart.store(true, Ordering::SeqCst);
    }
}

unsafe extern "C" fn notes_dialects(_host: *const clap_host) -> clap_note_dialect {
    CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI
}

unsafe extern "C" fn notes_rescan(_host: *const clap_host, _flags: u32) {}

unsafe extern "C" fn gui_hints_changed(_host: *const clap_host) {}

unsafe extern "C" fn gui_request_resize(host: *const clap_host, w: u32, h: u32) -> bool {
    match shared(host) {
        Some(s) if w > 0 && h > 0 => {
            s.push(Edit::Resize(w.min(16384) as i32, h.min(16384) as i32));
            true
        }
        _ => false,
    }
}

unsafe extern "C" fn gui_request_show(_host: *const clap_host) -> bool {
    false
}

unsafe extern "C" fn gui_request_hide(_host: *const clap_host) -> bool {
    false
}

unsafe extern "C" fn gui_closed(host: *const clap_host, _was_destroyed: bool) {
    if let Some(s) = shared(host) {
        s.push(Edit::EditorClosed);
    }
}

unsafe extern "C" fn timer_register(
    host: *const clap_host,
    period_ms: u32,
    id: *mut clap_id,
) -> bool {
    let Some(s) = shared(host) else {
        return false;
    };
    if id.is_null() {
        return false;
    }
    let n = s.next_timer.fetch_add(1, Ordering::SeqCst);
    let period = Duration::from_millis(u64::from(period_ms.max(1)));
    s.timers.lock().unwrap().push(Timer {
        id: n,
        period,
        next: Instant::now() + period,
    });
    *id = n;
    true
}

unsafe extern "C" fn timer_unregister(host: *const clap_host, id: clap_id) -> bool {
    let Some(s) = shared(host) else {
        return false;
    };
    let mut t = s.timers.lock().unwrap();
    let before = t.len();
    t.retain(|x| x.id != id);
    t.len() != before
}

/// `posix-fd-support` (Linux): the plug-in's file descriptors are
/// watched by the host's run loop, with the plug-in windows' and VST3
/// plug-ins', and handed back to its `on_fd` on the main thread.
#[cfg(target_os = "linux")]
fn fd_key(s: &Shared) -> usize {
    s as *const Shared as usize
}

#[cfg(target_os = "linux")]
unsafe fn fd_ready(key: usize, fd: i32, flags: u32) {
    // The key is the plug-in's `Shared`, alive while its descriptors are
    // watched (they are forgotten before it is destroyed).
    let s = &*(key as *const Shared);
    let plugin = s.fd_plugin.load(Ordering::SeqCst);
    let ext = s.fd_ext.load(Ordering::SeqCst) as *const clap_plugin_posix_fd_support;
    if let (false, Some(on)) = (plugin.is_null(), ext.as_ref().and_then(|e| e.on_fd)) {
        on(plugin, fd, flags);
    }
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn fd_register(
    host: *const clap_host,
    fd: i32,
    flags: clap_posix_fd_flags,
) -> bool {
    match shared(host) {
        Some(s) => super::runloop::watch_callback(fd_key(s), fd, flags, fd_ready),
        None => false,
    }
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn fd_modify(
    host: *const clap_host,
    fd: i32,
    flags: clap_posix_fd_flags,
) -> bool {
    shared(host).is_some_and(|s| super::runloop::modify_callback(fd_key(s), fd, flags))
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn fd_unregister(host: *const clap_host, fd: i32) -> bool {
    shared(host).is_some_and(|s| super::runloop::unwatch_callback(fd_key(s), fd))
}

#[cfg(target_os = "linux")]
static HOST_POSIX_FD: clap_host_posix_fd_support = clap_host_posix_fd_support {
    register_fd: Some(fd_register),
    modify_fd: Some(fd_modify),
    unregister_fd: Some(fd_unregister),
};

/// The plug-in is going: its file descriptors are no longer watched.
fn forget_fds(_s: &Shared) {
    #[cfg(target_os = "linux")]
    super::runloop::forget(fd_key(_s));
}

static HOST_LOG: clap_host_log = clap_host_log { log: Some(log_log) };
static HOST_THREAD_CHECK: clap_host_thread_check = clap_host_thread_check {
    is_main_thread: Some(tc_is_main),
    is_audio_thread: Some(tc_is_audio),
};
static HOST_PARAMS: clap_host_params = clap_host_params {
    rescan: Some(params_rescan),
    clear: Some(params_clear),
    request_flush: Some(params_request_flush),
};
static HOST_STATE: clap_host_state = clap_host_state {
    mark_dirty: Some(state_mark_dirty),
};
static HOST_LATENCY: clap_host_latency = clap_host_latency {
    changed: Some(latency_changed),
};
static HOST_TAIL: clap_host_tail = clap_host_tail {
    changed: Some(tail_changed),
};
static HOST_AUDIO_PORTS: clap_host_audio_ports = clap_host_audio_ports {
    is_rescan_flag_supported: Some(ports_flag_supported),
    rescan: Some(ports_rescan),
};
static HOST_NOTE_PORTS: clap_host_note_ports = clap_host_note_ports {
    supported_dialects: Some(notes_dialects),
    rescan: Some(notes_rescan),
};
static HOST_GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(gui_hints_changed),
    request_resize: Some(gui_request_resize),
    request_show: Some(gui_request_show),
    request_hide: Some(gui_request_hide),
    closed: Some(gui_closed),
};
static HOST_TIMER: clap_host_timer_support = clap_host_timer_support {
    register_timer: Some(timer_register),
    unregister_timer: Some(timer_unregister),
};

unsafe extern "C" fn host_get_extension(
    _host: *const clap_host,
    id: *const c_char,
) -> *const c_void {
    if id.is_null() {
        return std::ptr::null();
    }
    let id = CStr::from_ptr(id);
    fn p<T>(x: &'static T) -> *const c_void {
        x as *const T as *const c_void
    }
    if id == CLAP_EXT_LOG {
        p(&HOST_LOG)
    } else if id == CLAP_EXT_THREAD_CHECK {
        p(&HOST_THREAD_CHECK)
    } else if id == CLAP_EXT_PARAMS {
        p(&HOST_PARAMS)
    } else if id == CLAP_EXT_STATE {
        p(&HOST_STATE)
    } else if id == CLAP_EXT_LATENCY {
        p(&HOST_LATENCY)
    } else if id == CLAP_EXT_TAIL {
        p(&HOST_TAIL)
    } else if id == CLAP_EXT_AUDIO_PORTS {
        p(&HOST_AUDIO_PORTS)
    } else if id == CLAP_EXT_NOTE_PORTS {
        p(&HOST_NOTE_PORTS)
    } else if id == CLAP_EXT_GUI && cfg!(any(windows, target_os = "linux")) {
        p(&HOST_GUI)
    } else if id == CLAP_EXT_TIMER_SUPPORT {
        p(&HOST_TIMER)
    } else {
        #[cfg(target_os = "linux")]
        if id == CLAP_EXT_POSIX_FD_SUPPORT {
            return p(&HOST_POSIX_FD);
        }
        std::ptr::null()
    }
}

// ---- Events ------------------------------------------------------------------

/// Room for any event this host sends.
#[repr(C)]
#[derive(Clone, Copy)]
union EventBox {
    header: clap_event_header,
    note: clap_event_note,
    expr: clap_event_note_expression,
    param: clap_event_param_value,
    midi: clap_event_midi,
}

fn header<T>(type_: clap_event_type, time: u32) -> clap_event_header {
    clap_event_header {
        size: std::mem::size_of::<T>() as u32,
        time,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        type_,
        flags: 0,
    }
}

fn param_event(id: u32, value: f64, time: u32) -> EventBox {
    EventBox {
        param: clap_event_param_value {
            header: header::<clap_event_param_value>(CLAP_EVENT_PARAM_VALUE, time),
            param_id: id,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value,
        },
    }
}

fn midi_event(e: &NoteEvent, time: u32) -> EventBox {
    let (data, _) = crate::vst2::midi_bytes(e);
    EventBox {
        midi: clap_event_midi {
            header: header::<clap_event_midi>(CLAP_EVENT_MIDI, time),
            port_index: 0,
            data,
        },
    }
}

/// A note or controller event as the plug-in takes it: CLAP notes (with
/// a tuning expression for a detuned note) when it reads them, MIDI
/// otherwise; controllers as MIDI only.
fn push_note(out: &mut Vec<EventBox>, e: &NoteEvent, time: u32, clap: bool, midi: bool) {
    match *e {
        NoteEvent::On {
            pitch,
            velocity,
            channel,
            tuning,
        } if clap => {
            let note = clap_event_note {
                header: header::<clap_event_note>(CLAP_EVENT_NOTE_ON, time),
                note_id: -1,
                port_index: 0,
                channel: i16::from(channel & 15),
                key: i16::from(pitch & 0x7f),
                velocity: f64::from(velocity.clamp(0.0, 1.0)),
            };
            out.push(EventBox { note });
            if tuning != 0.0 {
                out.push(EventBox {
                    expr: clap_event_note_expression {
                        header: header::<clap_event_note_expression>(
                            CLAP_EVENT_NOTE_EXPRESSION,
                            time,
                        ),
                        expression_id: CLAP_NOTE_EXPRESSION_TUNING,
                        note_id: -1,
                        port_index: 0,
                        channel: note.channel,
                        key: note.key,
                        value: f64::from(tuning) / 100.0,
                    },
                });
            }
        }
        NoteEvent::Off { pitch, channel } if clap => out.push(EventBox {
            note: clap_event_note {
                header: header::<clap_event_note>(CLAP_EVENT_NOTE_OFF, time),
                note_id: -1,
                port_index: 0,
                channel: i16::from(channel & 15),
                key: i16::from(pitch & 0x7f),
                velocity: 0.0,
            },
        }),
        _ if midi => out.push(midi_event(e, time)),
        _ => {}
    }
}

struct InList {
    events: *const EventBox,
    len: u32,
}

unsafe extern "C" fn in_size(list: *const clap_input_events) -> u32 {
    ((*list).ctx as *const InList).as_ref().map_or(0, |l| l.len)
}

unsafe extern "C" fn in_get(list: *const clap_input_events, i: u32) -> *const clap_event_header {
    match ((*list).ctx as *const InList).as_ref() {
        Some(l) if i < l.len => &(*l.events.add(i as usize)).header,
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn out_push(
    list: *const clap_output_events,
    e: *const clap_event_header,
) -> bool {
    let (Some(core), Some(h)) = (((*list).ctx as *const Core).as_ref(), e.as_ref()) else {
        return false;
    };
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return true;
    }
    match h.type_ {
        CLAP_EVENT_PARAM_VALUE => {
            let p = &*(e as *const clap_event_param_value);
            core.shared
                .push(Edit::Param(p.param_id, core.norm(p.param_id, p.value)));
        }
        CLAP_EVENT_PARAM_GESTURE_BEGIN => {
            let p = &*(e as *const clap_event_param_gesture);
            core.shared.push(Edit::Begin(p.param_id));
        }
        CLAP_EVENT_PARAM_GESTURE_END => {
            let p = &*(e as *const clap_event_param_gesture);
            core.shared.push(Edit::End(p.param_id));
        }
        _ => {}
    }
    true
}

// ---- The plug-in ---------------------------------------------------------------

#[derive(Clone, Copy)]
struct Ext {
    params: *const clap_plugin_params,
    state: *const clap_plugin_state,
    latency: *const clap_plugin_latency,
    tail: *const clap_plugin_tail,
    gui: *const clap_plugin_gui,
    audio_ports: *const clap_plugin_audio_ports,
    note_ports: *const clap_plugin_note_ports,
    timer: *const clap_plugin_timer_support,
}

#[derive(Debug, Clone, Copy)]
struct Param {
    min: f64,
    max: f64,
    stepped: bool,
}

/// One audio port's channels, `MAX_BLOCK` long.
#[derive(Default)]
struct Port {
    chans: Vec<Vec<f32>>,
    ptrs: Vec<*mut f32>,
}

impl Port {
    fn new(n: u32) -> Port {
        let mut chans: Vec<Vec<f32>> = (0..n.min(64)).map(|_| vec![0.0; MAX_BLOCK]).collect();
        let ptrs = chans.iter_mut().map(|c| c.as_mut_ptr()).collect();
        Port { chans, ptrs }
    }

    fn buffer(&mut self) -> clap_audio_buffer {
        clap_audio_buffer {
            data32: self.ptrs.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: self.ptrs.len() as u32,
            latency: 0,
            constant_mask: 0,
        }
    }
}

/// What only the audio role touches (behind the plug-in's lock).
struct AudioState {
    processing: bool,
    /// Deactivated for a restart: blocks pass through.
    suspended: bool,
    /// The helper is to stop processing (a restart is waiting).
    want_stop: bool,
    destroyed: bool,
    ins: Vec<Port>,
    outs: Vec<Port>,
    /// Which input is the main one, and which the key (sidechain).
    main_in: Option<usize>,
    key_in: Option<usize>,
    main_out: usize,
    clap_notes: bool,
    midi: bool,
    events: Vec<EventBox>,
    /// Control values that came while suspended.
    pending: Vec<(u32, f64)>,
    steady: i64,
}

unsafe impl Send for AudioState {}

/// The ports a plug-in has, read on the main thread while deactivated.
struct Ports {
    ins: Vec<u32>,
    outs: Vec<u32>,
    main_in: Option<usize>,
    key_in: Option<usize>,
    main_out: usize,
    note_in: bool,
    clap_notes: bool,
    midi: bool,
}

/// One running plug-in: shared by its main-thread half, its audio half
/// and its helper thread.
struct Core {
    plugin: *const clap_plugin,
    shared: Box<Shared>,
    ext: Ext,
    params: HashMap<u32, Param>,
    rate: f64,
    latency: AtomicU32,
    audio: Mutex<AudioState>,
}

unsafe impl Send for Core {}
unsafe impl Sync for Core {}

impl Core {
    fn plug(&self) -> &clap_plugin {
        unsafe { &*self.plugin }
    }

    fn plain(&self, id: u32, norm: f64) -> f64 {
        match self.params.get(&id) {
            Some(p) => {
                let v = p.min + norm.clamp(0.0, 1.0) * (p.max - p.min);
                if p.stepped {
                    v.round()
                } else {
                    v
                }
            }
            None => norm,
        }
    }

    fn norm(&self, id: u32, plain: f64) -> f64 {
        match self.params.get(&id) {
            Some(p) if p.max > p.min => ((plain - p.min) / (p.max - p.min)).clamp(0.0, 1.0),
            Some(_) => 0.0,
            None => plain.clamp(0.0, 1.0),
        }
    }

    fn out_list(&self) -> clap_output_events {
        clap_output_events {
            ctx: self as *const Core as *mut c_void,
            try_push: Some(out_push),
        }
    }

    /// Hands control changes to the plug-in outside `process` (audio role
    /// held, plug-in active).
    fn flush(&self, a: &mut AudioState, changes: &[(u32, f64)]) {
        let Some(flush) = (unsafe { self.ext.params.as_ref() }).and_then(|p| p.flush) else {
            return;
        };
        a.events.clear();
        for &(id, v) in a.pending.iter().chain(changes) {
            a.events.push(param_event(id, self.plain(id, v), 0));
        }
        a.pending.clear();
        let list = InList {
            events: a.events.as_ptr(),
            len: a.events.len() as u32,
        };
        let inp = clap_input_events {
            ctx: &list as *const InList as *mut c_void,
            size: Some(in_size),
            get: Some(in_get),
        };
        let out = self.out_list();
        unsafe { flush(self.plugin, &inp, &out) };
    }

    fn latency_now(&self) -> u32 {
        unsafe {
            match self.ext.latency.as_ref().and_then(|l| l.get) {
                Some(g) => g(self.plugin),
                None => 0,
            }
        }
    }

    unsafe fn ports(&self) -> Ports {
        let mut p = Ports {
            ins: Vec::new(),
            outs: Vec::new(),
            main_in: None,
            key_in: None,
            main_out: 0,
            note_in: false,
            clap_notes: false,
            midi: false,
        };
        if let Some(ap) = self.ext.audio_ports.as_ref() {
            for input in [true, false] {
                let n = ap.count.map_or(0, |c| c(self.plugin, input)).min(64);
                for i in 0..n {
                    let mut info: clap_audio_port_info = std::mem::zeroed();
                    let ok = ap.get.is_some_and(|g| g(self.plugin, i, input, &mut info));
                    let ch = if ok { info.channel_count } else { 2 };
                    let main = ok && info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0;
                    if input {
                        if main && p.main_in.is_none() {
                            p.main_in = Some(i as usize);
                        }
                        p.ins.push(ch);
                    } else {
                        if main && p.main_out == 0 && !p.outs.is_empty() {
                            p.main_out = i as usize;
                        }
                        p.outs.push(ch);
                    }
                }
            }
        }
        if p.main_in.is_none() && !p.ins.is_empty() {
            p.main_in = Some(0);
        }
        // A second input is the key.
        p.key_in = (0..p.ins.len()).find(|k| Some(*k) != p.main_in && p.ins[*k] > 0);
        if let Some(np) = self.ext.note_ports.as_ref() {
            let n = np.count.map_or(0, |c| c(self.plugin, true));
            if n > 0 {
                p.note_in = true;
                let mut info: clap_note_port_info = std::mem::zeroed();
                if np.get.is_some_and(|g| g(self.plugin, 0, true, &mut info)) {
                    let d = info.supported_dialects;
                    p.clap_notes = d & CLAP_NOTE_DIALECT_CLAP != 0;
                    p.midi = d & (CLAP_NOTE_DIALECT_MIDI | CLAP_NOTE_DIALECT_MIDI_MPE) != 0;
                } else {
                    p.clap_notes = true;
                }
                if !p.clap_notes && !p.midi {
                    p.clap_notes = true;
                }
            }
        }
        p
    }

    fn take_ports(a: &mut AudioState, p: &Ports) {
        a.ins = p.ins.iter().map(|&n| Port::new(n)).collect();
        a.outs = p.outs.iter().map(|&n| Port::new(n)).collect();
        a.main_in = p.main_in;
        a.key_in = p.key_in;
        a.main_out = p.main_out;
        a.clap_notes = p.clap_notes;
        a.midi = p.midi;
    }
}

/// The main-thread half.
pub struct ClapPlugin {
    core: Arc<Core>,
    pub window: Option<super::editor::Window>,
    pub edits: Edits,
    last_dirty: Cell<Option<Instant>>,
    activated: Cell<bool>,
}

/// The audio half.
pub struct ClapAudio {
    core: Arc<Core>,
}

unsafe impl Send for ClapAudio {}

fn helper(weak: Weak<Core>) {
    loop {
        std::thread::park_timeout(Duration::from_millis(500));
        let Some(core) = weak.upgrade() else {
            return;
        };
        let _role = AudioRole::enter();
        let mut a = core.audio.lock().unwrap();
        if a.destroyed {
            return;
        }
        if a.want_stop {
            if a.processing {
                if let Some(stop) = core.plug().stop_processing {
                    unsafe { stop(core.plugin) };
                }
                a.processing = false;
            }
            a.want_stop = false;
        }
        if core.shared.flush.swap(false, Ordering::SeqCst) && !a.suspended {
            core.flush(&mut a, &[]);
        }
    }
}

impl ClapPlugin {
    /// Creates, sets up and activates plug-in `cid` of `.clap` file `path`.
    pub fn load(
        path: &Path,
        cid: &str,
        rate: f64,
        state: Option<&[u8]>,
        params: &[(u32, f64)],
        stage: &dyn Fn(&str),
    ) -> Result<(ClapPlugin, ClapAudio, Loaded), String> {
        mark_main();
        stage("loading its file");
        let lib = Library::open(path)?;
        let desc = lib
            .descriptors()
            .into_iter()
            .find(|d| d.cid().eq_ignore_ascii_case(cid))
            .ok_or("This plug-in is no longer in its file.")?;
        unsafe { Self::create(&lib, &desc, rate, state, params, stage) }
    }

    unsafe fn create(
        lib: &Library,
        desc: &Desc,
        rate: f64,
        state: Option<&[u8]>,
        params: &[(u32, f64)],
        stage: &dyn Fn(&str),
    ) -> Result<(ClapPlugin, ClapAudio, Loaded), String> {
        let edits: Edits = Arc::new(Mutex::new(Vec::new()));
        let shared = Shared::new(edits.clone());
        stage("creating it");
        let f = &*lib.factory;
        let id = CString::new(desc.id.clone()).map_err(|_| "Its id is damaged.")?;
        let plugin = f.create_plugin.map_or(std::ptr::null(), |c| {
            c(lib.factory, &shared.host, id.as_ptr())
        });
        let Some(p) = plugin.as_ref() else {
            return Err("It refused to start.".into());
        };
        if !p.init.is_some_and(|i| i(plugin)) {
            forget_fds(&shared);
            if let Some(d) = p.destroy {
                d(plugin);
            }
            return Err("It refused to start (init failed).".into());
        }
        let ext_of = |id: &CStr| -> *const c_void {
            p.get_extension
                .map_or(std::ptr::null(), |g| g(plugin, id.as_ptr()))
        };
        let ext = Ext {
            params: ext_of(CLAP_EXT_PARAMS).cast(),
            state: ext_of(CLAP_EXT_STATE).cast(),
            latency: ext_of(CLAP_EXT_LATENCY).cast(),
            tail: ext_of(CLAP_EXT_TAIL).cast(),
            gui: ext_of(CLAP_EXT_GUI).cast(),
            audio_ports: ext_of(CLAP_EXT_AUDIO_PORTS).cast(),
            note_ports: ext_of(CLAP_EXT_NOTE_PORTS).cast(),
            timer: ext_of(CLAP_EXT_TIMER_SUPPORT).cast(),
        };
        #[cfg(target_os = "linux")]
        {
            shared.fd_ext.store(
                ext_of(CLAP_EXT_POSIX_FD_SUPPORT) as *mut c_void,
                Ordering::SeqCst,
            );
            shared
                .fd_plugin
                .store(plugin as *mut clap_plugin, Ordering::SeqCst);
        }
        stage("reading its controls");
        let mut table = HashMap::new();
        let mut infos = Vec::new();
        if let Some(pe) = ext.params.as_ref() {
            let n = pe.count.map_or(0, |c| c(plugin)).min(100_000);
            for i in 0..n {
                let mut info: clap_param_info = std::mem::zeroed();
                if !pe.get_info.is_some_and(|g| g(plugin, i, &mut info)) {
                    continue;
                }
                let stepped = info.flags & CLAP_PARAM_IS_STEPPED != 0;
                let (min, max) = (info.min_value, info.max_value.max(info.min_value));
                let param = Param { min, max, stepped };
                let span = max - min;
                let steps = if stepped && span >= 1.0 {
                    span.round().min(f64::from(i32::MAX)) as i32
                } else {
                    0
                };
                let hidden = info.flags
                    & (CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_READONLY | CLAP_PARAM_IS_BYPASS)
                    != 0;
                let default = if span > 0.0 {
                    ((info.default_value - min) / span).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let mut title = arr(&info.name);
                if title.is_empty() {
                    title = format!("Control {}", i + 1);
                }
                infos.push(ParamInfo {
                    id: info.id,
                    title,
                    units: String::new(),
                    steps,
                    default,
                    hidden,
                    module: arr(&info.module),
                });
                table.insert(info.id, param);
            }
        }
        let core = Arc::new(Core {
            plugin,
            shared,
            ext,
            params: table,
            rate,
            latency: AtomicU32::new(0),
            audio: Mutex::new(AudioState {
                processing: false,
                suspended: false,
                want_stop: false,
                destroyed: false,
                ins: Vec::new(),
                outs: Vec::new(),
                main_in: None,
                key_in: None,
                main_out: 0,
                clap_notes: false,
                midi: false,
                events: Vec::with_capacity(1024),
                pending: Vec::new(),
                steady: 0,
            }),
        });
        let plugin_half = ClapPlugin {
            core: core.clone(),
            window: None,
            edits,
            last_dirty: Cell::new(None),
            activated: Cell::new(false),
        };
        stage("reading its settings");
        if let Some(blob) = state {
            let _ = plugin_half.set_state(blob);
        }
        if !params.is_empty() {
            // Not active yet: a main-thread flush.
            let mut a = core.audio.lock().unwrap();
            core.flush(&mut a, params);
        }
        let ports = core.ports();
        Core::take_ports(&mut core.audio.lock().unwrap(), &ports);
        stage("switching it on");
        let Some(activate) = p.activate else {
            return Err("It cannot be switched on (no activate).".into());
        };
        if !activate(plugin, rate, 1, MAX_BLOCK as u32) {
            return Err("It would not switch on at this sample rate.".into());
        }
        plugin_half.activated.set(true);
        core.latency.store(core.latency_now(), Ordering::Relaxed);
        let tail = match ext.tail.as_ref().and_then(|t| t.get) {
            Some(g) => g(plugin),
            None => 0,
        };
        let values = infos
            .iter()
            .map(|i| {
                let mut v = 0.0;
                let got = ext
                    .params
                    .as_ref()
                    .and_then(|pe| pe.get_value)
                    .is_some_and(|g| g(plugin, i.id, &mut v));
                (i.id, if got { core.norm(i.id, v) } else { i.default })
            })
            .collect();
        let has_editor = ext.gui.as_ref().is_some_and(|g| {
            g.is_api_supported
                .is_some_and(|s| s(plugin, WINDOW_API.as_ptr(), false))
        }) && super::editor::opens();
        let features: Vec<String> = desc.features.clone();
        let instrument = features.iter().any(|f| f == "instrument")
            || (ports.ins.is_empty() && ports.note_in && !ports.outs.is_empty());
        let sidechain = ports.key_in.is_some();
        let latency = core.latency.load(Ordering::Relaxed);
        let info = Loaded {
            latency,
            keyed_latency: sidechain.then_some(latency),
            tail: tail.min(u32::MAX - 1),
            params: infos,
            has_editor,
            sidechain,
            instrument,
            values,
            events: ports.note_in,
            controllers: if ports.note_in && ports.midi {
                (0..130).collect()
            } else {
                Vec::new()
            },
            texts: ext
                .params
                .as_ref()
                .is_some_and(|pe| pe.value_to_text.is_some()),
        };
        let weak = Arc::downgrade(&core);
        if let Ok(h) = std::thread::Builder::new()
            .name("clap-helper".into())
            .spawn(move || helper(weak))
        {
            let _ = core.shared.helper.set(h.thread().clone());
        }
        Ok((plugin_half, ClapAudio { core }, info))
    }

    pub fn latency(&self) -> u32 {
        self.core.latency.load(Ordering::Relaxed)
    }

    pub fn state(&self) -> Result<Vec<u8>, String> {
        unsafe extern "C" fn write(s: *const clap_ostream, buf: *const c_void, n: u64) -> i64 {
            let Some(v) = ((*s).ctx as *mut Vec<u8>).as_mut() else {
                return -1;
            };
            if buf.is_null() {
                return -1;
            }
            v.extend_from_slice(std::slice::from_raw_parts(buf as *const u8, n as usize));
            n as i64
        }
        let Some(save) = (unsafe { self.core.ext.state.as_ref() }).and_then(|s| s.save) else {
            return Ok(Vec::new());
        };
        let mut out: Vec<u8> = Vec::new();
        let stream = clap_ostream {
            ctx: &mut out as *mut Vec<u8> as *mut c_void,
            write: Some(write),
        };
        if unsafe { save(self.core.plugin, &stream) } {
            Ok(out)
        } else {
            Err("It would not save its settings.".into())
        }
    }

    pub fn set_state(&self, blob: &[u8]) -> Result<(), String> {
        struct Reader<'a> {
            data: &'a [u8],
            at: usize,
        }
        unsafe extern "C" fn read(s: *const clap_istream, buf: *mut c_void, n: u64) -> i64 {
            let Some(r) = ((*s).ctx as *mut Reader).as_mut() else {
                return -1;
            };
            if buf.is_null() {
                return -1;
            }
            let k = (r.data.len() - r.at).min(n as usize);
            std::ptr::copy_nonoverlapping(r.data.as_ptr().add(r.at), buf as *mut u8, k);
            r.at += k;
            k as i64
        }
        if blob.is_empty() {
            return Ok(());
        }
        let Some(load) = (unsafe { self.core.ext.state.as_ref() }).and_then(|s| s.load) else {
            return Err("It keeps no settings.".into());
        };
        let mut r = Reader { data: blob, at: 0 };
        let stream = clap_istream {
            ctx: &mut r as *mut Reader as *mut c_void,
            read: Some(read),
        };
        if unsafe { load(self.core.plugin, &stream) } {
            Ok(())
        } else {
            Err("It would not take the settings.".into())
        }
    }

    /// The plug-in's words for normalized values (empty where none).
    pub fn texts(&self, values: &[(u32, f64)]) -> Vec<String> {
        let f = unsafe { self.core.ext.params.as_ref() }.and_then(|p| p.value_to_text);
        values
            .iter()
            .map(|&(id, v)| {
                let Some(f) = f else {
                    return String::new();
                };
                let mut buf = [0 as c_char; 256];
                let plain = self.core.plain(id, v);
                if unsafe {
                    f(
                        self.core.plugin,
                        id,
                        plain,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                    )
                } {
                    buf[255] = 0;
                    arr(&buf)
                } else {
                    String::new()
                }
            })
            .collect()
    }

    /// What the plug-in did since last time; window size requests are
    /// handled here, "the settings changed" passed on at most every
    /// [`DIRTY_EVERY`].
    pub fn take_edits(&self) -> Vec<Edit> {
        let mut v = self
            .edits
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default();
        v.retain(|e| match *e {
            Edit::Resize(w, h) => {
                #[cfg(any(windows, target_os = "linux"))]
                if let Some(win) = &self.window {
                    win.resize(w, h);
                    // Its own request: told the size back only if its
                    // window can be resized at all (a fixed one, such as
                    // u-he Diva's, stops the program if told).
                    if let Some(g) = self.gui() {
                        let plugin = self.core.plugin;
                        let resizable = g.can_resize.is_some_and(|f| unsafe { f(plugin) });
                        if let (true, Some(set)) = (resizable, g.set_size) {
                            unsafe { set(plugin, w as u32, h as u32) };
                        }
                    }
                }
                #[cfg(not(any(windows, target_os = "linux")))]
                let _ = (w, h);
                false
            }
            _ => true,
        });
        if self.core.shared.dirty.load(Ordering::Relaxed)
            && self
                .last_dirty
                .get()
                .is_none_or(|t| t.elapsed() >= DIRTY_EVERY)
        {
            self.core.shared.dirty.store(false, Ordering::Relaxed);
            self.last_dirty.set(Some(Instant::now()));
            v.push(Edit::Dirty);
        }
        v
    }

    fn gui(&self) -> Option<&clap_plugin_gui> {
        unsafe { self.core.ext.gui.as_ref() }
    }

    /// The main thread's turn: callbacks the plug-in asked for, its
    /// timers, and a restart it asked for. On Linux the main loop is
    /// asked to wake for its next timer (it sleeps on file descriptors).
    pub fn idle(&self) {
        let core = &self.core;
        let s = &core.shared;
        if s.callback.swap(false, Ordering::SeqCst) {
            if let Some(f) = core.plug().on_main_thread {
                unsafe { f(core.plugin) };
            }
        }
        let due: Vec<clap_id> = {
            let now = Instant::now();
            let mut t = s.timers.lock().unwrap();
            let due: Vec<clap_id> = t
                .iter_mut()
                .filter(|x| x.next <= now)
                .map(|x| {
                    x.next = now + x.period;
                    x.id
                })
                .collect();
            #[cfg(target_os = "linux")]
            if let Some(next) = t.iter().map(|x| x.next).min() {
                super::runloop::wake_by(next);
            }
            due
        };
        if !due.is_empty() {
            if let Some(on) = unsafe { core.ext.timer.as_ref() }.and_then(|t| t.on_timer) {
                for id in due {
                    unsafe { on(core.plugin, id) };
                }
            }
        }
        if s.restart.swap(false, Ordering::SeqCst) {
            self.restart();
        }
    }

    /// Switches the plug-in off and on again, as it asked (new latency,
    /// new ports): blocks pass through meanwhile.
    fn restart(&self) {
        let core = &self.core;
        let wait = {
            let mut a = core.audio.lock().unwrap();
            a.suspended = true;
            a.want_stop = a.processing;
            a.want_stop
        };
        if wait {
            core.shared.wake_helper();
            let t = Instant::now();
            while core.audio.lock().unwrap().processing {
                if t.elapsed() > STOP_WAIT {
                    // The audio role never let go: carry on as before.
                    let mut a = core.audio.lock().unwrap();
                    a.suspended = false;
                    a.want_stop = false;
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let before = self.latency();
        let p = core.plug();
        unsafe {
            if self.activated.get() {
                if let Some(d) = p.deactivate {
                    d(core.plugin);
                }
                self.activated.set(false);
            }
            let ports = core.ports();
            Core::take_ports(&mut core.audio.lock().unwrap(), &ports);
            if p.activate
                .is_some_and(|act| act(core.plugin, core.rate, 1, MAX_BLOCK as u32))
            {
                self.activated.set(true);
            }
        }
        core.latency.store(core.latency_now(), Ordering::Relaxed);
        core.audio.lock().unwrap().suspended = !self.activated.get();
        if self.latency() != before {
            core.shared.push(Edit::Latency);
        }
    }

    /// The window was hidden or shown again (the plug-in can stop drawing).
    pub fn shown(&self, on: bool) {
        if self.window.is_none() {
            return;
        }
        if let Some(g) = self.gui() {
            let f = if on { g.show } else { g.hide };
            if let Some(f) = f {
                unsafe { f(self.core.plugin) };
            }
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub fn open_editor(
        &self,
        title: &str,
        owner: u64,
        bypassed: bool,
    ) -> Result<super::editor::Window, String> {
        let plugin = self.core.plugin;
        let g = *self.gui().ok_or("This plug-in has no window of its own.")?;
        let api = WINDOW_API.as_ptr();
        unsafe {
            if !g.is_api_supported.is_some_and(|f| f(plugin, api, false)) {
                #[cfg(windows)]
                return Err("This plug-in's window does not work on Windows.".into());
                #[cfg(target_os = "linux")]
                return Err("This plug-in's window does not work on Linux (X11).".into());
            }
            // Before the plug-in makes its window: no display, no window.
            #[cfg(target_os = "linux")]
            super::editor::x11::check()?;
            if !g.create.is_some_and(|f| f(plugin, api, false)) {
                return Err("The plug-in would not make its window.".into());
            }
            if let Some(f) = g.set_scale {
                // False: it follows the screen's scale itself.
                f(plugin, super::editor::planned_scale(owner));
            }
            let (mut w, mut h) = (400u32, 300u32);
            if let Some(f) = g.get_size {
                f(plugin, &mut w, &mut h);
            }
            let resizable = g.can_resize.is_some_and(|f| f(plugin));
            struct View(Arc<Core>, clap_plugin_gui, bool);
            impl super::editor::View for View {
                unsafe fn on_size(&self, w: i32, h: i32) {
                    if !self.2 || w <= 0 || h <= 0 {
                        return;
                    }
                    let (mut w, mut h) = (w as u32, h as u32);
                    if let Some(f) = self.1.adjust_size {
                        f(self.0.plugin, &mut w, &mut h);
                    }
                    if let Some(f) = self.1.set_size {
                        f(self.0.plugin, w, h);
                    }
                }
                // The nearest size it takes, for the user's resizing.
                #[cfg(target_os = "linux")]
                unsafe fn adjust(&self, w: i32, h: i32) -> (i32, i32) {
                    let (mut w2, mut h2) = (w.max(1) as u32, h.max(1) as u32);
                    match self.1.adjust_size {
                        Some(f) if self.2 && f(self.0.plugin, &mut w2, &mut h2) => {
                            (w2.min(16384) as i32, h2.min(16384) as i32)
                        }
                        _ => (w, h),
                    }
                }
                // Keys reach the plug-in's own window from Windows directly.
                unsafe fn key(&self, _down: bool, _ch: u16, _code: i16, _mods: i16) -> bool {
                    false
                }
                unsafe fn removed(&self) {
                    if let Some(f) = self.1.destroy {
                        f(self.0.plugin);
                    }
                }
            }
            let opened = super::editor::Window::open_with(
                Box::new(View(self.core.clone(), g, resizable)),
                (w.min(16384) as i32, h.min(16384) as i32),
                resizable,
                title,
                owner,
                bypassed,
                self.edits.clone(),
                &mut |parent| {
                    let win = clap_window {
                        api,
                        #[cfg(windows)]
                        specific: clap_window_handle {
                            win32: parent as *mut c_void,
                        },
                        #[cfg(target_os = "linux")]
                        specific: clap_window_handle {
                            x11: parent as clap_xwnd,
                        },
                    };
                    if !g.set_parent.is_some_and(|f| f(plugin, &win)) {
                        return None;
                    }
                    if let Some(f) = g.show {
                        f(plugin);
                    }
                    let (mut w2, mut h2) = (w, h);
                    if let Some(f) = g.get_size {
                        f(plugin, &mut w2, &mut h2);
                    }
                    Some((w2.min(16384) as i32, h2.min(16384) as i32))
                },
            );
            if opened.is_err() {
                if let Some(f) = g.destroy {
                    f(plugin);
                }
            }
            opened
        }
    }
}

impl Drop for ClapPlugin {
    fn drop(&mut self) {
        // The window lets go of the plug-in first.
        self.window = None;
        let core = &self.core;
        {
            let mut a = core.audio.lock().unwrap();
            if a.processing {
                // Only when the audio half never got to stop it.
                let _role = AudioRole::enter();
                if let Some(stop) = core.plug().stop_processing {
                    unsafe { stop(core.plugin) };
                }
                a.processing = false;
            }
            a.destroyed = true;
        }
        core.shared.wake_helper();
        unsafe {
            let p = core.plug();
            if self.activated.get() {
                if let Some(d) = p.deactivate {
                    d(core.plugin);
                }
            }
            forget_fds(&core.shared);
            if let Some(d) = p.destroy {
                d(core.plugin);
            }
        }
    }
}

thread_local! {
    static TRANSPORT: RefCell<clap_event_transport> = const { RefCell::new(unsafe { std::mem::zeroed() }) };
}

impl ClapAudio {
    /// Clears tails and held notes.
    pub fn reset(&mut self) {
        let _role = AudioRole::enter();
        let a = self.core.audio.lock().unwrap();
        if a.processing && !a.suspended && !a.destroyed {
            if let Some(r) = self.core.plug().reset {
                unsafe { r(self.core.plugin) };
            }
        }
    }

    /// New control values while no audio flows: flushed into the plug-in
    /// at once (kept for the next block while it restarts).
    pub fn queue(&mut self, changes: &[(u32, f64)]) {
        let _role = AudioRole::enter();
        let mut a = self.core.audio.lock().unwrap();
        if a.destroyed {
            return;
        }
        if a.suspended {
            a.pending.extend_from_slice(changes);
        } else {
            self.core.flush(&mut a, changes);
        }
    }

    /// Runs `input` (interleaved stereo) and the `key` through the
    /// plug-in into `out`, with `changes` to its controls and note
    /// `events`, sample-accurate. False when it did not run (the input
    /// passes).
    pub fn process(
        &mut self,
        input: &[f32],
        key: Option<&[f32]>,
        changes: &[(u32, f64)],
        events: &[Timed],
        out: &mut [f32],
    ) -> bool {
        let frames = input.len() / 2;
        out[..frames * 2].copy_from_slice(&input[..frames * 2]);
        let core = &*self.core;
        let Some(process) = core.plug().process else {
            return false;
        };
        let _role = AudioRole::enter();
        let mut guard = core.audio.lock().unwrap();
        let a = &mut *guard;
        if a.suspended || a.destroyed || a.outs.is_empty() {
            return false;
        }
        if !a.processing {
            if let Some(start) = core.plug().start_processing {
                if !unsafe { start(core.plugin) } {
                    return false;
                }
            }
            a.processing = true;
        }
        let out_list = core.out_list();
        let mut at = 0;
        while at < frames {
            let n = (frames - at).min(MAX_BLOCK);
            a.events.clear();
            if at == 0 {
                let pending = std::mem::take(&mut a.pending);
                for &(id, v) in pending.iter().chain(changes) {
                    a.events.push(param_event(id, core.plain(id, v), 0));
                }
            }
            for e in events {
                let o = e.offset as usize;
                if (at..at + n).contains(&o) {
                    push_note(
                        &mut a.events,
                        &e.event,
                        (o - at) as u32,
                        a.clap_notes,
                        a.midi,
                    );
                }
            }
            // In time order, stable (values before notes at a frame).
            a.events.sort_by_key(|e| unsafe { e.header.time });
            let inp = &input[at * 2..(at + n) * 2];
            for (k, port) in a.ins.iter_mut().enumerate() {
                let src = if Some(k) == a.main_in {
                    Some(inp)
                } else if Some(k) == a.key_in {
                    key.and_then(|kk| kk.get(at * 2..(at + n) * 2))
                } else {
                    None
                };
                match (src, port.chans.len()) {
                    (Some(s), 1) => {
                        for i in 0..n {
                            port.chans[0][i] = (s[i * 2] + s[i * 2 + 1]) * 0.5;
                        }
                    }
                    (Some(s), c) if c >= 2 => {
                        for i in 0..n {
                            port.chans[0][i] = s[i * 2];
                            port.chans[1][i] = s[i * 2 + 1];
                        }
                        for ch in &mut port.chans[2..] {
                            ch[..n].fill(0.0);
                        }
                    }
                    _ => {
                        for ch in &mut port.chans {
                            ch[..n].fill(0.0);
                        }
                    }
                }
            }
            for port in &mut a.outs {
                for ch in &mut port.chans {
                    ch[..n].fill(0.0);
                }
            }
            let in_bufs: Vec<clap_audio_buffer> = a.ins.iter_mut().map(Port::buffer).collect();
            let mut out_bufs: Vec<clap_audio_buffer> =
                a.outs.iter_mut().map(Port::buffer).collect();
            let list = InList {
                events: a.events.as_ptr(),
                len: a.events.len() as u32,
            };
            let in_list = clap_input_events {
                ctx: &list as *const InList as *mut c_void,
                size: Some(in_size),
                get: Some(in_get),
            };
            let status = TRANSPORT.with(|t| {
                let mut t = t.borrow_mut();
                fill_transport(&mut t, a.steady, core.rate);
                let p = clap_process {
                    steady_time: a.steady,
                    frames_count: n as u32,
                    transport: &*t,
                    audio_inputs: in_bufs.as_ptr(),
                    audio_outputs: out_bufs.as_mut_ptr(),
                    audio_inputs_count: in_bufs.len() as u32,
                    audio_outputs_count: out_bufs.len() as u32,
                    in_events: &in_list,
                    out_events: &out_list,
                };
                unsafe { process(core.plugin, &p) }
            });
            a.steady += n as i64;
            if status == CLAP_PROCESS_ERROR {
                return false;
            }
            // Stereo from the main output; a mono one on both sides.
            let port = &a.outs[a.main_out.min(a.outs.len() - 1)];
            let o = &mut out[at * 2..(at + n) * 2];
            match port.chans.len() {
                0 => o.fill(0.0),
                1 => {
                    for i in 0..n {
                        o[i * 2] = port.chans[0][i];
                        o[i * 2 + 1] = port.chans[0][i];
                    }
                }
                _ => {
                    for i in 0..n {
                        o[i * 2] = port.chans[0][i];
                        o[i * 2 + 1] = port.chans[1][i];
                    }
                }
            }
            at += n;
        }
        true
    }
}

impl Drop for ClapAudio {
    fn drop(&mut self) {
        let _role = AudioRole::enter();
        let mut a = self.core.audio.lock().unwrap();
        if a.processing && !a.destroyed {
            if let Some(stop) = self.core.plug().stop_processing {
                unsafe { stop(self.core.plugin) };
            }
            a.processing = false;
        }
    }
}

/// A steady 120 BPM, 4/4 transport from the samples played, as VST3 and
/// VST 2 plug-ins are given.
fn fill_transport(t: &mut clap_event_transport, steady: i64, rate: f64) {
    let secs = steady as f64 / rate.max(1.0);
    let beats = secs * 2.0;
    let bar = (beats / 4.0).floor();
    *t = clap_event_transport {
        header: header::<clap_event_transport>(CLAP_EVENT_TRANSPORT, 0),
        flags: CLAP_TRANSPORT_HAS_TEMPO
            | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
            | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE
            | CLAP_TRANSPORT_HAS_TIME_SIGNATURE
            | CLAP_TRANSPORT_IS_PLAYING,
        song_pos_beats: (beats * CLAP_BEATTIME_FACTOR as f64) as i64,
        song_pos_seconds: (secs * CLAP_SECTIME_FACTOR as f64) as i64,
        tempo: 120.0,
        tempo_inc: 0.0,
        loop_start_beats: 0,
        loop_end_beats: 0,
        loop_start_seconds: 0,
        loop_end_seconds: 0,
        bar_start: (bar * 4.0 * CLAP_BEATTIME_FACTOR as f64) as i64,
        bar_number: bar as i32,
        tsig_num: 4,
        tsig_denom: 4,
    };
}

/// The scan of one `.clap` (see [`super::scan`]): every plug-in in it
/// named, then each started to read it in full.
pub fn scan(path: &Path, say: &dyn Fn(&ScanLine), stage: &dyn Fn(&str)) {
    mark_main();
    stage("loading its file");
    let lib = match Library::open(path) {
        Ok(l) => l,
        Err(message) => {
            say(&ScanLine::Error { message });
            return;
        }
    };
    let descs = lib.descriptors();
    if descs.is_empty() {
        say(&ScanLine::Error {
            message: "It offers no plug-ins.".into(),
        });
        return;
    }
    let named: Vec<ClassInfo> = descs.iter().map(Desc::class).collect();
    say(&ScanLine::Found {
        classes: named.clone(),
    });
    let mut keep = Vec::new();
    for (d, info) in descs.iter().zip(named) {
        match unsafe { ClapPlugin::create(&lib, d, 48_000.0, None, &[], stage) } {
            Ok((plugin, audio, loaded)) => {
                say(&ScanLine::Read {
                    class: ClassInfo {
                        params: loaded.params,
                        latency: loaded.latency,
                        has_editor: loaded.has_editor,
                        instrument: info.instrument || loaded.instrument,
                        sidechain: loaded.sidechain,
                        ..info
                    },
                });
                // Never closed: the process ends instead.
                keep.push((plugin, audio));
            }
            Err(error) => say(&ScanLine::Failed {
                cid: info.cid,
                error,
            }),
        }
    }
    std::mem::forget(keep);
}
