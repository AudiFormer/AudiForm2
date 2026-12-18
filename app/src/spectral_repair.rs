// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Spectral Repair, in the Waveform editor: the window that sets how an
//! area of the spectrum is healed from its surroundings (Attenuate,
//! Replace, Pattern, Partials + Noise; see `af2_dsp::spectral_edit::heal`),
//! with Compare to hear the result before Render.
//!
//! Its settings are kept in the preferences, and the quick tools use
//! whatever was last set there with no dialog: the Spot Healing Brush
//! when a stroke is let go, and Auto Heal Selection (on the spectral
//! selection, or on the time selection at every frequency). A heal is
//! the last effect for Repeat Last Effect, which heals again with the
//! same settings; Repeat with Changes opens the window.

use std::hash::{Hash, Hasher};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use af2_core::AudioBuffer;
use af2_dsp::spectral_edit::{Action, Direction, Heal, HealMode};
use egui::{pos2, vec2, RichText, Stroke};
use serde::{Deserialize, Serialize};

use crate::i18n::{mark, tr};
use crate::spectral_select::{hz_to_u, Audition, Region, SPoint};
use crate::state::{Mode as View, State, Tool};
use crate::theme::c;

/// The way the area is healed (saved in the preferences).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum RepairMode {
    #[default]
    Attenuate,
    Replace,
    Pattern,
    PartialsNoise,
}

impl RepairMode {
    pub const ALL: [RepairMode; 4] = [
        RepairMode::Attenuate,
        RepairMode::Replace,
        RepairMode::Pattern,
        RepairMode::PartialsNoise,
    ];

    pub fn name(self) -> &'static str {
        match self {
            RepairMode::Attenuate => tr("Attenuate"),
            RepairMode::Replace => tr("Replace"),
            RepairMode::Pattern => tr("Pattern"),
            RepairMode::PartialsNoise => tr("Partials + Noise"),
        }
    }

    fn about(self) -> &'static str {
        match self {
            RepairMode::Attenuate => tr(
                "Lowers whatever stands out above the level around it, and keeps the sound underneath. For clicks, coughs, chair creaks.",
            ),
            RepairMode::Replace => tr(
                "Fills the area with the level around it, steady tones carried on through. For dropouts and gaps.",
            ),
            RepairMode::Pattern => tr(
                "Copies the nearby stretch that best fits what is around the area. For sounds that repeat: a beat, a rhythm.",
            ),
            RepairMode::PartialsNoise => tr(
                "Carries the steady tones around the area through it and makes the noise between them anew. For noisy, tonal material.",
            ),
        }
    }

    fn dsp(self) -> HealMode {
        match self {
            RepairMode::Attenuate => HealMode::Attenuate,
            RepairMode::Replace => HealMode::Replace,
            RepairMode::Pattern => HealMode::Pattern,
            RepairMode::PartialsNoise => HealMode::PartialsNoise,
        }
    }
}

/// Where the levels come from (saved in the preferences).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum RepairDirection {
    #[default]
    Horizontal,
    Vertical,
    Both,
}

impl RepairDirection {
    fn dsp(self) -> Direction {
        match self {
            RepairDirection::Horizontal => Direction::Horizontal,
            RepairDirection::Vertical => Direction::Vertical,
            RepairDirection::Both => Direction::Both,
        }
    }
}

/// The frame sizes Bands offers.
pub const BANDS: [u32; 6] = [256, 512, 1024, 2048, 4096, 8192];

/// Spectral Repair's settings, as last set in its window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepairPrefs {
    pub mode: RepairMode,
    /// The analysis frame, in samples (half as many bands).
    pub bands: u32,
    /// Surroundings used, as a percentage of the area's own length.
    pub surround_pct: f32,
    /// Attenuate's strength, 0..10.
    pub strength: f32,
    /// -1 (only before) .. +1 (only after).
    pub weighting: f32,
    pub direction: RepairDirection,
    /// Attenuate: a second pass with frames a quarter the size.
    pub multi_res: bool,
}

