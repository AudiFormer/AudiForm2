// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! MPEG-4 audio files (`.m4a`): a small MP4 muxer of our own, with two
//! codecs in it:
//! - ALAC (Apple Lossless), encoded here: the adaptive-predictor and
//!   adaptive-Golomb bitstream that ALAC decoders read, written from the
//!   format's published description (Apple released ALAC under the
//!   Apache-2.0 licence; no code is taken from it).
//! - AAC-LC, encoded by `rusty_aac` (Apache-2.0, pure Rust). The encoder's
//!   delay and padding go in an edit list, so players that honour it play
//!   exactly the audio that went in.
//!
//! The muxer writes `ftyp`, then `mdat` as the audio arrives, then `moov`
//! (one track, every sample in one chunk) at the end.

use std::io::{Seek, SeekFrom, Write};

use super::Tag;

// ------------------------------------------------------------ bits

/// MSB-first bit writer.
struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn new() -> Bits {
        Bits { out: Vec::new(), acc: 0, n: 0 }
    }

    /// The low `n` bits of `v` (n <= 32).
    fn put(&mut self, v: u32, n: u32) {
        if n == 0 {
            return;
        }
        let v = if n == 32 { v as u64 } else { (v & ((1u32 << n) - 1)) as u64 };
        self.acc = (self.acc << n) | v;
        self.n += n;
        while self.n >= 8 {
            self.n -= 8;
            self.out.push((self.acc >> self.n) as u8);
        }
        self.acc &= (1u64 << self.n) - 1;
    }

    fn ones(&mut self, mut k: u32) {
        while k > 0 {
            let t = k.min(32);
            self.put(u32::MAX, t);
            k -= t;
        }
    }

    fn bit_len(&self) -> usize {
        self.out.len() * 8 + self.n as usize
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            let pad = 8 - self.n;
            self.put(0, pad);
        }
        self.out
    }
}

// ------------------------------------------------------------ ALAC

/// Samples per ALAC frame.
pub const ALAC_FRAME: usize = 4096;
/// Stereo at most (more channels fold to stereo).
pub const MAX_CHANNELS: usize = 2;
const PB: u32 = 40;
const MB: u32 = 10;
const KB: u32 = 14;
/// The predictor's quantisation shift.
const DEN_SHIFT: u32 = 9;

fn lg3a(v: u32) -> u32 {
    31 - ((v >> 9) + 3).leading_zeros()
}

/// Sign-extends the low `bits` bits.
fn clip(v: i32, bits: u32) -> i32 {
    let s = 32 - bits;
    (v << s) >> s
}

fn zigzag(r: i32) -> u32 {
    ((r << 1) ^ (r >> 31)) as u32
}

/// ALAC's Golomb-Rice code: `v` with parameter `k`, escaping to `esc`
/// plain bits when the quotient passes 8.
fn rice(b: &mut Bits, v: u32, k: u32, esc: u32) {
    let m = if k >= 1 { (1u32 << k) - 1 } else { 0 };
    let q = if m == 0 { u32::MAX } else { v / m };
    if k == 0 || q > 8 {
        b.ones(9);
        b.put(v, esc);
        return;
    }
    if k == 1 {
        b.ones(v);
        b.put(0, 1);
        return;
    }
    let r = v - q * m;
    b.ones(q);
    b.put(0, 1);
    if r == 0 {
        b.put(0, k - 1);
    } else {
        b.put(r + 1, k);
    }
}

