// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The heads-up level knob over the Waveform editor, as professional
//! editors have it: a small floating panel at the top of the waveform
//! with a level icon, a round knob, a "+0 dB" readout and a pin.
//!
//! Turning the knob (drag, the wheel over it, or a typed value after a
//! double-click) changes the level of the time selection, or of the whole
//! file when nothing is selected. While it turns the waveform is drawn
//! scaled by the level waiting to be applied (nothing is processed per
//! frame); on release it applies as one undo step ("Amplify +3.0 dB") and
//! the knob goes back to +0 dB. Like Amplify it may clip: the readout
//! turns red when the loudest sample would go over 0 dBFS.
//!
//! Pinned (the default) it stays up; unpinned it shows while the pointer
//! is over the editor view. It moves anywhere over the editor view: the
//! waveform, and the spectrum too when the spectral display is on. Its
//! grip moves it, and where it was left, the pin and View › Show HUD
//! are kept in level_hud.json beside the preferences.

use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Rounding, Sense, Shape, Stroke, Vec2};
use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::state::{data_dir, DocId, State};
use crate::theme::{c, ca, lerp, Theme};

/// The knob's travel, in dB.
pub const MIN_DB: f64 = -40.0;
pub const MAX_DB: f64 = 40.0;
/// Dragging moves this many dB a pixel (Shift: a tenth of it).
const DB_PER_PX: f64 = 0.1;
/// A wheel notch, in dB (Shift: 0.1 dB).
const DB_PER_NOTCH: f64 = 0.5;
/// After the last wheel notch the level applies once the wheel rests.
const WHEEL_REST: f64 = 0.6;
/// Smaller than this is no change.
const NOTHING: f64 = 0.05;

/// What is kept between runs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudPrefs {
    /// View › Show HUD.
    pub shown: bool,
    /// Pinned: stays up when the pointer leaves the waveform. On unless
    /// it was turned off (a level_hud.json without it reads as pinned).
    #[serde(default = "pinned_by_default")]
    pub pinned: bool,
    /// Moved by its grip from the top centre of the waveform (points).
    pub offset: [f32; 2],
}

impl Default for HudPrefs {
    fn default() -> Self {
        HudPrefs {
            shown: true,
            pinned: true,
            offset: [0.0, 0.0],
        }
    }
}

fn pinned_by_default() -> bool {
    true
}

impl HudPrefs {
    fn path() -> std::path::PathBuf {
        data_dir().join("level_hud.json")
    }

    pub fn load() -> HudPrefs {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), s);
        }
    }
}

/// The HUD's state: its preferences and the level waiting to apply.
#[derive(Debug, Clone, Default)]
pub struct LevelHud {
    pub prefs: HudPrefs,
    /// The level being dialled in (dB), shown on the waveform until it
    /// applies.
    pending_db: f64,
    /// The knob (or the readout) is held.
    held: bool,
    /// When the wheel last turned it (seconds since start).
    wheel_at: Option<f64>,
    /// The loudest sample of what it changes: (file, version, frames) and
    /// the peak (linear), so the clip hint costs nothing per frame.
    peak: Option<((DocId, u64, usize, usize), f32)>,
}

impl LevelHud {
    pub fn load() -> LevelHud {
        LevelHud {
            prefs: HudPrefs::load(),
            ..Default::default()
        }
    }

    /// The level waiting to apply, in dB (0: none).
    pub fn pending_db(&self) -> f64 {
        self.pending_db
    }

    /// The level waiting to apply as a gain, when there is one.
    pub fn pending_gain(&self) -> Option<f32> {
        (self.pending_db.abs() >= 1e-9).then(|| db_gain(self.pending_db))
    }

    /// Sets the level waiting to apply (within the knob's travel).
    pub fn set_pending(&mut self, db: f64) {
        self.pending_db = db.clamp(MIN_DB, MAX_DB);
    }

    pub fn set_shown(&mut self, on: bool) {
        if self.prefs.shown != on {
            self.prefs.shown = on;
            self.prefs.save();
        }
    }
}

