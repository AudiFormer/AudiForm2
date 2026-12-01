// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Native plug-ins in the engine: an effect in a chain ([`NativeEffect`])
//! and a MIDI track's instrument ([`NativeInstrument`]). Both process in
//! place on the audio thread, with no copies of the sound.

use std::sync::Arc;

use af2_core::plugin::PluginData;
use af2_core::EffectSlot;
use af2_dsp::instrument::{Instrument, NoteEvent, Timed, Use};
use af2_dsp::live::{Live, Transport};
use af2_plugin::abi;

use crate::instance::{run_block, Auto, Instance, Running, Values, MAX_EVENTS};

/// Automation changes one block can carry.
const MAX_AUTO: usize = 1024;

fn raw_transport(t: &Transport) -> abi::Transport {
    abi::Transport {
        tempo: t.tempo,
        seconds: t.seconds,
        beats: t.beats,
        playing: t.playing as u32,
        sig_num: t.sig_num,
        sig_den: t.sig_den,
        reserved: 0,
    }
}

/// A copy of its own: an offline render's (see [`Live::set_offline`];
/// its values a snapshot), or another speaker pair's (see [`Live::vary`];
/// the running copy's values).
struct Own {
    run: Running,
    values: Option<Values>,
}

/// What both kinds share: the running copy, an offline copy, and what
/// waits for the next block.
struct Handle {
    inst: Arc<Instance>,
    own: Option<Box<Own>>,
    auto: Vec<Auto>,
    transport: abi::Transport,
    /// The slot's saved settings, for an offline copy of a failed one.
    data: PluginData,
}

impl Handle {
    fn new(inst: Arc<Instance>, slot: &EffectSlot) -> Handle {
        Handle {
            inst,
            own: None,
            auto: Vec::with_capacity(MAX_AUTO),
            transport: abi::Transport::default(),
            data: slot.plugin_data(),
        }
    }

    fn queue(&mut self, id: u32, v: f64, offset: u32) {
        let Some(i) = self.inst.index(id) else {
            return;
        };
        if self.auto.len() < MAX_AUTO {
            self.auto.push((i, v.clamp(0.0, 1.0), offset));
        } else if let Some(last) = self.auto.iter_mut().rev().find(|a| a.0 == i) {
            // Full: the latest value replaces the last one waiting.
            last.1 = v.clamp(0.0, 1.0);
        }
    }

    /// One block in place. `dry`: when the running copy is busy (the
    /// interface is saving its state), leave the sound as it is (an
    /// effect) instead of silencing it (an instrument).
    fn block(&mut self, notes: &[abi::Event], l: &mut [f32], r: &mut [f32], dry: bool) {
        let inst: &Instance = &self.inst;
        let (own, auto, transport) = (&mut self.own, &mut self.auto, &self.transport);
        if let Some(o) = own.as_deref_mut() {
            let values = o.values.as_ref().unwrap_or(&inst.values);
            run_block(&mut o.run, inst, values, auto, notes, transport, l, r);
            return;
        }
        match inst.try_lock() {
            Some(mut run) => {
                run_block(&mut run, inst, &inst.values, auto, notes, transport, l, r);
            }
            None => {
                if !dry {
                    l.fill(0.0);
                    r.fill(0.0);
                }
            }
        }
    }

    fn reset(&mut self) {
        if let Some(o) = self.own.as_deref_mut() {
            if let Some(p) = o.run.plugin.as_mut() {
                p.reset();
            }
            return;
        }
        if let Some(mut run) = self.inst.try_lock() {
            if let Some(p) = run.plugin.as_mut() {
                if !p.reset() {
                    self.inst.mark_failed();
                }
            }
        }
    }

    fn set_offline(&mut self, offline: bool) {
        self.own = offline.then(|| {
            let (run, values) = self.inst.offline_copy(&self.data);
            Box::new(Own {
                run,
                values: Some(values),
            })
        });
    }

    /// Another speaker pair's copy: a plug-in of its own (its own
    /// filters and tails) following the running copy's values.
    fn vary(&mut self, k: usize) {
        if k > 0 && self.own.is_none() {
            let (run, _) = self.inst.offline_copy(&self.data);
            self.own = Some(Box::new(Own { run, values: None }));
        }
    }

    /// An offline copy starts with the same settings, so it is as late
    /// as the running copy.
    fn latency(&self) -> usize {
        self.inst.latency()
    }
}

/// A native effect in a chain.
pub struct NativeEffect {
    h: Handle,
}

impl NativeEffect {
    pub fn new(inst: Arc<Instance>, slot: &EffectSlot) -> NativeEffect {
        NativeEffect {
            h: Handle::new(inst, slot),
        }
    }

