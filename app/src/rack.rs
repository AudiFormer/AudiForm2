// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Effects Rack: sixteen numbered slots for a track, a bus, the master,
//! a single clip or (in the Waveform editor) the open file. Each slot has a power
//! button and opens its effect in a window of its own; slots drag to a new
//! place in the order. Under the slots: the rack's power, input and output
//! gain and dry/wet mix. Rack presets save and load whole chains.

use egui::{pos2, vec2, Align2, FontId, Rect, RichText, Rounding, Sense, Stroke};

use af2_core::session::CHAIN_SLOTS;
use af2_core::{Clip, ClipId, EffectSlot, Rack, TrackKind};
use af2_engine::MASTER;

use crate::i18n::{mark, tr};
use crate::state::{data_dir, Mode, State};
use crate::theme::{c, ca, Theme};

/// The rack of the open file in the Waveform editor (applied, not live).
pub const FILE: u16 = u16::MAX - 1;
/// The effect opened from the Effects menu in the Waveform editor: one at
/// a time, in no rack, heard before the file's rack until it is applied,
/// added to the rack or closed.
pub const MENU: u16 = u16::MAX - 2;
/// Clip racks: targets from here up to [`MENU`] each name one clip (by
/// [`clip_target`]); track indexes stay below.
pub const CLIP_BASE: u16 = 0x8000;

/// Which rack the panel shows in the Multitrack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RackTab {
    /// The selected clip's own rack.
    Clip,
    #[default]
    Track,
    Master,
}

/// Whether a rack target is the open file's: its rack, or the effect open
/// from the menu. (Neither is part of the session.)
pub fn in_file(target: u16) -> bool {
    target == FILE || target == MENU
}

/// Whether a rack target names a clip.
pub fn is_clip(target: u16) -> bool {
    (CLIP_BASE..MENU).contains(&target)
}

/// The rack target of clip `id`: the same one for as long as the app
/// runs, so its effect windows stay with it through edits and undo.
pub fn clip_target(st: &State, id: ClipId) -> u16 {
    let mut list = st.clip_targets.borrow_mut();
    let k = list.iter().position(|c| *c == id).unwrap_or_else(|| {
        list.push(id);
        list.len() - 1
    });
    CLIP_BASE + (k as u16).min(MENU - CLIP_BASE - 1)
}

/// The clip a rack target names.
pub fn clip_of(st: &State, target: u16) -> Option<ClipId> {
    if !is_clip(target) {
        return None;
    }
    st.clip_targets
        .borrow()
        .get((target - CLIP_BASE) as usize)
        .copied()
}

fn clip_ref(st: &State, target: u16) -> Option<&Clip> {
    let (ti, ci) = st.session.find_clip(clip_of(st, target)?)?;
    Some(&st.session.tracks[ti].clips[ci])
}

pub fn clip_mut(st: &mut State, target: u16) -> Option<&mut Clip> {
    let (ti, ci) = st.session.find_clip(clip_of(st, target)?)?;
    Some(&mut st.session.tracks[ti].clips[ci])
}

/// A clip rack's slots.
pub fn clip_chain(st: &State, target: u16) -> Option<&Vec<EffectSlot>> {
    clip_ref(st, target).map(|c| &c.props.chain)
}

/// The slots of a rack.
/// An effect being dragged: from which rack (a rack target) and slot.
/// The Effects panel's rack and the track headers' FX lists both carry
/// and take it, so an effect drags between them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FxDrag {
    pub target: u16,
    pub slot: usize,
}

/// A copy of the dragged slot as it is now (a plug-in's settings read
/// from its running copy), to go in as a new slot: its file id cleared,
/// and a plug-in gets a running copy of its own on the next frame.
pub fn slot_copy(st: &mut State, from: FxDrag) -> Option<EffectSlot> {
    crate::plugins::capture_all(st);
    let mut s = chain_of(st, from.target)?.get(from.slot)?.clone();
    s.position = None;
    s.ext_id = None;
    Some(s)
}

/// Whether Alt is held: a drag in one rack then copies instead of moving.
pub fn cloning(ui: &egui::Ui) -> bool {
    ui.input(|i| i.modifiers.alt)
}

pub fn chain_of(st: &mut State, target: u16) -> Option<&mut Vec<EffectSlot>> {
    if target == MENU {
        Some(&mut st.menu_fx)
    } else if target == FILE {
        Some(&mut st.file_chain)
    } else {
        st.chain_mut(target)
    }
}

fn chain_ref(st: &State, target: u16) -> Option<&Vec<EffectSlot>> {
    match target {
        FILE => Some(&st.file_chain),
        MENU => Some(&st.menu_fx),
        MASTER => Some(&st.session.master_chain),
        t if is_clip(t) => clip_chain(st, t),
        i => st.session.tracks.get(i as usize).map(|t| &t.chain),
    }
}

fn rack_of(st: &mut State, target: u16) -> Option<&mut Rack> {
    match target {
        FILE => Some(&mut st.file_rack),
        MENU => None,
        MASTER => Some(&mut st.session.master_rack),
        t if is_clip(t) => clip_mut(st, t).map(|c| &mut c.props.rack),
        i => st.session.tracks.get_mut(i as usize).map(|t| &mut t.rack),
    }
}

fn rack_ref(st: &State, target: u16) -> Rack {
    match target {
        FILE => st.file_rack,
        MENU => Rack::default(),
        MASTER => st.session.master_rack,
        t if is_clip(t) => clip_ref(st, t).map(|c| c.props.rack).unwrap_or_default(),
        i => st
            .session
            .tracks
            .get(i as usize)
            .map(|t| t.rack)
            .unwrap_or_default(),
    }
}

/// What a rack is called in titles.
pub fn target_name(st: &State, target: u16) -> String {
    match target {
        FILE | MENU => st.doc().map_or("No file".into(), |d| d.name.clone()),
        MASTER => "Master".into(),
        t if is_clip(t) => clip_ref(st, t).map_or("(clip gone)".into(), |c| c.name.clone()),
        i => st
            .session
            .tracks
            .get(i as usize)
            .map_or("?".into(), |t| t.name.clone()),
    }
}

/// The rack the panel shows now.
pub fn current_target(st: &State) -> Option<u16> {
    if st.mode == Mode::Waveform {
        return Some(FILE);
    }
    match st.rack_tab {
        // The Master row picked (no track picked since).
        RackTab::Master if st.selected_track.is_none() => Some(MASTER),
        RackTab::Master => st
            .selected_track
            .and_then(|id| st.session.track_index(id))
            .map(|i| i as u16),
        RackTab::Clip => st
            .selected_clip
            .filter(|id| st.session.find_clip(*id).is_some())
            .map(|id| clip_target(st, id)),
        RackTab::Track => st
            .selected_track
            .and_then(|id| st.session.track_index(id))
            .or((!st.session.tracks.is_empty()).then_some(0))
            .map(|i| i as u16),
    }
}

/// A rack edit is done: one undo step (session racks) and the mix hears it.
fn structural(st: &mut State, target: u16, label: &str, before: af2_core::Session) {
    if !in_file(target) {
        st.commit_session(label, before);
    }
}

/// Opens (or brings back) a slot's window.
/// A plug-in with a window of its own opens just that window (its power
/// and presets are in the slot's right-click menu); other slots open
/// Audiform's window. Every way of opening a slot comes here.
pub fn open_window(st: &mut State, target: u16, slot: usize) {
    if crate::plugins::opens_own_window(st, target, slot) {
        crate::plugins::open_editor(st, target, slot);
        return;
    }
    if !st.fx_windows.contains(&(target, slot)) {
        st.fx_windows.push((target, slot));
    }
    crate::plugins::open_editor(st, target, slot);
}

/// A slot's name as the rack shows it.
/// How far (points) a slot's name must be pulled before it lifts to move.
const SLOT_DRAG_PX: f32 = 8.0;

pub fn slot_name(s: &EffectSlot) -> String {
    if af2_core::plugin::is_plugin(&s.effect) {
        crate::plugins::slot_name(s)
    } else {
        crate::fx::name(&s.effect)
    }
}

/// Removes the effect in the rack row last clicked (the Delete key after
/// a click on it). False when that row holds none.
pub fn delete_picked(st: &mut State) -> bool {
    let Some((target, row)) = st.rack_row else {
        return false;
    };
    let Some(i) = chain_ref(st, target).and_then(|c| rows(c)[row.min(CHAIN_SLOTS - 1)]) else {
        return false;
    };
    let before = st.session.clone();
    if let Some(c) = chain_of(st, target) {
        c.remove(i);
    }
    remap_windows(st, target, i, None);
    structural(st, target, "Remove effect", before);
    true
}

