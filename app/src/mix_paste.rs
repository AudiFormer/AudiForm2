// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Edit > Mix Paste: pastes a clipboard, or a file, into the open file
//! with levels of its own: put in between, mixed on top, written over, or
//! multiplied with what is there.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use af2_core::{AudioBuffer, Range};
use egui::{vec2, Align2, RichText};
use serde::{Deserialize, Serialize};

use crate::i18n::{mark, tr};
use crate::state::{Mode, State, View};
use crate::theme::c;
use crate::wave_channels::ChannelSet;

/// The most samples (all channels together) one paste may be.
const MOST: usize = 1 << 31;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Kind {
    /// In between: what follows moves later. Replaces a selection.
    Insert,
    /// On top of what is there.
    #[default]
    Overlap,
    /// In place of what is there, over the pasted length.
    Overwrite,
    /// The two multiplied.
    Modulate,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::Insert, Kind::Overlap, Kind::Overwrite, Kind::Modulate];

    fn label(self) -> &'static str {
        match self {
            Kind::Insert => mark("Insert"),
            Kind::Overlap => mark("Overlap (Mix)"),
            Kind::Overwrite => mark("Overwrite"),
            Kind::Modulate => mark("Modulate"),
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Kind::Insert => mark("Puts it in at the playhead, and what follows moves later. Replaces a selection."),
            Kind::Overlap => mark("Mixes it with what is there, from the playhead or the start of the selection"),
            Kind::Overwrite => mark("Replaces what is there for as long as the pasted audio lasts"),
            Kind::Modulate => mark("Multiplies the two, as ring modulation does"),
        }
    }

    /// Whether what is there is still heard under the paste.
    fn mixes(self) -> bool {
        matches!(self, Kind::Overlap | Kind::Modulate)
    }
}

/// The window's settings, kept for the next time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Percent.
    pub copied: f64,
    pub existing: f64,
    pub invert: bool,
    pub crossfade: bool,
    pub fade_ms: f64,
    pub kind: Kind,
    pub repeat: bool,
    pub times: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            copied: 100.0,
            existing: 100.0,
            invert: false,
            crossfade: true,
            fade_ms: 50.0,
            kind: Kind::default(),
            repeat: false,
            times: 2,
        }
    }
}

impl Settings {
    fn repeats(&self) -> usize {
        if self.repeat { self.times.clamp(1, 1000) } else { 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    Clipboard(usize),
    File,
}

pub struct Window {
    s: Settings,
    source: Source,
    path: Option<PathBuf>,
    /// The file picked, being read, and then read.
    reading: Option<Receiver<Result<AudioBuffer, String>>>,
    file: Option<Arc<AudioBuffer>>,
    failed: Option<String>,
}

impl Window {
    fn read(&mut self, path: PathBuf) {
        let (tx, rx) = channel();
        let p = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(af2_io::decode_file(&p));
        });
        (self.path, self.reading, self.file, self.failed) = (Some(path), Some(rx), None, None);
        self.source = Source::File;
    }

    fn poll(&mut self) {
        let Some(rx) = &self.reading else { return };
        match rx.try_recv() {
            Ok(Ok(b)) => self.file = Some(Arc::new(b)),
            Ok(Err(e)) => self.failed = Some(e),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => self.failed = Some(tr("The file could not be read.").into()),
        }
        self.reading = None;
    }

    /// What would be pasted: its frames, rate and channels.
    fn size(&self, st: &State) -> Option<(usize, u32, usize)> {
        let of = |b: &AudioBuffer| (b.frames() > 0).then(|| (b.frames(), b.rate, b.num_channels()));
        match self.source {
            Source::Clipboard(n) => st.clipboards[n].as_ref().and_then(of),
            Source::File => self.file.as_deref().and_then(of),
        }
    }
}

/// Opens the window for the file in the Waveform editor.
pub fn open(st: &mut State) {
    if st.mode != Mode::Waveform || st.doc().is_none() {
        st.error(tr("Open a file in the Waveform editor first."));
        return;
    }
    let full = |n: &usize| st.clipboards[*n].as_ref().is_some_and(|b| b.frames() > 0);
    let source = Some(st.clip_slot).filter(full).or_else(|| (0..5).find(full)).map_or(Source::File, Source::Clipboard);
    st.mix_paste = Some(Window { s: st.prefs.mix_paste.clone(), source, path: None, reading: None, file: None, failed: None });
}

