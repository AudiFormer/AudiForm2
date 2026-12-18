// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A streaming FLAC writer on the `flacenc` encoder (Apache-2.0): each
//! 4096-frame block is encoded and written as it arrives, and the
//! STREAMINFO (length, frame sizes, MD5) is rewritten at the end. Tags go
//! in a Vorbis comment block.

use std::io::{Seek, SeekFrom, Write};

use flacenc::bitsink::{BitSink, MemSink};
use flacenc::component::{BitRepr, Frame, MetadataBlockData, Stream, StreamInfo};
use flacenc::config;
use flacenc::error::{Verified, Verify};
use flacenc::source::{Context, Fill, FrameBuf};

use super::Tag;

pub const BLOCK_SIZE: usize = 4096;
/// The most channels a FLAC stream holds.
pub const MAX_CHANNELS: usize = 8;

/// The encoder settings for compression level 0 (fastest) to 8 (smallest).
/// Every level is lossless. 0 to 2 use only the fixed predictors (2 adds
/// mid-side stereo); 3 and up add LPC, its order rising to 12.
pub fn level_config(level: u8) -> config::Encoder {
    let mut c = config::Encoder::default();
    c.block_size = BLOCK_SIZE;
    c.multithread = false;
    let level = level.min(8);
    let sc = &mut c.subframe_coding;
    if level <= 2 {
        sc.use_lpc = false;
        sc.fixed.max_order = if level == 0 { 2 } else { 4 };
        c.stereo_coding.use_midside = level == 2;
        c.stereo_coding.use_leftside = level >= 1;
        c.stereo_coding.use_rightside = level >= 1;
    } else {
        sc.use_lpc = true;
        let (order, precision) = match level {
            3 => (6, 12),
            4 => (8, 12),
            5 => (8, 15),
            6 => (10, 15),
            _ => (12, 15),
        };
        sc.qlpc.lpc_order = order;
        sc.qlpc.quant_precision = precision;
        if level == 8 {
            sc.qlpc.window = config::Window::Tukey { alpha: 0.25 };
        }
    }
    c
}

/// A VORBIS_COMMENT block's body.
pub fn vorbis_comment(tags: &[(Tag, String)], vendor: &str) -> Vec<u8> {
    vorbis_comment_with(tags, &[], vendor)
}

/// The same with more `KEY=value` fields after the tags (chapters).
pub fn vorbis_comment_with(tags: &[(Tag, String)], extra: &[String], vendor: &str) -> Vec<u8> {
    let mut v = (vendor.len() as u32).to_le_bytes().to_vec();
    v.extend_from_slice(vendor.as_bytes());
    let mut fields: Vec<String> = tags
        .iter()
        .filter(|(_, s)| !s.is_empty())
        .map(|(t, s)| format!("{}={s}", t.vorbis_name()))
        .collect();
    fields.extend(extra.iter().cloned());
    v.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    for f in fields {
        v.extend_from_slice(&(f.len() as u32).to_le_bytes());
        v.extend_from_slice(f.as_bytes());
    }
    v
}

/// The encoder settings that leave only verbatim (and constant)
/// subframes: never bigger than the samples themselves.
fn verbatim_config() -> config::Encoder {
    let mut c = level_config(0);
    c.subframe_coding.use_fixed = false;
    c.subframe_coding.use_lpc = false;
    c
}

/// The most bytes a frame of `len` frames takes stored verbatim, side
/// channels (one bit more) and headers included.
fn verbatim_bytes(len: usize, channels: usize, bits: usize) -> usize {
    (len * channels * (bits + 1)).div_ceil(8) + channels + 32
}

/// FLAC's CRC-8 (poly 0x07) over a frame header.
fn crc8(bytes: &[u8]) -> u8 {
    let mut c = 0u8;
    for &b in bytes {
        c ^= b;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { (c << 1) ^ 0x07 } else { c << 1 };
        }
    }
    c
}

