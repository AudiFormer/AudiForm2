// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Noise profiles for the Noise Reducer. Put in a rack it learns the
//! noise by itself, from the quietest moments of the file, clip or track
//! it is on. Its Learn button (and Capture Noise Print, in the Waveform
//! editor) takes it from the selection instead: a stretch of only
//! background, like the room before anyone speaks.

use std::sync::mpsc::{channel, Receiver, TryRecvError};

use af2_core::AudioBuffer;
use af2_dsp::noise::{self, NoisePrint};
use af2_fx::effects::restore;

use crate::i18n::tr;
use crate::rack::{in_file, FILE, MENU};
use crate::state::State;

/// The shortest stretch a print is learned from.
pub const MIN_SECS: f64 = 0.25;

/// What a slot's data says until its noise has been learned.
pub const AUTO: &str = "auto";

#[derive(Default)]
pub struct NoisePrintUi {
    learning: Option<Learning>,
}

/// A profile being learned for a rack's slot, in the background.
struct Learning {
    target: u16,
    slot: usize,
    /// Begun by itself: nothing is said if it finds nothing.
    auto: bool,
    rx: Receiver<Option<String>>,
}

/// Whether a profile is being learned for this slot.
pub fn busy(st: &State, target: u16, slot: usize) -> bool {
    st.noise_print.learning.as_ref().is_some_and(|l| (l.target, l.slot) == (target, slot))
}

/// The profile learned for this slot (none: there was nothing to learn
/// from), once, when it is ready.
pub fn learned(st: &mut State, target: u16, slot: usize) -> Option<Option<String>> {
    if !busy(st, target, slot) {
        return None;
    }
    let got = st.noise_print.learning.as_ref()?.rx.try_recv();
    if got == Err(TryRecvError::Empty) {
        return None;
    }
    let auto = st.noise_print.learning.take().is_some_and(|l| l.auto);
    let d = got.ok().flatten();
    if d.is_none() && !auto {
        st.error(tr("There was no sound to learn the noise from."));
    }
    Some(d)
}

/// The slot's own live picture (see `restore::view`).
pub fn view_for(st: &mut State, target: u16, slot: usize) -> usize {
    let id = crate::rack::chain_of(st, target).and_then(|c| c.get(slot)).map(|s| s.effect.clone());
    let info = id.and_then(|id| af2_fx::info(&id));
    let Some(mi) = info.and_then(|i| i.params.iter().position(|p| p.key == "meter")) else {
        return 0;
    };
    crate::tube_master_ui::claim(st, target, slot, mi, restore::VIEWS, &[restore::NOISE, restore::HISS])
}

/// The profile of `buf` between `sel` (seconds), or of its quietest
/// moments where nothing (or next to nothing) is selected.
fn profile(buf: &AudioBuffer, sel: Option<(f64, f64)>) -> Option<String> {
    let at = |t: f64| ((t.max(0.0) * f64::from(buf.rate)) as usize).min(buf.frames());
    let part = sel.map(|(a, b)| at(a)..at(b)).filter(|r| r.len() as f64 >= MIN_SECS * f64::from(buf.rate));
    let of = |ch: &[f32]| match &part {
        Some(r) => noise::learn(&ch[r.clone()], buf.rate),
        None => noise::estimate(ch, buf.rate),
    };
    let found: Vec<NoisePrint> = std::thread::scope(|s| {
        let all: Vec<_> = buf.channels.iter().take(2).map(|ch| s.spawn(|| of(ch))).collect();
        all.into_iter().filter_map(|j| j.join().ok()).collect()
    });
    let any = found.iter().any(|p| p.density.iter().any(|v| *v > 0.0));
    any.then(|| restore::profile_json(&found))
}

