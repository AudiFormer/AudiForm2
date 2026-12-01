// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! AF2 Drums' window, for one drum track at a time: the kit preset at the
//! top, then a row per piece group with a pad to hear it, the kit it comes
//! from (mix and match), its level and its tuning. A movable window like
//! the synth's: it stays open while you work. Edits play at once; each
//! drag or click is one undo step.

use std::cell::Cell;

use egui::{vec2, RichText, Sense, Stroke};

use af2_core::drums::{DrumKit, DrumMix, DrumPart, PartSetup};
use af2_core::TrackId;

use crate::i18n::tr;
use crate::state::State;
use crate::theme::{c, ca, lerp, Theme};

thread_local! {
    static OPEN: Cell<Option<TrackId>> = const { Cell::new(None) };
}

/// The MIDI channel and velocity pads play with.
const PAD_CHANNEL: u8 = 9;
const PAD_VELOCITY: u8 = 110;
const PAD_W: f32 = 96.0;
const ROW_H: f32 = 28.0;

/// Opens AF2 Drums' window for track `id` (or brings it to that track).
pub fn open(id: TrackId) {
    OPEN.with(|o| o.set(Some(id)));
}

/// Opens it, or closes it when it already shows track `id`.
pub fn toggle(id: TrackId) {
    OPEN.with(|o| o.set(if o.get() == Some(id) { None } else { Some(id) }));
}

/// The track whose AF2 Drums window is open.
pub fn shown() -> Option<TrackId> {
    OPEN.with(Cell::get)
}

pub fn close() {
    OPEN.with(|o| o.set(None));
}

/// The key a piece group's pad plays (General MIDI drum map).
pub fn pad_key(p: DrumPart) -> u8 {
    match p {
        DrumPart::Kick => 36,
        DrumPart::Snare => 38,
        DrumPart::HiHats => 42,
        DrumPart::Toms => 45,
        DrumPart::Cymbals => 49,
        DrumPart::Percussion => 54,
    }
}

/// Draws the window while one is open.
pub fn window(ctx: &egui::Context, st: &mut State) {
    let Some(id) = shown() else {
        return;
    };
    let Some(ti) = st.session.track_index(id) else {
        close();
        return;
    };
    let Some(kit) = st.session.tracks[ti].drum_kit() else {
        // The track plays something else now.
        close();
        return;
    };
    let th = st.theme.clone();
    let name = st.session.tracks[ti].name.clone();
    let mut open = true;
    let mut preset = None;
    crate::ui::popup(
        ctx,
        egui::Id::new(("af2-popup", "drums_ui.rs", 0)),
        RichText::new(format!("AF2 Drums: {name}")).strong(),
    )
    .id(egui::Id::new("af2-drums-window"))
    .open(&mut open)
    .collapsible(false)
    .resizable(false)
    .show(ctx, |ui| {
        preset = body(ui, st, ti, kit, &th);
    });
    if let Some(k) = preset {
        crate::instruments::choose_kit(st, ti, Some(k));
    }
    if !open {
        st.audition_all_off();
        close();
    }
}

fn caps(ui: &mut egui::Ui, th: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .size(11.0)
            .strong()
            .extra_letter_spacing(1.5)
            .color(c(th.accent)),
    );
}

