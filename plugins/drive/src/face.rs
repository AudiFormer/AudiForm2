// SPDX-License-Identifier: MIT OR Apache-2.0
//! Drive's own panel: a small hardware-style face drawn with the SDK's
//! canvas (see `af2_plugin::editor`). Knobs turn by dragging (Shift or
//! Ctrl for fine), a double click resets one, the wheel steps it; the
//! mode buttons light; the lamp is the slot's power. The output meter
//! reads an atomic the audio side writes: the way an editor sees what
//! `process` does without ever touching the instance.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use af2_plugin::editor::*;

use crate::{DRIVE, MIX, MODE, MODES, OUTPUT, TONE};

/// The design space.
pub const W: f32 = 420.0;
pub const H: f32 = 200.0;

const PANEL_TOP: Color32 = Color32::from_rgb(68, 68, 72);
const PANEL_BOTTOM: Color32 = Color32::from_rgb(38, 38, 42);
const LABEL: Color32 = Color32::from_rgb(214, 214, 214);
const DIM: Color32 = Color32::from_rgb(150, 150, 150);
const ORANGE: Color32 = Color32::from_rgb(240, 146, 36);
const SILVER: Color32 = Color32::from_rgb(214, 214, 218);

/// A knob's sweep: from 7:30 to 4:30, clockwise.
const START: f32 = PI * 0.75;
const SWEEP: f32 = PI * 1.5;

pub struct Face {
    meter: Arc<AtomicU32>,
    /// The meter as shown (falls back slowly).
    level: f32,
}

impl Face {
    pub fn new(meter: Arc<AtomicU32>) -> Face {
        Face { meter, level: 0.0 }
    }
}