/// The adaptive Golomb coding of `res` (as ALAC decoders read it).
fn code_residuals(b: &mut Bits, res: &[i32], pred_bits: u32) {
    let mut mb = MB;
    let mut toggle = 0u32;
    let mut i = 0;
    let n = res.len();
    while i < n {
        let val = zigzag(res[i]);
        let k = lg3a(mb).min(KB);
        rice(b, val - toggle, k, pred_bits);
        if val > 0xffff {
            mb = 0xffff;
        } else {
            mb -= (PB * mb) >> 9;
            mb += PB * val;
        }
        toggle = 0;
        i += 1;
        if mb < 128 && i < n {
            let k = (mb.leading_zeros() - 24 + ((mb + 16) >> 6)).min(KB);
            let mut zeros = 0usize;
            while i + zeros < n && res[i + zeros] == 0 && zeros < 0xffff {
                zeros += 1;
            }
            rice(b, zeros as u32, k, 16);
            if zeros < 0xffff {
                toggle = 1;
            }
            mb = 0;
            i += zeros;
        }
    }
}

/// LPC coefficients (order `p`, predicting x[i] from x[i-1..]) by
/// autocorrelation and Levinson-Durbin, scaled by 2^DEN_SHIFT.
fn lpc(x: &[i32], p: usize) -> Vec<i32> {
    let n = x.len();
    if n <= p + 1 {
        return vec![0; p];
    }
    // A Welch window keeps the estimate stable.
    let w: Vec<f64> = (0..n)
        .map(|i| {
            let t = (2.0 * i as f64 / (n - 1) as f64) - 1.0;
            x[i] as f64 * (1.0 - t * t)
        })
        .collect();
    let mut r = vec![0.0f64; p + 1];
    for (lag, rv) in r.iter_mut().enumerate() {
        *rv = (lag..n).map(|i| w[i] * w[i - lag]).sum();
    }
    if r[0] <= 0.0 {
        return vec![0; p];
    }
    r[0] *= 1.0 + 1e-9;
    let mut a = vec![0.0f64; p + 1];
    let mut e = r[0];
    for i in 1..=p {
        let mut acc = r[i];
        for j in 1..i {
            acc -= a[j] * r[i - j];
        }
        let k = acc / e;
        let prev = a.clone();
        a[i] = k;
        for j in 1..i {
            a[j] = prev[j] - k * prev[i - j];
        }
        e *= 1.0 - k * k;
        if e <= 0.0 {
            break;
        }
    }
    (1..=p)
        .map(|j| (a[j] * (1 << DEN_SHIFT) as f64).round().clamp(-32768.0, 32767.0) as i32)
        .collect()
}

/// Residuals of `x` through ALAC's adaptive predictor starting from
/// `coefs` (the same sums and sign-sign updates a decoder runs).
fn predict(x: &[i32], coefs: &[i32], pred_bits: u32) -> Vec<i32> {
    let order = coefs.len();
    let n = x.len();
    let mut out = vec![0i32; n];
    if order == 0 {
        out.copy_from_slice(x);
        return out;
    }
    let mut c = coefs.to_vec();
    out[0] = x[0];
    for i in 1..(1 + order).min(n) {
        out[i] = clip(x[i].wrapping_sub(x[i - 1]), pred_bits);
    }
    let shift = DEN_SHIFT;
    for i in 1 + order..n {
        let past0 = x[i - order - 1];
        let mut sum = 0i32;
        for (j, &s) in x[i - order..i].iter().enumerate() {
            // coefficient order-1-j multiplies x[i-order+j]
            sum = sum.wrapping_add(c[order - 1 - j].wrapping_mul(s.wrapping_sub(past0)));
        }
        let val = (sum.wrapping_add((1 << shift) >> 1)) >> shift;
        let r = clip(x[i].wrapping_sub(past0).wrapping_sub(val), pred_bits);
        out[i] = r;
        let mut res = r;
        if res != 0 {
            for j in 0..order {
                // The decoder walks the coefficients from the last, paired
                // with the samples from the oldest.
                let coef = &mut c[order - 1 - j];
                let v = past0.wrapping_sub(x[i - order + j]);
                let sign = v.signum();
                if res > 0 {
                    *coef -= sign;
                    res -= (1 + j as i32) * ((sign * v) >> shift);
                    if res <= 0 {
                        break;
                    }
                } else {
                    *coef += sign;
                    res -= (1 + j as i32) * ((-sign * v) >> shift);
                    if res >= 0 {
                        break;
                    }
                }
            }
        }
    }
    out
}

