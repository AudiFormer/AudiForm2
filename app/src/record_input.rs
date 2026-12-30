// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Where recordings come from: the microphone, everything the computer
//! plays, or chosen applications, per track.
//!
//! The source by the Record button is the default for the Waveform editor
//! and for every track that hasn't picked its own. Each armed track
//! records its own source at the same time (a game on one track, a voice
//! chat on another); tracks that share a source share one capture.

use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use af2_core::{AudioBuffer, TrackId};
use af2_engine::safety::SafetyCopy;
use af2_engine::{
    AudioApp, CaptureSupport, DeviceInfo, InputPick, OutputDevice, Ready, RecordSource, Take,
};
use egui::{RichText, Ui};

use crate::i18n::tr;
use crate::state::{data_dir, Mode, RecordTarget, State};

type Listing = (
    Result<Vec<AudioApp>, String>,
    Result<Vec<OutputDevice>, String>,
    Vec<DeviceInfo>,
);

pub struct RecordInputs {
    /// The source by the Record button.
    pub default: RecordSource,
    /// Tracks that chose their own.
    pub per_track: HashMap<TrackId, RecordSource>,
    /// While recording: the tracks each take goes to, in source order.
    plan: Vec<Vec<TrackId>>,
    /// ...each take's source, in the same order.
    plan_sources: Vec<RecordSource>,
    /// Tracks armed or disarmed while the take ran: each gets only its
    /// stretch of the take.
    punches: Vec<Punch>,
    support: CaptureSupport,
    apps: Vec<AudioApp>,
    outputs: Vec<OutputDevice>,
    /// The system driver's input devices and their channels.
    inputs: Vec<DeviceInfo>,
    /// On ASIO: the driver's inputs (the only input device there).
    asio: Option<DeviceInfo>,
    list_error: Option<String>,
    listed_at: Option<Instant>,
    pending: Option<mpsc::Receiver<Listing>>,
}

impl RecordInputs {
    /// While recording: the tracks take `i` goes to.
    pub fn tracks_of_take(&self, i: usize) -> &[TrackId] {
        self.plan.get(i).map_or(&[], Vec::as_slice)
    }

    /// While recording: each track take `i` goes to, with the stretch of
    /// it that is that track's (seconds into the take; None: on to the
    /// end). Tracks punched in or out with R have more than one, or part.
    pub fn spans_of_take(&self, i: usize) -> Vec<(TrackId, f64, Option<f64>)> {
        let whole = self.tracks_of_take(i).iter().map(|&t| (t, 0.0, None));
        let parts = self.punches.iter().filter(|p| p.take == i).map(|p| (p.track, p.from, p.to));
        whole.chain(parts).collect()
    }
}

impl Default for RecordInputs {
    fn default() -> Self {
        Self::load()
    }
}

fn prefs_path() -> std::path::PathBuf {
    data_dir().join("record_source.txt")
}

impl RecordInputs {
    pub fn load() -> RecordInputs {
        let support = af2_engine::capture::support();
        let saved = std::fs::read_to_string(prefs_path()).unwrap_or_default();
        let default = parse_source(&saved, support.loopback).unwrap_or(RecordSource::Input);
        RecordInputs {
            default,
            per_track: HashMap::new(),
            plan: Vec::new(),
            plan_sources: Vec::new(),
            punches: Vec::new(),
            support,
            apps: Vec::new(),
            outputs: Vec::new(),
            inputs: Vec::new(),
            asio: None,
            list_error: None,
            listed_at: None,
            pending: None,
        }
    }

    pub fn save_default(&self) {
        let v = source_line(&self.default);
        let _ = std::fs::create_dir_all(data_dir());
        let _ = std::fs::write(prefs_path(), v);
    }

    /// Takes the tracks' own inputs from the session (where they are
    /// saved), so recording and monitoring use them. Cheap; every frame.
    pub fn sync(&mut self, tracks: &[af2_core::Track]) {
        self.per_track.clear();
        for t in tracks {
            if let Some(s) = t
                .record_from
                .as_deref()
                .and_then(|l| parse_source(l, self.support.loopback))
            {
                self.per_track.insert(t.id, s);
            }
        }
    }

    /// The source `track` records from.
    pub fn source_for(&self, track: TrackId) -> &RecordSource {
        self.per_track.get(&track).unwrap_or(&self.default)
    }

    /// Lists applications and outputs on a worker thread; results land in
    /// [`Self::poll`]. Stale lists (over 3 s old) are refreshed when a menu
    /// opens.
    fn refresh(&mut self, force: bool) {
        if self.pending.is_some() {
            return;
        }
        let fresh = self
            .listed_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        if fresh && !force {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("af2-list-sources".into())
            .spawn(move || {
                let apps = af2_engine::capture::list_audio_apps();
                let outs = af2_engine::capture::list_output_devices();
                let ins =
                    af2_engine::devices::list(af2_engine::HostKind::System, None, None).inputs;
                let _ = tx.send((apps, outs, ins));
            });
        match spawned {
            Ok(_) => self.pending = Some(rx),
            Err(e) => self.list_error = Some(format!("Could not list sources: {e}")),
        }
    }

    fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Ok((apps, outs, ins)) => {
                self.inputs = ins;
                self.pending = None;
                self.listed_at = Some(Instant::now());
                self.list_error = None;
                match apps {
                    Ok(a) => self.apps = a,
                    Err(e) => self.list_error = Some(e),
                }
                match outs {
                    Ok(o) => self.outputs = o,
                    Err(e) => self.list_error = Some(e),
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.list_error = Some("Listing sources failed.".into());
            }
        }
    }
}

impl RecordInputs {
    /// Follows the driver the output opened with: on ASIO the track input
    /// menus offer the driver's inputs, elsewhere the system's devices.
    pub fn follow_driver(&mut self, asio: Option<&DeviceInfo>) {
        if self.asio.as_ref() != asio {
            self.asio = asio.cloned();
        }
    }

    /// The input devices the menus offer, with their channels.
    pub fn input_devices(&self) -> Vec<DeviceInfo> {
        match &self.asio {
            Some(a) => vec![a.clone()],
            None => self.inputs.clone(),
        }
    }
}

/// Same capture? Applications match by process, whatever their state.
fn same_source(a: &RecordSource, b: &RecordSource) -> bool {
    match (a, b) {
        (RecordSource::App(x), RecordSource::App(y)) => x.pid == y.pid,
        (RecordSource::System(Some(x)), RecordSource::System(Some(y))) => x.id == y.id,
        _ => a == b,
    }
}

/// Groups `tracks` by the source each records, keeping first-seen order.
pub fn plan_sources(
    tracks: &[TrackId],
    source: impl Fn(TrackId) -> RecordSource,
) -> Vec<(RecordSource, Vec<TrackId>)> {
    let mut out: Vec<(RecordSource, Vec<TrackId>)> = Vec::new();
    for &t in tracks {
        let s = source(t);
        match out.iter_mut().find(|(o, _)| same_source(o, &s)) {
            Some((_, ts)) => ts.push(t),
            None => out.push((s, vec![t])),
        }
    }
    out
}

/// The name a take gets: "Recording 3", or "Recording 3 (Discord)" for a
/// system source.
pub fn take_name(n: usize, source: &RecordSource) -> String {
    if source.is_system() {
        format!("Recording {n} ({})", source.label())
    } else {
        format!("Recording {n}")
    }
}

/// The tracks to hear live: in the Multitrack, every audio track with its
/// monitor button on that is armed, each with the input it records from.
pub fn monitor_lanes(st: &State) -> Vec<af2_engine::MonitorLane> {
    if st.mode != Mode::Multitrack {
        return Vec::new();
    }
    st.session
        .tracks
        .iter()
        .filter(|t| t.monitor && t.armed && t.kind == af2_core::TrackKind::Audio)
        .map(|t| af2_engine::MonitorLane {
            track: t.id,
            source: st.rec_inputs.source_for(t.id).clone(),
        })
        .collect()
}

/// Every frame: hands the engine the tracks to monitor (it opens and
/// closes inputs only when they change) and shows why one can't be heard.
pub fn sync_monitor(st: &mut State) {
    st.rec_inputs.sync(&st.session.tracks);
    let lanes = monitor_lanes(st);
    let Some(e) = &mut st.engine else { return };
    e.set_monitor(lanes);
    if let Some(note) = e.take_monitor_note() {
        st.error(note);
    }
}

/// Picks the sources to open for `target` and remembers which tracks get
/// which take.
pub fn begin(st: &mut State, target: RecordTarget) -> Vec<RecordSource> {
    st.rec_inputs.sync(&st.session.tracks);
    let inputs = &mut st.rec_inputs;
    match target {
        RecordTarget::File(..) => {
            inputs.plan = vec![Vec::new()];
            inputs.plan_sources = vec![inputs.default.clone()];
            inputs.punches.clear();
            vec![inputs.default.clone()]
        }
        RecordTarget::Track(first, _) => {
            // Armed MIDI tracks record notes (see `midi_in`), never audio.
            let mut tracks: Vec<TrackId> = st
                .session
                .tracks
                .iter()
                .filter(|t| t.armed && t.kind != af2_core::TrackKind::Midi)
                .map(|t| t.id)
                .collect();
            if tracks.is_empty() {
                tracks.push(first);
            }
            let plan = plan_sources(&tracks, |t| inputs.source_for(t).clone());
            inputs.plan = plan.iter().map(|(_, ts)| ts.clone()).collect();
            inputs.plan_sources = plan.iter().map(|(s, _)| s.clone()).collect();
            inputs.punches.clear();
            plan.into_iter().map(|(s, _)| s).collect()
        }
    }
}

/// A track's stretch of a running take, from arming it (R) while
/// recording to disarming it: seconds into take `take`.
#[derive(Debug, Clone, PartialEq)]
struct Punch {
    take: usize,
    track: TrackId,
    from: f64,
    to: Option<f64>,
}