/// Learns the noise for a rack's slot from the sound that reaches it: by
/// itself (`auto`, from all of it, after any other) or because Learn was
/// pressed (from the selection if there is one, in place of any other).
pub fn start(st: &mut State, target: u16, slot: usize, auto: bool) {
    use af2_engine::MASTER;
    if auto {
        let busy = |l: &Learning| {
            (l.target, l.slot) == (target, slot)
                || l.slot != crate::panels::DIALOG_SLOT
                || l.rx.try_recv() == Err(TryRecvError::Empty)
        };
        if st.noise_print.learning.as_ref().is_some_and(busy) {
            return;
        }
    }
    let (tx, rx) = channel();
    let mut work: Option<Box<dyn FnOnce() -> Option<String> + Send>> = None;
    if in_file(target) {
        if let Some(d) = st.doc() {
            let (buf, sel) = (d.buf.clone(), d.sel.filter(|_| !auto));
            work = Some(Box::new(move || profile(&buf, sel)));
        }
    } else {
        let sel = st.session_sel.filter(|_| !auto);
        let mut s = st.heard_session().into_owned();
        // The effects from this one on are not in what it hears.
        let mut whose = None;
        if target == MASTER {
            s.master_chain.truncate(slot);
        } else if let Some(id) = crate::rack::clip_of(st, target) {
            if let Some((ti, ci)) = s.find_clip(id) {
                let t = &mut s.tracks[ti];
                let mut clip = t.clips.swap_remove(ci);
                clip.props.chain.truncate(slot);
                t.clips = vec![clip];
                t.chain.clear();
                whose = Some(t.id);
            }
        } else if let Some(t) = s.tracks.get_mut(target as usize) {
            t.chain.truncate(slot);
            whose = Some(t.id);
        }
        let media: std::collections::HashMap<_, _> = s
            .tracks
            .iter()
            .filter(|t| whose.is_none_or(|id| t.id == id) || t.kind != af2_core::TrackKind::Audio)
            .flat_map(|t| &t.clips)
            .filter_map(|c| st.heard_media(c.media).map(|b| (c.media, b)))
            .collect();
        let get = move |m| media.get(&m).cloned();
        if let Some(id) = whose {
            if s.tracks.iter().any(|t| t.id == id && t.kind == af2_core::TrackKind::Bus) {
                if auto {
                    let (_, rx) = channel();
                    st.noise_print.learning = Some(Learning { target, slot, auto, rx });
                    return;
                }
                st.toast(tr("A bus can't be learned from: put the effect on a track, a clip or the Master, or use Adaptive."));
                return;
            }
            work = Some(Box::new(move || {
                let (start, buf) = crate::archive::render_alone(&s, id, &get)?;
                profile(&buf, sel.map(|(a, b)| (a - start, b - start)))
            }));
        } else if target == MASTER {
            let end = s.tracks.iter().flat_map(|t| &t.clips).map(|c| c.start + c.length).fold(0.0, f64::max);
            let (a, b) = sel.filter(|s| s.1 - s.0 >= MIN_SECS).unwrap_or((0.0, end));
            if b > a {
                work = Some(Box::new(move || {
                    let p = af2_engine::mix_program(&s, &get, s.rate);
                    profile(&af2_engine::render(p, s.rate, a, b), sel.map(|_| (0.0, b - a)))
                }));
            }
        }
    }
    let Some(work) = work else {
        if auto {
            // (Over at once, with nothing found.)
            let (_, rx) = channel();
            st.noise_print.learning = Some(Learning { target, slot, auto, rx });
            return;
        }
        st.error(tr("There was no sound to learn the noise from."));
        return;
    };
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    st.noise_print.learning = Some(Learning { target, slot, auto, rx });
}

/// Learns what is still to be learned and hands it to the slots, whether
/// or not their windows are open. Called every frame.
pub fn tend(st: &mut State) {
    // One that is done goes to its slot, whoever asked for it (the effect
    // window off the rack takes its own).
    let at = st.noise_print.learning.as_ref().map(|l| (l.target, l.slot));
    if let Some((target, slot)) = at.filter(|a| a.1 != crate::panels::DIALOG_SLOT) {
        if let Some(d) = learned(st, target, slot) {
            give(st, target, slot, d);
        }
    }
    let Some((target, slot)) = waiting(st) else { return };
    start(st, target, slot, true);
}