/// FLAC's CRC-16 (poly 0x8005) over a whole frame.
fn crc16(bytes: &[u8]) -> u16 {
    let mut c = 0u16;
    for &b in bytes {
        c ^= (b as u16) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x8005 } else { c << 1 };
        }
    }
    c
}

/// The frame header's sample-size code for a depth.
fn size_code(bits: usize) -> Option<u8> {
    Some(match bits {
        8 => 1,
        12 => 2,
        16 => 4,
        20 => 5,
        24 => 6,
        32 => 7,
        _ => return None,
    })
}

/// How many low bits every sample of `block` leaves empty (all zero
/// for a 16-bit recording held at 24 bits), keeping at least 8 bits.
fn wasted_bits(block: &[i32], bits: usize) -> usize {
    let or = block.iter().fold(0i32, |a, &v| a | v);
    if or == 0 {
        return 0;
    }
    (or.trailing_zeros() as usize).min(bits.saturating_sub(8))
}

/// `frame`, encoded from samples shifted down by `k`, as a frame of the
/// full depth `bits`: each subframe says it has `k` wasted bits (which
/// flacenc does not write itself), so a decoder shifts them back.
fn with_wasted_bits(frame: &Frame, k: usize, bits: usize) -> Result<Vec<u8>, String> {
    let bad = |_| "FLAC frame".to_string();
    let mut head = MemSink::<u8>::new();
    frame.header().write(&mut head).map_err(bad)?;
    let mut h = head.as_slice().to_vec();
    h.pop();
    h[3] = (h[3] & 0xF1) | (size_code(bits).ok_or("FLAC depth")? << 1);
    h.push(crc8(&h));
    let mut out = MemSink::<u8>::new();
    out.write_bytes_aligned(&h).map_err(|_| "FLAC frame".to_string())?;
    let mut ch = 0;
    while let Some(sub) = frame.subframe(ch) {
        let mut one = MemSink::<u8>::new();
        sub.write(&mut one).map_err(bad)?;
        let n = one.len();
        let b = one.as_slice();
        let e = |_| "FLAC frame".to_string();
        // Type bits as they were, the wasted flag on, then k-1 in unary.
        out.write_lsbs(b[0] | 1, 8).map_err(e)?;
        out.write_lsbs(1u64, k).map_err(e)?;
        let mut left = n - 8;
        let mut i = 1;
        while left >= 8 {
            out.write_lsbs(b[i], 8).map_err(e)?;
            left -= 8;
            i += 1;
        }
        if left > 0 {
            out.write_lsbs(b[i] >> (8 - left), left).map_err(e)?;
        }
        ch += 1;
    }
    out.align_to_byte().map_err(|_| "FLAC frame".to_string())?;
    let mut bytes = out.as_slice()[..out.len() / 8].to_vec();
    let c = crc16(&bytes);
    bytes.extend_from_slice(&c.to_be_bytes());
    Ok(bytes)
}

fn ferr<E: std::fmt::Debug>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("FLAC {what}: {e:?}")
}

/// `fLaC`, STREAMINFO and the Vorbis comment, as they stand now. Its
/// length never changes, so the end can write it over the first one.
fn header(info: &StreamInfo, comment: &[u8], frames_written: usize) -> Result<Vec<u8>, String> {
    let mut info = info.clone();
    if frames_written == 0 {
        // Nothing encoded yet: placeholder sizes that are in range.
        info.set_frame_sizes(0, 0).map_err(ferr("header"))?;
        info.set_block_sizes(BLOCK_SIZE, BLOCK_SIZE)
            .map_err(ferr("header"))?;
    }
    let mut s = Stream::with_stream_info(info);
    s.add_metadata_block(MetadataBlockData::new_unknown(4, comment).map_err(ferr("tags"))?);
    let mut sink = MemSink::<u8>::new();
    s.write(&mut sink).map_err(|_| "FLAC header".to_string())?;
    Ok(sink.into_inner())
}

