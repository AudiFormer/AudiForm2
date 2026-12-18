// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Edit Pitch: a clip's notes on a piano roll, to nudge up or down and to
//! even out. The clip's audio is analysed once (in the background); its
//! notes show as blobs at their pitch centres with the sung pitch drawn
//! through them. Dragging a note moves it (snapping to semitones unless
//! Shift or Alt is held); Flatten pulls the selected notes' wobble towards their
//! centres. Edits are kept on the clip (source time) and rendered by the
//! engine's prepared-clip worker, so playback picks them up.

use std::sync::mpsc;
use std::sync::Arc;

use af2_core::pitch_notes::{PitchNote, PitchNotes};
use af2_core::ClipId;
use af2_dsp::notes::{self, Analysis};
use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2};

use crate::i18n::tr;
use crate::state::State;
use crate::theme::{c, ca};

type Result = Option<(Arc<Analysis>, f64)>;

#[derive(Default)]
pub struct PitchEditorUi {
    pub clip: Option<ClipId>,
    job: Option<(ClipId, mpsc::Receiver<Result>)>,
    data: Option<Loaded>,
    selected: Vec<usize>,
    drag: Option<Drag>,
    /// Snap moved notes to semitones (Alt drags freely).
    pub free: bool,
    /// The flatten slider's value while it is held.
    flatten: Option<f32>,
    /// What the roll shows (None: fitted to the notes).
    view: Option<View>,
    /// A right-drag changing the notes' variety.
    vary: Option<Vary>,
    /// Clicks cut notes in two.
    razor: bool,
    /// The Edit Pitch panel is in the layout (set by the app each frame):
    /// the editor shows there instead of in a window.
    pub docked: bool,
    /// Asks the app to put the panel in the layout, take it out, or
    /// bring it to the front.
    pub want_dock: bool,
    pub want_undock: bool,
    pub want_focus: bool,
    /// Where each note was drawn last frame, and pixels per semitone.
    blobs: Vec<(usize, Rect)>,
    px: f32,
}

/// The roll's view: seconds from the clip's start, and MIDI pitches.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    t0: f64,
    t1: f64,
    lo: f32,
    hi: f32,
}

struct Loaded {
    clip: ClipId,
    /// What the analysis covers (the clip's offset and length when made).
    made_for: (u64, u64, u64),
    an: Arc<Analysis>,
    /// The analysis span's start, source seconds.
    t0: f64,
    /// Notes found in the analysis (source seconds), for a clip with none.
    found: Vec<PitchNote>,
    /// The analysis could not be made.
    failed: bool,
}

/// A right-drag on notes: up widens their wobble, down evens it out.
struct Vary {
    start_y: f32,
    /// Flatten at the start, per note.
    from: Vec<(usize, f32)>,
    delta: f32,
}

/// Pixels of right-drag per 100% of variety.
const VARY_PX: f32 = 120.0;

impl Vary {
    fn flatten(&self, f0: f32) -> f32 {
        (f0 - self.delta).clamp(-2.0, 1.0)
    }
}

struct Drag {
    start_y: f32,
    /// Shifts at the start, per selected note.
    from: Vec<(usize, f32)>,
    delta: f32,
}

/// Opens the editor on `clip`.
pub fn open(st: &mut State, clip: ClipId) {
    st.pitch_editor.clip = Some(clip);
    st.pitch_editor.want_focus = st.pitch_editor.docked;
    st.pitch_editor.selected.clear();
    st.pitch_editor.drag = None;
    st.pitch_editor.vary = None;
    st.pitch_editor.view = None;
    if st.pitch_editor.data.as_ref().is_none_or(|d| d.clip != clip) {
        st.pitch_editor.data = None;
    }
}

fn key_of(c: &af2_core::Clip) -> (u64, u64, u64) {
    (c.offset.to_bits(), c.length.to_bits(), c.props.stretch.applied_ratio().to_bits())
}

/// The clip's notes: the ones kept on it, or those found.
fn current(st: &State, d: &Loaded) -> Vec<PitchNote> {
    match st
        .session
        .find_clip(d.clip)
        .and_then(|(t, i)| st.session.tracks[t].clips[i].props.notes.clone())
    {
        Some(n) if !n.notes.is_empty() => n.notes,
        _ => d.found.clone(),
    }
}

fn write(st: &mut State, clip: ClipId, notes: Vec<PitchNote>, label: &str) {
    let Some((t, i)) = st.session.find_clip(clip) else {
        return;
    };
    let before = st.session.clone();
    st.session.tracks[t].clips[i].props.notes = Some(PitchNotes { notes });
    st.session_version += 1;
    st.commit_session(label, before);
}

