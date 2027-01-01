// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Diagnostics: scan the file in the Waveform editor (or its selection)
//! for long pauses, clicks, clipped peaks or the parts with sound, review
//! what was found, then fix it: delete or turn down the pauses (keeping a
//! short gap so speech does not run together), redraw clicks and clipped
//! peaks, or drop range markers. Every fix is one undoable edit.
//!
//! Two more look for the damage of old tapes and their transfers
//! (`af2_dsp::tape_repair`): narrow bands a filter took out, and moments
//! where the sound drops out. Those scans and fixes go through the whole
//! file, so they run in the background.
//!
//! The finders are the ones the Click Repair and Clip Repair effects use
//! (`af2_dsp::repair`), so the scan finds what the effects would fix.

use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use af2_core::time::format_time;
use af2_core::{AudioBuffer, Marker};
use af2_dsp::repair::{self, SilenceRule, Span};
use af2_dsp::tape_repair::{self, DropRule, Dropout, Notch, NotchRule};
use af2_dsp::watch::Watch;
use egui::RichText;

use crate::i18n::{mark, tr};
use crate::state::{DocId, Mode, State};
use crate::theme::c;

/// Window the silence scan measures levels in.
const WINDOW_MS: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Silence,
    Clicks,
    Clipping,
    Notches,
    Dropouts,
    Audio,
}

impl Kind {
    pub const ALL: [Kind; 6] =
        [Kind::Silence, Kind::Clicks, Kind::Clipping, Kind::Notches, Kind::Dropouts, Kind::Audio];

    /// Mends damage (the others find and mark).
    pub fn repairs(self) -> bool {
        !matches!(self, Kind::Silence | Kind::Audio)
    }

    /// Scans and fixes in the background.
    fn long(self) -> bool {
        matches!(self, Kind::Notches | Kind::Dropouts)
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Silence => mark("Pauses and Dead Air"),
            Kind::Clicks => mark("Clicks and Mouth Noise"),
            Kind::Clipping => mark("Clipped Peaks"),
            Kind::Notches => mark("Frequency Notches"),
            Kind::Dropouts => mark("Tape Dropouts"),
            Kind::Audio => mark("Mark Sound"),
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Kind::Silence => "Pause",
            Kind::Clicks => "Click",
            Kind::Clipping => "Clip",
            Kind::Notches => "Notch",
            Kind::Dropouts => "Dropout",
            Kind::Audio => "Sound",
        }
    }
}

/// What fixing a pause does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseFix {
    /// Cut it out, leaving `keep_ms` of it.
    Delete,
    /// Lower it by `turn_down_db`, nothing moves.
    TurnDown,
    /// Drop a range marker over it.
    Mark,
}

impl PauseFix {
    const ALL: [PauseFix; 3] = [PauseFix::Delete, PauseFix::TurnDown, PauseFix::Mark];
    fn name(self) -> &'static str {
        match self {
            PauseFix::Delete => "Delete (keep a short gap)",
            PauseFix::TurnDown => "Turn down",
            PauseFix::Mark => "Mark",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub quiet_db: f32,
    pub quiet_ms: f32,
    pub sound_db: f32,
    pub sound_ms: f32,
    pub keep_ms: f32,
    pub turn_down_db: f32,
    pub pause_fix: PauseFix,
    pub sensitivity: f32,
    pub click_ms: f32,
    pub clip_db: f32,
    pub clip_ms: f32,
    pub notch: NotchRule,
    pub drop: DropRule,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quiet_db: -50.0,
            quiet_ms: 700.0,
            sound_db: -40.0,
            sound_ms: 250.0,
            keep_ms: 250.0,
            turn_down_db: -15.0,
            pause_fix: PauseFix::Delete,
            sensitivity: 50.0,
            click_ms: 1.0,
            clip_db: -0.3,
            clip_ms: 3.0,
            notch: NotchRule::default(),
            drop: DropRule::default(),
        }
    }
}

/// Starting points for the pause scan: (name, quiet dB, quiet ms, sound
/// dB, sound ms, keep ms, fix).
pub const PAUSE_PRESETS: [(&str, f32, f32, f32, f32, f32, PauseFix); 4] = [
    (
        "Trim long pauses",
        -50.0,
        1200.0,
        -40.0,
        250.0,
        400.0,
        PauseFix::Delete,
    ),
    (
        "Tighten a conversation",
        -48.0,
        600.0,
        -40.0,
        300.0,
        180.0,
        PauseFix::Delete,
    ),
    (
        "Strip dead air",
        -60.0,
        2000.0,
        -50.0,
        200.0,
        500.0,
        PauseFix::Delete,
    ),
    (
        "Turn down pauses and breaths",
        -38.0,
        250.0,
        -30.0,
        150.0,
        0.0,
        PauseFix::TurnDown,
    ),
];

/// One thing found, in seconds from the start of the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Finding {
    pub start: f64,
    pub len: f64,
    pub fixed: bool,
    pub picked: bool,
    pub what: What,
}

/// What a finding is, past where it is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum What {
    #[default]
    Stretch,
    Notch(Notch),
    /// Its `start` is in samples of the whole file.
    Dropout(Dropout),
}

impl Finding {
    fn end(&self) -> f64 {
        self.start + self.len
    }
}

/// The panel's state.
pub struct Diagnostics {
    pub kind: Kind,
    pub set: Settings,
    pub found: Vec<Finding>,
    /// The file scanned and its version after the scan (or our last fix),
    /// so an edit made elsewhere shows the list is out of date.
    pub scanned: Option<(DocId, u64)>,
    pub show_settings: bool,
    /// Its window is open (picked from Effects), for one kind alone.
    pub window: bool,
    job: Option<ScanJob>,
}

