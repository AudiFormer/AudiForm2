// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Piano Roll for one MIDI clip.
//!
//! Tools: Draw (click empty space for a note one grid step long; keep the
//! button down to move it), Select (click a note to pick it, drag on empty
//! space to pick every note in a box) and Erase (click or sweep). In every
//! tool, drag a note's middle to move it and either end to stretch it that
//! way; Shift-click picks several and Shift-drag boxes, and moving or
//! stretching one picked note moves or stretches them all. Right-click a
//! note to delete it; hold the right button and drag to erase every note
//! it passes. Where notes land is the snap (the magnet's list, see
//! `piano_snap`); hold Alt while drawing or dragging to leave it. Notes sound
//! through the track's instrument as they are drawn, picked up and moved
//! to other pitches, and the keys play when clicked.
//!
//! Cut, Copy, Paste, Delete and Select All (their usual keys while the
//! pointer is over the roll, or the buttons) act on the picked notes;
//! Paste puts them at the playhead (or the last spot clicked when the
//! playhead is outside the clip). Tools sets, scales or randomizes
//! velocity, pan and pitch (cents), sets the channel and humanizes timing;
//! the lane under the roll shows velocity, pan, each note's tuning (see
//! `piano_tune`) or a controller. Quantize pulls
//! notes to a grid with strength and swing. Each acts on the picked notes,
//! or all of them when none are picked. Every gesture is one undo step.
//!
//! Getting around: wheel scrolls the keys, Shift+wheel scrolls time,
//! Ctrl+wheel zooms time, Alt+wheel (or the wheel over the keyboard)
//! makes the keys taller or shorter around the pointer, the middle button
//! pans. The bar at the right edge shows the keys in view: drag its middle
//! to scroll, either end to zoom, double-click to fit the clip's notes.

use egui::{
    pos2, vec2, Align2, Color32, FontId, PointerButton, Rect, RichText, Rounding, Sense, Stroke,
};

use crate::i18n::tr;
use crate::piano_snap::{Snap, SnapCtx};
use crate::piano_tune;
use crate::state::State;
use crate::theme::{c, ca};
use af2_core::midi::{note_name, MidiNote};
use af2_core::noteops as ops;
use af2_core::quantize::{Ends, Quantize};

const KEYS_W: f32 = 52.0;
/// The key column on a drum track, wide enough for the drums' names.
const DRUM_KEYS_W: f32 = 104.0;
/// The lane under the roll: its height to start with, and its limits.
pub const LANE_H: f32 = 110.0;
const LANE_MIN: f32 = 60.0;
/// The strip of lane tabs (Velocity | Pitch | Pan | Mod ...) along the
/// lane's top edge, part of the lane's height.
const TABS_H: f32 = 22.0;
const LANE_MAX: f32 = 600.0;
/// The bar between the roll and the lane, dragged to resize the lane.
const SPLIT_H: f32 = 7.0;
/// How far into a note its ends grab for stretching (at most a third of
/// the note, so its middle still moves it).
const EDGE_IN: f32 = 10.0;
/// How far past a note's ends they still grab for stretching.
const EDGE_OUT: f32 = 6.0;
/// The time ruler across the top of the roll: click or drag on it to move
/// the playhead.
const RULER_H: f32 = 18.0;
/// The transport bar along the bottom.
const TRANSPORT_H: f32 = 34.0;
/// The scroll and zoom bar over the ruler.
const TBAR_H: f32 = 12.0;

/// The bar over the ruler: the whole clip across it, its thumb the part in
/// view. Drag the thumb to scroll, its ends to zoom; a click elsewhere
/// jumps there; double-click shows the whole clip.
fn time_bar(
    ui: &mut egui::Ui,
    ps: &mut PianoState,
    bar: Rect,
    grid_w: f32,
    clip_len: f64,
    th: &crate::theme::Theme,
) {
    let resp = ui.interact(bar, ui.id().with("piano-time-bar"), Sense::click_and_drag());
    let visible = (grid_w / ps.zoom) as f64;
    let total = clip_len.max(ps.scroll_x + visible).max(1e-6);
    let w = bar.width().max(1.0) as f64;
    let x_of = |b: f64| bar.left() + (b / total * w) as f32;
    let b_of = |x: f32| ((x - bar.left()) as f64 / w * total).clamp(0.0, total);
    let (t0, t1) = (x_of(ps.scroll_x), x_of(ps.scroll_x + visible));
    let thumb = Rect::from_min_max(
        pos2(t0, bar.top() + 2.0),
        pos2(t1.max(t0 + 6.0), bar.bottom() - 2.0),
    );
    let set_span = |ps: &mut PianoState, a: f64, b: f64| {
        let len = (b - a).max(1e-3);
        ps.zoom = (grid_w / len as f32).clamp(20.0, 400.0);
        ps.scroll_x = a.max(0.0);
    };
    if resp.double_clicked() {
        set_span(ps, 0.0, clip_len.max(1e-3));
    } else if resp.drag_started() {
        if let Some(q) = ui.input(|i| i.pointer.press_origin()) {
            // 0 move, 1 the start, 2 the end.
            let grab = if (q.x - thumb.left()).abs() <= 5.0 {
                1
            } else if (q.x - thumb.right()).abs() <= 5.0 {
                2
            } else if thumb.contains(q) {
                0
            } else {
                // Outside it: the thumb jumps there first.
                ps.scroll_x = (b_of(q.x) - visible / 2.0).max(0.0);
                0
            };
            ps.tbar_grab = Some((grab, ps.scroll_x, ps.scroll_x + visible));
        }
    } else if resp.clicked() {
        if let Some(q) = resp.interact_pointer_pos() {
            if !thumb.contains(q) {
                ps.scroll_x = (b_of(q.x) - visible / 2.0).max(0.0);
            }
        }
    }
    if let (Some((grab, a0, b0)), true) = (ps.tbar_grab, resp.dragged()) {
        let dx = ui.input(
            |i| match (i.pointer.press_origin(), i.pointer.latest_pos()) {
                (Some(a), Some(b)) => b.x - a.x,
                _ => 0.0,
            },
        );
        let moved = dx as f64 / w * total;
        match grab {
            1 => set_span(ps, (a0 + moved).clamp(0.0, b0 - 0.25), b0),
            2 => set_span(ps, a0, (b0 + moved).max(a0 + 0.25)),
            _ => ps.scroll_x = (a0 + moved).max(0.0),
        }
    }
    if resp.drag_stopped() {
        ps.tbar_grab = None;
    }
    let hover = resp.hover_pos();
    let near_end = hover
        .is_some_and(|h| (h.x - thumb.left()).abs() <= 5.0 || (h.x - thumb.right()).abs() <= 5.0);
    if near_end || matches!(ps.tbar_grab, Some((1 | 2, _, _))) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    let p = ui.painter_at(bar);
    p.rect_filled(bar, Rounding::ZERO, c(th.panel));
    // Where the clip ends, when the view runs past it.
    let end = x_of(clip_len);
    if end < bar.right() {
        p.rect_filled(
            Rect::from_min_max(pos2(end, bar.top()), bar.max),
            Rounding::ZERO,
            Color32::from_black_alpha(90),
        );
    }
    let hot = resp.hovered() || resp.dragged();
    p.rect_filled(
        thumb,
        Rounding::same(3.0),
        ca(th.accent, if hot { 150 } else { 95 }),
    );
    for x in [thumb.left() + 2.0, thumb.right() - 2.0] {
        p.line_segment(
            [pos2(x, thumb.top() + 2.0), pos2(x, thumb.bottom() - 2.0)],
            Stroke::new(1.0_f32, c(th.text)),
        );
    }
}

/// What a key on the computer keyboard does in the Piano Roll.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Typed {
    /// A note, in semitones above C of the keyboard's octave.
    Note(i32),
    OctaveDown,
    OctaveUp,
}

/// The computer keyboard as a piano, laid out as in the well-known
/// pattern sequencers: the bottom letter row (Z to /, then ' for F) is one
/// octave and a bit, its sharps on the row above (S D, G H J, L ;); the top
/// row (Q to P, then [ and ]) the next, its sharps on the number row (2 3,
/// 5 6 7, 9 0, =). - sits over E to F, where there is no sharp. Page Down
/// and Page Up move both an octave.
pub fn typed_key(k: egui::Key) -> Option<Typed> {
    use egui::Key::*;
    let n = match k {
        Z => 0,
        S => 1,
        X => 2,
        D => 3,
        C => 4,
        V => 5,
        G => 6,
        B => 7,
        H => 8,
        N => 9,
        J => 10,
        M => 11,
        Comma => 12,
        L => 13,
        Period => 14,
        Semicolon => 15,
        Slash => 16,
        Q => 12,
        Num2 => 13,
        W => 14,
        Num3 => 15,
        E => 16,
        R => 17,
        Num5 => 18,
        T => 19,
        Num6 => 20,
        Y => 21,
        Num7 => 22,
        U => 23,
        I => 24,
        Num9 => 25,
        O => 26,
        Num0 => 27,
        P => 28,
        Quote => 17,
        OpenBracket => 29,
        Equals => 30,
        CloseBracket => 31,
        PageDown => return Some(Typed::OctaveDown),
        PageUp => return Some(Typed::OctaveUp),
        _ => return None,
    };
    Some(Typed::Note(n))
}

/// The MIDI note a typed key plays, with Z at C of `octave` (4: middle C).
pub(crate) fn typed_pitch(octave: i32, n: i32) -> u8 {
    (12 * (octave + 1) + n).clamp(0, 127) as u8
}