fn db_gain(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

/// "+3.0 dB", "-1.5 dB", "+0 dB".
pub fn readout(db: f64) -> String {
    if db.abs() < NOTHING {
        "+0 dB".into()
    } else {
        format!("{db:+.1} dB")
    }
}

/// The undo name of a level change, in the interface's language.
pub fn label(db: f64) -> String {
    tr!("Amplify {0} dB", format!("{db:+.1}"))
}

/// Applies the HUD's waiting level to the selection (or the whole file)
/// as one undo step, and turns the knob back to +0 dB. True when the
/// audio changed.
pub fn release(st: &mut State) -> bool {
    let db = st.level_hud.pending_db;
    st.level_hud.pending_db = 0.0;
    st.level_hud.held = false;
    st.level_hud.wheel_at = None;
    apply(st, db)
}

/// Changes the level of the channels switched on, over the selection (or
/// the whole file), by `db`, as one undo step. Lets it clip, as Amplify
/// does.
pub fn apply(st: &mut State, db: f64) -> bool {
    if db.abs() < NOTHING || !db.is_finite() {
        return false;
    }
    let fft = crate::spectral_select::edit_fft(st);
    let Some(doc) = st.doc_mut() else {
        return false;
    };
    let r = doc.fx_target(fft);
    if r.is_empty() {
        return false;
    }
    let g = db_gain(db);
    if doc.spectral_area().is_some() {
        // A spectral selection: only the sounds it covers.
        let mut seg = doc.buf.slice(r);
        for ch in &mut seg.channels {
            for x in ch.iter_mut() {
                *x *= g;
            }
        }
        let Some(b) = doc.fx_merge(r, &seg, fft) else {
            return false;
        };
        doc.set_buffer_on(&label(db), b);
        return true;
    }
    let mut b = (*doc.buf).clone();
    for ch in doc.chans.on() {
        if let Some(data) = b.channels.get_mut(ch) {
            let end = r.end.min(data.len());
            for x in &mut data[r.start.min(end)..end] {
                *x *= g;
            }
        }
    }
    doc.set_buffer_on(&label(db), b);
    true
}

/// The loudest sample (linear) of what the HUD changes, from the cached
/// peaks, kept until the file or the selection changes.
fn peak(st: &mut State) -> f32 {
    let fft = crate::spectral_select::edit_fft(st);
    let Some(d) = st.doc() else { return 0.0 };
    let r = d.fx_target(fft);
    let key = (d.id, d.version, r.start, r.end);
    if let Some((k, p)) = st.level_hud.peak {
        if k == key {
            return p;
        }
    }
    let mut p = 0.0f32;
    for ch in d.chans.on() {
        if let Some(data) = d.buf.channels.get(ch) {
            let (lo, hi) = d.peaks.range(data, ch, r.start, r.end);
            if lo <= hi {
                p = p.max(lo.abs()).max(hi.abs());
            }
        }
    }
    st.level_hud.peak = Some((key, p));
    p
}

/// Whether the waiting level would take the loudest sample over 0 dBFS.
pub fn would_clip(st: &mut State) -> bool {
    match st.level_hud.pending_gain() {
        Some(g) => peak(st) * g > 1.0,
        None => false,
    }
}

/// The panel's size (points).
const SIZE: Vec2 = vec2(146.0, 34.0);
/// Where the knob's centre is from the panel's left edge.
const KNOB_X: f32 = 49.0;

fn id() -> egui::Id {
    egui::Id::new("af2-level-hud")
}

/// Draws the HUD over `wave` (the editor view: the waveform lanes, with
/// the spectrum below them when it shows) and handles it. Call
/// before the waveform draws, so it shows this frame's level, and before
/// the editor reads the wheel (the HUD takes the wheel over it).
pub fn show(ctx: &egui::Context, st: &mut State, wave: Rect, th: &Theme) {
    let hud = &st.level_hud;
    if !hud.prefs.shown
        || st.doc().is_none()
        || wave.width() < SIZE.x + 20.0
        || wave.height() < SIZE.y + 10.0
    {
        return;
    }
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let over_wave = pointer.is_some_and(|p| wave.contains(p));
    let busy = hud.held || hud.wheel_at.is_some() || hud.pending_gain().is_some();
    let editing = ctx.data(|d| d.get_temp::<String>(id().with("type")).is_some());
    if !(hud.prefs.pinned || over_wave || busy || editing) {
        return;
    }
    let now = ctx.input(|i| i.time);
    let clip = would_clip(st);
    let off = st.level_hud.prefs.offset;
    let anchor = pos2(wave.center().x + off[0], wave.top() + 8.0 + off[1]);
    let mut moved: Option<Vec2> = None;
    let mut grip_done = false;
    let mut pin_clicked = false;
    let mut db = st.level_hud.pending_db();
    let mut held = false;
    let mut typed: Option<f64> = None;
    let mut wheeled = false;
    let mut released = false;
    egui::Area::new(id())
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(anchor)
        .constrain_to(wave)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(SIZE, Sense::hover());
            panel(ui.painter(), rect, th);
            let mid = rect.center().y;
            // The grip.
            let grip = Rect::from_center_size(pos2(rect.left() + 8.0, mid), vec2(11.0, SIZE.y - 8.0));
            let g = ui.interact(grip, id().with("grip"), Sense::drag());
            if g.dragged() {
                moved = Some(g.drag_delta());
            }
            grip_done = g.drag_stopped();
            if g.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else if g.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            grip_dots(ui.painter(), grip, th, g.hovered() || g.dragged());
            let _ = g.on_hover_text(tr("Drag to move the HUD"));
            // The level icon.
            level_icon(ui.painter(), pos2(rect.left() + 25.0, mid), th);
            // The knob.
            let kr = Rect::from_center_size(pos2(rect.left() + KNOB_X, mid), vec2(28.0, 28.0));
            let k = ui.interact(kr, id().with("knob"), Sense::click_and_drag());
            if k.double_clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(id().with("type"), format!("{db:.1}")));
            } else if k.dragged() {
                held = true;
                let fine = ui.input(|i| i.modifiers.shift);
                let d = k.drag_delta();
                let px = (d.x - d.y) as f64;
                db += px * DB_PER_PX * if fine { 0.1 } else { 1.0 };
            }
            if k.drag_stopped() {
                released = true;
            }
            // The readout (double-click to type).
            let br = Rect::from_center_size(pos2(rect.left() + 96.0, mid), vec2(54.0, 18.0));
            let b = readout_box(ui, br, db, clip, th, &mut typed);
            if b.double_clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(id().with("type"), format!("{db:.1}")));
            }
            // The wheel over the knob or the readout.
            if k.hovered() || b.hovered() {
                let (dy, fine) = ui.input(|i| (i.raw_scroll_delta.y, i.modifiers.shift));
                if dy != 0.0 {
                    db += dy.signum() as f64 * if fine { 0.1 } else { DB_PER_NOTCH };
                    wheeled = true;
                }
                // The editor under the HUD must not zoom with it.
                ui.input_mut(|i| {
                    i.raw_scroll_delta = Vec2::ZERO;
                    i.smooth_scroll_delta = Vec2::ZERO;
                });
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            knob(ui.painter(), kr, db, th, k.hovered() || k.dragged());
            let tip = "Level of the selection (or the whole file): drag, or turn the wheel (Shift: fine). Double-click to type a value. Applies on release as one undo step.";
            let _ = k.on_hover_text(tip);
            // The pin.
            let pr = Rect::from_center_size(pos2(rect.right() - 12.0, mid), vec2(18.0, 18.0));
            let p = ui.interact(pr, id().with("pin"), Sense::click());
            pin_clicked = p.clicked();
            pin_icon(ui.painter(), pr, st.level_hud.prefs.pinned, p.hovered(), th);
            let _ = p.on_hover_text(if st.level_hud.prefs.pinned {
                "Pinned: the HUD stays up. Click to show it only while the pointer is over the waveform."
            } else {
                "Pin the HUD so it stays up"
            });
        });
    let hud = &mut st.level_hud;
    if let Some(d) = moved {
        let max_x = ((wave.width() - SIZE.x) / 2.0).max(0.0);
        let max_y = (wave.height() - SIZE.y - 8.0).max(0.0);
        hud.prefs.offset = [
            (hud.prefs.offset[0] + d.x).clamp(-max_x, max_x),
            (hud.prefs.offset[1] + d.y).clamp(-8.0, max_y),
        ];
    }
    if grip_done {
        hud.prefs.save();
    }
    if pin_clicked {
        hud.prefs.pinned = !hud.prefs.pinned;
        hud.prefs.save();
    }
    hud.set_pending(db);
    if wheeled {
        hud.wheel_at = Some(now);
    }
    if held {
        hud.held = true;
    }
    let rested = hud
        .wheel_at
        .is_some_and(|t| now - t >= WHEEL_REST && !hud.held);
    if hud.wheel_at.is_some() && !rested {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    if let Some(v) = typed {
        hud.set_pending(v);
        release(st);
    } else if released || (st.level_hud.held && !held) || rested {
        release(st);
    }
}

