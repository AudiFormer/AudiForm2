// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Edits that work through a lot of audio: the same edit made at once on
//! a short selection, and in the background, with its progress and a
//! Cancel button, on a long one. Either way the result lands as one undo
//! step, and the file is untouched until it does.

use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use af2_core::{AudioBuffer, Range};
use af2_dsp::watch::Watch;
use af2_dsp::Peaks;
use egui::Align2;

use crate::i18n::tr;
use crate::spectral_select::Region;
use crate::state::{DocId, State};
use crate::undo_audio::Before;
use crate::wave_channels::ChannelSet;

/// Edits of more samples than this (all channels together) run in the
/// background.
const AT_ONCE: usize = 4 << 20;

/// What runs when the edit is in the file.
type Then = Box<dyn FnOnce(&mut State) + Send>;

/// An edit's result, with everything the file needs made ready.
struct Made {
    buf: Arc<AudioBuffer>,
    peaks: Peaks,
    before: Before,
    /// The frames changed, and how many there are now, when the length
    /// followed the edit.
    moved: Option<(Range, usize)>,
}

enum Fail {
    Stopped,
    /// The effect changed the length under a spectral selection.
    Length,
}

pub struct EditJob {
    doc: DocId,
    /// The audio the edit started from: landing on any other is refused.
    from: Arc<AudioBuffer>,
    label: String,
    watch: Arc<Watch>,
    rx: Receiver<Result<Made, Fail>>,
    then: Then,
    started: Instant,
}

/// The current file is being worked on: says so. Edits, undo and saves
/// ask this first.
pub fn refuse(st: &mut State) -> bool {
    match st.doc().map(|d| d.id) {
        Some(id) => refuse_doc(st, id),
        None => false,
    }
}

/// [`refuse`] for the file `id`.
pub fn refuse_doc(st: &mut State, id: DocId) -> bool {
    match &st.edit_job {
        Some(j) if j.doc == id => {
            let t = tr!("{0} is still being applied: wait for it, or cancel it.", j.label);
            st.error(t);
            true
        }
        _ => false,
    }
}

/// Runs `work` on the frames `r` of the current file (the channels
/// switched on; with a spectral selection, the sounds it covers) as one
/// undo step named `label`. `work` gets those frames and the whole file,
/// and tells its watch about `total` samples; `then` runs when the result
/// is in. False when nothing was started.
pub fn on_range(
    st: &mut State,
    label: &str,
    r: Range,
    total: usize,
    work: impl FnOnce(AudioBuffer, &AudioBuffer, &Watch) -> AudioBuffer + Send + 'static,
    then: impl FnOnce(&mut State) + Send + 'static,
) -> bool {
    let fft = crate::spectral_select::edit_fft(st);
    let Some(d) = st.doc() else { return false };
    let r = r.clamp(d.buf.frames());
    if r.is_empty() {
        return false;
    }
    let chans = d.chans;
    let area: Option<Vec<Region>> = d.spectral_area().map(<[Region]>::to_vec);
    let samples = r.len() * d.buf.num_channels();
    let full = format!("{label}{}", chans.edit_suffix());
    let make = move |buf: &Arc<AudioBuffer>, watch: &Watch| {
        let out = work(buf.slice(r), buf, watch);
        if watch.stopped() {
            return Err(Fail::Stopped);
        }
        let out = chans.fit_len(out, r.len());
        let len = out.frames();
        let new = put(buf, &chans, area.as_deref(), r, out, fft).ok_or(Fail::Length)?;
        let new = chans.merge(buf, new);
        Ok((new, (len != r.len()).then_some((r, len))))
    };
    start(st, &full, samples, total, make, Box::new(then))
}

/// Runs `work` on the whole current file, whatever comes out taking its
/// place (another channel count, too).
pub fn on_file(
    st: &mut State,
    label: &str,
    work: impl FnOnce(&AudioBuffer) -> AudioBuffer + Send + 'static,
    then: impl FnOnce(&mut State) + Send + 'static,
) -> bool {
    let Some(d) = st.doc() else { return false };
    let samples = d.buf.frames() * d.buf.num_channels();
    start(st, label, samples, 0, move |b, _| Ok((work(b), None)), Box::new(then))
}

/// [`on_file`] for an edit that puts audio in: `work` also gives the
/// frames that gave way and how many took their place, when what follows
/// moved (the markers move with it).
pub fn on_whole(
    st: &mut State,
    label: &str,
    samples: usize,
    work: impl FnOnce(&AudioBuffer) -> (AudioBuffer, Option<(Range, usize)>) + Send + 'static,
    then: impl FnOnce(&mut State) + Send + 'static,
) -> bool {
    start(st, label, samples, 0, move |b, _| Ok(work(b)), Box::new(then))
}

