// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Plug-ins as effects in a chain.
//!
//! The audio thread never waits on a plug-in. Each running plug-in (an
//! [`Instance`]) has a pump thread that talks to its host process; the
//! audio thread hands it samples through a lock-free ring and takes back
//! what came out [`Instance::pipeline`] frames earlier. That buffer is a
//! fixed delay, reported as latency with the plug-in's own, so the mix
//! can line it up. When the plug-in is late (its window opening, a
//! licence check) or stopped, the dry sound delayed by the same amount
//! plays instead, so the track stays in time.
//!
//! Offline renders (exports, Apply) start a copy of their own with no
//! buffer, and wait for every block.
//!
//! One copy runs per slot (by the id in its data), kept across chain
//! rebuilds, stops and starts, so its window and inner state carry on.
//!
//! Instruments ([`VstInstrument`]) go the same way, with note and
//! controller events riding along with each block and silence as their
//! input (the "dry" sound of an instrument that is late or stopped is
//! silence). A MIDI keyboard plays a copy of its own (its key ends in
//! [`KEYS`]) with a shorter buffer, so playing feels immediate.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::Thread;
use std::time::{Duration, Instant};

use af2_core::plugin::PluginData;
use af2_core::EffectSlot;
use af2_dsp::instrument::{Instrument, Timed, Use};
use af2_dsp::live::Live;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::client::{Conn, Event, Late, Plug, HUNG, LOAD_TIMEOUT, PROCESS_TIMEOUT};
use crate::protocol::Request;
use crate::registry::{Found, Registry};

/// The live buffer when the app has not set one (frames).
pub const PIPELINE_DEFAULT: usize = 1024;
/// The shortest buffer of a copy played from a MIDI keyboard (frames).
pub const KEYS_PIPELINE_MIN: usize = 256;
/// Ends the key of a copy played from a MIDI keyboard (an instrument or
/// an effect after it), apart from playback's copy of the same slot.
pub const KEYS: &str = "#keys";
/// Events the ring to a pump holds.
const EVENT_RING: usize = 1 << 13;
/// Automated control values the ring to a pump holds.
const PARAM_RING: usize = 1 << 12;
/// Automated control values one slot gathers for its next block.
const MAX_AUTO: usize = 512;
/// How long an export's instrument copy plays silence first, so one that
/// loads its sounds in the background has them (seconds of audio).
pub const WARMUP_SECS: f64 = 2.5;
/// The longest an export waits for an instrument's sounds to come in.
pub const READY_TIMEOUT: Duration = Duration::from_secs(20);
/// Samples the rings between the audio thread and a pump hold (frames).
const RING_FRAMES: usize = 1 << 15;
/// The dry delay line (frames, a power of two).
const DRY_FRAMES: usize = 1 << 16;
const DRY_MASK: usize = DRY_FRAMES - 1;
/// A pause this long between blocks (stopped, bypassed) starts the
/// buffer afresh.
const GAP: Duration = Duration::from_millis(250);
/// A control moved in the plug-in's window this recently is not sent back.
const TURNING: Duration = Duration::from_millis(1500);
/// Late for this long: the plug-in is hung, and its process is ended.
const STALL_LIMIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
struct InMeta {
    gen: u32,
    frames: u32,
    keyed: bool,
    /// Note events that go with the block (in the event ring).
    events: u32,
    /// Automated control values that go with the block (in the param
    /// ring).
    params: u32,
    /// The input is silence (an instrument): not sent to the host.
    silent: bool,
    /// The block's timeline position and whether it plays, when known.
    time: Option<(f64, bool)>,
}

#[derive(Clone, Copy)]
struct OutMeta {
    gen: u32,
    frames: u32,
    /// The plug-in did not run: take the dry sound for these frames.
    dry: bool,
}

/// Blocks any plug-in copy gave dry (or silence, for an instrument)
/// because its pump was behind: what is heard as a stutter. Read by
/// tests and diagnostics.
pub static LATE_BLOCKS: AtomicU64 = AtomicU64::new(0);

/// The audio thread's end of the buffer.
struct AudioSide {
    in_data: Producer<f32>,
    in_meta: Producer<InMeta>,
    in_events: Producer<Timed>,
    in_params: Producer<(u32, f64)>,
    out_data: Consumer<f32>,
    out_meta: Consumer<OutMeta>,
    cur: Option<(OutMeta, usize)>,
    gen: u32,
    /// Frames still to give as silence while the buffer fills.
    fill: usize,
    /// Frames of the current run given dry because the plug-in was late;
    /// dropped when they arrive.
    owed: usize,
    dry: Vec<f32>,
    dry_w: usize,
    last: Option<Instant>,
    pipeline: usize,
}

/// The pump's end.
struct PumpSide {
    in_data: Consumer<f32>,
    in_meta: Consumer<InMeta>,
    in_events: Consumer<Timed>,
    in_params: Consumer<(u32, f64)>,
    out_data: Producer<f32>,
    out_meta: Producer<OutMeta>,
}

fn rings(pipeline: usize) -> (AudioSide, PumpSide) {
    let (ip, ic) = RingBuffer::<f32>::new(RING_FRAMES * 4);
    let (imp, imc) = RingBuffer::<InMeta>::new(512);
    let (op, oc) = RingBuffer::<f32>::new(RING_FRAMES * 2);
    let (omp, omc) = RingBuffer::<OutMeta>::new(512);
    let (iep, iec) = RingBuffer::<Timed>::new(EVENT_RING);
    let (ipp, ipc) = RingBuffer::<(u32, f64)>::new(PARAM_RING);
    (
        AudioSide {
            in_data: ip,
            in_meta: imp,
            in_events: iep,
            in_params: ipp,
            out_data: oc,
            out_meta: omc,
            cur: None,
            gen: 0,
            fill: pipeline,
            owed: 0,
            dry: vec![0.0; DRY_FRAMES * 2],
            dry_w: 0,
            last: None,
            pipeline,
        },
        PumpSide {
            in_data: ic,
            in_meta: imc,
            in_events: iec,
            in_params: ipc,
            out_data: op,
            out_meta: omp,
        },
    )
}

fn discard(c: &mut Consumer<f32>, n: usize) {
    let n = n.min(c.slots());
    if let Ok(ch) = c.read_chunk(n) {
        ch.commit_all();
    }
}