/// A scan under way in the background.
struct ScanJob {
    doc: DocId,
    version: u64,
    watch: Arc<Watch>,
    rx: Receiver<Vec<Finding>>,
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self {
            kind: Kind::Silence,
            set: Settings::default(),
            found: Vec::new(),
            scanned: None,
            show_settings: false,
            window: false,
            job: None,
        }
    }
}

// ------------------------------------------------------------- logic

fn rule(set: &Settings, rate: u32) -> SilenceRule {
    let win = |ms: f32| (ms / WINDOW_MS).round().max(1.0) as usize;
    let _ = rate;
    SilenceRule {
        quiet_db: set.quiet_db,
        min_quiet: win(set.quiet_ms),
        sound_db: set.sound_db,
        min_sound: win(set.sound_ms),
    }
}

fn window(rate: u32) -> usize {
    ((WINDOW_MS / 1000.0) * rate as f32).round().max(1.0) as usize
}

/// Merges spans found on several channels into one list.
fn merge(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by_key(|s| s.start);
    let mut out: Vec<Span> = Vec::new();
    for s in spans {
        match out.last_mut() {
            Some(l) if s.start <= l.end() => {
                let end = l.end().max(s.end());
                l.len = end - l.start;
            }
            _ => out.push(s),
        }
    }
    out
}

/// Scans frames `from..to` of `buf` for the damage of old tapes.
pub fn scan_long(buf: &AudioBuffer, from: usize, to: usize, kind: Kind, set: &Settings, watch: &Watch) -> Vec<Finding> {
    let to = to.min(buf.frames());
    if from >= to {
        return Vec::new();
    }
    let rate = buf.rate as f64;
    let chans: Vec<&[f32]> = buf.channels.iter().map(|c| &c[from..to]).collect();
    let finding = |start: usize, len: usize, what| Finding {
        start: start as f64 / rate,
        len: len as f64 / rate,
        fixed: false,
        picked: false,
        what,
    };
    if kind == Kind::Notches {
        let found = tape_repair::find_notches(&chans, buf.rate, &set.notch, watch);
        found.into_iter().map(|n| finding(from, to - from, What::Notch(n))).collect()
    } else {
        let found = tape_repair::find_dropouts(&chans, buf.rate, &set.drop, watch);
        found
            .into_iter()
            .map(|d| Dropout { start: d.start + from, ..d })
            .map(|d| finding(d.start, d.len, What::Dropout(d)))
            .collect()
    }
}

/// Fixes what [`scan_long`] found in `buf`, whose first sample is the
/// file's `from`; what it found is left out where `whole` hasn't it.
fn fix_long(buf: &mut AudioBuffer, whole: &AudioBuffer, from: usize, items: &[What], watch: &Watch) {
    let rate = buf.rate;
    let notches: Vec<Notch> = items.iter().filter_map(|w| if let What::Notch(n) = w { Some(*n) } else { None }).collect();
    let drops: Vec<Dropout> = items.iter().filter_map(|w| if let What::Dropout(d) = w { Some(*d) } else { None }).collect();
    let (frames, part) = (buf.frames(), buf.frames() != whole.frames());
    std::thread::scope(|s| {
        for (c, ch) in buf.channels.iter_mut().enumerate() {
            let (notches, drops) = (&notches, &drops);
            s.spawn(move || {
                let x: &mut Vec<f32> = ch;
                if !notches.is_empty() {
                    let was = part.then(|| x.clone());
                    tape_repair::heal_notches(x, rate, notches, watch);
                    // A repaired stretch joins the rest without a step.
                    if let Some(was) = was {
                        let fade = (rate as usize / 50).min(frames / 2).max(1);
                        for i in 0..fade {
                            let t = i as f32 / fade as f32;
                            for k in [i, frames - 1 - i] {
                                x[k] = was[k] + (x[k] - was[k]) * t;
                            }
                        }
                    }
                }
                // The other side as it was, whatever is mended there.
                let beside = (c < 2).then(|| whole.channels.get(1 - c)).flatten();
                for d in drops.iter().filter(|d| d.chans >> c & 1 == 1) {
                    let beside = beside.and_then(|b| b.get(from..from + frames));
                    let d = Dropout { start: d.start.saturating_sub(from), ..*d };
                    tape_repair::heal_dropout(x, beside, rate, &d);
                    if !watch.add(d.len) {
                        return;
                    }
                }
            });
        }
    });
}

/// Scans frames `from..to` of `buf`.
pub fn scan(buf: &AudioBuffer, from: usize, to: usize, kind: Kind, set: &Settings) -> Vec<Finding> {
    let to = to.min(buf.frames());
    if from >= to {
        return Vec::new();
    }
    let rate = buf.rate;
    let chans: Vec<&[f32]> = buf.channels.iter().map(|c| &c[from..to]).collect();
    let (spans, unit) = match kind {
        Kind::Notches | Kind::Dropouts => {
            return scan_long(buf, from, to, kind, set, &Watch::default());
        }
        Kind::Silence | Kind::Audio => {
            let w = window(rate);
            let levels = repair::window_levels(&chans, w);
            let r = rule(set, rate);
            let s = if kind == Kind::Silence {
                repair::find_silences(&levels, r)
            } else {
                repair::find_sound(&levels, r)
            };
            (s, w)
        }
        Kind::Clicks => (
            merge(
                chans
                    .iter()
                    .flat_map(|c| repair::find_clicks(c, rate, set.sensitivity, set.click_ms))
                    .collect(),
            ),
            1,
        ),
        Kind::Clipping => (
            merge(
                chans
                    .iter()
                    .flat_map(|c| repair::find_clipped(c, rate, set.clip_db, set.clip_ms))
                    .collect(),
            ),
            1,
        ),
    };
    let len = to - from;
    spans
        .into_iter()
        .map(|s| {
            let a = (s.start * unit).min(len);
            let b = (s.end() * unit).min(len);
            Finding {
                start: (from + a) as f64 / rate as f64,
                len: (b - a) as f64 / rate as f64,
                fixed: false,
                picked: false,
                what: What::Stretch,
            }
        })
        .filter(|f| f.len > 0.0)
        .collect()
}