fn start(
    st: &mut State,
    label: &str,
    samples: usize,
    total: usize,
    make: impl FnOnce(&Arc<AudioBuffer>, &Watch) -> Result<(AudioBuffer, Option<(Range, usize)>), Fail>
        + Send
        + 'static,
    then: Then,
) -> bool {
    if refuse(st) {
        return false;
    }
    let long = samples > AT_ONCE;
    if let Some(j) = st.edit_job.as_ref().filter(|_| long) {
        // One at a time: each is as fast and as light as it can be.
        let t = tr!("{0} is still being applied: wait for it, or cancel it.", j.label);
        st.error(t);
        return false;
    }
    let Some(d) = st.doc() else { return false };
    let (doc, from) = (d.id, d.buf.clone());
    let watch = Arc::new(Watch::new(total));
    let ready = |from: &Arc<AudioBuffer>, watch: &Watch| {
        let (new, moved) = make(from, watch)?;
        let buf = Arc::new(new);
        Ok(Made {
            before: Before::of(from, &buf),
            peaks: Peaks::build(&buf),
            buf,
            moved,
        })
    };
    if !long {
        let made = ready(&from, &watch);
        return land(st, doc, &from, label, made, then);
    }
    let (tx, rx) = channel();
    let (f2, w2) = (from.clone(), watch.clone());
    std::thread::spawn(move || {
        let _ = tx.send(ready(&f2, &w2));
    });
    st.edit_job = Some(EditJob {
        doc,
        from,
        label: label.to_string(),
        watch,
        rx,
        then,
        started: Instant::now(),
    });
    true
}

/// Puts a finished edit into its file.
fn land(
    st: &mut State,
    doc: DocId,
    from: &Arc<AudioBuffer>,
    label: &str,
    made: Result<Made, Fail>,
    then: Then,
) -> bool {
    let made = match made {
        Ok(m) => m,
        Err(Fail::Stopped) => {
            st.toast(tr!("{0} cancelled: the file is as it was.", label));
            return false;
        }
        Err(Fail::Length) => {
            st.toast(tr!(
                "{0} changes the length, so it can't keep to a spectral selection.",
                label
            ));
            return false;
        }
    };
    let Some(d) = st.docs.iter_mut().find(|d| d.id == doc) else {
        return false;
    };
    if !Arc::ptr_eq(&d.buf, from) {
        st.error(tr!("The file changed meanwhile, so {0} was not applied.", label));
        return false;
    }
    let marks = d.markers.clone();
    if let Some((r, len)) = made.moved {
        d.markers_follow(r, len);
    }
    let moved = std::mem::replace(&mut d.markers, marks);
    d.set_ready(label, made.buf, made.peaks, made.before);
    d.markers = moved;
    if let (Some((r, len)), true) = (made.moved, d.sel.is_some()) {
        let rate = d.buf.rate as f64;
        d.sel = Some((r.start as f64 / rate, (r.start + len) as f64 / rate));
    }
    then(st);
    true
}

/// Picks up a finished edit (called every frame).
pub fn poll(st: &mut State) {
    let Some(job) = &st.edit_job else { return };
    let made = match job.rx.try_recv() {
        Ok(m) => Some(m),
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => None,
    };
    let Some(job) = st.edit_job.take() else { return };
    match made {
        Some(m) => {
            land(st, job.doc, &job.from, &job.label, m, job.then);
        }
        None => st.error(tr!("{0} stopped unexpectedly: the file is as it was.", job.label)),
    }
}

/// `buf` with `out`, an effect's result for the frames `r`, put in. With a
/// spectral selection (`area`) only what its shapes cover comes from `out`
/// (soft-edged as the spectral edits are, on the channels switched on);
/// the rest stays the original exactly. None when, with a spectral
/// selection, the effect changed the length or channels.
pub fn put(
    buf: &AudioBuffer,
    chans: &ChannelSet,
    area: Option<&[Region]>,
    r: Range,
    out: AudioBuffer,
    fft: usize,
) -> Option<AudioBuffer> {
    use crate::spectral_select::edit_grid;
    use af2_dsp::spectral_edit::{edit_channel, Action};
    let Some(regions) = area else {
        return Some(buf.replaced(r, out));
    };
    if out.frames() != r.len() || out.num_channels() != buf.num_channels() {
        return None;
    }
    let mut b = buf.clone();
    let Some(grid) = edit_grid(regions, b.rate as f64, b.frames(), fft) else {
        return Some(b);
    };
    for ch in chans.on() {
        let (Some(dst), Some(o)) = (b.channels.get_mut(ch), out.channels.get(ch)) else {
            continue;
        };
        let dst: &mut Vec<f32> = dst;
        let mut wet = dst.clone();
        wet[r.start..r.end].copy_from_slice(o);
        // Each without the area: the original keeps that, and the
        // effect's result gives back only the area.
        let none = &mut |_| {};
        let ro = edit_channel(dst, &grid, Action::Gain(0.0), none);
        let rw = edit_channel(&wet, &grid, Action::Gain(0.0), none);
        let (Some((first, ro)), Some((first_w, rw))) = (ro, rw) else {
            continue;
        };
        debug_assert_eq!((first, ro.len()), (first_w, rw.len()));
        for (i, (o, w)) in ro.iter().zip(&rw).enumerate() {
            dst[first + i] = o + wet[first + i] - w;
        }
    }
    Some(b)
}

