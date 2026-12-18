// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Streaming writers for four plain PCM containers, written by hand from
//! their published layouts:
//! - AIFF (Apple/EA IFF, big-endian), and AIFF-C with `fl32` for float.
//! - CAF (Apple Core Audio Format, big-endian linear PCM): 64-bit sizes.
//! - AU (Sun/NeXT `.snd`, big-endian).
//! - Wave64 (Sony `.w64`: WAV with GUID chunk ids and 64-bit sizes).
//!
//! Each writes its header with placeholder sizes, streams the samples,
//! and patches the sizes at the end.

use std::io::{Seek, SeekFrom, Write};

use super::SampleFormat;

/// The PCM containers here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Aiff,
    Caf,
    Au,
    W64,
}

impl Kind {
    fn big_endian(self) -> bool {
        self != Kind::W64
    }

    /// 8-bit samples are unsigned in Wave64 (as in WAV), signed elsewhere.
    fn unsigned_8(self) -> bool {
        self == Kind::W64
    }
}

/// An 80-bit IEEE extended float (AIFF's sample rate field).
fn extended(rate: u32) -> [u8; 10] {
    let mut out = [0u8; 10];
    if rate == 0 {
        return out;
    }
    let e = 31 - rate.leading_zeros();
    let exp = 16383 + e as u16;
    let mant = (rate as u64) << (63 - e);
    out[..2].copy_from_slice(&exp.to_be_bytes());
    out[2..].copy_from_slice(&mant.to_be_bytes());
    out
}

const W64_RIFF: [u8; 16] = [
    b'r', b'i', b'f', b'f', 0x2E, 0x91, 0xCF, 0x11, 0xA5, 0xD6, 0x28, 0xDB, 0x04, 0xC1, 0x00, 0x00,
];
const W64_TAIL: [u8; 12] = [0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A];

fn w64_guid(id: &[u8; 4]) -> [u8; 16] {
    let mut g = [0u8; 16];
    g[..4].copy_from_slice(id);
    g[4..].copy_from_slice(&W64_TAIL);
    g
}

/// Writes one of the PCM containers block by block.
pub struct PcmWriter<W: Write + Seek> {
    out: W,
    kind: Kind,
    format: SampleFormat,
    channels: usize,
    /// Where the sample data starts.
    data_at: u64,
    data_bytes: u64,
    buf: Vec<u8>,
}

