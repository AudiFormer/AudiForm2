// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Sync Recordings: two versions of one recording, from different tapes or
//! transfers, brought into step. One stays as it is; a copy of the other is
//! made that follows it all the way through (`af2_dsp::sync` finds how, and
//! plays it so). In the Multitrack editor it works on two clips and puts
//! the copy on a track of its own, in the Waveform editor on two open
//! files. What was there is never changed.

use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use af2_core::time::format_time;
use af2_core::{AudioBuffer, ClipId, MediaId, TrackKind};
use af2_dsp::sync::{analyse, render, Sync, SyncError, ANALYSE_STEPS};
use af2_dsp::watch::Watch;
use af2_dsp::Peaks;
use egui::RichText;

use crate::i18n::tr;
use crate::state::{DocId, Mode, State};
use crate::theme::c;

const LABEL: &str = "Sync Recordings";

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
    File,
}

struct Job {
    keep: String,
    moved: String,
    place: Place,
    find: Arc<Watch>,
    play: Arc<Watch>,
    rx: Receiver<Result<Made, SyncError>>,
}

/// The copy: `buf` starts `from` seconds into the reference.
struct Made {
    sync: Sync,
    buf: AudioBuffer,
    peaks: Peaks,
    from: f64,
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
        return Some(tr("Two are needed: open or add the other recording first.").to_string());
    };
    let (Some(a), Some(b)) = (doc_of(st, keep), doc_of(st, moved)) else {
        return Some(tr("The audio of one of them isn't here.").to_string());
    };
    if a == b {
        return Some(tr("Pick two different recordings.").to_string());
    }
    for it in [keep, moved] {
        let Item::Clip(id) = it else { continue };
        let (ti, ci) = st.session.find_clip(id)?;
        let p = &st.session.tracks[ti].clips[ci].props;
        if p.stretch.mode != af2_core::session::StretchMode::Off || p.reversed || p.notes.is_some() {
            return Some(tr!(
                "{0} is stretched, reversed or has its pitch edited. Bounce its track first, then sync that.",
                st.session.tracks[ti].clips[ci].name
            ));
        }
    }
    None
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
        _ => (Place::File, None),
    };
    let whole = !d.trim;
    let (find, play) = (Arc::new(Watch::new(ANALYSE_STEPS)), Arc::new(Watch::new(0)));
    let (tx, rx) = channel();
    let (f2, p2, name) = (find.clone(), play.clone(), copy_name(&moved_name));
    std::thread::spawn(move || {
        let _ = tx.send(make(&a, &b, shift, whole, &name, &f2, &p2));
    });
    st.sync_rec.said = None;
    st.sync_rec.job = Some(Job { keep: keep_name, moved: moved_name, place, find, play, rx });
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
    whole: bool,
    name: &str,
    find: &Watch,
    play: &Watch,
) -> Result<Made, SyncError> {
    let sync = analyse(a, b, find)?;
    let rate = b.rate as f64;
    let (first, last) = (sync.map.back(0.0), sync.map.back(b.duration_secs()));
    let (from, to) = match shift {
        // Samples of the copy fall on whole samples of the timeline, so it
        // plays untouched there.
        Some(s) => (((first + s) * rate).floor() / rate - s, last),
        None if whole => (first, last),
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
    Ok(Made { sync, buf, peaks, from, path, unsaved })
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
            st.toast(tr("Syncing cancelled: nothing was changed."));
            return;
        }
        Some(Err(SyncError::TooShort)) => {
            Err(tr("One of them is too short to sync: at least ten seconds are needed. Nothing was changed.").to_string())
        }
        Some(Err(SyncError::NoMatch)) => Err(tr!(
            "{0} and {1} don't seem to be the same performance, so there is nothing to line up. Nothing was changed.",
            job.keep,
            job.moved
        )),
        None => Err(tr("Syncing stopped unexpectedly. Nothing was changed.").to_string()),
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
    let Made { sync, buf, peaks, from, path, unsaved } = made;
    let mut lines = vec![tr!("{0} is now in step with {1}.", job.moved, job.keep)];
    lines.extend(report(&sync));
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
        Place::File => {
            st.current = Some(id);
            st.mode = Mode::Waveform;
            lines.push(tr!("The copy is a new file, {0}, not saved yet.", name));
        }
        Place::Clips { keep, moved, mute } => match put(st, id, &name, &sync, from, keep, moved, mute) {
            true => lines.push(tr!("The copy is on a new track, {0}. One undo takes it away again.", name)),
            false => lines.push(tr!(
                "Its place in the session is gone, so the copy is only in Files: {0}.",
                name
            )),
        },
    }
    Ok(lines)
}