/// The window's inside. Returns a kit preset picked.
fn body(ui: &mut egui::Ui, st: &mut State, ti: usize, kit: DrumKit, th: &Theme) -> Option<DrumKit> {
    let mut mix = st.session.tracks[ti].instrument.kit_mix;
    let start = mix;
    let mut preset = None;
    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
    // The kit preset.
    ui.horizontal(|ui| {
        caps(ui, th, "KIT");
        let mut k = DrumKit::ALL.iter().position(|x| *x == kit).unwrap_or(0);
        let names: Vec<&str> = DrumKit::ALL.iter().map(|k| k.name()).collect();
        let tips: Vec<String> = DrumKit::ALL
            .iter()
            .map(|k| format!("{}. Every piece comes from it (levels and tuning stay)", k.blurb()))
            .collect();
        let tips: Vec<&str> = tips.iter().map(String::as_str).collect();
        if crate::widgets::segmented(ui, &mut k, &names, &tips).changed() {
            preset = Some(DrumKit::ALL[k]);
        }
        let mixed = DrumPart::ALL.into_iter().any(|p| mix.source(p, kit) != kit);
        if mixed {
            ui.label(RichText::new(tr("mixed")).italics().color(c(th.accent_alt)))
                .on_hover_text(tr("Some pieces come from another kit. Pick the kit again to take them all from it."));
            if ui
                .small_button(tr("Use whole kit"))
                .on_hover_text(format!("Every piece from the {}", kit.name()))
                .clicked()
            {
                preset = Some(kit);
            }
        }
    });
    ui.label(
        RichText::new(kit.blurb())
            .size(11.0)
            .italics()
            .color(c(th.text_dim)),
    );
    ui.add_space(2.0);
    egui::Frame::group(ui.style())
        .fill(lerp(th.panel, th.background, 0.35))
        .inner_margin(egui::Margin::same(10.0))
        .show(ui, |ui| {
            ui.spacing_mut().slider_width = 150.0;
            egui::Grid::new(("af2-drums-pieces", ti))
                .num_columns(5)
                .spacing([14.0, 6.0])
                .min_row_height(ROW_H)
                .show(ui, |ui| {
                    for h in ["PIECE", "FROM KIT", "LEVEL", "TUNE", ""] {
                        ui.label(
                            RichText::new(h)
                                .size(10.0)
                                .extra_letter_spacing(1.0)
                                .color(c(th.text_dim)),
                        );
                    }
                    ui.end_row();
                    for p in DrumPart::ALL {
                        pad(ui, st, ti, p, th);
                        let src = mix.source(p, kit);
                        let mut k = DrumKit::ALL.iter().position(|x| *x == src).unwrap_or(0);
                        let names: Vec<&str> = DrumKit::ALL.iter().map(|k| k.short()).collect();
                        let tips: Vec<String> = DrumKit::ALL
                            .iter()
                            .map(|k| format!("{} from the {}", p.name(), k.name()))
                            .collect();
                        let tips: Vec<&str> = tips.iter().map(String::as_str).collect();
                        if crate::widgets::segmented(ui, &mut k, &names, &tips).changed() {
                            let k = DrumKit::ALL[k];
                            mix.part_mut(p).source = (k != kit).then_some(k);
                        }
                        let part = mix.part_mut(p);
                        ui.add(
                            crate::widgets::Slider::new(
                                &mut part.level_db,
                                PartSetup::LEVEL_MIN..=PartSetup::LEVEL_MAX,
                            )
                            .step_by(0.1)
                            .suffix(" dB"),
                        )
                        .on_hover_text(format!("{} level", p.name()));
                        ui.add(
                            crate::widgets::Slider::new(
                                &mut part.tune,
                                -PartSetup::TUNE_MAX..=PartSetup::TUNE_MAX,
                            )
                            .step_by(0.1)
                            .suffix(" st"),
                        )
                        .on_hover_text(format!("{} tuning in semitones", p.name()));
                        let level_tune_set = part.level_db != 0.0 || part.tune != 0.0;
                        if ui
                            .add_enabled(level_tune_set, egui::Button::new("↺").small())
                            .on_hover_text(tr("Back to its own level and tuning"))
                            .clicked()
                        {
                            part.level_db = 0.0;
                            part.tune = 0.0;
                        }
                        ui.end_row();
                    }
                });
        });
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!mix.is_default(), egui::Button::new(tr("Reset All Pieces")))
            .on_hover_text(tr("Every piece from the kit, at its own level and tuning"))
            .clicked()
        {
            mix = DrumMix::default();
        }
        ui.label(
            RichText::new(tr(
                "Press a pad to hear it. Each piece group can come from any kit.",
            ))
            .size(11.0)
            .color(c(th.text_dim)),
        );
    });
    // Edits play at once; one undo step a gesture.
    let down = ui.input(|i| i.pointer.any_down());
    if mix != start {
        let before = st.session.clone();
        st.session.tracks[ti].instrument.kit_mix = mix;
        st.live_instrument(ti);
        if !st.gesture {
            st.commit_live("Drum Pieces", before);
            st.gesture = down;
        }
    }
    if !down {
        st.gesture = false;
    }
    preset.filter(|k| *k != kit || mix.parts.iter().any(|p| p.source.is_some()))
}