/// Suggested quiet and sound levels for the pause scan, from the audio.
pub fn suggest(buf: &AudioBuffer, from: usize, to: usize) -> Option<(f32, f32)> {
    let to = to.min(buf.frames());
    if from >= to {
        return None;
    }
    let chans: Vec<&[f32]> = buf.channels.iter().map(|c| &c[from..to]).collect();
    repair::suggest_levels(&repair::window_levels(&chans, window(buf.rate)))
}

/// What a fix did.
#[derive(Debug, Default)]
pub struct Outcome {
    /// The new audio (None when only markers changed).
    pub buf: Option<AudioBuffer>,
    pub markers: Vec<Marker>,
    /// Audio taken out: (where, in the old timing, and how long).
    pub removed: Vec<(f64, f64)>,
}

/// Fixes `items` (start, length in seconds) found by a scan of `kind`.
pub fn fix(
    buf: &AudioBuffer,
    kind: Kind,
    set: &Settings,
    items: &[(f64, f64)],
    first_no: usize,
) -> Outcome {
    let rate = buf.rate as f64;
    let fr = |t: f64| ((t * rate).round().max(0.0) as usize).min(buf.frames());
    let mut items: Vec<(f64, f64)> = items.to_vec();
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mark = |items: &[(f64, f64)]| -> Vec<Marker> {
        items
            .iter()
            .enumerate()
            .map(|(i, (a, l))| Marker {
                name: format!("{} {:02}", kind.noun(), first_no + i),
                time: *a,
                length: *l,
                ext_id: None,
                kind: af2_core::session::MarkerKind::Range,
            })
            .collect()
    };
    match kind {
        // (`apply_long` does these.)
        Kind::Notches | Kind::Dropouts => Outcome::default(),
        Kind::Audio => Outcome {
            markers: mark(&items),
            ..Default::default()
        },
        Kind::Silence if set.pause_fix == PauseFix::Mark => Outcome {
            markers: mark(&items),
            ..Default::default()
        },
        Kind::Clicks | Kind::Clipping => {
            let mut b = buf.clone();
            for (a, l) in &items {
                let (s, e) = (fr(*a), fr(a + l));
                if e > s {
                    for ch in &mut b.channels {
                        repair::fill(
                            ch,
                            Span {
                                start: s,
                                len: e - s,
                            },
                        );
                    }
                }
            }
            Outcome {
                buf: Some(b),
                ..Default::default()
            }
        }
        Kind::Silence if set.pause_fix == PauseFix::TurnDown => {
            let mut b = buf.clone();
            let g = 10f32.powf(set.turn_down_db / 20.0);
            let ramp = (0.01 * rate) as usize;
            for (a, l) in &items {
                let (s, e) = (fr(*a), fr(a + l));
                let n = e.saturating_sub(s);
                let r = ramp.min(n / 2).max(1);
                for ch in &mut b.channels {
                    for (k, v) in ch[s..e].iter_mut().enumerate() {
                        let edge = k.min(n - 1 - k);
                        let t = (edge as f32 / r as f32).min(1.0);
                        *v *= 1.0 + (g - 1.0) * t;
                    }
                }
            }
            Outcome {
                buf: Some(b),
                ..Default::default()
            }
        }
        Kind::Silence => {
            // Delete, last first so earlier positions hold; a short
            // crossfade where the two sides meet.
            let mut b = buf.clone();
            let mut removed = Vec::new();
            // The frames going, taken out together at the end: one copy of
            // the file however many pauses there are.
            let mut cuts: Vec<af2_core::Range> = Vec::new();
            let mut left = b.frames();
            let keep = set.keep_ms as f64 / 1000.0;
            let xf = (0.005 * rate) as usize;
            for (a, l) in items.iter().rev() {
                let k = keep.min(*l);
                let cut_a = a + k / 2.0;
                let cut_b = a + l - k / 2.0;
                let (s, e) = (fr(cut_a), fr(cut_b));
                // (Pauses never overlap; a later one's start bounds this.)
                let e = cuts.last().map_or(e, |c| e.min(c.start));
                if e <= s {
                    continue;
                }
                let x = xf.min(s).min(left - e);
                for ch in &mut b.channels {
                    for i in 0..x {
                        let t = (i as f32 + 0.5) / x as f32;
                        let out_side = ch[s - x + i];
                        let in_side = ch[e - x + i];
                        ch[s - x + i] = out_side * (1.0 - t) + in_side * t;
                    }
                }
                cuts.push(af2_core::Range::new(s, e));
                left -= e - s;
                removed.push((cut_a, (e - s) as f64 / rate));
            }
            removed.reverse();
            cuts.reverse();
            let b = b.build(|_, ch| {
                let mut v = Vec::with_capacity(left);
                let mut from = 0;
                for c in &cuts {
                    v.extend_from_slice(&ch[from..c.start]);
                    from = c.end;
                }
                v.extend_from_slice(&ch[from..]);
                v
            });
            Outcome {
                buf: Some(b),
                removed,
                ..Default::default()
            }
        }
    }
}