/// The glass card behind the HUD, in the theme's panel colours.
fn panel(p: &egui::Painter, r: Rect, th: &Theme) {
    let round = Rounding::same(if th.bevel.is_some() {
        0.0
    } else {
        th.rounding.max(4.0)
    });
    p.rect_filled(
        r.translate(vec2(0.0, 2.0)),
        round,
        Color32::from_black_alpha(70),
    );
    p.rect_filled(r, round, ca(th.panel_raised, 236));
    if th.bevel.is_some() {
        crate::skin::bevel(p, r, th, false);
    } else {
        p.rect_stroke(r, round, Stroke::new(1.0_f32, ca(th.border, 230)));
    }
}

fn grip_dots(p: &egui::Painter, r: Rect, th: &Theme, hot: bool) {
    let col = ca(if hot { th.accent } else { th.text_dim }, 200);
    for row in 0..4 {
        for k in 0..2 {
            let at = pos2(
                r.center().x - 2.5 + 5.0 * k as f32,
                r.center().y - 7.5 + 5.0 * row as f32,
            );
            p.circle_filled(at, 1.2, col);
        }
    }
}

/// A speaker with two waves: level.
fn level_icon(p: &egui::Painter, ctr: Pos2, th: &Theme) {
    let col = c(th.text_dim);
    let s = Stroke::new(1.3_f32, col);
    let body = [
        ctr + vec2(-7.0, -2.5),
        ctr + vec2(-4.0, -2.5),
        ctr + vec2(0.0, -6.0),
        ctr + vec2(0.0, 6.0),
        ctr + vec2(-4.0, 2.5),
        ctr + vec2(-7.0, 2.5),
    ];
    p.add(Shape::convex_polygon(body.to_vec(), col, Stroke::NONE));
    for (r, a) in [(4.0f32, 0.9f32), (7.5, 0.75)] {
        let pts: Vec<Pos2> = (0..=8)
            .map(|k| {
                let t = -a + 2.0 * a * k as f32 / 8.0;
                ctr + vec2(1.0 + r * t.cos(), r * t.sin())
            })
            .collect();
        p.add(Shape::line(pts, s));
    }
}