/// A piece group's pad: its name, lit while held; pressing it plays the
/// piece through the track's kit.
fn pad(ui: &mut egui::Ui, st: &mut State, ti: usize, p: DrumPart, th: &Theme) {
    let (rect, resp) = ui.allocate_exact_size(vec2(PAD_W, ROW_H - 2.0), Sense::click_and_drag());
    let held = resp.is_pointer_button_down_on();
    let was_id = ui.id().with(("pad-held", ti, p as usize));
    let was: bool = ui.ctx().data(|d| d.get_temp(was_id)).unwrap_or(false);
    let key = pad_key(p);
    if held && !was {
        st.audition_on(ti, key, PAD_VELOCITY, 0.0, PAD_CHANNEL);
    } else if !held && was {
        st.audition_off(key, PAD_CHANNEL);
    }
    ui.ctx().data_mut(|d| d.insert_temp(was_id, held));
    let p_ = ui.painter();
    let fill = if held {
        ca(th.accent, 140)
    } else if resp.hovered() {
        ca(th.accent, 60)
    } else {
        ca(th.accent, 26)
    };
    p_.rect_filled(rect, 4.0, fill);
    p_.rect_stroke(
        rect,
        4.0,
        Stroke::new(
            1.0_f32,
            if held {
                c(th.accent)
            } else {
                ca(th.accent, 150)
            },
        ),
    );
    // A little lit square, like a drum machine's pad light.
    let led = egui::Rect::from_center_size(rect.left_center() + vec2(10.0, 0.0), vec2(6.0, 6.0));
    p_.rect_filled(
        led,
        1.0,
        if held {
            c(th.accent)
        } else {
            ca(th.text_dim, 120)
        },
    );
    p_.text(
        rect.center() + vec2(6.0, 0.0),
        egui::Align2::CENTER_CENTER,
        p.name(),
        egui::FontId::proportional(12.0),
        if held {
            c(th.text)
        } else {
            lerp(th.text, th.accent, 0.25)
        },
    );
    resp.on_hover_text(format!("Press to hear the {}", p.name().to_lowercase()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature_tests::Ui;

    fn drum_state() -> (State, TrackId) {
        let mut st = State::new();
        st.mode = crate::state::Mode::Multitrack;
        st.session.tracks.clear();
        let id = st.add_track_kind(af2_core::TrackKind::Midi);
        let ti = st.session.track_index(id).unwrap();
        st.session.tracks[ti].instrument.kit = Some(DrumKit::BedroomPop);
        (st, id)
    }

    #[test]
    fn every_pad_plays_a_key_of_its_own_group() {
        for p in DrumPart::ALL {
            assert_eq!(DrumPart::of(pad_key(p)), Some(p), "{}", p.name());
        }
    }

    #[test]
    fn the_window_opens_as_a_titled_window_with_a_row_per_piece() {
        let (mut st, id) = drum_state();
        open(id);
        let mut ui = Ui::new(1280.0, 800.0);
        for _ in 0..3 {
            ui.frame(vec![], |ctx| window(ctx, &mut st));
        }
        let texts = ui.texts();
        let title = format!("AF2 Drums: {}", st.session.tracks[0].name);
        assert!(texts.contains(&title), "{texts:?}");
        for p in DrumPart::ALL {
            assert!(
                texts.iter().any(|t| t == p.name()),
                "{} row: {texts:?}",
                p.name()
            );
        }
        assert!(texts.iter().any(|t| t == DrumKit::LofiPop.name()));
        assert_eq!(shown(), Some(id));
        // It stays open frame after frame (a window, not a dropdown).
        ui.frame(vec![Ui::press(egui::pos2(5.0, 5.0), true)], |ctx| {
            window(ctx, &mut st)
        });
        ui.frame(vec![Ui::press(egui::pos2(5.0, 5.0), false)], |ctx| {
            window(ctx, &mut st)
        });
        assert_eq!(shown(), Some(id));
        // Taking the kit off the track closes it.
        st.session.tracks[0].instrument.kit = None;
        ui.frame(vec![], |ctx| window(ctx, &mut st));
        assert_eq!(shown(), None);
    }

    #[test]
    fn picking_another_kit_for_a_piece_mixes_and_undoes() {
        let (mut st, id) = drum_state();
        open(id);
        let mut ui = Ui::new(1280.0, 800.0);
        for _ in 0..3 {
            ui.frame(vec![], |ctx| window(ctx, &mut st));
        }
        // The rows' kit choices use the short names (the preset row has
        // the full ones): the first is the Kick row's.
        let short = DrumKit::LofiPop.short();
        let n = ui.texts().iter().filter(|t| t.as_str() == short).count();
        assert_eq!(n, DrumPart::ALL.len(), "a kit choice per row");
        let first = ui.find(short).unwrap();
        ui.frame(vec![Ui::press(first, true)], |ctx| window(ctx, &mut st));
        ui.frame(vec![Ui::press(first, false)], |ctx| window(ctx, &mut st));
        let mix = st.session.tracks[0].instrument.kit_mix;
        assert_eq!(
            mix.source(DrumPart::Kick, DrumKit::BedroomPop),
            DrumKit::LofiPop
        );
        st.undo();
        assert!(st.session.tracks[0].instrument.kit_mix.is_default());
        close();
    }
}