/// The window, when open.
pub fn show(ctx: &egui::Context, st: &mut State) {
    let Some(mut w) = st.mix_paste.take() else { return };
    w.poll();
    if w.reading.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(60));
    }
    let Some(part) = st.doc().filter(|_| st.mode == Mode::Waveform).map(|d| d.chans.some_off()) else { return };
    let th = st.theme.clone();
    let (mut open, mut done) = (true, None);
    crate::ui::popup(ctx, egui::Id::new(("af2-popup", "mix_paste.rs", 0)), tr("Mix Paste"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .pivot(Align2::CENTER_CENTER)
        .default_pos(ctx.screen_rect().center())
        .show(ctx, |ui| done = body(ui, st, &mut w, &th, part));
    match done {
        Some(true) => {
            st.prefs.mix_paste = w.s.clone();
            st.prefs.save();
            let clip = match w.source {
                Source::Clipboard(n) => st.clipboards[n].clone().map(Arc::new),
                Source::File => w.file.clone(),
            };
            if let Some(clip) = clip {
                paste(st, clip, &w.s);
            }
        }
        None if open => st.mix_paste = Some(w),
        _ => {}
    }
}

fn head(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(tr(text)).strong());
}

/// Some(true) for OK, Some(false) for Cancel.
fn body(ui: &mut egui::Ui, st: &State, w: &mut Window, th: &crate::theme::Theme, part: bool) -> Option<bool> {
    use crate::widgets::Slider;
    let dim = c(th.text_dim);
    ui.set_width(430.0);
    head(ui, mark("Volume"));
    ui.spacing_mut().slider_width = 230.0;
    egui::Grid::new("mix-paste-levels").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
        ui.label(tr("Copied audio"));
        ui.add(Slider::new(&mut w.s.copied, 0.0..=200.0).suffix("%"));
        ui.end_row();
        let on = w.s.kind.mixes();
        ui.add_enabled(on, egui::Label::new(tr("Existing audio")));
        ui.add_enabled(on, Slider::new(&mut w.s.existing, 0.0..=200.0).suffix("%"))
            .on_disabled_hover_text(tr("Only where the two are heard together: Overlap and Modulate"));
        ui.end_row();
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut w.s.invert, tr("Invert copied audio"))
            .on_hover_text(tr("Flips its polarity: mixed over the same sound, it takes that sound away"));
        ui.add_space(12.0);
        ui.checkbox(&mut w.s.crossfade, tr("Crossfade"))
            .on_hover_text(tr("Fades between the two at the start and the end of the paste"));
        ui.add_enabled(w.s.crossfade, egui::DragValue::new(&mut w.s.fade_ms).range(1.0..=10_000.0).speed(1.0).max_decimals(1).suffix(" ms"));
    });

    ui.add_space(4.0);
    ui.columns(2, |col| {
        let ui = &mut col[0];
        head(ui, mark("Paste type"));
        for k in Kind::ALL {
            ui.radio_value(&mut w.s.kind, k, tr(k.label())).on_hover_text(tr(k.tip()));
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut w.s.repeat, tr("Loop")).on_hover_text(tr("Pastes it several times, one after another"));
            ui.add_enabled(w.s.repeat, egui::DragValue::new(&mut w.s.times).range(1..=1000).speed(0.1).suffix("x"));
        });
        let ui = &mut col[1];
        head(ui, mark("Audio source"));
        let clip = matches!(w.source, Source::Clipboard(_));
        let name = |n: usize| match &st.clipboards[n] {
            Some(b) => tr!("Clipboard {0} ({1} s)", n + 1, format!("{:.2}", b.duration_secs())),
            None => tr!("Clipboard {0} (empty)", n + 1),
        };
        let shown = match w.source {
            Source::Clipboard(n) => n,
            Source::File => st.clip_slot,
        };
        if ui.radio(clip, tr("From clipboard")).clicked() {
            w.source = Source::Clipboard(shown);
        }
        ui.indent("mix-paste-clip", |ui| {
            egui::ComboBox::from_id_salt("mix-paste-clip-box").selected_text(name(shown)).width(160.0).show_ui(ui, |ui| {
                for n in 0..5 {
                    if ui.selectable_label(w.source == Source::Clipboard(n), name(n)).clicked() {
                        w.source = Source::Clipboard(n);
                    }
                }
            });
        });
        let mut browse = false;
        if ui.radio(!clip, tr("From file")).clicked() {
            w.source = Source::File;
            browse = w.path.is_none();
        }
        ui.indent("mix-paste-file", |ui| {
            browse |= ui.button(tr("Browse...")).clicked();
            if let Some(p) = &w.path {
                let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                ui.add(egui::Label::new(RichText::new(name).size(11.0)).truncate()).on_hover_text(p.display().to_string());
            }
        });
        if browse {
            let d = crate::file_dialog::FileDialog::new().add_filter(tr("Audio"), af2_io::EXTENSIONS);
            if let Some(p) = d.pick_file() {
                w.read(p);
            }
        }
    });

    ui.add_space(4.0);
    let size = w.size(st);
    let long = size.is_some_and(|(n, rate, _)| {
        let d = st.doc().map_or((rate, 2), |d| (d.buf.rate, d.buf.num_channels()));
        n as f64 * d.0 as f64 / rate.max(1) as f64 * w.s.repeats() as f64 * d.1 as f64 > MOST as f64
    });
    let note = match (size, w.source) {
        (_, Source::File) if w.reading.is_some() => tr("Reading the file...").to_string(),
        (_, Source::File) if w.failed.is_some() => w.failed.clone().unwrap_or_default(),
        (None, Source::File) => tr("Pick a file to paste.").to_string(),
        (None, _) => tr("This clipboard is empty.").to_string(),
        _ if long => tr("That is too long to paste.").to_string(),
        (Some((n, rate, _)), _) => {
            let secs = n as f64 / rate.max(1) as f64 * w.s.repeats() as f64;
            tr!("Pastes {0} s.", format!("{secs:.2}"))
        }
    };
    ui.label(RichText::new(note).size(11.0).color(dim));
    if part {
        ui.label(RichText::new(tr("Only the channels switched on change, so Insert overwrites instead of moving the rest.")).size(11.0).color(dim));
    }
    let ready = size.is_some() && !long;
    let mut done = None;
    ui.add_space(6.0);
    let width = ui.available_width();
    ui.allocate_ui_with_layout(vec2(width, 26.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.button(format!("  {}  ", tr("Cancel"))).clicked() {
            done = Some(false);
        }
        let b = egui::Button::new(RichText::new(format!("    {}    ", tr("OK"))).strong().color(th.on_accent())).fill(c(th.accent));
        if ui.add_enabled(ready, b).clicked() {
            done = Some(true);
        }
    });
    let typing = ui.ctx().wants_keyboard_input();
    ui.input(|i| {
        if i.key_pressed(egui::Key::Escape) && !typing {
            done = Some(false);
        } else if ready && !typing && i.key_pressed(egui::Key::Enter) {
            done = Some(true);
        }
    });
    done
}