impl AudioSide {
    /// Starts a fresh run: what is still in flight is dropped as it comes.
    fn restart(&mut self, shared_gen: &AtomicU32) {
        self.gen = self.gen.wrapping_add(1);
        shared_gen.store(self.gen, Ordering::Release);
        self.fill = self.pipeline;
        self.owed = 0;
        self.dry.fill(0.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn process(
        &mut self,
        l: &mut [f32],
        r: &mut [f32],
        key: Option<(&[f32], &[f32])>,
        latency: usize,
        offline: bool,
        pump: Option<&Thread>,
        shared_gen: &AtomicU32,
        events: &[Timed],
        params: &[(u32, f64)],
        silent: bool,
        time: Option<(f64, bool)>,
    ) -> bool {
        let n = l.len().min(r.len());
        let now = Instant::now();
        if !offline && self.last.is_some_and(|t| now.duration_since(t) > GAP) {
            self.restart(shared_gen);
        }
        self.last = Some(now);
        let base = self.dry_w;
        for i in 0..n {
            let w = (base + i) & DRY_MASK;
            self.dry[w * 2] = l[i];
            self.dry[w * 2 + 1] = r[i];
        }
        self.dry_w = base.wrapping_add(n);
        let total = (self.pipeline + latency).min(DRY_FRAMES - protocol_block() - 1);
        // Hand the block to the pump (an instrument's events first: the
        // pump reads them once it has the block's description).
        let room = self.in_data.slots() >= n * 4
            && self.in_meta.slots() >= 1
            && self.in_events.slots() >= events.len()
            && self.in_params.slots() >= params.len();
        let sent = if room {
            if let Ok(ch) = self.in_params.write_chunk_uninit(params.len()) {
                ch.fill_from_iter(params.iter().copied());
            }
            if let Ok(ch) = self.in_events.write_chunk_uninit(events.len()) {
                ch.fill_from_iter(
                    events
                        .iter()
                        .map(|e| Timed {
                            offset: e.offset.min(n.saturating_sub(1) as u32),
                            event: e.event,
                        }),
                );
            }
            if let Ok(chunk) = self.in_data.write_chunk_uninit(n * 4) {
                let (kl, kr) = key.unwrap_or((&[], &[]));
                chunk.fill_from_iter((0..n).flat_map(|i| {
                    [
                        l[i],
                        r[i],
                        kl.get(i).copied().unwrap_or(0.0),
                        kr.get(i).copied().unwrap_or(0.0),
                    ]
                }));
                let _ = self.in_meta.push(InMeta {
                    gen: self.gen,
                    frames: n as u32,
                    keyed: key.is_some(),
                    events: events.len() as u32,
                    params: params.len() as u32,
                    silent,
                    time,
                });
                true
            } else {
                false
            }
        } else {
            false
        };
        if let Some(t) = pump {
            t.unpark();
        }
        if !sent {
            // The pump is far behind: start afresh, dry for now.
            LATE_BLOCKS.fetch_add(1, Ordering::Relaxed);
            self.restart(shared_gen);
            self.give_dry(l, r, 0, n, base, total);
            return false;
        }
        let deadline = offline.then(|| now + PROCESS_TIMEOUT);
        let mut i = 0;
        while i < n {
            if self.fill > 0 {
                let k = self.fill.min(n - i);
                l[i..i + k].fill(0.0);
                r[i..i + k].fill(0.0);
                self.fill -= k;
                i += k;
                continue;
            }
            let (m, rem) = match self.cur {
                Some(c) => c,
                None => match self.out_meta.pop() {
                    Ok(m) => (m, m.frames as usize),
                    Err(_) => {
                        if let Some(d) = deadline {
                            if Instant::now() < d {
                                if let Some(t) = pump {
                                    t.unpark();
                                }
                                std::thread::sleep(Duration::from_micros(100));
                                continue;
                            }
                        }
                        // Late: dry, and drop these frames when they come.
                        LATE_BLOCKS.fetch_add(1, Ordering::Relaxed);
                        self.give_dry(l, r, i, n, base, total);
                        self.owed += n - i;
                        return true;
                    }
                },
            };
            if m.gen != self.gen {
                discard(&mut self.out_data, rem * 2);
                self.cur = None;
                continue;
            }
            if self.owed > 0 {
                let d = self.owed.min(rem);
                discard(&mut self.out_data, d * 2);
                self.owed -= d;
                self.cur = (rem > d).then_some((m, rem - d));
                continue;
            }
            let k = rem.min(n - i);
            if m.dry {
                discard(&mut self.out_data, k * 2);
                self.give_dry(l, r, i, i + k, base, total);
            } else if let Ok(ch) = self.out_data.read_chunk(k * 2) {
                let (a, b) = ch.as_slices();
                for j in 0..k {
                    let at = |x: usize| if x < a.len() { a[x] } else { b[x - a.len()] };
                    l[i + j] = at(j * 2);
                    r[i + j] = at(j * 2 + 1);
                }
                ch.commit_all();
            } else {
                self.give_dry(l, r, i, i + k, base, total);
            }
            i += k;
            self.cur = (rem > k).then_some((m, rem - k));
        }
        true
    }

    /// Frames `from..to` of the block that started at dry frame `base`,
    /// as the dry sound `total` frames earlier.
    fn give_dry(
        &self,
        l: &mut [f32],
        r: &mut [f32],
        from: usize,
        to: usize,
        base: usize,
        total: usize,
    ) {
        for i in from..to {
            let at = base.wrapping_add(i).wrapping_sub(total) & DRY_MASK;
            l[i] = self.dry[at * 2];
            r[i] = self.dry[at * 2 + 1];
        }
    }
}

fn protocol_block() -> usize {
    crate::protocol::MAX_BLOCK
}

/// Where a running copy stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Starting,
    Running,
    /// Crashed, hung or could not start; the reason in words.
    Stopped(String),
}

/// What the app hears from running plug-ins.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Edited {
        id: u32,
        value: f64,
    },
    BeginEdit(u32),
    EndEdit(u32),
    /// Fresh settings (base64), fetched after the plug-in changed them.
    State(String),
    Latency(u32),
    EditorClosed,
    BypassPicked(bool),
    /// Apply (or Add to Rack) on the plug-in's window.
    KeyPicked {
        add: bool,
    },
    /// Space in the plug-in's window: play or stop (true: record).
    Space(bool),
    Started,
    Stopped(String),
    /// A request (opening the window) failed.
    Error(String),
}

/// One running copy of a plug-in.
pub struct Instance {
    pub key: String,
    pub cid: String,
    pub name: String,
    pub vendor: String,
    pub rate: u32,
    pub offline: bool,
    pub sidechain: bool,
    /// An ARA plug-in on this track (its copy is bound to its maker's
    /// document and plays the track's clips itself).
    pub ara: Option<u64>,
    bundle: PathBuf,
    plug: Mutex<Option<Arc<Plug>>>,
    status: Mutex<Status>,
    audio: Mutex<AudioSide>,
    gen: AtomicU32,
    pub pipeline: usize,
    latency: AtomicU32,
    keyed_latency: AtomicU32,
    pending: Mutex<Vec<(u32, f64)>>,
    /// The values the plug-in has (sent or reported).
    known: Mutex<HashMap<u32, f64>>,
    /// The settings last fetched from or given to it.
    last_state: Mutex<Option<String>>,
    /// When each control last moved in the plug-in's own window.
    turned: Mutex<HashMap<u32, Instant>>,
    notices: Mutex<Vec<Notice>>,
    pump: OnceLock<Thread>,
    quit: AtomicBool,
    /// When the plug-in last processed live (ns since the manager began).
    pub editor_open: AtomicBool,
    params: Mutex<Vec<crate::protocol::ParamInfo>>,
    /// The MIDI controllers it takes (bits; 130 of them), once started.
    controllers: [AtomicU64; 3],
    controllers_known: AtomicBool,
    /// A copy of another's settings is on its way (see [`Instance::mirror`]).
    mirroring: AtomicBool,
    /// Has had another copy's settings at least once since it started.
    pub mirrored: AtomicBool,
    /// It words its values (a CLAP plug-in), once started.
    texts: AtomicBool,
    text_cache: Mutex<TextCache>,
}

/// Value texts asked of the plug-in: (id, value bits) to its words
/// (empty: it has none), and those still to ask for.
#[derive(Default)]
struct TextCache {
    have: HashMap<(u32, u64), String>,
    want: Vec<(u32, f64)>,
    busy: bool,
}

/// Value texts kept per running copy before the list starts again.
const TEXTS_KEPT: usize = 8192;

impl Instance {
    /// Whether it takes MIDI controller `c` (sustain, mod wheel, pitch
    /// bend...). True until it has started and said.
    pub fn takes(&self, c: u8) -> bool {
        if !self.controllers_known.load(Ordering::Relaxed) {
            return true;
        }
        let c = c as usize;
        c < 192 && self.controllers[c / 64].load(Ordering::Relaxed) & (1 << (c % 64)) != 0
    }