/// Plays (and, while recording into this clip, keeps) the notes typed on
/// the computer keyboard; lets them all go when the roll loses the keys.
fn play_typed(st: &mut State, ps: &mut PianoState, ti: usize, ci: usize) {
    use af2_core::midi_live::KeyEvent;
    let track = st.session.tracks[ti].id;
    let into = st.piano_rec_clip == Some(st.session.tracks[ti].midi[ci].id) && st.is_recording();
    let keys = std::mem::take(&mut st.piano_keys);
    if !(ps.focused && ps.typing_on) {
        for (_, pitch, heard) in std::mem::take(&mut ps.typed) {
            st.audition_off(heard, ps.channel);
            if into {
                st.midi_capture(
                    track,
                    KeyEvent::Off {
                        pitch,
                        channel: ps.channel,
                    },
                );
            }
        }
        return;
    }
    for (key, down) in keys {
        match typed_key(key) {
            Some(Typed::OctaveDown) if down => st.midi.kb_octave = (st.midi.kb_octave - 1).max(-1),
            Some(Typed::OctaveUp) if down => st.midi.kb_octave = (st.midi.kb_octave + 1).min(8),
            Some(Typed::Note(n)) => {
                if down {
                    if ps.typed.iter().any(|t| t.0 == key) {
                        continue;
                    }
                    let pitch = typed_pitch(st.midi.kb_octave, n);
                    // Heard at the clip's pitch, kept as played (playback
                    // transposes it the same way).
                    let shift = st.session.tracks[ti].midi[ci].pitch.round() as i32;
                    let heard = (pitch as i32 + shift).clamp(0, 127) as u8;
                    st.audition_on(ti, heard, ps.kb_velocity, 0.0, ps.channel);
                    ps.typed.push((key, pitch, heard));
                    if into {
                        st.midi_capture(
                            track,
                            KeyEvent::On {
                                pitch,
                                velocity: ps.kb_velocity as f32 / 127.0,
                                channel: ps.channel,
                            },
                        );
                    }
                } else if let Some(k) = ps.typed.iter().position(|t| t.0 == key) {
                    let (_, pitch, heard) = ps.typed.remove(k);
                    // Another key may still hold the same note.
                    if !ps.typed.iter().any(|t| t.2 == heard) {
                        st.audition_off(heard, ps.channel);
                    }
                    if into {
                        st.midi_capture(
                            track,
                            KeyEvent::Off {
                                pitch,
                                channel: ps.channel,
                            },
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

/// The Piano Roll's transport: the time, Stop, Play, Pause, back to the
/// clip's start, Record into the clip and Loop the clip, the metronome,
/// and the computer keyboard's octave and velocity.
fn transport_row(ui: &mut egui::Ui, st: &mut State, ps: &mut PianoState, ti: usize, ci: usize) {
    use crate::hud::{transport_button as tb, Icon};
    use crate::transport::PlayMode;
    let th = st.theme.clone();
    let clip = &st.session.tracks[ti].midi[ci];
    let (clip_id, clip_start, clip_len) = (clip.id, clip.start, clip.length);
    let tempo = st.session.tempo.clone();
    let span = (tempo.secs(clip_start), tempo.secs(clip_start + clip_len));
    // Scrolls sideways when the panel is too narrow for all of it.
    egui::ScrollArea::horizontal()
        .id_salt("piano-transport")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let rec = st.is_recording();
        let playing = st.transport_playing();
        let caption = if rec {
            "REC // TIME"
        } else if playing {
            "PLAY // TIME"
        } else if st.paused {
            "PAUSED // TIME"
        } else {
            "TIME"
        };
        let fx = st.fx.clone();
        let t = st.time_ctx().format(st.position());
        crate::hud::readout(ui, &t, caption, &th, &fx, st.meter);
        ui.add_sized(
            vec2(64.0, 26.0),
            egui::Label::new(RichText::new(tempo.format(st.position())).monospace().color(c(th.text_dim))),
        );
        ui.add_space(6.0);
        if tb(ui, Icon::Stop, "Stop (Space)", false, th.text, &th).clicked() {
            if rec {
                st.stop_recording();
            } else {
                st.stop();
            }
        }
        if tb(ui, Icon::Play, "Play (Space)", playing, th.accent, &th).clicked() && !playing {
            st.mode = crate::state::Mode::Multitrack;
            st.play();
        }
        if tb(ui, Icon::Pause, "Pause", st.paused, th.accent, &th).clicked() {
            st.toggle_pause();
        }
        if tb(ui, Icon::ToStart, "To the clip's start", false, th.text, &th).clicked() {
            st.mode = crate::state::Mode::Multitrack;
            st.jump_to(span.0);
        }
        let mine = rec && st.piano_rec_clip == Some(clip_id);
        if tb(
            ui,
            Icon::Record,
            "Record into this clip from the playhead: play the computer keyboard (or an armed MIDI keyboard); Stop puts the notes in",
            mine,
            th.accent_alt,
            &th,
        )
        .clicked()
        {
            if rec {
                st.stop_recording();
            } else {
                st.piano_record_start(clip_id);
            }
        }
        // What a take does to the notes already there.
        let mode = if st.piano_rec_replace { "Replace" } else { "Overdub" };
        if ui
            .button(mode)
            .on_hover_text(
                tr("Overdub: a take adds to the notes already in the clip. Replace: it clears the notes in the stretch recorded over. Click to switch."),
            )
            .clicked()
        {
            st.piano_rec_replace = !st.piano_rec_replace;
        }
        let looping = st.play_mode() == PlayMode::Loop
            && st
                .session_sel
                .is_some_and(|s| (s.0 - span.0).abs() < 1e-6 && (s.1 - span.1).abs() < 1e-6);
        if tb(ui, Icon::Loop, "Loop this clip", looping, th.accent, &th).clicked() {
            if looping {
                st.set_play_mode(PlayMode::Normal);
            } else {
                st.mode = crate::state::Mode::Multitrack;
                st.session_sel = Some(span);
                st.set_play_mode(PlayMode::Loop);
            }
        }
        let mut m = st.session.tempo.metronome;
        if ui
            .toggle_value(&mut m, tr("Click"))
            .on_hover_text(tr("The click, while playing and recording"))
            .changed()
        {
            st.session.tempo.metronome = m;
            st.live_metronome();
        }
        ui.separator();
        ui.toggle_value(&mut ps.typing_on, tr("Keys")).on_hover_text(tr(
            "Play notes on the computer keyboard while the Piano Roll has the keys (click in it first): \
             Z to / and ' is one octave (sharps on S D G H J L ;), Q to ] the next (sharps on the number row and =); \
             Page Down and Page Up change the octave",
        ));
        ui.add_enabled_ui(ps.typing_on, |ui| {
            ui.label(RichText::new(format!("C{}", st.midi.kb_octave)).monospace())
                .on_hover_text(tr("The octave the letter keys start at: Z plays this C (Page Down / Page Up)"));
            ui.add(egui::DragValue::new(&mut ps.kb_velocity).range(1..=127).prefix("Vel "))
                .on_hover_text(tr("How hard typed notes play"));
        });
        ui.separator();
        // The clip's pitch as three knobs: octaves, semitones and cents. It
        // is heard on playback, and keys played are heard at it too.
        clip_pitch_knobs(ui, st, ps, ti, ci, &th);
    }));
}
/// The Oct, Trans and Fine knobs: the clip's pitch (`MidiClip::pitch`) in
/// octaves, semitones and cents. The knobs keep their own positions (a
/// drag moves them a fraction at a time), taking the clip's pitch again
/// when something else changed it. Each gesture is one undo step.
fn clip_pitch_knobs(
    ui: &mut egui::Ui,
    st: &mut State,
    ps: &mut PianoState,
    ti: usize,
    ci: usize,
    th: &crate::theme::Theme,
) {
    use crate::track_views::dial;
    use af2_core::midi::MIDI_PITCH_MAX;
    let pitch = st.session.tracks[ti].midi[ci].pitch;
    let composed = |k: &[f32; 3]| compose_pitch(k);
    if (composed(&ps.pitch_knobs) - pitch).abs() > 1e-4 {
        ps.pitch_knobs = pitch_knobs_of(pitch);
    }
    let span = (MIDI_PITCH_MAX / 12.0).floor();
    let mut k = ps.pitch_knobs;
    // The octave: − and +, one undo step a click.
    let before_oct = k[0];
    if ui
        .small_button("\u{2212}")
        .on_hover_text(tr("This clip an octave down"))
        .clicked()
    {
        k[0] = (k[0].round() - 1.0).max(-span);
    }
    let oct = ui.label(RichText::new(format!("Oct {:+}", k[0].round() as i32)).monospace());
    let plus = ui
        .small_button("+")
        .on_hover_text(tr("This clip an octave up"));
    if plus.clicked() {
        k[0] = (k[0].round() + 1.0).min(span);
    }
    ps.oct_plus = plus.rect;
    let _ = oct;
    if k[0] != before_oct {
        ps.pitch_knobs = k;
        let before = st.session.clone();
        st.session.tracks[ti].midi[ci].pitch = composed(&k);
        if before != st.session {
            st.commit_session("Clip octave", before);
        }
    }
    let rs = [
        dial(
            ui,
            &mut k[1],
            -12.0..=12.0,
            0.0,
            |v| format!("Trans {:+}", v.round() as i32),
            th,
        )
        .on_hover_text(tr("Transposes this clip by semitones (double-click: none)")),
        dial(
            ui,
            &mut k[2],
            -50.0..=50.0,
            0.0,
            |v| format!("Fine {:+.0}c", v.round()),
            th,
        )
        .on_hover_text(tr("Fine-tunes this clip, in cents (double-click: none)")),
    ];
    ps.knob_rects = [rs[0].rect, rs[1].rect];
    if rs.iter().any(|r| r.drag_started()) {
        ps.pitch_before = Some(st.session.clone());
    }
    if rs.iter().any(|r| r.changed()) {
        ps.pitch_knobs = k;
        let before = st.session.clone();
        st.session.tracks[ti].midi[ci].pitch = composed(&k);
        // A double-click: its own step at once.
        if ps.pitch_before.is_none() && before != st.session {
            st.commit_session("Clip pitch", before);
        }
    }
    if rs.iter().any(|r| r.drag_stopped())
        || (ps.pitch_before.is_some() && !ui.input(|i| i.pointer.any_down()))
    {
        if let Some(b) = ps.pitch_before.take() {
            if b != st.session {
                st.commit_session("Clip pitch", b);
            }
        }
    }
}

/// A clip's pitch (semitones) from its knobs: octaves, semitones (Trans)
/// and cents (Fine), each knob in whole steps.
fn compose_pitch(k: &[f32; 3]) -> f32 {
    use af2_core::midi::MIDI_PITCH_MAX;
    (k[0].round() * 12.0 + k[1].round() + k[2].round() / 100.0)
        .clamp(-MIDI_PITCH_MAX, MIDI_PITCH_MAX)
}

/// The knobs showing a clip's pitch: whole octaves, the semitones left
/// over, and the cents to the nearest semitone.
fn pitch_knobs_of(pitch: f32) -> [f32; 3] {
    let whole = pitch.round();
    let oct = (whole / 12.0).trunc();
    [oct, whole - oct * 12.0, (pitch - whole) * 100.0]
}

/// Moves the picked notes' starts by `beats` (their ends held). A note
/// shorter than the shortest a drag leaves (an imported drum hit can be
/// none at all) is taken at that length first: right at the clip's start
/// it would otherwise leave no room to move in.
fn resize_starts(ns: &mut [MidiNote], orig: &[MidiNote], sel: &[usize], beats: f64) {
    let mut o = orig.to_vec();
    for &i in sel {
        if let Some(n) = o.get_mut(i) {
            n.length = n.length.max(ops::MIN_NOTE);
        }
    }
    ops::resize_start_from(ns, &o, sel, beats);
}

/// Key height limits, in pixels.
const ROW_MIN: f32 = 6.0;
const ROW_MAX: f32 = 32.0;
/// The keys' zoom bar at the roll's right edge.
const KBAR_W: f32 = 12.0;

/// The keys after `notches` of wheel over them (up: taller), keeping the
/// key `py` points below the roll's top in place: (top, row).
fn zoom_keys(top: f32, row: f32, py: f32, notches: f32) -> (f32, f32) {
    let key = top - py / row;
    let row2 = (row * 1.15f32.powf(notches)).clamp(ROW_MIN, ROW_MAX);
    ((key + py / row2).clamp(12.0, 127.0), row2)
}

/// The keys in view on a roll `h` points tall, as the zoom bar's thumb
/// shows them: (lowest, highest), on a scale of 0..128 keys.
fn keys_in_view(top: f32, row: f32, h: f32) -> (f32, f32) {
    (top + 1.0 - h / row, top + 1.0)
}

/// The keys showing `lo..hi` (or as near as the key height limits
/// allow), centred, on a roll `h` points tall: (top, row).
fn fit_keys(lo: f32, hi: f32, h: f32) -> (f32, f32) {
    let span = (hi - lo).clamp(h / ROW_MAX, h / ROW_MIN);
    let mid = (lo + hi) / 2.0;
    (
        (mid + span / 2.0 - 1.0).clamp(12.0, 127.0),
        (h / span).clamp(ROW_MIN, ROW_MAX),
    )
}

/// The Drums view's key height kept from showing more than its rows
/// (`n` of them on a roll `h` points tall), within the usual limits.
fn drum_row_h(row: f32, h: f32, n: usize) -> f32 {
    row.max((h / n.max(1) as f32).min(ROW_MAX))
}

/// Names track `ti`'s plug-in instrument's notes by key map `m`. One
/// undo step.
fn set_key_map(st: &mut State, ti: usize, m: crate::drum_roll::KeyMap) {
    let before = st.session.clone();
    let Some(slot) = st
        .session
        .tracks
        .get_mut(ti)
        .and_then(|t| t.instrument_plugin.as_mut())
    else {
        return;
    };
    let mut d = slot.plugin_data();
    d.key_map = Some(m.id().to_string());
    slot.data = Some(d.to_json());
    st.commit_session("Key Map", before);
}

/// The Drums view's top row pitch kept to its rows: never past the top
/// row, and never so low that space shows under the kick (the bottom).
fn drum_top(top: f32, row: f32, h: f32, r: &crate::drum_roll::DrumRows) -> f32 {
    let shown = (h / row.max(1e-3)).floor();
    let lo = (r.bottom() + shown - 1.0).min(r.top());
    top.clamp(lo, r.top())
}

/// Which part of the keys' zoom bar is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyGrab {
    /// The top end: the highest key follows, the lowest stays.
    Top,
    /// The bottom end: the lowest key follows, the highest stays.
    Bottom,
    /// The middle: scrolls.
    Body,
}

/// The keys after dragging the zoom bar's `grab` by `dk` keys (up is
/// positive), from a thumb of `lo0..hi0` keys on a roll `h` points tall:
/// (top, row).
fn drag_key_bar(grab: KeyGrab, lo0: f32, hi0: f32, dk: f32, h: f32) -> (f32, f32) {
    let span0 = (hi0 - lo0).max(1e-3);
    let fit = |span: f32| span.clamp(h / ROW_MAX, h / ROW_MIN);
    let (hi, span) = match grab {
        KeyGrab::Body => (hi0 + dk, span0),
        KeyGrab::Top => {
            let span = fit(hi0.min(128.0) + dk - lo0);
            (lo0 + span, span)
        }
        KeyGrab::Bottom => (hi0, fit(hi0 - (lo0 + dk))),
    };
    (
        (hi - 1.0).clamp(12.0, 127.0),
        (h / span).clamp(ROW_MIN, ROW_MAX),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Draw,
    Select,
    Erase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Velocity,
    Pan,
    /// Each note's tuning in cents.
    Pitch,
    /// A controller's moves (0..127, 128 aftertouch, 129 pitch bend).
    Control(u8),
}

/// A drawn controller value, kept to the controller's own steps: pedals
/// up or down, pitch bend 16384 steps, others 128.
pub(crate) fn shape_control(controller: u8, frac: f32) -> f32 {
    let f = frac.clamp(0.0, 1.0);
    if af2_core::midi::ControlEvent::is_switch(controller) {
        if f >= 0.5 {
            1.0
        } else {
            0.0
        }
    } else if controller == af2_core::midi::PITCH_BEND {
        (f * 16383.0).round() / 16383.0
    } else {
        (f * 127.0).round() / 127.0
    }
}

/// Draws a controller value at beat `b` over the span dragged since
/// `from`: moves in that span give way to the new one. A pedal move is
/// kept only where the value changes.
fn paint_control(
    controls: &mut Vec<af2_core::midi::ControlEvent>,
    controller: u8,
    channel: u8,
    from: f64,
    b: f64,
    value: f32,
) {
    // The span since the last move, not counting that move itself.
    let inside = |at: f64| {
        if b > from {
            at > from && at <= b
        } else if b < from {
            at >= b && at < from
        } else {
            at == b
        }
    };
    controls.retain(|e| !(e.controller == controller && e.channel == channel && inside(e.at)));
    let before = controls
        .iter()
        .filter(|e| e.controller == controller && e.channel == channel && e.at < b)
        .max_by(|x, y| x.at.total_cmp(&y.at))
        .map(|e| e.value);
    if af2_core::midi::ControlEvent::is_switch(controller) && before == Some(value) {
        return;
    }
    controls.push(af2_core::midi::ControlEvent {
        at: b.max(0.0),
        controller,
        value,
        channel,
    });
    controls.sort_by(|x, y| x.at.total_cmp(&y.at));
}

/// Edit commands routed from the keyboard while the pointer is on the roll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PianoCmd {
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    /// A copy of the picked notes right after them (Ctrl+D).
    Duplicate,
    /// The next or previous common snap value (Ctrl+G, Ctrl+Shift+G).
    SnapNext,
    SnapPrev,
}

/// Grid steps, as in Audiform's piano roll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grid {
    Bar,
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
    EighthTriplet,
    SixteenthTriplet,
    Off,
}

impl Grid {
    const ALL: [Grid; 8] = [
        Grid::Bar,
        Grid::Quarter,
        Grid::Eighth,
        Grid::Sixteenth,
        Grid::ThirtySecond,
        Grid::EighthTriplet,
        Grid::SixteenthTriplet,
        Grid::Off,
    ];
    fn label(self) -> &'static str {
        match self {
            Grid::Bar => "1 bar",
            Grid::Quarter => "1/4",
            Grid::Eighth => "1/8",
            Grid::Sixteenth => "1/16",
            Grid::ThirtySecond => "1/32",
            Grid::EighthTriplet => "1/8 triplet",
            Grid::SixteenthTriplet => "1/16 triplet",
            Grid::Off => "Off",
        }
    }
    /// The step in quarter notes (0 = off). "1 bar" is the bar where the
    /// clip starts.
    fn beats(self, bar_beats: f64) -> f64 {
        match self {
            Grid::Bar => bar_beats,
            Grid::Quarter => 1.0,
            Grid::Eighth => 0.5,
            Grid::Sixteenth => 0.25,
            Grid::ThirtySecond => 0.125,
            Grid::EighthTriplet => 1.0 / 3.0,
            Grid::SixteenthTriplet => 1.0 / 6.0,
            Grid::Off => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum NoteDrag {
    /// The picked notes, by the grabbed one.
    Move {
        grabbed: usize,
        grab_beats: f64,
        grab_pitch: i32,
    },
    ResizeEnd {
        grabbed: usize,
        grab_beats: f64,
    },
    ResizeStart {
        grabbed: usize,
        grab_beats: f64,
    },
    /// A box from (beats, pitch); notes picked before it stay picked.
    Box {
        b0: f64,
        p0: i32,
    },
    Erase,
    Lane,
    Pan,
    /// Tuning notes in the Pitch lane. Without Shift, the note nearest
    /// the pointer goes where it points; with Shift (`fine`), note
    /// `grabbed` (and the other picked notes, if it is picked) moves from
    /// where it was when Shift went down at height `y0`.
    Pitch {
        grabbed: Option<usize>,
        fine: bool,
        y0: f32,
    },
    /// Drawing a controller; where the last move went.
    Control {
        controller: u8,
        last: Option<f64>,
    },
}

pub struct PianoState {
    /// A note drawn on the press itself, held until the button comes up.
    press_new: bool,
    /// Where the time ruler was last drawn.
    ruler_r: Rect,
    /// The time bar's drag: what was grabbed (0 the thumb, 1 its start, 2
    /// its end) and the span in view when it began.
    tbar_grab: Option<(u8, f64, f64)>,
    tool: Tool,
    lane: Lane,
    /// Where notes land (the magnet's list); saved in Preferences as
    /// piano_snap.
    snap: Snap,
    snap_loaded: bool,
    /// What the snap resolves against, as last drawn.
    snap_cx: SnapCtx,
    /// Where the snap button and the lane were last drawn (for tests).
    snap_btn: Rect,
    lane_r: Rect,
    channel: u8,
    /// The roll last showed a drum track (and moved `channel` to 10 for
    /// it); leaving for a plain track puts channel 1 back.
    on_drums: bool,
    /// The lane's height in pixels (drag the bar above it); saved in
    /// Preferences as piano_lane_h.
    lane_h: f32,
    /// lane_h has been read from Preferences.
    lane_loaded: bool,
    /// The last click landed in the Piano Roll: its keys (Ctrl+C, X, V,
    /// D, A, Delete) act on the notes even with the pointer elsewhere.
    focused: bool,
    /// Pixels per beat.
    zoom: f32,
    /// Key height in pixels.
    row: f32,
    /// The keys' zoom bar being dragged: the part held, the thumb's keys
    /// (lowest, highest) and the pointer's height when it was pressed.
    key_grab: Option<(KeyGrab, f32, f32, f32)>,
    /// First beat shown.
    scroll_x: f64,
    /// Highest pitch shown at the top.
    top: f32,
    drag: Option<NoteDrag>,
    before: Option<af2_core::Session>,
    /// The notes when the gesture began.
    orig: Vec<MidiNote>,
    /// Picked notes, by index.
    sel: Vec<usize>,
    /// Picked before a Shift-box began.
    sel_base: Vec<usize>,
    box_now: Option<egui::Pos2>,
    clip: Option<af2_core::ClipId>,
    last_len: f64,
    clipboard: Vec<MidiNote>,
    /// The last spot clicked, in beats from the clip start.
    click_at: f64,
    /// The pitch sounding from a press (note or key).
    held: Option<u8>,
    /// The computer keyboard plays notes while the roll has the keys.
    typing_on: bool,
    /// The clip pitch knobs' own positions (octaves, semitones, cents).
    pitch_knobs: [f32; 3],
    /// The session as a knob drag began (its undo step).
    pitch_before: Option<af2_core::Session>,
    /// Where the Trans and Fine knobs and the octave's + were last drawn
    /// (for tests).
    knob_rects: [Rect; 2],
    oct_plus: Rect,
    /// The velocity typed notes play and record at.
    kb_velocity: u8,
    /// Keys down now: the note each plays (kept as played) and the pitch it
    /// is heard at (the clip's pitch on top).
    typed: Vec<(egui::Key, u8, u8)>,
    /// Its MIDI channel (multi-part instruments sound it with that part).
    held_ch: u8,
    /// A note added by a click sounds at least until this time (ui seconds).
    held_until: f64,
    show_tools: bool,
    show_quantize: bool,
    vel_set: u8,
    vel_scale: f64,
    vel_rand: f64,
    pan_set: f32,
    pan_rand: f32,
    /// The Tools row's note pitch (cents) and its randomize range.
    cents_set: f32,
    cents_rand: f32,
    stray_ms: f64,
    quant: Quantize,
    quant_grid: Grid,
    rng: ops::Rng,
    /// Keys or Drums, as picked for this clip (None: the track's default,
    /// Drums on a drum track).
    view: Option<crate::drum_roll::RollView>,
    /// The Drums view shows only the drums used and the core kit.
    drums_hide: bool,
    /// The Drums view has been fitted to the roll's height.
    drums_fit: bool,
    /// The Keys view's scroll and key height, kept while Drums shows.
    keys_at: Option<(f32, f32)>,
    /// Where the note grid was last drawn (for tests).
    grid_r: Rect,
}

impl Default for PianoState {
    fn default() -> Self {
        PianoState {
            press_new: false,
            ruler_r: Rect::NOTHING,
            tbar_grab: None,
            tool: Tool::Draw,
            lane: Lane::Velocity,
            snap: Snap::Step,
            snap_loaded: false,
            snap_cx: SnapCtx::default(),
            snap_btn: Rect::NOTHING,
            lane_r: Rect::NOTHING,
            channel: 0,
            on_drums: false,
            lane_h: LANE_H,
            lane_loaded: false,
            focused: false,
            zoom: 80.0,
            row: 12.0,
            key_grab: None,
            scroll_x: 0.0,
            top: 84.0,
            drag: None,
            before: None,
            orig: Vec::new(),
            sel: Vec::new(),
            sel_base: Vec::new(),
            box_now: None,
            clip: None,
            last_len: 0.25,
            clipboard: Vec::new(),
            click_at: 0.0,
            held: None,
            typing_on: true,
            pitch_knobs: [0.0; 3],
            pitch_before: None,
            knob_rects: [Rect::NOTHING; 2],
            oct_plus: Rect::NOTHING,
            kb_velocity: 100,
            typed: Vec::new(),
            held_ch: 0,
            held_until: 0.0,
            show_tools: false,
            show_quantize: false,
            vel_set: 100,
            vel_scale: 110.0,
            vel_rand: 10.0,
            pan_set: 0.0,
            pan_rand: 30.0,
            cents_set: 0.0,
            cents_rand: 10.0,
            stray_ms: 10.0,
            quant: Quantize::default(),
            quant_grid: Grid::Sixteenth,
            rng: ops::Rng::from_time(),
            view: None,
            drums_hide: false,
            drums_fit: false,
            keys_at: None,
            grid_r: Rect::NOTHING,
        }
    }
}

/// New notes on a drum track go on channel 10 (index 9), where General
/// MIDI keeps the drums: the roll picks it on arriving at one, and picks
/// channel 1 again on leaving for a plain track if it was still on 10.
/// A channel picked by hand while there stays until then.
fn drum_channel_follow(ps: &mut PianoState, drum_track: bool) {
    if drum_track && !ps.on_drums {
        ps.channel = 9;
    } else if !drum_track && ps.on_drums && ps.channel == 9 {
        ps.channel = 0;
    }
    ps.on_drums = drum_track;
}

/// Distinct colours for the 16 MIDI channels.
pub fn channel_color(ch: u8) -> Color32 {
    let h = (ch as f32 * 0.0625 + 0.52).fract();
    let rgb = egui::ecolor::Hsva::new(h, 0.65, 0.95, 1.0);
    Color32::from(rgb)
}

/// A note's colour in the roll: channel 1 has the track's own colour,
/// the others their channel's.
pub fn note_color(track: Color32, ch: u8) -> Color32 {
    if ch == 0 {
        track
    } else {
        channel_color(ch)
    }
}

/// The starts and ends of the notes not in `skip`, and the clip's own
/// ends: what Events snaps to.
fn note_edges(notes: &[MidiNote], skip: &[usize], clip_len: f64) -> Vec<f64> {
    let mut v = vec![0.0, clip_len];
    for (_, n) in notes.iter().enumerate().filter(|(i, _)| !skip.contains(i)) {
        v.push(n.start);
        v.push(n.start + n.length);
    }
    v
}

/// Picks snap value `s` and keeps it in Preferences.
fn set_snap(st: &mut State, ps: &mut PianoState, s: Snap) {
    ps.snap = s;
    ps.snap_loaded = true;
    if st.prefs.piano_snap != s {
        st.prefs.piano_snap = s;
        st.prefs.save();
    }
}

/// The magnet button: the snap now as a short label; click for the list.
fn snap_button(ui: &mut egui::Ui, st: &mut State, ps: &mut PianoState, th: &crate::theme::Theme) {
    let popup = ui.id().with("piano-snap-list");
    let open = ui.memory(|m| m.is_popup_open(popup));
    let label = ps.snap.short(&ps.snap_cx);
    let font = FontId::proportional(11.0);
    let w = ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
        .size()
        .x;
    let (r, resp) = ui.allocate_exact_size(vec2(w + 42.0, 20.0), Sense::click());
    ps.snap_btn = r;
    let vis = if open {
        ui.visuals().widgets.open
    } else {
        *ui.style().interact(&resp)
    };
    let p = ui.painter();
    p.rect(r, vis.rounding, vis.bg_fill, vis.bg_stroke);
    let on = ps.snap.step(&ps.snap_cx) > 0.0 || ps.snap == Snap::Events;
    let icon = Rect::from_min_size(r.min + vec2(2.0, 0.0), vec2(20.0, r.height()));
    crate::track_views::magnet(
        p,
        icon.shrink(1.0),
        if on { c(th.accent) } else { vis.text_color() },
    );
    p.text(
        pos2(icon.right() + 2.0, r.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        vis.text_color(),
    );
    p.text(
        r.right_center() - vec2(5.0, 0.0),
        Align2::RIGHT_CENTER,
        "\u{25BE}",
        FontId::proportional(10.0),
        vis.text_color(),
    );
    let resp = resp.on_hover_text(
        "Snap: where drawn, moved, stretched and pasted notes land. Hold Alt to place \
         freely. Ctrl+G steps through the common values (Ctrl+Shift+G back).",
    );
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    let mut picked = None;
    egui::popup_below_widget(
        ui,
        popup,
        &resp,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(220.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            for item in Snap::MENU {
                let Some(s) = item else {
                    ui.separator();
                    continue;
                };
                let hint = if s == Snap::Main {
                    if st.prefs.snap_ruler {
                        "Snapping on: the lines in view"
                    } else {
                        "Snapping off: none"
                    }
                } else {
                    s.hint()
                };
                let mut text = egui::text::LayoutJob::default();
                text.append(
                    s.label(),
                    0.0,
                    egui::TextFormat {
                        font_id: FontId::proportional(12.0),
                        color: ui.visuals().text_color(),
                        ..Default::default()
                    },
                );
                if !hint.is_empty() {
                    text.append(
                        &format!("   {hint}"),
                        0.0,
                        egui::TextFormat {
                            font_id: FontId::proportional(10.5),
                            color: if s.is_triplet() {
                                c(th.accent_alt)
                            } else {
                                c(th.text_dim)
                            },
                            ..Default::default()
                        },
                    );
                }
                if ui.selectable_label(ps.snap == s, text).clicked() {
                    picked = Some(s);
                }
            }
        },
    );
    if let Some(s) = picked {
        set_snap(st, ps, s);
    }
}

/// The note whose start is nearest beat `b`, within a few points at
/// `zoom` (points per beat): the one a lane stem there belongs to.
fn nearest_note(notes: &[MidiNote], b: f64, zoom: f32) -> Option<usize> {
    notes
        .iter()
        .enumerate()
        .filter(|(_, n)| (n.start - b).abs() < 6.0 / zoom as f64 + 0.02)
        .min_by(|a, c| (a.1.start - b).abs().total_cmp(&(c.1.start - b).abs()))
        .map(|(i, _)| i)
}

/// The notes a Velocity or Pan lane drag at beat `b` sets: the stem
/// nearest `b` (within a few points at `zoom`, points per beat) and every
/// note stacked with it (starting at the same time, as a chord does).
/// With notes picked (`sel`), only picked notes are looked at, so the
/// others in a stack keep their values.
fn lane_stack(notes: &[MidiNote], sel: &[usize], b: f64, zoom: f32) -> Vec<usize> {
    let zoom = zoom.max(1e-3) as f64;
    let ok = |i: usize| sel.is_empty() || sel.contains(&i);
    let Some(at) = notes
        .iter()
        .enumerate()
        .filter(|&(i, n)| ok(i) && (n.start - b).abs() < 6.0 / zoom + 0.02)
        .min_by(|a, c| (a.1.start - b).abs().total_cmp(&(c.1.start - b).abs()))
        .map(|(_, n)| n.start)
    else {
        return Vec::new();
    };
    // Starts within a point of each other draw as one stem.
    let tol = (1.0 / zoom).max(1e-6);
    (0..notes.len())
        .filter(|&i| ok(i) && (notes[i].start - at).abs() <= tol)
        .collect()
}

/// What the lane under the roll is called in its picker and title.
fn lane_name(lane: Lane) -> String {
    match lane {
        Lane::Velocity => "Velocity".to_string(),
        Lane::Pan => "Pan".to_string(),
        Lane::Pitch => "Pitch (cents)".to_string(),
        Lane::Control(c) => af2_core::midi::ControlEvent::name(c),
    }
}

/// The lanes the picker offers: the notes' own values first (Velocity,
/// Pitch, Pan), then the controllers, the clip's `used` ones included.
fn lane_choices(used: &[u8]) -> (Vec<Lane>, Vec<Lane>) {
    let mut ctl: Vec<u8> = af2_core::midi::LANE_CONTROLLERS.to_vec();
    for c in used {
        if !ctl.contains(c) {
            ctl.push(*c);
        }
    }
    (
        vec![Lane::Velocity, Lane::Pitch, Lane::Pan],
        ctl.into_iter().map(Lane::Control).collect(),
    )
}

/// Controllers with a tab of their own over the lane (the rest are under
/// More): mod wheel, sustain pedal, expression and pitch bend.
const TAB_CONTROLLERS: [u8; 4] = [1, 64, 11, af2_core::midi::PITCH_BEND];

/// The lanes with a tab along the lane's top edge, in order: the notes'
/// own values, the common controllers, those the clip `used`, and the
/// `shown` lane if none of those (picked from More).
fn tab_lanes(used: &[u8], shown: Lane) -> Vec<Lane> {
    let mut v = vec![Lane::Velocity, Lane::Pitch, Lane::Pan];
    for &c in TAB_CONTROLLERS.iter().chain(used) {
        if !v.contains(&Lane::Control(c)) {
            v.push(Lane::Control(c));
        }
    }
    if !v.contains(&shown) {
        v.push(shown);
    }
    v
}

/// A lane's tab label: short, the full name in its tooltip.
fn tab_name(lane: Lane) -> String {
    match lane {
        Lane::Pitch => "Pitch".into(),
        Lane::Control(1) => "Mod".into(),
        Lane::Control(64) => "Sustain".into(),
        Lane::Control(c) if c == af2_core::midi::PITCH_BEND => "Bend".into(),
        l => lane_name(l),
    }
}

/// `a` moved `t` (0..1) of the way to `b`.
fn mix(a: crate::theme::Rgb, b: crate::theme::Rgb, t: f32) -> crate::theme::Rgb {
    let t = t.clamp(0.0, 1.0);
    [0, 1, 2].map(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8)
}

/// The colour the Drums view's bands and lines are tinted toward: the
/// theme's text, or its background when that stands out more from the
/// roll (so bands show on light and dark themes alike).
fn drum_ink(th: &crate::theme::Theme) -> crate::theme::Rgb {
    let lum =
        |x: crate::theme::Rgb| 0.299 * x[0] as f32 + 0.587 * x[1] as f32 + 0.114 * x[2] as f32;
    let bg = lum(th.wave_background);
    if (lum(th.text) - bg).abs() >= (lum(th.background) - bg).abs() {
        th.text
    } else {
        th.background
    }
}

/// Whichever of the theme's text and background colours reads better on
/// `fill` (a picked tab's accent, a drum name's row).
fn ink_on(th: &crate::theme::Theme, fill: crate::theme::Rgb) -> Color32 {
    let lum =
        |x: crate::theme::Rgb| 0.299 * x[0] as f32 + 0.587 * x[1] as f32 + 0.114 * x[2] as f32;
    let f = lum(fill);
    if (lum(th.text) - f).abs() >= (lum(th.background) - f).abs() {
        c(th.text)
    } else {
        c(th.background)
    }
}

/// The tab strip along the lane's top edge, `tabs_r` (the lane's label
/// column included): a tab per common lane, the shown one filled in the
/// accent colour, and More for every other controller.
fn lane_tabs(
    ui: &mut egui::Ui,
    ps: &mut PianoState,
    used: &[u8],
    tabs_r: Rect,
    lane_left: f32,
    th: &crate::theme::Theme,
) {
    // Between the tabs is no part of the roll.
    ui.interact(tabs_r, ui.id().with("piano-lane-tabs"), Sense::click());
    let p = ui.painter().clone();
    p.rect_filled(tabs_r, Rounding::ZERO, c(th.panel));
    p.line_segment(
        [tabs_r.left_bottom(), tabs_r.right_bottom()],
        Stroke::new(1.0_f32, c(th.border)),
    );
    p.text(
        pos2(tabs_r.left() + 6.0, tabs_r.center().y),
        Align2::LEFT_CENTER,
        "LANE",
        FontId::proportional(10.0),
        c(th.text_dim),
    );
    let font = FontId::proportional(11.5);
    let round = (th.rounding * 0.7).clamp(0.0, 5.0);
    let rounding = Rounding {
        nw: round,
        ne: round,
        sw: 0.0,
        se: 0.0,
    };
    let width = |label: &str| {
        p.layout_no_wrap(label.to_string(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
            + 16.0
    };
    let tab = |ui: &mut egui::Ui, id: egui::Id, x: f32, label: &str, on: bool| {
        let r = Rect::from_min_size(
            pos2(x, tabs_r.top() + 3.0),
            vec2(width(label), tabs_r.height() - 3.0),
        );
        let resp = ui.interact(r, id, Sense::click());
        let (fill, ink, edge) = if on {
            (c(th.accent), ink_on(th, th.accent), c(th.accent))
        } else if resp.hovered() {
            (
                crate::theme::lerp(th.panel_raised, th.accent, 0.25),
                c(th.text),
                c(th.accent),
            )
        } else {
            (c(th.panel_raised), c(th.text), c(th.border))
        };
        p.rect_filled(r, rounding, fill);
        p.rect_stroke(r, rounding, Stroke::new(1.0_f32, edge));
        p.text(r.center(), Align2::CENTER_CENTER, label, font.clone(), ink);
        resp
    };
    let more_w = 80.0;
    let mut x = lane_left;
    let mut shown_tab = false;
    for (k, l) in tab_lanes(used, ps.lane).into_iter().enumerate() {
        let name = tab_name(l);
        let w = width(&name);
        // Out of room: the rest are under More.
        if x + w > tabs_r.right() - more_w {
            break;
        }
        let on = ps.lane == l;
        shown_tab |= on;
        let tip = match l {
            Lane::Velocity => "Velocity: how hard each note plays. Drag a stem: a chord's notes move together (only the picked ones when notes are picked)".to_string(),
            Lane::Pitch => "Pitch (cents): each note's tuning. Drag a stem (Shift fine, Ctrl semitones, Alt quarter tones), double-click it for none".to_string(),
            Lane::Pan => "Pan: each note's place left to right. Drag a stem".to_string(),
            Lane::Control(_) => format!("{}: click the lane to add a move, drag one, right-click to remove it", lane_name(l)),
        };
        if tab(ui, ui.id().with(("piano-lane-tab", k)), x, &name, on)
            .on_hover_text(tip)
            .clicked()
        {
            ps.lane = l;
        }
        x += w + 2.0;
    }
    // More: every lane, the shown one's name on it when it has no tab.
    let label = if shown_tab {
        "More \u{25BE}".to_string()
    } else {
        format!("{} \u{25BE}", tab_name(ps.lane))
    };
    let more = tab(
        ui,
        ui.id().with("piano-lane-more"),
        x + 4.0,
        &label,
        !shown_tab,
    )
    .on_hover_text(tr("Every lane: the notes' values and all controllers"));
    let pid = ui.id().with("piano-lane-more-pop");
    if more.clicked() {
        ui.memory_mut(|m| m.toggle_popup(pid));
    }
    egui::popup_below_widget(
        ui,
        pid,
        &more,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(150.0);
            lane_list(ui, ps, used);
        },
    );
}

/// The lanes to pick from, each note's values first, then controllers.
fn lane_list(ui: &mut egui::Ui, ps: &mut PianoState, used: &[u8]) {
    let (notes, ctls) = lane_choices(used);
    ui.label(RichText::new(tr("Each note")).small().weak());
    for l in notes {
        let tip = match l {
            Lane::Velocity => {
                "How hard each note plays. Drag a stem: a chord's notes move together \
                 (only the picked ones when notes are picked)"
            }
            Lane::Pitch => {
                "Each note's tuning in cents: drag a stem (Shift fine, Ctrl semitones, \
                 Alt quarter tones), double-click it for none"
            }
            _ => "Each note's place left to right: drag a stem",
        };
        ui.selectable_value(&mut ps.lane, l, lane_name(l))
            .on_hover_text(tip);
    }
    ui.separator();
    ui.label(RichText::new(tr("Controllers")).small().weak());
    for l in ctls {
        // A dot marks a controller the clip already uses.
        let mark = match l {
            Lane::Control(c) if used.contains(&c) => " \u{2022}",
            _ => "",
        };
        ui.selectable_value(&mut ps.lane, l, format!("{}{mark}", lane_name(l)));
    }
}

/// The roll's Edit menu: what it picks, if anything.
fn edit_menu(ui: &mut egui::Ui, ps: &PianoState) -> Option<PianoCmd> {
    let picked = !ps.sel.is_empty();
    let mut out = None;
    ui.menu_button(tr("Edit ▾"), |ui| {
        ui.set_min_width(200.0);
        let mut item = |ui: &mut egui::Ui, on: bool, label: &str, keys: &str, cmd: PianoCmd| {
            if ui
                .add_enabled(on, egui::Button::new(label).shortcut_text(keys))
                .clicked()
            {
                out = Some(cmd);
                ui.close_menu();
            }
        };
        item(ui, picked, "Cut", "Ctrl+X", PianoCmd::Cut);
        item(ui, picked, "Copy", "Ctrl+C", PianoCmd::Copy);
        item(
            ui,
            !ps.clipboard.is_empty(),
            "Paste at Playhead",
            "Ctrl+V",
            PianoCmd::Paste,
        );
        item(ui, picked, "Duplicate", "Ctrl+D", PianoCmd::Duplicate);
        item(ui, picked, "Delete", "Del", PianoCmd::Delete);
        ui.separator();
        item(ui, true, "Select All Notes", "Ctrl+A", PianoCmd::SelectAll);
        ui.separator();
        item(ui, true, "Next Snap Value", "Ctrl+G", PianoCmd::SnapNext);
        item(
            ui,
            true,
            "Previous Snap Value",
            "Ctrl+Shift+G",
            PianoCmd::SnapPrev,
        );
    })
    .response
    .on_hover_text(tr(
        "Cut, copy, paste, duplicate and delete notes; step the snap value",
    ));
    out
}

/// Grabbing note `i` to drag it: a picked note drags every picked note
/// with it; an unpicked one is picked first (alone, or with Shift added
/// to the others).
fn pick_for_drag(sel: &mut Vec<usize>, i: usize, shift: bool) {
    if !sel.contains(&i) {
        if !shift {
            sel.clear();
        }
        sel.push(i);
    }
}

/// Where Duplicate puts the copy: after the picked notes (earliest start
/// `first`, latest end `last_end`), a whole number of grid steps on.
fn duplicate_at(first: f64, last_end: f64, step: f64) -> f64 {
    let span = (last_end - first).max(1e-9);
    if step > 1e-9 {
        first + (span / step - 1e-6).ceil().max(1.0) * step
    } else {
        first + span
    }
}

/// The lane's height: what was asked for, between LANE_MIN and LANE_MAX,
/// leaving the roll above at least 80 points of a `total`-point panel.
pub fn lane_height(want: f32, total: f32) -> f32 {
    let want = if want.is_finite() { want } else { LANE_H };
    let room = (total - SPLIT_H - 80.0).min(LANE_MAX).max(LANE_MIN);
    want.clamp(LANE_MIN, room)
}

/// Whether a point inside note `r` grabs its start or its end: up to
/// EDGE_IN in from each, at most a third of the note so its middle still
/// moves it; a short note's start is grabbed from just outside it instead.
fn grab_ends(r: Rect, q: egui::Pos2) -> (bool, bool) {
    let zone = (r.width() / 3.0).min(EDGE_IN);
    let left = r.width() > 12.0 && q.x - r.left() < zone;
    let right = !left && r.right() - q.x < zone.max(4.0);
    (left, right)
}

fn is_black(p: u8) -> bool {
    matches!(p % 12, 1 | 3 | 6 | 8 | 10)
}

fn grid_combo(ui: &mut egui::Ui, id: &str, g: &mut Grid) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(g.label())
        .width(84.0)
        .show_ui(ui, |ui| {
            for x in Grid::ALL {
                ui.selectable_value(g, x, x.label());
            }
        });
}

/// A channel swatch: channel `ch`'s colour with its number on it.
fn channel_swatch(p: &egui::Painter, r: Rect, track: Color32, ch: u8, strong: bool) {
    p.rect_filled(r, Rounding::same(3.0), note_color(track, ch));
    p.rect_stroke(
        r,
        Rounding::same(3.0),
        Stroke::new(1.0_f32, Color32::from_black_alpha(110)),
    );
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        format!("{}", ch + 1),
        FontId::proportional(9.5),
        Color32::from_black_alpha(if strong { 240 } else { 190 }),
    );
}

/// The id of the channel picker's list.
fn channel_popup_id(ui: &egui::Ui) -> egui::Id {
    ui.id().with("piano-channel-list")
}

/// The channel picker: closed, it shows the channel's colour and number;
/// open, it lists all 16 with their colours. Returns a channel picked.
fn channel_picker(
    ui: &mut egui::Ui,
    track: Color32,
    current: u8,
    th: &crate::theme::Theme,
) -> Option<u8> {
    let popup = channel_popup_id(ui);
    let open = ui.memory(|m| m.is_popup_open(popup));
    let (r, resp) = ui.allocate_exact_size(vec2(74.0, 20.0), Sense::click());
    let vis = if open {
        ui.visuals().widgets.open
    } else {
        *ui.style().interact(&resp)
    };
    let p = ui.painter();
    p.rect(r, vis.rounding, vis.bg_fill, vis.bg_stroke);
    let sw = Rect::from_min_size(r.min + vec2(3.0, 2.0), vec2(22.0, r.height() - 4.0));
    channel_swatch(p, sw, track, current, true);
    p.text(
        pos2(sw.right() + 5.0, r.center().y),
        Align2::LEFT_CENTER,
        format!("Ch {}", current + 1),
        FontId::proportional(11.0),
        vis.text_color(),
    );
    p.text(
        r.right_center() - vec2(5.0, 0.0),
        Align2::RIGHT_CENTER,
        "\u{25BE}",
        FontId::proportional(10.0),
        vis.text_color(),
    );
    let resp =
        resp.on_hover_text(format!(
        "Channel {}{}: new notes go here; with notes picked, picking another moves them there. \
         Multi-part instruments play each channel with its own sound.",
        current + 1,
        if current == 0 { " (the track colour)" } else { "" }
    ));
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    let mut picked = None;
    egui::popup_below_widget(
        ui,
        popup,
        &resp,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(170.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            for ch in 0..16u8 {
                let (row, rr) = ui.allocate_exact_size(vec2(170.0, 20.0), Sense::click());
                let on = ch == current;
                let p = ui.painter();
                if rr.hovered() || on {
                    p.rect_filled(
                        row,
                        Rounding::same(3.0),
                        if rr.hovered() {
                            ca(th.accent, 70)
                        } else {
                            ca(th.accent, 35)
                        },
                    );
                }
                let sw = Rect::from_min_size(row.min + vec2(3.0, 2.0), vec2(22.0, 16.0));
                channel_swatch(p, sw, track, ch, on);
                p.text(
                    pos2(sw.right() + 6.0, row.center().y),
                    Align2::LEFT_CENTER,
                    if ch == 0 {
                        "Channel 1 (track colour)".to_string()
                    } else {
                        format!("Channel {}", ch + 1)
                    },
                    FontId::proportional(11.0),
                    c(th.text),
                );
                if rr.clicked() {
                    picked = Some(ch);
                }
            }
        },
    );
    picked
}

/// Applies an edit to the picked notes (or all) as one undo step.
fn apply(
    st: &mut State,
    ti: usize,
    ci: usize,
    sel: &[usize],
    label: &str,
    f: impl FnOnce(&mut Vec<MidiNote>, &[usize]),
) {
    let before = st.session.clone();
    let notes = &mut st.session.tracks[ti].midi[ci].notes;
    let idx = ops::targets(notes.len(), sel);
    f(notes, &idx);
    if before != st.session {
        st.commit_session(label, before);
    }
}

pub fn panel(ui: &mut egui::Ui, st: &mut State, ps: &mut PianoState) {
    let th = st.theme.clone();
    let Some((ti, ci)) = st.piano_clip.and_then(|id| st.session.find_midi(id)) else {
        ui.add_space(8.0);
        ui.label(RichText::new(tr("No MIDI clip open.")).strong());
        ui.label(RichText::new(tr("Double-click a MIDI clip in the Multitrack editor, or double-click an empty spot on a MIDI track to make one.")).color(c(th.text_dim)));
        if ui
            .button(tr("➕ New MIDI Track with a 4-bar Clip"))
            .clicked()
        {
            let t = st.add_track_kind(af2_core::TrackKind::Midi);
            new_clip(st, t, 0.0);
        }
        return;
    };
    if ps.clip != st.piano_clip {
        ps.clip = st.piano_clip;
        st.audition_all_off();
        ps.held = None;
        ps.typed.clear();
        ps.sel.clear();
        ps.drag = None;
        ps.click_at = 0.0;
        if let Some((top, row)) = ps.keys_at.take() {
            (ps.top, ps.row) = (top, row);
        }
        ps.view = None;
        ps.drums_fit = false;
    }
    let n_notes = st.session.tracks[ti].midi[ci].notes.len();
    ps.sel.retain(|&i| i < n_notes);
    let clip_start = st.session.tracks[ti].midi[ci].start;
    let clip_len = st.session.tracks[ti].midi[ci].length;
    let tempo = st.session.tempo.clone();
    let bar_beats = tempo.seg_at_beat(clip_start).bar_beats();
    if !ps.snap_loaded {
        ps.snap_loaded = true;
        ps.snap = st.prefs.piano_snap;
    }
    ps.snap_cx = SnapCtx {
        zoom: ps.zoom,
        beat: tempo.seg_at_beat(clip_start).unit_beats(),
        bar: bar_beats,
        main_on: st.prefs.snap_ruler,
    };
    // The playhead, in beats from the clip start.
    let play_at = tempo.beats(st.position()) - clip_start;

    // Keyboard commands routed here.
    if let Some(cmd) = st.piano_cmd.take() {
        run_cmd(st, ps, ti, ci, cmd, play_at);
    }

    // Toolbar: two rows of labelled groups. The first edits (tool, grid,
    // clipboard, the Tools and Quantize rows, zoom); the second says what
    // new notes get and what the lane under the roll shows.
    let tc = st.session.tracks[ti].color;
    let track_col = Color32::from_rgb(tc[0], tc[1], tc[2]);
    let caption = |ui: &mut egui::Ui, text: &str| {
        ui.label(RichText::new(text).small().color(c(th.text_dim)));
    };
    ui.spacing_mut().item_spacing.x = 6.0;
    let drum_track = st.session.tracks[ti].is_drums();
    drum_channel_follow(ps, drum_track);
    let view = crate::drum_roll::view_for(&st.session.tracks[ti], ps.view);
    let can_switch = crate::drum_roll::can_switch(&st.session.tracks[ti]);
    let key_map = crate::drum_roll::KeyMap::for_track(&st.session.tracks[ti]);
    let mut map_to = key_map;
    let mut view_to = view;
    ui.horizontal(|ui| {
        let name = st.session.tracks[ti].midi[ci].name.clone();
        ui.label(
            RichText::new(format!("{} • {}", st.session.tracks[ti].name, name))
                .strong()
                .color(c(th.accent)),
        );
        ui.separator();
        // A drum track's clip (or any plug-in's or SoundFont's, which may
        // be drums) shows as piano keys or as named drum rows.
        if can_switch {
            use crate::drum_roll::RollView;
            caption(ui, "VIEW");
            ui.selectable_value(&mut view_to, RollView::Keys, tr("Keys"))
                .on_hover_text(tr("Piano keys, labelled with the drums they play on a drum track"));
            ui.selectable_value(&mut view_to, RollView::Drums, tr("Drums"))
                .on_hover_text(tr("The kit's drums as named rows; notes drawn as hits"));
            if view == RollView::Drums {
                ui.checkbox(&mut ps.drums_hide, tr("Hide unused"))
                    .on_hover_text(tr("Show only the drums this clip uses, and the core kit"));
            }
            // Which drum each key plays, for a plug-in instrument.
            let plugin = st.session.tracks[ti].instrument_plugin.is_some();
            if plugin && (drum_track || view == RollView::Drums) {
                egui::ComboBox::from_id_salt("piano-key-map")
                    .selected_text(format!("Key map: {}", key_map.title()))
                    .show_ui(ui, |ui| {
                        for m in crate::drum_roll::KeyMap::ALL {
                            ui.selectable_value(&mut map_to, m, m.title());
                        }
                    })
                    .response
                    .on_hover_text(
                        tr("How the drums are named: General MIDI, or Addictive Drums 2's own                          default map (picked for it by its name; AD2 can be set to GM                          itself). Keys off the map show their note names"),
                    );
            }
            ui.separator();
        }
        caption(ui, "TOOL");
        ui.selectable_value(&mut ps.tool, Tool::Draw, tr("✏ Draw"))
            .on_hover_text(tr("Click empty space to add a note; keep the button down to move it"));
        ui.selectable_value(&mut ps.tool, Tool::Select, tr("⬚ Select"))
            .on_hover_text(
                tr("Click a note to pick it; drag on empty space to pick every note in a box"),
            );
        ui.selectable_value(&mut ps.tool, Tool::Erase, tr("⌫ Erase"))
            .on_hover_text(tr("Click or drag over notes to remove them"));
        ui.separator();
        caption(ui, "SNAP");
        snap_button(ui, st, ps, &th);
        ui.separator();
        // The roll's commands, grouped: Edit (clipboard and picking),
        // Note Values (velocity, pan, pitch, channel) and Timing
        // (quantize, humanize); the lane under the roll is picked on the
        // second row.
        if let Some(cmd) = edit_menu(ui, ps) {
            run_cmd(st, ps, ti, ci, cmd, play_at);
        }
        ui.toggle_value(&mut ps.show_tools, "Note Values ▾").on_hover_text(
            "Set, scale or randomize velocity, pan and pitch (cents), or move notes to the \
             channel picked: on the picked notes, or all when none are picked",
        );
        ui.toggle_value(&mut ps.show_quantize, "Timing ▾").on_hover_text(
            "Quantize (to a grid, with strength and swing) and Humanize: on the picked notes, \
             or all when none are picked",
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("+").on_hover_text(tr("Taller keys")).clicked() {
                ps.row = (ps.row + 2.0).min(32.0);
            }
            if ui.small_button("−").on_hover_text(tr("Shorter keys")).clicked() {
                ps.row = (ps.row - 2.0).max(6.0);
            }
            caption(ui, "KEYS");
            ui.add_space(6.0);
            ui.add(
                crate::widgets::Slider::new(&mut ps.zoom, 20.0..=400.0)
                    .logarithmic(true)
                    .show_value(false),
            )
            .on_hover_text(tr("Time zoom (Ctrl+wheel)"));
            caption(ui, "ZOOM");
        });
    });
    if view_to != view {
        ps.view = Some(view_to);
    }
    if map_to != key_map {
        set_key_map(st, ti, map_to);
        // Another map has other rows: fitted again.
        if view_to == crate::drum_roll::RollView::Drums {
            ps.drums_fit = false;
        }
    }
    let key_map = map_to;
    let view = view_to;
    // Back to Keys (picked, or the track no longer drums): its own scroll
    // and key height again.
    if view == crate::drum_roll::RollView::Keys && ps.drums_fit {
        if let Some((top, row)) = ps.keys_at.take() {
            (ps.top, ps.row) = (top, row);
        }
        ps.drums_fit = false;
    }
    // The Drums view's rows (None in the Keys view).
    // Room for the drums' names on a drum track.
    let drums_shown = drum_track || view == crate::drum_roll::RollView::Drums;
    let keys_w = match (drums_shown, key_map) {
        (false, _) => KEYS_W,
        // AD2's names are long ("HiHat Closed 1 Shaft").
        (true, crate::drum_roll::KeyMap::Ad2) => DRUM_KEYS_W + 24.0,
        (true, _) => DRUM_KEYS_W,
    };
    let rows = (view == crate::drum_roll::RollView::Drums).then(|| {
        crate::drum_roll::DrumRows::with_map(
            key_map,
            &st.session.tracks[ti].midi[ci].notes,
            ps.drums_hide,
        )
    });
    ui.horizontal(|ui| {
        caption(ui, "CHANNEL");
        // A dropdown of the 16 MIDI channels, each in its notes' colour.
        // Picking one sets where new notes go, and moves the picked notes
        // there: instruments with several parts play each channel with
        // its own.
        if let Some(ch) = channel_picker(ui, track_col, ps.channel, &th) {
            ps.channel = ch;
            if !ps.sel.is_empty() {
                let sel = ps.sel.clone();
                apply(st, ti, ci, &sel, "Set channel", |ns, idx| {
                    ops::set_channel(ns, idx, ch)
                });
            }
        }
    });
    if ps.show_tools {
        tools_row(ui, st, ps, ti, ci);
    }
    if ps.show_quantize {
        quantize_row(ui, st, ps, ti, ci, bar_beats);
    }

    // A click anywhere in the Piano Roll gives it the keys; one elsewhere
    // takes them away.
    if let Some(q) = ui.input(|i| {
        if i.pointer.any_pressed() {
            i.pointer.press_origin()
        } else {
            None
        }
    }) {
        let here = ui.max_rect().contains(q) && ui.clip_rect().contains(q);
        // A click in a floating window (the instrument's settings, an
        // effect) leaves the keys with the roll, so they still play it.
        let on_window = ui
            .ctx()
            .layer_id_at(q)
            .is_some_and(|l| l.order == egui::Order::Middle && l != ui.layer_id());
        if here {
            ps.focused = true;
        } else if !on_window {
            ps.focused = false;
        }
    }
    if ps.focused {
        st.piano_hover = true;
    }
    if ps.focused && ps.typing_on {
        st.piano_typing = true;
    }
    play_typed(st, ps, ti, ci);
    // The transport along the bottom, as under the Editor.
    let avail = ui.available_rect_before_wrap();
    // (A panel squeezed shorter than the transport gives the roll no room,
    // never less than none.)
    let bar_r = Rect::from_min_max(
        pos2(
            avail.left(),
            (avail.bottom() - TRANSPORT_H).max(avail.top()),
        ),
        avail.max,
    );
    let full = Rect::from_min_max(
        avail.min,
        pos2(avail.right().max(avail.left()), bar_r.top()),
    );
    let (rect, resp) = ui.allocate_exact_size(full.size(), Sense::click_and_drag());
    ui.allocate_new_ui(
        egui::UiBuilder::new().max_rect(bar_r.shrink2(vec2(2.0, 3.0))),
        |ui| {
            transport_row(ui, st, ps, ti, ci);
        },
    );
    if resp.hovered() || resp.dragged() {
        st.piano_hover = true;
    }
    let row_h = ps.row;
    if !ps.lane_loaded {
        ps.lane_loaded = true;
        ps.lane_h = st.prefs.piano_lane_h;
    }
    // The lane keeps at least LANE_MIN, and the roll at least 80 points.
    ps.lane_h = lane_height(ps.lane_h, rect.height());
    let grid_r = Rect::from_min_max(
        pos2(rect.left() + keys_w, rect.top() + TBAR_H + RULER_H),
        pos2(rect.right() - KBAR_W, rect.bottom() - ps.lane_h - SPLIT_H),
    );
    let keys_r = Rect::from_min_max(
        pos2(rect.left(), grid_r.top()),
        pos2(grid_r.left(), grid_r.bottom()),
    );
    let tbar_r = Rect::from_min_max(
        pos2(grid_r.left(), rect.top()),
        pos2(grid_r.right(), rect.top() + TBAR_H),
    );
    let ruler_r = Rect::from_min_max(
        pos2(grid_r.left(), tbar_r.bottom()),
        pos2(grid_r.right(), grid_r.top()),
    );
    time_bar(ui, ps, tbar_r, grid_r.width(), clip_len, &th);
    let ruler = ui
        .interact(
            ruler_r,
            ui.id().with("piano-ruler"),
            Sense::click_and_drag(),
        )
        .on_hover_text(tr("Click or drag to move the playhead"));
    if ruler.hovered() || ruler.dragged() {
        st.piano_hover = true;
    }
    ps.ruler_r = ruler_r;
    // The lane, under its strip of tabs.
    let lane_r = Rect::from_min_max(
        pos2(grid_r.left(), grid_r.bottom() + SPLIT_H + TABS_H),
        pos2(grid_r.right(), rect.bottom()),
    );
    ps.lane_r = lane_r;
    // The keys' zoom bar beside the roll.
    let kbar_r = Rect::from_min_max(
        pos2(grid_r.right(), grid_r.top()),
        pos2(rect.right(), grid_r.bottom()),
    );
    let kbar = ui.interact(
        kbar_r,
        ui.id().with("piano-key-bar"),
        Sense::click_and_drag(),
    );
    // The bar between them: drag it to make the lane taller or shorter
    // (double-click: back to the usual height).
    let split_r = Rect::from_min_max(
        pos2(rect.left(), grid_r.bottom()),
        pos2(rect.right(), lane_r.top()),
    );
    let split = ui
        .interact(
            split_r,
            ui.id().with("piano-lane-split"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeVertical);
    if split.dragged() {
        ps.lane_h -= split.drag_delta().y;
    }
    if split.double_clicked() {
        ps.lane_h = LANE_H;
    }
    // Remembered for next time (the drawn height stays clamped to this
    // panel; the saved one is what was asked for).
    if split.drag_stopped() || split.double_clicked() {
        let h = lane_height(ps.lane_h, f32::INFINITY);
        if (st.prefs.piano_lane_h - h).abs() > 0.5 {
            st.prefs.piano_lane_h = h;
            st.prefs.save();
        }
    }
    {
        let p = ui.painter();
        let hot = split.hovered() || split.dragged();
        p.rect_filled(
            split_r.shrink2(vec2(0.0, 1.0)),
            Rounding::ZERO,
            c(if hot { th.border } else { th.panel }),
        );
        let m = split_r.center();
        for k in -2..=2 {
            p.circle_filled(pos2(m.x + k as f32 * 5.0, m.y), 1.2, c(th.text_dim));
        }
    }

    // The ruler, as in sessions: the wheel zooms in time at the pointer,
    // Shift+wheel (or a sideways wheel) scrolls in time, a middle-button
    // drag pans.
    if let Some(h) = ruler.hover_pos() {
        let (sc, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
        if shift || sc.x != 0.0 {
            let d = if shift { sc.y + sc.x } else { sc.x };
            ps.scroll_x = (ps.scroll_x - d as f64 / ps.zoom as f64).clamp(0.0, clip_len.max(1.0));
        } else if sc.y != 0.0 {
            let notches = sc.y / crate::zoom::NOTCH;
            let px = (h.x - grid_r.left()).max(0.0);
            let anchor = ps.scroll_x + (px / ps.zoom) as f64;
            ps.zoom = (ps.zoom * 1.2f32.powf(notches)).clamp(20.0, 400.0);
            ps.scroll_x = (anchor - (px / ps.zoom) as f64).max(0.0);
        }
    }
    if ruler.dragged_by(PointerButton::Middle) {
        let d = ruler.drag_delta();
        ps.scroll_x = (ps.scroll_x - d.x as f64 / ps.zoom as f64).clamp(0.0, clip_len.max(1.0));
    }
    // Scrolling and zoom.
    if let Some(h) = resp.hover_pos() {
        let (sc, zoomd, shift, alt) = ui.input(|i| {
            (
                i.smooth_scroll_delta,
                i.zoom_delta(),
                i.modifiers.shift,
                i.modifiers.alt,
            )
        });
        if zoomd != 1.0 {
            // Ctrl+wheel (egui hands it over as a zoom factor) or a pinch:
            // time zoom, 1.2 times per notch, at the pointer.
            let notches = crate::zoom::ctrl_points(zoomd) / crate::zoom::NOTCH;
            let px = (h.x - grid_r.left()).max(0.0);
            let anchor = ps.scroll_x + (px / ps.zoom) as f64;
            ps.zoom = (ps.zoom * 1.2f32.powf(notches)).clamp(20.0, 400.0);
            ps.scroll_x = (anchor - (px / ps.zoom) as f64).max(0.0);
        } else if (alt && (sc.y != 0.0 || sc.x != 0.0))
            || (keys_r.contains(h) && !shift && sc.y != 0.0)
        {
            // Keys taller or shorter (Alt+wheel, or the wheel over the
            // keyboard, as over the Multitrack's track headers), keeping
            // the key under the pointer in place.
            let d = if sc.y != 0.0 { sc.y } else { sc.x };
            let py = h.y - grid_r.top();
            (ps.top, ps.row) = zoom_keys(ps.top, ps.row, py, d / crate::zoom::NOTCH);
        } else if shift || sc.x != 0.0 {
            let d = if shift { sc.y } else { sc.x };
            ps.scroll_x = (ps.scroll_x - d as f64 / ps.zoom as f64).clamp(0.0, clip_len.max(1.0));
        } else if sc.y != 0.0 && grid_r.union(keys_r).contains(h) {
            ps.top = (ps.top + sc.y / row_h).clamp(12.0, 127.0);
        }
    }
    if resp.dragged_by(PointerButton::Middle) {
        let d = resp.drag_delta();
        ps.scroll_x = (ps.scroll_x - d.x as f64 / ps.zoom as f64).clamp(0.0, clip_len.max(1.0));
        ps.top = (ps.top + d.y / row_h).clamp(12.0, 127.0);
    }
    ps.grid_r = grid_r;
    if let Some(r) = &rows {
        // Entering the Drums view: every row in sight if they fit.
        if !ps.drums_fit {
            ps.drums_fit = true;
            if ps.keys_at.is_none() {
                ps.keys_at = Some((ps.top, ps.row));
            }
            ps.row = (grid_r.height() / r.len().max(1) as f32).clamp(10.0, 22.0);
            ps.top = r.top();
        }
    }
    key_bar(
        ui,
        st,
        ps,
        &kbar,
        kbar_r,
        grid_r.height(),
        ti,
        ci,
        rows.as_ref(),
    );
    if let Some(r) = &rows {
        // Scrolled and zoomed out no further than the rows go: the kick
        // is the lowest row, nothing shows past the top one.
        ps.row = drum_row_h(ps.row, grid_r.height(), r.len());
        ps.top = drum_top(ps.top.round(), ps.row, grid_r.height(), r);
    }
    let row_h = ps.row;
    let (scroll_x, zoom, top) = (ps.scroll_x, ps.zoom, ps.top);
    let x_of = |b: f64| grid_r.left() + ((b - scroll_x) as f32) * zoom;
    let b_of = |x: f32| scroll_x + ((x - grid_r.left()) / zoom) as f64;
    // By row: a pitch in the Keys view, a row pitch in the Drums view
    // (see drum_roll).
    let y_of_row = |p: f32| grid_r.top() + (top - p) * row_h;
    let p_row = |y: f32| (top - ((y - grid_r.top()) / row_h).floor()).round() as i32;
    // By key: a note's row, and the key under a point.
    let y_of = |p: f32| match &rows {
        Some(r) => r.row_pitch(p as u8).map_or(-1.0e5, |v| y_of_row(v as f32)),
        None => y_of_row(p),
    };
    let p_of = |y: f32| match &rows {
        Some(r) => r.key_at(p_row(y)) as i32,
        None => p_row(y),
    };
    // The snap at this zoom. Alt places freely (checked every frame, so
    // letting go of it mid-drag snaps again).
    ps.snap_cx.zoom = zoom;
    let (snap, snap_cx) = (ps.snap, ps.snap_cx);
    let step = snap.step(&snap_cx);
    let free = ui.input(|i| i.modifiers.alt);
    // Events: the starts and ends of the notes not being moved.
    let edges = if snap == Snap::Events {
        note_edges(&st.session.tracks[ti].midi[ci].notes, &ps.sel, clip_len)
    } else {
        Vec::new()
    };
    let snap_down = |b: f64| snap.place(b, &snap_cx, &edges, true, free);
    let snap_near = |b: f64| snap.place(b, &snap_cx, &edges, false, free);

    // The ruler moves the playhead, within the clip.
    if (ruler.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down()))
        || ruler.clicked()
    {
        if let Some(q) = ruler.interact_pointer_pos() {
            let b = b_of(q.x.clamp(grid_r.left(), grid_r.right())).clamp(0.0, clip_len);
            let t = tempo.secs(clip_start + b);
            // The clip's playhead is the session's.
            if st.mode != crate::state::Mode::Multitrack {
                st.mode = crate::state::Mode::Multitrack;
            }
            if (t - st.position()).abs() > 1e-4 {
                st.jump_to(t);
            }
        }
    }

    let p = ui.painter_at(rect);
    p.rect_filled(grid_r, Rounding::ZERO, c(th.wave_background));
    // The ruler and the corner over the keys, edged below (the time bar
    // over the ruler paints itself).
    p.rect_filled(
        Rect::from_min_max(
            pos2(rect.left(), ruler_r.top()),
            pos2(rect.right(), grid_r.top()),
        ),
        Rounding::ZERO,
        c(th.panel),
    );
    p.rect_filled(
        Rect::from_min_max(rect.min, pos2(ruler_r.left(), ruler_r.top())),
        Rounding::ZERO,
        c(th.panel),
    );
    p.line_segment(
        [
            pos2(rect.left(), grid_r.top() - 0.5),
            pos2(rect.right(), grid_r.top() - 0.5),
        ],
        Stroke::new(1.0_f32, c(th.border)),
    );
    // Rows and keys.
    let lo = (top - grid_r.height() / row_h).floor().max(0.0) as i32;
    if let Some(r) = &rows {
        // The Drums view: a named row per drum, a line between groups.
        for (i, &key) in r.keys().iter().enumerate() {
            let y = y_of(key as f32);
            if y > grid_r.bottom() || y + row_h < grid_r.top() {
                continue;
            }
            let row = Rect::from_min_size(pos2(grid_r.left(), y), vec2(grid_r.width(), row_h));
            let g = r.group(key);
            let ink = drum_ink(&th);
            // Every other group of drums banded, tinted toward the
            // theme's text so it shows on light and dark themes alike.
            if g % 2 == 1 {
                p.rect_filled(row, Rounding::ZERO, c(mix(th.wave_background, ink, 0.07)));
            }
            let below = i.checked_sub(1).map(|j| r.group(r.keys()[j]));
            p.line_segment(
                [row.left_bottom(), row.right_bottom()],
                if below.is_some_and(|b| b != g) {
                    Stroke::new(1.5_f32, c(mix(th.wave_background, ink, 0.45)))
                } else {
                    Stroke::new(1.0_f32, c(mix(th.wave_background, ink, 0.14)))
                },
            );
            let label_r =
                Rect::from_min_size(pos2(keys_r.left(), y), vec2(keys_w - 2.0, row_h - 1.0));
            let down = ps.held == Some(key) || ps.typed.iter().any(|t| t.1 == key);
            // The names' column banded the same way.
            let fill = if down {
                th.accent
            } else if g % 2 == 1 {
                mix(th.panel, ink, 0.10)
            } else {
                th.panel
            };
            p.rect_filled(label_r, Rounding::same(2.0), c(fill));
            p.text(
                label_r.left_center() + vec2(4.0, 0.0),
                Align2::LEFT_CENTER,
                r.label(key),
                FontId::proportional(11.0_f32.min(row_h - 1.0)),
                ink_on(&th, fill),
            );
        }
    }
    for pitch in lo..=(top as i32).min(127) {
        if rows.is_some() {
            break;
        }
        let y = y_of(pitch as f32);
        let row = Rect::from_min_size(pos2(grid_r.left(), y), vec2(grid_r.width(), row_h));
        if is_black(pitch as u8) {
            p.rect_filled(row, Rounding::ZERO, ca(th.panel, 160));
        }
        if pitch % 12 == 0 {
            p.line_segment(
                [row.left_bottom(), row.right_bottom()],
                Stroke::new(1.0_f32, c(th.border)),
            );
        }
        let key = Rect::from_min_size(pos2(keys_r.left(), y), vec2(keys_w - 2.0, row_h - 1.0));
        let black = is_black(pitch as u8);
        let down = ps.held == Some(pitch as u8) || ps.typed.iter().any(|t| t.1 == pitch as u8);
        p.rect_filled(
            key,
            Rounding::same(2.0),
            if down {
                c(th.accent)
            } else if black {
                Color32::from_gray(30)
            } else {
                Color32::from_gray(215)
            },
        );
        // A drum track's keys say which drum they play.
        let drum = if drum_track {
            key_map.name(pitch as u8)
        } else {
            ""
        };
        if !drum.is_empty() && row_h >= 8.0 {
            p.text(
                key.left_center() + vec2(2.0, 0.0),
                Align2::LEFT_CENTER,
                drum,
                FontId::proportional(8.5_f32.min(row_h - 1.0)),
                if black {
                    Color32::from_gray(225)
                } else {
                    Color32::from_gray(40)
                },
            );
        } else if pitch % 12 == 0 && row_h >= 8.0 {
            p.text(
                key.right_center() - vec2(3.0, 0.0),
                Align2::RIGHT_CENTER,
                note_name(pitch as u8),
                FontId::proportional(9.0_f32.min(row_h - 1.0)),
                Color32::from_gray(40),
            );
        }
    }
    // Grid steps, beats and bars from the tempo map; beyond the clip's end shaded.
    let first_b = ps.scroll_x;
    let last_b = b_of(grid_r.right());
    // The theme's grid colour, nudged toward its text so the lines show
    // on a pale theme whose grid is close to the roll's background.
    let grid_ink = mix(th.grid, drum_ink(&th), 0.22);
    // At the snap's step (the lines in view when it has none).
    let gstep = snap.drawn_step(&snap_cx);
    if gstep > 0.0 && gstep * ps.zoom as f64 >= 6.0 {
        let mut k = (first_b / gstep).floor() as i64;
        while (k as f64) * gstep <= last_b {
            let x = x_of(k as f64 * gstep);
            p.line_segment(
                [pos2(x, grid_r.top()), pos2(x, grid_r.bottom())],
                Stroke::new(1.0_f32, ca(grid_ink, 90)),
            );
            k += 1;
        }
    }
    {
        let first_bar = tempo.bar_at((clip_start + first_b).max(0.0)).0;
        for bar in first_bar..first_bar + 400 {
            let bs = tempo.bar_start(bar);
            let rel = bs - clip_start;
            if rel > last_b {
                break;
            }
            let seg = tempo.seg_at_beat(bs);
            for k in 0..seg.beats_per_bar.max(1) {
                let b = rel + k as f64 * seg.unit_beats();
                let x = x_of(b);
                let is_bar = k == 0;
                p.line_segment(
                    [pos2(x, grid_r.top()), pos2(x, lane_r.bottom())],
                    Stroke::new(
                        if is_bar { 1.5_f32 } else { 1.0 },
                        if is_bar { c(th.border) } else { c(grid_ink) },
                    ),
                );
                // Its tick on the ruler: bars tall, beats short.
                if x >= ruler_r.left() && x <= ruler_r.right() {
                    let tick = if is_bar { RULER_H - 4.0 } else { 5.0 };
                    p.line_segment(
                        [pos2(x, grid_r.top() - tick), pos2(x, grid_r.top())],
                        Stroke::new(1.0_f32, c(if is_bar { th.text } else { th.text_dim })),
                    );
                }
                if is_bar && x >= grid_r.left() - 1.0 {
                    let label = if seg.bar == bar && seg.is_ramp() {
                        let word = if seg.end_bpm < seg.bpm {
                            "rit."
                        } else {
                            "accel."
                        };
                        format!("{}  {word} {}→{}", bar + 1, seg.bpm, seg.end_bpm)
                    } else if seg.bar == bar && seg.change.is_some() {
                        format!("{}  {} {}", bar + 1, seg.meter_text(), seg.bpm)
                    } else {
                        format!("{}", bar + 1)
                    };
                    p.text(
                        pos2(x + 3.0, ruler_r.top() + 2.0),
                        Align2::LEFT_TOP,
                        label,
                        FontId::proportional(10.0),
                        c(th.text),
                    );
                }
            }
        }
    }
    let end_x = x_of(clip_len);
    if end_x < grid_r.right() {
        p.rect_filled(
            Rect::from_min_max(pos2(end_x.max(grid_r.left()), ruler_r.top()), grid_r.max),
            Rounding::ZERO,
            Color32::from_black_alpha(110),
        );
    }

    // Hit test: index, and whether on the left or right edge.
    let notes = st.session.tracks[ti].midi[ci].notes.clone();
    // A hit in the Drums view: a short block whatever its length.
    let hit_w = (row_h * 0.9).max(8.0);
    let note_rect = |n: &MidiNote| {
        if rows.is_some() {
            let y = y_of(n.pitch as f32);
            return Rect::from_min_max(
                pos2(x_of(n.start) - 1.0, y + 1.0),
                pos2(x_of(n.start) + hit_w, y + row_h - 1.0),
            );
        }
        Rect::from_min_max(
            pos2(x_of(n.start), y_of(n.pitch as f32) + 1.0),
            pos2(
                x_of(n.start + n.length).max(x_of(n.start) + 3.0),
                y_of(n.pitch as f32) + row_h - 1.0,
            ),
        )
    };
    // A note's ends also grab a little past it, except for Erase (a click
    // beside a note should not remove it).
    let reach = ps.tool != Tool::Erase;
    let hit = |q: egui::Pos2| -> Option<(usize, bool, bool)> {
        let inside = notes
            .iter()
            .enumerate()
            .rev()
            .find(|(_, n)| note_rect(n).contains(q))
            .map(|(i, n)| {
                // Hits have no ends to drag.
                let (left, right) = if rows.is_some() {
                    (false, false)
                } else {
                    grab_ends(note_rect(n), q)
                };
                (i, left, right)
            });
        if inside.is_some() || !reach || rows.is_some() {
            return inside;
        }
        notes.iter().enumerate().rev().find_map(|(i, n)| {
            let r = note_rect(n);
            if q.y < r.top() || q.y > r.bottom() {
                None
            } else if q.x < r.left() && r.left() - q.x <= EDGE_OUT {
                Some((i, true, false))
            } else if q.x > r.right() && q.x - r.right() <= EDGE_OUT {
                Some((i, false, true))
            } else {
                None
            }
        })
    };
    let shift = ui.input(|i| i.modifiers.shift);
    // Not a press on a popup or window over the roll.
    let press = ui.input(|i| i.pointer.primary_pressed())
        && ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|q| crate::widgets::press_is_here(ui, q));
    let released = ui.input(|i| !i.pointer.primary_down());

    // Keys play while held.
    if press {
        if let Some(q) = ui.input(|i| i.pointer.interact_pos()) {
            if keys_r.contains(q) {
                let pitch = p_of(q.y).clamp(0, 127) as u8;
                hold(st, ps, ti, pitch, 100, 0.0, ps.channel);
            } else if grid_r.contains(q) && ps.tool != Tool::Erase {
                if let Some((i, _, _)) = hit(q) {
                    let n = notes[i];
                    hold(st, ps, ti, n.pitch, n.velocity, n.pan, n.channel);
                } else if ps.tool == Tool::Draw && !shift {
                    // Draw: the note appears the moment the button goes
                    // down and sounds while held; moving the pointer moves it.
                    let b = b_of(q.x);
                    ps.click_at = b.max(0.0);
                    ps.before = Some(st.session.clone());
                    let i = add_note(st, ps, ti, ci, snap_down(b).max(0.0), p_of(q.y), step);
                    ps.sel = vec![i];
                    ps.orig = st.session.tracks[ti].midi[ci].notes.clone();
                    let n = ps.orig[i];
                    if let Some(h) = ps.held.take() {
                        st.audition_off(h, ps.held_ch);
                    }
                    hold(st, ps, ti, n.pitch, n.velocity, n.pan, n.channel);
                    ps.held_until = 0.0;
                    ps.drag = Some(NoteDrag::Move {
                        grabbed: i,
                        grab_beats: b,
                        grab_pitch: p_row(q.y),
                    });
                    ps.press_new = true;
                }
            }
        }
    }

    // Starting a drag.
    if resp.drag_started_by(PointerButton::Secondary) {
        ps.before = Some(st.session.clone());
        ps.drag = Some(NoteDrag::Erase);
    } else if resp.drag_started_by(PointerButton::Primary) && !ps.press_new {
        // Where the button went down decides what the drag does: by the
        // time a drag is reported the pointer has moved a few pixels, off
        // a short note's edge or the note itself.
        if let Some(q) = ui
            .input(|i| i.pointer.press_origin())
            .filter(|q| resp.rect.contains(*q))
            .or(resp.interact_pointer_pos())
        {
            ps.before = Some(st.session.clone());
            ps.drag = if lane_r.contains(q) {
                Some(match ps.lane {
                    Lane::Velocity => NoteDrag::Lane,
                    Lane::Pan => NoteDrag::Pan,
                    Lane::Pitch => {
                        ps.orig = notes.clone();
                        let grabbed = nearest_note(&notes, b_of(q.x), zoom);
                        if let (false, Some(i)) = (shift, grabbed) {
                            // The stem pressed takes the value pressed at
                            // (the drag is seen only a few points on).
                            let (ctrl, alt) = ui.input(|i| {
                                (i.modifiers.ctrl || i.modifiers.command, i.modifiers.alt)
                            });
                            let u = (lane_r.center().y - q.y) / (lane_r.height() / 2.0).max(1.0);
                            st.session.tracks[ti].midi[ci].notes[i].cents =
                                piano_tune::dragged_cents(u, 0.0, 0.0, false, ctrl, alt);
                        }
                        NoteDrag::Pitch {
                            grabbed,
                            fine: shift,
                            y0: q.y,
                        }
                    }
                    Lane::Control(controller) => NoteDrag::Control {
                        controller,
                        last: None,
                    },
                })
            } else if grid_r.contains(q) {
                let b = b_of(q.x);
                ps.click_at = b.max(0.0);
                match (ps.tool, hit(q)) {
                    (Tool::Erase, _) => Some(NoteDrag::Erase),
                    (_, Some((i, left, right))) => {
                        pick_for_drag(&mut ps.sel, i, shift);
                        ps.orig = notes.clone();
                        Some(if left {
                            NoteDrag::ResizeStart {
                                grabbed: i,
                                grab_beats: b,
                            }
                        } else if right {
                            NoteDrag::ResizeEnd {
                                grabbed: i,
                                grab_beats: b,
                            }
                        } else {
                            NoteDrag::Move {
                                grabbed: i,
                                grab_beats: b,
                                grab_pitch: p_row(q.y),
                            }
                        })
                    }
                    (Tool::Select, None) | (Tool::Draw, None)
                        if shift || ps.tool == Tool::Select =>
                    {
                        ps.sel_base = if shift { ps.sel.clone() } else { Vec::new() };
                        if !shift {
                            ps.sel.clear();
                        }
                        ps.box_now = Some(q);
                        Some(NoteDrag::Box {
                            b0: b,
                            p0: p_row(q.y),
                        })
                    }
                    (_, None) => {
                        // Draw: a new note, then held to move it.
                        let i = add_note(st, ps, ti, ci, snap_down(b).max(0.0), p_of(q.y), step);
                        ps.sel = vec![i];
                        ps.orig = st.session.tracks[ti].midi[ci].notes.clone();
                        let n = ps.orig[i];
                        hold(st, ps, ti, n.pitch, n.velocity, n.pan, n.channel);
                        Some(NoteDrag::Move {
                            grabbed: i,
                            grab_beats: n.start,
                            grab_pitch: n.pitch as i32,
                        })
                    }
                }
            } else {
                None
            };
        }
    }

    // Dragging.
    if let (Some(NoteDrag::Control { controller, last }), Some(q)) =
        (ps.drag, resp.interact_pointer_pos())
    {
        if resp.dragged() {
            let b = b_of(q.x).clamp(0.0, clip_len);
            let b = snap_down(b).max(0.0);
            let frac = (lane_r.bottom() - q.y) / lane_r.height();
            let value = shape_control(controller, frac);
            let channel = ps.channel;
            let ctl = &mut st.session.tracks[ti].midi[ci].controls;
            paint_control(ctl, controller, channel, last.unwrap_or(b), b, value);
            ps.drag = Some(NoteDrag::Control {
                controller,
                last: Some(b),
            });
        }
    } else if let (Some(d), Some(q)) = (ps.drag, resp.interact_pointer_pos()) {
        if resp.dragged() {
            let ns = &mut st.session.tracks[ti].midi[ci].notes;
            match d {
                NoteDrag::Move {
                    grabbed,
                    grab_beats,
                    grab_pitch,
                } => {
                    if let Some(o) = ps.orig.get(grabbed).copied() {
                        let target = snap_near(o.start + b_of(q.x) - grab_beats);
                        let ds = p_row(q.y) - grab_pitch;
                        if let Some(r) = &rows {
                            // Up and down by drum rows.
                            ops::move_from(ns, &ps.orig, &ps.sel, target - o.start, 0);
                            r.move_rows(ns, &ps.orig, &ps.sel, ds);
                        } else {
                            ops::move_from(ns, &ps.orig, &ps.sel, target - o.start, ds);
                        }
                        let now = ns.get(grabbed).map(|n| n.pitch);
                        if now.is_some() && now != ps.held {
                            let n = ns[grabbed];
                            if let Some(h) = ps.held {
                                st.audition_off(h, ps.held_ch);
                            }
                            hold(st, ps, ti, n.pitch, n.velocity, n.pan, n.channel);
                        }
                    }
                }
                NoteDrag::ResizeEnd {
                    grabbed,
                    grab_beats,
                } => {
                    if let Some(o) = ps.orig.get(grabbed).copied() {
                        let end = o.start + o.length;
                        let target = snap_near(end + b_of(q.x) - grab_beats);
                        let target = if free {
                            target
                        } else {
                            target.max(o.start + step)
                        };
                        ops::resize_end_from(ns, &ps.orig, &ps.sel, target - end);
                        ps.last_len = ns.get(grabbed).map_or(ps.last_len, |n| n.length);
                    }
                }
                NoteDrag::ResizeStart {
                    grabbed,
                    grab_beats,
                } => {
                    if let Some(o) = ps.orig.get(grabbed).copied() {
                        let target = snap_near(o.start + b_of(q.x) - grab_beats);
                        resize_starts(ns, &ps.orig, &ps.sel, target - o.start);
                    }
                }
                NoteDrag::Box { b0, p0 } => {
                    ps.box_now = Some(q);
                    let mut s = ps.sel_base.clone();
                    let boxed = match &rows {
                        Some(r) => r.in_box(ns, b0, b_of(q.x), p0, p_row(q.y)),
                        None => ops::in_box(ns, b0, b_of(q.x), p0, p_row(q.y)),
                    };
                    for i in boxed {
                        if !s.contains(&i) {
                            s.push(i);
                        }
                    }
                    ps.sel = s;
                }
                NoteDrag::Erase => {
                    if let Some(i) = ns.iter().rposition(|n| note_rect(n).contains(q)) {
                        ns.remove(i);
                        ps.sel.clear();
                    }
                }
                NoteDrag::Lane | NoteDrag::Pan => {
                    let b = b_of(q.x);
                    let frac = ((lane_r.bottom() - q.y) / lane_r.height()).clamp(0.0, 1.0);
                    // Every note of the stack (chord) there, or only the
                    // picked ones when notes are picked.
                    for i in lane_stack(ns, &ps.sel, b, zoom) {
                        let n = &mut ns[i];
                        match d {
                            NoteDrag::Lane => n.velocity = (1.0 + frac * 126.0).round() as u8,
                            _ => n.pan = frac * 2.0 - 1.0,
                        }
                    }
                }
                NoteDrag::Pitch { grabbed, fine, y0 } => {
                    let (sh, ctrl, alt) = ui.input(|i| {
                        (
                            i.modifiers.shift,
                            i.modifiers.ctrl || i.modifiers.command,
                            i.modifiers.alt,
                        )
                    });
                    if sh != fine {
                        // Shift went down or up: carry on from here.
                        ps.orig = ns.clone();
                        ps.drag = Some(NoteDrag::Pitch {
                            grabbed: nearest_note(ns, b_of(q.x), zoom),
                            fine: sh,
                            y0: q.y,
                        });
                    } else if sh {
                        let along: Vec<usize> = match grabbed {
                            Some(g) if ps.sel.contains(&g) => ps.sel.clone(),
                            Some(g) => vec![g],
                            None => Vec::new(),
                        };
                        for i in along {
                            if let (Some(n), Some(o)) = (ns.get_mut(i), ps.orig.get(i)) {
                                n.cents = piano_tune::dragged_cents(
                                    0.0,
                                    o.cents,
                                    y0 - q.y,
                                    true,
                                    ctrl,
                                    alt,
                                );
                            }
                        }
                    } else if let Some(n) =
                        nearest_note(ns, b_of(q.x), zoom).and_then(|i| ns.get_mut(i))
                    {
                        let u = (lane_r.center().y - q.y) / (lane_r.height() / 2.0).max(1.0);
                        n.cents = piano_tune::dragged_cents(u, 0.0, 0.0, false, ctrl, alt);
                    }
                }
                NoteDrag::Control { .. } => {}
            }
        }
    }
    if resp.dragged() && ps.drag.is_some() {
        st.note_dragging = true;
    }
    if resp.drag_stopped() {
        ps.drag = None;
        ps.box_now = None;
        if let Some(b) = ps.before.take() {
            if b != st.session {
                st.commit_session("Edit notes", b);
            }
        }
    }

    // Double-click a stem in the Pitch lane: no tuning.
    if resp.double_clicked() && ps.lane == Lane::Pitch {
        if let Some(q) = resp.interact_pointer_pos().filter(|q| lane_r.contains(*q)) {
            let ns = &st.session.tracks[ti].midi[ci].notes;
            if let Some(i) = nearest_note(ns, b_of(q.x), zoom).filter(|&i| ns[i].cents != 0.0) {
                apply(st, ti, ci, &[i], "Reset note pitch", |ns, idx| {
                    ops::set_cents(ns, idx, 0.0)
                });
            }
        }
    }
    // Clicks (no drag).
    if resp.secondary_clicked() {
        if let (Some(q), Lane::Control(controller)) = (resp.interact_pointer_pos(), ps.lane) {
            if lane_r.contains(q) {
                // Right-click in a controller lane removes the nearest move.
                let b = b_of(q.x);
                let before = st.session.clone();
                let ctl = &mut st.session.tracks[ti].midi[ci].controls;
                if let Some(k) = ctl
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.controller == controller)
                    .filter(|(_, e)| ((e.at - b).abs() as f32) * zoom < 8.0)
                    .min_by(|a, c2| (a.1.at - b).abs().total_cmp(&(c2.1.at - b).abs()))
                    .map(|(k, _)| k)
                {
                    ctl.remove(k);
                    st.commit_session("Remove controller move", before);
                }
            }
        }
        if let Some(q) = resp.interact_pointer_pos().filter(|q| !lane_r.contains(*q)) {
            if let Some((i, _, _)) = hit(q) {
                apply(st, ti, ci, &[i], "Delete note", |ns, idx| {
                    ops::remove(ns, idx)
                });
                ps.sel.clear();
            }
        }
    } else if resp.clicked() {
        if let Some(q) = resp.interact_pointer_pos() {
            if grid_r.contains(q) {
                ps.click_at = b_of(q.x).max(0.0);
                match (ps.tool, hit(q)) {
                    (Tool::Erase, Some((i, _, _))) => {
                        apply(st, ti, ci, &[i], "Delete note", |ns, idx| {
                            ops::remove(ns, idx)
                        });
                        ps.sel.clear();
                    }
                    (Tool::Erase, None) => {}
                    (_, Some((i, _, _))) => {
                        if shift {
                            match ps.sel.iter().position(|&x| x == i) {
                                Some(k) => {
                                    ps.sel.remove(k);
                                }
                                None => ps.sel.push(i),
                            }
                        } else {
                            ps.sel = vec![i];
                        }
                    }
                    (Tool::Select, None) => {
                        if !shift {
                            ps.sel.clear();
                        }
                    }
                    (Tool::Draw, None) => {
                        if shift || ps.press_new {
                            // Drawn already, on the press.
                            // Shift-click on empty space never draws.
                        } else {
                            let before = st.session.clone();
                            let i = add_note(
                                st,
                                ps,
                                ti,
                                ci,
                                snap_down(b_of(q.x)).max(0.0),
                                p_of(q.y),
                                step,
                            );
                            ps.sel = vec![i];
                            let n = st.session.tracks[ti].midi[ci].notes[i];
                            if ps.held.is_none() {
                                hold(st, ps, ti, n.pitch, n.velocity, n.pan, n.channel);
                                ps.held_until = ui.input(|i| i.time) + 0.3;
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_millis(320));
                            }
                            st.commit_session("Add note", before);
                        }
                    }
                }
            }
        }
    }
    // A note drawn on the press: done when the button comes up (a drag
    // that moved it was finished above).
    if ps.press_new && released {
        ps.press_new = false;
        if ps.drag.is_some() {
            ps.drag = None;
            ps.box_now = None;
        }
        if let Some(b) = ps.before.take() {
            if b != st.session {
                st.commit_session("Add note", b);
            }
        }
    }
    // Whatever was sounding from a press stops when the button comes up.
    let now = ui.input(|i| i.time);
    if released && ps.held.is_some() && now >= ps.held_until {
        if let Some(h) = ps.held.take() {
            st.audition_off(h, ps.held_ch);
        }
    }

    // Notes.
    let gp = ui.painter_at(grid_r);
    for (i, n) in st.session.tracks[ti].midi[ci].notes.iter().enumerate() {
        let r = note_rect(n);
        if r.right() < grid_r.left() || r.left() > grid_r.right() {
            continue;
        }
        let col = note_color(track_col, n.channel);
        let a = (90.0 + n.velocity as f32 * 1.3).min(255.0) as u8;
        let picked = ps.sel.contains(&i);
        if rows.is_some() {
            // A hit: a diamond at its start, its size by velocity.
            let h = (r.height() * 0.5) * (0.55 + 0.45 * n.velocity as f32 / 127.0);
            let cx = pos2(r.left() + 1.0 + h.max(r.height() * 0.5), r.center().y);
            gp.add(egui::Shape::convex_polygon(
                vec![
                    pos2(cx.x, cx.y - h),
                    pos2(cx.x + h, cx.y),
                    pos2(cx.x, cx.y + h),
                    pos2(cx.x - h, cx.y),
                ],
                Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a),
                if picked {
                    Stroke::new(2.0_f32, Color32::WHITE)
                } else {
                    Stroke::new(1.0_f32, Color32::from_black_alpha(140))
                },
            ));
            continue;
        }
        gp.rect_filled(
            r,
            Rounding::same(2.0),
            Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a),
        );
        gp.rect_stroke(
            r,
            Rounding::same(2.0),
            if picked {
                Stroke::new(2.0_f32, Color32::WHITE)
            } else {
                Stroke::new(1.0_f32, Color32::from_black_alpha(120))
            },
        );
        // The velocity, as a bar along the note's foot.
        if r.height() >= 8.0 && r.width() > 6.0 {
            let w = (r.width() - 4.0) * n.velocity as f32 / 127.0;
            let foot = Rect::from_min_size(
                pos2(r.left() + 2.0, r.bottom() - 3.5),
                vec2(w.max(1.0), 2.0),
            );
            gp.rect_filled(foot, Rounding::same(1.0), Color32::from_black_alpha(110));
        }
        // A tuned note: a thin line where it sounds within its row (up to
        // a semitone away, half the row), and a small tick up or down at
        // its end.
        let tune = n.tuning();
        if tune != 0.0 && r.width() > 4.0 {
            let up = tune > 0.0;
            let k = (tune / 100.0).clamp(-1.0, 1.0);
            let y = (r.center().y - k * r.height() / 2.0).clamp(r.top() + 1.0, r.bottom() - 1.0);
            let ink = Color32::from_black_alpha(170);
            gp.line_segment(
                [pos2(r.left() + 2.0, y), pos2(r.right() - 2.0, y)],
                Stroke::new(1.0_f32, ink),
            );
            if r.height() >= 7.0 && r.width() > 10.0 {
                let tip = if up { r.top() + 1.5 } else { r.bottom() - 1.5 };
                let back = if up { tip + 4.0 } else { tip - 4.0 };
                let x = r.right() - 5.0;
                gp.add(egui::Shape::convex_polygon(
                    vec![pos2(x, tip), pos2(x - 2.5, back), pos2(x + 2.5, back)],
                    ink,
                    Stroke::NONE,
                ));
            }
        }
        if r.width() > 26.0 && row_h >= 9.0 {
            gp.text(
                r.left_center() + vec2(3.0, 0.0),
                Align2::LEFT_CENTER,
                note_name(n.pitch),
                FontId::proportional(8.0),
                Color32::from_black_alpha(200),
            );
        }
    }
    if let (Some(NoteDrag::Box { b0, p0 }), Some(q)) = (ps.drag, ps.box_now) {
        let a = pos2(x_of(b0), y_of_row(p0 as f32) + row_h * 0.5);
        let r = Rect::from_two_pos(a, q);
        gp.rect_filled(r, Rounding::ZERO, ca(th.accent, 30));
        gp.rect_stroke(r, Rounding::ZERO, Stroke::new(1.0_f32, c(th.accent)));
    }
    // Hover cursor.
    if let Some(h) = resp.hover_pos() {
        if grid_r.contains(h) && ps.drag.is_none() {
            let icon = match (ps.tool, hit(h)) {
                (Tool::Erase, _) => egui::CursorIcon::NotAllowed,
                (_, Some((_, true, _))) | (_, Some((_, _, true))) => {
                    egui::CursorIcon::ResizeHorizontal
                }
                (_, Some(_)) => egui::CursorIcon::Grab,
                (Tool::Select, None) => egui::CursorIcon::Crosshair,
                _ => egui::CursorIcon::Default,
            };
            ui.ctx().set_cursor_icon(icon);
        }
    }
    // Lane.
    p.rect_filled(lane_r, Rounding::same(th.rounding), c(th.panel));
    // Its tabs along its top edge: Velocity | Pitch | Pan | Mod ... More.
    {
        let tabs_r = Rect::from_min_max(
            pos2(rect.left(), lane_r.top() - TABS_H),
            pos2(rect.right(), lane_r.top()),
        );
        let used: Vec<u8> = st.session.tracks[ti].midi[ci]
            .controls
            .iter()
            .map(|e| e.controller)
            .collect();
        lane_tabs(ui, ps, &used, tabs_r, lane_r.left(), &th);
    }
    let lp = ui.painter_at(lane_r);
    if ps.lane == Lane::Pan {
        let y = lane_r.center().y;
        lp.line_segment(
            [pos2(lane_r.left(), y), pos2(lane_r.right(), y)],
            Stroke::new(1.0_f32, c(th.border)),
        );
    }
    let y_of_cents =
        |cents: f32| lane_r.center().y - piano_tune::lane_pos(cents) * lane_r.height() / 2.0;
    if ps.lane == Lane::Pitch {
        // None, quarter tones and semitones each way.
        for (cents, strong) in [
            (0.0, true),
            (50.0, false),
            (-50.0, false),
            (100.0, true),
            (-100.0, true),
        ] {
            let y = y_of_cents(cents);
            lp.line_segment(
                [pos2(lane_r.left(), y), pos2(lane_r.right(), y)],
                if cents == 0.0 {
                    Stroke::new(1.0_f32, c(th.border))
                } else {
                    Stroke::new(1.0_f32, ca(th.grid, if strong { 150 } else { 80 }))
                },
            );
            if cents != 0.0 && lane_r.height() >= 60.0 {
                lp.text(
                    pos2(lane_r.left() + 3.0, y),
                    Align2::LEFT_CENTER,
                    piano_tune::cents_text(cents),
                    FontId::proportional(8.0),
                    ca(th.text_dim, 150),
                );
            }
        }
    }
    if let Lane::Control(controller) = ps.lane {
        // Stepped: each move holds until the next.
        let mut moves: Vec<af2_core::midi::ControlEvent> = st.session.tracks[ti].midi[ci]
            .controls
            .iter()
            .filter(|e| e.controller == controller)
            .copied()
            .collect();
        moves.sort_by(|a, b| a.at.total_cmp(&b.at));
        let y_of_v = |v: f32| lane_r.bottom() - v.clamp(0.0, 1.0) * lane_r.height();
        for (k, e) in moves.iter().enumerate() {
            let x0 = x_of(e.at);
            let x1 = moves.get(k + 1).map_or(x_of(clip_len), |n| x_of(n.at));
            let col = note_color(track_col, e.channel);
            let y = y_of_v(e.value);
            lp.line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.5_f32, col));
            if let Some(n) = moves.get(k + 1) {
                lp.line_segment(
                    [pos2(x1, y), pos2(x1, y_of_v(n.value))],
                    Stroke::new(1.0_f32, col),
                );
            }
            lp.circle_filled(pos2(x0, y), 2.5, col);
        }
        if let Some(e) = resp
            .hover_pos()
            .filter(|q| lane_r.contains(*q))
            .and_then(|q| {
                let b = b_of(q.x);
                moves.iter().rev().find(|e| e.at <= b).copied()
            })
        {
            lp.text(
                lane_r.right_top() + vec2(-4.0, 2.0),
                Align2::RIGHT_TOP,
                af2_core::midi::ControlEvent::value_text(controller, e.value),
                FontId::proportional(9.0),
                c(th.text_dim),
            );
        }
    }
    for (i, n) in st.session.tracks[ti].midi[ci].notes.iter().enumerate() {
        if matches!(ps.lane, Lane::Control(_)) {
            break;
        }
        let x = x_of(n.start);
        let frac = match ps.lane {
            Lane::Velocity => n.velocity as f32 / 127.0,
            Lane::Pan => (n.pan + 1.0) / 2.0,
            Lane::Pitch => (piano_tune::lane_pos(n.cents) + 1.0) / 2.0,
            Lane::Control(_) => 0.0,
        };
        let y = lane_r.bottom() - frac * lane_r.height();
        let base = if matches!(ps.lane, Lane::Pan | Lane::Pitch) {
            lane_r.center().y
        } else {
            lane_r.bottom()
        };
        let col = if ps.sel.contains(&i) {
            Color32::WHITE
        } else {
            note_color(track_col, n.channel)
        };
        lp.line_segment([pos2(x, base), pos2(x, y)], Stroke::new(2.0_f32, col));
        lp.circle_filled(pos2(x, y), 3.0, col);
    }
    if ps.lane == Lane::Pitch {
        // The value of the stem being dragged, or else the one under the
        // pointer, beside it.
        let ns = &st.session.tracks[ti].midi[ci].notes;
        let shown = match ps.drag {
            Some(NoteDrag::Pitch {
                grabbed,
                fine: true,
                ..
            }) => grabbed,
            _ => resp
                .hover_pos()
                .or(resp.interact_pointer_pos())
                .filter(|q| lane_r.contains(*q))
                .and_then(|q| nearest_note(ns, b_of(q.x), zoom)),
        };
        if let Some(n) = shown.and_then(|i| ns.get(i)) {
            let at = pos2(x_of(n.start) + 6.0, y_of_cents(n.cents));
            let text = piano_tune::cents_text(n.cents);
            let font = FontId::proportional(9.0);
            let galley = lp.layout_no_wrap(text, font, c(th.text));
            let mut r = Rect::from_min_size(
                at - vec2(0.0, galley.size().y / 2.0 + 1.0),
                galley.size() + vec2(6.0, 2.0),
            );
            // Kept inside the lane.
            r = r.translate(vec2(
                (lane_r.right() - r.right()).min(0.0),
                (lane_r.top() - r.top()).max(0.0) + (lane_r.bottom() - r.bottom()).min(0.0),
            ));
            lp.rect_filled(r, Rounding::same(3.0), ca(th.panel, 230));
            lp.rect_stroke(r, Rounding::same(3.0), Stroke::new(1.0_f32, c(th.border)));
            lp.galley(r.min + vec2(3.0, 1.0), galley, c(th.text));
        }
    }
    // Playhead within the clip.
    let x = x_of(play_at);
    if x >= grid_r.left() && x <= grid_r.right() {
        crate::waveform::playhead(&p, x, ruler_r.top(), lane_r.bottom(), &th);
    }
    // Where Paste goes when the playhead is outside the clip.
    if !(0.0..clip_len).contains(&play_at) {
        let x = x_of(ps.click_at);
        if x >= grid_r.left() && x <= grid_r.right() {
            p.line_segment(
                [pos2(x, grid_r.top()), pos2(x, grid_r.top() + 10.0)],
                Stroke::new(2.0_f32, c(th.accent_alt)),
            );
        }
    }
    let count = st.session.tracks[ti].midi[ci].notes.len();
    p.text(
        rect.left_bottom() + vec2(4.0, -4.0),
        Align2::LEFT_BOTTOM,
        format!("{count} notes\n{} picked", ps.sel.len()),
        FontId::proportional(9.0),
        c(th.text_dim),
    );
}

