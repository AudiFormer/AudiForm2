# AudiForm 2

![AudiForm 2](assets/logo/audiform2-logo-dark.svg)

**A free audio editor that's fast, good-looking and yours to keep.** Record,
edit, mix and clean up audio, from a single voice memo to a 48-track
session. It's the sequel to
[Audiform](https://github.com/AudiFormer/Audiform), rebuilt from scratch to
be quicker and steadier.

It runs on Windows, macOS and Linux, and it's open source.

## Why you might like it

- 🎤 **Pull any song apart.** AI stem separation splits a track into vocals,
  drums, bass, guitar, piano and the rest, right on your computer. Nothing is uploaded.
- 🎚️ **A full studio in one app.** Edit a single file in detail, or build a
  song from many tracks with a mixer, automation, buses and effects.
- 🛡️ **Plug-ins can't crash it.** VST3 plug-ins run in their own process, so
  if one fails, your session keeps going.
- ⚡ **About three times faster than the original.** A busy 48-track session
  renders at 78× real time, against 33× in Audiform.
- 🔍 **See your sound and fix it.** The spectral view shows every frequency.
  Draw around a cough, a hum or a squeak to hear only that, or to remove it.
- 🌐 **Mix in 3D.** Place tracks around a surround room (5.1 up to 7.1.4) and
  hear it on headphones or speakers.
- 🎸 **Guitar amps and studio gear built in.** Load `.nam` amp captures, plus
  tube preamps, a leveler, a vocal strip, reverbs, EQ and restoration tools.
- 🎨 **Make it look how you want.** Over a dozen themes, from sleek dark
  modes to retro '95 desktops, each with its own sound. You can make your own
  too. Every panel can be moved, tabbed or floated.
- 📂 **Opens nearly anything.** WAV, MP3, FLAC, AAC, Ogg, Opus, surround
  files, DTS music CDs and more, and every channel is kept.
- 🔁 **Your old work comes with you.** Audiform sessions open and save back
  without losing anything, and `.sesx` sessions import with their tracks,
  clips, effects and automation.

## Download

Get the latest version from the
[Releases](https://github.com/AudiFormer/AudiForm2/releases) page.

- **Windows:** the `.msi` installer is the easy choice. It needs no admin
  rights and adds AudiForm 2 to your Start menu. If you'd rather not install
  anything, use the portable `.exe` instead.
- **macOS:** download the `.zip`, open it and drag AudiForm 2 to your
  Applications.
- **Linux:** choose the AppImage, the Flatpak or the `.tar.gz`.

Then open AudiForm 2 and drag in an audio file or a session to get started.

## What's inside

<details>
<summary><b>Waveform editor</b>: detailed editing of a single file</summary>

- Shows every channel, from mono up to 7.1.4. Click a channel's letter (L, R,
  C and so on) to mute it.
- Zoom in at the mouse, add markers, and select time ranges.
- The spectral display shows each channel's frequencies. Select a box to loop
  and play only those frequencies.
- Cut, copy, paste, crop, insert silence, and generate tones or noise.
- Full undo history.
</details>

<details>
<summary><b>Multitrack editor</b>: build and mix songs and shows</summary>

- Audio, bus and MIDI tracks.
- Move, trim and split clips. Set clip gain, and add fades that are straight,
  curved or S-shaped.
- Draw volume and pan changes on any clip or track, including plug-in
  settings.
- Sends, sidechains, buses, a master channel, a mixer and a metronome.
- Export the full mix, separate stems, or a single track.
- **Pre-render** works out heavy tracks in the background, so your computer
  stays responsive.
</details>

<details>
<summary><b>Effects</b>: built-in tools and your own plug-ins</summary>

- 16 effect slots on every track, bus, clip and the master.
- Change settings while it plays, without dropouts.
- Ready-made presets, including voice chains.
- Your own VST3 plug-ins, kept safely in their own process.
- Audiform's effects with their original tuning: Amp Model, Tube Preamp, Tube
  Master, Opto Leveler, Vox Strip, reverbs and convolution reverb,
  modulation, Center Channel Extractor, Channel Mixer, Stereo Width and Phase
  Curve, plus EQ, dynamics, restoration and more.
</details>

<details>
<summary><b>MIDI, analysis and more</b></summary>

- **MIDI:** a piano roll and a built-in synth.
- **Analysis:** loudness (LUFS) and true peak, a phase wheel, a spectrum
  analyzer and adjustable level meters.
- **AI Stems:** the separation models download the first time you use them,
  and each download is checked.
- **Audio devices:** WASAPI on Windows, and ASIO in the ASIO builds.
</details>

<details>
<summary><b>File formats</b></summary>

| Opens | Notes |
| --- | --- |
| WAV, BWF, RF64, AIFF/AIFC, FLAC, MP3, MP2, Ogg Vorbis, Opus, AAC/M4A/MP4, CAF, MKV/WebM audio | Every channel is kept |
| DTS in WAV (DTS music CDs) and raw `.dts` | Decoded to 5.1 or 6.1 |
| `.mogg` | Unencrypted multitrack Ogg with any number of channels. Encrypted files are refused |
| Dolby Digital (AC-3), Dolby Digital Plus (E-AC-3), HE-AAC, AC-4 | Through Windows' own decoders (AC-4 needs Dolby's decoder installed). Dolby Atmos music opens as its 5.1 or 7.1 bed, which carries the whole mix |
| Anything else ffmpeg reads | If ffmpeg is installed (on the PATH, or named by `AF2_FFMPEG`), it opens files nothing else can. AudiForm 2 never downloads or includes it |

