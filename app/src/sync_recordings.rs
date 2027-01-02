// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Sync Recordings: two versions of one recording, from different tapes or
//! transfers, brought into step. One stays as it is; a copy of the other is
//! made that follows it all the way through (`af2_dsp::sync` finds how, and
//! plays it so). In the Multitrack editor it works on two clips and puts
//! the copy on a track of its own, in the Waveform editor on two open
//! files. What was there is never changed, unless both are to be cut to
//! the stretch they share: then the first is cut too, as an undo step.

use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use af2_core::time::format_time;
use af2_core::{AudioBuffer, ClipId, MediaId, Range, TrackKind};
use af2_dsp::align::{self, Common, Phase, PHASE_STEPS};
use af2_dsp::sync::{analyse, render, Sync, SyncError, ANALYSE_STEPS};
use af2_dsp::watch::Watch;
use af2_dsp::Peaks;
use egui::RichText;

use crate::i18n::tr;
use crate::state::{DocId, Mode, State};
use crate::theme::c;

const LABEL: &str = "Sync Recordings";
const CUT: &str = "Crop";

/// Below this much confidence a moment of the map counts as filled in.
const UNSURE: f32 = 0.3;
/// Cuts and filled-in stretches listed one by one, at most.
const LISTED: usize = 6;
/// A WAV file holds no more than this.
const MOST_BYTES: usize = 4_000_000_000;

/// One of the two: an audio clip of the session, or an open file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Clip(ClipId),
    File(DocId),
}

/// The dialog and the work under way.
pub struct Dialog {
    open: bool,
    clips: bool,
    /// The one that stays as it is, and the one brought into step with it.
    keep: Option<Item>,
    moved: Option<Item>,
    /// Clips: mute the clip the copy was made of.
    mute: bool,
    /// Files: the copy starts and ends where the other file does.
    trim: bool,
    /// Take the fixed difference in phase out of the copy.
    phase: bool,
    /// Cut both to the stretch they share.
    both: bool,
    job: Option<Job>,
    /// What came of the last run, line by line; Err: why nothing did.
    said: Option<Result<Vec<String>, String>>,
}

impl Default for Dialog {
    fn default() -> Self {
        Dialog {
            open: false,
            clips: false,
            keep: None,
            moved: None,
            mute: true,
            trim: true,
            phase: true,
            both: false,
            job: None,
            said: None,
        }
    }
}

impl Dialog {
    pub fn running(&self) -> bool {
        self.job.is_some()
    }
}

/// Where the copy goes.
enum Place {
    /// Beside the clip `keep`, for the clip `moved`; with the media they
    /// played when the work began.
    Clips { keep: (ClipId, MediaId), moved: (ClipId, MediaId), mute: bool },
    /// With `both`, the reference and the audio it had when the work began,
    /// to cut it as well.
    File { both: Option<(DocId, Arc<AudioBuffer>)> },
}

struct Job {
    keep: String,
    moved: String,
    place: Place,
    find: Arc<Watch>,
    play: Arc<Watch>,
    turn: Arc<Watch>,
    rx: Receiver<Result<Made, SyncError>>,
}

/// The copy: `buf` starts `from` seconds into the reference.
struct Made {
    sync: Sync,
    buf: AudioBuffer,
    peaks: Peaks,
    from: f64,
    /// Asked for: what was found of the phase; what the two share.
    phase: Option<Option<Phase>>,
    /// Lining up the phase moves peaks: how far over full scale they are
    /// now, in dB, when they are.
    over: Option<f64>,
    common: Option<Option<Common>>,
    path: Option<std::path::PathBuf>,
    /// Why it could not be written, when it could not.
    unsaved: Option<String>,
}

fn choices(st: &State, clips: bool) -> Vec<(Item, String)> {
    if clips {
        let clips = st.session.tracks.iter().flat_map(|t| t.clips.iter().map(move |c| (t, c)));
        clips.map(|(t, c)| (Item::Clip(c.id), format!("{} ({})", c.name, t.name))).collect()
    } else {
        st.docs.iter().map(|d| (Item::File(d.id), d.name.clone())).collect()
    }
}

fn doc_of(st: &State, it: Item) -> Option<DocId> {
    match it {
        Item::File(d) => st.doc_by_id(d).map(|d| d.id),
        Item::Clip(id) => {
            let (ti, ci) = st.session.find_clip(id)?;
            st.media_docs.get(&st.session.tracks[ti].clips[ci].media).copied()
        }
    }
}

/// Opens the dialog: on the picked clips in the Multitrack editor, else on
/// the picked files.
pub fn open(st: &mut State) {
    let enough = st.session.tracks.iter().map(|t| t.clips.len()).sum::<usize>() > 1;
    open_on(st, st.mode == Mode::Multitrack && enough);
}

/// Opens the dialog on the files picked in the Files panel.
pub fn open_files(st: &mut State) {
    open_on(st, false);
}

fn open_on(st: &mut State, clips: bool) {
    st.sync_rec.open = true;
    if st.sync_rec.running() {
        return;
    }
    let all = choices(st, clips);
    // The one picked first stays; the one clicked last follows it.
    let picked: Vec<Item> = if clips {
        crate::clip_ops::selected(st).into_iter().map(Item::Clip).collect()
    } else {
        let order: Vec<DocId> = st.docs.iter().map(|d| d.id).collect();
        let mut v = st.files_ui.picked_in(&order);
        if v.len() < 2 {
            v = st.current.into_iter().collect();
        } else {
            v.reverse();
        }
        v.into_iter().map(Item::File).collect()
    };
    let mut order: Vec<Item> = picked.into_iter().filter(|p| all.iter().any(|a| a.0 == *p)).collect();
    order.extend(all.iter().map(|a| a.0));
    let moved = order.first().copied();
    let other = |it: &&Item| Some(**it) != moved && doc_of(st, **it) != moved.and_then(|m| doc_of(st, m));
    let keep = order.iter().find(other).copied();
    let d = &mut st.sync_rec;
    (d.clips, d.moved, d.keep, d.said) = (clips, moved, keep, None);
}

