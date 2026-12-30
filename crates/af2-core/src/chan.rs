// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! One channel of an [`AudioBuffer`](crate::AudioBuffer): plain `f32`
//! samples, or the same samples held compactly.
//!
//! A long file that is 16- or 24-bit, or has stretches of digital
//! silence, takes far less memory packed: 16-bit samples as `i16`, 24-bit
//! as three bytes, and runs of exact zeros not at all. Packing is exact:
//! a sample is only packed in a form that gives back the very same `f32`
//! (checked sample by sample), so nothing ever plays or saves
//! differently.
//!
//! Code that wants a slice gets one: a packed channel is unpacked to
//! `f32` on first use and kept (so a packed channel never costs more than
//! a plain one plus its packed copy). Code that only reads, like the mix,
//! uses [`Chan::read`], which unpacks just the frames asked for and keeps
//! nothing. Changing a packed channel makes it plain.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, OnceLock};

/// How many packed channels were unpacked for a slice (for tests and
/// diagnostics: playing and drawing should not need to).
pub static UNPACKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Frames per block; a block is silent, or one sample form.
pub const BLOCK: usize = 4096;

#[derive(Clone)]
enum Block {
    Zero,
    I16(Box<[i16]>),
    I24(Box<[u8]>),
    F32(Box<[f32]>),
}

/// A channel packed in blocks of [`BLOCK`] frames.
pub struct Packed {
    len: usize,
    blocks: Vec<Block>,
    /// The `f32` samples, once someone needed a slice.
    plain: OnceLock<Vec<f32>>,
}

const I16_SCALE: f32 = 32768.0;
const I24_SCALE: f32 = 8_388_608.0;

fn pack_block(x: &[f32]) -> Block {
    // Exact zeros only: -0.0 is not the same bits, so it stays.
    if x.iter().all(|v| v.to_bits() == 0) {
        return Block::Zero;
    }
    let as_i16 = |v: f32| -> Option<i16> {
        let s = v * I16_SCALE;
        if !(-32768.0..=32767.0).contains(&s) || s.fract() != 0.0 {
            return None;
        }
        let q = s as i16;
        ((q as f32 / I16_SCALE).to_bits() == v.to_bits()).then_some(q)
    };
    if let Some(v) = x.iter().map(|&v| as_i16(v)).collect::<Option<Vec<i16>>>() {
        return Block::I16(v.into_boxed_slice());
    }
    let as_i24 = |v: f32| -> Option<i32> {
        let s = v * I24_SCALE;
        if !(-8_388_608.0..=8_388_607.0).contains(&s) || s.fract() != 0.0 {
            return None;
        }
        let q = s as i32;
        ((q as f32 / I24_SCALE).to_bits() == v.to_bits()).then_some(q)
    };
    if let Some(v) = x.iter().map(|&v| as_i24(v)).collect::<Option<Vec<i32>>>() {
        let mut b = Vec::with_capacity(v.len() * 3);
        for q in v {
            b.extend_from_slice(&q.to_le_bytes()[..3]);
        }
        return Block::I24(b.into_boxed_slice());
    }
    Block::F32(x.to_vec().into_boxed_slice())
}

impl Block {
    fn bytes(&self) -> usize {
        match self {
            Block::Zero => 0,
            Block::I16(v) => v.len() * 2,
            Block::I24(v) => v.len(),
            Block::F32(v) => v.len() * 4,
        }
    }
    /// Frames `a..a + out.len()` of the block into `out`.
    #[inline]
    fn read(&self, a: usize, out: &mut [f32]) {
        match self {
            Block::Zero => out.fill(0.0),
            Block::I16(v) => {
                for (o, &q) in out.iter_mut().zip(&v[a..]) {
                    *o = q as f32 / I16_SCALE;
                }
            }
            Block::I24(v) => {
                for (k, o) in out.iter_mut().enumerate() {
                    let j = (a + k) * 3;
                    let q = i32::from_le_bytes([0, v[j], v[j + 1], v[j + 2]]) >> 8;
                    *o = q as f32 / I24_SCALE;
                }
            }
            Block::F32(v) => out.copy_from_slice(&v[a..a + out.len()]),
        }
    }
}

