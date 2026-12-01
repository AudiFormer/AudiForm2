# Native plug-ins

AudiForm 2 runs plug-ins written in Rust with its SDK, `crates/af2-plugin`,
as natively as its own effects: inside the effect chain, on the audio
thread, processing the chain's own buffers in place. No extra process, no
copies of the sound, no wrapper format.

The SDK is **MIT OR Apache-2.0**, not GPL: your plug-ins may use any licence.

- The SDK: `crates/af2-plugin` (trait, C ABI, `export!`).
- The host: `crates/af2-native` (loading, running, reloading),
  `app/src/native_plugins.rs` (menus, panels, presets) and
  `app/src/plugin_editor.rs` (drawing a plug-in's own panel).
- Examples: `plugins/drive` (a stereo saturator) and `plugins/poly-synth`
  (a polyphonic synth), in a workspace of their own.

## Quick start

1. **A new crate**, a library:

   ```sh
   cargo new --lib my-plugin
   ```

   ```toml
   # my-plugin/Cargo.toml
   [lib]
   crate-type = ["cdylib"]

   [dependencies]
   af2-plugin = { path = "path/to/AudiForm2/crates/af2-plugin" }

   [profile.release]
   panic = "unwind"   # the default; never "abort" (see Panics)
   ```

2. **Implement the trait** (`src/lib.rs`):

   ```rust
   use af2_plugin::{Context, EventKind, Info, Param, Plugin};

   pub struct Tremolo { rate: f32, depth: f32, phase: f32, sr: f32 }

   impl Plugin for Tremolo {
       const INFO: Info = Info::new("com.me.tremolo", "Tremolo")
           .vendor("Me").version("0.1.0").category("Modulation");

       fn params() -> Vec<Param> {
           vec![
               Param::new(0, "Rate", 0.1, 20.0, 4.0).unit("Hz").log(),
               Param::new(1, "Depth", 0.0, 100.0, 50.0).unit("%"),
           ]
       }

       fn new() -> Self { Tremolo { rate: 4.0, depth: 0.5, phase: 0.0, sr: 48_000.0 } }

       fn prepare(&mut self, sample_rate: f32, _max_block: usize) { self.sr = sample_rate; }

       fn process(&mut self, ctx: &mut Context<'_>) {
           ctx.for_each_segment(|seg| {
               for e in seg.events() {
                   match e.kind {
                       EventKind::Param { id: 0, value } => self.rate = value,
                       EventKind::Param { id: 1, value } => self.depth = value / 100.0,
                       _ => {}
                   }
               }
               let Some((l, r)) = seg.stereo() else { return };
               for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                   let g = 1.0 - self.depth * 0.5 * (1.0 + (self.phase * std::f32::consts::TAU).sin());
                   self.phase = (self.phase + self.rate / self.sr).fract();
                   *a *= g;
                   *b *= g;
               }
           });
       }
   }

   af2_plugin::export!(Tremolo);
   ```

3. **Build**: `cargo build --release`.
4. **Copy** the library (`target/release/my_plugin.dll`; `libmy_plugin.so`
   on Linux, `libmy_plugin.dylib` on macOS) into the plug-ins folder:
   `%APPDATA%\Audiform2\plugins` on Windows,
   `~/.local/share/Audiform2/plugins` on Linux,
   `~/Library/Application Support/Audiform2/plugins` on macOS. A folder
   inside it per plug-in is fine too. The Audio Plug-In Manager's Folders
   page shows the path, with **Open Plug-ins Folder**.
5. **Reload**: press **Reload Native Plug-ins** in the Audio Plug-In
   Manager, or just wait: AudiForm 2 notices a changed library within two
   seconds and reloads it by itself while nothing plays.

Your plug-in is now under **Native (Rust)** in the Effects menu and the
rack's Add Effect menu (instruments: in the instrument menu), and listed
in the Audio Plug-In Manager as format "Native".

For the examples, `plugins/install.ps1` (Windows) or `plugins/install.sh`
builds them in release and copies them into the folder in one go:

```powershell
cd plugins
.\install.ps1            # both
.\install.ps1 af2-drive  # one
```

## Parameters

Each `Param` has an id, a name, a section (`.group("Filter")`), a range
(`min`, `max`), a default, a unit, and optionally steps, choices or
logarithmic travel:

```rust
Param::new(2, "Cutoff", 20.0, 20_000.0, 1000.0).unit("Hz").log().group("Filter")
Param::choice(3, "Wave", &["Sine", "Sawtooth", "Square"], 1)   // value = index
Param::toggle(4, "Bypass Lows", false)                         // 0 or 1
Param::int(5, "Voices", 1, 16, 8)                              // whole numbers
```

- **Ids are forever.** Sessions and automation lanes name parameters by
  id. Add new ones with new ids; never reuse one for something else.
- AudiForm 2 keeps every parameter's value, saves it with the session, and
  draws the device panel from the list: knobs, switches, labelled buttons
  (choices that fit), stepped knobs, in your sections, with a search box
  for long lists.
- **Value text.** The panel and tips show values as text. By default that
  is the choice's label, "On"/"Off", or the number with its unit
  ("440 Hz", "1.50 kHz", "-6.00 dB"). Override it with
  `fn param_text(id, value) -> Option<String>` (called on the interface
  thread, with no instance: base it on `id` and `value` only).
- **Changes arrive as events** in `process`, `EventKind::Param { id, value }`,
  in the parameter's own units, at the frame they happen. The first block
  after the plug-in starts (or reloads, or loads a state) carries every
  parameter's value, so your `new()` defaults never decide anything alone.
- **Automation** reaches the plug-in sample-accurately: a lane's points land
  on their own frame, and a ramp between them arrives as a change every 32
  frames. Use `ctx.for_each_segment` to cut the block where events happen
  and render each piece with the new settings; smooth further yourself if
  a parameter zips (see Drive's `Smooth`).

## State

AudiForm 2 saves the parameter values itself. `save_state() -> Vec<u8>` is
for everything else: a loaded table, a mode, a random seed. It goes into the
session (base64) beside the values, and back through `load_state(&[u8])`
when the session opens, after a crash reload, and across hot reloads.
Parameter values are sent again after `load_state`, so they win over any
copy of them in your state. Be forgiving in `load_state`: a state saved by
an older version of your plug-in may come back; put a version byte first.

Presets (Save Preset in a slot's window or right-click menu) hold both, as
JSON, in `<plug-ins folder>/presets/<plug-in id>/`.

## Instruments

`Info::new(..).instrument()` makes an instrument: a MIDI track plays it.
`process` finds its buffers zeroed and adds its sound; notes come as
`EventKind::Note(NoteEvent::On { pitch, velocity, channel, tuning })`,
`Off { pitch, channel }` and `Control { controller, value, channel }`
(0..127 as in MIDI, 128 channel aftertouch, 129 pitch bend; values 0..1,
pitch bend's middle 0.5), the same shape AudiForm 2's own instruments take.
Unless `Info::takes_pedal()`, AudiForm 2 holds notes for you while the
sustain pedal is down and you never see controller 64. A track header click
on the instrument's name opens its window: the device panel, or the
plug-in's own (see A panel of your own).

## A panel of your own (Editor)

Without one, AudiForm 2 draws its device panel from your parameter list.
With one, your plug-in draws its own face: knobs, faders, lit buttons,
screens, a logo. No GUI library crosses into the plug-in (two separate
builds of egui could never share types safely). Instead, each frame your
editor records a small **display list** on a `Canvas`, in a design space
of its own size (say 600 x 220 units). AudiForm 2 scales it to the window,
keeping the aspect ratio, and draws it with its own renderer and fonts.

```rust
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use af2_plugin::editor::*;

impl Plugin for Drive {
    const INFO: Info = Info::new("com.me.drive", "Drive").editor();   // 1
    // ...
    fn editor(&mut self) -> Option<Box<dyn Editor>> {                 // 2
        Some(Box::new(Face { meter: self.meter.clone() }))
    }
}

struct Face { meter: Arc<AtomicU32> }

impl Editor for Face {
    fn size(&self) -> (f32, f32) { (420.0, 200.0) }                   // 3
    fn scale(&self) -> f32 { 1.5 }

    fn draw(&mut self, c: &mut Canvas, input: &Input, params: &mut Params<'_>) {
        let all = Rect::from_xyxy(0.0, 0.0, 420.0, 200.0);
        c.vgradient(all, Color32::from_rgb(68, 68, 72), Color32::from_rgb(38, 38, 42));
        let knob = Rect::from_center_size(pos2(66.0, 122.0), vec2(64.0, 64.0));
        controls::knob(input, params, DRIVE, knob, 0.006);            // 4
        let n = params.normalized(DRIVE);                             // 5
        c.circle_filled(knob.center(), 28.0, Color32::from_rgb(240, 146, 36));
        let d = Vec2::angled(std::f32::consts::PI * (0.75 + 1.5 * n));
        c.line_segment([knob.center(), knob.center() + d * 24.0], Stroke::new(2.0, Color32::BLACK));
        c.text(pos2(66.0, 170.0), Align2::CENTER_CENTER, params.text(DRIVE),
               FontId::monospace(8.0), Color32::WHITE);
        let peak = f32::from_bits(self.meter.swap(0, Ordering::Relaxed));   // 6
        // ... draw the meter, then ask for the next frame while it moves:
        if peak > 0.0 { c.repaint_after(1.0 / 30.0); }
    }
}
```

1. `Info::editor()` says the plug-in has a panel (the descriptor's
   `FLAG_HAS_EDITOR`); `Plugin::editor` makes it when the window opens.
2. `editor` runs once on the interface thread while the audio thread is
   kept out of the instance: keep it quick, clone the `Arc`s the panel
   shares with `process`, nothing more. A panic in it costs the panel,
   not the sound.
3. `size` is the design space; every coordinate you draw with is in it.
   `scale` is the window's zoom at first (screen points per design unit,
   before the user's interface scale). The window is resizable; the panel
   always scales to fit it.
4. `controls` has the usual interactions ready: `knob` (drag up or right,
   Shift or Ctrl for fine, double-click for the default, the wheel in 2 %
   steps or one step for stepped parameters), `fader` (the cap follows the
   pointer), `toggle` and `choose` (buttons). Or write your own from
   `Input` (below).
5. `Params` reads every parameter's value now (`get`, `normalized`) and its
   value text (`text`, your `param_text` or the host's wording).
6. State from the audio side reaches the panel through atomics only (see
   Threads).

**Moving parameters.** Through `Params`, never by yourself: `begin_edit(id)`
on the press, `set(id, value)` (or `set_normalized`) while it moves,
`end_edit(id)` on the release. AudiForm 2 makes the gesture one undo step,
writes it into the parameter's automation lane while playing on a track in
Write, Touch or Latch, stores it in the slot, and sends it to `process` as
an `EventKind::Param` like any other change. A `set` outside a gesture is a
step by itself (a click on a button); `reset(id)` is the default as one
step. A gesture you forget to end ends with the release. `set_bypassed`
switches the slot's power (your POWER button), `bypassed()` reads it.

**Input**, in the design space: `pointer` (while over the panel or while
the button is down), `press_origin` (where the last press began),
`down`, `pressed`, `released`, `double_clicked`, `secondary_clicked`,
`drag_delta` (movement since the last frame while the button is down),
`wheel` (notches), `shift`, `ctrl`, `alt`, `command`, `scale` (screen points
per design unit now) and `time`. The helpers answer the usual questions
for a rectangle: `hovered`, `pressed_in` (egui's `drag_started`), `held`
(`is_pointer_button_down_on`), `dragged`, `released_from` (the end of a
drag), `clicked`, `double_clicked_in`, `secondary_clicked_in`.
`text_width(text, font)` measures with AudiForm 2's own fonts.

**The canvas.** Its calls mirror egui's `Painter`:

| Canvas call | Draws |
|---|---|
| `rect_filled(rect, rounding, color)` / `rect_stroke(rect, rounding, stroke)` | rectangles, rounded per corner (`Rounding { nw, ne, sw, se }`) |
| `vgradient(rect, top, bottom)` / `hgradient` / `gradient(rect, horizontal, &[(t, color)])` | gradients (square corners: clip or cover them) |
| `mesh(&Mesh)` | triangles with a colour per vertex |
| `line_segment([a, b], stroke)` / `line(&pts, stroke)` / `closed_line(&pts, stroke)` | lines and paths |
| `circle_filled` / `circle_stroke` / `arc(center, r, from, to, stroke)` | circles and arcs (radians, 0 pointing right, clockwise on screen) |
| `convex_polygon(&pts, fill, stroke)` | filled convex shapes |
| `text(pos, align, text, FontId, color)` | text, proportional or monospace, laid out by AudiForm 2 |
| `upload_image(id, w, h, &rgba)` then `image(id, rect, uv, tint)` | pictures: uploaded once (later uploads of the same id do nothing; `replace_image` changes one), drawn by id every frame |
| `push_clip(rect)` / `pop_clip()` / `clipped(rect, \|c\| ...)` | clipping (nested clips intersect) |
| `tooltip(text)`, `cursor(Cursor::Grab)`, `repaint_after(secs)` | a tip by the pointer, the pointer's shape, another frame soon |

The canvas is cleared before each `draw` and keeps its buffer, so drawing
does not allocate once it has grown. AudiForm 2 draws the panel only
while its window shows, at the app's usual frame pacing (on input, and
when you ask with `repaint_after`), and never uploads pictures again
unless you replace them.

**Generic Controls.** The window's header has a **Generic Controls**
switch: AudiForm 2's device panel instead of yours, and back. Keep your
parameter list complete and well named: it is also what automation lanes,
the lane menu and the generic panel show.

**Panics.** `draw`, `size` and `editor` cross `catch_unwind` like the rest
of the ABI. A panel that panics stops (until the plug-in reloads), the
window says why and shows the generic controls, and the sound carries on:
the editor is an object apart from the playing instance.

### Threads

`draw` runs on the interface thread, `process` on the audio thread, at the
same time. The editor owns its own state (hover, animation, a selected
page) and never reaches into the instance. To show what the audio side
measures, share atomics, as Drive's meter does:

```rust
// The plug-in: made in new(), cloned into the editor.
meter: Arc<AtomicU32>,
// process(): no lock, no wait. Positive floats order as their bits do.
self.meter.fetch_max(peak.to_bits(), Ordering::Relaxed);
// draw(): take it and start again.
let peak = f32::from_bits(self.meter.swap(0, Ordering::Relaxed));
```

Larger things (a waveform, a spectrum) go the same way: a ring of atomics,
or a lock-free single-producer queue the audio side never waits on. Never
a `Mutex` the audio side takes. Parameters never go this way: read them
from `Params`, move them through `Params`.

### Porting a panel drawn with egui

A panel drawn with egui's `Painter` (a standalone preview app, say) ports
almost line by line: the canvas types have egui's names. Usually:

1. **Imports.** `use eframe::egui::{Align2, Color32, FontId, Mesh, Pos2,
   Rect, Rounding, Stroke, Vec2, ...}` becomes `use af2_plugin::editor::*;`.
2. **The painter.** `p: &egui::Painter` becomes `c: &mut Canvas`. Calls keep
   their names and arguments (table below).
3. **Coordinates.** If you mapped a design space to the screen yourself
   (an origin and a scale, `g.p(x, y)`), drop the mapping: the canvas is
   the design space. `g.p(x, y)` is `pos2(x, y)`, `g.r(x0, y0, x1, y1)` is
   `Rect::from_xyxy(x0, y0, x1, y1)`, sizes and widths lose their `* g.s`.
4. **Interaction.** `ui.interact(rect, id, sense)` and its `Response` become
   questions to `Input` about the same rectangle; values move through
   `Params` with a gesture (table below). There are no widget ids.
5. **State.** What the preview kept in its app struct and set on the
   plug-in directly becomes parameters (anything that should be saved,
   automated and undone) or editor state (only how the panel looks:
   an open overlay, a page).

| egui | af2_plugin::editor |
|---|---|
| `p.rect_filled(r, rounding, col)` | `c.rect_filled(r, rounding, col)` |
| `p.rect_stroke(r, rounding, Stroke::new(w, col))` | `c.rect_stroke(r, rounding, Stroke::new(w, col))` |
| `Rounding::same(r)`, `Rounding { nw, ne, sw, se }` | the same |
| `p.circle_filled(c, r, col)` / `p.circle_stroke(c, r, s)` | the same |
| `p.line_segment([a, b], s)` | the same |
| `p.add(Shape::line(pts, s))` / `Shape::closed_line` | `c.line(&pts, s)` / `c.closed_line(&pts, s)` |
| `p.add(Shape::convex_polygon(pts, fill, s))` | `c.convex_polygon(&pts, fill, s)` |
| `Mesh::default()`, `colored_vertex`, `add_triangle`, `p.add(Shape::mesh(m))` | `Mesh::default()`, `colored_vertex`, `add_triangle`, `c.mesh(&m)` |
| a two-colour gradient mesh | `c.vgradient(r, top, bottom)` (or keep the mesh) |
| `p.text(pos, Align2::CENTER_CENTER, s, FontId::proportional(sz), col)` | the same (`FontId::monospace` too) |
| `p.with_clip_rect(r)` | `c.push_clip(r)` ... `c.pop_clip()`, or `c.clipped(r, \|c\| ...)` |
| `ctx.load_texture(..)` + `p.image(tex.id(), r, uv, tint)` | `c.upload_image(id, w, h, &rgba)` + `c.image(id, r, uv, tint)` |
| `Color32::from_rgb`, `from_rgba_unmultiplied`, `from_black_alpha`, `from_white_alpha`, `gamma_multiply`, `.r() .g() .b() .a()` | the same (premultiplied, as egui) |
| `Pos2`, `Vec2`, `pos2`, `vec2`, `Rect::from_min_max`, `from_center_size`, `from_min_size`, `shrink`, `expand`, `translate`, `center`, `left_top`... | the same |
| `resp.hovered()` | `input.hovered(r)` |
| `resp.clicked()` | `input.clicked(r)` |
| `resp.double_clicked()` | `input.double_clicked_in(r)` |
| `resp.drag_started()` | `input.pressed_in(r)` |
| `resp.dragged()` / `resp.is_pointer_button_down_on()` | `input.dragged(r)` / `input.held(r)` |
| `resp.drag_stopped()` | `input.released_from(r)` |
| `resp.drag_delta()` | `input.drag_delta` |
| `resp.interact_pointer_pos()` | `input.pointer` |
| `ui.input(\|i\| i.modifiers.shift)` | `input.shift` (`input.fine()`: Shift or Ctrl) |
| `ui.input(\|i\| i.raw_scroll_delta.y)` | `input.wheel.y` (in notches) |
| `resp.on_hover_text(t)` | `if input.hovered(r) { c.tooltip(t) }` |
| `shared.set(id, v)` (the preview's own store) | `params.begin_edit(id)`, `params.set(id, v)`, `params.end_edit(id)`; or one `params.set` for a click |
| `shared.get(id)` | `params.get(id)` |
| `ui.memory_mut(..)` scratch values | fields of your editor struct |
| `ctx.request_repaint()` | `c.repaint_after(0.0)` (only while something moves) |

## Layout, latency, tail, transport

- `Layout::Any` gets AudiForm 2's two channels; `Layout::Stereo` asks for
  two; `Layout::Mono` gets one (left and right mixed) and its output plays
  on both sides.
- `latency()` is read after `prepare` and after each block; AudiForm 2
  lines every track up with it (delay compensation), in playback and
  export. A change of latency rebuilds the mix's alignment.
- `tail()`: how long the sound rings after the input stops. Today
  AudiForm 2 rings an export out by listening until it falls silent, as it
  does for every effect, so the tail is part of the ABI for later use
  rather than something it relies on.
- `ctx.transport()`: tempo (BPM), timeline seconds and quarter-note beats at
  the block's first frame, the time signature, and whether the session plays
  (or renders).

## Real-time rules

`process` and `reset` run on the audio thread against a deadline. In them:

- **No allocation**: no `Vec::push` past its capacity, no `String`, no
  `format!`, no `Box::new`, no `collect()`. Allocate in `new` or `prepare`
  (`prepare` gives `max_block`: no block is longer).
- **No locks**: no `Mutex`, no blocking channels, nothing that waits on
  another thread.
- **No I/O**: no files, no printing, no logging, no network.
- Keep each block's work bounded: no unbounded loops, no searching a
  growing list.

Everything else (`new`, `prepare`, `save_state`, `load_state`,
`param_text`) runs off the audio thread and may allocate. The host never
calls one instance from two threads at once.

## Panics

Every call into a plug-in crosses `catch_unwind`. A panic marks the instance
failed: that block and every one after are silence, the slot reads
**Crashed (click to reload)**, and a note says why (the panic's message).
Clicking the slot starts a fresh instance with the slot's saved settings.
Other plug-ins and the rest of AudiForm 2 carry on.

What this does not catch: a panic with `panic = "abort"`, a double panic,
a stack overflow, or a crash from `unsafe` code (a bad pointer). Those take
the whole app down, as they would any program. Keep plug-ins safe Rust.

Plug-ins run in AudiForm 2's own process. Running a native plug-in in a
separate process (as VST plug-ins can) is not offered: it would cost the
copies and latency that running natively avoids, and the panic catch
already covers what safe Rust can do wrong.

## Hot reload

While developing, keep AudiForm 2 open:

1. `cargo build --release` (AudiForm 2 never locks your library: it loads a
   private copy from the temp folder, so the build can write over it).
2. Copy it into the plug-ins folder (or point the build there:
   `CARGO_TARGET_DIR` and a copy step, or `install.ps1`).
3. Within two seconds (while nothing plays), or at once with **Reload
   Native Plug-ins**: running instances hand their state to their slots,
   the new library loads, and every slot of that plug-in starts again from
   its saved values and state. A toast says which plug-ins were loaded.

A library that fails to load (an ABI mismatch, a missing entry point, a
duplicate id) is listed on the Problems page with why, and the old copy
keeps running. Old copies stay loaded until AudiForm 2 quits (unloading
Rust libraries is not always safe), so a long session of rebuilds uses a
little more memory.

## Stand-ins: replacing a third-party plug-in

A native plug-in can declare that it **stands in** for a VST3, VST 2 or
CLAP plug-in, typically one you own and rebuilt in Rust to run lighter.
Then, wherever AudiForm 2 is asked for the original, it loads yours:

- sessions of every format (Audition `.sesx`, Audiform `.audfrm`,
  AudiForm 2's own `.af2`, one-file packs) and presets and templates;
- the original picked from the effects menu or the rack.

The slot keeps the original as the session had it (its id, name, values
and state). So:

- saving or exporting to `.sesx` or `.audfrm` writes the **original**
  back, unchanged (`.audfrm` also keeps your stand-in's own settings in
  an `af2_stand_in` key Audiform skips, so reopening in AudiForm 2 keeps
  any edits made in the stand-in);
- the slot's window and right-click menu say "Native stand-in for X" and
  offer **Use the Original** (kept until the user picks **Use the
  Stand-In**);
- a session opened on a machine without the stand-in (or with it turned
  off) opens with the original.

Users switch stand-ins off per pair (Plug-In Manager, the native plug-in's
details: "Stands in for X") or all at once (the Folders page:
"Load native stand-ins in place of the plug-ins they replace").

### Declaring what you stand in for

```rust
use af2_plugin::{Foreign, Imported, Info, Plugin, StandIn};

impl Plugin for Plate {
    const INFO: Info = Info::new("com.example.plate", "Plate")
        .vendor("Example")
        .category("Reverb")
        .stands_in_for(&[
            // By id (either byte order of a VST3 class id), and by name
            // and maker when a session lacks the id.
            StandIn::id("vst3:0123456789ABCDEF0123456789ABCDEF")
                .named("Old Plate", "Some Maker"),
            // The VST 2 build of the same plug-in (its four-character id).
            StandIn::id("vst2:OPlt"),
            // A CLAP build, by its plug-in id.
            StandIn::id("clap:com.somemaker.oldplate"),
        ]);
    // ...
}
```

The ids, as AudiForm 2 names third-party plug-ins:

| Form | Matches |
|---|---|
| `vst3:<32 hex digits>` | the VST3 class id, in either byte order (dashes and spaces ignored) |
| `vst2:<4 characters>` or `vst2:<8 hex digits>` | a VST 2 plug-in's unique id |
| `clap:<plug-in id>` | a CLAP plug-in's id |
| `StandIn::name(name, maker)` | the name, case blind; an empty or unknown maker matches any |

An id match wins over a name match. Find a VST3 class id in the Plug-In
Manager (the plug-in's details, "Class id") or in a `.sesx` that uses it
(`componentID="3:aaaaaaaa bbbbbbbb cccccccc dddddddd"`, which AudiForm 2
reads as `vst3:AAAAAAAABBBBBBBBCCCCCCCCDDDDDDDD`).

### Carrying the original's settings over

`import_foreign` turns the original's saved settings into yours. It runs
off the audio thread with no instance, and may allocate:

```rust
    fn import_foreign(o: &Foreign<'_>) -> Option<Imported> {
        // o.id: the original's id ("vst3:<32 hex>").
        // o.params: its parameter values by id, normalized 0..=1.
        // o.state: its saved state, as AudiForm 2 keeps it.
        let comp = af2_plugin::foreign::vst3_component_state(o.state?)?;
        let decay = read_decay_seconds(comp)?;      // your own parser
        Some(Imported {
            // Your parameters, in their own units; left out = default.
            params: vec![(DECAY, decay), (MIX, (o.params.get(&3)? * 100.0) as f32)],
            // Your own state, for load_state (None for none).
            state: None,
        })
    }
```

- The state of a VST3 original is a little-endian `u32` component length,
  the component's state, then the controller's
  (`foreign::vst3_component_state` and `vst3_controller_state` split it).
  A VST 2 original's is its chunk; a CLAP one's, its state stream.
- Return `None` when you cannot read the settings (an unknown version, say):
  the slot then keeps the original. Without `import_foreign`, a stand-in
  takes the original's place at its own defaults.
- Values out of range are clamped; ids you do not have are ignored.
- Automation lanes stay keyed by parameter id. Where your stand-in has a
  control with the same meaning as one of the original's, giving it the
  same id lets drawn lines carry over.

### What AudiForm 2 does, in order

1. Before the mix is built (after anything changes the session), every
   third-party slot is checked against the loaded stand-ins: by id, then
   by name and maker, skipping pairs the user turned off and slots the
   user switched back.
2. A match calls `import_foreign`. On `Some`, the slot becomes
   `native:<your id>` with your values and state, and the original moves
   into the slot data's `stands_in` field. On `None`, nothing changes.
3. A stand-in slot whose plug-in is not loaded, or whose pair is turned
   off, gets its original back (your settings in it are dropped).
4. Writing `.sesx` or `.audfrm` writes the original from `stands_in`.

This needs no ABI change: the list and the import are two optional
entries at the end of the vtable (`stand_ins`, `import_foreign`), so
plug-ins built before them load as before, standing in for nothing.

## The ABI and its promise

Rust has no stable ABI across compiler versions, so nothing Rust-only
crosses the boundary. A library exports one function:

```c
const Descriptor *af2_plugin_entry(uint32_t host_abi_version);
```

The `Descriptor` (`af2_plugin::abi`) is `#[repr(C)]`: the ABI version it was
built for, its own size, the id, name, vendor, version and category
strings (pointer and length, UTF-8), kind, layout, flags, the parameter
list, and a vtable of `extern "C"` functions: `create`, `destroy`, `prepare`,
`reset`, `process`, `latency`, `tail`, `save_state`, `load_state`,
`param_text`, `error`, then (added within version 1, all optional)
`editor_create`, `editor_destroy`, `editor_size` and `editor_draw`, then
`stand_ins` (a list of `StandInDesc`: id, name, vendor) and
`import_foreign` (takes a `ForeignInput`, answers through a
`ForeignOutput`'s callbacks; see Stand-ins).
`process` takes a `ProcessData` with channel pointers, frame count, timed
events and the transport. `editor_draw` takes an `EditorInput` (pointer,
buttons, modifiers, wheel, every parameter's value, a text-measuring
callback) and fills an `EditorFrame` with pointers to the editor's own
display list and gesture buffers (`EditEvent`: begin, set, end, bypass),
valid until its next call. `export!` writes all of it from your trait.

**The current ABI version is 1.** The promise:

- AudiForm 2 checks the version first and refuses a library built for
  another one, with a message that says which version it needs (rebuild
  the plug-in, or update AudiForm 2).
- Within a version nothing changes layout or meaning. New things go at the
  end of the descriptor and the vtable (both carry their own size), so a
  newer AudiForm 2 can still load older plug-ins of the same version. The
  editor entries came that way: a library built before them has a vtable
  of `VTABLE_BASE_SIZE` bytes, loads as before, and gets the device panel.
  So did the stand-in entries: a library built before them stands in for
  nothing.
- The version goes up only for a change that cannot be made that way, and
  the release notes say so.
- The safe Rust API (`Plugin`, `Param`, `Context`) may grow between SDK
  releases without touching the ABI; existing plug-ins keep building.

Plug-ins in other languages can implement the C ABI directly from
`af2_plugin::abi`.

## Debugging

- **Panics**: the toast and the slot's window give the panic's message,
  and AudiForm 2 writes it to its log, `audio.log` in the profile folder
  (`%APPDATA%\Audiform2`), with the library's path. Your plug-in's own Rust
  also prints the panic with its source location to stderr: start
  AudiForm 2 from a terminal to see it (with `RUST_BACKTRACE=1` for a
  backtrace).
- **Logging**: never from `process` inside AudiForm 2. Trace your DSP in a
  test instead (below), where printing is fine.
- **Load problems**: the Audio Plug-In Manager's Problems page lists every
  library that could not be loaded, and why.
- **Testing without AudiForm 2**: `af2_plugin::host::Loaded` loads your
  plug-in through the C ABI in a unit test, the way AudiForm 2 does; see
  the tests at the bottom of `plugins/drive/src/lib.rs`.
- **Debug builds** work (build without `--release`), but are slow on the
  audio thread; use them with small sessions.
- Attach a debugger to `audiform2.exe` and set breakpoints in your plug-in's
  source as usual (the private copy keeps the library's debug information
  path).