/// Why the two can't be synced as they are, in plain words.
fn trouble(st: &State, keep: Option<Item>, moved: Option<Item>) -> Option<String> {
    let (Some(keep), Some(moved)) = (keep, moved) else {
        return Some(tr("Open or add both recordings first.").to_string());
    };
    let (Some(a), Some(b)) = (doc_of(st, keep), doc_of(st, moved)) else {
        return Some(tr("The audio for one of the recordings is missing.").to_string());
    };
    if a == b {
        return Some(tr("The reference and target must be different recordings.").to_string());
    }
    for it in [keep, moved] {
        let Item::Clip(id) = it else { continue };
        let (ti, ci) = st.session.find_clip(id)?;
        let p = &st.session.tracks[ti].clips[ci].props;
        if p.stretch.mode != af2_core::session::StretchMode::Off || p.reversed || p.notes.is_some() {
            return Some(tr!(
                "{0} is stretched, reversed or pitch-edited. Bounce its track first, then sync the bounced clip.",
                st.session.tracks[ti].clips[ci].name
            ));
        }
    }
    None
}

/// Whether the session plays the file `it`: cutting its start off would
/// move what its clips play.
fn in_session(st: &State, it: Option<Item>) -> bool {
    let Some(Item::File(id)) = it else { return false };
    let mut clips = st.session.tracks.iter().flat_map(|t| &t.clips);
    clips.any(|c| st.media_docs.get(&c.media) == Some(&id))
}

/// What to do besides bringing the copy into step.
#[derive(Clone, Copy)]
struct Wish {
    /// Files: keep all the copy has, also outside the reference.
    whole: bool,
    phase: bool,
    /// Find the stretch both share.
    both: bool,
}

fn start(st: &mut State) {
    let d = &st.sync_rec;
    let (Some(keep), Some(moved)) = (d.keep, d.moved) else { return };
    if d.running() || trouble(st, Some(keep), Some(moved)).is_some() {
        return;
    }
    let buffer = |it| doc_of(st, it).and_then(|d| st.doc_by_id(d)).map(|d| (d.name.clone(), d.buf.clone()));
    let (Some((keep_name, a)), Some((moved_name, b))) = (buffer(keep), buffer(moved)) else {
        return;
    };
    let (place, shift) = match (keep, moved) {
        (Item::Clip(k), Item::Clip(m)) => {
            let clip = |id| st.session.find_clip(id).map(|(t, c)| &st.session.tracks[t].clips[c]);
            let (Some(kc), Some(mc)) = (clip(k), clip(m)) else { return };
            let place = Place::Clips { keep: (k, kc.media), moved: (m, mc.media), mute: d.mute };
            (place, Some(kc.start - kc.offset))
        }
        (Item::File(k), _) if d.both && !in_session(st, Some(keep)) => (Place::File { both: Some((k, a.clone())) }, None),
        _ => (Place::File { both: None }, None),
    };
    let both = d.both && !matches!(place, Place::File { both: None });
    let wish = Wish { whole: both || !d.trim, phase: d.phase, both };
    let to_play = b.frames() * b.num_channels() * if d.phase { 2 } else { 1 };
    let (find, play) = (Arc::new(Watch::new(ANALYSE_STEPS)), Arc::new(Watch::new(to_play)));
    let turn = Arc::new(Watch::new(if d.phase { PHASE_STEPS } else { 0 }));
    let (tx, rx) = channel();
    let (f2, p2, t2, name) = (find.clone(), play.clone(), turn.clone(), copy_name(&moved_name));
    std::thread::spawn(move || {
        let _ = tx.send(make(&a, &b, shift, wish, &name, [&f2, &p2, &t2]));
    });
    st.sync_rec.said = None;
    st.sync_rec.job = Some(Job { keep: keep_name, moved: moved_name, place, find, play, turn, rx });
}

fn copy_name(name: &str) -> String {
    let stem = std::path::Path::new(name)
        .file_stem()
        .map_or_else(|| name.to_string(), |s| s.to_string_lossy().into_owned());
    tr!("{0} synced", stem)
}

/// Finds the map and plays `b` through it. For clips `shift` is where the
/// reference's own start lies on the timeline.
fn make(
    a: &AudioBuffer,
    b: &AudioBuffer,
    shift: Option<f64>,
    wish: Wish,
    name: &str,
    [find, play, turn]: [&Watch; 3],
) -> Result<Made, SyncError> {
    let sync = analyse(a, b, find)?;
    let rate = b.rate as f64;
    let (first, last) = (sync.map.back(0.0), sync.map.back(b.duration_secs()));
    // Samples of a copy that is cut later fall on samples of the reference.
    let grid = align::grid(a.rate, b.rate);
    // One song out of an album, to be cut: the rest need not be played.
    let song = wish.both && sync.found.is_some_and(|f| !f.in_reference);
    let (from, to) = match shift {
        // Samples of the copy fall on whole samples of the timeline, so it
        // plays untouched there.
        Some(s) => (((first + s) * rate).floor() / rate - s, last),
        None if song => ((first.max(0.0) * grid).floor() / grid, last.min(a.duration_secs())),
        None if wish.whole => ((first * grid).floor() / grid, last),
        None => (0.0, a.duration_secs()),
    };
    let mut buf = render(b, &sync.map, from, to, play);
    if play.stopped() {
        return Err(SyncError::Stopped);
    }
    if sync.inverted {
        for ch in &mut buf.channels {
            ch.iter_mut().for_each(|v| *v = -*v);
        }
    }
    let common = wish.both.then(|| align::common(a, &buf, from, &sync));
    let mut phase = None;
    if wish.phase {
        let found = align::phase(a, &buf, from, &sync, turn);
        if let Some(p) = found.as_ref().filter(|p| p.any()) {
            p.apply(&mut buf, play);
        }
        if turn.stopped() || play.stopped() {
            return Err(SyncError::Stopped);
        }
        phase = Some(found);
    }
    let top = buf.channels.iter().flat_map(|c| c.iter()).fold(0.0f32, |m, v| m.max(v.abs()));
    let over = (phase.is_some() && top > 1.0).then(|| 20.0 * (top as f64).log10());
    let (mut path, mut unsaved) = (None, None);
    if shift.is_some() && buf.frames() * buf.num_channels() * 4 < MOST_BYTES {
        // A clip's audio is a file, as a bounce's is, so the session finds
        // it again.
        let dir = crate::state::data_dir().join("bounces");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let p = dir.join(format!("{} {stamp}.wav", af2_io::export::safe_file_name(name)));
        match af2_io::write_wav(&p, &buf, af2_io::WavFormat::Float32) {
            Ok(()) => path = Some(p),
            Err(e) => {
                let _ = std::fs::remove_file(&p);
                unsaved = Some(e);
            }
        }
    }
    let peaks = Peaks::build(&buf);
    Ok(Made { sync, buf, peaks, from, phase, over, common, path, unsaved })
}

