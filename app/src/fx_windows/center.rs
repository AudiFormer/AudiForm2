// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.
// Ported from Audiform (Audiform/src/panels/voice-chain/CenterPanel.svelte), written by its author (AudiFormer)
// for Audiform and relicensed here by them. See docs/clean-room.md.

//! The Center Channel Extractor's window: a little theatre, burgundy
//! velvet with a warm spotlight. At the top, the stage seen from above
//! between its curtains: the listener at the bottom, left to right
//! across, and the place being looked for lit up (its spread follows
//! Amplitude discrimination; out-of-phase sound sits behind the
//! listener). Drag the light to pick a pan of your own (the extractor
//! turns to Custom, keeping the phase it had). Beside it, the Center and
//! Side level faders on a dB scale: Center all the way down takes the
//! vocal out, Side all the way down keeps only the vocal.
//!
//! Below, everything on one page, in three acts. Extract: what to look
//! for (Center, Left, Right, Surround or Custom, with its phase angle,
//! pan and delay, live only for Custom). Frequency range: the named
//! ranges, then a strip from 20 Hz to 20 kHz with the range lit; drag
//! along it to move a range of your own (it turns to Custom),
//! double-click it for the full spectrum; the centre and width are live
//! only for Custom. Discrimination: how strict the match is, on five
//! dials. Advanced holds the FFT size.

use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::{
    pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke,
};

use super::layout::{self, GAP, GAP_S, KNOB};
use super::parts;
use super::space::{self, Look};
use super::{Env, Fx};
use crate::i18n::tr;
use crate::state::State;
use crate::theme::{c, ca, lerp, Theme};
use crate::widgets;

/// Burgundy velvet under a warm spotlight.
const LOOK: Look = Look {
    face: [0x2e, 0x17, 0x1d],
    face2: [0x17, 0x0b, 0x0f],
    ink: [0xf8, 0xea, 0xe2],
    glow: [0xff, 0xc2, 0x6e],
};

const EXTRACT: [&str; 5] = ["Center", "Left", "Right", "Surround", "Custom"];
const CUSTOM: usize = 4;
/// The named frequency ranges (Hz), as the effect has them.
const RANGE_HZ: [(f64, f64); 4] = [
    (20.0, 20_000.0),
    (20.0, 250.0),
    (90.0, 10_000.0),
    (160.0, 12_000.0),
];

/// The face's width inside the plate's margin.
const FACE_W: f32 = 540.0;
/// One fader's column (fader, its scale and its readout).
const FADER_W: f32 = 78.0;
/// The stage's height.
const STAGE_H: f32 = 168.0;
/// A value field's box.
const FIELD_W: f32 = 86.0;
/// The frequency strip's height.
const STRIP_H: f32 = 30.0;

// The stage, in its own units (scaled to fit, centred): an arc from left
// to right in front of the listener.
const SW: f32 = 300.0;
const SH: f32 = 150.0;
const CX: f32 = SW / 2.0;
const CY: f32 = SH - 18.0;
const RAD: f32 = 110.0;
/// How far round the arc hard left and right are (degrees from ahead).
const REACH: f32 = 70.0;

/// Pan -100..100 to an angle on the arc (degrees from straight ahead).
fn ang_of(pan: f32) -> f32 {
    pan / 100.0 * REACH
}

/// A point `r` from the listener at `deg` from straight ahead.
fn pt(deg: f32, r: f32) -> Pos2 {
    let a = (deg - 90.0).to_radians();
    pos2(CX + r * a.cos(), CY + r * a.sin())
}

/// The pan a point on the stage points to (whole steps, -100..100).
fn pan_at(p: Pos2) -> f64 {
    let deg = (p.x - CX).atan2(-(p.y - CY)).to_degrees();
    f64::from((deg / REACH * 100.0).clamp(-100.0, 100.0)).round()
}

/// The pan and phase being looked for.
fn aim(extract: usize, pan: f64, phase: f64) -> (f64, f64) {
    match extract {
        0 => (0.0, 0.0),
        1 => (-100.0, 0.0),
        2 => (100.0, 0.0),
        3 => (0.0, 180.0),
        _ => (pan, phase),
    }
}

/// The light's place: on the arc, or behind the listener for sound out
/// of phase.
fn spot_of(pan: f64, phase: f64) -> Pos2 {
    if phase.abs() > 90.0 {
        pos2(CX + pan as f32 / 100.0 * 60.0, CY + 6.0)
    } else {
        pt(ang_of(pan as f32), RAD)
    }
}

/// The frequency range taking part (Hz).
fn band(range: usize, center: f64, width: f64) -> (f64, f64) {
    RANGE_HZ.get(range).copied().unwrap_or_else(|| {
        let half = 2f64.powf(width / 2.0);
        (center / half, center * half)
    })
}

/// Where a frequency sits along the strip (0 at 20 Hz, 1 at 20 kHz),
/// and back.
fn freq_pos(f: f64) -> f32 {
    ((f.max(1.0) / 20.0).ln() / 1000f64.ln()) as f32
}

fn pos_freq(t: f32) -> f64 {
    20.0 * 1000f64.powf(f64::from(t.clamp(0.0, 1.0)))
}

fn hz(f: f64) -> String {
    if f >= 1000.0 {
        format!("{:.*} kHz", if f >= 10_000.0 { 0 } else { 1 }, f / 1000.0)
    } else {
        format!("{} Hz", f.round())
    }
}