    fn set_controllers(&self, list: &[u8]) {
        let mut bits = [0u64; 3];
        for &c in list {
            let c = c as usize;
            if c < 192 {
                bits[c / 64] |= 1 << (c % 64);
            }
        }
        for (a, b) in self.controllers.iter().zip(bits) {
            a.store(b, Ordering::Relaxed);
        }
        self.controllers_known.store(true, Ordering::Relaxed);
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn running(&self) -> bool {
        self.status() == Status::Running
    }

    /// The plug-in's bundle.
    pub fn bundle(&self) -> &PathBuf {
        &self.bundle
    }

    /// Feeds a piece of a fast capture through this copy (see
    /// [`Plug::capture`]).
    pub fn capture(&self, start: u64, samples: &[f32], last: bool) -> Result<(), String> {
        match self.plug() {
            Some(p) => p.capture(start, samples, last),
            None => Err(format!("{} isn't running.", self.name)),
        }
    }

    pub fn plug(&self) -> Option<Arc<Plug>> {
        self.plug.lock().unwrap().clone()
    }

    /// The plug-in's own latency (keyed or not) plus the live buffer.
    pub fn total_latency(&self, keyed: bool) -> usize {
        let own = if keyed && self.sidechain {
            self.keyed_latency.load(Ordering::Relaxed)
        } else {
            self.latency.load(Ordering::Relaxed)
        };
        self.pipeline + own as usize
    }

    pub fn plugin_latency(&self) -> u32 {
        self.latency.load(Ordering::Relaxed)
    }

    /// Its controls, as it reported them when it started (the scan's
    /// until then).
    pub fn params(&self) -> Vec<crate::protocol::ParamInfo> {
        self.params.lock().unwrap().clone()
    }

    /// A new control value from the app; it goes with the next block.
    pub fn set_param(&self, id: u32, v: f64) {
        self.known.lock().unwrap().insert(id, v);
        let mut p = self.pending.lock().unwrap();
        p.retain(|(i, _)| *i != id);
        p.push((id, v));
        drop(p);
        if let Some(t) = self.pump.get() {
            t.unpark();
        }
    }

    /// The control last moved in the plug-in's own window, and when.
    pub fn last_turned(&self) -> Option<(u32, Instant)> {
        self.turned
            .lock()
            .unwrap()
            .iter()
            .max_by_key(|(_, t)| **t)
            .map(|(id, t)| (*id, *t))
    }

    pub fn value(&self, id: u32) -> Option<f64> {
        self.known.lock().unwrap().get(&id).copied()
    }

    /// Whether the plug-in words its values (see [`Instance::value_text`]).
    pub fn words_values(&self) -> bool {
        self.texts.load(Ordering::Relaxed) && self.running()
    }

    /// Value texts are still being asked for (draw again soon).
    pub fn text_pending(&self) -> bool {
        let c = self.text_cache.lock().unwrap();
        c.busy || !c.want.is_empty()
    }

    /// The plug-in's words for value `v` (0..1) of control `id` ("-6.0
    /// dB", "Sawtooth"). Never waits: None until the plug-in has said
    /// (asked in the background, all wanted at once), and for plug-ins
    /// that do not word their values.
    pub fn value_text(self: &Arc<Self>, id: u32, v: f64) -> Option<String> {
        if !self.words_values() {
            return None;
        }
        let key = (id, v.to_bits());
        let mut c = self.text_cache.lock().unwrap();
        if let Some(t) = c.have.get(&key) {
            return (!t.is_empty()).then(|| t.clone());
        }
        if c.want.len() < 512 && !c.want.iter().any(|w| (w.0, w.1.to_bits()) == key) {
            c.want.push((id, v));
        }
        if !c.busy {
            c.busy = true;
            let me = self.clone();
            std::thread::spawn(move || loop {
                let want = {
                    let mut c = me.text_cache.lock().unwrap();
                    if c.want.is_empty() {
                        c.busy = false;
                        return;
                    }
                    std::mem::take(&mut c.want)
                };
                let got = me.plug().map(|p| p.texts(&want));
                let mut c = me.text_cache.lock().unwrap();
                if c.have.len() > TEXTS_KEPT {
                    c.have.clear();
                }
                match got {
                    Some(Ok(texts)) => {
                        for (k, (id, v)) in want.iter().enumerate() {
                            let t = texts.get(k).cloned().unwrap_or_default();
                            c.have.insert((*id, v.to_bits()), t);
                        }
                    }
                    _ => {
                        // Stopped or refused: no more asking.
                        me.texts.store(false, Ordering::Relaxed);
                        c.want.clear();
                        c.busy = false;
                        return;
                    }
                }
            });
        }
        None
    }

    /// Clears tails (called from the audio thread on a jump: never waits).
    pub fn reset_audio(&self) {
        if let Ok(mut a) = self.audio.try_lock() {
            a.restart(&self.gen);
        }
    }

    fn note(&self, n: Notice) {
        self.notices.lock().unwrap().push(n);
    }

    /// Takes in what the plug-in reported (latency, edits).
    fn absorb(self: &Arc<Self>, events: Vec<Event>) {
        for e in events {
            let n = match e {
                Event::ParamEdited { id, value } => {
                    self.known.lock().unwrap().insert(id, value);
                    self.turned.lock().unwrap().insert(id, Instant::now());
                    Notice::Edited { id, value }
                }
                Event::BeginEdit(id) => Notice::BeginEdit(id),
                Event::EndEdit(id) => Notice::EndEdit(id),
                Event::LatencyChanged(l) => {
                    self.latency.store(l, Ordering::Relaxed);
                    if self.sidechain {
                        self.keyed_latency.store(l, Ordering::Relaxed);
                    }
                    Notice::Latency(l)
                }
                Event::Dirty => {
                    self.fetch_state();
                    continue;
                }
                Event::EditorClosed => {
                    self.editor_open.store(false, Ordering::Relaxed);
                    self.fetch_state();
                    Notice::EditorClosed
                }
                Event::BypassPicked(b) => Notice::BypassPicked(b),
                Event::KeyPicked(add) => Notice::KeyPicked { add },
                Event::Space(r) => Notice::Space(r),
                Event::Stopped(why) => {
                    self.editor_open.store(false, Ordering::Relaxed);
                    *self.status.lock().unwrap() = Status::Stopped(why.clone());
                    Notice::Stopped(why)
                }
            };
            self.note(n);
        }
    }

    /// Takes what happened since last time.
    pub fn take_notices(self: &Arc<Self>) -> Vec<Notice> {
        if let Some(p) = self.plug() {
            self.absorb(p.take_events());
        }
        std::mem::take(&mut *self.notices.lock().unwrap())
    }

    /// Fetches the settings in the background; they come as a notice.
    pub fn fetch_state(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            if let Some(p) = me.plug() {
                if let Ok(s) = p.state() {
                    *me.last_state.lock().unwrap() = Some(s.clone());
                    me.note(Notice::State(s));
                }
            }
        });
    }

    /// The settings now (waits for the plug-in).
    pub fn state_now(&self) -> Option<String> {
        let s = self.plug()?.state().ok()?;
        *self.last_state.lock().unwrap() = Some(s.clone());
        Some(s)
    }

    /// The settings the plug-in starts with (base64), not applied. May
    /// load a fresh copy of it to read them, once.
    pub fn default_state(&self) -> Result<String, String> {
        self.plug()
            .ok_or_else(|| "The plug-in is not running.".to_string())?
            .default_state()
    }

    /// Gives the plug-in settings, unless they are the ones it has.
    pub fn push_state(self: &Arc<Self>, state: &str) {
        {
            let mut last = self.last_state.lock().unwrap();
            if last.as_deref() == Some(state) {
                return;
            }
            *last = Some(state.to_string());
        }
        let me = self.clone();
        let s = state.to_string();
        std::thread::spawn(move || {
            if let Some(p) = me.plug() {
                let _ = p.set_state(&s);
            }
        });
    }

    /// Gives this copy `from`'s settings as they are now, in the
    /// background (a MIDI keyboard's copy of an instrument takes what was
    /// picked in playback's copy's window: a patch or a sample library
    /// loaded there, which many plug-ins never report as a change). Only
    /// sent when they differ; one at a time.
    pub fn mirror(self: &Arc<Self>, from: &Arc<Instance>) {
        if Arc::ptr_eq(self, from) || !self.running() || !from.running() {
            return;
        }
        if self.mirroring.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        let from = from.clone();
        std::thread::spawn(move || {
            let now = from.plug().and_then(|p| p.state().ok());
            if let Some(s) = now.as_ref().filter(|_| from.editor_open.load(Ordering::Relaxed)) {
                // Settings playback's copy never reported (a patch picked in
                // its window): they go into its slot too, as if reported, so
                // they are saved and a later catch-up never sends the old
                // ones back.
                let mut last = from.last_state.lock().unwrap();
                if last.as_deref() != Some(s.as_str()) {
                    *last = Some(s.clone());
                    drop(last);
                    from.note(Notice::State(s.clone()));
                }
            }
            if let (Some(s), Some(p)) = (now, me.plug()) {
                let differs = me.last_state.lock().unwrap().as_deref() != Some(s.as_str());
                if differs && p.set_state(&s).is_ok() {
                    *me.last_state.lock().unwrap() = Some(s);
                    // Its controls are playback's now too.
                    let known = from.known.lock().unwrap().clone();
                    me.known.lock().unwrap().extend(known);
                }
            }
            me.mirrored.store(true, Ordering::SeqCst);
            me.mirroring.store(false, Ordering::SeqCst);
        });
    }

    /// Brings the plug-in in line with a slot's saved values and settings
    /// (after an undo or a preset): only what differs is sent.
    pub fn sync(self: &Arc<Self>, d: &PluginData) {
        if let Some(s) = &d.state {
            self.push_state(s);
        }
        let known = self.known.lock().unwrap().clone();
        let turned = self.turned.lock().unwrap().clone();
        for (id, v) in d.pairs() {
            // A control being turned in the plug-in's window is ahead of
            // the session: sending the session's copy would make it jump.
            if turned.get(&id).is_some_and(|t| t.elapsed() < TURNING) {
                continue;
            }
            if known.get(&id).is_none_or(|k| (k - v).abs() > 1e-9) {
                self.set_param(id, v);
            }
        }
    }

    /// Opens the plug-in's own window (in the background).
    pub fn open_editor(self: &Arc<Self>, title: &str, owner: u64, bypassed: bool, keys: u8) {
        let me = self.clone();
        let title = title.to_string();
        std::thread::spawn(move || {
            // A plug-in still starting opens once it is up.
            let t = Instant::now();
            while me.status() == Status::Starting && t.elapsed() < LOAD_TIMEOUT {
                std::thread::sleep(Duration::from_millis(50));
            }
            let Some(p) = me.plug() else {
                me.note(Notice::Error(match me.status() {
                    Status::Stopped(why) => why,
                    _ => "The plug-in is not running.".into(),
                }));
                return;
            };
            p.conn().allow_foreground();
            match p.request(&Request::OpenEditor {
                title,
                owner,
                bypassed,
                keys,
            }) {
                Ok(_) => me.editor_open.store(true, Ordering::Relaxed),
                Err(e) => me.note(Notice::Error(e)),
            }
        });
    }

    pub fn close_editor(self: &Arc<Self>) {
        if let Some(p) = self.plug() {
            p.tell(&Request::CloseEditor);
        }
        self.editor_open.store(false, Ordering::Relaxed);
    }

    pub fn show_bypassed(&self, b: bool) {
        if let Some(p) = self.plug() {
            p.tell(&Request::ShowBypassed { bypassed: b });
        }
    }

    /// The keys for the open file on its window (see [`Request::ShowKeys`]).
    pub fn show_keys(&self, keys: u8) {
        if let Some(p) = self.plug() {
            p.tell(&Request::ShowKeys { keys });
        }
    }

    fn take_pending(&self) -> Vec<(u32, f64)> {
        std::mem::take(&mut *self.pending.lock().unwrap())
    }

    /// Automated values of a block that was not run (a jump left it):
    /// they go with the next block, unless the app moved the control
    /// since.
    fn requeue(&self, auto: &[(u32, f64)]) {
        if auto.is_empty() {
            return;
        }
        let mut p = self.pending.lock().unwrap();
        for &(id, v) in auto {
            if !p.iter().any(|(i, _)| *i == id) {
                p.push((id, v));
            }
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::SeqCst);
        if let Some(t) = self.pump.get() {
            t.unpark();
        }
    }
}