/// Moves times after the audio `removed` earlier.
pub fn shift(t: f64, removed: &[(f64, f64)]) -> f64 {
    let mut out = t;
    for (at, len) in removed {
        if t >= at + len {
            out -= len;
        } else if t > *at {
            out -= t - at;
        }
    }
    out
}

// ---------------------------------------------------------------- UI

fn db_drag(
    ui: &mut egui::Ui,
    label: &str,
    v: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    unit: &str,
) {
    ui.label(label);
    ui.add(egui::DragValue::new(v).range(range).speed(0.2).suffix(unit));
    ui.end_row();
}

/// The window a scan or repair picked from Effects opens in, like any
/// effect's.
pub fn show_window(ctx: &egui::Context, st: &mut State) {
    if !st.diag.window {
        return;
    }
    let mut open = true;
    crate::ui::popup(ctx, egui::Id::new(("af2-popup", "diagnostics.rs", 0)), tr(st.diag.kind.name()))
        .open(&mut open)
        .collapsible(true)
        .resizable(true)
        .default_size([360.0, 380.0])
        .min_size([300.0, 220.0])
        .show(ctx, |ui| body(ui, st, true));
    st.diag.window = open;
}

pub fn panel(ui: &mut egui::Ui, st: &mut State) {
    body(ui, st, false);
}

/// The scan, its settings and what it found; `alone` for the one kind its
/// window is for.
fn body(ui: &mut egui::Ui, st: &mut State, alone: bool) {
    let th = st.theme.clone();
    let dim = |t: &str| RichText::new(t).size(10.0).color(c(th.text_dim));
    if st.mode != Mode::Waveform || st.doc().is_none() {
        ui.label(dim(
            "Diagnostics scans and repairs the file open in the Waveform editor. Double-click a clip or a file to open it there.",
        ));
        return;
    }
    poll(st);
    let mut d = std::mem::take(&mut st.diag);
    let (doc_id, version) = {
        let doc = st.doc().unwrap();
        (doc.id, doc.version)
    };
    let stale = d.scanned.is_some_and(|s| s != (doc_id, version)) && !d.found.is_empty();

    ui.horizontal(|ui| {
        if !alone {
            egui::ComboBox::from_id_salt("diag-kind")
                .selected_text(tr(d.kind.name()))
                .show_ui(ui, |ui| {
                    for k in Kind::ALL {
                        if ui.selectable_value(&mut d.kind, k, tr(k.name())).changed() {
                            d.found.clear();
                            d.scanned = None;
                            d.stop_scan();
                        }
                    }
                });
        }
        let mut name = RichText::new(format!("⚙ {}", tr("Settings")));
        if d.show_settings {
            name = name.color(ui.visuals().selection.stroke.color);
        }
        ui.toggle_value(&mut d.show_settings, name);
    });

    if d.show_settings {
        settings_ui(ui, st, &mut d);
    }

    ui.horizontal(|ui| {
        let what = if st.doc().unwrap().sel.is_some_and(|s| s.1 - s.0 > 1e-6) {
            "Scan Selection"
        } else {
            "Scan File"
        };
        if let Some(j) = &d.job {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
            let p = j.watch.progress();
            ui.add(egui::ProgressBar::new(p).desired_width(110.0).fill(c(th.accent)));
            if ui.button(tr("Cancel")).clicked() {
                d.stop_scan();
            }
            return;
        }
        if ui.button(what).clicked() {
            let doc = st.doc().unwrap();
            let r = doc.target();
            if d.kind.long() {
                d.start_scan(doc_id, version, doc.buf.clone(), r);
                return;
            }
            d.found = scan(&doc.buf, r.start, r.end, d.kind, &d.set);
            d.scanned = Some((doc_id, version));
        }
        let open = d.found.iter().filter(|f| !f.fixed).count();
        let fixed = d.found.len() - open;
        ui.label(dim(&format!("{} found, {fixed} done", d.found.len())));
    });
    if stale {
        ui.label(
            RichText::new(tr(
                "The file changed since the scan: scan again before fixing.",
            ))
            .size(10.0)
            .color(c(th.meter_high)),
        );
    }

    let verb = match d.kind {
        Kind::Silence => match d.set.pause_fix {
            PauseFix::Delete => "Delete",
            PauseFix::TurnDown => "Turn Down",
            PauseFix::Mark => "Mark",
        },
        Kind::Clicks | Kind::Clipping | Kind::Notches | Kind::Dropouts => "Repair",
        Kind::Audio => "Mark",
    };
    // Possible dropouts are fixed one by one, after a listen.
    let certain = |f: &Finding| !matches!(f.what, What::Dropout(d) if !d.sure);
    let mut by_hand = false;
    let mut act: Option<bool> = None; // Some(all)
    ui.horizontal(|ui| {
        let any_picked = d.found.iter().any(|f| f.picked && !f.fixed);
        let any_open = d.found.iter().any(|f| !f.fixed && certain(f));
        if ui
            .add_enabled(!stale && any_picked, egui::Button::new(verb))
            .clicked()
        {
            act = Some(false);
        }
        if ui
            .add_enabled(
                !stale && any_open,
                egui::Button::new(if d.kind == Kind::Dropouts {
                    tr("Repair All Likely").to_string()
                } else {
                    format!("{verb} All")
                }),
            )
            .clicked()
        {
            act = Some(true);
        }
        if ui
            .add_enabled(
                d.found.iter().any(|f| f.fixed),
                egui::Button::new(tr("Clear Done")),
            )
            .clicked()
        {
            d.found.retain(|f| !f.fixed);
        }
    });
    if d.kind == Kind::Dropouts {
        let sel = st.doc().and_then(|d| d.sel).map_or(0.0, |s| s.1 - s.0);
        by_hand = ui
            .add_enabled((0.002..=1.0).contains(&sel), egui::Button::new(tr("Repair Selection")))
            .on_hover_text(tr("Repairs a dropout you selected yourself (up to 1 second), from the sound on either side of it."))
            .on_disabled_hover_text(tr("Select a dropout in the waveform first, up to 1 second long."))
            .clicked();
    }

    let mut select: Option<(f64, f64)> = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("diag-found")
                .striped(true)
                .num_columns(4)
                .show(ui, |ui| {
                    let heads = match d.kind {
                        Kind::Notches => ["", tr("Frequency"), tr("Width"), tr("Depth")],
                        Kind::Dropouts => ["", tr("Start"), tr("Length"), tr("Depth")],
                        _ => ["", "Start", "Length", ""],
                    };
                    for h in heads {
                        ui.label(dim(h));
                    }
                    ui.end_row();
                    let ctrl = ui.input(|i| i.modifiers.command);
                    let mut picked_now = None;
                    for (i, f) in d.found.iter().enumerate() {
                        ui.label(if f.fixed { "✔" } else { "" });
                        let mono = |t: String| RichText::new(t).monospace();
                        let r = match f.what {
                            What::Notch(n) => {
                                let r = ui.selectable_label(f.picked, mono(format!("{:.0} Hz", n.hz)));
                                ui.label(mono(format!("{:.0} Hz", n.width)));
                                ui.label(mono(format!("{:.0} dB", n.depth_db)));
                                r
                            }
                            What::Dropout(x) => {
                                let r = ui.selectable_label(f.picked, mono(format_time(f.start)));
                                ui.label(mono(format!("{:.0} ms", f.len * 1000.0)));
                                ui.horizontal(|ui| {
                                    ui.label(mono(format!("{:.0} dB", x.depth_db)));
                                    let side = match x.chans {
                                        1 => tr("Left"),
                                        2 => tr("Right"),
                                        _ => "",
                                    };
                                    ui.label(dim(side));
                                    let (t, why) = if x.sure {
                                        (tr("Likely"), tr("Only one channel dropped while the other, which carries the same sound, held steady."))
                                    } else {
                                        (tr("Possible"), tr("Could also be a consonant or a rest. Listen before repairing it."))
                                    };
                                    let col = if x.sure { c(th.accent) } else { c(th.text_dim) };
                                    ui.label(RichText::new(t).size(10.0).color(col)).on_hover_text(why);
                                });
                                r
                            }
                            What::Stretch => {
                                let r = ui.selectable_label(f.picked, mono(format_time(f.start)));
                                ui.label(mono(format!("{:.3} s", f.len)));
                                ui.label("");
                                r
                            }
                        };
                        if r.clicked() {
                            picked_now = Some(i);
                            // (A notch is in the whole scan.)
                            if !matches!(f.what, What::Notch(_)) {
                                select = Some((f.start, f.end()));
                            }
                        }
                        ui.end_row();
                    }
                    if let Some(i) = picked_now {
                        if !ctrl {
                            d.found.iter_mut().for_each(|f| f.picked = false);
                        }
                        d.found[i].picked = !d.found[i].picked || !ctrl;
                    }
                });
        });

    if let Some((a, b)) = select {
        if let Some(doc) = st.doc_mut() {
            doc.sel = Some((a, b));
        }
        st.set_cursor(a);
    }

    if let Some(all) = act.filter(|_| !d.kind.long()) {
        apply(st, &mut d, all, verb);
    }
    let long = d.kind.long();
    st.diag = d;
    if by_hand {
        repair_selection(st);
    } else if let Some(all) = act.filter(|_| long) {
        apply_long(st, all);
    }
}