/// A level fader's readout: "off" at the floor.
fn level_text(v: f64, floor: f64) -> String {
    if v <= floor + 1e-9 {
        tr("off").into()
    } else {
        format!("{}{v:.1} dB", if v > 0.0 { "+" } else { "" })
    }
}

/// The line beside the title: what it looks for and where.
fn sub_text(extract: usize, pan: f64, phase: f64, lo: f64, hi: f64) -> String {
    let what = if extract == CUSTOM {
        format!(
            "{} {}{} · {}°",
            tr("Pan"),
            if pan > 0.0 { "+" } else { "" },
            pan.round(),
            phase.round()
        )
    } else {
        tr(EXTRACT.get(extract).copied().unwrap_or("Center")).to_string()
    };
    format!("{what} · {} – {}", hz(lo), hz(hi))
}

fn index(fx: &Fx, key: &str, n: usize) -> usize {
    (fx.get(key).round().max(0.0) as usize).min(n - 1)
}

pub fn panel(ui: &mut egui::Ui, fx: &mut Fx, env: &Env) {
    let th = space::tinted(&env.th, &LOOK);
    let w = FACE_W.max(layout::MIN_W);
    space::with_theme(ui, &th, |ui| {
        space::plate(ui, &th, w, |ui| {
            let extract = index(fx, "extract", EXTRACT.len());
            let range = index(fx, "range", RANGE_HZ.len() + 1);
            let (pan, phase) = aim(extract, fx.get("pan"), fx.get("phase"));
            let (lo, hi) = band(range, fx.get("center_freq"), fx.get("width"));

            // The title, and what it looks for beside it.
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr("Center Channel Extractor").to_uppercase())
                        .size(14.0)
                        .strong()
                        .extra_letter_spacing(1.4)
                        .color(c(th.accent)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(sub_text(extract, pan, phase, lo, hi))
                            .size(11.0)
                            .italics()
                            .color(ca(th.text, 180)),
                    );
                });
            });
            rule(ui, &th, w, 80);
            ui.add_space(GAP_S);

            // The stage and the two faders beside it.
            let stage_w = w - 2.0 * FADER_W - GAP_S;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                stage(ui, fx, &th, vec2(stage_w, STAGE_H), extract, pan, phase, env, (lo, hi));
                ui.add_space(GAP_S);
                for (key, name) in [
                    ("center", crate::i18n::mark("Center")),
                    ("side", crate::i18n::mark("Side")),
                ] {
                    ui.allocate_ui_with_layout(
                        vec2(FADER_W, STAGE_H),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| fader(ui, fx, &th, key, name, STAGE_H),
                    );
                }
            });
            ui.add_space(GAP);

            // Act one: what to look for.
            act(ui, &th, w, crate::i18n::mark("Extract"));
            let custom = extract == CUSTOM;
            let seg = seg_theme(&th);
            space::with_theme(ui, &seg, |ui| {
                fx.choice(
                    ui,
                    "extract",
                    &[
                        "The middle of the mix: usually the lead vocal",
                        "Hard left",
                        "Hard right",
                        "Out-of-phase sound, as from a surround mix",
                        "A pan, phase angle and delay of your own",
                    ],
                )
            });
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                field(ui, fx, &th, "phase", "Phase angle", custom);
                field(ui, fx, &th, "pan", "Pan", custom);
                field(ui, fx, &th, "delay", "Delay", custom);
            });
            ui.add_space(GAP);

            // Act two: where in the spectrum.
            act(ui, &th, w, crate::i18n::mark("Frequency range"));
            space::with_theme(ui, &seg, |ui| fx.choice(ui, "range", &[]));
            ui.add_space(5.0);
            freq_strip(ui, fx, &th, w, range, lo, hi);
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                let own = range == RANGE_HZ.len();
                field(ui, fx, &th, "center_freq", "Center frequency", own);
                field(ui, fx, &th, "width", "Width", own);
            });
            ui.add_space(GAP);

            // Act three: how strict.
            act(ui, &th, w, crate::i18n::mark("Discrimination"));
            discrimination(ui, fx, &th, w);

            // Advanced: the FFT size.
            egui::CollapsingHeader::new(
                RichText::new(tr("Advanced"))
                    .size(11.0)
                    .color(ca(th.text, 180)),
            )
            .id_salt(fx.uid.with("cce-advanced"))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr("FFT size"))
                            .size(11.0)
                            .color(ca(th.text, 190)),
                    );
                    if let Some(ctl) = fx.ctl("fft").cloned() {
                        let cur = index(fx, "fft", ctl.choices.len().max(1));
                        let mut pick = cur;
                        egui::ComboBox::from_id_salt(fx.uid.with("cce-fft"))
                            .selected_text(ctl.choices.get(cur).cloned().unwrap_or_default())
                            .show_ui(ui, |ui| {
                                for (k, n) in ctl.choices.iter().enumerate() {
                                    ui.selectable_value(&mut pick, k, n);
                                }
                            });
                        if pick != cur {
                            fx.set("fft", pick as f64);
                        }
                    }
                });
                hint(
                    ui,
                    &th,
                    w,
                    "Larger sizes separate low frequencies better but smear quick sounds and add delay.",
                );
            });
        });
    });
}