/// Pastes `clip` into the open file as `s` says: one undo step, in the
/// background when there is a lot of it.
pub fn paste(st: &mut State, clip: Arc<AudioBuffer>, s: &Settings) -> bool {
    let Some(d) = st.doc_mut() else { return false };
    // (As Paste does: the playhead moved off the selection wins over it.)
    if let Some((a, b)) = d.sel {
        let eps = 0.5 / d.buf.rate.max(1) as f64;
        if d.cursor < a - eps || d.cursor > b + eps {
            d.sel = None;
        }
    }
    let over = match d.sel {
        Some(_) => d.target(),
        None => {
            let at = ((d.cursor * d.buf.rate as f64) as usize).min(d.buf.frames());
            Range::new(at, at)
        }
    };
    let (chans, s, was_empty) = (d.chans, s.clone(), d.buf.frames() == 0);
    let samples = (d.buf.frames() + clip.frames() * s.repeats()) * d.buf.num_channels();
    let label = format!("{}{}", mark("Mix Paste"), chans.edit_suffix());
    let span = Arc::new(Mutex::new(None));
    let put = span.clone();
    let work = move |b: &AudioBuffer| {
        let (new, moved, at) = mixed(b, &chans, &clip, over, &s);
        *put.lock().unwrap() = Some(at);
        (new, moved)
    };
    crate::edit_job::on_whole(st, &label, samples, work, move |st| {
        let at = span.lock().unwrap().take();
        if let (Some(r), Some(d)) = (at, st.doc_mut()) {
            let rate = d.buf.rate as f64;
            d.sel = Some((r.start as f64 / rate, r.end as f64 / rate));
            if was_empty {
                d.view = View::fit(d.duration());
            }
        }
    })
}