/// Encodes blocks as they arrive.
pub struct FlacWriter<W: Write + Seek> {
    out: W,
    cfg: Verified<config::Encoder>,
    /// For frames the encoder makes bigger than the samples (see
    /// [`FlacWriter::encode_pending`]).
    plain: Verified<config::Encoder>,
    /// `cfg` without mid-side stereo, for frames with wasted bits: a mid
    /// channel can keep one low bit fewer than its left and right.
    no_mid: Verified<config::Encoder>,
    rate: usize,
    /// For shifted-down samples, kept apart from `fb` and `ctx` (which
    /// hold the real ones, for the MD5).
    fb_low: FrameBuf,
    shifted: Vec<i32>,
    min_frame: usize,
    max_frame: usize,
    bits: usize,
    info: StreamInfo,
    comment: Vec<u8>,
    header_len: usize,
    fb: FrameBuf,
    ctx: Context,
    pending: Vec<i32>,
    channels: usize,
    sink: MemSink<u8>,
    frames_written: usize,
}

impl<W: Write + Seek> FlacWriter<W> {
    pub fn new(
        out: W,
        rate: u32,
        channels: usize,
        bits: usize,
        level: u8,
        tags: &[(Tag, String)],
    ) -> Result<FlacWriter<W>, String> {
        Self::with_comments(out, rate, channels, bits, level, tags, &[])
    }