impl Default for RepairPrefs {
    fn default() -> RepairPrefs {
        RepairPrefs {
            mode: RepairMode::Attenuate,
            bands: 2048,
            surround_pct: 100.0,
            strength: 5.0,
            weighting: 0.0,
            direction: RepairDirection::Horizontal,
            multi_res: false,
        }
    }
}

impl RepairPrefs {
    pub fn heal(&self) -> Heal {
        Heal {
            mode: self.mode.dsp(),
            surround: (self.surround_pct.clamp(1.0, 1000.0) / 100.0) as f64,
            strength: self.strength.clamp(0.0, 20.0) as f64,
            weighting: self.weighting.clamp(-1.0, 1.0) as f64,
            direction: self.direction.dsp(),
        }
    }

    pub fn fft(&self) -> usize {
        (self.bands as usize).clamp(256, 8192).next_power_of_two()
    }

    /// The passes a heal makes: (frame size, action). Multi-resolution
    /// Attenuate runs again with short frames, for what the long ones
    /// smear in time.
    pub fn passes(&self) -> Vec<(usize, Action)> {
        let a = Action::Heal(self.heal());
        let mut v = vec![(self.fft(), a)];
        if self.multi_res && self.mode == RepairMode::Attenuate {
            v.push(((self.fft() / 4).max(256), a));
        }
        v
    }

    fn key(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (
            self.mode,
            self.bands,
            self.surround_pct.to_bits(),
            self.strength.to_bits(),
            self.weighting.to_bits(),
            self.direction,
            self.multi_res,
        )
            .hash(&mut h);
        h.finish()
    }
}

/// What Compare plays while the window is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Compare {
    /// As usual (a spectral selection plays its sounds alone).
    #[default]
    Off,
    /// The file as it is.
    Original,
    /// The file as Render would leave it.
    Repaired,
}

/// The window, and the rendering Compare plays.
#[derive(Default)]
pub struct RepairUi {
    pub open: bool,
    pub compare: Compare,
    preview: Option<Preview>,
    /// Settings changed since they were last saved.
    dirty: bool,
}

struct Preview {
    key: u64,
    rx: Option<Receiver<Option<AudioBuffer>>>,
    buf: Option<Arc<AudioBuffer>>,
}

pub const LABEL: &str = mark("Spectral Repair");
const AUTO_LABEL: &str = mark("Auto Heal");
const NOTHING: &str =
    mark("Select an area of the spectrum, or a stretch of time, to repair first.");

/// What a heal works on: the spectral selection, else the time selection
/// at every frequency.
pub fn target(st: &State) -> Option<Vec<Region>> {
    let d = st.doc()?;
    if !d.spec_sel.is_empty() {
        return Some(d.spec_sel.regions.clone());
    }
    let (a, b) = d.sel.filter(|s| s.1 - s.0 > 1e-6)?;
    let top = hz_to_u(d.buf.rate as f64 / 2.0);
    Some(vec![Region::Box {
        a: SPoint { t: a, u: 0.0 },
        b: SPoint { t: b, u: top },
    }])
}

/// Heals the target at once with `p`, as one undoable edit named
/// `label`; `clear_after` drops the spectral selection when done. It
/// becomes the last effect.
pub fn heal_with(st: &mut State, p: RepairPrefs, label: &str, clear_after: bool) {
    if st.doc().is_none() {
        st.error(tr("Open a file in the Waveform editor first."));
        return;
    }
    let Some(regions) = target(st) else {
        st.toast(tr(NOTHING));
        return;
    };
    st.mode = View::Waveform;
    st.last_heal = Some(p);
    st.last_chain = None;
    crate::spectral_select::start(st, regions, p.passes(), label, clear_after);
}

/// The Spot Healing Brush, let go: the stroke healed with the window's
/// settings.
pub fn spot(st: &mut State) {
    let p = st.prefs.spectral_repair;
    heal_with(st, p, "Spot Repair", true);
}

/// Auto Heal Selection (Ctrl+U): the selection healed with the window's
/// settings, no dialog.
pub fn auto_heal(st: &mut State) {
    let p = st.prefs.spectral_repair;
    heal_with(st, p, AUTO_LABEL, false);
}