fn shade(c: Color32, k: f32) -> Color32 {
    let f = |v: u8| (v as f32 * k).clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

fn screw(c: &mut Canvas, x: f32, y: f32) {
    c.circle_filled(pos2(x, y), 4.0, Color32::from_rgb(20, 20, 20));
    c.circle_stroke(pos2(x, y), 4.0, Stroke::new(0.7, Color32::from_rgb(90, 90, 90)));
    c.line_segment([pos2(x - 2.4, y - 1.2), pos2(x + 2.4, y + 1.2)], Stroke::new(1.0, Color32::from_rgb(70, 70, 70)));
}

/// A knob with its scale, value arc, label and value text.
#[allow(clippy::too_many_arguments)]
fn knob(
    c: &mut Canvas,
    input: &Input,
    params: &mut Params<'_>,
    id: u32,
    center: Pos2,
    r: f32,
    label: &str,
    color: Color32,
) {
    let hit = Rect::from_center_size(center, vec2(r * 2.4, r * 2.4));
    let active = controls::knob(input, params, id, hit, 0.006);
    let hover = input.hovered(hit);
    let n = params.normalized(id);
    // Scale: eleven ticks, the ends and the middle longer.
    for k in 0..11 {
        let a = START + SWEEP * k as f32 / 10.0;
        let long = k == 0 || k == 5 || k == 10;
        let (r0, r1) = if long { (r + 5.0, r + 10.0) } else { (r + 6.0, r + 8.5) };
        let d = Vec2::angled(a);
        c.line_segment([center + d * r0, center + d * r1], Stroke::new(0.8, Color32::from_rgb(130, 130, 130)));
    }
    c.arc(center, r + 3.0, START, START + SWEEP, Stroke::new(2.0, Color32::from_rgb(28, 28, 30)));
    if n > 0.001 {
        c.arc(center, r + 3.0, START, START + SWEEP * n, Stroke::new(2.0, color));
    }
    // Body: shadow, rim, cap with a highlight.
    c.circle_filled(center + vec2(0.0, 1.6), r + 0.6, Color32::from_black_alpha(150));
    c.circle_filled(center, r, Color32::from_rgb(26, 26, 28));
    c.circle_stroke(center, r, Stroke::new(0.8, Color32::from_rgb(84, 84, 88)));
    let cap = r * 0.82;
    c.circle_filled(center, cap, shade(color, 0.7));
    c.circle_filled(center - vec2(0.6, 0.8), cap - 1.2, color);
    c.circle_filled(center - vec2(cap * 0.28, cap * 0.34), cap * 0.38, shade(color, 1.12));
    let d = Vec2::angled(START + SWEEP * n);
    c.line_segment([center + d * (cap * 0.2), center + d * (cap - 1.0)], Stroke::new(2.0, Color32::from_rgb(30, 30, 28)));
    // Its name above, its value below.
    c.text(center - vec2(0.0, r + 18.0), Align2::CENTER_CENTER, label, FontId::proportional(9.5), LABEL);
    let value = params.text(id);
    let vc = if active || hover { Color32::WHITE } else { DIM };
    c.text(center + vec2(0.0, r + 16.0), Align2::CENTER_CENTER, &value, FontId::monospace(8.0), vc);
    if active {
        c.cursor(Cursor::Grabbing);
    } else if hover {
        c.cursor(Cursor::Grab);
        c.tooltip(format!("{label}: {value}"));
    }
}

/// A lit push button; sets `id` to `value` when clicked.
#[allow(clippy::too_many_arguments)]
fn mode_button(c: &mut Canvas, input: &Input, params: &mut Params<'_>, id: u32, value: f32, rect: Rect, label: &str) {
    controls::choose(input, params, id, rect, value);
    let lit = (params.get(id) - value).abs() < 0.5;
    let hover = input.hovered(rect);
    c.rect_filled(rect.translate(vec2(0.0, 1.2)), 2.0, Color32::from_black_alpha(160));
    c.rect_filled(rect, 2.0, Color32::from_rgb(16, 16, 16));
    let inner = rect.shrink(2.0);
    let base = if lit {
        ORANGE
    } else if hover {
        Color32::from_rgb(92, 92, 96)
    } else {
        Color32::from_rgb(70, 70, 74)
    };
    if lit {
        c.rect_filled(inner.expand(2.5), 3.0, ORANGE.gamma_multiply(0.25));
    }
    c.vgradient(inner, shade(base, 1.1), shade(base, 0.86));
    c.rect_stroke(inner, 1.0, Stroke::new(0.5, shade(base, 0.6)));
    let tc = if lit { Color32::from_rgb(40, 24, 8) } else { LABEL };
    c.text(inner.center(), Align2::CENTER_CENTER, label, FontId::proportional(7.5), tc);
    if hover {
        c.cursor(Cursor::PointingHand);
    }
}

impl Editor for Face {
    fn size(&self) -> (f32, f32) {
        (W, H)
    }

    fn scale(&self) -> f32 {
        1.5
    }

    fn draw(&mut self, c: &mut Canvas, input: &Input, params: &mut Params<'_>) {
        let all = Rect::from_xyxy(0.0, 0.0, W, H);
        c.vgradient(all, PANEL_TOP, PANEL_BOTTOM);
        c.rect_stroke(all.shrink(0.5), 3.0, Stroke::new(1.0, Color32::from_rgb(88, 88, 92)));
        for (x, y) in [(10.0, 10.0), (W - 10.0, 10.0), (10.0, H - 10.0), (W - 10.0, H - 10.0)] {
            screw(c, x, y);
        }

        // The name plate.
        c.text(pos2(26.0, 24.0), Align2::LEFT_CENTER, "DRIVE", FontId::proportional(20.0), ORANGE);
        c.text(pos2(27.0, 40.0), Align2::LEFT_CENTER, "STEREO SATURATOR", FontId::proportional(6.5), DIM);

        // Mode buttons.
        c.text(pos2(246.0, 14.0), Align2::CENTER_CENTER, "MODE", FontId::proportional(7.0), DIM);
        for (k, name) in MODES.iter().enumerate() {
            let x = 170.0 + k as f32 * 38.0;
            let r = Rect::from_min_size(pos2(x, 22.0), vec2(34.0, 18.0));
            mode_button(c, input, params, MODE, k as f32, r, &name.to_uppercase());
        }

        // Power: the slot's bypass.
        let lamp = pos2(W - 30.0, 30.0);
        let hit = Rect::from_center_size(lamp, vec2(22.0, 22.0));
        if input.clicked(hit) {
            let off = params.bypassed();
            params.set_bypassed(!off);
        }
        let on = !params.bypassed();
        c.circle_filled(lamp, 8.0, Color32::from_rgb(18, 18, 18));
        c.circle_stroke(lamp, 8.0, Stroke::new(0.7, Color32::from_rgb(90, 90, 90)));
        if on {
            c.circle_filled(lamp, 10.0, Color32::from_rgb(255, 50, 30).gamma_multiply(0.2));
            c.circle_filled(lamp, 5.6, Color32::from_rgb(255, 60, 36));
            c.circle_filled(lamp - vec2(1.4, 1.4), 2.2, Color32::from_rgb(255, 170, 140));
        } else {
            c.circle_filled(lamp, 5.6, Color32::from_rgb(90, 24, 18));
        }
        c.text(lamp + vec2(0.0, 16.0), Align2::CENTER_CENTER, "POWER", FontId::proportional(6.0), DIM);
        if input.hovered(hit) {
            c.cursor(Cursor::PointingHand);
            c.tooltip(if on { "On (click to bypass)" } else { "Bypassed (click to turn on)" });
        }

        // A groove under the plate.
        c.line_segment([pos2(16.0, 58.0), pos2(W - 16.0, 58.0)], Stroke::new(1.0, Color32::from_rgb(28, 28, 30)));
        c.line_segment([pos2(16.0, 59.0), pos2(W - 16.0, 59.0)], Stroke::new(1.0, Color32::from_rgb(84, 84, 88)));

        // The knobs.
        knob(c, input, params, DRIVE, pos2(66.0, 122.0), 28.0, "DRIVE", ORANGE);
        knob(c, input, params, TONE, pos2(170.0, 122.0), 22.0, "TONE", SILVER);
        knob(c, input, params, OUTPUT, pos2(262.0, 122.0), 22.0, "OUTPUT", SILVER);
        knob(c, input, params, MIX, pos2(354.0, 122.0), 22.0, "MIX", SILVER);

        // The output meter: what the audio side measured since last time.
        let peak = f32::from_bits(self.meter.swap(0, Ordering::Relaxed));
        let peak = if peak.is_finite() { peak } else { 0.0 };
        self.level = (self.level * 0.9).max(peak);
        let well = Rect::from_xyxy(116.0, 182.0, 304.0, 188.0);
        c.rect_filled(well, 2.0, Color32::from_rgb(14, 14, 14));
        let db = 20.0 * self.level.max(1e-5).log10();
        let f = ((db + 48.0) / 48.0).clamp(0.0, 1.0);
        if f > 0.0 {
            let lit = Rect::from_min_max(well.min, pos2(well.left() + well.width() * f, well.bottom()));
            c.push_clip(lit);
            c.hgradient(well, Color32::from_rgb(70, 200, 90), Color32::from_rgb(250, 90, 50));
            c.pop_clip();
        }
        if self.level > 1e-4 {
            c.repaint_after(1.0 / 30.0);
        }
    }
}