/// The keys' zoom bar at the roll's right edge (`bar`, beside a roll
/// `h` points tall): its thumb is the keys in view. Drag the middle to
/// scroll, an end to zoom (the other end stays), click off the thumb to
/// jump there, double-click to fit the clip's notes; the wheel scrolls.
#[allow(clippy::too_many_arguments)]
fn key_bar(
    ui: &egui::Ui,
    st: &State,
    ps: &mut PianoState,
    resp: &egui::Response,
    bar: Rect,
    h: f32,
    ti: usize,
    ci: usize,
    rows: Option<&crate::drum_roll::DrumRows>,
) {
    let th = &st.theme;
    let bh = bar.height().max(1.0);
    // The bar's span: the 128 keys, or in the Drums view exactly its
    // rows (row pitches, the kick at the very bottom).
    let (k_lo, k_hi) = match rows {
        Some(r) => (r.bottom(), r.top() + 1.0),
        None => (0.0, 128.0),
    };
    let ks = (k_hi - k_lo).max(1.0);
    let y_of = |k: f32| bar.top() + (k_hi - k) / ks * bh;
    let k_of = |y: f32| k_hi - (y - bar.top()) / bh * ks;
    // The top key (row) and key height kept within the span.
    let keep = |top: f32, row: f32| -> (f32, f32) {
        match rows {
            Some(r) => {
                let row = drum_row_h(row, h, r.len());
                (drum_top(top, row, h, r), row)
            }
            None => (top.clamp(12.0, 127.0), row),
        }
    };
    if resp.hovered() {
        let sc = ui.input(|i| i.smooth_scroll_delta.y);
        if sc != 0.0 {
            (ps.top, ps.row) = keep(ps.top + sc / ps.row, ps.row);
        }
    }
    if resp.double_clicked() {
        let notes = &st.session.tracks[ti].midi[ci].notes;
        let at = |n: &MidiNote| match rows {
            Some(r) => r.row_pitch(n.pitch).unwrap_or(127) as f32,
            None => n.pitch as f32,
        };
        if let Some(r) = rows {
            // Every row in sight (as many as fit).
            (ps.top, ps.row) = keep(r.top(), h / r.len().max(1) as f32);
        } else if notes.is_empty() {
            ps.row = 12.0;
        } else {
            let lo = notes.iter().map(at).fold(f32::MAX, f32::min) - 2.0;
            let hi = notes.iter().map(at).fold(f32::MIN, f32::max) + 3.0;
            (ps.top, ps.row) = fit_keys(lo, hi, h);
        }
        ps.key_grab = None;
        return;
    }
    let (lo, hi) = keys_in_view(ps.top, ps.row, h);
    let (t, b) = (y_of(hi.min(k_hi)), y_of(lo.max(k_lo)));
    if resp.drag_started() {
        // Where the press began: a drag is only seen once the pointer has
        // moved, by then maybe off a narrow end.
        if let Some(p) = ui
            .input(|i| i.pointer.press_origin())
            .or(resp.interact_pointer_pos())
        {
            let grip = ((b - t) * 0.2).clamp(4.0, 10.0);
            let grab = if (p.y - t).abs() < grip {
                KeyGrab::Top
            } else if (p.y - b).abs() < grip {
                KeyGrab::Bottom
            } else {
                if p.y < t || p.y > b {
                    // Off the thumb: centre it there, then drag it.
                    let half = (hi - lo) / 2.0;
                    (ps.top, ps.row) = keep(k_of(p.y) + half - 1.0, ps.row);
                }
                KeyGrab::Body
            };
            let (lo, hi) = keys_in_view(ps.top, ps.row, h);
            ps.key_grab = Some((grab, lo, hi, p.y));
        }
    } else if resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos().filter(|p| p.y < t || p.y > b) {
            let half = (hi - lo) / 2.0;
            (ps.top, ps.row) = keep(k_of(p.y) + half - 1.0, ps.row);
        }
    }
    if let (Some((grab, lo0, hi0, y0)), Some(p)) = (ps.key_grab, resp.interact_pointer_pos()) {
        if resp.dragged() {
            let dk = (y0 - p.y) / bh * ks;
            let (top, row) = drag_key_bar(grab, lo0, hi0, dk, h);
            (ps.top, ps.row) = keep(top, row);
        }
    }
    if resp.drag_stopped() {
        ps.key_grab = None;
    }
    // Drawn with the keys as they now are.
    let (lo, hi) = keys_in_view(ps.top, ps.row, h);
    let thumb = Rect::from_min_max(
        pos2(bar.left() + 2.0, y_of(hi.min(k_hi))),
        pos2(
            bar.right() - 2.0,
            y_of(lo.max(k_lo)).max(y_of(hi.min(k_hi)) + 8.0),
        ),
    );
    let hot = resp.hovered() || resp.dragged();
    let p = ui.painter_at(bar);
    p.rect_filled(bar, Rounding::ZERO, c(th.panel));
    // Ticks so the bar reads as what it scrolls: each C on the keys; in
    // the Drums view each change of drum group (kicks and snares, hats,
    // toms, cymbals, percussion).
    let ticks: Vec<f32> = match rows {
        Some(r) => r
            .group_starts()
            .into_iter()
            .map(|i| r.bottom() + i as f32)
            .collect(),
        None => (0..=10).map(|oct| oct as f32 * 12.0).collect(),
    };
    for k in ticks {
        let y = y_of(k);
        p.line_segment(
            [pos2(bar.left() + 3.0, y), pos2(bar.right() - 3.0, y)],
            Stroke::new(1.0_f32, ca(th.border, 160)),
        );
    }
    p.rect_filled(
        thumb,
        Rounding::same(3.0),
        ca(th.accent, if hot { 150 } else { 95 }),
    );
    // Grips at the ends: drag them to zoom.
    for y in [thumb.top() + 3.0, thumb.bottom() - 3.0] {
        p.line_segment(
            [pos2(thumb.left() + 2.0, y), pos2(thumb.right() - 2.0, y)],
            Stroke::new(1.5_f32, ca(th.text, if hot { 230 } else { 150 })),
        );
    }
    if hot {
        let near_end = resp.hover_pos().is_some_and(|q| {
            let grip = (thumb.height() * 0.2).clamp(4.0, 10.0);
            (q.y - thumb.top()).abs() < grip || (q.y - thumb.bottom()).abs() < grip
        });
        let held_end = matches!(ps.key_grab, Some((KeyGrab::Top | KeyGrab::Bottom, ..)));
        if near_end || held_end {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
    }
    if !resp.dragged() {
        let _ = resp.clone().on_hover_text(if rows.is_some() {
            "The drum rows in view (the kick at the bottom): drag the middle to scroll, an end to \
             zoom; double-click to show every row"
        } else {
            "The keys in view: drag the middle to scroll, an end to zoom; double-click to fit the notes"
        });
    }
}