/// R on a track while recording onto tracks: armed, it records from now
/// on (punch in); disarmed, its recording ends here (punch out). The take
/// keeps running for the other tracks; each gets its stretch when
/// recording stops. A track on an input not yet recorded adds that input
/// to the running take (another channel of a device already recording
/// comes from the same stream, so it lines up exactly).
pub fn punch(st: &mut State, track: TrackId, on: bool) {
    if !matches!(st.recording_target, Some(RecordTarget::Track(..))) {
        return;
    }
    let Some(now) = st.engine.as_ref().filter(|e| e.is_recording()).map(|e| e.recording_len_secs()) else {
        return;
    };
    if on {
        let src = st.rec_inputs.source_for(track).clone();
        if !st.rec_inputs.plan_sources.iter().any(|s| same_source(s, &src)) {
            let Some(e) = st.engine.as_mut() else { return };
            match e.add_recording_source(&src) {
                Ok(i) => st.rec_inputs.add_take(i, src),
                Err(err) => {
                    st.error(format!("{}: {err}", src.label()));
                    return;
                }
            }
        }
    }
    if !st.rec_inputs.punch_at(track, on, now) {
        st.toast(tr("That track's input isn't being recorded: it records from the next take."));
    }
}

impl RecordInputs {
    /// A source added to the running recording as take `i` (the engine
    /// numbers takes in the order sources were given, these last).
    fn add_take(&mut self, i: usize, source: RecordSource) {
        debug_assert_eq!(i, self.plan_sources.len());
        self.plan_sources.push(source);
        self.plan.push(Vec::new());
    }

    /// [`punch`] at `now` seconds into the take; false when arming a track
    /// whose input is not being recorded.
    fn punch_at(&mut self, track: TrackId, on: bool, now: f64) -> bool {
    let inputs = self;
    if on {
        let src = inputs.source_for(track).clone();
        let Some(take) = inputs.plan_sources.iter().position(|s| same_source(s, &src)) else {
            return false;
        };
        let already = inputs.plan[take].contains(&track)
            || inputs.punches.iter().any(|p| p.track == track && p.to.is_none());
        if !already {
            inputs.punches.push(Punch { take, track, from: now, to: None });
        }
    } else {
        for (take, ts) in inputs.plan.iter_mut().enumerate() {
            if let Some(k) = ts.iter().position(|&t| t == track) {
                ts.remove(k);
                inputs.punches.push(Punch { take, track, from: 0.0, to: Some(now) });
            }
        }
        for p in inputs.punches.iter_mut().filter(|p| p.track == track && p.to.is_none()) {
            p.to = Some(now);
        }
    }
    true
    }
}

/// Below this peak a channel counts as silent (-66 dBFS: an unplugged
/// input's hiss, well under any real signal).
const SILENT_PEAK: f32 = 0.0005;

/// A two-channel take that holds one signal, as one channel: one side
/// silent while the other has sound (that side is kept), or both sides
/// the same. None when it really is stereo (or silent, or not two
/// channels).
#[cfg(test)]
pub fn mono_if_one_sided(buf: &AudioBuffer) -> Option<AudioBuffer> {
    let k = one_side(buf, &ready_for(buf))?;
    Some(AudioBuffer {
        rate: buf.rate,
        channels: vec![buf.channels[k].clone()],
    })
}

/// The side a two-channel take that holds one signal keeps.
fn one_side(buf: &AudioBuffer, ready: &Ready) -> Option<usize> {
    if buf.num_channels() != 2 || buf.frames() == 0 {
        return None;
    }
    let (pl, pr) = (ready.peaks.peak(0), ready.peaks.peak(1));
    if pl.max(pr) < SILENT_PEAK {
        None
    } else if pr < SILENT_PEAK {
        Some(0)
    } else if pl < SILENT_PEAK {
        Some(1)
    } else {
        ready.twin.then_some(0)
    }
}

/// What the recorder works out as it goes, for a take that came without.
fn ready_for(buf: &AudioBuffer) -> Ready {
    Ready {
        peaks: af2_dsp::Peaks::build(buf),
        twin: buf.num_channels() == 2
            && buf.channels[0]
                .iter()
                .zip(&buf.channels[1])
                .all(|(a, b)| (a - b).abs() <= 1e-6),
    }
}

/// Whether a take from `source` may become mono when it holds one signal:
/// only the plain default input, which records whatever the device has.
pub fn folds_to_mono(source: &RecordSource) -> bool {
    matches!(source, RecordSource::Input)
}

/// `buf` with `channels` channels at `rate`: resampled, and channels
/// shared out (mono to every channel, several averaged into mono, the rest
/// taken in order with the last repeated).
pub fn fit_take(buf: AudioBuffer, rate: u32, channels: usize) -> AudioBuffer {
    let mut buf = if buf.rate != rate && rate > 0 && buf.frames() > 0 {
        af2_dsp::resample::resample(&buf, rate)
    } else {
        buf
    };
    let have = buf.num_channels();
    let channels = channels.max(1);
    if have == channels || have == 0 {
        return buf;
    }
    let frames = buf.frames();
    let chans: Vec<Vec<f32>> = if channels == 1 {
        let mut m = vec![0.0f32; frames];
        for c in &buf.channels {
            for (o, s) in m.iter_mut().zip(c) {
                *o += s / have as f32;
            }
        }
        vec![m]
    } else {
        buf.channels = (0..channels)
            .map(|k| buf.channels[k.min(have - 1)].clone())
            .collect();
        return buf;
    };
    buf.channels = af2_core::chans(chans);
    buf
}

/// The most samples a take puts into its file while the window waits; a
/// longer one that has to be converted or mixed in is worked out on a
/// thread of its own.
const AT_ONCE: usize = 4 << 20;

/// A take on its way into an open file.
pub struct FileTake {
    doc: crate::state::DocId,
    /// The file's version when the take ended: changed since, the take
    /// opens as a file of its own.
    version: u64,
    take: Arc<AudioBuffer>,
    copy: Option<Arc<SafetyCopy>>,
    rx: std::sync::mpsc::Receiver<(AudioBuffer, af2_dsp::Peaks)>,
}

/// The file `old` with `take` recorded into it from `at` seconds: an empty
/// file takes it whole, otherwise it goes over what is there and runs on
/// past the end.
fn recorded_into(old: &AudioBuffer, at: f64, take: AudioBuffer) -> AudioBuffer {
    let rate = old.rate;
    let take = fit_take(take, rate, old.num_channels());
    if old.frames() == 0 {
        return take;
    }
    let start = ((at.max(0.0) * rate as f64).round() as usize).min(old.frames());
    let mut b = old.clone();
    let end = start + take.frames();
    for (c, src) in b.channels.iter_mut().zip(&take.channels) {
        if c.frames() < end {
            c.resize(end, 0.0);
        }
        src.read(0, &mut c[start..end]);
    }
    b
}

/// The first take into the open file `doc` from `at` seconds (see
/// [`recorded_into`]). One undo step. False when the file is gone.
fn take_into_file(st: &mut State, doc: crate::state::DocId, at: f64, take: Take) -> bool {
    let Some(d) = st.docs.iter_mut().find(|d| d.id == doc) else {
        return false;
    };
    let Take { buf, ready, copy, .. } = take;
    let (have, want) = (buf.num_channels(), d.buf.num_channels());
    let as_is = d.buf.frames() == 0 && buf.rate == d.buf.rate && have > 0 && (want > 1 || have == 1);
    let samples = buf.frames().max(d.buf.frames()) * have.max(want);
    let mut later = None;
    match ready {
        // Its channels go straight in, with the waveform it already has.
        Some(r) if as_is => {
            let pick: Vec<usize> = (0..want).map(|k| k.min(have - 1)).collect();
            let buf = fit_take(buf, d.buf.rate, want);
            d.set_buffer_peaks("Record", buf, r.peaks.pick(&pick));
        }
        _ if samples <= AT_ONCE => {
            let b = recorded_into(&d.buf, at, buf);
            d.set_buffer("Record", b);
        }
        _ => {
            let (take, old) = (Arc::new(buf), d.buf.clone());
            let (tx, rx) = std::sync::mpsc::channel();
            let t = take.clone();
            std::thread::spawn(move || {
                let b = recorded_into(&old, at, (*t).clone());
                let p = af2_dsp::Peaks::build(&b);
                let _ = tx.send((b, p));
            });
            // Not saved: closing asks first.
            d.dirty = true;
            later = Some(FileTake { doc, version: d.version, take, copy: copy.clone(), rx });
        }
    }
    match later {
        Some(f) => {
            st.file_takes.push(f);
            st.toast("Putting the take into the file. You can keep working.");
        }
        None => d.copies.extend(copy),
    }
    st.current = Some(doc);
    st.mode = Mode::Waveform;
    true
}

/// Takes that are ready go into their files.
fn poll_file_takes(st: &mut State) {
    let mut left = Vec::new();
    for f in std::mem::take(&mut st.file_takes) {
        let done = match f.rx.try_recv() {
            Ok(b) => Some(b),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                left.push(f);
                continue;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        };
        let d = st.docs.iter_mut().find(|d| d.id == f.doc && d.version == f.version);
        match (d, done) {
            (Some(d), Some((b, p))) => {
                d.set_buffer_peaks("Record", b, p);
                d.copies.extend(f.copy);
            }
            _ => {
                let n = st.docs.len() + 1;
                let id = st.add_doc(take_name(n, &RecordSource::Input), None, (*f.take).clone());
                if let Some(d) = st.docs.iter_mut().find(|d| d.id == id) {
                    d.dirty = true;
                    d.copies.extend(f.copy);
                }
                st.toast("The file changed meanwhile, so the take opened as a file of its own.");
            }
        }
    }
    st.file_takes = left;
}