/// The theme for the stepped switches: their words picked to read on the
/// switches' ground (a light theme may set its waveform ground dark).
fn seg_theme(th: &Theme) -> Theme {
    let mut t = th.clone();
    t.text = crate::theme::readable(
        &[th.wave_background],
        &[th.text, [255, 255, 255], [0, 0, 0]],
        crate::theme::READ_TEXT,
    );
    t
}

/// A thin lit line across the face.
fn rule(ui: &mut egui::Ui, th: &Theme, w: f32, alpha: u8) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    ui.painter().line_segment(
        [r.left_center(), r.right_center()],
        Stroke::new(1.0_f32, ca(th.accent, alpha)),
    );
}

/// A section's heading: a lit bullet, its name in spaced capitals and a
/// fading line to the right.
fn act(ui: &mut egui::Ui, th: &Theme, w: f32, name: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
    let p = ui.painter();
    let y = r.center().y;
    p.circle_filled(pos2(r.left() + 3.0, y), 3.0, c(th.accent));
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &tr(name).to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(10.5),
            color: c(th.text),
            extra_letter_spacing: 1.2,
            ..Default::default()
        },
    );
    let g = p.layout_job(job);
    let gw = g.size().x;
    p.galley(pos2(r.left() + 12.0, y - g.size().y / 2.0), g, c(th.text));
    let x0 = r.left() + 12.0 + gw + 8.0;
    if x0 < r.right() {
        p.add(Shape::mesh(hblend(
            Rect::from_min_max(pos2(x0, y), pos2(r.right(), y + 1.0)),
            ca(th.accent, 90),
            Color32::TRANSPARENT,
        )));
    }
    ui.add_space(3.0);
}

/// A rectangle blended from `left` to `right`.
fn hblend(r: Rect, left: Color32, right: Color32) -> Mesh {
    let mut m = Mesh::default();
    m.colored_vertex(r.left_top(), left);
    m.colored_vertex(r.right_top(), right);
    m.colored_vertex(r.right_bottom(), right);
    m.colored_vertex(r.left_bottom(), left);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    m
}

fn hint(ui: &mut egui::Ui, th: &Theme, w: f32, text: &str) {
    ui.set_max_width(w);
    ui.add(egui::Label::new(RichText::new(tr(text)).size(11.0).color(ca(th.text, 150))).wrap());
}

/// Samples looked at for the picture.
const LOOK_AT: usize = 4096;
/// Slices of the arc, left to right.
const SLICES: usize = 47;

/// The stereo sound at the playhead in what rack `target` works on: the
/// open file, or the clips there on its track (every track's, for the
/// Master). None where there is nothing in stereo to show.
pub fn listen(st: &State, target: u16) -> Option<[Vec<f32>; 2]> {
    let t = st.position();
    let mut out = [vec![0.0f32; LOOK_AT], vec![0.0f32; LOOK_AT]];
    let mut add = |buf: &af2_core::AudioBuffer, secs: f64, gain: f32| {
        let n = buf.num_channels();
        if n == 0 || n > 2 || secs < 0.0 {
            return;
        }
        let from = (secs * f64::from(buf.rate)) as usize;
        for (k, o) in out.iter_mut().enumerate() {
            let ch = &buf.channels[k.min(n - 1)];
            for (o, s) in o.iter_mut().zip(ch.iter().skip(from)) {
                *o += s * gain;
            }
        }
    };
    if crate::rack::in_file(target) {
        add(&st.doc()?.buf, t, 1.0);
        return Some(out);
    }
    for (i, track) in st.session.tracks.iter().enumerate() {
        if track.mute || (target != af2_engine::MASTER && i != target as usize) {
            continue;
        }
        for c in track.clips.iter().filter(|c| !c.muted && t >= c.start && t < c.start + c.length) {
            if let Some(b) = st.media_buffer(c.media) {
                add(&b, t - c.start + c.offset, 1.0);
            }
        }
    }
    Some(out)
}

/// How loud each slice of the arc is (every frequency, then only those in
/// `range`), and how much is out of phase: power, the lows held back as
/// hearing does.
fn place(heard: &[Vec<f32>; 2], rate: u32, range: (f64, f64)) -> ([[f32; SLICES]; 2], f32) {
    let n = heard[0].len();
    let mut out = [[0.0f32; SLICES]; 2];
    let mut behind = 0.0;
    // Both channels in one transform: left the real part, right the other.
    let hann = |i: usize| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
    let mut re: Vec<f64> = (0..n).map(|i| f64::from(heard[0][i]) * hann(i)).collect();
    let mut im: Vec<f64> = (0..n).map(|i| f64::from(heard[1][i]) * hann(i)).collect();
    af2_dsp::fft::fft(&mut re, &mut im, false);
    for k in 2..n / 2 {
        let f = k as f64 * f64::from(rate) / n as f64;
        let (a, b, x, y) = (re[k], im[k], re[n - k], im[n - k]);
        let (l, r) = (((a + x) / 2.0, (b - y) / 2.0), ((b + y) / 2.0, (x - a) / 2.0));
        let (pl, pr) = (l.0 * l.0 + l.1 * l.1, r.0 * r.0 + r.1 * r.1);
        let power = (pl + pr) * (f / 1000.0).min(4.0) / (n * n) as f64;
        if power <= 1e-14 {
            continue;
        }
        let both = (l.0 * r.0 + l.1 * r.1) / (pl * pr).sqrt().max(1e-30);
        if both < -0.5 && pl.min(pr) > 0.05 * pl.max(pr) {
            behind += power as f32;
            continue;
        }
        let side = pr.sqrt().atan2(pl.sqrt()) / std::f64::consts::FRAC_PI_2;
        let slice = ((side * SLICES as f64) as usize).min(SLICES - 1);
        out[0][slice] += power as f32;
        if f >= range.0 && f <= range.1 {
            out[1][slice] += power as f32;
        }
    }
    (out, behind)
}