/// The notes and sustain pedals a plug-in was given and not yet let go
/// of, as the pump sent them. A new run (a start, a jump, the transport
/// stopped and started, the keys let go) resets the plug-in, but many
/// instruments keep their notes through a reset (switched off and on, a
/// VST 2 suspended and resumed): a note whose release never came would
/// sound again the next time the copy runs. So each new run starts by
/// letting go of everything still held.
#[derive(Default)]
struct Held {
    notes: Vec<(u8, u8)>,
    /// Channels whose sustain pedal is down (bits).
    pedal: u16,
}

impl Held {
    /// Takes note of the events a block gave the plug-in.
    fn note(&mut self, events: &[Timed]) {
        use af2_dsp::instrument::NoteEvent;
        for e in events {
            match e.event {
                NoteEvent::On { pitch, channel, .. } => {
                    if !self.notes.contains(&(pitch, channel)) {
                        self.notes.push((pitch, channel));
                    }
                }
                NoteEvent::Off { pitch, channel } => self.notes.retain(|k| *k != (pitch, channel)),
                NoteEvent::Control {
                    controller,
                    value,
                    channel,
                } if controller == af2_core::midi::SUSTAIN => {
                    let bit = 1u16 << (channel & 15);
                    if value >= 0.5 {
                        self.pedal |= bit;
                    } else {
                        self.pedal &= !bit;
                    }
                }
                NoteEvent::Control { .. } => {}
            }
        }
    }

    /// Puts releases for everything held in front of `events` (pedals up
    /// first, then each note off), and forgets it.
    fn release(&mut self, events: &mut Vec<Timed>) {
        use af2_dsp::instrument::NoteEvent;
        if self.notes.is_empty() && self.pedal == 0 {
            return;
        }
        let mut lift: Vec<Timed> = (0..16u8)
            .filter(|c| self.pedal & (1 << c) != 0)
            .map(|channel| Timed {
                offset: 0,
                event: NoteEvent::Control {
                    controller: af2_core::midi::SUSTAIN,
                    value: 0.0,
                    channel,
                },
            })
            .collect();
        lift.extend(self.notes.drain(..).map(|(pitch, channel)| Timed {
            offset: 0,
            event: NoteEvent::Off { pitch, channel },
        }));
        self.pedal = 0;
        events.splice(0..0, lift);
    }
}