/// The running edit's name, how far it is, and Cancel.
pub fn show(ctx: &egui::Context, st: &State) {
    let Some(job) = &st.edit_job else { return };
    // (One done in a moment shows nothing.)
    if job.started.elapsed() < Duration::from_millis(400) {
        return;
    }
    let th = &st.theme;
    egui::Area::new(egui::Id::new("af2-edit-job"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, egui::vec2(0.0, -44.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("Applying {0}", job.label));
                    let p = job.watch.progress();
                    let text = if p >= 1.0 {
                        tr("Finishing").to_string()
                    } else {
                        format!("{:.0}%", p * 100.0)
                    };
                    if p > 0.0 {
                        ui.add(
                            egui::ProgressBar::new(p)
                                .desired_width(180.0)
                                .fill(crate::theme::c(th.accent)),
                        );
                        ui.label(text);
                    }
                    if ui
                        .add_enabled(!job.watch.stopped(), egui::Button::new(tr("Cancel")))
                        .on_hover_text(tr("The file stays as it was"))
                        .clicked()
                    {
                        job.watch.stop();
                    }
                });
            });
        });
}

/// A stand-in job a third done, while the sender is held (for pictures).
#[cfg(test)]
pub fn demo(st: &mut State) -> std::sync::mpsc::Sender<impl Sized> {
    let (tx, rx) = channel();
    let d = st.doc().unwrap();
    let watch = Arc::new(Watch::new(100));
    watch.add(37);
    st.edit_job = Some(EditJob {
        doc: d.id,
        from: d.buf.clone(),
        label: "Noise Reduction".into(),
        watch,
        rx,
        then: Box::new(|_| {}),
        started: Instant::now() - Duration::from_secs(1),
    });
    tx
}