    /// [`FlacWriter::new`] with more Vorbis comment fields (chapters).
    pub fn with_comments(
        mut out: W,
        rate: u32,
        channels: usize,
        bits: usize,
        level: u8,
        tags: &[(Tag, String)],
        extra: &[String],
    ) -> Result<FlacWriter<W>, String> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(format!(
                "FLAC holds 1 to {MAX_CHANNELS} channels, not {channels}. Use WAV for this one."
            ));
        }
        if rate == 0 || rate > 655_350 {
            return Err(format!("FLAC cannot store a {rate} Hz sample rate."));
        }
        let cfg = level_config(level)
            .into_verified()
            .map_err(|(_, e)| format!("FLAC settings: {e}"))?;
        let plain = verbatim_config()
            .into_verified()
            .map_err(|(_, e)| format!("FLAC settings: {e}"))?;
        let mut nm = level_config(level);
        nm.stereo_coding.use_midside = false;
        let no_mid = nm
            .into_verified()
            .map_err(|(_, e)| format!("FLAC settings: {e}"))?;
        let info = StreamInfo::new(rate as usize, channels, bits).map_err(ferr("stream"))?;
        let comment = vorbis_comment_with(tags, extra, "AudiForm 2 (flacenc)");
        let h = header(&info, &comment, 0)?;
        out.write_all(&h).map_err(|e| e.to_string())?;
        Ok(FlacWriter {
            fb: FrameBuf::with_size(channels, BLOCK_SIZE).map_err(ferr("buffer"))?,
            ctx: Context::new(bits, channels),
            out,
            cfg,
            plain,
            no_mid,
            rate: rate as usize,
            fb_low: FrameBuf::with_size(channels, BLOCK_SIZE).map_err(ferr("buffer"))?,
            shifted: Vec::with_capacity(BLOCK_SIZE * channels),
            min_frame: usize::MAX,
            max_frame: 0,
            bits,
            info,
            comment,
            header_len: h.len(),
            pending: Vec::with_capacity(BLOCK_SIZE * channels),
            channels,
            sink: MemSink::new(),
            frames_written: 0,
        })
    }

    /// Interleaved integer samples, in range for the bit depth.
    pub fn write(&mut self, samples: &[i32]) -> Result<(), String> {
        let block = BLOCK_SIZE * self.channels;
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (block - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.pending.len() == block {
                self.encode_pending()?;
            }
        }
        Ok(())
    }

    fn encode_pending(&mut self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        (&mut self.fb, &mut self.ctx)
            .fill_interleaved(&self.pending)
            .map_err(ferr("input"))?;
        let len = self.pending.len() / self.channels;
        let k = wasted_bits(&self.pending, self.bits);
        let n = self.ctx.current_frame_number().unwrap_or(0);
        // Low bits empty in every sample (a 16-bit recording at 24 bits):
        // encode the samples without them, and mark them wasted.
        // Any trouble on this path, and the frame is written as usual.
        let low_frame = (k > 0)
            .then(|| -> Result<(Frame, Vec<u8>), String> {
                self.shifted.clear();
                self.shifted.extend(self.pending.iter().map(|v| v >> k));
                let low = StreamInfo::new(self.rate, self.channels, self.bits - k).map_err(ferr("stream"))?;
                self.fb_low
                    .fill_interleaved(&self.shifted)
                    .map_err(ferr("input"))?;
                let frame = flacenc::encode_fixed_size_frame(&self.no_mid, &self.fb_low, n, &low)
                    .map_err(|e| format!("FLAC encoding failed: {e}"))?;
                let bytes = with_wasted_bits(&frame, k, self.bits)?;
                Ok((frame, bytes))
            })
            .and_then(Result::ok);
        if let Some((frame, bytes)) = low_frame {
            if bytes.len() <= verbatim_bytes(len, self.channels, self.bits) {
                self.pending.clear();
                self.info.update_frame_info(&frame);
                self.min_frame = self.min_frame.min(bytes.len());
                self.max_frame = self.max_frame.max(bytes.len());
                self.out.write_all(&bytes).map_err(|e| e.to_string())?;
                self.frames_written += 1;
                return Ok(());
            }
        }
        self.pending.clear();
        let encode = |cfg: &Verified<config::Encoder>| {
            flacenc::encode_fixed_size_frame(cfg, &self.fb, n, &self.info)
                .map_err(|e| format!("FLAC encoding failed: {e}"))
        };
        let mut frame = encode(&self.cfg)?;
        // flacenc's Rice coder can pick far too small a parameter for loud
        // blocks that do not predict well (noise, distortion, cymbals at
        // 24 bits): its bit counts overflow, and the frame comes out many
        // times bigger than the samples (once 167 MB for 4096 frames),
        // more than some decoders read. Such a frame is stored verbatim.
        if frame.count_bits() / 8 > verbatim_bytes(len, self.channels, self.bits) {
            frame = encode(&self.plain)?;
        }
        self.info.update_frame_info(&frame);
        self.min_frame = self.min_frame.min(frame.count_bits() / 8);
        self.max_frame = self.max_frame.max(frame.count_bits() / 8);
        self.sink.clear();
        frame
            .write(&mut self.sink)
            .map_err(|_| "FLAC frame".to_string())?;
        self.out
            .write_all(self.sink.as_slice())
            .map_err(|e| e.to_string())?;
        self.frames_written += 1;
        Ok(())
    }

    /// Encodes what is left and writes the final STREAMINFO.
    pub fn finish(mut self) -> Result<(W, u64), String> {
        self.encode_pending()?;
        self.info.set_md5_digest(&self.ctx.md5_digest());
        if self.frames_written > 0 {
            self.info
                .set_block_sizes(BLOCK_SIZE, BLOCK_SIZE)
                .map_err(ferr("header"))?;
            self.info
                .set_frame_sizes(self.min_frame, self.max_frame)
                .map_err(ferr("header"))?;
        }
        let end = self.out.stream_position().map_err(|e| e.to_string())?;
        let h = header(&self.info, &self.comment, self.frames_written)?;
        if h.len() != self.header_len {
            return Err("FLAC header changed size".into());
        }
        self.out
            .seek(SeekFrom::Start(0))
            .and_then(|_| self.out.write_all(&h))
            .and_then(|_| self.out.seek(SeekFrom::Start(end)))
            .and_then(|_| self.out.flush())
            .map_err(|e| e.to_string())?;
        Ok((self.out, end))
    }
}