/// The pump: runs blocks through the host process as the audio thread
/// hands them over.
fn pump(me: Weak<Instance>, mut side: PumpSide) {
    let mut held = Held::default();
    let mut input: Vec<f32> = Vec::new();
    let mut key: Vec<f32> = Vec::new();
    let mut events: Vec<Timed> = Vec::new();
    let mut auto: Vec<(u32, f64)> = Vec::new();
    let mut out: Vec<f32> = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    let mut last_gen = u32::MAX;
    let mut late_since: Option<Instant> = None;
    loop {
        let Some(inst) = me.upgrade() else {
            return;
        };
        if inst.quit.load(Ordering::SeqCst) {
            return;
        }
        let Ok(m) = side.in_meta.pop() else {
            // Idle: hand over control changes and take in events.
            if let Some(p) = inst.plug() {
                let changes = inst.take_pending();
                if !changes.is_empty() {
                    p.tell(&Request::SetParams { changes });
                }
                inst.absorb(p.take_events());
            }
            drop(inst);
            std::thread::park_timeout(Duration::from_millis(20));
            continue;
        };
        let n = m.frames as usize;
        events.clear();
        if let Ok(ch) = side
            .in_events
            .read_chunk((m.events as usize).min(side.in_events.slots()))
        {
            let (a, b) = ch.as_slices();
            events.extend_from_slice(a);
            events.extend_from_slice(b);
            ch.commit_all();
        }
        auto.clear();
        if let Ok(ch) = side
            .in_params
            .read_chunk((m.params as usize).min(side.in_params.slots()))
        {
            let (a, b) = ch.as_slices();
            auto.extend_from_slice(a);
            auto.extend_from_slice(b);
            ch.commit_all();
        }
        input.clear();
        key.clear();
        if let Ok(ch) = side.in_data.read_chunk((n * 4).min(side.in_data.slots())) {
            let (a, b) = ch.as_slices();
            for (j, v) in a.iter().chain(b).enumerate() {
                if j % 4 < 2 {
                    input.push(*v);
                } else {
                    key.push(*v);
                }
            }
            ch.commit_all();
        }
        input.resize(n * 2, 0.0);
        let current = inst.gen.load(Ordering::Acquire);
        let mut dry = true;
        out.clear();
        // Blocks of a run the audio thread has left are not worth sending
        // (their automated values go with the next one).
        if m.gen != current {
            inst.requeue(&auto);
        }
        if m.gen == current {
            if let Some(p) = inst.plug().filter(|p| p.alive()) {
                if m.gen != last_gen {
                    last_gen = m.gen;
                    p.tell(&Request::Reset);
                    // What the last run left held is let go of.
                    held.release(&mut events);
                }
                // The app's moves, then the block's automated values
                // (which win for a control both moved).
                let mut changes = inst.take_pending();
                if !auto.is_empty() {
                    changes.retain(|(i, _)| !auto.iter().any(|(j, _)| j == i));
                    changes.extend_from_slice(&auto);
                }
                let k = m.keyed.then_some(&key[..]);
                let i = (!m.silent).then_some(&input[..]);
                match p.process_events(
                    n,
                    i,
                    k,
                    &changes,
                    &events,
                    &mut out,
                    &mut bytes,
                    PROCESS_TIMEOUT,
                    m.time,
                ) {
                    Ok(ok) => {
                        dry = !ok;
                        late_since = None;
                        held.note(&events);
                    }
                    Err(Late::Timeout) => {
                        // Sent: the plug-in plays it when it gets to it.
                        held.note(&events);
                        let since = *late_since.get_or_insert_with(Instant::now);
                        if since.elapsed() > STALL_LIMIT {
                            p.kill(HUNG);
                        }
                    }
                    Err(Late::Stopped) => held = Held::default(),
                }
                inst.absorb(p.take_events());
            }
        }
        if dry || out.len() != n * 2 {
            out.clear();
            out.resize(n * 2, 0.0);
            dry = true;
        }
        // Data first, then its description, so the audio thread never
        // sees a description without its samples.
        let mut wait = 0;
        while side.out_data.slots() < n * 2 || side.out_meta.slots() < 1 {
            // The audio thread is not reading (stopped mid-run): drop it.
            wait += 1;
            if wait > 50 || inst.quit.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if side.out_data.slots() >= n * 2 && side.out_meta.slots() >= 1 {
            if let Ok(ch) = side.out_data.write_chunk_uninit(n * 2) {
                ch.fill_from_iter(out.iter().copied());
            }
            let _ = side.out_meta.push(OutMeta {
                gen: m.gen,
                frames: m.frames,
                dry,
            });
        }
    }
}

/// Every running plug-in, the host processes and the registry.
pub struct Manager {
    exe: Mutex<Option<PathBuf>>,
    registry: Mutex<Registry>,
    registry_path: Mutex<Option<PathBuf>>,
    instances: Mutex<HashMap<String, Arc<Instance>>>,
    conns: Mutex<HashMap<(u32, String, u32), Weak<Conn>>>,
    pipeline: AtomicUsize,
    keys_pipeline: AtomicUsize,
    serial: AtomicU64,
}

static MANAGER: OnceLock<Manager> = OnceLock::new();

/// The app's one plug-in manager.
pub fn manager() -> &'static Manager {
    MANAGER.get_or_init(|| Manager {
        exe: Mutex::new(None),
        registry: Mutex::new(Registry::default()),
        registry_path: Mutex::new(None),
        instances: Mutex::new(HashMap::new()),
        conns: Mutex::new(HashMap::new()),
        pipeline: AtomicUsize::new(PIPELINE_DEFAULT),
        keys_pipeline: AtomicUsize::new(PIPELINE_DEFAULT),
        serial: AtomicU64::new(0),
    })
}

/// The key of a slot's live copy.
pub fn slot_key(slot: &EffectSlot) -> String {
    let d = slot.plugin_data();
    if d.inst.is_empty() {
        format!("{}#{}", slot.effect, slot.ext_id.as_deref().unwrap_or(""))
    } else {
        d.inst
    }
}

/// Scope of shared processes: playback and offline renders never share.
const LIVE: u32 = 0;
const OFFLINE: u32 = 1;

impl Manager {
    /// The program hosts are started from (`--plugin-host`): a copy of
    /// the app at one fixed path (see [`crate::stable`]), so Windows'
    /// network question, answered once, stays answered for every build;
    /// the app itself when that copy cannot be made; another program when
    /// `AF2_PLUGIN_HOST` names one.
    pub fn host_exe(&self) -> PathBuf {
        if let Some(e) = self.exe.lock().unwrap().clone() {
            return e;
        }
        if let Some(e) = std::env::var_os("AF2_PLUGIN_HOST") {
            return PathBuf::from(e);
        }
        static STABLE: OnceLock<Option<PathBuf>> = OnceLock::new();
        let me = std::env::current_exe().ok();
        STABLE
            .get_or_init(|| {
                let me = me.clone()?;
                // Only the app copies itself (a test binary is no host).
                let name = me.file_name()?.to_string_lossy().to_ascii_lowercase();
                if !name.starts_with("audiform2") {
                    return None;
                }
                crate::stable::refresh(&me, &crate::stable::stable_host_path()?)
            })
            .clone()
            .or(me)
            .unwrap_or_default()
    }

    pub fn set_host_exe(&self, exe: PathBuf) {
        *self.exe.lock().unwrap() = Some(exe);
    }

    /// Loads the registry from `path` (the app's `plugins.json`).
    pub fn open_registry(&self, path: PathBuf) {
        *self.registry.lock().unwrap() = Registry::load(&path);
        *self.registry_path.lock().unwrap() = Some(path);
    }