/// Window indexes follow a slot that moved from `from` to `to`, and close
/// for a slot that went (`to` None).
pub(crate) fn remap_windows(st: &mut State, target: u16, from: usize, to: Option<usize>) {
    st.fx_windows.retain_mut(|(t, s)| {
        if *t != target {
            return true;
        }
        match to {
            None => {
                if *s == from {
                    return false;
                }
                if *s > from {
                    *s -= 1;
                }
            }
            Some(to) => {
                if *s == from {
                    *s = to;
                } else if from < to && *s > from && *s <= to {
                    *s -= 1;
                } else if to < from && *s >= to && *s < from {
                    *s += 1;
                }
            }
        }
        true
    });
}

/// The colour heading a rack: its track's, or a clip's own (else its
/// track's). None for the master and a file.
fn target_colour(st: &State, target: u16) -> Option<egui::Color32> {
    let rgb = |v: [u8; 3]| egui::Color32::from_rgb(v[0], v[1], v[2]);
    match target {
        FILE | MASTER => None,
        t if is_clip(t) => {
            let id = clip_of(st, t)?;
            let (ti, ci) = st.session.find_clip(id)?;
            let tr = &st.session.tracks[ti];
            Some(rgb(tr.clips[ci].props.color.unwrap_or(tr.color)))
        }
        i => st.session.tracks.get(i as usize).map(|t| rgb(t.color)),
    }
}

/// The Effects tab.
pub fn panel(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    // A click here gives the rack the Delete key; a click anywhere else
    // (or on a window over it) takes it back.
    {
        let area = ui.max_rect().intersect(ui.clip_rect());
        let layer = ui.layer_id();
        if let Some(q) = ui.input(|i| i.pointer.press_origin().filter(|_| i.pointer.any_pressed())) {
            st.rack_focus =
                area.contains(q) && ui.ctx().layer_id_at(q).map_or(true, |l| l == layer);
        }
    }
    if st.mode == Mode::Multitrack {
        ui.horizontal(|ui| {
            let w = ui.available_width();
            ui.add_space(((w - 250.0) / 2.0).max(0.0));
            if ui
                .selectable_label(
                    st.rack_tab == RackTab::Clip,
                    th.tab_text(st.rack_tab == RackTab::Clip, tr("Clip Effects")),
                )
                .on_hover_text(tr("The selected clip's own effects, before its track's"))
                .clicked()
            {
                st.rack_tab = RackTab::Clip;
            }
            // The Master is a track here: picked by its row, shown
            // under Track Effects.
            let on = matches!(st.rack_tab, RackTab::Track | RackTab::Master);
            if ui
                .selectable_label(on, th.tab_text(on, tr("Track Effects")))
                .on_hover_text(tr("The picked track's effects (click the Master row for the master's)"))
                .clicked()
                && !on
            {
                st.rack_tab = if st.selected_track.is_none() && st.master_picked() {
                    RackTab::Master
                } else {
                    RackTab::Track
                };
            }
        });
    }
    if let Some(col) = current_target(st).and_then(|t| target_colour(st, t)) {
        let r = ui.available_rect_before_wrap();
        ui.painter().hline(r.x_range(), r.top(), egui::Stroke::new(2.0_f32, col));
        ui.add_space(3.0);
    }
    let Some(target) = current_target(st) else {
        ui.add_space(8.0);
        let what = if st.rack_tab == RackTab::Clip {
            "Select an audio clip to see its own effects rack."
        } else {
            "Select a track to see its effects rack."
        };
        ui.label(RichText::new(what).color(c(th.text_dim)));
        return;
    };
    // Laid out as the leading editor's rack: presets and the target on
    // top, the sixteen rows filling the middle, levels, mix and the rack's
    // power fixed along the bottom. Everything keeps to the panel's width.
    // The panel's frame covers its last few pixels on the right.
    let w0 = (ui.available_width() - 14.0).max(160.0);
    ui.set_max_width(w0);
    egui::TopBottomPanel::bottom(egui::Id::new(("rack-bottom", target)))
        .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(0.0, 4.0)))
        .show_separator_line(true)
        .show_inside(ui, |ui| {
            ui.allocate_ui(vec2(w0, 200.0), |ui| rack_controls(ui, st, target, &th));
            if in_file(target) {
                file_apply(ui, st, &th);
            }
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::none())
        .show_inside(ui, |ui| {
            ui.set_max_width(w0);
            ui.allocate_ui(vec2(w0, 24.0), |ui| presets_row(ui, st, target, &th));
            let kind = tr(match target {
                FILE => mark("File"),
                MASTER => mark("Mix"),
                t if is_clip(t) => mark("Clip"),
                i => match st.session.tracks.get(i as usize).map(|t| t.kind) {
                    Some(TrackKind::Bus) => mark("Bus"),
                    _ => mark("Track"),
                },
            });
            let text = RichText::new(format!("{kind}: {}", target_name(st, target))).strong();
            match target_colour(st, target) {
                // The track's (or clip's) colour heads its rack, as on its
                // header in the session: which rack this is, at a glance.
                Some(col) => {
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), egui::Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(rect, 3.0, col.gamma_multiply(0.38));
                    p.rect_filled(
                        egui::Rect::from_min_size(rect.min, vec2(4.0, rect.height())),
                        egui::Rounding { nw: 3.0, sw: 3.0, ne: 0.0, se: 0.0 },
                        col,
                    );
                    let g = egui::WidgetText::from(text.color(c(th.text))).into_galley(
                        ui,
                        Some(egui::TextWrapMode::Truncate),
                        rect.width() - 14.0,
                        egui::TextStyle::Body,
                    );
                    ui.painter().galley(
                        egui::pos2(rect.left() + 10.0, rect.center().y - g.size().y / 2.0),
                        g,
                        c(th.text),
                    );
                }
                None => {
                    ui.label(text.color(c(th.text)));
                }
            }
            // A MIDI track's instrument heads its rack, drawn as a slot of
            // its own: its effects come after it.
            if !is_clip(target) && !in_file(target) && target != MASTER {
                let ti = target as usize;
                if st
                    .session
                    .tracks
                    .get(ti)
                    .is_some_and(|t| t.kind == TrackKind::Midi)
                {
                    instrument_slot(ui, st, ti, &th, w0 - 10.0);
                    ui.add_space(4.0);
                }
            }
            ui.add_space(2.0);
            egui::ScrollArea::vertical()
                .id_salt("rack-slots")
                .auto_shrink([false, false])
                .max_width(w0)
                .show(ui, |ui| {
                    ui.set_max_width(w0 - 10.0);
                    slots(ui, st, target, &th)
                });
        });
}

/// A MIDI track's instrument as a rack row, styled as the slots below it:
/// a ♪ where they have their number, the instrument's name across the
/// row (a click opens its settings or window), ▾ at the right to pick
/// another.
fn instrument_slot(ui: &mut egui::Ui, st: &mut State, ti: usize, th: &Theme, w: f32) {
    let row_h = 24.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::ZERO, ca(th.panel_raised, 140));
    p.rect_stroke(
        rect,
        Rounding::ZERO,
        Stroke::new(1.0_f32, ca(th.border, 200)),
    );
    let glyph = Rect::from_min_size(rect.min, vec2(42.0, row_h));
    p.line_segment(
        [glyph.right_top(), glyph.right_bottom()],
        Stroke::new(1.0_f32, ca(th.border, 120)),
    );
    p.text(
        glyph.center(),
        Align2::CENTER_CENTER,
        "♪",
        FontId::proportional(13.0),
        c(th.accent),
    );
    let inner = Rect::from_min_max(
        pos2(glyph.right() + 4.0, rect.top() + 2.0),
        pos2(rect.right() - 2.0, rect.bottom() - 2.0),
    );
    // The name fills the row; ▾ (about 22 points) takes the end.
    let name_w = (inner.width() - 26.0).max(60.0);
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(inner), |ui| {
        crate::track_views::instrument_control(ui, st, ti, th, name_w, false);
    });
}

