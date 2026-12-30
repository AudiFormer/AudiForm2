# Where the code comes from

AudiForm 2 is a new program, written from scratch in Rust. This file says
where each part came from, so anyone can check it.

## Thanks

[Audiform 1](https://github.com/AudiFormer/Audiform) began as a fork of
**Altered Audio Editor**, made by Steve Phillips and GeekCast Radio Network,
and it would not exist without their work. Its `ATTRIBUTION.md` credits
them. AudiForm 2 is a separate program with its own code, but it is the
sequel to Audiform 1, so our thanks carry over. Altered Audio Editor is
their own project, separate from this one.

## How it is written

1. **Written fresh, or ported from the project lead's own files.** Parts
   the lead wrote for Audiform 1 were ported to AudiForm 2 and relicensed
   by them. Everything else was written new for AudiForm 2.
2. **Third-party code keeps its own licence and credit.** See
   `ATTRIBUTION.md`.
3. **File formats are read from the files.** The `.sesx` reader was written
   from real session files; the `.audfrm` reader and writer from real
   Audiform sessions and Audiform's published JSON Schema
   (`schemas/session.schema.json`).
4. **Algorithms come from public descriptions.** See `ATTRIBUTION.md`.
5. **The look is our own.** Features match professional editors in what
   they do; visual design, icons and names are original.

## Ported from the lead's Audiform 1 work

| AudiForm 2 | From Audiform 1 |
| --- | --- |
| `crates/af2-space` (`pan.rs`, `binaural.rs`) | `dsp/space.rs`, `dsp/binaural.rs` |
| `crates/af2-dsp/src/phase.rs`, `crates/af2-engine/src/scope.rs`, `app/src/phasewheel.rs` | `engine/scope.rs`, `PhaseWheelPanel.svelte`, `app/colors.ts` |
| `crates/af2-fx`: Amp Model and `.nam` player, Tube Preamp, Opto Leveler, Vox Strip, Reverb, Convolution Reverb, Modulation, Center Channel Extractor, Channel Mixer, Stereo Width, Phase Curve | `dsp/effects/{amp,tube,vocal,verb,reverb,modulation,center,mixer,width,phase_curve}.rs`, `dsp/{nam,convolve,meters}.rs` |
| Bed forms of the Reverb, Convolution Reverb and Modulation | the same files |
| `crates/af2-dsp/src/wide.rs` (stereo effects on surround files; the algorithm) | `dsp/effects/wide.rs` |
| `app/src/visualizer.rs` | `panels/visualizer/` |
| `app/src/prerender.rs` (behaviour) | `commands/prerender.rs` |
| `app/src/separation.rs`, `crates/af2-separation` (model grouping, removal, separated tracks) | `panels/separation/SeparationPanel.svelte`, `app/separation-tools.svelte.ts`, `app/separation.ts`, `src-tauri/src/separation/` |
| `crates/af2-dts` (LGPL: an FFmpeg port) | `codecs/dts/` |
| Tempo map sums and piano roll behaviour (`af2-core` `midi.rs`, `noteops.rs`, `app/src/pianoroll.rs`) | `stores/tempo.ts`, `PianoRollDialog.svelte`, `midi.ts` |
| The Parametric EQ's graph editor (`app/src/eq_editor.rs`) | `eq-graph.ts`, `EqGraph.svelte` |

### Effect windows (`app/src/fx_windows/`)

The lead's Audiform 1 windows, rebuilt in egui: layout, graphs, meters and
behaviour, with colours from the theme.

| AudiForm 2 | From Audiform 1 (`panels/voice-chain/`) |
| --- | --- |
| Dial columns, value boxes (`mod.rs`, `widgets.rs`) | `EffectControls.svelte`, `effect-controls.ts`, `ValueField.svelte` |
| Phase Curve | `PhaseCurveGraph.svelte`, `phase-curve.ts` |
| Reverb and Convolution Reverb | `VerbPanel.svelte`, `ReverbPanel.svelte`, `reverb-kinds.ts`, `faceplate.css` |
| Delay and Echo | `DelayPanel.svelte`, `faceplate.css` |
| Opto Leveler, Tube Preamp, needle meter | `TubePanel.svelte`, `BigKnob.svelte`, `NeedleMeter.svelte` |
| Vox Strip | `VoxStripPanel.svelte` |
| Amp Model, Limiter | `AmpPanel.svelte`, `amp.ts`, `LimiterPanel.svelte`, `SliderRow.svelte` |
| Modulation | `ModPanel.svelte`, `modulation-kinds.ts` |
| Center Channel Extractor | `CenterPanel.svelte` |
| Channel Mixer | `MixerPanel.svelte` |
| Band EQ | `BandEqPanel.svelte`, `band-eq.ts` |
| Notch Filter | `NotchGraph.svelte` |

## Written fresh for AudiForm 2

- **Audio devices** (`af2-engine`: devices, ASIO, streams, recording,
  routing), from the lead's notes on how real hardware behaves. ASIO goes
  through upstream `cpal` and `asio-sys`; see `asio.md`.
- **Parametric EQ, Curve EQ, Precision Filter, Notch Filter, Hum Cut, DC
  Offset Fix and Band EQ**, from the Audio EQ Cookbook, the Butterworth,
  Chebyshev and Bessel sections, and Orfanidis' elliptic method.
- **Dynamics, Limiter, De-Esser and Gain**, from textbook methods: a
  soft-knee compressor, a look-ahead limiter with a true-peak estimate, a
  Linkwitz-Riley split de-esser, an eased gain.
- **Delay and Echo**, from a description of how it behaves.
- **Speech Leveler, Breath Gate, Click Repair, Clip Repair, Noise Reducer,
  Hiss Reducer and Room Reducer**, from textbook methods: a
  second-difference click detector with a median scale, cubic Hermite fills,
  minimum-tracking noise estimation, late-reverberation prediction.
- **Pitch Shift, Phase Rotate and Center Remover**: a phase vocoder with
  identity phase locking, an STFT phase turn, and the mid minus its
  low-pass.
- **The Reverb's Studio kind**, tuned from the lead's own recordings.
- **Diagnostics, Loudness panel, Auto Duck, Strip Silence, Speaker Balance,
  marker kinds and chapter export**, from public descriptions (see
  `podcast-features.md`).
- **The generators**, from the feature list of professional editors.

So that Audiform sessions open with their settings, these effects read the
same slot ids (`altaudio.*`), control keys, ranges and defaults. That is
the session file's format; the sound code is AudiForm 2's own.