impl Packed {
    pub fn new(x: &[f32]) -> Packed {
        Packed {
            len: x.len(),
            blocks: x.chunks(BLOCK).map(pack_block).collect(),
            plain: OnceLock::new(),
        }
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Bytes the packed samples take (not counting an unpacked copy).
    pub fn bytes(&self) -> usize {
        self.blocks.iter().map(Block::bytes).sum()
    }
    /// Frames from `start` into `out` (past the end: zeros).
    pub fn read(&self, start: usize, out: &mut [f32]) {
        if let Some(p) = self.plain.get() {
            let a = start.min(p.len());
            let b = (start + out.len()).min(p.len());
            out[..b - a].copy_from_slice(&p[a..b]);
            out[b - a..].fill(0.0);
            return;
        }
        let mut done = 0;
        while done < out.len() {
            let f = start + done;
            if f >= self.len {
                out[done..].fill(0.0);
                return;
            }
            let (k, a) = (f / BLOCK, f % BLOCK);
            let n = (BLOCK - a).min(out.len() - done).min(self.len - f);
            self.blocks[k].read(a, &mut out[done..done + n]);
            done += n;
        }
    }
    fn unpack(&self) -> Vec<f32> {
        let mut v = vec![0.0; self.len];
        self.read(0, &mut v);
        v
    }
    fn plain(&self) -> &Vec<f32> {
        self.plain.get_or_init(|| {
            UNPACKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if std::env::var_os("AF2_UNPACK_TRACE").is_some() {
                eprintln!(
                    "AF2 unpacked {} frames at:\n{}",
                    self.len,
                    std::backtrace::Backtrace::force_capture()
                );
            }
            self.unpack()
        })
    }
}

#[derive(Clone)]
enum Repr {
    Plain(Vec<f32>),
    Packed(Arc<Packed>),
}

/// One channel's samples. Reads as a `Vec<f32>`.
#[derive(Clone)]
pub struct Chan(Repr);

impl Chan {
    /// Packs `x` if that saves at least a quarter; otherwise plain.
    pub fn packed(x: Vec<f32>) -> Chan {
        let p = Packed::new(&x);
        if p.bytes() * 4 <= x.len() * 4 * 3 {
            Chan(Repr::Packed(Arc::new(p)))
        } else {
            Chan(Repr::Plain(x))
        }
    }
    /// Whether the samples are held packed (and not yet unpacked).
    pub fn is_packed(&self) -> bool {
        matches!(&self.0, Repr::Packed(p) if p.plain.get().is_none())
    }
    /// Bytes this channel holds in memory.
    pub fn bytes(&self) -> usize {
        match &self.0 {
            Repr::Plain(v) => v.capacity() * 4,
            Repr::Packed(p) => p.bytes() + p.plain.get().map_or(0, |v| v.capacity() * 4),
        }
    }
    /// Frames from `start` into `out`, without unpacking the channel
    /// (past the end: zeros).
    #[inline]
    pub fn read(&self, start: usize, out: &mut [f32]) {
        match &self.0 {
            Repr::Plain(v) => {
                let a = start.min(v.len());
                let b = (start + out.len()).min(v.len());
                out[..b - a].copy_from_slice(&v[a..b]);
                out[b - a..].fill(0.0);
            }
            Repr::Packed(p) => p.read(start, out),
        }
    }
    /// Sample `i`, without unpacking the channel; None past the end.
    #[inline]
    pub fn at(&self, i: usize) -> Option<f32> {
        match &self.0 {
            Repr::Plain(v) => v.get(i).copied(),
            Repr::Packed(p) => {
                if i >= p.len {
                    return None;
                }
                if let Some(v) = p.plain.get() {
                    return Some(v[i]);
                }
                let (k, a) = (i / BLOCK, i % BLOCK);
                Some(match &p.blocks[k] {
                    Block::Zero => 0.0,
                    Block::I16(v) => v[a] as f32 / I16_SCALE,
                    Block::I24(v) => {
                        let j = a * 3;
                        (i32::from_le_bytes([0, v[j], v[j + 1], v[j + 2]]) >> 8) as f32 / I24_SCALE
                    }
                    Block::F32(v) => v[a],
                })
            }
        }
    }
    /// The number of frames, without unpacking.
    pub fn frames(&self) -> usize {
        match &self.0 {
            Repr::Plain(v) => v.len(),
            Repr::Packed(p) => p.len,
        }
    }
    /// The samples as a plain `Vec`, moved out when this is the only copy.
    pub fn into_vec(self) -> Vec<f32> {
        match self.0 {
            Repr::Plain(v) => v,
            Repr::Packed(p) => match Arc::try_unwrap(p) {
                Ok(p) => match p.plain.get() {
                    Some(_) => p.plain.into_inner().unwrap_or_default(),
                    None => p.unpack(),
                },
                // Shared: a copy of its own, nothing left behind in `p`.
                Err(p) => p.plain.get().cloned().unwrap_or_else(|| p.unpack()),
            },
        }
    }
}

/// Takes shorter than this come out plain (unpacking them is instant).
const PLAIN_BELOW: usize = 1 << 20;

/// A channel built piece by piece, packed as it goes: a recording never
/// has to copy or grow one huge `Vec`, and is ready the moment it stops.
#[derive(Default)]
pub struct ChanBuilder {
    blocks: Vec<Block>,
    tail: Vec<f32>,
}

impl ChanBuilder {
    pub fn push(&mut self, mut x: &[f32]) {
        while !x.is_empty() {
            let n = (BLOCK - self.tail.len()).min(x.len());
            self.tail.extend_from_slice(&x[..n]);
            x = &x[n..];
            if self.tail.len() == BLOCK {
                self.blocks.push(pack_block(&self.tail));
                self.tail.clear();
            }
        }
    }
    pub fn frames(&self) -> usize {
        self.blocks.len() * BLOCK + self.tail.len()
    }
    pub fn finish(mut self) -> Chan {
        let len = self.frames();
        if !self.tail.is_empty() {
            self.blocks.push(pack_block(&self.tail));
        }
        let p = Packed {
            len,
            blocks: self.blocks,
            plain: OnceLock::new(),
        };
        if len < PLAIN_BELOW {
            Chan(Repr::Plain(p.unpack()))
        } else {
            Chan(Repr::Packed(Arc::new(p)))
        }
    }
}

impl Default for Chan {
    fn default() -> Self {
        Chan(Repr::Plain(Vec::new()))
    }
}

impl From<Vec<f32>> for Chan {
    fn from(v: Vec<f32>) -> Self {
        Chan(Repr::Plain(v))
    }
}

impl From<Chan> for Vec<f32> {
    fn from(c: Chan) -> Self {
        c.into_vec()
    }
}

impl FromIterator<f32> for Chan {
    fn from_iter<I: IntoIterator<Item = f32>>(it: I) -> Self {
        Chan(Repr::Plain(it.into_iter().collect()))
    }
}

impl<'a> IntoIterator for &'a Chan {
    type Item = &'a f32;
    type IntoIter = std::slice::Iter<'a, f32>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut Chan {
    type Item = &'a mut f32;
    type IntoIter = std::slice::IterMut<'a, f32>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl IntoIterator for Chan {
    type Item = f32;
    type IntoIter = std::vec::IntoIter<f32>;
    fn into_iter(self) -> Self::IntoIter {
        self.into_vec().into_iter()
    }
}

impl AsRef<[f32]> for Chan {
    fn as_ref(&self) -> &[f32] {
        self
    }
}

impl std::borrow::Borrow<[f32]> for Chan {
    fn borrow(&self) -> &[f32] {
        self
    }
}

impl Extend<f32> for Chan {
    fn extend<I: IntoIterator<Item = f32>>(&mut self, it: I) {
        (**self).extend(it)
    }
}

impl<'a> Extend<&'a f32> for Chan {
    fn extend<I: IntoIterator<Item = &'a f32>>(&mut self, it: I) {
        (**self).extend(it)
    }
}

