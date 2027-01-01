// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The dockable side panels.

use std::sync::Arc;

use egui::{pos2, vec2, Align2, FontId, Rect, RichText, Rounding, Sense, Shape, Stroke};

use crate::i18n::{mark, tr};
use crate::state::{Mode, State};
use crate::theme::{c, ca};
use crate::ui::{Caches, Tab};
use af2_core::time::format_time;

// ------------------------------------------------------------------ Files

pub fn files(ui: &mut egui::Ui, st: &mut State, _open: &mut Option<Tab>) {
    crate::files_panel::files(ui, st);
}

// ---------------------------------------------------------------- Markers

pub fn markers(ui: &mut egui::Ui, st: &mut State, caches: &mut Caches) {
    use af2_core::session::MarkerKind;
    ui.horizontal(|ui| {
        if ui.button(tr("➕ Add at Playhead (M)")).clicked() {
            st.add_marker();
        }
        egui::ComboBox::from_id_salt("marker-new-kind")
            .selected_text(st.marker_kind.label().to_string())
            .width(90.0)
            .show_ui(ui, |ui| {
                for k in MarkerKind::OFFERED {
                    let l = k.label().to_string();
                    ui.selectable_value(&mut st.marker_kind, k, l);
                }
            })
            .response
            .on_hover_text(tr("The kind new markers get"));
        ui.menu_button(tr("Export…"), |ui| {
            for (kind, what) in [
                (MarkerKind::Chapter, "Chapters"),
                (MarkerKind::AdSlot, "Ad Slots"),
            ] {
                ui.menu_button(what, |ui| {
                    for f in crate::chapters::Format::ALL {
                        if ui.button(f.name()).clicked() {
                            ui.close_menu();
                            export_markers(st, &kind, f);
                        }
                    }
                });
            }
        });
    });
    ui.separator();
    let mut jump = None;
    let mut remove = None;
    let mut changed = false;
    // A file's markers as they were, for its undo step.
    let file_before = match st.mode {
        Mode::Waveform => st.doc().map(|d| d.markers.clone()),
        Mode::Multitrack => None,
    };
    let markers: &mut Vec<af2_core::Marker> = match st.mode {
        Mode::Waveform => match st.doc_mut() {
            Some(d) => &mut d.markers,
            None => return,
        },
        Mode::Multitrack => &mut st.session.markers,
    };
    egui::Grid::new("markers")
        .striped(true)
        .num_columns(4)
        .show(ui, |ui| {
            for (i, m) in markers.iter_mut().enumerate() {
                if caches.marker_edit == Some(i) {
                    if ui.text_edit_singleline(&mut m.name).lost_focus() {
                        caches.marker_edit = None;
                        changed = true;
                    }
                } else {
                    let r = ui.selectable_label(false, &m.name);
                    if r.clicked() {
                        jump = Some((m.time, m.length));
                    }
                    if r.double_clicked() {
                        caches.marker_edit = Some(i);
                    }
                }
                ui.label(RichText::new(format_time(m.time)).monospace());
                egui::ComboBox::from_id_salt(("marker-kind", i))
                    .selected_text(m.kind.label().to_string())
                    .width(84.0)
                    .show_ui(ui, |ui| {
                        for k in MarkerKind::OFFERED {
                            let l = k.label().to_string();
                            changed |= ui.selectable_value(&mut m.kind, k, l).changed();
                        }
                    });
                if ui.small_button("✕").clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
    if let Some(i) = remove {
        markers.remove(i);
        changed = true;
    }
    if changed && st.mode == Mode::Multitrack {
        st.session_dirty = true;
        st.session_version += 1;
    }
    if let (true, Some(before), Some(d)) = (
        changed && st.mode == Mode::Waveform,
        file_before,
        st.doc_mut(),
    ) {
        // Saved in the file: an edit like any other (one undo step; a
        // name typed over several frames has none, but still counts).
        let now = std::mem::replace(&mut d.markers, before);
        d.edit_markers("Edit markers", |m| *m = now);
        d.dirty = true;
    }
    if let Some((t, len)) = jump {
        st.go_to_marker(t, len);
    }
}

/// Saves the chapter or ad list (Markers panel > Export).
fn export_markers(
    st: &mut State,
    kind: &af2_core::session::MarkerKind,
    f: crate::chapters::Format,
) {
    let (markers, duration, name) = match st.mode {
        Mode::Waveform => match st.doc() {
            Some(d) => (d.markers.clone(), d.duration(), d.name.clone()),
            None => return,
        },
        Mode::Multitrack => (
            st.session.markers.clone(),
            st.session.duration(),
            st.session.name.clone(),
        ),
    };
    let list = crate::chapters::of_kind(&markers, kind);
    if list.is_empty() {
        st.toast(format!("There are no {} markers to export.", kind.label()));
        return;
    }
    let stem = std::path::Path::new(&name)
        .file_stem()
        .map_or(name.clone(), |s| s.to_string_lossy().to_string());
    let suffix = if *kind == af2_core::session::MarkerKind::AdSlot {
        "ads"
    } else {
        "chapters"
    };
    let Some(path) = crate::file_dialog::FileDialog::new()
        .set_file_name(format!("{stem} {suffix}.{}", f.ext()))
        .add_filter(f.name(), &[f.ext()])
        .save_file()
    else {
        return;
    };
    match std::fs::write(&path, crate::chapters::render(&list, f)) {
        Ok(()) => {
            let warn = if *kind == af2_core::session::MarkerKind::Chapter {
                crate::chapters::warnings(&list, duration)
            } else {
                Vec::new()
            };
            if warn.is_empty() {
                st.toast(format!("Saved {} {}", list.len(), suffix));
            } else {
                st.toast(format!(
                    "Saved {} {}. Note: {}",
                    list.len(),
                    suffix,
                    warn.join(" ")
                ));
            }
        }
        Err(e) => st.error(format!("Could not save {}: {e}", path.display())),
    }
}

// ---------------------------------------------------------------- Effects

/// The effect picked in the Effects menu, to apply to the open file.
pub fn effects(ui: &mut egui::Ui, st: &mut State) {
    if let Some(id) = st.fx_pick.clone() {
        return audiform_effect(ui, st, &id);
    }
    let th = st.theme.clone();
    let e = st.effect;
    let mut vals = st.effect_values(e);
    let specs = e.params();
    ui.add_space(4.0);
    let on_wave = e == af2_dsp::Effect::GainEnvelope;
    if on_wave {
        crate::gain_envelope_ui::editor(ui, st, &mut vals);
    } else if specs.is_empty() {
        ui.label(RichText::new(tr("No settings.")).color(c(th.text_dim)));
    }
    for (i, p) in specs.iter().enumerate() {
        let mut slider = crate::widgets::Slider::new(&mut vals[i], p.min..=p.max).text(tr(p.name));
        if !p.unit.is_empty() {
            slider = slider.suffix(format!(" {}", p.unit));
        }
        if p.log {
            slider = slider.logarithmic(true);
        }
        ui.add(slider);
    }
    st.effect_values.insert(e, vals);
    ui.add_space(6.0);
    let (process, applies) = applies_to(st);
    ui.horizontal(|ui| {
        let apply = egui::Button::new(RichText::new(tr("Apply")).strong().color(th.on_accent()))
            .fill(c(th.accent));
        if ui
            .add_enabled(st.doc().is_some(), apply)
            .on_hover_text(process)
            .clicked()
        {
            st.mode = Mode::Waveform;
            st.apply_effect(e);
            if on_wave && st.doc().is_some() {
                // Its line is in the sound now: the next one starts flat.
                st.effect_values.remove(&e);
                st.effect_dialog = false;
            }
        }
        // (Shaped on the waveform, it is heard as the file plays.)
        let live = on_wave && st.doc().is_none_or(|d| d.buf.num_channels() <= 2);
        if !live && ui
            .button(tr("Preview"))
            .on_hover_text(tr("Play the processed selection without changing the file"))
            .clicked()
        {
            preview(st);
        }
        if ui.button(tr("Reset")).clicked() {
            st.effect_values.remove(&e);
        }
    });
    ui.label(RichText::new(applies).size(10.0).color(c(th.text_dim)));
    if e.realtime() {
        ui.label(
            RichText::new(tr("Also runs live: add it to a track in the Inspector."))
                .size(10.0)
                .color(c(th.text_dim)),
        );
    }
}

/// Apply's tip, and what it will change.
fn applies_to(st: &State) -> (&'static str, &'static str) {
    match st.doc() {
        Some(d) if d.sel.is_some() => (tr("Process the selection"), tr("Applies to: selection")),
        Some(_) => (tr("Process the whole file"), tr("Applies to: whole file")),
        None => (tr("Process: no file open"), tr("Applies to: no file open")),
    }
}

/// Where the window's effect sits in the borrowed chain: past any slot a
/// rack has, so its widgets are never taken for a rack window's.
pub const DIALOG_SLOT: usize = 40;

/// An Audiform effect applied to the selection or file: the same face as
/// in a rack, then Apply, Preview and Reset.
fn audiform_effect(ui: &mut egui::Ui, st: &mut State, id: &str) {
    let th = st.theme.clone();
    let mut slot = crate::rack::new_slot(id);
    if let Some((vals, data)) = st.fx_values.get(id).cloned() {
        for (v, kept) in slot.values.iter_mut().zip(vals) {
            *v = kept;
        }
        slot.data = data;
    }
    // The face edits a slot of a rack: lend it one in place of the file's,
    // which must not hear of it.
    let mut lent = vec![crate::rack::new_slot(""); DIALOG_SLOT];
    lent.push(slot);
    let held = std::mem::replace(&mut st.file_chain, lent);
    let live = std::mem::replace(&mut st.file_live, false);
    crate::rack::face(ui, st, crate::rack::FILE, DIALOG_SLOT, id, &th);
    st.file_live = live;
    let lent = std::mem::replace(&mut st.file_chain, held);
    let Some(slot) = lent.into_iter().nth(DIALOG_SLOT) else { return };
    // (The Reverb's tabs change which effect it is.)
    st.fx_pick = Some(slot.effect.clone());
    st.fx_values
        .insert(slot.effect.clone(), (slot.values.clone(), slot.data.clone()));
    ui.add_space(6.0);
    let (process, applies) = applies_to(st);
    ui.horizontal(|ui| {
        let apply = egui::Button::new(RichText::new(tr("Apply")).strong().color(th.on_accent()))
            .fill(c(th.accent));
        if ui
            .add_enabled(st.doc().is_some(), apply)
            .on_hover_text(process)
            .clicked()
        {
            apply_audiform(st, slot.clone());
        }
        if ui
            .add_enabled(st.doc().is_some(), egui::Button::new(tr("Preview")))
            .on_hover_text(tr("Play up to 30 seconds of the processed selection without changing the file"))
            .clicked()
        {
            preview_audiform(st, &slot);
        }
        if ui.button(tr("Reset")).clicked() {
            st.fx_values.remove(&slot.effect);
        }
        ui.label(RichText::new(applies).size(10.0).color(c(th.text_dim)));
    });
}

/// Applies one effect to the selection or file, to repeat later.
fn apply_audiform(st: &mut State, slot: af2_core::EffectSlot) {
    let name = crate::fx::name(&slot.effect);
    let chain = vec![slot];
    let rack = af2_core::Rack::default();
    if crate::rack::run_chain(st, &chain, rack, &name, |_| {}) {
        st.last_chain = Some((chain, rack, false));
        st.last_effect = None;
        st.last_heal = None;
    }
    st.mode = Mode::Waveform;
}

fn preview_audiform(st: &mut State, slot: &af2_core::EffectSlot) {
    let Some(d) = st.doc() else { return };
    let mut r = d.target();
    r.end = r.end.min(r.start + 30 * d.buf.rate as usize);
    let mut seg = d.buf.slice(r);
    crate::fx::process_in_place(slot, &mut seg, &af2_dsp::watch::Watch::default());
    play_once(st, seg);
}

fn preview(st: &mut State) {
    let vals = st.effect_values(st.effect);
    let Some(d) = st.doc() else { return };
    let r = d.target();
    let seg = d.buf.slice(r);
    let out = st.effect.process(&seg, &vals);
    play_once(st, out);
}

/// Plays a processed piece by itself.
fn play_once(st: &mut State, out: af2_core::AudioBuffer) {
    let len = out.duration_secs();
    if let Some(eng) = &mut st.engine {
        eng.set_program(af2_engine::buffer_program(Arc::new(out)));
        eng.play(0.0, None, false, len);
    }
    // Force the normal program back on the next play.
    st.session_version += 1;
}

// ---------------------------------------------------------------- History

pub fn history(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    ui.horizontal(|ui| {
        if ui.button(tr("⟲ Undo")).clicked() {
            st.undo();
        }
        if ui.button(tr("⟳ Redo")).clicked() {
            st.redo();
        }
    });
    ui.separator();
    // Undo steps oldest first, then the steps that can be redone.
    let (labels, ahead): (Vec<String>, Vec<String>) = match st.mode {
        Mode::Waveform => st
            .doc()
            .map(|d| {
                (
                    d.history.labels().map(str::to_string).collect(),
                    d.history.redo_labels().map(str::to_string).collect(),
                )
            })
            .unwrap_or_default(),
        Mode::Multitrack => (
            st.session_history.labels().map(str::to_string).collect(),
            st.session_history.redo_labels().map(str::to_string).collect(),
        ),
    };
    let now = labels.len();
    let first = if st.mode == Mode::Waveform {
        tr("🗁 Open")
    } else {
        tr("☰ Session")
    };
    // Row k is the state after k steps; clicking one undoes or redoes to it.
    let mut go: Option<usize> = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            let rows = std::iter::once(first.to_string())
                .chain(labels.iter().chain(&ahead).map(|l| format!("• {}", tr(l))));
            for (k, text) in rows.enumerate() {
                // The current point is marked and bold (not filled: some
                // themes' selection colour is too close to their text).
                let t = if k == now {
                    RichText::new(format!("▶ {text}")).strong().color(c(th.text))
                } else if k > now {
                    RichText::new(text).color(c(th.text_dim))
                } else {
                    RichText::new(text).color(c(th.text))
                };
                let r = ui
                    .selectable_label(false, t)
                    .on_hover_text(tr("Click to go back or forward to this point"));
                if r.clicked() && k != now {
                    go = Some(k);
                }
            }
        });
    if let Some(k) = go {
        for _ in k..now {
            st.undo();
        }
        for _ in now..k {
            st.redo();
        }
    }
    ui.label(
        RichText::new(tr!("{0} undo step(s)", now))
            .size(10.0)
            .color(c(th.text_dim)),
    );
}

// ----------------------------------------------------------------- Levels

pub fn levels(ui: &mut egui::Ui, st: &mut State) {
    use crate::meters::{self, MeterKind, PeakHold, Response};
    let th = st.theme.clone();
    let prefs = st.prefs.meters;
    let rect = ui.available_rect_before_wrap();
    let (rect, resp) = ui.allocate_exact_size(rect.size(), Sense::click());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::ZERO, c(th.panel));
    // L on top, the scale between, R below (clear of the panel's corners).
    let latch_w = if prefs.clip { 12.0 } else { 0.0 };
    // Room on the right for the loudness readout, when it fits.
    let lufs_w = if prefs.lufs && rect.width() > 300.0 && rect.height() > 22.0 {
        118.0
    } else {
        0.0
    };
    let bars = Rect::from_min_max(
        rect.min + vec2(18.0, 4.0),
        pos2(rect.right() - 8.0 - latch_w - lufs_w, rect.bottom() - 6.0),
    );
    if lufs_w > 0.0 {
        let area = Rect::from_min_max(
            pos2(rect.right() - lufs_w, rect.top() + 2.0),
            pos2(rect.right() - 2.0, rect.bottom() - 2.0),
        );
        lufs_readout(ui, &p, area, st, &th);
    }
    // A surround file: a bar for each of its channels, before the fold.
    if !st.src_levels.is_empty() {
        let n = st.src_levels.len();
        let names = af2_space::channels::names(n, st.doc().and_then(|d| d.speaker_mask()));
        let gap = 2.0;
        let bar_h = ((bars.height() - gap * (n as f32 - 1.0)) / n as f32).max(2.0);
        for (i, ch) in st.src_levels.iter().enumerate() {
            let r = Rect::from_min_size(
                pos2(bars.left(), bars.top() + i as f32 * (bar_h + gap)),
                vec2(bars.width(), bar_h),
            );
            meters::draw_channel(&p, r, ch, &prefs, &th);
            p.text(
                pos2(rect.left() + 3.0, r.center().y),
                Align2::LEFT_CENTER,
                names.get(i).map_or("", |s| s.as_str()),
                FontId::proportional(if bar_h < 9.0 { 7.5 } else { 9.0 }),
                c(th.text_dim),
            );
            if prefs.clip {
                meters::draw_clip_latch(&p, meters::clip_latch(r), ch.clipped, &th);
            }
        }
        if resp.clicked() {
            for ch in &mut st.src_levels {
                ch.clipped = false;
                ch.reset_hold(prefs.kind);
            }
        }
        resp.on_hover_text(format!(
            "Each of the file's {n} channels before it is folded or placed around \
             the head. Click to clear the clip lights and peak hold"
        ));
        return;
    }
    let gap = if bars.height() > 30.0 { 13.0 } else { 3.0 };
    let bar_h = ((bars.height() - gap) / 2.0).max(2.0);
    for (i, ch) in st.levels.ch.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(bars.left(), bars.top() + i as f32 * (bar_h + gap)),
            vec2(bars.width(), bar_h),
        );
        meters::draw_channel(&p, r, ch, &prefs, &th);
        p.text(
            pos2(rect.left() + 5.0, r.center().y),
            Align2::LEFT_CENTER,
            if i == 0 { "L" } else { "R" },
            FontId::proportional(10.0),
            c(th.text_dim),
        );
        if prefs.clip {
            meters::draw_clip_latch(&p, meters::clip_latch(r), ch.clipped, &th);
        }
    }
    if gap > 10.0 {
        let strip = Rect::from_min_size(
            pos2(bars.left(), bars.top() + bar_h),
            vec2(bars.width(), gap),
        );
        meters::draw_scale(&p, strip, prefs.floor(), &th);
    }
    // A click clears the clip lights and the peak-hold lines.
    if resp.clicked() {
        st.levels.clear_clips();
        st.levels.reset_holds(prefs.kind);
    }
    let hint = if prefs.clip && st.levels.ch.iter().any(|c| c.clipped) {
        "Click to clear the clip lights and peak hold. Right-click for the meter settings"
    } else {
        "Click to reset the peak hold. Right-click for the meter settings"
    };
    let resp = resp.on_hover_text(hint);
    let mut m = prefs;
    resp.context_menu(|ui| {
        ui.menu_button(tr("Range"), |ui| {
            for r in meters::RANGES {
                if ui
                    .radio(m.range_db == r, format!("-{r} dB to 0 dB"))
                    .clicked()
                {
                    m.range_db = r;
                    ui.close_menu();
                }
            }
        });
        ui.menu_button(tr("Response"), |ui| {
            for r in Response::ALL {
                if ui.radio(m.response == r, r.label()).clicked() {
                    m.response = r;
                    ui.close_menu();
                }
            }
        });
        ui.menu_button(tr("Peak Hold"), |ui| {
            for h in PeakHold::ALL {
                if ui.radio(m.hold == h, h.label()).clicked() {
                    m.hold = h;
                    ui.close_menu();
                }
            }
        });
        ui.menu_button(tr("Meter Type"), |ui| {
            for k in MeterKind::ALL {
                if ui.radio(m.kind == k, k.label()).clicked() {
                    m.kind = k;
                    ui.close_menu();
                }
            }
        });
        ui.checkbox(&mut m.clip, tr("Show Clip Indicators"));
        ui.checkbox(&mut m.lufs, tr("Show LUFS"));
        ui.separator();
        if ui.button(tr("Reset Peak Hold and Clip Lights")).clicked() {
            st.levels.clear_clips();
            st.levels.reset_holds(m.kind);
            ui.close_menu();
        }
    });
    if m != st.prefs.meters {
        if m.kind != st.prefs.meters.kind {
            st.levels.reset_holds(m.kind);
        }
        st.prefs.meters = m;
        st.prefs.save();
    }
}