/// Where takes are copied to while they record.
fn copies_dir() -> std::path::PathBuf {
    data_dir().join("recording-copies")
}

/// Copies takes to disk as they record from now on, and brings back any a
/// crash left behind: each is saved with the recordings and opened.
pub fn guard_takes(st: &mut State) {
    let dir = copies_dir();
    let lost = af2_engine::safety::find(&dir);
    af2_engine::safety::keep_in(dir);
    if !lost.is_empty() {
        st.lost_takes = Some(bring_back(lost, data_dir().join("recordings")));
    }
}

/// Saves the takes in `lost` into `dir` on a thread; each copy goes only
/// once its take is safely written.
fn bring_back(
    lost: Vec<std::path::PathBuf>,
    dir: std::path::PathBuf,
) -> std::sync::mpsc::Receiver<Result<std::path::PathBuf, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for p in lost {
            // Held by another AudiForm, or not a take: left alone.
            let Ok(Some((buf, held))) = af2_engine::safety::read(&p) else {
                continue;
            };
            if buf.frames() == 0 {
                drop(held);
                let _ = std::fs::remove_file(&p);
                continue;
            }
            let _ = std::fs::create_dir_all(&dir);
            let stamp = p.file_stem().and_then(|s| s.to_str()).unwrap_or("take");
            let stamp = stamp.split('-').next().unwrap_or(stamp);
            let ext = crate::new_dialogs::lossless_ext(&buf);
            let to = reserve(&dir, &format!("Recovered recording {stamp}"), ext);
            let res = crate::new_dialogs::write_lossless(&to, &buf, 24);
            drop(held);
            let _ = tx.send(match res {
                Ok(()) => {
                    let _ = std::fs::remove_file(&p);
                    Ok(to)
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&to);
                    Err(e)
                }
            });
        }
    });
    rx
}

fn poll_lost_takes(st: &mut State) {
    let Some(rx) = st.lost_takes.take() else {
        return;
    };
    loop {
        match rx.try_recv() {
            Ok(Ok(p)) => {
                st.toast_file("AudiForm closed during a recording: the take was recovered.", p.clone());
                st.load_file(p, None);
            }
            Ok(Err(e)) => st.error(format!("A lost recording could not be brought back: {e}")),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                st.lost_takes = Some(rx);
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
        }
    }
}

/// The app is closing with its work saved or thrown away: this run's
/// copies go, except those of takes still being written.
pub fn before_exit(st: &mut State) {
    for c in st.file_takes.iter().filter_map(|f| f.copy.as_ref()) {
        c.keep();
    }
    for (doc, ..) in &st.take_saves {
        for c in st.docs.iter().filter(|d| d.id == *doc).flat_map(|d| &d.copies) {
            c.keep();
        }
    }
    af2_engine::safety::discard_mine();
}

