// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! One block of processing: the audio, the events in it and where the
//! session is. Nothing here allocates.

use crate::abi;

/// A note or controller, the shape AudiForm 2's own instruments take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoteEvent {
    /// Velocity 0..1; `tuning` in cents off the key.
    On {
        pitch: u8,
        velocity: f32,
        channel: u8,
        tuning: f32,
    },
    Off {
        pitch: u8,
        channel: u8,
    },
    /// 0..127 as in MIDI, 128 channel aftertouch, 129 pitch bend; value
    /// 0..1 (pitch bend: 0.5 is the middle).
    Control {
        controller: u8,
        value: f32,
        channel: u8,
    },
}

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EventKind {
    /// Parameter `id` is now `value`, in its own units.
    Param { id: u32, value: f32 },
    Note(NoteEvent),
}

/// Something at a frame of the block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// The frame it happens at, from the start of the block (or of the
    /// segment, inside [`Context::for_each_segment`]).
    pub offset: u32,
    pub kind: EventKind,
}

impl Event {
    /// The safe form of a raw event; None for kinds this SDK does not
    /// know (from a newer host).
    pub fn from_raw(e: &abi::Event) -> Option<Event> {
        let kind = match e.kind {
            abi::EVENT_PARAM => EventKind::Param {
                id: e.id,
                value: e.value,
            },
            abi::EVENT_NOTE_ON => EventKind::Note(NoteEvent::On {
                pitch: e.id.min(127) as u8,
                velocity: e.value,
                channel: e.channel.min(15) as u8,
                tuning: e.extra,
            }),
            abi::EVENT_NOTE_OFF => EventKind::Note(NoteEvent::Off {
                pitch: e.id.min(127) as u8,
                channel: e.channel.min(15) as u8,
            }),
            abi::EVENT_CONTROL => EventKind::Note(NoteEvent::Control {
                controller: e.id.min(255) as u8,
                value: e.value,
                channel: e.channel.min(15) as u8,
            }),
            _ => return None,
        };
        Some(Event {
            offset: e.offset,
            kind,
        })
    }

    /// The raw form, for hosts.
    pub fn to_raw(&self) -> abi::Event {
        let mut r = abi::Event {
            offset: self.offset,
            ..Default::default()
        };
        match self.kind {
            EventKind::Param { id, value } => {
                r.kind = abi::EVENT_PARAM;
                r.id = id;
                r.value = value;
            }
            EventKind::Note(NoteEvent::On {
                pitch,
                velocity,
                channel,
                tuning,
            }) => {
                r.kind = abi::EVENT_NOTE_ON;
                r.id = pitch as u32;
                r.channel = channel as u32;
                r.value = velocity;
                r.extra = tuning;
            }
            EventKind::Note(NoteEvent::Off { pitch, channel }) => {
                r.kind = abi::EVENT_NOTE_OFF;
                r.id = pitch as u32;
                r.channel = channel as u32;
            }
            EventKind::Note(NoteEvent::Control {
                controller,
                value,
                channel,
            }) => {
                r.kind = abi::EVENT_CONTROL;
                r.id = controller as u32;
                r.channel = channel as u32;
                r.value = value;
            }
        }
        r
    }
}

/// Where the session is at the start of the block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transport {
    /// Quarter notes per minute (0 when unknown).
    pub tempo: f64,
    /// Timeline seconds.
    pub seconds: f64,
    /// Quarter notes from the session start.
    pub beats: f64,
    /// The session plays (or renders an export).
    pub playing: bool,
    /// The time signature, (4, 4) in 4/4; (0, 0) when unknown.
    pub signature: (u32, u32),
}

impl Transport {
    pub fn from_raw(t: &abi::Transport) -> Transport {
        Transport {
            tempo: t.tempo,
            seconds: t.seconds,
            beats: t.beats,
            playing: t.playing != 0,
            signature: (t.sig_num, t.sig_den),
        }
    }

    pub fn to_raw(&self) -> abi::Transport {
        abi::Transport {
            tempo: self.tempo,
            seconds: self.seconds,
            beats: self.beats,
            playing: self.playing as u32,
            sig_num: self.signature.0,
            sig_den: self.signature.1,
            reserved: 0,
        }
    }
}