// ------------------------------------------------------------ Phase scope

// --------------------------------------------------------------- Spectrum

pub fn spectrum(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    let avail = ui.available_rect_before_wrap();
    let (rect, _) = ui.allocate_exact_size(avail.size(), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::same(th.rounding), c(th.wave_background));
    let (frames, rate) = st.scope_frames(4096);
    let mono: Vec<f32> = frames.iter().map(|f| (f[0] + f[1]) * 0.5).collect();
    let col = af2_dsp::fft::spectrogram(&mono, 0, mono.len(), 1, 4096);
    let bins = &col[0];
    let ny = rate as f32 / 2.0;
    let x_of = |f: f32| rect.left() + ((f.max(20.0) / 20.0).ln() / (ny / 20.0).ln()) * rect.width();
    let y_of = |db: f32| rect.top() + ((-db) / 100.0).clamp(0.0, 1.0) * rect.height();
    for f in [100.0f32, 1000.0, 10_000.0] {
        let x = x_of(f);
        p.line_segment(
            [pos2(x, rect.top()), pos2(x, rect.bottom())],
            Stroke::new(1.0_f32, c(th.grid)),
        );
        p.text(
            pos2(x + 2.0, rect.bottom() - 2.0),
            Align2::LEFT_BOTTOM,
            if f >= 1000.0 {
                format!("{}k", f / 1000.0)
            } else {
                format!("{f}")
            },
            FontId::proportional(9.0),
            c(th.text_dim),
        );
    }
    let mut pts = Vec::new();
    let n = bins.len();
    for (i, db) in bins.iter().enumerate().skip(1) {
        let f = i as f32 / n as f32 * ny;
        pts.push(pos2(x_of(f), y_of(*db)));
    }
    let mut fill = pts.clone();
    fill.push(pos2(rect.right(), rect.bottom()));
    fill.push(pos2(rect.left(), rect.bottom()));
    if th.glow > 0.0 {
        p.add(Shape::line(
            pts.clone(),
            Stroke::new(4.0_f32, ca(th.accent, (40.0 * th.glow) as u8)),
        ));
    }
    p.add(Shape::line(pts, Stroke::new(1.5_f32, c(th.accent))));
}