/// Turns plain channel `Vec`s into [`Chan`]s (for building buffers).
pub fn chans(v: Vec<Vec<f32>>) -> Vec<Chan> {
    v.into_iter().map(Chan::from).collect()
}

impl Deref for Chan {
    type Target = Vec<f32>;
    #[inline]
    fn deref(&self) -> &Vec<f32> {
        match &self.0 {
            Repr::Plain(v) => v,
            Repr::Packed(p) => p.plain(),
        }
    }
}

impl DerefMut for Chan {
    fn deref_mut(&mut self) -> &mut Vec<f32> {
        if matches!(self.0, Repr::Packed(_)) {
            self.0 = Repr::Plain(std::mem::take(self).into_vec());
        }
        match &mut self.0 {
            Repr::Plain(v) => v,
            Repr::Packed(_) => unreachable!(),
        }
    }
}

impl PartialEq for Chan {
    fn eq(&self, other: &Self) -> bool {
        if let (Repr::Packed(a), Repr::Packed(b)) = (&self.0, &other.0) {
            if Arc::ptr_eq(a, b) {
                return true;
            }
        }
        self.frames() == other.frames() && **self == **other
    }
}

impl PartialEq<Vec<f32>> for Chan {
    fn eq(&self, other: &Vec<f32>) -> bool {
        **self == *other
    }
}