/// Picks up a finished run (called every frame).
pub fn poll(st: &mut State) {
    let Some(job) = &st.sync_rec.job else { return };
    let made = match job.rx.try_recv() {
        Ok(m) => Some(m),
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => None,
    };
    let Some(job) = st.sync_rec.job.take() else { return };
    let said = match made {
        Some(Ok(m)) => land(st, &job, m),
        Some(Err(SyncError::Stopped)) => {
            st.toast(tr("Sync cancelled. No changes were made."));
            return;
        }
        Some(Err(SyncError::TooShort)) => {
            Err(tr("Both recordings must be at least 10 seconds long. No changes were made.").to_string())
        }
        Some(Err(SyncError::Silent)) => {
            Err(tr("One of the recordings is silent, so there is nothing to align. No changes were made.").to_string())
        }
        None => Err(tr("Sync stopped unexpectedly. No changes were made.").to_string()),
    };
    let toast = match &said {
        Ok(lines) => lines.first().cloned(),
        Err(_) => None,
    };
    if let Some(t) = toast {
        crate::linux_desktop::job_done(&t);
        st.toast(t);
    }
    st.sync_rec.said = Some(said);
    st.sync_rec.open = true;
}

/// Puts the copy where it belongs; what to say of it.
fn land(st: &mut State, job: &Job, made: Made) -> Result<Vec<String>, String> {
    let Made { sync, buf, peaks, from, phase, over, common, path, unsaved } = made;
    let mut lines = vec![tr!("{0} is now synced to {1}.", job.moved, job.keep)];
    if sync.weak {
        lines.insert(0, tr("Weak match: these may not be the same recording. Check the result.").to_string());
    }
    if let Some(f) = sync.found.as_ref().filter(|_| !sync.weak) {
        let (long, song) = if f.in_reference { (&job.keep, &job.moved) } else { (&job.moved, &job.keep) };
        lines.push(tr!("{0} was found in {1} from {2} to {3}.", song, long, format_time(f.from), format_time(f.to)));
    }
    lines.extend(report(&sync));
    if let Some(p) = &phase {
        lines.extend(report_phase(p.as_ref()));
    }
    if let Some(db) = over.filter(|db| *db >= 0.05) {
        lines.push(tr!(
            "The copy peaks {0} dB over full scale. It isn't clipped, but lower its level before saving to any format other than 32-bit float.",
            format!("{db:.1}")
        ));
    }
    let name = copy_name(&job.moved);
    let saved = path.is_some();
    let id = st.add_doc_peaks(name.clone(), path, buf, peaks);
    if let Some(d) = st.docs.iter_mut().find(|d| d.id == id) {
        d.dirty = !saved;
    }
    if let Some(e) = unsaved {
        st.error(e);
    }
    match job.place {
        Place::File { ref both } => {
            if let (Some((keep, was)), Some(c)) = (both, common) {
                lines.extend(cut_files(st, (*keep, was), id, from, c, &job.keep));
            }
            st.current = Some(id);
            st.mode = Mode::Waveform;
            lines.push(tr!("Created a new, unsaved file: {0}.", name));
        }
        Place::Clips { keep, moved, mute } => match put(st, id, &name, &sync, from, keep, moved, mute, common) {
            Some(cut) => {
                lines.extend(cut);
                lines.push(tr!("Created on a new track: {0}. One undo removes it.", name));
            }
            None => lines.push(tr!(
                "The clip's position in the session no longer exists, so the copy is only in Files: {0}.",
                name
            )),
        },
    }
    Ok(lines)
}

fn not_cut() -> String {
    tr("Not trimmed: the recordings share less than one second of clear audio.").to_string()
}

/// What to say of ends that are not certain.
fn unsure_ends(c: &Common) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(t) = c.sure_from {
        v.push(tr!(
            "The trimmed start is approximate: before {0} the recordings are too quiet or too different to compare (a fade, for example). Check it by ear.",
            format_time(t)
        ));
    }
    if let Some(t) = c.sure_to {
        v.push(tr!(
            "The trimmed end is approximate: after {0} the recordings are too quiet or too different to compare (a fade, for example). Check it by ear.",
            format_time(t)
        ));
    }
    v
}

/// Cuts the reference and the copy, which starts `from` seconds into it, to
/// what they share, each as an undo step of its own; what to say of it.
fn cut_files(
    st: &mut State,
    (keep, was): (DocId, &Arc<AudioBuffer>),
    copy: DocId,
    from: f64,
    common: Option<Common>,
    name: &str,
) -> Vec<String> {
    let Some(c) = common else { return vec![not_cut()] };
    let still = st.doc_by_id(keep).is_some_and(|d| Arc::ptr_eq(&d.buf, was));
    let busy = st.edit_job.is_some();
    if !still || busy || in_session(st, Some(Item::File(keep))) {
        return vec![tr!("Not trimmed: {0} was edited or added to the session while syncing.", name)];
    }
    let mut frames = [0; 2];
    for (n, (id, at)) in [(keep, 0.0), (copy, from)].into_iter().enumerate() {
        let Some(d) = st.docs.iter_mut().find(|d| d.id == id) else { continue };
        let rate = d.buf.rate as f64;
        let first = ((c.from - at) * rate).round().max(0.0) as usize;
        let len = ((c.to - c.from) * rate).round() as usize;
        let r = Range::new(first, (first + len).min(d.buf.frames()));
        let cut = d.buf.slice(r);
        frames[n] = cut.frames();
        // The markers inside move along; undo brings back the others.
        let before = d.markers.clone();
        d.markers_follow(Range::new(r.end, d.buf.frames()), 0);
        d.markers_follow(Range::new(0, r.start), 0);
        let moved = std::mem::replace(&mut d.markers, before);
        d.set_buffer(CUT, cut);
        d.markers = moved;
        d.sel = None;
        d.cursor = 0.0;
        d.view = crate::state::View::fit(d.duration());
        d.dirty = true;
    }
    let mut v = vec![tr!(
        "Both files trimmed to their overlap, {0} to {1} in the reference. Undo in each file to restore it.",
        format_time(c.from),
        format_time(c.to)
    )];
    v.push(if frames[0] == frames[1] {
        tr!("Both are now {0} samples long.", frames[0])
    } else {
        tr!(
            "The sample rates differ, so both have the same duration: {0} and {1} samples.",
            frames[0],
            frames[1]
        )
    });
    v.extend(unsure_ends(&c));
    v
}