| Sessions | |
| --- | --- |
| `.audfrm` / `.altaudio` | **The main session format.** Read and saved without loss, so sessions move freely between Audiform and AudiForm 2. Anything AudiForm 2 doesn't use is kept as it was |
| `.sesx` | Imports tracks, clips, fades, clip and track effects, inputs and outputs, and automation, including plug-in automation. Built-in effects are matched to AudiForm 2's own. Can also export. See `docs/af2/project-files.md` |
| `.af2` | A plain copy of AudiForm 2's own data |
</details>

## Themes

Pick a theme from **View > Theme**:

- **Zero Point** (the default), Neon Abyss, Solar Flare, Synth Sunset and
  Phosphor
- Prism, Moonlight Aero, Undercurrent, Analog and Grey Desktop '95
- Mall Pastel '95, in Day and Night versions
- **Studio Lite**: plain and light, for older or slower computers

To make your own, put an `.af2theme` file in
`%APPDATA%\Audiform2\themes\` on Windows or
`~/.local/share/Audiform2/themes/` on Linux. There's an example in
`docs/themes/Ice Cave.af2theme`.

## Speed

AudiForm 2 spreads its work across your processor's cores, and keeps
audio playing smoothly even under load. Rendering the same busy 48-track
session on the same PC:

| Worker threads | Audiform | AudiForm 2 |
| --- | --- | --- |
| 1 | 6.6× real time | 19.6× |
| 4 | 20.5× | 63.3× |
| 20 | 32.6× | 78.0× |

## Found a problem?

Open an issue at <https://github.com/AudiFormer/AudiForm2/issues> and include:

- your AudiForm 2 version (**Help > About**)
- your operating system, and your audio device or driver
- what you did, what happened, and what you expected to happen
- the session file, a screenshot or a recording, if you can

## For developers

AudiForm 2 is written in Rust. To build and run it:

```bash
cargo run --release -p audiform2
```

- Windows is the main target.
- On Linux, install the ALSA headers first: `libasound2-dev` on Debian and
  Ubuntu, `alsa-lib-devel` on Fedora.
- You can pass files or sessions on the command line.

ASIO support is optional. It needs LLVM (`LIBCLANG_PATH`) and builds against
Steinberg's ASIO SDK under its GPLv3 option. See `docs/asio.md`:

```bash
cargo build --release -p audiform2 --features asio
```

How it's built:
- The audio engine never allocates memory or waits on a lock while playing.
- Each track's work is shared across a lock-free pool of worker threads.
- The interface draws with wgpu, and falls back to OpenGL where wgpu can't
  start.

Until 2026-11-19 the working name was Audiform2. The crates, the `.af2` and
`.af2theme` file extensions and the settings folder keep that name, so
nothing you saved is lost.

## Licence

AudiForm 2 is free software under the **GNU General Public License,
version 3 or later** (`LICENSE`, full text in `COPYING`).
`crates/af2-dts` is **LGPL-2.1-or-later**, because its decoder is a Rust
port of FFmpeg's DTS decoder.

AudiForm 2 is written clean-room. It takes behaviour from Audiform 1, never
code. Contributions are accepted only under the terms in `CONTRIBUTING.md`.
`ATTRIBUTION.md` and `docs/clean-room.md` record where every part comes from.

ASIO is a trademark and software of Steinberg Media Technologies GmbH. VST is
a trademark of Steinberg Media Technologies GmbH.