/// One channel's residuals with the cheaper of two predictor orders.
fn best_channel(x: &[i32], pred_bits: u32) -> (Vec<i32>, Vec<i32>, usize) {
    let mut best: Option<(Vec<i32>, Vec<i32>, usize)> = None;
    for order in [4usize, 8] {
        let coefs = lpc(x, order);
        let res = predict(x, &coefs, pred_bits);
        let mut b = Bits::new();
        code_residuals(&mut b, &res, pred_bits);
        let len = b.bit_len();
        if best.as_ref().is_none_or(|bb| len < bb.2) {
            best = Some((coefs, res, len));
        }
    }
    best.unwrap()
}

/// Encodes one ALAC frame (one element, mono or stereo).
pub fn alac_frame(full_chans: &[Vec<i32>], bits: u32, full: bool) -> Vec<u8> {
    let n = full_chans[0].len();
    let cpe = full_chans.len() == 2;
    // Past 16 bits, the low byte of each sample goes as it is (it is
    // mostly noise) and only the rest is predicted, as ALAC allows.
    let byte_shift: u32 = if bits > 16 { 1 } else { 0 };
    let shift = 8 * byte_shift;
    let chans: Vec<Vec<i32>> = full_chans.iter().map(|c| c.iter().map(|v| v >> shift).collect()).collect();
    let chans = &chans[..];
    let pred_bits = bits - shift + cpe as u32;
    // Stereo: the cheapest of plain, left-side and mid-side (by the sum of
    // first differences), as the decoder's (weight, shift) undoes them.
    let (u, v, mix_shift, weight): (Vec<i32>, Vec<i32>, u32, i32) = if cpe {
        let (l, r) = (&chans[0], &chans[1]);
        let side: Vec<i32> = l.iter().zip(r).map(|(a, b)| a - b).collect();
        let mid: Vec<i32> = r.iter().zip(&side).map(|(b, s)| b + (s >> 1)).collect();
        let cost = |a: &[i32]| a.windows(2).map(|w| (w[1] as i64 - w[0] as i64).abs()).sum::<i64>();
        let plain = cost(l) + cost(r);
        let ls = cost(l) + cost(&side);
        let ms = cost(&mid) + cost(&side);
        if ms <= ls && ms <= plain {
            (mid, side, 1, 1)
        } else if ls <= plain {
            (l.clone(), side, 0, 1)
        } else {
            (l.clone(), r.clone(), 0, 0)
        }
    } else {
        (chans[0].clone(), Vec::new(), 0, 0)
    };
    let head = |b: &mut Bits, uncompressed: bool| {
        b.put(if cpe { 1 } else { 0 }, 3); // element tag: SCE or CPE
        b.put(0, 4); // instance
        b.put(0, 12);
        b.put(!full as u32, 1);
        b.put(if uncompressed { 0 } else { byte_shift }, 2);
        b.put(uncompressed as u32, 1);
        if !full {
            b.put(n as u32, 32);
        }
    };
    let mut b = Bits::new();
    head(&mut b, false);
    b.put(mix_shift, 8);
    b.put(weight as u32, 8);
    let e0 = best_channel(&u, pred_bits);
    let e1 = if cpe { Some(best_channel(&v, pred_bits)) } else { None };
    for e in std::iter::once(&e0).chain(e1.iter()) {
        b.put(0, 4); // mode
        b.put(DEN_SHIFT, 4);
        b.put(4, 3); // pb factor: 4/4 of pb
        b.put(e.0.len() as u32, 5);
        for &c in &e.0 {
            b.put(c as u32, 16);
        }
    }
    if shift > 0 {
        // The low bits, interleaved for a pair.
        for i in 0..n {
            for c in full_chans {
                b.put((c[i] & ((1 << shift) - 1)) as u32, shift);
            }
        }
    }
    for e in std::iter::once(&e0).chain(e1.iter()) {
        code_residuals(&mut b, &e.1, pred_bits);
    }
    b.put(7, 3); // END
    let compressed = b.bit_len();
    let raw = 32 + 3 + 4 + 16 + (n * chans.len()) as usize * bits as usize + 3;
    if compressed <= raw {
        return b.finish();
    }
    let mut b = Bits::new();
    head(&mut b, true);
    for i in 0..n {
        for c in full_chans {
            b.put(c[i] as u32, bits);
        }
    }
    b.put(7, 3);
    b.finish()
}

