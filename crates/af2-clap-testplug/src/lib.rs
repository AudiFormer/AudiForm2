// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! Two tiny CLAP plug-ins in one file, for AudiForm 2's CLAP hosting
//! tests. Never shipped.
//!
//! - "AF2 CLAP Gain" (`org.audiform.test.gain`): stereo in, stereo out,
//!   16 samples late (64 with "Long Latency" on, which asks the host for a
//!   restart). Controls: Gain (-24..+12 dB, "Main"), Polarity (a switch,
//!   "Main/Extra"), Crash (aborts the process when switched on, "Debug"),
//!   Long Latency ("Debug") and a Bypass the host should hide. Its state
//!   is the gain, polarity and the synth's volume as three `f64`.
//! - "AF2 CLAP Synth" (`org.audiform.test.synth`): a note input (CLAP
//!   notes and MIDI), stereo out: a cosine per held note at the note's
//!   pitch, starting at full height on the note's own frame, amplitude
//!   half the velocity times twice the Volume (0..1, 0.5 by default).
//!   On Windows it has a window (a plain child window, 320 x 200 at 100%)
//!   that asks the host to make it 400 x 260 as soon as it is shown.

#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_void, CStr};

use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::*;
use clap_sys::ext::audio_ports::*;
use clap_sys::ext::latency::*;
use clap_sys::ext::note_ports::*;
use clap_sys::ext::params::*;
use clap_sys::ext::state::*;
use clap_sys::ext::tail::*;
use clap_sys::factory::plugin_factory::*;
use clap_sys::host::clap_host;
use clap_sys::id::{clap_id, CLAP_INVALID_ID};
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::*;
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;

struct Features<const N: usize>([*const c_char; N]);
unsafe impl<const N: usize> Sync for Features<N> {}

static GAIN_FEATURES: Features<4> = Features([
    c"audio-effect".as_ptr(),
    c"utility".as_ptr(),
    c"stereo".as_ptr(),
    std::ptr::null(),
]);
static SYNTH_FEATURES: Features<4> = Features([
    c"instrument".as_ptr(),
    c"synthesizer".as_ptr(),
    c"stereo".as_ptr(),
    std::ptr::null(),
]);

static GAIN_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"org.audiform.test.gain".as_ptr(),
    name: c"AF2 CLAP Gain".as_ptr(),
    vendor: c"AudiForm Tests".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.2.0".as_ptr(),
    description: c"A gain for tests".as_ptr(),
    features: &GAIN_FEATURES.0 as *const [*const c_char; 4] as *const *const c_char,
};
static SYNTH_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"org.audiform.test.synth".as_ptr(),
    name: c"AF2 CLAP Synth".as_ptr(),
    vendor: c"AudiForm Tests".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.2.0".as_ptr(),
    description: c"A synth for tests".as_ptr(),
    features: &SYNTH_FEATURES.0 as *const [*const c_char; 4] as *const *const c_char,
};

// ---- Controls ------------------------------------------------------------------

struct PDef {
    id: u32,
    name: &'static str,
    module: &'static str,
    min: f64,
    max: f64,
    def: f64,
    flags: u32,
}

const SWITCH: u32 = CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE;

const GAIN_PARAMS: &[PDef] = &[
    PDef {
        id: 0,
        name: "Gain",
        module: "Main",
        min: -24.0,
        max: 12.0,
        def: 0.0,
        flags: CLAP_PARAM_IS_AUTOMATABLE,
    },
    PDef {
        id: 1,
        name: "Polarity",
        module: "Main/Extra",
        min: 0.0,
        max: 1.0,
        def: 0.0,
        flags: SWITCH | CLAP_PARAM_IS_ENUM,
    },
    PDef {
        id: 2,
        name: "Crash",
        module: "Debug",
        min: 0.0,
        max: 1.0,
        def: 0.0,
        flags: SWITCH,
    },
    PDef {
        id: 3,
        name: "Long Latency",
        module: "Debug",
        min: 0.0,
        max: 1.0,
        def: 0.0,
        flags: SWITCH,
    },
    PDef {
        id: 4,
        name: "Bypass",
        module: "",
        min: 0.0,
        max: 1.0,
        def: 0.0,
        flags: SWITCH | CLAP_PARAM_IS_BYPASS,
    },
];

const SYNTH_PARAMS: &[PDef] = &[PDef {
    id: 0,
    name: "Volume",
    module: "",
    min: 0.0,
    max: 1.0,
    def: 0.5,
    flags: CLAP_PARAM_IS_AUTOMATABLE,
}];