/// Repeat Last Effect after a heal: the same settings again.
pub fn repeat(st: &mut State, p: RepairPrefs) {
    heal_with(st, p, LABEL, false);
}

/// Opens the window (with `p` in it, when given: Repeat with Changes).
pub fn open(st: &mut State, p: Option<RepairPrefs>) {
    if let Some(p) = p {
        st.prefs.spectral_repair = p;
    }
    st.repair_ui.open = true;
}

/// "Spectral Repair..." for the menus. True when picked.
pub fn menu_item(ui: &mut egui::Ui, st: &mut State) -> bool {
    let picked = ui
        .add_enabled(
            st.doc().is_some(),
            egui::Button::new(tr("Spectral Repair...")),
        )
        .on_hover_text(tr(
            "How the Spot Healing Brush and Auto Heal Selection repair, with Compare and Render",
        ))
        .clicked();
    if picked {
        open(st, None);
        ui.close_menu();
    }
    picked
}

/// While the window is open with Compare on, what plays instead of the
/// usual: the file as it is, or as Render would leave it.
pub fn audition(st: &mut State) -> Option<Audition> {
    if !st.repair_ui.open || st.repair_ui.compare == Compare::Off || st.mode != View::Waveform {
        st.repair_ui.preview = None;
        return None;
    }
    if st.repair_ui.compare == Compare::Original {
        return Some(Audition::None);
    }
    let regions = target(st)?;
    let p = st.prefs.spectral_repair;
    let d = st.doc()?;
    let key = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (d.id, d.version, d.chans.on_mask(), p.key()).hash(&mut h);
        format!("{regions:?}").hash(&mut h);
        h.finish() | 1
    };
    let (buf, on) = (d.buf.clone(), d.chans.on());
    let ui = &mut st.repair_ui;
    if let Some(pv) = &mut ui.preview {
        if let Some(rx) = &pv.rx {
            match rx.try_recv() {
                Ok(b) => {
                    pv.buf = b.map(Arc::new);
                    pv.rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => pv.rx = None,
            }
        }
        if pv.key == key {
            return Some(match &pv.buf {
                Some(b) => Audition::Ready(b.clone(), key >> 2),
                // Nothing to change: the file as it is.
                None if pv.rx.is_none() => Audition::None,
                None => Audition::Pending,
            });
        }
        if pv.rx.is_some() {
            return Some(Audition::Pending);
        }
    }
    let passes = p.passes();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let r = crate::spectral_select::process_passes(&buf, &regions, &passes, &on, &mut |_| {});
        let _ = tx.send(r);
    });
    ui.preview = Some(Preview {
        key,
        rx: Some(rx),
        buf: None,
    });
    Some(Audition::Pending)
}

/// Plays the stretch being repaired.
fn play_area(st: &mut State) {
    let has_spec = st.doc().is_some_and(|d| !d.spec_sel.is_empty());
    if has_spec {
        crate::spectral_select::play_selected_area(st);
        return;
    }
    let Some((a, _)) = st.doc().and_then(|d| d.sel) else {
        return;
    };
    if st.is_playing() {
        st.stop();
    }
    if let Some(d) = st.doc_mut() {
        d.cursor = a;
    }
    st.play();
}

/// A small drawn arrow icon for a direction.
fn direction_icon(ui: &egui::Ui, rect: egui::Rect, dir: RepairDirection, col: egui::Color32) {
    let p = ui.painter_at(rect.expand(1.0));
    let m = rect.center();
    let s = Stroke::new(1.5_f32, col);
    let arrow = |d: egui::Vec2| {
        let tip = m + d * 7.0;
        p.line_segment([m, tip], s);
        let side = vec2(-d.y, d.x) * 2.5;
        let back = tip - d * 3.0;
        p.line_segment([tip, back + side], s);
        p.line_segment([tip, back - side], s);
    };
    let h = [vec2(1.0, 0.0), vec2(-1.0, 0.0)];
    let v = [vec2(0.0, 1.0), vec2(0.0, -1.0)];
    match dir {
        RepairDirection::Horizontal => h.into_iter().for_each(arrow),
        RepairDirection::Vertical => v.into_iter().for_each(arrow),
        RepairDirection::Both => h.into_iter().chain(v).for_each(arrow),
    }
}

