# af2-plugin

Write native Rust plug-ins, effects and instruments, for
[AudiForm 2](https://github.com/AudiFormer/AudiForm2).

You implement one safe trait, `Plugin`, add `af2_plugin::export!(MyPlugin);`
and build a `cdylib`. AudiForm 2 loads the library from its plug-ins folder
and runs it inside its effect chain on the audio thread, with no copies and
no extra process, like its own effects. It draws a device panel from your
parameter list, saves your settings in sessions, automates your parameters
sample-accurately and reloads your library when you rebuild it.

A plug-in may also draw a panel of its own (`af2_plugin::editor`): it
records a small display list on a canvas (rectangles, gradients, meshes,
lines, arcs, text, images, clipping) and moves parameters through the
host, which draws the list with its own renderer and fonts. No GUI
library crosses into the plug-in.

## Licence

**MIT OR Apache-2.0**, at your choice (`LICENSE-MIT`, `LICENSE-APACHE`).
This crate is deliberately not under AudiForm 2's GPL: a plug-in built with
it may use any licence its author likes.

## In short

```rust
use af2_plugin::{Context, EventKind, Info, Param, Plugin};

pub struct Gain {
    gain: f32,
}

impl Plugin for Gain {
    const INFO: Info = Info::new("com.example.gain", "Gain")
        .vendor("Example")
        .version("1.0.0")
        .category("Tools");

    fn params() -> Vec<Param> {
        vec![Param::new(0, "Gain", -24.0, 24.0, 0.0).unit("dB")]
    }

    fn new() -> Self {
        Gain { gain: 1.0 }
    }

    fn prepare(&mut self, _sample_rate: f32, _max_block: usize) {}

    fn process(&mut self, ctx: &mut Context<'_>) {
        ctx.for_each_segment(|seg| {
            for e in seg.events() {
                if let EventKind::Param { id: 0, value } = e.kind {
                    self.gain = 10f32.powf(value / 20.0);
                }
            }
            let g = self.gain;
            seg.for_each_channel(|_, ch| ch.iter_mut().for_each(|x| *x *= g));
        });
    }
}

af2_plugin::export!(Gain);
```

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
af2-plugin = { path = "../AudiForm2/crates/af2-plugin" }
```

## What you get

- **A descriptor**: a stable id, name, vendor, version, category, effect or
  instrument (`Info::instrument()`), channel layout (any, mono, stereo).
- **Parameters**: id, name, section (`group`), range, default, unit, steps,
  choices with labels, logarithmic travel, and value text
  (`Plugin::param_text`, or the host's own: the choice's label, or the number
  and unit).
- **`process`**: in-place `f32` buffers per channel; parameter changes and
  notes (instruments) as events at the frame they happen; the transport
  (tempo, position, playing).
- `prepare`, `reset`, latency (made up for by the host), tail,
  `save_state` / `load_state`.
- **Stand-ins**: `Info::stands_in_for` declares the VST3, VST 2 or CLAP
  plug-ins yours replaces, and `Plugin::import_foreign` carries their saved
  settings over; sessions that use the original then load yours (see
  "Stand-ins" in `docs/native-plugins.md`).

## The rules of `process`

No allocation, no locks, no I/O, no waiting. Allocate in `new` or
`prepare`.

## Panics

Every call crosses a `catch_unwind`. A plug-in that panics is marked failed,
goes silent and its slot offers a reload; the panic never reaches AudiForm 2.
Keep `panic = "unwind"` (the default) in your profile.

## The ABI

`af2_plugin::abi` is a `#[repr(C)]` vtable of `extern "C"` functions behind
one entry point, `af2_plugin_entry(abi_version) -> *const Descriptor`, so a
plug-in built with one Rust loads in an AudiForm 2 built with another. The
ABI is version 1. AudiForm 2 refuses a library built for another version,
and says which.

See `docs/native-plugins.md` in the AudiForm 2 repository for the quick
start, the parameter and state model, the versioning promise and debugging.