/// The 24-byte ALAC "magic cookie".
fn alac_cookie(rate: u32, channels: usize, bits: u32, max_frame: u32, avg_bps: u32) -> Vec<u8> {
    let mut c = Vec::with_capacity(24);
    c.extend_from_slice(&(ALAC_FRAME as u32).to_be_bytes());
    c.push(0); // compatible version
    c.push(bits as u8);
    c.push(PB as u8);
    c.push(MB as u8);
    c.push(KB as u8);
    c.push(channels as u8);
    c.extend_from_slice(&255u16.to_be_bytes()); // max run
    c.extend_from_slice(&max_frame.to_be_bytes());
    c.extend_from_slice(&avg_bps.to_be_bytes());
    c.extend_from_slice(&rate.to_be_bytes());
    c
}

// ------------------------------------------------------------ AAC

/// AAC bitrates offered, kbps.
pub const AAC_KBPS: [u32; 7] = [96, 128, 160, 192, 256, 320, 384];
/// AAC-LC here holds up to 6 channels; more fold to stereo.
pub const AAC_MAX_CHANNELS: usize = 6;
/// The AAC frame.
pub const AAC_FRAME: usize = 1024;

/// The nearest rate AAC holds.
pub fn aac_rate(r: u32) -> u32 {
    let ok = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000];
    if ok.contains(&r) {
        return r;
    }
    *ok.iter().min_by_key(|&&x| (x as i64 - r as i64).abs()).unwrap()
}

// ------------------------------------------------------------ muxer

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 8);
    v.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = vec![version, (flags >> 16) as u8, (flags >> 8) as u8, flags as u8];
    b.extend_from_slice(body);
    boxed(kind, &b)
}

const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

/// An MPEG-4 descriptor (tag, length in one byte; ours are all short).
fn desc(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    let n = body.len();
    // Four-byte length form, as most muxers write it.
    v.extend_from_slice(&[
        0x80 | ((n >> 21) & 0x7f) as u8,
        0x80 | ((n >> 14) & 0x7f) as u8,
        0x80 | ((n >> 7) & 0x7f) as u8,
        (n & 0x7f) as u8,
    ]);
    v.extend_from_slice(body);
    v
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    Alac,
    Aac,
}

/// What goes in the sample description, known at the end.
struct Track {
    codec: Codec,
    rate: u32,
    channels: usize,
    bits: u32,
    /// Sizes of the samples (frames of the codec), in order.
    sizes: Vec<u32>,
    /// Duration of each sample in the track's timescale (the rate).
    durations: Vec<u32>,
    /// AAC: the delay to skip, and the real length.
    priming: u32,
    frames: u64,
    kbps: u32,
}

/// Streams codec frames into `mdat` and writes `moov` at the end.
struct Mux<W: Write + Seek> {
    out: W,
    mdat_at: u64,
    data_at: u64,
    track: Track,
}

