// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Core types shared by every part of Audiform2: planar audio buffers,
//! the multitrack session model, and a generic undo history.

pub mod automation;
pub mod buffer;
pub mod chan;
pub mod drums;
mod edit_ops;
pub use edit_ops::SHRUNK_TRACK_H;
pub mod history;
pub mod midi;
pub mod midi_live;
pub mod noteops;
pub mod pitch_notes;
pub mod plugin;
pub mod quantize;
pub mod session;
pub mod space;
pub mod synth_model;
pub mod time;

pub use buffer::{AudioBuffer, Range};
pub use chan::{chans, Chan};
pub use history::History;
pub use session::{
    Clip, ClipId, ClipProps, ClipStretch, EffectSlot, Marker, MediaId, MediaItem, Rack, Send,
    Session, StretchKind, StretchMode, Track, TrackId, TrackKind,
};