/// What the picture held last frame: bars fall back slowly.
#[derive(Clone)]
struct Held {
    bars: [[f32; SLICES]; 2],
    behind: f32,
}

/// The sound at the playhead on the stage: a ray for each direction, as
/// long as it is loud there, the part inside the frequency range lit.
fn sound(ui: &egui::Ui, p: &egui::Painter, th: &Theme, env: &Env, range: (f64, f64), s: f32, at: &dyn Fn(Pos2) -> Pos2) {
    let Some(heard) = &env.heard else { return };
    let (now, behind) = place(heard, env.rate, range);
    // 60 dB from the longest ray to none.
    let long = |v: f32| ((10.0 * v.max(1e-12).log10() + 62.0) / 60.0).clamp(0.0, 1.0);
    let id = env.key.with("cce-sound");
    let fall = if env.playing { ui.input(|i| i.stable_dt).min(0.1) * 1.6 } else { 1.0 };
    let mut held: Held = ui.data(|d| d.get_temp(id)).unwrap_or(Held { bars: [[0.0; SLICES]; 2], behind: 0.0 });
    for (h, n) in held.bars.iter_mut().flatten().zip(now.iter().flatten()) {
        *h = long(*n).max(*h - fall);
    }
    held.behind = long(behind).max(held.behind - fall);
    let step = 2.0 * REACH / SLICES as f32;
    let (from, room) = (18.0, RAD - 24.0);
    for (k, col) in [(0, ca(th.text, 46)), (1, ca(th.accent, 190))] {
        for (i, v) in held.bars[k].iter().enumerate().filter(|(_, v)| **v > 0.01) {
            let a = -REACH + (i as f32 + 0.5) * step;
            let (r0, r1, half) = (from, from + v * room, step * 0.36);
            let quad = vec![at(pt(a - half, r0)), at(pt(a - half, r1)), at(pt(a + half, r1)), at(pt(a + half, r0))];
            p.add(Shape::convex_polygon(quad, col, Stroke::NONE));
        }
    }
    // Out of phase: behind the listener, to both sides.
    if held.behind > 0.01 {
        let w = held.behind * 70.0;
        let y = CY + 11.0;
        let r = Rect::from_min_max(at(pos2(CX - w, y)), at(pos2(CX + w, y + 3.0)));
        p.rect_filled(r, 1.5 * s, ca(th.accent_alt, 150));
    }
    ui.data_mut(|d| d.insert_temp(id, held));
    if env.playing {
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod sound_tests {
    use super::*;

    #[test]
    fn a_sound_shows_where_it_stands() {
        let tone = |g: f32| (0..LOOK_AT).map(|i| g * (i as f32 * 0.13).sin()).collect::<Vec<f32>>();
        let peak = |b: &[f32; SLICES]| (0..SLICES).max_by(|a, c| b[*a].total_cmp(&b[*c])).unwrap();
        let all = (20.0, 20_000.0);
        let (c, behind) = place(&[tone(0.5), tone(0.5)], 44_100, all);
        assert_eq!(peak(&c[0]), SLICES / 2);
        assert_eq!(c[0], c[1]);
        assert!(behind < c[0][SLICES / 2] * 0.01);
        let (l, _) = place(&[tone(0.5), tone(0.0)], 44_100, all);
        assert_eq!(peak(&l[0]), 0);
        let (r, _) = place(&[tone(0.1), tone(0.5)], 44_100, all);
        assert!(peak(&r[0]) > SLICES * 3 / 4);
        // Opposite phase is behind, and a tone outside the range unlit.
        let (o, behind) = place(&[tone(0.5), tone(-0.5)], 44_100, all);
        assert!(behind > 100.0 * o[0].iter().sum::<f32>());
        let (b, _) = place(&[tone(0.5), tone(0.5)], 44_100, (5_000.0, 20_000.0));
        assert!(b[1][SLICES / 2] < b[0][SLICES / 2] * 0.01);
    }
}

/// The stage seen from above between its curtains, with the light to
/// drag.
#[allow(clippy::too_many_arguments)]
fn stage(
    ui: &mut egui::Ui,
    fx: &mut Fx,
    th: &Theme,
    size: egui::Vec2,
    extract: usize,
    pan: f64,
    phase: f64,
    env: &Env,
    range: (f64, f64),
) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let s = (rect.width() / SW).min(rect.height() / SH);
    let origin = rect.center() - vec2(SW, SH) * s / 2.0;
    let at = |p: Pos2| origin + p.to_vec2() * s;
    let p = ui.painter_at(rect);
    let well = super::width::glass(th, LOOK.face2, 0.35);
    let th = &super::width::on_ground(th, well, LOOK.glow);
    let square = th.bevel.is_some();
    let round = Rounding::same(if square { 0.0 } else { 5.0 });

    // The floor: dark boards, lit from where the listener sits.
    p.rect_filled(rect, round, well);
    let boards = ca(th.text, if th.dark { 9 } else { 14 });
    let mut y = rect.top() + 12.0;
    while y < rect.bottom() {
        p.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.0_f32, boards),
        );
        y += 14.0;
    }
    p.add(fan(
        pos2(rect.center().x, rect.bottom()),
        vec2(rect.width() * 0.6, rect.height() * 1.2),
        -180.0,
        0.0,
        ca(th.accent, 34),
        Color32::TRANSPARENT,
    ));
    // Rings and rays.
    let thin = Stroke::new(s, ca(th.accent, 34));
    for k in [0.35, 0.6, 0.85] {
        p.add(Shape::line(
            arc_pts(RAD * k, -REACH, REACH)
                .into_iter()
                .map(at)
                .collect(),
            thin,
        ));
    }
    for a in [-70.0, -35.0, 0.0, 35.0, 70.0] {
        p.line_segment(
            [at(pos2(CX, CY)), at(pt(a, RAD))],
            Stroke::new(s, ca(th.accent, 28)),
        );
    }
    // The lit wedge toward the spot (not for sound behind the listener).
    let behind = phase.abs() > 90.0;
    if !behind {
        let spread = 6.0 + (fx.get("amp_disc") as f32 / 20.0) * 40.0;
        let a = ang_of(pan as f32);
        let mut pts = vec![at(pos2(CX, CY))];
        pts.extend(
            arc_pts(RAD + 16.0, a - spread / 2.0, a + spread / 2.0)
                .into_iter()
                .map(at),
        );
        let (top, bottom) = pts
            .iter()
            .fold((f32::MAX, f32::MIN), |(t, b), q| (t.min(q.y), b.max(q.y)));
        let shade = |y: f32| {
            let t = if bottom > top {
                (bottom - y) / (bottom - top)
            } else {
                1.0
            };
            ca(th.accent, (5.0 + t * 77.0) as u8)
        };
        let mut mesh = Mesh::default();
        for q in &pts {
            mesh.vertices.push(Vertex {
                pos: *q,
                uv: WHITE_UV,
                color: shade(q.y),
            });
        }
        for i in 1..pts.len() as u32 - 1 {
            mesh.add_triangle(0, i, i + 1);
        }
        p.add(Shape::mesh(mesh));
    }
    // The sound itself, where it stands.
    sound(ui, &p, th, env, range, s, &at);
    // The arc, its ends' names and the listener.
    p.add(Shape::line(
        arc_pts(RAD, -REACH, REACH).into_iter().map(at).collect(),
        Stroke::new(1.5 * s, ca(th.accent, 150)),
    ));
    let font = FontId::proportional(10.0 * s);
    let lab = ca(th.text, 190);
    p.text(
        at(pt(-REACH, RAD + 10.0) - vec2(4.0, 0.0)),
        Align2::RIGHT_CENTER,
        "L",
        font.clone(),
        lab,
    );
    p.text(
        at(pt(REACH, RAD + 10.0) + vec2(4.0, 0.0)),
        Align2::LEFT_CENTER,
        "R",
        font.clone(),
        lab,
    );
    p.text(
        at(pos2(CX + 30.0, CY - RAD + 4.0)),
        Align2::CENTER_BOTTOM,
        "C",
        font,
        lab,
    );
    let head = at(pos2(CX, CY));
    p.circle_filled(head, 7.0 * s, lerp(th.background, th.accent, 0.15));
    p.circle_stroke(head, 7.0 * s, Stroke::new(s, ca(th.text, 153)));

    // The curtains, drawn back to either side.
    curtain(&p, th, rect, true);
    curtain(&p, th, rect, false);

    // The light: drag it to another pan.
    let spot = at(spot_of(pan, phase));
    let hit = Rect::from_center_size(spot, vec2(44.0, 44.0) * s);
    let resp = ui
        .interact(hit, fx.uid.with("cce-spot"), Sense::click_and_drag())
        .on_hover_text(tr("Drag to look at another pan"));
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(if resp.dragged() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        });
    }
    let core = lerp(th.accent, [255, 255, 255], 0.45);
    p.add(glow(spot, 24.0 * s, core, c(th.accent)));
    p.circle_filled(spot, 5.0 * s, lerp(th.text, [255, 255, 255], 0.6));
    p.circle_stroke(
        spot,
        5.0 * s,
        Stroke::new(s, lerp(th.background, [0, 0, 0], 0.4)),
    );
    if square {
        crate::skin::bevel(&p, rect, th, true);
    } else {
        p.rect_stroke(
            rect.shrink(0.5),
            round,
            Stroke::new(1.0_f32, ca(th.accent, 50)),
        );
    }

    if resp.is_pointer_button_down_on() {
        if let Some(pp) = ui.input(|i| i.pointer.interact_pos()) {
            let here = ((pp - origin) / s).to_pos2();
            fx.set_live("pan", pan_at(here));
            if extract != CUSTOM {
                // Dragging away from a named place makes it Custom, at
                // the phase it had: one step with the pan.
                fx.set_live("extract", CUSTOM as f64);
                fx.set_live("phase", phase);
            }
        }
    }
    if resp.drag_stopped() || resp.clicked() {
        fx.released = true;
    }
}