/// `b` with `clip` pasted: the new audio; for an insert, the frames it
/// took the place of and how many it has; and where the paste lies.
///
/// A crossfade never changes how long anything is. Between two different
/// sounds (Insert, Overwrite) what was heard before the paste goes on
/// under its start, and what comes after it is already rising under its
/// end, so both joins are seamless.
fn mixed(b: &AudioBuffer, chans: &ChannelSet, clip: &AudioBuffer, over: Range, s: &Settings) -> (AudioBuffer, Option<(Range, usize)>, Range) {
    let (nch, total) = (b.num_channels(), b.frames());
    let over = over.clamp(total);
    let part = chans.some_off();
    // One channel of the clip for each channel it goes to.
    let on: Vec<usize> = if part { chans.on().into_iter().filter(|&k| k < nch).collect() } else { (0..nch).collect() };
    let mut c = if clip.rate == b.rate { clip.clone() } else { af2_dsp::resample::resample(clip, b.rate) };
    if c.num_channels() != 1 || !part {
        c = af2_dsp::resample::remix(&c, on.len());
    }
    let one = c.frames();
    let insert = s.kind == Kind::Insert && !part;
    let long = one * s.repeats();
    let over = if insert { over } else { Range::new(over.start, (over.start + long).min(total)) };
    let n = if s.kind == Kind::Modulate { over.len() } else { long };
    let here = Range::new(over.start, over.start + n);
    if n == 0 || c.num_channels() == 0 {
        return (b.clone(), None, here);
    }

    let fade = if s.crossfade { (s.fade_ms.max(0.0) * b.rate as f64 / 1000.0).round() as usize } else { 0 }.min(n / 2);
    // How much of the paste is in at frame `i`: 0 to 1 over each fade.
    let way = |i: usize| -> f32 {
        let edge = i.min(n - 1 - i);
        if edge < fade { (edge as f32 + 0.5) / fade as f32 } else { 1.0 }
    };
    let copied = (s.copied / 100.0) as f32 * if s.invert { -1.0 } else { 1.0 };
    let existing = (s.existing / 100.0) as f32;
    let swaps = !s.kind.mixes();
    // What is there: all of it where the two mix, or what the two joins
    // need. (At the very start or end of the file there is nothing to fade
    // from or to, so the paste starts or ends as it is.)
    let under = if swaps { None } else { Some(b.slice(over)) };
    let lead = (swaps && over.start > 0).then(|| b.slice(Range::new(over.start, (over.start + fade).min(total))));
    let tail = (swaps && over.end < total).then(|| b.slice(Range::new(over.end - fade.min(over.end), over.end)));

    let made = |i: usize, ch: usize, src: &[f32]| -> f32 {
        let x = src[i % one] * copied;
        let old = |b: &AudioBuffer, k: usize| b.channels[ch].get(k).copied().unwrap_or(0.0);
        if let Some(u) = &under {
            let (w, y) = (way(i), old(u, i));
            return match s.kind {
                Kind::Modulate => y * (1.0 - w) + y * existing * x * w,
                _ => y * (1.0 + (existing - 1.0) * w) + x * w,
            };
        }
        let side = if i < n / 2 { &lead } else { &tail };
        let (Some(o), true) = (side, way(i) < 1.0) else { return x };
        let a = way(i) * std::f32::consts::FRAC_PI_2;
        let y = if i < n / 2 {
            old(o, i)
        } else {
            // Counted back from the join.
            let back = n - i;
            if back <= o.frames() { old(o, o.frames() - back) } else { 0.0 }
        };
        x * a.sin() + y * a.cos()
    };
    let mut seg: Vec<Vec<f32>> = (0..nch).map(|_| Vec::new()).collect();
    std::thread::scope(|sc| {
        for (k, v) in seg.iter_mut().enumerate() {
            let Some(i) = on.iter().position(|&o| o == k) else { continue };
            let src: &[f32] = &c.channels[i.min(c.num_channels() - 1)];
            let made = &made;
            sc.spawn(move || *v = (0..n).map(|i| made(i, k, src)).collect());
        }
    });
    for v in &mut seg {
        v.resize(n, 0.0);
    }
    let new = b.replaced(over, AudioBuffer { rate: b.rate, channels: af2_core::chans(seg) });
    if !part {
        return (new, insert.then_some((over, n)), here);
    }
    // Channels switched off keep their audio; the file may have grown.
    let more = new.frames() - total;
    let old = if more > 0 { b.replaced(Range::new(total, total), AudioBuffer::new(b.rate, nch, more)) } else { b.clone() };
    (chans.merge(&old, new), None, here)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1000;

    fn flat(v: &[f32], n: usize) -> AudioBuffer {
        AudioBuffer { rate: RATE, channels: af2_core::chans(v.iter().map(|x| vec![*x; n]).collect()) }
    }

    fn plain(kind: Kind) -> Settings {
        Settings { crossfade: false, kind, ..Default::default() }
    }

    fn run(b: &AudioBuffer, clip: &AudioBuffer, over: (usize, usize), s: &Settings) -> (AudioBuffer, Option<(Range, usize)>, Range) {
        mixed(b, &ChannelSet::all(b.num_channels()), clip, Range::new(over.0, over.1), s)
    }

    #[test]
    fn each_type_does_what_it_says() {
        let (b, clip) = (flat(&[0.5, 0.25], 100), flat(&[0.2, 0.1], 10));
        // Insert: longer, and a selection gives way.
        let (x, moved, at) = run(&b, &clip, (20, 20), &plain(Kind::Insert));
        assert_eq!((x.frames(), at), (110, Range::new(20, 30)));
        assert_eq!(moved, Some((Range::new(20, 20), 10)));
        assert_eq!((x.channels[0][19], x.channels[0][20], x.channels[0][29], x.channels[0][30]), (0.5, 0.2, 0.2, 0.5));
        assert_eq!(run(&b, &clip, (20, 50), &plain(Kind::Insert)).0.frames(), 80);
        // Overlap: each at its level, the copied one turned over.
        let s = Settings { copied: 50.0, existing: 200.0, invert: true, ..plain(Kind::Overlap) };
        let (x, moved, _) = run(&b, &clip, (20, 50), &s);
        assert_eq!((x.frames(), moved), (100, None));
        assert!((x.channels[1][25] - (0.5 - 0.05)).abs() < 1e-6);
        assert_eq!((x.channels[1][19], x.channels[1][30]), (0.25, 0.25));
        // Overwrite: what was there is gone, for that long.
        let x = run(&b, &clip, (20, 20), &plain(Kind::Overwrite)).0;
        assert_eq!((x.frames(), x.channels[1][20], x.channels[1][30]), (100, 0.1, 0.25));
        // Modulate: the product, and never past the end.
        let (x, _, at) = run(&b, &clip, (95, 95), &plain(Kind::Modulate));
        assert_eq!((x.frames(), at), (100, Range::new(95, 100)));
        assert!((x.channels[0][97] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn it_repeats_and_grows_the_file() {
        let (b, mut clip) = (flat(&[0.5], 100), flat(&[0.0], 10));
        clip.channels[0][0] = 0.3;
        for (kind, len) in [(Kind::Overlap, 120), (Kind::Overwrite, 120), (Kind::Insert, 130), (Kind::Modulate, 100)] {
            let s = Settings { repeat: true, times: 3, ..plain(kind) };
            let x = run(&b, &clip, (90, 90), &s).0;
            assert_eq!(x.frames(), len, "{kind:?}");
            if kind != Kind::Modulate {
                assert!((x.channels[0][100] - 0.3).abs() < 1e-6 && (x.channels[0][110] - 0.3).abs() < 1e-6, "{kind:?}");
            }
        }
        // Into an empty file, whole and unfaded.
        let s = Settings { kind: Kind::Insert, ..Default::default() };
        let x = run(&flat(&[0.0, 0.0], 0), &flat(&[0.4], 200), (0, 0), &s).0;
        assert_eq!(x.frames(), 200);
        assert!(x.channels[0][0] > 0.2 && x.channels[0][0] == x.channels[0][199]);
    }

    #[test]
    fn crossfades_leave_no_step() {
        // A slow wave, and a copy of something else.
        let wave = |n: usize, f: f32, p: f32| AudioBuffer { rate: RATE, channels: af2_core::chans(vec![(0..n).map(|i| 0.5 * (i as f32 * f + p).sin()).collect()]) };
        let (b, clip) = (wave(2000, 0.01, 0.0), wave(600, 0.013, 1.5));
        let step = |x: &AudioBuffer| x.channels[0].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        for kind in Kind::ALL {
            for over in [(700, 700), (700, 1100)] {
                let hard = run(&b, &clip, over, &plain(kind)).0;
                let s = Settings { crossfade: true, fade_ms: 100.0, kind, ..Default::default() };
                let soft = run(&b, &clip, over, &s).0;
                assert_eq!(hard.frames(), soft.frames(), "{kind:?}: as long either way");
                assert!(step(&hard) > 0.05 && step(&soft) < 0.03, "{kind:?} {over:?}: {} {}", step(&hard), step(&soft));
                assert_eq!(hard.channels[0][1000], soft.channels[0][1000], "{kind:?}: the same in the middle");
            }
        }
    }

    #[test]
    fn channels_switched_off_keep_their_audio() {
        let b = flat(&[0.5, 0.25], 100);
        let right = ChannelSet::all(2).toggle(0);
        let clip = flat(&[0.1], 20);
        for kind in Kind::ALL {
            let (x, moved, _) = mixed(&b, &right, &clip, Range::new(90, 90), &plain(kind));
            assert!(moved.is_none());
            assert!(x.channels[0][..100].iter().all(|v| *v == 0.5), "{kind:?}");
            assert!(x.channels[1][95] != 0.25, "{kind:?}");
            assert_eq!(x.frames(), if kind == Kind::Modulate { 100 } else { 110 });
            assert!(x.channels[0].iter().skip(100).all(|v| *v == 0.0));
        }
    }

    /// Through the app: another rate and channel count, one undo step, the
    /// pasted stretch selected, and the clipboard kept.
    #[test]
    fn it_lands_as_one_undo_step() {
        let mut st = State::new();
        st.engine = None;
        let id = st.add_doc("t.wav".into(), None, flat(&[0.5, 0.5], 4000));
        st.current = Some(id);
        st.mode = Mode::Waveform;
        st.doc_mut().unwrap().cursor = 1.0;
        let clip = AudioBuffer { rate: 2 * RATE, channels: af2_core::chans(vec![vec![0.25; 2000]]) };
        st.clipboards[2] = Some(clip.clone());
        open(&mut st);
        assert_eq!(st.mix_paste.as_ref().unwrap().source, Source::Clipboard(2), "the one with something in it");
        assert!(paste(&mut st, Arc::new(clip), &plain(Kind::Overlap)));
        let d = st.doc().unwrap();
        assert_eq!((d.buf.frames(), d.sel), (4000, Some((1.0, 2.0))));
        assert!((d.buf.channels[1][1500] - 0.75).abs() < 0.01, "{}", d.buf.channels[1][1500]);
        st.undo();
        assert_eq!(st.doc().unwrap().buf.channels[1][1500], 0.5);
        assert!(st.clipboards[2].is_some());
    }

    /// Every state of the window draws, and Enter pastes only when there is
    /// something to paste.
    #[test]
    fn the_window_draws() {
        let mut st = State::new();
        st.engine = None;
        st.current = Some(st.add_doc("t.wav".into(), None, flat(&[0.5, 0.5], 4000)));
        st.mode = Mode::Waveform;
        let ctx = egui::Context::default();
        let frame = |st: &mut State, events: Vec<egui::Event>| {
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| show(ctx, st));
        };
        let enter = || vec![egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }];
        open(&mut st);
        frame(&mut st, vec![]);
        frame(&mut st, enter());
        assert!(st.mix_paste.is_some(), "nothing to paste yet");
        let w = st.mix_paste.as_mut().unwrap();
        w.read(PathBuf::from("no such file.wav"));
        let t = std::time::Instant::now();
        while st.mix_paste.as_ref().unwrap().reading.is_some() && t.elapsed().as_secs() < 20 {
            frame(&mut st, vec![]);
        }
        assert!(st.mix_paste.as_ref().unwrap().failed.is_some());
        st.clipboards[0] = Some(flat(&[0.1], 500));
        for kind in Kind::ALL {
            open(&mut st);
            st.mix_paste.as_mut().unwrap().s.kind = kind;
            frame(&mut st, vec![]);
            assert!(st.mix_paste.is_some(), "{kind:?}");
        }
        // (Not pasted from here: that would save the settings of whoever
        // runs the tests.)
    }
}