/// Short-term and integrated loudness beside the Levels bars, coloured
/// against the Loudness panel's target. A click opens that panel.
fn lufs_readout(ui: &mut egui::Ui, p: &egui::Painter, area: Rect, st: &mut State, th: &crate::theme::Theme) {
    let m = &st.loudness;
    let (_, target, _) =
        crate::loudness_meter::TARGETS[m.target.min(crate::loudness_meter::TARGETS.len() - 1)];
    let col = |v: Option<f64>| match v.map(|v| crate::loudness_meter::verdict(v, target)) {
        Some(std::cmp::Ordering::Equal) => c(th.meter_low),
        Some(std::cmp::Ordering::Greater) => c(th.meter_high),
        _ => c(th.text),
    };
    let show = |v: Option<f64>| v.map_or("—".to_string(), |v| format!("{v:.1}"));
    let (sh, int) = (m.live.short_term(), m.live.integrated());
    p.rect_filled(area, Rounding::same(3.0), c(th.panel_raised));
    let big = (area.height() * 0.42).clamp(10.0, 18.0);
    let small = (big * 0.62).max(8.0);
    let x = area.left() + 6.0;
    let (y1, y2) = if area.height() > 34.0 {
        (area.center().y - big * 0.55, area.center().y + big * 0.6)
    } else {
        (area.center().y - small * 0.5, area.center().y + small * 0.6)
    };
    let sz = if area.height() > 34.0 { big } else { small + 1.0 };
    p.text(pos2(x, y1), Align2::LEFT_CENTER, "S", FontId::proportional(small), c(th.text_dim));
    // Numbers right-aligned in their own column, the unit in its own
    // column after them: they never meet, however wide the number.
    let num_x = area.right() - 40.0;
    p.text(pos2(num_x, y1), Align2::RIGHT_CENTER, show(sh), FontId::monospace(sz), col(sh));
    p.text(pos2(x, y2), Align2::LEFT_CENTER, "I", FontId::proportional(small), c(th.text_dim));
    p.text(pos2(num_x, y2), Align2::RIGHT_CENTER, show(int), FontId::monospace(sz), col(int));
    p.text(
        pos2(area.right() - 6.0, area.center().y),
        Align2::RIGHT_CENTER,
        "LUFS",
        FontId::proportional(small),
        c(th.text_dim),
    );
    let resp = ui.interact(area, ui.id().with("levels-lufs"), Sense::click());
    if resp.clicked() {
        st.want_loudness = true;
    }
    resp.on_hover_text(tr(
        "Short-term (last 3 s) and integrated loudness of what is playing. Click for the Loudness panel",
    ));
}