/// Adds a note at `start` (beats in the clip) and `pitch`; returns its index.
fn add_note(
    st: &mut State,
    ps: &mut PianoState,
    ti: usize,
    ci: usize,
    start: f64,
    pitch: i32,
    step: f64,
) -> usize {
    let len = if step > 0.0 {
        step.max(ps.last_len)
    } else {
        ps.last_len
    };
    let ns = &mut st.session.tracks[ti].midi[ci].notes;
    ns.push(MidiNote {
        pitch: pitch.clamp(0, 127) as u8,
        start,
        length: len.max(ops::MIN_NOTE),
        velocity: 100,
        channel: ps.channel,
        pan: 0.0,
        cents: 0.0,
    });
    ns.len() - 1
}

fn run_cmd(st: &mut State, ps: &mut PianoState, ti: usize, ci: usize, cmd: PianoCmd, play_at: f64) {
    let len = st.session.tracks[ti].midi[ci].notes.len();
    match cmd {
        PianoCmd::SelectAll => ps.sel = (0..len).collect(),
        PianoCmd::SnapNext | PianoCmd::SnapPrev => {
            let s = ps.snap.cycled(cmd == PianoCmd::SnapPrev);
            set_snap(st, ps, s);
        }
        PianoCmd::Copy | PianoCmd::Cut => {
            if ps.sel.is_empty() {
                return;
            }
            ps.clipboard = ops::copy(&st.session.tracks[ti].midi[ci].notes, &ps.sel);
            if cmd == PianoCmd::Cut {
                let sel = std::mem::take(&mut ps.sel);
                apply(st, ti, ci, &sel, "Cut notes", |ns, idx| {
                    ops::remove(ns, idx)
                });
            }
        }
        PianoCmd::Delete => {
            if ps.sel.is_empty() {
                return;
            }
            let sel = std::mem::take(&mut ps.sel);
            apply(st, ti, ci, &sel, "Delete notes", |ns, idx| {
                ops::remove(ns, idx)
            });
        }
        PianoCmd::Duplicate => {
            if ps.sel.is_empty() {
                return;
            }
            let notes = &st.session.tracks[ti].midi[ci].notes;
            let picked = || ps.sel.iter().filter_map(|&i| notes.get(i));
            let first = picked().map(|n| n.start).fold(f64::MAX, f64::min);
            let last_end = picked()
                .map(|n| n.start + n.length)
                .fold(f64::MIN, f64::max);
            let copied = ops::copy(notes, &ps.sel);
            let at = duplicate_at(first, last_end, ps.snap.step(&ps.snap_cx));
            paste_notes(st, ps, ti, ci, &copied, at, "Duplicate notes");
        }
        PianoCmd::Paste => {
            if ps.clipboard.is_empty() {
                return;
            }
            let clip_len = st.session.tracks[ti].midi[ci].length;
            let at = if (0.0..clip_len).contains(&play_at) {
                play_at
            } else {
                ps.click_at
            };
            // On the snap (Events: a note's edge nearby).
            let edges = note_edges(&st.session.tracks[ti].midi[ci].notes, &[], clip_len);
            let at = ps
                .snap
                .place(at, &ps.snap_cx, &edges, false, false)
                .max(0.0);
            let copied = ps.clipboard.clone();
            paste_notes(st, ps, ti, ci, &copied, at, "Paste notes");
        }
    }
}