impl Diagnostics {
    fn stop_scan(&mut self) {
        if let Some(j) = self.job.take() {
            j.watch.stop();
        }
    }

    fn start_scan(&mut self, doc: DocId, version: u64, buf: Arc<AudioBuffer>, r: af2_core::Range) {
        self.stop_scan();
        self.found.clear();
        self.scanned = None;
        let samples = r.len() * buf.num_channels();
        let watch = Arc::new(Watch::new(samples));
        let (tx, rx) = channel();
        let (kind, set, w) = (self.kind, self.set, watch.clone());
        std::thread::spawn(move || {
            let _ = tx.send(scan_long(&buf, r.start, r.end, kind, &set, &w));
        });
        self.job = Some(ScanJob { doc, version, watch, rx });
    }
}

/// Takes in a finished background scan.
fn poll(st: &mut State) {
    let Some(j) = &st.diag.job else { return };
    match j.rx.try_recv() {
        Ok(found) => {
            st.diag.scanned = Some((j.doc, j.version));
            st.diag.found = found;
            st.diag.job = None;
        }
        Err(TryRecvError::Empty) => {}
        Err(TryRecvError::Disconnected) => {
            st.diag.job = None;
            st.error(tr("The scan stopped unexpectedly."));
        }
    }
}

/// Fixes what a background scan found: the picked ones, or all that are
/// certain. One undo step.
fn apply_long(st: &mut State, all: bool) {
    let wanted = |f: &Finding| {
        let sure = !matches!(f.what, What::Dropout(d) if !d.sure);
        !f.fixed && if all { sure } else { f.picked }
    };
    let items: Vec<Finding> = st.diag.found.iter().filter(|f| wanted(f)).copied().collect();
    let Some(first) = items.first().copied() else { return };
    let n = items.len();
    let notches = matches!(first.what, What::Notch(_));
    let label = if notches { tr!("Repair notch ({0})", n) } else { tr!("Repair dropout ({0})", n) };
    // A notch is mended where it was scanned for.
    let whole = |d: &crate::state::Doc| {
        let rate = d.buf.rate as f64;
        let fr = |t: f64| ((t * rate).round() as usize).min(d.buf.frames());
        if notches { (fr(first.start), fr(first.end())) } else { (0, d.buf.frames()) }
    };
    let what: Vec<What> = items.iter().map(|f| f.what).collect();
    run_long(st, &label, whole, what.clone(), move |st| {
        for f in st.diag.found.iter_mut().filter(|f| what.contains(&f.what)) {
            f.fixed = true;
            f.picked = false;
        }
        // Our own edit doesn't put the list out of date.
        if let Some(now) = st.doc().map(|d| (d.id, d.version)) {
            if st.diag.scanned.is_some_and(|s| s.0 == now.0) {
                st.diag.scanned = Some(now);
            }
        }
        st.toast(tr!("Repaired: {0}", n));
    });
}