/// The copy as a clip on its own track, right under the clip it was made
/// of and covering the same music, as one undo step.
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
) -> bool {
    let clip = |(id, media): (ClipId, MediaId)| {
        let (ti, ci) = st.session.find_clip(id)?;
        let c = &st.session.tracks[ti].clips[ci];
        (c.media == media).then(|| (ti, c.clone()))
    };
    let (Some((_, kept)), Some((below, old))) = (clip(keep), clip(moved)) else {
        return false;
    };
    let shift = kept.start - kept.offset;
    let ends = |a: f64, b: f64| ((sync.map.back(a) + shift).max(0.0), sync.map.back(b) + shift);
    let (start, end) = ends(old.offset, old.offset + old.length);
    // From the file's time to the timeline's.
    let offset = (start - shift - from).max(0.0);
    let Some(length) = st.doc_by_id(doc).map(|d| (end - start).min(d.duration() - offset)) else {
        return false;
    };
    if length <= 0.0 {
        return false;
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
        return false;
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
    if let Some((ti, ci)) = st.session.find_clip(moved.0).filter(|_| mute) {
        st.session.tracks[ti].clips[ci].muted = true;
    }
    let t = st.session.tracks.remove(n);
    st.session.tracks.insert(below + 1, t);
    st.commit_session(LABEL, before);
    st.selected_track = Some(track);
    crate::clip_ops::select(st, vec![new]);
    true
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

/// What was found, in plain words.
fn report(s: &Sync) -> Vec<String> {
    let mut v = Vec::new();
    let gap = format!("{:.3}", s.offset.abs());
    v.push(match s.offset {
        o if o.abs() < 5e-4 => tr("Start: both began at the same moment.").to_string(),
        o if o < 0.0 => tr!("Start: it begins {0} s before the first one.", gap),
        _ => tr!("Start: it begins {0} s into the first one.", gap),
    });
    let speed = format!("{:.3}", s.speed.abs() * 100.0);
    v.push(match s.speed {
        x if x.abs() < 5e-6 => tr("Speed: both ran alike.").to_string(),
        x if x > 0.0 => tr!("Speed: it ran {0}% slow.", speed),
        _ => tr!("Speed: it ran {0}% fast.", speed),
    });
    v.push(tr!("Drift: up to {0} on top of that, now followed.", span(s.wander)));
    if s.inverted {
        v.push(tr("It was upside down against the other (polarity), so the copy is turned over.").to_string());
    }
    v.extend(list(
        s.splices
            .iter()
            .map(|x| {
                let (at, len) = (format_time(x.time), span(x.extra));
                if x.extra > 0.0 {
                    tr!("Cut at {0}: it had {1} more there, left out of the copy.", at, len)
                } else {
                    tr!("Cut at {0}: {1} is missing from it there.", at, len)
                }
            })
            .collect(),
    ));
    v.push(tr!(
        "What is left: about {0}, and under {1} nearly everywhere.",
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
                    "{0} to {1}: too quiet or too different to be sure, so it follows what is around it.",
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
        dim(ui, tr("For two versions of one recording from different tapes or transfers. A copy of the second is made that keeps in step with the first all the way through: start, speed, slow drift and cuts. Neither original is changed."));
        ui.add_space(4.0);
        ui.add_enabled_ui(!d.running(), |ui| {
            let was = (d.keep, d.moved);
            egui::Grid::new("sync-rec").num_columns(2).show(ui, |ui| {
                ui.label(tr("Stays as it is"));
                pick(ui, "sync-keep", &all, &mut d.keep);
                ui.end_row();
                ui.label(tr("Follows it"));
                pick(ui, "sync-moved", &all, &mut d.moved);
                ui.end_row();
                ui.label("");
                if ui
                    .button(tr("Swap"))
                    .on_hover_text(tr("Let the other one be the one that stays"))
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
                ui.checkbox(&mut d.mute, tr("Mute the clip the copy is made of"));
            } else {
                ui.checkbox(&mut d.trim, tr("Same start and length as the first"))
                    .on_hover_text(tr("Off: everything it has is kept, so the copy may begin before the first does"));
            }
        });
        ui.add_space(6.0);
        if let Some(job) = &d.job {
            let (p, q) = (job.find.progress(), job.play.progress());
            let stopping = job.find.stopped();
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if stopping {
                    tr("Stopping")
                } else if p < 1.0 {
                    tr("Listening to both")
                } else {
                    tr("Making the copy")
                });
                ui.add(
                    egui::ProgressBar::new(0.6 * p + 0.4 * q)
                        .desired_width(170.0)
                        .fill(c(th.accent)),
                );
                if ui.add_enabled(!stopping, egui::Button::new(tr("Cancel"))).clicked() {
                    job.find.stop();
                    job.play.stop();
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
            let n = 44_100 * 8;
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
        };
        let mut lines = vec![tr!("{0} is now in step with {1}.", "Tape B.wav", "Tape A.wav")];
        lines.extend(report(&sync));
        lines.push(tr!("The copy is on a new track, {0}. One undo takes it away again.", "Tape B synced"));
        st.sync_rec.said = Some(Ok(lines));
    } else {
        let find = Arc::new(Watch::new(100));
        find.add(70);
        st.sync_rec.job = Some(Job {
            keep: "Tape A.wav".into(),
            moved: "Tape B.wav".into(),
            place: Place::File,
            find,
            play: Arc::new(Watch::new(0)),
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
        assert!(said.iter().any(|l| l.contains("1.500 s into the first")), "{said:?}");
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
    fn what_cannot_be_synced_is_said_and_changes_nothing() {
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
        let said = st.sync_rec.said.clone().unwrap();
        assert!(said.is_err(), "{said:?}");
        assert_eq!(st.docs.len(), 3);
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
        settle(&mut st);
        assert!(st.sync_rec.said.is_none());
        assert_eq!(st.docs.len(), 2);
    }
}
