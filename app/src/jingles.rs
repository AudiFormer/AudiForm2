// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Start-up jingles: each theme names one (`Theme::jingle`), played once
//! as its splash or boot sequence starts, on the first frame it is drawn.
//! Built-in ones are composed for AudiForm 2 and rendered by
//! `crates/af2-io/examples/render_jingles.rs` into `assets/jingles/`; a
//! theme file can bring its own (`"x.flac"`, `.wav`, `.ogg`, `.mp3`) in
//! its `assets` or beside it in the themes folder, as it does pictures.
//!
//! It goes through the engine's one output stream as a one-shot chime
//! (`af2_engine::chime`), so it plays on the chosen device and fades out
//! by itself if playback starts. A click or key that skips the splash
//! fades it out in [`SKIP_FADE`] seconds.

use af2_core::AudioBuffer;

/// How quickly a skipped splash (and its jingle) fades out (seconds).
pub const SKIP_FADE: f32 = 0.15;

/// The audio file extensions a theme's own jingle may have.
const EXTS: [&str; 4] = [".wav", ".flac", ".ogg", ".mp3"];

/// The built-in jingles, by the name a theme gives (each in [`built_in`]).
#[cfg(test)]
pub const BUILT_IN: [&str; 14] = [
    "zero-point",
    "solar-flare",
    "neon-abyss",
    "synth-sunset",
    "studio-lite",
    "analog",
    "moonlight-aero",
    "prism",
    "grey-desktop-95",
    "phosphor",
    "mall-day",
    "mall-night",
    "undercurrent",
    "system",
];

fn built_in(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "zero-point" => include_bytes!("../../assets/jingles/zero-point.flac"),
        "solar-flare" => include_bytes!("../../assets/jingles/solar-flare.flac"),
        "neon-abyss" => include_bytes!("../../assets/jingles/neon-abyss.flac"),
        "synth-sunset" => include_bytes!("../../assets/jingles/synth-sunset.flac"),
        "studio-lite" => include_bytes!("../../assets/jingles/studio-lite.flac"),
        "analog" => include_bytes!("../../assets/jingles/analog.flac"),
        "moonlight-aero" => include_bytes!("../../assets/jingles/moonlight-aero.flac"),
        "prism" => include_bytes!("../../assets/jingles/prism.flac"),
        "grey-desktop-95" => include_bytes!("../../assets/jingles/grey-desktop-95.flac"),
        "phosphor" => include_bytes!("../../assets/jingles/phosphor.flac"),
        "mall-day" => include_bytes!("../../assets/jingles/mall-day.flac"),
        "mall-night" => include_bytes!("../../assets/jingles/mall-night.flac"),
        "undercurrent" => include_bytes!("../../assets/jingles/undercurrent.flac"),
        "system" => include_bytes!("../../assets/jingles/system.flac"),
        _ => return None,
    })
}

/// The jingle's encoded bytes and its format ("flac", "wav"...): a
/// built-in one, or a theme file's own.
pub fn bytes(name: &str) -> Option<(&'static [u8], &'static str)> {
    if let Some(b) = built_in(name) {
        return Some((b, "flac"));
    }
    let b = crate::pictures::theme_file(name, &EXTS)?;
    let lower = name.to_ascii_lowercase();
    let ext = ["wav", "flac", "ogg", "mp3"]
        .into_iter()
        .find(|e| lower.ends_with(&format!(".{e}")))?;
    Some((b, ext))
}

/// The jingle decoded, or None for no jingle or one that will not decode.
pub fn decode(name: &str) -> Option<AudioBuffer> {
    let (b, ext) = bytes(name)?;
    let buf = af2_io::decode_bytes(b, ext).ok()?;
    (buf.frames() > 0).then_some(buf)
}

/// Whether a jingle plays at start-up: splash screens and jingles both
/// on, the theme has one, and this is not a self-screenshot run.
pub fn should_play(splashes: bool, jingle_on: bool, theme_jingle: &str, screenshot: bool) -> bool {
    splashes && jingle_on && !theme_jingle.is_empty() && !screenshot
}

/// Whether this is a self-screenshot run (`AF2_SCREENSHOT`), which
/// stays silent.
pub fn screenshot_run() -> bool {
    std::env::var_os("AF2_SCREENSHOT").is_some()
}

/// The level from the volume setting (dB).
pub fn gain(db: f32) -> f32 {
    10f32.powf(db.clamp(-60.0, 6.0) / 20.0)
}

/// The jingle at start-up, played once.
#[derive(Default)]
pub struct Startup {
    /// It has been decided (played, or not to be).
    done: bool,
    /// It is playing, and has not been faded yet.
    playing: bool,
}

