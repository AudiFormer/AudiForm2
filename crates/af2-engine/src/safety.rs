// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A copy of every take on disk while it records, so a crash or a power
//! cut does not lose it.
//!
//! Each recorder writes what it hears to a file of its own in the folder
//! given to [`keep_in`], on a thread of its own. The file goes away once
//! the take is saved (or thrown away on purpose): whoever holds the take
//! holds its [`SafetyCopy`], and dropping that deletes the file. A file
//! still there when AudiForm starts, and not locked by a running copy, is
//! a take that was lost: [`find`] and [`read`] bring it back.
//!
//! The file is a 16-byte head (mark, rate, channels) and then plain
//! interleaved `f32`s, so it is whole up to its last write.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use af2_core::chan::ChanBuilder;
use af2_core::AudioBuffer;

const MARK: &[u8; 8] = b"AF2TAKE1";
const EXT: &str = "af2take";
/// Between flushes to the disk itself (for a power cut).
const SYNC_EVERY: Duration = Duration::from_secs(10);

static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// This run's copies that go away on a clean exit.
static MINE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn forget(path: &Path) {
    lock(&MINE).retain(|p| p != path);
}

/// Copies takes into `dir` from now on (nothing is copied before this).
pub fn keep_in(dir: PathBuf) {
    *lock(&DIR) = Some(dir);
}

/// Deletes this run's copies: a clean exit, with every take saved or
/// thrown away. Copies told to [`SafetyCopy::keep`] stay.
pub fn discard_mine() {
    for p in std::mem::take(&mut *lock(&MINE)) {
        let _ = std::fs::remove_file(p);
    }
}

/// The copy being written.
pub(crate) struct Writer {
    tx: mpsc::Sender<Vec<f32>>,
    copy: SafetyCopy,
    failed: Arc<AtomicBool>,
}

/// A take's copy on disk, deleted when this is dropped.
pub struct SafetyCopy {
    path: PathBuf,
    /// Holds the lock while the take is only in memory.
    file: Option<File>,
    /// Tells the writing thread to give up.
    stop: Arc<AtomicBool>,
    keep: AtomicBool,
}

impl SafetyCopy {
    /// Leaves the file for the next start (its take could not be saved).
    pub fn keep(&self) {
        self.keep.store(true, Ordering::Relaxed);
        forget(&self.path);
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SafetyCopy {
    fn drop(&mut self) {
        // A crash on its way out keeps the file: that is what it is for.
        if self.keep.load(Ordering::Relaxed) || std::thread::panicking() {
            return;
        }
        self.stop.store(true, Ordering::Relaxed);
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
        forget(&self.path);
    }
}

impl Writer {
    /// None when no folder was given or the file can't be made (the take
    /// records all the same).
    pub(crate) fn start(rate: u32, channels: usize) -> Option<Writer> {
        let dir = lock(&DIR).clone()?;
        Self::start_in(&dir, rate, channels)
            .inspect_err(|e| crate::health::log(&format!("record: no safety copy: {e}")))
            .ok()
    }

    fn start_in(dir: &Path, rate: u32, channels: usize) -> std::io::Result<Writer> {
        static N: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{stamp}-{}-{n}.{EXT}", std::process::id()));
        let mut file = File::options().read(true).write(true).create_new(true).open(&path)?;
        file.try_lock()?;
        let mut head = MARK.to_vec();
        head.extend(rate.to_le_bytes());
        head.extend((channels as u32).to_le_bytes());
        file.write_all(&head)?;
        let held = file.try_clone()?;
        let (tx, rx) = mpsc::channel::<Vec<f32>>();
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let (st, bad) = (stop.clone(), failed.clone());
        std::thread::spawn(move || {
            let mut synced = Instant::now();
            let mut bytes = Vec::new();
            while let Ok(first) = rx.recv() {
                bytes.clear();
                for v in std::iter::once(first).chain(rx.try_iter()) {
                    bytes.extend(v.iter().flat_map(|s| s.to_le_bytes()));
                }
                if st.load(Ordering::Relaxed) {
                    return;
                }
                if let Err(e) = file.write_all(&bytes) {
                    crate::health::log(&format!("record: the safety copy stopped: {e}"));
                    bad.store(true, Ordering::Relaxed);
                    return;
                }
                if synced.elapsed() >= SYNC_EVERY {
                    let _ = file.sync_data();
                    synced = Instant::now();
                }
            }
            if !st.load(Ordering::Relaxed) {
                let _ = file.sync_data();
            }
        });
        Ok(Writer {
            tx,
            failed,
            copy: SafetyCopy {
                path,
                file: Some(held),
                stop,
                // Until the take ends: AudiForm closed or the device lost
                // in the middle leaves the file for the next start.
                keep: AtomicBool::new(true),
            },
        })
    }

    pub(crate) fn push(&self, data: &[f32]) {
        let _ = self.tx.send(data.to_vec());
    }

    /// Whether writing stopped (a full disk).
    pub(crate) fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    /// The take ended: what is left is written behind.
    pub(crate) fn finish(self) -> SafetyCopy {
        self.copy.keep.store(false, Ordering::Relaxed);
        lock(&MINE).push(self.copy.path.clone());
        self.copy
    }
}

/// Copies left in `dir`, oldest first (some may belong to an AudiForm
/// that is running: [`read`] says so).
pub fn find(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == EXT))
        .collect();
    v.sort();
    v
}

