// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! Stand-ins: a native plug-in that replaces a third-party one
//! ([`crate::Info::stands_in_for`]) and carries its settings over
//! ([`crate::Plugin::import_foreign`]).
//!
//! AudiForm 2 hands [`crate::Plugin::import_foreign`] the original's
//! settings as it keeps them:
//!
//! - **The id**: `vst3:<32 hex digits>` for every third-party slot (VST 2
//!   and CLAP plug-ins get a class id of their own: VST 2 ones start
//!   `56535432` and carry the unique id next, CLAP ones start `434C4150`).
//! - **The values**: the original's parameters by their ids, normalized
//!   `0..=1` as VST3 and CLAP hosts store them.
//! - **The state**: the original's saved settings. For a VST3 plug-in:
//!   a little-endian `u32` component length, the component's state,
//!   then the controller's state ([`vst3_component_state`] picks the
//!   component's). For VST 2: its chunk. For CLAP: its state stream.

use std::collections::BTreeMap;

/// What [`crate::Plugin::import_foreign`] made of the original's
/// settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Imported {
    /// The stand-in's parameter values, in each parameter's own units
    /// (`min..=max`). Parameters left out keep their defaults; unknown
    /// ids are ignored.
    pub params: Vec<(u32, f32)>,
    /// The stand-in's own state, handed to [`crate::Plugin::load_state`]
    /// (None: none).
    pub state: Option<Vec<u8>>,
}

/// The original's settings, as [`crate::Plugin::import_foreign`] gets them.
#[derive(Clone, Copy, Debug)]
pub struct Foreign<'a> {
    /// The original's id (`vst3:<32 hex>`).
    pub id: &'a str,
    /// Its name as the session gives it ("" when unknown).
    pub name: &'a str,
    /// Its maker as the session gives it ("" when unknown).
    pub vendor: &'a str,
    /// Its saved state (None: the session had none).
    pub state: Option<&'a [u8]>,
    /// Its parameter values by id, normalized 0..=1.
    pub params: &'a BTreeMap<u32, f64>,
}

/// The component's part of a VST3 state as AudiForm 2 keeps it (a `u32`
/// length, the component's state, the controller's): None when the
/// lengths do not add up.
pub fn vst3_component_state(state: &[u8]) -> Option<&[u8]> {
    let len = u32::from_le_bytes(state.get(..4)?.try_into().ok()?) as usize;
    state.get(4..4usize.checked_add(len)?)
}

/// The controller's part of a VST3 state as AudiForm 2 keeps it.
pub fn vst3_controller_state(state: &[u8]) -> Option<&[u8]> {
    let len = u32::from_le_bytes(state.get(..4)?.try_into().ok()?) as usize;
    state.get(4usize.checked_add(len)?..)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vst3_states_split() {
        let s = [2, 0, 0, 0, 7, 8, 9];
        assert_eq!(vst3_component_state(&s), Some(&[7u8, 8][..]));
        assert_eq!(vst3_controller_state(&s), Some(&[9u8][..]));
        assert_eq!(vst3_component_state(&[9, 0, 0, 0, 1]), None);
        assert_eq!(vst3_component_state(&[1]), None);
    }
}
