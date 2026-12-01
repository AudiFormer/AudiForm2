// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! # af2-plugin: native Rust plug-ins for AudiForm 2
//!
//! Write an effect or an instrument as a plain Rust type, implement
//! [`Plugin`], add [`export!`], and build a `cdylib`. AudiForm 2 loads the
//! library from its plug-ins folder and runs it inside its effect chain
//! on the audio thread, with no copies and no extra process, like its
//! own effects.
//!
//! ```
//! use af2_plugin::{Context, EventKind, Info, Param, Plugin};
//!
//! pub struct Gain {
//!     gain: f32,
//! }
//!
//! impl Plugin for Gain {
//!     const INFO: Info = Info::new("com.example.gain", "Gain")
//!         .vendor("Example")
//!         .version("1.0.0")
//!         .category("Tools");
//!
//!     fn params() -> Vec<Param> {
//!         vec![Param::new(0, "Gain", -24.0, 24.0, 0.0).unit("dB")]
//!     }
//!
//!     fn new() -> Self {
//!         Gain { gain: 1.0 }
//!     }
//!
//!     fn prepare(&mut self, _sample_rate: f32, _max_block: usize) {}
//!
//!     fn process(&mut self, ctx: &mut Context<'_>) {
//!         ctx.for_each_segment(|seg| {
//!             for e in seg.events() {
//!                 if let EventKind::Param { id: 0, value } = e.kind {
//!                     self.gain = 10f32.powf(value / 20.0);
//!                 }
//!             }
//!             let g = self.gain;
//!             seg.for_each_channel(|_, ch| ch.iter_mut().for_each(|x| *x *= g));
//!         });
//!     }
//! }
//!
//! // In a cdylib crate:
//! // af2_plugin::export!(Gain);
//! ```
//!
//! ## The rules of `process`
//!
//! It runs on the audio thread, against a deadline. In `process` (and in
//! `reset`): **no allocation** (no `Vec::push` past capacity, no `String`,
//! no `Box::new`, no `format!`), **no locks** (no `Mutex`, no channels
//! that block), **no I/O** (no files, no printing, no logging) and no
//! waiting of any kind. Allocate everything in [`Plugin::new`] or
//! [`Plugin::prepare`].
//!
//! ## Panics
//!
//! A panic never reaches AudiForm 2. Every call into the plug-in is
//! wrapped in `catch_unwind`; a plug-in that panics is marked failed,
//! goes silent, and its slot offers a reload. Keep the default
//! `panic = "unwind"` in your plug-in's profile: with `panic = "abort"` a
//! panic ends the whole app.
//!
//! ## Parameters and state
//!
//! AudiForm 2 keeps the value of every [`Param`], saves it with the
//! session, draws it on its device panel and automates it. Changes arrive
//! in `process` as [`EventKind::Param`] events at the frame they happen,
//! in the parameter's own units. The first block after loading carries
//! every parameter's value. [`Plugin::save_state`] is for anything else
//! (a loaded table, a mode); parameter values are sent again after
//! [`Plugin::load_state`].
//!
//! ## A panel of its own
//!
//! Without one, AudiForm 2 draws a device panel from the parameters. With
//! [`Info::editor`] and [`Plugin::editor`], the plug-in draws its own face
//! on a [`editor::Canvas`] (a display list AudiForm 2 renders with its own
//! fonts) and moves parameters through [`editor::Params`]; see
//! [`editor`].
//!
//! ## Standing in for another plug-in
//!
//! A plug-in can replace a third-party VST3, VST 2 or CLAP plug-in the
//! user owns ([`Info::stands_in_for`]): sessions that use the original
//! then load the native one, and [`Plugin::import_foreign`] carries the
//! original's settings over. See [`foreign`].
//!
//! See `docs/native-plugins.md` in the AudiForm 2 repository for the quick
//! start, the ABI promise and debugging.