    pub fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap()
    }

    pub fn registry_mutex(&self) -> &Mutex<Registry> {
        &self.registry
    }

    pub fn save_registry(&self) -> Result<(), String> {
        let Some(p) = self.registry_path.lock().unwrap().clone() else {
            return Ok(());
        };
        self.registry.lock().unwrap().save(&p)
    }

    /// The live buffer in frames: at least twice the audio device's
    /// buffer, so a plug-in has a whole callback to answer.
    pub fn set_device_buffer(&self, frames: Option<u32>) {
        let want = frames.map_or(PIPELINE_DEFAULT, |f| (f as usize * 2).next_power_of_two());
        self.pipeline
            .store(want.clamp(PIPELINE_DEFAULT, 8192), Ordering::SeqCst);
    }

    pub fn pipeline(&self) -> usize {
        self.pipeline.load(Ordering::SeqCst)
    }

    /// The buffer of copies played from a MIDI keyboard: twice the
    /// device's buffer (`frames`, what it really asks for), at least
    /// [`KEYS_PIPELINE_MIN`]. Copies started after this use it.
    pub fn set_keys_buffer(&self, frames: Option<u32>) {
        let want = frames.map_or(PIPELINE_DEFAULT, |f| (f as usize * 2).next_power_of_two());
        self.keys_pipeline
            .store(want.clamp(KEYS_PIPELINE_MIN, 8192), Ordering::SeqCst);
    }

    pub fn keys_pipeline(&self) -> usize {
        self.keys_pipeline.load(Ordering::SeqCst)
    }

    pub fn find(&self, cid: &str) -> Option<Found> {
        self.registry.lock().unwrap().find(cid).cloned()
    }

    /// The process a plug-in of `maker` runs in.
    fn conn_for(&self, maker: &str, rate: u32, scope: u32) -> Result<Arc<Conn>, String> {
        let exe = self.host_exe();
        if self.registry.lock().unwrap().runs_separately(maker) {
            return Conn::spawn(&exe);
        }
        let key = (scope, maker.trim().to_lowercase(), rate);
        let mut conns = self.conns.lock().unwrap();
        if let Some(c) = conns.get(&key).and_then(Weak::upgrade) {
            if c.alive() {
                return Ok(c);
            }
        }
        let c = Conn::spawn(&exe)?;
        conns.insert(key, Arc::downgrade(&c));
        conns.retain(|_, w| w.strong_count() > 0);
        Ok(c)
    }

    fn new_instance(
        &self,
        key: &str,
        found: &Found,
        d: &PluginData,
        rate: u32,
        offline: bool,
        ara: Option<u64>,
    ) -> Arc<Instance> {
        let pipeline = if offline {
            0
        } else if key.ends_with(KEYS) {
            self.keys_pipeline()
        } else {
            self.pipeline()
        };
        let (audio, pump_side) = rings(pipeline);
        let inst = Arc::new(Instance {
            key: key.to_string(),
            cid: found.info.cid.clone(),
            name: found.info.name.clone(),
            vendor: found.maker(),
            rate,
            offline,
            sidechain: found.info.sidechain,
            ara,
            bundle: found.bundle.clone(),
            plug: Mutex::new(None),
            status: Mutex::new(Status::Starting),
            audio: Mutex::new(audio),
            gen: AtomicU32::new(0),
            pipeline,
            latency: AtomicU32::new(found.info.latency),
            keyed_latency: AtomicU32::new(found.info.latency),
            pending: Mutex::new(Vec::new()),
            known: Mutex::new(d.pairs().into_iter().collect()),
            last_state: Mutex::new(d.state.clone()),
            turned: Mutex::new(HashMap::new()),
            notices: Mutex::new(Vec::new()),
            pump: OnceLock::new(),
            quit: AtomicBool::new(false),
            editor_open: AtomicBool::new(false),
            params: Mutex::new(found.info.params.clone()),
            controllers: Default::default(),
            controllers_known: AtomicBool::new(false),
            mirroring: AtomicBool::new(false),
            mirrored: AtomicBool::new(false),
            texts: AtomicBool::new(false),
            text_cache: Mutex::new(TextCache::default()),
        });
        let weak = Arc::downgrade(&inst);
        if let Ok(h) = std::thread::Builder::new()
            .name("plugin-pump".into())
            .spawn(move || {
                crate::audio_priority();
                pump(weak, pump_side)
            })
        {
            let _ = inst.pump.set(h.thread().clone());
        }
        inst
    }

    /// Starts `inst` (waits for it).
    fn start(&self, inst: &Arc<Instance>, d: &PluginData) {
        // An ARA copy plays in the process holding its document, an
        // offline render's too.
        let scope = if inst.offline && inst.ara.is_none() { OFFLINE } else { LIVE };
        if inst.offline && inst.ara.is_some() {
            let key = (scope, inst.vendor.trim().to_lowercase(), inst.rate);
            let shared = self.conns.lock().unwrap().get(&key).and_then(Weak::upgrade).is_some_and(|c| c.alive());
            log(&format!(
                "ARA offline render: {} at {} Hz shares playback's process (its ARA document): {shared}",
                inst.name, inst.rate
            ));
        }
        let r = self.conn_for(&inst.vendor, inst.rate, scope).and_then(|c| {
            if inst.ara.is_some() {
                crate::ara::sync(&c, &inst.bundle)?;
            }
            Plug::load_ara(
                &c,
                &inst.bundle,
                &inst.cid,
                inst.rate,
                d.state.clone(),
                d.pairs(),
                inst.ara,
            )
        });
        match r {
            Ok(p) => {
                inst.latency.store(p.info.latency, Ordering::Relaxed);
                inst.keyed_latency.store(
                    p.info.keyed_latency.unwrap_or(p.info.latency),
                    Ordering::Relaxed,
                );
                if !p.info.params.is_empty() {
                    *inst.params.lock().unwrap() = p.info.params.clone();
                }
                if p.info.events {
                    inst.set_controllers(&p.info.controllers);
                }
                inst.texts.store(p.info.texts, Ordering::Relaxed);
                {
                    let mut k = inst.known.lock().unwrap();
                    for &(id, v) in &p.info.values {
                        k.insert(id, v);
                    }
                }
                // It has the settings it was started with: the session's
                // catch-up sends them again only when they change (some
                // plug-ins go quiet or reload their sounds when given them).
                *inst.last_state.lock().unwrap() = d.state.clone();
                *inst.plug.lock().unwrap() = Some(Arc::new(p));
                *inst.status.lock().unwrap() = Status::Running;
                inst.note(Notice::Started);
            }
            Err(e) => {
                *inst.status.lock().unwrap() = Status::Stopped(e.clone());
                inst.note(Notice::Stopped(e));
            }
        }
    }

    /// The live copy for a slot, started in the background if it is not
    /// running. None for a plug-in that is not installed (the slot is
    /// skipped).
    pub fn live(&self, slot: &EffectSlot, rate: u32) -> Option<Arc<Instance>> {
        self.live_as(slot, rate, "")
    }

    /// The copy a MIDI keyboard plays of a slot's instrument: one of its
    /// own (key `<slot's>#keys`), apart from playback's, with the shorter
    /// keys buffer. Started in the background if it is not running.
    pub fn live_keys(&self, slot: &EffectSlot, rate: u32) -> Option<Arc<Instance>> {
        self.live_as(slot, rate, KEYS)
    }

    fn live_as(&self, slot: &EffectSlot, rate: u32, suffix: &str) -> Option<Arc<Instance>> {
        let cid = crate::cid_of(&slot.effect)?;
        let found = self.find(cid)?;
        let d = slot.plugin_data();
        let key = slot_key(slot) + suffix;
        let mut map = self.instances.lock().unwrap();
        let mut pooled = true;
        if let Some(i) = map.get(&key) {
            if i.rate == rate && i.cid.eq_ignore_ascii_case(&found.info.cid) {
                return Some(i.clone());
            }
            // Playing at another rate (an export at its own rate): a copy
            // of its own, so playback's copy never restarts for it.
            pooled = Arc::strong_count(i) == 1;
        }
        let ara = if suffix.is_empty() { crate::ara::track_of(&key) } else { None };
        let inst = self.new_instance(&key, &found, &d, rate, false, ara);
        if pooled {
            map.insert(key, inst.clone());
        }
        drop(map);
        let me = inst.clone();
        std::thread::spawn(move || manager().start(&me, &d));
        Some(inst)
    }

    /// A copy of a slot's plug-in for one offline render, started now.
    pub fn offline(&self, slot: &EffectSlot, rate: u32) -> Option<Arc<Instance>> {
        let cid = crate::cid_of(&slot.effect)?;
        let found = self.find(cid)?;
        let mut d = slot.plugin_data();
        // The live copy's settings are newer than the slot's, if it runs.
        let playback = d.inst.strip_suffix(KEYS).unwrap_or(&d.inst).to_string();
        if let Some(live) = self.get(&playback) {
            if live.running() {
                if let Some(s) = live.state_now() {
                    d.state = Some(s);
                }
                let known = live.known.lock().unwrap().clone();
                for (id, v) in known {
                    d.set_param(id, v);
                }
            }
        }
        let n = self.serial.fetch_add(1, Ordering::SeqCst);
        let ara = crate::ara::track_of(&playback);
        let inst = self.new_instance(&format!("offline-{n}"), &found, &d, rate, true, ara);
        self.start(&inst, &d);
        Some(inst)
    }

    pub fn get(&self, key: &str) -> Option<Arc<Instance>> {
        self.instances.lock().unwrap().get(key).cloned()
    }

    /// Every live copy.
    pub fn instances(&self) -> Vec<Arc<Instance>> {
        self.instances.lock().unwrap().values().cloned().collect()
    }

    /// Stops live copies no slot uses any more (by key), except ones
    /// with their window open.
    pub fn retain(&self, keys: &HashSet<String>) {
        let mut map = self.instances.lock().unwrap();
        map.retain(|k, i| keys.contains(k) || i.editor_open.load(Ordering::Relaxed));
    }

    /// Forgets a stopped copy so it starts again with the next build.
    /// Lets go of a live copy (it stops once nothing plays it), so the
    /// next chain starts a fresh one.
    pub fn forget(&self, key: &str) {
        self.instances.lock().unwrap().remove(key);
    }

    pub fn restart(&self, key: &str) {
        let mut map = self.instances.lock().unwrap();
        if map.get(key).is_some_and(|i| !i.running()) {
            map.remove(key);
        }
    }

    /// Stops every live copy of a maker's plug-ins (after its sharing
    /// choice changed), so they start the new way.
    pub fn drop_maker(&self, maker: &str) {
        let m = maker.trim().to_lowercase();
        self.instances
            .lock()
            .unwrap()
            .retain(|_, i| i.vendor.trim().to_lowercase() != m);
    }

    /// What every live copy reported since last time: (slot key, notice).
    pub fn take_notices(&self) -> Vec<(String, Notice)> {
        let mut out = Vec::new();
        for i in self.instances() {
            for n in i.take_notices() {
                out.push((i.key.clone(), n));
            }
        }
        out
    }
}