/// The first Noise Reducer still to learn its noise.
fn waiting(st: &State) -> Option<(u16, usize)> {
    let find = |c: &[af2_core::EffectSlot]| {
        c.iter().position(|s| s.effect == restore::NOISE && s.data.as_deref() == Some(AUTO))
    };
    if let Some(k) = find(&st.file_chain).filter(|_| st.doc().is_some()) {
        return Some((FILE, k));
    }
    if let Some(k) = find(&st.menu_fx).filter(|_| st.doc().is_some()) {
        return Some((MENU, k));
    }
    st.session.tracks.iter().enumerate().find_map(|(t, tr)| Some((t as u16, find(&tr.chain)?)))
}

fn give(st: &mut State, target: u16, slot: usize, d: Option<String>) {
    let at = af2_fx::info(restore::NOISE).and_then(|i| i.params.iter().position(|p| p.key == "profile"));
    if let Some(s) = crate::rack::chain_of(st, target).and_then(|c| c.get_mut(slot)) {
        // (The slot may hold another effect by now; and when nothing was
        // found, the noise learned before stays.)
        let takes = s.effect == restore::NOISE || s.effect == restore::HISS;
        if !takes || (d.is_none() && s.data.as_deref() != Some(AUTO)) {
            return;
        }
        if let Some(v) = at.and_then(|k| s.values.get_mut(k)).filter(|_| d.is_some()) {
            *v = 1.0;
        }
        s.data = d;
    }
    if !in_file(target) {
        st.session_version += 1;
        st.session_dirty = true;
    }
}

/// Before the file's rack (or the effect open from the menu) is applied:
/// what is still being learned is learned now.
pub fn settle(st: &mut State, target: u16) {
    for k in 0..crate::rack::chain_of(st, target).map_or(0, |c| c.len()) {
        let Some(s) = crate::rack::chain_of(st, target).and_then(|c| c.get(k)) else { return };
        if s.effect == restore::NOISE && s.data.as_deref() == Some(AUTO) {
            let Some(buf) = st.doc().map(|d| d.buf.clone()) else { return };
            give(st, target, k, profile(&buf, None));
        }
    }
}

