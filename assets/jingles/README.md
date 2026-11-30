# Theme jingles

Built into the app by `app/src/jingles.rs`; each theme names one in its
`jingle` field. All are original compositions made for AudiForm 2 and
rendered from plain DSP by `crates/af2-io/examples/render_jingles.rs`
(no samples, no recordings, nothing taken from another product), licensed
GPL-3.0-or-later like the rest of the app. 48 kHz, 16-bit mono FLAC,
levelled to -16.5 LUFS with peaks under -3 dBFS.

To make them again: `cargo run --release -p af2-io --example render_jingles`.