struct Note {
    key: i16,
    channel: i16,
    amp: f64,
    phase: f64,
    step: f64,
}

#[repr(C)]
struct Plug {
    clap: clap_plugin,
    host: *const clap_host,
    synth: bool,
    rate: f64,
    gain_db: f64,
    polarity: f64,
    long: f64,
    bypass: f64,
    latency: u32,
    delay: Vec<[f32; 2]>,
    pos: usize,
    volume: f64,
    notes: Vec<Note>,
    /// The window: its child window (an HWND), size and scale.
    gui_hwnd: isize,
    gui_size: (u32, u32),
    gui_scale: f64,
}

impl Plug {
    fn params(&self) -> &'static [PDef] {
        if self.synth {
            SYNTH_PARAMS
        } else {
            GAIN_PARAMS
        }
    }

    fn get(&self, id: u32) -> Option<f64> {
        Some(match (self.synth, id) {
            (true, 0) => self.volume,
            (false, 0) => self.gain_db,
            (false, 1) => self.polarity,
            (false, 2) => 0.0,
            (false, 3) => self.long,
            (false, 4) => self.bypass,
            _ => return None,
        })
    }

    fn set(&mut self, id: u32, v: f64) {
        match (self.synth, id) {
            (true, 0) => self.volume = v.clamp(0.0, 1.0),
            (false, 0) => self.gain_db = v.clamp(-24.0, 12.0),
            (false, 1) => self.polarity = v.round(),
            (false, 2) if v >= 0.5 => std::process::abort(),
            (false, 3) => {
                self.long = v.round();
                let want = self.wanted_latency();
                if want != self.latency && !self.host.is_null() {
                    // Latency changes only while deactivated.
                    unsafe {
                        if let Some(r) = (*self.host).request_restart {
                            r(self.host);
                        }
                    }
                }
            }
            (false, 4) => self.bypass = v.round(),
            _ => {}
        }
    }

    fn wanted_latency(&self) -> u32 {
        if self.synth {
            0
        } else if self.long >= 0.5 {
            64
        } else {
            16
        }
    }

    unsafe fn event(&mut self, h: *const clap_event_header) {
        let Some(e) = h.as_ref() else {
            return;
        };
        if e.space_id != CLAP_CORE_EVENT_SPACE_ID {
            return;
        }
        match e.type_ {
            CLAP_EVENT_PARAM_VALUE => {
                let p = &*(h as *const clap_event_param_value);
                self.set(p.param_id, p.value);
            }
            CLAP_EVENT_NOTE_ON => {
                let n = &*(h as *const clap_event_note);
                self.note_on(n.key, n.channel, n.velocity, 0.0);
            }
            CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE => {
                let n = &*(h as *const clap_event_note);
                self.notes
                    .retain(|x| !(x.key == n.key && (n.channel < 0 || x.channel == n.channel)));
            }
            CLAP_EVENT_NOTE_EXPRESSION => {
                let x = &*(h as *const clap_event_note_expression);
                if x.expression_id == CLAP_NOTE_EXPRESSION_TUNING {
                    let rate = self.rate;
                    for n in self.notes.iter_mut().filter(|n| n.key == x.key) {
                        n.step = step(n.key as f64 + x.value, rate);
                    }
                }
            }
            CLAP_EVENT_MIDI => {
                let m = &*(h as *const clap_event_midi);
                let (st, k, v) = (m.data[0] & 0xf0, m.data[1] as i16, m.data[2]);
                let ch = (m.data[0] & 15) as i16;
                match st {
                    0x90 if v > 0 => self.note_on(k, ch, f64::from(v) / 127.0, 0.0),
                    0x80 | 0x90 => self.notes.retain(|x| !(x.key == k && x.channel == ch)),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn note_on(&mut self, key: i16, channel: i16, velocity: f64, tuning: f64) {
        if !self.synth {
            return;
        }
        self.notes
            .retain(|x| !(x.key == key && x.channel == channel));
        self.notes.push(Note {
            key,
            channel,
            amp: velocity * 0.5,
            phase: 0.0,
            step: step(key as f64 + tuning, self.rate),
        });
    }
}

fn step(key: f64, rate: f64) -> f64 {
    let f = 440.0 * 2f64.powf((key - 69.0) / 12.0);
    std::f64::consts::TAU * f / rate.max(1.0)
}

unsafe fn me<'a>(p: *const clap_plugin) -> &'a mut Plug {
    &mut *((*p).plugin_data as *mut Plug)
}

fn put_str(dst: &mut [c_char], s: &str) {
    let n = s.len().min(dst.len().saturating_sub(1));
    for (d, b) in dst.iter_mut().zip(s.bytes().take(n)) {
        *d = b as c_char;
    }
    if let Some(z) = dst.get_mut(n) {
        *z = 0;
    }
}

// ---- The plug-in's calls -----------------------------------------------------------

unsafe extern "C" fn p_init(_p: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn p_destroy(p: *const clap_plugin) {
    drop(Box::from_raw((*p).plugin_data as *mut Plug));
}

unsafe extern "C" fn p_activate(p: *const clap_plugin, rate: f64, _min: u32, _max: u32) -> bool {
    let me = me(p);
    me.rate = rate;
    me.latency = me.wanted_latency();
    me.delay = vec![[0.0; 2]; me.latency.max(1) as usize];
    me.pos = 0;
    true
}

unsafe extern "C" fn p_deactivate(_p: *const clap_plugin) {}

unsafe extern "C" fn p_start(_p: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn p_stop(_p: *const clap_plugin) {}

unsafe extern "C" fn p_reset(p: *const clap_plugin) {
    let me = me(p);
    me.delay.iter_mut().for_each(|d| *d = [0.0; 2]);
    me.notes.clear();
}

unsafe extern "C" fn p_process(
    p: *const clap_plugin,
    pr: *const clap_process,
) -> clap_process_status {
    let me = me(p);
    let pr = &*pr;
    let n = pr.frames_count as usize;
    let evs = &*pr.in_events;
    let count = evs.size.map_or(0, |s| s(pr.in_events));
    let mut next = 0u32;
    if pr.audio_outputs_count == 0 {
        return CLAP_PROCESS_ERROR;
    }
    let out = &*pr.audio_outputs;
    let (ol, or) = (*out.data32, *out.data32.add(1));
    let input = (pr.audio_inputs_count > 0).then(|| {
        let i = &*pr.audio_inputs;
        (*i.data32 as *const f32, *i.data32.add(1) as *const f32)
    });
    for f in 0..n {
        while next < count {
            let h = evs.get.map_or(std::ptr::null(), |g| g(pr.in_events, next));
            if h.is_null() || (*h).time as usize > f {
                break;
            }
            me.event(h);
            next += 1;
        }
        if me.synth {
            let mut s = 0.0;
            for note in &mut me.notes {
                s += note.amp * note.phase.cos();
                note.phase += note.step;
            }
            let v = (s * me.volume * 2.0) as f32;
            *ol.add(f) = v;
            *or.add(f) = v;
        } else {
            let (l, r) = input.map_or((0.0, 0.0), |(a, b)| (*a.add(f), *b.add(f)));
            let mut g = 10f64.powf(me.gain_db / 20.0) as f32;
            if me.polarity >= 0.5 {
                g = -g;
            }
            if me.bypass >= 0.5 {
                g = 1.0;
            }
            if me.latency == 0 {
                *ol.add(f) = l * g;
                *or.add(f) = r * g;
            } else {
                let d = me.delay[me.pos];
                *ol.add(f) = d[0];
                *or.add(f) = d[1];
                me.delay[me.pos] = [l * g, r * g];
                me.pos = (me.pos + 1) % me.delay.len();
            }
        }
    }
    while next < count {
        me.event(evs.get.map_or(std::ptr::null(), |g| g(pr.in_events, next)));
        next += 1;
    }
    CLAP_PROCESS_CONTINUE
}

unsafe extern "C" fn p_on_main(_p: *const clap_plugin) {}

// ---- Extensions ----------------------------------------------------------------

unsafe extern "C" fn ports_count(p: *const clap_plugin, is_input: bool) -> u32 {
    if is_input && me(p).synth {
        0
    } else {
        1
    }
}

unsafe extern "C" fn ports_get(
    p: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    if index != 0 || (is_input && me(p).synth) {
        return false;
    }
    let i = &mut *info;
    i.id = 0;
    put_str(&mut i.name, "Main");
    i.flags = CLAP_AUDIO_PORT_IS_MAIN;
    i.channel_count = 2;
    i.port_type = CLAP_PORT_STEREO.as_ptr();
    i.in_place_pair = if me(p).synth { CLAP_INVALID_ID } else { 0 };
    true
}

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(ports_count),
    get: Some(ports_get),
};

unsafe extern "C" fn notes_count(p: *const clap_plugin, is_input: bool) -> u32 {
    u32::from(is_input && me(p).synth)
}

unsafe extern "C" fn notes_get(
    p: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_note_port_info,
) -> bool {
    if index != 0 || !is_input || !me(p).synth {
        return false;
    }
    let i = &mut *info;
    i.id = 0;
    i.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    i.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    put_str(&mut i.name, "Notes");
    true
}

static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports {
    count: Some(notes_count),
    get: Some(notes_get),
};

unsafe extern "C" fn latency_get(p: *const clap_plugin) -> u32 {
    me(p).latency
}

static LATENCY: clap_plugin_latency = clap_plugin_latency {
    get: Some(latency_get),
};

unsafe extern "C" fn tail_get(_p: *const clap_plugin) -> u32 {
    0
}

static TAIL: clap_plugin_tail = clap_plugin_tail {
    get: Some(tail_get),
};

unsafe extern "C" fn params_count(p: *const clap_plugin) -> u32 {
    me(p).params().len() as u32
}

unsafe extern "C" fn params_info(
    p: *const clap_plugin,
    index: u32,
    info: *mut clap_param_info,
) -> bool {
    let Some(d) = me(p).params().get(index as usize) else {
        return false;
    };
    let i = &mut *info;
    i.id = d.id;
    i.flags = d.flags;
    i.cookie = std::ptr::null_mut();
    put_str(&mut i.name, d.name);
    put_str(&mut i.module, d.module);
    i.min_value = d.min;
    i.max_value = d.max;
    i.default_value = d.def;
    true
}

unsafe extern "C" fn params_value(p: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    match me(p).get(id) {
        Some(v) => {
            *out = v;
            true
        }
        None => false,
    }
}

unsafe extern "C" fn params_to_text(
    p: *const clap_plugin,
    id: clap_id,
    v: f64,
    buf: *mut c_char,
    cap: u32,
) -> bool {
    let synth = me(p).synth;
    let on_off = |v: f64| if v >= 0.5 { "On" } else { "Off" }.to_string();
    let t = match (synth, id) {
        (true, 0) => format!("{:.0} %", v * 100.0),
        (false, 0) => format!("{v:+.1} dB"),
        (false, 1) => if v >= 0.5 { "Inverted" } else { "Normal" }.to_string(),
        (false, 2..=4) => on_off(v),
        _ => return false,
    };
    put_str(std::slice::from_raw_parts_mut(buf, cap as usize), &t);
    true
}

unsafe extern "C" fn params_from_text(
    _p: *const clap_plugin,
    _id: clap_id,
    text: *const c_char,
    out: *mut f64,
) -> bool {
    let s = CStr::from_ptr(text).to_string_lossy();
    let num: String = s
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
        .collect();
    match num.parse::<f64>() {
        Ok(v) => {
            *out = v;
            true
        }
        Err(_) => false,
    }
}

unsafe extern "C" fn params_flush(
    p: *const clap_plugin,
    inp: *const clap_input_events,
    _out: *const clap_output_events,
) {
    let me = me(p);
    let Some(l) = inp.as_ref() else {
        return;
    };
    let n = l.size.map_or(0, |s| s(inp));
    for k in 0..n {
        me.event(l.get.map_or(std::ptr::null(), |g| g(inp, k)));
    }
}

static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info),
    get_value: Some(params_value),
    value_to_text: Some(params_to_text),
    text_to_value: Some(params_from_text),
    flush: Some(params_flush),
};

unsafe extern "C" fn state_save(p: *const clap_plugin, s: *const clap_ostream) -> bool {
    let me = me(p);
    let mut b = Vec::with_capacity(24);
    for v in [me.gain_db, me.polarity, me.volume] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    let Some(w) = (*s).write else {
        return false;
    };
    let mut at = 0;
    while at < b.len() {
        let n = w(s, b[at..].as_ptr().cast(), (b.len() - at) as u64);
        if n <= 0 {
            return false;
        }
        at += n as usize;
    }
    true
}

unsafe extern "C" fn state_load(p: *const clap_plugin, s: *const clap_istream) -> bool {
    let Some(r) = (*s).read else {
        return false;
    };
    let mut b = [0u8; 24];
    let mut at = 0;
    while at < b.len() {
        let n = r(s, b[at..].as_mut_ptr().cast(), (b.len() - at) as u64);
        if n <= 0 {
            return false;
        }
        at += n as usize;
    }
    let f = |k: usize| f64::from_le_bytes(b[k * 8..k * 8 + 8].try_into().unwrap());
    let me = me(p);
    me.gain_db = f(0);
    me.polarity = f(1);
    me.volume = f(2);
    true
}

static STATE: clap_plugin_state = clap_plugin_state {
    save: Some(state_save),
    load: Some(state_load),
};

unsafe extern "C" fn p_extension(p: *const clap_plugin, id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(id);
    let synth = me(p).synth;
    fn ptr<T>(x: &'static T) -> *const c_void {
        x as *const T as *const c_void
    }
    if id == CLAP_EXT_AUDIO_PORTS {
        ptr(&AUDIO_PORTS)
    } else if id == CLAP_EXT_NOTE_PORTS && synth {
        ptr(&NOTE_PORTS)
    } else if id == CLAP_EXT_LATENCY {
        ptr(&LATENCY)
    } else if id == CLAP_EXT_TAIL {
        ptr(&TAIL)
    } else if id == CLAP_EXT_PARAMS {
        ptr(&PARAMS)
    } else if id == clap_sys::ext::gui::CLAP_EXT_GUI && synth && cfg!(windows) {
        gui::ext()
    } else if id == CLAP_EXT_STATE {
        ptr(&STATE)
    } else {
        std::ptr::null()
    }
}

// ---- Factory and entry ---------------------------------------------------------------

unsafe extern "C" fn f_count(_f: *const clap_plugin_factory) -> u32 {
    2
}

unsafe extern "C" fn f_desc(
    _f: *const clap_plugin_factory,
    i: u32,
) -> *const clap_plugin_descriptor {
    match i {
        0 => &GAIN_DESC,
        1 => &SYNTH_DESC,
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn f_create(
    _f: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    let id = CStr::from_ptr(id);
    let (desc, synth) = if id == CStr::from_ptr(GAIN_DESC.id) {
        (&GAIN_DESC, false)
    } else if id == CStr::from_ptr(SYNTH_DESC.id) {
        (&SYNTH_DESC, true)
    } else {
        return std::ptr::null();
    };
    let plug = Box::into_raw(Box::new(Plug {
        clap: clap_plugin {
            desc,
            plugin_data: std::ptr::null_mut(),
            init: Some(p_init),
            destroy: Some(p_destroy),
            activate: Some(p_activate),
            deactivate: Some(p_deactivate),
            start_processing: Some(p_start),
            stop_processing: Some(p_stop),
            reset: Some(p_reset),
            process: Some(p_process),
            get_extension: Some(p_extension),
            on_main_thread: Some(p_on_main),
        },
        host,
        synth,
        rate: 48_000.0,
        gain_db: 0.0,
        polarity: 0.0,
        long: 0.0,
        bypass: 0.0,
        latency: if synth { 0 } else { 16 },
        delay: Vec::new(),
        pos: 0,
        volume: 0.5,
        notes: Vec::new(),
        gui_hwnd: 0,
        gui_size: (320, 200),
        gui_scale: 1.0,
    }));
    (*plug).clap.plugin_data = plug.cast();
    &(*plug).clap
}

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(f_count),
    get_plugin_descriptor: Some(f_desc),
    create_plugin: Some(f_create),
};

unsafe extern "C" fn e_init(_path: *const c_char) -> bool {
    true
}

unsafe extern "C" fn e_deinit() {}

unsafe extern "C" fn e_factory(id: *const c_char) -> *const c_void {
    if CStr::from_ptr(id) == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const clap_plugin_factory as *const c_void
    } else {
        std::ptr::null()
    }
}

#[allow(non_upper_case_globals)]
#[no_mangle]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(e_init),
    deinit: Some(e_deinit),
    get_factory: Some(e_factory),
};

// ---- The synth's window (Windows) -------------------------------------------------

#[cfg(windows)]
mod gui {
    use super::{me, Plug};
    use clap_sys::ext::gui::*;
    use clap_sys::plugin::clap_plugin;
    use std::ffi::{c_char, c_void, CStr};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub fn ext() -> *const c_void {
        &GUI as *const clap_plugin_gui as *const c_void
    }

    unsafe fn win32(api: *const c_char, floating: bool) -> bool {
        !api.is_null() && CStr::from_ptr(api) == CLAP_WINDOW_API_WIN32 && !floating
    }

    unsafe extern "C" fn supported(
        _p: *const clap_plugin,
        api: *const c_char,
        floating: bool,
    ) -> bool {
        win32(api, floating)
    }

    unsafe extern "C" fn preferred(
        _p: *const clap_plugin,
        api: *mut *const c_char,
        floating: *mut bool,
    ) -> bool {
        *api = CLAP_WINDOW_API_WIN32.as_ptr();
        *floating = false;
        true
    }

    unsafe extern "C" fn create(
        _p: *const clap_plugin,
        api: *const c_char,
        floating: bool,
    ) -> bool {
        win32(api, floating)
    }

    unsafe extern "C" fn destroy(p: *const clap_plugin) {
        let me = me(p);
        if me.gui_hwnd != 0 {
            DestroyWindow(me.gui_hwnd as HWND);
            me.gui_hwnd = 0;
        }
    }

    unsafe extern "C" fn set_scale(p: *const clap_plugin, scale: f64) -> bool {
        let me = me(p);
        me.gui_scale = scale.max(0.5);
        let s = me.gui_scale;
        me.gui_size = ((320.0 * s) as u32, (200.0 * s) as u32);
        true
    }

    unsafe extern "C" fn get_size(p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
        let me = me(p);
        (*w, *h) = me.gui_size;
        true
    }

    unsafe extern "C" fn can_resize(_p: *const clap_plugin) -> bool {
        true
    }

    unsafe extern "C" fn hints(_p: *const clap_plugin, h: *mut clap_gui_resize_hints) -> bool {
        *h = clap_gui_resize_hints {
            can_resize_horizontally: true,
            can_resize_vertically: true,
            preserve_aspect_ratio: false,
            aspect_ratio_width: 0,
            aspect_ratio_height: 0,
        };
        true
    }

    unsafe extern "C" fn adjust(_p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
        *w = (*w).max(100);
        *h = (*h).max(80);
        true
    }

    unsafe fn place(me: &Plug) {
        if me.gui_hwnd != 0 {
            MoveWindow(
                me.gui_hwnd as HWND,
                0,
                0,
                me.gui_size.0 as i32,
                me.gui_size.1 as i32,
                1,
            );
        }
    }

    unsafe extern "C" fn set_size(p: *const clap_plugin, w: u32, h: u32) -> bool {
        let me = me(p);
        me.gui_size = (w, h);
        place(me);
        true
    }

    unsafe extern "C" fn set_parent(p: *const clap_plugin, win: *const clap_window) -> bool {
        let me = me(p);
        let parent = (*win).specific.win32 as HWND;
        let class: Vec<u16> = "Static\0".encode_utf16().collect();
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            me.gui_size.0 as i32,
            me.gui_size.1 as i32,
            parent,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        me.gui_hwnd = h as isize;
        !h.is_null()
    }

    unsafe extern "C" fn set_transient(_p: *const clap_plugin, _w: *const clap_window) -> bool {
        false
    }

    unsafe extern "C" fn suggest_title(_p: *const clap_plugin, _t: *const c_char) {}

    unsafe extern "C" fn show(p: *const clap_plugin) -> bool {
        let me = me(p);
        if me.gui_hwnd != 0 {
            ShowWindow(me.gui_hwnd as HWND, SW_SHOW);
        }
        // Bigger, please: the host resizes its window and then this one.
        if !me.host.is_null() {
            let host = &*me.host;
            if let Some(get) = host.get_extension {
                let g = get(me.host, CLAP_EXT_GUI.as_ptr()) as *const clap_host_gui;
                if let Some(r) = g.as_ref().and_then(|g| g.request_resize) {
                    let s = me.gui_scale;
                    r(me.host, (400.0 * s) as u32, (260.0 * s) as u32);
                }
            }
        }
        true
    }

    unsafe extern "C" fn hide(p: *const clap_plugin) -> bool {
        let me = me(p);
        if me.gui_hwnd != 0 {
            ShowWindow(me.gui_hwnd as HWND, SW_HIDE);
        }
        true
    }

    static GUI: clap_plugin_gui = clap_plugin_gui {
        is_api_supported: Some(supported),
        get_preferred_api: Some(preferred),
        create: Some(create),
        destroy: Some(destroy),
        set_scale: Some(set_scale),
        get_size: Some(get_size),
        can_resize: Some(can_resize),
        get_resize_hints: Some(hints),
        adjust_size: Some(adjust),
        set_size: Some(set_size),
        set_parent: Some(set_parent),
        set_transient: Some(set_transient),
        suggest_title: Some(suggest_title),
        show: Some(show),
        hide: Some(hide),
    };
}

#[cfg(not(windows))]
mod gui {
    pub fn ext() -> *const std::ffi::c_void {
        std::ptr::null()
    }
}