/// One direction button: icon over its name.
fn direction_button(
    ui: &mut egui::Ui,
    on: bool,
    dir: RepairDirection,
    name: &str,
    th: &crate::theme::Theme,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(74.0, 40.0), egui::Sense::click());
    let col = if on {
        c(th.accent)
    } else if resp.hovered() {
        c(th.text)
    } else {
        c(th.text_dim)
    };
    if on || resp.hovered() {
        ui.painter().rect_filled(
            rect,
            3.0,
            crate::theme::ca(
                if on { th.accent } else { th.text },
                if on { 40 } else { 14 },
            ),
        );
    }
    let icon =
        egui::Rect::from_center_size(pos2(rect.center().x, rect.top() + 13.0), vec2(20.0, 18.0));
    direction_icon(ui, icon, dir, col);
    ui.painter().text(
        pos2(rect.center().x, rect.bottom() - 8.0),
        egui::Align2::CENTER_CENTER,
        name,
        egui::FontId::proportional(11.5),
        col,
    );
    resp.clicked()
}

/// The Spectral Repair window.
pub fn show(ctx: &egui::Context, st: &mut State) {
    if !st.repair_ui.open {
        return;
    }
    let th = st.theme.clone();
    let mut open = true;
    let mut render = false;
    let mut play = false;
    let before = st.prefs.spectral_repair;
    let busy = st.spectral_job.is_some();
    let what = match st.doc() {
        None => None,
        Some(d) if !d.spec_sel.is_empty() => Some(tr("Repairs: the spectral selection")),
        Some(d) if d.sel.is_some_and(|s| s.1 - s.0 > 1e-6) => {
            Some(tr("Repairs: the time selection, at every frequency"))
        }
        Some(_) => None,
    };
    let mut compare = st.repair_ui.compare;
    crate::ui::popup(ctx, egui::Id::new("af2-spectral-repair"), tr(LABEL))
        .open(&mut open)
        .resizable(false)
        .collapsible(false)
        .default_width(420.0)
        .show(ctx, |ui| {
            let p = &mut st.prefs.spectral_repair;
            ui.horizontal(|ui| {
                for m in RepairMode::ALL {
                    if ui.selectable_label(p.mode == m, m.name()).clicked() {
                        p.mode = m;
                    }
                }
            });
            ui.label(RichText::new(p.mode.about()).small().color(c(th.text_dim)));
            ui.separator();
            let att = p.mode == RepairMode::Attenuate;
            let directional = matches!(p.mode, RepairMode::Attenuate | RepairMode::Replace);
            egui::Grid::new("af2-repair-grid")
                .num_columns(2)
                .spacing([14.0, 8.0])
                .show(ui, |ui| {
                    ui.label(tr("Bands"));
                    egui::ComboBox::from_id_salt("af2-repair-bands")
                        .selected_text(format!("{}", p.bands / 2))
                        .show_ui(ui, |ui| {
                            for n in BANDS {
                                ui.selectable_value(&mut p.bands, n, format!("{}", n / 2));
                            }
                        })
                        .response
                        .on_hover_text(tr(
                            "More bands tell frequencies apart more finely; fewer follow quick sounds more closely",
                        ));
                    ui.end_row();
                    ui.label(if p.mode == RepairMode::Pattern {
                        tr("Search range [%]")
                    } else {
                        tr("Surrounding region length [%]")
                    });
                    ui.add(egui::Slider::new(&mut p.surround_pct, 10.0..=400.0).integer())
                        .on_hover_text(tr(
                            "How much of what is around the area is used, as a share of the area's own length",
                        ));
                    ui.end_row();
                    ui.label(tr("Strength"));
                    ui.add_enabled(att, egui::Slider::new(&mut p.strength, 0.0..=10.0).max_decimals(1))
                        .on_hover_text(tr(
                            "How far down what stands out goes: each step halves what is left above the surroundings",
                        ));
                    ui.end_row();
                    ui.label(tr("Before/after weighting"));
                    ui.add(egui::Slider::new(&mut p.weighting, -1.0..=1.0).max_decimals(2))
                        .on_hover_text(tr(
                            "Left leans on what comes before (or below) the area, right on what comes after (or above)",
                        ));
                    ui.end_row();
                    ui.label(tr("Direction of interpolation"));
                    ui.add_enabled_ui(directional, |ui| {
                        ui.horizontal(|ui| {
                            for (d, name) in [
                                (RepairDirection::Horizontal, tr("Horizontal")),
                                (RepairDirection::Vertical, tr("Vertical")),
                                (RepairDirection::Both, tr("2D")),
                            ] {
                                if direction_button(ui, directional && p.direction == d, d, name, &th) {
                                    p.direction = d;
                                }
                            }
                        })
                        .response
                        .on_hover_text(tr(
                            "Horizontal: from before and after, in time. Vertical: from the frequencies below and above. 2D: both.",
                        ));
                    });
                    ui.end_row();
                    ui.label("");
                    ui.add_enabled(att, egui::Checkbox::new(&mut p.multi_res, tr("Multi-resolution")))
                        .on_hover_text(tr(
                            "A second pass with short frames, for what the long ones smear in time",
                        ));
                    ui.end_row();
                });
            ui.add_space(4.0);
            match what {
                Some(t) => ui.label(RichText::new(t).small().color(c(th.text_dim))),
                None => ui.label(RichText::new(tr(NOTHING)).small().color(c(th.meter_high))),
            };
            ui.label(
                RichText::new(tr(
                    "The Spot Healing Brush and Auto Heal Selection use these settings.",
                ))
                .small()
                .color(c(th.text_dim)),
            );
            ui.separator();
            ui.horizontal(|ui| {
                let on = compare != Compare::Off;
                if ui
                    .selectable_label(on, tr("Compare"))
                    .on_hover_text(tr(
                        "Hear the file as it is or as Render would leave it, before changing anything",
                    ))
                    .clicked()
                {
                    compare = if on { Compare::Off } else { Compare::Repaired };
                }
                if compare != Compare::Off {
                    ui.radio_value(&mut compare, Compare::Original, tr("Original"));
                    ui.radio_value(&mut compare, Compare::Repaired, tr("Repaired"));
                }
                if ui
                    .add_enabled(what.is_some(), egui::Button::new(tr("▶ Play")))
                    .on_hover_text(tr("Play the stretch being repaired"))
                    .clicked()
                {
                    play = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(what.is_some() && !busy, egui::Button::new(tr("Render")))
                        .clicked()
                    {
                        render = true;
                    }
                    if ui
                        .button(tr("Defaults"))
                        .on_hover_text(tr("Put every setting back as it first was"))
                        .clicked()
                    {
                        *p = RepairPrefs::default();
                    }
                });
            });
        });
    st.repair_ui.compare = compare;
    if st.prefs.spectral_repair != before {
        st.repair_ui.dirty = true;
    }
    // Saved once a change is done (not every frame of a slider drag).
    let held = ctx.input(|i| i.pointer.any_down());
    if st.repair_ui.dirty && (!held || render || !open) {
        st.prefs.save();
        st.repair_ui.dirty = false;
    }
    if play {
        play_area(st);
    }
    if render {
        let p = st.prefs.spectral_repair;
        heal_with(st, p, LABEL, false);
        st.repair_ui.compare = Compare::Off;
    }
    if !open {
        st.repair_ui.compare = Compare::Off;
        st.repair_ui.preview = None;
    }
    st.repair_ui.open = open;
}