/// The take in a copy left behind, and the file, locked until it is
/// dropped. None when a running AudiForm still holds it.
pub fn read(path: &Path) -> std::io::Result<Option<(AudioBuffer, File)>> {
    let mut f = File::options().read(true).write(true).open(path)?;
    if f.try_lock().is_err() {
        return Ok(None);
    }
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "not a take");
    let mut head = [0u8; 16];
    f.read_exact(&mut head).map_err(|_| bad())?;
    let num = |a: usize| u32::from_le_bytes([head[a], head[a + 1], head[a + 2], head[a + 3]]);
    let (rate, ch) = (num(8), num(12) as usize);
    if &head[..8] != MARK || rate == 0 || ch == 0 || ch > 1024 {
        return Err(bad());
    }
    let mut chans: Vec<ChanBuilder> = (0..ch).map(|_| ChanBuilder::default()).collect();
    let mut bytes = Vec::new();
    let mut one = Vec::new();
    // Whole frames only: the last write may have been cut short.
    let step = (ch * 4 * 16384) as u64;
    loop {
        bytes.clear();
        (&mut f).take(step).read_to_end(&mut bytes)?;
        for (c, out) in chans.iter_mut().enumerate() {
            one.clear();
            one.extend(bytes.chunks_exact(ch * 4).map(|fr| {
                let b = &fr[c * 4..c * 4 + 4];
                f32::from_le_bytes([b[0], b[1], b[2], b[3]])
            }));
            out.push(&one);
        }
        if (bytes.len() as u64) < step {
            break;
        }
    }
    let channels = chans.into_iter().map(ChanBuilder::finish).collect();
    Ok(Some((AudioBuffer { rate, channels }, f)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("af2-safety-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn wait(what: &str, f: impl Fn() -> bool) {
        for _ in 0..500 {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{what}");
    }

    #[test]
    fn a_lost_take_comes_back_and_a_saved_one_leaves_nothing() {
        let d = dir("back");
        let w = Writer::start_in(&d, 44_100, 2).unwrap();
        let data: Vec<f32> = (0..60_000).map(|i| (i as f32 * 0.01).sin()).collect();
        for p in data.chunks(1000) {
            w.push(p);
        }
        let copy = w.finish();
        let p = copy.path().to_path_buf();
        assert_eq!(find(&d), vec![p.clone()]);
        wait("written", || std::fs::metadata(&p).unwrap().len() == 16 + 240_000);
        // Held by its take: another AudiForm leaves it alone.
        assert!(read(&p).unwrap().is_none());
        // The take is gone, its file is not (as after a crash).
        copy.keep();
        drop(copy);
        wait("unlocked", || read(&p).unwrap().is_some());
        let (b, f) = read(&p).unwrap().unwrap();
        drop(f);
        assert_eq!((b.rate, b.num_channels()), (44_100, 2));
        assert_eq!(b.to_interleaved(), data);
        // Cut off in the middle of a frame: the whole frames come back.
        File::options().write(true).open(&p).unwrap().set_len(16 + 8 * 100 + 5).unwrap();
        assert_eq!(read(&p).unwrap().unwrap().0.frames(), 100);
        std::fs::remove_file(&p).unwrap();

        let w = Writer::start_in(&d, 48_000, 1).unwrap();
        w.push(&[0.5; 100]);
        drop(w.finish());
        wait("deleted", || find(&d).is_empty());

        // Closed in the middle of a take: its copy stays.
        let w = Writer::start_in(&d, 48_000, 1).unwrap();
        w.push(&[0.5; 100]);
        drop(w);
        wait("kept", || {
            find(&d).first().is_some_and(|p| {
                read(p).ok().flatten().is_some_and(|(b, _)| b.frames() == 100)
            })
        });
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_is_not_a_take_is_refused() {
        let d = dir("junk");
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("x.af2take");
        std::fs::write(&p, b"hello, this is no take").unwrap();
        assert!(read(&p).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