pub fn show(ctx: &egui::Context, st: &mut State) {
    let Some(clip_id) = st.pitch_editor.clip else {
        return;
    };
    let Some((ti, ci)) = st.session.find_clip(clip_id) else {
        st.pitch_editor.clip = None;
        return;
    };
    let clip = st.session.tracks[ti].clips[ci].clone();
    // Analysis: (re)started when missing or the clip's span changed.
    let stale = st
        .pitch_editor
        .data
        .as_ref()
        .is_none_or(|d| d.clip != clip_id || d.made_for != key_of(&clip));
    if stale && st.pitch_editor.job.as_ref().is_none_or(|j| j.0 != clip_id) {
        if let Some(src) = st.media_buffer(clip.media) {
            let (tx, rx) = mpsc::channel();
            let c2 = clip.clone();
            std::thread::spawn(move || {
                let _ = tx.send(af2_engine::stretch::clip_analysis(&src, &c2, &|| false));
            });
            st.pitch_editor.job = Some((clip_id, rx));
        }
    }
    if let Some((id, rx)) = &st.pitch_editor.job {
        if let Ok(r) = rx.try_recv() {
            let id = *id;
            st.pitch_editor.job = None;
            st.pitch_editor.data = Some(match r {
                Some((an, t0)) => {
                    let found = notes::find_notes(&an)
                        .into_iter()
                        .map(|f| PitchNote {
                            start: t0 + f.a as f64 * an.hop,
                            end: t0 + f.b as f64 * an.hop,
                            shift: 0.0,
                            flatten: 0.0,
                        })
                        .collect();
                    Loaded { clip: id, made_for: key_of(&clip), an, t0, found, failed: false }
                }
                None => Loaded {
                    clip: id,
                    made_for: key_of(&clip),
                    an: Arc::new(Analysis { rate: 1, hop: 1.0, f0: Vec::new(), level: Vec::new() }),
                    t0: 0.0,
                    found: Vec::new(),
                    failed: true,
                },
            });
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    if st.pitch_editor.docked {
        // Drawn by the layout's Edit Pitch panel.
        return;
    }
    let mut open = true;
    egui::Window::new(format!("{} - {}", tr("Edit Pitch"), clip.name))
        .id(egui::Id::new("pitch-editor"))
        .open(&mut open)
        .default_size([900.0, 460.0])
        .resizable(true)
        .show(ctx, |ui| contents(ui, st, &clip));
    if !open {
        st.pitch_editor.clip = None;
        st.pitch_editor.drag = None;
        st.pitch_editor.vary = None;
    }
}

/// The Edit Pitch panel in the layout.
pub fn panel(ui: &mut egui::Ui, st: &mut State) {
    let clip = st
        .pitch_editor
        .clip
        .and_then(|id| st.session.find_clip(id))
        .map(|(t, i)| st.session.tracks[t].clips[i].clone());
    match clip {
        Some(clip) => {
            ui.label(egui::RichText::new(&clip.name).strong());
            contents(ui, st, &clip);
        }
        None => {
            ui.horizontal(|ui| {
                ui.label(tr("Right-click a clip and choose Edit Pitch... to edit its notes here."));
                if ui.button(tr("Pop Out")).on_hover_text(tr("Takes Edit Pitch out of the layout; it opens in its own window again")).clicked() {
                    st.pitch_editor.want_undock = true;
                }
            });
        }
    }
}

/// The editor for `clip`: waiting for its analysis, or the roll.
fn contents(ui: &mut egui::Ui, st: &mut State, clip: &af2_core::Clip) {
    if clip.props.reversed {
        ui.label(tr("Pitch editing works on clips that play forwards."));
        return;
    }
    let Some(d) = st.pitch_editor.data.take() else {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tr("Finding the notes..."));
        });
        return;
    };
    if d.failed || d.an.f0.is_empty() {
        ui.label(tr("No notes found in this clip."));
        st.pitch_editor.data = Some(d);
        return;
    }
    let theme = st.theme.clone();
    body(ui, st, &d, clip, &theme);
    st.pitch_editor.data = Some(d);
}