/// Adds `copied` at `at` (beats into the clip) as one undo step, picks
/// them, and grows the clip to the next bar line when they run past it.
fn paste_notes(
    st: &mut State,
    ps: &mut PianoState,
    ti: usize,
    ci: usize,
    copied: &[MidiNote],
    at: f64,
    what: &str,
) {
    {
        let clip_len = st.session.tracks[ti].midi[ci].length;
        let before = st.session.clone();
        let clip_start = st.session.tracks[ti].midi[ci].start;
        let new = ops::paste(&mut st.session.tracks[ti].midi[ci].notes, copied, at);
        // Pasted past the end: the clip grows to the next bar line.
        let end = st.session.tracks[ti].midi[ci]
            .notes
            .iter()
            .map(|n| n.start + n.length)
            .fold(0.0, f64::max);
        if end > clip_len {
            let tempo = &st.session.tempo;
            let abs_end = clip_start + end;
            let (bar, into, _) = tempo.bar_at(abs_end);
            let to = if into < 1e-9 {
                tempo.bar_start(bar)
            } else {
                tempo.bar_start(bar + 1)
            };
            st.session.tracks[ti].midi[ci].length = to - clip_start;
        }
        ps.sel = new;
        ps.click_at = at
            + copied
                .iter()
                .map(|n| n.start + n.length)
                .fold(0.0, f64::max);
        st.commit_session(what, before);
    }
}