impl<W: Write + Seek> PcmWriter<W> {
    pub fn new(mut out: W, kind: Kind, rate: u32, channels: usize, format: SampleFormat) -> std::io::Result<Self> {
        let bytes = format.bytes();
        let bits = format.bits();
        let float = format == SampleFormat::F32;
        let ch = channels as u16;
        let mut h: Vec<u8> = Vec::new();
        match kind {
            Kind::Aiff => {
                // FORM, then (for float) FVER, COMM and SSND; sizes later.
                h.extend_from_slice(b"FORM");
                h.extend_from_slice(&0u32.to_be_bytes());
                h.extend_from_slice(if float { b"AIFC" } else { b"AIFF" });
                if float {
                    h.extend_from_slice(b"FVER");
                    h.extend_from_slice(&4u32.to_be_bytes());
                    h.extend_from_slice(&0xA280_5140u32.to_be_bytes());
                }
                let name: &[u8] = b"\x0c32-bit float";
                let comm_len = if float { 18 + 4 + name.len() + (name.len() & 1) } else { 18 };
                h.extend_from_slice(b"COMM");
                h.extend_from_slice(&(comm_len as u32).to_be_bytes());
                h.extend_from_slice(&ch.to_be_bytes());
                h.extend_from_slice(&0u32.to_be_bytes()); // frames
                h.extend_from_slice(&bits.to_be_bytes());
                h.extend_from_slice(&extended(rate));
                if float {
                    h.extend_from_slice(b"fl32");
                    h.extend_from_slice(name);
                    if name.len() & 1 == 1 {
                        h.push(0);
                    }
                }
                h.extend_from_slice(b"SSND");
                h.extend_from_slice(&0u32.to_be_bytes());
                h.extend_from_slice(&0u32.to_be_bytes()); // offset
                h.extend_from_slice(&0u32.to_be_bytes()); // block size
            }
            Kind::Caf => {
                h.extend_from_slice(b"caff");
                h.extend_from_slice(&1u16.to_be_bytes());
                h.extend_from_slice(&0u16.to_be_bytes());
                h.extend_from_slice(b"desc");
                h.extend_from_slice(&32u64.to_be_bytes());
                h.extend_from_slice(&(rate as f64).to_be_bytes());
                h.extend_from_slice(b"lpcm");
                // Big-endian; bit 0 says float.
                h.extend_from_slice(&(float as u32).to_be_bytes());
                h.extend_from_slice(&((bytes * channels) as u32).to_be_bytes());
                h.extend_from_slice(&1u32.to_be_bytes());
                h.extend_from_slice(&(channels as u32).to_be_bytes());
                h.extend_from_slice(&(bits as u32).to_be_bytes());
                h.extend_from_slice(b"data");
                // -1: "to the end of the file" until the end is known.
                h.extend_from_slice(&(-1i64).to_be_bytes());
                h.extend_from_slice(&0u32.to_be_bytes()); // edit count
            }
            Kind::Au => {
                let enc: u32 = match format {
                    SampleFormat::U8 => 2,
                    SampleFormat::I16 => 3,
                    SampleFormat::I24 => 4,
                    SampleFormat::F32 => 6,
                };
                h.extend_from_slice(b".snd");
                h.extend_from_slice(&24u32.to_be_bytes());
                h.extend_from_slice(&u32::MAX.to_be_bytes()); // size unknown
                h.extend_from_slice(&enc.to_be_bytes());
                h.extend_from_slice(&rate.to_be_bytes());
                h.extend_from_slice(&(channels as u32).to_be_bytes());
            }
            Kind::W64 => {
                h.extend_from_slice(&W64_RIFF);
                h.extend_from_slice(&0u64.to_le_bytes());
                h.extend_from_slice(&w64_guid(b"wave"));
                h.extend_from_slice(&w64_guid(b"fmt "));
                h.extend_from_slice(&(24u64 + 16).to_le_bytes());
                h.extend_from_slice(&(if float { 3u16 } else { 1 }).to_le_bytes());
                h.extend_from_slice(&ch.to_le_bytes());
                h.extend_from_slice(&rate.to_le_bytes());
                h.extend_from_slice(&(rate * (bytes * channels) as u32).to_le_bytes());
                h.extend_from_slice(&((bytes * channels) as u16).to_le_bytes());
                h.extend_from_slice(&bits.to_le_bytes());
                h.extend_from_slice(&w64_guid(b"data"));
                h.extend_from_slice(&0u64.to_le_bytes());
            }
        }
        out.write_all(&h)?;
        Ok(PcmWriter {
            out,
            kind,
            format,
            channels,
            data_at: h.len() as u64,
            data_bytes: 0,
            buf: Vec::new(),
        })
    }

    /// Integer samples, in range for the depth.
    pub fn write_int(&mut self, s: &[i32]) -> std::io::Result<()> {
        self.buf.clear();
        let be = self.kind.big_endian();
        for &v in s {
            match self.format {
                SampleFormat::U8 => {
                    let b = if self.kind.unsigned_8() { (v + 128) as u8 } else { v as i8 as u8 };
                    self.buf.push(b);
                }
                SampleFormat::I16 => {
                    let b = (v as i16).to_le_bytes();
                    if be {
                        self.buf.extend_from_slice(&[b[1], b[0]]);
                    } else {
                        self.buf.extend_from_slice(&b);
                    }
                }
                SampleFormat::I24 => {
                    let b = v.to_le_bytes();
                    if be {
                        self.buf.extend_from_slice(&[b[2], b[1], b[0]]);
                    } else {
                        self.buf.extend_from_slice(&b[..3]);
                    }
                }
                SampleFormat::F32 => unreachable!("float goes through write_float"),
            }
        }
        self.data_bytes += self.buf.len() as u64;
        self.out.write_all(&self.buf)
    }

