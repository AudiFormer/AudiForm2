// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A first look at files dragged in from the file manager, for the boxes
//! the Multitrack draws where they will land: each file's length from its
//! header, then a coarse picture of its sound ([`af2_io::peek`]), read on
//! threads of their own so the drag never waits. What arrives asks for a
//! repaint, so the boxes grow to their length and the waveform draws in.
//!
//! Results are kept by path, modification time and size, so a file dragged
//! again shows at once. A file no longer coming (the drag left or was let
//! go) stops being read and is forgotten unless it was finished.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::state::{DocId, State};

/// (min, max) pairs in a file's picture.
pub const BUCKETS: usize = 1024;
/// Files read for one drag at most; the rest show at a nominal width.
pub const MAX_FILES: usize = 64;
/// Reading threads for one drag. They read every file's length first.
const WORKERS: usize = 4;
/// Files decoded at once.
const MAX_DECODING: usize = 2;
/// Finished files remembered.
const CACHE_MAX: usize = 64;
/// How often a picture being read is handed over.
const HAND_OVER_EVERY: Duration = Duration::from_millis(40);

/// What is known of a dragged file so far.
#[derive(Debug, Clone, Default)]
pub struct Peek {
    /// Its length, from the header (exact once it was decoded whole).
    pub seconds: Option<f64>,
    /// [`BUCKETS`] (min, max) pairs, NaN where not read yet; empty before
    /// anything is.
    pub peaks: Arc<Vec<f32>>,
    /// Nothing more is coming for it.
    pub done: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Key {
    modified: Option<SystemTime>,
    len: u64,
}

fn key_of(p: &Path) -> Option<Key> {
    let m = std::fs::metadata(p).ok()?;
    m.is_file().then(|| Key {
        modified: m.modified().ok(),
        len: m.len(),
    })
}

struct Entry {
    key: Key,
    peek: Peek,
    cancel: Arc<AtomicBool>,
    /// When it was last dragged, for the cache.
    used: u64,
}

#[derive(Default)]
struct Entries {
    map: HashMap<PathBuf, Entry>,
    stamp: u64,
}

struct Shared {
    entries: Mutex<Entries>,
    /// Files being decoded, and the most at once.
    decoding: (Mutex<usize>, Condvar),
    max_decoding: usize,
    /// Reading threads alive.
    alive: AtomicUsize,
    /// Files read so far.
    reads: AtomicU64,
}

/// A file being dragged in.
pub struct File {
    pub path: PathBuf,
    pub name: String,
    /// A session, going in as a session clip.
    pub session: bool,
    /// It is open already, as this.
    pub doc: Option<DocId>,
}

/// A MIDI file being dragged in.
pub struct MidiFile {
    pub name: String,
    /// Its parts and tempo, without the notes.
    pub smf: af2_interop::smf::SmfImport,
    pub beats: f64,
}

/// The files being dragged in, sorted out once when the drag comes.
pub struct Coming {
    /// As the system listed them.
    hovered: Vec<PathBuf>,
    /// The sessions, then the audio. Folders are searched once they land.
    pub files: Vec<File>,
    /// Left out: one that can't be read or has no notes (the drop says why).
    pub midi: Vec<MidiFile>,
}

impl Coming {
    pub fn of(st: &State, hovered: Vec<PathBuf>) -> Coming {
        let loose: Vec<PathBuf> = hovered.iter().filter(|p| !p.is_dir()).cloned().collect();
        let crate::sessions::Found { audio, midi, .. } = crate::sessions::expand_paths(&loose);
        let file = |path: PathBuf, session: bool| File {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            doc: (!session).then(|| st.doc_for_path(&path)).flatten(),
            session,
            path,
        };
        let files = loose
            .into_iter()
            .filter(|p| crate::linked::is_session_file(p))
            .map(|p| file(p, true))
            .chain(audio.into_iter().map(|p| file(p, false)))
            .collect();
        // (A few kilobytes each, and no longer than the drop takes.)
        let midi = midi
            .iter()
            .filter_map(|p| {
                let mut smf = af2_interop::smf::read(&std::fs::read(p).ok()?).ok()?;
                let beats = smf.beats();
                for t in &mut smf.tracks {
                    (t.notes, t.controls) = Default::default();
                }
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                (!smf.tracks.is_empty()).then(|| MidiFile {
                    name: name.to_string(),
                    smf,
                    beats,
                })
            })
            .collect();
        Coming {
            hovered,
            files,
            midi,
        }
    }
}

/// What a drag's reading threads have left to do.
#[derive(Default)]
struct Queue {
    lengths: VecDeque<(PathBuf, Arc<AtomicBool>)>,
    pictures: VecDeque<(PathBuf, Arc<AtomicBool>)>,
}

/// The reader. One lives in [`crate::sessions::Sessions`].
pub struct DragPeek {
    shared: Arc<Shared>,
    /// The files asked for last.
    wanted: Vec<PathBuf>,
    coming: Option<Arc<Coming>>,
}

impl Default for DragPeek {
    fn default() -> Self {
        DragPeek::with_decoding(MAX_DECODING)
    }
}

impl DragPeek {
    fn with_decoding(max_decoding: usize) -> Self {
        DragPeek {
            shared: Arc::new(Shared {
                entries: Mutex::new(Entries::default()),
                decoding: (Mutex::new(0), Condvar::new()),
                max_decoding,
                alive: AtomicUsize::new(0),
                reads: AtomicU64::new(0),
            }),
            wanted: Vec::new(),
            coming: None,
        }
    }