fn tools_row(ui: &mut egui::Ui, st: &mut State, ps: &mut PianoState, ti: usize, ci: usize) {
    let sel = ps.sel.clone();
    let on = if sel.is_empty() {
        "all notes"
    } else {
        "picked notes"
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tr("Velocity")).strong());
        ui.add(egui::DragValue::new(&mut ps.vel_set).range(1..=127));
        if ui
            .button(tr("Set"))
            .on_hover_text(format!("On the {on}"))
            .clicked()
        {
            let v = ps.vel_set;
            apply(st, ti, ci, &sel, "Set velocity", |ns, idx| {
                ops::set_velocity(ns, idx, v)
            });
        }
        ui.add(
            egui::DragValue::new(&mut ps.vel_scale)
                .range(1.0..=400.0)
                .suffix(" %"),
        );
        if ui
            .button(tr("Scale"))
            .on_hover_text(tr(
                "Harder (over 100%) or softer (under), keeping the differences",
            ))
            .clicked()
        {
            let k = ps.vel_scale;
            apply(st, ti, ci, &sel, "Scale velocity", |ns, idx| {
                ops::scale_velocity(ns, idx, k)
            });
        }
        ui.label("±");
        ui.add(egui::DragValue::new(&mut ps.vel_rand).range(1.0..=127.0));
        if ui.button(tr("Randomize")).clicked() {
            let r = ps.vel_rand;
            let rng = &mut ps.rng;
            apply(st, ti, ci, &sel, "Randomize velocity", |ns, idx| {
                ops::randomize_velocity(ns, idx, r, rng)
            });
        }
        ui.separator();
        ui.label(RichText::new(tr("Pan")).strong());
        let mut pan = ps.pan_set * 100.0;
        if ui
            .add(egui::DragValue::new(&mut pan).range(-100.0..=100.0))
            .on_hover_text(tr("-100 is left, 0 the centre, 100 right"))
            .changed()
        {
            ps.pan_set = pan / 100.0;
        }
        if ui.button(tr("Set")).clicked() {
            let v = ps.pan_set;
            apply(st, ti, ci, &sel, "Set pan", |ns, idx| {
                ops::set_pan(ns, idx, v)
            });
        }
        ui.label("±");
        ui.add(
            egui::DragValue::new(&mut ps.pan_rand)
                .range(1.0..=100.0)
                .suffix(" %"),
        );
        if ui.button(tr("Randomize")).clicked() {
            let r = ps.pan_rand / 100.0;
            let rng = &mut ps.rng;
            apply(st, ti, ci, &sel, "Randomize pan", |ns, idx| {
                ops::randomize_pan(ns, idx, r, rng)
            });
        }
        ui.separator();
        ui.label(RichText::new(tr("Pitch")).strong());
        ui.add(
            egui::DragValue::new(&mut ps.cents_set)
                .range(-af2_core::midi::NOTE_CENTS_MAX..=af2_core::midi::NOTE_CENTS_MAX)
                .speed(0.5)
                .max_decimals(1)
                .suffix(" ct"),
        )
        .on_hover_text(tr(
            "Tuning in cents off the key (100 a semitone, fractions allowed)",
        ));
        if ui.button(tr("Set")).clicked() {
            let v = ps.cents_set;
            apply(st, ti, ci, &sel, "Set note pitch", |ns, idx| {
                ops::set_cents(ns, idx, v)
            });
        }
        ui.label("±");
        ui.add(
            egui::DragValue::new(&mut ps.cents_rand)
                .range(0.1..=100.0)
                .max_decimals(1)
                .suffix(" ct"),
        );
        if ui.button(tr("Randomize")).clicked() {
            let r = ps.cents_rand;
            let rng = &mut ps.rng;
            apply(st, ti, ci, &sel, "Randomize note pitch", |ns, idx| {
                ops::randomize_cents(ns, idx, r, rng)
            });
        }
        ui.separator();
        ui.label(RichText::new(tr("Channel")).strong());
        if ui
            .button(format!("Move to Channel {}", ps.channel + 1))
            .on_hover_text(format!("Puts the {on} on the channel picked above"))
            .clicked()
        {
            let ch = ps.channel;
            apply(st, ti, ci, &sel, "Set channel", |ns, idx| {
                ops::set_channel(ns, idx, ch)
            });
        }
    });
}

fn quantize_row(
    ui: &mut egui::Ui,
    st: &mut State,
    ps: &mut PianoState,
    ti: usize,
    ci: usize,
    bar_beats: f64,
) {
    let sel = ps.sel.clone();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tr("Quantize")).strong());
        grid_combo(ui, "quantize-grid", &mut ps.quant_grid);
        let mut strength = ps.quant.strength * 100.0;
        ui.add(
            egui::DragValue::new(&mut strength)
                .range(0.0..=100.0)
                .suffix(" %")
                .prefix("Strength "),
        );
        ps.quant.strength = strength / 100.0;
        let mut swing = ps.quant.swing * 100.0;
        ui.add(
            egui::DragValue::new(&mut swing)
                .range(0.0..=100.0)
                .suffix(" %")
                .prefix("Swing "),
        )
        .on_hover_text(tr(
            "Delays every second grid line; 100% is the triplet feel",
        ));
        ps.quant.swing = swing / 100.0;
        ui.checkbox(&mut ps.quant.starts, tr("Starts"));
        egui::ComboBox::from_id_salt("quantize-ends")
            .selected_text(match ps.quant.ends {
                Ends::Keep => "Ends: keep length",
                Ends::End => "Ends: to the grid",
                Ends::Length => "Lengths: whole steps",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut ps.quant.ends, Ends::Keep, tr("Ends: keep length"));
                ui.selectable_value(&mut ps.quant.ends, Ends::End, tr("Ends: to the grid"));
                ui.selectable_value(&mut ps.quant.ends, Ends::Length, tr("Lengths: whole steps"));
            });
        let what = if sel.is_empty() {
            "Quantize Clip"
        } else {
            "Quantize Picked"
        };
        if ui.button(what).clicked() {
            let q = Quantize {
                grid: ps.quant_grid.beats(bar_beats),
                ..ps.quant
            };
            let clip_start = st.session.tracks[ti].midi[ci].start;
            apply(st, ti, ci, &sel, "Quantize", |ns, idx| {
                q.notes(ns, clip_start, |i| idx.contains(&i))
            });
        }
        ui.separator();
        ui.label(RichText::new(tr("Humanize")).strong());
        ui.label("±");
        ui.add(
            egui::DragValue::new(&mut ps.stray_ms)
                .range(1.0..=200.0)
                .suffix(" ms"),
        );
        if ui
            .button(tr("Humanize"))
            .on_hover_text(tr(
                "Moves each start a little earlier or later at random, up to the amount set",
            ))
            .clicked()
        {
            let clip_start = st.session.tracks[ti].midi[ci].start;
            let bpm = st.session.tempo.bpm_at(clip_start);
            let beats = ps.stray_ms / 1000.0 * bpm / 60.0;
            let rng = &mut ps.rng;
            apply(st, ti, ci, &sel, "Humanize", |ns, idx| {
                ops::humanize(ns, idx, beats, rng)
            });
        }
    });
}

/// Puts a new 4-bar MIDI clip on `track` at `beats` and opens it.
pub fn new_clip(st: &mut State, track: af2_core::TrackId, beats: f64) {
    let before = st.session.clone();
    let id = st.session.alloc_id();
    let start = beats.max(0.0);
    let tempo = &st.session.tempo;
    let bar = tempo.bar_at(start).0;
    let length = tempo.bar_start(bar + 4) - start;
    let n = st
        .session
        .tracks
        .iter()
        .map(|t| t.midi.len())
        .sum::<usize>()
        + 1;
    if let Some(t) = st.session.track_mut(track) {
        t.midi.push(af2_core::midi::MidiClip {
            id,
            name: format!("MIDI {n}"),
            start,
            length,
            notes: Vec::new(),
            timing: Default::default(),
            stretch: 1.0,
            pitch: 0.0,
            muted: false,
            gain_db: 0.0,
            controls: Vec::new(),
            ext_id: None,
        });
        st.piano_clip = Some(id);
        st.selected_clip = Some(id);
        st.want_piano = true;
        st.commit_session("New MIDI clip", before);
    }
}

#[cfg(test)]
mod control_lane_tests {
    use super::{lane_height, paint_control, shape_control, LANE_H, LANE_MAX, LANE_MIN, SPLIT_H};

    #[test]
    fn dragging_a_picked_note_drags_every_picked_note() {
        use super::pick_for_drag;
        use af2_core::noteops::move_from;
        let note = |start, pitch| af2_core::midi::MidiNote {
            start,
            length: 1.0,
            pitch,
            velocity: 100,
            channel: 3,
            pan: 0.0,
            cents: 0.0,
        };
        let orig = vec![note(0.0, 60), note(1.0, 64), note(2.0, 67)];
        // Grabbing a picked note keeps the whole pick.
        let mut sel = vec![0, 2];
        pick_for_drag(&mut sel, 2, false);
        assert_eq!(sel, vec![0, 2]);
        let mut ns = orig.clone();
        move_from(&mut ns, &orig, &sel, 1.5, -2);
        assert_eq!(
            ns.iter()
                .map(|n| (n.start, n.pitch, n.channel))
                .collect::<Vec<_>>(),
            vec![(1.5, 58, 3), (1.0, 64, 3), (3.5, 65, 3)]
        );
        // An unpicked one: alone, or added with Shift.
        pick_for_drag(&mut sel, 1, false);
        assert_eq!(sel, vec![1]);
        pick_for_drag(&mut sel, 0, true);
        assert_eq!(sel, vec![1, 0]);
    }

    #[test]
    fn duplicate_lands_right_after_the_pick_on_the_grid() {
        use super::duplicate_at;
        // Notes 0..1.5 beats on a quarter grid: the copy starts at 2.
        assert_eq!(duplicate_at(0.0, 1.5, 1.0), 2.0);
        // Exactly a bar long: the next bar.
        assert_eq!(duplicate_at(4.0, 8.0, 1.0), 8.0);
        // Shorter than a step: one step on.
        assert_eq!(duplicate_at(2.0, 2.25, 1.0), 3.0);
        // No grid: straight after.
        assert_eq!(duplicate_at(1.0, 1.75, 0.0), 1.75);
    }

    #[test]
    fn the_lane_height_stays_within_its_limits() {
        // A roomy panel: what was dragged to, within LANE_MIN..LANE_MAX.
        assert_eq!(lane_height(200.0, 900.0), 200.0);
        assert_eq!(lane_height(5.0, 900.0), LANE_MIN);
        assert_eq!(lane_height(5000.0, 2000.0), LANE_MAX);
        // The roll above keeps 80 points.
        assert_eq!(lane_height(400.0, 300.0), 300.0 - SPLIT_H - 80.0);
        // A tiny panel still shows the lane's minimum; junk falls back.
        assert_eq!(lane_height(200.0, 50.0), LANE_MIN);
        assert_eq!(lane_height(f32::NAN, 900.0), LANE_H);
        // What gets saved: the clamp without a panel.
        assert_eq!(lane_height(250.0, f32::INFINITY), 250.0);
    }

    #[test]
    fn the_lane_height_and_velocity_curve_are_saved_with_the_prefs() {
        let mut p = crate::settings::Prefs::default();
        assert_eq!(p.piano_lane_h, LANE_H);
        use af2_core::midi_live::VelocityMap;
        p.piano_lane_h = 260.0;
        p.midi_velocity_map = VelocityMap::preset("S-curve").unwrap();
        let back: crate::settings::Prefs =
            serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.piano_lane_h, 260.0);
        assert_eq!(back.midi_velocity_map, p.midi_velocity_map);
        // Older prefs files without them get the defaults.
        let old: crate::settings::Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(old.piano_lane_h, LANE_H);
        assert_eq!(old.midi_velocity_map, VelocityMap::linear());
        // A file from before the map: its single curve becomes the map.
        let mut older: crate::settings::Prefs =
            serde_json::from_str(r#"{"midi_velocity_curve":0.6}"#).unwrap();
        older.carry_old_velocity_curve();
        assert_eq!(
            older.midi_velocity_map,
            VelocityMap::preset("Soft").unwrap()
        );
        assert_eq!(older.midi_velocity_curve, 0.0);
    }

    #[test]
    fn controller_values_keep_their_steps() {
        assert_eq!(shape_control(64, 0.7), 1.0);
        assert_eq!(shape_control(64, 0.2), 0.0);
        assert_eq!(shape_control(1, 0.5), 64.0 / 127.0);
        assert_eq!(
            shape_control(129, 0.5),
            (0.5f32 * 16383.0).round() / 16383.0
        );
    }

    #[test]
    fn painting_replaces_the_dragged_span_and_pedals_only_change() {
        let mut c = Vec::new();
        paint_control(&mut c, 1, 0, 0.0, 0.0, 0.2);
        paint_control(&mut c, 1, 0, 0.0, 0.5, 0.4);
        paint_control(&mut c, 1, 0, 0.5, 1.0, 0.6);
        assert_eq!(c.len(), 3);
        // Dragging back over the span gives way to one move at the end.
        paint_control(&mut c, 1, 0, 1.0, 0.25, 0.9);
        assert_eq!(c.len(), 3);
        assert_eq!((c[1].at, c[1].value), (0.25, 0.9));
        // A pedal move that does not change the pedal is not kept.
        paint_control(&mut c, 64, 0, 0.0, 0.0, 1.0);
        paint_control(&mut c, 64, 0, 2.0, 2.0, 1.0);
        assert_eq!(c.iter().filter(|e| e.controller == 64).count(), 1);
    }
}

/// Sounds `pitch` as the held note, stopping whatever was held before (a
/// note left sounding by a missed release would otherwise stay on).
fn hold(
    st: &mut State,
    ps: &mut PianoState,
    ti: usize,
    pitch: u8,
    velocity: u8,
    pan: f32,
    channel: u8,
) {
    if let Some(h) = ps.held.take() {
        st.audition_off(h, ps.held_ch);
    }
    st.audition_on(ti, pitch, velocity, pan, channel);
    ps.held = Some(pitch);
    ps.held_ch = channel;
}

#[cfg(test)]
mod key_zoom_tests {
    use super::*;
    use egui::{Event, PointerButton};

    #[test]
    fn wheel_zoom_keeps_the_key_under_the_pointer() {
        let (top, row) = zoom_keys(84.0, 12.0, 120.0, 1.0);
        assert!(row > 12.0 && row <= ROW_MAX);
        // The key 120 points down stays 120 points down.
        assert!(((84.0 - 120.0 / 12.0) - (top - 120.0 / row)).abs() < 1e-4);
        // Limits hold.
        assert_eq!(zoom_keys(84.0, 30.0, 0.0, 10.0).1, ROW_MAX);
        assert_eq!(zoom_keys(84.0, 7.0, 0.0, -10.0).1, ROW_MIN);
    }

    #[test]
    fn the_key_bar_scrolls_from_its_middle_and_zooms_from_its_ends() {
        let h = 480.0;
        let (lo, hi) = keys_in_view(84.0, 12.0, h);
        assert_eq!((lo, hi), (45.0, 85.0));
        // Middle up 10 keys: scrolls, same height.
        assert_eq!(drag_key_bar(KeyGrab::Body, lo, hi, 10.0, h), (94.0, 12.0));
        // Top end up 20 keys: 60 keys in view, the bottom stays.
        let (top, row) = drag_key_bar(KeyGrab::Top, lo, hi, 20.0, h);
        assert_eq!(row, 8.0);
        assert_eq!(keys_in_view(top, row, h), (45.0, 105.0));
        // Bottom end up 20 keys: 20 keys in view, the top stays.
        let (top, row) = drag_key_bar(KeyGrab::Bottom, lo, hi, 20.0, h);
        assert_eq!((top, row), (84.0, 24.0));
        // Never past the key height limits.
        assert_eq!(drag_key_bar(KeyGrab::Bottom, lo, hi, 39.0, h).1, ROW_MAX);
        assert_eq!(drag_key_bar(KeyGrab::Top, lo, hi, 500.0, h).1, ROW_MIN);
        // Fitting: the notes' span, centred.
        let (top, row) = fit_keys(48.0, 72.0, h);
        assert_eq!(row, 20.0);
        assert_eq!(keys_in_view(top, row, h), (48.0, 72.0));
    }

    fn piano_state() -> (State, PianoState) {
        let mut st = State::new();
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        new_clip(&mut st, t, 0.0);
        let ps = PianoState {
            rng: ops::Rng::new(1),
            ..PianoState::default()
        };
        (st, ps)
    }