/// Capture Noise Print: the Noise Reducer, with the noise learned from
/// the selection.
pub fn capture(st: &mut State) {
    let Some(d) = st.doc() else {
        st.error(tr("Open a file in the Waveform editor first."));
        return;
    };
    if d.sel.is_none_or(|s| s.1 - s.0 < MIN_SECS) {
        st.toast(tr(
            "Select at least a quarter of a second of only background noise first.",
        ));
        return;
    }
    st.mode = crate::state::Mode::Waveform;
    if crate::ui::file_hears_rack(st) {
        crate::rack::open_from_menu(st, restore::NOISE);
        start(st, MENU, 0, false);
    } else {
        st.fx_pick = Some(restore::NOISE.to_string());
        st.effect_dialog = true;
        start(st, FILE, crate::panels::DIALOG_SLOT, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_dsp::denoise::Settings;

    #[test]
    fn a_print_from_one_channel_serves_the_rest() {
        let mut s = 9u32;
        let mut rng = move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s as f32 / u32::MAX as f32) * 2.0 - 1.0
        };
        let hiss: Vec<f32> = (0..48_000).map(|_| rng() * 0.02).collect();
        let prints = vec![noise::learn(&hiss, 48_000)];
        let mut chans = af2_core::chans(vec![hiss.clone(), hiss.clone(), hiss.clone()]);
        let set = Settings { reduction_db: 20.0, ..Default::default() };
        noise::reduce_channels(&mut chans, 48_000, Some(&prints), &set, &Default::default());
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        for ch in &chans {
            assert!(rms(&ch[4000..44_000]) < rms(&hiss[4000..44_000]) * 0.3);
        }
    }

    fn hiss(n: usize, mut s: u32, amp: f32) -> Vec<f32> {
        let mut r = move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as f32 / u32::MAX as f32 - 0.5
        };
        (0..n).map(|_| (r() + r() + r() + r()) * amp * 1.732).collect()
    }

    /// Learn on a track takes the noise as it reaches the effect, and the
    /// effect then leaves the music and sinks the noise.
    #[test]
    fn a_track_learns_its_noise() {
        crate::fx::register();
        let rate = 48_000;
        let x: Vec<f32> = hiss(rate * 6, 3, 0.01)
            .iter()
            .enumerate()
            .map(|(i, v)| v + if i < rate { 0.0 } else { (i as f32 * 0.05).sin() * 0.2 })
            .collect();
        let mut st = State::new();
        st.session = af2_core::Session::new("t", rate as u32, 0);
        let b = AudioBuffer { rate: rate as u32, channels: vec![x.clone().into(), x.into()] };
        let id = st.add_doc("x".into(), None, b);
        let track = st.add_track_kind(af2_core::TrackKind::Audio);
        st.place_doc(id, track, 0.0);
        let ti = st.session.tracks.iter().position(|t| !t.clips.is_empty()).unwrap() as u16;
        let target = ti;
        st.chain_mut(target).unwrap().push(crate::rack::new_slot(restore::NOISE));
        st.session_sel = Some((0.1, 0.9));
        start(&mut st, target, 0, false);
        assert!(busy(&st, target, 0) && !busy(&st, target, 1));
        let d = loop {
            if let Some(d) = learned(&mut st, target, 0) {
                break d.expect("it found nothing");
            }
            assert!(busy(&st, target, 0), "it found nothing");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let p = restore::profile_of(Some(&d));
        assert_eq!(p.len(), 2);
        // Rendered at the clip's own level, so the noise is the file's.
        let want = 0.01f32.powi(2) / rate as f32;
        let mid = p[0].density[900] / want;
        assert!((0.5..2.0).contains(&mid), "{mid}");
        // Two reducers get a picture each.
        st.chain_mut(target).unwrap().push(crate::rack::new_slot(restore::HISS));
        let (a, b) = (view_for(&mut st, target, 0), view_for(&mut st, target, 1));
        assert!(a > 0 && b > 0 && a != b);
        assert_eq!(a, view_for(&mut st, target, 0));
    }
    /// Picked from the menu it learns the noise by itself, and is then
    /// heard turning it down; Apply does not wait to be asked twice.
    #[test]
    fn it_learns_by_itself() {
        crate::fx::register();
        let rate = 48_000;
        let noise = hiss(rate * 6, 3, 0.01);
        let x: Vec<f32> = noise
            .iter()
            .enumerate()
            .map(|(i, v)| v + if (i / rate) % 2 == 0 { 0.0 } else { (i as f32 * 0.05).sin() * 0.2 })
            .collect();
        let pick = || {
            let mut st = State::new();
            st.mode = crate::state::Mode::Waveform;
            let b = AudioBuffer { rate: rate as u32, channels: vec![x.clone().into(), x.clone().into()] };
            st.current = Some(st.add_doc("x".into(), None, b));
            // (What is selected is to be cleaned, not learned from.)
            st.doc_mut().unwrap().sel = Some((1.2, 1.8));
            let item = crate::fx_menu::Item::Fx(restore::NOISE.into(), String::new());
            crate::ui::pick_effect(&mut st, item, false, &mut None, &mut None);
            assert_eq!(st.file_chain[0].data.as_deref(), Some(AUTO));
            st
        };
        let mut st = pick();
        for _ in 0..2000 {
            tend(&mut st);
            if waiting(&st).is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let got = restore::profile_of(st.file_chain[0].data.as_deref());
        let over = 10.0 * (got[0].density[900] / (0.01f32.powi(2) / rate as f32)).log10();
        assert!(over.abs() < 2.0, "{over}");
        // Applied before it had the time to learn.
        let mut st = pick();
        st.doc_mut().unwrap().sel = None;
        crate::rack::apply_file_rack(&mut st);
        let buf = st.doc().unwrap().buf.clone();
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let quiet = 2 * rate + 12_000..3 * rate - 12_000;
        let cut = 20.0 * (rms(&buf.channels[0][quiet.clone()]) / rms(&noise[quiet])).log10();
        assert!((-13.0..-10.5).contains(&cut), "{cut}");
    }
}