    /// The drag's files, when `hovered` is still what it brings.
    pub fn coming(&self, hovered: &[PathBuf]) -> Option<Arc<Coming>> {
        self.coming
            .as_ref()
            .filter(|c| c.hovered == hovered)
            .cloned()
    }

    pub fn set_coming(&mut self, c: Coming) -> Arc<Coming> {
        self.coming.insert(Arc::new(c)).clone()
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, Entries> {
        self.shared
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// The files being dragged (the first [`MAX_FILES`]): those not known
    /// yet start being read, and `ctx` repaints as they come in. Any other
    /// file still being read stops. Cheap when nothing changed.
    pub fn want(&mut self, ctx: &egui::Context, paths: &[PathBuf]) {
        let paths = &paths[..paths.len().min(MAX_FILES)];
        if paths == self.wanted.as_slice() {
            return;
        }
        self.wanted = paths.to_vec();
        let mut start = Vec::new();
        {
            let mut guard = self.entries();
            let s = &mut *guard;
            s.map.retain(|p, e| {
                let keep = e.peek.done || paths.contains(p);
                if !keep {
                    e.cancel.store(true, Ordering::Relaxed);
                }
                keep
            });
            for p in paths {
                let Some(key) = key_of(p) else {
                    continue;
                };
                s.stamp += 1;
                let stamp = s.stamp;
                if let Some(e) = s.map.get_mut(p) {
                    if e.key == key {
                        e.used = stamp;
                        continue;
                    }
                    // Changed on disk since: read again.
                    e.cancel.store(true, Ordering::Relaxed);
                }
                let cancel = Arc::new(AtomicBool::new(false));
                s.map.insert(
                    p.clone(),
                    Entry {
                        key,
                        peek: Peek::default(),
                        cancel: cancel.clone(),
                        used: stamp,
                    },
                );
                start.push((p.clone(), cancel));
            }
            // The finished files dragged longest ago go first.
            while s.map.len() > CACHE_MAX {
                let oldest = s
                    .map
                    .iter()
                    .filter(|(_, e)| e.peek.done)
                    .min_by_key(|(_, e)| e.used)
                    .map(|(p, _)| p.clone());
                match oldest {
                    Some(p) => s.map.remove(&p),
                    None => break,
                };
            }
        }
        self.shared
            .reads
            .fetch_add(start.len() as u64, Ordering::Relaxed);
        let workers = start.len().min(WORKERS);
        let queue = Arc::new(Mutex::new(Queue {
            lengths: start.into(),
            pictures: VecDeque::new(),
        }));
        for _ in 0..workers {
            let shared = self.shared.clone();
            let queue = queue.clone();
            let ctx = ctx.clone();
            shared.alive.fetch_add(1, Ordering::Relaxed);
            let spawned = std::thread::Builder::new()
                .name("af2-drag-peek".into())
                .spawn(move || {
                    // Playback and the interface come first.
                    af2_engine::pool::background_priority();
                    work(&shared, &queue, &ctx);
                    shared.alive.fetch_sub(1, Ordering::Relaxed);
                });
            if spawned.is_err() {
                self.shared.alive.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    /// Nothing is being dragged any more: what is still being read stops.
    pub fn stop(&mut self) {
        self.coming = None;
        if !self.wanted.is_empty() {
            self.want(&egui::Context::default(), &[]);
        }
    }

    /// What is known of `path` so far (None: not asked for, or unreadable).
    pub fn get(&self, path: &Path) -> Option<Peek> {
        self.entries().map.get(path).map(|e| e.peek.clone())
    }
}

/// Hands a change over, if the file is still wanted as this read of it.
fn publish(
    shared: &Shared,
    path: &Path,
    cancel: &Arc<AtomicBool>,
    f: impl FnOnce(&mut Peek),
) -> bool {
    let mut s = shared.entries.lock().unwrap_or_else(|e| e.into_inner());
    match s.map.get_mut(path) {
        Some(e) if Arc::ptr_eq(&e.cancel, cancel) && !cancel.load(Ordering::Relaxed) => {
            f(&mut e.peek);
            true
        }
        _ => false,
    }
}

/// One of the places to decode, held while it lives.
struct Slot<'a>(&'a Shared);

impl<'a> Slot<'a> {
    /// Waits for a place; None when the file stopped being wanted first.
    fn take(shared: &'a Shared, cancel: &AtomicBool) -> Option<Slot<'a>> {
        let (m, cv) = &shared.decoding;
        let mut n = m.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= shared.max_decoding {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            n = cv
                .wait_timeout(n, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *n += 1;
        Some(Slot(shared))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let (m, cv) = &self.0.decoding;
        *m.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        cv.notify_one();
    }
}

/// A reading thread: every file's length, then their pictures.
fn work(shared: &Shared, queue: &Mutex<Queue>, ctx: &egui::Context) {
    let lock = || queue.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let length = lock().lengths.pop_front();
        if let Some((path, cancel)) = length {
            if cancel.load(Ordering::Relaxed) {
                continue;
            }
            let seconds = af2_io::probe_duration(&path);
            if publish(shared, &path, &cancel, |p| p.seconds = seconds) {
                ctx.request_repaint();
                lock().pictures.push_back((path, cancel));
            }
            continue;
        }
        let picture = lock().pictures.pop_front();
        let Some((path, cancel)) = picture else {
            return;
        };
        draw(shared, &path, &cancel, ctx);
    }
}

/// Reads a file's picture, handing it over as it fills.
fn draw(shared: &Shared, path: &Path, cancel: &Arc<AtomicBool>, ctx: &egui::Context) {
    let Some(_slot) = Slot::take(shared, cancel) else {
        return;
    };
    let mut last = Instant::now();
    let read = af2_io::peek::read_overview(
        path,
        BUCKETS,
        af2_io::peek::Budget::default(),
        cancel,
        |peaks, exact, done| {
            if !done && last.elapsed() < HAND_OVER_EVERY {
                return true;
            }
            last = Instant::now();
            let peaks = Arc::new(peaks.to_vec());
            let still = publish(shared, path, cancel, |p| {
                p.peaks = peaks;
                p.seconds = exact.or(p.seconds);
                p.done = done;
            });
            ctx.request_repaint();
            still
        },
    );
    if read.is_none() && publish(shared, path, cancel, |p| p.done = true) {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_core::AudioBuffer;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("af2-drag-peek-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A tone growing from silence, `secs` long.
    fn wav(path: &Path, secs: f64) {
        let rate = 8_000;
        let frames = (rate as f64 * secs) as usize;
        let mut b = AudioBuffer::new(rate, 1, frames);
        for (i, x) in b.channels[0].iter_mut().enumerate() {
            *x = 0.9 * (i as f32 / frames as f32) * (i as f32 * 0.05).sin();
        }
        af2_io::write_wav(path, &b, af2_io::WavFormat::Float32).unwrap();
    }

    fn until(what: &str, mut f: impl FnMut() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(10), "waited for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_dragged_file_gets_its_length_and_its_picture() {
        let d = dir("read");
        let a = d.join("a.wav");
        wav(&a, 4.0);
        let ctx = egui::Context::default();
        let mut dp = DragPeek::default();
        dp.want(&ctx, std::slice::from_ref(&a));
        until("the picture", || dp.get(&a).is_some_and(|p| p.done));
        let p = dp.get(&a).unwrap();
        assert_eq!(p.seconds, Some(4.0));
        assert_eq!(p.peaks.len(), 2 * BUCKETS);
        assert!(p.peaks.iter().all(|v| !v.is_nan()));
        // Louder at the end, as the tone grows.
        let hi = |r: std::ops::Range<usize>| r.map(|b| p.peaks[2 * b + 1]).fold(f32::MIN, f32::max);
        let (quiet, loud) = (hi(0..8), hi(BUCKETS - 8..BUCKETS));
        assert!(quiet < 0.05 && loud > 0.8, "{quiet} {loud}");
        // Not audio: done, with nothing to show.
        let txt = d.join("notes.wav");
        std::fs::write(&txt, "not audio").unwrap();
        dp.want(&ctx, &[a.clone(), txt.clone()]);
        until("the failure", || dp.get(&txt).is_some_and(|p| p.done));
        let p = dp.get(&txt).unwrap();
        assert!(p.seconds.is_none() && p.peaks.is_empty());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_file_dragged_again_is_not_read_again() {
        let d = dir("cache");
        let a = d.join("again.wav");
        wav(&a, 2.0);
        let ctx = egui::Context::default();
        let mut dp = DragPeek::default();
        dp.want(&ctx, std::slice::from_ref(&a));
        until("the picture", || dp.get(&a).is_some_and(|p| p.done));
        // The drag leaves and comes back: known at once, nothing read.
        dp.stop();
        dp.want(&ctx, std::slice::from_ref(&a));
        assert!(dp.get(&a).is_some_and(|p| p.done));
        assert_eq!(dp.shared.reads.load(Ordering::Relaxed), 1);
        // Changed on disk: read again.
        dp.stop();
        std::thread::sleep(Duration::from_millis(20));
        wav(&a, 3.0);
        dp.want(&ctx, std::slice::from_ref(&a));
        assert_eq!(dp.shared.reads.load(Ordering::Relaxed), 2);
        until("the new length", || {
            dp.get(&a).is_some_and(|p| p.done && p.seconds == Some(3.0))
        });
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn leaving_stops_reading_and_forgets_what_was_not_finished() {
        let d = dir("cancel");
        let a = d.join("waiting.wav");
        wav(&a, 2.0);
        let ctx = egui::Context::default();
        // No place to decode: the length comes, the picture waits.
        let mut dp = DragPeek::with_decoding(0);
        dp.want(&ctx, std::slice::from_ref(&a));
        until("the length", || {
            dp.get(&a).is_some_and(|p| p.seconds == Some(2.0))
        });
        assert!(dp.get(&a).is_some_and(|p| !p.done && p.peaks.is_empty()));
        dp.stop();
        assert!(dp.get(&a).is_none(), "forgotten");
        until("the reader to stop", || {
            dp.shared.alive.load(Ordering::Relaxed) == 0
        });
        std::fs::remove_dir_all(&d).ok();
    }
}
