// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A running copy of a native plug-in, shared by the slot's effect in the
//! chain (the audio thread) and the interface (values, state, status).
//!
//! The interface never calls into the plug-in while it plays: values go
//! through atomics and reach the plug-in as events with the next block.
//! Only state (saving, loading) and a failure's message take the lock the
//! audio thread takes; the audio thread never waits for it (a block that
//! finds it taken passes through untouched).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use af2_core::plugin::PluginData;
use af2_plugin::abi;
use af2_plugin::host;
use af2_plugin::{Layout, Param};

use crate::library::Lib;

/// The largest block a plug-in is prepared for; longer blocks go through
/// in parts. The engine's block.
pub const MAX_BLOCK: usize = 2048;
/// Events one block can carry (more are dropped).
pub const MAX_EVENTS: usize = 2048;

/// What runs on the audio thread, under the instance's lock.
pub(crate) struct Running {
    /// None when the plug-in could not even start.
    pub plugin: Option<host::Instance>,
    /// The values (normalized) last sent, per parameter (NaN: none yet,
    /// so the first block sends every value).
    pub sent: Vec<f64>,
    pub sent_gen: u64,
    pub events: Vec<abi::Event>,
    /// Mono plug-ins: the mixed channel.
    pub mono: Vec<f32>,
}

impl Running {
    pub fn start(lib: &Lib, rate: u32, state: Option<&[u8]>) -> (Running, Option<String>) {
        let n = lib.info().params.len();
        let mut why = None;
        let plugin = match lib.loaded.create() {
            Ok(mut p) => {
                let ok = p.prepare(rate as f64, MAX_BLOCK)
                    && state.is_none_or(|s| s.is_empty() || p.load_state(s));
                if !ok {
                    why = p.failure();
                }
                Some(p)
            }
            Err(e) => {
                why = Some(e);
                None
            }
        };
        (
            Running {
                plugin,
                sent: vec![f64::NAN; n],
                sent_gen: 0,
                events: Vec::with_capacity(MAX_EVENTS),
                mono: if lib.info().layout == Layout::Mono {
                    vec![0.0; MAX_BLOCK]
                } else {
                    Vec::new()
                },
            },
            why,
        )
    }

    pub fn failed(&self) -> bool {
        self.plugin.as_ref().is_none_or(|p| p.is_failed())
    }
}

/// Parameter values as the interface sets them (normalized 0..1, as f64
/// bits) and a counter that moves with every change.
pub(crate) struct Values {
    pub v: Box<[AtomicU64]>,
    pub gen: AtomicU64,
}

impl Values {
    pub fn new(params: &[Param], d: Option<&PluginData>) -> Values {
        let v: Vec<AtomicU64> = params
            .iter()
            .map(|p| {
                let x = d
                    .and_then(|d| d.param(p.id))
                    .unwrap_or_else(|| p.default_normalized())
                    .clamp(0.0, 1.0);
                AtomicU64::new(x.to_bits())
            })
            .collect();
        Values {
            v: v.into_boxed_slice(),
            gen: AtomicU64::new(1),
        }
    }

    pub fn snapshot(&self) -> Values {
        Values {
            v: self
                .v
                .iter()
                .map(|a| AtomicU64::new(a.load(Ordering::Relaxed)))
                .collect(),
            gen: AtomicU64::new(1),
        }
    }

    pub fn get(&self, i: usize) -> f64 {
        f64::from_bits(self.v[i].load(Ordering::Relaxed))
    }