/// The copy as a clip on its own track, right under the clip it was made
/// of and covering the same music, as one undo step. With `common` both
/// clips are cut to what they share. What to say of that; None if there is
/// no place for the copy.
#[allow(clippy::too_many_arguments)]
fn put(
    st: &mut State,
    doc: DocId,
    name: &str,
    sync: &Sync,
    from: f64,
    keep: (ClipId, MediaId),
    moved: (ClipId, MediaId),
    mute: bool,
    common: Option<Option<Common>>,
) -> Option<Vec<String>> {
    let clip = |(id, media): (ClipId, MediaId)| {
        let (ti, ci) = st.session.find_clip(id)?;
        let c = &st.session.tracks[ti].clips[ci];
        (c.media == media).then(|| (ti, c.clone()))
    };
    let (Some((_, kept)), Some((below, old))) = (clip(keep), clip(moved)) else {
        return None;
    };
    let shift = kept.start - kept.offset;
    let ends = |a: f64, b: f64| ((sync.map.back(a) + shift).max(0.0), sync.map.back(b) + shift);
    let (start, end) = ends(old.offset, old.offset + old.length);
    // From the file's time to the timeline's.
    let offset = (start - shift - from).max(0.0);
    let Some(length) = st.doc_by_id(doc).map(|d| (end - start).min(d.duration() - offset)) else {
        return None;
    };
    if length <= 0.0 {
        return None;
    }
    let before = st.session.clone();
    let track = st.session.add_track_of(TrackKind::Audio);
    let n = st.session.tracks.len() - 1;
    let colors = &st.theme.track_colors;
    let color = colors[n % colors.len().max(1)];
    if let Some(t) = st.session.track_mut(track) {
        t.color = color;
        t.name = name.to_string();
    }
    let new = st.media_for_doc(doc).and_then(|m| st.session.add_clip(track, m, start));
    let Some(new) = new else {
        st.session = before;
        return None;
    };
    if let Some((ti, ci)) = st.session.find_clip(new) {
        let c = &mut st.session.tracks[ti].clips[ci];
        (c.offset, c.length) = (offset, length);
        (c.gain_db, c.fade_in, c.fade_out) = (old.gain_db, old.fade_in.min(length), old.fade_out.min(length));
        c.props = old.props.clone();
        // The copy is the right way up for the one it follows.
        c.props.inverted = kept.props.inverted;
        c.props.locked = false;
    }
    let said = match common {
        None => Vec::new(),
        Some(None) => vec![not_cut()],
        Some(Some(c)) => {
            let rate = st.session.rate.max(1) as f64;
            let whole = |t: f64| (t * rate).round() / rate;
            let a = whole((c.from + shift).max(start).max(kept.start));
            let b = whole((c.to + shift).min(start + length).min(kept.start + kept.length));
            let uncut = st.session.clone();
            let mut done = b - a > 0.1 && !kept.props.locked;
            for id in [keep.0, new] {
                // (Nothing to do where the edge is there already.)
                let edges = |s: &af2_core::Session| {
                    s.find_clip(id).map(|(t, c)| &s.tracks[t].clips[c]).map(|c| (c.start, c.start + c.length))
                };
                if done && edges(&st.session).is_some_and(|e| e.0 < a - 1e-9) {
                    done = st.session.trim_start_to(id, a);
                }
                if done && edges(&st.session).is_some_and(|e| e.1 > b + 1e-9) {
                    done = st.session.trim_end_to(id, b);
                }
            }
            if done {
                let mut v = vec![tr!("Both clips trimmed to their overlap, {0} to {1}.", format_time(a), format_time(b))];
                v.extend(unsure_ends(&c));
                v
            } else {
                st.session = uncut;
                vec![tr("Not trimmed: the reference clip is locked, or the overlap is too short.").to_string()]
            }
        }
    };
    if let Some((ti, ci)) = st.session.find_clip(moved.0).filter(|_| mute) {
        st.session.tracks[ti].clips[ci].muted = true;
    }
    let t = st.session.tracks.remove(n);
    st.session.tracks.insert(below + 1, t);
    st.commit_session(LABEL, before);
    st.selected_track = Some(track);
    crate::clip_ops::select(st, vec![new]);
    Some(said)
}

/// A length of time as short as it stays honest.
fn span(secs: f64) -> String {
    let v = secs.abs() * 1e3;
    match v {
        v if v < 0.001 => "0.001 ms".into(),
        v if v < 0.1 => format!("{v:.3} ms"),
        v if v < 10.0 => format!("{v:.2} ms"),
        v if v < 1000.0 => format!("{v:.0} ms"),
        v => format!("{:.2} s", v / 1e3),
    }
}

/// `items` up to [`LISTED`], then how many more.
fn list(mut items: Vec<String>) -> Vec<String> {
    let more = items.len().saturating_sub(LISTED);
    if more > 0 {
        items.truncate(LISTED);
        items.push(tr!("...and {0} more like it.", more));
    }
    items
}

/// What was done to the phase.
fn report_phase(p: Option<&Phase>) -> Vec<String> {
    let Some(p) = p else {
        return vec![tr("Phase: not aligned, too little shared audio to measure.").to_string()];
    };
    let hz = |a: f64, b: f64| match b {
        b if b < 1000.0 => format!("{a:.0}-{b:.0} Hz"),
        b if a < 1000.0 => format!("{a:.0} Hz - {:.0} kHz", b / 1e3),
        b => format!("{:.0}-{:.0} kHz", a / 1e3, b / 1e3),
    };
    let off = p.off.iter().flatten();
    let mut v: Vec<String> = off
        .map(|o| {
            let (was, now) = (format!("{:.0}", o.before), format!("{:.0}", o.after));
            tr!("Phase, {0}: {1}\u{b0} average difference, now {2}\u{b0}.", hz(o.low, o.high), was, now)
        })
        .collect();
    v.extend(list(
        p.alone.iter().map(|&(a, b)| tr!("Phase, {0}: not aligned, too little shared audio.", hz(a, b))).collect(),
    ));
    v
}

