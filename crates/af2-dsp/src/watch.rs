// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! How far a long piece of work is, and a way to stop it, shared between
//! the thread doing it and the window.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Counts samples done out of a total. Work given a [`Watch`] that is
/// stopped comes back early with whatever it has: the caller looks at
/// [`Watch::stopped`] and throws that away.
#[derive(Debug, Default)]
pub struct Watch {
    done: AtomicU64,
    total: AtomicU64,
    stop: AtomicBool,
}

impl Watch {
    pub fn new(total: usize) -> Watch {
        Watch {
            total: AtomicU64::new(total as u64),
            ..Default::default()
        }
    }
    /// `n` more samples done; false when the work should stop.
    pub fn add(&self, n: usize) -> bool {
        self.done.fetch_add(n as u64, Relaxed);
        !self.stopped()
    }
    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }
    /// 0 to 1.
    pub fn progress(&self) -> f32 {
        let (d, t) = (self.done.load(Relaxed), self.total.load(Relaxed));
        if t == 0 {
            0.0
        } else {
            (d as f64 / t as f64).min(1.0) as f32
        }
    }
}

/// Runs a live processor over a channel pair in place (a lone channel is
/// heard on both sides), `block` frames at a time, and takes away its
/// latency `lat` so the result lines up with the input.
pub fn stream_pair(
    l: &mut [f32],
    mut r: Option<&mut [f32]>,
    lat: usize,
    block: usize,
    watch: &Watch,
    mut process: impl FnMut(&mut [f32], &mut [f32]),
) {
    let frames = l.len();
    let block = block.max(1);
    let (mut x, mut y) = (vec![0.0f32; block], vec![0.0f32; block]);
    let sides = 1 + usize::from(r.is_some());
    let mut at = 0;
    while at < frames + lat {
        let n = block.min(frames + lat - at);
        // What is written is never ahead of what was read.
        let have = frames.saturating_sub(at).min(n);
        let load = |to: &mut [f32], from: &[f32]| {
            to[..have].copy_from_slice(&from[at.min(frames)..at.min(frames) + have]);
            to[have..n].fill(0.0);
        };
        load(&mut x, l);
        load(&mut y, r.as_deref().unwrap_or(l));
        process(&mut x[..n], &mut y[..n]);
        let skip = lat.saturating_sub(at).min(n);
        let to = at + skip - lat.min(at + skip);
        l[to..to + n - skip].copy_from_slice(&x[skip..n]);
        if let Some(r) = r.as_deref_mut() {
            r[to..to + n - skip].copy_from_slice(&y[skip..n]);
        }
        at += n;
        if !watch.add(have * sides) {
            return;
        }
    }
}