impl<W: Write + Seek> Mux<W> {
    fn new(mut out: W, track: Track) -> std::io::Result<Self> {
        let mut ftyp = Vec::new();
        ftyp.extend_from_slice(b"M4A ");
        ftyp.extend_from_slice(&0u32.to_be_bytes());
        for b in [b"M4A ", b"mp42", b"isom"] {
            ftyp.extend_from_slice(b);
        }
        out.write_all(&boxed(b"ftyp", &ftyp))?;
        let mdat_at = out.stream_position()?;
        // 64-bit size, patched at the end.
        out.write_all(&1u32.to_be_bytes())?;
        out.write_all(b"mdat")?;
        out.write_all(&0u64.to_be_bytes())?;
        let data_at = out.stream_position()?;
        Ok(Mux { out, mdat_at, data_at, track })
    }

    fn sample(&mut self, data: &[u8], duration: u32) -> std::io::Result<()> {
        self.out.write_all(data)?;
        self.track.sizes.push(data.len() as u32);
        self.track.durations.push(duration);
        Ok(())
    }

    fn stsd(&self) -> Vec<u8> {
        let t = &self.track;
        let mut e = vec![0u8; 6];
        e.extend_from_slice(&1u16.to_be_bytes()); // data reference index
        e.extend_from_slice(&[0u8; 8]);
        e.extend_from_slice(&(t.channels as u16).to_be_bytes());
        e.extend_from_slice(&(if t.codec == Codec::Alac { t.bits as u16 } else { 16 }).to_be_bytes());
        e.extend_from_slice(&[0u8; 4]);
        e.extend_from_slice(&((t.rate.min(65535)) << 16).to_be_bytes());
        let entry = match t.codec {
            Codec::Alac => {
                let max = t.sizes.iter().copied().max().unwrap_or(0);
                let secs = t.frames as f64 / t.rate.max(1) as f64;
                let total: u64 = t.sizes.iter().map(|&s| s as u64).sum();
                let avg = if secs > 0.0 { (total as f64 * 8.0 / secs) as u32 } else { 0 };
                e.extend_from_slice(&full(b"alac", 0, 0, &alac_cookie(t.rate, t.channels, t.bits, max, avg)));
                boxed(b"alac", &e)
            }
            Codec::Aac => {
                let asc = rusty_aac::audio_specific_config_bytes(t.rate, t.channels as u16);
                let max = t.sizes.iter().copied().max().unwrap_or(0);
                let mut dc = vec![0x40, 0x15];
                dc.extend_from_slice(&(max.min(0xff_ffff)).to_be_bytes()[1..]);
                dc.extend_from_slice(&(t.kbps * 1000).to_be_bytes());
                dc.extend_from_slice(&(t.kbps * 1000).to_be_bytes());
                dc.extend_from_slice(&desc(5, &asc));
                let mut es = vec![0, 0, 0]; // ES id, flags
                es.extend_from_slice(&desc(4, &dc));
                es.extend_from_slice(&desc(6, &[2]));
                e.extend_from_slice(&full(b"esds", 0, 0, &desc(3, &es)));
                boxed(b"mp4a", &e)
            }
        };
        let mut b = 1u32.to_be_bytes().to_vec();
        b.extend_from_slice(&entry);
        full(b"stsd", 0, 0, &b)
    }

    fn finish(mut self, tags: &[(Tag, String)]) -> std::io::Result<(W, u64)> {
        let end_data = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(self.mdat_at + 8))?;
        self.out.write_all(&(end_data - self.mdat_at).to_be_bytes())?;
        self.out.seek(SeekFrom::Start(end_data))?;
        let t = &self.track;
        let media: u64 = t.durations.iter().map(|&d| d as u64).sum();
        let shown = t.frames;
        let u32c = |v: u64| v.min(u32::MAX as u64) as u32;