/// What was found, in plain words.
fn report(s: &Sync) -> Vec<String> {
    let mut v = Vec::new();
    let gap = format!("{:.3}", s.offset.abs());
    v.push(match s.offset {
        // Said already: where in the long file the other is.
        _ if s.found.is_some() && !s.weak => String::new(),
        o if o.abs() < 5e-4 => tr("Start offset: none.").to_string(),
        o if o < 0.0 => tr!("Start offset: {0} s before the reference.", gap),
        _ => tr!("Start offset: {0} s after the reference.", gap),
    });
    v.retain(|l| !l.is_empty());
    let speed = format!("{:.3}", s.speed.abs() * 100.0);
    v.push(match s.speed {
        x if x.abs() < 5e-6 => tr("Speed: no difference.").to_string(),
        x if x > 0.0 => tr!("Speed: {0}% slow, corrected.", speed),
        _ => tr!("Speed: {0}% fast, corrected.", speed),
    });
    v.push(tr!("Drift: up to {0}, corrected.", span(s.wander)));
    if s.inverted {
        v.push(tr("Polarity: inverted, corrected.").to_string());
    }
    v.extend(list(
        s.splices
            .iter()
            .map(|x| {
                let (at, len) = (format_time(x.time), span(x.extra));
                if x.extra > 0.0 {
                    tr!("Edit at {0}: {1} of extra audio removed.", at, len)
                } else {
                    tr!("Edit at {0}: {1} of audio missing.", at, len)
                }
            })
            .collect(),
    ));
    if s.weak {
        // What is left can't be told from chance.
        return v;
    }
    v.push(tr!(
        "Remaining timing error: about {0}, under {1} almost everywhere.",
        span(s.stray),
        span(s.stray_most)
    ));
    // Stretches with little to go on.
    let mut unsure: Vec<(f64, f64)> = Vec::new();
    let mut open = false;
    for p in s.points.iter().filter(|p| p.time >= s.shared.0 && p.time <= s.shared.1) {
        let low = p.confidence < UNSURE;
        match unsure.last_mut().filter(|_| open && low) {
            Some(l) => l.1 = p.time,
            None if low => unsure.push((p.time, p.time)),
            None => {}
        }
        open = low;
    }
    v.extend(list(
        unsure
            .into_iter()
            .filter(|(a, b)| b - a >= 1.0)
            .map(|(a, b)| {
                tr!(
                    "{0} to {1}: too quiet or too different to measure, so the timing is estimated from the surrounding audio.",
                    format_time(a),
                    format_time(b)
                )
            })
            .collect(),
    ));
    v
}

fn pick(ui: &mut egui::Ui, id: &str, all: &[(Item, String)], it: &mut Option<Item>) {
    let name = all.iter().find(|a| Some(a.0) == *it).map_or("", |a| a.1.as_str());
    egui::ComboBox::from_id_salt(id)
        .selected_text(name)
        .width(300.0)
        .truncate()
        .show_ui(ui, |ui| {
            for (k, name) in all {
                ui.selectable_value(it, Some(*k), name);
            }
        });
}

pub fn show(ctx: &egui::Context, st: &mut State) {
    if !st.sync_rec.open {
        return;
    }
    let mut d = std::mem::take(&mut st.sync_rec);
    let all = choices(st, d.clips);
    for it in [&mut d.keep, &mut d.moved] {
        // (One closed or deleted meanwhile.)
        if it.is_some_and(|k| !all.iter().any(|a| a.0 == k)) {
            *it = None;
        }
    }
    let th = st.theme.clone();
    let mut open = true;
    let mut run = false;
    let window = egui::Window::new(tr("Sync Recordings"))
        .id(egui::Id::new("af2-sync-recordings"))
        .resizable(false)
        .collapsible(false)
        .default_width(440.0);
    // While it works, Cancel is the way out.
    let window = if d.running() { window } else { window.open(&mut open) };
    window.show(ctx, |ui| {
        ui.set_max_width(440.0);
        let dim = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).size(11.0).color(c(th.text_dim)));
        };
        dim(ui, tr("Aligns two transfers of the same recording. Creates a copy of the target matched to the reference, correcting start offset, speed, drift and edits."));
        if !d.both {
            dim(ui, tr("The original files are not modified."));
        }
        ui.add_space(4.0);
        ui.add_enabled_ui(!d.running(), |ui| {
            let was = (d.keep, d.moved);
            egui::Grid::new("sync-rec").num_columns(2).show(ui, |ui| {
                ui.label(tr("Reference"));
                pick(ui, "sync-keep", &all, &mut d.keep);
                ui.end_row();
                ui.label(tr("Target"));
                pick(ui, "sync-moved", &all, &mut d.moved);
                ui.end_row();
                ui.label("");
                if ui
                    .button(tr("Swap"))
                    .on_hover_text(tr("Swap reference and target"))
                    .clicked()
                {
                    std::mem::swap(&mut d.keep, &mut d.moved);
                }
                ui.end_row();
            });
            if was != (d.keep, d.moved) {
                d.said = None;
            }
            if d.clips {
                ui.checkbox(&mut d.mute, tr("Mute the original clip"));
            } else {
                ui.add_enabled_ui(!d.both, |ui| {
                    ui.checkbox(&mut d.trim, tr("Trim or pad to match the reference"))
                        .on_hover_text(tr("Gives the copy the same start and length as the reference, adding silence where needed. Off: the target's full length is kept."));
                });
            }
            ui.checkbox(&mut d.phase, tr("Align phase")).on_hover_text(tr(
                "Corrects frequency-dependent phase differences caused by tape machines and EQ. Levels are not affected. Off: only the timing is corrected.",
            ));
            let used = !d.clips && in_session(st, d.keep);
            if used {
                d.both = false;
            }
            ui.add_enabled_ui(!used, |ui| {
                ui.checkbox(&mut d.both, tr("Trim both to their overlap"))
                    .on_hover_text(if d.clips {
                        tr("Trims both clips to the same start and end. One undo restores everything.")
                    } else {
                        tr("Trims both files to the same start and end. The reference is trimmed as a separate undo step; files on disk are not modified.")
                    })
                    .on_disabled_hover_text(tr("The session uses the reference file, and trimming it would shift its clips. Sync the clips in the Multitrack editor instead."));
            });
        });
        ui.add_space(6.0);
        if let Some(job) = &d.job {
            let (p, q, r) = (job.find.progress(), job.play.progress(), job.turn.progress());
            let stopping = job.find.stopped();
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if stopping {
                    tr("Stopping")
                } else if p < 1.0 {
                    tr("Analyzing")
                } else {
                    tr("Rendering")
                });
                ui.add(
                    egui::ProgressBar::new(0.6 * p + if d.phase { 0.2 * q + 0.2 * r } else { 0.4 * q })
                        .desired_width(170.0)
                        .fill(c(th.accent)),
                );
                if ui.add_enabled(!stopping, egui::Button::new(tr("Cancel"))).clicked() {
                    job.find.stop();
                    job.play.stop();
                    job.turn.stop();
                }
            });
            return;
        }
        match &d.said {
            Some(Ok(lines)) => {
                for (i, l) in lines.iter().enumerate() {
                    let t = RichText::new(l);
                    ui.label(if i == 0 { t.strong() } else { t });
                }
                ui.add_space(6.0);
            }
            Some(Err(why)) => {
                ui.label(RichText::new(why).strong());
                ui.add_space(6.0);
            }
            None => {}
        }
        let trouble = trouble(st, d.keep, d.moved);
        if let Some(t) = &trouble {
            dim(ui, t);
        }
        let label = if d.said.is_some() { tr("Sync Again") } else { tr("Sync") };
        run = ui.add_enabled(trouble.is_none(), egui::Button::new(label)).clicked();
    });
    d.open = open;
    st.sync_rec = d;
    if run {
        start(st);
    }
}

