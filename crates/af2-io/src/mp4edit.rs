// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! MP4 edit lists for audio. AAC encoders start with a frame or two of
//! delay (1024 to 2112 samples) and end on a whole frame; the edit list
//! (`moov/trak/edts/elst`) says which samples are the real audio. The
//! general decoder (Symphonia 0.5) does not apply it, so a decoded AAC
//! .m4a starts late and runs long; this trims it as players do.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use af2_core::AudioBuffer;

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The boxes directly inside `b`: (type, body).
fn children(b: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= b.len() {
        let Some(size) = be32(b, i) else { break };
        let kind: [u8; 4] = b[i + 4..i + 8].try_into().unwrap();
        let (head, len) = match size {
            1 => match be64(b, i + 8) {
                Some(l) => (16usize, l as usize),
                None => break,
            },
            0 => (8, b.len() - i),
            n => (8, n as usize),
        };
        if len < head || i + len > b.len() {
            break;
        }
        out.push((kind, &b[i + head..i + len]));
        i += len;
    }
    out
}

fn find<'a>(b: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children(b).into_iter().find(|c| &c.0 == kind).map(|c| c.1)
}

/// A full box's version and the rest of its body.
fn versioned(b: &[u8]) -> Option<(u8, &[u8])> {
    Some((*b.first()?, b.get(4..)?))
}

/// The movie's `moov` box, read without loading `mdat`.
fn read_moov(path: &Path) -> Option<Vec<u8>> {
    let mut f = std::fs::File::open(path).ok()?;
    let end = f.seek(SeekFrom::End(0)).ok()?;
    let mut at = 0u64;
    while at + 8 <= end {
        f.seek(SeekFrom::Start(at)).ok()?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).ok()?;
        let size32 = u32::from_be_bytes(h[..4].try_into().ok()?);
        let (head, len) = match size32 {
            1 => {
                f.read_exact(&mut h[8..16]).ok()?;
                (16, u64::from_be_bytes(h[8..16].try_into().ok()?))
            }
            0 => (8, end - at),
            n => (8, n as u64),
        };
        if len < head {
            return None;
        }
        if &h[4..8] == b"moov" {
            if len > 256 << 20 {
                return None;
            }
            f.seek(SeekFrom::Start(at + head)).ok()?;
            let mut v = vec![0u8; (len - head) as usize];
            f.read_exact(&mut v).ok()?;
            return Some(v);
        }
        at += len;
    }
    None
}

/// For the first sound track: samples to skip at the start and samples
/// to keep, at `rate`. None when there is no edit to apply.
fn audio_edit(moov: &[u8], rate: u32) -> Option<(u64, u64)> {
    let (mv, mvhd) = versioned(find(moov, b"mvhd")?)?;
    let movie_scale = if mv == 1 { be32(mvhd, 16)? } else { be32(mvhd, 8)? };
    for (kind, trak) in children(moov) {
        if &kind != b"trak" {
            continue;
        }
        let mdia = find(trak, b"mdia")?;
        let (_, hdlr) = versioned(find(mdia, b"hdlr")?)?;
        if hdlr.get(4..8) != Some(b"soun") {
            continue;
        }
        let (hv, mdhd) = versioned(find(mdia, b"mdhd")?)?;
        let media_scale = if hv == 1 { be32(mdhd, 16)? } else { be32(mdhd, 8)? };
        let (ev, elst) = versioned(find(find(trak, b"edts")?, b"elst")?)?;
        let n = be32(elst, 0)?;
        // Leading empty edits (media time -1) are delays; take the first
        // real one, as one-edit audio files have.
        let mut at = 4usize;
        for _ in 0..n {
            let (dur, time) = if ev == 1 {
                (be64(elst, at)?, be64(elst, at + 8)? as i64)
            } else {
                (be32(elst, at)? as u64, be32(elst, at + 4)? as i32 as i64)
            };
            at += if ev == 1 { 20 } else { 12 };
            if time < 0 {
                continue;
            }
            if media_scale == 0 || movie_scale == 0 {
                return None;
            }
            let skip = (time as u128 * rate as u128 / media_scale as u128) as u64;
            let keep = (dur as u128 * rate as u128 / movie_scale as u128) as u64;
            return Some((skip, keep));
        }
        return None;
    }
    None
}

/// Trims `buf` (decoded from `path`) to its edit list, when the decode
/// still holds the encoder's delay (it is at least skip + keep long).
pub(crate) fn apply(path: &Path, buf: &mut AudioBuffer) {
    let Some(moov) = read_moov(path) else { return };
    let Some((skip, keep)) = audio_edit(&moov, buf.rate) else {
        return;
    };
    let n = buf.frames() as u64;
    if skip == 0 && (keep == 0 || keep >= n) {
        return;
    }
    // Already trimmed (or an edit that does not fit): leave it.
    if keep == 0 || n < skip + keep {
        return;
    }
    for c in &mut buf.channels {
        c.drain(..skip as usize);
        c.truncate(keep as usize);
    }
}

/// The first sound track's sample entry type (`alac`, `mp4a`, ...) and
/// its sample size, for File > Save to write the file back the same way.
pub fn sound_entry(path: &Path) -> Option<([u8; 4], u16)> {
    let moov = read_moov(path)?;
    for (kind, trak) in children(&moov) {
        if &kind != b"trak" {
            continue;
        }
        let mdia = find(trak, b"mdia")?;
        let (_, hdlr) = versioned(find(mdia, b"hdlr")?)?;
        if hdlr.get(4..8) != Some(b"soun") {
            continue;
        }
        let stsd = find(find(find(mdia, b"minf")?, b"stbl")?, b"stsd")?;
        // version/flags, count, then the first entry's size and type.
        let kind: [u8; 4] = stsd.get(12..16)?.try_into().ok()?;
        let entry = stsd.get(16..)?;
        let size = u16::from_be_bytes(entry.get(18..20)?.try_into().ok()?);
        return Some((kind, size));
    }
    None
}