/// Which slot sits in each of the sixteen rows (slots keep their row, so
/// a rack can have gaps). Slots with no row follow the one before.
pub fn rows(list: &[EffectSlot]) -> [Option<usize>; CHAIN_SLOTS] {
    let mut out = [None; CHAIN_SLOTS];
    let mut next = 0usize;
    for (i, s) in list.iter().enumerate() {
        let want = s.position.map_or(next, |p| (p as usize).max(next));
        let mut r = want.min(CHAIN_SLOTS - 1);
        while r < CHAIN_SLOTS && out[r].is_some() {
            r += 1;
        }
        if r >= CHAIN_SLOTS {
            // No room below: the first free row.
            r = out
                .iter()
                .position(Option::is_none)
                .unwrap_or(CHAIN_SLOTS - 1);
        }
        out[r] = Some(i);
        next = r + 1;
    }
    out
}

/// Puts slots in row order with their rows written down, after a move:
/// `placed` is (slot index, wanted row) for the slot that moved, which
/// pushes whatever sits there (and after it) down a row.
fn place(list: &mut Vec<EffectSlot>, placed: Option<(usize, usize)>) -> Vec<usize> {
    let mut cur: Vec<(usize, usize)> = rows(list)
        .iter()
        .enumerate()
        .filter_map(|(r, i)| i.map(|i| (i, r)))
        .collect();
    if let Some((mi, mr)) = placed {
        cur.retain(|(i, _)| *i != mi);
        // Push down from the wanted row.
        let mut taken: Vec<(usize, usize)> = Vec::new();
        let row_for = |r: usize, taken: &Vec<(usize, usize)>| {
            let mut r = r;
            while taken.iter().any(|(_, x)| *x == r) && r < CHAIN_SLOTS - 1 {
                r += 1;
            }
            r
        };
        taken.push((mi, mr.min(CHAIN_SLOTS - 1)));
        cur.sort_by_key(|(_, r)| *r);
        for (i, r) in cur {
            let nr = if r >= mr { row_for(r, &taken) } else { r };
            let nr = if taken.iter().any(|(_, x)| *x == nr) {
                row_for(nr, &taken)
            } else {
                nr
            };
            taken.push((i, nr));
        }
        cur = taken;
    }
    cur.sort_by_key(|(_, r)| *r);
    // Old index -> new index, for the effect windows.
    let order: Vec<usize> = cur.iter().map(|(i, _)| *i).collect();
    let old = std::mem::take(list);
    let mut slots: Vec<Option<EffectSlot>> = old.into_iter().map(Some).collect();
    for (i, r) in &cur {
        if let Some(mut sl) = slots[*i].take() {
            sl.position = Some(*r as u8);
            list.push(sl);
        }
    }
    order
}

/// A filled slot's menu items (its right-click menu and the end of its
/// arrow menu): open, power, a plug-in's presets, remove. What is picked
/// is passed back for `slots` to do.
pub(crate) fn slot_actions(
    ui: &mut egui::Ui,
    st: &mut State,
    target: u16,
    i: usize,
    toggled: &mut Option<usize>,
    open: &mut Option<usize>,
    removed: &mut Option<usize>,
) {
    let Some(s) = chain_ref(st, target).and_then(|c| c.get(i)).cloned() else {
        return;
    };
    let plugin = af2_core::plugin::is_plugin(&s.effect);
    let open_text = if plugin && crate::plugins::found(&s.effect).is_some_and(|f| f.info.shows_window())
    {
        "Open Plug-In Window"
    } else {
        "Open Effect Window"
    };
    if ui.button(open_text).clicked() {
        *open = Some(i);
        ui.close_menu();
    }
    let mut on = !s.bypass;
    if ui.checkbox(&mut on, tr("On (untick to bypass)")).clicked() {
        *toggled = Some(i);
        ui.close_menu();
    }
    if plugin {
        ui.separator();
        crate::plugins::slot_menu(ui, st, target, i);
    }
    ui.separator();
    if ui.button(tr("Remove")).clicked() {
        *removed = Some(i);
        ui.close_menu();
    }
}

/// A bin in the middle of `r`.
fn bin_icon(p: &egui::Painter, r: Rect, col: egui::Color32) {
    let s = Stroke::new(1.2_f32, col);
    let at = |x: f32, y: f32| r.center() + vec2(x, y);
    p.line_segment([at(-5.0, -3.5), at(5.0, -3.5)], s);
    p.add(egui::Shape::line(vec![at(-2.0, -3.5), at(-2.0, -5.5), at(2.0, -5.5), at(2.0, -3.5)], s));
    p.add(egui::Shape::line(vec![at(-4.0, -3.5), at(-3.2, 5.5), at(3.2, 5.5), at(4.0, -3.5)], s));
    for x in [-1.2, 1.2] {
        p.line_segment([at(x, -1.0), at(x, 3.2)], s);
    }
}