// -------------------------------------------------------- Level Statistics

pub fn statistics(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    let what = match st.mode {
        Mode::Waveform => st.doc().map(|d| {
            if d.sel.is_some() {
                mark("selection")
            } else {
                mark("file")
            }
        }),
        Mode::Multitrack => Some(if st.session_sel.is_some() {
            mark("mix selection")
        } else {
            mark("mix")
        }),
    };
    let Some(what) = what else {
        ui.label(RichText::new(tr("Open a file to measure it.")).color(c(th.text_dim)));
        return;
    };
    if ui.button(tr!("Scan {0}", tr(what))).clicked() {
        let buf = match st.mode {
            Mode::Waveform => {
                let d = st.doc().unwrap();
                d.buf.slice(d.target())
            }
            Mode::Multitrack => {
                let (a, b) = st.session_sel.unwrap_or((0.0, st.session.duration()));
                st.render_mix(a, b, false)
            }
        };
        st.stats = Some((what.to_string(), af2_dsp::loudness::analyze(&buf)));
    }
    if let Some((label, s)) = &st.stats {
        ui.label(
            RichText::new(tr!("Last scan: {0}", tr(label)))
                .size(10.0)
                .color(c(th.text_dim)),
        );
        egui::Grid::new("stats")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                let row = |ui: &mut egui::Ui, k: &str, v: String| {
                    ui.label(tr(k));
                    ui.label(RichText::new(v).monospace().color(c(th.accent)));
                    ui.end_row();
                };
                row(
                    ui,
                    mark("Integrated loudness"),
                    s.integrated_lufs
                        .map_or("—".into(), |l| format!("{l:.1} LUFS")),
                );
                row(ui, mark("True peak"), format!("{:.1} dBTP", s.true_peak_db));
                row(
                    ui,
                    mark("Sample peak"),
                    format!("{:.1} dBFS", s.sample_peak_db),
                );
                row(ui, "RMS", format!("{:.1} dBFS", s.rms_db));
                row(
                    ui,
                    mark("DC offset"),
                    format!("{:.4} %", s.dc_offset * 100.0),
                );
                row(ui, mark("Duration"), format_time(s.duration));
            });
        ui.add_space(4.0);
        if let Some(l) = s.integrated_lufs {
            for (name, target, tp) in [
                (mark("Podcast (stereo)"), -16.0, -1.0),
                (mark("Streaming"), -14.0, -1.0),
                (mark("Broadcast (EBU R128)"), -23.0, -1.0),
            ] {
                let ok = (l - target).abs() <= 1.0 && s.true_peak_db <= tp;
                ui.label(
                    RichText::new(format!(
                        "{} {}: {target} LUFS",
                        if ok { "✔" } else { "•" },
                        tr(name)
                    ))
                    .size(10.0)
                    .color(if ok { c(th.meter_low) } else { c(th.text_dim) }),
                );
            }
        }
    }
}