/// A compact dial in the style of [`crate::widgets::knob`]: the arc lit
/// from 0 dB to the level, a cap and a lit pointer.
fn knob(p: &egui::Painter, r: Rect, db: f64, th: &Theme, hot: bool) {
    let ctr = r.center();
    let rad = r.width() * 0.5 - 2.0;
    let a0 = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let at = |f: f32, rr: f32| {
        let a = a0 + sweep * f;
        ctr + vec2(a.cos(), a.sin()) * rr
    };
    let pos = |v: f64| ((v - MIN_DB) / (MAX_DB - MIN_DB)).clamp(0.0, 1.0) as f32;
    let arc = |from: f32, to: f32, rr: f32| -> Vec<Pos2> {
        (0..=24)
            .map(|k| at(from + (to - from) * k as f32 / 24.0, rr))
            .collect()
    };
    p.add(Shape::line(
        arc(0.0, 1.0, rad),
        Stroke::new(2.0_f32, ca(th.border, 200)),
    ));
    let (f, f0) = (pos(db), pos(0.0));
    let (a, b) = if f >= f0 { (f0, f) } else { (f, f0) };
    if b - a > 1e-3 {
        if th.dark && th.glow > 0.0 {
            p.add(Shape::line(
                arc(a, b, rad),
                Stroke::new(5.0_f32, ca(th.accent, (30.0 * th.glow) as u8)),
            ));
        }
        p.add(Shape::line(
            arc(a, b, rad),
            Stroke::new(2.5_f32, c(th.accent)),
        ));
    }
    // The 0 dB tick at the top.
    p.line_segment(
        [at(f0, rad + 1.0), at(f0, rad + 3.5)],
        Stroke::new(1.0_f32, ca(th.text_dim, 200)),
    );
    p.circle_filled(
        ctr + vec2(0.5, 1.5),
        rad - 3.0,
        Color32::from_black_alpha(80),
    );
    p.circle_filled(ctr, rad - 3.0, lerp(th.panel, th.background, 0.5));
    p.circle_stroke(ctr, rad - 3.0, Stroke::new(1.0_f32, ca(th.border, 230)));
    let cap = (rad - 3.0) * 0.72;
    p.circle_filled(
        ctr,
        cap,
        lerp(th.panel_raised, th.text, if hot { 0.16 } else { 0.08 }),
    );
    if th.bevel.is_some() {
        p.circle_stroke(ctr, cap, Stroke::new(1.0_f32, ca(th.text, 90)));
    }
    p.line_segment(
        [at(f, cap * 0.2), at(f, rad - 4.0)],
        Stroke::new(2.0_f32, c(th.accent)),
    );
    if hot && th.glow > 0.0 {
        p.circle_stroke(
            ctr,
            rad + 1.0,
            Stroke::new(2.0_f32, ca(th.accent, (40.0 * th.glow) as u8)),
        );
    }
}

