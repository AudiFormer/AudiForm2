// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A planar, in-memory audio buffer: one `Vec<f32>` per channel.

/// A half-open frame range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Range {
    pub start: usize,
    pub end: usize,
}

impl Range {
    pub fn new(a: usize, b: usize) -> Self {
        Range {
            start: a.min(b),
            end: a.max(b),
        }
    }
    pub fn len(&self) -> usize {
        self.end - self.start
    }
    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }
    pub fn clamp(self, frames: usize) -> Self {
        Range::new(self.start.min(frames), self.end.min(frames))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioBuffer {
    pub rate: u32,
    pub channels: Vec<crate::Chan>,
}

impl AudioBuffer {
    pub fn new(rate: u32, channels: usize, frames: usize) -> Self {
        AudioBuffer {
            rate,
            channels: vec![crate::Chan::from(vec![0.0; frames]); channels.max(1)],
        }
    }

    /// Builds a buffer from interleaved samples.
    pub fn from_interleaved(rate: u32, channels: usize, data: &[f32]) -> Self {
        let ch = channels.max(1);
        let frames = data.len() / ch;
        // Each channel sized up front (vec![v; n] clones, and a clone has
        // no spare capacity, so the channels would grow by doubling).
        let mut out: Vec<Vec<f32>> = (0..ch).map(|_| Vec::with_capacity(frames)).collect();
        for frame in data.chunks_exact(ch) {
            for (c, s) in frame.iter().enumerate() {
                out[c].push(*s);
            }
        }
        AudioBuffer {
            rate,
            channels: out.into_iter().map(crate::Chan::from).collect(),
        }
    }

    pub fn to_interleaved(&self) -> Vec<f32> {
        let ch = self.num_channels();
        let mut out = Vec::with_capacity(self.frames() * ch);
        for i in 0..self.frames() {
            for c in &self.channels {
                out.push(c[i]);
            }
        }
        out
    }

    pub fn num_channels(&self) -> usize {
        self.channels.len()
    }

    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, crate::Chan::frames)
    }

    pub fn duration_secs(&self) -> f64 {
        self.frames() as f64 / self.rate.max(1) as f64
    }

    pub fn is_empty(&self) -> bool {
        self.frames() == 0
    }

    /// A copy of the frames in `r`.
    pub fn slice(&self, r: Range) -> AudioBuffer {
        let r = r.clamp(self.frames());
        self.build(|_, c| {
            let mut v = vec![0.0; r.len()];
            c.read(r.start, &mut v);
            v
        })
    }

    /// Removes the frames in `r` and returns them.
    pub fn cut(&mut self, r: Range) -> AudioBuffer {
        let r = r.clamp(self.frames());
        let rate = self.rate;
        let removed = self
            .channels
            .iter_mut()
            .map(|c| c.drain(r.start..r.end).collect::<crate::Chan>())
            .collect();
        AudioBuffer {
            rate,
            channels: removed,
        }
    }

    /// Inserts `other` at frame `at`. Channel counts are matched by
    /// repeating the last channel of `other` or dropping extra ones.
    pub fn insert(&mut self, at: usize, other: &AudioBuffer) {
        let at = at.min(self.frames());
        if other.channels.is_empty() {
            return;
        }
        for (c, dst) in self.channels.iter_mut().enumerate() {
            let src = &other.channels[c.min(other.channels.len() - 1)];
            dst.splice(at..at, src.iter().copied());
        }
    }

    /// Replaces the frames in `r` with `other` (lengths may differ).
    pub fn replace(&mut self, r: Range, other: &AudioBuffer) {
        let r = r.clamp(self.frames());
        self.cut(r);
        self.insert(r.start, other);
    }

    /// This audio with `other` in place of the frames in `r`: what
    /// [`AudioBuffer::replace`] gives, made in one go. This buffer stays as
    /// it is (packed too), and when `r` is all of it nothing is copied.
    pub fn replaced(&self, r: Range, mut other: AudioBuffer) -> AudioBuffer {
        let n = self.frames();
        let r = r.clamp(n);
        if r.len() == n && other.num_channels() >= self.num_channels() {
            other.channels.truncate(self.num_channels());
            other.rate = self.rate;
            return other;
        }
        let last = other.num_channels().saturating_sub(1);
        self.build(|c, ch| {
            let put = other.channels.get(c.min(last));
            let len = put.map_or(0, crate::Chan::frames);
            let mut v = vec![0.0; n - r.len() + len];
            ch.read(0, &mut v[..r.start]);
            if let Some(p) = put {
                p.read(0, &mut v[r.start..r.start + len]);
            }
            ch.read(r.end, &mut v[r.start + len..]);
            v
        })
    }

    /// A buffer whose channels `f` makes from this one's, side by side on
    /// threads when there is a lot of audio.
    pub fn build(&self, f: impl Fn(usize, &crate::Chan) -> Vec<f32> + Sync) -> AudioBuffer {
        let channels = if self.num_channels() > 1 && self.frames() * self.num_channels() >= 1 << 22
        {
            std::thread::scope(|sc| {
                let f = &f;
                let jobs: Vec<_> = self
                    .channels
                    .iter()
                    .enumerate()
                    .map(|(c, ch)| sc.spawn(move || f(c, ch)))
                    .collect();
                jobs.into_iter()
                    .map(|j| match j.join() {
                        Ok(v) => crate::Chan::from(v),
                        Err(e) => std::panic::resume_unwind(e),
                    })
                    .collect()
            })
        } else {
            self.channels
                .iter()
                .enumerate()
                .map(|(c, ch)| crate::Chan::from(f(c, ch)))
                .collect()
        };
        AudioBuffer {
            rate: self.rate,
            channels,
        }
    }

    /// Mono or stereo view of one frame, for metering and playback.
    #[inline]
    pub fn stereo_at(&self, i: usize) -> (f32, f32) {
        match self.channels.len() {
            0 => (0.0, 0.0),
            1 => {
                let s = self.channels[0].get(i).copied().unwrap_or(0.0);
                (s, s)
            }
            _ => (
                self.channels[0].get(i).copied().unwrap_or(0.0),
                self.channels[1].get(i).copied().unwrap_or(0.0),
            ),
        }
    }

    /// Holds the samples packed where that saves memory (16- and 24-bit
    /// audio, digital silence), exactly: see [`crate::chan`].
    pub fn pack(&mut self) {
        for c in &mut self.channels {
            if !c.is_packed() {
                *c = crate::Chan::packed(std::mem::take(c).into_vec());
            }
        }
    }

    /// Whether any channel is held packed.
    pub fn is_packed(&self) -> bool {
        self.channels.iter().any(crate::Chan::is_packed)
    }

    /// A plain copy, for work that reads every sample once: it is let go
    /// afterwards, and this buffer stays packed.
    pub fn plain_copy(&self) -> AudioBuffer {
        AudioBuffer {
            rate: self.rate,
            channels: self
                .channels
                .iter()
                .map(|c| {
                    let mut v = vec![0.0; c.frames()];
                    c.read(0, &mut v);
                    crate::Chan::from(v)
                })
                .collect(),
        }
    }

    /// Bytes the samples take in memory.
    pub fn bytes(&self) -> usize {
        self.channels.iter().map(crate::Chan::bytes).sum()
    }

    /// Peak absolute sample value over all channels.
    pub fn peak(&self) -> f32 {
        // Read in blocks (a packed channel stays packed).
        let mut piece = [0.0f32; 4096];
        let mut m = 0.0f32;
        for c in &self.channels {
            let n = c.frames();
            for at in (0..n).step_by(piece.len()) {
                let k = piece.len().min(n - at);
                c.read(at, &mut piece[..k]);
                m = piece[..k].iter().fold(m, |m, s| m.max(s.abs()));
            }
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleave_round_trip() {
        let data = [0.1, -0.1, 0.2, -0.2, 0.3, -0.3];
        let b = AudioBuffer::from_interleaved(48000, 2, &data);
        assert_eq!(b.frames(), 3);
        assert_eq!(b.channels[1], vec![-0.1, -0.2, -0.3]);
        assert_eq!(b.to_interleaved(), data.to_vec());
    }

    #[test]
    fn cut_insert_replace() {
        let mut b = AudioBuffer::from_interleaved(8, 1, &[0., 1., 2., 3., 4., 5.]);
        let removed = b.cut(Range::new(1, 3));
        assert_eq!(removed.channels[0], vec![1., 2.]);
        assert_eq!(b.channels[0], vec![0., 3., 4., 5.]);
        b.insert(1, &removed);
        assert_eq!(b.channels[0], vec![0., 1., 2., 3., 4., 5.]);
        let silence = AudioBuffer::new(8, 1, 1);
        b.replace(Range::new(2, 5), &silence);
        assert_eq!(b.channels[0], vec![0., 1., 0., 5.]);
    }

    /// `replaced` gives what `replace` does, whatever the lengths and the
    /// channel counts, and leaves a packed file packed.
    #[test]
    fn replaced_is_replace_without_the_copies() {
        let long = |n: usize, ch: usize| AudioBuffer {
            rate: 48_000,
            channels: (0..ch)
                .map(|c| (0..n).map(|i| ((i * 7 + c) % 999) as f32 / 32768.0).collect())
                .collect(),
        };
        for (n, ch) in [(0, 1), (10, 1), (5_000, 2), (1_500_000, 3)] {
            let mut a = long(n, ch);
            a.pack();
            let packed = a.is_packed();
            for r in [(0, n), (0, 0), (n / 3, n / 2), (n / 2, n), (n, n + 9), (0, n / 4)] {
                for (m, och) in [(0, 1), (7, 1), (n / 2, 2), (n, ch)] {
                    let r = Range::new(r.0, r.1);
                    let other = long(m, och);
                    let mut want = a.plain_copy();
                    want.replace(r, &other);
                    let got = a.replaced(r, other);
                    assert_eq!(got.num_channels(), want.num_channels());
                    assert!(got == want, "{n} {ch} {r:?} {m} {och}");
                }
            }
            assert_eq!(a.is_packed(), packed);
        }
    }

    #[test]
    fn range_orders_and_clamps() {
        let r = Range::new(10, 2).clamp(5);
        assert_eq!((r.start, r.end), (2, 5));
    }
}
