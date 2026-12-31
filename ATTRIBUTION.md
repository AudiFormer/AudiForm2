# Attribution

## Code and data from other projects

| Work | Licence | Used in |
| --- | --- | --- |
| FFmpeg's DTS Coherent Acoustics core decoder (`dca_core.c`, `dcadsp.c`, `dcadct.c`, `synth_filter.c`, `dcadata.c`, `dcahuff.c`; foo86, Gildas Bazin and others) | LGPL-2.1-or-later | `crates/af2-dts` (a Rust port; the crate stays under the LGPL) |
| NeuralAmpModelerCore (Steven Atkinson) | MIT | `crates/af2-fx/src/nam.rs` follows its model layout and uses its fast tanh approximation, to play `.nam` amp captures |
| DeepFilterNet3 (Hendrik Schröter) and the `deep-filter-rt` crate | MIT OR Apache-2.0 | The optional Voice Denoise plug-in (`plugins/voice-denoise`, downloaded only when picked) carries DeepFilterNet3's model weights and that crate's signal processing; see `plugins/voice-denoise/NOTICE.md` |
| flacenc (Yotaro Kubo) | Apache-2.0 | The FLAC encoder behind `crates/af2-io/src/export/flac.rs` (a Cargo dependency, not copied code) |
| LAME 4.0 (Mark Taylor, Takehiro Tominaga, Robert Hegemann, Gabriel Bouvigne, Alexander Leidinger and the LAME project, https://lame.sourceforge.io/) | LGPL-2.0-or-later | The MP3 encoder behind `crates/af2-io/src/export/mp3.rs`. Compiled from LAME's unmodified C source, which the `mp3lame-sys` crate bundles, and linked into the program. Its licence text is `crates/af2-io/LICENSE-LAME-LGPL-2.0`. AudiForm 2's whole source (GPL-3.0-or-later) is published, so LAME's source and the means to rebuild with a changed LAME go with it |
| `mp3lame-sys` 0.2.0 and `mp3lame-encoder` 0.3.0 (Douman) | LGPL-3.0 | Build LAME from source and bind it to Rust, as Cargo dependencies. Licence text: `crates/af2-io/LICENSE-LGPL-3.0-mp3lame` |
| Freeverb (Jezar at Dreampoint) | Public domain | The comb and allpass delay tunings in `crates/af2-dsp/src/reverb.rs` |
| ARA Audio Random Access API 2.3.0 (Celemony Software GmbH, https://github.com/Celemony/ARA_API) | Apache-2.0 | `crates/af2-ara/src/sys.rs` transcribes the API's C declarations (`ARAInterface.h`, `ARAVST3.h`) into Rust, so AudiForm 2 can host ARA plug-ins. Licence text: `crates/af2-ara/LICENSE-APACHE-2.0`. Celemony notes that implementing the API in a host is normal use and does not make the host a derived work |
| `asio-sys` (cpal project) | Apache-2.0 | ASIO driver access, only in builds with the `asio` feature |
| Steinberg ASIO SDK | GPL-3.0 (Steinberg's GPLv3 option) | Compiled in only with the `asio` feature. ASIO is a trademark and software of Steinberg Media Technologies GmbH. |
| `midly` (Negamartin) | Unlicense | Reading and writing `.mid` files (`crates/af2-interop/src/smf.rs`), as a crate dependency |
| `rustysynth` (Nobuaki Tanaka) | MIT | SoundFont instruments (`crates/af2-engine/src/soundfont.rs`), as a crate dependency; its MIT notice must travel with release builds |
| `embed-resource` (nabijaczleweli and others) | MIT | Builds the icon and version text into the Windows exe (`app/build.rs`); a build-time dependency only, nothing of it is in the program |
| `vst3` and `com-scrape-types` (Micah Johnston, coupler-rs) | MIT or Apache-2.0 | Hosting VST3 plug-ins (`crates/af2-vst3`), as crate dependencies. The bindings are generated from Steinberg's VST 3 SDK headers, which are MIT licensed since SDK 3.8. VST is a trademark of Steinberg Media Technologies GmbH; the VST logo is not used. VST2 plug-ins are hosted through bindings written for AudiForm 2 (`crates/af2-vst3/src/vst2.rs`); no code from Steinberg's VST2 SDK is included. Every interface value they use matches VeSTige or FST (below) |
| VeSTige `aeffectx.h` (Javier Serrano Polo, 2006; as kept by LMMS) | GPL-2.0-or-later | The open-source clean-room description of the VST 2 interface that AudiForm 2's VST2 bindings follow. Kept unmodified in `crates/af2-vst3/vst2-reference/` as a reference; `tests/vst2_reference.rs` checks every value against it. Not compiled into the program |
| FST `fst.h` (IOhannes m zmölnig, IEM, 2019) | GPL-3.0-or-later | The same, for the parts VeSTige doesn't cover (tail size, plug-in category, process start and stop, chunk and double-precision flags). Kept and checked the same way |
| The `vst3` crate's `examples/gain.rs` (Micah Johnston) | MIT or Apache-2.0 | The skeleton of the test plug-in `crates/af2-vst3-testplug` (factory, string helpers, bus answers). Used by tests only, never shipped |
| CLAP (free-audio, Alexandre Bique and contributors, https://github.com/free-audio/clap) | MIT | The CLAP plug-in interface AudiForm 2 hosts (`crates/af2-vst3/src/host/clap.rs`), through `clap-sys`. No CLAP header code is copied into AudiForm 2 itself |
| `clap-sys` 0.6 (Micah Johnston, Robbert van der Helm) | MIT or Apache-2.0 | Raw Rust bindings to the CLAP headers, as a crate dependency of `crates/af2-vst3` and of the test plug-in `crates/af2-clap-testplug` (tests only, never shipped) |
| `windows-sys` (Microsoft) | MIT or Apache-2.0 | Loading plug-in libraries and their windows (`crates/af2-vst3/src/host`), as a crate dependency |
| `libloading` (Simonas Kazlauskas) | ISC | Loading native (Rust) plug-in libraries (`crates/af2-native`), as a crate dependency; already in the tree through wgpu |
| `burn` (Tracel AI and contributors) with `cubecl` and `wgpu` | MIT or Apache-2.0 | Running the AI enhancement models on the graphics card (`crates/af2-enhance/src/gpu.rs`, `audiosr.rs`), as crate dependencies of the separate engine program `audiform2-enhance`, not of AudiForm 2 itself |
| `candle-core` and `candle-nn` (Hugging Face) and `gemm` (Sarah Quiñones El Kazdadi) | MIT or Apache-2.0 / MIT | Reading model weights and the matrix products of the AI enhancement models (`crates/af2-enhance`), as crate dependencies |
| `zip` (Mathijs van de Nes, Marli Frost, Ryan Levick and others) and `half` (Kathryn Long) | MIT / MIT or Apache-2.0 | Reading PyTorch checkpoints (`crates/af2-enhance/src/pth.rs`): only their tensors, nothing in them is run, as crate dependencies |
| Apollo (Kai Li and Yi Luo, https://github.com/JusperLee/Apollo) | CC BY-SA 4.0 | Music restoration in Audio Separation's Enhance tab (`crates/af2-enhance/src/apollo.rs`), written for AudiForm 2 from the paper and the published model layout. The weights are not shipped: they are downloaded from the authors' page when first used |
| Apollo Universal (Lew's model trained from Apollo; mirror https://huggingface.co/ASesYusuf1/Apollo_universal_model) | Not stated (Apollo itself is CC BY-SA 4.0) | The Enhance tab's universal Apollo, run by the same code. The weights are not shipped: they are downloaded from the mirror when first used |
| Transkun (Yujia Yan and Zhiyao Duan, https://github.com/Yujia-Yan/Transkun) | MIT (code and weights) | Piano to MIDI in Audio Separation's Piano section (`crates/af2-enhance/src/transkun.rs`), written for AudiForm 2 from the paper and the published model layout. The weights are not shipped: they are downloaded from the authors' page when first used |
| MDX23C / TFC-TDF-Net v3 (Minseok Kim and others, Sound Demixing Challenge 2023; reference code in ZFTurbo's Music-Source-Separation-Training, https://github.com/ZFTurbo/Music-Source-Separation-Training) | MIT (the reference code) | The drum kit splitter's network (`crates/af2-enhance/src/mdx23c.rs`), written for AudiForm 2 from the published model layout and checked against the reference code's output |
| DrumSep 5-stem MDX23C (aufr33 and jarredou; mirror https://huggingface.co/noblebarkrr/mvsepless_resources) | Not stated by the authors (treat as non-commercial) | Audio Separation's drum kit splitter (kick, snare, toms, hi-hat, cymbals). The weights are not shipped: they are downloaded from the mirror when first used |
| BS-RoFormer and Mel-Band RoFormer (Wei-Tsung Lu, Ju-Chiang Wang and others; Phil Wang's implementation, https://github.com/lucidrains/BS-RoFormer; as Music-Source-Separation-Training runs them) | MIT (the reference code) | The RoFormer splitters run inside AudiForm 2 (`crates/af2-enhance/src/roformer.rs`, `cpu_transformer.rs`), written for AudiForm 2 from the published model layout and checked against the reference code's output |
| UVR6 (Anjok07 and the UVR contributors, https://github.com/Anjok07/ultimatevocalremovergui) | MIT | Its model code (the RoFormer variants, SCNet) was run only to make the reference outputs the RoFormer and SCNet ports are checked against; none of it is in AudiForm 2 |
| neuraloperator `FNO1d` (Jean Kossaifi, Zongyi Li and others, https://github.com/neuraloperator/neuraloperator) | MIT | The FNO mask heads (`crates/af2-enhance/src/fno.rs`), written for AudiForm 2 from the library's layer layout |
| HyperACE mask branch (pcunwa's BS-RoFormer HyperACE script, https://huggingface.co/pcunwa/BS-Roformer-HyperACE; after the YOLOv13 paper, https://arxiv.org/abs/2506.17733) | Not stated for the script | The HyperACE v2 branch (`crates/af2-enhance/src/hyperace.rs`), written for AudiForm 2 from the network's layout (layer sizes and order) as the published weights need it |
| SCNet (Weinan Tong and others, https://arxiv.org/abs/2401.13276; masked version in Music-Source-Separation-Training) | MIT (the reference code) | The choir splitter's network (`crates/af2-enhance/src/scnet.rs`), written for AudiForm 2 from the published model layout and checked against the reference code's output |
| Mel-Band Roformer Vocals FV7 and Instrumental Flowers V10 (Gabox, https://huggingface.co/GaboxR67/MelBandRoformers) | Not stated by the author (treat as non-commercial) | Audio Separation's models of those names. The weights are not shipped: they are downloaded from the author's page when first used |
| BS-Roformer HyperACE v2 Vocals and Instrumental, Large v2 Instrumental, FNO Instrumental (unwa, https://huggingface.co/pcunwa) | Not stated by the author (treat as non-commercial) | Audio Separation's models of those names. The weights are not shipped: they are downloaded from the author's pages when first used |
| BS-Roformer Karaoke (anvuew, https://huggingface.co/anvuew/karaoke_bs_roformer) | GPL-3.0 | Audio Separation's lead-vocal splitter of that name. The weights are not shipped: they are downloaded from the author's page when first used |
| SCNet masked choir splitter, soprano, alto, tenor and bass (ZFTurbo; mirror https://huggingface.co/noblebarkrr/mvsepless_resources) | Not stated by the author (treat as non-commercial) | Audio Separation's choir splitter. The weights are not shipped: they are downloaded from the mirror when first used |
| AudioSR (Haohe Liu, Ke Chen, Qiao Tian, Wenwu Wang, Mark D. Plumbley, https://github.com/haoheliu/versatile_audio_super_resolution) | MIT (code); Apache-2.0 (the basic weights) | Super-resolution of any sound to 48 kHz in the Enhance tab (`crates/af2-enhance/src/audiosr.rs`, on the graphics card through Burn), written for AudiForm 2 from the paper and the published model layout; its mel filterbank follows librosa's (ISC). The weights are not shipped: they are downloaded from the authors' Hugging Face page when first used |
| AP-BWE (Ye-Xin Lu, Yang Ai, Hui-Peng Du, Zhen-Hua Ling, https://github.com/yxlu-0102/AP-BWE) | MIT (code and weights) | Speech bandwidth extension in the Enhance tab (`crates/af2-enhance/src/apbwe.rs`), written for AudiForm 2 from the paper and the published model layout. The weights are not shipped: they are downloaded from a mirror of the authors' files when first used |
| `wgpu`'s DirectX 12 backend, with its `d3d12` and `range-alloc` crates (the wgpu authors, gfx-rs) | MIT or Apache-2.0 | Drawing the window with DirectX 12 on Windows when Vulkan can't start (`app/src/main.rs`), as crate dependencies; wgpu itself was already in the tree through eframe |

### NeuralAmpModelerCore's notice

```
MIT License

Copyright (c) 2023 Steven Atkinson

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Published methods

| Source | Used for |
| --- | --- |
| Robert Bristow-Johnson, "Cookbook formulae for audio EQ biquad filter coefficients" | Biquad coefficient formulas (`af2-dsp`, `af2-fx`) |
| ITU-R BS.1770-4 | Integrated loudness and K-weighting |
| Paul Kellet's economy pink-noise filter | Pink noise generator |
| Howard Hinnant, "chrono-compatible low-level date algorithms" | Date formatting in `.audfrm` saves |
| OpenTimelineIO JSON schema (Academy Software Foundation, public documentation) | `.otio` import and export (`af2-interop/otio.rs`) |
| Microsoft [MS-CFB] Compound File Binary File Format (open specification) | Compound-file reader for AAF (`af2-interop/aaf.rs`), written from the document; no library code |
| storytold/craft-libs (MIT or Apache-2.0), the idea only | Screenshot tests that compare scripted states with saved pictures (`app/src/snapshot.rs`); none of its code or text is used |

## The native plug-in SDK: not under the GPL

`crates/af2-plugin`, the SDK for writing native (Rust) plug-ins for
AudiForm 2, is licensed **MIT OR Apache-2.0** (its own `LICENSE-MIT` and
`LICENSE-APACHE`), unlike the rest of AudiForm 2. A plug-in built with it
links only that crate and talks to AudiForm 2 through a C ABI, so its
author may license it as they like, closed or open. The example plug-ins
in `plugins/` are MIT OR Apache-2.0 too. The host side (`crates/af2-native`)
is part of AudiForm 2 and GPL-3.0-or-later. See `docs/native-plugins.md`.

## Ported from Audiform by its author

The 3D Space panning and binaural model, the Phase Wheel, and the effects in
`af2-fx` were written by Audiform's author (AudiFormer) for Audiform and are
relicensed here by them. See `docs/clean-room.md`.

## System fonts

Grey Desktop '95 sets its text in Windows' own Microsoft Sans Serif (or
Tahoma, with Tahoma Bold for window captions), read from the system's font
folder at run time. No font file is copied into AudiForm 2 or shipped with
it; elsewhere the theme falls back to egui's built-in fonts.

## Decoding help

| Part | Licence | Use |
| --- | --- | --- |
| `symphonia-codec-vorbis` 0.5.5 (Project Symphonia), in `vendor/` | MPL-2.0 | One change: Ogg Vorbis with more than 8 channels (multitrack `.mogg`) decodes instead of being refused. See `vendor/README.md` |
| Windows Media Foundation | Part of Windows | `crates/af2-osdecode` asks Windows' own decoders for Dolby Digital, Dolby Digital Plus, HE-AAC and AC-4. Nothing of theirs is shipped. Dolby, Dolby Atmos and AC-4 are trademarks of Dolby Laboratories |
| ffmpeg | Not shipped | Used only if the user has it installed, as a separate program, for files nothing else opens |