    pub fn instance(&self) -> &Arc<Instance> {
        &self.h.inst
    }
}

impl Live for NativeEffect {
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.h.block(&[], l, r, true);
    }

    /// Values go as parameter changes: see `set_plugin_param`.
    fn set(&mut self, _vals: &[f32]) {}

    fn reset(&mut self) {
        self.h.reset();
    }

    fn latency(&self) -> usize {
        self.h.latency()
    }

    fn set_offline(&mut self, offline: bool) {
        self.h.set_offline(offline);
    }

    fn vary(&mut self, k: usize) {
        self.h.vary(k);
    }

    fn set_plugin_param(&mut self, id: u32, v: f64) {
        self.h.queue(id, v, 0);
    }

    fn set_plugin_param_at(&mut self, id: u32, v: f64, offset: u32) {
        self.h.queue(id, v, offset);
    }

    fn set_transport(&mut self, t: &Transport) {
        self.h.transport = raw_transport(t);
    }

    fn runs(&self) -> usize {
        Arc::as_ptr(&self.h.inst) as usize
    }
}

/// A MIDI track's native instrument.
pub struct NativeInstrument {
    h: Handle,
    notes: Vec<abi::Event>,
    takes_pedal: bool,
}

impl NativeInstrument {
    pub fn new(inst: Arc<Instance>, slot: &EffectSlot) -> NativeInstrument {
        let takes_pedal = inst.lib.info().takes_pedal;
        NativeInstrument {
            h: Handle::new(inst, slot),
            notes: Vec::with_capacity(MAX_EVENTS),
            takes_pedal,
        }
    }

    pub fn instance(&self) -> &Arc<Instance> {
        &self.h.inst
    }
}

/// An instrument event in the C ABI's form.
pub fn raw_note(t: &Timed) -> abi::Event {
    let mut e = abi::Event {
        offset: t.offset,
        ..Default::default()
    };
    match t.event {
        NoteEvent::On {
            pitch,
            velocity,
            channel,
            tuning,
        } => {
            e.kind = abi::EVENT_NOTE_ON;
            e.id = pitch as u32;
            e.channel = channel as u32;
            e.value = velocity;
            e.extra = tuning;
        }
        NoteEvent::Off { pitch, channel } => {
            e.kind = abi::EVENT_NOTE_OFF;
            e.id = pitch as u32;
            e.channel = channel as u32;
        }
        NoteEvent::Control {
            controller,
            value,
            channel,
        } => {
            e.kind = abi::EVENT_CONTROL;
            e.id = controller as u32;
            e.channel = channel as u32;
            e.value = value;
        }
    }
    e
}

impl Instrument for NativeInstrument {
    fn render(&mut self, events: &[Timed], l: &mut [f32], r: &mut [f32]) {
        l.fill(0.0);
        r.fill(0.0);
        self.notes.clear();
        for t in events.iter().take(MAX_EVENTS) {
            self.notes.push(raw_note(t));
        }
        let notes = std::mem::take(&mut self.notes);
        self.h.block(&notes, l, r, false);
        self.notes = notes;
    }

    fn latency(&self) -> usize {
        self.h.latency()
    }

    fn reset(&mut self) {
        self.h.reset();
    }

    fn set_offline(&mut self, offline: bool) {
        self.h.set_offline(offline);
    }

    fn takes(&self, controller: u8) -> bool {
        controller != 64 || self.takes_pedal
    }

    fn set_plugin_param(&mut self, id: u32, v: f64) {
        self.h.queue(id, v, 0);
    }

    fn set_plugin_param_at(&mut self, id: u32, v: f64, offset: u32) {
        self.h.queue(id, v, offset);
    }

    fn set_transport(&mut self, t: &Transport) {
        self.h.transport = raw_transport(t);
    }
}

/// The effect for a native slot (None when its plug-in is not loaded or
/// is an instrument).
pub fn build_live(slot: &EffectSlot, rate: u32) -> Option<Box<dyn Live>> {
    let inst = crate::manager().live(slot, rate)?;
    if inst.lib.info().is_instrument() {
        return None;
    }
    Some(Box::new(NativeEffect::new(inst, slot)))
}

/// The instrument for a native slot (None when its plug-in is not loaded
/// or is an effect). `slot`'s running-copy id tells playback's copy from
/// the keys' (which ends in `#keys`).
pub fn build_instrument(slot: &EffectSlot, rate: u32, _use: Use) -> Option<Box<dyn Instrument>> {
    let inst = crate::manager().live(slot, rate)?;
    if !inst.lib.info().is_instrument() {
        return None;
    }
    Some(Box::new(NativeInstrument::new(inst, slot)))
}
