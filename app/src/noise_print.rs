// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Noise profiles. In the Waveform editor: select a stretch of only
//! background (room tone before anyone speaks), Capture Noise Print, then
//! Reduce Noise with Print on the file or a selection; the print is kept
//! per channel until the next capture. And for the Noise Reducer and Hiss
//! Reducer in any rack: their Learn button takes the noise from the
//! selection, or from the quietest moments when nothing is selected.

use std::sync::mpsc::{channel, Receiver, TryRecvError};

use af2_core::AudioBuffer;
use af2_dsp::denoise::Settings;
use af2_dsp::noise::{self, NoisePrint};
use af2_fx::effects::restore;
use egui::RichText;

use crate::i18n::tr;
use crate::rack::FILE;
use crate::state::State;
use crate::theme::c;

/// The shortest stretch a print is learned from.
pub const MIN_SECS: f64 = 0.25;

pub struct NoisePrintUi {
    /// One print per channel, the rate it was learned at and the length
    /// it was learned from.
    pub print: Option<(Vec<NoisePrint>, u32, f64)>,
    pub open: bool,
    pub set: Settings,
    learning: Option<Learning>,
}

impl Default for NoisePrintUi {
    fn default() -> Self {
        Self {
            print: None,
            open: false,
            set: Settings { reduction_db: 12.0, ..Default::default() },
            learning: None,
        }
    }
}

/// A profile being learned for a rack's slot, in the background.
struct Learning {
    target: u16,
    slot: usize,
    rx: Receiver<Option<String>>,
}

/// Whether a profile is being learned for this slot.
pub fn busy(st: &State, target: u16, slot: usize) -> bool {
    st.noise_print.learning.as_ref().is_some_and(|l| (l.target, l.slot) == (target, slot))
}

/// The profile learned for this slot, once, when it is ready.
pub fn learned(st: &mut State, target: u16, slot: usize) -> Option<String> {
    if !busy(st, target, slot) {
        return None;
    }
    let got = st.noise_print.learning.as_ref()?.rx.try_recv();
    if got == Err(TryRecvError::Empty) {
        return None;
    }
    st.noise_print.learning = None;
    let d = got.ok().flatten();
    if d.is_none() {
        st.error(tr("There was no sound to learn the noise from."));
    }
    d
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

/// Learns the noise for a rack's slot from the sound that reaches it.
pub fn learn_for(st: &mut State, target: u16, slot: usize) {
    use af2_engine::MASTER;
    let (tx, rx) = channel();
    let mut work: Option<Box<dyn FnOnce() -> Option<String> + Send>> = None;
    if target == FILE {
        if let Some(d) = st.doc() {
            let (buf, sel) = (d.buf.clone(), d.sel);
            work = Some(Box::new(move || profile(&buf, sel)));
        }
    } else {
        let sel = st.session_sel;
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
        st.error(tr("There was no sound to learn the noise from."));
        return;
    };
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    st.noise_print.learning = Some(Learning { target, slot, rx });
}

/// Learns a print from the selection.
pub fn capture(st: &mut State) {
    let Some(d) = st.doc() else {
        st.error(tr("Open a file in the Waveform editor first."));
        return;
    };
    let Some((a, b)) = d.sel.filter(|s| s.1 - s.0 >= MIN_SECS) else {
        st.toast(tr(
            "Select at least a quarter of a second of only background noise first.",
        ));
        return;
    };
    let r = d.frames_of((a, b));
    let seg = d.buf.slice(r);
    let rate = d.buf.rate;
    let prints: Vec<NoisePrint> = seg.channels.iter().map(|c| noise::learn(c, rate)).collect();
    st.noise_print.print = Some((prints, rate, b - a));
    st.toast(format!("Noise print captured from {:.2} s", b - a));
}

pub fn show(ctx: &egui::Context, st: &mut State) {
    if !st.noise_print.open {
        return;
    }
    let th = st.theme.clone();
    let mut open = true;
    let mut apply = false;
    egui::Window::new(tr("Reduce Noise with Print"))
        .open(&mut open)
        .resizable(false)
        .show(ctx, |ui| {
            let np = &mut st.noise_print;
            match &np.print {
                Some((_, rate, secs)) => ui.label(
                    RichText::new(format!("Print: {secs:.2} s at {rate} Hz"))
                        .size(11.0)
                        .color(c(th.text_dim)),
                ),
                None => ui.label(
                    RichText::new(tr("No print yet: select only background noise and use Effects > Capture Noise Print."))
                        .size(11.0)
                        .color(c(th.meter_high)),
                ),
            };
            egui::Grid::new("np").num_columns(2).show(ui, |ui| {
                ui.label(tr("Reduction"));
                ui.add(egui::Slider::new(&mut np.set.reduction_db, 0.0..=40.0).suffix(" dB"));
                ui.end_row();
                ui.label(tr("Threshold"));
                ui.add(egui::Slider::new(&mut np.set.threshold_db, -6.0..=6.0).fixed_decimals(1).suffix(" dB"))
                    .on_hover_text(tr("Higher treats more of the sound as noise"));
                ui.end_row();
                ui.label(tr("Smoothing"));
                let mut pc = np.set.smoothing * 100.0;
                if ui
                    .add(egui::Slider::new(&mut pc, 0.0..=100.0).fixed_decimals(0).suffix(" %"))
                    .on_hover_text(tr("Higher leaves a steadier background; lower keeps more faint detail"))
                    .changed()
                {
                    np.set.smoothing = pc / 100.0;
                }
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut np.set.removed, tr("Output Noise Only"));
                ui.end_row();
            });
            if ui
                .add_enabled(np.print.is_some(), egui::Button::new(tr("Apply")))
                .clicked()
            {
                apply = true;
            }
        });
    if apply {
        let set = st.noise_print.set;
        let Some((prints, rate, _)) = st.noise_print.print.clone() else {
            return;
        };
        let fft = crate::spectral_select::edit_fft(st);
        let Some(d) = st.doc() else { return };
        if d.buf.rate != rate {
            st.toast(tr(
                "The print was captured at another sample rate: capture one from this file.",
            ));
            return;
        }
        // (With a spectral selection, only the sounds it covers.)
        let r = d.fx_target(fft);
        let total = r.len() * d.buf.num_channels();
        let run = move |mut seg: af2_core::AudioBuffer, _: &_, watch: &_| {
            let rate = seg.rate;
            noise::reduce_channels(&mut seg.channels, rate, Some(&prints), &set, watch);
            seg
        };
        crate::edit_job::on_range(st, "Noise Reduction (print)", r, total, run, |_| {});
        open = false;
    }
    st.noise_print.open = open;
}

#[cfg(test)]
mod tests {
    use super::*;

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
        learn_for(&mut st, target, 0);
        assert!(busy(&st, target, 0) && !busy(&st, target, 1));
        let d = loop {
            if let Some(d) = learned(&mut st, target, 0) {
                break d;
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
}