/// Mends the selection as a dropout, on the channels switched on.
fn repair_selection(st: &mut State) {
    let Some(d) = st.doc() else { return };
    let Some(s) = d.sel else { return };
    let r = d.frames_of(s);
    let drop = Dropout { start: r.start, len: r.len(), chans: u32::MAX, depth_db: 0.0, sure: false };
    run_long(st, tr("Repair dropout"), |d| (0, d.buf.frames()), vec![What::Dropout(drop)], |_| {});
}

fn run_long(
    st: &mut State,
    label: &str,
    range: impl FnOnce(&crate::state::Doc) -> (usize, usize),
    items: Vec<What>,
    then: impl FnOnce(&mut State) + Send + 'static,
) {
    let Some(d) = st.doc() else { return };
    let (a, b) = range(d);
    let r = af2_core::Range::new(a, b);
    let chans = d.buf.num_channels();
    let total = items
        .iter()
        .map(|w| match w {
            What::Dropout(d) => d.len * (d.chans & ((1 << chans.min(31)) - 1)).count_ones() as usize,
            _ => 0,
        })
        .sum::<usize>()
        .max(if matches!(items.first(), Some(What::Notch(_))) { 2 * r.len() * chans } else { 1 });
    let work = move |mut seg: AudioBuffer, whole: &AudioBuffer, watch: &Watch| {
        fix_long(&mut seg, whole, r.start, &items, watch);
        seg
    };
    // The whole file is worked on: a spectral selection left over from
    // looking at the damage must not limit it.
    let kept = st.doc_mut().map(|d| std::mem::take(&mut d.spec_sel));
    crate::edit_job::on_range(st, label, r, total, work, then);
    if let (Some(k), Some(d)) = (kept, st.doc_mut()) {
        d.spec_sel = k;
    }
}

fn apply(st: &mut State, d: &mut Diagnostics, all: bool, verb: &str) {
    let idx: Vec<usize> = d
        .found
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.fixed && (all || f.picked))
        .map(|(i, _)| i)
        .collect();
    if idx.is_empty() || crate::edit_job::refuse(st) {
        return;
    }
    let items: Vec<(f64, f64)> = idx
        .iter()
        .map(|&i| (d.found[i].start, d.found[i].len))
        .collect();
    let Some(doc) = st.doc_mut() else {
        return;
    };
    let first_no = doc.markers.len() + 1;
    let out = fix(&doc.buf, d.kind, &d.set, &items, first_no);
    let n = items.len();
    if let Some(b) = out.buf {
        // The undo name, in the interface's language.
        let label = match (d.kind, verb) {
            (Kind::Silence, "Delete") => tr!("Delete pause ({0})", n),
            (Kind::Silence, "Turn Down") => tr!("Turn down pause ({0})", n),
            (Kind::Silence, _) => tr!("Mark pause ({0})", n),
            (Kind::Clicks, _) => tr!("Repair click ({0})", n),
            (Kind::Clipping, _) => tr!("Repair clip ({0})", n),
            (Kind::Audio | Kind::Notches | Kind::Dropouts, _) => tr!("Mark sound ({0})", n),
        };
        doc.set_buffer(&label, b);
    }
    if !out.markers.is_empty() {
        doc.markers.extend(out.markers);
        doc.markers.sort_by(|a, b| a.time.total_cmp(&b.time));
    }
    if !out.removed.is_empty() {
        for m in &mut doc.markers {
            m.time = shift(m.time, &out.removed);
        }
        doc.sel = None;
    }
    let version = doc.version;
    let id = doc.id;
    for &i in &idx {
        d.found[i].fixed = true;
        d.found[i].picked = false;
    }
    for f in &mut d.found {
        let end = shift(f.end(), &out.removed);
        f.start = shift(f.start, &out.removed);
        f.len = (end - f.start).max(0.0);
    }
    d.scanned = Some((id, version));
    st.toast(format!("{verb}: {n} done"));
}

