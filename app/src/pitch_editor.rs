// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Edit Pitch: a clip's notes on a piano roll, to nudge up or down and to
//! even out. The clip's audio is analysed once (in the background); its
//! notes show as blobs at their pitch centres with the sung pitch drawn
//! through them. Dragging a note moves it (snapping to semitones unless
//! Alt is held); Flatten pulls the selected notes' wobble towards their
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

struct Drag {
    start_y: f32,
    /// Shifts at the start, per selected note.
    from: Vec<(usize, f32)>,
    delta: f32,
}

/// Opens the editor on `clip`.
pub fn open(st: &mut State, clip: ClipId) {
    st.pitch_editor.clip = Some(clip);
    st.pitch_editor.selected.clear();
    st.pitch_editor.drag = None;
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

    let mut open = true;
    let theme = st.theme.clone();
    egui::Window::new(format!("{} - {}", tr("Edit Pitch"), clip.name))
        .id(egui::Id::new("pitch-editor"))
        .open(&mut open)
        .default_size([900.0, 460.0])
        .resizable(true)
        .show(ctx, |ui| {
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
            body(ui, st, &d, &clip, &theme);
            st.pitch_editor.data = Some(d);
        });
    if !open {
        st.pitch_editor.clip = None;
        st.pitch_editor.drag = None;
    }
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
        let mut snap = !st.pitch_editor.free;
        if ui.checkbox(&mut snap, tr("Snap")).on_hover_text(tr("Moved notes land on semitones (hold Alt to move freely)")).changed() {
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
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let p = ui.painter_at(rect);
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
    if st.pitch_editor.view.is_some() || v != fitted() {
        st.pitch_editor.view = Some(v);
    }
    let (lo, hi) = (v.lo, v.hi);
    let px = roll.height() / (hi - lo);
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

    // Live drag shifts.
    let mut drag_shift: Vec<(usize, f32)> = Vec::new();
    if let Some(dr) = &st.pitch_editor.drag {
        let free = st.pitch_editor.free || ui.input(|i| i.modifiers.alt);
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
    let flat_of = |i: usize, list: &[PitchNote]| match (st.pitch_editor.flatten, targets.contains(&i)) {
        (Some(f), true) => f,
        _ => list[i].flatten,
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
        if pointer.is_some_and(|q| r.expand2(Vec2::new(0.0, 2.0)).contains(q)) {
            hit = Some(i);
        }
    }

    // Playhead.
    let pos = st.position();
    if pos >= clip.start && pos <= clip.start + clip.length {
        let x = roll.left() + ((pos - clip.start - v.t0) / (v.t1 - v.t0)) as f32 * roll.width();
        if x >= roll.left() && x <= roll.right() {
            p.vline(x, rect.y_range(), Stroke::new(1.0f32, c(theme.playhead)));
        }
    }

    // Mouse.
    let shift_key = ui.input(|i| i.modifiers.shift);
    if resp.double_clicked() {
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
    if resp.drag_started_by(egui::PointerButton::Primary) {
        if let Some(i) = hit {
            if !st.pitch_editor.selected.contains(&i) {
                st.pitch_editor.selected = vec![i];
            }
            st.pitch_editor.drag = Some(Drag {
                start_y: resp.interact_pointer_pos().map_or(0.0, |q| q.y),
                from: st.pitch_editor.selected.iter().map(|&k| (k, list[k].shift)).collect(),
                delta: 0.0,
            });
        }
    }
    if let (Some(dr), Some(q)) = (&mut st.pitch_editor.drag, resp.interact_pointer_pos()) {
        dr.delta = (dr.start_y - q.y) / px;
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

#[cfg(test)]
mod tests {
    use super::*;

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