    fn run(ctx: &egui::Context, events: Vec<Event>, f: &mut dyn FnMut(&mut egui::Ui)) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| f(ui));
        });
    }

    #[test]
    fn the_wheel_over_the_keys_makes_them_taller() {
        let (mut st, mut ps) = piano_state();
        let ctx = egui::Context::default();
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        let row0 = ps.row;
        let top0 = ps.top;
        let at = pos2(20.0, 300.0);
        run(&ctx, vec![Event::PointerMoved(at)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(
            &ctx,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, 2.0),
                modifiers: Default::default(),
            }],
            &mut |ui| panel(ui, &mut st, &mut ps),
        );
        for _ in 0..30 {
            run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        }
        assert!(ps.row > row0, "taller keys: {} -> {}", row0, ps.row);
        assert_ne!(ps.top, top0, "around the pointer, not the top");
        // Over the roll itself the wheel still scrolls.
        let (row1, top1) = (ps.row, ps.top);
        run(
            &ctx,
            vec![Event::PointerMoved(pos2(600.0, 300.0))],
            &mut |ui| panel(ui, &mut st, &mut ps),
        );
        run(
            &ctx,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, -2.0),
                modifiers: Default::default(),
            }],
            &mut |ui| panel(ui, &mut st, &mut ps),
        );
        for _ in 0..30 {
            run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        }
        assert_eq!(ps.row, row1);
        assert!(ps.top < top1);
    }

    #[test]
    fn the_computer_keyboard_plays_two_octaves_from_z_and_q() {
        use egui::Key;
        assert_eq!(typed_key(Key::Z), Some(Typed::Note(0)));
        assert_eq!(typed_key(Key::S), Some(Typed::Note(1)));
        assert_eq!(typed_key(Key::M), Some(Typed::Note(11)));
        assert_eq!(typed_key(Key::Q), Some(Typed::Note(12)));
        assert_eq!(typed_key(Key::Num2), Some(Typed::Note(13)));
        assert_eq!(typed_key(Key::P), Some(Typed::Note(28)));
        assert_eq!(typed_key(Key::PageDown), Some(Typed::OctaveDown));
        assert_eq!(typed_key(Key::Quote), Some(Typed::Note(17)));
        assert_eq!(typed_key(Key::OpenBracket), Some(Typed::Note(29)));
        assert_eq!(typed_key(Key::Equals), Some(Typed::Note(30)));
        assert_eq!(typed_key(Key::CloseBracket), Some(Typed::Note(31)));
        assert_eq!(typed_key(Key::Minus), None);
        assert_eq!(typed_key(Key::Space), None);
        assert_eq!(typed_key(Key::A), None);
        // Z is middle C in octave 4.
        assert_eq!(typed_pitch(4, 0), 60);
        assert_eq!(typed_pitch(4, 12), 72);
    }

    #[test]
    fn typed_keys_hold_notes_and_let_go_when_the_roll_loses_the_keys() {
        let (mut st, mut ps) = piano_state();
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        ps.focused = true;
        st.piano_keys = vec![(egui::Key::Z, true), (egui::Key::E, true)];
        play_typed(&mut st, &mut ps, ti, ci);
        assert_eq!(
            ps.typed.iter().map(|t| t.1).collect::<Vec<_>>(),
            vec![60, 76]
        );
        st.piano_keys = vec![(egui::Key::Z, false), (egui::Key::PageUp, true)];
        play_typed(&mut st, &mut ps, ti, ci);
        assert_eq!(ps.typed.iter().map(|t| t.1).collect::<Vec<_>>(), vec![76]);
        assert_eq!(st.midi.kb_octave, 5);
        ps.focused = false;
        play_typed(&mut st, &mut ps, ti, ci);
        assert!(ps.typed.is_empty());
    }

    #[test]
    fn the_multitrack_keys_and_the_roll_share_one_octave() {
        let (mut st, mut ps) = piano_state();
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        // Page Down twice while the Multitrack has the keys (the clip
        // selected there)...
        st.mode = crate::state::Mode::Multitrack;
        st.selected_clip = st.piano_clip;
        st.session_keys(
            vec![(egui::Key::PageDown, true), (egui::Key::PageDown, true)],
            true,
        );
        st.session_keys(vec![], false);
        assert_eq!(st.midi.kb_octave, 2);
        // ...and Z in the roll plays C2, not middle C.
        ps.focused = true;
        st.piano_keys = vec![(egui::Key::Z, true)];
        play_typed(&mut st, &mut ps, ti, ci);
        assert_eq!(ps.typed.iter().map(|t| t.1).collect::<Vec<_>>(), vec![36]);
    }

    #[test]
    fn replace_clears_the_recorded_span_and_overdub_keeps_it() {
        use af2_core::midi_live::KeyEvent;
        for replace in [false, true] {
            let (mut st, _ps) = piano_state();
            st.mode = crate::state::Mode::Multitrack;
            let clip = st.piano_clip.unwrap();
            let (ti, ci) = st.session.find_midi(clip).unwrap();
            // A note already there at beat 0.
            st.session.tracks[ti].midi[ci].notes.push(MidiNote {
                pitch: 60,
                start: 0.0,
                length: 1.0,
                velocity: 90,
                channel: 0,
                pan: 0.0,
                cents: 0.0,
            });
            let track = st.session.tracks[ti].id;
            st.piano_rec_clip = Some(clip);
            st.piano_rec_replace = replace;
            st.midi_record_start();
            // The recording's clock, as each frame samples it (from 0 s).
            st.midi_tick();
            st.midi_capture(
                track,
                KeyEvent::On {
                    pitch: 64,
                    velocity: 0.8,
                    channel: 0,
                },
            );
            st.midi_capture(
                track,
                KeyEvent::Off {
                    pitch: 64,
                    channel: 0,
                },
            );
            st.midi_record_stop(1.0);
            let (ti, ci) = st.session.find_midi(clip).unwrap();
            let pitches: Vec<u8> = st.session.tracks[ti].midi[ci]
                .notes
                .iter()
                .map(|n| n.pitch)
                .collect();
            if replace {
                assert_eq!(pitches, vec![64], "replace clears the old note");
            } else {
                assert_eq!(pitches.len(), 2, "overdub keeps it: {pitches:?}");
            }
        }
    }

    #[test]
    fn a_take_recorded_from_the_piano_roll_goes_into_its_clip() {
        use af2_core::midi_live::KeyEvent;
        let (mut st, _ps) = piano_state();
        st.mode = crate::state::Mode::Multitrack;
        let clip = st.piano_clip.unwrap();
        let (ti, _) = st.session.find_midi(clip).unwrap();
        let track = st.session.tracks[ti].id;
        let clips_before = st.session.tracks[ti].midi.len();
        st.piano_rec_clip = Some(clip);
        st.midi_record_start();
        st.midi_capture(
            track,
            KeyEvent::On {
                pitch: 64,
                velocity: 0.8,
                channel: 0,
            },
        );
        st.midi_capture(
            track,
            KeyEvent::Off {
                pitch: 64,
                channel: 0,
            },
        );
        st.midi_record_stop(1.0);
        let (ti, ci) = st.session.find_midi(clip).unwrap();
        assert_eq!(
            st.session.tracks[ti].midi.len(),
            clips_before,
            "no new clip"
        );
        let notes = &st.session.tracks[ti].midi[ci].notes;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].pitch, 64);
        assert!(st.piano_rec_clip.is_none());
    }

    #[test]
    fn a_note_end_grabs_from_further_in_and_just_past_it() {
        let r = Rect::from_min_max(pos2(100.0, 10.0), pos2(200.0, 20.0));
        // Up to 10 points in from either end stretches; the middle moves.
        assert_eq!(grab_ends(r, pos2(108.0, 15.0)), (true, false));
        assert_eq!(grab_ends(r, pos2(192.0, 15.0)), (false, true));
        assert_eq!(grab_ends(r, pos2(150.0, 15.0)), (false, false));
        // A short note keeps a middle to move it by.
        let short = Rect::from_min_max(pos2(100.0, 10.0), pos2(118.0, 20.0));
        assert_eq!(grab_ends(short, pos2(109.0, 15.0)), (false, false));
        assert_eq!(grab_ends(short, pos2(116.0, 15.0)), (false, true));
    }

    #[test]
    fn plus_raises_the_clip_an_octave_and_trans_adds_semitones() {
        use egui::PointerButton;
        let (mut st, mut ps) = piano_state();
        let ctx = egui::Context::default();
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        let pitch = |st: &State| {
            let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
            st.session.tracks[ti].midi[ci].pitch
        };
        let b = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let at = ps.oct_plus.center();
        run(&ctx, vec![Event::PointerMoved(at)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![b(at, true), b(at, false)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        assert_eq!(pitch(&st), 12.0, "+ raises it an octave");
        let at = ps.knob_rects[0].left_center() + vec2(9.0, 0.0);
        run(&ctx, vec![Event::PointerMoved(at)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![b(at, true)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        for i in 1..=10 {
            let p = at - vec2(0.0, 3.0 * i as f32);
            run(&ctx, vec![Event::PointerMoved(p)], &mut |ui| {
                panel(ui, &mut st, &mut ps)
            });
        }
        run(&ctx, vec![b(at - vec2(0.0, 30.0), false)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        let p = pitch(&st);
        assert!(
            p > 12.0 && p.fract() == 0.0,
            "Trans adds whole semitones: {p}"
        );
        st.mode = crate::state::Mode::Multitrack;
        st.undo();
        assert_eq!(pitch(&st), 12.0, "one undo step for the knob");
    }

    #[test]
    fn double_clicking_the_time_bar_shows_the_whole_clip() {
        use egui::PointerButton;
        let (mut st, mut ps) = piano_state();
        let ctx = egui::Context::default();
        ps.zoom = 400.0;
        ps.scroll_x = 3.0;
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        let at = pos2(ps.ruler_r.center().x, ps.ruler_r.top() - TBAR_H / 2.0);
        let b = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        run(&ctx, vec![Event::PointerMoved(at)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![b(true), b(false)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![b(true), b(false)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        assert_eq!(ps.scroll_x, 0.0, "back to the start");
        assert!(ps.zoom < 400.0, "zoomed out to the clip: {}", ps.zoom);
    }

    #[test]
    fn the_wheel_over_the_ruler_zooms_and_shift_scrolls_in_time() {
        let (mut st, mut ps) = piano_state();
        let ctx = egui::Context::default();
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        let at = ps.ruler_r.center();
        let z0 = ps.zoom;
        run(&ctx, vec![Event::PointerMoved(at)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        let wheel = |dy: f32, shift: bool| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, dy),
            modifiers: egui::Modifiers {
                shift,
                ..Default::default()
            },
        };
        run(&ctx, vec![wheel(2.0, false)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        for _ in 0..30 {
            run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        }
        assert!(ps.zoom > z0, "zoomed in: {z0} -> {}", ps.zoom);
        let x0 = ps.scroll_x;
        run(&ctx, vec![wheel(-3.0, true)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        for _ in 0..30 {
            run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        }
        assert!(ps.scroll_x > x0, "scrolled later: {x0} -> {}", ps.scroll_x);
    }

    #[test]
    fn dragging_on_the_ruler_moves_the_playhead_back_and_forth() {
        use egui::PointerButton;
        let (mut st, mut ps) = piano_state();
        let ctx = egui::Context::default();
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        let r = ps.ruler_r;
        assert!(r.height() > 10.0, "a ruler is drawn: {r:?}");
        let y = r.center().y;
        let at = |frac: f32| pos2(r.left() + r.width() * frac, y);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        run(&ctx, vec![Event::PointerMoved(at(0.5))], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![press(at(0.5), true)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        run(&ctx, vec![], &mut |ui| panel(ui, &mut st, &mut ps));
        let mid = st.position();
        assert!(mid > 0.0, "a press on the ruler moves the playhead");
        for k in 1..=5 {
            let p = at(0.5 + 0.06 * k as f32);
            run(&ctx, vec![Event::PointerMoved(p)], &mut |ui| {
                panel(ui, &mut st, &mut ps)
            });
        }
        let later = st.position();
        assert!(
            later > mid,
            "dragging right moves it later: {mid} -> {later}"
        );
        for k in 1..=10 {
            let p = at(0.8 - 0.07 * k as f32);
            run(&ctx, vec![Event::PointerMoved(p)], &mut |ui| {
                panel(ui, &mut st, &mut ps)
            });
        }
        run(&ctx, vec![press(at(0.1), false)], &mut |ui| {
            panel(ui, &mut st, &mut ps)
        });
        let back = st.position();
        assert!(back < mid, "and dragging left moves it back: {back}");
        // No notes were drawn on the way.
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        assert!(st.session.tracks[ti].midi[ci].notes.is_empty());
    }

    #[test]
    fn the_channel_dropdown_lists_every_channel_and_picks_one() {
        let ctx = egui::Context::default();
        let th = crate::theme::Theme::default();
        let mut picked = None;
        let mut popup = egui::Id::NULL;
        let show = |events, current: u8, picked: &mut Option<u8>, popup: &mut egui::Id| {
            run(&ctx, events, &mut |ui| {
                *popup = channel_popup_id(ui);
                if let Some(ch) = channel_picker(ui, Color32::RED, current, &th) {
                    *picked = Some(ch);
                }
            });
        };
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        show(vec![], 2, &mut picked, &mut popup);
        let button = pos2(30.0, 10.0);
        show(
            vec![Event::PointerMoved(button), press(button, true)],
            2,
            &mut picked,
            &mut popup,
        );
        show(vec![press(button, false)], 2, &mut picked, &mut popup);
        show(vec![], 2, &mut picked, &mut popup);
        assert!(ctx.memory(|m| m.is_popup_open(popup)), "the list opens");
        // Below the button: 16 rows of 20 points, a point apart.
        let area = ctx
            .memory(|m| m.area_rect(popup))
            .expect("the list is shown");
        assert!(area.top() >= 19.0);
        assert!(area.height() >= 16.0 * 20.0);
        let margin = egui::Frame::popup(&ctx.style()).total_margin();
        let row9 = pos2(
            area.left() + margin.left + 60.0,
            area.top() + margin.top + 9.0 * 21.0 + 10.0,
        );
        show(
            vec![Event::PointerMoved(row9), press(row9, true)],
            2,
            &mut picked,
            &mut popup,
        );
        show(vec![press(row9, false)], 2, &mut picked, &mut popup);
        assert_eq!(picked, Some(9), "channel 10 picked");
        show(vec![], 9, &mut picked, &mut popup);
        assert!(
            !ctx.memory(|m| m.is_popup_open(popup)),
            "and the list closes"
        );
    }

    #[test]
    fn both_letter_rows_run_up_in_semitones() {
        use egui::Key::*;
        let bottom = [
            Z, S, X, D, C, V, G, B, H, N, J, M, Comma, L, Period, Semicolon, Slash,
        ];
        let top = [
            Q,
            Num2,
            W,
            Num3,
            E,
            R,
            Num5,
            T,
            Num6,
            Y,
            Num7,
            U,
            I,
            Num9,
            O,
            Num0,
            P,
            OpenBracket,
            Equals,
            CloseBracket,
        ];
        for (n, k) in bottom.iter().enumerate() {
            assert_eq!(typed_key(*k), Some(Typed::Note(n as i32)), "{k:?}");
        }
        for (n, k) in top.iter().enumerate() {
            assert_eq!(typed_key(*k), Some(Typed::Note(12 + n as i32)), "{k:?}");
        }
        // Page Down and Up: an octave, within the keyboard's range.
        let (mut st, mut ps) = piano_state();
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        ps.focused = true;
        ps.typing_on = true;
        st.piano_keys = vec![(PageDown, true); 12];
        play_typed(&mut st, &mut ps, ti, ci);
        assert_eq!(st.midi.kb_octave, -1);
        st.piano_keys = vec![(Z, true)];
        play_typed(&mut st, &mut ps, ti, ci);
        assert_eq!(ps.typed.last().map(|t| t.1), Some(0), "the lowest C");
        st.piano_keys = vec![(Z, false)];
        play_typed(&mut st, &mut ps, ti, ci);
        st.piano_keys = vec![(PageUp, true); 20];
        play_typed(&mut st, &mut ps, ti, ci);
        assert_eq!(st.midi.kb_octave, 8);
        st.piano_keys = vec![(CloseBracket, true)];
        play_typed(&mut st, &mut ps, ti, ci);
        assert_eq!(
            ps.typed.last().map(|t| t.1),
            Some(127),
            "never past the top note"
        );
        // A key held twice (key repeat) is one note.
        st.piano_keys = vec![(CloseBracket, true)];
        play_typed(&mut st, &mut ps, ti, ci);
        assert_eq!(ps.typed.len(), 1);
    }

    #[test]
    fn the_pitch_knobs_compose_the_clips_pitch_and_read_back_from_it() {
        use af2_core::midi::MIDI_PITCH_MAX;
        // Octave, Trans and Fine add up.
        assert_eq!(compose_pitch(&[1.0, 0.0, 0.0]), 12.0);
        assert_eq!(compose_pitch(&[1.0, 3.0, 0.0]), 15.0);
        assert!((compose_pitch(&[-1.0, -2.0, 25.0]) + 13.75).abs() < 1e-5);
        // Each knob in whole steps.
        assert!((compose_pitch(&[0.4, 2.6, 10.4]) - 3.1).abs() < 1e-5);
        // Never past the limit.
        assert_eq!(compose_pitch(&[20.0, 12.0, 50.0]), MIDI_PITCH_MAX);
        assert_eq!(compose_pitch(&[-20.0, -12.0, -50.0]), -MIDI_PITCH_MAX);
        // Any pitch shows on the knobs as it is, Trans within an octave
        // and Fine within half a semitone.
        let mut p = -MIDI_PITCH_MAX;
        while p <= MIDI_PITCH_MAX {
            let k = pitch_knobs_of(p);
            assert!(k[1].abs() < 12.0 && k[2].abs() <= 50.0 + 1e-3, "{p}: {k:?}");
            assert!(
                (compose_pitch(&k) - p).abs() < 0.006,
                "{p}: {k:?} -> {}",
                compose_pitch(&k)
            );
            p += 0.37;
        }
    }

    #[test]
    fn a_drum_track_draws_on_channel_10_and_a_plain_one_goes_back_to_1() {
        let mut ps = PianoState::default();
        drum_channel_follow(&mut ps, false);
        assert_eq!(ps.channel, 0);
        drum_channel_follow(&mut ps, true);
        assert_eq!(ps.channel, 9);
        // Staying on drums keeps a channel picked by hand.
        ps.channel = 3;
        drum_channel_follow(&mut ps, true);
        assert_eq!(ps.channel, 3);
        drum_channel_follow(&mut ps, false);
        assert_eq!(ps.channel, 3);
        // Arriving at drums again moves to 10; leaving on 10 goes to 1.
        drum_channel_follow(&mut ps, true);
        assert_eq!(ps.channel, 9);
        drum_channel_follow(&mut ps, false);
        assert_eq!(ps.channel, 0);
    }

    #[test]
    fn a_start_drag_on_a_note_too_short_to_hold_does_not_panic() {
        // An imported drum hit with no length, right at the clip's start.
        let n = MidiNote {
            pitch: 36,
            start: 0.0,
            length: 0.0,
            velocity: 100,
            channel: 9,
            pan: 0.0,
            cents: 0.0,
        };
        let orig = vec![
            n,
            MidiNote {
                start: 2.0,
                length: 0.001,
                ..n
            },
        ];
        let mut ns = orig.clone();
        resize_starts(&mut ns, &orig, &[0, 1], 0.5);
        resize_starts(&mut ns, &orig, &[0, 1], -0.5);
        assert!(
            ns.iter().all(|n| n.start >= 0.0 && n.length > 0.0),
            "{ns:?}"
        );
        // An ordinary note's end stays where it was.
        let orig = vec![MidiNote {
            start: 1.0,
            length: 2.0,
            ..n
        }];
        let mut ns = orig.clone();
        resize_starts(&mut ns, &orig, &[0], 0.5);
        assert_eq!((ns[0].start, ns[0].length), (1.5, 1.5));
    }

    /// Records a take of `pitch` into the Piano Roll's clip, from the
    /// Piano Roll (as its Record button starts it, without the playback).
    fn record_take(st: &mut State, replace: bool, pitch: u8, stop: f64) {
        use af2_core::midi_live::KeyEvent;
        let clip = st.piano_clip.unwrap();
        let track = st.session.tracks[st.session.find_midi(clip).unwrap().0].id;
        st.piano_rec_clip = Some(clip);
        st.piano_rec_replace = replace;
        st.piano_rec_from = None;
        st.piano_rec_before = Some(st.session.clone());
        st.midi_record_start();
        st.midi_tick();
        st.midi_capture(
            track,
            KeyEvent::On {
                pitch,
                velocity: 0.8,
                channel: 0,
            },
        );
        st.midi_tick();
        st.midi_capture(track, KeyEvent::Off { pitch, channel: 0 });
        st.midi_record_stop(stop);
    }

    fn pitches(st: &State) -> Vec<u8> {
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        st.session.tracks[ti].midi[ci]
            .notes
            .iter()
            .map(|n| n.pitch)
            .collect()
    }

    #[test]
    fn one_undo_takes_a_whole_take_back_overdub_or_replace() {
        for replace in [false, true] {
            let (mut st, _ps) = piano_state();
            st.mode = crate::state::Mode::Multitrack;
            let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
            // A note where the take goes (beat 0), and one well after it.
            let n = MidiNote {
                pitch: 60,
                start: 0.0,
                length: 1.0,
                velocity: 90,
                channel: 0,
                pan: 0.0,
                cents: 0.0,
            };
            st.session.tracks[ti].midi[ci].notes = vec![
                n,
                MidiNote {
                    pitch: 72,
                    start: 12.0,
                    ..n
                },
            ];
            let before = st.session.clone();
            record_take(&mut st, replace, 64, 1.0);
            let mut got = pitches(&st);
            got.sort_unstable();
            if replace {
                assert_eq!(
                    got,
                    vec![64, 72],
                    "Replace: the note recorded over goes, the later one stays"
                );
            } else {
                assert_eq!(got, vec![60, 64, 72], "Overdub: all kept");
            }
            assert_eq!(st.session_history.undo_label(), Some("Record MIDI"));
            st.undo();
            assert_eq!(
                st.session.tracks, before.tracks,
                "one undo: as before the take ({replace})"
            );
            st.redo();
            let mut again = pitches(&st);
            again.sort_unstable();
            assert_eq!(again, got);
        }
    }

    #[test]
    fn quantize_clip_pulls_the_notes_to_the_grid_in_one_step() {
        let (mut st, mut ps) = piano_state();
        st.mode = crate::state::Mode::Multitrack;
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        let n = MidiNote {
            pitch: 60,
            start: 0.1,
            length: 0.5,
            velocity: 90,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        };
        st.session.tracks[ti].midi[ci].notes = vec![
            n,
            MidiNote { start: 1.05, ..n },
            MidiNote { start: 2.4, ..n },
        ];
        ps.show_quantize = true;
        ps.quant_grid = Grid::Sixteenth;
        let mut ui = crate::feature_tests::Ui::new(1400.0, 800.0);
        for _ in 0..3 {
            ui.panel(vec![], |ui| panel(ui, &mut st, &mut ps));
        }
        let at = ui
            .find("Quantize Clip")
            .unwrap_or_else(|| panic!("no button: {:?}", ui.texts()));
        ui.panel(vec![Event::PointerMoved(at)], |ui| {
            panel(ui, &mut st, &mut ps)
        });
        ui.panel(vec![crate::feature_tests::Ui::press(at, true)], |ui| {
            panel(ui, &mut st, &mut ps)
        });
        ui.panel(vec![crate::feature_tests::Ui::press(at, false)], |ui| {
            panel(ui, &mut st, &mut ps)
        });
        let starts: Vec<f64> = st.session.tracks[ti].midi[ci]
            .notes
            .iter()
            .map(|n| n.start)
            .collect();
        assert_eq!(starts, vec![0.0, 1.0, 2.5]);
        assert_eq!(st.session_history.undo_label(), Some("Quantize"));
        st.undo();
        let starts: Vec<f64> = st.session.tracks[ti].midi[ci]
            .notes
            .iter()
            .map(|n| n.start)
            .collect();
        assert_eq!(starts, vec![0.1, 1.05, 2.4]);
    }
}

#[cfg(test)]
mod pitch_and_snap_tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton};

    fn piano_state() -> (State, PianoState) {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        new_clip(&mut st, t, 0.0);
        let ps = PianoState {
            rng: ops::Rng::new(1),
            ..PianoState::default()
        };
        (st, ps)
    }

    fn note(start: f64, pitch: u8) -> MidiNote {
        MidiNote {
            pitch,
            start,
            length: 1.0,
            velocity: 100,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        }
    }

    fn frame(
        ctx: &egui::Context,
        st: &mut State,
        ps: &mut PianoState,
        events: Vec<Event>,
        mods: Modifiers,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            events,
            modifiers: mods,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| panel(ui, st, ps));
        });
    }

    /// Presses at `from`, moves to `to` in steps and lets go, with `mods`
    /// held throughout.
    fn drag(
        ctx: &egui::Context,
        st: &mut State,
        ps: &mut PianoState,
        from: egui::Pos2,
        to: egui::Pos2,
        mods: Modifiers,
    ) {
        let b = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: mods,
        };
        frame(ctx, st, ps, vec![Event::PointerMoved(from)], mods);
        frame(ctx, st, ps, vec![b(from, true)], mods);
        for k in 1..=20 {
            let p = from + (to - from) * (k as f32 / 20.0);
            frame(ctx, st, ps, vec![Event::PointerMoved(p)], mods);
        }
        frame(ctx, st, ps, vec![b(to, false)], mods);
        frame(ctx, st, ps, vec![], mods);
    }

    fn notes(st: &State) -> Vec<MidiNote> {
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        st.session.tracks[ti].midi[ci].notes.clone()
    }

    fn set_notes(st: &mut State, ns: Vec<MidiNote>) {
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        st.session.tracks[ti].midi[ci].notes = ns;
    }

    /// Where the stem of a note at `start` is, at `cents`, in the lane.
    fn stem(ps: &PianoState, start: f64, cents: f32) -> egui::Pos2 {
        let r = ps.lane_r;
        pos2(
            r.left() + ((start - ps.scroll_x) as f32) * ps.zoom,
            r.center().y - piano_tune::lane_pos(cents) * r.height() / 2.0,
        )
    }

    #[test]
    fn the_pitch_lane_sets_cents_snaps_with_ctrl_and_alt_and_undoes() {
        let (mut st, mut ps) = piano_state();
        set_notes(&mut st, vec![note(1.0, 60), note(2.0, 64)]);
        ps.lane = Lane::Pitch;
        ps.lane_h = 200.0;
        ps.lane_loaded = true;
        let ctx = egui::Context::default();
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        assert!(ps.lane_r.height() > 150.0, "{:?}", ps.lane_r);
        // Plain: to the cent where it points.
        let (a, b) = (stem(&ps, 1.0, 0.0), stem(&ps, 1.0, 160.0));
        drag(&ctx, &mut st, &mut ps, a, b, Modifiers::NONE);
        let c = notes(&st)[0].cents;
        assert!((c - 160.0).abs() <= 4.0 && c.fract() == 0.0, "{c}");
        assert_eq!(notes(&st)[1].cents, 0.0, "the other note is untouched");
        // Ctrl: whole semitones.
        let (a, b) = (stem(&ps, 1.0, 0.0), stem(&ps, 1.0, 170.0));
        drag(&ctx, &mut st, &mut ps, a, b, Modifiers::CTRL);
        assert_eq!(notes(&st)[0].cents, 200.0);
        // Alt: quarter tones, here downward.
        let (a, b) = (stem(&ps, 1.0, 200.0), stem(&ps, 1.0, -60.0));
        drag(&ctx, &mut st, &mut ps, a, b, Modifiers::ALT);
        assert_eq!(notes(&st)[0].cents, -50.0);
        // Shift: fine, a tenth of a cent a point from where it was.
        let a = stem(&ps, 1.0, -50.0);
        drag(
            &ctx,
            &mut st,
            &mut ps,
            a,
            a - vec2(0.0, 15.0),
            Modifiers::SHIFT,
        );
        assert_eq!(notes(&st)[0].cents, -48.5);
        // Each drag is one undo step.
        st.undo();
        assert_eq!(notes(&st)[0].cents, -50.0);
        st.undo();
        assert_eq!(notes(&st)[0].cents, 200.0);
        st.redo();
        assert_eq!(notes(&st)[0].cents, -50.0);
        // Drawing across sets every note passed.
        let (a, b) = (stem(&ps, 1.0, 100.0), stem(&ps, 2.0, 100.0));
        drag(&ctx, &mut st, &mut ps, a, b, Modifiers::CTRL);
        assert_eq!(
            notes(&st).iter().map(|n| n.cents).collect::<Vec<_>>(),
            vec![100.0, 100.0]
        );
        // A double-click on a stem: none.
        let at = stem(&ps, 2.0, 100.0);
        let b = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(
            &ctx,
            &mut st,
            &mut ps,
            vec![Event::PointerMoved(at)],
            Modifiers::NONE,
        );
        frame(
            &ctx,
            &mut st,
            &mut ps,
            vec![b(true), b(false)],
            Modifiers::NONE,
        );
        frame(
            &ctx,
            &mut st,
            &mut ps,
            vec![b(true), b(false)],
            Modifiers::NONE,
        );
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        assert_eq!(notes(&st)[1].cents, 0.0);
        assert_eq!(notes(&st)[0].cents, 100.0);
        assert_eq!(st.session_history.undo_label(), Some("Reset note pitch"));
        // The tuning travels with a copy, paste and duplicate.
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        ps.sel = vec![0];
        run_cmd(&mut st, &mut ps, ti, ci, PianoCmd::Copy, 3.0);
        run_cmd(&mut st, &mut ps, ti, ci, PianoCmd::Paste, 3.0);
        assert_eq!(notes(&st).last().unwrap().cents, 100.0);
        run_cmd(&mut st, &mut ps, ti, ci, PianoCmd::Duplicate, 3.0);
        assert_eq!(notes(&st).last().unwrap().cents, 100.0);
    }

    /// The point `beats` into the clip on key `pitch`, in the middle of its row.
    fn at(ps: &PianoState, beats: f64, pitch: u8) -> egui::Pos2 {
        let g = ps.ruler_r;
        pos2(
            g.left() + ((beats - ps.scroll_x) as f32) * ps.zoom,
            g.bottom() + (ps.top - pitch as f32) * ps.row + ps.row / 2.0,
        )
    }

    #[test]
    fn a_velocity_drag_sets_the_whole_stack_or_only_the_picked_notes() {
        let (mut st, mut ps) = piano_state();
        // A chord at beat 1 and a lone note at beat 2.
        set_notes(
            &mut st,
            vec![note(1.0, 60), note(1.0, 64), note(1.0, 67), note(2.0, 72)],
        );
        ps.lane = Lane::Velocity;
        ps.lane_h = 200.0;
        ps.lane_loaded = true;
        let ctx = egui::Context::default();
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        let (r, sx, z) = (ps.lane_r, ps.scroll_x, ps.zoom);
        let at = |start: f64, frac: f32| {
            pos2(
                r.left() + ((start - sx) as f32) * z,
                r.bottom() - frac * r.height(),
            )
        };
        let vel = |st: &State| notes(st).iter().map(|n| n.velocity).collect::<Vec<_>>();
        // Nothing picked: every note of the chord follows.
        drag(
            &ctx,
            &mut st,
            &mut ps,
            at(1.0, 0.75),
            at(1.0, 0.25),
            Modifiers::NONE,
        );
        let v = vel(&st);
        assert!(v[0] < 50 && v[0] == v[1] && v[1] == v[2], "{v:?}");
        assert_eq!(v[3], 100, "the lone note is untouched");
        st.undo();
        assert_eq!(vel(&st), vec![100; 4], "one undo step");
        // Two of the chord picked: only those change.
        ps.sel = vec![0, 2];
        drag(
            &ctx,
            &mut st,
            &mut ps,
            at(1.0, 0.75),
            at(1.0, 0.25),
            Modifiers::NONE,
        );
        let v = vel(&st);
        assert!(v[0] < 50 && v[0] == v[2], "{v:?}");
        assert_eq!((v[1], v[3]), (100, 100), "{v:?}");
        // Picked notes elsewhere: a drag over an unpicked stack sets nothing.
        ps.sel = vec![3];
        drag(
            &ctx,
            &mut st,
            &mut ps,
            at(1.0, 0.9),
            at(1.0, 0.9),
            Modifiers::NONE,
        );
        assert_eq!(vel(&st)[1], 100);
    }

    #[test]
    fn the_lane_tabs_cover_the_common_lanes_and_a_click_picks_one() {
        let pb = af2_core::midi::PITCH_BEND;
        let tabs = tab_lanes(&[], Lane::Velocity);
        assert_eq!(
            tabs,
            vec![
                Lane::Velocity,
                Lane::Pitch,
                Lane::Pan,
                Lane::Control(1),
                Lane::Control(64),
                Lane::Control(11),
                Lane::Control(pb),
            ]
        );
        assert_eq!(tab_name(Lane::Control(1)), "Mod");
        assert_eq!(tab_name(Lane::Control(pb)), "Bend");
        // A controller the clip moves, and one picked from More, get tabs.
        let tabs = tab_lanes(&[74], Lane::Control(7));
        assert_eq!(&tabs[7..], &[Lane::Control(74), Lane::Control(7)]);
        assert_eq!(tab_lanes(&[1], Lane::Pan).len(), 7, "no repeats");

        // In the roll: the strip sits right over the lane; a click on the
        // first tab shows Velocity.
        let (mut st, mut ps) = piano_state();
        ps.lane = Lane::Pan;
        ps.lane_h = 200.0;
        ps.lane_loaded = true;
        let ctx = egui::Context::default();
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        let at = pos2(
            ps.lane_r.left() + 10.0,
            ps.lane_r.top() - TABS_H / 2.0 + 1.0,
        );
        let b = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(
            &ctx,
            &mut st,
            &mut ps,
            vec![Event::PointerMoved(at)],
            Modifiers::NONE,
        );
        frame(&ctx, &mut st, &mut ps, vec![b(true)], Modifiers::NONE);
        frame(&ctx, &mut st, &mut ps, vec![b(false)], Modifiers::NONE);
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        assert_eq!(ps.lane, Lane::Velocity);
    }

    #[test]
    fn the_lane_picker_lists_note_values_then_controllers() {
        let (notes, ctls) = lane_choices(&[]);
        assert_eq!(notes, vec![Lane::Velocity, Lane::Pitch, Lane::Pan]);
        assert!(!ctls.is_empty() && ctls.iter().all(|l| matches!(l, Lane::Control(_))));
        assert_eq!(lane_name(Lane::Pitch), "Pitch (cents)");
        // A controller the clip uses but the list lacks is added.
        let odd = (0..=127u8)
            .find(|c| !af2_core::midi::LANE_CONTROLLERS.contains(c))
            .unwrap();
        let (_, ctls) = lane_choices(&[odd]);
        assert_eq!(ctls.last(), Some(&Lane::Control(odd)));
    }

    #[test]
    fn the_lane_stack_is_the_notes_starting_with_the_nearest_stem() {
        let ns = vec![note(1.0, 60), note(1.0, 64), note(1.5, 67), note(1.0, 70)];
        assert_eq!(lane_stack(&ns, &[], 1.02, 100.0), vec![0, 1, 3]);
        assert_eq!(lane_stack(&ns, &[1, 2], 1.02, 100.0), vec![1]);
        assert_eq!(lane_stack(&ns, &[2], 1.45, 100.0), vec![2]);
        assert!(lane_stack(&ns, &[2], 1.0, 100.0).is_empty());
        assert!(lane_stack(&ns, &[], 3.0, 100.0).is_empty());
    }

    #[test]
    fn alt_moves_and_stretches_notes_off_the_grid() {
        for alt in [false, true] {
            let (mut st, mut ps) = piano_state();
            set_notes(&mut st, vec![note(1.0, 72)]);
            ps.snap = Snap::Step;
            ps.snap_loaded = true;
            let ctx = egui::Context::default();
            let mods = if alt { Modifiers::ALT } else { Modifiers::NONE };
            frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
            frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
            // Move the middle on 27 points (0.3375 of a beat at 80 a beat).
            let a = at(&ps, 1.5, 72);
            drag(&ctx, &mut st, &mut ps, a, a + vec2(27.0, 0.0), mods);
            let n = notes(&st)[0];
            assert_eq!(n.pitch, 72);
            let off = (n.start / 0.25 - (n.start / 0.25).round()).abs() > 1e-3;
            assert_eq!(off, alt, "moved to {}", n.start);
            if alt {
                assert!((n.start - 1.3375).abs() < 0.02, "{}", n.start);
            } else {
                assert_eq!(n.start, 1.25);
            }
            // Stretch the end on 27 points.
            set_notes(&mut st, vec![note(1.0, 72)]);
            frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
            let a = at(&ps, 2.0, 72) - vec2(2.0, 0.0);
            drag(&ctx, &mut st, &mut ps, a, a + vec2(27.0, 0.0), mods);
            let n = notes(&st)[0];
            let end = n.start + n.length;
            assert_eq!(n.start, 1.0);
            if alt {
                assert!((end - 2.3375).abs() < 0.03, "{end}");
            } else {
                assert_eq!(end, 2.25);
            }
        }
    }

    #[test]
    fn drawing_follows_the_snap_and_alt_draws_freely() {
        for (snap, alt, want) in [
            (Snap::Beat, false, 2.0),
            (Snap::ThirdBeat, false, 2.0 + 2.0 / 3.0),
            (Snap::Off, false, 2.7),
            (Snap::Beat, true, 2.7),
        ] {
            let (mut st, mut ps) = piano_state();
            ps.snap = snap;
            ps.snap_loaded = true;
            let ctx = egui::Context::default();
            let mods = if alt { Modifiers::ALT } else { Modifiers::NONE };
            frame(&ctx, &mut st, &mut ps, vec![], mods);
            frame(&ctx, &mut st, &mut ps, vec![], mods);
            let p = at(&ps, 2.7, 72);
            let b = |pressed| Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed,
                modifiers: mods,
            };
            frame(&ctx, &mut st, &mut ps, vec![Event::PointerMoved(p)], mods);
            frame(&ctx, &mut st, &mut ps, vec![b(true)], mods);
            frame(&ctx, &mut st, &mut ps, vec![b(false)], mods);
            let n = notes(&st);
            assert_eq!(n.len(), 1, "{snap:?}");
            assert!(
                (n[0].start - want).abs() < 0.02,
                "{snap:?} alt {alt}: {}",
                n[0].start
            );
        }
    }

    #[test]
    fn events_snaps_a_moved_note_to_a_neighbours_end_and_paste_follows_the_snap() {
        let (mut st, mut ps) = piano_state();
        // A note ending at 1.75, and another to move near it.
        set_notes(&mut st, vec![note(0.75, 60), note(3.0, 72)]);
        ps.snap = Snap::Events;
        ps.snap_loaded = true;
        let ctx = egui::Context::default();
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        // Grab its middle and move it back to about 1.8.
        let a = at(&ps, 3.5, 72);
        drag(
            &ctx,
            &mut st,
            &mut ps,
            a,
            a - vec2(1.2 * 80.0, 0.0),
            Modifiers::NONE,
        );
        assert_eq!(notes(&st)[1].start, 1.75);
        // Paste at a spot clicked (the playhead outside the clip) with
        // Beat: on the nearest beat.
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        ps.sel = vec![0];
        run_cmd(&mut st, &mut ps, ti, ci, PianoCmd::Copy, 0.0);
        ps.snap = Snap::Beat;
        ps.click_at = 2.6;
        run_cmd(&mut st, &mut ps, ti, ci, PianoCmd::Paste, -1.0);
        assert_eq!(notes(&st).last().unwrap().start, 3.0);
    }

    #[test]
    fn ctrl_g_cycles_the_snap_and_it_is_kept() {
        let (mut st, mut ps) = piano_state();
        let ctx = egui::Context::default();
        frame(&ctx, &mut st, &mut ps, vec![], Modifiers::NONE);
        assert_eq!(ps.snap, st.prefs.piano_snap);
        ps.snap = Snap::Line;
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        run_cmd(&mut st, &mut ps, ti, ci, PianoCmd::SnapNext, 0.0);
        assert_eq!((ps.snap, st.prefs.piano_snap), (Snap::Step, Snap::Step));
        run_cmd(&mut st, &mut ps, ti, ci, PianoCmd::SnapNext, 0.0);
        assert_eq!(st.prefs.piano_snap, Snap::HalfBeat);
        run_cmd(&mut st, &mut ps, ti, ci, PianoCmd::SnapPrev, 0.0);
        assert_eq!(st.prefs.piano_snap, Snap::Step);
        // A new roll starts from what was kept.
        st.prefs.piano_snap = Snap::ThirdBeat;
        let mut fresh = PianoState::default();
        frame(&ctx, &mut st, &mut fresh, vec![], Modifiers::NONE);
        assert_eq!(fresh.snap, Snap::ThirdBeat);
        // The button says it, the triplet marked.
        assert_eq!(fresh.snap.short(&fresh.snap_cx), "1/3 beat T");
        assert!(fresh.snap_btn.width() > 40.0);
    }
}

#[cfg(test)]
mod drum_view_tests {
    use super::*;
    use crate::drum_roll::{DrumRows, RollView};
    use egui::{Event, Modifiers, PointerButton};

    fn setup(drums: bool) -> (State, PianoState) {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        if drums {
            let ti = st.session.track_index(t).unwrap();
            st.session.tracks[ti].instrument.kit = Some(af2_core::drums::DrumKit::BedroomPop);
        }
        new_clip(&mut st, t, 0.0);
        let ps = PianoState {
            rng: ops::Rng::new(1),
            ..PianoState::default()
        };
        (st, ps)
    }

    fn frame(ctx: &egui::Context, st: &mut State, ps: &mut PianoState, events: Vec<Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| panel(ui, st, ps));
        });
    }

    fn click(ctx: &egui::Context, st: &mut State, ps: &mut PianoState, at: egui::Pos2) {
        let b = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(ctx, st, ps, vec![Event::PointerMoved(at)]);
        frame(ctx, st, ps, vec![b(true)]);
        frame(ctx, st, ps, vec![b(false)]);
        frame(ctx, st, ps, vec![]);
    }

    fn notes(st: &State) -> Vec<MidiNote> {
        let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        st.session.tracks[ti].midi[ci].notes.clone()
    }

    /// Where row pitch `p` is at beat `b` in the roll as last drawn.
    fn at(ps: &PianoState, b: f64, p: f32) -> egui::Pos2 {
        let g = ps.grid_r;
        pos2(
            g.left() + ((b - ps.scroll_x) as f32) * ps.zoom + 2.0,
            g.top() + (ps.top - p) * ps.row + ps.row * 0.5,
        )
    }

    #[test]
    fn the_drum_key_bar_spans_the_rows_and_stops_at_the_kick() {
        let (mut st, mut ps) = setup(true);
        let ctx = egui::Context::default();
        frame(&ctx, &mut st, &mut ps, vec![]);
        frame(&ctx, &mut st, &mut ps, vec![]);
        let rows = DrumRows::new(&notes(&st), ps.drums_hide);
        let h = ps.grid_r.height();
        // Taller rows, so not every row fits.
        ps.row = 30.0;
        frame(&ctx, &mut st, &mut ps, vec![]);
        let g = ps.grid_r;
        let shown = (h / ps.row).floor();
        assert!(shown < rows.len() as f32);
        // A click at the very bottom of the bar: the kick is the lowest
        // row in view, nothing below it.
        let q = pos2(g.right() + KBAR_W / 2.0, g.bottom() - 1.0);
        click(&ctx, &mut st, &mut ps, q);
        assert_eq!(
            ps.top,
            rows.bottom() + shown - 1.0,
            "bottom row is the kick"
        );
        // A click at the very top: the top row at the top, no further.
        let q = pos2(g.right() + KBAR_W / 2.0, g.top() + 1.0);
        click(&ctx, &mut st, &mut ps, q);
        assert_eq!(ps.top, rows.top());
        // Zoomed out, no more rows show than there are.
        ps.row = ROW_MIN;
        frame(&ctx, &mut st, &mut ps, vec![]);
        assert!(
            ps.row >= (h / rows.len() as f32).min(ROW_MAX) - 1e-3,
            "{}",
            ps.row
        );
        assert_eq!(
            rows.bottom(),
            drum_top(0.0, ps.row, h, &rows) + 1.0 - (h / ps.row).floor()
        );
    }

    #[test]
    fn a_hit_drawn_on_the_snare_row_is_key_38() {
        let (mut st, mut ps) = setup(true);
        let ctx = egui::Context::default();
        frame(&ctx, &mut st, &mut ps, vec![]);
        frame(&ctx, &mut st, &mut ps, vec![]);
        assert!(ps.drums_fit, "a drum track opens in the Drums view");
        let rows = DrumRows::new(&notes(&st), ps.drums_hide);
        let snare = rows.row_pitch(38).unwrap() as f32;
        let q = at(&ps, 1.0, snare);
        click(&ctx, &mut st, &mut ps, q);
        let ns = notes(&st);
        assert_eq!(ns.len(), 1, "{ns:?}");
        assert_eq!(ns[0].pitch, 38);
        // And on the Closed Hat row, key 42.
        let hat = rows.row_pitch(42).unwrap() as f32;
        let q = at(&ps, 2.0, hat);
        click(&ctx, &mut st, &mut ps, q);
        assert!(notes(&st).iter().any(|n| n.pitch == 42));
    }

    #[test]
    fn switching_views_keeps_the_notes() {
        let (mut st, mut ps) = setup(true);
        let ctx = egui::Context::default();
        {
            let (ti, ci) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
            let n = |start, pitch| MidiNote {
                pitch,
                start,
                length: 0.25,
                velocity: 100,
                channel: 0,
                pan: 0.0,
                cents: 0.0,
            };
            st.session.tracks[ti].midi[ci].notes = vec![n(0.0, 36), n(1.0, 38), n(1.5, 42)];
        }
        let before = notes(&st);
        frame(&ctx, &mut st, &mut ps, vec![]);
        let (top, row) = (ps.top, ps.row);
        ps.view = Some(RollView::Keys);
        frame(&ctx, &mut st, &mut ps, vec![]);
        assert!(!ps.drums_fit);
        assert_eq!(notes(&st), before);
        ps.view = Some(RollView::Drums);
        ps.drums_hide = true;
        frame(&ctx, &mut st, &mut ps, vec![]);
        frame(&ctx, &mut st, &mut ps, vec![]);
        assert_eq!(notes(&st), before);
        assert!(ps.drums_fit);
        // Hidden rows: fewer of them, so taller (or as tall).
        assert!(ps.row >= row || ps.top == top);
    }

    /// A plug-in instrument track, not named as drums, with `key_map`.
    fn plugin_track(st: &mut State, name: &str, key_map: Option<&str>) {
        let (ti, _) = st.session.find_midi(st.piano_clip.unwrap()).unwrap();
        st.session.tracks[ti].instrument_plugin = Some(af2_core::EffectSlot {
            position: None,
            effect: "vst3:00".into(),
            values: Vec::new(),
            bypass: false,
            sidechain: None,
            data: Some(
                af2_core::plugin::PluginData {
                    name: name.into(),
                    key_map: key_map.map(str::to_string),
                    ..Default::default()
                }
                .to_json(),
            ),
            ext_id: None,
        });
    }

    #[test]
    fn a_plug_in_track_opens_in_keys_and_can_show_drums_by_its_key_map() {
        let (mut st, mut ps) = setup(false);
        plugin_track(&mut st, "Mystery Box", None);
        let ctx = egui::Context::default();
        frame(&ctx, &mut st, &mut ps, vec![]);
        assert!(!ps.drums_fit, "Keys by default");
        ps.view = Some(RollView::Drums);
        frame(&ctx, &mut st, &mut ps, vec![]);
        frame(&ctx, &mut st, &mut ps, vec![]);
        assert!(ps.drums_fit, "the Drums view shows");
        // With AD2's map picked, a hit on its top row, Flexi 3 Hit D, is
        // key 103 (off the GM map).
        plugin_track(&mut st, "Mystery Box", Some("ad2"));
        frame(&ctx, &mut st, &mut ps, vec![]);
        let rows = DrumRows::with_map(crate::drum_roll::KeyMap::Ad2, &notes(&st), ps.drums_hide);
        let q = at(&ps, 1.0, rows.row_pitch(103).unwrap() as f32);
        click(&ctx, &mut st, &mut ps, q);
        let ns = notes(&st);
        assert_eq!(ns.len(), 1);
        assert_eq!(ns[0].pitch, 103);
    }

    #[test]
    fn a_track_that_is_not_drums_has_no_drums_view() {
        let (mut st, mut ps) = setup(false);
        let ctx = egui::Context::default();
        ps.view = Some(RollView::Drums);
        frame(&ctx, &mut st, &mut ps, vec![]);
        frame(&ctx, &mut st, &mut ps, vec![]);
        assert!(!ps.drums_fit);
        // A click draws the piano key under it, not a drum row's.
        let p = (ps.top - 10.0).round();
        let q = at(&ps, 1.0, p);
        click(&ctx, &mut st, &mut ps, q);
        let ns = notes(&st);
        assert_eq!(ns.len(), 1);
        assert_eq!(ns[0].pitch as f32, p);
    }
}