fn settings_ui(ui: &mut egui::Ui, st: &mut State, d: &mut Diagnostics) {
    let s = &mut d.set;
    egui::Grid::new("diag-set").num_columns(2).show(ui, |ui| match d.kind {
        Kind::Silence | Kind::Audio => {
            if d.kind == Kind::Silence {
                ui.label(tr("Preset"));
                egui::ComboBox::from_id_salt("diag-preset")
                    .selected_text(tr("Choose…"))
                    .show_ui(ui, |ui| {
                        for p in PAUSE_PRESETS {
                            if ui.selectable_label(false, p.0).clicked() {
                                (s.quiet_db, s.quiet_ms, s.sound_db, s.sound_ms, s.keep_ms, s.pause_fix) =
                                    (p.1, p.2, p.3, p.4, p.5, p.6);
                            }
                        }
                    });
                ui.end_row();
            }
            db_drag(ui, "Quiet below", &mut s.quiet_db, -96.0..=-6.0, " dB");
            db_drag(ui, "Quiet for at least", &mut s.quiet_ms, 20.0..=30_000.0, " ms");
            db_drag(ui, "Sound above", &mut s.sound_db, -96.0..=-3.0, " dB");
            db_drag(ui, "Sound for at least", &mut s.sound_ms, 10.0..=5000.0, " ms");
            ui.label("");
            if ui.button(tr("Find Levels")).on_hover_text(tr("Set the quiet and sound levels from this recording's own noise floor and speaking level")).clicked() {
                if let Some(doc) = st.doc() {
                    let r = doc.target();
                    match suggest(&doc.buf, r.start, r.end) {
                        Some((q, l)) => {
                            s.quiet_db = q.round();
                            s.sound_db = l.round();
                        }
                        None => st.toast(tr("Not enough difference between speech and pauses to suggest levels.")),
                    }
                }
            }
            ui.end_row();
            if d.kind == Kind::Silence {
                ui.label(tr("Fixing"));
                egui::ComboBox::from_id_salt("diag-fix")
                    .selected_text(s.pause_fix.name())
                    .show_ui(ui, |ui| {
                        for f in PauseFix::ALL {
                            ui.selectable_value(&mut s.pause_fix, f, f.name());
                        }
                    });
                ui.end_row();
                match s.pause_fix {
                    PauseFix::Delete => db_drag(ui, "Keep a gap of", &mut s.keep_ms, 0.0..=2000.0, " ms"),
                    PauseFix::TurnDown => db_drag(ui, "Turn down by", &mut s.turn_down_db, -60.0..=-1.0, " dB"),
                    PauseFix::Mark => {}
                }
            }
        }
        Kind::Clicks => {
            db_drag(ui, "Sensitivity", &mut s.sensitivity, 0.0..=100.0, " %");
            ui.label(tr("Max click length"));
            ui.add(egui::DragValue::new(&mut s.click_ms).range(0.1..=3.0).speed(0.01).suffix(" ms"));
            ui.end_row();
        }
        Kind::Notches => {
            ui.label(tr("Minimum depth"));
            ui.add(egui::DragValue::new(&mut s.notch.min_depth_db).range(6.0..=40.0).speed(0.1).suffix(" dB"));
            ui.end_row();
            ui.label(tr("Search above"));
            ui.add(egui::DragValue::new(&mut s.notch.above_hz).range(200.0..=18_000.0).speed(10.0).suffix(" Hz"))
                .on_hover_text(tr("Music itself leaves gaps between notes in the lower range, which can look like notches."));
            ui.end_row();
        }
        Kind::Dropouts => {
            ui.label(tr("Sensitivity"));
            ui.add(egui::DragValue::new(&mut s.drop.sensitivity).range(0.0..=100.0).speed(0.2).suffix(" %"));
            ui.end_row();
            ui.label(tr("Maximum length"));
            ui.add(egui::DragValue::new(&mut s.drop.longest_ms).range(5.0..=1000.0).speed(1.0).suffix(" ms"));
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut s.drop.possible, tr("Include possible dropouts"))
                .on_hover_text(tr("Also lists short dips that could be a consonant or a rest. They are never repaired unless you select them."));
            ui.end_row();
        }
        Kind::Clipping => {
            ui.label(tr("Clip threshold"));
            ui.add(egui::DragValue::new(&mut s.clip_db).range(-12.0..=0.0).speed(0.01).suffix(" dB"));
            ui.end_row();
            ui.label(tr("Max flat length"));
            ui.add(egui::DragValue::new(&mut s.clip_ms).range(0.1..=10.0).speed(0.01).suffix(" ms"));
            ui.end_row();
        }
    });
    ui.separator();
}