impl Startup {
    /// Call each frame with the theme as its splash is drawn: on the first
    /// call it starts the jingle (if it is to play); after the splash was
    /// skipped it fades it out.
    pub fn frame(&mut self, st: &mut crate::state::State, th: &crate::theme::Theme, skipped: bool) {
        if !self.done {
            self.done = true;
            let p = &st.prefs;
            if should_play(p.splashes, p.jingle, &th.jingle, screenshot_run()) && !skipped {
                let g = gain(p.jingle_db);
                if let (Some(buf), Some(e)) = (decode(&th.jingle), st.engine.as_mut()) {
                    e.play_chime(&buf, g);
                    self.playing = true;
                }
            }
        } else if self.playing && skipped {
            self.playing = false;
            if let Some(e) = st.engine.as_mut() {
                e.fade_chime(SKIP_FADE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_jingle_decodes_short_and_under_minus_3_dbfs() {
        for name in BUILT_IN {
            let (b, _) = bytes(name).unwrap_or_else(|| panic!("{name} missing"));
            assert!(b.len() < 200 * 1024, "{name} is {} bytes", b.len());
            let buf = decode(name).unwrap_or_else(|| panic!("{name} does not decode"));
            assert_eq!(buf.rate, 48_000, "{name}");
            let secs = buf.frames() as f32 / buf.rate as f32;
            assert!((1.0..=4.0).contains(&secs), "{name} runs {secs} s");
            let peak = buf
                .channels
                .iter()
                .flatten()
                .fold(0.0f32, |m, x| m.max(x.abs()));
            let db = 20.0 * peak.log10();
            assert!(db <= -3.0, "{name} peaks at {db} dBFS");
            assert!(db > -20.0, "{name} is nearly silent ({db} dBFS)");
            // Faded at both ends.
            let first = buf.channels[0][0].abs();
            let last = buf.channels[0][buf.frames() - 1].abs();
            assert!(first < 0.01 && last < 0.01, "{name}: {first} .. {last}");
        }
    }

    #[test]
    fn every_built_in_theme_has_a_jingle_that_exists() {
        for t in crate::theme::Theme::builtins() {
            assert!(
                BUILT_IN.contains(&t.jingle.as_str()),
                "{} has jingle {:?}",
                t.name,
                t.jingle
            );
        }
        // The System theme as shown keeps its jingle too.
        assert_eq!(crate::theme::Theme::system().jingle, "system");
    }

    #[test]
    fn the_live_mall_plays_the_day_or_the_night_jingle_by_the_clock() {
        let day = crate::theme::Theme::mall_pastel_95();
        let night = crate::theme::Theme::mall_pastel_95_night();
        assert_eq!(
            crate::mall_life::blend(&day, &night, 0.1).jingle,
            "mall-day"
        );
        assert_eq!(
            crate::mall_life::blend(&day, &night, 0.9).jingle,
            "mall-night"
        );
    }

    #[test]
    fn no_jingle_with_splashes_off_jingles_off_or_in_a_screenshot_run() {
        assert!(should_play(true, true, "zero-point", false));
        assert!(
            !should_play(false, true, "zero-point", false),
            "splashes off"
        );
        assert!(!should_play(true, false, "zero-point", false), "jingle off");
        assert!(
            !should_play(true, true, "zero-point", true),
            "AF2_SCREENSHOT set"
        );
        assert!(!should_play(true, true, "", false), "the theme has none");
    }

    #[test]
    fn a_theme_files_own_jingle_is_found_in_its_assets() {
        // A tiny WAV, carried as base64 in a theme's "assets".
        let buf = AudioBuffer {
            rate: 48_000,
            channels: vec![(0..4800).map(|i| (i as f32 * 0.03).sin() * 0.3).collect()],
        };
        let dir = std::env::temp_dir().join(format!("af2-jingle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        af2_io::write_wav(&path, &buf, af2_io::WavFormat::Pcm16).unwrap();
        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let mut assets = serde_json::Map::new();
        assets.insert(
            "test-own-jingle.wav".into(),
            serde_json::Value::String(format!(
                "data:audio/wav;base64,{}",
                af2_vst3::protocol::base64_encode(&data)
            )),
        );
        crate::pictures::register_assets(&assets);
        let got = decode("test-own-jingle.wav").expect("decodes");
        assert_eq!(got.frames(), 4800);
        assert!(bytes("../outside.wav").is_none(), "plain names only");
        assert!(bytes("not-audio.png").is_none());
    }
}