/// The readout, recessed like [`crate::widgets::value_box`], red when
/// the level would clip. Double-clicked it takes a typed value: Enter
/// sets it (into `typed`), Escape leaves.
fn readout_box(
    ui: &mut egui::Ui,
    r: Rect,
    db: f64,
    clip: bool,
    th: &Theme,
    typed: &mut Option<f64>,
) -> egui::Response {
    let tid = id().with("type");
    let editing: Option<String> = ui.ctx().data(|d| d.get_temp(tid));
    if let Some(mut text) = editing {
        let resp = ui.put(
            r,
            egui::TextEdit::singleline(&mut text)
                .horizontal_align(egui::Align::Center)
                .font(FontId::proportional(10.0)),
        );
        let (enter, esc) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if esc {
            ui.ctx().data_mut(|d| d.remove::<String>(tid));
        } else if enter || resp.lost_focus() {
            ui.ctx().data_mut(|d| d.remove::<String>(tid));
            if let Some(v) = crate::widgets::parse_value(&text) {
                *typed = Some(v.clamp(MIN_DB, MAX_DB));
            }
        } else {
            resp.request_focus();
            ui.ctx().data_mut(|d| d.insert_temp(tid, text));
        }
        return resp;
    }
    let resp = ui.interact(r, id().with("readout"), Sense::click());
    let p = ui.painter();
    let square = th.bevel.is_some();
    let round = Rounding::same(if square { 0.0 } else { 2.0 });
    p.rect_filled(r, round, c(th.wave_background));
    if square {
        crate::skin::bevel(p, r, th, true);
    } else {
        let edge = if clip {
            c(th.meter_high)
        } else if resp.hovered() {
            c(th.accent)
        } else {
            ca(th.border, 230)
        };
        p.rect_stroke(r, round, Stroke::new(1.0_f32, edge));
    }
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        readout(db),
        FontId::monospace(10.0),
        if clip {
            c(th.meter_high)
        } else {
            // The accent where it reads on the readout's ground, else the
            // waveform's colour, else the theme's text.
            c(crate::theme::readable(
                &[th.wave_background],
                &[th.accent, th.wave_centre, th.text, th.panel],
                crate::theme::READ_TEXT,
            ))
        },
    );
    let tip = if clip {
        "Over 0 dBFS: the loudest part will clip. Turn it down, or Normalize instead."
    } else {
        "Double-click to type a level"
    };
    resp.on_hover_text(tip)
}