/// One curtain at the stage's left (or right) edge: folds of velvet,
/// gathered toward the top.
fn curtain(p: &egui::Painter, th: &Theme, rect: Rect, left: bool) {
    let cloth = if th.dark {
        [0x7a, 0x1c, 0x2e]
    } else {
        [0xb8, 0x4a, 0x5c]
    };
    let w = 26.0;
    let folds = 4;
    for k in 0..folds {
        let t0 = k as f32 / folds as f32;
        let t1 = (k + 1) as f32 / folds as f32;
        // Each fold lit at its crest and dark in its trough.
        let (x0, x1) = if left {
            (rect.left() + t0 * w, rect.left() + t1 * w)
        } else {
            (rect.right() - t1 * w, rect.right() - t0 * w)
        };
        let lit = lerp(cloth, [255, 255, 255], 0.12);
        let dark = lerp(cloth, [0, 0, 0], 0.45);
        let mut m = Mesh::default();
        let fade = |c: Color32| c.gamma_multiply(1.0 - 0.25 * t0);
        let xm = (x0 + x1) / 2.0;
        // A swag: the inner edge pulled out near the top.
        let pull = |x: f32, y: f32| {
            let g = ((rect.bottom() - y) / rect.height()).powf(2.0) * 6.0 * (1.0 - t0);
            if left {
                x + g
            } else {
                x - g
            }
        };
        let rows = 8;
        for r in 0..=rows {
            let y = rect.top() + rect.height() * r as f32 / rows as f32;
            m.colored_vertex(pos2(pull(x0, y), y), fade(dark));
            m.colored_vertex(pos2(pull(xm, y), y), fade(lit));
            m.colored_vertex(pos2(pull(x1, y), y), fade(dark));
        }
        for r in 0..rows {
            let b = r * 3;
            for j in 0..2 {
                let (a0, a1, b0, b1) = (b + j, b + j + 1, b + 3 + j, b + 4 + j);
                m.add_triangle(a0, a1, b1);
                m.add_triangle(a0, b1, b0);
            }
        }
        p.add(Shape::mesh(m));
    }
    // The pelmet: a valance across the top corner.
    let top = Rect::from_min_size(
        pos2(
            if left {
                rect.left()
            } else {
                rect.right() - w - 8.0
            },
            rect.top(),
        ),
        vec2(w + 8.0, 7.0),
    );
    p.rect_filled(top, Rounding::ZERO, lerp(cloth, [0, 0, 0], 0.25));
    p.line_segment(
        [top.left_bottom(), top.right_bottom()],
        Stroke::new(1.0_f32, ca(th.accent, 120)),
    );
}