        // Sample tables: durations run-length coded, one chunk.
        let mut stts_runs: Vec<(u32, u32)> = Vec::new();
        for &d in &t.durations {
            match stts_runs.last_mut() {
                Some((n, dd)) if *dd == d => *n += 1,
                _ => stts_runs.push((1, d)),
            }
        }
        let mut stts = (stts_runs.len() as u32).to_be_bytes().to_vec();
        for (n, d) in &stts_runs {
            stts.extend_from_slice(&n.to_be_bytes());
            stts.extend_from_slice(&d.to_be_bytes());
        }
        let count = t.sizes.len() as u32;
        let mut stsc = Vec::new();
        if count > 0 {
            stsc.extend_from_slice(&1u32.to_be_bytes());
            stsc.extend_from_slice(&1u32.to_be_bytes());
            stsc.extend_from_slice(&count.to_be_bytes());
            stsc.extend_from_slice(&1u32.to_be_bytes());
        } else {
            stsc.extend_from_slice(&0u32.to_be_bytes());
        }
        let mut stsz = 0u32.to_be_bytes().to_vec();
        stsz.extend_from_slice(&count.to_be_bytes());
        for s in &t.sizes {
            stsz.extend_from_slice(&s.to_be_bytes());
        }
        let co = if self.data_at > u32::MAX as u64 {
            let mut c = (count.min(1)).to_be_bytes().to_vec();
            if count > 0 {
                c.extend_from_slice(&self.data_at.to_be_bytes());
            }
            full(b"co64", 0, 0, &c)
        } else {
            let mut c = (count.min(1)).to_be_bytes().to_vec();
            if count > 0 {
                c.extend_from_slice(&(self.data_at as u32).to_be_bytes());
            }
            full(b"stco", 0, 0, &c)
        };
        let stbl = boxed(
            b"stbl",
            &[
                self.stsd(),
                full(b"stts", 0, 0, &stts),
                full(b"stsc", 0, 0, &stsc),
                full(b"stsz", 0, 0, &stsz),
                co,
            ]
            .concat(),
        );
        let dref = full(b"dref", 0, 0, &[&1u32.to_be_bytes()[..], &full(b"url ", 0, 1, &[])].concat());
        let minf = boxed(
            b"minf",
            &[full(b"smhd", 0, 0, &[0u8; 4]), boxed(b"dinf", &dref), stbl].concat(),
        );
        let mut hdlr = vec![0u8; 4];
        hdlr.extend_from_slice(b"soun");
        hdlr.extend_from_slice(&[0u8; 12]);
        hdlr.extend_from_slice(b"SoundHandler\0");
        let mut mdhd = Vec::new();
        mdhd.extend_from_slice(&[0u8; 8]);
        mdhd.extend_from_slice(&t.rate.to_be_bytes());
        mdhd.extend_from_slice(&u32c(media).to_be_bytes());
        mdhd.extend_from_slice(&0x55C4u16.to_be_bytes()); // "und"
        mdhd.extend_from_slice(&[0u8; 2]);
        let mdia = boxed(
            b"mdia",
            &[full(b"mdhd", 0, 0, &mdhd), full(b"hdlr", 0, 0, &hdlr), minf].concat(),
        );
        let mut tkhd = Vec::new();
        tkhd.extend_from_slice(&[0u8; 8]);
        tkhd.extend_from_slice(&1u32.to_be_bytes());
        tkhd.extend_from_slice(&[0u8; 4]);
        tkhd.extend_from_slice(&u32c(shown).to_be_bytes());
        tkhd.extend_from_slice(&[0u8; 8]);
        tkhd.extend_from_slice(&[0u8; 2]); // layer
        tkhd.extend_from_slice(&[0, 1]); // alternate group
        tkhd.extend_from_slice(&0x0100u16.to_be_bytes());
        tkhd.extend_from_slice(&[0u8; 2]);
        for m in MATRIX {
            tkhd.extend_from_slice(&m.to_be_bytes());
        }
        tkhd.extend_from_slice(&[0u8; 8]);
        // The edit list: skip the encoder's delay, play the real length.
        let mut elst = 1u32.to_be_bytes().to_vec();
        elst.extend_from_slice(&u32c(shown).to_be_bytes());
        elst.extend_from_slice(&t.priming.to_be_bytes());
        elst.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        let edts = boxed(b"edts", &full(b"elst", 0, 0, &elst));
        let trak = boxed(b"trak", &[full(b"tkhd", 0, 7, &tkhd), edts, mdia].concat());
        let mut mvhd = Vec::new();
        mvhd.extend_from_slice(&[0u8; 8]);
        mvhd.extend_from_slice(&t.rate.to_be_bytes());
        mvhd.extend_from_slice(&u32c(shown).to_be_bytes());
        mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        mvhd.extend_from_slice(&0x0100u16.to_be_bytes());
        mvhd.extend_from_slice(&[0u8; 10]);
        for m in MATRIX {
            mvhd.extend_from_slice(&m.to_be_bytes());
        }
        mvhd.extend_from_slice(&[0u8; 24]);
        mvhd.extend_from_slice(&2u32.to_be_bytes());
        let mut moov = [full(b"mvhd", 0, 0, &mvhd), trak].concat();
        if let Some(u) = udta(tags) {
            moov.extend_from_slice(&u);
        }
        self.out.write_all(&boxed(b"moov", &moov))?;
        self.out.flush()?;
        let end = self.out.stream_position()?;
        Ok((self.out, end))
    }
}