fn body(ui: &mut egui::Ui, st: &mut State, d: &Loaded, clip: &af2_core::Clip, theme: &crate::theme::Theme) {
    let mut list = current(st, d);
    let ratio = clip.props.stretch.applied_ratio();
    // Which notes the clip plays (on screen).
    let src_end = clip.offset + clip.length / ratio;
    let shown: Vec<usize> = (0..list.len())
        .filter(|&i| list[i].end > clip.offset && list[i].start < src_end)
        .collect();
    let centre = |n: &PitchNote| notes::centre(&d.an, n.start - d.t0, n.end - d.t0);
    st.pitch_editor.selected.retain(|i| *i < list.len());
    let targets: Vec<usize> = if st.pitch_editor.selected.is_empty() {
        shown.clone()
    } else {
        st.pitch_editor.selected.clone()
    };

    // Toolbar.
    let mut changed: Option<&str> = None;
    ui.horizontal(|ui| {
        let what = if st.pitch_editor.selected.is_empty() { tr("all notes") } else { tr("selected notes") };
        if ui.button(tr("Snap to Semitones")).on_hover_text(format!("{} ({what})", tr("Centres each note on the nearest semitone"))).clicked() {
            for &i in &targets {
                let c = centre(&list[i]);
                if !c.is_nan() {
                    list[i].shift = (c + list[i].shift).round() - c;
                }
            }
            changed = Some("Snap Notes");
        }
        if ui.button(tr("Reset")).on_hover_text(format!("{} ({what})", tr("Puts the notes back as sung"))).clicked() {
            for &i in &targets {
                list[i].shift = 0.0;
                list[i].flatten = 0.0;
            }
            changed = Some("Reset Notes");
        }
        ui.separator();
        ui.spacing_mut().slider_width = 120.0;
        ui.label(tr("Flatten"));
        let now = targets.first().map_or(0.0, |&i| list[i].flatten);
        let mut v = st.pitch_editor.flatten.unwrap_or(now) * 100.0;
        let r = ui
            .add(egui::Slider::new(&mut v, 0.0..=100.0).suffix("%").fixed_decimals(0))
            .on_hover_text(format!("{} ({what})", tr("Pulls the notes' wobble (vibrato, drift) towards their centres")));
        if r.changed() {
            st.pitch_editor.flatten = Some(v / 100.0);
        }
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            for &i in &targets {
                list[i].flatten = v / 100.0;
            }
            st.pitch_editor.flatten = None;
            changed = Some("Flatten Notes");
        }
        ui.separator();
        ui.toggle_value(&mut st.pitch_editor.razor, format!("✂ {}", tr("Razor")))
            .on_hover_text(tr("Click a note to cut it in two there"));
        if ui.button(tr("Select All")).clicked() {
            st.pitch_editor.selected = shown.clone();
        }
        if ui
            .button(tr("Fit"))
            .on_hover_text(tr("Shows the whole clip and all its notes. Wheel: scroll up and down; Shift+wheel: scroll along; Ctrl+wheel: zoom in time; Alt+wheel: zoom in pitch; middle-drag: move around."))
            .clicked()
        {
            st.pitch_editor.view = None;
        }
        if st.pitch_editor.docked {
            if ui.button(tr("Pop Out")).on_hover_text(tr("Takes Edit Pitch out of the layout; it opens in its own window again")).clicked() {
                st.pitch_editor.want_undock = true;
            }
        } else if ui.button(tr("Dock")).on_hover_text(tr("Puts Edit Pitch in the layout beside the session; drag its tab anywhere, and it stays there")).clicked() {
            st.pitch_editor.want_dock = true;
        }
        let mut snap = !st.pitch_editor.free;
        if ui.checkbox(&mut snap, tr("Snap")).on_hover_text(tr("Moved notes land on semitones (hold Shift to move freely). Right-drag a note up or down for more or less variety (vibrato, drift).")).changed() {
            st.pitch_editor.free = !snap;
        }
        if let [i] = st.pitch_editor.selected[..] {
            let c = centre(&list[i]) + list[i].shift;
            if !c.is_nan() {
                let m = c.round();
                ui.separator();
                ui.label(format!("{} {:+.0}¢", crate::zoom::note_name(m as i32), (c - m) * 100.0));
            }
        }
        if af2_engine::stretch::pending() > 0 {
            ui.spinner();
        }
    });

    // Arrow keys nudge the selection: a semitone, or 10 cents with Alt.
    if !st.pitch_editor.selected.is_empty() && ui.ctx().memory(|m| m.focused().is_none()) {
        let (up, down, alt) = ui.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown), i.modifiers.alt));
        if up || down {
            let step = if alt { 0.1 } else { 1.0 } * if up { 1.0 } else { -1.0 };
            for &i in &st.pitch_editor.selected {
                list[i].shift += step;
            }
            changed = Some("Move Notes");
        }
    }

    // The roll.
    let size = ui.available_size().max(Vec2::new(300.0, 200.0));
    let (all, _) = ui.allocate_exact_size(size, Sense::hover());
    // A time ruler along the top, in the session's own time format:
    // clicking or dragging on it moves the session's playhead.
    let ruler_h = 20.0;
    let ruler = Rect::from_min_max(all.min, Pos2::new(all.right(), all.top() + ruler_h));
    let rect = Rect::from_min_max(Pos2::new(all.left(), all.top() + ruler_h), all.max);
    let rresp = ui.interact(ruler, ui.id().with("pitch-ruler"), Sense::click_and_drag());
    let resp = ui.interact(rect, ui.id().with("pitch-roll"), Sense::click_and_drag());
    let p = ui.painter_at(rect);
    let pr = ui.painter_at(ruler);
    let keys_w = 44.0;
    let roll = Rect::from_min_max(Pos2::new(rect.left() + keys_w, rect.top()), rect.max);
    let len_tl = clip.length;
    // Fitted: the whole clip, and the notes' pitches (the middle 90% of
    // them, so a stray one doesn't squash the rest) with room around.
    let fitted = || {
        let mut cs: Vec<f32> = shown.iter().map(|&i| centre(&list[i]) + list[i].shift).filter(|c| !c.is_nan()).collect();
        cs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (lo, hi) = if cs.is_empty() {
            (48.0, 72.0)
        } else {
            (cs[cs.len() / 20], cs[(cs.len() * 19 / 20).min(cs.len() - 1)])
        };
        let mid = (lo + hi) / 2.0;
        let half = ((hi - lo) / 2.0 + 4.0).max(7.0);
        View { t0: 0.0, t1: len_tl, lo: (mid - half).floor(), hi: (mid + half).ceil() }
    };
    let mut v = st.pitch_editor.view.unwrap_or_else(fitted);
    // Scrolling and zooming over the roll.
    if resp.hovered() {
        let (delta, zoom, m) = ui.input(|i| (i.raw_scroll_delta, i.zoom_delta(), i.modifiers));
        let at = resp.hover_pos().unwrap_or(roll.center());
        let fx = ((at.x - roll.left()) / roll.width()).clamp(0.0, 1.0) as f64;
        let fy = ((roll.bottom() - at.y) / roll.height()).clamp(0.0, 1.0);
        let span_t = v.t1 - v.t0;
        let span_p = v.hi - v.lo;
        if m.ctrl || m.command || zoom != 1.0 {
            let k = if zoom != 1.0 { 1.0 / zoom as f64 } else { (-delta.y as f64 * 0.003).exp() };
            let new = (span_t * k).clamp(0.05, len_tl.max(0.05));
            let anchor = v.t0 + span_t * fx;
            v.t0 = anchor - new * fx;
            v.t1 = v.t0 + new;
        } else if m.alt {
            let d = if delta.y != 0.0 { delta.y } else { delta.x };
            let new = (span_p * (-d * 0.003).exp()).clamp(4.0, 96.0);
            let anchor = v.lo + span_p * fy;
            v.lo = anchor - new * fy;
            v.hi = v.lo + new;
        } else if m.shift {
            let d = if delta.x != 0.0 { delta.x } else { delta.y };
            let dt = -(d as f64) / roll.width() as f64 * span_t;
            v.t0 += dt;
            v.t1 += dt;
        } else if delta != Vec2::ZERO {
            let dt = -(delta.x as f64) / roll.width() as f64 * span_t;
            v.t0 += dt;
            v.t1 += dt;
            let dp = delta.y / roll.height() * span_p;
            v.lo += dp;
            v.hi += dp;
        }
    }
    if resp.dragged_by(egui::PointerButton::Middle) {
        let d = resp.drag_delta();
        let dt = -(d.x as f64) / roll.width() as f64 * (v.t1 - v.t0);
        v.t0 += dt;
        v.t1 += dt;
        let dp = d.y / roll.height() * (v.hi - v.lo);
        v.lo += dp;
        v.hi += dp;
    }
    // Kept on the clip and in a sensible pitch range.
    let span_t = (v.t1 - v.t0).min(len_tl);
    v.t0 = v.t0.clamp(0.0, (len_tl - span_t).max(0.0));
    v.t1 = v.t0 + span_t;
    let span_p = v.hi - v.lo;
    v.lo = v.lo.clamp(12.0, 120.0 - span_p);
    v.hi = v.lo + span_p;
    // Playing past the view's edge (zoomed in): it turns the page.
    let rel = st.position() - clip.start;
    if st.is_playing() && st.pitch_editor.view.is_some() && rel >= 0.0 && rel <= len_tl && (rel < v.t0 || rel > v.t1) {
        let span = v.t1 - v.t0;
        v.t0 = (rel - span * 0.05).clamp(0.0, (len_tl - span).max(0.0));
        v.t1 = v.t0 + span;
    }
    if st.pitch_editor.view.is_some() || v != fitted() {
        st.pitch_editor.view = Some(v);
    }
    let (lo, hi) = (v.lo, v.hi);
    let px = roll.height() / (hi - lo);
    st.pitch_editor.px = px;
    st.pitch_editor.blobs.clear();
    let y_of = |m: f32| roll.bottom() - (m - lo) * px;
    let x_of = |src: f64| roll.left() + ((((src - clip.offset) * ratio - v.t0) / (v.t1 - v.t0)) as f32) * roll.width();

    p.rect_filled(rect, 0.0, c(theme.wave_background));
    for m in lo.floor() as i32..hi.ceil() as i32 {
        let black = matches!(m.rem_euclid(12), 1 | 3 | 6 | 8 | 10);
        let r = Rect::from_min_max(Pos2::new(rect.left(), y_of(m as f32 + 1.0)), Pos2::new(rect.right(), y_of(m as f32)));
        if black {
            p.rect_filled(r, 0.0, ca(theme.grid, 40));
        }
        let line = if m.rem_euclid(12) == 0 { ca(theme.grid, 200) } else { ca(theme.grid, 70) };
        p.hline(rect.x_range(), y_of(m as f32), Stroke::new(1.0f32, line));
        if px >= 9.0 || m.rem_euclid(12) == 0 {
            p.text(
                Pos2::new(rect.left() + 4.0, (r.top() + r.bottom()) / 2.0),
                egui::Align2::LEFT_CENTER,
                crate::zoom::note_name(m),
                egui::FontId::proportional((px * 0.8).clamp(8.0, 12.0)),
                c(if black { theme.text_dim } else { theme.text }),
            );
        }
    }
    p.vline(roll.left(), rect.y_range(), Stroke::new(1.0f32, c(theme.border)));

    // The ruler: session time over the clip's span.
    pr.rect_filled(ruler, 0.0, c(theme.panel_raised));
    pr.hline(ruler.x_range(), ruler.bottom() - 0.5, Stroke::new(1.0f32, c(theme.border)));
    {
        let tc = st.time_ctx();
        let step = tc.ruler_step(v.t1 - v.t0, roll.width());
        if step > 0.0 {
            let (a, b) = (clip.start + v.t0, clip.start + v.t1);
            let mut t = (a / step).ceil() * step;
            let mut n = 0;
            while t <= b + 1e-9 && n < 400 {
                let x = roll.left() + ((t - a) / (b - a)) as f32 * roll.width();
                pr.vline(x, (ruler.bottom() - 6.0)..=ruler.bottom(), Stroke::new(1.0f32, c(theme.text_dim)));
                pr.text(
                    Pos2::new(x + 3.0, ruler.top() + 2.0),
                    egui::Align2::LEFT_TOP,
                    tc.ruler_label(t, step),
                    egui::FontId::proportional(10.0),
                    c(theme.text_dim),
                );
                t += step;
                n += 1;
            }
        }
    }
    if let Some(q) = rresp.interact_pointer_pos() {
        if rresp.clicked() || rresp.dragged() {
            let f = ((q.x - roll.left()) / roll.width()).clamp(0.0, 1.0) as f64;
            st.jump_to(clip.start + v.t0 + f * (v.t1 - v.t0));
        }
    }
    if rresp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    // Live drag shifts, from where the pointer is now.
    if let (Some(dr), Some(q)) = (&mut st.pitch_editor.drag, resp.interact_pointer_pos()) {
        dr.delta = (dr.start_y - q.y) / px;
    }
    let mut drag_shift: Vec<(usize, f32)> = Vec::new();
    if let Some(dr) = &st.pitch_editor.drag {
        let free = st.pitch_editor.free || ui.input(|i| i.modifiers.shift || i.modifiers.alt);
        for &(i, s0) in &dr.from {
            let c = centre(&list[i]);
            let mut s = s0 + dr.delta;
            if !free && !c.is_nan() {
                s = (c + s).round() - c;
            }
            drag_shift.push((i, s));
        }
    }
    let shift_of = |i: usize, list: &[PitchNote]| drag_shift.iter().find(|x| x.0 == i).map_or(list[i].shift, |x| x.1);
    if let (Some(v), Some(q)) = (&mut st.pitch_editor.vary, resp.interact_pointer_pos()) {
        v.delta = (v.start_y - q.y) / VARY_PX;
    }
    let flat_of = |i: usize, list: &[PitchNote]| {
        if let Some(v) = &st.pitch_editor.vary {
            if let Some(f0) = v.from.iter().find(|x| x.0 == i).map(|x| x.1) {
                return v.flatten(f0);
            }
        }
        match (st.pitch_editor.flatten, targets.contains(&i)) {
            (Some(f), true) => f,
            _ => list[i].flatten,
        }
    };

    // The sung pitch (dim) and where it goes (bright).
    let edits: Vec<notes::Edit> = (0..list.len())
        .map(|i| notes::Edit {
            start: list[i].start - d.t0,
            end: list[i].end - d.t0,
            shift: shift_of(i, &list),
            flatten: flat_of(i, &list),
        })
        .collect();
    let (target, _) = notes::targets(&d.an, &edits);
    let mut sung: Vec<Pos2> = Vec::new();
    let mut moved: Vec<Pos2> = Vec::new();
    let flush = |pts: &mut Vec<Pos2>, col: Color32, w: f32| {
        if pts.len() > 1 {
            p.add(egui::Shape::line(std::mem::take(pts), Stroke::new(w, col)));
        }
        pts.clear();
    };
    let mut last = f32::NAN;
    for (k, &f) in d.an.f0.iter().enumerate() {
        let t = d.t0 + k as f64 * d.an.hop;
        let x = x_of(t);
        let m = if f > 0.0 { notes::midi(f) } else { f32::NAN };
        // Unvoiced, off screen, or a leap: the line breaks.
        if m.is_nan() || x < roll.left() - 2.0 || x > roll.right() + 2.0 || (m - last).abs() > 2.0 {
            flush(&mut sung, ca(theme.text_dim, 150), 1.0);
            flush(&mut moved, c(theme.accent), 1.6);
        }
        last = m;
        if m.is_nan() || x < roll.left() - 2.0 || x > roll.right() + 2.0 {
            continue;
        }
        sung.push(Pos2::new(x, y_of(notes::midi(f))));
        moved.push(Pos2::new(x, y_of(target[k])));
    }
    flush(&mut sung, ca(theme.text_dim, 150), 1.0);
    flush(&mut moved, c(theme.accent), 1.6);

    // Note blobs.
    let mut hit: Option<usize> = None;
    let pointer = resp.hover_pos().or(resp.interact_pointer_pos());
    for &i in &shown {
        let cn = centre(&list[i]);
        if cn.is_nan() {
            continue;
        }
        let m = cn + shift_of(i, &list);
        let r = Rect::from_min_max(
            Pos2::new(x_of(list[i].start).max(roll.left()), y_of(m + 0.42)),
            Pos2::new(x_of(list[i].end).min(roll.right()), y_of(m - 0.42)),
        );
        let sel = st.pitch_editor.selected.contains(&i);
        let fill = if sel { ca(theme.accent_alt, 150) } else { ca(theme.accent, 70) };
        p.rect_filled(r, 3.0, fill);
        p.rect_stroke(r, 3.0, Stroke::new(if sel { 1.5f32 } else { 1.0 }, c(if sel { theme.accent_alt } else { theme.accent })));
        st.pitch_editor.blobs.push((i, r));
        if pointer.is_some_and(|q| grab(r).contains(q)) {
            hit = Some(i);
        }
    }

    // Playhead.
    let pos = st.position();
    if pos >= clip.start && pos <= clip.start + clip.length {
        let x = roll.left() + ((pos - clip.start - v.t0) / (v.t1 - v.t0)) as f32 * roll.width();
        if x >= roll.left() && x <= roll.right() {
            p.vline(x, rect.y_range(), Stroke::new(1.0f32, c(theme.playhead)));
            pr.vline(x, ruler.y_range(), Stroke::new(2.0f32, c(theme.playhead)));
            pr.add(egui::Shape::convex_polygon(
                vec![Pos2::new(x - 5.0, ruler.top()), Pos2::new(x + 5.0, ruler.top()), Pos2::new(x, ruler.top() + 7.0)],
                c(theme.playhead),
                Stroke::NONE,
            ));
        }
    }

    // Mouse.
    let shift_key = ui.input(|i| i.modifiers.shift);
    // Session-source seconds under a point on the roll.
    let src_at = |x: f32| clip.offset + (v.t0 + ((x - roll.left()) / roll.width()) as f64 * (v.t1 - v.t0)) / ratio;
    let razor = st.pitch_editor.razor;
    if razor {
        if let (Some(i), Some(q)) = (hit, resp.hover_pos()) {
            let r = st.pitch_editor.blobs.iter().find(|b| b.0 == i).map(|b| b.1);
            if let Some(r) = r {
                p.vline(q.x, r.expand(4.0).y_range(), Stroke::new(1.5f32, c(theme.playhead)));
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
    }
    if razor && resp.clicked() {
        if let (Some(i), Some(q)) = (hit, resp.interact_pointer_pos()) {
            let t = src_at(q.x);
            // Each side at least 20 ms.
            if t > list[i].start + 0.02 && t < list[i].end - 0.02 {
                let mut b = list[i].clone();
                b.start = t;
                list[i].end = t;
                list.insert(i + 1, b);
                st.pitch_editor.selected.clear();
                changed = Some("Split Note");
            }
        }
    } else if resp.double_clicked() {
        if let Some(i) = hit {
            let c = centre(&list[i]);
            if !c.is_nan() {
                list[i].shift = (c + list[i].shift).round() - c;
                changed = Some("Snap Note");
            }
        }
    } else if resp.clicked() {
        match hit {
            Some(i) if shift_key => {
                if let Some(k) = st.pitch_editor.selected.iter().position(|x| *x == i) {
                    st.pitch_editor.selected.remove(k);
                } else {
                    st.pitch_editor.selected.push(i);
                }
            }
            Some(i) => st.pitch_editor.selected = vec![i],
            None => st.pitch_editor.selected.clear(),
        }
    }
    // A drag only counts once the pointer has moved a little, by which
    // time it may have left a thin note: it takes the note under where
    // the button went down, and counts from there.
    if resp.drag_started_by(egui::PointerButton::Secondary) {
        let origin = ui.input(|i| i.pointer.press_origin());
        let pressed = origin.and_then(|o| st.pitch_editor.blobs.iter().rev().find(|b| grab(b.1).contains(o)).map(|b| b.0));
        if let (Some(i), Some(o)) = (pressed, origin) {
            if !st.pitch_editor.selected.contains(&i) {
                st.pitch_editor.selected = vec![i];
            }
            st.pitch_editor.vary = Some(Vary {
                start_y: o.y,
                from: st.pitch_editor.selected.iter().map(|&k| (k, list[k].flatten)).collect(),
                delta: 0.0,
            });
        }
    }
    if let Some(v) = &st.pitch_editor.vary {
        if let (Some(q), Some(&(_, f0))) = (resp.interact_pointer_pos(), v.from.first()) {
            let pct = (1.0 - v.flatten(f0)) * 100.0;
            p.text(
                q + Vec2::new(14.0, -14.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{} {pct:.0}%", tr("Variety")),
                egui::FontId::proportional(12.0),
                c(theme.text),
            );
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if resp.drag_stopped_by(egui::PointerButton::Secondary) {
        if let Some(v) = st.pitch_editor.vary.take() {
            for &(i, f0) in &v.from {
                if i < list.len() {
                    list[i].flatten = v.flatten(f0);
                }
            }
            changed = Some("Note Variety");
        }
    }
    if !razor && resp.drag_started_by(egui::PointerButton::Primary) {
        let origin = ui.input(|i| i.pointer.press_origin());
        let pressed = origin.and_then(|o| st.pitch_editor.blobs.iter().rev().find(|b| grab(b.1).contains(o)).map(|b| b.0));
        if let (Some(i), Some(o)) = (pressed, origin) {
            if !st.pitch_editor.selected.contains(&i) {
                st.pitch_editor.selected = vec![i];
            }
            let delta = resp.interact_pointer_pos().map_or(0.0, |q| (o.y - q.y) / px);
            st.pitch_editor.drag = Some(Drag {
                start_y: o.y,
                from: st.pitch_editor.selected.iter().map(|&k| (k, list[k].shift)).collect(),
                delta,
            });
        }
    }
    if resp.drag_stopped() {
        if st.pitch_editor.drag.take().is_some() {
            for (i, s) in drag_shift {
                list[i].shift = s;
            }
            changed = Some("Move Notes");
        }
    }
    if hit.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if let Some(label) = changed {
        write(st, d.clip, list, label);
    }
}

/// Where a note can be grabbed: its blob, at least 12 px tall.
fn grab(r: Rect) -> Rect {
    let h = r.height().max(12.0);
    Rect::from_center_size(r.center(), Vec2::new(r.width(), h + 4.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ctx: &egui::Context, st: &mut State, t: &mut f64, events: Vec<egui::Event>) {
        *t += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
            events,
            time: Some(*t),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| show(ctx, st));
    }

    /// Drags note `i` by `dy` pixels, in small moves, as a hand would.
    fn drag(ctx: &egui::Context, st: &mut State, t: &mut f64, i: usize, dy: f32) {
        let r = st.pitch_editor.blobs.iter().find(|b| b.0 == i).unwrap().1;
        let a = r.center();
        let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(ctx, st, t, vec![egui::Event::PointerMoved(a)]);
        frame(ctx, st, t, vec![press(a, true)]);
        for k in 1..=10 {
            frame(ctx, st, t, vec![egui::Event::PointerMoved(a + Vec2::new(0.0, dy * k as f32 / 10.0))]);
        }
        frame(ctx, st, t, vec![press(a + Vec2::new(0.0, dy), false)]);
        frame(ctx, st, t, vec![]);
    }

    #[test]
    fn dragging_a_note_moves_it_by_semitones_with_snap_and_freely_without() {
        let rate = 48_000u32;
        let n = rate as usize * 2;
        let mut buf = af2_core::AudioBuffer::new(rate, 1, n);
        let mut ph = 0.0f64;
        for (i, s) in buf.channels[0].iter_mut().enumerate() {
            let tt = i as f64 / rate as f64;
            let f = if tt < 1.0 { 220.0 } else { 261.63 };
            ph += 2.0 * std::f64::consts::PI * f / rate as f64;
            *s = (0.2 * (1..=8).map(|h| (ph * h as f64).sin() / h as f64).sum::<f64>()) as f32;
        }
        let mut st = State::new();
        let doc = st.add_doc("v.wav".into(), None, buf);
        st.session.tracks.clear();
        let tr_id = st.add_track_kind(af2_core::TrackKind::Audio);
        st.place_doc(doc, tr_id, 0.0);
        st.mode = crate::state::Mode::Multitrack;
        let clip = st.session.tracks[0].clips[0].id;
        open(&mut st, clip);
        let ctx = egui::Context::default();
        let mut t = 0.0;
        for _ in 0..600 {
            frame(&ctx, &mut st, &mut t, vec![]);
            if !st.pitch_editor.blobs.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(st.pitch_editor.blobs.len(), 2, "two notes shown");
        let px = st.pitch_editor.px;
        let shift = |st: &State, i: usize| {
            let (ti, ci) = st.session.find_clip(clip).unwrap();
            st.session.tracks[ti].clips[ci].props.notes.as_ref().map_or(0.0, |n| n.notes[i].shift)
        };
        // Snap: up three semitones lands on three, then on through two more.
        drag(&ctx, &mut st, &mut t, 0, -3.2 * px);
        assert!((shift(&st, 0) - 3.0).abs() < 0.05, "{}", shift(&st, 0));
        drag(&ctx, &mut st, &mut t, 0, -2.1 * px);
        assert!((shift(&st, 0) - 5.0).abs() < 0.05, "{}", shift(&st, 0));
        drag(&ctx, &mut st, &mut t, 0, 4.0 * px);
        assert!((shift(&st, 0) - 1.0).abs() < 0.05, "{}", shift(&st, 0));
        // Free: half a semitone stays half.
        st.pitch_editor.free = true;
        drag(&ctx, &mut st, &mut t, 1, -0.5 * px);
        assert!((shift(&st, 1) - 0.5).abs() < 0.1, "{}", shift(&st, 1));
        // Zoomed right out (notes a few pixels tall), a quick drag straight
        // up still takes the note along, snapped.
        st.pitch_editor.free = false;
        let v = st.pitch_editor.view.unwrap_or(View { t0: 0.0, t1: 2.0, lo: 0.0, hi: 0.0 });
        st.pitch_editor.view = Some(View { lo: 30.0, hi: 96.0, ..v });
        frame(&ctx, &mut st, &mut t, vec![]);
        let px = st.pitch_editor.px;
        assert!(px < 10.0, "{px}");
        let before = shift(&st, 1);
        let r = st.pitch_editor.blobs.iter().find(|b| b.0 == 1).unwrap().1;
        let a = r.center();
        let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&ctx, &mut st, &mut t, vec![egui::Event::PointerMoved(a)]);
        frame(&ctx, &mut st, &mut t, vec![press(a, true)]);
        frame(&ctx, &mut st, &mut t, vec![egui::Event::PointerMoved(a - Vec2::new(0.0, px))]);
        frame(&ctx, &mut st, &mut t, vec![egui::Event::PointerMoved(a - Vec2::new(0.0, 2.0 * px))]);
        frame(&ctx, &mut st, &mut t, vec![press(a - Vec2::new(0.0, 2.0 * px), false)]);
        frame(&ctx, &mut st, &mut t, vec![]);
        let after = shift(&st, 1);
        let c1 = before.round();
        assert!((after - (c1 + 2.0)).abs() < 0.6 && (after - before) > 1.0, "{before} -> {after}");

        // Right-drag up a note: more variety (flatten below 0); down: less.
        let flat = |st: &State, i: usize| {
            let (ti, ci) = st.session.find_clip(clip).unwrap();
            st.session.tracks[ti].clips[ci].props.notes.as_ref().unwrap().notes[i].flatten
        };
        let rdrag = |st: &mut State, t: &mut f64, i: usize, dy: f32| {
            let a = st.pitch_editor.blobs.iter().find(|b| b.0 == i).unwrap().1.center();
            let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() };
            frame(&ctx, st, t, vec![egui::Event::PointerMoved(a)]);
            frame(&ctx, st, t, vec![press(a, true)]);
            for k in 1..=6 {
                frame(&ctx, st, t, vec![egui::Event::PointerMoved(a + Vec2::new(0.0, dy * k as f32 / 6.0))]);
            }
            frame(&ctx, st, t, vec![press(a + Vec2::new(0.0, dy), false)]);
            frame(&ctx, st, t, vec![]);
        };
        st.pitch_editor.selected.clear();
        rdrag(&mut st, &mut t, 0, -VARY_PX);
        assert!((flat(&st, 0) + 1.0).abs() < 0.05, "{}", flat(&st, 0));
        rdrag(&mut st, &mut t, 0, 1.5 * VARY_PX);
        assert!((flat(&st, 0) - 0.5).abs() < 0.05, "{}", flat(&st, 0));

        // The razor cuts a note in two where it's clicked, both keeping
        // the move.
        st.pitch_editor.razor = true;
        let count = |st: &State| {
            let (ti, ci) = st.session.find_clip(clip).unwrap();
            st.session.tracks[ti].clips[ci].props.notes.as_ref().unwrap().notes.len()
        };
        let n0 = count(&st);
        let s1 = shift(&st, 1);
        let a = st.pitch_editor.blobs.iter().find(|b| b.0 == 1).unwrap().1.center();
        let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&ctx, &mut st, &mut t, vec![egui::Event::PointerMoved(a)]);
        frame(&ctx, &mut st, &mut t, vec![press(a, true)]);
        frame(&ctx, &mut st, &mut t, vec![press(a, false)]);
        frame(&ctx, &mut st, &mut t, vec![]);
        assert_eq!(count(&st), n0 + 1);
        assert!((shift(&st, 1) - s1).abs() < 1e-6 && (shift(&st, 2) - s1).abs() < 1e-6);
    }

    #[test]
    fn a_written_note_move_lands_on_the_clip_and_undoes() {
        let mut st = State::new();
        let doc = st.add_doc("v.wav".into(), None, af2_core::AudioBuffer::new(48_000, 1, 96_000));
        st.session.tracks.clear();
        let t = st.add_track_kind(af2_core::TrackKind::Audio);
        st.place_doc(doc, t, 0.0);
        let clip = st.session.tracks[0].clips[0].id;
        st.mode = crate::state::Mode::Multitrack;
        let n = vec![PitchNote { start: 0.1, end: 0.5, shift: 0.0, flatten: 0.0 }];
        let mut moved = n.clone();
        moved[0].shift = 1.0;
        write(&mut st, clip, moved, "Move Notes");
        let (ti, ci) = st.session.find_clip(clip).unwrap();
        assert_eq!(st.session.tracks[ti].clips[ci].props.notes.as_ref().unwrap().notes[0].shift, 1.0);
        assert!(af2_engine::stretch::needs(&st.session.tracks[ti].clips[ci]));
        st.undo();
        let (ti, ci) = st.session.find_clip(clip).unwrap();
        assert!(st.session.tracks[ti].clips[ci].props.notes.is_none());
    }
}

#[cfg(test)]
mod real_vocal_probe {
    /// `AF2_VOCAL=<wav>` and `AF2_VOCAL_NOTES=<json>`: renders the take's
    /// edits and lists where the output's top end (above 8 kHz) jumps far
    /// over the input's at the same moment (a click), and the largest
    /// sample jumps in the output where nothing moved.
    #[test]
    #[ignore]
    fn probe_real_vocal_clicks() {
        let (Some(w), Some(n)) = (std::env::var_os("AF2_VOCAL"), std::env::var_os("AF2_VOCAL_NOTES")) else { return };
        let buf = af2_io::decode_file(std::path::Path::new(&w)).unwrap();
        let notes: af2_core::pitch_notes::PitchNotes = serde_json::from_str(&std::fs::read_to_string(n).unwrap()).unwrap();
        let rate = buf.rate;
        let chans: Vec<&[f32]> = buf.channels.iter().map(|c| c.as_slice()).collect();
        let mono: Vec<f32> = (0..chans[0].len()).map(|i| chans.iter().map(|c| c[i]).sum::<f32>() / chans.len() as f32).collect();
        let t = std::time::Instant::now();
        let an = af2_dsp::notes::analyze(&mono, rate, &|| false).unwrap();
        let edits: Vec<af2_dsp::notes::Edit> = notes.notes.iter().filter(|x| x.edited()).map(|x| af2_dsp::notes::Edit { start: x.start, end: x.end, shift: x.shift, flatten: x.flatten }).collect();
        let out = af2_dsp::notes::render(&chans, &an, &edits, &|| false).unwrap();
        eprintln!("{} edits, rendered in {:.1} s", edits.len(), t.elapsed().as_secs_f64());
        let hp = |x: &[f32]| -> Vec<f32> {
            let w0 = std::f64::consts::TAU * 8000.0 / rate as f64;
            let al = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
            let cw = w0.cos();
            let (b0, b1, b2, a0, a1, a2) = ((1.0 + cw) / 2.0, -(1.0 + cw), (1.0 + cw) / 2.0, 1.0 + al, -2.0 * cw, 1.0 - al);
            let mut y: Vec<f64> = x.iter().map(|&v| v as f64).collect();
            for _ in 0..3 {
                let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
                for v in y.iter_mut() {
                    let x0 = *v;
                    let o = (b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
                    x2 = x1;
                    x1 = x0;
                    y2 = y1;
                    y1 = o;
                    *v = o;
                }
            }
            let w = (rate / 1000) as usize;
            y.chunks(w).map(|c| (c.iter().map(|v| v * v).sum::<f64>() / c.len() as f64).sqrt() as f32).collect()
        };
        let hi = hp(&chans[0]);
        let ho = hp(&out[0]);
        let floor = {
            let mut v = hi.clone();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2].max(1e-5)
        };
        let mut found = Vec::new();
        for k in 1..hi.len().min(ho.len()) - 1 {
            let base = hi[k - 1].max(hi[k]).max(hi[k + 1]);
            if ho[k] > 4.0 * base && ho[k] > 3.0 * floor {
                found.push((k, ho[k] / base.max(1e-6)));
            }
        }
        eprintln!("{} click ms (top end 4x over the input's)", found.len());
        let edited_at = |t: f64| edits.iter().find(|e| t >= e.start - 0.05 && t <= e.end + 0.05).map(|e| (e.start, e.end, e.shift, e.flatten));
        let w = (rate / 1000) as f64 / rate as f64;
        for (k, r) in found.iter().take(30) {
            let t = *k as f64 * w;
            eprintln!("  {:.3} s x{r:.1}  f0 {:.0} prev {:.0} next {:.0}  note {:?}", t, an.f0_at(t), an.f0_at(t - 0.005), an.f0_at(t + 0.005), edited_at(t));
        }
        for &(k, _) in found.iter().take(4) {
            let c = k * (rate as usize / 1000);
            let (a, b) = (c - 960, c + 960);
            let best = (-200i64..=200)
                .map(|lag| {
                    let v: f64 = (a..b).map(|i| (out[0][i] as f64) * (chans[0][(i as i64 + lag) as usize] as f64)).sum();
                    (lag, v)
                })
                .fold((0, f64::MIN), |m, x| if x.1 > m.1 { x } else { m });
            let diff: f64 = (a..b).map(|i| ((out[0][i] - chans[0][i]) as f64).powi(2)).sum::<f64>().sqrt();
            let en: f64 = (a..b).map(|i| (chans[0][i] as f64).powi(2)).sum::<f64>().sqrt();
            eprintln!("  at {:.3} s (corrected): output lags input by {} samples; difference {:.3} of the input", k as f64 * w, -best.0, diff / en.max(1e-9));
        }
        for (a, b) in [(272.85, 272.95), (273.2, 273.3), (100.0, 100.1)] {
            let (a, b) = ((a * rate as f64) as usize, (b * rate as f64) as usize);
            let m = (a..b).map(|i| (out[0][i] - chans[0][i]).abs()).fold(0.0f32, f32::max);
            let pk = (a..b).map(|i| chans[0][i].abs()).fold(0.0f32, f32::max);
            eprintln!("  exact? {:.2}-{:.2} s: largest difference {m:.6} (input peak {pk:.4})", a as f64 / rate as f64, b as f64 / rate as f64);
        }
        eprintln!("  rate {rate} channels {} len {}", chans.len(), chans[0].len());
        if let Ok(p) = std::env::var("AF2_VOCAL_OUT") {
            let b = af2_core::AudioBuffer { rate, channels: af2_core::chans(out )};
            af2_io::write_wav(std::path::Path::new(&p), &b, af2_io::WavFormat::Float32).unwrap();
        }
    }
}