/// Points along an arc `r` from the listener, from `a0` to `a1` degrees.
fn arc_pts(r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
    let n = (((a1 - a0).abs() / 3.0).ceil() as usize).max(2);
    (0..=n)
        .map(|i| pt(a0 + (a1 - a0) * i as f32 / n as f32, r))
        .collect()
}

/// A filled fan (part of an ellipse) shaded from `inner` at its centre to
/// `outer` at its rim.
fn fan(centre: Pos2, radii: egui::Vec2, a0: f32, a1: f32, inner: Color32, outer: Color32) -> Shape {
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex {
        pos: centre,
        uv: WHITE_UV,
        color: inner,
    });
    let n = 48u32;
    for i in 0..=n {
        let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
        let pos = centre + vec2(radii.x * a.cos(), radii.y * a.sin());
        mesh.vertices.push(Vertex {
            pos,
            uv: WHITE_UV,
            color: outer,
        });
    }
    for i in 1..=n {
        mesh.add_triangle(0, i, i + 1);
    }
    Shape::mesh(mesh)
}

/// The light's soft glow: bright in the middle, gone at `r`.
fn glow(centre: Pos2, r: f32, core: Color32, light: Color32) -> Shape {
    let mut mesh = Mesh::default();
    let n = 40u32;
    mesh.vertices.push(Vertex {
        pos: centre,
        uv: WHITE_UV,
        color: core.gamma_multiply(0.95),
    });
    for (ring, (k, col)) in [
        (0.6, light.gamma_multiply(0.35)),
        (1.0, Color32::TRANSPARENT),
    ]
    .into_iter()
    .enumerate()
    {
        for i in 0..n {
            let a = std::f32::consts::TAU * i as f32 / n as f32;
            mesh.vertices.push(Vertex {
                pos: centre + vec2(a.cos(), a.sin()) * r * k,
                uv: WHITE_UV,
                color: col,
            });
        }
        let base = 1 + ring as u32 * n;
        for i in 0..n {
            let j = (i + 1) % n;
            if ring == 0 {
                mesh.add_triangle(0, base + i, base + j);
            } else {
                let prev = base - n;
                mesh.add_triangle(prev + i, base + i, base + j);
                mesh.add_triangle(prev + i, base + j, prev + j);
            }
        }
    }
    Shape::mesh(mesh)
}