/// Writes a take's file in the background: the take is open and playable
/// at once, its file name appears when the write is done (a long take used
/// to freeze the window while it was encoded).
fn save_in_background(
    st: &mut State,
    doc: crate::state::DocId,
    path: std::path::PathBuf,
    bits: u16,
    rate: Option<u32>,
) {
    let Some(buf) = st.docs.iter().find(|d| d.id == doc).map(|d| d.buf.clone()) else {
        return;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let p = path.clone();
    // A take at another rate than the session's is converted here too:
    // seconds for a long take, which froze the window when Stop did it.
    // Until then the clip plays at the take's own rate.
    std::thread::spawn(move || {
        let conv = rate.map(|r| af2_dsp::resample::resample(&buf, r));
        let res = crate::new_dialogs::write_lossless(&p, conv.as_ref().unwrap_or(&buf), bits);
        let _ = tx.send(res.map(|()| conv));
    });
    st.take_saves.push((doc, path, rx));
}

/// Takes whose files finished writing: the file takes its path.
pub fn poll_saves(st: &mut State) {
    poll_file_takes(st);
    poll_lost_takes(st);
    if st.take_saves.is_empty() {
        return;
    }
    let mut left = Vec::new();
    for (doc, path, rx) in std::mem::take(&mut st.take_saves) {
        match rx.try_recv() {
            Ok(Ok(conv)) => {
                if let Some(d) = st.docs.iter_mut().find(|d| d.id == doc) {
                    if d.path.is_none() {
                        d.path = Some(path);
                    }
                    d.copies.clear();
                }
                if let Some(b) = conv {
                    take_converted(st, doc, b);
                }
            }
            Ok(Err(e)) => {
                // Its copy stays for the next start.
                for c in st.docs.iter().filter(|d| d.id == doc).flat_map(|d| &d.copies) {
                    c.keep();
                }
                st.error(format!("The recording could not be saved: {e}"));
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => left.push((doc, path, rx)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                st.error("The recording could not be saved.".to_string());
            }
        }
    }
    st.take_saves = left;
}

/// A take's buffer swapped for its copy at the session's rate (the same
/// sound and length; not an undo step).
fn take_converted(st: &mut State, doc: crate::state::DocId, b: af2_core::AudioBuffer) {
    let rate = b.rate;
    if let Some(d) = st.docs.iter_mut().find(|d| d.id == doc) {
        d.buf = std::sync::Arc::new(b);
        d.peaks = std::sync::Arc::new(af2_dsp::Peaks::build(&d.buf));
        d.version += 1;
    }
    if let Some((&m, _)) = st.media_docs.iter().find(|(_, &d)| d == doc) {
        if let Some(item) = st.session.media.iter_mut().find(|i| i.id == m) {
            item.rate = rate;
        }
    }
    st.session_version += 1;
    st.rebuild_program();
}

/// Saves each take, opens it, and places it on its tracks.
pub fn finish(st: &mut State, takes: Vec<Take>, target: Option<RecordTarget>) {
    let mut takes = takes;
    // Into the open file: the first take goes there (the rest, from other
    // inputs, open as files of their own).
    if let Some(RecordTarget::File(doc, at)) = target {
        if !takes.is_empty() {
            let mut first = takes.remove(0);
            if let Some(n) = &first.note {
                st.toast(format!("{}: {n}", first.source.label()));
            }
            if st.docs.iter().any(|d| d.id == doc) {
                first.note = None;
                take_into_file(st, doc, at, first);
                if takes.is_empty() {
                    return;
                }
            } else {
                // Closed while it recorded: the take is a file of its own.
                first.note = None;
                takes.insert(0, first);
            }
        }
    }
    let plan = std::mem::take(&mut st.rec_inputs.plan);
    let punches = std::mem::take(&mut st.rec_inputs.punches);
    let dir = data_dir().join("recordings");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut first_doc = None;
    for (i, take) in takes.into_iter().enumerate() {
        if let Some(n) = &take.note {
            st.toast(format!("{}: {n}", take.source.label()));
        }
        let mut buf = take.buf;
        let mut ready = take.ready.unwrap_or_else(|| ready_for(&buf));
        let to_track = matches!(target, Some(RecordTarget::Track(..)));
        // A mic in one input of a stereo interface recorded through the
        // plain default input: the other side is silent (or both are the
        // same), so the file is kept mono. A stereo pair or a whole device
        // picked on purpose keeps every channel it asked for.
        if to_track && folds_to_mono(&take.source) {
            if let Some(k) = one_side(&buf, &ready) {
                buf.channels = vec![buf.channels[k].clone()];
                ready.peaks = ready.peaks.pick(&[k]);
            }
        }
        let convert = (to_track && buf.rate != st.session.rate && st.session.rate > 0 && buf.frames() > 0)
            .then_some(st.session.rate);
        let n = st.docs.len() + 1;
        let suffix = if i == 0 {
            String::new()
        } else {
            format!("-{}", i + 1)
        };
        let over = (0..buf.num_channels()).any(|c| ready.peaks.peak(c) > 1.0);
        let ext = crate::new_dialogs::lossless_ext_for(over, buf.num_channels());
        let path = reserve(&dir, &format!("Recording {stamp}{suffix}"), ext);
        let bits = if to_track { st.session.bit_depth } else { 24 };
        let chans = buf.channels.len();
        let id = st.add_doc_peaks(take_name(n, &take.source), None, buf, ready.peaks);
        if let Some(d) = st.docs.iter_mut().find(|d| d.id == id) {
            d.copies.extend(take.copy);
        }
        save_in_background(st, id, path, bits, convert);
        first_doc.get_or_insert(id);
        if let Some(RecordTarget::Track(_, at)) = target {
            let whole = plan.get(i).map(Vec::as_slice).unwrap_or(&[]).iter().map(|&t| (t, 0.0, None));
            let parts = punches.iter().filter(|p| p.take == i).map(|p| (p.track, p.from, p.to));
            for (t, from, to) in whole.chain(parts).collect::<Vec<_>>() {
                let before = st.selected_clip;
                st.place_doc(id, t, at + from);
                let Some((ti, ci)) = st.selected_clip.filter(|c| Some(*c) != before).and_then(|c| st.session.find_clip(c)) else {
                    continue;
                };
                let c = &mut st.session.tracks[ti].clips[ci];
                // A punched track: only its stretch of the take.
                if from > 0.0 || to.is_some() {
                    let end = to.unwrap_or(c.length).min(c.length);
                    c.offset = from.min(c.length);
                    c.length = (end - c.offset).max(0.0);
                }
                // A take of several plain inputs isn't surround: every
                // input is heard, spread left to right.
                if chans > 2 {
                    c.props.channel_map = Some(inputs_map(chans));
                }
            }
        }
    }
    if !matches!(target, Some(RecordTarget::Track(..))) {
        if let Some(id) = first_doc {
            st.current = Some(id);
            st.mode = Mode::Waveform;
        }
    }
}

/// A new file `<dir>/<stem>.<ext>`, or `<stem> (2).<ext>`... when that is
/// taken: created empty here so two takes saved in the same second (or
/// at once) never write over each other.
fn reserve(dir: &std::path::Path, stem: &str, ext: &str) -> std::path::PathBuf {
    for n in 1..1000 {
        let name = if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({n}).{ext}") };
        let p = dir.join(name);
        if std::fs::OpenOptions::new().write(true).create_new(true).open(&p).is_ok() {
            return p;
        }
    }
    dir.join(format!("{stem}.{ext}"))
}

/// Source Channels for a take of `n` plain inputs: input 1 on the left,
/// the last on the right, the rest spread between at equal power, scaled
/// so the inputs together are about as loud as a stereo pair.
pub fn inputs_map(n: usize) -> Vec<af2_core::session::ChannelSend> {
    let g = (2.0 / n.max(1) as f32).sqrt();
    (0..n)
        .map(|k| {
            let p = if n > 1 {
                k as f32 / (n - 1) as f32
            } else {
                0.5
            };
            let a = p * std::f32::consts::FRAC_PI_2;
            af2_core::session::ChannelSend {
                left: a.cos() * g,
                right: a.sin() * g,
            }
        })
        .collect()
}

// ----------------------------------------------------------------- UI

/// At most `n` characters, with an ellipsis when cut.
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn short(s: &RecordSource) -> String {
    let t: String = match s {
        RecordSource::Input => "Mic".into(),
        RecordSource::Channels(p) if p.is_whole() => {
            p.device.clone().unwrap_or_else(|| "All inputs".into())
        }
        RecordSource::Channels(p) => p.channels_label(),
        RecordSource::SystemExceptSelf => "System".into(),
        RecordSource::System(None) => "System (all)".into(),
        RecordSource::System(Some(d)) => d.name.clone(),
        RecordSource::App(a) => a.name.clone(),
    };
    clip(&t, 18)
}

/// A device as one input in the menus: "SSL ASIO Driver 1 (4 in)".
pub fn whole_device_label(d: &DeviceInfo) -> String {
    format!("{} ({} in)", d.name, d.channels)
}

fn whole_device_tip(d: &DeviceInfo) -> String {
    let n = d.channels;
    if n == 1 {
        format!("Record the input of {}", d.name)
    } else {
        format!(
            "Record all {n} inputs of {} into one {n}-channel take (input 1 is channel 1, and so on)",
            d.name
        )
    }
}

const PER_APP_NOTE: &str = "Recording one application needs Windows 10 build 20348 or \
     Windows 11. This system can record the whole desktop only.";

/// The menu of sources. `per_track`: a track's own menu, which also offers
/// going back to the default. Returns the choice, if one was made.
fn source_menu(
    ui: &mut Ui,
    inputs: &mut RecordInputs,
    current: &RecordSource,
    per_track: bool,
) -> Option<Option<RecordSource>> {
    inputs.poll();
    inputs.refresh(false);
    let mut pick: Option<Option<RecordSource>> = None;
    if per_track {
        let d = short(&inputs.default);
        if ui
            .button(format!("Same as Record button ({d})"))
            .on_hover_text(tr("Use the source chosen by the Record button"))
            .clicked()
        {
            pick = Some(None);
            ui.close_menu();
        }
        ui.separator();
    }
    let mut item = |ui: &mut Ui, s: RecordSource, text: &str, tip: &str| {
        let on = same_source(current, &s);
        if ui.selectable_label(on, text).on_hover_text(tip).clicked() {
            pick = Some(Some(s));
            ui.close_menu();
        }
    };
    item(
        ui,
        RecordSource::Input,
        "Microphone / line in",
        "The default recording device",
    );
    let devices = inputs.input_devices();
    // Each device as one input: every channel in one take.
    for d in &devices {
        item(
            ui,
            RecordSource::Channels(InputPick::whole(Some(d.name.clone()))),
            &whole_device_label(d),
            &whole_device_tip(d),
        );
    }
    ui.menu_button(tr("Input channels…"), |ui| {
        if devices.is_empty() {
            let text = if inputs.pending.is_some() {
                "Listing…"
            } else {
                "No recording devices were found."
            };
            ui.label(RichText::new(text).weak());
        }
        for d in &devices {
            let picks = af2_engine::routing::input_choices(d.channels);
            let text = format!("{} ({} in)", d.name, d.channels);
            ui.menu_button(text, |ui| {
                item(
                    ui,
                    RecordSource::Channels(InputPick::whole(Some(d.name.clone()))),
                    &format!("All {} Inputs", d.channels),
                    &whole_device_tip(d),
                );
                ui.separator();
                for channels in picks {
                    let p = InputPick {
                        device: Some(d.name.clone()),
                        channels,
                    };
                    let label = p.channels_label();
                    let tip = format!("Record {}", p.label());
                    item(ui, RecordSource::Channels(p), &label, &tip);
                }
            });
        }
    });
    ui.separator();
    ui.label(RichText::new(tr("System audio")).strong());
    let sup = inputs.support;
    if !sup.loopback {
        ui.label(RichText::new(tr("Only available on Windows.")).weak());
        return pick;
    }
    if sup.per_app {
        item(
            ui,
            RecordSource::SystemExceptSelf,
            "Everything (except AudiForm 2)",
            "Everything the computer plays, without AudiForm 2's own playback, \
             so monitoring doesn't feed back",
        );
    }
    item(
        ui,
        RecordSource::System(None),
        "Everything",
        "Everything the default output device plays, AudiForm 2 included",
    );
    let outputs = inputs.outputs.clone();
    ui.menu_button(tr("Output device…"), |ui| {
        if outputs.is_empty() {
            ui.label(RichText::new(tr("Listing…")).weak());
        }
        for d in outputs {
            let text = if d.is_default {
                format!("{} (default)", d.name)
            } else {
                d.name.clone()
            };
            item(
                ui,
                RecordSource::System(Some(d)),
                &text,
                "Everything this output device plays",
            );
        }
    });
    ui.menu_button(tr("Application…"), |ui| {
        if !sup.per_app {
            ui.label(RichText::new(PER_APP_NOTE).weak());
            return;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Apps with sound")).weak());
            if ui
                .small_button(tr("⟳ Refresh"))
                .on_hover_text(tr("List again"))
                .clicked()
            {
                inputs.refresh(true);
            }
        });
        if let Some(e) = &inputs.list_error {
            ui.label(RichText::new(e).weak());
        }
        if inputs.apps.is_empty() {
            let text = if inputs.pending.is_some() {
                "Listing…"
            } else {
                "No application has an audio session yet. Start playing \
                 something, then Refresh."
            };
            ui.label(RichText::new(text).weak());
        }
        for a in inputs.apps.clone() {
            let text = if a.active {
                format!("▶ {}", a.name)
            } else {
                format!("   {}", a.name)
            };
            let tip = format!(
                "{} (process {}), with its child processes{}",
                a.exe,
                a.pid,
                if a.active { "; playing now" } else { "" }
            );
            item(ui, RecordSource::App(a), &text, &tip);
        }
    });
    if !sup.per_app {
        ui.label(RichText::new(PER_APP_NOTE).weak().small());
    }
    pick
}

/// The saved form of a source (the default's file, a track's
/// `record_from`): input channels, a whole device (`device<TAB>name`), the
/// system sound, or the plain input. Applications change between runs, so
/// they are kept as the plain input.
pub fn source_line(s: &RecordSource) -> String {
    match s {
        RecordSource::SystemExceptSelf => "system".to_string(),
        RecordSource::System(None) => "system-all".to_string(),
        RecordSource::Channels(p) if p.is_whole() => {
            format!("device\t{}", p.device.clone().unwrap_or_default())
        }
        RecordSource::Channels(p) => channels_line(p),
        _ => "input".to_string(),
    }
}

/// Reads [`source_line`]'s form back (system sound only where it can be
/// recorded).
pub fn parse_source(line: &str, loopback: bool) -> Option<RecordSource> {
    // Not trim(): a whole default device is saved as "device<TAB>".
    match line.trim_matches(|c: char| c == ' ' || c == '\r' || c == '\n') {
        "system" if loopback => Some(RecordSource::SystemExceptSelf),
        "system-all" if loopback => Some(RecordSource::System(None)),
        "input" => Some(RecordSource::Input),
        other => match other.strip_prefix("device\t") {
            Some(name) => {
                let name = name.trim();
                Some(RecordSource::Channels(InputPick::whole(
                    (!name.is_empty()).then(|| name.to_string()),
                )))
            }
            None => parse_channels(other).map(RecordSource::Channels),
        },
    }
}

/// The saved form of an input-channels pick: `channels<TAB>device<TAB>0,1`
/// (an empty device is the one in Settings).
fn channels_line(p: &InputPick) -> String {
    let ch: Vec<String> = p.channels.iter().map(|c| c.to_string()).collect();
    format!(
        "channels\t{}\t{}",
        p.device.clone().unwrap_or_default(),
        ch.join(",")
    )
}

fn parse_channels(line: &str) -> Option<InputPick> {
    let mut it = line.split('\t');
    if it.next()? != "channels" {
        return None;
    }
    let device = it.next()?.to_string();
    let channels: Vec<u16> = it
        .next()?
        .split(',')
        .filter_map(|c| c.trim().parse().ok())
        .collect();
    if channels.is_empty() || channels.len() > 2 {
        return None;
    }
    Some(InputPick {
        device: (!device.is_empty()).then_some(device),
        channels,
    })
}

/// A track's input chooser, for the track header. Besides this track's
/// own source it sets AudiForm 2's default input (kept between runs) and
/// can set every audio track of the session to one source at once. A
/// track's own source is saved with the session (`record_from`).
pub fn track_input(ui: &mut Ui, st: &mut State, track: TrackId) {
    let inputs = &mut st.rec_inputs;
    let own = inputs.per_track.get(&track).cloned();
    let current = own.clone().unwrap_or_else(|| inputs.default.clone());
    let is_default = own.as_ref().is_none_or(|o| same_source(o, &inputs.default));
    let text = input_label(&current, is_default);
    // Dim, but no dimmer than reads on the header's panels.
    let th = &st.theme;
    let dim = crate::theme::readable(
        &[th.panel, th.panel_raised],
        &[th.text_dim, th.text],
        crate::theme::READ_TEXT,
    );
    // In a narrow header the word "In" goes first, then the source's
    // name is cut short (in full in the tooltip).
    if ui.available_width() >= 96.0 {
        ui.label(
            RichText::new(tr("In"))
                .size(10.0)
                .color(crate::theme::c(dim)),
        );
    }
    let room = (ui.available_width() - 2.0 * ui.spacing().button_padding.x - 2.0).max(10.0);
    let text = crate::track_views::elide(ui, &text, &egui::FontId::proportional(10.0), room);
    let mut act: Option<InputAct> = None;
    let r = ui.menu_button(RichText::new(text).size(10.0), |ui| {
        ui.set_min_width(220.0);
        if let Some(p) = source_menu(ui, inputs, &current, true) {
            act = Some(InputAct::Track(p));
        }
        ui.separator();
        let d = inputs.default.clone();
        // Right after the sources, so it is seen.
        ui.menu_button(RichText::new(tr("Set every track to\u{2026}")).strong(), |ui| {
            ui.set_min_width(220.0);
            if ui
                .button(format!("The default ({})", short(&d)))
                .on_hover_text(tr("Every audio track follows the default input"))
                .clicked()
            {
                act = Some(InputAct::All(None));
                ui.close_menu();
            }
            ui.separator();
            if let Some(Some(s)) = source_menu(ui, inputs, &current, false) {
                act = Some(InputAct::All(Some(s)));
            }
        })
        .response
        .on_hover_text(tr("Every audio track in this session records from one source (saved with the session)"));
        ui.menu_button(tr("Default input for AudiForm 2\u{2026}"), |ui| {
            ui.set_min_width(220.0);
            ui.label(RichText::new(tr("Every new track and every track on (default) records from:")).small().weak());
            if let Some(Some(s)) = source_menu(ui, inputs, &d, false) {
                act = Some(InputAct::Default(s));
            }
        })
        .response
        .on_hover_text(tr("Pick the default straight away (Mono 1 of your interface, say); kept when AudiForm 2 restarts. Also in Settings > Audio Devices."));
        if ui
            .add_enabled(
                !is_default,
                egui::Button::new(format!(
                    "Make \u{201c}{}\u{201d} the Default",
                    short(&current)
                )),
            )
            .on_hover_text(tr("Every track without its own input, and every new track, records from this; kept when AudiForm 2 restarts"))
            .on_disabled_hover_text(tr("This is the default input already"))
            .clicked()
        {
            act = Some(InputAct::DefaultFromTrack);
            ui.close_menu();
        }
    });
    r.response
        .on_hover_text(format!("Records from: {}", current.label()));
    if let Some(a) = act {
        apply_input(st, track, a, current);
    }
}

/// A track's input as its header shows it: "(default)" whenever the
/// source in use is the default one, whether the track follows the
/// default or picked the same source itself.
pub fn input_label(current: &RecordSource, is_default: bool) -> String {
    if is_default {
        format!("{} (default)", short(current))
    } else {
        short(current)
    }
}

/// What the track input menu asked for.
enum InputAct {
    /// This track's own source (None: follow the default).
    Track(Option<RecordSource>),
    /// This track's source becomes the default.
    DefaultFromTrack,
    /// A new default.
    Default(RecordSource),
    /// Every audio track to one source (None: all follow the default).
    All(Option<RecordSource>),
}

fn apply_input(st: &mut State, track: TrackId, act: InputAct, current: RecordSource) {
    let before = st.session.clone();
    let set = |st: &mut State, id: TrackId, s: Option<&RecordSource>| {
        if let Some(t) = st.session.track_mut(id) {
            t.record_from = s.map(source_line);
        }
    };
    let label = match act {
        InputAct::Track(s) => {
            set(st, track, s.as_ref());
            "Track Input"
        }
        InputAct::DefaultFromTrack => {
            st.rec_inputs.default = current;
            st.rec_inputs.save_default();
            set(st, track, None);
            "Track Input"
        }
        InputAct::Default(s) => {
            st.rec_inputs.default = s;
            st.rec_inputs.save_default();
            set(st, track, None);
            "Track Input"
        }
        InputAct::All(s) => {
            let ids: Vec<TrackId> = st
                .session
                .tracks
                .iter()
                .filter(|t| t.kind == af2_core::TrackKind::Audio)
                .map(|t| t.id)
                .collect();
            for id in ids {
                set(st, id, s.as_ref());
            }
            "Every Track's Input"
        }
    };
    st.rec_inputs.sync(&st.session.tracks);
    if st.session != before {
        st.commit_session(label, before);
    }
}

/// The default source, next to the Record button.
pub fn default_input(ui: &mut Ui, inputs: &mut RecordInputs) {
    let current = inputs.default.clone();
    let r = ui.menu_button(RichText::new("⏷").size(11.0), |ui| {
        ui.set_min_width(220.0);
        ui.label(RichText::new(tr("Record from")).strong());
        source_menu(ui, inputs, &current, false)
    });
    r.response.on_hover_text(format!(
        "Record from: {} (tracks can choose their own)",
        current.label()
    ));
    if let Some(Some(s)) = r.inner.flatten() {
        inputs.default = s;
        inputs.save_default();
    }
}

/// Settings > Audio Devices: AudiForm 2's default recording source (the
/// Record button's, and every track's that has no input of its own),
/// picked from the same list as the track menus and kept at once.
pub fn settings_default_input(ui: &mut Ui, inputs: &mut RecordInputs) {
    let current = inputs.default.clone();
    let r = ui.menu_button(format!("{} \u{25be}", current.label()), |ui| {
        ui.set_min_width(240.0);
        ui.label(RichText::new(tr("Make this the default input")).strong());
        source_menu(ui, inputs, &current, false)
    });
    r.response.on_hover_text(
        "AudiForm 2's default recording source: the Record button and every track \
         on (default) record from it. Saved straight away; tracks can still pick \
         their own in their In menu.",
    );
    if let Some(Some(s)) = r.inner.flatten() {
        inputs.default = s;
        inputs.save_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r_while_recording_punches_tracks_in_and_out() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.session.rate = 48_000;
        let t1 = st.session.tracks[0].id;
        let t2 = st.add_track_kind(af2_core::TrackKind::Audio);
        st.session.track_mut(t1).unwrap().armed = true;
        let srcs = begin(&mut st, RecordTarget::Track(t1, 10.0));
        assert_eq!(srcs.len(), 1);
        // 2 s in: arm track 2. 5 s in: disarm track 1. 6 s: track 2 off,
        // 7 s: back on (a second clip).
        assert!(st.rec_inputs.punch_at(t2, true, 2.0));
        assert!(st.rec_inputs.punch_at(t1, false, 5.0));
        assert!(st.rec_inputs.punch_at(t2, false, 6.0));
        assert!(st.rec_inputs.punch_at(t2, true, 7.0));
        // What draws live while recording: track 2's stretches, track 1
        // up to where it was punched out.
        let mut spans = st.rec_inputs.spans_of_take(0);
        spans.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(spans, vec![(t1, 0.0, Some(5.0)), (t2, 2.0, Some(6.0)), (t2, 7.0, None)]);
        let take = af2_engine::Take {
            source: af2_engine::RecordSource::Input,
            buf: af2_core::AudioBuffer::new(48_000, 1, 48_000 * 8),
            note: None, ready: None, copy: None,
        };
        finish(&mut st, vec![take], Some(RecordTarget::Track(t1, 10.0)));
        let spans = |id| {
            let mut v: Vec<(f64, f64, f64)> = st
                .session
                .tracks
                .iter()
                .find(|t| t.id == id)
                .unwrap()
                .clips
                .iter()
                .map(|c| (c.start, c.offset, c.length))
                .collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            v
        };
        let near = |a: &[(f64, f64, f64)], b: &[(f64, f64, f64)]| {
            a.len() == b.len()
                && a.iter().zip(b).all(|(x, y)| {
                    (x.0 - y.0).abs() < 1e-6 && (x.1 - y.1).abs() < 1e-6 && (x.2 - y.2).abs() < 1e-3
                })
        };
        assert!(near(&spans(t1), &[(10.0, 0.0, 5.0)]), "{:?}", spans(t1));
        assert!(near(&spans(t2), &[(12.0, 2.0, 4.0), (17.0, 7.0, 1.0)]), "{:?}", spans(t2));
    }

    #[test]
    fn arming_a_track_on_another_input_adds_it_to_the_take() {
        use af2_engine::{InputPick, RecordSource};
        let mono = |c: u16| RecordSource::Channels(InputPick { device: Some("SSL".into()), channels: vec![c] });
        let mut st = State::new();
        st.session.rate = 48_000;
        let t1 = st.session.tracks[0].id;
        let t2 = st.add_track_kind(af2_core::TrackKind::Audio);
        st.session.track_mut(t1).unwrap().armed = true;
        let srcs = begin(&mut st, RecordTarget::Track(t1, 10.0));
        assert_eq!(srcs, vec![RecordSource::Input]);
        st.rec_inputs.per_track.insert(t2, mono(1));
        // Without the engine adding it, input 2 isn't in the take.
        assert!(!st.rec_inputs.punch_at(t2, true, 3.0));
        // The engine took input 2 on as take 1: track 2 gets it from 3 s.
        st.rec_inputs.add_take(1, mono(1));
        assert!(st.rec_inputs.punch_at(t2, true, 3.0));
        assert_eq!(st.rec_inputs.spans_of_take(1), vec![(t2, 3.0, None)]);
        assert_eq!(st.rec_inputs.spans_of_take(0), vec![(t1, 0.0, None)]);
        let take = |s| af2_engine::Take { source: s, buf: af2_core::AudioBuffer::new(48_000, 1, 48_000 * 8), note: None, ready: None, copy: None };
        finish(&mut st, vec![take(RecordSource::Input), take(mono(1))], Some(RecordTarget::Track(t1, 10.0)));
        let clips = |id| -> Vec<(f64, f64, f64)> {
            st.session.tracks.iter().find(|t| t.id == id).unwrap().clips.iter().map(|c| (c.start, c.offset, c.length)).collect()
        };
        let c1 = clips(t1);
        let c2 = clips(t2);
        assert_eq!(c1.len(), 1);
        assert!((c1[0].0 - 10.0).abs() < 1e-6 && (c1[0].2 - 8.0).abs() < 1e-3, "{c1:?}");
        assert_eq!(c2.len(), 1);
        assert!((c2[0].0 - 13.0).abs() < 1e-6 && (c2[0].1 - 3.0).abs() < 1e-6 && (c2[0].2 - 5.0).abs() < 1e-3, "{c2:?}");
        assert_ne!(st.session.tracks[0].clips[0].media, st.session.tracks.iter().find(|t| t.id == t2).unwrap().clips[0].media);
    }

    #[test]
    fn a_take_at_another_rate_is_placed_at_once_and_converted_behind() {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.session.rate = 44_100;
        let tid = st.session.tracks[0].id;
        st.rec_inputs.plan = vec![vec![tid]];
        let mut buf = af2_core::AudioBuffer::new(48_000, 1, 48_000 * 3);
        for (i, v) in buf.channels[0].iter_mut().enumerate() {
            *v = ((i as f32) * 0.01).sin() * 0.3;
        }
        let take = af2_engine::Take { source: af2_engine::RecordSource::Input, buf, note: None, ready: None, copy: None };
        finish(&mut st, vec![take], Some(RecordTarget::Track(tid, 1.0)));
        // On the track straight away, at the take's own rate.
        let clip = &st.session.tracks[0].clips[0];
        assert!((clip.start - 1.0).abs() < 1e-9 && (clip.length - 3.0).abs() < 1e-3);
        let doc = st.docs.last().unwrap().id;
        let wait = std::time::Instant::now();
        while !st.take_saves.is_empty() && wait.elapsed().as_secs() < 30 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            poll_saves(&mut st);
        }
        let d = st.docs.iter().find(|d| d.id == doc).unwrap();
        assert_eq!(d.buf.rate, 44_100, "converted to the session's rate");
        assert!((d.duration() - 3.0).abs() < 1e-3);
        assert!(d.path.as_ref().is_some_and(|p| p.exists()), "and saved");
        let m = st.session.tracks[0].clips[0].media;
        assert_eq!(st.session.media(m).unwrap().rate, 44_100);
    }

    /// Where the time goes when a recording stops (AF2 issue: a freeze of
    /// seconds). `cargo test --release time_finishing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn time_finishing_a_long_take() {
        for session_rate in [48_000u32, 44_100] {
            let mut st = State::new();
            st.mode = crate::state::Mode::Multitrack;
            st.session.rate = session_rate;
            let frames = 48_000 * 120;
            let mut buf = af2_core::AudioBuffer::new(48_000, 2, frames);
            for ch in buf.channels.iter_mut() {
                for (i, v) in ch.iter_mut().enumerate() {
                    *v = ((i as f32) * 0.01).sin() * 0.3;
                }
            }
            let tid = st.session.tracks[0].id;
            st.rec_inputs.plan = vec![vec![tid]];
            let take = af2_engine::Take {
                source: af2_engine::RecordSource::Input,
                buf,
                note: None, ready: None, copy: None,
            };
            let t = std::time::Instant::now();
            finish(&mut st, vec![take], Some(RecordTarget::Track(tid, 0.0)));
            eprintln!("session {session_rate}: finish {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
            let t = std::time::Instant::now();
            st.rebuild_program();
            eprintln!("  rebuild_program {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
        }
    }

    fn rec_from(st: &State, id: TrackId) -> Option<String> {
        st.session
            .tracks
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.record_from.clone())
    }

    #[test]
    fn sources_save_and_read_back() {
        let p = InputPick {
            device: Some("SSL ASIO Driver 1".into()),
            channels: vec![0],
        };
        let pair = InputPick {
            device: Some("SSL ASIO Driver 1".into()),
            channels: vec![2, 3],
        };
        for s in [
            RecordSource::Input,
            RecordSource::Channels(p.clone()),
            RecordSource::Channels(pair),
            RecordSource::Channels(InputPick::whole(Some("SSL ASIO Driver 1".into()))),
            RecordSource::Channels(InputPick::whole(None)),
            RecordSource::SystemExceptSelf,
            RecordSource::System(None),
        ] {
            assert_eq!(parse_source(&source_line(&s), true), Some(s));
        }
        // No system sound where it can't be recorded.
        assert_eq!(parse_source("system", false), None);
    }

    #[test]
    fn every_track_can_be_set_to_one_input_in_one_undo_step_and_it_is_saved() {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        let a = st.session.add_track_of(af2_core::TrackKind::Audio);
        let b = st.session.add_track_of(af2_core::TrackKind::Audio);
        let m = st.session.add_track_of(af2_core::TrackKind::Midi);
        let mono1 = RecordSource::Channels(InputPick {
            device: Some("SSL ASIO Driver 1".into()),
            channels: vec![0],
        });
        let cur = st.rec_inputs.default.clone();
        apply_input(&mut st, a, InputAct::All(Some(mono1.clone())), cur.clone());
        for id in [a, b] {
            assert_eq!(st.rec_inputs.source_for(id), &mono1);
            assert!(rec_from(&st, id).is_some());
        }
        // MIDI tracks don't record audio.
        assert!(rec_from(&st, m).is_none());
        st.undo();
        st.rec_inputs.sync(&st.session.tracks);
        assert!(st.session.tracks.iter().all(|t| t.record_from.is_none()));
        assert_eq!(st.rec_inputs.source_for(a), &st.rec_inputs.default);
        // One track's own, then back to following the default.
        apply_input(
            &mut st,
            b,
            InputAct::Track(Some(mono1.clone())),
            cur.clone(),
        );
        assert_eq!(st.rec_inputs.source_for(b), &mono1);
        apply_input(&mut st, b, InputAct::Track(None), cur);
        assert!(rec_from(&st, b).is_none());
    }

    #[test]
    fn a_default_picked_from_the_track_menu_is_remembered() {
        let mut st = State::new();
        let a = st.session.add_track_of(af2_core::TrackKind::Audio);
        let mono1 = RecordSource::Channels(InputPick {
            device: Some("SSL ASIO Driver 1".into()),
            channels: vec![0],
        });
        let cur = st.rec_inputs.default.clone();
        apply_input(&mut st, a, InputAct::Default(mono1.clone()), cur);
        assert_eq!(st.rec_inputs.default, mono1);
        assert_eq!(RecordInputs::load().default, mono1, "kept between runs");
        // Put the test profile back.
        st.rec_inputs.default = RecordSource::Input;
        st.rec_inputs.save_default();
    }

    #[test]
    fn a_four_input_take_spreads_every_input_left_to_right() {
        let m = inputs_map(4);
        assert_eq!(m.len(), 4);
        assert!(m[0].left > 0.6 && m[0].right.abs() < 1e-6);
        assert!(m[3].right > 0.6 && m[3].left.abs() < 1e-6);
        assert!(
            m.iter().all(|s| s.left + s.right > 0.5),
            "every input heard"
        );
        let power: f32 = m.iter().map(|s| s.left * s.left + s.right * s.right).sum();
        assert!((power - 2.0).abs() < 1e-4);
    }

    #[test]
    fn an_input_channels_default_is_kept_between_runs() {
        let p = InputPick {
            device: Some("SSL 2+ (ASIO)".into()),
            channels: vec![0],
        };
        assert_eq!(parse_channels(&channels_line(&p)), Some(p));
        let q = InputPick {
            device: None,
            channels: vec![2, 3],
        };
        assert_eq!(parse_channels(&channels_line(&q)), Some(q));
        assert_eq!(parse_channels("input"), None);
        assert_eq!(parse_channels("channels\tx\t"), None);
    }

    #[test]
    fn a_whole_device_is_one_input_saved_with_the_track_and_as_the_default() {
        let ssl = DeviceInfo {
            name: "SSL ASIO Driver 1".into(),
            channels: 4,
        };
        assert_eq!(whole_device_label(&ssl), "SSL ASIO Driver 1 (4 in)");
        let whole = RecordSource::Channels(InputPick::whole(Some(ssl.name.clone())));
        assert_eq!(short(&whole), "SSL ASIO Driver 1");
        assert_eq!(whole.label(), "SSL ASIO Driver 1: All inputs");
        assert_eq!(source_line(&whole), "device\tSSL ASIO Driver 1");
        // Every track, through Set every track to.
        let mut st = State::new();
        let a = st.session.add_track_of(af2_core::TrackKind::Audio);
        let b = st.session.add_track_of(af2_core::TrackKind::Audio);
        let cur = st.rec_inputs.default.clone();
        apply_input(&mut st, a, InputAct::All(Some(whole.clone())), cur.clone());
        for id in [a, b] {
            assert_eq!(st.rec_inputs.source_for(id), &whole);
            assert_eq!(
                rec_from(&st, id).as_deref(),
                Some("device\tSSL ASIO Driver 1")
            );
        }
        // Not mixed up with one channel of the same device.
        let mono1 = RecordSource::Channels(InputPick {
            device: Some(ssl.name.clone()),
            channels: vec![0],
        });
        assert!(!same_source(&whole, &mono1));
        // As AudiForm 2's default: the default's file holds the same line
        // and load() reads it with parse_source (not written here, so
        // this test can't race the one that does).
        assert_eq!(parse_source(&source_line(&whole), false), Some(whole));
    }

    #[test]
    fn a_picked_stereo_pair_or_device_is_never_folded_to_mono() {
        let pair = RecordSource::Channels(InputPick {
            device: Some("SSL ASIO Driver 1".into()),
            channels: vec![0, 1],
        });
        assert!(!folds_to_mono(&pair));
        assert!(!folds_to_mono(&RecordSource::Channels(InputPick::whole(
            None
        ))));
        assert!(folds_to_mono(&RecordSource::Input));
    }

    #[test]
    fn a_stereo_pair_take_goes_on_its_track_left_and_right() {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        st.session.rate = 48_000;
        let t = st.session.add_track_of(af2_core::TrackKind::Audio);
        st.rec_inputs.plan = vec![vec![t]];
        let n = 4800;
        // A mic on input 1 only: input 2 open and silent.
        let left: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let take = Take {
            source: RecordSource::Channels(InputPick {
                device: Some("SSL ASIO Driver 1".into()),
                channels: vec![0, 1],
            }),
            buf: AudioBuffer {
                rate: 48_000,
                channels: vec![af2_core::Chan::from(left.clone()), af2_core::Chan::from(vec![0.0; n])],
            },
            note: None, ready: None, copy: None,
        };
        finish(&mut st, vec![take], Some(RecordTarget::Track(t, 0.0)));
        let d = st.docs.last().unwrap();
        assert_eq!(d.buf.num_channels(), 2, "kept stereo");
        assert_eq!(d.buf.channels[0], left, "input 1 on the left");
        assert!(
            d.buf.channels[1].iter().all(|&s| s == 0.0),
            "input 2 on the right"
        );
        let clips = st
            .session
            .tracks
            .iter()
            .find(|x| x.id == t)
            .map(|x| x.clips.len());
        assert_eq!(clips, Some(1), "placed on its track");
    }

    #[test]
    fn a_four_channel_take_writes_and_reads_back_as_wav_and_flac() {
        let dir = std::env::temp_dir().join(format!("af2-4ch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut b = AudioBuffer::new(48_000, 4, 4800);
        for (k, c) in b.channels.iter_mut().enumerate() {
            for (i, s) in c.iter_mut().enumerate() {
                *s = ((i as f32) * 0.01 * (k as f32 + 1.0)).sin() * 0.25;
            }
        }
        for name in ["take.flac", "take.wav"] {
            let p = dir.join(name);
            crate::new_dialogs::write_lossless(&p, &b, 24).unwrap();
            let back = af2_io::decode_file(&p).unwrap();
            assert_eq!(back.num_channels(), 4, "{name}");
            assert_eq!(back.frames(), 4800, "{name}");
            // Channel 4 is input 4 (within 24-bit rounding).
            assert!(
                (back.channels[3][100] - b.channels[3][100]).abs() < 1e-4,
                "{name}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mic_in_one_input_of_a_stereo_interface_records_mono() {
        let n = 1000;
        let sig: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let hiss: Vec<f32> = (0..n)
            .map(|i| if i % 2 == 0 { 0.0001 } else { -0.0001 })
            .collect();
        let b = |l: &Vec<f32>, r: &Vec<f32>| AudioBuffer {
            rate: 48_000,
            channels: vec![af2_core::Chan::from(l.clone()), af2_core::Chan::from(r.clone())],
        };
        // Input 1 only (input 2 open, with a little hiss): the left, mono.
        assert_eq!(
            mono_if_one_sided(&b(&sig, &hiss)).unwrap().channels,
            vec![sig.clone()]
        );
        // Input 2 only: the right.
        assert_eq!(
            mono_if_one_sided(&b(&hiss, &sig)).unwrap().channels,
            vec![sig.clone()]
        );
        // The same on both sides: one of them.
        assert_eq!(mono_if_one_sided(&b(&sig, &sig)).unwrap().num_channels(), 1);
        // Real stereo, silence, and mono takes stay as they are.
        let other: Vec<f32> = (0..n).map(|i| (i as f32 * 0.07).cos() * 0.3).collect();
        assert!(mono_if_one_sided(&b(&sig, &other)).is_none());
        assert!(mono_if_one_sided(&b(&hiss, &hiss)).is_none());
        assert!(mono_if_one_sided(&AudioBuffer {
            rate: 48_000,
            channels: vec![af2_core::Chan::from(sig)]
        })
        .is_none());
    }
    use af2_core::AudioBuffer;

    fn app(pid: u32, name: &str, active: bool) -> RecordSource {
        RecordSource::App(AudioApp {
            pid,
            name: name.into(),
            exe: format!("{name}.exe"),
            active,
        })
    }

    #[test]
    fn tracks_sharing_a_source_share_one_capture() {
        let mut per = HashMap::new();
        per.insert(2, app(10, "Game", true));
        per.insert(3, app(20, "Discord", true));
        // Same app, seen while idle: still the same capture.
        per.insert(4, app(10, "Game", false));
        let default = RecordSource::Input;
        let plan = plan_sources(&[1, 2, 3, 4, 5], |t| {
            per.get(&t).cloned().unwrap_or(default.clone())
        });
        let shape: Vec<(String, Vec<TrackId>)> =
            plan.iter().map(|(s, t)| (s.label(), t.clone())).collect();
        assert_eq!(
            shape,
            vec![
                ("Microphone / line in".to_string(), vec![1, 5]),
                ("Game".to_string(), vec![2, 4]),
                ("Discord".to_string(), vec![3]),
            ]
        );
    }

    #[test]
    fn system_and_except_self_are_different_captures() {
        let plan = plan_sources(&[1, 2], |t| {
            if t == 1 {
                RecordSource::SystemExceptSelf
            } else {
                RecordSource::System(None)
            }
        });
        assert_eq!(plan.len(), 2);
    }

    #[test]
    fn a_track_on_the_default_source_says_default_however_it_got_there() {
        let mono = |c: u16| {
            RecordSource::Channels(InputPick {
                device: None,
                channels: vec![c],
            })
        };
        let mut st = State::new();
        st.rec_inputs.default = mono(0);
        let a = st.add_track_kind(af2_core::TrackKind::Audio);
        let b = st.add_track_kind(af2_core::TrackKind::Audio);
        let c = st.add_track_kind(af2_core::TrackKind::Audio);
        // a follows the default; b picked Mono 1 itself; c picked Mono 2.
        st.session.track_mut(b).unwrap().record_from = Some(source_line(&mono(0)));
        st.session.track_mut(c).unwrap().record_from = Some(source_line(&mono(1)));
        st.rec_inputs.sync(&st.session.tracks);
        let label = |id: TrackId| {
            let inputs = &st.rec_inputs;
            let cur = inputs.source_for(id).clone();
            input_label(&cur, same_source(&cur, &inputs.default))
        };
        assert_eq!(label(a), "Mono 1 (default)");
        assert_eq!(
            label(b),
            "Mono 1 (default)",
            "the same source reads the same"
        );
        assert_eq!(label(c), "Mono 2");
    }

    #[test]
    fn long_names_are_clipped() {
        assert_eq!(clip("Discord", 18), "Discord");
        assert_eq!(clip("Steam game: Baldur's Gate 3", 12), "Steam game:…");
    }

    #[test]
    fn take_names_say_where_system_audio_came_from() {
        assert_eq!(take_name(3, &RecordSource::Input), "Recording 3");
        assert_eq!(
            take_name(4, &app(1, "Discord", true)),
            "Recording 4 (Discord)"
        );
    }

    #[test]
    fn empty_takes_resample_safely() {
        let b = AudioBuffer {
            rate: 44_100,
            channels: vec![af2_core::Chan::from(vec![0.0; 441]), af2_core::Chan::from(vec![0.0; 441])],
        };
        let r = af2_dsp::resample::resample(&b, 48_000);
        assert_eq!(r.rate, 48_000);
        assert_eq!(r.num_channels(), 2);
        assert!((r.frames() as i64 - 480).abs() <= 1);
    }
}

#[cfg(test)]
mod into_file_tests {
    use super::*;

    fn tone(rate: u32, ch: usize, frames: usize, v: f32) -> AudioBuffer {
        let mut b = AudioBuffer::new(rate, ch, frames);
        for c in &mut b.channels {
            c.fill(v);
        }
        b
    }

    #[test]
    fn armed_audio_tracks_with_monitor_on_are_heard_in_the_multitrack_only() {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        let a = st.session.add_track_of(af2_core::TrackKind::Audio);
        let b = st.session.add_track_of(af2_core::TrackKind::Audio);
        let m = st.session.add_track_of(af2_core::TrackKind::Midi);
        for id in [a, b, m] {
            let t = st.session.track_mut(id).unwrap();
            t.monitor = true;
            t.armed = id != b;
        }
        let pick = af2_engine::InputPick {
            device: Some("SSL 2+ ASIO".into()),
            channels: vec![0],
        };
        st.rec_inputs
            .per_track
            .insert(a, RecordSource::Channels(pick.clone()));
        let lanes = monitor_lanes(&st);
        // b waits for its arm; MIDI tracks don't take audio in.
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].track, a);
        assert_eq!(lanes[0].source, RecordSource::Channels(pick));
        st.session.track_mut(a).unwrap().monitor = false;
        assert!(monitor_lanes(&st).is_empty());
        st.session.track_mut(a).unwrap().monitor = true;
        st.mode = Mode::Waveform;
        assert!(monitor_lanes(&st).is_empty());
    }

    #[test]
    fn record_with_no_file_asks_for_its_format_first() {
        let mut st = State::new();
        st.mode = Mode::Waveform;
        st.start_recording();
        assert!(
            !st.is_recording(),
            "nothing records before the file is made"
        );
        assert!(
            st.new_file_ui.as_ref().is_some_and(|d| d.record_after),
            "the New Audio File dialog, to record"
        );
    }

    #[test]
    fn a_four_input_take_gives_a_stereo_file_its_first_two_inputs() {
        let mut take = tone(48_000, 4, 100, 0.0);
        for (k, c) in take.channels.iter_mut().enumerate() {
            c.fill(k as f32 + 1.0);
        }
        let fitted = fit_take(take, 48_000, 2);
        assert_eq!(fitted.num_channels(), 2);
        assert_eq!((fitted.channels[0][5], fitted.channels[1][5]), (1.0, 2.0));
    }

    #[test]
    fn takes_are_fitted_to_the_file() {
        let up = fit_take(tone(48_000, 1, 480, 0.5), 48_000, 2);
        assert_eq!(up.num_channels(), 2);
        assert!(
            up.channels.iter().all(|c| c.iter().all(|&s| s == 0.5)),
            "mono to both sides"
        );
        let mut st = tone(48_000, 2, 480, 0.0);
        st.channels[0].fill(1.0);
        let down = fit_take(st, 48_000, 1);
        assert_eq!(down.num_channels(), 1);
        assert!((down.channels[0][10] - 0.5).abs() < 1e-6, "sides averaged");
        let re = fit_take(tone(48_000, 2, 48_000, 0.25), 88_200, 2);
        assert_eq!(re.rate, 88_200);
        assert!((re.frames() as i64 - 88_200).abs() < 200, "{}", re.frames());
    }

    /// A take as it comes without anything worked out.
    fn plain(buf: AudioBuffer) -> Take {
        Take { source: RecordSource::Input, buf, note: None, ready: None, copy: None }
    }

    fn settle(st: &mut State) {
        let t = std::time::Instant::now();
        while !st.file_takes.is_empty() || st.lost_takes.is_some() {
            assert!(t.elapsed().as_secs() < 60);
            std::thread::sleep(std::time::Duration::from_millis(5));
            poll_saves(st);
        }
    }

    #[test]
    fn a_long_take_goes_into_a_file_without_holding_the_window() {
        let n = AT_ONCE;
        let mut st = State::new();
        // An empty file at the take's rate: there at once, four inputs
        // giving a stereo file its first two.
        let id = st.add_doc("Empty".into(), None, AudioBuffer::new(48_000, 2, 0));
        let mut four = tone(48_000, 4, n, 0.0);
        for (k, c) in four.channels.iter_mut().enumerate() {
            c.fill((k + 1) as f32 / 8.0);
        }
        let ready = Some(ready_for(&four));
        assert!(take_into_file(&mut st, id, 0.0, Take { ready, ..plain(four) }));
        assert!(st.file_takes.is_empty());
        let d = st.docs.iter().find(|d| d.id == id).unwrap();
        assert_eq!((d.buf.frames(), d.buf.num_channels()), (n, 2));
        assert_eq!((d.buf.channels[0].at(9), d.buf.channels[1].at(9)), (Some(0.125), Some(0.25)));
        assert!(*d.peaks == af2_dsp::Peaks::build(&d.buf));

        // Over a full file: worked out behind, one undo step.
        let id = st.add_doc("Full".into(), None, tone(48_000, 1, 48_000, 0.1));
        assert!(take_into_file(&mut st, id, 0.5, plain(tone(48_000, 1, n + 1, 0.9))));
        assert_eq!(st.file_takes.len(), 1);
        assert!(st.docs.iter().any(|d| d.id == id && d.dirty), "closing asks first");
        settle(&mut st);
        let d = st.docs.iter_mut().find(|d| d.id == id).unwrap();
        assert_eq!(d.buf.frames(), 24_000 + n + 1);
        assert_eq!((d.buf.channels[0].at(1_000), d.buf.channels[0].at(30_000)), (Some(0.1), Some(0.9)));
        assert!(d.undo());
        assert_eq!(d.buf.frames(), 48_000);

        // Edited before the take was in: nothing is lost on either side.
        assert!(take_into_file(&mut st, id, 0.0, plain(tone(48_000, 1, n + 1, 0.9))));
        let d = st.docs.iter_mut().find(|d| d.id == id).unwrap();
        d.set_buffer("Edit", tone(48_000, 1, 100, 0.3));
        let files = st.docs.len();
        settle(&mut st);
        assert_eq!(st.docs.len(), files + 1);
        assert_eq!(st.docs.iter().find(|d| d.id == id).unwrap().buf.frames(), 100);
        assert_eq!(st.docs.last().unwrap().buf.frames(), n + 1);
        assert!(st.docs.last().unwrap().dirty);
    }

    #[test]
    fn a_take_left_by_a_crash_is_saved_with_the_recordings() {
        let dir = std::env::temp_dir().join(format!("af2-lost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // What a crashed run leaves: the head, then the samples.
        let mut b = b"AF2TAKE1".to_vec();
        b.extend(48_000u32.to_le_bytes());
        b.extend(2u32.to_le_bytes());
        for i in 0..96_000 {
            b.extend((((i % 100) as f32) / 256.0).to_le_bytes());
        }
        let lost = dir.join("1800000000-1-0.af2take");
        std::fs::write(&lost, &b).unwrap();
        let junk = dir.join("1800000001-1-0.af2take");
        std::fs::write(&junk, b"something else entirely").unwrap();
        let found = af2_engine::safety::find(&dir);
        assert_eq!(found.len(), 2);
        let got: Vec<_> = bring_back(found, dir.join("recordings")).iter().collect();
        assert_eq!(got.len(), 1);
        let p = got[0].as_ref().unwrap();
        assert_eq!(p.file_name().unwrap(), "Recovered recording 1800000000.flac");
        let back = af2_io::decode_file(p).unwrap();
        assert_eq!((back.frames(), back.num_channels()), (48_000, 2));
        assert_eq!(back.channels[1].at(0), Some(1.0 / 256.0));
        assert!(!lost.exists(), "saved, so the copy went");
        assert!(junk.exists(), "not a take: left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_file_takes_the_whole_take_and_a_full_one_is_recorded_over() {
        let mut st = State::new();
        let id = st.add_doc("Untitled".into(), None, AudioBuffer::new(88_200, 2, 0));
        assert!(take_into_file(
            &mut st,
            id,
            0.0,
            plain(tone(48_000, 2, 48_000, 0.5))
        ));
        let d = st.docs.iter().find(|d| d.id == id).unwrap();
        assert_eq!(d.buf.rate, 88_200, "the file keeps its rate");
        assert!((d.buf.frames() as i64 - 88_200).abs() < 200);
        assert_eq!(st.current, Some(id));

        // A 1 s file, recorded over from 0.5 s with 1 s: 1.5 s, the first
        // half kept.
        let id2 = st.add_doc("Full".into(), None, tone(48_000, 1, 48_000, 0.1));
        assert!(take_into_file(
            &mut st,
            id2,
            0.5,
            plain(tone(48_000, 1, 48_000, 0.9))
        ));
        let d = st.docs.iter_mut().find(|d| d.id == id2).unwrap();
        assert_eq!(d.buf.frames(), 72_000);
        assert_eq!(d.buf.channels[0][1_000], 0.1);
        assert_eq!(d.buf.channels[0][30_000], 0.9);
        assert_eq!(d.buf.channels[0][71_000], 0.9);
        // One undo step back to the original.
        assert!(d.undo());
        assert_eq!(d.buf.frames(), 48_000);
    }

    #[test]
    fn a_take_saves_in_the_background_and_the_file_gets_its_path() {
        let mut st = State::new();
        let id = st.add_doc("Recording 1".into(), None, tone(48_000, 2, 48_000, 0.25));
        let dir = std::env::temp_dir().join(format!("af2-takesave-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("take.flac");
        save_in_background(&mut st, id, path.clone(), 24, None);
        assert_eq!(
            st.docs.iter().find(|d| d.id == id).unwrap().path,
            None,
            "open at once"
        );
        for _ in 0..200 {
            poll_saves(&mut st);
            if st.take_saves.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(st.take_saves.is_empty());
        assert_eq!(
            st.docs.iter().find(|d| d.id == id).unwrap().path.as_deref(),
            Some(path.as_path())
        );
        assert!(path.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Records a second for real through the machine's audio device with a
/// file open in the Waveform editor, the way Shift+Space does, and checks
/// the take went into that file. Run with --ignored (needs a device).
#[cfg(test)]
mod live_record_check {
    use super::*;

    #[test]
    #[ignore]
    fn shift_space_records_into_the_open_file() {
        let mut st = State::new();
        if st.engine.is_none() {
            eprintln!("no audio device");
            return;
        }
        let id = st.add_doc("Song".into(), None, AudioBuffer::new(48_000, 2, 48_000 * 3));
        st.current = Some(id);
        st.mode = Mode::Waveform;
        let before = st.docs.len();
        st.start_recording();
        eprintln!(
            "target after start: {:?}, recording {}",
            st.recording_target,
            st.is_recording()
        );
        let t0 = std::time::Instant::now();
        while t0.elapsed().as_secs_f64() < 1.2 {
            st.tick();
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        eprintln!("target before stop: {:?}", st.recording_target);
        st.stop_recording();
        eprintln!(
            "docs {} -> {}; current {:?}; song frames {}",
            before,
            st.docs.len(),
            st.current,
            st.docs
                .iter()
                .find(|d| d.id == id)
                .map_or(0, |d| d.buf.frames())
        );
        assert_eq!(st.docs.len(), before, "no new file");
    }
}