// ------------------------------------------------------------------ Range

pub fn range(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    let (sel, view) = match st.mode {
        Mode::Waveform => match st.doc() {
            Some(d) => (d.sel, d.view),
            None => return,
        },
        Mode::Multitrack => (st.session_sel, st.session_view),
    };
    let mut changed_sel = None;
    let mut changed_view = None;
    let mut changed_end: Option<Option<f64>> = None;
    egui::Grid::new("range").num_columns(4).show(ui, |ui| {
        ui.label("");
        for h in [mark("Start"), mark("End"), mark("Duration")] {
            ui.label(RichText::new(tr(h)).size(10.0).color(c(th.text_dim)));
        }
        ui.end_row();
        ui.label(tr("Selection"));
        let (mut a, mut b) = sel.unwrap_or((0.0, 0.0));
        let ra = ui.add(
            egui::DragValue::new(&mut a)
                .speed(0.01)
                .range(0.0..=f64::MAX)
                .custom_formatter(|v, _| format_time(v)),
        );
        let rb = ui.add(
            egui::DragValue::new(&mut b)
                .speed(0.01)
                .range(0.0..=f64::MAX)
                .custom_formatter(|v, _| format_time(v)),
        );
        ui.label(RichText::new(format_time((b - a).max(0.0))).monospace());
        if ra.changed() || rb.changed() {
            changed_sel = Some((a.min(b), a.max(b)));
        }
        ui.end_row();
        ui.label(tr("View"));
        let (mut s, mut e) = (view.start, view.start + view.len);
        let rs = ui.add(
            egui::DragValue::new(&mut s)
                .speed(0.01)
                .range(0.0..=f64::MAX)
                .custom_formatter(|v, _| format_time(v)),
        );
        let re = ui.add(
            egui::DragValue::new(&mut e)
                .speed(0.01)
                .range(0.0..=f64::MAX)
                .custom_formatter(|v, _| format_time(v)),
        );
        ui.label(RichText::new(format_time(view.len)).monospace());
        if (rs.changed() || re.changed()) && e > s {
            changed_view = Some(crate::state::View {
                start: s,
                len: e - s,
            });
        }
        ui.end_row();
        // A session's zoom out stops at this end (off: four hours, or the
        // content and a tenth).
        if st.mode == Mode::Multitrack {
            let cur = st.session.view_end;
            let mut on = cur.is_some();
            let mut end = cur.unwrap_or_else(|| (st.session.duration() * 1.1).max(10.0));
            let r = ui
                .checkbox(&mut on, tr("Zoom-out end"))
                .on_hover_text(tr("Cap how far the session zooms out: the view never reaches past this time"));
            let rv = ui.add_enabled(
                on,
                egui::DragValue::new(&mut end)
                    .speed(0.1)
                    .range(1.0..=f64::MAX)
                    .custom_formatter(|v, _| format_time(v)),
            );
            if on && ui.small_button(tr("Here")).on_hover_text(tr("Set it to the end of the view now")).clicked() {
                end = view.start + view.len;
                changed_end = Some(Some(end));
            }
            ui.end_row();
            if r.changed() || rv.changed() {
                changed_end = Some(on.then_some(end));
            }
        }
    });
    if let Some(e) = changed_end {
        if e != st.session.view_end {
            let before = st.session.clone();
            st.session.view_end = e;
            st.commit_session("Zoom-out end", before);
            let lim = st.session_limits();
            st.session_view.limit(&lim);
            if let Some(e) = e {
                if st.session_view.start + st.session_view.len > e {
                    st.session_view.start = (e - st.session_view.len).max(0.0);
                }
            }
        }
    }
    match st.mode {
        Mode::Waveform => {
            if let Some(d) = st.doc_mut() {
                if let Some(s) = changed_sel {
                    d.sel = Some(s);
                }
                if let Some(v) = changed_view {
                    d.view = v;
                }
            }
        }
        Mode::Multitrack => {
            if let Some(s) = changed_sel {
                st.session_sel = Some(s);
            }
            if let Some(v) = changed_view {
                st.session_view = v;
            }
        }
    }
}