/// The sixteen rows, as the leading editor lays them out: number, power,
/// name, and a menu on every row (empty ones add an effect there).
fn slots(ui: &mut egui::Ui, st: &mut State, target: u16, th: &Theme) {
    let list: Vec<EffectSlot> = chain_ref(st, target).cloned().unwrap_or_default();
    let map = rows(&list);
    // (slot, to row), slot to remove, (row, effect id) to add, power flips.
    let mut moved: Option<(usize, usize)> = None;
    let mut dropped: Option<(FxDrag, usize)> = None;
    let mut removed: Option<usize> = None;
    let mut add_at: Option<(usize, String)> = None;
    let mut toggled: Option<usize> = None;
    let mut open: Option<usize> = None;
    let row_h = 22.0;
    let frame = ui.available_rect_before_wrap();
    ui.painter().rect_stroke(
        Rect::from_min_size(frame.min, vec2(frame.width(), row_h * CHAIN_SLOTS as f32)),
        Rounding::ZERO,
        Stroke::new(1.0_f32, ca(th.border, 200)),
    );
    // One width for every row, so nothing a row draws can widen the next.
    let w = ui.available_width();
    for (row, slot_i) in map.iter().enumerate() {
        let slot = slot_i.and_then(|i| list.get(i).map(|s| (i, s)));
        let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click());
        let p = ui.painter_at(rect);
        let selected = st.rack_row == Some((target, row));
        p.rect_filled(
            rect,
            Rounding::ZERO,
            if selected {
                ca(th.accent, 40)
            } else if row % 2 == 1 {
                ca(th.panel_raised, 110)
            } else {
                ca(th.panel_raised, 55)
            },
        );
        p.line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0_f32, ca(th.border, 90)),
        );
        // Number column.
        let num = Rect::from_min_size(rect.min, vec2(20.0, row_h));
        p.line_segment(
            [num.right_top(), num.right_bottom()],
            Stroke::new(1.0_f32, ca(th.border, 120)),
        );
        p.text(
            num.center(),
            Align2::CENTER_CENTER,
            format!("{}", row + 1),
            FontId::proportional(11.0),
            c(th.text_dim),
        );
        // Power column.
        let pow_cell = Rect::from_min_size(pos2(num.right(), rect.top()), vec2(22.0, row_h));
        p.line_segment(
            [pow_cell.right_top(), pow_cell.right_bottom()],
            Stroke::new(1.0_f32, ca(th.border, 120)),
        );
        let pr = ui.interact(
            pow_cell,
            ui.id().with(("rack-pow", target, row)),
            Sense::click(),
        );
        match slot {
            Some((_, s)) => {
                power_icon(&p, pow_cell.shrink(2.0), !s.bypass, pr.hovered(), th);
                if pr.on_hover_text(tr("On or bypassed")).clicked() {
                    toggled = *slot_i;
                }
            }
            None => {
                // An empty slot's switch, dim.
                let dim = Theme {
                    accent: th.text_dim,
                    ..th.clone()
                };
                power_icon(&p, pow_cell.shrink(3.0), false, false, &dim);
            }
        }
        // Menu column on the right.
        let arrow = Rect::from_min_max(pos2(rect.right() - 22.0, rect.top()), rect.max);
        p.line_segment(
            [arrow.left_top(), arrow.left_bottom()],
            Stroke::new(1.0_f32, ca(th.border, 120)),
        );
        // Remove, beside it on a row that has an effect.
        let bin = Rect::from_min_max(pos2(arrow.left() - 22.0, rect.top()), arrow.left_bottom());
        if slot.is_some() {
            let br = ui
                .interact(bin, ui.id().with(("rack-bin", target, row)), Sense::click())
                .on_hover_text(tr("Remove"));
            bin_icon(&p, bin, if br.hovered() { c(th.meter_high) } else { c(th.text_dim) });
            if br.clicked() {
                removed = *slot_i;
            }
        }
        // The name.
        let name_r = Rect::from_min_max(
            pos2(pow_cell.right() + 6.0, rect.top()),
            pos2(if slot.is_some() { bin.left() } else { arrow.left() } - 4.0, rect.bottom()),
        );
        if let Some((i, s)) = slot {
            let id = ui.id().with(("rack-slot", target, i));
            let is_open = st.fx_windows.contains(&(target, i));
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(name_r), |ui| {
                // A drag begins only once the pointer has really moved from
                // where it went down (a click with a little hand movement
                // stays a click; egui's own drag source lifts the name at
                // once).
                let (r, resp) = ui.allocate_exact_size(name_r.size(), Sense::click_and_drag());
                let moved = ui.input(|inp| {
                    match (inp.pointer.press_origin(), inp.pointer.interact_pos()) {
                        (Some(a), Some(b)) => a.distance(b) > SLOT_DRAG_PX,
                        _ => false,
                    }
                });
                let lifting = resp.dragged_by(egui::PointerButton::Primary) && moved;
                if lifting {
                    egui::DragAndDrop::set_payload(ui.ctx(), FxDrag { target, slot: i });
                }
                let _ = id;
                let r = {
                    let ui = &mut *ui;
                    {
                        if lifting {
                            // The name follows the pointer while it is carried.
                            if let Some(q) = ui.input(|inp| inp.pointer.interact_pos()) {
                                let layer = egui::LayerId::new(
                                    egui::Order::Tooltip,
                                    ui.id().with("rack-slot-carry"),
                                );
                                let pp = ui.ctx().layer_painter(layer);
                                let g = Rect::from_min_size(q + vec2(8.0, -10.0), vec2(name_r.width(), 20.0));
                                pp.rect_filled(g, 3.0, ca(th.panel, 230));
                                pp.rect_stroke(g, 3.0, Stroke::new(1.0_f32, c(th.accent)));
                                pp.text(
                                    g.left_center() + vec2(6.0, 0.0),
                                    Align2::LEFT_CENTER,
                                    slot_name(s),
                                    FontId::proportional(12.5),
                                    c(th.text),
                                );
                            }
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                        ui.painter().text(
                            r.left_center(),
                            Align2::LEFT_CENTER,
                            slot_name(s),
                            FontId::proportional(12.5),
                            if s.bypass { c(th.text_dim) } else { c(th.text) },
                        );
                        if s.sidechain.is_some() {
                            ui.painter().text(
                                r.right_center(),
                                Align2::RIGHT_CENTER,
                                "key",
                                FontId::proportional(9.5),
                                c(th.accent_alt),
                            );
                        }
                        if is_open {
                            ui.painter().line_segment(
                                [
                                    r.left_bottom() + vec2(0.0, -2.0),
                                    r.right_bottom() + vec2(0.0, -2.0),
                                ],
                                Stroke::new(1.0_f32, ca(th.accent, 160)),
                            );
                        }
                        resp
                    }
                };
                if r.clicked() {
                    st.rack_row = Some((target, row));
                }
                // Read from the pointer as well: the drag source can take
                // the second press of a double-click for itself.
                let dbl = ui.input(|inp| {
                    inp.pointer.button_double_clicked(egui::PointerButton::Primary)
                        && inp.pointer.interact_pos().is_some_and(|p| name_r.contains(p))
                }) && ui
                    .input(|inp| inp.pointer.interact_pos())
                    .is_some_and(|p| crate::widgets::press_is_here(ui, p));
                if r.double_clicked() || dbl {
                    open = Some(i);
                }
                r.context_menu(|ui| {
                    slot_actions(ui, st, target, i, &mut toggled, &mut open, &mut removed);
                });
                r.on_hover_text(tr("Double-click to open its window (a plug-in's own). Right-click for power, presets and more. Drag to another row to move it."));
            });
        } else if resp.clicked() {
            st.rack_row = Some((target, row));
        }
        if resp.double_clicked() {
            if let Some(i) = *slot_i {
                open = Some(i);
            }
        }
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(arrow), |ui| {
            // The arrow is drawn, not a font glyph: not every system's
            // fonts have one, and the button keeps exactly the cell's size.
            let btn = egui::Button::new("").frame(false).min_size(arrow.size());
            let inner = egui::menu::menu_custom_button(ui, btn, |ui| match slot {
                Some((i, _)) => {
                    // The effects themselves: picking one puts it in this
                    // slot in place of what is there (double-click the
                    // slot to open it).
                    if let Some(id) = effect_picker(ui) {
                        removed = Some(i);
                        add_at = Some((row, id));
                    }
                    ui.separator();
                    slot_actions(ui, st, target, i, &mut toggled, &mut open, &mut removed);
                }
                None => {
                    if let Some(id) = effect_picker(ui) {
                        add_at = Some((row, id));
                    }
                }
            });
            let r = inner.response;
            let col = if r.hovered() {
                c(th.accent)
            } else {
                c(th.text)
            };
            let m = arrow.center();
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    m + vec2(-2.5, -4.5),
                    m + vec2(3.5, 0.0),
                    m + vec2(-2.5, 4.5),
                ],
                col,
                Stroke::NONE,
            ));
            r.on_hover_text(if slot.is_some() {
                "Effect menu"
            } else {
                "Add an effect here"
            });
        });
        // Dropped on this row: the slot moves here (pushing down what is
        // here and after it).
        let drop = ui.interact(
            rect,
            ui.id().with(("rack-drop", target, row)),
            Sense::hover(),
        );
        if let Some(from) = drop.dnd_hover_payload::<FxDrag>() {
            if from.target != target || cloning(ui) || map.get(row).copied().flatten() != Some(from.slot) {
                p.line_segment(
                    [rect.left_top(), rect.right_top()],
                    Stroke::new(2.0_f32, c(th.accent)),
                );
            }
        }
        if let Some(from) = drop.dnd_release_payload::<FxDrag>() {
            // Within this rack it moves (Alt: a copy); from another rack
            // (a track header's list) a copy comes in.
            if from.target == target && !cloning(ui) {
                moved = Some((from.slot, row));
            } else {
                dropped = Some((*from, row));
            }
        }
    }
    // The session before this frame's edits, for undo. Taken only when
    // something is edited: a session can carry megabytes of slot data
    // (amp captures, impulse responses), too much to copy every frame.
    // A copy dropped in: read the source's settings first (that is not
    // an edit of its own).
    let copy = dropped.and_then(|(from, row)| slot_copy(st, from).map(|s| (s, row)));
    let edited =
        toggled.is_some() || removed.is_some() || add_at.is_some() || moved.is_some() || copy.is_some();
    let before = edited.then(|| st.session.clone());
    // The copy goes at the end, then moves to the row it was let go on.
    if let Some((s, row)) = copy {
        match chain_of(st, target) {
            Some(c) if c.len() < CHAIN_SLOTS => {
                c.push(s);
                moved = Some((c.len() - 1, row));
            }
            _ => st.toast(tr("That rack is full")),
        }
    }
    if let Some(i) = toggled {
        if let Some(s) = chain_of(st, target).and_then(|c| c.get_mut(i)) {
            s.bypass = !s.bypass;
        }
        if let (true, Some(b)) = (!in_file(target), before.clone()) {
            st.live_slot(target, i);
            st.commit_live("Bypass", b);
        }
        crate::plugins::show_bypassed(st, target, i);
    }
    if let Some(i) = open {
        open_window(st, target, i);
    }
    let mut changed = false;
    if let Some(i) = removed {
        if let Some(c) = chain_of(st, target) {
            if i < c.len() {
                c.remove(i);
                changed = true;
            }
        }
        remap_windows(st, target, i, None);
    }
    if let Some((row, id)) = add_at {
        let mut made = None;
        if let Some(c) = chain_of(st, target) {
            if c.len() < CHAIN_SLOTS {
                let mut sl = new_slot(&id);
                sl.position = Some(row as u8);
                c.push(sl);
                let new_i = c.len() - 1;
                let order = place(c, Some((new_i, row)));
                made = order.iter().position(|&o| o == new_i);
                changed = true;
            }
        }
        st.fx_windows.retain(|(t, _)| *t != target);
        if let Some(at) = made {
            open_window(st, target, at);
            st.rack_row = Some((target, row));
        }
    }
    if let Some((from, row)) = moved {
        let mut order = None;
        if let Some(c) = chain_of(st, target) {
            if from < c.len() {
                order = Some(place(c, Some((from, row))));
                changed = true;
            }
        }
        if let Some(order) = order {
            // Effect windows follow their slots to the new order.
            st.fx_windows = st
                .fx_windows
                .iter()
                .map(|&(t, i)| {
                    if t == target {
                        (t, order.iter().position(|&o| o == i).unwrap_or(i))
                    } else {
                        (t, i)
                    }
                })
                .collect();
        }
        st.rack_row = Some((target, row));
    }
    if let (true, Some(b)) = (changed, before) {
        structural(st, target, "Effects rack", b);
    }
}