    pub fn set(&self, i: usize, x: f64) {
        self.v[i].store(x.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.gen.fetch_add(1, Ordering::Release);
    }
}

/// A plug-in copy for one slot (`key`: the slot's running-copy id).
pub struct Instance {
    pub key: String,
    pub rate: u32,
    pub(crate) run: Mutex<Running>,
    pub(crate) values: Values,
    /// Parameter ids, sorted, with their index in the list.
    ids: Box<[(u32, usize)]>,
    failed: AtomicBool,
    why: Mutex<Option<String>>,
    latency: AtomicU32,
    latency_moved: AtomicBool,
    /// The crash was told to the user.
    reported: AtomicBool,
    /// The state (base64) last loaded into or read from the plug-in.
    last_state: Mutex<Option<String>>,
    /// Kept last: the library outlives the plug-in in `run`.
    pub lib: Arc<Lib>,
}

impl Instance {
    /// Starts a copy with a slot's settings (`d`: values and state).
    /// Never fails: a plug-in that cannot start is a failed instance.
    pub fn start(key: &str, lib: Arc<Lib>, rate: u32, d: &PluginData) -> Instance {
        let state = d.state.as_deref().and_then(crate::base64::decode);
        let (mut run, why) = Running::start(&lib, rate, state.as_deref());
        let latency = run.plugin.as_mut().map_or(0, |p| p.latency());
        let mut ids: Vec<(u32, usize)> = lib
            .info()
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id, i))
            .collect();
        ids.sort_unstable();
        Instance {
            key: key.to_string(),
            rate,
            failed: AtomicBool::new(run.failed()),
            why: Mutex::new(why),
            run: Mutex::new(run),
            values: Values::new(&lib.info().params, Some(d)),
            ids: ids.into_boxed_slice(),
            latency: AtomicU32::new(latency),
            latency_moved: AtomicBool::new(false),
            reported: AtomicBool::new(false),
            last_state: Mutex::new(d.state.clone()),
            lib,
        }
    }

    pub fn plugin_id(&self) -> &str {
        self.lib.id()
    }

    pub fn params(&self) -> &[Param] {
        &self.lib.info().params
    }

    /// The index of parameter `id` in the list. No allocation.
    pub fn index(&self, id: u32) -> Option<usize> {
        self.ids
            .binary_search_by_key(&id, |(i, _)| *i)
            .ok()
            .map(|k| self.ids[k].1)
    }

    /// A parameter's value now (0..1).
    pub fn value(&self, id: u32) -> Option<f64> {
        self.index(id).map(|i| self.values.get(i))
    }

    /// Sets a parameter (0..1) from the interface: it reaches the plug-in
    /// with the next block.
    pub fn set_param(&self, id: u32, v: f64) {
        if let Some(i) = self.index(id) {
            if self.values.get(i) != v {
                self.values.set(i, v);
            }
        }
    }

    /// Parameter `id` at `v` (0..1) as text ("440 Hz").
    pub fn text(&self, id: u32, v: f64) -> Option<String> {
        let p = self.lib.info().param(id)?;
        Some(self.lib.loaded.param_text(id, p.plain(v)))
    }

    pub fn latency(&self) -> usize {
        self.latency.load(Ordering::Relaxed) as usize
    }

    /// True once after the plug-in's latency changed (the mix should be
    /// built again to line up with it).
    pub fn take_latency_moved(&self) -> bool {
        self.latency_moved.swap(false, Ordering::Relaxed)
    }

    pub fn is_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub(crate) fn mark_failed(&self) {
        self.failed.store(true, Ordering::Relaxed);
    }

    /// Why it failed (a panic's message), when it has. Takes the lock
    /// (interface thread only).
    pub fn failure(&self) -> Option<String> {
        if !self.is_failed() {
            return None;
        }
        let mut why = self.why.lock().unwrap_or_else(|e| e.into_inner());
        if why.is_none() {
            let mut run = self.lock();
            *why = Some(
                run.plugin
                    .as_mut()
                    .and_then(|p| p.failure())
                    .unwrap_or_else(|| "The plug-in stopped.".into()),
            );
        }
        why.clone()
    }

    /// True once after it failed (to tell the user once).
    pub fn take_crash_report(&self) -> bool {
        self.is_failed() && !self.reported.swap(true, Ordering::Relaxed)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Running> {
        self.run.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The lock, for the audio thread: never waits more than a moment
    /// (the interface holds it only to read or load a state, usually for
    /// microseconds); None when it stays taken.
    pub(crate) fn try_lock(&self) -> Option<MutexGuard<'_, Running>> {
        for _ in 0..256 {
            match self.run.try_lock() {
                Ok(g) => return Some(g),
                Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
                Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
            }
        }
        None
    }

    /// The plug-in's settings now (base64), read from it; None when it
    /// has failed. Takes the lock briefly (interface thread).
    pub fn state_now(&self) -> Option<String> {
        let bytes = self.lock().plugin.as_mut()?.save_state()?;
        let s = crate::base64::encode(&bytes);
        *self.last_state.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.clone());
        Some(s)
    }

    /// The plug-in's own panel, when it has one and has not failed. Takes
    /// the lock for as long as the plug-in takes to make it (interface
    /// thread; the audio thread lets a block through untouched if it
    /// cannot wait). The editor is separate from then on: drawing it
    /// never takes the lock.
    pub fn create_editor(&self) -> Option<host::Editor> {
        if !self.lib.info().has_editor || self.is_failed() {
            return None;
        }
        self.lock().plugin.as_mut()?.create_editor()
    }

    /// The plug-in follows a slot's saved settings (after an undo, a
    /// preset): changed values go with the next block, a changed state is
    /// loaded (and every value sent again after it).
    pub fn sync(&self, d: &PluginData) {
        for (i, p) in self.params().iter().enumerate() {
            if let Some(v) = d.param(p.id) {
                if (self.values.get(i) - v).abs() > 1e-12 {
                    self.values.set(i, v);
                }
            }
        }
        let mut last = self.last_state.lock().unwrap_or_else(|e| e.into_inner());
        if d.state.is_some() && d.state != *last {
            if let Some(bytes) = d.state.as_deref().and_then(crate::base64::decode) {
                let mut run = self.lock();
                if let Some(p) = run.plugin.as_mut() {
                    if !p.load_state(&bytes) {
                        self.mark_failed();
                    }
                }
                run.sent.fill(f64::NAN);
            }
            *last = d.state.clone();
        }
    }

    /// A private copy for an offline render: the same plug-in started
    /// afresh with this copy's settings now, so the render is the same
    /// every time whatever plays meanwhile.
    pub(crate) fn offline_copy(&self, fallback: &PluginData) -> (Running, Values) {
        let state = if self.is_failed() {
            fallback.state.as_deref().and_then(crate::base64::decode)
        } else {
            self.lock().plugin.as_mut().and_then(|p| p.save_state())
        };
        let (run, _) = Running::start(&self.lib, self.rate, state.as_deref());
        (run, self.values.snapshot())
    }
}

