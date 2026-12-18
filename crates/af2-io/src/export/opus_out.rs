// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Ogg Opus writing (RFC 7845) with the pure-Rust `opus-pure` encoder and
//! muxer (BSD-3-Clause). 20 ms frames at 48 kHz, mono or stereo; the end
//! of the last page is trimmed (RFC 7845 section 4.4) so the file decodes
//! exactly as long as the audio that went in.

use std::io::{Seek, Write};

use opus_pure::{Application, OggOpusWriter, OpusEncoder, OpusHead, OpusTags, MAX_PACKET_BYTES};

use super::Tag;

/// Opus is coded at 48 kHz here (other rates are converted first).
pub const RATE: u32 = 48_000;
/// One Opus frame: 20 ms.
pub const FRAME: usize = 960;
/// Stereo at most (more channels fold to stereo, as for MP3).
pub const MAX_CHANNELS: usize = 2;
/// Bitrates offered, kbps.
pub const KBPS: [u32; 8] = [64, 96, 128, 160, 192, 256, 320, 510];

/// The bitrate to use for `kbps` (clamped to what Opus allows).
pub fn bitrate_bps(kbps: u32) -> i32 {
    (kbps.clamp(6, 510) * 1000) as i32
}

pub struct OpusWriter<W: Write + Seek> {
    w: Option<OggOpusWriter<CountingWriter<W>>>,
    enc: OpusEncoder,
    channels: usize,
    pending: Vec<f32>,
    packet: Vec<u8>,
    /// The last packet, held back: the final one carries the end-trim.
    held: Option<Vec<u8>>,
    /// Real frames pushed.
    frames: u64,
    /// Opus frames encoded so far.
    encoded: u64,
    pre_skip: u64,
}

/// Counts the bytes written, for the report.
pub struct CountingWriter<W: Write> {
    inner: W,
    n: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let k = self.inner.write(b)?;
        self.n += k as u64;
        Ok(k)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn oerr(e: opus_pure::Error) -> String {
    format!("Opus encoding failed: {e}")
}

impl<W: Write + Seek> OpusWriter<W> {
    pub fn new(out: W, channels: usize, kbps: u32, tags: &[(Tag, String)]) -> Result<Self, String> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(format!("Opus here holds 1 or 2 channels, not {channels}."));
        }
        let mut enc = OpusEncoder::new(RATE as i32, channels, Application::Audio).map_err(oerr)?;
        enc.bitrate_bps = bitrate_bps(kbps);
        let head = OpusHead::for_encoder(&enc, RATE);
        let pre_skip = head.pre_skip as u64;
        let mut ot = OpusTags::new();
        let _ = ot.push("ENCODER", "AudiForm 2 (opus-pure)");
        for (t, v) in tags {
            if !v.is_empty() && *t != Tag::Software {
                let _ = ot.push(t.vorbis_name(), v);
            }
        }
        let w = OggOpusWriter::with_tags(CountingWriter { inner: out, n: 0 }, head, ot).map_err(oerr)?;
        Ok(OpusWriter {
            w: Some(w),
            enc,
            channels,
            pending: Vec::with_capacity(FRAME * channels),
            packet: vec![0u8; MAX_PACKET_BYTES],
            held: None,
            frames: 0,
            encoded: 0,
            pre_skip,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    fn encode_block(&mut self) -> Result<(), String> {
        let n = self.enc.encode(&self.pending, FRAME, &mut self.packet).map_err(oerr)?;
        self.pending.clear();
        self.encoded += 1;
        let pkt = self.packet[..n].to_vec();
        if let Some(prev) = self.held.replace(pkt) {
            self.w.as_mut().unwrap().write_packet(&prev).map_err(oerr)?;
        }
        Ok(())
    }

    /// Interleaved float samples at 48 kHz.
    pub fn write(&mut self, s: &[f32]) -> Result<(), String> {
        self.frames += (s.len() / self.channels) as u64;
        let block = FRAME * self.channels;
        let mut rest = s;
        while !rest.is_empty() {
            let take = (block - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.pending.len() == block {
                self.encode_block()?;
            }
        }
        Ok(())
    }

    /// Codes the rest (and the encoder's delay) and ends the stream.
    pub fn finish(mut self) -> Result<(W, u64), String> {
        // Enough frames to carry the pre-skip and every real sample.
        let need = (self.frames + self.pre_skip).div_ceil(FRAME as u64);
        let block = FRAME * self.channels;
        while self.encoded < need.max(1) {
            self.pending.resize(block, 0.0);
            self.encode_block()?;
        }
        let mut w = self.w.take().unwrap();
        if let Some(last) = self.held.take() {
            let final_granule = self.pre_skip + self.frames;
            let dur = final_granule.saturating_sub(w.granule() as u64);
            w.write_packet_with_duration(&last, dur as u32).map_err(oerr)?;
        }
        let mut c = w.finish().map_err(oerr)?;
        c.flush().map_err(|e| e.to_string())?;
        Ok((c.inner, c.n))
    }
}