/// A plug-in slot in a chain.
/// Where the app's log goes (set once by the app): offline ARA renders
/// note there what they did, so a mixdown missing an ARA plug-in's work
/// can be told apart from one where it passed its input through.
static LOG: OnceLock<fn(&str)> = OnceLock::new();

pub fn set_log(f: fn(&str)) {
    let _ = LOG.set(f);
}

fn log(line: &str) {
    if let Some(f) = LOG.get() {
        f(line);
    }
}

/// An offline ARA copy's levels in and out over a render.
#[derive(Default)]
struct AraStats {
    name: String,
    inn: f64,
    out: f64,
    cross: f64,
    frames: u64,
    copy: Vec<f32>,
}

impl Drop for AraStats {
    fn drop(&mut self) {
        if self.frames == 0 {
            return;
        }
        let n = (self.frames * 2) as f64;
        let (i, o) = ((self.inn / n).sqrt(), (self.out / n).sqrt());
        let same = self.cross / (self.inn.sqrt() * self.out.sqrt()).max(1e-30);
        log(&format!(
            "ARA offline render: {}: input RMS {i:.5}, output RMS {o:.5}, output matches input {same:.3} (1.000 = passed through), {} frames",
            self.name, self.frames
        ));
    }
}

pub struct VstEffect {
    stats: Option<Box<AraStats>>,
    inst: Option<Arc<Instance>>,
    slot: EffectSlot,
    rate: u32,
    offline: bool,
    keyed: bool,
    /// Automated values for the next block.
    auto: Vec<(u32, f64)>,
    /// The timeline position of the next block, and whether it plays
    /// (from the chain's transport, moved on by each block run).
    time: Option<(f64, bool)>,
    /// The position the transport last gave (a chain runs a block in
    /// pieces with one transport).
    given: f64,
}

/// Gathers an automated value for the next block (the latest per
/// control). No allocation.
fn gather(auto: &mut Vec<(u32, f64)>, id: u32, v: f64) {
    let v = v.clamp(0.0, 1.0);
    if let Some(e) = auto.iter_mut().find(|(i, _)| *i == id) {
        e.1 = v;
    } else if auto.len() < auto.capacity() {
        auto.push((id, v));
    }
}

impl VstEffect {
    pub fn instance(&self) -> Option<&Arc<Instance>> {
        self.inst.as_ref()
    }

    fn run(&mut self, l: &mut [f32], r: &mut [f32], key: Option<(&[f32], &[f32])>) {
        let Some(inst) = &self.inst else {
            return;
        };
        let lat = inst.total_latency(self.keyed) - inst.pipeline;
        let pump = inst.pump.get();
        if let Some(s) = &mut self.stats {
            s.copy.clear();
            s.copy.extend_from_slice(l);
            s.copy.extend_from_slice(r);
        }
        if let Ok(mut side) = inst.audio.try_lock() {
            let auto = &self.auto[..];
            if side.process(l, r, key, lat, self.offline, pump, &inst.gen, &[], auto, false, self.time) {
                self.auto.clear();
            }
        }
        if let Some(s) = &mut self.stats {
            let n = l.len();
            for (k, &o) in l.iter().chain(r.iter()).enumerate() {
                let i = s.copy.get(k).copied().unwrap_or(0.0) as f64;
                s.inn += i * i;
                s.out += o as f64 * o as f64;
                s.cross += i * o as f64;
            }
            s.frames += n as u64;
        }
        if let Some((t, _)) = &mut self.time {
            *t += l.len() as f64 / self.rate.max(1) as f64;
        }
    }
}

impl Live for VstEffect {
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.run(l, r, None);
    }

    fn set_transport(&mut self, t: &af2_dsp::live::Transport) {
        let at = match self.time {
            Some((now, _)) if t.seconds == self.given => now,
            _ => t.seconds,
        };
        self.given = t.seconds;
        self.time = Some((at, t.playing));
    }

    fn process_sidechain(&mut self, l: &mut [f32], r: &mut [f32], kl: &[f32], kr: &[f32]) {
        self.run(l, r, Some((kl, kr)));
    }

    fn takes_key(&self) -> bool {
        self.inst.as_ref().is_some_and(|i| i.sidechain)
    }

    fn set(&mut self, _vals: &[f32]) {}

    fn set_plugin_param(&mut self, id: u32, v: f64) {
        gather(&mut self.auto, id, v);
    }

    fn runs(&self) -> usize {
        self.inst.as_ref().map_or(1, |i| Arc::as_ptr(i) as usize)
    }

    fn reset(&mut self) {
        if let Some(i) = &self.inst {
            i.reset_audio();
        }
    }

    fn latency(&self) -> usize {
        self.inst
            .as_ref()
            .map_or(0, |i| i.total_latency(self.keyed))
    }

    fn vary(&mut self, k: usize) {
        // One copy per slot: a speaker bed's other pairs pass through.
        if k > 0 {
            self.inst = None;
        }
    }

    fn set_offline(&mut self, offline: bool) {
        if offline == self.offline {
            return;
        }
        self.offline = offline;
        self.inst = if offline {
            manager().offline(&self.slot, self.rate)
        } else {
            manager().live(&self.slot, self.rate)
        };
        self.stats = match &self.inst {
            Some(i) if offline && i.ara.is_some() => {
                let bound = i.plug.lock().unwrap().as_ref().map(|p| p.info.ara);
                log(&format!(
                    "ARA offline render: {} on ARA track {:?}, started {}, bound to the document {:?}",
                    i.name,
                    i.ara,
                    i.running(),
                    bound
                ));
                {
                    let mut s = Box::<AraStats>::default();
                    s.name = i.name.clone();
                    Some(s)
                }
            }
            _ => None,
        };
    }
}

impl VstEffect {
    /// A slot's plug-in, live. None when it is not installed.
    pub fn new(slot: &EffectSlot, rate: u32) -> Option<VstEffect> {
        let inst = manager().live(slot, rate)?;
        Some(VstEffect {
            stats: None,
            keyed: slot.sidechain.is_some(),
            inst: Some(inst),
            slot: slot.clone(),
            rate,
            offline: false,
            auto: Vec::with_capacity(MAX_AUTO),
            time: None,
            given: f64::NAN,
        })
    }
}

/// The live processor for a plug-in slot (registered with the chain
/// builder by the app). None when the plug-in is not installed: the slot
/// stays in the session and is skipped.
pub fn build_live(slot: &EffectSlot, rate: u32) -> Option<Box<dyn Live>> {
    VstEffect::new(slot, rate).map(|v| Box::new(v) as Box<dyn Live>)
}