/// An automation change waiting for the next block: (parameter index,
/// value 0..1, frame).
pub(crate) type Auto = (usize, f64, u32);

/// Runs one block of `frames` through `run`: values the interface moved
/// (at frame 0), then automation at its frames, then `notes`, all in time
/// order, in parts of [`MAX_BLOCK`]. `chans` are processed in place.
/// False when the plug-in has failed (the channels are then silent). No
/// allocation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_block(
    run: &mut Running,
    inst: &Instance,
    values: &Values,
    auto: &mut Vec<Auto>,
    notes: &[abi::Event],
    transport: &abi::Transport,
    l: &mut [f32],
    r: &mut [f32],
) -> bool {
    let frames = l.len().min(r.len());
    if run.failed() {
        auto.clear();
        l.fill(0.0);
        r.fill(0.0);
        return false;
    }
    let params = &inst.lib.info().params;
    run.events.clear();
    let gen = values.gen.load(Ordering::Acquire);
    if gen != run.sent_gen || run.sent.iter().any(|s| s.is_nan()) {
        for (i, p) in params.iter().enumerate() {
            let v = values.get(i);
            if run.sent[i] != v && run.events.len() < MAX_EVENTS {
                run.sent[i] = v;
                run.events.push(abi::Event {
                    offset: 0,
                    kind: abi::EVENT_PARAM,
                    id: p.id,
                    value: p.plain(v),
                    ..Default::default()
                });
            }
        }
        run.sent_gen = gen;
    }
    let last = frames.saturating_sub(1) as u32;
    for &(i, v, at) in auto.iter() {
        let Some(p) = params.get(i) else {
            continue;
        };
        // The interface shows automated values too.
        values.v[i].store(v.to_bits(), Ordering::Relaxed);
        if run.sent[i] == v || run.events.len() >= MAX_EVENTS {
            continue;
        }
        run.sent[i] = v;
        run.events.push(abi::Event {
            offset: at.min(last),
            kind: abi::EVENT_PARAM,
            id: p.id,
            value: p.plain(v),
            ..Default::default()
        });
    }
    auto.clear();
    for e in notes {
        if run.events.len() >= MAX_EVENTS {
            break;
        }
        let mut e = *e;
        e.offset = e.offset.min(last);
        run.events.push(e);
    }
    // In time order; at one time parameters before notes (pushed first,
    // and the sort is stable). Insertion sort: short and nearly sorted.
    let ev = &mut run.events;
    for k in 1..ev.len() {
        let mut j = k;
        while j > 0 && ev[j - 1].offset > ev[j].offset {
            ev.swap(j - 1, j);
            j -= 1;
        }
    }
    let Running {
        plugin,
        events,
        mono,
        ..
    } = run;
    let Some(plugin) = plugin.as_mut() else {
        return false;
    };
    let mut ok = true;
    let mut at = 0usize;
    let mut k = 0usize;
    while at < frames && ok {
        let n = (frames - at).min(MAX_BLOCK);
        // This part's events, made relative to it.
        let first = k;
        while k < events.len() && (events[k].offset as usize) < at + n {
            events[k].offset -= at as u32;
            k += 1;
        }
        let part = &events[first..k];
        let (pl, pr) = (&mut l[at..at + n], &mut r[at..at + n]);
        if mono.is_empty() {
            ok = plugin.process(&mut [pl, pr], part, transport);
        } else {
            let m = &mut mono[..n];
            for ((x, a), b) in m.iter_mut().zip(pl.iter()).zip(pr.iter()) {
                *x = (a + b) * 0.5;
            }
            ok = plugin.process(&mut [&mut *m], part, transport);
            pl.copy_from_slice(m);
            pr.copy_from_slice(m);
        }
        at += n;
    }
    if !ok {
        l.fill(0.0);
        r.fill(0.0);
        inst.mark_failed();
        return false;
    }
    let lat = plugin.latency();
    if lat != inst.latency.load(Ordering::Relaxed) {
        inst.latency.store(lat, Ordering::Relaxed);
        inst.latency_moved.store(true, Ordering::Relaxed);
    }
    true
}