#[cfg(test)]
pub fn settle(st: &mut State) {
    while st.edit_job.is_some() {
        poll(st);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Mode;
    use af2_dsp::Effect;

    /// A file long enough that an edit of all of it runs in the background.
    fn long() -> State {
        let n = AT_ONCE / 2 + 5_000;
        let mut st = State::new();
        let ch: Vec<f32> = (0..n).map(|i| ((i % 700) as f32 - 350.0) / 1024.0).collect();
        let buf = AudioBuffer {
            rate: 48_000,
            channels: vec![ch.clone().into(), ch.into()],
        };
        let id = st.add_doc("long".into(), None, buf);
        st.current = Some(id);
        st.mode = Mode::Waveform;
        st.effect_values.insert(Effect::Amplify, vec![-6.0]);
        st.effect_values.insert(Effect::Speed, vec![2.0]);
        st
    }

    /// `st.edit_job` with a result that waits until told to go on.
    fn held(st: &mut State) -> std::sync::mpsc::Sender<()> {
        let (go, wait) = channel::<()>();
        let r = Range::new(0, st.doc().unwrap().buf.frames());
        let work = move |mut seg: AudioBuffer, _: &AudioBuffer, _: &Watch| {
            let _ = wait.recv();
            for c in &mut seg.channels {
                c.iter_mut().for_each(|s| *s = -*s);
            }
            seg
        };
        assert!(on_range(st, "Held", r, 100, work, |st| st.toast("landed")));
        assert!(st.edit_job.is_some());
        go
    }

    #[test]
    fn a_long_edit_lands_as_the_same_one_undo_step() {
        for (e, clip) in [(Effect::Amplify, false), (Effect::Speed, false), (Effect::Reverse, true)] {
            let mut st = long();
            let from = st.doc().unwrap().buf.clone();
            if clip {
                // One channel only, and the other left alone.
                let d = st.doc_mut().unwrap();
                d.chans = d.chans.toggle(1);
            }
            let want = e.process(&from, &st.effect_values(e));
            st.apply_effect(e);
            assert!(st.edit_job.is_some(), "in the background");
            assert!(Arc::ptr_eq(&st.doc().unwrap().buf, &from), "untouched meanwhile");
            settle(&mut st);
            let d = st.doc().unwrap();
            assert!(d.buf.channels[0] == want.channels[0]);
            let other = if clip { &from } else { &want };
            assert!(d.buf.channels[1] == other.channels[1]);
            assert!(*d.peaks == Peaks::build(&d.buf));
            assert!(d.dirty);
            st.undo();
            assert!(*st.doc().unwrap().buf == *from);
            assert_eq!(st.doc().unwrap().history.undo_len(), 0);
            st.redo();
            assert!(st.doc().unwrap().buf.channels[0] == want.channels[0]);
        }
    }

    #[test]
    fn cancel_leaves_the_file_as_it_was() {
        let mut st = long();
        let from = st.doc().unwrap().buf.clone();
        let go = held(&mut st);
        st.edit_job.as_ref().unwrap().watch.stop();
        let _ = go.send(());
        settle(&mut st);
        let d = st.doc().unwrap();
        assert!(Arc::ptr_eq(&d.buf, &from) && !d.dirty);
        assert_eq!(d.history.undo_len(), 0);
        assert!(st.toasts.iter().all(|t| t.text != "landed"));
    }

    /// While an edit runs its file takes no other edit, undo or save, but
    /// markers go in, and stay when the edit lands. Other files are free.
    #[test]
    fn the_file_waits_for_its_edit() {
        let mut st = long();
        let id = st.current;
        let from = st.doc().unwrap().buf.clone();
        let go = held(&mut st);
        st.doc_mut().unwrap().sel = Some((1.0, 2.0));
        st.edit_delete("Delete");
        st.edit_cut();
        st.edit_paste();
        st.edit_crop();
        st.undo();
        st.apply_effect(Effect::Invert);
        assert!(!crate::level_hud::apply(&mut st, 3.0));
        crate::export::save_in_place(&mut st);
        assert!(!st.export.open);
        st.close_doc(id.unwrap());
        assert!(Arc::ptr_eq(&st.doc().unwrap().buf, &from));
        st.add_marker_at(1.5);
        let other = st.add_doc("other".into(), None, AudioBuffer::new(48_000, 1, 4_800));
        st.current = Some(other);
        st.insert_buffer("Insert", AudioBuffer::new(48_000, 1, 100));
        assert_eq!(st.doc().unwrap().buf.frames(), 4_900);
        st.current = id;
        let _ = go.send(());
        settle(&mut st);
        let d = st.doc().unwrap();
        assert_eq!(d.markers.len(), 1);
        assert_eq!(d.buf.channels[0][3], -from.channels[0][3]);
        assert!(st.toasts.iter().any(|t| t.text == "landed"));
    }

    /// The rack empties when a long Apply is in the file, not before, and
    /// not when it was changed meanwhile.
    #[test]
    fn the_rack_empties_when_a_long_apply_lands() {
        crate::fx::register();
        for change in [false, true] {
            let mut st = long();
            let mut slot = crate::rack::new_slot("af.gain");
            slot.values = crate::fx::defaults("af.gain");
            slot.values[0] = -6.0;
            st.file_chain = vec![slot.clone()];
            crate::rack::apply_file_rack(&mut st);
            assert_eq!(st.file_chain.len(), 1);
            if change {
                st.file_chain.push(slot.clone());
            }
            settle(&mut st);
            assert_eq!(st.file_chain.len(), if change { 2 } else { 0 });
            st.undo();
            assert_eq!(st.file_chain, vec![slot.clone()], "undo brings back what was applied");
        }
    }

    /// Closing the program waits for the edit, then asks about its file.
    #[test]
    fn closing_waits_for_the_edit() {
        let mut st = long();
        assert!(crate::quit_flow::QuitFlow::start(&st).is_none(), "nothing unsaved");
        let go = held(&mut st);
        let mut flow = crate::quit_flow::QuitFlow::start(&st).expect("the edit is waited for");
        let ctx = egui::Context::default();
        let mut frame = |st: &mut State| {
            let mut done = false;
            let _ = ctx.run(Default::default(), |ctx| {
                done = !matches!(
                    crate::quit_flow::run(ctx, st, &mut flow),
                    crate::quit_flow::Outcome::Asking
                );
            });
            done
        };
        assert!(!frame(&mut st));
        let _ = go.send(());
        settle(&mut st);
        assert!(st.doc().unwrap().dirty);
        assert!(!frame(&mut st), "asks about the file now unsaved");
        st.doc_mut().unwrap().dirty = false;
        assert!(frame(&mut st), "and then closes");
    }
}