/// A MIDI track's VST3 instrument.
pub struct VstInstrument {
    inst: Option<Arc<Instance>>,
    slot: EffectSlot,
    rate: u32,
    offline: bool,
    /// Automated values for the next block.
    auto: Vec<(u32, f64)>,
}

impl VstInstrument {
    /// A slot's instrument: playback's copy, or (`Use::Keys`) the copy a
    /// MIDI keyboard plays. None when it is not installed.
    pub fn new(slot: &EffectSlot, rate: u32, use_: Use) -> Option<VstInstrument> {
        let inst = match use_ {
            Use::Playback => manager().live(slot, rate)?,
            Use::Keys => manager().live_keys(slot, rate)?,
        };
        Some(VstInstrument {
            inst: Some(inst),
            slot: slot.clone(),
            rate,
            offline: false,
            auto: Vec::with_capacity(MAX_AUTO),
        })
    }

    pub fn instance(&self) -> Option<&Arc<Instance>> {
        self.inst.as_ref()
    }
}

impl Instrument for VstInstrument {
    fn render(&mut self, events: &[Timed], l: &mut [f32], r: &mut [f32]) {
        l.fill(0.0);
        r.fill(0.0);
        let Some(inst) = &self.inst else {
            return;
        };
        let lat = inst.total_latency(false) - inst.pipeline;
        let pump = inst.pump.get();
        if let Ok(mut side) = inst.audio.try_lock() {
            let auto = &self.auto[..];
            if side.process(l, r, None, lat, self.offline, pump, &inst.gen, events, auto, true, None) {
                self.auto.clear();
            }
        }
    }

    fn latency(&self) -> usize {
        self.inst.as_ref().map_or(0, |i| i.total_latency(false))
    }

    fn reset(&mut self) {
        if let Some(i) = &self.inst {
            i.reset_audio();
        }
    }

    fn set_offline(&mut self, offline: bool) {
        if offline == self.offline {
            return;
        }
        self.offline = offline;
        self.inst = if offline {
            manager().offline(&self.slot, self.rate)
        } else {
            manager().live(&self.slot, self.rate)
        };
    }

    /// Gets a sampler's sounds in before an export. With `probe` (the
    /// track's first keys) it plays them, unheard, at about twice
    /// playback's pace until one sounds (up to [`READY_TIMEOUT`]), then
    /// clears it and waits for quiet; without, it plays silence for
    /// [`WARMUP_SECS`]. A fixed wait was too short for Addictive Drums
    /// loading a big kit, and the export's first hits came out silent.
    fn warm_up(&mut self, probe: &[u8]) {
        if !self.offline || !self.inst.as_ref().is_some_and(|i| i.running()) {
            return;
        }
        let block = 1024;
        let mut l = vec![0.0f32; block];
        let mut r = vec![0.0f32; block];
        let pace = Duration::from_secs_f64(block as f64 / self.rate as f64 / 2.0);
        let peak = |l: &[f32], r: &[f32]| l.iter().chain(r).fold(0.0f32, |m, v| m.max(v.abs()));
        if probe.is_empty() {
            let mut left = (WARMUP_SECS * self.rate as f64) as usize;
            while left > 0 {
                self.render(&[], &mut l, &mut r);
                left = left.saturating_sub(block);
                std::thread::sleep(pace);
            }
            return;
        }
        let start = Instant::now();
        // A round of the probe keys every quarter second of audio.
        let every = (self.rate as usize / 4 / block).max(2);
        let mut k = 0usize;
        let mut heard = false;
        // At least a second of audio: a sampler sounding at once may still
        // be bringing the rest of its sounds in.
        let least = self.rate as usize / block;
        while (!heard || k < least) && start.elapsed() < READY_TIMEOUT {
            // One key at a time, each for a few rounds: the first is
            // usually enough, a silent one (a key switch) is passed by.
            let key = probe[(k / every / 4) % probe.len()];
            let ev: Vec<Timed> = match (heard, k % every) {
                (false, 0) => std::iter::once(key)
                    .map(|pitch| Timed {
                        offset: 0,
                        event: af2_dsp::instrument::NoteEvent::On {
                            pitch,
                            velocity: 0.8,
                            channel: 0,
                            tuning: 0.0,
                        },
                    })
                    .collect(),
                (false, 1) => vec![Timed {
                    offset: 0,
                    event: af2_dsp::instrument::NoteEvent::Off {
                        pitch: key,
                        channel: 0,
                    },
                }],
                _ => Vec::new(),
            };
            self.render(&ev, &mut l, &mut r);
            heard |= peak(&l, &r) > 1e-4;
            k += 1;
            std::thread::sleep(pace);
        }
        // What the probe left ringing goes: switched off and on, then
        // silence until it is quiet (a long release) or a few seconds.
        self.reset();
        let mut quiet = 0usize;
        let until = Instant::now() + Duration::from_secs(5);
        while quiet < self.rate as usize / 4 && Instant::now() < until {
            self.render(&[], &mut l, &mut r);
            if peak(&l, &r) < 1e-5 {
                quiet += block;
            } else {
                quiet = 0;
            }
        }
    }

    fn takes(&self, controller: u8) -> bool {
        self.inst.as_ref().is_none_or(|i| i.takes(controller))
    }

    fn set_plugin_param(&mut self, id: u32, v: f64) {
        gather(&mut self.auto, id, v);
    }
}

/// The instrument for a MIDI track's plug-in slot (registered with the
/// engine by the app). None when the plug-in is not installed: the track
/// stays as it is and is silent.
pub fn build_instrument(slot: &EffectSlot, rate: u32, use_: Use) -> Option<Box<dyn Instrument>> {
    VstInstrument::new(slot, rate, use_).map(|v| Box::new(v) as Box<dyn Instrument>)
}

#[cfg(test)]
mod held_tests {
    use super::*;
    use af2_dsp::instrument::NoteEvent;

    fn ev(event: NoteEvent) -> Timed {
        Timed { offset: 3, event }
    }

    fn on(pitch: u8, channel: u8) -> Timed {
        ev(NoteEvent::On {
            pitch,
            velocity: 0.8,
            channel,
            tuning: 0.0,
        })
    }

    #[test]
    fn a_new_run_first_lets_go_of_what_the_last_one_left_held() {
        let mut h = Held::default();
        h.note(&[
            on(60, 0),
            on(64, 1),
            on(67, 0),
            ev(NoteEvent::Off {
                pitch: 67,
                channel: 0,
            }),
            ev(NoteEvent::Control {
                controller: af2_core::midi::SUSTAIN,
                value: 1.0,
                channel: 1,
            }),
            ev(NoteEvent::Control {
                controller: 1,
                value: 1.0,
                channel: 0,
            }),
        ]);
        // The new run's own first key stays after the releases.
        let mut events = vec![on(60, 0)];
        h.release(&mut events);
        let got: Vec<(u32, NoteEvent)> = events.iter().map(|e| (e.offset, e.event)).collect();
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(matches!(
            got[0],
            (0, NoteEvent::Control { controller: 64, value, channel: 1 }) if value == 0.0
        ));
        assert!(matches!(got[1], (0, NoteEvent::Off { pitch: 60, channel: 0 })));
        assert!(matches!(got[2], (0, NoteEvent::Off { pitch: 64, channel: 1 })));
        assert!(matches!(got[3], (3, NoteEvent::On { pitch: 60, .. })));
        // Nothing is let go of twice.
        let mut again = Vec::new();
        h.release(&mut again);
        assert!(again.is_empty());
    }

    #[test]
    fn nothing_held_adds_nothing() {
        let mut h = Held::default();
        h.note(&[
            on(60, 0),
            ev(NoteEvent::Off {
                pitch: 60,
                channel: 0,
            }),
        ]);
        let mut events = vec![on(62, 0)];
        h.release(&mut events);
        assert_eq!(events.len(), 1);
    }
}