/// iTunes-style tags (`udta/meta/ilst`).
fn udta(tags: &[(Tag, String)]) -> Option<Vec<u8>> {
    let mut items = Vec::new();
    for (t, v) in tags {
        if v.is_empty() {
            continue;
        }
        let key: &[u8; 4] = match t {
            Tag::Title => b"\xa9nam",
            Tag::Artist => b"\xa9ART",
            Tag::Album => b"\xa9alb",
            Tag::Comment => b"\xa9cmt",
            Tag::Date => b"\xa9day",
            Tag::Genre => b"\xa9gen",
            Tag::Copyright => b"cprt",
            Tag::Software => b"\xa9too",
            Tag::Track => continue,
        };
        let mut data = 1u32.to_be_bytes().to_vec(); // UTF-8
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(v.as_bytes());
        items.extend_from_slice(&boxed(key, &boxed(b"data", &data)));
    }
    if items.is_empty() {
        return None;
    }
    let mut hdlr = vec![0u8; 4];
    hdlr.extend_from_slice(b"mdir");
    hdlr.extend_from_slice(b"appl");
    hdlr.extend_from_slice(&[0u8; 9]);
    let meta = full(b"meta", 0, 0, &[full(b"hdlr", 0, 0, &hdlr), boxed(b"ilst", &items)].concat());
    Some(boxed(b"udta", &meta))
}

// ------------------------------------------------------------ writers

/// Writes an `.m4a` with ALAC or AAC, block by block.
pub struct M4aWriter<W: Write + Seek> {
    mux: Mux<W>,
    codec: Codec,
    channels: usize,
    bits: u32,
    /// ALAC: integer samples waiting for a whole frame, per channel.
    pend: Vec<Vec<i32>>,
    aac: Option<rusty_aac::AacEncoder>,
    tags: Vec<(Tag, String)>,
}

fn aerr(e: rusty_aac::Error) -> String {
    format!("AAC encoding failed: {e}")
}