pub fn new_slot(id: &str) -> EffectSlot {
    if af2_core::plugin::is_plugin(id) {
        return crate::plugins::new_slot(id);
    }
    let mut values = crate::fx::defaults(id);
    if id == af2_fx::effects::restore::NOISE {
        // (Slow is the default only for what was saved before there was a
        // choice: a new one keeps up with the noise.)
        let at = af2_fx::info(id).and_then(|i| i.params.iter().position(|p| p.key == "tracking"));
        if let Some(v) = at.and_then(|k| values.get_mut(k)) {
            *v = 1.0;
        }
    }
    if id == af2_fx::effects::center::ID {
        values = crate::fx_windows::values_for(id, &[]);
    }
    EffectSlot {
        position: None,
        values,
        effect: id.to_string(),
        bypass: false,
        sidechain: None,
        // (The Noise Reducer learns the noise by itself to begin with.)
        data: (id == af2_fx::effects::restore::NOISE).then(|| crate::noise_print::AUTO.to_string()),
        ext_id: None,
    }
}

/// The Add Effect menu: the same list as the Effects menu
/// (`fx_menu::effect_list`), with what cannot run live greyed out.
/// Returns the id picked.
pub fn effect_picker(ui: &mut egui::Ui) -> Option<String> {
    crate::fx_menu::effect_list(ui, true).and_then(|i| crate::fx_menu::live_id(&i))
}

/// A drawn power symbol: lit when on.
pub fn power_icon(p: &egui::Painter, r: Rect, on: bool, hot: bool, th: &Theme) {
    let col = if on {
        c(th.accent)
    } else if hot {
        c(th.text)
    } else {
        c(th.text_dim)
    };
    let ctr = r.center();
    let rad = r.width().min(r.height()) * 0.32;
    // An open ring with the bar through its gap.
    let n = 20;
    let pts: Vec<egui::Pos2> = (0..=n)
        .map(|k| {
            let a = -std::f32::consts::FRAC_PI_2
                + 0.6
                + (k as f32 / n as f32) * (std::f32::consts::TAU - 1.2);
            ctr + vec2(a.cos(), a.sin()) * rad
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.6_f32, col)));
    p.line_segment(
        [ctr - vec2(0.0, rad + 1.5), ctr - vec2(0.0, rad * 0.15)],
        Stroke::new(1.6_f32, col),
    );
    if on && th.glow > 0.0 {
        p.circle_filled(ctr, rad + 3.0, ca(th.accent, (22.0 * th.glow) as u8));
    }
}

/// A level meter across, -48..0 dB, with its scale under it on the last.
fn meter(ui: &mut egui::Ui, level: f32, th: &Theme, scale: bool) {
    let w = ui.available_width().max(40.0);
    let (r, _) = ui.allocate_exact_size(vec2(w, if scale { 22.0 } else { 12.0 }), Sense::hover());
    let bar = Rect::from_min_size(r.min, vec2(r.width(), 10.0));
    let p = ui.painter();
    p.rect_filled(bar, Rounding::ZERO, c(th.wave_background));
    p.rect_stroke(
        bar,
        Rounding::ZERO,
        Stroke::new(1.0_f32, ca(th.border, 200)),
    );
    let db = 20.0 * level.max(1e-9).log10();
    let f = ((db + 48.0) / 48.0).clamp(0.0, 1.0);
    if f > 0.0 {
        let lit = Rect::from_min_size(bar.min, vec2(bar.width() * f, bar.height()));
        let col = if db > -0.1 {
            c(th.meter_high)
        } else if db > -12.0 {
            c(th.meter_mid)
        } else {
            c(th.meter_low)
        };
        p.rect_filled(lit.shrink(1.0), Rounding::ZERO, col);
    }
    if scale {
        for d in [-48.0f32, -36.0, -24.0, -12.0, 0.0] {
            let x = bar.left() + bar.width() * (d + 48.0) / 48.0;
            p.line_segment(
                [pos2(x, bar.bottom()), pos2(x, bar.bottom() + 3.0)],
                Stroke::new(1.0_f32, ca(th.text_dim, 160)),
            );
            // The left end reads "dB", as on the leading editor's meters.
            let label = if d == -48.0 {
                "dB".to_string()
            } else {
                format!("{d:.0}")
            };
            p.text(
                pos2(x, bar.bottom() + 4.0),
                if d == 0.0 {
                    Align2::RIGHT_TOP
                } else if d == -48.0 {
                    Align2::LEFT_TOP
                } else {
                    Align2::CENTER_TOP
                },
                label,
                FontId::proportional(9.0),
                c(th.text_dim),
            );
        }
    }
}

/// The rack's input and output (dial and meter each), dry/wet mix, and
/// the rack's power at the bottom left.
fn rack_controls(ui: &mut egui::Ui, st: &mut State, target: u16, th: &Theme) {
    let Some(mut r) = rack_of(st, target).copied() else {
        return;
    };
    let (lin, lout) = st.rack_levels(target);
    let mut changed = false;
    let mut done = false;
    // The labels' column, wider when a translation is longer.
    let label_w = [tr("Input:"), tr("Output:"), tr("Mix:")]
        .iter()
        .fold(46.0_f32, |w, t| w.max(crate::i18n::fit_width(ui, t, 46.0)));
    for (label, which) in [(mark("Input:"), 0), (mark("Output:"), 1)] {
        ui.horizontal(|ui| {
            ui.add_sized(
                vec2(label_w, 18.0),
                egui::Label::new(RichText::new(tr(label)).color(c(th.text_dim))),
            );
            let v = if which == 0 {
                &mut r.input_db
            } else {
                &mut r.output_db
            };
            let resp =
                crate::track_views::dial(ui, v, -24.0..=24.0, 0.0, |v| format!("{v:+.0}"), th)
                    .on_hover_text(tr("dB. Double-click for 0."));
            changed |= resp.changed();
            done |= resp.drag_stopped() || (resp.changed() && !resp.dragged());
            meter(ui, if which == 0 { lin } else { lout }, th, which == 1);
        });
    }
    ui.horizontal(|ui| {
        ui.add_sized(
            vec2(label_w, 18.0),
            egui::Label::new(RichText::new(tr("Mix:")).color(c(th.text_dim))),
        );
        ui.label(RichText::new(tr("Dry")).size(11.0).color(c(th.text_dim)));
        let mut pct = r.mix * 100.0;
        ui.spacing_mut().slider_width = (ui.available_width() - 90.0).max(60.0);
        let resp = ui.add(crate::widgets::Slider::new(&mut pct, 0.0..=100.0).show_value(false));
        ui.label(RichText::new(tr("Wet")).size(11.0).color(c(th.text_dim)));
        ui.label(RichText::new(format!("{pct:.0} %")).color(c(th.accent)));
        if resp.changed() {
            r.mix = pct / 100.0;
            changed = true;
        }
        if resp.double_clicked() {
            r.mix = 1.0;
            changed = true;
            done = true;
        }
        done |= resp.drag_stopped() || (resp.changed() && !resp.dragged());
    });
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        let (pr, resp) = ui.allocate_exact_size(vec2(24.0, 22.0), Sense::click());
        ui.painter().rect_filled(
            pr,
            Rounding::same(2.0),
            if r.bypass {
                c(th.panel_raised)
            } else {
                ca(th.accent, 50)
            },
        );
        power_icon(ui.painter(), pr, !r.bypass, resp.hovered(), th);
        if resp.on_hover_text(tr("The whole rack on or off")).clicked() {
            r.bypass = !r.bypass;
            changed = true;
            done = true;
        }
    });
    if changed {
        // For undo; taken only on a change (see `slots`).
        let before = st.session.clone();
        if let Some(x) = rack_of(st, target) {
            *x = r;
        }
        if !in_file(target) {
            st.live_rack(target);
            if !st.gesture {
                st.commit_live("Rack levels", before);
                st.gesture = !done;
            }
        } else {
            st.live_file_rack();
            st.gesture = !done;
        }
    }
    if done {
        st.gesture = false;
    }
}

/// What Apply changes.
fn applies_to(st: &State) -> &'static str {
    match st.doc() {
        Some(d) if d.spectral_area().is_some() => "the spectral selection",
        Some(d) if d.sel.is_some() => "the selection",
        Some(_) => "the whole file",
        None => "no file open",
    }
}