/// The dialog as it looks at work (`done` false) and with a result, for
/// pictures.
#[cfg(test)]
pub fn demo(st: &mut State, done: bool) -> std::sync::mpsc::Sender<impl Sized> {
    open(st);
    let (tx, rx) = channel();
    if done {
        let map = {
            let n = 44_100 * 11;
            let mut x = 0x9e37_79b9u32;
            let v: Vec<f32> = (0..n)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as f32 / u32::MAX as f32 - 0.5
                })
                .collect();
            let b = AudioBuffer { rate: 44_100, channels: vec![v.into()] };
            analyse(&b, &b, &Watch::new(ANALYSE_STEPS)).unwrap().map
        };
        let sync = Sync {
            map,
            points: Vec::new(),
            offset: -2.417,
            speed: 0.0042,
            wander: 0.0078,
            stray: 3e-6,
            stray_most: 1.4e-5,
            inverted: true,
            shared: (0.0, 180.0),
            splices: vec![af2_dsp::sync::Splice { time: 84.2, extra: 0.0111 }],
            weak: false,
            found: None,
        };
        let mut lines = vec![tr!("{0} is now synced to {1}.", "Tape B.wav", "Tape A.wav")];
        lines.extend(report(&sync));
        for (hz, was, now) in [("30-200 Hz", "118", "14"), ("200 Hz - 2 kHz", "46", "12")] {
            lines.push(tr!("Phase, {0}: {1}\u{b0} average difference, now {2}\u{b0}.", hz, was, now));
        }
        lines.push(tr!("Phase, {0}: not aligned, too little shared audio.", "2-14 kHz"));
        lines.push(tr!("Both clips trimmed to their overlap, {0} to {1}.", format_time(2.4), format_time(180.0)));
        lines.push(tr!("Created on a new track: {0}. One undo removes it.", "Tape B synced"));
        st.sync_rec.both = true;
        st.sync_rec.said = Some(Ok(lines));
    } else {
        let find = Arc::new(Watch::new(100));
        find.add(70);
        st.sync_rec.job = Some(Job {
            keep: "Tape A.wav".into(),
            moved: "Tape B.wav".into(),
            place: Place::File { both: None },
            find,
            play: Arc::new(Watch::new(0)),
            turn: Arc::new(Watch::new(PHASE_STEPS)),
            rx,
        });
    }
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up music heard at `when(t)`: struck notes at uneven moments,
    /// each with its own pitch, no two alike.
    fn music(rate: u32, secs: f64, when: impl Fn(f64) -> f64) -> AudioBuffer {
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut dice = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut at = 0.0;
        let hits: Vec<(f64, [f64; 6])> = (0..400)
            .map(|_| {
                at += 0.08 + 0.15 * dice();
                (at, std::array::from_fn(|k| (120.0 + 900.0 * dice()) * (1 + k) as f64 * 6.28))
            })
            .collect();
        let v: Vec<f32> = (0..(secs * rate as f64) as usize)
            .map(|i| {
                let t = when(i as f64 / rate as f64);
                let first = hits.partition_point(|h| h.0 < t - 0.6);
                let near = hits[first..].iter().take_while(|h| h.0 < t);
                near.map(|h| {
                    let u = t - h.0;
                    let e = (-9.0 * u).exp() * (u / 0.002).min(1.0) * ((0.6 - u) / 0.1).clamp(0.0, 1.0);
                    h.1.iter().map(|w| (w * u).sin()).sum::<f64>() * e * 0.06
                })
                .sum::<f64>() as f32
            })
            .collect();
        AudioBuffer { rate, channels: vec![v.into()] }
    }

    /// Two transfers open as files: the second starts 1.5 s in, runs 0.5 %
    /// slow and is upside down.
    fn two() -> (State, DocId, DocId) {
        let mut st = State::new();
        let a = st.add_doc("One.wav".into(), None, music(44_100, 20.0, |t| t));
        let mut b = music(44_100, 17.0, |s| 1.5 + s / 1.005);
        b.channels[0].iter_mut().for_each(|v| *v = -*v);
        let b = st.add_doc("Two.wav".into(), None, b);
        (st, a, b)
    }

    fn settle(st: &mut State) {
        while st.sync_rec.running() {
            poll(st);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// How much of `a` is left when `b` is taken away, in dB.
    fn left(a: &[f32], b: &[f32]) -> f64 {
        let e = |i: f64, x: f64| i + x * x;
        let all = a.iter().map(|v| *v as f64).fold(0.0, e);
        let rest = a.iter().zip(b).map(|(x, y)| *x as f64 - *y as f64).fold(0.0, e);
        10.0 * (rest / all).log10()
    }

    #[test]
    fn two_files_make_a_third_in_step() {
        let (mut st, a, b) = two();
        st.mode = Mode::Waveform;
        st.current = Some(b);
        open(&mut st);
        assert_eq!((st.sync_rec.keep, st.sync_rec.moved), (Some(Item::File(a)), Some(Item::File(b))));
        let was = st.doc_by_id(b).unwrap().buf.clone();
        start(&mut st);
        settle(&mut st);
        let said = st.sync_rec.said.clone().unwrap().unwrap();
        assert!(said.iter().any(|l| l.contains("1.500 s after the reference")), "{said:?}");
        assert!(said.iter().any(|l| l.contains("0.500% slow")), "{said:?}");
        assert!(Arc::ptr_eq(&was, &st.doc_by_id(b).unwrap().buf), "the original changed");
        let (new, first) = (st.doc().unwrap(), st.doc_by_id(a).unwrap());
        assert!(new.id != a && new.id != b && new.dirty);
        assert_eq!(new.buf.frames(), first.buf.frames());
        let r = 44_100 * 3..44_100 * 17;
        let db = left(&first.buf.channels[0][r.clone()], &new.buf.channels[0][r]);
        assert!(db < -30.0, "{db}");
    }

    #[test]
    fn two_clips_play_in_step_and_one_undo_takes_it_back() {
        let (mut st, a, b) = two();
        st.mode = Mode::Multitrack;
        st.session.rate = 44_100;
        let tracks: Vec<_> = (0..2).map(|_| st.session.add_track()).collect();
        st.place_doc(a, tracks[0], 4.000_01);
        st.place_doc(b, tracks[1], 9.0);
        let (ma, mb) = (st.media_for_doc(a).unwrap(), st.media_for_doc(b).unwrap());
        let id = |st: &State, m| {
            st.session.tracks.iter().flat_map(|t| &t.clips).find(|c| c.media == m).unwrap().id
        };
        let (ca, cb) = (id(&st, ma), id(&st, mb));
        // The first clip is trimmed at its start: what lies under it moves
        // with it.
        let (ti, ci) = st.session.find_clip(ca).unwrap();
        let c = &mut st.session.tracks[ti].clips[ci];
        (c.start, c.offset, c.length) = (c.start + 1.0, 1.0, c.length - 1.0);
        crate::clip_ops::select(&mut st, vec![cb, ca]);
        open(&mut st);
        assert_eq!((st.sync_rec.keep, st.sync_rec.moved), (Some(Item::Clip(ca)), Some(Item::Clip(cb))));
        let before = st.session.clone();
        start(&mut st);
        settle(&mut st);
        assert!(st.sync_rec.said.clone().unwrap().is_ok());
        let new = st.selected_clip.unwrap();
        let (ti, ci) = st.session.find_clip(new).unwrap();
        assert_eq!(ti, st.session.find_clip(cb).unwrap().0 + 1, "right under its original");
        let (obt, obc) = st.session.find_clip(cb).unwrap();
        assert!(st.session.tracks[obt].clips[obc].muted);
        assert_eq!(st.session.tracks[obt].clips[obc].start, 9.0);
        let c = st.session.tracks[ti].clips[ci].clone();
        assert!((c.start - 5.500_01).abs() < 1e-3, "{}", c.start);
        let d = st.doc_by_id(st.media_docs[&c.media]).unwrap();
        assert!(d.path.as_ref().unwrap().exists() && !d.dirty);
        // Whole samples on the timeline.
        let at = (c.offset - c.start) * 44_100.0;
        assert!((at - at.round()).abs() < 1e-3, "{at}");
        // Heard alone, each through the engine: the same sound.
        let alone = |id: ClipId| {
            let mut s = st.session.clone();
            for c in s.tracks.iter_mut().flat_map(|t| &mut t.clips) {
                c.muted = c.id != id;
            }
            let p = af2_engine::mix_program(&s, &|m| st.media_buffer(m), 44_100);
            af2_engine::render(p, 44_100, 7.0, 20.0).channels[0].to_vec()
        };
        let db = left(&alone(ca), &alone(new));
        assert!(db < -30.0, "{db}");
        let file = d.path.clone().unwrap();
        st.undo();
        assert_eq!(st.session.tracks.len(), before.tracks.len());
        assert!(st.session.find_clip(new).is_none());
        let (t, c) = st.session.find_clip(cb).unwrap();
        assert!(!st.session.tracks[t].clips[c].muted);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn both_files_are_cut_to_what_they_share_and_undo_brings_it_back() {
        let (mut st, a, b) = two();
        st.mode = Mode::Waveform;
        st.current = Some(b);
        open(&mut st);
        (st.sync_rec.both, st.sync_rec.phase) = (true, false);
        let was = st.doc_by_id(a).unwrap().buf.clone();
        start(&mut st);
        settle(&mut st);
        let said = st.sync_rec.said.clone().unwrap().unwrap();
        assert!(!said.iter().any(|l| l.contains("Phase")), "{said:?}");
        let (new, first) = (st.doc().unwrap(), st.doc_by_id(a).unwrap());
        let n = first.buf.frames();
        assert_eq!(new.buf.frames(), n, "{said:?}");
        assert!((16.8..=16.916).contains(&first.duration()), "{} {said:?}", first.duration());
        // The first file is its own sound, from where it was cut.
        let at = (0..was.frames() - n).find(|&k| was.channels[0][k..k + n] == first.buf.channels[0][..]).unwrap();
        assert!((1.4..2.0).contains(&(at as f64 / 44_100.0)), "{at}");
        let r = 44_100..44_100 * 15;
        let db = left(&first.buf.channels[0][r.clone()], &new.buf.channels[0][r]);
        assert!(db < -30.0, "{db}");
        let new = new.id;
        for id in [a, new] {
            assert!(st.doc_by_id(id).unwrap().history.can_undo());
            st.current = Some(id);
            st.undo();
        }
        assert_eq!(st.doc_by_id(a).unwrap().buf.channels, was.channels);
        assert!(st.doc_by_id(new).unwrap().buf.frames() >= n);
    }

    #[test]
    fn a_file_the_session_plays_is_not_cut() {
        let (mut st, a, b) = two();
        let t = st.session.add_track();
        st.place_doc(a, t, 0.0);
        st.mode = Mode::Waveform;
        st.current = Some(b);
        open_on(&mut st, false);
        (st.sync_rec.both, st.sync_rec.phase) = (true, false);
        let was = st.doc_by_id(a).unwrap().buf.clone();
        start(&mut st);
        settle(&mut st);
        assert!(st.sync_rec.said.clone().unwrap().is_ok());
        assert!(Arc::ptr_eq(&was, &st.doc_by_id(a).unwrap().buf));
    }

    #[test]
    fn both_clips_are_cut_to_what_they_share_in_one_undo_step() {
        let (mut st, a, b) = two();
        st.mode = Mode::Multitrack;
        st.session.rate = 44_100;
        let tracks: Vec<_> = (0..2).map(|_| st.session.add_track()).collect();
        st.place_doc(a, tracks[0], 4.0);
        st.place_doc(b, tracks[1], 9.0);
        let ids: Vec<ClipId> = st.session.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.id)).collect();
        crate::clip_ops::select(&mut st, vec![ids[1], ids[0]]);
        open(&mut st);
        st.sync_rec.both = true;
        let before = st.session.clone();
        start(&mut st);
        settle(&mut st);
        let said = st.sync_rec.said.clone().unwrap().unwrap();
        let clip = |id| {
            let (t, c) = st.session.find_clip(id).unwrap();
            st.session.tracks[t].clips[c].clone()
        };
        let (kept, new) = (clip(ids[0]), clip(st.selected_clip.unwrap()));
        assert!((kept.start - new.start).abs() < 1e-9 && (kept.length - new.length).abs() < 1e-9, "{said:?}");
        assert!((5.4..6.0).contains(&kept.start), "{}", kept.start);
        assert!((kept.offset - (kept.start - 4.0)).abs() < 1e-9, "its sound moved");
        let file = st.doc_by_id(st.media_docs[&new.media]).unwrap().path.clone().unwrap();
        st.undo();
        assert_eq!(st.session.tracks.len(), before.tracks.len());
        let (t, c) = st.session.find_clip(ids[0]).unwrap();
        assert_eq!(st.session.tracks[t].clips[c].start, 4.0);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn a_poor_match_is_tried_and_said_and_silence_changes_nothing() {
        let (mut st, a, _) = two();
        // Another performance.
        let other = music(44_100, 15.0, |t| 60.0 - 1.7 * t);
        let other = st.add_doc("Other.wav".into(), None, other);
        st.mode = Mode::Waveform;
        st.current = Some(other);
        open(&mut st);
        assert_eq!(st.sync_rec.keep, Some(Item::File(a)));
        start(&mut st);
        settle(&mut st);
        let said = st.sync_rec.said.clone().unwrap().unwrap();
        assert!(said[0].contains("Weak match"), "{said:?}");
        assert_eq!(st.docs.len(), 4);
        let silent = st.add_doc("Silent.wav".into(), None, AudioBuffer::new(44_100, 1, 44_100 * 15));
        st.current = Some(silent);
        open(&mut st);
        start(&mut st);
        settle(&mut st);
        let said = st.sync_rec.said.clone().unwrap();
        assert!(said.is_err(), "{said:?}");
        assert_eq!(st.docs.len(), 5);
        // The same file twice; a reversed clip.
        assert!(trouble(&st, Some(Item::File(a)), Some(Item::File(a))).is_some());
        let t = st.session.add_track();
        st.place_doc(a, t, 0.0);
        st.place_doc(other, t, 30.0);
        let ids: Vec<ClipId> = st.session.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.id)).collect();
        let (x, y) = (Some(Item::Clip(ids[0])), Some(Item::Clip(ids[1])));
        assert!(trouble(&st, x, y).is_none());
        let (ti, ci) = st.session.find_clip(ids[1]).unwrap();
        st.session.tracks[ti].clips[ci].props.reversed = true;
        assert!(trouble(&st, x, y).is_some());
    }

    /// The file to follow is one song, the other a long side it is on: cut
    /// to what they share, the copy is that song.
    #[test]
    fn a_long_side_is_cut_to_the_song_on_it() {
        let mut st = State::new();
        // (A minute of music, with nothing but hiss before and after.)
        let tune = music(22_050, 60.0, |t| t);
        let mut side = vec![0.0f32; 22_050 * 240];
        let mut x = 1u32;
        for (i, v) in side.iter_mut().enumerate() {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let hiss = (x as f32 / u32::MAX as f32 - 0.5) * 1e-4;
            let at = i as i64 - 22_050 * 130;
            *v = hiss + if at >= 0 { tune.channels[0].get(at as usize).copied().unwrap_or(0.0) } else { 0.0 };
        }
        let song = st.add_doc("Song.wav".into(), None, tune.slice(Range::new(22_050 * 10, 22_050 * 50)));
        let side = AudioBuffer { rate: 22_050, channels: vec![side.into()] };
        let side = st.add_doc("Side.wav".into(), None, side);
        st.mode = Mode::Waveform;
        st.current = Some(side);
        open(&mut st);
        assert_eq!(st.sync_rec.keep, Some(Item::File(song)));
        (st.sync_rec.both, st.sync_rec.phase) = (true, false);
        start(&mut st);
        settle(&mut st);
        let said = st.sync_rec.said.clone().unwrap().unwrap();
        assert!(said.iter().any(|l| l.contains("was found in")), "{said:?}");
        let (new, first) = (st.doc().unwrap(), st.doc_by_id(song).unwrap());
        assert_eq!(new.buf.frames(), first.buf.frames(), "{said:?}");
        assert!((39.0..=40.0).contains(&new.duration()), "{} {said:?}", new.duration());
        let r = 22_050 * 2..22_050 * 38;
        let db = left(&first.buf.channels[0][r.clone()], &new.buf.channels[0][r]);
        assert!(db < -30.0, "{db}");
        assert_eq!(st.doc_by_id(side).unwrap().buf.frames(), 22_050 * 240, "the long file changed");
    }

    #[test]
    fn cancel_leaves_everything_as_it_was() {
        let (mut st, _, b) = two();
        st.mode = Mode::Waveform;
        st.current = Some(b);
        open(&mut st);
        start(&mut st);
        let job = st.sync_rec.job.as_ref().unwrap();
        job.find.stop();
        job.play.stop();
        job.turn.stop();
        settle(&mut st);
        assert!(st.sync_rec.said.is_none());
        assert_eq!(st.docs.len(), 2);
    }
}