/// The events of a block (or segment), in time order.
#[derive(Clone)]
pub struct Events<'a> {
    raw: std::slice::Iter<'a, abi::Event>,
    /// Subtracted from each offset (a segment's start).
    base: u32,
}

impl Iterator for Events<'_> {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        for r in self.raw.by_ref() {
            if let Some(mut e) = Event::from_raw(r) {
                e.offset = e.offset.saturating_sub(self.base);
                return Some(e);
            }
        }
        None
    }
}

/// One block: audio processed in place, its events and the transport.
///
/// ```
/// # use af2_plugin::{Context, EventKind};
/// fn process(gain: &mut f32, ctx: &mut Context<'_>) {
///     for e in ctx.events() {
///         if let EventKind::Param { id: 0, value } = e.kind {
///             *gain = value;
///         }
///     }
///     let g = *gain;
///     ctx.for_each_channel(|_, ch| ch.iter_mut().for_each(|x| *x *= g));
/// }
/// ```
pub struct Context<'a> {
    channels: &'a [*mut f32],
    frames: usize,
    events: &'a [abi::Event],
    transport: Transport,
}

impl<'a> Context<'a> {
    /// A context over raw parts.
    ///
    /// # Safety
    /// Each pointer in `channels` must point at `frames` writable samples,
    /// no two may overlap, and all must stay valid for `'a`.
    pub unsafe fn from_raw_parts(
        channels: &'a [*mut f32],
        frames: usize,
        events: &'a [abi::Event],
        transport: Transport,
    ) -> Context<'a> {
        Context {
            channels,
            frames,
            events,
            transport,
        }
    }

    /// Frames in this block (never more than `prepare`'s `max_block`).
    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// Channel `i`'s samples. Panics when there is no channel `i`.
    pub fn channel(&mut self, i: usize) -> &mut [f32] {
        let p = self.channels[i];
        // SAFETY: the host gives `frames` writable samples per channel,
        // and `&mut self` keeps this the only slice handed out.
        unsafe { std::slice::from_raw_parts_mut(p, self.frames) }
    }

    /// Left and right, when there are two channels or more.
    pub fn stereo(&mut self) -> Option<(&mut [f32], &mut [f32])> {
        if self.channels.len() < 2 {
            return None;
        }
        let (a, b) = (self.channels[0], self.channels[1]);
        // SAFETY: two different channels never overlap.
        unsafe {
            Some((
                std::slice::from_raw_parts_mut(a, self.frames),
                std::slice::from_raw_parts_mut(b, self.frames),
            ))
        }
    }

    /// Runs `f` on each channel in turn (its index and samples).
    pub fn for_each_channel(&mut self, mut f: impl FnMut(usize, &mut [f32])) {
        for (i, p) in self.channels.iter().enumerate() {
            // SAFETY: as in `channel`; one slice at a time.
            f(i, unsafe { std::slice::from_raw_parts_mut(*p, self.frames) });
        }
    }

    /// The block's events, in time order.
    pub fn events(&self) -> Events<'a> {
        Events {
            raw: self.events.iter(),
            base: 0,
        }
    }

    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    /// Cuts the block where events happen and runs `f` on each piece in
    /// order: the events at its first frame, then its audio. The easy way
    /// to be sample-accurate: take the events, then render the segment
    /// with the new settings.
    pub fn for_each_segment(&mut self, mut f: impl FnMut(&mut Segment<'_>)) {
        let n = self.frames;
        let mut at = 0usize;
        let mut k = 0usize;
        let ev = self.events;
        while at < n || (n == 0 && k < ev.len()) {
            // The events at `at` (an offset past the block counts as its
            // last frame).
            let first = k;
            while k < ev.len() && (ev[k].offset as usize).min(n.saturating_sub(1)) <= at {
                k += 1;
            }
            let next = ev
                .get(k)
                .map_or(n, |e| (e.offset as usize).min(n.saturating_sub(1)).max(at + 1))
                .min(n);
            let mut seg = Segment {
                channels: self.channels,
                start: at,
                frames: next.saturating_sub(at),
                events: &ev[first..k],
                base: at as u32,
            };
            f(&mut seg);
            if n == 0 {
                break;
            }
            at = next;
        }
    }
}