/// The keys in the bar of a file effect's window: Apply, and Add to Rack
/// for one opened from the menu. True when the effect left the window.
fn file_keys(ui: &mut egui::Ui, st: &mut State, target: u16, th: &Theme) -> bool {
    let apply = egui::Button::new(RichText::new(tr("Apply")).strong().color(th.on_accent())).fill(c(th.accent));
    let tip = format!("{}: {}", tr("Apply"), applies_to(st));
    if ui.add_enabled(st.doc().is_some(), apply).on_hover_text(tip).clicked() {
        if target == MENU {
            apply_from_menu(st);
        } else {
            apply_file_rack(st);
        }
        return true;
    }
    if target == MENU
        && ui
            .button(tr("Add to Rack"))
            .on_hover_text(tr("Moves the effect into the file's rack, after the ones there. It is not applied yet."))
            .clicked()
    {
        menu_to_rack(st);
        return true;
    }
    false
}

/// A new slot of effect `id` with the settings it was last used with.
pub fn slot_as_used(st: &State, id: &str) -> EffectSlot {
    let mut slot = new_slot(id);
    if let Some((vals, data)) = st.fx_values.get(id).cloned() {
        for (v, kept) in slot.values.iter_mut().zip(vals) {
            *v = kept;
        }
        // (The noise learned was another recording's.)
        if id != af2_fx::effects::restore::NOISE {
            slot.data = data;
        }
    }
    slot
}

/// Keeps a slot's settings for the next time its effect is picked. (A
/// plug-in's stay with its running copy.)
fn keep_settings(st: &mut State, s: &EffectSlot) {
    if !af2_core::plugin::is_plugin(&s.effect) {
        st.fx_values.insert(s.effect.clone(), (s.values.clone(), s.data.clone()));
    }
}

/// Opens effect `id` on the open file, heard at once and in no rack.
/// Picked again it is the one there; another takes its place.
pub fn open_from_menu(st: &mut State, id: &str) {
    if st.menu_fx.first().is_none_or(|s| s.effect != id) {
        let slot = slot_as_used(st, id);
        open_slot_from_menu(st, slot);
    } else {
        open_window(st, MENU, 0);
    }
}

/// The same for a slot with its settings in it.
pub fn open_slot_from_menu(st: &mut State, slot: EffectSlot) {
    close_from_menu(st);
    st.menu_fx = vec![slot];
    st.session_version += 1;
    open_window(st, MENU, 0);
}

/// The effect opened from the menu goes, unapplied; its settings are kept.
pub fn close_from_menu(st: &mut State) {
    for s in std::mem::take(&mut st.menu_fx) {
        keep_settings(st, &s);
        crate::plugins::close_editor(&s);
        // (Running plug-ins no slot holds are let go of.)
        st.session_version += 1;
    }
    st.fx_windows.retain(|(t, _)| *t != MENU);
}

/// Add to Rack: the effect opened from the menu becomes the last in the
/// file's rack, its window still open.
pub fn menu_to_rack(st: &mut State) {
    if st.file_chain.len() >= CHAIN_SLOTS {
        st.toast(tr("The file's rack is full (16 effects)."));
        return;
    }
    let Some(slot) = st.menu_fx.pop() else { return };
    // An empty rack left switched off would keep it from being heard.
    if st.file_chain.is_empty() {
        st.file_rack.bypass = false;
    }
    st.file_chain.push(slot);
    let at = st.file_chain.len() - 1;
    for w in &mut st.fx_windows {
        if w.0 == MENU {
            *w = (FILE, at);
        }
    }
    crate::plugins::show_keys(st, FILE, at);
    st.want_effects = true;
}

/// Apply on the effect opened from the menu: into the file, and its window
/// closes. Switched off to compare, it is applied all the same.
pub fn apply_from_menu(st: &mut State) {
    crate::noise_print::settle(st, MENU);
    crate::plugins::capture_all(st);
    let Some(mut slot) = st.menu_fx.first().cloned() else { return };
    slot.bypass = false;
    keep_settings(st, &slot);
    let name = slot_name(&slot);
    let rack = Rack::default();
    let chain = vec![slot];
    let ran = chain[0].effect.clone();
    let then = move |st: &mut State| {
        // (Another may have been opened while a long Apply ran.)
        if st.menu_fx.first().is_some_and(|s| s.effect == ran) {
            close_from_menu(st);
        }
    };
    if run_chain(st, &chain, rack, &name, then) {
        st.last_chain = Some((chain, rack, false));
        st.last_effect = None;
        st.last_heal = None;
    }
}

/// Waveform: run the selection (or the whole file) through the rack.
fn file_apply(ui: &mut egui::Ui, st: &mut State, th: &Theme) {
    let target = applies_to(st);
    ui.horizontal(|ui| {
        let apply = egui::Button::new(RichText::new(tr("Apply")).strong().color(th.on_accent()))
            .fill(c(th.accent));
        if ui
            .add_enabled(st.doc().is_some() && !st.file_chain.is_empty(), apply)
            .on_hover_text(format!("Process {target} through the rack"))
            .clicked()
        {
            apply_file_rack(st);
        }
        ui.label(
            RichText::new(format!("Applies to {target}"))
                .size(10.0)
                .color(c(th.text_dim)),
        );
    });
}

pub fn apply_file_rack(st: &mut State) {
    crate::noise_print::settle(st, FILE);
    crate::plugins::capture_all(st);
    let chain = st.file_chain.clone();
    let rack = st.file_rack;
    if rack.bypass {
        return;
    }
    let Some(doc) = st.doc().map(|d| d.id) else { return };
    // The Effects menu brings each back with these settings.
    for s in &chain {
        keep_settings(st, s);
    }
    let ran = chain.clone();
    if !run_chain(st, &chain, rack, APPLIED, move |st| applied(st, doc, ran, rack)) {
        return;
    }
    st.last_chain = Some((chain, rack, true));
    st.last_effect = None;
    st.last_heal = None;
}

/// The rack's effects are in the file `doc` now.
fn applied(st: &mut State, doc: crate::state::DocId, chain: Vec<EffectSlot>, rack: Rack) {
    // Applied, the effects leave the rack (they're in the file now); Undo
    // puts them back with the sound as it was, Redo takes them out again.
    let same = st.file_chain == chain;
    st.file_rack_undo
        .entry(doc)
        .or_default()
        .0
        .push((chain, rack));
    if let Some((_, redo)) = st.file_rack_undo.get_mut(&doc) {
        redo.clear();
    }
    // (A rack changed while a long Apply ran is left as it is.)
    if !same {
        return;
    }
    st.file_chain.clear();
    st.file_rack = af2_core::Rack {
        bypass: false,
        ..rack
    };
    st.toast(tr(
        "Applied: the effects are in the file and the rack is empty. Undo brings them back.",
    ));
}

/// The name Repeat Last Effect gives a chain: its one effect's name, or
/// "Effects Rack".
pub fn chain_label(chain: &[af2_core::EffectSlot]) -> String {
    match chain {
        [one] => crate::fx::name(&one.effect).to_string(),
        _ => APPLIED.to_string(),
    }
}

/// Runs the open file's selection (or the whole file) through `chain`
/// with the rack's levels, as one undo step named `label`. False if
/// nothing was started; `then` runs once the result is in the file.
pub fn run_chain(
    st: &mut State,
    chain: &[af2_core::EffectSlot],
    rack: af2_core::Rack,
    label: &str,
    then: impl FnOnce(&mut State) + Send + 'static,
) -> bool {
    let fft = crate::spectral_select::edit_fft(st);
    let Some(d) = st.doc() else { return false };
    // (With a spectral selection, only the sounds it covers.)
    let r = d.fx_target(fft);
    let on: Vec<EffectSlot> = chain.iter().filter(|s| !s.bypass).cloned().collect();
    let total = r.len() * d.buf.num_channels() * on.len();
    let gin = af2_core::time::db_to_gain(rack.input_db);
    let gout = af2_core::time::db_to_gain(rack.output_db);
    let run = move |mut seg: af2_core::AudioBuffer, file: &af2_core::AudioBuffer, watch: &_| {
        for ch in &mut seg.channels {
            for s in ch.iter_mut() {
                *s *= gin;
            }
        }
        for slot in &on {
            crate::fx::process_in_place(slot, &mut seg, watch);
        }
        // The dry sound comes from the file again, a block at a time.
        let mut dry = [0.0f32; 4096];
        for (ch, src) in seg.channels.iter_mut().zip(&file.channels) {
            for (k, part) in ch.chunks_mut(dry.len()).enumerate() {
                src.read(r.start + k * dry.len(), &mut dry[..part.len()]);
                for (s, d) in part.iter_mut().zip(&dry) {
                    *s = (*s * rack.mix + *d * gin * (1.0 - rack.mix)) * gout;
                }
            }
        }
        seg
    };
    crate::edit_job::on_range(st, label, r, total, run, then)
}

