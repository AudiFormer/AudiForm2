// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! How a file on disk is written, so File > Save can write it back the
//! same way: WAV's sample format (8-bit, 16, 24, 32-bit float), FLAC's
//! depth, MP3's mode and bitrate (from the LAME/Xing tag a modern encoder
//! puts in the first frame, or else from the frame headers themselves).

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use super::mp3::{Mp3Mode, Mp3Settings};
use super::{Container, SampleFormat};

/// The way a file is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Source {
    pub container: Container,
    /// For WAV and FLAC.
    pub format: SampleFormat,
    /// For MP3.
    pub mp3: Option<Mp3Settings>,
}

/// Reads `path`'s header. None: not a format AudiForm 2 writes (or unreadable).
pub fn source(path: &Path) -> Option<Source> {
    let mut f = BufReader::new(File::open(path).ok()?);
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).ok()?;
    f.seek(SeekFrom::Start(0)).ok()?;
    if &magic == b"RIFF" || &magic == b"RF64" || &magic == b"BW64" {
        let w = crate::riff::read(&mut f)?;
        let format = match (w.format, w.bits) {
            (3, _) => SampleFormat::F32,
            (_, 0..=8) => SampleFormat::U8,
            (_, 9..=16) => SampleFormat::I16,
            (_, 17..=24) => SampleFormat::I24,
            // 32-bit integer: held as float (24 bits of precision and
            // headroom; there is no 32-bit integer writer).
            _ => SampleFormat::F32,
        };
        return Some(Source { container: Container::Wav, format, mp3: None });
    }
    if &magic == b"fLaC" {
        let mut head = [0u8; 4 + 4 + 34];
        f.read_exact(&mut head).ok()?;
        // STREAMINFO: rate 20 bits, channels 3, bits per sample 5 (less one).
        let si = &head[8..];
        let bps = (((si[12] & 0x01) << 4) | (si[13] >> 4)) + 1;
        let format = if bps <= 16 { SampleFormat::I16 } else { SampleFormat::I24 };
        return Some(Source { container: Container::Flac, format, mp3: None });
    }
    let depth = |bits: u32, float: bool| match (float, bits) {
        (true, _) => SampleFormat::F32,
        (_, 0..=8) => SampleFormat::U8,
        (_, 9..=16) => SampleFormat::I16,
        (_, 17..=24) => SampleFormat::I24,
        _ => SampleFormat::F32,
    };
    let plain = |container: Container, format: SampleFormat| {
        // A depth the format does not write (8-bit AIFF, say) goes up.
        let format = if container.formats().contains(&format) { format } else { SampleFormat::I24 };
        Some(Source { container, format, mp3: None })
    };
    let mut head = [0u8; 64];
    let got = f.read(&mut head).ok()?;
    let head = &head[..got];
    f.seek(SeekFrom::Start(0)).ok()?;
    let be16 = |at: usize| head.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as u32);
    let be32 = |at: usize| head.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if &magic == b".snd" {
        let format = match be32(12)? {
            2 => SampleFormat::U8,
            3 => SampleFormat::I16,
            4 => SampleFormat::I24,
            _ => SampleFormat::F32,
        };
        return plain(Container::Au, format);
    }
    if &magic == b"caff" {
        // desc from byte 20: rate (8), format id (4), flags (4), bytes per
        // packet, frames per packet, channels, bits per channel (4 each).
        let float = be32(32)? & 1 == 1;
        return plain(Container::Caf, depth(be32(48)?, float));
    }
    if &magic == b"FORM" && head.get(8..12).is_some_and(|t| t == b"AIFF" || t == b"AIFC") {
        // COMM comes first here (after FVER in AIFC): look for it.
        let at = head.windows(4).position(|w| w == b"COMM")?;
        let float = head.get(at + 26..at + 30).is_some_and(|c| c == b"fl32" || c == b"FL32");
        return plain(Container::Aiff, depth(be16(at + 14)?, float));
    }
    if head.get(4..8) == Some(b"ftyp") {
        let (kind, bits) = crate::mp4edit::sound_entry(path)?;
        return match &kind {
            b"alac" => plain(Container::Alac, depth(bits as u32, false)),
            b"mp4a" => Some(Source { container: Container::Aac, format: SampleFormat::I16, mp3: None }),
            _ => None,
        };
    }
    if head.starts_with(b"OggS") && head.windows(8).any(|w| w == b"OpusHead") {
        return Some(Source { container: Container::Opus, format: SampleFormat::I16, mp3: None });
    }
    let mut bytes = Vec::new();
    f.take(512 * 1024).read_to_end(&mut bytes).ok()?;
    let len = std::fs::metadata(path).ok()?.len();
    let mp3 = mp3_settings(&bytes, len)?;
    Some(Source { container: Container::Mp3, format: SampleFormat::I16, mp3: Some(mp3) })
}