/// A piece of a block between two event times (see
/// [`Context::for_each_segment`]).
pub struct Segment<'a> {
    channels: &'a [*mut f32],
    start: usize,
    frames: usize,
    events: &'a [abi::Event],
    base: u32,
}

impl Segment<'_> {
    /// Where the segment starts in the block.
    pub fn start(&self) -> usize {
        self.start
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// The events at the segment's first frame (offsets 0).
    pub fn events(&self) -> Events<'_> {
        Events {
            raw: self.events.iter(),
            base: self.base,
        }
    }

    /// Channel `i`'s samples in this segment.
    pub fn channel(&mut self, i: usize) -> &mut [f32] {
        // SAFETY: inside the block the host gave.
        unsafe { std::slice::from_raw_parts_mut(self.channels[i].add(self.start), self.frames) }
    }

    /// Left and right in this segment.
    pub fn stereo(&mut self) -> Option<(&mut [f32], &mut [f32])> {
        if self.channels.len() < 2 {
            return None;
        }
        // SAFETY: two different channels, inside the block.
        unsafe {
            Some((
                std::slice::from_raw_parts_mut(self.channels[0].add(self.start), self.frames),
                std::slice::from_raw_parts_mut(self.channels[1].add(self.start), self.frames),
            ))
        }
    }

    pub fn for_each_channel(&mut self, mut f: impl FnMut(usize, &mut [f32])) {
        for (i, p) in self.channels.iter().enumerate() {
            // SAFETY: inside the block; one slice at a time.
            f(i, unsafe {
                std::slice::from_raw_parts_mut(p.add(self.start), self.frames)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_cut_at_each_event_time() {
        let mut l = [0.0f32; 10];
        let mut r = [0.0f32; 10];
        let ptrs = [l.as_mut_ptr(), r.as_mut_ptr()];
        let ev = [
            Event {
                offset: 0,
                kind: EventKind::Param { id: 0, value: 1.0 },
            }
            .to_raw(),
            Event {
                offset: 4,
                kind: EventKind::Param { id: 0, value: 2.0 },
            }
            .to_raw(),
            Event {
                offset: 4,
                kind: EventKind::Param { id: 1, value: 5.0 },
            }
            .to_raw(),
            Event {
                offset: 7,
                kind: EventKind::Param { id: 0, value: 3.0 },
            }
            .to_raw(),
        ];
        let mut ctx = unsafe { Context::from_raw_parts(&ptrs, 10, &ev, Transport::default()) };
        let mut seen = Vec::new();
        let mut g = 0.0;
        ctx.for_each_segment(|s| {
            let n = s.events().count();
            for e in s.events() {
                assert_eq!(e.offset, 0);
                if let EventKind::Param { id: 0, value } = e.kind {
                    g = value;
                }
            }
            seen.push((s.start(), s.frames(), n));
            let (a, b) = s.stereo().unwrap();
            a.fill(g);
            b.fill(-g);
        });
        assert_eq!(seen, vec![(0, 4, 1), (4, 3, 2), (7, 3, 1)]);
        assert_eq!(l, [1.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 3.0, 3.0, 3.0]);
        assert_eq!(r[9], -3.0);
        // No events: one segment, the whole block.
        let mut ctx = unsafe { Context::from_raw_parts(&ptrs, 10, &[], Transport::default()) };
        let mut n = 0;
        ctx.for_each_segment(|s| {
            assert_eq!((s.start(), s.frames()), (0, 10));
            n += 1;
        });
        assert_eq!(n, 1);
    }

    #[test]
    fn raw_events_round_trip() {
        let all = [
            EventKind::Param { id: 7, value: 0.5 },
            EventKind::Note(NoteEvent::On {
                pitch: 60,
                velocity: 0.8,
                channel: 2,
                tuning: -12.0,
            }),
            EventKind::Note(NoteEvent::Off {
                pitch: 60,
                channel: 2,
            }),
            EventKind::Note(NoteEvent::Control {
                controller: 129,
                value: 0.5,
                channel: 0,
            }),
        ];
        for kind in all {
            let e = Event { offset: 3, kind };
            assert_eq!(Event::from_raw(&e.to_raw()), Some(e));
        }
        let unknown = abi::Event {
            kind: 99,
            ..Default::default()
        };
        assert_eq!(Event::from_raw(&unknown), None);
    }
}