/// The undo step Apply makes in the Waveform editor.
pub const APPLIED: &str = "Effects Rack";

// ------------------------------------------------------------ presets

fn presets_dir() -> std::path::PathBuf {
    data_dir().join("rack-presets")
}

fn preset_names() -> Vec<String> {
    let mut v = crate::dir_cache::json_stems(&presets_dir());
    v.sort_by(|a, b| crate::sessions::natural_cmp(a, b));
    v
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Preset {
    chain: Vec<EffectSlot>,
    #[serde(default)]
    rack: Rack,
}

fn presets_row(ui: &mut egui::Ui, st: &mut State, target: u16, th: &Theme) {
    let names = preset_names();
    let mut load: Option<String> = None;
    let w = ui.available_width();
    // Laid out from the right: the buttons always fit whole, and the list
    // takes the room that is left.
    ui.allocate_ui_with_layout(
        vec2(w, 22.0),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.menu_button(RichText::new("🗑").size(14.0), |ui| {
                if names.is_empty() {
                    ui.label(tr("No presets saved yet."));
                }
                for n in &names {
                    if ui.button(n).clicked() {
                        let _ = std::fs::remove_file(presets_dir().join(format!("{n}.json")));
                        crate::dir_cache::forget(&presets_dir());
                        ui.close_menu();
                    }
                }
            })
            .response
            .on_hover_text(tr("Delete a saved preset"));
            if ui
                .button(RichText::new("💾").size(14.0))
                .on_hover_text(tr("Save this rack as a preset"))
                .clicked()
            {
                st.rack_preset_name = Some(format!("{} rack", target_name(st, target)));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(RichText::new(tr("Presets:")).color(c(th.text_dim)));
                let mut entries = vec![crate::preset_picker::Entry::new("(Default)", "")];
                let mut keys = vec![String::new()];
                for n in &names {
                    entries.push(crate::preset_picker::Entry::new(n.clone(), "Yours"));
                    keys.push(n.clone());
                }
                // The presets that come with the app, by group.
                for &(name, group) in crate::rack_builtins::names() {
                    entries.push(crate::preset_picker::Entry::new(name, group));
                    keys.push(format!("\u{1}{name}"));
                }
                let w = (ui.available_width() - 8.0).max(40.0);
                if let Some(crate::preset_picker::Picked::Pick(k)) = crate::preset_picker::show(
                    ui,
                    "rack-preset",
                    RichText::new(tr("(Default)")),
                    w,
                    &entries,
                    &th,
                ) {
                    load = Some(keys[k].clone());
                }
            });
        },
    );
    {
        if let Some(n) = load {
            let before = st.session.clone();
            let preset = if n.is_empty() {
                Some(Preset {
                    chain: Vec::new(),
                    rack: Rack::default(),
                })
            } else if let Some(name) = n.strip_prefix('\u{1}') {
                crate::rack_builtins::find(name).map(|(chain, rack)| Preset { chain, rack })
            } else {
                std::fs::read_to_string(presets_dir().join(format!("{n}.json")))
                    .ok()
                    .and_then(|s| serde_json::from_str::<Preset>(&s).ok())
            };
            if let Some(p) = preset {
                if let Some(c) = chain_of(st, target) {
                    *c = p.chain;
                }
                if let Some(r) = rack_of(st, target) {
                    *r = p.rack;
                }
                st.fx_windows.retain(|(t, _)| *t != target);
                structural(st, target, "Rack preset", before);
            }
        }
    }
    // Naming a new preset.
    if let Some(mut name) = st.rack_preset_name.take() {
        let mut keep = true;
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(160.0));
            r.request_focus();
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.small_button(tr("Save")).clicked() || enter {
                let clean: String = name
                    .chars()
                    .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
                    .collect();
                if !clean.trim().is_empty() {
                    let p = Preset {
                        chain: chain_ref(st, target).cloned().unwrap_or_default(),
                        rack: rack_ref(st, target),
                    };
                    let _ = std::fs::create_dir_all(presets_dir());
                    if let Ok(s) = serde_json::to_string_pretty(&p) {
                        let _ =
                            std::fs::write(presets_dir().join(format!("{}.json", clean.trim())), s);
                        crate::dir_cache::forget(&presets_dir());
                    }
                }
                keep = false;
            }
            if ui.small_button(tr("Cancel")).clicked() {
                keep = false;
            }
        });
        if keep {
            st.rack_preset_name = Some(name);
        }
    }
}

// ------------------------------------------------------------ windows

/// `t` in at most `n` letters, its middle left out when it is longer.
fn shorten(t: &str, n: usize) -> String {
    let all: Vec<char> = t.chars().collect();
    if all.len() <= n {
        return t.to_string();
    }
    let keep = n.saturating_sub(1);
    let tail = keep / 3;
    let head: String = all[..keep - tail].iter().collect();
    let tail: String = all[all.len() - tail..].iter().collect();
    format!("{}\u{2026}{}", head.trim_end(), tail)
}

/// Every open effect window.
pub fn windows(ctx: &egui::Context, st: &mut State) {
    let th = st.theme.clone();
    let open = st.fx_windows.clone();
    for (target, i) in open {
        let Some(slot) = chain_ref(st, target).and_then(|c| c.get(i)).cloned() else {
            st.fx_windows.retain(|w| *w != (target, i));
            continue;
        };
        let mut keep = true;
        let eq = crate::eq_editor::is_eq(&slot.effect);
        // egui never shrinks a window that is not resizable (it keeps the
        // widest it has been, even across runs), so an effect window could
        // stay far wider than its face. Each window is held to the width
        // its contents took last frame (nothing in it fills the width).
        let fit_id = egui::Id::new(("fx-window-fit", target, i));
        let fit: f32 = ctx.data(|d| d.get_temp(fit_id)).unwrap_or(360.0);
        // The effect first, then what it is on, shortened to fit: a long
        // file name must not make the window wider than its face.
        let what = slot_name(&slot);
        let room = ((fit - 90.0) / 7.5) as usize;
        let on = shorten(&target_name(st, target), room.saturating_sub(what.chars().count() + 3).max(8));
        let title = format!("{what} \u{2013} {on}");
        let mut window = crate::ui::popup(
            ctx,
            egui::Id::new(("fx-window", target, i)),
            RichText::new(&title).strong(),
        );
        // A native plug-in drawing its own panel: a resizable window of its
        // own (the panel scales to it), sized to the panel at first.
        let own = crate::native_plugins::panel_window_size(ctx, st, &slot);
        if let Some(size) = own {
            window = window
                .id(egui::Id::new(("fx-window-panel", target, i)))
                .resizable(true)
                .default_size(size)
                .min_size(vec2(200.0, 120.0));
        } else {
            if !eq {
                window = window.max_width(fit.max(200.0));
            }
            window = window
                .id(egui::Id::new((if eq { "fx-window-eq" } else { "fx-window" }, target, i)))
                .resizable(eq)
                .default_size(if eq {
                    crate::eq_editor::DEFAULT_SIZE
                } else {
                    [320.0, 128.0]
                });
        }
        window.open(&mut keep).collapsible(true).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let (pr, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                power_icon(ui.painter(), pr, !slot.bypass, resp.hovered(), &th);
                if resp.on_hover_text(tr("On or bypassed")).clicked() {
                    let before = st.session.clone();
                    if let Some(s) = chain_of(st, target).and_then(|c| c.get_mut(i)) {
                        s.bypass = !s.bypass;
                    }
                    if !in_file(target) {
                        st.live_slot(target, i);
                        st.commit_live("Bypass", before);
                    }
                    crate::plugins::show_bypassed(st, target, i);
                }
                if af2_core::plugin::is_plugin(&slot.effect) {
                    crate::plugin_face::info_button(ui, &th, target, i);
                }
                if in_file(target) && file_keys(ui, st, target, &th) {
                    return;
                }
                if target != MENU {
                    ui.label(RichText::new(format!("Slot {}", i + 1)).color(c(th.text_dim)));
                }
                if af2_core::plugin::is_plugin(&slot.effect) {
                    // The presets, centred in the window (their width is
                    // measured as drawn and used the next frame).
                    let wid = egui::Id::new(("fx-presets-w", target, i));
                    let w: f32 = ui.ctx().data(|d| d.get_temp(wid)).unwrap_or(0.0);
                    let left = ui.max_rect().center().x - w / 2.0;
                    let at = ui.cursor().min.x;
                    if left > at {
                        ui.add_space(left - at);
                    }
                    let r = ui
                        .scope(|ui| crate::plugins::top_presets(ui, st, target, i))
                        .response
                        .rect;
                    ui.ctx().data_mut(|d| d.insert_temp(wid, r.width()));
                }
            });
            if !in_file(target)
                && target != MASTER
                && !is_clip(target)
                && crate::fx::takes_key(&slot.effect)
            {
                listen_to(ui, st, target, i, &th);
            }
            // A rule across the window that takes no width of its own (a
            // separator would fill the window and keep it from shrinking).
            let (sep, _) = ui.allocate_exact_size(vec2(0.0, 6.0), Sense::hover());
            ui.painter().hline(
                ui.max_rect().x_range(),
                sep.center().y,
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
            if af2_core::plugin::is_plugin(&slot.effect) {
                crate::plugins::slot_controls(ui, st, target, i, &th);
            } else {
                face(ui, st, target, i, &slot.effect, &th);
            }
            if eq {
                crate::eq_editor::settle(ui);
            } else if own.is_none() {
                let w = ui.min_rect().width().ceil();
                if (w - fit).abs() > 0.5 {
                    ui.ctx().data_mut(|d| d.insert_temp(fit_id, w));
                    ui.ctx().request_repaint();
                }
            }
        });
        if !keep {
            if target == MENU {
                close_from_menu(st);
            }
            st.fx_windows.retain(|w| *w != (target, i));
        }
    }
}