/// MPEG-1 and MPEG-2 Layer III bitrates by index.
const KBPS_1: [u16; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const KBPS_2: [u16; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
const RATES_1: [u32; 3] = [44_100, 48_000, 32_000];

struct Frame {
    mpeg1: bool,
    mono: bool,
    kbps: u16,
    rate: u32,
    len: usize,
}

fn frame_at(b: &[u8], i: usize) -> Option<Frame> {
    let h = b.get(i..i + 4)?;
    if h[0] != 0xFF || h[1] & 0xE0 != 0xE0 {
        return None;
    }
    let version = (h[1] >> 3) & 3; // 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5
    let layer = (h[1] >> 1) & 3; // 1 = Layer III
    if version == 1 || layer != 1 {
        return None;
    }
    let bi = (h[2] >> 4) as usize;
    let ri = ((h[2] >> 2) & 3) as usize;
    if bi == 0 || bi == 15 || ri == 3 {
        return None;
    }
    let mpeg1 = version == 3;
    let kbps = if mpeg1 { KBPS_1[bi] } else { KBPS_2[bi] };
    let rate = RATES_1[ri] / if mpeg1 { 1 } else if version == 2 { 2 } else { 4 };
    let pad = ((h[2] >> 1) & 1) as usize;
    let per = if mpeg1 { 144_000 } else { 72_000 };
    let len = per * kbps as usize / rate as usize + pad;
    Some(Frame { mpeg1, mono: h[3] >> 6 == 3, kbps, rate, len })
}

/// LAME's usual average bitrates for V0 to V9 (as in `mp3.rs`).
const VBR_AVERAGE: [u16; 10] = [245, 225, 190, 175, 165, 130, 115, 100, 85, 65];

fn nearest_v(kbps: f64) -> u8 {
    (0..10)
        .min_by(|&a, &b| {
            let d = |v: usize| (VBR_AVERAGE[v] as f64 - kbps).abs();
            d(a).total_cmp(&d(b))
        })
        .unwrap_or(2) as u8
}

/// How an MP3 was encoded, from its first bytes and its length.
pub fn mp3_settings(b: &[u8], file_len: u64) -> Option<Mp3Settings> {
    // Past an ID3v2 tag.
    let mut i = 0usize;
    if b.starts_with(b"ID3") && b.len() >= 10 {
        let size = b[6..10].iter().fold(0usize, |a, &x| (a << 7) | (x & 0x7F) as usize);
        let footer = if b[5] & 0x10 != 0 { 10 } else { 0 };
        i = 10 + size + footer;
    }
    // The first frame: two in a row confirm it.
    let start = (i..b.len().saturating_sub(4)).find(|&j| {
        frame_at(b, j).is_some_and(|f| frame_at(b, j + f.len).is_some())
    })?;
    let first = frame_at(b, start)?;
    let side = match (first.mpeg1, first.mono) {
        (true, false) => 32,
        (true, true) => 17,
        (false, false) => 17,
        (false, true) => 9,
    };
    let x = start + 4 + side;
    let tag = b.get(x..x + 4);
    if tag == Some(b"Info") {
        // LAME's tag on a constant bitrate file: the header gives the rate.
        return Some(Mp3Settings { mode: Mp3Mode::Cbr, kbps: first.kbps, ..Default::default() });
    }
    if tag == Some(b"Xing") {
        let flags = u32::from_be_bytes(b.get(x + 4..x + 8)?.try_into().ok()?);
        let mut at = x + 8;
        let mut frames = None;
        let mut bytes = None;
        if flags & 1 != 0 {
            frames = Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?));
            at += 4;
        }
        if flags & 2 != 0 {
            bytes = Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?));
            at += 4;
        }
        if flags & 4 != 0 {
            at += 100;
        }
        let v = if flags & 8 != 0 {
            // LAME writes 100 - (10 * V + q).
            let q = u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?).min(100);
            ((100 - q) / 10).min(9) as u8
        } else {
            let frames = frames.unwrap_or(0).max(1) as f64;
            let bytes = bytes.map_or(file_len as f64, f64::from);
            let secs = frames * if first.mpeg1 { 1152.0 } else { 576.0 } / first.rate as f64;
            nearest_v(bytes * 8.0 / 1000.0 / secs.max(1e-3))
        };
        return Some(Mp3Settings { mode: Mp3Mode::Vbr, vbr_quality: v, ..Default::default() });
    }
    // No tag: constant if the first frames all share one bitrate.
    let mut j = start;
    let mut sum = 0u64;
    let mut n = 0u64;
    let mut same = true;
    while let Some(f) = frame_at(b, j) {
        same &= f.kbps == first.kbps;
        sum += f.kbps as u64;
        n += 1;
        j += f.len;
        if n >= 200 {
            break;
        }
    }
    if same {
        Some(Mp3Settings { mode: Mp3Mode::Cbr, kbps: first.kbps, ..Default::default() })
    } else {
        Some(Mp3Settings { mode: Mp3Mode::Vbr, vbr_quality: nearest_v(sum as f64 / n.max(1) as f64), ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::mp3::Mp3Writer;

    fn encode(settings: Mp3Settings, rate: u32, channels: usize) -> Vec<u8> {
        let out = std::io::Cursor::new(Vec::new());
        let mut w = Mp3Writer::new(out, rate, channels, &settings, &[], &[]).unwrap();
        let n = rate as usize * 2;
        let block: Vec<f32> = (0..n * channels)
            .map(|i| ((i / channels) as f32 * 0.03 + (i % channels) as f32).sin() * 0.3)
            .collect();
        w.write(&block).unwrap();
        w.finish().unwrap().0.into_inner()
    }

    #[test]
    fn an_mp3s_mode_and_bitrate_are_read_back() {
        for kbps in [128u16, 192, 320] {
            let s = Mp3Settings { mode: Mp3Mode::Cbr, kbps, ..Default::default() };
            let b = encode(s, 44_100, 2);
            let got = mp3_settings(&b, b.len() as u64).unwrap();
            assert_eq!((got.mode, got.kbps), (Mp3Mode::Cbr, kbps));
        }
        for v in [0u8, 2, 5] {
            let s = Mp3Settings { mode: Mp3Mode::Vbr, vbr_quality: v, ..Default::default() };
            let b = encode(s, 44_100, 2);
            let got = mp3_settings(&b, b.len() as u64).unwrap();
            assert_eq!((got.mode, got.vbr_quality), (Mp3Mode::Vbr, v));
        }
    }

    #[test]
    fn frame_headers_are_read() {
        // MPEG-1 Layer III, 128 kbps, 44.1 kHz, stereo, no padding.
        let f = frame_at(&[0xFF, 0xFB, 0x90, 0x00], 0).unwrap();
        assert_eq!((f.kbps, f.rate, f.len, f.mono), (128, 44_100, 417, false));
    }

    #[test]
    fn a_file_saved_with_its_own_settings_comes_back_the_same() {
        use crate::export::{export_buffer, Meta, Options};
        let d = std::env::temp_dir().join(format!("af2-source-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut buf = af2_core::AudioBuffer::new(44_100, 2, 44_100);
        for c in 0..2 {
            for (i, x) in buf.channels[c].iter_mut().enumerate() {
                *x = (i as f32 * 0.02).sin() * 0.4;
            }
        }
        let cases = [
            (Container::Wav, SampleFormat::U8, None),
            (Container::Wav, SampleFormat::I16, None),
            (Container::Wav, SampleFormat::I24, None),
            (Container::Wav, SampleFormat::F32, None),
            (Container::Flac, SampleFormat::I16, None),
            (Container::Flac, SampleFormat::I24, None),
            (Container::Mp3, SampleFormat::I16, Some(Mp3Settings { mode: Mp3Mode::Cbr, kbps: 224, ..Default::default() })),
            (Container::Mp3, SampleFormat::I16, Some(Mp3Settings { mode: Mp3Mode::Vbr, vbr_quality: 4, ..Default::default() })),
        ];
        for (i, (container, format, mp3)) in cases.into_iter().enumerate() {
            let path = d.join(format!("f{i}.{}", container.extension()));
            let opts = Options { container, format, mp3: mp3.unwrap_or_default(), ..Options::default() };
            export_buffer(&path, &buf, &opts, &Meta::default()).unwrap();
            let first = source(&path).unwrap();
            assert_eq!((first.container, first.mp3.map(|m| (m.mode, m.kbps, m.vbr_quality))),
                (container, mp3.map(|m| (m.mode, m.kbps, m.vbr_quality))), "{path:?}");
            if container != Container::Mp3 {
                assert_eq!(first.format, format, "{path:?}");
            }
            // Saved again with what was read: the same again.
            let again = Options { container, format: first.format, mp3: first.mp3.unwrap_or_default(), ..Options::default() };
            export_buffer(&path, &buf, &again, &Meta::default()).unwrap();
            assert_eq!(source(&path).unwrap(), first, "{path:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