impl<W: Write + Seek> M4aWriter<W> {
    pub fn alac(out: W, rate: u32, channels: usize, bits: u32, tags: &[(Tag, String)]) -> Result<Self, String> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(format!("ALAC here holds 1 or 2 channels, not {channels}."));
        }
        Self::new(out, Codec::Alac, rate, channels, bits, 0, tags)
    }

    pub fn aac(out: W, rate: u32, channels: usize, kbps: u32, tags: &[(Tag, String)]) -> Result<Self, String> {
        if channels == 0 || channels > AAC_MAX_CHANNELS {
            return Err(format!("AAC holds 1 to {AAC_MAX_CHANNELS} channels, not {channels}."));
        }
        Self::new(out, Codec::Aac, rate, channels, 16, kbps, tags)
    }

    fn new(out: W, codec: Codec, rate: u32, channels: usize, bits: u32, kbps: u32, tags: &[(Tag, String)]) -> Result<Self, String> {
        let aac = (codec == Codec::Aac).then(|| {
            let mut e = rusty_aac::AacEncoder::new(rusty_aac::AacEncoderConfig {
                bitrate_bps: kbps * 1000,
                ..Default::default()
            });
            e.set_streaming(true);
            e
        });
        let track = Track {
            codec,
            rate,
            channels,
            bits,
            sizes: Vec::new(),
            durations: Vec::new(),
            priming: if codec == Codec::Aac { AAC_FRAME as u32 } else { 0 },
            frames: 0,
            kbps,
        };
        let mux = Mux::new(out, track).map_err(|e| e.to_string())?;
        Ok(M4aWriter {
            mux,
            codec,
            channels,
            bits,
            pend: vec![Vec::new(); channels],
            aac,
            tags: tags.to_vec(),
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    fn flush_alac(&mut self, last: bool) -> Result<(), String> {
        while self.pend[0].len() >= ALAC_FRAME || (last && !self.pend[0].is_empty()) {
            let n = self.pend[0].len().min(ALAC_FRAME);
            let block: Vec<Vec<i32>> = self.pend.iter_mut().map(|c| c.drain(..n).collect()).collect();
            let f = alac_frame(&block, self.bits, n == ALAC_FRAME);
            self.mux.sample(&f, n as u32).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn drain_aac(&mut self) -> Result<(), String> {
        loop {
            match self.aac.as_mut().unwrap().next_packet() {
                Ok(p) => self.mux.sample(&p.data, p.duration).map_err(|e| e.to_string())?,
                Err(rusty_aac::Error::Again) | Err(rusty_aac::Error::Eof) => return Ok(()),
                Err(e) => return Err(aerr(e)),
            }
        }
    }

    /// ALAC: interleaved integers at the depth.
    pub fn write_int(&mut self, s: &[i32]) -> Result<(), String> {
        let ch = self.channels;
        self.mux.track.frames += (s.len() / ch) as u64;
        for (i, &v) in s.iter().enumerate() {
            self.pend[i % ch].push(v);
        }
        self.flush_alac(false)
    }

    /// AAC: interleaved floats.
    pub fn write_float(&mut self, s: &[f32]) -> Result<(), String> {
        let ch = self.channels;
        self.mux.track.frames += (s.len() / ch) as u64;
        let rate = self.mux.track.rate;
        self.aac.as_mut().unwrap().push_pcm(s, ch as u16, rate).map_err(aerr)?;
        self.drain_aac()
    }

    pub fn finish(mut self) -> Result<(W, u64), String> {
        match self.codec {
            Codec::Alac => self.flush_alac(true)?,
            Codec::Aac => {
                self.aac.as_mut().unwrap().finish();
                self.drain_aac()?;
            }
        }
        let tags = std::mem::take(&mut self.tags);
        self.mux.finish(&tags).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rice_codes_as_alac_reads_them() {
        // k = 3: m = 7. 10 = 1*7 + 3 -> "10" then r+1 = 4 in 3 bits.
        let mut b = Bits::new();
        rice(&mut b, 10, 3, 16);
        assert_eq!(b.bit_len(), 2 + 3);
        // A zero remainder takes k-1 bits.
        let mut b = Bits::new();
        rice(&mut b, 7, 3, 16);
        assert_eq!(b.bit_len(), 2 + 2);
        // Past a quotient of 8: nine ones and the value in full.
        let mut b = Bits::new();
        rice(&mut b, 1000, 3, 16);
        assert_eq!(b.bit_len(), 9 + 16);
    }
}
