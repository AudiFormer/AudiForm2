# Voice Denoise: origin and licences

Voice Denoise is licensed MIT OR Apache-2.0 (`LICENSE-MIT`,
`LICENSE-APACHE`), like what it is built from:

- **The model.** `model/dfn3.bin` holds the weights of DeepFilterNet3 by
  Hendrik Schröter (https://github.com/Rikorose/DeepFilterNet), from
  upstream's `models/DeepFilterNet3_onnx.tar.gz` (the same files the
  `deep-filter-rt` crate 0.2.0 carries), unchanged in value, rewritten by
  `tools/convert_dfn3.py` into a plain list of tensors. Upstream licenses
  its code and model weights MIT OR Apache-2.0.
- **The signal processing.** `src/dsp.rs` is `src/lib.rs` of the
  `deep-filter-rt` crate 0.2.0 (https://gitlab.com/chpio/voice-filter),
  the maintained inference part of DeepFilterNet's `libDF`, MIT OR
  Apache-2.0; `src/denoise.rs` follows that crate's `DfTract::process`.
- **The networks** (`src/net.rs`), the rate conversion and the plug-in
  (`src/lib.rs`) are AudiForm 2's own.

The test `it_matches_the_reference_engine` checks the networks against
`deep-filter-rt` (run by tract) frame by frame.