/// The Spot Healing Brush's tool button: a double-click, or a click with
/// Alt or Ctrl, opens the window (and picks the tool).
pub fn tool_button_extra(st: &mut State, resp: &egui::Response, tool: Tool) -> bool {
    if tool != Tool::SpotRepair {
        return false;
    }
    let m = resp.ctx.input(|i| i.modifiers);
    if resp.double_clicked() || (resp.clicked() && (m.alt || m.command)) {
        st.choose_tool(Tool::SpotRepair);
        open(st, None);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_through_the_preferences() {
        let p = RepairPrefs {
            mode: RepairMode::PartialsNoise,
            bands: 4096,
            surround_pct: 150.0,
            strength: 3.5,
            weighting: -0.25,
            direction: RepairDirection::Both,
            multi_res: true,
        };
        let s = serde_json::to_string(&p).unwrap();
        let q: RepairPrefs = serde_json::from_str(&s).unwrap();
        assert_eq!(p, q);
        // An older prefs file without them: the defaults.
        let old: RepairPrefs = serde_json::from_str("{}").unwrap();
        assert_eq!(old, RepairPrefs::default());
        // Multi-resolution is a second, shorter pass (Attenuate only).
        assert_eq!(p.passes().len(), 1);
        let a = RepairPrefs {
            mode: RepairMode::Attenuate,
            ..p
        };
        let fs: Vec<usize> = a.passes().iter().map(|x| x.0).collect();
        assert_eq!(fs, vec![4096, 1024]);
    }

    /// Waits for the running spectral edit and takes its result.
    fn finish(st: &mut State) {
        for _ in 0..2000 {
            if st.spectral_job.is_none() {
                return;
            }
            crate::spectral_select::poll(st);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the heal never finished");
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn auto_heal_and_repeat_use_the_window_settings() {
        let rate = 48_000u32;
        let mut buf = AudioBuffer::new(rate, 1, 96_000);
        for (i, v) in buf.channels[0].iter_mut().enumerate() {
            *v = 0.3 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / rate as f32).sin();
        }
        for k in [48_000usize, 72_000] {
            for i in 0..8 {
                buf.channels[0][k + i] += if i % 2 == 0 { 0.9 } else { -0.9 };
            }
        }
        let mut st = State::new();
        let id = st.add_doc("t.wav".into(), None, buf);
        st.current = Some(id);
        st.mode = View::Waveform;
        st.prefs.spectral_repair = RepairPrefs {
            mode: RepairMode::Replace,
            ..RepairPrefs::default()
        };
        // Nothing selected: says so, changes nothing.
        auto_heal(&mut st);
        assert!(st.spectral_job.is_none());
        assert!(st.last_heal.is_none());
        // A time selection around the first click: healed at every
        // frequency, with the window's settings.
        st.doc_mut().unwrap().sel = Some((0.995, 1.005));
        auto_heal(&mut st);
        finish(&mut st);
        let d = st.doc().unwrap();
        assert!(
            peak(&d.buf.channels[0][47_000..49_000]) < 0.4,
            "first click healed"
        );
        assert!(
            peak(&d.buf.channels[0][71_000..73_000]) > 1.0,
            "second click untouched"
        );
        assert_eq!(d.history.undo_label(), Some(AUTO_LABEL));
        assert_eq!(st.last_heal.map(|p| p.mode), Some(RepairMode::Replace));
        // The window changes; Repeat Last Effect keeps what was applied.
        st.prefs.spectral_repair.mode = RepairMode::Pattern;
        st.doc_mut().unwrap().sel = Some((1.495, 1.505));
        crate::ui::repeat_effect(&mut st);
        finish(&mut st);
        let d = st.doc().unwrap();
        assert!(
            peak(&d.buf.channels[0][71_000..73_000]) < 0.4,
            "second click healed"
        );
        assert_eq!(d.history.undo_label(), Some(LABEL));
        assert_eq!(st.last_heal.map(|p| p.mode), Some(RepairMode::Replace));
        // Repeat with Changes: the window, holding those settings.
        crate::ui::repeat_effect_adjust(&mut st);
        assert!(st.repair_ui.open);
        assert_eq!(st.prefs.spectral_repair.mode, RepairMode::Replace);
        // Any other effect becomes the last one instead.
        st.apply_effect(af2_dsp::Effect::Invert);
        assert!(st.last_heal.is_none());
    }
}