/// A map pin, upright and lit when pinned, leaning when not.
fn pin_icon(p: &egui::Painter, r: Rect, pinned: bool, hot: bool, th: &Theme) {
    let col = if pinned {
        c(th.accent)
    } else if hot {
        c(th.text)
    } else {
        c(th.text_dim)
    };
    if pinned || hot {
        p.rect_filled(
            r,
            Rounding::same(3.0),
            ca(th.accent, if pinned { 40 } else { 20 }),
        );
    }
    let lean = if pinned { 0.0 } else { 0.5f32 };
    let (s, co) = (lean.sin(), lean.cos());
    let rot = |v: Vec2| r.center() + vec2(v.x * co - v.y * s, v.x * s + v.y * co);
    let head = rot(vec2(0.0, -3.0));
    p.circle_filled(head, 3.6, col);
    p.line_segment(
        [rot(vec2(0.0, 0.0)), rot(vec2(0.0, 7.0))],
        Stroke::new(1.5_f32, col),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_core::AudioBuffer;
    use egui::{Event, PointerButton};

    fn file(st: &mut State) {
        let mut b = AudioBuffer::new(48_000, 2, 48_000);
        for ch in &mut b.channels {
            ch.fill(0.25);
        }
        let id = st.add_doc("hud.wav".into(), None, b);
        st.current = Some(id);
        st.mode = crate::state::Mode::Waveform;
        st.doc_mut().unwrap().spectral = false;
    }

    fn db_of(x: f32) -> f64 {
        20.0 * (x as f64 / 0.25).log10()
    }

    #[test]
    fn setting_the_level_changes_the_selection_by_that_much_as_one_step() {
        let mut st = State::new();
        file(&mut st);
        st.doc_mut().unwrap().sel = Some((0.25, 0.5));
        let steps = st.doc().unwrap().history.labels().count();
        st.level_hud.set_pending(6.0);
        // Pending: shown, not applied.
        assert!(st.level_hud.pending_gain().is_some());
        assert_eq!(st.doc().unwrap().buf.channels[0][20_000], 0.25);
        assert!(release(&mut st));
        let d = st.doc().unwrap();
        // Inside the selection: +6 dB, both channels.
        for ch in 0..2 {
            assert!((db_of(d.buf.channels[ch][13_000]) - 6.0).abs() < 1e-4);
            assert!((db_of(d.buf.channels[ch][23_999]) - 6.0).abs() < 1e-4);
            // Outside it: untouched.
            assert_eq!(d.buf.channels[ch][11_999], 0.25);
            assert_eq!(d.buf.channels[ch][24_000], 0.25);
        }
        assert_eq!(d.history.labels().count(), steps + 1, "one undo step");
        assert_eq!(d.history.undo_label(), Some("Amplify +6.0 dB"));
        // The knob is back at +0 dB.
        assert_eq!(st.level_hud.pending_db(), 0.0);
        assert_eq!(readout(st.level_hud.pending_db()), "+0 dB");
        // Undo brings the audio back in one go.
        st.undo();
        assert_eq!(st.doc().unwrap().buf.channels[0][13_000], 0.25);
    }

    #[test]
    fn no_selection_changes_the_whole_file_and_it_may_clip() {
        let mut st = State::new();
        file(&mut st);
        st.level_hud.set_pending(18.0);
        // 0.25 (-12 dBFS) up 18 dB goes over 0 dBFS: the hint shows.
        assert!(would_clip(&mut st));
        release(&mut st);
        let d = st.doc().unwrap();
        assert!(d.buf.channels[1][0] > 1.0, "let to clip, as Amplify does");
        assert!((db_of(d.buf.channels[1][47_999]) - 18.0).abs() < 1e-4);
        // Nothing waiting: nothing to apply, no step.
        let steps = d.history.labels().count();
        assert!(!release(&mut st));
        assert_eq!(st.doc().unwrap().history.labels().count(), steps);
        assert!(!would_clip(&mut st));
    }

    #[test]
    fn readouts_and_labels() {
        assert_eq!(readout(0.0), "+0 dB");
        assert_eq!(readout(3.0), "+3.0 dB");
        assert_eq!(readout(-1.25), "-1.2 dB");
        assert_eq!(label(3.0), "Amplify +3.0 dB");
        assert!(HudPrefs::default().shown, "on by default");
    }

    fn run(
        ctx: &egui::Context,
        st: &mut State,
        caches: &mut crate::ui::Caches,
        events: Vec<Event>,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| crate::waveform::editor(ui, st, caches));
        });
    }

    #[test]
    fn dragging_the_knob_shows_the_level_and_applies_it_on_release() {
        let ctx = egui::Context::default();
        let mut st = State::new();
        st.level_hud.prefs = HudPrefs::default();
        file(&mut st);
        st.doc_mut().unwrap().sel = Some((0.5, 1.0));
        let mut caches = crate::ui::Caches::default();
        // Over the waveform: the HUD shows at its top centre.
        run(
            &ctx,
            &mut st,
            &mut caches,
            vec![Event::PointerMoved(pos2(800.0, 300.0))],
        );
        run(
            &ctx,
            &mut st,
            &mut caches,
            vec![Event::PointerMoved(pos2(800.0, 300.0))],
        );
        let area = ctx.memory(|m| m.area_rect(id())).expect("the HUD is up");
        let at = pos2(area.left() + KNOB_X, area.center().y);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        run(&ctx, &mut st, &mut caches, vec![Event::PointerMoved(at)]);
        run(&ctx, &mut st, &mut caches, vec![press(at, true)]);
        // Up 30 px: +3 dB.
        for k in 1..=6 {
            run(
                &ctx,
                &mut st,
                &mut caches,
                vec![Event::PointerMoved(at - vec2(0.0, 5.0 * k as f32))],
            );
        }
        let shown = st.level_hud.pending_db();
        assert!(shown > 1.0, "dialled in while held: {shown}");
        // Not applied yet: only drawn.
        assert_eq!(st.doc().unwrap().buf.channels[0][36_000], 0.25);
        let end = at - vec2(0.0, 30.0);
        run(&ctx, &mut st, &mut caches, vec![press(end, false)]);
        run(&ctx, &mut st, &mut caches, vec![]);
        let d = st.doc().unwrap();
        let got = db_of(d.buf.channels[0][36_000]);
        assert!(
            (got - shown).abs() < 0.11,
            "applied {got} dB, showed {shown}"
        );
        assert_eq!(d.buf.channels[0][23_999], 0.25, "outside the selection");
        assert_eq!(d.history.undo_label(), Some(label(shown).as_str()));
        assert_eq!(st.level_hud.pending_db(), 0.0, "back to +0 dB");
    }

    #[test]
    fn pinned_unless_turned_off() {
        assert!(HudPrefs::default().pinned);
        let p: HudPrefs = serde_json::from_str(r#"{"shown":true,"offset":[3.0,4.0]}"#).unwrap();
        assert!(p.pinned, "never set: pinned");
        assert_eq!(p.offset, [3.0, 4.0]);
        let p: HudPrefs = serde_json::from_str(r#"{"pinned":false}"#).unwrap();
        assert!(!p.pinned, "turned off stays off");
    }

    #[test]
    fn it_moves_over_the_spectrum_too() {
        let ctx = egui::Context::default();
        let mut st = State::new();
        st.level_hud.prefs = HudPrefs::default();
        file(&mut st);
        st.doc_mut().unwrap().spectral = true;
        let mut caches = crate::ui::Caches::default();
        // Pinned by default: up without the pointer over the editor.
        run(&ctx, &mut st, &mut caches, vec![]);
        run(&ctx, &mut st, &mut caches, vec![]);
        let area = ctx.memory(|m| m.area_rect(id())).expect("the HUD is up");
        // The waveform is the top half (to y = 470), the spectrum below.
        assert!(area.bottom() < 470.0, "{area:?}");
        let at = pos2(area.left() + 8.0, area.center().y);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        run(&ctx, &mut st, &mut caches, vec![Event::PointerMoved(at)]);
        run(&ctx, &mut st, &mut caches, vec![press(at, true)]);
        for k in 1..=30 {
            run(
                &ctx,
                &mut st,
                &mut caches,
                vec![Event::PointerMoved(at + vec2(0.0, 20.0 * k as f32))],
            );
        }
        run(
            &ctx,
            &mut st,
            &mut caches,
            vec![press(at + vec2(0.0, 600.0), false)],
        );
        run(&ctx, &mut st, &mut caches, vec![]);
        let area = ctx.memory(|m| m.area_rect(id())).expect("the HUD is up");
        assert!(area.top() > 480.0, "over the spectrum: {area:?}");
        assert!(area.bottom() <= 900.5, "inside the editor: {area:?}");
    }
}