impl std::fmt::Debug for Chan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Repr::Plain(v) => f.debug_list().entries(v.iter()).finish(),
            Repr::Packed(p) => write!(f, "Packed({} frames, {} bytes)", p.len, p.bytes()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_built_in_pieces_is_the_same_samples() {
        for n in [0usize, 10, BLOCK, BLOCK * 3 + 7, PLAIN_BELOW + 5] {
            // 24-bit steps, silence, and plain floats in turn.
            let x: Vec<f32> = (0..n)
                .map(|i| match i / 9000 % 3 {
                    0 => (i as f32 % 5000.0) / I24_SCALE,
                    1 => 0.0,
                    _ => (i as f32 * 0.37).sin(),
                })
                .collect();
            let mut b = ChanBuilder::default();
            for piece in x.chunks(777) {
                b.push(piece);
            }
            assert_eq!(b.frames(), n);
            let c = b.finish();
            assert_eq!(c.is_packed(), n >= PLAIN_BELOW);
            let mut back = vec![9.0; n];
            c.read(0, &mut back);
            assert!(same(&x, &back), "{n}");
            // Changing a shared copy leaves the other packed.
            let mut d = c.clone();
            if n > 0 {
                d[0] = 0.5;
                assert_eq!(c.is_packed(), n >= PLAIN_BELOW);
                assert_eq!(c.at(0), Some(x[0]));
            }
        }
    }

    fn same(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
    }

    #[test]
    fn packing_gives_back_every_sample_bit_for_bit() {
        let n = BLOCK * 5 + 123;
        let mut x = vec![0.0f32; n];
        // Block 0 silent; 1 16-bit; 2 24-bit; 3 float with a -0.0 and a
        // denormal; 4 16-bit again ending part way.
        for i in BLOCK..2 * BLOCK {
            x[i] = ((i as i32 * 37 % 65536) - 32768) as f32 / 32768.0;
        }
        for i in 2 * BLOCK..3 * BLOCK {
            x[i] = ((i as i32 * 9973 % 16_777_216) - 8_388_608) as f32 / 8_388_608.0;
        }
        for i in 3 * BLOCK..4 * BLOCK {
            x[i] = (i as f32 * 0.001).sin() * 0.7;
        }
        x[3 * BLOCK + 5] = -0.0;
        x[3 * BLOCK + 6] = f32::from_bits(1);
        for i in 4 * BLOCK..n {
            x[i] = ((i as i32 * 101 % 65536) - 32768) as f32 / 32768.0;
        }
        let c = Chan::packed(x.clone());
        // Reads in odd pieces, across blocks and past the end.
        let mut got = Vec::new();
        let mut at = 0;
        for step in [1usize, 7, 4095, 4097, 9000, 3, 20000] {
            let mut part = vec![9.0; step];
            c.read(at, &mut part);
            got.extend_from_slice(&part);
            at += step;
        }
        assert!(same(&got[..n], &x));
        assert!(got[n..].iter().all(|&v| v == 0.0));
        for i in (0..n + 3).step_by(997) {
            assert_eq!(c.at(i).map(f32::to_bits), x.get(i).map(|v| v.to_bits()));
        }
        assert!(c.is_packed(), "reading does not unpack");
        assert!(same(&c, &x));
        assert!(!c.is_packed(), "a slice unpacks it");
        let mut m = c.clone();
        m[0] = 0.5;
        assert_eq!(m[0], 0.5);
        assert!(same(&c, &x), "the copy changed, not the original");
    }

    #[test]
    fn a_16_bit_file_with_silence_takes_far_less() {
        let n = BLOCK * 100;
        let x: Vec<f32> = (0..n)
            .map(|i| if i < n * 4 / 10 { 0.0 } else { ((i * 31 % 60000) as f32 - 30000.0) / 32768.0 })
            .collect();
        let c = Chan::packed(x.clone());
        assert!(c.bytes() * 10 < n * 4 * 4, "{} bytes", c.bytes());
        assert!(same(&c.clone().into_vec(), &x));
        // Plain float noise stays plain (packing would not pay).
        let y: Vec<f32> = (0..n).map(|i| (i as f32 * 0.37).sin() * 0.3).collect();
        assert!(!Chan::packed(y).is_packed());
    }
}