/// A level fader on a dB scale, its name over it and its readout under.
fn fader(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme, key: &str, name: &str, h: f32) {
    let Some(ctl) = fx.ctl(key).cloned() else {
        return;
    };
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.label(
        RichText::new(tr(name).to_uppercase())
            .size(10.0)
            .extra_letter_spacing(0.8)
            .color(c(th.text)),
    );
    let mut v = fx.get(key);
    let fh = h - 44.0;
    let r = parts::vfader(
        ui,
        th,
        &mut v,
        ctl.min,
        ctl.max,
        ctl.default,
        vec2(24.0, fh),
        c(th.accent),
    )
    .on_hover_text(format!(
        "{}\n{}",
        tr(&ctl.name),
        tr("Drag (Shift: fine) or turn the wheel; double-click for 0 dB.")
    ));
    if r.changed() {
        fx.set_live(key, v);
    }
    fx.track(&r);
    // The dB scale beside the groove (as the fader maps it).
    let travel = r.rect.shrink2(vec2(0.0, 5.0));
    let span = (ctl.max - ctl.min).max(1e-9);
    let p = ui.painter();
    for (db, label) in [
        (12.0, "+12"),
        (0.0, "0"),
        (-12.0, "-12"),
        (-24.0, "-24"),
        (ctl.min, ""),
    ] {
        let y = travel.bottom() - travel.height() * ((db - ctl.min) / span) as f32;
        let zero = db == 0.0;
        let x = r.rect.right() + 3.0;
        p.line_segment(
            [pos2(x, y), pos2(x + if zero { 7.0 } else { 4.0 }, y)],
            Stroke::new(
                1.0_f32,
                if zero {
                    c(th.text)
                } else {
                    ca(th.text_dim, 170)
                },
            ),
        );
        let label = if label.is_empty() {
            tr("off").to_string()
        } else {
            label.to_string()
        };
        p.text(
            pos2(x + 9.0, y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(8.5),
            if zero { c(th.text) } else { c(th.text_dim) },
        );
    }
    let text = level_text(fx.get(key), ctl.min);
    let off = fx.get(key) <= ctl.min + 1e-9;
    ui.label(RichText::new(text).size(10.5).monospace().color(if off {
        c(th.meter_high)
    } else {
        c(th.accent)
    }));
}

/// The frequency strip: 20 Hz to 20 kHz with the range lit. Drag along it
/// to move a range of your own; double-click for the full spectrum.
#[allow(clippy::too_many_arguments)]
fn freq_strip(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme, w: f32, range: usize, lo: f64, hi: f64) {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, STRIP_H), Sense::click_and_drag());
    let resp = resp.on_hover_text(tr(
        "The range taking part. Drag along it to move a range of your own; double-click for the full spectrum.",
    ));
    let p = ui.painter_at(rect.expand(1.0));
    let well = super::width::glass(th, LOOK.face2, 0.3);
    let th = &super::width::on_ground(th, well, LOOK.glow);
    let square = th.bevel.is_some();
    let round = Rounding::same(if square { 0.0 } else { 4.0 });
    p.rect_filled(rect, round, well);
    let inner = rect.shrink2(vec2(6.0, 0.0));
    let x_of = |f: f64| inner.left() + freq_pos(f).clamp(0.0, 1.0) * inner.width();
    // The lit range: bright at its edges, a glow inside.
    let (a, b) = (x_of(lo), x_of(hi));
    if b - a > 0.5 {
        let lit = Rect::from_min_max(pos2(a, rect.top() + 2.0), pos2(b, rect.bottom() - 2.0));
        p.add(Shape::mesh(parts::blend(
            lit,
            ca(th.accent, if th.dark { 70 } else { 60 }),
            ca(th.accent, 15),
        )));
        for x in [a, b] {
            p.line_segment(
                [pos2(x, rect.top() + 2.0), pos2(x, rect.bottom() - 2.0)],
                Stroke::new(2.0_f32, c(th.accent)),
            );
        }
    }
    // The grid: decades bright, the steps between faint, with names.
    for f in [
        30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 200.0, 300.0, 400.0, 500.0, 600.0, 700.0,
        800.0, 900.0, 1000.0, 2000.0, 3000.0, 4000.0, 5000.0, 6000.0, 7000.0, 8000.0, 9000.0,
        10000.0,
    ] {
        let x = x_of(f);
        let decade = [100.0, 1000.0, 10000.0].contains(&f);
        p.line_segment(
            [
                pos2(x, rect.bottom() - if decade { 10.0 } else { 5.0 }),
                pos2(x, rect.bottom() - 1.0),
            ],
            Stroke::new(1.0_f32, ca(th.text_dim, if decade { 200 } else { 90 })),
        );
    }
    for (f, name) in [
        (20.0, "20"),
        (100.0, "100"),
        (1000.0, "1k"),
        (10000.0, "10k"),
        (20000.0, "20k"),
    ] {
        let x = x_of(f);
        let align = if f <= 20.0 {
            Align2::LEFT_TOP
        } else if f >= 20000.0 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        let nudge = if f <= 20.0 {
            4.0
        } else if f >= 20000.0 {
            -4.0
        } else {
            0.0
        };
        p.text(
            pos2(x + nudge, rect.top() + 3.0),
            align,
            name,
            FontId::proportional(9.0),
            c(th.text),
        );
    }
    if square {
        crate::skin::bevel(&p, rect, th, true);
    } else {
        let edge = if resp.hovered() || resp.dragged() {
            c(th.accent)
        } else {
            ca(th.border, 210)
        };
        p.rect_stroke(rect, round, Stroke::new(1.0_f32, edge));
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if resp.double_clicked() {
        fx.set("range", 0.0);
        return;
    }
    if resp.dragged() {
        if let Some(pp) = resp.interact_pointer_pos() {
            let f = pos_freq((pp.x - inner.left()) / inner.width().max(1.0));
            if range != RANGE_HZ.len() {
                // Leaving a named range: Custom, as wide as it was.
                fx.set_live("range", RANGE_HZ.len() as f64);
                fx.set_live("width", (hi / lo).log2().clamp(0.5, 10.0));
            }
            fx.set_live("center_freq", f.round());
        }
    }
    if resp.drag_stopped() {
        fx.released = true;
    }
}