/// The panel with what it finds listed, for the pictures.
#[cfg(test)]
pub fn for_picture(st: &mut State, notches: bool) {
    let d = st.doc().unwrap();
    let (id, v, buf) = (d.id, d.version, d.buf.clone());
    st.diag.kind = if notches { Kind::Notches } else { Kind::Dropouts };
    st.diag.show_settings = true;
    st.diag.found = scan(&buf, 0, buf.frames(), st.diag.kind, &st.diag.set);
    st.diag.scanned = Some((id, v));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech-like bursts with pauses: 1 s on, `gap` s off, 1 s on.
    fn talk(gap: f64) -> AudioBuffer {
        let rate = 48_000;
        let mut v = Vec::new();
        let tone = |n: usize, amp: f32| -> Vec<f32> {
            (0..n).map(|i| (i as f32 * 0.05).sin() * amp).collect()
        };
        v.extend(tone(rate, 0.3));
        v.extend(tone((gap * rate as f64) as usize, 0.0005));
        v.extend(tone(rate, 0.3));
        AudioBuffer {
            rate: rate as u32,
            channels: vec![af2_core::Chan::from(v.clone()), af2_core::Chan::from(v)],
        }
    }

    #[test]
    fn finds_a_long_pause_and_deletes_it_keeping_a_gap() {
        let b = talk(2.0);
        let set = Settings::default();
        let f = scan(&b, 0, b.frames(), Kind::Silence, &set);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!((f[0].start - 1.0).abs() < 0.02 && (f[0].len - 2.0).abs() < 0.03);
        let out = fix(&b, Kind::Silence, &set, &[(f[0].start, f[0].len)], 1);
        let nb = out.buf.unwrap();
        let secs = nb.duration_secs();
        assert!((secs - (2.0 + 0.25)).abs() < 0.04, "{secs}");
        assert_eq!(out.removed.len(), 1);
        // A marker after the pause moves earlier by what was taken out.
        let moved = shift(3.5, &out.removed);
        assert!((moved - (3.5 - 1.75)).abs() < 0.03, "{moved}");
    }

    #[test]
    fn short_pauses_are_left_alone() {
        let b = talk(0.3);
        assert!(scan(&b, 0, b.frames(), Kind::Silence, &Settings::default()).is_empty());
        let snd = scan(&b, 0, b.frames(), Kind::Audio, &Settings::default());
        assert_eq!(snd.len(), 1, "one stretch of sound");
    }

    #[test]
    fn turn_down_keeps_the_length_and_marks_add_ranges() {
        let b = talk(2.0);
        let mut set = Settings {
            pause_fix: PauseFix::TurnDown,
            ..Default::default()
        };
        let f = scan(&b, 0, b.frames(), Kind::Silence, &set);
        let out = fix(&b, Kind::Silence, &set, &[(f[0].start, f[0].len)], 1);
        let nb = out.buf.unwrap();
        assert_eq!(nb.frames(), b.frames());
        let mid = 48_000 * 2;
        assert!((nb.channels[0][mid] / b.channels[0][mid] - 10f32.powf(-0.75)).abs() < 0.01);
        set.pause_fix = PauseFix::Mark;
        let out = fix(&b, Kind::Silence, &set, &[(f[0].start, f[0].len)], 3);
        assert!(out.buf.is_none());
        assert_eq!(out.markers[0].name, "Pause 03");
        assert!(out.markers[0].length > 1.9);
    }

    #[test]
    fn clicks_are_found_in_either_channel_and_repaired() {
        let mut b = talk(0.3);
        b.channels[1][30_000] += 0.8;
        b.channels[1][30_001] -= 0.7;
        let set = Settings::default();
        // (The test signal's hard on/off edges are clicks too.)
        let at = 30_000.0 / 48_000.0;
        let hit = |f: &Finding| f.start <= at && f.end() >= at;
        let f = scan(&b, 0, b.frames(), Kind::Clicks, &set);
        let one = *f.iter().find(|f| hit(f)).expect("the planted click");
        let out = fix(&b, Kind::Clicks, &set, &[(one.start, one.len)], 1);
        let nb = out.buf.unwrap();
        assert!(!scan(&nb, 0, nb.frames(), Kind::Clicks, &set)
            .iter()
            .any(hit));
    }

    #[test]
    fn a_selection_scan_reports_file_times() {
        let b = talk(2.0);
        let f = scan(&b, 24_000, b.frames(), Kind::Silence, &Settings::default());
        assert!((f[0].start - 1.0).abs() < 0.02);
    }

    /// Runs the background work of the panel to its end.
    fn settle(st: &mut State) {
        for _ in 0..4000 {
            crate::edit_job::poll(st);
            poll(st);
            if st.diag.job.is_none() && st.edit_job.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never finished");
    }

    fn rush(n: usize, mut s: u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * 0.2
            })
            .collect()
    }

    fn scan_file(st: &mut State, kind: Kind) {
        let d = st.doc().unwrap();
        let (id, v, buf, r) = (d.id, d.version, d.buf.clone(), d.target());
        st.diag.kind = kind;
        st.diag.start_scan(id, v, buf, r);
        settle(st);
    }

    #[test]
    fn a_dropout_is_listed_repaired_and_undone() {
        let l = rush(44_100 * 8, 5);
        let mut bad = l.clone();
        bad[100_000..101_300].iter_mut().for_each(|v| *v *= 0.03);
        let mut st = State::new();
        let was = AudioBuffer { rate: 44_100, channels: vec![bad.into(), l.clone().into()] };
        let id = st.add_doc("tape".into(), None, was.clone());
        st.current = Some(id);
        scan_file(&mut st, Kind::Dropouts);
        assert_eq!(st.diag.found.len(), 1, "{:?}", st.diag.found);
        assert!(matches!(st.diag.found[0].what, What::Dropout(d) if d.sure && d.chans == 1));
        apply_long(&mut st, true);
        settle(&mut st);
        assert!(st.diag.found[0].fixed);
        let d = st.doc().unwrap();
        assert_eq!(st.diag.scanned, Some((d.id, d.version)));
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let (now, right) = (rms(&d.buf.channels[0][100_200..101_100]), rms(&l[100_200..101_100]));
        assert!((now / right - 1.0).abs() < 0.3, "{now} for {right}");
        assert!(d.buf.channels[1][..] == l[..], "the good side is untouched");
        st.undo();
        assert!(st.doc().unwrap().buf.channels[0][..] == was.channels[0][..]);
    }

    #[test]
    fn a_possible_dropout_waits_to_be_picked() {
        let mut bad = rush(44_100 * 8, 5);
        bad[100_000..101_300].iter_mut().for_each(|v| *v *= 0.03);
        let mut st = State::new();
        let id = st.add_doc("mono".into(), None, AudioBuffer { rate: 44_100, channels: vec![bad.into()] });
        st.current = Some(id);
        scan_file(&mut st, Kind::Dropouts);
        assert_eq!(st.diag.found.len(), 1, "{:?}", st.diag.found);
        apply_long(&mut st, true);
        settle(&mut st);
        assert!(!st.diag.found[0].fixed, "Repair All leaves it");
        st.diag.found[0].picked = true;
        apply_long(&mut st, false);
        settle(&mut st);
        assert!(st.diag.found[0].fixed);
        // And by hand, on one that is no longer listed.
        st.undo();
        st.doc_mut().unwrap().sel = Some((100_000.0 / 44_100.0, 101_300.0 / 44_100.0));
        repair_selection(&mut st);
        settle(&mut st);
        let x = &st.doc().unwrap().buf.channels[0][100_200..101_100];
        let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        assert!(rms > 0.035, "{rms}");
    }
}