/// An effect's own face (not a plug-in's): its presets and controls.
pub fn face(ui: &mut egui::Ui, st: &mut State, target: u16, i: usize, effect: &str, th: &Theme) {
    if crate::eq_editor::is_eq(effect) {
        crate::fx_windows::presets_only(ui, st, target, i, th);
        crate::eq_editor::show(ui, st, target, i, th);
    } else if effect == af2_fx::effects::tube_master::ID {
        crate::fx_windows::presets_only(ui, st, target, i, th);
        crate::tube_master_ui::ui(ui, st, target, i);
    } else if !crate::fx_windows::custom(ui, st, target, i, th) {
        crate::fx_windows::presets_only(ui, st, target, i, th);
        slot_controls(ui, st, target, i, th);
    }
}

/// "Listen to": what keys a sidechain-capable effect.
pub fn listen_to(ui: &mut egui::Ui, st: &mut State, target: u16, i: usize, th: &Theme) {
    let Some(me) = st.session.tracks.get(target as usize).map(|t| t.id) else {
        return;
    };
    let cur = chain_ref(st, target)
        .and_then(|c| c.get(i))
        .and_then(|s| s.sidechain);
    let name_of = |st: &State, id| {
        st.session
            .tracks
            .iter()
            .find(|t| t.id == id)
            .map_or("(gone)".to_string(), |t| {
                if t.kind == TrackKind::Bus {
                    format!("Bus {}", t.name)
                } else {
                    t.name.clone()
                }
            })
    };
    let shown = cur.map_or("Own input".to_string(), |id| name_of(st, id));
    let mut pick: Option<Option<af2_core::TrackId>> = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr("Listen to")).color(c(th.text_dim)));
        egui::ComboBox::from_id_salt(("listen", target, i))
            .selected_text(shown)
            .width(180.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(cur.is_none(), tr("Own input"))
                    .clicked()
                {
                    pick = Some(None);
                }
                let ids: Vec<af2_core::TrackId> = st
                    .session
                    .tracks
                    .iter()
                    .map(|t| t.id)
                    .filter(|id| *id != me)
                    .collect();
                for id in ids {
                    // The key may not come back round to this track.
                    let ok = st.session.can_route(id, me);
                    let r = ui.add_enabled(
                        ok,
                        egui::SelectableLabel::new(cur == Some(id), name_of(st, id)),
                    );
                    if r.clicked() {
                        pick = Some(Some(id));
                    }
                }
            });
    });
    if let Some(p) = pick {
        let before = st.session.clone();
        if let Some(s) = chain_of(st, target).and_then(|c| c.get_mut(i)) {
            s.sidechain = p;
        }
        st.commit_session("Sidechain", before);
    }
}

/// A slot's settings.
pub fn slot_controls(ui: &mut egui::Ui, st: &mut State, target: u16, i: usize, th: &Theme) {
    let Some(slot) = chain_ref(st, target).and_then(|c| c.get(i)).cloned() else {
        return;
    };
    let controls = crate::fx::controls(&slot.effect);
    let mut vals = slot.values.clone();
    vals.extend(controls.iter().skip(vals.len()).map(|c| c.default));
    let mut ch = false;
    let mut released = false;
    let mut group = String::new();
    for (k, p) in controls.iter().enumerate() {
        if p.hidden {
            continue;
        }
        if !p.group.is_empty() && p.group != group {
            group = p.group.clone();
            ui.label(
                RichText::new(tr(&group))
                    .small()
                    .strong()
                    .color(c(th.text_dim)),
            );
        }
        let r = if p.toggle {
            let mut on = vals[k] >= 0.5;
            let r = ui.checkbox(&mut on, tr(&p.name));
            vals[k] = if on { 1.0 } else { 0.0 };
            r
        } else if !p.choices.is_empty() {
            let cur = (vals[k].round() as usize).min(p.choices.len() - 1);
            let mut pick = cur;
            egui::ComboBox::new(p.name.as_str(), tr(&p.name))
                .selected_text(tr(&p.choices[cur]))
                .show_ui(ui, |ui| {
                    for (ci, cname) in p.choices.iter().enumerate() {
                        ui.selectable_value(&mut pick, ci, tr(cname));
                    }
                });
            if pick != cur {
                vals[k] = (p.min + pick as f32).min(p.max);
                ch = true;
                released = true;
            }
            continue;
        } else {
            let mut s = crate::widgets::Slider::new(&mut vals[k], p.min..=p.max).text(tr(&p.name));
            if !p.unit.is_empty() {
                s = s.suffix(format!(" {}", p.unit));
            }
            if p.log && p.min > 0.0 {
                s = s.logarithmic(true);
            }
            ui.add(s)
        };
        ch |= r.changed();
        released |= r.drag_stopped() || (r.changed() && !r.dragged());
    }
    if ch {
        // For undo; taken only on a change (see `slots`).
        let before = st.session.clone();
        if let Some(s) = chain_of(st, target).and_then(|c| c.get_mut(i)) {
            s.values = vals;
        }
        if !in_file(target) {
            st.live_slot(target, i);
            let down = ui.input(|i| i.pointer.any_down());
            if !st.gesture {
                st.commit_live(&crate::fx::name(&slot.effect), before);
                st.gesture = down;
            }
        } else {
            // The Waveform editor plays through the file's rack.
            st.live_file_slot(target, i);
            st.gesture = ui.input(|i| i.pointer.any_down());
        }
    }
    if released {
        st.gesture = false;
        // Effects that cannot retune while playing are rebuilt when a
        // change is finished.
        if !in_file(target) && crate::fx::is_fx(&slot.effect) {
            st.session_version += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(pos: Option<u8>, id: &str) -> EffectSlot {
        let mut s = new_slot(id);
        s.position = pos;
        s
    }

    #[test]
    fn slots_keep_their_rows_with_gaps() {
        let list = vec![slot(Some(2), "a"), slot(Some(4), "b"), slot(None, "c")];
        let r = rows(&list);
        assert_eq!(r[2], Some(0));
        assert_eq!(r[4], Some(1));
        assert_eq!(r[5], Some(2), "no row: right after the one before");
        assert_eq!(r[0], None);
    }

    #[test]
    fn a_drop_on_a_taken_row_pushes_down() {
        let mut list = vec![slot(Some(0), "a"), slot(Some(1), "b"), slot(Some(5), "c")];
        // Drop "c" on row 1: "b" moves to row 2.
        let order = place(&mut list, Some((2, 1)));
        let names: Vec<(String, Option<u8>)> = list
            .iter()
            .map(|s| (s.effect.clone(), s.position))
            .collect();
        assert_eq!(
            names,
            vec![
                ("a".into(), Some(0)),
                ("c".into(), Some(1)),
                ("b".into(), Some(2))
            ]
        );
        assert_eq!(order, vec![0, 2, 1]);
    }
}