    pub fn write_float(&mut self, s: &[f32]) -> std::io::Result<()> {
        self.buf.clear();
        let be = self.kind.big_endian();
        for &v in s {
            self.buf
                .extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() });
        }
        self.data_bytes += self.buf.len() as u64;
        self.out.write_all(&self.buf)
    }

    /// Patches the sizes; returns the sink and the file's length.
    pub fn finish(mut self) -> std::io::Result<(W, u64)> {
        let frame = (self.format.bytes() * self.channels) as u64;
        let frames = self.data_bytes / frame.max(1);
        let too_big = || std::io::Error::other("Over 4 GB: AIFF and AU cannot hold this much audio. Use W64, CAF or WAV.");
        match self.kind {
            Kind::Aiff => {
                // Chunks are padded to an even length.
                if self.data_bytes & 1 == 1 {
                    self.out.write_all(&[0])?;
                }
                let end = self.out.stream_position()?;
                if end > u32::MAX as u64 || frames > u32::MAX as u64 {
                    return Err(too_big());
                }
                self.out.seek(SeekFrom::Start(4))?;
                self.out.write_all(&((end - 8) as u32).to_be_bytes())?;
                // COMM's frame count sits 10 bytes into its body, which
                // ends 16 bytes before the data.
                let comm_frames = self.comm_frames_at();
                self.out.seek(SeekFrom::Start(comm_frames))?;
                self.out.write_all(&(frames as u32).to_be_bytes())?;
                self.out.seek(SeekFrom::Start(self.data_at - 12))?;
                self.out.write_all(&((self.data_bytes + 8) as u32).to_be_bytes())?;
                self.out.seek(SeekFrom::Start(end))?;
            }
            Kind::Caf => {
                let end = self.out.stream_position()?;
                self.out.seek(SeekFrom::Start(self.data_at - 12))?;
                self.out.write_all(&((self.data_bytes + 4) as i64).to_be_bytes())?;
                self.out.seek(SeekFrom::Start(end))?;
            }
            Kind::Au => {
                let end = self.out.stream_position()?;
                if self.data_bytes < u32::MAX as u64 {
                    self.out.seek(SeekFrom::Start(8))?;
                    self.out.write_all(&(self.data_bytes as u32).to_be_bytes())?;
                    self.out.seek(SeekFrom::Start(end))?;
                }
            }
            Kind::W64 => {
                // The data chunk is padded to 8 bytes.
                let pad = (8 - (self.data_bytes % 8)) % 8;
                self.out.write_all(&vec![0u8; pad as usize])?;
                let end = self.out.stream_position()?;
                self.out.seek(SeekFrom::Start(16))?;
                self.out.write_all(&end.to_le_bytes())?;
                self.out.seek(SeekFrom::Start(self.data_at - 8))?;
                self.out.write_all(&(self.data_bytes + 24).to_le_bytes())?;
                self.out.seek(SeekFrom::Start(end))?;
            }
        }
        self.out.flush()?;
        let end = self.out.stream_position()?;
        Ok((self.out, end))
    }

    /// Where AIFF's COMM frame count is.
    fn comm_frames_at(&self) -> u64 {
        // "FORM" size "AIFx" [FVER 12] "COMM" size channels(2) frames(4)
        let fver = if self.format == SampleFormat::F32 { 12 } else { 0 };
        12 + fver + 8 + 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_as_extended_floats() {
        assert_eq!(extended(44_100), [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]);
        assert_eq!(extended(48_000), [0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]);
        assert_eq!(extended(8_000), [0x40, 0x0B, 0xFA, 0, 0, 0, 0, 0, 0, 0]);
    }
}