pub mod abi;
pub mod editor;
pub mod export;
pub mod foreign;
pub mod host;
mod param;
mod process;

pub use foreign::{Foreign, Imported};
pub use param::{Info, Kind, Layout, Param, StandIn, Tail};
pub use process::{Context, Event, EventKind, Events, NoteEvent, Segment, Transport};

/// A native plug-in: an effect or an instrument ([`Info::kind`]).
///
/// The host calls one instance from one thread at a time. `new`,
/// `prepare`, `save_state` and `load_state` run off the audio thread and
/// may allocate; `process` and `reset` run on it and must not (see the
/// crate docs).
pub trait Plugin: Send + Sized + 'static {
    /// Who the plug-in is.
    const INFO: Info;

    /// The parameters, in the order the device panel shows them. Called
    /// once, when the library loads.
    fn params() -> Vec<Param> {
        Vec::new()
    }

    /// A parameter value as text ("440 Hz", "Sawtooth"); None leaves it
    /// to the host (a choice's label, or the number and its unit). Called
    /// from the interface thread with no instance, at any time.
    fn param_text(id: u32, value: f32) -> Option<String> {
        let _ = (id, value);
        None
    }

    /// A new instance, at its defaults.
    fn new() -> Self;

    /// Before the first block, and again whenever the rate or the largest
    /// block changes. Allocate buffers here.
    fn prepare(&mut self, sample_rate: f32, max_block: usize);

    /// One block, processed in place. Real-time: see the crate docs.
    fn process(&mut self, ctx: &mut Context<'_>);

    /// Forget tails, envelopes and voices (a jump, a stop). Real-time.
    fn reset(&mut self) {}

    /// How many samples late the output is; the host lines everything
    /// else up with it. Read after `prepare` and after each block.
    fn latency(&self) -> u32 {
        0
    }

    /// How long the sound rings on after the input stops.
    fn tail(&self) -> Tail {
        Tail::Samples(0)
    }

    /// Settings beyond the parameters, saved with the session.
    fn save_state(&self) -> Vec<u8> {
        Vec::new()
    }

    /// Settings saved by `save_state` (perhaps by an older version of
    /// the plug-in: be forgiving).
    fn load_state(&mut self, data: &[u8]) {
        let _ = data;
    }

    /// The plug-in's own panel (see [`editor`]), asked for when its window
    /// opens; also set [`Info::editor`]. None (the default) leaves the
    /// host's generic device panel. Called on the interface thread while
    /// the audio thread waits for this instance: keep it quick (clone the
    /// `Arc`s the editor shares with `process`, nothing more). The editor
    /// never reaches the instance again.
    fn editor(&mut self) -> Option<Box<dyn editor::Editor>> {
        None
    }

    /// A stand-in ([`Info::stands_in_for`]): the original plug-in's saved
    /// settings as this plug-in's parameter values and state (see
    /// [`foreign`] for what each holds). None declines: AudiForm 2 then
    /// keeps the original in that slot. The default takes every
    /// parameter at its default (and no state), so a stand-in that
    /// leaves this out still replaces the original. Called on the
    /// interface thread with no instance; may allocate.
    fn import_foreign(original: &Foreign<'_>) -> Option<Imported> {
        let _ = original;
        Some(Imported::default())
    }
}

/// Exports plug-in type `$plugin` from a `cdylib`: writes the
/// `af2_plugin_entry` function AudiForm 2 looks for. Use it once per
/// library.
///
/// ```ignore
/// af2_plugin::export!(MyPlugin);
/// ```
#[macro_export]
macro_rules! export {
    ($plugin:ty) => {
        /// AudiForm 2's entry point (see `af2_plugin::abi`).
        #[no_mangle]
        pub unsafe extern "C" fn af2_plugin_entry(
            host_abi: u32,
        ) -> *const $crate::abi::Descriptor {
            $crate::export::entry::<$plugin>(host_abi)
        }
    };
}