/// A setting's name and its value box (dimmed and still when `enabled`
/// is false).
fn field(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme, key: &str, label: &str, enabled: bool) {
    let Some(ctl) = fx.ctl(key).cloned() else {
        return;
    };
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new(tr(label)).size(11.0).color(ca(th.text, 200)));
            let mut v = fx.get(key);
            let unit = ctl.unit.clone();
            let fmt = move |v: f64| {
                if unit == "ms" {
                    format!("{v:.2} ms")
                } else {
                    widgets::fmt_unit(v, &unit)
                }
            };
            let r = widgets::value_box(
                ui,
                fx.uid.with(("cce-field", key)),
                &mut v,
                ctl.min,
                ctl.max,
                ctl.log,
                FIELD_W,
                &fmt,
            );
            if r.changed() {
                fx.set_live(key, v);
            }
            fx.track(&r);
        });
    });
}

fn discrimination(ui: &mut egui::Ui, fx: &mut Fx, th: &Theme, w: f32) {
    const KNOBS: [(&str, &str); 5] = [
        ("bleed", crate::i18n::mark("Crossover bleed")),
        ("phase_disc", crate::i18n::mark("Phase")),
        ("amp_disc", crate::i18n::mark("Amplitude")),
        ("amp_band", crate::i18n::mark("Amp. bandwidth")),
        ("decay", crate::i18n::mark("Spectral decay")),
    ];
    layout::cells(ui, w, KNOBS.len(), |ui, i| {
        let (key, name) = KNOBS[i];
        fx.knob(ui, key, KNOB + 6.0, name, &[]);
    });
    ui.add_space(4.0);
    hint(
        ui,
        th,
        w,
        "Lower Phase and Amplitude find only sound right at the spot; higher catch more around it. \
         Crossover bleed softens the edge. Spectral decay smooths a fluttery, watery sound.",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_light_and_the_pan_round_trip() {
        for pan in [-100.0, -63.0, -20.0, 0.0, 1.0, 45.0, 100.0] {
            assert_eq!(pan_at(spot_of(pan, 0.0)), pan, "{pan}");
        }
        assert_eq!(spot_of(0.0, 0.0), pos2(CX, CY - RAD));
        // Out of phase: behind the listener.
        assert!(spot_of(0.0, 180.0).y > CY);
        // Past the ends of the arc stays at the ends.
        assert_eq!(pan_at(pt(85.0, 50.0)), 100.0);
        assert_eq!(pan_at(pt(-85.0, 50.0)), -100.0);
    }

    #[test]
    fn named_places_and_ranges_follow_the_effect() {
        assert_eq!(aim(1, 30.0, 40.0), (-100.0, 0.0));
        assert_eq!(aim(3, 30.0, 40.0), (0.0, 180.0));
        assert_eq!(aim(CUSTOM, 30.0, 40.0), (30.0, 40.0));
        let (lo, hi) = band(4, 1000.0, 2.0);
        assert!((lo - 500.0).abs() < 1e-9 && (hi - 2000.0).abs() < 1e-9);
        assert_eq!(hz(12_000.0), "12 kHz");
        assert_eq!(hz(1_500.0), "1.5 kHz");
        assert_eq!(level_text(-48.0, -48.0), "off");
        assert_eq!(level_text(3.0, -48.0), "+3.0 dB");
        assert_eq!(
            sub_text(0, 0.0, 0.0, 20.0, 20_000.0),
            "Center · 20 Hz – 20 kHz"
        );
        assert_eq!(
            sub_text(CUSTOM, 30.0, 40.0, 20.0, 250.0),
            "Pan +30 · 40° · 20 Hz – 250 Hz"
        );
    }

    #[test]
    fn the_strip_spans_the_spectrum() {
        assert_eq!(freq_pos(20.0), 0.0);
        assert!((freq_pos(20_000.0) - 1.0).abs() < 1e-6);
        for f in [20.0, 100.0, 1_000.0, 12_000.0] {
            assert!((pos_freq(freq_pos(f)) - f).abs() / f < 1e-4, "{f}");
        }
    }

    #[test]
    fn every_key_used_is_the_effects() {
        let info = af2_fx::effects::center::center_extractor_info();
        for k in [
            "extract",
            "phase",
            "pan",
            "delay",
            "range",
            "center_freq",
            "width",
            "bleed",
            "phase_disc",
            "amp_disc",
            "amp_band",
            "decay",
            "center",
            "side",
            "fft",
        ] {
            assert!(info.params.iter().any(|p| p.key == k), "{k}");
        }
        let names = |k: &str| {
            info.params
                .iter()
                .find(|p| p.key == k)
                .map(|p| p.choices.len())
        };
        assert_eq!(names("extract"), Some(EXTRACT.len()));
        assert_eq!(names("range"), Some(RANGE_HZ.len() + 1));
    }
}
